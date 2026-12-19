//! Navigation state machine. The player feeds it [`Input`]s and carries out
//! the returned [`Command`]s (play, stop, track changes, save state), and
//! redraws from [`Navigator::view`] after every input.

use crate::auto;
use crate::manifest::*;
use crate::resume::{DiscState, ResumePoint};
use crate::validate::var_value_ok;

/// History depth for the `back` action.
const MAX_HISTORY: usize = 32;
/// Playback progress between periodic `SaveState` commands, in seconds.
const SAVE_EVERY: f64 = 10.0;
/// A position jump larger than this is a seek; timeline events don't fire.
const MAX_TICK_STEP: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input {
    Up,
    Down,
    Left,
    Right,
    /// Activate the focused button.
    Ok,
    Back,
    /// Toggle the pop-up menu during playback.
    Popup,
    TopMenu,
    /// Play the disc's main title from anywhere.
    SkipToMain,
    /// The playing title reached its end.
    TitleEnded,
    /// A scene's intro clip ended (or was skipped).
    IntroEnded,
    /// Nothing was pressed for the current scene's `timeout`.
    Timeout,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// Start a title at `start` seconds on its timeline. Look the playlist up
    /// with [`Navigator::disc`]. Always followed by `SetTracks`.
    Play {
        title: String,
        start: f64,
    },
    /// Stop playback; the navigator is now showing a menu.
    Stop,
    /// Play a scene's intro clip (a path under /NDISC), then send
    /// [`Input::IntroEnded`]. Nothing is drawn over it.
    PlayIntro {
        file: String,
    },
    SetTracks(TrackSelection),
    /// Persist [`Navigator::state`] (resume point, watched, vars).
    SaveState,
}

/// Matroska tracks to select. `None` means leave the file's default.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackSelection {
    pub audio: Option<TrackMatch>,
    pub subtitle: Subtitle,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Subtitle {
    Default,
    Off,
    Track(TrackMatch),
}

/// Which Matroska track a logical track is: its language tag, and when the
/// disc says so, part of its name and its forced flag.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackMatch {
    pub lang: String,
    pub title: Option<String>,
    pub forced: Option<bool>,
}

/// A match by language alone.
impl From<&str> for TrackMatch {
    fn from(lang: &str) -> Self {
        TrackMatch {
            lang: lang.into(),
            title: None,
            forced: None,
        }
    }
}

impl TrackMatch {
    fn of(def: &TrackDef) -> Self {
        TrackMatch {
            lang: def.lang.clone(),
            title: def.title.clone(),
            forced: def.forced,
        }
    }

    /// Does a Matroska track with this name and forced flag match? (The
    /// language is matched by the player, which knows its tag forms.)
    pub fn matches_rest(&self, name: &str, forced: bool) -> bool {
        self.title
            .as_ref()
            .is_none_or(|t| name.to_lowercase().contains(&t.to_lowercase()))
            && self.forced.is_none_or(|f| f == forced)
    }
}

/// A scene and the button focused in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    pub scene: String,
    pub focus: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Menu(Place),
    Playing {
        title: String,
        popup: Option<Place>,
    },
    /// A scene's intro plays; the scene comes after it.
    Intro(Place),
}

/// What the UI should draw: one scene and its visible buttons.
#[derive(Debug)]
pub struct SceneView<'a> {
    pub id: &'a str,
    pub scene: &'a Scene,
    pub buttons: Vec<ButtonView<'a>>,
}

#[derive(Debug)]
pub struct ButtonView<'a> {
    pub button: &'a Button,
    pub focused: bool,
    /// Draw in the "active" state (`selected_if` is true).
    pub selected: bool,
}

pub struct Navigator {
    disc: Disc,
    state: DiscState,
    mode: Mode,
    history: Vec<Place>,
    /// Menu to return to when a title ends.
    return_to: Option<Place>,
    position: f64,
    last_saved: f64,
    out: Vec<Command>,
    /// The last button focused, in whichever scene (a Blu-ray player's
    /// selected-button register): a scene reopens on it if it is its own.
    last_focus: Option<Place>,
    /// Scenes whose intro has played since the disc was inserted.
    intros_seen: std::collections::HashSet<String>,
    /// The player's language (ISO 639-2, or empty): the built-in `player_language` variable.
    player_language: String,
}

impl Navigator {
    /// Takes a validated disc and its saved state. Adds an auto menu if the
    /// disc has none. Call [`start`](Self::start) next.
    pub fn new(mut disc: Disc, mut state: DiscState) -> Self {
        auto::ensure_menu(&mut disc);

        // Saved values win over defaults, but only if still valid for this disc.
        let mut vars = disc.vars.clone();
        for (k, v) in std::mem::take(&mut state.vars) {
            if vars.contains_key(&k) && var_value_ok(&disc, &k, &v) {
                vars.insert(k, v);
            }
        }
        state.vars = vars;
        state.watched.retain(|t| disc.titles.contains_key(t));
        if state
            .resume
            .as_ref()
            .is_some_and(|r| !disc.titles.contains_key(&r.title))
        {
            state.resume = None;
        }

        let top = disc.top_menu.clone().unwrap_or_default();
        let mut nav = Navigator {
            disc,
            state,
            mode: Mode::Menu(Place {
                scene: top.clone(),
                focus: String::new(),
            }),
            history: Vec::new(),
            return_to: None,
            position: 0.0,
            last_saved: 0.0,
            out: Vec::new(),
            last_focus: None,
            intros_seen: Default::default(),
            player_language: String::new(),
        };
        nav.mode = Mode::Menu(nav.place(&top));
        nav
    }

    /// Run `first_play`. With none, the top menu (already current) stays up,
    /// after its intro if it has one.
    /// The player's language setting, ISO 639-2 (`eng`) or empty: what a disc's
    /// `player_language` variable reads. Set it before [`start`](Self::start).
    pub fn set_player_language(&mut self, language: &str) {
        self.player_language = language.to_string();
    }

    pub fn start(&mut self) -> Vec<Command> {
        let first_play = self.disc.first_play.clone();
        if first_play.is_empty()
            && let Mode::Menu(place) = self.mode.clone()
        {
            self.enter(place);
        }
        self.run(&first_play);
        std::mem::take(&mut self.out)
    }

    pub fn disc(&self) -> &Disc {
        &self.disc
    }

    pub fn state(&self) -> &DiscState {
        &self.state
    }

    pub fn mode(&self) -> &Mode {
        &self.mode
    }

    pub fn handle(&mut self, input: Input) -> Vec<Command> {
        if let Mode::Intro(place) = &self.mode {
            // OK or Back skips an intro; the menu keys still work.
            match input {
                Input::IntroEnded | Input::Ok | Input::Back => {
                    self.mode = Mode::Menu(place.clone());
                    return std::mem::take(&mut self.out);
                }
                Input::TopMenu | Input::SkipToMain => {}
                _ => return Vec::new(),
            }
        }
        match input {
            Input::Up | Input::Down | Input::Left | Input::Right => self.move_focus(input),
            Input::Ok => {
                if let Some(b) = self.focused_button() {
                    let actions = b.actions.clone();
                    self.run(&actions);
                }
            }
            Input::Back => self.back_input(),
            Input::Popup => self.toggle_popup(),
            Input::TopMenu => {
                if let Some(top) = self.disc.top_menu.clone() {
                    self.goto(&top);
                }
            }
            Input::SkipToMain => {
                let main = self.disc.main.clone();
                self.play(&main, 0.0);
            }
            Input::TitleEnded => self.title_ended(),
            Input::IntroEnded => {}
            Input::Timeout => {
                let actions = self
                    .current_place()
                    .and_then(|p| self.disc.scenes.get(&p.scene))
                    .and_then(|s| s.timeout.as_ref())
                    .map(|t| t.actions.clone());
                if let Some(actions) = actions {
                    self.run(&actions);
                }
            }
        }
        std::mem::take(&mut self.out)
    }

    /// Report the playback position (seconds on the title's timeline).
    /// Fires timeline events and periodically asks for the state to be saved.
    pub fn tick(&mut self, position: f64) -> Vec<Command> {
        let Mode::Playing { title, .. } = &self.mode else {
            return Vec::new();
        };
        let prev = std::mem::replace(&mut self.position, position);
        if let Some(r) = &mut self.state.resume {
            r.position = position;
        }
        if position > prev && position - prev <= MAX_TICK_STEP {
            let actions: Vec<Action> = self.disc.titles[title]
                .events
                .iter()
                .filter(|e| e.at > prev && e.at <= position)
                .flat_map(|e| e.actions.clone())
                .collect();
            self.run(&actions);
        }
        if (position - self.last_saved).abs() >= SAVE_EVERY {
            self.last_saved = position;
            self.out.push(Command::SaveState);
        }
        std::mem::take(&mut self.out)
    }

    /// The scene to draw, or `None` while video plays without the pop-up.
    pub fn view(&self) -> Option<SceneView<'_>> {
        let place = self.current_place()?;
        let (id, scene) = self.disc.scenes.get_key_value(&place.scene)?;
        let buttons = scene
            .buttons
            .iter()
            .filter(|b| self.visible(b))
            .map(|b| ButtonView {
                button: b,
                focused: b.id == place.focus,
                selected: b.selected_if.as_ref().is_some_and(|c| self.eval(c)),
            })
            .collect();
        Some(SceneView { id, scene, buttons })
    }

    /// Current track choice from the `audio` and `subs` variables.
    pub fn tracks(&self) -> TrackSelection {
        let find =
            |defs: &[TrackDef], id: &str| defs.iter().find(|t| t.id == id).map(TrackMatch::of);
        let audio = self
            .state
            .vars
            .get("audio")
            .and_then(|id| find(&self.disc.tracks.audio, id));
        let subtitle = match self.state.vars.get("subs").map(String::as_str) {
            None => Subtitle::Default,
            Some("off") => Subtitle::Off,
            Some(id) => {
                find(&self.disc.tracks.subtitle, id).map_or(Subtitle::Default, Subtitle::Track)
            }
        };
        TrackSelection { audio, subtitle }
    }

    // --- actions -------------------------------------------------------

    fn run(&mut self, actions: &[Action]) {
        for a in actions {
            match a {
                Action::Play(p) => self.play(&p.title, p.at.unwrap_or(0.0)),
                Action::Resume(_) => {
                    if let Some(r) = self.state.resume.clone() {
                        self.play(&r.title, r.position);
                    }
                }
                Action::Goto(scene) => self.goto(scene),
                Action::Set(s) => self.set_var(&s.var, &s.value),
                Action::ClosePopup(_) => self.close_popup(),
                Action::Back(_) => self.back(),
                Action::If(x) => {
                    let branch = if self.eval(&x.cond) {
                        &x.then
                    } else {
                        &x.else_
                    };
                    self.run(branch);
                }
            }
        }
    }

    fn play(&mut self, title: &str, start: f64) {
        if !self.disc.titles.contains_key(title) {
            return;
        }
        if let Mode::Menu(place) | Mode::Intro(place) = &self.mode {
            self.return_to = Some(place.clone());
        }
        self.mode = Mode::Playing {
            title: title.to_string(),
            popup: None,
        };
        self.position = start;
        self.last_saved = start;
        self.state.resume = Some(ResumePoint {
            title: title.to_string(),
            position: start,
        });
        self.out.push(Command::Play {
            title: title.to_string(),
            start,
        });
        self.out.push(Command::SetTracks(self.tracks()));
        self.out.push(Command::SaveState);
    }

    fn goto(&mut self, scene: &str) {
        let Some(overlay) = self.disc.scenes.get(scene).map(|s| s.overlay) else {
            return;
        };
        let place = self.place(scene);
        match &mut self.mode {
            Mode::Playing { popup, .. } if overlay => {
                *popup = Some(place.clone());
                self.last_focus = Some(place);
            }
            Mode::Playing { .. } => {
                // Leaving playback: the resume point already tracks the position.
                self.out.push(Command::Stop);
                self.out.push(Command::SaveState);
                self.history.clear();
                self.enter(place);
            }
            Mode::Menu(current) | Mode::Intro(current) => {
                if current.scene != scene {
                    self.history.push(current.clone());
                    if self.history.len() > MAX_HISTORY {
                        self.history.remove(0);
                    }
                }
                self.enter(place);
            }
        }
    }

    /// Show a (non-overlay) scene: after its intro when that is due.
    fn enter(&mut self, place: Place) {
        let intro = self.disc.scenes.get(&place.scene).and_then(|s| {
            let due = s.intro_every_time || !self.intros_seen.contains(&place.scene);
            s.intro.clone().filter(|_| due)
        });
        match intro {
            Some(file) => {
                self.intros_seen.insert(place.scene.clone());
                self.out.push(Command::PlayIntro { file });
                self.mode = Mode::Intro(place);
            }
            None => {
                self.last_focus = Some(place.clone());
                self.mode = Mode::Menu(place);
            }
        }
    }

    fn set_var(&mut self, var: &str, value: &str) {
        if !self.state.vars.contains_key(var) || !var_value_ok(&self.disc, var, value) {
            return;
        }
        self.state.vars.insert(var.to_string(), value.to_string());
        if matches!(var, "audio" | "subs") && matches!(self.mode, Mode::Playing { .. }) {
            self.out.push(Command::SetTracks(self.tracks()));
        }
        self.out.push(Command::SaveState);
    }

    fn close_popup(&mut self) {
        if let Mode::Playing { popup, .. } = &mut self.mode {
            *popup = None;
        }
    }

    /// The `back` action: close the pop-up, or return to the previous menu.
    fn back(&mut self) {
        match &mut self.mode {
            Mode::Playing { popup, .. } => *popup = None,
            Mode::Menu(_) | Mode::Intro(_) => {
                if let Some(prev) = self.history.pop() {
                    self.mode = Mode::Menu(prev);
                }
            }
        }
    }

    // --- inputs --------------------------------------------------------

    /// Back button: the scene's `back` actions; a pop-up without them closes.
    fn back_input(&mut self) {
        let Some(place) = self.current_place() else {
            return;
        };
        let Some(scene) = self.disc.scenes.get(&place.scene) else {
            return;
        };
        match scene.back.clone() {
            Some(actions) => self.run(&actions),
            None => self.close_popup(),
        }
    }

    fn toggle_popup(&mut self) {
        let Mode::Playing { popup, .. } = &self.mode else {
            return;
        };
        let Mode::Playing { title, .. } = &self.mode else {
            return;
        };
        let own = self.disc.titles.get(title).and_then(|t| t.popup.clone());
        if popup.is_some() {
            self.close_popup();
        } else if let Some(id) = own.or_else(|| self.disc.popup.clone()) {
            let place = self.place(&id);
            self.last_focus = Some(place.clone());
            if let Mode::Playing { popup, .. } = &mut self.mode {
                *popup = Some(place);
            }
        }
    }

    fn title_ended(&mut self) {
        let Mode::Playing { title, .. } = &self.mode else {
            return;
        };
        let title = title.clone();
        self.state.watched.insert(title.clone());
        self.state.resume = None;
        self.out.push(Command::SaveState);

        // Back in the menu that started playback (or the top menu), then on_end.
        let top = self.disc.top_menu.clone().unwrap_or_default();
        let back_to = self.return_to.take().map_or(top, |p| p.scene);
        let place = self.place(&back_to);
        self.last_focus = Some(place.clone());
        self.mode = Mode::Menu(place);
        self.history.clear();
        if let Some(on_end) = self.disc.titles[&title].on_end.clone() {
            self.run(&on_end);
        }
    }

    fn move_focus(&mut self, dir: Input) {
        let Some(place) = self.current_place() else {
            return;
        };
        let Some(scene) = self.disc.scenes.get(&place.scene) else {
            return;
        };
        let mut cur = place.focus.as_str();
        // Follow neighbors past hidden buttons; bounded so cycles can't hang.
        for _ in 0..scene.buttons.len() {
            let Some(b) = scene.buttons.iter().find(|b| b.id == cur) else {
                return;
            };
            let next = match dir {
                Input::Up => &b.up,
                Input::Down => &b.down,
                Input::Left => &b.left,
                _ => &b.right,
            };
            let Some(next) = next.as_deref() else {
                return;
            };
            let Some(nb) = scene.buttons.iter().find(|b| b.id == next) else {
                return;
            };
            if self.visible(nb) {
                let next = next.to_string();
                if let Some(p) = self.current_place_mut() {
                    p.focus = next.clone();
                }
                self.last_focus = self.current_place().cloned();
                return;
            }
            cur = next;
        }
    }

    // --- helpers -------------------------------------------------------

    fn current_place(&self) -> Option<&Place> {
        match &self.mode {
            Mode::Menu(p) => Some(p),
            Mode::Playing { popup, .. } => popup.as_ref(),
            Mode::Intro(_) => None,
        }
    }

    fn current_place_mut(&mut self) -> Option<&mut Place> {
        match &mut self.mode {
            Mode::Menu(p) => Some(p),
            Mode::Playing { popup, .. } => popup.as_mut(),
            Mode::Intro(_) => None,
        }
    }

    fn focused_button(&self) -> Option<&Button> {
        let place = self.current_place()?;
        let b = self
            .disc
            .scenes
            .get(&place.scene)?
            .buttons
            .iter()
            .find(|b| b.id == place.focus)?;
        self.visible(b).then_some(b)
    }

    /// A place in `scene` focused on the button last focused there, else its
    /// default button, or the first visible one if that is hidden.
    fn place(&self, scene: &str) -> Place {
        let remembered = self
            .last_focus
            .as_ref()
            .filter(|p| p.scene == scene)
            .map(|p| &p.focus);
        let focus = self
            .disc
            .scenes
            .get(scene)
            .map(|s| {
                let default = remembered
                    .filter(|_| !s.always_focus)
                    .and_then(|r| s.buttons.iter().find(|b| &b.id == r && self.visible(b)))
                    .or_else(|| {
                        s.buttons
                            .iter()
                            .find(|b| b.id == s.focus && self.visible(b))
                    });
                default
                    .or_else(|| s.buttons.iter().find(|b| self.visible(b)))
                    .map_or_else(|| s.focus.clone(), |b| b.id.clone())
            })
            .unwrap_or_default();
        Place {
            scene: scene.to_string(),
            focus,
        }
    }

    fn visible(&self, b: &Button) -> bool {
        b.visible_if.as_ref().is_none_or(|c| self.eval(c))
    }

    fn eval(&self, c: &Condition) -> bool {
        match c {
            Condition::Eq((var, value)) if var == crate::validate::PLAYER_LANGUAGE => {
                self.player_language == *value
            }
            Condition::Eq((var, value)) => self.state.vars.get(var) == Some(value),
            Condition::Not(c) => !self.eval(c),
            Condition::All(cs) => cs.iter().all(|c| self.eval(c)),
            Condition::Any(cs) => cs.iter().any(|c| self.eval(c)),
            // Nothing to resume while that title is already playing.
            Condition::CanResume(want) => {
                let can = self.state.resume.is_some() && matches!(self.mode, Mode::Menu(_));
                can == *want
            }
            Condition::Watched(t) => self.state.watched.contains(t),
        }
    }
}
