//! The message protocol between the main thread and the E2EE transform worker.
//! The command and redaction tests are plain native tests; the JS encoding tests need a
//! browser (`cargo test -p elementium-web --target wasm32-unknown-unknown`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use elementium_web::e2ee::{E2eeOptions, FrameCodec, MediaKind};
use elementium_web::e2ee_worker::{KeyBytes, WorkerCommand};

#[cfg(target_arch = "wasm32")]
use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};

#[cfg(target_arch = "wasm32")]
wasm_bindgen_test_configure!(run_in_browser);

const ME: &str = "@alice:example.org:DEVICE1";

fn set_key(key: &[u8]) -> WorkerCommand {
    WorkerCommand::SetKey {
        participant: ME.into(),
        key_index: 2,
        key: KeyBytes::new(key),
    }
}

fn frame() -> Vec<u8> {
    let mut f = vec![0x78];
    f.extend((0u8..40).map(|i| i.wrapping_mul(3)));
    f
}

#[test]
fn commands_install_the_identity_and_key_the_codec_uses() {
    let codec = FrameCodec::new(E2eeOptions::default());
    assert!(codec.encrypt(&frame(), MediaKind::Audio).is_err());
    WorkerCommand::SetLocalIdentity {
        identity: ME.into(),
    }
    .apply(&codec);
    set_key(&[7; 16]).apply(&codec);
    let wire = codec.encrypt(&frame(), MediaKind::Audio).unwrap();
    assert_eq!(codec.decrypt(&wire, ME, MediaKind::Audio).unwrap(), frame());

    // A codec keyed directly with the same bytes reads it: the command passed the key as given.
    let direct = FrameCodec::new(E2eeOptions::default());
    direct.set_key(ME, 2, &[7; 16]);
    assert_eq!(
        direct.decrypt(&wire, ME, MediaKind::Audio).unwrap(),
        frame()
    );
}

#[test]
fn debug_redacts_key_bytes() {
    let text = format!("{:?}", set_key(&[0xAB; 16]));
    assert!(text.contains("redacted"), "{text}");
    assert!(!text.contains("171"), "decimal key bytes leaked: {text}");
    assert!(
        !text.to_lowercase().contains("ab, ab"),
        "hex key bytes leaked: {text}"
    );
}

#[cfg(target_arch = "wasm32")]
mod js {
    use super::*;
    use elementium_web::e2ee::Direction;
    use elementium_web::e2ee_worker::{DropReport, TransformOptions};

    #[wasm_bindgen_test]
    fn commands_survive_the_js_encoding() {
        for command in [
            WorkerCommand::SetLocalIdentity {
                identity: ME.into(),
            },
            set_key(&[1, 2, 3, 4]),
            WorkerCommand::SetKey {
                participant: ME.into(),
                key_index: 255,
                key: KeyBytes::new(&[9; 32]),
            },
        ] {
            let back = WorkerCommand::from_js(&command.to_js()).unwrap();
            assert_eq!(back, command);
        }
    }

    #[wasm_bindgen_test]
    fn malformed_commands_are_rejected_without_echoing_values() {
        let bad = js_sys::eval(
            "({type: 'set_key', participant: 'p', keyIndex: 999n, key: new Uint8Array([5,5,5])})",
        )
        .unwrap();
        let error = WorkerCommand::from_js(&bad).unwrap_err().to_string();
        assert!(error.contains("keyIndex"), "{error}");
        assert!(!error.contains("999") && !error.contains('5'), "{error}");
        assert!(WorkerCommand::from_js(&js_sys::eval("({type: 'nope'})").unwrap()).is_err());
        assert!(WorkerCommand::from_js(&wasm_bindgen::JsValue::NULL).is_err());
    }

    #[wasm_bindgen_test]
    fn reports_and_options_survive_the_js_encoding() {
        let report = DropReport {
            decrypt_failures: 12,
            encrypt_failures: 3,
        };
        assert_eq!(DropReport::from_js(&report.to_js()), Some(report));
        assert_eq!(
            DropReport::from_js(&js_sys::eval("({type: 'error'})").unwrap()),
            None
        );

        for direction in [
            Direction::Send,
            Direction::Receive {
                participant: ME.into(),
            },
        ] {
            for kind in [MediaKind::Audio, MediaKind::VideoVp8, MediaKind::VideoH264] {
                let options = TransformOptions {
                    direction: direction.clone(),
                    kind,
                };
                assert_eq!(
                    TransformOptions::from_js(&options.to_js()).unwrap(),
                    options
                );
            }
        }
    }
}
