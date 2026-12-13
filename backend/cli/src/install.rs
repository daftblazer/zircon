//! `zircon install-system <device>`: the root helper behind the installer stick's screen (see
//! packaging/image/README.md). Runs from
//! `zircon-install-system@.service`, which the console user may start (polkit, installer image
//! only). It checks the device again with the rules that listed it, then has `bootc install
//! to-disk` copy the payload (the full Zircon image, an OCI folder on the stick) to it, and
//! reports where it is in `/run/zircon/install-status.json`.
//!
//! Nothing the caller says is trusted: the device must be a real block device node (not a link),
//! and the same one `lsblk` lists as an internal drive that is not the stick.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Args;
use zircon_console::installer::{self, STATUS_FILE, Status};

#[derive(Args, Clone)]
pub struct InstallArgs {
    /// The drive to erase and install to, e.g. /dev/nvme0n1
    device: PathBuf,
    /// The stick's data partition (mounted read-only while installing: the live system runs from
    /// RAM, so the stick may be pulled once the copy is done)
    #[arg(long, default_value = "/dev/disk/by-label/ZIRCON-INSTALL")]
    medium: PathBuf,
    /// Where to mount it
    #[arg(long, default_value = "/run/zircon-medium")]
    mount_point: PathBuf,
    /// The OCI folder holding the Zircon image to install, in place of the one on the stick
    /// (then nothing is mounted; tests)
    #[arg(long)]
    payload: Option<PathBuf>,
    /// Where the console reads the status
    #[arg(long, default_value = "/run/zircon")]
    run: PathBuf,
    /// `lsblk`
    #[arg(long, default_value = "lsblk")]
    lsblk: String,
    /// Where block devices' sysfs entries are
    #[arg(long, default_value = "/sys/class/block")]
    sysfs: PathBuf,
    /// Runs the installation: `<runner> <device> <payload>`; prints progress lines, exits 0 when
    /// the system is on the drive
    #[arg(long, default_value = "/usr/libexec/zircon/install-runner")]
    runner: String,
}

/// The device node, checked: `/dev/<name>`, a block device, not a link, no `..` games.
fn validate_node(device: &Path) -> Result<String> {
    let name = device
        .strip_prefix("/dev")
        .ok()
        .and_then(|n| n.to_str())
        .filter(|n| {
            !n.is_empty()
                && n.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
        .with_context(|| format!("{} is not a drive node under /dev", device.display()))?;
    let meta = std::fs::symlink_metadata(device).with_context(|| device.display().to_string())?;
    if !meta.file_type().is_block_device() {
        bail!("{} is not a block device", device.display());
    }
    Ok(name.to_string())
}

fn write_status(run: &Path, st: &Status) {
    let body = serde_json::to_vec(st).unwrap_or_default();
    let tmp = run.join(format!("{STATUS_FILE}.tmp"));
    let _ = std::fs::create_dir_all(run);
    let _ = std::fs::remove_file(&tmp);
    let res = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)
        .and_then(|mut f| f.write_all(&body))
        .and_then(|_| std::fs::rename(&tmp, run.join(STATUS_FILE)));
    if let Err(e) = res {
        eprintln!("install: can't write the status: {e}");
    }
}

/// Bytes written to the device so far: field 7 of `<sysfs>/<name>/stat` is sectors written.
fn bytes_written(sysfs: &Path, name: &str) -> u64 {
    std::fs::read_to_string(sysfs.join(name).join("stat"))
        .ok()
        .and_then(|t| {
            t.split_whitespace()
                .nth(6)
                .and_then(|s| s.parse::<u64>().ok())
        })
        .map_or(0, |sectors| sectors * 512)
}

/// How many bytes the installation writes in all, as recorded when the stick was made (the
/// image's size, `expected-bytes` next to the payload folder) plus what btrfs, the bootloader and
/// the relabelling add on top (fitted from one QEMU install, where the copy had written the
/// image's size again by 80% of the time); a guess without it.
fn expected_bytes(payload: &Path) -> u64 {
    std::fs::read_to_string(payload.with_file_name("expected-bytes"))
        .ok()
        .and_then(|t| t.trim().parse().ok())
        .filter(|n| *n > 0)
        .map_or(12 * 1024 * 1024 * 1024, |n: u64| n + n / 4)
}

/// The plain-words error for the last lines the runner printed.
fn plain_error(model: &str, tail: &[String]) -> String {
    let all = tail.join("\n").to_lowercase();
    let why = if all.contains("no space left") {
        "There was not enough room on it.".to_string()
    } else if all.contains("input/output error") || all.contains("i/o error") {
        "The drive could not be written (it may be damaged).".to_string()
    } else if all.contains("busy") {
        "The drive is in use.".to_string()
    } else {
        tail.last()
            .map(|l| format!("The installer said: {}", l.trim()))
            .unwrap_or_default()
    };
    format!("Zircon could not be copied to {model}. {why}")
        .trim()
        .to_string()
}

/// An error whose text is already in words for the screen.
#[derive(Debug)]
struct Failure(String);

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Failure {}

pub fn run(a: InstallArgs) -> Result<bool> {
    write_status(&a.run, &Status::new("preparing"));
    match install(&a) {
        Ok(()) => {
            write_status(&a.run, &Status::new("done"));
            println!("installed");
            Ok(true)
        }
        Err(e) => {
            eprintln!("install failed: {e:#}");
            let mut st = Status::new("failed");
            st.error = e
                .downcast_ref::<Failure>()
                .map_or_else(|| format!("{e:#}"), |f| f.0.clone());
            write_status(&a.run, &st);
            Ok(false)
        }
    }
}

fn install(a: &InstallArgs) -> Result<()> {
    let name = validate_node(&a.device)?;
    let out = Command::new(&a.lsblk)
        .args(["-J", "-b", "-o", installer::LSBLK_COLUMNS])
        .output()
        .context("lsblk")?;
    let json = String::from_utf8_lossy(&out.stdout);
    let drive = installer::check_target(&json, &a.device.display().to_string())
        .map_err(|e| Failure(format!("That drive can't be used: {e}")))?;
    let mounted = if a.payload.is_none() {
        mount_medium(a)?;
        true
    } else {
        false
    };
    let result = copy(a, &name, &drive.model);
    if mounted {
        let _ = Command::new("umount").arg(&a.mount_point).status();
    }
    result
}

fn mount_medium(a: &InstallArgs) -> Result<()> {
    std::fs::create_dir_all(&a.mount_point)?;
    let ok = Command::new("mount")
        .args(["-o", "ro"])
        .arg(&a.medium)
        .arg(&a.mount_point)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        return Err(Failure("The installer stick could not be read".into()).into());
    }
    Ok(())
}

/// Runs the runner on the payload and reports its progress until it ends.
fn copy(a: &InstallArgs, name: &str, model: &str) -> Result<()> {
    let payload = a
        .payload
        .clone()
        .unwrap_or_else(|| a.mount_point.join("payload/image"));
    if !payload.is_dir() {
        return Err(Failure("The system to install is missing from the stick".into()).into());
    }
    let expected = expected_bytes(&payload);
    let base = bytes_written(&a.sysfs, name);

    // The runner's output: the last lines (for the error) and whether it reached the bootloader.
    let tail = Arc::new(Mutex::new(Vec::<String>::new()));
    let finishing = Arc::new(Mutex::new(false));
    let mut child = Command::new("sh")
        .args(["-c", "exec \"$@\" 2>&1", "sh", &a.runner])
        .arg(&a.device)
        .arg(&payload)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("starting {}", a.runner))?;
    let reader = {
        let (tail, finishing) = (tail.clone(), finishing.clone());
        let out = child.stdout.take().context("runner output")?;
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                println!("{line}");
                if line.to_lowercase().contains("bootloader") {
                    *finishing.lock().unwrap() = true;
                }
                let mut t = tail.lock().unwrap();
                t.push(line);
                let excess = t.len().saturating_sub(20);
                t.drain(..excess);
            }
        })
    };
    let mut last: Option<(String, Option<u8>)> = None;
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        let written = bytes_written(&a.sysfs, name).saturating_sub(base);
        let (stage, percent) = if *finishing.lock().unwrap() {
            ("finishing", None)
        } else if written > 64 * 1024 * 1024 {
            // Never 100 until it is done: the bootloader step still follows.
            ("copying", Some((written * 100 / expected).min(99) as u8))
        } else {
            ("preparing", None)
        };
        // Monotonic: a percentage never goes back.
        let percent = match (&last, percent) {
            (Some((s, Some(p))), Some(q)) if s == "copying" => Some(q.max(*p)),
            (_, q) => q,
        };
        if last.as_ref() != Some(&(stage.to_string(), percent)) {
            last = Some((stage.to_string(), percent));
            write_status(
                &a.run,
                &Status {
                    stage: stage.into(),
                    percent,
                    error: String::new(),
                },
            );
        }
        std::thread::sleep(Duration::from_millis(500));
    };
    let _ = reader.join();
    if !status.success() {
        let t = tail.lock().unwrap().clone();
        return Err(Failure(plain_error(model, &t)).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_device_nodes_pass() {
        for bad in [
            "/dev/../etc/passwd",
            "/etc/passwd",
            "/dev/",
            "/dev/disk/by-id/x",
            "sda",
            "/dev/s da",
        ] {
            assert!(validate_node(Path::new(bad)).is_err(), "{bad}");
        }
        // A real node, but a character device.
        assert!(validate_node(Path::new("/dev/null")).is_err());
    }

    #[test]
    fn written_bytes_come_from_the_stat_file() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("vda")).unwrap();
        std::fs::write(d.path().join("vda/stat"), "1 2 3 4 5 6 2048 8 9 10 11\n").unwrap();
        assert_eq!(bytes_written(d.path(), "vda"), 2048 * 512);
        assert_eq!(bytes_written(d.path(), "nope"), 0);
    }

    #[test]
    fn errors_are_in_plain_words() {
        let e = plain_error("Some SSD", &["write: No space left on device".into()]);
        assert!(e.contains("Some SSD") && e.contains("not enough room"));
        let e = plain_error("Some SSD", &["weird".into()]);
        assert!(e.contains("weird"));
    }
}
