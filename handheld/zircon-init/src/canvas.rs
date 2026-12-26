//! A picture in the way the device is held (1920x1080), and the test picture.

use font8x8::UnicodeFonts;

pub const W: usize = 1920;
pub const H: usize = 1080;

pub struct Canvas {
    pub px: Vec<u32>,
}

impl Canvas {
    pub fn new() -> Canvas {
        Canvas { px: vec![0; W * H] }
    }

    pub fn rect(&mut self, x: usize, y: usize, w: usize, h: usize, rgb: u32) {
        for row in y..(y + h).min(H) {
            self.px[row * W + x.min(W)..row * W + (x + w).min(W)].fill(rgb);
        }
    }

    pub fn text(&mut self, x: usize, y: usize, scale: usize, rgb: u32, s: &str) {
        for (i, ch) in s.chars().enumerate() {
            let glyph = font8x8::BASIC_FONTS.get(ch).unwrap_or([0; 8]);
            for (gy, bits) in glyph.iter().enumerate() {
                for gx in (0..8).filter(|gx| bits >> gx & 1 == 1) {
                    self.rect(x + (i * 8 + gx) * scale, y + gy * scale, scale, scale, rgb);
                }
            }
        }
    }

    /// Writes the picture for the panel, which is portrait with its left side up: 1080 wide, 1920 high,
    /// `pitch` pixels from row to row.
    pub fn turn_into(&self, out: &mut [u32], pitch: usize) {
        for (row, line) in out.chunks_mut(pitch).take(W).enumerate() {
            let x = W - 1 - row;
            for (y, p) in line[..H].iter_mut().enumerate() {
                *p = self.px[y * W + x];
            }
        }
    }
}

/// Colours by name, a grey ramp, a one-pixel frame at the very edge and a mark in each corner:
/// wrong turning, swapped colours and a cut-off edge all show at a glance.
pub fn test_picture(c: &mut Canvas, lines: &[String]) {
    const BARS: [(&str, u32); 8] = [
        ("WHITE", 0xffffff),
        ("YELLOW", 0xffff00),
        ("CYAN", 0x00ffff),
        ("GREEN", 0x00ff00),
        ("MAGENTA", 0xff00ff),
        ("RED", 0xff0000),
        ("BLUE", 0x0000ff),
        ("BLACK", 0x000000),
    ];
    c.rect(0, 0, W, H, 0x101018);
    c.text(100, 60, 12, 0xffffff, "ZIRCON");
    c.text(640, 84, 5, 0xa0a0b0, "this line is at the top");
    for (i, (name, rgb)) in BARS.iter().enumerate() {
        let x = 100 + i * 215;
        c.rect(x, 200, 215, 240, *rgb);
        c.text(x + 8, 450, 3, 0xffffff, name);
    }
    for i in 0..256 {
        let g = i as u32;
        c.rect(100 + i * 1720 / 256, 500, 7, 60, g << 16 | g << 8 | g);
    }
    for (i, l) in lines.iter().enumerate() {
        c.text(100, 610 + i * 44, 4, 0xffffff, l);
    }
    for (x, y, w, h) in [(0, 0, W, 1), (0, H - 1, W, 1), (0, 0, 1, H), (W - 1, 0, 1, H)] {
        c.rect(x, y, w, h, 0xffffff);
    }
    for (x, y, rgb) in [(10, 10, 0xff0000), (W - 50, 10, 0x00ff00), (10, H - 50, 0x0000ff), (W - 50, H - 50, 0xffff00)] {
        c.rect(x, y, 40, 40, rgb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panels_left_side_is_the_top() {
        let mut c = Canvas::new();
        c.px[0] = 1; // top left
        c.px[W - 1] = 2; // top right
        c.px[(H - 1) * W] = 3; // bottom left
        let pitch = H + 8;
        let mut out = vec![0; pitch * W];
        c.turn_into(&mut out, pitch);
        assert_eq!(out[(W - 1) * pitch], 1); // the panel's bottom left
        assert_eq!(out[0], 2); // its top left
        assert_eq!(out[(W - 1) * pitch + H - 1], 3); // its bottom right
    }

    #[test]
    fn long_text_stays_inside() {
        let mut c = Canvas::new();
        test_picture(&mut c, &vec!["x".repeat(500); 20]);
    }
}
