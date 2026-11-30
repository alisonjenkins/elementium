//! Full two-client round-trip test against a real, locally-run `LiveKit` server.
//!
//! This exercises the actual publish -> SFU relay -> subscribe -> decrypt -> decode path
//! (the code implicated in a real "digital screeching" audio bug this test was written to
//! catch), rather than a synthetic in-process signal round trip -- it's driven through a
//! genuine `LiveKitRoom` connection, real SDP/ICE/DTLS-SRTP negotiation, and a real SFU
//! relay, exactly like the production app.
//!
//! # Running
//!
//! Requires a local `livekit-server` in dev mode:
//!
//! ```bash
//! docker run -d --name elementium-test-livekit --network host \
//!     livekit/livekit-server --dev --bind 0.0.0.0
//! ```
//!
//! Then:
//!
//! ```bash
//! cargo test -p elementium-webrtc --test livekit_local_roundtrip -- --ignored --nocapture
//! ```
//!
//! Ignored by default (like any test needing external infrastructure) so `cargo test
//! --workspace` and CI stay hermetic; this is a manual/local diagnostic tool, not a
//! regression gate.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use elementium_media::audio_playback::{install_null_shared_sink, shared_sink_is_null};
use elementium_observability_test::LogCapture;
use elementium_types::{CorrelationId, MediaTrackKey};
use elementium_webrtc::livekit::room::LiveKitRoom;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use serde::Serialize;

const DEV_API_KEY: &str = "devkey";
const DEV_API_SECRET: &str = "secret";
const SFU_URL: &str = "http://127.0.0.1:7880";

/// Makes this process's audio output the null sink before anything can open a real one.
/// These tests subscribe to real audio, a test tone included, and the subscriber plays
/// what it decodes into the shared output: without this, a run plays it out loud on
/// whoever's machine it is.
fn silence_speakers() {
    let _first = install_null_shared_sink();
    assert!(
        shared_sink_is_null(),
        "a real audio output opened before the null sink"
    );
}

// The 4 bools mirror LiveKit's own JWT video-grant schema field-for-field (an external API
// contract, not a design choice made here); splitting into an enum would just add an
// indirection layer with no clearer meaning.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)]
struct VideoGrant {
    room: String,
    room_join: bool,
    can_publish: bool,
    can_subscribe: bool,
    can_publish_data: bool,
}

#[derive(Serialize)]
struct Claims {
    iss: String,
    sub: String,
    iat: u64,
    exp: u64,
    nbf: u64,
    jti: String,
    name: String,
    video: VideoGrant,
}

/// Mint a `LiveKit` access token (HS256 JWT) against the local dev server's placeholder
/// `devkey`/`secret` credentials -- matches what `docker run ... livekit-server --dev` logs
/// on startup ("no keys provided, using placeholder keys").
#[allow(clippy::expect_used)]
fn mint_token(identity: &str, room: &str) -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock should be after the epoch")
        .as_secs();

    let claims = Claims {
        iss: DEV_API_KEY.to_string(),
        sub: identity.to_string(),
        iat: now,
        exp: now.checked_add(3600).unwrap_or(now),
        nbf: now,
        jti: identity.to_string(),
        name: identity.to_string(),
        video: VideoGrant {
            room: room.to_string(),
            room_join: true,
            can_publish: true,
            can_subscribe: true,
            can_publish_data: true,
        },
    };

    encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(DEV_API_SECRET.as_bytes())
            .expect("the HS256 secret is not empty"),
    )
    .expect("JWT encoding with a valid HS256 secret cannot fail")
}

/// Generate `duration_ms` of a 440Hz sine wave as 20ms interleaved-stereo f32 PCM chunks at
/// 48kHz -- Opus's native rate, matching what the real encoder always uses.
fn sine_wave_chunks(duration_ms: u32, freq_hz: f32) -> Vec<Vec<f32>> {
    const SAMPLE_RATE: u32 = 48_000;
    const CHUNK_MS: u32 = 20;
    // 48_000 * 20 / 1000, spelled as a literal rather than a const-eval'd `as usize` cast.
    const SAMPLES_PER_CHUNK: usize = 960;
    // 48_000 is a fixed compile-time constant well within f32's exact-integer range
    // (up to 2^24), so this conversion is lossless despite the general-purpose lint.
    #[allow(clippy::cast_precision_loss, clippy::as_conversions)]
    const SAMPLE_RATE_F32: f32 = SAMPLE_RATE as f32;

    let num_chunks = duration_ms / CHUNK_MS;
    let mut chunks = Vec::with_capacity(usize::try_from(num_chunks).unwrap_or(0));
    let mut sample_index: u32 = 0;

    for _ in 0..num_chunks {
        let mut chunk = Vec::with_capacity(SAMPLES_PER_CHUNK * 2);
        for _ in 0..SAMPLES_PER_CHUNK {
            let t =
                f32::from(u16::try_from(sample_index % SAMPLE_RATE).unwrap_or(0)) / SAMPLE_RATE_F32;
            let sample = (t * freq_hz * std::f32::consts::TAU).sin() * 0.5;
            chunk.push(sample); // left
            chunk.push(sample); // right
            sample_index = sample_index.wrapping_add(1);
        }
        chunks.push(chunk);
    }
    chunks
}

// Multi-threaded runtime, not the default single-threaded one: alice's signal-processing
// loop, bob's signal-processing loop, and this test function's own audio-sending loop all
// need to run with genuine parallelism. On a single cooperative thread, a long-running task
// (or one slow to yield) can starve the others -- e.g. the SFU renegotiating a subscriber's
// SDP mid-call needs that side's signal loop to be scheduled promptly to answer in time, or
// the SFU gives up ("negotiation timed out") and tears down the connection.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a local livekit-server (see module docs for the docker run command)"]
#[allow(clippy::unwrap_used, clippy::expect_used)]
async fn audio_survives_real_publish_subscribe_round_trip() {
    silence_speakers();
    let capture = LogCapture::new();
    capture.install_global();

    let room_name = format!(
        "elementium-test-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_millis()
    );

    let alice_token = mint_token("alice", &room_name);
    let bob_token = mint_token("bob", &room_name);

    let (mut alice, _alice_events) = LiveKitRoom::connect(
        SFU_URL,
        &alice_token,
        CorrelationId::new(),
        elementium_webrtc::EncryptionPolicy::ExplicitlyUnencrypted,
    )
    .await
    .expect("alice should connect to the local dev server");

    let (_bob, _bob_events) = LiveKitRoom::connect(
        SFU_URL,
        &bob_token,
        CorrelationId::new(),
        elementium_webrtc::EncryptionPolicy::ExplicitlyUnencrypted,
    )
    .await
    .expect("bob should connect to the local dev server");

    // Give both sides a moment to finish ICE/DTLS after the initial join before publishing.
    // NOTE: generous fixed delay, not event-driven -- SignalSender::send() is fire-and-forget
    // (enqueues to an unbounded channel, no delivery confirmation), so publishing too early
    // relative to the signaling connection's readiness could silently lose the AddTrack
    // message. If this test is still flaky at this delay, that's itself worth fixing for
    // real (either exposing a real "signaling ready" signal, or making publish_track's
    // caller-visible contract stronger), not just a test tuning problem.
    tokio::time::sleep(Duration::from_secs(3)).await;

    alice
        .publish_track(MediaTrackKey::microphone())
        .expect("publish_track should succeed");

    // Give the SFU time to process the AddTrack + renegotiate before we start sending media.
    tokio::time::sleep(Duration::from_secs(2)).await;

    let mut encoder =
        elementium_codec::OpusEncoder::new(48_000, 2).expect("Opus encoder should initialize");

    // 30 seconds, not a shorter window: on a machine with several network interfaces (LAN,
    // Docker bridges, a VPN, IPv6), the subscriber's ICE connectivity checks against every
    // candidate pair can genuinely take 10+ seconds to settle before any RTP can flow at
    // all -- confirmed empirically (a 6s window reliably produced zero decoded frames on such
    // a machine even though publish/SFU/subscribe signaling all completed correctly; 30s
    // reliably passes). This is a real property of ICE negotiation, not a arbitrary retry.
    for chunk in sine_wave_chunks(30_000, 440.0) {
        let frame = elementium_types::AudioFrame {
            sample_rate: 48_000,
            channels: 2,
            data: chunk,
            timestamp_us: 0,
        };
        if let Ok(packet) = encoder.encode(&frame) {
            let _ = alice.write_audio(MediaTrackKey::microphone(), packet).await;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Let the last few packets finish decoding on bob's side.
    tokio::time::sleep(Duration::from_millis(500)).await;

    let events = capture.events();
    let decode_failures: Vec<_> = events
        .iter()
        .filter(|e| e.message().is_some_and(|m| m.contains("Failed to decode")))
        .collect();
    assert!(
        decode_failures.is_empty(),
        "expected zero Opus decode failures on the receiving side, got: {decode_failures:?}"
    );

    let decode_successes: Vec<_> = events
        .iter()
        .filter(|e| {
            e.message()
                .is_some_and(|m| m.contains("Decoded inbound Opus audio frame"))
        })
        .collect();
    assert!(
        !decode_successes.is_empty(),
        "expected at least one successfully decoded inbound Opus audio frame on bob's side \
         (100 packets were sent; decode events log every 100th one) -- got none, meaning audio \
         never made it through the real publish/SFU/subscribe/decode path"
    );

    for event in &decode_successes {
        assert_eq!(event.field("decoded_sample_rate"), Some("48000"));
        assert_eq!(event.field("decoded_channels"), Some("2"));
    }
}

/// Encrypted H.264, published and subscribed by our own stack through the real SFU.
///
/// This is the instrument the H.264 investigation has lacked. A browser receiver rejects our
/// encrypted H.264 while accepting livekit's, and everything between has been eliminated:
/// the encryption is byte-correct against livekit's own worker, the SFU parses the stream
/// and counts both keyframes, and two browsers manage the same combination happily.
///
/// So the question is whether the stream is self-consistent. If our own depacketiser
/// reassembles it, the packets are well-formed by our own reckoning and the disagreement is
/// with Chrome specifically. If it does not, the fault is in our packetisation and can be
/// found here -- in Rust, in seconds, instead of through a browser.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the local SFU; run with --ignored"]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::as_conversions,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::too_many_lines
)]
async fn encrypted_h264_survives_our_own_publish_subscribe_round_trip() {
    silence_speakers();
    let capture = LogCapture::new();
    capture.install_global();

    let room_name = format!(
        "elementium-h264-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_millis()
    );

    let key = [0_u8; 32];
    let context = |identity: &str| {
        let ctx = elementium_e2ee::E2eeContext::new(elementium_e2ee::E2eeOptions::default());
        ctx.set_local_identity(identity);
        ctx.set_key(identity, 0, &key);
        // The receiver needs the sender's key under the *sender's* identity, which is how
        // every real participant learns it.
        ctx.set_key("alice", 0, &key);
        ctx
    };

    let (mut alice, _ae) = LiveKitRoom::connect(
        SFU_URL,
        &mint_token("alice", &room_name),
        CorrelationId::new(),
        elementium_webrtc::EncryptionPolicy::Encrypted(context("alice")),
    )
    .await
    .expect("alice connects");

    let (bob, _be) = LiveKitRoom::connect(
        SFU_URL,
        &mint_token("bob", &room_name),
        CorrelationId::new(),
        elementium_webrtc::EncryptionPolicy::Encrypted(context("bob")),
    )
    .await
    .expect("bob connects");

    tokio::time::sleep(Duration::from_secs(3)).await;
    let (width, height) = (320, 240);
    alice
        .publish_video_track(
            MediaTrackKey::camera(),
            elementium_codec::VideoCodec::H264,
            width,
            height,
        )
        .expect("publish the video track");
    tokio::time::sleep(Duration::from_secs(2)).await;

    let Ok(mut encoder) = elementium_codec::NegotiatedEncoder::new(
        elementium_codec::VideoCodec::H264,
        elementium_codec::EncoderConfig {
            width,
            height,
            bitrate_kbps: 1_000,
            max_framerate: 25,
        },
    ) else {
        eprintln!("skipping: no H.264 encoder on this machine");
        return;
    };

    for step in 0..500_u32 {
        let cols = width as usize;
        let rows = height as usize;
        let mut luma = vec![0_u8; cols * rows];
        for (i, px) in luma.iter_mut().enumerate() {
            let shift = (step as usize) * 4;
            let block = (i % cols + shift) / 16 + (i / cols) / 16;
            *px = if block.is_multiple_of(2) { 210 } else { 30 };
        }
        let chroma = (cols / 2) * (rows / 2);
        if let Some(frame) = elementium_types::I420Frame::from_planes(
            width,
            height,
            &luma,
            &vec![100; chroma],
            &vec![150; chroma],
            0,
        ) && let Ok(packets) = elementium_codec::VideoEncoder::encode(&mut encoder, &frame)
        {
            for packet in packets {
                let _ = alice
                    .write_video(
                        MediaTrackKey::camera(),
                        packet.data,
                        elementium_codec::VideoCodec::H264,
                    )
                    .await;
            }
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    tokio::time::sleep(Duration::from_millis(500)).await;

    // A decoded picture on an inbound video track is the whole assertion: it means the
    // packets were reassembled, the frame decrypted, and the picture decoded, by our own code
    // end to end through a real SFU.
    let decoded: u64 = bob
        .video_router()
        .inbound_tracks()
        .iter()
        .filter(|t| t.count.is_video)
        .map(|t| t.count.decoded)
        .sum();
    let events = capture.events();
    let dropped: Vec<_> = events
        .iter()
        .filter(|e| {
            e.message()
                .is_some_and(|m| m.contains("E2EE dropping inbound"))
        })
        .collect();
    eprintln!(
        "decoded pictures: {decoded}, inbound E2EE drops: {}",
        dropped.len()
    );
    assert!(
        decoded > 0,
        "no H.264 picture was decoded; {} inbound E2EE drops",
        dropped.len()
    );
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdminGrant {
    room: String,
    room_admin: bool,
}

#[derive(Serialize)]
struct AdminClaims {
    iss: String,
    sub: String,
    exp: u64,
    nbf: u64,
    video: AdminGrant,
}

/// The track sources the SFU itself lists for `identity` in `room`, through its
/// `RoomService` API: what every other client, Element included, is told the participant
/// publishes.
#[allow(clippy::expect_used, clippy::unwrap_used, clippy::indexing_slicing)]
async fn published_sources(room: &str, identity: &str) -> Vec<String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs();
    let token = encode(
        &Header::new(Algorithm::HS256),
        &AdminClaims {
            iss: DEV_API_KEY.to_owned(),
            sub: "admin".to_owned(),
            exp: now.checked_add(600).unwrap_or(now),
            nbf: now,
            video: AdminGrant {
                room: room.to_owned(),
                room_admin: true,
            },
        },
        &EncodingKey::from_secret(DEV_API_SECRET.as_bytes()).expect("secret"),
    )
    .expect("token");
    let body = serde_json::json!({ "room": room }).to_string();
    let request = format!(
        "POST /twirp/livekit.RoomService/ListParticipants HTTP/1.1\r\nHost: 127.0.0.1\r\n\
         Authorization: Bearer {token}\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = tokio::net::TcpStream::connect("127.0.0.1:7880")
        .await
        .expect("the local SFU is listening");
    stream.write_all(request.as_bytes()).await.expect("send");
    let mut response = String::new();
    stream.read_to_string(&mut response).await.expect("read");
    let json = response
        .split_once("\r\n\r\n")
        .map(|(_, body)| body)
        .expect("an HTTP body");
    let listing: serde_json::Value = serde_json::from_str(json).expect("JSON");
    listing["participants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["identity"] == identity)
        .flat_map(|p| p["tracks"].as_array().cloned().unwrap_or_default())
        .map(|t| t["source"].as_str().unwrap_or("CAMERA").to_owned())
        .collect()
}

/// Stopping a screen share has to take the track off the SFU, not mute it: a muted share
/// stays in the participant's track list, and Element keeps its tile up, black, until the
/// sharer leaves. Starting again afterwards has to publish a track the SFU confirms, and
/// stopping that one has to remove it too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs the local SFU; run with --ignored"]
#[allow(clippy::expect_used)]
async fn a_stopped_screen_share_leaves_the_sfu_and_can_start_again() {
    silence_speakers();
    let room_name = format!(
        "elementium-unpublish-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_millis()
    );
    let (mut alice, _ae) = LiveKitRoom::connect(
        SFU_URL,
        &mint_token("alice", &room_name),
        CorrelationId::new(),
        elementium_webrtc::EncryptionPolicy::ExplicitlyUnencrypted,
    )
    .await
    .expect("alice connects");
    let screen = MediaTrackKey::screen_share();
    let shares = || async {
        published_sources(&room_name, "alice")
            .await
            .iter()
            .filter(|s| *s == "SCREEN_SHARE")
            .count()
    };

    alice
        .publish_video_track(screen, elementium_codec::VideoCodec::Vp8, 1280, 720)
        .expect("publish the screen");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(shares().await, 1, "the share is published");

    alice.unpublish_track(screen).expect("stop the share");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(shares().await, 0, "a stopped share is gone from the SFU");

    alice
        .publish_video_track(screen, elementium_codec::VideoCodec::Vp8, 1280, 720)
        .expect("share again");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(shares().await, 1, "the second share is published");

    alice
        .unpublish_track(screen)
        .expect("stop the second share");
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(shares().await, 0, "the second share is gone too");
}

/// Send `steps` frames of a moving VP8 test pattern on `alice`'s screen share, 25 a second.
#[allow(clippy::as_conversions, clippy::arithmetic_side_effects)]
async fn send_screen_frames(
    alice: &LiveKitRoom,
    encoder: &mut elementium_codec::NegotiatedEncoder,
    (width, height): (u32, u32),
    steps: std::ops::Range<u32>,
) {
    let (cols, rows) = (width as usize, height as usize);
    let chroma = (cols / 2) * (rows / 2);
    for step in steps {
        let luma: Vec<u8> = (0..cols * rows)
            .map(|i| {
                let block = (i % cols + step as usize * 4) / 16 + (i / cols) / 16;
                if block.is_multiple_of(2) { 210 } else { 30 }
            })
            .collect();
        if let Some(frame) = elementium_types::I420Frame::from_planes(
            width,
            height,
            &luma,
            &vec![100; chroma],
            &vec![150; chroma],
            0,
        ) && let Ok(packets) = elementium_codec::VideoEncoder::encode(encoder, &frame)
        {
            for packet in packets {
                let _ = alice
                    .write_video(
                        MediaTrackKey::screen_share(),
                        packet.data,
                        elementium_codec::VideoCodec::Vp8,
                    )
                    .await;
            }
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

/// Video pictures `room` has decoded so far, over every inbound track.
fn decoded_pictures(room: &LiveKitRoom) -> u64 {
    room.video_router()
        .inbound_tracks()
        .iter()
        .filter(|t| t.count.is_video)
        .map(|t| t.count.decoded)
        .sum()
}

/// A share nobody watches is left unsubscribed; watching it must then bring its pictures.
/// This is the "Watch screen shows a black box" bug: the subscribe went out, but no picture
/// ever came.
#[tokio::test]
#[ignore = "needs the local SFU; run with --ignored"]
#[allow(clippy::expect_used)]
async fn watching_an_unwatched_share_brings_its_pictures() {
    silence_speakers();
    let room_name = format!(
        "elementium-watch-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_millis()
    );
    let connect = |identity: &'static str| {
        let token = mint_token(identity, &room_name);
        async move {
            LiveKitRoom::connect(
                SFU_URL,
                &token,
                CorrelationId::new(),
                elementium_webrtc::EncryptionPolicy::ExplicitlyUnencrypted,
            )
            .await
            .expect("connects")
        }
    };
    let (mut alice, _ae) = connect("alice").await;
    let size = (320, 240);
    alice
        .publish_video_track(
            MediaTrackKey::screen_share(),
            elementium_codec::VideoCodec::Vp8,
            size.0,
            size.1,
        )
        .expect("publish the screen");
    let (bob, _be) = connect("bob").await;

    let Ok(mut encoder) = elementium_codec::NegotiatedEncoder::new(
        elementium_codec::VideoCodec::Vp8,
        elementium_codec::EncoderConfig {
            width: size.0,
            height: size.1,
            bitrate_kbps: 500,
            max_framerate: 25,
        },
    ) else {
        eprintln!("skipping: no VP8 encoder on this machine");
        return;
    };

    send_screen_frames(&alice, &mut encoder, size, 0..100).await;
    let unwatched = decoded_pictures(&bob);
    eprintln!("decoded while unwatched: {unwatched}");

    bob.video_router().set_share_audio_heard("alice", true);
    bob.share_subscriptions().sync();
    send_screen_frames(&alice, &mut encoder, size, 100..300).await;
    let watched = decoded_pictures(&bob) - unwatched;
    eprintln!("decoded once watched: {watched}");
    assert!(watched > 0, "watching the share brought no pictures");
}
