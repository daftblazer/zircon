//! `novadisc.toml` (a NovaDisc, `docs/disc-format.md`) and the header of a video
//! disc's `/NDISC/disc.json`.

use std::path::Path;

use novadisc_protocol::path::is_safe_relative;
use serde::{Deserialize, Serialize};

use crate::{GameId, read_small, uuid};

/// The `novadisc` format number this code reads and writes.
pub const FORMAT: i64 = 1;

/// The `format` number of `card.toml`.
pub const CARD_FORMAT: i64 = 1;

/// The platforms a launch entry may name. Others make a manifest invalid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Platform {
    #[serde(rename = "linux-x86_64")]
    LinuxX86_64,
    #[serde(rename = "windows-x86_64")]
    WindowsX86_64,
    /// Reserved: valid in a manifest, but no player is required to run it.
    #[serde(rename = "linux-aarch64")]
    LinuxAarch64,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::LinuxX86_64 => "linux-x86_64",
            Platform::WindowsX86_64 => "windows-x86_64",
            Platform::LinuxAarch64 => "linux-aarch64",
        }
    }

    pub fn is_linux(self) -> bool {
        matches!(self, Platform::LinuxX86_64 | Platform::LinuxAarch64)
    }
}

/// How one build of the game starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Launch {
    pub platform: Platform,
    /// Relative to `game/`.
    pub exec: String,
    /// The program's arguments, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// `windows-*` only: a `.reg` file relative to `game/`, applied before the program starts
    /// (see [`registry_for_game`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry: Option<String>,
    /// `0`: the game speaks the console protocol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<u32>,
}

/// One piece of a game that isn't a single plain `game/` folder. See "Parts" in
/// `docs/disc-format.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    /// On its disc: `game` or `parts/<name>` (a folder), or the same with `.squashfs` (packed).
    pub path: String,
    /// The bytes of its files once installed.
    pub size: u64,
    /// The disc of the set that holds it; left out when there is one disc.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disc: Option<u32>,
    /// The platforms that need it; empty = all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub platforms: Vec<Platform>,
}

impl Part {
    pub fn is_packed(&self) -> bool {
        self.path.ends_with(PACKED)
    }

    pub fn is_for(&self, platform: Platform) -> bool {
        self.platforms.is_empty() || self.platforms.contains(&platform)
    }

    fn path_ok(&self) -> bool {
        let p = self.path.strip_suffix(PACKED).unwrap_or(&self.path);
        let name = p.strip_prefix("parts/");
        p == "game" || name.is_some_and(|n| !n.contains('/') && is_safe_relative(n))
    }
}

/// How a packed part's name ends.
const PACKED: &str = ".squashfs";
const MAX_PARTS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GameManifest {
    pub novadisc: i64,
    pub id: GameId,
    pub title: String,
    /// The game's version on this disc: free text, compared only for equal or not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disc: Option<[u32; 2]>,
    #[serde(default)]
    pub launch: Vec<Launch>,
    /// Empty: the game is the plain `game/` folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub part: Vec<Part>,
    /// Launch entries this code skipped for an unknown platform or protocol, each as
    /// "platform \"x\"" (filled by [`GameManifest::parse`]; never written).
    #[serde(skip)]
    pub skipped: Vec<String>,
}

/// Why a medium's manifest can't be used. `message()` is what a player shows.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ManifestProblem {
    #[error("needs a newer player: {0}")]
    NeedsUpdate(String),
    #[error("made with an experimental format, rebuild it")]
    OldFormat,
    #[error("invalid manifest: {0}")]
    Invalid(String),
    #[error("can't read the manifest: {0}")]
    Unreadable(String),
}

impl ManifestProblem {
    pub fn message(&self) -> String {
        match self {
            ManifestProblem::NeedsUpdate(_) => "This disc needs a newer player".into(),
            ManifestProblem::OldFormat => {
                "This disc was made with an experimental format: rebuild it".into()
            }
            ManifestProblem::Invalid(d) => format!("This disc can't be played: {d}"),
            ManifestProblem::Unreadable(_) => "This disc can't be read".into(),
        }
    }
}

/// Where a game disc's manifest is, relative to the medium root.
pub const GAME_MANIFEST: &str = "novadisc.toml";

/// The format's first name, on discs burned before 2026-12-19: the manifest is `<name>.toml` and
/// its format number is the key `<name>`; the rest is the same. Only read, never written.
const FIRST_NAME: &str = "opendisc";

/// The manifest file of the game disc at `root`, if there is one.
pub fn game_manifest(root: &Path) -> Option<std::path::PathBuf> {
    [GAME_MANIFEST.to_string(), format!("{FIRST_NAME}.toml")]
        .into_iter()
        .map(|n| root.join(n))
        .find(|p| p.is_file())
}

/// Art files at their fixed paths, with the largest size each may have (`label.png` must be
/// exactly that size). See "Art files" in `docs/disc-format.md`.
pub const ART_TITLE: &str = "art/title.png";
pub const ART_LABEL: &str = "art/label.png";
pub const ART_ICON: &str = "art/icon.png";
pub const ART_BACKDROP: &str = "art/backdrop.png";
/// `art/backdrop.png` is 16:9, from 1920 to 3840 px wide.
pub const BACKDROP_WIDTHS: std::ops::RangeInclusive<u32> = 1920..=3840;
/// `art/icon.png` is square, from 256 to 1024 px a side.
pub const ICON_SIZES: std::ops::RangeInclusive<u32> = 256..=1024;
pub const TITLE_MAX: (u32, u32) = (2048, 2048);
/// 120 mm at 600 dpi.
pub const LABEL_SIZE: (u32, u32) = (2835, 2835);

impl GameManifest {
    /// Reads `novadisc.toml` at a medium's root and checks everything the files can show: the
    /// manifest, and that every launch target exists inside `game/`.
    pub fn load(root: &Path) -> Result<Self, ManifestProblem> {
        let path = game_manifest(root).unwrap_or_else(|| root.join(GAME_MANIFEST));
        let text = read_small(&path).map_err(|e| ManifestProblem::Unreadable(e.to_string()))?;
        let m = Self::parse(&text)?;
        m.check_launch_targets(root)
            .map_err(ManifestProblem::Invalid)?;
        Ok(m)
    }

    /// Parses and validates the manifest text alone (no files looked at).
    pub fn parse(text: &str) -> Result<Self, ManifestProblem> {
        let invalid = |s: String| ManifestProblem::Invalid(s);
        let mut table: toml::Table = text
            .parse()
            .map_err(|e: toml::de::Error| invalid(e.message().to_string()))?;
        if !table.contains_key("novadisc")
            && let Some(format) = table.remove(FIRST_NAME)
        {
            table.insert("novadisc".into(), format);
        }
        // Version gates first, so an old or newer manifest gets its own message, not a parse error.
        match table.get("novadisc") {
            None => return Err(ManifestProblem::OldFormat),
            Some(toml::Value::Integer(0)) => return Err(ManifestProblem::OldFormat),
            Some(toml::Value::Integer(f)) if *f > FORMAT => {
                return Err(ManifestProblem::NeedsUpdate(format!("novadisc = {f}")));
            }
            Some(toml::Value::Integer(f)) if *f == FORMAT => {}
            _ => return Err(invalid("novadisc must be the number 1".into())),
        }
        // Zircon runs Linux programs on its own libraries: a disc made for a runtime is refused,
        // not skipped, so the owner rebuilds it.
        if let Some(toml::Value::Array(entries)) = table.get("launch")
            && entries.iter().any(|e| e.get("runtime").is_some())
        {
            return Err(invalid(
                "a launch entry has a `runtime` field, which no longer exists: Linux programs run on \
                 Zircon's own libraries (carry others in game/); remove the field"
                    .into(),
            ));
        }
        // `tested_with` was a hint no player read: refused by name, so nobody writes it.
        if let Some(toml::Value::Array(entries)) = table.get("launch")
            && entries.iter().any(|e| e.get("tested_with").is_some())
        {
            return Err(invalid(
                "a launch entry has a `tested_with` field, which no longer exists: no player \
                 read it; remove the field"
                    .into(),
            ));
        }
        // Everything a game writes goes to the memory card: a disc that lists `saves` is refused,
        // so no one believes the list is followed.
        if table.get("saves").is_some() {
            return Err(invalid(
                "the manifest has a `saves` field, which no longer exists: everything the game \
                 writes goes to the memory card; remove the field"
                    .into(),
            ));
        }
        // Entries with values this code doesn't know are skipped, not refused: a later version may
        // add them next to entries older players run.
        let mut skipped = Vec::new();
        if let Some(toml::Value::Array(entries)) = table.get_mut("launch") {
            let had = entries.len();
            entries.retain(|e| match unknown_launch_value(e) {
                Some(why) => {
                    skipped.push(why);
                    false
                }
                None => true,
            });
            if had > 0 && entries.is_empty() {
                return Err(ManifestProblem::NeedsUpdate(format!(
                    "no launch entry this player knows ({})",
                    skipped.join(", ")
                )));
            }
        }
        // The same for parts: one that only platforms unknown here need is left out.
        if let Some(toml::Value::Array(parts)) = table.get_mut("part") {
            parts.retain_mut(|p| match p.get_mut("platforms") {
                Some(toml::Value::Array(names)) if !names.is_empty() => {
                    names.retain(|n| !n.is_str() || Platform::deserialize(n.clone()).is_ok());
                    !names.is_empty()
                }
                _ => true,
            });
        }
        let mut m: GameManifest = table
            .try_into()
            .map_err(|e: toml::de::Error| invalid(e.message().to_string()))?;
        m.validate().map_err(invalid)?;
        m.skipped = skipped;
        Ok(m)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.title.trim().is_empty() || self.title.chars().count() > 200 {
            return Err("title must be 1 to 200 characters".into());
        }
        if self.title.chars().any(char::is_control) {
            return Err("title must not hold control characters".into());
        }
        if let Some(v) = &self.version
            && (v.trim().is_empty() || v.chars().count() > 64 || v.chars().any(char::is_control))
        {
            return Err("version must be 1 to 64 characters, no control characters".into());
        }
        if let Some([n, total]) = self.disc
            && (n < 1 || n > total)
        {
            return Err(format!("disc = [{n}, {total}] is out of range"));
        }
        if self.launch.is_empty() {
            return Err("there is no [[launch]] entry: the disc doesn't say how to start".into());
        }
        for l in &self.launch {
            let p = l.platform.as_str();
            if !is_safe_relative(&l.exec) {
                return Err(format!(
                    "launch exec \"{}\" must be a relative path inside game/",
                    l.exec
                ));
            }
            if l.args.len() > MAX_ARGS || l.args.iter().any(|a| a.len() > MAX_ARG_LEN) {
                return Err(format!(
                    "launch args: at most {MAX_ARGS}, each at most {MAX_ARG_LEN} bytes"
                ));
            }
            if let Some(r) = &l.registry {
                if l.platform.is_linux() {
                    return Err(format!("a {p} launch entry can't have a registry file"));
                }
                if !is_safe_relative(r) {
                    return Err(format!(
                        "launch registry \"{r}\" must be a relative path inside game/"
                    ));
                }
            }
            if l.protocol.is_some_and(|v| v != 0) {
                return Err(format!(
                    "protocol {} is not known (only 0)",
                    l.protocol.unwrap()
                ));
            }
        }
        self.validate_parts()
    }

    fn validate_parts(&self) -> Result<(), String> {
        if self.part.is_empty() {
            return Ok(());
        }
        if self.part.len() > MAX_PARTS {
            return Err(format!("at most {MAX_PARTS} [[part]] entries"));
        }
        let total = self.disc.map_or(1, |d| d[1]);
        let mut seen = std::collections::HashSet::new();
        for p in &self.part {
            let path = &p.path;
            if !p.path_ok() {
                return Err(format!(
                    "part \"{path}\" must be game or parts/<name>, with {PACKED} when it is packed"
                ));
            }
            if !seen.insert(path) {
                return Err(format!("part \"{path}\" is listed twice"));
            }
            match p.disc {
                None if total > 1 => {
                    return Err(format!("part \"{path}\" doesn't say which disc holds it"));
                }
                Some(n) if n < 1 || n > total => {
                    return Err(format!("part \"{path}\": there is no disc {n} of {total}"));
                }
                _ => {}
            }
        }
        for l in &self.launch {
            if !self.part.iter().any(|p| p.is_for(l.platform)) {
                return Err(format!("no part holds the {} game", l.platform.as_str()));
            }
        }
        Ok(())
    }

    /// Which disc of its set this is.
    pub fn disc_number(&self) -> u32 {
        self.disc.map_or(1, |d| d[0])
    }

    /// The parts this very disc holds.
    pub fn parts_here(&self) -> impl Iterator<Item = &Part> {
        let n = self.disc_number();
        self.part.iter().filter(move |p| p.disc.unwrap_or(1) == n)
    }

    /// Every part of this disc is there, and the launch files as far as this disc can show them:
    /// a file may also be inside a packed part or on another disc.
    fn check_part_targets(&self, root: &Path) -> Result<(), String> {
        for p in self.parts_here() {
            let at = root.join(&p.path);
            if p.is_packed() {
                check_squashfs(&at).map_err(|e| format!("part \"{}\": {e}", p.path))?;
            } else if !at.is_dir() {
                return Err(format!("the {}/ folder is missing", p.path));
            }
        }
        for l in &self.launch {
            let parts: Vec<_> = self.part.iter().filter(|p| p.is_for(l.platform)).collect();
            let shown = |p: &&&Part| !p.is_packed() && p.disc.unwrap_or(1) == self.disc_number();
            for file in [Some(&l.exec), l.registry.as_ref()].into_iter().flatten() {
                let found = parts.iter().filter(shown).find_map(|p| {
                    let dir = std::fs::canonicalize(root.join(&p.path)).ok()?;
                    let real = std::fs::canonicalize(dir.join(file)).ok()?;
                    Some((real.starts_with(&dir) && real.is_file(), real))
                });
                match found {
                    Some((true, real)) if Some(file) == l.registry.as_ref() => {
                        let bytes = std::fs::read(&real).map_err(|e| format!("{file}: {e}"))?;
                        check_registry_file(&bytes).map_err(|e| format!("{file}: {e}"))?;
                    }
                    Some((true, _)) => {}
                    Some((false, _)) => {
                        return Err(format!("\"{file}\" is not a file inside its part"));
                    }
                    None if parts.iter().all(|p| shown(&p)) => {
                        return Err(format!(
                            "\"{file}\" is in no part for {}",
                            l.platform.as_str()
                        ));
                    }
                    None => {}
                }
            }
        }
        Ok(())
    }

    /// What is wrong with the parts on this disc beyond what starting needs: a size that isn't
    /// the files', or one file in two parts that are installed together. Reads whole folders.
    pub fn check_parts(&self, root: &Path) -> Vec<String> {
        fn walk(dir: &Path, rel: &Path, out: &mut std::collections::BTreeMap<String, u64>) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let (path, rel) = (e.path(), rel.join(e.file_name()));
                match e.metadata() {
                    Ok(m) if m.is_dir() => walk(&path, &rel, out),
                    Ok(m) => drop(out.insert(rel.to_string_lossy().into_owned(), m.len())),
                    Err(_) => {}
                }
            }
        }
        let mut out = Vec::new();
        let mut seen: Vec<(&Part, std::collections::BTreeMap<String, u64>)> = Vec::new();
        for p in self.parts_here().filter(|p| !p.is_packed()) {
            let mut files = Default::default();
            walk(&root.join(&p.path), Path::new(""), &mut files);
            let size: u64 = files.values().sum();
            if size != p.size {
                out.push(format!(
                    "part \"{}\": size is {}, its files are {size} bytes",
                    p.path, p.size
                ));
            }
            for (other, theirs) in &seen {
                let together = p.platforms.is_empty()
                    || other.platforms.is_empty()
                    || p.platforms.iter().any(|x| other.platforms.contains(x));
                if together && let Some(f) = files.keys().find(|f| theirs.contains_key(*f)) {
                    out.push(format!(
                        "\"{f}\" is in both \"{}\" and \"{}\"",
                        other.path, p.path
                    ));
                }
            }
            seen.push((p, files));
        }
        out
    }

    /// Every launch `exec` must be a file inside `game/` (a symlink may not lead out of it).
    pub fn check_launch_targets(&self, root: &Path) -> Result<(), String> {
        if !self.part.is_empty() {
            return self.check_part_targets(root);
        }
        let game = root.join("game");
        if !game.is_dir() {
            return Err("the game/ folder is missing".into());
        }
        let game_real = std::fs::canonicalize(&game).map_err(|e| format!("game/: {e}"))?;
        for l in &self.launch {
            let target = game.join(&l.exec);
            let real = std::fs::canonicalize(&target)
                .map_err(|_| format!("launch exec \"{}\" does not exist in game/", l.exec))?;
            if !real.starts_with(&game_real) {
                return Err(format!("launch exec \"{}\" leaves game/", l.exec));
            }
            if !real.is_file() {
                return Err(format!("launch exec \"{}\" is not a file", l.exec));
            }
            if let Some(r) = &l.registry {
                let real = std::fs::canonicalize(game.join(r))
                    .map_err(|_| format!("launch registry \"{r}\" does not exist in game/"))?;
                if !real.starts_with(&game_real) || !real.is_file() {
                    return Err(format!(
                        "launch registry \"{r}\" is not a file inside game/"
                    ));
                }
                let bytes = std::fs::read(&real).map_err(|e| format!("{r}: {e}"))?;
                check_registry_file(&bytes).map_err(|e| format!("{r}: {e}"))?;
            }
        }
        Ok(())
    }

    /// Problems with the files on the medium itself: anything but plain files and folders (links,
    /// devices, pipes), anything not readable by everyone, names at the root or in `art/` that
    /// the standard doesn't define. See "Layout of a game disc".
    pub fn check_tree(root: &Path) -> Vec<String> {
        use std::os::unix::fs::PermissionsExt;
        const ROOT: [&str; 6] = [
            GAME_MANIFEST,
            "game",
            "game.squashfs",
            "parts",
            "art",
            "extras",
        ];
        const ART: [&str; 4] = ["title.png", "label.png", "icon.png", "backdrop.png"];
        let mut out = Vec::new();
        let names = |dir: &Path| -> Vec<String> {
            std::fs::read_dir(dir)
                .map(|r| {
                    r.filter_map(|e| e.ok())
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default()
        };
        for n in names(root) {
            if !ROOT.contains(&n.as_str()) {
                out.push(format!(
                    "{n}: not part of a game disc (put extra files in extras/)"
                ));
            }
        }
        for n in names(&root.join("art")) {
            if !ART.contains(&n.as_str()) {
                out.push(format!("art/{n}: not an art file of the standard"));
            }
        }
        let mut stack = vec![std::path::PathBuf::new()];
        while let Some(rel) = stack.pop() {
            let path = root.join(&rel);
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                out.push(format!("{}: can't be read", rel.display()));
                continue;
            };
            let shown = if rel.as_os_str().is_empty() {
                "the disc's root".to_string()
            } else {
                rel.display().to_string()
            };
            let mode = meta.permissions().mode();
            if meta.file_type().is_symlink() {
                out.push(format!(
                    "{shown}: a symlink (a disc holds only files and folders)"
                ));
            } else if meta.is_dir() {
                if mode & 0o555 != 0o555 {
                    out.push(format!("{shown}: folder not readable by everyone"));
                }
                if let Ok(rd) = std::fs::read_dir(&path) {
                    stack.extend(rd.filter_map(|e| e.ok()).map(|e| rel.join(e.file_name())));
                }
            } else if meta.is_file() {
                if mode & 0o444 != 0o444 {
                    out.push(format!("{shown}: file not readable by everyone"));
                }
            } else {
                out.push(format!(
                    "{shown}: not a file or folder (device, pipe or socket)"
                ));
            }
        }
        out.sort();
        out
    }

    /// Problems with the art files that are present (art is optional; a wrong one is a defect).
    pub fn check_art(root: &Path) -> Vec<String> {
        [ART_TITLE, ART_LABEL, ART_ICON, ART_BACKDROP]
            .into_iter()
            .filter(|path| root.join(path).exists())
            .filter_map(|path| art_file_problem(path, &root.join(path)))
            .collect()
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("manifest serializes")
    }
}

/// Whether the file is a SquashFS 4 image packed the way the format asks: zstd, blocks of at most 1 MiB.
fn check_squashfs(file: &Path) -> Result<(), String> {
    use std::io::Read;
    let mut b = [0u8; 32];
    std::fs::File::open(file)
        .and_then(|mut f| f.read_exact(&mut b))
        .map_err(|e| format!("can't be read: {e}"))?;
    let u16_at = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
    let block = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
    if &b[..4] != b"hsqs" || u16_at(28) != 4 {
        return Err("not a SquashFS 4 file".into());
    }
    if u16_at(20) != 6 {
        return Err("must be compressed with zstd".into());
    }
    if block > 1 << 20 {
        return Err("its blocks are over 1 MiB".into());
    }
    Ok(())
}

/// What is wrong with the file at `file` as the art file `path` (one of the `ART_*` paths),
/// worded as `check_art` reports it.
pub fn art_file_problem(path: &str, file: &Path) -> Option<String> {
    match png_size(file) {
        None => Some(format!("{path} is not a PNG")),
        Some(size) => art_problem(path, size).map(|m| format!("{path}: {m}")),
    }
}

/// What is wrong with an art file of this size, if anything.
fn art_problem(path: &str, (w, h): (u32, u32)) -> Option<String> {
    match path {
        ART_TITLE if w > TITLE_MAX.0 || h > TITLE_MAX.1 => {
            Some(format!("{w}x{h} is over {}x{}", TITLE_MAX.0, TITLE_MAX.1))
        }
        ART_LABEL if (w, h) != LABEL_SIZE => Some(format!(
            "{w}x{h} must be exactly {}x{}",
            LABEL_SIZE.0, LABEL_SIZE.1
        )),
        ART_ICON if w != h || !ICON_SIZES.contains(&w) => Some(format!(
            "{w}x{h} must be square, {} to {} px a side",
            ICON_SIZES.start(),
            ICON_SIZES.end()
        )),
        ART_BACKDROP if w * 9 != h * 16 || !BACKDROP_WIDTHS.contains(&w) => Some(format!(
            "{w}x{h} must be 16:9, {} to {} px wide",
            BACKDROP_WIDTHS.start(),
            BACKDROP_WIDTHS.end()
        )),
        _ => None,
    }
}

/// Width and height from a PNG's header; `None` if it isn't a PNG.
pub fn png_size(path: &Path) -> Option<(u32, u32)> {
    use std::io::Read;
    let mut head = [0u8; 24];
    std::fs::File::open(path).ok()?.read_exact(&mut head).ok()?;
    if head[..8] != *b"\x89PNG\r\n\x1a\n" || head[12..16] != *b"IHDR" {
        return None;
    }
    let be = |i: usize| u32::from_be_bytes(head[i..i + 4].try_into().expect("4 bytes"));
    Some((be(16), be(20)))
}

/// The part of `/NDISC/disc.json` a player reads before handing the disc to its video player
/// (docs/video-format.md); the rest is checked by `ndu-core`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoHeader {
    pub id: String,
    pub title: String,
}

#[derive(Deserialize)]
struct RawVideoHeader {
    ndu: String,
    id: String,
    title: String,
}

/// Where a video disc's manifest is, relative to the medium root.
pub const VIDEO_MANIFEST: &str = "NDISC/disc.json";

impl VideoHeader {
    pub fn load(root: &Path) -> Result<Self, ManifestProblem> {
        let text = read_small(&root.join(VIDEO_MANIFEST))
            .map_err(|e| ManifestProblem::Unreadable(e.to_string()))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, ManifestProblem> {
        let h: RawVideoHeader = serde_json::from_str(text)
            .map_err(|e| ManifestProblem::Invalid(format!("disc.json: {e}")))?;
        // 0.x is the only version so far.
        if !h.ndu.starts_with("0.") {
            return Err(ManifestProblem::NeedsUpdate(format!("ndu \"{}\"", h.ndu)));
        }
        let id = uuid::normalize(&h.id)
            .ok_or_else(|| ManifestProblem::Invalid(format!("id \"{}\" is not a UUID", h.id)))?;
        if h.title.trim().is_empty() || h.title.chars().count() > 200 {
            return Err(ManifestProblem::Invalid(
                "title must be 1 to 200 characters".into(),
            ));
        }
        Ok(VideoHeader { id, title: h.title })
    }
}

/// Why a raw `[[launch]]` entry is skipped: a `platform` or `protocol` value this code doesn't know. Wrong types are left for the typed parse to refuse.
fn unknown_launch_value(entry: &toml::Value) -> Option<String> {
    const PLATFORMS: [&str; 3] = ["linux-x86_64", "windows-x86_64", "linux-aarch64"];
    let platform = entry.get("platform").and_then(|v| v.as_str())?;
    if !PLATFORMS.contains(&platform) {
        return Some(format!("platform \"{platform}\""));
    }
    match entry.get("protocol").and_then(|v| v.as_integer()) {
        Some(p) if p != 0 => Some(format!("protocol {p}")),
        _ => None,
    }
}

/// At most this many launch arguments, each at most `MAX_ARG_LEN` bytes.
pub const MAX_ARGS: usize = 64;
pub const MAX_ARG_LEN: usize = 4096;
/// A registry file is at most 1 MiB.
pub const MAX_REGISTRY_FILE: usize = 1 << 20;
/// The registry roots a disc's registry file may set values under.
const REGISTRY_ROOTS: [&str; 2] = [
    "HKEY_LOCAL_MACHINE\\SOFTWARE\\",
    "HKEY_CURRENT_USER\\SOFTWARE\\",
];

/// The text of a registry file, when it follows the rules: UTF-8 (a BOM allowed), at most 1 MiB,
/// starting `Windows Registry Editor Version 5.00`, every key under one of the two allowed
/// roots. `Err` says what is wrong.
pub fn check_registry_file(bytes: &[u8]) -> Result<&str, String> {
    if bytes.len() > MAX_REGISTRY_FILE {
        return Err("a registry file is at most 1 MiB".into());
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| "a registry file must be UTF-8".to_string())?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.lines().next().map(str::trim) != Some("Windows Registry Editor Version 5.00") {
        return Err("a registry file starts with \"Windows Registry Editor Version 5.00\"".into());
    }
    for line in text.lines().map(str::trim) {
        let Some(key) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) else {
            continue;
        };
        let key = key.strip_prefix('-').unwrap_or(key);
        let upper = format!("{}\\", key.to_ascii_uppercase());
        if !REGISTRY_ROOTS.iter().any(|r| upper.starts_with(r)) {
            return Err(format!(
                "key [{key}] is outside HKEY_LOCAL_MACHINE\\Software and HKEY_CURRENT_USER\\Software"
            ));
        }
    }
    Ok(text)
}

/// A disc's registry file ready to import: every `{game}` replaced by `game_dir`, the Windows
/// path of `game/` as the program sees it (no trailing backslash), escaped as a `.reg` string
/// needs.
pub fn registry_for_game(text: &str, game_dir: &str) -> String {
    let path = game_dir.trim_end_matches('\\').replace('\\', "\\\\");
    text.replace("{game}", &path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = r#"
novadisc = 1
id = "steam:413150"
title = "Stardew Valley"
disc = [1, 2]
someday = "ignored"

[[launch]]
platform = "linux-x86_64"
exec = "Stardew Valley"

[[launch]]
platform = "windows-x86_64"
exec = "Stardew Valley.exe"
protocol = 0
"#;

    fn invalid(text: &str) -> String {
        match GameManifest::parse(text) {
            Err(ManifestProblem::Invalid(m)) => m,
            other => panic!("expected invalid, got {other:?}"),
        }
    }

    #[test]
    fn parses_a_game_disc() {
        let m = GameManifest::parse(GAME).unwrap();
        assert_eq!(m.id, "steam:413150");
        assert_eq!(m.disc, Some([1, 2]));
        assert_eq!(m.launch.len(), 2);
        assert_eq!(m.launch[1].protocol, Some(0));
        assert_eq!(GameManifest::parse(&m.to_toml()).unwrap(), m);
    }

    #[test]
    fn the_lean_example_has_no_disc_field() {
        let m = GameManifest::parse(
            "novadisc = 1\nid = \"steam:413150\"\ntitle = \"S\"\n\
             [[launch]]\nplatform = \"linux-aarch64\"\nexec = \"s\"\n",
        )
        .unwrap();
        assert_eq!(m.disc, None);
        assert!(!m.to_toml().contains("\ndisc ="));
    }

    #[test]
    fn old_and_newer_formats_get_their_own_message() {
        let old = "format = 0\ntype = \"game\"\nid = \"x\"\ntitle = \"t\"\ndisc = [1, 1]\n[game]\ncore = \"c\"\n";
        assert_eq!(GameManifest::parse(old), Err(ManifestProblem::OldFormat));
        assert_eq!(
            GameManifest::parse("novadisc = 0\n"),
            Err(ManifestProblem::OldFormat)
        );
        assert!(
            ManifestProblem::OldFormat
                .message()
                .contains("experimental format")
        );
        assert!(matches!(
            GameManifest::parse(&GAME.replace("novadisc = 1", "novadisc = 2")),
            Err(ManifestProblem::NeedsUpdate(_))
        ));
    }

    #[test]
    fn a_disc_burned_under_the_first_name_still_plays() {
        let d = tempfile::tempdir().unwrap();
        let old = "opendisc = 1\nid = \"steam:1\"\ntitle = \"S\"\n\
                   [[launch]]\nplatform = \"linux-x86_64\"\nexec = \"run.sh\"\n";
        std::fs::create_dir(d.path().join("game")).unwrap();
        std::fs::write(d.path().join("game/run.sh"), "").unwrap();
        assert_eq!(game_manifest(d.path()), None);
        std::fs::write(d.path().join("opendisc.toml"), old).unwrap();
        let m = GameManifest::load(d.path()).unwrap();
        assert_eq!(
            m,
            GameManifest::parse(&old.replace("opendisc", "novadisc")).unwrap()
        );
        assert!(m.to_toml().contains("novadisc = 1") && !m.to_toml().contains("opendisc"));
        // The current name wins when a medium has both.
        std::fs::write(
            d.path().join(GAME_MANIFEST),
            old.replace("opendisc", "novadisc"),
        )
        .unwrap();
        assert_eq!(game_manifest(d.path()), Some(d.path().join(GAME_MANIFEST)));
    }

    const PARTS: &str = r#"novadisc = 1
id = "steam:1"
title = "Big"
disc = [1, 2]
[[launch]]
platform = "linux-x86_64"
exec = "bin/game"
[[launch]]
platform = "windows-x86_64"
exec = "game.exe"
[[part]]
path = "parts/data"
size = 4
disc = 1
[[part]]
path = "parts/linux"
size = 3
disc = 1
platforms = ["linux-x86_64", "linux-riscv64"]
[[part]]
path = "parts/future"
size = 3
disc = 1
platforms = ["linux-riscv64"]
[[part]]
path = "parts/windows.squashfs"
size = 9
disc = 2
platforms = ["windows-x86_64"]
"#;

    #[test]
    fn parts_split_a_game_over_discs_and_platforms() {
        let m = GameManifest::parse(PARTS).unwrap();
        assert_eq!(
            m.part.len(),
            3,
            "a part for an unknown platform is left out"
        );
        assert_eq!(m.parts_here().count(), 2);
        assert!(m.part[0].is_for(Platform::WindowsX86_64));
        assert!(!m.part[1].is_for(Platform::WindowsX86_64) && !m.part[1].is_packed());
        assert!(m.part[2].is_packed());
        assert_eq!(GameManifest::parse(&m.to_toml()).unwrap(), m);

        let d = tempfile::tempdir().unwrap();
        let write = |p: &str, b: &[u8]| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        };
        write("parts/data/big.pak", b"data");
        std::fs::create_dir_all(d.path().join("parts/linux")).unwrap();
        // The Linux program can only be on this disc, the Windows one is on the other.
        let err = m.check_launch_targets(d.path()).unwrap_err();
        assert!(err.contains("bin/game"), "{err}");
        write("parts/linux/bin/game", b"elf");
        m.check_launch_targets(d.path()).unwrap();
        assert_eq!(m.check_parts(d.path()), Vec::<String>::new());
        write("parts/linux/big.pak", b"x");
        let p = m.check_parts(d.path()).join("\n");
        assert!(p.contains("in both") && p.contains("size is 3"), "{p}");

        // Disc 2 holds only a packed part.
        let two = GameManifest::parse(&PARTS.replace("[1, 2]", "[2, 2]")).unwrap();
        write("parts/windows.squashfs", &[0; 96]);
        let err = two.check_launch_targets(d.path()).unwrap_err();
        assert!(err.contains("not a SquashFS"), "{err}");
        let mut sb = [0u8; 96];
        sb[..4].copy_from_slice(b"hsqs");
        sb[14] = 0x10; // 1 MiB blocks
        sb[20] = 6; // zstd
        sb[28] = 4;
        write("parts/windows.squashfs", &sb);
        two.check_launch_targets(d.path()).unwrap();
    }

    #[test]
    fn parts_that_make_no_sense_are_refused() {
        for (from, to, why) in [
            ("parts/data", "../data", "must be game or parts/<name>"),
            ("parts/data", "parts/a/b", "must be game or parts/<name>"),
            ("parts/data", "parts/linux", "listed twice"),
            ("size = 4\ndisc = 1", "size = 4", "which disc"),
            ("size = 4\ndisc = 1", "size = 4\ndisc = 3", "no disc 3 of 2"),
        ] {
            match GameManifest::parse(&PARTS.replacen(from, to, 1)) {
                Err(ManifestProblem::Invalid(e)) => assert!(e.contains(why), "{e}"),
                other => panic!("{to}: {other:?}"),
            }
        }
    }

    #[test]
    fn rejects_bad_fields() {
        for (from, to) in [
            ("steam:413150", "../x"),
            ("disc = [1, 2]", "disc = [3, 2]"),
            ("title = \"Stardew Valley\"", "title = \" \""),
            ("exec = \"Stardew Valley\"", "exec = \"../up\""),
            ("exec = \"Stardew Valley\"", "exec = \"/abs\""),
            ("title = \"Stardew Valley\"", "title = \"a\\u001bb\""),
            ("disc = [1, 2]", "version = \"\"\ndisc = [1, 2]"),
        ] {
            invalid(&GAME.replace(from, to));
        }
        // The runtime field is gone: a manifest that still has it says so by name.
        let m = invalid(&GAME.replace(
            "exec = \"Stardew Valley.exe\"",
            "exec = \"a.exe\"\nruntime = \"steamrt4\"",
        ));
        assert!(m.contains("`runtime`"), "{m}");
        // So is the tested_with hint.
        let m = invalid(&GAME.replace(
            "exec = \"Stardew Valley.exe\"",
            "exec = \"a.exe\"\ntested_with = \"Wine 11\"",
        ));
        assert!(m.contains("`tested_with`"), "{m}");
        // No launch entry at all.
        invalid("novadisc = 1\nid = \"steam:413150\"\ntitle = \"S\"\n");
        assert!(GameManifest::parse("not toml [").is_err());
    }

    #[test]
    fn unknown_values_skip_their_entry() {
        // One unknown entry next to a known one: skipped, and named.
        for (from, to, why) in [
            (
                "platform = \"linux-x86_64\"",
                "platform = \"macos-arm64\"",
                "platform \"macos-arm64\"",
            ),
            ("protocol = 0", "protocol = 7", "protocol 7"),
        ] {
            let m = GameManifest::parse(&GAME.replace(from, to)).unwrap();
            assert_eq!(m.launch.len(), 1, "{to}");
            assert_eq!(m.skipped, vec![why.to_string()]);
        }
        // Nothing left: the disc needs a newer player, it isn't broken.
        let only = "novadisc = 1\nid = \"steam:1\"\ntitle = \"S\"\n\
                    [[launch]]\nplatform = \"macos-arm64\"\nexec = \"s\"\n";
        assert!(matches!(
            GameManifest::parse(only),
            Err(ManifestProblem::NeedsUpdate(_))
        ));
    }

    #[test]
    fn a_saves_list_is_refused_by_name() {
        // The saves field is gone: everything a game writes goes to the card.
        let m = invalid(&GAME.replace("disc = [1, 2]", "saves = [\"home/x\"]"));
        assert!(m.contains("`saves`"), "{m}");
    }

    #[test]
    fn version_is_free_text() {
        let m =
            GameManifest::parse(&GAME.replace("disc = [1, 2]", "version = \"1.6.15\"")).unwrap();
        assert_eq!(m.version.as_deref(), Some("1.6.15"));
        assert!(m.to_toml().contains("version = \"1.6.15\""));
    }

    #[test]
    fn the_tree_holds_only_readable_files_and_folders() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::create_dir_all(root.join("game")).unwrap();
        std::fs::create_dir_all(root.join("extras")).unwrap();
        std::fs::write(root.join(GAME_MANIFEST), "x").unwrap();
        std::fs::write(root.join("game/a"), "x").unwrap();
        std::fs::write(root.join("extras/SHA256SUMS"), "x").unwrap();
        assert_eq!(GameManifest::check_tree(root), Vec::<String>::new());
        symlink("/etc/hostname", root.join("game/link")).unwrap();
        std::fs::write(root.join("notes.txt"), "x").unwrap();
        std::fs::write(root.join("game/private"), "x").unwrap();
        std::fs::set_permissions(
            root.join("game/private"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        let p = GameManifest::check_tree(root).join("\n");
        assert!(p.contains("game/link: a symlink"), "{p}");
        assert!(p.contains("notes.txt: not part of a game disc"), "{p}");
        assert!(p.contains("game/private: file not readable"), "{p}");
    }

    #[test]
    fn the_id_must_follow_the_grammar() {
        for bad in ["5f0c7a52-3b1e-4d8a-9c62-0e4b7d1f9a33", "steam:", "Steam:1"] {
            let m = invalid(&GAME.replace("steam:413150", bad));
            assert!(m.contains("id"), "{bad}: {m}");
        }
        let m = GameManifest::parse(&GAME.replace("steam:413150", "steam:22300+ttw")).unwrap();
        assert_eq!(m.id.save_folder(), "steam-22300+ttw");
    }

    #[test]
    fn launch_targets_must_exist_inside_game() {
        let dir = tempfile::tempdir().unwrap();
        let m = GameManifest::parse(GAME).unwrap();
        assert!(m.check_launch_targets(dir.path()).is_err());
        std::fs::create_dir(dir.path().join("game")).unwrap();
        let err = m.check_launch_targets(dir.path()).unwrap_err();
        assert!(err.contains("does not exist"), "{err}");
        std::fs::write(dir.path().join("game/Stardew Valley"), "").unwrap();
        std::fs::write(dir.path().join("game/Stardew Valley.exe"), "").unwrap();
        m.check_launch_targets(dir.path()).unwrap();
        // A symlink leading out of game/ is refused.
        std::fs::write(dir.path().join("outside"), "").unwrap();
        std::fs::remove_file(dir.path().join("game/Stardew Valley")).unwrap();
        std::os::unix::fs::symlink("../outside", dir.path().join("game/Stardew Valley")).unwrap();
        assert!(
            m.check_launch_targets(dir.path())
                .unwrap_err()
                .contains("leaves game/")
        );
    }

    #[test]
    fn art_sizes_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let art = dir.path().join("art");
        std::fs::create_dir(&art).unwrap();
        let png = |name: &str, w: u32, h: u32| {
            let mut b = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            b.extend(w.to_be_bytes());
            b.extend(h.to_be_bytes());
            std::fs::write(art.join(name), b).unwrap();
        };
        assert!(GameManifest::check_art(dir.path()).is_empty());
        png("title.png", 800, 300);
        png("label.png", 2835, 2835);
        png("icon.png", 512, 512);
        png("backdrop.png", 3840, 2160);
        assert!(GameManifest::check_art(dir.path()).is_empty());
        // The backdrop is 16:9 and at least 1920 wide.
        png("backdrop.png", 1920, 1200);
        assert_eq!(GameManifest::check_art(dir.path()).len(), 1);
        png("backdrop.png", 1280, 720);
        assert_eq!(GameManifest::check_art(dir.path()).len(), 1);
        png("backdrop.png", 1920, 1080);
        assert!(GameManifest::check_art(dir.path()).is_empty());
        png("icon.png", 512, 256);
        assert_eq!(GameManifest::check_art(dir.path()).len(), 1);
        png("icon.png", 2048, 2048);
        assert_eq!(GameManifest::check_art(dir.path()).len(), 1);
        png("icon.png", 256, 256);
        png("label.png", 100, 100);
        png("title.png", 4096, 300);
        assert_eq!(GameManifest::check_art(dir.path()).len(), 2);
        std::fs::write(art.join("title.png"), "no").unwrap();
        assert_eq!(GameManifest::check_art(dir.path()).len(), 2);
    }

    #[test]
    fn parses_video_headers() {
        let h = VideoHeader::parse(
            r#"{"ndu": "0.1-dev", "id": "2B9E6D40-1C7A-4F3E-A8D5-6E0F9B2C4A11", "title": "DB", "titles": {}, "main": "x"}"#,
        )
        .unwrap();
        assert_eq!(h.id, "2b9e6d40-1c7a-4f3e-a8d5-6e0f9b2c4a11");
        assert!(matches!(
            VideoHeader::parse(r#"{"ndu": "1.0", "id": "x", "title": "DB"}"#),
            Err(ManifestProblem::NeedsUpdate(_))
        ));
        assert!(matches!(
            VideoHeader::parse(r#"{"ndu": "0.1-dev", "id": "x", "title": "DB"}"#),
            Err(ManifestProblem::Invalid(_))
        ));
    }

    #[test]
    fn args_and_a_registry_file_are_read_and_checked() {
        let m = GameManifest::parse(
            r#"novadisc = 1
id = "gog:1"
title = "G"
[[launch]]
platform = "windows-x86_64"
exec = "Game/player.exe"
args = ["xlogo1.avi", "battlegrounds_x1.exe"]
registry = "novadisc-registry.reg"
"#,
        )
        .unwrap();
        assert_eq!(m.launch[0].args, ["xlogo1.avi", "battlegrounds_x1.exe"]);
        assert_eq!(
            m.launch[0].registry.as_deref(),
            Some("novadisc-registry.reg")
        );
        assert!(
            invalid(
                "novadisc = 1\nid = \"gog:1\"\ntitle = \"G\"\n[[launch]]\nplatform = \"linux-x86_64\"\nexec = \"g\"\nregistry = \"a.reg\"\n"
            )
            .contains("registry")
        );
        assert!(
            invalid(
                "novadisc = 1\nid = \"gog:1\"\ntitle = \"G\"\n[[launch]]\nplatform = \"windows-x86_64\"\nexec = \"g.exe\"\nregistry = \"../a.reg\"\n"
            )
            .contains("inside game/")
        );
    }

    #[test]
    fn registry_files_stay_under_software_and_get_the_game_path() {
        let ok = "\u{feff}Windows Registry Editor Version 5.00\r\n\r\n[HKEY_LOCAL_MACHINE\\Software\\Bethesda Softworks\\Fallout3]\r\n\"Installed Path\"=\"{game}\\\\\"\r\n";
        let text = check_registry_file(ok.as_bytes()).unwrap();
        let ready = registry_for_game(text, "Z:\\run\\g\\");
        assert!(
            ready.contains(r#""Installed Path"="Z:\\run\\g\\""#),
            "{ready}"
        );
        let bad = "Windows Registry Editor Version 5.00\n[HKEY_LOCAL_MACHINE\\System\\X]\n";
        assert!(check_registry_file(bad.as_bytes()).is_err());
        assert!(check_registry_file(b"REGEDIT4\n").is_err());
    }
}
