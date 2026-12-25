//! Shard's PID 1. For now: shows a test picture, writes a log to the card and switches off on the power button.

mod canvas;
mod facts;
mod link;
mod screen;
mod watchdog;

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, OpenOptionsExt};
use std::time::{Duration, Instant};

/// Switches itself off this long after its start or the PC's last request, so a device that shows nothing doesn't run its battery down.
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
    // The link on any serial port, to test it on the PC.
    if std::env::args().nth(1).as_deref() == Some("--link") {
        let e = link::serve(&std::env::args().nth(2).unwrap_or_default());
        eprintln!("{e:?}");
        return;
    }
    if std::process::id() != 1 {
        eprintln!("shard-init runs as PID 1 (or with --picture FILE.ppm, --link PORT)");
        std::process::exit(2);
    }
    let start = Instant::now();
    mount("devtmpfs", "/dev", "devtmpfs", 0);
    mount("proc", "/proc", "proc", 0);
    mount("sysfs", "/sys", "sysfs", 0);
    mount("debugfs", "/sys/kernel/debug", "debugfs", 0);
    say(&format!("shard-init {} at {:.2} s after the kernel's start", env!("CARGO_PKG_VERSION"), facts::uptime()));
    mount("tmpfs", "/tmp", "tmpfs", 0);
    mount("pstore", "/sys/fs/pstore", "pstore", 0);
    if fs::read_to_string("/proc/cmdline").unwrap_or_default().split_whitespace().any(|w| w == "shard.savelog") {
        save_crash_log();
    }
    link::start();
    watchdog::watch_main_loop();

    let mut stall = false;
    let mut screen_is_ours = true;
    let mut menu_after_crash = false;
    let mut screen: Option<screen::Screen> = None;
    let mut last_error = String::new();
    let mut picture_at: Option<(f64, f64)> = None;
    let mut log_ready = false;
    let mut next_log = Duration::ZERO;
    let mut next_draw = Duration::ZERO;
    let mut keys = Keys::default();

    loop {
        let now = start.elapsed();
        if !stall {
            watchdog::beat();
        }
        // While a PC works with it, a crash leads back to the loader's menu, where the PC can start the next build.
        if !menu_after_crash && link::last_use().is_some() {
            menu_after_crash = true;
            set_menu_flag(true);
        }
        let idle = link::last_use().map_or(now, |t| t.elapsed());
        if screen.is_none() && screen_is_ours {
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
            let left = RUN_LIMIT.saturating_sub(idle).as_secs();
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
            write_history();
            next_log = now + Duration::from_secs(10);
        }
        if keys.power_pressed() {
            power_off("power button", log_ready, picture_at);
        }
        if idle >= RUN_LIMIT {
            power_off("time limit", log_ready, picture_at);
        }
        match link::wish() {
            Some(link::Wish::Off) => power_off("asked by the PC", log_ready, picture_at),
            Some(link::Wish::Reboot(reason)) => restart(reason.as_deref(), log_ready, picture_at),
            Some(link::Wish::Kexec) => {
                finish("starting a new kernel", false, log_ready, picture_at);
                unsafe { libc::reboot(libc::LINUX_REBOOT_CMD_KEXEC) };
                say("the new kernel didn't start");
            }
            Some(link::Wish::Screen(ours)) => {
                screen_is_ours = ours;
                if !ours {
                    screen = None;
                }
            }
            Some(link::Wish::Stall) => {
                say("standing still, as asked");
                stall = true;
            }
            None => {}
        }
        if let Some((zone, t)) = facts::hottest().filter(|h| h.1 >= TOO_HOT_C) {
            power_off(&format!("{zone} at {t:.0} C"), log_ready, picture_at);
        }
        std::thread::sleep(Duration::from_millis(if screen.is_some() || !screen_is_ours { 50 } else { 10 }));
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

/// Adds a line on charge and temperatures; a new start begins a new file and keeps the last one.
fn write_history() {
    static BEGUN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let path = format!("{LOG_DIR}/history.csv");
    let begun = BEGUN.swap(true, std::sync::atomic::Ordering::Relaxed);
    if !begun {
        let _ = fs::rename(&path, format!("{LOG_DIR}/history-before.csv"));
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&path) {
        let head = if begun { "" } else { facts::HISTORY_HEAD };
        let _ = f.write_all(format!("{head}{}", facts::history()).as_bytes()).and_then(|()| f.sync_all());
    }
}

/// The last log, and everything written out.
/// `menu`: the loader's menu is where this leads, so a crash on the way down must end there too.
fn finish(why: &str, menu: bool, log_ready: bool, picture_at: Option<(f64, f64)>) {
    say(why);
    if log_ready {
        write_log(picture_at);
        let dir = std::ffi::CString::new(LOG_DIR).unwrap();
        unsafe { libc::umount(dir.as_ptr()) };
    }
    set_menu_flag(menu);
    stop_audio_dsp();
    // The answer to the PC is still on its way.
    std::thread::sleep(Duration::from_millis(200));
    unsafe { libc::sync() };
}

/// The kernel leaves the audio DSP running over a restart, and it may then disturb the loader (its USB transfers broke off).
/// Waits 5 s at most, so a DSP that doesn't stop can't hold up the restart.
fn stop_audio_dsp() {
    let (done, stopped) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        // The sound card and the headphone codec's buses first: they run on the DSP's power, and the chip resets when they are
        // used without it.
        for driver in ["snd-sc8280xp", "qcom-soundwire"] {
            let dir = format!("/sys/bus/platform/drivers/{driver}");
            for e in fs::read_dir(&dir).into_iter().flatten().flatten().filter(|e| e.path().join("driver").exists()) {
                let _ = fs::write(format!("{dir}/unbind"), e.file_name().as_encoded_bytes());
            }
        }
        for e in fs::read_dir("/sys/class/remoteproc").into_iter().flatten().flatten() {
            let state = e.path().join("state");
            if fs::read_to_string(&state).is_ok_and(|s| s.trim() == "running") {
                if let Err(e) = fs::write(&state, "stop") {
                    say(&format!("audio DSP not stopped: {e}"));
                }
            }
        }
        let _ = done.send(());
    });
    if stopped.recv_timeout(Duration::from_secs(5)).is_err() {
        say("audio DSP not stopped within 5 s");
    }
}

/// In the small kernel that takes over after a crash: what the crashed one left goes to the card, then back to the loader's menu.
fn save_crash_log() -> ! {
    let start = Instant::now();
    let mut ready = false;
    while !ready && start.elapsed() < Duration::from_secs(10) {
        ready = mount_log();
        std::thread::sleep(Duration::from_millis(50));
    }
    if ready {
        for e in fs::read_dir("/sys/fs/pstore").into_iter().flatten().flatten() {
            let name = format!("crash-{}.txt", e.file_name().to_string_lossy());
            if let (Ok(data), Ok(mut f)) = (fs::read(e.path()), File::create(format!("{LOG_DIR}/{name}"))) {
                let _ = f.write_all(&data).and_then(|()| f.sync_all());
            }
        }
        let _ = fs::write(format!("{LOG_DIR}/crash-kernel.txt"), facts::kernel_log());
        let dir = std::ffi::CString::new(LOG_DIR).unwrap();
        unsafe { libc::umount(dir.as_ptr()) };
    }
    set_menu_flag(true);
    unsafe {
        libc::sync();
        libc::reboot(libc::RB_AUTOBOOT);
    }
    wait_forever()
}

/// The restart reason "bootloader" in the power chip's memory (pmk8550.dtsi: reboot-reason, byte 0x48, bits 1 to 7).
/// The kernel writes it only on an orderly restart; set early, it counts after a crash too. The loader clears it.
fn set_menu_flag(on: bool) {
    const AT: u64 = 0x48;
    let run = || -> std::io::Result<()> {
        let f = OpenOptions::new().read(true).write(true).open("/sys/bus/nvmem/devices/spmi_sdam0/nvmem")?;
        let mut b = [0u8];
        f.read_exact_at(&mut b, AT)?;
        let new = b[0] & 1 | if on { 2 << 1 } else { 0 };
        if new != b[0] { f.write_all_at(&[new], AT) } else { Ok(()) }
    };
    if let Err(e) = run() {
        say(&format!("restart reason: {e}"));
    }
}

/// Restarts; the reason is for the loader ("bootloader": its menu and fastboot).
fn restart(reason: Option<&str>, log_ready: bool, picture_at: Option<(f64, f64)>) -> ! {
    finish(&format!("restarting, reason {reason:?}"), reason == Some("bootloader"), log_ready, picture_at);
    unsafe {
        if let Some(r) = reason.and_then(|r| std::ffi::CString::new(r).ok()) {
            let (one, two) = (libc::LINUX_REBOOT_MAGIC1, libc::LINUX_REBOOT_MAGIC2);
            libc::syscall(libc::SYS_reboot, one, two, libc::LINUX_REBOOT_CMD_RESTART2, r.as_ptr());
        }
        libc::reboot(libc::RB_AUTOBOOT);
    }
    wait_forever()
}

fn power_off(why: &str, log_ready: bool, picture_at: Option<(f64, f64)>) -> ! {
    finish(&format!("switching off: {why}"), false, log_ready, picture_at);
    unsafe { libc::reboot(libc::RB_POWER_OFF) };
    wait_forever()
}

fn wait_forever() -> ! {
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
