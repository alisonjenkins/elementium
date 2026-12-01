//! The app's keyboard shortcuts, in one table.
//!
//! Every app-wide chord lives in [`Keymap`], keyed by a [`Shortcut`]. The systems that act on a
//! shortcut ask the keymap whether it was pressed ([`Keymap::just_pressed`]) instead of testing
//! keys themselves, so a chord is changed in one place, the help card ([`shortcuts_help`])
//! always shows what is really bound, and the settings screen can rebind one
//! ([`Keymap::rebind`]) without touching the systems.
//!
//! The defaults follow what Discord, Slack and Element share: Ctrl+K finds a room, Alt+Up and
//! Alt+Down move between rooms, Alt+Shift+Up and Alt+Shift+Down jump to unread rooms, Ctrl+/
//! lists the shortcuts, and Ctrl+Shift+M mutes. Where those apps disagree or have nothing, the
//! choice avoids the chords a browser keeps for itself (Ctrl+Shift+I, J, C, N, T, W, Q), since
//! the browser build gets the same table.
//!
//! "Ctrl" is the platform's command key: Control on Linux, Windows and the BSDs, Command on
//! macOS ([`ModifierStyle`], chosen in [`crate::platform::modifier_style`]). Alt is Option on
//! macOS. A chord matches only with exactly its modifiers held, so Ctrl+K is not also
//! Ctrl+Shift+K.
//!
//! Keys that only mean something in one place (Enter sends, Escape closes a card, the arrows
//! in a list) stay with their panel; [`CONTEXT_KEYS`] lists them for the help card.

pub mod shortcuts_help;

use bevy::prelude::*;

/// Which key the "Ctrl" of a chord is, and how chords are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ModifierStyle {
    /// Control, written "Ctrl+Shift+K".
    #[default]
    Pc,
    /// Command, written "⌘⇧K", with Alt shown as Option (⌥).
    Mac,
}

impl ModifierStyle {
    /// The keys that count as the chord's "Ctrl".
    #[must_use]
    pub const fn primary_keys(self) -> [KeyCode; 2] {
        match self {
            Self::Pc => [KeyCode::ControlLeft, KeyCode::ControlRight],
            Self::Mac => [KeyCode::SuperLeft, KeyCode::SuperRight],
        }
    }

    /// The other command-like keys, which must be up for a chord to match.
    #[must_use]
    pub const fn other_keys(self) -> [KeyCode; 2] {
        match self {
            Self::Pc => [KeyCode::SuperLeft, KeyCode::SuperRight],
            Self::Mac => [KeyCode::ControlLeft, KeyCode::ControlRight],
        }
    }
}

/// One key with the modifiers that must be held with it, and no others.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Chord {
    pub key: KeyCode,
    /// Ctrl, or Command on macOS.
    pub primary: bool,
    /// Alt, or Option on macOS.
    pub alt: bool,
    pub shift: bool,
}

impl Chord {
    /// The key on its own.
    #[must_use]
    pub const fn key(key: KeyCode) -> Self {
        Self {
            key,
            primary: false,
            alt: false,
            shift: false,
        }
    }

    /// Ctrl and the key.
    #[must_use]
    pub const fn ctrl(key: KeyCode) -> Self {
        Self::key(key).with_ctrl()
    }

    /// Ctrl, Shift and the key.
    #[must_use]
    pub const fn ctrl_shift(key: KeyCode) -> Self {
        Self::key(key).with_ctrl().with_shift()
    }

    /// Alt and the key.
    #[must_use]
    pub const fn alt(key: KeyCode) -> Self {
        Self::key(key).with_alt()
    }

    #[must_use]
    pub const fn with_ctrl(mut self) -> Self {
        self.primary = true;
        self
    }

    #[must_use]
    pub const fn with_alt(mut self) -> Self {
        self.alt = true;
        self
    }

    #[must_use]
    pub const fn with_shift(mut self) -> Self {
        self.shift = true;
        self
    }

    /// Whether the key went down this frame with exactly this chord's modifiers held.
    #[must_use]
    pub fn just_pressed(self, keys: &ButtonInput<KeyCode>, style: ModifierStyle) -> bool {
        keys.just_pressed(self.key)
            && keys.any_pressed(style.primary_keys()) == self.primary
            && !keys.any_pressed(style.other_keys())
            && keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]) == self.alt
            && keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) == self.shift
    }

    /// The chord as the user reads it: "Ctrl+Shift+M", or "⌘⇧M" on macOS.
    #[must_use]
    pub fn label(self, style: ModifierStyle) -> String {
        let key = key_name(self.key);
        match style {
            ModifierStyle::Pc => {
                let mut parts: Vec<&str> = Vec::with_capacity(4);
                if self.primary {
                    parts.push("Ctrl");
                }
                if self.alt {
                    parts.push("Alt");
                }
                if self.shift {
                    parts.push("Shift");
                }
                parts.push(&key);
                parts.join("+")
            }
            // Apple's order: Option, Shift, Command.
            ModifierStyle::Mac => {
                let mut label = String::new();
                if self.alt {
                    label.push('\u{2325}');
                }
                if self.shift {
                    label.push('\u{21e7}');
                }
                if self.primary {
                    label.push('\u{2318}');
                }
                label.push_str(&key);
                label
            }
        }
    }
}

/// How a key is written on the keycap.
#[must_use]
pub fn key_name(key: KeyCode) -> String {
    let named = match key {
        KeyCode::ArrowUp => "\u{2191}",
        KeyCode::ArrowDown => "\u{2193}",
        KeyCode::ArrowLeft => "\u{2190}",
        KeyCode::ArrowRight => "\u{2192}",
        KeyCode::Slash => "/",
        KeyCode::Period => ".",
        KeyCode::Comma => ",",
        KeyCode::Equal => "=",
        KeyCode::Minus => "-",
        KeyCode::Escape => "Esc",
        KeyCode::Enter => "Enter",
        KeyCode::Space => "Space",
        KeyCode::Tab => "Tab",
        KeyCode::F11 => "F11",
        _ => "",
    };
    if !named.is_empty() {
        return named.to_owned();
    }
    let debug = format!("{key:?}");
    debug
        .strip_prefix("Key")
        .or_else(|| debug.strip_prefix("Digit"))
        .unwrap_or(&debug)
        .to_owned()
}

/// What the help card files a shortcut under.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShortcutGroup {
    Navigation,
    Messages,
    Calls,
    Window,
    Account,
}

impl ShortcutGroup {
    pub const ALL: [Self; 5] = [
        Self::Navigation,
        Self::Messages,
        Self::Calls,
        Self::Window,
        Self::Account,
    ];

    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Navigation => "Navigation",
            Self::Messages => "Messages",
            Self::Calls => "Calls",
            Self::Window => "Window",
            Self::Account => "Account",
        }
    }
}

/// Something the user can do from anywhere in the app with a chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shortcut {
    QuickSwitcher,
    PreviousRoom,
    NextRoom,
    PreviousUnreadRoom,
    NextUnreadRoom,
    ShortcutsHelp,
    OpenSettings,
    StartChat,
    CreateRoom,
    Upload,
    ToggleMicrophone,
    ToggleCamera,
    ToggleScreenShare,
    /// Shares what OBS streams (spec 012), or stops.
    ToggleObsShare,
    ToggleShareAudio,
    FollowActiveTab,
    /// Joins the open room's call, goes back to the call from another room, or leaves it.
    JoinOrLeaveCall,
    DevicePicker,
    ToggleRoomList,
    /// Shows or folds the chat while a screen is watched.
    ToggleWatchChat,
    VerifyDevice,
    Recovery,
    SignOut,
    SaveDiagnostics,
}

impl Shortcut {
    pub const ALL: [Self; 24] = [
        Self::QuickSwitcher,
        Self::PreviousRoom,
        Self::NextRoom,
        Self::PreviousUnreadRoom,
        Self::NextUnreadRoom,
        Self::ShortcutsHelp,
        Self::OpenSettings,
        Self::StartChat,
        Self::CreateRoom,
        Self::Upload,
        Self::ToggleMicrophone,
        Self::ToggleCamera,
        Self::ToggleScreenShare,
        Self::ToggleObsShare,
        Self::ToggleShareAudio,
        Self::FollowActiveTab,
        Self::JoinOrLeaveCall,
        Self::DevicePicker,
        Self::ToggleRoomList,
        Self::ToggleWatchChat,
        Self::VerifyDevice,
        Self::Recovery,
        Self::SignOut,
        Self::SaveDiagnostics,
    ];

    /// The chord it has until the user changes it.
    #[must_use]
    pub const fn default_chord(self) -> Chord {
        use KeyCode::{
            ArrowDown, ArrowUp, Comma, KeyA, KeyB, KeyD, KeyE, KeyF, KeyG, KeyH, KeyK, KeyM, KeyN,
            KeyO, KeyR, KeyU, KeyV, Period, Slash,
        };
        match self {
            // Discord, Slack and Element.
            Self::QuickSwitcher => Chord::ctrl(KeyK),
            Self::PreviousRoom => Chord::alt(ArrowUp),
            Self::NextRoom => Chord::alt(ArrowDown),
            Self::PreviousUnreadRoom => Chord::alt(ArrowUp).with_shift(),
            Self::NextUnreadRoom => Chord::alt(ArrowDown).with_shift(),
            Self::ShortcutsHelp => Chord::ctrl(Slash),
            // Slack, Discord and Element.
            Self::OpenSettings => Chord::ctrl(Comma),
            // Slack's "direct messages".
            Self::StartChat => Chord::ctrl_shift(KeyK),
            // Discord's "create or join a server".
            Self::CreateRoom => Chord::ctrl_shift(KeyN),
            // Discord.
            Self::Upload => Chord::ctrl_shift(KeyU),
            // Discord and Teams.
            Self::ToggleMicrophone => Chord::ctrl_shift(KeyM),
            // Teams. Ctrl+Shift+C is the browser's element picker.
            Self::ToggleCamera => Chord::ctrl_shift(KeyO),
            // Teams.
            Self::ToggleScreenShare => Chord::ctrl_shift(KeyE),
            // Screen share's key with Alt: the other share. Ctrl+Shift+T is the browser's.
            Self::ToggleObsShare => Chord::ctrl_shift(KeyE).with_alt(),
            Self::ToggleShareAudio => Chord::ctrl_shift(KeyA),
            Self::FollowActiveTab => Chord::ctrl_shift(KeyF),
            // Slack's huddle key, and Teams' hang up.
            Self::JoinOrLeaveCall => Chord::ctrl_shift(KeyH),
            Self::DevicePicker => Chord::ctrl_shift(KeyG),
            Self::ToggleRoomList => Chord::ctrl_shift(KeyB),
            // Element's "toggle the right panel".
            Self::ToggleWatchChat => Chord::ctrl(Period),
            // Rare and account-wide: Ctrl+Alt+Shift keeps them clear of everything else, and
            // leaves Ctrl+Shift+D free for Discord's deafen.
            Self::VerifyDevice => Chord::ctrl_shift(KeyV).with_alt(),
            Self::Recovery => Chord::ctrl_shift(KeyR).with_alt(),
            Self::SignOut => Chord::ctrl_shift(KeyO).with_alt(),
            Self::SaveDiagnostics => Chord::ctrl_shift(KeyD).with_alt(),
        }
    }

    /// What the help card calls it.
    #[must_use]
    pub const fn description(self) -> &'static str {
        match self {
            Self::QuickSwitcher => "Find a room",
            Self::PreviousRoom => "Previous room",
            Self::NextRoom => "Next room",
            Self::PreviousUnreadRoom => "Previous unread room",
            Self::NextUnreadRoom => "Next unread room",
            Self::ShortcutsHelp => "Keyboard shortcuts",
            Self::OpenSettings => "Settings",
            Self::StartChat => "Start a chat",
            Self::CreateRoom => "Create a room",
            Self::Upload => "Upload a file",
            Self::ToggleMicrophone => "Mute or unmute",
            Self::ToggleCamera => "Camera on or off",
            Self::ToggleScreenShare => "Share your screen, or stop",
            Self::ToggleObsShare => "Share from OBS, or stop",
            Self::ToggleShareAudio => "Share audio on or off",
            Self::FollowActiveTab => "Follow the active tab",
            Self::JoinOrLeaveCall => "Join, return to, or leave the call",
            Self::DevicePicker => "Choose microphone and camera",
            Self::ToggleRoomList => "Show or hide the room list",
            Self::ToggleWatchChat => "Show or fold the chat while watching",
            Self::VerifyDevice => "Verify this device",
            Self::Recovery => "Recovery key",
            Self::SignOut => "Sign out",
            Self::SaveDiagnostics => "Save diagnostics",
        }
    }

    #[must_use]
    pub const fn group(self) -> ShortcutGroup {
        match self {
            Self::QuickSwitcher
            | Self::PreviousRoom
            | Self::NextRoom
            | Self::PreviousUnreadRoom
            | Self::NextUnreadRoom
            | Self::ShortcutsHelp
            | Self::OpenSettings
            | Self::StartChat
            | Self::CreateRoom => ShortcutGroup::Navigation,
            Self::Upload => ShortcutGroup::Messages,
            Self::ToggleMicrophone
            | Self::ToggleCamera
            | Self::ToggleScreenShare
            | Self::ToggleObsShare
            | Self::ToggleShareAudio
            | Self::FollowActiveTab
            | Self::JoinOrLeaveCall
            | Self::DevicePicker => ShortcutGroup::Calls,
            Self::ToggleRoomList | Self::ToggleWatchChat => ShortcutGroup::Window,
            Self::VerifyDevice | Self::Recovery | Self::SignOut | Self::SaveDiagnostics => {
                ShortcutGroup::Account
            }
        }
    }
}

/// Keys that only act in one place, listed on the help card beside the chords.
pub const CONTEXT_KEYS: [(ShortcutGroup, &str, &str); 11] = [
    (ShortcutGroup::Messages, "Enter", "Send"),
    (ShortcutGroup::Messages, "Shift+Enter", "New line"),
    (
        ShortcutGroup::Messages,
        "\u{2191}",
        "Edit your last message (empty composer)",
    ),
    (ShortcutGroup::Messages, "Esc", "Cancel a reply or edit"),
    (
        ShortcutGroup::Messages,
        "Ctrl+V",
        "Paste a picture (Esc removes it)",
    ),
    (ShortcutGroup::Messages, "@", "Mention someone"),
    (
        ShortcutGroup::Navigation,
        "Tab / Shift+Tab",
        "Move between panels",
    ),
    (ShortcutGroup::Navigation, "Esc", "Close a card"),
    (ShortcutGroup::Window, "F11", "Full screen while watching"),
    (
        ShortcutGroup::Window,
        "Ctrl+= / Ctrl+- / Ctrl+0",
        "Zoom a share or picture",
    ),
    (ShortcutGroup::Window, "Ctrl+C", "Copy the selected text"),
];

/// Two shortcuts given the same chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Conflict {
    pub chord: Chord,
    pub taken_by: Shortcut,
}

/// The chords in force. Read it to test a shortcut; the settings screen changes it.
#[derive(Resource, Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    pub style: ModifierStyle,
    /// One entry per [`Shortcut::ALL`], in that order; `None` is unbound.
    bindings: Vec<(Shortcut, Option<Chord>)>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::with_style(crate::platform::modifier_style())
    }
}

impl Keymap {
    /// The default chords, written and matched for `style`.
    #[must_use]
    pub fn with_style(style: ModifierStyle) -> Self {
        Self {
            style,
            bindings: Shortcut::ALL
                .iter()
                .map(|&shortcut| (shortcut, Some(shortcut.default_chord())))
                .collect(),
        }
    }

    /// The chord bound to `shortcut`, if any.
    #[must_use]
    pub fn chord(&self, shortcut: Shortcut) -> Option<Chord> {
        self.bindings
            .iter()
            .find_map(|&(bound, chord)| (bound == shortcut).then_some(chord).flatten())
    }

    /// Whether `shortcut`'s chord went down this frame.
    #[must_use]
    pub fn just_pressed(&self, shortcut: Shortcut, keys: &ButtonInput<KeyCode>) -> bool {
        self.chord(shortcut)
            .is_some_and(|chord| chord.just_pressed(keys, self.style))
    }

    /// `shortcut`'s chord as the user reads it, or `None` while it is unbound.
    #[must_use]
    pub fn label(&self, shortcut: Shortcut) -> Option<String> {
        self.chord(shortcut).map(|chord| chord.label(self.style))
    }

    /// The shortcut bound to `chord`, if any.
    #[must_use]
    pub fn bound_to(&self, chord: Chord) -> Option<Shortcut> {
        self.bindings
            .iter()
            .find_map(|&(shortcut, bound)| (bound == Some(chord)).then_some(shortcut))
    }

    /// Bind `shortcut` to `chord`, or unbind it with `None`. Refused, with no change, when
    /// another shortcut already has the chord.
    ///
    /// # Errors
    ///
    /// [`Conflict`] names the shortcut holding the chord.
    pub fn rebind(&mut self, shortcut: Shortcut, chord: Option<Chord>) -> Result<(), Conflict> {
        if let Some(chord) = chord
            && let Some(taken_by) = self.bound_to(chord).filter(|&other| other != shortcut)
        {
            return Err(Conflict { chord, taken_by });
        }
        for (bound, slot) in &mut self.bindings {
            if *bound == shortcut {
                *slot = chord;
            }
        }
        Ok(())
    }

    /// Every pair of shortcuts sharing a chord. Empty for a usable keymap.
    #[must_use]
    pub fn conflicts(&self) -> Vec<(Shortcut, Shortcut)> {
        let mut found = Vec::new();
        for (index, &(first, chord)) in self.bindings.iter().enumerate() {
            let Some(chord) = chord else { continue };
            for &(second, other) in self.bindings.iter().skip(index.saturating_add(1)) {
                if other == Some(chord) {
                    found.push((first, second));
                }
            }
        }
        found
    }
}

/// Adds the [`Keymap`] and the help card's logic. Panels that read the keymap also
/// `init_resource` it, so each works on its own in a test.
#[derive(Debug, Default, Clone, Copy)]
pub struct KeymapPlugin;

impl Plugin for KeymapPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Keymap>()
            .add_plugins(shortcuts_help::ShortcutsHelpPlugin);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(keys: &[KeyCode]) -> ButtonInput<KeyCode> {
        let mut input = ButtonInput::default();
        for &key in keys {
            input.press(key);
        }
        input
    }

    #[test]
    fn no_two_shortcuts_share_a_default_chord() {
        for style in [ModifierStyle::Pc, ModifierStyle::Mac] {
            assert_eq!(Keymap::with_style(style).conflicts(), vec![]);
        }
    }

    #[test]
    fn every_shortcut_has_a_binding() {
        let keymap = Keymap::with_style(ModifierStyle::Pc);
        for shortcut in Shortcut::ALL {
            assert!(keymap.chord(shortcut).is_some(), "{shortcut:?}");
        }
    }

    #[test]
    fn a_chord_needs_exactly_its_modifiers() {
        let pc = ModifierStyle::Pc;
        let ctrl_k = Chord::ctrl(KeyCode::KeyK);
        assert!(ctrl_k.just_pressed(&held(&[KeyCode::ControlLeft, KeyCode::KeyK]), pc));
        assert!(ctrl_k.just_pressed(&held(&[KeyCode::ControlRight, KeyCode::KeyK]), pc));
        assert!(!ctrl_k.just_pressed(&held(&[KeyCode::KeyK]), pc));
        assert!(!ctrl_k.just_pressed(
            &held(&[KeyCode::ControlLeft, KeyCode::ShiftLeft, KeyCode::KeyK]),
            pc
        ));
        assert!(!ctrl_k.just_pressed(
            &held(&[KeyCode::ControlLeft, KeyCode::AltLeft, KeyCode::KeyK]),
            pc
        ));
        assert!(!ctrl_k.just_pressed(
            &held(&[KeyCode::ControlLeft, KeyCode::SuperLeft, KeyCode::KeyK]),
            pc
        ));
        let alt_up = Chord::alt(KeyCode::ArrowUp);
        assert!(alt_up.just_pressed(&held(&[KeyCode::AltLeft, KeyCode::ArrowUp]), pc));
        assert!(!alt_up.just_pressed(
            &held(&[KeyCode::AltLeft, KeyCode::ShiftLeft, KeyCode::ArrowUp]),
            pc
        ));
    }

    #[test]
    fn a_held_chord_fires_once() {
        let mut keys = held(&[KeyCode::ControlLeft, KeyCode::KeyK]);
        keys.clear();
        assert!(!Chord::ctrl(KeyCode::KeyK).just_pressed(&keys, ModifierStyle::Pc));
    }

    #[test]
    fn on_macos_ctrl_is_command() {
        let mac = ModifierStyle::Mac;
        let ctrl_k = Chord::ctrl(KeyCode::KeyK);
        assert!(ctrl_k.just_pressed(&held(&[KeyCode::SuperLeft, KeyCode::KeyK]), mac));
        assert!(!ctrl_k.just_pressed(&held(&[KeyCode::ControlLeft, KeyCode::KeyK]), mac));
        assert!(!ctrl_k.just_pressed(
            &held(&[KeyCode::SuperLeft, KeyCode::ControlLeft, KeyCode::KeyK]),
            mac
        ));
    }

    #[test]
    fn labels_read_the_way_each_platform_writes_them() {
        let mute = Chord::ctrl_shift(KeyCode::KeyM);
        assert_eq!(mute.label(ModifierStyle::Pc), "Ctrl+Shift+M");
        assert_eq!(mute.label(ModifierStyle::Mac), "\u{21e7}\u{2318}M");
        let unread = Chord::alt(KeyCode::ArrowDown).with_shift();
        assert_eq!(unread.label(ModifierStyle::Pc), "Alt+Shift+\u{2193}");
        assert_eq!(unread.label(ModifierStyle::Mac), "\u{2325}\u{21e7}\u{2193}");
        assert_eq!(
            Chord::ctrl(KeyCode::Slash).label(ModifierStyle::Pc),
            "Ctrl+/"
        );
        assert_eq!(Chord::key(KeyCode::F11).label(ModifierStyle::Pc), "F11");
        assert_eq!(
            Chord::ctrl(KeyCode::Digit0).label(ModifierStyle::Pc),
            "Ctrl+0"
        );
    }

    #[test]
    fn the_defaults_follow_the_common_chat_app_keys() {
        let keymap = Keymap::with_style(ModifierStyle::Pc);
        let label = |shortcut| keymap.label(shortcut).unwrap_or_default();
        assert_eq!(label(Shortcut::QuickSwitcher), "Ctrl+K");
        assert_eq!(label(Shortcut::PreviousRoom), "Alt+\u{2191}");
        assert_eq!(label(Shortcut::NextRoom), "Alt+\u{2193}");
        assert_eq!(label(Shortcut::PreviousUnreadRoom), "Alt+Shift+\u{2191}");
        assert_eq!(label(Shortcut::NextUnreadRoom), "Alt+Shift+\u{2193}");
        assert_eq!(label(Shortcut::ShortcutsHelp), "Ctrl+/");
        assert_eq!(label(Shortcut::ToggleMicrophone), "Ctrl+Shift+M");
        assert_eq!(label(Shortcut::Upload), "Ctrl+Shift+U");
    }

    #[test]
    fn the_defaults_leave_the_browsers_own_chords_alone() {
        let keymap = Keymap::with_style(ModifierStyle::Pc);
        for key in [
            KeyCode::KeyI,
            KeyCode::KeyJ,
            KeyCode::KeyC,
            KeyCode::KeyT,
            KeyCode::KeyW,
            KeyCode::KeyQ,
        ] {
            assert_eq!(keymap.bound_to(Chord::ctrl_shift(key)), None, "{key:?}");
        }
        for key in [KeyCode::KeyN, KeyCode::KeyT, KeyCode::KeyW] {
            assert_eq!(keymap.bound_to(Chord::ctrl(key)), None, "{key:?}");
        }
    }

    #[test]
    fn rebinding_refuses_a_chord_already_taken() {
        let mut keymap = Keymap::with_style(ModifierStyle::Pc);
        let taken = Chord::ctrl(KeyCode::KeyK);
        assert_eq!(
            keymap.rebind(Shortcut::SignOut, Some(taken)),
            Err(Conflict {
                chord: taken,
                taken_by: Shortcut::QuickSwitcher
            })
        );
        assert_eq!(
            keymap.chord(Shortcut::SignOut),
            Some(Shortcut::SignOut.default_chord())
        );
        let free = Chord::ctrl(KeyCode::KeyL);
        assert_eq!(keymap.rebind(Shortcut::SignOut, Some(free)), Ok(()));
        assert_eq!(keymap.bound_to(free), Some(Shortcut::SignOut));
        // Binding a shortcut to the chord it already has is fine.
        assert_eq!(keymap.rebind(Shortcut::SignOut, Some(free)), Ok(()));
        assert_eq!(keymap.rebind(Shortcut::SignOut, None), Ok(()));
        assert_eq!(keymap.label(Shortcut::SignOut), None);
        let mut keys = held(&[KeyCode::ControlLeft, KeyCode::AltLeft, KeyCode::ShiftLeft]);
        keys.press(KeyCode::KeyO);
        assert!(!keymap.just_pressed(Shortcut::SignOut, &keys));
    }

    #[test]
    fn every_shortcut_is_listed_once_and_grouped() {
        let seen: std::collections::HashSet<Shortcut> = Shortcut::ALL.into_iter().collect();
        assert_eq!(seen.len(), Shortcut::ALL.len());
        for shortcut in Shortcut::ALL {
            assert!(ShortcutGroup::ALL.contains(&shortcut.group()));
            assert_ne!(shortcut.description(), "");
        }
    }
}
