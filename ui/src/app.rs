//! The app: the screen state machine (which screen is up, what is stacked on it), the routing of
//! keys and gamepad actions to it, and the folding of the console's states into what it shows.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use iced::futures::SinkExt;
#[cfg(feature = "walk")]
use iced::widget::Space;
use iced::widget::{container, stack};
use iced::{Background, Border, Element, Length, Size, Subscription, Task, keyboard, window};
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;
use zircon_console::Ui;

use crate::console::{self, Event, Handle};
use crate::dock;
use crate::images::{self, Decoded, Images};
use crate::input_link;
use crate::motion::{self, Win};
use crate::overlay::{self, Dock, Effect};
use crate::screens::controls::Controls;
use crate::screens::firstrun::{FirstBoot, Installer};
use crate::screens::home::{Boot, Insert, Loading};
use crate::screens::saves::Saves;
use crate::screens::settings::{Display, Settings, Sound};
use crate::screens::simple::{CardOut, DisplayKeep, Storage, Updates};
use crate::screens::{Acts, Memory};
use crate::state::{Ctx, Disc, SettingsInfo, UpdatesInfo, jbool};
use crate::theme::Theme;
use crate::widgets::{self, Cx, El, txt};

#[derive(Debug)]
pub enum Message {
    /// The performance overlay's latest readings.
    Perf(Box<crate::perf::Reading>),
    /// A handheld's battery, volume or brightness changed ([`crate::handheld`]).
    Handheld,
    /// Something from outside the UI thread: the console, a gamepad, the input service.
    Event(Event),
    /// A key, as the navigation action it stands for.
    Nav(&'static str),
    /// A frame (only while something animates).
    Tick(Instant),
    Resized(Size),
    /// Some window changed size (only the main one counts).
    WindowResized(window::Id, Size),
    /// A picture decoded off-thread.
    Image(PathBuf, Option<Decoded>),
    /// What one read of a disc picture made (see [`images::make`]).
    Images(Vec<(PathBuf, Option<Decoded>)>),
    /// What the input service said, asked for off-thread.
    #[cfg_attr(feature = "walk", allow(dead_code))]
    Input(Box<InputSnapshot>),
    /// Nothing to do (a task that only had an effect).
    Nop,
    /// A window closed (the main one closing ends the app: this is a daemon).
    Closed(window::Id),
    /// The main window is open: ask for its size.
    MainOpened(window::Id),
    /// The overlay window is open.
    OverlayOpened(window::Id),
    /// The overlay's marking steps (see [`Overlay`]).
    OverlayStep,
    OverlayMarked(bool),
    /// The display's refresh rate, as the X server says it.
    Refresh(Option<u32>),
    /// A moment after a game started: its dock settings once more.
    DockReapply,
}

/// Which screen is up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// Nothing yet: the console hasn't said what to show first.
    Blank,
    Boot,
    Insert,
    Loading,
    Quitting,
    CardOut,
    Saves,
    Settings,
    Storage,
    Controls,
    Updates,
    Display,
    Sound,
    DisplayKeep,
    /// The game is running: the window steps aside.
    Playing,
    FirstBoot,
    Installer,
}

impl Screen {
    #[cfg(feature = "walk")]
    pub fn name(self) -> &'static str {
        match self {
            Screen::Blank => "blank",
            Screen::Boot => "boot",
            Screen::Insert => "insert",
            Screen::Loading => "loading",
            Screen::Quitting => "quitting",
            Screen::CardOut => "cardout",
            Screen::Saves => "saves",
            Screen::Settings => "settings",
            Screen::Storage => "storage",
            Screen::Controls => "controls",
            Screen::Updates => "updates",
            Screen::Display => "display",
            Screen::Sound => "sound",
            Screen::DisplayKeep => "displaykeep",
            Screen::Playing => "playing",
            Screen::FirstBoot => "firstboot",
            Screen::Installer => "installer",
        }
    }
}

/// A screen with its state.
pub enum Scene {
    None,
    Boot(Boot),
    Insert(Insert),
    Loading(Loading),
    CardOut(CardOut),
    Saves(Box<Saves>),
    Settings(Settings),
    Storage(Storage),
    Controls(Controls),
    Updates(Updates),
    Display(Display),
    Sound(Sound),
    DisplayKeep(DisplayKeep),
    FirstBoot(FirstBoot),
    Installer(Installer),
}

/// What the input service said (status, settings and the running game's layout).
#[derive(Debug)]
pub struct InputSnapshot {
    pub up: bool,
    pub pads: Vec<Value>,
    pub game: Option<String>,
    pub passthrough: bool,
    pub settings: Option<Value>,
    pub layout: Value,
}

/// How the app was started.
#[derive(Debug, Clone)]
pub struct Options {
    pub windowed: bool,
    pub appliance: bool,
    /// Play the boot animation.
    pub boot: bool,
    /// The console's data folder (the dock keeps its settings there).
    pub data_dir: PathBuf,
    /// The UI walker: no windows, no gamescope to talk to.
    pub walk: bool,
}

/// The title of the overlay window (gamescope is told which window to mark by it).
const OVERLAY_TITLE: &str = "Zircon overlay";

/// The overlay window's life. Under gamescope (`external`) it is a `STEAM_OVERLAY` window: gamescope
/// draws it over the game without giving it the focus, and it stays mapped
/// (marking needs the window to exist, and a window that came and went would take the focus for a
/// moment each time). Elsewhere it is an ordinary window shown only while there is something to
/// draw.
#[derive(Debug, Default)]
struct Overlay {
    id: Option<window::Id>,
    external: bool,
    /// 0: not up yet, 1: mapped once (to be marked), 2: unmapped, 3: mapped as the overlay.
    phase: u8,
    /// Under gamescope: whether the window is a layer of the picture now (its opacity is full).
    shown: bool,
}

/// Short notices ("Saved to Card A"), one at a time: on the home and loading screens low in the
/// middle, between the Play button and the menu pill, else at the top of the screen.
#[derive(Default)]
pub struct Toast {
    queue: VecDeque<String>,
    /// The notice up now and when it came up.
    current: Option<(String, Instant)>,
    /// The earliest the next one may come up.
    gap_until: Option<Instant>,
}

impl Toast {
    const SHOW_MS: f32 = 2600.0;
    const FADE_MS: f32 = 220.0;
    const GAP_MS: f32 = 300.0;

    pub fn show(&mut self, text: &str, now: Instant) {
        self.queue.push_back(text.to_string());
        self.step(now);
    }

    /// Moves on: the notice that ran out goes, the next comes up after the gap.
    pub fn step(&mut self, now: Instant) {
        if let Some(at) = self.current.as_ref().map(|c| c.1)
            && ms(now, at) >= Self::SHOW_MS + Self::FADE_MS
        {
            self.current = None;
            self.gap_until = Some(
                at + std::time::Duration::from_millis(
                    (Self::SHOW_MS + Self::FADE_MS + Self::GAP_MS) as u64,
                ),
            );
        }
        if self.current.is_none()
            && self.gap_until.is_none_or(|g| now >= g)
            && let Some(next) = self.queue.pop_front()
        {
            self.current = Some((next, now));
            self.gap_until = None;
        }
    }

    pub fn active(&self) -> bool {
        self.current.is_some() || !self.queue.is_empty()
    }

    #[cfg(feature = "walk")]
    pub fn shown_at(&self) -> Option<Instant> {
        self.current.as_ref().map(|c| c.1)
    }

    #[cfg(feature = "walk")]
    pub fn text(&self) -> Option<String> {
        self.current.as_ref().map(|c| c.0.clone())
    }

    /// The notice and its opacity.
    pub fn visible(&self, now: Instant) -> Option<(&str, f32)> {
        let (text, at) = self.current.as_ref()?;
        let t = ms(now, *at);
        let op = if t < Self::FADE_MS {
            t / Self::FADE_MS
        } else if t < Self::SHOW_MS {
            1.0
        } else {
            1.0 - (t - Self::SHOW_MS) / Self::FADE_MS
        };
        Some((text.as_str(), op.clamp(0.0, 1.0)))
    }
}

fn ms(now: Instant, at: Instant) -> f32 {
    now.saturating_duration_since(at).as_secs_f32() * 1000.0
}

pub struct App {
    pub handle: Handle,
    pub opts: Options,
    pub size: Size,
    pub now: Instant,
    epoch: Instant,
    /// When the last message that can change the picture came (view() learns of a change only
    /// when it draws it, so frames are asked for a moment after one).
    touched: Instant,
    pub ctx: Ctx,
    pub look: Theme,
    /// What the console says is up; screens opened on top of it (settings, save manager...) are in
    /// `stack`, and Back closes the top one. `None` until the console has said what to show first
    /// (its first state arrives once the media that were in at start-up are read): nothing is
    /// drawn before, so a disc that is in goes from the boot straight to its loading screen
    /// without the home screen flashing.
    base: Option<Screen>,
    stack: Vec<Screen>,
    /// The dock opened Controllers or the save manager and paused the game for it; leaving
    /// those screens resumes the game.
    paused_for_screens: bool,
    /// The game asks for a memory card before it is ready: the loading screen steps aside, so the
    /// question can be seen and answered.
    game_asks: bool,
    in_first_boot: bool,
    booting: bool,
    /// The backend has been told the insert screen is up (`ui-ready`: a new system proved itself).
    ready_sent: bool,
    /// A disc was read and its screen waits (on the "Reading the disc" screen) for its pictures,
    /// so that it arrives whole, not picture by picture; since when.
    art_wait: Option<(Instant, ArtWait)>,
    pub memory: Memory,
    pub scene: Scene,
    shown: Screen,
    fading: Option<(Scene, Instant)>,
    /// A game is starting and the loading screen is kept up over its first window.
    hold: Option<Hold>,
    /// A quit pinned the shell's window in gamescope: whatever the ending game still shows
    /// (a closing window, Wine's last words) stays under the quitting screen.
    quit_pin: bool,
    /// A game's end, the start's mirror: black comes up over the game, the game ends under it,
    /// and the next screen comes out of the black.
    quit_fade: Option<QuitFade>,
    /// Which way the screen change went: +1 deeper (the new one comes from the right), -1 back.
    fade_dir: f32,
    /// How many screens are open on top of the base one.
    depth: usize,
    pub imgs: Images,
    pub toast: Toast,
    /// The window is hidden so the game's gets the screen.
    hidden: bool,
    pub main_id: window::Id,
    overlay: Overlay,
    pub dock: Dock,
    /// The performance overlay's latest readings.
    perf: crate::perf::Reading,
    pub mouse_on: bool,
    /// The pointer in mouse mode, 0..1 across and down.
    pub pointer: (f32, f32),
    /// The app wants to end (Exit, a script's `exit`).
    pub quit: bool,
}

/// The cross-fade between two screens.
const FADE_MS: f32 = motion::SCREEN_MS;

/// Frames keep coming this long after a message (the time a new animation needs to be seen by
/// `view`, which is where keyed animations start).
const SETTLE_MS: f32 = 120.0;
/// What waits for a disc's pictures (see `App::art_wait`).
#[derive(Debug)]
enum ArtWait {
    /// The insert screen with the disc.
    Insert,
    /// The loading screen (the disc installs or starts at once): its title and pictures.
    Loading {
        title: String,
        art: Option<PathBuf>,
        label: Option<PathBuf>,
        backdrop: Option<PathBuf>,
    },
}

/// The longest a disc's screen waits for its pictures (read from the disc the first time, from
/// the cache after that): long, as the screen should come up whole; only a drive that can't read
/// them makes it come up without them (they fade in if they come later).
const ART_WAIT_MS: f32 = 10_000.0;

/// The loading screen kept on the screen while a game's first window comes up (see
/// `input_link::hold_screen`): until the game draws, then a short fade to black.
struct Hold {
    /// The console's "the game is up", kept back until the hold ends.
    playing: Option<(Ui, Instant)>,
    /// When the game's first swapchain was announced.
    drawing: Option<Instant>,
    /// When the fade to black began.
    out: Option<Instant>,
}

/// The main window's title.
const MAIN_TITLE: &str = "Zircon";
/// The game's own line (from gamescope's Vulkan layer inside it) that says its swapchain exists.
const DRAWING_LINE: &str = "[Gamescope WSI] Creating swapchain";
/// From that line until the fade: the first frames are still on their way.
const HOLD_SETTLE_MS: f32 = 350.0;
/// A game that never says so (no Vulkan) is shown this long after its window came up.
const HOLD_BLIND_MS: f32 = 3000.0;
/// The loading screen's fade to black before the game takes the screen.
const HOLD_OUT_MS: f32 = 260.0;

/// A black sheet over a whole window, `a` opaque.
fn black<'a>(a: f32) -> Element<'a, Message> {
    container(iced::widget::Space::new())
        .width(Length::Fill)
        .height(Length::Fill)
        .style(move |_| container::Style {
            background: Some(Background::Color(iced::Color {
                a,
                ..iced::Color::BLACK
            })),
            ..container::Style::default()
        })
        .into()
}

/// Where a game's end is (each step takes [`HOLD_OUT_MS`]).
#[derive(Clone, Copy)]
enum QuitFade {
    /// Black rises over the running game (drawn by the overlay).
    Out(Instant),
    /// Black on both windows while the game ends.
    Black,
    /// The next screen comes out of the black.
    In(Instant),
}

impl App {
    pub fn new(opts: Options, handle: Handle) -> (App, Task<Message>) {
        // The walker starts the app over and over: each time as the status file says.
        #[cfg(feature = "walk")]
        crate::handheld::forget();
        let now = Instant::now();
        let mut app = App {
            handle,
            size: Size::new(1280.0, 720.0),
            now,
            epoch: now,
            touched: now,
            ctx: Ctx::new(opts.appliance),
            look: Theme::new("dark", "white"),
            base: None,
            stack: Vec::new(),
            paused_for_screens: false,
            game_asks: false,
            in_first_boot: false,
            booting: opts.boot,
            ready_sent: false,
            art_wait: None,
            memory: Memory::default(),
            scene: Scene::None,
            shown: Screen::Blank,
            fading: None,
            hold: None,
            quit_pin: false,
            quit_fade: None,
            fade_dir: 1.0,
            depth: 0,
            imgs: Images::default(),
            toast: Toast::default(),
            hidden: false,
            main_id: window::Id::unique(),
            overlay: Overlay::default(),
            dock: Dock::new(),
            perf: crate::perf::Reading::default(),
            mouse_on: false,
            pointer: (0.5, 0.5),
            quit: false,
            opts,
        };
        app.sync_scene();
        (app, Task::none())
    }

    /// The app and the tasks that open its two windows: the main one (fullscreen unless
    /// `--windowed`) and the transparent overlay over it.
    pub fn boot(opts: Options, handle: Handle) -> (App, Task<Message>) {
        let (mut app, _) = App::new(opts, handle);
        let (main, open_main) = window::open(window::Settings {
            size: Size::new(1280.0, 720.0),
            fullscreen: !app.opts.windowed,
            ..window::Settings::default()
        });
        app.main_id = main;
        crate::frames::name_main(main);
        let external = input_link::overlay_mode() == "external";
        // Under gamescope the overlay lives from the start (it is marked once, then gamescope
        // shows it over the game). As a plain window it opens only while it has something to draw
        // (`sync_overlay`): a Wayland window can't be made invisible, and one left mapped over the
        // main window is a black screen wherever its transparency isn't honoured.
        let open_overlay = if external {
            let (ov, open) = window::open(Self::overlay_settings(Size::new(1280.0, 720.0)));
            app.overlay.id = Some(ov);
            open.map(Message::OverlayOpened)
        } else {
            Task::none()
        };
        app.overlay.external = external;
        let refresh = Task::perform(
            async {
                tokio::task::spawn_blocking(dock::refresh_rate)
                    .await
                    .ok()
                    .flatten()
            },
            Message::Refresh,
        );
        (
            app,
            Task::batch([open_main.map(Message::MainOpened), open_overlay, refresh]),
        )
    }

    /// The overlay window: transparent, undecorated, on top, covering the screen from its corner.
    fn overlay_settings(size: Size) -> window::Settings {
        window::Settings {
            size,
            position: window::Position::Specific(iced::Point::ORIGIN),
            decorations: false,
            transparent: true,
            resizable: false,
            level: window::Level::AlwaysOnTop,
            exit_on_close_request: false,
            ..window::Settings::default()
        }
    }

    pub fn title(&self, id: window::Id) -> String {
        if Some(id) == self.overlay.id {
            OVERLAY_TITLE.into()
        } else {
            MAIN_TITLE.into()
        }
    }

    // ---- which screen ----

    pub fn displayed(&self) -> Screen {
        if self.booting {
            Screen::Boot
        } else if let Some(top) = self.stack.last() {
            *top
        } else if self.game_asks && self.base == Some(Screen::Loading) {
            Screen::Playing
        } else {
            self.base.unwrap_or(Screen::Blank)
        }
    }

    fn make_scene(&mut self, s: Screen) -> Scene {
        let now = self.now;
        match s {
            Screen::Boot => Scene::Boot(Boot::open(now)),
            Screen::Insert => Scene::Insert(Insert::open(&mut self.memory, now)),
            Screen::Loading => Scene::Loading(Loading::open(&mut self.memory, now, false)),
            Screen::Quitting => Scene::Loading(Loading::open(&mut self.memory, now, true)),
            Screen::CardOut => Scene::CardOut(CardOut::default()),
            Screen::Saves => Scene::Saves(Box::default()),
            Screen::Settings => Scene::Settings(Settings::open(&self.memory, &self.ctx, now)),
            Screen::Storage => Scene::Storage(Storage::default()),
            Screen::Controls => Scene::Controls(Controls::default()),
            Screen::Updates => Scene::Updates(Updates::default()),
            Screen::Display => Scene::Display(Display::open(&self.ctx)),
            Screen::Sound => Scene::Sound(Sound::open(&self.ctx)),
            Screen::DisplayKeep => Scene::DisplayKeep(DisplayKeep::default()),
            Screen::FirstBoot => Scene::FirstBoot(FirstBoot::open(&self.ctx)),
            Screen::Installer => {
                let mut i = Installer::default();
                i.sync(&self.ctx);
                Scene::Installer(i)
            }
            Screen::Playing | Screen::Blank => Scene::None,
        }
    }

    /// A screen is made anew whenever it comes up, and fades in over the one it replaces.
    fn sync_scene(&mut self) {
        let want = self.displayed();
        if want == self.shown {
            return;
        }
        self.shown = want;
        self.fade_dir = if self.stack.len() < self.depth {
            -1.0
        } else {
            1.0
        };
        self.depth = self.stack.len();
        let new = self.make_scene(want);
        let old = std::mem::replace(&mut self.scene, new);
        // The speaker test belongs to its screen, however that is left (a disc may go in).
        if matches!(old, Scene::Sound(_)) && self.ctx.sound.testing.take().is_some() {
            self.handle.act("speaker-test", "stop");
        }
        self.fading = match (&old, &self.scene) {
            (Scene::None, _) => None,
            // A question over the game leaves the way a dialog does (the window stays up for it).
            (Scene::CardOut(_), Scene::None) => Some((old, self.now)),
            (_, Scene::None) => None,
            _ => Some((old, self.now)),
        };
    }

    fn push(&mut self, s: Screen) {
        self.stack.push(s);
    }

    fn pop(&mut self) {
        if self.stack.last() == Some(&Screen::Controls) {
            input_link::watch(None);
        }
        self.stack.pop();
        // The dock's full screens were the reason for the pause: back in the game, it goes on.
        if self.stack.is_empty() && self.paused_for_screens {
            self.paused_for_screens = false;
            self.handle.act("resume", "");
        }
    }

    // ---- update ----

    pub fn update(&mut self, message: Message) -> Task<Message> {
        self.now = Instant::now();
        if !matches!(message, Message::Tick(_) | Message::Nop | Message::Perf(_)) {
            self.touched = self.now;
        }
        let task = match message {
            // The drawing asks for the latest state itself.
            Message::Handheld => Task::none(),
            Message::Perf(r) => {
                // For tests (tests/perf-test.sh): what the overlay would show, one line each.
                if std::env::var_os("ZIRCON_PERF_LOG").is_some() {
                    console::log(&format!(
                        "perf: fps {:?} low1 {:?} ms {:?} cpu {:?} temp {:?} threads {} gpu {:?} temp {:?} vram {:?} mem {:?} output {:?} render {:?} game mem {:?} vram {:?}",
                        r.fps,
                        r.low1,
                        r.frame_ms,
                        r.cpu,
                        r.cpu_temp,
                        r.threads.len(),
                        r.gpu,
                        r.gpu_temp,
                        r.vram,
                        r.mem,
                        r.output,
                        r.render,
                        r.game_mem,
                        r.game_vram,
                    ));
                }
                self.take_reading(*r);
                Task::none()
            }
            Message::Event(Event::Ui(ui)) => self.apply_ui(*ui),
            Message::Event(Event::Nav(a)) => self.route(a, true),
            Message::Event(Event::Input(json)) => self.input_event(&json),
            Message::Nav(a) => self.route(a, false),
            Message::Tick(at) => {
                self.now = at.max(self.now);
                crate::frames::tick(self.now);
                self.step_art_wait();
                let held = self.step_hold();
                self.step_quit();
                Task::batch([held, self.tick()])
            }
            Message::Resized(s) => self.resized(s),
            Message::WindowResized(id, s) if id == self.main_id => self.resized(s),
            Message::WindowResized(..) => Task::none(),
            Message::Image(path, d) => {
                self.imgs.finish(&path, d);
                Task::none()
            }
            Message::Images(done) => self.images_done(done),
            Message::Input(snap) => self.apply_input(*snap),
            Message::Nop => Task::none(),
            Message::Closed(id) => {
                if id == self.main_id {
                    self.quit = true;
                }
                Task::none()
            }
            Message::MainOpened(id) => window::size(id).map(Message::Resized),
            Message::OverlayOpened(id) => self.overlay_opened(id),
            Message::OverlayStep => self.overlay_step(),
            Message::OverlayMarked(ok) => {
                console::log(&format!("overlay: external, marked: {ok}"));
                self.overlay.phase = 2;
                match self.overlay.id {
                    Some(id) => window::set_mode::<Message>(id, window::Mode::Hidden)
                        .chain(Self::step_after(60)),
                    None => Task::none(),
                }
            }
            Message::Refresh(r) => {
                if let Some(r) = r.filter(|r| *r > 0) {
                    self.dock.refresh = r;
                }
                Task::none()
            }
            Message::DockReapply => match self.ctx.input.game.clone() {
                Some(g) if self.base == Some(Screen::Playing) => self.apply_dock_settings(&g),
                _ => Task::none(),
            },
        };
        // The dock belongs to a running game.
        let mut extra = Vec::new();
        if self.dock.open && self.displayed() != Screen::Playing {
            extra.push(self.dock_effects(vec![Effect::Closed]));
        }
        let hide = self.sync_window();
        let overlay = self.sync_overlay();
        let mut tasks = vec![task, hide, overlay];
        tasks.extend(extra);
        if self.quit {
            tasks.push(iced::exit());
        }
        Task::batch(tasks)
    }

    /// The main window has this size now; the overlay covers the same screen.
    fn resized(&mut self, s: Size) -> Task<Message> {
        self.size = s;
        match self.overlay.id {
            Some(id) if !self.opts.walk => window::resize(id, s),
            _ => Task::none(),
        }
    }

    /// A new performance reading: frames are asked for only if it changes what the bar draws (a
    /// frozen game's numbers do not keep the overlay redrawing).
    fn take_reading(&mut self, r: crate::perf::Reading) {
        if r != self.perf {
            self.touched = self.now;
            self.perf = r;
        }
    }

    /// The overlay's next step after `ms` milliseconds.
    fn step_after(ms: u64) -> Task<Message> {
        Task::perform(
            async move { tokio::time::sleep(std::time::Duration::from_millis(ms)).await },
            |()| Message::OverlayStep,
        )
    }

    /// Housekeeping that follows the clock: toasts, the boot, the fade, a start that never went
    /// anywhere.
    /// Lets go of the screen and plays the kept-back "the game is up".
    fn end_hold(&mut self) -> Task<Message> {
        let Some(h) = self.hold.take() else {
            return Task::none();
        };
        let ok = input_link::hold_screen(MAIN_TITLE, false);
        console::log(&format!("hold: over, let go: {ok}"));
        match h.playing {
            Some((ui, _)) => self.apply_ui(ui),
            None => Task::none(),
        }
    }

    /// Moves a hold on: to its fade once the game draws (or has had its time), then to its end.
    fn step_hold(&mut self) -> Task<Message> {
        let now = self.now;
        let Some(h) = &mut self.hold else {
            return Task::none();
        };
        match (h.out, &h.playing) {
            (Some(at), _) if ms(now, at) >= HOLD_OUT_MS => self.end_hold(),
            (None, Some((_, up))) => {
                let drawn = h.drawing.is_some_and(|at| ms(now, at) >= HOLD_SETTLE_MS);
                if drawn || ms(now, *up) >= HOLD_BLIND_MS {
                    h.out = Some(now);
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    /// How black the screen is for a game's end, 0 to 1.
    fn quit_cover(&self) -> f32 {
        match self.quit_fade {
            None => 0.0,
            Some(QuitFade::Out(at)) => {
                motion::ease_out_cubic((ms(self.now, at) / HOLD_OUT_MS).clamp(0.0, 1.0))
            }
            Some(QuitFade::Black) => 1.0,
            Some(QuitFade::In(at)) => {
                1.0 - motion::ease_out_cubic((ms(self.now, at) / HOLD_OUT_MS).clamp(0.0, 1.0))
            }
        }
    }

    /// Runs before the window and overlay are brought in line (the end of every update).
    fn step_quit(&mut self) {
        match self.quit_fade {
            Some(QuitFade::Out(at)) if ms(self.now, at) >= HOLD_OUT_MS => {
                // Black now: our window takes the screen and the game ends under it.
                self.quit_fade = Some(QuitFade::Black);
                self.quit_pin = input_link::hold_screen(MAIN_TITLE, true);
                console::log(&format!("quit: black, screen kept: {}", self.quit_pin));
                self.base = Some(Screen::Quitting);
                self.stack.clear();
                self.handle.act("quit", "");
                if !self.quit_pin {
                    // Nothing to wait for a release from.
                    self.quit_fade = Some(QuitFade::In(self.now));
                }
            }
            Some(QuitFade::In(at)) if ms(self.now, at) >= HOLD_OUT_MS => self.quit_fade = None,
            _ => {}
        }
    }

    pub fn tick(&mut self) -> Task<Message> {
        self.toast.step(self.now);
        let fade_ms = if matches!(self.scene, Scene::None) {
            motion::PANE_OUT_MS
        } else {
            FADE_MS
        };
        if let Some((_, at)) = &self.fading
            && ms(self.now, *at) >= fade_ms
        {
            self.fading = None;
        }
        let mut out = Acts::new();
        let now = self.now;
        match &mut self.scene {
            Scene::Boot(b) if b.done(now) => crate::screens::act(&mut out, "boot-done", ""),
            Scene::Insert(i) => i.sync(&self.ctx, &mut self.memory, now),
            Scene::Installer(i) => i.tick(&self.ctx, now, &mut out),
            _ => {}
        }
        self.run(out)
    }

    fn run(&mut self, out: Acts) -> Task<Message> {
        let tasks: Vec<_> = out.into_iter().map(|(n, a)| self.act(&n, &a)).collect();
        Task::batch(tasks)
    }

    /// Hides the window while a game is playing (so the game's gets the screen and the focus),
    /// and shows it again otherwise.
    fn sync_window(&mut self) -> Task<Message> {
        if self.opts.walk {
            return Task::none();
        }
        // A question that leaves over the game keeps the window up until it is gone.
        let hide = self.displayed() == Screen::Playing && self.fading.is_none();
        if hide == self.hidden {
            return Task::none();
        }
        self.hidden = hide;
        let id = self.main_id;
        let mode = if hide {
            window::Mode::Hidden
        } else if self.opts.windowed {
            window::Mode::Windowed
        } else {
            window::Mode::Fullscreen
        };
        let set = window::set_mode::<Message>(id, mode);
        if hide {
            set
        } else {
            set.chain(window::gain_focus(id))
        }
    }

    // ---- the overlay window ----

    /// The overlay window exists: it takes no pointer input, has the size of the screen, and under
    /// gamescope starts its marking.
    fn overlay_opened(&mut self, id: window::Id) -> Task<Message> {
        self.overlay.id = Some(id);
        console::log(&format!(
            "overlay: mode {}",
            if self.overlay.external {
                "external"
            } else {
                "window"
            }
        ));
        let mut tasks = vec![
            window::enable_mouse_passthrough::<Message>(id),
            window::resize::<Message>(id, self.size),
        ];
        if self.overlay.external {
            self.overlay.phase = 1;
            tasks.push(self.screen_request());
            tasks.push(Self::step_after(400));
        }
        Task::batch(tasks)
    }

    /// Tells the input service how big the screen is (the pointer moves as fast sideways as up and
    /// down).
    fn screen_request(&self) -> Task<Message> {
        Self::input_request(
            json!({"cmd": "screen", "w": self.size.width as u32, "h": self.size.height as u32}),
        )
    }

    /// The window must be mapped before it can be marked, and mapped again afterwards: gamescope
    /// reads the mark when a window appears.
    fn overlay_step(&mut self) -> Task<Message> {
        let Some(id) = self.overlay.id else {
            return Task::none();
        };
        match self.overlay.phase {
            1 => Task::perform(
                async {
                    tokio::task::spawn_blocking(|| input_link::mark_overlay(OVERLAY_TITLE))
                        .await
                        .unwrap_or(false)
                },
                Message::OverlayMarked,
            ),
            2 => {
                self.overlay.phase = 3;
                window::set_mode(id, window::Mode::Windowed)
            }
            _ => Task::none(),
        }
    }

    /// The performance level that is on screen: the game's setting while it plays under gamescope.
    pub fn perf_level(&self) -> u8 {
        if self.dock.caps.gamescope && self.displayed() == Screen::Playing {
            self.dock.settings.perf
        } else {
            0
        }
    }

    /// Whether the overlay has anything to draw (mouse mode, the dock).
    fn overlay_wanted(&self) -> bool {
        self.mouse_on
            || self.dock.open
            || matches!(
                self.quit_fade,
                Some(QuitFade::Out(_)) | Some(QuitFade::Black)
            )
            || self.perf_level() > 0
            || motion::busy_in(Win::Overlay, self.now)
            || self
                .dock
                .closed_at
                .is_some_and(|at| ms(self.now, at) < motion::PANE_OUT_MS + 60.0)
    }

    /// Plain-window mode: the overlay window exists only while there is something to draw.
    fn sync_overlay(&mut self) -> Task<Message> {
        if self.opts.walk {
            return Task::none();
        }
        let want = self.overlay_wanted();
        if self.overlay.external {
            // Under gamescope the window stays; it is a layer only while it draws something.
            if self.overlay.phase == 3 && want != self.overlay.shown {
                self.overlay.shown = want;
                let ok = input_link::show_overlay(want);
                console::log(&format!("overlay: layer {want}, set: {ok}"));
            }
            return Task::none();
        }
        match (want, self.overlay.id) {
            (true, None) => {
                let (id, open) = window::open(Self::overlay_settings(self.size));
                self.overlay.id = Some(id);
                Task::batch([open.map(Message::OverlayOpened), self.screen_request()])
            }
            (false, Some(id)) => {
                self.overlay.id = None;
                window::close(id)
            }
            _ => Task::none(),
        }
    }

    // ---- the quick dock ----

    fn caps(&self) -> dock::Caps {
        if self.opts.walk {
            // The walker's stand-in stands for gamescope too (a marker file turns it off).
            let cage = self.opts.data_dir.join("walk-cage").exists();
            return dock::Caps { gamescope: !cage };
        }
        dock::caps(input_link::overlay_mode() == "external")
    }

    fn facts(&self) -> overlay::Facts<'_> {
        overlay::Facts {
            game: self.ctx.input.game.as_deref(),
            input_up: self.ctx.input.up,
            passthrough: self.ctx.input.passthrough,
            mouse: self.mouse_on,
            video: self.ctx.video,
            pads: self.ctx.pad_count(),
            nintendo: self.ctx.input.by_letter(),
            handheld: crate::handheld::now(),
        }
    }

    /// Loads a game's dock settings and applies them to gamescope.
    fn apply_dock_settings(&mut self, game: &str) -> Task<Message> {
        let s = dock::load(&self.opts.data_dir, game);
        self.dock.settings = s.clone();
        self.dock.caps = self.caps();
        self.run_dock_apply(s, None)
    }

    /// Applies `s` off the UI thread (X round trips, a file write), keeping it first when `keep`
    /// names the game.
    fn run_dock_apply(&self, s: dock::Settings, keep: Option<String>) -> Task<Message> {
        if self.opts.walk {
            if let Some(g) = keep {
                let _ = dock::save(&self.opts.data_dir, &g, &s);
            }
            return Task::none();
        }
        let (caps, refresh) = (self.dock.caps, self.dock.refresh);
        let data = self.opts.data_dir.clone();
        Task::perform(
            async move {
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(g) = keep
                        && let Err(e) = dock::save(&data, &g, &s)
                    {
                        console::log(&format!("dock: can't keep the settings: {e}"));
                    }
                    dock::apply(&s, caps, refresh, console::log);
                })
                .await;
            },
            |()| Message::Nop,
        )
    }

    fn dock_open(&mut self, slot: u8) -> Task<Message> {
        if self.displayed() != Screen::Playing || self.dock.open {
            return Task::none();
        }
        let settings = self
            .ctx
            .input
            .game
            .as_deref()
            .map(|g| dock::load(&self.opts.data_dir, g))
            .unwrap_or_default();
        let caps = self.caps();
        self.dock.open_for(slot, settings, caps, self.now);
        console::log("dock open");
        Task::batch([
            self.refresh_input(),
            Self::input_request(json!({"cmd": "dock", "open": true})),
        ])
    }

    fn dock_toggle(&mut self, slot: u8) -> Task<Message> {
        if self.dock.open {
            self.dock_effects(vec![Effect::Closed])
        } else {
            self.dock_open(slot)
        }
    }

    /// What the dock asked for.
    fn dock_effects(&mut self, effects: Vec<Effect>) -> Task<Message> {
        let mut tasks = Vec::new();
        for e in effects {
            match e {
                Effect::Closed => {
                    self.dock.close();
                    self.dock.closed_at = Some(self.now);
                    console::log("dock close");
                    tasks.push(Self::input_request(json!({"cmd": "dock", "open": false})));
                }
                Effect::Save(s) => {
                    console::log(&format!("dock: performance level {}", s.perf));
                    if let Some(g) = self.ctx.input.game.clone() {
                        tasks.push(self.run_dock_apply(s, Some(g)));
                    }
                }
                Effect::Mouse { slot, on } => {
                    // The walker's stand-in service doesn't say when mouse mode changed.
                    #[cfg(feature = "walk")]
                    {
                        self.mouse_on = on;
                    }
                    tasks.push(Self::input_request(
                        json!({"cmd": "mouse", "slot": slot, "on": on}),
                    ));
                }
                // The game is paused while these full screens are up; leaving them resumes it.
                Effect::Controls => {
                    self.paused_for_screens = true;
                    self.handle.act("menu", "");
                    tasks.push(self.act("open-controls", ""));
                }
                Effect::Saves => {
                    self.paused_for_screens = true;
                    self.handle.act("menu", "");
                    tasks.push(self.act("open-saves", ""));
                }
                Effect::Buttons => tasks.push(self.input_act("input-buttons", "")),
                Effect::Handheld { what, by } => crate::handheld::ask(what, by),
                Effect::Reset => tasks.push(self.act("reset", "")),
                Effect::Quit => tasks.push(self.act("quit", "")),
            }
        }
        Task::batch(tasks)
    }

    /// One request to the input service, off the UI thread (the walker has no runtime to wait on:
    /// its stand-in service answers at once).
    fn input_request(req: Value) -> Task<Message> {
        #[cfg(feature = "walk")]
        {
            input_link::request(&req.to_string());
            Task::none()
        }
        #[cfg(not(feature = "walk"))]
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || input_link::request(&req.to_string()))
                    .await
                    .ok()
            },
            |_| Message::Nop,
        )
    }

    /// Whether anything on screen is moving (frames are only asked for then).
    pub fn animating(&self) -> bool {
        let now = self.now;
        if self.fading.is_some()
            || self.art_wait.is_some()
            || self.quit_fade.is_some()
            || self.toast.active()
            || motion::busy(now)
            || widgets::pill_busy(now)
            || ms(now, self.touched) < SETTLE_MS
        {
            return true;
        }
        match &self.scene {
            Scene::None => false,
            Scene::FirstBoot(s) => s.animating(now),
            Scene::Installer(s) => s.animating(),
            Scene::Boot(_) | Scene::Loading(_) => true,
            Scene::Insert(i) => i.animating(now),
            Scene::CardOut(s) => s.list.animating(now),
            Scene::Saves(s) => s.animating(now),
            Scene::Settings(s) => s.animating(now),
            Scene::Storage(s) => s.list.animating(now),
            Scene::Controls(s) => s.animating(now),
            Scene::Updates(s) => s.list.animating(now),
            Scene::Display(s) => s.list.animating(now),
            Scene::Sound(s) => s.list.animating(now),
            Scene::DisplayKeep(s) => s.list.animating(now),
        }
    }

    // ---- the console's states ----

    fn want_image(&mut self, path: &Option<PathBuf>, max: u32) -> Task<Message> {
        let Some(p) = path else { return Task::none() };
        if !self.imgs.want(p) {
            return Task::none();
        }
        let p2 = p.clone();
        Task::perform(
            async move {
                let q = p2.clone();
                let d = tokio::task::spawn_blocking(move || images::decode(&q, max))
                    .await
                    .ok()
                    .flatten();
                (p2, d)
            },
            |(p, d)| Message::Image(p, d),
        )
    }

    /// A disc's pictures: the title, then the ground (the backdrop, or without one the label's
    /// blur), then the label. One file at a time, each read once (an optical drive reads slowly,
    /// and slower still when asked for two files at once), from the cache when it has them.
    fn want_disc_art(
        &mut self,
        art: &Option<PathBuf>,
        label: &Option<PathBuf>,
        backdrop: &Option<PathBuf>,
    ) -> Task<Message> {
        use images::Kind;
        let mut jobs = Vec::new();
        self.art_job(&mut jobs, art, &[Kind::Plain(images::ART_PX)]);
        if backdrop.is_some() {
            self.art_job(&mut jobs, backdrop, &[Kind::Backdrop]);
            self.art_job(&mut jobs, label, &[Kind::Label]);
        } else {
            self.art_job(&mut jobs, label, &[Kind::Blurred, Kind::Label]);
        }
        Self::run_art_jobs(jobs)
    }

    /// Adds the `kinds` of `path` not asked for yet to `jobs`.
    fn art_job(
        &mut self,
        jobs: &mut Vec<(PathBuf, Vec<images::Kind>)>,
        path: &Option<PathBuf>,
        kinds: &[images::Kind],
    ) {
        let Some(p) = path else { return };
        let ks: Vec<_> = kinds
            .iter()
            .copied()
            .filter(|k| self.imgs.want(&k.key(p)))
            .collect();
        if !ks.is_empty() {
            jobs.push((p.clone(), ks));
        }
    }

    fn run_art_jobs(jobs: Vec<(PathBuf, Vec<images::Kind>)>) -> Task<Message> {
        let mut t = Task::none();
        for (p, ks) in jobs {
            t = t.chain(Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || images::make(&p, &ks))
                        .await
                        .unwrap_or_default()
                },
                Message::Images,
            ));
        }
        t
    }

    /// Disc pictures are made: a backdrop that couldn't be read gives way to the label's blur,
    /// and a disc screen waiting for its pictures may come up.
    pub(crate) fn images_done(&mut self, done: Vec<(PathBuf, Option<Decoded>)>) -> Task<Message> {
        let mut no_backdrop = false;
        for (p, d) in done {
            no_backdrop |= d.is_none() && p.to_string_lossy().ends_with("#soft");
            self.imgs.finish(&p, d);
        }
        let mut jobs = Vec::new();
        if no_backdrop {
            let labels = [
                self.ctx.disc.as_ref().and_then(|d| d.label.clone()),
                self.ctx.label.clone(),
            ];
            for l in labels {
                self.art_job(&mut jobs, &l, &[images::Kind::Blurred]);
            }
        }
        self.step_art_wait();
        Self::run_art_jobs(jobs)
    }

    /// Whether the disc that is in has its title and ground (or they couldn't be read).
    fn disc_art_ready(&self) -> bool {
        let (art, label, backdrop) = match &self.art_wait {
            Some((
                _,
                ArtWait::Loading {
                    art,
                    label,
                    backdrop,
                    ..
                },
            )) => (art, label, backdrop),
            _ => match &self.ctx.disc {
                Some(d) => (&d.art, &d.label, &d.backdrop),
                None => return true,
            },
        };
        let pending = |k: Option<PathBuf>| k.is_some_and(|k| self.imgs.pending(&k));
        !pending(art.clone())
            && !pending(backdrop.as_deref().map(images::backdrop_key))
            && !pending(label.as_deref().map(images::blur_key))
    }

    /// The disc screen comes up once its pictures are ready, or after `ART_WAIT_MS` without
    /// them (they then fade in as they arrive).
    fn step_art_wait(&mut self) {
        let Some((at, _)) = &self.art_wait else {
            return;
        };
        if !self.disc_art_ready() && ms(self.now, *at) < ART_WAIT_MS {
            return;
        }
        self.step_art_wait_now();
        self.sync_scene();
    }

    /// The waiting disc screen comes up now.
    fn step_art_wait_now(&mut self) {
        match self.art_wait.take().map(|(_, w)| w) {
            Some(ArtWait::Loading {
                title,
                art,
                label,
                backdrop,
            }) => {
                self.ctx.reading = false;
                self.ctx.title = title;
                self.ctx.art = art;
                self.ctx.label = label;
                self.ctx.backdrop = backdrop;
            }
            _ => self.show_insert(),
        }
    }

    /// The insert screen (with the disc that is in, if one is) becomes the screen.
    fn show_insert(&mut self) {
        self.ctx.reading = false;
        if self.base != Some(Screen::Insert) {
            self.stack.clear();
        }
        self.base = Some(Screen::Insert);
        self.game_asks = false;
    }

    fn set_look(&mut self) {
        #[cfg(feature = "walk")]
        {
            // The walker pictures the look it was asked for, whatever the stand-in console says.
            if let Some((_, accent)) = std::env::var("ZIRCON_WALK_LOOK").ok().and_then(|l| {
                l.split_once(':')
                    .map(|(a, b)| (a.to_string(), b.to_string()))
            }) {
                self.look = Theme::new(&self.ctx.settings.appearance, &accent);
                return;
            }
        }
        self.look = Theme::new(&self.ctx.settings.appearance, &self.ctx.settings.accent);
    }

    pub fn apply_ui(&mut self, ui: Ui) -> Task<Message> {
        if self.hold.is_some() {
            match &ui {
                Ui::CoreOutput { line } => {
                    if line.contains(DRAWING_LINE)
                        && let Some(h) = &mut self.hold
                        && h.drawing.is_none()
                    {
                        h.drawing = Some(self.now);
                    }
                }
                Ui::Playing { .. } => {
                    if let Some(h) = &mut self.hold {
                        h.playing = Some((ui, self.now));
                    }
                    return Task::none();
                }
                Ui::Log { .. } | Ui::Card { .. } | Ui::Loading { .. } | Ui::Installing { .. } => {}
                // Anything else ends the start as it was going: the screen is let go at once.
                _ => {
                    let held = self.end_hold();
                    return Task::batch([held, self.apply_ui(ui)]);
                }
            }
        }
        if self.quit_pin
            && !matches!(
                ui,
                Ui::CoreOutput { .. }
                    | Ui::Log { .. }
                    | Ui::Card { .. }
                    | Ui::Info { .. }
                    | Ui::Problem { .. }
            )
        {
            // The game is gone (the next screen is here): nothing left to keep under.
            self.quit_pin = false;
            let ok = input_link::hold_screen(MAIN_TITLE, false);
            console::log(&format!("quit: screen let go: {ok}"));
            if self.quit_fade.is_some() {
                self.quit_fade = Some(QuitFade::In(self.now));
            }
        }
        let now = self.now;
        let mut tasks: Vec<Task<Message>> = Vec::new();
        if !matches!(
            ui,
            Ui::InsertScreen { .. }
                | Ui::Card { .. }
                | Ui::Log { .. }
                | Ui::CoreOutput { .. }
                | Ui::Info { .. }
                | Ui::Installing { .. }
        ) {
            // Something else took over before the disc's screen came up.
            self.art_wait = None;
        }
        if !self.ready_sent && !self.opts.walk && proves_the_system(&ui) {
            self.ready_sent = true;
            self.handle.act("ui-ready", "");
        }
        match ui {
            Ui::InsertScreen { card, disc, look } => {
                self.ctx.settings.appearance = look.appearance;
                self.ctx.settings.accent = look.accent;
                self.set_look();
                // While the first-boot screens are up, the insert screen waits for their end.
                if self.in_first_boot && self.base == Some(Screen::FirstBoot) {
                    self.ctx.card = card;
                } else {
                    // Just read from the drive: the "Reading the disc" screen stays up until
                    // the disc's pictures are ready, then its screen comes in whole.
                    let wait = disc.is_some()
                        && self.ctx.reading
                        && self.base == Some(Screen::Loading)
                        && self.stack.is_empty();
                    self.ctx.card = card;
                    self.ctx.disc = disc.map(|d| Disc {
                        title: d.title,
                        art: d.art.map(PathBuf::from),
                        label: d.label.map(PathBuf::from),
                        backdrop: d.backdrop.map(PathBuf::from),
                        wanted: d.wanted,
                    });
                    self.ctx.problem.clear();
                    let art = self.ctx.disc.as_ref().and_then(|d| d.art.clone());
                    let label = self.ctx.disc.as_ref().and_then(|d| d.label.clone());
                    let backdrop = self.ctx.disc.as_ref().and_then(|d| d.backdrop.clone());
                    tasks.push(self.want_disc_art(&art, &label, &backdrop));
                    if wait && !self.disc_art_ready() {
                        self.art_wait = Some((now, ArtWait::Insert));
                    } else {
                        self.art_wait = None;
                        self.show_insert();
                    }
                }
            }
            Ui::Card { card } => self.ctx.card = card,
            Ui::FirstBoot { outputs, links } => {
                self.ctx.first_boot = crate::state::FirstBootInfo { outputs, links };
                if self.base != Some(Screen::FirstBoot) {
                    self.in_first_boot = true;
                    self.base = Some(Screen::FirstBoot);
                    self.stack.clear();
                }
            }
            Ui::Installer(view) => {
                self.ctx.installer = Some(view);
                if self.base != Some(Screen::Installer) {
                    self.base = Some(Screen::Installer);
                    self.stack.clear();
                }
            }
            Ui::Reading => {
                self.ctx.title.clear();
                self.ctx.art = None;
                self.ctx.label = None;
                self.ctx.backdrop = None;
                self.ctx.problem.clear();
                self.ctx.reading = true;
                self.base = Some(Screen::Loading);
                self.stack.clear();
            }
            Ui::Installing { title, done, total } => {
                match &mut self.art_wait {
                    // The disc's screen isn't up yet: its title comes with its pictures.
                    Some((_, ArtWait::Loading { title: t, .. })) => *t = title,
                    _ => self.ctx.title = title,
                }
                self.ctx.installing = Some((done, total));
            }
            Ui::Loading {
                title,
                art,
                label,
                backdrop,
            } => {
                // Just read from the drive: "Reading the disc" stays up until the disc's
                // pictures are ready, then its title and pictures come in together.
                let wait = self.ctx.reading && self.base == Some(Screen::Loading);
                let (art, label, backdrop) = (
                    art.map(PathBuf::from),
                    label.map(PathBuf::from),
                    backdrop.map(PathBuf::from),
                );
                tasks.push(self.want_disc_art(&art, &label, &backdrop));
                self.ctx.installing = None;
                self.ctx.problem.clear();
                self.art_wait = Some((
                    now,
                    ArtWait::Loading {
                        title,
                        art,
                        label,
                        backdrop,
                    },
                ));
                if !wait || self.disc_art_ready() {
                    self.step_art_wait_now();
                }
                self.base = Some(Screen::Loading);
                self.stack.clear();
                if self.hold.is_none() && !self.opts.walk && input_link::under_gamescope() {
                    let ok = input_link::hold_screen(MAIN_TITLE, true);
                    console::log(&format!("hold: loading screen kept up, set: {ok}"));
                    if !ok {
                        let _ = input_link::hold_screen(MAIN_TITLE, false);
                    }
                    self.hold = ok.then_some(Hold {
                        playing: None,
                        drawing: None,
                        out: None,
                    });
                }
            }
            Ui::Problem { message } => {
                self.ctx.installing = None;
                self.ctx.reading = false;
                self.ctx.problem = message;
                self.ctx.disc = None;
                self.base = Some(Screen::Insert);
                self.stack.clear();
                self.game_asks = false;
            }
            Ui::Playing {
                title,
                saves_to,
                video,
            } => {
                self.ctx.installing = None;
                self.ctx.title = title;
                self.ctx.saves_to = saves_to;
                self.ctx.video = video;
                self.ctx.reading = false;
                self.base = Some(Screen::Playing);
                // The game's window exists now (the settings were first applied when the game was
                // announced, before it): apply them again, and once more a moment later, so
                // gamescope has them whatever order its window handling ran in.
                if let Some(g) = self.ctx.input.game.clone() {
                    tasks.push(self.apply_dock_settings(&g));
                    tasks.push(Task::perform(
                        async { tokio::time::sleep(std::time::Duration::from_millis(2500)).await },
                        |()| Message::DockReapply,
                    ));
                }
            }
            // Paused for the dock's full screens or for sleep: there is no pause menu. The
            // screens cover the game; a sleeping console shows the game as it stopped.
            Ui::Paused => {}
            Ui::Resumed => {
                self.paused_for_screens = false;
                self.base = Some(Screen::Playing);
                self.stack.clear();
            }
            Ui::CardRemoved { card, slot } => {
                self.ctx.removed_card = (card, slot);
                self.paused_for_screens = false;
                self.base = Some(Screen::CardOut);
                self.stack.clear();
            }
            // A card is back (or internal memory was chosen): the question is answered and
            // the game goes on.
            Ui::CanResume => self.handle.act("resume", ""),
            Ui::Saved { to } => {
                self.ctx.notice.clear();
                self.toast.show(&format!("Saved to {to}"), now);
            }
            Ui::SavesWaiting { message } => {
                self.toast.show(&message, now);
                self.ctx.notice = message;
            }
            // Nothing to say: saves are written before a game is gone (the notice above).
            Ui::SafeToRemove => {}
            Ui::Info { message } => self.toast.show(&message, now),
            Ui::GameAsks => self.game_asks = true,
            Ui::SaveManager { places, drives } => {
                let mut icons = Vec::new();
                for p in &places {
                    for s in &p.saves {
                        if !s.icon.is_empty() {
                            icons.push(Some(PathBuf::from(&s.icon)));
                        }
                    }
                }
                self.ctx.places = places;
                self.ctx.drives = drives;
                self.ctx.loading_saves = false;
                for i in icons {
                    tasks.push(self.want_image(&i, images::ICON_PX));
                }
            }
            Ui::Settings {
                updates,
                appearance,
                accent,
                startup_disc,
                internal_saves,
                timezone,
                language,
                languages,
                installs,
                update_source,
                debug,
                update_pin,
            } => {
                self.ctx.settings = SettingsInfo {
                    updates,
                    appearance,
                    accent,
                    startup_disc,
                    internal_saves,
                    timezone,
                    language,
                    languages,
                    installs,
                    update_source,
                    debug,
                    update_pin,
                };
                self.set_look();
            }
            Ui::Display {
                modes,
                setting,
                can_change,
            } => {
                self.ctx.display = crate::state::DisplayInfo {
                    modes,
                    setting,
                    can_change,
                };
            }
            Ui::DisplayKeep { seconds, setting } => {
                self.ctx.display_keep = (seconds, setting);
                if self.base != Some(Screen::DisplayKeep) {
                    self.base = Some(Screen::DisplayKeep);
                    self.stack.clear();
                }
            }
            Ui::RestartSession => {
                // gamescope picks the display mode when it starts: leave, and the session service
                // starts everything again.
                self.quit = true;
            }
            Ui::Sound {
                volume,
                muted,
                channels,
                channel,
            } => {
                self.ctx.sound = crate::state::SoundInfo {
                    volume,
                    muted,
                    channels,
                    channel,
                    testing: self.ctx.sound.testing.take(),
                };
            }
            Ui::SpeakerTest { speaker } => self.ctx.sound.testing = speaker,
            Ui::Log { .. } | Ui::CoreOutput { .. } => {}
            Ui::UpdateAsk {
                question,
                details,
                warning,
                yes,
                no,
            } => {
                self.ctx.updates = UpdatesInfo::Ask {
                    question,
                    details,
                    warning,
                    yes,
                    no,
                };
                self.base = Some(Screen::Updates);
                self.stack.clear();
            }
            Ui::PinAsk { title, notice } => {
                self.ctx.updates = UpdatesInfo::Pin { title, notice };
                // Over an update question the screen is already up; from Settings it opens over
                // them (`Ui::PinClosed` takes it away).
                if self.base != Some(Screen::Updates) && self.stack.last() != Some(&Screen::Updates)
                {
                    self.push(Screen::Updates);
                }
            }
            Ui::PinClosed => {
                if self.stack.last() == Some(&Screen::Updates) {
                    self.pop();
                }
            }
            Ui::Updating {
                item,
                done,
                total,
                step,
                fraction,
            } => {
                self.ctx.updates = UpdatesInfo::Installing {
                    item,
                    done,
                    total,
                    step,
                    fraction,
                };
                self.base = Some(Screen::Updates);
                self.stack.clear();
            }
        }
        // Screens that read the state they were made from keep up with it.
        match &mut self.scene {
            Scene::Storage(s) => s.sync(&self.ctx),
            Scene::Display(s) => s.sync(&self.ctx),
            Scene::Sound(s) => s.sync(&self.ctx),
            Scene::Saves(s) => s.sync(&self.ctx),
            Scene::FirstBoot(s) => s.sync(&self.ctx),
            Scene::Installer(s) => s.sync(&self.ctx),
            _ => {}
        }
        self.sync_scene();
        Task::batch(tasks)
    }

    // ---- keys ----

    pub fn route(&mut self, action: &'static str, from_pad: bool) -> Task<Message> {
        self.ctx.from_pad = from_pad;
        if action == "exit" {
            self.quit = true;
            return Task::none();
        }
        if self.displayed() == Screen::Playing {
            // While a game has the screen the quick dock (opened by Guide or Back + Start) is all
            // that listens.
            if self.dock.open {
                let now = self.now;
                let fx = {
                    let f = overlay::Facts {
                        game: self.ctx.input.game.as_deref(),
                        input_up: self.ctx.input.up,
                        passthrough: self.ctx.input.passthrough,
                        mouse: self.mouse_on,
                        video: self.ctx.video,
                        pads: self.ctx.pad_count(),
                        nintendo: self.ctx.input.by_letter(),
                        handheld: crate::handheld::now(),
                    };
                    self.dock.nav(action, &f, now)
                };
                return self.dock_effects(fx);
            } else if action == "combo" {
                return self.dock_open(0);
            }
            return Task::none();
        }
        if action == "combo" {
            return Task::none();
        }
        // A's release is for the installer's "hold A" only.
        if action == "accept-up" && self.displayed() != Screen::Installer {
            return Task::none();
        }
        let out = self.nav(action);
        let t = self.run(out);
        self.sync_scene();
        t
    }

    /// What a key does on the screen that is up.
    pub fn nav(&mut self, action: &str) -> Acts {
        let (now, c) = (self.now, &self.ctx);
        let mut out = Acts::new();
        match &mut self.scene {
            Scene::Boot(_) => crate::screens::act(&mut out, "boot-done", ""),
            Scene::Insert(s) => s.nav(c, &mut self.memory, now, action, &mut out),
            Scene::CardOut(s) => s.nav(c, now, action, &mut out),
            Scene::Saves(s) => s.nav(c, now, action, &mut out),
            Scene::Settings(s) => s.nav(c, &mut self.memory, now, action, &mut out),
            Scene::Storage(s) => s.nav(c, now, action, &mut out),
            Scene::Controls(s) => s.nav(c, now, action, &mut out),
            Scene::Updates(s) => s.nav(c, now, action, &mut out),
            Scene::Display(s) => s.nav(c, now, action, &mut out),
            Scene::Sound(s) => s.nav(c, now, action, &mut out),
            Scene::DisplayKeep(s) => s.nav(now, action, &mut out),
            Scene::FirstBoot(s) => s.nav(c, now, action, &mut out),
            Scene::Installer(s) => s.nav(c, action, now, &mut out),
            Scene::None | Scene::Loading(_) => {}
        }
        out
    }

    /// What a screen's choice does (the shell's `act`).
    pub fn act(&mut self, name: &str, arg: &str) -> Task<Message> {
        self.ctx.last_act = name.to_string();
        match name {
            "boot-done" => self.booting = false,
            "first-boot-done" => {
                self.in_first_boot = false;
                self.handle.act(name, arg);
            }
            "open-saves" => {
                self.ctx.loading_saves = true;
                self.push(Screen::Saves);
                self.handle.act("saves", "");
            }
            "open-settings" => {
                self.push(Screen::Settings);
                self.handle.act("settings", "");
            }
            "open-controls" => {
                self.push(Screen::Controls);
                return self.refresh_input();
            }
            "open-storage" => self.push(Screen::Storage),
            "open-display" => {
                self.push(Screen::Display);
                self.handle.act("display", "");
            }
            "open-sound" => {
                self.push(Screen::Sound);
                self.handle.act("sound", "");
            }
            "close" => self.pop(),
            "reset" => {
                self.handle.act("reset", "");
                self.base = Some(Screen::Playing);
                self.stack.clear();
            }
            "quit" => {
                if self.quit_fade.is_some() {
                    // Already on its way out.
                } else if !self.opts.walk && self.overlay.external && self.overlay.phase == 3 {
                    // Under gamescope: to black first (the overlay draws it), then the game ends.
                    self.quit_fade = Some(QuitFade::Out(self.now));
                } else {
                    self.base = Some(Screen::Quitting);
                    self.stack.clear();
                    self.handle.act("quit", "");
                }
            }
            "poweroff" => {
                self.handle.act("poweroff", "");
                if !self.ctx.appliance {
                    self.quit = true;
                }
            }
            "restart" => self.handle.act("restart", ""),
            n if n.starts_with("input-") => return self.input_act(n, arg),
            _ => self.handle.act(name, arg),
        }
        self.sync_scene();
        Task::none()
    }

    // ---- the input service ----

    fn refresh_input(&mut self) -> Task<Message> {
        #[cfg(feature = "walk")]
        {
            let snap = fetch_input();
            self.apply_input(snap)
        }
        #[cfg(not(feature = "walk"))]
        Task::perform(
            async { tokio::task::spawn_blocking(fetch_input).await.ok() },
            |s| match s {
                Some(s) => Message::Input(Box::new(s)),
                None => Message::Nop,
            },
        )
    }

    /// The input service's state came in; a game running has dock settings to apply.
    fn apply_input(&mut self, s: InputSnapshot) -> Task<Message> {
        let game = s.game.clone();
        let up = s.up;
        self.apply_input_state(s);
        crate::gamepad::by_letter(self.ctx.input.by_letter());
        if !up {
            self.mouse_on = false;
        }
        match game {
            Some(g) => self.apply_dock_settings(&g),
            None => Task::none(),
        }
    }

    fn apply_input_state(&mut self, s: InputSnapshot) {
        let i = &mut self.ctx.input;
        i.up = s.up;
        i.pads = s.pads;
        i.game = s.game;
        i.passthrough = s.passthrough;
        if let Some(st) = s.settings {
            i.settings = st;
        }
        i.layout = s.layout;
        if !s.up {
            i.state = None;
        }
    }

    fn input_event(&mut self, text: &str) -> Task<Message> {
        let Ok(e) = serde_json::from_str::<Value>(text) else {
            return Task::none();
        };
        match e.get("event").and_then(Value::as_str).unwrap_or_default() {
            "link" => {
                if jbool(&e, "up") {
                    return self.refresh_input();
                }
                let i = &mut self.ctx.input;
                i.up = false;
                i.pads.clear();
                i.game = None;
                i.state = None;
                self.mouse_on = false;
            }
            "mouse" => self.mouse_on = jbool(&e, "on"),
            "pointer" => {
                self.pointer = (
                    crate::state::jf(&e, "x").clamp(0.0, 1.0),
                    crate::state::jf(&e, "y").clamp(0.0, 1.0),
                );
            }
            "dock" => {
                let slot = e.get("slot").and_then(Value::as_u64).unwrap_or(0);
                return self.dock_toggle(u8::try_from(slot).unwrap_or(0));
            }
            "pads" => {
                self.ctx.input.pads = e
                    .get("pads")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
            }
            "game" => {
                self.ctx.input.game = e.get("id").and_then(Value::as_str).map(str::to_string);
                self.ctx.input.passthrough = jbool(&e, "passthrough");
                let mut tasks = vec![self.refresh_input()];
                if self.ctx.input.game.is_none() && self.dock.open {
                    tasks.push(self.dock_effects(vec![Effect::Closed]));
                }
                return Task::batch(tasks);
            }
            "state" => self.ctx.input.state = Some(e),
            _ => {}
        }
        Task::none()
    }

    /// The Controllers screens' changes (`input-*`): to the service, and what it now says.
    fn input_act(&mut self, name: &str, arg: &str) -> Task<Message> {
        let sent = self.input_send(name, arg);
        crate::gamepad::by_letter(self.ctx.input.by_letter());
        sent
    }

    fn input_send(&mut self, name: &str, arg: &str) -> Task<Message> {
        // Counted like the console's actions (the walker tells a key that did something by it).
        crate::console::ACTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let parse = || serde_json::from_str::<Value>(arg).unwrap_or_default();
        let send = Self::input_request;
        match name {
            "input-settings" => {
                let patch = parse();
                if let (Some(cur), Some(p)) =
                    (self.ctx.input.settings.as_object_mut(), patch.as_object())
                {
                    for (k, v) in p {
                        cur.insert(k.clone(), v.clone());
                    }
                }
                return send(json!({"cmd": "set_settings", "settings": self.ctx.input.settings}));
            }
            "input-swap" => {
                let v = parse();
                let req = json!({"cmd": "swap_players", "a": v["a"], "b": v["b"]});
                let swap = send(req);
                return Task::batch([swap.chain(self.refresh_input())]);
            }
            "input-layout" => {
                let layout = parse();
                self.ctx.input.layout = layout.clone();
                if let Some(game) = self.ctx.input.game.clone() {
                    return send(json!({"cmd": "set_layout", "game": game, "layout": layout}));
                }
            }
            // The running game gets the other button layout; the global one isn't kept twice.
            "input-buttons" => {
                let on = !self.ctx.input.by_letter();
                let global = jbool(&self.ctx.input.settings, "nintendo_layout");
                if !self.ctx.input.layout.is_object() {
                    self.ctx.input.layout = json!({});
                }
                if let Some(l) = self.ctx.input.layout.as_object_mut() {
                    if on == global {
                        l.remove("nintendo");
                    } else {
                        l.insert("nintendo".into(), json!(on));
                    }
                }
                if let Some(game) = self.ctx.input.game.clone() {
                    let layout = self.ctx.input.layout.clone();
                    return send(json!({"cmd": "set_layout", "game": game, "layout": layout}));
                }
            }
            "input-reset-layout" => {
                self.ctx.input.layout = json!({"remap": {}, "passthrough": false});
                if let Some(game) = self.ctx.input.game.clone() {
                    return send(json!({"cmd": "reset_layout", "game": game}));
                }
            }
            "input-watch" => {
                let slot = arg
                    .parse::<i64>()
                    .ok()
                    .and_then(|s| usize::try_from(s).ok());
                input_link::watch(slot);
                if slot.is_none() {
                    self.ctx.input.state = None;
                }
            }
            _ => {}
        }
        Task::none()
    }

    // ---- drawing ----

    fn cx(&self, id: u32, look: Theme) -> Cx {
        Cx {
            u: self.size.height / 1080.0,
            w: self.size.width,
            h: self.size.height,
            bg_id: id,
            look,
            now: self.now,
            epoch: self.epoch,
            win: Win::Main,
            shift: 0.0,
            pop: 1.0,
            content_fade: 1.0,
        }
    }

    /// The first-boot and installer screens are always dark with the white accent: they come before
    /// any choice exists.
    fn fixed_cx(&self, cx: &Cx) -> Cx {
        let fade = cx.look.fade;
        Cx {
            look: Theme::new("dark", "white").faded(fade),
            ..*cx
        }
    }

    fn scene_view<'a>(&self, scene: &Scene, cx: &Cx) -> El<'a> {
        let c = &self.ctx;
        match scene {
            Scene::None => crate::widgets::layers(vec![]),
            Scene::Boot(s) => s.view(cx, c),
            Scene::Insert(s) => {
                let cx = Cx {
                    u: cx.u * crate::handheld::scale(crate::handheld::HOME_SCALE),
                    ..*cx
                };
                s.view(&cx, c, &self.imgs, &self.memory)
            }
            Scene::Loading(s) => s.view(cx, c, &self.imgs),
            Scene::CardOut(s) => s.view(cx, c),
            Scene::Saves(s) => s.view(cx, c, &self.imgs),
            Scene::Settings(s) => s.view(cx, c),
            Scene::Storage(s) => s.view(cx, c),
            Scene::Controls(s) => s.view(cx, c),
            Scene::Updates(s) => s.view(cx, c),
            Scene::Display(s) => s.view(cx, c),
            Scene::Sound(s) => s.view(cx, c),
            Scene::DisplayKeep(s) => s.view(cx, c),
            Scene::FirstBoot(s) => s.view(&self.fixed_cx(cx), c),
            Scene::Installer(s) => s.view(&self.fixed_cx(cx), c),
        }
    }

    pub fn view(&self, window: window::Id) -> Element<'_, Message> {
        if Some(window) == self.overlay.id {
            self.overlay_view()
        } else {
            self.main_view()
        }
    }

    /// What the overlay window draws: mouse mode's label and cursor, the dock.
    pub fn overlay_view(&self) -> Element<'_, Message> {
        motion::begin_pass(Win::Overlay);
        let cx = self.cx(0, self.look);
        let cx = Cx {
            win: Win::Overlay,
            u: cx.u * crate::handheld::scale(crate::handheld::DOCK_SCALE),
            ..cx
        };
        let pointer = self.mouse_on.then_some(self.pointer);
        let head = overlay::Head {
            title: &self.ctx.title,
            saves_to: &self.ctx.saves_to,
            art: self.ctx.label.as_ref().and_then(|p| self.imgs.get(p)),
        };
        #[cfg(feature = "walk")]
        let stand_in = crate::perf::Reading::stand_in();
        #[cfg(feature = "walk")]
        let reading = if self.opts.walk {
            &stand_in
        } else {
            &self.perf
        };
        #[cfg(not(feature = "walk"))]
        let reading = &self.perf;
        let perf = crate::perfbar::Perf {
            level: self.perf_level(),
            reading,
            filter: dock::filter_name(self.dock.settings.filter),
            limit: self.dock.settings.fps.fps(self.dock.refresh),
        };
        let over = overlay::view(
            &cx,
            &self.dock,
            &self.facts(),
            &head,
            &perf,
            pointer,
            self.mouse_on,
        );
        let cover = match self.quit_fade {
            Some(QuitFade::Out(_)) | Some(QuitFade::Black) => self.quit_cover(),
            _ => 0.0,
        };
        if cover > 0.0 {
            iced::widget::stack([over, black(cover)]).into()
        } else {
            over
        }
    }

    fn main_view(&self) -> Element<'_, Message> {
        motion::begin_pass(Win::Main);
        let mut layers: Vec<El> = Vec::new();
        match &self.fading {
            Some((old, at)) if matches!(self.scene, Scene::None) => {
                // The screen over the game leaves: faded and shrunk (as a dialog), nothing under.
                let k = (ms(self.now, *at) / motion::PANE_OUT_MS).clamp(0.0, 1.0);
                let e = 1.0 - motion::ease_out_cubic(k);
                let cx = Cx {
                    pop: e,
                    ..self.cx(100, self.look.faded(e))
                };
                layers.push(self.scene_view(old, &cx));
            }
            Some((old, at)) => {
                // The new screen fades in over the old one, which stays whole beneath it.
                let k = (ms(self.now, *at) / FADE_MS).clamp(0.0, 1.0);
                let e = motion::ease_out_cubic(k);
                let travel = self.fade_dir * widgets::PAGE_SHIFT * self.size.height / 1080.0;
                let old_cx = Cx {
                    shift: -travel * e * 0.5,
                    ..self.cx(100, self.look)
                };
                let new_cx = Cx {
                    shift: travel * (1.0 - e),
                    ..self.cx(0, self.look.faded(e))
                };
                layers.push(self.scene_view(old, &old_cx));
                layers.push(self.scene_view(&self.scene, &new_cx));
            }
            None => layers.push(self.scene_view(&self.scene, &self.cx(0, self.look))),
        }
        if let Some(at) = self.hold.as_ref().and_then(|h| h.out) {
            // The loading screen leaves to black; the game takes the screen from there.
            let k = (ms(self.now, at) / HOLD_OUT_MS).clamp(0.0, 1.0);
            layers.push(
                container(iced::widget::Space::new())
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(iced::Color {
                            a: motion::ease_out_cubic(k),
                            ..iced::Color::BLACK
                        })),
                        ..container::Style::default()
                    })
                    .into(),
            );
        }
        if self.quit_cover() > 0.0 {
            // A game's end: the next screen comes out of the black.
            layers.push(black(self.quit_cover()));
        }
        if let Some((text, op)) = self.toast.visible(self.now) {
            let cx = self.cx(0, self.look.faded(op));
            let (u, t) = (cx.u, cx.look);
            let w = text.chars().count() as f32 * 28.0 * u * 0.52 + 70.0 * u;
            let pill =
                container(container(txt(text.to_string(), 28.0 * u, t.text)).center(Length::Fill))
                    .width(w)
                    .height(70.0 * u)
                    .style(move |_| container::Style {
                        background: Some(Background::Color(t.dock_bar)),
                        border: Border {
                            radius: (35.0 * u).into(),
                            width: 2.0 * u,
                            color: t.panel_edge,
                        },
                        ..container::Style::default()
                    });
            let low = match &self.scene {
                Scene::Insert(s) => !s.menu_open,
                Scene::Loading(_) => true,
                _ => false,
            };
            let y = if low { 805.0 } else { 48.0 };
            layers.push(crate::widgets::at_top_center(y * u, pill));
        }
        // The window's own black: the app clears every window to nothing (the overlay is see-through).
        container(stack(layers).width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| container::Style {
                background: Some(Background::Color(iced::Color::BLACK)),
                ..container::Style::default()
            })
            .into()
    }

    // ---- what the walker reads ----

    #[cfg(feature = "walk")]
    /// The screen and the focused row ("5:Theme"), what the walker's skip and quiet rules name.
    pub fn state_key(&self) -> String {
        let c = &self.ctx;
        let (idx, label) = match &self.scene {
            Scene::Insert(s) => {
                let l = s.digest(c);
                (s.current, l)
            }
            Scene::CardOut(s) => (s.list.current, s.label(c)),
            Scene::Storage(s) => (s.list.current, s.label(c)),
            Scene::Settings(s) => (s.list.current, s.label(c)),
            Scene::Controls(s) => (s.list.current, s.label(c)),
            Scene::Display(s) => (s.list.current, s.label(c)),
            Scene::Sound(s) => (s.list.current, s.label(c)),
            Scene::FirstBoot(s) => (s.list.current, s.label(c)),
            Scene::Installer(s) => (s.current(), s.label(c)),
            // The game is up: what the dock has focused.
            Scene::None if self.displayed() == Screen::Playing && self.dock.open => {
                let f = self.facts();
                if self.dock.panel {
                    let rows = self.dock.rows();
                    (self.dock.row, rows[self.dock.row].label.clone())
                } else {
                    let items = self.dock.items(&f);
                    (self.dock.index, items[self.dock.index].label.clone())
                }
            }
            _ => (0, String::new()),
        };
        format!("{}#{idx}:{label}@", self.displayed().name())
    }

    #[cfg(feature = "walk")]
    /// Everything that tells one screen state from another: the state key and the details the
    /// cursor alone doesn't give.
    pub fn digest(&self) -> String {
        let extra = match &self.scene {
            Scene::Saves(s) => format!(
                "{}/{}/{}/{:?}/{}/{}",
                s.place,
                s.save,
                s.drive,
                s.step,
                s.sheet.current,
                s.typing()
            ),
            Scene::Settings(s) => s.page.clone(),
            Scene::Storage(s) => format!("{:?}", s.confirming),
            Scene::Controls(s) => format!("{:?}/{}", s.page, s.slot),
            Scene::Updates(s) => format!(
                "{}/{}/{}",
                s.list.current,
                s.cursor,
                // Which digits were typed isn't another screen (there would be ten thousand).
                s.digits == [0; 4]
            ),
            Scene::Display(s) => format!("{:?}{}", s.sel, s.vrr),
            Scene::Sound(_) => String::new(),
            Scene::DisplayKeep(s) => s.list.current.to_string(),
            Scene::FirstBoot(s) => format!("{}/{}", s.step, s.pad_confirmed),
            Scene::Installer(s) => s.digest(),
            Scene::None if self.displayed() == Screen::Playing => {
                format!("{}/{}", self.dock.digest(&self.facts()), self.mouse_on)
            }
            _ => String::new(),
        };
        format!("{}|{extra}", self.state_key())
    }

    #[cfg(feature = "walk")]
    /// What the walker pictures: the window, and while a game plays the overlay over a stand-in
    /// for the game's picture.
    pub fn walk_view(&self) -> Element<'_, Message> {
        if self.displayed() != Screen::Playing {
            return self.main_view();
        }
        // A bright, busy stand-in picture (a game's), so the panel's tint is judged over
        // something that is not black.
        let game = container(Space::new())
            .width(Length::Fill)
            .height(Length::Fill)
            .style(|_| {
                let sky = iced::gradient::Linear::new(iced::Radians(std::f32::consts::FRAC_PI_2))
                    .add_stop(0.0, iced::Color::from_rgb8(0x6f, 0xa8, 0xdc))
                    .add_stop(0.6, iced::Color::from_rgb8(0xe8, 0xc2, 0x7a))
                    .add_stop(1.0, iced::Color::from_rgb8(0x4a, 0x7a, 0x3a));
                container::Style {
                    background: Some(Background::Gradient(sky.into())),
                    ..container::Style::default()
                }
            });
        // A question that is leaving (the window stays up for it) is over the game.
        let leaving = self.fading.is_some().then(|| self.main_view());
        let mut layers: Vec<El> = vec![game.into()];
        layers.extend(leaving);
        layers.push(self.overlay_view());
        stack(layers)
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    #[cfg(feature = "walk")]
    /// A moment inside the notice that is up (the walker pictures it at rest, fully shown).
    pub fn pin_toast(&mut self) {
        if let Some(at) = self.toast.shown_at() {
            self.now = at + std::time::Duration::from_millis(400);
        }
    }

    #[cfg(feature = "walk")]
    pub fn toast_text(&self) -> Option<String> {
        self.toast.text()
    }

    #[cfg(feature = "walk")]
    /// Lets every fade and toast run out (the walker takes its pictures at rest).
    pub fn settle(&mut self) {
        self.now += std::time::Duration::from_millis(600);
        self.fading = None;
    }

    #[cfg(feature = "walk")]
    /// Pictures asked for and not decoded yet (the walker decodes them itself).
    pub fn pending_images(&self) -> Vec<PathBuf> {
        self.imgs.pending_paths()
    }
}

/// Asks the input service (blocking: it runs off the UI thread).
fn fetch_input() -> InputSnapshot {
    let ask = |req: Value| {
        serde_json::from_str::<Value>(&input_link::request(&req.to_string())).unwrap_or_default()
    };
    let status = ask(json!({"cmd": "status"}));
    if !jbool(&status, "ok") {
        return InputSnapshot {
            up: false,
            pads: Vec::new(),
            game: None,
            passthrough: false,
            settings: None,
            layout: json!({"remap": {}, "passthrough": false}),
        };
    }
    let settings = ask(json!({"cmd": "settings"}));
    let game = status
        .get("game")
        .and_then(Value::as_str)
        .map(str::to_string);
    let layout = match &game {
        Some(g) => {
            let r = ask(json!({"cmd": "layout", "game": g}));
            if jbool(&r, "ok") {
                r["layout"].clone()
            } else {
                json!({"remap": {}, "passthrough": false})
            }
        }
        None => json!({"remap": {}, "passthrough": false}),
    };
    InputSnapshot {
        up: true,
        pads: status
            .get("pads")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        game,
        passthrough: jbool(&status, "passthrough"),
        settings: jbool(&settings, "ok").then(|| settings["settings"].clone()),
        layout,
    }
}

// ---- subscriptions ----

static EVENTS: Mutex<Option<UnboundedReceiver<Event>>> = Mutex::new(None);
static STARTED: OnceLock<()> = OnceLock::new();

/// Hands the console's event receiver to the subscription (once).
pub fn set_events(rx: UnboundedReceiver<Event>) {
    *EVENTS.lock().expect("events lock") = Some(rx);
    let _ = STARTED.set(());
}

fn console_events() -> impl iced::futures::Stream<Item = Message> {
    iced::stream::channel(64, async |mut out| {
        let rx = EVENTS.lock().expect("events lock").take();
        let Some(mut rx) = rx else {
            std::future::pending::<()>().await;
            return;
        };
        while let Some(e) = rx.recv().await {
            if out.send(Message::Event(e)).await.is_err() {
                break;
            }
        }
    })
}

/// The navigation action of a key (the keyboard maps the same as the gamepad does).
pub fn key_action(key: &keyboard::Key) -> Option<&'static str> {
    use keyboard::Key;
    use keyboard::key::Named;
    Some(match key {
        Key::Named(Named::ArrowUp) => "up",
        Key::Named(Named::ArrowDown) => "down",
        Key::Named(Named::ArrowLeft) => "left",
        Key::Named(Named::ArrowRight) => "right",
        Key::Named(Named::Enter | Named::Space) => "accept",
        Key::Named(Named::Escape | Named::Backspace) => "back",
        Key::Named(Named::F1) => "combo",
        Key::Named(Named::ContextMenu | Named::Tab) => "start",
        Key::Character(c) if c.eq_ignore_ascii_case("x") => "x",
        Key::Character(c) if c.len() == 1 && c.as_bytes()[0].is_ascii_digit() => [
            "digit0", "digit1", "digit2", "digit3", "digit4", "digit5", "digit6", "digit7",
            "digit8", "digit9",
        ][(c.as_bytes()[0] - b'0') as usize],
        Key::Character(c) if c.eq_ignore_ascii_case("y") => "y",
        _ => return None,
    })
}

impl App {
    pub fn subscription(&self) -> Subscription<Message> {
        let keys = iced::event::listen_with(|e, _status, _id| match e {
            iced::Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) => {
                key_action(&key).map(Message::Nav)
            }
            // A's release ends the installer's hold.
            iced::Event::Keyboard(keyboard::Event::KeyReleased {
                key: keyboard::Key::Named(keyboard::key::Named::Enter | keyboard::key::Named::Space),
                ..
            }) => Some(Message::Nav("accept-up")),
            _ => None,
        });
        let mut subs = vec![
            Subscription::run(console_events),
            keys,
            window::resize_events().map(|(id, s)| Message::WindowResized(id, s)),
            crate::frames::subscription(),
            window::close_events().map(Message::Closed),
        ];
        if self.animating() {
            // One window's redraws are the frame clock: a tick makes iced redraw every window, so
            // ticking on each window's redraw would draw everything twice per refresh. A hidden
            // main window (a game has the screen) leaves it to the overlay.
            crate::frames::set_driver(match self.overlay.id {
                Some(overlay) if self.hidden => overlay,
                _ => self.main_id,
            });
            subs.push(iced::event::listen_raw(|e, _status, id| match e {
                iced::Event::Window(window::Event::RedrawRequested(at))
                    if crate::frames::is_driver(id) =>
                {
                    Some(Message::Tick(at))
                }
                _ => None,
            }));
        }
        // The readings are taken only while the overlay shows them (never in the walker, which
        // has its own numbers).
        if self.perf_level() > 0 && !self.opts.walk {
            subs.push(Subscription::run(crate::perf::stream));
        }
        if crate::handheld::dir().is_some() {
            subs.push(Subscription::run(crate::handheld::stream));
        }
        Subscription::batch(subs)
    }
}

/// Whether showing this means a new system works, so the boot check keeps it: the insert screen,
/// and every screen that can stand in its place for as long as the player or a disc takes (a
/// question about a drive left unanswered, a long install). Not "Reading" or "Loading", where a
/// broken system could hang; a game that plays is reported by the console itself.
fn proves_the_system(ui: &Ui) -> bool {
    matches!(
        ui,
        Ui::InsertScreen { .. }
            | Ui::FirstBoot { .. }
            | Ui::UpdateAsk { .. }
            | Ui::Updating { .. }
            | Ui::Installing { .. }
            | Ui::Problem { .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Duration;
    use zircon_console::CardStatus;

    fn app() -> App {
        let h = Handle::detached(false);
        App::new(
            Options {
                windowed: true,
                appliance: false,
                boot: false,
                data_dir: std::env::temp_dir(),
                walk: true,
            },
            h,
        )
        .0
    }

    #[test]
    fn keys_map_like_the_shell() {
        use keyboard::Key;
        use keyboard::key::Named;
        assert_eq!(key_action(&Key::Named(Named::Enter)), Some("accept"));
        assert_eq!(key_action(&Key::Named(Named::Backspace)), Some("back"));
        assert_eq!(key_action(&Key::Named(Named::Tab)), Some("start"));
        assert_eq!(key_action(&Key::Character("X".into())), Some("x"));
        assert_eq!(key_action(&Key::Character("q".into())), None);
    }

    /// A reading as the sampler makes one, `n` readings into a game.
    fn reading(n: u64, live: bool) -> crate::perf::Reading {
        let n = if live { n } else { 0 };
        crate::perf::Reading {
            fps: Some(60.0),
            seq: n * 30,
            frames: (0..30).map(|i| 16.0 + ((n + i) % 3) as f32).collect(),
            cpu: Some(0.20 + 0.01 * (n % 7) as f32),
            threads: (0..8).map(|i| 0.1 * ((n + i) % 5) as f32).collect(),
            ..crate::perf::Reading::default()
        }
    }

    /// How many redraws the overlay asks for over five seconds of a shown bar at 60 Hz: one per
    /// reading (a message) plus the frames while something moves.
    fn bar_redraws(level: u8, live: bool) -> (u32, u32) {
        let mut a = app();
        let _ = a.apply_ui(Ui::Playing {
            title: "G".into(),
            saves_to: "x".into(),
            video: false,
        });
        a.sync_scene();
        a.dock.caps.gamescope = true;
        a.dock.settings.perf = level;
        let t0 = Instant::now();
        let (mut after_arrival, mut messages, mut prev) = (0, 0, true);
        for step in 0..300u64 {
            a.now = t0 + std::time::Duration::from_millis(step * 16);
            // A reading every 500 ms (as perf::stream sends them).
            let message = step % 31 == 0;
            if message {
                a.take_reading(reading(step / 31, live));
                messages += u32::from(step >= 62);
            }
            if message || prev {
                let _ = a.overlay_view();
                after_arrival += u32::from(step >= 62);
            }
            prev = a.animating();
        }
        (after_arrival, messages)
    }

    #[test]
    fn the_bar_redraws_for_readings_that_change_what_it_draws_not_every_frame() {
        let _g = motion::TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for level in 1..=3 {
            motion::reset();
            // Numbers that stand still: one redraw per reading and nothing in between.
            let (draws, messages) = bar_redraws(level, false);
            assert!(
                draws <= messages + 1,
                "level {level}, frozen: {draws} redraws for {messages} readings"
            );
            // Numbers that move: the short eases only, well under every refresh (about 240).
            motion::reset();
            let (draws, _) = bar_redraws(level, true);
            assert!(
                draws < 150,
                "level {level}, moving: {draws} of 238 refreshes"
            );
        }
        motion::reset();
    }

    /// A drive's question at start-up stands where the insert screen would: left unanswered, it
    /// must not make the boot check undo a system update.
    #[test]
    fn a_question_at_startup_proves_the_system() {
        let mut a = app();
        a.opts.walk = false;
        let _ = a.apply_ui(Ui::Reading);
        assert!(!a.ready_sent, "reading a disc proves nothing yet");
        let _ = a.apply_ui(Ui::UpdateAsk {
            question: "Allow remote debugging from this key?".into(),
            details: Vec::new(),
            warning: String::new(),
            yes: "Allow".into(),
            no: "Not now".into(),
        });
        assert_eq!(a.displayed(), Screen::Updates);
        assert!(a.ready_sent);

        let mut a = app();
        a.opts.walk = false;
        let _ = a.apply_ui(Ui::Installing {
            title: "Game".into(),
            done: 1,
            total: 100,
        });
        assert!(
            a.ready_sent,
            "an install can take longer than the check waits"
        );
    }

    #[test]
    fn nothing_is_drawn_before_the_console_speaks() {
        let a = app();
        assert_eq!(a.displayed(), Screen::Blank);
        assert!(matches!(a.scene, Scene::None));
    }

    /// A disc just read waits on "Reading the disc" for its pictures, then comes up whole; if the
    /// pictures are slow it comes up anyway and they follow.
    #[test]
    fn a_read_disc_comes_up_with_its_pictures() {
        let insert = || Ui::InsertScreen {
            card: CardStatus::None,
            disc: Some(zircon_console::InsertedDisc {
                title: "Game".into(),
                art: Some("/nonexistent/art/title.png".into()),
                label: Some("/nonexistent/art/label.png".into()),
                backdrop: Some("/nonexistent/art/backdrop.png".into()),
                wanted: None,
            }),
            look: zircon_console::Look {
                appearance: "dark".into(),
                accent: "blue".into(),
            },
        };
        let mut a = app();
        let _ = a.apply_ui(Ui::Reading);
        assert_eq!(a.displayed(), Screen::Loading);
        let _ = a.apply_ui(insert());
        assert_eq!(a.displayed(), Screen::Loading, "waits for the pictures");
        assert!(a.art_wait.is_some() && a.ctx.reading);
        // The title arrives; the ground hasn't: still waiting.
        let title = PathBuf::from("/nonexistent/art/title.png");
        let _ = a.images_done(vec![(title, Some((1, 1, vec![0; 4])))]);
        assert_eq!(a.displayed(), Screen::Loading);
        // No backdrop could be read: the label's blur is asked for in its place, then all is in.
        let soft = images::backdrop_key(Path::new("/nonexistent/art/backdrop.png"));
        let _ = a.images_done(vec![(soft, None)]);
        let blur = images::blur_key(Path::new("/nonexistent/art/label.png"));
        assert!(a.imgs.pending(&blur));
        assert_eq!(a.displayed(), Screen::Loading);
        let _ = a.images_done(vec![(blur, Some((1, 1, vec![0; 4])))]);
        assert_eq!(a.displayed(), Screen::Insert);
        assert!(a.art_wait.is_none() && !a.ctx.reading);

        // Pictures that never come: the screen comes up after the wait.
        let mut a = app();
        let _ = a.apply_ui(Ui::Reading);
        let _ = a.apply_ui(insert());
        assert_eq!(a.displayed(), Screen::Loading);
        a.now += Duration::from_millis(ART_WAIT_MS as u64 + 10);
        a.step_art_wait();
        assert_eq!(a.displayed(), Screen::Insert);
    }

    /// A disc that installs at once: "Reading the disc" until its title and ground are ready,
    /// the install's progress kept meanwhile, then title, pictures and progress together.
    #[test]
    fn an_installing_disc_comes_up_with_its_pictures() {
        let mut a = app();
        let _ = a.apply_ui(Ui::Reading);
        let _ = a.apply_ui(Ui::Loading {
            title: "Game".into(),
            art: Some("/nonexistent/art/title.png".into()),
            label: Some("/nonexistent/art/label.png".into()),
            backdrop: Some("/nonexistent/art/backdrop.png".into()),
        });
        let _ = a.apply_ui(Ui::Installing {
            title: "Game".into(),
            done: 1,
            total: 10,
        });
        assert!(a.ctx.reading && a.ctx.title.is_empty() && a.ctx.art.is_none());
        assert_eq!(a.ctx.installing, Some((1, 10)));
        let title = PathBuf::from("/nonexistent/art/title.png");
        let soft = images::backdrop_key(Path::new("/nonexistent/art/backdrop.png"));
        let _ = a.images_done(vec![(title.clone(), Some((1, 1, vec![0; 4])))]);
        assert!(a.ctx.reading);
        let _ = a.images_done(vec![(soft, Some((1, 1, vec![0; 4])))]);
        assert!(!a.ctx.reading && a.art_wait.is_none());
        assert_eq!(a.ctx.title, "Game");
        assert_eq!(a.ctx.art, Some(title));
        assert_eq!(a.displayed(), Screen::Loading);
        // Later progress goes straight to the screen.
        let _ = a.apply_ui(Ui::Installing {
            title: "Game".into(),
            done: 2,
            total: 10,
        });
        assert_eq!(a.ctx.installing, Some((2, 10)));
    }

    #[test]
    fn insert_screen_then_start_menu_and_settings() {
        let mut a = app();
        let _ = a.apply_ui(Ui::InsertScreen {
            card: CardStatus::None,
            disc: None,
            look: zircon_console::Look {
                appearance: "light".into(),
                accent: "blue".into(),
            },
        });
        a.sync_scene();
        assert_eq!(a.displayed(), Screen::Insert);
        assert!(a.look.light);
        let out = a.nav("start");
        assert!(out.is_empty());
        // Down to Settings (row 0), accept: it opens on top.
        let out = a.nav("accept");
        assert_eq!(out, vec![("open-settings".to_string(), String::new())]);
        let _ = a.act("open-settings", "");
        assert_eq!(a.displayed(), Screen::Settings);
        let out = a.nav("back");
        assert_eq!(out, vec![("close".to_string(), String::new())]);
        let _ = a.act("close", "");
        assert_eq!(a.displayed(), Screen::Insert);
    }

    #[test]
    fn quit_goes_to_the_quitting_screen_and_a_problem_back_to_insert() {
        let mut a = app();
        let _ = a.apply_ui(Ui::Playing {
            title: "G".into(),
            saves_to: "x".into(),
            video: false,
        });
        assert_eq!(a.displayed(), Screen::Playing);
        let _ = a.apply_ui(Ui::Paused);
        let _ = a.act("quit", "");
        assert_eq!(a.displayed(), Screen::Quitting);
        let _ = a.apply_ui(Ui::Problem {
            message: "No disc".into(),
        });
        assert_eq!(a.displayed(), Screen::Insert);
        assert_eq!(a.ctx.problem, "No disc");
    }

    #[test]
    fn a_game_that_asks_while_loading_is_seen() {
        let mut a = app();
        a.base = Some(Screen::Loading);
        let _ = a.apply_ui(Ui::GameAsks);
        assert_eq!(a.displayed(), Screen::Playing);
        let _ = a.apply_ui(Ui::Problem {
            message: "x".into(),
        });
        assert_eq!(a.displayed(), Screen::Insert);
        a.base = Some(Screen::Loading);
        assert_eq!(
            a.displayed(),
            Screen::Loading,
            "the next game starts covered again"
        );
    }

    #[test]
    fn toasts_come_one_at_a_time() {
        let mut t = Toast::default();
        let t0 = Instant::now();
        t.show("one", t0);
        t.show("two", t0);
        assert_eq!(t.visible(t0).map(|v| v.0), Some("one"));
        let later = t0 + std::time::Duration::from_millis(3200);
        t.step(later);
        assert_eq!(t.visible(later).map(|v| v.0), Some("two"));
    }
}
