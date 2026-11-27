//! The glass look shared by the signed-out panels: a frosted card with thin cyan edges, over
//! the backdrop.

use bevy::prelude::*;

/// A field's fill: a faint frost on the card.
pub const FIELD_BACKGROUND: Color = Color::srgba(0.75, 0.85, 1.0, 0.08);
/// The frosted card a form sits on; the backdrop shows through it.
pub const CARD_BACKGROUND: Color = Color::srgba(0.03, 0.05, 0.14, 0.78);
/// Thin cyan edges, after the light in the logo.
pub const EDGE_COLOR: Color = Color::srgba(0.45, 0.85, 1.0, 0.35);
pub const PRIMARY_BUTTON: Color = Color::srgb(0.16, 0.42, 0.95);
pub const SECONDARY_BUTTON: Color = Color::srgba(0.75, 0.85, 1.0, 0.12);

/// Round a card's corners and edge it, for a root node filling a glass panel.
#[must_use]
pub fn card(node: Node) -> (Node, BackgroundColor, BorderColor) {
    (
        Node {
            border: px(2).all(),
            border_radius: BorderRadius::all(px(36)),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_adds_a_rounded_border_and_background_while_keeping_node_fields() {
        let (node, background, border) = card(Node {
            width: Val::Px(10.0),
            ..default()
        });
        assert_eq!(node.border, UiRect::all(px(2)));
        assert_eq!(node.border_radius, BorderRadius::all(px(36)));
        assert_eq!(node.width, Val::Px(10.0));
        assert_eq!(background, BackgroundColor(CARD_BACKGROUND));
        assert_eq!(border, BorderColor::all(EDGE_COLOR));
    }

    #[test]
    fn rounded_sets_a_thin_border_and_the_requested_corner_radius() {
        let (node, border) = rounded(Node::default(), 12.0);
        assert_eq!(node.border, px(1).all());
        assert_eq!(node.border_radius, BorderRadius::all(px(12.0)));
        assert_eq!(border, BorderColor::all(EDGE_COLOR));
    }
}
