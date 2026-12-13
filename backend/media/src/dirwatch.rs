//! Development stand-in for drives: every subfolder of a folder is a "medium". Creating or
//! renaming one in is an insert, deleting or renaming it out is a removal.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::mpsc;

use crate::{MediaEvent, Medium, UsbDrive, classify, dir_writable};

/// A folder holding this file stands in for a whole USB drive instead of a medium (development
/// and the UI walk): `model`, `size_bytes` and `contents` (a list of lines) describe it.
pub const USB_FIXTURE: &str = "usb-drive.toml";

#[derive(serde::Deserialize)]
struct UsbFixture {
    #[serde(default)]
    model: String,
    #[serde(default)]
    size_bytes: u64,
    #[serde(default)]
    contents: Vec<String>,
}

fn usb_fixture(root: &Path, key: &str) -> Option<UsbDrive> {
    let f: UsbFixture =
        toml::from_str(&std::fs::read_to_string(root.join(USB_FIXTURE)).ok()?).ok()?;
    Some(UsbDrive {
        key: key.to_string(),
        block: key.to_string(),
        children: Vec::new(),
        device: key.to_string(),
        model: f.model,
        size_bytes: f.size_bytes,
        contents: f.contents,
    })
}

/// Polls before a folder that is nothing of ours counts as inserted (1.5 s).
const OTHER_POLLS: u32 = 6;

/// Polls `dir` every 250 ms and sends events until the receiver is dropped.
pub fn spawn(dir: PathBuf) -> mpsc::Receiver<MediaEvent> {
    let (tx, rx) = mpsc::channel(32);
    tokio::spawn(async move {
        let mut known: BTreeMap<String, ()> = BTreeMap::new();
        let mut usb: BTreeSet<String> = BTreeSet::new();
        // Folders that look like nothing of ours, and for how many polls: a cartridge being
        // copied in has no manifest yet, so `Other` is only believed once it has stayed so.
        let mut unknown: BTreeMap<String, u32> = BTreeMap::new();
        loop {
            let mut seen = BTreeMap::new();
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for e in entries.flatten() {
                    let root = e.path();
                    if !root.is_dir() {
                        continue;
                    }
                    let key = root.display().to_string();
                    seen.insert(key.clone(), ());
                    if known.contains_key(&key) {
                        continue;
                    }
                    if let Some(d) = usb_fixture(&root, &key) {
                        usb.insert(key.clone());
                        if tx.send(MediaEvent::UsbDrive(d)).await.is_err() {
                            return;
                        }
                        continue;
                    }
                    // A medium being copied in may not have its manifest yet; retry next poll.
                    let Some(kind) = classify(&root) else {
                        seen.remove(&key);
                        continue;
                    };
                    if matches!(kind, crate::MediumKind::Other | crate::MediumKind::Updates) {
                        let n = unknown.entry(key.clone()).or_insert(0);
                        *n += 1;
                        if *n < OTHER_POLLS {
                            seen.remove(&key);
                            continue;
                        }
                    }
                    unknown.remove(&key);
                    let m = Medium {
                        key: key.clone(),
                        device: key.clone(),
                        read_only: !dir_writable(&root),
                        root,
                        disc: false,
                        dev_folder: true,
                        kind,
                    };
                    if tx.send(MediaEvent::Inserted(m)).await.is_err() {
                        return;
                    }
                }
            }
            for key in known.keys() {
                if seen.contains_key(key) {
                    continue;
                }
                let gone = if usb.remove(key) {
                    MediaEvent::UsbDriveGone { key: key.clone() }
                } else {
                    MediaEvent::Removed { key: key.clone() }
                };
                if tx.send(gone).await.is_err() {
                    return;
                }
            }
            unknown.retain(|k, _| seen.contains_key(k) || std::path::Path::new(k).is_dir());
            known = seen;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    });
    rx
}
