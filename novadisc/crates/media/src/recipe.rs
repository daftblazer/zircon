//! Recipes (`recipe.toml` in a disc kit, see `docs/disc-kits.md`): how a player's own copy of a
//! game becomes a NovaDisc, so every disc built from the same kit gets the same `id`.
//! [`build`] is the whole job; `novadisc-maker build` calls it.
//!
//! Nothing here knows a game system. A single file or a folder is matched by hashes; anything
//! else goes to the kit's prepare program, through a [`Preparer`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use novadisc_protocol::path::is_safe_relative;
use serde::Deserialize;

use crate::hash::{self};
use crate::manifest::{FORMAT, GameManifest, Launch};
use crate::{GameId, read_small};

/// The recipe `format` this code reads. Format 0 (saves, boot_files) is refused.
pub const RECIPE_FORMAT: i64 = 1;

#[derive(Debug, Clone, Deserialize)]
pub struct Recipe {
    pub format: i64,
    /// The kit's prepare program, relative to the kit.
    #[serde(default)]
    pub prepare: Option<String>,
    #[serde(default)]
    pub title: Vec<RecipeTitle>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RecipeTitle {
    pub id: GameId,
    pub title: String,
    /// Folder in the kit holding the disc's art (copied to `/art`).
    #[serde(default)]
    pub art: Option<String>,
    /// Folder in the kit of kit-written files copied into `game/` (never replacing one).
    #[serde(default)]
    pub extra: Option<String>,
    /// Settings changed in the game's ini files.
    #[serde(default)]
    pub ini: Vec<IniEdit>,
    /// Path on the disc → hash, checked after building.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub input: Vec<Input>,
    /// How the game starts: copied to the disc's `novadisc.toml`.
    #[serde(default)]
    pub launch: Vec<Launch>,
}

/// One ini setting: `key=value` in `[section]` of `file` (a disc path starting `game/`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct IniEdit {
    pub file: String,
    pub section: String,
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputKind {
    File,
    Folder,
    Prepare,
}

/// A copy of the game the recipe accepts.
#[derive(Debug, Clone, Deserialize)]
pub struct Input {
    pub name: String,
    pub kind: InputKind,
    /// `file`: the hash of the file. `prepare`: optional, for the prepare program.
    #[serde(default)]
    pub hash: Option<String>,
    /// `file`: its name in `game/`.
    #[serde(default)]
    pub dest: Option<String>,
    /// `folder`: paths in the folder → hash; all must match.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
    #[serde(default)]
    pub disc: Option<[u32; 2]>,
}

#[derive(Debug, thiserror::Error)]
pub enum RecipeError {
    #[error("{0} has no recipe.toml: this isn't a disc kit")]
    NoRecipe(String),
    #[error("recipe.toml: {0}")]
    Invalid(String),
    #[error("{dump} is not a copy this recipe knows. It accepts: {}", accepted.join("; "))]
    NoMatch { dump: String, accepted: Vec<String> },
    /// The prepare program looked at the copy and said why it isn't one it accepts.
    #[error("{0}")]
    NotAccepted(String),
    #[error("the kit's prepare program failed: {0}")]
    Prepare(String),
    #[error("{0} is not empty: build into an empty folder or a freshly formatted drive")]
    NotEmpty(String),
    #[error("{out} is inside {dump}: build somewhere outside your copy of the game")]
    InsideDump { out: String, dump: String },
    #[error("the built disc does not match the recipe: {0}")]
    Mismatch(String),
    #[error("the disc it made is invalid: {0}")]
    BadDisc(String),
    #[error("{what}: {source}")]
    Io {
        what: String,
        source: std::io::Error,
    },
}

fn io_err(what: impl Into<String>) -> impl FnOnce(std::io::Error) -> RecipeError {
    let what = what.into();
    move |source| RecipeError::Io { what, source }
}

fn valid_hash(h: &str) -> bool {
    hash::parse(h).is_some()
}

impl Recipe {
    /// `<kit-dir>/recipe.toml`, or `None` if the kit has none.
    pub fn load(kit_dir: &Path) -> Result<Option<Self>, RecipeError> {
        let path = kit_dir.join("recipe.toml");
        if !path.exists() {
            return Ok(None);
        }
        let text = read_small(&path).map_err(io_err(path.display().to_string()))?;
        Self::parse(&text).map(Some)
    }

    pub fn parse(text: &str) -> Result<Self, RecipeError> {
        let table: toml::Table = text
            .parse()
            .map_err(|e: toml::de::Error| RecipeError::Invalid(e.message().to_string()))?;
        match table.get("format") {
            Some(toml::Value::Integer(RECIPE_FORMAT)) => {}
            Some(toml::Value::Integer(0)) => {
                return Err(RecipeError::Invalid(
                    "format 0 is the old experimental recipe (saves, boot_files): \
                     rewrite it as format 1 with [[title.launch]] entries"
                        .into(),
                ));
            }
            Some(toml::Value::Integer(f)) => {
                return Err(RecipeError::Invalid(format!(
                    "format {f} is newer than this tool reads ({RECIPE_FORMAT})"
                )));
            }
            _ => return Err(RecipeError::Invalid("format must be 1".into())),
        }
        let r: Recipe = table
            .try_into()
            .map_err(|e: toml::de::Error| RecipeError::Invalid(e.message().to_string()))?;
        r.validate()?;
        Ok(r)
    }

    /// The `kind = "prepare"` input `name` of title `id`, if there is one.
    pub fn prepare_input(&self, id: &str, name: &str) -> Option<Match> {
        let ti = self.title.iter().position(|t| t.id.as_str() == id)?;
        let ii = self.title[ti]
            .input
            .iter()
            .position(|i| i.kind == InputKind::Prepare && i.name == name)?;
        Some(Match {
            title: ti,
            input: ii,
        })
    }

    /// "Title (input)" for every input, for "it accepts:" messages.
    pub fn accepted(&self) -> Vec<String> {
        self.title
            .iter()
            .flat_map(|t| {
                t.input
                    .iter()
                    .map(move |i| format!("{} ({})", t.title, i.name))
            })
            .collect()
    }

    fn validate(&self) -> Result<(), RecipeError> {
        let bad = |m: String| Err(RecipeError::Invalid(m));
        if self
            .prepare
            .as_deref()
            .is_some_and(|p| !is_safe_relative(p))
        {
            return bad("prepare must be a relative path inside the kit".into());
        }
        if self.title.is_empty() {
            return bad("no [[title]]".into());
        }
        for t in &self.title {
            let name = &t.title;
            if t.extra.as_deref().is_some_and(|a| !is_safe_relative(a)) {
                return bad(format!(
                    "{name}: extra must be a relative path inside the kit"
                ));
            }
            for e in &t.ini {
                let inside = e.file.strip_prefix("game/").is_some_and(is_safe_relative);
                if !inside || e.section.contains(']') || e.key.is_empty() || e.key.contains('=') {
                    return bad(format!(
                        "{name}: [[title.ini]] needs a file inside game/, a section and a key"
                    ));
                }
                if [&e.section, &e.key, &e.value]
                    .iter()
                    .any(|v| v.contains(['\n', '\r']))
                {
                    return bad(format!("{name}: [[title.ini]] values are one line each"));
                }
            }
            if t.art.as_deref().is_some_and(|a| !is_safe_relative(a)) {
                return bad(format!(
                    "{name}: art must be a relative path inside the kit"
                ));
            }
            for p in t.files.keys() {
                if !is_safe_relative(p) {
                    return bad(format!("{name}: \"{p}\" must be a relative path"));
                }
            }
            if let Some((p, _)) = t.files.iter().find(|(_, h)| !valid_hash(h)) {
                return bad(format!(
                    "{name}: the hash of \"{p}\" must be sha1:<hex> or blake3:<hex>"
                ));
            }
            // Title, id and the launch entries are exactly what the disc's manifest checks.
            GameManifest {
                novadisc: FORMAT,
                id: t.id.clone(),
                title: t.title.clone(),
                version: None,
                part: Vec::new(),
                skipped: Vec::new(),
                disc: None,
                launch: t.launch.clone(),
            }
            .validate()
            .map_err(|e| RecipeError::Invalid(format!("{name}: {e}")))?;
            if t.input.is_empty() {
                return bad(format!("{name}: no [[title.input]]"));
            }
            for i in &t.input {
                let what = format!("{name}, input \"{}\"", i.name);
                if let Some([n, total]) = i.disc
                    && (n == 0 || n > total)
                {
                    return bad(format!(
                        "{what}: disc must be [n, total] with 1 <= n <= total"
                    ));
                }
                if i.hash.as_deref().is_some_and(|h| !valid_hash(h)) {
                    return bad(format!(
                        "{what}: hash must be \"sha1:...\" or \"blake3:...\""
                    ));
                }
                match i.kind {
                    InputKind::File => {
                        if i.hash.is_none() {
                            return bad(format!(
                                "{what}: needs hash = \"sha1:...\" or \"blake3:...\""
                            ));
                        }
                        if !i.dest.as_deref().is_some_and(is_safe_relative) {
                            return bad(format!(
                                "{what}: a file input needs dest = \"<name in game/>\""
                            ));
                        }
                    }
                    InputKind::Folder => {
                        if i.files.is_empty() {
                            return bad(format!("{what}: a folder input needs files = {{ ... }}"));
                        }
                        for (p, h) in &i.files {
                            if !is_safe_relative(p) || !valid_hash(h) {
                                return bad(format!("{what}: bad entry \"{p}\""));
                            }
                        }
                    }
                    InputKind::Prepare => {
                        if self.prepare.is_none() {
                            return bad(format!(
                                "{what}: kind = \"prepare\" needs prepare = \"bin/<program>\" \
                                 at the top of the recipe"
                            ));
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Which title and input of a recipe a copy is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Match {
    pub title: usize,
    pub input: usize,
}

/// Matches a single copy (a file or a folder) against the built-in `file` and `folder` inputs.
/// Hashes each file at most once per algorithm. `None`: no built-in input matches.
pub fn identify_builtin(recipe: &Recipe, dump: &Path) -> Result<Option<Match>, RecipeError> {
    let is_dir = dump.is_dir();
    let mut cache: BTreeMap<(PathBuf, &'static str), String> = BTreeMap::new();
    let mut hash_of = |path: &Path, spec: &str| -> Result<bool, RecipeError> {
        let (algo, want) = hash::parse(spec).expect("validated");
        let key = (path.to_path_buf(), algo.name());
        if !cache.contains_key(&key) {
            if !path.is_file() {
                return Ok(false);
            }
            let got = hash::file(algo, path).map_err(io_err(path.display().to_string()))?;
            cache.insert(key.clone(), got);
        }
        Ok(cache[&key] == want)
    };
    for (ti, t) in recipe.title.iter().enumerate() {
        for (ii, i) in t.input.iter().enumerate() {
            let hit = match (i.kind, is_dir) {
                (InputKind::Folder, true) => {
                    let mut all = true;
                    for (p, h) in &i.files {
                        if !hash_of(&dump.join(p), h)? {
                            all = false;
                            break;
                        }
                    }
                    all
                }
                (InputKind::File, false) => hash_of(dump, i.hash.as_deref().expect("validated"))?,
                _ => false,
            };
            if hit {
                return Ok(Some(Match {
                    title: ti,
                    input: ii,
                }));
            }
        }
    }
    Ok(None)
}

/// Runs a kit's prepare program (see "Prepare programs" in `docs/disc-kits.md`); the maker's
/// `HostPreparer` runs it on the host, tests use fakes.
pub trait Preparer {
    /// `identify`: `Ok((title id, input name))`, or `Err(message)` when the program doesn't
    /// accept the inputs.
    fn identify(&mut self, inputs: &[PathBuf]) -> Result<(String, String), String>;

    /// `build`: writes the game's files into `out` (empty). `progress` gets its progress events.
    fn build(
        &mut self,
        inputs: &[PathBuf],
        title: &str,
        input: &str,
        out: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<(), String>;
}

/// What [`build`] is doing, for a progress display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    Identifying,
    Unpacking,
    /// A progress event from the kit's prepare program.
    Preparing {
        message: String,
        done: Option<u64>,
        total: Option<u64>,
    },
    Checking,
}

/// What a freshly formatted drive may already hold: allowed in the target, and never touched.
const FORMAT_LEFTOVERS: [&str; 2] = ["System Volume Information", "lost+found"];

/// Everything [`build`] writes in the target, and so all it removes when it fails.
const WRITTEN: [&str; 3] = ["novadisc.toml", "art", "game"];

/// Is `out` (which may not exist yet) `dir` or inside it?
fn is_inside(out: &Path, dir: &Path) -> bool {
    let Ok(dir) = std::fs::canonicalize(dir) else {
        return false;
    };
    // Resolve the nearest part of `out` that exists, then add back the rest.
    let mut rest = Vec::new();
    let mut p = std::path::absolute(out).unwrap_or_else(|_| out.to_path_buf());
    let base = loop {
        if let Ok(c) = std::fs::canonicalize(&p) {
            break c;
        }
        match (p.file_name(), p.parent()) {
            (Some(name), Some(parent)) => {
                rest.push(name.to_owned());
                p = parent.to_path_buf();
            }
            _ => return false,
        }
    };
    rest.iter()
        .rev()
        .fold(base, |a, n| a.join(n))
        .starts_with(&dir)
}

/// The disc [`build`] made.
#[derive(Debug, Clone)]
pub struct Built {
    pub manifest: GameManifest,
    /// The recipe input the copy matched.
    pub input: String,
}

/// Builds a game disc in `out` from the kit `kit_dir` and the player's own copy of the game
/// (`dumps`: one file or folder, or several for the prepare program), as `kit_dir/recipe.toml`
/// says. `preparer` runs the kit's prepare program; without one, only the built-in `file` and
/// `folder` inputs work. `out` must be missing, empty, or a freshly formatted drive (see
/// [`FORMAT_LEFTOVERS`]), and not inside a copy.
pub fn build(
    kit_dir: &Path,
    dumps: &[PathBuf],
    out: &Path,
    mut preparer: Option<&mut dyn Preparer>,
    mut progress: impl FnMut(Progress),
) -> Result<Built, RecipeError> {
    let recipe = Recipe::load(kit_dir)?
        .ok_or_else(|| RecipeError::NoRecipe(kit_dir.display().to_string()))?;
    let no_match = || RecipeError::NoMatch {
        dump: dumps
            .iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join(" + "),
        accepted: recipe.accepted(),
    };
    if dumps.is_empty() {
        return Err(no_match());
    }
    if out.exists()
        && std::fs::read_dir(out)
            .map_err(io_err(out.display().to_string()))?
            .flatten()
            .any(|e| !FORMAT_LEFTOVERS.iter().any(|l| e.file_name() == *l))
    {
        return Err(RecipeError::NotEmpty(out.display().to_string()));
    }
    // Writing a folder into itself would never end.
    if let Some(d) = dumps.iter().find(|d| d.is_dir() && is_inside(out, d)) {
        return Err(RecipeError::InsideDump {
            out: out.display().to_string(),
            dump: d.display().to_string(),
        });
    }

    progress(Progress::Identifying);
    let builtin = match dumps {
        [one] => identify_builtin(&recipe, one)?,
        _ => None,
    };
    let (m, prepared) = match (builtin, recipe.prepare.is_some(), preparer.as_deref_mut()) {
        (Some(m), _, _) => (m, false),
        (None, true, Some(p)) => {
            let (id, name) = p.identify(dumps).map_err(RecipeError::NotAccepted)?;
            let m = recipe.prepare_input(&id, &name).ok_or_else(|| {
                RecipeError::Prepare(format!(
                    "it named title {id}, input \"{name}\", which isn't a kind = \"prepare\" \
                     input of the recipe"
                ))
            })?;
            (m, true)
        }
        (None, true, None) => {
            return Err(RecipeError::Prepare(
                "this kit needs its prepare program to read your copy, and none can be run here"
                    .into(),
            ));
        }
        (None, false, _) => return Err(no_match()),
    };
    let title = &recipe.title[m.title];
    let input = &title.input[m.input];
    let source = match prepared {
        true => Source::Prepare(preparer.expect("checked above"), dumps),
        false => Source::Builtin(input, &dumps[0]),
    };
    let manifest = match write_disc(kit_dir, title, input, source, out, &mut progress) {
        Ok(m) => m,
        Err(e) => {
            // Leave `out` as it was rather than half a disc, removing only what we wrote:
            // a drive's own folders (`FORMAT_LEFTOVERS`) stay.
            for name in WRITTEN {
                let p = out.join(name);
                let _ = if p.is_dir() {
                    std::fs::remove_dir_all(&p)
                } else {
                    std::fs::remove_file(&p)
                };
            }
            return Err(e);
        }
    };
    Ok(Built {
        manifest,
        input: input.name.clone(),
    })
}

/// Copies the kit's own files into `game/`; a file the copy already has is an error.
fn add_extra(from: &Path, game: &Path) -> Result<(), RecipeError> {
    for entry in std::fs::read_dir(from).map_err(io_err(from.display().to_string()))? {
        let entry = entry.map_err(io_err(from.display().to_string()))?;
        let to = game.join(entry.file_name());
        let ty = entry
            .file_type()
            .map_err(io_err(from.display().to_string()))?;
        if ty.is_dir() {
            std::fs::create_dir_all(&to).map_err(io_err(to.display().to_string()))?;
            add_extra(&entry.path(), &to)?;
        } else if ty.is_file() {
            if to.exists() {
                return Err(RecipeError::BadDisc(format!(
                    "the kit's extra file {} would replace one of the game's files",
                    to.display()
                )));
            }
            std::fs::copy(entry.path(), &to).map_err(io_err(to.display().to_string()))?;
        }
    }
    Ok(())
}

/// `rel` (`/` separators) under `root`, each part matched ignoring letter case when the exact
/// name is missing (Windows games name their files in any case). `None` when nothing matches.
pub fn find_ignoring_case(root: &Path, rel: &str) -> Option<PathBuf> {
    let mut dir = root.to_path_buf();
    for part in rel.split('/').filter(|p| !p.is_empty()) {
        if dir.join(part).exists() {
            dir.push(part);
            continue;
        }
        let name = std::fs::read_dir(&dir)
            .ok()?
            .flatten()
            .map(|e| e.file_name())
            .find(|n| n.to_string_lossy().eq_ignore_ascii_case(part))?;
        dir.push(name);
    }
    Some(dir)
}

/// `text` with `key=value` set in `[section]` (both matched ignoring case): the first such line
/// replaced, or added at the end of the section, or the section added at the end. Line endings
/// follow the file's.
pub fn set_ini(text: &str, section: &str, key: &str, value: &str) -> String {
    let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let line = format!("{key}={value}");
    let is_header = |l: &str| l.trim_start().starts_with('[');
    let header_of = |l: &str| {
        l.trim()
            .strip_prefix('[')
            .and_then(|r| r.split_once(']'))
            .map(|(n, _)| n.trim().to_string())
    };
    let start = lines
        .iter()
        .position(|l| header_of(l).is_some_and(|n| n.eq_ignore_ascii_case(section)));
    match start {
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{section}]"));
            lines.push(line);
        }
        Some(h) => {
            let end = lines[h + 1..]
                .iter()
                .position(|l| is_header(l))
                .map_or(lines.len(), |i| h + 1 + i);
            let found = (h + 1..end).find(|&i| {
                lines[i]
                    .split_once('=')
                    .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
            });
            match found {
                Some(i) => lines[i] = line,
                None => {
                    // After the section's last non-blank line.
                    let mut at = end;
                    while at > h + 1 && lines[at - 1].trim().is_empty() {
                        at -= 1;
                    }
                    lines.insert(at, line);
                }
            }
        }
    }
    let mut out = lines.join(nl);
    if text.ends_with('\n') || text.is_empty() {
        out.push_str(nl);
    }
    out
}

/// Where the game's files come from.
enum Source<'a> {
    Builtin(&'a Input, &'a Path),
    Prepare(&'a mut dyn Preparer, &'a [PathBuf]),
}

fn write_disc(
    kit_dir: &Path,
    title: &RecipeTitle,
    input: &Input,
    source: Source,
    out: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<GameManifest, RecipeError> {
    if let Some(a) = &title.art {
        let art_from = kit_dir.join(a);
        if art_from.is_dir() {
            crate::copy::copy_tree(&art_from, &out.join("art"))
                .map_err(io_err("copying the art"))?;
        }
    }

    progress(Progress::Unpacking);
    let game = out.join("game");
    std::fs::create_dir_all(&game).map_err(io_err(game.display().to_string()))?;
    match source {
        Source::Builtin(input, dump) => match input.kind {
            InputKind::File => {
                let to = game.join(input.dest.as_deref().expect("validated"));
                if let Some(parent) = to.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(io_err(parent.display().to_string()))?;
                }
                std::fs::copy(dump, &to).map_err(io_err("copying the game"))?;
            }
            InputKind::Folder => {
                crate::copy::copy_tree(dump, &game).map_err(io_err("copying the game"))?;
            }
            InputKind::Prepare => unreachable!("not built-in"),
        },
        Source::Prepare(p, dumps) => {
            p.build(dumps, title.id.as_str(), &input.name, &game, progress)
                .map_err(RecipeError::Prepare)?;
        }
    }

    if let Some(e) = &title.extra {
        let from = kit_dir.join(e);
        if from.is_dir() {
            add_extra(&from, &game)?;
        }
    }
    for e in &title.ini {
        let rel = e.file.strip_prefix("game/").expect("validated");
        let path = find_ignoring_case(&game, rel)
            .ok_or_else(|| RecipeError::BadDisc(format!("{}: not in the copy", e.file)))?;
        let text = std::fs::read(&path).map_err(io_err(e.file.clone()))?;
        let text = String::from_utf8_lossy(&text);
        std::fs::write(&path, set_ini(&text, &e.section, &e.key, &e.value))
            .map_err(io_err(e.file.clone()))?;
    }

    progress(Progress::Checking);
    for (p, h) in &title.files {
        let (algo, want) = hash::parse(h).expect("validated");
        let got = hash::file(algo, &out.join(p)).ok();
        if got.as_deref() != Some(want.as_str()) {
            return Err(RecipeError::Mismatch(p.clone()));
        }
    }
    let manifest = GameManifest {
        novadisc: FORMAT,
        id: title.id.clone(),
        title: title.title.clone(),
        version: None,
        part: Vec::new(),
        skipped: Vec::new(),
        disc: input.disc,
        launch: title.launch.clone(),
    };
    let text = format!(
        "# NovaDisc manifest, see docs/disc-format.md (input: {}).\n{}",
        input.name,
        manifest.to_toml()
    );
    GameManifest::parse(&text).map_err(|e| RecipeError::BadDisc(e.to_string()))?;
    std::fs::write(out.join("novadisc.toml"), text).map_err(io_err("writing novadisc.toml"))?;
    // The launch targets must exist now, and the art must be right.
    manifest
        .check_launch_targets(out)
        .map_err(RecipeError::BadDisc)?;
    if let Some(problem) = GameManifest::check_art(out).into_iter().next() {
        return Err(RecipeError::BadDisc(problem));
    }
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "gog:1000000001";

    fn blake3(b: &[u8]) -> String {
        format!("blake3:{}", blake3::hash(b).to_hex())
    }

    fn recipe_for(extra_launch: &str) -> String {
        format!(
            r#"format = 1
prepare = "bin/prepare"

[[title]]
id = "{ID}"
title = "Starlight Courier"
art = "art"

[title.files]
"game/files/b.bin" = "{b}"

[[title.launch]]
platform = "linux-x86_64"
exec = "{extra_launch}"

[[title.input]]
name = "Disc image"
kind = "prepare"

[[title.input]]
name = "Extracted files"
kind = "folder"
files = {{ "files/b.bin" = "{b}" }}
disc = [2, 2]
"#,
            b = blake3(b"hey"),
        )
    }

    fn kit(dir: &Path, recipe: &str) {
        std::fs::create_dir_all(dir.join("art")).unwrap();
        std::fs::write(dir.join("recipe.toml"), recipe).unwrap();
    }

    fn extracted(dir: &Path) {
        std::fs::create_dir_all(dir.join("files")).unwrap();
        std::fs::write(dir.join("files/b.bin"), b"hey").unwrap();
        std::fs::write(dir.join("run.sh"), b"#!/bin/sh\n").unwrap();
    }

    struct Fake;

    impl Preparer for Fake {
        fn identify(&mut self, inputs: &[PathBuf]) -> Result<(String, String), String> {
            match inputs {
                [one] if one.extension().is_some_and(|e| e == "iso") => {
                    Ok((ID.to_string(), "Disc image".into()))
                }
                _ => Err("Not a disc this kit supports".into()),
            }
        }

        fn build(
            &mut self,
            _inputs: &[PathBuf],
            title: &str,
            input: &str,
            out: &Path,
            _progress: &mut dyn FnMut(Progress),
        ) -> Result<(), String> {
            assert_eq!((title, input), (ID, "Disc image"));
            extracted(out);
            Ok(())
        }
    }

    #[test]
    fn two_players_build_the_same_disc() {
        let t = tempfile::tempdir().unwrap();
        let k = t.path().join("kit");
        kit(&k, &recipe_for("run.sh"));
        let folder = t.path().join("extracted");
        extracted(&folder);
        let iso = t.path().join("my.iso");
        std::fs::write(&iso, "x").unwrap();

        let a = build(&k, &[folder], &t.path().join("a"), None, |_| {}).unwrap();
        let b = build(&k, &[iso], &t.path().join("b"), Some(&mut Fake), |_| {}).unwrap();
        assert_eq!(a.manifest.id, ID);
        assert_eq!(a.manifest.id, b.manifest.id);
        assert_eq!(a.manifest.disc, Some([2, 2]));
        assert_eq!(b.manifest.disc, None);
        assert_eq!(a.input, "Extracted files");
        let m = GameManifest::load(&t.path().join("b")).unwrap();
        assert_eq!(m.title, "Starlight Courier");
        assert_eq!(m.launch[0].exec, "run.sh");
    }

    #[test]
    fn refusals() {
        let t = tempfile::tempdir().unwrap();
        let k = t.path().join("kit");
        kit(&k, &recipe_for("run.sh"));
        let folder = t.path().join("extracted");
        extracted(&folder);
        // Wrong copy: the kit lists what it accepts.
        let other = t.path().join("other");
        std::fs::create_dir(&other).unwrap();
        let e = build(&k, &[other], &t.path().join("o1"), Some(&mut Fake), |_| {}).unwrap_err();
        assert!(matches!(e, RecipeError::NotAccepted(_)), "{e}");
        // Without a prepare program the refusal lists what the kit accepts.
        let k3 = t.path().join("kit3");
        kit(
            &k3,
            &recipe_for("run.sh")
                .replace("prepare = \"bin/prepare\"\n", "")
                .replace(
                    "[[title.input]]\nname = \"Disc image\"\nkind = \"prepare\"\n",
                    "",
                ),
        );
        let e = build(
            &k3,
            &[t.path().join("other")],
            &t.path().join("o1"),
            None,
            |_| {},
        )
        .unwrap_err();
        assert!(e.to_string().contains("Extracted files"), "{e}");
        // Output must be empty, and not inside the copy.
        let used = t.path().join("used");
        std::fs::create_dir(&used).unwrap();
        std::fs::write(used.join("x"), "").unwrap();
        assert!(matches!(
            build(&k, std::slice::from_ref(&folder), &used, None, |_| {}),
            Err(RecipeError::NotEmpty(_))
        ));
        assert!(matches!(
            build(
                &k,
                std::slice::from_ref(&folder),
                &folder.join("out"),
                None,
                |_| {}
            ),
            Err(RecipeError::InsideDump { .. })
        ));
        // A launch target the build did not produce fails, and leaves nothing behind.
        let k2 = t.path().join("kit2");
        kit(&k2, &recipe_for("missing.sh"));
        let out = t.path().join("o2");
        let e = build(&k2, std::slice::from_ref(&folder), &out, None, |_| {}).unwrap_err();
        assert!(matches!(e, RecipeError::BadDisc(_)), "{e}");
        assert!(!out.join("game").exists());
        // A copy that differs from the recipe's hash is a mismatch.
        std::fs::write(folder.join("files/b.bin"), b"changed").unwrap();
        assert!(matches!(
            build(&k3, &[folder], &t.path().join("o3"), None, |_| {}),
            Err(RecipeError::NoMatch { .. })
        ));
    }

    #[test]
    fn old_and_bad_recipes_are_refused() {
        let old = recipe_for("run.sh").replace("format = 1", "format = 0");
        let e = Recipe::parse(&old).unwrap_err().to_string();
        assert!(e.contains("old experimental"), "{e}");
        assert!(
            Recipe::parse(
                &recipe_for("run.sh")
                    .replace("platform = \"linux-x86_64\"", "platform = \"amiga\"")
            )
            .is_err()
        );
        assert!(
            Recipe::parse(&recipe_for("run.sh").replace("[[title.launch]]", "[[title.nope]]"))
                .is_err()
        );
    }

    #[test]
    fn a_file_input_lands_in_game() {
        let t = tempfile::tempdir().unwrap();
        let k = t.path().join("kit");
        let rom = t.path().join("rom.bin");
        std::fs::write(&rom, b"rom").unwrap();
        kit(
            &k,
            &format!(
                "format = 1\n[[title]]\nid = \"{ID}\"\ntitle = \"T\"\n\
                 [[title.launch]]\nplatform = \"windows-x86_64\"\nexec = \"g.exe\"\n\
                 [[title.input]]\nname = \"ROM\"\nkind = \"file\"\nhash = \"{}\"\ndest = \"g.exe\"\n",
                blake3(b"rom")
            ),
        );
        let out = t.path().join("out");
        build(&k, &[rom], &out, None, |_| {}).unwrap();
        assert_eq!(std::fs::read(out.join("game/g.exe")).unwrap(), b"rom");
    }

    #[test]
    fn ini_settings_are_replaced_added_or_get_their_section() {
        let ini = "[Engine]\r\nA=1\r\n\r\n[FirstRun]\r\nFirstRun=0\r\n";
        assert_eq!(
            set_ini(ini, "firstrun", "FIRSTRUN", "1100"),
            "[Engine]\r\nA=1\r\n\r\n[FirstRun]\r\nFIRSTRUN=1100\r\n"
        );
        assert_eq!(
            set_ini(ini, "Engine", "B", "2"),
            "[Engine]\r\nA=1\r\nB=2\r\n\r\n[FirstRun]\r\nFirstRun=0\r\n"
        );
        assert_eq!(
            set_ini("[A]\nx=1\n", "B", "y", "2"),
            "[A]\nx=1\n\n[B]\ny=2\n"
        );
    }

    #[test]
    fn paths_are_found_ignoring_case() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("System")).unwrap();
        std::fs::write(d.path().join("System/DeusEx.ini"), "").unwrap();
        assert_eq!(
            find_ignoring_case(d.path(), "system/deusex.INI"),
            Some(d.path().join("System/DeusEx.ini"))
        );
        assert_eq!(find_ignoring_case(d.path(), "system/nope.ini"), None);
    }
}
