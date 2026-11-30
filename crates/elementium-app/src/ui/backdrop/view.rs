//! Puts the backdrop and the logo in the 3D scene, and lights them with bloom while signed
//! out. Signed in, only the drifting photons stay, behind the chat. Needs the render plugins.

use bevy::camera::Hdr;
use bevy::math::Affine2;
use bevy::post_process::bloom::{Bloom, BloomPrefilter};
use bevy::prelude::*;

use super::{Photon, beam_pulse, photon_pose, prism_rotation};
use crate::client_bridge::AuthState;
use crate::ui::fit::FitToView;
use crate::ui::layout;
use crate::ui::logo::{LOGO_CROP, logo_image};
use crate::ui::panel::ensure_scene_camera;
use crate::ui::share_window::SceneCamera;

/// How many photons drift behind the panels.
const PHOTONS: u32 = 140;

/// Right of the sign-in panel in a 16:9 window, so the panel text stays clear.
const PRISM_AT: Vec3 = Vec3::new(3.1, 0.35, -4.5);

/// Where the white beam enters: off the top edge, right of the logo, so it crosses no panel.
const BEAM_FROM: Vec3 = Vec3::new(1.4, 5.0, -4.5);

/// Past the right edge of the widest window: where the spectrum's rays end.
const SPECTRUM_REACH: f32 = 9.0;

/// The spectrum's rays, top to bottom, as HDR colours bright enough to bloom.
const SPECTRUM: [(f32, f32, f32); 6] = [
    (0.2, 2.6, 3.2),
    (0.2, 1.4, 3.6),
    (0.4, 0.6, 3.8),
    (1.4, 0.4, 3.6),
    (2.8, 0.3, 2.4),
    (3.4, 0.4, 1.2),
];

/// Photon colours, in turn.
const PHOTON_COLOURS: [(f32, f32, f32); 3] = [(1.6, 2.6, 4.0), (0.6, 2.4, 3.0), (2.6, 0.9, 3.2)];

/// Everything in the backdrop.
#[derive(Component)]
struct BackdropRoot;

/// The logo's quad above the sign-in panel.
#[derive(Component)]
struct LogoQuad;

#[derive(Component)]
struct PhotonOf(Photon);

#[derive(Component)]
struct Prism;

/// The prism, its light and rays: the sign-in screen's centrepiece. Without bloom its beams are
/// flat bars, so it goes once the chat is on.
#[derive(Component)]
struct SignedOutOnly;

#[derive(Component)]
struct Beam;

/// A ring round the prism, turning about `axis` at `speed` radians a second.
#[derive(Component)]
struct Ring {
    axis: Dir3,
    speed: f32,
}

type Shown = Or<(With<SignedOutOnly>, With<LogoQuad>)>;

/// The backdrop's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct BackdropViewPlugin;

impl Plugin for BackdropViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(
            Startup,
            (ensure_scene_camera, (spawn_backdrop, spawn_logo)).chain(),
        )
        .add_systems(
            Update,
            (animate, show_only_when_signed_out, bloom_while_signed_out),
        );
    }
}

fn glow(
    materials: &mut Assets<StandardMaterial>,
    (r, g, b): (f32, f32, f32),
) -> Handle<StandardMaterial> {
    materials.add(StandardMaterial {
        base_color: Color::linear_rgb(r, g, b),
        unlit: true,
        ..default()
    })
}

/// A thin box from `from` to `to`, `thickness` across.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn rod(from: Vec3, to: Vec3, thickness: f32) -> (Cuboid, Transform) {
    let along = to - from;
    let transform = Transform::from_translation(from + along / 2.0).with_rotation(
        Quat::from_rotation_arc(Vec3::X, along.normalize_or(Vec3::X)),
    );
    (Cuboid::new(along.length(), thickness, thickness), transform)
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn spawn_backdrop(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let glass = materials.add(StandardMaterial {
        base_color: Color::srgba(0.55, 0.75, 1.0, 0.22),
        emissive: LinearRgba::rgb(0.04, 0.1, 0.35),
        perceptual_roughness: 0.06,
        reflectance: 0.7,
        alpha_mode: AlphaMode::Blend,
        double_sided: true,
        cull_mode: None,
        ..default()
    });
    let prism = Extrusion::new(
        Triangle2d::new(
            Vec2::new(0.0, 0.75),
            Vec2::new(-0.65, -0.45),
            Vec2::new(0.65, -0.45),
        ),
        0.9,
    );
    let (beam, beam_at) = rod(BEAM_FROM, PRISM_AT, 0.05);
    let white = glow(&mut materials, (3.0, 3.0, 3.3));
    let ring = meshes.add(Torus::new(1.05, 1.08));
    let ring_colours = [
        glow(&mut materials, (0.3, 2.0, 3.0)),
        glow(&mut materials, (2.2, 0.5, 2.8)),
    ];
    let speck = meshes.add(
        Sphere::new(1.0)
            .mesh()
            .ico(2)
            .unwrap_or_else(|_| Sphere::new(1.0).mesh().uv(12, 8)),
    );
    let speck_colours = PHOTON_COLOURS.map(|c| glow(&mut materials, c));

    commands
        .spawn((BackdropRoot, Transform::default(), Visibility::default()))
        .with_children(|root| {
            root.spawn((
                Mesh3d(meshes.add(prism)),
                MeshMaterial3d(glass),
                Transform::from_translation(PRISM_AT),
                Prism,
                SignedOutOnly,
            ));
            root.spawn((
                PointLight {
                    color: Color::srgb(0.6, 0.75, 1.0),
                    intensity: 400_000.0,
                    range: 20.0,
                    ..default()
                },
                Transform::from_translation(PRISM_AT + Vec3::new(-1.0, 1.5, 2.0)),
                SignedOutOnly,
            ));
            root.spawn((
                Mesh3d(meshes.add(beam)),
                MeshMaterial3d(white),
                beam_at,
                Beam,
                SignedOutOnly,
            ));
            let exit = PRISM_AT + Vec3::new(0.35, 0.05, 0.0);
            for (index, colour) in (0_u8..).zip(SPECTRUM) {
                let drop = f32::from(index).mul_add(0.08, 0.05);
                let to = exit + Vec3::new(SPECTRUM_REACH, -SPECTRUM_REACH * drop, 0.0);
                let (ray, at) = rod(exit, to, 0.045);
                root.spawn((
                    Mesh3d(meshes.add(ray)),
                    MeshMaterial3d(glow(&mut materials, colour)),
                    at,
                    SignedOutOnly,
                ));
            }
            for (ring_colour, (axis, speed)) in ring_colours.into_iter().zip([
                (Dir3::X, 0.35),
                (Dir3::new_unchecked(Vec3::new(0.0, 0.6, 0.8)), -0.22),
            ]) {
                root.spawn((
                    Mesh3d(ring.clone()),
                    MeshMaterial3d(ring_colour),
                    Transform::from_translation(PRISM_AT),
                    Ring { axis, speed },
                    SignedOutOnly,
                ));
            }
            for (seed, colour) in (0..PHOTONS).zip(speck_colours.iter().cycle()) {
                let photon = Photon::from_seed(seed);
                let (at, radius) = photon_pose(&photon, 0.0);
                root.spawn((
                    Mesh3d(speck.clone()),
                    MeshMaterial3d(colour.clone()),
                    Transform::from_translation(at).with_scale(Vec3::splat(radius)),
                    PhotonOf(photon),
                ));
            }
        });
    info!(photons = PHOTONS, "backdrop spawned");
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn spawn_logo(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let image = match logo_image() {
        Ok(image) => image,
        Err(error) => {
            warn!(%error, "no logo on the sign-in screen");
            return;
        }
    };
    let size = image.size_f32();
    let crop =
        Affine2::from_scale_angle_translation(LOGO_CROP.size() / size, 0.0, LOGO_CROP.min / size);
    let spec = layout::LOGO;
    commands.spawn((
        Mesh3d(meshes.add(Rectangle::new(spec.world.x, spec.world.y))),
        MeshMaterial3d(materials.add(StandardMaterial {
            // Above 1 so the logo's bright core blooms like the scene behind it.
            base_color: Color::linear_rgb(1.5, 1.5, 1.5),
            base_color_texture: Some(images.add(image)),
            uv_transform: crop,
            unlit: true,
            alpha_mode: AlphaMode::Blend,
            ..default()
        })),
        spec.transform,
        FitToView(spec),
        LogoQuad,
    ));
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[allow(
    clippy::type_complexity,
    reason = "the filters keep the four transform queries disjoint"
)]
fn animate(
    auth: Res<AuthState>,
    next: Option<ResMut<crate::redraw::NextFrame>>,
    time: Res<Time>,
    mut photons: Query<(&PhotonOf, &mut Transform), (Without<Prism>, Without<Ring>, Without<Beam>)>,
    mut prisms: Query<&mut Transform, (With<Prism>, Without<Ring>, Without<Beam>)>,
    mut rings: Query<(&Ring, &mut Transform), (Without<Prism>, Without<Beam>)>,
    mut beams: Query<&mut Transform, (With<Beam>, Without<Prism>)>,
) {
    // Behind the chat the photons hold still: moving them would mean drawing every frame
    // for as long as the app is open, which is most of a laptop's battery.
    if !signed_out(&auth) {
        return;
    }
    if let Some(mut next) = next {
        next.asap();
    }
    let t = time.elapsed_secs();
    for (photon, mut transform) in &mut photons {
        let (at, radius) = photon_pose(&photon.0, t);
        transform.translation = at;
        transform.scale = Vec3::splat(radius);
    }
    for mut transform in &mut prisms {
        transform.rotation = prism_rotation(t);
    }
    for (ring, mut transform) in &mut rings {
        transform.rotation = Quat::from_axis_angle(*ring.axis, ring.speed * t);
    }
    let pulse = beam_pulse(t);
    for mut transform in &mut beams {
        transform.scale = Vec3::new(1.0, pulse, pulse);
    }
}

const fn signed_out(auth: &AuthState) -> bool {
    !matches!(auth, AuthState::SignedIn(_))
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_only_when_signed_out(auth: Res<AuthState>, mut shown: Query<&mut Visibility, Shown>) {
    if !auth.is_changed() {
        return;
    }
    let wanted = if signed_out(&auth) {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut shown {
        visibility.set_if_neq(wanted);
    }
}

/// The scene camera blooms the bright backdrop while signed out. Behind the chat only the
/// faint photons stay, so it goes without the extra passes.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn bloom_while_signed_out(
    mut commands: Commands,
    auth: Res<AuthState>,
    cameras: Query<(Entity, Has<Bloom>), SceneCamera>,
) {
    let wanted = signed_out(&auth);
    for (camera, has) in &cameras {
        if wanted && !has {
            commands.entity(camera).insert((
                Hdr,
                Bloom {
                    // Only light brighter than white blooms, so panel text stays crisp.
                    prefilter: BloomPrefilter {
                        threshold: 1.0,
                        threshold_softness: 0.3,
                    },
                    ..Bloom::NATURAL
                },
            ));
            debug!("bloom on");
        } else if !wanted && has {
            commands.entity(camera).remove::<(Bloom, Hdr)>();
            debug!("bloom off");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_port::AccountInfo;
    use elementium_client::CorrelationId;

    fn shown_after(auth: AuthState) -> (Visibility, Visibility) {
        let mut app = App::new();
        app.insert_resource(auth)
            .add_systems(Update, show_only_when_signed_out);
        let prism = app
            .world_mut()
            .spawn((SignedOutOnly, Visibility::Inherited))
            .id();
        let photon = app.world_mut().spawn(Visibility::Inherited).id();
        app.update();
        let world = app.world();
        (
            *world
                .get::<Visibility>(prism)
                .unwrap_or(&Visibility::Inherited),
            *world
                .get::<Visibility>(photon)
                .unwrap_or(&Visibility::Hidden),
        )
    }

    #[test]
    fn signed_in_hides_the_prism_and_keeps_the_photons() {
        let auth = AuthState::SignedIn(AccountInfo {
            user_id: "@someone:example.org".to_owned(),
            session_id: CorrelationId::new(),
        });
        assert_eq!(
            shown_after(auth),
            (Visibility::Hidden, Visibility::Inherited)
        );
    }

    #[test]
    fn signed_out_shows_the_prism() {
        assert_eq!(
            shown_after(AuthState::default()),
            (Visibility::Inherited, Visibility::Inherited)
        );
    }
}
