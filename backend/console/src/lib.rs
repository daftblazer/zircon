//! The console: insert a disc, it plays; quit, it's safe to remove. Media events and the
//! player's inputs go in, [`Ui`] states come out, and a UI (the shell, or the CLI) draws them.
//! Save handling follows "Memory cards" in `docs/disc-format.md`; installs and the
//! rest of how Zircon plays a disc are in `docs/zircon.md`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use novadisc_protocol::{CardInfo, CardPurpose, Command, Event, GameConfig};
use tokio::sync::mpsc;
use zircon_install::{InParts, InstallError, Installs, Overlay};
use zircon_launch::{GameSession, LaunchOptions, Program, SessionMsg};
use zircon_media::manifest::{ART_BACKDROP, ART_ICON, ART_LABEL, ART_TITLE, art_file_problem};
use zircon_media::{CardManifest, GameManifest, MediaEvent, Medium, MediumKind, VideoHeader};
use zircon_saves::{LocationKind, Meta, Prepared, SaveLocation, Staging};

/// How long a game gets to answer `flush_saves` before the console sleeps.
const SLEEP_FLUSH: Duration = Duration::from_secs(4);

mod av;
pub mod debug;
pub mod display;
pub mod firstboot;
pub mod installer;
pub mod language;
pub mod pin;
pub mod players;
pub mod power;
pub mod sound;
pub mod speakers;
pub mod timezone;
mod updates;

#[derive(Debug, Clone)]
pub struct ConsoleConfig {
    /// Folders holding player programs (see [`players::default_dirs`]).
    pub players_dirs: Vec<PathBuf>,
    /// `$XDG_DATA_HOME/zircon`: staging, the internal card, installs, themes.
    pub data_dir: PathBuf,
    /// `$XDG_RUNTIME_DIR/zircon`: control sockets, game configs, game dir links.
    pub run_dir: PathBuf,
    pub game_config: GameConfig,
    /// Plain games count as started when their first window maps (the shell, which owns the
    /// screen), not when they are spawned (the text console: games there may have none).
    pub wait_for_window: bool,
    /// A handheld: its game lies ready to play in the medium's `game/` folder, so nothing is
    /// installed.
    pub in_place: bool,
    /// `$XDG_CACHE_HOME/zircon`: each title's cache dir (`<cache>/<game-id>`), never synced.
    pub cache_dir: PathBuf,
    /// The appliance's system updates; `None` everywhere else.
    pub system: Option<SystemSetup>,
    /// Remote debugging; `None` everywhere but the appliance.
    pub debug: Option<debug::DebugSetup>,
    /// Set on the installer stick: the console is the installer, nothing else.
    pub installer: Option<installer::InstallerSetup>,
    /// Where the display's modes come from and how a change is applied (Settings > Display).
    pub display: display::DisplaySetup,
    /// The PipeWire tools Settings > Sound runs.
    pub sound: sound::SoundSetup,
}

/// How the appliance's console updates the system it runs on ("System updates" in
/// `docs/repository-format.md`).
#[derive(Debug, Clone)]
pub struct SystemSetup {
    /// The running image (`/usr/lib/zircon/system.toml`).
    pub info: zircon_updates::system::SystemInfo,
    /// Run as `<request...> <medium root>`: asks the root helper to stage the medium's system
    /// update, and returns when it's done.
    pub request: Vec<String>,
    /// `/run/zircon`: the helper's status, the boot check's result, the console's ready mark.
    pub run_dir: PathBuf,
    /// Restarts the console once an update is staged.
    pub restart: Vec<String>,
}

/// What the UI should show or announce.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind")]
pub enum Ui {
    /// The insert screen, with the memory card status in the corner. `disc` is the game or
    /// disc still in the drive (it quit, or start-up is set to show it): the screen offers to
    /// play it instead of asking for one.
    InsertScreen {
        card: CardStatus,
        disc: Option<InsertedDisc>,
        look: Look,
    },
    /// The card status changed (any screen).
    Card {
        card: CardStatus,
    },
    /// A disc went into an optical drive and is being read (spinning up and mounting can take
    /// a while); `Loading` or `Problem` follows, or `InsertScreen` if it comes out again.
    Reading,
    /// A disc was detected and is being checked.
    Loading {
        title: String,
        /// The disc's title art (its logo), if it has one.
        art: Option<String>,
        /// The picture printed on the disc (`art/label.png`), if the disc has a valid one.
        label: Option<String>,
        /// The disc's wide picture (`art/backdrop.png`), if the disc has a valid one.
        backdrop: Option<String>,
    },
    /// The game is being installed from its disc, before it starts (after `Loading`): `done`
    /// of `total` bytes (`total` is 0 until the copy has counted its files).
    Installing {
        title: String,
        done: u64,
        total: u64,
    },
    /// One clear message about the inserted cartridge; shown until it's removed.
    Problem {
        message: String,
    },
    /// The game is running.
    Playing {
        title: String,
        saves_to: String,
        /// A video disc: the menu talks about a disc and has no saves or reset.
        video: bool,
    },
    /// The game is paused (the in-game menu is open).
    Paused,
    Resumed,
    Saved {
        to: String,
    },
    /// Saves couldn't be written; they are kept on the console.
    SavesWaiting {
        message: String,
    },
    /// The save card was pulled mid-game: the game is paused until a card is back or the player
    /// picks internal memory.
    CardRemoved {
        /// The pulled card's name.
        card: String,
        /// Its card slot, in a game using several cards at once (`None` with one card).
        slot: Option<u8>,
    },
    /// The card behind CardRemoved is back; Resume works again. (A pulled cartridge or disc
    /// stops the game instead: the insert screen follows.)
    CanResume,
    SafeToRemove,
    /// A line the core printed.
    CoreOutput {
        line: String,
    },
    /// Something worth telling the player (a short notice).
    Info {
        message: String,
    },
    /// A diagnostic for the log only (what started, details behind a Problem).
    Log {
        message: String,
    },
    /// The game asks the person which memory card to use, in its own window: the loading screen
    /// steps aside.
    GameAsks,
    /// The save manager's contents (after `Input::OpenSaveManager` and after every change).
    SaveManager {
        places: Vec<PlaceSaves>,
        /// Drives that could be formatted as memory cards.
        drives: Vec<DriveInfo>,
    },
    /// What Settings shows.
    Settings {
        /// Installing from media: `auto`, `ask` or `off`.
        updates: String,
        /// The look: `dark` or `light`, and the accent colour's id.
        appearance: String,
        accent: String,
        /// What a disc that is in at start-up does: `play` or `show` (on the home screen).
        startup_disc: String,
        /// `on` or `off` (see [`INTERNAL_SAVES`]).
        internal_saves: String,
        /// The console's language (a Steam API language name) and every one to choose from.
        language: String,
        languages: Vec<LanguageChoice>,
        /// The time zone's tz database name (see [`timezone`]).
        timezone: String,
        /// Installed games (Settings > Storage), by title.
        installs: Vec<InstallInfo>,
        /// The address system updates are fetched from (empty: none).
        update_source: String,
        /// Remote debugging.
        debug: DebugStatus,
        /// An update PIN is set.
        update_pin: bool,
    },
    /// The first-boot flow (a new console: language, display, controller, network). The language
    /// is in `Ui::Settings`, sent just before. Sent again when the display mode changed.
    FirstBoot {
        /// The display outputs and their modes; empty when the compositor can't say.
        outputs: Vec<firstboot::Output>,
        /// Network adapters and whether each has a link (nothing is contacted).
        links: Vec<firstboot::NetLink>,
    },
    /// The installer's screen (only on the installer stick, see [`installer`]).
    Installer(installer::View),
    /// A question about a medium's updates (trust its key, install what it offers). Answer with
    /// `Input::UpdateAnswer`.
    UpdateAsk {
        question: String,
        details: Vec<String>,
        /// "" or a line to stand out (a changed key).
        warning: String,
        yes: String,
        no: String,
    },
    /// The update PIN is asked for (answer with `Input::PinEntered` or `Input::PinCancel`).
    PinAsk {
        /// What is being asked ("Enter the update PIN").
        title: String,
        /// "" or why it is asked again ("Wrong PIN").
        notice: String,
    },
    /// A PIN question asked from Settings is over (the PIN screen goes away).
    PinClosed,
    /// Installing package `done + 1` of `total`. `step` names what is happening to it
    /// ("Copying", "Checking", "Installing"; empty: just the package) and `fraction` is how far
    /// the whole job has come (0 to 1) when the console knows it more finely than by package.
    Updating {
        item: String,
        done: u32,
        total: u32,
        step: String,
        fraction: Option<f32>,
    },
    /// Settings > Display: the connector's modes, what is set and whether it can be changed now.
    Display {
        modes: Vec<display::Mode>,
        setting: display::Setting,
        /// `false` while a game runs: the screen only shows the setting.
        can_change: bool,
    },
    /// After the session restarted with a new display mode: "Keep this display mode?" with
    /// `seconds` left; the console goes back by itself when they run out.
    DisplayKeep {
        seconds: u32,
        setting: display::Setting,
    },
    /// The shell should exit so the session restarts (a new display mode only takes effect when
    /// gamescope starts).
    RestartSession,
    /// Settings > Sound.
    Sound {
        /// Percent in steps of 5; `None` when there is no sound output.
        volume: Option<u8>,
        muted: bool,
        /// The channel counts the output has profiles for (empty: not changeable) and the one in use.
        channels: Vec<sound::ChannelChoice>,
        channel: Option<String>,
    },
    /// Settings > Sound > Test speakers: the speaker that should be heard now (empty: about to
    /// start), or `None` when the test is over.
    SpeakerTest {
        speaker: Option<String>,
    },
}

impl Ui {
    /// This state replaces what is on screen (as opposed to a notice or a status update).
    fn owns_the_screen(&self) -> bool {
        matches!(
            self,
            Ui::InsertScreen { .. }
                | Ui::Reading
                | Ui::Loading { .. }
                | Ui::Installing { .. }
                | Ui::Problem { .. }
                | Ui::Playing { .. }
                | Ui::FirstBoot { .. }
                | Ui::UpdateAsk { .. }
                | Ui::PinAsk { .. }
                | Ui::Updating { .. }
                | Ui::DisplayKeep { .. }
        )
    }
}

/// A game or disc that is in the drive while the insert screen shows.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct InsertedDisc {
    pub title: String,
    /// The disc's title art (its logo), if it has one.
    pub art: Option<String>,
    /// The picture printed on the disc (`art/label.png`), if the disc has a valid one.
    pub label: Option<String>,
    /// The disc's wide picture (`art/backdrop.png`), if the disc has a valid one.
    pub backdrop: Option<String>,
    /// Not in the drive but wanted there: disc `[n, total]` of a game on several discs that is
    /// partly installed. [`Input::NotNow`] stops asking.
    pub wanted: Option<[u32; 2]>,
}

/// How the console looks: the player's choices in Settings, sent with every insert screen so the
/// UI has them from the first frame.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Look {
    /// One of [`APPEARANCES`].
    pub appearance: String,
    /// One of [`ACCENTS`].
    pub accent: String,
}

/// Settings > System > Remote debugging.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct DebugStatus {
    /// This console can do it (the appliance).
    pub available: bool,
    pub on: bool,
    /// Where to log in to, while it is on.
    pub addresses: Vec<String>,
    /// Who to log in as.
    pub user: String,
}

/// An installed game, as Settings > Storage lists it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct InstallInfo {
    pub id: String,
    pub title: String,
    pub bytes: u64,
}

/// One save location in the save manager.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct PlaceSaves {
    /// Stable id for inputs: `card:<id>`, `internal` or `cartridge`.
    pub tag: String,
    pub name: String,
    pub internal: bool,
    pub free_bytes: u64,
    pub saves: Vec<SaveInfo>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SaveInfo {
    pub cart_id: String,
    pub title: String,
    pub last_played: String,
    /// Earlier versions of the save, newest first.
    pub history: Vec<HistoryInfo>,
    /// Absolute path of the save's icon PNG, empty if it has none.
    pub icon: String,
    /// The game is running now: its save can't be changed.
    pub in_use: bool,
}

/// One earlier version of a save.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct HistoryInfo {
    /// Its name on the card; what `Input::RestoreSave` takes.
    pub entry: String,
    /// When that version was last played (RFC 3339, UTC).
    pub time: String,
}

/// A drive the save manager offers to format as a memory card.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DriveInfo {
    /// Stable id for inputs (`Input::FormatDrive`).
    pub key: String,
    /// The card's name when it has a `card.toml`, else the device.
    pub name: String,
    pub device: String,
    pub size_bytes: u64,
    /// It carries a `card.toml` but isn't a usable memory card (not btrfs, or format 0).
    pub needs_format: bool,
    /// A whole USB drive (everything on it goes), not a filesystem already on the console.
    pub whole: bool,
    /// What the drive reports itself as ("Vendor Model"); empty for a card.
    pub model: String,
    /// What is on it, one line per filesystem; empty when blank (or for a card).
    pub contents: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(tag = "kind")]
pub enum CardStatus {
    None,
    Card { name: String, free_bytes: u64 },
}

/// The player's actions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Input {
    /// Back + Start: pause and open the in-game menu.
    OpenMenu,
    Resume,
    Reset,
    /// Quit to the insert screen.
    Quit,
    /// After the card was pulled: save to internal memory instead.
    SaveToInternal,
    /// Show the save manager (answered with `Ui::SaveManager`).
    OpenSaveManager,
    CopySave {
        cart_id: String,
        from: String,
        to: String,
    },
    MoveSave {
        cart_id: String,
        from: String,
        to: String,
    },
    DeleteSave {
        cart_id: String,
        place: String,
    },
    /// Writes an earlier version of a save (`HistoryInfo::entry`) as the new save.
    RestoreSave {
        cart_id: String,
        place: String,
        entry: String,
    },
    /// Formats a drive (`DriveInfo::key`) as an empty memory card. Erases it.
    FormatDrive {
        key: String,
    },
    /// Show Settings (answered with `Ui::Settings`).
    OpenSettings,
    /// Settings > Display (answered with `Ui::Display`).
    OpenDisplay,
    /// Settings > Display > Apply: this mode (`None`: Automatic) and VRR setting. Stores it, then
    /// restarts the session ([`Ui::RestartSession`]); the next start asks to keep it.
    ApplyDisplay {
        mode: Option<display::Mode>,
        vrr: bool,
    },
    /// The answer to `Ui::DisplayKeep`: keep the new mode, or go back to the previous one.
    DisplayAnswer(bool),
    /// Settings > Sound (answered with `Ui::Sound`).
    OpenSound,
    /// Settings > Sound > Volume, in percent.
    SetVolume(u8),
    /// Settings > Sound > Channels: a [`sound::Channels::id`].
    SetChannels(String),
    /// Settings > Sound > Test speakers: start (`true`) or stop the test (answered with
    /// `Ui::SpeakerTest`).
    TestSpeakers(bool),
    /// Installing from media: `auto`, `ask` or `off`.
    SetUpdates(String),
    /// The answer to `Ui::UpdateAsk`.
    UpdateAnswer(bool),
    /// The four digits typed for `Ui::PinAsk`.
    PinEntered(String),
    /// `Ui::PinAsk` was cancelled.
    PinCancel,
    /// Settings > System > Update PIN while Off: choose one.
    PinSet,
    /// Settings > System > Update PIN while On: change it (asks for the current one first).
    PinChange,
    /// Settings > System > Update PIN while On: turn it off (asks for the current one first).
    PinOff,
    /// Settings > Check for updates: fetch from the update address now.
    CheckUpdates,
    /// Settings > Update address: forget it.
    ForgetUpdateSource,
    /// Settings > Remote debugging: switch it off.
    DebugOff,
    /// Settings > Storage: delete an installed game (its disc installs it again).
    DeleteInstall(String),
    /// First boot: set this output to this mode (`firstboot::Mode::arg`); answered with a fresh
    /// `Ui::FirstBoot`.
    SetDisplayMode {
        output: String,
        mode: String,
    },
    /// Installer: look for drives again (also what Back does after a failure).
    InstallerRescan,
    /// Installer: install to this drive (`/dev/...`, one the screen listed). Erases it.
    InstallTo(String),
    /// Installer: restart the machine.
    InstallerRestart,
    /// First boot: the player went through the screens; remember it and show the insert screen.
    FirstBootDone,
    /// The console's language, by id (answered with `Ui::Settings`).
    SetLanguage(String),
    /// Settings > System > Time Zone, and the first-boot screen: a tz database name.
    SetTimezone(String),
    /// Settings > Appearance: `dark` or `light` (answered with `Ui::Settings`).
    SetAppearance(String),
    /// Settings > Accent colour: one of [`ACCENTS`] (answered with `Ui::Settings`).
    SetAccent(String),
    /// Settings > Disc in at start-up: `play` or `show` (answered with `Ui::Settings`).
    SetStartupDisc(String),
    /// Settings > System > Internal storage: one of [`INTERNAL_SAVES`].
    SetInternalSaves(String),
    /// Save manager: a new name for the memory card `place` (its tag).
    RenameCard {
        place: String,
        name: String,
    },
    /// The home screen's A on the game or disc still in the drive: play it again.
    PlayDisc,
    /// The home screen's B while it asks for the next disc of a set: not now. What is installed
    /// of it stays.
    NotNow,
    /// The home screen's menu > Eject disc.
    EjectDisc,
    /// The UI drew its first insert screen: a new system has proved itself.
    UiReady,
    /// The system is about to sleep or shut down ([`power::watch`]): pause or stop the game,
    /// write its saves, then `done.finish()`.
    PowerDown {
        kind: power::PowerKind,
        done: power::Done,
    },
    /// The system woke from sleep: a game the sleep paused goes on.
    Woke,
}

/// A language Settings can switch to.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct LanguageChoice {
    pub id: String,
    /// Its name in that language.
    pub name: String,
}

struct CardMedium {
    key: String,
    root: PathBuf,
    manifest: CardManifest,
    /// A folder standing in for a card (development): not required to be btrfs.
    dev_folder: bool,
}

/// A drive that is not a usable medium but could be formatted as a memory card.
struct Drive {
    medium: Medium,
    /// Its `card.toml` is there but the card isn't usable (not btrfs, or format 0).
    needs_format: bool,
    /// The name its `card.toml` gives, if it reads.
    card_name: Option<String>,
}

/// One of the game's card slots (slot 1 always exists; the game opens others by asking for them).
struct Slot {
    n: u8,
    staging: Staging,
    /// `None` only while its card is pulled.
    location: Option<SaveLocation>,
    /// Its card was pulled mid-game: the game is paused until a card is back (or the player picks
    /// internal memory).
    pulled: bool,
    /// The name of the card it had (for the card-removed warning).
    card_name: String,
}

/// The game is asking which memory card to use: the slot, why, and the locations it was sent.
struct Picker {
    slot: u8,
    purpose: CardPurpose,
    places: Vec<SaveLocation>,
}

struct Game {
    medium_key: String,
    /// The disc's `art/icon.png`, if it has one: written next to the game's saves.
    disc_icon: Option<PathBuf>,
    title: Title,
    session: GameSession,
    slots: Vec<Slot>,
    /// The disc was pulled: the game is being stopped.
    disc_out: bool,
    link: PathBuf,
    fatal_message: Option<String>,
    /// The last error the game reported, fatal or not: why it ended, if it then ends on its own
    /// (a video player shows "no key for this disc", then exits when the player backs out).
    last_error: Option<String>,
    picker: Option<Picker>,
    /// The game has sent its first `ready`. Until then it may still ask for a card (console
    /// games read theirs at boot); `ready_by` is the deadline, paused while the game asks.
    started: bool,
    ready_by: tokio::time::Instant,
    /// This launch of the game, as the history of its saves knows it (Unix seconds).
    session_id: u64,
    /// The game reported `saved` and the card isn't written yet: when the first and the last
    /// of those arrived.
    save_pending: Option<(tokio::time::Instant, tokio::time::Instant)>,
    /// When the card was last written.
    last_card_write: Option<tokio::time::Instant>,
    /// Dropped last: the game's files stay readable until it is gone.
    /// A Windows game's writable game dir.
    _overlay: Option<Overlay>,
}

impl Game {
    /// When the pending `saved` is written to the card: `SAVE_QUIET` after the last one, but
    /// not before `SAVE_MAX_INTERVAL` after the previous write (while saves keep coming), and
    /// never later than the quiet time.
    fn save_due(&self) -> Option<tokio::time::Instant> {
        card_write_due(self.save_pending?, self.last_card_write)
    }

    fn title(&self) -> &str {
        &self.title.title
    }

    /// What the player put in, for messages: a video disc isn't a game.
    fn noun(&self) -> &'static str {
        if self.title.video { "disc" } else { "game" }
    }

    /// The core's own words for why it ended, if it said.
    fn reason(&mut self) -> Option<String> {
        self.fatal_message.take().or_else(|| self.last_error.take())
    }

    fn cart_id(&self) -> &str {
        &self.slots[0].staging.cart_id
    }

    fn slot1(&self) -> &Slot {
        &self.slots[0]
    }

    fn card_out(&self) -> bool {
        self.slots.iter().any(|s| s.pulled)
    }

    fn waiting(&self) -> bool {
        self.card_out()
    }

    /// The warning for the first slot still waiting for its card.
    fn removed_ui(&self) -> Option<Ui> {
        let several = self.slots.len() > 1;
        self.slots
            .iter()
            .find(|s| s.pulled)
            .map(|s| Ui::CardRemoved {
                card: s.card_name.clone(),
                slot: several.then_some(s.n),
            })
    }

    /// Tags of the places other slots are using.
    fn used_by_others(&self, slot: u8) -> Vec<String> {
        self.slots
            .iter()
            .filter(|s| s.n != slot)
            .filter_map(|s| s.location.as_ref().map(|l| l.tag()))
            .collect()
    }
}

/// How often the first-boot screens look at the network adapters again.
const FIRST_BOOT_TICK: std::time::Duration = std::time::Duration::from_secs(2);

/// The network adapters with their link and address (first-boot network screen).
fn net_links() -> Vec<firstboot::NetLink> {
    firstboot::links(
        Path::new("/sys/class/net"),
        &debug::addresses_by_interface(),
    )
}

// Media events are rare; boxing would buy nothing.
#[allow(clippy::large_enum_variant)]
enum Ev {
    Media(Option<MediaEvent>),
    Input(Option<Input>),
    Core(Option<SessionMsg>),
    /// The core didn't send `ready` in time.
    StartTimeout,
    /// A disc went into a drive and nothing came of it in time.
    ReadTimeout,
    /// Time to look at the install's progress.
    InstallTick,
    /// A `saved` from the game has waited long enough for the card.
    SaveDue,
    /// The memory card a game waits for didn't come.
    NoCard,
    /// The background download reports.
    Net(Option<updates::NetEvent>),
    /// Time to look at the network adapters again (first-boot network screen).
    FirstBootTick,
    /// A second of the "Keep this display mode?" countdown.
    DisplayTick,
}

/// How long formatting a drive may take.
const FORMAT_TIMEOUT: Duration = Duration::from_secs(180);
/// A drive that hasn't given its disc back by then won't.
const EJECT_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the install is looked at (for the progress and the start).
const INSTALL_TICK: Duration = Duration::from_millis(200);

/// How long a disc in a drive may take to show up as a medium (a Blu-ray drive spins up, then
/// the disc is probed and mounted) before the console says it can't be read.
const READ_TIMEOUT: Duration = Duration::from_secs(90);

/// At start-up the media that are already in are read before anything is shown, so a disc that
/// is in goes straight to its loading screen (or the home screen's "Press A to play") instead of
/// the home screen flashing first. The snapshot of what is in arrives as a burst of events: reading
/// stops once none has come for `STARTUP_SCAN_QUIET`, or after `STARTUP_SCAN_MAX` at the latest.
const STARTUP_SCAN_QUIET: Duration = Duration::from_millis(300);
const STARTUP_SCAN_MAX: Duration = Duration::from_millis(2500);

/// A USB memory card can show up seconds after the console does, also after the disc was read.
/// For this long after the start a game waits for the card when one was in the last time (or when
/// the console never learned whether there is one): started without it, it would save to the
/// console instead.
const STARTUP_CARD_WAIT: Duration = Duration::from_secs(15);

/// A game's `saved` is written to the card once the game has sent none for this long...
const SAVE_QUIET: Duration = Duration::from_secs(5);
/// ...and, while saves keep coming (an emulator core saving every few seconds), at most once in
/// this long. Staging lives on the console's disk, so a delayed card write loses nothing.
const SAVE_MAX_INTERVAL: Duration = Duration::from_secs(30);

/// When a game's pending `saved` goes to the card, given when the first and the last of them
/// arrived and when the card was last written: `SAVE_QUIET` after the last one, but while saves
/// keep coming not before `SAVE_MAX_INTERVAL` after the previous write (and never before
/// `SAVE_QUIET` after the first).
fn card_write_due(
    (first, last): (tokio::time::Instant, tokio::time::Instant),
    last_write: Option<tokio::time::Instant>,
) -> Option<tokio::time::Instant> {
    let spaced = match last_write {
        Some(w) => (w + SAVE_MAX_INTERVAL).max(first + SAVE_QUIET),
        None => first + SAVE_QUIET,
    };
    Some((last + SAVE_QUIET).min(spaced))
}

pub struct Console {
    cfg: ConsoleConfig,
    /// The game is paused (as its core last said).
    paused: bool,
    /// The sleep paused the game (it was running): waking resumes it.
    sleep_paused: bool,
    ui: mpsc::Sender<Ui>,
    /// The speaker test that is playing (see [`speakers`]).
    speaker_test: Option<speakers::SpeakerTest>,
    cards: Vec<CardMedium>,
    /// Plain drives and cards that need formatting (the save manager offers to format them).
    drives: Vec<Drive>,
    cartridges: Vec<Medium>,
    /// Cartridges played (or refused) during their current insertion: no automatic relaunch.
    handled: HashSet<String>,
    game: Option<Game>,
    /// Installing from media: `auto`, `ask` or `off` (`<data>/console.toml`).
    updates_policy: String,
    /// The console's language: a Steam API language name (`<data>/console.toml`).
    language: String,
    /// `dark` or `light` (`<data>/console.toml`).
    appearance: String,
    /// The accent colour's id (`<data>/console.toml`).
    accent: String,
    /// `play` or `show`: what a disc that is in at start-up does (`<data>/console.toml`).
    startup_disc: String,
    internal_saves: String,
    /// The media that were already there at start-up are being read: nothing is shown yet.
    scanning: bool,
    /// The disc found during the start-up scan, started when the scan ends.
    after_scan: Option<Medium>,
    /// Whether a card was in, as stored (see [`STARTUP_CARD_WAIT`]).
    card_in: Option<bool>,
    /// Until when a game waits for the memory card, and the one that does.
    card_due: Option<tokio::time::Instant>,
    after_card: Option<Medium>,
    timezone: String,
    /// Something that owns the screen was sent (the insert screen, a loading screen, a problem...).
    screen_sent: AtomicBool,
    /// The first-boot screens are being shown (no `first-boot-done` mark yet).
    first_boot: bool,
    /// What the first-boot screens were last sent, so the network list can be re-sent when
    /// a cable goes in or an address arrives (without asking the compositor again).
    first_boot_outputs: Vec<firstboot::Output>,
    first_boot_links: Vec<firstboot::NetLink>,
    /// Drives holding only `/updates/`.
    update_drives: Vec<Medium>,
    /// Media whose repository was checked during their current insertion.
    checked_updates: HashSet<String>,
    /// Media whose `zircon-update-source.txt` and `zircon-debug.pub` were looked at.
    files_checked: HashSet<String>,
    /// The address updates are fetched from over the network (empty: none).
    update_source: String,
    /// The background download from it.
    net: updates::Network,
    /// A question about a medium's updates is open.
    flow: Option<updates::UpdateFlow>,
    /// The update PIN (`<salt hex>:<hash hex>`); none: no PIN.
    update_pin: Option<String>,
    /// The PIN question that is open.
    pin: Option<updates::pin::Task>,
    /// Media inserted during a question or a game, dealt with after it.
    waiting_media: Vec<Medium>,
    /// Media without a manifest that an external player recognised, by medium key.
    probed: std::collections::HashMap<String, PathBuf>,
    /// A disc is in a drive but not mounted yet ("Reading the disc"): until when to wait.
    reading: Option<tokio::time::Instant>,
    /// A game is being installed from its disc; it starts when the copy is done.
    installing: Option<Installing>,
    /// The disc of a partly installed set the home screen asks for.
    wanted: Option<Wanted>,
    /// Removable USB drives that can be erased and formatted whole (the save manager's list).
    usb_drives: Vec<zircon_media::UsbDrive>,
    /// The volume and channel count the player chose (`<data>/console.toml`).
    volume: Option<u8>,
    channels: Option<String>,
    /// "Keep this display mode?" is open: when it runs out.
    display_deadline: Option<tokio::time::Instant>,
}

/// `<data>/console.toml`: console-wide settings.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ConsoleSettings {
    #[serde(default = "default_updates")]
    updates: String,
    #[serde(default = "language::from_env")]
    language: String,
    /// Where updates are fetched from over the network (empty: nowhere).
    #[serde(default)]
    update_source: String,
    #[serde(default = "default_appearance")]
    appearance: String,
    #[serde(default = "default_accent")]
    accent: String,
    #[serde(default = "default_startup_disc")]
    startup_disc: String,
    #[serde(default = "default_internal_saves")]
    internal_saves: String,
    /// The volume the player set (percent), put back at start-up.
    #[serde(default)]
    volume: Option<u8>,
    /// The channel count the player chose (`sound::Channels::id`), put back at start-up.
    #[serde(default)]
    channels: Option<String>,
    /// The update PIN, salted and hashed (see [`pin`]); absent: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    update_pin: Option<String>,
    /// Whether a memory card was in (see [`STARTUP_CARD_WAIT`]); absent: not known yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    card_in: Option<bool>,
}

/// The looks Settings offers: `dark` first, the default.
pub const APPEARANCES: [&str; 2] = ["dark", "light"];
/// The accent colours Settings offers (the UI's `theme.rs` has their tones):
/// `white` first, the default.
pub const ACCENTS: [&str; 9] = [
    "white", "red", "orange", "yellow", "green", "teal", "blue", "purple", "pink",
];
/// What a disc that is in at start-up does: start the game, or wait on the home screen.
pub const STARTUP_DISCS: [&str; 2] = ["play", "show"];

/// Whether games may save to the console's own storage. Off: only to memory cards, and a game
/// without one waits for it.
pub const INTERNAL_SAVES: [&str; 2] = ["on", "off"];

fn default_internal_saves() -> String {
    INTERNAL_SAVES[0].into()
}

fn default_appearance() -> String {
    APPEARANCES[0].into()
}

fn default_accent() -> String {
    ACCENTS[0].into()
}

fn default_startup_disc() -> String {
    STARTUP_DISCS[0].into()
}

/// `value` if it is one of `known`, else the first (the default).
fn known_or_first(value: String, known: &[&str]) -> String {
    if known.contains(&value.as_str()) {
        value
    } else {
        known[0].into()
    }
}

fn default_updates() -> String {
    "auto".into()
}

impl Default for ConsoleSettings {
    fn default() -> Self {
        ConsoleSettings {
            updates: default_updates(),
            language: language::from_env(),
            update_source: String::new(),
            appearance: default_appearance(),
            accent: default_accent(),
            startup_disc: default_startup_disc(),
            internal_saves: default_internal_saves(),
            volume: None,
            channels: None,
            update_pin: None,
            card_in: None,
        }
    }
}

/// An I/O error in words a player understands (the common ones; the system's text otherwise).
fn plain_error(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        StorageFull | QuotaExceeded => "it's full".into(),
        ReadOnlyFilesystem | PermissionDenied => "it's write-protected".into(),
        NotFound => "it was removed".into(),
        _ if e.raw_os_error() == Some(libc::EIO) => {
            "it couldn't be written (it may be damaged)".into()
        }
        _ => e.to_string(),
    }
}

fn read_toml<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default()
}

fn write_toml<T: serde::Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, toml::to_string(value).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, path)
}

/// Runs the console until `input` closes. Media events come from `zircon_media::udisks` (or
/// `dirwatch` in development).
pub async fn run(
    cfg: ConsoleConfig,
    mut media: mpsc::Receiver<MediaEvent>,
    mut input: mpsc::Receiver<Input>,
    ui: mpsc::Sender<Ui>,
) {
    if let Some(setup) = cfg.installer.clone() {
        return installer::run(setup, input, ui).await;
    }
    let settings: ConsoleSettings = read_toml(&cfg.data_dir.join("console.toml"));
    let updates_policy = if updates::POLICIES.contains(&settings.updates.as_str()) {
        settings.updates
    } else {
        default_updates()
    };
    let appearance = known_or_first(settings.appearance, &APPEARANCES);
    let accent = known_or_first(settings.accent, &ACCENTS);
    let startup_disc = known_or_first(settings.startup_disc, &STARTUP_DISCS);
    let internal_saves = known_or_first(settings.internal_saves, &INTERNAL_SAVES);
    let update_source = settings.update_source;
    let update_pin = settings.update_pin;
    // Off the appliance there are no cards that come late, unless the settings know of one.
    let card_due = settings
        .card_in
        .unwrap_or(cfg.system.is_some())
        .then(|| tokio::time::Instant::now() + STARTUP_CARD_WAIT);
    let timezone = if cfg.system.is_some() {
        timezone::current(Path::new("/etc/localtime"))
    } else {
        timezone::UTC.into()
    };
    let language = if language::is_known(&settings.language) {
        settings.language
    } else {
        language::DEFAULT.into()
    };
    let mut c = Console {
        cfg,
        ui,
        cards: Vec::new(),
        cartridges: Vec::new(),
        handled: HashSet::new(),
        game: None,
        updates_policy,
        update_source,
        net: updates::Network::new(),
        files_checked: HashSet::new(),
        language,
        appearance,
        accent,
        startup_disc,
        internal_saves,
        scanning: true,
        after_scan: None,
        card_in: settings.card_in,
        card_due,
        after_card: None,
        timezone,
        screen_sent: AtomicBool::new(false),
        speaker_test: None,
        first_boot: false,
        first_boot_outputs: Vec::new(),
        first_boot_links: Vec::new(),
        update_drives: Vec::new(),
        drives: Vec::new(),
        checked_updates: HashSet::new(),
        flow: None,
        update_pin,
        pin: None,
        waiting_media: Vec::new(),
        probed: Default::default(),
        reading: None,
        installing: None,
        wanted: None,
        usb_drives: Vec::new(),
        volume: settings.volume,
        channels: settings
            .channels
            .filter(|c| sound::Channels::from_id(c).is_some()),
        paused: false,
        sleep_paused: false,
        display_deadline: None,
    };
    c.remove_stale_overlays();
    // A display mode on trial from the restart that applied it: decided before any disc is
    // looked at, so a disc that is in doesn't start under the question (see `display`).
    c.begin_display_trial().await;
    c.restore_sound();
    // Installs a power cut left half-copied.
    c.installs().sweep_partials();
    c.sync_pending_internal().await;
    let mut media_open = c.scan_media(&mut media).await;
    // Unless the scan already put a screen up (a disc loading, a problem with it).
    if !c.screen_sent.load(Ordering::Relaxed) {
        c.send(c.insert_screen()).await;
    }
    c.system_update_result().await;
    c.show_display_trial().await;
    c.check_network(false).await;
    // A handheld has one display, no network and its own controls: nothing to ask, so it starts straight into the game.
    if !c.cfg.in_place && !c.cfg.data_dir.join(firstboot::DONE_MARK).exists() {
        c.first_boot = true;
        c.show_first_boot().await;
    }
    loop {
        let ev = {
            // The ready clock stops while the game asks for a card.
            let ready_by = c
                .game
                .as_ref()
                .filter(|g| !g.started && g.picker.is_none())
                .map(|g| g.ready_by);
            let save_due = c.game.as_ref().and_then(|g| g.save_due());
            let display_wake = c.display_wake();
            let display_tick = async {
                match display_wake {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            };
            let core = async {
                match c.game.as_mut() {
                    Some(g) => g.session.next().await,
                    None => std::future::pending().await,
                }
            };
            let timeout = async {
                match ready_by {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            };
            let read_by = c.reading;
            let read_timeout = async {
                match read_by {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            };
            let save_timer = async {
                match save_due {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            };
            let card_due = c.card_due.filter(|_| c.after_card.is_some());
            let card_wait = async {
                match card_due {
                    Some(t) => tokio::time::sleep_until(t).await,
                    None => std::future::pending().await,
                }
            };
            let installing = c.installing.is_some();
            let install_tick = async {
                if installing {
                    tokio::time::sleep(INSTALL_TICK).await
                } else {
                    std::future::pending().await
                }
            };
            let first_boot = c.first_boot;
            let first_boot_tick = async {
                if first_boot {
                    tokio::time::sleep(FIRST_BOOT_TICK).await
                } else {
                    std::future::pending().await
                }
            };
            tokio::select! {
                _ = install_tick => Ev::InstallTick,
                _ = display_tick => Ev::DisplayTick,
                _ = first_boot_tick => Ev::FirstBootTick,
                m = media.recv(), if media_open => Ev::Media(m),
                i = input.recv() => Ev::Input(i),
                msg = core => Ev::Core(msg),
                _ = timeout => Ev::StartTimeout,
                _ = read_timeout => Ev::ReadTimeout,
                _ = save_timer => Ev::SaveDue,
                _ = card_wait => Ev::NoCard,
                n = c.net.events.recv() => Ev::Net(n),
            }
        };
        match ev {
            Ev::Media(Some(m)) => c.on_media(m).await,
            Ev::Media(None) => media_open = false,
            Ev::Input(Some(i)) => c.on_input(i).await,
            Ev::Input(None) => {
                if c.game.is_some() {
                    c.quit().await;
                }
                return;
            }
            Ev::Core(msg) => c.on_core(msg).await,
            Ev::StartTimeout => c.start_failed("didn't send ready in time").await,
            Ev::InstallTick => c.install_tick().await,
            Ev::SaveDue => c.sync_game().await,
            Ev::NoCard => c.no_card_came().await,
            Ev::Net(Some(n)) => c.network_event(n).await,
            Ev::Net(None) => {}
            Ev::FirstBootTick => c.first_boot_tick().await,
            Ev::DisplayTick => c.display_tick().await,
            Ev::ReadTimeout => {
                c.reading = None;
                if c.game.is_none() && c.flow.is_none() {
                    c.send(Ui::Problem {
                        message: "This disc couldn't be read".into(),
                    })
                    .await;
                }
            }
        }
    }
}

impl Console {
    async fn send(&self, u: Ui) {
        if u.owns_the_screen() {
            self.screen_sent.store(true, Ordering::Relaxed);
        }
        let _ = self.ui.send(u).await;
    }

    /// Reads the media that are in at start-up (see [`STARTUP_SCAN_QUIET`]). Returns false when
    /// the media source is gone.
    async fn scan_media(&mut self, media: &mut mpsc::Receiver<MediaEvent>) -> bool {
        let end = tokio::time::Instant::now() + STARTUP_SCAN_MAX;
        let mut open = true;
        loop {
            let wait = (tokio::time::Instant::now() + STARTUP_SCAN_QUIET).min(end);
            match tokio::time::timeout_at(wait, media.recv()).await {
                Ok(Some(ev)) => self.on_media(ev).await,
                Ok(None) => {
                    open = false;
                    break;
                }
                Err(_) => break,
            }
        }
        self.scanning = false;
        if let Some(m) = self.after_scan.take()
            && self.game.is_none()
            && self.handled.contains(&m.key)
        {
            self.start_with_card(m).await;
        }
        open
    }

    /// The insert screen with what it needs: the card, the disc still in the drive, the look.
    fn insert_screen(&self) -> Ui {
        Ui::InsertScreen {
            card: self.card_status(),
            disc: self
                .wanted_info()
                .or_else(|| self.shown_disc().and_then(disc_info)),
            look: Look {
                appearance: self.appearance.clone(),
                accent: self.accent.clone(),
            },
        }
    }

    /// The game or disc that is in the drive and not being started: one that quit, or one left
    /// on the home screen at start-up.
    fn shown_disc(&self) -> Option<&Medium> {
        if self.game.is_some() || self.installing.is_some() {
            return None;
        }
        self.cartridges
            .iter()
            .find(|m| self.handled.contains(&m.key) && disc_info(m).is_some())
    }

    /// The home screen's A on the disc it shows.
    async fn play_disc(&mut self) {
        if self.flow.is_some() {
            return;
        }
        if let Some(m) = self.shown_disc().cloned() {
            self.start_with_card(m).await;
        }
    }

    fn staging_base(&self) -> PathBuf {
        self.cfg.data_dir.join("staging")
    }

    fn internal(&self) -> std::io::Result<SaveLocation> {
        zircon_saves::internal_card(&self.cfg.data_dir.join("internal-card"))
    }

    fn card_status(&self) -> CardStatus {
        match self.cards.first() {
            Some(c) => CardStatus::Card {
                name: c.manifest.name.clone(),
                free_bytes: free_bytes(&c.root),
            },
            None => CardStatus::None,
        }
    }

    fn card_location(c: &CardMedium) -> SaveLocation {
        let (id, name) = (c.manifest.id.clone(), c.manifest.name.clone());
        SaveLocation {
            kind: if c.dev_folder {
                LocationKind::DevFolder { id, name }
            } else {
                LocationKind::Card { id, name }
            },
            root: c.root.clone(),
        }
    }

    /// Saves left unsynced for the internal card (it's always there) are written at startup.
    async fn sync_pending_internal(&mut self) {
        let Ok(internal) = self.internal() else {
            return;
        };
        for mut s in zircon_saves::unsynced(&self.staging_base()) {
            if s.state.target.as_deref() == Some("internal") && s.sync_to(&internal).is_ok() {
                self.send(Ui::Info {
                    message: match s.title() {
                        Some(t) => format!("Saves for {t} written to internal memory"),
                        None => "Saves written to internal memory".into(),
                    },
                })
                .await;
            }
        }
    }

    // ---- media ----

    async fn on_media(&mut self, ev: MediaEvent) {
        match ev {
            // A disc in a drive: say so at once, as reading it can take a while.
            MediaEvent::Disc { drive, present } => {
                let idle = self.game.is_none() && self.flow.is_none();
                if present {
                    self.send(Ui::Log {
                        message: format!("{drive}: disc inserted, reading it"),
                    })
                    .await;
                    if idle {
                        self.reading = Some(tokio::time::Instant::now() + READ_TIMEOUT);
                        self.send(Ui::Reading).await;
                    }
                } else if self.reading.take().is_some() && idle {
                    self.send(self.insert_screen()).await;
                }
            }
            MediaEvent::Inserted(mut m) => {
                // The watcher looked at the drive when it was mounted; formatting a memory card
                // mounts it and writes `card.toml` a moment later, so a drive that looked like
                // nothing is looked at again now (it may have become a card meanwhile).
                if matches!(m.kind, MediumKind::Other)
                    && let Some(k) = zircon_media::classify(&m.root)
                {
                    m.kind = k;
                }
                // It was the disc being read; whatever it is, it says so itself from here.
                let optical = m.device.starts_with("/dev/sr");
                if optical {
                    self.reading = None;
                }
                match m.kind.clone() {
                    // A card.toml on a drive that isn't btrfs is not a memory card.
                    MediumKind::Card(Ok(manifest))
                        if !m.dev_folder && !m.disc && !zircon_media::is_btrfs(&m.root) =>
                    {
                        self.needs_formatting(m, Some(manifest.name)).await;
                    }
                    MediumKind::Card(Ok(manifest)) => {
                        let card = CardMedium {
                            key: m.key.clone(),
                            root: m.root.clone(),
                            manifest,
                            dev_folder: m.dev_folder,
                        };
                        self.card_inserted(card).await;
                        self.media_inserted(m).await;
                    }
                    // Format 0 was the experimental exFAT card.
                    MediumKind::Card(Err(zircon_media::ManifestProblem::OldFormat)) => {
                        self.needs_formatting(m, None).await;
                    }
                    MediumKind::Card(Err(p)) => {
                        self.send(Ui::Info {
                            message: format!("This memory card can't be used: {}", p.message()),
                        })
                        .await;
                    }
                    MediumKind::Game(_) | MediumKind::Video(_) => {
                        self.cartridges.push(m.clone());
                        self.media_inserted(m).await;
                    }
                    MediumKind::Updates => {
                        self.update_drives.push(m.clone());
                        self.media_inserted(m).await;
                    }
                    MediumKind::Other => match self.probe(&m) {
                        Some((player, header)) => {
                            self.send(Ui::Log {
                                message: format!(
                                    "{}: no manifest; {} recognises it (id {})",
                                    m.device,
                                    player.display(),
                                    header.id
                                ),
                            })
                            .await;
                            let mut m = m;
                            m.kind = MediumKind::Video(header);
                            self.probed.insert(m.key.clone(), player);
                            self.cartridges.push(m.clone());
                            self.media_inserted(m).await;
                        }
                        None => {
                            self.send(Ui::Log {
                                message: format!("Ignoring {}: not a Zircon medium", m.device),
                            })
                            .await;
                            // A plain drive may still carry an update address or a debugging key.
                            self.media_inserted(m.clone()).await;
                            // A disc nothing installed plays: say so (a plain USB drive is just ignored).
                            let idle = self.game.is_none() && self.flow.is_none();
                            if idle && optical {
                                self.send(Ui::Problem {
                                    message: "Nothing installed on this console plays this disc"
                                        .into(),
                                })
                                .await;
                            }
                        }
                    },
                }
            }
            MediaEvent::UsbDrive(d) => {
                self.usb_drives.retain(|u| u.key != d.key);
                self.usb_drives.push(d);
            }
            MediaEvent::UsbDriveGone { key } => self.usb_drives.retain(|u| u.key != key),
            MediaEvent::Removed { key } => {
                self.update_drives.retain(|d| d.key != key);
                self.drives.retain(|d| d.medium.key != key);
                if self.media_removed_updates(&key) {
                    self.send(Ui::Info {
                        message: "The drive was removed before its updates were installed".into(),
                    })
                    .await;
                    if self.game.is_none() {
                        self.send(self.insert_screen()).await;
                    }
                    self.drain_waiting().await;
                }
                if let Some(i) = self.cards.iter().position(|c| c.key == key) {
                    let card = self.cards.remove(i);
                    self.card_removed(card).await;
                } else if let Some(i) = self.cartridges.iter().position(|c| c.key == key) {
                    self.cartridges.remove(i);
                    self.probed.remove(&key);
                    self.handled.remove(&key);
                    self.cartridge_removed(&key).await;
                }
            }
        }
    }

    /// A drive with a `card.toml` that isn't a usable memory card: remembered so the save
    /// manager can offer to format it.
    async fn needs_formatting(&mut self, m: Medium, card_name: Option<String>) {
        self.send(Ui::Info {
            message: "This card needs formatting: open the save manager".into(),
        })
        .await;
        self.drives.retain(|d| d.medium.key != m.key);
        self.drives.push(Drive {
            medium: m,
            needs_format: true,
            card_name,
        });
    }

    /// Settings > Save manager > Format: erases the drive and makes it an empty memory card,
    /// which then shows up like any card inserted.
    async fn format_drive(&mut self, key: &str) {
        if let Some(i) = self.usb_drives.iter().position(|u| u.key == key) {
            return self.format_usb_drive(i).await;
        }
        let Some(i) = self.drives.iter().position(|d| d.medium.key == key) else {
            self.send(Ui::Info {
                message: "That drive is gone".into(),
            })
            .await;
            return self.show_saves().await;
        };
        let drive = self.drives.remove(i);
        if drive.medium.dev_folder || drive.medium.disc {
            self.drives.insert(i, drive);
            self.send(Ui::Info {
                message: "Only a real drive can be formatted".into(),
            })
            .await;
            return self.show_saves().await;
        }
        self.send(Ui::Info {
            message: "Formatting the drive, please wait".into(),
        })
        .await;
        let name = zircon_media::udisks::CARD_LABEL;
        let done = tokio::time::timeout(
            FORMAT_TIMEOUT,
            zircon_media::udisks::format_as_card(&drive.medium.key, name),
        )
        .await
        .unwrap_or_else(|_| Err("it took too long".into()));
        match done {
            Ok(root) => {
                let mut m = drive.medium;
                m.kind = zircon_media::classify(&root).unwrap_or(MediumKind::Other);
                m.root = root;
                self.send(Ui::Info {
                    message: "The drive is now a memory card".into(),
                })
                .await;
                Box::pin(self.on_media(MediaEvent::Inserted(m))).await;
            }
            Err(e) => {
                self.drives.insert(i, drive);
                self.send(Ui::Info {
                    message: format!("The drive couldn't be formatted: {e}"),
                })
                .await;
            }
        }
        self.show_saves().await;
    }

    /// Erases a whole USB drive and makes it a memory card (see `udisks::format_drive_as_card`).
    async fn format_usb_drive(&mut self, i: usize) {
        let drive = self.usb_drives[i].clone();
        if drive.block == drive.key {
            // A development stand-in folder (see `dirwatch::USB_FIXTURE`).
            self.send(Ui::Info {
                message: "Only a real drive can be formatted".into(),
            })
            .await;
            return self.show_saves().await;
        }
        self.send(Ui::Info {
            message: "Erasing and formatting the drive, please wait".into(),
        })
        .await;
        let done = tokio::time::timeout(
            FORMAT_TIMEOUT,
            zircon_media::udisks::format_drive_as_card(&drive, zircon_media::udisks::CARD_LABEL),
        )
        .await
        .unwrap_or_else(|_| Err("it took too long".into()));
        match done {
            Ok(root) => {
                self.send(Ui::Info {
                    message: "The drive is now a memory card".into(),
                })
                .await;
                // The watcher mounts and reports the new card by itself; a drive that is a card
                // now is no longer offered for formatting until it is not one.
                let _ = root;
            }
            Err(e) => {
                self.send(Ui::Info {
                    message: format!("The drive couldn't be formatted: {e}"),
                })
                .await;
            }
        }
        self.show_saves().await;
    }

    async fn card_inserted(&mut self, card: CardMedium) {
        if self.cards.iter().any(|c| c.key == card.key) {
            return;
        }
        let location = Self::card_location(&card);
        self.cards.push(card);
        self.send(Ui::Card {
            card: self.card_status(),
        })
        .await;
        self.refresh_picker().await;

        // Saves that were waiting for this card (except the running game's open slots).
        let tag = location.tag();
        let open: Vec<(String, u8)> = self
            .game
            .iter()
            .flat_map(|g| g.slots.iter().map(|s| (s.staging.cart_id.clone(), s.n)))
            .collect();
        for mut s in zircon_saves::unsynced(&self.staging_base()) {
            if !open.contains(&(s.cart_id.clone(), s.slot))
                && s.state.target.as_deref() == Some(tag.as_str())
            {
                match s.sync_to(&location) {
                    Ok(()) => {
                        self.send(Ui::Saved {
                            to: location.describe(),
                        })
                        .await
                    }
                    Err(e) => {
                        self.send(Ui::SavesWaiting {
                            message: format!(
                                "Couldn't write saves to {}: {}",
                                location.describe(),
                                plain_error(&e)
                            ),
                        })
                        .await
                    }
                }
            }
        }

        // A slot is waiting for a card: its own card back, else any card will do.
        if let Some(g) = self.game.as_mut()
            && g.card_out()
        {
            let i = g
                .slots
                .iter()
                .position(|s| s.pulled && s.staging.state.target.as_deref() == Some(&tag))
                .or_else(|| g.slots.iter().position(|s| s.pulled))
                .expect("a pulled slot");
            let meta = meta_for(g);
            let s = &mut g.slots[i];
            s.location = Some(location.clone());
            s.card_name = location_name(&location);
            s.pulled = false;
            let _ = s.staging.set_meta(&meta);
            let result = s.staging.sync_to(&location);
            let waiting = g.waiting();
            match result {
                Ok(()) => {
                    self.send(Ui::Saved {
                        to: location.describe(),
                    })
                    .await;
                    if !waiting {
                        self.send(Ui::CanResume).await;
                    } else if let Some(u) = self.game.as_ref().and_then(|g| g.removed_ui()) {
                        self.send(u).await;
                    }
                }
                Err(e) => {
                    self.send(Ui::SavesWaiting {
                        message: format!(
                            "Couldn't write to {}: {}",
                            location.describe(),
                            plain_error(&e)
                        ),
                    })
                    .await
                }
            }
        }

        // A game that waited for it at start-up.
        self.remember_card(true).await;
        self.start_after_card().await;
    }

    async fn card_removed(&mut self, card: CardMedium) {
        self.send(Ui::Card {
            card: self.card_status(),
        })
        .await;
        self.refresh_picker().await;
        let tag = Self::card_location(&card).tag();
        let Some(g) = self.game.as_mut() else { return };
        let Some(s) = g
            .slots
            .iter_mut()
            .find(|s| s.location.as_ref().map(|l| l.tag()) == Some(tag.clone()))
        else {
            return;
        };
        s.location = None;
        s.pulled = true;
        let _ = s.staging.mark_dirty(Some(tag));
        let _ = g.session.send(Command::Pause).await;
        if let Some(u) = g.removed_ui() {
            self.send(u).await;
        }
    }

    async fn cartridge_inserted(&mut self, m: Medium) {
        if self.game.is_some() {
            return;
        }
        if self.installing.is_some() {
            // In another drive: it waits there (the next disc of a set is found when its turn
            // comes, any other is on the home screen later).
            self.handled.insert(m.key.clone());
            return;
        }
        if self.handled.insert(m.key.clone()) {
            // A disc that was in before the console started waits on the home screen when
            // Settings says so, and while a display mode is on trial: the game would start
            // under the question.
            if (self.scanning && self.startup_disc == "show") || self.display_deadline.is_some() {
                return;
            }
            if self.scanning {
                // Not before everything that is in has been seen: a memory card read a moment
                // after the disc would be passed over, and the game would save to the console.
                self.after_scan = Some(m);
                return;
            }
            self.start_with_card(m).await;
        }
    }

    async fn cartridge_removed(&mut self, key: &str) {
        if self.after_card.as_ref().is_some_and(|m| m.key == key) {
            self.after_card = None;
        }
        // It was being installed: the copy stops with the disc and leaves nothing behind.
        if self
            .installing
            .as_ref()
            .is_some_and(|i| i.medium.key == key)
        {
            if let Some(i) = self.installing.take() {
                i.cancel.store(true, Ordering::Relaxed);
            }
            self.send(self.insert_screen()).await;
            return;
        }
        match self.game.as_mut() {
            Some(g) if g.medium_key == key && !g.started => {
                self.start_failed("the disc was removed").await;
                self.send(self.insert_screen()).await
            }
            // The game's own medium taken out stops the game, like taking a disc out of a
            // console: its saves are written (those that live on the cartridge wait on the console
            // until it's back) and the player is back at the insert screen.
            Some(g) if g.medium_key == key => {
                g.disc_out = true;
                self.end_game(true).await;
            }
            Some(_) => {}
            None => self.send(self.insert_screen()).await,
        }
    }

    // ---- starting a game ----

    /// Starts the disc, after the memory card when that is still on its way (see
    /// [`STARTUP_CARD_WAIT`]).
    async fn start_with_card(&mut self, m: Medium) {
        let waits = self.cards.is_empty()
            && matches!(m.kind, MediumKind::Game(_))
            && self
                .card_due
                .is_some_and(|t| tokio::time::Instant::now() < t);
        if !waits {
            return self.start(m).await;
        }
        self.send(Ui::Log {
            message: "Waiting for the memory card before the game starts".into(),
        })
        .await;
        self.after_card = Some(m);
        self.send(Ui::Reading).await;
    }

    /// The disc that waited for the card starts, if it is still in and nothing else is going on.
    async fn start_after_card(&mut self) {
        if let Some(m) = self.after_card.take()
            && self.game.is_none()
            && self.installing.is_none()
            && self.flow.is_none()
            && self.handled.contains(&m.key)
        {
            self.start(m).await;
        }
    }

    /// No card came in time: the game starts without, and the next start doesn't wait.
    async fn no_card_came(&mut self) {
        self.card_due = None;
        self.remember_card(false).await;
        self.start_after_card().await;
    }

    async fn remember_card(&mut self, is_in: bool) {
        if self.card_in != Some(is_in) {
            self.card_in = Some(is_in);
            self.save_settings().await;
        }
    }

    async fn start(&mut self, m: Medium) {
        self.after_card = None;
        // The game counts as playing once its core sends `ready` (see `on_core`).
        match self.try_start(&m).await {
            Ok(Some(game)) => self.game = Some(game),
            // Being installed: `install_tick` starts it again.
            Ok(None) => {}
            Err(message) => self.send(Ui::Problem { message }).await,
        }
    }

    /// The core sent its first `ready`: the game is on.
    async fn started(&mut self) {
        let Some(g) = self.game.as_mut().filter(|g| !g.started) else {
            return;
        };
        g.started = true;
        let saves_to = g
            .slot1()
            .location
            .as_ref()
            .map(|l| l.name())
            .unwrap_or_default();
        let title = g.title().to_string();
        let video = g.title.video;
        // A game playing proves a new system too: with a disc in at boot the game starts at once
        // and the insert screen (above) only shows once it quits, after the boot check's timeout.
        self.system_proved();
        self.send(Ui::Playing {
            title,
            saves_to,
            video,
        })
        .await;
    }

    /// The core ended or timed out before `ready`: stop it and say the game couldn't start.
    async fn start_failed(&mut self, why: &str) {
        let Some(mut g) = self.game.take() else {
            return;
        };
        let _ = std::fs::remove_file(&g.link);
        let reason = g.reason();
        let noun = g.noun();
        let detail = reason.clone().unwrap_or_else(|| why.to_string());
        self.send(Ui::Log {
            message: format!("The {noun} couldn't start: {detail}"),
        })
        .await;
        g.session.quit(|_| {}).await;
        // The core's reason is the message when it gave one ("This disc is encrypted ...").
        self.send(Ui::Problem {
            message: reason.unwrap_or_else(|| format!("The {noun} couldn't start")),
        })
        .await;
    }

    /// Validates the disc and starts it. `Err` is the message to show; `Ok(None)` means the
    /// game is being installed (`install_tick` starts it when the copy is done).
    async fn try_start(&mut self, m: &Medium) -> Result<Option<Game>, String> {
        match &m.kind {
            MediumKind::Game(Ok(manifest)) => self.try_start_game(m, manifest).await,
            MediumKind::Game(Err(p)) => Err(p.message()),
            MediumKind::Video(h) => {
                let title = Title {
                    id: h.id.clone(),
                    title: h.title.clone(),
                    video: true,
                };
                self.try_start_video(m, title).await.map(Some)
            }
            MediumKind::Card(_) | MediumKind::Updates | MediumKind::Other => {
                unreachable!("only game and video discs start")
            }
        }
    }

    /// A NovaDisc: choose a launch entry, install the game if this disc isn't installed
    /// yet, then start it from storage.
    async fn try_start_game(
        &mut self,
        m: &Medium,
        manifest: &GameManifest,
    ) -> Result<Option<Game>, String> {
        let DiscArt {
            art,
            label,
            backdrop,
        } = disc_art(&m.root);
        // In the order the screen shows them (title, ground, label).
        let pictures: Vec<PathBuf> = [&art, &backdrop, &label]
            .into_iter()
            .flatten()
            .map(PathBuf::from)
            .collect();
        self.send(Ui::Loading {
            title: manifest.title.clone(),
            art,
            label,
            backdrop,
        })
        .await;

        let plan = zircon_launch::choose(manifest).map_err(|e| e.to_string())?;

        if self.cfg.in_place {
            let game_dir = m.root.join("game");
            return self.start_installed(m, manifest, plan, &game_dir).await;
        }

        // Installed from this very disc already? Then it starts at once; otherwise it is
        // (re)installed first, with progress, and `install_tick` comes back here.
        let (root, mf, platform) = (m.root.clone(), manifest.clone(), plan.platform);
        let fingerprint = tokio::task::spawn_blocking(move || {
            if mf.part.is_empty() {
                zircon_install::fingerprint(&root)
            } else {
                zircon_install::parts_fingerprint(&root, &mf, platform)
            }
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("This disc can't be read: {}", plain_error(&e)))?;
        let installs = self.installs();
        self.check_wanted(m, manifest, &plan, &fingerprint)?;
        if !installs.is_current(&manifest.id.save_folder(), &fingerprint) {
            // The disc's pictures are read before the copy starts: an optical drive asked for
            // two files at once reads both slowly, and the screen waits for its pictures. Read
            // here, they come to the screen from memory.
            let _ = tokio::task::spawn_blocking(move || read_ahead(&pictures)).await;
            self.begin_install(m, manifest, &plan, fingerprint);
            self.send(Ui::Installing {
                title: manifest.title.clone(),
                done: 0,
                total: 0,
            })
            .await;
            return Ok(None);
        }
        let game_dir = installs.game_dir(&manifest.id.save_folder());
        self.start_installed(m, manifest, plan, &game_dir).await
    }

    /// Starts the game whose files are ready in `game_dir`.
    async fn start_installed(
        &mut self,
        m: &Medium,
        manifest: &GameManifest,
        plan: zircon_launch::Plan,
        game_dir: &Path,
    ) -> Result<Option<Game>, String> {
        if let Err(e) = zircon_install::make_executable(game_dir, &plan.program.exec)
            && !plan.program.windows
        {
            return Err(format!("This game's program can't be started: {e}"));
        }

        // Where its saves go: the first inserted card, else internal memory. With that turned off
        // the disc waits on the home screen, and starts when a card goes in.
        if self.cards.is_empty() && !self.saves_inside() {
            self.after_card = Some(m.clone());
            self.send(self.insert_screen()).await;
            self.send(Ui::Info {
                message: "Insert a memory card to play".into(),
            })
            .await;
            return Ok(None);
        }
        let location = if let Some(card) = self.cards.first() {
            Self::card_location(card)
        } else {
            self.internal()
                .map_err(|e| format!("Internal memory can't be used: {e}"))?
        };
        let id = manifest.id.save_folder();
        let mut staging = Staging::open(&self.staging_base(), &id, 1)
            .map_err(|e| format!("Saves can't be prepared: {e}"))?;
        let game_saves = location.game_dir(&id);
        match staging
            .prepare(Some(&game_saves))
            .map_err(|e| format!("Saves can't be prepared: {e}"))?
        {
            Prepared::KeptUnsynced => {
                self.send(Ui::Info {
                    message: "Using saves that weren't written to a memory card yet".into(),
                })
                .await;
            }
            Prepared::Loaded | Prepared::Fresh => {}
        }

        let launch = Launch {
            program: plan.program,
            location,
            staging,
        };
        let title = Title {
            id,
            title: manifest.title.clone(),
            video: false,
        };
        self.launch(m, title, game_dir, launch).await.map(Some)
    }

    /// A disc an external player plays, recognised by its files (see [`players`]); its resume
    /// state stays on internal memory.
    async fn try_start_video(&mut self, m: &Medium, title: Title) -> Result<Game, String> {
        self.wanted = None;
        let player = self
            .probed
            .get(&m.key)
            .ok_or("This console can't play this disc")?
            .clone();
        self.send(Ui::Log {
            message: format!("Player: {}", player.display()),
        })
        .await;
        let location = self
            .internal()
            .map_err(|e| format!("Internal memory can't be used: {e}"))?;
        let mut staging = Staging::open(&self.staging_base(), &title.id, 1)
            .map_err(|e| format!("Saves can't be prepared: {e}"))?;
        let saves = location.game_dir(&title.id);
        staging
            .prepare(Some(&saves))
            .map_err(|e| format!("Saves can't be prepared: {e}"))?;
        let launch = Launch {
            // An absolute path: it isn't in the game folder, and it speaks the protocol.
            program: Program {
                exec: player.display().to_string(),
                windows: false,
                protocol: true,
                args: Vec::new(),
                registry: None,
            },
            location,
            staging,
        };
        self.launch(m, title, &m.root, launch).await
    }

    /// Starts `l.program` on `content` (the installed game folder, or a video disc's root).
    async fn launch(
        &mut self,
        m: &Medium,
        title: Title,
        content: &Path,
        l: Launch,
    ) -> Result<Game, String> {
        let Launch {
            program,
            location,
            staging,
        } = l;
        let id = title.id.clone();
        // The disc's icon goes with every save written from it.
        let disc_icon = Some(m.root.join(ART_ICON)).filter(|p| plain_file(p));
        let _ = staging.set_icon(disc_icon.as_deref());
        // A stable game dir for the game, so a reinserted disc can be relinked.
        std::fs::create_dir_all(&self.cfg.run_dir).map_err(|e| e.to_string())?;
        let link = self.cfg.run_dir.join(format!("cart-{id}"));
        let _ = std::fs::remove_file(&link);
        // A Windows game writes next to its .exe: its game dir is an overlay whose changes go to
        // the save (see "The Windows layer" in `docs/zircon.md`).
        let overlay = if program.windows {
            let mnt = self.cfg.run_dir.join(format!("over-{id}"));
            Some((self.mount_overlay(content, &staging.dir, &mnt)?, mnt))
        } else {
            None
        };
        let game_dir = overlay.as_ref().map_or(content, |(_, mnt)| mnt.as_path());
        std::os::unix::fs::symlink(game_dir, &link)
            .map_err(|e| format!("Can't prepare the game: {e}"))?;

        let mut config = self.cfg.game_config.clone();
        config.locale.language = language::iso(&self.language).into();
        let opts = LaunchOptions {
            game_dir: link.clone(),
            save_dir: staging.dir.clone(),
            save_root: Some(zircon_saves::staging_root(&self.staging_base(), &id)),
            cache_dir: Some(self.cfg.cache_dir.join(&id)),
            config,
            run_dir: self.cfg.run_dir.clone(),
            env: Vec::new(),
            wait_for_window: self.cfg.wait_for_window,
            game_id: Some(id.clone()),
            passthrough: false,
        };
        let session = GameSession::launch(&program, opts).await.map_err(|e| {
            let _ = std::fs::remove_file(&link);
            format!("The game couldn't start: {e}")
        })?;
        let ready_by = tokio::time::Instant::now() + session.ready_timeout();
        Ok(Game {
            medium_key: m.key.clone(),
            disc_icon,
            title,
            session,
            slots: vec![Slot {
                n: 1,
                staging,
                card_name: location_name(&location),
                location: Some(location),
                pulled: false,
            }],
            disc_out: false,
            link,
            fatal_message: None,
            last_error: None,
            picker: None,
            started: false,
            ready_by,
            session_id: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            save_pending: None,
            last_card_write: None,
            _overlay: overlay.map(|(o, _)| o),
        })
    }

    // ---- while playing ----

    /// The game reported `saved`: the card is written soon (see `Game::save_due`), not now.
    fn note_saved(&mut self) {
        if let Some(g) = self.game.as_mut() {
            let now = tokio::time::Instant::now();
            g.save_pending = Some(match g.save_pending {
                Some((first, _)) => (first, now),
                None => (now, now),
            });
        }
    }

    /// Writes the card now if a `saved` is waiting for it.
    async fn flush_saves(&mut self) {
        if self.game.as_ref().is_some_and(|g| g.save_pending.is_some()) {
            self.sync_game().await;
        }
    }

    /// Writes every slot's staging to its save location (if it has one) and reports the result.
    async fn sync_game(&mut self) {
        let Some(g) = self.game.as_mut() else { return };
        g.save_pending = None;
        g.last_card_write = Some(tokio::time::Instant::now());
        for s in &mut g.slots {
            s.staging.session = Some(g.session_id);
        }
        let meta = meta_for(g);
        let mut saved = Vec::new();
        let mut msgs = Vec::new();
        for s in g.slots.iter_mut() {
            let _ = s.staging.set_meta(&meta);
            let Some(loc) = s.location.clone() else {
                let _ = s.staging.mark_dirty(None);
                continue;
            };
            match s.staging.sync_to(&loc) {
                Ok(()) => saved.push(loc.describe()),
                Err(e) => msgs.push(Ui::SavesWaiting {
                    message: format!(
                        "Couldn't write to {}: {}. Saves are kept on the console.",
                        loc.describe(),
                        plain_error(&e)
                    ),
                }),
            }
        }
        if !saved.is_empty() {
            self.send(Ui::Saved {
                to: saved.join(" and "),
            })
            .await;
        }
        for m in msgs {
            self.send(m).await;
        }
    }

    async fn on_core(&mut self, msg: Option<SessionMsg>) {
        let started = self.game.as_ref().is_some_and(|g| g.started);
        match msg {
            Some(SessionMsg::Event(Event::Ready { .. })) => self.started().await,
            Some(SessionMsg::ProcessExited(_)) | Some(SessionMsg::SocketClosed) | None
                if !started =>
            {
                self.start_failed("it exited").await
            }
            Some(SessionMsg::Event(Event::Saved { .. })) => self.note_saved(),
            Some(SessionMsg::Event(Event::Paused)) => {
                self.paused = true;
                self.send(Ui::Paused).await
            }
            Some(SessionMsg::Event(Event::ChooseCard { purpose, slot })) => {
                self.open_picker(slot.max(1), purpose).await
            }
            Some(SessionMsg::Event(Event::PickCard { slot, id })) => {
                self.picked(slot.max(1), id).await
            }
            Some(SessionMsg::Event(Event::Resumed)) => {
                self.paused = false;
                self.send(Ui::Resumed).await;
            }
            Some(SessionMsg::Event(Event::Error { message, fatal })) => {
                if let Some(g) = self.game.as_mut() {
                    if fatal {
                        g.fatal_message = Some(message.clone());
                    }
                    g.last_error = Some(message.clone());
                }
                self.send(Ui::Log {
                    message: format!("The game reported: {message}"),
                })
                .await;
            }
            Some(SessionMsg::Event(_)) | Some(SessionMsg::SocketClosed) => {}
            Some(SessionMsg::Output(line)) => self.send(Ui::CoreOutput { line }).await,
            Some(SessionMsg::ProcessExited(status)) => {
                // The player quit from the game's own menu: the same as Quit in ours.
                if self
                    .game
                    .as_ref()
                    .is_some_and(|g| g.session.ended_normally())
                {
                    self.quit().await
                } else {
                    self.crashed(format!("{status}")).await
                }
            }
            None => self.crashed("gone".into()).await,
        }
    }

    /// The core ended without being asked to: keep what it saved and go back to the insert screen,
    /// with the game on it when it is still in.
    async fn crashed(&mut self, status: String) {
        self.sync_game().await;
        let Some(mut g) = self.game.take() else {
            return;
        };
        let _ = std::fs::remove_file(&g.link);
        let noun = g.noun();
        let message = match g.reason() {
            Some(reason) => reason,
            None => format!("The {noun} stopped unexpectedly"),
        };
        self.send(Ui::Log {
            message: format!("{message} ({status})"),
        })
        .await;
        drop(g);
        self.drain_waiting().await;
        // Still in the drive: its screen again, so the player can start it once more. (Not when
        // what waited has started another one meanwhile.)
        if self.shown_disc().is_some() {
            let screen = self.insert_screen();
            self.send(screen).await;
            self.send(Ui::Info { message }).await;
        } else if self.game.is_none() && self.installing.is_none() {
            self.send(Ui::Problem { message }).await;
        }
    }

    async fn on_input(&mut self, i: Input) {
        // Whatever the player does next (the dock, the menu), the card
        // is up to date first.
        self.flush_saves().await;
        match i {
            Input::OpenSaveManager => return self.show_saves().await,
            Input::OpenSettings => return self.show_settings().await,
            Input::OpenDisplay => return self.show_display().await,
            Input::ApplyDisplay { mode, vrr } => return self.apply_display(mode, vrr).await,
            Input::DisplayAnswer(keep) => return self.display_answer(keep).await,
            Input::OpenSound => return self.show_sound().await,
            Input::SetVolume(v) => return self.set_volume(v).await,
            Input::SetChannels(id) => return self.set_channels(&id).await,
            Input::TestSpeakers(on) => return self.test_speakers(on).await,
            Input::SetLanguage(id) => return self.set_language(&id).await,
            Input::SetTimezone(id) => return self.set_timezone(&id).await,
            Input::SetDisplayMode { output, mode } => {
                if firstboot::set_mode(&output, &mode).await {
                    self.send(Ui::Log {
                        message: format!("Display {output} set to {mode}"),
                    })
                    .await;
                }
                return self.show_first_boot_if_active().await;
            }
            Input::FirstBootDone => return self.first_boot_done().await,
            Input::SetUpdates(p) => return self.set_updates(&p).await,
            Input::UpdateAnswer(yes) => return self.update_answer(yes).await,
            Input::PinEntered(digits) => return self.pin_entered(&digits).await,
            Input::PinCancel => return self.pin_cancel().await,
            Input::PinSet => return self.pin_start(updates::pin::Task::new_pin()).await,
            Input::PinChange => return self.pin_start(updates::pin::Task::current(true)).await,
            Input::PinOff => return self.pin_start(updates::pin::Task::current(false)).await,
            Input::CheckUpdates => return self.check_network(true).await,
            Input::ForgetUpdateSource => return self.forget_update_source().await,
            Input::DebugOff => return self.debug_off().await,
            Input::SetAppearance(v) => {
                return self.set_look(v, |c| &mut c.appearance, &APPEARANCES).await;
            }
            Input::SetAccent(v) => return self.set_look(v, |c| &mut c.accent, &ACCENTS).await,
            Input::SetInternalSaves(v) => {
                self.set_look(v, |c| &mut c.internal_saves, &INTERNAL_SAVES)
                    .await;
                return self.refresh_picker().await;
            }
            Input::RenameCard { place, name } => return self.rename_card(&place, &name).await,
            Input::SetStartupDisc(v) => {
                return self
                    .set_look(v, |c| &mut c.startup_disc, &STARTUP_DISCS)
                    .await;
            }
            Input::PlayDisc => return self.play_disc().await,
            Input::NotNow => return self.not_now().await,
            Input::EjectDisc => return self.eject_disc().await,
            Input::DeleteInstall(id) => return self.delete_install(&id).await,
            Input::UiReady => {
                // Also arrives while a game is starting (a disc that plays at startup).
                self.system_proved();
                return;
            }
            Input::PowerDown { kind, done } => {
                self.power_down(kind).await;
                done.finish();
                return;
            }
            Input::Woke => {
                // No pause menu: the game goes on by itself, unless something else (a pulled
                // card, the dock's full screens) had it paused before the sleep.
                if std::mem::take(&mut self.sleep_paused)
                    && let Some(g) = self.game.as_mut()
                    && !g.card_out()
                {
                    let _ = g.session.send(Command::Resume).await;
                }
                return;
            }
            Input::CopySave { cart_id, from, to } => {
                return self.save_op(SaveOp::Copy, &cart_id, &from, Some(&to)).await;
            }
            Input::MoveSave { cart_id, from, to } => {
                return self.save_op(SaveOp::Move, &cart_id, &from, Some(&to)).await;
            }
            Input::DeleteSave { cart_id, place } => {
                return self.save_op(SaveOp::Delete, &cart_id, &place, None).await;
            }
            Input::RestoreSave {
                cart_id,
                place,
                entry,
            } => {
                return self
                    .save_op(SaveOp::Restore, &cart_id, &place, Some(&entry))
                    .await;
            }
            Input::FormatDrive { key } => return self.format_drive(&key).await,
            _ => {}
        }
        let Some(g) = self.game.as_mut() else { return };
        match i {
            Input::OpenMenu => {
                let _ = g.session.send(Command::Pause).await;
            }
            Input::Resume => {
                if g.card_out() {
                    self.send(Ui::Info {
                        message: if self.internal_saves == "on" {
                            "Insert a memory card, or choose Save to internal memory"
                        } else {
                            "Insert a memory card"
                        }
                        .into(),
                    })
                    .await;
                } else {
                    let _ = g.session.send(Command::Resume).await;
                }
            }
            Input::Reset => {
                if !g.waiting() {
                    let _ = g.session.send(Command::Reset).await;
                }
            }
            Input::SaveToInternal if self.internal_saves != "on" => {}
            Input::SaveToInternal => {
                if let Some(i) = g.slots.iter().position(|s| s.pulled) {
                    let in_use = g
                        .used_by_others(g.slots[i].n)
                        .contains(&"internal".to_string());
                    match self.internal() {
                        Ok(_) if in_use => {
                            self.send(Ui::Info {
                                message: "Internal memory is in use by another card slot; insert a memory card".into(),
                            })
                            .await
                        }
                        Ok(internal) => {
                            let g = self.game.as_mut().expect("game");
                            g.slots[i].card_name = location_name(&internal);
                            g.slots[i].location = Some(internal);
                            g.slots[i].pulled = false;
                            let waiting = g.waiting();
                            self.sync_game().await;
                            if !waiting {
                                self.send(Ui::CanResume).await;
                            } else if let Some(u) =
                                self.game.as_ref().and_then(|g| g.removed_ui())
                            {
                                self.send(u).await;
                            }
                        }
                        Err(e) => {
                            self.send(Ui::SavesWaiting {
                                message: format!("Internal memory can't be used: {e}"),
                            })
                            .await
                        }
                    }
                }
            }
            Input::Quit => self.quit().await,
            Input::OpenSaveManager
            | Input::OpenSettings
            | Input::OpenDisplay
            | Input::ApplyDisplay { .. }
            | Input::DisplayAnswer(_)
            | Input::OpenSound
            | Input::SetVolume(_)
            | Input::SetChannels(_)
            | Input::TestSpeakers(_)
            | Input::SetUpdates(_)
            | Input::UpdateAnswer(_)
            | Input::PinEntered(_)
            | Input::PinCancel
            | Input::PinSet
            | Input::PinChange
            | Input::PinOff
            | Input::CheckUpdates
            | Input::ForgetUpdateSource
            | Input::DebugOff
            | Input::SetAppearance(_)
            | Input::SetAccent(_)
            | Input::SetStartupDisc(_)
            | Input::SetInternalSaves(_)
            | Input::RenameCard { .. }
            | Input::PlayDisc
            | Input::NotNow
            | Input::EjectDisc
            | Input::SetLanguage(_)
            | Input::SetTimezone(_)
            | Input::SetDisplayMode { .. }
            | Input::FirstBootDone
            | Input::InstallerRescan
            | Input::InstallTo(_)
            | Input::InstallerRestart
            | Input::DeleteInstall(_)
            | Input::UiReady
            | Input::PowerDown { .. }
            | Input::Woke
            | Input::CopySave { .. }
            | Input::MoveSave { .. }
            | Input::DeleteSave { .. }
            | Input::RestoreSave { .. }
            | Input::FormatDrive { .. } => unreachable!("handled above"),
        }
    }

    async fn quit(&mut self) {
        self.end_game(false).await
    }

    /// Before a sleep or shutdown: a game is paused (sleep) or stopped (shutdown), its saves
    /// written to their places, and everything flushed to the drives.
    async fn power_down(&mut self, kind: power::PowerKind) {
        match kind {
            power::PowerKind::Shutdown => {
                // Like taking the game out: no "Safe to remove", the insert screen follows.
                self.end_game(true).await;
            }
            power::PowerKind::Sleep => {
                self.sleep_paused = self.game.is_some() && !self.paused;
                if let Some(g) = self.game.as_mut() {
                    let _ = g.session.send(Command::Pause).await;
                    let _ = g.session.send(Command::FlushSaves).await;
                    // The core answers `saved`; a plain game (no SDK) or a slow core is
                    // written from staging as it is.
                    let deadline = tokio::time::Instant::now() + SLEEP_FLUSH;
                    while let Some(g) = self.game.as_mut() {
                        match g.session.next_until(deadline).await {
                            Ok(Some(SessionMsg::Event(Event::Saved { .. }))) | Err(_) => break,
                            Ok(m) => self.on_core(m).await,
                        }
                    }
                    self.sync_game().await;
                }
            }
        }
        // Cards and cartridges are often pulled right after the console comes back on, or
        // turns off: make sure what was written is on them.
        unsafe { libc::sync() };
    }

    /// Ends the game (the core quits and its saves are written) and goes back to the insert
    /// screen. `removed`: its medium is already out, so there's no "Safe to remove".
    async fn end_game(&mut self, removed: bool) {
        let Some(mut g) = self.game.take() else {
            return;
        };
        self.paused = false;
        self.sleep_paused = false;
        let mut seen = Vec::new();
        let outcome = g.session.quit(|m| seen.push(m.clone())).await;
        for m in seen {
            if let SessionMsg::Output(line) = m {
                self.send(Ui::CoreOutput { line }).await;
            }
        }
        if !outcome.clean {
            self.send(Ui::Info {
                message: if outcome.signal.is_some() {
                    "The game didn't close by itself, so it was stopped".into()
                } else {
                    "The game closed with an error".into()
                },
            })
            .await;
        }
        let _ = std::fs::remove_file(&g.link);
        let waiting_for_card = g.card_out();
        self.game = Some(g);
        // Always write what's in staging at the end; the final flush may not report `saved`
        // if the core was killed.
        self.sync_game().await;
        let g = self.game.take().expect("game");
        if waiting_for_card {
            self.send(Ui::SavesWaiting {
                message: "Saves are kept on the console until the memory card is back".into(),
            })
            .await;
        }
        drop(g);
        if !removed {
            self.send(Ui::SafeToRemove).await;
        }
        self.send(self.insert_screen()).await;
        self.drain_waiting().await;
    }
}

impl Console {
    /// Whether games may save to internal memory (Settings > System > Internal storage).
    fn saves_inside(&self) -> bool {
        self.internal_saves == "on"
    }

    /// Where a game could save right now: the inserted cards in insertion order, then internal
    /// memory unless it is turned off.
    fn save_places(&self) -> Vec<SaveLocation> {
        let mut places = self.all_places();
        places.retain(|l| l.kind != LocationKind::Internal || self.saves_inside());
        places
    }

    /// Every place with saves, for the save manager: internal memory is always one, so what is
    /// there can be moved to a card.
    fn all_places(&self) -> Vec<SaveLocation> {
        let mut places: Vec<SaveLocation> = self.cards.iter().map(Self::card_location).collect();
        if let Ok(internal) = self.internal() {
            places.push(internal);
        }
        places
    }

    /// The places as the game gets them.
    fn card_list(places: &[SaveLocation], cart_id: &str) -> Vec<CardInfo> {
        places
            .iter()
            .map(|l| CardInfo {
                id: l.tag(),
                name: location_name(l),
                internal: l.kind == LocationKind::Internal,
                has_save: l.game_dir(cart_id).join("save").is_dir(),
                free_bytes: free_bytes(&l.root),
            })
            .collect()
    }

    /// Places a slot can be offered: those no other slot is using.
    fn places_for(&self, slot: u8) -> Vec<SaveLocation> {
        let used = self
            .game
            .as_ref()
            .map(|g| g.used_by_others(slot))
            .unwrap_or_default();
        self.save_places()
            .into_iter()
            .filter(|l| !used.contains(&l.tag()))
            .collect()
    }

    /// The game asked for a card. Slot 1 with one card (or none) is answered at once; other slots
    /// are asked for whenever there is something to offer.
    async fn open_picker(&mut self, slot: u8, purpose: CardPurpose) {
        if self.game.is_none() {
            return;
        }
        // A newer question replaces an unanswered one.
        if let Some(old) = self.game.as_mut().and_then(|g| g.picker.take())
            && old.slot != slot
        {
            self.answer(old.slot, None, None).await;
        }
        let places = self.places_for(slot);
        if (slot == 1 && self.cards.len() <= 1) || places.is_empty() {
            let only = places.into_iter().next();
            return self.resolve_card(slot, purpose, only).await;
        }
        self.offer_cards(slot, purpose, places).await;
    }

    /// Sends the game the places to ask about.
    async fn offer_cards(&mut self, slot: u8, purpose: CardPurpose, places: Vec<SaveLocation>) {
        let Some(g) = self.game.as_mut() else { return };
        let cards = Self::card_list(&places, g.cart_id());
        g.picker = Some(Picker {
            slot,
            purpose,
            places,
        });
        let _ = g.session.send(Command::Cards { slot, cards }).await;
        self.send(Ui::GameAsks).await;
    }

    /// Cards came or went, or were renamed, while the game asks: send it the current places.
    async fn refresh_picker(&mut self) {
        let Some((slot, purpose)) = self
            .game
            .as_ref()
            .and_then(|g| g.picker.as_ref())
            .map(|p| (p.slot, p.purpose))
        else {
            return;
        };
        let places = self.places_for(slot);
        self.offer_cards(slot, purpose, places).await;
    }

    /// The game's answer. An answer to an older question is ignored; a place that is gone gets
    /// the current list again.
    async fn picked(&mut self, slot: u8, id: Option<String>) {
        let Some(p) = self
            .game
            .as_ref()
            .and_then(|g| g.picker.as_ref())
            .filter(|p| p.slot == slot)
        else {
            return;
        };
        let purpose = p.purpose;
        let place = match id {
            None => None,
            Some(id) => match p.places.iter().find(|l| l.tag() == id) {
                Some(l) => Some(l.clone()),
                None => return self.refresh_picker().await,
            },
        };
        self.resolve_card(slot, purpose, place).await;
    }

    /// Ends the game's `choose_card`.
    async fn answer(&mut self, slot: u8, card: Option<String>, save_dir: Option<String>) {
        if let Some(g) = self.game.as_mut() {
            if !g.started {
                g.ready_by = tokio::time::Instant::now() + g.session.ready_timeout();
            }
            let _ = g
                .session
                .send(Command::CardChosen {
                    card,
                    slot,
                    save_dir,
                })
                .await;
        }
    }

    /// Makes `place` the slot's save location (loading its save for `Load`, and always for a
    /// slot's first card) and answers the game. `None`: the player cancelled; for slot 2 and up
    /// the slot then has no card.
    async fn resolve_card(&mut self, slot: u8, purpose: CardPurpose, place: Option<SaveLocation>) {
        let places = self.all_places();
        let base = self.staging_base();
        let Some(g) = self.game.as_mut() else { return };
        g.picker = None;
        let idx = g.slots.iter().position(|s| s.n == slot);
        let Some(place) = place else {
            if slot >= 2
                && let Some(i) = idx
            {
                // The slot gives up its card: write what it has first.
                let meta = meta_for(g);
                let mut s = g.slots.remove(i);
                s.staging.session = Some(g.session_id);
                if let Some(loc) = s.location.clone() {
                    let _ = s.staging.set_meta(&meta);
                    let _ = s.staging.sync_to(&loc);
                }
            }
            return self.answer(slot, None, None).await;
        };
        if idx.is_some_and(|i| g.slots[i].pulled) {
            return self.answer(slot, None, None).await;
        }
        let new = idx.is_none();
        let i = match idx {
            Some(i) => i,
            None => match Staging::open(&base, g.cart_id(), slot) {
                Ok(staging) => {
                    let _ = staging.set_icon(g.disc_icon.as_deref());
                    g.slots.push(Slot {
                        n: slot,
                        staging,
                        location: None,
                        pulled: false,
                        card_name: String::new(),
                    });
                    g.slots.len() - 1
                }
                Err(e) => {
                    self.answer(slot, None, None).await;
                    return self
                        .send(Ui::Info {
                            message: format!("Saves can't be prepared: {e}"),
                        })
                        .await;
                }
            },
        };
        let s = &mut g.slots[i];
        let target = s.staging.state.target.clone();
        if s.staging.state.dirty
            && (purpose == CardPurpose::Load || new || target != Some(place.tag()))
        {
            // Saves that only exist on the console go to their card before anything replaces
            // them or they follow the slot elsewhere.
            let loc = s
                .location
                .clone()
                .or_else(|| places.iter().find(|l| Some(l.tag()) == target).cloned());
            let synced = loc.is_some_and(|l| s.staging.sync_to(&l).is_ok());
            if !synced {
                if new {
                    g.slots.remove(i);
                }
                self.answer(slot, None, None).await;
                return self
                    .send(Ui::SavesWaiting {
                        message:
                            "Saves on the console aren't on a memory card yet; insert their card first"
                                .into(),
                    })
                    .await;
            }
        }
        if (purpose == CardPurpose::Load || new)
            && let Err(e) = s.staging.load_from(&place)
        {
            if new {
                g.slots.remove(i);
            }
            self.answer(slot, None, None).await;
            return self
                .send(Ui::Info {
                    message: format!("Couldn't read {}: {e}", place.describe()),
                })
                .await;
        }
        let name = location_name(&place);
        let describe = place.describe();
        let save_dir = (slot >= 2).then(|| s.staging.dir.display().to_string());
        s.card_name = name.clone();
        s.location = Some(place);
        self.answer(slot, Some(name), save_dir).await;
        let message = match slot {
            1 => format!("Saves go to {describe}"),
            n => format!("Slot {n} saves go to {describe}"),
        };
        self.send(Ui::Info { message }).await;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SaveOp {
    Copy,
    Move,
    Delete,
    /// `to` names the history entry.
    Restore,
}

impl Console {
    async fn show_saves(&mut self) {
        let running = self.game.as_ref().map(|g| g.cart_id().to_string());
        let places = self
            .all_places()
            .iter()
            .map(|l| PlaceSaves {
                tag: l.tag(),
                name: location_name(l),
                internal: l.kind == LocationKind::Internal,
                free_bytes: free_bytes(&l.root),
                saves: zircon_saves::list_saves(l)
                    .into_iter()
                    .map(|e| SaveInfo {
                        in_use: running.as_deref() == Some(e.cart_id.as_str()),
                        title: e
                            .meta
                            .as_ref()
                            .map(|m| m.title.clone())
                            .unwrap_or_else(|| "Unknown game".into()),
                        last_played: e
                            .meta
                            .as_ref()
                            .map(|m| m.last_played.to_string())
                            .unwrap_or_default(),
                        icon: e.icon.map(|p| p.display().to_string()).unwrap_or_default(),
                        history: zircon_saves::history(&l.game_dir(&e.cart_id))
                            .into_iter()
                            .map(|h| HistoryInfo {
                                entry: h.name,
                                time: h.time,
                            })
                            .collect(),
                        cart_id: e.cart_id,
                    })
                    .collect(),
            })
            .collect();
        let cards = self.drives.iter().map(|d| DriveInfo {
            key: d.medium.key.clone(),
            name: d
                .card_name
                .clone()
                .unwrap_or_else(|| d.medium.device.clone()),
            device: d.medium.device.clone(),
            size_bytes: total_bytes(&d.medium.root),
            needs_format: d.needs_format,
            whole: false,
            model: String::new(),
            contents: Vec::new(),
        });
        // A drive that already shows as a memory card (or a card to repair) isn't listed twice.
        let known = |k: &String| {
            self.cards.iter().any(|c| &c.key == k) || self.drives.iter().any(|d| &d.medium.key == k)
        };
        let usb = self
            .usb_drives
            .iter()
            .filter(|u| !u.children.iter().chain([&u.block]).any(known))
            .map(|u| DriveInfo {
                key: u.key.clone(),
                name: u.model.clone(),
                device: u.device.clone(),
                size_bytes: u.size_bytes,
                needs_format: false,
                whole: true,
                model: u.model.clone(),
                contents: u.contents.clone(),
            });
        let drives = cards.chain(usb).collect();
        self.send(Ui::SaveManager { places, drives }).await;
    }

    /// Gives a memory card a new name: on the card, in every list and in the running game's
    /// question.
    async fn rename_card(&mut self, place: &str, name: &str) {
        let name = card_name(name);
        let card = self
            .cards
            .iter_mut()
            .find(|c| Self::card_location(c).tag() == place);
        let result = match (card, name) {
            (_, None) => Err("a card needs a name".to_string()),
            (None, _) => Err("that memory card is gone".to_string()),
            (Some(c), Some(name)) => zircon_saves::rename_card(&c.root, &name)
                .map(|()| c.manifest.name = name)
                .map_err(|e| plain_error(&e)),
        };
        if let Err(e) = result {
            self.send(Ui::Info {
                message: format!("The card couldn't be renamed: {e}"),
            })
            .await;
            return self.show_saves().await;
        }
        let places = self.all_places();
        if let Some(g) = self.game.as_mut() {
            for s in &mut g.slots {
                if s.location.as_ref().is_some_and(|l| l.tag() == place) {
                    s.location = places.iter().find(|l| l.tag() == place).cloned();
                    s.card_name = s.location.as_ref().map(location_name).unwrap_or_default();
                }
            }
        }
        self.send(Ui::Card {
            card: self.card_status(),
        })
        .await;
        self.refresh_picker().await;
        self.show_saves().await;
    }

    async fn save_op(&mut self, op: SaveOp, cart_id: &str, from: &str, to: Option<&str>) {
        if self.game.as_ref().is_some_and(|g| g.cart_id() == cart_id) {
            self.send(Ui::Info {
                message: "Quit the game to change its saves".into(),
            })
            .await;
            return self.show_saves().await;
        }
        let places = self.all_places();
        let find = |tag: &str| places.iter().find(|l| l.tag() == tag).cloned();
        if op == SaveOp::Restore {
            let result = match (find(from), to) {
                (Some(loc), Some(entry)) => {
                    zircon_saves::restore(&loc, cart_id, entry).map_err(|e| plain_error(&e))
                }
                _ => Err("that memory card is gone".to_string()),
            };
            let message = match result {
                Ok(()) => "Restored: the save it replaced is kept in the earlier saves".into(),
                Err(e) => format!("The save couldn't be restored: {e}"),
            };
            self.send(Ui::Info { message }).await;
            return self.show_saves().await;
        }
        let result = match (op, find(from), to.map(find)) {
            (_, None, _)
            | (SaveOp::Copy | SaveOp::Move | SaveOp::Restore, _, None | Some(None)) => {
                Err("that memory card is gone".to_string())
            }
            (SaveOp::Delete, Some(src), _) => {
                zircon_saves::delete_save(&src, cart_id).map_err(|e| plain_error(&e))
            }
            (op, Some(src), Some(Some(dst))) => {
                if src.tag() == dst.tag() {
                    Err("pick another memory card".to_string())
                } else {
                    zircon_saves::copy_save(&src, &dst, cart_id)
                        .and_then(|_| {
                            if op == SaveOp::Move {
                                zircon_saves::delete_save(&src, cart_id)
                            } else {
                                Ok(())
                            }
                        })
                        .map_err(|e| plain_error(&e))
                }
            }
        };
        let (done, failed) = match op {
            SaveOp::Copy => ("Copied", "copied"),
            SaveOp::Move => ("Moved", "moved"),
            SaveOp::Delete => ("Deleted", "deleted"),
            SaveOp::Restore => unreachable!("handled above"),
        };
        match result {
            Ok(()) => {
                self.send(Ui::Info {
                    message: done.into(),
                })
                .await
            }
            Err(e) => {
                self.send(Ui::Info {
                    message: format!("The save couldn't be {failed}: {e}"),
                })
                .await
            }
        }
        self.show_saves().await;
    }

    async fn show_settings(&mut self) {
        self.send(Ui::Settings {
            updates: self.updates_policy.clone(),
            appearance: self.appearance.clone(),
            accent: self.accent.clone(),
            startup_disc: self.startup_disc.clone(),
            internal_saves: self.internal_saves.clone(),
            timezone: self.timezone.clone(),
            language: self.language.clone(),
            languages: language::LANGUAGES
                .iter()
                .map(|(id, name, _)| LanguageChoice {
                    id: (*id).into(),
                    name: (*name).into(),
                })
                .collect(),
            installs: self
                .installs()
                .list()
                .into_iter()
                .map(|g| InstallInfo {
                    id: g.id,
                    title: if g.complete {
                        g.title
                    } else {
                        format!("{} (not all discs yet)", g.title)
                    },
                    bytes: g.bytes,
                })
                .collect(),
            update_source: self.update_source.clone(),
            debug: self.debug_status(),
            update_pin: self.update_pin.is_some(),
        })
        .await;
    }

    /// Tells the boot check this system works (it keeps a new one instead of rolling it back).
    fn system_proved(&self) {
        if let Some(sys) = &self.cfg.system {
            let _ = std::fs::write(sys.run_dir.join(zircon_updates::system::READY_FILE), "");
        }
    }

    async fn save_settings(&mut self) {
        let settings = ConsoleSettings {
            updates: self.updates_policy.clone(),
            language: self.language.clone(),
            update_source: self.update_source.clone(),
            appearance: self.appearance.clone(),
            accent: self.accent.clone(),
            startup_disc: self.startup_disc.clone(),
            internal_saves: self.internal_saves.clone(),
            volume: self.volume,
            channels: self.channels.clone(),
            update_pin: self.update_pin.clone(),
            card_in: self.card_in,
        };
        if let Err(e) = write_toml(&self.cfg.data_dir.join("console.toml"), &settings) {
            self.send(Ui::Log {
                message: format!("Couldn't store settings: {e}"),
            })
            .await;
        }
    }

    /// The first-boot screens: the language list first (`Ui::Settings`), then what the display
    /// and network screens list.
    async fn show_first_boot(&mut self) {
        self.show_settings().await;
        self.first_boot_outputs = firstboot::outputs().await;
        self.first_boot_links = net_links();
        self.send_first_boot().await;
    }

    async fn send_first_boot(&self) {
        self.send(Ui::FirstBoot {
            outputs: self.first_boot_outputs.clone(),
            links: self.first_boot_links.clone(),
        })
        .await;
    }

    /// A cable that goes in, or an address that arrives, after the screen was shown.
    async fn first_boot_tick(&mut self) {
        let links = net_links();
        if self.first_boot && links != self.first_boot_links {
            self.first_boot_links = links;
            self.send_first_boot().await;
        }
    }

    async fn show_first_boot_if_active(&mut self) {
        if self.first_boot {
            self.show_first_boot().await;
        }
    }

    /// The player finished the first-boot screens: remember it (and the language they ended up
    /// with, even when it is the default) and show the insert screen.
    async fn first_boot_done(&mut self) {
        if !self.first_boot {
            return;
        }
        self.first_boot = false;
        if let Err(e) = std::fs::create_dir_all(&self.cfg.data_dir)
            .and_then(|_| std::fs::write(self.cfg.data_dir.join(firstboot::DONE_MARK), ""))
        {
            self.send(Ui::Log {
                message: format!("Couldn't store that first boot is done: {e}"),
            })
            .await;
        }
        self.save_settings().await;
        if self.game.is_none() {
            self.send(self.insert_screen()).await;
        }
    }

    /// Settings > Appearance, Accent colour, Disc in at start-up: one of `known` for the field
    /// `field` picks; remembered, and Settings is answered with the new state (the look applies
    /// at once).
    async fn set_look(
        &mut self,
        value: String,
        field: fn(&mut Console) -> &mut String,
        known: &[&str],
    ) {
        if known.contains(&value.as_str()) && *field(self) != value {
            *field(self) = value;
            self.save_settings().await;
        }
        self.show_settings().await;
    }

    /// Settings > Language: remember it (games get it from the next launch on).
    async fn set_timezone(&mut self, id: &str) {
        if timezone::is_known(id) && id != self.timezone {
            // Only the appliance's clock is ours to set.
            let set = match self.cfg.system {
                Some(_) => timezone::set(id).await,
                None => Ok(()),
            };
            match set {
                Ok(()) => self.timezone = id.to_string(),
                Err(e) => {
                    self.send(Ui::Log {
                        message: format!("timedatectl: {e}"),
                    })
                    .await;
                    self.send(Ui::Info {
                        message: "The time zone couldn't be set".into(),
                    })
                    .await;
                }
            }
        }
        self.show_settings().await;
    }

    async fn set_language(&mut self, id: &str) {
        if language::is_known(id) && id != self.language {
            self.language = id.to_string();
            self.save_settings().await;
        }
        self.show_settings().await;
    }
}

/// A regular file and not a symlink: a medium's links are never followed (the standard's
/// "Layout of a game disc"), so a stick can't make us read or copy a host file as its art.
fn plain_file(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file())
}

/// A disc's title art (its logo) and printed label, as paths, when it has them.
fn disc_art(root: &Path) -> DiscArt {
    let art = Some(root.join(ART_TITLE))
        .filter(|p| plain_file(p))
        .map(|p| p.display().to_string());
    // A label that breaks the format's rules is a defect of the disc: shown as no label.
    let label = Some(root.join(ART_LABEL))
        .filter(|p| plain_file(p) && art_file_problem(ART_LABEL, p).is_none())
        .map(|p| p.display().to_string());
    let backdrop = Some(root.join(ART_BACKDROP))
        .filter(|p| plain_file(p) && art_file_problem(ART_BACKDROP, p).is_none())
        .map(|p| p.display().to_string());
    DiscArt {
        art,
        label,
        backdrop,
    }
}

/// Reads `files` once, so that they are in memory (the page cache) for whoever reads them next.
fn read_ahead(files: &[PathBuf]) {
    let mut buf = vec![0u8; 1 << 20];
    for f in files {
        if let Ok(mut file) = std::fs::File::open(f) {
            while matches!(std::io::Read::read(&mut file, &mut buf), Ok(n) if n > 0) {}
        }
    }
}

/// The pictures a disc brings: title art, printed label and backdrop (each only when valid).
struct DiscArt {
    art: Option<String>,
    label: Option<String>,
    backdrop: Option<String>,
}

/// What the home screen shows of a game or video disc that is in the drive; `None` for anything
/// that does not start (a disc with a problem has its message instead).
fn disc_info(m: &Medium) -> Option<InsertedDisc> {
    match &m.kind {
        MediumKind::Game(Ok(manifest)) => {
            let a = disc_art(&m.root);
            Some(InsertedDisc {
                title: manifest.title.clone(),
                art: a.art,
                label: a.label,
                backdrop: a.backdrop,
                wanted: None,
            })
        }
        MediumKind::Video(header) => Some(InsertedDisc {
            title: header.title.clone(),
            art: None,
            label: None,
            backdrop: None,
            wanted: None,
        }),
        _ => None,
    }
}

/// A disc's identity, for the game's saves and the screens.
#[derive(Debug, Clone)]
struct Title {
    id: String,
    title: String,
    /// A video disc: not a game (no saves menu, no reset).
    video: bool,
}

/// What `try_start_*` found for a title, handed to `launch`.
struct Launch {
    program: Program,
    location: SaveLocation,
    staging: Staging,
}

// ---- installs (docs/zircon.md, "Installs") ----

/// A game being copied from its disc to storage.
struct Installing {
    medium: Medium,
    id: String,
    title: String,
    /// Set when the disc is pulled: the copy stops at its next chunk.
    cancel: Arc<AtomicBool>,
    /// Bytes copied and the total, written by the copying thread.
    done: Arc<AtomicU64>,
    total: Arc<AtomicU64>,
    /// What ends it well: `None`, the game is in; a number, that disc of its set is next.
    task: tokio::task::JoinHandle<Result<Option<u32>, InstallError>>,
    fingerprint: String,
    /// How many discs the game is on.
    discs: u32,
}

/// The disc of a partly installed set that the home screen asks for.
#[derive(Clone)]
struct Wanted {
    id: String,
    title: String,
    fingerprint: String,
    number: u32,
    total: u32,
}

impl Console {
    fn installs(&self) -> Installs {
        Installs::new(&self.cfg.data_dir)
    }

    /// Starts copying the disc's game to storage on a thread of its own.
    fn begin_install(
        &mut self,
        m: &Medium,
        manifest: &GameManifest,
        plan: &zircon_launch::Plan,
        fingerprint: String,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        let (done, total) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (installs, id, title) = (
            self.installs(),
            manifest.id.save_folder(),
            manifest.title.clone(),
        );
        let (c, d, t) = (cancel.clone(), done.clone(), total.clone());
        let (id2, fp, mf, root) = (
            id.clone(),
            fingerprint.clone(),
            manifest.clone(),
            m.root.clone(),
        );
        let (platform, exec) = (plan.platform, plan.program.exec.clone());
        let task = tokio::task::spawn_blocking(move || {
            let progress = |p: zircon_install::Progress| {
                d.store(p.done, Ordering::Relaxed);
                t.store(p.total, Ordering::Relaxed);
            };
            if mf.part.is_empty() {
                return installs
                    .install(&id2, &mf.title, &root, &fp, progress, &c)
                    .map(|()| None);
            }
            let game = InParts {
                id: &id2,
                manifest: &mf,
                platform,
                exec: &exec,
                disc: &root,
                fingerprint: &fp,
            };
            installs.install_parts(&game, progress, &c)
        });
        self.installing = Some(Installing {
            medium: m.clone(),
            id,
            title,
            cancel,
            done,
            total,
            task,
            fingerprint,
            discs: manifest.disc.map_or(1, |d| d[1]),
        });
    }

    /// A game disc is starting: is it what the home screen asks for? Another build of that game
    /// isn't (`Err`: what to tell the player); another game ends the asking. A disc of a set that
    /// is partly installed has the console ask for the rest, also when this one is pulled.
    fn check_wanted(
        &mut self,
        m: &Medium,
        manifest: &GameManifest,
        plan: &zircon_launch::Plan,
        fingerprint: &str,
    ) -> Result<(), String> {
        let id = manifest.id.save_folder();
        if let Some(w) = &self.wanted
            && w.id == id
            && w.fingerprint != fingerprint
        {
            return Err(format!(
                "This disc belongs to another version of {}. Insert disc {} of the one \
                 that is being installed.",
                w.title, w.number
            ));
        }
        let game = InParts {
            id: &id,
            manifest,
            platform: plan.platform,
            exec: &plan.program.exec,
            disc: &m.root,
            fingerprint,
        };
        self.wanted = self.installs().wants_disc(&game).map(|number| Wanted {
            id: id.clone(),
            title: manifest.title.clone(),
            fingerprint: fingerprint.into(),
            number,
            total: manifest.disc.map_or(1, |d| d[1]),
        });
        Ok(())
    }

    /// What the home screen shows while it asks for a disc, with the pictures of the set's first
    /// disc (kept with what is installed).
    fn wanted_info(&self) -> Option<InsertedDisc> {
        let w = self.wanted.as_ref()?;
        let a = disc_art(&self.installs().unfinished_dir(&w.id));
        Some(InsertedDisc {
            title: w.title.clone(),
            art: a.art,
            label: a.label,
            backdrop: a.backdrop,
            wanted: Some([w.number, w.total]),
        })
    }

    /// Asks the drive for its disc. The home screen changes when the disc is gone, as when it is
    /// taken out by hand. A game that is starting or running keeps its disc.
    async fn eject_disc(&mut self) {
        if self.game.is_some() {
            return;
        }
        let done = tokio::time::timeout(EJECT_TIMEOUT, zircon_media::udisks::eject_discs())
            .await
            .unwrap_or_else(|_| Err("the drive didn't answer".into()));
        let message = match done {
            Ok(true) => return,
            Ok(false) => "There is no disc drive to eject".into(),
            Err(e) => {
                self.send(Ui::Log {
                    message: format!("Eject failed: {e}"),
                })
                .await;
                "The disc couldn't be ejected".into()
            }
        };
        self.send(Ui::Info { message }).await;
    }

    /// The home screen's B while it asks for a disc.
    async fn not_now(&mut self) {
        if self.game.is_none() && self.installing.is_none() && self.wanted.take().is_some() {
            self.send(self.insert_screen()).await;
        }
    }

    /// This disc's parts are in and the set needs disc `number`: it starts if it is in another
    /// drive already, otherwise the home screen asks for it.
    async fn next_disc(&mut self, i: Installing, number: u32) {
        let in_drive = self.cartridges.iter().find(|m| {
            m.key != i.medium.key
                && matches!(&m.kind, MediumKind::Game(Ok(g))
                    if g.id.save_folder() == i.id && g.disc_number() == number)
        });
        let next = in_drive.cloned();
        // The same disc is asked for as before: say what became of this one, or the screen would
        // come back without a word.
        let same = self.wanted.as_ref().is_some_and(|w| w.number == number);
        self.wanted = Some(Wanted {
            id: i.id,
            title: i.title,
            fingerprint: i.fingerprint,
            number,
            total: i.discs,
        });
        if let Some(m) = next {
            return Box::pin(self.start(m)).await;
        }
        self.send(self.insert_screen()).await;
        if same && let MediumKind::Game(Ok(g)) = &i.medium.kind {
            let message = format!("Disc {} is installed", g.disc_number());
            self.send(Ui::Info { message }).await;
        }
    }

    /// Shows the install's progress, and goes on when it ends: the game starts, or the install
    /// failed and the reason is shown (a set keeps the parts it had), or its next disc is asked for.
    async fn install_tick(&mut self) {
        let Some(i) = &self.installing else { return };
        if !i.task.is_finished() {
            let (title, done, total) = (
                i.title.clone(),
                i.done.load(Ordering::Relaxed),
                i.total.load(Ordering::Relaxed),
            );
            self.send(Ui::Installing { title, done, total }).await;
            return;
        }
        let mut i = self.installing.take().expect("installing");
        match (&mut i.task).await {
            Ok(Ok(None)) => {
                self.wanted = None;
                self.start(i.medium).await
            }
            Ok(Ok(Some(number))) => self.next_disc(i, number).await,
            Ok(Err(InstallError::Cancelled)) => {}
            Ok(Err(e)) => {
                self.send(Ui::Log {
                    message: format!("Install of {} failed: {e}", i.title),
                })
                .await;
                let message = match e {
                    InstallError::NoRoom { .. } => {
                        "There isn't enough room on this console to install this game. \
                         Delete a game in Settings > Storage."
                            .to_string()
                    }
                    InstallError::Read { .. } | InstallError::Unpack { .. } => {
                        "This disc can't be read all the way (it may be dirty or damaged), \
                         so the game couldn't be installed."
                            .to_string()
                    }
                    InstallError::Broken { .. } => {
                        // Nothing of it was kept.
                        self.wanted = None;
                        "This disc was made wrongly, so the game couldn't be installed.".to_string()
                    }
                    _ => "The game couldn't be installed.".to_string(),
                };
                self.send(Ui::Problem { message }).await;
            }
            Err(e) => {
                self.send(Ui::Problem {
                    message: format!("The game couldn't be installed: {e}"),
                })
                .await
            }
        }
    }

    /// Settings > Storage: remove an installed game (its disc installs it again).
    async fn delete_install(&mut self, id: &str) {
        let in_use = self.game.as_ref().is_some_and(|g| g.title.id == id)
            || self.installing.as_ref().is_some_and(|i| i.id == id);
        if in_use {
            self.send(Ui::Info {
                message: "Quit the game to delete it".into(),
            })
            .await;
        } else {
            match self.installs().delete(id) {
                Ok(()) => {
                    self.remove_game_files(id);
                    self.wanted = self.wanted.take().filter(|w| w.id != id);
                    self.send(Ui::Info {
                        message: "Deleted. Its disc installs it again".into(),
                    })
                    .await
                }
                Err(e) => {
                    self.send(Ui::Info {
                        message: format!("It couldn't be deleted: {}", plain_error(&e)),
                    })
                    .await
                }
            }
        }
        self.show_settings().await;
    }

    /// What an uninstalled game leaves on the console goes too: its cache (Wine prefix, shader
    /// caches) and the working copy of its saves, unless that holds saves no card has yet.
    fn remove_game_files(&self, id: &str) {
        let _ = std::fs::remove_dir_all(self.cfg.cache_dir.join(id));
        let base = self.staging_base();
        if !zircon_saves::unsynced(&base)
            .iter()
            .any(|s| s.cart_id == id)
        {
            let _ = std::fs::remove_dir_all(zircon_saves::staging_root(&base, id));
        }
    }

    /// Mounts the writable overlay of `lower` for a Windows game, changes in the save dir.
    fn mount_overlay(&self, lower: &Path, save: &Path, mnt: &Path) -> Result<Overlay, String> {
        let _ = std::process::Command::new("fusermount3")
            .args(["-u", "-z"])
            .arg(mnt)
            .stderr(std::process::Stdio::null())
            .status();
        let _ = std::fs::remove_dir(mnt);
        std::fs::create_dir_all(mnt).map_err(|e| format!("Can't prepare the game: {e}"))?;
        Overlay::mount(
            lower,
            &save.join("game-dir"),
            &save.join("game-dir.deleted"),
            mnt,
        )
        .map_err(|e| format!("The game's folder can't be made writable: {e}"))
    }

    /// An overlay left mounted by a console that didn't end cleanly.
    fn remove_stale_overlays(&self) {
        let Ok(rd) = std::fs::read_dir(&self.cfg.run_dir) else {
            return;
        };
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with("over-") {
                let _ = std::process::Command::new("fusermount3")
                    .args(["-u", "-z"])
                    .arg(e.path())
                    .stderr(std::process::Stdio::null())
                    .status();
                let _ = std::fs::remove_dir(e.path());
            }
        }
    }
}

/// A name-based id for a disc without a manifest: a SHA-1 of its probe files (paths and
/// contents; folders by name only).
fn probed_id(root: &Path, probes: &[&str]) -> String {
    use sha1::{Digest, Sha1};
    let mut h = Sha1::new();
    for p in probes {
        h.update(p.as_bytes());
        h.update([0]);
        let path = root.join(p);
        if path.is_file()
            && let Ok(f) = std::fs::File::open(&path)
        {
            use std::io::Read;
            let mut data = Vec::new();
            // Probe files are small (index.bdmv, VIDEO_TS.IFO); cap it anyway.
            let _ = f.take(16 << 20).read_to_end(&mut data);
            h.update(&data);
        }
    }
    zircon_media::uuid::from_sha1(&h.finalize().into())
}

impl Console {
    /// An external player whose probe files all exist on `m`, and the video header the console
    /// makes up for the disc (`players::EXTERNAL`).
    fn probe(&self, m: &Medium) -> Option<(PathBuf, VideoHeader)> {
        let (player, probes) = players::probe(&self.cfg.players_dirs, &m.root)?;
        let title = m
            .root
            .file_name()
            .map(|n| n.to_string_lossy().replace('_', " "))
            .filter(|t| !t.trim().is_empty())
            .unwrap_or_else(|| "Disc".into());
        Some((
            player,
            VideoHeader {
                id: probed_id(&m.root, probes),
                title,
            },
        ))
    }
}

/// The longest name a card can be given here, in characters (it has to fit the lists).
pub const CARD_NAME_MAX: usize = 24;

/// A name as typed, made fit for a card: one line, no spaces around it. `None`: nothing left.
fn card_name(typed: &str) -> Option<String> {
    let name: String = typed.chars().filter(|c| !c.is_control()).collect();
    let name: String = name.trim().chars().take(CARD_NAME_MAX).collect();
    let name = name.trim_end().to_string();
    (!name.is_empty()).then_some(name)
}

fn location_name(l: &SaveLocation) -> String {
    match &l.kind {
        LocationKind::Card { name, .. } | LocationKind::DevFolder { name, .. } => name.clone(),
        LocationKind::Internal => "Internal memory".into(),
    }
}

fn meta_for(g: &Game) -> Meta {
    Meta {
        title: g.title().to_string(),
        last_played: zircon_media::time::now(),
        icon: None,
    }
}

/// The size of the filesystem holding `root`.
fn total_bytes(root: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(root.as_os_str().as_bytes()) else {
        return 0;
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return 0;
    }
    st.f_blocks as u64 * st.f_frsize as u64
}

fn free_bytes(root: &Path) -> u64 {
    zircon_install::free_bytes(root).unwrap_or(0)
}

#[cfg(test)]
mod save_timing_tests {
    use super::*;
    use tokio::time::Instant;

    #[test]
    fn card_writes_wait_for_quiet_and_are_spaced() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + Duration::from_secs(s);
        // One `saved`: written 5 s later.
        assert_eq!(card_write_due((at(0), at(0)), None), Some(at(5)));
        // Saves every 2 s: not quiet, so the first write comes 5 s after the first `saved`.
        assert_eq!(card_write_due((at(0), at(4)), None), Some(at(5)));
        // After a write at 5 s, a steady stream is written once per 30 s...
        assert_eq!(card_write_due((at(6), at(20)), Some(at(5))), Some(at(25)));
        assert_eq!(card_write_due((at(6), at(30)), Some(at(5))), Some(at(35)));
        // ...and as soon as it goes quiet.
        assert_eq!(card_write_due((at(6), at(8)), Some(at(5))), Some(at(13)));
    }
}

#[cfg(test)]
mod disc_tests {
    use super::*;
    use zircon_media::Medium;

    struct Running {
        media: mpsc::Sender<MediaEvent>,
        _input: mpsc::Sender<Input>,
        ui: mpsc::Receiver<Ui>,
        _dir: tempfile::TempDir,
    }

    fn start() -> Running {
        start_full(false)
    }

    /// `first_boot`: a new console (no mark that the first-boot screens were shown).
    fn start_full(first_boot: bool) -> Running {
        start_state(first_boot, "", |_| Vec::new())
    }

    /// A console that starts with `console_toml` as its settings file and with the media
    /// `media_at_start` makes (given the test folder) already in.
    fn start_state(
        first_boot: bool,
        console_toml: &str,
        media_at_start: impl FnOnce(&Path) -> Vec<MediaEvent>,
    ) -> Running {
        start_ext(first_boot, console_toml, media_at_start, |_| {}, Vec::new())
    }

    /// [`start_state`] with `prepare` run on the data folder first (files a restart left) and
    /// the display offering `modes`.
    fn start_ext(
        first_boot: bool,
        console_toml: &str,
        media_at_start: impl FnOnce(&Path) -> Vec<MediaEvent>,
        prepare: impl FnOnce(&Path),
        modes: Vec<display::Mode>,
    ) -> Running {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("data")).unwrap();
        prepare(&dir.path().join("data"));
        if !console_toml.is_empty() {
            std::fs::write(dir.path().join("data/console.toml"), console_toml).unwrap();
        }
        if !first_boot {
            std::fs::write(dir.path().join("data").join(firstboot::DONE_MARK), "").unwrap();
        }
        let cfg = ConsoleConfig {
            players_dirs: vec![dir.path().join("players")],
            data_dir: dir.path().join("data"),
            run_dir: dir.path().join("run"),
            game_config: Default::default(),
            wait_for_window: false,
            in_place: dir.path().join("data/handheld").exists(),
            cache_dir: dir.path().join("cache"),
            system: None,
            debug: None,
            installer: None,
            display: display::DisplaySetup {
                modes: display::ModeSource::Fixed(modes),
                simulate_restart: false,
            },
            sound: Default::default(),
        };
        let (media, media_rx) = mpsc::channel(8);
        for ev in media_at_start(dir.path()) {
            media.try_send(ev).unwrap();
        }
        let (input, input_rx) = mpsc::channel(8);
        let (ui_tx, ui) = mpsc::channel(64);
        tokio::spawn(run(cfg, media_rx, input_rx, ui_tx));
        Running {
            media,
            _input: input,
            ui,
            _dir: dir,
        }
    }

    /// The next screen-changing state (skipping logs, card status and notices).
    async fn next(r: &mut Running) -> Ui {
        loop {
            match r.ui.recv().await.expect("console running") {
                Ui::Log { .. } | Ui::Card { .. } | Ui::Info { .. } => continue,
                u => return u,
            }
        }
    }

    fn disc(present: bool) -> MediaEvent {
        MediaEvent::Disc {
            drive: "/org/freedesktop/UDisks2/drives/BD".into(),
            present,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_handheld_asks_nothing() {
        let handheld = |data: &Path| std::fs::write(data.join("handheld"), "").unwrap();
        let mut r = start_ext(true, "", |_| Vec::new(), handheld, Vec::new());
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        // Only a disc changes the screen now: with first boot due, its screens would come before.
        r.media.send(disc(true)).await.unwrap();
        while let Ok(Some(u)) =
            tokio::time::timeout(std::time::Duration::from_secs(5), r.ui.recv()).await
        {
            assert!(!matches!(u, Ui::FirstBoot { .. }));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_console_shows_first_boot_once() {
        let mut r = start_full(true);
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        // The language list comes first, then the screens' own data.
        let Ui::Settings {
            language,
            languages,
            ..
        } = next(&mut r).await
        else {
            panic!("settings expected")
        };
        assert!(languages.iter().any(|l| l.id == language));
        assert!(matches!(next(&mut r).await, Ui::FirstBoot { .. }));
        let data = r._dir.path().join("data");
        assert!(!data.join(firstboot::DONE_MARK).exists());

        // Choosing a language during first boot answers with the settings.
        r._input
            .send(Input::SetLanguage("french".into()))
            .await
            .unwrap();
        assert!(
            matches!(next(&mut r).await, Ui::Settings { language, .. } if language == "french")
        );
        // A mode the output doesn't list is refused quietly and the screens are listed again.
        r._input
            .send(Input::SetDisplayMode {
                output: "--help".into(),
                mode: "1x1".into(),
            })
            .await
            .unwrap();
        assert!(matches!(next(&mut r).await, Ui::Settings { .. }));
        assert!(matches!(next(&mut r).await, Ui::FirstBoot { .. }));

        r._input.send(Input::FirstBootDone).await.unwrap();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        assert!(data.join(firstboot::DONE_MARK).exists());
        let stored = std::fs::read_to_string(data.join("console.toml")).unwrap();
        assert!(stored.contains("language = \"french\""), "{stored}");
        // Done once: asking again changes nothing.
        r._input.send(Input::FirstBootDone).await.unwrap();
        r._input.send(Input::OpenSettings).await.unwrap();
        assert!(matches!(next(&mut r).await, Ui::Settings { .. }));
    }

    #[tokio::test(start_paused = true)]
    async fn settings_remember_the_language() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        r._input
            .send(Input::SetLanguage("german".into()))
            .await
            .unwrap();
        assert!(
            matches!(next(&mut r).await, Ui::Settings { language, languages, .. }
                if language == "german" && languages.len() > 20)
        );
        let stored = std::fs::read_to_string(r._dir.path().join("data/console.toml")).unwrap();
        assert!(stored.contains("language = \"german\""), "{stored}");
        // An unknown one changes nothing.
        r._input
            .send(Input::SetLanguage("klingon".into()))
            .await
            .unwrap();
        assert!(
            matches!(next(&mut r).await, Ui::Settings { language, .. } if language == "german")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_disc_in_the_drive_shows_reading_at_once() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        r.media.send(disc(true)).await.unwrap();
        assert_eq!(next(&mut r).await, Ui::Reading);
        // Taken out before it was read: back to the insert screen.
        r.media.send(disc(false)).await.unwrap();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));

        // A disc nothing plays: said so once it's mounted.
        r.media.send(disc(true)).await.unwrap();
        assert_eq!(next(&mut r).await, Ui::Reading);
        let root = r._dir.path().join("disc");
        std::fs::create_dir_all(root.join("AUDIO_TS")).unwrap();
        let m = Medium {
            key: "/org/freedesktop/UDisks2/block_devices/sr0".into(),
            device: "/dev/sr0".into(),
            root,
            read_only: true,
            disc: true,
            dev_folder: true,
            kind: MediumKind::Other,
        };
        r.media.send(MediaEvent::Inserted(m)).await.unwrap();
        assert!(
            matches!(next(&mut r).await, Ui::Problem { message } if message.contains("Nothing installed"))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_disc_that_never_mounts_times_out() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        r.media.send(disc(true)).await.unwrap();
        assert_eq!(next(&mut r).await, Ui::Reading);
        // Paused time jumps ahead while the console waits.
        assert!(
            matches!(next(&mut r).await, Ui::Problem { message } if message.contains("couldn't be read"))
        );
    }

    /// A game disc folder with a shell-script game, and the event that inserts it as a disc.
    fn game_disc(root: &Path, manifest: &str, files: &[(&str, &str)]) -> MediaEvent {
        std::fs::create_dir_all(root.join("game")).unwrap();
        std::fs::write(root.join("novadisc.toml"), manifest).unwrap();
        for (name, text) in files {
            std::fs::write(root.join("game").join(name), text).unwrap();
        }
        MediaEvent::Inserted(Medium {
            key: "/org/freedesktop/UDisks2/block_devices/sr0".into(),
            device: "/dev/sr0".into(),
            root: root.to_path_buf(),
            read_only: true,
            disc: true,
            dev_folder: true,
            kind: zircon_media::classify(root).unwrap(),
        })
    }

    const HEAD: &str = "novadisc = 1\nid = \"steam:413150\"\ntitle = \"Test Game\"\n";
    const LINUX: &str = "[[launch]]\nplatform = \"linux-x86_64\"\nexec = \"run.sh\"\n";

    #[test]
    fn settings_files_from_before_the_look_still_load_with_its_defaults() {
        let old: ConsoleSettings =
            toml::from_str("updates = \"ask\"\ntheme = \"default\"\nlanguage = \"german\"\n")
                .unwrap();
        assert_eq!(old.updates, "ask");
        assert_eq!(old.appearance, "dark");
        assert_eq!(old.accent, "white");
        assert_eq!(old.startup_disc, "play");
        let d = ConsoleSettings::default();
        assert_eq!(
            (d.appearance.as_str(), d.accent.as_str()),
            ("dark", "white")
        );
        // A value this console doesn't know falls back to the default.
        assert_eq!(known_or_first("mauve".into(), &ACCENTS), "white");
        assert_eq!(known_or_first("pink".into(), &ACCENTS), "pink");
    }

    #[tokio::test(start_paused = true)]
    async fn the_look_is_set_in_settings_and_remembered() {
        let mut r = start_state(false, "", |_| Vec::new());
        let Ui::InsertScreen { look, .. } = next(&mut r).await else {
            panic!("insert screen expected")
        };
        assert_eq!(
            (look.appearance.as_str(), look.accent.as_str()),
            ("dark", "white")
        );

        r._input
            .send(Input::SetAppearance("light".into()))
            .await
            .unwrap();
        r._input
            .send(Input::SetAccent("teal".into()))
            .await
            .unwrap();
        r._input
            .send(Input::SetStartupDisc("show".into()))
            .await
            .unwrap();
        // Values that aren't offered change nothing.
        r._input
            .send(Input::SetAccent("mauve".into()))
            .await
            .unwrap();
        r._input.send(Input::OpenSettings).await.unwrap();
        let mut last = None;
        for _ in 0..4 {
            last = Some(next(&mut r).await);
        }
        let Some(Ui::Settings {
            appearance,
            accent,
            startup_disc,
            ..
        }) = last
        else {
            panic!("settings expected")
        };
        assert_eq!(
            (appearance.as_str(), accent.as_str(), startup_disc.as_str()),
            ("light", "teal", "show")
        );
        let saved: ConsoleSettings = read_toml(&r._dir.path().join("data/console.toml"));
        assert_eq!(
            (
                saved.appearance.as_str(),
                saved.accent.as_str(),
                saved.startup_disc.as_str()
            ),
            ("light", "teal", "show")
        );
    }

    /// The next PIN question or Settings state, skipping the rest.
    async fn next_pin(r: &mut Running) -> Ui {
        loop {
            match next(r).await {
                u @ (Ui::PinAsk { .. } | Ui::PinClosed | Ui::Settings { .. }) => return u,
                _ => continue,
            }
        }
    }

    async fn pin_ask(r: &mut Running) -> (String, String) {
        match next_pin(r).await {
            Ui::PinAsk { title, notice } => (title, notice),
            u => panic!("a PIN question expected, got {u:?}"),
        }
    }

    async fn type_pin(r: &mut Running, digits: &str) {
        r._input
            .send(Input::PinEntered(digits.into()))
            .await
            .unwrap();
    }

    fn stored_pin(r: &Running) -> Option<String> {
        read_toml::<ConsoleSettings>(&r._dir.path().join("data/console.toml")).update_pin
    }

    #[tokio::test(start_paused = true)]
    async fn the_update_pin_is_set_changed_and_turned_off() {
        let mut r = start_full(false);
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        r._input.send(Input::PinSet).await.unwrap();
        assert_eq!(pin_ask(&mut r).await.0, "Choose a new PIN");
        // Not four digits: asked again; a second entry that differs starts over.
        type_pin(&mut r, "12").await;
        assert_eq!(pin_ask(&mut r).await.1, "A PIN is four digits");
        type_pin(&mut r, "1234").await;
        assert_eq!(pin_ask(&mut r).await.0, "Enter the new PIN again");
        type_pin(&mut r, "1243").await;
        assert_eq!(
            pin_ask(&mut r).await,
            ("Choose a new PIN".into(), "The PINs didn't match".into())
        );
        type_pin(&mut r, "1234").await;
        pin_ask(&mut r).await;
        type_pin(&mut r, "1234").await;
        assert!(matches!(next_pin(&mut r).await, Ui::PinClosed));
        assert!(matches!(
            next_pin(&mut r).await,
            Ui::Settings {
                update_pin: true,
                ..
            }
        ));
        let stored = stored_pin(&r).expect("the PIN is stored");
        assert!(pin::check(&stored, "1234"));
        assert!(
            !std::fs::read_to_string(r._dir.path().join("data/console.toml"))
                .unwrap()
                .contains("1234")
        );

        // Changing asks for the current PIN first; B puts everything back.
        r._input.send(Input::PinChange).await.unwrap();
        assert_eq!(pin_ask(&mut r).await.0, "Enter the current PIN");
        type_pin(&mut r, "1234").await;
        assert_eq!(pin_ask(&mut r).await.0, "Choose a new PIN");
        r._input.send(Input::PinCancel).await.unwrap();
        assert!(matches!(next_pin(&mut r).await, Ui::PinClosed));
        assert!(matches!(
            next_pin(&mut r).await,
            Ui::Settings {
                update_pin: true,
                ..
            }
        ));
        assert!(pin::check(&stored_pin(&r).unwrap(), "1234"));

        // Turning off: a wrong PIN says so, the right one clears it.
        r._input.send(Input::PinOff).await.unwrap();
        pin_ask(&mut r).await;
        type_pin(&mut r, "0000").await;
        assert_eq!(pin_ask(&mut r).await.1, "Wrong PIN");
        type_pin(&mut r, "1234").await;
        assert!(matches!(next_pin(&mut r).await, Ui::PinClosed));
        assert!(matches!(
            next_pin(&mut r).await,
            Ui::Settings {
                update_pin: false,
                ..
            }
        ));
        assert_eq!(stored_pin(&r), None);
    }

    #[tokio::test(start_paused = true)]
    async fn three_wrong_pins_end_the_question() {
        let stored = pin::make("4321").unwrap();
        let mut r = start_state(false, &format!("update_pin = \"{stored}\"\n"), |_| {
            Vec::new()
        });
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        r._input.send(Input::PinOff).await.unwrap();
        pin_ask(&mut r).await;
        type_pin(&mut r, "1111").await;
        assert_eq!(pin_ask(&mut r).await.1, "Wrong PIN");
        type_pin(&mut r, "2222").await;
        assert_eq!(pin_ask(&mut r).await.1, "Wrong PIN");
        type_pin(&mut r, "3333").await;
        // The third miss ends it: no fourth try, the PIN is still set.
        assert!(matches!(next_pin(&mut r).await, Ui::PinClosed));
        assert!(matches!(
            next_pin(&mut r).await,
            Ui::Settings {
                update_pin: true,
                ..
            }
        ));
        assert!(pin::check(&stored_pin(&r).unwrap(), "4321"));
        // Answers with no question open do nothing.
        type_pin(&mut r, "4321").await;
        r._input.send(Input::OpenSettings).await.unwrap();
        assert!(matches!(
            next_pin(&mut r).await,
            Ui::Settings {
                update_pin: true,
                ..
            }
        ));
    }

    fn test_disc(root: &Path) -> MediaEvent {
        let manifest = format!("{HEAD}{LINUX}");
        game_disc(root, &manifest, &[("run.sh", "#!/bin/sh\nsleep 30\n")])
    }

    #[tokio::test]
    async fn a_disc_in_at_start_up_goes_straight_to_loading() {
        let mut r = start_state(false, "", |dir| vec![test_disc(&dir.join("disc"))]);
        // No insert screen first: the home screen would flash before the game.
        assert!(matches!(next(&mut r).await, Ui::Loading { .. }));
    }

    fn memory_card(root: &Path) -> MediaEvent {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(
            root.join("card.toml"),
            "format = 1\nid = \"0f8fad5b-d9cb-469f-a165-70867728950e\"\nname = \"Card A\"\n",
        )
        .unwrap();
        MediaEvent::Inserted(Medium {
            key: "card".into(),
            device: "/dev/sda1".into(),
            root: root.to_path_buf(),
            read_only: false,
            disc: false,
            dev_folder: true,
            kind: zircon_media::classify(root).expect("a memory card"),
        })
    }

    fn stored(r: &Running) -> String {
        std::fs::read_to_string(r._dir.path().join("data/console.toml")).unwrap()
    }

    #[tokio::test]
    async fn a_game_waits_for_a_memory_card_that_shows_up_after_the_disc() {
        let mut r = start_state(false, "card_in = true\n", |dir| {
            vec![test_disc(&dir.join("disc"))]
        });
        assert_eq!(next(&mut r).await, Ui::Reading);
        // Long after the start-up scan is over.
        let quiet = tokio::time::timeout(Duration::from_secs(1), next(&mut r)).await;
        assert!(quiet.is_err(), "started without the card: {quiet:?}");
        let card = memory_card(&r._dir.path().join("card"));
        r.media.send(card).await.unwrap();
        loop {
            match next(&mut r).await {
                Ui::Loading { .. } | Ui::Installing { .. } => {}
                Ui::Playing { saves_to, .. } => {
                    assert_eq!(saves_to, "Card A");
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn a_game_starts_without_a_card_that_never_comes_and_the_next_start_does_not_wait() {
        let mut r = start_state(false, "card_in = true\n", |dir| {
            vec![test_disc(&dir.join("disc"))]
        });
        let began = std::time::Instant::now();
        assert_eq!(next(&mut r).await, Ui::Reading);
        assert!(matches!(next(&mut r).await, Ui::Loading { .. }));
        assert!(began.elapsed() >= STARTUP_CARD_WAIT - Duration::from_secs(1));
        assert!(stored(&r).contains("card_in = false"), "{}", stored(&r));

        let mut r = start_state(false, "card_in = false\n", |dir| {
            vec![test_disc(&dir.join("disc"))]
        });
        assert!(matches!(next(&mut r).await, Ui::Loading { .. }));
    }

    #[tokio::test]
    async fn without_internal_storage_a_game_waits_for_a_card() {
        let mut r = start_state(
            false,
            "card_in = false\ninternal_saves = \"off\"\n",
            |dir| vec![test_disc(&dir.join("disc"))],
        );
        // It is installed, then the disc is on the home screen and the player is told why it
        // doesn't start.
        loop {
            match next(&mut r).await {
                Ui::Loading { .. } | Ui::Installing { .. } => {}
                Ui::InsertScreen { disc: Some(_), .. } => break,
                u => panic!("the home screen expected, not {u:?}"),
            }
        }
        let told = async {
            loop {
                if let Ui::Info { message } = r.ui.recv().await.expect("console running") {
                    return message;
                }
            }
        };
        assert_eq!(told.await, "Insert a memory card to play");
        // A card goes in: it starts by itself, and saves there.
        let card = r._dir.path().join("card");
        r.media.send(memory_card(&card)).await.unwrap();
        assert!(matches!(next(&mut r).await, Ui::Loading { .. }));
    }

    #[tokio::test]
    async fn internal_storage_is_a_setting_and_stays_in_the_save_manager() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        r._input
            .send(Input::SetInternalSaves("off".into()))
            .await
            .unwrap();
        assert!(
            matches!(next(&mut r).await, Ui::Settings { internal_saves, .. } if internal_saves == "off")
        );
        assert!(stored(&r).contains("internal_saves = \"off\""));
        // Saves already there can still be moved to a card.
        r._input.send(Input::OpenSaveManager).await.unwrap();
        assert!(
            matches!(next(&mut r).await, Ui::SaveManager { places, .. } if places.len() == 1 && places[0].internal)
        );
    }

    #[tokio::test]
    async fn a_memory_card_gets_a_new_name() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        let root = r._dir.path().join("card");
        let ev = memory_card(&root);
        // Something a newer console wrote stays.
        let path = root.join("card.toml");
        let old = std::fs::read_to_string(&path).unwrap();
        std::fs::write(&path, format!("{old}colour = \"blue\"\n")).unwrap();
        r.media.send(ev).await.unwrap();
        // The rename below must not overtake the card.
        loop {
            let ui = tokio::time::timeout(Duration::from_secs(20), r.ui.recv());
            if let Ui::Card { .. } = ui.await.expect("in time").expect("console running") {
                break;
            }
        }
        let tag = "card:0f8fad5b-d9cb-469f-a165-70867728950e";
        let rename = |name: &str| Input::RenameCard {
            place: tag.into(),
            name: name.into(),
        };
        let name_now = |u: Ui| match u {
            Ui::SaveManager { places, .. } => {
                places.iter().find(|p| p.tag == tag).unwrap().name.clone()
            }
            u => panic!("save manager expected, not {u:?}"),
        };
        r._input.send(rename("  Anna's Card\n")).await.unwrap();
        assert_eq!(name_now(next(&mut r).await), "Anna's Card");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("Anna's Card") && text.contains("colour"),
            "{text}"
        );
        assert!(text.contains("0f8fad5b"), "{text}");
        // Nothing but spaces isn't a name; a long one is cut to what the lists can show.
        r._input.send(rename("   ")).await.unwrap();
        assert_eq!(name_now(next(&mut r).await), "Anna's Card");
        r._input.send(rename(&"x".repeat(99))).await.unwrap();
        assert_eq!(name_now(next(&mut r).await).len(), CARD_NAME_MAX);
    }

    #[tokio::test]
    async fn a_disc_taken_out_while_it_waits_for_the_card_does_not_start() {
        let mut r = start_state(false, "card_in = true\n", |dir| {
            vec![test_disc(&dir.join("disc"))]
        });
        assert_eq!(next(&mut r).await, Ui::Reading);
        r.media
            .send(MediaEvent::Removed {
                key: "/org/freedesktop/UDisks2/block_devices/sr0".into(),
            })
            .await
            .unwrap();
        assert!(matches!(
            next(&mut r).await,
            Ui::InsertScreen { disc: None, .. }
        ));
        let card = memory_card(&r._dir.path().join("card"));
        r.media.send(card).await.unwrap();
        let quiet = tokio::time::timeout(Duration::from_secs(1), next(&mut r)).await;
        assert!(quiet.is_err(), "{quiet:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn settings_change_the_time_zone() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        for (id, shown) in [("Asia/Tokyo", "Asia/Tokyo"), ("Moon/Crater", "Asia/Tokyo")] {
            r._input.send(Input::SetTimezone(id.into())).await.unwrap();
            assert!(
                matches!(next(&mut r).await, Ui::Settings { timezone, .. } if timezone == shown)
            );
        }
    }

    #[tokio::test]
    async fn a_game_that_crashes_can_be_started_again() {
        let mut r = start_state(false, "startup_disc = \"show\"\n", |dir| {
            let script = "#!/bin/sh\nsleep 1\nkill -ABRT $$\n";
            let manifest = format!("{HEAD}{LINUX}");
            vec![game_disc(
                &dir.join("disc"),
                &manifest,
                &[("run.sh", script)],
            )]
        });
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        // Twice: the second start is the one a player makes after the crash.
        for _ in 0..2 {
            r._input.send(Input::PlayDisc).await.unwrap();
            let mut shown = false;
            loop {
                let ui = tokio::time::timeout(Duration::from_secs(20), r.ui.recv());
                match ui.await.expect("in time").expect("console running") {
                    Ui::InsertScreen { disc, .. } => {
                        assert_eq!(disc.expect("still in").title, "Test Game");
                        shown = true;
                    }
                    Ui::Info { message } if message.contains("stopped unexpectedly") => {
                        assert!(shown, "the message comes on the game's screen");
                        break;
                    }
                    Ui::Problem { message } => panic!("the game is gone: {message}"),
                    _ => {}
                }
            }
        }
    }

    #[tokio::test]
    async fn a_disc_in_at_start_up_waits_on_the_home_screen_when_settings_say_so() {
        let mut r = start_state(false, "startup_disc = \"show\"\n", |dir| {
            vec![test_disc(&dir.join("disc"))]
        });
        let Ui::InsertScreen { disc, .. } = next(&mut r).await else {
            panic!("insert screen expected")
        };
        assert_eq!(disc.expect("the disc is shown").title, "Test Game");

        // A starts it; quitting brings the home screen back with the same disc.
        r._input.send(Input::PlayDisc).await.unwrap();
        loop {
            match next(&mut r).await {
                Ui::Loading { .. } | Ui::Installing { .. } => {}
                Ui::Playing { .. } => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        r._input.send(Input::Quit).await.unwrap();
        loop {
            match next(&mut r).await {
                Ui::InsertScreen { disc, .. } => {
                    assert_eq!(disc.expect("still in").title, "Test Game");
                    break;
                }
                Ui::CoreOutput { .. } | Ui::SafeToRemove | Ui::Saved { .. } => {}
                other => panic!("unexpected {other:?}"),
            }
        }

        // Taking the disc out ends it.
        r.media
            .send(MediaEvent::Removed {
                key: "/org/freedesktop/UDisks2/block_devices/sr0".into(),
            })
            .await
            .unwrap();
        assert!(matches!(
            next(&mut r).await,
            Ui::InsertScreen { disc: None, .. }
        ));
    }

    #[tokio::test]
    async fn a_game_that_quit_leaves_its_disc_on_the_home_screen() {
        let mut r = start();
        assert!(matches!(
            next(&mut r).await,
            Ui::InsertScreen { disc: None, .. }
        ));
        r.media
            .send(test_disc(&r._dir.path().join("disc")))
            .await
            .unwrap();
        loop {
            match next(&mut r).await {
                Ui::Loading { .. } | Ui::Installing { .. } => {}
                Ui::Playing { .. } => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        r._input.send(Input::Quit).await.unwrap();
        loop {
            match next(&mut r).await {
                Ui::InsertScreen { disc, .. } => {
                    assert_eq!(disc.expect("still in").title, "Test Game");
                    break;
                }
                Ui::CoreOutput { .. } | Ui::SafeToRemove | Ui::Saved { .. } => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        // It does not start again by itself; A does.
        r._input.send(Input::PlayDisc).await.unwrap();
        assert!(matches!(next(&mut r).await, Ui::Loading { .. }));
    }

    #[tokio::test]
    async fn a_format_0_disc_is_refused_with_its_reason() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        let m = game_disc(
            &r._dir.path().join("disc"),
            "format = 0\ntype = \"game\"\n",
            &[],
        );
        r.media.send(m).await.unwrap();
        assert!(
            matches!(next(&mut r).await, Ui::Problem { message } if message.contains("experimental format"))
        );
    }

    #[tokio::test]
    async fn a_disc_nothing_on_this_console_runs_says_what_it_offers() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        let manifest = format!("{HEAD}[[launch]]\nplatform = \"linux-aarch64\"\nexec = \"g\"\n");
        let m = game_disc(&r._dir.path().join("disc"), &manifest, &[("g", "")]);
        r.media.send(m).await.unwrap();
        loop {
            match next(&mut r).await {
                Ui::Loading { .. } => continue,
                Ui::Problem { message } => {
                    assert_eq!(
                        message,
                        "This console can't run this disc. It offers: Linux aarch64"
                    );
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn the_first_insert_installs_then_plays_and_the_second_starts_at_once() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        let root = r._dir.path().join("disc");
        let manifest = format!("{HEAD}{LINUX}");
        let script = "#!/bin/sh\nsleep 30\n";
        let m = game_disc(&root, &manifest, &[("run.sh", script)]);

        r.media.send(m.clone()).await.unwrap();
        let mut installing = false;
        loop {
            match next(&mut r).await {
                Ui::Loading { .. } => {}
                Ui::Installing { .. } => installing = true,
                Ui::Playing { title, .. } => {
                    assert_eq!(title, "Test Game");
                    break;
                }
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(installing, "the first insert shows the install");
        let installed = r._dir.path().join("data/installs/steam-413150");
        assert!(installed.join("install.toml").is_file());
        assert!(installed.join("game/run.sh").is_file());

        // Pulling the disc stops the game.
        let MediaEvent::Inserted(medium) = &m else {
            unreachable!()
        };
        r.media
            .send(MediaEvent::Removed {
                key: medium.key.clone(),
            })
            .await
            .unwrap();
        loop {
            match next(&mut r).await {
                Ui::InsertScreen { .. } => break,
                Ui::CoreOutput { .. } | Ui::SafeToRemove | Ui::Saved { .. } => {}
                other => panic!("unexpected {other:?}"),
            }
        }

        // The same disc again: no install this time.
        r.media.send(m).await.unwrap();
        loop {
            match next(&mut r).await {
                Ui::Loading { .. } => {}
                Ui::Installing { .. } => panic!("installed again"),
                Ui::Playing { .. } => break,
                other => panic!("unexpected {other:?}"),
            }
        }

        // Settings lists the install; deleting it works once the game is over.
        r._input.send(Input::OpenSettings).await.unwrap();
        let Ui::Settings { installs, .. } = next(&mut r).await else {
            panic!("settings expected")
        };
        assert_eq!(installs.len(), 1);
        assert_eq!(installs[0].title, "Test Game");
        r._input.send(Input::Quit).await.unwrap();
        loop {
            if matches!(next(&mut r).await, Ui::InsertScreen { .. }) {
                break;
            }
        }
        r._input
            .send(Input::DeleteInstall("steam-413150".into()))
            .await
            .unwrap();
        let Ui::Settings { installs, .. } = next(&mut r).await else {
            panic!("settings expected")
        };
        assert!(installs.is_empty());
    }

    /// Disc `n` of a two-disc game, as it is in the drive.
    fn set_disc(dir: &Path, n: u32, version: &str) -> Medium {
        let root = dir.join(format!("set{n}{version}"));
        let write = |p: &str, text: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        };
        let script = "#!/bin/sh\nsleep 30\n";
        match n {
            1 => write("parts/data/data.bin", "12345"),
            _ => write("parts/linux/run.sh", script),
        }
        let manifest = format!(
            "{HEAD}version = \"{version}\"\ndisc = [{n}, 2]\n{LINUX}\
             [[part]]\npath = \"parts/data\"\nsize = 5\ndisc = 1\n\
             [[part]]\npath = \"parts/linux\"\nsize = {}\ndisc = 2\n",
            script.len()
        );
        let MediaEvent::Inserted(m) = game_disc(&root, &manifest, &[]) else {
            unreachable!()
        };
        m
    }

    /// The next state that isn't the start or the progress of an install.
    async fn settled(r: &mut Running) -> Ui {
        loop {
            match next(r).await {
                Ui::Loading { .. } | Ui::Installing { .. } | Ui::CoreOutput { .. } => {}
                u => return u,
            }
        }
    }

    fn wanted(u: Ui) -> Option<[u32; 2]> {
        match u {
            Ui::InsertScreen { disc, .. } => disc.and_then(|d| d.wanted),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_set_asks_for_its_next_disc_and_then_plays_from_any() {
        let mut r = start();
        assert_eq!(wanted(next(&mut r).await), None);
        let dir = r._dir.path().to_path_buf();
        let (one, two) = (set_disc(&dir, 1, "a"), set_disc(&dir, 2, "a"));
        let other = set_disc(&dir, 2, "b");
        let insert = |m: &Medium| MediaEvent::Inserted(m.clone());
        let remove = |m: &Medium| MediaEvent::Removed { key: m.key.clone() };

        r.media.send(insert(&one)).await.unwrap();
        assert_eq!(wanted(settled(&mut r).await), Some([2, 2]));
        r.media.send(remove(&one)).await.unwrap();
        assert_eq!(
            wanted(settled(&mut r).await),
            Some([2, 2]),
            "still asked for"
        );
        // A disc of another build is refused, and the right one is still asked for.
        r.media.send(insert(&other)).await.unwrap();
        let Ui::Problem { message } = settled(&mut r).await else {
            panic!("another build is refused")
        };
        assert!(message.contains("another version"), "{message}");
        r.media.send(remove(&other)).await.unwrap();
        assert_eq!(wanted(settled(&mut r).await), Some([2, 2]));
        // Not now: the plain home screen. The disc goes on where the install was.
        r._input.send(Input::NotNow).await.unwrap();
        assert_eq!(wanted(settled(&mut r).await), None);
        r.media.send(insert(&two)).await.unwrap();
        assert!(matches!(settled(&mut r).await, Ui::Playing { .. }));
        r.media.send(remove(&two)).await.unwrap();
        while !matches!(next(&mut r).await, Ui::InsertScreen { .. }) {}

        // Either disc starts it now.
        r.media.send(insert(&one)).await.unwrap();
        loop {
            match next(&mut r).await {
                Ui::Playing { .. } => break,
                Ui::Installing { .. } => panic!("installed again"),
                _ => {}
            }
        }
    }

    /// Two drives: the next disc is already in, so nothing is asked.
    #[tokio::test]
    async fn the_next_disc_in_another_drive_goes_on_by_itself() {
        let mut r = start();
        assert_eq!(wanted(next(&mut r).await), None);
        let dir = r._dir.path().to_path_buf();
        let (one, mut two) = (set_disc(&dir, 1, "a"), set_disc(&dir, 2, "a"));
        two.key = "/org/freedesktop/UDisks2/block_devices/sr1".into();
        r.media.send(MediaEvent::Inserted(one)).await.unwrap();
        r.media.send(MediaEvent::Inserted(two)).await.unwrap();
        assert!(matches!(settled(&mut r).await, Ui::Playing { .. }));
    }

    // ---- Settings > Display ----

    fn mode(width: u32, height: u32, hz: u32) -> display::Mode {
        display::Mode { width, height, hz }
    }

    /// The data folder as the restart that applied `trial` leaves it.
    fn pending_trial(starts: u32) -> impl FnOnce(&Path) {
        move |data| {
            let t = display::Trial {
                previous: display::Setting::default(),
                trial: display::Setting {
                    mode: Some(mode(3840, 2160, 120)),
                    vrr: true,
                },
                starts,
            };
            display::save_setting(data, &t.trial).unwrap();
            display::save_trial(data, &t).unwrap();
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_display_mode_is_asked_about_and_kept_when_confirmed() {
        let mut r = start_ext(false, "", |_| Vec::new(), pending_trial(0), Vec::new());
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        let Ui::DisplayKeep { seconds, setting } = next(&mut r).await else {
            panic!("the question expected")
        };
        assert_eq!(seconds, display::KEEP_SECONDS);
        assert_eq!(setting.mode, Some(mode(3840, 2160, 120)));
        let data = r._dir.path().join("data");
        assert_eq!(display::load_trial(&data).unwrap().starts, 1);
        // The countdown runs.
        let Ui::DisplayKeep { seconds, .. } = next(&mut r).await else {
            panic!("a tick expected")
        };
        assert!(seconds < display::KEEP_SECONDS);
        r._input.send(Input::DisplayAnswer(true)).await.unwrap();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        assert!(display::load_trial(&data).is_none());
        assert!(display::load_setting(&data).vrr, "the new mode stays");
    }

    #[tokio::test(start_paused = true)]
    async fn an_unanswered_display_mode_goes_back_by_itself() {
        let mut r = start_ext(false, "", |_| Vec::new(), pending_trial(0), Vec::new());
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        // Nobody answers (nothing is visible): the countdown ends with the previous mode and a
        // restart of the session.
        loop {
            match next(&mut r).await {
                Ui::DisplayKeep { .. } => {}
                Ui::RestartSession => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        let data = r._dir.path().join("data");
        assert!(display::load_trial(&data).is_none());
        assert!(display::load_setting(&data).is_default());
        // The next start tells the player once.
        assert!(
            display::take_notice(&data)
                .unwrap()
                .contains("previous one is back")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_trial_that_was_never_answered_reverts_at_the_next_start() {
        // The console started once already with it pending (the screen stayed black and the
        // power was cycled): back at once, without asking again.
        let mut r = start_ext(false, "", |_| Vec::new(), pending_trial(1), Vec::new());
        let mut restart = false;
        while let Some(u) = r.ui.recv().await {
            match u {
                Ui::RestartSession => {
                    restart = true;
                    break;
                }
                Ui::DisplayKeep { .. } => panic!("asked again"),
                _ => {}
            }
        }
        assert!(restart);
        let data = r._dir.path().join("data");
        assert!(display::load_setting(&data).is_default());
        assert!(display::load_trial(&data).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn saying_no_goes_back_and_a_disc_in_waits_during_the_question() {
        let mut r = start_ext(
            false,
            "",
            |dir| {
                // A disc that is in at start-up must not start under the question.
                vec![game_disc(
                    &dir.join("disc"),
                    "novadisc = 1\nid = \"steam:413150\"\ntitle = \"Test Game\"\n[[launch]]\nplatform = \"linux-x86_64\"\nexec = \"run.sh\"\n",
                    &[("run.sh", "#!/bin/sh\nexit 0\n")],
                )]
            },
            pending_trial(0),
            Vec::new(),
        );
        loop {
            match next(&mut r).await {
                Ui::DisplayKeep { .. } => break,
                Ui::InsertScreen { .. } => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        r._input.send(Input::DisplayAnswer(false)).await.unwrap();
        assert_eq!(next(&mut r).await, Ui::RestartSession);
        let data = r._dir.path().join("data");
        assert!(display::load_setting(&data).is_default());
    }

    #[tokio::test(start_paused = true)]
    async fn applying_a_mode_stores_a_trial_and_restarts_the_session() {
        let modes = vec![mode(1920, 1080, 60), mode(3840, 2160, 120)];
        let mut r = start_ext(false, "", |_| Vec::new(), |_| {}, modes.clone());
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        r._input.send(Input::OpenDisplay).await.unwrap();
        let Ui::Display {
            modes: offered,
            can_change,
            setting,
        } = next(&mut r).await
        else {
            panic!("display expected")
        };
        assert_eq!(offered, modes);
        assert!(can_change && setting.is_default());
        // A mode the display doesn't have is refused.
        r._input
            .send(Input::ApplyDisplay {
                mode: Some(mode(1234, 567, 60)),
                vrr: false,
            })
            .await
            .unwrap();
        assert!(matches!(next(&mut r).await, Ui::Display { .. }));
        let data = r._dir.path().join("data");
        assert!(display::load_trial(&data).is_none());
        // One it has: stored as a trial, and the session restarts.
        r._input
            .send(Input::ApplyDisplay {
                mode: Some(mode(3840, 2160, 120)),
                vrr: true,
            })
            .await
            .unwrap();
        assert_eq!(next(&mut r).await, Ui::RestartSession);
        let t = display::load_trial(&data).unwrap();
        assert_eq!(t.starts, 0);
        assert!(t.previous.is_default());
        assert_eq!(display::load_setting(&data), t.trial);
        assert_eq!(
            std::fs::read_to_string(data.join(display::CONF_FILE)).unwrap(),
            "width=3840\nheight=2160\nrefresh=120\nvrr=1\n"
        );
    }

    // ---- the save manager's whole-drive list ----

    #[tokio::test(start_paused = true)]
    async fn a_usb_stick_is_offered_whole_with_its_contents() {
        let mut r = start();
        assert!(matches!(next(&mut r).await, Ui::InsertScreen { .. }));
        let stick = zircon_media::UsbDrive {
            key: "/org/freedesktop/UDisks2/drives/Stick".into(),
            block: "/org/freedesktop/UDisks2/block_devices/sdb".into(),
            children: vec!["/org/freedesktop/UDisks2/block_devices/sdb1".into()],
            device: "/dev/sdb".into(),
            model: "Acme Flash".into(),
            size_bytes: 8_000_000_000,
            contents: vec!["Bazzite (iso9660)".into()],
        };
        r.media
            .send(MediaEvent::UsbDrive(stick.clone()))
            .await
            .unwrap();
        // Media and input are separate channels: let the stick arrive before the input.
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        r._input.send(Input::OpenSaveManager).await.unwrap();
        let Ui::SaveManager { drives, .. } = next(&mut r).await else {
            panic!("save manager expected")
        };
        assert_eq!(drives.len(), 1);
        assert!(drives[0].whole && !drives[0].needs_format);
        assert_eq!(drives[0].model, "Acme Flash");
        assert_eq!(drives[0].contents, ["Bazzite (iso9660)"]);
        assert_eq!(drives[0].size_bytes, 8_000_000_000);
        // Pulled: gone from the list.
        r.media
            .send(MediaEvent::UsbDriveGone { key: stick.key })
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        r._input.send(Input::OpenSaveManager).await.unwrap();
        let Ui::SaveManager { drives, .. } = next(&mut r).await else {
            panic!("save manager expected")
        };
        assert!(drives.is_empty());
    }
}
