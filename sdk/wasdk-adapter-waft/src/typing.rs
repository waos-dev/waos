//! Direct keyboard typing for keys the framework did not consume as shortcuts/navigation.
//!
//! When a `TextInput` client is active and `EmbedderClient::key_data` returns `false`, printable
//! characters insert into the active `TextEditingValue` at the selection/composing range and
//! Enter inserts a newline (for multiline fields) and triggers the configured `TextInputAction`.
//! Editing/navigation keys (Backspace, Delete, arrows) are handled directly by Waft's framework
//! bindings (`handles_editing_keys() == false`), and Ctrl/Command chords never type characters.

use std::collections::BTreeSet;

use waft_embedder::{
    KeyData, KeyEventType, TextAffinity, TextEditingValue, TextInputAction, TextInputConfiguration,
    TextInputType, TextRange, TextSelection,
};

const ENTER: u64 = 0x0001_0000_000d;
const NUMPAD_ENTER: u64 = 0x0002_0000_020d;
const CHORD_KEYS: [u64; 4] = [
    0x0002_0000_0100, // controlLeft
    0x0002_0000_0101, // controlRight
    0x0002_0000_0106, // metaLeft
    0x0002_0000_0107, // metaRight
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ActiveTextInput {
    multiline: bool,
    input_action: TextInputAction,
}

impl ActiveTextInput {
    pub(crate) fn new(configuration: &TextInputConfiguration) -> Self {
        Self {
            multiline: configuration.input_type.index == TextInputType::MULTILINE.index,
            input_action: configuration.input_action,
        }
    }

    pub(crate) fn key_effect(&self, key: &KeyData, chord_held: bool) -> TextInputKeyEffect {
        if !is_users_press(key) || chord_held {
            return TextInputKeyEffect::None;
        }
        if key.logical == ENTER || key.logical == NUMPAD_ENTER {
            let inserts = self.multiline && self.input_action == TextInputAction::Newline;
            return TextInputKeyEffect::Enter {
                insert: inserts.then(|| "\n".to_owned()),
                action: self.input_action,
            };
        }
        match printable_character(key) {
            Some(text) => TextInputKeyEffect::Insert(text),
            None => TextInputKeyEffect::None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TextInputKeyEffect {
    None,
    Insert(String),
    Enter {
        insert: Option<String>,
        action: TextInputAction,
    },
}

#[derive(Default)]
pub(crate) struct ChordModifiers {
    held: BTreeSet<u64>,
}

impl ChordModifiers {
    pub(crate) fn record(&mut self, key: &KeyData) {
        if !CHORD_KEYS.contains(&key.logical) {
            return;
        }
        match key.event_type {
            KeyEventType::Down => {
                self.held.insert(key.logical);
            }
            KeyEventType::Up => {
                self.held.remove(&key.logical);
            }
            KeyEventType::Repeat => {}
        }
    }

    pub(crate) fn any_held(&self) -> bool {
        !self.held.is_empty()
    }
}

/// Returns `value` with `text` replacing the composing range (if valid) or selection, placing
/// the collapsed caret immediately after the inserted text.
pub(crate) fn inserted(value: &TextEditingValue, text: &str) -> TextEditingValue {
    let range = if value.composing.is_valid() {
        value.composing
    } else {
        let sel = value.selection.range();
        if sel.is_valid() {
            sel
        } else {
            TextRange::collapsed(0)
        }
    };
    value
        .replaced(range, text)
        .composing(TextRange::EMPTY)
        .selection(TextSelection::collapsed(
            range.start + utf16_len(text),
            TextAffinity::Downstream,
        ))
}

fn is_users_press(key: &KeyData) -> bool {
    matches!(key.event_type, KeyEventType::Down | KeyEventType::Repeat) && !key.synthesized
}

fn printable_character(key: &KeyData) -> Option<String> {
    key.character
        .as_deref()
        .filter(|s| !s.is_empty() && !is_control_character(s))
        .map(str::to_owned)
}

fn is_control_character(label: &str) -> bool {
    let mut chars = label.chars();
    let (Some(ch), None) = (chars.next(), chars.next()) else {
        return false;
    };
    let cp = u32::from(ch);
    cp <= 0x1f || (0x7f..=0x9f).contains(&cp)
}

fn utf16_len(text: &str) -> i32 {
    i32::try_from(text.encode_utf16().count()).unwrap_or(i32::MAX)
}
