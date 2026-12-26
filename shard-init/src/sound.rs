//! Sound: PipeWire moves it between speakers and headphones, WirePlumber decides which. Shard keeps both running.
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Duration;

/// Where programs find PipeWire (their XDG_RUNTIME_DIR).
pub const RUNTIME_DIR: &str = "/run/shard";
static WANTED: AtomicBool = AtomicBool::new(true);
static STEPS: AtomicI32 = AtomicI32::new(0);

fn command(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("XDG_RUNTIME_DIR", RUNTIME_DIR)
        // Here WirePlumber keeps the volumes, one for the speakers and one for the headphones.
        .env("XDG_STATE_HOME", if crate::saves_mounted() { "/saves/shard/sound" } else { "/run/shard/state" })
        .env("HOME", "/run/shard")
        .stdin(Stdio::null());
    c
}

fn service(program: &str) -> Option<Child> {
    let mut c = command(program);
    // The sound mustn't wait behind a game.
    unsafe {
        c.pre_exec(|| {
            libc::setpriority(libc::PRIO_PROCESS, 0, -11);
            Ok(())
        });
    }
    c.spawn().map_err(|e| crate::say(&format!("{program}: {e}"))).ok()
}

pub fn start() {
    std::thread::spawn(|| {
        let _ = std::fs::create_dir_all("/run/shard/state");
        // The volumes lie on the saves partition, which comes a moment after the start. The sound card takes longer.
        for _ in 0..60 {
            if crate::saves_mounted() {
                let _ = std::fs::create_dir_all("/saves/shard/sound");
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        // The sound service finds the card through udev.
        let _ = command("udevd").arg("--daemon").status();
        let _ = command("udevadm").args(["trigger", "--action=add"]).status();
        let programs = ["pipewire", "wireplumber"];
        let mut running: [Option<Child>; 2] = [None, None];
        while WANTED.load(Ordering::Relaxed) {
            for (child, program) in running.iter_mut().zip(programs) {
                match child.as_mut().map(Child::try_wait) {
                    Some(Ok(None)) => continue,
                    Some(end) => crate::say(&format!("{program} ended: {end:?}")),
                    None => {}
                }
                *child = service(program);
            }
            // Ended ones start again a second later, not at once: one that can't run mustn't keep the processor busy.
            for _ in 0..20 {
                let by = STEPS.swap(0, Ordering::Relaxed);
                if by != 0 {
                    let to = format!("{}%{}", by.abs() * 5, if by > 0 { '+' } else { '-' });
                    let _ = command("wpctl").args(["set-volume", "-l", "1.0", "@DEFAULT_AUDIO_SINK@", &to]).status();
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        for child in running.iter_mut().flatten() {
            let _ = child.kill();
            let _ = child.wait();
        }
        WANTED.store(true, Ordering::Relaxed);
    });
}

/// Whether programs can reach the sound service.
pub fn ready() -> bool {
    std::path::Path::new(RUNTIME_DIR).join("pipewire-0").exists()
}

/// Louder or quieter by so many steps of 5 %.
pub fn change(by: i32) {
    STEPS.fetch_add(by, Ordering::Relaxed);
}

/// Before the audio DSP stops: nobody may play any more. Waits 2 s at most.
pub fn stop() {
    WANTED.store(false, Ordering::Relaxed);
    for _ in 0..40 {
        if WANTED.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
