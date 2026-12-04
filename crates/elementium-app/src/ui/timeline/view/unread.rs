//! What the drawn timeline shows for unread messages and mentions: the "New messages" line,
//! a lit row for each message that mentions the user, and a pill at the top that jumps back
//! to the line while it is scrolled out of view above.

use bevy::picking::events::PointerClick;
use bevy::prelude::*;
use bevy::ui::{UiGlobalTransform, UiSystems};

use super::{NOTE_FONT, TimelineRows, bold};
use crate::client_bridge::TimelineState;
use crate::ui::links::{JUMP_PAGES, JumpTarget};
use crate::ui::style::{MENTION_BADGE, rounded};
use crate::ui::timeline::TimelineView;

/// The fill of a message that mentions the user: the mention badge's colour, faint.
pub const MENTION_ROW: Color = Color::srgba(1.0, 0.361, 0.541, 0.10);

/// A message drawn lit because it mentions the user. A jump highlight fades back to this.
#[derive(Component, Debug)]
pub struct MentionTint;

/// The "New messages" line above the first unread message.
#[derive(Component, Debug)]
pub struct UnreadLine;

/// The pill at the top of the rows: "N new messages", pressed to jump to the line.
#[derive(Component, Debug)]
pub struct UnreadPill;

/// The pill's words.
#[derive(Component, Debug)]
pub struct UnreadPillText;

pub(super) struct UnreadViewPlugin;

impl Plugin for UnreadViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, jump_from_the_pill)
            .add_systems(PostUpdate, show_unread_pill.after(UiSystems::Layout));
    }
}

/// Light `message` if it mentions the user: a faint fill and an accent bar on its left.
pub(super) fn tint_mention(message: &mut EntityCommands, row: &crate::ui::timeline::TimelineRow) {
    if row.mentions_me {
        message.insert((MentionTint, BackgroundColor(MENTION_ROW)));
        message.entry::<Node>().and_modify(|mut node| {
            node.border = UiRect::left(px(2));
        });
        message.insert(BorderColor::all(MENTION_BADGE));
    }
}

/// "New messages" on the right of an accent rule, above the first message not yet read.
pub(super) fn spawn_unread_line(rows: &mut ChildSpawnerCommands) -> Entity {
    rows.spawn((
        Node {
            align_items: AlignItems::Center,
            column_gap: px(10),
            flex_shrink: 0.0,
            margin: UiRect::vertical(px(8)),
            ..default()
        },
        UnreadLine,
    ))
    .with_children(|line| {
        line.spawn((
            Node {
                flex_grow: 1.0,
                height: px(1),
                ..default()
            },
            BackgroundColor(MENTION_BADGE.with_alpha(0.8)),
        ));
        line.spawn((
            Text::new("New messages"),
            bold(NOTE_FONT),
            TextColor(MENTION_BADGE),
            TextLayout::no_wrap(),
        ));
    })
    .id()
}

/// The pill, hidden until the line is out of view above. It floats over the top of the rows
/// and takes no room in the column.
pub(super) fn unread_pill() -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            top: px(6),
            left: px(0),
            right: px(0),
            justify_content: JustifyContent::Center,
            ..default()
        },
        Pickable::IGNORE,
        children![(
            rounded(
                Node {
                    display: Display::None,
                    align_items: AlignItems::Center,
                    column_gap: px(8),
                    padding: UiRect::axes(px(14), px(5)),
                    ..default()
                },
                999.0,
            ),
            BackgroundColor(MENTION_BADGE),
            BoxShadow::new(Color::BLACK.with_alpha(0.35), px(0), px(2), px(0), px(8)),
            UnreadPill,
            children![(
                Text::new(""),
                bold(NOTE_FONT),
                TextColor(Color::WHITE),
                TextLayout::no_wrap(),
                Pickable::IGNORE,
                UnreadPillText,
            )],
        )],
    )
}

/// The pill's words for `count` new messages.
#[must_use]
pub fn pill_label(count: usize) -> String {
    if count == 1 {
        "↑  1 new message".to_owned()
    } else {
        format!("↑  {count} new messages")
    }
}

/// Show the pill while the line is drawn above the top of the rows, and hide it otherwise.
/// Runs after layout, so it sees where the line really is.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_unread_pill(
    view: Res<TimelineView>,
    line: Query<(&ComputedNode, &UiGlobalTransform), With<UnreadLine>>,
    rows: Single<(&ComputedNode, &UiGlobalTransform), With<TimelineRows>>,
    mut pill: Single<&mut Node, With<UnreadPill>>,
    mut text: Single<&mut Text, With<UnreadPillText>>,
    next: Option<ResMut<crate::redraw::NextFrame>>,
) {
    let (rows_node, rows_place) = rows.into_inner();
    let above = line.iter().next().is_some_and(|(node, place)| {
        let rows_top = rows_place.translation.y - rows_node.size().y / 2.0;
        let line_bottom = place.translation.y + node.size().y / 2.0;
        node.size().y > 0.0 && line_bottom < rows_top
    });
    let display = if above && view.new_messages > 0 {
        Display::Flex
    } else {
        Display::None
    };
    if pill.display != display {
        pill.display = display;
        if let Some(mut next) = next {
            // Laid out and drawn on the next frame, even if nothing else happens.
            next.asap();
        }
    }
    let label = pill_label(view.new_messages);
    if display == Display::Flex && text.0 != label {
        text.0 = label;
    }
}

/// The pill is spawned inside `children!`, where it cannot be given an observer.
fn jump_from_the_pill(mut commands: Commands, added: Query<Entity, Added<UnreadPill>>) {
    for pill in &added {
        commands.entity(pill).observe(jump_to_first_unread);
    }
}

/// Bring the first unread message into view, as a link to it would.
// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn jump_to_first_unread(
    _click: On<PointerClick>,
    view: Res<TimelineView>,
    timeline: Res<TimelineState>,
    mut jump: ResMut<JumpTarget>,
) {
    let Some(room_id) = timeline.room_id.clone() else {
        return;
    };
    let Some(event_id) = view
        .rows
        .iter()
        .find(|row| row.first_unread)
        .and_then(|row| row.event_id.clone())
    else {
        return;
    };
    tracing::info!("jumped to the first unread message");
    *jump = JumpTarget {
        sought: Some((room_id, event_id)),
        pages_left: JUMP_PAGES,
        found: false,
    };
}

#[cfg(test)]
mod tests {
    use super::pill_label;

    #[test]
    fn the_pill_counts_the_new_messages() {
        assert_eq!(pill_label(1), "↑  1 new message");
        assert_eq!(pill_label(7), "↑  7 new messages");
    }
}
