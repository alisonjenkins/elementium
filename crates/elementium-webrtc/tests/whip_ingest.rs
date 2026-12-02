//! OBS over WHIP, end to end on loopback, with str0m standing in for OBS.
//!
//! The client below does what OBS's WHIP output does: offers send-only H.264 and Opus,
//! POSTs the offer with a bearer token, applies the answer, and streams. The test then reads
//! what `WhipIngest` yields and checks it is the access units that went in, byte for byte:
//! nothing was decoded, re-encoded or reframed on the way.

#![cfg(feature = "whip-ingest")]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use elementium_codec::h264_slice_header::move_pps_id_into_the_clear;
use elementium_platform::call_media::TrackKind;
use elementium_platform::encoded_share::{EncodedMedia, EncodedShareEnd, EncodedShareSource};
use elementium_webrtc::whip::gate::{annex_b_units, essential_units, inspect};
use elementium_webrtc::whip::session::SessionConfig;
use elementium_webrtc::whip::{WhipIngest, WhipToken};
use str0m::change::{SdpAnswer, SdpPendingOffer};
use str0m::format::Codec;
use str0m::media::{Direction, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpStream, UdpSocket};

const TOKEN: &str = "test-token-0123456789";

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A failed check as a test error: the workspace forbids panics in functions returning
/// `Result`, and every test here uses `?` for setup.
fn check(ok: bool, what: impl Into<String>) -> TestResult {
    if ok { Ok(()) } else { Err(what.into().into()) }
}

fn check_eq<T: PartialEq + std::fmt::Debug>(got: &T, want: &T, what: &str) -> TestResult {
    check(got == want, format!("{what}: got {got:?}, want {want:?}"))
}

fn fixture_access_units() -> Vec<Vec<u8>> {
    let path = format!(
        "{}/tests/fixtures/whip/baseline-1080p.h264",
        env!("CARGO_MANIFEST_DIR")
    );
    let stream = std::fs::read(path).unwrap_or_default();
    let mut units: Vec<Vec<u8>> = Vec::new();
    let mut current: Vec<u8> = Vec::new();
    let mut has_slice = false;
    for nal in annex_b_units(&stream) {
        let kind = nal.first().map_or(0, |h| h & 0x1f);
        let first_mb_zero = nal.get(1).is_some_and(|b| b & 0x80 != 0);
        if matches!(kind, 1 | 5) && first_mb_zero && has_slice {
            units.push(std::mem::take(&mut current));
            has_slice = false;
        }
        current.extend_from_slice(&[0, 0, 0, 1]);
        current.extend_from_slice(nal);
        has_slice |= matches!(kind, 1 | 5);
    }
    units.push(current);
    units
}

/// The stand-in for OBS: a str0m peer on its own loopback socket.
struct Obs {
    rtc: Rtc,
    socket: UdpSocket,
    local: SocketAddr,
    video: Mid,
    audio: Mid,
}

impl Obs {
    async fn new() -> Result<(Self, String, SdpPendingOffer), Box<dyn std::error::Error>> {
        Self::on(IpAddr::V4(Ipv4Addr::LOCALHOST)).await
    }

    /// An OBS whose socket is bound to `ip`, as OBS's ICE agent binds its LAN candidate.
    async fn on(ip: IpAddr) -> Result<(Self, String, SdpPendingOffer), Box<dyn std::error::Error>> {
        let socket = UdpSocket::bind(SocketAddr::new(ip, 0)).await?;
        let local = socket.local_addr()?;
        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_h264(true)
            .enable_opus(true, false)
            .build(Instant::now());
        if let Ok(candidate) = Candidate::host(local, "udp") {
            rtc.add_local_candidate(candidate);
        }
        let mut api = rtc.sdp_api();
        let audio = api.add_media(MediaKind::Audio, Direction::SendOnly, None, None, None);
        let video = api.add_media(MediaKind::Video, Direction::SendOnly, None, None, None);
        let (offer, pending) = api.apply().ok_or("str0m made no offer")?;
        Ok((
            Self {
                rtc,
                socket,
                local,
                video,
                audio,
            },
            offer.to_sdp_string(),
            pending,
        ))
    }

    /// Run str0m until it has nothing to send, then read for up to `wait`.
    async fn pump(&mut self, wait: Duration) -> bool {
        let mut connected = false;
        loop {
            let _ = self.rtc.handle_input(Input::Timeout(Instant::now()));
            match self.rtc.poll_output() {
                Ok(Output::Transmit(t)) => {
                    let _ = self.socket.send_to(&t.contents, t.destination).await;
                }
                Ok(Output::Event(Event::Connected)) => connected = true,
                Ok(Output::Event(_)) => {}
                Ok(Output::Timeout(_)) | Err(_) => break,
            }
        }
        let mut buf = vec![0_u8; 2000];
        if let Ok(Ok((len, source))) =
            tokio::time::timeout(wait, self.socket.recv_from(&mut buf)).await
            && let Ok(contents) = buf.get(..len).unwrap_or_default().try_into()
        {
            let input = Input::Receive(
                Instant::now(),
                Receive {
                    proto: Protocol::Udp,
                    source,
                    destination: self.local,
                    contents,
                },
            );
            let _ = self.rtc.handle_input(input);
        }
        connected
    }

    fn send(&mut self, mid: Mid, codec: Codec, rtp: u64, hz: u32, data: &[u8]) -> bool {
        let Some(writer) = self.rtc.writer(mid) else {
            return false;
        };
        let Some(pt) = writer
            .payload_params()
            .find(|p| p.spec().codec == codec)
            .map(str0m::format::PayloadParams::pt)
        else {
            return false;
        };
        writer
            .write(
                pt,
                Instant::now(),
                MediaTime::new(
                    rtp,
                    str0m::media::Frequency::new(hz).unwrap_or(str0m::media::Frequency::NINETY_KHZ),
                ),
                data.to_vec(),
            )
            .is_ok()
    }
}

/// POST the offer the way OBS does; returns status and body.
async fn post_offer(port: u16, token: &str, sdp: &str) -> (u16, String) {
    let Ok(mut stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await else {
        return (0, String::new());
    };
    let request = format!(
        "POST /whip HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/sdp\r\nContent-Length: {}\r\n\r\n{sdp}",
        sdp.len()
    );
    let _ = stream.write_all(request.as_bytes()).await;
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response).await;
    let status = response
        .get(9..12)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let body = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b.to_owned())
        .unwrap_or_default();
    (status, body)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|l| l.local_addr())
        .map_or(0, |a| a.port())
}

async fn next_within(ingest: &WhipIngest, wait: Duration) -> Option<EncodedMedia> {
    tokio::time::timeout(wait, ingest.next())
        .await
        .ok()
        .flatten()
}

/// The whole path: offer, answer, connect, stream; frames out are the frames in, bar the
/// keyframe fix-up for encryption.
#[tokio::test]
async fn obs_frames_come_out_byte_identical() -> TestResult {
    let port = free_port();
    let ingest = WhipIngest::arm(port, WhipToken::from_secret(TOKEN.to_owned())).await;
    let ingest = ingest?;
    let (mut obs, offer, pending) = Obs::new().await?;

    let (status, answer) = post_offer(port, TOKEN, &offer).await;
    check_eq(&status, &201, &answer)?;
    let answer = SdpAnswer::from_sdp_string(&answer)?;
    obs.rtc.sdp_api().accept_answer(pending, answer)?;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut connected = false;
    while !connected && Instant::now() < deadline {
        connected = obs.pump(Duration::from_millis(10)).await;
    }
    check(connected, "ICE/DTLS never connected on loopback")?;

    let units = fixture_access_units();
    check_eq(&units.len(), &3, "fixture pictures")?;
    let (video, audio) = (obs.video, obs.audio);
    for (n, unit) in (0_u64..).zip(&units) {
        check(
            obs.send(video, Codec::H264, n * 3000, 90_000, unit),
            "write video",
        )?;
        check(
            obs.send(audio, Codec::Opus, n * 960, 48_000, &[0xfc, 0xff, 0xfe]),
            "write audio",
        )?;
        obs.pump(Duration::from_millis(5)).await;
    }

    let mut got_video = Vec::new();
    let mut got_audio = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while got_video.len() < units.len() && Instant::now() < deadline {
        obs.pump(Duration::from_millis(5)).await;
        while let Some(frame) = next_within(&ingest, Duration::from_millis(5)).await {
            match frame.track {
                TrackKind::Screen => {
                    got_video.push((frame.keyframe, frame.data.as_bytes().to_vec()));
                }
                TrackKind::ScreenAudio => got_audio += 1,
                TrackKind::Camera | TrackKind::Microphone => {}
            }
        }
    }
    // x264 writes IDR slices as `slice_type` 7, which end-to-end encryption would hide the
    // PPS id behind; the keyframe comes out with exactly that rewritten, and nothing else.
    let frame_num_bits = units
        .first()
        .and_then(|u| inspect(u).ok())
        .and_then(|au| au.sps)
        .and_then(|sps| sps.frame_num_bits);
    check_eq(&frame_num_bits, &Some(4), "x264's log2_max_frame_num")?;
    // x264's first picture also carries its "x264 - core" SEI, which is not sent on.
    let keyframe = units
        .first()
        .map(|u| essential_units(u).map_or_else(|| u.clone(), |(kept, _)| kept))
        .zip(frame_num_bits)
        .and_then(|(u, bits)| move_pps_id_into_the_clear(&u, bits));
    check(
        keyframe.is_some(),
        "the x264 keyframe needed its PPS id moved",
    )?;
    let expected: Vec<(bool, Vec<u8>)> = units
        .iter()
        .enumerate()
        .map(|(i, u)| match (i, &keyframe) {
            (0, Some(k)) => (true, k.clone()),
            _ => (i == 0, u.clone()),
        })
        .collect();
    check_eq(
        &got_video,
        &expected,
        "video passes through with only the keyframe's SEI dropped and slice header changed",
    )?;
    check(got_audio > 0, "Opus came through as share audio")?;
    check_eq(&ingest.size(), &Some((1920, 1080)), "size from the SPS")?;
    Ok(())
}

/// This machine's address on its LAN, if it has one: the address a socket would send from.
fn lan_address() -> Option<IpAddr> {
    let probe = std::net::UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // Connecting a UDP socket sends nothing; it only picks the route.
    probe.connect((Ipv4Addr::new(192, 0, 2, 1), 9)).ok()?;
    let ip = probe.local_addr().ok()?.ip();
    (!ip.is_loopback() && !ip.is_unspecified()).then_some(ip)
}

/// OBS offers only its LAN candidates and sends from them, so its datagrams reach the loopback
/// endpoint with this machine's LAN address as their source. They are this machine's, so the
/// session connects and the stream comes through.
#[tokio::test]
async fn obs_sending_from_its_lan_address_connects() -> TestResult {
    let Some(lan) = lan_address() else {
        eprintln!("no LAN address here; nothing to check");
        return Ok(());
    };
    let port = free_port();
    let ingest = WhipIngest::arm(port, WhipToken::from_secret(TOKEN.to_owned())).await?;
    let (mut obs, offer, pending) = Obs::on(lan).await?;
    let (status, answer) = post_offer(port, TOKEN, &offer).await;
    check_eq(&status, &201, &answer)?;
    // OBS's agent may never pair its LAN socket with loopback, so the answer meets it on its
    // own address too.
    check(
        answer
            .lines()
            .any(|l| l.starts_with("a=candidate") && l.contains(&format!(" {lan} "))),
        format!("a candidate on {lan} in the answer"),
    )?;
    obs.rtc
        .sdp_api()
        .accept_answer(pending, SdpAnswer::from_sdp_string(&answer)?)?;

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut connected = false;
    while !connected && Instant::now() < deadline {
        connected = obs.pump(Duration::from_millis(10)).await;
    }
    check(connected, "ICE/DTLS never connected from the LAN address")?;
    let units = fixture_access_units();
    let video = obs.video;
    let first = units.first().ok_or("no fixture picture")?;
    check(
        obs.send(video, Codec::H264, 0, 90_000, first),
        "write video",
    )?;
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut got = None;
    while got.is_none() && Instant::now() < deadline {
        obs.pump(Duration::from_millis(5)).await;
        got = next_within(&ingest, Duration::from_millis(5)).await;
    }
    check(got.is_some(), "the picture came through")?;
    Ok(())
}

/// An offer the endpoint refuses leaves it open: OBS (or the user, after fixing what was
/// refused) can offer again and get a session.
#[tokio::test]
async fn a_refused_offer_leaves_the_endpoint_open() -> TestResult {
    let port = free_port();
    let ingest = WhipIngest::arm(port, WhipToken::from_secret(TOKEN.to_owned())).await?;
    let (_obs, offer, _pending) = Obs::new().await?;
    // The audio section comes first; without it OBS's offer has no Opus.
    let (head, rest) = offer.split_once("m=audio").ok_or("no audio section")?;
    let (_, video) = rest.split_once("m=video").ok_or("no video section")?;
    let video_only = format!("{head}m=video{video}");
    let (status, _) = post_offer(port, TOKEN, &video_only).await;
    check_eq(&status, &406, "an offer without audio is refused")?;
    check_eq(&ingest.end_reason(), &None, "the endpoint did not end")?;
    let (status, answer) = post_offer(port, TOKEN, &offer).await;
    check_eq(&status, &201, &answer)?;
    Ok(())
}

/// A wrong token never gets a session.
#[tokio::test]
async fn a_wrong_token_gets_401_and_no_session() -> TestResult {
    let port = free_port();
    let ingest = WhipIngest::arm(port, WhipToken::from_secret(TOKEN.to_owned())).await;
    let ingest = ingest?;
    let (_obs, offer, _pending) = Obs::new().await?;
    let (status, _) = post_offer(port, "wrong", &offer).await;
    check_eq(&status, &401, "status")?;
    check(!ingest.is_live(), "no session")?;
    Ok(())
}

/// One share per arming: a second offer while the first is live is refused.
#[tokio::test]
async fn a_second_offer_is_refused_while_one_is_live() -> TestResult {
    let port = free_port();
    let ingest = WhipIngest::arm(port, WhipToken::from_secret(TOKEN.to_owned())).await;
    let _ingest = ingest?;
    let (_a, offer_a, _) = Obs::new().await?;
    let (_b, offer_b, _) = Obs::new().await?;
    check_eq(
        &post_offer(port, TOKEN, &offer_a).await.0,
        &201,
        "first offer",
    )?;
    check_eq(
        &post_offer(port, TOKEN, &offer_b).await.0,
        &409,
        "second offer",
    )?;
    Ok(())
}

/// OBS connecting and then sending nothing ends the share with `NoMedia`, and the endpoint
/// closes so nothing is left listening.
#[tokio::test]
async fn silence_ends_the_share_and_closes_the_endpoint() -> TestResult {
    let port = free_port();
    let config = SessionConfig {
        no_media: Duration::from_millis(300),
        ..SessionConfig::default()
    };
    let ingest = WhipIngest::arm_with(port, WhipToken::from_secret(TOKEN.to_owned()), config).await;
    let ingest = ingest?;
    let (_obs, offer, _) = Obs::new().await?;
    check_eq(&post_offer(port, TOKEN, &offer).await.0, &201, "offer")?;
    check(
        next_within(&ingest, Duration::from_secs(3)).await.is_none(),
        "no frames",
    )?;
    check_eq(
        &ingest.end_reason(),
        &Some(EncodedShareEnd::NoMedia { seconds: 0 }),
        "end reason",
    )?;
    tokio::time::sleep(Duration::from_millis(50)).await;
    check(
        TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .is_err(),
        "still listening",
    )?;
    Ok(())
}
