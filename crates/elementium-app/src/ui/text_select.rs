//! Selecting message text with the mouse, and copying it.
//!
//! A message's text is plain Bevy `Text` (with link spans under it), not an editable field, so
//! Bevy's own text input does not select it. This module does: a press on a [`SelectableText`]
//! puts the [`TextSelection`]'s anchor there, a drag moves its focus, across messages too, and
//! a double press takes the word, a triple press the whole message. Ctrl+C (Cmd+C on macOS)
//! copies the selected text to the system clipboard, messages joined by line breaks.
//!
//! Hit testing and the highlight come from the text's own shaped layout (parley, which Bevy's
//! text is built on), so a selection lines up with the glyphs at any size and wrap. The
//! highlight is drawn by Bevy's UI renderer from `TextLayoutInfo::selection_rects`, the same
//! path an editable field's selection takes. Everything runs only on a pointer or key message
//! or a layout change, so an idle window draws nothing new.

use std::collections::HashSet;
use std::ops::Range;

use bevy::input::keyboard::KeyCode;
use bevy::picking::events::{PointerDrag, PointerPress};
use bevy::picking::pointer::PointerButton;
use bevy::prelude::*;
use bevy::text::{
    ComputedTextBlock, EditableText, TextCursorStyle, TextEdit, TextElement, TextLayoutInfo,
    TextReadWriteMode,
};
use bevy::ui::widget::TextUiReader;
use bevy::ui::{ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiGlobalTransform, UiSystems};
use parley::{Affinity, BoundingBox, Cursor, Selection};

use crate::ui::style::ACCENT;

/// Marks a `Text` whose words can be selected and copied: a message's body.
#[derive(Component, Debug, Clone, Copy, Default)]
#[require(TextCursorStyle = highlight(), TextReadWriteMode = TextReadWriteMode::ReadOnly)]
pub struct SelectableText;

/// The selection's look: the accent, soft enough to read the text through. Read-only text
/// never shows a caret.
fn highlight() -> TextCursorStyle {
    let tint = ACCENT.with_alpha(0.38);
    TextCursorStyle {
        color: Color::NONE,
        selection_color: tint,
        unfocused_selection_color: tint,
        selected_text_color: None,
        selection_radius: 0.15,
    }
}

/// A place in a [`SelectableText`]: a byte offset into its whole text (root and spans).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextPoint {
    pub entity: Entity,
    pub byte: usize,
}

/// What is selected: from where the press went down (the anchor) to where the pointer is now
/// (the focus), either of which may come first on screen.
#[derive(Resource, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextSelection {
    pub anchor: Option<TextPoint>,
    pub focus: Option<TextPoint>,
}

impl TextSelection {
    /// Nothing is selected: no selection, or an anchor and focus at the same place.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match (self.anchor, self.focus) {
            (Some(anchor), Some(focus)) => anchor == focus,
            _ => true,
        }
    }
}

/// Put `text` on the system clipboard.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct CopyTextRequested(pub String);

/// The part of each text the selection covers, in screen order, given the selectable texts in
/// screen order and each one's length in bytes. Empty when an end is not among `order`.
#[must_use]
pub fn covered(
    order: &[Entity],
    anchor: TextPoint,
    focus: TextPoint,
    len: impl Fn(Entity) -> usize,
) -> Vec<(Entity, Range<usize>)> {
    let (Some(a), Some(f)) = (
        order.iter().position(|entity| *entity == anchor.entity),
        order.iter().position(|entity| *entity == focus.entity),
    ) else {
        return Vec::new();
    };
    let (start, end) = if (a, anchor.byte) <= (f, focus.byte) {
        (anchor, focus)
    } else {
        (focus, anchor)
    };
    let (first, last) = (a.min(f), a.max(f));
    order
        .get(first..=last)
        .unwrap_or_default()
        .iter()
        .map(|&entity| {
            let whole = len(entity);
            let from = if entity == start.entity {
                start.byte.min(whole)
            } else {
                0
            };
            let to = if entity == end.entity {
                end.byte.min(whole)
            } else {
                whole
            };
            (entity, from..to.max(from))
        })
        .collect()
}

/// The text to copy: each covered piece, a line break between messages.
#[must_use]
pub fn joined<'a>(pieces: impl IntoIterator<Item = &'a str>) -> String {
    pieces.into_iter().collect::<Vec<_>>().join("\n")
}

/// `text[range]`, or nothing if `range` does not fall on character boundaries.
fn slice(text: &str, range: Range<usize>) -> &str {
    text.get(range).unwrap_or_default()
}

/// Selecting and copying message text. Needs the UI and picking plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct TextSelectPlugin;

impl Plugin for TextSelectPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TextSelection>()
            .add_message::<CopyTextRequested>()
            .add_message::<PointerPress>()
            .add_message::<PointerDrag>()
            .add_systems(
                Update,
                (
                    forget_removed,
                    select_on_press,
                    select_on_drag,
                    copy_shortcut.run_if(resource_exists::<ButtonInput<KeyCode>>),
                    write_clipboard,
                )
                    .chain(),
            )
            .add_systems(PostUpdate, show_selection.after(UiSystems::PostLayout));
    }
}

type Geometry<'a> = (
    &'a ComputedNode,
    &'a UiGlobalTransform,
    &'a ComputedUiRenderTargetInfo,
    &'a ComputedTextBlock,
    &'a ComputedUiTargetCamera,
);

/// `position` (in the pointer's target pixels) in the text's layout space, which starts at
/// the content box's top left. Not clamped to the box.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 layout has no overflow to guard"
)]
fn layout_point(
    (node, transform, target, _, _): Geometry<'_>,
    position: Vec2,
    ui_scale: f32,
) -> Option<Vec2> {
    let inverse = transform.try_inverse()?;
    let local = inverse.transform_point2(position * target.scale_factor() / ui_scale);
    Some(local - node.content_box().min)
}

/// The text's top on the target, for putting texts in screen order.
fn top(node: &ComputedNode, transform: &UiGlobalTransform) -> f32 {
    transform.translation.y - node.size().y / 2.0
}

/// The byte nearest `point` in a text's layout. Above the text is its start, below its end.
fn byte_at(block: &ComputedTextBlock, size: Vec2, point: Vec2, len: usize) -> usize {
    if point.y < 0.0 {
        return 0;
    }
    if point.y > size.y {
        return len;
    }
    let clamped = point.clamp(Vec2::ZERO, size);
    Cursor::from_point(block.buffer(), clamped.x, clamped.y).index()
}

/// The whole text of a selectable: its root and every span, as the layout shaped it.
fn full_text(reader: &mut TextUiReader, entity: Entity) -> String {
    reader
        .iter(entity)
        .filter_map(|(_, _, element)| match element {
            TextElement::Text { text, .. } => Some(text),
            TextElement::Box(_) => None,
        })
        .collect()
}

/// The selectable a press landed on: the entity itself, or the text a span of it belongs to.
fn selectable_root(
    entity: Entity,
    selectables: &Query<(), With<SelectableText>>,
    parents: &Query<&ChildOf>,
) -> Option<Entity> {
    if selectables.contains(entity) {
        return Some(entity);
    }
    let parent = parents.get(entity).ok()?.parent();
    selectables.contains(parent).then_some(parent)
}

/// Drop a selection whose text has gone, such as when the room's rows are rebuilt.
fn forget_removed(mut selection: ResMut<TextSelection>, texts: Query<(), With<SelectableText>>) {
    let gone = |point: Option<TextPoint>| point.is_some_and(|point| !texts.contains(point.entity));
    if gone(selection.anchor) || gone(selection.focus) {
        *selection = TextSelection::default();
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn select_on_press(
    mut presses: MessageReader<PointerPress>,
    mut selection: ResMut<TextSelection>,
    selectables: Query<(), With<SelectableText>>,
    parents: Query<&ChildOf>,
    geometry: Query<Geometry<'_>, With<SelectableText>>,
    mut reader: TextUiReader,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    ui_scale: Option<Res<UiScale>>,
    mut fields: Query<&mut EditableText>,
) {
    let scale = ui_scale.map_or(1.0, |scale| scale.0);
    let shift =
        keys.is_some_and(|keys| keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]));
    for press in presses.read() {
        if press.button != PointerButton::Primary {
            continue;
        }
        let Some(entity) = selectable_root(press.entity, &selectables, &parents) else {
            // A press anywhere else, a text field included, ends the selection.
            if !selection.is_empty() || selection.anchor.is_some() {
                *selection = TextSelection::default();
            }
            continue;
        };
        let Ok(geo) = geometry.get(entity) else {
            continue;
        };
        let Some(point) = layout_point(geo, press.pointer.position, scale) else {
            continue;
        };
        let text = full_text(&mut reader, entity);
        let size = geo.0.content_box().size();
        let at = |byte| TextPoint { entity, byte };
        let new = match press.count {
            0 | 1 if shift && selection.anchor.is_some() => TextSelection {
                anchor: selection.anchor,
                focus: Some(at(byte_at(geo.3, size, point, text.len()))),
            },
            0 | 1 => {
                let here = Some(at(byte_at(geo.3, size, point, text.len())));
                TextSelection {
                    anchor: here,
                    focus: here,
                }
            }
            2 => {
                let word =
                    Selection::word_from_point(geo.3.buffer(), point.x, point.y).text_range();
                TextSelection {
                    anchor: Some(at(word.start.min(text.len()))),
                    focus: Some(at(word.end.min(text.len()))),
                }
            }
            _ => TextSelection {
                anchor: Some(at(0)),
                focus: Some(at(text.len())),
            },
        };
        if *selection != new {
            *selection = new;
        }
        // One selection at a time: a field's own selection would otherwise be copied too.
        for mut field in &mut fields {
            if !field.editor().raw_selection().is_collapsed() {
                field.queue_edit(TextEdit::CollapseSelection);
            }
        }
    }
}

/// Screen order of the selectable texts drawn by `camera`.
fn screen_order(
    camera: ComputedUiTargetCamera,
    geometry: &Query<(Entity, Geometry<'_>), With<SelectableText>>,
) -> Vec<Entity> {
    let mut texts: Vec<(Entity, f32, f32)> = geometry
        .iter()
        .filter(|(_, geo)| *geo.4 == camera && !geo.0.is_empty())
        .map(|(entity, geo)| (entity, top(geo.0, geo.1), geo.1.translation.x))
        .collect();
    texts.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.2.total_cmp(&b.2)));
    texts.into_iter().map(|(entity, _, _)| entity).collect()
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn select_on_drag(
    mut drags: MessageReader<PointerDrag>,
    mut selection: ResMut<TextSelection>,
    geometry: Query<(Entity, Geometry<'_>), With<SelectableText>>,
    mut reader: TextUiReader,
    ui_scale: Option<Res<UiScale>>,
) {
    let scale = ui_scale.map_or(1.0, |scale| scale.0);
    let Some(drag) = drags
        .read()
        .filter(|drag| drag.button == PointerButton::Primary)
        .last()
    else {
        return;
    };
    let Some(anchor) = selection.anchor else {
        return;
    };
    let Ok((_, anchor_geo)) = geometry.get(anchor.entity) else {
        return;
    };
    // The text under the pointer, or the nearest one above or below it, in the anchor's panel.
    let order = screen_order(*anchor_geo.4, &geometry);
    let nearest = order
        .iter()
        .filter_map(|&entity| {
            let (_, geo) = geometry.get(entity).ok()?;
            let point = layout_point(geo, drag.pointer.position, scale)?;
            let height = geo.0.content_box().size().y;
            let off = if point.y < 0.0 {
                -point.y
            } else if point.y > height {
                point.y - height
            } else {
                0.0
            };
            Some((entity, geo, point, off))
        })
        .min_by(|a, b| a.3.total_cmp(&b.3));
    let Some((entity, geo, point, _)) = nearest else {
        return;
    };
    let len = full_text(&mut reader, entity).len();
    let focus = Some(TextPoint {
        entity,
        byte: byte_at(geo.3, geo.0.content_box().size(), point, len),
    });
    if selection.focus != focus {
        selection.focus = focus;
    }
}

/// The selected text, in screen order.
fn selected_text(
    selection: &TextSelection,
    geometry: &Query<(Entity, Geometry<'_>), With<SelectableText>>,
    reader: &mut TextUiReader,
) -> String {
    let (Some(anchor), Some(focus)) = (selection.anchor, selection.focus) else {
        return String::new();
    };
    let Ok((_, geo)) = geometry.get(anchor.entity) else {
        return String::new();
    };
    let order = screen_order(*geo.4, geometry);
    let texts: Vec<(Entity, String)> = order
        .iter()
        .map(|&entity| (entity, full_text(reader, entity)))
        .collect();
    let text_of = |entity: Entity| {
        texts
            .iter()
            .find(|(e, _)| *e == entity)
            .map_or("", |(_, text)| text.as_str())
    };
    let pieces = covered(&order, anchor, focus, |entity| text_of(entity).len());
    joined(
        pieces
            .into_iter()
            .map(|(entity, range)| slice(text_of(entity), range)),
    )
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn copy_shortcut(
    keys: Res<ButtonInput<KeyCode>>,
    selection: Res<TextSelection>,
    geometry: Query<(Entity, Geometry<'_>), With<SelectableText>>,
    mut reader: TextUiReader,
    mut copies: MessageWriter<CopyTextRequested>,
) {
    let command = keys.any_pressed([
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ]);
    if !command || !keys.just_pressed(KeyCode::KeyC) || selection.is_empty() {
        return;
    }
    let text = selected_text(&selection, &geometry, &mut reader);
    if !text.is_empty() {
        copies.write(CopyTextRequested(text));
    }
}

fn write_clipboard(
    mut copies: MessageReader<CopyTextRequested>,
    clipboard: Option<ResMut<bevy::clipboard::Clipboard>>,
) {
    let Some(text) = copies.read().last() else {
        return;
    };
    let Some(mut clipboard) = clipboard else {
        warn!("no clipboard to copy the selected text to");
        return;
    };
    if let Err(error) = clipboard.set_text(text.0.clone()) {
        warn!(?error, "could not copy the selected text");
    }
}

#[allow(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    reason = "parley lays text out in f32 and widens to f64 only for its geometry"
)]
const fn to_rect(geometry: BoundingBox) -> Rect {
    Rect::new(
        geometry.x0 as f32,
        geometry.y0 as f32,
        geometry.x1 as f32,
        geometry.y1 as f32,
    )
}

/// Highlight what is selected, and clear what no longer is. Runs on a selection change, and on a
/// relayout of a highlighted text (which clears its rects).
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_selection(
    selection: Res<TextSelection>,
    geometry: Query<(Entity, Geometry<'_>), With<SelectableText>>,
    mut infos: Query<&mut TextLayoutInfo, With<SelectableText>>,
    mut reader: TextUiReader,
    mut lit: Local<HashSet<Entity>>,
) {
    // A relayout of a highlighted text replaces its layout info, rects included.
    let relaid = lit
        .iter()
        .any(|entity| infos.get_mut(*entity).is_ok_and(|info| info.is_changed()));
    if !selection.is_changed() && !relaid {
        return;
    }
    let mut wanted: Vec<(Entity, Vec<Rect>)> = Vec::new();
    if let (Some(anchor), Some(focus), false) =
        (selection.anchor, selection.focus, selection.is_empty())
        && let Ok((_, geo)) = geometry.get(anchor.entity)
    {
        let order = screen_order(*geo.4, &geometry);
        let lens: Vec<(Entity, usize)> = order
            .iter()
            .map(|&entity| (entity, full_text(&mut reader, entity).len()))
            .collect();
        let len = |entity: Entity| {
            lens.iter()
                .find(|(e, _)| *e == entity)
                .map_or(0, |(_, len)| *len)
        };
        for (entity, range) in covered(&order, anchor, focus, len) {
            let Ok((_, geo)) = geometry.get(entity) else {
                continue;
            };
            let layout = geo.3.buffer();
            let span = Selection::new(
                Cursor::from_byte_index(layout, range.start, Affinity::Downstream),
                Cursor::from_byte_index(layout, range.end, Affinity::Upstream),
            );
            let rects = span
                .geometry(layout)
                .into_iter()
                .map(|(rect, _)| to_rect(rect))
                .collect();
            wanted.push((entity, rects));
        }
    }
    let now: HashSet<Entity> = wanted.iter().map(|(entity, _)| *entity).collect();
    for entity in lit.difference(&now) {
        if let Ok(mut info) = infos.get_mut(*entity)
            && !info.selection_rects.is_empty()
        {
            info.selection_rects.clear();
        }
    }
    for (entity, rects) in wanted {
        if let Ok(mut info) = infos.get_mut(entity)
            && info.selection_rects != rects
        {
            info.selection_rects = rects;
        }
    }
    *lit = now;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entities(n: u32) -> Vec<Entity> {
        (1..=n)
            .map(|i| Entity::from_raw_u32(i).unwrap_or(Entity::PLACEHOLDER))
            .collect()
    }

    fn at(entity: Entity, byte: usize) -> TextPoint {
        TextPoint { entity, byte }
    }

    #[test]
    fn within_one_text_covers_between_the_ends_either_way_round() {
        let e = entities(1);
        let one = e.first().copied().unwrap_or(Entity::PLACEHOLDER);
        let forward = covered(&e, at(one, 2), at(one, 5), |_| 10);
        let backward = covered(&e, at(one, 5), at(one, 2), |_| 10);
        assert_eq!(forward, vec![(one, 2..5)]);
        assert_eq!(backward, forward);
    }

    #[test]
    fn across_texts_covers_the_tail_the_middles_and_the_head() {
        let order = entities(4);
        let [first, second, third, fourth] = [0, 1, 2, 3]
            .map(|i| order.get(i).copied().unwrap_or(Entity::PLACEHOLDER));
        let lens = |entity: Entity| if entity == first { 6 } else { 4 };
        assert_eq!(
            covered(&order, at(third, 1), at(first, 2), lens),
            vec![(first, 2..6), (second, 0..4), (third, 0..1)]
        );
        assert!(
            !covered(&order, at(first, 0), at(third, 1), lens)
                .iter()
                .any(|(entity, _)| *entity == fourth)
        );
    }

    #[test]
    fn an_end_outside_the_order_covers_nothing() {
        let e = entities(2);
        let stranger = Entity::from_raw_u32(99).unwrap_or(Entity::PLACEHOLDER);
        let first = e.first().copied().unwrap_or(Entity::PLACEHOLDER);
        assert!(covered(&e, at(first, 0), at(stranger, 1), |_| 3).is_empty());
    }

    #[test]
    fn ends_past_the_text_are_held_to_it() {
        let e = entities(1);
        let one = e.first().copied().unwrap_or(Entity::PLACEHOLDER);
        assert_eq!(
            covered(&e, at(one, 1), at(one, 50), |_| 4),
            vec![(one, 1..4)]
        );
    }

    #[test]
    fn messages_are_joined_by_line_breaks() {
        assert_eq!(
            joined(["end of one", "two", "start"]),
            "end of one\ntwo\nstart"
        );
        assert_eq!(joined(["only"]), "only");
    }

    #[test]
    fn a_range_off_a_character_boundary_copies_nothing() {
        assert_eq!(slice("héllo", 0..2), "");
        assert_eq!(slice("héllo", 0..3), "hé");
    }

    #[test]
    fn a_collapsed_or_missing_selection_is_empty() {
        let one = Entity::PLACEHOLDER;
        assert!(TextSelection::default().is_empty());
        let here = Some(at(one, 3));
        assert!(
            TextSelection {
                anchor: here,
                focus: here
            }
            .is_empty()
        );
        assert!(
            !TextSelection {
                anchor: here,
                focus: Some(at(one, 4))
            }
            .is_empty()
        );
    }
}
