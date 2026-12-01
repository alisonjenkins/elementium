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
            },
            receiver: Peer {
                rtc: receiver,
                received: Vec::new(),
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
