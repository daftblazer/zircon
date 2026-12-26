//! The panel through KMS: two buffers drawn by the CPU.

use drm::buffer::{Buffer, DrmFourcc};
use drm::Device as _;
use drm::control::{Device as _, Mode, connector, crtc, dumbbuffer::DumbBuffer, framebuffer};
use std::fs::{File, OpenOptions};
use std::os::fd::{AsFd, BorrowedFd};

use crate::canvas::{self, Canvas};

struct Card(File);
impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}
impl drm::Device for Card {}
impl drm::control::Device for Card {}

pub struct Screen {
    card: Card,
    bufs: [(DumbBuffer, framebuffer::Handle); 2],
    next: usize,
    conn: connector::Handle,
    crtc: crtc::Handle,
    mode: Mode,
    canvas: Canvas,
}

/// gamescope has the display hardware turn the game's picture and leaves that set when it ends. Our pictures are drawn turned, and
/// the hardware refuses them then ("no space left on device").
fn unturn(card: &Card) -> std::io::Result<()> {
    const UPRIGHT: u64 = 1;
    card.set_client_capability(drm::ClientCapability::UniversalPlanes, true)?;
    for plane in card.plane_handles()? {
        for (prop, value) in card.get_properties(plane)? {
            if value != UPRIGHT && card.get_property(prop)?.name().to_bytes() == b"rotation" {
                card.set_property(plane, prop, UPRIGHT)?;
            }
        }
    }
    Ok(())
}

impl Screen {
    pub fn open() -> Result<Screen, String> {
        let mut last = String::from("no /dev/dri/card*");
        for i in 0..4 {
            let path = format!("/dev/dri/card{i}");
            let Ok(f) = OpenOptions::new().read(true).write(true).open(&path) else { continue };
            match Self::setup(Card(f)) {
                Ok(s) => return Ok(s),
                Err(e) => last = format!("{path}: {e}"),
            }
        }
        Err(last)
    }

    fn setup(card: Card) -> Result<Screen, String> {
        let res = card.resource_handles().map_err(|e| format!("resources: {e}"))?;
        let conn = res
            .connectors()
            .iter()
            .filter_map(|&c| card.get_connector(c, true).ok())
            .find(|c| c.state() == connector::State::Connected && !c.modes().is_empty())
            .ok_or("no connected panel")?;
        let mode = *conn
            .modes()
            .iter()
            .find(|m| m.size() == (canvas::H as u16, canvas::W as u16))
            .ok_or_else(|| format!("no 1080x1920 mode, first is {:?}", conn.modes()[0].size()))?;
        let enc = conn.encoders().first().ok_or("no encoder")?;
        let enc = card.get_encoder(*enc).map_err(|e| format!("encoder: {e}"))?;
        let crtc = *res.filter_crtcs(enc.possible_crtcs()).first().ok_or("no crtc")?;
        let buf = || -> Result<_, String> {
            let b = card
                .create_dumb_buffer((canvas::H as u32, canvas::W as u32), DrmFourcc::Xrgb8888, 32)
                .map_err(|e| format!("buffer: {e}"))?;
            let fb = card.add_framebuffer(&b, 24, 32).map_err(|e| format!("framebuffer: {e}"))?;
            Ok((b, fb))
        };
        let bufs = [buf()?, buf()?];
        if let Err(e) = unturn(&card) {
            crate::say(&format!("the display's turn stays as it was: {e}"));
        }
        crate::say(&format!("panel mode {:?} at {} Hz", mode.size(), mode.vrefresh()));
        Ok(Screen { conn: conn.handle(), card, bufs, next: 0, crtc, mode, canvas: Canvas::new() })
    }

    /// Draws and shows a picture; returns once the kernel has put it on the panel.
    pub fn show(&mut self, draw: impl FnOnce(&mut Canvas)) -> Result<(), String> {
        draw(&mut self.canvas);
        let (buf, fb) = &mut self.bufs[self.next];
        let pitch = buf.pitch() as usize / 4;
        {
            let mut map = self.card.map_dumb_buffer(buf).map_err(|e| format!("map: {e}"))?;
            let bytes: &mut [u8] = map.as_mut();
            // Buffer memory is page aligned, and u32 has no invalid values.
            let (_, px, _) = unsafe { bytes.align_to_mut::<u32>() };
            self.canvas.turn_into(px, pitch);
        }
        self.card
            .set_crtc(self.crtc, Some(*fb), (0, 0), &[self.conn], Some(self.mode))
            .map_err(|e| format!("set_crtc: {e}"))?;
        self.next ^= 1;
        Ok(())
    }
}
