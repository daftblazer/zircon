//! The screen's brightness, in 16 steps that look about equally far apart.
use std::fs;
use std::path::PathBuf;

const STEPS: i64 = 16;
/// A quarter of the full light: comfortable indoors.
pub const AT_START: i64 = 8;

fn raw(step: i64, max: i64) -> i64 {
    (max * step * step / (STEPS * STEPS)).max(1)
}

fn step(raw_now: i64, max: i64) -> i64 {
    (1..=STEPS).min_by_key(|&s| (raw(s, max) - raw_now).abs()).unwrap()
}

fn device() -> Option<(PathBuf, i64)> {
    // The panel's own control (named after its DSI port); the PWM one beside it changes nothing on this device.
    let dir = fs::read_dir("/sys/class/backlight").ok()?.flatten().map(|e| e.path()).find(|p| p.to_string_lossy().contains("dsi"))?;
    let max = fs::read_to_string(dir.join("max_brightness")).ok()?.trim().parse().ok()?;
    Some((dir, max))
}

/// False while the screen isn't there yet.
pub fn set(to: i64) -> bool {
    device().is_some_and(|(dir, max)| fs::write(dir.join("brightness"), raw(to.clamp(1, STEPS), max).to_string()).is_ok())
}

pub fn change(by: i32) {
    let now = device().and_then(|(dir, max)| Some(step(fs::read_to_string(dir.join("brightness")).ok()?.trim().parse().ok()?, max)));
    if let Some(now) = now {
        set(now + i64::from(by));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_step_is_found_again_and_rises() {
        for s in 1..=STEPS {
            assert_eq!(step(raw(s, 4095), 4095), s);
            assert!(s == 1 || raw(s, 4095) > raw(s - 1, 4095));
        }
        assert_eq!(raw(STEPS, 4095), 4095);
        assert_eq!(raw(AT_START, 4095), 1023);
    }
}
