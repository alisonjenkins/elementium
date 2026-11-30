//! Interop between the web E2EE frame codec and `elementium-e2ee` used directly: a frame
//! framed by one must open with the other, in both directions. Run with
//! `cargo test -p elementium-web --target wasm32-unknown-unknown` (headless browser).
#![cfg(target_arch = "wasm32")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use elementium_e2ee::{E2eeContext, E2eeOptions, MediaKind};
use elementium_types::{PlaintextMedia, WireMedia};
use elementium_web::e2ee::{FrameCodec, FrameError};
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

wasm_bindgen_test_configure!(run_in_browser);

const SENDER: &str = "@alice:example.org:DEVICE1";
const KEY: [u8; 16] = [7; 16];
const OTHER_KEY: [u8; 16] = [9; 16];
const INDEX: u8 = 3;

fn opus() -> Vec<u8> {
    let mut f = vec![0x78];
    f.extend((0u8..60).map(|i| i.wrapping_mul(7)));
    f
}

fn vp8_key() -> Vec<u8> {
    let mut f = vec![0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x40, 0x01, 0xf0, 0x00];
    f.extend((0u8..80).map(|i| i.wrapping_mul(5).wrapping_add(1)));
    f
}

fn h264_key() -> Vec<u8> {
    let mut f = vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1e];
    f.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80]);
    f.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88]);
    // Zero runs in the payload make the RBSP escaping do real work.
    f.extend((0u8..100).map(|i| if i % 9 < 3 { 0 } else { i }));
    f
}

fn frames() -> [(&'static str, MediaKind, Vec<u8>); 3] {
    [
        ("opus", MediaKind::Audio, opus()),
        ("vp8", MediaKind::VideoVp8, vp8_key()),
        ("h264", MediaKind::VideoH264, h264_key()),
    ]
}

fn codec(key: &[u8], index: u8) -> FrameCodec {
    let codec = FrameCodec::new(E2eeOptions::default());
    codec.set_local_identity(SENDER);
    codec.set_key(SENDER, index, key);
    codec
}

fn reference(key: &[u8], index: u8) -> E2eeContext {
    let ctx = E2eeContext::new(E2eeOptions::default());
    ctx.set_local_identity(SENDER);
    ctx.set_key(SENDER, index, key);
    ctx
}

#[wasm_bindgen_test]
fn web_encrypted_frames_decrypt_with_the_native_crate() {
    let web = codec(&KEY, INDEX);
    let native = reference(&KEY, INDEX);
    for (name, kind, plain) in frames() {
        let wire = web.encrypt(&plain, kind).unwrap();
        assert_ne!(wire, plain, "{name}: frame was not encrypted");
        let out = native
            .decrypt_frame(&WireMedia::from_network(wire), SENDER, kind)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
            .unwrap_or_else(|| panic!("{name}: no key"));
        assert_eq!(out.as_bytes(), plain, "{name}");
    }
}

#[wasm_bindgen_test]
fn native_encrypted_frames_decrypt_with_the_web_codec() {
    let web = codec(&KEY, INDEX);
    let native = reference(&KEY, INDEX);
    for (name, kind, plain) in frames() {
        let wire = native
            .encrypt_frame(&PlaintextMedia::from_encoder(plain.clone()), kind)
            .unwrap_or_else(|| panic!("{name}: native encrypt refused"));
        let out = web
            .decrypt(wire.as_bytes(), SENDER, kind)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(out, plain, "{name}");
    }
}

#[wasm_bindgen_test]
fn the_unencrypted_header_stays_readable_on_the_wire() {
    let web = codec(&KEY, INDEX);
    let wire = web.encrypt(&opus(), MediaKind::Audio).unwrap();
    assert_eq!(
        wire.first(),
        opus().first(),
        "Opus TOC byte must stay clear"
    );
    let wire = web.encrypt(&h264_key(), MediaKind::VideoH264).unwrap();
    assert_eq!(
        wire.get(..14),
        h264_key().get(..14),
        "SPS/PPS must stay clear"
    );
}

#[wasm_bindgen_test]
fn the_trailer_carries_the_key_index() {
    let wire = codec(&KEY, INDEX)
        .encrypt(&opus(), MediaKind::Audio)
        .unwrap();
    assert_eq!(
        wire.get(wire.len().saturating_sub(2)..),
        Some(&[12, INDEX][..])
    );
}

#[wasm_bindgen_test]
fn a_wrong_key_fails_in_both_directions() {
    let wrong_web = codec(&OTHER_KEY, INDEX);
    let wrong_native = reference(&OTHER_KEY, INDEX);
    let web = codec(&KEY, INDEX);
    let native = reference(&KEY, INDEX);
    for (name, kind, plain) in frames() {
        let wire = web.encrypt(&plain, kind).unwrap();
        assert!(
            wrong_native
                .decrypt_frame(&WireMedia::from_network(wire), SENDER, kind)
                .is_err(),
            "{name}: native accepted a wrong key"
        );
        let wire = native
            .encrypt_frame(&PlaintextMedia::from_encoder(plain), kind)
            .unwrap();
        assert!(
            matches!(
                wrong_web.decrypt(wire.as_bytes(), SENDER, kind),
                Err(FrameError::Decrypt(_))
            ),
            "{name}: web accepted a wrong key"
        );
    }
}

#[wasm_bindgen_test]
fn a_wrong_key_index_fails_in_both_directions() {
    // Same key bytes, installed under another slot: the frame names slot 3, which is empty.
    let other_slot_web = codec(&KEY, INDEX + 1);
    let other_slot_native = reference(&KEY, INDEX + 1);
    let web = codec(&KEY, INDEX);
    let native = reference(&KEY, INDEX);
    for (name, kind, plain) in frames() {
        let wire = web.encrypt(&plain, kind).unwrap();
        assert!(
            other_slot_native
                .decrypt_frame(&WireMedia::from_network(wire), SENDER, kind)
                .is_err(),
            "{name}: native accepted a wrong key index"
        );
        let wire = native
            .encrypt_frame(&PlaintextMedia::from_encoder(plain), kind)
            .unwrap();
        assert!(
            other_slot_web
                .decrypt(wire.as_bytes(), SENDER, kind)
                .is_err(),
            "{name}: web accepted a wrong key index"
        );
    }
}

#[wasm_bindgen_test]
fn encrypting_without_a_key_is_an_error_not_a_passthrough() {
    let web = FrameCodec::new(E2eeOptions::default());
    assert!(matches!(
        web.encrypt(&opus(), MediaKind::Audio),
        Err(FrameError::NoKey)
    ));
}

#[wasm_bindgen_test]
fn decrypting_for_an_unknown_participant_is_an_error() {
    let wire = codec(&KEY, INDEX)
        .encrypt(&opus(), MediaKind::Audio)
        .unwrap();
    assert!(matches!(
        codec(&KEY, INDEX).decrypt(&wire, "@bob:example.org:D", MediaKind::Audio),
        Err(FrameError::NoKey)
    ));
}
