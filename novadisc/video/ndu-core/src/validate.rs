//! Semantic checks that serde can't express: references between titles,
//! scenes, buttons and variables, and (optionally) that files exist.

use std::collections::HashSet;
use std::fmt;
use std::path::{Component, Path};

use crate::manifest::*;
use crate::registry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    /// JSON-ish location, e.g. `scenes.top.buttons[play].down`.
    pub path: String,
    pub message: String,
}

impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{sev}: {}: {}", self.path, self.message)
    }
}

/// Validate a manifest. With `ndisc_root`, also check that referenced files
/// exist (missing files are warnings, so a manifest can be written first).
pub fn validate(disc: &Disc, ndisc_root: Option<&Path>) -> Vec<Issue> {
    let mut v = Validator {
        disc,
        root: ndisc_root,
        issues: Vec::new(),
        missing: HashSet::new(),
    };
    v.run();
    v.issues
}

struct Validator<'a> {
    disc: &'a Disc,
    root: Option<&'a Path>,
    issues: Vec<Issue>,
    /// Missing files already reported, so shared files warn once.
    missing: HashSet<String>,
}

impl Validator<'_> {
    fn error(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.issues.push(Issue {
            severity: Severity::Error,
            path: path.into(),
            message: message.into(),
        });
    }

    fn warn(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.issues.push(Issue {
            severity: Severity::Warning,
            path: path.into(),
            message: message.into(),
        });
    }

    fn run(&mut self) {
        let d = self.disc;
        if d.ndu != FORMAT_VERSION {
            self.error(
                "ndu",
                format!(
                    "unsupported format version {:?} (expected {FORMAT_VERSION:?})",
                    d.ndu
                ),
            );
        }
        if !is_uuid(&d.id) {
            self.error(
                "id",
                "must be a UUID like 3b6f1c2e-0000-4000-8000-000000000000",
            );
        }
        if let Some(profile) = &d.profile {
            if !registry::is_known_profile(profile) {
                self.error(
                    "profile",
                    format!(
                        "unknown profile {profile:?} (known: {})",
                        registry::PROFILES.join(", ")
                    ),
                );
            } else {
                for (i, r) in d.requires.iter().enumerate() {
                    if let Some(("codec", name)) = r.split_once(':')
                        && !registry::in_profile(profile, name)
                    {
                        self.error(format!("requires[{i}]"), format!("{name} isn't part of {profile}: a disc with a profile uses only its codecs"));
                    }
                }
            }
        }
        for (i, r) in d.requires.iter().enumerate() {
            if !registry::is_known(r) {
                self.warn(
                    format!("requires[{i}]"),
                    format!("unknown requirement {r:?}"),
                );
            } else if let Some(("codec", name)) = r.split_once(':')
                && registry::codec(name).is_some_and(|c| c.baseline)
            {
                self.warn(
                    format!("requires[{i}]"),
                    format!("{name} is baseline; no need to require it"),
                );
            }
        }
        if d.canvas.width == 0 || d.canvas.height == 0 {
            self.error("canvas", "width and height must be non-zero");
        }
        if let Some(font) = &d.theme.font {
            self.file("theme.font", font);
        }
        for (key, color) in [
            ("text", &d.theme.text),
            ("focus", &d.theme.focus),
            ("active", &d.theme.active),
        ] {
            if let Some(c) = color
                && !is_color(c)
            {
                self.error(
                    format!("theme.{key}"),
                    format!("{c:?} is not #rrggbb or #rrggbbaa"),
                );
            }
        }
        self.tracks();
        self.titles();
        for (i, g) in d.groups.iter().enumerate() {
            for t in &g.titles {
                self.title_ref(format!("groups[{i}].titles"), t);
            }
        }
        self.title_ref("main", &d.main);
        self.actions("first_play", &d.first_play);
        if let Some(top) = &d.top_menu {
            self.scene_ref("top_menu", top);
        }
        if let Some(popup) = &d.popup {
            self.scene_ref("popup", popup);
            if d.scenes.get(popup).is_some_and(|s| !s.overlay) {
                self.error(
                    "popup",
                    format!("scene {popup:?} must have \"overlay\": true"),
                );
            }
        }
        for (id, scene) in &d.scenes {
            self.scene(id, scene);
        }
    }

    fn tracks(&mut self) {
        let d = self.disc;
        for (kind, defs) in [("audio", &d.tracks.audio), ("subtitle", &d.tracks.subtitle)] {
            let mut seen = HashSet::new();
            for (i, t) in defs.iter().enumerate() {
                if !seen.insert(&t.id) {
                    self.error(
                        format!("tracks.{kind}[{i}].id"),
                        format!("duplicate track id {:?}", t.id),
                    );
                }
                if kind == "subtitle" && t.id == "off" {
                    self.error(
                        format!("tracks.{kind}[{i}].id"),
                        "\"off\" is reserved for no subtitles",
                    );
                }
                if t.lang.len() != 3 || !t.lang.chars().all(|c| c.is_ascii_lowercase()) {
                    self.warn(
                        format!("tracks.{kind}[{i}].lang"),
                        format!("{:?} is not an ISO 639-2 code", t.lang),
                    );
                }
            }
        }
        for (var, value) in &d.vars {
            if var == PLAYER_LANGUAGE {
                self.error(
                    format!("vars.{var}"),
                    "is built in (the player's language): don't declare it",
                );
            }
            self.var_value(format!("vars.{var}"), var, value);
        }
    }

    fn titles(&mut self) {
        let d = self.disc;
        if d.titles.is_empty() {
            self.error("titles", "a disc needs at least one title");
        }
        for (id, t) in &d.titles {
            let p = format!("titles.{id}");
            if t.playlist.is_empty() {
                self.error(format!("{p}.playlist"), "playlist is empty");
            }
            for (i, item) in t.playlist.iter().enumerate() {
                let ip = format!("{p}.playlist[{i}]");
                self.file(format!("{ip}.file"), &item.file);
                if item.in_.is_some_and(bad_time) {
                    self.error(format!("{ip}.in"), "must be >= 0");
                }
                if let (Some(a), Some(b)) = (item.in_, item.out)
                    && b <= a
                {
                    self.error(format!("{ip}.out"), "must be after `in`");
                }
            }
            for (i, e) in t.events.iter().enumerate() {
                if bad_time(e.at) {
                    self.error(format!("{p}.events[{i}].at"), "must be >= 0");
                }
                self.actions(format!("{p}.events[{i}].actions"), &e.actions);
            }
            if let Some(on_end) = &t.on_end {
                self.actions(format!("{p}.on_end"), on_end);
            }
            if let Some(popup) = &t.popup {
                self.scene_ref(format!("{p}.popup"), popup);
                if d.scenes.get(popup).is_some_and(|s| !s.overlay) {
                    self.error(
                        format!("{p}.popup"),
                        format!("scene {popup:?} must have \"overlay\": true"),
                    );
                }
            }
        }
    }

    fn scene(&mut self, id: &str, s: &Scene) {
        let p = format!("scenes.{id}");
        if id.starts_with('_') {
            self.error(
                &p,
                "scene ids starting with \"_\" are reserved for the player",
            );
        }
        match &s.background {
            Some(Background::Image(f) | Background::Video(f)) => {
                self.file(format!("{p}.background"), f)
            }
            None if !s.overlay => self.warn(
                format!("{p}.background"),
                "non-overlay scene has no background",
            ),
            None => {}
        }
        if let Some(intro) = &s.intro {
            self.file(format!("{p}.intro"), intro);
        }
        if let Some(t) = &s.timeout {
            if !(t.seconds > 0.0 && t.seconds.is_finite()) {
                self.error(format!("{p}.timeout.seconds"), "must be > 0");
            }
            self.actions(format!("{p}.timeout.actions"), &t.actions);
        }
        for (key, f) in [("fade_in", s.fade_in), ("fade_out", s.fade_out)] {
            if f.is_some_and(|f| !(0.0..=10.0).contains(&f)) {
                self.error(format!("{p}.{key}"), "must be between 0 and 10 seconds");
            }
        }
        let mut ids = HashSet::new();
        for b in &s.buttons {
            if !ids.insert(b.id.as_str()) {
                self.error(format!("{p}.buttons[{}]", b.id), "duplicate button id");
            }
        }
        if s.buttons.is_empty() && s.focus.is_empty() {
            // A still screen (Blu-ray allows menus without buttons).
            self.warn(
                &p,
                "the scene has no buttons: viewers leave it with Back, Top Menu or its timeout",
            );
        } else if !ids.contains(s.focus.as_str()) {
            self.error(
                format!("{p}.focus"),
                format!("no button {:?} in this scene", s.focus),
            );
        }
        let canvas = self.disc.canvas;
        for b in &s.buttons {
            let bp = format!("{p}.buttons[{}]", b.id);
            if b.label.is_none() && b.images.is_none() {
                self.error(&bp, "needs a label or images");
            }
            if let Some(img) = &b.images {
                self.file(format!("{bp}.images.normal"), &img.normal);
                self.file(format!("{bp}.images.focus"), &img.focus);
                if let Some(a) = &img.active {
                    self.file(format!("{bp}.images.active"), a);
                }
            }
            let [x, y, w, h] = b.rect;
            if w == 0 || h == 0 || x + w > canvas.width || y + h > canvas.height {
                self.error(
                    format!("{bp}.rect"),
                    format!(
                        "must be non-empty and inside the {}x{} canvas",
                        canvas.width, canvas.height
                    ),
                );
            }
            for (dir, n) in [
                ("up", &b.up),
                ("down", &b.down),
                ("left", &b.left),
                ("right", &b.right),
            ] {
                if let Some(n) = n {
                    if !ids.contains(n.as_str()) {
                        self.error(
                            format!("{bp}.{dir}"),
                            format!("no button {n:?} in this scene"),
                        );
                    } else if n == &b.id {
                        self.error(format!("{bp}.{dir}"), "button points to itself");
                    }
                }
            }
            if let Some(c) = &b.visible_if {
                self.condition(format!("{bp}.visible_if"), c);
            }
            if let Some(c) = &b.selected_if {
                self.condition(format!("{bp}.selected_if"), c);
            }
            if b.actions.is_empty() {
                self.warn(format!("{bp}.actions"), "button does nothing");
            }
            self.actions(format!("{bp}.actions"), &b.actions);
        }
        if s.buttons.iter().all(|b| b.visible_if.is_some()) && !s.buttons.is_empty() {
            self.warn(
                &p,
                "every button is conditional; the scene may show no buttons",
            );
        }
        if let Some(back) = &s.back {
            self.actions(format!("{p}.back"), back);
        }
    }

    fn actions(&mut self, path: impl Into<String>, actions: &[Action]) {
        let path = path.into();
        for (i, a) in actions.iter().enumerate() {
            let ap = format!("{path}[{i}]");
            match a {
                Action::Play(p) => {
                    self.title_ref(format!("{ap}.play.title"), &p.title);
                    if p.at.is_some_and(bad_time) {
                        self.error(format!("{ap}.play.at"), "must be >= 0");
                    }
                }
                Action::Goto(s) => self.scene_ref(format!("{ap}.goto"), s),
                Action::Set(s) => {
                    if s.var == PLAYER_LANGUAGE {
                        self.error(
                            format!("{ap}.set.var"),
                            "player_language is read-only (the player's language)",
                        );
                    } else if !self.disc.vars.contains_key(&s.var) {
                        self.error(
                            format!("{ap}.set.var"),
                            format!("variable {:?} is not declared in vars", s.var),
                        );
                    }
                    self.var_value(format!("{ap}.set.value"), &s.var, &s.value);
                }
                Action::If(x) => {
                    self.condition(format!("{ap}.if.cond"), &x.cond);
                    self.actions(format!("{ap}.if.then"), &x.then);
                    self.actions(format!("{ap}.if.else"), &x.else_);
                }
                Action::Resume(_) | Action::ClosePopup(_) | Action::Back(_) => {}
            }
        }
    }

    fn condition(&mut self, path: String, c: &Condition) {
        match c {
            Condition::Eq((var, value)) => {
                if var != PLAYER_LANGUAGE && !self.disc.vars.contains_key(var) {
                    self.error(&path, format!("variable {var:?} is not declared in vars"));
                }
                self.var_value(path, var, value);
            }
            Condition::Not(inner) => self.condition(format!("{path}.not"), inner),
            Condition::All(cs) | Condition::Any(cs) => {
                for (i, c) in cs.iter().enumerate() {
                    self.condition(format!("{path}[{i}]"), c);
                }
            }
            Condition::Watched(t) => self.title_ref(format!("{path}.watched"), t),
            Condition::CanResume(_) => {}
        }
    }

    fn var_value(&mut self, path: String, var: &str, value: &str) {
        if !var_value_ok(self.disc, var, value) {
            self.error(path, format!("{value:?} is not a declared {var} track"));
        }
    }

    fn title_ref(&mut self, path: impl Into<String>, id: &str) {
        if !self.disc.titles.contains_key(id) {
            self.error(path, format!("no title {id:?}"));
        }
    }

    fn scene_ref(&mut self, path: impl Into<String>, id: &str) {
        if !self.disc.scenes.contains_key(id) {
            self.error(path, format!("no scene {id:?}"));
        }
    }

    fn file(&mut self, path: impl Into<String>, rel: &str) {
        let path = path.into();
        let p = Path::new(rel);
        if p.is_absolute() || p.components().any(|c| !matches!(c, Component::Normal(_))) {
            self.error(
                path,
                format!("{rel:?} must be a plain relative path inside /NDISC"),
            );
            return;
        }
        if let Some(root) = self.root
            && !root.join(p).is_file()
            && self.missing.insert(rel.to_string())
        {
            self.warn(path, format!("file {rel:?} not found"));
        }
    }
}

/// Times must be finite and non-negative.
fn bad_time(x: f64) -> bool {
    !x.is_finite() || x < 0.0
}

/// The built-in, read-only variable holding the player's language (ISO 639-2, or empty).
pub const PLAYER_LANGUAGE: &str = "player_language";

/// `audio` and `subs` may only hold declared track ids (or "off" for subs).
pub(crate) fn var_value_ok(disc: &Disc, var: &str, value: &str) -> bool {
    let tracks = &disc.tracks;
    match var {
        "audio" => tracks.audio.iter().any(|t| t.id == value),
        "subs" => value == "off" || tracks.subtitle.iter().any(|t| t.id == value),
        _ => true,
    }
}

pub(crate) fn is_uuid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.iter().map(|g| g.len()).eq([8, 4, 4, 4, 12])
        && groups
            .iter()
            .all(|g| g.chars().all(|c| c.is_ascii_hexdigit()))
}

fn is_color(s: &str) -> bool {
    s.strip_prefix('#')
        .is_some_and(|h| (h.len() == 6 || h.len() == 8) && h.chars().all(|c| c.is_ascii_hexdigit()))
}
