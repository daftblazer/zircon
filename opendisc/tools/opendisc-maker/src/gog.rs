//! GOG copies: what a copy's `goggame-<id>.info` says (title, how the game starts), the owner's
//! library as Heroic Games Launcher keeps it, and downloads through `gogdl` (Heroic's GOG
//! downloader, a separate program the owner installs; it keeps its own login). See
//! docs/store-sources.md.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

/// The game a GOG copy holds, from its `goggame-<id>.info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GogInfo {
    pub id: String,
    pub title: String,
    /// The primary play task, if the copy has one.
    pub play: Option<PlayTask>,
}

/// How GOG's launcher starts the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayTask {
    /// Relative to the copy, with `/` separators.
    pub path: String,
    pub arguments: String,
    /// Relative to the copy, with `/` separators; empty when not given.
    pub working_dir: String,
}

impl PlayTask {
    /// What an Open Game Disc launch entry can't say about this task (it always starts in the
    /// program's own folder), as lines for the person making the disc.
    pub fn unsupported(&self) -> Vec<String> {
        let mut out = Vec::new();
        let exe_dir = self.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        if !self.working_dir.is_empty() && !self.working_dir.eq_ignore_ascii_case(exe_dir) {
            out.push(format!(
                "GOG starts it in the folder \"{}\", not the program's own folder \"{exe_dir}\"",
                self.working_dir
            ));
        }
        out
    }
}

/// The registry file for a disc (see "Registry files" in disc-format.md) holding the values
/// GOG's installer writes: the `setRegistry` actions of every `goggame-*.script` in the copy (or
/// its `game/`), with `{app}` written as `{game}`. `None` when there are none. Values under other
/// roots than `Software`, with another placeholder or of a type other than string and dword are
/// left out, each with a line in `skipped`.
pub fn registry_file(copy: &Path, skipped: &mut Vec<String>) -> Option<String> {
    let mut scripts: Vec<PathBuf> = [copy.to_path_buf(), copy.join("game")]
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|r| r.flatten().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("goggame-") && n.ends_with(".script"))
        })
        .collect();
    scripts.sort();
    let mut body = String::new();
    for text in scripts
        .iter()
        .filter_map(|p| std::fs::read_to_string(p).ok())
    {
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        for a in json["actions"].as_array().into_iter().flatten() {
            if a["install"]["action"] == "Execute" {
                // A helper installer (The Witcher's writes its folder and language this way):
                // what it sets up is unknown here.
                let exe = a["install"]["arguments"]["executable"]
                    .as_str()
                    .unwrap_or("?");
                skipped.push(format!(
                    "GOG's installer also runs {exe}: find what it sets up (registry values, \
                     libraries) and put that in a kit"
                ));
                continue;
            }
            if a["install"]["action"] != "setRegistry" {
                continue;
            }
            match reg_lines(&a["install"]["arguments"]) {
                Ok(lines) => body.push_str(&lines),
                Err(why) => skipped.push(why),
            }
        }
    }
    (!body.is_empty()).then(|| format!("Windows Registry Editor Version 5.00\r\n{body}"))
}

/// One `setRegistry` action as `.reg` lines: the key in both the 64-bit and the 32-bit
/// (`Wow6432Node`) view for machine values (GOG's installers are 32-bit programs and a game reads
/// whichever view matches its own build).
fn reg_lines(args: &serde_json::Value) -> Result<String, String> {
    let s = |k: &str| args[k].as_str().unwrap_or("").to_string();
    let (root, subkey, name) = (s("root"), s("subkey"), s("valueName"));
    let what = format!("{root}\\{subkey} {name}");
    let rest =
        strip_ci(&subkey, "Software\\").ok_or_else(|| format!("{what}: not under Software"))?;
    let fill = |v: &str| -> Result<String, String> {
        let v = escape(v).replace("{app}", "{game}");
        if v.replace("{game}", "").contains('{') {
            return Err(format!("{what}: a placeholder the disc can't fill"));
        }
        Ok(v)
    };
    let data = match s("valueType").as_str() {
        "string" => format!("\"{}\"", fill(&s("valueData"))?),
        "dword" => {
            let d = &args["valueData"];
            let n = d
                .as_u64()
                .or_else(|| d.as_str().and_then(|t| t.trim().parse().ok()))
                .and_then(|n| u32::try_from(n).ok())
                .ok_or_else(|| format!("{what}: not a dword"))?;
            format!("dword:{n:08x}")
        }
        other => return Err(format!("{what}: type \"{other}\" not supported")),
    };
    let name = if name.is_empty() {
        "@".to_string()
    } else {
        format!("\"{}\"", fill(&name)?)
    };
    if rest.contains('{') {
        return Err(format!("{what}: a placeholder the disc can't fill"));
    }
    let keys = match root.as_str() {
        "HKEY_LOCAL_MACHINE" => vec![
            format!("HKEY_LOCAL_MACHINE\\Software\\{rest}"),
            format!("HKEY_LOCAL_MACHINE\\Software\\Wow6432Node\\{rest}"),
        ],
        "HKEY_CURRENT_USER" => vec![format!("HKEY_CURRENT_USER\\Software\\{rest}")],
        _ => return Err(format!("{what}: root not supported")),
    };
    Ok(keys
        .iter()
        .map(|k| format!("\r\n[{k}]\r\n{name}={data}\r\n"))
        .collect())
}

fn escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn strip_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

/// GOG's paths come as `a//b`, `a\b` or `./a`; this makes them plain `a/b`.
fn clean_path(p: &str) -> String {
    p.replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect::<Vec<_>>()
        .join("/")
}

/// `rel` (with `/` separators) as the copy actually spells it: GOG's tasks are written for
/// Windows, which ignores case (`system/DeusEx.exe` for `System/DeusEx.exe`). `None` when no file
/// matches.
pub fn real_path(copy: &Path, rel: &str) -> Option<String> {
    let found = opendisc_media::recipe::find_ignoring_case(copy, rel)?;
    let rel = found.strip_prefix(copy).ok()?;
    Some(rel.to_string_lossy().into_owned())
}

/// Reads the copy's `goggame-<id>.info` (the base game's: when there are several, the one whose
/// `gameId` is its own `rootGameId`). GOG's Linux copies keep it in their `game/` folder, next to
/// a `start.sh`; their play task is then relative to `game/`. `None` when the copy isn't a GOG
/// copy.
pub fn read_info(copy: &Path) -> Option<GogInfo> {
    read_info_in(copy)
        .or_else(|| {
            let mut i = read_info_in(&copy.join("game"))?;
            if let Some(p) = &mut i.play {
                p.path = format!("game/{}", p.path);
                p.working_dir = match p.working_dir.as_str() {
                    "" => String::new(),
                    w => format!("game/{w}"),
                };
            }
            Some(i)
        })
        .or_else(|| gameinfo(&std::fs::read_to_string(copy.join("gameinfo")).ok()?))
}

/// A Linux copy's `gameinfo`: the name, versions, language, then the product id, one per line.
/// It names no start task.
fn gameinfo(text: &str) -> Option<GogInfo> {
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let id = *lines.get(4)?;
    (!id.is_empty() && id.bytes().all(|c| c.is_ascii_digit())).then(|| GogInfo {
        id: id.to_string(),
        title: lines[0].to_string(),
        play: None,
    })
}

fn read_info_in(copy: &Path) -> Option<GogInfo> {
    let mut infos: Vec<serde_json::Value> = std::fs::read_dir(copy)
        .ok()?
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("goggame-") && n.ends_with(".info")
        })
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|t| serde_json::from_str(&t).ok())
        .collect();
    let base = if infos.len() == 1 {
        infos.remove(0)
    } else {
        infos
            .into_iter()
            .find(|j| j["gameId"].is_string() && j["gameId"] == j["rootGameId"])?
    };
    from_info(&base)
}

fn from_info(j: &serde_json::Value) -> Option<GogInfo> {
    let id = j["gameId"].as_str()?.to_string();
    let title = j["name"].as_str()?.trim().to_string();
    let tasks = j["playTasks"].as_array().cloned().unwrap_or_default();
    let is_game = |t: &&serde_json::Value| {
        t["type"] == "FileTask" && t["category"].as_str().unwrap_or("game") == "game"
    };
    let primary = tasks
        .iter()
        .filter(is_game)
        .find(|t| t["isPrimary"] == true)
        .or_else(|| tasks.iter().find(is_game));
    let play = primary.and_then(|t| {
        Some(PlayTask {
            path: clean_path(t["path"].as_str()?),
            arguments: t["arguments"].as_str().unwrap_or("").to_string(),
            working_dir: clean_path(t["workingDir"].as_str().unwrap_or("")),
        })
    });
    Some(GogInfo { id, title, play })
}

/// Heroic's config folders: the native package's and the Flatpak's.
fn heroic_dirs() -> Vec<PathBuf> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    vec![
        config.join("heroic"),
        home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic"),
    ]
}

/// One game of the owner's GOG library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryGame {
    pub id: String,
    pub title: String,
    pub linux_native: bool,
}

/// The owner's GOG library as Heroic last saw it (its store cache).
pub fn heroic_library() -> Result<Vec<LibraryGame>> {
    let file = heroic_dirs()
        .into_iter()
        .map(|d| d.join("store_cache/gog_library.json"))
        .find(|p| p.is_file())
        .context(
            "no GOG library from Heroic Games Launcher here: install Heroic, log in to GOG in it \
             and open the library once",
        )?;
    let text = std::fs::read_to_string(&file).with_context(|| file.display().to_string())?;
    library_from_cache(&text).with_context(|| format!("reading {}", file.display()))
}

fn library_from_cache(text: &str) -> Result<Vec<LibraryGame>> {
    let j: serde_json::Value = serde_json::from_str(text)?;
    let games = j["games"].as_array().context("no games list")?;
    let mut out: Vec<LibraryGame> = games
        .iter()
        .filter_map(|g| {
            let id = g["app_name"].as_str()?;
            // Galaxy's own redistributables are listed like a game.
            (id.bytes().all(|c| c.is_ascii_digit())).then(|| LibraryGame {
                id: id.to_string(),
                title: g["title"].as_str().unwrap_or(id).to_string(),
                linux_native: g["is_linux_native"] == true,
            })
        })
        .collect();
    out.sort_by_key(|g| g.title.to_lowercase());
    Ok(out)
}

/// The `gogdl` program: `--gogdl`, `OPENDISC_GOGDL`, `gogdl` on `PATH`, or the one inside a
/// Heroic install.
pub fn find_gogdl(given: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = given {
        return Ok(p.to_path_buf());
    }
    if let Some(p) = std::env::var_os("OPENDISC_GOGDL") {
        return Ok(p.into());
    }
    let on_path = std::env::var_os("PATH")
        .map(|p| {
            std::env::split_paths(&p)
                .map(|d| d.join("gogdl"))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let heroic = [
        "/opt/Heroic/resources/app.asar.unpacked/build/bin/x64/linux/gogdl",
        "/usr/lib/heroic/resources/app.asar.unpacked/build/bin/x64/linux/gogdl",
    ]
    .map(PathBuf::from);
    on_path
        .into_iter()
        .chain(heroic)
        .find(|p| p.is_file())
        .context(
            "gogdl not found: install Heroic Games Launcher (it brings gogdl), or give its path \
             with --gogdl or OPENDISC_GOGDL",
        )
}

/// The login `gogdl` uses: `--gog-auth`, or the one Heroic keeps after you log in to GOG in it.
pub fn find_auth(given: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = given {
        return Ok(p.to_path_buf());
    }
    heroic_dirs()
        .into_iter()
        .map(|d| d.join("gog_store/auth.json"))
        .find(|p| p.is_file())
        .context("no GOG login found: log in to GOG in Heroic Games Launcher, or give gogdl's auth file with --gog-auth")
}

/// Downloads the owner's copy of GOG game `id` for `platform` (`windows` or `linux`) into a new
/// folder inside `parent`, and returns that folder. Base game only, in `lang`.
pub fn fetch(
    gogdl: &Path,
    auth: &Path,
    id: &str,
    platform: &str,
    lang: &str,
    parent: &Path,
) -> Result<PathBuf> {
    if !id.bytes().all(|c| c.is_ascii_digit()) || id.is_empty() {
        bail!("a GOG product id is a number, like gog:1454315831");
    }
    std::fs::create_dir_all(parent).with_context(|| parent.display().to_string())?;
    // gogdl joins a relative --path onto itself ("./Game/./Game/...") and fails mid-download.
    let parent = &std::fs::canonicalize(parent).with_context(|| parent.display().to_string())?;
    let before: Vec<PathBuf> = subdirs(parent);
    // gogdl remembers what it downloaded (manifests in its config folder) and skips a game it
    // thinks is there, even after that folder was deleted. A fresh state folder per fetch makes
    // every fetch a full download.
    let state = parent.join(format!(".gogdl-state-{id}"));
    let _ = std::fs::remove_dir_all(&state);
    std::fs::create_dir_all(&state).with_context(|| state.display().to_string())?;
    let status = Command::new(gogdl)
        .env("GOGDL_CONFIG_PATH", &state)
        .arg("--auth-config-path")
        .arg(auth)
        .args([
            "download",
            id,
            "--platform",
            platform,
            "--skip-dlcs",
            "--lang",
            lang,
        ])
        .arg("--path")
        .arg(parent)
        .status()
        .with_context(|| format!("running {}", gogdl.display()));
    let _ = std::fs::remove_dir_all(&state);
    let status = status?;
    if !status.success() {
        bail!("gogdl failed ({status})");
    }
    // gogdl makes a folder named after the game; find the one holding this game.
    subdirs(parent)
        .into_iter()
        .find(|d| read_info(d).is_some_and(|i| i.id == id) && !before.contains(d))
        .or_else(|| {
            subdirs(parent)
                .into_iter()
                .find(|d| read_info(d).is_some_and(|i| i.id == id))
        })
        .context("gogdl finished, but no folder with the game's goggame info appeared")
}

fn subdirs(p: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(p)
        .map(|r| {
            r.flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_primary_game_task_is_read_and_paths_cleaned() {
        let j = serde_json::json!({
            "gameId": "1207658995", "rootGameId": "1207658995", "name": "Deus Ex GOTY",
            "playTasks": [
                {"category": "document", "type": "FileTask", "path": "Manual.pdf", "isPrimary": true},
                {"category": "game", "isPrimary": true, "type": "FileTask",
                 "path": "system/DeusEx.exe", "workingDir": "system"},
                {"category": "game", "type": "FileTask", "arguments": "-safe",
                 "path": "system//DeusEx.exe", "workingDir": "system"}
            ]
        });
        let i = from_info(&j).unwrap();
        assert_eq!(i.id, "1207658995");
        assert_eq!(i.title, "Deus Ex GOTY");
        let p = i.play.unwrap();
        assert_eq!(p.path, "system/DeusEx.exe");
        assert!(p.unsupported().is_empty());
    }

    #[test]
    fn another_working_dir_is_reported() {
        let p = PlayTask {
            path: "bin\\game.exe".replace('\\', "/"),
            arguments: "-nolauncher".into(),
            working_dir: clean_path(".\\"),
        };
        assert!(p.unsupported().is_empty());
        let p = PlayTask {
            path: "bin/game.exe".into(),
            arguments: String::new(),
            working_dir: "data".into(),
        };
        assert_eq!(p.unsupported().len(), 1);
    }

    #[test]
    fn the_base_game_info_wins_over_dlc_infos() {
        let d = tempfile::tempdir().unwrap();
        let info = |id: &str, root: &str, name: &str| {
            serde_json::json!({"gameId": id, "rootGameId": root, "name": name, "playTasks": []})
                .to_string()
        };
        std::fs::write(d.path().join("goggame-2.info"), info("2", "1", "DLC")).unwrap();
        std::fs::write(d.path().join("goggame-1.info"), info("1", "1", "Base")).unwrap();
        assert_eq!(read_info(d.path()).unwrap().title, "Base");
    }

    #[test]
    fn linux_copies_are_read_from_game_or_gameinfo() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("gameinfo"),
            "SteamWorld Heist\n2.1\n26995\nen-US\n1668986402\n1668986402\n664322693\n",
        )
        .unwrap();
        let i = read_info(d.path()).unwrap();
        assert_eq!(
            (i.id.as_str(), i.title.as_str()),
            ("1668986402", "SteamWorld Heist")
        );
        assert!(i.play.is_none());
        std::fs::create_dir(d.path().join("game")).unwrap();
        let info = serde_json::json!({"gameId": "7", "rootGameId": "7", "name": "Bg",
            "playTasks": [{"category": "game", "isPrimary": true, "type": "FileTask", "path": "BaldursGate"}]});
        std::fs::write(d.path().join("game/goggame-7.info"), info.to_string()).unwrap();
        let p = read_info(d.path()).unwrap().play.unwrap();
        assert_eq!(p.path, "game/BaldursGate");
    }

    #[test]
    fn task_paths_get_the_copys_own_spelling() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("System")).unwrap();
        std::fs::write(d.path().join("System/DeusEx.exe"), b"MZ").unwrap();
        assert_eq!(
            real_path(d.path(), "system/deusex.exe").as_deref(),
            Some("System/DeusEx.exe")
        );
        assert_eq!(real_path(d.path(), "system/other.exe"), None);
    }

    #[test]
    fn heroics_library_cache_lists_games_not_redistributables() {
        let cache = r#"{"games": [
            {"app_name": "gog-redist", "title": "Galaxy Common Redistributables"},
            {"app_name": "1440148836", "title": "Fallout", "is_linux_native": false},
            {"app_name": "1207666353", "title": "Baldur's Gate", "is_linux_native": true}
        ]}"#;
        let l = library_from_cache(cache).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].title, "Baldur's Gate");
        assert!(l[0].linux_native);
    }

    #[test]
    fn the_installers_registry_values_become_a_disc_registry_file() {
        let d = tempfile::tempdir().unwrap();
        let script = r#"{"actions": [
            {"install": {"action": "savePath", "arguments": {"savePath": "{userdocs}/My Games/Fallout3"}}},
            {"install": {"action": "setRegistry", "arguments": {"root": "HKEY_LOCAL_MACHINE",
                "subkey": "Software\\Bethesda Softworks\\Fallout3", "valueData": "{app}\\",
                "valueName": "Installed Path", "valueType": "string"}}},
            {"install": {"action": "setRegistry", "arguments": {"root": "HKEY_LOCAL_MACHINE",
                "subkey": "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\X",
                "valueData": "{uninstallexe}", "valueName": "UninstallString", "valueType": "string"}}},
            {"install": {"action": "setRegistry", "arguments": {"root": "HKEY_CURRENT_USER",
                "subkey": "Software\\X", "valueData": 7, "valueName": "", "valueType": "dword"}}},
            {"install": {"action": "Execute", "arguments": {"executable": "helper.exe"}}}
        ]}"#;
        std::fs::write(d.path().join("goggame-1454315831.script"), script).unwrap();
        let mut skipped = Vec::new();
        let reg = registry_file(d.path(), &mut skipped).unwrap();
        assert_eq!(skipped.len(), 2, "{skipped:?}");
        assert!(skipped[1].contains("runs helper.exe"), "{skipped:?}");
        let text = opendisc_media::manifest::check_registry_file(reg.as_bytes()).unwrap();
        assert!(text.contains(
            "[HKEY_LOCAL_MACHINE\\Software\\Bethesda Softworks\\Fallout3]\r\n\"Installed Path\"=\"{game}\\\\\"\r\n"
        ), "{text}");
        assert!(
            text.contains(
                "[HKEY_LOCAL_MACHINE\\Software\\Wow6432Node\\Bethesda Softworks\\Fallout3]"
            )
        );
        assert!(text.contains("[HKEY_CURRENT_USER\\Software\\X]\r\n@=dword:00000007"));
        let ready = opendisc_media::manifest::registry_for_game(text, "Z:\\run\\g");
        assert!(
            ready.contains(r#""Installed Path"="Z:\\run\\g\\""#),
            "{ready}"
        );
    }
}
