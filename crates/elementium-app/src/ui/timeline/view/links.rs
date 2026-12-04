//! Links in the drawn timeline: message text with pressable links, the hover bar's "Copy
//! link", and bringing a linked message into view.

use bevy::picking::events::{PointerClick, PointerOut, PointerOver};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::text::Underline;
use bevy::ui::{UiGlobalTransform, UiSystems};
use bevy::window::{CursorIcon, PrimaryWindow, SystemCursorIcon};

use super::{BODY_FONT, KeepFromBottom, MESSAGE_TEXT, TimelineRows, font, wrap_anywhere};
use crate::ui::links::{CopyLinkRequested, JumpTarget, OpenLinkRequested, Segment, linkify};
use crate::ui::text_select::SelectableText;
use crate::ui::wheel_scroll::max_scroll;

/// Links read as links: a clear blue, underlined.
pub const LINK_TEXT: Color = Color::srgb(0.55, 0.75, 1.0);

/// How long a linked message stays lit after it is brought into view, in seconds.
const HIGHLIGHT_SECONDS: f32 = 2.5;

/// The lit message's starting fill.
const HIGHLIGHT: Color = Color::srgba(0.55, 0.75, 1.0, 0.22);

/// A link inside a message's text: pressing it opens `href`.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct MessageLink {
    pub href: String,
}

/// A drawn message, by its event id, so a link to it can find it.
#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct MessageRow(pub String);

/// A message lit up because a link brought it into view; fades out.
#[derive(Component, Debug)]
struct JumpHighlight {
    left: f32,
}

/// The timeline's link systems.
pub(super) struct LinkViewPlugin;

impl Plugin for LinkViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            PostUpdate,
            scroll_to_linked_message.after(UiSystems::Layout),
        )
        .add_systems(Update, fade_highlight)
        .add_plugins(crate::redraw::DrawWhile::<JumpHighlight>::default());
    }
}

/// A message's text: one text block whose runs are the plain text and its links, in order, so
/// the runs joined are the message's text exactly. Each link is underlined and pressable.
pub(super) fn spawn_text_body(parent: &mut ChildSpawnerCommands, body: &str) -> Entity {
    let mut text = parent.spawn((
        Text::new(""),
        font(BODY_FONT),
        TextColor(MESSAGE_TEXT),
        wrap_anywhere(),
        SelectableText,
    ));
    text.with_children(|runs| {
        for segment in linkify(body) {
            match segment {
                Segment::Text(plain) => {
                    runs.spawn((
                        TextSpan::new(plain),
                        font(BODY_FONT),
                        TextColor(MESSAGE_TEXT),
                    ));
                }
                Segment::Link { text, href } => {
                    runs.spawn((
                        TextSpan::new(text),
                        font(BODY_FONT),
                        TextColor(LINK_TEXT),
                        Underline,
                        MessageLink { href },
                        Pickable::default(),
                    ))
                    .observe(open_pressed_link)
                    .observe(point_at_link)
                    .observe(stop_pointing_at_link);
                }
            }
        }
    });
    text.id()
}

// Observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_pressed_link(
    click: On<PointerClick>,
    links: Query<&MessageLink>,
    mut opens: MessageWriter<OpenLinkRequested>,
) {
    if click.button != PointerButton::Primary {
        return;
    }
    if let Ok(link) = links.get(click.entity) {
        opens.write(OpenLinkRequested {
            href: link.href.clone(),
        });
    }
}

fn point_at_link(
    _: On<PointerOver>,
    mut commands: Commands,
    window: Query<Entity, With<PrimaryWindow>>,
) {
    for window in &window {
        commands
            .entity(window)
            .insert(CursorIcon::from(SystemCursorIcon::Pointer));
    }
}

fn stop_pointing_at_link(
    _: On<PointerOut>,
    mut commands: Commands,
    window: Query<Entity, With<PrimaryWindow>>,
) {
    for window in &window {
        commands
            .entity(window)
            .insert(CursorIcon::from(SystemCursorIcon::Default));
    }
}

/// Asks for a permalink to `event_id` to be copied.
pub(super) fn copy_link(
    event_id: String,
) -> impl Fn(On<PointerClick>, MessageWriter<CopyLinkRequested>) {
    move |_: On<PointerClick>, mut copies: MessageWriter<CopyLinkRequested>| {
        copies.write(CopyLinkRequested {
            event_id: event_id.clone(),
        });
    }
}

/// Once the linked message is drawn and laid out, scroll so it sits in the middle of the
/// panel, and light it up. Done once per link.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn scroll_to_linked_message(
    mut commands: Commands,
    jump: Res<JumpTarget>,
    mut shown: Local<Option<(String, String)>>,
    rows: Query<(Entity, &MessageRow, &ComputedNode, &UiGlobalTransform)>,
    container: Single<
        (
            &mut ScrollPosition,
            &ComputedNode,
            &UiGlobalTransform,
            Has<KeepFromBottom>,
        ),
        With<TimelineRows>,
    >,
) {
    let Some(sought) = jump.sought.as_ref().filter(|_| jump.found) else {
        return;
    };
    if shown.as_ref() == Some(sought) {
        return;
    }
    let (mut position, node, place, settling) = container.into_inner();
    if settling {
        return;
    }
    let Some((row, _, _, row_place)) = rows
        .iter()
        .find(|(_, id, row_node, _)| id.0 == sought.1 && row_node.size().y > 0.0)
    else {
        return;
    };
    let scale = node.inverse_scale_factor;
    let current = node.scroll_position.y * scale;
    let below_middle = (row_place.translation.y - place.translation.y) * scale;
    position.0.y = (current + below_middle).clamp(0.0, max_scroll(node));
    commands.entity(row).insert((
        JumpHighlight {
            left: HIGHLIGHT_SECONDS,
        },
        BackgroundColor(HIGHLIGHT),
    ));
    *shown = Some(sought.clone());
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn fade_highlight(
    mut commands: Commands,
    time: Res<Time>,
    mut lit: Query<(
        Entity,
        &mut JumpHighlight,
        &mut BackgroundColor,
        Has<super::MentionTint>,
    )>,
) {
    for (row, mut highlight, mut fill, mention) in &mut lit {
        highlight.left -= time.delta_secs();
        if highlight.left <= 0.0 {
            // A message that mentions the user goes back to its own fill.
            let rest = if mention {
                super::MENTION_ROW
            } else {
                Color::NONE
            };
            commands
                .entity(row)
                .remove::<JumpHighlight>()
                .insert(BackgroundColor(rest));
            continue;
        }
        let alpha = HIGHLIGHT.alpha() * (highlight.left / HIGHLIGHT_SECONDS).min(1.0);
        fill.0 = HIGHLIGHT.with_alpha(alpha);
    }
}
