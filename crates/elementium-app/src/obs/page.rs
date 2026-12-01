//! The OBS page of the settings screen: on or off, the port, and what to paste into OBS.
//!
//! What it keeps is [`ObsWhipPrefs`] (a [`Setting`], saved like any other) plus the stream key,
//! which lives in the secret store, never in a settings file. Both are copied into
//! [`ObsWhipShared`] whenever either changes, so the next share asked for uses them.

use std::sync::Arc;

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use super::keys::{self, StreamKeyStore};
use super::{DEFAULT_PORT, ObsWhipConfig, ObsWhipShared, StreamKey};
use crate::runtime::AsyncBridge;
use crate::settings::{
    AppSettingsExt, Edit, PageInfo, Row, Setting, SettingEdited, SettingsPages, publish_rows,
};
use crate::ui::text_select::CopyTextRequested;

/// The page's place in the list.
pub const PAGE: PageInfo = PageInfo {
    id: "obs",
    title: "OBS",
    order: 60,
};

/// The lowest port offered: those below need privileges on most systems.
pub const MIN_PORT: u16 = 1024;

/// What the OBS page keeps in its settings file. The key is not here: it is a secret.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ObsWhipPrefs {
    pub enabled: bool,
    pub port: u16,
}

impl Default for ObsWhipPrefs {
    fn default() -> Self {
        let config = ObsWhipConfig::default();
        Self {
            enabled: config.enabled,
            port: config.port,
        }
    }
}

impl Setting for ObsWhipPrefs {
    const KEY: &'static str = "obs_whip";

    fn sanitised(self) -> Self {
        Self {
            port: if self.port < MIN_PORT {
                DEFAULT_PORT
            } else {
                self.port
            },
            ..self
        }
    }
}

/// The stream key as the page knows it.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct ObsKey {
    pub key: Option<StreamKey>,
    /// Why there is no key, when making or reading it failed.
    pub problem: Option<String>,
}

/// The address OBS streams to.
#[must_use]
pub fn server_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/whip")
}

/// The key as shown: enough to recognise it, not enough to read it over a shoulder.
fn masked(key: &StreamKey) -> String {
    let shown: String = key
        .expose()
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("••••••••{shown}")
}

/// The page's rows.
#[must_use]
pub fn rows(prefs: ObsWhipPrefs, key: &ObsKey) -> Vec<Row> {
    let key_row = match (&key.key, &key.problem) {
        (Some(key), _) => Row::value("key", "Stream key", masked(key))
            .hint("OBS's \"Bearer Token\". Anyone with it can share into your calls from this computer.")
            .action("copy_key", "Copy")
            .action("regenerate", "Make a new key"),
        (None, Some(problem)) => Row::value("key", "Stream key", "none")
            .hint(format!("No key: {problem}."))
            .action("regenerate", "Try again"),
        (None, None) => Row::value("key", "Stream key", "making one…"),
    };
    vec![
        Row::toggle("enabled", "Share from OBS", prefs.enabled).hint(
            "Lets a call share what OBS streams, unchanged. Photon listens only while you are \
             in a call.",
        ),
        Row::number(
            "port",
            "Port",
            i64::from(prefs.port),
            i64::from(MIN_PORT)..=i64::from(u16::MAX),
        )
        .hint("Change it if another app uses this one."),
        Row::value("server", "Server", server_url(prefs.port)).action("copy_server", "Copy"),
        key_row,
        Row::note("how", "In OBS").hint(
            "Settings › Stream: Service \"WHIP\", Server and Bearer Token from above. Then, in a \
             call, press Start Streaming in OBS and Share OBS in Photon, in either order.",
        ),
        Row::note("audio", "Audio").hint(
            "The call hears OBS's own mix. Leave Photon out of OBS's audio sources, or people \
             hear themselves.",
        ),
        Row::note("keyframes", "Keyframes").hint(
            "In OBS's Output settings, a Keyframe Interval of 1 or 2 s starts the share quickly; \
             on auto, the first picture can take 8 s.",
        ),
        Row::note("bitrate", "Bitrate")
            .hint("Everyone receives what OBS sends. Around 6 Mbps or less suits most calls."),
    ]
}

/// The OBS page. `keys` is where the stream key is kept; without it the page says so.
#[derive(Clone, Default)]
pub struct ObsPagePlugin {
    keys: Option<Arc<dyn StreamKeyStore>>,
}

impl ObsPagePlugin {
    #[must_use]
    pub fn new(keys: Option<Arc<dyn StreamKeyStore>>) -> Self {
        Self { keys }
    }
}

/// Where the page keeps the stream key.
#[derive(Resource, Clone)]
struct KeyStore(Option<Arc<dyn StreamKeyStore>>);

impl Plugin for ObsPagePlugin {
    fn build(&self, app: &mut App) {
        app.register_setting::<ObsWhipPrefs>()
            .add_settings_page(PAGE)
            .init_resource::<ObsKey>()
            .init_resource::<ObsWhipShared>()
            .insert_resource(KeyStore(self.keys.clone()))
            .add_message::<CopyTextRequested>()
            .add_systems(Startup, load_key)
            .add_systems(Update, (act, share_config, publish).chain());
    }
}

/// Read the kept key, or make one, off the frame.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn load_key(store: Res<KeyStore>, bridge: Option<Res<AsyncBridge>>, mut key: ResMut<ObsKey>) {
    fetch_key(&store, bridge.as_deref(), &mut key, false);
}

fn fetch_key(store: &KeyStore, bridge: Option<&AsyncBridge>, key: &mut ObsKey, remake: bool) {
    let (Some(store), Some(bridge)) = (store.0.clone(), bridge) else {
        key.problem = Some("this system has no secret store to keep it in".to_owned());
        return;
    };
    let future = async move {
        if remake {
            keys::remake(&*store).await
        } else {
            keys::load_or_make(&*store).await
        }
    };
    bridge.spawn(future, |made, world| {
        let found = match made {
            Ok(made) => ObsKey {
                key: Some(made),
                problem: None,
            },
            Err(error) => {
                tracing::warn!(%error, "no OBS stream key");
                ObsKey {
                    key: None,
                    problem: Some(error.to_string()),
                }
            }
        };
        world.insert_resource(found);
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn act(
    mut edits: MessageReader<SettingEdited>,
    mut prefs: ResMut<ObsWhipPrefs>,
    mut key: ResMut<ObsKey>,
    store: Res<KeyStore>,
    bridge: Option<Res<AsyncBridge>>,
    mut copy: MessageWriter<CopyTextRequested>,
) {
    for edit in edits.read().filter(|edit| edit.page == PAGE.id) {
        match (edit.row, &edit.edit) {
            ("enabled", Edit::Toggle(on)) => {
                prefs.set_if_neq(ObsWhipPrefs {
                    enabled: *on,
                    ..*prefs
                });
            }
            ("port", Edit::Number(number)) => {
                if let Some(port) = u16::try_from(*number).ok().filter(|p| *p >= MIN_PORT) {
                    prefs.set_if_neq(ObsWhipPrefs { port, ..*prefs });
                }
            }
            ("server", Edit::Action("copy_server")) => {
                copy.write(CopyTextRequested(server_url(prefs.port)));
            }
            ("key", Edit::Action("copy_key")) => {
                if let Some(current) = &key.key {
                    copy.write(CopyTextRequested(current.expose().to_owned()));
                }
            }
            ("key", Edit::Action("regenerate")) => {
                key.set_if_neq(ObsKey::default());
                fetch_key(&store, bridge.as_deref(), &mut key, true);
            }
            _ => {}
        }
    }
}

/// Hand the calls what the page now holds.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn share_config(prefs: Res<ObsWhipPrefs>, key: Res<ObsKey>, shared: Res<ObsWhipShared>) {
    if prefs.is_changed() || key.is_changed() {
        shared.set(ObsWhipConfig {
            enabled: prefs.enabled,
            port: prefs.port,
            key: key.key.clone(),
        });
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn publish(prefs: Res<ObsWhipPrefs>, key: Res<ObsKey>, mut pages: ResMut<SettingsPages>) {
    if !(prefs.is_changed() || key.is_changed() || pages.is_added()) {
        return;
    }
    publish_rows(&mut pages, PAGE.id, rows(*prefs, &key));
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, reason = "tests index lists they just built")]
mod tests {
    use super::*;
    use crate::settings::Control;

    fn key(secret: &str) -> ObsKey {
        ObsKey {
            key: Some(StreamKey::from_secret(secret.to_owned())),
            problem: None,
        }
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((crate::settings::SettingsPlugin, ObsPagePlugin::default()));
        app.update();
        app
    }

    fn edit(app: &mut App, row: &'static str, edit: Edit) {
        app.world_mut().write_message(SettingEdited {
            page: PAGE.id,
            row,
            edit,
        });
        app.update();
    }

    fn row<'a>(rows: &'a [Row], id: &str) -> Option<&'a Row> {
        rows.iter().find(|row| row.id == id)
    }

    #[test]
    fn on_by_default_at_8189_and_a_low_port_from_a_file_is_put_back() {
        assert_eq!(
            ObsWhipPrefs::default(),
            ObsWhipPrefs {
                enabled: true,
                port: 8189
            }
        );
        let read = crate::settings::store::parse::<ObsWhipPrefs>(br#"{"port": 80}"#);
        assert_eq!(read.ok().map(|prefs| prefs.port), Some(8189));
    }

    #[test]
    fn the_page_shows_the_server_and_hides_most_of_the_key() {
        let rows_out = rows(ObsWhipPrefs::default(), &key("0123456789abcdef"));
        let server = row(&rows_out, "server").map(|r| r.control.clone());
        assert_eq!(
            server,
            Some(Control::Value("http://127.0.0.1:8189/whip".to_owned()))
        );
        let shown = row(&rows_out, "key").map(|r| r.control.clone());
        assert_eq!(shown, Some(Control::Value("••••••••cdef".to_owned())));
        assert!(!format!("{rows_out:?}").contains("0123456789ab"));
    }

    #[test]
    fn a_missing_key_says_why_and_offers_to_try_again() {
        let rows_out = rows(
            ObsWhipPrefs::default(),
            &ObsKey {
                key: None,
                problem: Some("the store is locked".to_owned()),
            },
        );
        let key_row = row(&rows_out, "key");
        assert!(key_row.is_some_and(|r| r.hint.as_deref() == Some("No key: the store is locked.")));
        assert!(key_row.is_some_and(|r| r.actions.iter().any(|a| a.id == "regenerate")));
    }

    #[test]
    fn edits_change_what_the_next_share_uses() {
        let mut app = app();
        app.insert_resource(key("secret-key"));
        app.update();
        edit(&mut app, "port", Edit::Number(9000));
        edit(&mut app, "enabled", Edit::Toggle(false));
        let shared = app.world().resource::<ObsWhipShared>().get();
        assert_eq!(shared.port, 9000);
        assert!(!shared.enabled);
        assert_eq!(
            shared.key,
            Some(StreamKey::from_secret("secret-key".to_owned()))
        );
    }

    #[test]
    fn copying_copies_the_whole_key_and_the_server() {
        let mut app = app();
        app.insert_resource(key("secret-key"));
        app.update();
        edit(&mut app, "key", Edit::Action("copy_key"));
        edit(&mut app, "server", Edit::Action("copy_server"));
        let copied: Vec<String> = app
            .world_mut()
            .resource_mut::<Messages<CopyTextRequested>>()
            .drain()
            .map(|copy| copy.0)
            .collect();
        assert_eq!(
            copied,
            vec![
                "secret-key".to_owned(),
                "http://127.0.0.1:8189/whip".to_owned()
            ]
        );
    }

    #[test]
    fn without_a_secret_store_the_page_says_so() {
        let app = app();
        let problem = app.world().resource::<ObsKey>().problem.clone();
        assert!(problem.is_some_and(|p| p.contains("secret store")));
    }
}
