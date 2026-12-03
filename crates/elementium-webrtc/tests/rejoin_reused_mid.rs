//! A participant who drops out and rejoins must be heard and seen again at once.
//!
//! When someone rejoins, the SFU sends their new tracks on the mids their old tracks used,
//! with new SSRCs announced up front (`a=ssrc` in the renegotiated offer). The new SSRCs
//! start their own sequence numbers, usually far below where the old ones stopped. str0m
//! 0.26.0 kept the old depacketizing buffers for a mid when the SSRC was swapped this way
//! and dropped every new packet as already played, so the rejoined participant stayed
//! silent and frozen until their sequence numbers overtook the old ones (minutes, or
//! never). `vendor/str0m` carries the fix; these tests fail without it.
//!
//! Two str0m peers are wired back to back in memory, no network and no sound: the payloads
//! are never decoded.

// Test setup failing loudly beats a green test that asserted nothing, and the sequence and
// timestamp arithmetic stays far from overflow; the workspace's bans target shipping paths.
#![allow(clippy::expect_used, clippy::panic, clippy::arithmetic_side_effects)]

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use elementium_codec::VideoCodec;
use elementium_types::{PlaintextMedia, WireMedia};
use elementium_webrtc::keyframe_needs::{KeyframeNeeds, decrypt_inbound};
use elementium_webrtc::peer_connection::{PcEvent, PeerConnectionInner, create_peer_connection};
use elementium_webrtc::{E2eeContext, E2eeOptions};
use std::sync::Arc;
use str0m::format::{Codec, PayloadParams};
use str0m::media::{MediaKind, Mid};
use str0m::net::Receive;
use str0m::rtp::{RtpWrite, Ssrc};
use str0m::{Candidate, Event, Input, Output, Rtc};

/// Simulated time each pump step advances; small enough for DTLS and ICE retransmits.
const STEP: Duration = Duration::from_millis(5);

struct Peer {
    rtc: Rtc,
    received: Vec<u64>,
    /// Video frames depacketized here: (payload, contiguous with the frame before).
    frames: Vec<(Vec<u8>, bool)>,
    /// Keyframe asks that arrived from the other peer.
    keyframe_requests: usize,
}

struct Pair {
    sender: Peer,
    receiver: Peer,
    now: Instant,
}

impl Pair {
    /// `sender` writes RTP directly; `receiver` depacketizes into frames, like Photon does.
    fn connect() -> Self {
        let now = Instant::now();
        let mut sender = Rtc::builder().set_rtp_mode(true).build(now);
        let mut receiver = Rtc::builder().build(now);

        let a = Candidate::host((Ipv4Addr::new(10, 0, 0, 1), 1000).into(), "udp").expect("host a");
        let b = Candidate::host((Ipv4Addr::new(10, 0, 0, 2), 2000).into(), "udp").expect("host b");
        sender.add_local_candidate(a.clone());
        sender.add_remote_candidate(b.clone());
        receiver.add_local_candidate(b);
        receiver.add_remote_candidate(a);

        let fingerprint_s = sender.direct_api().local_dtls_fingerprint().clone();
        let fingerprint_r = receiver.direct_api().local_dtls_fingerprint().clone();
        sender.direct_api().set_remote_fingerprint(fingerprint_r);
        receiver.direct_api().set_remote_fingerprint(fingerprint_s);
        let creds_s = sender.direct_api().local_ice_credentials();
        let creds_r = receiver.direct_api().local_ice_credentials();
        sender.direct_api().set_remote_ice_credentials(creds_r);
        receiver.direct_api().set_remote_ice_credentials(creds_s);
        sender.direct_api().set_ice_controlling(true);
        receiver.direct_api().set_ice_controlling(false);
        sender.direct_api().start_dtls(true).expect("sender dtls");
        receiver
            .direct_api()
            .start_dtls(false)
            .expect("receiver dtls");

        let mut pair = Self {
            sender: Peer {
                rtc: sender,
                received: Vec::new(),
                frames: Vec::new(),
                keyframe_requests: 0,
            },
            receiver: Peer {
                rtc: receiver,
                received: Vec::new(),
                frames: Vec::new(),
                keyframe_requests: 0,
            },
            now,
        };
        for _ in 0..2000 {
            if pair.sender.rtc.is_connected() && pair.receiver.rtc.is_connected() {
                return pair;
            }
            pair.pump();
        }
        panic!("peers never connected");
    }

    /// Drain both peers' output, deliver what each transmitted to the other, then advance time.
    fn pump(&mut self) {
        let to_receiver = drain(&mut self.sender);
        let to_sender = drain(&mut self.receiver);
        deliver(&mut self.receiver.rtc, self.now, &to_receiver);
        deliver(&mut self.sender.rtc, self.now, &to_sender);
        self.now += STEP;
        for peer in [&mut self.sender, &mut self.receiver] {
            peer.rtc
                .handle_input(Input::Timeout(self.now))
                .expect("timeout input");
        }
    }

    fn payload_params(&self, codec: Codec) -> PayloadParams {
        self.sender
            .rtc
            .codec_config()
            .find(|p| p.spec().codec == codec)
            .copied()
            .expect("codec enabled by default")
    }

    /// Declare `mid` on both sides, as a=mid/a=ssrc in an SDP exchange would.
    fn declare(&mut self, mid: Mid, kind: MediaKind, ssrc: Ssrc) {
        self.sender.rtc.direct_api().declare_media(mid, kind);
        self.sender
            .rtc
            .direct_api()
            .declare_stream_tx(ssrc, None, mid, None);
        self.receiver.rtc.direct_api().declare_media(mid, kind);
        self.receiver
            .rtc
            .direct_api()
            .expect_stream_rx(ssrc, None, mid, None);
    }

    /// The rejoin: the sender's mid gets a new SSRC, and the receiver is told about it up
    /// front, the way an `a=ssrc` line in a renegotiated offer tells it.
    fn replace_sender(&mut self, mid: Mid, ssrc: Ssrc) {
        self.sender
            .rtc
            .direct_api()
            .reset_stream_tx(mid, None, ssrc, None)
            .expect("reset tx");
        self.receiver
            .rtc
            .direct_api()
            .expect_stream_rx(ssrc, None, mid, None);
        self.receiver.received.clear();
    }

    /// Send one single-packet frame and let it arrive.
    fn send(&mut self, mid: Mid, codec: Codec, seq: u64, timestamp: u32, payload: &[u8]) {
        let pt = self.payload_params(codec).pt();
        let at = self.now;
        self.sender
            .rtc
            .direct_api()
            .stream_tx_by_mid(mid, None)
            .expect("send stream on mid")
            .write_rtp(RtpWrite::new(pt, seq.into(), timestamp, at, payload).marker(true));
        for _ in 0..20 {
            self.pump();
        }
    }
}

fn drain(peer: &mut Peer) -> Vec<str0m::net::Transmit> {
    let mut out = Vec::new();
    loop {
        match peer.rtc.poll_output().expect("poll_output") {
            Output::Timeout(_) => return out,
            Output::Transmit(t) => out.push(t),
            Output::Event(Event::MediaData(data)) => {
                // Single-packet frames: the range is one sequence number.
                peer.received.push(**data.seq_range.end());
                peer.frames.push((data.data.to_vec(), data.contiguous));
            }
            Output::Event(Event::KeyframeRequest(_)) => {
                peer.keyframe_requests += 1;
            }
            Output::Event(_) => {}
        }
    }
}

fn deliver(rtc: &mut Rtc, now: Instant, packets: &[str0m::net::Transmit]) {
    for t in packets {
        let receive = Receive::try_from(t).expect("transmit parses as a receive");
        rtc.handle_input(Input::Receive(now, receive))
            .expect("receive input");
    }
}

/// Five frames from the original sender, then the sender is replaced with one whose
/// sequence numbers start lower. Returns what the receiver got from the replacement.
fn rejoin(kind: MediaKind, codec: Codec, ts_step: u32, payload: &[u8]) -> Vec<u64> {
    let mut pair = Pair::connect();
    let mid: Mid = "m0".into();
    pair.declare(mid, kind, 1111.into());

    for i in 0..5_u32 {
        pair.send(mid, codec, 40_000 + u64::from(i), ts_step * i, payload);
    }
    assert!(
        pair.receiver.received.contains(&40_004),
        "the original sender is delivered (the harness works): got {:?}",
        pair.receiver.received
    );

    pair.replace_sender(mid, 2222.into());
    for i in 0..5_u32 {
        pair.send(
            mid,
            codec,
            100 + u64::from(i),
            500_000 + ts_step * i,
            payload,
        );
    }
    pair.receiver.received.clone()
}

/// The SSRCs an SDP announces for its one media section: the main one, then its RTX.
fn announced_ssrcs(sdp: &str) -> (u32, Option<u32>) {
    let numbers = |line: &str| -> Vec<u32> {
        line.split([':', ' '])
            .filter_map(|word| word.parse().ok())
            .collect()
    };
    if let Some(group) = sdp.lines().find(|l| l.starts_with("a=ssrc-group:FID")) {
        let pair = numbers(group);
        return (*pair.first().expect("FID main"), pair.get(1).copied());
    }
    let line = sdp
        .lines()
        .find(|l| l.starts_with("a=ssrc:"))
        .expect("the offer announces an SSRC");
    (*numbers(line).first().expect("ssrc"), None)
}

/// A keyframe ask goes to "the receive stream of the mid". When the SFU reuses a mid for a
/// rejoined participant and announces the new SSRC with `a=ssrc`, str0m 0.26.0 added a
/// second receive stream for the mid and kept the old one, and which of the two an ask was
/// addressed to depended on hash order: the PLI for the rejoined participant could go to
/// the SSRC nobody sends on any more, and be ignored. The mid must be left with the new
/// sender's stream alone. Fails without the `vendor/str0m` change.
#[test]
fn a_reused_mid_keeps_only_its_new_senders_receive_stream() {
    let now = Instant::now();
    let mut sfu = Rtc::new(now);
    let mut change = sfu.sdp_api();
    let mid = change.add_media(
        MediaKind::Video,
        str0m::media::Direction::SendOnly,
        None,
        None,
        None,
    );
    let (offer, _pending) = change.apply().expect("an offer with one video section");
    let first = offer.to_sdp_string();
    let (old_main, old_rtx) = announced_ssrcs(&first);

    let mut receiver = Rtc::new(now);
    receiver
        .sdp_api()
        .accept_offer(offer)
        .expect("the first offer is accepted");
    assert_eq!(
        receiver
            .direct_api()
            .stream_rx_by_mid(mid, None)
            .map(|s| s.ssrc()),
        Some(Ssrc::from(old_main)),
        "the announced SSRC is expected up front (the harness works)"
    );

    // The rejoin: the same section, announcing other SSRCs.
    let (new_main, new_rtx) = (old_main ^ 0x5555, old_rtx.map(|rtx| rtx ^ 0x5555));
    let second: String = first
        .lines()
        .map(|line| {
            let mut line = line.to_owned();
            if line.starts_with("a=ssrc") {
                line = line.replace(&old_main.to_string(), &new_main.to_string());
                if let (Some(old), Some(new)) = (old_rtx, new_rtx) {
                    line = line.replace(&old.to_string(), &new.to_string());
                }
            }
            line + "\r\n"
        })
        .collect();
    let offer = str0m::change::SdpOffer::from_sdp_string(&second).expect("the offer parses");
    receiver
        .sdp_api()
        .accept_offer(offer)
        .expect("the renegotiated offer is accepted");

    let mut api = receiver.direct_api();
    assert!(
        api.stream_rx(&Ssrc::from(old_main)).is_none(),
        "the previous sender's receive stream is still there to take the keyframe ask"
    );
    assert_eq!(
        api.stream_rx_by_mid(mid, None).map(|s| s.ssrc()),
        Some(Ssrc::from(new_main)),
        "the mid's receive stream is the new sender's"
    );
}

#[test]
fn a_rejoined_participants_audio_on_a_reused_mid_is_heard() {
    // A minimal Opus TOC + two bytes: one 20 ms frame, never decoded here.
    let got = rejoin(MediaKind::Audio, Codec::Opus, 960, &[0xfc, 0x01, 0x02]);
    assert!(got.contains(&104), "replacement audio dropped: got {got:?}");
}

#[test]
fn a_rejoined_participants_video_on_a_reused_mid_is_shown() {
    // VP8 payload descriptor (start of partition 0) and a keyframe header, never decoded.
    let got = rejoin(
        MediaKind::Video,
        Codec::Vp8,
        3000,
        &[
            0x10, 0x50, 0x01, 0x00, 0x9d, 0x01, 0x2a, 0x10, 0x00, 0x10, 0x00,
        ],
    );
    assert!(got.contains(&104), "replacement video dropped: got {got:?}");
}

/// The receiving half of Photon's subscriber loop, on the in-memory pair: every frame the
/// receiver depacketized goes through decryption and the keyframe bookkeeping, with the
/// receiver's `Rtc` standing in the connection for the time of the call so that an ask is
/// sent by it. Returns how many frames came out readable.
fn receive_as_photon(
    pair: &mut Pair,
    pc: &mut PeerConnectionInner,
    e2ee: &E2eeContext,
    mid: Mid,
) -> usize {
    let mut readable = 0;
    std::mem::swap(&mut pc.rtc, &mut pair.receiver.rtc);
    for (data, contiguous) in std::mem::take(&mut pair.receiver.frames) {
        let event = PcEvent::VideoData {
            mid: mid.to_string(),
            data: WireMedia::from_network(data),
            codec: VideoCodec::Vp8,
            contiguous,
        };
        if decrypt_inbound(pc, event, Some(e2ee), pair.now).is_some() {
            readable += 1;
        }
    }
    std::mem::swap(&mut pc.rtc, &mut pair.receiver.rtc);
    // Let the ask, if one was made, reach the sender.
    for _ in 0..20 {
        pair.pump();
    }
    readable
}

/// A VP8 frame as the sender's packetizer would send it: the one-byte payload descriptor
/// (start of partition 0), then the encrypted frame.
fn encrypted_vp8(e2ee: &E2eeContext, keyframe: bool) -> Vec<u8> {
    // Bit 0 of the frame tag is 0 for a keyframe (RFC 6386 section 9.1). Never decoded.
    let tag = if keyframe { 0x10 } else { 0x11 };
    let frame = PlaintextMedia::from_encoder([&[tag; 10][..], b"picture-bytes"].concat());
    let wire = e2ee
        .encrypt_frame(&frame, elementium_e2ee::MediaKind::VideoVp8)
        .expect("the sender has its own key");
    [&[0x10_u8][..], wire.as_bytes()].concat()
}

/// Someone joins and the SFU forwards their first keyframe before their key has reached
/// us: the keyframe is dropped, and the frames after it decrypt but build on a picture we
/// never had. Their tile stayed black, with working audio, until their encoder happened to
/// send another keyframe. The receiver has to ask for one as soon as it can read the stream.
#[test]
fn a_keyframe_that_arrived_before_its_key_is_asked_for_again() {
    const KEY: &[u8] = b"test-key-material-1234567890abc";
    let mut pair = Pair::connect();
    let mid: Mid = "v0".into();
    pair.declare(mid, MediaKind::Video, 1111.into());

    let alice = E2eeContext::new(E2eeOptions::default());
    alice.set_local_identity("alice");
    alice.set_key("alice", 0, KEY);
    let ours = E2eeContext::new(E2eeOptions::default());
    let mut pc = create_peer_connection("sub".to_owned());
    pc.keyframe_needs = Some(Arc::new(KeyframeNeeds::default()));

    // The keyframe, then a frame built on it, both before alice's key is known here.
    pair.send(mid, Codec::Vp8, 100, 0, &encrypted_vp8(&alice, true));
    pair.send(mid, Codec::Vp8, 101, 3000, &encrypted_vp8(&alice, false));
    assert_eq!(
        receive_as_photon(&mut pair, &mut pc, &ours, mid),
        0,
        "nothing is readable without the key (the harness works)"
    );
    assert_eq!(
        pair.sender.keyframe_requests, 0,
        "a keyframe we could not read either is not worth asking for"
    );

    // The key arrives. The next frame is readable, and useless without the keyframe.
    ours.set_key("alice", 0, KEY);
    pair.send(mid, Codec::Vp8, 102, 6000, &encrypted_vp8(&alice, false));
    assert_eq!(receive_as_photon(&mut pair, &mut pc, &ours, mid), 1);
    assert_eq!(
        pair.sender.keyframe_requests, 1,
        "the sender was asked for a new keyframe"
    );

    // The sender answers with a keyframe, and that is the end of it.
    pair.send(mid, Codec::Vp8, 103, 9000, &encrypted_vp8(&alice, true));
    for i in 0..300_u32 {
        let (seq, timestamp) = (104 + u64::from(i), 12_000 + 3000 * i);
        pair.send(mid, Codec::Vp8, seq, timestamp, &encrypted_vp8(&alice, false));
    }
    assert_eq!(receive_as_photon(&mut pair, &mut pc, &ours, mid), 301);
    assert_eq!(
        pair.sender.keyframe_requests, 1,
        "nothing more is asked once the keyframe has arrived"
    );
}
