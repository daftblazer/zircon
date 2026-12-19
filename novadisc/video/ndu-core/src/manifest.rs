//! `disc.json` types. The JSON Schema is generated from these structs, so doc
//! comments here become the schema descriptions.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Format version this crate reads and writes.
pub const FORMAT_VERSION: &str = "0.1-dev";

/// Root of `/NDISC/disc.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Disc {
    /// Optional JSON Schema reference for editor support. Ignored by players.
    #[serde(rename = "$schema", default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Format version, e.g. "0.1-dev".
    pub ndu: String,
    /// Disc UUID. Player resume and watched state are keyed by this.
    pub id: String,
    /// Human-readable disc title.
    pub title: String,
    /// Codecs and features beyond the baseline, e.g. "codec:hevc".
    /// The codec profile the disc keeps to (`"NDV 1.0"`), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// Menu coordinate space; scaled to the screen.
    #[serde(default)]
    pub canvas: Canvas,
    #[serde(default)]
    pub theme: Theme,
    #[serde(default)]
    pub tracks: Tracks,
    /// String variables with their default values. `audio` and `subs` are
    /// built in and drive track selection.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vars: BTreeMap<String, String>,
    pub titles: BTreeMap<String, Title>,
    /// Sagas, seasons, etc. Used by the auto menu.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub groups: Vec<Group>,
    /// Title played by "skip to main content". Required on every disc.
    pub main: String,
    /// Actions run when the disc is opened. Empty means show the top menu.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub first_play: Vec<Action>,
    /// Scene shown for "top menu". Absent means the player builds an auto menu.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_menu: Option<String>,
    /// Overlay scene shown for "pop-up menu" during playback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popup: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scenes: BTreeMap<String, Scene>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Canvas {
    pub width: u32,
    pub height: u32,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
        }
    }
}

/// Styling for text buttons. Colors are "#rrggbb" or "#rrggbbaa".
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    /// Font file relative to /NDISC, e.g. "FONT/Main.ttf". Absent = player default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
}

/// Logical tracks, matched to Matroska tracks by language tag.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Tracks {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub audio: Vec<TrackDef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subtitle: Vec<TrackDef>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TrackDef {
    /// Value used in the `audio` / `subs` variables.
    pub id: String,
    /// ISO 639-2 language tag as stored in the Matroska track, e.g. "jpn".
    pub lang: String,
    /// Display name.
    pub label: String,
    /// Also match a Matroska track whose name contains this (any case), e.g.
    /// "Signs" for signs & songs next to full subtitles in the same language.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Also match the Matroska forced flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forced: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Title {
    pub name: String,
    /// Episode number, for display and sorting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u32>,
    /// Items played back to back, gaplessly.
    pub playlist: Vec<PlayItem>,
    /// Actions fired at points on the title's timeline.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<TimelineEvent>,
    /// Actions run when the title ends. Absent = return to the scene that
    /// started playback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_end: Option<Vec<Action>>,
    /// The title's own pop-up scene (an overlay); absent = the disc's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub popup: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlayItem {
    /// Matroska file relative to /NDISC, e.g. "STREAM/ep01.mkv".
    pub file: String,
    /// Start time in seconds. Absent = start of file.
    #[serde(rename = "in", default, skip_serializing_if = "Option::is_none")]
    pub in_: Option<f64>,
    /// End time in seconds. Absent = end of file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub out: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TimelineEvent {
    /// Seconds from the start of the title (across playlist items).
    pub at: f64,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Group {
    pub id: String,
    pub name: String,
    pub titles: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Scene {
    /// Absent on overlay scenes; video shows through.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub background: Option<Background>,
    /// Drawn over playing video instead of replacing it (pop-up menus).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overlay: bool,
    /// Button focused when the scene opens, unless the last button focused
    /// (in any scene) was in this one: then that one, as Blu-ray players do.
    pub focus: String,
    /// Always open on `focus`, never on the remembered button.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_focus: bool,
    pub buttons: Vec<Button>,
    /// Actions for the Back / B button. Absent = do nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub back: Option<Vec<Action>>,
    /// A clip played before the scene appears (path under /NDISC): once per
    /// insert, or every time with `intro_every_time`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intro: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub intro_every_time: bool,
    /// Run when nothing is pressed for a while.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<Timeout>,
    /// Seconds the scene's graphics take to fade in when it appears.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_in: Option<f64>,
    /// Seconds they take to fade out when it's left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fade_out: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Timeout {
    pub seconds: f64,
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Background {
    /// Still image relative to /NDISC.
    Image(String),
    /// Looping Matroska file relative to /NDISC.
    Video(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Button {
    /// Unique within the scene.
    pub id: String,
    /// Text drawn with the disc theme. Needed unless `images` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<ButtonImages>,
    /// [x, y, width, height] in canvas pixels.
    pub rect: [u32; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub up: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub right: Option<String>,
    /// Hidden (and skipped by navigation) when false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visible_if: Option<Condition>,
    /// Drawn in the "active" state when true (current choice, watched).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_if: Option<Condition>,
    #[serde(default)]
    pub actions: Vec<Action>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ButtonImages {
    pub normal: String,
    pub focus: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<String>,
}

/// One-key object naming the action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// Play a title, optionally from a time in seconds.
    Play(PlayAction),
    /// Resume the last interrupted title on this disc.
    Resume(Empty),
    /// Show a scene. A non-overlay scene stops playback.
    Goto(String),
    /// Set a variable.
    Set(SetAction),
    /// Hide the pop-up menu and continue playback.
    ClosePopup(Empty),
    /// Return to the previous scene.
    Back(Empty),
    If(IfAction),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlayAction {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetAction {
    pub var: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct IfAction {
    pub cond: Condition,
    pub then: Vec<Action>,
    #[serde(rename = "else", default, skip_serializing_if = "Vec::is_empty")]
    pub else_: Vec<Action>,
}

/// One-key object naming the test.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Condition {
    /// [variable, value]: true when the variable equals the value.
    Eq((String, String)),
    Not(Box<Condition>),
    All(Vec<Condition>),
    Any(Vec<Condition>),
    /// True/false: whether the player has a resume point for this disc.
    CanResume(bool),
    /// True when the given title has been watched.
    Watched(String),
}

impl Disc {
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(s)
    }

    /// JSON Schema for `disc.json`, generated from these types.
    pub fn json_schema() -> schemars::Schema {
        schemars::schema_for!(Disc)
    }
}
