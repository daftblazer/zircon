//! Settings > Display: the screen's resolution, refresh rate and variable refresh rate (VRR).
//!
//! The console reads the connected HDMI or DisplayPort connector's real mode list from the
//! kernel (`DRM_IOCTL_MODE_GETCONNECTOR`, which works for any user with access to the card
//! node), and keeps the player's choice in `<data>/display.conf`, which the session script
//! (`packaging/image/files/usr/libexec/zircon/session`) turns into gamescope's `-W -H -r
//! --adaptive-sync`. gamescope only picks the output mode when it starts, so a change restarts
//! the session; the new mode is then a *trial* the player must confirm within
//! [`KEEP_SECONDS`], or the console goes back to the previous one (see [`startup_action`]).
//!
//! What gamescope does with the options (checked in its source, `src/main.cpp` and
//! `src/Backends/DRMBackend.cpp`): `-W`/`-H` are `--output-width/--output-height` (the preferred
//! output size), and with the DRM backend `-r` (`--nested-refresh`) is handed to `init_drm` as the
//! preferred refresh. `setup_best_connector` then takes the first connector mode whose
//! `hdisplay`, `vdisplay` and integer `vrefresh` all match (0 matches anything), and falls back
//! to the saved or preferred mode when none does. So the chosen modes must come from the
//! connector's own list with the kernel's integer refresh rate, which is what [`Mode`] holds.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The player's choice, in the console's data folder, as `key=value` lines the session script
/// reads without a TOML parser (see [`Setting::to_conf`]). No file: Automatic, today's command line.
pub const CONF_FILE: &str = "display.conf";
/// A change waiting for the player's answer: the previous setting is kept here.
pub const TRIAL_FILE: &str = "display-trial.toml";
/// A line to tell the player once after a revert (the session restarted, nothing was visible).
pub const NOTICE_FILE: &str = "display-notice.txt";
/// How long the player has to answer "Keep this display mode?".
pub const KEEP_SECONDS: u32 = 15;

/// A display mode as gamescope matches it: size and the kernel's integer refresh rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
}

/// Resolution, refresh rate and VRR as chosen in Settings. `mode: None` is Automatic: gamescope's
/// own pick (the display's preferred mode, or the last one it used).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Setting {
    #[serde(default)]
    pub mode: Option<Mode>,
    #[serde(default)]
    pub vrr: bool,
}

impl Setting {
    /// Automatic with VRR off: no file, the session starts gamescope as it always did.
    pub fn is_default(&self) -> bool {
        *self == Setting::default()
    }

    /// The `display.conf` text: `width=`, `height=`, `refresh=` (all three or none) and `vrr=1`.
    pub fn to_conf(&self) -> String {
        let mut s = String::new();
        if let Some(m) = self.mode {
            s.push_str(&format!(
                "width={}\nheight={}\nrefresh={}\n",
                m.width, m.height, m.hz
            ));
        }
        if self.vrr {
            s.push_str("vrr=1\n");
        }
        s
    }

    /// Reads `display.conf` text; anything unreadable or incomplete counts as not set.
    pub fn from_conf(text: &str) -> Setting {
        let (mut w, mut h, mut hz, mut vrr) = (None, None, None, false);
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let num = || v.trim().parse::<u32>().ok().filter(|n| *n > 0);
            match k.trim() {
                "width" => w = num(),
                "height" => h = num(),
                "refresh" => hz = num(),
                "vrr" => vrr = v.trim() == "1",
                _ => {}
            }
        }
        let mode = match (w, h, hz) {
            (Some(width), Some(height), Some(hz)) => Some(Mode { width, height, hz }),
            _ => None,
        };
        Setting { mode, vrr }
    }

    /// The options this adds to gamescope's command line (the session script builds the same).
    pub fn gamescope_args(&self) -> Vec<String> {
        let mut a = Vec::new();
        if let Some(m) = self.mode {
            a.extend(
                [("-W", m.width), ("-H", m.height), ("-r", m.hz)]
                    .into_iter()
                    .flat_map(|(flag, n)| [flag.to_string(), n.to_string()]),
            );
        }
        if self.vrr {
            a.push("--adaptive-sync".into());
        }
        a
    }
}

// ---- the connector's modes ----

/// Where the console gets the display's modes from.
#[derive(Debug, Clone)]
pub enum ModeSource {
    /// The connected HDMI or DisplayPort connector (`/sys/class/drm`, `/dev/dri`).
    Drm,
    /// A fixed list (the UI walk, tests).
    Fixed(Vec<Mode>),
}

/// How the console reads and applies the display setting.
#[derive(Debug, Clone)]
pub struct DisplaySetup {
    pub modes: ModeSource,
    /// The session can't really be restarted (the UI walk): pretend it was, going straight to
    /// the "Keep this display mode?" question.
    pub simulate_restart: bool,
}

impl Default for DisplaySetup {
    fn default() -> Self {
        DisplaySetup {
            modes: ModeSource::Drm,
            simulate_restart: false,
        }
    }
}

/// `sizeof(struct drm_mode_modeinfo)`.
const MODEINFO_LEN: usize = 68;
/// `DRM_MODE_FLAG_INTERLACE` and `DRM_MODE_FLAG_DBLSCAN`: modes a console doesn't offer.
const MODE_FLAG_UNWANTED: u32 = (1 << 4) | (1 << 5);

/// Reads `struct drm_mode_modeinfo` records (what `DRM_IOCTL_MODE_GETCONNECTOR` fills in) into
/// the modes to offer: no interlaced or double-scan modes, each size and rate once (a TV lists
/// the same mode under several timings), sorted by size then rate.
pub fn parse_modes(bytes: &[u8]) -> Vec<Mode> {
    let u16_at = |m: &[u8], o: usize| u32::from(u16::from_ne_bytes([m[o], m[o + 1]]));
    let u32_at = |m: &[u8], o: usize| u32::from_ne_bytes([m[o], m[o + 1], m[o + 2], m[o + 3]]);
    let (records, _) = bytes.as_chunks::<MODEINFO_LEN>();
    let mut modes: Vec<Mode> = records
        .iter()
        .filter(|m| u32_at(*m, 28) & MODE_FLAG_UNWANTED == 0)
        .map(|m| Mode {
            width: u16_at(m, 4),
            height: u16_at(m, 14),
            hz: u32_at(m, 24),
        })
        .filter(|m| m.width > 0 && m.height > 0 && m.hz > 0)
        .collect();
    modes.sort_unstable();
    modes.dedup();
    modes
}

/// `struct drm_mode_get_connector` (kernel UAPI).
#[repr(C)]
#[derive(Default)]
struct GetConnector {
    encoders_ptr: u64,
    modes_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    count_modes: u32,
    count_props: u32,
    count_encoders: u32,
    encoder_id: u32,
    connector_id: u32,
    connector_type: u32,
    connector_type_id: u32,
    connection: u32,
    mm_width: u32,
    mm_height: u32,
    subpixel: u32,
    pad: u32,
}

/// `DRM_IOCTL_MODE_GETCONNECTOR` = `_IOWR('d', 0xA7, struct drm_mode_get_connector)`.
fn getconnector_request() -> libc::c_ulong {
    const IOC_READ_WRITE: u64 = 3;
    ((IOC_READ_WRITE << 30)
        | ((std::mem::size_of::<GetConnector>() as u64) << 16)
        | ((b'd' as u64) << 8)
        | 0xA7) as libc::c_ulong
}

fn connector_modes(card: &Path, connector_id: u32) -> Option<Vec<Mode>> {
    use std::os::fd::AsRawFd;
    let file = std::fs::File::open(card).ok()?;
    let fd = file.as_raw_fd();
    let call = |c: &mut GetConnector| {
        // SAFETY: `c` is a valid `drm_mode_get_connector`; its pointers are null or point at
        // buffers of the lengths its counts give.
        unsafe { libc::ioctl(fd, getconnector_request() as _, c as *mut GetConnector) == 0 }
    };
    // First call: how many modes; second: the modes themselves.
    let mut c = GetConnector {
        connector_id,
        ..Default::default()
    };
    if !call(&mut c) || c.count_modes == 0 {
        return None;
    }
    let n = c.count_modes as usize;
    let mut buf = vec![0u8; n * MODEINFO_LEN];
    let mut c = GetConnector {
        connector_id,
        count_modes: n as u32,
        modes_ptr: buf.as_mut_ptr() as u64,
        ..Default::default()
    };
    if !call(&mut c) {
        return None;
    }
    let got = (c.count_modes as usize).min(n);
    Some(parse_modes(&buf[..got * MODEINFO_LEN]))
}

/// Whether a connector directory name (`card1-HDMI-A-1`) is one a TV hangs on: HDMI or DisplayPort.
fn is_tv_connector(name: &str) -> bool {
    name.split_once('-')
        .is_some_and(|(_, c)| c.starts_with("HDMI-") || c.starts_with("DP-"))
}

/// The modes of the first connected HDMI or DisplayPort connector (empty when none is, or the
/// card can't be read).
pub fn read_drm_modes(sysfs: &Path, dev: &Path) -> Vec<Mode> {
    let mut names: Vec<String> = std::fs::read_dir(sysfs)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_tv_connector(n))
        .collect();
    names.sort();
    for name in names {
        let dir = sysfs.join(&name);
        let connected =
            std::fs::read_to_string(dir.join("status")).is_ok_and(|s| s.trim() == "connected");
        let id = std::fs::read_to_string(dir.join("connector_id"))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok());
        let card = name.split('-').next().unwrap_or_default();
        if let (true, Some(id)) = (connected, id)
            && let Some(modes) = connector_modes(&dev.join(card), id)
            && !modes.is_empty()
        {
            return modes;
        }
    }
    Vec::new()
}

impl DisplaySetup {
    /// The modes to offer (blocking: it reads from the kernel).
    pub fn modes(&self) -> Vec<Mode> {
        match &self.modes {
            ModeSource::Drm => read_drm_modes(Path::new("/sys/class/drm"), Path::new("/dev/dri")),
            ModeSource::Fixed(m) => m.clone(),
        }
    }
}

// ---- the setting and its trial, on disk ----

/// The setting in `dir` (the console's data folder).
pub fn load_setting(dir: &Path) -> Setting {
    std::fs::read_to_string(dir.join(CONF_FILE))
        .map(|t| Setting::from_conf(&t))
        .unwrap_or_default()
}

/// Stores the setting; the default is no file at all, so the session starts as it always did.
pub fn save_setting(dir: &Path, s: &Setting) -> std::io::Result<()> {
    let path = dir.join(CONF_FILE);
    if s.is_default() {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, s.to_conf())?;
    std::fs::rename(tmp, path)
}

/// A change the player hasn't confirmed yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trial {
    /// What to go back to.
    pub previous: Setting,
    /// What is being tried (what `display.conf` holds while the trial lasts).
    pub trial: Setting,
    /// How many times the console started with this trial pending: 0 until the restart that
    /// applies it.
    #[serde(default)]
    pub starts: u32,
}

pub fn load_trial(dir: &Path) -> Option<Trial> {
    toml::from_str(&std::fs::read_to_string(dir.join(TRIAL_FILE)).ok()?).ok()
}

pub fn save_trial(dir: &Path, t: &Trial) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(TRIAL_FILE);
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, toml::to_string(t).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, path)
}

pub fn clear_trial(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(TRIAL_FILE));
}

/// What the console does about a pending trial when it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupAction {
    /// No trial.
    Nothing,
    /// The first start with the new setting: ask "Keep this display mode?" for [`KEEP_SECONDS`].
    Ask,
    /// Go back to the previous setting and restart the session, with the line to tell afterwards.
    Revert(&'static str),
}

/// The trial state machine, decided at every console start-up. The player's answer (keep, or
/// back) and the countdown running out end a trial while the console runs; this covers the rest,
/// which is what makes the revert work when nothing is visible:
///
/// - the first start with the trial pending asks (and counts the start);
/// - a start with it still pending means it was never answered (the screen stayed black and the
///   console was power-cycled, or the shell crashed): back to the previous setting at once;
/// - `display.conf` no longer holding the trial means the session script gave up on it (gamescope
///   couldn't start with it): back to the previous setting too.
pub fn startup_action(trial: Option<&Trial>, current: &Setting) -> StartupAction {
    let Some(t) = trial else {
        return StartupAction::Nothing;
    };
    if *current != t.trial {
        return StartupAction::Revert("That display mode didn't work, so the previous one is back");
    }
    if t.starts == 0 {
        StartupAction::Ask
    } else {
        StartupAction::Revert("The display mode wasn't confirmed, so the previous one is back")
    }
}

/// Ends the trial by going back: the previous setting is stored, the marker removed and `note`
/// left for the next start-up to show.
pub fn revert(dir: &Path, t: &Trial, note: &str) -> std::io::Result<()> {
    save_setting(dir, &t.previous)?;
    clear_trial(dir);
    std::fs::write(dir.join(NOTICE_FILE), note)
}

/// The line left by a revert, once.
pub fn take_notice(dir: &Path) -> Option<String> {
    let path: PathBuf = dir.join(NOTICE_FILE);
    let text = std::fs::read_to_string(&path).ok()?;
    let _ = std::fs::remove_file(&path);
    Some(text.trim().to_string()).filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `drm_mode_modeinfo` the way the kernel lays it out.
    fn record(w: u16, h: u16, hz: u32, flags: u32) -> Vec<u8> {
        let mut m = vec![0u8; MODEINFO_LEN];
        m[4..6].copy_from_slice(&w.to_ne_bytes());
        m[14..16].copy_from_slice(&h.to_ne_bytes());
        m[24..28].copy_from_slice(&hz.to_ne_bytes());
        m[28..32].copy_from_slice(&flags.to_ne_bytes());
        m
    }

    fn mode(width: u32, height: u32, hz: u32) -> Mode {
        Mode { width, height, hz }
    }

    #[test]
    fn modes_are_deduplicated_sorted_and_progressive() {
        let bytes: Vec<u8> = [
            record(3840, 2160, 60, 0),
            record(1920, 1080, 120, 0),
            // The same size and rate again under other timings (reduced blanking, a VIC).
            record(3840, 2160, 60, 0),
            record(1920, 1080, 60, 0),
            record(1920, 1080, 60, 0),
            // Interlaced and double-scan modes aren't offered.
            record(1920, 1080, 60, 1 << 4),
            record(720, 480, 60, 1 << 5),
            // Broken records.
            record(0, 1080, 60, 0),
            record(1280, 720, 0, 0),
            record(3840, 2160, 120, 0),
        ]
        .concat();
        assert_eq!(
            parse_modes(&bytes),
            [
                mode(1920, 1080, 60),
                mode(1920, 1080, 120),
                mode(3840, 2160, 60),
                mode(3840, 2160, 120),
            ]
        );
        // A truncated trailing record is ignored.
        assert_eq!(parse_modes(&bytes[..MODEINFO_LEN + 10]).len(), 1);
        assert!(parse_modes(&[]).is_empty());
    }

    #[test]
    fn only_hdmi_and_displayport_connectors_count() {
        assert!(is_tv_connector("card1-HDMI-A-1"));
        assert!(is_tv_connector("card0-DP-2"));
        assert!(!is_tv_connector("card0-eDP-1"));
        assert!(!is_tv_connector("card0-Writeback-1"));
        assert!(!is_tv_connector("card0"));
    }

    #[test]
    fn gamescope_gets_size_refresh_and_adaptive_sync() {
        let s = Setting {
            mode: Some(mode(3840, 2160, 120)),
            vrr: true,
        };
        assert_eq!(
            s.gamescope_args(),
            ["-W", "3840", "-H", "2160", "-r", "120", "--adaptive-sync"]
        );
        let auto_vrr = Setting {
            mode: None,
            vrr: true,
        };
        assert_eq!(auto_vrr.gamescope_args(), ["--adaptive-sync"]);
        // Nothing chosen: today's command line, no extra options.
        assert!(Setting::default().gamescope_args().is_empty());
        assert!(Setting::default().is_default());
    }

    #[test]
    fn the_conf_file_round_trips_and_ignores_junk() {
        let s = Setting {
            mode: Some(mode(2560, 1440, 144)),
            vrr: true,
        };
        assert_eq!(Setting::from_conf(&s.to_conf()), s);
        assert_eq!(Setting::from_conf(""), Setting::default());
        // A mode needs all three numbers; zero and text don't count.
        assert_eq!(Setting::from_conf("width=1920\nheight=1080\n").mode, None);
        assert_eq!(
            Setting::from_conf("width=0\nheight=1080\nrefresh=60\n").mode,
            None
        );
        assert!(Setting::from_conf("width=x\nvrr=1\n").vrr);
        assert_eq!(Setting::from_conf("junk\n=\nvrr=0\n"), Setting::default());
    }

    #[test]
    fn saving_the_default_removes_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let s = Setting {
            mode: Some(mode(1920, 1080, 60)),
            vrr: false,
        };
        save_setting(dir.path(), &s).unwrap();
        assert_eq!(load_setting(dir.path()), s);
        save_setting(dir.path(), &Setting::default()).unwrap();
        assert!(!dir.path().join(CONF_FILE).exists());
        // Removing what isn't there is fine.
        save_setting(dir.path(), &Setting::default()).unwrap();
    }

    fn trial(starts: u32) -> Trial {
        Trial {
            previous: Setting::default(),
            trial: Setting {
                mode: Some(mode(3840, 2160, 120)),
                vrr: true,
            },
            starts,
        }
    }

    #[test]
    fn a_trial_asks_once_then_reverts() {
        let t = trial(0);
        assert_eq!(startup_action(None, &t.trial), StartupAction::Nothing);
        // First start with the new setting in force: ask.
        assert_eq!(startup_action(Some(&t), &t.trial), StartupAction::Ask);
        // Started again with it unanswered: back, without asking.
        assert!(matches!(
            startup_action(Some(&trial(1)), &t.trial),
            StartupAction::Revert(_)
        ));
        // The session script dropped the setting (gamescope refused it): back.
        assert!(matches!(
            startup_action(Some(&t), &Setting::default()),
            StartupAction::Revert(_)
        ));
    }

    #[test]
    fn a_revert_restores_the_previous_setting_and_leaves_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let mut t = trial(0);
        t.previous = Setting {
            mode: Some(mode(1920, 1080, 60)),
            vrr: false,
        };
        save_setting(dir.path(), &t.trial).unwrap();
        save_trial(dir.path(), &t).unwrap();
        assert_eq!(load_trial(dir.path()), Some(t.clone()));
        revert(dir.path(), &t, "back").unwrap();
        assert_eq!(load_setting(dir.path()), t.previous);
        assert_eq!(load_trial(dir.path()), None);
        assert_eq!(take_notice(dir.path()).as_deref(), Some("back"));
        assert_eq!(take_notice(dir.path()), None);
        // The next start-up has nothing left to do.
        assert_eq!(
            startup_action(load_trial(dir.path()).as_ref(), &load_setting(dir.path())),
            StartupAction::Nothing
        );
    }

    #[test]
    fn a_revert_to_automatic_removes_the_conf_file() {
        let dir = tempfile::tempdir().unwrap();
        let t = trial(1);
        save_setting(dir.path(), &t.trial).unwrap();
        assert!(dir.path().join(CONF_FILE).exists());
        revert(dir.path(), &t, "back").unwrap();
        assert!(!dir.path().join(CONF_FILE).exists());
    }
}
