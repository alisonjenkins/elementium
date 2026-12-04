//! Short sound effects: a call join or leave, a mention.
//!
//! The app makes the sounds (they are synthesised, so there are no sound files to license) and
//! hands them to a [`SoundOutput`], which plays them on the speaker. An output must not keep a
//! device open, or a thread awake, while nothing is playing: the app is used beside games and on
//! battery.

use std::sync::Arc;

use crate::{BoxError, MaybeSend, MaybeSync};

/// One sound, as mono samples in -1.0..=1.0.
#[derive(Debug, Clone, PartialEq)]
pub struct SoundClip {
    pub sample_rate: u32,
    pub samples: Arc<[f32]>,
}

impl SoundClip {
    /// How long the clip plays.
    #[must_use]
    pub fn duration(&self) -> std::time::Duration {
        if self.sample_rate == 0 {
            return std::time::Duration::ZERO;
        }
        let samples = u64::try_from(self.samples.len()).unwrap_or(u64::MAX);
        std::time::Duration::from_micros(
            samples
                .saturating_mul(1_000_000)
                .checked_div(u64::from(self.sample_rate))
                .unwrap_or(0),
        )
    }
}

/// A sound could not be queued.
#[derive(Debug, thiserror::Error)]
pub enum SoundError {
    #[error("the sound output is not running")]
    Stopped,
    #[error("the sound backend failed")]
    Backend {
        #[source]
        source: BoxError,
    },
}

/// Plays [`SoundClip`]s on the default output.
pub trait SoundOutput: MaybeSend + MaybeSync {
    /// Queue `clip` at `volume` (0.0 silent, 1.0 as made). Returns at once; the sound plays
    /// on the output's own time. Sounds queued together may overlap.
    ///
    /// # Errors
    ///
    /// [`SoundError::Stopped`] when the output can take no more sounds.
    fn play(&self, clip: SoundClip, volume: f32) -> Result<(), SoundError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clip_lasts_its_samples_over_its_rate() {
        let clip = SoundClip {
            sample_rate: 48_000,
            samples: vec![0.0; 24_000].into(),
        };
        assert_eq!(clip.duration(), std::time::Duration::from_millis(500));
        let broken = SoundClip {
            sample_rate: 0,
            samples: vec![0.0; 10].into(),
        };
        assert_eq!(broken.duration(), std::time::Duration::ZERO);
    }
}
