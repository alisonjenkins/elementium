//! How a video tile's picture reaches the GPU: as the decoder made it.
//!
//! An I420 picture is uploaded as its own buffer, untouched, in one single-channel texture,
//! and [`TileMaterial`]'s shader converts it to RGB while drawing. That replaces a CPU
//! colour conversion per frame and uploads 1.5 bytes per pixel instead of 4. RGBA pictures
//! (from sources that only have RGBA) are uploaded as an ordinary sRGB texture, and the same
//! material draws both.
//!
//! [`upload`] is the only place a picture's geometry is trusted, so it checks everything a
//! remote sender controls (size, strides, buffer length) before a texture is sized from it.

use bevy::asset::RenderAssetUsages;
use bevy::image::ImageSampler;
use bevy::pbr::{ExtendedMaterial, MaterialExtension};
use bevy::prelude::*;
use bevy::render::render_resource::{
    AsBindGroup, Extent3d, ShaderType, TextureDimension, TextureFormat,
};
use bevy::shader::ShaderRef;
use elementium_types::{I420Frame, VideoFrame, VideoPicture};

/// The material a tile's quad is drawn with.
pub type TileMaterial = ExtendedMaterial<StandardMaterial, TilePicture>;

/// Where the shader is embedded.
const SHADER: &str = "embedded://elementium_app/call/picture.wesl";

/// The widest or tallest texture a tile asks for. Every desktop GPU wgpu supports takes
/// 8192; a picture that would need more is dropped rather than allowed to fail texture
/// creation on the render thread.
pub const MAX_TEXTURE_SIDE: u32 = 8192;

/// How the uploaded bytes are laid out, as the shader reads them.
#[derive(ShaderType, Debug, Clone, Copy, PartialEq, Eq, Default, Reflect)]
pub struct PictureLayout {
    pub width: u32,
    pub height: u32,
    /// Bytes per Y row, which is also the texture's width.
    pub y_stride: u32,
    pub uv_stride: u32,
    /// Offset of the U plane in the buffer.
    pub u_offset: u32,
    pub v_offset: u32,
    /// The texture's height.
    pub rows: u32,
    /// 0 for RGBA, 1 for I420.
    pub format: u32,
    /// 1 to draw the picture flipped left to right (the local camera preview).
    pub mirror: u32,
    // Uniforms are 16-byte aligned on WebGL2.
    pad0: u32,
    pad1: u32,
    pad2: u32,
}

impl PictureLayout {
    const RGBA: u32 = 0;
    const I420: u32 = 1;

    #[must_use]
    pub const fn is_i420(&self) -> bool {
        self.format == Self::I420
    }

    /// The same layout, drawn mirrored or not.
    #[must_use]
    pub const fn mirrored(mut self, mirror: bool) -> Self {
        self.mirror = if mirror { 1 } else { 0 };
        self
    }
}

/// The part of [`TileMaterial`] that carries the picture.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
pub struct TilePicture {
    #[uniform(100)]
    pub layout: PictureLayout,
    #[texture(101)]
    #[sampler(102)]
    pub pixels: Handle<Image>,
    /// The part of the picture the quad shows: its left, top, width and height, from 0 to 1
    /// across the picture. [`WHOLE_PICTURE`] unless a share is zoomed in.
    #[uniform(103)]
    pub view: Vec4,
}

/// A [`TilePicture::view`] of all of the picture.
pub const WHOLE_PICTURE: Vec4 = Vec4::new(0.0, 0.0, 1.0, 1.0);

impl Default for TilePicture {
    fn default() -> Self {
        Self {
            layout: PictureLayout::default(),
            pixels: Handle::default(),
            view: WHOLE_PICTURE,
        }
    }
}

/// A [`TilePicture::view`] of the part of the picture in `rect`, from 0 to 1 across it.
#[must_use]
pub fn view_of(rect: Rect) -> Vec4 {
    rect.min.extend(rect.width()).extend(rect.height())
}

impl MaterialExtension for TilePicture {
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
}

/// Registers the material. Where the render plugins are present it gets its pipeline and
/// shader; in a headless app it is only an asset type, so tiles still work in tests.
pub fn add_material(app: &mut App) {
    if app.is_plugin_added::<MaterialPlugin<StandardMaterial>>() {
        bevy::asset::embedded_asset!(app, "picture.wesl");
        app.add_plugins(MaterialPlugin::<TileMaterial>::default());
    } else if !app.world().contains_resource::<Assets<TileMaterial>>() {
        app.init_asset::<TileMaterial>();
    }
}

/// A picture ready to go into a tile's image.
#[derive(Debug)]
pub struct Upload {
    pub layout: PictureLayout,
    pub format: TextureFormat,
    /// Texture size.
    pub extent: UVec2,
    pub data: Vec<u8>,
}

/// Why a picture was not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Rejected {
    #[error("the picture has an empty side")]
    Empty,
    #[error("the picture needs a texture larger than {MAX_TEXTURE_SIDE} on a side")]
    TooLarge,
    #[error("the picture's buffer does not match its size")]
    Malformed,
    /// A camera's JPEG, which the call pipeline decodes before anything is shown.
    #[error("the picture is still compressed")]
    Compressed,
}

/// Turn a picture into the bytes and layout its tile uploads, without copying the pixels.
///
/// # Errors
///
/// [`Rejected`] when the picture is empty, would need an oversized texture, or its buffer
/// disagrees with its geometry.
pub fn upload(picture: VideoPicture) -> Result<Upload, Rejected> {
    match picture {
        VideoPicture::Rgba(frame) => rgba(frame),
        VideoPicture::I420(frame) => i420(frame),
        VideoPicture::Mjpeg(_) => Err(Rejected::Compressed),
    }
}

fn rgba(frame: VideoFrame) -> Result<Upload, Rejected> {
    let (width, height) = (frame.width, frame.height);
    if width == 0 || height == 0 {
        return Err(Rejected::Empty);
    }
    if width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
        return Err(Rejected::TooLarge);
    }
    let bytes = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4));
    if bytes.is_none() || u64::try_from(frame.data.len()).ok() != bytes {
        return Err(Rejected::Malformed);
    }
    Ok(Upload {
        layout: PictureLayout {
            width,
            height,
            y_stride: width,
            rows: height,
            format: PictureLayout::RGBA,
            ..default()
        },
        format: TextureFormat::Rgba8UnormSrgb,
        extent: UVec2::new(width, height),
        data: frame.data,
    })
}

fn i420(frame: I420Frame) -> Result<Upload, Rejected> {
    let (width, height) = (frame.width(), frame.height());
    if width == 0 || height == 0 {
        return Err(Rejected::Empty);
    }
    let stride = u32::try_from(frame.y_stride()).map_err(|_| Rejected::TooLarge)?;
    let uv_stride = u32::try_from(frame.uv_stride()).map_err(|_| Rejected::TooLarge)?;
    if stride > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
        return Err(Rejected::TooLarge);
    }
    if uv_stride > stride {
        return Err(Rejected::Malformed);
    }
    let Some(geometry) = i420_geometry(stride, uv_stride, height) else {
        return Err(Rejected::TooLarge);
    };
    if geometry.rows > MAX_TEXTURE_SIDE {
        return Err(Rejected::TooLarge);
    }
    let (Ok(end), Ok(texture_bytes)) = (
        usize::try_from(geometry.end),
        usize::try_from(geometry.texture_bytes),
    ) else {
        return Err(Rejected::TooLarge);
    };
    let mut data = frame.into_data();
    if data.len() < end {
        return Err(Rejected::Malformed);
    }
    // The texture is whole rows of the stride. Truncating frees nothing and moves nothing;
    // only a buffer that ends mid-row grows, by less than one row.
    data.truncate(end);
    data.resize(texture_bytes, 0);
    Ok(Upload {
        layout: PictureLayout {
            width,
            height,
            y_stride: stride,
            uv_stride,
            u_offset: geometry.u_offset,
            v_offset: geometry.v_offset,
            rows: geometry.rows,
            format: PictureLayout::I420,
            ..default()
        },
        format: TextureFormat::R8Unorm,
        extent: UVec2::new(stride, geometry.rows),
        data,
    })
}

/// Where an I420 buffer's planes sit, and the texture that holds it.
struct I420Geometry {
    u_offset: u32,
    v_offset: u32,
    /// Bytes the three planes occupy.
    end: u32,
    /// Texture height in rows of `stride`.
    rows: u32,
    texture_bytes: u32,
}

/// Plane offsets and texture size, or `None` when any of them would not fit in 32 bits.
fn i420_geometry(stride: u32, uv_stride: u32, height: u32) -> Option<I420Geometry> {
    let chroma = uv_stride.checked_mul(height.div_ceil(2))?;
    let u_offset = stride.checked_mul(height)?;
    let v_offset = u_offset.checked_add(chroma)?;
    let end = v_offset.checked_add(chroma)?;
    if stride == 0 {
        return None;
    }
    let rows = end.div_ceil(stride);
    let texture_bytes = rows.checked_mul(stride)?;
    Some(I420Geometry {
        u_offset,
        v_offset,
        end,
        rows,
        texture_bytes,
    })
}

/// A one-pixel picture of one colour, for a tile with nothing to show yet.
#[must_use]
pub fn solid(rgba: [u8; 4]) -> Upload {
    Upload {
        layout: PictureLayout {
            width: 1,
            height: 1,
            y_stride: 1,
            rows: 1,
            format: PictureLayout::RGBA,
            ..default()
        },
        format: TextureFormat::Rgba8UnormSrgb,
        extent: UVec2::ONE,
        data: rgba.to_vec(),
    }
}

/// A new image holding `upload`.
#[must_use]
pub fn image(upload: Upload) -> Image {
    let mut image = Image::new(
        Extent3d {
            width: upload.extent.x,
            height: upload.extent.y,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        upload.data,
        upload.format,
        // Render world only: Bevy then moves each frame's bytes into the texture it
        // already has. With the default (main world too) it clones the whole frame on every
        // extract, and keeps a second copy resident. Nothing reads a tile's pixels on the CPU.
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::linear();
    image
}

/// Put `upload` in `image`, reusing its texture when the shape is unchanged.
pub fn replace(image: &mut Image, upload: Upload) {
    let same = image.texture_descriptor.format == upload.format
        && image.width() == upload.extent.x
        && image.height() == upload.extent.y;
    if same {
        image.data = Some(upload.data);
    } else {
        *image = self::image(upload);
    }
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::arithmetic_side_effects,
    reason = "tests build small fixed pictures"
)]
mod tests {
    use super::*;

    fn i420_frame(width: u32, height: u32, y_stride: usize, uv_stride: usize) -> I420Frame {
        let h = usize::try_from(height).unwrap();
        let len = y_stride * h + uv_stride * h.div_ceil(2) * 2;
        let data = (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect();
        I420Frame::from_padded(width, height, data, y_stride, uv_stride, 7).unwrap()
    }

    #[test]
    fn an_i420_picture_is_uploaded_as_its_own_buffer() {
        let frame = i420_frame(64, 48, 64, 32);
        let before = frame.y().as_ptr();
        let upload = upload(VideoPicture::I420(frame)).unwrap();
        assert_eq!(
            upload.data.as_ptr(),
            before,
            "no copy between decoder and texture"
        );
        assert_eq!(upload.format, TextureFormat::R8Unorm);
        assert_eq!(upload.extent, UVec2::new(64, 72));
        assert_eq!(upload.layout.u_offset, 64 * 48);
        assert_eq!(upload.layout.v_offset, 64 * 48 + 32 * 24);
        assert!(upload.layout.is_i420());
    }

    #[test]
    fn padded_strides_are_kept_for_the_shader() {
        let upload = upload(VideoPicture::I420(i420_frame(60, 30, 64, 40))).unwrap();
        assert_eq!(upload.layout.y_stride, 64);
        assert_eq!(upload.layout.uv_stride, 40);
        assert_eq!(upload.extent.x, 64);
        assert_eq!(
            upload.data.len(),
            64 * usize::try_from(upload.extent.y).unwrap()
        );
    }

    #[test]
    fn an_odd_sized_picture_fills_whole_texture_rows() {
        let upload = upload(VideoPicture::I420(i420_frame(33, 17, 33, 17))).unwrap();
        // 33*17 luma + 2 * 17*9 chroma = 867 bytes, so 27 rows of 33.
        assert_eq!(upload.extent, UVec2::new(33, 27));
        assert_eq!(upload.data.len(), 33 * 27);
    }

    #[test]
    fn a_picture_wider_than_a_texture_is_refused() {
        let frame = i420_frame(9000, 2, 9000, 4500);
        assert_eq!(
            upload(VideoPicture::I420(frame)).unwrap_err(),
            Rejected::TooLarge
        );
    }

    #[test]
    fn a_chroma_stride_wider_than_the_luma_stride_is_refused() {
        let frame = i420_frame(16, 16, 16, 32);
        assert_eq!(
            upload(VideoPicture::I420(frame)).unwrap_err(),
            Rejected::Malformed
        );
    }

    #[test]
    fn an_rgba_picture_must_fill_its_buffer() {
        let short = VideoFrame {
            width: 4,
            height: 4,
            data: vec![0; 63],
            timestamp_us: 0,
        };
        assert_eq!(
            upload(VideoPicture::Rgba(short)).unwrap_err(),
            Rejected::Malformed
        );
        let empty = VideoFrame {
            width: 0,
            height: 4,
            data: vec![],
            timestamp_us: 0,
        };
        assert_eq!(
            upload(VideoPicture::Rgba(empty)).unwrap_err(),
            Rejected::Empty
        );
    }

    #[test]
    fn a_same_shaped_picture_reuses_the_texture() {
        let mut shown = image(upload(VideoPicture::I420(i420_frame(64, 48, 64, 32))).unwrap());
        let next = upload(VideoPicture::I420(i420_frame(64, 48, 64, 32))).unwrap();
        let bytes = next.data.as_ptr();
        replace(&mut shown, next);
        assert_eq!(shown.data.as_ref().unwrap().as_ptr(), bytes);
        let bigger = upload(VideoPicture::I420(i420_frame(128, 96, 128, 64))).unwrap();
        replace(&mut shown, bigger);
        assert_eq!(shown.width(), 128);
    }

    /// Compressed bytes are never uploaded as though they were pixels.
    #[test]
    fn a_compressed_picture_is_refused() {
        let jpeg = elementium_types::MjpegFrame::new(64, 48, vec![0xFF, 0xD8, 0xFF, 0xD9], 0);
        assert_eq!(
            upload(VideoPicture::Mjpeg(jpeg)).unwrap_err(),
            Rejected::Compressed
        );
    }
}
