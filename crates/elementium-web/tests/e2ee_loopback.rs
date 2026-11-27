//! Frame E2EE end to end in headless Chromium: two `RTCPeerConnection`s in one page, fed
//! synthetic media (a canvas and an oscillator), with the transform attached by
//! `E2eeSession` on both sides. Run with
//! `cargo test -p elementium-web --target wasm32-unknown-unknown --test e2ee_loopback`.
//!
//! No test here calls `getUserMedia` or `getDisplayMedia`; see `e2ee_loopback_helpers.js`.
#![cfg(target_arch = "wasm32")]
// Test code. Futures hold `JsValue`s and are `!Send` by nature: the browser runs one thread.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::future_not_send
)]

use std::rc::Rc;

use elementium_web::e2ee::{E2eeOptions, MediaKind};
use elementium_web::e2ee_attach::{E2eeSession, TransformPath, detect_path};
use js_sys::Reflect;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
use web_sys::RtcRtpSender;

wasm_bindgen_test_configure!(run_in_browser);

#[wasm_bindgen(module = "/tests/e2ee_loopback_helpers.js")]
extern "C" {
    #[wasm_bindgen(js_name = makeMedia)]
    fn make_media() -> JsValue;
    #[wasm_bindgen(js_name = stopMedia)]
    fn stop_media(media: &JsValue);
    #[wasm_bindgen(js_name = newPeer)]
    fn new_peer(insertable: bool) -> JsValue;
    #[wasm_bindgen(js_name = addTracks)]
    fn add_tracks(pc: &JsValue, media: &JsValue) -> js_sys::Array;
    #[wasm_bindgen(js_name = senderKind)]
    fn sender_kind(sender: &JsValue) -> String;
    #[wasm_bindgen(js_name = onTrack)]
    fn on_track(pc: &JsValue, callback: &JsValue);
    fn connect(a: &JsValue, b: &JsValue) -> js_sys::Promise;
    #[wasm_bindgen(js_name = inboundStats)]
    fn inbound_stats(pc: &JsValue) -> js_sys::Promise;
    #[wasm_bindgen(js_name = closePeer)]
    fn close_peer(pc: &JsValue);
    fn sleep(ms: u32) -> js_sys::Promise;
}

const ALICE: &str = "@alice:example.org:DEVICE1";
const BOB: &str = "@bob:example.org:DEVICE2";
const KEY: [u8; 16] = [7; 16];
const WRONG_KEY: [u8; 16] = [9; 16];

/// Generous: software VP8 encode on a loaded CI box can take seconds to deliver a keyframe.
const WAIT_MS: u32 = 15_000;
/// How long to watch for frames that must NOT arrive.
const SETTLE_MS: u32 = 5_000;
const POLL_MS: u32 = 250;

struct Outcome {
    video_frames_decoded: f64,
    audio_energy: f64,
    decrypt_failures: u64,
    worker_error: Option<String>,
}

fn number(obj: &JsValue, key: &str) -> f64 {
    Reflect::get(obj, &key.into()).unwrap().as_f64().unwrap()
}

/// Send synthetic media from one peer to another under `path`, with `receiver_key` installed
/// for Alice on the receiving side (or no key), then poll until `done` or the wait runs out.
async fn loopback(
    path: TransformPath,
    receiver_key: Option<&[u8]>,
    attach_receiver: bool,
    wait_ms: u32,
    done: impl Fn(&Outcome) -> bool,
) -> Outcome {
    let insertable = path == TransformPath::EncodedStreams;
    let (a, b) = (new_peer(insertable), new_peer(insertable));
    let media = make_media();

    let tx = E2eeSession::with_path(path, E2eeOptions::default()).unwrap();
    tx.set_local_identity(ALICE);
    tx.set_key(ALICE, 0, &KEY);
    let rx = Rc::new(E2eeSession::with_path(path, E2eeOptions::default()).unwrap());
    rx.set_local_identity(BOB);
    if let Some(key) = receiver_key {
        rx.set_key(ALICE, 0, key);
    }

    for sender in add_tracks(&a, &media).iter() {
        let kind = media_kind(&sender_kind(&sender));
        tx.attach_sender(&sender.unchecked_into::<RtcRtpSender>(), kind)
            .unwrap();
    }
    let rx_for_track = Rc::clone(&rx);
    let on_receiver =
        Closure::<dyn FnMut(JsValue, String)>::new(move |receiver: JsValue, kind: String| {
            if attach_receiver {
                rx_for_track
                    .attach_receiver(&receiver.unchecked_into(), ALICE, media_kind(&kind))
                    .unwrap();
            }
        });
    on_track(&b, on_receiver.as_ref());

    JsFuture::from(connect(&a, &b)).await.unwrap();

    let mut waited: u32 = 0;
    let outcome = loop {
        JsFuture::from(sleep(POLL_MS)).await.unwrap();
        waited = waited.saturating_add(POLL_MS);
        let stats = JsFuture::from(inbound_stats(&b)).await.unwrap();
        let outcome = Outcome {
            video_frames_decoded: number(&stats, "videoFramesDecoded"),
            audio_energy: number(&stats, "audioEnergy"),
            decrypt_failures: rx.decrypt_failures(),
            worker_error: rx.worker_error(),
        };
        if done(&outcome) || waited >= wait_ms {
            break outcome;
        }
    };

    close_peer(&a);
    close_peer(&b);
    stop_media(&media);
    drop(on_receiver);
    outcome
}

fn media_kind(rtp_kind: &str) -> MediaKind {
    // Chromium negotiates VP8 first for a loopback offer.
    if rtp_kind == "audio" {
        MediaKind::Audio
    } else {
        MediaKind::VideoVp8
    }
}

async fn same_key_decodes(path: TransformPath) {
    let outcome = loopback(path, Some(&KEY), true, WAIT_MS, |o| {
        o.video_frames_decoded > 0.0
    })
    .await;
    assert!(
        outcome.video_frames_decoded > 0.0,
        "no video frame decoded on {path:?}; decrypt failures: {}",
        outcome.decrypt_failures
    );
}

async fn wrong_key_drops_and_counts(path: TransformPath, key: Option<&[u8]>) {
    let outcome = loopback(path, key, true, SETTLE_MS, |_| false).await;
    assert!(
        outcome.decrypt_failures > 0,
        "frames that cannot be decrypted must be counted on {path:?}; worker error: {:?}",
        outcome.worker_error
    );
    assert!(
        outcome.video_frames_decoded < 1.0,
        "ciphertext reached the video decoder on {path:?}: {} frames",
        outcome.video_frames_decoded
    );
    assert!(
        outcome.audio_energy <= 0.0,
        "ciphertext reached the audio decoder on {path:?}"
    );
}

/// Without this, a sender that never encrypted would still pass the other tests.
async fn wire_is_not_decodable_without_the_receive_transform(path: TransformPath) {
    let outcome = loopback(path, Some(&KEY), false, SETTLE_MS, |_| false).await;
    assert!(
        outcome.video_frames_decoded < 1.0,
        "the sender's frames decoded with no receive transform on {path:?}, so they were not encrypted"
    );
    assert!(outcome.audio_energy <= 0.0);
}

#[wasm_bindgen_test]
async fn encoded_streams_frames_are_encrypted_on_the_wire() {
    wire_is_not_decodable_without_the_receive_transform(TransformPath::EncodedStreams).await;
}

#[wasm_bindgen_test]
async fn script_transform_frames_are_encrypted_on_the_wire() {
    wire_is_not_decodable_without_the_receive_transform(TransformPath::ScriptTransform).await;
}

#[wasm_bindgen_test]
fn chromium_offers_a_transform_path() {
    assert!(detect_path().is_ok());
}

#[wasm_bindgen_test]
async fn encoded_streams_same_key_frames_decode() {
    same_key_decodes(TransformPath::EncodedStreams).await;
}

#[wasm_bindgen_test]
async fn encoded_streams_wrong_key_drops_and_counts() {
    wrong_key_drops_and_counts(TransformPath::EncodedStreams, Some(&WRONG_KEY)).await;
}

#[wasm_bindgen_test]
async fn encoded_streams_missing_key_drops_and_counts() {
    wrong_key_drops_and_counts(TransformPath::EncodedStreams, None).await;
}

#[wasm_bindgen_test]
async fn script_transform_same_key_frames_decode() {
    same_key_decodes(TransformPath::ScriptTransform).await;
}

#[wasm_bindgen_test]
async fn script_transform_wrong_key_drops_and_counts() {
    wrong_key_drops_and_counts(TransformPath::ScriptTransform, Some(&WRONG_KEY)).await;
}
