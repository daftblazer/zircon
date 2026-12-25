//! The step language for `zircon game run --script` and interactive input.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use novadisc_protocol::{Command, Device, Mode, Power};

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Wait(Duration),
    Send(Command),
    /// Wait for an event by name ("exit" waits for the process to end).
    Expect(String, Duration),
    /// Close the control socket, as if the console crashed, and wait for the game to exit.
    Close,
}

const KNOWN_EVENTS: &[&str] = &[
    "ready", "paused", "resumed", "saved", "error", "exited", "exit",
];

pub fn parse(text: &str) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    for raw in text.split([';', '\n']) {
        let words: Vec<&str> = raw.split_whitespace().collect();
        let Some((&head, rest)) = words.split_first() else {
            continue;
        };
        let step = match (head, rest) {
            ("device", words) if !words.is_empty() => {
                Step::Send(Command::Device(device(words)?.into()))
            }
            ("wait", [secs]) => Step::Wait(parse_duration(secs)?),
            ("expect", [event]) => Step::Expect(event_name(event)?, Duration::from_secs(5)),
            ("expect", [event, within]) => {
                Step::Expect(event_name(event)?, parse_duration(within)?)
            }
            ("close", []) => Step::Close,
            ("flush", []) => Step::Send(Command::FlushSaves),
            (name, []) => Step::Send(
                Command::from_name(name).ok_or_else(|| anyhow!("unknown step \"{name}\""))?,
            ),
            _ => bail!("can't parse \"{}\"", raw.trim()),
        };
        steps.push(step);
    }
    Ok(steps)
}

fn event_name(s: &str) -> Result<String> {
    if KNOWN_EVENTS.contains(&s) {
        Ok(s.to_string())
    } else {
        bail!("unknown event \"{s}\"")
    }
}

/// "1.5" or "1.5s" (seconds) or "100ms".
fn parse_duration(s: &str) -> Result<Duration> {
    let (num, scale) = if let Some(ms) = s.strip_suffix("ms") {
        (ms, 0.001)
    } else {
        (s.strip_suffix('s').unwrap_or(s), 1.0)
    };
    let v: f64 = num.parse().map_err(|_| anyhow!("bad duration \"{s}\""))?;
    if !(0.0..=3600.0).contains(&(v * scale)) {
        bail!("duration \"{s}\" out of range");
    }
    Ok(Duration::from_secs_f64(v * scale))
}

/// `device battery`, `device fast docked 1920x1080@60`, `device mains console full`: the state a
/// player would send. A handheld unless `console`; the mode follows the power unless it is named.
fn device(words: &[&str]) -> Result<Device> {
    let mut d = Device {
        handheld: true,
        ..Device::default()
    };
    let mut mode = None;
    for w in words {
        if let Some(p) = Power::from_name(w) {
            d.power = p;
        } else if let Some(m) = Mode::from_name(w) {
            mode = Some(m);
        } else if let Some((size, hz)) = w.split_once('@') {
            (d.width, d.height) = crate::parse_size(size).map_err(|e| anyhow!("{w}: {e}"))?;
            d.refresh = hz.parse().map_err(|_| anyhow!("{w}: bad refresh rate"))?;
        } else {
            match *w {
                "docked" => d.docked = true,
                "handheld" => d.handheld = true,
                "console" => d.handheld = false,
                _ => return Err(anyhow!("device: \"{w}\" is not known")),
            }
        }
    }
    d.mode = mode.unwrap_or(d.power.default_mode());
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steps() {
        let s = parse("wait 1; pause; expect paused 100ms\nflush; expect saved 2s; close").unwrap();
        assert_eq!(
            s,
            vec![
                Step::Wait(Duration::from_secs(1)),
                Step::Send(Command::Pause),
                Step::Expect("paused".into(), Duration::from_millis(100)),
                Step::Send(Command::FlushSaves),
                Step::Expect("saved".into(), Duration::from_secs(2)),
                Step::Close,
            ]
        );
        assert!(parse("dance").is_err());
        assert!(parse("expect nothing").is_err());
        assert!(parse("wait x").is_err());
    }

    #[test]
    fn device_states() {
        let d = device(&["slow"]).unwrap();
        assert!(d.handheld && !d.docked);
        assert_eq!((d.power, d.mode), (Power::Slow, Mode::Saver));
        let d = device(&["fast", "docked", "1920x1080@60"]).unwrap();
        assert_eq!((d.mode, d.width, d.refresh), (Mode::Full, 1920, 60));
        assert!(d.docked);
        let d = device(&["mains", "console", "saver"]).unwrap();
        assert_eq!((d.handheld, d.mode), (false, Mode::Saver));
        assert!(device(&["solar"]).is_err());
        assert!(matches!(
            parse("device battery").unwrap()[..],
            [Step::Send(Command::Device(_))]
        ));
    }
}
