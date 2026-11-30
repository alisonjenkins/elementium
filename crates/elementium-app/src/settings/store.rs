//! Keeping each setting in its own small JSON file beside the session metadata.
//!
//! One file per setting, named by its [`Setting::KEY`], so features never share a file and a
//! setting that cannot be read falls back to its defaults alone. In the browser each is a
//! `localStorage` key of the same name ([`crate::platform::read_session_meta`]).

use std::path::{Path, PathBuf};

use bevy::prelude::*;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Something the user chose that is kept between launches.
///
/// Derive `Serialize` and `Deserialize` with `#[serde(default)]`, so a file written before a
/// field existed still reads, keeping its other choices.
pub trait Setting:
    Resource
    + bevy::ecs::component::Component<Mutability = bevy::ecs::component::Mutable>
    + Clone
    + PartialEq
    + std::fmt::Debug
    + Serialize
    + DeserializeOwned
    + Default
{
    /// The setting's name in its file's name: lower case, `_` between words, and never
    /// changed once released, or the saved choice is lost.
    const KEY: &'static str;

    /// The value with anything out of range brought back in, as read from a file someone may
    /// have edited. The default keeps it as it is.
    #[must_use]
    fn sanitised(self) -> Self {
        self
    }
}

/// The folder the settings' files are kept in. `None` keeps them in memory only, as in tests
/// and on a system with no data directory.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct SettingsDir(pub Option<PathBuf>);

/// Why a setting could not be read or kept.
#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("could not read the {key} settings")]
    Read {
        key: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("the {key} settings are not valid")]
    Parse {
        key: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("could not encode the {key} settings")]
    Encode {
        key: &'static str,
        #[source]
        source: serde_json::Error,
    },
    #[error("could not save the {key} settings")]
    Write {
        key: &'static str,
        #[source]
        source: std::io::Error,
    },
}

/// The file `T` is kept in, inside `dir`.
#[must_use]
pub fn setting_path<T: Setting>(dir: &Path) -> PathBuf {
    dir.join(format!("settings-{}.json", T::KEY))
}

/// `T` as written in `bytes`, brought into range.
///
/// # Errors
/// [`SettingsError::Parse`] when the bytes are not a `T`.
pub fn parse<T: Setting>(bytes: &[u8]) -> Result<T, SettingsError> {
    serde_json::from_slice::<T>(bytes)
        .map(Setting::sanitised)
        .map_err(|source| SettingsError::Parse {
            key: T::KEY,
            source,
        })
}

/// `T` read from `dir`, or `None` when it was never saved.
///
/// # Errors
/// [`SettingsError::Read`] or [`SettingsError::Parse`].
pub fn read<T: Setting>(dir: &Path) -> Result<Option<T>, SettingsError> {
    let bytes = crate::platform::read_session_meta(&setting_path::<T>(dir)).map_err(|source| {
        SettingsError::Read {
            key: T::KEY,
            source,
        }
    })?;
    bytes.map(|bytes| parse::<T>(&bytes)).transpose()
}

/// Writes `value` to `dir`, replacing what was there in one step.
///
/// # Errors
/// [`SettingsError::Encode`] or [`SettingsError::Write`].
pub fn write<T: Setting>(dir: &Path, value: &T) -> Result<(), SettingsError> {
    let json = serde_json::to_vec_pretty(value).map_err(|source| SettingsError::Encode {
        key: T::KEY,
        source,
    })?;
    crate::platform::write_session_meta(&setting_path::<T>(dir), &json).map_err(|source| {
        SettingsError::Write {
            key: T::KEY,
            source,
        }
    })
}

/// Reads `T` before start-up. A file that cannot be read leaves the defaults, and says so.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
pub(super) fn load<T: Setting>(dir: Res<SettingsDir>, mut value: ResMut<T>) {
    let Some(dir) = &dir.0 else {
        return;
    };
    match read::<T>(dir) {
        Ok(Some(read)) => {
            tracing::debug!(key = T::KEY, "settings.load");
            *value = read;
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(key = T::KEY, %error, "settings.load failed; using the defaults");
        }
    }
}

/// Writes `T` when it changed. The first run only notes what was loaded, so starting the app
/// writes nothing.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
pub(super) fn save<T: Setting>(dir: Res<SettingsDir>, value: Res<T>, mut saved: Local<Option<T>>) {
    if saved.as_ref() == Some(&*value) {
        return;
    }
    let first = saved.is_none();
    *saved = Some(value.clone());
    if first {
        return;
    }
    let Some(dir) = &dir.0 else {
        return;
    };
    match write(dir, &*value) {
        Ok(()) => tracing::info!(key = T::KEY, "settings.saved"),
        Err(error) => tracing::warn!(key = T::KEY, %error, "settings.save failed"),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests fail loudly")]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Resource, Debug, Clone, PartialEq, Serialize, Deserialize)]
    #[serde(default)]
    struct Volume {
        level: u8,
        loud: bool,
    }

    impl Default for Volume {
        fn default() -> Self {
            Self {
                level: 50,
                loud: false,
            }
        }
    }

    impl Setting for Volume {
        const KEY: &'static str = "volume";

        fn sanitised(self) -> Self {
            Self {
                level: self.level.min(100),
                ..self
            }
        }
    }

    #[test]
    fn each_setting_has_its_own_file_named_by_its_key() {
        assert_eq!(
            setting_path::<Volume>(Path::new("/data/photon")),
            Path::new("/data/photon/settings-volume.json")
        );
    }

    #[test]
    fn a_file_missing_a_field_keeps_the_fields_it_has() {
        let read = parse::<Volume>(br#"{"loud": true}"#);
        assert_eq!(
            read.ok(),
            Some(Volume {
                level: 50,
                loud: true
            })
        );
    }

    #[test]
    fn a_value_read_from_a_file_is_brought_into_range() {
        let read = parse::<Volume>(br#"{"level": 250}"#);
        assert_eq!(read.ok().map(|volume| volume.level), Some(100));
    }

    #[test]
    fn a_file_that_is_not_json_names_the_setting() {
        let error = parse::<Volume>(b"not json").err();
        assert!(
            matches!(error, Some(SettingsError::Parse { key: "volume", .. })),
            "{error:?}"
        );
    }

    #[test]
    fn what_is_written_reads_back() {
        let dir = tempfile::tempdir().expect("a temporary folder");
        let chosen = Volume {
            level: 80,
            loud: true,
        };
        write(dir.path(), &chosen).expect("written");
        assert_eq!(read::<Volume>(dir.path()).ok().flatten(), Some(chosen));
        assert_eq!(
            read::<Volume>(&dir.path().join("elsewhere")).ok().flatten(),
            None
        );
    }
}
