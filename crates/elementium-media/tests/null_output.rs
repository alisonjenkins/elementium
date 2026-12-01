//! The null shared sink takes the place of the output device. Its own test binary: the sink is
//! a process-wide singleton, so this must be the first thing in its process to ask for it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::time::{Duration, Instant};

use elementium_media::audio_playback::{
    SharedSink, install_null_shared_sink, null_output_frames, shared_sink, shared_sink_is_null,
    shared_sink_without_waiting,
};
use elementium_types::AudioFrame;

#[test]
fn the_null_sink_swallows_frames_and_opens_no_device() {
    assert!(!shared_sink_is_null(), "nothing chose the output yet");
    assert!(install_null_shared_sink(), "the first install takes effect");
    assert!(!install_null_shared_sink(), "a second one changes nothing");
    assert!(shared_sink_is_null(), "the null sink is the output now");

    let sink = shared_sink().expect("the null sink answers shared_sink");
    assert!(
        matches!(shared_sink_without_waiting(), SharedSink::Ready(_)),
        "an open sink is handed out without waiting"
    );
    sink.play(
        "track",
        AudioFrame {
            sample_rate: 48_000,
            channels: 2,
            data: vec![0.0; 1920],
            timestamp_us: 0,
        },
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    while null_output_frames() == 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(null_output_frames(), 1);
}
