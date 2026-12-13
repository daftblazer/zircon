//! The one built-in look: a dark or a light palette (the player's choice) with one accent colour.
//! Every colour the screens use is computed here from those two inputs, so there is one set of
//! screens for every combination. Sizes are in "units": screens multiply by their own scale
//! (window height / 1080) so everything follows the screen size.

use iced::Color;

/// One accent colour: a bright tone for the dark ground and a deeper one for the light ground.
pub struct Accent {
    pub id: &'static str,
    pub name: &'static str,
    dark: u32,
    light: u32,
}

impl Accent {
    pub fn color(&self, light: bool) -> Color {
        hex(if light { self.light } else { self.dark })
    }
}

/// The accents, in the order Settings lists them.
pub const ACCENTS: [Accent; 9] = [
    Accent {
        id: "white",
        name: "White",
        dark: 0xffffff,
        light: 0x16161a,
    },
    Accent {
        id: "red",
        name: "Red",
        dark: 0xff4d57,
        light: 0xd92d3a,
    },
    Accent {
        id: "orange",
        name: "Orange",
        dark: 0xff8a3d,
        light: 0xd4570a,
    },
    Accent {
        id: "yellow",
        name: "Yellow",
        dark: 0xffd23f,
        light: 0xa87a00,
    },
    Accent {
        id: "green",
        name: "Green",
        dark: 0x3ddc84,
        light: 0x1a8f4e,
    },
    Accent {
        id: "teal",
        name: "Teal",
        dark: 0x26d0c8,
        light: 0x0b8a82,
    },
    Accent {
        id: "blue",
        name: "Blue",
        dark: 0x4da3ff,
        light: 0x1f6fe0,
    },
    Accent {
        id: "purple",
        name: "Purple",
        dark: 0xa97bff,
        light: 0x7545d9,
    },
    Accent {
        id: "pink",
        name: "Pink",
        dark: 0xff6fae,
        light: 0xd1286f,
    },
];

pub const ANIM_FAST_MS: f32 = 140.0;

/// Radii in units (docs/ui-design.md): panes and dialogs 28, plates and rows 18, art 16.
pub const RADIUS_PANE: f32 = 28.0;
pub const RADIUS_ROW: f32 = 18.0;
pub const RADIUS_ART: f32 = 16.0;

fn hex(v: u32) -> Color {
    Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn alpha(c: Color, a: f32) -> Color {
    Color { a, ..c }
}

fn mix(a: Color, b: Color, t: f32) -> Color {
    Color::from_rgb(
        a.r + (b.r - a.r) * t,
        a.g + (b.g - a.g) * t,
        a.b + (b.b - a.b) * t,
    )
}

/// WCAG relative luminance, to pick readable text for a fill.
fn luminance(c: Color) -> f32 {
    let lin = |v: f32| {
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
}

/// All the colours of one look. The tokens are those of docs/ui-design.md.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Theme {
    pub light: bool,
    pub accent_id: &'static str,
    /// The text colour as a base for plates and lines (white, near-black in the light look).
    pub ink: Color,
    /// The lattice ground: its dark base, the colour of the light that shines through it, the
    /// strength of the vignette and the colour of the facet lines.
    pub ground_base: Color,
    pub ground_light: Color,
    pub vignette: f32,
    pub facet_ink: Color,
    pub dim_ink: Color,
    pub text: Color,
    /// Secondary text (65 %), softer text (80 %), key hint labels (85 %), small-caps labels (60 %).
    pub text_dim: Color,
    pub text_soft: Color,
    pub text_pill: Color,
    pub text_label: Color,
    pub accent: Color,
    /// Text and icons on an accent plate (#140c0d on white).
    pub accent_ink: Color,
    pub lit: Color,
    pub lit_text: Color,
    pub accent_tint: Color,
    pub warm: Color,
    pub warm_fill: Color,
    /// Plates inside a pane: the text colour at 7 %, its hairline at 14 %, the current place 12 %.
    pub surface: Color,
    pub plate_hair: Color,
    pub plate_current: Color,
    /// The ring of a key hint (16 %) and its edge (30 %).
    pub chip: Color,
    pub chip_edge: Color,
    /// An opaque ground colour (#16161a, a light grey in the light look).
    pub panel: Color,
    /// The glass tint over the lattice (ground 47 %), over art (64 %), over a game (78 %).
    pub glass: Color,
    pub glass_art: Color,
    pub dock_bar: Color,
    /// The dim under a dialog (50 % black).
    pub scrim: Color,
    /// A pane's edge (20 %), a divider inside a pane (12 %).
    pub panel_edge: Color,
    pub hairline: Color,
    /// Everything above has been multiplied by this (a scene fading in).
    pub fade: f32,
}

impl Theme {
    pub fn new(appearance: &str, accent_id: &str) -> Theme {
        let light = appearance == "light";
        let entry = ACCENTS
            .iter()
            .find(|a| a.id == accent_id)
            .unwrap_or(&ACCENTS[0]);
        let accent = entry.color(light);
        let text = if light { hex(0x16161a) } else { Color::WHITE };
        // The ground colour the glass is tinted with.
        let tint = if light { hex(0xf4f4f8) } else { hex(0x16161a) };
        let warm = if light { hex(0xb45309) } else { hex(0xffb340) };
        // The lattice's light is a cool white-blue; a coloured accent adds a faint tint of itself.
        let cool = if light { hex(0xffffff) } else { hex(0x9fb4d8) };
        let tinted = entry.id != "white";
        let lit = if light {
            accent
        } else {
            mix(accent, Color::WHITE, 0.82)
        };
        Theme {
            light,
            accent_id: entry.id,
            ink: text,
            ground_base: if light { hex(0xe6e7ee) } else { hex(0x0f0f13) },
            ground_light: if tinted {
                mix(cool, accent, 0.22)
            } else {
                cool
            },
            vignette: if light { 0.10 } else { 0.55 },
            facet_ink: if light { Color::BLACK } else { Color::WHITE },
            dim_ink: if light { hex(0xd8d8e0) } else { Color::BLACK },
            text,
            text_dim: alpha(text, 0.65),
            text_soft: alpha(text, 0.8),
            text_pill: alpha(text, 0.85),
            text_label: alpha(text, 0.6),
            accent,
            // Whichever of near-black and white contrasts more (equal at luminance 0.195).
            accent_ink: if luminance(accent) > 0.195 {
                hex(0x140c0d)
            } else {
                Color::WHITE
            },
            lit,
            lit_text: if light { text } else { lit },
            accent_tint: alpha(accent, if light { 0.12 } else { 0.16 }),
            warm,
            warm_fill: alpha(warm, if light { 0.12 } else { 0.13 }),
            surface: alpha(text, 0.07),
            plate_hair: alpha(text, 0.14),
            plate_current: alpha(text, 0.12),
            chip: alpha(text, 0.16),
            chip_edge: alpha(text, 0.30),
            panel: if light { hex(0xf4f4f8) } else { hex(0x16161a) },
            glass: alpha(tint, if light { 0.55 } else { 0.47 }),
            glass_art: alpha(tint, if light { 0.66 } else { 0.64 }),
            dock_bar: alpha(tint, if light { 0.82 } else { 0.78 }),
            scrim: if light {
                Color::from_rgba(0.0, 0.0, 0.0, 0.30)
            } else {
                Color::from_rgba(0.0, 0.0, 0.0, 0.5)
            },
            panel_edge: alpha(text, 0.20),
            hairline: alpha(text, 0.12),
            fade: 1.0,
        }
    }

    /// The accent colour of an entry in this look (Settings' swatches).
    pub fn swatch(&self, a: &Accent) -> Color {
        a.color(self.light)
    }

    /// The same look with every colour's opacity multiplied by `f` (a scene fading in).
    /// The look for panes over a game that gamescope blurs under them: the tint of the other glass
    /// (62-66 %) instead of the plain one (78 %), docs/ui-design.md.
    pub fn over_blur(&self) -> Theme {
        Theme {
            dock_bar: self.glass_art,
            ..*self
        }
    }

    pub fn faded(&self, f: f32) -> Theme {
        let f = f.clamp(0.0, 1.0);
        let m = |c: Color| Color { a: c.a * f, ..c };
        Theme {
            ink: m(self.ink),
            ground_base: m(self.ground_base),
            ground_light: m(self.ground_light),
            facet_ink: m(self.facet_ink),
            dim_ink: m(self.dim_ink),
            text: m(self.text),
            text_dim: m(self.text_dim),
            text_soft: m(self.text_soft),
            text_pill: m(self.text_pill),
            text_label: m(self.text_label),
            accent: m(self.accent),
            accent_ink: m(self.accent_ink),
            lit: m(self.lit),
            lit_text: m(self.lit_text),
            accent_tint: m(self.accent_tint),
            warm: m(self.warm),
            warm_fill: m(self.warm_fill),
            surface: m(self.surface),
            plate_hair: m(self.plate_hair),
            plate_current: m(self.plate_current),
            chip: m(self.chip),
            chip_edge: m(self.chip_edge),
            panel: m(self.panel),
            glass: m(self.glass),
            glass_art: m(self.glass_art),
            dock_bar: m(self.dock_bar),
            scrim: m(self.scrim),
            panel_edge: m(self.panel_edge),
            hairline: m(self.hairline),
            fade: self.fade * f,
            ..*self
        }
    }
}

pub fn with_alpha(c: Color, a: f32) -> Color {
    alpha(c, a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accent_ink_contrasts() {
        // White and yellow are bright: the dark ink on them; the dark red takes white.
        assert_eq!(Theme::new("dark", "white").accent_ink, hex(0x140c0d));
        assert_eq!(Theme::new("dark", "yellow").accent_ink, hex(0x140c0d));
        assert_eq!(Theme::new("light", "red").accent_ink, Color::WHITE);
        assert_eq!(Theme::new("light", "white").accent, hex(0x16161a));
    }

    #[test]
    fn unknown_accent_is_white() {
        assert_eq!(Theme::new("dark", "nope").accent_id, "white");
    }

    #[test]
    fn fading_scales_alpha() {
        let t = Theme::new("dark", "red").faded(0.5);
        assert!((t.text.a - 0.5).abs() < 1e-6);
        assert!((t.fade - 0.5).abs() < 1e-6);
    }
}
