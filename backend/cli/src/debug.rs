//! `zircon debug enable|disable`: the root helper behind Settings > Remote debugging (see
//! "Debug mode" in docs/repository-format.md). `enable` runs from `zircon-debug@enable.service`:
//! it reads the key the console left in its run folder, checks it again, and makes it the only
//! key that can log in to the console user over SSH (key authentication only, no root, nobody
//! else). `disable` takes all of that away. Paths and commands can be changed for tests.
//!
//! Root never writes in a folder the console user (or a game, which runs as that user) can
//! change: the key goes in a root-owned file that the sshd drop-in names, not `~/.ssh`, and the
//! request is read without following links.

use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::{Args, Subcommand};
use zircon_console::debug::{DebugKey, REQUEST_KEY, validate_key};

mod dev;

#[derive(Subcommand)]
pub enum DebugCmd {
    /// Allow the key in the run folder to log in over SSH, and start sshd (root)
    Enable {
        #[command(flatten)]
        paths: Paths,
    },
    /// Remove the key, stop and disable sshd, drop the development programs (root)
    Disable {
        #[command(flatten)]
        paths: Paths,
    },
    /// Use these newly built programs (zircon-ui, zircon, zircon-input, zircon-video) in place
    /// of the system's own, until debugging is switched off or the system is updated (root)
    Push {
        files: Vec<PathBuf>,
        #[command(flatten)]
        paths: Paths,
    },
    /// At startup: put the pushed programs back in use, or drop them if they no longer apply (root)
    Apply {
        #[command(flatten)]
        paths: Paths,
    },
    /// Go back to the system's own programs (root)
    Clear {
        #[command(flatten)]
        paths: Paths,
    },
}

#[derive(Args, Clone)]
pub struct Paths {
    /// Where the console leaves the key it asks about
    #[arg(long, default_value = "/run/zircon")]
    run: PathBuf,
    /// The console user
    #[arg(long, default_value = "zircon")]
    user: String,
    #[arg(long, default_value_t = 1000)]
    uid: u32,
    /// The one key allowed to log in while debugging is on (root-owned; the drop-in names it)
    #[arg(long, default_value = "/etc/zircon/debug_authorized_keys")]
    keys_file: PathBuf,
    /// Where sshd reads configuration drop-ins from
    #[arg(long, default_value = "/etc/ssh/sshd_config.d")]
    sshd_dir: PathBuf,
    /// The group file, and the one the image ships its own groups in (on an immutable system a
    /// group like `systemd-journal` may exist only there)
    #[arg(long, default_value = "/etc/group")]
    group_file: PathBuf,
    #[arg(long, default_value = "/usr/lib/group")]
    group_fallback: PathBuf,
    /// Runs `<cmd> enable --now sshd.service` and `<cmd> disable --now sshd.service`
    #[arg(long, default_value = "systemctl")]
    systemctl: String,
    /// Run on the files this writes, if it exists (SELinux labels)
    #[arg(long, default_value = "restorecon")]
    restorecon: String,
    /// Ends a logged-in session of the user's sshd on `disable`: run as `<cmd> <uid>`
    #[arg(long, default_value = "/usr/libexec/zircon/end-ssh-sessions")]
    end_sessions: String,
    /// The rule that lets the user become root while debugging is on
    #[arg(long, default_value = "/etc/sudoers.d/zircon-debug")]
    sudoers_file: PathBuf,
    /// Where pushed development programs are kept
    #[arg(long, default_value = "/var/lib/zircon/dev")]
    dev_dir: PathBuf,
    /// The system's files are under here
    #[arg(long, default_value = "/")]
    root: PathBuf,
    /// The running system's version
    #[arg(long, default_value = "/usr/lib/zircon/system.toml")]
    system_info: PathBuf,
    #[arg(long, default_value = "/proc/self/mountinfo")]
    mountinfo: PathBuf,
    #[arg(long, default_value = "mount")]
    mount: String,
    #[arg(long, default_value = "umount")]
    umount: String,
    #[arg(long, default_value = "chcon")]
    chcon: String,
}

/// The group that lets the user read the whole journal.
const JOURNAL_GROUP: &str = "systemd-journal";
const DROP_IN: &str = "10-zircon-debug.conf";

impl Paths {
    fn authorized_keys(&self) -> PathBuf {
        self.keys_file.clone()
    }
    fn drop_in(&self) -> PathBuf {
        self.sshd_dir.join(DROP_IN)
    }
}

pub fn run(cmd: DebugCmd) -> Result<bool> {
    match cmd {
        DebugCmd::Enable { paths } => {
            if let Err(e) = enable(&paths) {
                // Leave nothing half on.
                let _ = disable(&paths);
                return Err(e);
            }
            println!("remote debugging on for {}", paths.user);
        }
        DebugCmd::Disable { paths } => {
            disable(&paths)?;
            println!("remote debugging off");
        }
        DebugCmd::Push { files, paths } => dev::push(&paths, &files)?,
        DebugCmd::Apply { paths } => dev::apply(&paths)?,
        DebugCmd::Clear { paths } => {
            dev::clear(&paths)?;
            println!("back to the system's own programs");
        }
    }
    Ok(true)
}

/// The sshd settings while debugging is on: this user, this key kind, nothing else. sshd keeps
/// the first value it reads, and `10-` comes before the distribution's own drop-ins.
fn sshd_config(user: &str, keys: &Path) -> String {
    format!(
        "# Written by zircon while remote debugging is on; removed when it is switched off.\n\
         AuthorizedKeysFile {keys}\n\
         PermitRootLogin no\n\
         PasswordAuthentication no\n\
         KbdInteractiveAuthentication no\n\
         PubkeyAuthentication yes\n\
         AuthenticationMethods publickey\n\
         AllowUsers {user}\n\
         AllowTcpForwarding no\n\
         X11Forwarding no\n",
        keys = keys.display()
    )
}

fn enable(p: &Paths) -> Result<()> {
    let request = p.run.join(REQUEST_KEY);
    let text = read_request(&request)
        .with_context(|| format!("no key to allow in {}", request.display()))?;
    let _ = std::fs::remove_file(&request);
    let key = validate_key(&text).map_err(anyhow::Error::msg)?;
    install_key(p, &key)?;
    set_member(
        &p.group_file,
        &p.group_fallback,
        JOURNAL_GROUP,
        &p.user,
        true,
    )?;
    write_file(
        &p.drop_in(),
        sshd_config(&p.user, &p.keys_file).as_bytes(),
        0o644,
        None,
    )?;
    // Root while debugging is on: whoever holds the key owns the console anyway, and a broken
    // updater or system file can then be repaired without reinstalling.
    write_file(
        &p.sudoers_file,
        format!("{} ALL=(ALL) NOPASSWD: ALL\n", p.user).as_bytes(),
        0o440,
        None,
    )?;
    relabel(p, &[&p.keys_file, &p.drop_in(), &p.sudoers_file]);
    run_cmd(&p.systemctl, &["enable", "--now", "sshd.service"])
}

fn disable(p: &Paths) -> Result<()> {
    // Close the door first, then stop the server.
    let _ = std::fs::remove_file(p.drop_in());
    let _ = std::fs::remove_file(p.authorized_keys());
    let _ = std::fs::remove_file(p.run.join(REQUEST_KEY));
    let _ = std::fs::remove_file(&p.sudoers_file);
    if let Err(e) = dev::clear(p) {
        eprintln!("{e:#}");
    }
    set_member(
        &p.group_file,
        &p.group_fallback,
        JOURNAL_GROUP,
        &p.user,
        false,
    )?;
    let _ = run_cmd(&p.end_sessions, &[&p.uid.to_string()]);
    run_cmd(&p.systemctl, &["disable", "--now", "sshd.service"])
}

/// The keys file holds this key and nothing else (root's, readable by sshd's user checks).
fn install_key(p: &Paths, key: &DebugKey) -> Result<()> {
    write_file(
        &p.authorized_keys(),
        format!("{}\n", key.line()).as_bytes(),
        0o644,
        None,
    )
}

/// The key the console asks about: a plain file, never a link (the run folder is the console
/// user's), and small.
fn read_request(path: &Path) -> Result<String> {
    use std::io::Read;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    if !f.metadata()?.is_file() {
        bail!("not a plain file");
    }
    let mut text = String::new();
    f.take(16 * 1024).read_to_string(&mut text)?;
    Ok(text)
}

/// Writes `path` whole (a temporary file renamed over it), with this mode and owner.
fn write_file(path: &Path, data: &[u8], mode: u32, owner: Option<(u32, u32)>) -> Result<()> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .with_context(|| tmp.display().to_string())?;
    f.write_all(data)?;
    f.sync_all()?;
    if let Some((uid, gid)) = owner {
        std::os::unix::fs::chown(&tmp, Some(uid), Some(gid))?;
    }
    std::fs::rename(&tmp, path).with_context(|| path.display().to_string())
}

/// Adds `user` to (or removes it from) `group` in `group_file`. A group that only the image's own
/// file has (`fallback`) is copied into `group_file` first, as `usermod` can't on such a system.
fn set_member(
    group_file: &Path,
    fallback: &Path,
    group: &str,
    user: &str,
    present: bool,
) -> Result<()> {
    let mut lines: Vec<String> = std::fs::read_to_string(group_file)
        .unwrap_or_default()
        .lines()
        .map(String::from)
        .collect();
    let find = |lines: &[String]| {
        lines
            .iter()
            .position(|l| l.split(':').next() == Some(group))
    };
    if find(&lines).is_none() {
        let shipped = std::fs::read_to_string(fallback).unwrap_or_default();
        let Some(line) = shipped.lines().find(|l| l.split(':').next() == Some(group)) else {
            if present {
                bail!("the system has no {group} group");
            }
            return Ok(());
        };
        if !present {
            return Ok(());
        }
        lines.push(line.to_string());
    }
    let i = find(&lines).expect("just made sure");
    let fields: Vec<&str> = lines[i].splitn(4, ':').collect();
    let [name, pass, gid] = fields[..3] else {
        bail!("{group}: a damaged group line");
    };
    let mut members: Vec<&str> = fields
        .get(3)
        .map(|m| {
            m.split(',')
                .filter(|m| !m.is_empty() && *m != user)
                .collect()
        })
        .unwrap_or_default();
    if present {
        members.push(user);
    }
    lines[i] = format!("{name}:{pass}:{gid}:{}", members.join(","));
    let mut text = lines.join("\n");
    text.push('\n');
    write_file(group_file, text.as_bytes(), 0o644, None)
}

/// Gives the files their proper SELinux labels, where there is SELinux (best effort).
fn relabel(p: &Paths, paths: &[&Path]) {
    for path in paths {
        let _ = std::process::Command::new(&p.restorecon)
            .arg("-R")
            .arg(path)
            .status();
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKsiVGZvDkCKDDkDt1X8lWuS5 me@laptop";

    /// A root folder with the files the helper touches, and a stand-in `systemctl` that logs.
    struct Root {
        dir: tempfile::TempDir,
        paths: Paths,
    }

    impl Root {
        fn new() -> Root {
            let dir = tempfile::tempdir().unwrap();
            let r = dir.path();
            std::fs::create_dir_all(r.join("run")).unwrap();
            std::fs::write(
                r.join("group"),
                "root:x:0:\nwheel:x:10:\nusers:x:100:other\n",
            )
            .unwrap();
            std::fs::write(
                r.join("lib-group"),
                "systemd-journal:x:190:\nnobody:x:65534:\n",
            )
            .unwrap();
            let tool = |name: &str, body: &str| {
                let f = r.join(name);
                // Made by another process: a file this one had open for writing can still be open in a
                // child another test is just starting, and running it then fails with "text file busy".
                let src = f.with_extension("src");
                std::fs::write(&src, format!("#!/bin/sh\n{body}\n")).unwrap();
                let made = std::process::Command::new("install")
                    .args(["-m", "755", "--"])
                    .arg(&src)
                    .arg(&f)
                    .status()
                    .unwrap();
                assert!(made.success());
                std::fs::remove_file(&src).unwrap();
                f.display().to_string()
            };
            let log = r.join("calls.log").display().to_string();
            let paths = Paths {
                run: r.join("run"),
                user: "zircon".into(),
                uid: unsafe { libc::geteuid() },
                keys_file: r.join("etc/debug_authorized_keys"),
                sshd_dir: r.join("sshd_config.d"),
                group_file: r.join("group"),
                group_fallback: r.join("lib-group"),
                systemctl: tool("systemctl", &format!("echo \"systemctl $*\" >> {log}")),
                restorecon: tool("restorecon", "exit 0"),
                end_sessions: tool("end", &format!("echo \"end $*\" >> {log}")),
                sudoers_file: r.join("etc/sudoers-zircon-debug"),
                dev_dir: r.join("dev"),
                root: r.join("root"),
                system_info: r.join("system.toml"),
                mountinfo: r.join("mountinfo"),
                mount: tool("mount", &format!("echo \"mount $*\" >> {log}")),
                umount: tool("umount", &format!("echo \"umount $*\" >> {log}")),
                chcon: tool("chcon", "exit 0"),
            };
            std::fs::write(
                r.join("system.toml"),
                "id = \"zircon\"\nversion = \"2026.12.1\"\n",
            )
            .unwrap();
            Root { dir, paths }
        }
        fn ask(&self, key: &str) {
            std::fs::write(self.paths.run.join(REQUEST_KEY), key).unwrap();
        }
        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.dir.path().join(rel)).unwrap_or_default()
        }
    }

    #[test]
    fn enabling_installs_the_one_key_and_starts_sshd() {
        let r = Root::new();
        r.ask(&format!("{KEY}\n"));
        enable(&r.paths).unwrap();
        assert_eq!(r.read("etc/debug_authorized_keys"), format!("{KEY}\n"));
        let mode = |rel: &str| {
            std::fs::metadata(r.dir.path().join(rel))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("etc/debug_authorized_keys"), 0o644);
        let conf = r.read("sshd_config.d/10-zircon-debug.conf");
        for line in [
            "PasswordAuthentication no",
            "PermitRootLogin no",
            "AllowUsers zircon",
            "AuthenticationMethods publickey",
            &format!("AuthorizedKeysFile {}", r.paths.keys_file.display()),
        ] {
            assert!(conf.lines().any(|l| l == line), "{line}");
        }
        // The journal group came from the image's own file, with the user in it.
        assert!(
            r.read("group")
                .lines()
                .any(|l| l == "systemd-journal:x:190:zircon")
        );
        assert!(r.read("group").contains("users:x:100:other"));
        assert!(
            r.read("calls.log")
                .contains("systemctl enable --now sshd.service")
        );
        // The request is gone once read.
        assert!(!r.paths.run.join(REQUEST_KEY).exists());
    }

    #[test]
    fn debugging_gives_root_and_takes_it_back() {
        let r = Root::new();
        r.ask(KEY);
        enable(&r.paths).unwrap();
        assert_eq!(
            r.read("etc/sudoers-zircon-debug"),
            "zircon ALL=(ALL) NOPASSWD: ALL\n"
        );
        let mode = std::fs::metadata(&r.paths.sudoers_file)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o440);
        disable(&r.paths).unwrap();
        assert!(!r.paths.sudoers_file.exists());
    }

    #[test]
    fn pushed_programs_are_used_until_debugging_ends_or_the_system_changes() {
        let r = Root::new();
        let built = r.dir.path().join("built");
        std::fs::create_dir_all(&built).unwrap();
        std::fs::write(built.join("zircon-ui"), "new shell").unwrap();
        std::fs::write(built.join("passwd"), "x").unwrap();
        // Not without debugging on, and only the system's own programs.
        assert!(dev::push(&r.paths, &[built.join("zircon-ui")]).is_err());
        r.ask(KEY);
        enable(&r.paths).unwrap();
        assert!(dev::push(&r.paths, &[built.join("passwd")]).is_err());
        assert!(!r.paths.dev_dir.exists());
        dev::push(&r.paths, &[built.join("zircon-ui")]).unwrap();
        assert_eq!(r.read("dev/bin/zircon-ui"), "new shell");
        let bind = format!(
            "mount --bind {} {}",
            r.paths.dev_dir.join("bin/zircon-ui").display(),
            r.paths.root.join("usr/bin/zircon-ui").display()
        );
        assert_eq!(r.read("calls.log").matches(&bind).count(), 1);
        // A second push takes the first one's mount off before making its own.
        std::fs::write(
            &r.paths.mountinfo,
            format!(
                "90 36 0:40 /x {} rw - btrfs /dev/x rw\n",
                r.paths.root.join("usr/bin/zircon-ui").display()
            ),
        )
        .unwrap();
        dev::push(&r.paths, &[built.join("zircon-ui")]).unwrap();
        let log = r.read("calls.log");
        assert!(log.contains(&format!(
            "umount -l {}",
            r.paths.root.join("usr/bin/zircon-ui").display()
        )));
        assert_eq!(log.matches(&bind).count(), 2);
        // The next start puts them back in use...
        dev::apply(&r.paths).unwrap();
        assert_eq!(r.read("calls.log").matches(&bind).count(), 3);
        // ...but not on another system version,
        std::fs::write(
            &r.paths.system_info,
            "id = \"zircon\"\nversion = \"2026.12.2\"\n",
        )
        .unwrap();
        dev::apply(&r.paths).unwrap();
        assert!(!r.paths.dev_dir.exists());
        assert_eq!(r.read("calls.log").matches(&bind).count(), 3);
        // and switching debugging off drops them too.
        dev::push(&r.paths, &[built.join("zircon-ui")]).unwrap();
        disable(&r.paths).unwrap();
        assert!(!r.paths.dev_dir.exists());
        dev::apply(&r.paths).unwrap();
    }

    #[test]
    fn a_linked_request_is_refused() {
        // A game could put a link to a root-only file where the console leaves the key.
        let r = Root::new();
        std::fs::write(r.dir.path().join("secret"), KEY).unwrap();
        std::os::unix::fs::symlink(r.dir.path().join("secret"), r.paths.run.join(REQUEST_KEY))
            .unwrap();
        assert!(enable(&r.paths).is_err());
        assert!(!r.paths.authorized_keys().exists());
    }

    #[test]
    fn a_bad_key_changes_nothing() {
        let r = Root::new();
        for bad in [
            format!("command=\"id\" {KEY}"),
            format!("{KEY}\n{KEY}"),
            "ssh-dss AAAA x".to_string(),
        ] {
            r.ask(&bad);
            assert!(enable(&r.paths).is_err(), "{bad}");
        }
        assert!(!r.paths.authorized_keys().exists());
        assert!(!r.paths.drop_in().exists());
        assert_eq!(r.read("calls.log"), "");
        assert!(!r.read("group").contains("systemd-journal"));
    }

    #[test]
    fn a_second_key_replaces_the_first() {
        let r = Root::new();
        r.ask(KEY);
        enable(&r.paths).unwrap();
        let other = KEY.replace("me@laptop", "you@desktop");
        r.ask(&other);
        enable(&r.paths).unwrap();
        assert_eq!(r.read("etc/debug_authorized_keys"), format!("{other}\n"));
        assert_eq!(r.read("group").matches("systemd-journal").count(), 1);
        assert!(r.read("group").contains("systemd-journal:x:190:zircon\n"));
    }

    #[test]
    fn disabling_takes_everything_away() {
        let r = Root::new();
        r.ask(KEY);
        enable(&r.paths).unwrap();
        disable(&r.paths).unwrap();
        assert!(!r.paths.authorized_keys().exists());
        assert!(!r.paths.drop_in().exists());
        assert!(
            r.read("group")
                .lines()
                .any(|l| l == "systemd-journal:x:190:")
        );
        let calls = r.read("calls.log");
        assert!(calls.contains("systemctl disable --now sshd.service"));
        assert!(calls.contains("end "));
        // Again with nothing on is fine.
        disable(&r.paths).unwrap();
    }

    #[test]
    fn a_failing_sshd_leaves_nothing_on() {
        let mut r = Root::new();
        r.paths.systemctl = "false".into();
        r.ask(KEY);
        assert!(
            run(DebugCmd::Enable {
                paths: r.paths.clone()
            })
            .is_err()
        );
        assert!(!r.paths.authorized_keys().exists());
        assert!(!r.paths.drop_in().exists());
    }
}
