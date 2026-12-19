//! Registry of codec and feature names usable in `requires`.
//!
//! Baseline entries are supported by every player and never need declaring.
//! Anything else must be listed in `requires` so a player can refuse the disc
//! up front.

pub struct Entry {
    pub name: &'static str,
    pub baseline: bool,
    /// Matroska CodecID prefix, for checking streams against `requires`.
    pub matroska_id: &'static str,
    /// The ffmpeg decoder (codec) name a player needs, e.g. in mpv's `decoder-list`. For `lpcm`
    /// any `pcm_*` decoder counts.
    pub ffmpeg: &'static str,
}

pub const CODECS: &[Entry] = &[
    // video
    Entry {
        name: "av1",
        baseline: true,
        matroska_id: "V_AV1",
        ffmpeg: "av1",
    },
    Entry {
        name: "hevc",
        baseline: false,
        matroska_id: "V_MPEGH/ISO/HEVC",
        ffmpeg: "hevc",
    },
    Entry {
        name: "h264",
        baseline: false,
        matroska_id: "V_MPEG4/ISO/AVC",
        ffmpeg: "h264",
    },
    Entry {
        name: "vp9",
        baseline: false,
        matroska_id: "V_VP9",
        ffmpeg: "vp9",
    },
    Entry {
        name: "mpeg2",
        baseline: false,
        matroska_id: "V_MPEG2",
        ffmpeg: "mpeg2video",
    },
    // audio
    Entry {
        name: "flac",
        baseline: true,
        matroska_id: "A_FLAC",
        ffmpeg: "flac",
    },
    Entry {
        name: "opus",
        baseline: true,
        matroska_id: "A_OPUS",
        ffmpeg: "opus",
    },
    Entry {
        name: "lpcm",
        baseline: true,
        matroska_id: "A_PCM",
        ffmpeg: "pcm_s16le",
    },
    Entry {
        name: "aac",
        baseline: false,
        matroska_id: "A_AAC",
        ffmpeg: "aac",
    },
    Entry {
        name: "ac3",
        baseline: false,
        matroska_id: "A_AC3",
        ffmpeg: "ac3",
    },
    Entry {
        name: "eac3",
        baseline: false,
        matroska_id: "A_EAC3",
        ffmpeg: "eac3",
    },
    Entry {
        name: "dts",
        baseline: false,
        matroska_id: "A_DTS",
        ffmpeg: "dts",
    },
    Entry {
        name: "truehd",
        baseline: false,
        matroska_id: "A_TRUEHD",
        ffmpeg: "truehd",
    },
    // subtitles
    Entry {
        name: "srt",
        baseline: true,
        matroska_id: "S_TEXT/UTF8",
        ffmpeg: "subrip",
    },
    Entry {
        name: "ass",
        baseline: true,
        matroska_id: "S_TEXT/ASS",
        ffmpeg: "ass",
    },
    Entry {
        name: "pgs",
        baseline: true,
        matroska_id: "S_HDMV/PGS",
        ffmpeg: "hdmv_pgs_subtitle",
    },
    Entry {
        name: "vobsub",
        baseline: true,
        matroska_id: "S_VOBSUB",
        ffmpeg: "dvd_subtitle",
    },
];

/// Features a disc may require beyond the 0.1 navigation model. None yet.
pub const FEATURES: &[&str] = &[];

/// Whether a `requires` entry ("codec:hevc", "feature:x") is a known name.
/// Codec profiles: what a player of that generation plays. NDV 1.0 is the
/// baseline codecs (2026-11-04); later profiles add newer codecs.
pub const PROFILES: &[&str] = &["NDV 1.0"];

/// The profiles this build of ndu-core knows (and so a player built on it plays).
pub fn is_known_profile(profile: &str) -> bool {
    PROFILES.contains(&profile)
}

/// Is `codec` within `profile`?
pub fn in_profile(profile: &str, name: &str) -> bool {
    match profile {
        "NDV 1.0" => codec(name).is_some_and(|c| c.baseline),
        _ => false,
    }
}

pub fn is_known(requirement: &str) -> bool {
    match requirement.split_once(':') {
        Some(("codec", name)) => codec(name).is_some(),
        Some(("feature", name)) => FEATURES.contains(&name),
        _ => false,
    }
}

pub fn codec(name: &str) -> Option<&'static Entry> {
    CODECS.iter().find(|c| c.name == name)
}

/// The codec of a Matroska track's `CodecID` (`V_MPEGH/ISO/HEVC`, `A_PCM/INT/LIT`, ...).
pub fn from_matroska(codec_id: &str) -> Option<&'static Entry> {
    if codec_id == "S_TEXT/SSA" {
        return codec("ass");
    }
    CODECS.iter().find(|c| codec_id.starts_with(c.matroska_id))
}

/// The `requires` entries a player can't satisfy, given the decoder names it has (ffmpeg
/// names, e.g. from mpv's `decoder-list`). Unknown entries count as missing.
pub fn unsupported<'a>(requires: &'a [String], decoders: &[String]) -> Vec<&'a str> {
    let has = |name: &str| {
        decoders
            .iter()
            .any(|d| d == name || (name.starts_with("pcm_") && d.starts_with("pcm_")))
    };
    requires
        .iter()
        .filter(|r| match r.split_once(':') {
            Some(("codec", name)) => codec(name).is_none_or(|c| !has(c.ffmpeg)),
            Some(("feature", name)) => !FEATURES.contains(&name),
            _ => true,
        })
        .map(String::as_str)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matroska_ids() {
        assert_eq!(from_matroska("V_MPEGH/ISO/HEVC").unwrap().name, "hevc");
        assert_eq!(from_matroska("A_PCM/INT/LIT").unwrap().name, "lpcm");
        assert_eq!(from_matroska("A_AAC/MPEG4/LC").unwrap().name, "aac");
        assert_eq!(from_matroska("S_TEXT/SSA").unwrap().name, "ass");
        assert!(from_matroska("V_MS/VFW/FOURCC").is_none());
    }

    #[test]
    fn unsupported_requirements() {
        let decoders: Vec<String> = ["av1", "h264", "pcm_s24le"].map(String::from).into();
        let req: Vec<String> = [
            "codec:h264",
            "codec:hevc",
            "codec:lpcm",
            "feature:x",
            "codec:nope",
        ]
        .map(String::from)
        .into();
        assert_eq!(
            unsupported(&req, &decoders),
            ["codec:hevc", "feature:x", "codec:nope"]
        );
    }
}
