//! `wasdk::views::KeyEvent` -> `waft_embedder::KeyData` conversion.

use waft_embedder::{KeyData, KeyEventDeviceType, KeyEventType};
use wasdk::views::{KeyEvent, KeyKind};

use crate::system::elapsed_of;

pub(crate) fn key_data_of(event: KeyEvent) -> KeyData {
    KeyData {
        time_stamp: elapsed_of(event.timestamp_ns),
        event_type: match event.kind {
            KeyKind::Down => KeyEventType::Down,
            KeyKind::Up => KeyEventType::Up,
            KeyKind::Repeat => KeyEventType::Repeat,
        },
        device_type: KeyEventDeviceType::Keyboard,
        physical: event.physical,
        logical: event.logical,
        character: event.character,
        synthesized: event.synthesized,
    }
}
