//! The development link: a serial port on the USB-C cable, over which the PC (tools/rp6) runs commands and copies files.
//!
//! The PC sends one line per request, some followed by raw bytes:
//!   hello N              -> hello N            (finds the start of the conversation again)
//!   run SECONDS LEN      + LEN bytes of shell  -> out LEN + bytes, any number of times, then exit CODE
//!   put MODE LEN PATH    + LEN bytes           -> ok
//!   kexec                -> ok, then the kernel in /tmp/Image with /tmp/initrd starts, command line from /tmp/cmdline
//!   guard                -> ok; the same files, but they start when this kernel crashes (needs crashkernel= at the start)
//!   screen on|off        -> ok; off: Zircon's picture leaves the screen to another program
//!   time UNIX [ZONE]     -> ok; the PC's time and time zone
//!   sleep [SECONDS]      -> ok, then sleeps, so many seconds at most
//!   game on|off          -> ok; starts the card's game, or ends it and shows Zircon's picture
//!   reboot [REASON]      -> ok, then restarts; REASON "bootloader" opens the loader's menu and fastboot
//!   off, stall           -> ok, then switches off, or looks like a main loop that stands still
//! Anything that fails answers: error TEXT

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const GADGET: &str = "/sys/kernel/config/usb_gadget/zircon";
const PORT: &str = "/dev/ttyGS0";
/// A request whose bytes stop coming for this long is dropped.
const STALLED: Duration = Duration::from_secs(5);

const KEXEC_FILE_ON_CRASH: libc::c_ulong = 2;

/// What the main loop has to do.
#[derive(Clone, PartialEq, Debug)]
pub enum Wish {
    Off,
    Reboot(Option<String>),
    Kexec,
    Stall,
    /// The screen to Zircon's own picture (true), or free for another program.
    Screen(bool),
    Game(bool),
    Sleep(Option<Duration>),
}

static WISH: Mutex<Option<Wish>> = Mutex::new(None);
static LAST_USE: Mutex<Option<Instant>> = Mutex::new(None);

pub fn wish() -> Option<Wish> {
    WISH.lock().unwrap().take()
}

/// When the PC last asked for something.
pub fn last_use() -> Option<Instant> {
    *LAST_USE.lock().unwrap()
}

pub fn start() {
    let _ = std::thread::Builder::new().name("link".into()).spawn(|| {
        let mut said = String::new();
        loop {
            match gadget().and_then(|()| serve(PORT)) {
                Ok(()) => {}
                Err(e) if e != said => {
                    crate::say(&format!("USB link: {e}"));
                    said = e;
                }
                Err(_) => {}
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

/// Makes the device a USB serial port, once the port's driver is there.
fn gadget() -> Result<(), String> {
    let udc = fs::read_dir("/sys/class/udc")
        .ok()
        .and_then(|mut d| d.next()?.ok())
        .ok_or("no USB device controller yet")?
        .file_name()
        .to_string_lossy()
        .into_owned();
    if fs::read_to_string(format!("{GADGET}/UDC")).is_ok_and(|s| !s.trim().is_empty()) {
        return Ok(());
    }
    crate::mount("configfs", "/sys/kernel/config", "configfs", 0);
    let err = |what: &str, e: std::io::Error| format!("{what}: {e}");
    for d in ["strings/0x409", "configs/c.1/strings/0x409", "functions/acm.usb0"] {
        fs::create_dir_all(format!("{GADGET}/{d}")).map_err(|e| err(d, e))?;
    }
    for (f, v) in [
        ("idVendor", "0x1d6b"),
        ("idProduct", "0x0104"),
        ("strings/0x409/manufacturer", "Zircon"),
        ("strings/0x409/product", "Zircon link"),
        ("strings/0x409/serialnumber", "zircon"),
        ("configs/c.1/strings/0x409/configuration", "link"),
        ("configs/c.1/MaxPower", "500"),
    ] {
        fs::write(format!("{GADGET}/{f}"), v).map_err(|e| err(f, e))?;
    }
    match symlink(format!("{GADGET}/functions/acm.usb0"), format!("{GADGET}/configs/c.1/acm.usb0")) {
        Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(err("function", e)),
        _ => {}
    }
    fs::write(format!("{GADGET}/UDC"), &udc).map_err(|e| err("UDC", e))?;
    crate::say(&format!("USB link on {udc}"));
    Ok(())
}

struct Port {
    f: File,
    buf: Vec<u8>,
}

impl Port {
    fn open(path: &str) -> std::io::Result<Self> {
        let f = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOCTTY).open(path)?;
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(f.as_raw_fd(), &mut t) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            libc::cfmakeraw(&mut t);
            // A read returns with nothing after half a second.
            t.c_cc[libc::VMIN] = 0;
            t.c_cc[libc::VTIME] = 5;
            if libc::tcsetattr(f.as_raw_fd(), libc::TCSANOW, &t) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(Self { f, buf: Vec::new() })
    }

    /// Reads what is there; false if nothing came.
    fn fill(&mut self) -> std::io::Result<bool> {
        let mut b = [0u8; 65536];
        let began = Instant::now();
        let n = self.f.read(&mut b)?;
        self.buf.extend_from_slice(&b[..n]);
        // Nothing, and at once instead of after half a second: the cable was pulled. The kernel has hung the port up, and it stays
        // silent until it is opened again.
        if n == 0 && began.elapsed() < Duration::from_millis(50) {
            return Err(std::io::Error::other("the cable was pulled"));
        }
        Ok(n > 0)
    }

    fn line(&mut self) -> std::io::Result<String> {
        loop {
            if let Some(i) = self.buf.iter().position(|b| *b == b'\n') {
                let l: Vec<u8> = self.buf.drain(..=i).collect();
                return Ok(String::from_utf8_lossy(&l).trim().to_string());
            }
            if self.buf.len() > 4096 {
                self.buf.clear();
            }
            self.fill()?;
        }
    }

    fn bytes(&mut self, len: usize, mut each: impl FnMut(&[u8]) -> std::io::Result<()>) -> std::io::Result<()> {
        let mut left = len;
        let mut last = Instant::now();
        while left > 0 {
            if self.buf.is_empty() {
                if self.fill()? {
                    last = Instant::now();
                } else if last.elapsed() > STALLED {
                    return Err(std::io::Error::other("the data stopped coming"));
                }
                continue;
            }
            let n = left.min(self.buf.len());
            let part: Vec<u8> = self.buf.drain(..n).collect();
            each(&part)?;
            left -= n;
        }
        Ok(())
    }

    fn say(&mut self, line: &str) -> std::io::Result<()> {
        self.f.write_all(format!("{line}\n").as_bytes())
    }
}

/// Answers requests on `path` until the port fails.
pub fn serve(path: &str) -> Result<(), String> {
    let mut p = Port::open(path).map_err(|e| format!("{path}: {e}"))?;
    loop {
        let line = p.line().map_err(|e| format!("{path}: {e}"))?;
        if line.is_empty() {
            continue;
        }
        *LAST_USE.lock().unwrap() = Some(Instant::now());
        let answer = match request(&mut p, &line) {
            Ok(a) => a,
            Err(e) => format!("error {}", e.replace('\n', " ")),
        };
        p.say(&answer).map_err(|e| format!("{path}: {e}"))?;
        *LAST_USE.lock().unwrap() = Some(Instant::now());
    }
}

fn request(p: &mut Port, line: &str) -> Result<String, String> {
    let text = |e: std::io::Error| e.to_string();
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    let number = |s: Option<&str>| s.and_then(|s| s.parse::<usize>().ok()).ok_or(format!("not understood: {line}"));
    let wish = |w: Wish| {
        *WISH.lock().unwrap() = Some(w);
        Ok("ok".to_string())
    };
    match word {
        "hello" => Ok(line.to_string()),
        "run" => {
            let mut a = rest.split(' ');
            let (seconds, len) = (number(a.next())?, number(a.next())?);
            let mut script = Vec::new();
            p.bytes(len, |b| {
                script.extend_from_slice(b);
                Ok(())
            })
            .map_err(text)?;
            run(p, seconds, &String::from_utf8_lossy(&script)).map_err(text)
        }
        "put" => {
            let mut a = rest.splitn(3, ' ');
            let mode = a.next().and_then(|m| u32::from_str_radix(m, 8).ok()).ok_or("bad mode")?;
            let len = number(a.next())?;
            let path = a.next().ok_or("no path")?;
            // Read everything even if the file can't be written, so the next request is found.
            let part = format!("{path}.part");
            let mut out = File::create(&part);
            let mut failed = None;
            p.bytes(len, |b| {
                if let (Ok(f), None) = (&mut out, &failed) {
                    failed = f.write_all(b).err();
                }
                Ok(())
            })
            .map_err(text)?;
            let f = out.map_err(text)?;
            if let Some(e) = failed {
                let _ = fs::remove_file(&part);
                return Err(e.to_string());
            }
            // FAT has no modes: only the file itself has to arrive.
            let _ = f.set_permissions(fs::Permissions::from_mode(mode));
            f.sync_all().map_err(text)?;
            fs::rename(&part, path).map_err(text)?;
            Ok("ok".into())
        }
        "kexec" => {
            load_kernel(0)?;
            wish(Wish::Kexec)
        }
        "guard" => {
            load_kernel(KEXEC_FILE_ON_CRASH)?;
            // Its copy lies in the reserved memory now.
            for f in ["Image", "initrd", "cmdline"] {
                let _ = fs::remove_file(format!("/tmp/{f}"));
            }
            Ok("ok".into())
        }
        "reboot" => wish(Wish::Reboot((!rest.is_empty()).then(|| rest.to_string()))),
        "off" => wish(Wish::Off),
        "stall" => wish(Wish::Stall),
        "screen" if matches!(rest, "on" | "off") => wish(Wish::Screen(rest == "on")),
        "time" => {
            let (unix, zone) = rest.split_once(' ').unwrap_or((rest, ""));
            crate::clock::told(unix.parse().map_err(|_| "bad time")?, zone)?;
            Ok("ok".into())
        }
        "sleep" => wish(Wish::Sleep(if rest.is_empty() { None } else { Some(Duration::from_secs(number(Some(rest))? as u64)) })),
        "game" if matches!(rest, "on" | "off") => wish(Wish::Game(rest == "on")),
        _ => Err(format!("not understood: {line}")),
    }
}

/// Runs a script for the PC, for so many seconds at most. Whatever it started is ended with it, and a program that got away and
/// still holds the output isn't waited for: a hung one would otherwise cut the PC off for good.
fn run(p: &mut Port, seconds: usize, script: &str) -> std::io::Result<String> {
    let mut child = Command::new("sh")
        .args(["-c", &format!("exec 2>&1\n{script}")])
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .process_group(0)
        .spawn()?;
    let group = child.id() as i32;
    let result = pass_on(&mut child, Duration::from_secs(seconds as u64), |b| {
        p.say(&format!("out {}", b.len()))?;
        p.f.write_all(b)
    });
    // The output closes a moment before the shell has ended: killed right then, a good end would look like a failure.
    let closed = Instant::now();
    while result.is_ok() && closed.elapsed() < Duration::from_secs(2) && child.try_wait()?.is_none() {
        std::thread::sleep(Duration::from_millis(2));
    }
    unsafe { libc::kill(-group, libc::SIGKILL) };
    let s = child.wait()?;
    result?;
    Ok(format!("exit {}", s.code().unwrap_or(137)))
}

/// Hands on what the program writes, until it closes its output, has ended (and half a second passed), or the time is up.
fn pass_on(child: &mut Child, limit: Duration, mut to: impl FnMut(&[u8]) -> std::io::Result<()>) -> std::io::Result<()> {
    let mut out = child.stdout.take().unwrap();
    let mut end = Instant::now() + limit;
    let mut ended = false;
    let mut b = [0u8; 32768];
    while Instant::now() < end {
        let mut f = libc::pollfd { fd: out.as_raw_fd(), events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut f, 1, 100) } > 0 {
            let n = out.read(&mut b)?;
            if n == 0 {
                break;
            }
            to(&b[..n])?;
        }
        if !ended && child.try_wait()?.is_some() {
            ended = true;
            end = end.min(Instant::now() + Duration::from_millis(500));
        }
    }
    Ok(())
}

/// Hands the new kernel to the running one. It keeps this kernel's device tree.
fn load_kernel(flags: libc::c_ulong) -> Result<(), String> {
    let open = |p: &str| File::open(p).map_err(|e| format!("{p}: {e}"));
    let (image, initrd) = (open("/tmp/Image")?, open("/tmp/initrd")?);
    let line = fs::read_to_string("/tmp/cmdline").or_else(|_| fs::read_to_string("/proc/cmdline")).map_err(|e| e.to_string())?;
    let line = std::ffi::CString::new(line.trim()).map_err(|e| e.to_string())?;
    let r = unsafe {
        libc::syscall(
            libc::SYS_kexec_file_load,
            image.as_raw_fd() as libc::c_long,
            initrd.as_raw_fd() as libc::c_long,
            line.as_bytes_with_nul().len(),
            line.as_ptr(),
            flags,
        )
    };
    if r == 0 { Ok(()) } else { Err(format!("kexec: {}", std::io::Error::last_os_error())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn output(script: &str, limit: u64) -> (String, Duration) {
        let start = Instant::now();
        let mut child = Command::new("sh").args(["-c", script]).stdout(Stdio::piped()).process_group(0).spawn().unwrap();
        let mut all = Vec::new();
        pass_on(&mut child, Duration::from_secs(limit), |b| {
            all.extend_from_slice(b);
            Ok(())
        })
        .unwrap();
        unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
        child.wait().unwrap();
        (String::from_utf8(all).unwrap(), start.elapsed())
    }

    #[test]
    fn a_pulled_cable_ends_the_conversation() {
        let (mut pc, mut port) = (0, 0);
        let none = std::ptr::null_mut();
        assert_eq!(unsafe { libc::openpty(&mut pc, &mut port, none, none as *const _, none as *const _) }, 0);
        // Not into the programs that other tests start: they would keep it open.
        for f in [pc, port] {
            unsafe { libc::fcntl(f, libc::F_SETFD, libc::FD_CLOEXEC) };
        }
        let path = fs::read_link(format!("/proc/self/fd/{port}")).unwrap();
        let (told, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || told.send(serve(path.to_str().unwrap())));
        std::thread::sleep(Duration::from_millis(700));
        assert!(ended.try_recv().is_err(), "a quiet port isn't a pulled one");
        unsafe { libc::close(port) };
        unsafe { libc::close(pc) };
        assert!(ended.recv_timeout(Duration::from_secs(2)).expect("still reading a dead port").is_err());
    }

    #[test]
    fn everything_arrives() {
        assert_eq!(output("echo a; sleep 0.3; echo b", 5).0, "a\nb\n");
    }

    #[test]
    fn nobody_waits_for_a_hung_or_escaped_program() {
        let (text, took) = output("echo a; sleep 20 | cat", 1);
        assert!(text == "a\n" && took < Duration::from_secs(3), "{took:?}");
        let (text, took) = output("setsid sleep 4 & echo a", 20);
        assert!(text == "a\n" && took < Duration::from_secs(3), "{took:?}");
    }
}
