//! Windows games: Zircon's own Wine (`docs/zircon.md`, "Windows games"). A game runs as
//! `<wine>/bin/wine <game>.exe` in a prefix of its own, which is a copy of the template prefix
//! the image carries.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::Program;
use crate::session::{Exec, LaunchError, LaunchOptions, prep_err};

/// Where Zircon's Wine tree is on the console; `ZIRCON_WINE` names another one (development).
const TREE: &str = "/usr/lib/zircon/wine";
/// The template prefix the image carries; `ZIRCON_WINE_PREFIX` names another one (development).
const TEMPLATE: &str = "/usr/lib/zircon/wine-prefix";
/// The Windows user every game runs as.
pub const USER: &str = "player";
/// The versions of Wine, DXVK and vkd3d-proton, in the tree and (as a marker) in a game's prefix.
const VERSIONS: &str = "versions.toml";
/// A game's prefix holds a copy of the tree's [`VERSIONS`] under this name: the Wine it was last
/// brought up to date with.
const MARKER: &str = "zircon-wine.toml";
/// The Direct3D libraries DXVK and vkd3d-proton replace, as a `WINEDLLOVERRIDES` part: the native
/// library first (a game's own copy next to its .exe wins), Wine's own as the fallback.
const D3D_NATIVE: &str = "d3d8,d3d9,d3d10core,d3d11,dxgi,d3d12,d3d12core=n,b";

fn env_path(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(default), PathBuf::from)
}

/// Zircon's Wine tree (`ZIRCON_WINE`).
pub fn tree() -> PathBuf {
    env_path("ZIRCON_WINE", TREE)
}

/// The template prefix (`ZIRCON_WINE_PREFIX`).
pub fn template() -> PathBuf {
    env_path("ZIRCON_WINE_PREFIX", TEMPLATE)
}

/// The game's Wine prefix, in its cache dir.
pub fn prefix_dir(cache: &Path) -> PathBuf {
    cache.join("prefix")
}

/// DXVK's and vkd3d-proton's shader caches: in the cache dir, not in the save's Windows folder
/// (where DXVK would put its `.dxvk.bin`, and so on the memory card).
pub fn shader_dir(cache: &Path) -> PathBuf {
    cache.join("shaders")
}

/// The Windows user folder, in the save dir (`C:\users\player`).
fn user_dir(save: &Path) -> PathBuf {
    save.join("windows")
}

/// The user registry's copy in the save dir.
fn saved_registry(save: &Path) -> PathBuf {
    save.join("user.reg")
}

fn wine_error(m: impl Into<String>) -> LaunchError {
    LaunchError::Wine(m.into())
}

/// Checks that the Wine tree and the template are there, with a message that says what to set.
fn check_installed() -> Result<(PathBuf, PathBuf), LaunchError> {
    let (tree, template) = (tree(), template());
    if !tree.join("bin/wine").is_file() {
        return Err(wine_error(format!(
            "Zircon's Wine is missing ({}/bin/wine; set ZIRCON_WINE to its folder)",
            tree.display()
        )));
    }
    if !template.join("system.reg").is_file() {
        return Err(wine_error(format!(
            "the template Wine prefix is missing ({}; set ZIRCON_WINE_PREFIX to it)",
            template.display()
        )));
    }
    Ok((tree, template))
}

/// Copies `from` to `to` the way `cp -a --reflink=auto` does: links stay links, and on a file
/// system with reflinks the copy shares its data.
fn copy_prefix(from: &Path, to: &Path) -> Result<(), LaunchError> {
    let out = Command::new("cp")
        .args(["-a", "--reflink=auto", "--"])
        .arg(from)
        .arg(to)
        .stdin(Stdio::null())
        .output()
        .map_err(prep_err(to))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(wine_error(format!(
            "can't copy the template prefix: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

/// What every Windows program of a game gets in its environment.
pub fn env(
    prefix: &Path,
    cache: &Path,
    overrides: Option<OsString>,
) -> Vec<(&'static str, PathBuf)> {
    // No installer prompts for Mono or Gecko (the template has neither); a disc's own overrides
    // set in the environment stay.
    let mut o = overrides.unwrap_or_default();
    if !o.is_empty() {
        o.push(";");
    }
    o.push("mscoree,mshtml=d;");
    // Direct3D is DXVK's and vkd3d-proton's (in the prefix's system folders), whatever the
    // registry a save brings says.
    o.push(D3D_NATIVE);
    let shaders = shader_dir(cache);
    let mut env = vec![
        ("WINEPREFIX", prefix.to_path_buf()),
        ("WINEDLLOVERRIDES", PathBuf::from(o)),
        // Wine takes the Windows user's name from these.
        ("USER", USER.into()),
        ("LOGNAME", USER.into()),
        ("DXVK_STATE_CACHE_PATH", shaders.clone()),
        ("DXVK_SHADER_CACHE_PATH", shaders.clone()),
        ("VKD3D_SHADER_CACHE_PATH", shaders),
        ("DXVK_LOG_PATH", cache.join("dxvk-log")),
    ];
    if std::env::var_os("WINEDEBUG").is_none() {
        env.push(("WINEDEBUG", "-all".into()));
    }
    env
}

/// Variables a game never inherits: ntsync is used on its own, and fsync/esync would beat it.
pub const UNSET: [&str; 2] = ["WINEFSYNC", "WINEESYNC"];

/// A `Command` for a program of Zircon's Wine with the prefix's environment, for the tools
/// around a game (wineboot, wineserver, reg).
fn tool(bin: &str, prefix: &Path, cache: &Path) -> Command {
    let mut c = Command::new(tree().join("bin").join(bin));
    for (k, v) in env(prefix, cache, std::env::var_os("WINEDLLOVERRIDES")) {
        c.env(k, v);
    }
    for k in UNSET {
        c.env_remove(k);
    }
    c.stdin(Stdio::null());
    c
}

/// Makes sure the game's prefix exists and is as new as the Wine tree: a copy of the template
/// when there is none (never `wineboot` from scratch), brought up to date by `wineboot -u` when
/// the tree's Wine is newer than the one the prefix was last used with.
pub fn ensure_prefix(cache: &Path) -> Result<PathBuf, LaunchError> {
    let (tree, template) = check_installed()?;
    let prefix = prefix_dir(cache);
    let marker = prefix.join(MARKER);
    if !marker.is_file() || !prefix.join("system.reg").is_file() {
        // A half-made copy (a power cut) or an old prefix is replaced.
        let part = cache.join("prefix.new");
        for d in [&part, &prefix] {
            if std::fs::symlink_metadata(d).is_ok() {
                std::fs::remove_dir_all(d).map_err(prep_err(d))?;
            }
        }
        copy_prefix(&template, &part)?;
        // The template is as new as the tree it was made with.
        let versions = std::fs::read(tree.join(VERSIONS)).unwrap_or_default();
        let m = part.join(MARKER);
        std::fs::write(&m, versions).map_err(prep_err(&m))?;
        std::fs::rename(&part, &prefix).map_err(prep_err(&prefix))?;
        return Ok(prefix);
    }
    let want = std::fs::read(tree.join(VERSIONS)).unwrap_or_default();
    if std::fs::read(&marker).ok().as_deref() != Some(want.as_slice()) {
        // No display: Wine's "updating" window never shows.
        let status = tool("wineboot", &prefix, cache)
            .arg("-u")
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(prep_err(&prefix))?;
        // Let the server save what wineboot wrote before the game starts.
        let _ = tool("wineserver", &prefix, cache).arg("-w").status();
        if !status.success() {
            return Err(wine_error(format!(
                "wineboot -u couldn't update the game's prefix ({status})"
            )));
        }
        std::fs::write(&marker, want).map_err(prep_err(&marker))?;
    }
    Ok(prefix)
}

/// Sets up the prefix around the save dir and returns how to start the game in Wine.
pub(crate) fn prepare(
    program: &Program,
    opts: &LaunchOptions,
    env_out: &mut Vec<(&'static str, PathBuf)>,
) -> Result<Exec, LaunchError> {
    let cache = opts
        .cache_dir
        .as_deref()
        .ok_or_else(|| wine_error("Windows games need a cache dir for their Wine prefix"))?;
    let save = &opts.save_dir;
    // The real folder, not a link to it: Wine's working directory is always the real path, and a
    // game that compares its exe's folder with its working directory (Atelier Ryza 2 DX does,
    // to find files in its packs) must see the same text in both.
    let game_dir = std::fs::canonicalize(&opts.game_dir).unwrap_or(opts.game_dir.clone());
    let exe = game_dir.join(&program.exec);
    if !exe.is_file() {
        return Err(wine_error(format!("{} is missing", program.exec)));
    }
    let prefix = ensure_prefix(cache)?;
    let users = prefix.join("drive_c/users");
    let temp = cache.join("wine-temp");
    let user = user_dir(save);
    for d in [&temp, &shader_dir(cache), &cache.join("dxvk-log")] {
        std::fs::create_dir_all(d).map_err(prep_err(d))?;
    }
    for d in [
        "AppData/Roaming",
        "AppData/Local",
        "AppData/LocalLow",
        "Documents",
        "Saved Games",
    ] {
        let d = user.join(d);
        std::fs::create_dir_all(&d).map_err(prep_err(&d))?;
    }
    // C:\users\player is the save's Windows folder.
    let link = users.join(USER);
    match std::fs::symlink_metadata(&link) {
        Ok(m) if m.is_symlink() => std::fs::remove_file(&link).map_err(prep_err(&link))?,
        Ok(_) => std::fs::remove_dir_all(&link).map_err(prep_err(&link))?,
        Err(_) => {}
    }
    std::os::unix::fs::symlink(&user, &link).map_err(prep_err(&link))?;
    // ...but its temp folder stays in the cache (a link: save syncs skip links).
    let user_temp = user.join("AppData/Local/Temp");
    if std::fs::symlink_metadata(&user_temp).is_err() {
        std::os::unix::fs::symlink(&temp, &user_temp).map_err(prep_err(&user_temp))?;
    }
    // The registry the game wrote last time.
    let reg = saved_registry(save);
    if reg.is_file() {
        let to = prefix.join("user.reg");
        let text = std::fs::read(&reg).map_err(prep_err(&reg))?;
        std::fs::write(&to, as_player(&text)).map_err(prep_err(&to))?;
    }
    env_out.extend(env(&prefix, cache, std::env::var_os("WINEDLLOVERRIDES")));
    Ok(Exec {
        program: tree().join("bin/wine"),
        args: [exe.clone().into()]
            .into_iter()
            .chain(program.args.iter().map(Into::into))
            .collect(),
        cwd: exe.parent().unwrap_or(&opts.game_dir).to_path_buf(),
        unset: UNSET.to_vec(),
    })
}

/// `path` as a Windows program in the prefix sees it: Wine's `Z:` drive is `/`.
/// A saved registry with its folders under `C:\users\player`. Saves made before Zircon had its
/// own Wine name the user `steamuser`; left alone, the game would look for its files in a folder
/// that no longer exists and seem to have lost them.
fn as_player(reg: &[u8]) -> Vec<u8> {
    const OLD: &[u8] = b"\\\\users\\\\steamuser";
    let new = format!("\\\\users\\\\{USER}");
    let mut out = Vec::with_capacity(reg.len());
    let mut rest = reg;
    while let Some(at) = rest
        .windows(OLD.len())
        .position(|w| w.eq_ignore_ascii_case(OLD))
    {
        out.extend_from_slice(&rest[..at]);
        out.extend_from_slice(new.as_bytes());
        rest = &rest[at + OLD.len()..];
    }
    out.extend_from_slice(rest);
    out
}

fn windows_path(path: &Path) -> String {
    format!("Z:{}", path.to_string_lossy().replace('/', "\\"))
}

/// Applies the disc's registry file ("Registry files" in disc-format.md) to the game's
/// prefix before it starts, with `wine reg import`. Skipped when the same text is already in the
/// prefix; values for the user are applied every time, as the user's registry comes back from the
/// save.
pub(crate) fn apply_registry(
    program: &Program,
    opts: &LaunchOptions,
    game_env: &[(&'static str, PathBuf)],
) -> Result<(), LaunchError> {
    let (Some(rel), Some(cache)) = (&program.registry, &opts.cache_dir) else {
        return Ok(());
    };
    let fail =
        |m: String| LaunchError::Wine(format!("couldn't set the game's registry values: {m}"));
    let bytes = std::fs::read(opts.game_dir.join(rel)).map_err(|e| fail(format!("{rel}: {e}")))?;
    let disc_text = zircon_media::manifest::check_registry_file(&bytes)
        .map_err(|e| fail(format!("{rel}: {e}")))?;
    let game_dir = std::fs::canonicalize(&opts.game_dir).unwrap_or(opts.game_dir.clone());
    let text = zircon_media::manifest::registry_for_game(disc_text, &windows_path(&game_dir));
    let applied = cache.join("zircon-install.reg");
    let has_user = text.to_ascii_uppercase().contains("[HKEY_CURRENT_USER");
    if !has_user && std::fs::read_to_string(&applied).ok() == Some(text.clone()) {
        return Ok(());
    }
    let prefix = prefix_dir(cache);
    // Wine's reg import wants a .reg name.
    let pending = cache.join("zircon-install.new.reg");
    let log_path = cache.join("zircon-install.log");
    let log = std::fs::File::create(&log_path).map_err(prep_err(&log_path))?;
    let log2 = log.try_clone().map_err(prep_err(&log_path))?;
    std::fs::write(&pending, &text).map_err(prep_err(&pending))?;
    let mut cmd = tool("wine", &prefix, cache);
    // The game's own environment (its home is the save dir), so Wine makes no links to the
    // console's home in the user's folder.
    cmd.envs(game_env.iter().map(|(k, v)| (k, v)));
    cmd.args(["reg", "import"])
        .arg(windows_path(&pending))
        .stdout(log)
        .stderr(log2);
    let status = cmd.status().map_err(|e| fail(e.to_string()))?;
    // Wine's server saves the registry when it goes.
    let _ = tool("wineserver", &prefix, cache).arg("-w").status();
    if !status.success() {
        return Err(fail(format!(
            "reg import exited with {status} (log: {})",
            log_path.display()
        )));
    }
    std::fs::rename(&pending, &applied).map_err(prep_err(&applied))?;
    Ok(())
}

/// Wine's own processes in a prefix: the server and the services Wine starts around every
/// program, which end when the last program does.
const BACKGROUND: [&str; 8] = [
    "wineserver",
    "services.exe",
    "winedevice.exe",
    "explorer.exe",
    "plugplay.exe",
    "rpcss.exe",
    "svchost.exe",
    "conhost.exe",
];

/// Whether `pid` is a program of the game rather than Wine's own background process.
pub(crate) fn is_game_process(pid: i32) -> bool {
    let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else {
        return false;
    };
    !BACKGROUND.contains(&comm.trim())
}

/// Ends the prefix's Wine server (`wineserver -k`): it saves the registry, and every Wine
/// process of the game goes with it. Waits until the server is gone.
pub(crate) fn stop(cache: &Path) {
    let prefix = prefix_dir(cache);
    let _ = tool("wineserver", &prefix, cache).arg("-k").status();
    let _ = tool("wineserver", &prefix, cache).arg("-w").status();
}

/// After the game has ended: the prefix's user registry into the save dir (Wine's server has
/// written it by then). Through a `.tmp` file, which save syncs skip.
pub(crate) fn keep_registry(opts: &LaunchOptions) {
    let Some(cache) = &opts.cache_dir else { return };
    let from = prefix_dir(cache).join("user.reg");
    if !from.is_file() {
        return;
    }
    let to = saved_registry(&opts.save_dir);
    let tmp = to.with_extension("reg.tmp");
    if std::fs::copy(&from, &tmp).is_ok() {
        let _ = std::fs::rename(&tmp, &to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_games_run_as_player_with_shader_caches_off_the_card() {
        let env = env(Path::new("/c/prefix"), Path::new("/c"), None);
        let get = |k: &str| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.clone());
        assert_eq!(get("WINEPREFIX").unwrap(), Path::new("/c/prefix"));
        assert_eq!(get("USER").unwrap(), Path::new("player"));
        assert_eq!(get("LOGNAME").unwrap(), Path::new("player"));
        assert_eq!(
            get("WINEDLLOVERRIDES").unwrap(),
            Path::new("mscoree,mshtml=d;d3d8,d3d9,d3d10core,d3d11,dxgi,d3d12,d3d12core=n,b")
        );
        for k in [
            "DXVK_STATE_CACHE_PATH",
            "DXVK_SHADER_CACHE_PATH",
            "VKD3D_SHADER_CACHE_PATH",
        ] {
            assert_eq!(get(k).unwrap(), Path::new("/c/shaders"), "{k}");
        }
        // An override already set stays; ours is appended.
        let env = super::env(Path::new("/p"), Path::new("/c"), Some("dxgi=n".into()));
        assert_eq!(
            env[1].1,
            Path::new("dxgi=n;mscoree,mshtml=d;d3d8,d3d9,d3d10core,d3d11,dxgi,d3d12,d3d12core=n,b")
        );
    }

    #[test]
    fn a_missing_tree_says_what_to_set() {
        // Only where no Wine is installed (the console has one, the environment may name one).
        if tree().join("bin/wine").is_file() {
            return;
        }
        let e = check_installed().unwrap_err().to_string();
        assert!(e.contains("ZIRCON_WINE"), "{e}");
    }
}

#[cfg(test)]
mod player_tests {
    use super::as_player;

    #[test]
    fn an_old_saved_registry_points_at_player() {
        let old = br#""TEMP"="C:\\users\\steamuser\\AppData\\Local\\Temp"
"Personal"="C:\\Users\\SteamUser\\Documents"
"Other"="C:\\users\\player\\x""#;
        let new = String::from_utf8(as_player(old)).unwrap();
        assert!(!new.to_lowercase().contains("steamuser"));
        assert_eq!(new.matches(r"\\users\\player").count(), 3);
    }
}
