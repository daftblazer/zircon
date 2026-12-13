//! mpv for video cores: one instance per process, drawn with the render API into Slint's
//! OpenGL context before Slint draws the core's own UI (menus over video), plus its events.

use std::ffi::{CStr, CString, c_void};

use libmpv2::events::{Event, PropertyData};
use libmpv2::render::{OpenGLInitParams, RenderContext, RenderParam, RenderParamApiType};
use libmpv2::{Format, Mpv, mpv_end_file_reason};

/// Events from mpv's event thread, handed to the core on the UI thread.
#[derive(Debug, Clone)]
pub enum MpvEvent {
    /// `time-pos` in seconds.
    Position(f64),
    Paused(bool),
    StartFile,
    FileLoaded,
    /// The file played to its end.
    Ended,
    /// Loading or playback failed.
    Failed(String),
}

const OBS_TIME: u64 = 1;
const OBS_PAUSE: u64 = 2;

/// Creates mpv with the options every core uses plus `extra`, and starts the event thread
/// (`on_event` runs on that thread). The instance lives for the whole process.
pub fn create(
    extra: &[(&str, &str)],
    on_event: impl Fn(MpvEvent) + Send + 'static,
) -> Result<&'static Mpv, String> {
    let mpv = Mpv::with_initializer(|init| {
        init.set_option("vo", "libmpv")?;
        init.set_option("hwdec", "auto-safe")?;
        init.set_option("idle", "yes")?;
        init.set_option("keep-open", "no")?;
        init.set_option("input-default-bindings", "no")?;
        init.set_option("input-vo-keyboard", "no")?;
        // Only in mpv builds with Lua (the Flatpak's has none): not fatal.
        init.set_option("osc", "no").ok();
        init.set_option("terminal", "yes")?;
        init.set_option("msg-level", "all=warn")?;
        for (k, v) in extra {
            init.set_option(k, *v)?;
        }
        // Debugging: ZIRCON_MPV_LOG=all=v (mpv's msg-level syntax),
        // ZIRCON_HWDEC=no.
        if let Ok(level) = std::env::var("ZIRCON_MPV_LOG") {
            init.set_option("msg-level", level.as_str())?;
        }
        if let Ok(hwdec) = std::env::var("ZIRCON_HWDEC") {
            init.set_option("hwdec", hwdec.as_str())?;
        }
        Ok(())
    })
    .map_err(|e| format!("starting mpv: {e}"))?;
    mpv.observe_property("time-pos", Format::Double, OBS_TIME)
        .ok();
    mpv.observe_property("pause", Format::Flag, OBS_PAUSE).ok();
    let mpv: &'static Mpv = Box::leak(Box::new(mpv));
    std::thread::Builder::new()
        .name("mpv-events".into())
        .spawn(move || event_loop(mpv, on_event))
        .map_err(|e| e.to_string())?;
    Ok(mpv)
}

fn event_loop(mpv: &'static Mpv, on_event: impl Fn(MpvEvent)) {
    loop {
        // Blocking wait. `None` here means "property unavailable", not empty.
        let Some(event) = mpv.wait_event(-1.0) else {
            continue;
        };
        let ev = match event {
            Ok(Event::Shutdown) => return,
            Ok(Event::PropertyChange {
                reply_userdata: OBS_TIME,
                change: PropertyData::Double(t),
                ..
            }) => MpvEvent::Position(t),
            Ok(Event::PropertyChange {
                reply_userdata: OBS_PAUSE,
                change: PropertyData::Flag(p),
                ..
            }) => MpvEvent::Paused(p),
            Ok(Event::StartFile) => MpvEvent::StartFile,
            Ok(Event::FileLoaded) => MpvEvent::FileLoaded,
            Ok(Event::EndFile(reason)) if reason == mpv_end_file_reason::Eof => MpvEvent::Ended,
            // Only end-file reports errors here: we issue no async requests.
            Err(e) => MpvEvent::Failed(e.to_string()),
            Ok(_) => continue,
        };
        on_event(ev);
    }
}

/// The decoders this mpv's ffmpeg has (ffmpeg codec names: `av1`, `hevc`, `pcm_s16le`...).
pub fn decoders(mpv: &Mpv) -> Vec<String> {
    let n = mpv.get_property::<i64>("decoder-list/count").unwrap_or(0);
    (0..n)
        .filter_map(|i| {
            mpv.get_property::<String>(&format!("decoder-list/{i}/codec"))
                .ok()
        })
        .collect()
}

/// mpv's track id for the first track of `kind` (`video`, `audio`, `sub`) whose property
/// `key` (`lang`, `src-id`...) satisfies `pred`.
pub fn find_track(mpv: &Mpv, kind: &str, key: &str, pred: impl Fn(&str) -> bool) -> Option<i64> {
    let count: i64 = mpv.get_property("track-list/count").ok()?;
    (0..count).find_map(|i| {
        let p = |k: &str| format!("track-list/{i}/{k}");
        let t: String = mpv.get_property(&p("type")).ok()?;
        let v: String = mpv.get_property(&p(key)).unwrap_or_default();
        (t == kind && pred(&v)).then(|| mpv.get_property(&p("id")).ok())?
    })
}

/// Pauses for the console's menu and remembers whether the viewer had paused, so `resume`
/// leaves a viewer's own pause alone.
#[derive(Debug, Default)]
pub struct Suspend(Option<bool>);

impl Suspend {
    pub fn suspend(&mut self, mpv: &Mpv) {
        if self.0.is_none() {
            self.0 = Some(mpv.get_property::<bool>("pause").unwrap_or(false));
            mpv.set_property("pause", true).ok();
        }
    }

    pub fn resume(&mut self, mpv: &Mpv) {
        if let Some(was) = self.0.take() {
            mpv.set_property("pause", was).ok();
        }
    }

    pub fn active(&self) -> bool {
        self.0.is_some()
    }

    pub fn clear(&mut self) {
        self.0 = None;
    }
}

/// Compare language tags, accepting ISO 639-1 / 639-2 (B and T) forms.
pub fn lang_matches(a: &str, b: &str) -> bool {
    const SAME: &[&[&str]] = &[
        &["ja", "jpn"],
        &["en", "eng"],
        &["fr", "fra", "fre"],
        &["de", "deu", "ger"],
        &["es", "spa"],
        &["it", "ita"],
        &["pt", "por"],
        &["ru", "rus"],
        &["ko", "kor"],
        &["zh", "zho", "chi"],
        &["nl", "nld", "dut"],
    ];
    let (a, b) = (a.to_ascii_lowercase(), b.to_ascii_lowercase());
    a == b
        || SAME
            .iter()
            .any(|g| g.contains(&a.as_str()) && g.contains(&b.as_str()))
}

// --- OpenGL glue -------------------------------------------------------

pub type GetProc<'a> = dyn Fn(&CStr) -> *const c_void + 'a;

/// Pointer to Slint's get_proc_address closure. Only valid during the
/// RenderingSetup callback; mpv resolves all GL functions while the render
/// context is created (libmpv2 frees this right after), so that's enough.
struct ProcCtx(*const GetProc<'static>);

fn get_proc_address(ctx: &ProcCtx, name: &str) -> *mut c_void {
    let Ok(name) = CString::new(name) else {
        return std::ptr::null_mut();
    };
    unsafe { (*ctx.0)(&name) as *mut c_void }
}

/// The few GL entry points the player calls itself.
#[derive(Clone, Copy)]
pub struct Gl {
    get_integerv: unsafe extern "system" fn(u32, *mut i32),
    read_pixels: unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut c_void),
}

impl Gl {
    pub fn load(get_proc: &GetProc<'_>) -> Option<Gl> {
        let f = |n: &CStr| {
            let p = get_proc(n);
            (!p.is_null()).then_some(p)
        };
        unsafe {
            Some(Gl {
                get_integerv: std::mem::transmute::<
                    *const c_void,
                    unsafe extern "system" fn(u32, *mut i32),
                >(f(c"glGetIntegerv")?),
                read_pixels: std::mem::transmute::<
                    *const c_void,
                    unsafe extern "system" fn(i32, i32, i32, i32, u32, u32, *mut c_void),
                >(f(c"glReadPixels")?),
            })
        }
    }

    /// Framebuffer Slint is currently drawing into.
    pub fn draw_framebuffer(&self) -> i32 {
        const GL_DRAW_FRAMEBUFFER_BINDING: u32 = 0x8CA6;
        let mut fbo = 0;
        unsafe { (self.get_integerv)(GL_DRAW_FRAMEBUFFER_BINDING, &mut fbo) };
        fbo
    }

    /// Read the current framebuffer as top-down RGBA rows.
    pub fn read_rgba(&self, width: u32, height: u32) -> Vec<u8> {
        const GL_RGBA: u32 = 0x1908;
        const GL_UNSIGNED_BYTE: u32 = 0x1401;
        let row = width as usize * 4;
        let mut buf = vec![0u8; row * height as usize];
        unsafe {
            (self.read_pixels)(
                0,
                0,
                width as i32,
                height as i32,
                GL_RGBA,
                GL_UNSIGNED_BYTE,
                buf.as_mut_ptr().cast(),
            )
        };
        // GL rows are bottom-up.
        let mut flipped = Vec::with_capacity(buf.len());
        for r in buf.chunks_exact(row).rev() {
            flipped.extend_from_slice(r);
        }
        flipped
    }
}

/// Create the mpv render context inside Slint's GL context.
pub fn create_render_context(
    mpv: &'static Mpv,
    get_proc: &GetProc<'_>,
) -> Result<RenderContext<'static>, String> {
    let ptr: *const GetProc<'_> = get_proc;
    // SAFETY: see ProcCtx; the pointer is only dereferenced during this call.
    let ptr: *const GetProc<'static> = unsafe { std::mem::transmute(ptr) };
    mpv.create_render_context([
        RenderParam::ApiType(RenderParamApiType::OpenGl),
        RenderParam::InitParams(OpenGLInitParams {
            get_proc_address,
            ctx: ProcCtx(ptr),
        }),
    ])
    .map_err(|e| format!("creating mpv render context: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_tags_match_across_iso_forms() {
        assert!(lang_matches("jpn", "ja"));
        assert!(lang_matches("ger", "deu"));
        assert!(lang_matches("ENG", "eng"));
        assert!(!lang_matches("eng", "jpn"));
    }
}
