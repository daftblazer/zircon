//! The on-screen keyboard: a short text typed with a gamepad (a memory card's name). The D-pad
//! moves over the keys, A presses one, X deletes, B leaves without a change.

use iced::Length;
use iced::widget::container;

use crate::motion::{self, Ease};
use crate::theme::{self, with_alpha};
use crate::widgets::*;

const ROWS: [&str; 4] = ["1234567890", "qwertyuiop", "asdfghjkl'", "zxcvbnm-.&"];
const COLS: usize = 10;
/// The last row: wide keys, each over some columns.
const WIDE: [(&str, usize); 4] = [("Shift", 2), ("Space", 4), ("Delete", 2), ("Done", 2)];

/// What a key press came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Typed {
    Going,
    Cancelled,
    Done(String),
}

#[derive(Debug, Default, Clone)]
pub struct Keyboard {
    pub text: String,
    max: usize,
    row: usize,
    col: usize,
    /// Shift was pressed: the next letter is the other case.
    shift: bool,
}

impl Keyboard {
    /// The keyboard with `text` to change, at most `max` characters.
    pub fn new(text: &str, max: usize) -> Keyboard {
        Keyboard {
            text: text.chars().take(max).collect(),
            max,
            row: 1,
            ..Keyboard::default()
        }
    }

    /// Names start with a capital, and so does each word; Shift turns it around for one letter.
    fn capital(&self) -> bool {
        (self.text.is_empty() || self.text.ends_with(' ')) != self.shift
    }

    fn cased(&self, c: char) -> char {
        if self.capital() {
            c.to_ascii_uppercase()
        } else {
            c
        }
    }

    /// The wide key under the cursor's column.
    fn wide(&self) -> usize {
        let mut end = 0;
        WIDE.iter()
            .position(|(_, w)| {
                end += w;
                self.col < end
            })
            .unwrap_or(WIDE.len() - 1)
    }

    fn put(&mut self, c: char) {
        if self.text.chars().count() < self.max {
            self.text.push(c);
        }
        self.shift = false;
    }

    pub fn nav(&mut self, action: &str) -> Typed {
        let rows = ROWS.len() + 1;
        let wide = self.row == ROWS.len();
        match action {
            "up" => self.row = (self.row + rows - 1) % rows,
            "down" => self.row = (self.row + 1) % rows,
            "left" | "right" if wide => {
                let n = WIDE.len();
                let k = (self.wide() + if action == "left" { n - 1 } else { 1 }) % n;
                self.col = WIDE[..k].iter().map(|(_, w)| w).sum();
            }
            "left" => self.col = (self.col + COLS - 1) % COLS,
            "right" => self.col = (self.col + 1) % COLS,
            "x" => {
                self.text.pop();
            }
            "back" => return Typed::Cancelled,
            "accept" if wide => match self.wide() {
                0 => self.shift = !self.shift,
                1 => self.put(' '),
                2 => {
                    self.text.pop();
                }
                _ if self.text.trim().is_empty() => {}
                _ => return Typed::Done(self.text.trim().to_string()),
            },
            "accept" => {
                let c = ROWS[self.row].as_bytes()[self.col] as char;
                self.put(self.cased(c));
            }
            _ => {
                if let Some(d) = action.strip_prefix("digit").and_then(|d| d.chars().next()) {
                    self.put(d);
                }
            }
        }
        Typed::Going
    }

    #[cfg(feature = "walk")]
    /// Where the cursor is, for the walker: the row, and which wide key. The letters of a row and
    /// what was typed aren't other screens (the tests below press them).
    pub fn digest(&self) -> String {
        let wide = (self.row == ROWS.len()).then(|| self.wide());
        format!("{}/{wide:?}", self.row)
    }

    /// The dialog: the title, the text so far, the keys.
    pub fn view<'a>(&self, cx: &Cx, title: &str) -> El<'a> {
        let (u, t) = (cx.u, &cx.look);
        let (key, gap, pad) = (92.0 * u, 12.0 * u, 60.0 * u);
        let pitch = key + gap;
        let inner = COLS as f32 * pitch - gap;
        let w = inner + 2.0 * pad;
        let mut l: Vec<El> = vec![at(
            pad,
            50.0 * u,
            txt_w(
                elide(title, 46.0 * u, inner),
                46.0 * u,
                t.text,
                Weight::Semi,
            ),
        )];

        // The text, with the cursor after it, and how much room is left.
        let field_h = 92.0 * u;
        let shown = container(txt(format!("{}|", self.text), 40.0 * u, t.text))
            .width(Length::Fixed(inner))
            .height(field_h)
            .padding([0.0, 28.0 * u])
            .align_y(iced::Alignment::Center);
        l.push(at(
            pad,
            136.0 * u,
            plate(
                cx,
                inner,
                field_h,
                theme::RADIUS_ROW * u,
                Some(shown.into()),
            ),
        ));
        let count = format!("{} / {}", self.text.chars().count(), self.max);
        l.push(at(
            pad + inner - text_width(&count, 26.0 * u) - 28.0 * u,
            136.0 * u + 30.0 * u,
            txt(count, 26.0 * u, t.text_dim),
        ));

        // The focus plate glides from key to key, under the letters.
        let top = 256.0 * u;
        let wide_at = |k: usize| {
            let from: usize = WIDE[..k].iter().map(|(_, w)| w).sum();
            (from as f32 * pitch, WIDE[k].1 as f32 * pitch - gap)
        };
        let (fx, fw) = if self.row == ROWS.len() {
            wide_at(self.wide())
        } else {
            (self.col as f32 * pitch, key)
        };
        let [px, py, pw] = motion::track_n(
            cx.win,
            motion::key(&"keyboard"),
            [fx, self.row as f32 * pitch, fw],
            cx.now,
            motion::FOCUS_MS,
            Ease::OutCubic,
        );
        let radius = theme::RADIUS_ROW * u;
        let mut face = |x: f32, y: f32, w: f32, label: String, size: f32, on: bool, lit: bool| {
            if !on {
                let tint = if lit {
                    with_alpha(t.accent, 0.35 * t.accent.a)
                } else {
                    t.surface
                };
                l.push(at(pad + x, top + y, rect(w, key, radius, tint)));
            }
            (x, y, w, label, size, on)
        };
        let mut faces = Vec::new();
        for (r, keys) in ROWS.iter().enumerate() {
            for (c, ch) in keys.chars().enumerate() {
                let on = (self.row, self.col) == (r, c);
                let (x, y) = (c as f32 * pitch, r as f32 * pitch);
                let label = self.cased(ch).to_string();
                faces.push(face(x, y, key, label, 38.0 * u, on, false));
            }
        }
        for (k, (label, _)) in WIDE.iter().enumerate() {
            let on = self.row == ROWS.len() && self.wide() == k;
            let (x, w) = wide_at(k);
            let y = ROWS.len() as f32 * pitch;
            let lit = k == 0 && self.capital();
            faces.push(face(x, y, w, label.to_string(), 30.0 * u, on, lit));
        }
        l.push(at(
            pad + px,
            top + py,
            rect(pw, key, radius, with_alpha(t.accent, 0.96 * t.accent.a)),
        ));
        for (x, y, w, label, size, on) in faces {
            let ink = if on { t.accent_ink } else { t.text };
            let weight = if on { Weight::Semi } else { Weight::Normal };
            l.push(at(
                pad + x,
                top + y,
                container(txt_w(label, size, ink, weight))
                    .width(w)
                    .height(key)
                    .align_x(iced::alignment::Horizontal::Center)
                    .align_y(iced::alignment::Vertical::Center),
            ));
        }
        let h = top + (ROWS.len() + 1) as f32 * pitch + 110.0 * u;
        l.push(at_br(
            44.0 * u,
            34.0 * u,
            hints(cx, &[("A", "Type"), ("X", "Delete"), ("B", "Cancel")]),
        ));
        dialog(cx, w, h, layers_sized(w, h, l))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(k: &mut Keyboard, keys: &str) -> Typed {
        keys.split(' ').fold(Typed::Going, |_, a| k.nav(a))
    }

    #[test]
    fn types_a_name_with_capitals_where_names_have_them() {
        let mut k = Keyboard::new("", 24);
        // Q, w; down to the wide row: Space; up again: W.
        press(&mut k, "accept right accept");
        assert_eq!(k.text, "Qw");
        press(&mut k, "down down down");
        assert_eq!(k.wide(), 0, "Shift is under the second column");
        press(&mut k, "right accept up up up accept");
        assert_eq!(k.text, "Qw E");
        // Shift turns the case around for one letter.
        press(&mut k, "down down down left accept up up up accept accept");
        assert_eq!(k.text, "Qw EQq");
        press(&mut k, "x x digit7");
        assert_eq!(k.text, "Qw E7");
        assert_eq!(
            press(&mut k, "down down down left accept"),
            Typed::Done("Qw E7".into())
        );
    }

    #[test]
    fn keeps_to_the_limit_and_never_gives_an_empty_name() {
        let mut k = Keyboard::new("abcdef", 4);
        assert_eq!(k.text, "abcd");
        press(&mut k, "accept");
        assert_eq!(k.text, "abcd");
        press(&mut k, "x x x x x");
        assert_eq!(press(&mut k, "up up left accept"), Typed::Going);
        assert_eq!(k.nav("back"), Typed::Cancelled);
    }

    #[test]
    fn every_key_can_be_reached() {
        for row in ROWS {
            assert_eq!(row.len(), COLS);
        }
        assert_eq!(WIDE.iter().map(|(_, w)| w).sum::<usize>(), COLS);
    }
}
