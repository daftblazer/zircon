//! The screens of a console that was never set up: the first-boot flow (Language, Time
//! zone, Display, Controller, Network) and the installer stick's (choose a drive, confirm by holding A, watch the
//! copy, restart). Keys and gamepad only. They are drawn in the dark look with the red accent
//! whatever the player's choice is: they come before any choice exists.

use std::time::Instant;

use iced::widget::{column, container, scrollable};
use iced::{Color, Length};

use super::{Acts, act};
use crate::motion;
use crate::state::Ctx;
use crate::theme::{self, with_alpha};
use crate::widgets::*;
use zircon_console::timezone;

/// The rows of `rows` in a window of `height`, scrolled so the focused one shows.
pub(super) fn scrolling_list<'a>(
    cx: &Cx,
    rows: &[Row],
    state: &ListState,
    width: f32,
    height: f32,
) -> El<'a> {
    let (geo, full) = row_geometry(cx.u, rows);
    let focus = geo.get(state.current).map_or(0.0, |g| g.0 + g.1);
    let offset = motion::track(
        cx.win,
        motion::key(&("scroll", rows.first().map(|r| r.label.as_str()))),
        (focus - height).max(0.0),
        cx.now,
        motion::FOCUS_MS,
        Ease::OutCubic,
    );
    container(at(0.0, -offset, menu_list(cx, rows, state, width)))
        .width(width)
        .height(height.min(full))
        .clip(true)
        .into()
}

fn page_text<'a>(s: impl Into<String>, size: f32, color: Color, w: f32) -> El<'a> {
    txt(s.into(), size, color)
        .width(Length::Fixed(w))
        .line_height(iced::widget::text::LineHeight::Relative(1.35))
        .into()
}

#[allow(clippy::too_many_arguments)]
/// A wizard page: the sidebar lists the steps (the current one marked), the pane has the step's
/// `title` and `body`.
fn wizard<'a>(
    cx: &Cx,
    side_title: &str,
    steps: &[&str],
    current: usize,
    title: &str,
    body: El<'a>,
    keys: &[(&str, &str)],
    status: El<'a>,
) -> El<'a> {
    let rows: Vec<Row> = steps
        .iter()
        .enumerate()
        .map(|(i, s)| Row::new(*s).current(i == current))
        .collect();
    settings_frame(
        cx,
        side_title,
        plain_list(cx, &rows, 464.0 * cx.u),
        title,
        body,
        status,
        keys,
    )
}

// ---- first boot ----

const TITLES: [&str; 5] = ["Language", "Time Zone", "Display", "Controller", "Network"];
const LANGUAGE: usize = 0;
const TIME_ZONE: usize = 1;
const DISPLAY: usize = 2;
const CONTROLLER: usize = 3;
const NETWORK: usize = 4;

pub struct FirstBoot {
    pub step: usize,
    pub list: ListState,
    /// The controller page: a button was pressed on a pad.
    pub pad_confirmed: bool,
}

impl FirstBoot {
    pub fn open(c: &Ctx) -> FirstBoot {
        let mut s = FirstBoot {
            step: 0,
            list: ListState::default(),
            pad_confirmed: false,
        };
        s.list.jump(Self::language_index(c));
        s
    }

    fn language_index(c: &Ctx) -> usize {
        c.settings
            .languages
            .iter()
            .position(|l| l.id == c.settings.language)
            .unwrap_or(0)
    }

    /// The zone in use; a console that has none yet starts at the top of the list.
    fn zone_index(c: &Ctx) -> usize {
        timezone::all()
            .position(|z| z.id == c.settings.timezone && z.id != timezone::UTC)
            .unwrap_or(0)
    }

    /// The rows of the page.
    fn rows(&self, c: &Ctx) -> Vec<Row> {
        match self.step {
            LANGUAGE => c
                .settings
                .languages
                .iter()
                .map(|l| Row::new(l.name.clone()))
                .collect(),
            TIME_ZONE => timezone::all().map(|z| Row::new(z.name)).collect(),
            DISPLAY => match c.first_boot.outputs.first() {
                None => vec![Row::new("Continue")],
                Some(o) => {
                    let current = o.modes.iter().find(|m| m.current);
                    let mut rows = vec![Row::new(format!(
                        "Continue with {}",
                        current.map_or("the current mode", |m| m.label.as_str())
                    ))];
                    rows.extend(
                        o.modes
                            .iter()
                            .filter(|m| !m.current)
                            .map(|m| Row::new(m.label.clone())),
                    );
                    rows
                }
            },
            CONTROLLER => vec![Row::new("Continue")],
            _ => vec![Row::new("Continue offline")],
        }
    }

    #[cfg(feature = "walk")]
    pub fn label(&self, c: &Ctx) -> String {
        format!(
            "{}/{}",
            self.step,
            self.rows(c)
                .get(self.list.current)
                .map_or(String::new(), |r| r.label.clone())
        )
    }

    fn go(&mut self, to: usize, c: &Ctx) {
        self.step = to.min(TITLES.len() - 1);
        self.pad_confirmed = false;
        let i = match self.step {
            LANGUAGE => Self::language_index(c),
            TIME_ZONE => Self::zone_index(c),
            _ => 0,
        };
        self.list.jump(i);
    }

    /// The console said something new: the language list arrives with the first settings, and the
    /// cursor goes to the one in use.
    pub fn sync(&mut self, c: &Ctx) {
        if self.step == LANGUAGE && self.list.current == 0 {
            self.list.jump(Self::language_index(c));
        }
        let rows = self.rows(c);
        self.list.sync(&rows);
    }

    fn chosen(&mut self, i: usize, c: &Ctx, out: &mut Acts) {
        match self.step {
            LANGUAGE => {
                if let Some(l) = c.settings.languages.get(i) {
                    act(out, "language", &l.id);
                }
                self.go(TIME_ZONE, c);
            }
            TIME_ZONE => {
                if let Some(z) = timezone::all().nth(i) {
                    act(out, "time-zone", z.id);
                }
                self.go(DISPLAY, c);
            }
            DISPLAY => match c.first_boot.outputs.first() {
                Some(o) if i > 0 => {
                    let modes: Vec<_> = o.modes.iter().filter(|m| !m.current).collect();
                    if let Some(m) = modes.get(i - 1) {
                        let arg = serde_json::json!({"output": o.name, "mode": m.arg});
                        act(out, "display-mode", &arg.to_string());
                    }
                    self.list.jump(0);
                }
                _ => self.go(CONTROLLER, c),
            },
            CONTROLLER => self.go(NETWORK, c),
            _ => act(out, "first-boot-done", ""),
        }
    }

    pub fn nav(&mut self, c: &Ctx, now: Instant, action: &str, out: &mut Acts) {
        // A pad button on the controller page confirms the pad; the next press moves on.
        if self.step == CONTROLLER && c.from_pad && !self.pad_confirmed {
            self.pad_confirmed = true;
            return;
        }
        if action == "back" {
            if self.step > 0 {
                self.go(self.step - 1, c);
            }
            return;
        }
        let rows = self.rows(c);
        if let Nav::Chosen(i) = self.list.nav(&rows, action, now) {
            self.chosen(i, c, out);
        }
    }

    pub fn animating(&self, now: Instant) -> bool {
        self.list.animating(now)
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let rows = self.rows(c);
        let (_, (_, _, pw0, _)) = settings_panes(cx);
        let side_w = pw0 - 64.0 * u - 600.0 * u - 40.0 * u;
        let info = match self.step {
            LANGUAGE => "Choose your language. Video discs and games that follow the console use it."
                .to_string(),
            TIME_ZONE => "Choose the place nearest to you with the same time. The clock on the home screen follows it."
                .to_string(),
            DISPLAY => match c.first_boot.outputs.first() {
                Some(o) => format!(
                    "This display is {}{}. Pick another mode to try it, or continue.",
                    o.name,
                    o.modes
                        .iter()
                        .find(|m| m.current)
                        .map_or(String::new(), |m| format!(", at {}", m.label))
                ),
                None => format!(
                    "The display is set by the system: {} x {}. Nothing to choose here.",
                    cx.w.round(),
                    cx.h.round()
                ),
            },
            CONTROLLER if self.pad_confirmed => "Controller found. Press any button to continue.".into(),
            CONTROLLER => "Press any button on your controller to check that it works. No controller? Continue with the keyboard.".into(),
            _ => "Games and updates come from discs and drives; the console works fully offline, and nothing connects to a network by itself.".into(),
        };
        let mut side = column![page_text(info, 30.0 * u, t.text_soft, side_w)].spacing(22.0 * u);
        if self.step == NETWORK {
            for l in &c.first_boot.links {
                let state = if !l.address.is_empty() {
                    format!("connected, {}", l.address)
                } else if l.up {
                    "connecting\u{2026}".into()
                } else if l.kind == "wifi" {
                    "not set up".into()
                } else {
                    "no cable".into()
                };
                let kind = if l.kind == "wifi" {
                    "Wi-Fi"
                } else {
                    "Ethernet"
                };
                side = side.push(page_text(
                    format!("{kind} {}: {state}", l.name),
                    26.0 * u,
                    t.text_dim,
                    side_w,
                ));
            }
            side = side.push(page_text(
                format!(
                    "{}Setting up a network comes in a later version; it is only ever needed for updates.",
                    if c.first_boot.links.is_empty() {
                        "No network adapter found. "
                    } else {
                        ""
                    }
                ),
                24.0 * u,
                t.text_dim,
                side_w,
            ));
        }
        let mut keys: Vec<(&str, &str)> = vec![("\u{2191}\u{2193}", "Choose"), ("A", "Select")];
        if self.step > 0 {
            keys.push(("B", "Back"));
        }
        let (_, (_, _, pw, ph)) = settings_panes(cx);
        let (bw, bh) = (pw - 64.0 * u, ph - 230.0 * u);
        let list_w = 600.0 * u;
        let body = layers_sized(
            bw,
            bh,
            vec![
                at(0.0, 0.0, scrolling_list(cx, &rows, &self.list, list_w, bh)),
                at(list_w + 40.0 * u, 0.0, side),
            ],
        );
        wizard(
            cx,
            "Welcome",
            &TITLES,
            self.step,
            TITLES[self.step],
            body,
            &keys,
            status_line(cx, format!("Step {} of {}", self.step + 1, TITLES.len())),
        )
    }
}

// ---- the installer ----

/// How long A is held to start (a slip of the thumb must not erase a drive).
const HOLD_MS: f32 = 2000.0;

pub struct Installer {
    current: usize,
    /// The drive being confirmed (an index into the list), or none: the list is shown.
    confirming: Option<usize>,
    /// A is down on the confirmation since this time.
    hold_since: Option<Instant>,
    /// The press that opened the confirmation must be let go before a new one can start a hold.
    armed: bool,
    hold: f32,
    /// The hold ran out: the console is starting the install.
    started: bool,
    phase: String,
}

impl Default for Installer {
    fn default() -> Self {
        Installer {
            current: 0,
            confirming: None,
            hold_since: None,
            armed: false,
            hold: 0.0,
            started: false,
            phase: String::new(),
        }
    }
}

fn gb_text(bytes: u64) -> String {
    let gb = bytes as f64 / 1e9;
    if gb >= 1000.0 {
        format!("{:.1} TB", gb / 1000.0)
    } else {
        format!("{} GB", gb.round() as u64)
    }
}

impl Installer {
    fn view_of(c: &Ctx) -> zircon_console::installer::View {
        c.installer
            .clone()
            .unwrap_or_else(|| zircon_console::installer::View {
                phase: "choose".into(),
                drives: Vec::new(),
                stage: String::new(),
                percent: None,
                error: String::new(),
            })
    }

    fn stage_text(st: &zircon_console::installer::View) -> String {
        match st.stage.as_str() {
            "copying" => format!(
                "Copying the system{}",
                st.percent.map_or(String::new(), |p| format!("  {p}%"))
            ),
            "finishing" => "Finishing".into(),
            _ => "Preparing the drive".into(),
        }
    }

    fn rows(&self, c: &Ctx) -> Vec<String> {
        let st = Self::view_of(c);
        match st.phase.as_str() {
            "choose" => {
                if self.confirming.is_some_and(|i| i < st.drives.len()) || self.started {
                    vec![
                        if self.started {
                            "Starting"
                        } else {
                            "Hold A to erase and install"
                        }
                        .into(),
                    ]
                } else if st.drives.is_empty() {
                    vec!["Look again".into()]
                } else {
                    st.drives
                        .iter()
                        .map(|d| format!("{}  \u{b7}  {}", d.model, gb_text(d.size)))
                        .collect()
                }
            }
            "installing" => vec![Self::stage_text(&st)],
            "done" => vec!["Restart".into()],
            _ => vec!["Restart".into(), "Back".into()],
        }
    }

    #[cfg(feature = "walk")]
    pub fn label(&self, c: &Ctx) -> String {
        self.rows(c).get(self.current).cloned().unwrap_or_default()
    }

    #[cfg(feature = "walk")]
    pub fn current(&self) -> usize {
        self.current
    }

    #[cfg(feature = "walk")]
    pub fn digest(&self) -> String {
        format!("{:?}/{}/{}", self.confirming, self.started, self.armed)
    }

    fn stop_hold(&mut self) {
        self.hold_since = None;
        self.hold = 0.0;
    }

    /// The console said something new: a new phase starts from its first row; a drive list that
    /// changed may have lost the one asked about.
    pub fn sync(&mut self, c: &Ctx) {
        let st = Self::view_of(c);
        if st.phase != self.phase {
            self.phase = st.phase.clone();
            self.current = 0;
            self.confirming = None;
            self.started = false;
            self.stop_hold();
        }
        if self.confirming.is_some_and(|i| i >= st.drives.len()) {
            self.confirming = None;
            self.stop_hold();
        }
        if self.current >= self.rows(c).len() {
            self.current = 0;
        }
    }

    pub fn nav(&mut self, c: &Ctx, action: &str, now: Instant, out: &mut Acts) {
        let st = Self::view_of(c);
        if st.phase == "installing" {
            return;
        }
        if action == "accept-up" {
            self.stop_hold();
            if self.confirming.is_some() {
                self.armed = true;
            }
            return;
        }
        let n = st.drives.len();
        match st.phase.as_str() {
            "choose" => {
                if self.started {
                    return;
                }
                if let Some(d) = self.confirming {
                    if action == "back" {
                        self.current = d;
                        self.confirming = None;
                        self.stop_hold();
                    } else if action == "accept" && self.armed && self.hold_since.is_none() {
                        self.hold_since = Some(now);
                    }
                    return;
                }
                if n == 0 {
                    if action == "accept" {
                        act(out, "installer-rescan", "");
                    }
                    return;
                }
                match action {
                    "up" => self.current = (self.current + n - 1) % n,
                    "down" => self.current = (self.current + 1) % n,
                    "accept" => {
                        self.confirming = Some(self.current);
                        self.current = 0;
                        self.armed = false;
                        self.stop_hold();
                    }
                    _ => {}
                }
            }
            "done" => {
                if action == "accept" {
                    act(out, "installer-restart", "");
                }
            }
            _ => match action {
                "up" | "down" => self.current = (self.current + 1) % 2,
                "accept" => act(
                    out,
                    if self.current == 0 {
                        "installer-restart"
                    } else {
                        "installer-rescan"
                    },
                    "",
                ),
                "back" => act(out, "installer-rescan", ""),
                _ => {}
            },
        }
    }

    /// The hold advances with the clock; when it runs out the install starts.
    pub fn tick(&mut self, c: &Ctx, now: Instant, out: &mut Acts) {
        let Some(at) = self.hold_since else { return };
        self.hold = (now.saturating_duration_since(at).as_secs_f32() * 1000.0 / HOLD_MS).min(1.0);
        if self.hold >= 1.0 {
            let st = Self::view_of(c);
            self.hold_since = None;
            self.started = true;
            if let Some(d) = self.confirming.and_then(|i| st.drives.get(i)) {
                act(out, "install-to", &d.path);
            }
        }
    }

    pub fn animating(&self) -> bool {
        self.hold_since.is_some()
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let st = Self::view_of(c);
        let phase = st.phase.as_str();
        let warn = t.warm;
        let confirm = self.confirming.is_some() || self.started;
        let step = match phase {
            "done" => "Done",
            "failed" => "Something went wrong",
            "installing" => "Installing, please wait",
            _ if confirm => "Are you sure?",
            _ => "Choose the drive",
        };
        let rows_text = self.rows(c);
        let hold_row = phase == "choose" && confirm;
        let busy = phase == "installing";
        let (_, (_, _, pw, ph)) = settings_panes(cx);
        let (bw, bh) = (pw - 64.0 * u, ph - 230.0 * u);
        let rw = 600.0 * u;
        let rows: Vec<Row> = rows_text.iter().map(|l| Row::new(l.clone())).collect();
        // While installing nothing has the cursor; the hold or the copy fills the row.
        let st_list = ListState::keyed(
            cx,
            "installer",
            self.current.min(rows.len().saturating_sub(1)),
            true,
        );
        let list: El = if busy {
            plain_list(cx, &rows, rw)
        } else if hold_row && self.hold > 0.0 {
            // The held row gives up its solid plate, so that the white filling it shows.
            plain_list(cx, &rows, rw)
        } else {
            menu_list(cx, &rows, &st_list, rw)
        };
        let mut items: Vec<El> = vec![at(0.0, 0.0, list)];
        if hold_row && self.hold > 0.0 {
            // The white plate with its dark words comes back from the left as A is held (a
            // scrollable, as that alone lays its content out wider than what it shows).
            let plate = container(menu_list(cx, &rows, &st_list, rw)).width(rw);
            let h = row_geometry(u, &rows).1;
            let side = scrollable::Direction::Horizontal(scrollable::Scrollbar::hidden());
            items.push(at(
                0.0,
                0.0,
                container(
                    scrollable(plate)
                        .direction(side)
                        .width(rw * self.hold)
                        .height(h),
                ),
            ));
        }
        let frac = if busy {
            Some(st.percent.map_or(0.0, |p| f32::from(p) / 100.0))
        } else {
            None
        };
        if let Some(f) = frac
            && f > 0.0
        {
            // The row's own fill: how far the hold or the copy is.
            let (geo, _) = row_geometry(u, &rows);
            for (i, (top, h)) in geo.iter().enumerate() {
                if i == self.current || busy {
                    items.push(at(
                        0.0,
                        *top,
                        rect(
                            rw * f,
                            *h,
                            theme::RADIUS_ROW * u,
                            with_alpha(t.accent, 0.45 * t.accent.a),
                        ),
                    ));
                }
            }
        }
        let side_w = bw - rw - 40.0 * u;
        let drive = self
            .confirming
            .and_then(|i| st.drives.get(i))
            .or_else(|| st.drives.get(self.current));
        let (body_text, body_color) = match phase {
            "installing" => (
                "Do not turn the console off or remove the USB stick. This takes a few minutes."
                    .to_string(),
                t.text_soft,
            ),
            "done" => (
                "Zircon is installed. Remove the USB stick, then press A to restart.".to_string(),
                t.text_soft,
            ),
            "failed" => (st.error.clone(), warn),
            _ if confirm => (
                match self.confirming.and_then(|i| st.drives.get(i)) {
                    Some(d) => format!(
                        "Everything on {} ({}) will be erased. Hold A for two seconds to erase it and install Zircon. B goes back.",
                        d.model, d.contents
                    ),
                    None => "Starting the installation.".into(),
                },
                t.text_soft,
            ),
            _ if st.drives.is_empty() => (
                "No internal drive of at least 24 GB was found. The USB stick itself and other removable drives are never offered. Look again after connecting one."
                    .to_string(),
                t.text_soft,
            ),
            _ => (
                "Zircon replaces whatever is on the drive you pick. Nothing is erased until you confirm."
                    .to_string(),
                t.text_soft,
            ),
        };
        let mut side =
            column![page_text(body_text, 30.0 * u, body_color, side_w)].spacing(22.0 * u);
        if phase == "choose"
            && !confirm
            && let Some(d) = drive
        {
            side = side.push(page_text(
                format!("{}\nNow on it: {}", d.path, d.contents),
                26.0 * u,
                t.text_dim,
                side_w,
            ));
        }
        items.push(at(rw + 40.0 * u, 0.0, side));
        let keys: Vec<(&str, &str)> = match phase {
            "installing" => vec![],
            _ if confirm => vec![("A", "Hold to install"), ("B", "Back")],
            "choose" if !st.drives.is_empty() => {
                vec![("\u{2191}\u{2193}", "Choose"), ("A", "Select")]
            }
            "failed" => vec![
                ("\u{2191}\u{2193}", "Choose"),
                ("A", "Select"),
                ("B", "Back"),
            ],
            _ => vec![("A", "Select")],
        };
        let phase_i = match phase {
            "installing" => 2,
            "done" => 3,
            _ if confirm => 1,
            _ => 0,
        };
        wizard(
            cx,
            "Install Zircon",
            &["Choose the drive", "Confirm", "Install", "Done"],
            phase_i,
            step,
            layers_sized(bw, bh, items),
            &keys,
            status_line(cx, ""),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zircon_console::installer::{Drive, View};

    fn ctx_with(view: View) -> Ctx {
        let mut c = Ctx::new(false);
        c.installer = Some(view);
        c
    }

    fn drives() -> Vec<Drive> {
        vec![Drive {
            path: "/dev/nvme0n1".into(),
            model: "Walk Drive".into(),
            size: 512_110_190_592,
            contents: "empty".into(),
        }]
    }

    fn choose() -> View {
        View {
            phase: "choose".into(),
            drives: drives(),
            stage: String::new(),
            percent: None,
            error: String::new(),
        }
    }

    #[test]
    fn a_drive_is_erased_only_after_a_two_second_hold_that_starts_after_a_release() {
        let c = ctx_with(choose());
        let mut s = Installer::default();
        s.sync(&c);
        let t0 = Instant::now();
        let mut out = Acts::new();
        s.nav(&c, "accept", t0, &mut out);
        assert_eq!(s.confirming, Some(0));
        // The press that opened the confirmation starts no hold until it is let go.
        s.nav(&c, "accept", t0, &mut out);
        assert!(s.hold_since.is_none());
        s.nav(&c, "accept-up", t0, &mut out);
        s.nav(&c, "accept", t0, &mut out);
        assert!(s.hold_since.is_some());
        s.tick(&c, t0 + std::time::Duration::from_millis(1000), &mut out);
        assert!(out.is_empty());
        s.tick(&c, t0 + std::time::Duration::from_millis(2100), &mut out);
        assert_eq!(out, vec![("install-to".into(), "/dev/nvme0n1".into())]);
        assert!(s.started);
    }

    #[test]
    fn letting_go_early_cancels_the_hold_and_back_returns_to_the_list() {
        let c = ctx_with(choose());
        let mut s = Installer::default();
        s.sync(&c);
        let t0 = Instant::now();
        let mut out = Acts::new();
        s.nav(&c, "accept", t0, &mut out);
        s.nav(&c, "accept-up", t0, &mut out);
        s.nav(&c, "accept", t0, &mut out);
        s.nav(&c, "accept-up", t0, &mut out);
        assert!(s.hold_since.is_none());
        s.nav(&c, "back", t0, &mut out);
        assert_eq!(s.confirming, None);
        assert!(out.is_empty());
    }

    #[test]
    fn first_boot_walks_its_steps_and_ends_with_the_done_mark() {
        let mut c = Ctx::new(false);
        c.settings.languages = vec![zircon_console::LanguageChoice {
            id: "english".into(),
            name: "English".into(),
        }];
        let mut s = FirstBoot::open(&c);
        let now = Instant::now();
        let mut out = Acts::new();
        s.nav(&c, now, "accept", &mut out);
        assert_eq!(out, vec![("language".into(), "english".into())]);
        out.clear();
        s.nav(&c, now, "accept", &mut out);
        assert_eq!(out, vec![("time-zone".into(), "America/New_York".into())]);
        for _ in 0..2 {
            s.nav(&c, now, "accept", &mut out);
        }
        assert_eq!(s.step, NETWORK);
        out.clear();
        s.nav(&c, now, "accept", &mut out);
        assert_eq!(out, vec![("first-boot-done".into(), String::new())]);
        s.nav(&c, now, "back", &mut out);
        assert_eq!(s.step, CONTROLLER);
    }

    #[test]
    fn the_controller_page_wants_a_pad_press_first() {
        let mut c = Ctx::new(false);
        c.from_pad = true;
        let mut s = FirstBoot::open(&c);
        s.step = CONTROLLER;
        let now = Instant::now();
        let mut out = Acts::new();
        s.nav(&c, now, "accept", &mut out);
        assert!(s.pad_confirmed && s.step == CONTROLLER);
        s.nav(&c, now, "accept", &mut out);
        assert_eq!(s.step, NETWORK);
    }
}
