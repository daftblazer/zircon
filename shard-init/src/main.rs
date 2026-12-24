//! Shard's PID 1. For now: shows a test picture, writes a log to the card and switches off on the power button.

mod canvas;
mod facts;
mod screen;

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

/// Switches itself off after this long, so a device that shows nothing doesn't run its battery down.
const RUN_LIMIT: Duration = Duration::from_secs(600);
/// Off at this temperature, whatever the kernel's own limits do.
const TOO_HOT_C: f64 = 95.0;
const LOG_LABEL: &str = "shard-log";
const LOG_DIR: &str = "/log";
const KEY_POWER: u16 = 116;

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--picture") {
        return preview();
    }
    if std::process::id() != 1 {
        eprintln!("shard-init runs as PID 1 (or with --picture FILE.ppm)");
        std::process::exit(2);
    }
    let start = Instant::now();
    mount("devtmpfs", "/dev", "devtmpfs", 0);
    mount("proc", "/proc", "proc", 0);
    mount("sysfs", "/sys", "sysfs", 0);
    mount("debugfs", "/sys/kernel/debug", "debugfs", 0);
    say(&format!("shard-init {} at {:.2} s after the kernel's start", env!("CARGO_PKG_VERSION"), facts::uptime()));

    let mut screen: Option<screen::Screen> = None;
    let mut last_error = String::new();
    let mut picture_at: Option<(f64, f64)> = None;
    let mut log_ready = false;
    let mut next_log = Duration::ZERO;
    let mut next_draw = Duration::ZERO;
    let mut keys = Keys::default();

    loop {
        let now = start.elapsed();
        if screen.is_none() {
            match screen::Screen::open() {
                Ok(s) => screen = Some(s),
                Err(e) if e != last_error => {
                    say(&format!("no screen yet: {e}"));
                    last_error = e;
                }
                Err(_) => {}
            }
        }
        if let Some(s) = screen.as_mut().filter(|_| now >= next_draw) {
            let left = RUN_LIMIT.saturating_sub(now).as_secs();
            match s.show(|c| canvas::test_picture(c, &facts::lines(picture_at, left))) {
                Ok(()) if picture_at.is_none() => {
                    let at = (facts::uptime(), facts::since_power_on());
                    say(&format!("first picture {:.2} s after the kernel's start, {:.2} s on the chip's counter", at.0, at.1));
                    picture_at = Some(at);
                    next_log = now;
                }
                Ok(()) => {}
                Err(e) if e != last_error => {
                    say(&format!("showing the picture failed: {e}"));
                    last_error = e;
                }
                Err(_) => {}
            }
            next_draw = now + Duration::from_secs(1);
        }
        if !log_ready {
            log_ready = mount_log();
        }
        if log_ready && now >= next_log {
            write_log(picture_at);
            next_log = now + Duration::from_secs(10);
        }
        if keys.power_pressed() {
            power_off("power button", log_ready, picture_at);
        }
        if now >= RUN_LIMIT {
            power_off("time limit", log_ready, picture_at);
        }
        if let Some((zone, t)) = facts::hottest().filter(|h| h.1 >= TOO_HOT_C) {
            power_off(&format!("{zone} at {t:.0} C"), log_ready, picture_at);
        }
        std::thread::sleep(Duration::from_millis(if screen.is_some() { 50 } else { 10 }));
    }
}

/// The picture as a file, to look at on the PC: as the user sees it, and as the panel gets it.
fn preview() {
    let path = std::env::args().nth(2).unwrap_or_else(|| "picture.ppm".into());
    let mut c = canvas::Canvas::new();
    canvas::test_picture(&mut c, &facts::lines(Some((1.23, 4.56)), 600));
    let ppm = |w: usize, h: usize, px: &[u32]| {
        let mut out = format!("P6 {w} {h} 255\n").into_bytes();
        out.extend(px.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
        out
    };
    fs::write(&path, ppm(canvas::W, canvas::H, &c.px)).unwrap();
    let mut panel = vec![0u32; canvas::W * canvas::H];
    c.turn_into(&mut panel, canvas::H);
    fs::write(format!("{path}.panel.ppm"), ppm(canvas::H, canvas::W, &panel)).unwrap();
}

/// A line in the kernel's log, which ends up in the log on the card.
fn say(msg: &str) {
    if let Ok(mut f) = OpenOptions::new().write(true).open("/dev/kmsg") {
        let _ = f.write_all(format!("<5>shard: {msg}\n").as_bytes());
    }
}

fn mount(src: &str, dir: &str, kind: &str, flags: libc::c_ulong) -> bool {
    let c = |s: &str| std::ffi::CString::new(s).unwrap();
    let (s, d, k) = (c(src), c(dir), c(kind));
    unsafe { libc::mount(s.as_ptr(), d.as_ptr(), k.as_ptr(), flags, std::ptr::null()) == 0 }
}

/// Mounts the card's log partition: found by its name, and only on an SD card (mmcblk*).
fn mount_log() -> bool {
    let Ok(dir) = fs::read_dir("/sys/class/block") else { return false };
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let uevent = fs::read_to_string(e.path().join("uevent")).unwrap_or_default();
        if name.starts_with("mmcblk") && uevent.lines().any(|l| l == format!("PARTNAME={LOG_LABEL}")) {
            let ok = mount(&format!("/dev/{name}"), LOG_DIR, "vfat", libc::MS_NOATIME);
            if ok {
                say(&format!("log partition {name}"));
            }
            return ok;
        }
    }
    false
}

fn write_log(picture_at: Option<(f64, f64)>) {
    let put = |name: &str, data: &[u8]| {
        if let Ok(mut f) = File::create(format!("{LOG_DIR}/{name}")) {
            let _ = f.write_all(data);
            let _ = f.sync_all();
        }
    };
    put("summary.txt", facts::summary(picture_at).as_bytes());
    put("kernel.txt", &facts::kernel_log());
    put("details.txt", facts::details().as_bytes());
}

fn power_off(why: &str, log_ready: bool, picture_at: Option<(f64, f64)>) -> ! {
    say(&format!("switching off: {why}"));
    if log_ready {
        write_log(picture_at);
        let dir = std::ffi::CString::new(LOG_DIR).unwrap();
        unsafe { libc::umount(dir.as_ptr()) };
    }
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_POWER_OFF);
    }
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// Every input device, opened as it appears.
#[derive(Default)]
struct Keys {
    open: Vec<(String, File)>,
}

impl Keys {
    fn power_pressed(&mut self) -> bool {
        for e in fs::read_dir("/dev/input").into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("event") && !self.open.iter().any(|(n, _)| *n == name) {
                if let Ok(f) = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(e.path()) {
                    self.open.push((name, f));
                }
            }
        }
        let mut pressed = false;
        for (_, f) in &mut self.open {
            debug_assert!(f.as_raw_fd() >= 0);
            // struct input_event: 16 bytes of time, type u16, code u16, value i32
            let mut buf = [0u8; 24 * 32];
            while let Ok(n) = f.read(&mut buf) {
                if n < 24 {
                    break;
                }
                pressed |= buf[..n].chunks_exact(24).any(|e| {
                    let half = |i: usize| u16::from_ne_bytes([e[i], e[i + 1]]);
                    half(16) == 1 && half(18) == KEY_POWER && i32::from_ne_bytes([e[20], e[21], e[22], e[23]]) == 1
                });
            }
        }
        pressed
    }
}
