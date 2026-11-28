//! The view: draws the participant list on a texture-backed quad, as a glass card of name
//! chips, each with an avatar. Needs the render plugins.

use bevy::prelude::*;
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::{Activate, Button};

use crate::call::CallStatus;
use crate::call::controls::{CallControlRequest, ControlsStatus};
use crate::call::members::{CallMembers, Speaking};
use crate::call::remote::RemoteMedia;
use crate::ui::call_bar::view_model;
use crate::ui::fit::FitChat;
use crate::ui::layout::{self, ChatPanel};
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::participants::{ChipAction, chip_request, line_user, own_marks, watch_label};
use crate::ui::style::{
    EDGE_COLOR, FIELD_BACKGROUND, MUTED_TEXT, PRIMARY_BUTTON, SECONDARY_BUTTON, SELECTED_GLOW,
    avatar_color, card, initial, rounded,
};

const PANEL: PanelSpec = layout::PARTICIPANTS;

const TITLE_FONT: f32 = 20.0;
const NAME_FONT: f32 = 24.0;
const AVATAR_FONT: f32 = 20.0;
const AVATAR_SIZE: f32 = 38.0;
const CHIP_RADIUS: f32 = 24.0;
const SPEAKING_GLOW_BLUR: f32 = 14.0;
const MARK_FONT: f32 = 16.0;
const CONTROL_FONT: f32 = 18.0;
/// Wide enough for "200%", so the chip does not change width as the volume steps.
const VOLUME_WIDTH: f32 = 52.0;
/// A mark that warns: the microphone is off.
const MUTED_MARK: Color = Color::srgba(0.93, 0.36, 0.42, 0.85);
/// A mark that says something is being sent.
const LIVE_MARK: Color = Color::srgba(0.2, 0.7, 0.5, 0.85);
/// Near opaque: the card sits over the foot of the room list, whose rows would show through
/// the usual glass.
const BACKGROUND: Color = Color::srgba(0.03, 0.05, 0.14, 0.94);

#[derive(Component)]
struct ParticipantsQuad;

/// A name chip, for the user it names.
#[derive(Component)]
struct PersonChip(String);

/// The wrapping row the name chips are rebuilt into.
#[derive(Component)]
struct NameChips;

/// The participant list's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct ParticipantsViewPlugin;

impl Plugin for ParticipantsViewPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Speaking>()
            .init_resource::<RemoteMedia>()
            .add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (
                    show_names,
                    glow_speakers.after(show_names),
                    show_when_in_call,
                ),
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
        PANEL,
        6,
        PanelLook::Glass,
    );
    commands.entity(quad).insert((
        ParticipantsQuad,
        FitChat(ChatPanel::Participants),
        Visibility::Hidden,
    ));
    let (node, _, border) = card(Node {
        width: percent(100),
        height: percent(100),
        flex_direction: FlexDirection::Column,
        padding: UiRect::axes(px(24), px(10)),
        row_gap: px(6),
        ..default()
    });
    commands.spawn((
        node,
        BackgroundColor(BACKGROUND),
        border,
        UiTargetCamera(ui_camera),
        children![
            (
                Text::new("In this call"),
                font(TITLE_FONT),
                TextColor(MUTED_TEXT)
            ),
            (
                Node {
                    flex_wrap: FlexWrap::Wrap,
                    column_gap: px(10),
                    row_gap: px(6),
                    overflow: Overflow::clip(),
                    ..default()
                },
                NameChips,
            ),
        ],
    ));
}

/// A small pill on a chip, after the name.
fn mark(label: &'static str) -> impl Bundle {
    let fill = if label == "Muted" {
        MUTED_MARK
    } else {
        LIVE_MARK
    };
    (
        Node {
            padding: UiRect::axes(px(8), px(2)),
            border_radius: BorderRadius::all(px(10)),
            ..default()
        },
        BackgroundColor(fill),
        children![(Text::new(label), font(MARK_FONT))],
    )
}

/// One person: an avatar circle in their colour, then the line naming them.
fn chip(line: &str) -> impl Bundle {
    // The colour follows the user id, so "(you)" does not change it.
    let user = line_user(line);
    (
        PersonChip(user.to_owned()),
        BoxShadow::default(),
        rounded(
            Node {
                max_width: percent(100),
                padding: UiRect::new(px(5), px(16), px(5), px(5)),
                flex_wrap: FlexWrap::Wrap,
                column_gap: px(10),
                row_gap: px(6),
                align_items: AlignItems::Center,
                ..default()
            },
            CHIP_RADIUS,
        ),
        BackgroundColor(FIELD_BACKGROUND),
        children![
            (
                Node {
                    width: px(AVATAR_SIZE),
                    height: px(AVATAR_SIZE),
                    flex_shrink: 0.0,
                    justify_content: JustifyContent::Center,
                    align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(percent(50)),
                    ..default()
                },
                BackgroundColor(avatar_color(user)),
                children![(Text::new(initial(user)), font(AVATAR_FONT))],
            ),
            (Text::new(line.to_owned()), font(NAME_FONT)),
        ],
    )
}

/// A small round button on another person's chip that sends `action` for `user`.
fn spawn_control(
    person: &mut ChildSpawnerCommands<'_>,
    user: &str,
    label: &str,
    fill: Color,
    action: ChipAction,
) {
    let user = user.to_owned();
    person
        .spawn((
            Button,
            rounded(
                Node {
                    flex_shrink: 0.0,
                    padding: UiRect::axes(px(10), px(2)),
                    ..default()
                },
                12.0,
            ),
            BackgroundColor(fill),
            children![(Text::new(label.to_owned()), font(CONTROL_FONT))],
        ))
        .observe(
            move |_: On<Activate>,
                  remote: Res<RemoteMedia>,
                  mut requests: MessageWriter<CallControlRequest>| {
                requests.write(chip_request(&remote, &user, action));
            },
        );
}

/// A volume level between its buttons, wide enough that stepping does not resize the chip.
fn volume_level(percent: u16) -> impl Bundle {
    (
        Node {
            width: px(VOLUME_WIDTH),
            justify_content: JustifyContent::Center,
            ..default()
        },
        children![(
            Text::new(format!("{percent}%")),
            font(CONTROL_FONT),
            TextColor(MUTED_TEXT),
        )],
    )
}

/// Voice volume down, its level and up; a watch control while they share a screen; and,
/// while it is watched, the share's own volume.
fn spawn_person_controls(person: &mut ChildSpawnerCommands<'_>, user: &str, remote: &RemoteMedia) {
    spawn_control(person, user, "−", SECONDARY_BUTTON, ChipAction::Quieter);
    person.spawn(volume_level(remote.volume(user)));
    spawn_control(person, user, "+", SECONDARY_BUTTON, ChipAction::Louder);
    if let Some(label) = watch_label(remote, user) {
        spawn_control(person, user, label, PRIMARY_BUTTON, ChipAction::ToggleWatch);
    }
    if remote.is_sharing(user) && remote.is_watching(user) {
        // Its own group, so the chip wraps it whole onto a second line when narrow.
        person
            .spawn(Node {
                column_gap: px(10),
                align_items: AlignItems::Center,
                ..default()
            })
            .with_children(|share| {
                share.spawn((
                    Text::new("Screen"),
                    font(CONTROL_FONT),
                    TextColor(MUTED_TEXT),
                ));
                spawn_control(share, user, "−", SECONDARY_BUTTON, ChipAction::ShareQuieter);
                share.spawn(volume_level(remote.share_volume(user)));
                spawn_control(share, user, "+", SECONDARY_BUTTON, ChipAction::ShareLouder);
            });
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_names(
    mut commands: Commands,
    members: Res<CallMembers>,
    controls: Res<ControlsStatus>,
    remote: Res<RemoteMedia>,
    chips: Single<Entity, With<NameChips>>,
) {
    if !members.is_changed() && !controls.is_changed() && !remote.is_changed() {
        return;
    }
    let marks = own_marks(&controls);
    commands.entity(*chips).despawn_children();
    commands.entity(*chips).with_children(|chips| {
        for line in members.lines() {
            let mut person = chips.spawn(chip(&line));
            if line.ends_with(" (you)") {
                if members.own.is_some() {
                    person.with_children(|person| {
                        for label in &marks {
                            person.spawn(mark(label));
                        }
                    });
                }
            } else {
                let user = line_user(&line).to_owned();
                person.with_children(|person| spawn_person_controls(person, &user, &remote));
            }
        }
    });
}

/// Rings each speaking person's chip in the selected-room glow, in place of its usual edge.
/// Runs on a speaker change, and on chips just rebuilt, which start unlit.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn glow_speakers(
    speaking: Res<Speaking>,
    added: Query<(), Added<PersonChip>>,
    mut chips: Query<(&PersonChip, &mut BorderColor, &mut BoxShadow)>,
) {
    if !speaking.is_changed() && added.is_empty() {
        return;
    }
    for (PersonChip(user), mut border, mut shadow) in &mut chips {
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

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_in_call(
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut quads: Query<&mut Visibility, (With<ParticipantsQuad>, With<PanelQuad>)>,
) {
    let wanted = if view_model(&call, &controls).is_some() {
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
