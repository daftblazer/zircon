//! The id of a game (`docs/disc-format.md`, "Id rules"): `<store>:<store id>[+<variant>]`, or
//! `uuid:<uuid>` for a game from no store.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Longest id, in characters.
pub const MAX_LEN: usize = 64;
const MAX_STORE: usize = 16;
const MAX_VARIANT: usize = 32;

/// A valid game id. Compared exactly, as written.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct GameId(String);

impl GameId {
    /// Checks `s` against the grammar; the error says what is wrong.
    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = |why: &str| Err(format!("id \"{s}\" is not valid: {why}"));
        if s.len() > MAX_LEN {
            return bad("longer than 64 characters");
        }
        let Some((store, rest)) = s.split_once(':') else {
            return bad("it must look like steam:413150 (store key, colon, the store's id)");
        };
        if store.is_empty()
            || store.len() > MAX_STORE
            || !store
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        {
            return bad("the store key is 1 to 16 characters of a-z and 0-9");
        }
        if store == "uuid" {
            if !is_uuid(rest) {
                return bad("uuid: must be followed by a lowercase hyphenated UUID");
            }
            return Ok(GameId(s.to_string()));
        }
        let (store_id, variant) = match rest.split_once('+') {
            Some((i, v)) => (i, Some(v)),
            None => (rest, None),
        };
        if store_id.is_empty()
            || !store_id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        {
            return bad("the store's id is 1 or more characters of A-Z, a-z, 0-9, . _ -");
        }
        if let Some(v) = variant
            && (v.is_empty()
                || v.len() > MAX_VARIANT
                || !v
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-'))
        {
            return bad("the variant is 1 to 32 characters of a-z, 0-9 and -");
        }
        Ok(GameId(s.to_string()))
    }

    /// A new `uuid:` id for a game from no store.
    pub fn new_uuid() -> Self {
        GameId(format!("uuid:{}", crate::uuid::new_v4()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The game's save folder name on a memory card: the id with `:` replaced by `-` (a name
    /// any shell and tool takes).
    pub fn save_folder(&self) -> String {
        self.0.replace(':', "-")
    }

    /// The id a card folder name stands for (`steam-413150` is `steam:413150`), if it is one.
    pub fn from_save_folder(folder: &str) -> Option<Self> {
        let (store, rest) = folder.split_once('-')?;
        Self::parse(&format!("{store}:{rest}")).ok()
    }
}

fn is_uuid(s: &str) -> bool {
    crate::uuid::normalize(s).is_some_and(|n| n == s)
}

impl fmt::Display for GameId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl TryFrom<String> for GameId {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        Self::parse(&s)
    }
}

impl From<GameId> for String {
    fn from(id: GameId) -> String {
        id.0
    }
}

impl PartialEq<&str> for GameId {
    fn eq(&self, o: &&str) -> bool {
        self.0 == *o
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn good_ids() {
        for s in [
            "steam:413150",
            "gog:1453375253",
            "itch:12345",
            "epic:Fortnite_a.b-c",
            "steam:22300+ttw",
            "uuid:5f0c7a52-3b1e-4d8a-9c62-0e4b7d1f9a33",
        ] {
            assert!(GameId::parse(s).is_ok(), "{s}");
        }
    }

    #[test]
    fn bad_ids() {
        let long_variant = format!("steam:1+{}", "a".repeat(33));
        let long_id = format!("steam:{}", "1".repeat(60));
        for s in [
            "",
            "5f0c7a52-3b1e-4d8a-9c62-0e4b7d1f9a33",
            "steam:",
            ":1",
            "Steam:1",
            "steam:1:2",
            "steam:1+",
            "steam:1+Mod",
            "steam:1+a+b",
            "steam:a b",
            "steam:a/b",
            "steam:a\\b",
            "uuid:5F0C7A52-3B1E-4D8A-9C62-0E4B7D1F9A33",
            "uuid:5f0c7a52-3b1e-4d8a-9c62-0e4b7d1f9a33+x",
            "uuid:123",
            "steamsteamsteamstea:1",
            &long_variant,
            &long_id,
        ] {
            assert!(GameId::parse(s).is_err(), "{s}");
        }
    }

    #[test]
    fn save_folders() {
        let id = GameId::parse("steam:22300+ttw").unwrap();
        assert_eq!(id.save_folder(), "steam-22300+ttw");
        assert_eq!(GameId::from_save_folder("steam-22300+ttw"), Some(id));
        let u = GameId::new_uuid();
        assert_eq!(GameId::from_save_folder(&u.save_folder()), Some(u));
        assert_eq!(GameId::from_save_folder("nodash"), None);
    }
}
