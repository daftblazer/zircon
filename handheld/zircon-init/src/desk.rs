//! What Zircon's interface shows and changes on this device: battery, volume and brightness. The two talk through
//! /run/zircon-handheld/status (one "name value" per line, percent) and the pipe /run/zircon-handheld/ask ("volume 1", "brightness -1": steps).
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

pub const STATUS: &str = "/run/zircon-handheld/status";
const ASK: &str = "/run/zircon-handheld/ask";

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Ask {
    Volume(i32),
    Brightness(i32),
    Sleep,
    Off,
}

fn parse(line: &str) -> Option<Ask> {
    let (what, by) = line.trim().split_once(' ').unwrap_or((line.trim(), "0"));
    let by = by.parse::<i32>().ok()?.clamp(-20, 20);
    match what {
        "volume" => Some(Ask::Volume(by)),
        "brightness" => Some(Ask::Brightness(by)),
        "sleep" => Some(Ask::Sleep),
        "off" => Some(Ask::Off),
        _ => None,
    }
}

#[derive(Default)]
pub struct Desk {
    pipe: Option<File>,
    rest: String,
    told: String,
    next: Option<Instant>,
}

impl Desk {
    /// What was asked for since the last call; keeps the status up to date.
    pub fn asks(&mut self) -> Vec<Ask> {
        if self.pipe.is_none() {
            let _ = fs::create_dir_all("/run/zircon-handheld");
            let path = std::ffi::CString::new(ASK).unwrap();
            unsafe { libc::mkfifo(path.as_ptr(), 0o622) };
            // Open for writing too: a pipe nobody writes to would otherwise count as ended.
            self.pipe = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(ASK).ok();
        }
        let mut buf = [0u8; 1024];
        if let Some(n) = self.pipe.as_mut().and_then(|p| p.read(&mut buf).ok()) {
            self.rest.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        let end = self.rest.rfind('\n').map_or(0, |i| i + 1);
        let asks: Vec<Ask> = self.rest.drain(..end).collect::<String>().lines().filter_map(parse).collect();
        if !asks.is_empty() || self.next.is_none_or(|t| Instant::now() >= t) {
            self.tell();
            self.next = Some(Instant::now() + Duration::from_millis(200));
        }
        asks
    }

    fn tell(&mut self) {
        let supply = |f: &str| fs::read_to_string(format!("/sys/class/power_supply/{f}")).ok().map(|s| s.trim().to_string());
        let mut now = String::new();
        if let Some(b) = supply("qcom-battmgr-bat/capacity") {
            now += &format!("battery {b}\n");
        }
        now += &format!("charging {}\n", supply("qcom-battmgr-usb/online").unwrap_or("0".into()));
        now += &format!("volume {}\nbrightness {}\n", crate::sound::percent(), crate::light::percent());
        // Replaced as a whole, so nobody reads half of it.
        if now != self.told && fs::write(format!("{STATUS}.new"), &now).and_then(|()| fs::rename(format!("{STATUS}.new"), STATUS)).is_ok() {
            self.told = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_asks_count() {
        assert_eq!(parse("volume -1"), Some(Ask::Volume(-1)));
        assert_eq!(parse("brightness 999"), Some(Ask::Brightness(20)));
        assert_eq!(parse("sleep"), Some(Ask::Sleep));
        assert_eq!(parse("volume x"), None);
        assert_eq!(parse("rm 1"), None);
    }
}
