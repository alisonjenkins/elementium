//! Which received video tracks cannot be shown until their sender sends a new keyframe, and
//! when to ask for one.
//!
//! A video decoder starts on a keyframe and every later frame builds on the one before it.
//! Lose the keyframe and the frames after it are useless: a participant whose first keyframe
//! arrived before their key did stayed a black tile with working audio until their encoder
//! happened to send another keyframe, because nothing here ever asked for one. A receiver
//! asks with an RTCP PLI; this module decides when.
//!
//! The decision is driven by the frames themselves, so an idle track costs nothing: there is
//! no timer. A track needs a keyframe from the moment it is announced, and again after a
//! frame that could not be decrypted, a gap in the stream, or a decode failure. The ask goes
//! out when a frame that is not a keyframe arrives on a track in that state, at most once
//! per [`ASK_INTERVAL`] per mid. A frame that cannot be decrypted asks for nothing: a new
//! keyframe would be just as unreadable. The first frame that decrypts after the key is
//! installed is what triggers the ask.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use elementium_e2ee::E2eeContext;

use crate::peer_connection::{self, PcEvent, PeerConnectionInner, WirePcEvent};

/// The shortest time between two keyframe asks on one mid.
///
/// A sender answers each ask with a keyframe, which is many times the size of an ordinary
/// frame; asking per dropped frame would flood the link that is already losing packets.
pub const ASK_INTERVAL: Duration = Duration::from_secs(1);

/// Why a track needs a keyframe. Logged with the ask.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Nothing decodable has arrived since the mid was announced.
    NoKeyframeYet,
    /// A frame could not be decrypted, so the decoder missed it.
    Undecryptable,
    /// Packets were lost and the frames after the gap build on a picture never received.
    Gap,
    /// The decoder refused a frame.
    DecodeFailed,
}

impl Why {
    const fn as_str(self) -> &'static str {
        match self {
            Self::NoKeyframeYet => "no_keyframe_yet",
            Self::Undecryptable => "undecryptable_frame",
            Self::Gap => "gap",
            Self::DecodeFailed => "decode_failed",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Track {
    need: Option<Why>,
    asked_at: Option<Instant>,
}

impl Track {
    const NEW: Self = Self {
        need: Some(Why::NoKeyframeYet),
        asked_at: None,
    };

    /// The reason to ask now, if a keyframe is needed and the last ask is old enough.
    fn due(&mut self, now: Instant) -> Option<Why> {
        let why = self.need?;
        if self
            .asked_at
            .is_some_and(|at| now.saturating_duration_since(at) < ASK_INTERVAL)
        {
            return None;
        }
        self.asked_at = Some(now);
        Some(why)
    }
}

/// Per-mid "needs a keyframe" state for one subscriber connection.
///
/// Shared by the connection's I/O loop, which sees every frame before and after decryption
/// and sends the asks, and the decode thread, which reports the frames its decoders refuse.
#[derive(Debug, Default)]
pub struct KeyframeNeeds {
    tracks: Mutex<HashMap<String, Track>>,
}

impl KeyframeNeeds {
    fn with<R>(&self, mid: &str, f: impl FnOnce(&mut Track) -> R) -> Option<R> {
        let mut tracks = self.tracks.lock().ok()?;
        if !tracks.contains_key(mid) {
            tracks.insert(mid.to_owned(), Track::NEW);
        }
        let out = tracks.get_mut(mid).map(f);
        drop(tracks);
        out
    }

    /// A video track was announced on `mid`, for the first time or again for another sender.
    ///
    /// Whatever the decoder held belongs to the previous sender. Returns the reason to ask
    /// now, if the last ask on this mid is old enough.
    pub fn announced(&self, mid: &str, now: Instant) -> Option<Why> {
        self.with(mid, |track| {
            track.need = Some(Why::NoKeyframeYet);
            track.due(now)
        })
        .flatten()
    }

    /// A frame on `mid` could not be decrypted and was dropped.
    ///
    /// Never asks: until the key arrives a new keyframe would be dropped too.
    pub fn undecryptable(&self, mid: &str) {
        self.with(mid, |track| track.need = Some(Why::Undecryptable));
    }

    /// A frame on `mid` was decrypted and is on its way to the decoder. Returns the reason
    /// to ask for a keyframe now, if there is one.
    pub fn frame(&self, mid: &str, keyframe: bool, contiguous: bool, now: Instant) -> Option<Why> {
        self.with(mid, |track| {
            if keyframe {
                // Decodes on its own, whatever came before. If the decoder refuses it the
                // decode thread says so.
                track.need = None;
                return None;
            }
            if !contiguous {
                track.need.get_or_insert(Why::Gap);
            }
            track.due(now)
        })
        .flatten()
    }

    /// The decoder refused a frame on `mid`. The next frame to arrive asks.
    pub fn decode_failed(&self, mid: &str) {
        self.with(mid, |track| {
            track.need.get_or_insert(Why::DecodeFailed);
        });
    }

    /// The ask [`Self::frame`] or [`Self::announced`] called for could not be sent, so the
    /// next frame may ask without waiting out [`ASK_INTERVAL`].
    pub fn not_asked(&self, mid: &str) {
        self.with(mid, |track| track.asked_at = None);
    }

    /// Whether `mid` is waiting for a keyframe.
    #[must_use]
    pub fn needs_keyframe(&self, mid: &str) -> bool {
        self.tracks
            .lock()
            .ok()
            .and_then(|tracks| tracks.get(mid).map(|track| track.need.is_some()))
            .unwrap_or(false)
    }
}

/// The decode thread's part: which of the frames its decoders refuse are news.
///
/// The I/O loop already knows a track needs a keyframe after a dropped frame or a gap, and
/// every frame the decoder refuses until that keyframe arrives is the same fact again.
/// Frames reach the decoder a little after the I/O loop saw them, so reporting those would
/// mark the track as needing a keyframe just after the keyframe went by, and ask for a
/// second one. What the I/O loop cannot know is a decoder that was producing pictures and
/// stopped, or one that refuses a keyframe.
#[derive(Debug, Default)]
pub struct DecodeWatch {
    decoding: std::collections::HashSet<String>,
}

impl DecodeWatch {
    /// The decoder produced a picture for a frame on `mid`.
    pub fn decoded(&mut self, mid: &str) {
        if !self.decoding.contains(mid) {
            self.decoding.insert(mid.to_owned());
        }
    }

    /// The decoder refused a frame on `mid`. Returns whether that should be reported with
    /// [`KeyframeNeeds::decode_failed`]. `keyframe` is asked only when it decides the answer.
    pub fn refused(&mut self, mid: &str, keyframe: impl FnOnce() -> bool) -> bool {
        self.decoding.remove(mid) || keyframe()
    }

    /// `mid` has a new decoder, which has produced nothing yet.
    pub fn forget(&mut self, mid: &str) {
        self.decoding.remove(mid);
    }

    /// What the decoder made of one frame on `mid`: a picture (`decoded`), a refusal, or
    /// neither. Reports to `needs` the refusals that are news.
    pub fn outcome(
        &mut self,
        needs: &KeyframeNeeds,
        mid: &str,
        decoded: bool,
        refused: bool,
        keyframe: impl FnOnce() -> bool,
    ) {
        if decoded {
            self.decoded(mid);
        } else if refused && self.refused(mid, keyframe) {
            needs.decode_failed(mid);
        }
    }
}

/// What an event off the wire means for keyframes, read before decryption consumes it.
enum Seen {
    Video {
        mid: String,
        codec: elementium_codec::VideoCodec,
        contiguous: bool,
    },
    Announced {
        mid: String,
    },
}

impl Seen {
    fn of(event: &WirePcEvent) -> Option<Self> {
        match event {
            PcEvent::VideoData {
                mid,
                codec,
                contiguous,
                ..
            } => Some(Self::Video {
                mid: mid.clone(),
                codec: *codec,
                contiguous: *contiguous,
            }),
            PcEvent::RemoteTrackAdded { mid, kind, .. } if kind == "video" => {
                Some(Self::Announced { mid: mid.clone() })
            }
            _ => None,
        }
    }
}

/// Decrypt one event received on `pc` and, when the connection tracks keyframe needs
/// ([`PeerConnectionInner::keyframe_needs`]), ask the sender for a keyframe if what happened
/// to the event calls for one.
///
/// On a connection that does not track them this is
/// [`crate::e2ee_io::maybe_decrypt_event`] and nothing more.
pub fn decrypt_inbound(
    pc: &mut PeerConnectionInner,
    event: WirePcEvent,
    e2ee: Option<&E2eeContext>,
    now: Instant,
) -> Option<PcEvent> {
    let seen = pc.keyframe_needs.as_ref().and_then(|_| Seen::of(&event));
    let out = crate::e2ee_io::maybe_decrypt_event(event, e2ee, &pc.diagnostics);
    let (Some(needs), Some(seen)) = (pc.keyframe_needs.clone(), seen) else {
        return out;
    };
    let needs = needs.as_ref();

    let (mid, why) = match (seen, &out) {
        (Seen::Announced { mid }, _) => {
            let why = needs.announced(&mid, now);
            (mid, why)
        }
        (
            Seen::Video {
                mid,
                codec,
                contiguous,
            },
            Some(PcEvent::VideoData { data, .. }),
        ) => {
            let keyframe = crate::video_pipeline::is_keyframe(codec, data.as_bytes());
            let why = needs.frame(&mid, keyframe, contiguous, now);
            (mid, why)
        }
        (Seen::Video { mid, .. }, _) => {
            needs.undecryptable(&mid);
            (mid, None)
        }
    };
    if let Some(why) = why {
        ask(pc, needs, &mid, why);
    }
    out
}

fn ask(pc: &mut PeerConnectionInner, needs: &KeyframeNeeds, mid: &str, why: Why) {
    match peer_connection::request_keyframe_on_mid(pc, mid) {
        Ok(()) => tracing::info!(
            pc_id = %pc.id,
            mid,
            why = why.as_str(),
            "asked the sender for a keyframe"
        ),
        Err(error) => {
            // An announced mid with no packets yet has no stream to address the ask to.
            needs.not_asked(mid);
            tracing::debug!(
                pc_id = %pc.id,
                mid,
                why = why.as_str(),
                %error,
                "could not ask the sender for a keyframe yet"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ASK_INTERVAL, DecodeWatch, KeyframeNeeds, Why, decrypt_inbound};
    use crate::peer_connection::{PcEvent, WirePcEvent, create_peer_connection};
    use elementium_codec::VideoCodec;
    use elementium_types::WireMedia;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const DELTA: bool = false;
    const KEYFRAME: bool = true;
    const IN_ORDER: bool = true;
    const AFTER_A_GAP: bool = false;

    #[test]
    fn a_track_that_opens_on_a_keyframe_asks_for_nothing() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();

        assert_eq!(needs.frame("1", KEYFRAME, IN_ORDER, t0), None);
        assert_eq!(needs.frame("1", DELTA, IN_ORDER, t0), None);
        assert!(!needs.needs_keyframe("1"));
    }

    #[test]
    fn a_track_that_opens_between_keyframes_asks_at_once() {
        let needs = KeyframeNeeds::default();

        assert_eq!(
            needs.frame("1", DELTA, IN_ORDER, Instant::now()),
            Some(Why::NoKeyframeYet)
        );
    }

    /// The reported bug: the keyframe arrives before the key. Nothing is asked while frames
    /// cannot be read; the first one that can be, and is not a keyframe, asks.
    #[test]
    fn the_first_readable_frame_after_undecryptable_ones_asks() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();

        needs.undecryptable("1");
        needs.undecryptable("1");
        assert!(needs.needs_keyframe("1"));

        assert_eq!(needs.frame("1", DELTA, IN_ORDER, t0), Some(Why::Undecryptable));
    }

    #[test]
    fn a_keyframe_after_undecryptable_frames_needs_no_ask() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();
        needs.undecryptable("1");

        assert_eq!(needs.frame("1", KEYFRAME, IN_ORDER, t0), None);
        assert_eq!(needs.frame("1", DELTA, IN_ORDER, t0), None);
    }

    #[test]
    fn asks_on_one_mid_are_at_least_a_second_apart() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();
        let just_under = t0 + Duration::from_millis(999);

        assert!(needs.frame("1", DELTA, IN_ORDER, t0).is_some());
        assert_eq!(needs.frame("1", DELTA, IN_ORDER, t0), None);
        assert_eq!(needs.frame("1", DELTA, IN_ORDER, just_under), None);
        assert!(needs.frame("1", DELTA, IN_ORDER, t0 + ASK_INTERVAL).is_some());
        assert_eq!(needs.frame("1", DELTA, IN_ORDER, t0 + ASK_INTERVAL), None);
    }

    #[test]
    fn each_mid_has_its_own_interval() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();

        assert!(needs.frame("1", DELTA, IN_ORDER, t0).is_some());
        assert!(needs.frame("2", DELTA, IN_ORDER, t0).is_some());
    }

    #[test]
    fn a_keyframe_ends_the_asking() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();
        assert!(needs.frame("1", DELTA, IN_ORDER, t0).is_some());

        assert_eq!(needs.frame("1", KEYFRAME, IN_ORDER, t0), None);
        assert_eq!(needs.frame("1", DELTA, IN_ORDER, t0 + ASK_INTERVAL * 3), None);
    }

    #[test]
    fn a_gap_before_a_frame_that_is_not_a_keyframe_asks() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();
        needs.frame("1", KEYFRAME, IN_ORDER, t0);

        assert_eq!(needs.frame("1", DELTA, AFTER_A_GAP, t0), Some(Why::Gap));
    }

    #[test]
    fn a_keyframe_after_a_gap_asks_for_nothing() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();
        needs.frame("1", KEYFRAME, IN_ORDER, t0);

        assert_eq!(needs.frame("1", KEYFRAME, AFTER_A_GAP, t0), None);
        assert!(!needs.needs_keyframe("1"));
    }

    #[test]
    fn a_decode_failure_makes_the_next_frame_ask() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();
        needs.frame("1", KEYFRAME, IN_ORDER, t0);

        needs.decode_failed("1");

        assert_eq!(needs.frame("1", DELTA, IN_ORDER, t0), Some(Why::DecodeFailed));
    }

    #[test]
    fn a_mid_announced_again_needs_a_keyframe_from_its_new_sender() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();
        needs.frame("1", KEYFRAME, IN_ORDER, t0);

        assert_eq!(needs.announced("1", t0), Some(Why::NoKeyframeYet));
        assert!(needs.needs_keyframe("1"));
        // The ask just went out; the new sender's first frames do not repeat it.
        assert_eq!(needs.frame("1", DELTA, IN_ORDER, t0), None);
    }

    #[test]
    fn an_ask_that_could_not_be_sent_does_not_start_the_interval() {
        let needs = KeyframeNeeds::default();
        let t0 = Instant::now();
        assert!(needs.announced("1", t0).is_some());

        needs.not_asked("1");

        assert!(needs.frame("1", DELTA, IN_ORDER, t0).is_some());
    }

    #[test]
    fn only_a_decoder_that_was_working_or_a_refused_keyframe_is_reported() {
        let mut watch = DecodeWatch::default();

        assert!(!watch.refused("1", || DELTA), "never decoded: known already");
        assert!(watch.refused("1", || KEYFRAME), "a refused keyframe is news");

        watch.decoded("1");
        assert!(watch.refused("1", || DELTA), "it was decoding and stopped");
        assert!(!watch.refused("1", || DELTA), "reported once");
        assert!(!watch.refused("2", || DELTA), "another mid's decoder is its own");
    }

    #[test]
    fn a_forgotten_mids_decoder_counts_as_never_having_decoded() {
        let mut watch = DecodeWatch::default();
        watch.decoded("1");
        watch.decoded("2");

        watch.forget("1");

        assert!(!watch.refused("1", || DELTA), "the new decoder never decoded");
        assert!(watch.refused("2", || DELTA), "the other mid's decoder was working");
    }

    fn video(mid: &str, first_byte: u8) -> WirePcEvent {
        PcEvent::VideoData {
            mid: mid.to_owned(),
            data: WireMedia::from_network(vec![first_byte, 0, 0, 0]),
            codec: VideoCodec::Vp8,
            contiguous: true,
        }
    }

    /// A VP8 frame tag with bit 0 set: not a keyframe.
    const VP8_DELTA: u8 = 0x01;

    /// With nothing negotiated the ask cannot be sent, which must not cost the frame or the
    /// next chance to ask.
    #[test]
    fn a_frame_is_passed_on_and_the_need_kept_when_the_ask_cannot_be_sent() {
        let mut pc = create_peer_connection("pc-test".to_owned());
        let needs = Arc::new(KeyframeNeeds::default());
        pc.keyframe_needs = Some(Arc::clone(&needs));
        let t0 = Instant::now();

        let out = decrypt_inbound(&mut pc, video("5", VP8_DELTA), None, t0);

        assert!(matches!(out, Some(PcEvent::VideoData { .. })), "{out:?}");
        assert!(needs.needs_keyframe("5"));
        assert_eq!(
            needs.frame("5", DELTA, IN_ORDER, t0),
            Some(Why::NoKeyframeYet),
            "the failed ask did not start the interval"
        );
    }

    #[test]
    fn a_connection_that_tracks_no_needs_only_decrypts() {
        let mut pc = create_peer_connection("pc-test".to_owned());

        let out = decrypt_inbound(&mut pc, video("5", VP8_DELTA), None, Instant::now());

        assert!(matches!(out, Some(PcEvent::VideoData { .. })), "{out:?}");
    }

    #[test]
    fn an_announced_video_mid_is_marked_and_audio_is_not() {
        let mut pc = create_peer_connection("pc-test".to_owned());
        let needs = Arc::new(KeyframeNeeds::default());
        pc.keyframe_needs = Some(Arc::clone(&needs));
        let added = |mid: &str, kind: &str| PcEvent::RemoteTrackAdded {
            mid: mid.to_owned(),
            kind: kind.to_owned(),
            stream_id: None,
        };
        // Both mids held a keyframe from their previous sender.
        needs.frame("1", KEYFRAME, IN_ORDER, Instant::now());
        needs.frame("2", KEYFRAME, IN_ORDER, Instant::now());

        let _ = decrypt_inbound(&mut pc, added("1", "video"), None, Instant::now());
        let _ = decrypt_inbound(&mut pc, added("2", "audio"), None, Instant::now());

        assert!(needs.needs_keyframe("1"));
        assert!(!needs.needs_keyframe("2"));
    }
}
