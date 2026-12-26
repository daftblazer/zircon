//! The screen's brightness, in 16 steps that look about equally far apart.
use std::fs;
use std::path::{Path, PathBuf};

use crate::rest::Light;

const FILE: &str = "/saves/system/brightness.txt";
const STEPS: i64 = 16;
/// A quarter of the full light: comfortable indoors.
pub const AT_START: i64 = 8;
const DIM: i64 = 2;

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

/// Dims, darkens or lights the panel again. The chosen step is `kept` while it is dimmed; dark is the panel's own switch.
pub fn rest(from: Light, to: Light, kept: &mut Option<i64>) {
    let Some((dir, max)) = device() else { return };
    if to == Light::Full {
        if let Some(s) = kept.take() {
            set(s);
        }
    } else if from == Light::Full {
        *kept = chosen(&dir, max);
        set(kept.map_or(DIM, |s| s.min(DIM)));
    }
    if (from == Light::Dark) != (to == Light::Dark) {
        // FB_BLANK_POWERDOWN, FB_BLANK_UNBLANK
        let _ = fs::write(dir.join("bl_power"), if to == Light::Dark { "4" } else { "0" });
    }
}

fn chosen(dir: &Path, max: i64) -> Option<i64> {
    Some(step(fs::read_to_string(dir.join("brightness")).ok()?.trim().parse().ok()?, max))
}

/// False while the screen isn't there yet.
pub fn set(to: i64) -> bool {
    device().is_some_and(|(dir, max)| fs::write(dir.join("brightness"), raw(to.clamp(1, STEPS), max).to_string()).is_ok())
}

/// The step chosen the last time, once the saves partition is there.
pub fn start() {
    if let Some(s) = fs::read_to_string(FILE).ok().and_then(|s| s.trim().parse().ok()) {
        set(s);
    }
}

/// For the interface: the step, as percent of the brightest.
pub fn percent() -> i64 {
    device().and_then(|(dir, max)| chosen(&dir, max)).map_or(0, |s| s * 100 / STEPS)
}

pub fn change(by: i32) {
    if let Some(now) = device().and_then(|(dir, max)| chosen(&dir, max)) {
        let to = (now + i64::from(by)).clamp(1, STEPS);
        if set(to) && crate::saves_mounted() {
            let _ = crate::keep(FILE, &to.to_string());
        }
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
