//! `chat.card` (MonoCode `monoCards.ts` `parseCard`): what a Bot puts in
//! its chat beside its words. MonoCode's app never drew one (its host is
//! not given `postCard`); BenCode draws the `choices` card: up to four
//! replies the user sends with a click, under the turn that offered them
//! (`chatChoices` on its message, or on a habit's post). The pr, session and
//! habit cards are refused with a word on what to do instead.
//! Pure, so it is tested without GPUI.

use std::sync::Arc;

use serde_json::{Map, Value};

use crate::db::Block;

/// The block field a turn keeps its choices in (BenCode's own).
const CHOICES: &str = "chatChoices";
/// MonoCode `MAX_CHOICES`.
const MAX_CHOICES: usize = 4;
/// MonoCode's `text(option, "each option", 80)`.
const CHOICE_CHARS: usize = 80;

/// One `chat.card` call's choices, checked as MonoCode checks them.
pub fn parse_choices(input: &Map<String, Value>) -> Result<Vec<String>, String> {
    match input.get("type").and_then(Value::as_str) {
        Some("choices") => {}
        Some(kind @ ("pr" | "session" | "habit")) => {
            return Err(format!(
                "BenCode does not show {kind} cards yet; say it in your reply instead"
            ));
        }
        _ => return Err("type must be pr, session, choices or habit".into()),
    }
    let extra: Vec<&str> = input
        .keys()
        .map(String::as_str)
        .filter(|key| !matches!(*key, "type" | "options"))
        .collect();
    if !extra.is_empty() {
        return Err(format!("A choices card does not take {}", extra.join(", ")));
    }
    let options = input
        .get("options")
        .and_then(Value::as_array)
        .filter(|options| (1..=MAX_CHOICES).contains(&options.len()))
        .ok_or_else(|| format!("options must be 1 to {MAX_CHOICES} short replies"))?;
    options
        .iter()
        .map(|option| {
            option
                .as_str()
                .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "))
                .filter(|text| !text.is_empty() && text.chars().count() <= CHOICE_CHARS)
                .ok_or_else(|| format!("each option must be text under {CHOICE_CHARS} characters"))
        })
        .collect()
}

/// The choices a block offers.
pub fn block_choices(block: &Block) -> Vec<String> {
    block
        .extra
        .get(CHOICES)
        .and_then(|choices| serde_json::from_value(choices.clone()).ok())
        .unwrap_or_default()
}

/// Whether a block offers any choices (cheap: no parsing).
pub fn has_choices(block: &Block) -> bool {
    block
        .extra
        .get(CHOICES)
        .and_then(Value::as_array)
        .is_some_and(|choices| !choices.is_empty())
}

/// Puts `choices` on `block`, in place of any it offered.
pub fn set_choices(block: &mut Block, choices: &[String]) {
    block.extra.insert(
        CHOICES.into(),
        Value::Array(choices.iter().cloned().map(Value::String).collect()),
    );
}

/// The choices go on the turn's message (the last one the user sent), as
/// an artifact's card does. False when the chat has no message yet.
pub fn record_choices(blocks: &mut [Arc<Block>], choices: &[String]) -> bool {
    let Some(anchor) = blocks.iter_mut().rev().find(|block| block.role == "user") else {
        return false;
    };
    set_choices(Arc::make_mut(anchor), choices);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn input(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn choices_are_checked_and_tidied() {
        let options = parse_choices(&input(json!({
            "type": "choices", "options": ["Fix  the flaky test", "Later"]
        })))
        .unwrap();
        assert_eq!(options, ["Fix the flaky test", "Later"]);
        for bad in [
            json!({ "type": "choices", "options": [] }),
            json!({ "type": "choices", "options": ["a", "b", "c", "d", "e"] }),
            json!({ "type": "choices", "options": ["   "] }),
            json!({ "type": "choices", "options": ["x".repeat(81)] }),
            json!({ "type": "choices", "options": [1] }),
            json!({ "type": "choices", "options": ["a"], "note": "n" }),
            json!({ "type": "poll", "options": ["a"] }),
        ] {
            assert!(parse_choices(&input(bad.clone())).is_err(), "{bad}");
        }
        let pr = parse_choices(&input(json!({ "type": "pr", "number": 7 }))).unwrap_err();
        assert!(pr.contains("does not show pr cards"));
    }

    #[test]
    fn choices_sit_on_the_turns_message() {
        let mut blocks: Vec<Arc<Block>> = vec![
            Arc::new(Block::new("u1", "user", "first")),
            Arc::new(Block::new("a1", "assistant", "hi")),
            Arc::new(Block::new("u2", "user", "look around")),
            Arc::new(Block::new("a2", "assistant", "found two things")),
        ];
        assert!(!blocks.iter().any(|block| has_choices(block)));
        let choices = vec!["Fix CI".to_string(), "Skip".to_string()];
        assert!(record_choices(&mut blocks, &choices));
        assert_eq!(block_choices(&blocks[2]), choices);
        assert!(has_choices(&blocks[2]) && !has_choices(&blocks[0]));
        // A second card replaces the first.
        assert!(record_choices(&mut blocks, &choices[..1]));
        assert_eq!(block_choices(&blocks[2]), ["Fix CI"]);
        assert!(!record_choices(&mut [], &choices));
    }
}
