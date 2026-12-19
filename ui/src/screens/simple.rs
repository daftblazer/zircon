//! The small screens: the "card was taken out" question, the memory card picker, "Keep this display mode?", the
//! updates question and progress, and Storage.

use std::time::Instant;

use iced::Length;
use iced::widget::container;
use novadisc_protocol::CardPurpose;

use super::{Acts, act};
use crate::motion;
use crate::state::{Ctx, UpdatesInfo};
use crate::widgets::*;

// ---- dialogs ----

/// A dialog under construction: a column of title, paragraphs, a meter and rows inside a glass pane
/// of fixed width; its height is what was put in (text heights are estimated from the letter
/// widths).
struct Dlg<'a> {
    cx: Cx,
    w: f32,
    y: f32,
    items: Vec<El<'a>>,
}

impl<'a> Dlg<'a> {
    const PAD: f32 = 60.0;

    /// A dialog `w` units wide, its title (46 u) with an optional icon before it.
    fn new(cx: &Cx, w: f32, icon_kind: Option<&str>, title: &str) -> Dlg<'a> {
        let cx = &dialog_cx(cx, title);
        let u = cx.u;
        let mut d = Dlg {
            cx: *cx,
            w: w * u,
            y: 50.0 * u,
            items: Vec::new(),
        };
        let mut x = Self::PAD * u;
        if let Some(k) = icon_kind {
            d.items
                .push(at(x, d.y + 8.0 * u, icon(k, 56.0 * u, cx.look.text)));
            x += 74.0 * u;
        }
        let room = d.w - x - Self::PAD * u;
        d.items.push(at(
            x,
            d.y,
            container(txt_w(
                elide(title, 46.0 * u, room),
                46.0 * u,
                cx.look.text,
                Weight::Semi,
            ))
            .height(70.0 * u)
            .align_y(iced::Alignment::Center),
        ));
        d.y += 70.0 * u + 28.0 * u;
        d
    }

    /// A paragraph of 30 u text.
    fn para(&mut self, s: &str, color: iced::Color) {
        let u = self.cx.u;
        let width = self.w - 2.0 * Self::PAD * u;
        let size = 30.0 * u;
        let lines = s
            .split('\n')
            .map(|l| ((text_width(l, size) / width).ceil() as usize).max(1))
            .sum::<usize>();
        self.items.push(at(
            Self::PAD * u,
            self.y,
            txt(s.to_string(), size, color)
                .width(Length::Fixed(width))
                .line_height(iced::widget::text::LineHeight::Relative(1.35)),
        ));
        self.y += lines as f32 * size * 1.35 + 14.0 * u;
    }

    fn gap(&mut self, units: f32) {
        self.y += units * self.cx.u;
    }

    /// A progress meter across the dialog, 8 u thin.
    fn meter(&mut self, frac: f32) {
        let u = self.cx.u;
        let w = self.w - 2.0 * Self::PAD * u;
        self.items.push(at(
            Self::PAD * u,
            self.y + 8.0 * u,
            meter_k(&self.cx, motion::key(&"progress"), w, 8.0 * u, frac),
        ));
        self.y += 40.0 * u;
    }

    /// A list of rows (the cursor in `state`).
    fn rows(&mut self, rows: &[Row], state: &ListState) {
        let u = self.cx.u;
        let w = self.w - 2.0 * (Self::PAD - 20.0) * u;
        self.items.push(at(
            (Self::PAD - 20.0) * u,
            self.y,
            menu_list(&self.cx, rows, state, w),
        ));
        self.y += row_geometry(u, rows).1 + 16.0 * u;
    }

    /// The dialog on the dimmed ground, with the key hints at the bottom right.
    fn finish(mut self, keys: &[(&str, &str)]) -> El<'a> {
        let u = self.cx.u;
        let keys_h = if keys.is_empty() { 0.0 } else { 76.0 * u };
        let h = self.y + 20.0 * u + keys_h;
        if !keys.is_empty() {
            self.items
                .push(at_br(44.0 * u, 34.0 * u, hints(&self.cx, keys)));
        }
        let cx = self.cx;
        layers(vec![
            ground(&cx, 0.5 * cx.pop),
            dialog(&cx, self.w, h, layers_sized(self.w, h, self.items)),
        ])
    }
}

// ---- the memory card was taken out ----

/// The question over the paused game when its memory card is pulled: save to internal memory
/// or quit. Putting a card back answers it too. (A pulled game or disc stops the game instead.)
#[derive(Default)]
pub struct CardOut {
    pub list: ListState,
}

impl CardOut {
    /// The choices and what each does (`act` names).
    const CHOICES: [(&'static str, &'static str); 2] = [
        ("Save to internal memory", "internal"),
        ("Quit game", "quit"),
    ];

    fn rows() -> Vec<Row> {
        Self::CHOICES.iter().map(|(l, _)| Row::new(*l)).collect()
    }

    #[cfg(feature = "walk")]
    /// The focused row's text (what the walker's state key names).
    pub fn label(&self) -> String {
        Self::CHOICES
            .get(self.list.current)
            .map_or(String::new(), |x| x.0.to_string())
    }

    pub fn nav(&mut self, now: Instant, action: &str, out: &mut Acts) {
        if let Nav::Chosen(i) = self.list.nav(&Self::rows(), action, now) {
            act(out, Self::CHOICES[i].1, "");
        }
    }

    fn title(c: &Ctx) -> String {
        let (name, slot) = &c.removed_card;
        if name.is_empty() {
            return "The memory card was taken out".into();
        }
        match slot {
            Some(s) => format!("{name} (slot {s}) was taken out"),
            None => format!("{name} was taken out"),
        }
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        let t = &cx.look;
        let mut d = Dlg::new(cx, 1040.0, Some("card"), &Self::title(c));
        d.para(
            "The game is paused. Put the card back (or another one) to carry on, or keep this game's saves on the console for now. If you quit, the saves wait on the console until a card is back.",
            t.text_soft,
        );
        d.gap(10.0);
        let rows: Vec<Row> = Self::rows()
            .into_iter()
            .zip(["console", "quit"])
            .map(|(r, i)| r.icon(i))
            .collect();
        d.rows(&rows, &self.list);
        d.finish(&[("A", "Choose")])
    }
}

// ---- the memory card picker ----

/// The memory card picker the game asked for (load or save), for one of its card slots.
#[derive(Default)]
pub struct Picker {
    pub list: ListState,
}

impl Picker {
    fn rows(c: &Ctx) -> Vec<Row> {
        let extra = c.picker.slot > 1;
        let mut rows: Vec<Row> = c
            .picker
            .options
            .iter()
            .map(|o| {
                let detail = if o.has_save {
                    "Has a save".to_string()
                } else if o.internal {
                    String::new()
                } else {
                    free_text(o.free_bytes)
                };
                Row::new(o.name.clone()).detail(detail)
            })
            .collect();
        rows.push(Row::new(if extra { "No card" } else { "Cancel" }));
        rows
    }

    pub fn nav(&mut self, c: &Ctx, now: Instant, action: &str, out: &mut Acts) {
        let rows = Self::rows(c);
        match self.list.nav(&rows, action, now) {
            Nav::Chosen(i) => {
                let arg = if i < c.picker.options.len() {
                    i.to_string()
                } else {
                    "cancel".into()
                };
                act(out, "card", &arg);
            }
            Nav::Moved => {}
            Nav::None => {
                if action == "back" {
                    act(out, "card", "cancel");
                }
            }
        }
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        let t = &cx.look;
        let extra = c.picker.slot > 1;
        let heading = if extra {
            format!("Memory card for slot {}", c.picker.slot)
        } else {
            "Choose a memory card".to_string()
        };
        let purpose = if c.picker.purpose == CardPurpose::Load {
            "A card to load from."
        } else {
            "A card to save to."
        };
        let mut d = Dlg::new(cx, 1040.0, Some("card"), &heading);
        d.para(purpose, t.text_soft);
        d.gap(10.0);
        let rows: Vec<Row> = Self::rows(c)
            .into_iter()
            .map(|r| {
                if r.label == "Cancel" || r.label == "No card" {
                    r
                } else {
                    r.icon("card")
                }
            })
            .collect();
        d.rows(&rows, &self.list);
        d.finish(&[
            ("A", "Choose"),
            ("B", if extra { "No card" } else { "Cancel" }),
        ])
    }
}

// ---- Keep this display mode? ----

#[derive(Default)]
pub struct DisplayKeep {
    pub list: ListState,
}

impl DisplayKeep {
    /// The countdown's full length (backend/console display.rs KEEP_SECONDS).
    const TOTAL: f32 = 15.0;

    fn rows() -> Vec<Row> {
        vec![Row::new("Keep this mode"), Row::new("Go back")]
    }

    pub fn nav(&mut self, now: Instant, action: &str, out: &mut Acts) {
        let rows = Self::rows();
        match self.list.nav(&rows, action, now) {
            Nav::Chosen(i) => act(
                out,
                if i == 0 {
                    "display-keep"
                } else {
                    "display-revert"
                },
                "",
            ),
            Nav::Moved => {}
            Nav::None => {
                if action == "back" {
                    act(out, "display-revert", "");
                }
            }
        }
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let (seconds, setting) = &c.display_keep;
        let mode = match setting.mode {
            Some(m) => format!("{} x {} at {} Hz", m.width, m.height, m.hz),
            None => "Automatic".into(),
        };
        let mut d = Dlg::new(cx, 1040.0, None, "Keep this display mode?");
        d.para(
            &format!(
                "{mode}, variable refresh rate {}.",
                if setting.vrr { "on" } else { "off" }
            ),
            t.text_pill,
        );
        d.para(
            &format!("Going back by itself in {seconds} s if you do nothing."),
            t.text_dim,
        );
        d.gap(6.0);
        d.meter(*seconds as f32 / Self::TOTAL);
        d.gap(4.0);
        let gap = 24.0 * u;
        d.items.push(at(
            Dlg::PAD * u,
            d.y,
            iced::widget::row![
                button(cx, 400.0 * u, "Keep this mode", self.list.current == 0),
                button(cx, 300.0 * u, "Go back", self.list.current == 1),
            ]
            .spacing(gap),
        ));
        d.y += 88.0 * u + 24.0 * u;
        d.finish(&[("A", "Choose"), ("B", "Go back")])
    }
}

// ---- updates ----

/// Installing from a medium's /updates/: a yes/no question (trust a key, install what it offers),
/// then progress while it installs.
#[derive(Default)]
pub struct Updates {
    pub list: ListState,
    /// The update PIN being typed: the four digits and the box the cursor is in.
    pub digits: [u8; 4],
    pub cursor: usize,
}

impl Updates {
    fn rows(c: &Ctx) -> Vec<Row> {
        match &c.updates {
            UpdatesInfo::Ask { yes, no, .. } => vec![Row::new(yes.clone()), Row::new(no.clone())],
            UpdatesInfo::Pin { .. } | UpdatesInfo::Installing { .. } => Vec::new(),
        }
    }

    /// The PIN question's keys: up and down change the digit, left and right move, A on the last
    /// box confirms, B cancels, number keys type.
    fn nav_pin(&mut self, action: &str, out: &mut Acts) {
        let last = self.digits.len() - 1;
        match action {
            "up" => self.digits[self.cursor] = (self.digits[self.cursor] + 1) % 10,
            "down" => self.digits[self.cursor] = (self.digits[self.cursor] + 9) % 10,
            "left" => self.cursor = self.cursor.saturating_sub(1),
            "right" => self.cursor = (self.cursor + 1).min(last),
            "accept" if self.cursor < last => self.cursor += 1,
            "accept" => {
                let pin: String = self.digits.iter().map(|d| char::from(b'0' + d)).collect();
                // The next question (or "Wrong PIN") starts with empty boxes.
                *self = Updates::default();
                act(out, "pin", &pin);
            }
            "back" => act(out, "pin-cancel", ""),
            other => {
                if let Some(d) = other
                    .strip_prefix("digit")
                    .and_then(|d| d.parse::<u8>().ok())
                {
                    self.digits[self.cursor] = d;
                    self.cursor = (self.cursor + 1).min(last);
                }
            }
        }
    }

    pub fn nav(&mut self, c: &Ctx, now: Instant, action: &str, out: &mut Acts) {
        if matches!(c.updates, UpdatesInfo::Pin { .. }) {
            return self.nav_pin(action, out);
        }
        if !matches!(c.updates, UpdatesInfo::Ask { .. }) {
            return;
        }
        let rows = Self::rows(c);
        match self.list.nav(&rows, action, now) {
            Nav::Chosen(i) => act(out, if i == 0 { "update-yes" } else { "update-no" }, ""),
            Nav::Moved => {}
            Nav::None => {
                if action == "back" {
                    act(out, "update-no", "");
                }
            }
        }
    }

    /// The four digit boxes: the one under the cursor is the focus plate, digits already passed
    /// are dots.
    fn pin_boxes<'a>(&self, cx: &Cx, d: &mut Dlg<'a>) {
        let (u, t) = (cx.u, &cx.look);
        let (w, h, gap) = (130.0 * u, 150.0 * u, 28.0 * u);
        let total = 4.0 * w + 3.0 * gap;
        let x0 = (d.w - total) / 2.0;
        for (i, digit) in self.digits.iter().enumerate() {
            let x = x0 + i as f32 * (w + gap);
            let (text, ink) = if i == self.cursor {
                (digit.to_string(), t.accent_ink)
            } else if i < self.cursor {
                ("\u{2022}".to_string(), t.text)
            } else {
                (digit.to_string(), alpha_of(t.text, 0.6))
            };
            let label = container(txt_w(text, 72.0 * u, ink, Weight::Semi))
                .width(w)
                .height(h)
                .align_x(iced::alignment::Horizontal::Center)
                .align_y(iced::alignment::Vertical::Center);
            let el = if i == self.cursor {
                boxed(
                    w,
                    h,
                    crate::theme::RADIUS_ROW * u,
                    t.accent,
                    None,
                    Some(label.into()),
                )
                .into()
            } else {
                plate(cx, w, h, crate::theme::RADIUS_ROW * u, Some(label.into()))
            };
            d.items.push(at(x, d.y, el));
        }
        d.y += h + 36.0 * u;
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        let t = &cx.look;
        match &c.updates {
            UpdatesInfo::Ask {
                question,
                details,
                warning,
                no,
                ..
            } => {
                let mut d = Dlg::new(cx, 1040.0, Some("update"), question);
                if !warning.is_empty() {
                    d.para(warning, t.warm);
                }
                if !details.is_empty() {
                    d.para(&details.join("\n"), t.text_soft);
                }
                d.gap(10.0);
                d.rows(&Self::rows(c), &self.list);
                d.finish(&[
                    ("A", "Choose"),
                    ("B", if no.is_empty() { "Not now" } else { no }),
                ])
            }
            UpdatesInfo::Pin { title, notice } => {
                let mut d = Dlg::new(cx, 1040.0, Some("update"), title);
                d.gap(6.0);
                self.pin_boxes(cx, &mut d);
                // Always a line, so the dialog doesn't change height when "Wrong PIN" shows.
                d.para(if notice.is_empty() { " " } else { notice }, t.warm);
                d.finish(&[
                    (
                        "A",
                        if self.cursor + 1 == self.digits.len() {
                            "Confirm"
                        } else {
                            "Next"
                        },
                    ),
                    ("B", "Not now"),
                ])
            }
            UpdatesInfo::Installing {
                item,
                done,
                total,
                step,
                fraction,
            } => {
                let exact = fraction.is_some();
                let progress = match fraction {
                    Some(f) => f.clamp(0.0, 1.0),
                    None => *done as f32 / (*total).max(1) as f32,
                };
                let what = if step.is_empty() {
                    item.clone()
                } else {
                    format!("{step} {item}")
                };
                let count = if exact {
                    format!("{} %", (progress * 100.0).round() as u32)
                } else {
                    format!("{} of {}", done + 1, (*total).max(1))
                };
                let mut d = Dlg::new(cx, 1040.0, Some("update"), "Installing");
                d.para(&what, t.text_pill);
                d.gap(6.0);
                d.meter(progress.max(0.02));
                d.para(&format!("{count}. Leave the drive in."), t.text_dim);
                d.finish(&[])
            }
        }
    }
}

// ---- Storage ----

/// The games installed on this console, with Delete (after a confirmation). A game's disc installs
/// it again.
#[derive(Default)]
pub struct Storage {
    pub list: ListState,
    /// The id of the game whose Delete awaits its confirmation.
    pub confirming: Option<String>,
}

impl Storage {
    fn rows(c: &Ctx) -> Vec<Row> {
        if c.settings.installs.is_empty() {
            vec![Row::new("No games installed").enabled(false)]
        } else {
            c.settings
                .installs
                .iter()
                .map(|g| Row::new(g.title.clone()).detail(size_text(g.bytes)))
                .collect()
        }
    }

    /// The game went away (deleted): nothing is left to confirm.
    pub fn sync(&mut self, c: &Ctx) {
        if let Some(id) = &self.confirming
            && !c.settings.installs.iter().any(|g| &g.id == id)
        {
            self.confirming = None;
        }
    }

    #[cfg(feature = "walk")]
    pub fn label(&self, c: &Ctx) -> String {
        let row = Self::rows(c)
            .get(self.list.current)
            .map_or(String::new(), |r| r.label.clone());
        if self.confirming.is_some() {
            format!("{row} (confirm)")
        } else {
            row
        }
    }

    pub fn nav(&mut self, c: &Ctx, now: Instant, action: &str, out: &mut Acts) {
        self.sync(c);
        if let Some(id) = self.confirming.clone() {
            match action {
                "accept" => {
                    act(out, "delete-install", &id);
                    self.confirming = None;
                }
                "back" => self.confirming = None,
                _ => {}
            }
            return;
        }
        let rows = Self::rows(c);
        match self.list.nav(&rows, action, now) {
            Nav::Chosen(i) => {
                if let Some(g) = c.settings.installs.get(i) {
                    self.confirming = Some(g.id.clone());
                }
            }
            Nav::Moved => {}
            Nav::None => {
                if action == "back" {
                    act(out, "close", "");
                }
            }
        }
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        let rows = Self::rows(c);
        let game = self
            .confirming
            .as_ref()
            .and_then(|id| c.settings.installs.iter().find(|g| &g.id == id));
        let text = match game {
            Some(g) => format!(
                "Delete {}? Its disc installs it again. Saves stay.",
                g.title
            ),
            None => "Delete a game to make room. Its disc installs it again; saves stay.".into(),
        };
        let keys: &[(&str, &str)] = if self.confirming.is_some() {
            &[("A", "Delete"), ("B", "Cancel")]
        } else {
            &[("A", "Delete..."), ("B", "Back")]
        };
        let installed = c.settings.installs.iter().map(|g| g.bytes).sum::<u64>();
        settings_frame(
            cx,
            "Settings",
            plain_list(
                cx,
                &super::settings::places(c, "System"),
                super::settings::SIDEBAR_ROW_W * cx.u,
            ),
            "Storage",
            super::settings::settings_body(cx, Some(&self.list), &rows, &text, Vec::new()),
            status_line(
                cx,
                if installed > 0 {
                    format!("{} installed", size_text(installed))
                } else {
                    String::new()
                },
            ),
            keys,
        )
    }
}
