//! The view: a solid card in front of the chat while the picker is open, with the search field,
//! a grid of emoji around the highlighted one, and the highlighted one's name. Needs the render
//! plugins.

use bevy::picking::events::{PointerClick, PointerEnter};
use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle};
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::TextInput;

use super::{COLUMNS, EmojiPicker, EmojiSearchField, GRID_ROWS, PickEmoji};
use crate::ui::fit::FitToView;
use crate::ui::focus::OpenPanels;
use crate::ui::layout::OVERLAY_Z;
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, spawn_panel_with};
use crate::ui::style::{FIELD_BACKGROUND, MUTED_TEXT, SELECTED_GLOW, SELECTED_ROW, card, rounded};

/// Centred, in front of the delete card's depth so it covers the chat.
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 840),
    world: Vec2::new(1.2, 1.05),
    transform: Transform::from_xyz(0.0, 0.0, OVERLAY_Z + 0.09),
};

/// After the other dialogs' cameras, so its texture is drawn last.
const CAMERA_ORDER: isize = 16;

const TITLE_FONT: f32 = 40.0;
const FIELD_FONT: f32 = 30.0;
const EMOJI_FONT: f32 = 52.0;
const NAME_FONT: f32 = 28.0;
const HINT_FONT: f32 = 24.0;
/// One grid cell, square.
const SLOT: f32 = 84.0;
/// Solid: the card sits over the busy chat, which would otherwise read through it.
const CARD_FILL: Color = Color::srgb(0.03, 0.05, 0.14);

/// The card's title.
pub const TITLE: &str = "React with an emoji";
/// The line under the grid.
pub const HINT: &str = "Type to search. Arrows move, Enter reacts, Escape closes.";
/// The name line when the search matches nothing.
pub const NO_MATCH: &str = "No emoji match that search.";

#[derive(Component)]
struct PickerQuad;

/// A grid cell: its place among the cells on the card.
#[derive(Component, Clone, Copy)]
struct Slot(usize);

#[derive(Component)]
struct SlotGlyph;

#[derive(Component)]
struct NameText;

/// The picker's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmojiPickerViewPlugin;

impl Plugin for EmojiPickerViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view)
            .add_systems(Update, (show_grid, show_when_open));
    }
}

fn font(size: f32) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        ..default()
    }
}

/// The result a cell shows, if any.
fn shown(picker: &EmojiPicker, slot: usize) -> Option<usize> {
    let index = picker.first_shown().saturating_add(slot);
    (index < picker.results.len()).then_some(index)
}

fn slot(index: usize) -> impl Bundle {
    (
        Slot(index),
        rounded(
            Node {
                width: px(SLOT),
                height: px(SLOT),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                border: px(2).all(),
                ..default()
            },
            14.0,
        ),
        BackgroundColor(Color::NONE),
        children![(Text::new(""), font(EMOJI_FONT), SlotGlyph)],
    )
}

fn spawn_view(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let Panel { ui_camera, quad } = spawn_panel_with(
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        PANEL,
        CAMERA_ORDER,
        PanelLook::Glass,
    );
    commands
        .entity(quad)
        .insert((PickerQuad, FitToView(PANEL), Visibility::Hidden));
    let root = commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                padding: px(32).all(),
                row_gap: px(16),
                ..default()
            }),
            UiTargetCamera(ui_camera),
        ))
        .insert(BackgroundColor(CARD_FILL))
        .id();
    commands.entity(root).with_children(|root| {
        root.spawn((Text::new(TITLE), font(TITLE_FONT)));
        root.spawn((
            rounded(
                Node {
                    width: px(860),
                    padding: px(10).all(),
                    ..default()
                },
                10.0,
            ),
            BackgroundColor(FIELD_BACKGROUND),
            children![(
                Node {
                    width: percent(100),
                    ..default()
                },
                TextInput,
                EditableText::new(""),
                TextLayout::no_wrap(),
                font(FIELD_FONT),
                TextColor(Color::WHITE),
                TextCursorStyle::default(),
                EmojiSearchField,
            )],
        ));
        root.spawn(Node {
            display: Display::Grid,
            grid_template_columns: RepeatedGridTrack::px(
                u16::try_from(COLUMNS).unwrap_or(u16::MAX),
                SLOT,
            ),
            column_gap: px(2),
            row_gap: px(2),
            ..default()
        })
        .with_children(|grid| {
            for index in 0..COLUMNS.saturating_mul(GRID_ROWS) {
                grid.spawn(slot(index))
                    .observe(
                        |click: On<PointerClick>,
                         slots: Query<&Slot>,
                         picker: Res<EmojiPicker>,
                         mut picks: MessageWriter<PickEmoji>| {
                            let Ok(Slot(slot)) = slots.get(click.entity).copied() else {
                                return;
                            };
                            if let Some(index) = shown(&picker, slot) {
                                picks.write(PickEmoji(index));
                            }
                        },
                    )
                    .observe(
                        |enter: On<PointerEnter>,
                         slots: Query<&Slot>,
                         mut picker: ResMut<EmojiPicker>| {
                            let Ok(Slot(slot)) = slots.get(enter.entity).copied() else {
                                return;
                            };
                            if let Some(index) = shown(&picker, slot)
                                && picker.selected != index
                            {
                                picker.selected = index;
                            }
                        },
                    );
            }
        });
        root.spawn((Text::new(""), font(NAME_FONT), NameText));
        root.spawn((Text::new(HINT), font(HINT_FONT), TextColor(MUTED_TEXT)));
    });
}

/// The words under the grid for the highlighted emoji.
fn describe(picker: &EmojiPicker) -> String {
    picker.highlighted().map_or_else(
        || NO_MATCH.to_owned(),
        |emoji| {
            emoji.shortcode().map_or_else(
                || emoji.name().to_owned(),
                |code| format!("{}  :{code}:", emoji.name()),
            )
        },
    )
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_grid(
    picker: Res<EmojiPicker>,
    mut slots: Query<(&Slot, &Children, &mut BackgroundColor, &mut BorderColor)>,
    mut glyphs: Query<&mut Text, (With<SlotGlyph>, Without<NameText>)>,
    mut names: Query<&mut Text, (With<NameText>, Without<SlotGlyph>)>,
) {
    if !picker.is_changed() {
        return;
    }
    for (&Slot(slot), children, mut background, mut border) in &mut slots {
        let index = shown(&picker, slot);
        let glyph = index
            .and_then(|index| picker.results.get(index))
            .map_or("", |emoji| emoji.as_str());
        for child in children.iter() {
            if let Ok(mut text) = glyphs.get_mut(child)
                && text.0 != glyph
            {
                glyph.clone_into(&mut text.0);
            }
        }
        let selected = index == Some(picker.selected);
        let (fill, edge) = if selected {
            (SELECTED_ROW, SELECTED_GLOW)
        } else {
            (Color::NONE, Color::NONE)
        };
        if background.0 != fill {
            background.0 = fill;
        }
        let edge = BorderColor::all(edge);
        if *border != edge {
            *border = edge;
        }
    }
    let name = describe(&picker);
    for mut text in &mut names {
        if text.0 != name {
            text.0.clone_from(&name);
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    panels: Res<OpenPanels>,
    mut quads: Query<&mut Visibility, (With<PickerQuad>, With<PanelQuad>)>,
) {
    let wanted = if panels.emoji_picker {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut quads {
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}
