//! The performance overlay's picture (docs/ui-design.md, "Performance overlay"): one glass pane
//! at the top of the overlay window that is a pill, a slim bar or a bar across the screen as the
//! level steps, its corners and size morphing while the old readings fade out and the new fade in.
//! The numbers are those of the mockups (units of a 1080-high screen); the readings are perf.rs's.

use iced::mouse;
use iced::widget::canvas::{self, Canvas, Frame, Geometry, Path, Stroke};
use iced::widget::{Space, container};
use iced::{Color, Point, Rectangle, Renderer, Theme as IcedTheme};

use crate::motion::{self, Ease};
use crate::perf::{HISTORY, LINE_FRAMES, Reading, size_name};
use crate::widgets::*;

/// What to draw: the level (0 off .. 3 full), the readings and the picture line's own words.
pub struct Perf<'a> {
    pub level: u8,
    pub reading: &'a Reading,
    /// The game's scaling filter ("FSR") and its frame limit (0: none).
    pub filter: &'a str,
    pub limit: u32,
}

/// The margin the bars keep from the screen's edge, in units (the dock's).
const EDGE: f32 = 56.0;
/// The width of the full bar's GPU part.
const GPU_W: f32 = 100.0;
/// The names' column of its memory table.
const MEM_NAME_W: f32 = 64.0;

/// A rectangle in units with its corner radius.
type Shape = [f32; 5];

/// The bar of each level, in units: x, y, width, height, radius.
fn shape(level: u8, screen_w: f32, r: &Reading, p: &Perf) -> Shape {
    match level {
        1 => [EDGE, EDGE, fps_pill_w(r), 64.0, 32.0],
        2 => {
            let w = normal_layout(r, p).1;
            [(screen_w - w) / 2.0, EDGE, w, 64.0, 32.0]
        }
        _ => [EDGE, EDGE, screen_w - 2.0 * EDGE, 112.0, 28.0],
    }
}

/// The bar, or `None` while there is nothing of it on screen.
/// How far (units) a pane edge may still be from a level's shape for that level's readings to
/// begin to show: less than the pane's inner padding, so nothing is ever drawn outside the pane.
const ARRIVE_U: f32 = 14.0;

pub fn view<'a>(cx: &Cx, p: &Perf) -> Option<El<'a>> {
    let u = cx.u;
    let sw = cx.w / u;
    let r = p.reading;
    let on = p.level > 0;
    // The pane: its shape glides between the levels (an off pane keeps its last shape and fades).
    let target = shape(p.level.max(1), sw, r, p);
    let key = motion::key(&"perf-pane");
    let [x, y, w, h, rad] = motion::track_n(
        cx.win,
        key,
        target,
        cx.now,
        motion::MORPH_MS,
        Ease::InOutSine,
    );
    let alpha = motion::track(
        cx.win,
        motion::sub(key, 9),
        if on { 1.0 } else { 0.0 },
        cx.now,
        motion::FOCUS_MS,
        Ease::OutCubic,
    );
    if alpha <= 0.002 {
        return None;
    }
    let pcx = Cx {
        look: cx.look.faded(alpha),
        ..*cx
    };
    let tint = pcx.look.dock_bar;
    let mut layers_v: Vec<El<'a>> = vec![at(
        x * u,
        y * u,
        glass_over(&pcx, tint, w * u, h * u, rad, Space::new()),
    )];
    for level in 1..=3u8 {
        // A level's readings show as far as the pane has the shape of that level: the old ones
        // fade out as it leaves, the new ones fade in as it arrives (never outside the pane).
        // Readings are laid out for the level's final shape, so the pane's position counts as
        // much as its size: while either is still off by more than a few units they stay hidden.
        let [lx, ly, lw, lh, _] = shape(level, sw, r, p);
        let off = (x - lx)
            .abs()
            .max((x + w - lx - lw).abs())
            .max((y - ly).abs())
            .max((y + h - ly - lh).abs());
        let a = (1.0 - off / ARRIVE_U).clamp(0.0, 1.0);
        if a <= 0.002 {
            continue;
        }
        let ccx = Cx {
            look: cx.look.faded(a * alpha),
            ..*cx
        };
        let content = match level {
            1 => fps_pill(&ccx, p),
            2 => normal_bar(&ccx, p),
            _ => full_bar(&ccx, p),
        };
        layers_v.push(content);
    }
    Some(layers(layers_v))
}

// ---- small pieces ----

/// A text with its baseline at `base` (units), left edge at `x`.
fn tx<'a>(
    u: f32,
    x: f32,
    base: f32,
    size: f32,
    s: impl Into<String>,
    color: Color,
    w: Weight,
) -> El<'a> {
    // The line box is 1.3 em; Open Sans' baseline sits about 1.04 em below its top.
    at(
        x * u,
        (base - 1.04 * size) * u,
        txt_w(s.into(), size * u, color, w),
    )
}

/// The same, ending at `x`.
fn tx_end<'a>(u: f32, x: f32, base: f32, size: f32, s: &str, color: Color, w: Weight) -> El<'a> {
    tx(u, x - tw(s, size), base, size, s, color, w)
}

/// A small spaced label ("CPU").
fn name<'a>(cx: &Cx, x: f32, base: f32, size: f32, s: &str) -> El<'a> {
    let t = &cx.look;
    at(
        x * cx.u,
        (base - 1.04 * size) * cx.u,
        spaced(
            s,
            size * cx.u,
            1.5 * cx.u,
            alpha_of(t.text, 0.6),
            Weight::Semi,
        ),
    )
}

/// The width of `s` at `size` units.
fn tw(s: &str, size: f32) -> f32 {
    // Readings sit side by side at fixed gaps, so the general (deliberately narrow) estimate of
    // `text_width` is not enough here: Open Sans' own advance widths, in em (from its hmtx table,
    // semibold where it differs by more than 0.01), decide where the next piece starts.
    s.chars().map(advance_em).sum::<f32>() * size
}

fn advance_em(c: char) -> f32 {
    match c {
        '0'..='9' => 0.572,
        '%' => 0.864,
        '.' | ',' | ':' => 0.28,
        '\u{b0}' => 0.43,
        '\u{b7}' => 0.28,
        '\u{2192}' => 0.95,
        ' ' => 0.26,
        'i' | 'l' | 'j' => 0.28,
        'f' => 0.36,
        't' => 0.40,
        'r' => 0.43,
        's' => 0.49,
        'm' => 0.95,
        'w' => 0.82,
        'a' | 'c' | 'e' | 'k' | 'v' | 'x' | 'y' | 'z' => 0.58,
        'b' | 'd' | 'g' | 'h' | 'n' | 'o' | 'p' | 'q' | 'u' => 0.63,
        'I' | 'J' => 0.30,
        'M' => 0.92,
        'W' => 0.945,
        'O' | 'Q' | 'N' => 0.79,
        'G' | 'D' | 'H' | 'U' => 0.75,
        'A'..='Z' => 0.64,
        _ => 0.6,
    }
}

fn vline<'a>(cx: &Cx, x: f32, y: f32, h: f32) -> El<'a> {
    at(
        x * cx.u,
        y * cx.u,
        rect(1.5 * cx.u, h * cx.u, 0.0, cx.look.panel_edge),
    )
}

fn pct(v: f32) -> String {
    format!("{}%", (v * 100.0).round() as i32)
}

/// Tenths of a GB, rounded as [`gb`] shows them.
fn tenths(bytes: u64) -> i64 {
    (bytes as f64 / 1e8).round() as i64
}

fn whole_gb(bytes: u64) -> u64 {
    (bytes as f64 / 1e9).round() as u64
}

fn gb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1e9)
}

fn fps_text(r: &Reading) -> String {
    r.fps
        .map_or("--".into(), |f| format!("{}", f.round() as i32))
}

/// The frame rate as number and unit (34 u): returns the elements and their width.
fn fps_num<'a>(cx: &Cx, x: f32, base: f32, size: f32, r: &Reading) -> (Vec<El<'a>>, f32) {
    let (u, t) = (cx.u, &cx.look);
    let n = fps_text(r);
    let nw = tw(&n, size).max(tw("00", size));
    let unit_size = 22.0;
    let unit_x = x + nw + if size > 40.0 { 20.0 } else { 6.0 };
    let w = unit_x - x + tw("FPS", unit_size) + 4.5;
    (
        vec![
            tx(u, x, base, size, n, alpha_of(t.text, 0.98), Weight::Semi),
            name(cx, unit_x, base, unit_size, "FPS"),
        ],
        w,
    )
}

fn fps_pill_w(r: &Reading) -> f32 {
    let nw = tw(&fps_text(r), 34.0).max(tw("00", 34.0));
    (26.0 + nw + 6.0 + tw("FPS", 22.0) + 4.5 + 26.0).max(150.0)
}

// ---- the frame-time line ----

struct Line {
    frames: Vec<f32>,
    /// How many frames the line still has to scroll (fractional while it glides).
    behind: f32,
    ink: Color,
    guide: Color,
    unit: f32,
}

impl<M> canvas::Program<M> for Line {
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
        let (w, h) = (bounds.width, bounds.height);
        // The line sits around the typical frame time: a slow frame goes up, a quick one down.
        let n = self.frames.len();
        if n >= 2 {
            let mut sorted = self.frames.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let typical = sorted[n / 2].max(0.1);
            let dx = w / (LINE_FRAMES - 1) as f32;
            let path = Path::new(|b| {
                for (i, ms) in self.frames.iter().enumerate() {
                    let x = w - (n - 1 - i) as f32 * dx + self.behind * dx;
                    let dev = ((ms - typical) / typical).clamp(-0.5, 1.0);
                    let y = (0.55 - 0.5 * dev).clamp(0.04, 0.96) * h;
                    if i == 0 {
                        b.move_to(Point::new(x, y));
                    } else {
                        b.line_to(Point::new(x, y));
                    }
                }
            });
            frame.stroke(
                &Path::line(Point::new(0.0, h * 0.5), Point::new(w, h * 0.5)),
                Stroke::default()
                    .with_color(self.guide)
                    .with_width(1.5 * self.unit),
            );
            frame.stroke(
                &path,
                Stroke::default()
                    .with_color(self.ink)
                    .with_width(2.2 * self.unit)
                    .with_line_join(canvas::LineJoin::Round),
            );
        }
        vec![frame.into_geometry()]
    }
}

/// The line in a `w` x `h` unit box at (x, y): it scrolls by the frames that came since the last
/// reading, over the time a reading takes to arrive.
fn frame_line<'a>(cx: &Cx, id: &str, x: f32, y: f32, w: f32, h: f32, r: &Reading) -> El<'a> {
    let u = cx.u;
    let shown = motion::track(
        cx.win,
        motion::key(&("perf-line", id)),
        r.seq as f32,
        cx.now,
        260.0,
        Ease::OutCubic,
    );
    let t = &cx.look;
    let frames = if r.frames.len() > HISTORY {
        r.frames[r.frames.len() - HISTORY..].to_vec()
    } else {
        r.frames.clone()
    };
    let canvas = Canvas::new(Line {
        frames,
        behind: (r.seq as f32 - shown).max(0.0),
        ink: alpha_of(t.text, 0.95),
        guide: alpha_of(t.text, 0.18),
        unit: u,
    })
    .width(w * u)
    .height(h * u);
    at(
        x * u,
        y * u,
        container(canvas).width(w * u).height(h * u).clip(true),
    )
}

// ---- level 1: FPS ----

fn fps_pill<'a>(cx: &Cx, p: &Perf) -> El<'a> {
    let (els, _) = fps_num(cx, EDGE + 26.0, EDGE + 44.0, 34.0, p.reading);
    layers(els)
}

// ---- level 2: normal ----

/// A cell of the normal bar: its name, value and extra text.
struct Cell {
    name: &'static str,
    value: String,
    extra: String,
}

fn cells(r: &Reading) -> Vec<Cell> {
    let mut v = Vec::new();
    if let Some(c) = r.cpu {
        v.push(Cell {
            name: "CPU",
            value: pct(c),
            extra: r
                .cpu_temp
                .map_or(String::new(), |t| format!("{}\u{b0}", t.round() as i32)),
        });
    }
    if let Some(g) = r.gpu {
        v.push(Cell {
            name: "GPU",
            value: pct(g),
            extra: r
                .gpu_temp
                .map_or(String::new(), |t| format!("{}\u{b0}", t.round() as i32)),
        });
    }
    if let Some((used, total)) = r.mem {
        v.push(Cell {
            name: "MEM",
            value: gb(used),
            extra: format!("/ {} GB", whole_gb(total)),
        });
    }
    if let Some((used, total)) = r.vram {
        v.push(Cell {
            name: "VRAM",
            value: gb(used),
            extra: format!("/ {} GB", whole_gb(total)),
        });
    }
    v
}

fn cell_w(c: &Cell) -> f32 {
    let name_w = tw(c.name, 22.0) + 1.5 * c.name.len() as f32;
    let extra = if c.extra.is_empty() {
        0.0
    } else {
        12.0 + tw(&c.extra, 26.0)
    };
    22.0 + name_w + 14.0 + tw(&c.value, 30.0) + extra + 28.0
}

/// The normal bar's cells and its width.
fn normal_layout(r: &Reading, _p: &Perf) -> (Vec<Cell>, f32) {
    let cs = cells(r);
    let head = 26.0 + fps_pill_w(r) - 26.0 - 26.0 + 26.0 + 200.0 + 28.0;
    let w = head.max(378.0) + cs.iter().map(cell_w).sum::<f32>();
    (cs, w.max(fps_pill_w(r)))
}

fn normal_bar<'a>(cx: &Cx, p: &Perf) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let r = p.reading;
    let (cs, w) = normal_layout(r, p);
    let x0 = (cx.w / u - w) / 2.0;
    let y = EDGE;
    let mut l: Vec<El> = Vec::new();
    let (els, _) = fps_num(cx, x0 + 26.0, y + 44.0, 34.0, r);
    l.extend(els);
    l.push(frame_line(
        cx,
        "normal",
        x0 + 150.0,
        y + 14.0,
        200.0,
        36.0,
        r,
    ));
    let mut x = x0 + 378.0;
    for c in &cs {
        l.push(vline(cx, x, y + 18.0, 28.0));
        let nx = x + 22.0;
        let name_w = tw(c.name, 22.0) + 1.5 * c.name.len() as f32;
        l.push(name(cx, nx, y + 43.0, 22.0, c.name));
        let vx = nx + name_w + 14.0;
        l.push(tx(
            u,
            vx,
            y + 44.0,
            30.0,
            c.value.clone(),
            alpha_of(t.text, 0.98),
            Weight::Semi,
        ));
        if !c.extra.is_empty() {
            l.push(tx(
                u,
                vx + tw(&c.value, 30.0) + 12.0,
                y + 44.0,
                26.0,
                c.extra.clone(),
                alpha_of(t.text, 0.7),
                Weight::Normal,
            ));
        }
        x += cell_w(c);
    }
    layers(l)
}

// ---- level 3: full ----

/// What the picture line says: "1440p -> 4K · FSR · limit 60".
fn picture_line(r: &Reading, p: &Perf) -> String {
    let mut parts = Vec::new();
    match (r.render, r.output) {
        (Some((rw, rh)), Some((ow, oh))) if (rw, rh) != (ow, oh) => {
            parts.push(format!(
                "{} \u{2192} {}",
                size_name(rw, rh),
                size_name(ow, oh)
            ));
        }
        (_, Some((ow, oh))) | (Some((ow, oh)), None) => parts.push(size_name(ow, oh)),
        _ => {}
    }
    if !p.filter.is_empty() {
        parts.push(p.filter.to_string());
    }
    if p.limit > 0 {
        parts.push(format!("limit {}", p.limit));
    }
    parts.join(" \u{b7} ")
}

fn pinned_text(r: &Reading) -> String {
    let pinned = r.pinned();
    match pinned.as_slice() {
        [] => String::new(),
        [n] => format!("Thread {n} at {}", pct(r.threads[n - 1])),
        many => {
            let shown: Vec<String> = many.iter().take(3).map(|n| n.to_string()).collect();
            let more = many.len().saturating_sub(3);
            format!(
                "Threads {}{} pinned",
                shown.join(", "),
                if more > 0 {
                    format!(" +{more}")
                } else {
                    String::new()
                }
            )
        }
    }
}

fn full_bar<'a>(cx: &Cx, p: &Perf) -> El<'a> {
    let (u, t) = (cx.u, &cx.look);
    let r = p.reading;
    let sw = cx.w / u;
    let (e, w) = (EDGE, sw - 2.0 * EDGE);
    let mut l: Vec<El> = Vec::new();
    let text = alpha_of(t.text, 0.98);
    // Frame rate, the line, the picture, 1 % low and frame time.
    let x = e + 30.0;
    let (els, _) = fps_num(cx, x, e + 76.0, 60.0, r);
    l.extend(els);
    l.push(frame_line(cx, "full", x + 160.0, e + 22.0, 230.0, 44.0, r));
    let pic = picture_line(r, p);
    if !pic.is_empty() {
        l.push(tx(
            u,
            x + 160.0,
            e + 94.0,
            20.0,
            pic,
            alpha_of(t.text, 0.6),
            Weight::Normal,
        ));
    }
    if let Some(low) = r.low1 {
        l.push(tx_end(
            u,
            x + 560.0,
            e + 48.0,
            24.0,
            &format!("1% low  {}", low.round() as i32),
            alpha_of(t.text, 0.85),
            Weight::Normal,
        ));
    }
    if let Some(ms) = r.frame_ms {
        l.push(tx_end(
            u,
            x + 560.0,
            e + 82.0,
            24.0,
            &format!("{ms:.1} ms"),
            alpha_of(t.text, 0.65),
            Weight::Normal,
        ));
    }
    // CPU with one column per thread.
    let mut x = e + 630.0;
    if let Some(c) = r.cpu {
        l.push(vline(cx, x - 20.0, e + 24.0, 64.0));
        l.push(name(cx, x, e + 42.0, 22.0, "CPU"));
        l.push(tx(u, x, e + 84.0, 34.0, pct(c), text, Weight::Semi));
        if let Some(temp) = r.cpu_temp {
            l.push(tx(
                u,
                x + 82.0,
                e + 84.0,
                24.0,
                format!("{}\u{b0}", temp.round() as i32),
                alpha_of(t.text, 0.65),
                Weight::Normal,
            ));
        }
        let n = r.threads.len().max(1);
        // Few threads need less, which a handheld's larger drawing has to use.
        let gw = if n > 8 { 370.0 } else { 260.0 };
        let (gx, gap, ch) = (x + 150.0, 7.0, 44.0);
        let bw = (gw - gap * (n as f32 - 1.0)) / n as f32;
        for (i, v) in r.threads.iter().enumerate() {
            let shown = motion::track(
                cx.win,
                motion::key(&("perf-thread", i)),
                *v,
                cx.now,
                260.0,
                Ease::OutCubic,
            );
            let bx = gx + i as f32 * (bw + gap);
            let pinned = shown >= crate::perf::PINNED;
            let fh = (ch * shown).max(4.0);
            l.push(at(
                bx * u,
                (e + 22.0) * u,
                rect(bw * u, ch * u, 4.0 * u, alpha_of(t.text, 0.12)),
            ));
            l.push(at(
                bx * u,
                (e + 22.0 + ch - fh) * u,
                rect(
                    bw * u,
                    fh * u,
                    4.0 * u,
                    if pinned {
                        t.accent
                    } else {
                        alpha_of(t.text, 0.5)
                    },
                ),
            ));
        }
        let pin = pinned_text(r);
        let count = format!("{} threads", r.threads.len());
        if tw(&count, 20.0) + tw(&pin, 20.0) + 16.0 < gw {
            l.push(tx(
                u,
                gx,
                e + 94.0,
                20.0,
                count,
                alpha_of(t.text, 0.6),
                Weight::Normal,
            ));
        }
        if !pin.is_empty() {
            l.push(tx_end(
                u,
                gx + gw,
                e + 94.0,
                20.0,
                &pin,
                alpha_of(t.text, 0.95),
                Weight::Semi,
            ));
        }
        x = gx + gw + 44.0;
    }
    // GPU with a thin meter, then memory and video memory: all in use, and under it the game's
    // part and the rest, which the meter shows too.
    let end = e + w - 30.0;
    if let Some(v) = r.gpu {
        l.push(vline(cx, x - 22.0, e + 24.0, 64.0));
        l.push(name(cx, x, e + 42.0, 22.0, "GPU"));
        l.push(tx(u, x, e + 80.0, 30.0, pct(v), text, Weight::Semi));
        if let Some(temp) = r.gpu_temp {
            l.push(tx_end(
                u,
                x + GPU_W,
                e + 42.0,
                22.0,
                &format!("{}\u{b0}", temp.round() as i32),
                alpha_of(t.text, 0.65),
                Weight::Normal,
            ));
        }
        let k = motion::key(&"perf-meter-gpu");
        l.push(at(
            x * u,
            (e + 94.0) * u,
            meter_k(cx, k, GPU_W * u, 4.0 * u, v),
        ));
        x += GPU_W + 44.0;
    }
    // Memory and video memory as a small table: the game's part, the rest, all in use.
    let mems: Vec<_> = [("MEM", r.mem, r.game_mem), ("VRAM", r.vram, r.game_vram)]
        .into_iter()
        .filter_map(|(n, m, game)| m.map(|m| (n, m, game)))
        .collect();
    if !mems.is_empty() {
        l.push(vline(cx, x - 22.0, e + 24.0, 64.0));
        let col = (end - x - MEM_NAME_W) / 3.0;
        let at_col = |i: usize| x + MEM_NAME_W + col * (i as f32 + 1.0);
        let dim = alpha_of(t.text, 0.65);
        let split = mems.iter().any(|m| m.2.is_some());
        // One memory for all: its size stands here, and its row in the middle of the two.
        let (unit, first) = match mems.as_slice() {
            [(_, (_, total), _)] => (format!("of {} GB", whole_gb(*total)), 74.0),
            _ => ("GB".to_string(), 64.0),
        };
        let one = mems.len() == 1;
        l.push(tx(u, x, e + 34.0, 18.0, unit, dim, Weight::Normal));
        for (i, head) in ["Game", "System", "Total"].into_iter().enumerate() {
            if split || i == 2 {
                l.push(tx_end(
                    u,
                    at_col(i),
                    e + 34.0,
                    18.0,
                    head,
                    dim,
                    Weight::Normal,
                ));
            }
        }
        for (row, (nm, (used, total), game)) in mems.into_iter().enumerate() {
            let y = e + first + 30.0 * row as f32;
            l.push(name(cx, x, y, 20.0, nm));
            if let Some(g) = game.map(|g| g.min(used)) {
                l.push(tx_end(u, at_col(0), y, 24.0, &gb(g), text, Weight::Semi));
                // Of the rounded numbers, so that the two add up to the total.
                let rest = format!("{:.1}", (tenths(used) - tenths(g)) as f32 / 10.0);
                l.push(tx_end(u, at_col(1), y, 24.0, &rest, text, Weight::Normal));
            }
            // How much there is at all, where there is room for it.
            let all = format!("{} / {}", gb(used), whole_gb(total));
            let sum = if !one && tw(&all, 24.0) + 20.0 < col {
                all
            } else {
                gb(used)
            };
            l.push(tx_end(u, at_col(2), y, 24.0, &sum, text, Weight::Semi));
        }
    }
    layers(l)
}
