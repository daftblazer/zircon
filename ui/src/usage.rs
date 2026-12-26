//! What the game itself uses, apart from the system: memory, graphics memory and, where the
//! graphics driver keeps no load of its own, the graphics load. Read from /proc: each process's
//! `status`, and the `fdinfo` of its open graphics devices (the kernel's drm-usage-stats).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Which files are graphics devices is looked up this often; what they say, at every look.
const LOOK_AGAIN: Duration = Duration::from_secs(3);

/// One graphics client, as an `fdinfo` file tells it. Bytes and nanoseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Client {
    pub id: u64,
    /// The card's own memory; `None` where graphics share the system's memory.
    pub vram: Option<u64>,
    /// Graphics memory that is the system's memory, and how much of it other clients see too.
    pub system: u64,
    pub shared: u64,
    pub busy_ns: Option<u64>,
}

/// An `fdinfo` file's text; `None` when it is not a graphics client.
pub fn parse_fdinfo(text: &str) -> Option<Client> {
    let mut c = Client::default();
    let mut known = false;
    for l in text.lines() {
        let Some((key, value)) = l.split_once(':') else {
            continue;
        };
        let mut words = value.split_whitespace();
        let Some(n) = words.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        let n = n * match words.next() {
            Some("KiB") => 1 << 10,
            Some("MiB") => 1 << 20,
            _ => 1,
        };
        match key {
            "drm-client-id" => (c.id, known) = (n, true),
            "drm-resident-vram" => c.vram = Some(n),
            "drm-resident-gtt" | "drm-resident-memory" => c.system = n,
            "drm-shared-gtt" | "drm-shared-memory" => c.shared = n,
            "drm-engine-gpu" => c.busy_ns = Some(n),
            _ => {}
        }
    }
    known.then_some(c)
}

/// A process's own memory from /proc/PID/status: what the system can't take back. File pages are
/// left out, as `MemAvailable` leaves them out.
pub fn parse_status(text: &str) -> u64 {
    text.lines()
        .filter_map(|l| {
            let v = l
                .strip_prefix("RssAnon:")
                .or_else(|| l.strip_prefix("RssShmem:"))?;
            v.split_whitespace().next()?.parse::<u64>().ok()
        })
        .sum::<u64>()
        * 1024
}

/// The name and parent in /proc/PID/stat (the name may hold spaces and brackets).
pub fn parse_parent(text: &str) -> Option<(&str, u32)> {
    let (open, close) = (text.find('(')?, text.rfind(')')?);
    let name = text.get(open + 1..close)?;
    let parent = text[close + 1..].split_whitespace().nth(1)?.parse().ok()?;
    Some((name, parent))
}

/// The game's processes: all that descends from the interface, and, as programs that lost their
/// parent go to gamescope's reaper, all that descends from that; never the interface itself.
pub fn game_of(procs: &HashMap<u32, (String, u32)>, me: u32) -> HashSet<u32> {
    let mut roots = vec![me];
    if let Some((_, parent)) = procs.get(&me)
        && procs
            .get(parent)
            .is_some_and(|p| p.0.starts_with("gamescoperea"))
    {
        roots.push(*parent);
    }
    let mut game: HashSet<u32> = HashSet::new();
    loop {
        let more: Vec<u32> = procs
            .iter()
            .filter(|(pid, (_, parent))| {
                !roots.contains(pid)
                    && !game.contains(pid)
                    && (roots.contains(parent) || game.contains(parent))
            })
            .map(|(pid, _)| *pid)
            .collect();
        if more.is_empty() {
            return game;
        }
        game.extend(more);
    }
}

/// What one look found.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Usage {
    /// The game's memory, its graphics' share of the system's memory included; `None`: no game.
    pub game_mem: Option<u64>,
    pub game_vram: Option<u64>,
    /// All graphics memory where it is the system's memory.
    pub shared_vram: Option<u64>,
    /// The graphics load, 0 to 1, where the clients tell their time.
    pub gpu: Option<f32>,
}

#[derive(Debug, Default)]
pub struct Looker {
    files: Vec<(u32, PathBuf)>,
    pids: HashSet<u32>,
    found: Option<Instant>,
    busy: HashMap<u64, u64>,
    at: Option<Instant>,
}

impl Looker {
    pub fn look(&mut self, now: Instant) -> Usage {
        let mut procs = HashMap::new();
        for e in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            let stat = std::fs::read(e.path().join("stat")).unwrap_or_default();
            if let Some((name, parent)) = parse_parent(&String::from_utf8_lossy(&stat)) {
                procs.insert(pid, (name.to_string(), parent));
            }
        }
        let game = game_of(&procs, std::process::id());
        let new = game.iter().any(|p| !self.pids.contains(p));
        if new
            || self
                .found
                .is_none_or(|t| now.duration_since(t) >= LOOK_AGAIN)
        {
            self.files = procs.keys().flat_map(|p| graphics_files(*p)).collect();
            self.pids = procs.keys().copied().collect();
            self.found = Some(now);
        }
        // One client can be open in several files and processes; it counts once, as the game's
        // when one of them is.
        let mut clients: BTreeMap<u64, (bool, Client)> = BTreeMap::new();
        for (pid, f) in &self.files {
            let Some(c) = std::fs::read_to_string(f)
                .ok()
                .and_then(|t| parse_fdinfo(&t))
            else {
                continue;
            };
            clients.entry(c.id).or_insert((false, c)).0 |= game.contains(pid);
        }
        let own: u64 = game
            .iter()
            .filter_map(|p| std::fs::read_to_string(format!("/proc/{p}/status")).ok())
            .map(|t| parse_status(&t))
            .sum();
        let passed = self.at.map(|t| now.duration_since(t).as_nanos() as u64);
        let u = sum(
            &clients,
            (!game.is_empty()).then_some(own),
            &self.busy,
            passed,
        );
        self.busy = clients
            .values()
            .filter_map(|(_, c)| Some((c.id, c.busy_ns?)))
            .collect();
        self.at = Some(now);
        u
    }
}

/// Puts a look together: `own` is the game's memory without graphics, `before` each client's
/// graphics time `passed` nanoseconds ago.
fn sum(
    clients: &BTreeMap<u64, (bool, Client)>,
    own: Option<u64>,
    before: &HashMap<u64, u64>,
    passed: Option<u64>,
) -> Usage {
    let all = || clients.values().map(|(_, c)| c);
    let games = || clients.values().filter(|(g, _)| *g).map(|(_, c)| c);
    let card = all().any(|c| c.vram.is_some());
    let timed = all().any(|c| c.busy_ns.is_some());
    Usage {
        game_mem: own.map(|m| m + games().map(|c| c.system).sum::<u64>()),
        game_vram: own.filter(|_| !clients.is_empty()).map(|_| {
            games()
                .map(|c| if card { c.vram.unwrap_or(0) } else { c.system })
                .sum()
        }),
        // What clients share is there once.
        shared_vram: (!card && !clients.is_empty()).then(|| {
            all()
                .map(|c| c.system.saturating_sub(c.shared))
                .sum::<u64>()
                + all().map(|c| c.shared).max().unwrap_or(0)
        }),
        gpu: passed.filter(|p| timed && *p > 0).map(|p| {
            let busy: u64 = all()
                .filter_map(|c| Some(c.busy_ns?.saturating_sub(*before.get(&c.id)?)))
                .sum();
            (busy as f32 / p as f32).min(1.0)
        }),
    }
}

fn graphics_files(pid: u32) -> Vec<(u32, PathBuf)> {
    std::fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| std::fs::read_link(e.path()).is_ok_and(|t| t.starts_with("/dev/dri")))
        .map(|e| {
            (
                pid,
                PathBuf::from(format!("/proc/{pid}/fdinfo")).join(e.file_name()),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fdinfo_of_both_kinds_of_graphics() {
        let own = "pos:\t0\ndrm-driver:\tamdgpu\ndrm-client-id:\t355\ndrm-resident-gtt:\t2 MiB\ndrm-resident-vram:\t12 KiB\n";
        let c = parse_fdinfo(own).unwrap();
        assert_eq!((c.id, c.vram, c.system), (355, Some(12 << 10), 2 << 20));
        let shared = "drm-driver:\tmsm\ndrm-client-id:\t16\ndrm-engine-gpu:\t140 ns\ndrm-shared-memory:\t4 KiB\ndrm-resident-memory:\t8 KiB\n";
        let c = parse_fdinfo(shared).unwrap();
        assert_eq!(
            (c.vram, c.system, c.shared, c.busy_ns),
            (None, 8192, 4096, Some(140))
        );
        assert_eq!(parse_fdinfo("pos:\t0\nflags:\t02\n"), None);
    }

    #[test]
    fn a_process_and_its_parent() {
        assert_eq!(parse_parent("12 (a (b) c) S 7 12 12"), Some(("a (b) c", 7)));
        assert_eq!(
            parse_status("RssAnon:\t 10 kB\nRssFile:\t 99 kB\nRssShmem:\t 2 kB\n"),
            12 * 1024
        );
    }

    #[test]
    fn the_game_is_what_runs_under_the_interface_and_the_reaper() {
        let p = |n: &str, parent| (n.to_string(), parent);
        let procs = HashMap::from([
            (1, p("init", 0)),
            (5, p("gamescope", 1)),
            (6, p("gamescopereaper", 5)),
            (7, p("zircon-ui", 6)),
            (8, p("game", 7)),
            (9, p("helper", 8)),
            (10, p("wineserver", 6)),
            (11, p("Xwayland", 1)),
        ]);
        assert_eq!(game_of(&procs, 7), HashSet::from([8, 9, 10]));
    }

    #[test]
    fn game_and_all_together() {
        let c = |id, system, shared, busy| Client {
            id,
            vram: None,
            system,
            shared,
            busy_ns: Some(busy),
        };
        let clients = BTreeMap::from([
            (1, (true, c(1, 500, 30, 900))),
            (2, (false, c(2, 120, 100, 200))),
        ]);
        let u = sum(
            &clients,
            Some(1000),
            &HashMap::from([(1, 400), (2, 100)]),
            Some(1000),
        );
        assert_eq!(u.game_mem, Some(1500));
        assert_eq!(u.game_vram, Some(500));
        assert_eq!(u.shared_vram, Some(470 + 20 + 100));
        assert_eq!(u.gpu, Some(0.6));
        assert_eq!(sum(&clients, None, &HashMap::new(), None).game_mem, None);
    }
}
