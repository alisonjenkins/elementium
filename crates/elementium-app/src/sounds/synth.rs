//! The sounds themselves, made from a few sine tones as the app starts.
//!
//! Synthesised rather than recorded, so there are no sound files to license or ship: each sound
//! is a short list of [`Note`]s rendered into samples once, about 100 KB in all.
//!
//! - Someone joins: two soft notes going up (G5 to C6).
//! - Someone leaves: the same two going down (C6 to G5).
//! - A mention: two brighter, bell-like notes (E6 then A6), so it stands out from call sounds.

use std::f32::consts::TAU;
use std::sync::Arc;

use elementium_platform::sound::SoundClip;

use super::Sound;

/// The rate every sound is made at: the output's usual rate, so it plays without resampling.
pub const SAMPLE_RATE: u32 = 48_000;

/// The loudest sample of any sound, leaving headroom under call audio.
pub const PEAK: f32 = 0.5;

/// Ramp at the very end, so the last sample is silence and the output does not click.
const FADE_OUT_S: f32 = 0.01;

/// One tone in a sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Note {
    /// Pitch in Hz.
    pub freq: f32,
    /// When it starts, in seconds from the start of the sound.
    pub start: f32,
    /// How quickly it dies away: the time for it to fall to about a third, in seconds.
    pub decay: f32,
    /// Its loudness against the other notes, before the whole sound is scaled to [`PEAK`].
    pub gain: f32,
    /// How much of a bell-like overtone (2.76 times the pitch) it carries, 0 for none.
    pub shimmer: f32,
}

/// Seconds each sound lasts.
#[must_use]
pub const fn length(sound: Sound) -> f32 {
    match sound {
        Sound::CallJoin | Sound::CallLeave => 0.45,
        Sound::Mention => 0.6,
    }
}

const fn note(freq: f32, start: f32, decay: f32, shimmer: f32) -> Note {
    Note {
        freq,
        start,
        decay,
        gain: 1.0,
        shimmer,
    }
}

const G5: f32 = 783.99;
const C6: f32 = 1046.50;
const E6: f32 = 1318.51;
const A6: f32 = 1760.00;

/// The notes of `sound`.
#[must_use]
pub const fn notes(sound: Sound) -> &'static [Note] {
    const JOIN: [Note; 2] = [note(G5, 0.0, 0.09, 0.0), note(C6, 0.09, 0.12, 0.0)];
    const LEAVE: [Note; 2] = [note(C6, 0.0, 0.09, 0.0), note(G5, 0.09, 0.12, 0.0)];
    const MENTION: [Note; 2] = [note(E6, 0.0, 0.08, 0.25), note(A6, 0.08, 0.16, 0.25)];
    match sound {
        Sound::CallJoin => &JOIN,
        Sound::CallLeave => &LEAVE,
        Sound::Mention => &MENTION,
    }
}

/// `notes` as samples, `seconds` long, scaled so the loudest sample is [`PEAK`].
#[must_use]
pub fn render(notes: &[Note], seconds: f32) -> Vec<f32> {
    #[allow(clippy::as_conversions, clippy::cast_precision_loss)]
    let rate = SAMPLE_RATE as f32;
    #[allow(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let len = (seconds.max(0.0) * rate) as usize;
    let mut out = vec![0.0_f32; len];
    // A few milliseconds of rise, so a note starts without a click.
    let attack = 0.004_f32;
    for note in notes {
        for (index, sample) in out.iter_mut().enumerate() {
            #[allow(clippy::as_conversions, clippy::cast_precision_loss)]
            let t = index as f32 / rate - note.start;
            if t < 0.0 {
                continue;
            }
            let rise = (t / attack).min(1.0);
            let envelope = rise * (-t / note.decay.max(1e-3)).exp();
            let tone = note.shimmer.mul_add(
                (TAU * note.freq * 2.76 * t).sin(),
                (TAU * note.freq * t).sin(),
            );
            *sample = (note.gain * envelope).mul_add(tone, *sample);
        }
    }
    #[allow(
        clippy::as_conversions,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss
    )]
    let fade = ((FADE_OUT_S * rate) as usize).min(len);
    for (step, sample) in out.iter_mut().rev().take(fade).enumerate() {
        #[allow(clippy::as_conversions, clippy::cast_precision_loss)]
        let scale = step as f32 / fade.max(1) as f32;
        *sample *= scale;
    }
    let loudest = out.iter().fold(0.0_f32, |max, s| max.max(s.abs()));
    if loudest > 0.0 {
        let scale = PEAK / loudest;
        for sample in &mut out {
            *sample *= scale;
        }
    }
    out
}

/// `sound`, ready to play.
#[must_use]
pub fn clip(sound: Sound) -> SoundClip {
    SoundClip {
        sample_rate: SAMPLE_RATE,
        samples: Arc::from(render(notes(sound), length(sound))),
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects
)]
mod tests {
    use super::*;

    const ALL: [Sound; 3] = [Sound::CallJoin, Sound::CallLeave, Sound::Mention];

    /// The pitch of `samples`, from how often they cross zero.
    fn pitch(samples: &[f32]) -> f32 {
        let crossings = samples
            .windows(2)
            .filter(|pair| (pair[0] < 0.0) != (pair[1] < 0.0))
            .count();
        #[allow(clippy::as_conversions, clippy::cast_precision_loss)]
        let seconds = samples.len() as f32 / SAMPLE_RATE as f32;
        #[allow(clippy::as_conversions, clippy::cast_precision_loss)]
        let hz = crossings as f32 / 2.0 / seconds;
        hz
    }

    #[test]
    fn a_rendered_note_sounds_at_its_pitch() {
        let samples = render(&[note(440.0, 0.0, 10.0, 0.0)], 0.5);
        assert!((pitch(&samples) - 440.0).abs() < 5.0, "{}", pitch(&samples));
    }

    #[test]
    fn a_note_starts_when_it_says() {
        let samples = render(&[note(440.0, 0.1, 1.0, 0.0)], 0.3);
        assert!(samples[..4_800].iter().all(|s| *s == 0.0));
        assert!(samples[4_800..6_000].iter().any(|s| s.abs() > 0.1));
    }

    #[test]
    fn joining_goes_up_and_leaving_comes_down() {
        let join = notes(Sound::CallJoin);
        let leave = notes(Sound::CallLeave);
        assert!(join.windows(2).all(|pair| pair[1].freq > pair[0].freq));
        assert!(leave.windows(2).all(|pair| pair[1].freq < pair[0].freq));
    }

    #[test]
    fn a_mention_is_higher_and_brighter_than_call_sounds() {
        let lowest_mention = notes(Sound::Mention)
            .iter()
            .map(|n| n.freq)
            .fold(f32::MAX, f32::min);
        let highest_call = notes(Sound::CallJoin)
            .iter()
            .chain(notes(Sound::CallLeave))
            .map(|n| n.freq)
            .fold(0.0, f32::max);
        assert!(lowest_mention > highest_call);
        assert!(notes(Sound::Mention).iter().all(|n| n.shimmer > 0.0));
    }

    #[test]
    fn every_sound_is_short_peaks_at_the_limit_and_starts_and_ends_silent() {
        for sound in ALL {
            let clip = clip(sound);
            assert_eq!(clip.sample_rate, SAMPLE_RATE);
            let seconds = clip.duration().as_secs_f32();
            assert!((0.2..=1.0).contains(&seconds), "{sound:?}: {seconds}");
            let loudest = clip.samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
            assert!((loudest - PEAK).abs() < 1e-4, "{sound:?}: {loudest}");
            assert!(
                clip.samples[0].abs() < 1e-3,
                "{sound:?} clicks at the start"
            );
            assert!(
                clip.samples.last().is_some_and(|s| s.abs() < 1e-6),
                "{sound:?} clicks at the end"
            );
        }
    }

    #[test]
    fn an_empty_sound_renders_nothing() {
        assert!(render(&[], 0.0).is_empty());
        assert!(render(&[], 0.1).iter().all(|s| *s == 0.0));
    }
}
