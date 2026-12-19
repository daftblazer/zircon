//! Game icons for `art/icon.png`: a user's file checked against the standard's rule, or the
//! icon found in a Windows launch target's resources (RT_GROUP_ICON and RT_ICON of a PE32 or
//! PE32+ file), decoded and scaled up to the smallest size the standard allows.

use std::path::Path;

use anyhow::{Context, Result, bail};
use novadisc_media::manifest::{ART_ICON, ICON_SIZES, art_file_problem};
use novadisc_media::{Launch, Platform};

/// Smallest side an icon may have; smaller exe icons are scaled up to it.
const MIN_SIDE: u32 = *ICON_SIZES.start();

/// Checks a user's `--icon` file with the checker's rule for `art/icon.png`.
pub fn check_icon_file(file: &Path) -> Result<()> {
    if !file.is_file() {
        bail!("--icon {}: no such file", file.display());
    }
    match art_file_problem(ART_ICON, file) {
        None => Ok(()),
        Some(problem) => bail!("--icon {}: {problem}", file.display()),
    }
}

/// One image of an icon resource.
enum Image {
    /// A complete PNG stream (Vista and later 256 px icons).
    Png(Vec<u8>),
    Rgba {
        side: u32,
        pixels: Vec<u8>,
    },
}

/// The icon taken from an exe: a ready PNG, and the side of the image it came from.
pub struct ExeIcon {
    pub png: Vec<u8>,
    pub source_side: u32,
}

impl ExeIcon {
    /// The image was smaller than the standard allows and was scaled up.
    pub fn scaled(&self) -> bool {
        self.source_side < MIN_SIDE
    }
}

/// The best icon of the exe's first icon group, or `None` when the file has no icon resource
/// (or is not a PE file we can read). Never an error: a missing icon is not a defect.
pub fn exe_icon(exe: &[u8]) -> Option<ExeIcon> {
    let pe = Pe::parse(exe)?;
    let mut candidates = pe.group_icon_entries()?;
    // Largest first (the header's 0 already means 256).
    candidates.sort_by_key(|c| std::cmp::Reverse(c.side));
    for c in candidates {
        let Some(data) = pe.resource(RT_ICON, c.id) else {
            continue;
        };
        match decode_image(data) {
            Some(Image::Png(png)) => {
                if let Some((w, h)) = png_dims(&png)
                    && w == h
                    && ICON_SIZES.contains(&w)
                {
                    return Some(ExeIcon {
                        png,
                        source_side: w,
                    });
                }
            }
            Some(Image::Rgba { side, pixels }) => {
                let (out_side, out) = if side < MIN_SIDE {
                    (MIN_SIDE, resize(&pixels, side, MIN_SIDE))
                } else {
                    (side, pixels)
                };
                if !ICON_SIZES.contains(&out_side) {
                    continue;
                }
                return Some(ExeIcon {
                    png: encode_png(out_side, &out)?,
                    source_side: side,
                });
            }
            None => {}
        }
    }
    None
}

fn png_dims(png: &[u8]) -> Option<(u32, u32)> {
    if png.len() < 24 || png[..8] != *b"\x89PNG\r\n\x1a\n" || png[12..16] != *b"IHDR" {
        return None;
    }
    let be = |i: usize| u32::from_be_bytes(png[i..i + 4].try_into().expect("4 bytes"));
    Some((be(16), be(20)))
}

fn encode_png(side: u32, rgba: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, side, side);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::High);
    let mut w = enc.write_header().ok()?;
    w.write_image_data(rgba).ok()?;
    w.finish().ok()?;
    Some(out)
}

// ---- PE resources ----

const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const SUBDIR: u32 = 0x8000_0000;

fn u16_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u16::from_le_bytes(b.get(i..i.checked_add(2)?)?.try_into().ok()?) as u32)
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

struct Section {
    rva: u32,
    /// Bytes mapped from the file.
    size: u32,
    file_offset: u32,
}

struct Pe<'a> {
    file: &'a [u8],
    sections: Vec<Section>,
    /// File offset of the resource directory.
    rsrc: usize,
}

struct GroupEntry {
    side: u32,
    id: u32,
}

impl<'a> Pe<'a> {
    fn parse(file: &'a [u8]) -> Option<Self> {
        if file.get(..2)? != b"MZ" {
            return None;
        }
        let pe = u32_at(file, 0x3c)? as usize;
        if file.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
            return None;
        }
        let coff = pe + 4;
        let n_sections = u16_at(file, coff + 2)? as usize;
        let opt_size = u16_at(file, coff + 16)? as usize;
        let opt = coff + 20;
        // Data directory 2 (resources) sits after 96 (PE32) or 112 (PE32+) bytes.
        let dirs = opt
            + match u16_at(file, opt)? {
                0x10b => 96,
                0x20b => 112,
                _ => return None,
            };
        let rsrc_rva = u32_at(file, dirs + 2 * 8)?;
        if rsrc_rva == 0 {
            return None;
        }
        let table = opt + opt_size;
        let sections = (0..n_sections)
            .map(|i| {
                let s = table + i * 40;
                // Mapped bytes are the smaller of virtual and raw size.
                Some(Section {
                    rva: u32_at(file, s + 12)?,
                    size: u32_at(file, s + 8)?.max(u32_at(file, s + 16)?),
                    file_offset: u32_at(file, s + 20)?,
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let mut pe = Pe {
            file,
            sections,
            rsrc: 0,
        };
        pe.rsrc = pe.offset(rsrc_rva)?;
        Some(pe)
    }

    fn offset(&self, rva: u32) -> Option<usize> {
        let s = self
            .sections
            .iter()
            .find(|s| rva >= s.rva && rva - s.rva < s.size)?;
        Some((rva - s.rva) as usize + s.file_offset as usize)
    }

    /// Entries of the directory at `dir` (relative to the resource root): (id word, offset
    /// word). Named entries come first and carry the high bit in the id word.
    fn dir(&self, dir: u32) -> Option<Vec<(u32, u32)>> {
        let at = self.rsrc.checked_add(dir as usize)?;
        let n = u16_at(self.file, at + 12)? + u16_at(self.file, at + 14)?;
        (0..n as usize)
            .map(|i| {
                Some((
                    u32_at(self.file, at + 16 + i * 8)?,
                    u32_at(self.file, at + 20 + i * 8)?,
                ))
            })
            .collect()
    }

    /// The data below an entry's offset word, taking the first entry of each sub-directory
    /// (name, then language).
    fn leaf(&self, mut word: u32) -> Option<&'a [u8]> {
        for _ in 0..3 {
            if word & SUBDIR == 0 {
                let at = self.rsrc.checked_add(word as usize)?;
                let off = self.offset(u32_at(self.file, at)?)?;
                let size = u32_at(self.file, at + 4)? as usize;
                return self.file.get(off..off.checked_add(size)?);
            }
            word = self.dir(word & !SUBDIR)?.first()?.1;
        }
        None
    }

    /// Data of resource `kind` with numeric name `id`.
    fn resource(&self, kind: u32, id: u32) -> Option<&'a [u8]> {
        let sub = self.dir(0)?.iter().find(|e| e.0 == kind)?.1;
        let word = self.dir(sub & !SUBDIR)?.iter().find(|e| e.0 == id)?.1;
        self.leaf(word)
    }

    /// The images listed by the first icon group (what Explorer shows for the exe).
    fn group_icon_entries(&self) -> Option<Vec<GroupEntry>> {
        let sub = self.dir(0)?.iter().find(|e| e.0 == RT_GROUP_ICON)?.1;
        let word = self.dir(sub & !SUBDIR)?.first()?.1;
        let g = self.leaf(word)?;
        let n = u16_at(g, 4)? as usize;
        (0..n)
            .map(|i| {
                let e = 6 + i * 14;
                let w = *g.get(e)? as u32;
                Some(GroupEntry {
                    side: if w == 0 { 256 } else { w },
                    id: u16_at(g, e + 12)?,
                })
            })
            .collect()
    }
}

// ---- image decoding ----

fn decode_image(data: &[u8]) -> Option<Image> {
    if data.starts_with(b"\x89PNG") {
        return Some(Image::Png(data.to_vec()));
    }
    decode_dib(data)
}

/// Decodes an icon DIB: a BITMAPINFOHEADER (its height counts the XOR image and the AND mask),
/// the palette, the XOR bitmap, then the 1-bit AND mask. 32-bit images carry their own alpha
/// (the mask is used when every alpha is zero); other depths take transparency from the mask.
fn decode_dib(d: &[u8]) -> Option<Image> {
    let header = u32_at(d, 0)? as usize;
    let w = u32_at(d, 4)? as i32;
    let h2 = u32_at(d, 8)? as i32;
    let bpp = u16_at(d, 14)? as usize;
    let compression = u32_at(d, 16)?;
    if header < 40 || compression != 0 || w <= 0 || h2 / 2 != w {
        return None;
    }
    let side = w as usize;
    let colors = match bpp {
        1..=8 => match u32_at(d, 32)? as usize {
            0 => 1 << bpp,
            n => n.min(1 << bpp),
        },
        24 | 32 => 0,
        _ => return None,
    };
    let palette = d.get(header..header + colors * 4)?;
    let xor_at = header + colors * 4;
    let xor_stride = (side * bpp).div_ceil(32) * 4;
    let and_at = xor_at + xor_stride * side;
    let and_stride = side.div_ceil(32) * 4;
    let xor = d.get(xor_at..and_at)?;
    // A missing mask means fully opaque (some tools drop it for 32-bit images).
    let mask = d.get(and_at..and_at + and_stride * side);

    let mut px = vec![0u8; side * side * 4];
    let mut any_alpha = false;
    for y in 0..side {
        // Rows are stored bottom-up.
        let row = &xor[(side - 1 - y) * xor_stride..][..xor_stride];
        for x in 0..side {
            let (r, g, b, a) = match bpp {
                32 => (row[x * 4 + 2], row[x * 4 + 1], row[x * 4], row[x * 4 + 3]),
                24 => (row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255),
                _ => {
                    let bit = x * bpp;
                    let idx = (row[bit / 8] >> (8 - bpp - bit % 8)) & (((1u16 << bpp) - 1) as u8);
                    let p = palette.get(idx as usize * 4..idx as usize * 4 + 3)?;
                    (p[2], p[1], p[0], 255)
                }
            };
            any_alpha |= a != 0;
            let o = (y * side + x) * 4;
            px[o..o + 4].copy_from_slice(&[r, g, b, a]);
        }
    }
    if bpp != 32 || !any_alpha {
        for y in 0..side {
            for x in 0..side {
                let masked = mask.is_some_and(|m| {
                    (m[(side - 1 - y) * and_stride + x / 8] >> (7 - x % 8)) & 1 == 1
                });
                px[(y * side + x) * 4 + 3] = if masked { 0 } else { 255 };
            }
        }
    }
    Some(Image::Rgba {
        side: side as u32,
        pixels: px,
    })
}

// ---- scaling ----

fn lanczos3(x: f32) -> f32 {
    if x == 0.0 {
        return 1.0;
    }
    if x.abs() >= 3.0 {
        return 0.0;
    }
    let px = std::f32::consts::PI * x;
    3.0 * px.sin() * (px / 3.0).sin() / (px * px)
}

/// Scales a square RGBA image from `from` to `to` px (upscaling) with a Lanczos-3 filter on
/// premultiplied colour, so transparent edges do not bleed dark fringes.
fn resize(src: &[u8], from: u32, to: u32) -> Vec<u8> {
    let (from, to) = (from as usize, to as usize);
    let scale = from as f32 / to as f32;
    // Per output coordinate: first source index and normalised weights.
    let taps: Vec<(usize, Vec<f32>)> = (0..to)
        .map(|o| {
            let centre = (o as f32 + 0.5) * scale - 0.5;
            let first = (centre.floor() as isize - 2).max(0) as usize;
            let last = ((centre.floor() as isize + 3).max(0) as usize).min(from - 1);
            let mut w: Vec<f32> = (first..=last)
                .map(|i| lanczos3(i as f32 - centre))
                .collect();
            let sum: f32 = w.iter().sum();
            w.iter_mut().for_each(|v| *v /= sum);
            (first, w)
        })
        .collect();
    let pre: Vec<f32> = src
        .as_chunks::<4>()
        .0
        .iter()
        .flat_map(|p| {
            let a = p[3] as f32 / 255.0;
            [
                p[0] as f32 * a,
                p[1] as f32 * a,
                p[2] as f32 * a,
                p[3] as f32,
            ]
        })
        .collect();
    // Horizontal pass: `from` rows by `to` columns.
    let mut tmp = vec![0f32; from * to * 4];
    for y in 0..from {
        for (x, (first, w)) in taps.iter().enumerate() {
            for (k, wt) in w.iter().enumerate() {
                for c in 0..4 {
                    tmp[(y * to + x) * 4 + c] += wt * pre[(y * from + first + k) * 4 + c];
                }
            }
        }
    }
    let mut out = vec![0u8; to * to * 4];
    for (y, (first, w)) in taps.iter().enumerate() {
        for x in 0..to {
            let mut acc = [0f32; 4];
            for (k, wt) in w.iter().enumerate() {
                for (c, a) in acc.iter_mut().enumerate() {
                    *a += wt * tmp[((first + k) * to + x) * 4 + c];
                }
            }
            let alpha = acc[3].clamp(0.0, 255.0);
            let o = (y * to + x) * 4;
            for c in 0..3 {
                // Back to straight colour: premultiplied values were scaled by alpha/255.
                let v = if alpha > 0.0 {
                    acc[c] * 255.0 / alpha
                } else {
                    0.0
                };
                out[o + c] = v.round().clamp(0.0, 255.0) as u8;
            }
            out[o + 3] = alpha.round() as u8;
        }
    }
    out
}

// ---- the maker's side ----

/// The one-line report for an icon taken from `exe`.
pub fn describe_exe(exe: &str, icon: &ExeIcon) -> String {
    let mut s = format!("icon: from {exe}, {0}x{0}", icon.source_side.max(MIN_SIDE));
    if icon.scaled() {
        s += &format!(
            " (scaled up from {0}x{0}; pass --icon with a larger PNG for a sharper one)",
            icon.source_side
        );
    }
    s
}

/// The icon of the first Windows launch target (under `game_dir`) that has one, with its exec.
pub fn icon_from_launches(game_dir: &Path, launch: &[Launch]) -> Option<(String, ExeIcon)> {
    launch
        .iter()
        .filter(|l| l.platform == Platform::WindowsX86_64)
        .find_map(|l| {
            let bytes = std::fs::read(game_dir.join(&l.exec)).ok()?;
            Some((l.exec.clone(), exe_icon(&bytes)?))
        })
}

/// Without an `art/icon.png` on the disc in `out`, installs the icon of a Windows launch exe
/// (under `out/game`); returns the one-line note when it did.
pub fn add_exe_fallback(out: &Path, launch: &[Launch]) -> Result<Option<String>> {
    if out.join(ART_ICON).exists() {
        return Ok(None);
    }
    let Some((exec, found)) = icon_from_launches(&out.join("game"), launch) else {
        return Ok(None);
    };
    install(out, &found.png)?;
    Ok(Some(describe_exe(&exec, &found)))
}

/// Writes `out/art/icon.png`.
pub fn install(out: &Path, png: &[u8]) -> Result<()> {
    let dest = out.join(ART_ICON);
    std::fs::create_dir_all(dest.parent().expect("art/ has a parent"))?;
    std::fs::write(&dest, png).with_context(|| dest.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn le16(v: &mut Vec<u8>, x: u32) {
        v.extend((x as u16).to_le_bytes());
    }
    fn le32(v: &mut Vec<u8>, x: u32) {
        v.extend(x.to_le_bytes());
    }

    fn dir(entries: &[(u32, u32)]) -> Vec<u8> {
        let mut d = vec![0u8; 12];
        le16(&mut d, 0);
        le16(&mut d, entries.len() as u32);
        for e in entries {
            le32(&mut d, e.0);
            le32(&mut d, e.1);
        }
        d
    }

    /// A PE32 (or PE32+) with one `.rsrc` section (RVA 0x2000, file offset 0x400) holding an
    /// icon group that names `images` (side, RT_ICON payload), ids 1.. in order.
    fn build_pe(plus: bool, images: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let n = images.len() as u32;
        let mut grp = Vec::new();
        le16(&mut grp, 0);
        le16(&mut grp, 1);
        le16(&mut grp, n);
        for (i, (side, data)) in images.iter().enumerate() {
            let b = if *side >= 256 { 0 } else { *side as u8 };
            grp.extend([b, b, 0, 0]);
            le16(&mut grp, 1);
            le16(&mut grp, 32);
            le32(&mut grp, data.len() as u32);
            le16(&mut grp, i as u32 + 1);
        }
        // Layout: root, icon-name dir, group-name dir, one language dir per resource, data
        // entries, payloads.
        let icons_dir = 0x20;
        let group_dir = icons_dir + 16 + 8 * n;
        let langs = group_dir + 24;
        let entries = langs + 24 * (n + 1);
        let payload = entries + 16 * (n + 1);
        let mut s = dir(&[(3, SUBDIR | icons_dir), (14, SUBDIR | group_dir)]);
        s.resize(icons_dir as usize, 0);
        s.extend(dir(&(0..n)
            .map(|i| (i + 1, SUBDIR | (langs + 24 * i)))
            .collect::<Vec<_>>()));
        s.extend(dir(&[(1, SUBDIR | (langs + 24 * n))]));
        for i in 0..=n {
            s.extend(dir(&[(0x409, entries + 16 * i)]));
        }
        let mut blobs: Vec<&Vec<u8>> = images.iter().map(|i| &i.1).collect();
        blobs.push(&grp);
        let mut at = payload;
        for blob in &blobs {
            le32(&mut s, 0x2000 + at);
            le32(&mut s, blob.len() as u32);
            le32(&mut s, 0);
            le32(&mut s, 0);
            at += blob.len() as u32;
        }
        for blob in &blobs {
            s.extend(blob.iter());
        }

        let opt_size = if plus { 240 } else { 224 };
        let mut f = vec![0u8; 0x80];
        f[..2].copy_from_slice(b"MZ");
        f[0x3c] = 0x80;
        f.extend(b"PE\0\0");
        le16(&mut f, 0x8664);
        le16(&mut f, 1);
        f.extend([0; 12]);
        le16(&mut f, opt_size);
        le16(&mut f, 0x22);
        let opt = f.len();
        le16(&mut f, if plus { 0x20b } else { 0x10b });
        f.resize(opt + opt_size as usize, 0);
        let dirs = opt + if plus { 112 } else { 96 };
        f[dirs + 16..dirs + 20].copy_from_slice(&0x2000u32.to_le_bytes());
        f[dirs + 20..dirs + 24].copy_from_slice(&(s.len() as u32).to_le_bytes());
        let mut sec = b".rsrc\0\0\0".to_vec();
        le32(&mut sec, s.len() as u32);
        le32(&mut sec, 0x2000);
        le32(&mut sec, s.len() as u32);
        le32(&mut sec, 0x400);
        sec.extend([0; 16]);
        f.extend(sec);
        f.resize(0x400, 0);
        f.extend(s);
        f
    }

    /// A 32-bit DIB image, every pixel `bgra`, with an all-zero AND mask.
    fn dib32(side: u32, bgra: [u8; 4]) -> Vec<u8> {
        let mut d = Vec::new();
        for v in [40, side, side * 2, 1 | (32 << 16), 0, 0, 0, 0, 0, 0] {
            le32(&mut d, v);
        }
        for _ in 0..side * side {
            d.extend(bgra);
        }
        d.extend(vec![0u8; (side.div_ceil(32) * 4 * side) as usize]);
        d
    }

    /// A 4 or 8 bit DIB: index 1 (red) in the left half, index 0 (blue) in the right; the
    /// last column is transparent in the AND mask.
    fn dib_paletted(side: u32, bpp: u32) -> Vec<u8> {
        let mut d = Vec::new();
        for v in [40, side, side * 2, 1 | (bpp << 16), 0, 0, 0, 0, 1 << bpp, 0] {
            le32(&mut d, v);
        }
        for i in 0..1u32 << bpp {
            d.extend(match i {
                0 => [255, 0, 0, 0], // blue (BGRA)
                1 => [0, 0, 255, 0], // red
                _ => [0; 4],
            });
        }
        let stride = (side * bpp).div_ceil(32) * 4;
        for _ in 0..side {
            let mut row = vec![0u8; stride as usize];
            for x in 0..side {
                let bit = x * bpp;
                row[(bit / 8) as usize] |= u8::from(x < side / 2) << (8 - bpp - bit % 8);
            }
            d.extend(row);
        }
        let and_stride = (side.div_ceil(32) * 4) as usize;
        for _ in 0..side {
            let mut row = vec![0u8; and_stride];
            let x = side - 1;
            row[(x / 8) as usize] |= 1 << (7 - x % 8);
            d.extend(row);
        }
        d
    }

    fn png_rect(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let mut wr = e.write_header().unwrap();
        wr.write_image_data(&vec![200; (w * h * 4) as usize])
            .unwrap();
        wr.finish().unwrap();
        out
    }

    fn decode(png: &[u8]) -> (u32, Vec<u8>) {
        let mut r = png::Decoder::new(std::io::Cursor::new(png))
            .read_info()
            .unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        let info = r.next_frame(&mut buf).unwrap();
        (info.width, buf)
    }

    #[test]
    fn png_entry_is_copied_as_is() {
        let png = png_rect(256, 256);
        let exe = build_pe(
            false,
            &[(32, dib32(32, [1, 2, 3, 255])), (256, png.clone())],
        );
        let icon = exe_icon(&exe).unwrap();
        assert_eq!(icon.png, png);
        assert_eq!(icon.source_side, 256);
        assert!(!icon.scaled());
        assert_eq!(describe_exe("G.exe", &icon), "icon: from G.exe, 256x256");
    }

    #[test]
    fn dib32_uses_its_alpha_and_scales_up() {
        let exe = build_pe(true, &[(32, dib32(32, [10, 20, 30, 128]))]);
        let icon = exe_icon(&exe).unwrap();
        assert!(icon.scaled());
        assert!(describe_exe("G.exe", &icon).contains("--icon"));
        let (w, px) = decode(&icon.png);
        assert_eq!(w, 256);
        let mid = (128 * 256 + 128) * 4;
        assert_eq!(&px[mid..mid + 4], &[30, 20, 10, 128]);
    }

    #[test]
    fn paletted_dibs_take_transparency_from_the_and_mask() {
        for bpp in [4, 8] {
            let exe = build_pe(false, &[(32, dib_paletted(32, bpp))]);
            let (w, px) = decode(&exe_icon(&exe).unwrap().png);
            assert_eq!(w, 256);
            let at = |x: usize, y: usize| px[(y * 256 + x) * 4..][..4].to_vec();
            assert_eq!(at(20, 128), [255, 0, 0, 255], "{bpp} bpp");
            assert_eq!(at(180, 128), [0, 0, 255, 255], "{bpp} bpp");
            assert_eq!(at(255, 128)[3], 0, "{bpp} bpp");
        }
    }

    #[test]
    fn picks_the_largest_image() {
        let exe = build_pe(
            false,
            &[
                (16, dib32(16, [0, 0, 0, 255])),
                (48, dib32(48, [0, 0, 255, 255])),
                (32, dib32(32, [0, 255, 0, 255])),
            ],
        );
        let icon = exe_icon(&exe).unwrap();
        assert_eq!(icon.source_side, 48);
        let (_, px) = decode(&icon.png);
        assert_eq!(&px[..4], &[255, 0, 0, 255]);
    }

    #[test]
    fn kit_icon_wins_over_the_exe_fallback() {
        let launch = vec![Launch {
            platform: Platform::WindowsX86_64,
            exec: "g.exe".into(),
            args: Vec::new(),
            registry: None,
            protocol: None,
        }];
        let disc = |kit_icon: Option<&[u8]>| {
            let dir = tempfile::tempdir().unwrap();
            std::fs::create_dir_all(dir.path().join("game")).unwrap();
            std::fs::write(
                dir.path().join("game/g.exe"),
                build_pe(false, &[(256, png_rect(256, 256))]),
            )
            .unwrap();
            if let Some(b) = kit_icon {
                install(dir.path(), b).unwrap();
            }
            dir
        };
        let none = disc(None);
        let note = add_exe_fallback(none.path(), &launch).unwrap();
        assert_eq!(note.as_deref(), Some("icon: from g.exe, 256x256"));
        assert_eq!(
            std::fs::read(none.path().join(ART_ICON)).unwrap(),
            png_rect(256, 256)
        );
        let kit = disc(Some(b"kit icon"));
        assert_eq!(add_exe_fallback(kit.path(), &launch).unwrap(), None);
        assert_eq!(
            std::fs::read(kit.path().join(ART_ICON)).unwrap(),
            b"kit icon"
        );
    }

    #[test]
    fn no_resources_means_no_icon() {
        assert!(exe_icon(b"not an exe").is_none());
        let mut exe = build_pe(false, &[(32, dib32(32, [0; 4]))]);
        // Zero the resource data directory entry.
        let pe = exe.windows(4).position(|w| w == b"PE\0\0").unwrap();
        let at = pe + 4 + 20 + 96 + 16;
        exe[at..at + 8].fill(0);
        assert!(exe_icon(&exe).is_none());
    }

    #[test]
    fn icon_flag_validation_names_the_rule() {
        let dir = tempfile::tempdir().unwrap();
        let write = |name: &str, bytes: &[u8]| {
            let p = dir.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        };
        assert!(check_icon_file(&write("ok.png", &png_rect(256, 256))).is_ok());
        let err = check_icon_file(&write("small.png", &png_rect(64, 64))).unwrap_err();
        assert!(err.to_string().contains("256 to 1024"), "{err}");
        let err = check_icon_file(&write("wide.png", &png_rect(300, 256))).unwrap_err();
        assert!(err.to_string().contains("square"), "{err}");
        let err = check_icon_file(&write("x.png", b"not a png at all, no")).unwrap_err();
        assert!(err.to_string().contains("not a PNG"), "{err}");
        assert!(check_icon_file(&dir.path().join("missing.png")).is_err());
    }
}
