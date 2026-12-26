//! Settings and the two screens opened from it that share its look: Display and Sound.

use std::time::Instant;

use iced::Length;
use iced::widget::{container, row, text};
use zircon_console::display::{Mode, Setting};
use zircon_console::timezone;

use super::{Acts, Memory, act};
use crate::state::Ctx;
use crate::theme::ACCENTS;
use crate::widgets::*;

/// One entry of a settings page.
#[derive(Debug, Clone)]
struct Entry {
    label: String,
    icon: &'static str,
    /// What goes to the console (or the shell) when chosen; "" for none.
    act: &'static str,
    /// What goes with it.
    arg: &'static str,
    /// The page it opens.
    page: Option<&'static str>,
    detail: String,
    hint: String,
}

fn entry(label: &str, icon: &'static str, detail: &str, hint: &str) -> Entry {
    Entry {
        label: label.into(),
        icon,
        act: "",
        arg: "",
        page: None,
        detail: detail.into(),
        hint: hint.into(),
    }
}

impl Entry {
    fn act(mut self, a: &'static str) -> Entry {
        self.act = a;
        self
    }

    fn page(mut self, p: &'static str) -> Entry {
        self.page = Some(p);
        self
    }
}

fn stepping(text: &str) -> String {
    format!("\u{2039}  {text}  \u{203a}")
}

const APPEARANCES: [(&str, &str); 2] = [("dark", "Dark"), ("light", "Light")];
const STARTUP_MODES: [(&str, &str); 2] = [("play", "Play it"), ("show", "Show it")];
const INTERNAL: [(&str, &str); 2] = [("on", "On"), ("off", "Off")];
const POLICIES: [(&str, &str); 3] = [("auto", "Automatic"), ("ask", "Ask"), ("off", "Off")];

fn name_of<'a>(list: &[(&'a str, &'a str)], id: &str) -> &'a str {
    list.iter()
        .find(|(i, _)| *i == id)
        .map_or(list[0].1, |(_, n)| n)
}

/// The pages of the time zones' regions ([`timezone::REGIONS`], in that order).
const REGION_PAGES: [&str; timezone::REGIONS.len()] =
    ["tz0", "tz1", "tz2", "tz3", "tz4", "tz5", "tz6"];

fn region(page: &str) -> Option<&'static timezone::Region> {
    let i = REGION_PAGES.iter().position(|p| *p == page)?;
    timezone::REGIONS.get(i)
}

/// How many levels down a page is.
fn depth(page: &str) -> i32 {
    match page {
        "" => 0,
        "timezone" => 2,
        p if region(p).is_some() => 3,
        _ => 1,
    }
}

/// Settings: a short top level (Display, Sound, Controllers, Appearance, System, Updates) whose
/// rows open a screen of their own or a page of this one. B goes back one level, and each level's
/// focused row is remembered ([`Memory`]), also across the screens opened from here.
pub struct Settings {
    pub list: ListState,
    pub page: String,
}

impl Settings {
    /// The screen as it is opened: on the remembered page and row.
    pub fn open(memory: &Memory, c: &Ctx, now: Instant) -> Settings {
        let mut s = Settings {
            list: ListState::default(),
            page: memory.settings_page.clone(),
        };
        let n = s.entries(c).len();
        s.list.jump(memory.row(&s.page).min(n.saturating_sub(1)));
        let _ = now;
        s
    }

    fn entries(&self, c: &Ctx) -> Vec<Entry> {
        let mut list = self.all_entries(c);
        // A handheld has one screen, one gamepad and one game; the system under Zircon sets its
        // clock and its volume, and brings its updates.
        if crate::handheld::dir().is_some() {
            list.retain(|e| {
                !matches!(
                    e.act,
                    "open-display"
                        | "open-sound"
                        | "open-controls"
                        | "open-storage"
                        | "startup-disc"
                        | "internal-saves"
                        | "pin-set"
                        | "pin-change"
                        | "pin-off"
                ) && !matches!(e.page, Some("timezone" | "updates"))
            });
        }
        list
    }

    fn all_entries(&self, c: &Ctx) -> Vec<Entry> {
        let info = &c.settings;
        let appearance = name_of(&APPEARANCES, &info.appearance);
        let accent = ACCENTS
            .iter()
            .find(|a| a.id == info.accent)
            .unwrap_or(&ACCENTS[0]);
        let startup = name_of(&STARTUP_MODES, &info.startup_disc);
        let internal = name_of(&INTERNAL, &info.internal_saves);
        let policy = name_of(&POLICIES, &info.updates);
        let language = info
            .languages
            .iter()
            .find(|l| l.id == info.language)
            .map_or("English", |l| l.name.as_str());
        let pads = c.pad_count();
        if let Some(r) = region(&self.page) {
            return r
                .zones
                .iter()
                .map(|z| {
                    let on = z.id == info.timezone;
                    let mut e = entry(z.name, "globe", if on { "In use" } else { "" }, "");
                    e.arg = z.id;
                    e.act("time-zone")
                })
                .collect();
        }
        match self.page.as_str() {
            "timezone" => timezone::REGIONS
                .iter()
                .zip(REGION_PAGES)
                .map(|(r, page)| {
                    let here = r.zones.iter().any(|z| z.id == info.timezone);
                    // A region of one zone is chosen here, with no page of its own.
                    if let [z] = r.zones {
                        let on = if here { "In use" } else { "" };
                        let mut e = entry(z.name, "globe", on, "The clock follows it.");
                        e.arg = z.id;
                        return e.act("time-zone");
                    }
                    let detail = if here {
                        timezone::name(&info.timezone)
                    } else {
                        "\u{203a}"
                    };
                    entry(r.name, "globe", detail, "The clock follows it.").page(page)
                })
                .collect(),
            "appearance" => vec![
                entry("Mode", "display", &stepping(appearance), "Dark or light.").act("appearance"),
                entry(
                    "Accent colour",
                    "gem",
                    &stepping(accent.name),
                    "Focus and highlights.",
                )
                .act("accent"),
            ],
            "system" => {
                let mut v = vec![
                    entry(
                        "Language",
                        "globe",
                        &stepping(language),
                        "For games that follow the console.",
                    )
                    .act("language"),
                    entry(
                        "Time Zone",
                        "globe",
                        timezone::name(&info.timezone),
                        "For the clock and the times of saves.",
                    )
                    .page("timezone"),
                    entry(
                        "Disc in at start-up",
                        "drive",
                        &stepping(startup),
                        "Play it: the disc starts at once.\nShow it: it waits on the home screen for A.",
                    )
                    .act("startup-disc"),
                    entry(
                        "Internal storage",
                        "console",
                        &stepping(internal),
                        "Whether games may also save on the console. Reinstalling the system erases those saves.",
                    )
                    .act("internal-saves"),
                    entry(
                        "Save manager",
                        "saves",
                        "\u{203a}",
                        "Copy, move, delete and restore saves. Name and format memory cards.",
                    )
                    .act("open-saves"),
                    entry(
                        "Storage",
                        "drive",
                        &format!(
                            "{} {}",
                            info.installs.len(),
                            if info.installs.len() == 1 { "game" } else { "games" }
                        ),
                        "Installed games. Delete one to make room; its disc installs it again.",
                    )
                    .act("open-storage"),
                ];
                v.push(if info.update_pin {
                    entry(
                        "Update PIN",
                        "gear",
                        "On",
                        "A system update and remote debugging ask for it first.\n\nA changes the PIN.",
                    )
                    .act("pin-change")
                } else {
                    entry(
                        "Update PIN",
                        "gear",
                        "Off",
                        "A four-digit PIN that a system update or remote debugging asks for after you say yes.",
                    )
                    .act("pin-set")
                });
                if info.update_pin {
                    v.push(
                        entry(
                            "Turn off update PIN",
                            "gear",
                            "\u{203a}",
                            "Asks for the current PIN.",
                        )
                        .act("pin-off"),
                    );
                }
                if info.debug.available {
                    let hint = if info.debug.on {
                        let at = if info.debug.addresses.is_empty() {
                            String::new()
                        } else {
                            format!(" at {}", info.debug.addresses.join(", "))
                        };
                        format!(
                            "Log in as {}{at} with the allowed key.\n\nA switches it off.",
                            info.debug.user
                        )
                    } else {
                        "To allow it, insert a drive with zircon-debug.pub (an SSH public key)."
                            .into()
                    };
                    let e = entry(
                        "Remote debugging",
                        "gear",
                        if info.debug.on { "On" } else { "Off" },
                        &hint,
                    );
                    v.push(if info.debug.on { e.act("debug-off") } else { e });
                }
                v
            }
            "updates" => {
                let source = info.update_source.as_str();
                vec![
                    entry(
                        "Install updates",
                        "update",
                        &stepping(policy),
                        "Automatic: what's installed updates itself; system updates and new things ask.\nAsk: everything asks.\nOff: updates are ignored.",
                    )
                    .act("updates"),
                    entry(
                        "Check for updates",
                        "update",
                        "\u{203a}",
                        if source.is_empty() {
                            "No update address set."
                        } else {
                            "Downloads newer versions from the update address. Each is checked before it installs."
                        },
                    )
                    .act("check-updates"),
                    {
                        let e = entry(
                            "Update address",
                            "globe",
                            if source.is_empty() { "None" } else { "Forget" },
                            &if source.is_empty() {
                                "Updates come from drives only. To set an address, insert a drive with zircon-update-source.txt.".to_string()
                            } else {
                                format!("{source}\n\nA forgets it.")
                            },
                        );
                        if source.is_empty() { e } else { e.act("forget-update-source") }
                    },
                ]
            }
            _ => vec![
                entry(
                    "Display",
                    "display",
                    "\u{203a}",
                    "Resolution, refresh rate, VRR.",
                )
                .act("open-display"),
                entry("Sound", "sound", "\u{203a}", "Volume and speaker setup.").act("open-sound"),
                entry(
                    "Controllers",
                    "controls",
                    &if pads == 0 {
                        "\u{203a}".to_string()
                    } else {
                        format!("{pads} connected")
                    },
                    "Players, button layout, stick deadzones.",
                )
                .act("open-controls"),
                entry(
                    "Appearance",
                    "gem",
                    "\u{203a}",
                    &format!("{appearance}, {}.", accent.name),
                )
                .page("appearance"),
                entry(
                    "System",
                    "gear",
                    "\u{203a}",
                    if crate::handheld::dir().is_some() {
                        "Language, saves."
                    } else {
                        "Language, time zone, start-up, saves, storage."
                    },
                )
                .page("system"),
                entry("Updates", "update", "\u{203a}", &format!("{policy}.")).page("updates"),
            ],
        }
    }

    #[cfg(feature = "walk")]
    /// The focused row's text (what the walker's state key names).
    pub fn label(&self, c: &Ctx) -> String {
        self.entries(c)
            .get(self.list.current)
            .map_or(String::new(), |e| e.label.clone())
    }

    fn title(&self) -> &'static str {
        match self.page.as_str() {
            "appearance" => "Appearance",
            "timezone" => "Time Zone",
            p if region(p).is_some() => region(p).map_or("", |r| r.name),
            "system" => "System",
            "updates" => "Updates",
            _ => "Settings",
        }
    }

    /// The place of the top level the page belongs to (marked in the sidebar).
    fn place(&self) -> &'static str {
        match self.page.as_str() {
            p if p == "timezone" || region(p).is_some() => "System",
            _ => self.title(),
        }
    }

    /// Where B goes from the page.
    fn parent(&self) -> &'static str {
        match self.page.as_str() {
            "timezone" => "system",
            p if region(p).is_some() => "timezone",
            _ => "",
        }
    }

    /// The choices a stepper row cycles through, and the current one.
    fn choices(c: &Ctx, act_name: &str) -> Option<(Vec<String>, String)> {
        let info = &c.settings;
        let ids = |l: &[(&str, &str)]| l.iter().map(|(i, _)| i.to_string()).collect::<Vec<_>>();
        Some(match act_name {
            "updates" => (ids(&POLICIES), info.updates.clone()),
            "language" => (
                info.languages.iter().map(|l| l.id.clone()).collect(),
                info.language.clone(),
            ),
            "appearance" => (ids(&APPEARANCES), info.appearance.clone()),
            "accent" => (
                ACCENTS.iter().map(|a| a.id.to_string()).collect(),
                info.accent.clone(),
            ),
            "startup-disc" => (ids(&STARTUP_MODES), info.startup_disc.clone()),
            "internal-saves" => (ids(&INTERNAL), info.internal_saves.clone()),
            _ => return None,
        })
    }

    /// Steps the value of a stepper row by `dir` (wrapping) and tells the console.
    fn step(c: &Ctx, name: &str, dir: isize, out: &mut Acts) {
        let Some((ids, now)) = Self::choices(c, name) else {
            return;
        };
        if ids.len() < 2 {
            return;
        }
        let i = ids.iter().position(|x| *x == now).unwrap_or(0) as isize;
        let n = ids.len() as isize;
        act(out, name, &ids[((i + dir + n) % n) as usize]);
    }

    fn show(&mut self, memory: &mut Memory, c: &Ctx, to: &str) {
        memory.set_row(&self.page, self.list.current);
        memory.settings_page = to.to_string();
        self.page = to.to_string();
        let n = self.entries(c).len();
        self.list.jump(memory.row(to).min(n.saturating_sub(1)));
    }

    pub fn nav(
        &mut self,
        c: &Ctx,
        memory: &mut Memory,
        now: Instant,
        action: &str,
        out: &mut Acts,
    ) {
        let entries = self.entries(c);
        let rows: Vec<Row> = entries.iter().map(|e| Row::new(e.label.clone())).collect();
        self.list.sync(&rows);
        let Some(e) = entries.get(self.list.current).cloned() else {
            return;
        };
        let stepper = Self::choices(c, e.act).is_some();
        if stepper && (action == "left" || action == "right") {
            Self::step(c, e.act, if action == "left" { -1 } else { 1 }, out);
            return;
        }
        match self.list.nav(&rows, action, now) {
            Nav::Chosen(_) => {
                if let Some(p) = e.page {
                    self.show(memory, c, p);
                } else if stepper {
                    Self::step(c, e.act, 1, out);
                } else if !e.act.is_empty() {
                    memory.set_row(&self.page, self.list.current);
                    act(out, e.act, e.arg);
                    if e.act == "time-zone" {
                        self.show(memory, c, "system");
                    }
                }
            }
            Nav::Moved => {}
            Nav::None => {
                if action == "back" {
                    if !self.page.is_empty() {
                        self.show(memory, c, self.parent());
                    } else {
                        memory.forget();
                        act(out, "close", "");
                    }
                }
            }
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.list.animating(now)
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        // A page of Settings arrives in the content pane; the sidebar stays.
        let cx = &page_cx(cx, &self.page, depth(&self.page));
        let ccx = cx.content();
        let (u, t) = (cx.u, &ccx.look);
        let entries = self.entries(c);
        let cur = entries.get(self.list.current.min(entries.len().saturating_sub(1)));
        let a_label = if cur.is_some_and(|e| Self::choices(c, e.act).is_some()) {
            "Change"
        } else {
            "Select"
        };
        let mut extra: Vec<El> = Vec::new();
        if self.page == "appearance" {
            let mut r = row![].spacing(14.0 * u);
            for a in ACCENTS.iter() {
                let chosen = a.id == c.settings.accent;
                r = r.push(boxed(
                    44.0 * u,
                    44.0 * u,
                    22.0 * u,
                    t.swatch(a),
                    chosen.then_some((4.0 * u, t.text)),
                    None,
                ));
            }
            extra.push(r.into());
        }
        let keys = [("A", a_label), ("B", "Back")];
        if self.page.is_empty() {
            // The top level: the sidebar holds the cursor and the pane tells what the place is.
            let rows = places(c, "");
            let hint = cur.map_or(String::new(), |e| e.hint.clone());
            let title = cur.map_or("Settings".to_string(), |e| e.label.clone());
            let body = settings_body(&ccx, None, &[], &hint, extra);
            return settings_frame(
                cx,
                "Settings",
                menu_list(cx, &rows, &self.list, SIDEBAR_ROW_W * u),
                &title,
                body,
                status_line(&ccx, ""),
                &keys,
            );
        }
        let rows: Vec<Row> = entries
            .iter()
            .map(|e| Row::new(e.label.clone()).detail(e.detail.clone()))
            .collect();
        let hint = cur.map_or(String::new(), |e| e.hint.clone());
        let body = settings_body(&ccx, Some(&self.list), &rows, &hint, extra);
        settings_frame(
            cx,
            "Settings",
            plain_list(cx, &places(c, self.place()), SIDEBAR_ROW_W * u),
            self.title(),
            body,
            status_line(&ccx, ""),
            &keys,
        )
    }
}

/// The sidebar rows' width in units.
pub const SIDEBAR_ROW_W: f32 = 464.0;

/// The places of Settings as the sidebar lists them; `current` (a place's name) is marked.
pub fn places(c: &Ctx, current: &str) -> Vec<Row> {
    let top = Settings {
        list: ListState::default(),
        page: String::new(),
    };
    top.entries(c)
        .into_iter()
        .map(|e| {
            let detail = if e.detail == "\u{203a}" {
                String::new()
            } else {
                e.detail.clone()
            };
            Row::new(e.label.clone())
                .icon(e.icon)
                .detail(detail)
                .current(e.label == current)
        })
        .collect()
}

/// The body of a Settings-like page: its rows (with the cursor when there is one), whatever
/// `extra` goes under them, and the hint of the focused row as a quiet paragraph at the bottom
/// (or, on the top level where there are no rows, as the text of the page).
pub fn settings_body<'a>(
    cx: &Cx,
    state: Option<&ListState>,
    rows: &[Row],
    hint: &str,
    extra: Vec<El<'a>>,
) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let ((_, _, _, _), (_, _, pw, ph)) = settings_panes(cx);
    let (w, h) = (pw - 64.0 * u, ph - 230.0 * u);
    let mut l: Vec<El> = Vec::new();
    let mut y = 0.0;
    if let Some(st) = state {
        let full = row_geometry(u, rows).1;
        l.push(if full > h {
            super::firstrun::scrolling_list(cx, rows, st, w, h)
        } else {
            at(0.0, 0.0, menu_list(cx, rows, st, w))
        });
        y = full.min(h) + 28.0 * u;
    } else if !hint.is_empty() {
        // The top level: the hint is the page's text, extras go under it.
        let size = 32.0 * u;
        let lines = wrapped_lines(hint, size, w - 48.0 * u);
        l.push(at(
            24.0 * u,
            0.0,
            txt(hint.to_string(), size, t.text_soft)
                .width(Length::Fixed(w - 48.0 * u))
                .line_height(text::LineHeight::Relative(1.35)),
        ));
        y = lines as f32 * size * 1.35 + 36.0 * u;
    }
    for e in extra {
        l.push(at(24.0 * u, y, e));
        y += 70.0 * u;
    }
    if state.is_some() && !hint.is_empty() {
        let para = txt(hint.to_string(), 26.0 * u, t.text_dim)
            .width(Length::Fixed(w - 64.0 * u))
            .line_height(text::LineHeight::Relative(1.35));
        l.push(at(
            32.0 * u,
            0.0,
            container(para)
                .width(w - 32.0 * u)
                .height(h)
                .align_y(iced::alignment::Vertical::Bottom),
        ));
    }
    layers_sized(w, h, l)
}

/// How many lines `s` takes at `size` px in `width` px (an estimate from the letter widths).
fn wrapped_lines(s: &str, size: f32, width: f32) -> usize {
    s.split('\n')
        .map(|line| ((text_width(line, size) / width).ceil() as usize).max(1))
        .sum()
}

// ---- Display ----

/// Settings > Display: resolution, refresh rate and variable refresh rate (VRR), from the modes
/// the connected display really offers. Left and right step a row; Apply stores the choice and
/// restarts the console, which then asks "Keep this display mode?".
pub struct Display {
    pub list: ListState,
    /// The choice being made; a size of 0 is Automatic (the display's own pick).
    pub sel: (u32, u32, u32),
    pub vrr: bool,
    /// The applied setting the choice was last loaded from.
    loaded: Option<Setting>,
}

impl Display {
    pub fn open(c: &Ctx) -> Display {
        let mut d = Display {
            list: ListState::default(),
            sel: (0, 0, 0),
            vrr: false,
            loaded: None,
        };
        d.sync(c);
        d
    }

    /// The choice follows the applied setting whenever that changes.
    pub fn sync(&mut self, c: &Ctx) {
        if self.loaded != Some(c.display.setting) {
            let s = c.display.setting;
            self.sel = s.mode.map_or((0, 0, 0), |m| (m.width, m.height, m.hz));
            self.vrr = s.vrr;
            self.loaded = Some(s);
        }
    }

    /// Every size once, biggest first.
    fn sizes(modes: &[Mode]) -> Vec<(u32, u32)> {
        let mut out: Vec<(u32, u32)> = Vec::new();
        for m in modes {
            if !out.contains(&(m.width, m.height)) {
                out.push((m.width, m.height));
            }
        }
        out.sort_by_key(|(w, h)| std::cmp::Reverse(w * h));
        out
    }

    fn rates_for(modes: &[Mode], w: u32, h: u32) -> Vec<u32> {
        let mut r: Vec<u32> = modes
            .iter()
            .filter(|m| m.width == w && m.height == h)
            .map(|m| m.hz)
            .collect();
        r.sort_unstable();
        r
    }

    /// The new size's refresh rate: the same one if it has it, else the best at or below it, else
    /// 60, else the lowest.
    fn rate_for(modes: &[Mode], w: u32, h: u32, want: u32) -> u32 {
        let rates = Self::rates_for(modes, w, h);
        if rates.is_empty() {
            return 0;
        }
        if rates.contains(&want) {
            return want;
        }
        let limit = if want == 0 { 60 } else { want };
        rates
            .iter()
            .rev()
            .find(|r| **r <= limit)
            .copied()
            .unwrap_or(rates[0])
    }

    fn step_size(&mut self, modes: &[Mode], dir: isize) {
        let mut choices = vec![(0, 0)];
        choices.extend(Self::sizes(modes));
        let i = choices
            .iter()
            .position(|c| *c == (self.sel.0, self.sel.1))
            .unwrap_or(0) as isize;
        let n = choices.len() as isize;
        let next = choices[((i + dir + n) % n) as usize];
        let hz = if next.0 == 0 {
            0
        } else {
            Self::rate_for(modes, next.0, next.1, self.sel.2)
        };
        self.sel = (next.0, next.1, hz);
    }

    fn step_rate(&mut self, modes: &[Mode], dir: isize) {
        let rates = Self::rates_for(modes, self.sel.0, self.sel.1);
        if rates.len() < 2 {
            return;
        }
        let i = rates.iter().position(|r| *r == self.sel.2).unwrap_or(0) as isize;
        let n = rates.len() as isize;
        self.sel.2 = rates[((i + dir + n) % n) as usize];
    }

    fn changed(&self, c: &Ctx) -> bool {
        let s = c.display.setting;
        let (w, h, hz) = s.mode.map_or((0, 0, 0), |m| (m.width, m.height, m.hz));
        self.sel != (w, h, hz) || self.vrr != s.vrr
    }

    fn entries(&self, c: &Ctx) -> Vec<(Row, &'static str, String)> {
        let can = c.display.can_change;
        let have_modes = !c.display.modes.is_empty();
        let (w, h, hz) = self.sel;
        let size_text = if w == 0 {
            "Automatic".to_string()
        } else {
            format!("{w} x {h}")
        };
        vec![
            (
                Row::new("Resolution").icon("display").detail(if have_modes {
                    stepping(&size_text)
                } else {
                    "Automatic".into()
                }),
                "size",
                if have_modes {
                    "Automatic is the screen's own choice.".into()
                } else {
                    "This screen's modes can't be read.".into()
                },
            ),
            (
                Row::new("Refresh rate").icon("perf").enabled(w != 0).detail(if w == 0 {
                    "Automatic".into()
                } else {
                    stepping(&format!("{hz} Hz"))
                }),
                "rate",
                if w == 0 {
                    "Pick a resolution first.".into()
                } else {
                    "The rates the screen offers at this resolution.".into()
                },
            ),
            (
                Row::new("Variable refresh rate")
                    .icon("wave")
                    .detail(stepping(if self.vrr { "On" } else { "Off" })),
                "vrr",
                "The screen follows the game's frame rate (HDMI VRR, FreeSync). Switch it off if the picture flickers."
                    .into(),
            ),
            (
                Row::new("Apply").icon("resume").enabled(self.changed(c) && can).detail("\u{203a}"),
                "apply",
                if can {
                    "The console restarts, then asks to keep the new mode. No answer in 15 seconds: the old mode comes back.".into()
                } else {
                    "Not while a game is running.".into()
                },
            ),
        ]
    }

    #[cfg(feature = "walk")]
    pub fn label(&self, c: &Ctx) -> String {
        self.entries(c)
            .get(self.list.current)
            .map_or(String::new(), |e| e.0.label.clone())
    }

    fn stepper(&mut self, c: &Ctx, what: &str, dir: isize) {
        match what {
            "size" => self.step_size(&c.display.modes, dir),
            "rate" => self.step_rate(&c.display.modes, dir),
            "vrr" => self.vrr = !self.vrr,
            _ => {}
        }
    }

    pub fn nav(&mut self, c: &Ctx, now: Instant, action: &str, out: &mut Acts) {
        self.sync(c);
        let entries = self.entries(c);
        let rows: Vec<Row> = entries.iter().map(|e| e.0.clone()).collect();
        self.list.sync(&rows);
        let what = entries[self.list.current].1;
        if matches!(what, "size" | "rate" | "vrr") && (action == "left" || action == "right") {
            self.stepper(c, what, if action == "left" { -1 } else { 1 });
            return;
        }
        match self.list.nav(&rows, action, now) {
            Nav::Chosen(_) => {
                if what == "apply" {
                    let (w, h, hz) = self.sel;
                    let arg =
                        serde_json::json!({"width": w, "height": h, "hz": hz, "vrr": self.vrr});
                    act(out, "display-apply", &arg.to_string());
                } else {
                    self.stepper(c, what, 1);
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
        let entries = self.entries(c);
        let mut rows: Vec<Row> = entries
            .iter()
            .map(|e| Row {
                icon: None,
                ..e.0.clone()
            })
            .collect();
        // Variable refresh rate is a switch.
        if let Some(r) = rows.get_mut(2) {
            *r = Row::new("Variable refresh rate").toggle(self.vrr);
        }
        let cur = self.list.current.min(rows.len() - 1);
        let hint = entries[cur].2.clone();
        let mode_text = |mode: Option<Mode>| {
            mode.map_or("Automatic".to_string(), |m| {
                format!("{} x {} at {} Hz", m.width, m.height, m.hz)
            })
        };
        let now_text = format!(
            "Now: {}, VRR {}",
            mode_text(c.display.setting.mode),
            if c.display.setting.vrr { "on" } else { "off" }
        );
        let a = if self.list.current == 3 {
            "Apply"
        } else {
            "Change"
        };
        settings_frame(
            cx,
            "Settings",
            plain_list(cx, &places(c, "Display"), SIDEBAR_ROW_W * cx.u),
            "Display",
            settings_body(cx, Some(&self.list), &rows, &hint, Vec::new()),
            status_line(cx, now_text),
            &[("A", a), ("B", "Back")],
        )
    }
}

// ---- Sound ----

/// Settings > Sound: the volume (0 to 100 %, steps of 5, applied at once) and how many channels
/// the HDMI output has (stereo, 5.1 or 7.1: only what the sound card has profiles for), and a test
/// that plays a sound from each speaker in turn.
pub struct Sound {
    pub list: ListState,
    /// The volume shown: follows each press at once, and the console's answer when it comes.
    pub vol: i32,
    seen: Option<u8>,
}

impl Sound {
    const STEP: i32 = 5;

    pub fn open(c: &Ctx) -> Sound {
        Sound {
            list: ListState::default(),
            vol: c.sound.volume.map_or(0, i32::from),
            seen: c.sound.volume,
        }
    }

    /// A moment with no output (a channel switch rebuilding it) keeps the last volume shown.
    pub fn sync(&mut self, c: &Ctx) {
        if c.sound.volume != self.seen {
            if let Some(v) = c.sound.volume {
                self.vol = i32::from(v);
            }
            self.seen = c.sound.volume;
        }
    }

    fn set_volume(&mut self, v: i32, out: &mut Acts) {
        self.vol = v.clamp(0, 100);
        act(out, "volume", &self.vol.to_string());
    }

    fn step_channels(c: &Ctx, dir: isize, out: &mut Acts) {
        let list = &c.sound.channels;
        if list.len() < 2 {
            return;
        }
        let i = list
            .iter()
            .position(|ch| Some(&ch.id) == c.sound.channel.as_ref())
            .unwrap_or(0) as isize;
        let n = list.len() as isize;
        act(out, "channels", &list[((i + dir + n) % n) as usize].id);
    }

    fn entries(&self, c: &Ctx) -> Vec<(Row, &'static str, String)> {
        let has = c.sound.volume.is_some();
        let channels = &c.sound.channels;
        let now = channels
            .iter()
            .find(|ch| Some(&ch.id) == c.sound.channel.as_ref());
        vec![
            (
                Row::new("Volume")
                    .icon("sound")
                    .enabled(has)
                    .detail(if has {
                        stepping(&format!("{} %", self.vol))
                    } else {
                        "No output".into()
                    }),
                "volume",
                if has {
                    "The TV or receiver has its own volume too.".into()
                } else {
                    "No sound output found.".into()
                },
            ),
            (
                Row::new("Channels")
                    .icon("speakers")
                    .enabled(channels.len() > 1)
                    .detail(match now {
                        Some(ch) if channels.len() > 1 => stepping(&ch.label),
                        Some(ch) => ch.label.clone(),
                        None => "Not available".into(),
                    }),
                "channels",
                if channels.len() > 1 {
                    "Stereo for a TV or soundbar; 5.1 or 7.1 for a receiver.".into()
                } else {
                    "This output has one setup only.".into()
                },
            ),
            (
                Row::new("Test speakers")
                    .icon("speakers")
                    .enabled(has)
                    .detail(match &c.sound.testing {
                        Some(s) if s.is_empty() => "Starting".into(),
                        Some(s) => s.clone(),
                        None => String::new(),
                    }),
                "test",
                match now {
                    Some(ch) if ch.id == "stereo" && channels.len() > 1 => {
                        "Plays a sound from the left, then the right. To test more speakers, choose \
                         5.1 or 7.1 above."
                            .into()
                    }
                    _ => "Plays a sound from each speaker in turn. Its name shows here while it \
                          plays."
                        .into(),
                },
            ),
        ]
    }

    #[cfg(feature = "walk")]
    pub fn label(&self, c: &Ctx) -> String {
        self.entries(c)
            .get(self.list.current)
            .map_or(String::new(), |e| e.0.label.clone())
    }

    pub fn nav(&mut self, c: &Ctx, now: Instant, action: &str, out: &mut Acts) {
        self.sync(c);
        let entries = self.entries(c);
        let rows: Vec<Row> = entries.iter().map(|e| e.0.clone()).collect();
        self.list.sync(&rows);
        let what = entries[self.list.current].1;
        if action == "left" || action == "right" {
            let dir = if action == "left" { -1 } else { 1 };
            match what {
                "volume" if rows[0].enabled => {
                    self.set_volume(self.vol + dir as i32 * Self::STEP, out)
                }
                "channels" => Self::step_channels(c, dir, out),
                _ => {}
            }
            return;
        }
        match self.list.nav(&rows, action, now) {
            Nav::Chosen(_) => {
                // A on a row steps it on (the volume wraps to 0 after 100).
                if what == "volume" {
                    let next = if self.vol >= 100 {
                        0
                    } else {
                        self.vol + Self::STEP
                    };
                    self.set_volume(next, out);
                } else if what == "test" {
                    let on = c.sound.testing.is_none();
                    act(out, "speaker-test", if on { "start" } else { "stop" });
                } else {
                    Self::step_channels(c, 1, out);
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
        let (u, t) = (cx.u, &cx.look);
        let entries = self.entries(c);
        let mut rows: Vec<Row> = entries
            .iter()
            .map(|e| Row {
                icon: None,
                ..e.0.clone()
            })
            .collect();
        let cur = self.list.current.min(rows.len() - 1);
        let hint = entries[cur].2.clone();
        let has = c.sound.volume.is_some();
        // The volume's value sits at the right with a meter under the row's label.
        let mut extra: Vec<El> = Vec::new();
        if has {
            rows[0].meter = Some(self.vol as f32 / 100.0);
        }
        let status: El = if has && c.sound.muted {
            txt("The output is muted.", 26.0 * u, t.warm).into()
        } else {
            status_line(cx, "")
        };
        let _ = &mut extra;
        settings_frame(
            cx,
            "Settings",
            plain_list(cx, &places(c, "Sound"), SIDEBAR_ROW_W * u),
            "Sound",
            settings_body(cx, Some(&self.list), &rows, &hint, extra),
            status,
            &[
                (
                    "A",
                    match (entries[cur].1, c.sound.testing.is_some()) {
                        ("test", true) => "Stop",
                        ("test", false) => "Test",
                        _ => "Change",
                    },
                ),
                ("B", "Back"),
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modes() -> Vec<Mode> {
        let m = |width, height, hz| Mode { width, height, hz };
        vec![
            m(1280, 720, 60),
            m(1920, 1080, 60),
            m(1920, 1080, 120),
            m(3840, 2160, 60),
        ]
    }

    #[test]
    fn sizes_biggest_first_once_each() {
        assert_eq!(
            Display::sizes(&modes()),
            vec![(3840, 2160), (1920, 1080), (1280, 720)]
        );
    }

    #[test]
    fn rate_follows_the_size() {
        let m = modes();
        // 4K has only 60: asking for 120 falls to the best at or below it.
        assert_eq!(Display::rate_for(&m, 3840, 2160, 120), 60);
        assert_eq!(Display::rate_for(&m, 1920, 1080, 120), 120);
        // No rate chosen yet: 60 if offered.
        assert_eq!(Display::rate_for(&m, 1920, 1080, 0), 60);
    }

    #[test]
    fn size_steps_through_automatic() {
        let m = modes();
        let mut d = Display {
            list: ListState::default(),
            sel: (0, 0, 0),
            vrr: false,
            loaded: None,
        };
        d.step_size(&m, 1);
        assert_eq!(d.sel, (3840, 2160, 60));
        d.step_size(&m, -1);
        assert_eq!(d.sel, (0, 0, 0));
        d.step_size(&m, -1);
        assert_eq!(d.sel.0, 1280);
    }
}
