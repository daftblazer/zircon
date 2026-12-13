//! The motion strips (`ZIRCON_WALK_STRIP=1 tests/uiwalk OUT`): for a few fixed transitions the
//! clock is driven by hand (no sleeping) and eight evenly spaced in-between frames are pictured
//! into one PNG each, `OUT/strips/<name>.png`, so motion can be looked at: jumps, overlaps and
//! popping show up as frames that do not follow from their neighbours.

use std::time::{Duration, Instant};

use super::{SIZE, Session, render, scenarios};
use crate::motion;

/// Frames per strip, in two rows of four.
const FRAMES: u32 = 8;
const CELL: (u32, u32) = (480, 270);

/// What happens at a moment of a transition: a key, or a change of what the console reports.
#[derive(Clone, Copy)]
enum Act {
    Key(&'static str),
    Change(fn(&mut crate::app::App)),
}

/// One thing that happens `at_ms` into a transition.
struct Press {
    at_ms: u64,
    act: Act,
}

fn p(at_ms: u64, key: &'static str) -> Press {
    Press {
        at_ms,
        act: Act::Key(key),
    }
}

fn change(at_ms: u64, f: fn(&mut crate::app::App)) -> Press {
    Press {
        at_ms,
        act: Act::Change(f),
    }
}

/// Runs the transition `presses` from the state `s` is in: the picture before it, then the
/// frames inside `total_ms`, then the session is left at rest in the state it ended in. Returns
/// the strip's frames.
fn transition(
    s: &mut Session,
    show: bool,
    presses: &[Press],
    total_ms: u64,
) -> Vec<::image::RgbaImage> {
    let t0 = Instant::now().max(s.app.now) + Duration::from_millis(50);
    // The picture before: keyed values see the old state at this moment.
    s.app.now = t0;
    if show {
        let _ = render(s.app.walk_view(), SIZE);
    }
    let mut done = 0;
    let mut apply = |s: &mut Session, off: u64| {
        while done < presses.len() && presses[done].at_ms <= off {
            s.app.now = t0 + Duration::from_millis(presses[done].at_ms);
            match presses[done].act {
                Act::Key(k) => {
                    let _ = s.app.route(k, false);
                }
                Act::Change(f) => f(&mut s.app),
            }
            done += 1;
        }
    };
    apply(s, 0);
    // The first picture after the change starts its glides: it is not one of the frames.
    s.app.now = t0;
    if show {
        let _ = render(s.app.walk_view(), SIZE);
    }
    let mut frames = Vec::new();
    for i in 0..FRAMES {
        let off = total_ms * u64::from(i + 1) / u64::from(FRAMES + 1);
        apply(s, off);
        s.app.now = t0 + Duration::from_millis(off);
        // A strip that was not asked for still runs its presses (the state goes on from there).
        if show && let Some(img) = render(s.app.walk_view(), SIZE) {
            frames.push(img);
        }
    }
    // Whatever presses are left, then rest.
    apply(s, u64::MAX);
    s.app.now = t0 + Duration::from_millis(total_ms + 800);
    if show {
        let _ = render(s.app.walk_view(), SIZE);
    }
    frames
}

fn save_strip(frames: &[::image::RgbaImage], path: &std::path::Path) {
    let (cw, ch) = CELL;
    let (cols, rows) = (4u32, FRAMES.div_ceil(4));
    let gap = 6;
    let mut sheet = ::image::RgbaImage::from_pixel(
        cols * (cw + gap) + gap,
        rows * (ch + gap) + gap,
        ::image::Rgba([20, 20, 24, 255]),
    );
    for (i, f) in frames.iter().enumerate() {
        let small = ::image::imageops::resize(f, cw, ch, ::image::imageops::FilterType::Triangle);
        let (c, r) = (i as u32 % cols, i as u32 / cols);
        ::image::imageops::overlay(
            &mut sheet,
            &small,
            i64::from(gap + c * (cw + gap)),
            i64::from(gap + r * (ch + gap)),
        );
    }
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = sheet.save(path);
}

fn session_of(
    name: &str,
    work: &std::path::Path,
    n: usize,
    look: &(String, String),
    log: &std::path::Path,
) -> Session {
    let sc = scenarios()
        .into_iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no scenario {name}"));
    Session::start(&sc, work, n, look, log)
}

/// The strips to draw: `ZIRCON_STRIP_ONLY=a,b` names them, nothing set means all. The others
/// still run (the sessions go on from where they ended) but are not drawn or saved.
struct Strips {
    dir: std::path::PathBuf,
    only: Option<Vec<String>>,
    started: Instant,
    failed: i32,
}

impl Strips {
    fn wanted(&self, name: &str) -> bool {
        self.only
            .as_ref()
            .is_none_or(|o| o.iter().any(|n| n == name))
    }

    /// Whether any of the strips is wanted (a session that holds none of them is not started).
    fn any(&self, names: &[&str]) -> bool {
        names.iter().any(|n| self.wanted(n))
    }

    /// Runs one transition and, when it is wanted, saves its frames as `name`.
    fn strip(&mut self, s: &mut Session, name: &str, presses: &[Press], total_ms: u64) {
        let show = self.wanted(name);
        let frames = transition(s, show, presses, total_ms);
        if !show {
            return;
        }
        if frames.len() as u32 == FRAMES {
            save_strip(&frames, &self.dir.join(format!("{name}.png")));
            println!("strip: {name} ({:?})", self.started.elapsed());
        } else {
            println!("FAIL strip {name}: {} frames", frames.len());
            self.failed += 1;
        }
    }
}

/// Writes every strip into `out/strips`.
pub fn run(
    out: &std::path::Path,
    work: &std::path::Path,
    look: &(String, String),
    log: &std::path::Path,
) -> i32 {
    // The pictures show the way, not the end.
    motion::set_at_rest(false);
    let mut st = Strips {
        dir: out.join("strips"),
        only: std::env::var("ZIRCON_STRIP_ONLY")
            .ok()
            .map(|v| v.split(',').map(|n| n.trim().to_string()).collect()),
        started: Instant::now(),
        failed: 0,
    };
    // The Start menu, a dialog over the home screen; its focus; then Settings.
    if st.any(&[
        "dialog",
        "menu-focus",
        "menu-up",
        "menu-close",
        "menu-open-again",
        "menu-close-reopen",
        "settings-open",
        "settings-focus",
        "settings-page",
        "settings-page-back",
        "settings-to-display",
        "display-back",
        "settings-appearance",
        "settings-appearance-back",
    ]) {
        let mut s = session_of("empty", work, 1, look, log);
        st.strip(&mut s, "dialog", &[p(0, "start")], 420);
        st.strip(&mut s, "menu-focus", &[p(0, "down"), p(70, "down")], 420);
        // Back up to Settings and open it: a screen change (deeper: from the right).
        st.strip(&mut s, "menu-up", &[p(0, "up"), p(70, "up")], 300);
        // The menu leaves (B), and is asked for again halfway out.
        st.strip(&mut s, "menu-close", &[p(0, "back")], 300);
        st.strip(&mut s, "menu-open-again", &[p(0, "start")], 300);
        st.strip(
            &mut s,
            "menu-close-reopen",
            &[p(0, "back"), p(90, "start")],
            420,
        );
        st.strip(&mut s, "settings-open", &[p(0, "accept")], 420);
        println!("strip: settings state {}", s.app.state_key());
        st.strip(
            &mut s,
            "settings-focus",
            &[p(0, "down"), p(70, "down")],
            420,
        );
        // A page of Settings (the sidebar stays, the content changes), and back.
        st.strip(&mut s, "settings-page", &[p(0, "accept")], 420);
        println!("strip: page state {}", s.app.state_key());
        st.strip(&mut s, "settings-page-back", &[p(0, "back")], 420);
        for _ in 0..8 {
            if s.app.state_key().contains(":Display@") {
                break;
            }
            let _ = s.app.route("down", false);
            s.app.settle();
        }
        println!("strip: before display {}", s.app.state_key());
        st.strip(&mut s, "settings-to-display", &[p(0, "accept")], 420);
        st.strip(&mut s, "display-back", &[p(0, "back")], 420);
        // A page inside Settings itself (Appearance): the sidebar and the pane stay, the content
        // slides and fades.
        for _ in 0..8 {
            if s.app.state_key().contains(":Appearance@") {
                break;
            }
            let _ = s.app.route("down", false);
            s.app.settle();
        }
        st.strip(&mut s, "settings-appearance", &[p(0, "accept")], 420);
        st.strip(&mut s, "settings-appearance-back", &[p(0, "back")], 420);
        drop(s);
    }

    // A dialog inside a screen (the save manager's sheet): in, out, and asked again mid-exit.
    if st.any(&[
        "sheet-open",
        "dialog-close",
        "sheet-open-again",
        "dialog-close-reopen",
        "save-removed",
        "save-added",
    ]) {
        let mut s = session_of("saves", work, 4, look, log);
        for key in ["start", "down", "accept"] {
            s.press(key);
        }
        println!("strip: saves state {}", s.app.state_key());
        st.strip(&mut s, "sheet-open", &[p(0, "accept")], 420);
        st.strip(&mut s, "dialog-close", &[p(0, "back")], 420);
        st.strip(&mut s, "sheet-open-again", &[p(0, "accept")], 420);
        st.strip(
            &mut s,
            "dialog-close-reopen",
            &[p(0, "back"), p(90, "accept")],
            420,
        );
        st.strip(&mut s, "sheet-close", &[p(0, "back")], 300);
        // A save goes (deleted or moved) and comes back: the rows below glide, the new one fades in.
        st.strip(&mut s, "save-removed", &[change(0, remove_save)], 420);
        st.strip(&mut s, "save-added", &[change(0, restore_save)], 420);
        drop(s);
    }
    // A question over the game (the card picker) leaves.
    if st.any(&["picker-close"]) {
        let mut s = session_of("picker", work, 5, look, log);
        st.strip(
            &mut s,
            "picker-close",
            &[change(0, |a| {
                a.walk_ui(zircon_console::Ui::CardPickerClosed)
            })],
            420,
        );
        drop(s);
    }

    // The home screen with a disc: the pane leaves when the disc is pulled and arrives when it
    // goes back, the status pill changes its card, and a start hands over to the loading screen.
    if st.any(&[
        "disc-out",
        "disc-in",
        "pill-card-in",
        "pill-card-out",
        "game-start",
    ]) {
        let mut s = session_of("inserted", work, 6, look, log);
        st.strip(&mut s, "disc-out", &[change(0, |a| pull_disc(a))], 420);
        st.strip(&mut s, "disc-in", &[change(0, |a| put_disc(a))], 420);
        st.strip(&mut s, "pill-card-in", &[change(0, |a| card(a, true))], 420);
        st.strip(
            &mut s,
            "pill-card-out",
            &[change(0, |a| card(a, false))],
            420,
        );
        st.strip(&mut s, "game-start", &[p(0, "accept")], 700);
        drop(s);
    }

    // Drives in the "Format a drive" list: one is pulled and put back.
    if st.any(&["drive-removed", "drive-appears"]) {
        let mut s = session_of("format", work, 7, look, log);
        for key in ["start", "down", "accept", "right"] {
            s.press(key);
        }
        println!("strip: drives state {}", s.app.state_key());
        st.strip(&mut s, "drive-removed", &[change(0, remove_drive)], 420);
        st.strip(&mut s, "drive-appears", &[change(0, restore_drive)], 420);
        drop(s);
    }

    // In a game: the side panel, its Display page, the performance levels.
    if st.any(&[
        "dock-open",
        "dock-page",
        "dock-page-back",
        "dock-close",
        "perf-off-fps",
        "perf-fps-normal",
        "perf-normal-full",
    ]) {
        let mut s = session_of("dock", work, 3, look, log);
        s.app.dock.caps.gamescope = true;
        st.strip(&mut s, "dock-open", &[p(0, "combo")], 420);
        st.strip(&mut s, "dock-page", &[p(0, "accept")], 420);
        st.strip(&mut s, "dock-page-back", &[p(0, "back")], 420);
        st.strip(&mut s, "dock-close", &[p(0, "back")], 420);
        for level in 1..=3u8 {
            s.app.dock.settings.perf = level;
            let name =
                ["perf-off-fps", "perf-fps-normal", "perf-normal-full"][usize::from(level) - 1];
            st.strip(&mut s, name, &[], 420);
        }
        drop(s);
    }
    println!("strips in {}", st.dir.display());
    st.failed
}

/// The disc the strips took out of the drive.
static PULLED: std::sync::Mutex<Option<crate::state::Disc>> = std::sync::Mutex::new(None);

fn pull_disc(a: &mut crate::app::App) {
    *PULLED.lock().expect("pulled disc") = a.ctx.disc.take();
}

fn put_disc(a: &mut crate::app::App) {
    a.ctx.disc = PULLED.lock().expect("pulled disc").take();
}

fn card(a: &mut crate::app::App, present: bool) {
    a.ctx.card = if present {
        zircon_console::CardStatus::Card {
            name: "Card A".into(),
            free_bytes: 12_400_000_000,
        }
    } else {
        zircon_console::CardStatus::None
    };
}

static SAVE: std::sync::Mutex<Option<zircon_console::SaveInfo>> = std::sync::Mutex::new(None);
static DRIVE: std::sync::Mutex<Option<zircon_console::DriveInfo>> = std::sync::Mutex::new(None);

fn remove_save(a: &mut crate::app::App) {
    if let Some(p) = a.ctx.places.first_mut()
        && !p.saves.is_empty()
    {
        *SAVE.lock().expect("saved save") = Some(p.saves.remove(0));
    }
}

fn restore_save(a: &mut crate::app::App) {
    if let (Some(p), Some(s)) = (
        a.ctx.places.first_mut(),
        SAVE.lock().expect("saved save").take(),
    ) {
        p.saves.insert(0, s);
    }
}

fn remove_drive(a: &mut crate::app::App) {
    if !a.ctx.drives.is_empty() {
        *DRIVE.lock().expect("saved drive") = Some(a.ctx.drives.remove(0));
    }
}

fn restore_drive(a: &mut crate::app::App) {
    if let Some(d) = DRIVE.lock().expect("saved drive").take() {
        a.ctx.drives.insert(0, d);
    }
}
