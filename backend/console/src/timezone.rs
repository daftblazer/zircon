//! The console's time zone: the ones Settings and the first-boot screens offer, and asking the
//! system to use one. The clock itself is right by itself (the hardware's, set over a network when
//! there is one); without a zone it shows UTC. Nothing looks up where the console is.

use std::path::Path;

/// One zone to choose: its tz database name and what the player reads.
pub struct Zone {
    pub id: &'static str,
    pub name: &'static str,
}

/// A part of the world and its zones, west to east.
pub struct Region {
    pub name: &'static str,
    pub zones: &'static [Zone],
}

const fn z(id: &'static str, name: &'static str) -> Zone {
    Zone { id, name }
}

pub const UTC: &str = "Etc/UTC";

/// Each region is one page of Settings.
pub const REGIONS: &[Region] = &[
    Region {
        name: "US and Canada",
        zones: &[
            z("America/New_York", "Eastern (New York, Toronto)"),
            z("America/Chicago", "Central (Chicago, Winnipeg)"),
            z("America/Denver", "Mountain (Denver, Edmonton)"),
            z("America/Phoenix", "Arizona (Phoenix)"),
            z("America/Los_Angeles", "Pacific (Los Angeles)"),
            z("America/Anchorage", "Alaska (Anchorage)"),
            z("Pacific/Honolulu", "Hawaii (Honolulu)"),
            z("America/Regina", "Saskatchewan (Regina)"),
            z("America/Halifax", "Atlantic (Halifax)"),
            z("America/St_Johns", "Newfoundland (St. John's)"),
        ],
    },
    Region {
        name: "Latin America",
        zones: &[
            z("America/Tijuana", "Tijuana"),
            z("America/Mexico_City", "Mexico City"),
            z("America/Bogota", "Bogot\u{e1}, Lima"),
            z("America/Caracas", "Caracas"),
            z("America/Puerto_Rico", "San Juan"),
            z("America/La_Paz", "La Paz"),
            z("America/Santiago", "Santiago"),
            z("America/Sao_Paulo", "S\u{e3}o Paulo"),
            z("America/Argentina/Buenos_Aires", "Buenos Aires"),
        ],
    },
    Region {
        name: "Europe",
        zones: &[
            z("Atlantic/Reykjavik", "Reykjavik"),
            z("Europe/London", "London"),
            z("Europe/Dublin", "Dublin"),
            z("Europe/Lisbon", "Lisbon"),
            z("Europe/Paris", "Paris, Madrid, Brussels"),
            z("Europe/Berlin", "Berlin, Rome, Stockholm"),
            z("Europe/Warsaw", "Warsaw, Prague, Budapest"),
            z("Europe/Athens", "Athens, Bucharest"),
            z("Europe/Kyiv", "Kyiv, Helsinki"),
            z("Europe/Moscow", "Moscow"),
        ],
    },
    Region {
        name: "Africa and Middle East",
        zones: &[
            z("Africa/Casablanca", "Casablanca"),
            z("Africa/Lagos", "Lagos"),
            z("Africa/Cairo", "Cairo"),
            z("Africa/Johannesburg", "Johannesburg"),
            z("Asia/Jerusalem", "Jerusalem"),
            z("Europe/Istanbul", "Istanbul"),
            z("Africa/Nairobi", "Nairobi"),
            z("Asia/Riyadh", "Riyadh"),
            z("Asia/Tehran", "Tehran"),
            z("Asia/Dubai", "Dubai"),
        ],
    },
    Region {
        name: "Asia",
        zones: &[
            z("Asia/Karachi", "Karachi"),
            z("Asia/Kolkata", "India (Kolkata)"),
            z("Asia/Dhaka", "Dhaka"),
            z("Asia/Bangkok", "Bangkok, Hanoi"),
            z("Asia/Jakarta", "Jakarta"),
            z("Asia/Shanghai", "Beijing, Hong Kong, Taipei"),
            z("Asia/Singapore", "Singapore, Kuala Lumpur"),
            z("Asia/Manila", "Manila"),
            z("Asia/Seoul", "Seoul"),
            z("Asia/Tokyo", "Tokyo"),
        ],
    },
    Region {
        name: "Australia and Pacific",
        zones: &[
            z("Australia/Perth", "Perth"),
            z("Australia/Darwin", "Darwin"),
            z("Australia/Adelaide", "Adelaide"),
            z("Australia/Brisbane", "Brisbane"),
            z("Australia/Sydney", "Sydney, Melbourne"),
            z("Pacific/Guam", "Guam"),
            z("Pacific/Auckland", "Auckland"),
        ],
    },
    Region {
        name: "Other",
        zones: &[z(UTC, "UTC")],
    },
];

/// Every zone, in the order of the regions.
pub fn all() -> impl Iterator<Item = &'static Zone> {
    REGIONS.iter().flat_map(|r| r.zones)
}

pub fn is_known(id: &str) -> bool {
    all().any(|z| z.id == id)
}

/// What the player reads for a zone; one that isn't offered (set by hand) keeps its own name.
pub fn name(id: &str) -> &str {
    all().find(|z| z.id == id).map_or(id, |z| z.name)
}

/// The zone `/etc/localtime` points at; UTC when there is none.
pub fn current(localtime: &Path) -> String {
    std::fs::read_link(localtime)
        .ok()
        .and_then(|p| {
            let p = p.to_string_lossy().into_owned();
            p.split_once("zoneinfo/").map(|(_, id)| id.to_string())
        })
        .map(|id| {
            if matches!(id.as_str(), "UTC" | "Etc/UCT" | "Universal") {
                UTC.into()
            } else {
                id
            }
        })
        .unwrap_or_else(|| UTC.into())
}

/// Has the system use the zone (polkit lets the console user: `50-zircon.rules`).
pub async fn set(id: &str) -> Result<(), String> {
    let out = tokio::process::Command::new("timedatectl")
        .args(["--no-ask-password", "set-timezone", id])
        .output()
        .await
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_zone_exists_once() {
        let mut ids: Vec<_> = all().map(|z| z.id).collect();
        let n = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), n);
        let db = Path::new("/usr/share/zoneinfo");
        if db.is_dir() {
            for z in all() {
                assert!(db.join(z.id).is_file(), "{}", z.id);
            }
        }
    }

    #[test]
    fn the_current_zone_is_read_from_the_link() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("localtime");
        assert_eq!(current(&link), UTC);
        std::os::unix::fs::symlink("../usr/share/zoneinfo/America/Chicago", &link).unwrap();
        assert_eq!(current(&link), "America/Chicago");
        assert_eq!(name("America/Chicago"), "Central (Chicago, Winnipeg)");
        assert_eq!(name("Asia/Kabul"), "Asia/Kabul");
    }
}
