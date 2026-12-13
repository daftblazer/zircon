//! `zircon system`: the appliance's root helpers for system updates (see "System updates" in
//! `docs/repository-format.md`). `stage` runs from `zircon-update@<medium>.service`,
//! `boot-check` from `zircon-boot-check.service`. Paths and the `bootc` command can be changed
//! for tests.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use zircon_updates::system::{
    self, BootVerdict, Fetch, InstallTracker, PROGRESS_FILE, Pending, Progress, READY_FILE,
    RESULT_FILE, STATUS_FILE, Status, Step, SystemInfo,
};

#[derive(Subcommand)]
pub enum SystemCmd {
    /// Stage the newest system update on a medium (root): checked against the image's own keys,
    /// copied, checked again, then `bootc switch`. Applied on the next boot.
    Stage {
        /// The medium's root (the folder holding `updates/`)
        medium: PathBuf,
        #[command(flatten)]
        paths: Paths,
    },
    /// After a boot (root): keep a new system once the console shows its insert screen or a game is playing, or roll
    /// back to the previous one and restart
    BootCheck {
        /// How long the new system gets to reach the insert screen or start a game
        #[arg(long, default_value_t = 120)]
        timeout: u64,
        /// The command that restarts the machine after a rollback
        #[arg(long, default_value = "systemctl reboot")]
        reboot: String,
        #[command(flatten)]
        paths: Paths,
    },
}

#[derive(clap::Args, Clone)]
pub struct Paths {
    /// Keys allowed to sign system updates
    #[arg(long, default_value = system::KEYS_DIR)]
    keys: PathBuf,
    /// What the running image is (`system.toml`)
    #[arg(long, default_value = system::INFO_FILE)]
    info: PathBuf,
    /// Root-only state: the copy being checked, the pending update, a failed one
    #[arg(long, default_value = "/var/lib/zircon")]
    state: PathBuf,
    /// Where the console reads what happened (`stage`), the result of an update (`boot-check`),
    /// and the console's "insert screen drawn or game playing" mark
    #[arg(long, default_value = "/run/zircon")]
    run: PathBuf,
    /// The bootc command
    #[arg(long, default_value = "bootc")]
    bootc: String,
    /// The bootloader's try counter: `<cmd> try <n>` arms it, `<cmd> done` clears it
    #[arg(long, default_value = "/usr/libexec/zircon/boot-env")]
    boot_env: String,
    /// The kernel command line (which boot entry is running)
    #[arg(long, default_value = "/proc/cmdline")]
    cmdline: PathBuf,
}

impl Paths {
    fn pending(&self) -> PathBuf {
        self.state.join("system-update.toml")
    }
    fn failed(&self) -> PathBuf {
        self.state.join("system-update-failed.toml")
    }
    fn work(&self) -> PathBuf {
        self.state.join("system-update")
    }
}

pub fn run(cmd: SystemCmd) -> Result<bool> {
    match cmd {
        SystemCmd::Stage { medium, paths } => {
            let status = match stage(&medium, &paths) {
                Ok(s) => s,
                Err(e) => Status {
                    result: "failed".into(),
                    version: String::new(),
                    message: format!("{e:#}"),
                },
            };
            write_toml(&paths.run.join(STATUS_FILE), &status)?;
            println!("{}: {} {}", status.result, status.version, status.message);
            Ok(status.result != "failed")
        }
        SystemCmd::BootCheck {
            timeout,
            reboot,
            paths,
        } => boot_check(&paths, Duration::from_secs(timeout), &reboot),
    }
}

fn stage(medium: &Path, paths: &Paths) -> Result<Status> {
    let current = SystemInfo::load(&paths.info)
        .with_context(|| format!("{} is missing: not an appliance", paths.info.display()))?;
    let keys = system::load_keys(&paths.keys);
    let (packages, unreadable) = zircon_updates::pack::scan(medium);
    for e in unreadable {
        eprintln!("skipping {e}");
    }
    let p = match system::choose(&packages, &current, zircon_launch::ids::host_arch(), &keys) {
        system::Choice::Update(p) => p.clone(),
        system::Choice::Untrusted => {
            bail!("the drive's system update isn't signed by the key this system is locked to")
        }
        system::Choice::Nothing => {
            return Ok(Status {
                result: "none".into(),
                version: current.version,
                message: "nothing newer than this system on the drive".into(),
            });
        }
    };
    // What the console's update screen shows: the step and one bar over all of them.
    let mut report = Reporter::new(paths.run.join(PROGRESS_FILE));
    report.set(Progress::at(Step::Copying, 0.0));
    let copy = system::fetch_with(&p, &paths.work(), &mut |f| {
        report.set(match f {
            Fetch::Copying { done, total } => {
                Progress::at(Step::Copying, done as f64 / total.max(1) as f64)
            }
            Fetch::Checking => Progress::at(Step::Checking, 0.0),
        })
    })
    .map_err(anyhow::Error::msg)?;
    report.set(Progress::at(Step::Installing, 0.0));
    let switched = bootc_switch(&paths.bootc, &copy, &mut |within| {
        report.set(Progress::at(Step::Installing, within))
    });
    // Imported into the system's own storage (or failed): the copy isn't needed either way.
    let _ = std::fs::remove_file(&copy);
    report.finish();
    switched?;
    let digest = bootc_digest(&paths.bootc, "staged")?;
    write_toml(
        &paths.pending(),
        &Pending {
            version: p.version.clone(),
            digest,
            from: current.version,
        },
    )?;
    let _ = std::fs::remove_file(paths.failed());
    // A kernel that never reaches the boot check can't roll itself back: the bootloader gives
    // the new system TRIES starts, then boots the previous one.
    if let Err(e) = run_cmd(&paths.boot_env, &["try", &TRIES.to_string()]) {
        eprintln!("the bootloader won't fall back by itself: {e:#}");
    }
    Ok(Status {
        result: "staged".into(),
        version: p.version,
        message: "restart to finish".into(),
    })
}

/// How many times the bootloader starts a new system before it goes back to the previous one.
const TRIES: u32 = 3;

/// A failed update, kept in root-only state across the rollback's restart.
#[derive(Debug, Serialize, Deserialize)]
struct Failed {
    version: String,
    from: String,
}

fn boot_check(paths: &Paths, timeout: Duration, reboot: &str) -> Result<bool> {
    let result = paths.run.join(RESULT_FILE);
    let went_back = |p: &Failed| {
        format!(
            "The system update to {} didn't start, so the console went back to {}.\n",
            p.version, p.from
        )
    };
    // A rollback from the last boot: tell the console.
    if let Some(f) = read_toml::<Failed>(&paths.failed()) {
        std::fs::write(&result, went_back(&f))?;
        let _ = std::fs::remove_file(paths.failed());
    }
    let Some(p) = read_toml::<Pending>(&paths.pending()) else {
        // Nothing on trial: make sure the bootloader isn't counting either.
        clear_tries(paths);
        return Ok(true);
    };
    let booted = bootc_digest(&paths.bootc, "booted")?;
    let cmdline = std::fs::read_to_string(&paths.cmdline).unwrap_or_default();
    let failed = Failed {
        version: p.version.clone(),
        from: p.from.clone(),
    };
    match system::verdict(Some(&p), &booted, system::is_default_boot(&cmdline)) {
        BootVerdict::Nothing => Ok(true),
        BootVerdict::NotFinished => {
            std::fs::write(
                &result,
                format!(
                    "The system update to {} wasn't finished: the console was switched off \
                     before it restarted. Insert the update drive to install it again.\n",
                    p.version
                ),
            )?;
            std::fs::remove_file(paths.pending())?;
            clear_tries(paths);
            Ok(true)
        }
        BootVerdict::FellBack => {
            // Running the fallback entry: make it the default again, then stop counting. If that
            // fails, the counter stays run out and the bootloader keeps choosing this system.
            eprintln!(
                "system {} didn't start; running {} from the fallback entry",
                p.version, p.from
            );
            match bootc(&paths.bootc, &["rollback"], None) {
                Ok(()) => clear_tries(paths),
                Err(e) => eprintln!("{e:#}"),
            }
            std::fs::write(&result, went_back(&failed))?;
            std::fs::remove_file(paths.pending())?;
            // Handled: the running system is the one to keep.
            Ok(true)
        }
        BootVerdict::WaitForShell => {
            let ready = paths.run.join(READY_FILE);
            let until = std::time::Instant::now() + timeout;
            while std::time::Instant::now() < until {
                if ready.exists() {
                    clear_tries(paths);
                    std::fs::remove_file(paths.pending())?;
                    std::fs::write(
                        &result,
                        format!("The system was updated to {}.\n", p.version),
                    )?;
                    println!(
                        "system {} is up (insert screen or a game playing): kept",
                        p.version
                    );
                    return Ok(true);
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            eprintln!(
                "system {} neither showed the insert screen nor started a game in {} s: rolling back",
                p.version,
                timeout.as_secs()
            );
            // If the rollback itself fails, restart anyway: the bootloader's counter is still
            // armed and falls back once the tries run out.
            match bootc(&paths.bootc, &["rollback"], None) {
                Ok(()) => {
                    write_toml(&paths.failed(), &failed)?;
                    std::fs::remove_file(paths.pending())?;
                    clear_tries(paths);
                }
                Err(e) => eprintln!("{e:#}"),
            }
            run_cmd(reboot, &[]).context("restarting")?;
            Ok(false)
        }
    }
}

/// Stops the bootloader counting tries (the new system proved itself, or it's been undone).
fn clear_tries(paths: &Paths) {
    if let Err(e) = run_cmd(&paths.boot_env, &["done"]) {
        eprintln!("clearing the bootloader's try counter: {e:#}");
    }
}

/// Runs a command given as words (a program and its first arguments), plus `args`.
fn run_cmd(cmd: &str, args: &[&str]) -> Result<()> {
    let mut words = cmd.split_whitespace();
    let prog = words.next().context("no command")?;
    let st = std::process::Command::new(prog)
        .args(words)
        .args(args)
        .status()
        .with_context(|| format!("running {cmd}"))?;
    if !st.success() {
        bail!("{cmd} {} failed ({st})", args.join(" "));
    }
    Ok(())
}

/// How often the progress file is rewritten at most (the console looks at it a few times a
/// second; a rewrite per copied chunk would be thousands).
const REPORT_EVERY: Duration = Duration::from_millis(250);

/// Writes [`Progress`] to the run folder for the console, no more often than [`REPORT_EVERY`]
/// (a step's first report always goes out). A file that can't be written is no reason to stop
/// updating: the bar just doesn't move.
struct Reporter {
    path: PathBuf,
    last: Option<(std::time::Instant, Step)>,
}

impl Reporter {
    fn new(path: PathBuf) -> Self {
        Reporter { path, last: None }
    }

    fn set(&mut self, p: Progress) {
        let now = std::time::Instant::now();
        if let Some((at, step)) = self.last
            && step == p.step
            && now.duration_since(at) < REPORT_EVERY
        {
            return;
        }
        self.last = Some((now, p.step));
        self.write(&p);
    }

    fn write(&self, p: &Progress) {
        let tmp = self.path.with_extension("tmp");
        let done = serde_json::to_vec(p)
            .map_err(std::io::Error::other)
            .and_then(|b| {
                if let Some(d) = self.path.parent() {
                    std::fs::create_dir_all(d)?;
                }
                std::fs::write(&tmp, b)
            })
            .and_then(|_| std::fs::rename(&tmp, &self.path));
        if let Err(e) = done {
            eprintln!("can't write {}: {e}", self.path.display());
        }
    }

    /// The staging is over: nothing more to show.
    fn finish(&self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// `bootc switch --transport oci-archive --progress-fd <fd> <archive>`, telling `on_progress`
/// (0 to 1) how far installing is. bootc writes its JSON Lines progress to a pipe we hand it as
/// `--progress-fd`; the lines are parsed as they come ([`InstallTracker`]), so anything bootc
/// adds or changes in them only makes the bar coarser, never fails the update.
fn bootc_switch(cmd: &str, archive: &Path, on_progress: &mut dyn FnMut(f64)) -> Result<()> {
    use std::io::BufRead;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    let (reader, writer) = std::io::pipe().context("making bootc's progress pipe")?;
    let fd = writer.as_raw_fd();
    let mut c = std::process::Command::new(cmd);
    c.args(["switch", "--transport", "oci-archive", "--progress-fd"])
        .arg(fd.to_string())
        .arg(archive);
    // Rust opens pipes close-on-exec; bootc needs this end to stay open across exec.
    // SAFETY: only `fcntl`, which is async-signal-safe, runs between fork and exec.
    unsafe {
        c.pre_exec(move || {
            if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = c.spawn().with_context(|| format!("running {cmd}"))?;
    // Only bootc may hold the write end: the reader ends when bootc does.
    drop(writer);
    let mut tracker = InstallTracker::default();
    for line in std::io::BufReader::new(reader)
        .lines()
        .map_while(|l| l.ok())
    {
        if let Some(f) = tracker.line(&line) {
            on_progress(f);
        }
    }
    let st = child.wait().with_context(|| format!("running {cmd}"))?;
    if !st.success() {
        bail!("{cmd} switch failed ({st})");
    }
    Ok(())
}

fn bootc(cmd: &str, args: &[&str], path: Option<&Path>) -> Result<()> {
    let mut c = std::process::Command::new(cmd);
    c.args(args);
    if let Some(p) = path {
        c.arg(p);
    }
    let st = c.status().with_context(|| format!("running {cmd}"))?;
    if !st.success() {
        bail!("{cmd} {} failed ({st})", args.join(" "));
    }
    Ok(())
}

/// The `booted` or `staged` image's digest from `bootc status --json`.
fn bootc_digest(cmd: &str, which: &str) -> Result<String> {
    let out = std::process::Command::new(cmd)
        .args(["status", "--json"])
        .output()
        .with_context(|| format!("running {cmd} status"))?;
    if !out.status.success() {
        bail!("{cmd} status failed");
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).context("bootc status")?;
    v["status"][which]["image"]["imageDigest"]
        .as_str()
        .map(String::from)
        .with_context(|| format!("bootc status shows no {which} image"))
}

fn read_toml<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    toml::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

fn write_toml<T: Serialize>(path: &Path, v: &T) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, toml::to_string(v)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in `bootc` that writes the given lines to the descriptor named by `--progress-fd`
    /// and exits with `code`.
    fn fake_bootc(dir: &Path, lines: &[&str], code: i32) -> String {
        let path = dir.join("bootc");
        let mut script = String::from(
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n  [ \"$1\" = --progress-fd ] && fd=$2\n  shift\ndone\n",
        );
        for l in lines {
            script.push_str(&format!("echo '{l}' >&$fd\n"));
        }
        script.push_str(&format!("exit {code}\n"));
        // Made by another process: a file this one had open for writing can still be open in a
        // child another test is just starting, and running it then fails with "text file busy".
        let src = path.with_extension("src");
        std::fs::write(&src, script).unwrap();
        let made = std::process::Command::new("install")
            .args(["-m", "755", "--"])
            .arg(&src)
            .arg(&path)
            .status()
            .unwrap();
        assert!(made.success());
        std::fs::remove_file(&src).unwrap();
        path.display().to_string()
    }

    #[test]
    fn installing_reports_what_bootc_writes_to_the_progress_fd() {
        let dir = tempfile::tempdir().unwrap();
        let bootc = fake_bootc(
            dir.path(),
            &[
                r#"{"type":"Start","version":"0.1.0"}"#,
                r#"{"type":"ProgressBytes","bytes":25,"bytesTotal":100}"#,
                "bootc is chatty and not always JSON",
                r#"{"type":"ProgressBytes","bytes":100,"bytesTotal":100}"#,
                r#"{"type":"ProgressSteps","steps":1,"stepsTotal":2}"#,
            ],
            0,
        );
        let mut seen = Vec::new();
        bootc_switch(&bootc, Path::new("/nonexistent.ociarchive"), &mut |f| {
            seen.push(f)
        })
        .unwrap();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert!((seen[0] - 0.225).abs() < 1e-9);
        assert!((seen[1] - 0.9).abs() < 1e-9);
        assert!((seen[2] - 0.95).abs() < 1e-9);
    }

    #[test]
    fn a_failing_bootc_fails_the_update_whatever_it_reported() {
        let dir = tempfile::tempdir().unwrap();
        let bootc = fake_bootc(
            dir.path(),
            &[r#"{"type":"ProgressBytes","bytes":1,"bytesTotal":2}"#],
            3,
        );
        assert!(bootc_switch(&bootc, Path::new("x"), &mut |_| {}).is_err());
        // And one that writes nothing at all still succeeds.
        let quiet = fake_bootc(dir.path(), &[], 0);
        let mut n = 0;
        bootc_switch(&quiet, Path::new("x"), &mut |_| n += 1).unwrap();
        assert_eq!(n, 0);
    }

    #[test]
    fn the_progress_file_is_throttled_per_step_and_removed_at_the_end() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("run/progress");
        let mut r = Reporter::new(file.clone());
        let read =
            || -> Progress { serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap() };
        r.set(Progress::at(Step::Copying, 0.1));
        assert_eq!(read().step, Step::Copying);
        // Too soon, same step: not written.
        r.set(Progress::at(Step::Copying, 0.2));
        assert!((read().fraction - 0.03).abs() < 1e-9);
        // A new step always goes out at once.
        r.set(Progress::at(Step::Checking, 0.0));
        assert_eq!(read().step, Step::Checking);
        r.finish();
        assert!(!file.exists());
    }
}
