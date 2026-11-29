//! Colour emoji.
//!
//! Parley draws an emoji cluster with the text's own families first, then the `emoji` generic
//! family. Left alone, that generic comes from the system's font configuration, which may name a
//! font Bevy cannot draw in colour: SVG-in-OpenType fonts such as Twitter Color Emoji fall back to
//! their plain black outlines. Bevy draws colour bitmaps (CBDT, sbix) and colour layers (COLR v0),
//! so this points the generic at the first installed font made that way.
//!
//! The browser has no system fonts; it ships Noto Color Emoji next to the page (`just web-build`)
//! and the generic is set once that file has loaded.

use bevy::prelude::*;
use bevy::text::{FontCx, GenericFontFamily};

/// Colour emoji families Bevy can draw, most wanted first: Noto Color Emoji (CBDT) on Linux and
/// in the browser, Apple Color Emoji (sbix) on macOS, Segoe UI Emoji (COLR v0) on Windows.
pub const COLOUR_EMOJI_FAMILIES: [&str; 3] =
    ["Noto Color Emoji", "Apple Color Emoji", "Segoe UI Emoji"];

/// Points the `emoji` generic family at a colour font Bevy can draw.
#[derive(Debug, Default, Clone, Copy)]
pub struct EmojiFontPlugin;

impl Plugin for EmojiFontPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Update, pin_emoji_family);
    }
}

/// System fonts are known from the first frame, so a desktop looks once. The browser keeps
/// looking until its shipped font has loaded, which Bevy registers a frame after the asset.
/// `families` with `colour` moved to just after the first: the main face keeps every character it
/// has, and the colour font comes before the fallbacks that would draw an emoji in outline.
fn after_main_face<T: Copy + PartialEq>(families: &[T], colour: T) -> Vec<T> {
    let mut others = families.iter().copied().filter(|family| *family != colour);
    others
        .next()
        .into_iter()
        .chain(std::iter::once(colour))
        .chain(others)
        .collect()
}

/// Marks every text block for layout again. Bevy lays text out once and only again when the text
/// or its font changes, so text drawn before a generic family was set keeps its empty glyphs.
pub fn relayout_all_text(fonts: &mut Query<&mut TextFont>) {
    for mut font in fonts.iter_mut() {
        font.set_changed();
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn pin_emoji_family(
    mut done: Local<bool>,
    font_cx: Option<ResMut<FontCx>>,
    mut fonts: Query<&mut TextFont>,
) {
    if *done {
        return;
    }
    let Some(mut font_cx) = font_cx else {
        return;
    };
    let found = COLOUR_EMOJI_FAMILIES
        .iter()
        .find_map(|name| font_cx.collection.family_id(name).map(|id| (*name, id)));
    match found {
        Some((name, id)) => {
            font_cx
                .collection
                .set_generic_families(GenericFontFamily::Emoji.into(), std::iter::once(id));
            // Parley tries the text's own families before the emoji generic, and a desktop's
            // sans-serif list runs on to symbol fonts with plain emoji outlines (Unifont, DejaVu,
            // Noto Sans Symbols 2). Placing the colour font straight after the main face makes it
            // the first that has an emoji while the main face keeps its letters, digits and marks.
            let sans: Vec<_> = font_cx
                .collection
                .generic_families(GenericFontFamily::SansSerif.into())
                .collect();
            let sans = after_main_face(&sans, id);
            font_cx
                .collection
                .set_generic_families(GenericFontFamily::SansSerif.into(), sans.into_iter());
            relayout_all_text(&mut fonts);
            tracing::info!(family = name, "colour emoji font chosen");
            *done = true;
        }
        None if cfg!(target_arch = "wasm32") => {}
        None => {
            tracing::warn!(
                wanted = ?COLOUR_EMOJI_FAMILIES,
                "no colour emoji font installed; emoji draw in whatever the system offers"
            );
            *done = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::after_main_face;

    #[test]
    fn colour_font_follows_the_main_face() {
        assert_eq!(after_main_face(&[1, 2, 3, 9], 9), vec![1, 9, 2, 3]);
    }

    #[test]
    fn colour_font_already_first_moves_behind_the_main_face() {
        assert_eq!(after_main_face(&[9, 1, 2], 9), vec![1, 9, 2]);
    }

    #[test]
    fn an_empty_list_holds_only_the_colour_font() {
        assert_eq!(after_main_face(&[], 9), vec![9]);
    }
}
