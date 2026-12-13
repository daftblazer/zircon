//! Glue between the navigator (odu-core), mpv and the Slint window.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use odu_core::manifest::{Action, Background};
use odu_core::nav::Mode;
use odu_core::{Command, DiscState, Input, LoadedDisc, Navigator};
use slint::{ComponentHandle, Model, ModelRc, VecModel};

use zircon_player_kit::mpv::Suspend;
use zircon_player_kit::{Button, MpvEvent, Player};

use crate::video::Video;
use crate::{MenuButton, PlayerWindow};

const SEEK_STEP: f64 = 10.0;
const OSD_TIME: Duration = Duration::from_millis(1500);
/// How long a pressed button shows its active state before its actions run (as a Blu-ray
/// player draws the activated button).
const ACTIVATE_FLASH: Duration = Duration::from_millis(200);

pub struct App {
    nav: Navigator,
    /// The console's language (ISO 639-2, or empty): the disc's `player_language`.
    language: String,
    /// The /ODISC directory.
    root: PathBuf,
    video: Video,
    ui: slint::Weak<PlayerWindow>,
    state_dir: PathBuf,
    images: HashMap<String, Option<slint::Image>>,
    /// mpv was told to load a file and hasn't reported StartFile yet; events
    /// until then belong to the previous file.
    awaiting_start: bool,
    paused: bool,
    fullscreen: bool,
    osd_timer: slint::Timer,
    /// The console paused us (its menu is on screen).
    suspended: Suspend,
    /// Ourselves, for timers.
    me: Weak<RefCell<App>>,
    /// The scene's `timeout`.
    timeout_timer: slint::Timer,
    /// A pressed button's flash and the scene's fade-out, before the input is handled.
    effect_timer: slint::Timer,
    fade_timer: slint::Timer,
    /// A button was pressed and its effects are running: other input waits.
    busy: bool,
    /// The button drawn in its active state.
    activated: Option<String>,
    /// The scene on screen, to fade in a new one.
    shown_scene: Option<String>,
}

/// What the kit holds: the app behind a shared handle, so timers can reach it.
pub struct Handle(pub Rc<RefCell<App>>);

impl App {
    pub fn new(
        loaded: LoadedDisc,
        video: Video,
        ui: &PlayerWindow,
        state_dir: PathBuf,
        fullscreen: bool,
        language: String,
    ) -> Rc<RefCell<Self>> {
        let state = DiscState::load(&state_dir, &loaded.disc.id);
        let disc = &loaded.disc;
        ui.set_canvas_width(disc.canvas.width as f32);
        ui.set_canvas_height(disc.canvas.height as f32);
        let color = |c: &Option<String>| c.as_deref().and_then(parse_color);
        if let Some(c) = color(&disc.theme.text) {
            ui.set_text_color(c);
        }
        if let Some(c) = color(&disc.theme.focus) {
            ui.set_focus_color(c);
        }
        if let Some(c) = color(&disc.theme.active) {
            ui.set_active_color(c);
        }
        if let Some(font) = &disc.theme.font {
            match register_font(&loaded.root.join(font)) {
                Ok(family) => ui.set_font_family(family.into()),
                Err(e) => eprintln!("zircon-video: font {font}: {e}"),
            }
        }
        ui.set_hide_cursor(fullscreen);
        ui.set_buttons(ModelRc::new(VecModel::<MenuButton>::default()));

        Rc::new_cyclic(|me| {
            RefCell::new(App {
                nav: {
                    let mut nav = Navigator::new(loaded.disc, state);
                    nav.set_player_language(&language);
                    nav
                },
                language,
                root: loaded.root,
                video,
                ui: ui.as_weak(),
                state_dir,
                images: HashMap::new(),
                awaiting_start: false,
                paused: false,
                fullscreen,
                osd_timer: slint::Timer::default(),
                suspended: Suspend::default(),
                me: me.clone(),
                timeout_timer: slint::Timer::default(),
                effect_timer: slint::Timer::default(),
                fade_timer: slint::Timer::default(),
                busy: false,
                activated: None,
                shown_scene: None,
            })
        })
    }

    /// Runs `f` on the app later (timers can't hold a borrow).
    fn later(&self, timer: &slint::Timer, after: Duration, f: impl FnOnce(&mut App) + 'static) {
        let me = self.me.clone();
        let mut f = Some(f);
        timer.start(slint::TimerMode::SingleShot, after, move || {
            if let (Some(app), Some(f)) = (me.upgrade(), f.take()) {
                f(&mut app.borrow_mut());
            }
        });
    }

    /// The console's `reset`: back to the disc's first play, as if just inserted (resume points
    /// and watched titles are kept).
    fn restart(&mut self) {
        self.write_state();
        self.suspended.clear();
        self.video.stop();
        self.video.set_pause(false);
        let disc = self.nav.disc().clone();
        let state = DiscState::load(&self.state_dir, &disc.id);
        self.nav = Navigator::new(disc, state);
        self.nav.set_player_language(&self.language);
        self.awaiting_start = false;
        self.busy = false;
        self.activated = None;
        self.shown_scene = None;
        self.effect_timer.stop();
        self.fade_timer.stop();
        self.start();
    }

    pub fn start(&mut self) {
        let cmds = self.nav.start();
        self.execute(cmds);
        self.refresh();
    }

    fn on_button(&mut self, b: Button) {
        eprintln!("zircon-video: button {b:?}");
        if self.busy {
            return; // a pressed button's effects are running
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_message("".into());
        }
        let playing = matches!(self.nav.mode(), Mode::Playing { .. });
        match b {
            Button::Fullscreen => {
                self.fullscreen = !self.fullscreen;
                if let Some(ui) = self.ui.upgrade() {
                    ui.window().set_fullscreen(self.fullscreen);
                    ui.set_hide_cursor(self.fullscreen);
                }
            }
            Button::PlayPause if playing => self.video.toggle_pause(),
            Button::ChapterPrev if playing => self.video.chapter(-1),
            Button::ChapterNext if playing => self.video.chapter(1),
            Button::PlayPause | Button::ChapterPrev | Button::ChapterNext | Button::Quit => {}
            Button::Up => self.on_nav(Input::Up),
            Button::Down => self.on_nav(Input::Down),
            Button::Left => self.on_nav(Input::Left),
            Button::Right => self.on_nav(Input::Right),
            Button::Ok => self.on_nav(Input::Ok),
            Button::Back => self.on_nav(Input::Back),
            Button::Popup => self.on_nav(Input::Popup),
            Button::TopMenu => self.on_nav(Input::TopMenu),
            Button::Main => self.on_nav(Input::SkipToMain),
        }
    }

    fn on_nav(&mut self, input: Input) {
        // Plain playback (no pop-up): OK pauses, left/right seek.
        if self.nav.view().is_none() && matches!(self.nav.mode(), Mode::Playing { .. }) {
            match input {
                Input::Ok => return self.video.toggle_pause(),
                Input::Left | Input::Right => {
                    let step = if input == Input::Left {
                        -SEEK_STEP
                    } else {
                        SEEK_STEP
                    };
                    self.video.seek(step);
                    return self.flash_osd(format!("{step:+.0} s"));
                }
                Input::Up | Input::Down => return,
                _ => {}
            }
        }
        if input == Input::SkipToMain
            && let Mode::Playing { title, .. } = self.nav.mode()
            && *title == self.nav.disc().main
        {
            return; // already there; don't restart it
        }
        if let Some(view) = self.nav.view() {
            let scene = view.scene;
            let focused = view.buttons.iter().find(|b| b.focused).map(|b| b.button);
            // OK: the button flashes its active state, then (if it leaves the scene) the
            // scene fades out, then its actions run.
            if input == Input::Ok
                && let Some(b) = focused
            {
                let leaves = b.actions.iter().any(leaves_scene);
                let fade = scene.fade_out.filter(|_| leaves).unwrap_or(0.0);
                self.activated = Some(b.id.clone());
                self.busy = true;
                self.refresh();
                self.later(&self.effect_timer, ACTIVATE_FLASH, move |app| {
                    app.fade_out_then(fade, Input::Ok)
                });
                return;
            }
            // Closing a pop-up fades it out too.
            if scene.overlay
                && matches!(input, Input::Popup | Input::Back)
                && let Some(fade) = scene.fade_out.filter(|f| *f > 0.0)
            {
                self.busy = true;
                self.fade_out_then(fade, input);
                return;
            }
        }
        self.handle(input);
    }

    fn handle(&mut self, input: Input) {
        let cmds = self.nav.handle(input);
        self.execute(cmds);
        self.refresh();
    }

    /// Fade the menu graphics out over `seconds` (none if 0), then handle `input`.
    fn fade_out_then(&mut self, seconds: f64, input: Input) {
        let finish = move |app: &mut App| {
            app.busy = false;
            app.activated = None;
            app.handle(input);
        };
        if seconds <= 0.0 {
            return finish(self);
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_fade_time((seconds * 1000.0) as i64);
            ui.set_menu_opacity(0.0);
        }
        self.later(&self.fade_timer, Duration::from_secs_f64(seconds), finish);
    }

    fn on_video(&mut self, ev: MpvEvent) {
        match ev {
            MpvEvent::StartFile => self.awaiting_start = false,
            _ if self.awaiting_start => {}
            MpvEvent::Position(t) => {
                let cmds = self.nav.tick(t);
                if !cmds.is_empty() {
                    self.execute(cmds);
                    self.refresh();
                }
            }
            MpvEvent::Ended => match self.nav.mode() {
                Mode::Playing { .. } => self.handle(Input::TitleEnded),
                Mode::Intro(_) => self.handle(Input::IntroEnded),
                Mode::Menu(_) => {}
            },
            MpvEvent::Failed(err) => {
                let what = match self.nav.mode() {
                    Mode::Playing { title, .. } => {
                        format!("“{}”", self.nav.disc().titles[title].name)
                    }
                    Mode::Menu(_) => "the menu background".to_string(),
                    Mode::Intro(_) => {
                        // A missing intro just leads to its menu.
                        eprintln!("zircon-video: intro failed: {err}");
                        return self.handle(Input::IntroEnded);
                    }
                };
                eprintln!("zircon-video: playback failed: {err}");
                if matches!(self.nav.mode(), Mode::Playing { .. }) {
                    let cmds = self.nav.handle(Input::TopMenu);
                    self.execute(cmds);
                    self.refresh();
                }
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_message(format!("Couldn't play {what}.\n{err}").into());
                }
            }
            MpvEvent::Paused(p) => {
                self.paused = p;
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_osd(if p { "Paused".into() } else { "".into() });
                }
            }
            // Tracks named or flagged (signs & songs) can only be told apart once the
            // file's tracks are known.
            MpvEvent::FileLoaded => {
                if matches!(self.nav.mode(), Mode::Playing { .. }) {
                    self.video.set_tracks(&self.nav.tracks(), true);
                }
            }
        }
    }

    /// Writes the resume state and tells the console (`saved`), which keeps it on internal
    /// memory.
    fn write_state(&self) {
        let id = &self.nav.disc().id;
        match self.nav.state().save(&self.state_dir, id) {
            Ok(()) => {}
            Err(e) => eprintln!(
                "zircon-video: saving state to {}: {e}",
                self.state_dir.display()
            ),
        }
    }

    fn execute(&mut self, cmds: Vec<Command>) {
        // Play applies the current track choice itself; switching tracks on
        // the old file just before it's replaced would leak into the new one.
        let has_play = cmds.iter().any(|c| matches!(c, Command::Play { .. }));
        for cmd in cmds {
            match cmd {
                Command::Play { title, start } => {
                    eprintln!("zircon-video: play {title} at {start:.1} s");
                    let title = self.nav.disc().titles[&title].clone();
                    self.video
                        .play(&title, &self.root, start, &self.nav.tracks());
                    self.awaiting_start = true;
                }
                Command::Stop => self.video.stop(),
                Command::PlayIntro { file } => {
                    eprintln!("zircon-video: intro {file}");
                    self.video.play_once(&file, &self.root);
                    self.awaiting_start = true;
                }
                Command::SetTracks(sel) if !has_play => {
                    self.video.set_tracks(&sel, !self.awaiting_start);
                    let text = describe_tracks(self.nav.disc(), &self.nav.state().vars);
                    self.flash_osd(text);
                }
                Command::SetTracks(_) => {}
                Command::SaveState => {
                    self.write_state();
                    zircon_player_kit::saved();
                }
            }
        }
    }

    /// Push the navigator's current scene into the UI.
    fn refresh(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let in_menu = matches!(self.nav.mode(), Mode::Menu(_));
        let Some(view) = self.nav.view() else {
            ui.set_buttons(ModelRc::new(VecModel::<MenuButton>::default()));
            ui.set_has_background(false);
            self.shown_scene = None;
            self.timeout_timer.stop();
            return;
        };
        ui.set_overlay_scene(view.scene.overlay);

        // A new scene fades in (from nothing, then over `fade_in`).
        if self.shown_scene.as_deref() != Some(view.id) {
            self.shown_scene = Some(view.id.to_string());
            ui.set_fade_time(0);
            match view.scene.fade_in.filter(|f| *f > 0.0) {
                Some(f) => {
                    ui.set_menu_opacity(0.0);
                    let weak = self.ui.clone();
                    self.fade_timer.start(
                        slint::TimerMode::SingleShot,
                        Duration::from_millis(16),
                        move || {
                            if let Some(ui) = weak.upgrade() {
                                ui.set_fade_time((f * 1000.0) as i64);
                                ui.set_menu_opacity(1.0);
                            }
                        },
                    );
                }
                None => ui.set_menu_opacity(1.0),
            }
        } else if !self.busy {
            ui.set_fade_time(0);
            ui.set_menu_opacity(1.0);
        }

        // Nothing pressed for the scene's timeout: its actions run.
        match &view.scene.timeout {
            Some(t) => {
                let after = Duration::from_secs_f64(t.seconds);
                self.later(&self.timeout_timer, after, |app| {
                    if !app.busy {
                        app.handle(Input::Timeout);
                    }
                });
            }
            None => self.timeout_timer.stop(),
        }

        // An overlay (pop-up) can have a picture over the video (its band, its title), but
        // never a video background of its own.
        let background = match &view.scene.background {
            Some(Background::Video(_)) if view.scene.overlay => None,
            b => b.as_ref(),
        };
        let mut has_image = false;
        let mut wants_loop = false;
        match background {
            Some(Background::Image(file)) => {
                if let Some(img) = load_image(&mut self.images, &self.root, file) {
                    ui.set_background_image(img);
                    has_image = true;
                }
            }
            Some(Background::Video(file)) if in_menu => {
                wants_loop = true;
                if !self.video.is_background_looping() {
                    self.awaiting_start = true;
                }
                self.video.play_background(file, &self.root);
            }
            _ => {}
        }
        ui.set_has_background(has_image);
        if in_menu && !wants_loop && self.video.is_background_looping() {
            self.video.stop();
        }

        let buttons: Vec<MenuButton> = view
            .buttons
            .iter()
            .map(|b| {
                let btn = b.button;
                let [x, y, w, h] = btn.rect;
                let mut m = MenuButton {
                    x: x as f32,
                    y: y as f32,
                    w: w as f32,
                    h: h as f32,
                    label: btn.label.clone().unwrap_or_default().into(),
                    focused: b.focused,
                    selected: b.selected,
                    activated: self.activated.as_deref() == Some(btn.id.as_str()),
                    ..Default::default()
                };
                if let Some(imgs) = &btn.images {
                    let normal = load_image(&mut self.images, &self.root, &imgs.normal);
                    let focus = load_image(&mut self.images, &self.root, &imgs.focus);
                    let active = imgs
                        .active
                        .as_ref()
                        .and_then(|a| load_image(&mut self.images, &self.root, a));
                    if let (Some(n), Some(f)) = (normal, focus) {
                        m.has_images = true;
                        m.image_active = active.unwrap_or_else(|| n.clone());
                        m.image_normal = n;
                        m.image_focus = f;
                    }
                }
                m
            })
            .collect();

        // Reuse the model when only states change, so Slint doesn't rebuild items.
        let model = ui.get_buttons();
        match model.as_any().downcast_ref::<VecModel<MenuButton>>() {
            Some(vm) if vm.row_count() == buttons.len() => {
                for (i, b) in buttons.into_iter().enumerate() {
                    if vm.row_data(i).as_ref() != Some(&b) {
                        vm.set_row_data(i, b);
                    }
                }
            }
            _ => ui.set_buttons(ModelRc::from(Rc::new(VecModel::from(buttons)))),
        }
    }

    fn flash_osd(&mut self, text: String) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        ui.set_osd(text.into());
        let weak = self.ui.clone();
        let paused = self.paused;
        self.osd_timer
            .start(slint::TimerMode::SingleShot, OSD_TIME, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_osd(if paused { "Paused".into() } else { "".into() });
                }
            });
    }
}

/// "Audio: 日本語 · Subtitles: English", using the disc's track labels.
fn describe_tracks(disc: &odu_core::Disc, vars: &BTreeMap<String, String>) -> String {
    let label = |defs: &[odu_core::manifest::TrackDef], id: Option<&String>| {
        let id = id.map(String::as_str).unwrap_or("default");
        defs.iter()
            .find(|t| t.id == id)
            .map_or(id.to_string(), |t| t.label.clone())
    };
    let audio = label(&disc.tracks.audio, vars.get("audio"));
    let subs = match vars.get("subs").map(String::as_str) {
        Some("off") => "Off".to_string(),
        other => label(&disc.tracks.subtitle, other.map(|_| &vars["subs"])),
    };
    format!("Audio: {audio} · Subtitles: {subs}")
}

fn load_image(
    cache: &mut HashMap<String, Option<slint::Image>>,
    root: &Path,
    file: &str,
) -> Option<slint::Image> {
    cache
        .entry(file.to_string())
        .or_insert_with(|| {
            slint::Image::load_from_path(&root.join(file))
                .map_err(|_| eprintln!("zircon-video: can't load image {file}"))
                .ok()
        })
        .clone()
}

/// "#rrggbb" or "#rrggbbaa".
fn parse_color(s: &str) -> Option<slint::Color> {
    let hex = s.strip_prefix('#')?;
    let v = u32::from_str_radix(hex, 16).ok()?;
    match hex.len() {
        6 => Some(slint::Color::from_rgb_u8(
            (v >> 16) as u8,
            (v >> 8) as u8,
            v as u8,
        )),
        8 => Some(slint::Color::from_argb_u8(
            v as u8,
            (v >> 24) as u8,
            (v >> 16) as u8,
            (v >> 8) as u8,
        )),
        _ => None,
    }
}

/// Register a font file with Slint; returns its family name.
fn register_font(path: &Path) -> Result<String, String> {
    use slint::fontique_011::{fontique, shared_collection};
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut collection = shared_collection();
    let fonts = collection.register_fonts(fontique::Blob::new(std::sync::Arc::new(data)), None);
    let (id, _) = fonts.first().ok_or("no fonts in file")?;
    collection
        .family_name(*id)
        .map(String::from)
        .ok_or_else(|| "font has no family name".into())
}

/// Does this action leave the scene (so its fade-out plays first)?
fn leaves_scene(a: &Action) -> bool {
    match a {
        Action::Play(_)
        | Action::Resume(_)
        | Action::Goto(_)
        | Action::ClosePopup(_)
        | Action::Back(_) => true,
        Action::If(x) => x.then.iter().chain(&x.else_).any(leaves_scene),
        Action::Set(_) => false,
    }
}

impl Player for Handle {
    fn button(&mut self, b: Button) {
        self.0.borrow_mut().on_button(b);
    }

    fn mpv_event(&mut self, ev: MpvEvent) {
        self.0.borrow_mut().on_video(ev);
    }

    fn suspend(&mut self) {
        let app = self.0.borrow_mut();
        let mpv = app.video.mpv();
        drop(app);
        self.0.borrow_mut().suspended.suspend(mpv);
    }

    fn resume(&mut self) {
        let app = self.0.borrow_mut();
        let mpv = app.video.mpv();
        drop(app);
        self.0.borrow_mut().suspended.resume(mpv);
    }

    fn reset(&mut self) {
        self.0.borrow_mut().restart();
    }

    fn save(&mut self) {
        self.0.borrow().write_state();
    }
}
