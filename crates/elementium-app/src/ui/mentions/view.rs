//! The view: a list just above the composer while an `@` is being typed. Each row shows the
//! person's initial on a coloured disc, their name, and their user id; the highlighted row is
//! tinted. Hovering a row highlights it and clicking picks it. Needs the render plugins.

use bevy::picking::events::{PointerClick, PointerEnter};
use bevy::prelude::*;

use super::{Candidate, MAX_ROWS, MentionPicker, MentionsSet, PickMention};
use crate::ui::avatars::{AvatarImage, AvatarSystems, picture_layer};
use crate::ui::composer::ComposerInput;
use crate::ui::style::{LINE_2, MUTED_TEXT, SELECTED_ROW, TEXT, avatar_color, rounded};

const NAME_FONT: f32 = 14.0;
const ID_FONT: f32 = 12.5;
const DISC: f32 = 22.0;
/// Solid, so the busy timeline behind does not read through the list.
const LIST_FILL: Color = Color::srgb(0.05, 0.065, 0.12);

/// The list, a child of the composer's field.
#[derive(Component)]
struct MentionList;

/// A row: its place in the list.
#[derive(Component, Clone, Copy)]
struct Row(usize);

#[derive(Component)]
struct RowName;

#[derive(Component)]
struct RowId;

#[derive(Component)]
struct RowDisc;

#[derive(Component)]
struct RowInitial;

/// The mention list's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct MentionsViewPlugin;

impl Plugin for MentionsViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Update,
            (attach_list, show_list)
                .chain()
                .after(MentionsSet)
                .before(AvatarSystems),
        );
    }
}

fn font(size: f32) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        ..default()
    }
}

/// The letter on a person's disc: the first letter of their name, past any `@`.
fn initial(name: &str) -> String {
    name.trim_start_matches('@')
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default()
}

fn row(index: usize) -> impl Bundle {
    (
        Row(index),
        Node {
            display: Display::None,
            align_items: AlignItems::Center,
            column_gap: px(8),
            padding: UiRect::axes(px(8), px(5)),
            border_radius: BorderRadius::all(px(8)),
            ..default()
        },
        BackgroundColor(Color::NONE),
        children![
            (
                Node {
                    width: px(DISC),
                    height: px(DISC),
                    flex_shrink: 0.0,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    border_radius: BorderRadius::all(px(DISC / 2.0)),
                    ..default()
                },
                BackgroundColor(Color::NONE),
                Pickable::IGNORE,
                RowDisc,
                children![
                    (
                        Text::new(""),
                        font(ID_FONT),
                        TextColor(Color::WHITE),
                        Pickable::IGNORE,
                        RowInitial,
                    ),
                    // Their picture covers the initial once it is fetched.
                    (
                        picture_layer(None, BorderRadius::all(px(DISC / 2.0))),
                        Pickable::IGNORE,
                    ),
                ],
            ),
            (
                Text::new(""),
                font(NAME_FONT),
                TextColor(TEXT),
                TextLayout::no_wrap(),
                Pickable::IGNORE,
                RowName,
            ),
            (
                Text::new(""),
                font(ID_FONT),
                TextColor(MUTED_TEXT),
                TextLayout::no_wrap(),
                Pickable::IGNORE,
                RowId,
            ),
        ],
    )
}

/// Hang the list off the composer's field once the field exists: above it, as wide as it.
fn attach_list(
    mut commands: Commands,
    added: Query<&ChildOf, Added<ComposerInput>>,
    lists: Query<(), With<MentionList>>,
) {
    let Some(field) = added.iter().next().map(ChildOf::parent) else {
        return;
    };
    if !lists.is_empty() {
        return;
    }
    let list = commands
        .spawn((
            MentionList,
            rounded(
                Node {
                    display: Display::None,
                    position_type: PositionType::Absolute,
                    left: px(0),
                    right: px(0),
                    bottom: percent(100),
                    margin: UiRect::bottom(px(6)),
                    flex_direction: FlexDirection::Column,
                    padding: px(4).all(),
                    row_gap: px(1),
                    border: px(1).all(),
                    ..default()
                },
                10.0,
            ),
            BackgroundColor(LIST_FILL),
            BoxShadow::new(Color::BLACK.with_alpha(0.45), px(0), px(6), px(0), px(18)),
            GlobalZIndex(10),
            ChildOf(field),
        ))
        // After the bundle: `rounded` already holds a border colour.
        .insert(BorderColor::all(LINE_2))
        .id();
    for index in 0..MAX_ROWS {
        commands
            .spawn((row(index), ChildOf(list)))
            .observe(
                |click: On<PointerClick>,
                 rows: Query<&Row>,
                 mut picks: MessageWriter<PickMention>| {
                    if let Ok(Row(index)) = rows.get(click.entity).copied() {
                        picks.write(PickMention(index));
                    }
                },
            )
            .observe(
                |enter: On<PointerEnter>, rows: Query<&Row>, mut picker: ResMut<MentionPicker>| {
                    if let Ok(Row(index)) = rows.get(enter.entity).copied()
                        && index < picker.results.len()
                        && picker.selected != index
                    {
                        picker.selected = index;
                    }
                },
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::type_complexity)]
fn show_list(
    picker: Res<MentionPicker>,
    mut lists: Query<&mut Node, (With<MentionList>, Without<Row>)>,
    mut rows: Query<(&Row, &Children, &mut Node, &mut BackgroundColor), Without<RowDisc>>,
    mut discs: Query<(&Children, &mut BackgroundColor), (With<RowDisc>, Without<Row>)>,
    mut texts: Query<(&mut Text, Has<RowName>, Has<RowId>, Has<RowInitial>)>,
    mut pictures: Query<&mut AvatarImage>,
) {
    if !picker.is_changed() {
        return;
    }
    let open = picker.is_open();
    for mut list in &mut lists {
        let display = if open { Display::Flex } else { Display::None };
        if list.display != display {
            list.display = display;
        }
    }
    for (&Row(index), children, mut node, mut background) in &mut rows {
        let shown: Option<&Candidate> = open.then(|| picker.results.get(index)).flatten();
        let display = if shown.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
        let fill = if shown.is_some() && index == picker.selected {
            SELECTED_ROW
        } else {
            Color::NONE
        };
        if background.0 != fill {
            background.0 = fill;
        }
        let Some(candidate) = shown else {
            continue;
        };
        let id_line = if candidate.name == candidate.user_id {
            String::new()
        } else {
            candidate.user_id.clone()
        };
        for child in children.iter() {
            if let Ok((disc_children, mut disc)) = discs.get_mut(child) {
                disc.0 = avatar_color(&candidate.user_id);
                let key = candidate.avatar.clone().unwrap_or_default();
                for layer in disc_children.iter() {
                    if let Ok((mut text, _, _, true)) = texts.get_mut(layer) {
                        text.0 = initial(&candidate.name);
                    } else if let Ok(mut picture) = pictures.get_mut(layer)
                        && picture.0 != key
                    {
                        picture.0.clone_from(&key);
                    }
                }
            } else if let Ok((mut text, name, id, _)) = texts.get_mut(child) {
                if name {
                    text.0.clone_from(&candidate.name);
                } else if id {
                    text.0.clone_from(&id_line);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_initial_skips_the_at_and_is_upper_case() {
        assert_eq!(initial("alice"), "A");
        assert_eq!(initial("@bob:example.org"), "B");
        assert_eq!(initial(""), "");
    }
}
