//! A camera that is chosen by the environment, so a test never opens the one on the desk.
//!
//! Camera selection otherwise ranks real devices first and falls back from one source to the
//! next, which is right for a person and wrong for a test: a call test that wants "some video"
//! would end up on the developer's webcam. Set `ELEMENTIUM_FAKE_CAMERA` and exactly one source
//! is used, with no fallback of any kind.
//!
//! The value is either a V4L2 device path (`/dev/video12`, typically a `v4l2loopback` node fed
//! by `ffmpeg`) or the `node.name` of a `PipeWire` video source.
//!
//! A value that is set but unusable is an error, never a reason to open something else: a test
//! that asked for a known picture and silently got a room would report on the room.

use thiserror::Error;

/// The environment variable that switches this on.
pub const ENV_VAR: &str = "ELEMENTIUM_FAKE_CAMERA";

/// The path prefix of a V4L2 device node.
const V4L2_PREFIX: &str = "/dev/video";

/// The one source a test asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeCamera {
    /// `/dev/video{N}`, opened directly through V4L2.
    V4l2Index(u32),
    /// A `PipeWire` video source, by `node.name`.
    PipewireNode(String),
}

#[derive(Error, Debug, PartialEq, Eq)]
pub enum FakeCameraError {
    #[error("ELEMENTIUM_FAKE_CAMERA is set but empty")]
    Empty,
    #[error("ELEMENTIUM_FAKE_CAMERA names a path that is not a /dev/videoN node")]
    NotAVideoDevice,
    #[error("ELEMENTIUM_FAKE_CAMERA names /dev/video{0}, which does not exist")]
    MissingDevice(u32),
    #[error("ELEMENTIUM_FAKE_CAMERA names PipeWire source {0:?}, which is not among its sources")]
    MissingNode(String),
}

/// Read the switch from the environment: `Ok(None)` when it is not set.
///
/// # Errors
///
/// Returns [`FakeCameraError`] when it is set to something unusable.
pub fn from_env() -> Result<Option<FakeCamera>, FakeCameraError> {
    std::env::var_os(ENV_VAR).map_or(Ok(None), |value| {
        parse(&value.to_string_lossy()).map(Some)
    })
}

/// Interpret the switch's value.
///
/// # Errors
///
/// Returns [`FakeCameraError`] when the value is empty, or is a path that is not `/dev/videoN`.
pub fn parse(value: &str) -> Result<FakeCamera, FakeCameraError> {
    if value.is_empty() {
        return Err(FakeCameraError::Empty);
    }
    if let Some(digits) = value.strip_prefix(V4L2_PREFIX) {
        return digits
            .parse::<u32>()
            .map(FakeCamera::V4l2Index)
            .map_err(|_| FakeCameraError::NotAVideoDevice);
    }
    if value.starts_with('/') {
        return Err(FakeCameraError::NotAVideoDevice);
    }
    Ok(FakeCamera::PipewireNode(value.to_owned()))
}

/// Fail unless the device node exists.
///
/// # Errors
///
/// Returns [`FakeCameraError::MissingDevice`] when it does not.
pub fn require_device(index: u32) -> Result<(), FakeCameraError> {
    if std::path::Path::new(&format!("{V4L2_PREFIX}{index}")).exists() {
        Ok(())
    } else {
        Err(FakeCameraError::MissingDevice(index))
    }
}

/// Keep only the named source.
///
/// # Errors
///
/// Returns [`FakeCameraError::MissingNode`] when no source has that name; the list is never
/// widened to the sources that are there.
pub fn only_named(
    sources: Vec<crate::pipewire_nodes::PipewireVideoSource>,
    name: &str,
) -> Result<Vec<crate::pipewire_nodes::PipewireVideoSource>, FakeCameraError> {
    let kept: Vec<_> = sources.into_iter().filter(|s| s.name == name).collect();
    if kept.is_empty() {
        Err(FakeCameraError::MissingNode(name.to_owned()))
    } else {
        Ok(kept)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use crate::pipewire_nodes::PipewireVideoSource;

    fn source(name: &str) -> PipewireVideoSource {
        PipewireVideoSource {
            node_id: 1,
            name: name.to_owned(),
            description: String::new(),
            device_path: None,
        }
    }

    #[test]
    fn a_device_path_selects_that_v4l2_node() {
        assert_eq!(parse("/dev/video12"), Ok(FakeCamera::V4l2Index(12)));
    }

    #[test]
    fn a_bare_name_selects_a_pipewire_node() {
        assert_eq!(
            parse("fake-cam"),
            Ok(FakeCamera::PipewireNode("fake-cam".to_owned()))
        );
    }

    #[test]
    fn an_empty_value_is_refused() {
        assert_eq!(parse(""), Err(FakeCameraError::Empty));
    }

    #[test]
    fn a_path_that_is_not_a_video_node_is_refused() {
        assert_eq!(parse("/dev/sda"), Err(FakeCameraError::NotAVideoDevice));
        assert_eq!(parse("/dev/videoX"), Err(FakeCameraError::NotAVideoDevice));
    }

    #[test]
    fn a_missing_device_is_an_error_not_a_fallback() {
        assert_eq!(
            require_device(999_999),
            Err(FakeCameraError::MissingDevice(999_999))
        );
    }

    #[test]
    fn a_missing_pipewire_name_never_widens_to_other_sources() {
        let sources = vec![source("real-webcam")];
        assert_eq!(
            only_named(sources, "fake-cam"),
            Err(FakeCameraError::MissingNode("fake-cam".to_owned()))
        );
    }

    #[test]
    fn the_named_pipewire_source_is_the_only_one_kept() {
        let kept = only_named(vec![source("real-webcam"), source("fake-cam")], "fake-cam")
            .expect("named source is present");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept.first().map(|s| s.name.as_str()), Some("fake-cam"));
    }
}
