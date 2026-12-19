//! The step language for `zircon game run --script` and interactive input.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use novadisc_protocol::Command;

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
}
