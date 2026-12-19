//! Choosing what to run: the launch entry of a disc this console can run, its own platform first
//! ("Choosing among several entries" in `docs/disc-format.md`).

use zircon_media::{GameManifest, Launch, Platform};

/// What a session starts: the program inside the game folder, and how it talks to the console.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Program {
    /// Relative to the game folder (`game/` on the disc).
    pub exec: String,
    /// The launch entry's arguments.
    pub args: Vec<String>,
    /// Windows programs: the disc's registry file, relative to the game folder.
    pub registry: Option<String>,
    /// A Windows program: run by Zircon's Wine.
    pub windows: bool,
    /// The game speaks the console protocol (`protocol = 0`); otherwise it is a plain program.
    pub protocol: bool,
}

impl Program {
    /// A launch entry as a program. A Windows program never gets the protocol: its arguments
    /// would have to be mapped into Wine's paths, which this console doesn't do (see
    /// `docs/zircon.md`), so it runs as a plain program.
    pub fn from_launch(l: &Launch) -> Self {
        let windows = l.platform == Platform::WindowsX86_64;
        Program {
            exec: l.exec.clone(),
            args: l.args.clone(),
            registry: l.registry.clone().filter(|_| windows),
            windows,
            protocol: l.protocol == Some(0) && !windows,
        }
    }
}

/// The launch entry chosen.
#[derive(Debug, Clone)]
pub struct Plan {
    pub program: Program,
    /// Which entry of the manifest it is.
    pub index: usize,
}

/// The disc's game can't be played here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NothingRuns {
    /// No launch entry for this console; what the disc offers, in words ("Linux x86_64").
    Platform { offers: Vec<String> },
    /// The game is laid out in parts, which the installer can't put together yet.
    Parts,
}

impl std::fmt::Display for NothingRuns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NothingRuns::Platform { offers } => write!(
                f,
                "This console can't run this disc. It offers: {}",
                offers.join(", ")
            ),
            NothingRuns::Parts => f.write_str(
                "This disc's game is packed or split in parts, which Zircon can't install yet",
            ),
        }
    }
}

/// What a launch entry needs, in words.
pub fn describe(l: &Launch) -> String {
    match l.platform {
        Platform::LinuxX86_64 => "Linux x86_64",
        Platform::WindowsX86_64 => "Windows x86_64",
        Platform::LinuxAarch64 => "Linux aarch64",
    }
    .to_string()
}

/// The entry this console runs: of the entries whose platform it runs (`linux-x86_64`,
/// `windows-x86_64` through Wine), one for its own platform (`linux-x86_64`) first, then the
/// rest, each group in manifest order.
pub fn choose(manifest: &GameManifest) -> Result<Plan, NothingRuns> {
    if !manifest.part.is_empty() {
        return Err(NothingRuns::Parts);
    }
    let native = |l: &&Launch| l.platform == Platform::LinuxX86_64;
    let entries = manifest.launch.iter().enumerate();
    let order = entries.clone().filter(|(_, l)| native(l));
    let order = order.chain(entries.filter(|(_, l)| !native(l)));
    for (index, l) in order {
        if l.platform != Platform::LinuxAarch64 {
            return Ok(Plan {
                program: Program::from_launch(l),
                index,
            });
        }
    }
    Err(NothingRuns::Platform {
        offers: manifest.launch.iter().map(describe).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest(launch: &str) -> GameManifest {
        GameManifest::parse(&format!(
            "novadisc = 1\nid = \"steam:413150\"\ntitle = \"T\"\n{launch}"
        ))
        .unwrap()
    }

    const LINUX: &str = "[[launch]]\nplatform = \"linux-x86_64\"\nexec = \"g\"\nprotocol = 0\n";
    const WINDOWS: &str = "[[launch]]\nplatform = \"windows-x86_64\"\nexec = \"g.exe\"\n";
    const AARCH64: &str = "[[launch]]\nplatform = \"linux-aarch64\"\nexec = \"g\"\n";

    #[test]
    fn a_game_in_parts_is_refused_until_it_can_be_installed() {
        let mut m = manifest("[[launch]]\nplatform = \"linux-x86_64\"\nexec = \"g\"\n");
        assert!(choose(&m).is_ok());
        m.part = toml::from_str::<std::collections::HashMap<String, Vec<_>>>(
            "part = [{ path = \"game.squashfs\", size = 1 }]",
        )
        .unwrap()
        .remove("part")
        .unwrap();
        assert_eq!(choose(&m).unwrap_err(), NothingRuns::Parts);
    }

    #[test]
    fn takes_its_own_platform_first_then_manifest_order() {
        let p = choose(&manifest(&format!("{AARCH64}{WINDOWS}{LINUX}"))).unwrap();
        assert_eq!(
            p.index, 2,
            "the Linux build, though Windows is listed first"
        );
        assert!(p.program.protocol && !p.program.windows);
        assert_eq!(
            choose(&manifest(&format!("{LINUX}{WINDOWS}")))
                .unwrap()
                .index,
            0
        );
        let p = choose(&manifest(&format!("{AARCH64}{WINDOWS}"))).unwrap();
        assert_eq!(p.index, 1);
        assert!(p.program.windows && !p.program.protocol);
    }

    #[test]
    fn says_what_the_disc_offers_when_nothing_runs() {
        let err = choose(&manifest(AARCH64)).unwrap_err();
        assert_eq!(
            err.to_string(),
            "This console can't run this disc. It offers: Linux aarch64"
        );
    }
}
