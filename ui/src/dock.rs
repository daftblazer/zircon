//! The quick dock's per-game settings (docs/zircon.md, "The quick dock"): what is kept, where,
//! and how it reaches gamescope.
//!
//! Settings are the console's own, by game id, in `<data>/dock.json` (never on a memory card,
//! never passed to the game). They are applied when a game starts and whenever the dock changes
//! one, the way Steam's quick menu does it on SteamOS: X11 properties on the root window of
//! gamescope's Xwayland (`GAMESCOPE_FPS_LIMIT`, `GAMESCOPE_SCALING_FILTER`,
//! `GAMESCOPE_FSR_SHARPNESS` / `GAMESCOPE_SHARPNESS`). The performance overlay is the UI's own
//! (perf.rs, overlay.rs): the level is only kept here.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The frame rate limit as the dock offers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FpsLimit {
    #[default]
    #[serde(rename = "off")]
    Off,
    #[serde(rename = "30")]
    Fps30,
    #[serde(rename = "40")]
    Fps40,
    #[serde(rename = "60")]
    Fps60,
    /// The display's refresh rate.
    #[serde(rename = "display")]
    Display,
    /// Half the display's refresh rate.
    #[serde(rename = "half")]
    Half,
}

impl FpsLimit {
    /// The limit in frames per second (0: none) on a display refreshing `refresh` times a second.
    pub fn fps(self, refresh: u32) -> u32 {
        match self {
            FpsLimit::Off => 0,
            FpsLimit::Fps30 => 30,
            FpsLimit::Fps40 => 40,
            FpsLimit::Fps60 => 60,
            FpsLimit::Display => refresh,
            FpsLimit::Half => refresh / 2,
        }
    }
}

/// gamescope's scaling filters; the discriminant is the value of `GAMESCOPE_SCALING_FILTER`
/// (gamescope's `GamescopeUpscaleFilter`: linear, nearest, FSR, NIS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Filter {
    #[default]
    Linear = 0,
    Nearest = 1,
    Fsr = 2,
    Nis = 3,
}

/// The filter as the dock and the picture line name it.
pub fn filter_name(f: Filter) -> &'static str {
    match f {
        Filter::Linear => "Linear",
        Filter::Nearest => "Nearest",
        Filter::Fsr => "FSR",
        Filter::Nis => "NIS",
    }
}

/// One game's dock settings; the default is what a game without any gets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Performance overlay: 0 off, 1 FPS only, 2 normal, 3 full.
    pub perf: u8,
    pub fps: FpsLimit,
    pub filter: Filter,
    /// 0 (sharpest) to 20, as gamescope's `--sharpness` counts.
    pub sharpness: u8,
}

/// Gamescope's own default sharpness.
const DEFAULT_SHARPNESS: u8 = 2;
const MAX_SHARPNESS: u8 = 20;
const MAX_PERF: u8 = 3;

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            perf: 0,
            fps: FpsLimit::Off,
            filter: Filter::Linear,
            sharpness: DEFAULT_SHARPNESS,
        }
    }
}

impl Settings {
    /// The same with every number held to its range.
    pub fn clamped(mut self) -> Settings {
        self.perf = self.perf.min(MAX_PERF);
        self.sharpness = self.sharpness.min(MAX_SHARPNESS);
        self
    }
}

/// What the running session can do: Display and Performance need gamescope (the settings are its
/// properties, the frame timing its message queue).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Caps {
    /// The UI and the game share gamescope's X display.
    pub gamescope: bool,
}

pub fn caps(under_gamescope: bool) -> Caps {
    Caps {
        gamescope: under_gamescope,
    }
}

/// The file holding every game's settings.
pub fn store_path(data_dir: &Path) -> PathBuf {
    data_dir.join("dock.json")
}

fn read_all(data_dir: &Path) -> BTreeMap<String, Settings> {
    std::fs::read_to_string(store_path(data_dir))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

pub fn load(data_dir: &Path, game: &str) -> Settings {
    read_all(data_dir)
        .get(game)
        .cloned()
        .unwrap_or_default()
        .clamped()
}

pub fn save(data_dir: &Path, game: &str, s: &Settings) -> std::io::Result<()> {
    let mut all = read_all(data_dir);
    if *s == Settings::default() {
        all.remove(game);
    } else {
        all.insert(game.to_string(), s.clone());
    }
    std::fs::create_dir_all(data_dir)?;
    // Write beside and rename: a power cut leaves the old file, not half a new one.
    let path = store_path(data_dir);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&all)?)?;
    std::fs::rename(tmp, path)
}

/// gamescope blurs the game under the overlay layers' transparent parts when the root window's
/// `GAMESCOPE_BLUR_MODE` is 1 ("cond": only while there is a layer above the game;
/// `BLUR_MODE_COND` in gamescope's rendervulkan.hpp).
const BLUR_MODE_COND: u32 = 1;
/// `GAMESCOPE_BLUR_RADIUS` is in pixels; gamescope turns it into a gaussian of about that radius
/// (`g_BlurRadius = pixel / 2 + 1`, kernel radius `2 * g_BlurRadius - 1`, at most 18, in
/// steamcompmgr.cpp). 30 px reads as frosted glass at 1080p.
const BLUR_RADIUS_PX: u32 = 30;
/// `GAMESCOPE_BLUR_FADE_DURATION`, ms: how long the blur takes to come in or go out when the mode
/// changes.
const BLUR_FADE_MS: u32 = 120;

/// Whether the dock is open, for the blur.
static OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Only the open dock blurs the game: blurring makes gamescope draw every picture again on the graphics chip (a third of a
/// handheld's), and the performance overlay stays up for hours.
fn blur_mode(open: bool) -> u32 {
    if open { BLUR_MODE_COND } else { 0 }
}

/// The dock opened or closed.
pub fn opened(open: bool, caps: Caps) {
    OPEN.store(open, std::sync::atomic::Ordering::Relaxed);
    if caps.gamescope {
        // The value is read when it is written, so that the last of two quick changes stays.
        std::thread::spawn(|| write_atoms(&[(b"GAMESCOPE_BLUR_MODE", blur_now())]));
    }
}

fn blur_now() -> u32 {
    blur_mode(OPEN.load(std::sync::atomic::Ordering::Relaxed))
}

/// The atoms and their values for `s` on a display refreshing `refresh` times a second: the
/// game's limit, filter and sharpness, and (always the same) the blur under the panes.
pub fn atoms(s: &Settings, refresh: u32) -> [(&'static [u8], u32); 7] {
    [
        (b"GAMESCOPE_FPS_LIMIT", s.fps.fps(refresh)),
        (b"GAMESCOPE_SCALING_FILTER", s.filter as u32),
        (b"GAMESCOPE_FSR_SHARPNESS", u32::from(s.sharpness)),
        (b"GAMESCOPE_SHARPNESS", u32::from(s.sharpness)),
        (b"GAMESCOPE_BLUR_MODE", blur_now()),
        (b"GAMESCOPE_BLUR_RADIUS", BLUR_RADIUS_PX),
        (b"GAMESCOPE_BLUR_FADE_DURATION", BLUR_FADE_MS),
    ]
}

/// Sets gamescope's properties on the root window of the X display the UI runs on. `false`
/// when there is no such display.
pub fn set_atoms(s: &Settings, refresh: u32) -> bool {
    write_atoms(&atoms(s, refresh))
}

fn write_atoms(atoms: &[(&'static [u8], u32)]) -> bool {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt, PropMode};
    use x11rb::rust_connection::RustConnection;
    use x11rb::wrapper::ConnectionExt as _;

    let Ok((conn, screen)) = RustConnection::connect(None) else {
        return false;
    };
    let root = conn.setup().roots[screen].root;
    for &(name, value) in atoms {
        let Some(atom) = conn
            .intern_atom(false, name)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.atom)
        else {
            return false;
        };
        let _ = conn.change_property32(PropMode::REPLACE, root, atom, AtomEnum::CARDINAL, &[value]);
    }
    let _ = conn.flush();
    // The server has handled the changes when this comes back.
    let _ = conn.get_input_focus().map(|c| c.reply());
    true
}

/// The refresh rate of the display the UI runs on, in Hz, from the X server's RandR (gamescope's
/// Xwayland reports its output mode there). `None` when there is no X display or it won't say.
pub fn refresh_rate() -> Option<u32> {
    use x11rb::connection::Connection;
    use x11rb::protocol::randr::ConnectionExt;
    use x11rb::rust_connection::RustConnection;

    let (conn, screen) = RustConnection::connect(None).ok()?;
    let root = conn.setup().roots[screen].root;
    let res = conn
        .randr_get_screen_resources_current(root)
        .ok()?
        .reply()
        .ok()?;
    for crtc in &res.crtcs {
        let info = conn
            .randr_get_crtc_info(*crtc, res.config_timestamp)
            .ok()?
            .reply()
            .ok()?;
        if let Some(mode) = res.modes.iter().find(|m| m.id == info.mode && m.id != 0) {
            let total = u64::from(mode.htotal) * u64::from(mode.vtotal);
            if total > 0 && mode.dot_clock > 0 {
                return Some((f64::from(mode.dot_clock) / total as f64).round() as u32);
            }
        }
    }
    None
}

/// Applies `s` for a game to gamescope's properties, as far as the session has gamescope
/// (`caps`). Blocking (X round trips): call it off the UI thread.
pub fn apply(s: &Settings, caps: Caps, refresh: u32, log: impl Fn(&str)) {
    if caps.gamescope {
        let ok = set_atoms(s, refresh);
        log(&format!("dock: atoms {s:?} on {refresh} Hz: {ok}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_open_dock_blurs() {
        assert_eq!((blur_mode(false), blur_mode(true)), (0, BLUR_MODE_COND));
    }

    #[test]
    fn limits_follow_the_display() {
        assert_eq!(FpsLimit::Off.fps(144), 0);
        assert_eq!(FpsLimit::Fps40.fps(144), 40);
        assert_eq!(FpsLimit::Display.fps(144), 144);
        assert_eq!(FpsLimit::Half.fps(144), 72);
    }

    #[test]
    fn settings_round_trip_and_defaults_are_not_stored() {
        let dir = std::env::temp_dir().join(format!("dock-test-{}", std::process::id()));
        let s = Settings {
            perf: 2,
            fps: FpsLimit::Fps30,
            filter: Filter::Fsr,
            sharpness: 5,
        };
        save(&dir, "steam:1", &s).unwrap();
        assert_eq!(load(&dir, "steam:1"), s);
        assert_eq!(load(&dir, "steam:2"), Settings::default());
        save(&dir, "steam:1", &Settings::default()).unwrap();
        assert_eq!(
            std::fs::read_to_string(store_path(&dir)).unwrap().trim(),
            "{}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn json_is_what_the_dock_stores() {
        let s: Settings =
            serde_json::from_str(r#"{"perf":9,"fps":"40","filter":"nis","sharpness":30}"#).unwrap();
        let s = s.clamped();
        assert_eq!(
            (s.perf, s.fps, s.filter, s.sharpness),
            (3, FpsLimit::Fps40, Filter::Nis, 20)
        );
        assert_eq!(Filter::Nis as u32, 3);
    }

    #[test]
    fn the_blur_atoms_are_set_with_the_game_ones() {
        let names: Vec<_> = atoms(&Settings::default(), 60)
            .iter()
            .map(|a| a.0)
            .collect();
        assert!(names.contains(&b"GAMESCOPE_BLUR_MODE".as_slice()));
        let mode = atoms(&Settings::default(), 60)
            .iter()
            .find(|a| a.0 == b"GAMESCOPE_BLUR_MODE")
            .map(|a| a.1);
        assert_eq!(mode, Some(0), "no blur while the dock is closed");
    }
}
