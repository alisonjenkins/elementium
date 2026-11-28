//! Avatar tiles: a card on the call stage for each person with no camera in the call, in the
//! cell [`StageSlots`] gives them, the same shape as a video tile beside it.
//!
//! The cards are drawn on one texture-backed quad over the whole stage, a hair behind the video
//! quads so the clear parts of the image never cover a video.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use crate::call::CallStatus;
use crate::call::controls::ControlsStatus;
use crate::call::members::Speaking;
use crate::call::stage::{StageSlots, cell_in_pixels, cells, fit};
use crate::ui::call_bar::view_model;
use crate::ui::fit::PlacedChat;
use crate::ui::layout;
use crate::ui::panel::{Panel, PanelLook, PanelQuad, ensure_scene_camera, spawn_panel_with};
use crate::ui::style::{
    CARD_BACKGROUND, EDGE_COLOR, SELECTED_GLOW, avatar_color, initial, rounded,
};

/// A video's usual shape, so an avatar card matches the camera tiles around it.
const TILE_ASPECT: f32 = 16.0 / 9.0;
/// How far behind the video quads the cards sit, in world units: enough to win the depth
/// test, too little to see.
const BEHIND_VIDEO: f32 = 0.001;
const CARD_RADIUS: f32 = 18.0;
/// The avatar circle's diameter as a share of the card's shorter side.
const AVATAR_SHARE: f32 = 0.42;
const NAME_FONT: f32 = 22.0;
const SPEAKING_GLOW_BLUR: f32 = 18.0;

/// One avatar card's place on the stage's image.
#[derive(Debug, Clone, PartialEq)]
pub struct AvatarCard {
    pub user: String,
    /// In the stage image's pixels, from the top left.
    pub rect: Rect,
}

/// The avatar cards for these stage cells, each the size of a video tile in its cell.
#[must_use]
pub fn avatar_cards(slots: &StageSlots) -> Vec<AvatarCard> {
    let stage = layout::STAGE;
    let grid = cells(slots.0.len(), stage.world);
    slots
        .avatars()
        .filter_map(|(index, user)| {
            let cell = grid.get(index)?;
            let tile = Rect::from_center_size(cell.center(), fit(TILE_ASPECT, cell.size()));
            Some(AvatarCard {
                user: user.to_owned(),
                rect: cell_in_pixels(tile, stage.world, stage.pixels),
            })
        })
        .collect()
}

#[derive(Component)]
struct AvatarQuad;

type AvatarQuadPlace = (&'static mut Transform, &'static mut Visibility);

/// The node the cards are rebuilt into.
#[derive(Component)]
struct AvatarCards;

/// A card, for the user it shows.
#[derive(Component)]
struct AvatarTile(String);

/// The avatar tiles' view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct StageAvatarsViewPlugin;

impl Plugin for StageAvatarsViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<StageSlots>()
            .init_resource::<Speaking>()
            .init_resource::<PlacedChat>()
            .add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (show_cards, glow_speakers.after(show_cards), place_and_show),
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
    commands
        .entity(quad)
        .insert((AvatarQuad, Visibility::Hidden));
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
fn card(card: &AvatarCard) -> impl Bundle {
    let size = card.rect.size();
    let circle = size.min_element() * AVATAR_SHARE;
    (
        AvatarTile(card.user.clone()),
        BoxShadow::default(),
        rounded(
            Node {
                position_type: PositionType::Absolute,
                left: px(card.rect.min.x),
                top: px(card.rect.min.y),
                width: px(size.x),
                height: px(size.y),
                flex_direction: FlexDirection::Column,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                row_gap: px(12),
                overflow: Overflow::clip(),
                ..default()
            },
            CARD_RADIUS,
        ),
        BackgroundColor(CARD_BACKGROUND),
        children![
            (
                Node {
                    width: px(circle),
                    height: px(circle),
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(percent(50)),
                    ..default()
                },
                BackgroundColor(avatar_color(&card.user)),
                children![(Text::new(initial(&card.user)), font(circle * 0.45))],
            ),
            (Text::new(card.user.clone()), font(NAME_FONT)),
        ],
    )
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_cards(
    mut commands: Commands,
    slots: Res<StageSlots>,
    root: Single<Entity, With<AvatarCards>>,
) {
    if !slots.is_changed() {
        return;
    }
    let cards = avatar_cards(&slots);
    tracing::debug!(count = cards.len(), "avatar tiles rebuilt");
    commands.entity(*root).despawn_children();
    commands.entity(*root).with_children(|root| {
        for shown in &cards {
            root.spawn(card(shown));
        }
    });
}

/// Rings a speaking person's card as their chip is ringed. Runs on a speaker change, and on
/// cards just rebuilt, which start unlit.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn glow_speakers(
    speaking: Res<Speaking>,
    added: Query<(), Added<AvatarTile>>,
    mut cards: Query<(&AvatarTile, &mut BorderColor, &mut BoxShadow)>,
) {
    if !speaking.is_changed() && added.is_empty() {
        return;
    }
    for (AvatarTile(user), mut border, mut shadow) in &mut cards {
        let (ring, glow) = if speaking.user_is_speaking(user) {
            (
                SELECTED_GLOW,
                BoxShadow::new(
                    SELECTED_GLOW.with_alpha(0.35),
                    px(0),
                    px(0),
                    px(0),
                    px(SPEAKING_GLOW_BLUR),
                ),
            )
        } else {
            (EDGE_COLOR, BoxShadow::default())
        };
        border.set_if_neq(BorderColor::all(ring));
        shadow.set_if_neq(glow);
    }
}

/// Keeps the quad on the stage as the chat is fitted, and shows it only in a call that has
/// someone without a camera.
// Bevy systems take their parameters by value.
#[allow(
    clippy::needless_pass_by_value,
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn place_and_show(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    slots: Res<StageSlots>,
    placed: Res<PlacedChat>,
    mut quads: Query<AvatarQuadPlace, (With<AvatarQuad>, With<PanelQuad>)>,
) {
    let chat = placed.0;
    let mut wanted = layout::fitted(&chat.stage, chat.scale);
    wanted.translation.z -= BEHIND_VIDEO;
    let shown = if view_model(&call, &controls).is_some() && slots.avatars().next().is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for (mut transform, mut visibility) in &mut quads {
        if *transform != wanted {
            *transform = wanted;
        }
        if *visibility != shown {
            *visibility = shown;
        }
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
        assert!(avatar_cards(&slots).is_empty());
    }

    #[test]
    fn a_lone_avatar_fills_the_stage_at_video_shape() {
        let cards = avatar_cards(&StageSlots(vec![avatar("@a:x")]));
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
        let cards = avatar_cards(&slots);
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
