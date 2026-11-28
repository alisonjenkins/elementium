//! The view: a solid card in front of the chat while the switcher is open, listing a window of
//! rooms around the highlight. Needs the render plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use super::{RoomSwitcher, switcher_label};
use crate::call::CallStatus;
use crate::client_bridge::{AuthState, RoomsState};
use crate::ui::call_bar::held_call_room;
use crate::ui::fit::FitToView;
use crate::ui::focus::OpenPanels;
use crate::ui::layout::OVERLAY_Z;
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, spawn_panel_with};
use crate::ui::style::{MUTED_TEXT, SELECTED_GLOW, SELECTED_ROW, card, rounded};

/// Centred, in front of the other dialogs' depth so it covers the chat.
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 720),
    world: Vec2::new(1.2, 0.9),
    transform: Transform::from_xyz(0.0, 0.0, OVERLAY_Z + 0.06),
};

/// After the other dialogs' cameras, so its texture is drawn last.
const CAMERA_ORDER: isize = 11;

/// Rows on the card at once; the window follows the highlight through longer lists.
const ROWS: usize = 9;

const TITLE_FONT: f32 = 40.0;
const ROW_FONT: f32 = 30.0;
const HINT_FONT: f32 = 24.0;
/// Solid: the card sits over the busy chat, which would otherwise read through it.
const CARD_FILL: Color = Color::srgb(0.03, 0.05, 0.14);

#[derive(Component)]
struct SwitcherQuad;

/// One row slot, by its place on the card.
#[derive(Component)]
struct Row(usize);

/// The room list's first row index on the card: the highlight stays in view, centred where the
/// list is long enough.
#[must_use]
pub fn window_start(len: usize, selected: Option<usize>, rows: usize) -> usize {
    let Some(selected) = selected else {
        return 0;
    };
    let last_start = len.saturating_sub(rows);
    selected.saturating_sub(rows / 2).min(last_start)
}

/// The switcher's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct RoomSwitcherViewPlugin;

impl Plugin for RoomSwitcherViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view)
            .add_systems(Update, (show_rows, show_when_open));
    }
}

fn font(size: f32) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        ..default()
    }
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
        .insert((SwitcherQuad, FitToView(PANEL), Visibility::Hidden));
    let root = commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                padding: px(28).all(),
                row_gap: px(8),
                ..default()
            }),
            UiTargetCamera(ui_camera),
        ))
        .insert(BackgroundColor(CARD_FILL))
        .id();
    commands.entity(root).with_children(|root| {
        root.spawn((Text::new("Switch room"), font(TITLE_FONT)));
        for slot in 0..ROWS {
            root.spawn((
                rounded(
                    Node {
                        width: px(880),
                        padding: UiRect::axes(px(18), px(8)),
                        border: px(2).all(),
                        ..default()
                    },
                    12.0,
                ),
                BackgroundColor(Color::NONE),
                BorderColor::all(Color::NONE),
                Row(slot),
                children![(Text::new(""), TextLayout::no_wrap(), font(ROW_FONT))],
            ));
        }
        root.spawn((
            Text::new("Up and Down move, Enter opens, Escape closes. The call stays where it is."),
            font(HINT_FONT),
            TextColor(MUTED_TEXT),
        ));
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_rows(
    rooms: Res<RoomsState>,
    switcher: Res<RoomSwitcher>,
    call: Res<CallStatus>,
    mut rows: Query<(&Row, &Children, &mut BackgroundColor, &mut BorderColor)>,
    mut texts: Query<&mut Text>,
) {
    if !(rooms.is_changed() || switcher.is_changed() || call.is_changed()) {
        return;
    }
    let selected = switcher
        .selected
        .as_deref()
        .and_then(|id| rooms.rooms.iter().position(|room| room.room_id == id));
    let start = window_start(rooms.rooms.len(), selected, ROWS);
    let call_room = held_call_room(&call);
    for (Row(slot), children, mut fill, mut border) in &mut rows {
        let index = start.saturating_add(*slot);
        let room = rooms.rooms.get(index);
        let label = room.map_or_else(String::new, |room| switcher_label(room, call_room));
        let highlighted = room.is_some() && selected == Some(index);
        fill.0 = if highlighted {
            SELECTED_ROW
        } else {
            Color::NONE
        };
        *border = BorderColor::all(if highlighted {
            SELECTED_GLOW
        } else {
            Color::NONE
        });
        for child in children {
            if let Ok(mut text) = texts.get_mut(*child)
                && text.0 != label
            {
                text.0.clone_from(&label);
            }
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    auth: Res<AuthState>,
    panels: Res<OpenPanels>,
    mut quads: Query<&mut Visibility, (With<SwitcherQuad>, With<PanelQuad>)>,
) {
    let shown = panels.room_switcher && matches!(*auth, AuthState::SignedIn(_));
    let wanted = if shown {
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
    use super::window_start;

    #[test]
    fn the_window_keeps_the_highlight_in_view() {
        assert_eq!(window_start(3, Some(2), 9), 0);
        assert_eq!(window_start(20, None, 9), 0);
        assert_eq!(window_start(20, Some(3), 9), 0);
        assert_eq!(window_start(20, Some(10), 9), 6);
        assert_eq!(window_start(20, Some(19), 9), 11);
    }
}
