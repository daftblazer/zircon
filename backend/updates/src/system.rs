//! System packages: the appliance's whole OS as an OCI archive of its bootc image (see "System
//! updates" in `docs/repository-format.md`). An image built with keys takes only what one of them
//! signed; an image built without keys (the default) takes any update whose signature holds, once
//! the person at the console says yes. The root helper (`zircon system stage`) checks its own copy
//! before staging it.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zircon_launch::version::dotted_cmp;

use crate::{Key, Package};

/// The image config label naming the system (`zircon` for the project's image).
pub const ID_LABEL: &str = "zircon.system.id";
/// The image config label holding its version.
pub const VERSION_LABEL: &str = "org.opencontainers.image.version";
/// What the running image is: written into it when it's built.
pub const INFO_FILE: &str = "/usr/lib/zircon/system.toml";
/// Public keys allowed to sign system packages, in the image (root-owned, read-only). Empty or
/// missing: the image is not locked to a signer.
pub const KEYS_DIR: &str = "/usr/lib/zircon/system-keys";
/// In the console's run folder (`/run/zircon`): what the helper did (`stage`), the result of an
/// update after the restart (`boot-check`), and the console's mark that its insert screen was
/// drawn.
pub const STATUS_FILE: &str = "system-update-status";
pub const RESULT_FILE: &str = "system-update-result";
pub const READY_FILE: &str = "shell-ready";

/// What `zircon system stage` did, for the console.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// `staged`, `none` (nothing newer) or `failed`
    pub result: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub message: String,
}

/// An OCI archive's index, manifests and configs are small; layers aren't read.
const MAX_JSON: u64 = 1 << 20;

/// `system.toml` in the image: which system this is and its version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemInfo {
    pub id: String,
    pub version: String,
}

impl SystemInfo {
    pub fn load(path: &Path) -> Option<Self> {
        toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }
}

/// What an OCI archive says about itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageInfo {
    pub id: String,
    pub version: String,
    /// In CPU names (`x86_64`, `aarch64`).
    pub arch: String,
}

/// OCI's CPU names in ours.
fn our_arch(oci: &str) -> String {
    match oci {
        "amd64" => "x86_64".into(),
        "arm64" => "aarch64".into(),
        other => other.into(),
    }
}

/// Reads an OCI archive's labels and CPU (`index.json` -> manifest -> config), skipping its
/// layers.
pub fn image_info(archive: &Path) -> Result<ImageInfo, String> {
    let f = std::fs::File::open(archive).map_err(|e| format!("{}: {e}", archive.display()))?;
    let mut a = tar::Archive::new(f);
    let mut index = None;
    let mut blobs: HashMap<String, Vec<u8>> = HashMap::new();
    let not_oci = || "not an OCI archive (podman save --format oci-archive)".to_string();
    for e in a.entries_with_seek().map_err(|e| e.to_string())? {
        let mut e = e.map_err(|e| e.to_string())?;
        let path = e.path().map_err(|e| e.to_string())?;
        let path = path.to_string_lossy();
        let path = path.trim_start_matches("./").to_string();
        let size = e.header().size().unwrap_or(u64::MAX);
        if size > MAX_JSON {
            continue;
        }
        if path == "index.json" {
            let mut s = Vec::new();
            e.read_to_end(&mut s).map_err(|e| e.to_string())?;
            index = Some(s);
        } else if let Some(d) = path.strip_prefix("blobs/sha256/") {
            let mut s = Vec::new();
            e.read_to_end(&mut s).map_err(|e| e.to_string())?;
            blobs.insert(d.to_string(), s);
        }
    }
    let json = |b: &[u8]| serde_json::from_slice::<serde_json::Value>(b).ok();
    let blob = |digest: &str| {
        digest
            .strip_prefix("sha256:")
            .and_then(|d| blobs.get(d))
            .and_then(|b| json(b))
    };
    let mut doc = index.as_deref().and_then(json).ok_or_else(not_oci)?;
    // index.json -> (a nested index ->) the image manifest -> its config.
    let manifest = loop {
        let digest = doc["manifests"][0]["digest"]
            .as_str()
            .ok_or_else(not_oci)?
            .to_string();
        let next = blob(&digest).ok_or_else(not_oci)?;
        if next.get("manifests").is_some() {
            doc = next;
            continue;
        }
        break next;
    };
    let config = manifest["config"]["digest"]
        .as_str()
        .and_then(blob)
        .ok_or_else(not_oci)?;
    let labels = &config["config"]["Labels"];
    let label = |name: &str| {
        labels[name]
            .as_str()
            .map(String::from)
            .ok_or_else(|| format!("the image has no {name} label"))
    };
    Ok(ImageInfo {
        id: label(ID_LABEL)?,
        version: label(VERSION_LABEL)?,
        arch: our_arch(config["architecture"].as_str().unwrap_or("")),
    })
}

/// The `.pub` keys in `dir` (the image's system keys).
pub fn load_keys(dir: &Path) -> Vec<Key> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut keys: Vec<Key> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "pub"))
        .filter_map(|e| Key::parse(&std::fs::read_to_string(e.path()).ok()?).ok())
        .collect();
    keys.sort_by(|a, b| a.base64.cmp(&b.base64));
    keys.dedup();
    keys
}

/// What [`choose`] found on a medium.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice<'a> {
    /// The newest system package that updates the running system, signed by an accepted key
    /// (any key, on an image without keys).
    Update(&'a Package),
    /// Nothing newer for this system and CPU.
    Nothing,
    /// There is one, but no key this system accepts signed it.
    Untrusted,
}

/// The newest system package in `packages` that updates `current` on CPU `host`. When `keys` (the
/// image's own) isn't empty only they may sign it; when it is, any signer will do (the package's
/// signature is still checked as it's copied, so a damaged file is refused). The console's trust
/// store doesn't count either way.
pub fn choose<'a>(
    packages: &'a [Package],
    current: &SystemInfo,
    host: &str,
    keys: &[Key],
) -> Choice<'a> {
    let newer = || {
        packages
            .iter()
            .filter(|p| p.kind == "system" && p.id == current.id && p.arch == host)
            .filter(|p| dotted_cmp(&p.version, &current.version).is_gt())
    };
    match newer()
        .filter(|p| keys.is_empty() || keys.contains(&p.key))
        .max_by(|a, b| dotted_cmp(&a.version, &b.version))
    {
        Some(p) => Choice::Update(p),
        None if newer().next().is_some() => Choice::Untrusted,
        None => Choice::Nothing,
    }
}

/// Copies `p`'s image out of the package into `work` (a folder only root can write), checking
/// the whole file's signature in the same read, then the image's own labels. The medium can't
/// change what was checked afterwards. Returns the copy.
pub fn fetch(p: &Package, work: &Path) -> Result<PathBuf, String> {
    fetch_with(p, work, &mut |_| {})
}

/// [`fetch`], reporting how far it is: `progress` gets [`Fetch::Copying`] (bytes read from the
/// package, checked as they go, and its size) after every chunk, then [`Fetch::Checking`] once
/// for the image's own labels.
pub fn fetch_with(
    p: &Package,
    work: &Path,
    progress: &mut dyn FnMut(Fetch),
) -> Result<PathBuf, String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))?;
    let _ = std::fs::set_permissions(work, std::fs::Permissions::from_mode(0o700));
    // Room for the copy, and for bootc to import it.
    let need = p.payload_len().saturating_mul(2) + (512 << 20);
    if crate::free_bytes(work) < need {
        return Err("not enough space on the console for the system update".into());
    }
    // Named after the version: bootc treats a switch to the path the running system was installed
    // from as "nothing to do", so two updates in a row must never share a file name.
    let copy = work.join(copy_name(&p.version));
    for old in std::fs::read_dir(work).into_iter().flatten().flatten() {
        if old.path().extension().is_some_and(|e| e == "ociarchive") {
            let _ = std::fs::remove_file(old.path());
        }
    }
    let checked = (|| {
        let mut out = std::io::BufWriter::new(
            std::fs::File::create(&copy).map_err(|e| format!("{}: {e}", copy.display()))?,
        );
        p.copy_payload_verified_with(&mut out, &mut |done, total| {
            progress(Fetch::Copying { done, total })
        })?;
        std::io::Write::flush(&mut out).map_err(|e| e.to_string())?;
        drop(out);
        progress(Fetch::Checking);
        let info = image_info(&copy)?;
        if info.id != p.id || info.version != p.version || info.arch != p.arch {
            return Err(format!(
                "the image says it's {} {} ({}), its package says {} {} ({})",
                info.id, info.version, info.arch, p.id, p.version, p.arch
            ));
        }
        Ok(())
    })();
    if let Err(e) = checked {
        let _ = std::fs::remove_file(&copy);
        return Err(e);
    }
    Ok(copy)
}

/// The file name of an update's checked image copy: `system-<version>.ociarchive`.
pub fn copy_name(version: &str) -> String {
    let safe: String = version
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("system-{safe}.ociarchive")
}

/// What [`fetch_with`] is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetch {
    /// Bytes of the package read, signature-checked and copied so far, of its size.
    Copying { done: u64, total: u64 },
    /// The copy is complete; its labels are being checked against the package.
    Checking,
}

// ---- progress of a staging, for the console's update screen ----

/// In the console's run folder: how far `zircon system stage` has come, as [`Progress`] JSON.
pub const PROGRESS_FILE: &str = "system-update-progress";

/// The steps of staging a system update, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Copying,
    Checking,
    Installing,
}

impl Step {
    /// The share of the whole job this step is, as a fraction. Estimates from a 3.4 GB update
    /// (the copy is one pass over a USB drive, the install is bootc unpacking and checking every
    /// layer into the system's storage); the real console's timing will tell if they need tuning.
    fn share(self) -> (f64, f64) {
        match self {
            Step::Copying => (0.0, 0.30),
            Step::Checking => (0.30, 0.05),
            Step::Installing => (0.35, 0.65),
        }
    }

    /// The word the update screen shows.
    pub fn label(self) -> &'static str {
        match self {
            Step::Copying => "Copying",
            Step::Checking => "Checking",
            Step::Installing => "Installing",
        }
    }
}

/// How far a staging has come: the step in progress and the whole job's fraction (0 to 1).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Progress {
    pub step: Step,
    pub fraction: f64,
}

impl Progress {
    /// `within` is how far the step itself is (0 to 1).
    pub fn at(step: Step, within: f64) -> Progress {
        let (start, share) = step.share();
        let within = if within.is_finite() {
            within.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Progress {
            step,
            fraction: start + share * within,
        }
    }
}

/// One line of `bootc`'s `--progress-fd` output, as far as the console needs it. bootc writes
/// JSON Lines (one event per line, `"type"` tagging the event, camelCase fields): `Start`, then
/// `ProgressBytes` (`bytes` of `bytesTotal`) and `ProgressSteps` (`steps` of `stepsTotal`) events
/// per task (pulling layers, importing, staging...). Anything else, or a line that doesn't parse,
/// is ignored: the format is bootc's to change.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BootcEvent {
    /// Byte progress of a task: 0 to 1.
    Bytes(f64),
    /// Step progress of a task: 0 to 1.
    Steps(f64),
}

pub fn parse_bootc_line(line: &str) -> Option<BootcEvent> {
    let v: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let ratio = |done: &str, total: &str| {
        let (d, t) = (v[done].as_u64()?, v[total].as_u64()?);
        // A total of 0 is "unspecified".
        (t > 0).then(|| (d as f64 / t as f64).clamp(0.0, 1.0))
    };
    match v["type"].as_str()? {
        // `bytes` of `bytesTotal` is the current layer only; `steps` of `stepsTotal` counts the
        // layers done, so the two together give the whole pull.
        "ProgressBytes" => {
            let layer = ratio("bytes", "bytesTotal");
            let whole = match (v["steps"].as_u64(), v["stepsTotal"].as_u64()) {
                (Some(s), Some(t)) if t > 0 => {
                    Some(((s.min(t) as f64 + layer.unwrap_or(0.0)) / t as f64).clamp(0.0, 1.0))
                }
                _ => layer,
            };
            whole.map(BootcEvent::Bytes)
        }
        "ProgressSteps" => ratio("steps", "stepsTotal").map(BootcEvent::Steps),
        _ => None,
    }
}

/// Folds bootc's events into one rising fraction for the Installing step. Byte tasks (the layers
/// coming in) fill the first [`BYTES_SHARE`] of it and step tasks (committing the image, setting up
/// the boot entry) the rest; it never goes back when a new task starts from zero.
#[derive(Debug, Default)]
pub struct InstallTracker {
    fraction: f64,
}

/// The part of installing that byte progress covers (the rest is the final steps).
const BYTES_SHARE: f64 = 0.9;

impl InstallTracker {
    /// Takes one line; returns the new fraction (0 to 1) if it moved.
    pub fn line(&mut self, line: &str) -> Option<f64> {
        let at = match parse_bootc_line(line)? {
            BootcEvent::Bytes(f) => BYTES_SHARE * f,
            BootcEvent::Steps(f) => BYTES_SHARE + (1.0 - BYTES_SHARE) * f,
        };
        (at > self.fraction).then(|| {
            self.fraction = at;
            at
        })
    }
}

// ---- after staging: did the new system come up? ----

/// `/var/lib/zircon/system-update.toml`: the update waiting to prove itself on the next boot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub version: String,
    /// The staged image's digest (`bootc status`).
    pub digest: String,
    /// The version it replaces, for the message if it's rolled back.
    pub from: String,
}

/// What the boot check decides on a boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootVerdict {
    /// No update pending.
    Nothing,
    /// The new system is running: wait for the shell; roll back if it doesn't come.
    WaitForShell,
    /// The previous system is running from the fallback boot entry (GRUB gave up on the new one
    /// after its tries, or someone picked it): the update failed and the fallback is made the
    /// default.
    FellBack,
    /// The previous system is running as the default: the new one was never put in place (the
    /// power went before the restart finished the update). Nothing to undo.
    NotFinished,
}

/// `booted_is_default`: the running system is the bootloader's first entry (`ostree=.../0` on the
/// kernel command line), not the fallback.
pub fn verdict(
    pending: Option<&Pending>,
    booted_digest: &str,
    booted_is_default: bool,
) -> BootVerdict {
    match pending {
        None => BootVerdict::Nothing,
        Some(p) if p.digest == booted_digest => BootVerdict::WaitForShell,
        Some(_) if booted_is_default => BootVerdict::NotFinished,
        Some(_) => BootVerdict::FellBack,
    }
}

/// Whether a kernel command line boots the bootloader's default deployment. OSTree's `ostree=`
/// argument ends in the deployment's place in the boot order (`/0` first, `/1` the rollback).
/// Without one (not an OSTree system) the running system counts as the default.
pub fn is_default_boot(cmdline: &str) -> bool {
    cmdline
        .split_whitespace()
        .find_map(|a| a.strip_prefix("ostree="))
        .is_none_or(|p| p.trim_end_matches('/').ends_with("/0"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::Write;

    /// A small OCI archive like `podman save --format oci-archive` makes.
    pub fn oci_archive(out: &Path, id: &str, version: &str, oci_arch: &str) {
        fn add(b: &mut tar::Builder<std::fs::File>, path: &str, data: &[u8]) {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, path, data).unwrap();
        }
        let sha = |d: &[u8]| -> String {
            use sha2::Digest;
            sha2::Sha256::digest(d)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        let layer = vec![7u8; 3 << 20]; // bigger than MAX_JSON: skipped, never parsed
        let config = serde_json::json!({
            "architecture": oci_arch,
            "os": "linux",
            "config": { "Labels": { ID_LABEL: id, VERSION_LABEL: version } }
        })
        .to_string();
        let manifest = serde_json::json!({
            "schemaVersion": 2,
            "config": { "digest": format!("sha256:{}", sha(config.as_bytes())) },
            "layers": [{ "digest": format!("sha256:{}", sha(&layer)) }]
        })
        .to_string();
        let index = serde_json::json!({
            "schemaVersion": 2,
            "manifests": [{ "digest": format!("sha256:{}", sha(manifest.as_bytes())) }]
        })
        .to_string();
        let mut b = tar::Builder::new(std::fs::File::create(out).unwrap());
        add(&mut b, "oci-layout", br#"{"imageLayoutVersion":"1.0.0"}"#);
        add(&mut b, &format!("blobs/sha256/{}", sha(&layer)), &layer);
        add(
            &mut b,
            &format!("blobs/sha256/{}", sha(config.as_bytes())),
            config.as_bytes(),
        );
        add(
            &mut b,
            &format!("blobs/sha256/{}", sha(manifest.as_bytes())),
            manifest.as_bytes(),
        );
        add(&mut b, "index.json", index.as_bytes());
        b.into_inner().unwrap().flush().unwrap();
    }

    #[test]
    fn reads_an_oci_archives_labels_and_cpu() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("img.ociarchive");
        oci_archive(&f, "zircon", "2026.11.6.1200", "amd64");
        assert_eq!(
            image_info(&f).unwrap(),
            ImageInfo {
                id: "zircon".into(),
                version: "2026.11.6.1200".into(),
                arch: "x86_64".into(),
            }
        );
        std::fs::write(&f, b"not a tar").unwrap();
        assert!(image_info(&f).is_err());
    }

    #[test]
    fn the_steps_make_one_rising_bar() {
        let at = |s, w| Progress::at(s, w).fraction;
        assert_eq!(at(Step::Copying, 0.0), 0.0);
        assert!((at(Step::Copying, 1.0) - at(Step::Checking, 0.0)).abs() < 1e-9);
        assert!((at(Step::Checking, 1.0) - at(Step::Installing, 0.0)).abs() < 1e-9);
        assert!((at(Step::Installing, 1.0) - 1.0).abs() < 1e-9);
        assert!(at(Step::Copying, 0.5) < at(Step::Checking, 0.5));
        // Out-of-range and broken values stay inside the step.
        assert_eq!(at(Step::Copying, 7.0), at(Step::Copying, 1.0));
        assert_eq!(at(Step::Installing, f64::NAN), at(Step::Installing, 0.0));
        assert_eq!(Step::Installing.label(), "Installing");
    }

    #[test]
    fn bootc_progress_lines_parse_defensively() {
        let bytes = r#"{"type":"ProgressBytes","task":"pulling","description":"Pulling","id":"x","bytesCached":0,"bytes":512,"bytesTotal":2048,"stepsCached":0,"steps":1,"stepsTotal":4,"subtasks":[]}"#;
        // Layer 2 of 4 (one done), a quarter of it in: (1 + 0.25) / 4.
        assert_eq!(parse_bootc_line(bytes), Some(BootcEvent::Bytes(0.3125)));
        let steps = r#"{"type":"ProgressSteps","task":"staging","description":"d","id":"x","stepsCached":0,"steps":3,"stepsTotal":4,"subtasks":[]}"#;
        assert_eq!(parse_bootc_line(steps), Some(BootcEvent::Steps(0.75)));
        // The header, unknown events, a zero total, a broken line, blank lines and extra fields.
        assert_eq!(
            parse_bootc_line(r#"{"type":"Start","version":"0.1.0"}"#),
            None
        );
        assert_eq!(
            parse_bootc_line(r#"{"type":"Mystery","bytes":1,"bytesTotal":2}"#),
            None
        );
        assert_eq!(
            parse_bootc_line(r#"{"type":"ProgressBytes","bytes":5,"bytesTotal":0}"#),
            None
        );
        assert_eq!(
            parse_bootc_line(r#"{"type":"ProgressBytes","bytes":"x"}"#),
            None
        );
        assert_eq!(parse_bootc_line("not json"), None);
        assert_eq!(parse_bootc_line(""), None);
        // More done than total never passes 100 %.
        assert_eq!(
            parse_bootc_line(r#"{"type":"ProgressBytes","bytes":9,"bytesTotal":3}"#),
            Some(BootcEvent::Bytes(1.0))
        );
    }

    #[test]
    fn installing_only_moves_forward_and_ends_with_the_steps() {
        let mut t = InstallTracker::default();
        let bytes = |b: u64| format!(r#"{{"type":"ProgressBytes","bytes":{b},"bytesTotal":100}}"#);
        let steps = |s: u64| format!(r#"{{"type":"ProgressSteps","steps":{s},"stepsTotal":4}}"#);
        assert_eq!(t.line(&bytes(50)), Some(0.45));
        // Same or lower: nothing to report (a second byte task starting over included).
        assert_eq!(t.line(&bytes(50)), None);
        assert_eq!(t.line(&bytes(10)), None);
        assert_eq!(t.line("garbage"), None);
        assert!((t.line(&bytes(100)).unwrap() - 0.9).abs() < 1e-9);
        assert!((t.line(&steps(2)).unwrap() - 0.95).abs() < 1e-9);
        assert!((t.line(&steps(4)).unwrap() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn a_fallen_back_boot_is_a_failed_update() {
        let p = Pending {
            version: "2".into(),
            digest: "sha256:new".into(),
            from: "1".into(),
        };
        assert_eq!(verdict(None, "sha256:old", true), BootVerdict::Nothing);
        assert_eq!(
            verdict(Some(&p), "sha256:new", true),
            BootVerdict::WaitForShell
        );
        assert_eq!(
            verdict(Some(&p), "sha256:old", false),
            BootVerdict::FellBack
        );
        assert_eq!(
            verdict(Some(&p), "sha256:old", true),
            BootVerdict::NotFinished
        );
    }

    #[test]
    fn the_boot_entry_comes_from_ostrees_argument() {
        let line = |n: &str| {
            format!(
                "BOOT_IMAGE=(hd0,gpt3)/boot/ostree/x/vmlinuz root=UUID=2 rw ostree=/ostree/boot.0/default/3fea/{n} quiet"
            )
        };
        assert!(is_default_boot(&line("0")));
        assert!(!is_default_boot(&line("1")));
        assert!(is_default_boot("root=/dev/sda1 rw"));
    }
}
