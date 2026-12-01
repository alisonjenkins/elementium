//! The keyboard shortcuts card: Ctrl+/ opens it and closes it again, as do Escape and its
//! Close button.
//!
//! It lists what the [`Keymap`] really binds, so a rebound chord shows as
//! rebound, with the keys that only act in one place ([`CONTEXT_KEYS`]) beside them.
//!
//! It reads keys in `PreUpdate`, straight after input, and swallows the Escape that closes
//! it, so the panel behind does not also close.

mod view;

use bevy::prelude::*;

use super::{CONTEXT_KEYS, Keymap, Shortcut, ShortcutGroup};

pub use view::ShortcutsHelpViewPlugin;

/// Whether the card is showing.
#[derive(Resource, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ShortcutsHelpOpen(pub bool);

/// Ask for the card to open, or close when it is open.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct ToggleShortcutsHelp;

/// One line of the card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpRow {
    pub keys: String,
    pub description: &'static str,
}

/// The card's sections in order, each with its lines: the bound chords first, then the keys
/// that only act in one place. Unbound shortcuts are left out.
#[must_use]
pub fn sections(keymap: &Keymap) -> Vec<(ShortcutGroup, Vec<HelpRow>)> {
    ShortcutGroup::ALL
        .iter()
        .map(|&group| {
            let chords = Shortcut::ALL
                .iter()
                .filter(|shortcut| shortcut.group() == group)
                .filter_map(|&shortcut| {
                    keymap.label(shortcut).map(|keys| HelpRow {
                        keys,
                        description: shortcut.description(),
                    })
                });
            let context = CONTEXT_KEYS
                .iter()
                .filter(|(in_group, _, _)| *in_group == group)
                .map(|&(_, keys, description)| HelpRow {
                    keys: keys.to_owned(),
                    description,
                });
            (group, chords.chain(context).collect())
        })
        .filter(|(_, rows): &(ShortcutGroup, Vec<HelpRow>)| !rows.is_empty())
        .collect()
}

/// The card's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShortcutsHelpPlugin;

impl Plugin for ShortcutsHelpPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ShortcutsHelpOpen>()
            .add_message::<ToggleShortcutsHelp>()
            .add_systems(
                PreUpdate,
                (keys.run_if(resource_exists::<ButtonInput<KeyCode>>), toggle)
                    .chain()
                    .after(bevy::input::InputSystems),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn keys(
    mut keys: ResMut<ButtonInput<KeyCode>>,
    keymap: Res<Keymap>,
    open: Res<ShortcutsHelpOpen>,
    mut toggles: MessageWriter<ToggleShortcutsHelp>,
) {
    if keymap.just_pressed(Shortcut::ShortcutsHelp, &keys)
        || (open.0 && keys.clear_just_pressed(KeyCode::Escape))
    {
        toggles.write(ToggleShortcutsHelp);
    }
}

fn toggle(mut toggles: MessageReader<ToggleShortcutsHelp>, mut open: ResMut<ShortcutsHelpOpen>) {
    // Two asks in a frame would cancel out; one press is one toggle.
    if toggles.read().count() > 0 {
        open.0 = !open.0;
        tracing::debug!(open = open.0, "shortcuts help");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::keymap::{Chord, ModifierStyle};

    #[test]
    fn the_card_lists_each_group_with_its_chords_then_its_context_keys() {
        let keymap = Keymap::with_style(ModifierStyle::Pc);
        let sections = sections(&keymap);
        let groups: Vec<ShortcutGroup> = sections.iter().map(|(group, _)| *group).collect();
        assert_eq!(groups, ShortcutGroup::ALL.to_vec());
        let navigation = sections.first().map(|(_, rows)| rows.as_slice());
        assert_eq!(
            navigation.and_then(<[HelpRow]>::first),
            Some(&HelpRow {
                keys: "Ctrl+K".to_owned(),
                description: "Find a room"
            })
        );
        assert_eq!(
            navigation
                .and_then(<[HelpRow]>::last)
                .map(|row| row.description),
            Some("Close a card")
        );
        let listed: usize = sections.iter().map(|(_, rows)| rows.len()).sum();
        assert_eq!(listed, Shortcut::ALL.len() + CONTEXT_KEYS.len());
    }

    #[test]
    fn a_rebound_shortcut_shows_its_new_chord_and_an_unbound_one_is_left_out() {
        let mut keymap = Keymap::with_style(ModifierStyle::Pc);
        keymap
            .rebind(Shortcut::QuickSwitcher, Some(Chord::ctrl(KeyCode::KeyP)))
            .ok();
        keymap.rebind(Shortcut::SignOut, None).ok();
        let rows: Vec<HelpRow> = sections(&keymap)
            .into_iter()
            .flat_map(|(_, rows)| rows)
            .collect();
        assert!(rows.contains(&HelpRow {
            keys: "Ctrl+P".to_owned(),
            description: "Find a room"
        }));
        assert!(!rows.iter().any(|row| row.description == "Sign out"));
    }
}
