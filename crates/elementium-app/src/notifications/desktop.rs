//! Shows each [`ShowNotification`] through the desktop's notification service. On Linux and
//! the BSDs a click opens the room and raises the window.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};

use bevy::prelude::*;
use bevy::window::{PrimaryWindow, Window};

use super::ShowNotification;
use crate::client_bridge::OpenRoomRequested;

/// The name the notification service shows as the sender.
const APP_NAME: &str = "Photon";

/// How long a notification stays up before the service closes it.
const SHOWN_FOR_MS: u32 = 10_000;

/// Each notification waiting for a click holds a thread until it is clicked or closed. Past
/// this many, new ones are shown without waiting, so a service that never reports a close
/// cannot pile threads up.
const MAX_WAITING: usize = 8;

static WAITING: AtomicUsize = AtomicUsize::new(0);

/// Room ids from clicked notifications, sent from the waiting threads.
#[derive(Resource)]
struct Clicks {
    sender: Sender<String>,
    receiver: Mutex<Receiver<String>>,
}

/// Shows notifications on the desktop. Needs the window plugins for the raise on click.
#[derive(Debug, Default, Clone, Copy)]
pub struct DesktopNotificationsPlugin;

impl Plugin for DesktopNotificationsPlugin {
    fn build(&self, app: &mut App) {
        let (sender, receiver) = channel();
        app.insert_resource(Clicks {
            sender,
            receiver: Mutex::new(receiver),
        })
        .add_systems(Update, (deliver, open_clicked));
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn deliver(mut shows: MessageReader<ShowNotification>, clicks: Res<Clicks>) {
    for show in shows.read() {
        let show = show.clone();
        let sender = clicks.sender.clone();
        let spawned = std::thread::Builder::new()
            .name("notification".to_owned())
            .spawn(move || show_and_wait(&show, &sender));
        if let Err(error) = spawned {
            tracing::warn!(%error, "could not start the notification thread");
        }
    }
}

fn show_and_wait(show: &ShowNotification, clicks: &Sender<String>) {
    let mut notification = notify_rust::Notification::new();
    notification
        .appname(APP_NAME)
        .summary(&show.title)
        .body(&show.body)
        .timeout(notify_rust::Timeout::Milliseconds(SHOWN_FOR_MS));
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        notification.action("default", "Open");
        let handle = match notification.show() {
            Ok(handle) => handle,
            Err(error) => {
                tracing::warn!(%error, room_id = %show.room_id, "showing a notification failed");
                return;
            }
        };
        if WAITING.fetch_add(1, Ordering::AcqRel) >= MAX_WAITING {
            WAITING.fetch_sub(1, Ordering::AcqRel);
            return;
        }
        handle.wait_for_action(|action| {
            if action == "default" {
                if clicks.send(show.room_id.clone()).is_err() {
                    tracing::debug!("the app closed before the notification was clicked");
                } else {
                    elementium_platform::ui_wake::request();
                }
            }
        });
        WAITING.fetch_sub(1, Ordering::AcqRel);
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    {
        let _ = clicks;
        if let Err(error) = notification.show().map(drop) {
            tracing::warn!(%error, room_id = %show.room_id, "showing a notification failed");
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_clicked(
    clicks: Res<Clicks>,
    mut windows: Query<&mut Window, With<PrimaryWindow>>,
    mut opens: MessageWriter<OpenRoomRequested>,
) {
    let clicked: Vec<String> = clicks
        .receiver
        .lock()
        .map(|receiver| receiver.try_iter().collect())
        .unwrap_or_default();
    let Some(room_id) = clicked.into_iter().last() else {
        return;
    };
    tracing::info!(%room_id, "opening the room from a notification");
    opens.write(OpenRoomRequested { room_id });
    for mut window in &mut windows {
        window.focused = true;
    }
}
