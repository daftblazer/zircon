//! Update packages over HTTP(S) (see "Network" in `docs/repository-format.md`): an address of a
//! folder laid out like a drive's `updates/`, whose `index.toml` lists the packages. The server is
//! never trusted: only an index entry that would update something installed is downloaded, into a
//! cache folder laid out like a drive (`<cache>/updates/*.hpkg`); a package lands there only
//! once its whole file has been verified, and the console then treats the folder like any
//! other medium.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zircon_launch::version::dotted_cmp;

use crate::{Installed, Package, REPO_DIR, pack};

/// The listing the publisher keeps next to the packages.
pub const INDEX_FILE: &str = "index.toml";
/// The cache's name under the console's data folder; it is a medium root (`updates/` inside).
pub const CACHE_DIR: &str = "update-cache";
/// The file on a drive that carries an update address.
pub const SOURCE_FILE: &str = "zircon-update-source.txt";
/// A listing bigger than this is refused (hundreds of packages fit in a few kilobytes).
const MAX_INDEX: u64 = 1 << 20;
/// Longest address kept.
const MAX_SOURCE: usize = 300;
/// Room to keep free besides the package itself.
const SPARE: u64 = 64 << 20;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// A stalled transfer gives up after this long without a byte.
const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// One line of the listing. All of it is a hint from the server: the package's own signed header
/// decides, and a package that doesn't match its entry is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub file: String,
    pub size: u64,
    pub kind: String,
    pub id: String,
    pub version: String,
    pub arch: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    #[serde(default)]
    pub package: Vec<Entry>,
}

impl Index {
    /// The listing of `packages` (what `zircon-repo` writes), by file name.
    pub fn of(packages: &[Package]) -> Index {
        let mut package: Vec<Entry> = packages
            .iter()
            .map(|p| Entry {
                file: p.name(),
                size: p.size,
                kind: p.kind.clone(),
                id: p.id.clone(),
                version: p.version.clone(),
                arch: p.arch.clone(),
            })
            .collect();
        package.sort_by(|a, b| a.file.cmp(&b.file));
        Index { package }
    }

    /// Reads a listing; entries with a file name that isn't a plain package name are dropped.
    pub fn parse(text: &str) -> Result<Index, String> {
        let mut i: Index = toml::from_str(text).map_err(|e| format!("the listing: {e}"))?;
        i.package.retain(|e| plain_name(&e.file));
        Ok(i)
    }
}

/// Writes `<dir>/index.toml` for the packages in `dir`; returns how many it lists.
pub fn write_index(dir: &Path) -> Result<usize, String> {
    let (packages, _) = pack::scan_dir(dir);
    let text = toml::to_string(&Index::of(&packages)).map_err(|e| e.to_string())?;
    let (path, tmp) = (dir.join(INDEX_FILE), dir.join(format!(".{INDEX_FILE}.tmp")));
    std::fs::write(&tmp, text)
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(packages.len())
}

/// A file name that is safe to put in a URL and a folder: letters, digits and `._+-`.
fn plain_name(name: &str) -> bool {
    name.len() <= 200
        && name.ends_with(".hpkg")
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

/// An update address from the text of `zircon-update-source.txt`: its first line, an `http://`
/// or `https://` address with no login in it. Returned without a trailing slash.
pub fn parse_source(text: &str) -> Result<String, String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line.ok_or("the file is empty")?;
    let rest = line
        .strip_prefix("https://")
        .or_else(|| line.strip_prefix("http://"))
        .ok_or("the address must start with http:// or https://")?;
    let host = rest.split('/').next().unwrap_or_default();
    if host.is_empty() || host.contains('@') {
        return Err("the address has no host, or has a login in it".into());
    }
    if line.len() > MAX_SOURCE || line.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("not a usable address".into());
    }
    if line.contains(['?', '#']) {
        return Err("the address must be a folder, without ? or #".into());
    }
    Ok(line.trim_end_matches('/').to_string())
}

/// What to download: for each thing installed (the system included) on this CPU, the newest
/// entry that is newer than what's installed. Nothing new is ever fetched unasked.
pub fn select(index: &Index, installed: &Installed, host: &str) -> Vec<Entry> {
    let mut best: BTreeMap<(&str, &str), &Entry> = BTreeMap::new();
    for e in &index.package {
        if e.arch != host && e.arch != "any" {
            continue;
        }
        let Some(have) = installed.newest(&e.kind, &e.id) else {
            continue;
        };
        if dotted_cmp(&e.version, have).is_le() {
            continue;
        }
        let slot = best.entry((&e.kind, &e.id)).or_insert(e);
        if dotted_cmp(&e.version, &slot.version).is_gt() {
            *slot = e;
        }
    }
    best.into_values().cloned().collect()
}

/// What a fetch did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Fetched {
    /// Packages now in the cache, ready to be offered.
    pub ready: Vec<String>,
    /// Packages that came but were refused (damaged, tampered, not what the listing said).
    pub refused: Vec<String>,
    /// Packages that could not be finished this time (the transfer broke); a partial file stays
    /// to resume from.
    pub interrupted: Vec<String>,
}

/// Where a fetch is: package `done + 1` of `total` is being downloaded.
pub struct Progress<'a> {
    pub item: &'a str,
    pub done: u32,
    pub total: u32,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(READ_TIMEOUT))
        .http_status_as_error(false)
        .user_agent("zircon-updates")
        .build()
        .new_agent()
}

/// Fetches the listing at `base`, then the packages `select` picks, into `<cache>/updates/`.
/// `Err` only when the server can't be used at all (unreachable, no listing).
pub fn fetch(
    base: &str,
    installed: &Installed,
    host: &str,
    cache: &Path,
    progress: &mut dyn FnMut(Progress),
) -> Result<Fetched, String> {
    let agent = agent();
    let index = Index::parse(&get_text(&agent, &format!("{base}/{INDEX_FILE}"))?)?;
    let wanted = select(&index, installed, host);
    let dir = cache.join(REPO_DIR);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    prune(&dir, &wanted);
    let mut out = Fetched::default();
    let total = wanted.len() as u32;
    for (i, e) in wanted.iter().enumerate() {
        progress(Progress {
            item: &e.file,
            done: i as u32,
            total,
        });
        match download(&agent, base, e, &dir) {
            Ok(()) => out.ready.push(e.file.clone()),
            Err(Failure::Refused(why)) => out.refused.push(format!("{}: {why}", e.file)),
            Err(Failure::Interrupted(why)) => {
                out.interrupted.push(format!("{}: {why}", e.file));
            }
        }
    }
    Ok(out)
}

/// Removes what the cache holds that this fetch doesn't want (older versions, strays).
fn prune(dir: &Path, wanted: &[Entry]) {
    let keep: HashSet<String> = wanted
        .iter()
        .flat_map(|e| [e.file.clone(), format!("{}.part", e.file)])
        .collect();
    for f in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if !keep.contains(f.file_name().to_string_lossy().as_ref()) {
            let _ = std::fs::remove_file(f.path());
        }
    }
}

fn get_text(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let mut resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("can't reach the update server: {e}"))?;
    if resp.status().as_u16() != 200 {
        return Err(format!(
            "the update server answered {} for its listing",
            resp.status().as_u16()
        ));
    }
    let mut text = Vec::new();
    resp.body_mut()
        .as_reader()
        .take(MAX_INDEX + 1)
        .read_to_end(&mut text)
        .map_err(|e| format!("reading the listing: {e}"))?;
    if text.len() as u64 > MAX_INDEX {
        return Err("the update server's listing is too big".into());
    }
    String::from_utf8(text).map_err(|_| "the listing isn't text".into())
}

enum Failure {
    /// The package is wrong; nothing of it is kept.
    Refused(String),
    /// The transfer broke; what came is kept to resume.
    Interrupted(String),
}

/// Whether `path` already holds exactly the package `e` lists, verified.
fn cached(path: &Path, e: &Entry) -> bool {
    Package::open(path).is_ok_and(|p| matches_entry(&p, e).is_ok() && p.verify().is_ok())
}

fn matches_entry(p: &Package, e: &Entry) -> Result<(), String> {
    let same = p.kind == e.kind
        && p.id == e.id
        && p.version == e.version
        && p.arch == e.arch
        && p.size == e.size;
    if same {
        Ok(())
    } else {
        Err("the package isn't what the listing says".into())
    }
}

/// Downloads `e` into `dir`, resuming `<file>.part` when the server allows it. The package
/// appears under its own name only after its whole file has been checked.
fn download(agent: &ureq::Agent, base: &str, e: &Entry, dir: &Path) -> Result<(), Failure> {
    let (dest, part) = (dir.join(&e.file), dir.join(format!("{}.part", e.file)));
    if cached(&dest, e) {
        return Ok(());
    }
    let _ = std::fs::remove_file(&dest);
    let io = |err: std::io::Error| Failure::Interrupted(err.to_string());
    if crate::free_bytes(dir) < e.size.saturating_add(SPARE) {
        return Err(Failure::Refused("not enough space on the console".into()));
    }
    let url = format!("{base}/{}", e.file);
    for attempt in 0..2 {
        let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if have > e.size {
            let _ = std::fs::remove_file(&part);
            continue;
        }
        let mut req = agent.get(&url);
        if have > 0 {
            req = req.header("Range", format!("bytes={have}-"));
        }
        let mut resp = req
            .call()
            .map_err(|err| Failure::Interrupted(format!("can't reach the server: {err}")))?;
        let status = resp.status().as_u16();
        let mut file = std::fs::OpenOptions::new();
        file.create(true).write(true);
        let mut written = match status {
            206 if have > 0 && range_start(resp.headers()) == Some(have) => {
                file.append(true);
                have
            }
            200 => {
                file.truncate(true);
                0
            }
            // The server won't resume from there: start over, once.
            416 | 206 if attempt == 0 => {
                let _ = std::fs::remove_file(&part);
                continue;
            }
            n => return Err(Failure::Interrupted(format!("the server answered {n}"))),
        };
        let mut out = std::io::BufWriter::new(file.open(&part).map_err(io)?);
        let mut body = resp.body_mut().as_reader();
        let mut buf = vec![0u8; 256 << 10];
        loop {
            let n = match body.read(&mut buf) {
                Ok(n) => n,
                Err(err) => {
                    let _ = out.flush();
                    return Err(Failure::Interrupted(format!("the transfer broke: {err}")));
                }
            };
            if n == 0 {
                break;
            }
            written += n as u64;
            if written > e.size {
                drop(out);
                let _ = std::fs::remove_file(&part);
                return Err(Failure::Refused("longer than the listing says".into()));
            }
            out.write_all(&buf[..n]).map_err(io)?;
        }
        out.flush().map_err(io)?;
        out.get_ref().sync_all().map_err(io)?;
        drop(out);
        if written < e.size {
            return Err(Failure::Interrupted("the transfer ended early".into()));
        }
        return finish(&part, &dest, e);
    }
    Err(Failure::Interrupted("the server won't resume".into()))
}

/// The start of a `Content-Range: bytes N-M/T` answer.
fn range_start(h: &ureq::http::HeaderMap) -> Option<u64> {
    let v = h.get("content-range")?.to_str().ok()?;
    v.strip_prefix("bytes ")?.split('-').next()?.parse().ok()
}

/// Verifies the finished download the way a drive's package is, then puts it in place.
fn finish(part: &Path, dest: &Path, e: &Entry) -> Result<(), Failure> {
    let refuse = |why: String| {
        let _ = std::fs::remove_file(part);
        Failure::Refused(why)
    };
    let p = Package::open(part).map_err(|why| refuse(why.replace(".part", "")))?;
    matches_entry(&p, e).map_err(refuse)?;
    p.verify().map_err(|why| refuse(why.replace(".part", "")))?;
    std::fs::rename(part, dest).map_err(|err| Failure::Interrupted(err.to_string()))
}

/// The folder a fetch fills, for the console's data folder.
pub fn cache_root(data_dir: &Path) -> PathBuf {
    data_dir.join(CACHE_DIR)
}
