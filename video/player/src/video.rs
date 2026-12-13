//! ODU playback on the kit's mpv: titles (plain files or EDL timelines), menu background
//! loops, track choice by language.

use std::path::Path;

use libmpv2::Mpv;
use odu_core::manifest::Title;
use odu_core::nav::{Subtitle, TrackMatch, TrackSelection};
use zircon_player_kit::mpv::lang_matches;

pub struct Video {
    mpv: &'static Mpv,
    /// Current menu background loop, if one is playing.
    background_loop: Option<String>,
}

impl Video {
    pub fn new(mpv: &'static Mpv) -> Self {
        mpv.set_property("prefetch-playlist", "yes").ok();
        Video {
            mpv,
            background_loop: None,
        }
    }

    pub fn mpv(&self) -> &'static Mpv {
        self.mpv
    }

    /// Play a title from `start` seconds. `root` is the /ODISC directory.
    pub fn play(&mut self, title: &Title, root: &Path, start: f64, tracks: &TrackSelection) {
        self.background_loop = None;
        self.set_property("loop-file", "no");
        self.set_property("pause", false);
        self.apply_tracks(tracks, false);
        let url = title_url(title, root);
        let start = format!("start={start:.3}");
        if let Err(e) = self
            .mpv
            .command("loadfile", &[&url, "replace", "-1", &start])
        {
            eprintln!("zircon-video: loadfile {url}: {e}");
        }
    }

    /// Play a clip once (a scene's intro).
    pub fn play_once(&mut self, file: &str, root: &Path) {
        self.background_loop = None;
        self.set_property("loop-file", "no");
        self.set_property("pause", false);
        let path = root.join(file).to_string_lossy().into_owned();
        self.mpv.command("loadfile", &[&path, "replace"]).ok();
    }

    /// Loop a menu background video (no-op if it's already looping).
    pub fn play_background(&mut self, file: &str, root: &Path) {
        if self.background_loop.as_deref() == Some(file) {
            return;
        }
        self.background_loop = Some(file.to_string());
        self.set_property("loop-file", "inf");
        self.set_property("pause", false);
        let path = root.join(file).to_string_lossy().into_owned();
        self.mpv.command("loadfile", &[&path, "replace"]).ok();
    }

    pub fn is_background_looping(&self) -> bool {
        self.background_loop.is_some()
    }

    pub fn stop(&mut self) {
        self.background_loop = None;
        self.mpv.command("stop", &[]).ok();
    }

    pub fn set_pause(&self, paused: bool) {
        self.mpv.set_property("pause", paused).ok();
    }

    pub fn toggle_pause(&self) {
        self.mpv.command("cycle", &["pause"]).ok();
    }

    pub fn seek(&self, seconds: f64) {
        self.mpv
            .command("seek", &[&seconds.to_string(), "relative"])
            .ok();
    }

    pub fn chapter(&self, delta: i64) {
        self.mpv
            .command("add", &["chapter", &delta.to_string()])
            .ok();
    }

    /// Apply a track choice. Language preferences always update so the next
    /// file picks them. With `live`, also switch the loaded file's tracks;
    /// otherwise reset to automatic selection by those preferences.
    pub fn set_tracks(&self, tracks: &TrackSelection, live: bool) {
        self.apply_tracks(tracks, live);
    }

    fn apply_tracks(&self, tracks: &TrackSelection, live: bool) {
        let alang = tracks
            .audio
            .as_ref()
            .map(|t| t.lang.clone())
            .unwrap_or_default();
        self.set_property("alang", alang.as_str());
        let (slang, sid) = match &tracks.subtitle {
            Subtitle::Default => (String::new(), "auto"),
            Subtitle::Off => (String::new(), "no"),
            Subtitle::Track(t) => (t.lang.clone(), "auto"),
        };
        self.set_property("slang", slang.as_str());
        if !live {
            // aid/sid persist across files once set, so reset to auto selection.
            self.set_property("aid", "auto");
            self.set_property("sid", sid);
            return;
        }
        if let Some(want) = &tracks.audio
            && let Some(id) = self.find_track("audio", want)
        {
            self.mpv.set_property("aid", id).ok();
        }
        match &tracks.subtitle {
            Subtitle::Off => self.set_property("sid", "no"),
            Subtitle::Track(want) => match self.find_track("sub", want) {
                Some(id) => {
                    self.mpv.set_property("sid", id).ok();
                }
                None => self.set_property("sid", "auto"),
            },
            Subtitle::Default => self.set_property("sid", "auto"),
        }
        if std::env::var_os("ODU_DEBUG_TRACKS").is_some() {
            let aid: String = self.mpv.get_property("aid").unwrap_or_default();
            let sid: String = self.mpv.get_property("sid").unwrap_or_default();
            eprintln!("zircon-video: tracks now aid={aid} sid={sid} for {tracks:?}");
        }
    }

    /// mpv track id of the first track of `kind` matching `want` (language, and name and
    /// forced flag when the disc says).
    fn find_track(&self, kind: &str, want: &TrackMatch) -> Option<i64> {
        let count: i64 = self.mpv.get_property("track-list/count").ok()?;
        (0..count).find_map(|i| {
            let p = |k: &str| format!("track-list/{i}/{k}");
            let t: String = self.mpv.get_property(&p("type")).ok()?;
            let lang: String = self.mpv.get_property(&p("lang")).unwrap_or_default();
            let title: String = self.mpv.get_property(&p("title")).unwrap_or_default();
            let forced: bool = self.mpv.get_property(&p("forced")).unwrap_or(false);
            (t == kind && lang_matches(&lang, &want.lang) && want.matches_rest(&title, forced))
                .then(|| self.mpv.get_property(&p("id")).ok())?
        })
    }

    fn set_property<T: libmpv2::SetData>(&self, name: &str, value: T) {
        if let Err(e) = self.mpv.set_property(name, value) {
            eprintln!("zircon-video: setting {name}: {e}");
        }
    }
}

/// A plain file for simple titles; an EDL timeline for trimmed or
/// multi-item playlists, so the title is one seamless timeline.
fn title_url(title: &Title, root: &Path) -> String {
    let path = |f: &str| root.join(f).to_string_lossy().into_owned();
    if let [item] = title.playlist.as_slice()
        && item.in_.is_none()
        && item.out.is_none()
    {
        return path(&item.file);
    }
    let segments: Vec<String> = title
        .playlist
        .iter()
        .map(|item| {
            let p = path(&item.file);
            let start = item.in_.unwrap_or(0.0);
            let mut seg = format!("%{}%{p},start={start:.3}", p.len());
            if let Some(out) = item.out {
                seg.push_str(&format!(",length={:.3}", out - start));
            }
            seg
        })
        .collect();
    format!("edl://{}", segments.join(";"))
}

/// "This disc needs hevc and ac3, which this player can't play." from `requires` entries.
pub fn describe_missing(missing: &[&str]) -> String {
    let names: Vec<&str> = missing
        .iter()
        .map(|r| r.split_once(':').map_or(*r, |(_, n)| n))
        .collect();
    let list = match names.as_slice() {
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        [] => String::new(),
    };
    format!("This disc needs {list}, which this player can't play.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use odu_core::manifest::PlayItem;

    fn title(items: Vec<PlayItem>) -> Title {
        Title {
            name: "t".into(),
            number: None,
            playlist: items,
            events: vec![],
            on_end: None,
            popup: None,
        }
    }

    fn item(file: &str, in_: Option<f64>, out: Option<f64>) -> PlayItem {
        PlayItem {
            file: file.into(),
            in_,
            out,
        }
    }

    #[test]
    fn simple_title_is_a_plain_path() {
        let t = title(vec![item("STREAM/a.mkv", None, None)]);
        assert_eq!(
            title_url(&t, Path::new("/d/ODISC")),
            "/d/ODISC/STREAM/a.mkv"
        );
    }

    #[test]
    fn trimmed_and_multi_item_titles_use_edl() {
        let t = title(vec![
            item("STREAM/a b.mkv", None, Some(10.0)),
            item("STREAM/c.mkv", Some(5.0), None),
        ]);
        assert_eq!(
            title_url(&t, Path::new("/d")),
            "edl://%17%/d/STREAM/a b.mkv,start=0.000,length=10.000;%15%/d/STREAM/c.mkv,start=5.000"
        );
    }
}
