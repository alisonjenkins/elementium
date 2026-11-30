//! The view: a glass card over the dimmed window, the pages listed down its left and the
//! chosen page's rows on its right. Needs the render plugins.
//!
//! The panel covers the whole window a pixel for each window pixel, like the image viewer.
//! Closed, it sleeps at one pixel like the other dialogs, so it costs nothing; open, the card
//! is rebuilt only when the pages or the keyboard's place on them change.

use bevy::picking::Pickable;
use bevy::picking::events::{PointerClick, PointerOut, PointerOver, PointerScroll};
use bevy::prelude::*;
use bevy::text::FontWeight;
use bevy::ui::UiTargetCamera;
use bevy::window::PrimaryWindow;

use super::{Clicked, CloseSettings, Part, SettingsScreen, apply, click, targets};
use crate::client_bridge::AuthState;
use crate::settings::{Control, Row, SettingEdited, SettingsPages};
use crate::ui::fit::{RefreshMaterial, resize_image};
use crate::ui::focus::OpenPanels;
use crate::ui::layout::{OVERLAY_Z, over_window};
use crate::ui::panel::{Panel, PanelLook, PanelQuad, PanelSpec, PanelSurface, spawn_panel_with};
use crate::ui::style::{
    ACCENT, FIELD_BACKGROUND, HOVER, LINE, LINE_2, SECONDARY_BUTTON, SELECTED_GLOW, SELECTED_ROW,
    TEXT, TEXT_2, TEXT_3, accent_gradient, radius, size, text_font,
};
use crate::ui::wheel_scroll::scroll_with_wheel;

/// In front of the chat and the call, behind the image viewer.
const SETTINGS_Z: f32 = OVERLAY_Z + 0.11;

/// The window the panel's mesh is made for; other windows stretch it.
const DESIGN_WINDOW: Vec2 = Vec2::new(1920.0, 1080.0);

/// After the other dialogs' cameras, so its texture is drawn last but for the image viewer's.
const CAMERA_ORDER: isize = 18;

/// The window dimmed behind the card. Translucent, so the backdrop still glows through.
const SCRIM: Color = Color::srgba(0.004, 0.008, 0.03, 0.82);
/// The card's fill: nearly solid, as the busy chat would otherwise read through it.
const CARD_FILL: Color = Color::srgba(0.045, 0.058, 0.105, 0.97);
/// The card's size where the window has room for it.
const CARD_SIZE: Vec2 = Vec2::new(880.0, 620.0);
const NAV_WIDTH: f32 = 210.0;
const ROW_MIN_HEIGHT: f32 = 46.0;
const TOGGLE_SIZE: Vec2 = Vec2::new(36.0, 20.0);
const KNOB: f32 = 14.0;
const NUMBER_WIDTH: f32 = 96.0;
const VALUE_MAX_WIDTH: f32 = 320.0;
const ERROR_TEXT: Color = Color::srgb(1.0, 0.55, 0.5);
const HINT: &str = "Esc closes";

#[derive(Component)]
struct SettingsQuad;

/// The card, rebuilt whenever what it shows changes.
#[derive(Component)]
struct SettingsCard;

/// The settings screen's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct SettingsViewPlugin;

impl Plugin for SettingsViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view)
            .add_systems(
                Update,
                (show_when_open, rebuild_card)
                    // Same frame as the change, so reactive mode draws it at once.
                    .after(super::keep_on_a_page),
            )
            .add_systems(
                PostUpdate,
                place_over_window.before(TransformSystems::Propagate),
            );
    }
}

fn design_spec() -> PanelSpec {
    over_window(DESIGN_WINDOW, SETTINGS_Z)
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
        design_spec(),
        CAMERA_ORDER,
        PanelLook::Glass,
    );
    commands
        .entity(quad)
        .insert((SettingsQuad, Visibility::Hidden));
    commands
        .spawn((
            Node {
                width: percent(100),
                height: percent(100),
                min_width: px(0),
                min_height: px(0),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            BackgroundColor(SCRIM),
            UiTargetCamera(ui_camera),
        ))
        // A click on the dimmed window beside the card closes the screen.
        .observe(
            |_: On<PointerClick>, mut closes: MessageWriter<CloseSettings>| {
                closes.write(CloseSettings);
            },
        )
        .with_children(|root| {
            // Clicks on the card stay on it; only the dimmed window around it closes.
            root.spawn((
                Node {
                    width: px(CARD_SIZE.x),
                    height: px(CARD_SIZE.y),
                    max_width: percent(94),
                    max_height: percent(92),
                    min_width: px(0),
                    min_height: px(0),
                    border: px(1).all(),
                    border_radius: BorderRadius::all(px(radius::CARD + 4.0)),
                    overflow: Overflow::clip(),
                    ..default()
                },
                BackgroundColor(CARD_FILL),
                BorderColor::all(LINE_2),
                BoxShadow::new(
                    Color::srgba(0.0, 0.0, 0.0, 0.45),
                    px(0),
                    px(18),
                    px(0),
                    px(48),
                ),
                SettingsCard,
            ))
            .observe(|mut click: On<PointerClick>| click.propagate(false));
        });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_when_open(
    panels: Res<OpenPanels>,
    auth: Res<AuthState>,
    mut quads: Query<&mut Visibility, (With<SettingsQuad>, With<PanelQuad>)>,
) {
    let wanted = if panels.settings && matches!(*auth, AuthState::SignedIn(_)) {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut quads {
        visibility.set_if_neq(wanted);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn rebuild_card(
    mut commands: Commands,
    panels: Res<OpenPanels>,
    pages: Res<SettingsPages>,
    screen: Res<SettingsScreen>,
    card: Single<Entity, With<SettingsCard>>,
    mut was_open: Local<bool>,
) {
    let opened = panels.settings && !*was_open;
    *was_open = panels.settings;
    if !panels.settings || !(opened || pages.is_changed() || screen.is_changed()) {
        return;
    }
    commands.entity(*card).despawn_children();
    commands.entity(*card).with_children(|card| {
        spawn_nav(card, &pages, &screen);
        spawn_page(card, &pages, &screen);
    });
}

/// Writes what a click asked: a page or control focused, an edit, or closing.
#[allow(
    clippy::type_complexity,
    reason = "an observer's parameters, spelled out"
)]
fn on_click(
    clicked: Clicked,
) -> impl FnMut(
    On<PointerClick>,
    Res<SettingsPages>,
    ResMut<SettingsScreen>,
    MessageWriter<CloseSettings>,
    MessageWriter<SettingEdited>,
) {
    move |mut event, pages, mut screen, mut closes, mut edits| {
        event.propagate(false);
        let (next, effect) = click(&screen, &pages, clicked);
        screen.set_if_neq(next);
        apply(effect, &mut closes, &mut edits);
    }
}

/// The page list down the card's left, with the screen's title over it.
fn spawn_nav(card: &mut ChildSpawnerCommands, pages: &SettingsPages, screen: &SettingsScreen) {
    card.spawn((
        Node {
            width: px(NAV_WIDTH),
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            padding: UiRect::new(px(12), px(12), px(18), px(12)),
            row_gap: px(2),
            border: UiRect::right(px(1)),
            ..default()
        },
        BorderColor::all(LINE),
        BackgroundColor(Color::srgba(1.0, 1.0, 1.0, 0.015)),
    ))
    .with_children(|nav| {
        nav.spawn((
            Node {
                padding: UiRect::new(px(10), px(10), px(0), px(12)),
                ..default()
            },
            children![(
                Text::new("Settings"),
                text_font(size::TITLE + 3.0, FontWeight::SEMIBOLD),
                TextColor(TEXT),
            )],
        ));
        for (index, page) in pages.pages().iter().enumerate() {
            let chosen = index == screen.page;
            let keyboard_here = chosen && screen.focus.is_none();
            nav.spawn((
                Node {
                    height: px(32),
                    padding: UiRect::horizontal(px(10)),
                    align_items: AlignItems::Center,
                    border: px(1).all(),
                    border_radius: BorderRadius::all(px(radius::CONTROL)),
                    ..default()
                },
                BackgroundColor(if chosen { SELECTED_ROW } else { Color::NONE }),
                BorderColor::all(if keyboard_here {
                    ACCENT
                } else if chosen {
                    SELECTED_GLOW
                } else {
                    Color::NONE
                }),
                children![(
                    Text::new(page.info.title),
                    text_font(
                        size::BODY,
                        if chosen {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        }
                    ),
                    TextColor(if chosen { TEXT } else { TEXT_2 }),
                    Pickable::IGNORE,
                )],
            ))
            .observe(on_click(Clicked::Page(index)))
            .observe(hover_in)
            .observe(hover_out);
        }
        nav.spawn(Node {
            flex_grow: 1.0,
            ..default()
        });
        nav.spawn((
            Text::new(HINT),
            text_font(size::CAPTION + 0.5, FontWeight::NORMAL),
            TextColor(TEXT_3),
            Node {
                padding: UiRect::horizontal(px(10)),
                ..default()
            },
        ));
    });
}

/// The chosen page: its title, then its rows, scrolling when they do not fit.
fn spawn_page(card: &mut ChildSpawnerCommands, pages: &SettingsPages, screen: &SettingsScreen) {
    let Some(page) = pages.pages().get(screen.page) else {
        return;
    };
    let all = targets(&page.rows);
    let focused = screen.focus.and_then(|index| all.get(index).copied());
    card.spawn(Node {
        flex_grow: 1.0,
        min_width: px(0),
        flex_direction: FlexDirection::Column,
        ..default()
    })
    .with_children(|column| {
        column
            .spawn((
                Node {
                    height: px(56),
                    flex_shrink: 0.0,
                    padding: UiRect::horizontal(px(24)),
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    border: UiRect::bottom(px(1)),
                    ..default()
                },
                BorderColor::all(LINE),
            ))
            .with_children(|header| {
                header.spawn((
                    Text::new(page.info.title),
                    text_font(size::TITLE + 1.0, FontWeight::SEMIBOLD),
                    TextColor(TEXT),
                ));
                header
                    .spawn((
                        Node {
                            width: px(28),
                            height: px(28),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            border_radius: BorderRadius::all(px(radius::CONTROL)),
                            ..default()
                        },
                        BackgroundColor(Color::NONE),
                        children![(
                            Text::new("×"),
                            text_font(size::BODY, FontWeight::NORMAL),
                            TextColor(TEXT_2),
                            Pickable::IGNORE,
                        )],
                    ))
                    .observe(
                        |mut click: On<PointerClick>, mut closes: MessageWriter<CloseSettings>| {
                            click.propagate(false);
                            closes.write(CloseSettings);
                        },
                    )
                    .observe(hover_in)
                    .observe(hover_out);
            });
        column
            .spawn((
                Node {
                    flex_grow: 1.0,
                    min_height: px(0),
                    flex_direction: FlexDirection::Column,
                    padding: UiRect::new(px(24), px(24), px(8), px(16)),
                    overflow: Overflow::scroll_y(),
                    ..default()
                },
                ScrollPosition::default(),
            ))
            .observe(scroll_with_wheel)
            .observe(|mut scroll: On<PointerScroll>| scroll.propagate(false))
            .with_children(|list| {
                let mut index = 0_usize;
                for (row_index, row) in page.rows.iter().enumerate() {
                    let focus_here = focused.filter(|target| target.row == row_index);
                    spawn_row(
                        list,
                        row,
                        &mut index,
                        focus_here.map(|target| target.part),
                        screen,
                    );
                }
            });
    });
}

/// One row: its label and hint on the left, its control and buttons on the right. `next` is
/// the keyboard index of the row's first target, moved past the row's targets.
fn spawn_row(
    list: &mut ChildSpawnerCommands,
    row: &Row,
    next: &mut usize,
    focused: Option<Part>,
    screen: &SettingsScreen,
) {
    let refused = (focused == Some(Part::Control))
        .then_some(screen.refused.as_deref())
        .flatten();
    list.spawn((
        Node {
            min_height: px(ROW_MIN_HEIGHT),
            flex_shrink: 0.0,
            padding: UiRect::vertical(px(12)),
            column_gap: px(24),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            border: UiRect::bottom(px(1)),
            ..default()
        },
        BorderColor::all(LINE),
    ))
    .with_children(|line| {
        line.spawn(Node {
            flex_direction: FlexDirection::Column,
            flex_shrink: 1.0,
            min_width: px(0),
            row_gap: px(3),
            ..default()
        })
        .with_children(|words| {
            words.spawn((
                Text::new(row.label.clone()),
                text_font(size::BODY, FontWeight::MEDIUM),
                TextColor(TEXT),
            ));
            if let Some(hint) = &row.hint {
                words.spawn((
                    Text::new(hint.clone()),
                    text_font(size::SMALL, FontWeight::NORMAL),
                    TextColor(TEXT_3),
                ));
            }
            if let Some(refused) = refused {
                words.spawn((
                    Text::new(refused.to_owned()),
                    text_font(size::SMALL, FontWeight::MEDIUM),
                    TextColor(ERROR_TEXT),
                ));
            }
        });
        line.spawn(Node {
            flex_shrink: 0.0,
            column_gap: px(8),
            align_items: AlignItems::Center,
            ..default()
        })
        .with_children(|controls| {
            if row.control.is_interactive() {
                let index = *next;
                *next = next.saturating_add(1);
                spawn_control(
                    controls,
                    &row.control,
                    index,
                    focused == Some(Part::Control),
                    screen,
                );
            } else if let Control::Value(value) = &row.control {
                controls.spawn((
                    Text::new(value.clone()),
                    text_font(size::BODY, FontWeight::NORMAL),
                    TextColor(TEXT_2),
                    TextLayout::justify(Justify::Right),
                    Node {
                        max_width: px(VALUE_MAX_WIDTH),
                        ..default()
                    },
                ));
            }
            for (action, button) in row.actions.iter().enumerate() {
                let index = *next;
                *next = next.saturating_add(1);
                spawn_button(
                    controls,
                    &button.label,
                    index,
                    focused == Some(Part::Action(action)),
                );
            }
        });
    });
}

/// The edge a control has: the accent while the keyboard is on it.
const fn edge(focused: bool) -> Color {
    if focused { ACCENT } else { LINE_2 }
}

#[allow(
    clippy::too_many_lines,
    reason = "one arm per kind of control, each a small tree"
)]
fn spawn_control(
    controls: &mut ChildSpawnerCommands,
    control: &Control,
    index: usize,
    focused: bool,
    screen: &SettingsScreen,
) {
    match control {
        Control::Toggle(on) => {
            let track = controls.spawn((
                Node {
                    width: px(TOGGLE_SIZE.x),
                    height: px(TOGGLE_SIZE.y),
                    padding: px(2).all(),
                    border: px(1).all(),
                    border_radius: BorderRadius::all(px(TOGGLE_SIZE.y / 2.0)),
                    align_items: AlignItems::Center,
                    justify_content: if *on {
                        JustifyContent::FlexEnd
                    } else {
                        JustifyContent::FlexStart
                    },
                    ..default()
                },
                BackgroundColor(if *on { Color::NONE } else { FIELD_BACKGROUND }),
                BorderColor::all(if focused { Color::WHITE } else { LINE_2 }),
                children![(
                    Node {
                        width: px(KNOB),
                        height: px(KNOB),
                        border_radius: BorderRadius::all(percent(50)),
                        ..default()
                    },
                    BackgroundColor(if *on { Color::WHITE } else { TEXT_2 }),
                    Pickable::IGNORE,
                )],
            ));
            let mut track = track;
            if *on {
                track.insert(accent_gradient());
            }
            track.observe(on_click(Clicked::Target {
                index,
                option: None,
            }));
        }
        Control::Choice { options, selected } => {
            controls
                .spawn((
                    Node {
                        padding: px(2).all(),
                        column_gap: px(2),
                        border: px(1).all(),
                        border_radius: BorderRadius::all(px(radius::CONTROL)),
                        ..default()
                    },
                    BackgroundColor(FIELD_BACKGROUND),
                    BorderColor::all(edge(focused)),
                ))
                .with_children(|segments| {
                    for (option, label) in options.iter().enumerate() {
                        let chosen = option == *selected;
                        segments
                            .spawn((
                                Node {
                                    height: px(26),
                                    padding: UiRect::horizontal(px(12)),
                                    align_items: AlignItems::Center,
                                    border_radius: BorderRadius::all(px(radius::ROW)),
                                    ..default()
                                },
                                BackgroundColor(if chosen { SELECTED_ROW } else { Color::NONE }),
                                children![(
                                    Text::new(label.clone()),
                                    text_font(
                                        size::SMALL + 0.5,
                                        if chosen {
                                            FontWeight::MEDIUM
                                        } else {
                                            FontWeight::NORMAL
                                        }
                                    ),
                                    TextColor(if chosen { TEXT } else { TEXT_2 }),
                                    Pickable::IGNORE,
                                )],
                            ))
                            .observe(on_click(Clicked::Target {
                                index,
                                option: Some(option),
                            }));
                    }
                });
        }
        Control::Number { value, .. } => {
            let editing = focused && screen.draft.is_some();
            let shown = if editing {
                format!("{}▏", screen.draft.as_deref().unwrap_or_default())
            } else {
                value.to_string()
            };
            controls
                .spawn((
                    Node {
                        width: px(NUMBER_WIDTH),
                        height: px(30),
                        padding: UiRect::horizontal(px(10)),
                        align_items: AlignItems::Center,
                        border: px(1).all(),
                        border_radius: BorderRadius::all(px(radius::CONTROL)),
                        ..default()
                    },
                    BackgroundColor(FIELD_BACKGROUND),
                    BorderColor::all(edge(focused)),
                    children![(
                        Text::new(shown),
                        text_font(size::BODY, FontWeight::NORMAL),
                        TextColor(TEXT),
                        Pickable::IGNORE,
                    )],
                ))
                .observe(on_click(Clicked::Target {
                    index,
                    option: None,
                }));
        }
        Control::None | Control::Value(_) => {}
    }
}

fn spawn_button(controls: &mut ChildSpawnerCommands, label: &str, index: usize, focused: bool) {
    controls
        .spawn((
            Node {
                height: px(30),
                padding: UiRect::horizontal(px(14)),
                align_items: AlignItems::Center,
                border: px(1).all(),
                border_radius: BorderRadius::all(px(radius::CONTROL)),
                ..default()
            },
            BackgroundColor(SECONDARY_BUTTON),
            BorderColor::all(edge(focused)),
            children![(
                Text::new(label.to_owned()),
                text_font(size::BODY, FontWeight::MEDIUM),
                TextColor(TEXT),
                Pickable::IGNORE,
            )],
        ))
        .observe(on_click(Clicked::Target {
            index,
            option: None,
        }))
        .observe(hover_in)
        .observe(hover_out);
}

/// Lightens a page or button under the pointer.
// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn hover_in(over: On<PointerOver>, fills: Query<&BackgroundColor>, mut commands: Commands) {
    if fills
        .get(over.entity)
        .is_ok_and(|fill| fill.0 == Color::NONE)
    {
        commands.entity(over.entity).insert(BackgroundColor(HOVER));
    }
}

/// Puts back a fill [`hover_in`] lightened.
// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn hover_out(out: On<PointerOut>, fills: Query<&BackgroundColor>, mut commands: Commands) {
    if fills.get(out.entity).is_ok_and(|fill| fill.0 == HOVER) {
        commands
            .entity(out.entity)
            .insert(BackgroundColor(Color::NONE));
    }
}

/// Keeps the panel over the whole window, a pixel for each window pixel.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn place_over_window(
    mut commands: Commands,
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    mut images: Option<ResMut<Assets<Image>>>,
    mut quads: Query<
        (
            Entity,
            &mut Transform,
            &mut PanelSurface,
            &InheritedVisibility,
        ),
        With<SettingsQuad>,
    >,
) {
    let Some(window) = window else {
        return;
    };
    let size = Vec2::new(window.width(), window.height());
    if size.x <= 0.0 || size.y <= 0.0 {
        return;
    }
    let spec = over_window(size, SETTINGS_Z);
    for (entity, mut transform, mut surface, shown) in &mut quads {
        if surface.spec == spec {
            continue;
        }
        surface.spec = spec;
        let mut wanted = spec.transform;
        wanted.scale = (spec.world / design_spec().world).extend(1.0);
        transform.set_if_neq(wanted);
        // A hidden panel keeps its one-pixel image; it grows when shown.
        if shown.get()
            && let Some(images) = images.as_mut()
            && resize_image(images, &surface, spec.pixels)
        {
            commands.entity(entity).insert(RefreshMaterial(2));
        }
    }
}
