//! `novadisc-maker id <copy>`: reads a game's store id from a copy of it, when the copy says.

use std::path::Path;

use novadisc_media::GameId;

/// The id a copy names itself: a GOG install holds `goggame-<productId>.info`; a Steam install
/// folder sits at `<library>/steamapps/common/<dir>` next to
/// `<library>/steamapps/appmanifest_<appid>.acf` whose `installdir` is `<dir>`. `Err` says why it
/// can't tell.
pub fn detect(copy: &Path) -> Result<GameId, String> {
    if !copy.is_dir() {
        return Err(format!("{} is not a folder", copy.display()));
    }
    if let Some(id) = gog(copy) {
        return GameId::parse(&format!("gog:{id}"));
    }
    if let Some(id) = steam(copy) {
        return GameId::parse(&format!("steam:{id}"));
    }
    Err(format!(
        "can't tell the store id of {}. Find it by hand: for Steam it is the number in the store \
         page URL (store.steampowered.com/app/<id>), for GOG the product id of the game; then \
         write it as steam:<id> or gog:<id> (see \"Id rules\" in disc-format.md)",
        copy.display()
    ))
}

fn gog(copy: &Path) -> Option<String> {
    let mut found: Vec<String> = std::fs::read_dir(copy)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_prefix("goggame-")?.strip_suffix(".info")?;
            (!id.is_empty() && id.bytes().all(|c| c.is_ascii_digit())).then(|| id.to_string())
        })
        .collect();
    // Several files mean a game with add-ons: refuse to guess which is the base game.
    (found.len() == 1).then(|| found.remove(0))
}

fn steam(copy: &Path) -> Option<String> {
    let copy = copy.canonicalize().ok()?;
    let name = copy.file_name()?.to_str()?;
    let steamapps = copy.parent()?.parent()?;
    let mut hits = Vec::new();
    for e in std::fs::read_dir(steamapps).ok()?.flatten() {
        let file = e.file_name().to_string_lossy().into_owned();
        let Some(appid) = file
            .strip_prefix("appmanifest_")
            .and_then(|r| r.strip_suffix(".acf"))
        else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(e.path()) else {
            continue;
        };
        if acf_value(&text, "installdir").as_deref() == Some(name) {
            hits.push(appid.to_string());
        }
    }
    (hits.len() == 1).then(|| hits.remove(0))
}

/// The value of `"key"  "value"` in a Valve KeyValues text (first match, any depth).
fn acf_value(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let mut q = l.split('"');
        let (_, k, _, v) = (q.next()?, q.next()?, q.next()?, q.next()?);
        (k == key).then(|| v.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn gog_install() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("goggame-1453375253.info"), "{}").unwrap();
        assert_eq!(detect(d.path()).unwrap().as_str(), "gog:1453375253");
    }

    #[test]
    fn steam_install_folder() {
        let d = tempfile::tempdir().unwrap();
        let apps = d.path().join("steamapps");
        let dir = apps.join("common/Stardew Valley");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            apps.join("appmanifest_413150.acf"),
            "\"AppState\"\n{\n\t\"appid\"\t\t\"413150\"\n\t\"installdir\"\t\t\"Stardew Valley\"\n}\n",
        )
        .unwrap();
        fs::write(
            apps.join("appmanifest_1.acf"),
            "\"AppState\"\n{\n\t\"installdir\"\t\t\"Other\"\n}\n",
        )
        .unwrap();
        assert_eq!(detect(&dir).unwrap().as_str(), "steam:413150");
    }

    #[test]
    fn unknown_copy_says_how_to_find_it() {
        let d = tempfile::tempdir().unwrap();
        let e = detect(d.path()).unwrap_err();
        assert!(e.contains("Find it by hand"), "{e}");
    }
}
