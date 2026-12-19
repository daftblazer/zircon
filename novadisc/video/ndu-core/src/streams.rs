//! What a disc's streams use, read from the MKVs themselves, against its `requires`
//! (docs/video-format.md, "Codecs and `requires`"). For authoring tools; players don't read every
//! stream before playing.

use std::collections::BTreeSet;
use std::path::Path;

use crate::manifest::{Background, Disc};
use crate::registry;
use crate::validate::{Issue, Severity};

/// The codecs a disc's streams use.
#[derive(Debug, Default)]
pub struct Streams {
    /// Registry names (`av1`, `hevc`, ...).
    pub used: BTreeSet<&'static str>,
    /// Streams that couldn't be read, or use a codec the registry has no name for.
    pub issues: Vec<Issue>,
}

impl Streams {
    /// The `requires` entries the streams call for: every codec used that isn't baseline.
    pub fn requires(&self) -> Vec<String> {
        self.used
            .iter()
            .filter(|n| registry::codec(n).is_some_and(|c| !c.baseline))
            .map(|n| format!("codec:{n}"))
            .collect()
    }

    /// Whether everything is baseline and readable: a standard disc's streams.
    pub fn is_baseline(&self) -> bool {
        self.requires().is_empty() && self.issues.is_empty()
    }
}

/// Every Matroska file the disc plays: playlist items and looping menu backgrounds.
pub fn files(disc: &Disc) -> BTreeSet<&str> {
    let titles = disc
        .titles
        .values()
        .flat_map(|t| t.playlist.iter().map(|i| i.file.as_str()));
    let loops = disc.scenes.values().filter_map(|s| match &s.background {
        Some(Background::Video(f)) => Some(f.as_str()),
        _ => None,
    });
    titles.chain(loops).collect()
}

/// Reads the tracks of every file the disc plays (`ndisc_root` is the `/NDISC` folder).
pub fn read(disc: &Disc, ndisc_root: &Path) -> Streams {
    let mut s = Streams::default();
    for f in files(disc) {
        match crate::mkv::codec_ids(&ndisc_root.join(f)) {
            Ok(ids) => {
                for id in ids {
                    match registry::from_matroska(&id) {
                        Some(c) => {
                            s.used.insert(c.name);
                        }
                        None => s.issues.push(Issue {
                            severity: Severity::Error,
                            path: f.to_string(),
                            message: format!("uses {id}, a codec NovaDisc has no name for"),
                        }),
                    }
                }
            }
            Err(e) => s.issues.push(Issue {
                severity: Severity::Warning,
                path: f.to_string(),
                message: format!("can't read its tracks: {e}"),
            }),
        }
    }
    s
}

/// The disc's `requires` against its streams: a codec used but not required is an error (a
/// player without it would accept the disc and fail mid-playback); one required but unused is a
/// warning (players without it refuse the disc for nothing).
pub fn check(disc: &Disc, streams: &Streams) -> Vec<Issue> {
    let needed = streams.requires();
    let mut issues = streams.issues.clone();
    for r in &needed {
        if !disc.requires.contains(r) {
            issues.push(Issue {
                severity: Severity::Error,
                path: "requires".into(),
                message: format!("the streams use {r} but requires doesn't list it"),
            });
        }
    }
    if let Some(profile) = &disc.profile {
        for r in &needed {
            if let Some(("codec", name)) = r.split_once(':')
                && !crate::registry::in_profile(profile, name)
            {
                issues.push(Issue {
                    severity: Severity::Error,
                    path: "profile".into(),
                    message: format!("the streams use {name}, which isn't part of {profile}"),
                });
            }
        }
    }
    for r in &disc.requires {
        if r.starts_with("codec:") && !needed.contains(r) {
            issues.push(Issue {
                severity: Severity::Warning,
                path: "requires".into(),
                message: format!("lists {r}, which no stream uses"),
            });
        }
    }
    issues
}
