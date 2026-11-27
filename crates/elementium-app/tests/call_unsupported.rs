//! A participant whose codec or encryption setting we do not support is named to the user.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used)]

use elementium_app::call::unsupported::{UnsupportedNotices, notice_for};
use elementium_platform::call_media::{
    CallMediaBackend, ParticipantId, SfuGrant, TrackKind, UnsupportedMedia, UnsupportedReason,
};
use elementium_platform::fake::FakeCallMedia;

fn bob() -> ParticipantId {
    ParticipantId {
        user_id: "@bob:example.org".to_owned(),
        device_id: "BOBDEVICE".to_owned(),
    }
}

fn codec_media() -> UnsupportedMedia {
    UnsupportedMedia {
        participant: bob(),
        track: TrackKind::Camera,
        reason: UnsupportedReason::Codec {
            codec: "H265".to_owned(),
        },
    }
}

#[test]
fn the_notice_names_the_participant_and_the_codec() {
    let message = notice_for(&codec_media(), Some("Bob")).message();
    assert_eq!(
        message,
        "Cannot show Bob's video: it uses the H265 codec, which Elementium cannot decode."
    );
}

#[test]
fn the_notice_names_the_encryption_setting_and_a_screen_share() {
    let media = UnsupportedMedia {
        participant: bob(),
        track: TrackKind::Screen,
        reason: UnsupportedReason::Encryption {
            setting: "per-participant-sframe".to_owned(),
        },
    };
    let message = notice_for(&media, Some("Bob")).message();
    assert!(message.contains("Bob's screen share"), "{message}");
    assert!(message.contains("per-participant-sframe"), "{message}");
}

#[test]
fn without_a_display_name_the_user_id_stands_in() {
    for name in [None, Some(""), Some("  ")] {
        assert_eq!(notice_for(&codec_media(), name).who, "@bob:example.org");
    }
}

#[test]
fn the_same_report_is_shown_once_and_a_different_reason_is_shown_too() {
    let mut notices = UnsupportedNotices::default();
    assert!(notices.record(notice_for(&codec_media(), Some("Bob"))));
    assert!(!notices.record(notice_for(&codec_media(), Some("Bob"))));
    let mut other = codec_media();
    other.reason = UnsupportedReason::Codec {
        codec: "AV2".to_owned(),
    };
    assert!(notices.record(notice_for(&other, Some("Bob"))));
    assert_eq!(notices.notices().len(), 2);
    notices.clear_participant(&bob());
    assert!(notices.notices().is_empty());
}

#[tokio::test]
async fn a_session_hands_out_each_platform_report_once() {
    let backend = FakeCallMedia::default();
    let session = backend
        .connect(SfuGrant {
            url: "wss://sfu.example.org".to_owned(),
            token: "t".to_owned(),
        })
        .await
        .expect("connect");
    backend.report_unsupported(codec_media());
    assert_eq!(session.take_unsupported_media(), vec![codec_media()]);
    assert!(session.take_unsupported_media().is_empty());
}
