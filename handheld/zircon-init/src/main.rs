//! Zircon's PID 1. For now: shows a test picture, writes a log to the card and switches off on the power button.

mod canvas;
mod charge;
mod clock;
mod clocks;
mod desk;
mod facts;
mod keys;
mod light;
mod link;
mod play;
mod rest;
mod screen;
mod sleep;
mod sound;
mod watchdog;

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Switches itself off this long after its start or the PC's last request, so a device that shows nothing doesn't run its battery down.
/// Using the device's buttons counts too.
const RUN_LIMIT: Duration = Duration::from_secs(600);
/// The same while a program has the screen: switching off loses what isn't saved.
const RUN_LIMIT_PROGRAM: Duration = Duration::from_secs(3600);
/// Off at this temperature, whatever the kernel's own limits do.
const TOO_HOT_C: f64 = 95.0;
/// The card, its game and the sound service are looked for this long.
const CARD_WAIT: Duration = Duration::from_secs(15);
const LOG_LABEL: &str = "zircon-log";
const LOG_DIR: &str = "/log";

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
        eprintln!("zircon-init runs as PID 1 (or with --picture FILE.ppm, --link PORT)");
        std::process::exit(2);
    }
    let start = Instant::now();
    mount("devtmpfs", "/dev", "devtmpfs", 0);
    mount("proc", "/proc", "proc", 0);
    mount("sysfs", "/sys", "sysfs", 0);
    mount("debugfs", "/sys/kernel/debug", "debugfs", 0);
    say(&format!("zircon-init {} at {:.2} s after the kernel's start", env!("CARGO_PKG_VERSION"), facts::uptime()));
    let _ = std::fs::create_dir_all("/dev/shm");
    mount("tmpfs", "/dev/shm", "tmpfs", 0);
    mount("tmpfs", "/tmp", "tmpfs", 0);
    mount("tmpfs", "/run", "tmpfs", 0);
    mount("pstore", "/sys/fs/pstore", "pstore", 0);
    if fs::read_to_string("/proc/cmdline").unwrap_or_default().split_whitespace().any(|w| w == "zircon.savelog") {
        save_crash_log();
    }
    link::start();
    sound::start();
    watchdog::watch_main_loop();

    let mut stall = false;
    let mut lit = false;
    let mut screen_is_ours = true;
    let mut menu_after_crash = false;
    let mut screen: Option<screen::Screen> = None;
    let mut last_error = String::new();
    let mut picture_at: Option<(f64, f64)> = None;
    let mut log_ready = false;
    let mut next_log = Duration::ZERO;
    let mut next_draw = Duration::ZERO;
    let (mut game_ready, mut saves_ready, mut game_sought, mut game_wanted) = (false, false, false, false);
    let mut game: Option<std::process::Child> = None;
    let mut keys = keys::Keys::default();
    let mut light = rest::Light::Full;
    let mut kept_light = None;
    let mut own_light = false;
    let mut desk = desk::Desk::default();
    let mut charging = false;
    let mut plugged_at = Instant::now();
    let mut was_off = false;
    let mut failed_starts = 0;
    let mut rest_until: Option<Option<Duration>> = None;
    // The picture and its light start anew when the screen changes hands.
    let mut screen_since = Instant::now();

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
        let idle = link::last_use().max(keys.touched()).map_or(now, |t| t.elapsed());
        let run_limit = if screen_is_ours { RUN_LIMIT } else { RUN_LIMIT_PROGRAM };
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
            let left = run_limit.saturating_sub(idle).as_secs();
            let dark = light == rest::Light::Dark;
            // Black as well as unlit: the pixels must be off whatever the panel makes of brightness 0.
            // Nothing until the game is there: a second of anything else is only a flicker.
            let shown = s.show(|c| match (dark || !game_sought, charging) {
                (true, _) => c.px.fill(0),
                (_, true) => charge::picture(c, charge::percent()),
                _ => canvas::test_picture(c, &facts::lines(picture_at, left)),
            });
            match shown {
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
            next_draw = now + Duration::from_secs(if dark { 30 } else { 1 });
        }
        if !log_ready {
            log_ready = mount_log();
        }
        // The game's partitions come with the card, moments after the start.
        if !game_sought && now < CARD_WAIT {
            game_ready |= mount_part(play::GAME_LABEL, play::GAME_DIR, "ext4", libc::MS_RDONLY | libc::MS_NOATIME);
            if !saves_ready && mount_part(play::SAVES_LABEL, play::SAVES_DIR, "ext4", libc::MS_NOATIME) {
                saves_ready = true;
                SAVES_MOUNTED.store(true, Ordering::Relaxed);
                clock::start();
                was_off = charge::was_off();
            }
            // Without its saves a game doesn't start: what is played would be lost.
            let plugged = charge::plugged();
            if game_ready && saves_ready && sound::ready() && (plugged.is_some() || !was_off) {
                game_sought = true;
                charging = charge::only(was_off, plugged, charge::percent());
                game_wanted = !charging;
                if charging {
                    say("only charging");
                    screen_since = Instant::now();
                    next_draw = Duration::ZERO;
                }
            }
        } else if !game_sought {
            game_sought = true;
            if game_ready {
                say(&format!("the game doesn't start: saves partition {saves_ready}, sound {}", sound::ready()));
                game_wanted = saves_ready;
            }
        }
        if std::mem::take(&mut game_wanted) && game.is_none() {
            screen = None;
            match play::find().and_then(|g| play::start(&g)) {
                Ok(child) => {
                    say(&format!("game started {:.2} s after the kernel's start", facts::uptime()));
                    game = Some(child);
                    screen_is_ours = false;
                    screen_since = Instant::now();
                    clocks::keep_awake(true);
                }
                Err(e) => say(&format!("the game doesn't start: {e}")),
            }
        }
        if let Some(status) = game.as_mut().and_then(|g| g.try_wait().ok().flatten()) {
            say(&format!("the game ended: {status}"));
            game_over(&mut game, log_ready);
            // One that failed right at its start gets two more tries before our own picture comes.
            if status.success() || screen_since.elapsed() > Duration::from_secs(5) {
                failed_starts = 0;
            } else {
                failed_starts += 1;
                game_wanted = failed_starts < 3;
            }
            screen_is_ours = !game_wanted;
            screen_since = Instant::now();
        }
        if log_ready && now >= next_log {
            write_log(picture_at);
            write_history();
            next_log = now + Duration::from_secs(10);
        }
        if !lit {
            lit = light::set(light::AT_START);
        }
        if lit && saves_ready && !own_light {
            own_light = true;
            light::start();
        }
        let presses = keys.presses();
        let was_dark = light == rest::Light::Dark;
        let untouched = keys.touched().max(Some(screen_since)).map_or(now, |t| t.elapsed());
        let new_light = if charging { charge::light(untouched) } else { rest::light(untouched) };
        if lit && new_light != light {
            light::rest(light, new_light, &mut kept_light);
            light = new_light;
            next_draw = Duration::ZERO;
        }
        // On a dark screen a button only wakes it; letting go of it doesn't count either.
        if was_dark && !charging {
            keys.forget_power();
        }
        let mut off: Option<&str> = None;
        if charging {
            if charge::plugged() != Some(false) {
                plugged_at = Instant::now();
            } else if plugged_at.elapsed() >= charge::UNPLUGGED {
                power_off("unplugged after charging", log_ready, picture_at);
            }
            if presses.contains(&keys::Press::PowerLong) {
                say("switched on while charging");
                charging = false;
                game_wanted = true;
                screen_since = Instant::now();
            }
        }
        let awake = !was_dark && !charging && !game_wanted;
        for press in presses.into_iter().filter(|_| awake) {
            match press {
                keys::Press::Power => rest_until = Some(None),
                keys::Press::PowerLong => off = Some("power button"),
                keys::Press::Volume(by) => sound::change(by),
                keys::Press::Brightness(by) => light::change(by),
            }
        }
        for ask in desk.asks() {
            match ask {
                desk::Ask::Volume(by) => sound::change(by),
                desk::Ask::Brightness(by) => light::change(by),
                desk::Ask::Sleep => rest_until = Some(None),
                desk::Ask::Off => off = Some("asked by the interface"),
            }
        }
        if idle >= run_limit && !charging {
            off = Some("time limit");
        }
        let wish = link::wish();
        if matches!(wish, Some(link::Wish::Off)) {
            off = Some("asked by the PC");
        }
        if let Some(why) = off.filter(|_| !charging) {
            game_over(&mut game, log_ready);
            if charge::plugged() != Some(true) {
                power_off(why, log_ready, picture_at);
            }
            // On the cable the loader would start it again at once.
            say(&format!("off, but charging: {why}"));
            charging = true;
            game_wanted = false;
            screen_is_ours = true;
            screen_since = Instant::now();
            next_draw = Duration::ZERO;
        }
        if matches!(wish, Some(link::Wish::Reboot(_) | link::Wish::Kexec)) {
            game_over(&mut game, log_ready);
        }
        match wish {
            Some(link::Wish::Reboot(reason)) => restart(reason.as_deref(), log_ready, picture_at),
            Some(link::Wish::Kexec) => {
                finish("starting a new kernel", false, log_ready, picture_at);
                unsafe { libc::reboot(libc::LINUX_REBOOT_CMD_KEXEC) };
                say("the new kernel didn't start");
            }
            Some(link::Wish::Screen(ours)) => {
                screen_is_ours = ours;
                screen_since = Instant::now();
                clocks::keep_awake(!ours);
                if !ours {
                    screen = None;
                }
            }
            Some(link::Wish::Sleep(limit)) => rest_until = Some(limit),
            Some(link::Wish::Game(true)) => {
                charging = false;
                game_wanted = true;
            }
            Some(link::Wish::Game(false)) => {
                game_over(&mut game, log_ready);
                screen_is_ours = true;
                screen_since = Instant::now();
            }
            Some(link::Wish::Stall) => {
                say("standing still, as asked");
                stall = true;
            }
            Some(link::Wish::Off) | None => {}
        }
        if let Some(limit) = rest_until.take() {
            say("going to sleep");
            unsafe { libc::sync() };
            // Let the PC have its answer.
            std::thread::sleep(Duration::from_millis(200));
            let why = sleep::sleep(limit, || keys.power_pressed());
            keys.touch();
            next_draw = Duration::ZERO;
            if why == sleep::Woken::BatteryEmpty {
                game_over(&mut game, log_ready);
                power_off("battery empty", log_ready, picture_at);
            }
        }
        if let Some((zone, t)) = facts::hottest().filter(|h| h.1 >= TOO_HOT_C) {
            game_over(&mut game, log_ready);
            power_off(&format!("{zone} at {t:.0} C"), log_ready, picture_at);
        }
        std::thread::sleep(Duration::from_millis(if charging && light == rest::Light::Dark { 200 } else if screen.is_some() || !screen_is_ours { 50 } else { 10 }));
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

static SAVES_MOUNTED: AtomicBool = AtomicBool::new(false);

fn saves_mounted() -> bool {
    SAVES_MOUNTED.load(Ordering::Relaxed)
}

/// Writes a small file so that either the old or the new one is there, whenever the power goes.
fn keep(path: &str, text: &str) -> std::io::Result<()> {
    if let Some(dir) = std::path::Path::new(path).parent() {
        fs::create_dir_all(dir)?;
    }
    let new = format!("{path}.new");
    let mut f = File::create(&new)?;
    f.write_all(text.as_bytes())?;
    f.sync_all()?;
    fs::rename(&new, path)
}

/// A line in the kernel's log, which ends up in the log on the card.
fn say(msg: &str) {
    if let Ok(mut f) = OpenOptions::new().write(true).open("/dev/kmsg") {
        let _ = f.write_all(format!("<5>zircon: {msg}\n").as_bytes());
    }
}

fn mount(src: &str, dir: &str, kind: &str, flags: libc::c_ulong) -> bool {
    let c = |s: &str| std::ffi::CString::new(s).unwrap();
    let (s, d, k) = (c(src), c(dir), c(kind));
    unsafe { libc::mount(s.as_ptr(), d.as_ptr(), k.as_ptr(), flags, std::ptr::null()) == 0 }
}

/// Ends the game if it still runs; what it wrote is on the card and its last words are in the log.
fn game_over(game: &mut Option<std::process::Child>, log_ready: bool) {
    let Some(mut child) = game.take() else { return };
    play::end(&mut child);
    clocks::keep_awake(false);
    if log_ready {
        let _ = fs::copy("/run/zircon-handheld/game.txt", format!("{LOG_DIR}/game.txt"));
    }
    unsafe { libc::sync() };
}

fn mount_log() -> bool {
    if internal() {
        // No partition of its own there: a folder beside the saves.
        let dir = format!("{}/log", play::SAVES_DIR);
        return SAVES_MOUNTED.load(Ordering::Relaxed) && fs::create_dir_all(&dir).is_ok() && mount(&dir, LOG_DIR, "", libc::MS_BIND);
    }
    mount_part(LOG_LABEL, LOG_DIR, "vfat", libc::MS_NOATIME)
}

/// Whether this Zircon was started from the internal storage: its boot entry there says so. Else it lives on the card.
fn internal() -> bool {
    static SAID: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SAID.get_or_init(|| fs::read_to_string("/proc/cmdline").unwrap_or_default().split_whitespace().any(|w| w == "zircon.disk=internal"))
}

/// The disk to look on and the partition's name: the same names on the internal storage and on a test card. Internally the log has no
/// partition of its own, and an empty name matches none.
fn part_name(label: &str, internal: bool) -> (&'static str, &str) {
    match (internal, label) {
        (false, _) => ("mmcblk", label),
        (true, LOG_LABEL) => ("sd", ""),
        (true, _) => ("sd", label),
    }
}

/// Mounts one of Zircon's partitions: found by its name, on the disk Zircon was started from. True if it is there already.
fn mount_part(label: &str, dir_to: &str, kind: &str, flags: libc::c_ulong) -> bool {
    if fs::read_to_string("/proc/mounts").unwrap_or_default().lines().any(|l| l.split(' ').nth(1) == Some(dir_to)) {
        return true;
    }
    let (disk, part) = part_name(label, internal());
    let Ok(dir) = fs::read_dir("/sys/class/block") else { return false };
    for e in dir.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let uevent = fs::read_to_string(e.path().join("uevent")).unwrap_or_default();
        if name.starts_with(disk) && uevent.lines().any(|l| l == format!("PARTNAME={part}")) {
            let ok = mount(&format!("/dev/{name}"), dir_to, kind, flags);
            if ok {
                say(&format!("{label} is {name}"));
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
    sound::stop();
    let saves = std::ffi::CString::new(play::SAVES_DIR).unwrap();
    SAVES_MOUNTED.store(false, Ordering::Relaxed);
    unsafe { libc::umount(saves.as_ptr()) };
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
    if saves_mounted() {
        charge::note_off();
    }
    finish(&format!("switching off: {why}"), false, log_ready, picture_at);
    unsafe { libc::reboot(libc::RB_POWER_OFF) };
    wait_forever()
}

fn wait_forever() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn partitions_are_looked_for_on_the_disk_zircon_started_from() {
        assert_eq!(part_name(play::GAME_LABEL, false), ("mmcblk", "zircon-game"));
        assert_eq!(part_name(play::GAME_LABEL, true), ("sd", "zircon-game"));
        assert_eq!(part_name(play::SAVES_LABEL, true), ("sd", "zircon-saves"));
        // An empty name matches no partition.
        assert_eq!(part_name(LOG_LABEL, true).1, "");
    }
}
