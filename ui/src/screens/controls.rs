//! Controllers: the players' pads (name, kind, battery, order, a live test), the Nintendo layout
//! and the stick deadzones. From the in-game menu it also edits the running game's layout: remap any
//! button to another or to none, passthrough, reset. The input service (zircon-input) holds all of
//! it; this screen only shows `ctx.input` and asks for changes with `input-...` actions.

use std::time::Instant;

use iced::widget::container;
use iced::{Color, Length, Padding};
use serde_json::{Map, Value, json};

use super::{Acts, act};
use crate::state::{Ctx, jbool, jf, jstr};
use crate::theme;
use crate::widgets::*;

const CONTROLS: [(&str, &str); 16] = [
    ("a", "A"),
    ("b", "B"),
    ("x", "X"),
    ("y", "Y"),
    ("lb", "Left bumper"),
    ("rb", "Right bumper"),
    ("lt", "Left trigger"),
    ("rt", "Right trigger"),
    ("back", "Back"),
    ("start", "Start"),
    ("l3", "Left stick press"),
    ("r3", "Right stick press"),
    ("up", "D-pad up"),
    ("down", "D-pad down"),
    ("left", "D-pad left"),
    ("right", "D-pad right"),
];

fn control_name(id: &str) -> String {
    CONTROLS
        .iter()
        .find(|c| c.0 == id)
        .map_or(id.to_string(), |c| c.1.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Main,
    Pad,
    Test,
    Game,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Pad(usize),
    Note,
    Nintendo,
    OwnNintendo,
    DeadzoneLeft,
    DeadzoneRight,
    Game,
    TestPad,
    Up,
    Down,
    Control(usize),
    Passthrough,
    Reset,
}

pub struct Controls {
    pub page: Page,
    pub slot: usize,
    pub list: ListState,
}

impl Default for Controls {
    fn default() -> Self {
        Controls {
            page: Page::Main,
            slot: 0,
            list: ListState::default(),
        }
    }
}

fn stepping(text: &str) -> String {
    format!("\u{2039}  {text}  \u{203a}")
}

fn percent(v: f32) -> String {
    format!("{} %", (v * 100.0).round() as i32)
}

fn pad_slot(p: &Value) -> usize {
    p.get("slot").and_then(Value::as_u64).unwrap_or(0) as usize
}

fn pad_detail(p: &Value) -> String {
    let mut t = match jstr(p, "kind").as_str() {
        "xbox" => "Xbox",
        "playstation" => "PlayStation",
        "nintendo" => "Nintendo",
        _ => "Controller",
    }
    .to_string();
    if jbool(p, "mouse") {
        t.push_str("  \u{b7}  mouse");
    }
    if let Some(b) = p.get("battery").and_then(Value::as_i64) {
        t.push_str(&format!(
            "  \u{b7}  {b}%{}",
            if jbool(p, "charging") { " +" } else { "" }
        ));
    }
    t
}

/// Where a control's role goes: itself, another control, or nothing (`None`).
fn target(layout: &Value, id: &str) -> Option<String> {
    match layout
        .get("remap")
        .and_then(Value::as_object)
        .and_then(|r| r.get(id))
    {
        None => Some(id.to_string()),
        Some(Value::Null) => None,
        Some(v) => v.as_str().map(str::to_string),
    }
}

fn target_text(layout: &Value, id: &str) -> String {
    match target(layout, id) {
        None => "Nothing".into(),
        Some(t) if t == id => "As is".into(),
        Some(t) => format!("acts as {}", control_name(&t)),
    }
}

fn layout_changed(layout: &Value) -> bool {
    layout
        .get("remap")
        .and_then(Value::as_object)
        .is_some_and(|r| !r.is_empty())
        || jbool(layout, "passthrough")
        || layout.get("nintendo").is_some_and(Value::is_boolean)
}

fn layout_name(nintendo: bool) -> &'static str {
    if nintendo { "Nintendo" } else { "Xbox" }
}

/// One thing of the running game's layout changed; the rest of it stays.
fn set_own(c: &Ctx, key: &str, value: Value, out: &mut Acts) {
    let mut layout = c.input.layout.as_object().cloned().unwrap_or_default();
    layout.insert(key.to_string(), value);
    act(out, "input-layout", &Value::Object(layout).to_string());
}

impl Controls {
    fn items(&self, c: &Ctx) -> Vec<(Row, Kind)> {
        let input = &c.input;
        let settings = &input.settings;
        match self.page {
            Page::Main => {
                let mut out: Vec<(Row, Kind)> = input
                    .pads
                    .iter()
                    .map(|p| {
                        (
                            Row::new(format!("Player {}   {}", pad_slot(p) + 1, jstr(p, "name")))
                                .detail(pad_detail(p)),
                            Kind::Pad(pad_slot(p)),
                        )
                    })
                    .collect();
                if !input.up {
                    out.push((
                        Row::new("The controller service isn't running").enabled(false),
                        Kind::Note,
                    ));
                } else if input.pads.is_empty() {
                    out.push((
                        Row::new("No controllers connected").enabled(false),
                        Kind::Note,
                    ));
                }
                let up = input.up;
                out.push((
                    Row::new("Button layout")
                        .detail(stepping(layout_name(jbool(settings, "nintendo_layout"))))
                        .enabled(up),
                    Kind::Nintendo,
                ));
                out.push((
                    Row::new("Left stick deadzone")
                        .detail(stepping(&percent(jf(settings, "deadzone_left"))))
                        .enabled(up),
                    Kind::DeadzoneLeft,
                ));
                out.push((
                    Row::new("Right stick deadzone")
                        .detail(stepping(&percent(jf(settings, "deadzone_right"))))
                        .enabled(up),
                    Kind::DeadzoneRight,
                ));
                if input.game.is_some() {
                    out.push((
                        Row::new("Layout for this game").detail(if layout_changed(&input.layout) {
                            "Changed"
                        } else {
                            "Default"
                        }),
                        Kind::Game,
                    ));
                }
                out
            }
            Page::Pad => vec![
                (Row::new("Test this controller"), Kind::TestPad),
                (
                    Row::new(format!("Move up (player {})", self.slot.max(1)))
                        .enabled(self.slot > 0),
                    Kind::Up,
                ),
                (
                    Row::new(format!("Move down (player {})", self.slot + 2))
                        .enabled(self.slot + 1 < input.pads.len()),
                    Kind::Down,
                ),
            ],
            Page::Game => {
                let mut out: Vec<(Row, Kind)> = CONTROLS
                    .iter()
                    .enumerate()
                    .map(|(i, (id, name))| {
                        (
                            Row::new(*name).detail(stepping(&target_text(&input.layout, id))),
                            Kind::Control(i),
                        )
                    })
                    .collect();
                out.insert(
                    0,
                    (
                        Row::new("Button layout").detail(stepping(layout_name(input.by_letter()))),
                        Kind::OwnNintendo,
                    ),
                );
                out.push((
                    Row::new("Passthrough").detail(stepping(
                        if jbool(&input.layout, "passthrough") {
                            "On"
                        } else {
                            "Off"
                        },
                    )),
                    Kind::Passthrough,
                ));
                out.push((
                    Row::new("Reset to default").enabled(layout_changed(&input.layout)),
                    Kind::Reset,
                ));
                out
            }
            Page::Test => Vec::new(),
        }
    }

    fn go(&mut self, c: &Ctx, page: Page, out: &mut Acts) {
        if self.page == Page::Test {
            act(out, "input-watch", "-1");
        }
        self.page = page;
        self.list.jump(0);
        if page == Page::Test {
            act(out, "input-watch", &self.slot.to_string());
        }
        if page == Page::Main {
            let items = self.items(c);
            let i = items
                .iter()
                .position(|(_, k)| *k == Kind::Pad(self.slot))
                .unwrap_or(0);
            self.list.jump(i);
        }
    }

    fn step_deadzone(c: &Ctx, key: &str, dir: f32, out: &mut Acts) {
        let v = ((jf(&c.input.settings, key) + dir * 0.05) * 100.0).round() / 100.0;
        let v = v.clamp(0.0, 0.5);
        act(out, "input-settings", &json!({ key: v }).to_string());
    }

    fn toggle_nintendo(c: &Ctx, out: &mut Acts) {
        let on = !jbool(&c.input.settings, "nintendo_layout");
        act(
            out,
            "input-settings",
            &json!({"nintendo_layout": on}).to_string(),
        );
    }

    fn step_target(c: &Ctx, id: &str, dir: isize, out: &mut Acts) {
        let layout = &c.input.layout;
        let mut order: Vec<String> = CONTROLS.iter().map(|c| c.0.to_string()).collect();
        order.push(String::new());
        let now = target(layout, id).unwrap_or_default();
        let i = order.iter().position(|o| *o == now).unwrap_or(0) as isize;
        let n = order.len() as isize;
        let next = order[((i + dir + n) % n) as usize].clone();
        let mut remap: Map<String, Value> = layout
            .get("remap")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if next == id {
            remap.remove(id);
        } else if next.is_empty() {
            remap.insert(id.to_string(), Value::Null);
        } else {
            remap.insert(id.to_string(), Value::String(next));
        }
        set_own(c, "remap", Value::Object(remap), out);
    }

    fn toggle_passthrough(c: &Ctx, out: &mut Acts) {
        let on = !jbool(&c.input.layout, "passthrough");
        set_own(c, "passthrough", json!(on), out);
    }

    fn choose(&mut self, c: &Ctx, kind: Kind, out: &mut Acts) {
        match kind {
            Kind::Pad(slot) => {
                self.slot = slot;
                self.go(c, Page::Pad, out);
            }
            Kind::Nintendo => Self::toggle_nintendo(c, out),
            Kind::OwnNintendo => act(out, "input-buttons", ""),
            Kind::DeadzoneLeft => Self::step_deadzone(c, "deadzone_left", 1.0, out),
            Kind::DeadzoneRight => Self::step_deadzone(c, "deadzone_right", 1.0, out),
            Kind::Game => self.go(c, Page::Game, out),
            Kind::TestPad => self.go(c, Page::Test, out),
            Kind::Up => {
                act(
                    out,
                    "input-swap",
                    &json!({"a": self.slot.saturating_sub(1), "b": self.slot}).to_string(),
                );
                self.slot = self.slot.saturating_sub(1);
            }
            Kind::Down => {
                act(
                    out,
                    "input-swap",
                    &json!({"a": self.slot, "b": self.slot + 1}).to_string(),
                );
                self.slot += 1;
            }
            Kind::Control(i) => Self::step_target(c, CONTROLS[i].0, 1, out),
            Kind::Passthrough => Self::toggle_passthrough(c, out),
            Kind::Reset => act(out, "input-reset-layout", ""),
            Kind::Note => {}
        }
    }

    pub fn nav(&mut self, c: &Ctx, now: Instant, action: &str, out: &mut Acts) {
        if self.page == Page::Test {
            if action == "back" || action == "accept" {
                self.go(c, Page::Pad, out);
            }
            return;
        }
        let items = self.items(c);
        let rows: Vec<Row> = items.iter().map(|i| i.0.clone()).collect();
        self.list.sync(&rows);
        let kind = items.get(self.list.current).map(|i| i.1);
        if action == "left" || action == "right" {
            let dir = if action == "left" { -1 } else { 1 };
            match kind {
                Some(Kind::Nintendo) => Self::toggle_nintendo(c, out),
                Some(Kind::OwnNintendo) => act(out, "input-buttons", ""),
                Some(Kind::DeadzoneLeft) => {
                    Self::step_deadzone(c, "deadzone_left", dir as f32, out)
                }
                Some(Kind::DeadzoneRight) => {
                    Self::step_deadzone(c, "deadzone_right", dir as f32, out)
                }
                Some(Kind::Control(i)) => Self::step_target(c, CONTROLS[i].0, dir, out),
                Some(Kind::Passthrough) => Self::toggle_passthrough(c, out),
                _ => {}
            }
            return;
        }
        match self.list.nav(&rows, action, now) {
            Nav::Chosen(i) => self.choose(c, items[i].1, out),
            Nav::Moved => {}
            Nav::None => {
                if action == "back" {
                    match self.page {
                        Page::Pad => self.go(c, Page::Main, out),
                        Page::Game => {
                            self.go(c, Page::Main, out);
                            let n = self.items(c).len();
                            self.list.jump(n.saturating_sub(1));
                        }
                        _ => act(out, "close", ""),
                    }
                }
            }
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.list.animating(now)
    }

    #[cfg(feature = "walk")]
    /// The focused row's text (what the walker's state key names); none on the test page.
    pub fn label(&self, c: &Ctx) -> String {
        if self.page == Page::Test {
            return String::new();
        }
        self.items(c)
            .get(self.list.current)
            .map_or(String::new(), |i| i.0.label.clone())
    }

    fn explanation(kind: Option<Kind>) -> &'static str {
        match kind {
            Some(Kind::Pad(_)) => "Choose a controller to test it or change its player number.",
            Some(Kind::Nintendo) => {
                "Nintendo: the letters on the buttons count, A is on the right. Xbox: their places count, A is at the bottom. Only for controllers with Nintendo's letters."
            }
            Some(Kind::OwnNintendo) => {
                "For this game only. Nintendo: the letters on the buttons count. Xbox: their places count, A is at the bottom."
            }
            Some(Kind::DeadzoneLeft | Kind::DeadzoneRight) => {
                "How far the stick must move before the game feels it. Raise it if the pointer or camera drifts."
            }
            Some(Kind::Game) => {
                "Change what each button does in this game. It lasts until you reset it."
            }
            Some(Kind::Control(_)) => {
                "Left and right choose what this button does: its own job, another button's, or nothing."
            }
            Some(Kind::Passthrough) => {
                "For games that need the real controller (PlayStation triggers, motion): they see it directly. Takes effect the next time the game starts."
            }
            _ => "",
        }
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let items = self.items(c);
        let rows: Vec<Row> = items.iter().map(|i| i.0.clone()).collect();
        let kind = items
            .get(self.list.current.min(items.len().saturating_sub(1)))
            .map(|i| i.1);
        let heading = match self.page {
            Page::Game => format!(
                "Layout for {}",
                if c.title.is_empty() {
                    "this game"
                } else {
                    c.title.as_str()
                }
            ),
            Page::Main => "Controllers".to_string(),
            _ => format!("Player {}", self.slot + 1),
        };
        let pad_now = c.input.pads.iter().find(|p| pad_slot(p) == self.slot);
        let (_, (_, _, pw, ph)) = settings_panes(cx);
        let (bw, bh) = (pw - 64.0 * u, ph - 230.0 * u);
        let body: El = if self.page == Page::Test {
            let name = pad_now.map(|p| jstr(p, "name")).unwrap_or_default();
            at(0.0, 0.0, self.tester(cx, c, name))
        } else {
            // The list scrolls inside its window when it is longer than the pane leaves room for.
            let pitch = (ROW_H + ROW_GAP) * u;
            let shown = 6usize;
            let n = rows.len();
            let win_h = (n.min(shown) as f32 * pitch - ROW_GAP * u).max(0.0);
            let scroll =
                (self.list.pos(cx.now) - 2.0).clamp(0.0, (n as f32 - shown as f32).max(0.0));
            let list = menu_list(cx, &rows, &self.list, bw);
            let window = container(at(0.0, -scroll * pitch, list))
                .width(bw)
                .height(win_h)
                .clip(true);
            let mut l: Vec<El> = vec![at(0.0, 0.0, window)];
            let text = Self::explanation(kind);
            if !text.is_empty() {
                l.push(at(
                    32.0 * u,
                    0.0,
                    container(
                        txt(text, 26.0 * u, t.text_dim)
                            .width(Length::Fixed(bw - 64.0 * u))
                            .line_height(iced::widget::text::LineHeight::Relative(1.35)),
                    )
                    .width(bw - 32.0 * u)
                    .height(bh)
                    .align_y(iced::alignment::Vertical::Bottom),
                ));
            }
            layers_sized(bw, bh, l)
        };
        let status: El = match (self.page, pad_now) {
            (Page::Pad, Some(p)) => status_line(
                cx,
                format!("{}  \u{b7}  {}", jstr(p, "name"), pad_detail(p)),
            ),
            (Page::Test, Some(p)) => status_line(cx, jstr(p, "name")),
            _ => status_line(cx, ""),
        };
        let h: Vec<(&str, &str)> = match (self.page, kind) {
            (Page::Test, _) => vec![("B", "Back")],
            (
                _,
                Some(
                    Kind::Nintendo
                    | Kind::DeadzoneLeft
                    | Kind::DeadzoneRight
                    | Kind::Control(_)
                    | Kind::Passthrough,
                ),
            ) => vec![("\u{2190}\u{2192}", "Change"), ("B", "Back")],
            _ => vec![("A", "Select"), ("B", "Back")],
        };
        settings_frame(
            cx,
            "Settings",
            plain_list(
                cx,
                &super::settings::places(c, "Controllers"),
                super::settings::SIDEBAR_ROW_W * u,
            ),
            &heading,
            body,
            status,
            &h,
        )
    }

    /// The live view of one pad.
    fn tester<'a>(&self, cx: &Cx, c: &Ctx, name: String) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let (_, (_, _, pw, _)) = settings_panes(cx);
        let (w, h) = (pw - 64.0 * u, 640.0 * u);
        let st = c.input.state.clone().unwrap_or(
            json!({"buttons": [], "lt": 0, "rt": 0, "lx": 0, "ly": 0, "rx": 0, "ry": 0}),
        );
        let on = |id: &str| {
            st.get("buttons")
                .and_then(Value::as_array)
                .is_some_and(|b| b.iter().any(|x| x.as_str() == Some(id)))
        };
        let lamp = |x: f32, y: f32, size: f32, label: &str, lit: bool| -> El<'a> {
            let s = size * u;
            let ink = if lit { t.accent_ink } else { t.text };
            let body = boxed(
                s,
                s,
                s / 2.0,
                if lit { t.accent } else { Color::TRANSPARENT },
                Some((2.0 * u, if lit { t.accent } else { t.plate_hair })),
                Some(
                    container(txt_w(label.to_string(), s * 0.42, ink, Weight::Semi))
                        .center(Length::Fill)
                        .into(),
                ),
            );
            at(x * u, y * u, body)
        };
        let bar_el = |x: f32, y: f32, label: &str, value: f32| -> El<'a> {
            let (bw, bh) = (230.0 * u, 34.0 * u);
            let fill_w = ((bw - 4.0 * u) * value).max(bh - 4.0 * u);
            let mut inner = vec![at(
                0.0,
                0.0,
                boxed(
                    bw,
                    bh,
                    bh / 2.0,
                    Color::TRANSPARENT,
                    Some((2.0 * u, t.plate_hair)),
                    None,
                ),
            )];
            if value > 0.02 {
                inner.push(at(
                    2.0 * u,
                    2.0 * u,
                    rect(fill_w, bh - 4.0 * u, (bh - 4.0 * u) / 2.0, t.accent),
                ));
            }
            inner.push(at(
                0.0,
                0.0,
                container(txt_w(label.to_string(), 20.0 * u, t.text, Weight::Semi))
                    .center(Length::Fill)
                    .width(bw)
                    .height(bh),
            ));
            at(x, y, layers_sized(bw, bh, inner))
        };
        let stick = |x: f32, y: f32, sx: f32, sy: f32, pressed: bool| -> El<'a> {
            let (sw, kn) = (190.0 * u, 40.0 * u);
            let edge = if pressed { t.accent } else { t.plate_hair };
            let knob = if pressed { t.accent } else { t.text };
            let kx = sw / 2.0 - kn / 2.0 + sx * (sw / 2.0 - kn / 2.0);
            let ky = sw / 2.0 - kn / 2.0 + sy * (sw / 2.0 - kn / 2.0);
            at(
                x * u,
                y * u,
                layers_sized(
                    sw,
                    sw,
                    vec![
                        at(
                            0.0,
                            0.0,
                            boxed(
                                sw,
                                sw,
                                sw / 2.0,
                                Color::TRANSPARENT,
                                Some((2.0 * u, edge)),
                                None,
                            ),
                        ),
                        at(kx, ky, disc(kn, knob)),
                    ],
                ),
            )
        };
        let axis = |k: &str| jf(&st, k) / 32768.0;
        let tw = w / u; // in units
        let items: Vec<El<'a>> = vec![
            bar_el(70.0 * u, 50.0 * u, "LT", jf(&st, "lt") / 255.0),
            bar_el(70.0 * u, 100.0 * u, "LB", if on("lb") { 1.0 } else { 0.0 }),
            bar_el(w - 300.0 * u, 50.0 * u, "RT", jf(&st, "rt") / 255.0),
            bar_el(
                w - 300.0 * u,
                100.0 * u,
                "RB",
                if on("rb") { 1.0 } else { 0.0 },
            ),
            stick(110.0, 190.0, axis("lx"), axis("ly"), on("l3")),
            lamp(440.0, 330.0, 54.0, "\u{25b2}", on("up")),
            lamp(440.0, 450.0, 54.0, "\u{25bc}", on("down")),
            lamp(380.0, 390.0, 54.0, "\u{25c0}", on("left")),
            lamp(500.0, 390.0, 54.0, "\u{25b6}", on("right")),
            lamp(tw / 2.0 - 100.0, 200.0, 54.0, "\u{29c9}", on("back")),
            lamp(tw / 2.0 + 46.0, 200.0, 54.0, "\u{2630}", on("start")),
            lamp(tw - 340.0, 330.0, 64.0, "X", on("x")),
            lamp(tw - 160.0, 330.0, 64.0, "B", on("b")),
            lamp(tw - 250.0, 260.0, 64.0, "Y", on("y")),
            lamp(tw - 250.0, 400.0, 64.0, "A", on("a")),
            stick(tw / 2.0 + 90.0, 330.0, axis("rx"), axis("ry"), on("r3")),
            container(txt(name, 24.0 * u, t.text_dim))
                .padding(Padding {
                    bottom: 24.0 * u,
                    ..Padding::ZERO
                })
                .center_x(Length::Fill)
                .align_bottom(Length::Fill)
                .into(),
        ];
        plate(
            cx,
            w,
            h,
            theme::RADIUS_ROW * u,
            Some(layers_sized(w, h, items)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_defaults_to_itself() {
        let layout = json!({"remap": {"a": "b", "x": null}});
        assert_eq!(target(&layout, "y"), Some("y".into()));
        assert_eq!(target(&layout, "a"), Some("b".into()));
        assert_eq!(target(&layout, "x"), None);
        assert_eq!(target_text(&layout, "x"), "Nothing");
        assert_eq!(target_text(&layout, "a"), "acts as B");
        assert_eq!(target_text(&layout, "y"), "As is");
    }

    #[test]
    fn stepping_a_target_cycles_through_none() {
        let mut c = Ctx::new(false);
        c.input.layout = json!({"remap": {}, "passthrough": false});
        let mut out = Vec::new();
        // "a" stepped back from itself goes to nothing ("" is last in the order).
        Controls::step_target(&c, "a", -1, &mut out);
        let arg: Value = serde_json::from_str(&out[0].1).unwrap();
        assert_eq!(arg["remap"]["a"], Value::Null);
    }

    #[test]
    fn deadzone_stays_within_half() {
        let mut c = Ctx::new(false);
        c.input.settings = json!({"deadzone_left": 0.5});
        let mut out = Vec::new();
        Controls::step_deadzone(&c, "deadzone_left", 1.0, &mut out);
        let arg: Value = serde_json::from_str(&out[0].1).unwrap();
        assert_eq!(arg["deadzone_left"], json!(0.5));
    }
}
