//! What OBS may send, checked before and while it is forwarded.
//!
//! Two gates. The offer gate reads the SDP and refuses an offer that has no H.264 in
//! packetization mode 1 or no Opus, with a reason a user can act on. The stream gate reads
//! each access unit as it passes: the SPS gives the coded size to announce, and the first
//! B-slice ends the share, because WebRTC receivers (browsers, Element Call) do not reorder
//! frames and would show stutter or garbage. An SPS that is not 8-bit 4:2:0 progressive ends
//! it too: browsers decode nothing else, and show a grey tile. B-slices are found from the
//! slice header rather than trusted from the SPS's `max_num_reorder_frames`, which is
//! optional VUI and often missing (research R4).
//!
//! Parsing bitstream syntax is `h264-reader`'s (`forbid(unsafe_code)`); this module only
//! splits Annex B and reads two Exp-Golomb values per slice.

use h264_reader::nal::sps::{ChromaFormat, FrameMbsFlags, SeqParameterSet};
use h264_reader::rbsp::{BitRead as _, BitReader, decode_nal};

/// Why an offer or a stream cannot be forwarded as is.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GateRefusal {
    #[error("OBS offered no H.264 video (set the WHIP output's video encoder to H.264)")]
    NoH264,
    #[error("OBS offered H.264 only in packetization mode 0, which this client cannot receive")]
    NoPacketizationMode1,
    #[error("OBS offered no Opus audio")]
    NoOpus,
    #[error("B-frames are on in OBS; set B-frames to 0 in its output settings")]
    BFrames,
    #[error("the stream's sequence parameter set could not be read")]
    BadSps,
    #[error(
        "OBS sends a colour format browsers cannot show; set Color Format to NV12 in OBS's \
         advanced video settings"
    )]
    ColourFormat,
    #[error("OBS sends interlaced video; turn interlacing off in its encoder settings")]
    Interlaced,
}

/// Check an SDP offer carries what the endpoint accepts.
///
/// # Errors
/// [`GateRefusal`] naming what is missing.
pub fn check_offer(sdp: &str) -> Result<(), GateRefusal> {
    let mut h264_pts = Vec::new();
    let mut opus = false;
    for line in sdp.lines() {
        if let Some((pt, codec)) = rtpmap(line) {
            if codec.eq_ignore_ascii_case("h264/90000") {
                h264_pts.push(pt);
            } else if codec.to_ascii_lowercase().starts_with("opus/48000") {
                opus = true;
            }
        }
    }
    if h264_pts.is_empty() {
        return Err(GateRefusal::NoH264);
    }
    let mode_1 = sdp.lines().any(|line| {
        fmtp(line).is_some_and(|(pt, params)| {
            h264_pts.contains(&pt)
                && params
                    .split(';')
                    .any(|p| p.trim().eq_ignore_ascii_case("packetization-mode=1"))
        })
    });
    if !mode_1 {
        return Err(GateRefusal::NoPacketizationMode1);
    }
    if !opus {
        return Err(GateRefusal::NoOpus);
    }
    Ok(())
}

fn rtpmap(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim_end().strip_prefix("a=rtpmap:")?;
    let (pt, codec) = rest.split_once(' ')?;
    Some((pt, codec.trim()))
}

fn fmtp(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim_end().strip_prefix("a=fmtp:")?;
    rest.split_once(' ')
}

/// The coded picture an SPS describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsInfo {
    pub width: u32,
    pub height: u32,
    /// `profile_idc`: 66 Baseline, 77 Main, 100 High.
    pub profile_idc: u8,
    /// `log2_max_frame_num`. The slice header of every stream that passes the gate runs
    /// straight from `frame_num` to `idr_pic_id` (progressive, no separate colour planes),
    /// which is what [`elementium_codec::h264_slice_header::move_pps_id_into_the_clear`]
    /// needs to rewrite a keyframe so it survives end-to-end encryption.
    pub frame_num_bits: Option<u8>,
}

/// What one access unit carries, as far as forwarding cares.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AccessUnit {
    /// It holds an IDR slice: a receiver can start here.
    pub keyframe: bool,
    /// The SPS it carries, if any.
    pub sps: Option<SpsInfo>,
}

const NAL_TYPE_MASK: u8 = 0x1f;
const NAL_SLICE: u8 = 1;
const NAL_IDR: u8 = 5;
const NAL_SPS: u8 = 7;
/// `slice_type` values 0..=9; `% 5 == 1` is B.
const SLICE_TYPE_B: u32 = 1;
const SLICE_TYPES: u32 = 5;

/// Read an Annex B access unit.
///
/// # Errors
/// [`GateRefusal::BFrames`] on a B-slice, [`GateRefusal::BadSps`] on an SPS that will not
/// parse, [`GateRefusal::ColourFormat`] and [`GateRefusal::Interlaced`] on one no browser
/// decodes. A slice header too short to read is passed over: str0m has already checked the
/// framing, and a damaged slice is the decoder's problem, not a reason to end the share.
pub fn inspect(access_unit: &[u8]) -> Result<AccessUnit, GateRefusal> {
    let mut found = AccessUnit::default();
    for nal in annex_b_units(access_unit) {
        let Some(&header) = nal.first() else { continue };
        match header & NAL_TYPE_MASK {
            NAL_SPS => found.sps = Some(read_sps(nal)?),
            kind @ (NAL_SLICE | NAL_IDR) => {
                if kind == NAL_IDR {
                    found.keyframe = true;
                }
                if slice_type(nal).is_some_and(|t| t % SLICE_TYPES == SLICE_TYPE_B) {
                    return Err(GateRefusal::BFrames);
                }
            }
            _ => {}
        }
    }
    Ok(found)
}

fn read_sps(nal: &[u8]) -> Result<SpsInfo, GateRefusal> {
    let rbsp = decode_nal(nal).map_err(|_| GateRefusal::BadSps)?;
    let sps =
        SeqParameterSet::from_bits(BitReader::new(&*rbsp)).map_err(|_| GateRefusal::BadSps)?;
    let (width, height) = sps.pixel_dimensions().map_err(|_| GateRefusal::BadSps)?;
    // Browsers decode 8-bit 4:2:0 and nothing else: High 10, High 4:2:2 and High 4:4:4 (OBS
    // set to P010, I422 or I444) arrive, fail in every receiver's decoder and show grey.
    let chroma = &sps.chroma_info;
    let eight_bit_420 = matches!(chroma.chroma_format, ChromaFormat::YUV420)
        && chroma.bit_depth_luma_minus8 == 0
        && chroma.bit_depth_chroma_minus8 == 0
        && !chroma.separate_colour_plane_flag;
    if !eight_bit_420 {
        return Err(GateRefusal::ColourFormat);
    }
    // Field and MBAFF coding: receivers' hardware decoders are not required to take it, and
    // the slice header gains a field the keyframe rewrite does not read past.
    if !matches!(sps.frame_mbs_flags, FrameMbsFlags::Frames) {
        return Err(GateRefusal::Interlaced);
    }
    Ok(SpsInfo {
        width,
        height,
        profile_idc: u8::from(sps.profile_idc),
        frame_num_bits: Some(sps.log2_max_frame_num_minus4.saturating_add(4)),
    })
}

const NAL_PPS: u8 = 8;
const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// The stream's latest SPS and PPS, kept so a keyframe that arrives without them can be sent
/// with them.
///
/// OBS's x264 writes its parameter sets once, ahead of the first picture, and never again:
/// the keyframes after it carry only the IDR slice. A receiver that starts on one of those --
/// every receiver of a share, since Photon publishes the share after that first picture --
/// has nothing to decode it with, asks for a keyframe, gets another one without them, and
/// shows a blank tile for as long as the share runs.
#[derive(Debug, Default)]
pub struct ParameterSets {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl ParameterSets {
    /// None seen yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            sps: None,
            pps: None,
        }
    }

    /// Remember any SPS and PPS in `access_unit`. For a keyframe missing either, return the
    /// access unit with the remembered ones in front; `None` means send it as it is.
    pub fn complete(&mut self, access_unit: &[u8], keyframe: bool) -> Option<Vec<u8>> {
        let (mut sequence_set, mut picture_set) = (false, false);
        for nal in annex_b_units(access_unit) {
            match nal.first().map(|header| header & NAL_TYPE_MASK) {
                Some(NAL_SPS) => {
                    sequence_set = true;
                    self.sps = Some(nal.to_vec());
                }
                Some(NAL_PPS) => {
                    picture_set = true;
                    self.pps = Some(nal.to_vec());
                }
                _ => {}
            }
        }
        if !keyframe || (sequence_set && picture_set) {
            return None;
        }
        // SPS before PPS, as a decoder reads them.
        let missing = [
            self.sps.as_deref().filter(|_| !sequence_set),
            self.pps.as_deref().filter(|_| !picture_set),
        ];
        if missing.iter().all(Option::is_none) {
            return None;
        }
        let mut out = Vec::with_capacity(access_unit.len().saturating_add(64));
        for nal in missing.into_iter().flatten() {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(nal);
        }
        out.extend_from_slice(access_unit);
        Some(out)
    }
}

/// The NAL types a receiver needs from a share: SPS, PPS and the slices themselves.
const NAL_KEPT: [u8; 4] = [NAL_SLICE, NAL_IDR, NAL_SPS, NAL_PPS];

/// `access_unit` with only the NAL units a receiver needs, and the types removed.
///
/// SEI, access unit delimiters, end-of-sequence markers and, above all, filler go; the types
/// removed are returned for the log. `None` when there was nothing to remove.
///
/// Two reasons, both found on OBS's x264 output and absent from Photon's own encoder:
/// - CBR filler. OBS runs x264 with `filler`, so a quiet scene is a few bytes of picture and
///   tens of kilobytes of type-12 padding per frame, every byte of it encrypted and sent as a
///   burst of packets a receiver must reassemble before it can decode anything.
/// - The clear header. End-to-end encryption authenticates everything ahead of the first
///   slice. The send-side packetizer drops access unit delimiters and regroups parameter sets,
///   so a frame carrying anything but SPS, PPS and slices can arrive with a different header
///   from the one that was signed, and fail to decrypt on every receiver.
///
/// None of the removed types change the decoded picture.
#[must_use]
pub fn essential_units(access_unit: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut removed = Vec::new();
    let mut kept = Vec::with_capacity(access_unit.len());
    for nal in annex_b_units(access_unit) {
        let Some(kind) = nal.first().map(|header| header & NAL_TYPE_MASK) else {
            continue;
        };
        if NAL_KEPT.contains(&kind) {
            kept.extend_from_slice(&START_CODE);
            kept.extend_from_slice(nal);
        } else if !removed.contains(&kind) {
            removed.push(kind);
        }
    }
    (!removed.is_empty()).then_some((kept, removed))
}

/// `slice_type` from a slice NAL: the second Exp-Golomb value after the header byte.
fn slice_type(nal: &[u8]) -> Option<u32> {
    let rbsp = decode_nal(nal).ok()?;
    let mut bits = BitReader::new(&*rbsp);
    bits.read_ue("first_mb_in_slice").ok()?;
    bits.read_ue("slice_type").ok()
}

/// The NAL units of an Annex B byte stream, start codes removed. Trailing zero bytes before a
/// start code belong to the next code, not the unit.
pub fn annex_b_units(stream: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = stream;
    std::iter::from_fn(move || {
        loop {
            let start = find_start_code(rest)?;
            let after = rest.get(start.end..)?;
            let unit_len = find_start_code(after).map_or(after.len(), |next| next.start);
            let unit = after.get(..unit_len)?;
            rest = after.get(unit_len..).unwrap_or_default();
            let trimmed = trim_trailing_zeros(unit);
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    })
}

/// The span of the first `00 00 01` (with any leading zero) in `bytes`.
fn find_start_code(bytes: &[u8]) -> Option<std::ops::Range<usize>> {
    let three = bytes.windows(3).position(|w| w == [0, 0, 1])?;
    Some(three..three.checked_add(3)?)
}

fn trim_trailing_zeros(unit: &[u8]) -> &[u8] {
    let end = unit
        .iter()
        .rposition(|&b| b != 0)
        .map_or(0, |i| i.saturating_add(1));
    unit.get(..end).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::{GateRefusal, ParameterSets, annex_b_units, check_offer, essential_units, inspect};

    const OBS_OFFER: &str = "v=0\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=rtpmap:111 opus/48000/2\r\n\
        m=video 9 UDP/TLS/RTP/SAVPF 96\r\na=rtpmap:96 H264/90000\r\n\
        a=fmtp:96 profile-level-id=42e01f;packetization-mode=1;level-asymmetry-allowed=1\r\n";

    fn fixture(name: &str) -> Vec<u8> {
        let path = format!("{}/tests/fixtures/whip/{name}", env!("CARGO_MANIFEST_DIR"));
        // An unreadable fixture is an empty stream, which every test below fails on.
        std::fs::read(path).unwrap_or_default()
    }

    /// Split a fixture byte stream into access units at each slice with `first_mb_in_slice == 0`, the
    /// way str0m hands them over (one picture per frame).
    fn access_units(stream: &[u8]) -> Vec<Vec<u8>> {
        let mut units: Vec<Vec<u8>> = Vec::new();
        let mut current: Vec<u8> = Vec::new();
        for nal in annex_b_units(stream) {
            let kind = nal.first().map_or(0, |h| h & 0x1f);
            let starts_picture = matches!(kind, 1 | 5) && nal.get(1).is_some_and(|b| b & 0x80 != 0); // first_mb_in_slice == 0
            if starts_picture && has_slice(&current) {
                units.push(std::mem::take(&mut current));
            }
            current.extend_from_slice(&[0, 0, 0, 1]);
            current.extend_from_slice(nal);
        }
        units.push(current);
        units
    }

    fn has_slice(au: &[u8]) -> bool {
        annex_b_units(au).any(|n| matches!(n.first().map(|h| h & 0x1f), Some(1 | 5)))
    }

    #[test]
    fn an_obs_style_offer_passes() {
        assert_eq!(check_offer(OBS_OFFER), Ok(()));
    }

    #[test]
    fn an_offer_without_h264_says_so() {
        let vp8 = OBS_OFFER.replace("H264/90000", "VP8/90000");
        assert_eq!(check_offer(&vp8), Err(GateRefusal::NoH264));
    }

    #[test]
    fn an_offer_in_packetization_mode_0_says_so() {
        let mode_0 = OBS_OFFER.replace("packetization-mode=1", "packetization-mode=0");
        assert_eq!(check_offer(&mode_0), Err(GateRefusal::NoPacketizationMode1));
    }

    #[test]
    fn an_offer_without_opus_says_so() {
        let no_audio = OBS_OFFER.replace("opus/48000/2", "PCMU/8000");
        assert_eq!(check_offer(&no_audio), Err(GateRefusal::NoOpus));
    }

    /// The first access unit of a 1080p stream is a keyframe carrying an SPS that says so;
    /// later ones are not keyframes.
    #[test]
    fn the_sps_gives_size_and_profile_and_idr_marks_keyframes() {
        let units = access_units(&fixture("baseline-1080p.h264"));
        let first = units.first().map(|au| inspect(au));
        let sps = first.clone().and_then(Result::ok).and_then(|au| au.sps);
        assert!(matches!(first, Some(Ok(au)) if au.keyframe), "{first:?}");
        assert_eq!(
            sps.map(|s| (s.width, s.height)),
            Some((1920, 1080)),
            "cropped to the coded size"
        );
        assert_eq!(sps.map(|s| s.profile_idc), Some(66), "Baseline");
        let second = units.get(1).map(|au| inspect(au));
        assert!(matches!(second, Some(Ok(au)) if !au.keyframe && au.sps.is_none()));
    }

    /// Frame cropping is applied: 854x478 is coded as 864x480 and cropped.
    #[test]
    fn a_cropped_size_is_reported_cropped() {
        let units = access_units(&fixture("main-cropped-854x478.h264"));
        let sps = units
            .first()
            .and_then(|au| inspect(au).ok())
            .and_then(|au| au.sps);
        assert_eq!(sps.map(|s| (s.width, s.height)), Some((854, 478)));
    }

    /// A stream with B-frames is refused at its first B-slice, and not before.
    #[test]
    fn the_first_b_slice_is_refused() {
        let units = access_units(&fixture("high-bframes-720p.h264"));
        let results: Vec<_> = units.iter().map(|au| inspect(au)).collect();
        let first_b = results.iter().position(|r| *r == Err(GateRefusal::BFrames));
        assert!(first_b.is_some_and(|i| i > 0), "{results:?}");
        assert!(results.first().is_some_and(Result::is_ok));
    }

    /// The first access unit of a fixture, inspected.
    fn first_unit(name: &str) -> Option<Result<super::AccessUnit, GateRefusal>> {
        access_units(&fixture(name)).first().map(|au| inspect(au))
    }

    /// OBS set to I444 sends High 4:4:4 and set to P010 sends High 10. No browser decodes
    /// either, so the share is refused with a reason instead of showing every viewer grey.
    #[test]
    fn a_stream_that_is_not_8_bit_420_is_refused() {
        assert_eq!(
            first_unit("high444-64x48.h264"),
            Some(Err(GateRefusal::ColourFormat))
        );
        assert_eq!(
            first_unit("high10-64x48.h264"),
            Some(Err(GateRefusal::ColourFormat))
        );
    }

    /// An interlaced stream is refused: its slice header is not the one the keyframe rewrite
    /// reads, so its keyframes would go out with the PPS id still encrypted.
    #[test]
    fn an_interlaced_stream_is_refused() {
        assert_eq!(
            first_unit("main-interlaced-64x48.h264"),
            Some(Err(GateRefusal::Interlaced))
        );
    }

    /// What OBS sends by default passes: 8-bit 4:2:0 progressive in Baseline, Main or High.
    #[test]
    fn eight_bit_420_progressive_passes_in_every_profile() {
        for name in [
            "baseline-1080p.h264",
            "main-cropped-854x478.h264",
            "high-bframes-720p.h264",
        ] {
            let first = first_unit(name);
            assert!(
                matches!(first, Some(Ok(unit)) if unit.sps.is_some_and(|s| s.frame_num_bits.is_some())),
                "{name}: {first:?}"
            );
        }
    }

    #[test]
    fn annex_b_handles_three_and_four_byte_start_codes() {
        let stream = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4,
        ];
        let units: Vec<&[u8]> = annex_b_units(&stream).collect();
        assert_eq!(
            units,
            vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 4][..]]
        );
    }

    #[test]
    fn garbage_is_not_a_panic() {
        for bytes in [
            &[][..],
            &[0, 0, 1][..],
            &[0, 0, 1, 0x67][..],
            &[0, 0, 1, 0x65, 0xff][..],
        ] {
            let _ = inspect(bytes);
        }
    }

    /// OBS sends SPS and PPS once; every later keyframe goes out with them in front, so a
    /// receiver starting there can decode it. Delta frames and complete keyframes are left
    /// alone.
    #[test]
    fn later_keyframes_get_the_parameter_sets_they_lack() {
        let sps = [0x67, 0x42, 0xc0, 0x1f, 0xda];
        let pps = [0x68, 0xce, 0x3c, 0x80];
        let idr = [0x65, 0x88, 0x84, 0x00];
        let delta = [0x41, 0x9a, 0x02];
        let unit = |nals: &[&[u8]]| -> Vec<u8> {
            nals.iter()
                .flat_map(|nal| [&[0, 0, 0, 1][..], nal].concat())
                .collect()
        };
        let mut sets = ParameterSets::default();

        assert_eq!(
            sets.complete(&unit(&[&sps, &pps, &idr]), true),
            None,
            "already complete"
        );
        assert_eq!(
            sets.complete(&unit(&[&delta]), false),
            None,
            "a delta frame needs none"
        );
        assert_eq!(
            sets.complete(&unit(&[&idr]), true),
            Some(unit(&[&sps, &pps, &idr])),
            "a bare keyframe gets both"
        );
        assert_eq!(
            sets.complete(&unit(&[&pps, &idr]), true),
            Some(unit(&[&sps, &pps, &idr])),
            "one with only its PPS gets the SPS"
        );
    }

    /// Before any parameter set has been seen there is nothing to add.
    #[test]
    fn nothing_is_added_before_the_stream_has_sent_any() {
        let mut sets = ParameterSets::default();
        assert_eq!(sets.complete(&[0, 0, 0, 1, 0x65, 0x88], true), None);
    }

    /// SEI, delimiters and filler go; parameter sets and slices stay, in order.
    #[test]
    fn only_parameter_sets_and_slices_are_sent_on() {
        let unit = |nals: &[&[u8]]| -> Vec<u8> {
            nals.iter()
                .flat_map(|nal| [&[0, 0, 0, 1][..], nal].concat())
                .collect()
        };
        let aud: &[u8] = &[0x09, 0xf0];
        let sps: &[u8] = &[0x67, 0x42, 0xc0, 0x1f];
        let pps: &[u8] = &[0x68, 0xce, 0x3c, 0x80];
        let sei: &[u8] = &[0x06, 0x05, 0x01, 0x80];
        let idr: &[u8] = &[0x65, 0x88, 0x84];
        let filler: &[u8] = &[0x0c, 0xff, 0xff, 0xff, 0x80];

        let (kept, removed) =
            essential_units(&unit(&[aud, sps, pps, sei, idr, filler])).unwrap_or_default();
        assert_eq!(kept, unit(&[sps, pps, idr]));
        assert_eq!(removed, vec![9, 6, 12]);
        assert_eq!(
            essential_units(&unit(&[sps, pps, idr])),
            None,
            "nothing to remove"
        );
    }
}
