//! What the first-boot screens (language, display, controller, network) need from the console:
//! the display outputs and their modes, the network adapters, and the mark that first boot was
//! done. Nothing here touches the network or fails the flow: a screen with nothing to show says
//! so and moves on.

use std::path::Path;
use std::time::Duration;

use serde::Serialize;

/// Written to the console's data dir when the first-boot screens were finished.
pub const DONE_MARK: &str = "first-boot-done";

/// A display mode of an output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Mode {
    /// "1920x1080 at 60 Hz".
    pub label: String,
    /// `1920x1080@60.000000`, as `wlr-randr --mode` takes it.
    pub arg: String,
    pub current: bool,
}

/// A display output and the modes it offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Output {
    pub name: String,
    pub modes: Vec<Mode>,
}

/// A network adapter, as the first-boot screen lists it (its state only, nothing is contacted).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetLink {
    pub name: String,
    /// `wifi` or `ethernet`.
    pub kind: String,
    /// A cable is in / the adapter has a link.
    pub up: bool,
    /// The adapter's address (IPv4 first) once the network gave it one; empty until then.
    pub address: String,
}

/// The command that lists and sets outputs on wlroots compositors (gamescope doesn't have it;
/// then there is nothing to choose and the screen only shows the current mode).
const RANDR: &str = "wlr-randr";
const RANDR_TIMEOUT: Duration = Duration::from_secs(3);
/// Modes shown per output (the list is long on big monitors).
const MAX_MODES: usize = 12;

/// Parses `wlr-randr` output: an unindented line per output (name first), a `Modes:` list under
/// it with lines like `1920x1080 px, 60.000000 Hz (preferred, current)`.
pub fn parse_randr(text: &str) -> Vec<Output> {
    let mut outputs: Vec<Output> = Vec::new();
    let mut in_modes = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(char::is_whitespace) {
            let name = line.split_whitespace().next().unwrap_or_default();
            outputs.push(Output {
                name: name.to_string(),
                modes: Vec::new(),
            });
            in_modes = false;
            continue;
        }
        let t = line.trim();
        if t == "Modes:" {
            in_modes = true;
            continue;
        }
        if in_modes && let Some(out) = outputs.last_mut() {
            match mode_of(t) {
                Some(m) => out.modes.push(m),
                None => in_modes = false,
            }
        }
    }
    for o in &mut outputs {
        // Keep the current mode in the list even when it comes late in a long one.
        if o.modes.len() > MAX_MODES {
            if let Some(c) = o
                .modes
                .iter()
                .position(|m| m.current)
                .filter(|c| *c >= MAX_MODES)
            {
                o.modes.swap(MAX_MODES - 1, c);
            }
            o.modes.truncate(MAX_MODES);
        }
    }
    outputs.retain(|o| !o.modes.is_empty());
    outputs
}

/// `1920x1080 px, 60.000000 Hz (preferred, current)`.
fn mode_of(line: &str) -> Option<Mode> {
    let (size, rest) = line.split_once(" px, ")?;
    let (hz, flags) = rest.split_once(" Hz")?;
    let (w, h) = size.split_once('x')?;
    let ok = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let rate: f64 = hz.trim().parse().ok()?;
    if !ok(w) || !ok(h) {
        return None;
    }
    Some(Mode {
        label: format!("{w}x{h} at {} Hz", rate.round() as u32),
        arg: format!("{w}x{h}@{}", hz.trim()),
        current: flags.contains("current"),
    })
}

/// The outputs the compositor lists (empty when it can't say).
pub async fn outputs() -> Vec<Output> {
    let run = tokio::process::Command::new(RANDR)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    match tokio::time::timeout(RANDR_TIMEOUT, run).await {
        Ok(Ok(o)) if o.status.success() => parse_randr(&String::from_utf8_lossy(&o.stdout)),
        _ => Vec::new(),
    }
}

/// Whether `s` is safe to hand to `wlr-randr` as a value: output names and modes are plain
/// words, never options.
fn plain(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'@' | b':'))
}

/// Sets `output` to `mode` (`1920x1080@60.000000`); `false` when that didn't work.
pub async fn set_mode(output: &str, mode: &str) -> bool {
    if !plain(output) || !plain(mode) {
        return false;
    }
    let run = tokio::process::Command::new(RANDR)
        .args(["--output", output, "--mode", mode])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status();
    matches!(
        tokio::time::timeout(RANDR_TIMEOUT, run).await,
        Ok(Ok(s)) if s.success()
    )
}

/// The network adapters (not loopback), from `/sys/class/net`: ethernet and Wi-Fi, and whether
/// each has a link and an address (`addrs`: `(interface, address)`, IPv4 first, from
/// [`crate::debug::addresses_by_interface`]). Reading it contacts nothing.
pub fn links(sys_net: &Path, addrs: &[(String, String)]) -> Vec<NetLink> {
    let Ok(entries) = std::fs::read_dir(sys_net) else {
        return Vec::new();
    };
    let mut out: Vec<NetLink> = entries
        .flatten()
        .filter_map(|e| {
            let dir = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            // 1 = ARPHRD_ETHER: Ethernet and Wi-Fi; not loopback, tunnels or bridges' pseudo links.
            let ether = std::fs::read_to_string(dir.join("type"))
                .ok()
                .is_some_and(|t| t.trim() == "1");
            if !ether || dir.join("bridge").exists() || dir.join("tun_flags").exists() {
                return None;
            }
            // Virtual devices (containers, VPNs) live outside the hardware's bus.
            let hardware = std::fs::canonicalize(&dir)
                .ok()
                .is_some_and(|p| !p.to_string_lossy().contains("/virtual/"));
            if !hardware {
                return None;
            }
            let kind = if dir.join("wireless").exists() {
                "wifi"
            } else {
                "ethernet"
            };
            let up = std::fs::read_to_string(dir.join("operstate"))
                .ok()
                .is_some_and(|s| s.trim() == "up");
            let address = addrs
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, a)| a.clone())
                .unwrap_or_default();
            Some(NetLink {
                name,
                kind: kind.into(),
                up,
                address,
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RANDR_OUT: &str = "\
DP-1 \"Dell Inc. DELL U2720Q (DP-1)\"
  Make: Dell Inc.
  Enabled: yes
  Modes:
    3840x2160 px, 60.000000 Hz (preferred, current)
    2560x1440 px, 59.951000 Hz
    1920x1080 px, 60.000000 Hz
  Position: 0,0
  Transform: normal
HDMI-A-1 \"nothing plugged\"
  Enabled: no
  Modes:
";

    #[test]
    fn reads_wlr_randrs_list() {
        let o = parse_randr(RANDR_OUT);
        assert_eq!(o.len(), 1, "an output without modes isn't listed");
        assert_eq!(o[0].name, "DP-1");
        let labels: Vec<_> = o[0].modes.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "3840x2160 at 60 Hz",
                "2560x1440 at 60 Hz",
                "1920x1080 at 60 Hz"
            ]
        );
        assert_eq!(o[0].modes[1].arg, "2560x1440@59.951000");
        assert!(o[0].modes[0].current && !o[0].modes[1].current);
        assert!(parse_randr("").is_empty());
        assert!(parse_randr("garbage without structure").is_empty());
    }

    #[test]
    fn values_for_the_command_are_plain_words() {
        assert!(plain("DP-1") && plain("1920x1080@60.000000"));
        assert!(!plain("--help") && !plain("a b") && !plain("") && !plain("x;y"));
    }

    #[test]
    fn lists_hardware_adapters_with_their_state() {
        let t = tempfile::tempdir().unwrap();
        let mk = |name: &str, ty: &str, state: &str, wireless: bool| {
            let d = t.path().join(name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("type"), ty).unwrap();
            std::fs::write(d.join("operstate"), state).unwrap();
            if wireless {
                std::fs::create_dir_all(d.join("wireless")).unwrap();
            }
        };
        mk("lo", "772\n", "unknown\n", false);
        mk("enp3s0", "1\n", "up\n", false);
        mk("wlan0", "1\n", "down\n", true);
        let l = links(t.path(), &[("enp3s0".into(), "192.168.1.20".into())]);
        assert_eq!(
            l,
            [
                NetLink {
                    name: "enp3s0".into(),
                    kind: "ethernet".into(),
                    up: true,
                    address: "192.168.1.20".into(),
                },
                NetLink {
                    name: "wlan0".into(),
                    kind: "wifi".into(),
                    up: false,
                    address: String::new(),
                },
            ]
        );
        assert!(links(&t.path().join("none"), &[]).is_empty());
    }
}
