//! NovaDisc Maker: builds and checks NovaDisc media in a folder (which you then copy to a stick
//! or card, or burn). It never touches devices itself.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand, ValueEnum};
use novadisc_maker::{CheckReport, NewGame};
use novadisc_media::hash::Algo;

#[derive(Parser)]
#[command(name = "novadisc-maker", version, about = "Build NovaDisc media")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum HashArg {
    Sha1,
    Blake3,
}

#[derive(Subcommand)]
enum Cmd {
    /// Build a game disc in OUT from your own copy of the game, as the disc kit's recipe.toml
    /// says. Everyone who builds from the same kit gets the same disc id, so memory cards
    /// work across copies.
    Build {
        /// Your copy of the game: a Steam folder, a disc image, a ROM or extracted files. Repeat
        /// it for games that come in parts, if the kit asks for them
        #[arg(long, required = true)]
        from: Vec<PathBuf>,
        /// The disc kit (a folder with recipe.toml)
        kit: PathBuf,
        /// Where to build: an empty folder or a freshly formatted drive
        out: PathBuf,
    },
    /// Lay out a game disc in OUT (which must not exist or be empty)
    NewGame {
        out: PathBuf,
        /// The game's name; from a GOG copy (--from), its own name when not given
        #[arg(long)]
        title: Option<String>,
        /// The game's version on this disc, e.g. 1.6.15 (change it whenever game/ changes)
        #[arg(long)]
        version: Option<String>,
        /// A launch entry: platform=linux-x86_64,exec=Game[,protocol=0].
        /// Repeat for several; the first is the default. From a GOG copy of
        /// a Windows game, GOG's own start task when not given
        #[arg(long = "launch")]
        launch: Vec<String>,
        /// Copy the game files from this folder into OUT/game
        #[arg(long)]
        from: Option<PathBuf>,
        /// The game's id, e.g. steam:413150 (reburns and copies of a title must share it; see
        /// `id`); default: a new uuid: id for a game from no store
        #[arg(long)]
        id: Option<String>,
        /// This disc of a set, as N/TOTAL (e.g. 1/2)
        #[arg(long)]
        disc: Option<String>,
        /// A square PNG, 256 to 1024 px, for art/icon.png. Without it, the icon of a Windows
        /// launch entry's .exe is used when it has one
        #[arg(long)]
        icon: Option<PathBuf>,
    },
    /// Download your own copy of a GOG game with gogdl (from Heroic Games Launcher, logged in to
    /// GOG), into a new folder inside DIR; or list your GOG library with --list
    Fetch {
        /// The game, as gog:<product id> (see --list)
        game: Option<String>,
        /// The folder to download into (the game gets its own folder inside)
        dir: Option<PathBuf>,
        /// List your GOG library (as Heroic last saw it) instead
        #[arg(long)]
        list: bool,
        /// windows or linux
        #[arg(long, default_value = "windows")]
        platform: String,
        #[arg(long, default_value = "en-US")]
        lang: String,
        /// The gogdl program (default: NOVADISC_GOGDL, PATH, or Heroic's own)
        #[arg(long)]
        gogdl: Option<PathBuf>,
        /// gogdl's login file (default: Heroic's)
        #[arg(long)]
        gog_auth: Option<PathBuf>,
    },
    /// Lay out a video disc (/NDISC/disc.json) in OUT, one title per .mkv in --from (sorted by
    /// name), with the automatic menu
    NewVideo {
        out: PathBuf,
        #[arg(long)]
        title: String,
        #[arg(long)]
        from: Option<PathBuf>,
        #[arg(long)]
        id: Option<String>,
    },
    /// Print the store id of a copy of a game (a GOG install, a Steam install folder), when the
    /// copy says; otherwise say how to find it by hand
    Id { copy: PathBuf },
    /// Print the registry file a GOG copy's installer would have written (from its
    /// goggame-<id>.script), with {game} for the game folder: for a kit's extra/ folder
    Registry { copy: PathBuf },
    /// Print the hash of every file of a copy as recipe lines (for a kit's recipe.toml)
    Hashes {
        dir: PathBuf,
        #[arg(long, value_enum, default_value = "blake3")]
        algo: HashArg,
    },
    /// Check a game disc, video disc or memory card: the manifest, that every launch target
    /// exists in game/, the art sizes; a video disc's streams and menus. Exit status 1 when the
    /// disc has a defect.
    Check {
        root: PathBuf,
        /// Video discs: also require a standard disc (only baseline codecs, empty `requires`),
        /// which every player plays
        #[arg(long)]
        standard: bool,
    },
    /// Video discs: show the `requires` their streams call for (codecs beyond the baseline),
    /// read from the MKVs; --write puts it in disc.json
    Requires {
        root: PathBuf,
        #[arg(long)]
        write: bool,
    },
    /// Make ROOT (e.g. a freshly formatted stick) a memory card
    Card {
        root: PathBuf,
        #[arg(long, default_value = "Memory Card")]
        name: String,
    },
}

/// Where `new-game` puts a GOG copy's registry file, in `game/`.
const GOG_REGISTRY: &str = "novadisc-registry.reg";

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<bool> {
    match cli.cmd {
        Cmd::Build { from, kit, out } => {
            use novadisc_media::recipe::Progress;
            let built = novadisc_maker::build_disc(
                &kit,
                &from,
                &out,
                |line| println!("  prepare | {line}"),
                |step| match step {
                    Progress::Identifying => println!("checking your copy of the game..."),
                    Progress::Unpacking => println!("unpacking the game..."),
                    Progress::Preparing {
                        message,
                        done: Some(done),
                        total: Some(total),
                    } if total > 0 => println!("  {message}: {}%", done * 100 / total),
                    Progress::Preparing { message, .. } => println!("  {message}"),
                    Progress::Checking => println!("checking the disc..."),
                },
            )?;
            if let Some(line) =
                novadisc_maker::icon::add_exe_fallback(&out, &built.manifest.launch)?
            {
                println!("{line}");
            }
            println!(
                "built \"{}\" ({}) from {} in {}",
                built.manifest.title,
                built.manifest.id,
                built.input,
                out.display()
            );
            check(&out, false)
        }
        Cmd::NewGame {
            out,
            title,
            version,
            launch,
            from,
            id,
            disc,
            icon,
        } => {
            let disc = disc
                .map(|d| -> Result<[u32; 2]> {
                    let (n, total) = d
                        .split_once('/')
                        .ok_or_else(|| anyhow::anyhow!("--disc is N/TOTAL"))?;
                    Ok([n.parse()?, total.parse()?])
                })
                .transpose()?;
            let mut launch = launch
                .iter()
                .map(|l| novadisc_maker::parse_launch(l))
                .collect::<Result<Vec<_>>>()?;
            let gog = from.as_deref().and_then(novadisc_maker::gog::read_info);
            let mut extra = Vec::new();
            let mut id = id;
            if let Some(g) = &gog {
                id.get_or_insert_with(|| format!("gog:{}", g.id));
                if launch.is_empty() {
                    let play = g.play.as_ref().ok_or_else(|| {
                        anyhow::anyhow!("the GOG copy names no start task: give --launch")
                    })?;
                    if !play.path.to_lowercase().ends_with(".exe") {
                        anyhow::bail!(
                            "GOG starts \"{}\", a Linux program: give --launch",
                            play.path
                        );
                    }
                    let copy = from.as_deref().expect("a GOG copy comes from --from");
                    let exec =
                        novadisc_maker::gog::real_path(copy, &play.path).ok_or_else(|| {
                            anyhow::anyhow!("GOG's start task \"{}\" isn't in the copy", play.path)
                        })?;
                    let mut entry = novadisc_maker::parse_launch(&format!(
                        "platform=windows-x86_64,exec={exec}"
                    ))?;
                    entry.args = novadisc_maker::split_args(&play.arguments);
                    let mut skipped = Vec::new();
                    if let Some(reg) = novadisc_maker::gog::registry_file(copy, &mut skipped) {
                        entry.registry = Some(GOG_REGISTRY.into());
                        extra.push((GOG_REGISTRY.to_string(), reg.into_bytes()));
                        println!("registry: game/{GOG_REGISTRY} (from GOG's install script)");
                    }
                    for line in skipped {
                        println!("registry: left out {line}");
                    }
                    println!(
                        "launch: windows-x86_64 {exec}{} (GOG's start task)",
                        if entry.args.is_empty() {
                            String::new()
                        } else {
                            format!(" {}", entry.args.join(" "))
                        }
                    );
                    launch.push(entry);
                    for line in play.unsupported() {
                        println!("warning: {line}");
                    }
                }
            }
            if launch.is_empty() {
                anyhow::bail!("give at least one --launch");
            }
            let title = match (title, &gog) {
                (Some(t), _) => t,
                (None, Some(g)) => g.title.clone(),
                (None, None) => anyhow::bail!("give --title"),
            };
            let manifest = novadisc_maker::new_game(
                &out,
                NewGame {
                    title,
                    version,
                    id,
                    disc,
                    launch,
                    from,
                    icon,
                    extra,
                },
                |line| println!("{line}"),
            )?;
            println!(
                "made game disc \"{}\" ({}) in {}",
                manifest.title,
                manifest.id,
                out.display()
            );
            check(&out, false)
        }
        Cmd::Registry { copy } => {
            let mut skipped = Vec::new();
            let reg = novadisc_maker::gog::registry_file(&copy, &mut skipped);
            for line in &skipped {
                eprintln!("left out {line}");
            }
            match reg {
                Some(r) => {
                    print!("{r}");
                    Ok(true)
                }
                None => {
                    eprintln!("{}: no registry values to set", copy.display());
                    Ok(false)
                }
            }
        }
        Cmd::Fetch {
            game,
            dir,
            list,
            platform,
            lang,
            gogdl,
            gog_auth,
        } => {
            use novadisc_maker::gog;
            if list {
                for g in gog::heroic_library()? {
                    let linux = if g.linux_native {
                        "  (Linux build too)"
                    } else {
                        ""
                    };
                    println!("gog:{}  {}{linux}", g.id, g.title);
                }
                return Ok(true);
            }
            let game = game.ok_or_else(|| anyhow::anyhow!("which game? gog:<id> (see --list)"))?;
            let dir = dir.ok_or_else(|| anyhow::anyhow!("where to? give a folder"))?;
            let id = game
                .strip_prefix("gog:")
                .ok_or_else(|| anyhow::anyhow!("only GOG games so far: gog:<id>"))?;
            let gogdl = gog::find_gogdl(gogdl.as_deref())?;
            let auth = gog::find_auth(gog_auth.as_deref())?;
            let got = gog::fetch(&gogdl, &auth, id, &platform, &lang, &dir)?;
            println!("downloaded to {}", got.display());
            println!(
                "next: novadisc-maker new-game <out> --from \"{}\"",
                got.display()
            );
            Ok(true)
        }
        Cmd::NewVideo {
            out,
            title,
            from,
            id,
        } => {
            let Some(from) = from else {
                bail!("--from has no .mkv files: a video disc needs at least one title")
            };
            let v = novadisc_maker::new_video(&out, &title, &from, id, |_, _| {})?;
            for i in &v.issues {
                println!("{i}");
            }
            println!(
                "made video disc \"{}\" ({}, {} titles) in {}",
                v.title,
                v.id,
                v.titles,
                out.display()
            );
            check(&out, false)
        }
        Cmd::Hashes { dir, algo } => {
            let algo = match algo {
                HashArg::Sha1 => Algo::Sha1,
                HashArg::Blake3 => Algo::Blake3,
            };
            for line in novadisc_maker::hash_lines(&dir, algo)? {
                println!("{line}");
            }
            Ok(true)
        }
        Cmd::Check { root, standard } => check(&root, standard),
        Cmd::Requires { root, write } => {
            let (req, used, issues) = novadisc_maker::requires(&root)?;
            for i in &issues {
                println!("{i}");
            }
            println!("streams use: {}", used.join(", "));
            println!(
                "requires: {}",
                if req.is_empty() {
                    "nothing (a standard disc)".to_string()
                } else {
                    req.join(", ")
                }
            );
            if write {
                let file = root.join("NDISC/disc.json");
                let file = if file.is_file() {
                    file
                } else {
                    root.join("disc.json")
                };
                novadisc_maker::set_requires(&file, &req)?;
                println!("wrote {}", file.display());
            }
            Ok(issues.is_empty())
        }
        Cmd::Id { copy } => match novadisc_maker::store_id::detect(&copy) {
            Ok(id) => {
                println!("{id}");
                Ok(true)
            }
            Err(why) => {
                eprintln!("{why}");
                Ok(false)
            }
        },
        Cmd::Card { root, name } => {
            let card = novadisc_maker::make_card(&root, &name)?;
            println!(
                "made memory card \"{name}\" ({}) at {}",
                card.id,
                root.display()
            );
            Ok(true)
        }
    }
}

/// Prints [`novadisc_maker::check`]'s report; `standard` also requires a standard video disc.
fn check(root: &Path, standard: bool) -> Result<bool> {
    let r: CheckReport = novadisc_maker::check(root)?;
    for l in &r.lines {
        println!("{l}");
    }
    println!("{}", if r.ok { "OK" } else { "FAILED" });
    if !standard {
        return Ok(r.ok);
    }
    match r.standard {
        None => bail!("--standard is for video discs"),
        Some(true) => {
            println!("a standard disc: baseline codecs only, every NovaDisc player plays it");
            Ok(r.ok)
        }
        Some(false) => Ok(false),
    }
}
