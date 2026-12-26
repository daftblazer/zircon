//! The home screen (the Calm look: the facet lattice, one glowing thing in the middle with a short
//! label), the loading screen the disc drops into, and the boot animation.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use iced::widget::image::Handle;
use iced::widget::{container, image, row};
use iced::{Alignment, Background, Border, ContentFit, Length, Padding};

use super::{Acts, Memory, act, card_info};
use crate::images::Images;
use crate::motion::{self, Ease};
use crate::state::Ctx;
use crate::theme::{self, with_alpha};
use crate::visuals::{self, Start};
use crate::widgets::*;

fn ms_since(now: Instant, at: Instant) -> f32 {
    now.saturating_duration_since(at).as_secs_f32() * 1000.0
}

/// The home screen: waits for a game or disc (the gem and "Insert Disc"), or, when one is still in
/// the drive (it quit, or Settings says to wait at start-up), shows its label and title: A plays
/// it, and the disc spins up and drops into its slot (the loading screen carries on from there).
/// A game on several discs that still needs one has its title here too, with the disc to insert.
/// Start opens the Start menu (Settings, Save manager, Controllers, Eject disc, Restart / Power
/// off, or Exit outside the appliance).
/// Frames left that draw the closed Start menu invisibly (see `Insert::view`).
static WARM_FRAMES: AtomicU32 = AtomicU32::new(3);

/// The Start menu's rows above its bottom buttons.
fn row_count() -> usize {
    if crate::handheld::dir().is_some() {
        2
    } else {
        4
    }
}

/// How far the disc's pane rises while it arrives, in units.
const ARRIVE_RISE: f32 = 36.0;

/// What the disc pane shows, kept so that it can sink away after the disc is pulled.
struct Seen {
    disc: crate::state::Disc,
    art: Option<std::path::PathBuf>,
}

pub struct Insert {
    /// The last disc that was in the drive.
    seen: RefCell<Option<Seen>>,
    pub menu_open: bool,
    /// The Start menu's focus: the rows ([`row_count`] of them), then the bottom buttons.
    pub current: usize,
    /// The focus the menu had when it closed (it is drawn so while it leaves).
    exit_focus: usize,
    /// A was pressed on the disc: it is starting.
    pub starting: bool,
    menu_fade: Tween,
    prompt_fade: Tween,
}

struct Entry {
    label: &'static str,
    icon: &'static str,
    act: &'static str,
    detail: String,
}

impl Insert {
    pub fn open(memory: &mut Memory, now: Instant) -> Insert {
        memory.forget();
        memory.start_at = None;
        let mut i = Insert {
            seen: RefCell::new(None),
            menu_open: false,
            current: 0,
            exit_focus: 0,
            starting: false,
            menu_fade: Tween::new(0.0, theme::ANIM_FAST_MS),
            prompt_fade: Tween::new(1.0, theme::ANIM_FAST_MS),
        };
        i.menu_fade.set(0.0, now);
        i
    }

    fn disc(c: &Ctx) -> Option<&crate::state::Disc> {
        if c.problem.is_empty() {
            c.disc.as_ref()
        } else {
            None
        }
    }

    /// The disc the home screen asks for: `[n, total]` of a partly installed game.
    fn wanted(c: &Ctx) -> Option<[u32; 2]> {
        Self::disc(c).and_then(|d| d.wanted)
    }

    fn rows(c: &Ctx) -> Vec<Entry> {
        let pads = c.pad_count();
        let mut rows = vec![
            Entry {
                label: "Settings",
                icon: "gear",
                act: "open-settings",
                detail: String::new(),
            },
            Entry {
                label: "Save manager",
                icon: "saves",
                act: "open-saves",
                detail: String::new(),
            },
            Entry {
                label: "Controllers",
                icon: "controls",
                act: "open-controls",
                detail: if pads == 0 {
                    String::new()
                } else {
                    format!("{pads} connected")
                },
            },
            // Always there: a drive can hold a disc it doesn't recognise, and have no button.
            Entry {
                label: "Eject disc",
                icon: "quit",
                act: "eject-disc",
                detail: String::new(),
            },
        ];
        // One gamepad, built in, and no disc.
        if crate::handheld::dir().is_some() {
            rows.retain(|e| !matches!(e.act, "open-controls" | "eject-disc"));
        }
        rows
    }

    fn bottoms(c: &Ctx) -> Vec<Entry> {
        let e = |label, icon, act| Entry {
            label,
            icon,
            act,
            detail: String::new(),
        };
        if crate::handheld::dir().is_some() {
            vec![
                e("Sleep", "display", "sleep"),
                e("Power off", "power", "poweroff"),
            ]
        } else if c.appliance {
            vec![
                e("Restart", "restart", "restart"),
                e("Power off", "power", "poweroff"),
            ]
        } else {
            vec![e("Exit", "power", "poweroff")]
        }
    }

    #[cfg(feature = "walk")]
    /// What the walker reads to tell the home screen's states apart.
    pub fn digest(&self, c: &Ctx) -> String {
        let mut names: Vec<String> = Vec::new();
        if self.menu_open {
            names.extend(Self::rows(c).iter().map(|e| e.label.to_string()));
            names.extend(Self::bottoms(c).iter().map(|e| e.label.to_string()));
        } else {
            names.push("Home".into());
        }
        let asks = Self::wanted(c).map_or(String::new(), |[n, _]| format!("(asks for disc {n})"));
        let cur = if self.menu_open {
            names.get(self.current).cloned().unwrap_or_default()
        } else {
            "Home".to_string()
        };
        format!(
            "{}{}{asks}",
            cur,
            if self.starting { "(starting)" } else { "" }
        )
    }

    /// Whether anything on the home screen is moving (the disc spinning, a fade).
    pub fn animating(&self, now: Instant) -> bool {
        self.starting || self.menu_fade.running(now) || self.prompt_fade.running(now)
    }

    pub fn stop_start(&mut self, memory: &mut Memory, now: Instant) {
        self.starting = false;
        memory.start_at = None;
        self.prompt_fade.set(1.0, now);
    }

    /// The disc went from the drive.
    pub fn sync(&mut self, c: &Ctx, memory: &mut Memory, now: Instant) {
        if self.starting && Self::disc(c).is_none() {
            self.stop_start(memory, now);
        }
        // The loading screen is long due.
        if self.starting
            && let Some(at) = memory.start_at
            && ms_since(now, at) > Start::TOTAL_MS + 1500.0
        {
            self.stop_start(memory, now);
        }
    }

    /// The menu leaves; it keeps the focus it had while it fades.
    fn close_menu(&mut self, now: Instant) {
        self.exit_focus = self.current;
        self.menu_open = false;
        self.current = 0;
        self.menu_fade
            .set_with(0.0, now, crate::motion::PANE_OUT_MS, Ease::OutCubic);
    }

    pub fn nav(
        &mut self,
        c: &Ctx,
        memory: &mut Memory,
        now: Instant,
        action: &str,
        out: &mut Acts,
    ) {
        if self.starting {
            if action == "back" {
                self.stop_start(memory, now);
            }
            return;
        }
        if !self.menu_open {
            if action == "start" {
                self.menu_open = true;
                self.current = 0;
                self.menu_fade
                    .set_with(1.0, now, crate::motion::PANE_IN_MS, Ease::OutCubic);
            } else if Self::wanted(c).is_some() {
                if action == "back" {
                    act(out, "not-now", "");
                }
            } else if action == "accept" && Self::disc(c).is_some() {
                memory.start_at = Some(now);
                self.starting = true;
                self.prompt_fade.set(0.0, now);
                act(out, "play-disc", "");
            }
            return;
        }
        let bottoms = Self::bottoms(c).len();
        match action {
            "up" => {
                self.current = if self.current >= row_count() {
                    row_count() - 1
                } else if self.current == 0 {
                    row_count()
                } else {
                    self.current - 1
                }
            }
            "down" => {
                self.current = if self.current == row_count() - 1 {
                    row_count()
                } else if self.current >= row_count() {
                    0
                } else {
                    self.current + 1
                }
            }
            "left" | "right" => {
                if self.current >= row_count() && bottoms == 2 {
                    self.current = if self.current == row_count() {
                        row_count() + 1
                    } else {
                        row_count()
                    };
                }
            }
            "accept" => {
                let e = if self.current < row_count() {
                    Self::rows(c).into_iter().nth(self.current)
                } else {
                    Self::bottoms(c).into_iter().nth(self.current - row_count())
                };
                if let Some(e) = e {
                    if e.act != "restart" && e.act != "poweroff" {
                        self.close_menu(now);
                    }
                    act(out, e.act, "");
                }
            }
            "back" | "start" => self.close_menu(now),
            _ => {}
        }
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx, imgs: &Images, memory: &Memory) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let menu_op = self.menu_fade.value(cx.now);
        // Everything but the Start menu steps back while the menu is open.
        let home_op = 1.0 - 0.5 * menu_op;
        let hl = t.faded(home_op);
        // The hints' distance from the bottom: drawn larger on a handheld, they would reach Play.
        let foot = if crate::handheld::dir().is_some() {
            40.0
        } else {
            96.0
        };
        let disc = Self::disc(c);
        let start_t = match (self.starting, memory.start_at) {
            (true, Some(at)) => ms_since(cx.now, at),
            _ => 0.0,
        };

        // The disc's pane and the empty home screen trade places: the pane rises in and fades
        // (and sinks out when the disc is pulled, from the disc it last showed), "Insert a disc"
        // cross-fades with it.
        if let Some(d) = disc {
            *self.seen.borrow_mut() = Some(Seen {
                disc: d.clone(),
                art: d.art.clone(),
            });
        }
        let pane_p = motion::track(
            cx.win,
            motion::key(&"disc-pane"),
            if disc.is_some() { 1.0 } else { 0.0 },
            cx.now,
            if disc.is_some() {
                motion::PANE_IN_MS
            } else {
                motion::PANE_OUT_MS
            },
            Ease::OutCubic,
        );
        let mut l: Vec<El> = Vec::new();
        l.push(ground(cx, 0.0));
        {
            if pane_p < 1.0 {
                let hl = hl.faded(1.0 - pane_p);
                let hcx = Cx { look: hl, ..*cx };
                // The name, top left, quiet.
                l.push(at(
                    96.0 * u,
                    72.0 * u,
                    spaced("ZIRCON", 26.0 * u, 4.0 * u, hl.text_label, Weight::Semi),
                ));
                l.push(at_tr(
                    96.0 * u,
                    56.0 * u,
                    status_pill(&hcx, card_info(c), Over::Lattice),
                ));
                if !c.notice.is_empty() {
                    l.push(at_tr(
                        96.0 * u,
                        150.0 * u,
                        container(txt(c.notice.clone(), 26.0 * u, hl.warm))
                            .max_width(640.0 * u)
                            .align_right(Length::Shrink),
                    ));
                }
                // The gem, the line and the one quiet sentence under it.
                let empty = if crate::handheld::dir().is_some() {
                    ("No game yet", "Games come from your Zircon console")
                } else {
                    ("Insert a disc", "A game starts when its disc goes in")
                };
                let glow = gem_breath(cx);
                let (gem, w) = visuals::gem_glow(&hcx, cx.bg_id + 1, 250.0 * u, glow);
                l.push(at((cx.w - w) / 2.0, cx.h / 2.0 - 70.0 * u - w / 2.0, gem));
                l.push(at_top_center(
                    cx.h / 2.0 + 85.0 * u,
                    txt(empty.0, 60.0 * u, hl.text),
                ));
                if c.problem.is_empty() {
                    l.push(at_top_center(
                        cx.h / 2.0 + 168.0 * u,
                        txt(empty.1, 30.0 * u, hl.text_dim),
                    ));
                } else {
                    // One clear message about the disc that was in, until it's removed.
                    let w = (cx.w * 0.6).min(text_width(&c.problem, 30.0 * u) + 80.0 * u);
                    let msg = container(
                        txt(c.problem.clone(), 30.0 * u, hl.warm)
                            .width(Length::Fixed(w - 80.0 * u))
                            .center(),
                    )
                    .padding(Padding {
                        top: 18.0 * u,
                        bottom: 18.0 * u,
                        left: 40.0 * u,
                        right: 40.0 * u,
                    })
                    .style({
                        let (fill, edge) = (hl.warm_fill, hl.warm);
                        move |_| container::Style {
                            background: Some(Background::Color(fill)),
                            border: Border {
                                radius: (theme::RADIUS_ROW * u).into(),
                                width: 1.5 * u,
                                color: edge,
                            },
                            ..container::Style::default()
                        }
                    });
                    l.push(at_top_center(cx.h / 2.0 + 168.0 * u, msg));
                }
                if !self.menu_open {
                    l.push(at_top_center(
                        cx.h - foot * u - 64.0 * u,
                        hint_pill(&hcx, &[("\u{2261}", "Menu")], Over::Lattice),
                    ));
                }
            }
            if pane_p > 0.0
                && let Some(seen) = self.seen.borrow().as_ref()
            {
                // The disc that is in (or just went): its backdrop for the ground, the title
                // centred with the Play button under it, rising a little as it arrives.
                let pcx0 = Cx {
                    look: t.faded(pane_p),
                    bg_id: cx.bg_id + 3,
                    ..*cx
                };
                let hl = hl.faded(pane_p);
                let hcx = Cx { look: hl, ..*cx };
                let d = &seen.disc;
                let blur = d.label.as_ref().and_then(|p| imgs.blurred(p));
                let soft = d.backdrop.as_ref().and_then(|p| imgs.soft(p));
                let over = ground_over(&blur, &soft);
                l.push(disc_ground(&pcx0, blur, soft));
                l.push(at_tr(
                    96.0 * u,
                    56.0 * u,
                    status_pill(&hcx, card_info(c), over),
                ));
                let art: Option<Handle> = seen.art.as_ref().and_then(|p| imgs.get(p));
                let start = Start { t: start_t };
                let go = start.handover();
                let info = DiscPane {
                    art,
                    title: &d.title,
                    rise: (1.0 - pane_p) * ARRIVE_RISE * u,
                    under: match d.wanted {
                        Some([n, total]) => Under::Ask(format!("Insert disc {n} of {total}")),
                        None => Under::Play(if self.starting { 1.0 - go } else { 1.0 }),
                    },
                    over,
                };
                l.push(disc_pane(&hcx, &info));
                if !self.menu_open && !self.starting && disc.is_some() {
                    let pl = hl.faded(self.prompt_fade.value(cx.now));
                    let pcx = Cx { look: pl, ..*cx };
                    l.push(at_top_center(
                        cx.h - foot * u - 64.0 * u,
                        hint_pill(
                            &pcx,
                            if d.wanted.is_some() {
                                &[("B", "Not now"), ("\u{2261}", "Menu")]
                            } else {
                                &[("\u{2261}", "Menu")]
                            },
                            over,
                        ),
                    ));
                }
            }
        }

        // ---- the Start menu ----
        // Its first opening would draw its text and icons for the first time (about 60 ms at
        // 1080p: four missed frames), so the first insert screens draw it once, invisibly.
        if !cfg!(feature = "walk") && menu_op == 0.0 && WARM_FRAMES.load(Ordering::Relaxed) > 0 {
            WARM_FRAMES.fetch_sub(1, Ordering::Relaxed);
            l.push(self.start_menu(
                &Cx {
                    look: t.faded(0.004),
                    ..*cx
                },
                c,
            ));
        }
        if menu_op > 0.0 {
            l.push(self.start_menu(
                &Cx {
                    look: t.faded(menu_op),
                    pop: menu_op,
                    ..*cx
                },
                c,
            ));
        }
        layers(l)
    }

    /// The Start menu: a glass dialog over the dimmed home screen with the three places and the
    /// restart / power buttons.
    fn start_menu<'a>(&self, cx: &Cx, c: &Ctx) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let rows: Vec<Row> = Self::rows(c)
            .iter()
            .map(|e| Row::new(e.label).icon(e.icon).detail(e.detail.clone()))
            .collect();
        let bottoms = Self::bottoms(c);
        let (w, inner) = (760.0 * u, 760.0 * u - 80.0 * u);
        let (geo, list_h) = row_geometry(u, &rows);
        let _ = geo;
        let focus = if self.menu_open {
            self.current
        } else {
            self.exit_focus
        };
        let list = if focus < row_count() {
            let st = ListState::keyed(cx, "start-menu", focus, true);
            menu_list(cx, &rows, &st, inner)
        } else {
            plain_list(cx, &rows, inner)
        };
        let n = bottoms.len() as f32;
        let gap = 16.0 * u;
        let bw = (inner - (n - 1.0) * gap) / n;
        let mut brow = row![].spacing(gap);
        for (i, e) in bottoms.iter().enumerate() {
            let lit = focus == row_count() + i;
            brow = brow.push(button(cx, bw, e.label, lit));
        }
        let head_h = 110.0 * u;
        let h = head_h + list_h + 40.0 * u + 88.0 * u + 40.0 * u;
        let pane = layers_sized(
            w,
            h,
            vec![
                at(40.0 * u, 36.0 * u, icon("gem", 46.0 * u, t.accent)),
                at(
                    104.0 * u,
                    29.0 * u,
                    container(txt_w("Zircon", 44.0 * u, t.text, Weight::Semi))
                        .height(60.0 * u)
                        .align_y(Alignment::Center),
                ),
                at(40.0 * u, head_h, list),
                at(40.0 * u, head_h + list_h + 20.0 * u, rule(cx, inner)),
                at(40.0 * u, head_h + list_h + 40.0 * u, brow),
            ],
        );
        layers(vec![
            at(0.0, 0.0, rect(cx.w, cx.h, 0.0, t.scrim)),
            dialog(cx, w, h, pane),
            at_br(
                96.0 * u,
                54.0 * u,
                hints(cx, &[("A", "Select"), ("B", "Close")]),
            ),
        ])
    }
}

/// What sits under the title on a disc screen.
enum Under {
    /// The solid Play button (its opacity, 0..1).
    Play(f32),
    /// One quiet line ("Loading").
    Line(String),
    /// What the player has to do ("Insert disc 2 of 3"), with a quiet line about it under it.
    Ask(String),
    /// The install meter (0..1), its "Installing  \u{b7}  22%" line and the amounts under it.
    Install {
        frac: f32,
        line: String,
        amounts: String,
    },
}

/// What a disc screen shows: the title and what goes under it.
struct DiscPane<'a> {
    art: Option<Handle>,
    title: &'a str,
    /// How far the whole content is moved down (pixels) while it arrives or leaves.
    rise: f32,
    under: Under,
    /// What the pane lies over: on a disc's picture its words are light in every look.
    over: Over,
}

/// What a status pill lies over on a disc screen.
fn ground_over(blur: &Option<Handle>, soft: &Option<Handle>) -> Over {
    if blur.is_some() || soft.is_some() {
        Over::Art
    } else {
        Over::Lattice
    }
}

/// The darkening behind the title and what is under it: the design's band, 70/255 at its middle
/// (y 520 u) fading out over 420 u each way. One smooth gradient: steps showed as lines on a TV.
fn title_band<'a>(cx: &Cx) -> El<'a> {
    const PEAK: f32 = 70.0 / 255.0;
    let u = cx.u;
    let ink = iced::Color::from_rgb8(10, 10, 14);
    let clear = with_alpha(ink, 0.0);
    // Eased, not a plain ramp: a ramp's ends show as two faint edges.
    let mut band = iced::gradient::Linear::new(iced::Radians(std::f32::consts::PI));
    for (at, k) in [
        (0.0, 0.0),
        (0.15, 0.1),
        (0.3, 0.5),
        (0.5, 1.0),
        (0.7, 0.5),
        (0.85, 0.1),
        (1.0, 0.0),
    ] {
        let c = if k == 0.0 {
            clear
        } else {
            with_alpha(ink, PEAK * k * cx.look.fade)
        };
        band = band.add_stop(at, c);
    }
    at(
        0.0,
        100.0 * u,
        El::from(
            iced::widget::container(iced::widget::Space::new())
                .width(cx.w)
                .height(840.0 * u)
                .style(move |_| iced::widget::container::Style {
                    background: Some(iced::Background::Gradient(band.into())),
                    ..Default::default()
                }),
        ),
    )
}

/// The ground of a disc screen: its backdrop, softly blurred and dimmed, covering the screen;
/// until that is ready (or without one) the blurred label, and without that the plain ground. The
/// backdrop cross-fades in when it arrives.
fn disc_ground<'a>(cx: &Cx, blur: Option<Handle>, soft: Option<Handle>) -> El<'a> {
    let ready = motion::track(
        cx.win,
        motion::key(&"disc-backdrop"),
        if soft.is_some() { 1.0 } else { 0.0 },
        cx.now,
        motion::SCREEN_MS,
        Ease::OutCubic,
    );
    let base = art_ground(cx, blur);
    let Some(h) = soft else { return base };
    layers(vec![
        base,
        container(
            image(h)
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Cover)
                .opacity(cx.look.fade * ready),
        )
        .width(Length::Fill)
        .height(Length::Fill)
        .into(),
        title_band(&Cx {
            look: cx.look.faded(ready),
            ..*cx
        }),
    ])
}

/// The disc's blurred label art as the ground of a screen (the lattice while it isn't ready).
fn art_ground<'a>(cx: &Cx, blur: Option<Handle>) -> El<'a> {
    match blur {
        Some(h) => layers(vec![
            container(
                image(h)
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .content_fit(ContentFit::Cover)
                    .opacity(cx.look.fade),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
            at(
                0.0,
                0.0,
                rect(
                    cx.w,
                    cx.h,
                    0.0,
                    with_alpha(iced::Color::BLACK, 0.35 * cx.look.fade),
                ),
            ),
        ]),
        None => ground(cx, 0.0),
    }
}

/// `el` centred across the screen, its top `y` px down.
fn centred_at<'a>(cx: &Cx, y: f32, el: impl Into<El<'a>>) -> El<'a> {
    at(0.0, y, container(el).width(cx.w).align_x(Alignment::Center))
}

/// The solid Play button of the home screen: the primary (accent) pill with the A button's glyph
/// in it (ink disc, accent letter) and the word in ink. Sizes from the design (78 u tall).
fn play_pill<'a>(cx: &Cx) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let (h, g) = (78.0 * u, 48.0 * u);
    let (fill, ink, accent) = (t.accent, t.accent_ink, t.accent);
    let glyph = container(txt_w("A".to_string(), g * 0.56, accent, Weight::Bold))
        .width(g)
        .height(g)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .style(move |_| container::Style {
            background: Some(Background::Color(ink)),
            border: Border {
                radius: (g / 2.0).into(),
                ..Border::default()
            },
            ..container::Style::default()
        });
    container(
        row![
            glyph,
            txt_w("Play".to_string(), 34.0 * u, ink, Weight::Semi)
        ]
        .spacing(16.0 * u)
        .align_y(Alignment::Center),
    )
    .padding(Padding {
        left: 30.0 * u,
        right: 40.0 * u,
        top: 0.0,
        bottom: 0.0,
    })
    .height(h)
    .align_y(Alignment::Center)
    .style(move |_| container::Style {
        background: Some(Background::Color(fill)),
        border: Border {
            radius: (h / 2.0).into(),
            ..Border::default()
        },
        ..container::Style::default()
    })
    .into()
}

/// The disc screens of home (disc waiting), installing and loading: the title (its logo, else its
/// name) centred, and under it the Play button, the install meter with its lines, or one quiet
/// line. No pane: the ground is the disc's own picture.
fn disc_pane<'a>(cx: &Cx, d: &DiscPane<'_>) -> El<'a> {
    // A disc's picture is dimmed dark whatever the look: light words on it, also in light looks.
    let mut look = cx.look;
    if matches!(d.over, Over::Art) {
        let white = iced::Color::WHITE;
        look.text = with_alpha(white, look.text.a);
        look.text_soft = with_alpha(white, 0.8 * look.text.a);
        look.text_dim = with_alpha(white, 0.65 * look.text.a);
    }
    let cx = &Cx { look, ..*cx };
    let (u, t) = (cx.u, &cx.look);
    // Positions and sizes from the design's mock-up (1920 x 1080, one px = one u).
    let (title_y, title_h) = (300.0 * u + d.rise, 250.0 * u);
    // The title's picture; until it is read (or without one) the title in words. A picture that
    // comes late fades in over the words instead of swapping with them.
    let shown = motion::track(
        cx.win,
        motion::key(&"disc-title-art"),
        if d.art.is_some() { 1.0 } else { 0.0 },
        cx.now,
        motion::SCREEN_MS,
        Ease::OutCubic,
    );
    let words = |op: f32| -> El<'a> {
        container(txt_w(
            elide(d.title, 64.0 * u, cx.w - 400.0 * u),
            64.0 * u,
            with_alpha(t.text, t.text.a * op),
            Weight::Semi,
        ))
        .height(title_h)
        .align_y(Alignment::Center)
        .into()
    };
    let title: El<'a> = match &d.art {
        Some(a) => {
            let pic: El<'a> = container(
                image(a.clone())
                    .width(900.0 * u)
                    .height(title_h)
                    .content_fit(ContentFit::Contain)
                    .opacity(t.fade * shown),
            )
            .width(900.0 * u)
            .height(title_h)
            .into();
            if shown < 1.0 {
                layers_sized(
                    900.0 * u,
                    title_h,
                    vec![
                        container(words(1.0 - shown))
                            .width(900.0 * u)
                            .align_x(Alignment::Center)
                            .into(),
                        pic,
                    ],
                )
            } else {
                pic
            }
        }
        None => words(1.0),
    };
    let mut l: Vec<El> = vec![centred_at(cx, title_y, title)];
    let under_y = title_y + title_h;
    match &d.under {
        Under::Play(fade) => {
            if *fade > 0.0 {
                let bcx = Cx {
                    look: cx.look.faded(*fade),
                    ..*cx
                };
                l.push(centred_at(cx, under_y + 62.0 * u, play_pill(&bcx)));
            }
        }
        Under::Line(line) => {
            l.push(centred_at(
                cx,
                under_y + 70.0 * u,
                txt(line.clone(), 31.0 * u, t.text_soft),
            ));
        }
        Under::Ask(line) => {
            l.push(centred_at(
                cx,
                under_y + 62.0 * u,
                txt_w(line.clone(), 44.0 * u, t.text, Weight::Semi),
            ));
            l.push(centred_at(
                cx,
                under_y + 130.0 * u,
                txt("The install goes on when it is in", 28.0 * u, t.text_soft),
            ));
        }
        Under::Install {
            frac,
            line,
            amounts,
        } => {
            let bw = 760.0 * u;
            l.push(centred_at(
                cx,
                under_y + 80.0 * u,
                meter(cx, bw, 10.0 * u, *frac),
            ));
            l.push(centred_at(
                cx,
                under_y + 116.0 * u,
                txt(line.clone(), 31.0 * u, t.text),
            ));
            if !amounts.is_empty() {
                l.push(centred_at(
                    cx,
                    under_y + 164.0 * u,
                    txt(amounts.clone(), 24.0 * u, t.text_dim),
                ));
            }
        }
    }
    layers(l)
}

// ---- loading ----

/// A disc is starting (or being read, installed, or saved on the way out): the title centred
/// as on the home screen, with the install meter or one quiet line under it. The ground is the
/// same, so the hand-over from the home screen only fades the Play button.
pub struct Loading {
    pub quitting: bool,
}

impl Loading {
    pub fn open(memory: &mut Memory, now: Instant, quitting: bool) -> Loading {
        if quitting {
            memory.start_at = None;
        } else if memory.start_at.is_none() {
            memory.start_at = Some(now);
        }
        Loading { quitting }
    }

    pub fn view<'a>(&self, cx: &Cx, c: &Ctx, imgs: &Images) -> El<'a> {
        let u = cx.u;
        let installing = c.installing;
        let blur = c.label.as_ref().and_then(|p| imgs.blurred(p));
        let soft = c.backdrop.as_ref().and_then(|p| imgs.soft(p));
        let art = c.art.as_ref().and_then(|p| imgs.get(p));
        // What is happening now, in words.
        let state = if self.quitting {
            if c.video {
                "Closing the disc"
            } else {
                "Saving"
            }
        } else if c.reading {
            "Reading the disc"
        } else if installing.is_some() {
            "Installing"
        } else {
            "Loading"
        };
        let under = match installing {
            Some((done, total)) if !self.quitting && !c.reading => {
                let pct = (100 * done).checked_div(total).unwrap_or(0);
                Under::Install {
                    frac: if total > 0 {
                        done as f32 / total as f32
                    } else {
                        0.0
                    },
                    line: format!("{state}  \u{b7}  {pct}%"),
                    amounts: if total > 0 {
                        format!("{} of {}", gb_text(done), gb_text(total))
                    } else {
                        String::new()
                    },
                }
            }
            _ => Under::Line(state.to_string()),
        };
        let over = ground_over(&blur, &soft);
        let info = DiscPane {
            art,
            title: &c.title,
            rise: 0.0,
            under,
            over,
        };
        let mut l: Vec<El> = vec![disc_ground(cx, blur, soft)];
        l.push(at_tr(
            96.0 * u,
            56.0 * u,
            status_pill(cx, card_info(c), over),
        ));
        l.push(disc_pane(cx, &info));
        layers(l)
    }
}

/// Bytes as "22.4 GB" (the installing amounts).
fn gb_text(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

// ---- boot ----

/// How strongly the gem glows right now: it breathes, once every 4.4 s.
fn gem_breath(cx: &Cx) -> f32 {
    let phase = ms_since(cx.now, cx.epoch) % 4400.0;
    if phase < 2200.0 {
        1.0 - 0.4 * ease_in_out_sine(phase / 2200.0)
    } else {
        0.6 + 0.4 * ease_in_out_sine((phase - 2200.0) / 2200.0)
    }
}

/// Boot: the gem comes out of the dark where the home screen has it, already breathing, the
/// wordmark settles under it, then the home screen. Any button skips.
pub struct Boot {
    begin: Instant,
}

impl Boot {
    /// The animation's length: the gem (1.5 s), the wordmark (0.9 s) and a pause (0.7 s).
    pub const TOTAL_MS: f32 = 3100.0;

    pub fn open(now: Instant) -> Boot {
        Boot { begin: now }
    }

    pub fn done(&self, now: Instant) -> bool {
        ms_since(now, self.begin) >= Self::TOTAL_MS
    }

    pub fn view<'a>(&self, cx: &Cx, _c: &Ctx) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let ms = ms_since(cx.now, self.begin);
        let p = |dur: f32, from: f32| ((ms - from) / dur).clamp(0.0, 1.0);
        let bg = p(900.0, 0.0);
        let mark_op = ease_out_cubic(p(900.0, 0.0));
        let glow = gem_breath(cx) * ease_out_cubic(p(1500.0, 200.0));
        let word_op = p(700.0, 1500.0);
        let spacing = (26.0 - 14.0 * ease_out_cubic(p(900.0, 1500.0))) * u;
        // The gem stands exactly where the home screen draws it: the hand-over shows no step.
        let (gem, w) = visuals::gem_glow_at(cx, cx.bg_id + 1, 250.0 * u, glow, mark_op);
        let mut l: Vec<El> = vec![
            gfx_ground(cx, bg),
            at((cx.w - w) / 2.0, cx.h / 2.0 - 70.0 * u - w / 2.0, gem),
        ];
        let word = spaced(
            "Zircon",
            76.0 * u,
            spacing,
            t.faded(word_op).text,
            Weight::Light,
        );
        l.push(at_top_center(cx.h / 2.0 + 85.0 * u, word));
        layers(l)
    }
}

fn gfx_ground<'a>(cx: &Cx, opacity: f32) -> El<'a> {
    crate::gfx::backdrop(cx.bg_id, &cx.look.faded(opacity), 0.0, cx.u)
}
