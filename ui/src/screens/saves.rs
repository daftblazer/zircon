//! Save manager: a sidebar of the places (internal memory, the memory cards, the drives to format)
//! and a pane of the focused place's games. Left/right picks the place, up/down the save, A opens Copy / Move / Earlier saves / Delete.
//! The last column lists drives that can be formatted as memory cards.

use std::time::Instant;

use iced::widget::{column, container, image};
use iced::{ContentFit, Length};
use zircon_console::{DriveInfo, HistoryInfo, PlaceSaves, SaveInfo};

use super::keyboard::{Keyboard, Typed};
use super::settings::SIDEBAR_ROW_W;
use super::{Acts, act};
use crate::images::Images;
use crate::state::Ctx;
use crate::theme::{self, with_alpha};
use crate::widgets::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Browse,
    Actions,
    Target,
    Confirm,
    History,
    Restore,
    Format,
    /// A new name for the focused memory card.
    Rename,
}

pub struct Saves {
    pub place: usize,
    pub save: usize,
    pub drive: usize,
    pub step: Step,
    pending_op: String,
    pending_entry: String,
    pending_time: String,
    pub sheet: ListState,
    keyboard: Keyboard,
    /// The step whose sheet was drawn last, so the sheet can leave with its content after the
    /// step went back to Browse.
    last_sheet: std::cell::Cell<Step>,
    /// The places the cursor was last fitted to (a change resets the step).
    seen_places: Option<Vec<String>>,
}

impl Default for Saves {
    fn default() -> Self {
        Saves {
            place: 0,
            save: 0,
            drive: 0,
            step: Step::Browse,
            pending_op: String::new(),
            pending_entry: String::new(),
            pending_time: String::new(),
            sheet: ListState::default(),
            keyboard: Keyboard::default(),
            last_sheet: std::cell::Cell::new(Step::Browse),
            seen_places: None,
        }
    }
}

// ---- dates ----

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Seconds since the epoch of an RFC 3339 time in UTC ("2026-11-20T18:30:00Z"), the part before
/// any fraction or offset.
pub fn parse_utc(iso: &str) -> Option<i64> {
    let (date, time) = iso.split_once('T')?;
    let mut d = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time
        .trim_end_matches('Z')
        .split([':', '.', '+'])
        .map(|x| x.parse::<i64>().ok());
    let (hh, mm, ss) = (t.next()??, t.next()??, t.next().flatten().unwrap_or(0));
    // Days from civil (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + hh * 3600 + mm * 60 + ss)
}

/// The local calendar fields of an epoch time: (year, month 0..11, day, hour, minute).
fn local_fields(epoch: i64) -> (i32, usize, u32, u32, u32) {
    let t = epoch as libc::time_t;
    // SAFETY: localtime_r writes a plain struct tm; both pointers are valid.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let ok = unsafe { !libc::localtime_r(&t, &mut tm).is_null() };
    if !ok {
        return (1970, 0, 1, 0, 0);
    }
    (
        tm.tm_year + 1900,
        tm.tm_mon.clamp(0, 11) as usize,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
    )
}

/// "20 Nov 2026" (the date of the last save, in the local time zone).
pub fn day(iso: &str) -> String {
    match parse_utc(iso) {
        Some(e) => {
            let (y, mo, d, _, _) = local_fields(e);
            format!("{d} {} {y}", MONTHS[mo])
        }
        None => String::new(),
    }
}

/// "20 Nov 2026, 18:30".
pub fn when(iso: &str) -> String {
    match parse_utc(iso) {
        Some(e) => {
            let (y, mo, d, h, mi) = local_fields(e);
            format!("{d} {} {y}, {h:02}:{mi:02}", MONTHS[mo])
        }
        None => iso.to_string(),
    }
}

/// What a drive in the Format column says about itself under its name.
fn drive_info(d: &DriveInfo) -> String {
    if d.needs_format {
        return "This card needs formatting".into();
    }
    if !d.whole {
        return size_text(d.size_bytes);
    }
    let on = if d.contents.is_empty() {
        "Nothing on it".to_string()
    } else {
        d.contents.join(", ")
    };
    format!("{}  \u{b7}  {on}", size_text(d.size_bytes))
}

/// The erase warning: a whole drive loses everything on it, whatever it was.
fn erase_note(d: &DriveInfo) -> String {
    if !d.whole {
        return "Everything on this drive will be erased and it becomes an empty memory card."
            .into();
    }
    let on = if d.contents.is_empty() {
        String::new()
    } else {
        format!(" ({})", d.contents.join(", "))
    };
    format!(
        "Everything on this drive{on} will be erased, whatever it is, and it becomes an empty memory card."
    )
}

impl Saves {
    fn drives_focused(&self, c: &Ctx) -> bool {
        self.place == c.places.len()
    }

    /// The last row at the side: Format a drive, after the places. A handheld takes no drives.
    fn last_place(c: &Ctx) -> usize {
        if crate::handheld::dir().is_some() {
            c.places.len().saturating_sub(1)
        } else {
            c.places.len()
        }
    }

    fn cur_place<'c>(&self, c: &'c Ctx) -> Option<&'c PlaceSaves> {
        c.places.get(self.place)
    }

    fn cur_save<'c>(&self, c: &'c Ctx) -> Option<&'c SaveInfo> {
        self.cur_place(c).and_then(|p| p.saves.get(self.save))
    }

    fn cur_drive<'c>(&self, c: &'c Ctx) -> Option<&'c DriveInfo> {
        c.drives.get(self.drive)
    }

    fn history<'c>(&self, c: &'c Ctx) -> &'c [HistoryInfo] {
        self.cur_save(c).map_or(&[], |s| &s.history)
    }

    fn others<'c>(&self, c: &'c Ctx) -> Vec<&'c PlaceSaves> {
        c.places
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != self.place)
            .map(|(_, p)| p)
            .collect()
    }

    /// The places or drives changed under the cursor: keep it inside, back to browsing.
    pub fn sync(&mut self, c: &Ctx) {
        let tags: Vec<String> = c
            .places
            .iter()
            .map(|p| format!("{}:{}", p.tag, p.saves.len()))
            .collect();
        if self.seen_places.as_ref() != Some(&tags) {
            if self.seen_places.is_some() || !c.places.is_empty() {
                if self.place > Self::last_place(c) {
                    self.place = Self::last_place(c);
                }
                if let Some(p) = self.cur_place(c)
                    && self.save >= p.saves.len()
                {
                    self.save = p.saves.len().saturating_sub(1);
                }
                self.step = Step::Browse;
            }
            self.seen_places = Some(tags);
        }
        if self.drive >= c.drives.len() {
            self.drive = c.drives.len().saturating_sub(1);
        }
    }

    fn sheet_items(&self, c: &Ctx) -> Vec<(Row, Option<String>)> {
        // (row, the place tag or history entry or op it stands for)
        match self.sheet_step() {
            Step::Actions => {
                let h = self.history(c);
                let has_others = !self.others(c).is_empty();
                vec![
                    (
                        Row::new("Copy to...").enabled(has_others),
                        Some("copy".into()),
                    ),
                    (
                        Row::new("Move to...").enabled(has_others),
                        Some("move".into()),
                    ),
                    (
                        Row::new("Earlier saves")
                            .enabled(!h.is_empty())
                            .detail(if h.is_empty() {
                                "none".to_string()
                            } else {
                                h.len().to_string()
                            }),
                        Some("history".into()),
                    ),
                    (Row::new("Delete"), Some("delete".into())),
                    (Row::new("Cancel"), Some("cancel".into())),
                ]
            }
            Step::Target => {
                let mut v: Vec<_> = self
                    .others(c)
                    .iter()
                    .map(|p| (Row::new(p.name.clone()), Some(p.tag.clone())))
                    .collect();
                v.push((Row::new("Cancel"), None));
                v
            }
            Step::Confirm => vec![
                (Row::new("Delete this save"), Some("yes".into())),
                (Row::new("Keep it"), Some("no".into())),
            ],
            Step::History => {
                let mut v: Vec<_> = self
                    .history(c)
                    .iter()
                    .map(|h| (Row::new(when(&h.time)), Some(h.entry.clone())))
                    .collect();
                v.push((Row::new("Back"), None));
                v
            }
            Step::Restore => vec![
                (Row::new("Restore this save"), Some("yes".into())),
                (Row::new("Keep the current save"), Some("no".into())),
            ],
            Step::Format => vec![
                (Row::new("Erase and format"), Some("yes".into())),
                (Row::new("Cancel"), Some("no".into())),
            ],
            Step::Browse | Step::Rename => Vec::new(),
        }
    }

    fn choose(&mut self, c: &Ctx, i: usize, out: &mut Acts) {
        let items = self.sheet_items(c);
        let key = items[i].1.clone();
        let label = items[i].0.label.clone();
        match self.step {
            Step::Actions => match key.as_deref() {
                Some("cancel") => self.step = Step::Browse,
                Some("history") => {
                    self.step = Step::History;
                    self.sheet.jump(0);
                }
                Some(op) => {
                    self.pending_op = op.to_string();
                    self.step = if op == "delete" {
                        Step::Confirm
                    } else {
                        Step::Target
                    };
                    self.sheet.jump(0);
                }
                None => {}
            },
            Step::Target => match key {
                None => self.step = Step::Actions,
                Some(tag) => {
                    if let (Some(s), Some(p)) = (self.cur_save(c), self.cur_place(c)) {
                        let arg =
                            serde_json::json!({"cart_id": s.cart_id, "from": p.tag, "to": tag});
                        act(out, &self.pending_op.clone(), &arg.to_string());
                    }
                    self.step = Step::Browse;
                }
            },
            Step::History => match key {
                None => self.step = Step::Actions,
                Some(entry) => {
                    self.pending_entry = entry;
                    self.pending_time = label;
                    self.step = Step::Restore;
                    self.sheet.jump(0);
                }
            },
            Step::Restore => {
                if key.as_deref() == Some("yes")
                    && let (Some(s), Some(p)) = (self.cur_save(c), self.cur_place(c))
                {
                    let arg = serde_json::json!({"cart_id": s.cart_id, "place": p.tag, "entry": self.pending_entry});
                    act(out, "restore", &arg.to_string());
                }
                self.step = Step::Browse;
            }
            Step::Format => {
                if key.as_deref() == Some("yes")
                    && let Some(d) = self.cur_drive(c)
                {
                    act(out, "format-drive", &d.key);
                }
                self.step = Step::Browse;
            }
            Step::Confirm => {
                if key.as_deref() == Some("yes")
                    && let (Some(s), Some(p)) = (self.cur_save(c), self.cur_place(c))
                {
                    let arg = serde_json::json!({"cart_id": s.cart_id, "place": p.tag});
                    act(out, "delete", &arg.to_string());
                }
                self.step = Step::Browse;
            }
            Step::Browse | Step::Rename => {}
        }
    }

    #[cfg(feature = "walk")]
    /// The keyboard's cursor while it is up, for the walker.
    pub fn typing(&self) -> String {
        match self.step {
            Step::Rename => self.keyboard.digest(),
            _ => String::new(),
        }
    }

    /// The focused place when it is a memory card, which can be renamed.
    fn cur_card<'c>(&self, c: &'c Ctx) -> Option<&'c PlaceSaves> {
        self.cur_place(c).filter(|p| !p.internal)
    }

    pub fn nav(&mut self, c: &Ctx, now: Instant, action: &str, out: &mut Acts) {
        self.sync(c);
        if self.step == Step::Browse {
            let n_places = Self::last_place(c);
            if action == "left" && self.place > 0 {
                self.place -= 1;
                self.save = 0;
            } else if action == "right" && self.place < n_places {
                self.place += 1;
                self.save = 0;
                self.drive = 0;
            } else if self.drives_focused(c) {
                match action {
                    "up" if self.drive > 0 => self.drive -= 1,
                    "down" if self.drive + 1 < c.drives.len() => self.drive += 1,
                    "accept" if self.cur_drive(c).is_some() => {
                        self.step = Step::Format;
                        self.sheet.jump(1);
                    }
                    "back" => act(out, "close", ""),
                    _ => {}
                }
            } else if action == "up" && self.save > 0 {
                self.save -= 1;
            } else if action == "down"
                && self
                    .cur_place(c)
                    .is_some_and(|p| self.save + 1 < p.saves.len())
            {
                self.save += 1;
            } else if action == "accept" && self.cur_save(c).is_some_and(|s| !s.in_use) {
                self.step = Step::Actions;
                self.sheet.jump(0);
            } else if action == "x"
                && let Some(p) = self.cur_card(c)
            {
                self.keyboard = Keyboard::new(&p.name, zircon_console::CARD_NAME_MAX);
                self.step = Step::Rename;
            } else if action == "back" {
                act(out, "close", "");
            }
            return;
        }
        if self.step == Step::Rename {
            match self.keyboard.nav(action) {
                Typed::Going => {}
                Typed::Cancelled => self.step = Step::Browse,
                Typed::Done(name) => {
                    if let Some(p) = self.cur_card(c).filter(|p| p.name != name) {
                        let arg = serde_json::json!({"place": p.tag, "name": name});
                        act(out, "rename-card", &arg.to_string());
                    }
                    self.step = Step::Browse;
                }
            }
            return;
        }
        if action == "back" {
            self.step = match self.step {
                Step::Restore => Step::History,
                Step::Target | Step::Confirm | Step::History => Step::Actions,
                _ => Step::Browse,
            };
            return;
        }
        let rows: Vec<Row> = self.sheet_items(c).into_iter().map(|i| i.0).collect();
        if let Nav::Chosen(i) = self.sheet.nav(&rows, action, now) {
            self.choose(c, i, out);
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.sheet.animating(now)
    }

    /// The step the sheet shows: the current one, or while the sheet leaves the one it left.
    fn sheet_step(&self) -> Step {
        if self.step == Step::Browse {
            self.last_sheet.get()
        } else {
            self.step
        }
    }

    fn sheet_title(&self, c: &Ctx) -> String {
        if self.sheet_step() == Step::Format {
            return self.cur_drive(c).map_or(String::new(), |d| {
                if d.whole {
                    format!("{}, {}", d.name, size_text(d.size_bytes))
                } else {
                    d.name.clone()
                }
            });
        }
        self.cur_save(c).map_or(String::new(), |s| s.title.clone())
    }

    fn sheet_note(&self, c: &Ctx) -> String {
        match self.sheet_step() {
            Step::History => "Earlier saves, newest first".into(),
            Step::Restore => format!(
                "Go back to the save from {}? Your current save is kept in the history.",
                self.pending_time
            ),
            Step::Format => self.cur_drive(c).map_or(String::new(), erase_note),
            Step::Confirm => "The save and its earlier saves are deleted from this card.".into(),
            _ => String::new(),
        }
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx, imgs: &Images) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let (_, (_, _, pw, ph)) = settings_panes(cx);
        let (bw, bh) = (pw - 64.0 * u, ph - 230.0 * u);

        // The sidebar: the places and the drives that can be formatted.
        let mut side: Vec<Row> = c
            .places
            .iter()
            .map(|p| {
                let r = Row::new(p.name.clone())
                    .icon(if p.internal { "drive" } else { "card" })
                    .detail(size_text(p.free_bytes));
                match c
                    .drives
                    .iter()
                    .find(|d| d.name == p.name && d.size_bytes > 0)
                {
                    Some(d) => {
                        r.meter(1.0 - (p.free_bytes as f32 / d.size_bytes as f32).clamp(0.0, 1.0))
                    }
                    None => r,
                }
            })
            .collect();
        if crate::handheld::dir().is_none() {
            side.push(Row::new("Format a drive").icon("gear"));
        }
        let cursor = ListState::keyed(
            cx,
            "saves-side",
            self.place.min(side.len().saturating_sub(1)),
            true,
        );

        // The pane: the focused place's games as tall rows, or the drives.
        let mut body: Vec<(String, f32, El)> = Vec::new();
        let glide = Glide::new(cx, "saves-rows");
        let (title, status, a_label) = if self.drives_focused(c) {
            let n = c.drives.len();
            for (i, d) in c.drives.iter().enumerate() {
                let sub = drive_info(d);
                let a = glide.appear(cx, &d.name);
                body.push((
                    d.name.clone(),
                    a,
                    tall_row(
                        &row_cx(cx, a),
                        bw,
                        i == self.drive,
                        None,
                        "drive",
                        &d.name,
                        &sub,
                        d.needs_format,
                    ),
                ));
            }
            if n == 0 {
                body.push((
                    String::new(),
                    1.0,
                    txt("No drives found", 32.0 * u, t.text_dim).into(),
                ));
            }
            (
                "Format a drive".to_string(),
                "Make any USB drive a memory card. This erases it.".to_string(),
                "Format",
            )
        } else if let Some(p) = self.cur_place(c) {
            for (si, s) in p.saves.iter().enumerate() {
                let handle = if s.icon.is_empty() {
                    None
                } else {
                    imgs.get(std::path::Path::new(&s.icon))
                };
                let sub = if s.in_use {
                    "In use by the running game".to_string()
                } else {
                    let earlier = if s.history.is_empty() {
                        String::new()
                    } else {
                        format!("  \u{b7}  {} earlier", s.history.len())
                    };
                    format!("Saved {}{earlier}", day(&s.last_played))
                };
                let a = glide.appear(cx, &s.title);
                body.push((
                    s.title.clone(),
                    a,
                    tall_row(
                        &row_cx(cx, a),
                        bw,
                        si == self.save,
                        handle,
                        "controls",
                        &s.title,
                        &sub,
                        s.in_use,
                    ),
                ));
            }
            if p.saves.is_empty() {
                body.push((
                    String::new(),
                    1.0,
                    txt("No saves", 32.0 * u, t.text_dim).into(),
                ));
            }
            let n = p.saves.len();
            (
                p.name.clone(),
                format!("{n} {}", if n == 1 { "game" } else { "games" }),
                "Options",
            )
        } else {
            (String::new(), String::new(), "Options")
        };
        // Rows that don't fit scroll: the focused one stays in view.
        let pitch = 124.0 * u;
        let fit = ((bh + 8.0 * u) / pitch).floor().max(1.0) as usize;
        let focus = if self.drives_focused(c) {
            self.drive
        } else {
            self.save
        };
        let first = (focus + 1)
            .saturating_sub(fit)
            .min(body.len().saturating_sub(fit));
        let mut rows_l: Vec<El> = Vec::new();
        for (i, (id, a, el)) in body.into_iter().enumerate().skip(first).take(fit) {
            let rest = (i - first) as f32 * pitch;
            rows_l.push(at(0.0, glide.top(cx, &id, rest, a), el));
        }
        if c.loading_saves {
            rows_l.push(at(
                24.0 * u,
                0.0,
                txt("Reading memory cards...", 32.0 * u, t.text_dim),
            ));
        }
        let content = layers_sized(bw, bh, rows_l);
        let mut keys = vec![("\u{2190}\u{2192}", "Place"), ("A", a_label)];
        if self.cur_card(c).is_some() {
            keys.push(("X", "Rename card"));
        }
        keys.push(("B", "Back"));
        let screen = settings_frame(
            cx,
            "Save manager",
            menu_list(cx, &side, &cursor, SIDEBAR_ROW_W * u),
            &title,
            content,
            status_line(cx, status),
            &keys,
        );
        // An option sheet: a glass dialog over the dimmed screen; it leaves with the last
        // step's content.
        let open = self.step != Step::Browse;
        if open {
            self.last_sheet.set(self.step);
        }
        let Some(cx) = &dialog_phase(cx, "saves-sheet", open) else {
            return screen;
        };
        let t = &cx.look;
        if self.sheet_step() == Step::Rename {
            return layers(vec![
                screen,
                at(0.0, 0.0, rect(cx.w, cx.h, 0.0, t.scrim)),
                self.keyboard.view(cx, "Name this memory card"),
            ]);
        }
        let rows: Vec<Row> = self.sheet_items(c).into_iter().map(|i| i.0).collect();
        let note = self.sheet_note(c);
        let w = 1040.0 * u;
        let inner = w - 120.0 * u;
        let lines = if note.is_empty() {
            0
        } else {
            ((text_width(&note, 30.0 * u) / inner).ceil() as usize).max(1)
        };
        // At most six rows show; the cursor keeps its row in view.
        let max_rows = 6;
        let start = (self.sheet.current + 1).saturating_sub(max_rows);
        let shown: Vec<Row> = rows.iter().skip(start).take(max_rows).cloned().collect();
        let st = ListState::keyed(
            cx,
            "saves-sheet",
            self.sheet.current - start.min(self.sheet.current),
            true,
        );
        let (_, list_h) = row_geometry(u, &shown);
        let note_h = lines as f32 * 42.0 * u;
        let h = 60.0 * u + 70.0 * u + note_h + 24.0 * u + list_h + 120.0 * u;
        let mut l: Vec<El> = vec![at(
            60.0 * u,
            50.0 * u,
            container(txt_w(
                elide(&self.sheet_title(c), 46.0 * u, inner),
                46.0 * u,
                t.text,
                Weight::Semi,
            ))
            .height(70.0 * u)
            .align_y(iced::Alignment::Center),
        )];
        if !note.is_empty() {
            l.push(at(
                60.0 * u,
                126.0 * u,
                txt(note, 30.0 * u, t.text_soft)
                    .width(Length::Fixed(inner))
                    .line_height(iced::widget::text::LineHeight::Relative(1.35)),
            ));
        }
        l.push(at(
            60.0 * u,
            140.0 * u + note_h + 24.0 * u,
            menu_list(cx, &shown, &st, inner),
        ));
        l.push(at_br(
            44.0 * u,
            36.0 * u,
            hints(cx, &[("A", "Choose"), ("B", "Back")]),
        ));
        layers(vec![
            screen,
            at(0.0, 0.0, rect(cx.w, cx.h, 0.0, t.scrim)),
            dialog(cx, w, h, layers_sized(w, h, l)),
        ])
    }
}

/// A tall row of the Save manager's pane: art (or an icon on a plate) 84 u, the name, a second
/// line; the focused one is the solid accent plate.
#[allow(clippy::too_many_arguments)]
fn tall_row<'a>(
    cx: &Cx,
    width: f32,
    focused: bool,
    art: Option<iced::widget::image::Handle>,
    icon_kind: &str,
    name: &str,
    sub: &str,
    warn: bool,
) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let h = 116.0 * u;
    let ink = if focused { t.accent_ink } else { t.text };
    let sub_ink = if warn && !focused {
        t.warm
    } else {
        with_alpha(ink, 0.7 * ink.a)
    };
    let mut l: Vec<El> = Vec::new();
    if focused {
        l.push(at(
            0.0,
            0.0,
            rect(
                width,
                h,
                theme::RADIUS_ROW * u,
                with_alpha(t.accent, 0.96 * t.accent.a),
            ),
        ));
    }
    let art_el: El = match art {
        Some(handle) => image(handle)
            .width(84.0 * u)
            .height(84.0 * u)
            .content_fit(ContentFit::Cover)
            .border_radius(theme::RADIUS_ART * u)
            .into(),
        None => layers_sized(
            84.0 * u,
            84.0 * u,
            vec![
                at(
                    0.0,
                    0.0,
                    rect(
                        84.0 * u,
                        84.0 * u,
                        theme::RADIUS_ART * u,
                        if focused {
                            with_alpha(ink, 0.12)
                        } else {
                            t.surface
                        },
                    ),
                ),
                at(
                    22.0 * u,
                    22.0 * u,
                    icon(icon_kind, 40.0 * u, with_alpha(ink, 0.75 * ink.a)),
                ),
            ],
        ),
    };
    l.push(at(28.0 * u, 16.0 * u, art_el));
    l.push(at(
        140.0 * u,
        0.0,
        container(
            column![
                txt_w(
                    elide(name, 32.0 * u, width - 200.0 * u),
                    32.0 * u,
                    ink,
                    if focused {
                        Weight::Semi
                    } else {
                        Weight::Normal
                    }
                ),
                txt(elide(sub, 26.0 * u, width - 200.0 * u), 26.0 * u, sub_ink),
            ]
            .spacing(4.0 * u),
        )
        .height(h)
        .align_y(iced::Alignment::Center),
    ));
    layers_sized(width, h, l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_parses_to_epoch() {
        assert_eq!(parse_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_utc("2000-03-01T00:00:00Z"), Some(951868800));
        assert_eq!(parse_utc("2026-11-20T18:30:00Z"), Some(1795199400));
        assert_eq!(parse_utc("nonsense"), None);
    }

    #[test]
    fn empty_date_is_empty() {
        assert_eq!(day(""), "");
    }
}
