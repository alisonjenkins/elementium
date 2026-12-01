//! UI systems. The rebuild-time check (quickstart §2) touches this file.

use bevy::prelude::*;

pub mod attach;
pub mod avatars;
pub mod backdrop;
pub mod call_bar;
pub mod chat_cards;
pub mod chat_fold;
pub mod composer;
pub mod create_room;
pub mod delete;
pub mod device_picker;
pub mod edit;
pub mod emoji_picker;
pub mod files;
pub mod fit;
pub mod focus;
pub mod focus_ring;
pub mod image_viewer;
pub mod invite;
pub mod keymap;
pub mod layout;
pub mod links;
pub mod logo;
pub mod media;
pub mod mentions;
pub mod mic_badge;
pub mod panel;
pub mod quiet_panels;
pub mod panel_pointer;
pub mod panel_sizes;
pub mod participants;
pub mod passphrase;
pub mod paste;
pub mod recovery;
pub mod reply;
pub mod room_list;
pub mod room_switcher;
pub mod save_diagnostics;
pub mod settings;
pub mod share_window;
pub mod share_zoom;
pub mod sign_in;
pub mod sign_out;
pub mod stage_avatars;
pub mod stage_chrome;
pub mod start_dm;
pub mod startup_error;
pub mod style;
pub mod sync_banner;
pub mod text_select;
pub mod tile_menu;
pub mod timeline;
pub mod typing;
pub mod verification;
pub mod watch_idle;
pub mod wheel_scroll;

use crate::client_bridge::{
    ClientBridgePlugin, CreateRoomBridgePlugin, EncryptionBridgePlugin, HistoryBridgePlugin,
    InviteBridgePlugin, ReadReceiptBridgePlugin, StartDmBridgePlugin, TypingBridgePlugin,
};
use attach::AttachPlugin;
use avatars::AvatarsPlugin;
use backdrop::BackdropViewPlugin;
use call_bar::{CallBarPlugin, CallBarViewPlugin};
use composer::ComposerPlugin;
use create_room::{CreateRoomPlugin, CreateRoomViewPlugin};
use delete::{DeletePlugin, DeleteViewPlugin};
use device_picker::{DevicePickerPlugin, DevicePickerViewPlugin};
use edit::EditPlugin;
use emoji_picker::{EmojiPickerPlugin, EmojiPickerViewPlugin};
use files::FilesPlugin;
use fit::FitPlugin;
use focus::FocusPlugin;
use focus_ring::FocusRingViewPlugin;
use image_viewer::{ImageViewerPlugin, ImageViewerViewPlugin};
use invite::InvitePlugin;
use keymap::KeymapPlugin;
use media::MediaPlugin;
use mentions::{MentionsPlugin, MentionsViewPlugin};
use panel_pointer::PanelPointerPlugin;
use passphrase::{PassphrasePlugin, PassphraseViewPlugin};
use recovery::{RecoveryPlugin, RecoveryViewPlugin};
use reply::ReplyPlugin;
use room_list::{RoomListPlugin, RoomListViewPlugin};
use room_switcher::{RoomSwitcherPlugin, RoomSwitcherViewPlugin};
use settings::{SettingsScreenPlugin, SettingsViewPlugin};
use sign_in::{SignInPlugin, SignInViewPlugin};
use sign_out::{SignOutPlugin, SignOutViewPlugin};
use stage_avatars::StageAvatarsViewPlugin;
use mic_badge::MicBadgePlugin;
use stage_chrome::StageChromeViewPlugin;
use start_dm::{StartDmPlugin, StartDmViewPlugin};
use sync_banner::{SyncBannerPlugin, SyncBannerViewPlugin};
use timeline::{TimelineLogicPlugin, TimelineViewPlugin};
use typing::TypingPlugin;
use verification::{VerificationPlugin, VerificationViewPlugin};

/// The chat screens' logic: the client bridge, the focus model, the sign-in form, the room
/// list, the timeline and the composer, with no rendering.
///
/// Headless tests add this; it needs a `ClientHandle` and the `RuntimePlugin`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ChatLogicPlugin;

impl Plugin for ChatLogicPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            ClientBridgePlugin,
            FocusPlugin,
            PassphrasePlugin,
            SignInPlugin,
            RoomListPlugin,
            TimelineLogicPlugin,
            ComposerPlugin,
            EncryptionBridgePlugin,
            CreateRoomBridgePlugin,
            HistoryBridgePlugin,
            CreateRoomPlugin,
            VerificationPlugin,
            RecoveryPlugin,
            CallBarPlugin,
            (
                InviteBridgePlugin,
                InvitePlugin,
                StartDmBridgePlugin,
                StartDmPlugin,
                RoomSwitcherPlugin,
                DevicePickerPlugin,
                SignOutPlugin,
                SyncBannerPlugin,
                ReplyPlugin,
                EditPlugin,
                MediaPlugin,
                DeletePlugin,
                EmojiPickerPlugin,
                (
                    FilesPlugin,
                    AttachPlugin,
                    paste::PastePlugin,
                    AvatarsPlugin,
                    ImageViewerPlugin,
                    links::LinksPlugin,
                    KeymapPlugin,
                ),
                (
                    TypingBridgePlugin,
                    TypingPlugin,
                    ReadReceiptBridgePlugin,
                    MentionsPlugin,
                    (
                        SettingsScreenPlugin,
                        crate::settings::sections::SettingsSectionsPlugin,
                    ),
                ),
            ),
        ));
    }
}

/// The chat screens' views on texture-backed panels. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct ChatViewPlugin;

impl Plugin for ChatViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((
            FocusRingViewPlugin,
            BackdropViewPlugin,
            FitPlugin,
            SignInViewPlugin,
            PassphraseViewPlugin,
            RoomListViewPlugin,
            TimelineViewPlugin,
            VerificationViewPlugin,
            RecoveryViewPlugin,
            CreateRoomViewPlugin,
            (
                StartDmViewPlugin,
                RoomSwitcherViewPlugin,
                DevicePickerViewPlugin,
                SignOutViewPlugin,
                SyncBannerViewPlugin,
                DeleteViewPlugin,
                EmojiPickerViewPlugin,
                ImageViewerViewPlugin,
                MentionsViewPlugin,
                keymap::shortcuts_help::ShortcutsHelpViewPlugin,
                SettingsViewPlugin,
            ),
            CallBarViewPlugin,
            (
                StageAvatarsViewPlugin,
                StageChromeViewPlugin,
                MicBadgePlugin,
                watch_idle::WatchCalmPlugin,
                share_zoom::ShareZoomPlugin,
                chat_fold::ChatFoldPlugin,
                share_window::ShareWindowPlugin,
                chat_cards::ChatCardsPlugin,
                panel_sizes::PanelSizesPlugin,
                text_select::TextSelectPlugin,
                paste::PasteViewPlugin,
            ),
            PanelPointerPlugin,
        ));
    }
}

/// An opaque panel's fill.
pub const BACKGROUND: Color = Color::srgb(0.08, 0.08, 0.12);

/// Window clear colour: deep navy, so the backdrop's light reads as glowing in the dark.
pub const SCENE_BACKGROUND: Color = Color::srgb(0.01, 0.015, 0.05);

/// Registers the UI systems.
pub fn plugin(app: &mut App) {
    app.insert_resource(ClearColor(SCENE_BACKGROUND)).add_systems(
        PostUpdate,
        (
            panel::wake_shown_panels.before(bevy::camera::CameraUpdateSystems),
            panel::sleep_hidden_panels
                .after(bevy::camera::visibility::VisibilitySystems::VisibilityPropagate),
        ),
    )
    // Last, so it sees every change this frame made before the render world extracts it.
    .add_systems(Last, quiet_panels::draw_changed_panels);
}
