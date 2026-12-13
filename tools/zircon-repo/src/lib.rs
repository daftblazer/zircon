//! Making and signing Zircon update packages (`.hpkg` files; see
//! `docs/repository-format.md`): a theme or a system image becomes one file that
//! carries its signer's key and signature. A drive is an update drive when it has some in
//! `updates/`.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use zircon_updates::Key;
use zircon_updates::pack::{self, Header};

pub fn slug(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    s.trim_matches('-').to_string()
}

/// Where signing keys are kept by default: `$XDG_CONFIG_HOME/zircon-repo`.
pub fn keys_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        })
        .join("zircon-repo")
}

/// A signing key pair on disk.
#[derive(Debug, Clone, serde::Serialize)]
pub struct KeyInfo {
    /// The name it signs for (shown to players: "Trust updates from ...").
    pub name: String,
    pub secret: PathBuf,
    pub public: PathBuf,
    /// The key id players see ("Trust updates from ... (key ...)").
    pub id: String,
}

/// The signing keys in `dir` (a `.key` with its `.pub`).
pub fn list_keys(dir: &Path) -> Vec<KeyInfo> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<KeyInfo> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "key"))
        .filter_map(|secret| {
            let public = secret.with_extension("pub");
            let key = Key::parse(&std::fs::read_to_string(&public).ok()?).ok()?;
            let name = load_key(&secret).ok()?.name;
            Some(KeyInfo {
                name,
                secret,
                public,
                id: key.id(),
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Makes a signing key for `name` in `out` (default [`keys_dir`]).
pub fn keygen(name: &str, out: Option<PathBuf>) -> Result<KeyInfo> {
    if name.trim().is_empty() {
        bail!("a key needs a name");
    }
    let out = out.unwrap_or_else(keys_dir);
    std::fs::create_dir_all(&out)?;
    let (sk_path, pk_path) = (
        out.join(format!("{}.key", slug(name))),
        out.join(format!("{}.pub", slug(name))),
    );
    if sk_path.exists() {
        bail!(
            "{} exists already; not overwriting a key",
            sk_path.display()
        );
    }
    let kp = minisign::KeyPair::generate_unencrypted_keypair()?;
    let sk_box = kp
        .sk
        .to_box(Some(&format!("zircon-repo secret key for {name}")))?;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&sk_path)?;
    // The name goes with the secret key, so `pack` knows who signs.
    writeln!(f, "{}", sk_box.into_string().trim_end())?;
    writeln!(f, "# zircon-repo name: {name}")?;
    std::fs::write(&pk_path, pub_text(&kp.pk.to_box()?.into_string(), name))?;
    let key = Key::parse(&std::fs::read_to_string(&pk_path)?).map_err(anyhow::Error::msg)?;
    Ok(KeyInfo {
        name: name.to_string(),
        secret: sk_path,
        public: pk_path,
        id: key.id(),
    })
}

fn pub_text(pk_box: &str, name: &str) -> String {
    let line = pk_box
        .lines()
        .find(|l| !l.starts_with("untrusted comment:"))
        .unwrap_or_default();
    format!("untrusted comment: zircon-repo public key for {name}\n{line}\n")
}

struct Signer {
    sk: minisign::SecretKey,
    pk: minisign::PublicKey,
    name: String,
}

fn load_key(path: &Path) -> Result<Signer> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    let name = text
        .lines()
        .find_map(|l| l.strip_prefix("# zircon-repo name: "))
        .unwrap_or_default()
        .to_string();
    let boxed: String = text
        .lines()
        .filter(|l| !l.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let sk = minisign::SecretKeyBox::from_string(&boxed)?.into_unencrypted_secret_key()?;
    let pk = minisign::PublicKey::from_secret_key(&sk)?;
    Ok(Signer { sk, pk, name })
}

/// What a folder is, from its manifest: (kind, id, version, arch, requires).
pub fn describe(
    folder: &Path,
    theme_id: Option<String>,
) -> Result<(String, String, String, String, Vec<String>)> {
    if folder.join("theme.toml").is_file() {
        #[derive(serde::Deserialize)]
        struct T {
            version: String,
        }
        let t: T = toml::from_str(&std::fs::read_to_string(folder.join("theme.toml"))?)?;
        let id = match theme_id {
            Some(id) => id,
            None => slug(&folder.file_name().unwrap_or_default().to_string_lossy()),
        };
        return Ok(("theme".into(), id, t.version, "any".into(), Vec::new()));
    }
    bail!("{} has no theme.toml", folder.display())
}

/// What [`pack`] made.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Packed {
    pub file: PathBuf,
    pub kind: String,
    pub id: String,
    pub version: String,
    pub arch: String,
    /// The whole file's size.
    pub size: u64,
    /// The name players see for the key.
    pub signer: String,
}

/// Options of [`pack`].
#[derive(Debug, Clone, Default)]
pub struct PackOptions {
    /// A theme's id (default: its folder name).
    pub id: Option<String>,
    /// The signer's name (default: the key's name).
    pub signer: Option<String>,
}

/// What a thing to pack is, and its payload.
struct Payload {
    kind: String,
    id: String,
    version: String,
    arch: String,
    requires: Vec<String>,
    data: Box<dyn std::io::Read>,
    size: u64,
}

/// Makes one signed `.hpkg` of `thing` in the folder `out` (made if missing): a theme folder, or an appliance system
/// image (an OCI archive, as it is). The file is named
/// `<kind>-<id>-<version>-<arch>.hpkg`; one made before with the same name is replaced.
pub fn pack(thing: &Path, key: &Path, out: &Path, opts: &PackOptions) -> Result<Packed> {
    let signer = load_key(key)?;
    let name = opts.signer.clone().unwrap_or_else(|| signer.name.clone());
    if name.trim().is_empty() {
        bail!("the key has no name; pass --signer");
    }
    let mut payload = payload_of(thing, opts.id.clone())?;
    let header = Header {
        kind: payload.kind.clone(),
        id: payload.id.clone(),
        version: payload.version.clone(),
        arch: payload.arch.clone(),
        signer: name.trim().to_string(),
        requires: payload.requires.clone(),
        payload_size: payload.size,
    };
    std::fs::create_dir_all(out)?;
    let file = out.join(format!(
        "{}-{}-{}-{}.{}",
        header.kind,
        header.id,
        header.version,
        header.arch,
        pack::EXTENSION
    ));
    let public = Key::parse(&signer.pk.to_box()?.into_string()).map_err(anyhow::Error::msg)?;
    let what = format!("{name} {} {} {}", header.kind, header.id, header.version);
    let sign = |written: &Path| -> Result<String, String> {
        let f = std::fs::File::open(written).map_err(|e| e.to_string())?;
        minisign::sign(
            Some(&signer.pk),
            &signer.sk,
            std::io::BufReader::new(f),
            Some(&what),
            Some("signature from zircon-repo"),
        )
        .map(|s| s.into_string())
        .map_err(|e| e.to_string())
    };
    pack::write(
        &file,
        &header,
        &mut payload.data,
        payload.size,
        &public,
        &sign,
    )
    .map_err(anyhow::Error::msg)?;
    // The listing a network source needs; a drive ignores it.
    zircon_updates::net::write_index(out).map_err(anyhow::Error::msg)?;
    Ok(Packed {
        size: std::fs::metadata(&file)?.len(),
        file,
        kind: header.kind,
        id: header.id,
        version: header.version,
        arch: header.arch,
        signer: header.signer,
    })
}

/// What `thing` is and its payload: an OCI archive as it is, else a tar of its folder.
fn payload_of(thing: &Path, theme_id: Option<String>) -> Result<Payload> {
    if thing.is_file()
        && let Ok(img) = zircon_updates::system::image_info(thing)
    {
        let f = std::fs::File::open(thing)?;
        let size = f.metadata()?.len();
        return Ok(Payload {
            kind: "system".into(),
            id: img.id,
            version: img.version,
            arch: img.arch,
            requires: Vec::new(),
            data: Box::new(std::io::BufReader::new(f)),
            size,
        });
    }
    if !thing.is_dir() {
        bail!(
            "{} is neither a theme folder nor a system image",
            thing.display()
        );
    }
    let folder = thing.to_path_buf();
    let (kind, id, version, arch, requires) = describe(&folder, theme_id)?;
    let mut tmp = tempfile::tempfile()?;
    {
        let mut b = tar::Builder::new(std::io::BufWriter::new(&mut tmp));
        b.follow_symlinks(false);
        append_tree(&mut b, &folder, Path::new(&format!("{id}-{version}")))?;
        b.into_inner()?.flush()?;
    }
    let size = tmp.metadata()?.len();
    std::io::Seek::rewind(&mut tmp)?;
    Ok(Payload {
        kind,
        id,
        version,
        arch,
        requires,
        data: Box::new(std::io::BufReader::new(tmp)),
        size,
    })
}

/// Adds `dir` as `at` (symlinks kept as links), leaving out the console's own marker files.
fn append_tree<W: Write>(b: &mut tar::Builder<W>, dir: &Path, at: &Path) -> Result<()> {
    b.append_dir(at, dir)?;
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let name = e.file_name();
        if at.components().count() == 1
            && (name == zircon_launch::marks::UNPROVEN || name == zircon_launch::marks::FAILED)
        {
            continue;
        }
        let t = e.file_type()?;
        let to = at.join(&name);
        if t.is_dir() {
            append_tree(b, &e.path(), &to)?;
        } else {
            b.append_path_with_name(e.path(), &to)?;
        }
    }
    Ok(())
}

/// One package's result in [`check`].
#[derive(Debug, Clone, serde::Serialize)]
pub struct PackageCheck {
    /// "night 1.0 (theme)", or empty when the file couldn't be read.
    pub label: String,
    pub file: String,
    pub arch: String,
    pub signer: String,
    pub key_id: String,
    pub size: u64,
    /// `None` when it verified.
    pub error: Option<String>,
}

/// [`check`]'s report.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CheckReport {
    pub packages: Vec<PackageCheck>,
}

impl CheckReport {
    pub fn ok(&self) -> bool {
        !self.packages.is_empty() && self.packages.iter().all(|p| p.error.is_none())
    }
}

/// Verifies every `.hpkg` in `dir` (or in `dir/updates`, when `dir` is a drive's root) against
/// the key it carries. A package nobody can read counts as an error, like a bad signature.
pub fn check(dir: &Path) -> Result<CheckReport> {
    let folder = if dir.join(zircon_updates::REPO_DIR).is_dir() {
        dir.join(zircon_updates::REPO_DIR)
    } else {
        dir.to_path_buf()
    };
    let (packs, unreadable) = pack::scan_dir(&folder);
    let mut packages: Vec<PackageCheck> = packs
        .iter()
        .map(|p| PackageCheck {
            label: p.label(),
            file: p.name(),
            arch: p.arch.clone(),
            signer: p.signer.clone(),
            key_id: p.key.id(),
            size: p.size,
            error: p.verify().err(),
        })
        .collect();
    packages.extend(unreadable.into_iter().map(|e| PackageCheck {
        label: String::new(),
        file: String::new(),
        arch: String::new(),
        signer: String::new(),
        key_id: String::new(),
        size: 0,
        error: Some(e),
    }));
    if packages.is_empty() {
        bail!("no .hpkg files in {}", folder.display());
    }
    Ok(CheckReport { packages })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(dir: &Path) -> PathBuf {
        let t = dir.join("my-theme");
        std::fs::create_dir_all(t.join("bin")).unwrap();
        std::fs::write(t.join("theme.toml"), "name = \"T\"\nversion = \"1.2.0\"\n").unwrap();
        std::fs::write(t.join("bin/run"), "#!/bin/sh\n").unwrap();
        t
    }

    #[test]
    fn pack_check_and_install_a_theme() {
        let t = tempfile::tempdir().unwrap();
        let k = keygen("Tester", Some(t.path().join("keys"))).unwrap();
        let out = t.path().join("drive/updates");
        let p = pack(&theme(t.path()), &k.secret, &out, &PackOptions::default()).unwrap();
        assert_eq!(p.file.file_name().unwrap(), "theme-my-theme-1.2.0-any.hpkg");
        assert_eq!((p.signer.as_str(), p.arch.as_str()), ("Tester", "any"));

        // `check` takes the drive's root or its updates folder.
        for dir in [t.path().join("drive"), out.clone()] {
            let r = check(&dir).unwrap();
            assert!(r.ok(), "{r:?}");
            assert_eq!(r.packages[0].key_id, k.id);
        }
        assert!(zircon_media::has_packs(&t.path().join("drive")));

        // The console's own reader installs it.
        let pkg = zircon_updates::Package::open(&p.file).unwrap();
        let data = t.path().join("data");
        let dir = zircon_updates::install(&pkg, &data).unwrap();
        assert!(dir.join("bin/run").is_file());

        // Damage is caught.
        let mut bytes = std::fs::read(&p.file).unwrap();
        let at = bytes.len() / 2;
        bytes[at] ^= 1;
        std::fs::write(&p.file, bytes).unwrap();
        assert!(!check(&out).unwrap().ok());
        assert!(check(&t.path().join("nothing-here")).is_err());
    }

    #[test]
    fn a_second_pack_replaces_the_first() {
        let t = tempfile::tempdir().unwrap();
        let k = keygen("Tester", Some(t.path().join("keys"))).unwrap();
        let out = t.path().join("out");
        let th = theme(t.path());
        let opts = PackOptions {
            id: Some("night".into()),
            signer: Some("Someone".into()),
        };
        pack(&th, &k.secret, &out, &opts).unwrap();
        pack(&th, &k.secret, &out, &opts).unwrap();
        let (packs, bad) = pack::scan_dir(&out);
        assert!(bad.is_empty());
        assert_eq!(packs.len(), 1);
        assert_eq!(
            (packs[0].id.as_str(), packs[0].signer.as_str()),
            ("night", "Someone")
        );
    }
}
