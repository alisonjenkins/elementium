//! Avatar tiles: a card on the call stage for each person with no camera in the call, in the
//! cell [`StageSlots`] gives them, the same shape as a video tile beside it.
//!
//! The cards are drawn on one texture-backed quad over the whole stage, a hair behind the video
//! quads so the clear parts of the image never cover a video. A card shows the person's picture
//! or initial; their name pill and speaking edge are the tile chrome's
//! ([`super::stage_chrome`]), as on a video tile.

use std::collections::HashMap;

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;
use elementium_client::Media;

use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::call::stage::{
    CellKind, ShownFocus, StageSlots, cell_in_pixels, chip_in, fit, view_layout,
};
use crate::client_bridge::RoomsState;
use crate::ui::avatars::picture_layer;
use crate::ui::call_bar::view_model;
use crate::ui::fit::PlacedChat;
use crate::ui::fit::{FitChat, FitInFront};
use crate::ui::layout;
use crate::ui::layout::ChatPanel;
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::stage_chrome::display_name;
use crate::ui::style::{CARD_BACKGROUND, avatar_color, initial, rounded};

/// A video's usual shape, so an avatar card matches the camera tiles around it.
pub const TILE_ASPECT: f32 = 16.0 / 9.0;
/// How far in front of the video quads the cards sit, in world units: enough to win the depth
/// test, too little to see. They sit in front so a card floating over a watched screen shows;
/// elsewhere they never overlap a video. The chrome sits nearer still.
const BEFORE_VIDEO: f32 = 0.0005;
/// The cards' corner radius; the tile chrome's edge follows it.
pub const AVATAR_CARD_RADIUS: f32 = 10.0;
/// The avatar circle's diameter as a share of the card's shorter side.
const AVATAR_SHARE: f32 = 0.42;
/// A chip's avatar circle's diameter as a share of the chip's height.
pub const CHIP_AVATAR_SHARE: f32 = 0.74;

/// One avatar card's place on the stage's image.
#[derive(Debug, Clone, PartialEq)]
pub struct AvatarCard {
    pub user: String,
    /// In the stage image's pixels, from the top left.
    pub rect: Rect,
    /// A chip in a big call rather than a tile.
    pub chip: bool,
}

/// The avatar cards for these stage cells: each the size of a video tile in its cell, or a
/// chip filling its cell in a big call.
#[must_use]
pub fn avatar_cards(stage: &PanelSpec, slots: &StageSlots, view: &ShownFocus) -> Vec<AvatarCard> {
    let grid = view_layout(slots, view, stage.world);
    slots
        .avatars()
        .filter_map(|(index, user)| {
            let &(cell, kind) = grid.get(index)?;
            let chip = kind == CellKind::Chip;
            let shown = if chip {
                chip_in(cell)
            } else {
                Rect::from_center_size(cell.center(), fit(TILE_ASPECT, cell.size()))
            };
            Some(AvatarCard {
                user: user.to_owned(),
                rect: cell_in_pixels(shown, stage.world, stage.pixels),
                chip,
            })
        })
        .collect()
}

#[derive(Component)]
struct AvatarQuad;

/// The node the cards are rebuilt into.
#[derive(Component)]
struct AvatarCards;

/// The avatar tiles' view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct StageAvatarsViewPlugin;

impl Plugin for StageAvatarsViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StageSlots>()
            .init_resource::<ShownFocus>()
            .init_resource::<RoomsState>()
            .init_resource::<PlacedChat>()
            .add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(Update, (show_cards, show_in_a_call));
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
        layout::STAGE,
        7,
        PanelLook::Glass,
    );
    commands.entity(quad).insert((
        AvatarQuad,
        FitChat(ChatPanel::Stage),
        FitInFront(BEFORE_VIDEO),
        Visibility::Hidden,
    ));
    commands.spawn((
        Node {
            width: percent(100),
            height: percent(100),
            ..default()
        },
        AvatarCards,
        UiTargetCamera(ui_camera),
    ));
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn card(card: &AvatarCard, picture: Option<&Media>) -> impl Bundle {
    let size = card.rect.size();
    // A chip's picture sits at its left end, nearly its height; its name is the chrome's.
    let (circle, radius, justify, pad) = if card.chip {
        let circle = size.y * CHIP_AVATAR_SHARE;
        (
            circle,
            size.y / 2.0,
            JustifyContent::Start,
            (size.y - circle) / 2.0,
        )
    } else {
        (
            size.min_element() * AVATAR_SHARE,
            AVATAR_CARD_RADIUS,
            JustifyContent::Center,
            0.0,
        )
    };
    (
        rounded(
            Node {
                position_type: PositionType::Absolute,
                left: px(card.rect.min.x),
                top: px(card.rect.min.y),
                width: px(size.x),
                height: px(size.y),
                flex_direction: if card.chip {
                    FlexDirection::Row
                } else {
                    FlexDirection::Column
                },
                justify_content: justify,
                align_items: AlignItems::Center,
                padding: UiRect::left(px(pad)),
                overflow: Overflow::clip(),
                ..default()
            },
            radius,
        ),
        BackgroundColor(CARD_BACKGROUND),
        children![(
            Node {
                width: px(circle),
                height: px(circle),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(percent(50)),
                ..default()
            },
            BackgroundColor(avatar_color(&card.user)),
            children![
                (
                    Text::new(initial(&display_name(&card.user, &HashMap::new()))),
                    font(circle * 0.45)
                ),
                picture_layer(picture, BorderRadius::all(percent(50))),
            ],
        ),],
    )
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_cards(
    mut commands: Commands,
    slots: Res<StageSlots>,
    rooms: Res<RoomsState>,
    (placed, focus): (Res<PlacedChat>, Res<ShownFocus>),
    root: Single<Entity, With<AvatarCards>>,
) {
    if !slots.is_changed() && !rooms.is_changed() && !placed.is_changed() && !focus.is_changed() {
        return;
    }
    let pictures: HashMap<&str, &Media> = rooms
        .rooms
        .iter()
        .flat_map(|room| &room.call)
        .filter_map(|member| Some((member.user_id.as_str(), member.avatar.as_ref()?)))
        .collect();
    let cards = avatar_cards(&placed.0.stage, &slots, &focus);
    tracing::debug!(count = cards.len(), "avatar tiles rebuilt");
    commands.entity(*root).despawn_children();
    commands.entity(*root).with_children(|root| {
        for shown in &cards {
            root.spawn(card(shown, pictures.get(shown.user.as_str()).copied()));
        }
    });
}

/// Shows the quad only in a call that has someone without a camera. [`FitChat`] keeps it on
/// the stage.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_in_a_call(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    slots: Res<StageSlots>,
    mut quads: Query<&mut Visibility, (With<AvatarQuad>, With<PanelQuad>)>,
) {
    let shown = if view_model(&call, &controls).is_some() && slots.avatars().next().is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut quads {
        visibility.set_if_neq(shown);
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, reason = "tests index lists they just built")]
mod tests {
    use elementium_platform::call_media::TrackId;

    use super::*;
    use crate::call::stage::StageSlot;

    fn avatar(user: &str) -> StageSlot {
        StageSlot::Avatar(user.to_owned())
    }

    #[test]
    fn no_avatars_no_cards() {
        let slots = StageSlots(vec![StageSlot::Video(TrackId("cam".to_owned()))]);
        assert!(avatar_cards(&layout::STAGE, &slots, &ShownFocus::default()).is_empty());
    }

    #[test]
    fn a_lone_avatar_fills_the_stage_at_video_shape() {
        let cards = avatar_cards(
            &layout::STAGE,
            &StageSlots(vec![avatar("@a:x")]),
            &ShownFocus::default(),
        );
        assert_eq!(cards.len(), 1);
        let size = cards[0].rect.size();
        assert!((size.x / size.y - TILE_ASPECT).abs() < 1e-3, "{size:?}");
        let pixels = layout::STAGE.pixels.as_vec2();
        assert!(cards[0].rect.min.cmpge(Vec2::ZERO).all());
        assert!(cards[0].rect.max.cmple(pixels + 1e-3).all());
        assert!((cards[0].rect.center() - pixels / 2.0).length() < 1e-3);
    }

    #[test]
    fn avatars_after_a_video_take_the_later_cells_without_overlap() {
        let slots = StageSlots(vec![
            StageSlot::Video(TrackId("cam".to_owned())),
            avatar("@a:x"),
            avatar("@b:x"),
        ]);
        let cards = avatar_cards(&layout::STAGE, &slots, &ShownFocus::default());
        assert_eq!(
            cards.iter().map(|c| c.user.as_str()).collect::<Vec<_>>(),
            ["@a:x", "@b:x"]
        );
        let shared = cards[0].rect.intersect(cards[1].rect);
        assert!(shared.is_empty() || shared.size().min_element() < 1e-3);
        // The video holds the top left cell of the 2x2 grid; the first avatar is beside it.
        assert!(cards[0].rect.min.x > layout::STAGE.pixels.as_vec2().x / 2.0 - 1.0);
    }
}
