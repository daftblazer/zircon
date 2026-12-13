//! OpenDisc (ODU) core: `disc.json` types, validation, the navigation state
//! machine and per-disc resume state. No UI; shared by odu-player
//! and Spindle.

mod auto;
pub mod manifest;
pub mod mkv;
pub mod nav;
pub mod registry;
pub mod resume;
pub mod streams;
pub mod validate;

use std::path::{Path, PathBuf};

pub use manifest::{Disc, FORMAT_VERSION};
pub use nav::{Command, Input, Navigator};
pub use resume::DiscState;
pub use validate::{Issue, Severity, validate};

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("no ODISC/disc.json found at {0}")]
    NotFound(PathBuf),
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parsing {path}: {source}")]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
}

/// A parsed disc plus the `/ODISC` directory its paths are relative to.
#[derive(Debug, Clone)]
pub struct LoadedDisc {
    pub disc: Disc,
    pub root: PathBuf,
}

impl LoadedDisc {
    pub fn validate(&self) -> Vec<Issue> {
        validate(&self.disc, Some(&self.root))
    }
}

/// Load a disc from a mount point / folder containing `ODISC`, the `ODISC`
/// folder itself, or a `disc.json` file.
pub fn load(path: &Path) -> Result<LoadedDisc, LoadError> {
    let json = [
        path.join("ODISC/disc.json"),
        path.join("disc.json"),
        path.to_path_buf(),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .ok_or_else(|| LoadError::NotFound(path.to_path_buf()))?;
    let text = std::fs::read_to_string(&json).map_err(|source| LoadError::Io {
        path: json.clone(),
        source,
    })?;
    let disc = Disc::from_json(&text).map_err(|source| LoadError::Parse {
        path: json.clone(),
        source,
    })?;
    let root = json.parent().unwrap_or(Path::new(".")).to_path_buf();
    Ok(LoadedDisc { disc, root })
}
