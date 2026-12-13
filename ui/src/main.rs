//! `zircon-ui`: the console's screens, an iced app over `zircon-console`, driven by gamepads
//! (and a keyboard).

mod app;
mod console;
mod dock;
mod frames;
mod gamepad;
mod gfx;
mod images;
mod input_link;
mod motion;
mod overlay;
mod perf;
mod perfbar;
mod screens;
mod script;
mod setup;
mod state;
mod theme;
mod visuals;
#[cfg(feature = "walk")]
mod walk;
mod widgets;

use std::path::PathBuf;

use clap::Parser;
use iced::{Font, font};

#[derive(Parser)]
#[command(name = "zircon-ui", version, about = "The Zircon console UI")]
struct Args {
    /// Folder of player programs (repeatable). Default: <data>/players, then next to this binary
    #[arg(long = "players")]
    players: Vec<PathBuf>,
    /// Watch subfolders of this folder instead of real drives (development)
    #[arg(long)]
    media_dir: Option<PathBuf>,
    /// Default: $XDG_DATA_HOME/zircon
    #[arg(long)]
    data_dir: Option<PathBuf>,
    /// Default: $XDG_RUNTIME_DIR/zircon (in a Flatpak: $XDG_RUNTIME_DIR/app/<id>/zircon)
    #[arg(long)]
    run_dir: Option<PathBuf>,
    /// A window instead of fullscreen (the UI and games)
    #[arg(long)]
    windowed: bool,
    /// Skip the boot animation
    #[arg(long)]
    no_boot: bool,
    /// Test script (see script.rs); adds a virtual gamepad
    #[arg(long)]
    script: Option<String>,
    /// Running as the appliance OS: Power off really powers off
    #[arg(long)]
    appliance: bool,
    /// The installer stick's console: only the install screens (appliance image, installer mode)
    #[arg(long)]
    installer: bool,
    /// Walk every screen with key presses, headless, and write the report and pictures to this
    /// folder (tests/uiwalk; needs the `walk` feature)
    #[cfg(feature = "walk")]
    #[arg(long)]
    walk: Option<PathBuf>,
    /// Print the walker's scenario names
    #[cfg(feature = "walk")]
    #[arg(long)]
    walk_names: bool,
}

fn main() -> iced::Result {
    let a = Args::parse();
    // The folders the project had before it was called Zircon are moved once.
    for moved in zircon_launch::dirs::migrate_all() {
        eprintln!("moved {} to its Zircon name", moved.display());
    }
    #[cfg(feature = "walk")]
    if a.walk_names {
        walk::names();
        return Ok(());
    }
    #[cfg(feature = "walk")]
    if let Some(out) = a.walk.clone() {
        std::process::exit(walk::run(&out));
    }
    frames::init();

    // Under gamescope the overlay must be an X11 window (gamescope's mark is an X property), so the
    // UI runs on X11 there, as the Qt shell did.
    if input_link::overlay_mode() == "external" {
        // SAFETY: nothing else runs yet.
        unsafe {
            std::env::set_var("WINIT_UNIX_BACKEND", "x11");
            std::env::remove_var("WAYLAND_DISPLAY");
        }
    }
    let data_dir = a
        .data_dir
        .clone()
        .unwrap_or_else(zircon_launch::dirs::data_dir);
    let cfg = console::Config {
        console: setup::console_config(
            setup::Paths {
                players: a.players,
                data_dir: a.data_dir,
                run_dir: a.run_dir,
                windowed: a.windowed,
                appliance: a.appliance,
                installer: a.installer,
            },
            None,
            false,
        ),
        media_dir: a.media_dir,
        script: a.script,
        appliance: a.appliance,
        walk: false,
        fake_input: false,
    };
    let (handle, events) = console::start(cfg);
    app::set_events(events);
    let opts = app::Options {
        windowed: a.windowed,
        appliance: a.appliance,
        boot: !a.no_boot,
        data_dir,
        walk: false,
    };

    let font_file = |bytes: &'static [u8]| bytes;
    iced::daemon(
        move || app::App::boot(opts.clone(), handle.clone()),
        app::App::update,
        app::App::view,
    )
    .title(app::App::title)
    .subscription(app::App::subscription)
    // Windows are cleared to nothing: the overlay window is see-through over the game (a black
    // clear made it a black sheet over the whole screen wherever a compositor drew it). The main
    // window paints its own black.
    .style(|_, _| iced::theme::Style {
        background_color: iced::Color::TRANSPARENT,
        text_color: iced::Color::WHITE,
    })
    .font(font_file(include_bytes!(
        "../assets/fonts/OpenSans-Light.ttf"
    )))
    .font(font_file(include_bytes!(
        "../assets/fonts/OpenSans-Regular.ttf"
    )))
    .font(font_file(include_bytes!(
        "../assets/fonts/OpenSans-SemiBold.ttf"
    )))
    .font(font_file(include_bytes!(
        "../assets/fonts/OpenSans-Bold.ttf"
    )))
    .default_font(Font {
        family: font::Family::Name(widgets::FONT_NAME),
        ..Font::DEFAULT
    })
    .antialiasing(false)
    .run()
}
