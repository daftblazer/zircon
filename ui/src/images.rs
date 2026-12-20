//! Pictures from disc and card (title art, disc labels, save icons). They are decoded and shrunk
//! off the UI thread (a label is a 2835 px picture), then handed to iced ready to draw.
//!
//! A disc's pictures are big files on a slow drive (a 4K backdrop is over 30 MB), so each file is
//! read once whatever is made of it, and what is made is kept, shrunk, in Zircon's cache: the
//! next time the disc goes in its screen needs no reads from it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use iced::widget::image::Handle;
use image::DynamicImage;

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
    Some(shrunk(&image::open(path).ok()?, max))
}

fn shrunk(img: &DynamicImage, max: u32) -> Decoded {
    let rgba = if img.width().max(img.height()) > max {
        img.resize(max, max, image::imageops::FilterType::Triangle)
            .to_rgba8()
    } else {
        img.to_rgba8()
    };
    (rgba.width(), rgba.height(), rgba.into_raw())
}

/// A disc label: decoded, shrunk to `LABEL_PX` and cut to a disc.
#[cfg(feature = "walk")]
pub fn decode_label(path: &Path) -> Option<Decoded> {
    label(&image::open(path).ok()?)
}

fn label(img: &DynamicImage) -> Option<Decoded> {
    let (w, h, px) = shrunk(img, LABEL_PX);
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
#[cfg(feature = "walk")]
pub fn decode_blurred(path: &Path) -> Option<Decoded> {
    Some(blurred(&image::open(path).ok()?))
}

fn blurred(img: &DynamicImage) -> Decoded {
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
    (blurred.width(), blurred.height(), blurred.into_raw())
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
#[cfg(feature = "walk")]
pub fn decode_backdrop(path: &Path) -> Option<Decoded> {
    Some(backdrop(&image::open(path).ok()?))
}

fn backdrop(img: &DynamicImage) -> Decoded {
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
    (soft.width(), soft.height(), soft.into_raw())
}

/// What is made of a picture file.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// The picture, shrunk to at most this many px.
    Plain(u32),
    /// A disc label, cut to a disc.
    Label,
    /// A label's blurred ground.
    Blurred,
    /// A backdrop's soft ground.
    Backdrop,
}

impl Kind {
    /// The key the result is kept under.
    pub fn key(self, path: &Path) -> PathBuf {
        match self {
            Kind::Plain(_) | Kind::Label => path.to_path_buf(),
            Kind::Blurred => blur_key(path),
            Kind::Backdrop => backdrop_key(path),
        }
    }

    fn tag(self) -> String {
        match self {
            Kind::Plain(max) => format!("plain{max}"),
            Kind::Label => format!("label{LABEL_PX}"),
            Kind::Blurred => "blurred".into(),
            Kind::Backdrop => format!("soft{BACKDROP_PX}"),
        }
    }

    fn make(self, img: &DynamicImage) -> Option<Decoded> {
        match self {
            Kind::Plain(max) => Some(shrunk(img, max)),
            Kind::Label => label(img),
            Kind::Blurred => Some(blurred(img)),
            Kind::Backdrop => Some(backdrop(img)),
        }
    }
}

/// Bumped when what a [`Kind`] makes changes, so older cached pictures are not used.
const CACHE_VERSION: u32 = 1;
/// How many cached pictures are kept (a disc has three or four): the oldest go first.
const CACHE_KEEP: usize = 96;

/// Makes `kinds` of the picture at `path`: from the cache where they are there, else from one
/// read of the file (the made pictures then go into the cache). Blocking: run it off the UI
/// thread.
pub fn make(path: &Path, kinds: &[Kind]) -> Vec<(PathBuf, Option<Decoded>)> {
    make_in(cache_root().as_deref(), path, kinds)
}

fn make_in(cache: Option<&Path>, path: &Path, kinds: &[Kind]) -> Vec<(PathBuf, Option<Decoded>)> {
    let mut out = Vec::new();
    let mut missing = Vec::new();
    for &k in kinds {
        let file = cache.and_then(|c| cache_file(c, path, k));
        match file.as_deref().and_then(read_cached) {
            Some(d) => out.push((k.key(path), Some(d))),
            None => missing.push((k, file)),
        }
    }
    if missing.is_empty() {
        return out;
    }
    let img = image::open(path).ok();
    for (k, file) in missing {
        let d = img.as_ref().and_then(|i| k.make(i));
        if let (Some(d), Some(f)) = (&d, &file) {
            write_cached(f, d);
        }
        out.push((k.key(path), d));
    }
    if let Some(c) = cache {
        prune(c);
    }
    out
}

fn cache_root() -> Option<PathBuf> {
    let dir = zircon_launch::dirs::cache_dir().join("ui-art");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// The cache file of `kind` made of `path`: named by the file's name, size and time (a disc's
/// files never change, and the place a disc is mounted at does), not by its contents, which
/// would mean reading it.
fn cache_file(cache: &Path, path: &Path, kind: Kind) -> Option<PathBuf> {
    let m = std::fs::metadata(path).ok()?;
    let time = m
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_nanos();
    // FNV-1a: the same name in every build (the std hasher may change between Rust versions).
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let name = path.file_name()?.to_string_lossy();
    let key = format!("{name}|{}|{time}|{}|{CACHE_VERSION}", m.len(), kind.tag());
    for b in key.bytes() {
        h = (h ^ b as u64).wrapping_mul(0x0100_0000_01b3);
    }
    Some(cache.join(format!("{h:016x}.png")))
}

fn read_cached(file: &Path) -> Option<Decoded> {
    let img = image::open(file).ok()?.to_rgba8();
    Some((img.width(), img.height(), img.into_raw()))
}

fn write_cached(file: &Path, (w, h, px): &Decoded) {
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let tmp = file.with_extension("part");
    let ok = std::fs::File::create(&tmp).ok().is_some_and(|f| {
        PngEncoder::new_with_quality(
            std::io::BufWriter::new(f),
            CompressionType::Fast,
            FilterType::Adaptive,
        )
        .write_image(px, *w, *h, image::ExtendedColorType::Rgba8)
        .is_ok()
    });
    if !ok || std::fs::rename(&tmp, file).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// Keeps the newest `CACHE_KEEP` cached pictures.
fn prune(cache: &Path) {
    let Ok(rd) = std::fs::read_dir(cache) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= CACHE_KEEP {
        return;
    }
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    for (_, p) in files.drain(CACHE_KEEP..) {
        let _ = std::fs::remove_file(p);
    }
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

    /// Whether `key` was asked for and isn't decoded yet.
    pub fn pending(&self, key: &Path) -> bool {
        matches!(self.map.get(key), Some(Entry::Pending))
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

    #[test]
    fn made_pictures_come_back_from_the_cache() {
        let dir = std::env::temp_dir().join(format!("zircon-ui-cache-{}", std::process::id()));
        let cache = dir.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        let p = dir.join("label.png");
        image::RgbaImage::from_pixel(1000, 1000, image::Rgba([200, 20, 30, 255]))
            .save(&p)
            .unwrap();
        let kinds = [Kind::Blurred, Kind::Label];
        let first = make_in(Some(&cache), &p, &kinds);
        assert_eq!(first.len(), 2);
        assert_eq!(first[0].0, blur_key(&p));
        assert_eq!(first[1].0, p);
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 2);
        // The source is gone: both come from the cache, the same pixels.
        let moved = dir.join("moved.png");
        std::fs::rename(&p, &moved).unwrap();
        assert!(
            make_in(Some(&cache), &p, &kinds)
                .iter()
                .all(|(_, d)| d.is_none())
        );
        std::fs::rename(&moved, &p).unwrap();
        let again = make_in(Some(&cache), &p, &kinds);
        for ((ka, a), (kb, b)) in first.iter().zip(&again) {
            assert_eq!(ka, kb);
            assert_eq!(a, b);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
