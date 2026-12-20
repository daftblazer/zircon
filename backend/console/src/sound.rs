//! Settings > Sound: the volume and the number of channels of the HDMI output, through
//! PipeWire's own tools.
//!
//! - Volume: `wpctl get-volume` / `wpctl set-volume @DEFAULT_AUDIO_SINK@`.
//! - Channels: a sound card's PipeWire *profile* decides how many channels an output has (on
//!   HDMI, `output:hdmi-stereo`, `output:hdmi-surround` for 5.1 and `output:hdmi-surround71`,
//!   each with the port's `-extraN` suffix on cards with several outputs). `wpctl` can set a
//!   profile (`wpctl set-profile`) but not list them, so the card's profiles come from
//!   `pw-dump <device id>` (the image carries `pipewire-utils` for it). The device is the one
//!   behind the default sink (`wpctl inspect @DEFAULT_AUDIO_SINK@` names it).
//!
//! The console remembers both choices in `console.toml` and applies them when it starts, whether
//! or not WirePlumber restored them itself.

use std::time::Duration;

use serde::Serialize;

/// How long a PipeWire tool may take before it is given up on.
const TOOL_TIMEOUT: Duration = Duration::from_secs(4);
/// The volume moves in steps of this many percent.
pub const VOLUME_STEP: u8 = 5;
/// The loudest volume the console sets (100 %: no amplification above the reference level).
pub const VOLUME_MAX: u8 = 100;
/// Start-up: how often and how long to wait for PipeWire to be ready before applying the
/// remembered choices.
const RESTORE_ATTEMPTS: u32 = 30;
const RESTORE_WAIT: Duration = Duration::from_secs(1);
/// After a profile change the output is rebuilt: wait before setting the volume again.
const PROFILE_SETTLE: Duration = Duration::from_millis(1500);
/// How long a profile switch may take to bring the output back (PipeWire rebuilds the sink;
/// on a TV over HDMI about 100 ms), and how often to look.
const OUTPUT_BACK_ATTEMPTS: u32 = 30;
const OUTPUT_BACK_WAIT: Duration = Duration::from_millis(100);
/// The volume when the player never set one, on an HDMI output: the TV or receiver has the
/// real volume control, so the console sends full level (PipeWire's own default is 40 %).
pub const HDMI_DEFAULT_VOLUME: u8 = 100;

/// The commands the sound settings run (replaceable for tests and the UI walk).
#[derive(Debug, Clone)]
pub struct SoundSetup {
    pub wpctl: String,
    pub pw_dump: String,
    /// Plays the speaker test's sound file.
    pub pw_cat: String,
}

impl Default for SoundSetup {
    fn default() -> Self {
        SoundSetup {
            wpctl: "wpctl".into(),
            pw_dump: "pw-dump".into(),
            pw_cat: "pw-cat".into(),
        }
    }
}

/// How many channels the output has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Channels {
    Stereo,
    Surround51,
    Surround71,
}

impl Channels {
    pub const ALL: [Channels; 3] = [Channels::Stereo, Channels::Surround51, Channels::Surround71];

    /// The id the UI and `console.toml` use.
    pub fn id(self) -> &'static str {
        match self {
            Channels::Stereo => "stereo",
            Channels::Surround51 => "5.1",
            Channels::Surround71 => "7.1",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Channels::Stereo => "Stereo",
            Channels::Surround51 => "5.1 surround",
            Channels::Surround71 => "7.1 surround",
        }
    }

    pub fn from_id(id: &str) -> Option<Channels> {
        Channels::ALL.into_iter().find(|c| c.id() == id)
    }
}

/// `Volume: 0.45` or `Volume: 0.45 [MUTED]` (`wpctl get-volume`) as whole percent and muted.
pub fn parse_volume(text: &str) -> Option<(u8, bool)> {
    let rest = text.trim().strip_prefix("Volume:")?.trim();
    let level: f64 = rest.split_whitespace().next()?.parse().ok()?;
    if !level.is_finite() || level < 0.0 {
        return None;
    }
    let percent = (level * 100.0).round().min(f64::from(VOLUME_MAX)) as u8;
    Some((percent, rest.contains("[MUTED]")))
}

/// The nearest step (`VOLUME_STEP`) at or below `VOLUME_MAX`.
pub fn snap_volume(percent: u8) -> u8 {
    let p = percent.min(VOLUME_MAX);
    (p + VOLUME_STEP / 2) / VOLUME_STEP * VOLUME_STEP
}

/// The id of the device behind a node, from `wpctl inspect`'s `device.id = "49"` line.
pub fn parse_device_id(inspect: &str) -> Option<u32> {
    inspect.lines().find_map(|l| {
        let l = l.trim().trim_start_matches('*').trim();
        let v = l.strip_prefix("device.id")?.trim().strip_prefix('=')?;
        v.trim().trim_matches('"').parse().ok()
    })
}

/// One of a card's profiles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    pub index: u32,
    pub name: String,
    /// Not `available: no` (a profile whose output has nothing plugged in still counts: the
    /// TV may be off).
    pub usable: bool,
}

/// A card's profiles and the one in use.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CardProfiles {
    pub current: Option<String>,
    pub profiles: Vec<Profile>,
}

/// Reads `pw-dump <device id>`: the device's `EnumProfile` (all profiles) and `Profile` (current)
/// params. Anything missing or unexpected gives `None`.
pub fn parse_profiles(dump: &str) -> Option<CardProfiles> {
    let v: serde_json::Value = serde_json::from_str(dump).ok()?;
    let device = match &v {
        serde_json::Value::Array(a) => a.iter().find(|o| {
            o["type"]
                .as_str()
                .is_some_and(|t| t.ends_with("Interface:Device"))
        })?,
        o => o,
    };
    let params = &device["info"]["params"];
    let profiles: Vec<Profile> = params["EnumProfile"]
        .as_array()?
        .iter()
        .filter_map(|p| {
            Some(Profile {
                index: u32::try_from(p["index"].as_u64()?).ok()?,
                name: p["name"].as_str()?.to_string(),
                usable: p["available"].as_str() != Some("no"),
            })
        })
        .collect();
    let current = params["Profile"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|p| p["name"].as_str())
        .map(String::from);
    Some(CardProfiles { current, profiles })
}

/// The channel count and port suffix of a profile name: `output:hdmi-surround71-extra3` is 7.1 on
/// port `-extra3`; `output:hdmi-stereo+input:analog-stereo` is stereo on the first port (no
/// suffix). Anything that isn't an HDMI output profile is `None`.
fn hdmi_profile(name: &str) -> Option<(Channels, &str)> {
    let output = name.split('+').next()?.strip_prefix("output:hdmi-")?;
    let (base, port) = match output.find("-extra") {
        Some(i) => output.split_at(i),
        None => (output, ""),
    };
    let channels = match base {
        "stereo" => Channels::Stereo,
        "surround" | "surround-51" => Channels::Surround51,
        "surround71" | "surround-71" => Channels::Surround71,
        _ => return None,
    };
    Some((channels, port))
}

/// What the Channels row offers: the channel counts the card has profiles for on the HDMI port in
/// use (the current profile's), each with the profile index to set, and the one in use.
pub fn channel_choices(card: &CardProfiles) -> (Option<Channels>, Vec<(Channels, u32)>) {
    let Some((current, port)) = card.current.as_deref().and_then(hdmi_profile) else {
        return (None, Vec::new());
    };
    let mut choices: Vec<(Channels, u32)> = Vec::new();
    for p in card.profiles.iter().filter(|p| p.usable) {
        if let Some((c, prt)) = hdmi_profile(&p.name)
            && prt == port
            && !choices.iter().any(|(k, _)| *k == c)
        {
            choices.push((c, p.index));
        }
    }
    choices.sort();
    (Some(current), choices)
}

/// What Settings > Sound shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChannelChoice {
    pub id: String,
    pub label: String,
}

/// The output as the console found it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Output {
    /// Percent and muted, `None` when there is no sound output at all.
    pub volume: Option<(u8, bool)>,
    pub device: Option<u32>,
    pub current: Option<Channels>,
    pub choices: Vec<(Channels, u32)>,
}

async fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = tokio::time::timeout(
        TOOL_TIMEOUT,
        tokio::process::Command::new(cmd)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

const SINK: &str = "@DEFAULT_AUDIO_SINK@";

impl SoundSetup {
    pub async fn volume(&self) -> Option<(u8, bool)> {
        parse_volume(&run(&self.wpctl, &["get-volume", SINK]).await?)
    }

    /// Sets the volume (snapped to a step) and unmutes; returns what the output now says.
    pub async fn set_volume(&self, percent: u8) -> Option<(u8, bool)> {
        let arg = format!("{}%", snap_volume(percent));
        run(&self.wpctl, &["set-volume", "-l", "1", SINK, &arg]).await?;
        if percent > 0 {
            let _ = run(&self.wpctl, &["set-mute", SINK, "0"]).await;
        }
        self.volume().await
    }

    /// The default sink's volume and its card's channel profiles.
    pub async fn output(&self) -> Output {
        let volume = self.volume().await;
        let device = match run(&self.wpctl, &["inspect", SINK]).await {
            Some(t) => parse_device_id(&t),
            None => None,
        };
        let card = match device {
            Some(id) => run(&self.pw_dump, &[&id.to_string()])
                .await
                .and_then(|d| parse_profiles(&d)),
            None => None,
        };
        let (current, choices) = card.as_ref().map(channel_choices).unwrap_or_default();
        Output {
            volume,
            device,
            current,
            choices,
        }
    }

    /// The output again after a profile switch: waits until the rebuilt sink answers (it is
    /// missing for a moment), up to about 3 s.
    pub async fn output_back(&self) -> Output {
        let mut out = self.output().await;
        for _ in 0..OUTPUT_BACK_ATTEMPTS {
            if out.volume.is_some() {
                break;
            }
            tokio::time::sleep(OUTPUT_BACK_WAIT).await;
            out = self.output().await;
        }
        out
    }

    /// Switches the card to the profile for `channels`. `false` when the card has no such profile.
    /// The output is rebuilt by the switch: follow with [`SoundSetup::reapply_volume`].
    pub async fn set_channels(&self, channels: Channels) -> bool {
        let out = self.output().await;
        let (Some(device), Some((_, index))) = (
            out.device,
            out.choices.iter().find(|(c, _)| *c == channels).copied(),
        ) else {
            return false;
        };
        run(
            &self.wpctl,
            &["set-profile", &device.to_string(), &index.to_string()],
        )
        .await
        .is_some()
    }

    /// Sets the volume again once a new profile's output has settled (PipeWire gives the
    /// rebuilt sink its own default volume). Meant to run in the background.
    pub async fn reapply_volume(self, volume: u8) {
        tokio::time::sleep(PROFILE_SETTLE).await;
        self.set_volume(volume).await;
    }

    /// At start-up: puts the remembered volume and channels back, once PipeWire answers.
    pub async fn restore(self, volume: Option<u8>, channels: Option<Channels>) {
        for _ in 0..RESTORE_ATTEMPTS {
            let out = self.output().await;
            if out.volume.is_some() {
                // Never set: full level on HDMI (an HDMI profile is what `current` reads).
                let volume = volume.or(out.current.map(|_| HDMI_DEFAULT_VOLUME));
                if let Some(c) = channels.filter(|c| out.current.is_some_and(|now| now != *c)) {
                    self.set_channels(c).await;
                    if let Some(v) = volume {
                        self.clone().reapply_volume(v).await;
                    }
                } else if let Some(v) = volume {
                    self.set_volume(v).await;
                }
                return;
            }
            tokio::time::sleep(RESTORE_WAIT).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wpctl_volume_lines_parse() {
        assert_eq!(parse_volume("Volume: 0.45\n"), Some((45, false)));
        assert_eq!(parse_volume("Volume: 1.00 [MUTED]"), Some((100, true)));
        assert_eq!(parse_volume("Volume: 0.00"), Some((0, false)));
        // Amplified above 100 % reads as 100.
        assert_eq!(parse_volume("Volume: 1.50"), Some((100, false)));
        assert_eq!(parse_volume("Could not find node"), None);
        assert_eq!(parse_volume("Volume: loud"), None);
        assert_eq!(parse_volume(""), None);
    }

    #[test]
    fn volumes_snap_to_steps_of_five() {
        assert_eq!(snap_volume(0), 0);
        assert_eq!(snap_volume(47), 45);
        assert_eq!(snap_volume(48), 50);
        assert_eq!(snap_volume(100), 100);
        assert_eq!(snap_volume(250), 100);
    }

    #[test]
    fn the_device_behind_a_sink_is_found() {
        let inspect = "id 55, type PipeWire:Interface:Node\n\
                       \x20   alsa.card = \"1\"\n\
                       \x20 * device.id = \"49\"\n\
                       \x20   node.name = \"alsa_output.pci-0000_03_00.1.hdmi-stereo-extra3\"\n";
        assert_eq!(parse_device_id(inspect), Some(49));
        assert_eq!(parse_device_id("id 1, type x\n  node.id = \"3\"\n"), None);
    }

    /// A card with the HDMI profiles of an AMD GPU (own fixture, trimmed): ports 1 and 4 (`-extra3`).
    fn dump(current: &str) -> String {
        let profile = |i: u32, name: &str, avail: &str| {
            format!(
                r#"{{"index":{i},"name":"{name}","description":"x","priority":1,"available":"{avail}"}}"#
            )
        };
        format!(
            r#"[{{"id":49,"type":"PipeWire:Interface:Device","info":{{"params":{{
            "EnumProfile":[{},{},{},{},{},{},{}],
            "Profile":[{{"index":9,"name":"{current}"}}]}}}}}}]"#,
            profile(0, "off", "unknown"),
            profile(1, "output:hdmi-stereo", "unknown"),
            profile(2, "output:hdmi-surround", "unknown"),
            profile(7, "output:hdmi-stereo-extra3", "yes"),
            profile(8, "output:hdmi-surround-extra3", "yes"),
            profile(9, "output:hdmi-surround71-extra3", "yes"),
            profile(10, "output:hdmi-surround71-extra4", "no"),
        )
    }

    #[test]
    fn a_cards_profiles_become_channel_choices_on_the_port_in_use() {
        let card = parse_profiles(&dump("output:hdmi-surround71-extra3")).unwrap();
        assert_eq!(card.profiles.len(), 7);
        let (current, choices) = channel_choices(&card);
        assert_eq!(current, Some(Channels::Surround71));
        // Only the port in use (extra3): stereo 7, 5.1 8, 7.1 9; the plain HDMI 1 ones are another output.
        assert_eq!(
            choices,
            [
                (Channels::Stereo, 7),
                (Channels::Surround51, 8),
                (Channels::Surround71, 9)
            ]
        );
    }

    #[test]
    fn only_channel_counts_the_card_has_profiles_for_are_offered() {
        // Port 1 has no 7.1 profile in the fixture.
        let card = parse_profiles(&dump("output:hdmi-stereo")).unwrap();
        let (current, choices) = channel_choices(&card);
        assert_eq!(current, Some(Channels::Stereo));
        assert_eq!(choices, [(Channels::Stereo, 1), (Channels::Surround51, 2)]);
        // A profile that isn't an HDMI output (off, analog) offers nothing to choose.
        let off = parse_profiles(&dump("off")).unwrap();
        assert_eq!(channel_choices(&off), (None, vec![]));
        let analog = parse_profiles(&dump("output:analog-stereo")).unwrap();
        assert_eq!(channel_choices(&analog), (None, vec![]));
    }

    #[test]
    fn profile_names_give_channels_and_port() {
        assert_eq!(
            hdmi_profile("output:hdmi-stereo-extra3"),
            Some((Channels::Stereo, "-extra3"))
        );
        assert_eq!(
            hdmi_profile("output:hdmi-surround71+input:analog-stereo"),
            Some((Channels::Surround71, ""))
        );
        assert_eq!(
            hdmi_profile("output:hdmi-surround-extra1"),
            Some((Channels::Surround51, "-extra1"))
        );
        assert_eq!(hdmi_profile("output:analog-surround-51"), None);
        assert_eq!(hdmi_profile("off"), None);
    }

    #[test]
    fn garbage_profile_dumps_are_refused() {
        assert_eq!(parse_profiles("not json"), None);
        assert_eq!(parse_profiles("[]"), None);
        assert_eq!(
            parse_profiles(r#"[{"type":"PipeWire:Interface:Node"}]"#),
            None
        );
    }

    #[test]
    fn channel_ids_round_trip() {
        for c in Channels::ALL {
            assert_eq!(Channels::from_id(c.id()), Some(c));
        }
        assert_eq!(Channels::from_id("quad"), None);
    }
}
