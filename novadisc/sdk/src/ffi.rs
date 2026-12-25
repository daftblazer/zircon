//! C ABI. cbindgen generates `include/novadisc_core.h` from this file.
//!
//! # Safety
//!
//! Every pointer argument must be NULL or valid for the call: strings NUL-terminated, `data`
//! readable for `len` bytes, `argv` holding `argc` strings. NULL strings are treated as missing.
#![allow(clippy::missing_safety_doc)]

use std::cell::RefCell;
use std::ffi::{CStr, CString, OsStr, OsString, c_char, c_int};
use std::os::unix::ffi::OsStrExt;
use std::ptr;
use std::sync::Mutex;

use crate::Command;

/// A command from the frontend, returned by `nd_poll`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NdCmd {
    /// Nothing pending.
    None = 0,
    /// Stop the game and call `nd_paused` (within 100 ms).
    Pause = 1,
    /// Continue the game and call `nd_resumed`.
    Resume = 2,
    /// Restart the title as if freshly launched, then call `nd_ready`.
    Reset = 3,
    /// Finish all pending save writes, then call `nd_saved`.
    FlushSaves = 4,
    /// Flush saves, call `nd_saved` then `nd_exited`, and exit. Also sent when the frontend
    /// disappears, and on SIGTERM.
    Quit = 5,
    /// The answer to `nd_choose_card`: `nd_chosen_card` names the card (NULL: cancelled). After a
    /// load request, read the save dir again.
    CardChosen = 6,
    /// After `nd_choose_card`, when there is more than one place: ask the person with the game's
    /// own UI (`nd_cards_len`, `nd_card`) and answer with `nd_pick_card`. Comes again, with a new
    /// list, when cards come or go meanwhile; the list may then be empty ("insert a memory card").
    Cards = 7,
    /// The device's state changed: see `nd_device`.
    Device = 8,
}

/// A place the game may offer (`nd_card`). The strings are valid until exit.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct NdCardInfo {
    /// The name to show, as the person named the card.
    pub name: *const c_char,
    /// The player's own storage rather than a memory card.
    pub internal: bool,
    /// It holds a save of this game.
    pub has_save: bool,
    pub free_bytes: u64,
}

/// How the device is powered.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NdPower {
    /// No battery.
    Mains = 0,
    /// Plugged in, and the supply covers full load.
    Fast = 1,
    /// Plugged in, but the battery may still drain.
    Slow = 2,
    /// Not plugged in.
    Battery = 3,
}

/// Which graphics the game should use now.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NdMode {
    /// Its best graphics.
    Full = 0,
    /// The graphics that save power.
    Saver = 1,
}

/// The device's state (`nd_device`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NdDevice {
    /// The one field most games need: follow it, and don't work it out from the others.
    pub mode: NdMode,
    pub power: NdPower,
    /// A handheld, docked or not.
    pub handheld: bool,
    /// The picture goes to an external screen.
    pub docked: bool,
    /// The screen in use, as the game sees it. 0 = not known.
    pub width: u32,
    pub height: u32,
    /// In Hz. 0 = not known.
    pub refresh: u32,
}

/// Why the game asks for a memory card (`nd_choose_card`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NdCard {
    /// The game is about to load: the shell fills the save dir from the chosen card.
    Load = 0,
    /// The game is about to save: the next saves go to the chosen card.
    Save = 1,
}

static CHOSEN: Mutex<Option<CString>> = Mutex::new(None);
static CHOSEN_SLOT: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn set_error(msg: &str) {
    let c = CString::new(msg.replace('\0', " ")).unwrap_or_default();
    LAST_ERROR.with(|e| *e.borrow_mut() = c);
}

unsafe fn str_arg<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

/// Starts the SDK from `main`'s arguments: reads `--game-dir`, `--save-dir`, `--cache-dir`,
/// `--config` and `--control`, ignoring any others, connects to the frontend and reads the config. Without
/// `--control` the game runs standalone. Returns 0 on success, -1 on error (see
/// `nd_last_error`; the game should print it and exit with a non-zero status).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_init(argc: c_int, argv: *const *const c_char) -> c_int {
    let mut args: Vec<OsString> = Vec::new();
    if !argv.is_null() {
        for i in 1..argc.max(0) as usize {
            let p = unsafe { *argv.add(i) };
            if p.is_null() {
                break;
            }
            args.push(OsStr::from_bytes(unsafe { CStr::from_ptr(p) }.to_bytes()).to_owned());
        }
    }
    match crate::init(args) {
        Ok(()) => 0,
        Err(e) => {
            set_error(&e);
            -1
        }
    }
}

/// The message of the last failed SDK call on this thread ("" if none). Valid until the next
/// failing call on the same thread.
#[unsafe(no_mangle)]
pub extern "C" fn nd_last_error() -> *const c_char {
    LAST_ERROR.with(|e| e.borrow().as_ptr())
}

/// True when connected to a frontend; false when standalone.
#[unsafe(no_mangle)]
pub extern "C" fn nd_connected() -> bool {
    crate::connected()
}

/// The title's game folder (read-only). NULL before `nd_init`. Valid until exit.
#[unsafe(no_mangle)]
pub extern "C" fn nd_game_dir() -> *const c_char {
    crate::sdk().map_or(ptr::null(), |s| s.c_game_dir.as_ptr())
}

/// The folder all saves go in. NULL before `nd_init`. Valid until exit.
#[unsafe(no_mangle)]
pub extern "C" fn nd_save_dir() -> *const c_char {
    crate::sdk().map_or(ptr::null(), |s| s.c_save_dir.as_ptr())
}

/// The cache dir: shader caches and other data the game can rebuild. It belongs to this player
/// and title, is never copied to a memory card, and may be emptied while the game isn't running.
/// Never put saves or settings there. NULL before `nd_init`. Valid until exit.
#[unsafe(no_mangle)]
pub extern "C" fn nd_cache_dir() -> *const c_char {
    crate::sdk().map_or(ptr::null(), |s| s.c_cache_dir.as_ptr())
}

/// Restarts the game in place, for a reset the game can't do in-process: execs this program
/// again with `argv` (pass `main`'s `argc`/`argv`), keeping the control connection and the
/// commands not handled yet. The new run calls `nd_init` and `nd_ready` as usual. Returns -1 only
/// if the exec failed (see `nd_last_error`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_reexec(argc: c_int, argv: *const *const c_char) -> c_int {
    let mut args: Vec<OsString> = Vec::new();
    if !argv.is_null() {
        for i in 0..argc.max(0) as usize {
            let p = unsafe { *argv.add(i) };
            if p.is_null() {
                break;
            }
            args.push(OsStr::from_bytes(unsafe { CStr::from_ptr(p) }.to_bytes()).to_owned());
        }
    }
    let e = crate::reexec(&args);
    set_error(&format!("nd_reexec: {e}"));
    -1
}

/// The config file path ("" when none was given). NULL before `nd_init`.
#[unsafe(no_mangle)]
pub extern "C" fn nd_config_path() -> *const c_char {
    crate::sdk().map_or(ptr::null(), |s| s.c_config_path.as_ptr())
}

/// The next command from the frontend, or `ND_CMD_NONE`. Never blocks. Call it until it
/// returns `ND_CMD_NONE` at least once per frame, also while paused.
#[unsafe(no_mangle)]
pub extern "C" fn nd_poll() -> NdCmd {
    match crate::poll() {
        None => NdCmd::None,
        Some(Command::Pause) => NdCmd::Pause,
        Some(Command::Resume) => NdCmd::Resume,
        Some(Command::Reset) => NdCmd::Reset,
        Some(Command::FlushSaves) => NdCmd::FlushSaves,
        Some(Command::Quit) => NdCmd::Quit,
        Some(Command::CardChosen { card, slot, .. }) => {
            *CHOSEN.lock().unwrap() = card.and_then(|c| CString::new(c).ok());
            CHOSEN_SLOT.store(slot, std::sync::atomic::Ordering::SeqCst);
            NdCmd::CardChosen
        }
        Some(Command::Cards { .. }) => NdCmd::Cards,
        Some(Command::Device(_)) => NdCmd::Device,
    }
}

/// Call it at the moment the game loads or saves (Load Game, or at boot for a game that reads its
/// card then). With more than one place to choose from, `nd_poll` returns `ND_CMD_CARDS`: the game
/// asks the person and calls `nd_pick_card`. `ND_CMD_CARD_CHOSEN` ends it either way; with one
/// place it comes at once. Keep running and polling meanwhile.
#[unsafe(no_mangle)]
pub extern "C" fn nd_choose_card(purpose: NdCard) {
    crate::choose_card(match purpose {
        NdCard::Load => crate::CardPurpose::Load,
        NdCard::Save => crate::CardPurpose::Save,
    });
}

/// `nd_choose_card` for one card slot, in a game that uses several cards at once (slot 1 is the
/// save dir; 2 is the original's second slot, and so on). See "Card slots" in the protocol doc.
#[unsafe(no_mangle)]
pub extern "C" fn nd_choose_card_slot(slot: c_int, purpose: NdCard) {
    crate::choose_card_slot(
        slot.clamp(1, 255) as u8,
        match purpose {
            NdCard::Load => crate::CardPurpose::Load,
            NdCard::Save => crate::CardPurpose::Save,
        },
    );
}

/// How many places `nd_card` lists, after `ND_CMD_CARDS`.
#[unsafe(no_mangle)]
pub extern "C" fn nd_cards_len() -> usize {
    crate::cards().len()
}

/// The slot the list is for (1 for games with one card).
#[unsafe(no_mangle)]
pub extern "C" fn nd_cards_slot() -> c_int {
    crate::cards_slot() as c_int
}

/// Place `index` of the list into `out`. False when there is no such place.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_card(index: usize, out: *mut NdCardInfo) -> bool {
    let cards = crate::cards();
    let Some(c) = cards.get(index).filter(|_| !out.is_null()) else {
        return false;
    };
    let name = c.name.replace('\0', " ");
    let Some(name) = crate::cached_cstring(format!("card:{name}"), &name) else {
        return false;
    };
    unsafe {
        out.write(NdCardInfo {
            name,
            internal: c.internal,
            has_save: c.has_save,
            free_bytes: c.free_bytes,
        })
    };
    true
}

/// The person's answer to `ND_CMD_CARDS`: an index into the list, or -1 if they cancelled. False
/// when there is no such place (nothing is sent; ask again).
#[unsafe(no_mangle)]
pub extern "C" fn nd_pick_card(index: c_int) -> bool {
    crate::pick_card(usize::try_from(index).ok())
}

/// The device's state now: from the config at start, then as of the last `ND_CMD_DEVICE`. Never
/// NULL. What it points to doesn't change; call it again for the new state.
#[unsafe(no_mangle)]
pub extern "C" fn nd_device() -> *const NdDevice {
    static CURRENT: Mutex<Option<&'static NdDevice>> = Mutex::new(None);
    let d = crate::device();
    let now = NdDevice {
        mode: match d.mode {
            crate::Mode::Full => NdMode::Full,
            crate::Mode::Saver => NdMode::Saver,
        },
        power: match d.power {
            crate::Power::Mains => NdPower::Mains,
            crate::Power::Fast => NdPower::Fast,
            crate::Power::Slow => NdPower::Slow,
            crate::Power::Battery => NdPower::Battery,
        },
        handheld: d.handheld,
        docked: d.docked,
        width: d.width,
        height: d.height,
        refresh: d.refresh,
    };
    let mut current = CURRENT.lock().unwrap();
    match *current {
        Some(c) if *c == now => c,
        // Leaked on purpose: a few bytes per change, so older pointers stay valid.
        _ => {
            let new: &'static NdDevice = Box::leak(Box::new(now));
            *current = Some(new);
            new
        }
    }
}

/// The slot answered by the last `ND_CMD_CARD_CHOSEN` (1 for games with one card).
#[unsafe(no_mangle)]
pub extern "C" fn nd_chosen_slot() -> c_int {
    CHOSEN_SLOT.load(std::sync::atomic::Ordering::SeqCst) as c_int
}

/// A card slot's save dir: slot 1 is `nd_save_dir()`; slot 2 and up are NULL while the slot has no
/// card. Valid until exit.
#[unsafe(no_mangle)]
pub extern "C" fn nd_slot_save_dir(slot: c_int) -> *const c_char {
    if slot == 1 {
        return nd_save_dir();
    }
    let Some(dir) = u8::try_from(slot).ok().and_then(crate::slot_save_dir) else {
        return ptr::null();
    };
    let Some(d) = dir.to_str() else {
        return ptr::null();
    };
    crate::cached_cstring(format!("slot-dir:{d}"), d).unwrap_or(ptr::null())
}

/// `nd_save_file` into a card slot's save dir. Returns -1 (see `nd_last_error`) when the slot has
/// no card.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_slot_save_file(
    slot: c_int,
    rel_path: *const c_char,
    data: *const u8,
    len: usize,
) -> c_int {
    let Some(rel) = (unsafe { str_arg(rel_path) }) else {
        set_error("nd_slot_save_file: path is NULL or not UTF-8");
        return -1;
    };
    let bytes: &[u8] = if len == 0 {
        &[]
    } else if data.is_null() {
        set_error("nd_slot_save_file: data is NULL");
        return -1;
    } else {
        unsafe { std::slice::from_raw_parts(data, len) }
    };
    let Ok(slot) = u8::try_from(slot) else {
        set_error("nd_slot_save_file: no such slot");
        return -1;
    };
    match crate::slot_save_file(slot, rel, bytes) {
        Ok(()) => 0,
        Err(e) => {
            set_error(&format!("nd_slot_save_file({slot}, {rel}): {e}"));
            -1
        }
    }
}

/// The card picked in the last `ND_CMD_CARD_CHOSEN`, or NULL if the player cancelled. Valid until
/// the next `ND_CMD_CARD_CHOSEN`.
#[unsafe(no_mangle)]
pub extern "C" fn nd_chosen_card() -> *const c_char {
    CHOSEN
        .lock()
        .unwrap()
        .as_ref()
        .map_or(ptr::null(), |c| c.as_ptr())
}

/// The title is running and showing frames (at start and after each reset).
#[unsafe(no_mangle)]
pub extern "C" fn nd_ready() {
    crate::ready();
}

/// Reply to `ND_CMD_PAUSE`, once the game has stopped.
#[unsafe(no_mangle)]
pub extern "C" fn nd_paused() {
    crate::paused();
}

/// Reply to `ND_CMD_RESUME`.
#[unsafe(no_mangle)]
pub extern "C" fn nd_resumed() {
    crate::resumed();
}

/// Saves are complete on disk. Call after the game writes a save, and as the reply to
/// `ND_CMD_FLUSH_SAVES` and `ND_CMD_QUIT`. Lists the files written with `nd_save_file` since the
/// last call.
#[unsafe(no_mangle)]
pub extern "C" fn nd_saved() {
    crate::saved();
}

/// Reports an error. With `fatal`, exit right after; the shell shows `message`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_error(message: *const c_char, fatal: bool) {
    let msg = if message.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned()
    };
    crate::error(&msg, fatal);
}

/// Sends `exited` and closes the control socket. Call right before exiting.
#[unsafe(no_mangle)]
pub extern "C" fn nd_exited() {
    crate::exited();
}

/// Writes `len` bytes to `rel_path` inside the save dir atomically, creating folders as needed.
/// `rel_path` must be relative and stay inside the save dir. Returns 0 on success, -1 on error
/// (see `nd_last_error`).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_save_file(
    rel_path: *const c_char,
    data: *const u8,
    len: usize,
) -> c_int {
    let Some(rel) = (unsafe { str_arg(rel_path) }) else {
        set_error("nd_save_file: path is NULL or not UTF-8");
        return -1;
    };
    let bytes: &[u8] = if len == 0 {
        &[]
    } else if data.is_null() {
        set_error("nd_save_file: data is NULL");
        return -1;
    } else {
        unsafe { std::slice::from_raw_parts(data, len) }
    };
    match crate::save_file(rel, bytes) {
        Ok(()) => 0,
        Err(e) => {
            set_error(&format!("nd_save_file({rel}): {e}"));
            -1
        }
    }
}

/// A boolean config value by dotted key (e.g. "display.fullscreen"), or `fallback`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_config_bool(key: *const c_char, fallback: bool) -> bool {
    unsafe { str_arg(key) }.map_or(fallback, |k| crate::config_bool(k, fallback))
}

/// An integer config value by dotted key (e.g. "display.width"), or `fallback`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_config_int(key: *const c_char, fallback: i64) -> i64 {
    unsafe { str_arg(key) }.map_or(fallback, |k| crate::config_int(k, fallback))
}

/// A string config value by dotted key, or NULL. Valid until exit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_config_str(key: *const c_char) -> *const c_char {
    let Some(k) = (unsafe { str_arg(key) }) else {
        return ptr::null();
    };
    match crate::config_str(k) {
        Some(v) => crate::cached_cstring(k.to_string(), v).unwrap_or(ptr::null()),
        None => ptr::null(),
    }
}

/// The length of an array config value (e.g. "input.mappings"), or 0.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_config_array_len(key: *const c_char) -> usize {
    unsafe { str_arg(key) }
        .and_then(crate::config_value)
        .and_then(|v| v.as_array())
        .map_or(0, |a| a.len())
}

/// String element `index` of an array config value, or NULL. Valid until exit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nd_config_array_str(key: *const c_char, index: usize) -> *const c_char {
    let Some(k) = (unsafe { str_arg(key) }) else {
        return ptr::null();
    };
    let Some(v) = crate::config_value(k)
        .and_then(|v| v.as_array())
        .and_then(|a| a.get(index))
        .and_then(|v| v.as_str())
    else {
        return ptr::null();
    };
    crate::cached_cstring(format!("{k}[{index}]"), v).unwrap_or(ptr::null())
}
