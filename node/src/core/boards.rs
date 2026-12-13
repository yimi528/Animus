//! A board is a public transcript, never a character's memory or prompt.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{CoreError, EventEnvelope, EventPayload};

pub const LEDGER: &str = "@boards";

/// Deterministic `character_uuid` for the shared `@boards` ledger namespace
/// (matches `resolve_character_uuid("@boards")`).
pub fn ledger_uuid() -> Uuid {
    crate::legacy_character_uuid(LEDGER)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Open {
        name: String,
        members: Vec<String>,
    },
    Prompt {
        board: Uuid,
        text: String,
        targets: Vec<String>,
    },
    Reply {
        board: Uuid,
        prompt: Uuid,
        character: String,
        response: Response,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Response {
    Posted { text: String },
    Passed,
    Failed,
}

impl Action {
    pub fn validate(&self) -> Result<(), CoreError> {
        let text_ok = |s: &str| !s.trim().is_empty() && s.len() <= 12_000;
        let valid = match self {
            Self::Open { name, members } => {
                !name.trim().is_empty()
                    && name.len() <= 256
                    && (2..=8).contains(&members.len())
                    && members.iter().collect::<BTreeSet<_>>().len() == members.len()
            }
            Self::Prompt { text, targets, .. } => text_ok(text) && targets.len() <= 8,
            Self::Reply {
                response: Response::Posted { text },
                ..
            } => text_ok(text),
            Self::Reply { .. } => true,
        };
        valid.then_some(()).ok_or(CoreError::InvalidBoard)
    }
}

#[derive(Serialize)]
pub struct Turn {
    pub id: Uuid,
    pub time: i64,
    pub text: String,
    pub targets: Vec<String>,
    pub replies: BTreeMap<String, Response>,
}

#[derive(Serialize)]
pub struct Board {
    pub id: Uuid,
    pub name: String,
    pub members: Vec<String>,
    pub turns: Vec<Turn>,
}

impl Board {
    pub fn targets(&self, text: &str, muted: &[String], all: bool) -> Vec<String> {
        let mentions: BTreeSet<&str> = text
            .match_indices('@')
            .filter_map(|(offset, _)| {
                // Don't spend a turn on an address such as user@example.com.
                if text[..offset]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    return None;
                }
                text[offset + 1..]
                    .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                    .next()
            })
            .collect();
        self.members
            .iter()
            .filter(|id| !muted.contains(id) && (all || mentions.contains(id.as_str())))
            .cloned()
            .collect()
    }
}

pub fn fold(events: &[EventEnvelope]) -> BTreeMap<Uuid, Board> {
    let expected = ledger_uuid();
    let mut boards = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for event in events {
        if event.character_uuid != expected || !seen.insert(event.event_id) {
            continue;
        }
        let EventPayload::Board { action } = &event.payload else {
            continue;
        };
        match action {
            Action::Open { name, members } => {
                boards.insert(
                    event.event_id,
                    Board {
                        id: event.event_id,
                        name: name.clone(),
                        members: members.clone(),
                        turns: vec![],
                    },
                );
            }
            Action::Prompt {
                board,
                text,
                targets,
            } => {
                let Some(room) = boards.get_mut(board) else {
                    continue;
                };
                room.turns.push(Turn {
                    id: event.event_id,
                    time: event.occurred_at,
                    text: text.clone(),
                    targets: targets
                        .iter()
                        .filter(|id| room.members.contains(id))
                        .cloned()
                        .collect(),
                    replies: BTreeMap::new(),
                });
            }
            Action::Reply {
                board,
                prompt,
                character,
                response,
            } => {
                if let Some(room) = boards.get_mut(board)
                    && let Some(turn) = room.turns.iter_mut().rev().find(|t| t.id == *prompt)
                    && turn.targets.contains(character)
                {
                    turn.replies
                        .entry(character.clone())
                        .or_insert_with(|| response.clone());
                }
            }
        }
    }
    boards
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_ignores_emails_respects_mute_and_fold_dedups() {
        let board_id = Uuid::now_v7();
        let prompt_id = Uuid::now_v7();
        let events = vec![
            EventEnvelope::new(
                board_id,
                ledger_uuid(),
                1000,
                "dev-a",
                EventPayload::Board {
                    action: Action::Open {
                        name: "Lab".into(),
                        members: vec!["alice".into(), "bob".into(), "carol".into()],
                    },
                },
            )
            .unwrap(),
            EventEnvelope::new(
                prompt_id,
                ledger_uuid(),
                2000,
                "dev-a",
                EventPayload::Board {
                    action: Action::Prompt {
                        board: board_id,
                        text: "Mail bob@example.com and ask @alice @carol".into(),
                        targets: vec!["alice".into(), "carol".into()],
                    },
                },
            )
            .unwrap(),
            EventEnvelope::new(
                Uuid::now_v7(),
                ledger_uuid(),
                2100,
                "dev-a",
                EventPayload::Board {
                    action: Action::Reply {
                        board: board_id,
                        prompt: prompt_id,
                        character: "alice".into(),
                        response: Response::Posted {
                            text: "Hi!".into(),
                        },
                    },
                },
            )
            .unwrap(),
        ];

        let folded = fold(&events);
        let board = folded.get(&board_id).expect("board folded");
        assert_eq!(
            board.targets("Email bob@example.com, ping @alice and @carol", &["carol".into()], false),
            vec!["alice".to_string()]
        );
        assert_eq!(
            board.targets("hello", &["bob".into()], true),
            vec!["alice".to_string(), "carol".to_string()]
        );
        assert_eq!(board.turns.len(), 1);
        assert_eq!(
            board.turns[0].replies.get("alice"),
            Some(&Response::Posted { text: "Hi!".into() })
        );
    }
}
