//! The view: a solid card in front of everything else while the shortcuts card is open, two
//! columns of sections. Rebuilt when the keymap changes. Needs the render plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::{Activate, Button};

use super::{HelpRow, ShortcutsHelpOpen, ToggleShortcutsHelp, sections};
use crate::ui::fit::FitToView;
use crate::ui::keymap::{Keymap, Shortcut, ShortcutGroup};
use crate::ui::layout::OVERLAY_Z;
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, spawn_panel_with};
use crate::ui::style::{
    BADGE, MUTED_TEXT, SECONDARY_BUTTON, TEXT, TEXT_2, card, radius, rounded, text_font,
};

/// Centred, in front of the other cards: it can open over any of them.
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(1400, 1000),
    world: Vec2::new(1.26, 0.9),
    transform: Transform::from_xyz(0.0, 0.0, OVERLAY_Z + 0.14),
};

/// After the other cards' cameras, so its texture is drawn last.
const CAMERA_ORDER: isize = 18;

const TITLE_FONT: f32 = 38.0;
const HEADING_FONT: f32 = 22.0;
const ROW_FONT: f32 = 21.0;
const KEY_FONT: f32 = 19.0;
/// Solid: the card sits over the busy chat, which would otherwise read through it.
const CARD_FILL: Color = Color::srgb(0.03, 0.05, 0.14);
/// The sections in the left column; the rest go right.
const LEFT: [ShortcutGroup; 2] = [ShortcutGroup::Navigation, ShortcutGroup::Messages];

#[derive(Component)]
struct HelpQuad;

/// The node the sections are rebuilt under.
#[derive(Component)]
struct Columns;

#[derive(Component)]
struct HintText;

/// The card's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShortcutsHelpViewPlugin;

impl Plugin for ShortcutsHelpViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view)
            .add_systems(Update, (fill_columns, show_when_open));
    }
}

/// The line under the title.
#[must_use]
pub fn hint(keymap: &Keymap) -> String {
    let toggle = keymap
        .label(Shortcut::ShortcutsHelp)
        .map_or_else(String::new, |keys| format!("{keys} or "));
    format!("{toggle}Esc closes this card.")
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
        .insert((HelpQuad, FitToView(PANEL), Visibility::Hidden));
    let root = commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                padding: px(32).all(),
                row_gap: px(14),
                ..default()
            }),
            UiTargetCamera(ui_camera),
        ))
        .insert(BackgroundColor(CARD_FILL))
        .id();
    commands.entity(root).with_children(|root| {
        root.spawn((
            Text::new("Keyboard shortcuts"),
            text_font(TITLE_FONT, FontWeight::SEMIBOLD),
            TextColor(TEXT),
        ));
        root.spawn((
            Text::new(""),
            text_font(ROW_FONT, FontWeight::NORMAL),
            TextColor(MUTED_TEXT),
            HintText,
        ));
        root.spawn((
            Node {
                width: percent(100),
                flex_grow: 1.0,
                column_gap: px(48),
                ..default()
            },
            Columns,
        ));
        root.spawn((
            Button,
            rounded(
                Node {
                    padding: UiRect::axes(px(28), px(10)),
                    ..default()
                },
                radius::CONTROL,
            ),
            BackgroundColor(SECONDARY_BUTTON),
            children![(
                Text::new("Close"),
                text_font(ROW_FONT, FontWeight::NORMAL),
                TextColor(TEXT)
            )],
        ))
        .observe(
            |_: On<Activate>, mut toggles: MessageWriter<ToggleShortcutsHelp>| {
                toggles.write(ToggleShortcutsHelp);
            },
        );
    });
}

fn spawn_row(column: &mut ChildSpawnerCommands, row: &HelpRow) {
    column
        .spawn(Node {
            width: percent(100),
            justify_content: JustifyContent::SpaceBetween,
            align_items: AlignItems::Center,
            column_gap: px(16),
            ..default()
        })
        .with_children(|line| {
            line.spawn((
                Text::new(row.description),
                text_font(ROW_FONT, FontWeight::NORMAL),
                TextColor(TEXT_2),
            ));
            line.spawn((
                rounded(
                    Node {
                        padding: UiRect::axes(px(10), px(3)),
                        ..default()
                    },
                    radius::ROW,
                ),
                BackgroundColor(BADGE),
                children![(
                    Text::new(row.keys.clone()),
                    text_font(KEY_FONT, FontWeight::MEDIUM),
                    TextColor(TEXT)
                )],
            ));
        });
}

fn spawn_column(
    parent: &mut ChildSpawnerCommands,
    sections: &[(ShortcutGroup, Vec<HelpRow>)],
    left: bool,
) {
    parent
        .spawn(Node {
            flex_direction: FlexDirection::Column,
            flex_grow: 1.0,
            flex_basis: px(0),
            row_gap: px(5),
            ..default()
        })
        .with_children(|column| {
            for (group, rows) in sections {
                if LEFT.contains(group) != left {
                    continue;
                }
                column.spawn((
                    Text::new(group.title()),
                    text_font(HEADING_FONT, FontWeight::SEMIBOLD),
                    TextColor(MUTED_TEXT),
                    Node {
                        margin: px(10).top(),
                        ..default()
                    },
                ));
                for row in rows {
                    spawn_row(column, row);
                }
            }
        });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn fill_columns(
    mut commands: Commands,
    keymap: Res<Keymap>,
    columns: Query<Entity, With<Columns>>,
    added: Query<(), Added<Columns>>,
    mut hints: Query<&mut Text, With<HintText>>,
) {
    if !keymap.is_changed() && added.is_empty() {
        return;
    }
    let sections = sections(&keymap);
    for entity in &columns {
        commands
            .entity(entity)
            .despawn_children()
            .with_children(|parent| {
                spawn_column(parent, &sections, true);
                spawn_column(parent, &sections, false);
            });
    }
    let wanted = hint(&keymap);
    for mut text in &mut hints {
        if text.0 != wanted {
            text.0.clone_from(&wanted);
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    open: Res<ShortcutsHelpOpen>,
    mut quads: Query<&mut Visibility, (With<HelpQuad>, With<PanelQuad>)>,
) {
    let wanted = if open.0 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::keymap::ModifierStyle;

    #[test]
    fn the_hint_names_the_chord_that_closes_the_card() {
        let mut keymap = Keymap::with_style(ModifierStyle::Pc);
        assert_eq!(hint(&keymap), "Ctrl+/ or Esc closes this card.");
        keymap.rebind(Shortcut::ShortcutsHelp, None).ok();
        assert_eq!(hint(&keymap), "Esc closes this card.");
    }
}
