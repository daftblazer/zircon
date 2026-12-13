//! `.hpkg` files: one update package with its signer's key and signature inside the one file
//! (layout in `docs/repository-format.md`, "Package files").
//!
//! ```text
//! magic        8 bytes   "HPKG\0\0\0\1"
//! header_len   4 bytes   little endian
//! header       TOML      kind, id, version, arch, signer, requires, payload_size
//! payload      payload_size bytes (an uncompressed tar of one folder, or an OCI archive)
//! key          57 bytes  the signer's minisign public key, base64, and "\n"
//! signature    S bytes   a minisign signature file (text) over everything above
//! signature_len 4 bytes  S, little endian
//! ```
//!
//! Reading the header and the key takes three small reads, so a folder of packages is listed
//! without reading their payloads; the signature is checked in one streaming pass.

use std::io::{BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use minisign_verify::Signature;
use serde::{Deserialize, Serialize};

use crate::{KINDS, Key, Requirement};
use zircon_launch::version::is_dotted;

/// The file extension of update packages.
pub const EXTENSION: &str = "hpkg";
/// The first eight bytes of every package: a name and the layout's version.
pub const MAGIC: &[u8; 8] = b"HPKG\0\0\0\x01";
/// A header is a few lines; anything larger isn't one.
const MAX_HEADER: u32 = 64 << 10;
/// A minisign signature file is under 400 bytes.
const MAX_SIGNATURE: u32 = 4 << 10;
/// The public key line: 42 bytes in base64 (56 characters) and a newline.
pub const KEY_LINE: usize = 57;
/// Read size of the verifying pass.
const CHUNK: usize = 1 << 20;

/// What a package says about itself (the TOML header).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    /// `theme`, `shell` or `system`.
    pub kind: String,
    pub id: String,
    /// Dotted numbers.
    pub version: String,
    /// `x86_64`, `aarch64`, or `any` (themes).
    pub arch: String,
    /// Who made it, as shown in "Trust updates from ...".
    pub signer: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    /// Length of the payload that follows the header.
    pub payload_size: u64,
}

impl Header {
    fn check(&self) -> Result<(), String> {
        let bad = |what: &str| Err(what.to_string());
        if !KINDS.contains(&self.kind.as_str()) {
            return bad(&format!("unknown kind \"{}\"", self.kind));
        }
        if !zircon_launch::ids::is_valid_id(&self.id) {
            return bad("invalid id");
        }
        if !is_dotted(&self.version) {
            return bad("the version must be dotted numbers");
        }
        if self.arch.is_empty()
            || self.arch.len() > 16
            || !self
                .arch
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return bad("invalid arch");
        }
        let signer = self.signer.trim();
        if signer.is_empty() || signer.chars().count() > 64 || signer.chars().any(char::is_control)
        {
            return bad("the signer's name must be 1 to 64 characters");
        }
        for r in &self.requires {
            if Requirement::parse(r).is_none() {
                return bad(&format!("bad requires \"{r}\""));
            }
        }
        Ok(())
    }
}

/// A package file as listed: its header and key, not yet verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub kind: String,
    pub id: String,
    pub version: String,
    pub arch: String,
    pub signer: String,
    pub requires: Vec<String>,
    /// The key the file says signed it (trusted or not: that is decided elsewhere).
    pub key: Key,
    /// The whole file's size.
    pub size: u64,
    pub file: PathBuf,
    payload_offset: u64,
    payload_len: u64,
    /// Where the signed part ends and the signature begins.
    signed_len: u64,
    signature: String,
}

impl Package {
    /// Reads `file`'s header, key and signature (not checked yet; see [`Package::verify`]).
    pub fn open(file: &Path) -> Result<Package, String> {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let fail = |what: &str| format!("{name}: {what}");
        let mut f = std::fs::File::open(file).map_err(|e| fail(&e.to_string()))?;
        let size = f.metadata().map_err(|e| fail(&e.to_string()))?.len();
        let mut fixed = [0u8; 12];
        f.read_exact(&mut fixed)
            .map_err(|_| fail("not an update package"))?;
        if &fixed[..8] != MAGIC {
            return Err(fail("not an update package"));
        }
        let header_len = u32::from_le_bytes(fixed[8..].try_into().expect("4 bytes"));
        if header_len == 0 || header_len > MAX_HEADER {
            return Err(fail("damaged header"));
        }
        let mut text = vec![0u8; header_len as usize];
        f.read_exact(&mut text).map_err(|_| fail("cut short"))?;
        let header: Header = std::str::from_utf8(&text)
            .map_err(|_| fail("damaged header"))
            .and_then(|t| toml::from_str(t).map_err(|e| fail(e.message())))?;
        header.check().map_err(|e| fail(&e))?;

        let payload_offset = 12 + u64::from(header_len);
        let signed_len = payload_offset
            .checked_add(header.payload_size)
            .and_then(|n| n.checked_add(KEY_LINE as u64))
            .filter(|n| n.checked_add(4).is_some_and(|m| m <= size))
            .ok_or_else(|| fail("cut short"))?;
        // The signature's length is the last four bytes.
        f.seek(SeekFrom::Start(size - 4))
            .map_err(|e| fail(&e.to_string()))?;
        let mut len = [0u8; 4];
        f.read_exact(&mut len).map_err(|e| fail(&e.to_string()))?;
        let sig_len = u32::from_le_bytes(len);
        if sig_len == 0 || sig_len > MAX_SIGNATURE || signed_len + u64::from(sig_len) + 4 != size {
            return Err(fail("damaged: the sizes don't add up"));
        }
        let mut tail = vec![0u8; KEY_LINE + sig_len as usize];
        f.seek(SeekFrom::Start(signed_len - KEY_LINE as u64))
            .map_err(|e| fail(&e.to_string()))?;
        f.read_exact(&mut tail).map_err(|e| fail(&e.to_string()))?;
        let (key_line, signature) = tail.split_at(KEY_LINE);
        let key = std::str::from_utf8(key_line)
            .ok()
            .and_then(|k| k.strip_suffix('\n'))
            .and_then(|k| Key::parse(k).ok())
            .ok_or_else(|| fail("damaged: no signer's key"))?;
        let signature = String::from_utf8(signature.to_vec())
            .map_err(|_| fail("damaged: unreadable signature"))?;
        Signature::decode(&signature).map_err(|_| fail("damaged: unreadable signature"))?;
        Ok(Package {
            kind: header.kind,
            id: header.id,
            version: header.version,
            arch: header.arch,
            signer: header.signer.trim().to_string(),
            requires: header.requires,
            key,
            size,
            file: file.to_path_buf(),
            payload_offset,
            payload_len: header.payload_size,
            signed_len,
            signature,
        })
    }

    /// "night 1.0.2 (theme)".
    pub fn label(&self) -> String {
        if self.kind == "system" {
            return format!("System update {}", self.version);
        }
        format!("{} {} ({})", self.id, self.version, self.kind)
    }

    /// The file's name, for messages.
    pub fn name(&self) -> String {
        self.file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Checks the signature over the whole file (one streaming read).
    pub fn verify(&self) -> Result<(), String> {
        self.stream(None, &mut |_, _| {})
    }

    /// Checks the signature and writes the payload to `out` in the same read, so what was
    /// checked is exactly what was written (the medium can't change in between).
    pub fn copy_payload_verified(&self, out: &mut dyn Write) -> Result<(), String> {
        self.stream(Some(out), &mut |_, _| {})
    }

    /// [`Package::copy_payload_verified`], calling `progress(read, total)` (bytes of the file
    /// read and checked so far, and its size) after every chunk.
    pub fn copy_payload_verified_with(
        &self,
        out: &mut dyn Write,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        self.stream(Some(out), progress)
    }

    fn stream(
        &self,
        mut out: Option<&mut dyn Write>,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        let name = self.name();
        let sig = Signature::decode(&self.signature).map_err(|e| format!("{name}: {e}"))?;
        let public = self.key.public();
        let mut v = public
            .verify_stream(&sig)
            .map_err(|_| format!("{name} isn't signed by the key it carries"))?;
        let f = std::fs::File::open(&self.file).map_err(|e| format!("{name}: {e}"))?;
        if f.metadata().map_err(|e| format!("{name}: {e}"))?.len() != self.size {
            return Err(format!("{name} changed: damaged or incomplete"));
        }
        let mut r = BufReader::with_capacity(CHUNK, f);
        let mut buf = vec![0u8; CHUNK];
        let (from, to) = (self.payload_offset, self.payload_offset + self.payload_len);
        let mut pos = 0u64;
        while pos < self.signed_len {
            let want = (self.signed_len - pos).min(CHUNK as u64) as usize;
            r.read_exact(&mut buf[..want])
                .map_err(|e| format!("{name}: {e}"))?;
            v.update(&buf[..want]);
            if let Some(out) = out.as_deref_mut() {
                let (a, b) = (pos.max(from), (pos + want as u64).min(to));
                if a < b {
                    out.write_all(&buf[(a - pos) as usize..(b - pos) as usize])
                        .map_err(|e| format!("{name}: {e}"))?;
                }
            }
            pos += want as u64;
            progress(pos, self.signed_len);
        }
        v.finalize()
            .map_err(|_| format!("{name}'s signature doesn't match: damaged or tampered"))
    }

    /// A reader over the payload (not verified: call [`Package::verify`] first).
    pub fn payload(&self) -> Result<impl Read + Seek + use<>, String> {
        let name = self.name();
        let mut f = std::fs::File::open(&self.file).map_err(|e| format!("{name}: {e}"))?;
        f.seek(SeekFrom::Start(self.payload_offset))
            .map_err(|e| format!("{name}: {e}"))?;
        Ok(Section {
            f,
            start: self.payload_offset,
            len: self.payload_len,
            pos: 0,
        })
    }

    pub fn payload_len(&self) -> u64 {
        self.payload_len
    }
}

/// A byte range of a file as a `Read + Seek` of its own.
struct Section {
    f: std::fs::File,
    start: u64,
    len: u64,
    pos: u64,
}

impl Read for Section {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let left = self.len.saturating_sub(self.pos);
        let n = buf.len().min(left as usize);
        let n = self.f.read(&mut buf[..n])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Section {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let target = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
        }
        .ok_or_else(|| std::io::Error::other("seek before the start"))?;
        self.pos = target;
        self.f.seek(SeekFrom::Start(self.start + target))?;
        Ok(target)
    }
}

/// Writes a package: magic, `header` (its `payload_size` is set here from `payload`), the
/// payload, `key`, and the signature `sign` makes over everything written so far (it is given
/// the file to read; a minisign signature file's text comes back). Written beside `out` first and
/// renamed into place, so a failed run leaves no half package.
pub fn write(
    out: &Path,
    header: &Header,
    payload: &mut dyn Read,
    payload_size: u64,
    key: &Key,
    sign: &dyn Fn(&Path) -> Result<String, String>,
) -> Result<(), String> {
    let mut header = header.clone();
    header.payload_size = payload_size;
    header.check()?;
    if key.base64.len() != KEY_LINE - 1 {
        return Err("not a minisign public key".into());
    }
    let text = toml::to_string(&header).map_err(|e| e.to_string())?;
    if text.len() as u64 > u64::from(MAX_HEADER) {
        return Err("the header is too long".into());
    }
    let mut tmp = out.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let io = |e: std::io::Error| format!("{}: {e}", out.display());
    let result = (|| {
        let mut f = std::io::BufWriter::new(std::fs::File::create(&tmp).map_err(io)?);
        f.write_all(MAGIC).map_err(io)?;
        f.write_all(&(text.len() as u32).to_le_bytes())
            .map_err(io)?;
        f.write_all(text.as_bytes()).map_err(io)?;
        let copied =
            std::io::copy(&mut Read::take(&mut *payload, payload_size), &mut f).map_err(io)?;
        if copied != payload_size {
            return Err("the payload is shorter than its size".to_string());
        }
        f.write_all(key.base64.as_bytes()).map_err(io)?;
        f.write_all(b"\n").map_err(io)?;
        f.flush().map_err(io)?;
        drop(f);
        let sig = sign(&tmp)?;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&tmp)
            .map_err(io)?;
        f.write_all(sig.as_bytes()).map_err(io)?;
        f.write_all(&(sig.len() as u32).to_le_bytes()).map_err(io)?;
        f.sync_all().map_err(io)?;
        std::fs::rename(&tmp, out).map_err(io)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// The packages in `<root>/updates/*.hpkg`, by file name, and what's wrong with the ones that
/// can't be read.
pub fn scan(root: &Path) -> (Vec<Package>, Vec<String>) {
    scan_dir(&root.join(crate::REPO_DIR))
}

/// [`scan`] for the folder itself.
pub fn scan_dir(dir: &Path) -> (Vec<Package>, Vec<String>) {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_package_file(p) && p.is_file())
        .collect();
    files.sort();
    let (mut ok, mut bad) = (Vec::new(), Vec::new());
    for f in files {
        match Package::open(&f) {
            Ok(p) => ok.push(p),
            Err(e) => bad.push(e),
        }
    }
    (ok, bad)
}

/// Whether `path` names a package file (not hidden: `._x.hpkg` files that macOS leaves on
/// exFAT aren't packages).
pub fn is_package_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(EXTENSION))
        && !path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}
