//! The look shared by every panel.
//!
//! Frosted glass cards with hairline edges over the backdrop, one accent, and a small type
//! scale. The redesign's reference renders are in the
//! project files under `redesign/` (direction B, "floating islands").

use bevy::prelude::*;
use bevy::text::FontWeight;

/// Main text.
pub const TEXT: Color = Color::srgb(0.906, 0.922, 0.953);
/// Secondary text: room names that have nothing new, labels.
pub const TEXT_2: Color = Color::srgb(0.604, 0.639, 0.710);
/// Quietest text: section headings, times, hints.
pub const TEXT_3: Color = Color::srgb(0.420, 0.451, 0.522);
/// A hairline between areas of one card.
pub const LINE: Color = Color::srgba(1.0, 1.0, 1.0, 0.07);
/// A card's or a field's edge.
pub const LINE_2: Color = Color::srgba(1.0, 1.0, 1.0, 0.12);
/// The accent, a soft blue, and the violet its gradient runs to.
pub const ACCENT: Color = Color::srgb(0.416, 0.659, 1.0);
pub const ACCENT_2: Color = Color::srgb(0.541, 0.490, 1.0);
/// Something live, such as a call going on.
pub const LIVE: Color = Color::srgb(0.239, 0.863, 0.592);
/// A row under the pointer.
pub const HOVER: Color = Color::srgba(1.0, 1.0, 1.0, 0.05);

/// A field's fill: a faint frost on the card.
pub const FIELD_BACKGROUND: Color = Color::srgba(1.0, 1.0, 1.0, 0.045);
/// The frosted card; the backdrop shows through it.
pub const CARD_BACKGROUND: Color = Color::srgba(0.063, 0.078, 0.125, 0.78);
/// A card's edge.
pub const EDGE_COLOR: Color = LINE_2;
/// A primary button: deep enough for white text on it.
pub const PRIMARY_BUTTON: Color = Color::srgb(0.25, 0.47, 0.95);
pub const SECONDARY_BUTTON: Color = Color::srgba(1.0, 1.0, 1.0, 0.06);
/// A selected row: the accent, faint.
pub const SELECTED_ROW: Color = Color::srgba(0.416, 0.659, 1.0, 0.14);
/// A selected row's edge: the accent, a little stronger.
pub const SELECTED_GLOW: Color = Color::srgba(0.416, 0.659, 1.0, 0.22);
/// Quieter text: labels, times, notices.
pub const MUTED_TEXT: Color = TEXT_2;
/// An unread count's pill.
pub const BADGE: Color = Color::srgba(1.0, 1.0, 1.0, 0.14);
/// An unread count that mentions the user.
pub const MENTION_BADGE: Color = Color::srgb(1.0, 0.361, 0.541);

/// The type scale, in pixels, with each panel drawn a pixel for a window pixel.
pub mod size {
    /// Section headings, badges.
    pub const CAPTION: f32 = 10.5;
    /// Times, hints, secondary lines.
    pub const SMALL: f32 = 12.0;
    /// Rows and controls.
    pub const BODY: f32 = 13.5;
    /// Message text, a touch larger to read at length.
    pub const MESSAGE: f32 = 14.0;
    /// A panel's heading.
    pub const TITLE: f32 = 15.0;
}

/// Corner radii, in pixels.
pub mod radius {
    pub const CARD: f32 = 12.0;
    pub const CONTROL: f32 = 8.0;
    pub const ROW: f32 = 6.0;
}

/// The UI's sans-serif face at `size` pixels and `weight`.
#[must_use]
pub fn text_font(size: f32, weight: FontWeight) -> TextFont {
    TextFont {
        font: FontSource::sans_serif(),
        font_size: FontSize::Px(size),
        weight,
        ..default()
    }
}

/// The accent gradient, for the one or two things on screen that should draw the eye.
#[must_use]
pub fn accent_gradient() -> BackgroundGradient {
    BackgroundGradient::from(LinearGradient::to_bottom_right(vec![
        ColorStop::auto(ACCENT),
        ColorStop::auto(ACCENT_2),
    ]))
}

/// Avatar fills, picked by a stable hash so a room or person keeps its colour.
const AVATAR_COLORS: [Color; 6] = [
    Color::srgb(0.25, 0.47, 0.95),
    Color::srgb(0.13, 0.66, 0.72),
    Color::srgb(0.55, 0.36, 0.92),
    Color::srgb(0.86, 0.42, 0.33),
    Color::srgb(0.27, 0.65, 0.42),
    Color::srgb(0.82, 0.58, 0.18),
];

/// The most an unread pill counts to before it shows "99+".
const BADGE_MAX: u64 = 99;

/// Round a card's corners and edge it, for a root node filling a glass panel.
///
/// The card may be smaller than what it holds. A root node is otherwise at least as large as
/// its content, so a long list grows the card past the foot of its panel's texture, where it
/// is cut off, instead of scrolling inside it; a narrow panel likewise cuts off its right side.
#[must_use]
pub fn card(node: Node) -> (Node, BackgroundColor, BorderColor) {
    (
        Node {
            border: px(1).all(),
            border_radius: BorderRadius::all(px(radius::CARD)),
            min_width: px(0),
            min_height: px(0),
            ..node
        },
        BackgroundColor(CARD_BACKGROUND),
        BorderColor::all(EDGE_COLOR),
    )
}

/// Round and edge a field or button node.
#[must_use]
pub fn rounded(node: Node, radius: f32) -> (Node, BorderColor) {
    (
        Node {
            border: px(1).all(),
            border_radius: BorderRadius::all(px(radius)),
            ..node
        },
        BorderColor::all(EDGE_COLOR),
    )
}

/// The avatar fill for a room or user id. The same id always gets the same colour.
#[must_use]
pub fn avatar_color(id: &str) -> Color {
    // FNV-1a: tiny, stable across runs and platforms, unlike the std hasher.
    let hash = id.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
        (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
    });
    let index = usize::try_from(hash)
        .unwrap_or_default()
        .checked_rem(AVATAR_COLORS.len())
        .unwrap_or_default();
    AVATAR_COLORS.get(index).copied().unwrap_or(PRIMARY_BUTTON)
}

/// The letter on an avatar: the name's first letter or digit, upper case, skipping the `#`
/// or `@` that room aliases and user ids start with. `?` when there is none.
#[must_use]
pub fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map_or_else(|| "?".to_owned(), |c| c.to_uppercase().collect())
}

/// The text of an unread pill, or `None` with nothing unread.
#[must_use]
pub fn badge_text(unread: u64) -> Option<String> {
    match unread {
        0 => None,
        n if n > BADGE_MAX => Some(format!("{BADGE_MAX}+")),
        n => Some(n.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_id_keeps_its_avatar_colour_and_ids_spread_over_the_palette() {
        assert_eq!(
            avatar_color("!a:example.org"),
            avatar_color("!a:example.org")
        );
        let used: std::collections::HashSet<_> = (0..60)
            .map(|n| format!("!room{n}:example.org"))
            .map(|id| AVATAR_COLORS.iter().position(|c| *c == avatar_color(&id)))
            .collect();
        assert_eq!(used.len(), AVATAR_COLORS.len(), "{used:?}");
    }

    #[test]
    fn the_initial_is_the_first_letter_upper_cased() {
        assert_eq!(initial("general"), "G");
        assert_eq!(initial("#releases:example.org"), "R");
        assert_eq!(initial("@ada:example.org"), "A");
        assert_eq!(initial("7 wonders"), "7");
        assert_eq!(initial("élan"), "É");
        assert_eq!(initial("  #"), "?");
    }

    #[test]
    fn the_badge_counts_to_99_then_caps() {
        assert_eq!(badge_text(0), None);
        assert_eq!(badge_text(1).as_deref(), Some("1"));
        assert_eq!(badge_text(99).as_deref(), Some("99"));
        assert_eq!(badge_text(100).as_deref(), Some("99+"));
    }

    #[test]
    fn a_card_adds_a_rounded_border_and_background_while_keeping_node_fields() {
        let (node, background, border) = card(Node {
            width: Val::Px(10.0),
            ..default()
        });
        assert_eq!(node.border, UiRect::all(px(1)));
        assert_eq!(node.border_radius, BorderRadius::all(px(radius::CARD)));
        assert_eq!(node.width, Val::Px(10.0));
        assert_eq!(background, BackgroundColor(CARD_BACKGROUND));
        assert_eq!(border, BorderColor::all(EDGE_COLOR));
    }

    #[test]
    fn a_card_may_be_smaller_than_what_it_holds() {
        let (node, _, _) = card(Node {
            height: percent(100),
            ..default()
        });
        assert_eq!(node.min_height, px(0));
        assert_eq!(node.min_width, px(0));
        assert_eq!(node.height, percent(100));
    }

    #[test]
    fn rounded_sets_a_thin_border_and_the_requested_corner_radius() {
        let (node, border) = rounded(Node::default(), 12.0);
        assert_eq!(node.border, px(1).all());
        assert_eq!(node.border_radius, BorderRadius::all(px(12.0)));
        assert_eq!(border, BorderColor::all(EDGE_COLOR));
    }
}
