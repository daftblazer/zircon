//! What the console last said, as the screens read it (the shell's `ctx`): every `Ui` state is
//! folded into [`Ctx`]; screens only read it.

use std::path::PathBuf;

use serde_json::{Value, json};
use zircon_console::display::{Mode, Setting};
use zircon_console::firstboot;
use zircon_console::installer;
use zircon_console::sound::ChannelChoice;
use zircon_console::{CardStatus, DebugStatus, DriveInfo, InstallInfo, LanguageChoice, PlaceSaves};

/// A game or disc still in the drive on the home screen, or the one it asks for.
#[derive(Debug, Clone, PartialEq)]
pub struct Disc {
    pub title: String,
    pub art: Option<PathBuf>,
    pub label: Option<PathBuf>,
    pub backdrop: Option<PathBuf>,
    /// Not in the drive: the disc `[n, total]` a partly installed game needs next.
    pub wanted: Option<[u32; 2]>,
}

/// What Settings shows.
#[derive(Debug, Clone, Default)]
pub struct SettingsInfo {
    pub updates: String,
    pub appearance: String,
    pub accent: String,
    pub startup_disc: String,
    /// Whether games may save to internal memory: `on` or `off`.
    pub internal_saves: String,
    pub timezone: String,
    pub language: String,
    pub languages: Vec<LanguageChoice>,
    pub installs: Vec<InstallInfo>,
    pub update_source: String,
    pub debug: DebugStatus,
    pub update_pin: bool,
}

#[derive(Debug, Clone)]
pub struct DisplayInfo {
    pub modes: Vec<Mode>,
    pub setting: Setting,
    pub can_change: bool,
}

#[derive(Debug, Clone)]
pub struct SoundInfo {
    pub volume: Option<u8>,
    pub muted: bool,
    pub channels: Vec<ChannelChoice>,
    pub channel: Option<String>,
    /// The speaker test is on: the speaker heard now (empty: about to start).
    pub testing: Option<String>,
}

#[derive(Debug, Clone)]
pub enum UpdatesInfo {
    Ask {
        question: String,
        details: Vec<String>,
        warning: String,
        yes: String,
        no: String,
    },
    /// The update PIN is asked for.
    Pin { title: String, notice: String },
    Installing {
        item: String,
        done: u32,
        total: u32,
        step: String,
        fraction: Option<f32>,
    },
}

/// The input service (zircon-input) as the Controllers screens show it.
#[derive(Debug, Clone)]
pub struct InputInfo {
    /// The service is there.
    pub up: bool,
    pub pads: Vec<Value>,
    /// The running game (its id).
    pub game: Option<String>,
    pub passthrough: bool,
    pub settings: Value,
    pub layout: Value,
    /// Live state of the pad being tested.
    pub state: Option<Value>,
}

impl InputInfo {
    /// Pads with Nintendo's letters are read by them: the running game's own choice, else the setting.
    pub fn by_letter(&self) -> bool {
        self.game
            .as_ref()
            .and_then(|_| self.layout.get("nintendo"))
            .and_then(Value::as_bool)
            .unwrap_or_else(|| jbool(&self.settings, "nintendo_layout"))
    }
}

impl Default for InputInfo {
    fn default() -> Self {
        InputInfo {
            up: false,
            pads: Vec::new(),
            game: None,
            passthrough: false,
            settings: json!({"nintendo_layout": true, "deadzone_left": 0, "deadzone_right": 0}),
            layout: json!({"remap": {}, "passthrough": false}),
            state: None,
        }
    }
}

/// What the first-boot screens list.
#[derive(Debug, Clone, Default)]
pub struct FirstBootInfo {
    pub outputs: Vec<firstboot::Output>,
    pub links: Vec<firstboot::NetLink>,
}

#[derive(Debug, Clone)]
pub struct Ctx {
    pub card: CardStatus,
    pub title: String,
    pub art: Option<PathBuf>,
    pub label: Option<PathBuf>,
    pub backdrop: Option<PathBuf>,
    pub problem: String,
    pub disc: Option<Disc>,
    pub saves_to: String,
    pub video: bool,
    pub reading: bool,
    /// The pulled card's name and slot.
    pub removed_card: (String, Option<u8>),
    pub notice: String,
    pub places: Vec<PlaceSaves>,
    pub drives: Vec<DriveInfo>,
    pub display: DisplayInfo,
    pub display_keep: (u32, Setting),
    pub sound: SoundInfo,
    pub settings: SettingsInfo,
    pub updates: UpdatesInfo,
    pub loading_saves: bool,
    /// The game is being installed from its disc: bytes in and in all (total 0 = counting).
    pub installing: Option<(u64, u64)>,
    pub installer: Option<installer::View>,
    pub first_boot: FirstBootInfo,
    /// The last key came from a gamepad (the controller page of first boot waits for one).
    pub from_pad: bool,
    pub appliance: bool,
    pub input: InputInfo,
    /// The last thing the player chose (action name).
    pub last_act: String,
}

impl Ctx {
    pub fn new(appliance: bool) -> Ctx {
        Ctx {
            card: CardStatus::None,
            title: String::new(),
            art: None,
            label: None,
            backdrop: None,
            problem: String::new(),
            disc: None,
            saves_to: String::new(),
            video: false,
            reading: false,
            removed_card: (String::new(), None),
            notice: String::new(),
            places: Vec::new(),
            drives: Vec::new(),
            display: DisplayInfo {
                modes: Vec::new(),
                setting: Setting::default(),
                can_change: true,
            },
            display_keep: (15, Setting::default()),
            sound: SoundInfo {
                volume: None,
                muted: false,
                channels: Vec::new(),
                channel: None,
                testing: None,
            },
            settings: SettingsInfo {
                updates: "auto".into(),
                appearance: "dark".into(),
                accent: "white".into(),
                startup_disc: "play".into(),
                internal_saves: "on".into(),
                language: "english".into(),
                ..SettingsInfo::default()
            },
            updates: UpdatesInfo::Installing {
                item: String::new(),
                done: 0,
                total: 1,
                step: String::new(),
                fraction: None,
            },
            loading_saves: false,
            installing: None,
            installer: None,
            first_boot: FirstBootInfo::default(),
            from_pad: false,
            appliance,
            input: InputInfo::default(),
            last_act: String::new(),
        }
    }

    pub fn pad_count(&self) -> usize {
        if self.input.up {
            self.input.pads.len()
        } else {
            0
        }
    }
}

/// A value of the input service's JSON.
pub fn jstr(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub fn jf(v: &Value, k: &str) -> f32 {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0) as f32
}

pub fn jbool(v: &Value, k: &str) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(false)
}
