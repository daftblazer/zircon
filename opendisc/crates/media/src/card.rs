//! `card.toml`: a memory card.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::manifest::{CARD_FORMAT, ManifestProblem};
use crate::{read_small, uuid};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardManifest {
    pub format: i64,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created: Option<toml::value::Datetime>,
}

impl CardManifest {
    pub fn new(name: &str) -> Self {
        CardManifest {
            format: CARD_FORMAT,
            id: uuid::new_v4(),
            name: name.into(),
            created: Some(crate::time::now()),
        }
    }

    pub fn load(root: &Path) -> Result<Self, ManifestProblem> {
        let text = read_small(&root.join("card.toml"))
            .map_err(|e| ManifestProblem::Unreadable(e.to_string()))?;
        Self::parse(&text)
    }

    pub fn parse(text: &str) -> Result<Self, ManifestProblem> {
        let invalid = |s: String| ManifestProblem::Invalid(s);
        let table: toml::Table = text
            .parse()
            .map_err(|e: toml::de::Error| invalid(e.message().to_string()))?;
        match table.get("format") {
            Some(toml::Value::Integer(f)) if *f > CARD_FORMAT => {
                return Err(ManifestProblem::NeedsUpdate(format!("card format {f}")));
            }
            // Format 0 was the experimental exFAT card.
            Some(toml::Value::Integer(0)) => return Err(ManifestProblem::OldFormat),
            _ => {}
        }
        let mut c: CardManifest = table
            .try_into()
            .map_err(|e: toml::de::Error| invalid(e.message().to_string()))?;
        c.id = uuid::normalize(&c.id)
            .ok_or_else(|| invalid(format!("card id \"{}\" is not a UUID", c.id)))?;
        if c.name.trim().is_empty() {
            c.name = "Memory Card".into();
        }
        Ok(c)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string(self).expect("card serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_card_round_trips() {
        let c = CardManifest::new("Memory Card 1");
        assert_eq!(CardManifest::parse(&c.to_toml()).unwrap(), c);
        assert!(CardManifest::parse("format = 1\nid = \"nope\"\nname = \"x\"").is_err());
        assert!(matches!(
            CardManifest::parse("format = 0\nid = \"x\"\nname = \"x\""),
            Err(ManifestProblem::OldFormat)
        ));
        assert!(matches!(
            CardManifest::parse("format = 5\nid = \"x\"\nname = \"x\""),
            Err(ManifestProblem::NeedsUpdate(_))
        ));
    }
}
