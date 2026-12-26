//! The performance overlay's data (docs/ui-design.md, "Performance overlay"). Frame timing comes
//! from the message queue gamescope writes its frame statistics to; the system's load, heat and
//! memory from /proc and /sys. All of it is read off the UI thread by [`stream`], which sends a
//! [`Reading`] a few times a second; nothing here touches a file on the UI thread.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How many frame times the frame-time line shows.
pub const LINE_FRAMES: usize = 90;
/// How many it is handed (the line scrolls in from the right, so it needs some more).
pub const HISTORY: usize = 120;
/// The frame rate is the average over this long.
const FPS_WINDOW_S: f32 = 0.5;
/// The 1 % low is taken over this long.
const LOW_WINDOW_S: f32 = 5.0;
/// With no frame for this long the game is not drawing (a pause, a loading screen).
const STALE: Duration = Duration::from_millis(1500);
/// A thread at this load or more is "pinned" (docs/ui-design.md: 95 %).
pub const PINNED: f32 = 0.95;

/// Everything the overlay shows at one moment; a reading that could not be taken is `None` and is
/// simply not drawn.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reading {
    pub fps: Option<f32>,
    /// The frame rate of the slowest 1 % of frames over the last few seconds.
    pub low1: Option<f32>,
    /// The last frame's time in ms.
    pub frame_ms: Option<f32>,
    /// The last frame times in ms, oldest first (up to `HISTORY`), and how many there have been in
    /// all (the line scrolls by the difference between two readings).
    pub frames: Vec<f32>,
    pub seq: u64,
    pub cpu: Option<f32>,
    pub cpu_temp: Option<f32>,
    /// Each thread's load, 0 to 1.
    pub threads: Vec<f32>,
    pub gpu: Option<f32>,
    pub gpu_temp: Option<f32>,
    /// Video memory in use and in all, bytes; `None` where graphics use the system's memory.
    pub vram: Option<(u64, u64)>,
    /// Memory in use and in all, bytes.
    pub mem: Option<(u64, u64)>,
    /// The game's own share of the two; `None` when no game runs.
    pub game_vram: Option<u64>,
    pub game_mem: Option<u64>,
    /// The picture gamescope puts on the screen, and the one the game draws (when known).
    pub output: Option<(u32, u32)>,
    pub render: Option<(u32, u32)>,
}

impl Reading {
    /// The numbers the walker pictures (docs/ui-design.md's mockups: 60 fps, 16 threads, thread 6
    /// pinned).
    #[cfg(feature = "walk")]
    pub fn stand_in() -> Reading {
        let frames: Vec<f32> = (0..HISTORY)
            .map(|i| {
                let wobble = ((i * 37 % 11) as f32 - 5.0) * 0.28;
                if i == 90 { 11.0 } else { 16.6 + wobble }
            })
            .collect();
        Reading {
            fps: Some(60.0),
            low1: Some(54.0),
            frame_ms: Some(16.7),
            frames,
            seq: 1000,
            cpu: Some(0.34),
            cpu_temp: Some(61.0),
            threads: vec![
                0.22, 0.31, 0.18, 0.44, 0.27, 1.0, 0.36, 0.12, 0.25, 0.52, 0.19, 0.30, 0.41, 0.15,
                0.28, 0.23,
            ],
            gpu: Some(0.72),
            gpu_temp: Some(68.0),
            vram: Some((5_100_000_000, 12_000_000_000)),
            mem: Some((6_200_000_000, 16_000_000_000)),
            game_vram: Some(4_300_000_000),
            game_mem: Some(4_000_000_000),
            output: Some((3840, 2160)),
            render: Some((2560, 1440)),
        }
        .on_this_machine()
    }

    /// A handheld's chip has eight threads, and one memory for all.
    #[cfg(feature = "walk")]
    fn on_this_machine(mut self) -> Reading {
        if crate::handheld::dir().is_some() {
            self.threads.truncate(8);
            (self.vram, self.game_vram) = (None, None);
            (self.mem, self.game_mem) = (Some((1_900_000_000, 7_570_000_000)), Some(900_000_000));
        }
        self
    }

    /// The pinned threads (1-based numbers).
    pub fn pinned(&self) -> Vec<usize> {
        self.threads
            .iter()
            .enumerate()
            .filter(|(_, v)| **v >= PINNED)
            .map(|(i, _)| i + 1)
            .collect()
    }
}

// ---- frame timing from gamescope's message queue ----

/// One message of gamescope's frame statistics (its `mangoapp_msg_v1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameMsg {
    /// The game's frame time, when this message carries it.
    pub app_frametime_ns: Option<u64>,
    /// The time between frames on screen, when this message carries it.
    pub visible_frametime_ns: Option<u64>,
    pub output_w: u32,
    pub output_h: u32,
    pub refresh: u16,
}

/// What a message must hold at least: the layout up to and including `displayRefresh`.
const MSG_MIN: usize = 44;
const MSG_VERSION: u32 = 1;

fn le<const N: usize>(b: &[u8], at: usize) -> [u8; N] {
    let mut a = [0u8; N];
    a.copy_from_slice(&b[at..at + N]);
    a
}

/// Reads a message's body (what follows the queue's type word): `u32 version, u32 pid, u64
/// app_frametime_ns, u8 fsrUpscale, u8 fsrSharpness, u64 visible_frametime_ns, u64 latency_ns, u32
/// outputWidth, u32 outputHeight, u16 displayRefresh`, more after it (packed, little endian). A
/// short message or another version is not understood (`None`); longer ones are (new fields are
/// only ever added). A time of `u64::MAX` is "not in this message".
pub fn parse_message(body: &[u8]) -> Option<FrameMsg> {
    if body.len() < MSG_MIN || u32::from_le_bytes(le(body, 0)) != MSG_VERSION {
        return None;
    }
    let time = |at| {
        let v = u64::from_le_bytes(le(body, at));
        (v != u64::MAX).then_some(v)
    };
    Some(FrameMsg {
        app_frametime_ns: time(8),
        visible_frametime_ns: time(18),
        output_w: u32::from_le_bytes(le(body, 34)),
        output_h: u32::from_le_bytes(le(body, 38)),
        refresh: u16::from_le_bytes(le(body, 42)),
    })
}

/// The game's recent frame times.
#[derive(Debug, Default)]
pub struct Frames {
    /// Frame times in ms, oldest first (about `LOW_WINDOW_S` of them).
    times: VecDeque<f32>,
    last: Option<Instant>,
    count: u64,
}

impl Frames {
    pub fn push(&mut self, ms: f32, now: Instant) {
        self.times.push_back(ms);
        self.last = Some(now);
        self.count += 1;
        let mut total: f32 = self.times.iter().sum();
        while total > LOW_WINDOW_S * 1000.0 && self.times.len() > HISTORY {
            total -= self.times.pop_front().unwrap_or(0.0);
        }
    }

    fn fresh(&self, now: Instant) -> bool {
        self.last
            .is_some_and(|t| now.saturating_duration_since(t) < STALE)
    }

    /// The frame rate over the last half second.
    pub fn fps(&self, now: Instant) -> Option<f32> {
        if !self.fresh(now) {
            return None;
        }
        let (mut n, mut sum) = (0u32, 0.0f32);
        for t in self.times.iter().rev() {
            n += 1;
            sum += t;
            if sum >= FPS_WINDOW_S * 1000.0 {
                break;
            }
        }
        (sum > 0.0).then(|| n as f32 * 1000.0 / sum)
    }

    /// The frame rate of the slowest 1 % of the frames (at least one) of the last few seconds.
    pub fn low1(&self, now: Instant) -> Option<f32> {
        if !self.fresh(now) || self.times.is_empty() {
            return None;
        }
        let mut v: Vec<f32> = self.times.iter().copied().collect();
        v.sort_by(|a, b| b.total_cmp(a));
        let k = (v.len() / 100).max(1);
        let avg = v[..k].iter().sum::<f32>() / k as f32;
        (avg > 0.0).then(|| 1000.0 / avg)
    }

    pub fn last_ms(&self, now: Instant) -> Option<f32> {
        self.fresh(now)
            .then(|| self.times.back().copied())
            .flatten()
    }

    /// The last `HISTORY` frame times, oldest first.
    pub fn line(&self) -> Vec<f32> {
        let skip = self.times.len().saturating_sub(HISTORY);
        self.times.iter().skip(skip).copied().collect()
    }
}

/// gamescope's queue: opened the way gamescope opens it (`ftok("mangoapp", 65)`; the file does not
/// exist, so both sides get -1 and the same queue).
struct Queue {
    id: i32,
}

impl Queue {
    fn open() -> Option<Queue> {
        // SAFETY: plain system calls on a C string and integers.
        let id = unsafe {
            let key = libc::ftok(c"mangoapp".as_ptr(), 65);
            libc::msgget(key, 0o666 | libc::IPC_CREAT)
        };
        (id >= 0).then_some(Queue { id })
    }

    /// Takes every message waiting (any type), without blocking; `f` gets each body.
    fn drain(&self, mut f: impl FnMut(&[u8])) {
        #[repr(C)]
        struct Buf {
            mtype: libc::c_long,
            body: [u8; 1024],
        }
        let mut buf = Buf {
            mtype: 0,
            body: [0; 1024],
        };
        // A bounded number per call: a queue that is being filled faster than read must not
        // hold the sampler.
        for _ in 0..4096 {
            // SAFETY: `buf` is a `long` followed by `body`, which is the size given; MSG_NOERROR
            // cuts a longer message instead of failing.
            let n = unsafe {
                libc::msgrcv(
                    self.id,
                    (&raw mut buf).cast(),
                    buf.body.len(),
                    0,
                    libc::IPC_NOWAIT | libc::MSG_NOERROR,
                )
            };
            if n < 0 {
                break;
            }
            f(&buf.body[..(n as usize).min(buf.body.len())]);
        }
    }
}

// ---- the system ----

/// One CPU line of /proc/stat: the time busy and the time in all, in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuTimes {
    pub busy: u64,
    pub total: u64,
}

/// The times of the whole CPU (first) and of each thread, from /proc/stat's text.
pub fn parse_stat(text: &str) -> Vec<CpuTimes> {
    text.lines()
        .filter(|l| l.starts_with("cpu"))
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            it.next()?;
            let v: Vec<u64> = it.take(8).filter_map(|x| x.parse().ok()).collect();
            if v.len() < 4 {
                return None;
            }
            // user nice system idle iowait irq softirq steal
            let total: u64 = v.iter().sum();
            let idle = v[3] + v.get(4).copied().unwrap_or(0);
            Some(CpuTimes {
                busy: total.saturating_sub(idle),
                total,
            })
        })
        .collect()
}

/// The loads (0 to 1) between two readings, whole CPU first.
pub fn loads(prev: &[CpuTimes], now: &[CpuTimes]) -> Vec<f32> {
    prev.iter()
        .zip(now)
        .map(|(a, b)| {
            let total = b.total.saturating_sub(a.total);
            if total == 0 {
                0.0
            } else {
                (b.busy.saturating_sub(a.busy) as f32 / total as f32).clamp(0.0, 1.0)
            }
        })
        .collect()
}

/// `MemTotal` and `MemAvailable` (kB) from /proc/meminfo's text: (in use, in all) in bytes.
pub fn parse_meminfo(text: &str) -> Option<(u64, u64)> {
    let find = |name: &str| {
        text.lines().find_map(|l| {
            l.strip_prefix(name)?
                .trim_start_matches(':')
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
    };
    let (total, avail) = (find("MemTotal")?, find("MemAvailable")?);
    Some((total.saturating_sub(avail) * 1024, total * 1024))
}

fn read(path: impl AsRef<std::path::Path>) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn read_num<T: std::str::FromStr>(path: impl AsRef<std::path::Path>) -> Option<T> {
    read(path)?.trim().parse().ok()
}

/// Where the readings come from on this machine, found once.
#[derive(Debug, Default)]
struct Sources {
    cpu_temp: Vec<std::path::PathBuf>,
    /// The graphics card's device folder, when it keeps statistics (amdgpu).
    gpu: Option<std::path::PathBuf>,
    gpu_temp: Vec<std::path::PathBuf>,
}

impl Sources {
    fn find() -> Sources {
        let mut s = Sources::default();
        for e in std::fs::read_dir("/sys/class/hwmon")
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = read(e.path().join("name")).unwrap_or_default();
            if s.cpu_temp.is_empty() && matches!(name.trim(), "k10temp" | "coretemp" | "zenpower") {
                s.cpu_temp.push(e.path().join("temp1_input"));
            }
        }
        let mut cards: Vec<_> = std::fs::read_dir("/sys/class/drm")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                n.starts_with("card") && n[4..].chars().all(|c| c.is_ascii_digit())
            })
            .map(|e| e.path().join("device"))
            .collect();
        cards.sort();
        s.gpu = cards
            .into_iter()
            .find(|d| d.join("gpu_busy_percent").exists());
        if let Some(d) = &s.gpu {
            s.gpu_temp = std::fs::read_dir(d.join("hwmon"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path().join("temp1_input"))
                .find(|p| p.exists())
                .into_iter()
                .collect();
        }
        // A phone's chip has a sensor at every core instead; the hottest one counts.
        for e in std::fs::read_dir("/sys/class/thermal")
            .into_iter()
            .flatten()
            .flatten()
        {
            let kind = read(e.path().join("type")).unwrap_or_default();
            let sensor = e.path().join("temp");
            if kind.starts_with("gpuss") {
                s.gpu_temp.push(sensor);
            } else if kind.starts_with("cpu") && kind.trim().ends_with("-thermal") {
                s.cpu_temp.push(sensor);
            }
        }
        s
    }
}

/// The frame timing and the system together: what [`stream`] reads from.
pub struct Sampler {
    queue: Option<Queue>,
    sources: Sources,
    looker: crate::usage::Looker,
    frames: Frames,
    stat: Vec<CpuTimes>,
    loads: Vec<f32>,
    system: Reading,
    last_system: Option<Instant>,
    output: Option<(u32, u32)>,
    flushed: bool,
}

/// The system's numbers are read this often.
const SYSTEM_EVERY: Duration = Duration::from_millis(500);

impl Sampler {
    pub fn new() -> Sampler {
        Sampler {
            queue: Queue::open(),
            sources: Sources::find(),
            looker: crate::usage::Looker::default(),
            frames: Frames::default(),
            stat: Vec::new(),
            loads: Vec::new(),
            system: Reading::default(),
            last_system: None,
            output: None,
            flushed: false,
        }
    }

    /// Takes the frame messages waiting and, twice a second, the system's numbers.
    pub fn tick(&mut self, now: Instant) {
        if let Some(q) = &self.queue {
            let (frames, output) = (&mut self.frames, &mut self.output);
            let first = !self.flushed;
            q.drain(|body| {
                // What piled up before the first look is old news.
                if first {
                    return;
                }
                if let Some(m) = parse_message(body) {
                    if let Some(ns) = m.app_frametime_ns {
                        frames.push(ns as f32 / 1e6, now);
                    }
                    if m.output_w > 0 && m.output_h > 0 {
                        *output = Some((m.output_w, m.output_h));
                    }
                }
            });
            self.flushed = true;
        }
        if self
            .last_system
            .is_none_or(|t| now.saturating_duration_since(t) >= SYSTEM_EVERY)
        {
            self.last_system = Some(now);
            self.read_system(now);
        }
    }

    fn read_system(&mut self, now: Instant) {
        let stat = read("/proc/stat")
            .map(|t| parse_stat(&t))
            .unwrap_or_default();
        if !self.stat.is_empty() && self.stat.len() == stat.len() {
            self.loads = loads(&self.stat, &stat);
        }
        self.stat = stat;
        let milli = |p: &[std::path::PathBuf]| {
            p.iter()
                .filter_map(read_num::<f32>)
                .reduce(f32::max)
                .map(|v| v / 1000.0)
        };
        let usage = self.looker.look(now);
        let s = &mut self.system;
        s.cpu = self.loads.first().copied();
        s.threads = self.loads.iter().skip(1).copied().collect();
        s.cpu_temp = milli(&self.sources.cpu_temp);
        s.mem = read("/proc/meminfo").and_then(|t| parse_meminfo(&t));
        if let Some(d) = &self.sources.gpu {
            s.gpu = read_num::<f32>(d.join("gpu_busy_percent")).map(|v| v / 100.0);
            s.vram = read_num::<u64>(d.join("mem_info_vram_used"))
                .zip(read_num::<u64>(d.join("mem_info_vram_total")));
        } else {
            s.gpu = usage.gpu;
        }
        s.game_mem = usage.game_mem;
        s.game_vram = usage.game_vram;
        s.gpu_temp = milli(&self.sources.gpu_temp);
    }

    pub fn reading(&self, now: Instant) -> Reading {
        Reading {
            fps: self.frames.fps(now),
            low1: self.frames.low1(now),
            frame_ms: self.frames.last_ms(now),
            frames: self.frames.line(),
            seq: self.frames.count,
            output: self.output,
            render: focused_window_size(),
            ..self.system.clone()
        }
    }
}

impl Default for Sampler {
    fn default() -> Self {
        Sampler::new()
    }
}

/// The size of the focused game window on gamescope's X display: the picture the game draws,
/// before gamescope scales it (`GAMESCOPE_FOCUSED_WINDOW` on the root window names it).
fn focused_window_size() -> Option<(u32, u32)> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt};
    use x11rb::rust_connection::RustConnection;

    thread_local! {
        static CONN: std::cell::RefCell<Option<(RustConnection, u32)>> = const { std::cell::RefCell::new(None) };
    }
    CONN.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_none() {
            let (conn, screen) = RustConnection::connect(None).ok()?;
            let root = conn.setup().roots[screen].root;
            *c = Some((conn, root));
        }
        let (conn, root) = c.as_ref()?;
        let atom = conn
            .intern_atom(true, b"GAMESCOPE_FOCUSED_WINDOW")
            .ok()?
            .reply()
            .ok()?
            .atom;
        if atom == 0 {
            return None;
        }
        let prop = conn
            .get_property(false, *root, atom, AtomEnum::CARDINAL, 0, 1)
            .ok()?
            .reply()
            .ok()?;
        let win = prop.value32()?.next()?;
        let g = conn.get_geometry(win).ok()?.reply().ok()?;
        (g.width > 0 && g.height > 0).then_some((u32::from(g.width), u32::from(g.height)))
    })
}

/// The readings as messages, while this subscription is live: the frame queue is taken every
/// 100 ms, a reading goes out every 250 ms.
pub fn stream() -> impl iced::futures::Stream<Item = crate::app::Message> {
    use iced::futures::SinkExt;
    iced::stream::channel(8, async |mut out| {
        let mut sampler = Sampler::new();
        let mut n = 0u32;
        loop {
            tokio::time::sleep(Duration::from_millis(100)).await;
            // File and queue reads happen off the UI thread (and off the async threads).
            let Ok((s, reading)) = tokio::task::spawn_blocking(move || {
                let now = Instant::now();
                sampler.tick(now);
                let r = (n % 5 == 4).then(|| sampler.reading(now));
                (sampler, r)
            })
            .await
            else {
                break;
            };
            sampler = s;
            n = n.wrapping_add(1);
            if let Some(r) = reading
                && out
                    .send(crate::app::Message::Perf(Box::new(r)))
                    .await
                    .is_err()
            {
                break;
            }
        }
    })
}

// ---- how the picture line says things ----

/// "4K", "1440p", "1080p" ... for a picture of this height; odd sizes in full.
pub fn size_name(w: u32, h: u32) -> String {
    match h {
        2160 if w == 3840 => "4K".into(),
        h @ (1440 | 1080 | 900 | 800 | 720 | 540 | 480 | 360)
            if w * 9 == h * 16 || w * 10 == h * 16 =>
        {
            format!("{h}p")
        }
        _ => format!("{w}\u{d7}{h}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A message as gamescope sends it (91 bytes after the type word): 60 fps, 1280 x 720.
    fn sample() -> Vec<u8> {
        let mut b = Vec::new();
        b.extend(1u32.to_le_bytes()); // version
        b.extend(4242u32.to_le_bytes()); // pid
        b.extend(16_326_036u64.to_le_bytes()); // app_frametime_ns
        b.extend([0u8, 2]); // fsrUpscale, fsrSharpness
        b.extend(u64::MAX.to_le_bytes()); // visible_frametime_ns: not in this one
        b.extend(0u64.to_le_bytes()); // latency_ns
        b.extend(1280u32.to_le_bytes());
        b.extend(720u32.to_le_bytes());
        b.extend(60u16.to_le_bytes());
        b.push(0); // bitfield
        let mut name = b"game".to_vec();
        name.resize(40, 0);
        b.extend(name);
        b.extend([0u8, 0]); // upscaler, wantedUpscaler
        b.extend(60_000u32.to_le_bytes()); // scanoutRefreshmHz
        b
    }

    #[test]
    fn the_sample_message_is_91_bytes_and_parses() {
        let b = sample();
        assert_eq!(b.len(), 91);
        let m = parse_message(&b).unwrap();
        assert_eq!(m.app_frametime_ns, Some(16_326_036));
        assert_eq!(m.visible_frametime_ns, None);
        assert_eq!((m.output_w, m.output_h, m.refresh), (1280, 720, 60));
    }

    #[test]
    fn short_unknown_and_long_messages() {
        let b = sample();
        assert_eq!(parse_message(&b[..43]), None);
        assert_eq!(parse_message(&[]), None);
        let mut v2 = b.clone();
        v2[0] = 2;
        assert_eq!(parse_message(&v2), None);
        // A newer gamescope adds fields at the end.
        let mut long = b.clone();
        long.extend([7u8; 30]);
        assert_eq!(parse_message(&long), parse_message(&b));
        // The visible frame time message.
        let mut vis = b;
        vis[8..16].copy_from_slice(&u64::MAX.to_le_bytes());
        vis[18..26].copy_from_slice(&16_000_000u64.to_le_bytes());
        let m = parse_message(&vis).unwrap();
        assert_eq!(
            (m.app_frametime_ns, m.visible_frametime_ns),
            (None, Some(16_000_000))
        );
    }

    #[test]
    fn fps_is_the_average_over_half_a_second() {
        let now = Instant::now();
        let mut f = Frames::default();
        for _ in 0..120 {
            f.push(16.667, now);
        }
        let fps = f.fps(now).unwrap();
        assert!((fps - 60.0).abs() < 0.5, "{fps}");
        assert!((f.last_ms(now).unwrap() - 16.667).abs() < 1e-3);
        // No frames for a while: no number.
        assert_eq!(f.fps(now + Duration::from_secs(3)), None);
        assert_eq!(Frames::default().fps(now), None);
    }

    #[test]
    fn one_percent_low_is_the_slowest_hundredth() {
        let now = Instant::now();
        let mut f = Frames::default();
        for i in 0..300 {
            // Three slow frames of 50 ms among 297 of 10 ms.
            f.push(if i % 100 == 50 { 50.0 } else { 10.0 }, now);
        }
        // 300 frames: 1 % is 3 frames, all slow: 20 fps.
        let low = f.low1(now).unwrap();
        assert!((low - 20.0).abs() < 0.01, "{low}");
        assert_eq!(f.line().len(), HISTORY);
        assert_eq!(f.count, 300);
    }

    #[test]
    fn proc_stat_deltas_are_per_thread_loads() {
        let a = "cpu  100 0 100 800 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0\nintr 1\n";
        let b = "cpu  180 0 180 840 0 0 0 0\ncpu0 100 0 100 400 0 0 0 0\ncpu1 100 0 100 500 0 0 0 0\nintr 2\n";
        let (pa, pb) = (parse_stat(a), parse_stat(b));
        assert_eq!(pa.len(), 3);
        let l = loads(&pa, &pb);
        assert!((l[0] - 0.8).abs() < 1e-4);
        // Thread 1 was busy the whole time: pinned.
        assert!((l[1] - 1.0).abs() < 1e-4);
        assert!((l[2] - 0.5).abs() < 1e-4);
        let r = Reading {
            threads: l[1..].to_vec(),
            ..Reading::default()
        };
        assert_eq!(r.pinned(), vec![1]);
        // 95 % is pinned, 94 % is not.
        let r = Reading {
            threads: vec![0.95, 0.94],
            ..Reading::default()
        };
        assert_eq!(r.pinned(), vec![1]);
    }

    #[test]
    fn memory_in_use_is_total_minus_available() {
        let t = "MemTotal:       16000000 kB\nMemFree: 1 kB\nMemAvailable:   10000000 kB\n";
        assert_eq!(
            parse_meminfo(t),
            Some((6_000_000 * 1024, 16_000_000 * 1024))
        );
        assert_eq!(parse_meminfo("nothing"), None);
    }

    #[test]
    fn sizes_are_named_the_way_the_picture_line_says() {
        assert_eq!(size_name(3840, 2160), "4K");
        assert_eq!(size_name(2560, 1440), "1440p");
        assert_eq!(size_name(1280, 800), "800p");
        assert_eq!(size_name(1000, 777), "1000\u{d7}777");
    }
}
