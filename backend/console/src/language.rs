//! The console's language, kept by a stable name (`english`, `german`, ...; Steam's names, which
//! the setting started with). Games and video discs get it as ISO 639-2 (OpenDisc's console
//! protocol `locale.language`, a video disc's `player_language`). Zircon's own screens are
//! English for now.

/// Every language the console offers: its id, its name in that language and its ISO 639-2 code
/// (bibliographic form, as MKV track tags use it).
pub const LANGUAGES: &[(&str, &str, &str)] = &[
    ("english", "English", "eng"),
    ("german", "Deutsch", "ger"),
    ("french", "Français", "fre"),
    ("italian", "Italiano", "ita"),
    ("spanish", "Español (España)", "spa"),
    ("latam", "Español (Latinoamérica)", "spa"),
    ("portuguese", "Português", "por"),
    ("brazilian", "Português (Brasil)", "por"),
    ("dutch", "Nederlands", "dut"),
    ("swedish", "Svenska", "swe"),
    ("norwegian", "Norsk", "nor"),
    ("danish", "Dansk", "dan"),
    ("finnish", "Suomi", "fin"),
    ("polish", "Polski", "pol"),
    ("czech", "Čeština", "cze"),
    ("hungarian", "Magyar", "hun"),
    ("romanian", "Română", "rum"),
    ("bulgarian", "Български", "bul"),
    ("russian", "Русский", "rus"),
    ("ukrainian", "Українська", "ukr"),
    ("greek", "Ελληνικά", "gre"),
    ("turkish", "Türkçe", "tur"),
    ("arabic", "العربية", "ara"),
    ("thai", "ไทย", "tha"),
    ("vietnamese", "Tiếng Việt", "vie"),
    ("japanese", "日本語", "jpn"),
    ("koreana", "한국어", "kor"),
    ("schinese", "简体中文", "chi"),
    ("tchinese", "繁體中文", "chi"),
];

pub const DEFAULT: &str = "english";

pub fn is_known(id: &str) -> bool {
    LANGUAGES.iter().any(|(i, _, _)| *i == id)
}

/// The ISO 639-2 code of a language id; empty for an unknown one.
pub fn iso(id: &str) -> &'static str {
    LANGUAGES
        .iter()
        .find(|(i, _, _)| *i == id)
        .map_or("", |(_, _, c)| c)
}

/// The language of the system's locale (`LC_ALL`, `LC_MESSAGES`, then `LANG`); English when it
/// is unset, `C`/`POSIX` or not one of ours.
pub fn from_env() -> String {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_default();
    from_locale(&locale).into()
}

/// `de_DE.UTF-8` -> `german`.
pub fn from_locale(locale: &str) -> &'static str {
    let base = locale.split(['.', '@']).next().unwrap_or_default();
    let (lang, region) = base.split_once('_').unwrap_or((base, ""));
    match (lang, region) {
        ("de", _) => "german",
        ("fr", _) => "french",
        ("it", _) => "italian",
        ("es", "ES") | ("es", "") => "spanish",
        ("es", _) => "latam",
        ("pt", "BR") => "brazilian",
        ("pt", _) => "portuguese",
        ("nl", _) => "dutch",
        ("sv", _) => "swedish",
        ("nb" | "nn" | "no", _) => "norwegian",
        ("da", _) => "danish",
        ("fi", _) => "finnish",
        ("pl", _) => "polish",
        ("cs", _) => "czech",
        ("hu", _) => "hungarian",
        ("ro", _) => "romanian",
        ("bg", _) => "bulgarian",
        ("ru", _) => "russian",
        ("uk", _) => "ukrainian",
        ("el", _) => "greek",
        ("tr", _) => "turkish",
        ("ar", _) => "arabic",
        ("th", _) => "thai",
        ("vi", _) => "vietnamese",
        ("ja", _) => "japanese",
        ("ko", _) => "koreana",
        ("zh", "TW" | "HK" | "MO") => "tchinese",
        ("zh", _) => "schinese",
        _ => DEFAULT,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_map_to_steam_languages() {
        assert_eq!(from_locale("de_DE.UTF-8"), "german");
        assert_eq!(from_locale("ja_JP.UTF-8"), "japanese");
        assert_eq!(from_locale("pt_BR.UTF-8"), "brazilian");
        assert_eq!(from_locale("es_MX"), "latam");
        assert_eq!(from_locale("zh_TW.UTF-8"), "tchinese");
        assert_eq!(from_locale("C"), "english");
        assert_eq!(from_locale(""), "english");
        assert_eq!(from_locale("xx_YY"), "english");
    }

    #[test]
    fn every_language_has_an_iso_639_2_code() {
        assert_eq!(iso("english"), "eng");
        assert_eq!(iso("japanese"), "jpn");
        assert_eq!(iso("nope"), "");
        assert!(LANGUAGES.iter().all(|(_, _, c)| c.len() == 3));
    }

    #[test]
    fn every_mapped_language_is_offered() {
        for l in ["de", "fr", "ja", "ko", "zh", "pt", "es", "nb", "uk"] {
            assert!(is_known(from_locale(l)), "{l}");
        }
    }
}
