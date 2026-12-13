//! Pictures from disc and card (title art, disc labels, save icons). They are decoded and shrunk
//! off the UI thread (a label is a 2835 px picture), then handed to iced ready to draw.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::widget::image::Handle;

#[derive(Debug, Clone)]
enum Entry {
    Pending,
    Ready(Handle),
    Failed,
}

#[derive(Default)]
pub struct Images {
    map: HashMap<PathBuf, Entry>,
}

/// The longest side the pictures are kept at: enough for a 4K screen's biggest use.
pub const LABEL_PX: u32 = 768;
pub const ART_PX: u32 = 1400;
pub const ICON_PX: u32 = 192;

/// A decoded picture: its size and RGBA pixels.
pub type Decoded = (u32, u32, Vec<u8>);

/// Decodes `path` and shrinks it to at most `max` px on its longest side.
pub fn decode(path: &Path, max: u32) -> Option<Decoded> {
    let img = image::open(path).ok()?;
    let img = if img.width().max(img.height()) > max {
        img.resize(max, max, image::imageops::FilterType::Triangle)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Some((rgba.width(), rgba.height(), rgba.into_raw()))
}

/// A disc label: decoded, shrunk to `LABEL_PX` and cut to a disc.
pub fn decode_label(path: &Path) -> Option<Decoded> {
    let (w, h, px) = decode(path, LABEL_PX)?;
    let mut img = image::RgbaImage::from_raw(w, h, px)?;
    circle_crop(&mut img);
    Some((w, h, img.into_raw()))
}

/// Cuts a disc label out of its square: the pixels outside the inscribed circle go transparent
/// (antialiased edge). Done in the pixels, not by the image widget's border radius, which the
/// software renderer ignores.
fn circle_crop(img: &mut image::RgbaImage) {
    let (w, h) = img.dimensions();
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let r = cx.min(cy);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
        let a = (r - d + 0.5).clamp(0.0, 1.0);
        p.0[3] = (p.0[3] as f32 * a).round() as u8;
    }
}

/// The key a label's blurred ground is kept under (not a real path).
pub fn blur_key(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push("#blurred");
    PathBuf::from(s)
}

/// The art behind a disc's screens: the label shrunk hard, blurred and darkened once when it is
/// loaded, cut to the screen's shape; the GPU upscales it, which is half of the blur.
pub fn decode_blurred(path: &Path) -> Option<Decoded> {
    let img = image::open(path).ok()?;
    // A 16:9 piece of the middle, 112 px wide.
    let (w, h) = (img.width(), img.height());
    let (cw, ch) = if w * 9 > h * 16 {
        (h * 16 / 9, h)
    } else {
        (w, w * 9 / 16)
    };
    let crop = img.crop_imm((w - cw) / 2, (h - ch) / 2, cw.max(1), ch.max(1));
    let small = crop
        .resize_exact(112, 63, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let mut blurred = image::imageops::blur(&small, 2.5);
    // Darker and a little more colourful, as the mockups' ground is.
    for p in blurred.pixels_mut() {
        let lum = 0.299 * p.0[0] as f32 + 0.587 * p.0[1] as f32 + 0.114 * p.0[2] as f32;
        for c in &mut p.0[..3] {
            let v = lum + (*c as f32 - lum) * 1.2;
            *c = (v * 0.6).clamp(0.0, 255.0) as u8;
        }
    }
    Some((blurred.width(), blurred.height(), blurred.into_raw()))
}

/// The key a backdrop's soft ground is kept under (not a real path).
pub fn backdrop_key(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push("#soft");
    PathBuf::from(s)
}

/// The width a backdrop is shrunk to before it is blurred. Not smaller: stretched six times
/// (640 px on a 4K screen) the picture's rows showed as lines on a TV.
const BACKDROP_PX: u32 = 1920;
/// The blur of the design's soft ground: 14 px on a 1280 px wide picture, as a share of the width.
const BACKDROP_BLUR: f32 = 14.0 / 1280.0;
/// How much of its brightness the soft ground keeps (the design's mock-up value).
const BACKDROP_DIM: f32 = 0.55;

/// A disc's backdrop as the ground of a screen: shrunk first (the file is a 4K picture), lightly
/// blurred and dimmed.
pub fn decode_backdrop(path: &Path) -> Option<Decoded> {
    let img = image::open(path).ok()?;
    let small = img
        .resize(
            BACKDROP_PX,
            BACKDROP_PX,
            image::imageops::FilterType::Triangle,
        )
        .to_rgba8();
    let mut soft = image::imageops::fast_blur(&small, BACKDROP_BLUR * small.width() as f32);
    // Dimmed with a little noise (under one step): a smooth dark picture bands in 8 bits.
    let mut seed = 0x9e37_79b9_u32;
    for p in soft.pixels_mut() {
        for c in &mut p.0[..3] {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let noise = (seed >> 8) as f32 / (1 << 24) as f32 - 0.5;
            *c = (*c as f32 * BACKDROP_DIM + noise).round().clamp(0.0, 255.0) as u8;
        }
        p.0[3] = 255;
    }
    Some((soft.width(), soft.height(), soft.into_raw()))
}

impl Images {
    /// The soft ground of the backdrop at `path`, once it is ready.
    pub fn soft(&self, path: &Path) -> Option<Handle> {
        self.get(&backdrop_key(path))
    }

    /// The blurred ground of the label at `path`, once it is ready.
    pub fn blurred(&self, path: &Path) -> Option<Handle> {
        self.get(&blur_key(path))
    }

    /// The picture, once it is decoded.
    pub fn get(&self, path: &Path) -> Option<Handle> {
        match self.map.get(path) {
            Some(Entry::Ready(h)) => Some(h.clone()),
            _ => None,
        }
    }

    /// Marks `path` as wanted; true when it wasn't known yet (the caller starts decoding it).
    pub fn want(&mut self, path: &Path) -> bool {
        if self.map.contains_key(path) {
            return false;
        }
        self.map.insert(path.to_path_buf(), Entry::Pending);
        true
    }

    pub fn finish(&mut self, path: &Path, decoded: Option<Decoded>) {
        let e = match decoded {
            Some((w, h, px)) => Entry::Ready(Handle::from_rgba(w, h, px)),
            None => Entry::Failed,
        };
        self.map.insert(path.to_path_buf(), e);
    }

    #[cfg(any(test, feature = "walk"))]
    pub fn pending_paths(&self) -> Vec<PathBuf> {
        self.map
            .iter()
            .filter(|(_, e)| matches!(e, Entry::Pending))
            .map(|(p, _)| p.clone())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_picture_fails_quietly() {
        let mut i = Images::default();
        assert!(i.want(Path::new("/nonexistent.png")));
        assert!(!i.want(Path::new("/nonexistent.png")));
        i.finish(
            Path::new("/nonexistent.png"),
            decode(Path::new("/nonexistent.png"), 64),
        );
        assert!(i.get(Path::new("/nonexistent.png")).is_none());
        assert!(i.pending_paths().is_empty());
    }

    #[test]
    fn pictures_shrink_to_the_limit() {
        let dir = std::env::temp_dir().join(format!("zircon-ui-img-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.png");
        image::RgbaImage::from_pixel(400, 200, image::Rgba([10, 20, 30, 255]))
            .save(&p)
            .unwrap();
        let (w, h, px) = decode(&p, 100).unwrap();
        assert_eq!((w, h), (100, 50));
        assert_eq!(px.len(), (w * h * 4) as usize);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
