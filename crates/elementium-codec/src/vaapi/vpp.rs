//! Converting between pixel layouts on the GPU.
//!
//! A hardware JPEG decoder produces whatever the JPEG was: 4:2:2 for most UVC webcams,
//! 4:2:0 for most files. A hardware encoder reads NV12, which is 4:2:0. When those differ
//! something has to convert, and the post-processor is the only place that can do it
//! without the frame leaving the GPU.
//!
//! That is the whole reason this exists. Without it the accelerated path works only for
//! cameras that happen to emit 4:2:0, and every other camera falls back to decoding on the
//! CPU — which is the cost the accelerated path was built to remove.
//!
//! # Resizing is asked for by name
//!
//! The same call can scale, and a camera usually captures larger than a call sends
//! (1080p in, 720p out), so scaling here keeps that step on the GPU too. It is a separate
//! constructor, [`Converter::new_scaling_to_nv12`], rather than something
//! [`Converter::new_to_nv12`] does quietly: a converter that resized whenever sizes
//! disagreed would turn a geometry mismatch into a soft picture rather than an error, and
//! geometry mismatches are worth hearing about.

use std::sync::Arc;

use libva_sys::va_display_drm as va;

use super::display::Display;
use super::resource::{Buffer, Config, Context, SurfaceId, SurfacePool};
use super::status::{Status, check};

/// Output surfaces, alternating so the encoder can still be reading the previous one.
const SURFACE_COUNT: usize = 2;

/// A colour-space converter running on the GPU.
pub struct Converter {
    context: Context,
    outputs: SurfacePool,
    display: Arc<Display>,
    /// The size of the pictures converted from.
    source: (u32, u32),
    width: u32,
    height: u32,
    next: u64,
}

/// Why a scaling converter was refused before any driver call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleRefusal {
    /// A side is zero.
    Empty,
    /// The output is larger than the source on some side. Enlarging on the way to an
    /// encoder sends more bits for no more detail, and nothing here asks for it.
    Enlarging,
    /// A side does not fit the 16-bit rectangle VAAPI describes regions with.
    TooLarge,
}

/// Whether a picture of `source` size may be scaled to `output` on the GPU.
///
/// Checked before any driver call, so a size the post-processor could only mangle (a
/// region wrapped to 16 bits, an enlargement nobody asked for) is refused with a reason
/// and the caller falls back to the CPU.
///
/// # Errors
///
/// The [`ScaleRefusal`] that applies.
pub fn check_scale(source: (u32, u32), output: (u32, u32)) -> Result<(), ScaleRefusal> {
    let sides = [source.0, source.1, output.0, output.1];
    if sides.contains(&0) {
        return Err(ScaleRefusal::Empty);
    }
    if sides.iter().any(|side| u16::try_from(*side).is_err()) {
        return Err(ScaleRefusal::TooLarge);
    }
    if output.0 > source.0 || output.1 > source.1 {
        return Err(ScaleRefusal::Enlarging);
    }
    Ok(())
}

impl Converter {
    /// Build a converter producing NV12 surfaces of this size, from pictures of the same
    /// size.
    ///
    /// # Errors
    ///
    /// Returns [`Status`] if the device has no post-processor, or the resources cannot be
    /// created. Either means the caller must convert on the CPU instead.
    pub fn new_to_nv12(display: &Arc<Display>, width: u32, height: u32) -> Result<Self, Status> {
        Self::build(display, (width, height), (width, height))
    }

    /// Build a converter that also shrinks: pictures of `source` size come out as NV12 of
    /// `output` size, scaled on the GPU.
    ///
    /// # Errors
    ///
    /// Returns [`Status`] if the sizes fail [`check_scale`], if the device has no
    /// post-processor, or if the resources cannot be created. Each means the caller must
    /// scale on the CPU instead.
    pub fn new_scaling_to_nv12(
        display: &Arc<Display>,
        source: (u32, u32),
        output: (u32, u32),
    ) -> Result<Self, Status> {
        check_scale(source, output).map_err(|refusal| {
            Status::detected(match refusal {
                ScaleRefusal::Empty => "a scaled picture has an empty side",
                ScaleRefusal::Enlarging => "the post-processor is only asked to shrink",
                ScaleRefusal::TooLarge => "a side is too large for a VAAPI region",
            })
        })?;
        Self::build(display, source, output)
    }

    fn build(display: &Arc<Display>, source: (u32, u32), output: (u32, u32)) -> Result<Self, Status> {
        let (width, height) = output;
        // Post-processing hangs off a pseudo-profile rather than a codec, since it is not
        // tied to one.
        let mut attributes = [va::VAConfigAttrib {
            type_: va::VAConfigAttribType_VAConfigAttribRTFormat,
            value: va::VA_RT_FORMAT_YUV420,
        }];
        let config = Config::for_video_processing(display, &mut attributes)?;

        let mut outputs = SurfacePool::new_nv12(display, width, height, SURFACE_COUNT)?;
        let context = Context::new(config, width, height, outputs.raw())?;

        Ok(Self {
            context,
            outputs,
            display: Arc::clone(display),
            source,
            width,
            height,
            next: 0,
        })
    }

    /// Convert `source` into an NV12 surface and return it.
    ///
    /// The returned surface belongs to this converter and is reused, so a caller must be
    /// finished with it before the next call.
    ///
    /// # Errors
    ///
    /// Returns [`Status`] if the driver refuses the conversion.
    pub fn to_nv12(&mut self, source: SurfaceId) -> Result<SurfaceId, Status> {
        let slot = usize::try_from(
            self.next
                .checked_rem(u64::try_from(SURFACE_COUNT).unwrap_or(1))
                .unwrap_or(0),
        )
        .unwrap_or(0);
        let output = self.outputs.surfaces().get(slot).copied().ok_or(Status::detected("no output surface available"))?;

        // Each region covers its whole picture: this never crops. The two differ only for
        // a scaling converter. Held in locals because the parameter buffer points at them
        // and the driver reads it when the picture ends, not when it is created.
        let source_region = va::VARectangle {
            x: 0,
            y: 0,
            width: u16::try_from(self.source.0).unwrap_or(u16::MAX),
            height: u16::try_from(self.source.1).unwrap_or(u16::MAX),
        };
        let region = va::VARectangle {
            x: 0,
            y: 0,
            width: u16::try_from(self.width).unwrap_or(u16::MAX),
            height: u16::try_from(self.height).unwrap_or(u16::MAX),
        };

        // SAFETY: a C struct of integers and pointers; all-zeroes is valid, and every field
        // the driver reads is set below.
        let mut pipeline: va::VAProcPipelineParameterBuffer = unsafe { std::mem::zeroed() };
        pipeline.surface = source.raw();
        pipeline.surface_region = std::ptr::addr_of!(source_region);
        pipeline.output_region = std::ptr::addr_of!(region);
        pipeline.output_background_color = 0xFF00_0000;
        // BT.601 both ways, which is what a webcam's JPEG carries and what a call's H.264
        // is interpreted as. Declaring one and meaning the other shifts every colour
        // slightly -- visible on skin tones and on nothing else, which makes it the kind of
        // fault that gets reported as "the picture looks a bit off".
        pipeline.surface_color_standard = va::_VAProcColorStandardType_VAProcColorStandardBT601;
        pipeline.output_color_standard = va::_VAProcColorStandardType_VAProcColorStandardBT601;
        pipeline.filter_flags = va::VA_FRAME_PICTURE;

        let buffer = Buffer::new(
            &self.context,
            va::VABufferType_VAProcPipelineParameterBufferType,
            &mut pipeline,
        )?;

        self.submit(output, &buffer)?;
        self.next = self.next.saturating_add(1);
        Ok(output)
    }

    /// Begin, render and end one conversion, then wait for it.
    fn submit(&self, output: SurfaceId, buffer: &Buffer) -> Result<(), Status> {
        let handle = self.display.handle();
        let context = self.context.id().raw();

        check(
            // SAFETY: the output belongs to this converter's pool and the context is live.
            unsafe { va::vaBeginPicture(handle, context, output.raw()) },
            "vaBeginPicture",
        )?;

        let mut ids = [buffer.id().raw()];
        // SAFETY: a live buffer id created against this context.
        let rendered = unsafe {
            va::vaRenderPicture(
                handle,
                context,
                ids.as_mut_ptr(),
                i32::try_from(ids.len()).unwrap_or(0),
            )
        };
        if let Err(e) = check(rendered, "vaRenderPicture") {
            // The picture must be ended even on failure, or the context is left mid-picture
            // and every later frame fails too.
            // SAFETY: a picture is in progress on this context.
            unsafe {
                va::vaEndPicture(handle, context);
            }
            return Err(e);
        }

        // SAFETY: a picture is in progress on this context.
        check(unsafe { va::vaEndPicture(handle, context) }, "vaEndPicture")?;
        // Waited for here: the surface is handed straight to an encoder, and one that read
        // it before the conversion landed would encode the previous frame.
        check(
            // SAFETY: the surface was just written.
            unsafe { va::vaSyncSurface(handle, output.raw()) },
            "vaSyncSurface",
        )
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::many_single_char_names
)]
mod tests {
    use super::super::display::Display;
    use super::super::image::{SurfaceDownload, SurfaceUpload};
    use super::super::resource::SurfacePool;
    use super::{Converter, ScaleRefusal, check_scale};
    use elementium_types::I420Frame;

    const W: u32 = 640;
    const H: u32 = 480;
    const WIDTH: usize = 640;
    const HEIGHT: usize = 480;

    /// Converting NV12 to NV12 must leave the picture alone.
    ///
    /// A weaker check than converting from 4:2:2, and the one that can be built without a
    /// decoder: it still exercises the whole pipeline -- config, context, parameter buffer,
    /// begin, render, end, sync -- and a converter that dropped, shifted or blanked the
    /// picture fails it. What it cannot catch is a colour-space error, which needs a real
    /// 4:2:2 source and is checked where the decoder feeds this.
    #[test]
    fn a_conversion_preserves_the_picture() {
        let Some(display) = Display::open_any().map(std::sync::Arc::new) else {
            return; // No GPU on this machine.
        };
        let Ok(pool) = SurfacePool::new_nv12(&display, W, H, 1) else {
            return;
        };
        let source = pool.surfaces().first().copied().expect("one surface");
        let Ok(mut upload) = SurfaceUpload::new(&display, W, H) else {
            return;
        };

        // A gradient with a band, so a shifted or blanked picture is visible.
        let mut luma = vec![0_u8; WIDTH * HEIGHT];
        for row in 0..HEIGHT {
            for col in 0..WIDTH {
                luma[row * WIDTH + col] = if (100..140).contains(&row) {
                    200
                } else {
                    u8::try_from(col / 4).unwrap_or(0)
                };
            }
        }
        let frame = I420Frame::from_planes(
            W,
            H,
            &luma,
            &vec![90; (WIDTH / 2) * (HEIGHT / 2)],
            &vec![240; (WIDTH / 2) * (HEIGHT / 2)],
            0,
        )
        .expect("planes match the geometry");
        upload.upload(&frame, source).expect("upload");

        let Ok(mut converter) = Converter::new_to_nv12(&display, W, H) else {
            return; // No post-processor on this machine.
        };
        let output = converter.to_nv12(source).expect("convert");

        let mut download = SurfaceDownload::new(&display, W, H).expect("download image");
        let bytes = download.read(output).expect("read back");
        let layout = download.layout().expect("two planes");

        for row in [0, 50, 120, 300, HEIGHT - 1] {
            for col in [0, 200, WIDTH - 1] {
                let got = bytes[layout.luma_offset + row * layout.luma_pitch + col];
                let want = luma[row * WIDTH + col];
                assert!(
                    got.abs_diff(want) <= 2,
                    "luma at {row},{col} came back {got}, was {want}"
                );
            }
        }
        assert_eq!(bytes[layout.chroma_offset], 90, "U survived the conversion");
        assert_eq!(
            bytes[layout.chroma_offset + 1],
            240,
            "V survived the conversion"
        );
    }

    /// The converter must exist before anything relies on it, and a machine without a
    /// post-processor must say so rather than producing surfaces that are never written.
    #[test]
    fn a_converter_reports_whether_it_can_be_built() {
        let Some(display) = Display::open_any().map(std::sync::Arc::new) else {
            return;
        };
        match Converter::new_to_nv12(&display, W, H) {
            Ok(converter) => assert_eq!((converter.width, converter.height), (W, H)),
            Err(e) => {
                // Acceptable, and the caller falls back -- but it must be a real reason.
                assert!(!e.describe().is_empty());
            }
        }
    }

    /// A 1080p camera sent at 720p is the case scaling exists for, and an equal size is
    /// allowed so a same-size converter could be built through the same check.
    #[test]
    fn shrinking_and_keeping_the_size_are_allowed() {
        assert_eq!(check_scale((1920, 1080), (1280, 720)), Ok(()));
        assert_eq!(check_scale((640, 480), (640, 480)), Ok(()));
        assert_eq!(check_scale((1920, 1080), (1920, 720)), Ok(()));
    }

    /// Enlarging on either side is refused, rather than encoding more pixels with no detail.
    #[test]
    fn enlarging_is_refused() {
        assert_eq!(check_scale((640, 480), (1280, 720)), Err(ScaleRefusal::Enlarging));
        assert_eq!(check_scale((640, 480), (640, 481)), Err(ScaleRefusal::Enlarging));
        assert_eq!(check_scale((640, 480), (641, 480)), Err(ScaleRefusal::Enlarging));
    }

    /// An empty side, on either picture, never reaches the driver.
    #[test]
    fn an_empty_side_is_refused() {
        assert_eq!(check_scale((0, 480), (320, 240)), Err(ScaleRefusal::Empty));
        assert_eq!(check_scale((640, 480), (320, 0)), Err(ScaleRefusal::Empty));
    }

    /// A side past 65535 would wrap in VAAPI's 16-bit rectangle and scale a sliver of the
    /// picture; it is refused instead.
    #[test]
    fn a_side_too_large_for_a_region_is_refused() {
        assert_eq!(check_scale((70_000, 480), (640, 480)), Err(ScaleRefusal::TooLarge));
        assert_eq!(check_scale((65_535, 480), (640, 480)), Ok(()));
    }

    /// Scaling on the GPU keeps the picture: a band drawn at a known height in the source
    /// lands at the proportional height in the output.
    #[test]
    fn a_scaled_picture_keeps_its_content_in_proportion() {
        const OUT_W: u32 = 320;
        const OUT_H: u32 = 240;
        let Some(display) = Display::open_any().map(std::sync::Arc::new) else {
            return; // No GPU on this machine.
        };
        let Ok(pool) = SurfacePool::new_nv12(&display, W, H, 1) else {
            return;
        };
        let source = pool.surfaces().first().copied().expect("one surface");
        let Ok(mut upload) = SurfaceUpload::new(&display, W, H) else {
            return;
        };
        // Bright rows 200..280 of 480: rows 100..140 of 240 once halved.
        let mut luma = vec![40_u8; WIDTH * HEIGHT];
        for row in 200..280 {
            luma[row * WIDTH..(row + 1) * WIDTH].fill(220);
        }
        let frame = I420Frame::from_planes(
            W,
            H,
            &luma,
            &vec![128; (WIDTH / 2) * (HEIGHT / 2)],
            &vec![128; (WIDTH / 2) * (HEIGHT / 2)],
            0,
        )
        .expect("planes match the geometry");
        upload.upload(&frame, source).expect("upload");

        let Ok(mut converter) = Converter::new_scaling_to_nv12(&display, (W, H), (OUT_W, OUT_H))
        else {
            return; // No post-processor on this machine.
        };
        let output = converter.to_nv12(source).expect("scale");
        let mut download = SurfaceDownload::new(&display, OUT_W, OUT_H).expect("download image");
        let bytes = download.read(output).expect("read back");
        let layout = download.layout().expect("two planes");
        let at = |row: usize| bytes[layout.luma_offset + row * layout.luma_pitch + 160];
        for row in [0, 50, 90, 150, 200, 239] {
            assert!(at(row).abs_diff(40) <= 8, "row {row} should be background, got {}", at(row));
        }
        for row in [104, 120, 136] {
            assert!(at(row).abs_diff(220) <= 8, "row {row} should be the band, got {}", at(row));
        }
    }
}
