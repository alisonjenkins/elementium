//! Camera MJPEG decoding, in pure Rust.
//!
//! Webcams send most of their modes as MJPEG, so every camera frame passes through a JPEG
//! decoder. This used to be libjpeg-turbo, which is C. It parses bytes from a device or from
//! any local process that can offer a `PipeWire` camera node, and its safe Rust wrapper let it
//! write past a buffer (see `every_chroma_subsampling_decodes_at_half_scale`). Decoding is now
//! done by `zune-jpeg`.
//!
//! On one core zune-jpeg is slower than libjpeg-turbo: on a 720p photo it takes about 4 ms
//! against 2.6 ms, and at 1080p about 9 ms against 6 ms. libjpeg-turbo's hand-written
//! entropy decoder is the difference. To make up for it, frames are decoded in parallel
//! when they allow it.
//!
//! A JPEG's entropy-coded data can only be decoded in order, except at **restart markers**.
//! At each one the DC predictors reset, so everything after it decodes without anything
//! before it. Many camera encoders emit one every MCU row, or every few rows. When the
//! restart interval covers whole MCU rows, the frame is cut into horizontal bands at restart
//! markers. Each band is rewrapped as a JPEG of its own: the same tables, with the frame
//! height set to the band's. The bands are then decoded on separate threads, straight into
//! their rows of the output. Header parsing and band assembly are safe Rust, and zune-jpeg
//! decodes each band. A frame without restart markers, or with an interval that splits a row,
//! decodes on one thread as before.
//!
//! The bands are decoded independently, so chroma upsampling can't look across a seam. A
//! 4:2:0 frame can differ by a few levels from a whole-frame decode in the single row each
//! side of a seam. That is invisible in video, and the result is identical to a whole-frame
//! decode for 4:2:2 and 4:4:4.

use std::num::NonZeroUsize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use elementium_types::I420Frame;
use zune_core::bytestream::ZCursor;
use zune_core::colorspace::ColorSpace;
use zune_core::options::DecoderOptions;
use zune_jpeg::JpegDecoder;

/// More threads than this buys little at camera resolutions: a 1080p frame is about 17
/// MCU rows of 4:2:0, and spawning costs start to show.
const MAX_THREADS: usize = 4;

/// Larger than any camera mode, small enough that a hostile header cannot ask for a
/// multi-gigabyte allocation.
const MAX_SIDE: usize = 8192;

/// Restart marker codes, in the order a JPEG cycles through them.
const RST: [u8; 8] = [0xD0, 0xD1, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7];

static LOGGED_MODE: AtomicBool = AtomicBool::new(false);

/// Decode buffers kept from one frame to the next.
///
/// A fresh multi-megabyte allocation per band per frame is fresh pages from the kernel,
/// and faulting them in measured as a fifth of the decode. Reusing them keeps the pages
/// mapped.
static SCRATCH: Mutex<Vec<Vec<u8>>> = Mutex::new(Vec::new());

/// Run `f` with a reused buffer of exactly `len` bytes.
fn with_scratch<T>(len: usize, f: impl FnOnce(&mut [u8]) -> Option<T>) -> Option<T> {
    let mut buf = SCRATCH
        .lock()
        .ok()
        .and_then(|mut pool| pool.pop())
        .unwrap_or_default();
    buf.resize(len, 0);
    let out = f(&mut buf);
    if let Ok(mut pool) = SCRATCH.lock()
        && pool.len() < MAX_THREADS
    {
        pool.push(buf);
    }
    out
}

/// Decode `jpeg` as interleaved `YCbCr` into a reused buffer and hand it to `f`.
fn with_ycbcr<T>(
    jpeg: &[u8],
    expect: Option<(usize, usize)>,
    f: impl FnOnce(&[u8], usize, usize) -> Option<T>,
) -> Option<T> {
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options(ColorSpace::YCbCr));
    decoder.decode_headers().ok()?;
    let (w, h) = decoder.dimensions()?;
    if expect.is_some_and(|e| e != (w, h)) {
        return None;
    }
    let len = decoder.output_buffer_size()?;
    if len != w.checked_mul(h)?.checked_mul(3)? {
        return None;
    }
    with_scratch(len, |buf| {
        decoder.decode_into(buf).ok()?;
        f(buf, w, h)
    })
}

/// Decode one MJPEG frame to I420.
///
/// Returns `None` for a truncated or corrupt frame, which the caller drops. Half a frame
/// over stale pixels looks like a decoder fault, not a dropped frame.
#[must_use]
pub fn decode_to_i420(jpeg: &[u8]) -> Option<I420Frame> {
    if let Some(bands) = restart_bands(jpeg) {
        let threads = threads_for(bands.intervals.len());
        if threads > 1 {
            log_mode_once(true, threads);
            return decode_bands_i420(&bands, threads);
        }
    }
    log_mode_once(false, 1);
    decode_whole_i420(jpeg)
}

/// Decode one MJPEG frame to RGBA, returning its width, height and pixels.
#[must_use]
pub fn decode_to_rgba(jpeg: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if let Some(bands) = restart_bands(jpeg) {
        let threads = threads_for(bands.intervals.len());
        if threads > 1 {
            log_mode_once(true, threads);
            return decode_bands_rgba(&bands, threads);
        }
    }
    log_mode_once(false, 1);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(jpeg), options(ColorSpace::RGBA));
    let pixels = decoder.decode().ok()?;
    let (w, h) = decoder.dimensions()?;
    let expected = w.checked_mul(h)?.checked_mul(4)?;
    (pixels.len() == expected)
        .then_some(())
        .and_then(|()| Some((u32::try_from(w).ok()?, u32::try_from(h).ok()?, pixels)))
}

/// Say once per process which decode path camera frames take, so a log shows whether
/// this camera's frames carry restart markers.
fn log_mode_once(parallel: bool, threads: usize) {
    if LOGGED_MODE.swap(true, Ordering::Relaxed) {
        return;
    }
    if parallel {
        tracing::info!(
            threads,
            "camera MJPEG has row-aligned restart markers: decoding bands in parallel"
        );
    } else {
        tracing::info!("camera MJPEG has no row-aligned restart markers: decoding on one thread");
    }
}

fn options(colorspace: ColorSpace) -> DecoderOptions {
    DecoderOptions::default()
        .jpeg_set_out_colorspace(colorspace)
        .set_max_width(MAX_SIDE)
        .set_max_height(MAX_SIDE)
        .set_strict_mode(true)
}

fn threads_for(intervals: usize) -> usize {
    std::thread::available_parallelism()
        .map_or(1, NonZeroUsize::get)
        .min(MAX_THREADS)
        .min(intervals)
}

/// A baseline JPEG whose scan can be cut at restart markers into whole MCU rows.
#[derive(Debug)]
struct Bands<'a> {
    /// Every segment from SOI up to and including SOS, unchanged.
    header: Vec<u8>,
    /// Offset in `header` of the SOF's two-byte height field.
    sof_height_at: usize,
    width: usize,
    height: usize,
    /// Pixel rows one restart interval covers.
    rows_per_interval: usize,
    /// The entropy-coded data between restart markers, markers excluded.
    intervals: Vec<&'a [u8]>,
}

fn be16(bytes: &[u8], at: usize) -> Option<usize> {
    let hi = *bytes.get(at)?;
    let lo = *bytes.get(at.checked_add(1)?)?;
    Some(usize::from(u16::from_be_bytes([hi, lo])))
}

/// Find the restart bands in `jpeg`, or `None` if it can't be cut into whole MCU rows.
///
/// Conservative by design: anything other than a single-scan, 8-bit baseline, three-
/// component frame with a row-aligned restart interval and exactly the expected number of
/// intervals is left to the whole-frame decoder.
fn restart_bands(jpeg: &[u8]) -> Option<Bands<'_>> {
    if jpeg.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut header = vec![0xFF, 0xD8];
    let mut at = 2_usize;
    let mut sof: Option<(usize, usize, usize, usize, usize)> = None; // (height_at, w, h, hmax, vmax)
    let mut restart_interval = 0_usize;

    loop {
        if *jpeg.get(at)? != 0xFF {
            return None;
        }
        let marker = *jpeg.get(at.checked_add(1)?)?;
        let len = be16(jpeg, at.checked_add(2)?)?;
        if len < 2 {
            return None;
        }
        let end = at.checked_add(2)?.checked_add(len)?;
        let segment = jpeg.get(at..end)?;
        match marker {
            0xC0 | 0xC1 => {
                if sof.is_some() || *segment.get(4)? != 8 || *segment.get(9)? != 3 {
                    return None;
                }
                let (mut hmax, mut vmax) = (1_usize, 1_usize);
                for component in 0..3_usize {
                    let factors = *segment.get(component.checked_mul(3)?.checked_add(11)?)?;
                    let (h, v) = (usize::from(factors >> 4), usize::from(factors & 0x0F));
                    if !(1..=2).contains(&h) || !(1..=2).contains(&v) {
                        return None;
                    }
                    hmax = hmax.max(h);
                    vmax = vmax.max(v);
                }
                let height_at = header.len().checked_add(5)?;
                sof = Some((height_at, be16(segment, 7)?, be16(segment, 5)?, hmax, vmax));
            }
            // Progressive, lossless, hierarchical or arithmetic-coded: not for bands.
            0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
            0xDD => restart_interval = be16(segment, 4)?,
            _ => {}
        }
        header.extend_from_slice(segment);
        at = end;
        if marker == 0xDA {
            break;
        }
    }

    let (sof_height_at, width, height, hmax, vmax) = sof?;
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || restart_interval == 0 {
        return None;
    }
    let mcu_w = hmax.checked_mul(8)?;
    let mcu_h = vmax.checked_mul(8)?;
    let mcus_per_row = width.div_ceil(mcu_w);
    if restart_interval.checked_rem(mcus_per_row)? != 0 {
        return None;
    }
    let mcu_rows_per_interval = restart_interval.checked_div(mcus_per_row)?;
    let expected = height.div_ceil(mcu_h).div_ceil(mcu_rows_per_interval);

    let intervals = split_scan(jpeg.get(at..)?)?;
    if intervals.len() != expected {
        return None;
    }
    Some(Bands {
        header,
        sof_height_at,
        width,
        height,
        rows_per_interval: mcu_rows_per_interval.checked_mul(mcu_h)?,
        intervals,
    })
}

/// Split entropy-coded data at restart markers, up to EOI.
///
/// `None` on any other marker (a second scan, DNL) or if there is no EOI: a frame cut
/// short is not decoded in bands, and the whole-frame decoder then refuses it.
fn split_scan(scan: &[u8]) -> Option<Vec<&[u8]>> {
    let mut intervals = Vec::new();
    let mut start = 0_usize;
    let mut at = 0_usize;
    while let Some(offset) = scan.get(at..)?.iter().position(|&b| b == 0xFF) {
        let ff = at.checked_add(offset)?;
        let next = *scan.get(ff.checked_add(1)?)?;
        match next {
            // Stuffed 0xFF data byte, or fill bytes before a marker.
            0x00 | 0xFF => at = ff.checked_add(1)?,
            0xD0..=0xD7 => {
                intervals.push(scan.get(start..ff)?);
                start = ff.checked_add(2)?;
                at = start;
            }
            0xD9 => {
                intervals.push(scan.get(start..ff)?);
                return Some(intervals);
            }
            _ => return None,
        }
    }
    None
}

/// A standalone JPEG for `rows` pixel rows made of `intervals`.
fn band_jpeg(bands: &Bands<'_>, intervals: &[&[u8]], rows: usize) -> Option<Vec<u8>> {
    let data: usize = intervals.iter().map(|i| i.len()).sum();
    let mut out = Vec::with_capacity(
        bands
            .header
            .len()
            .checked_add(data)?
            .checked_add(intervals.len().checked_mul(2)?)?
            .checked_add(2)?,
    );
    out.extend_from_slice(&bands.header);
    let height = u16::try_from(rows).ok()?.to_be_bytes();
    out.get_mut(bands.sof_height_at..bands.sof_height_at.checked_add(2)?)?
        .copy_from_slice(&height);
    for (n, interval) in intervals.iter().enumerate() {
        if let Some(previous) = n.checked_sub(1) {
            out.extend_from_slice(&[0xFF, *RST.get(previous.checked_rem(8)?)?]);
        }
        out.extend_from_slice(interval);
    }
    out.extend_from_slice(&[0xFF, 0xD9]);
    Some(out)
}

/// One band: its restart intervals and the pixel rows they cover.
type Band<'b, 'a> = (&'b [&'a [u8]], usize);

/// The bands to decode, in order from the top of the frame.
fn plan<'b, 'a>(bands: &'b Bands<'a>, threads: usize) -> Option<Vec<Band<'b, 'a>>> {
    let per_band = bands.intervals.len().div_ceil(threads.max(1));
    let rows_per_band = per_band.checked_mul(bands.rows_per_interval)?;
    let mut remaining = bands.height;
    let mut out = Vec::with_capacity(threads);
    for group in bands.intervals.chunks(per_band) {
        let rows = rows_per_band.min(remaining);
        if rows == 0 {
            return None;
        }
        remaining = remaining.checked_sub(rows)?;
        out.push((group, rows));
    }
    (remaining == 0).then_some(out)
}

fn decode_bands_rgba(bands: &Bands<'_>, threads: usize) -> Option<(u32, u32, Vec<u8>)> {
    let row_bytes = bands.width.checked_mul(4)?;
    let mut pixels = vec![0_u8; row_bytes.checked_mul(bands.height)?];
    let plan = plan(bands, threads)?;
    let ok = std::thread::scope(|scope| {
        let mut rest = pixels.as_mut_slice();
        let mut workers = Vec::with_capacity(plan.len());
        for &(group, rows) in &plan {
            let (mine, tail) = rest.split_at_mut(rows.checked_mul(row_bytes)?);
            rest = tail;
            workers.push(scope.spawn(move || -> Option<()> {
                let jpeg = band_jpeg(bands, group, rows)?;
                let mut decoder = JpegDecoder::new_with_options(
                    ZCursor::new(jpeg.as_slice()),
                    options(ColorSpace::RGBA),
                );
                decoder.decode_headers().ok()?;
                (decoder.output_buffer_size()? == mine.len()).then_some(())?;
                decoder.decode_into(mine).ok()
            }));
        }
        workers
            .into_iter()
            .map(|w| w.join().ok().flatten())
            .collect::<Option<Vec<()>>>()
    });
    ok?;
    Some((
        u32::try_from(bands.width).ok()?,
        u32::try_from(bands.height).ok()?,
        pixels,
    ))
}

// Plane names (y, u, v) and geometry (w, h) read better as the letters video code uses.
#[allow(clippy::many_single_char_names)]
fn decode_whole_i420(jpeg: &[u8]) -> Option<I420Frame> {
    with_ycbcr(jpeg, None, |pixels, w, h| {
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        let luma = w.checked_mul(h)?;
        let chroma = cw.checked_mul(ch)?;
        let mut data = vec![0_u8; luma.checked_add(chroma.checked_mul(2)?)?];
        let (y, uv) = data.split_at_mut(luma);
        let (u, v) = uv.split_at_mut(chroma);
        pack_i420(pixels, w, y, u, v)?;
        I420Frame::from_padded(
            u32::try_from(w).ok()?,
            u32::try_from(h).ok()?,
            data,
            w,
            cw,
            0,
        )
    })
}

#[allow(clippy::many_single_char_names)]
fn decode_bands_i420(bands: &Bands<'_>, threads: usize) -> Option<I420Frame> {
    let (w, h) = (bands.width, bands.height);
    let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
    let luma = w.checked_mul(h)?;
    let chroma = cw.checked_mul(ch)?;
    let mut data = vec![0_u8; luma.checked_add(chroma.checked_mul(2)?)?];
    let plan = plan(bands, threads)?;
    let ok = std::thread::scope(|scope| {
        let (y_all, uv) = data.split_at_mut(luma);
        let (u_all, v_all) = uv.split_at_mut(chroma);
        let (mut y_rest, mut u_rest, mut v_rest) = (y_all, u_all, v_all);
        let mut workers = Vec::with_capacity(plan.len());
        for &(group, rows) in &plan {
            // Every band but the last is a whole number of MCU rows, so an even number of
            // pixel rows, and its chroma rows are exactly half.
            let chroma_rows = rows.div_ceil(2);
            let (y, y_tail) = y_rest.split_at_mut(rows.checked_mul(w)?);
            let (u, u_tail) = u_rest.split_at_mut(chroma_rows.checked_mul(cw)?);
            let (v, v_tail) = v_rest.split_at_mut(chroma_rows.checked_mul(cw)?);
            (y_rest, u_rest, v_rest) = (y_tail, u_tail, v_tail);
            workers.push(scope.spawn(move || -> Option<()> {
                let jpeg = band_jpeg(bands, group, rows)?;
                with_ycbcr(&jpeg, Some((w, rows)), |pixels, _, _| {
                    pack_i420(pixels, w, y, u, v)
                })
            }));
        }
        workers
            .into_iter()
            .map(|w| w.join().ok().flatten())
            .collect::<Option<Vec<()>>>()
    });
    ok?;
    I420Frame::from_padded(
        u32::try_from(w).ok()?,
        u32::try_from(h).ok()?,
        data,
        w,
        cw,
        0,
    )
}

/// Interleaved full-resolution `YCbCr` to I420 planes.
///
/// Chroma takes the top-left sample of each 2x2 block. The decoder has just upsampled it
/// from the source's own subsampling, so for a 4:2:0 camera this recovers the samples the
/// camera sent. Averaging would cost a pass and change nothing visible.
fn pack_i420(ycbcr: &[u8], width: usize, y: &mut [u8], u: &mut [u8], v: &mut [u8]) -> Option<()> {
    let row_bytes = width.checked_mul(3)?;
    let rows = y.len().checked_div(width)?;
    if ycbcr.len() != row_bytes.checked_mul(rows)? {
        return None;
    }
    for (src, dst) in ycbcr.chunks_exact(row_bytes).zip(y.chunks_exact_mut(width)) {
        for (px, out) in src.chunks_exact(3).zip(dst) {
            if let [luma, ..] = px {
                *out = *luma;
            }
        }
    }
    let cw = width.div_ceil(2);
    if u.len() != v.len() || u.len() != cw.checked_mul(rows.div_ceil(2))? {
        return None;
    }
    for ((src, u_row), v_row) in ycbcr
        .chunks_exact(row_bytes)
        .step_by(2)
        .zip(u.chunks_exact_mut(cw))
        .zip(v.chunks_exact_mut(cw))
    {
        for ((pair, cb), cr) in src.chunks(6).zip(u_row).zip(v_row) {
            if let [_, b, r, ..] = pair {
                *cb = *b;
                *cr = *r;
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::expect_used,
        clippy::unwrap_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::arithmetic_side_effects
    )]

    use super::{decode_to_i420, decode_to_rgba, decode_whole_i420, restart_bands};
    use jpeg_encoder::{ColorType, Encoder, SamplingFactor};

    /// A photo-like picture: smooth gradients with texture, in every colour.
    fn picture(width: u16, height: u16) -> Vec<u8> {
        let (w, h) = (usize::from(width), usize::from(height));
        let mut out = Vec::with_capacity(w * h * 3);
        for y in 0..h {
            for x in 0..w {
                let n = u8::try_from((x * 7 + y * 13) % 23).unwrap();
                out.push(u8::try_from(x * 255 / w).unwrap().wrapping_add(n));
                out.push(u8::try_from(y * 255 / h).unwrap().wrapping_add(n));
                out.push(u8::try_from((x + y) % 256).unwrap());
            }
        }
        out
    }

    fn jpeg(width: u16, height: u16, sampling: SamplingFactor, restart: Option<u16>) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = Encoder::new(&mut out, 85);
        encoder.set_sampling_factor(sampling);
        if let Some(interval) = restart {
            encoder.set_restart_interval(interval);
        }
        encoder
            .encode(&picture(width, height), width, height, ColorType::Rgb)
            .expect("encode fixture");
        out
    }

    /// MCUs per row for a width, given the sampling's MCU width.
    fn mcus(width: u16, mcu_w: u16) -> u16 {
        width.div_ceil(mcu_w)
    }

    const SAMPLINGS: [(&str, SamplingFactor, u16); 3] = [
        ("4:4:4", SamplingFactor::F_1_1, 8),
        ("4:2:2", SamplingFactor::F_2_1, 16),
        ("4:2:0", SamplingFactor::F_2_2, 16),
    ];

    #[test]
    fn a_row_aligned_restart_interval_is_cut_into_bands() {
        for (name, sampling, mcu_w) in SAMPLINGS {
            let j = jpeg(320, 96, sampling, Some(mcus(320, mcu_w)));
            let bands = restart_bands(&j).unwrap_or_else(|| panic!("{name}: bands"));
            assert_eq!((bands.width, bands.height), (320, 96), "{name}");
            assert!(
                bands.intervals.len() >= 6,
                "{name}: one interval per MCU row"
            );
        }
    }

    #[test]
    fn a_frame_without_restart_markers_has_no_bands() {
        assert!(restart_bands(&jpeg(320, 96, SamplingFactor::F_2_2, None)).is_none());
    }

    #[test]
    fn a_restart_interval_that_splits_a_row_has_no_bands() {
        // 320 px of 4:2:0 is 20 MCUs a row; 7 doesn't divide it.
        assert!(restart_bands(&jpeg(320, 96, SamplingFactor::F_2_2, Some(7))).is_none());
    }

    /// Bands decoded in parallel must give the picture a whole-frame decode gives.
    ///
    /// Exact for 4:4:4 and 4:2:2, where no chroma filter crosses rows. For 4:2:0 the
    /// decoder's vertical chroma upsampling can't see across a seam, so only the chroma rows
    /// at a seam may differ, and only slightly.
    #[test]
    fn parallel_bands_decode_to_the_whole_frame_picture() {
        for (name, sampling, mcu_w) in SAMPLINGS {
            for (w, h) in [(320_u16, 96_u16), (101, 57), (1280, 720)] {
                let j = jpeg(w, h, sampling, Some(mcus(w, mcu_w)));
                assert!(
                    restart_bands(&j).is_some(),
                    "{name} {w}x{h}: must take the band path"
                );
                let banded = decode_to_i420(&j).unwrap_or_else(|| panic!("{name} {w}x{h}"));
                let whole = decode_whole_i420(&j).expect("whole-frame decode");
                assert_eq!(
                    (banded.width(), banded.height()),
                    (u32::from(w), u32::from(h))
                );
                assert_eq!(banded.y(), whole.y(), "{name} {w}x{h}: luma is exact");
                let worst = banded
                    .u()
                    .iter()
                    .chain(banded.v())
                    .zip(whole.u().iter().chain(whole.v()))
                    .map(|(a, b)| a.abs_diff(*b))
                    .max()
                    .unwrap_or(0);
                if name == "4:2:0" {
                    assert!(worst <= 32, "{name} {w}x{h}: seam chroma off by {worst}");
                } else {
                    assert_eq!(worst, 0, "{name} {w}x{h}: chroma is exact");
                }
            }
        }
    }

    #[test]
    fn rgba_bands_match_a_whole_frame_rgba_decode() {
        let j = jpeg(640, 480, SamplingFactor::F_2_1, Some(mcus(640, 16)));
        let (w, h, banded) = decode_to_rgba(&j).expect("band decode");
        let mut whole = zune_jpeg::JpegDecoder::new_with_options(
            zune_core::bytestream::ZCursor::new(j.as_slice()),
            zune_core::options::DecoderOptions::default()
                .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::RGBA),
        );
        assert_eq!((w, h), (640, 480));
        assert_eq!(banded, whole.decode().expect("whole decode"));
    }

    #[test]
    fn frames_without_restart_markers_still_decode() {
        for (name, sampling, _) in SAMPLINGS {
            let frame =
                decode_to_i420(&jpeg(101, 57, sampling, None)).unwrap_or_else(|| panic!("{name}"));
            assert_eq!((frame.width(), frame.height()), (101, 57), "{name}");
            assert_eq!(frame.u().len(), 51 * 29, "{name}: 4:2:0 chroma");
        }
    }

    /// The output must keep the colour that went in, on both paths.
    #[test]
    fn a_red_frame_stays_red() {
        for (name, sampling, mcu_w) in SAMPLINGS {
            for restart in [None, Some(mcus(128, mcu_w))] {
                let pixels: Vec<u8> = [200_u8, 60, 60].repeat(128 * 64);
                let mut j = Vec::new();
                let mut encoder = Encoder::new(&mut j, 90);
                encoder.set_sampling_factor(sampling);
                if let Some(interval) = restart {
                    encoder.set_restart_interval(interval);
                }
                encoder
                    .encode(&pixels, 128, 64, ColorType::Rgb)
                    .expect("encode");
                let frame = decode_to_i420(&j).expect("decodes");
                let rgba = elementium_codec::i420_to_rgba(&frame);
                let (r, g, b) = (rgba.data[0], rgba.data[1], rgba.data[2]);
                assert!(
                    r > 150 && g < 110 && b < 110,
                    "{name} restart={restart:?}: expected red, got {r} {g} {b}"
                );
            }
        }
    }

    /// Bytes from a camera are untrusted: every truncation and corruption must come back
    /// as `None` or a frame, never a panic or an out-of-bounds read.
    #[test]
    fn truncated_and_corrupted_frames_never_panic() {
        let j = jpeg(160, 64, SamplingFactor::F_2_2, Some(mcus(160, 16)));
        for cut in (0..j.len()).step_by(7) {
            let _ = decode_to_i420(&j[..cut]);
            let _ = decode_to_rgba(&j[..cut]);
        }
        for at in (0..j.len()).step_by(11) {
            let mut bad = j.clone();
            bad[at] ^= 0xA5;
            let _ = decode_to_i420(&bad);
            let _ = decode_to_rgba(&bad);
        }
        // A cut-off frame is dropped, not half-decoded.
        assert!(decode_to_i420(&j[..j.len() / 2]).is_none());
    }
}
