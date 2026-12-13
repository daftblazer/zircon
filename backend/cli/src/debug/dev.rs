//! Development programs: while remote debugging is on, a newly built shell, CLI, input daemon or
//! video player can be pushed to the console and used in place of the system's own, with no
//! image build. The pushed files live in the dev folder (in `/var`) and are bind-mounted over
//! the read-only system's files, now and at every start (`zircon debug apply`, from
//! `zircon-dev.service`). They go away when debugging is switched off, and when the system is
//! updated: they were built for the version they were pushed onto.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::{Paths, run_cmd};

/// What may be replaced: the file's name, and where the system keeps it (under the root).
pub const PROGRAMS: [(&str, &str); 4] = [
    ("zircon-ui", "usr/bin/zircon-ui"),
    ("zircon", "usr/bin/zircon"),
    ("zircon-input", "usr/bin/zircon-input"),
    ("zircon-video", "usr/lib/zircon/players/zircon-video"),
];

const VERSION_FILE: &str = "version";

fn bin(p: &Paths) -> PathBuf {
    p.dev_dir.join("bin")
}

fn target(p: &Paths, rel: &str) -> PathBuf {
    p.root.join(rel)
}

fn system_version(p: &Paths) -> Result<String> {
    Ok(zircon_updates::system::SystemInfo::load(&p.system_info)
        .with_context(|| format!("{} is missing: not an appliance", p.system_info.display()))?
        .version)
}

/// Takes the files (each named like one of [`PROGRAMS`]) into the dev folder and puts them in
/// use. Only while debugging is on.
pub fn push(p: &Paths, files: &[PathBuf]) -> Result<()> {
    if !p.keys_file.exists() {
        bail!("remote debugging is off: allow a debug key on the console first");
    }
    if files.is_empty() {
        bail!("no files to push");
    }
    let version = system_version(p)?;
    let mut picked = Vec::new();
    for f in files {
        let name = f.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        let Some((name, rel)) = PROGRAMS.iter().find(|(n, _)| *n == name) else {
            let known: Vec<&str> = PROGRAMS.iter().map(|(n, _)| *n).collect();
            bail!(
                "{} isn't one of the system's programs ({})",
                f.display(),
                known.join(", ")
            );
        };
        if !f.is_file() {
            bail!("{} isn't a file", f.display());
        }
        picked.push((f, *name, *rel));
    }
    std::fs::create_dir_all(bin(p))?;
    for (from, name, rel) in picked {
        use std::os::unix::fs::PermissionsExt;
        let to = bin(p).join(name);
        let part = bin(p).join(format!("{name}.part"));
        std::fs::copy(from, &part).with_context(|| format!("copying {}", from.display()))?;
        std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755))?;
        // The system file's SELinux label, so services may run it (best effort: no SELinux, no need).
        let reference = format!("--reference={}", target(p, rel).display());
        let _ = run_cmd(&p.chcon, &[&reference, &part.to_string_lossy()]);
        std::fs::rename(&part, &to)?;
        println!("took {name}");
    }
    std::fs::write(p.dev_dir.join(VERSION_FILE), format!("{version}\n"))?;
    bind_all(p)
}

/// At every start: puts the pushed programs back in use, or drops them if debugging is off or
/// the system is no longer the one they were pushed onto.
pub fn apply(p: &Paths) -> Result<()> {
    if !bin(p).is_dir() {
        return Ok(());
    }
    let pushed_on = std::fs::read_to_string(p.dev_dir.join(VERSION_FILE)).unwrap_or_default();
    let version = system_version(p)?;
    if !p.keys_file.exists() {
        println!("remote debugging is off: dropping the development programs");
        return clear(p);
    }
    if pushed_on.trim() != version {
        println!(
            "the system is {version} now, not {}: dropping the development programs",
            pushed_on.trim()
        );
        return clear(p);
    }
    bind_all(p)
}

/// Back to the system's own programs (the running ones stay until they are restarted).
pub fn clear(p: &Paths) -> Result<()> {
    for (_, rel) in PROGRAMS {
        unbind(p, &target(p, rel));
    }
    match std::fs::remove_dir_all(&p.dev_dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(e).with_context(|| format!("removing {}", p.dev_dir.display()))
        }
        _ => Ok(()),
    }
}

fn bind_all(p: &Paths) -> Result<()> {
    for (name, rel) in PROGRAMS {
        let from = bin(p).join(name);
        if !from.is_file() {
            continue;
        }
        let to = target(p, rel);
        // A bind holds the file it was made with: a newer push needs a new one.
        unbind(p, &to);
        run_cmd(
            &p.mount,
            &["--bind", &from.to_string_lossy(), &to.to_string_lossy()],
        )
        .with_context(|| format!("putting {name} in use"))?;
        println!("{name}: in use from {}", from.display());
    }
    Ok(())
}

/// Takes every mount off `at` (lazily: a running program keeps its file until it ends).
fn unbind(p: &Paths, at: &Path) {
    let mounts = std::fs::read_to_string(&p.mountinfo).unwrap_or_default();
    for _ in 0..mounted(&mounts, at) {
        let _ = run_cmd(&p.umount, &["-l", &at.to_string_lossy()]);
    }
}

/// How many mounts in a `mountinfo` text sit exactly on `at`.
fn mounted(mountinfo: &str, at: &Path) -> usize {
    let at = at.to_string_lossy();
    mountinfo
        .lines()
        .filter(|l| l.split(' ').nth(4) == Some(at.as_ref()))
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_mounts_on_a_path() {
        let info = "36 1 0:30 / / rw - btrfs /dev/x rw\n\
                    90 36 0:40 /dev/bin/zircon-ui /usr/bin/zircon-ui rw - btrfs /dev/x rw\n\
                    91 36 0:40 /dev/bin/zircon-ui /usr/bin/zircon-ui rw - btrfs /dev/x rw\n\
                    92 36 0:40 /dev/bin/zircon /usr/bin/zircon rw - btrfs /dev/x rw\n";
        assert_eq!(mounted(info, Path::new("/usr/bin/zircon-ui")), 2);
        assert_eq!(mounted(info, Path::new("/usr/bin/zircon")), 1);
        assert_eq!(mounted(info, Path::new("/usr/bin/zircon-input")), 0);
    }
}
