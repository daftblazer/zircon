//! Date and time. The power chip counts seconds even while the device is off, but nobody may set it: Zircon keeps how far it is
//! from the real time on the saves partition, and learns the real time from the PC (tools/rp6 tells it on every call).
use std::fs;
use std::sync::Mutex;

const FILE: &str = "/saves/system/clock.txt";
/// The time zone as a rule ("CET-1CEST,M3.5.0,M10.5.0/3"), so no zone files are needed.
static ZONE: Mutex<Option<String>> = Mutex::new(None);

pub fn zone() -> Option<String> {
    ZONE.lock().unwrap().clone()
}

fn chip() -> Option<i64> {
    fs::read_to_string("/sys/class/rtc/rtc0/since_epoch").ok()?.trim().parse().ok()
}

fn set(unix: i64) -> bool {
    let t = libc::timeval { tv_sec: unix, tv_usec: 0 };
    unsafe { libc::settimeofday(&t, std::ptr::null()) == 0 }
}

fn parse(kept: &str) -> Option<(i64, Option<String>)> {
    let mut lines = kept.lines();
    let ahead = lines.next()?.trim().parse().ok()?;
    Some((ahead, lines.next().and_then(good_zone)))
}

/// It ends up in a game's environment: only what such a rule can hold.
fn good_zone(z: &str) -> Option<String> {
    let fine = |c: char| c.is_ascii_alphanumeric() || "+-,./:<>".contains(c);
    (!z.is_empty() && z.len() < 64 && z.chars().all(fine)).then(|| z.to_string())
}

/// Once the saves partition is there.
pub fn start() {
    let Some((ahead, zone)) = fs::read_to_string(FILE).ok().as_deref().and_then(parse) else {
        return crate::say("clock: not set yet, the PC does that");
    };
    *ZONE.lock().unwrap() = zone;
    match chip() {
        Some(c) if set(c + ahead) => {}
        c => crate::say(&format!("clock: not set (chip {c:?})")),
    }
}

/// The PC's time and zone.
pub fn told(unix: i64, zone: &str) -> Result<(), String> {
    if !set(unix) {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let zone = good_zone(zone);
    zone.clone_into(&mut ZONE.lock().unwrap());
    let Some(ahead) = chip().map(|c| unix - c) else { return Err("the clock chip doesn't answer".into()) };
    let kept = fs::read_to_string(FILE).ok().as_deref().and_then(parse);
    if kept.is_some_and(|(a, z)| (a - ahead).abs() <= 2 && z == zone) || !crate::saves_mounted() {
        return Ok(());
    }
    crate::keep(FILE, &format!("{ahead}\n{}\n", zone.unwrap_or_default())).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_is_read_again() {
        assert_eq!(parse("1700000000\nCST6CDT,M3.2.0,M11.1.0\n"), Some((1_700_000_000, Some("CST6CDT,M3.2.0,M11.1.0".into()))));
        assert_eq!(parse("5\n\n"), Some((5, None)));
        assert_eq!(parse(""), None);
        assert_eq!(good_zone("A B"), None);
        assert_eq!(good_zone("<+03>-3"), Some("<+03>-3".into()));
    }
}
