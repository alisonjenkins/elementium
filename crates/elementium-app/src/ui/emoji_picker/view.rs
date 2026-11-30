//! The view: a solid card in front of the chat while the picker is open, with the search field,
//! a row of category tabs, the grid's window and the highlighted emoji's name. The window holds
//! a fixed handful of row entities ([`MAX_VISIBLE_ROWS`]) that are refilled from
//! [`EmojiPicker::top_row`] down, so scrolling through ~1900 emoji draws only what is on the
//! card. A press outside the card closes it. Needs the render plugins.

use bevy::picking::events::{PointerClick, PointerEnter, PointerScroll};
use bevy::prelude::*;
use bevy::text::{EditableText, TextCursorStyle};
use bevy::ui::UiTargetCamera;
use bevy::ui_widgets::TextInput;

use super::grid::{CELL_ROW_HEIGHT, COLUMNS, HEADER_HEIGHT, MAX_VISIBLE_ROWS, Row, VIEW_HEIGHT};
use super::{
    CloseEmojiPicker, EmojiPicker, EmojiSearchField, JumpToSection, PickEmoji, RecentEmoji, Section,
};
use crate::ui::fit::FitToView;
use crate::ui::focus::OpenPanels;
use crate::ui::layout::OVERLAY_Z;
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, PanelSurface, panel_hit, spawn_panel_with,
};
use crate::ui::panel_pointer::CursorRay;
use crate::ui::style::{
    FIELD_BACKGROUND, HOVER, MUTED_TEXT, SELECTED_GLOW, SELECTED_ROW, card, rounded,
};

/// Centred, in front of the delete card's depth so it covers the chat. Same pixel density as
/// the other dialogs (800 pixels a world unit).
const PANEL: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 880),
    world: Vec2::new(1.2, 1.1),
    transform: Transform::from_xyz(0.0, 0.0, OVERLAY_Z + 0.09),
};

/// After the other dialogs' cameras, so its texture is drawn last.
const CAMERA_ORDER: isize = 16;

const TITLE_FONT: f32 = 36.0;
const FIELD_FONT: f32 = 30.0;
const TAB_FONT: f32 = 34.0;
const EMOJI_FONT: f32 = 52.0;
const SECTION_FONT: f32 = 24.0;
const NAME_FONT: f32 = 28.0;
const HINT_FONT: f32 = 22.0;
/// One grid cell, square.
const SLOT: f32 = 84.0;
/// Between cells.
const GAP: f32 = 2.0;
/// The grid's width: [`COLUMNS`] cells and the gaps between them.
const GRID_WIDTH: f32 = 10.0f32.mul_add(SLOT, 9.0 * GAP);
/// One category tab, square.
const TAB: f32 = 60.0;
/// Solid: the card sits over the busy chat, which would otherwise read through it.
const CARD_FILL: Color = Color::srgb(0.03, 0.05, 0.14);

/// The card's title.
pub const TITLE: &str = "React with an emoji";
/// The line under the grid.
pub const HINT: &str = "Type to search, Tab for the next category, Enter reacts, Escape closes.";
/// The name line when the search matches nothing.
pub const NO_MATCH: &str = "No emoji match that search.";

#[derive(Component)]
struct PickerQuad;

/// A row entity of the grid's window: its place from the top of the card.
#[derive(Component, Clone, Copy)]
struct GridRow(usize);

/// The header text inside a [`GridRow`].
#[derive(Component)]
struct RowHeader;

/// The row of cells inside a [`GridRow`].
#[derive(Component)]
struct RowCells;

/// A grid cell: its row on the card and its column.
#[derive(Component, Clone, Copy)]
struct Slot {
    row: usize,
    column: usize,
}

#[derive(Component)]
struct SlotGlyph;

/// A category tab.
#[derive(Component, Clone, Copy)]
struct Tab(Section);

#[derive(Component)]
struct NameText;

/// The picker's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmojiPickerViewPlugin;

impl Plugin for EmojiPickerViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, spawn_view).add_systems(
            Update,
            (click_away_closes, show_grid, show_tabs, show_when_open),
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

/// The grid row shown on card row `row`.
fn grid_row(picker: &EmojiPicker, row: usize) -> Option<Row> {
    picker
        .grid
        .rows
        .get(picker.top_row.saturating_add(row))
        .copied()
}

/// The result a cell shows, if any.
fn shown(picker: &EmojiPicker, slot: Slot) -> Option<usize> {
    match grid_row(picker, slot.row)? {
        Row::Cells { start, len } => (slot.column < len).then(|| start.saturating_add(slot.column)),
        Row::Header(_) => None,
    }
}

fn slot(row: usize, column: usize) -> impl Bundle {
    (
        Slot { row, column },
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

// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn pick_slot(
    click: On<PointerClick>,
    slots: Query<&Slot>,
    picker: Res<EmojiPicker>,
    mut picks: MessageWriter<PickEmoji>,
) {
    let Ok(slot) = slots.get(click.entity).copied() else {
        return;
    };
    if let Some(index) = shown(&picker, slot) {
        picks.write(PickEmoji(index));
    }
}

// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn hover_slot(enter: On<PointerEnter>, slots: Query<&Slot>, mut picker: ResMut<EmojiPicker>) {
    let Ok(slot) = slots.get(enter.entity).copied() else {
        return;
    };
    if let Some(index) = shown(&picker, slot)
        && picker.selected != index
    {
        picker.selected = index;
    }
}

// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn scroll_grid(scroll: On<PointerScroll>, mut picker: ResMut<EmojiPicker>) {
    let before = picker.top_row;
    // Through bypass_change_detection so a touchpad's sub-row moves do not redraw the grid.
    picker
        .bypass_change_detection()
        .wheel(scroll.unit, scroll.y);
    if picker.top_row != before {
        picker.set_changed();
    }
}

// Bevy observers take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn click_tab(click: On<PointerClick>, tabs: Query<&Tab>, mut jumps: MessageWriter<JumpToSection>) {
    if let Ok(Tab(section)) = tabs.get(click.entity) {
        jumps.write(JumpToSection(*section));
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
        .insert((PickerQuad, FitToView(PANEL), Visibility::Hidden));
    let root = commands
        .spawn((
            card(Node {
                width: percent(100),
                height: percent(100),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                justify_content: JustifyContent::Center,
                padding: px(24).all(),
                row_gap: px(10),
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
                    width: px(GRID_WIDTH),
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
        spawn_tabs(root);
        spawn_window(root);
        root.spawn((Text::new(""), font(NAME_FONT), NameText));
        root.spawn((Text::new(HINT), font(HINT_FONT), TextColor(MUTED_TEXT)));
    });
}

fn spawn_tabs(root: &mut ChildSpawnerCommands) {
    root.spawn(Node {
        width: px(GRID_WIDTH),
        justify_content: JustifyContent::SpaceBetween,
        ..default()
    })
    .with_children(|tabs| {
        for section in Section::TABS {
            tabs.spawn((
                Tab(section),
                rounded(
                    Node {
                        width: px(TAB),
                        height: px(TAB),
                        align_items: AlignItems::Center,
                        justify_content: JustifyContent::Center,
                        border: px(2).all(),
                        ..default()
                    },
                    12.0,
                ),
                BackgroundColor(Color::NONE),
                children![(Text::new(section.icon()), font(TAB_FONT))],
            ))
            .observe(click_tab);
        }
    });
}

fn spawn_window(root: &mut ChildSpawnerCommands) {
    root.spawn(Node {
        width: px(GRID_WIDTH),
        height: px(VIEW_HEIGHT),
        flex_direction: FlexDirection::Column,
        overflow: Overflow::clip(),
        ..default()
    })
    .observe(scroll_grid)
    .with_children(|window| {
        for row in 0..MAX_VISIBLE_ROWS {
            window
                .spawn((
                    GridRow(row),
                    Node {
                        flex_direction: FlexDirection::Column,
                        flex_shrink: 0.0,
                        display: Display::None,
                        ..default()
                    },
                ))
                .with_children(|line| {
                    line.spawn((
                        RowHeader,
                        Node {
                            height: px(HEADER_HEIGHT),
                            align_items: AlignItems::End,
                            padding: UiRect::new(px(6), px(0), px(0), px(8)),
                            display: Display::None,
                            ..default()
                        },
                        children![(Text::new(""), font(SECTION_FONT), TextColor(MUTED_TEXT))],
                    ));
                    line.spawn((
                        RowCells,
                        Node {
                            height: px(CELL_ROW_HEIGHT),
                            column_gap: px(GAP),
                            padding: UiRect::bottom(px(GAP)),
                            ..default()
                        },
                    ))
                    .with_children(|cells| {
                        for column in 0..COLUMNS {
                            cells
                                .spawn(slot(row, column))
                                .observe(pick_slot)
                                .observe(hover_slot);
                        }
                    });
                });
        }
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

fn set_display(node: &mut Node, display: Display) {
    if node.display != display {
        node.display = display;
    }
}

fn set_text(text: &mut Text, value: &str) {
    if text.0 != value {
        value.clone_into(&mut text.0);
    }
}

type RowParts<'w, 's> = Query<
    'w,
    's,
    (
        &'static mut Node,
        Option<&'static RowHeader>,
        &'static Children,
    ),
    (Or<(With<RowHeader>, With<RowCells>)>, Without<GridRow>),
>;

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::type_complexity)]
fn show_grid(
    picker: Res<EmojiPicker>,
    mut rows: Query<(&GridRow, &mut Node, &Children)>,
    mut parts: RowParts,
    mut slots: Query<(&Slot, &Children, &mut BackgroundColor, &mut BorderColor)>,
    mut texts: Query<&mut Text, Without<NameText>>,
    glyphs: Query<(), With<SlotGlyph>>,
    mut names: Query<&mut Text, With<NameText>>,
) {
    if !picker.is_changed() {
        return;
    }
    for (&GridRow(at), mut node, children) in &mut rows {
        let row = grid_row(&picker, at);
        set_display(
            &mut node,
            if row.is_some() {
                Display::Flex
            } else {
                Display::None
            },
        );
        for child in children.iter() {
            let Ok((mut part, header, part_children)) = parts.get_mut(child) else {
                continue;
            };
            let wanted = match (row, header.is_some()) {
                (Some(Row::Header(_)), true) | (Some(Row::Cells { .. }), false) => Display::Flex,
                _ => Display::None,
            };
            set_display(&mut part, wanted);
            if let (Some(Row::Header(span)), true) = (row, header.is_some()) {
                let title = picker
                    .grid
                    .spans
                    .get(span)
                    .map_or("", |span| span.section.title());
                for text in part_children.iter() {
                    if let Ok(mut text) = texts.get_mut(text) {
                        set_text(&mut text, title);
                    }
                }
            }
        }
    }
    for (&slot, children, mut background, mut border) in &mut slots {
        let index = shown(&picker, slot);
        let glyph = index
            .and_then(|index| picker.results.get(index))
            .map_or("", |emoji| emoji.as_str());
        for child in children.iter() {
            if glyphs.contains(child)
                && let Ok(mut text) = texts.get_mut(child)
            {
                set_text(&mut text, glyph);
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
        set_text(&mut text, &name);
    }
}

/// The current section's tab is lit; the recent tab shows only once there are recent emoji.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_tabs(
    picker: Res<EmojiPicker>,
    recent: Res<RecentEmoji>,
    mut tabs: Query<(&Tab, &mut Node, &mut BackgroundColor, &mut BorderColor)>,
) {
    if !picker.is_changed() && !recent.is_changed() {
        return;
    }
    let current = picker.current_section();
    for (&Tab(section), mut node, mut background, mut border) in &mut tabs {
        let hidden = section == Section::Recent && recent.0.is_empty();
        set_display(
            &mut node,
            if hidden { Display::None } else { Display::Flex },
        );
        let (fill, edge) = if current == Some(section) {
            (SELECTED_ROW, SELECTED_GLOW)
        } else {
            (HOVER, Color::NONE)
        };
        if background.0 != fill {
            background.0 = fill;
        }
        let edge = BorderColor::all(edge);
        if *border != edge {
            *border = edge;
        }
    }
}

/// A press of a mouse button anywhere off the card closes the picker without reacting.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn click_away_closes(
    buttons: Option<Res<ButtonInput<MouseButton>>>,
    ray: Option<Res<CursorRay>>,
    panels: Res<OpenPanels>,
    quads: Query<&PanelSurface, With<PickerQuad>>,
    mut closes: MessageWriter<CloseEmojiPicker>,
) {
    let (Some(buttons), Some(ray)) = (buttons, ray) else {
        return;
    };
    if !panels.emoji_picker || buttons.get_just_pressed().next().is_none() {
        return;
    }
    let on_card = ray.0.is_some_and(|ray| {
        quads
            .iter()
            .any(|surface| panel_hit(&surface.spec, ray).is_some())
    });
    if !on_card {
        tracing::debug!("press outside the emoji picker closes it");
        closes.write(CloseEmojiPicker);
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

#[cfg(test)]
mod tests {
    use bevy::asset::uuid::Uuid;
    use bevy::camera::NormalizedRenderTarget;

    use super::*;

    fn app(cursor: Vec3) -> App {
        let mut app = App::new();
        app.add_message::<CloseEmojiPicker>()
            .init_resource::<ButtonInput<MouseButton>>()
            .insert_resource(CursorRay(Some(Ray3d::new(cursor, Dir3::NEG_Z))))
            .insert_resource(OpenPanels {
                emoji_picker: true,
                ..OpenPanels::default()
            })
            .add_systems(Update, click_away_closes);
        app.world_mut().spawn((
            PickerQuad,
            PanelSurface {
                spec: PANEL,
                target: NormalizedRenderTarget::Image(
                    Handle::<Image>::Uuid(Uuid::from_u128(7), default()).into(),
                ),
            },
        ));
        app
    }

    fn closed_after_press(app: &mut App) -> bool {
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Left);
        app.update();
        app.world()
            .resource::<Messages<CloseEmojiPicker>>()
            .iter_current_update_messages()
            .count()
            > 0
    }

    #[test]
    fn the_grid_is_as_wide_as_its_columns() {
        let columns = f32::from(u16::try_from(COLUMNS).unwrap_or(u16::MAX));
        let want = SLOT.mul_add(columns, GAP * (columns - 1.0));
        assert!(
            (GRID_WIDTH - want).abs() < f32::EPSILON,
            "{GRID_WIDTH} != {want}"
        );
    }

    #[test]
    fn a_press_off_the_card_closes_the_picker() {
        let mut app = app(Vec3::new(2.0, 0.0, 5.0));
        assert!(closed_after_press(&mut app));
    }

    #[test]
    fn a_press_on_the_card_or_no_press_leaves_it_open() {
        let mut app = app(Vec3::new(0.1, 0.1, 5.0));
        app.update();
        assert_eq!(
            app.world()
                .resource::<Messages<CloseEmojiPicker>>()
                .iter_current_update_messages()
                .count(),
            0
        );
        assert!(!closed_after_press(&mut app));
    }
}
