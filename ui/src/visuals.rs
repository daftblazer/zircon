//! The glowing things on the home and loading screens: the gem, the disc mark, a disc's printed
//! label and the disc that spins up and drops into its slot.

use std::cell::RefCell;
use std::collections::HashMap;

use iced::Color;
use iced::widget::svg;

use crate::gfx::{self, Glow};
use crate::theme::with_alpha;
use crate::widgets::*;

fn scaled(c: Color, a: f32) -> Color {
    with_alpha(c, c.a * a)
}

// ---- the gem ----

/// A gem drawing's key: its square's side, line width (x100) and colour.
type GemKey = (u32, u32, [u8; 4]);

thread_local! {
    static GEMS: RefCell<HashMap<GemKey, svg::Handle>> = RefCell::new(HashMap::new());
}

/// The Zircon gem as one line drawing in a `w` px square: the gem `size` px wide in the middle,
/// drawn in `color` `line` px wide. The colour and its opacity are in the SVG itself: iced's
/// svg tint keeps the drawing's own alpha, so a faint halo line tinted there came out solid.
pub fn gem_svg(w: f32, size: f32, line: f32, color: Color) -> String {
    let k = size / 18.0;
    let o = w / 2.0 - 12.0 * k;
    let p = |pts: &[(f32, f32)], close: bool| {
        let mut d = String::new();
        for (i, (x, y)) in pts.iter().enumerate() {
            d.push_str(&format!(
                "{}{:.2} {:.2} ",
                if i == 0 { "M" } else { "L" },
                o + x * k,
                o + y * k
            ));
        }
        if close {
            d.push('Z');
        }
        d
    };
    let d = [
        p(
            &[
                (8.0, 3.0),
                (16.0, 3.0),
                (21.0, 8.0),
                (21.0, 16.0),
                (16.0, 21.0),
                (8.0, 21.0),
                (3.0, 16.0),
                (3.0, 8.0),
            ],
            true,
        ),
        p(&[(8.0, 3.0), (12.0, 8.0), (16.0, 3.0)], false),
        p(&[(3.0, 8.0), (21.0, 8.0)], false),
        p(&[(12.0, 8.0), (12.0, 21.0)], false),
    ]
    .join(" ");
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{w}\" height=\"{w}\" viewBox=\"0 0 {w} {w}\"><path d=\"{d}\" \
         fill=\"none\" stroke=\"#{:02x}{:02x}{:02x}\" stroke-opacity=\"{:.4}\" stroke-width=\"{:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"/></svg>",
        (color.r * 255.0).round() as u8,
        (color.g * 255.0).round() as u8,
        (color.b * 255.0).round() as u8,
        color.a,
        line * size / 300.0
    )
}

/// One of the gem's line drawings; `opacity` fades it as a whole (the halo breathes) without
/// drawing it again.
fn gem_line<'a>(w: f32, size: f32, line: f32, color: Color, opacity: f32) -> El<'a> {
    let key = (w.round() as u32, (line * 100.0) as u32, color.into_rgba8());
    let handle = GEMS.with(|g| {
        g.borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                svg::Handle::from_memory(gem_svg(w.round(), size, line, color).into_bytes())
            })
            .clone()
    });
    svg(handle).width(w).height(w).opacity(opacity).into()
}

/// The home screen's focal object while nothing is in: the Zircon gem as glowing line art.
/// `size` is the gem's width; the result is larger by the halo's reach. `glow` (0..1) is the
/// halo's strength (the home screen breathes it). Returns the element and its side length.
pub fn gem_glow<'a>(cx: &Cx, id: u32, size: f32, glow: f32) -> (El<'a>, f32) {
    gem_glow_at(cx, id, size, glow, 1.0)
}

/// [`gem_glow`] with the whole gem at `opacity` (the boot animation fades it in). The fade is the
/// drawings' opacity, not their colour: every new colour would be a new drawing.
pub fn gem_glow_at<'a>(cx: &Cx, id: u32, size: f32, glow: f32, opacity: f32) -> (El<'a>, f32) {
    let t = &cx.look;
    let reach = size * 0.27;
    let w = size + 2.0 * reach;
    let halo = t.accent;
    let pool = Glow {
        id,
        color: scaled(halo, glow * opacity),
        stops: [
            (0.17, 0.16),
            (0.6, 0.16 * (1.0 - (0.6 - 0.17) / 0.83)),
            (1.0, 0.0),
        ],
        streaks: false,
    };
    let mut l: Vec<El> = vec![at(0.0, 0.0, gfx::glow(pool, w))];
    for (line, a) in [(58.0, 0.035), (44.0, 0.05), (32.0, 0.075), (22.0, 0.11)] {
        l.push(at(
            0.0,
            0.0,
            gem_line(w, size, line, scaled(halo, a), glow * opacity),
        ));
    }
    l.push(at(0.0, 0.0, gem_line(w, size, 11.0, t.lit, opacity)));
    (layers_sized(w, w, l), w)
}

// ---- the start ----

/// How a start takes over from the home screen: the milliseconds since the A press. The Play
/// button fades out over the hand-over; the whole start lasts `TOTAL_MS` (the launch hold waits
/// for it).
#[derive(Debug, Clone, Copy)]
pub struct Start {
    pub t: f32,
}

impl Start {
    pub const SPIN_MS: f32 = 1150.0;
    pub const DROP_MS: f32 = 420.0;
    pub const TOTAL_MS: f32 = Self::SPIN_MS + Self::DROP_MS;
    /// The part of the start in which the home pane hands over to the loading screen.
    pub const HANDOVER_MS: f32 = 420.0;
    fn unit(x: f32) -> f32 {
        x.clamp(0.0, 1.0)
    }

    /// How far the hand-over from the home pane has come: the first part of the start, in which
    /// the Play button fades and the disc grows a little (the loading screen carries on with it).
    pub fn handover(&self) -> f32 {
        crate::motion::ease_out_cubic(Self::unit(self.t / Self::HANDOVER_MS))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handover_runs_from_zero_to_one() {
        assert_eq!(Start { t: 0.0 }.handover(), 0.0);
        assert_eq!(Start { t: Start::TOTAL_MS }.handover(), 1.0);
    }

    #[test]
    fn gem_svg_is_well_formed() {
        let s = gem_svg(462.0, 300.0, 11.0, Color::WHITE);
        assert!(s.starts_with("<svg") && s.ends_with("</svg>"));
        assert!(s.contains("stroke-width=\"11.00\""));
    }
}
