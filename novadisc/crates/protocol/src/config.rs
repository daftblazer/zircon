//! The config file the player writes for each launch of a game that speaks the console protocol (`--config`).

use serde::{Deserialize, Serialize};

use crate::device::Device;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GameConfig {
    pub display: Display,
    pub audio: Audio,
    pub input: Input,
    pub locale: Locale,
    /// The state at start; later changes come as `device` messages.
    pub device: Device,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Locale {
    /// The player's language, ISO 639-2 (`eng`); empty when it has none.
    pub language: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Display {
    pub fullscreen: bool,
    pub width: u32,
    pub height: u32,
    pub vsync: bool,
}

impl Default for Display {
    fn default() -> Self {
        Display {
            fullscreen: true,
            width: 0,
            height: 0,
            vsync: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Audio {
    pub volume: u32,
}

impl Default for Audio {
    fn default() -> Self {
        Audio { volume: 100 }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Input {
    pub mappings: Vec<String>,
    pub ports: Vec<String>,
}

impl GameConfig {
    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("config serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_defaults() {
        let mut c = GameConfig::default();
        c.display.fullscreen = false;
        c.locale.language = "jpn".into();
        let back: GameConfig = toml::from_str(&c.to_toml()).unwrap();
        assert_eq!(back, c);
        let partial: GameConfig = toml::from_str("[display]\nwidth = 1280\n").unwrap();
        assert!(partial.display.fullscreen);
        assert_eq!(partial.display.width, 1280);
        assert_eq!(partial.audio.volume, 100);
        assert_eq!(partial.locale.language, "");
        assert_eq!(partial.device, Device::default());
    }
}
