//! `--walk OUTDIR` (cargo feature `walk`, run by `tests/uiwalk`): presses every key on every screen of
//! the real UI over the real console, headless (iced_test's software renderer), with nothing of
//! this machine in reach. It follows each screen a key leads to, and reports dead keys (a key that
//! changes nothing where it should), screens it could not get back to, actions nobody handles and
//! scenarios that did not start. One picture per screen reached, a contact sheet per scenario and
//! one per look; the last line is `walk problems: N`.
//!
//! A scenario is what sits in the media folder at start (and a few console states put in by hand,
//! where the real flow needs hardware). Each walk step is replayed from a fresh console when the
//! way back (Back) does not lead to the screen it left.

mod strip;

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use iced::widget::{column, image, row, text};
use iced::{Font, Length, Size};
use regex::Regex;
use zircon_console::{CardStatus, InsertedDisc, Look, Ui};

use crate::app::{App, Message, Options, Screen};
use crate::console::{self, ACTS, Config, Event, UNKNOWN_ACTS};
use crate::images::{self, LABEL_PX};
use crate::setup::{self, Paths};
use crate::widgets::{El, FONT_NAME};

use std::sync::atomic::Ordering;

/// The keys pressed on every screen: the navigation actions the keyboard and pad produce.
const KEYS: [&str; 10] = [
    "up", "down", "left", "right", "accept", "back", "x", "y", "combo", "start",
];

/// The window the walk draws, in px.
const SIZE: Size = Size::new(1280.0, 720.0);

fn key_name(k: &str) -> &'static str {
    match k {
        "up" => "Up",
        "down" => "Down",
        "left" => "Left",
        "right" => "Right",
        "accept" => "Return",
        "back" => "Esc",
        "x" => "X",
        "y" => "Y",
        "combo" => "F1",
        _ => "Tab",
    }
}

// ---- scenarios ----

/// Where a scenario's files go.
struct Fx {
    media: PathBuf,
    data: PathBuf,
    look: (String, String),
}

struct Scenario {
    name: &'static str,
    populate: fn(&Fx),
    /// Console states put in by hand once the first screen is up.
    inject: fn(&Fx) -> Vec<Ui>,
    /// How long the first screen has to arrive (a big label picture takes longer).
    wait_ms: u64,
    max_depth: usize,
    /// The stand-in input service answers (three pads, a running game).
    fake_pads: bool,
    /// A screen the console puts up a moment after its first (a question from a drive): the walk
    /// starts once it is up.
    until: Option<fn(&App) -> bool>,
    /// The boot animation plays first (any key ends it).
    boot: bool,
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(path, bytes);
}

/// The console's mark that the first-boot screens were shown: every scenario starts after them.
fn first_boot_done(fx: &Fx) {
    write(&fx.data.join("first-boot-done"), "");
}

/// A game installed on the console, as the console leaves it (`docs/zircon.md`, "Installs").
fn fake_installed_game(fx: &Fx, id: &str, title: &str, bytes: usize) {
    let dir = fx.data.join("installs").join(id);
    write(
        &dir.join("install.toml"),
        format!("title = \"{title}\"\nfingerprint = \"x\"\nbytes = {bytes}\n"),
    );
    write(&dir.join("game/data.bin"), vec![b'x'; bytes]);
}

/// A save on the console's internal memory, with an icon (a flat square) when `icon` is given and
/// `history` earlier versions.
fn fake_save(fx: &Fx, id: &str, title: &str, icon: Option<[u8; 3]>, history: usize) {
    let dir = fx.data.join("internal-card/saves").join(id);
    let mut meta =
        format!("title = \"{title}\"\nlast_played = 2026-11-20T18:30:00Z\nplaytime_s = 7200\n");
    if let Some(c) = icon {
        let _ = std::fs::create_dir_all(&dir);
        let _ = ::image::RgbaImage::from_pixel(256, 256, ::image::Rgba([c[0], c[1], c[2], 255]))
            .save(dir.join("icon.png"));
        meta.push_str("icon = \"icon.png\"\n");
    }
    write(&dir.join("meta.toml"), meta);
    write(&dir.join("save/slot1.dat"), "x");
    for i in 0..history {
        write(
            &dir.join(format!("history/202611{}T093000Z/slot1.dat", 10 + i)),
            "x",
        );
    }
}

/// A disc label like the format's `art/label.png` (a square picture; generated here, the walk
/// ships no art): concentric colour bands with a few spokes, so a spinning label shows turning.
fn fake_label(path: &Path) {
    const N: u32 = 1024;
    let c = N as f32 / 2.0;
    let bands = [
        [214u8, 84, 96],
        [236, 224, 196],
        [52, 120, 160],
        [236, 150, 60],
    ];
    let img = ::image::RgbaImage::from_fn(N, N, |x, y| {
        let (dx, dy) = (x as f32 - c, y as f32 - c);
        let r = (dx * dx + dy * dy).sqrt();
        // The spokes: six dark bars from 0.2 to 0.95 of the radius.
        for k in 0..6 {
            let a = k as f32 * std::f32::consts::PI / 3.0;
            let (sx, sy) = (a.sin(), a.cos());
            let along = dx * sx + dy * sy;
            let across = (dx * sy - dy * sx).abs();
            if (0.2 * c..0.95 * c).contains(&along) && across < 0.02 * c {
                return ::image::Rgba([30, 30, 40, 255]);
            }
        }
        let i = ((c - r) / (0.12 * c)).floor();
        if r > c || i < 0.0 {
            return ::image::Rgba([36, 60, 110, 255]);
        }
        let b = bands[(i as usize) % 4];
        ::image::Rgba([b[0], b[1], b[2], 255])
    });
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = img.save(path);
}

/// A backdrop like `art/backdrop.png` (16:9; generated here, 1920 x 1080 instead of a real 4K
/// picture): colour blobs with a lighter horizon, so the soft blur and dimming show.
fn fake_backdrop(path: &Path) {
    let (w, h) = (1920u32, 1080u32);
    let blobs = [
        (0.2f32, 0.35f32, 0.22f32, [214u8, 84, 96]),
        (0.5, 0.6, 0.3, [236, 190, 120]),
        (0.8, 0.3, 0.25, [52, 120, 160]),
    ];
    let img = ::image::RgbaImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
        let mut c = [96.0f32, 108.0, 150.0];
        for (bx, by, r, col) in blobs {
            let d = (((fx - bx) * 16.0 / 9.0).powi(2) + (fy - by).powi(2)).sqrt();
            let k = (1.0 - d / r).clamp(0.0, 1.0);
            for i in 0..3 {
                c[i] += (col[i] as f32 - c[i]) * k;
            }
        }
        ::image::Rgba([c[0] as u8, c[1] as u8, c[2] as u8, 255])
    });
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = img.save(path);
}

/// A title logo like `art/title.png`: transparent, with a cream banner standing in for the name.
fn fake_title_art(path: &Path) {
    let img = ::image::RgbaImage::from_fn(900, 180, |x, y| {
        let inside = (40..860).contains(&x) && (50..130).contains(&y);
        let stripe = (70..110).contains(&y) && x % 90 < 60;
        if inside && !stripe {
            ::image::Rgba([246, 239, 226, 255])
        } else if inside {
            ::image::Rgba([214, 84, 96, 255])
        } else {
            ::image::Rgba([0, 0, 0, 0])
        }
    });
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = img.save(path);
}

fn look_of(fx: &Fx) -> Look {
    Look {
        appearance: fx.look.0.clone(),
        accent: fx.look.1.clone(),
    }
}

fn playing() -> Ui {
    Ui::Playing {
        title: "Walk Game".into(),
        saves_to: "Internal memory".into(),
        video: false,
    }
}

fn drive(path: &str, model: &str, size: u64, contents: &str) -> zircon_console::installer::Drive {
    zircon_console::installer::Drive {
        path: path.into(),
        model: model.into(),
        size,
        contents: contents.into(),
    }
}

/// The installer's state in `phase`, adjusted by `f`.
fn installer_view(phase: &str, f: impl FnOnce(&mut zircon_console::installer::View)) -> Ui {
    let mut v = zircon_console::installer::View {
        phase: phase.into(),
        drives: Vec::new(),
        stage: String::new(),
        percent: None,
        error: String::new(),
    };
    f(&mut v);
    Ui::Installer(v)
}

fn none(_: &Fx) -> Vec<Ui> {
    Vec::new()
}

fn scenarios() -> Vec<Scenario> {
    let s = |name, populate: fn(&Fx), inject: fn(&Fx) -> Vec<Ui>| Scenario {
        name,
        populate,
        inject,
        wait_ms: 900,
        max_depth: 6,
        fake_pads: false,
        until: None,
        boot: false,
    };
    vec![
        // The boot animation: any key ends it.
        Scenario {
            boot: true,
            max_depth: 2,
            ..s("boot", first_boot_done, none)
        },
        // A notice over the home screen (what a save to a card says).
        s("toast", first_boot_done, |_| {
            vec![Ui::Saved {
                to: "Card A".into(),
            }]
        }),
        // A new console (a fresh data folder): Language, Time Zone, Display, Controller and Network, then
        // the insert screen they end in. The display and network lists are put in by hand (the
        // real ones are this machine's).
        Scenario {
            max_depth: 6,
            ..s(
                "firstboot",
                |_| {},
                |_| {
                    use zircon_console::firstboot::{Mode, NetLink, Output};
                    let mode = |label: &str, arg: &str, current| Mode {
                        label: label.into(),
                        arg: arg.into(),
                        current,
                    };
                    vec![Ui::FirstBoot {
                        outputs: vec![Output {
                            name: "WALK-1".into(),
                            modes: vec![
                                mode("1920x1080 at 60 Hz", "1920x1080@60.000000", true),
                                mode("1280x720 at 60 Hz", "1280x720@60.000000", false),
                                mode("2560x1440 at 144 Hz", "2560x1440@144.000000", false),
                            ],
                        }],
                        links: vec![
                            NetLink {
                                name: "enp3s0".into(),
                                kind: "ethernet".into(),
                                up: true,
                                address: "192.168.1.20".into(),
                            },
                            NetLink {
                                name: "wlan0".into(),
                                kind: "wifi".into(),
                                up: false,
                                address: String::new(),
                            },
                        ],
                    }]
                },
            )
        },
        // The installer stick's screens, one scenario per phase (the real phases need a drive to
        // erase): the drive list with its confirmation, no drive, the copy, done, failed.
        s("installer", first_boot_done, |_| {
            vec![installer_view("choose", |v| {
                v.drives = vec![
                    drive(
                        "/dev/nvme0n1",
                        "Walk SteamOS Drive",
                        512_110_190_592,
                        "SteamOS",
                    ),
                    drive(
                        "/dev/sda",
                        "Walk Windows Drive",
                        1_000_204_886_016,
                        "Windows",
                    ),
                    drive("/dev/vdb", "Walk Blank Drive", 256_060_514_304, "empty"),
                ];
            })]
        }),
        s("installernone", first_boot_done, |_| {
            vec![installer_view("choose", |_| {})]
        }),
        s("installerbusy", first_boot_done, |_| {
            vec![installer_view("installing", |v| {
                v.stage = "copying".into();
                v.percent = Some(37);
            })]
        }),
        s("installerdone", first_boot_done, |_| {
            vec![installer_view("done", |_| {})]
        }),
        s("installerfailed", first_boot_done, |_| {
            vec![installer_view("failed", |v| {
                v.error = "Zircon could not be copied to Walk SteamOS Drive. There was not enough room on it.".into();
            })]
        }),
        // A game on screen with stand-in pads: Back + Start opens the quick dock, which every key
        // is pressed on (its list of rows, the Display page, mouse mode on).
        Scenario {
            fake_pads: true,
            max_depth: 7,
            ..s("dock", first_boot_done, |_| vec![playing()])
        },
        // The same in a session without gamescope: Performance and Display are greyed, with why.
        Scenario {
            fake_pads: true,
            max_depth: 4,
            ..s(
                "dockcage",
                |fx| {
                    first_boot_done(fx);
                    write(&fx.data.join("walk-cage"), "");
                },
                |_| vec![playing()],
            )
        },
        // The performance overlay at each level over the stand-in game, with fixed numbers
        // (perf::Reading::stand_in: 60 fps, 16 threads, thread 6 pinned).
        Scenario {
            fake_pads: true,
            max_depth: 3,
            ..s(
                "perf1",
                |fx| {
                    first_boot_done(fx);
                    write(&fx.data.join("dock.json"), r#"{"walk:game":{"perf":1}}"#);
                },
                |_| vec![playing()],
            )
        },
        Scenario {
            fake_pads: true,
            max_depth: 3,
            ..s(
                "perf2",
                |fx| {
                    first_boot_done(fx);
                    write(&fx.data.join("dock.json"), r#"{"walk:game":{"perf":2}}"#);
                },
                |_| vec![playing()],
            )
        },
        Scenario {
            fake_pads: true,
            max_depth: 3,
            ..s(
                "perf3",
                |fx| {
                    first_boot_done(fx);
                    write(&fx.data.join("dock.json"), r#"{"walk:game":{"perf":3}}"#);
                },
                |_| vec![playing()],
            )
        },
        // A game asking for a memory card.
        Scenario {
            fake_pads: true,
            ..s("picker", first_boot_done, |_| {
                let card = |name: &str, internal, has_save, free| zircon_console::CardOption {
                    name: name.into(),
                    internal,
                    has_save,
                    free_bytes: free,
                };
                vec![
                    playing(),
                    Ui::ChooseCard {
                        slot: 1,
                        purpose: novadisc_protocol::CardPurpose::Load,
                        options: vec![
                            card("Internal memory", true, false, 0),
                            card("Card A", false, true, 12_400_000_000),
                            card("Card B", false, false, 3_100_000_000),
                        ],
                    },
                ]
            })
        },
        // Nothing inserted: the home screen, Settings with its pages (Appearance, System,
        // Updates) and screens (Display, Sound, Controllers, Storage), the save manager.
        Scenario {
            max_depth: 10,
            ..s("empty", first_boot_done, none)
        },
        // Two installed games: their rows on the Storage page, and Delete with its confirmation.
        Scenario {
            max_depth: 14,
            ..s(
                "installs",
                |fx| {
                    first_boot_done(fx);
                    fake_installed_game(fx, "gog-1001", "Walk Game One", 3_000_000);
                    fake_installed_game(fx, "steam-1002", "Walk Game Two", 1_500_000);
                },
                none,
            )
        },
        // Saves on internal memory, one with an icon and one without: the save manager's rows.
        Scenario {
            max_depth: 9,
            ..s(
                "saves",
                |fx| {
                    first_boot_done(fx);
                    fake_save(fx, "gog-1001", "Walk Game One", Some([220, 90, 60]), 3);
                    fake_save(fx, "steam-1002", "Walk Game Two", None, 0);
                },
                none,
            )
        },
        // A card from the old format and two plain USB drives in the media folder: the save
        // manager's last column offers to format them.
        Scenario {
            max_depth: 9,
            ..s(
                "format",
                |fx| {
                    first_boot_done(fx);
                    write(
                        &fx.media.join("oldcard/card.toml"),
                        "format = 0\nid = \"0d4f2c1a-0000-4000-8000-000000000001\"\nname = \"Old Card\"\n",
                    );
                    write(
                        &fx.media.join("stick/usb-drive.toml"),
                        "model = \"Acme Flash Stick\"\nsize_bytes = 16008609792\ncontents = [\"Bazzite (iso9660)\", \"EFI (vfat)\"]\n",
                    );
                    write(
                        &fx.media.join("blank/usb-drive.toml"),
                        "model = \"Walk Blank Drive\"\nsize_bytes = 64023257088\ncontents = []\n",
                    );
                },
                none,
            )
        },
        // The display restart's question and the update screen's progress, as injected states
        // (the real flows are walked from Settings > Display; these have no flow behind them).
        s("displaykeep", first_boot_done, |_| {
            vec![Ui::DisplayKeep {
                seconds: 12,
                setting: zircon_console::display::Setting {
                    mode: Some(zircon_console::display::Mode {
                        width: 3840,
                        height: 2160,
                        hz: 120,
                    }),
                    vrr: true,
                },
            }]
        }),
        // The console restarted with a new display mode on trial (what Apply leaves behind): the
        // real "Keep this display mode?" question with its countdown.
        Scenario {
            max_depth: 1,
            ..s(
                "displaytrial",
                |fx| {
                    first_boot_done(fx);
                    write(
                        &fx.data.join("display.conf"),
                        "width=3840\nheight=2160\nrefresh=120\nvrr=1\n",
                    );
                    write(
                        &fx.data.join("display-trial.toml"),
                        "starts = 0\n[previous]\nvrr = false\n[trial]\nvrr = true\n[trial.mode]\nwidth = 3840\nheight = 2160\nhz = 120\n",
                    );
                },
                none,
            )
        },
        s("updateprogress", first_boot_done, |_| {
            let step = |step: &str, fraction| Ui::Updating {
                item: "Zircon 2026.12.1 (system)".into(),
                done: 0,
                total: 1,
                step: step.into(),
                fraction: Some(fraction),
            };
            vec![step("Copying", 0.18), step("Installing", 0.62)]
        }),
        // The memory card was pulled mid-game: the question over the paused game.
        Scenario {
            fake_pads: true,
            ..s("cardout", first_boot_done, |_| {
                vec![
                    playing(),
                    Ui::CardRemoved {
                        card: "Card A".into(),
                        slot: None,
                    },
                ]
            })
        },
        // A disc went in: the loading screen with the title as text and the disc's label, and the
        // same with the title logo.
        Scenario {
            wait_ms: 3000,
            ..s(
                "loadinglabel",
                |fx| {
                    first_boot_done(fx);
                    fake_label(&fx.data.join("walk-art/label.png"));
                },
                |fx| {
                    vec![Ui::Loading {
                        title: "Walk Game".into(),
                        art: None,
                        label: Some(fx.data.join("walk-art/label.png").display().to_string()),
                        backdrop: None,
                    }]
                },
            )
        },
        Scenario {
            wait_ms: 3000,
            ..s(
                "loadingart",
                |fx| {
                    first_boot_done(fx);
                    fake_label(&fx.data.join("walk-art/label.png"));
                    fake_title_art(&fx.data.join("walk-art/title.png"));
                    fake_backdrop(&fx.data.join("walk-art/backdrop.png"));
                },
                |fx| {
                    vec![Ui::Loading {
                        title: "Walk Game".into(),
                        art: Some(fx.data.join("walk-art/title.png").display().to_string()),
                        label: Some(fx.data.join("walk-art/label.png").display().to_string()),
                        backdrop: Some(fx.data.join("walk-art/backdrop.png").display().to_string()),
                    }]
                },
            )
        },
        // The install, with the disc's backdrop and title logo.
        Scenario {
            wait_ms: 3000,
            ..s(
                "installing",
                |fx| {
                    first_boot_done(fx);
                    fake_title_art(&fx.data.join("walk-art/title.png"));
                    fake_backdrop(&fx.data.join("walk-art/backdrop.png"));
                },
                |fx| {
                    vec![
                        Ui::Loading {
                            title: "Walk Game".into(),
                            art: Some(fx.data.join("walk-art/title.png").display().to_string()),
                            label: None,
                            backdrop: Some(
                                fx.data.join("walk-art/backdrop.png").display().to_string(),
                            ),
                        },
                        Ui::Installing {
                            title: "Walk Game".into(),
                            done: 8_200_000_000,
                            total: 36_100_000_000,
                        },
                    ]
                },
            )
        },
        // The install of a disc without art: title as text on the plain ground.
        s("installingplain", first_boot_done, |_| {
            vec![
                Ui::Loading {
                    title: "Walk Game".into(),
                    art: None,
                    label: None,
                    backdrop: None,
                },
                Ui::Installing {
                    title: "Walk Game".into(),
                    done: 8_200_000_000,
                    total: 36_100_000_000,
                },
            ]
        }),
        Scenario {
            ..s("loadingplain", first_boot_done, |_| {
                vec![Ui::Loading {
                    title: "Walk Game With A Longer Name".into(),
                    art: None,
                    label: None,
                    backdrop: None,
                }]
            })
        },
        // A game or disc still in the drive (it quit, or start-up says to wait): the home screen
        // shows its title with the Play button; A plays it. Without a backdrop the ground is the
        // blurred label, and a memory card is in (the status pill's card content).
        Scenario {
            wait_ms: 3000,
            ..s(
                "inserted",
                |fx| {
                    first_boot_done(fx);
                    fake_label(&fx.data.join("walk-art/label.png"));
                },
                |fx| {
                    vec![Ui::InsertScreen {
                        card: CardStatus::Card {
                            name: "Memory Card".into(),
                            free_bytes: 120_900_000_000,
                        },
                        disc: Some(InsertedDisc {
                            title: "Walk Game".into(),
                            art: None,
                            label: Some(fx.data.join("walk-art/label.png").display().to_string()),
                            backdrop: None,
                            wanted: None,
                        }),
                        look: look_of(fx),
                    }]
                },
            )
        },
        // The same with the disc's backdrop and title logo.
        Scenario {
            wait_ms: 3000,
            max_depth: 2,
            ..s(
                "insertedart",
                |fx| {
                    first_boot_done(fx);
                    fake_label(&fx.data.join("walk-art/label.png"));
                    fake_title_art(&fx.data.join("walk-art/title.png"));
                    fake_backdrop(&fx.data.join("walk-art/backdrop.png"));
                },
                |fx| {
                    vec![Ui::InsertScreen {
                        card: CardStatus::None,
                        disc: Some(InsertedDisc {
                            title: "Walk Game".into(),
                            art: Some(fx.data.join("walk-art/title.png").display().to_string()),
                            label: Some(fx.data.join("walk-art/label.png").display().to_string()),
                            backdrop: Some(
                                fx.data.join("walk-art/backdrop.png").display().to_string(),
                            ),
                            wanted: None,
                        }),
                        look: look_of(fx),
                    }]
                },
            )
        },
        // A notice over it, as after a game quit: clear of the Play button and both pills.
        Scenario {
            wait_ms: 3000,
            max_depth: 2,
            ..s(
                "insertedtoast",
                |fx| {
                    first_boot_done(fx);
                    fake_label(&fx.data.join("walk-art/label.png"));
                    fake_title_art(&fx.data.join("walk-art/title.png"));
                    fake_backdrop(&fx.data.join("walk-art/backdrop.png"));
                },
                |fx| {
                    vec![
                        Ui::InsertScreen {
                            card: CardStatus::None,
                            disc: Some(InsertedDisc {
                                title: "Walk Game".into(),
                                art: Some(fx.data.join("walk-art/title.png").display().to_string()),
                                label: Some(
                                    fx.data.join("walk-art/label.png").display().to_string(),
                                ),
                                backdrop: Some(
                                    fx.data.join("walk-art/backdrop.png").display().to_string(),
                                ),
                                wanted: None,
                            }),
                            look: look_of(fx),
                        },
                        Ui::Saved {
                            to: "Memory Card".into(),
                        },
                    ]
                },
            )
        },
        // A game on several discs with the next one to insert, with its art and without.
        Scenario {
            wait_ms: 3000,
            max_depth: 2,
            ..s(
                "nextdisc",
                |fx| {
                    first_boot_done(fx);
                    fake_title_art(&fx.data.join("walk-art/title.png"));
                    fake_backdrop(&fx.data.join("walk-art/backdrop.png"));
                },
                |fx| {
                    vec![Ui::InsertScreen {
                        card: CardStatus::None,
                        disc: Some(InsertedDisc {
                            title: "Walk Game".into(),
                            art: Some(fx.data.join("walk-art/title.png").display().to_string()),
                            label: None,
                            backdrop: Some(
                                fx.data.join("walk-art/backdrop.png").display().to_string(),
                            ),
                            wanted: Some([2, 3]),
                        }),
                        look: look_of(fx),
                    }]
                },
            )
        },
        Scenario {
            max_depth: 2,
            ..s("nextdiscplain", first_boot_done, |fx| {
                vec![Ui::InsertScreen {
                    card: CardStatus::None,
                    disc: Some(InsertedDisc {
                        title: "Walk Game With A Longer Name".into(),
                        art: None,
                        label: None,
                        backdrop: None,
                        wanted: Some([2, 2]),
                    }),
                    look: look_of(fx),
                }]
            })
        },
        // An update address already set (nothing listens there): Settings > Updates' "Check for
        // updates" reports it and "Update address" forgets it.
        Scenario {
            max_depth: 9,
            ..s(
                "netupdates",
                |fx| {
                    first_boot_done(fx);
                    write(
                        &fx.data.join("console.toml"),
                        "update_source = \"http://127.0.0.1:9/updates\"\n",
                    );
                },
                none,
            )
        },
        // A drive with an update address on it: the console asks before it uses it.
        Scenario {
            max_depth: 9,
            until: Some(|a| a.displayed() == Screen::Updates),
            ..s(
                "sourcedrive",
                |fx| {
                    first_boot_done(fx);
                    write(
                        &fx.media.join("walk-source/zircon-update-source.txt"),
                        "http://127.0.0.1:9/updates\n",
                    );
                },
                none,
            )
        },
        // A drive with a debugging key on it: the console asks, and Settings then shows the mode on.
        Scenario {
            max_depth: 9,
            until: Some(|a| a.displayed() == Screen::Updates),
            ..s(
                "debugdrive",
                |fx| {
                    first_boot_done(fx);
                    write(
                        &fx.media.join("walk-key/zircon-debug.pub"),
                        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKsiVGZvDkCKDDkDt1X8lWuS5 walk@example\n",
                    );
                },
                none,
            )
        },
        // The questions the new drive files ask, as the Updates screen draws them.
        s("updateask", first_boot_done, |_| {
            vec![Ui::UpdateAsk {
                question: "Allow remote debugging from this key?".into(),
                details: vec![
                    "Key SHA256:erzz+ugpS1P0Cvoi9pMokuIIsX/c5zCn9fl00jjqqMM".into(),
                    "walk@example (ssh-ed25519)".into(),
                ],
                warning: "Whoever holds this key can log in to the console until you switch it off in Settings".into(),
                yes: "Allow".into(),
                no: "Not now".into(),
            }]
        }),
        // The update PIN's question (what a system update or remote debugging asks after its yes),
        // empty, and again after a wrong try.
        s("pinask", first_boot_done, |_| {
            vec![Ui::PinAsk {
                title: "Enter the update PIN".into(),
                notice: String::new(),
            }]
        }),
        s("pinwrong", first_boot_done, |_| {
            vec![Ui::PinAsk {
                title: "Enter the update PIN".into(),
                notice: "Wrong PIN".into(),
            }]
        }),
        // A PIN is set: Settings > System > Update PIN offers Change and Turn off, each asking for
        // the current PIN (the walker types 0000 or whatever its keys leave: a wrong PIN, then the
        // third wrong one goes back to Settings).
        Scenario {
            max_depth: 8,
            ..s(
                "updatepin",
                |fx| {
                    first_boot_done(fx);
                    let stored = zircon_console::pin::make("7391").unwrap_or_default();
                    write(
                        &fx.data.join("console.toml"),
                        format!("update_pin = \"{stored}\"\n"),
                    );
                },
                none,
            )
        },
        s("updateaddress", first_boot_done, |_| {
            vec![Ui::UpdateAsk {
                question: "Fetch updates from this address?".into(),
                details: vec![
                    "https://updates.example.org/zircon".into(),
                    "Every update is checked before it installs, so the address itself needn't be trusted".into(),
                ],
                warning: String::new(),
                yes: "Use this address".into(),
                no: "Not now".into(),
            }]
        }),
        // A disc nothing on the console can run: the insert screen with its problem.
        Scenario {
            until: Some(|a| !a.ctx.problem.is_empty()),
            ..s(
                "problem",
                |fx| {
                    first_boot_done(fx);
                    write(
                        &fx.media.join("walk-disc/novadisc.toml"),
                        "novadisc = 1\nid = \"uuid:33333333-3333-4333-8333-333333333333\"\ntitle = \"Walk Disc\"\n[[launch]]\nplatform = \"linux-aarch64\"\nexec = \"walk-game\"\n",
                    );
                    write(&fx.media.join("walk-disc/game/walk-game"), "#!/bin/sh\n");
                },
                none,
            )
        },
    ]
}

// ---- the sandbox ----

/// Writes an executable stub that logs its call to the stubs' log (a stub call counts as an effect).
fn stub(dir: &Path, log: &Path, name: &str, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    write(
        &p,
        format!(
            "#!/bin/sh\necho \"{name} $*\" >> '{}'\n{body}",
            log.display()
        ),
    );
    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
}

/// Keeps the walk from reaching the real desktop: no session bus, a temporary HOME and data folder,
/// and stub commands first on PATH that only log their arguments. The sound tools remember what
/// they were set to; the compositor's output list is one made-up output.
fn sandbox(work: &Path) -> PathBuf {
    let bin = work.join("walk-stubs");
    let log = work.join("walk-stubs.log");
    let _ = std::fs::create_dir_all(&bin);
    write(&log, "");
    for n in [
        "xdg-open",
        "gio",
        "notify-send",
        "wl-copy",
        "hyprctl",
        "systemctl",
        "swaybg",
    ] {
        stub(&bin, &log, n, "");
    }
    stub(
        &bin,
        &log,
        "wlr-randr",
        "if [ $# -gt 0 ]; then exit 0; fi\ncat <<'EOF'\nWALK-1 \"Walk Monitor (WALK-1)\"\n  Enabled: yes\n  Modes:\n    1920x1080 px, 60.000000 Hz (preferred, current)\n    1280x720 px, 60.000000 Hz\n  Position: 0,0\nEOF\n",
    );
    let state = work.join("walk-sound");
    let sh = |t: &str| t.replace("@STATE@", &state.display().to_string());
    stub(
        &bin,
        &log,
        "wpctl",
        &sh(r#"vol='@STATE@.volume'; prof='@STATE@.profile'
case "$1" in
  get-volume) v=$(cat "$vol" 2>/dev/null || echo 40); awk "BEGIN{printf \"Volume: %.2f\n\", $v/100}" ;;
  set-volume) for a; do last=$a; done; echo "${last%\%}" > "$vol" ;;
  inspect) printf 'id 55, type PipeWire:Interface:Node\n    device.id = "49"\n' ;;
  set-profile) echo "$3" > "$prof" ;;
esac
"#),
    );
    stub(
        &bin,
        &log,
        "pw-dump",
        &sh(r#"p=$(cat '@STATE@.profile' 2>/dev/null || echo 7)
case $p in 7) n=output:hdmi-stereo-extra3;; 8) n=output:hdmi-surround-extra3;; *) n=output:hdmi-surround71-extra3;; esac
cat <<EOF
[{"id":49,"type":"PipeWire:Interface:Device","info":{"params":{"EnumProfile":[
{"index":0,"name":"off","available":"unknown"},
{"index":1,"name":"output:hdmi-stereo","available":"unknown"},
{"index":7,"name":"output:hdmi-stereo-extra3","available":"yes"},
{"index":8,"name":"output:hdmi-surround-extra3","available":"yes"},
{"index":9,"name":"output:hdmi-surround71-extra3","available":"yes"}],
"Profile":[{"index":$p,"name":"$n"}]}}}]
EOF
"#),
    );
    // The speaker test's player: ends at once, so a walk's screens don't change with time.
    stub(&bin, &log, "pw-cat", "");
    let _ = std::fs::create_dir_all(work.join("home"));
    let _ = std::fs::create_dir_all(work.join("cache"));
    let _ = std::fs::create_dir_all(work.join("config"));
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    // SAFETY: nothing else runs yet (the walk is the first thing main does).
    unsafe {
        std::env::set_var("PATH", path);
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/uiwalk");
        std::env::set_var("HOME", work.join("home"));
        std::env::set_var("XDG_DATA_HOME", work.join("data"));
        std::env::set_var("XDG_CACHE_HOME", work.join("cache"));
        std::env::set_var("XDG_CONFIG_HOME", work.join("config"));
        std::env::set_var("ZIRCON_TEST_LOOP_ONLY", "1"); // no real drive or disc of this machine
        std::env::set_var("SDL_AUDIO_DRIVER", "dummy");
        std::env::set_var("ICED_TEST_BACKEND", "tiny-skia");
    }
    log
}

// ---- one run of the UI ----

struct Session {
    app: App,
    rx: tokio::sync::mpsc::UnboundedReceiver<Event>,
    ui_events: usize,
    stub_log: PathBuf,
    dir: PathBuf,
}

impl Drop for Session {
    fn drop(&mut self) {
        // The console stops once its handle is gone; its folders go with it.
        let dir = self.dir.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            let _ = std::fs::remove_dir_all(dir);
        });
    }
}

impl Session {
    fn start(
        sc: &Scenario,
        work: &Path,
        n: usize,
        look: &(String, String),
        stub_log: &Path,
    ) -> Session {
        // Short paths: the console's control sockets are limited to 108 bytes.
        let dir = work.join(format!("s{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        // The made-up sound server starts over with each console (its state is in two files).
        for f in ["walk-sound.volume", "walk-sound.profile"] {
            let _ = std::fs::remove_file(work.join(f));
        }
        let fx = Fx {
            media: dir.join("media"),
            data: dir.join("data/zircon"),
            look: look.clone(),
        };
        for d in [&fx.media, &fx.data, &dir.join("run")] {
            let _ = std::fs::create_dir_all(d);
        }
        (sc.populate)(&fx);
        // The look: every scenario is also walked in it.
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(fx.data.join("console.toml"))
            .expect("console.toml");
        let _ = writeln!(f, "appearance = \"{}\"\naccent = \"{}\"", look.0, look.1);
        drop(f);
        let cfg = Config {
            console: setup::console_config(
                Paths {
                    players: Vec::new(),
                    data_dir: Some(fx.data.clone()),
                    run_dir: Some(dir.join("run")),
                    windowed: true,
                    appliance: false,
                    installer: false,
                },
                setup::walk_debug(&dir),
                true,
            ),
            media_dir: Some(fx.media.clone()),
            script: None,
            appliance: false,
            walk: true,
            fake_input: sc.fake_pads,
        };
        let (handle, rx) = console::start(cfg);
        let (mut app, _) = App::new(
            Options {
                windowed: true,
                appliance: false,
                boot: sc.boot,
                data_dir: fx.data.clone(),
                walk: true,
            },
            handle,
        );
        app.size = SIZE;
        let mut s = Session {
            app,
            rx,
            ui_events: 0,
            stub_log: stub_log.to_path_buf(),
            dir,
        };
        // The console's first screen arrives from its own thread.
        let t = Instant::now();
        // (With the boot animation up, the first screen is the one the console hasn't said yet.)
        while (s.app.displayed() == Screen::Blank || (sc.boot && s.ui_events == 0))
            && t.elapsed() < Duration::from_millis(sc.wait_ms.max(900) * 5)
        {
            s.pump(Duration::from_millis(50), Duration::from_millis(50));
        }
        if let Some(want) = sc.until {
            let t = Instant::now();
            while !want(&s.app) && t.elapsed() < Duration::from_secs(10) {
                s.pump(Duration::from_millis(50), Duration::from_millis(50));
            }
        }
        for ui in (sc.inject)(&fx) {
            let _ = s.app.apply_ui(ui);
            s.after_update();
            s.pump(Duration::from_millis(60), Duration::from_millis(30));
        }
        s.pump(Duration::from_millis(120), Duration::from_millis(60));
        s
    }

    /// Takes what the console, the pads and the input service have said, until it has been quiet
    /// for `quiet` (at most `max`).
    fn pump(&mut self, max: Duration, quiet: Duration) {
        let start = Instant::now();
        let mut last = start;
        loop {
            let mut any = false;
            while let Ok(e) = self.rx.try_recv() {
                if matches!(e, Event::Ui(_)) {
                    self.ui_events += 1;
                }
                let _ = self.app.update(Message::Event(e));
                any = true;
            }
            if any {
                self.after_update();
                last = Instant::now();
            }
            if start.elapsed() >= max || last.elapsed() >= quiet {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Pictures are decoded here instead of by tasks; fades are done.
    fn after_update(&mut self) {
        // Several rounds: a backdrop that can't be read asks for the label's blur.
        for _ in 0..3 {
            let pending = self.app.pending_images();
            if pending.is_empty() {
                break;
            }
            let mut done = Vec::new();
            for p in pending {
                let d = if let Some(src) = p.to_string_lossy().strip_suffix("#soft") {
                    images::decode_backdrop(Path::new(src))
                } else if let Some(src) = p.to_string_lossy().strip_suffix("#blurred") {
                    images::decode_blurred(Path::new(src))
                } else if p.file_name().is_some_and(|n| n == "label.png") {
                    images::decode_label(&p)
                } else {
                    images::decode(&p, LABEL_PX)
                };
                done.push((p, d));
            }
            let _ = self.app.images_done(done);
        }
        self.app.settle();
    }

    fn effects(&self) -> usize {
        let log = std::fs::metadata(&self.stub_log).map_or(0, |m| m.len() as usize);
        ACTS.load(Ordering::Relaxed) + self.ui_events + log
    }

    fn press(&mut self, key: &'static str) {
        let acts = ACTS.load(Ordering::Relaxed);
        let _ = self.app.route(key, false);
        self.app.settle();
        if ACTS.load(Ordering::Relaxed) != acts {
            // Most actions are answered with a new state: give it a moment to come before
            // calling the console quiet.
            let (seen, t) = (self.ui_events, Instant::now());
            while self.ui_events == seen && t.elapsed() < Duration::from_millis(250) {
                self.pump(Duration::from_millis(25), Duration::from_millis(25));
            }
            self.pump(Duration::from_millis(600), Duration::from_millis(100));
        } else {
            self.pump(Duration::ZERO, Duration::ZERO);
        }
    }
}

// ---- pictures ----

fn fonts() -> iced::Settings {
    iced::Settings {
        fonts: vec![
            include_bytes!("../assets/fonts/OpenSans-Light.ttf")
                .as_slice()
                .into(),
            include_bytes!("../assets/fonts/OpenSans-Regular.ttf")
                .as_slice()
                .into(),
            include_bytes!("../assets/fonts/OpenSans-SemiBold.ttf")
                .as_slice()
                .into(),
            include_bytes!("../assets/fonts/OpenSans-Bold.ttf")
                .as_slice()
                .into(),
        ],
        default_font: Font {
            family: iced::font::Family::Name(FONT_NAME),
            ..Font::DEFAULT
        },
        ..iced::Settings::default()
    }
}

/// A picture of what `element` draws, at the walk's size. iced_test only hands a snapshot out as a
/// PNG file (the name gets the renderer's), so it goes through a scratch file.
fn render(element: El<'_>, size: Size) -> Option<::image::RgbaImage> {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let mut sim = iced_test::Simulator::with_size(fonts(), size, element);
    let shot = sim.snapshot(&iced::Theme::Dark).ok()?;
    let dir = std::env::temp_dir().join(format!("uiw-shot-{}", std::process::id()));
    let stem = format!("s{}", N.fetch_add(1, Ordering::Relaxed));
    shot.matches_image(dir.join(format!("{stem}.png"))).ok()?;
    let file = std::fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with(&format!("{stem}-")))
        })?;
    let img = ::image::open(&file).ok()?.to_rgba8();
    let _ = std::fs::remove_file(file);
    Some(img)
}

/// Writes a picture as a PNG at half the simulator's (2x) resolution.
fn save_png(img: &::image::RgbaImage, path: &Path) {
    let (w, h) = img.dimensions();
    let half =
        ::image::imageops::resize(img, w / 2, h / 2, ::image::imageops::FilterType::Triangle);
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = half.save(path);
}

struct Shot {
    caption: String,
    screen: String,
    handle: image::Handle,
}

/// A contact sheet: every picture small, with its caption.
fn sheet(shots: &[&Shot], path: &Path) {
    if shots.is_empty() {
        return;
    }
    let cols = 4usize;
    let (cw, ch) = (320.0f32, 180.0f32);
    let cell_h = ch + 34.0;
    let mut col = column![].spacing(10);
    for chunk in shots.chunks(cols) {
        let mut r = row![].spacing(10);
        for s in chunk {
            r = r.push(
                column![
                    image(s.handle.clone()).width(cw).height(ch),
                    text(s.caption.clone())
                        .size(16)
                        .font(Font::with_name(FONT_NAME))
                        .width(Length::Fixed(cw)),
                ]
                .spacing(4),
            );
        }
        col = col.push(r);
    }
    let rows = shots.len().div_ceil(cols) as f32;
    let size = Size::new(
        cols as f32 * (cw + 10.0) + 10.0,
        rows * (cell_h + 10.0) + 10.0,
    );
    let el: El = iced::widget::container(col)
        .padding(10)
        .width(Length::Fill)
        .height(Length::Fill)
        .into();
    if let Some(img) = render(el, size) {
        save_png(&img, path);
    }
}

// ---- the walk ----

struct Report {
    problems: usize,
    lines: Vec<String>,
}

impl Report {
    fn line(&mut self, verdict: &str, id: &str, detail: &str) {
        let l = format!("{verdict} {id}: {detail}");
        println!("{l}");
        self.lines.push(l);
        if matches!(verdict, "WARN" | "DEAD" | "LOST" | "FAIL") {
            self.problems += 1;
        }
    }
}

struct Rules {
    skip: Regex,
    quiet: Vec<Regex>,
}

impl Rules {
    fn new() -> Rules {
        let q = |s: &str| Regex::new(s).expect("quiet pattern");
        Rules {
            // Ends the console: never pressed (every other row, Settings, saves, updates..., is walked).
            skip: q(r"#[0-9]+:(Exit|Power off|Restart)@.*\|key Return$"),
            quiet: vec![
                // X, Y and F1 (the in-game menu's combo) do nothing outside a game.
                q(r"\|key (X|Y|F1)$"),
                // The home screen with its Start menu closed: only Start does anything.
                q(r"^insert#0:Home@.*\|key (Up|Down|Return|Esc)$"),
                // The same while it asks for a set's next disc, but Back ("Not now") must work.
                q(r"^insert#0:Home\(asks for disc [0-9]+\)@.*\|key (Up|Down|Return)$"),
                // Left and Right only step a row's value; elsewhere they are not used, and a
                // stepping row that stopped stepping would show in the sheet.
                q(r"\|key (Left|Right)$"),
                // The save manager is empty (the walk has no memory cards or saves) in some
                // scenarios: no key does anything there.
                q(r"^saves#"),
                // Controllers without the input service ("empty" scenario): a note and greyed rows.
                q(r"^controls#0:The controller service isn't running@"),
                q(r"^controls#[0-9]+:@"),
                // The game running with its dock closed: only Back + Start does anything.
                q(r"^playing#0:@.*\|key (Up|Down|Return|Esc|X|Y|Tab)$"),
                // The dock's list has no use for X, Y and Start (Left and Right are quiet everywhere);
                // the Display page none for X, Y and Start.
                q(
                    r"^playing#[0-9]+:(Display|Performance|Controllers|Mouse mode|Saves|Reset game|Quit game)@.*\|key (X|Y|Tab)$",
                ),
                q(r"^playing#[0-9]+:(Frame rate|Scaling|Sharpness)@.*\|key (X|Y|Tab)$"),
                // A greyed tile (no gamescope here) answers A with its reason, nothing more.
                q(r"^playing#[0-9]+:(Performance|Display)@.*\|key Return$"),
                // The first-boot pages: Back on the first does nothing, and a single row has
                // nowhere to move to.
                q(r"^firstboot#[0-9]+:0/.*\|key Esc$"),
                q(r"^firstboot#[0-9]+:[34]/.*\|key (Up|Down)$"),
                // The installer's pages (each its own scenario): the confirmation's hold needs a
                // real held key, and single-row pages have nowhere to move to.
                q(r"^installer#0:(Hold A to erase and install|Starting)@.*\|key Return$"),
                q(r"^installer#(?:[1-9]|0:Hold A).*\|key Esc$"),
                q(
                    r"^installer#[0-9]+:(Hold A to erase and install|Starting|Look again|Restart|Preparing the drive|Copying the system[^@]*|Finishing)@.*\|key (Up|Down)$",
                ),
                q(
                    r"^installer#0:(Look again|Restart|Preparing the drive|Copying the system[^@]*|Finishing)@.*\|key Return$",
                ),
                q(r"^installer#1:Back@.*\|key Return$"),
                q(r"^installer#0:[^@]*@.*\|key Esc$"),
                // A start that is under way takes only Back.
                q(r"\(starting\)@.*\|key (Up|Down|Return|Tab)$"),
                // The card question takes no Back (it must be answered), and the "cardout"
                // scenario has no game behind its answers.
                q(r"^cardout#.*\|key Esc$"),
                q(r"^cardout#[01]:.*\|key Return$"),
                q(r"^quitting#"),
                // The loading screen (a disc went in) takes no keys.
                q(r"^loading#"),
                // Storage with no game installed lists nothing to move to or delete.
                q(r"^storage#0:No games installed@"),
                // The delete confirmation has two choices, Delete and Keep, and no list to move in.
                q(r"^storage#.*\(confirm\)@.*\|key (Up|Down)$"),
                // Display rows that step (resolution, refresh rate): Return does what Left/Right do, or nothing when greyed.
                q(r"^display#[0-9]+:(Resolution|Refresh rate)@.*\|key Return$"),
                // The injected questions have no flow behind them: answering changes nothing visible.
                q(r"^updates#"),
                q(r"^displaykeep#.*\|key (Return|Esc)$"),
                // With no update address and with debugging off, those rows only tell how to set them.
                q(r"#[0-9]+:(Update address|Remote debugging)@.*\|key Return$"),
            ],
        }
    }

    fn quiet(&self, state_key: &str, key: &str) -> bool {
        let id = format!("{state_key}|key {}", key_name(key));
        // Start only opens the home screen's Start menu; elsewhere it does nothing.
        if key == "start" && !state_key.starts_with("insert#") {
            return true;
        }
        self.quiet.iter().any(|r| r.is_match(&id))
    }

    fn skip(&self, state_key: &str, key: &str) -> bool {
        self.skip
            .is_match(&format!("{state_key}|key {}", key_name(key)))
    }
}

struct Walk<'a> {
    sc: &'a Scenario,
    work: &'a Path,
    look: &'a (String, String),
    stub_log: &'a Path,
    out: PathBuf,
    rules: Rules,
    report: Report,
    seen: HashMap<String, usize>,
    shots: Vec<Shot>,
    sessions: usize,
    restarts: usize,
    keys_pressed: usize,
}

impl Walk<'_> {
    fn session(&mut self) -> Session {
        self.sessions += 1;
        Session::start(self.sc, self.work, self.sessions, self.look, self.stub_log)
    }

    /// Notes a state reached for the first time and takes its picture.
    fn record(&mut self, s: &mut Session, path: &[&'static str]) {
        let digest = s.app.digest();
        if self.seen.contains_key(&digest) {
            return;
        }
        let n = self.seen.len();
        self.seen.insert(digest, n);
        let screen = s.app.displayed();
        // Time-driven pictures are of the moment they are taken.
        s.app.now = Instant::now();
        if let Some(img) = render(s.app.walk_view(), SIZE) {
            let (w, h) = img.dimensions();
            let h = image::Handle::from_rgba(w, h, img.as_raw().clone());
            let via = path
                .iter()
                .map(|k| key_name(k))
                .collect::<Vec<_>>()
                .join(" ");
            let file = format!("{n:03}-{}.png", screen.name());
            save_png(&img, &self.out.join("states").join(&file));
            self.shots.push(Shot {
                caption: format!(
                    "{n:03} {}{}",
                    screen.name(),
                    if via.is_empty() {
                        String::new()
                    } else {
                        format!(" < {via}")
                    }
                ),
                screen: screen.name().to_string(),
                handle: h,
            });
        }
    }

    /// A notice that is up is pictured too, fully shown.
    fn record_toast(&mut self, s: &mut Session) {
        let Some(text) = s.app.toast_text() else {
            return;
        };
        s.app.pin_toast();
        if let Some(img) = render(s.app.walk_view(), SIZE) {
            let (w, h) = img.dimensions();
            let n = self.shots.len();
            save_png(
                &img,
                &self.out.join("states").join(format!("{n:03}-toast.png")),
            );
            self.shots.push(Shot {
                caption: format!("{n:03} toast: {text}"),
                screen: "toast".into(),
                handle: image::Handle::from_rgba(w, h, img.as_raw().clone()),
            });
        }
    }

    /// Back at the state `here` after leaving it: by Back, or by starting over and replaying `path`.
    fn restore(&mut self, s: &mut Session, here: &str, path: &[&'static str]) -> bool {
        for _ in 0..3 {
            if s.app.digest() == here {
                return true;
            }
            s.press("back");
        }
        if s.app.digest() == here {
            return true;
        }
        self.restarts += 1;
        *s = self.session();
        for k in path {
            s.press(k);
        }
        if s.app.digest() == here {
            return true;
        }
        let id = format!("{}/{}", self.sc.name, here);
        self.report.line(
            "LOST",
            &id,
            &format!("could not replay the path {}", path.join(" > ")),
        );
        false
    }

    /// Presses every key on the state the session is in, follows the new states, and leaves the
    /// session where it found it. `false`: the way back was lost.
    fn explore(&mut self, s: &mut Session, path: &mut Vec<&'static str>) -> bool {
        let here = s.app.digest();
        let here_key = s.app.state_key();
        for key in KEYS {
            if self.rules.skip(&here_key, key) {
                continue;
            }
            let (eff, unknown) = (s.effects(), UNKNOWN_ACTS.load(Ordering::Relaxed));
            s.press(key);
            self.keys_pressed += 1;
            let id = format!("{}/{here_key}|key {}", self.sc.name, key_name(key));
            if UNKNOWN_ACTS.load(Ordering::Relaxed) != unknown {
                self.report
                    .line("WARN", &id, "an action nothing handles (see the log)");
            }
            let now = s.app.digest();
            if now == here {
                if s.effects() == eff && !self.rules.quiet(&here_key, key) {
                    self.report.line("DEAD", &id, "the key changed nothing");
                }
                continue;
            }
            let mut deeper = path.clone();
            deeper.push(key);
            let first = !self.seen.contains_key(&now);
            self.record(s, &deeper);
            if first && path.len() + 1 < self.sc.max_depth {
                std::mem::swap(path, &mut deeper);
                let ok = self.explore(s, path);
                std::mem::swap(path, &mut deeper);
                if !ok {
                    return false;
                }
            }
            if !self.restore(s, &here, path) {
                return false;
            }
        }
        true
    }

    fn run(mut self) -> (usize, Vec<Shot>) {
        let name = self.sc.name;
        let mut s = self.session();
        if s.app.displayed() == Screen::Blank {
            self.report
                .line("FAIL", name, "the UI did not show a first screen");
        } else {
            self.record(&mut s, &[]);
            self.record_toast(&mut s);
            let mut path = Vec::new();
            self.explore(&mut s, &mut path);
        }
        println!(
            "walk: {name} in {} screens ({} keys pressed, {} restarts)",
            self.seen.len(),
            self.keys_pressed,
            self.restarts
        );
        let mut txt = self.report.lines.join("\n");
        txt.push_str(&format!("\nwalk problems: {}\n", self.report.problems));
        write(&self.out.join("walk.txt"), txt);
        let all: Vec<&Shot> = self.shots.iter().collect();
        sheet(&all, &self.out.join("walk-sheet.png"));
        (self.report.problems, self.shots)
    }
}

/// The scenarios' names, one per line (tests/uiwalk runs one process per scenario).
pub fn names() {
    for sc in scenarios() {
        println!("{}", sc.name);
    }
}

/// One picture of each kind of screen, from the pictures the scenario walks left in `out`.
fn overview(out: &Path) {
    let mut shots: Vec<Shot> = Vec::new();
    for sc in scenarios() {
        let Ok(rd) = std::fs::read_dir(out.join(sc.name).join("states")) else {
            continue;
        };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            // "NNN-screen.png"
            let stem = f
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let screen = stem
                .split_once('-')
                .map_or(stem.as_str(), |x| x.1)
                .to_string();
            if shots.iter().any(|o| o.screen == screen) {
                continue;
            }
            if let Ok(img) = ::image::open(&f) {
                let img = img.to_rgba8();
                let (w, h) = img.dimensions();
                shots.push(Shot {
                    caption: format!("{screen} ({})", sc.name),
                    screen,
                    handle: image::Handle::from_rgba(w, h, img.into_raw()),
                });
            }
        }
    }
    let all: Vec<&Shot> = shots.iter().collect();
    sheet(&all, &out.join("walk-sheet.png"));
}

/// Walks the scenarios `ZIRCON_WALK_ONLY` names (all when empty) in the look `ZIRCON_WALK_LOOK`
/// names ("dark:red"), writing into `out`; `ZIRCON_WALK_ONLY=-` walks none and only makes the
/// look's overview sheet from what the other runs left there. Returns the exit status (0: no
/// problems).
pub fn run(out: &Path) -> i32 {
    let look = std::env::var("ZIRCON_WALK_LOOK").unwrap_or_else(|_| "dark:red".into());
    let (a, c) = look.split_once(':').unwrap_or(("dark", "white"));
    let look = (a.to_string(), c.to_string());
    // Short, for the control sockets' 108-byte limit.
    let work = std::env::temp_dir().join(format!("uiw-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::create_dir_all(&work);
    let stub_log = sandbox(&work);
    crate::gfx::set_soft(true);
    crate::widgets::set_at_rest(true);
    let _ = std::fs::create_dir_all(out);
    if std::env::var_os("ZIRCON_WALK_STRIP").is_some() {
        let n = strip::run(out, &work, &look, &stub_log);
        let _ = std::fs::remove_dir_all(&work);
        return i32::from(n != 0);
    }

    let only: Vec<String> = std::env::var("ZIRCON_WALK_ONLY")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let mut total = 0;
    for sc in scenarios() {
        if !only.is_empty() && !only.iter().any(|o| o == sc.name) {
            continue;
        }
        let w = Walk {
            sc: &sc,
            work: &work,
            look: &look,
            stub_log: &stub_log,
            out: out.join(sc.name),
            rules: Rules::new(),
            report: Report {
                problems: 0,
                lines: Vec::new(),
            },
            seen: HashMap::new(),
            shots: Vec::new(),
            sessions: 0,
            restarts: 0,
            keys_pressed: 0,
        };
        total += w.run().0;
    }
    if only.is_empty() || only == ["-"] {
        overview(out);
    }
    println!("walk problems: {total}");
    let _ = std::fs::remove_dir_all(&work);
    i32::from(total != 0)
}
