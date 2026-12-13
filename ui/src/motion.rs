//! The animation core. Every moving thing in the UI is a time-based value that retargets from
//! where it is (it never jumps and never waits), eased with one of a few curves
//! (docs/ui-design.md, "Motion").
//!
//! Two ways to use it. [`Tween`] is a value a screen keeps in its own state. The keyed functions
//! ([`track`], [`enter`], [`track_n`]) are for `view()`, which is a function of the frame's time:
//! the first sight of a key snaps to the target, a later change of the target glides from the
//! value shown at that moment. A key that was not drawn in the previous pass of its window counts
//! as new again (a pane that closed and opens anew plays its entrance again).
//!
//! The walker takes its pictures at rest: with [`set_at_rest`] every value is its target.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

static AT_REST: AtomicBool = AtomicBool::new(false);

/// The walker's pictures show every glide at its target (the walker's clock is not the real one).
/// The motion strips turn it off again to look at the way there.
#[cfg(feature = "walk")]
pub fn set_at_rest(on: bool) {
    AT_REST.store(on, Ordering::Relaxed);
}

pub fn at_rest() -> bool {
    AT_REST.load(Ordering::Relaxed)
}

/// The curves docs/ui-design.md names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Ease {
    #[default]
    OutCubic,
    InCubic,
    InOutSine,
}

impl Ease {
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Ease::OutCubic => ease_out_cubic(t),
            Ease::InCubic => t * t * t,
            Ease::InOutSine => ease_in_out_sine(t),
        }
    }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

pub fn ease_in_out_sine(t: f32) -> f32 {
    0.5 - 0.5 * (std::f32::consts::PI * t).cos()
}

/// Linear blend.
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Durations in milliseconds (docs/ui-design.md, "Motion").
pub const FOCUS_MS: f32 = 140.0;
pub const PANE_IN_MS: f32 = 200.0;
pub const PANE_OUT_MS: f32 = 140.0;
pub const SCREEN_MS: f32 = 200.0;
pub const VALUE_MS: f32 = 220.0;
pub const MORPH_MS: f32 = 260.0;

/// A value that glides to its target in `ms` milliseconds from when it was set. Setting a new
/// target mid-flight starts from the value shown at that moment.
#[derive(Debug, Clone, Copy)]
pub struct Tween {
    from: f32,
    to: f32,
    at: Option<Instant>,
    ms: f32,
    ease: Ease,
}

impl Tween {
    pub fn new(v: f32, ms: f32) -> Tween {
        Tween {
            from: v,
            to: v,
            at: None,
            ms,
            ease: Ease::OutCubic,
        }
    }

    pub fn target(&self) -> f32 {
        self.to
    }

    pub fn value(&self, now: Instant) -> f32 {
        match self.at {
            Some(_) if at_rest() => self.to,
            Some(at) => {
                let t =
                    (now.saturating_duration_since(at).as_secs_f32() * 1000.0 / self.ms).min(1.0);
                lerp(self.from, self.to, self.ease.apply(t))
            }
            None => self.to,
        }
    }

    pub fn set(&mut self, to: f32, now: Instant) {
        self.set_with(to, now, self.ms, self.ease);
    }

    /// Retargets with its own duration and curve (a pane leaves faster than it arrives).
    pub fn set_with(&mut self, to: f32, now: Instant, ms: f32, ease: Ease) {
        if (to - self.to).abs() > f32::EPSILON {
            self.from = self.value(now);
            self.to = to;
            self.at = Some(now);
            self.ms = ms;
            self.ease = ease;
        }
    }

    /// Puts the value at `v` at once.
    pub fn snap(&mut self, v: f32) {
        self.from = v;
        self.to = v;
        self.at = None;
    }

    /// Whether the value is still on its way.
    pub fn running(&self, now: Instant) -> bool {
        !at_rest()
            && self.at.is_some_and(|at| {
                now.saturating_duration_since(at).as_secs_f32() * 1000.0 < self.ms
            })
    }
}

/// A piece of content that cross-fades when its identity changes (the status pill's card, its
/// clock): the new value arrives while the previous one leaves. `key` tells the identity (a card's
/// name); `val` is what is drawn for it and may change without a fade (its free space).
pub struct Swap<K, V> {
    key: K,
    cur: V,
    prev: Option<V>,
    at: Option<Instant>,
}

impl<K: PartialEq, V: Clone> Swap<K, V> {
    pub fn new(key: K, val: V) -> Self {
        Swap {
            key,
            cur: val,
            prev: None,
            at: None,
        }
    }

    /// Offers the content of this frame.
    pub fn set(&mut self, key: K, val: V, now: Instant) {
        if key != self.key {
            self.prev = Some(std::mem::replace(&mut self.cur, val));
            self.key = key;
            self.at = Some(now);
        } else {
            self.cur = val;
        }
    }

    /// How far the arrival is (0 to 1, eased) and the content that is leaving, if any.
    pub fn mix(&self, now: Instant) -> (f32, Option<&V>) {
        let Some(at) = self.at else {
            return (1.0, None);
        };
        let t = now.saturating_duration_since(at).as_secs_f32() * 1000.0 / PANE_IN_MS;
        if at_rest() || t >= 1.0 {
            (1.0, None)
        } else {
            (ease_out_cubic(t), self.prev.as_ref())
        }
    }

    /// Whether a cross-fade is under way.
    pub fn running(&self, now: Instant) -> bool {
        self.mix(now).1.is_some()
    }
}

// ---- keyed values for view() ----

/// Which window a keyed value is drawn in (each has its own passes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Win {
    Main = 0,
    Overlay = 1,
}

struct Slot {
    tw: Tween,
    win: Win,
    /// The pass of its window that last drew it.
    seen: u32,
}

/// What a page tracker remembers: the tag and depth it was last given and when the tag changed.
struct Page {
    tag: u64,
    depth: i32,
    dir: f32,
    at: Instant,
    ms: f32,
}

#[derive(Default)]
struct Registry {
    slots: HashMap<u64, Slot>,
    pages: HashMap<u64, Page>,
    pass: [u32; 2],
}

thread_local! {
    static REG: RefCell<Registry> = RefCell::new(Registry::default());
}

/// A key from any hashable parts.
pub fn key(parts: &impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// `key` made into another (the n-th value of one thing).
pub fn sub(key: u64, n: u64) -> u64 {
    key.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(n + 1)
}

/// Starts a pass of drawing `win` (the app's `view` does, once per call).
pub fn begin_pass(win: Win) {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        r.pass[win as usize] += 1;
        // Values nobody draws any more are dropped once the table grows.
        if r.slots.len() > 1024 {
            let pass = r.pass;
            r.slots.retain(|_, s| s.seen + 2 >= pass[s.win as usize]);
        }
    });
}

/// The value of `key` now, gliding to `target` (a new key starts at the target).
pub fn track(win: Win, key: u64, target: f32, now: Instant, ms: f32, ease: Ease) -> f32 {
    if at_rest() {
        return target;
    }
    slot(win, key, target, now, |tw| {
        tw.set_with(target, now, ms, ease)
    })
}

/// An entrance: a new key (or one not drawn in the last pass) starts at `from` and glides to
/// `target`; later changes of the target glide as in [`track`].
#[allow(clippy::too_many_arguments)]
pub fn enter(win: Win, key: u64, from: f32, target: f32, now: Instant, ms: f32, ease: Ease) -> f32 {
    if at_rest() {
        return target;
    }
    slot(win, key, from, now, |tw| tw.set_with(target, now, ms, ease))
}

/// Runs `retarget` on the slot of `key`; a missing or stale slot starts at `start` first (so
/// `track`, which starts at its target, does not move).
fn slot(win: Win, key: u64, start: f32, now: Instant, retarget: impl FnOnce(&mut Tween)) -> f32 {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        let pass = r.pass[win as usize];
        let s = r.slots.entry(key).or_insert_with(|| Slot {
            tw: Tween::new(f32::NAN, 0.0),
            win,
            seen: 0,
        });
        let fresh = s.tw.target().is_nan() || s.seen + 1 < pass;
        s.seen = pass;
        if fresh {
            s.tw.snap(start);
        }
        retarget(&mut s.tw);
        s.tw.value(now)
    })
}

/// Something that comes and goes (a dialog): 0 when absent, 1 when settled. Asking `open` plays the
/// entrance from 0 (PANE_IN_MS), asking it closed the exit (PANE_OUT_MS) from where it is.
pub fn presence(win: Win, key: u64, open: bool, now: Instant) -> f32 {
    let (to, ms) = if open {
        (1.0, PANE_IN_MS)
    } else {
        (0.0, PANE_OUT_MS)
    };
    enter(win, key, 0.0, to, now, ms, Ease::OutCubic)
}

/// Whether `key` is seen for the first time, or after a pass of its window that did not draw it
/// (a list that was just opened); marks it seen. Everything in it then stands where it is instead
/// of arriving.
pub fn first_sight(win: Win, key: u64) -> bool {
    REG.with(|r| {
        let mut r = r.borrow_mut();
        let pass = r.pass[win as usize];
        let s = r.slots.entry(key).or_insert_with(|| Slot {
            tw: Tween::new(f32::NAN, 0.0),
            win,
            seen: 0,
        });
        let fresh = s.tw.target().is_nan() || s.seen + 1 < pass;
        s.seen = pass;
        if fresh {
            s.tw.snap(1.0);
        }
        fresh
    })
}

/// A few keyed values that glide together (a rectangle: x, y, w, h, radius).
pub fn track_n<const N: usize>(
    win: Win,
    key: u64,
    target: [f32; N],
    now: Instant,
    ms: f32,
    ease: Ease,
) -> [f32; N] {
    let mut out = target;
    for (i, v) in out.iter_mut().enumerate() {
        *v = track(win, sub(key, i as u64), target[i], now, ms, ease);
    }
    out
}

/// A page of a screen that changes its content in place (Settings' pages): `tag` names the page,
/// `depth` how deep it is. Returns how far its arrival has come (0 to 1, eased) and the direction
/// it comes from (+1 deeper, from the right; -1 back, from the left). A new key is at rest.
pub fn page(key: u64, tag: u64, depth: i32, now: Instant, ms: f32) -> (f32, f32) {
    if at_rest() {
        return (1.0, 1.0);
    }
    REG.with(|r| {
        let mut r = r.borrow_mut();
        let p = r.pages.entry(key).or_insert(Page {
            tag,
            depth,
            dir: 1.0,
            at: now - std::time::Duration::from_secs(60),
            ms,
        });
        if p.tag != tag {
            p.dir = if depth < p.depth { -1.0 } else { 1.0 };
            p.tag = tag;
            p.depth = depth;
            p.at = now;
            p.ms = ms;
        }
        let t = now.saturating_duration_since(p.at).as_secs_f32() * 1000.0 / p.ms;
        (Ease::OutCubic.apply(t), p.dir)
    })
}

/// Whether any keyed value is still on its way (frames are asked for then).
pub fn busy(now: Instant) -> bool {
    !at_rest()
        && REG.with(|r| {
            let r = r.borrow();
            r.slots
                .values()
                .any(|s| !s.tw.target().is_nan() && s.tw.running(now))
                || r.pages
                    .values()
                    .any(|p| now.saturating_duration_since(p.at).as_secs_f32() * 1000.0 < p.ms)
        })
}

/// Whether a keyed value drawn in `win` is still on its way.
pub fn busy_in(win: Win, now: Instant) -> bool {
    !at_rest()
        && REG.with(|r| {
            r.borrow().slots.values().any(|s| {
                s.win as usize == win as usize && !s.tw.target().is_nan() && s.tw.running(now)
            })
        })
}

/// Forgets every keyed value (tests start from nothing).
#[cfg(test)]
pub fn reset() {
    REG.with(|r| *r.borrow_mut() = Registry::default());
}

/// The at-rest flag is global: tests that read values take turns.
#[cfg(test)]
pub static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use super::TEST_LOCK as LOCK;

    fn t(base: Instant, ms: u64) -> Instant {
        base + Duration::from_millis(ms)
    }

    #[test]
    fn retarget_mid_flight_starts_from_the_current_value() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let t0 = Instant::now();
        let mut a = Tween::new(0.0, 100.0);
        a.set(10.0, t0);
        let mid = a.value(t(t0, 50));
        assert!(mid > 0.0 && mid < 10.0);
        // Turned around halfway: no jump at the moment of the change.
        a.set(0.0, t(t0, 50));
        assert!((a.value(t(t0, 50)) - mid).abs() < 1e-4);
        // And it ends at the new target.
        assert!(a.running(t(t0, 100)));
        assert!((a.value(t(t0, 400)) - 0.0).abs() < 1e-4);
        assert!(!a.running(t(t0, 400)));
    }

    #[test]
    fn eases_run_from_zero_to_one() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for e in [Ease::OutCubic, Ease::InCubic, Ease::InOutSine] {
            assert!(e.apply(0.0).abs() < 1e-5);
            assert!((e.apply(1.0) - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn keyed_values_snap_first_then_glide_and_enter_from_the_start() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        reset();
        let t0 = Instant::now();
        begin_pass(Win::Main);
        let k = key(&"a");
        assert_eq!(track(Win::Main, k, 3.0, t0, 100.0, Ease::OutCubic), 3.0);
        begin_pass(Win::Main);
        let v = track(Win::Main, k, 5.0, t(t0, 10), 100.0, Ease::OutCubic);
        assert!((v - 3.0).abs() < 1e-4, "no jump at the change: {v}");
        assert!(busy(t(t0, 20)));
        begin_pass(Win::Main);
        let v = track(Win::Main, k, 5.0, t(t0, 500), 100.0, Ease::OutCubic);
        assert!((v - 5.0).abs() < 1e-4);
        assert!(!busy(t(t0, 500)));
        // An entrance starts at its start value; once gone for a pass it plays again.
        let e = key(&"pane");
        begin_pass(Win::Main);
        assert_eq!(
            enter(Win::Main, e, 0.0, 1.0, t(t0, 600), 100.0, Ease::OutCubic),
            0.0
        );
        begin_pass(Win::Main);
        assert!(enter(Win::Main, e, 0.0, 1.0, t(t0, 650), 100.0, Ease::OutCubic) > 0.0);
        begin_pass(Win::Main);
        begin_pass(Win::Main);
        assert_eq!(
            enter(Win::Main, e, 0.0, 1.0, t(t0, 900), 100.0, Ease::OutCubic),
            0.0
        );
    }

    #[test]
    fn swap_cross_fades_on_a_new_key_only() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let t0 = Instant::now();
        let mut s = Swap::new("a", 1);
        assert_eq!(s.mix(t0), (1.0, None));
        s.set("a", 2, t0);
        assert_eq!(s.mix(t0), (1.0, None), "same key: no fade");
        s.set("b", 3, t0);
        let (k, old) = s.mix(t(t0, 50));
        assert!(k < 1.0 && old == Some(&2));
        assert!(s.running(t(t0, 50)));
        assert_eq!(s.mix(t(t0, 500)), (1.0, None));
    }

    #[test]
    fn at_rest_reports_the_end_value() {
        let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let t0 = Instant::now();
        let mut a = Tween::new(0.0, 100.0);
        a.set(8.0, t0);
        AT_REST.store(true, Ordering::Relaxed);
        let (v, run) = (a.value(t0), a.running(t0));
        let k = track(Win::Main, key(&"rest"), 4.0, t0, 100.0, Ease::OutCubic);
        AT_REST.store(false, Ordering::Relaxed);
        assert_eq!(v, 8.0);
        assert!(!run);
        assert_eq!(k, 4.0);
    }
}
