//! The what's-being-shared indicator (FR-020).
//!
//! A pure model built from the chosen `ShareSource` and the audio scope the audio backend
//! reports for it. The scope comes from `ShareAudioBackend::scope_for`, which is answered
//! without capturing anything, so the user can be told before any share audio is published.
//! [`ShareIndicatorState`] holds the model on screen and gates audio on it having been shown.

use bevy::prelude::*;
use elementium_platform::{AudioScope, ShareSource};

/// The video half: which monitor or window is on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VideoIndicator {
    Monitor {
        name: String,
    },
    Window {
        title: String,
    },
    /// A stream another app sends already encoded, such as OBS over WHIP.
    Stream {
        name: String,
    },
}

/// The audio half: what the share will carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioIndicator {
    /// Only this application's audio.
    Application {
        name: String,
        /// The backend's key for the one stream captured, carried to [`AudioScope`].
        stream: Option<String>,
    },
    /// Everything the desktop plays.
    SystemMix,
    /// The audio the streaming app sends with its picture, such as OBS's mix.
    Stream { name: String },
    /// No audio goes with the share.
    None,
}

impl AudioIndicator {
    fn for_scope(scope: AudioScope) -> Self {
        match scope {
            AudioScope::Application { name, stream } => Self::Application { name, stream },
            AudioScope::SystemMix => Self::SystemMix,
            AudioScope::NoAudio => Self::None,
        }
    }
}

/// What the user is told while a share is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShareIndicator {
    pub video: VideoIndicator,
    pub audio: AudioIndicator,
}

impl ShareIndicator {
    #[must_use]
    pub fn for_share(source: ShareSource, scope: AudioScope) -> Self {
        let video = match source {
            ShareSource::Monitor { name, .. } => VideoIndicator::Monitor { name },
            ShareSource::Window { title, .. } => VideoIndicator::Window { title },
        };
        Self {
            video,
            audio: AudioIndicator::for_scope(scope),
        }
    }

    /// A stream from `name` (OBS), carrying its own audio.
    #[must_use]
    pub fn for_stream(name: &str) -> Self {
        Self {
            video: VideoIndicator::Stream {
                name: name.to_owned(),
            },
            audio: AudioIndicator::Stream {
                name: name.to_owned(),
            },
        }
    }

    /// The same share, now carrying `scope`.
    #[must_use]
    pub fn with_audio(self, scope: AudioScope) -> Self {
        Self {
            audio: AudioIndicator::for_scope(scope),
            ..self
        }
    }

    /// The same share once its audio is known not to be published.
    #[must_use]
    pub fn without_audio(self) -> Self {
        Self {
            audio: AudioIndicator::None,
            ..self
        }
    }

    /// The one line the overlay shows.
    #[must_use]
    pub fn text(&self) -> String {
        let video = match &self.video {
            VideoIndicator::Monitor { name } => format!("Sharing monitor \"{name}\""),
            VideoIndicator::Window { title } => format!("Sharing window \"{title}\""),
            VideoIndicator::Stream { name } => format!("Sharing the stream from {name}"),
        };
        let audio = match &self.audio {
            AudioIndicator::Application { name, .. } => format!("audio: only {name}"),
            AudioIndicator::SystemMix => "audio: all system sound".to_owned(),
            AudioIndicator::Stream { name } => format!("audio: {name}'s mix"),
            AudioIndicator::None => "no audio".to_owned(),
        };
        format!("{video}, {audio}")
    }
}

/// The indicator on screen, if a share is starting or active.
#[derive(Resource, Debug, Default)]
pub struct ShareIndicatorState {
    shown: Option<ShareIndicator>,
}

impl ShareIndicatorState {
    /// Put `indicator` on screen. Share audio may publish from now on.
    pub fn show(&mut self, indicator: ShareIndicator) {
        self.shown = Some(indicator);
    }

    /// Take the indicator down when the share ends.
    pub fn clear(&mut self) {
        self.shown = None;
    }

    /// The share's audio stopped while its picture goes on: stop promising it.
    pub fn audio_ended(&mut self) {
        if let Some(shown) = &mut self.shown {
            shown.audio = AudioIndicator::None;
        }
    }

    #[must_use]
    pub const fn current(&self) -> Option<&ShareIndicator> {
        self.shown.as_ref()
    }

    /// Share audio may be published only once the user has been told its scope.
    #[must_use]
    pub const fn audio_may_publish(&self) -> bool {
        self.shown.is_some()
    }
}
