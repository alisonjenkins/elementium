//! New messages as small cards over the stream, while a watch party has the chat folded.
//!
//! Each message that arrives in the open room while the chat is folded away shows as a
//! see-through card at the bottom left of the stage: at most [`MAX_CARDS`], the oldest going
//! first, and each fading out after [`CARD_FOR`]. History never makes a card, nor does this
//! user's own message. Clicking a card shows the chat again.
//!
//! Frames run only for the fade: a card asks [`NextFrame`] for one when its fade is due.

use std::collections::HashSet;
use std::time::Duration;

use bevy::picking::events::PointerClick;
use bevy::platform::time::Instant;
use bevy::prelude::*;
use elementium_client::Media;

use crate::call::stage::ShownFocus;
use crate::redraw::NextFrame;
use crate::ui::avatars::picture_layer;
use crate::ui::chat_fold::{ChatFold, chat_folded};
use crate::ui::style::{TEXT, avatar_color, initial, text_font};
use crate::ui::timeline::{RowKind, TimelineRow, TimelineView};

/// The most cards shown at once.
pub const MAX_CARDS: usize = 3;
/// How long a card shows, fade included.
pub const CARD_FOR: Duration = Duration::from_secs(8);
/// How long the fade at the end takes.
pub const FADE_FOR: Duration = Duration::from_millis(600);
/// The longest body a card shows before it is cut short.
const BODY_CHARS: usize = 140;
const CARD_WIDTH: f32 = 300.0;
const CARD_INSET: f32 = 16.0;
/// Room left under the cards for the screen's name pill.
const ABOVE_PILL: f32 = 52.0;
const AVATAR: f32 = 20.0;
/// How opaque a card's fill is before it fades.
const CARD_ALPHA: f32 = 0.62;

/// One message on a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageCard {
    pub id: String,
    pub sender: String,
    pub avatar: Option<Media>,
    pub body: String,
}

/// The cards shown now, oldest first, with when each arrived.
#[derive(Resource, Debug, Default)]
pub struct ChatCards {
    pub cards: Vec<(MessageCard, Instant)>,
}

/// The messages already seen in the open room, so only new ones make cards.
#[derive(Debug, Default)]
struct Seen {
    room: String,
    ids: HashSet<String>,
}

/// Whether a row is this user's own: they can change it, delete it, or it is still sending.
const fn own(row: &TimelineRow) -> bool {
    row.editable || row.deletable || row.status.is_some()
}

/// The rows not seen before, as cards, noting them as seen. A room seen for the first time is
/// history: it makes no cards.
fn arrived(seen: &mut Seen, view: &TimelineView) -> Vec<MessageCard> {
    let fresh_room = seen.room != view.title;
    if fresh_room {
        view.title.clone_into(&mut seen.room);
        seen.ids.clear();
    }
    view.rows
        .iter()
        .filter(|row| seen.ids.insert(row.id.clone()))
        .filter(|row| !fresh_room && !view.in_thread && !own(row))
        .filter(|row| row.kind == RowKind::Message)
        .map(|row| MessageCard {
            id: row.id.clone(),
            sender: row.sender.clone(),
            avatar: row.avatar.clone(),
            body: short(&row.body),
        })
        .collect()
}

/// `body` on one line, cut to [`BODY_CHARS`] with an ellipsis.
#[must_use]
pub fn short(body: &str) -> String {
    let line = body.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= BODY_CHARS {
        return line;
    }
    let mut cut: String = line.chars().take(BODY_CHARS).collect();
    cut.push('\u{2026}');
    cut
}

/// How opaque a card is `age` after it arrived: whole until its fade, then down to nothing.
#[must_use]
pub fn opacity(age: Duration) -> f32 {
    let left = CARD_FOR.saturating_sub(age);
    (left.as_secs_f32() / FADE_FOR.as_secs_f32()).clamp(0.0, 1.0)
}

/// Collects new messages into cards while the chat is folded.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn collect(
    view: Res<TimelineView>,
    (shown, fold): (Res<ShownFocus>, Res<ChatFold>),
    mut seen: Local<Seen>,
    mut cards: ResMut<ChatCards>,
) {
    let folded = chat_folded(&shown, *fold);
    if !folded && !cards.cards.is_empty() {
        cards.cards.clear();
    }
    if !view.is_changed() {
        return;
    }
    let new = arrived(&mut seen, &view);
    if !folded || new.is_empty() {
        return;
    }
    let now = Instant::now();
    cards.cards.extend(new.into_iter().map(|card| (card, now)));
    let over = cards.cards.len().saturating_sub(MAX_CARDS);
    cards.cards.drain(..over);
    tracing::debug!(cards = cards.cards.len(), "watch party message cards");
}

/// Drops cards that have faded out, and asks for the frames their fades need.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn expire(mut cards: ResMut<ChatCards>, mut next: Option<ResMut<NextFrame>>) {
    if cards.cards.is_empty() {
        return;
    }
    let now = Instant::now();
    if cards
        .cards
        .iter()
        .any(|(_, at)| now.saturating_duration_since(*at) >= CARD_FOR)
    {
        cards
            .cards
            .retain(|(_, at)| now.saturating_duration_since(*at) < CARD_FOR);
    }
    let Some(next) = next.as_mut() else {
        return;
    };
    for (_, at) in &cards.cards {
        let age = now.saturating_duration_since(*at);
        let fade_at = CARD_FOR.saturating_sub(FADE_FOR);
        if age >= fade_at {
            next.asap();
        } else {
            next.within(fade_at.saturating_sub(age));
        }
    }
}

/// The column the cards stack in.
#[derive(Component)]
pub struct CardColumn;

/// Where the column goes for a watched screen drawn at `tile` on an image `height` pixels
/// tall: its left and bottom, in pixels, inside the picture's bottom left corner above the
/// screen's name pill.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn column_place(tile: Rect, height: f32) -> (f32, f32) {
    (tile.min.x + CARD_INSET, height - tile.max.y + ABOVE_PILL)
}

/// One card on screen, by its message's id.
#[derive(Component)]
struct CardNode(String);

fn open_chat(mut click: On<PointerClick>, mut fold: ResMut<ChatFold>) {
    click.propagate(false);
    fold.0 = false;
}

/// Spawns the cards' column on the stage chrome's image.
pub fn spawn_card_column(commands: &mut Commands, ui_camera: Entity) {
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: px(CARD_INSET),
            bottom: px(ABOVE_PILL),
            width: px(CARD_WIDTH),
            flex_direction: FlexDirection::Column,
            row_gap: px(6),
            ..default()
        },
        Pickable::IGNORE,
        CardColumn,
        UiTargetCamera(ui_camera),
    ));
}

fn card(card: &MessageCard) -> impl Bundle {
    let name = card.sender.clone();
    (
        Node {
            padding: UiRect::axes(px(10), px(7)),
            column_gap: px(8),
            align_items: AlignItems::FlexStart,
            border_radius: BorderRadius::all(px(10)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.03, 0.04, 0.08, CARD_ALPHA)),
        CardNode(card.id.clone()),
        children![
            (
                Node {
                    width: px(AVATAR),
                    height: px(AVATAR),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(percent(50)),
                    ..default()
                },
                BackgroundColor(avatar_color(&name)),
                Pickable::IGNORE,
                children![
                    (
                        Text::new(initial(&name)),
                        text_font(10.0, FontWeight::BOLD),
                        TextColor(TEXT),
                        Pickable::IGNORE,
                    ),
                    picture_layer(card.avatar.as_ref(), BorderRadius::all(percent(50))),
                ],
            ),
            (
                Text::new(format!("{name}  ")),
                text_font(12.5, FontWeight::SEMIBOLD),
                TextColor(avatar_color(&name)),
                Pickable::IGNORE,
                children![(
                    TextSpan::new(card.body.clone()),
                    text_font(12.5, FontWeight::NORMAL),
                    TextColor(TEXT),
                )],
            ),
        ],
    )
}

/// Keeps the column's cards those in [`ChatCards`], each at its fade.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_cards(
    mut commands: Commands,
    cards: Res<ChatCards>,
    column: Single<Entity, With<CardColumn>>,
    shown: Query<(Entity, &CardNode)>,
    mut paints: Query<(&mut BackgroundColor, Option<&mut TextColor>)>,
    children: Query<&Children>,
) {
    let wanted: Vec<&str> = cards
        .cards
        .iter()
        .map(|(card, _)| card.id.as_str())
        .collect();
    let on_screen: Vec<&str> = shown.iter().map(|(_, node)| node.0.as_str()).collect();
    if cards.is_changed() && wanted != on_screen {
        commands.entity(*column).despawn_children();
        for (message, _) in &cards.cards {
            commands
                .spawn((card(message), ChildOf(*column)))
                .observe(open_chat);
        }
        return;
    }
    // Fading: only cards past the start of their fade change.
    let now = Instant::now();
    for (entity, node) in &shown {
        let Some((_, at)) = cards.cards.iter().find(|(card, _)| card.id == node.0) else {
            continue;
        };
        let alpha = opacity(now.saturating_duration_since(*at));
        if alpha >= 1.0 {
            continue;
        }
        for each in std::iter::once(entity).chain(children.iter_descendants(entity)) {
            if let Ok((mut background, text)) = paints.get_mut(each) {
                // The card's own fill is see-through to start with; the rest is solid.
                let full = if each == entity { CARD_ALPHA } else { 1.0 };
                let faded = background.0.with_alpha(full * alpha);
                background.set_if_neq(BackgroundColor(faded));
                if let Some(mut text) = text {
                    let faded = text.0.with_alpha(alpha);
                    text.set_if_neq(TextColor(faded));
                }
            }
        }
    }
}

/// The cards. Needs the render plugins; the stage chrome spawns their column.
#[derive(Debug, Default, Clone, Copy)]
pub struct ChatCardsPlugin;

impl Plugin for ChatCardsPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ChatCards>()
            .init_resource::<ChatFold>()
            .init_resource::<ShownFocus>()
            .init_resource::<TimelineView>()
            .add_systems(Update, (collect, expire, show_cards).chain());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, sender: &str, body: &str) -> TimelineRow {
        TimelineRow {
            id: id.to_owned(),
            sender: sender.to_owned(),
            body: body.to_owned(),
            ..default()
        }
    }

    fn view(title: &str, rows: Vec<TimelineRow>) -> TimelineView {
        TimelineView {
            title: title.to_owned(),
            rows,
            ..default()
        }
    }

    #[test]
    fn only_messages_after_the_room_was_first_seen_make_cards() {
        let mut seen = Seen::default();
        let history = view("General", vec![row("1", "Ada", "hi")]);
        assert!(arrived(&mut seen, &history).is_empty(), "history");
        let next = view(
            "General",
            vec![row("1", "Ada", "hi"), row("2", "Lin", "gg")],
        );
        let cards = arrived(&mut seen, &next);
        assert_eq!(cards.len(), 1);
        let first = cards
            .first()
            .map(|card| (card.sender.as_str(), card.body.as_str()));
        assert_eq!(first, Some(("Lin", "gg")));
        assert!(arrived(&mut seen, &next).is_empty(), "each message once");
        let other = view("Design", vec![row("9", "Sam", "old")]);
        assert!(
            arrived(&mut seen, &other).is_empty(),
            "another room's history"
        );
    }

    #[test]
    fn this_users_own_messages_make_no_card() {
        let mut seen = Seen::default();
        arrived(&mut seen, &view("General", vec![]));
        let mine = TimelineRow {
            editable: true,
            ..row("2", "me", "sent")
        };
        assert!(arrived(&mut seen, &view("General", vec![mine])).is_empty());
    }

    #[test]
    fn room_notices_make_no_card() {
        let mut seen = Seen::default();
        arrived(&mut seen, &view("General", vec![]));
        let joined = TimelineRow {
            kind: RowKind::State,
            ..row("2", "Lace", "Lace joined")
        };
        assert!(arrived(&mut seen, &view("General", vec![joined])).is_empty());
    }

    #[test]
    fn the_cards_sit_in_the_pictures_bottom_left_corner() {
        let tile = Rect::new(80.0, 40.0, 1680.0, 940.0);
        assert_eq!(
            column_place(tile, 1000.0),
            (80.0 + CARD_INSET, 60.0 + ABOVE_PILL)
        );
    }

    #[test]
    fn a_long_message_is_cut_to_one_short_line() {
        assert_eq!(short("two\nlines"), "two lines");
        let long = "a".repeat(300);
        let cut = short(&long);
        assert_eq!(cut.chars().count(), BODY_CHARS + 1);
        assert!(cut.ends_with('\u{2026}'));
    }

    #[test]
    fn a_card_is_whole_until_its_fade_then_fades_out() {
        assert!((opacity(Duration::ZERO) - 1.0).abs() < 1e-6);
        assert!((opacity(CARD_FOR.saturating_sub(FADE_FOR)) - 1.0).abs() < 1e-6);
        let halfway = opacity(CARD_FOR.saturating_sub(FADE_FOR / 2));
        assert!((halfway - 0.5).abs() < 1e-3, "{halfway}");
        assert!(opacity(CARD_FOR).abs() < 1e-6);
    }
}
