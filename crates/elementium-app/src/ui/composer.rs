//! The composer (T081): a text field under the timeline.
//!
//! Enter sends and Shift+Enter starts a new line. A pasted picture waiting above the field
//! ([`PendingAttachment`]) goes first, and the typed text follows once the server has it. The text is cleared only once the client
//! has accepted the message, so a failed send keeps what the user wrote; why it failed shows
//! as text under the field.
//!
//! The field is a Bevy `EditableText` marked [`ComposerInput`]. Which keys reach it is the
//! focus model's business ([`UiFocus`]); this module only reads the keys while the composer
//! has the focus.

use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle, TextEdit};
use bevy::ui_widgets::TextInput;

use crate::client_bridge::{
    EditMessageRequested, OutgoingState, RoomOpenState, SendFileRequested, SendMessageRequested,
    ThreadState,
};
use crate::ui::edit::EditDraft;
use crate::ui::focus::{FocusSet, FocusStop, UiFocus};
use crate::ui::mentions::MentionDraft;
use crate::ui::paste::PendingAttachment;
use crate::ui::reply::ReplyDraft;
use crate::ui::style::{FIELD_BACKGROUND, MUTED_TEXT, rounded};

/// The field's corners: softly rounded, as the redesign's cards are.
const FIELD_RADIUS: f32 = 12.0;

/// Marks the composer's `EditableText`.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct ComposerInput;

/// Marks the faint [`placeholder`] text laid over the empty field.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct ComposerPlaceholder;

/// The field's inner space, so the placeholder sits exactly where typed text starts.
const FIELD_PADDING_X: f32 = 14.0;
const FIELD_PADDING_Y: f32 = 13.0;

/// Ask for the composer's text to be sent: Enter in the field.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct SubmitComposer;

/// The message in flight: its text, so the field is cleared only if the user has not
/// changed it since, and the event it replies to, so that draft is dropped once it is sent.
#[derive(Resource, Debug, Default)]
struct SentText {
    text: Option<String>,
    reply: Option<String>,
}

/// The message to send for what the user typed: surrounding blank space removed, `None` when
/// nothing is left.
#[must_use]
pub fn compose(text: &str) -> Option<String> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// The line under the field: that a send is in progress, or why the last one failed.
#[must_use]
pub fn composer_notice(outgoing: &OutgoingState) -> String {
    if outgoing.in_flight {
        "Sending...".to_owned()
    } else {
        outgoing
            .error
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_default()
    }
}

/// The faint text in an empty field: whom a message goes to. Empty once anything is typed,
/// or with no room title to name.
#[must_use]
pub fn placeholder(title: &str, typed: &str) -> String {
    if typed.is_empty() && !title.is_empty() {
        format!("Message {title}")
    } else {
        String::new()
    }
}

/// The faint text in an empty field while a thread is open. Empty once anything is typed.
#[must_use]
pub fn thread_placeholder(typed: &str) -> String {
    if typed.is_empty() {
        "Reply in thread".to_owned()
    } else {
        String::new()
    }
}

/// The field for the view to spawn: a rounded frost pill on the glass card.
#[must_use]
pub fn input_bundle(font: TextFont) -> impl Bundle {
    (
        rounded(
            Node {
                width: percent(100),
                padding: UiRect::axes(px(FIELD_PADDING_X), px(FIELD_PADDING_Y)),
                ..default()
            },
            FIELD_RADIUS,
        ),
        BackgroundColor(FIELD_BACKGROUND),
        // Lifts the field off the card.
        BoxShadow::new(Color::BLACK.with_alpha(0.35), px(0), px(4), px(0), px(14)),
        children![
            (
                Node {
                    width: percent(100),
                    ..default()
                },
                TextInput,
                bevy::input_focus::tab_navigation::TabIndex(0),
                EditableText::new(""),
                TextLayout::no_wrap(),
                font.clone(),
                TextColor(Color::WHITE),
                TextCursorStyle::default(),
                ComposerInput,
            ),
            (
                Node {
                    position_type: PositionType::Absolute,
                    left: px(FIELD_PADDING_X),
                    top: px(FIELD_PADDING_Y),
                    ..default()
                },
                Text::new(""),
                font,
                TextLayout::no_wrap(),
                TextColor(MUTED_TEXT),
                Pickable::IGNORE,
                ComposerPlaceholder,
            ),
        ],
    )
}

/// The composer's logic: key handling, sending and clearing. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct ComposerPlugin;

impl Plugin for ComposerPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<SubmitComposer>()
            .init_resource::<SentText>()
            .add_systems(
                Update,
                (
                    enter_submits.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    submit_composer,
                    clear_when_sent,
                )
                    .chain()
                    .after(FocusSet),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn enter_submits(
    keys: Res<ButtonInput<KeyCode>>,
    focus: Res<UiFocus>,
    mut inputs: Query<&mut EditableText, With<ComposerInput>>,
    mut submit: MessageWriter<SubmitComposer>,
) {
    if focus.stop != FocusStop::Composer || !keys.just_pressed(KeyCode::Enter) {
        return;
    }
    if keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight) {
        for mut input in &mut inputs {
            input.queue_edit(TextEdit::Insert("\n".into()));
        }
    } else {
        submit.write(SubmitComposer);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
#[tracing::instrument(name = "composer.submit", skip_all)]
fn submit_composer(
    mut submits: MessageReader<SubmitComposer>,
    mut inputs: Query<&mut EditableText, With<ComposerInput>>,
    open: Res<RoomOpenState>,
    thread: Res<ThreadState>,
    mut outgoing: ResMut<OutgoingState>,
    draft: Res<ReplyDraft>,
    mut editing: ResMut<EditDraft>,
    mentions: Option<Res<MentionDraft>>,
    attachment: Option<ResMut<PendingAttachment>>,
    mut sent: ResMut<SentText>,
    mut requests: MessageWriter<SendMessageRequested>,
    mut edits: MessageWriter<EditMessageRequested>,
    mut files: MessageWriter<SendFileRequested>,
) {
    if submits.read().count() == 0 || outgoing.in_flight {
        return;
    }
    let RoomOpenState::Open(room) = &*open else {
        return;
    };
    let Some(mut input) = inputs.iter_mut().next() else {
        return;
    };
    let text = input.value().to_string();
    let body = compose(&text);
    if let Some(body) = &body
        && let Some(edit) = editing.0.take_if(|edit| edit.room_id == room.room_id)
    {
        input.clear();
        edits.write(EditMessageRequested {
            room_id: edit.room_id,
            event_id: edit.event_id,
            body: body.clone(),
        });
        return;
    }
    // The picture first; `paste` submits the text again once the server has it.
    if let Some(mut attachment) = attachment
        && let Some(pending) = attachment.0.as_mut()
        && pending.room_id == room.room_id
    {
        if !pending.sending {
            pending.sending = true;
            outgoing.error = None;
            files.write(SendFileRequested {
                room_id: pending.room_id.clone(),
                thread_root: thread.root_in(&pending.room_id),
                filename: pending.image.filename.clone(),
                bytes: pending.image.bytes.clone(),
            });
        }
        return;
    }
    let Some(body) = body else {
        return;
    };
    let thread_root = thread
        .open
        .as_ref()
        .filter(|open| open.room_id == room.room_id)
        .map(|open| open.root.clone());
    let in_reply_to = draft
        .0
        .as_ref()
        .filter(|reply| thread_root.is_none() && reply.room_id == room.room_id)
        .map(|reply| reply.event_id.clone());
    *sent = SentText {
        text: Some(text),
        reply: in_reply_to.clone(),
    };
    let mentions = mentions
        .map(|draft| draft.mentions_in(&room.room_id, &body))
        .unwrap_or_default();
    requests.write(SendMessageRequested {
        room_id: room.room_id.clone(),
        body,
        thread_root,
        in_reply_to,
        mentions,
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn clear_when_sent(
    outgoing: Res<OutgoingState>,
    mut sent: ResMut<SentText>,
    mut draft: ResMut<ReplyDraft>,
    mut seen: Local<u64>,
    mut inputs: Query<&mut EditableText, With<ComposerInput>>,
) {
    if outgoing.sent == *seen {
        return;
    }
    *seen = outgoing.sent;
    let replied = sent.reply.take();
    if replied.is_some() && draft.0.as_ref().map(|reply| &reply.event_id) == replied.as_ref() {
        draft.0 = None;
    }
    let Some(text) = sent.text.take() else {
        return;
    };
    for mut input in &mut inputs {
        // Typed on since the send started: that text is new, keep it.
        if input.value().to_string() == text {
            input.clear();
        }
    }
}
