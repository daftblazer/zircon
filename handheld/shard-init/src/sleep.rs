//! Sleep: everything stands still in memory (the kernel's s2idle) until the power button is pressed.
use std::fs;
use std::time::{Duration, Instant};

const ALARM: &str = "/sys/class/rtc/rtc0/wakealarm";
/// Awake this often to look at the battery.
const LOOK_EVERY_S: i64 = 1800;
/// At this charge it switches off instead of sleeping on: an empty battery would cut the power off anyway, at a worse moment.
const EMPTY_PERCENT: i64 = 3;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Woken {
    Button,
    /// The time the PC gave for a test is over.
    Time,
    BatteryEmpty,
    /// The kernel can't sleep right now.
    Failed,
}

/// What to do after a wake-up; None: sleep on.
fn after(button: bool, asleep: Duration, limit: Option<Duration>, percent: Option<i64>, charging: bool) -> Option<Woken> {
    if button {
        Some(Woken::Button)
    } else if limit.is_some_and(|l| asleep >= l) {
        Some(Woken::Time)
    } else if !charging && percent.is_some_and(|p| p <= EMPTY_PERCENT) {
        Some(Woken::BatteryEmpty)
    } else {
        None
    }
}

/// Only the power button and the clock may wake it: the charger's chip reports something every few seconds.
fn only_button_and_clock_wake() {
    for w in fs::read_dir("/sys/class/wakeup").into_iter().flatten().flatten() {
        let name = fs::read_to_string(w.path().join("name")).unwrap_or_default();
        if !name.contains("pwrkey") && !name.contains("rtc") {
            let _ = fs::write(w.path().join("device/power/wakeup"), "disabled");
        }
    }
}

fn set_alarm(seconds: i64) {
    let _ = fs::write(ALARM, "0");
    if let Err(e) = fs::write(ALARM, format!("+{seconds}")) {
        crate::say(&format!("sleep: no alarm: {e}"));
    }
}

/// Counts on while the device sleeps, unlike Instant.
fn since_start() -> Duration {
    let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut t) };
    Duration::new(t.tv_sec.unsigned_abs(), t.tv_nsec as u32)
}

/// Sleeps until something is to be done. `button`: whether the power button was pressed since it was last asked.
pub fn sleep(limit: Option<Duration>, mut button: impl FnMut() -> bool) -> Woken {
    let began = since_start();
    only_button_and_clock_wake();
    let _ = fs::write("/sys/power/mem_sleep", "s2idle");
    let mut wakes = 0;
    let mut failures = 0;
    loop {
        let left = limit.map(|l| l.saturating_sub(since_start() - began).as_secs() as i64);
        set_alarm(left.unwrap_or(LOOK_EVERY_S).clamp(1, LOOK_EVERY_S));
        if let Err(e) = fs::write("/sys/power/state", "mem") {
            failures += 1;
            crate::say(&format!("sleep: {e}"));
            if failures == 5 {
                return Woken::Failed;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        wakes += 1;
        // The button's press arrives a moment after the wake-up it caused.
        let up = Instant::now();
        let mut pressed = button();
        while !pressed && up.elapsed() < Duration::from_millis(150) {
            std::thread::sleep(Duration::from_millis(10));
            pressed = button();
        }
        let number = |f: &str| fs::read_to_string(format!("/sys/class/power_supply/{f}")).ok()?.trim().parse::<i64>().ok();
        let asleep = since_start() - began;
        let percent = number("qcom-battmgr-bat/capacity");
        if let Some(why) = after(pressed, asleep, limit, percent, number("qcom-battmgr-usb/online") == Some(1)) {
            let _ = fs::write(ALARM, "0");
            crate::say(&format!("slept {:.0} s, up {wakes} times, woken by {why:?}, battery {percent:?} %", asleep.as_secs_f64()));
            return why;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reasons_wake_it() {
        let (s, none) = (Duration::from_secs, None);
        assert_eq!(after(false, s(9999), none, Some(50), false), None);
        assert_eq!(after(true, s(1), none, Some(50), false), Some(Woken::Button));
        assert_eq!(after(false, s(10), Some(s(10)), Some(50), false), Some(Woken::Time));
        assert_eq!(after(false, s(9), Some(s(10)), Some(3), false), Some(Woken::BatteryEmpty));
        assert_eq!(after(false, s(9), Some(s(10)), Some(3), true), None);
        assert_eq!(after(false, s(9), none, none.map(|_: Duration| 0), false), None);
    }
}
