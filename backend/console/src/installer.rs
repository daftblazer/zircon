//! The installer: what the USB stick's console (`zircon-ui --installer`) knows and does.
//! It lists the drives Zircon may be installed to (guessing what is on each from partition and
//! filesystem labels), asks the root helper (`zircon install-system`) to install, and shows
//! the helper's progress.
//!
//! The drive rules live here, not in the helper, so the helper checks the target with the very
//! code that listed it (`check_target`): a drive the screen never offers is refused again there.

use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;

use crate::{Input, Ui};

/// The filesystem label of the installer stick's data partition.
pub const MEDIUM_LABEL: &str = "ZIRCON-INSTALL";
/// In the console's run folder: what the helper is doing ([`Status`] as JSON).
pub const STATUS_FILE: &str = "install-status.json";
/// The smallest drive Zircon goes on: the system, its Wine, and room for games and saves.
pub const MIN_SIZE: u64 = 24 * 1024 * 1024 * 1024;

/// What the installer needs on the installer image.
#[derive(Debug, Clone)]
pub struct InstallerSetup {
    /// Run as `<request...> <device>`: asks the root helper to install and returns when it's done.
    pub request: Vec<String>,
    /// `/run/zircon`: the helper's status file.
    pub run_dir: PathBuf,
    /// Restarts the machine.
    pub restart: Vec<String>,
    /// A path that exists while the stick is plugged in (`/dev/disk/by-label/<MEDIUM_LABEL>`).
    pub medium: PathBuf,
    /// Lists the block devices as JSON (`lsblk`); a test replaces it with a script.
    pub lsblk: String,
}

/// A drive Zircon may be installed to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Drive {
    /// `/dev/nvme0n1`
    pub path: String,
    pub model: String,
    /// In bytes.
    pub size: u64,
    /// What is on it now, in words: "SteamOS", "Windows", "empty"...
    pub contents: String,
}

/// What the helper reports, in [`STATUS_FILE`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// `preparing`, `copying`, `finishing`, `done` or `failed`.
    pub stage: String,
    /// How far the copying is (0-100); only while `copying`.
    #[serde(default)]
    pub percent: Option<u8>,
    /// What went wrong, in plain words; only when `failed`.
    #[serde(default)]
    pub error: String,
}

impl Status {
    pub fn new(stage: &str) -> Status {
        Status {
            stage: stage.into(),
            percent: None,
            error: String::new(),
        }
    }
}

/// The `lsblk` columns this module reads.
pub const LSBLK_COLUMNS: &str = "NAME,PATH,TYPE,SIZE,MODEL,VENDOR,SERIAL,RM,HOTPLUG,TRAN,PTTYPE,FSTYPE,LABEL,PARTLABEL,PARTTYPE,MOUNTPOINTS";

/// GPT partition type of Windows' "Microsoft reserved" partition.
const MSR_TYPE: &str = "e3c9e316-0b5c-4db8-817d-f92df00215ae";

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim()
}

/// lsblk prints flags as booleans, "0"/"1" or 0/1, depending on its version.
fn flag(v: &Value, key: &str) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s == "1" || s == "true",
        Some(Value::Number(n)) => n.as_u64() == Some(1),
        _ => false,
    }
}

fn size(v: &Value) -> u64 {
    match v.get("size") {
        Some(Value::Number(n)) => n.as_u64().unwrap_or(0),
        Some(Value::String(s)) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn children(v: &Value) -> &[Value] {
    v.get("children")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// A device and everything below it, depth first.
fn tree<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
    out.push(v);
    for c in children(v) {
        tree(c, out);
    }
}

fn mountpoints(v: &Value) -> Vec<&str> {
    v.get("mountpoints")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// Holds the stick the system runs from (its label, or the live root's mounts)?
fn holds_boot_medium(disk: &Value) -> bool {
    let mut all = Vec::new();
    tree(disk, &mut all);
    all.iter().any(|d| {
        text(d, "label") == MEDIUM_LABEL
            || mountpoints(d).iter().any(|m| {
                *m == "/" || m.starts_with("/run/initramfs") || m.starts_with("/run/media")
            })
    })
}

/// Why this device is not offered, or `None` when it is an internal drive big enough.
fn refusal(disk: &Value) -> Option<&'static str> {
    let name = text(disk, "name");
    if text(disk, "type") != "disk" {
        return Some("it is not a drive");
    }
    if ["loop", "ram", "zram", "sr", "fd", "nbd", "dm-"]
        .iter()
        .any(|p| name.starts_with(p))
    {
        return Some("it is not a drive");
    }
    if flag(disk, "rm") || flag(disk, "hotplug") || text(disk, "tran") == "usb" {
        return Some("it is a removable drive");
    }
    if holds_boot_medium(disk) {
        return Some("the installer is running from it");
    }
    if size(disk) < MIN_SIZE {
        return Some("it is too small");
    }
    None
}

fn is_linux_fs(fstype: &str) -> bool {
    matches!(fstype, "ext4" | "ext3" | "ext2" | "btrfs" | "xfs" | "f2fs")
}

/// What is on a drive, from the labels of its partitions and filesystems.
fn contents(disk: &Value) -> String {
    let mut all = Vec::new();
    tree(disk, &mut all);
    let parts = &all[1..];
    let lower = |d: &Value, k: &str| text(d, k).to_lowercase();
    let has_partlabel = |l: &str| parts.iter().any(|p| lower(p, "partlabel") == l);

    // SteamOS (and the Steam Deck's images) name their partitions: esp, efi-system, rootfs-A/B,
    // var-A/B, home.
    if has_partlabel("rootfs-a") || has_partlabel("rootfs-b") || has_partlabel("var-a") {
        return "SteamOS".into();
    }
    // Windows: the "Microsoft reserved" partition, or NTFS in a "Basic data partition".
    if parts.iter().any(|p| {
        lower(p, "parttype") == MSR_TYPE || lower(p, "partlabel") == "microsoft reserved partition"
    }) || parts
        .iter()
        .any(|p| text(p, "fstype") == "ntfs" && lower(p, "partlabel") == "basic data partition")
    {
        return "Windows".into();
    }
    if parts.iter().any(|p| {
        text(p, "label").eq_ignore_ascii_case("zircon")
            || lower(p, "partlabel").starts_with("zircon")
    }) {
        return "Zircon".into();
    }
    // A Linux install: a root-looking filesystem, named after its distribution when it says so.
    if let Some(p) = parts.iter().find(|p| is_linux_fs(text(p, "fstype"))) {
        let label = lower(p, "label");
        for (key, name) in [
            ("fedora", "Fedora"),
            ("ubuntu", "Ubuntu"),
            ("debian", "Debian"),
            ("arch", "Arch Linux"),
            ("nixos", "NixOS"),
            ("bazzite", "Bazzite"),
            ("manjaro", "Manjaro"),
        ] {
            if label.contains(key) {
                return format!("Linux ({name})");
            }
        }
        return "Linux".into();
    }
    if parts.iter().any(|p| text(p, "fstype") == "ntfs") {
        return "Windows data (NTFS)".into();
    }
    let any_fs = all.iter().any(|d| !text(d, "fstype").is_empty());
    if parts.is_empty() && !any_fs {
        return "empty".into();
    }
    "unknown data".into()
}

fn model(disk: &Value) -> String {
    // A virtual disk's vendor is a PCI id ("0x1af4"): no name. Its serial is the next best thing.
    let vendor = Some(text(disk, "vendor")).filter(|v| !v.starts_with("0x"));
    [
        Some(text(disk, "model")),
        vendor,
        Some(text(disk, "serial")),
    ]
    .into_iter()
    .flatten()
    .find(|n| !n.is_empty())
    .map_or_else(|| "Unnamed drive".into(), str::to_string)
}

fn drive(disk: &Value) -> Drive {
    Drive {
        path: text(disk, "path").into(),
        model: model(disk),
        size: size(disk),
        contents: contents(disk),
    }
}

fn disks(lsblk_json: &str) -> Result<Vec<Value>, String> {
    let v: Value = serde_json::from_str(lsblk_json).map_err(|e| format!("lsblk output: {e}"))?;
    v.get("blockdevices")
        .and_then(Value::as_array)
        .cloned()
        .ok_or_else(|| "lsblk output has no block devices".to_string())
}

/// The internal drives Zircon may be installed to, from `lsblk -J -b -o LSBLK_COLUMNS`.
/// Never the stick itself, removable drives, optical drives, or drives that are too small.
pub fn parse_drives(lsblk_json: &str) -> Result<Vec<Drive>, String> {
    let mut out: Vec<Drive> = disks(lsblk_json)?
        .iter()
        .filter(|d| refusal(d).is_none())
        .map(drive)
        .collect();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The helper's check of its argument: the drive at `path` is one `parse_drives` would offer.
pub fn check_target(lsblk_json: &str, path: &str) -> Result<Drive, String> {
    let all = disks(lsblk_json)?;
    let disk = all
        .iter()
        .find(|d| text(d, "path") == path)
        .ok_or_else(|| format!("{path} is not a drive"))?;
    match refusal(disk) {
        None => Ok(drive(disk)),
        Some(why) => Err(format!("{path} can't be installed to: {why}")),
    }
}

/// Runs `lsblk` and returns its JSON (or why not).
pub async fn lsblk(cmd: &str) -> Result<String, String> {
    let out = tokio::process::Command::new(cmd)
        .args(["-J", "-b", "-o", LSBLK_COLUMNS])
        .output()
        .await
        .map_err(|e| format!("can't list the drives: {e}"))?;
    if !out.status.success() {
        return Err("can't list the drives".into());
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

/// What the installer screen shows.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct View {
    /// `choose`, `installing`, `done` or `failed`.
    pub phase: String,
    /// `choose`: the drives to pick from (empty: none qualifies).
    pub drives: Vec<Drive>,
    /// `installing`: `preparing`, `copying` or `finishing`.
    pub stage: String,
    /// `installing`: how far the copying is, when known.
    pub percent: Option<u8>,
    /// `failed`: what went wrong.
    pub error: String,
}

impl View {
    fn phase(phase: &str) -> View {
        View {
            phase: phase.into(),
            drives: Vec::new(),
            stage: String::new(),
            percent: None,
            error: String::new(),
        }
    }
}

fn read_status(run_dir: &Path) -> Option<Status> {
    let t = std::fs::read_to_string(run_dir.join(STATUS_FILE)).ok()?;
    serde_json::from_str(&t).ok()
}

/// A command run to completion; its failure doesn't matter to the caller.
fn run_detached(cmd: &[String]) {
    if let Some((prog, args)) = cmd.split_first() {
        let _ = std::process::Command::new(prog).args(args).spawn();
    }
}

async fn send(ui: &mpsc::Sender<Ui>, v: View) {
    let _ = ui.send(Ui::Installer(v)).await;
}

async fn show_drives(s: &InstallerSetup, ui: &mpsc::Sender<Ui>) -> Vec<Drive> {
    let drives = match lsblk(&s.lsblk).await {
        Ok(j) => parse_drives(&j).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    send(
        ui,
        View {
            drives: drives.clone(),
            ..View::phase("choose")
        },
    )
    .await;
    drives
}

/// Runs the installer console until `input` closes.
pub async fn run(s: InstallerSetup, mut input: mpsc::Receiver<Input>, ui: mpsc::Sender<Ui>) {
    let _ = std::fs::create_dir_all(&s.run_dir);
    let mut drives = show_drives(&s, &ui).await;
    // Looking again for drives while the list is shown (one that is slow to appear).
    let mut tick = tokio::time::interval(Duration::from_secs(3));
    tick.tick().await;
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let now = match lsblk(&s.lsblk).await {
                    Ok(j) => parse_drives(&j).unwrap_or_default(),
                    Err(_) => Vec::new(),
                };
                if now != drives {
                    drives = show_drives(&s, &ui).await;
                }
            }
            msg = input.recv() => match msg {
                None => return,
                Some(Input::InstallerRescan) => drives = show_drives(&s, &ui).await,
                Some(Input::InstallTo(path)) => {
                    if !drives.iter().any(|d| d.path == path) {
                        continue;
                    }
                    if !install(&s, &path, &ui).await {
                        // Failed: wait for a restart (or Back).
                        wait_after_failure(&s, &mut input, &ui).await;
                        drives = show_drives(&s, &ui).await;
                        continue;
                    }
                    wait_for_restart(&s, &mut input).await;
                    return;
                }
                Some(Input::InstallerRestart) => run_detached(&s.restart),
                Some(_) => {}
            }
        }
    }
}

/// Runs the helper and shows its progress. True when it finished.
async fn install(s: &InstallerSetup, path: &str, ui: &mpsc::Sender<Ui>) -> bool {
    let _ = std::fs::remove_file(s.run_dir.join(STATUS_FILE));
    send(
        ui,
        View {
            stage: "preparing".into(),
            ..View::phase("installing")
        },
    )
    .await;
    let Some((prog, args)) = s.request.split_first() else {
        send(ui, failed("The installer is not set up".into())).await;
        return false;
    };
    let mut child = match tokio::process::Command::new(prog)
        .args(args)
        .arg(path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            send(ui, failed(format!("The installer couldn't start: {e}"))).await;
            return false;
        }
    };
    let mut shown: Option<(String, Option<u8>)> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    let status = loop {
        tokio::select! {
            r = child.wait() => break r,
            _ = tick.tick() => {
                if let Some(st) = read_status(&s.run_dir)
                    && matches!(st.stage.as_str(), "preparing" | "copying" | "finishing")
                    && shown.as_ref() != Some(&(st.stage.clone(), st.percent))
                {
                    shown = Some((st.stage.clone(), st.percent));
                    send(ui, View { stage: st.stage, percent: st.percent, ..View::phase("installing") }).await;
                }
            }
        }
    };
    if status.is_ok_and(|s| s.success()) {
        send(ui, View::phase("done")).await;
        return true;
    }
    let error = read_status(&s.run_dir)
        .map(|st| st.error)
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "The installation stopped without saying why".into());
    send(ui, failed(error)).await;
    false
}

fn failed(error: String) -> View {
    View {
        error,
        ..View::phase("failed")
    }
}

/// After a failure: restart, or go back to the drive list.
async fn wait_after_failure(
    s: &InstallerSetup,
    input: &mut mpsc::Receiver<Input>,
    _ui: &mpsc::Sender<Ui>,
) {
    while let Some(msg) = input.recv().await {
        match msg {
            Input::InstallerRestart => run_detached(&s.restart),
            Input::InstallerRescan => return,
            _ => {}
        }
    }
}

/// After the copy: restart when asked, or when the stick is pulled.
async fn wait_for_restart(s: &InstallerSetup, input: &mut mpsc::Receiver<Input>) {
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    // The stick has to be seen once, so a missing medium path (a test) doesn't restart at once.
    let mut seen = s.medium.exists();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let here = s.medium.exists();
                if here {
                    seen = true;
                } else if seen {
                    run_detached(&s.restart);
                    return;
                }
            }
            msg = input.recv() => match msg {
                Some(Input::InstallerRestart) => { run_detached(&s.restart); return }
                Some(_) => {}
                None => return,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIB: u64 = 1024 * 1024 * 1024;

    fn disk(path: &str, extra: &str, children: &str) -> String {
        format!(
            r#"{{"name":"{n}","path":"{path}","type":"disk","size":{size},"model":"Test Drive","vendor":null,
            "rm":false,"hotplug":false,"tran":"nvme","pttype":"gpt","fstype":null,"label":null,
            "partlabel":null,"parttype":null,"mountpoints":[null]{extra},"children":[{children}]}}"#,
            n = path.trim_start_matches("/dev/"),
            size = 500 * GIB
        )
    }

    fn part(partlabel: &str, parttype: &str, fstype: &str, label: &str) -> String {
        let q = |s: &str| {
            if s.is_empty() {
                "null".to_string()
            } else {
                format!("\"{s}\"")
            }
        };
        format!(
            r#"{{"name":"p","path":"/dev/p","type":"part","size":1000000,"model":null,"rm":false,"hotplug":false,
            "tran":null,"fstype":{},"label":{},"partlabel":{},"parttype":{},"mountpoints":[null]}}"#,
            q(fstype),
            q(label),
            q(partlabel),
            q(parttype)
        )
    }

    fn wrap(disks: &[String]) -> String {
        format!(r#"{{"blockdevices":[{}]}}"#, disks.join(","))
    }

    fn steamos() -> String {
        disk(
            "/dev/nvme0n1",
            "",
            &[
                part("esp", "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", "vfat", "esp"),
                part("efi-A", "", "vfat", "efi-A"),
                part("rootfs-A", "", "btrfs", "rootfs"),
                part("rootfs-B", "", "btrfs", "rootfs"),
                part("var-A", "", "ext4", "var"),
                part("var-B", "", "ext4", "var"),
                part("home", "", "ext4", "home"),
            ]
            .join(","),
        )
    }

    fn windows() -> String {
        disk(
            "/dev/sda",
            "",
            &[
                part(
                    "EFI system partition",
                    "c12a7328-f81f-11d2-ba4b-00a0c93ec93b",
                    "vfat",
                    "",
                ),
                part("Microsoft reserved partition", MSR_TYPE, "", ""),
                part(
                    "Basic data partition",
                    "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7",
                    "ntfs",
                    "Windows",
                ),
            ]
            .join(","),
        )
    }

    fn empty() -> String {
        disk("/dev/vdb", "", "").replace("\"pttype\":\"gpt\"", "\"pttype\":null")
    }

    fn stick() -> String {
        disk(
            "/dev/sdb",
            "",
            &[
                part("", "", "vfat", "EFI"),
                part("", "", "ext4", MEDIUM_LABEL),
            ]
            .join(","),
        )
        .replace("\"tran\":\"nvme\"", "\"tran\":\"sata\"")
    }

    #[test]
    fn labels_say_what_is_on_a_drive() {
        let json = wrap(&[steamos(), windows(), empty()]);
        let d = parse_drives(&json).unwrap();
        let by = |p: &str| d.iter().find(|x| x.path == p).unwrap().contents.clone();
        assert_eq!(by("/dev/nvme0n1"), "SteamOS");
        assert_eq!(by("/dev/sda"), "Windows");
        assert_eq!(by("/dev/vdb"), "empty");
        assert_eq!(d[0].model, "Test Drive");
        assert_eq!(d[0].size, 500 * GIB);
    }

    #[test]
    fn a_linux_install_is_named_after_its_distribution() {
        let fedora = disk(
            "/dev/sdc",
            "",
            &[part("", "", "vfat", ""), part("", "", "btrfs", "fedora")].join(","),
        );
        let other = disk("/dev/sdd", "", &part("", "", "ext4", "mystery"));
        let d = parse_drives(&wrap(&[fedora, other])).unwrap();
        assert_eq!(d[0].contents, "Linux (Fedora)");
        assert_eq!(d[1].contents, "Linux");
    }

    #[test]
    fn unrecognised_partitions_are_unknown_data() {
        let d = disk("/dev/sde", "", &part("", "", "", ""));
        assert_eq!(
            parse_drives(&wrap(&[d])).unwrap()[0].contents,
            "unknown data"
        );
    }

    #[test]
    fn the_stick_is_never_listed() {
        let json = wrap(&[stick(), steamos()]);
        let d = parse_drives(&json).unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].path, "/dev/nvme0n1");
        assert!(check_target(&json, "/dev/sdb").is_err());
        // Whatever its label: the disk the live root is mounted from.
        let live = disk("/dev/sdf", r#","x":0"#, &part("", "", "squashfs", "other")).replace(
            r#""mountpoints":[null]"#,
            r#""mountpoints":["/run/initramfs/live"]"#,
        );
        assert!(parse_drives(&wrap(&[live])).unwrap().is_empty());
    }

    #[test]
    fn removable_optical_loop_and_small_devices_are_not_offered() {
        let usb = disk("/dev/sdg", "", "").replace("\"tran\":\"nvme\"", "\"tran\":\"usb\"");
        let removable = disk("/dev/sdh", "", "").replace("\"rm\":false", "\"rm\":true");
        let hotplug = disk("/dev/sdi", "", "").replace("\"hotplug\":false", "\"hotplug\":true");
        let optical = disk("/dev/sr0", "", "").replace("\"type\":\"disk\"", "\"type\":\"rom\"");
        let lo = disk("/dev/loop0", "", "").replace("\"type\":\"disk\"", "\"type\":\"loop\"");
        let small =
            disk("/dev/sdj", "", "").replace(&(500 * GIB).to_string(), &(8 * GIB).to_string());
        let json = wrap(&[usb, removable, hotplug, optical, lo, small]);
        assert!(parse_drives(&json).unwrap().is_empty());
        assert!(
            check_target(&json, "/dev/sdj")
                .unwrap_err()
                .contains("small")
        );
    }

    #[test]
    fn a_virtual_disk_is_named_by_its_serial() {
        let d = disk("/dev/vdb", "", "")
            .replace(
                r#""model":"Test Drive""#,
                r#""model":null,"serial":"abc123""#,
            )
            .replace(r#""vendor":null"#, r#""vendor":"0x1af4""#);
        assert_eq!(parse_drives(&wrap(&[d])).unwrap()[0].model, "abc123");
        let d = disk("/dev/vdc", "", "").replace(r#""model":"Test Drive""#, r#""model":null"#);
        assert_eq!(parse_drives(&wrap(&[d])).unwrap()[0].model, "Unnamed drive");
    }

    #[test]
    fn older_lsblk_prints_flags_as_strings() {
        let d = disk("/dev/sdk", "", "").replace("\"rm\":false", "\"rm\":\"1\"");
        assert!(parse_drives(&wrap(&[d])).unwrap().is_empty());
    }

    #[test]
    fn the_helper_refuses_what_is_not_listed() {
        let json = wrap(&[steamos()]);
        assert!(check_target(&json, "/dev/nvme0n1").is_ok());
        assert!(check_target(&json, "/dev/nvme0n1p1").is_err());
        assert!(check_target(&json, "/dev/nope").is_err());
        assert!(parse_drives("not json").is_err());
    }

    #[tokio::test]
    async fn installs_and_reports_progress_and_failure() {
        let dir = tempfile::tempdir().unwrap();
        let run_dir = dir.path().join("run");
        let write = |name: &str, body: &str| {
            let p = dir.path().join(name);
            // Made by another process: a file this one had open for writing can still be open in a
            // child another test is just starting, and running it then fails with "text file busy".
            let src = p.with_extension("src");
            std::fs::write(&src, body).unwrap();
            let made = std::process::Command::new("install")
                .args(["-m", "755", "--"])
                .arg(&src)
                .arg(&p)
                .status()
                .unwrap();
            assert!(made.success());
            std::fs::remove_file(&src).unwrap();
            p.display().to_string()
        };
        let json = dir.path().join("lsblk.json");
        std::fs::write(&json, wrap(&[steamos()])).unwrap();
        let lsblk = write("lsblk", &format!("#!/bin/sh\ncat '{}'\n", json.display()));
        let request = write(
            "request",
            &format!(
                "#!/bin/sh\nmkdir -p '{r}'\necho '{{\"stage\":\"copying\",\"percent\":42}}' > '{r}/{f}'\nsleep 1\n\
                 if [ \"$1\" = /dev/nvme0n1 ]; then exit 0; fi\n\
                 echo '{{\"stage\":\"failed\",\"error\":\"boom\"}}' > '{r}/{f}'; exit 1\n",
                r = run_dir.display(),
                f = STATUS_FILE
            ),
        );
        // Another test forking while a script was being written keeps it open for writing for a
        // moment, and running it then fails ("text file busy"): wait until it runs.
        while std::process::Command::new(&lsblk).output().is_err() {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let (tx, rx) = mpsc::channel(8);
        let (ui_tx, mut ui) = mpsc::channel(64);
        let setup = InstallerSetup {
            request: vec![request],
            run_dir,
            restart: vec!["true".into()],
            medium: dir.path().join("no-stick"),
            lsblk,
        };
        let task = tokio::spawn(run(setup, rx, ui_tx));
        let mut next = async || match ui.recv().await.unwrap() {
            Ui::Installer(v) => v,
            other => panic!("unexpected {other:?}"),
        };
        let v = next().await;
        assert_eq!((v.phase.as_str(), v.drives.len()), ("choose", 1));
        tx.send(Input::InstallTo("/dev/elsewhere".into()))
            .await
            .unwrap();
        tx.send(Input::InstallTo("/dev/nvme0n1".into()))
            .await
            .unwrap();
        assert_eq!(next().await.phase, "installing");
        let v = next().await;
        assert_eq!((v.stage.as_str(), v.percent), ("copying", Some(42)));
        assert_eq!(next().await.phase, "done");
        tx.send(Input::InstallerRestart).await.unwrap();
        task.await.unwrap();
    }
}
