//! What every Zircon video core shares, so they all behave the same (docs/core-protocol.md,
//! "Video cores and disc menus"): the protocol's arguments and lifecycle (ready on the first
//! frame, pause, resume, reset, flush, quit, signals, the console going away), mpv drawn under
//! the core's Slint window, the gamepad and keyboard map with the console's Back + Start combo
//! left alone, an error screen, and scripted tests.
//!
//! A core supplies its window and a [`Player`]; [`run`] does the rest.

pub mod control;
pub mod input;
pub mod mpv;
pub mod script;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use libmpv2::Mpv;
use libmpv2::render::RenderContext;
use novadisc_protocol::{Command, Event, GameConfig, PROTOCOL};
use slint::{ComponentHandle, GraphicsAPI, RenderingState};

pub use input::Button;
pub use mpv::MpvEvent;

static NAME: OnceLock<&'static str> = OnceLock::new();

/// Logs to stderr with the core's name (the console keeps it in its log).
pub fn log(msg: &str) {
    eprintln!("{}: {msg}", NAME.get().copied().unwrap_or("video-core"));
}

/// What a core plays and where it keeps its state.
pub struct Context {
    /// The disc: `--game-dir` from the console, or the path given standalone.
    pub disc: PathBuf,
    /// Where resume state goes: the console's `--save-dir`, or standalone a folder under
    /// `$XDG_STATE_HOME/zircon/<core>`.
    pub save_dir: PathBuf,
    pub fullscreen: bool,
    pub config: GameConfig,
    pub mpv: &'static Mpv,
}

/// A video core's player, driven on the UI thread.
pub trait Player {
    /// A button the viewer pressed (never while the console's menu is open).
    fn button(&mut self, b: Button);
    fn mpv_event(&mut self, ev: MpvEvent);
    /// The console's menu opened: stop playback (see [`mpv::Suspend`]).
    fn suspend(&mut self);
    fn resume(&mut self);
    /// Back to the disc's start, as if just inserted (resume state is kept).
    fn reset(&mut self);
    /// Write resume state to the save dir. The kit tells the console (`saved`).
    fn save(&mut self);
}

thread_local! {
    static PLAYER: RefCell<Option<Box<dyn Player>>> = const { RefCell::new(None) };
    static SUSPENDED: Cell<bool> = const { Cell::new(false) };
    /// When the console last resumed us: the button that chose Resume in its menu may still
    /// arrive here, and mustn't act on the video (A pauses during playback).
    static RESUMED_AT: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

/// How long buttons are ignored after the console's menu closes.
const AFTER_RESUME: Duration = Duration::from_millis(400);

/// Runs `f` on the player, if there is one (not on the error screen).
pub fn with_player(f: impl FnOnce(&mut dyn Player)) {
    PLAYER.with(|p| {
        if let Some(p) = p.borrow_mut().as_mut() {
            f(p.as_mut());
        }
    });
}

/// Shows the error screen with a message.
type ShowError = Rc<dyn Fn(String)>;

thread_local! {
    /// Shows the error screen (set up by [`run`]); see [`fail`].
    static FAIL: RefCell<Option<ShowError>> = const { RefCell::new(None) };
}

/// Ends playback and shows `message` on the error screen (reported to the console, which shows
/// it when the viewer backs out): for a disc that turns out unreadable while it plays.
pub fn fail(message: &str) {
    let Some(show) = FAIL.with(|f| f.borrow().clone()) else {
        return;
    };
    with_player(|p| p.save());
    PLAYER.with(|p| p.borrow_mut().take());
    show(message.to_string());
}

fn has_player() -> bool {
    PLAYER.with(|p| p.borrow().is_some())
}

/// Tells the console the resume state on disk is complete (cores call it after writing it
/// themselves, e.g. every few seconds of playback).
pub fn saved() {
    control::send(Event::Saved { files: vec![] });
}

/// Saves, says goodbye and leaves the event loop ([`run`] then returns success).
pub fn quit() {
    with_player(|p| p.save());
    PLAYER.with(|p| p.borrow_mut().take());
    control::send(Event::Exited);
    slint::quit_event_loop().ok();
}

/// A button from the pads, the keyboard or a script.
pub fn press(b: Button) {
    if b == Button::Quit {
        quit();
        return;
    }
    if !has_player() {
        // The error screen: OK or Back leaves.
        if matches!(b, Button::Ok | Button::Back) {
            quit();
        }
        return;
    }
    if SUSPENDED.get() || RESUMED_AT.get().is_some_and(|t| t.elapsed() < AFTER_RESUME) {
        return;
    }
    with_player(|p| p.button(b));
}

fn on_command(cmd: Option<Command>) {
    match cmd {
        Some(Command::Pause) => {
            SUSPENDED.set(true);
            with_player(|p| p.suspend());
            control::send(Event::Paused);
        }
        Some(Command::Resume) => {
            SUSPENDED.set(false);
            RESUMED_AT.set(Some(std::time::Instant::now()));
            with_player(|p| p.resume());
            control::send(Event::Resumed);
        }
        Some(Command::Reset) => {
            SUSPENDED.set(false);
            with_player(|p| p.reset());
            control::send(Event::Ready {
                protocol: PROTOCOL,
                sdk: None,
            });
        }
        Some(Command::FlushSaves) => {
            with_player(|p| p.save());
            saved();
        }
        Some(Command::CardChosen { .. }) => {}
        // `quit`, or the console is gone.
        Some(Command::Quit) | None => quit(),
    }
}

struct Args {
    disc: Option<PathBuf>,
    windowed: bool,
    script: Option<String>,
    save_dir: Option<PathBuf>,
    config: Option<PathBuf>,
    control: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = std::env::args().skip(1);
    let mut a = Args {
        disc: None,
        windowed: false,
        script: None,
        save_dir: None,
        config: None,
        control: None,
    };
    let mut game_dir = None;
    while let Some(arg) = args.next() {
        // `--name value` or `--name=value`, in any order (docs/core-protocol.md, Launch).
        let (name, inline) = match arg.split_once('=') {
            Some((n, v)) if arg.starts_with("--") => (n.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut value = |what: &str| {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or(format!("{what} needs an argument"))
        };
        match name.as_str() {
            "--windowed" => a.windowed = true,
            "--script" => a.script = Some(value("--script")?),
            "--game-dir" => game_dir = Some(PathBuf::from(value("--game-dir")?)),
            "--save-dir" => a.save_dir = Some(PathBuf::from(value("--save-dir")?)),
            "--config" => a.config = Some(PathBuf::from(value("--config")?)),
            "--control" => a.control = Some(PathBuf::from(value("--control")?)),
            "--cache-dir" => drop(value("--cache-dir")?),
            // Unknown options are ignored, as the protocol asks.
            _ if arg.starts_with('-') => {}
            _ => a.disc = Some(PathBuf::from(arg)),
        }
    }
    a.disc = game_dir.or(a.disc);
    Ok(a)
}

/// The console's config file (docs/core-protocol.md, Config); defaults when absent or broken.
fn read_config(path: Option<&Path>) -> GameConfig {
    let Some(path) = path else {
        return GameConfig::default();
    };
    std::fs::read_to_string(path)
        .map_err(|e| e.to_string())
        .and_then(|t| toml::from_str(&t).map_err(|e| e.to_string()))
        .unwrap_or_else(|e| {
            log(&format!("config {}: {e}", path.display()));
            GameConfig::default()
        })
}

fn standalone_state_dir(name: &str) -> PathBuf {
    std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("zircon")
        .join(name)
}

/// Shows a message over everything (the error screen); `""` hides it.
pub type ShowMessage<W> = Box<dyn Fn(&W, &str)>;
/// A key handler: `(text, ctrl) -> handled`.
pub type KeyHandler = Box<dyn Fn(&str, bool) -> bool>;
/// Hooks a window's key events up to a [`KeyHandler`].
pub type OnKey<W> = Box<dyn Fn(&W, KeyHandler)>;

/// How a core's window shows the kit's messages and receives keys.
pub struct Window<W> {
    pub ui: W,
    /// Shows a message over everything (the error screen); `""` hides it.
    pub show_message: ShowMessage<W>,
    /// Hooks the window's key handler to `f(text, ctrl) -> handled`.
    pub on_key: OnKey<W>,
}

/// Runs a video core: `start` makes the player once the window and mpv exist; an `Err` is
/// shown as the error screen (and reported to the console), which OK or Back leaves.
/// `mpv_options` are added to the shared ones.
pub fn run<W: ComponentHandle + 'static>(
    name: &'static str,
    mpv_options: &[(&str, &str)],
    make_window: impl FnOnce() -> Result<Window<W>, String>,
    start: impl FnOnce(&W, Context) -> Result<Box<dyn Player>, String> + 'static,
) -> ExitCode {
    NAME.set(name).ok();
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            log(&format!(
                "{e}\nusage: {name} [--windowed] [--script STEPS] <disc>\n   or: {name} --game-dir <dir> --save-dir <dir> --config <file> --control <socket>"
            ));
            return ExitCode::from(2);
        }
    };
    let script = match args.script.as_deref().map(script::parse).transpose() {
        Ok(s) => s,
        Err(e) => {
            log(&e);
            return ExitCode::from(2);
        }
    };
    // Before any thread starts, so every thread has them blocked.
    control::handle_signals(|| {
        slint::invoke_from_event_loop(quit).ok();
    });
    let config = read_config(args.config.as_deref());

    // femtovg on OpenGL: mpv renders into the same GL context.
    if let Err(e) = slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("femtovg".into())
        .select()
    {
        log(&format!("can't set up the window system: {e}"));
        return ExitCode::FAILURE;
    }
    let win = match make_window() {
        Ok(w) => w,
        Err(e) => {
            log(&format!("can't create the window: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let ui = &win.ui;
    if let Some(path) = &args.control {
        let r = control::connect(path, |cmd| {
            slint::invoke_from_event_loop(move || on_command(cmd)).ok();
        });
        if let Err(e) = r {
            log(&format!("can't reach the console: {e}"));
            return ExitCode::FAILURE;
        }
    }
    (win.on_key)(
        ui,
        Box::new(|text, ctrl| match input::from_key(text, ctrl) {
            Some(b) => {
                press(b);
                true
            }
            None => false,
        }),
    );

    let fullscreen = !args.windowed && config.display.fullscreen;
    let mpv = mpv::create(mpv_options, |ev| {
        slint::invoke_from_event_loop(move || with_player(|p| p.mpv_event(ev))).ok();
    });
    let show_message: Rc<ShowMessage<W>> = Rc::new(win.show_message);
    let failed = Rc::new(move |ui: &W, e: String| {
        log(&e);
        control::send(Event::Error {
            message: e.replace('\n', " "),
            fatal: false,
        });
        (show_message)(ui, &e);
    });
    if let Ok(mpv) = &mpv {
        let mpv: &'static Mpv = mpv;
        let weak = ui.as_weak();
        let failed = failed.clone();
        let show: ShowError = Rc::new(move |e: String| {
            mpv.command("stop", &[]).ok();
            if let Some(ui) = weak.upgrade() {
                failed(&ui, e);
            }
        });
        FAIL.with(|f| *f.borrow_mut() = Some(show));
    }
    match (mpv, &args.disc) {
        (Err(e), _) => {
            failed(ui, e);
            // No mpv drawing: the first frame still counts as ready.
            install_ready_only(ui);
        }
        (_, None) => {
            failed(ui, "No disc given".to_string());
            install_ready_only(ui);
        }
        (Ok(mpv), Some(disc)) => {
            mpv.set_property("volume", config.audio.volume.min(100) as i64)
                .ok();
            let save_dir = args
                .save_dir
                .clone()
                .unwrap_or_else(|| standalone_state_dir(name));
            let ctx = Context {
                disc: disc.clone(),
                save_dir,
                fullscreen,
                config,
                mpv,
            };
            // The player starts once mpv can draw: a file loaded before the render context
            // exists fails ("nothing to play"), as a menu's intro at insert would.
            let weak = ui.as_weak();
            let begin = move || {
                let Some(ui) = weak.upgrade() else { return };
                match start(&ui, ctx) {
                    Ok(p) => PLAYER.with(|slot| *slot.borrow_mut() = Some(p)),
                    Err(e) => failed(&ui, e),
                }
            };
            install_renderer(ui, mpv, Box::new(begin));
        }
    }

    let pads = RefCell::new(input::Gamepads::new());
    let pad_timer = slint::Timer::default();
    pad_timer.start(
        slint::TimerMode::Repeated,
        Duration::from_millis(16),
        move || {
            for b in pads.borrow_mut().poll() {
                press(b);
            }
        },
    );
    if let Some(steps) = script {
        let weak = ui.as_weak();
        script::run(steps, press, move |path| {
            CAPTURE.with(|c| *c.borrow_mut() = Some(path));
            if let Some(ui) = weak.upgrade() {
                ui.window().request_redraw();
            }
        });
    }

    if let Err(e) = ui.show() {
        log(&e.to_string());
        return ExitCode::FAILURE;
    }
    ui.window().set_fullscreen(fullscreen);
    let result = slint::run_event_loop();
    if has_player() {
        // The window was closed (not `quit`): the same goodbye.
        quit();
    }
    if let Err(e) = result {
        log(&e.to_string());
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// `ready` once the first frame is on screen.
static READY_SENT: AtomicBool = AtomicBool::new(false);

fn first_frame() {
    if !READY_SENT.swap(true, Ordering::Relaxed) {
        control::send(Event::Ready {
            protocol: PROTOCOL,
            sdk: None,
        });
    }
}

thread_local! {
    /// A frame a script asked to save.
    static CAPTURE: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
}

fn install_ready_only<W: ComponentHandle + 'static>(ui: &W) {
    let gl: Rc<Cell<Option<mpv::Gl>>> = Rc::default();
    let weak = ui.as_weak();
    ui.window()
        .set_rendering_notifier(move |state, api| {
            if let (
                RenderingState::RenderingSetup,
                GraphicsAPI::NativeOpenGL { get_proc_address },
            ) = (&state, api)
            {
                gl.set(mpv::Gl::load(*get_proc_address));
            }
            if matches!(state, RenderingState::AfterRendering) {
                first_frame();
                capture(&weak, gl.get());
            }
        })
        .ok();
}

fn capture<W: ComponentHandle>(weak: &slint::Weak<W>, gl: Option<mpv::Gl>) {
    let (Some(ui), Some(gl)) = (weak.upgrade(), gl) else {
        return;
    };
    if let Some(path) = CAPTURE.with(|c| c.borrow_mut().take()) {
        let size = ui.window().size();
        let rgba = gl.read_rgba(size.width, size.height);
        match script::write_png(&path, size.width, size.height, &rgba) {
            Ok(()) => log(&format!("captured {}", path.display())),
            Err(e) => log(&format!("capture {}: {e}", path.display())),
        }
    }
}

/// Draws mpv's video underneath the Slint scene, sends `ready` on the first frame and saves
/// frames scripts ask for.
fn install_renderer<W: ComponentHandle + 'static>(
    ui: &W,
    mpv: &'static Mpv,
    begin: Box<dyn FnOnce()>,
) {
    let weak = ui.as_weak();
    let mut begin = Some(begin);
    let gl: Rc<Cell<Option<mpv::Gl>>> = Rc::default();
    let ctx: Rc<RefCell<Option<RenderContext<'static>>>> = Rc::default();
    let result = ui.window().set_rendering_notifier(move |state, api| {
        let Some(ui) = weak.upgrade() else {
            return;
        };
        let size = ui.window().size();
        match state {
            RenderingState::RenderingSetup => {
                let GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                    log("renderer isn't OpenGL; video can't be shown");
                    return;
                };
                gl.set(mpv::Gl::load(*get_proc_address));
                match mpv::create_render_context(mpv, *get_proc_address) {
                    Ok(mut c) => {
                        let w = weak.clone();
                        c.set_update_callback(move || {
                            w.upgrade_in_event_loop(|ui| ui.window().request_redraw())
                                .ok();
                        });
                        *ctx.borrow_mut() = Some(c);
                    }
                    Err(e) => log(&e),
                }
                // Start the player outside the rendering callback.
                if let Some(b) = begin.take() {
                    slint::Timer::single_shot(Duration::ZERO, b);
                }
            }
            RenderingState::BeforeRendering => {
                if let (Some(c), Some(gl)) = (&*ctx.borrow(), gl.get()) {
                    let fbo = gl.draw_framebuffer();
                    if let Err(e) = c.render::<()>(fbo, size.width as i32, size.height as i32, true)
                    {
                        log(&format!("mpv render: {e}"));
                    }
                }
            }
            RenderingState::AfterRendering => {
                first_frame();
                capture(&weak, gl.get());
            }
            RenderingState::RenderingTeardown => {
                ctx.borrow_mut().take();
            }
            _ => {}
        }
    });
    if let Err(e) = result {
        log(&format!("can't hook rendering, video won't show: {e:?}"));
    }
}
