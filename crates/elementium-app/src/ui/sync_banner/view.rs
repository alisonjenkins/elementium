//! The view: a thin strip across the top of the chat while sync is lost. Needs the render
//! plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;

use super::{SyncConnection, banner_text};
use crate::ui::fit::FitToView;
use crate::ui::layout::OVERLAY_Z;
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, PanelSurface, spawn_panel_with};
use crate::ui::style::card;

/// Across the top of both chat panels, in front of the dialogs so a lost connection shows
/// even while one is open.
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 80),
    world: Vec2::new(1.1, 0.0917),
    transform: Transform::from_xyz(0.0, 0.6, OVERLAY_Z + 0.08),
};

/// After the sign-out card's camera, so its texture is drawn last.
const CAMERA_ORDER: isize = 14;

const TEXT_FONT: f32 = 28.0;
/// Amber, so it reads as a warning without looking like an error dialog.
const BANNER_FILL: Color = Color::srgb(0.32, 0.2, 0.04);
const BANNER_TEXT: Color = Color::srgb(1.0, 0.86, 0.6);

#[derive(Component)]
struct BannerQuad;

#[derive(Component)]
struct BannerText;

/// The connection banner's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct SyncBannerViewPlugin;

impl Plugin for SyncBannerViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view)
            .add_systems(Update, show_connection);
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
        .insert((BannerQuad, FitToView(PANEL), Visibility::Hidden))
        // Without a surface the pointer passes through to the chat behind; the banner has
        // nothing to click.
        .remove::<PanelSurface>();
    commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                padding: UiRect::axes(px(24), px(8)),
                ..default()
            }),
            UiTargetCamera(ui_camera),
        ))
        .insert(BackgroundColor(BANNER_FILL))
        .with_children(|root| {
            root.spawn((
                Text::new(""),
                TextFont {
                    font: FontSource::sans_serif(),
                    font_size: FontSize::Px(TEXT_FONT),
                    ..default()
                },
                TextColor(BANNER_TEXT),
                BannerText,
            ));
        });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_connection(
    connection: Res<SyncConnection>,
    mut texts: Query<&mut Text, With<BannerText>>,
    mut quads: Query<&mut Visibility, (With<BannerQuad>, With<PanelQuad>)>,
) {
    if !connection.is_changed() {
        return;
    }
    let line = banner_text(&connection);
    if let Some(line) = &line {
        for mut text in &mut texts {
            if text.0 != *line {
                text.0.clone_from(line);
            }
        }
    }
    let wanted = if line.is_some() {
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
