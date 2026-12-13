//! Installing from the loose `.hpkg` packages in a medium's `updates/` folder (see
//! `docs/repository-format.md`): reading and verifying a package, the trust store, deciding what
//! to install, and installing themes with rollback markers.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use minisign_verify::PublicKey;
use serde::{Deserialize, Serialize};
use zircon_launch::version::{dotted_cmp, is_dotted};

pub use zircon_launch::marks;

pub mod net;
pub mod pack;
pub mod system;

pub use pack::{Header, Package};

/// The folder on a medium that holds the packages.
pub const REPO_DIR: &str = "updates";
/// Theme signers trusted without asking: `(signer name, base64 public key)`. None: a theme's
/// signer is trusted by the person at the console (system updates: packaging/image/system-keys).
pub const BUILT_IN_KEYS: &[(&str, &str)] = &[];

/// Kinds this console installs.
pub const INSTALLABLE: &[&str] = &["theme"];
pub const KINDS: &[&str] = &["theme", "shell", "system"];

/// `<kind>:<id>` or `<kind>:<id>>=<version>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Requirement {
    pub kind: String,
    pub id: String,
    pub min: Option<String>,
}

impl Requirement {
    pub fn parse(s: &str) -> Option<Self> {
        let (kind, rest) = s.split_once(':')?;
        let (id, min) = match rest.split_once(">=") {
            Some((id, v)) => (id, Some(v.trim().to_string())),
            None => (rest, None),
        };
        let ok = KINDS.contains(&kind)
            && zircon_launch::ids::is_valid_id(id.trim())
            && min.as_deref().is_none_or(is_dotted);
        ok.then(|| Requirement {
            kind: kind.into(),
            id: id.trim().into(),
            min,
        })
    }

    fn met_by(&self, kind: &str, id: &str, version: &str) -> bool {
        self.kind == kind
            && self.id == id
            && self
                .min
                .as_deref()
                .is_none_or(|m| dotted_cmp(version, m).is_ge())
    }
}

// ---- keys ----

/// A minisign public key, as the second line of a `.pub` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Key {
    pub base64: String,
}

impl Key {
    /// Reads a minisign `.pub` file's text (or a bare base64 key).
    pub fn parse(text: &str) -> Result<Self, String> {
        let line = text
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with("untrusted comment:"))
            .ok_or("the public key file is empty")?;
        PublicKey::from_base64(line).map_err(|e| format!("not a minisign public key: {e}"))?;
        Ok(Key {
            base64: line.to_string(),
        })
    }

    pub(crate) fn public(&self) -> PublicKey {
        PublicKey::from_base64(&self.base64).expect("checked in parse")
    }

    /// The key id as minisign shows it (16 hex digits).
    pub fn id(&self) -> String {
        let bytes = base64_decode(&self.base64).unwrap_or_default();
        bytes
            .get(2..10)
            .map(|id| id.iter().rev().map(|b| format!("{b:02X}")).collect())
            .unwrap_or_default()
    }
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|&c| c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32;
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

/// `<data>/trusted-keys.toml`: trusted keys by repository name.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrustStore {
    #[serde(default, rename = "key")]
    pub keys: Vec<TrustedKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKey {
    pub name: String,
    pub key: String,
}

impl TrustStore {
    pub fn path(data_dir: &Path) -> PathBuf {
        data_dir.join("trusted-keys.toml")
    }

    pub fn load(data_dir: &Path) -> Self {
        std::fs::read_to_string(Self::path(data_dir))
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, data_dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(data_dir)?;
        let path = Self::path(data_dir);
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, toml::to_string(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(tmp, path)
    }

    /// Whether the console trusts `key`, which a package says `signer` signed with: a key the
    /// user trusted or a built-in one; another key trusted under the same name is a changed key.
    pub fn status(&self, signer: &str, key: &Key) -> Trust {
        let known = |name: &str, k: &str| name == signer && k != key.base64;
        if self.keys.iter().any(|t| t.key == key.base64)
            || BUILT_IN_KEYS.iter().any(|(_, k)| *k == key.base64)
        {
            Trust::Trusted
        } else if self.keys.iter().any(|t| known(&t.name, &t.key))
            || BUILT_IN_KEYS.iter().any(|(n, k)| known(n, k))
        {
            Trust::Changed
        } else {
            Trust::Unknown
        }
    }

    /// Trusts `key` for `name`, replacing any other key for it.
    pub fn trust(&mut self, name: &str, key: &Key) {
        self.keys.retain(|k| k.name != name);
        self.keys.push(TrustedKey {
            name: name.into(),
            key: key.base64.clone(),
        });
    }
}

// ---- what's on a medium ----

/// Whether the console trusts a package's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    Trusted,
    /// No key is known for this signer.
    Unknown,
    /// Another key is trusted under this name: the packages wait until the user approves.
    Changed,
}

/// Whether `root` holds update packages (`<root>/updates/*.hpkg`).
pub fn has_packs(root: &Path) -> bool {
    zircon_media::has_packs(root)
}

// ---- what's installed, and what to install ----

/// The installed version of everything, by (kind, id): the newest that hasn't failed.
#[derive(Debug, Clone, Default)]
pub struct Installed {
    pub versions: BTreeMap<(String, String), Vec<String>>,
}

/// Where each kind is installed under the data dir.
pub fn kind_dir(data_dir: &Path, _kind: &str) -> PathBuf {
    data_dir.join("themes")
}

impl Installed {
    /// Scans `<data>/themes/<id>/<version>/` for the installed themes (which run on any CPU).
    /// Versions set aside as failed count too: they're on the console, so they're never offered
    /// again.
    pub fn scan(data_dir: &Path) -> Self {
        #[derive(Deserialize)]
        struct ThemeToml {
            version: String,
        }
        let mut me = Installed::default();
        let Ok(ids) = std::fs::read_dir(kind_dir(data_dir, "theme")) else {
            return me;
        };
        for id in ids.flatten() {
            let Ok(versions) = std::fs::read_dir(id.path()) else {
                continue;
            };
            for v in versions.flatten() {
                if v.file_name().to_string_lossy().starts_with('.') {
                    continue;
                }
                let Some(m) = std::fs::read_to_string(v.path().join("theme.toml"))
                    .ok()
                    .and_then(|t| toml::from_str::<ThemeToml>(&t).ok())
                else {
                    continue;
                };
                me.add("theme", &id.file_name().to_string_lossy(), &m.version);
            }
        }
        me
    }

    pub fn add(&mut self, kind: &str, id: &str, version: &str) {
        self.versions
            .entry((kind.into(), id.into()))
            .or_default()
            .push(version.into());
    }

    pub fn newest(&self, kind: &str, id: &str) -> Option<&str> {
        self.versions
            .get(&(kind.to_string(), id.to_string()))?
            .iter()
            .max_by(|a, b| dotted_cmp(a, b))
            .map(String::as_str)
    }

    fn meets(&self, r: &Requirement) -> bool {
        self.versions
            .get(&(r.kind.clone(), r.id.clone()))
            .is_some_and(|vs| vs.iter().any(|v| r.met_by(&r.kind, &r.id, v)))
    }
}

/// One package to install: an update of something installed (`from`), or something new.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Planned {
    pub package: Package,
    pub from: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub updates: Vec<Planned>,
    pub new: Vec<Planned>,
    /// Packages for this console that won't install, and why.
    pub skipped: Vec<(Package, String)>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.updates.is_empty() && self.new.is_empty()
    }
}

/// What `packages` offer this console (CPU `host`) over what's installed: the newest version of
/// each thing, only if newer than the installed one (never a downgrade), with its requirements
/// met by what's installed or by the rest of the plan.
pub fn plan(packages: &[Package], installed: &Installed, host: &str) -> Plan {
    let mut best: BTreeMap<(String, String), &Package> = BTreeMap::new();
    let mut plan = Plan::default();
    for p in packages {
        if p.arch != host && p.arch != "any" {
            continue;
        }
        // A system image only ever updates the system running (an appliance, which adds itself
        // to `installed`): never a new install, never on a desktop.
        if p.kind == "system" && installed.newest("system", &p.id).is_none() {
            plan.skipped.push((
                p.clone(),
                "only the appliance it's for can install a system image".into(),
            ));
            continue;
        }
        if p.kind != "system" && !INSTALLABLE.contains(&p.kind.as_str()) {
            plan.skipped.push((
                p.clone(),
                format!("{} packages can't be installed from media yet", p.kind),
            ));
            continue;
        }
        let k = (p.kind.clone(), p.id.clone());
        if best
            .get(&k)
            .is_none_or(|b| dotted_cmp(&p.version, &b.version) == Ordering::Greater)
        {
            best.insert(k, p);
        }
    }
    let mut chosen: Vec<Planned> = best
        .into_values()
        .filter_map(|p| {
            let have = installed.newest(&p.kind, &p.id);
            match have {
                Some(v) if dotted_cmp(&p.version, v) != Ordering::Greater => None,
                _ => Some(Planned {
                    package: p.clone(),
                    from: have.map(String::from),
                }),
            }
        })
        .collect();
    plan.skipped.extend(drop_unmet(&mut chosen, installed));
    for c in chosen {
        if c.from.is_some() {
            plan.updates.push(c);
        } else {
            plan.new.push(c);
        }
    }
    plan
}

/// Removes packages whose requirements aren't met by `installed` or the others left in `list`,
/// until nothing changes; returns them with the reason.
pub fn drop_unmet(list: &mut Vec<Planned>, installed: &Installed) -> Vec<(Package, String)> {
    let mut dropped = Vec::new();
    loop {
        let unmet = list.iter().enumerate().find_map(|(i, c)| {
            c.package.requires.iter().find_map(|r| {
                let r = Requirement::parse(r)?;
                let met = installed.meets(&r)
                    || list
                        .iter()
                        .any(|o| r.met_by(&o.package.kind, &o.package.id, &o.package.version));
                (!met).then_some((i, r))
            })
        });
        let Some((i, r)) = unmet else { return dropped };
        let c = list.remove(i);
        let need = format!(
            "needs {} {}{}",
            r.kind,
            r.id,
            r.min.map(|m| format!(" {m}+")).unwrap_or_default()
        );
        dropped.push((c.package, need));
    }
}

// ---- installing ----

/// Free bytes on the filesystem holding `dir` (or its nearest existing parent).
pub fn free_bytes(dir: &Path) -> u64 {
    use std::os::unix::ffi::OsStrExt;
    let mut d = dir.to_path_buf();
    while !d.exists() && d.pop() {}
    let Ok(c) = std::ffi::CString::new(d.as_os_str().as_bytes()) else {
        return 0;
    };
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return 0;
    }
    st.f_bavail as u64 * st.f_frsize as u64
}

/// Verifies and installs one package into `<data>/<kind dir>/<id>/<version>/`, marked
/// `.unproven`. Returns the installed folder.
pub fn install(p: &Package, data_dir: &Path) -> Result<PathBuf, String> {
    let base = kind_dir(data_dir, &p.kind).join(&p.id);
    let dest = base.join(&p.version);
    if dest.exists() {
        return Ok(dest);
    }
    // The archive unpacks to about its own size; keep a margin.
    let need = p.payload_len();
    if free_bytes(&base) < need + need / 10 + (64 << 20) {
        return Err("not enough space on the console".into());
    }
    p.verify()?;
    std::fs::create_dir_all(&base).map_err(|e| e.to_string())?;
    let tmp = base.join(format!(".install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let result = (|| {
        let mut a = tar::Archive::new(p.payload()?);
        a.set_preserve_permissions(true);
        a.set_overwrite(false);
        a.unpack(&tmp).map_err(|e| format!("{}: {e}", p.name()))?;
        let folder = single_folder(&tmp)?;
        check_contents(p, &folder)?;
        std::fs::write(folder.join(marks::UNPROVEN), "").map_err(|e| e.to_string())?;
        std::fs::rename(&folder, &dest).map_err(|e| e.to_string())?;
        Ok(dest.clone())
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

/// The one folder an archive unpacked to.
fn single_folder(dir: &Path) -> Result<PathBuf, String> {
    let entries: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .collect();
    match entries.as_slice() {
        [one] if one.file_type().is_ok_and(|t| t.is_dir()) => Ok(one.path()),
        _ => Err("the package must hold exactly one folder".into()),
    }
}

/// The unpacked folder's own manifest must say what the index says.
fn check_contents(p: &Package, folder: &Path) -> Result<(), String> {
    let mismatch = |what: &str| Err(format!("the package's {what} doesn't match its header"));
    match p.kind.as_str() {
        "theme" => {
            #[derive(Deserialize)]
            struct ThemeToml {
                version: String,
            }
            let text = std::fs::read_to_string(folder.join("theme.toml"))
                .map_err(|_| "the theme package has no theme.toml".to_string())?;
            let t: ThemeToml = toml::from_str(&text).map_err(|e| format!("theme.toml: {e}"))?;
            if t.version != p.version {
                return mismatch("theme.toml");
            }
        }
        other => {
            return Err(format!(
                "{other} packages can't be installed from media yet"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
