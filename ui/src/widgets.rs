//! The pieces every screen is built from: text in the console's font, absolutely placed layers,
//! rounded rectangles, line icons, key hints, status pills, glass panes and the menu list. The
//! sizes and colours are those of docs/ui-design.md (units of a 1080-high screen).

use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Instant;

use iced::widget::{Space, container, pin, row, stack, svg, text};
use iced::{Background, Border, Color, Element, Font, Length, Padding, Pixels, font};

use crate::app::Message;
#[cfg(feature = "walk")]
pub use crate::motion::set_at_rest;
use crate::motion::{self, Win};
pub use crate::motion::{Ease, Tween, ease_in_out_sine, ease_out_cubic, lerp};
use crate::theme::{self, Theme};

pub type El<'a> = Element<'a, Message>;

/// What a screen needs to draw itself: the scale (window height / 1080) and the look.
#[derive(Debug, Clone, Copy)]
pub struct Cx {
    /// Pixels per unit.
    pub u: f32,
    /// The screen's size in pixels.
    pub w: f32,
    pub h: f32,
    /// Tells apart the backdrops drawn in one frame (a scene fading in over another).
    pub bg_id: u32,
    pub look: Theme,
    /// The time of this frame (animations are functions of it).
    pub now: Instant,
    /// When the app started (endless animations are functions of the time since).
    pub epoch: Instant,
    /// The window this frame is drawn in (keyed motion values are per window).
    pub win: Win,
    /// The screen's own slide: pixels it is shifted sideways while it arrives or leaves (a
    /// screen made of [`settings_frame`] moves only its content pane with it).
    pub shift: f32,
    /// How far an arriving dialog is (1: settled); it scales up from 96 %.
    pub pop: f32,
    /// How much of its content a page shows while it changes in place (1: all of it).
    pub content_fade: f32,
}

impl Cx {
    /// The same frame with the look of a page's content (faded while the page arrives).
    pub fn content(&self) -> Cx {
        Cx {
            look: self.look.faded(self.content_fade),
            ..*self
        }
    }
}

/// The look and frame of a dialog's content while it arrives: faded in and popping from 96 %
/// (`name` tells it from other dialogs).
pub fn dialog_cx(cx: &Cx, name: &str) -> Cx {
    dialog_phase(cx, name, true).unwrap_or(*cx)
}

/// The same for a dialog that comes and goes inside a screen: while it is `open` it arrives, and
/// when it closes it keeps being drawn (by the caller, from the state it had) while it fades and
/// shrinks away; `None` once it is gone. Asking again mid-exit turns it around from where it is.
/// Input never waits for it: the screen's own state already says the dialog is closed.
pub fn dialog_phase(cx: &Cx, name: &str, open: bool) -> Option<Cx> {
    let e = motion::presence(cx.win, motion::key(&("dialog", name)), open, cx.now);
    (open || e > 0.0).then(|| Cx {
        look: cx.look.faded(e),
        pop: cx.pop.min(e),
        ..*cx
    })
}

/// The frame of a content pane whose page changes in place: its content fades in ([`Cx::content`])
/// and is shifted ([`settings_frame`] moves it) in the direction of travel. `tag` names the
/// page, `depth` how deep it is.
pub fn page_cx(cx: &Cx, tag: &str, depth: i32) -> Cx {
    let (e, dir) = motion::page(
        motion::key(&"page"),
        motion::key(&tag),
        depth,
        cx.now,
        motion::SCREEN_MS,
    );
    Cx {
        content_fade: cx.content_fade * e,
        shift: cx.shift + dir * (1.0 - e) * PAGE_SHIFT * cx.u,
        ..*cx
    }
}

/// How far a page's content travels while it arrives, in units.
pub const PAGE_SHIFT: f32 = 44.0;

// ---- text ----

pub const FONT_NAME: &str = "Open Sans";

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Weight {
    Light,
    Normal,
    Semi,
    Bold,
}

pub fn font_of(w: Weight) -> Font {
    Font {
        family: font::Family::Name(FONT_NAME),
        weight: match w {
            Weight::Light => font::Weight::Light,
            Weight::Normal => font::Weight::Normal,
            Weight::Semi => font::Weight::Semibold,
            Weight::Bold => font::Weight::Bold,
        },
        ..Font::DEFAULT
    }
}

/// Text of `size` pixels in the console's font.
pub fn txt<'a>(s: impl text::IntoFragment<'a>, size: f32, color: Color) -> text::Text<'a> {
    text(s)
        .size(Pixels(size))
        .font(font_of(Weight::Normal))
        .color(color)
}

pub fn txt_w<'a>(
    s: impl text::IntoFragment<'a>,
    size: f32,
    color: Color,
    w: Weight,
) -> text::Text<'a> {
    text(s).size(Pixels(size)).font(font_of(w)).color(color)
}

/// About how wide `s` is at `size` px (Open Sans' letters average about 0.52 of their height).
pub fn text_width(s: &str, size: f32) -> f32 {
    s.chars().count() as f32 * size * 0.52
}

/// About how wide `s` is in semibold at `size` px (its letters run about 14 % wider).
pub fn text_width_semi(s: &str, size: f32) -> f32 {
    text_width(s, size) * 1.18
}

/// `s` cut to fit `max_px` at `size` px, with an ellipsis.
pub fn elide(s: &str, size: f32, max_px: f32) -> String {
    let fit = (max_px / (size * 0.52)).floor().max(1.0) as usize;
    if s.chars().count() <= fit {
        return s.to_string();
    }
    let mut out: String = s.chars().take(fit.saturating_sub(1)).collect();
    out.push('\u{2026}');
    out
}

/// Text with letters spaced out (`spacing` px between them); iced has no letter spacing.
pub fn spaced<'a>(s: &str, size: f32, spacing: f32, color: Color, w: Weight) -> El<'a> {
    let mut r = row![].spacing(spacing);
    for ch in s.chars() {
        r = r.push(txt_w(ch.to_string(), size, color, w));
    }
    r.into()
}

#[cfg(not(feature = "walk"))]
unsafe extern "C" {
    /// Looks at the system's time zone again (cheap when it is the same).
    safe fn tzset();
}

/// The time as the status pill and the in-game panel show it ("6:42 PM").
pub fn clock_text() -> String {
    #[cfg(feature = "walk")]
    {
        // The walker's pictures must not change with the time of day.
        "6:42 PM".to_string()
    }
    #[cfg(not(feature = "walk"))]
    {
        // SAFETY: time and localtime_r only write the plain values they are given.
        let (h, m) = unsafe {
            // The zone may have been changed since (Settings > System > Time Zone).
            tzset();
            let t = libc::time(std::ptr::null_mut());
            let mut tm: libc::tm = std::mem::zeroed();
            if libc::localtime_r(&t, &mut tm).is_null() {
                return String::new();
            }
            (tm.tm_hour, tm.tm_min)
        };
        let (h12, pm) = (if h % 12 == 0 { 12 } else { h % 12 }, h >= 12);
        format!("{h12}:{m:02} {}", if pm { "PM" } else { "AM" })
    }
}

// ---- layers ----

/// `el` with its top left corner at (x, y) of the area (a layer of a [`layers`] stack); the
/// position may be negative.
pub fn at<'a>(x: f32, y: f32, el: impl Into<El<'a>>) -> El<'a> {
    pin(el)
        .x(x)
        .y(y)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// `el` with its top right corner `right` px from the right edge and `y` from the top.
pub fn at_tr<'a>(right: f32, y: f32, el: impl Into<El<'a>>) -> El<'a> {
    container(el)
        .padding(Padding {
            top: y,
            left: 0.0,
            right,
            bottom: 0.0,
        })
        .align_right(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// `el` with its bottom right corner `right` and `bottom` px from the edges.
pub fn at_br<'a>(right: f32, bottom: f32, el: impl Into<El<'a>>) -> El<'a> {
    container(el)
        .padding(Padding {
            top: 0.0,
            left: 0.0,
            right,
            bottom,
        })
        .align_right(Length::Fill)
        .align_bottom(Length::Fill)
        .into()
}

/// `el` centred horizontally, its top at `y`.
pub fn at_top_center<'a>(y: f32, el: impl Into<El<'a>>) -> El<'a> {
    container(el)
        .padding(Padding {
            top: y,
            left: 0.0,
            right: 0.0,
            bottom: 0.0,
        })
        .center_x(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Layers over each other, filling the space.
pub fn layers<'a>(items: Vec<El<'a>>) -> El<'a> {
    stack(items).width(Length::Fill).height(Length::Fill).into()
}

/// A layer stack of a fixed size (a list's rows, a card's contents).
pub fn layers_sized<'a>(w: f32, h: f32, items: Vec<El<'a>>) -> El<'a> {
    stack(items).width(w).height(h).into()
}

// ---- shapes ----

/// A filled rounded rectangle of a fixed size.
pub fn rect<'a>(w: f32, h: f32, radius: f32, fill: Color) -> container::Container<'a, Message> {
    container(Space::new())
        .width(w)
        .height(h)
        .style(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border {
                radius: radius.into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
}

/// A rounded rectangle with a border, around `content` (or empty).
pub fn boxed<'a>(
    w: f32,
    h: f32,
    radius: f32,
    fill: Color,
    border: Option<(f32, Color)>,
    content: Option<El<'a>>,
) -> container::Container<'a, Message> {
    let c = match content {
        Some(c) => container(c),
        None => container(Space::new()),
    };
    c.width(w).height(h).style(move |_| container::Style {
        background: Some(Background::Color(fill)),
        border: Border {
            radius: radius.into(),
            width: border.map_or(0.0, |b| b.0),
            color: border.map_or(Color::TRANSPARENT, |b| b.1),
        },
        ..container::Style::default()
    })
}

pub fn disc<'a>(size: f32, color: Color) -> container::Container<'a, Message> {
    rect(size, size, size / 2.0, color)
}

// ---- icons ----

/// One set, drawn like the gem: a 24 x 24 grid, one stroke, round caps and joins, dots as
/// zero-length strokes. `controls`, `display`, `perf`, `mouse`, `card`, `reset`, `quit` (an eject
/// mark), `resume`, `back` and `console` are the in-game panel's; the rest match them.
fn icon_path(kind: &str) -> &'static str {
    match kind {
        "resume" => "M8 5.5v13l10.5-6.5Z",
        "controls" => {
            "M7.5 7h9a5 5 0 0 1 0 10h-9a5 5 0 0 1 0-10Z M8 10v4 M6 12h4 M15.2 10.6h.01 M17.4 13.4h.01"
        }
        "mouse" => "M5.5 3.5v15l4-3.6 2.8 5.9 2.6-1.2-2.8-5.8h5.4Z",
        "perf" => "M3 20.5h18 M4 15l4.5-5 3.5 3 4-7 4 4",
        "display" => {
            "M5 4h14a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2Z M8 20.5h8 M12 16v4.5"
        }
        "reset" | "restart" => "M20 12a8 8 0 1 1-2.6-5.9 M20.5 3v5h-5",
        "saves" => "M5 4h11l3 3v12a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V4Z M8.5 4v5h6V4 M8.5 20v-6h7v6",
        "quit" => "M12 4.5l7.5 9.5h-15Z M4.5 19h15",
        "back" => "M14.5 5.5L8 12l6.5 6.5",
        "console" => {
            "M4 8h16a1.5 1.5 0 0 1 1.5 1.5v5A1.5 1.5 0 0 1 20 16H4a1.5 1.5 0 0 1-1.5-1.5v-5A1.5 1.5 0 0 1 4 8Z M6.5 12h7 M17.5 12h.01"
        }
        "gem" => "M8 3h8l5 5v8l-5 5H8l-5-5V8z M8 3l4 5 4-5M3 8h18M12 8v13",
        "gear" => {
            "M10.3 3.5h3.4l.5 2.4 1.6.9 2.3-.8 1.7 2.9-1.8 1.6v1.8l1.8 1.6-1.7 2.9-2.3-.8-1.6.9-.5 2.4h-3.4l-.5-2.4-1.6-.9-2.3.8-1.7-2.9 1.8-1.6v-1.8L4.2 8.9l1.7-2.9 2.3.8 1.6-.9Z \
             M12 9.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z"
        }
        "card" => {
            "M6.5 3h8l4 4v13a1 1 0 0 1-1 1h-11a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Z M9.5 6.5v3 M12.5 6.5v3"
        }
        "power" => "M12 3.5v8 M7 6.8a7.5 7.5 0 1 0 10 0",
        "globe" => {
            "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18Z M3 12h18 M12 3c3 3 3 15 0 18 M12 3c-3 3-3 15 0 18"
        }
        "drive" => {
            "M4 14.5h16v4.5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1Z M4 14.5L6.6 6.8a1 1 0 0 1 .95-.7h8.9a1 1 0 0 1 .95.7L20 14.5 M16.5 17.3h.01 M13.5 17.3h.01"
        }
        "brightness" => {
            "M12 8a4 4 0 1 0 0 8 4 4 0 0 0 0-8Z M12 2.5v2.5 M12 19v2.5 M2.5 12H5 M19 12h2.5 M5.3 5.3l1.8 1.8 M16.9 16.9l1.8 1.8 M5.3 18.7l1.8-1.8 M16.9 7.1l1.8-1.8"
        }
        "battery" => {
            "M4.5 7.5h13a1.5 1.5 0 0 1 1.5 1.5v6a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 3 15V9a1.5 1.5 0 0 1 1.5-1.5Z M21.5 10.5v3 M6.5 10.8v2.4 M10 10.8v2.4 M13.5 10.8v2.4"
        }
        "charging" => {
            "M4.5 7.5h13a1.5 1.5 0 0 1 1.5 1.5v6a1.5 1.5 0 0 1-1.5 1.5h-13A1.5 1.5 0 0 1 3 15V9a1.5 1.5 0 0 1 1.5-1.5Z M21.5 10.5v3 M11.8 8.8L8.8 12.3h4.4l-3 3.4"
        }
        "sound" => "M4 9.5h3.5L12 6v12l-4.5-3.5H4Z M15.5 9a4 4 0 0 1 0 6 M18.3 6.5a8 8 0 0 1 0 11",
        "update" => {
            "M12 20.5a8.5 8.5 0 1 1 0-17 8.5 8.5 0 0 1 0 17Z M12 16V8 M8.5 11.5L12 8l3.5 3.5"
        }
        "look" => "M12 3a9 9 0 1 0 0 18 9 9 0 0 0 0-18Z M12 3v18 M12 7.5h4 M12 12h5 M12 16.5h4",
        "wave" => "M2.5 12C5 4.5 7.5 4.5 10 12c2.5 7.5 5 7.5 7.5 0 1.1-3.3 2.3-4.6 4-4.5",
        "speakers" => {
            "M5 3.5h4a1 1 0 0 1 1 1v15a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1v-15a1 1 0 0 1 1-1Z M15 3.5h4a1 1 0 0 1 1 1v15a1 1 0 0 1-1 1h-4a1 1 0 0 1-1-1v-15a1 1 0 0 1 1-1Z \
             M7 8h.01 M17 8h.01 M7 15.5a1.8 1.8 0 1 0 .01 0 M17 15.5a1.8 1.8 0 1 0 .01 0"
        }
        _ => "",
    }
}

thread_local! {
    static ICONS: RefCell<HashMap<String, svg::Handle>> = RefCell::new(HashMap::new());
}

/// The stroke of every icon, on the 24-unit grid.
const ICON_STROKE: f32 = 1.9;

/// The SVG of an icon: a line drawing on a 24 x 24 grid in white, tinted when drawn.
pub fn icon_svg(kind: &str) -> String {
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path d=\"{}\" fill=\"none\" \
         stroke=\"white\" stroke-width=\"{ICON_STROKE}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/></svg>",
        icon_path(kind)
    )
}

/// A line icon of `size` px in `color`. The renderer tints with the colour's red, green and blue
/// only, so its alpha (a faded look) goes to the icon's opacity.
pub fn icon<'a>(kind: &str, size: f32, color: Color) -> El<'a> {
    let handle = ICONS.with(|c| {
        c.borrow_mut()
            .entry(kind.to_string())
            .or_insert_with(|| svg::Handle::from_memory(icon_svg(kind).into_bytes()))
            .clone()
    });
    svg(handle)
        .width(size)
        .height(size)
        // The fade goes through the opacity alone: the tint stays opaque (the software renderer
        // drew a nearly clear tint at full strength, so a leaving menu's icons outlasted it).
        .opacity(color.a)
        .style(move |_, _| svg::Style {
            color: Some(Color { a: 1.0, ..color }),
        })
        .into()
}

// ---- building blocks ----

/// Bytes as the card status shows them ("12.4 GB free").
pub fn free_text(bytes: u64) -> String {
    if bytes as f64 / 1e9 >= 1.0 {
        format!("{:.1} GB free", bytes as f64 / 1e9)
    } else {
        format!("{} MB free", (bytes as f64 / 1e6).round() as u64)
    }
}

/// Bytes as a size ("3.0 GB", "12 MB").
pub fn size_text(bytes: u64) -> String {
    if bytes as f64 >= 1e12 {
        format!("{:.1} TB", bytes as f64 / 1e12)
    } else if bytes as f64 >= 1e9 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{} MB", ((bytes as f64 / 1e6).round() as u64).max(1))
    }
}

/// A divider line inside a pane: `width` x 2 u, 12 % of the text colour.
pub fn rule<'a>(cx: &Cx, width: f32) -> El<'a> {
    rect(width, 2.0 * cx.u, 1.0 * cx.u, cx.look.hairline).into()
}

/// A meter: a track (the text colour at 14 %) and the accent filling `frac` of it. 4-6 u thin,
/// 8-10 u for progress.
pub fn meter<'a>(cx: &Cx, width: f32, height: f32, frac: f32) -> El<'a> {
    let t = &cx.look;
    let fill = (width * frac.clamp(0.0, 1.0)).max(if frac > 0.0 { height } else { 0.0 });
    layers_sized(
        width,
        height,
        vec![
            at(
                0.0,
                0.0,
                rect(width, height, height / 2.0, alpha_of(t.text, 0.14)),
            ),
            at(
                0.0,
                0.0,
                rect(fill.min(width), height, height / 2.0, t.accent),
            ),
        ],
    )
}

/// A meter whose fill glides to each new value (`key` tells it from the others on screen).
pub fn meter_k<'a>(cx: &Cx, key: u64, width: f32, height: f32, frac: f32) -> El<'a> {
    let shown = motion::track(cx.win, key, frac, cx.now, motion::VALUE_MS, Ease::OutCubic);
    meter(cx, width, height, shown)
}

pub fn alpha_of(c: Color, a: f32) -> Color {
    Color { a: a * c.a, ..c }
}

/// Blends two colours (alpha too).
pub fn mix_color(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: lerp(a.r, b.r, t),
        g: lerp(a.g, b.g, t),
        b: lerp(a.b, b.b, t),
        a: lerp(a.a, b.a, t),
    }
}

/// A toggle: 80 x 42 u, the accent with an ink knob when on, the text colour at 20 % when off.
/// `p` is 0 (off) to 1 (on); between the knob is on its way and the colours are mixed.
pub fn toggle<'a>(cx: &Cx, p: f32) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let (w, h, k) = (80.0 * u, 42.0 * u, 30.0 * u);
    let track = mix_color(alpha_of(t.text, 0.20), t.accent, p);
    let knob = mix_color(alpha_of(t.text, 0.80), alpha_of(t.accent_ink, 0.92), p);
    let kx = lerp(6.0 * u, w - 6.0 * u - k, p);
    layers_sized(
        w,
        h,
        vec![
            at(0.0, 0.0, rect(w, h, h / 2.0, track)),
            at(kx, (h - k) / 2.0, disc(k, knob)),
        ],
    )
}

/// A button: 88 u tall, radius 18; the primary one (or the one with focus) is the accent with
/// ink text, any other the text colour at 14 %.
pub fn button<'a>(cx: &Cx, width: f32, text_: &str, lit: bool) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let (fill, ink, w) = if lit {
        (t.accent, t.accent_ink, Weight::Semi)
    } else {
        (alpha_of(t.text, 0.14), t.text, Weight::Normal)
    };
    container(txt_w(text_.to_string(), 32.0 * u, ink, w))
        .width(width)
        .height(88.0 * u)
        .align_x(iced::alignment::Horizontal::Center)
        .align_y(iced::alignment::Vertical::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border {
                radius: (theme::RADIUS_ROW * u).into(),
                ..Border::default()
            },
            ..container::Style::default()
        })
        .into()
}

/// A plate inside a pane: the text colour at 7 % with its 14 % hairline.
pub fn plate<'a>(cx: &Cx, w: f32, h: f32, radius: f32, content: Option<El<'a>>) -> El<'a> {
    let t = &cx.look;
    boxed(
        w,
        h,
        radius,
        t.surface,
        Some((1.5 * cx.u, t.plate_hair)),
        content,
    )
    .into()
}

/// What a pill or pane lies over: the lattice ground (glass blurs it) or a picture (a plain tint).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Over {
    Lattice,
    Art,
}

/// A pill-shaped or rounded glass pane over the lattice or over art.
fn pane_over<'a>(
    cx: &Cx,
    over: Over,
    w: f32,
    h: f32,
    radius: f32,
    content: impl Into<El<'a>>,
) -> El<'a> {
    match over {
        Over::Lattice => glass(cx, w, h, radius, content),
        Over::Art => glass_over(cx, cx.look.glass_art, w, h, radius, content),
    }
}

/// The card the pill shows: name, free bytes, size if known.
type PillCard = Option<(String, u64, Option<u64>)>;

/// What tells one card's content from another's: its name and whether a meter shows.
type PillShape = (Option<String>, bool);

thread_local! {
    /// The pill's card content (a new one cross-fades with the old) and its clock.
    static PILL_CARD: RefCell<Option<motion::Swap<PillShape, PillCard>>> =
        const { RefCell::new(None) };
    static PILL_CLOCK: RefCell<Option<motion::Swap<String, String>>> = const { RefCell::new(None) };
}

/// Whether the status pill is cross-fading (frames are asked for then).
pub fn pill_busy(now: Instant) -> bool {
    PILL_CARD.with(|m| m.borrow().as_ref().is_some_and(|s| s.running(now)))
        || PILL_CLOCK.with(|m| m.borrow().as_ref().is_some_and(|s| s.running(now)))
}

/// The memory card's status as the pill at the top right: the card icon, its name, a thin meter
/// of the space used (when the card's size is known), the free space, a hairline and the clock.
/// `card` is (name, free bytes, size in bytes if known); `None` is "No memory card". When the
/// card goes in or out its content cross-fades while the width glides; a new minute fades the
/// clock the same way.
pub fn status_pill<'a>(cx: &Cx, card: Option<(&str, u64, Option<u64>)>, over: Over) -> El<'a> {
    let owned: PillCard = card.map(|(n, f, t)| (n.to_string(), f, t));
    let shape: PillShape = (
        card.map(|c| c.0.to_string()),
        card.is_some_and(|c| c.2.is_some_and(|t| t > 0)),
    );
    let (arrive, old) = PILL_CARD.with(|m| {
        let mut m = m.borrow_mut();
        let sw = m.get_or_insert_with(|| motion::Swap::new(shape.clone(), owned.clone()));
        sw.set(shape, owned, cx.now);
        let (k, old) = sw.mix(cx.now);
        (k, old.cloned())
    });
    let clock = clock_text();
    let (clock_arrive, old_clock) = PILL_CLOCK.with(|m| {
        let mut m = m.borrow_mut();
        let sw = m.get_or_insert_with(|| motion::Swap::new(clock.clone(), clock.clone()));
        sw.set(clock.clone(), clock.clone(), cx.now);
        let (k, old) = sw.mix(cx.now);
        (k, old.cloned())
    });
    let (u, h, pad) = (cx.u, 76.0 * cx.u, 30.0 * cx.u);
    let new_cx = Cx {
        look: cx.look.faded(arrive),
        ..*cx
    };
    let (content_w, parts) = pill_content(&new_cx, card, motion::key(&"pill-meter"));
    let cw = text_width(&clock, 28.0 * u);
    // From the right: the clock, 24 u, the hairline (2 u), then the content (it ends in its own gap).
    let w = 2.0 * pad + content_w + 26.0 * u + cw;
    let wa = motion::track(
        cx.win,
        motion::key(&"status-pill"),
        w,
        cx.now,
        motion::MORPH_MS,
        Ease::OutCubic,
    );
    let cell = |x: f32, el: El<'a>| {
        at(
            x,
            0.0,
            container(el).height(h).align_y(iced::Alignment::Center),
        )
    };
    let mut l: Vec<El<'a>> = Vec::new();
    let place = |l: &mut Vec<El<'a>>, parts: Vec<(f32, f32, El<'a>)>, content_w: f32| {
        let mut x = wa - pad - cw - 26.0 * u - content_w;
        for (pw, gap, el) in parts {
            l.push(cell(x, el));
            x += pw + gap;
        }
    };
    place(&mut l, parts, content_w);
    if let Some(old) = old {
        let ocx = Cx {
            look: cx.look.faded(1.0 - arrive),
            ..*cx
        };
        let oc = old.as_ref().map(|(n, f, t)| (n.as_str(), *f, *t));
        let (ow, oparts) = pill_content(&ocx, oc, motion::key(&"pill-meter-old"));
        place(&mut l, oparts, ow);
    }
    l.push(at(
        wa - pad - cw - 26.0 * u,
        (h - 36.0 * u) / 2.0,
        rect(2.0 * u, 36.0 * u, u, cx.look.panel_edge),
    ));
    let clock_el = |text: String, look: Theme| {
        let width = text_width(&text, 28.0 * u);
        cell(wa - pad - width, txt(text, 28.0 * u, look.text).into())
    };
    if let Some(prev) = old_clock {
        l.push(clock_el(prev, cx.look.faded(1.0 - clock_arrive)));
    }
    l.push(clock_el(clock, cx.look.faded(clock_arrive)));
    pane_over(cx, over, wa, h, 38.0, layers_sized(wa, h, l))
}

/// The pill's card content: its width (each part's width and the gap after it) and the parts.
#[allow(clippy::type_complexity)]
fn pill_content<'a>(
    cx: &Cx,
    card: Option<(&str, u64, Option<u64>)>,
    meter_key: u64,
) -> (f32, Vec<(f32, f32, El<'a>)>) {
    let (u, t) = (cx.u, &cx.look);
    let mut parts: Vec<(f32, f32, El<'a>)> = Vec::new();
    // A handheld has no memory cards: its battery is what the pill is for.
    if let Some(h) = crate::handheld::now() {
        let kind = crate::overlay::battery_icon(Some(h));
        parts.push((36.0 * u, 14.0 * u, icon(kind, 36.0 * u, t.text)));
        let s = h.battery.map_or("?".into(), |b| format!("{b} %"));
        parts.push((
            text_width(&s, 28.0 * u),
            24.0 * u,
            txt(s, 28.0 * u, t.text_pill).into(),
        ));
        let w = parts.iter().map(|(w, g, _)| w + g).sum::<f32>();
        return (w, parts);
    }
    let ic_color = if card.is_some() { t.text } else { t.text_dim };
    parts.push((36.0 * u, 14.0 * u, icon("card", 36.0 * u, ic_color)));
    match card {
        Some((name, free, total)) => {
            let n = elide(name, 28.0 * u, 260.0 * u);
            parts.push((
                text_width_semi(&n, 28.0 * u),
                22.0 * u,
                txt_w(n, 28.0 * u, t.text, Weight::Semi).into(),
            ));
            if let Some(total) = total.filter(|t| *t > 0) {
                let used = 1.0 - (free as f32 / total as f32).clamp(0.0, 1.0);
                parts.push((
                    120.0 * u,
                    16.0 * u,
                    meter_k(cx, meter_key, 120.0 * u, 5.0 * u, used),
                ));
            }
            let f = free_text(free);
            parts.push((
                text_width(&f, 24.0 * u),
                24.0 * u,
                txt(f, 24.0 * u, t.text_dim).into(),
            ));
        }
        None => {
            let s = "No memory card";
            parts.push((
                text_width(s, 28.0 * u),
                24.0 * u,
                txt(s, 28.0 * u, t.text_pill).into(),
            ));
        }
    }
    let w = parts.iter().map(|(w, g, _)| w + g).sum::<f32>();
    (w, parts)
}

/// The width a row of key hints takes (an estimate from the label lengths).
pub fn hints_width(cx: &Cx, items: &[(&str, &str)]) -> f32 {
    let u = cx.u;
    let mut w = 0.0;
    for (i, (b, l)) in items.iter().enumerate() {
        if i > 0 {
            w += 44.0 * u;
        }
        w += ring_width(u, b) + 12.0 * u + text_width(l, 27.0 * u);
    }
    w
}

fn ring_width(u: f32, button: &str) -> f32 {
    (44.0 * u).max(button.chars().count() as f32 * 19.0 * u + 12.0 * u)
}

/// Key hints in a row: a ring (the text colour at 16 %, a 30 % hairline) with a bold letter, and
/// the label in 27 u at 85 %.
pub fn hints<'a>(cx: &Cx, items: &[(&str, &str)]) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let mut r = row![].spacing(44.0 * u).align_y(iced::Alignment::Center);
    for (button, label) in items {
        let (rw, rh) = (ring_width(u, button), 44.0 * u);
        let chip = container(txt_w(button.to_string(), 23.0 * u, t.text, Weight::Bold))
            .width(rw)
            .height(rh)
            .align_x(iced::alignment::Horizontal::Center)
            .align_y(iced::alignment::Vertical::Center)
            .style({
                let (c, e) = (t.chip, t.chip_edge);
                move |_| container::Style {
                    background: Some(Background::Color(c)),
                    border: Border {
                        radius: (rh / 2.0).into(),
                        width: 1.5 * u,
                        color: e,
                    },
                    ..container::Style::default()
                }
            });
        r = r.push(
            row![chip, txt(label.to_string(), 27.0 * u, t.text_pill)]
                .spacing(12.0 * u)
                .align_y(iced::Alignment::Center),
        );
    }
    r.into()
}

/// The hint pill at the bottom of the home screen: the hints in a glass pill.
pub fn hint_pill<'a>(cx: &Cx, items: &[(&str, &str)], over: Over) -> El<'a> {
    let u = cx.u;
    let (w, h) = (hints_width(cx, items) + 76.0 * u, 80.0 * u);
    pane_over(
        cx,
        over,
        w,
        h,
        40.0,
        container(hints(cx, items)).center(Length::Fill),
    )
}

// ---- glass ----

/// A frosted glass pane of `w` x `h` px over the lattice ground, with `content` on it. `radius` is
/// in units (28 for panes and dialogs, half the height for a pill).
pub fn glass<'a>(cx: &Cx, w: f32, h: f32, radius: f32, content: impl Into<El<'a>>) -> El<'a> {
    glass_dim(cx, 0.0, w, h, radius, content)
}

/// The same over a ground dimmed by `dim` (under a dialog).
pub fn glass_dim<'a>(
    cx: &Cx,
    dim: f32,
    w: f32,
    h: f32,
    radius: f32,
    content: impl Into<El<'a>>,
) -> El<'a> {
    let pane = crate::gfx::Pane {
        id: crate::gfx::next_pane_id(),
        look: cx.look,
        screen: (cx.w, cx.h),
        unit: cx.u,
        dim,
        radius: radius * cx.u,
        edge: 2.0 * cx.u,
    };
    layers_sized(w, h, vec![crate::gfx::pane(pane, w, h), content.into()])
}

/// A glass pane over a disc's blurred label art or a running game: a plain tint (`tint` is the
/// look's `glass_art` or `dock_bar`) and the edge, no blur of its own.
pub fn glass_over<'a>(
    cx: &Cx,
    tint: Color,
    w: f32,
    h: f32,
    radius: f32,
    content: impl Into<El<'a>>,
) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let edge = t.panel_edge;
    container(content.into())
        .width(w)
        .height(h)
        .style(move |_| container::Style {
            background: Some(Background::Color(tint)),
            border: Border {
                radius: (radius * u).into(),
                width: 2.0 * u,
                color: edge,
            },
            ..container::Style::default()
        })
        .into()
}

/// A centred glass dialog of `w` x `h` px over the dimmed ground (`ground(cx, 0.5)` under it). It
/// pops from 96 % while `cx.pop` runs up to 1 ([`dialog_cx`]).
pub fn dialog<'a>(cx: &Cx, w: f32, h: f32, content: impl Into<El<'a>>) -> El<'a> {
    let k = lerp(0.96, 1.0, cx.pop);
    let dy = (1.0 - cx.pop) * 18.0 * cx.u;
    let pane = glass_dim(
        cx,
        0.5 * cx.pop,
        w * k,
        h * k,
        theme::RADIUS_PANE,
        Space::new(),
    );
    layers(vec![
        at((cx.w - w * k) / 2.0, (cx.h - h * k) / 2.0 + dy, pane),
        at((cx.w - w) / 2.0, (cx.h - h) / 2.0 + dy, content.into()),
    ])
}

/// One row of a menu list.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub label: String,
    /// The value at the right.
    pub detail: String,
    pub icon: Option<&'static str>,
    pub enabled: bool,
    /// A toggle at the right instead of a value.
    pub toggle: Option<bool>,
    /// The place the player is in (a sidebar's current row): a 12 % plate and an accent bar.
    pub current: bool,
    /// A thin usage meter under the label (makes the row taller).
    pub meter: Option<f32>,
}

impl Row {
    pub fn new(label: impl Into<String>) -> Row {
        Row {
            label: label.into(),
            enabled: true,
            ..Row::default()
        }
    }

    pub fn detail(mut self, d: impl Into<String>) -> Row {
        self.detail = d.into();
        self
    }

    pub fn icon(mut self, i: &'static str) -> Row {
        self.icon = Some(i);
        self
    }

    pub fn enabled(mut self, e: bool) -> Row {
        self.enabled = e;
        self
    }

    pub fn toggle(mut self, on: bool) -> Row {
        self.toggle = Some(on);
        self
    }

    pub fn current(mut self, c: bool) -> Row {
        self.current = c;
        self
    }

    pub fn meter(mut self, frac: f32) -> Row {
        self.meter = Some(frac);
        self
    }

    fn tall(&self) -> bool {
        self.meter.is_some()
    }
}

/// What a key did to a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nav {
    /// Not a list key, or it did nothing (a list of one, a disabled row).
    None,
    Moved,
    Chosen(usize),
}

impl Nav {}

/// Where a list's cursor is, and the glide of its highlight.
#[derive(Debug, Clone)]
pub struct ListState {
    pub current: usize,
    from: f32,
    moved: Option<Instant>,
    /// A list rebuilt for each frame (the dock's) has no memory of its own: its plate is a keyed
    /// motion value instead.
    key: Option<(u64, Win)>,
    /// Whether the plate is on this list at all (a list beside the one that has the cursor).
    active: bool,
}

impl Default for ListState {
    fn default() -> Self {
        ListState {
            current: 0,
            from: 0.0,
            moved: None,
            key: None,
            active: true,
        }
    }
}

impl ListState {
    /// The cursor of a list that is drawn fresh each frame: `name` tells it from others, `active`
    /// whether the plate is on it (it fades in and out when that changes).
    pub fn keyed(cx: &Cx, name: &str, current: usize, active: bool) -> ListState {
        ListState {
            current,
            key: Some((motion::key(&name), cx.win)),
            active,
            ..ListState::default()
        }
    }

    /// How much of the plate there is (0 when the cursor is on another list).
    pub fn plate_alpha(&self, now: Instant) -> f32 {
        match self.key {
            Some((k, win)) => motion::track(
                win,
                motion::sub(k, 99),
                if self.active { 1.0 } else { 0.0 },
                now,
                motion::FOCUS_MS,
                Ease::OutCubic,
            ),
            None => 1.0,
        }
    }
}

impl ListState {
    /// The highlight's row position now (a fraction while it glides).
    pub fn pos(&self, now: Instant) -> f32 {
        if let Some((k, win)) = self.key {
            return motion::track(
                win,
                k,
                self.current as f32,
                now,
                motion::FOCUS_MS,
                Ease::OutCubic,
            );
        }
        match self.moved {
            Some(_) if motion::at_rest() => self.current as f32,
            Some(at) => {
                let t = (now.saturating_duration_since(at).as_secs_f32() * 1000.0
                    / motion::FOCUS_MS)
                    .min(1.0);
                lerp(self.from, self.current as f32, ease_out_cubic(t))
            }
            None => self.current as f32,
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        !motion::at_rest()
            && self.moved.is_some_and(|at| {
                now.saturating_duration_since(at).as_secs_f32() * 1000.0 < motion::FOCUS_MS
            })
    }

    /// Puts the cursor on row `i` at once (no glide).
    pub fn jump(&mut self, i: usize) {
        self.current = i;
        self.from = i as f32;
        self.moved = None;
    }

    /// Keeps the cursor on an enabled row of a list that changed under it.
    pub fn sync(&mut self, rows: &[Row]) {
        if rows.is_empty() {
            self.jump(0);
            return;
        }
        if self.current >= rows.len() || !rows[self.current].enabled {
            let first = rows.iter().position(|r| r.enabled).unwrap_or(0);
            self.jump(first.min(rows.len() - 1));
        }
    }

    fn step(&mut self, rows: &[Row], dir: isize, now: Instant) -> bool {
        let n = rows.len() as isize;
        let mut i = self.current as isize;
        for _ in 0..n {
            i = (i + dir + n) % n;
            if rows[i as usize].enabled {
                self.from = self.pos(now);
                self.current = i as usize;
                self.moved = Some(now);
                return true;
            }
        }
        false
    }

    /// Up and down move to the next enabled row (wrapping); accept chooses an enabled row.
    pub fn nav(&mut self, rows: &[Row], action: &str, now: Instant) -> Nav {
        self.sync(rows);
        match action {
            "up" if !rows.is_empty() => {
                if self.step(rows, -1, now) {
                    Nav::Moved
                } else {
                    Nav::None
                }
            }
            "down" if !rows.is_empty() => {
                if self.step(rows, 1, now) {
                    Nav::Moved
                } else {
                    Nav::None
                }
            }
            "accept" if self.current < rows.len() && rows[self.current].enabled => {
                Nav::Chosen(self.current)
            }
            _ => Nav::None,
        }
    }
}

/// Row heights in units (docs/ui-design.md): 84 for a plain row, 100 with a second line or a meter,
/// 8 between rows.
pub const ROW_H: f32 = 84.0;
pub const ROW_TALL: f32 = 100.0;
pub const ROW_GAP: f32 = 8.0;

/// The top and height in pixels of each row of a list, and the whole list's height.
pub fn row_geometry(u: f32, rows: &[Row]) -> (Vec<(f32, f32)>, f32) {
    let mut y = 0.0;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let h = (if r.tall() { ROW_TALL } else { ROW_H }) * u;
        out.push((y, h));
        y += h + ROW_GAP * u;
    }
    (out, (y - ROW_GAP * u).max(0.0))
}

/// The motion of a list that changes: rows glide to their new places when rows before them come
/// or go, and a row that was not in the list before fades in as it rises into place. A list drawn
/// for the first time just stands (the screen's own entrance carries it).
pub struct Glide {
    list: u64,
    first: bool,
}

impl Glide {
    /// `name` tells this list from others in the same window.
    pub fn new(cx: &Cx, name: impl std::hash::Hash) -> Glide {
        let list = motion::key(&name);
        Glide {
            list,
            first: motion::first_sight(cx.win, motion::sub(list, 0)),
        }
    }

    /// How far the row `id` is in (0 to 1); its content is drawn with a look faded by that
    /// ([`row_cx`]).
    pub fn appear(&self, cx: &Cx, id: &str) -> f32 {
        let id = motion::sub(motion::key(&(self.list, id)), 9);
        let ms = motion::PANE_IN_MS;
        if self.first {
            motion::track(cx.win, id, 1.0, cx.now, ms, Ease::OutCubic)
        } else {
            motion::enter(cx.win, id, 0.0, 1.0, cx.now, ms, Ease::OutCubic)
        }
    }

    /// Where the row `id` is drawn now, given the `top` it rests at and how far `appear` it is.
    pub fn top(&self, cx: &Cx, id: &str, top: f32, appear: f32) -> f32 {
        let id = motion::key(&(self.list, id));
        let top = motion::track(cx.win, id, top, cx.now, motion::VALUE_MS, Ease::OutCubic);
        top + (1.0 - appear) * ROW_RISE * cx.u
    }
}

/// How far a row that joins a list rises while it fades in, in units.
const ROW_RISE: f32 = 14.0;

/// The frame of one row that is `appear` (0 to 1) of the way in.
pub fn row_cx(cx: &Cx, appear: f32) -> Cx {
    Cx {
        look: cx.look.faded(appear),
        ..*cx
    }
}

/// A vertical list of rows `width` px wide: no borders, the focused row a solid accent plate with
/// ink text and icons (it glides between rows), the current place a 12 % plate with an accent
/// bar, values at the right. The list is as high as its rows ([`row_geometry`]).
pub fn menu_list<'a>(cx: &Cx, rows: &[Row], state: &ListState, width: f32) -> El<'a> {
    list_view(cx, rows, Some(state), width)
}

/// A list nobody has the cursor in (a sidebar beside the page that has it).
pub fn plain_list<'a>(cx: &Cx, rows: &[Row], width: f32) -> El<'a> {
    list_view(cx, rows, None, width)
}

fn list_view<'a>(cx: &Cx, rows: &[Row], state: Option<&ListState>, width: f32) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let radius = theme::RADIUS_ROW * u;
    let (geo_rest, total) = row_geometry(u, rows);
    let list_key = state
        .and_then(|s| s.key.map(|k| k.0))
        .unwrap_or_else(|| motion::key(&(rows.first().map(|r| r.label.as_str()), width as u32)));
    let glide = Glide::new(cx, list_key);
    let mut geo = Vec::with_capacity(rows.len());
    let mut appear = Vec::with_capacity(rows.len());
    for (r, &(top, h)) in rows.iter().zip(&geo_rest) {
        let a = glide.appear(cx, &r.label);
        geo.push((glide.top(cx, &r.label, top, a), h));
        appear.push(a);
    }
    // The plate is one rectangle between two rows while it glides; each row's ink follows how
    // much of the row it covers.
    let plate = match (state, rows.is_empty()) {
        (Some(state), false) => {
            let p = state.pos(cx.now).clamp(0.0, rows.len() as f32 - 1.0);
            let (i, f) = (p.floor() as usize, p.fract());
            let (a, b) = (geo[i], geo[(i + 1).min(rows.len() - 1)]);
            Some((
                lerp(a.0, b.0, f),
                lerp(a.1, b.1, f),
                state.plate_alpha(cx.now),
            ))
        }
        _ => None,
    };
    let cover = |top: f32, h: f32| -> f32 {
        plate.map_or(0.0, |(pt, ph, a)| {
            let o = ((pt + ph).min(top + h) - pt.max(top)).max(0.0);
            (o / h).clamp(0.0, 1.0) * a
        })
    };
    let mut items: Vec<El<'a>> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        if r.current {
            let (top, h) = geo[i];
            let keep = 1.0 - cover(top, h);
            items.push(at(
                0.0,
                top,
                rect(width, h, radius, alpha_of(t.plate_current, keep)),
            ));
            items.push(at(
                0.0,
                top + 22.0 * u,
                rect(
                    7.0 * u,
                    (h - 44.0 * u).max(0.0),
                    3.5 * u,
                    alpha_of(t.accent, keep),
                ),
            ));
        }
    }
    if let Some((top, h, a)) = plate {
        items.push(at(
            0.0,
            top,
            rect(width, h, radius, alpha_of(t.accent, 0.96 * a)),
        ));
    }
    for (i, r) in rows.iter().enumerate() {
        let (top, h) = geo[i];
        let w = cover(top, h);
        let (cx, t) = (&row_cx(cx, appear[i]), &cx.look.faded(appear[i]));
        let base = if !r.enabled {
            alpha_of(t.text, 0.40)
        } else {
            t.text
        };
        let ink = mix_color(base, t.accent_ink, w);
        let value_base = if r.enabled {
            t.text_dim
        } else {
            alpha_of(t.text, 0.35)
        };
        let value_ink = mix_color(value_base, alpha_of(t.accent_ink, 0.75), w);
        let left = if r.icon.is_some() { 90.0 * u } else { 32.0 * u };
        let right = if r.toggle.is_some() {
            80.0 * u
        } else {
            text_width(&r.detail, 28.0 * u)
        };
        let label_w = (width - left - 32.0 * u - right - 24.0 * u).max(40.0 * u);
        let weight = if w > 0.5 || r.current {
            Weight::Semi
        } else {
            Weight::Normal
        };
        let label_el = txt_w(elide(&r.label, 32.0 * u, label_w), 32.0 * u, ink, weight);
        let mut line = row![].align_y(iced::Alignment::Center);
        if let Some(ic) = r.icon {
            line = line.push(Space::new().width(30.0 * u));
            line = line.push(icon(ic, 36.0 * u, ink));
            line = line.push(Space::new().width(24.0 * u));
        } else {
            line = line.push(Space::new().width(32.0 * u));
        }
        if r.meter.is_some() {
            // The meter sits under the label.
            line = line.push(iced::widget::column![label_el].padding(Padding {
                top: 0.0,
                bottom: 14.0 * u,
                left: 0.0,
                right: 0.0,
            }));
        } else {
            line = line.push(label_el);
        }
        line = line.push(Space::new().width(Length::Fill));
        if let Some(on) = r.toggle {
            let k = motion::sub(motion::key(&(list_key, &r.label)), 1);
            let p = motion::track(
                cx.win,
                k,
                if on { 1.0 } else { 0.0 },
                cx.now,
                motion::FOCUS_MS,
                Ease::OutCubic,
            );
            line = line.push(toggle(cx, p));
        } else if !r.detail.is_empty() {
            line = line.push(txt(r.detail.clone(), 28.0 * u, value_ink));
        }
        line = line.push(Space::new().width(32.0 * u));
        items.push(at(
            0.0,
            top,
            container(line)
                .width(width)
                .height(h)
                .align_y(iced::Alignment::Center),
        ));
        if let Some(frac) = r.meter {
            let mw = (width - left - 32.0 * u).max(10.0 * u);
            let k = motion::sub(motion::key(&(list_key, &r.label)), 2);
            items.push(at(
                left,
                top + h - 26.0 * u,
                meter_k(cx, k, mw, 4.0 * u, frac),
            ));
        }
    }
    layers_sized(width, total, items)
}

/// The ground behind a screen, dimmed by `dim`.
pub fn ground<'a>(cx: &Cx, dim: f32) -> El<'a> {
    crate::gfx::backdrop(cx.bg_id, &cx.look, dim, cx.u)
}

/// A rectangle in pixels: x, y, width, height.
pub type Area = (f32, f32, f32, f32);

/// The glass of a "Display"-like page: the sidebar pane at the left (about 500 u wide) and the
/// content pane filling the rest, both inside a 56 u margin. Returns the sidebar's and content's
/// rectangles (x, y, w, h in pixels) so a screen can place what goes in them.
pub fn settings_panes(cx: &Cx) -> (Area, Area) {
    let u = cx.u;
    let (m, side_w, gap) = (56.0 * u, 504.0 * u, 24.0 * u);
    let h = cx.h - 2.0 * m;
    let side = (m, m, side_w, h);
    let content = (m + side_w + gap, m, cx.w - 2.0 * m - side_w - gap, h);
    (side, content)
}

/// A Settings-like screen: the glass sidebar (the gem, `side_title`, `side` the list of places)
/// and the content pane (`title`, `body` where the rows go, a foot with `status` at the left and
/// the key `hints` at the right). `body` is placed under the title, `body_size` px big.
pub fn settings_frame<'a>(
    cx: &Cx,
    side_title: &str,
    side: El<'a>,
    title: &str,
    body: El<'a>,
    status: El<'a>,
    key_hints: &[(&str, &str)],
) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let ccx = cx.content();
    let ct = &ccx.look;
    let ((sx, sy, sw, sh), (px, py, pw, ph)) = settings_panes(cx);
    let sidebar = layers_sized(
        sw,
        sh,
        vec![
            at(39.0 * u, 57.0 * u, icon("gem", 46.0 * u, t.accent)),
            at(
                104.0 * u,
                50.0 * u,
                container(txt_w(
                    side_title.to_string(),
                    44.0 * u,
                    t.text,
                    Weight::Semi,
                ))
                .height(60.0 * u)
                .align_y(iced::Alignment::Center),
            ),
            at(20.0 * u, 150.0 * u, side),
        ],
    );
    let foot_y = ph - 100.0 * u;
    let content = layers_sized(
        pw,
        ph,
        vec![
            at(
                56.0 * u,
                26.0 * u,
                container(txt_w(title.to_string(), 52.0 * u, ct.text, Weight::Semi))
                    .height(76.0 * u)
                    .align_y(iced::Alignment::Center),
            ),
            at(32.0 * u, 130.0 * u, body),
            at(36.0 * u, foot_y, rule(&ccx, pw - 72.0 * u)),
            at(
                56.0 * u,
                foot_y,
                container(status)
                    .height(100.0 * u)
                    .align_y(iced::Alignment::Center),
            ),
            at_br(40.0 * u, 28.0 * u, hints(&ccx, key_hints)),
        ],
    );
    layers(vec![
        ground(cx, 0.0),
        at(sx, sy, glass(cx, sw, sh, theme::RADIUS_PANE, sidebar)),
        at(
            px,
            py,
            glass(
                cx,
                pw,
                ph,
                theme::RADIUS_PANE,
                // The content travels with the page; the pane and the sidebar stay.
                container(at(cx.shift, 0.0, content))
                    .width(pw)
                    .height(ph)
                    .clip(true),
            ),
        ),
    ])
}

/// The foot's status line: 26 u at 65 %.
pub fn status_line<'a>(cx: &Cx, s: impl text::IntoFragment<'a>) -> El<'a> {
    txt(s, 26.0 * cx.u, cx.look.text_dim).into()
}
