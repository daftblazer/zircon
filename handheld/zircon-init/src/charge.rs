//! Switched off, but on the cable: only the battery's picture, then a dark screen. The loader starts the system when a cable is plugged
//! into a device that is off, and again when it is switched off on the cable; neither may start the game.
use std::fs;
use std::time::Duration;

use crate::canvas::{Canvas, H, W};
use crate::rest::Light;

/// Left by an orderly switch-off, taken away at the next start.
const OFF: &str = "/saves/system/off";
const SHOWN: Duration = Duration::from_secs(8);
/// Without the cable for this long: off for real. Plugs wobble.
pub const UNPLUGGED: Duration = Duration::from_secs(2);
/// With less than this it charges first, however it was started.
const EMPTY_PERCENT: i64 = 3;

fn number(what: &str) -> Option<i64> {
    fs::read_to_string(format!("/sys/class/power_supply/qcom-battmgr-{what}")).ok()?.trim().parse().ok()
}

/// Whether the cable gives power; None until the battery's firmware answers.
pub fn plugged() -> Option<bool> {
    number("usb/online").map(|n| n == 1)
}

pub fn percent() -> Option<i64> {
    number("bat/capacity")
}

pub fn note_off() {
    let _ = crate::keep(OFF, "");
}

/// Whether the device was switched off before this start; asked once.
pub fn was_off() -> bool {
    fs::remove_file(OFF).is_ok()
}

/// Whether this start is only for charging: someone who plugs in a switched-off device doesn't want to play yet.
pub fn only(was_off: bool, plugged: Option<bool>, percent: Option<i64>) -> bool {
    plugged == Some(true) && (was_off || percent.is_some_and(|p| p <= EMPTY_PERCENT))
}

pub fn light(untouched: Duration) -> Light {
    if untouched < SHOWN { Light::Full } else { Light::Dark }
}

pub fn picture(c: &mut Canvas, percent: Option<i64>) {
    const GREY: u32 = 0x9a9aa4;
    let (w, h, edge) = (420, 200, 10);
    let (x, y) = ((W - w) / 2, H / 2 - 180);
    c.px.fill(0);
    c.rect(x, y, w, h, GREY);
    c.rect(x + edge, y + edge, w - 2 * edge, h - 2 * edge, 0);
    c.rect(x + w + 6, y + 60, 18, h - 120, GREY);
    let p = percent.unwrap_or(0).clamp(0, 100) as usize;
    let inside = w - 4 * edge;
    c.rect(x + 2 * edge, y + 2 * edge, inside * p / 100, h - 4 * edge, if p <= 15 { 0xe05050 } else { 0x4cc070 });
    let mut middle = |y: usize, scale: usize, rgb: u32, s: &str| c.text((W - s.len() * 8 * scale) / 2, y, scale, rgb, s);
    middle(y + h + 60, 10, 0xffffff, &percent.map_or("...".into(), |p| format!("{p} %")));
    middle(y + h + 200, 4, GREY, "Hold the power button to play");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cable_alone_starts_no_game() {
        assert!(only(true, Some(true), Some(80)));
        // Switched on by hand, restarted on the cable, nothing known yet.
        assert!(!only(true, Some(false), Some(80)) && !only(false, Some(true), Some(80)) && !only(true, None, None));
        // Ran empty: nobody switched it off.
        assert!(only(false, Some(true), Some(2)) && !only(false, Some(false), Some(2)));
    }

    #[test]
    fn the_picture_goes_dark() {
        assert_eq!([light(Duration::from_secs(7)), light(SHOWN)], [Light::Full, Light::Dark]);
        let mut c = Canvas::new();
        for p in [None, Some(0), Some(100), Some(250)] {
            picture(&mut c, p);
        }
    }
}
