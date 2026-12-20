//! Laying out NovaDisc media in a folder (which is then copied to a stick or card, or burned):
//! building a game disc from a disc kit, new game discs, checks, file hashes, memory
//! cards. The `novadisc-maker` command and disc-making apps use it.

pub mod gog;
pub mod icon;
pub mod prepare;
pub mod store_id;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use novadisc_media::copy::copy_tree;
use novadisc_media::hash::{self, Algo};
use novadisc_media::recipe::{Preparer, Progress, RecipeError};
use novadisc_media::{CardManifest, GameId, GameManifest, Launch, MediumKind, Platform};
use prepare::HostPreparer;

/// What [`check`] found.
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct CheckReport {
    /// `game`, `card`, or `none` (nothing of ours).
    pub kind: String,
    pub title: String,
    pub ok: bool,
    /// What was found, one finding per line.
    pub lines: Vec<String>,
}

/// The game id given with `--id`, or a new `uuid:` one (a game from no store).
pub fn pick_game_id(id: Option<String>) -> Result<GameId> {
    match id {
        Some(i) => GameId::parse(&i).map_err(anyhow::Error::msg),
        None => Ok(GameId::new_uuid()),
    }
}

/// Makes `out`, which must be missing or empty.
pub fn prepare_out(out: &Path) -> Result<()> {
    if out.exists() && std::fs::read_dir(out)?.next().is_some() {
        bail!("{} is not empty", out.display());
    }
    std::fs::create_dir_all(out)?;
    Ok(())
}

/// What a new game disc holds ([`new_game`]).
pub struct NewGame {
    pub title: String,
    /// The game's version on the disc (`version` in the manifest).
    pub version: Option<String>,
    pub id: Option<String>,
    pub disc: Option<[u32; 2]>,
    pub launch: Vec<Launch>,
    /// Copied into `game/`.
    pub from: Option<PathBuf>,
    /// A PNG for `art/icon.png`; without one the icon comes from a Windows launch target.
    pub icon: Option<PathBuf>,
    /// Files written into `game/` after the copy (path relative to `game/`, contents).
    pub extra: Vec<(String, Vec<u8>)>,
}

/// Lays out a game disc in `out` (missing or empty): `game/` from `from`, and a `novadisc.toml`
/// with the given launch entries. An `art/icon.png` comes from `g.icon` or, failing that, from
/// the resources of a Windows launch target; `note` gets one line saying where it came from.
pub fn new_game(out: &Path, g: NewGame, mut note: impl FnMut(&str)) -> Result<GameManifest> {
    if let Some(icon) = &g.icon {
        icon::check_icon_file(icon)?;
    }
    let manifest = GameManifest {
        novadisc: novadisc_media::manifest::FORMAT,
        id: pick_game_id(g.id)?,
        title: g.title,
        version: g.version,
        part: Vec::new(),
        skipped: Vec::new(),
        disc: g.disc,
        launch: g.launch,
    };
    manifest
        .validate()
        .map_err(|e| anyhow::anyhow!("the manifest would be invalid: {e}"))?;
    prepare_out(out)?;
    std::fs::create_dir_all(out.join("game"))?;
    if let Some(from) = &g.from {
        copy_tree(from, &out.join("game"))
            .with_context(|| format!("copying {}", from.display()))?;
    }
    for (rel, bytes) in &g.extra {
        let to = out.join("game").join(rel);
        if to.exists() {
            bail!("game/{rel} is already in the copy");
        }
        std::fs::write(&to, bytes).with_context(|| to.display().to_string())?;
    }
    if let Some(file) = &g.icon {
        let png = std::fs::read(file).with_context(|| file.display().to_string())?;
        icon::install(out, &png)?;
        note("icon: --icon file");
    } else if let Some(line) = icon::add_exe_fallback(out, &manifest.launch)? {
        note(&line);
    }
    write_manifest(out, &manifest)?;
    Ok(manifest)
}

/// Parses `platform=linux-x86_64,exec=Game[,protocol=0]`.
pub fn parse_launch(spec: &str) -> Result<Launch> {
    let mut exec = String::new();
    let mut platform = None;
    let mut protocol = None;
    let (mut args, mut registry) = (Vec::new(), None);
    for part in spec.split(',') {
        let (k, v) = part
            .split_once('=')
            .with_context(|| format!("\"{part}\" is not key=value"))?;
        match k {
            "platform" => {
                platform = Some(
                    serde_json::from_value::<Platform>(serde_json::json!(v))
                        .map_err(|_| anyhow::anyhow!("unknown platform \"{v}\""))?,
                )
            }
            "exec" => exec = v.into(),
            "args" => args = split_args(v),
            "registry" => registry = Some(v.to_string()),
            "protocol" => protocol = Some(v.parse().context("protocol must be a number")?),
            _ => bail!("unknown launch key \"{k}\""),
        }
    }
    Ok(Launch {
        platform: platform.context("a launch entry needs platform=")?,
        exec,
        args,
        registry,
        protocol,
    })
}

/// A command line split into arguments as Windows programs do it: by spaces, with `"..."`
/// grouping (GOG writes its play task arguments this way).
pub fn split_args(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut any) = (false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any || !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            c => cur.push(c),
        }
    }
    if any || !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Builds a game disc from a disc kit and the player's own copy (see `docs/disc-kits.md`).
/// Runs the kit's prepare program on the host when the copy needs it.
pub fn build_disc(
    kit_dir: &Path,
    from: &[PathBuf],
    out: &Path,
    log: impl FnMut(&str) + 'static,
    progress: impl FnMut(Progress),
) -> Result<novadisc_media::recipe::Built> {
    // A prepare program that can't be set up only matters if the copy needs it.
    let (mut preparer, why_not) = match HostPreparer::for_kit(kit_dir, log) {
        Ok(p) => (p, None),
        Err(e) => (None, Some(e)),
    };
    let result = novadisc_media::recipe::build(
        kit_dir,
        from,
        out,
        preparer.as_mut().map(|p| p as &mut dyn Preparer),
        progress,
    );
    match (result, why_not) {
        (Err(RecipeError::Prepare(_)), Some(why)) if preparer.is_none() => {
            bail!("the kit's prepare program can't run: {why}")
        }
        (r, _) => Ok(r?),
    }
}

/// Makes `root` (e.g. a freshly formatted stick) a memory card called `name`.
pub fn make_card(root: &Path, name: &str) -> Result<CardManifest> {
    if root.join("novadisc.toml").exists() {
        bail!("{} is a disc; a medium can't be both", root.display());
    }
    if root.join("card.toml").exists() {
        bail!("{} is already a memory card", root.display());
    }
    std::fs::create_dir_all(root)?;
    let card = CardManifest::new(name);
    std::fs::write(root.join("card.toml"), card.to_toml())?;
    Ok(card)
}

pub fn write_manifest(root: &Path, m: &GameManifest) -> Result<()> {
    let text = format!(
        "# NovaDisc manifest, see docs/disc-format.md. `id` must stay the same on every copy of this title.\n{}",
        m.to_toml()
    );
    GameManifest::parse(&text)
        .map_err(|e| anyhow::anyhow!("generated manifest is invalid: {e}"))?;
    std::fs::write(root.join("novadisc.toml"), text)?;
    Ok(())
}

fn files_under(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let p = e.path();
        if e.file_type()?.is_dir() {
            files_under(root, &p, out)?;
        } else if e.file_type()?.is_file() {
            let rel = p
                .strip_prefix(root)?
                .to_str()
                .context("non-UTF-8 file name")?
                .to_string();
            out.push(rel);
        }
    }
    Ok(())
}

/// The hash of every file under `dir`, as `"path" = "algo:hex"` lines for a recipe's
/// `[title.files]` or a folder input's `files` (paths relative to `dir`).
pub fn hash_lines(dir: &Path, algo: Algo) -> Result<Vec<String>> {
    let mut files = Vec::new();
    files_under(dir, dir, &mut files)?;
    files.sort();
    files
        .iter()
        .map(|f| Ok(format!("\"{f}\" = \"{}\"", hash::spec(algo, &dir.join(f))?)))
        .collect()
}

/// Checks a game disc or card at `root`: the manifest, that every launch target
/// exists inside `game/`, the art sizes.
pub fn check(root: &Path) -> Result<CheckReport> {
    let mut r = CheckReport::default();
    match novadisc_media::classify(root) {
        None | Some(MediumKind::Other) => {
            r.kind = "none".into();
            r.lines
                .push(format!("{}: no novadisc.toml or card.toml", root.display()));
        }
        Some(MediumKind::Card(c)) => {
            r.kind = "card".into();
            r.ok = c.is_ok();
            match c {
                Ok(c) => {
                    r.title = c.name.clone();
                    r.lines.push("memory card: OK".into());
                }
                Err(e) => r
                    .lines
                    .push(format!("memory card: invalid ({})", e.message())),
            }
        }
        Some(MediumKind::Game(Err(e))) => {
            r.kind = "game".into();
            r.lines.push(format!("manifest: {}", e.message()));
        }
        Some(MediumKind::Game(Ok(m))) => {
            r.kind = "game".into();
            r.title = m.title.clone();
            let mut problems = GameManifest::check_tree(root);
            problems.extend(GameManifest::check_art(root));
            problems.extend(m.check_parts(root));
            r.ok = problems.is_empty();
            r.lines.extend(problems);
            for why in &m.skipped {
                r.lines.push(format!(
                    "note: a launch entry with {why} is skipped by players that don't know it"
                ));
            }
            r.lines.push(format!(
                "game disc \"{}\" ({}): {} launch {}, {}",
                m.title,
                m.id,
                m.launch.len(),
                if m.launch.len() == 1 {
                    "entry"
                } else {
                    "entries"
                },
                if m.part.is_empty() {
                    "all present in game/".to_string()
                } else {
                    format!(
                        "disc {} of {}, {} of {} parts on it",
                        m.disc_number(),
                        m.disc.map_or(1, |d| d[1]),
                        m.parts_here().count(),
                        m.part.len()
                    )
                }
            ));
        }
    }
    Ok(r)
}
