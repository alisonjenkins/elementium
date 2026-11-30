//! The menu a right-click on someone's call tile opens: mute them for me, their volume, their
//! screen's volume, and watching their screen.
//!
//! [`TileMenu`] says whose menu is open and where. [`menu_model`] is what it shows, from the
//! remote playback state; the controls send [`CallControlRequest`]s like the participant list.
//! "Mute for me" sets their volume to zero and remembers the volume it replaced in
//! [`MutedForMe`], so unmuting puts it back. Escape closes the menu, then lets go of the focused
//! tile, then stops watching screens. The view is part of the tile chrome
//! ([`super::stage_chrome`]).

use std::collections::HashMap;

use bevy::prelude::*;

use crate::call::controls::CallControlRequest;
use crate::call::remote::{FULL_VOLUME_PERCENT, MAX_VOLUME_PERCENT, RemoteMedia};
use crate::call::stage::StageFocus;

/// How many steps a volume bar has, each [`MAX_VOLUME_PERCENT`] over this.
pub const VOLUME_STEPS: u16 = 8;

/// The open menu: whose it is and where, in the stage image's pixels from the top left.
#[derive(Resource, Debug, Default, Clone, PartialEq)]
pub struct TileMenu {
    pub open: Option<OpenMenu>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenMenu {
    pub user: String,
    pub at: Vec2,
}

/// The volume each person had before this user muted them, by user id.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct MutedForMe(pub HashMap<String, u16>);

/// What a tile's menu shows for one person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuModel {
    pub muted: bool,
    pub volume: u16,
    /// Their screen's volume, while they share one.
    pub share_volume: Option<u16>,
    /// "Watch screen" or "Hide screen", while they share one.
    pub watch: Option<&'static str>,
}

/// What the menu for `user` shows now.
#[must_use]
pub fn menu_model(remote: &RemoteMedia, muted: &MutedForMe, user: &str) -> MenuModel {
    let sharing = remote.is_sharing(user);
    MenuModel {
        muted: muted.0.contains_key(user),
        volume: remote.volume(user),
        share_volume: sharing.then(|| remote.share_volume(user)),
        watch: sharing.then(|| {
            if remote.is_watching(user) {
                "Hide screen"
            } else {
                "Watch screen"
            }
        }),
    }
}

/// The request "Mute for me" sends for `user`, updating `muted` to match. Muting remembers the
/// volume it replaces; unmuting restores it, or full volume if it was zero.
pub fn toggle_mute(remote: &RemoteMedia, muted: &mut MutedForMe, user: &str) -> CallControlRequest {
    let percent = match muted.0.remove(user) {
        Some(before) if before > 0 => before,
        Some(_) => FULL_VOLUME_PERCENT,
        None => {
            muted.0.insert(user.to_owned(), remote.volume(user));
            0
        }
    };
    CallControlRequest::SetVolume {
        user_id: user.to_owned(),
        percent,
    }
}

/// The volume step `step` of a bar (0 is the first) stands for: the top of that step.
#[must_use]
pub fn step_percent(step: u16) -> u16 {
    step.saturating_add(1)
        .min(VOLUME_STEPS)
        .saturating_mul(MAX_VOLUME_PERCENT / VOLUME_STEPS)
}

/// How many of a bar's steps are lit for `percent`.
#[must_use]
pub fn lit_steps(percent: u16) -> u16 {
    (percent / (MAX_VOLUME_PERCENT / VOLUME_STEPS)).min(VOLUME_STEPS)
}

/// Where the menu goes for a right-click at `at`: there, moved in so all of `size` stays on an
/// image of `bounds`.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn clamp_menu(at: Vec2, size: Vec2, bounds: Vec2) -> Vec2 {
    at.min(bounds - size).max(Vec2::ZERO)
}

/// The tile menu's state. The view is the tile chrome's.
#[derive(Debug, Default, Clone, Copy)]
pub struct TileMenuPlugin;

impl Plugin for TileMenuPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<TileMenu>()
            .init_resource::<MutedForMe>()
            .init_resource::<StageFocus>()
            .add_message::<CallControlRequest>()
            .add_systems(
                Update,
                close_with_escape.run_if(resource_exists::<ButtonInput<KeyCode>>),
            );
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_with_escape(
    keys: Res<ButtonInput<KeyCode>>,
    mut menu: ResMut<TileMenu>,
    mut focus: ResMut<StageFocus>,
    remote: Option<Res<RemoteMedia>>,
    mut requests: MessageWriter<CallControlRequest>,
) {
    if !keys.just_pressed(KeyCode::Escape) {
        return;
    }
    // One step back at a time: the menu first, then the focused tile, then the screens being
    // watched, which otherwise hold the stage with no way back to the call.
    if menu.open.is_some() {
        menu.open = None;
    } else if focus.0.is_some() {
        focus.0 = None;
    } else if let Some(remote) = remote {
        for user_id in &remote.watching {
            requests.write(CallControlRequest::WatchShare {
                user_id: user_id.clone(),
                watched: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sharing(user: &str, watched: bool) -> RemoteMedia {
        RemoteMedia {
            sharing: vec![user.to_owned()],
            watching: if watched {
                vec![user.to_owned()]
            } else {
                Vec::new()
            },
            ..RemoteMedia::default()
        }
    }

    #[test]
    fn the_menu_offers_screen_controls_only_while_they_share() {
        let quiet = menu_model(&RemoteMedia::default(), &MutedForMe::default(), "@a:x");
        assert_eq!(quiet.share_volume, None);
        assert_eq!(quiet.watch, None);
        assert_eq!(quiet.volume, FULL_VOLUME_PERCENT);
        assert!(!quiet.muted);

        let shown = menu_model(&sharing("@a:x", false), &MutedForMe::default(), "@a:x");
        assert_eq!(shown.share_volume, Some(FULL_VOLUME_PERCENT));
        assert_eq!(shown.watch, Some("Watch screen"));
        assert_eq!(
            menu_model(&sharing("@a:x", true), &MutedForMe::default(), "@a:x").watch,
            Some("Hide screen")
        );
    }

    #[test]
    fn muting_for_me_remembers_the_volume_and_unmuting_puts_it_back() {
        let remote = RemoteMedia::default();
        let mut muted = MutedForMe::default();
        assert_eq!(
            toggle_mute(&remote, &mut muted, "@a:x"),
            CallControlRequest::SetVolume {
                user_id: "@a:x".to_owned(),
                percent: 0
            }
        );
        assert!(menu_model(&remote, &muted, "@a:x").muted);
        assert_eq!(
            toggle_mute(&remote, &mut muted, "@a:x"),
            CallControlRequest::SetVolume {
                user_id: "@a:x".to_owned(),
                percent: FULL_VOLUME_PERCENT
            }
        );
        assert!(muted.0.is_empty());
    }

    #[test]
    fn unmuting_someone_muted_at_zero_brings_them_back_at_full() {
        let mut muted = MutedForMe(HashMap::from([("@a:x".to_owned(), 0)]));
        assert_eq!(
            toggle_mute(&RemoteMedia::default(), &mut muted, "@a:x"),
            CallControlRequest::SetVolume {
                user_id: "@a:x".to_owned(),
                percent: FULL_VOLUME_PERCENT
            }
        );
    }

    #[test]
    fn a_volume_bar_steps_up_to_the_maximum() {
        assert_eq!(step_percent(0), MAX_VOLUME_PERCENT / VOLUME_STEPS);
        assert_eq!(step_percent(VOLUME_STEPS - 1), MAX_VOLUME_PERCENT);
        assert_eq!(step_percent(VOLUME_STEPS + 3), MAX_VOLUME_PERCENT);
        assert_eq!(lit_steps(FULL_VOLUME_PERCENT), VOLUME_STEPS / 2);
        assert_eq!(lit_steps(0), 0);
        assert_eq!(lit_steps(MAX_VOLUME_PERCENT), VOLUME_STEPS);
        assert_eq!(lit_steps(step_percent(2)), 3);
    }

    #[test]
    fn a_menu_near_an_edge_moves_in_to_stay_whole() {
        let bounds = Vec2::new(1000.0, 600.0);
        let size = Vec2::new(300.0, 200.0);
        assert_eq!(
            clamp_menu(Vec2::new(10.0, 20.0), size, bounds),
            Vec2::new(10.0, 20.0)
        );
        assert_eq!(
            clamp_menu(Vec2::new(900.0, 550.0), size, bounds),
            Vec2::new(700.0, 400.0)
        );
    }

    #[test]
    fn escape_closes_the_menu_first_then_lets_go_of_the_focused_tile() {
        use crate::call::stage::StageSlot;
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .add_plugins(TileMenuPlugin);
        let slot = StageSlot::Avatar("@a:x".to_owned());
        app.world_mut().resource_mut::<StageFocus>().0 = Some(slot.clone());
        app.world_mut().resource_mut::<TileMenu>().open = Some(OpenMenu {
            user: "@a:x".to_owned(),
            at: Vec2::ZERO,
        });
        let escape = |app: &mut App| {
            let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            keys.release(KeyCode::Escape);
            keys.clear();
            keys.press(KeyCode::Escape);
            app.update();
        };
        escape(&mut app);
        assert!(app.world().resource::<TileMenu>().open.is_none());
        assert_eq!(app.world().resource::<StageFocus>().0, Some(slot));
        escape(&mut app);
        assert_eq!(app.world().resource::<StageFocus>().0, None);
    }

    #[test]
    fn escape_with_nothing_else_to_close_stops_watching_a_screen() {
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .add_plugins(TileMenuPlugin);
        app.insert_resource(sharing("@a:x", true));
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.press(KeyCode::Escape);
        app.update();
        let sent: Vec<_> = app
            .world_mut()
            .resource_mut::<Messages<CallControlRequest>>()
            .drain()
            .collect();
        assert_eq!(
            sent,
            vec![CallControlRequest::WatchShare {
                user_id: "@a:x".to_owned(),
                watched: false,
            }]
        );
    }
}
