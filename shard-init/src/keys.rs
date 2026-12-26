//! The device's own buttons: power, and the volume buttons, which with Home held set the brightness.
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::time::{Duration, Instant};

const EV_KEY: u16 = 1;
const EV_ABS: u16 = 3;
const VOLUME_DOWN: u16 = 114;
const VOLUME_UP: u16 = 115;
const POWER: u16 = 116;
const HOME: u16 = 0x13c;
/// A held button repeats after the first, then every second time span.
const HOLD: [Duration; 2] = [Duration::from_millis(400), Duration::from_millis(100)];

const POWER_LONG: Duration = Duration::from_millis(1500);

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Press {
    /// Pressed and let go.
    Power,
    /// Held for a while.
    PowerLong,
    /// One step up or down.
    Volume(i32),
    Brightness(i32),
}

/// What the buttons mean, apart from where they come from.
#[derive(Default)]
struct Meaning {
    home: bool,
    held: Option<(u16, Instant)>,
    power_since: Option<Instant>,
}

impl Meaning {
    fn step(&self, code: u16) -> Press {
        let by = if code == VOLUME_UP { 1 } else { -1 };
        if self.home { Press::Brightness(by) } else { Press::Volume(by) }
    }

    fn key(&mut self, code: u16, down: bool, now: Instant) -> Option<Press> {
        match code {
            HOME => self.home = down,
            POWER if down => self.power_since = Some(now),
            // Nothing if it was held: that has been told already.
            POWER => return self.power_since.take().map(|_| Press::Power),
            VOLUME_UP | VOLUME_DOWN if down => {
                self.held = Some((code, now + HOLD[0]));
                return Some(self.step(code));
            }
            VOLUME_UP | VOLUME_DOWN if self.held.is_some_and(|h| h.0 == code) => self.held = None,
            _ => {}
        }
        None
    }

    fn repeat(&mut self, now: Instant) -> Option<Press> {
        if self.power_since.is_some_and(|t| now - t >= POWER_LONG) {
            self.power_since = None;
            return Some(Press::PowerLong);
        }
        let (code, _) = self.held.filter(|h| now >= h.1)?;
        self.held = Some((code, now + HOLD[1]));
        Some(self.step(code))
    }
}

#[derive(Default)]
pub struct Keys {
    /// Every input device, opened as it appears.
    open: Vec<(String, File)>,
    meaning: Meaning,
    /// Sticks and triggers away from their rest: input device, axis.
    pushed: HashSet<(usize, u16)>,
    touched: Option<Instant>,
}

/// How far an axis goes. A quarter of it counts as pushed, so a stick that rests a little off doesn't.
fn reach(f: &File, axis: u16) -> i32 {
    // struct input_absinfo: value, minimum, maximum, fuzz, flat, resolution; EVIOCGABS(axis)
    let mut info = [0i32; 6];
    let ok = unsafe { libc::ioctl(f.as_raw_fd(), 0x8018_4540 + libc::c_ulong::from(axis), info.as_mut_ptr()) } >= 0;
    if ok { info[2] } else { 0 }
}

fn is_pushed(value: i32, reach: i32) -> bool {
    reach > 0 && value.unsigned_abs() > reach.unsigned_abs() / 4
}

impl Keys {
    /// Whether the power button went down or up since the last look; everything else is dropped. The press counts as used.
    pub fn power_pressed(&mut self) -> bool {
        let used = self.presses().iter().any(|p| matches!(p, Press::Power | Press::PowerLong)) || self.meaning.power_since.is_some();
        self.meaning.power_since = None;
        used
    }

    pub fn forget_power(&mut self) {
        self.meaning.power_since = None;
    }

    pub fn touch(&mut self) {
        self.touched = Some(Instant::now());
    }

    /// When a button, stick or trigger was last used, as far as `presses` has seen.
    pub fn touched(&self) -> Option<Instant> {
        if self.pushed.is_empty() { self.touched } else { Some(Instant::now()) }
    }

    pub fn presses(&mut self) -> Vec<Press> {
        for e in fs::read_dir("/dev/input").into_iter().flatten().flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with("event") && !self.open.iter().any(|(n, _)| *n == name) {
                if let Ok(f) = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(e.path()) {
                    self.open.push((name, f));
                }
            }
        }
        let now = Instant::now();
        let mut out = Vec::new();
        for (i, (_, f)) in self.open.iter_mut().enumerate() {
            // struct input_event: 16 bytes of time, type u16, code u16, value i32
            let mut buf = [0u8; 24 * 32];
            while let Ok(n) = f.read(&mut buf) {
                if n < 24 {
                    break;
                }
                for e in buf[..n].chunks_exact(24) {
                    let half = |i: usize| u16::from_ne_bytes([e[i], e[i + 1]]);
                    let value = i32::from_ne_bytes([e[20], e[21], e[22], e[23]]);
                    if half(16) == EV_ABS {
                        let axis = (i, half(18));
                        if is_pushed(value, reach(f, axis.1)) {
                            self.pushed.insert(axis);
                            self.touched = Some(now);
                        } else {
                            self.pushed.remove(&axis);
                        }
                    }
                    if half(16) == EV_KEY && value != 2 {
                        self.touched = Some(now);
                        out.extend(self.meaning.key(half(18), value == 1, now));
                    }
                }
            }
        }
        out.extend(self.meaning.repeat(now));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_and_brightness() {
        let (mut m, t) = (Meaning::default(), Instant::now());
        assert_eq!(m.key(VOLUME_UP, true, t), Some(Press::Volume(1)));
        assert_eq!(m.key(VOLUME_UP, false, t), None);
        m.key(HOME, true, t);
        assert_eq!(m.key(VOLUME_DOWN, true, t), Some(Press::Brightness(-1)));
        m.key(VOLUME_DOWN, false, t);
        m.key(HOME, false, t);
        assert_eq!(m.key(VOLUME_DOWN, true, t), Some(Press::Volume(-1)));
        assert_eq!(m.key(POWER, true, t), None);
        assert_eq!(m.key(POWER, false, t), Some(Press::Power));
        m.key(POWER, true, t);
        assert_eq!(m.repeat(t + POWER_LONG), Some(Press::PowerLong));
        assert_eq!(m.key(POWER, false, t + POWER_LONG), None);
    }

    #[test]
    fn holding_repeats_until_let_go() {
        let (mut m, t) = (Meaning::default(), Instant::now());
        let at = |ms| t + Duration::from_millis(ms);
        m.key(VOLUME_UP, true, t);
        assert_eq!(m.repeat(at(399)), None);
        assert_eq!(m.repeat(at(400)), Some(Press::Volume(1)));
        assert_eq!(m.repeat(at(450)), None);
        assert_eq!(m.repeat(at(500)), Some(Press::Volume(1)));
        m.key(VOLUME_UP, false, at(510));
        assert_eq!(m.repeat(at(900)), None);
    }

    #[test]
    fn a_stick_that_rests_a_little_off_is_not_pushed() {
        assert!(!is_pushed(-300, 1408) && is_pushed(-400, 1408) && is_pushed(400, 1408));
        assert!(!is_pushed(5, 0));
    }

    #[test]
    fn letting_go_of_the_other_button_changes_nothing() {
        let (mut m, t) = (Meaning::default(), Instant::now());
        m.key(VOLUME_UP, true, t);
        m.key(VOLUME_DOWN, true, t);
        m.key(VOLUME_UP, false, t);
        assert_eq!(m.repeat(t + HOLD[0]), Some(Press::Volume(-1)));
    }
}
