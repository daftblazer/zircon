//! Per-disc player state: resume point, watched titles and variables.
//! Stored by the player as `<dir>/<disc id>.json`; the disc itself is read-only.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::validate::is_uuid;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiscState {
    /// Where to continue from; cleared when a title plays to the end.
    pub resume: Option<ResumePoint>,
    /// Titles that have played to the end at least once.
    pub watched: BTreeSet<String>,
    /// Last values of the disc's variables (audio/subtitle choice etc.).
    pub vars: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ResumePoint {
    pub title: String,
    /// Seconds on the title's timeline.
    pub position: f64,
}

impl DiscState {
    /// Load saved state. Missing or unreadable state starts fresh, since
    /// losing a resume point is better than refusing to play.
    pub fn load(dir: &Path, disc_id: &str) -> Self {
        state_path(dir, disc_id)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Save atomically (write a temp file, then rename).
    pub fn save(&self, dir: &Path, disc_id: &str) -> io::Result<()> {
        let path = state_path(dir, disc_id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "disc id is not a UUID"))?;
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(io::Error::other)?,
        )?;
        std::fs::rename(tmp, path)
    }
}

/// The disc id comes from the disc, so only accept UUIDs as file names.
fn state_path(dir: &Path, disc_id: &str) -> Option<PathBuf> {
    is_uuid(disc_id).then(|| dir.join(format!("{}.json", disc_id.to_ascii_lowercase())))
}
