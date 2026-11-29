//! Per-frame policy of `FrameTransform`: good frames pass, bad ones are dropped and counted.
//! Plain native tests; they also run under the wasm32 target.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::rc::Rc;
use std::sync::Arc;

use elementium_web::e2ee::{
    Direction, DropCounters, E2eeOptions, FrameCodec, FrameTransform, MediaKind,
};

const SENDER: &str = "@alice:example.org:DEVICE1";
const KEY: [u8; 16] = [7; 16];

fn opus() -> Vec<u8> {
    let mut f = vec![0x78];
    f.extend((0u8..60).map(|i| i.wrapping_mul(7)));
    f
}

fn codec(key: Option<&[u8]>) -> Rc<FrameCodec> {
    let codec = FrameCodec::new(E2eeOptions::default());
    codec.set_local_identity(SENDER);
    if let Some(key) = key {
        codec.set_key(SENDER, 0, key);
    }
    Rc::new(codec)
}

fn pair(
    send_key: Option<&[u8]>,
    recv_key: Option<&[u8]>,
) -> (FrameTransform, FrameTransform, Arc<DropCounters>) {
    let counters = Arc::new(DropCounters::default());
    let send = FrameTransform::new(
        codec(send_key),
        Direction::Send,
        MediaKind::Audio,
        Arc::clone(&counters),
    );
    let recv = FrameTransform::new(
        codec(recv_key),
        Direction::Receive {
            participant: SENDER.into(),
        },
        MediaKind::Audio,
        Arc::clone(&counters),
    );
    (send, recv, counters)
}

#[test]
fn a_frame_round_trips_when_both_sides_share_the_key() {
    let (send, recv, counters) = pair(Some(&KEY), Some(&KEY));
    let wire = send.process(&opus()).unwrap();
    assert_ne!(wire, opus(), "the wire frame must not be the plaintext");
    assert_eq!(recv.process(&wire).unwrap(), opus());
    assert_eq!(counters.decrypt_failures(), 0);
}

#[test]
fn a_wrong_key_drops_the_frame_and_counts_it() {
    let (send, recv, counters) = pair(Some(&KEY), Some(&[9; 16]));
    let wire = send.process(&opus()).unwrap();
    assert!(recv.process(&wire).is_none());
    assert!(recv.process(&wire).is_none());
    assert_eq!(counters.decrypt_failures(), 2);
}

#[test]
fn a_missing_receive_key_drops_the_frame_and_counts_it() {
    let (send, recv, counters) = pair(Some(&KEY), None);
    let wire = send.process(&opus()).unwrap();
    assert!(recv.process(&wire).is_none());
    assert_eq!(counters.decrypt_failures(), 1);
}

#[test]
fn an_unencrypted_frame_is_dropped_not_passed_through() {
    let (_, recv, counters) = pair(Some(&KEY), Some(&KEY));
    assert!(recv.process(&opus()).is_none());
    assert_eq!(counters.decrypt_failures(), 1);
}

#[test]
fn sending_without_a_key_drops_the_frame_instead_of_sending_plaintext() {
    let (send, _, counters) = pair(None, None);
    assert!(send.process(&opus()).is_none());
    assert_eq!(counters.encrypt_failures(), 1);
    assert_eq!(counters.decrypt_failures(), 0);
}

#[test]
fn debug_output_names_no_key_bytes() {
    let (send, _, _) = pair(Some(&KEY), Some(&KEY));
    let text = format!("{send:?} {:?}", codec(Some(&KEY)));
    assert!(!text.contains("[7, 7"), "key bytes leaked: {text}");
    assert!(text.contains("FrameTransform"));
    assert!(text.contains("FrameCodec"), "{text}");
}

#[test]
fn counters_start_at_zero_and_mirror_a_worker_total() {
    let counters = DropCounters::default();
    assert_eq!(
        (counters.decrypt_failures(), counters.encrypt_failures()),
        (0, 0)
    );
    counters.set(5, 3);
    assert_eq!(
        (counters.decrypt_failures(), counters.encrypt_failures()),
        (5, 3)
    );
}
