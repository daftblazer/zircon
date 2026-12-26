//! What the overlay window draws over a running game: mouse mode's label and cursor, and the quick
//! dock, a glass panel at the right edge (`docs/zircon.md`, "The quick dock"). [`Dock`] is the
//! dock's state and what the pad does to it; the drawing is [`view`]. The window itself
//! (gamescope's overlay mark, showing and hiding) is the app's.

use std::time::Instant;

use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::{Space, container};
use iced::{Background, Border, Color, Length, Point, Rectangle, Renderer, Theme as IcedTheme};

use crate::dock::{Caps, Filter, FpsLimit, Settings, filter_name};
use crate::motion;
use crate::theme::{self, with_alpha};
use crate::widgets::*;

/// The performance overlay's levels as the dock names them.
const PERF_NAMES: [&str; 4] = ["Off", "FPS", "Normal", "Full"];
const FILTERS: [Filter; 4] = [Filter::Linear, Filter::Nearest, Filter::Fsr, Filter::Nis];
const MAX_SHARPNESS: u8 = 20;
/// The panel's width in units (docs/ui-design.md).
const PANEL_W: f32 = 660.0;

/// What the dock needs to know about the console to decide what it can offer.
#[derive(Debug, Clone, Copy, Default)]
pub struct Facts<'a> {
    pub game: Option<&'a str>,
    /// The input service is running.
    pub input_up: bool,
    /// The game reads the pads itself.
    pub passthrough: bool,
    /// Mouse mode is on.
    pub mouse: bool,
    /// A video disc: no Reset, no save manager.
    pub video: bool,
    /// How many pads are connected (the Controllers row says).
    pub pads: usize,
    /// A pad with Nintendo's letters is read by them in this game.
    pub nintendo: bool,
    /// A handheld's battery, volume and brightness.
    pub handheld: Option<crate::handheld::State>,
}

/// One row of the panel's list, or one row of its Display page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Picks the icon.
    pub id: &'static str,
    pub label: String,
    pub value: String,
    pub enabled: bool,
    /// Why it is greyed out.
    pub reason: String,
}

/// What the dock asks the app to do besides changing itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// The dock closed (the input service is told, and gets the pad back for the game).
    Closed,
    /// New settings for the running game: kept, and applied to gamescope.
    Save(Settings),
    /// Turn mouse mode on or off for this player's pad.
    Mouse {
        slot: u8,
        on: bool,
    },
    /// The full screens take over for Controllers: the game is paused while they are up.
    Controls,
    Saves,
    /// The other button layout (Nintendo, Xbox) for the running game.
    Buttons,
    /// A handheld's volume or brightness, so many steps up or down.
    Handheld {
        what: &'static str,
        by: i32,
    },
    Reset,
    Quit,
}

/// The quick dock: the focused row, the Display page and its focused row, the pad that opened
/// it, the running game's settings and what the session can do.
#[derive(Debug, Clone)]
pub struct Dock {
    pub open: bool,
    pub index: usize,
    pub panel: bool,
    pub row: usize,
    slot: u8,
    pub settings: Settings,
    pub caps: Caps,
    /// When it was closed last (its panel slides out for a moment).
    pub closed_at: Option<Instant>,
    /// The display's refresh rate, for the frame rate limits that follow it.
    pub refresh: u32,
}

impl Dock {
    pub fn new() -> Dock {
        Dock {
            open: false,
            index: 0,
            panel: false,
            row: 0,
            slot: 0,
            settings: Settings::default(),
            caps: Caps { gamescope: false },
            closed_at: None,
            refresh: 60,
        }
    }

    /// The frame rate limits offered: half the display's rate where it is not one of the fixed
    /// limits.
    pub fn fps_choices(&self) -> Vec<FpsLimit> {
        let mut list = vec![
            FpsLimit::Off,
            FpsLimit::Fps30,
            FpsLimit::Fps40,
            FpsLimit::Fps60,
            FpsLimit::Display,
        ];
        let half = self.refresh / 2;
        if half >= 15 && ![30, 40, 60].contains(&half) {
            list.push(FpsLimit::Half);
        }
        list
    }

    pub fn fps_name(&self, v: FpsLimit) -> String {
        match v {
            FpsLimit::Off => "Off".into(),
            FpsLimit::Display => format!("Display rate ({})", self.refresh),
            FpsLimit::Half => format!("Half rate ({})", self.refresh / 2),
            other => format!("{} fps", other.fps(self.refresh)),
        }
    }

    fn entry(id: &'static str, label: &str, value: String, reason: &str) -> Entry {
        Entry {
            id,
            label: label.into(),
            value,
            enabled: reason.is_empty(),
            reason: reason.into(),
        }
    }

    /// The panel's rows, in order: Display, Performance, Controllers, Mouse mode, Saves, Reset game
    /// (a video disc has no Saves and no Reset), then Quit game.
    pub fn items(&self, f: &Facts) -> Vec<Entry> {
        let no_gs = "Needs gamescope: not available in this session";
        let perf_why = if !self.caps.gamescope {
            no_gs
        } else if f.game.is_none() {
            "No game id"
        } else {
            ""
        };
        let disp_why = if !self.caps.gamescope {
            no_gs
        } else if f.game.is_none() {
            "No game id"
        } else {
            ""
        };
        let mouse_why = if !f.input_up {
            "The controller service isn't running"
        } else if f.passthrough {
            "This game reads the pads itself"
        } else {
            ""
        };
        let fps = if self.settings.fps == FpsLimit::Off {
            "No limit".to_string()
        } else {
            self.fps_name(self.settings.fps)
        };
        let pads = f.pads;
        let mut list = vec![
            Self::entry(
                "display",
                "Display",
                format!("{fps} \u{b7} {}", filter_name(self.settings.filter)),
                disp_why,
            ),
            Self::entry(
                "perf",
                "Performance",
                PERF_NAMES[usize::from(self.settings.perf.min(3))].into(),
                perf_why,
            ),
            Self::entry(
                "controls",
                "Controllers",
                match pads {
                    0 => String::new(),
                    1 => "1 pad".into(),
                    n => format!("{n} pads"),
                },
                "",
            ),
            Self::entry(
                "mouse",
                "Mouse mode",
                if f.mouse { "On" } else { "Off" }.into(),
                mouse_why,
            ),
        ];
        // A handheld's own knobs come first. Its panel is drawn larger and holds fewer rows: it has
        // one gamepad and a touch screen, and Reset is Quit and Play.
        if let Some(h) = f.handheld {
            list.retain(|e| !matches!(e.id, "controls" | "mouse"));
            let percent = |v: u8| format!("{v} %");
            list.insert(
                0,
                Self::entry("brightness", "Brightness", percent(h.brightness), ""),
            );
            list.insert(0, Self::entry("sound", "Volume", percent(h.volume), ""));
            list.push(Self::entry(
                "controls",
                "Buttons",
                if f.nintendo { "Nintendo" } else { "Xbox" }.into(),
                if f.input_up {
                    ""
                } else {
                    "The controller service isn't running"
                },
            ));
        }
        if !f.video {
            list.push(Self::entry("saves", "Saves", String::new(), ""));
            if f.handheld.is_none() {
                list.push(Self::entry("reset", "Reset game", String::new(), ""));
            }
        }
        list.push(Self::entry("quit", "Quit game", String::new(), ""));
        list
    }

    /// The Display page's rows.
    pub fn rows(&self) -> Vec<Entry> {
        let s = &self.settings;
        let sharp_ok = matches!(s.filter, Filter::Fsr | Filter::Nis);
        let sharp = match s.sharpness {
            0 => format!("{} (sharpest)", s.sharpness),
            MAX_SHARPNESS => format!("{} (softest)", s.sharpness),
            n => n.to_string(),
        };
        vec![
            Self::entry("fps", "Frame rate", self.fps_name(s.fps), ""),
            Self::entry("filter", "Scaling", filter_name(s.filter).into(), ""),
            Self::entry(
                "sharpness",
                "Sharpness",
                sharp,
                if sharp_ok {
                    ""
                } else {
                    "Sharpness applies to FSR and NIS"
                },
            ),
        ]
    }

    /// A line about the focused entry (why it is greyed out), "" for none.
    pub fn note(&self, f: &Facts) -> String {
        let e = if self.panel {
            self.rows().get(self.row).cloned()
        } else {
            self.items(f).get(self.index).cloned()
        };
        e.filter(|e| !e.enabled).map_or(String::new(), |e| e.reason)
    }

    /// Opens on the first row (`slot`: the pad that asked); `settings` are the game's.
    pub fn open_for(&mut self, slot: u8, settings: Settings, caps: Caps, now: Instant) {
        self.slot = slot;
        self.index = 0;
        self.panel = false;
        self.row = 0;
        self.settings = settings;
        self.caps = caps;
        let _ = now;
        self.open = true;
    }

    /// Closes it (the page it was on stays while the panel slides out).
    pub fn close(&mut self) {
        self.open = false;
    }

    /// What a key does while the dock is up: Up and Down move, A acts, B, Guide or Back + Start
    /// (`combo`) closes it. On the Display page Left and Right change a value and B goes back.
    pub fn nav(&mut self, action: &str, f: &Facts, now: Instant) -> Vec<Effect> {
        if action == "combo" {
            self.close();
            return vec![Effect::Closed];
        }
        if self.panel {
            let rows = self.rows();
            match action {
                "up" => self.row = (self.row + rows.len() - 1) % rows.len(),
                "down" => self.row = (self.row + 1) % rows.len(),
                "left" | "right" => {
                    let step = if action == "right" { 1 } else { -1 };
                    return self.change(&rows[self.row], step).into_iter().collect();
                }
                "accept" | "back" => self.panel = false,
                _ => {}
            }
            return Vec::new();
        }
        let items = self.items(f);
        let n = items.len();
        self.index = self.index.min(n - 1);
        match action {
            "up" => self.index = (self.index + n - 1) % n,
            "down" => self.index = (self.index + 1) % n,
            "back" => {
                self.close();
                return vec![Effect::Closed];
            }
            "left" | "right" | "accept"
                if matches!(items[self.index].id, "sound" | "brightness") =>
            {
                let h = f.handheld.unwrap_or_default();
                let (what, now) = match items[self.index].id {
                    "sound" => ("volume", h.volume),
                    _ => ("brightness", h.brightness),
                };
                // A goes up too, and from the top back to the bottom.
                let by = match action {
                    "left" => -1,
                    "accept" if now >= 100 => -20,
                    _ => 1,
                };
                return vec![Effect::Handheld { what, by }];
            }
            "left" | "right" | "accept"
                if f.handheld.is_some() && items[self.index].id == "controls" =>
            {
                return if f.input_up {
                    vec![Effect::Buttons]
                } else {
                    Vec::new()
                };
            }
            "accept" => return self.activate(&items[self.index], f),
            _ => {}
        }
        let _ = now;
        Vec::new()
    }

    /// A row of the Display panel stepped.
    fn change(&mut self, row: &Entry, step: isize) -> Option<Effect> {
        if !row.enabled {
            return None;
        }
        let cycle = |len: usize, at: usize| (at as isize + step).rem_euclid(len as isize) as usize;
        let mut s = self.settings.clone();
        match row.id {
            "fps" => {
                let choices = self.fps_choices();
                let at = choices.iter().position(|c| *c == s.fps).unwrap_or(0);
                s.fps = choices[cycle(choices.len(), at)];
            }
            "filter" => {
                let at = FILTERS.iter().position(|c| *c == s.filter).unwrap_or(0);
                s.filter = FILTERS[cycle(FILTERS.len(), at)];
            }
            "sharpness" => {
                s.sharpness =
                    (i16::from(s.sharpness) + step as i16).clamp(0, i16::from(MAX_SHARPNESS)) as u8;
            }
            _ => return None,
        }
        self.settings = s.clone();
        Some(Effect::Save(s))
    }

    fn activate(&mut self, item: &Entry, f: &Facts) -> Vec<Effect> {
        let _ = f;
        if !item.enabled {
            return Vec::new();
        }
        let closing = |this: &mut Dock, then: Effect| {
            this.close();
            vec![Effect::Closed, then]
        };
        match item.id {
            "controls" => closing(self, Effect::Controls),
            "mouse" => {
                let (slot, on) = (self.slot, !f.mouse);
                closing(self, Effect::Mouse { slot, on })
            }
            "perf" => {
                let mut s = self.settings.clone();
                s.perf = (s.perf + 1) % PERF_NAMES.len() as u8;
                self.settings = s.clone();
                vec![Effect::Save(s)]
            }
            "display" => {
                self.panel = true;
                self.row = 0;
                Vec::new()
            }
            "reset" => closing(self, Effect::Reset),
            "saves" => closing(self, Effect::Saves),
            "quit" => closing(self, Effect::Quit),
            _ => Vec::new(),
        }
    }

    #[cfg(feature = "walk")]
    /// Everything that tells one dock state from another (the walker's state key).
    pub fn digest(&self, f: &Facts) -> String {
        if !self.open {
            return "closed".into();
        }
        if self.panel {
            let rows = self.rows();
            let label = rows.get(self.row).map_or("", |r| r.label.as_str());
            format!("panel#{}:{label}:{:?}", self.row, self.settings)
        } else {
            let items = self.items(f);
            let label = items.get(self.index).map_or("", |r| r.label.as_str());
            format!(
                "list#{}:{label}:{:?}:{}:{:?}:{}",
                self.index, self.settings, f.mouse, f.handheld, f.nintendo
            )
        }
    }
}

impl Default for Dock {
    fn default() -> Self {
        Dock::new()
    }
}

// ---- drawing ----

/// What the panel's head says about the running game.
pub struct Head<'a> {
    pub title: &'a str,
    /// Where its saves go ("Card A"); "" when the console doesn't say.
    pub saves_to: &'a str,
    /// The game's art (its disc label), once it is loaded.
    pub art: Option<iced::widget::image::Handle>,
}

/// The battery with or without the charging bolt.
pub fn battery_icon(h: Option<crate::handheld::State>) -> &'static str {
    if h.is_some_and(|h| h.charging) {
        "charging"
    } else {
        "battery"
    }
}

/// The overlay's whole picture: mouse mode's label and cursor, the dock. Transparent elsewhere.
pub fn view<'a>(
    cx: &Cx,
    dock: &Dock,
    f: &Facts,
    head: &Head,
    perf: &crate::perfbar::Perf,
    pointer: Option<(f32, f32)>,
    mouse_label: bool,
) -> El<'a> {
    let mut l: Vec<El> = vec![Space::new().width(Length::Fill).height(Length::Fill).into()];
    if let Some(bar) = crate::perfbar::view(cx, perf) {
        l.push(bar);
    }
    if mouse_label {
        l.push(mouse_mode_label(cx));
    }
    let shown = dock_progress(cx, dock);
    if shown > 0.0 {
        l.push(dock_view(cx, dock, f, head, shown));
    }
    if let Some((px, py)) = pointer {
        l.push(cursor(cx, px, py));
    }
    layers(l)
}

/// "Mouse mode", top middle.
fn mouse_mode_label<'a>(cx: &Cx) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let content = iced::widget::row![
        disc(16.0 * u, t.accent),
        txt_w("Mouse mode", 30.0 * u, t.text, Weight::Semi),
        txt("Hold Guide to leave", 22.0 * u, t.text_dim),
    ]
    .spacing(18.0 * u)
    .align_y(iced::Alignment::Center);
    // As wide as its content, with the same room on both sides.
    let pill = container(content)
        .height(64.0 * u)
        .align_y(iced::Alignment::Center)
        .padding(iced::Padding {
            left: 32.0 * u,
            right: 32.0 * u,
            ..iced::Padding::ZERO
        })
        .style({
            let (fill, edge) = (t.dock_bar, t.panel_edge);
            move |_| container::Style {
                background: Some(Background::Color(fill)),
                border: Border {
                    radius: (32.0 * u).into(),
                    width: 2.0 * u,
                    color: edge,
                },
                ..container::Style::default()
            }
        });
    at_top_center(36.0 * u, pill)
}

/// The pointer: an arrow whose tip is at (px, py), 0..1 across and down.
struct Arrow {
    scale: f32,
    rim: Color,
}

impl<M> canvas::Program<M> for Arrow {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &Renderer,
        _theme: &IcedTheme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let s = self.scale;
        let p = |x: f32, y: f32| Point::new(x * s, y * s);
        let path = Path::new(|b| {
            b.move_to(p(2.0, 2.0));
            for (x, y) in [
                (2.0, 50.0),
                (14.0, 39.0),
                (24.0, 61.0),
                (33.0, 57.0),
                (23.0, 36.0),
                (40.0, 36.0),
            ] {
                b.line_to(p(x, y));
            }
            b.close();
        });
        // Pure white with a dark rim: the pointer must read over any game (the overlay test
        // looks for it).
        frame.fill(&path, Color::WHITE);
        frame.stroke(
            &path,
            Stroke::default()
                .with_color(self.rim)
                .with_width(4.0 * s)
                .with_line_join(canvas::LineJoin::Round),
        );
        vec![frame.into_geometry()]
    }
}

fn cursor<'a>(cx: &Cx, px: f32, py: f32) -> El<'a> {
    let u = cx.u;
    let (w, h) = (48.0 * u, 64.0 * u);
    let arrow = Canvas::new(Arrow {
        scale: h / 64.0,
        rim: cx.look.accent_ink,
    })
    .width(w)
    .height(h);
    at(px * cx.w, py * cx.h, arrow)
}

/// The three small bars that show the Performance level (0 off .. 3 full), ending at the right;
/// each fades to its new state.
fn pips<'a>(cx: &Cx, level: u8, color: Color) -> El<'a> {
    let u = cx.u;
    let mut r = iced::widget::row![].spacing(8.0 * u);
    for i in 0..3u8 {
        let lit = motion::track(
            cx.win,
            motion::key(&("dock-pip", i)),
            if i < level { 1.0 } else { 0.0 },
            cx.now,
            motion::FOCUS_MS,
            Ease::OutCubic,
        );
        r = r.push(rect(
            12.0 * u,
            24.0 * u,
            4.0 * u,
            with_alpha(color, color.a * lerp(0.25, 0.95, lit)),
        ));
    }
    r.into()
}

/// How far the dock is up, 0 (gone) to 1 (there): it arrives in `PANE_IN_MS` and leaves faster.
pub fn dock_progress(cx: &Cx, dock: &Dock) -> f32 {
    let (ms, ease) = if dock.open {
        (motion::PANE_IN_MS, Ease::OutCubic)
    } else {
        (motion::PANE_OUT_MS, Ease::InCubic)
    };
    let open = if dock.open { 1.0 } else { 0.0 };
    motion::enter(
        cx.win,
        motion::key(&"dock-open"),
        0.0,
        open,
        cx.now,
        ms,
        ease,
    )
}

/// The dock: a glass panel at the right edge, full height inside the safe margin; the game keeps
/// running at its left. It slides in from the right edge and out again; the list of rows and the
/// Display page slide past each other inside it.
fn dock_view<'a>(cx: &Cx, dock: &Dock, f: &Facts, head: &Head, shown: f32) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    // The larger rows of a handheld need the panel's height.
    let margin = if f.handheld.is_some() { 16.0 } else { 56.0 } * u;
    let (pw, ph) = (PANEL_W * u, cx.h - 2.0 * margin);
    let (px, py) = (cx.w - margin - pw, margin);
    // The page: 0 the list, 1 the Display page.
    let page = motion::track(
        cx.win,
        motion::key(&"dock-page"),
        if dock.panel { 1.0 } else { 0.0 },
        cx.now,
        motion::PANE_IN_MS,
        Ease::OutCubic,
    );
    let slide = 70.0 * u;
    let mut pages: Vec<El> = Vec::new();
    // The old page leaves in the first half, the new one arrives in the second (two pages at once
    // would be a mess of overlapping rows).
    if page < 0.5 {
        let a = 1.0 - 2.0 * page;
        let pcx = Cx {
            look: cx.look.faded(a),
            ..*cx
        };
        pages.push(at(
            -page * slide,
            0.0,
            list_page(&pcx, dock, f, head, pw, ph),
        ));
    }
    if page > 0.5 {
        let pcx = Cx {
            look: cx.look.faded(2.0 * page - 1.0),
            ..*cx
        };
        pages.push(at(
            (1.0 - page) * slide,
            0.0,
            display_page(&pcx, dock, f, pw, ph),
        ));
    }
    let body = container(layers_sized(pw, ph, pages))
        .width(pw)
        .height(ph)
        .clip(true);
    // Arriving: from the right edge of the screen; the tint comes with it.
    let dx = (1.0 - shown) * (pw + margin);
    let pcx = Cx {
        look: cx.look.faded((shown * 2.0).min(1.0)),
        ..*cx
    };
    let tint = pcx.look.dock_bar;
    let _ = t;
    let pane: El = glass_over(&pcx, tint, pw, ph, theme::RADIUS_PANE, body);
    // The panel is laid out where it ends up and drawn pushed aside (laying it out against the
    // screen's edge would squeeze it and wrap its text while it slides in).
    let pane: El = if dx > 0.5 {
        iced::widget::float(pane)
            .translate(move |_, _| iced::Vector::new(dx, 0.0))
            .into()
    } else {
        pane
    };
    at(px, py, pane)
}

/// The Display page: a back chevron, the title, who it is for, the rows.
fn display_page<'a>(cx: &Cx, dock: &Dock, f: &Facts, pw: f32, ph: f32) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let inner_w = pw - 40.0 * u;
    let foot_y = ph - 96.0 * u;
    let mut p: Vec<El> = Vec::new();
    p.push(at(36.0 * u, 50.0 * u, icon("back", 40.0 * u, t.text_dim)));
    p.push(at(
        92.0 * u,
        40.0 * u,
        container(txt_w("Display", 40.0 * u, t.text, Weight::Semi))
            .height(60.0 * u)
            .align_y(iced::Alignment::Center),
    ));
    let sub = "for this game";
    p.push(at(
        pw - 36.0 * u - text_width(sub, 26.0 * u),
        52.0 * u,
        txt(sub, 26.0 * u, t.text_label),
    ));
    p.push(at(36.0 * u, 150.0 * u, rule(cx, pw - 72.0 * u)));
    let rows_e = dock.rows();
    let mut shown: Vec<Row> = rows_e
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let detail = if r.id == "sharpness" {
                // The number only; the meter is beside it.
                r.value.clone()
            } else if dock.row == i && r.enabled {
                format!("\u{2039}  {}  \u{203a}", r.value)
            } else {
                r.value.clone()
            };
            Row::new(r.label.clone()).detail(detail).enabled(r.enabled)
        })
        .collect();
    let st = ListState::keyed(cx, "dock-rows", dock.row.min(shown.len() - 1), true);
    shown.shrink_to_fit();
    p.push(at(20.0 * u, 170.0 * u, menu_list(cx, &shown, &st, inner_w)));
    if let Some(i) = rows_e.iter().position(|r| r.id == "sharpness") {
        // The meter takes the ink of the row it is on as the plate glides over it.
        let (geo, _) = row_geometry(u, &shown);
        let (top, h) = geo[i];
        let plate_top = st.pos(cx.now);
        let w = plate_cover(plate_top, &geo, i);
        let ink = mix_color(t.text, t.accent_ink, w);
        let mw = 190.0 * u;
        let value_w = text_width(&rows_e[i].value, 28.0 * u);
        let frac = f32::from(dock.settings.sharpness) / f32::from(MAX_SHARPNESS);
        let frac = motion::track(
            cx.win,
            motion::key(&"dock-sharp"),
            frac,
            cx.now,
            motion::VALUE_MS,
            Ease::OutCubic,
        );
        p.push(at(
            20.0 * u + inner_w - 32.0 * u - value_w - 24.0 * u - mw,
            170.0 * u + top + h / 2.0 - 3.0 * u,
            meter_ink(cx, mw, 6.0 * u, frac, ink, w),
        ));
    }
    foot(
        cx,
        dock,
        f,
        &mut p,
        pw,
        ph,
        foot_y,
        &[("\u{2190}\u{2192}", "Change"), ("B", "Back")],
    );
    layers_sized(pw, ph, p)
}

/// How much of row `i` the plate (at row position `pos`) covers, 0..1.
fn plate_cover(pos: f32, geo: &[(f32, f32)], i: usize) -> f32 {
    let p = pos.clamp(0.0, geo.len() as f32 - 1.0);
    let (a, b) = (
        p.floor() as usize,
        (p.floor() as usize + 1).min(geo.len() - 1),
    );
    let (top, h) = (
        lerp(geo[a].0, geo[b].0, p.fract()),
        lerp(geo[a].1, geo[b].1, p.fract()),
    );
    let (rt, rh) = geo[i];
    (((top + h).min(rt + rh) - top.max(rt)).max(0.0) / rh).clamp(0.0, 1.0)
}

/// Why the focused entry is greyed out, above the foot, then the foot's rule and hints.
#[allow(clippy::too_many_arguments)]
fn foot(
    cx: &Cx,
    dock: &Dock,
    f: &Facts,
    p: &mut Vec<El<'_>>,
    pw: f32,
    _ph: f32,
    foot_y: f32,
    keys: &[(&str, &str)],
) {
    let (u, t) = (cx.u, &cx.look);
    let note = dock.note(f);
    if !note.is_empty() {
        p.push(at(
            36.0 * u,
            foot_y - 70.0 * u,
            container(
                txt(note, 24.0 * u, t.warm)
                    .width(Length::Fixed(pw - 72.0 * u))
                    .line_height(iced::widget::text::LineHeight::Relative(1.3)),
            )
            .height(60.0 * u)
            .align_y(iced::alignment::Vertical::Bottom),
        ));
    }
    p.push(at(36.0 * u, foot_y, rule(cx, pw - 72.0 * u)));
    p.push(at_br(36.0 * u, 28.0 * u, hints(cx, keys)));
}

/// The list page: the head (art, title, saves, clock), the rows, Quit game apart at the bottom.
fn list_page<'a>(cx: &Cx, dock: &Dock, f: &Facts, head: &Head, pw: f32, ph: f32) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let inner_w = pw - 40.0 * u;
    let foot_y = ph - 96.0 * u;
    // A handheld's seven larger rows just fit above the hints.
    let (top, apart) = if f.handheld.is_some() {
        (146.0 * u, 20.0 * u)
    } else {
        (170.0 * u, 36.0 * u)
    };
    let mut p: Vec<El> = Vec::new();
    // The head: the game's art, its title, where its saves go, the clock.
    let art: El = match &head.art {
        Some(h) => iced::widget::image(h.clone())
            .width(88.0 * u)
            .height(88.0 * u)
            .content_fit(iced::ContentFit::Cover)
            .border_radius(theme::RADIUS_ROW * u)
            .opacity(t.fade)
            .into(),
        None => layers_sized(
            88.0 * u,
            88.0 * u,
            vec![
                at(
                    0.0,
                    0.0,
                    rect(88.0 * u, 88.0 * u, theme::RADIUS_ROW * u, t.surface),
                ),
                at(24.0 * u, 24.0 * u, icon("console", 40.0 * u, t.text_dim)),
            ],
        ),
    };
    p.push(at(36.0 * u, 36.0 * u, art));
    let clock = clock_text();
    let title_w = pw - 146.0 * u - 36.0 * u - text_width(&clock, 28.0 * u) - 24.0 * u;
    p.push(at(
        146.0 * u,
        36.0 * u,
        container(txt_w(
            elide(head.title, 34.0 * u, title_w),
            34.0 * u,
            t.text,
            Weight::Semi,
        ))
        .height(48.0 * u)
        .align_y(iced::Alignment::Center),
    ));
    p.push(at(
        pw - 36.0 * u - text_width(&clock, 28.0 * u),
        40.0 * u,
        txt(clock, 28.0 * u, t.text),
    ));
    if let Some(b) = f.handheld.and_then(|h| h.battery) {
        let s = format!("{b} %");
        let w = text_width(&s, 25.0 * u);
        p.push(at(
            pw - 36.0 * u - w,
            88.0 * u,
            txt(s, 25.0 * u, t.text_dim),
        ));
        p.push(at(
            pw - 36.0 * u - w - 40.0 * u,
            89.0 * u,
            icon(battery_icon(f.handheld), 32.0 * u, t.text_dim),
        ));
    }
    if !head.saves_to.is_empty() && f.handheld.is_none() {
        p.push(at(144.0 * u, 92.0 * u, icon("card", 28.0 * u, t.text_dim)));
        p.push(at(
            180.0 * u,
            88.0 * u,
            txt(
                elide(head.saves_to, 25.0 * u, pw - 180.0 * u - 36.0 * u),
                25.0 * u,
                t.text_dim,
            ),
        ));
    }
    p.push(at(36.0 * u, 150.0 * u, rule(cx, pw - 72.0 * u)));

    let items = dock.items(f);
    let n = items.len();
    let idx = dock.index.min(n - 1);
    let quit_i = n - 1;
    let main: Vec<Row> = items[..quit_i]
        .iter()
        .map(|e| {
            let detail = if e.id == "perf" {
                String::new()
            } else {
                e.value.clone()
            };
            Row::new(e.label.clone())
                .icon(e.id)
                .detail(detail)
                .enabled(e.enabled)
        })
        .collect();
    let quit = vec![Row::new(items[quit_i].label.clone()).icon("quit")];
    let (geo, list_h) = row_geometry(u, &main);
    let st = ListState::keyed(cx, "dock-main", idx.min(quit_i - 1), idx < quit_i);
    p.push(at(20.0 * u, top, menu_list(cx, &main, &st, inner_w)));
    // Performance: its level as three small bars at the right, the name of the level left of them.
    if let Some(i) = items.iter().position(|e| e.id == "perf") {
        let w = plate_cover(st.pos(cx.now), &geo, i) * st.plate_alpha(cx.now);
        let base = if items[i].enabled {
            t.text
        } else {
            with_alpha(t.text, 0.4 * t.text.a)
        };
        let ink = mix_color(base, t.accent_ink, w);
        let value_ink = mix_color(
            with_alpha(t.text, 0.65 * t.text.a),
            with_alpha(t.accent_ink, 0.75 * t.accent_ink.a),
            w,
        );
        let y = top + geo[i].0 + geo[i].1 / 2.0;
        let right = 20.0 * u + inner_w - 32.0 * u;
        p.push(at(
            right - 52.0 * u,
            y - 12.0 * u,
            pips(cx, dock.settings.perf.min(3), ink),
        ));
        let v = &items[i].value;
        p.push(at(
            right - 76.0 * u - text_width(v, 28.0 * u),
            y - 20.0 * u,
            txt(v.clone(), 28.0 * u, value_ink),
        ));
    }
    let quit_y = top + list_h + apart;
    p.push(at(36.0 * u, quit_y - apart / 2.0, rule(cx, pw - 72.0 * u)));
    let qst = ListState::keyed(cx, "dock-quit", 0, idx == quit_i);
    p.push(at(20.0 * u, quit_y, menu_list(cx, &quit, &qst, inner_w)));
    foot(
        cx,
        dock,
        f,
        &mut p,
        pw,
        ph,
        foot_y,
        if matches!(items[idx].id, "sound" | "brightness") {
            &[("\u{2190}\u{2192}", "Change"), ("B", "Close")]
        } else {
            &[("A", "Change"), ("B", "Close")]
        },
    );
    layers_sized(pw, ph, p)
}

/// A meter drawn in the ink of the row it sits on (`w`: how much a focus plate covers the row, so
/// the track follows the plate's colour).
fn meter_ink<'a>(cx: &Cx, w: f32, h: f32, frac: f32, ink: Color, covered: f32) -> El<'a> {
    let track = with_alpha(ink, lerp(0.14, 0.25, covered) * ink.a);
    let fill = (w * frac.clamp(0.0, 1.0)).max(if frac > 0.0 { h } else { 0.0 });
    let _ = cx;
    layers_sized(
        w,
        h,
        vec![
            at(0.0, 0.0, rect(w, h, h / 2.0, track)),
            at(0.0, 0.0, rect(fill.min(w), h, h / 2.0, ink)),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(game: Option<&str>) -> Facts<'_> {
        Facts {
            game,
            input_up: true,
            ..Facts::default()
        }
    }

    fn open(caps: Caps) -> Dock {
        let mut d = Dock::new();
        d.open_for(0, Settings::default(), caps, Instant::now());
        d
    }

    const GS: Caps = Caps { gamescope: true };

    #[test]
    fn the_panel_lists_the_rows_of_the_design() {
        let d = open(GS);
        let ids: Vec<_> = d.items(&facts(Some("g"))).iter().map(|e| e.id).collect();
        assert_eq!(
            ids,
            [
                "display", "perf", "controls", "mouse", "saves", "reset", "quit"
            ]
        );
        let mut v = facts(Some("g"));
        v.video = true;
        assert_eq!(d.items(&v).len(), 5);
    }

    #[test]
    fn a_handheld_has_volume_and_brightness_first() {
        let mut d = open(GS);
        let mut f = facts(Some("g"));
        f.handheld = Some(crate::handheld::State {
            battery: Some(97),
            charging: false,
            volume: 40,
            brightness: 50,
        });
        let ids: Vec<_> = d.items(&f).iter().map(|e| e.id).collect();
        assert_eq!(
            ids,
            [
                "sound",
                "brightness",
                "display",
                "perf",
                "controls",
                "saves",
                "quit"
            ]
        );
        let now = Instant::now();
        let step = |what, by| vec![Effect::Handheld { what, by }];
        assert_eq!(d.nav("right", &f, now), step("volume", 1));
        assert_eq!(d.nav("accept", &f, now), step("volume", 1));
        f.handheld.as_mut().unwrap().volume = 100;
        assert_eq!(d.nav("accept", &f, now), step("volume", -20));
        d.nav("down", &f, now);
        assert_eq!(d.nav("left", &f, now), step("brightness", -1));
        d.nav("down", &f, now);
        assert!(d.nav("left", &f, now).is_empty());
        d.nav("down", &f, now);
        d.nav("down", &f, now);
        assert_eq!(d.nav("accept", &f, now), vec![Effect::Buttons]);
        assert!(d.open);
    }

    #[test]
    fn greyed_items_say_why_and_do_nothing() {
        let mut d = open(Caps { gamescope: false });
        let f = facts(Some("g"));
        let now = Instant::now();
        d.nav("down", &f, now);
        assert_eq!(d.index, 1);
        assert!(d.note(&f).starts_with("Needs gamescope"));
        assert!(d.nav("accept", &f, now).is_empty());
        assert!(d.open);
    }

    #[test]
    fn display_panel_steps_and_saves() {
        let mut d = open(GS);
        let f = facts(Some("g"));
        let now = Instant::now();
        d.nav("accept", &f, now);
        assert!(d.panel);
        let fx = d.nav("right", &f, now);
        assert_eq!(d.settings.fps, FpsLimit::Fps30);
        assert!(matches!(fx.as_slice(), [Effect::Save(s)] if s.fps == FpsLimit::Fps30));
        // Sharpness is greyed with the linear filter.
        d.nav("down", &f, now);
        d.nav("down", &f, now);
        assert!(d.nav("right", &f, now).is_empty());
        d.nav("up", &f, now);
        d.nav("right", &f, now);
        assert_eq!(d.settings.filter, Filter::Nearest);
        d.nav("back", &f, now);
        assert!(!d.panel && d.open);
        assert_eq!(d.nav("back", &f, now), vec![Effect::Closed]);
    }

    #[test]
    fn half_rate_is_offered_where_it_is_not_a_fixed_limit() {
        let mut d = Dock::new();
        d.refresh = 144;
        assert!(d.fps_choices().contains(&FpsLimit::Half));
        d.refresh = 120;
        assert!(!d.fps_choices().contains(&FpsLimit::Half));
        assert_eq!(d.fps_name(FpsLimit::Display), "Display rate (120)");
    }

    #[test]
    fn performance_steps_in_place_and_quit_is_last() {
        let mut d = open(GS);
        let f = facts(Some("g"));
        let now = Instant::now();
        d.nav("down", &f, now);
        let fx = d.nav("accept", &f, now);
        assert!(matches!(fx.as_slice(), [Effect::Save(s)] if s.perf == 1));
        assert!(d.open);
        // Up from the first row wraps to Quit game.
        d.nav("up", &f, now);
        d.nav("up", &f, now);
        assert_eq!(d.index, 6);
        assert_eq!(d.nav("accept", &f, now), vec![Effect::Closed, Effect::Quit]);
    }

    #[test]
    fn mouse_mode_goes_to_the_pad_that_opened_the_dock() {
        let mut d = Dock::new();
        d.open_for(1, Settings::default(), GS, Instant::now());
        let f = facts(Some("g"));
        let now = Instant::now();
        for _ in 0..3 {
            d.nav("down", &f, now);
        }
        let fx = d.nav("accept", &f, now);
        assert_eq!(
            fx,
            vec![Effect::Closed, Effect::Mouse { slot: 1, on: true }]
        );
    }
}
