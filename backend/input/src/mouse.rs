//! Mouse mode: what a pad's sticks and buttons do to the pointer. Pure functions; the service
//! calls them on a fixed step and writes the result to the virtual mouse.
//!
//! Right stick: the pointer. Left stick: scroll wheel (up/down and sideways). A or RT: left
//! click. B or LT: right click.

use zircon_input::layout::{Control, PadState};

/// Hold Guide this long to enter or leave mouse mode.
pub const HOLD_MS: u64 = 1000;
/// Pointer steps are at least this far apart (250 Hz: smooth at any refresh rate up to 240 Hz).
pub const STEP_MS: u64 = 4;

/// The stick travel that counts as centred.
const DEADZONE: f32 = 0.15;
/// The fastest pointer: screen widths per second at full deflection.
const MAX_SPEED: f32 = 1.1;
/// Acceleration: speed grows with the deflection to this power, so small pushes aim finely and
/// full pushes cross the screen quickly.
const CURVE: f32 = 2.0;
/// Scroll: wheel notches per second at full deflection.
const SCROLL_NOTCHES: f32 = 12.0;
/// A trigger click needs this much (of 255).
const TRIGGER_CLICK: u8 = 77;

/// A stick deflection as a signed 0..1 value after the deadzone, shaped by the curve.
fn shaped(v: i16) -> f32 {
    let f = f32::from(v) / 32768.0;
    let m = (f.abs() - DEADZONE).max(0.0) / (1.0 - DEADZONE);
    f.signum() * m.min(1.0).powf(CURVE)
}

fn linear(v: i16) -> f32 {
    let f = f32::from(v) / 32768.0;
    f.signum() * ((f.abs() - DEADZONE).max(0.0) / (1.0 - DEADZONE)).min(1.0)
}

/// The pointer's state: where it is (0..1 across and down) and the scroll not yet sent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pointer {
    pub x: f32,
    pub y: f32,
    scroll: (f32, f32),
}

impl Default for Pointer {
    fn default() -> Self {
        Pointer {
            x: 0.5,
            y: 0.5,
            scroll: (0.0, 0.0),
        }
    }
}

impl Pointer {
    /// Moves for `dt` seconds with the pad as it is; `aspect` is the screen's width over height.
    /// Returns whole wheel notches (down, right) that came due.
    pub fn step(&mut self, pad: &PadState, dt: f32, aspect: f32) -> (i32, i32) {
        // The same distance sideways and up in pixels: a screen is `aspect` times wider than high.
        self.x = (self.x + shaped(pad.rx) * MAX_SPEED * dt).clamp(0.0, 1.0);
        self.y = (self.y + shaped(pad.ry) * MAX_SPEED * aspect * dt).clamp(0.0, 1.0);
        self.scroll.0 += linear(pad.ly) * SCROLL_NOTCHES * dt;
        self.scroll.1 += linear(pad.lx) * SCROLL_NOTCHES * dt;
        let take = |v: &mut f32| {
            let n = v.trunc();
            *v -= n;
            n as i32
        };
        (take(&mut self.scroll.0), take(&mut self.scroll.1))
    }
}

/// Left and right click as the pad holds them.
pub fn clicks(pad: &PadState) -> (bool, bool) {
    (
        pad.pressed(Control::A) || pad.rt >= TRIGGER_CLICK,
        pad.pressed(Control::B) || pad.lt >= TRIGGER_CLICK,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_centred_stick_leaves_the_pointer_alone() {
        let mut p = Pointer::default();
        let pad = PadState {
            rx: 3000,
            ry: -3000,
            ..Default::default()
        };
        p.step(&pad, 1.0, 16.0 / 9.0);
        assert_eq!((p.x, p.y), (0.5, 0.5));
    }

    #[test]
    fn full_push_crosses_the_screen_and_small_pushes_are_slower_than_linear() {
        let full = PadState {
            rx: 32767,
            ..Default::default()
        };
        let half = PadState {
            rx: 16384,
            ..Default::default()
        };
        let (mut a, mut b) = (Pointer::default(), Pointer::default());
        a.step(&full, 0.1, 1.0);
        b.step(&half, 0.1, 1.0);
        assert!((a.x - 0.5 - 0.11).abs() < 0.005, "{}", a.x);
        assert!(b.x - 0.5 < (a.x - 0.5) / 2.0);
    }

    #[test]
    fn the_same_push_moves_the_same_pixels_down_as_across() {
        let mut p = Pointer::default();
        let pad = PadState {
            rx: 32767,
            ry: 32767,
            ..Default::default()
        };
        p.step(&pad, 0.05, 2.0);
        assert!(((p.y - 0.5) - 2.0 * (p.x - 0.5)).abs() < 1e-4);
    }

    #[test]
    fn the_pointer_stays_on_screen_and_scroll_comes_in_notches() {
        let mut p = Pointer::default();
        let pad = PadState {
            rx: 32767,
            ly: 32767,
            ..Default::default()
        };
        let mut notches = 0;
        for _ in 0..1000 {
            notches += p.step(&pad, 0.004, 1.0).0;
        }
        assert_eq!(p.x, 1.0);
        // 4 s at 12 notches per second.
        assert!((46..=48).contains(&notches), "{notches}");
    }

    #[test]
    fn a_and_rt_click_left_b_and_lt_click_right() {
        let mut pad = PadState::default();
        assert_eq!(clicks(&pad), (false, false));
        pad.set(Control::A, true);
        assert_eq!(clicks(&pad), (true, false));
        pad.set(Control::A, false);
        pad.lt = 200;
        assert_eq!(clicks(&pad), (false, true));
        pad.rt = 255;
        assert_eq!(clicks(&pad), (true, true));
    }
}
