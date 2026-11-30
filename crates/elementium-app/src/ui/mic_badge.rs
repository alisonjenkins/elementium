//! The muted sign on a call tile: a crossed-out microphone in the tile's name pill, in place
//! of the dot, while that person's microphone is off.
//!
//! Its own plugin over the tile chrome ([`super::stage_chrome`]): each pill dot the chrome
//! spawns gets a badge beside it, and a change to [`MicMuted`] shows or hides the badges
//! without rebuilding the tiles.

use bevy::asset::RenderAssetUsages;
use bevy::image::{CompressedImageFormats, ImageSampler, ImageType};
use bevy::prelude::*;
use bevy::ui::UiSystems;

use crate::call::mic_muted::MicMuted;
use crate::ui::stage_chrome::PillDot;

/// The badge's side, in stage pixels: a hair larger than the name's x-height.
const BADGE_SIZE: f32 = 15.0;
/// A soft red that reads as "off" on video and glass alike without shouting.
pub const MUTED_MIC: Color = Color::srgb(1.0, 0.478, 0.478);

/// Lucide's `mic-off` (ISC licence, see `assets/icons/LICENSE-lucide`), drawn white at 48 px.
const MIC_OFF_PNG: &[u8] = include_bytes!("../../assets/icons/mic-off.png");

/// The badge in one tile's pill, for the user whose microphone it shows.
#[derive(Component, Debug)]
pub struct MicBadge(pub String);

#[derive(Resource)]
struct MicOffIcon(Handle<Image>);

/// Puts a muted badge in every call tile's pill. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct MicBadgePlugin;

impl Plugin for MicBadgePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<MicMuted>()
            .add_systems(Startup, decode_icon)
            .add_systems(
                PostUpdate,
                (add_badges, show_muted)
                    .chain()
                    .before(UiSystems::Prepare),
            );
    }
}

fn decode_icon(mut commands: Commands, mut images: ResMut<Assets<Image>>) {
    let handle = Image::from_buffer(
        MIC_OFF_PNG,
        ImageType::Extension("png"),
        CompressedImageFormats::NONE,
        true,
        ImageSampler::linear(),
        RenderAssetUsages::RENDER_WORLD,
    )
    .inspect_err(|error| tracing::warn!(%error, "the muted icon did not decode"))
    .map(|image| images.add(image))
    .unwrap_or_default();
    commands.insert_resource(MicOffIcon(handle));
}

/// Gives each new pill dot a badge right after it, hidden until [`show_muted`] says.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn add_badges(
    mut commands: Commands,
    dots: Query<(&PillDot, &ChildOf), Added<PillDot>>,
    icon: Option<Res<MicOffIcon>>,
) {
    let image = icon.map(|icon| icon.0.clone()).unwrap_or_default();
    for (PillDot(user), ChildOf(pill)) in &dots {
        let badge = commands
            .spawn((
                MicBadge(user.clone()),
                Node {
                    width: px(BADGE_SIZE),
                    height: px(BADGE_SIZE),
                    flex_shrink: 0.0,
                    display: Display::None,
                    ..default()
                },
                ImageNode::new(image.clone()).with_color(MUTED_MIC),
            ))
            .id();
        commands.entity(*pill).insert_children(1, &[badge]);
    }
}

/// Shows the badge, and hides the dot, of everyone whose microphone is off. Runs when who is
/// muted changes and when new badges arrive.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_muted(
    muted: Res<MicMuted>,
    added: Query<(), Added<MicBadge>>,
    mut badges: Query<(&MicBadge, &mut Node), Without<PillDot>>,
    mut dots: Query<(&PillDot, &mut Node), Without<MicBadge>>,
) {
    if !muted.is_changed() && added.is_empty() {
        return;
    }
    let shown = |on: bool| if on { Display::Flex } else { Display::None };
    for (MicBadge(user), mut node) in &mut badges {
        let display = shown(muted.user_is_muted(user));
        if node.display != display {
            node.display = display;
        }
    }
    for (PillDot(user), mut node) in &mut dots {
        let display = shown(!muted.user_is_muted(user));
        if node.display != display {
            node.display = display;
        }
    }
}
