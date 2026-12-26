//! Crashes the kernel on purpose when the main loop stands still: a crash restarts the device (see main.rs).
//! There is no hardware watchdog: this chip's hypervisor takes the calls for one and never counts.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

const SECONDS: u64 = 20;
static BEATS: AtomicU64 = AtomicU64::new(0);

/// The main loop is alive.
pub fn beat() {
    BEATS.fetch_add(1, Ordering::Relaxed);
}

/// Starts watching the main loop, and has the kernel panic when a processor is stuck.
pub fn watch_main_loop() {
    let _ = std::fs::write("/proc/sys/kernel/panic_on_rcu_stall", "1");
    let _ = std::thread::Builder::new().name("watch".into()).spawn(|| {
        let mut last = 0;
        loop {
            std::thread::sleep(Duration::from_secs(SECONDS));
            let now = BEATS.load(Ordering::Relaxed);
            if now == last {
                crate::say("the main loop stands still: crashing on purpose");
                let _ = std::fs::write("/proc/sysrq-trigger", "c");
            }
            last = now;
        }
    });
}
