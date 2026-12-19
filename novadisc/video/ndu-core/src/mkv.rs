//! Just enough Matroska to list a file's tracks: the `CodecID` of each `TrackEntry`, read from the
//! `Tracks` element at the start of the `Segment`. No decoding, no external tools.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

const EBML: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const TRACKS: u32 = 0x1654_AE6B;
const TRACK_ENTRY: u32 = 0xAE;
const CODEC_ID: u32 = 0x86;
const CLUSTER: u32 = 0x1F43_B675;
/// Tracks are a few KB; anything bigger isn't a sane file.
const MAX_TRACKS: u64 = 1 << 20;

/// The `CodecID`s of a Matroska file's tracks, in track order.
pub fn codec_ids(path: &Path) -> io::Result<Vec<String>> {
    let mut r = BufReader::new(File::open(path)?);
    let (id, size) = header(&mut r)?;
    if id != EBML {
        return Err(bad("not a Matroska file"));
    }
    skip(&mut r, size)?;
    let (id, _) = header(&mut r)?;
    if id != SEGMENT {
        return Err(bad("no Segment"));
    }
    // The Segment's children, until Tracks (which muxers put before the first Cluster).
    loop {
        let (id, size) = header(&mut r)?;
        match id {
            TRACKS => {
                let size = size
                    .filter(|s| *s <= MAX_TRACKS)
                    .ok_or_else(|| bad("bad Tracks size"))?;
                let mut buf = vec![0; size as usize];
                r.read_exact(&mut buf)?;
                return tracks(&buf);
            }
            CLUSTER => return Err(bad("no Tracks before the first Cluster")),
            _ => skip(&mut r, size)?,
        }
    }
}

fn tracks(mut buf: &[u8]) -> io::Result<Vec<String>> {
    let mut out = Vec::new();
    while !buf.is_empty() {
        let (id, body, rest) = child(buf)?;
        if id == TRACK_ENTRY {
            let mut entry = body;
            while !entry.is_empty() {
                let (id, body, rest) = child(entry)?;
                if id == CODEC_ID {
                    let s = String::from_utf8_lossy(body);
                    out.push(s.trim_end_matches('\0').to_string());
                }
                entry = rest;
            }
        }
        buf = rest;
    }
    Ok(out)
}

/// One element in a buffer: (id, body, what follows).
fn child(buf: &[u8]) -> io::Result<(u32, &[u8], &[u8])> {
    let mut c = io::Cursor::new(buf);
    let (id, size) = header(&mut c)?;
    let start = c.position() as usize;
    let size = size.ok_or_else(|| bad("unknown size inside Tracks"))? as usize;
    let end = start
        .checked_add(size)
        .filter(|e| *e <= buf.len())
        .ok_or_else(|| bad("element runs past its parent"))?;
    Ok((id, &buf[start..end], &buf[end..]))
}

/// An element's id (marker bits kept, as the spec writes ids) and size (`None`: unknown).
fn header(r: &mut impl Read) -> io::Result<(u32, Option<u64>)> {
    let (id, _) = vint(r, 4)?;
    let (raw, len) = vint(r, 8)?;
    let marker = 1u64 << (7 * len);
    let size = raw & (marker - 1);
    // All value bits set means "unknown size" (live streams, some muxers' Segment).
    Ok((id as u32, (size != marker - 1).then_some(size)))
}

/// A variable-length integer with its marker bit still set, and its length in bytes.
fn vint(r: &mut impl Read, max: u32) -> io::Result<(u64, u32)> {
    let mut b = [0u8; 1];
    r.read_exact(&mut b)?;
    let len = b[0].leading_zeros() + 1;
    if len > max {
        return Err(bad("bad element header"));
    }
    let mut v = b[0] as u64;
    for _ in 1..len {
        r.read_exact(&mut b)?;
        v = (v << 8) | b[0] as u64;
    }
    Ok((v, len))
}

fn skip<R: Read + Seek>(r: &mut R, size: Option<u64>) -> io::Result<()> {
    let size = size.ok_or_else(|| bad("unknown size before Tracks"))?;
    r.seek(SeekFrom::Current(size as i64)).map(|_| ())
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An element with a 1-byte size.
    fn el(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut v = id.to_vec();
        v.push(0x80 | body.len() as u8);
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn reads_codec_ids() {
        let entry = |codec: &str| {
            el(
                &[0xAE],
                &[el(&[0x83], &[1]), el(&[0x86], codec.as_bytes())].concat(),
            )
        };
        let tracks = el(
            &[0x16, 0x54, 0xAE, 0x6B],
            &[entry("V_AV1"), entry("A_OPUS\0")].concat(),
        );
        let mut file = el(&[0x1A, 0x45, 0xDF, 0xA3], &el(&[0x42, 0x82], b"matroska"));
        // A Segment of unknown size (8-byte size, all ones), a SeekHead to skip, then Tracks.
        file.extend_from_slice(&[
            0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        ]);
        file.extend(el(&[0x11, 0x4D, 0x9B, 0x74], &[0; 10]));
        file.extend(tracks);
        file.extend(el(&[0x1F, 0x43, 0xB6, 0x75], &[0; 4]));
        let dir = std::env::temp_dir().join(format!("ndu-mkv-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.mkv");
        std::fs::write(&path, &file).unwrap();
        assert_eq!(codec_ids(&path).unwrap(), ["V_AV1", "A_OPUS"]);
        std::fs::write(&path, b"not matroska at all").unwrap();
        assert!(codec_ids(&path).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
