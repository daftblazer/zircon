//! zircon-video: the system core that plays Zircon video discs (docs/video-format.md).
//! The protocol, window, mpv and pads are the shared player kit's (`video/player-kit`).
//!
//! Started by the console with the core protocol's arguments (docs/core-protocol.md, Launch):
//!     zircon-video --game-dir <ODISC> --save-dir <dir> --config <file> --control <socket>
//! Standalone, for development:
//!     zircon-video [--windowed] [--script STEPS] <disc folder | ODISC folder | disc.json>

mod app;
mod video;

use std::process::ExitCode;

use odu_core::{LoadedDisc, Severity, registry};
use zircon_player_kit::{Context, Player, Window};

use app::App;
use video::{Video, describe_missing};
#[allow(unused_imports)]
use zircon_player_kit::Player as _;

slint::include_modules!();

fn main() -> ExitCode {
    zircon_player_kit::run(
        "zircon-video",
        &[],
        || {
            let ui = PlayerWindow::new().map_err(|e| e.to_string())?;
            Ok(Window {
                ui,
                show_message: Box::new(|ui: &PlayerWindow, m: &str| ui.set_message(m.into())),
                on_key: Box::new(|ui: &PlayerWindow, f| {
                    ui.on_key_pressed(move |text, ctrl| f(&text, ctrl));
                }),
            })
        },
        start,
    )
}

fn start(ui: &PlayerWindow, ctx: Context) -> Result<Box<dyn Player>, String> {
    let loaded = open_disc(&ctx.disc)?;
    // Refuse up front what this player can't decode (docs/video-format.md, "Codecs and
    // `requires`"), rather than fail mid-episode.
    let decoders = zircon_player_kit::mpv::decoders(ctx.mpv);
    if let Some(profile) = &loaded.disc.profile
        && !registry::is_known_profile(profile)
    {
        return Err(format!(
            "This disc is {profile}, which this player can't play (it plays {}).",
            registry::PROFILES.join(", ")
        ));
    }
    let missing = registry::unsupported(&loaded.disc.requires, &decoders);
    if !missing.is_empty() {
        return Err(describe_missing(&missing));
    }
    let app = App::new(
        loaded,
        Video::new(ctx.mpv),
        ui,
        ctx.save_dir,
        ctx.fullscreen,
        ctx.config.locale.language.clone(),
    );
    app.borrow_mut().start();
    Ok(Box::new(app::Handle(app)))
}

/// Load and check a disc; refuse it with a readable reason if it can't play.
fn open_disc(path: &std::path::Path) -> Result<LoadedDisc, String> {
    let loaded = odu_core::load(path).map_err(|e| format!("Can't open this disc.\n{e}"))?;
    let issues = loaded.validate();
    for i in &issues {
        eprintln!("zircon-video: {i}");
    }
    let errors: Vec<String> = issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .map(|i| i.to_string())
        .collect();
    if !errors.is_empty() {
        let shown = errors
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(format!(
            "This disc's disc.json has {} error(s):\n{shown}",
            errors.len()
        ));
    }
    Ok(loaded)
}
