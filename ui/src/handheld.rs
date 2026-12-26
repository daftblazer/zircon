//! Zircon on a handheld (`docs/zircon.md`, "On a handheld"): the device's battery, volume and
//! brightness. The system under Zircon owns them. It keeps `<dir>/status` up to date (one
//! `name value` per line: `battery 97`, `charging 1`, `volume 40`, `brightness 50`, in percent)
//! and carries out the lines written to the pipe `<dir>/ask` (`volume 1`, `brightness -1`: steps).
//! `ZIRCON_HANDHELD` names the folder; without it this is a console and nothing here is used.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct State {
    pub battery: Option<u8>,
    pub charging: bool,
    pub volume: u8,
    pub brightness: u8,
}

static NOW: Mutex<Option<State>> = Mutex::new(None);

pub fn dir() -> Option<PathBuf> {
    std::env::var_os("ZIRCON_HANDHELD").map(PathBuf::from)
}

/// How much larger the quick dock is drawn on a handheld's small screen, and the home screen.
pub const DOCK_SCALE: f32 = 1.15;
pub const HOME_SCALE: f32 = 1.3;

/// `scale` on a handheld, else 1.
pub fn scale(scale: f32) -> f32 {
    if dir().is_some() { scale } else { 1.0 }
}

/// The latest state; `None` on a console.
pub fn now() -> Option<State> {
    let mut now = NOW.lock().unwrap();
    if now.is_none()
        && let Some(d) = dir()
    {
        // The first screen is drawn before the first message.
        let text = std::fs::read_to_string(d.join("status")).unwrap_or_default();
        *now = Some(parse(&text));
    }
    *now
}

fn parse(text: &str) -> State {
    let mut s = State::default();
    for l in text.lines() {
        let Some((name, value)) = l.split_once(' ') else {
            continue;
        };
        let percent = value.trim().parse::<u8>().ok().map(|v| v.min(100));
        match name {
            "battery" => s.battery = percent,
            "charging" => s.charging = value.trim() == "1",
            "volume" => s.volume = percent.unwrap_or(0),
            "brightness" => s.brightness = percent.unwrap_or(0),
            _ => {}
        }
    }
    s
}

#[cfg(feature = "walk")]
pub fn forget() {
    *NOW.lock().unwrap() = None;
}

/// Asks for `by` steps more or less of `what`. Never waits: with nobody at the pipe's other end
/// nothing happens.
pub fn ask(what: &str, by: i32) {
    let Some(d) = dir() else { return };
    // The walker has no system under it.
    #[cfg(feature = "walk")]
    if let Some(s) = NOW.lock().unwrap().as_mut() {
        let v = match what {
            "volume" => &mut s.volume,
            _ => &mut s.brightness,
        };
        // Big steps: every value is a state to walk.
        *v = (i32::from(*v) + by * 50).clamp(0, 100) as u8;
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(d.join("ask"))
    {
        let _ = f.write_all(format!("{what} {by}\n").as_bytes());
    }
}

/// Reads the status a few times a second (a small file in memory) and says when it changed.
pub fn stream() -> impl iced::futures::Stream<Item = crate::app::Message> {
    use iced::futures::SinkExt;
    iced::stream::channel(4, async |mut out| {
        let Some(file) = dir().map(|d| d.join("status")) else {
            return;
        };
        loop {
            if let Ok(text) = tokio::fs::read_to_string(&file).await {
                let new = Some(parse(&text));
                let changed = std::mem::replace(&mut *NOW.lock().unwrap(), new) != new;
                if changed && out.send(crate::app::Message::Handheld).await.is_err() {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_the_system_says() {
        let s = parse("battery 97\ncharging 1\nvolume 40\nbrightness 250\nfan 3\nodd\n");
        assert_eq!(
            s,
            State {
                battery: Some(97),
                charging: true,
                volume: 40,
                brightness: 100
            }
        );
        assert_eq!(parse("battery unknown\n").battery, None);
    }
}
