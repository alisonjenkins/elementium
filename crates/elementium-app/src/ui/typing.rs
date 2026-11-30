//! Typing notices: the composer tells the open room when this account starts and stops
//! typing, and [`typing_line`] words who else is typing for the line above the composer.

use std::time::Duration;

use bevy::prelude::*;
use bevy::text::EditableText;

use crate::client_bridge::{RoomOpenState, SetTypingRequested};
use crate::ui::composer::ComposerInput;

/// How often a "still typing" notice goes out while typing goes on. The SDK resends no sooner
/// than this, and the server ends a notice 4 s after the last one.
const RESEND: Duration = Duration::from_secs(3);

/// The composer's typing notices. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct TypingPlugin;

impl Plugin for TypingPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, notice_typing);
    }
}

/// What the composer last told the room.
#[derive(Debug, Default)]
struct Sent {
    room_id: Option<String>,
    text: Option<String>,
    typing: bool,
    at: Duration,
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn notice_typing(
    open: Res<RoomOpenState>,
    time: Res<Time>,
    inputs: Query<&EditableText, With<ComposerInput>>,
    mut sent: Local<Sent>,
    mut requests: MessageWriter<SetTypingRequested>,
) {
    let room_id = match &*open {
        RoomOpenState::Open(room) => Some(&room.room_id),
        _ => None,
    };
    if sent.room_id.as_ref() != room_id {
        // The old room's notice runs out on its own; the new room starts with nothing sent.
        *sent = Sent {
            room_id: room_id.cloned(),
            ..Sent::default()
        };
    }
    let (Some(room_id), Some(input)) = (room_id, inputs.iter().next()) else {
        return;
    };
    let text = input.value().to_string();
    if sent.text.as_ref() == Some(&text) {
        return;
    }
    let typing = !text.trim().is_empty();
    let now = time.elapsed();
    let due = typing && (!sent.typing || now.saturating_sub(sent.at) >= RESEND);
    // The first look at a room only records what is there: an empty composer says nothing.
    let stopped = !typing && sent.typing;
    sent.text = Some(text);
    if due || stopped {
        if typing {
            sent.at = now;
        }
        sent.typing = typing;
        requests.write(SetTypingRequested {
            room_id: room_id.clone(),
            typing,
        });
    }
}

/// "Alice is typing…", "Alice and Bob are typing…", "Alice, Bob and Carol are typing…" or
/// "Alice, Bob and 3 others are typing…"; `None` when nobody is.
#[must_use]
pub fn typing_line(names: &[String]) -> Option<String> {
    match names {
        [] => None,
        [one] => Some(format!("{one} is typing…")),
        [one, two] => Some(format!("{one} and {two} are typing…")),
        [one, two, three] => Some(format!("{one}, {two} and {three} are typing…")),
        [one, two, rest @ ..] => Some(format!(
            "{one}, {two} and {} others are typing…",
            rest.len()
        )),
    }
}
