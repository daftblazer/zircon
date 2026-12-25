//! The device's state (see "Device state" in the protocol doc): what kind of machine the game runs
//! on, how it is powered, and which graphics the game should use now.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Power {
    /// No battery.
    #[default]
    Mains,
    /// Plugged in, and the supply covers full load.
    Fast,
    /// Plugged in, but the battery may still drain.
    Slow,
    /// Not plugged in.
    Battery,
}

impl Power {
    pub fn name(self) -> &'static str {
        match self {
            Power::Mains => "mains",
            Power::Fast => "fast",
            Power::Slow => "slow",
            Power::Battery => "battery",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        [Power::Mains, Power::Fast, Power::Slow, Power::Battery]
            .into_iter()
            .find(|p| p.name() == s)
    }

    /// The mode a player uses unless the person chose otherwise.
    pub fn default_mode(self) -> Mode {
        match self {
            Power::Mains | Power::Fast => Mode::Full,
            Power::Slow | Power::Battery => Mode::Saver,
        }
    }
}

/// What the game should do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Its best graphics.
    #[default]
    Full,
    /// The graphics that save power.
    Saver,
}

impl Mode {
    pub fn name(self) -> &'static str {
        match self {
            Mode::Full => "full",
            Mode::Saver => "saver",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        [Mode::Full, Mode::Saver]
            .into_iter()
            .find(|m| m.name() == s)
    }
}

/// The whole state: `[device]` in the config, and what the SDK keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Device {
    pub handheld: bool,
    pub power: Power,
    pub docked: bool,
    /// The screen in use, as the game sees it; 0 = not known.
    pub width: u32,
    pub height: u32,
    /// In Hz; 0 = not known.
    pub refresh: u32,
    pub mode: Mode,
}

/// The state as it is sent. Fields may be missing and names unknown (a newer player): the game
/// then keeps what it knew.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceUpdate {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub handheld: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub power: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub docked: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

impl From<Device> for DeviceUpdate {
    fn from(d: Device) -> Self {
        DeviceUpdate {
            handheld: Some(d.handheld),
            power: Some(d.power.name().into()),
            docked: Some(d.docked),
            width: Some(d.width),
            height: Some(d.height),
            refresh: Some(d.refresh),
            mode: Some(d.mode.name().into()),
        }
    }
}

impl Device {
    pub fn apply(&mut self, u: &DeviceUpdate) {
        self.handheld = u.handheld.unwrap_or(self.handheld);
        self.docked = u.docked.unwrap_or(self.docked);
        self.width = u.width.unwrap_or(self.width);
        self.height = u.height.unwrap_or(self.height);
        self.refresh = u.refresh.unwrap_or(self.refresh);
        if let Some(p) = u.power.as_deref().and_then(Power::from_name) {
            self.power = p;
        }
        if let Some(m) = u.mode.as_deref().and_then(Mode::from_name) {
            self.mode = m;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Command;

    #[test]
    fn a_change_arrives_whole() {
        let d = Device {
            handheld: true,
            power: Power::Battery,
            docked: false,
            width: 1920,
            height: 1080,
            refresh: 120,
            mode: Mode::Saver,
        };
        let line = Command::Device(d.into()).to_line();
        assert!(line.starts_with("{\"cmd\":\"device\",\"handheld\":true,\"power\":\"battery\""));
        let Some(Command::Device(u)) = Command::parse(&line) else {
            panic!("{line}")
        };
        let mut got = Device::default();
        got.apply(&u);
        assert_eq!(got, d);
    }

    #[test]
    fn missing_and_unknown_values_keep_what_was_known() {
        let mut d = Device {
            power: Power::Battery,
            mode: Mode::Saver,
            ..Device::default()
        };
        let line = "{\"cmd\":\"device\",\"power\":\"solar\",\"docked\":true,\"moon\":1}";
        let Some(Command::Device(u)) = Command::parse(line) else {
            panic!()
        };
        d.apply(&u);
        assert_eq!(
            (d.power, d.mode, d.docked),
            (Power::Battery, Mode::Saver, true)
        );
    }
}
