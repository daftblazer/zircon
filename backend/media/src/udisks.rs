//! Drive detection through udisks2 (see "Detection" in the format doc).
//!
//! The watcher keeps a mirror of udisks' objects and applies every udisks signal
//! (InterfacesAdded / InterfacesRemoved / PropertiesChanged) in the order the bus delivers it,
//! all read from one message stream. The initial snapshot (GetManagedObjects) is read from that
//! same stream, so its reply marks exactly which signals it already includes. Rescanning
//! instead would race with fast pulls: a stick pulled and reinserted keeps its object path, and a
//! scan can't tell whether it was ever gone.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::mpsc;
use zbus::message::Type as MsgType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};
use zbus::{Connection, MatchRule, Message, MessageStream};

use crate::{MediaEvent, Medium, UsbDrive, classify, dir_writable};

const DEST: &str = "org.freedesktop.UDisks2";
const ROOT: &str = "/org/freedesktop/UDisks2";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const LOOP: &str = "org.freedesktop.UDisks2.Loop";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
const PARTITION_TABLE: &str = "org.freedesktop.UDisks2.PartitionTable";
const OBJECT_MANAGER: &str = "org.freedesktop.DBus.ObjectManager";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const MOUNT_ATTEMPTS: u32 = 3;
/// How often a drive that is still busy (a picture being read off the disc) is asked to eject.
const EJECT_ATTEMPTS: u32 = 6;

/// Set once this program watches the machine's real drives. Tests (stand-in folders, loop
/// devices only) never set it, so they can't open a drive of the machine they run on.
static REAL_DRIVES: AtomicBool = AtomicBool::new(false);

type Props = HashMap<String, OwnedValue>;
type Ifaces = HashMap<String, Props>;
type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;

enum State {
    /// Sent as Inserted; mounted at `root`. `seen_mounted` turns true once udisks' signals show
    /// that mount (signals queued before our own Mount call still show it unmounted).
    Medium { root: PathBuf, seen_mounted: bool },
    /// Not a medium for us (no manifest), or unmounted by the user (desktop eject): left alone
    /// until its filesystem goes away.
    Ignored,
    /// Mounting failed this many times; retried once a second.
    Failing(u32),
}

struct Watcher {
    conn: Connection,
    uid: u32,
    objects: HashMap<String, Ifaces>,
    state: HashMap<String, State>,
    /// Optical drives that have a disc in, as last reported.
    discs: HashMap<String, bool>,
    /// Tests: only loop devices this user set up count (`ZIRCON_TEST_LOOP_ONLY=1`), so a real
    /// stick or disc plugged into the test machine doesn't join the test.
    loop_only: bool,
    /// Tests: read-only loop devices count as discs (`ZIRCON_TEST_LOOP_AS_DISC=1`).
    loop_as_disc: bool,
    /// Device numbers of the filesystems the system runs from (see [`boot_devices`]).
    boot_devs: Vec<u64>,
    /// The USB drives last reported, by drive key.
    usb: HashMap<String, UsbDrive>,
    tx: mpsc::Sender<MediaEvent>,
}

/// Starts watching. Fails if the system bus or udisks2 isn't available.
pub async fn spawn() -> zbus::Result<mpsc::Receiver<MediaEvent>> {
    let conn = Connection::system().await?;
    // Subscribe before taking the snapshot, so nothing falls in between.
    let mut stream = MessageStream::from(&conn);
    let dbus = zbus::fdo::DBusProxy::new(&conn).await?;
    for iface in [OBJECT_MANAGER, PROPERTIES] {
        let rule = MatchRule::builder()
            .msg_type(MsgType::Signal)
            .sender(DEST)?
            .interface(iface)?
            .path_namespace(ROOT)?
            .build();
        dbus.add_match_rule(rule).await?;
    }
    let call = Message::method_call(ROOT, "GetManagedObjects")?
        .destination(DEST)?
        .interface(OBJECT_MANAGER)?
        .build(&())?;
    let serial = call.primary_header().serial_num();
    conn.send(&call).await?;
    // Everything before the reply is already part of the snapshot.
    let objects: Objects = loop {
        let Some(msg) = stream.next().await else {
            return Err(zbus::Error::Failure("bus closed".into()));
        };
        let msg = msg?;
        if msg.header().reply_serial() == Some(serial) {
            match msg.message_type() {
                MsgType::MethodReturn => break msg.body().deserialize()?,
                _ => {
                    return Err(zbus::Error::Failure(
                        "udisks2 GetManagedObjects failed".into(),
                    ));
                }
            }
        }
    };

    let (tx, rx) = mpsc::channel(32);
    let mut w = Watcher {
        conn,
        uid: unsafe { libc::getuid() },
        loop_only: std::env::var_os("ZIRCON_TEST_LOOP_ONLY").is_some_and(|v| v == "1"),
        loop_as_disc: std::env::var_os("ZIRCON_TEST_LOOP_AS_DISC").is_some_and(|v| v == "1"),
        objects: objects
            .into_iter()
            .map(|(p, i)| (p.to_string(), i))
            .collect(),
        state: HashMap::new(),
        discs: HashMap::new(),
        boot_devs: boot_devices(),
        usb: HashMap::new(),
        tx,
    };
    REAL_DRIVES.store(!w.loop_only, Ordering::Relaxed);
    tokio::spawn(async move {
        let paths: Vec<String> = w.objects.keys().cloned().collect();
        for p in paths {
            // A disc already in a drive isn't news: only changes are reported.
            if let Some(d) = w.objects.get(&p).and_then(|i| i.get(DRIVE)) {
                w.discs.insert(p.clone(), has_disc(d));
            }
            w.evaluate(&p).await;
        }
        w.sync_usb().await;
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            if w.tx.is_closed() {
                return;
            }
            tokio::select! {
                msg = stream.next() => match msg {
                    Some(Ok(m)) => {
                        w.on_message(&m).await;
                        w.sync_usb().await;
                    }
                    Some(Err(e)) => eprintln!("udisks: {e}"),
                    None => return,
                },
                _ = tick.tick() => w.retry_failing().await,
            }
        }
    });
    Ok(rx)
}

fn prop<'a, T>(props: &'a Props, name: &str) -> Option<T>
where
    T: TryFrom<&'a Value<'a>>,
{
    props.get(name).and_then(|v| T::try_from(v).ok())
}

fn bytes_to_string(mut b: Vec<u8>) -> String {
    while b.last() == Some(&0) {
        b.pop();
    }
    String::from_utf8_lossy(&b).into_owned()
}

fn owned_bytes(v: &OwnedValue) -> Option<Vec<u8>> {
    v.try_clone().ok().and_then(|v| Vec::<u8>::try_from(v).ok())
}

fn owned_bytes_list(v: &OwnedValue) -> Vec<Vec<u8>> {
    v.try_clone()
        .ok()
        .and_then(|v| Vec::<Vec<u8>>::try_from(v).ok())
        .unwrap_or_default()
}

fn is_optical(drive: &Props) -> bool {
    prop::<bool>(drive, "Optical").unwrap_or(false)
        || prop::<&str>(drive, "Media").is_some_and(|m| m.starts_with("optical"))
        // An empty drive reports no Optical or Media, only what it takes.
        || drive
            .get("MediaCompatibility")
            .and_then(|v| v.try_clone().ok())
            .and_then(|v| Vec::<String>::try_from(v).ok())
            .is_some_and(|c| c.iter().any(|m| m.starts_with("optical")))
}

/// An optical drive with a disc in it.
fn has_disc(drive: &Props) -> bool {
    is_optical(drive) && prop::<bool>(drive, "MediaAvailable").unwrap_or(false)
}

/// Device numbers of the filesystems the system itself runs from: `/sysroot` (bootc, ostree),
/// `/boot`, `/boot/efi` and `/`. Anonymous devices (overlay, composefs, btrfs subvolumes; major 0)
/// are left out: they name no block device.
fn boot_devices() -> Vec<u64> {
    use std::os::unix::fs::MetadataExt;
    let mut devs: Vec<u64> = ["/sysroot", "/boot", "/boot/efi", "/"]
        .iter()
        .filter_map(|p| std::fs::metadata(p).ok())
        .map(|m| m.dev())
        .filter(|&d| libc::major(d) != 0)
        .collect();
    devs.sort_unstable();
    devs.dedup();
    devs
}

/// Whether `block` is on the drive the system booted from: one of the boot filesystems itself,
/// or any other partition of that drive. The appliance runs from a USB stick or SD card, which
/// udisks doesn't mark `HintSystem`; it must never be mistaken for a cartridge or card.
fn on_boot_drive(objects: &HashMap<String, Ifaces>, boot_devs: &[u64], block: &Props) -> bool {
    if boot_devs.is_empty() {
        return false;
    }
    if prop::<u64>(block, "DeviceNumber").is_some_and(|d| boot_devs.contains(&d)) {
        return true;
    }
    // Loop devices and the like have no drive ("/").
    let Some(drive) =
        prop::<zbus::zvariant::ObjectPath>(block, "Drive").filter(|d| d.as_str() != "/")
    else {
        return false;
    };
    objects.values().filter_map(|i| i.get(BLOCK)).any(|b| {
        prop::<u64>(b, "DeviceNumber").is_some_and(|d| boot_devs.contains(&d))
            && prop::<zbus::zvariant::ObjectPath>(b, "Drive").is_some_and(|d| d == drive)
    })
}

/// The removable USB drives the save manager may erase and format, from udisks' objects: a
/// drive on the USB bus, with media in it, that is not optical and not the system's (its
/// whole-disk block is not `HintSystem`/`HintIgnore`, and it is not the drive the system booted
/// from). Whatever is on it (a live-system installer, another system's card, nothing) doesn't
/// matter; `contents` tells the player what will be lost.
fn usb_drives(objects: &HashMap<String, Ifaces>, boot_devs: &[u64]) -> HashMap<String, UsbDrive> {
    let mut found = HashMap::new();
    for (drive_path, ifaces) in objects {
        let Some(drive) = ifaces.get(DRIVE) else {
            continue;
        };
        let usb = prop::<&str>(drive, "ConnectionBus") == Some("usb");
        if !usb
            || is_optical(drive)
            || !prop::<bool>(drive, "MediaAvailable").unwrap_or(true)
            || prop::<u64>(drive, "Size").unwrap_or(0) == 0
        {
            continue;
        }
        // The block devices of this drive: the whole disk (no Partition interface) and its parts.
        let mut blocks: Vec<(&String, &Ifaces)> = objects
            .iter()
            .filter(|(_, i)| {
                i.get(BLOCK)
                    .and_then(|b| prop::<zbus::zvariant::ObjectPath>(b, "Drive"))
                    .is_some_and(|d| d.as_str() == drive_path)
            })
            .collect();
        blocks.sort_by(|a, b| a.0.cmp(b.0));
        let Some((whole_path, whole)) = blocks.iter().find(|(_, i)| !i.contains_key(PARTITION))
        else {
            continue;
        };
        let whole_block = &whole[BLOCK];
        if prop::<bool>(whole_block, "HintSystem").unwrap_or(false)
            || prop::<bool>(whole_block, "HintIgnore").unwrap_or(false)
            || on_boot_drive(objects, boot_devs, whole_block)
        {
            continue;
        }
        let mut contents: Vec<String> = Vec::new();
        for (_, i) in &blocks {
            let Some(b) = i.get(BLOCK) else { continue };
            let fs_type = prop::<&str>(b, "IdType").unwrap_or_default();
            if fs_type.is_empty() {
                continue;
            }
            let label = prop::<&str>(b, "IdLabel").unwrap_or_default();
            let line = if label.is_empty() {
                fs_type.to_string()
            } else {
                format!("{label} ({fs_type})")
            };
            if !contents.contains(&line) {
                contents.push(line);
            }
        }
        let name = |k: &str| {
            prop::<&str>(drive, k)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let model = [name("Vendor"), name("Model")]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let device = whole_block
            .get("PreferredDevice")
            .and_then(owned_bytes)
            .map(bytes_to_string)
            .unwrap_or_else(|| whole_path.to_string());
        found.insert(
            drive_path.clone(),
            UsbDrive {
                key: drive_path.clone(),
                block: whole_path.to_string(),
                children: blocks
                    .iter()
                    .filter(|(p, _)| p != whole_path)
                    .map(|(p, _)| p.to_string())
                    .collect(),
                device,
                model: if model.is_empty() {
                    "USB drive".into()
                } else {
                    model
                },
                size_bytes: prop::<u64>(drive, "Size").unwrap_or(0),
                contents,
            },
        );
    }
    found
}

impl Watcher {
    /// Reports the USB drives that appeared, changed or went since the last call.
    async fn sync_usb(&mut self) {
        // Tests with loop devices must not see a real stick plugged into the machine.
        let now = if self.loop_only {
            HashMap::new()
        } else {
            usb_drives(&self.objects, &self.boot_devs)
        };
        let gone: Vec<String> = self
            .usb
            .keys()
            .filter(|k| !now.contains_key(*k))
            .cloned()
            .collect();
        for key in gone {
            self.usb.remove(&key);
            let _ = self.tx.send(MediaEvent::UsbDriveGone { key }).await;
        }
        for (key, d) in now {
            if self.usb.get(&key) != Some(&d) {
                self.usb.insert(key, d.clone());
                let _ = self.tx.send(MediaEvent::UsbDrive(d)).await;
            }
        }
    }

    /// Reports an optical drive getting or losing a disc.
    async fn drive_changed(&mut self, path: &str) {
        if self.loop_only {
            return;
        }
        let present = self
            .objects
            .get(path)
            .and_then(|i| i.get(DRIVE))
            .is_some_and(has_disc);
        if self
            .discs
            .insert(path.to_string(), present)
            .unwrap_or(false)
            != present
        {
            let drive = path.to_string();
            let _ = self.tx.send(MediaEvent::Disc { drive, present }).await;
        }
    }

    async fn on_message(&mut self, msg: &Message) {
        if msg.message_type() != MsgType::Signal {
            return;
        }
        let h = msg.header();
        let (Some(iface), Some(member), Some(path)) = (h.interface(), h.member(), h.path()) else {
            return;
        };
        let path = path.to_string();
        match (iface.as_str(), member.as_str()) {
            (OBJECT_MANAGER, "InterfacesAdded") => {
                let Ok((obj, added)) = msg
                    .body()
                    .deserialize::<(OwnedObjectPath, HashMap<String, Props>)>()
                else {
                    return;
                };
                let obj = obj.to_string();
                self.objects.entry(obj.clone()).or_default().extend(added);
                self.evaluate(&obj).await;
            }
            (OBJECT_MANAGER, "InterfacesRemoved") => {
                let Ok((obj, removed)) = msg.body().deserialize::<(OwnedObjectPath, Vec<String>)>()
                else {
                    return;
                };
                let obj = obj.to_string();
                if let Some(ifaces) = self.objects.get_mut(&obj) {
                    for i in &removed {
                        ifaces.remove(i);
                    }
                    if ifaces.is_empty() {
                        self.objects.remove(&obj);
                    }
                }
                self.evaluate(&obj).await;
            }
            (PROPERTIES, "PropertiesChanged") => {
                let Ok((target, changed, invalidated)) =
                    msg.body().deserialize::<(String, Props, Vec<String>)>()
                else {
                    return;
                };
                if let Some(props) = self.objects.get_mut(&path).and_then(|i| i.get_mut(&target)) {
                    props.extend(changed);
                    for k in invalidated {
                        props.remove(&k);
                    }
                }
                if target == BLOCK || target == FILESYSTEM {
                    self.evaluate(&path).await;
                } else if target == DRIVE {
                    self.drive_changed(&path).await;
                }
            }
            _ => {}
        }
    }

    async fn retry_failing(&mut self) {
        let failing: Vec<String> = self
            .state
            .iter()
            .filter(|(_, s)| matches!(s, State::Failing(n) if *n < MOUNT_ATTEMPTS))
            .map(|(k, _)| k.clone())
            .collect();
        for p in failing {
            self.evaluate(&p).await;
        }
    }

    async fn removed(&mut self, path: &str) {
        if let Some(State::Medium { .. }) = self.state.remove(path) {
            let _ = self
                .tx
                .send(MediaEvent::Removed {
                    key: path.to_string(),
                })
                .await;
        }
    }

    /// Brings our state for one object in line with udisks' current view of it.
    async fn evaluate(&mut self, path: &str) {
        let Some(ifaces) = self.objects.get(path) else {
            return self.removed(path).await;
        };
        let (Some(block), Some(fs)) = (ifaces.get(BLOCK), ifaces.get(FILESYSTEM)) else {
            // No filesystem (detached loop device, pulled stick): forget it, including Ignored.
            return self.removed(path).await;
        };
        if prop::<bool>(block, "HintIgnore").unwrap_or(false)
            || on_boot_drive(&self.objects, &self.boot_devs, block)
        {
            return;
        }
        let own_loop =
            ifaces.get(LOOP).and_then(|l| prop::<u32>(l, "SetupByUID")) == Some(self.uid);
        if (prop::<bool>(block, "HintSystem").unwrap_or(true) || self.loop_only) && !own_loop {
            return;
        }
        // A disc drive's filesystem can outlive the disc: a mount still held open after the disc
        // came out (by a process left using it). No disc, nothing to play.
        let empty_drive = prop::<zbus::zvariant::ObjectPath>(block, "Drive")
            .and_then(|d| self.objects.get(d.as_str()))
            .and_then(|i| i.get(DRIVE))
            .is_some_and(|d| is_optical(d) && !has_disc(d));
        if empty_drive {
            return self.removed(path).await;
        }
        let mounts: Vec<PathBuf> = fs
            .get("MountPoints")
            .map(owned_bytes_list)
            .unwrap_or_default()
            .into_iter()
            .map(|b| PathBuf::from(bytes_to_string(b)))
            .collect();
        let device = block
            .get("PreferredDevice")
            .and_then(owned_bytes)
            .map(bytes_to_string)
            .unwrap_or_else(|| path.to_string());
        let read_only = prop::<bool>(block, "ReadOnly").unwrap_or(false);
        let optical = prop::<zbus::zvariant::ObjectPath>(block, "Drive")
            .and_then(|d| self.objects.get(d.as_str()))
            .and_then(|i| i.get(DRIVE))
            .is_some_and(is_optical);
        // Tests: the read-only loop devices of the test stand in for discs.
        let disc = optical || (self.loop_as_disc && own_loop && read_only);

        match self.state.get_mut(path) {
            Some(State::Medium { root, seen_mounted }) => {
                if mounts.contains(root) {
                    *seen_mounted = true;
                } else if *seen_mounted {
                    // Unmounted from outside (desktop eject): gone until its filesystem goes away.
                    self.state.insert(path.to_string(), State::Ignored);
                    let _ = self
                        .tx
                        .send(MediaEvent::Removed {
                            key: path.to_string(),
                        })
                        .await;
                }
                return;
            }
            Some(State::Ignored) => return,
            Some(State::Failing(n)) if *n >= MOUNT_ATTEMPTS => return,
            _ => {}
        }
        let already_mounted = !mounts.is_empty();
        let root = match mounts.first() {
            Some(m) => m.clone(),
            None => match self.mount(path).await {
                Ok(m) => m,
                Err(e) => {
                    let n = match self.state.get(path) {
                        Some(State::Failing(n)) => n + 1,
                        _ => 1,
                    };
                    if n >= MOUNT_ATTEMPTS {
                        eprintln!("udisks: can't mount {device}: {e}");
                    }
                    self.state.insert(path.to_string(), State::Failing(n));
                    return;
                }
            },
        };
        let Some(kind) = classify(&root) else {
            self.state.insert(path.to_string(), State::Ignored);
            return;
        };
        self.state.insert(
            path.to_string(),
            State::Medium {
                root: root.clone(),
                seen_mounted: already_mounted,
            },
        );
        let read_only = read_only || !dir_writable(&root);
        let _ = self
            .tx
            .send(MediaEvent::Inserted(Medium {
                key: path.to_string(),
                device,
                root,
                read_only,
                disc,
                dev_folder: false,
                kind,
            }))
            .await;
    }

    async fn mount(&self, path: &str) -> zbus::Result<PathBuf> {
        let mut opts: HashMap<&str, Value> = HashMap::new();
        opts.insert("auth.no_user_interaction", Value::from(true));
        let reply = self
            .conn
            .call_method(Some(DEST), path, Some(FILESYSTEM), "Mount", &(opts,))
            .await?;
        let mp: String = reply.body().deserialize()?;
        Ok(PathBuf::from(mp))
    }
}

/// The label a formatted memory card gets (btrfs labels may hold 255 bytes).
pub const CARD_LABEL: &str = "Memory Card";

/// udisks call options: never ask the user (nobody can answer a prompt on a console).
fn call_opts(extra: Vec<(&'static str, Value<'static>)>) -> HashMap<&'static str, Value<'static>> {
    let mut o: HashMap<&'static str, Value<'static>> = HashMap::new();
    o.insert("auth.no_user_interaction", Value::from(true));
    o.extend(extra);
    o
}

/// Options of the btrfs format a memory card gets: the label, files owned by the current user.
fn card_format_opts() -> HashMap<&'static str, Value<'static>> {
    call_opts(vec![
        ("label", Value::from(CARD_LABEL)),
        ("take-ownership", Value::from(true)),
    ])
}

/// Unmounts a filesystem; a drive that isn't mounted is fine.
async fn unmount(conn: &Connection, key: &str) {
    let _ = conn
        .call_method(
            Some(DEST),
            key,
            Some(FILESYSTEM),
            "Unmount",
            &(call_opts(vec![]),),
        )
        .await;
}

/// The optical drives to eject, each with its block devices: those with a disc in, or all of them
/// when none reports one (a slot-loading drive can hold a disc it doesn't recognise, and may have
/// no button of its own).
fn eject_targets(objects: &HashMap<String, Ifaces>) -> Vec<(String, Vec<String>)> {
    let drives = |loaded: bool| -> Vec<&String> {
        let mut found: Vec<&String> = objects
            .iter()
            .filter(|(_, i)| {
                i.get(DRIVE)
                    .is_some_and(|d| is_optical(d) && (!loaded || has_disc(d)))
            })
            .map(|(path, _)| path)
            .collect();
        found.sort();
        found
    };
    let mut chosen = drives(true);
    if chosen.is_empty() {
        chosen = drives(false);
    }
    chosen
        .into_iter()
        .map(|drive| {
            let blocks = objects
                .iter()
                .filter(|(_, i)| {
                    i.get(BLOCK)
                        .and_then(|b| prop::<zbus::zvariant::ObjectPath>(b, "Drive"))
                        .is_some_and(|d| d.as_str() == drive)
                })
                .map(|(path, _)| path.clone())
                .collect();
            (drive.clone(), blocks)
        })
        .collect()
}

/// Ejects the disc (see [`eject_targets`]). `Ok(false)`: there is no disc drive.
pub async fn eject_discs() -> Result<bool, String> {
    if !REAL_DRIVES.load(Ordering::Relaxed) {
        return Ok(false);
    }
    let conn = Connection::system()
        .await
        .map_err(|e| format!("no system bus: {e}"))?;
    let reply = conn
        .call_method(
            Some(DEST),
            ROOT,
            Some(OBJECT_MANAGER),
            "GetManagedObjects",
            &(),
        )
        .await
        .map_err(|e| format!("couldn't list the drives: {e}"))?;
    let objects: Objects = reply
        .body()
        .deserialize()
        .map_err(|e| format!("couldn't list the drives: {e}"))?;
    let objects = objects
        .into_iter()
        .map(|(p, i)| (p.to_string(), i))
        .collect();
    let targets = eject_targets(&objects);
    for (drive, blocks) in &targets {
        let mut attempt = 1;
        loop {
            for b in blocks {
                unmount(&conn, b).await;
            }
            let done = conn
                .call_method(
                    Some(DEST),
                    drive.as_str(),
                    Some(DRIVE),
                    "Eject",
                    &(call_opts(vec![]),),
                )
                .await;
            match done {
                Ok(_) => break,
                Err(e) if attempt == EJECT_ATTEMPTS => return Err(e.to_string()),
                Err(_) => attempt += 1,
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }
    Ok(!targets.is_empty())
}

/// Formats the filesystem at udisks object `key` as an empty memory card: btrfs owned by the
/// current user, `card.toml` (format 1) and `saves/` open to everyone. Erases it. Mounts it and
/// returns where. Works as a user through udisks2's own authorisation (no root, no helper).
pub async fn format_as_card(key: &str, name: &str) -> Result<PathBuf, String> {
    let conn = Connection::system()
        .await
        .map_err(|e| format!("no system bus: {e}"))?;
    // A mounted drive can't be formatted. Not mounted is fine.
    unmount(&conn, key).await;
    conn.call_method(
        Some(DEST),
        key,
        Some(BLOCK),
        "Format",
        &("btrfs", card_format_opts()),
    )
    .await
    .map_err(|e| format!("couldn't format the drive: {e}"))?;
    finish_card(&conn, key, name).await
}

/// The first partition starts 1 MiB in, as every partitioning tool aligns it.
const FIRST_PARTITION_OFFSET: u64 = 1 << 20;
/// The partition table's "Linux filesystem data" type (a GUID).
const LINUX_DATA_TYPE: &str = "0fc63daf-8483-4772-8e79-3d69d8477de4";

/// Erases a whole USB drive and makes it a memory card: a new partition table, one partition
/// over all of it, formatted as in [`format_as_card`]. Whatever was on the drive is gone,
/// including a live-system installer's read-only filesystem (the drive's block device is
/// rewritten, not its mounted filesystem).
pub async fn format_drive_as_card(drive: &UsbDrive, name: &str) -> Result<PathBuf, String> {
    let conn = Connection::system()
        .await
        .map_err(|e| format!("no system bus: {e}"))?;
    for key in drive.children.iter().chain([&drive.block]) {
        unmount(&conn, key).await;
    }
    conn.call_method(
        Some(DEST),
        drive.block.as_str(),
        Some(BLOCK),
        "Format",
        &("gpt", call_opts(vec![])),
    )
    .await
    .map_err(|e| format!("couldn't erase the drive: {e}"))?;
    let reply = conn
        .call_method(
            Some(DEST),
            drive.block.as_str(),
            Some(PARTITION_TABLE),
            "CreatePartitionAndFormat",
            &(
                FIRST_PARTITION_OFFSET,
                0u64, // as large as the drive allows
                LINUX_DATA_TYPE,
                CARD_LABEL,
                call_opts(vec![]),
                "btrfs",
                card_format_opts(),
            ),
        )
        .await
        .map_err(|e| format!("couldn't partition the drive: {e}"))?;
    let part: OwnedObjectPath = reply
        .body()
        .deserialize()
        .map_err(|e| format!("udisks gave no partition: {e}"))?;
    finish_card(&conn, part.as_str(), name).await
}

/// Mounts the freshly formatted filesystem at `key` and writes the card's files into it.
async fn finish_card(conn: &Connection, key: &str, name: &str) -> Result<PathBuf, String> {
    // The watcher may mount the new filesystem first; either way it ends up mounted.
    let mut mounted = None;
    for _ in 0..40 {
        let reply = conn
            .call_method(
                Some(DEST),
                key,
                Some(FILESYSTEM),
                "Mount",
                &(call_opts(vec![]),),
            )
            .await;
        match reply {
            Ok(r) => {
                mounted = r.body().deserialize::<String>().ok();
                break;
            }
            Err(_) => {
                if let Some(p) = mount_point(conn, key).await {
                    mounted = Some(p);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        }
    }
    let root = PathBuf::from(mounted.ok_or("the new card wouldn't mount")?);
    if !crate::is_btrfs(&root) {
        return Err("the drive didn't become btrfs".into());
    }
    write_new_card(&root, name).map_err(|e| format!("couldn't set up the card: {e}"))?;
    Ok(root)
}

async fn mount_point(conn: &Connection, key: &str) -> Option<String> {
    let reply = conn
        .call_method(
            Some(DEST),
            key,
            Some(PROPERTIES),
            "Get",
            &(FILESYSTEM, "MountPoints"),
        )
        .await
        .ok()?;
    let v: OwnedValue = reply.body().deserialize().ok()?;
    owned_bytes_list(&v).into_iter().next().map(bytes_to_string)
}

/// Writes `card.toml` and `saves/` into an empty memory card at `root`, open to everyone
/// (a card moves between systems whose user ids differ).
fn write_new_card(root: &Path, name: &str) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let open = |p: &Path, mode| std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode));
    let _ = open(root, 0o777);
    std::fs::create_dir_all(root.join("saves"))?;
    open(&root.join("saves"), 0o777)?;
    std::fs::write(
        root.join("card.toml"),
        crate::CardManifest::new(name).to_toml(),
    )?;
    open(&root.join("card.toml"), 0o666)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::ObjectPath;

    fn block(dev: u64, drive: &str) -> Ifaces {
        let mut p = Props::new();
        p.insert("DeviceNumber".into(), Value::from(dev).try_into().unwrap());
        let drive = ObjectPath::try_from(drive).unwrap();
        p.insert("Drive".into(), Value::from(drive).try_into().unwrap());
        HashMap::from([(BLOCK.to_string(), p)])
    }

    #[test]
    fn the_boot_drive_is_never_a_medium() {
        let stick = "/org/freedesktop/UDisks2/drives/Boot_Stick";
        let other = "/org/freedesktop/UDisks2/drives/Game_Stick";
        let objects: HashMap<String, Ifaces> = HashMap::from([
            ("efi".into(), block(0x801, stick)),
            ("root".into(), block(0x803, stick)),
            ("data".into(), block(0x804, stick)),
            ("game".into(), block(0x811, other)),
            ("loop".into(), block(0x700, "/")),
        ]);
        let boot = [0x803];
        let is = |k: &str| on_boot_drive(&objects, &boot, &objects[k][BLOCK]);
        assert!(is("root"));
        assert!(is("efi"), "another partition of the boot drive");
        assert!(is("data"));
        assert!(!is("game"));
        assert!(!is("loop"));
        // Not booted from a block device we know of: nothing is skipped.
        assert!(!on_boot_drive(&objects, &[], &objects["root"][BLOCK]));
    }

    // ---- the drives the save manager may erase ----

    fn val<'a>(v: impl Into<Value<'a>>) -> OwnedValue {
        v.into().try_into().unwrap()
    }

    /// A drive object: `bus`, whether it is optical, its size, its names.
    fn drive(bus: &str, optical: bool, size: u64) -> Ifaces {
        let mut p = Props::new();
        p.insert("ConnectionBus".into(), val(bus));
        p.insert("Optical".into(), val(optical));
        p.insert("MediaAvailable".into(), val(true));
        p.insert("Size".into(), val(size));
        p.insert("Vendor".into(), val("Acme "));
        p.insert("Model".into(), val("Flash Stick"));
        HashMap::from([(DRIVE.to_string(), p)])
    }

    /// A block device of `drive`: `part` makes it a partition, `fs` its (type, label).
    fn blk(drive: &str, dev: u64, system: bool, part: bool, fs: Option<(&str, &str)>) -> Ifaces {
        let mut i = block(dev, drive);
        let b = i.get_mut(BLOCK).unwrap();
        b.insert("HintSystem".into(), val(system));
        if let Some((t, l)) = fs {
            b.insert("IdType".into(), val(t));
            b.insert("IdLabel".into(), val(l));
        }
        if part {
            i.insert(PARTITION.into(), Props::new());
        }
        i
    }

    const STICK: &str = "/org/freedesktop/UDisks2/drives/Stick";

    #[test]
    fn a_usb_stick_is_offered_whole_with_what_is_on_it() {
        // A live-system installer: the filesystem on the whole disk, an EFI partition beside it.
        let objects: HashMap<String, Ifaces> = HashMap::from([
            (STICK.to_string(), drive("usb", false, 8_000_000_000)),
            (
                "sdb".into(),
                blk(STICK, 0x810, false, false, Some(("iso9660", "Bazzite"))),
            ),
            (
                "sdb2".into(),
                blk(STICK, 0x812, false, true, Some(("vfat", ""))),
            ),
            ("sdb3".into(), blk(STICK, 0x813, false, true, None)),
        ]);
        let found = usb_drives(&objects, &[]);
        let d = &found[STICK];
        assert_eq!(d.block, "sdb");
        assert_eq!(d.children, ["sdb2", "sdb3"]);
        assert_eq!(d.model, "Acme Flash Stick");
        assert_eq!(d.size_bytes, 8_000_000_000);
        assert_eq!(d.contents, ["Bazzite (iso9660)", "vfat"]);
    }

    #[test]
    fn a_blank_stick_is_offered_with_nothing_on_it() {
        let objects: HashMap<String, Ifaces> = HashMap::from([
            (STICK.to_string(), drive("usb", false, 1_000_000_000)),
            ("sdb".into(), blk(STICK, 0x810, false, false, None)),
        ]);
        let found = usb_drives(&objects, &[]);
        assert!(found[STICK].contents.is_empty());
    }

    #[test]
    fn system_disks_optical_drives_and_the_boot_stick_are_never_offered() {
        let sata = "/org/freedesktop/UDisks2/drives/Disk";
        let dvd = "/org/freedesktop/UDisks2/drives/Dvd";
        let boot = "/org/freedesktop/UDisks2/drives/Boot";
        let sys = "/org/freedesktop/UDisks2/drives/UsbSystem";
        let objects: HashMap<String, Ifaces> = HashMap::from([
            // Not USB: an internal disk.
            (sata.to_string(), drive("sata", false, 1 << 40)),
            ("sda".into(), blk(sata, 0x800, false, false, None)),
            // USB bus, but a disc drive.
            (dvd.to_string(), drive("usb", true, 1 << 30)),
            ("sr0".into(), blk(dvd, 0x0b00, false, false, None)),
            // The stick the console runs from.
            (boot.to_string(), drive("usb", false, 1 << 33)),
            ("sdc".into(), blk(boot, 0x820, false, false, None)),
            (
                "sdc2".into(),
                blk(boot, 0x822, false, true, Some(("ext4", "root"))),
            ),
            // An external disk udisks marks as part of the system.
            (sys.to_string(), drive("usb", false, 1 << 40)),
            ("sdd".into(), blk(sys, 0x830, true, false, None)),
        ]);
        assert!(usb_drives(&objects, &[0x822]).is_empty());
    }

    #[test]
    fn eject_takes_the_loaded_drive_or_every_disc_drive() {
        const EMPTY: &str = "/org/freedesktop/UDisks2/drives/empty";
        const LOADED: &str = "/org/freedesktop/UDisks2/drives/loaded";
        const STICK: &str = "/org/freedesktop/UDisks2/drives/stick";
        let with = |optical, media: bool| {
            let mut d = drive("usb", optical, 0);
            d.get_mut(DRIVE)
                .unwrap()
                .insert("MediaAvailable".into(), val(media));
            d
        };
        let mut objects: HashMap<String, Ifaces> = HashMap::from([
            (EMPTY.into(), with(true, false)),
            (LOADED.into(), with(true, true)),
            (STICK.into(), with(false, true)),
            ("sr0".into(), blk(EMPTY, 0x0b00, false, false, None)),
            ("sr1".into(), blk(LOADED, 0x0b01, false, false, None)),
            ("sda".into(), blk(STICK, 0x0800, false, false, None)),
        ]);
        assert_eq!(
            eject_targets(&objects),
            [(LOADED.to_string(), vec!["sr1".to_string()])]
        );
        // A disc the drive doesn't recognise: every disc drive opens, never a USB stick.
        objects.insert(LOADED.into(), with(true, false));
        let drives: Vec<String> = eject_targets(&objects).into_iter().map(|t| t.0).collect();
        assert_eq!(drives, [EMPTY, LOADED]);
    }

    #[test]
    fn a_drive_with_no_media_or_no_size_is_not_offered() {
        let mut empty = drive("usb", false, 0);
        let mut objects: HashMap<String, Ifaces> = HashMap::from([
            (STICK.to_string(), empty.clone()),
            ("sdb".into(), blk(STICK, 0x810, false, false, None)),
        ]);
        assert!(usb_drives(&objects, &[]).is_empty());
        // A card reader with no card: the drive exists, MediaAvailable is false.
        empty = drive("usb", false, 8 << 30);
        empty
            .get_mut(DRIVE)
            .unwrap()
            .insert("MediaAvailable".into(), val(false));
        objects.insert(STICK.to_string(), empty);
        assert!(usb_drives(&objects, &[]).is_empty());
    }
}
