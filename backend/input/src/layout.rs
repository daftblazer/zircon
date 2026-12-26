//! What the service does between a real pad and its virtual one: the Nintendo layout, per-game
//! button remaps and stick deadzones, kept in one file on the console (never on a memory card).
//!
//! Everything here is plain data and pure functions: the service feeds the real pad's state in
//! and sends what comes out to the virtual pad.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// One control of the (Xbox-shaped) pad, as games and the Controllers screens name them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Control {
    A,
    B,
    X,
    Y,
    Lb,
    Rb,
    Back,
    Start,
    Guide,
    L3,
    R3,
    Up,
    Down,
    Left,
    Right,
    Lt,
    Rt,
}

impl Control {
    pub const ALL: [Control; 17] = [
        Control::A,
        Control::B,
        Control::X,
        Control::Y,
        Control::Lb,
        Control::Rb,
        Control::Back,
        Control::Start,
        Control::Guide,
        Control::L3,
        Control::R3,
        Control::Up,
        Control::Down,
        Control::Left,
        Control::Right,
        Control::Lt,
        Control::Rt,
    ];

    fn bit(self) -> u32 {
        1 << (self as u32)
    }
}

/// A trigger counts as pressed for a button it is remapped to past this (of 255).
const TRIGGER_PRESSED: u8 = 77;

/// The state of one pad: what the real pad reports, or what the virtual pad should report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PadState {
    /// One bit per [`Control`] except the triggers (those are in `lt` and `rt`).
    pub buttons: u32,
    /// Triggers, 0..=255.
    pub lt: u8,
    pub rt: u8,
    /// Sticks, -32768..=32767.
    pub lx: i16,
    pub ly: i16,
    pub rx: i16,
    pub ry: i16,
}

impl PadState {
    pub fn set(&mut self, c: Control, down: bool) {
        match c {
            Control::Lt => self.lt = if down { 255 } else { 0 },
            Control::Rt => self.rt = if down { 255 } else { 0 },
            _ if down => self.buttons |= c.bit(),
            _ => self.buttons &= !c.bit(),
        }
    }

    pub fn pressed(&self, c: Control) -> bool {
        match c {
            Control::Lt => self.lt >= TRIGGER_PRESSED,
            Control::Rt => self.rt >= TRIGGER_PRESSED,
            _ => self.buttons & c.bit() != 0,
        }
    }

    /// The pressed buttons (triggers included, as past their threshold).
    pub fn pressed_list(&self) -> Vec<Control> {
        Control::ALL
            .into_iter()
            .filter(|c| self.pressed(*c))
            .collect()
    }

    /// The buttons whose state differs from `other`'s (triggers not included).
    pub fn changed_buttons(&self, other: &PadState) -> impl Iterator<Item = Control> {
        let diff = self.buttons ^ other.buttons;
        Control::ALL
            .into_iter()
            .filter(move |c| !matches!(c, Control::Lt | Control::Rt) && diff & c.bit() != 0)
    }

    fn analog(&self, c: Control) -> u8 {
        match c {
            Control::Lt => self.lt,
            Control::Rt => self.rt,
            _ if self.pressed(c) => 255,
            _ => 0,
        }
    }
}

/// The global settings (the Controllers screen).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Global {
    /// Nintendo-style pads: A/B and X/Y swapped by position, so the button on the right confirms
    /// (as on a Switch), whatever label the game draws.
    pub nintendo_layout: bool,
    /// Inner deadzone of each stick, 0.0..=0.5 of its travel.
    pub deadzone_left: f32,
    pub deadzone_right: f32,
}

impl Default for Global {
    fn default() -> Self {
        Global {
            nintendo_layout: true,
            deadzone_left: 0.0,
            deadzone_right: 0.0,
        }
    }
}

/// One game's layout, keyed by its game id.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameLayout {
    /// Real button -> the button it acts as (`null`: none). Buttons not listed keep their own
    /// role. Applied after the Nintendo swap, so the names are the Xbox-shaped pad's.
    pub remap: BTreeMap<Control, Option<Control>>,
    /// The game reads the real pads itself (DualSense triggers, gyro): no virtual pad, no hiding.
    pub passthrough: bool,
    /// Replaces the global Nintendo layout for this game.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nintendo: Option<bool>,
    /// Deadzones that replace the global ones for this game.
    pub deadzone_left: Option<f32>,
    pub deadzone_right: Option<f32>,
}

/// Everything on disk.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layouts {
    pub global: Global,
    pub games: BTreeMap<String, GameLayout>,
}

impl Layouts {
    /// Reads the file; a missing or unreadable one is an empty set (the defaults).
    pub fn load(path: &Path) -> Layouts {
        std::fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Writes the file whole (a temporary file renamed over it).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, path)
    }

    /// What applies to a pad while `game` runs (`None`: no game, the menus).
    pub fn effective(&self, game: Option<&str>) -> Effective {
        let layout = game.and_then(|g| self.games.get(g));
        Effective {
            nintendo: layout
                .and_then(|l| l.nintendo)
                .unwrap_or(self.global.nintendo_layout),
            remap: layout.map(|l| l.remap.clone()).unwrap_or_default(),
            deadzone_left: layout
                .and_then(|l| l.deadzone_left)
                .unwrap_or(self.global.deadzone_left),
            deadzone_right: layout
                .and_then(|l| l.deadzone_right)
                .unwrap_or(self.global.deadzone_right),
            passthrough: layout.is_some_and(|l| l.passthrough),
        }
    }
}

/// The layout in force.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Effective {
    pub nintendo: bool,
    pub remap: BTreeMap<Control, Option<Control>>,
    pub deadzone_left: f32,
    pub deadzone_right: f32,
    pub passthrough: bool,
}

/// A and B, X and Y swap places.
fn nintendo_swap(c: Control) -> Control {
    match c {
        Control::A => Control::B,
        Control::B => Control::A,
        Control::X => Control::Y,
        Control::Y => Control::X,
        c => c,
    }
}

/// Inner deadzone with the rest of the travel stretched over the full range, so the stick still
/// reaches its ends and moves smoothly out of the zone (radial: both axes together).
fn deadzone(x: i16, y: i16, zone: f32) -> (i16, i16) {
    if zone <= 0.0 {
        return (x, y);
    }
    let (fx, fy) = (f32::from(x) / 32768.0, f32::from(y) / 32768.0);
    let mag = fx.hypot(fy);
    if mag <= zone {
        return (0, 0);
    }
    let scale = ((mag - zone) / (1.0 - zone)).min(1.0) / mag;
    let out = |f: f32| (f * scale * 32768.0).clamp(-32768.0, 32767.0) as i16;
    (out(fx), out(fy))
}

/// The virtual pad's state for a real pad's. `nintendo` says whether this pad gets the swap.
pub fn translate(real: &PadState, nintendo: bool, eff: &Effective) -> PadState {
    let mut out = PadState::default();
    // How a trigger is carried: analog stays analog under the identity role.
    for src in Control::ALL {
        let value = real.analog(src);
        if value == 0 {
            continue;
        }
        let mut target = if nintendo && eff.nintendo {
            nintendo_swap(src)
        } else {
            src
        };
        // The remap is keyed by the role the button has after the swap.
        match eff.remap.get(&target) {
            Some(Some(t)) => target = *t,
            Some(None) => continue,
            None => {}
        }
        match target {
            Control::Lt => out.lt = out.lt.max(value),
            Control::Rt => out.rt = out.rt.max(value),
            c => {
                if value >= TRIGGER_PRESSED || !matches!(src, Control::Lt | Control::Rt) {
                    out.set(c, true);
                }
            }
        }
    }
    (out.lx, out.ly) = deadzone(real.lx, real.ly, eff.deadzone_left);
    (out.rx, out.ry) = deadzone(real.rx, real.ry, eff.deadzone_right);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(cs: &[Control]) -> PadState {
        let mut s = PadState::default();
        for c in cs {
            s.set(*c, true);
        }
        s
    }

    fn eff(remap: &[(Control, Option<Control>)]) -> Effective {
        Effective {
            nintendo: true,
            remap: remap.iter().copied().collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_game_may_have_its_own_button_layout() {
        let mut l = Layouts::default();
        let own = |nintendo| GameLayout {
            nintendo,
            ..GameLayout::default()
        };
        l.games.insert("xbox".into(), own(Some(false)));
        l.games.insert("same".into(), own(None));
        assert!(l.effective(None).nintendo && l.effective(Some("same")).nintendo);
        assert!(!l.effective(Some("xbox")).nintendo);
        l.global.nintendo_layout = false;
        l.games.insert("nintendo".into(), own(Some(true)));
        assert!(!l.effective(Some("same")).nintendo);
        assert!(l.effective(Some("nintendo")).nintendo);
    }

    #[test]
    fn identity_without_remaps() {
        let s = PadState {
            lt: 100,
            lx: 1234,
            ..press(&[Control::A, Control::Up])
        };
        assert_eq!(translate(&s, false, &eff(&[])), s);
    }

    #[test]
    fn nintendo_swap_only_for_nintendo_pads() {
        let s = press(&[Control::A, Control::X, Control::Lb]);
        let swapped = translate(&s, true, &eff(&[]));
        assert_eq!(
            swapped.pressed_list(),
            vec![Control::B, Control::Y, Control::Lb]
        );
        assert_eq!(translate(&s, false, &eff(&[])), s);
        // Off in the settings.
        let mut e = eff(&[]);
        e.nintendo = false;
        assert_eq!(translate(&s, true, &e), s);
    }

    #[test]
    fn remaps_move_swap_and_drop_buttons() {
        let e = eff(&[
            (Control::A, Some(Control::B)),
            (Control::B, Some(Control::A)),
            (Control::X, None),
        ]);
        let out = translate(&press(&[Control::A, Control::X]), false, &e);
        assert_eq!(out.pressed_list(), vec![Control::B]);
        let out = translate(&press(&[Control::B]), false, &e);
        assert_eq!(out.pressed_list(), vec![Control::A]);
    }

    #[test]
    fn triggers_and_buttons_convert_both_ways() {
        let e = eff(&[
            (Control::Lt, Some(Control::A)),
            (Control::Y, Some(Control::Rt)),
        ]);
        assert!(
            translate(
                &PadState {
                    lt: 200,
                    ..Default::default()
                },
                false,
                &e
            )
            .pressed(Control::A)
        );
        assert!(
            !translate(
                &PadState {
                    lt: 10,
                    ..Default::default()
                },
                false,
                &e
            )
            .pressed(Control::A)
        );
        assert_eq!(translate(&press(&[Control::Y]), false, &e).rt, 255);
        // Analog values survive the identity role.
        let s = PadState {
            rt: 123,
            ..Default::default()
        };
        assert_eq!(translate(&s, false, &eff(&[])).rt, 123);
    }

    #[test]
    fn deadzone_cuts_small_values_and_keeps_the_ends() {
        assert_eq!(deadzone(1000, 1000, 0.1), (0, 0));
        assert!(deadzone(32767, 0, 0.1).0 >= 32766);
        let (x, _) = deadzone(16384, 0, 0.1);
        assert!(x > 0 && x < 16384);
        assert_eq!(deadzone(500, 0, 0.0), (500, 0));
    }

    #[test]
    fn per_game_values_replace_the_global_ones() {
        let mut l = Layouts::default();
        l.global.deadzone_left = 0.1;
        l.games.insert(
            "g".into(),
            GameLayout {
                deadzone_left: Some(0.3),
                passthrough: true,
                ..Default::default()
            },
        );
        assert_eq!(l.effective(None).deadzone_left, 0.1);
        let e = l.effective(Some("g"));
        assert!(e.passthrough);
        assert_eq!(e.deadzone_left, 0.3);
        assert_eq!(e.deadzone_right, 0.0);
    }

    #[test]
    fn the_file_round_trips() {
        let dir = std::env::temp_dir().join(format!("hl-layout-{}", std::process::id()));
        let path = dir.join("layouts.json");
        let mut l = Layouts::default();
        l.games.insert(
            "steam:1".into(),
            GameLayout {
                remap: [(Control::A, Some(Control::B)), (Control::X, None)].into(),
                ..Default::default()
            },
        );
        l.save(&path).unwrap();
        assert_eq!(Layouts::load(&path), l);
        let _ = std::fs::remove_dir_all(dir);
        assert_eq!(Layouts::load(&path), Layouts::default());
    }
}
