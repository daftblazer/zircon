//! Control socket messages: one JSON object per line.

use serde::{Deserialize, Serialize};

use crate::device::DeviceUpdate;

/// Player → game.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    Pause,
    Resume,
    Reset,
    FlushSaves,
    Quit,
    /// Ends an [`Event::ChooseCard`]: the card's name, or `None` if the person cancelled.
    CardChosen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        card: Option<String>,
        /// The card slot answered (1 = the `--save-dir`).
        #[serde(default = "slot_one", skip_serializing_if = "is_slot_one")]
        slot: u8,
        /// Slot 2 and up, when a card was chosen: that slot's save dir.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        save_dir: Option<String>,
    },
    /// Reply to [`Event::ChooseCard`] when there is a choice: the places the game may offer. Sent again
    /// when cards come or go, until the game answers with [`Event::PickCard`].
    Cards {
        #[serde(default = "slot_one", skip_serializing_if = "is_slot_one")]
        slot: u8,
        cards: Vec<CardInfo>,
    },
    /// The device's state, whole, whenever it changed.
    Device(DeviceUpdate),
}

/// A place the game may offer in its "which memory card?" question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardInfo {
    /// For [`Event::PickCard`]; never shown.
    pub id: String,
    /// The name to show.
    pub name: String,
    /// The player's own storage rather than a memory card.
    #[serde(default)]
    pub internal: bool,
    /// It holds a save of this game.
    #[serde(default)]
    pub has_save: bool,
    #[serde(default)]
    pub free_bytes: u64,
}

fn slot_one() -> u8 {
    1
}

fn is_slot_one(s: &u8) -> bool {
    *s == 1
}

/// Why a game asks for a memory card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CardPurpose {
    Load,
    Save,
}

/// Game → player.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Ready {
        protocol: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sdk: Option<String>,
    },
    Paused,
    Resumed,
    Saved {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        files: Vec<String>,
    },
    Error {
        message: String,
        #[serde(default)]
        fatal: bool,
    },
    Exited,
    /// The game wants to load from or save to a memory card.
    ChooseCard {
        purpose: CardPurpose,
        /// Which card slot (1 unless the game uses several cards at once).
        #[serde(default = "slot_one", skip_serializing_if = "is_slot_one")]
        slot: u8,
    },
    /// The answer to [`Command::Cards`]: the place's `id`, or `None` if the person cancelled.
    PickCard {
        #[serde(default = "slot_one", skip_serializing_if = "is_slot_one")]
        slot: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
}

impl Command {
    /// Parses one line. Unknown commands and malformed lines give `None` (they are ignored).
    pub fn parse(line: &str) -> Option<Self> {
        serde_json::from_str(line.trim_end()).ok()
    }

    /// The line to send, including the trailing newline.
    pub fn to_line(&self) -> String {
        let mut s = serde_json::to_string(self).expect("command serializes");
        s.push('\n');
        s
    }

    pub fn name(&self) -> &'static str {
        match self {
            Command::Pause => "pause",
            Command::Resume => "resume",
            Command::Reset => "reset",
            Command::FlushSaves => "flush_saves",
            Command::Quit => "quit",
            Command::CardChosen { .. } => "card_chosen",
            Command::Cards { .. } => "cards",
            Command::Device(_) => "device",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "pause" => Command::Pause,
            "resume" => Command::Resume,
            "reset" => Command::Reset,
            "flush_saves" => Command::FlushSaves,
            "quit" => Command::Quit,
            _ => return None,
        })
    }
}

impl Event {
    /// Parses one line. Unknown events and malformed lines give `None` (they are ignored).
    pub fn parse(line: &str) -> Option<Self> {
        serde_json::from_str(line.trim_end()).ok()
    }

    pub fn to_line(&self) -> String {
        let mut s = serde_json::to_string(self).expect("event serializes");
        s.push('\n');
        s
    }

    pub fn name(&self) -> &'static str {
        match self {
            Event::Ready { .. } => "ready",
            Event::Paused => "paused",
            Event::Resumed => "resumed",
            Event::Saved { .. } => "saved",
            Event::Error { .. } => "error",
            Event::Exited => "exited",
            Event::ChooseCard { .. } => "choose_card",
            Event::PickCard { .. } => "pick_card",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_wire_format() {
        assert_eq!(Command::FlushSaves.to_line(), "{\"cmd\":\"flush_saves\"}\n");
        assert_eq!(
            Command::parse("{\"cmd\":\"pause\",\"future\":1}\n"),
            Some(Command::Pause)
        );
        assert_eq!(Command::parse("{\"cmd\":\"teleport\"}"), None);
        assert_eq!(Command::parse("not json"), None);
    }

    #[test]
    fn event_wire_format() {
        assert_eq!(
            Event::Saved { files: vec![] }.to_line(),
            "{\"event\":\"saved\"}\n"
        );
        assert_eq!(
            Event::parse("{\"event\":\"ready\",\"protocol\":0}"),
            Some(Event::Ready {
                protocol: 0,
                sdk: None
            })
        );
        assert_eq!(
            Event::parse("{\"event\":\"error\",\"message\":\"x\"}"),
            Some(Event::Error {
                message: "x".into(),
                fatal: false
            })
        );
        assert_eq!(Event::parse("{\"event\":\"dance\"}"), None);
        assert_eq!(
            Event::parse("{\"event\":\"choose_card\",\"purpose\":\"load\"}"),
            Some(Event::ChooseCard {
                purpose: CardPurpose::Load,
                slot: 1
            })
        );
        assert_eq!(
            Event::ChooseCard {
                purpose: CardPurpose::Save,
                slot: 2
            }
            .to_line(),
            "{\"event\":\"choose_card\",\"purpose\":\"save\",\"slot\":2}\n"
        );
        assert_eq!(
            Command::CardChosen {
                card: Some("Card A".into()),
                slot: 1,
                save_dir: None
            }
            .to_line(),
            "{\"cmd\":\"card_chosen\",\"card\":\"Card A\"}\n"
        );
        assert_eq!(
            Command::parse("{\"cmd\":\"card_chosen\"}"),
            Some(Command::CardChosen {
                card: None,
                slot: 1,
                save_dir: None
            })
        );
        assert_eq!(
            Command::parse(
                "{\"cmd\":\"card_chosen\",\"card\":\"B\",\"slot\":2,\"save_dir\":\"/s/slot2\"}"
            ),
            Some(Command::CardChosen {
                card: Some("B".into()),
                slot: 2,
                save_dir: Some("/s/slot2".into())
            })
        );
    }

    #[test]
    fn the_game_can_ask_which_card_itself() {
        assert_eq!(
            Event::ChooseCard {
                purpose: CardPurpose::Load,
                slot: 1
            }
            .to_line(),
            "{\"event\":\"choose_card\",\"purpose\":\"load\"}\n"
        );
        let cards = Command::Cards {
            slot: 1,
            cards: vec![CardInfo {
                id: "card:1".into(),
                name: "Anna's Card".into(),
                internal: false,
                has_save: true,
                free_bytes: 5,
            }],
        };
        assert_eq!(Command::parse(&cards.to_line()), Some(cards));
        assert_eq!(
            Event::parse("{\"event\":\"pick_card\",\"id\":\"card:1\"}"),
            Some(Event::PickCard {
                slot: 1,
                id: Some("card:1".into())
            })
        );
        assert_eq!(
            Event::PickCard { slot: 2, id: None }.to_line(),
            "{\"event\":\"pick_card\",\"slot\":2}\n"
        );
    }

    #[test]
    fn names_round_trip() {
        for c in [
            Command::Pause,
            Command::Resume,
            Command::Reset,
            Command::FlushSaves,
            Command::Quit,
        ] {
            assert_eq!(Command::from_name(c.name()), Some(c));
        }
    }
}
