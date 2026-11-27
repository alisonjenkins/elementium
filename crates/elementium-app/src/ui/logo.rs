//! The Photon logo, cut out of its flat backdrop so it can float over the 3D scene.
//!
//! The source artwork is an opaque RGB square on a solid navy fill. [`color_to_alpha`]
//! turns that fill transparent (the "colour to alpha" method), keeping the glow around the
//! prism as soft partial alpha instead of a hard edge.

use bevy::asset::RenderAssetUsages;
use bevy::image::{CompressedImageFormats, ImageSampler, ImageType};
use bevy::prelude::*;

/// The artwork, embedded so the native, browser and headset builds need no asset path.
const LOGO_PNG: &[u8] = include_bytes!("../../assets/branding/photon-logo.png");

/// The part of the 1254 px square that holds the prism, beam and word mark.
pub const LOGO_CROP: Rect = Rect {
    min: Vec2::new(180.0, 270.0),
    max: Vec2::new(1120.0, 910.0),
};

/// Why the embedded logo could not be turned into an image.
#[derive(Debug, thiserror::Error)]
pub enum LogoError {
    #[error("the embedded logo PNG did not decode: {0}")]
    Decode(#[from] bevy::image::TextureError),
    #[error("the decoded logo is not 8-bit RGBA ({0:?})")]
    Format(bevy::render::render_resource::TextureFormat),
    #[error("the decoded logo has no pixel data")]
    NoData,
}

/// The logo with its backdrop keyed out, ready to show on a transparent surface.
///
/// # Errors
/// [`LogoError`] if the embedded PNG does not decode to 8-bit RGBA.
pub fn logo_image() -> Result<Image, LogoError> {
    let mut image = Image::from_buffer(
        LOGO_PNG,
        ImageType::Extension("png"),
        CompressedImageFormats::NONE,
        true,
        ImageSampler::linear(),
        RenderAssetUsages::RENDER_WORLD,
    )?;
    let format = image.texture_descriptor.format;
    if format.block_copy_size(None) != Some(4) {
        return Err(LogoError::Format(format));
    }
    let pixels = image.data.as_mut().ok_or(LogoError::NoData)?;
    let backdrop = pixels
        .get(..3)
        .and_then(|corner| <[u8; 3]>::try_from(corner).ok())
        .ok_or(LogoError::NoData)?;
    color_to_alpha(pixels, backdrop);
    Ok(image)
}

/// Alpha below this is compression noise in the backdrop, not part of the artwork.
const NOISE_FLOOR: f32 = 0.08;

/// Make every RGBA pixel's `backdrop` component transparent, in place.
///
/// A pixel equal to `backdrop`, or within [`NOISE_FLOOR`] of it, becomes fully transparent. A pixel that is a blend of some
/// colour over `backdrop` keeps that colour, with the blend's weight as its alpha, so the
/// result drawn over `backdrop` again looks like the source.
pub fn color_to_alpha(rgba: &mut [u8], backdrop: [u8; 3]) {
    let backdrop = backdrop.map(unit);
    for pixel in rgba.chunks_exact_mut(4) {
        let mut colour = [0.0_f32; 3];
        for (out, byte) in colour.iter_mut().zip(pixel.iter()) {
            *out = unit(*byte);
        }
        let alpha = colour
            .iter()
            .zip(backdrop)
            .map(|(&c, b)| channel_alpha(c, b))
            .fold(0.0_f32, f32::max);
        let shown = ((alpha - NOISE_FLOOR) / (1.0 - NOISE_FLOOR)).max(0.0);
        let keyed = colour
            .iter()
            .zip(backdrop)
            .map(|(&c, b)| if alpha > 0.0 { (c - b) / alpha + b } else { c });
        for (byte, value) in pixel.iter_mut().zip(keyed) {
            *byte = byte_of(value);
        }
        if let Some(a) = pixel.get_mut(3) {
            *a = byte_of(shown);
        }
    }
}

/// How opaque a channel value must be over `backdrop` to come out as `colour`.
///
/// The artwork is light on a dark fill, so a channel darker than the fill is noise. It
/// counts by its plain difference, not scaled by the fill: with a fill channel near zero,
/// scaling would turn a one-step dip into an opaque black speck.
fn channel_alpha(colour: f32, backdrop: f32) -> f32 {
    if colour > backdrop {
        (colour - backdrop) / (1.0 - backdrop)
    } else if colour < backdrop {
        backdrop - colour
    } else {
        0.0
    }
}

fn unit(byte: u8) -> f32 {
    f32::from(byte) / 255.0
}

#[allow(
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0..=255 and rounded first, so the cast is exact"
)]
fn byte_of(value: f32) -> u8 {
    (value.clamp(0.0, 1.0) * 255.0).round() as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAVY: [u8; 3] = [3, 11, 46];

    fn keyed(rgb: [u8; 3]) -> [u8; 4] {
        let mut pixel = [rgb[0], rgb[1], rgb[2], 255];
        color_to_alpha(&mut pixel, NAVY);
        pixel
    }

    #[test]
    fn the_backdrop_turns_fully_transparent() {
        assert_eq!(keyed(NAVY)[3], 0);
    }

    #[test]
    fn noise_close_to_the_backdrop_turns_fully_transparent() {
        for rgb in [[4, 12, 48], [3, 13, 44], [2, 11, 47]] {
            assert_eq!(keyed(rgb)[3], 0, "{rgb:?}");
        }
    }

    #[test]
    fn white_stays_opaque_white() {
        assert_eq!(keyed([255, 255, 255]), [255, 255, 255, 255]);
    }

    #[test]
    fn a_half_blend_of_white_keeps_white_just_under_half_alpha() {
        let half = NAVY.map(|b| byte_of(f32::midpoint(unit(b), 1.0)));
        let [r, g, bl, a] = keyed(half);
        assert!([r, g, bl].iter().all(|&c| c >= 253), "{r} {g} {bl}");
        assert!((114..=119).contains(&a), "alpha {a}");
    }

    #[test]
    fn a_keyed_grey_drawn_over_the_backdrop_looks_like_the_source() {
        let grey = [128, 128, 128];
        let [r, g, b, a] = keyed(grey);
        assert!(a > 0, "alpha {a}");
        let alpha = unit(a);
        for ((out, back), source) in [r, g, b].into_iter().zip(NAVY).zip(grey) {
            let drawn = byte_of((unit(out) - unit(back)).mul_add(alpha, unit(back)));
            // The noise floor trims a little alpha, so the redraw comes out slightly darker.
            assert!(drawn.abs_diff(source) <= 16, "{drawn} vs {source}");
        }
    }

    #[test]
    fn a_colour_darker_than_the_backdrop_stays_faint() {
        let alpha = keyed([0, 0, 0])[3];
        assert!(alpha > 0 && alpha < 64, "alpha {alpha}");
    }

    #[test]
    fn every_pixel_of_a_buffer_is_keyed() {
        let mut two = [3, 11, 46, 255, 255, 255, 255, 255];
        color_to_alpha(&mut two, NAVY);
        assert_eq!(two, [3, 11, 46, 0, 255, 255, 255, 255]);
    }

    #[test]
    fn the_embedded_logo_decodes_and_its_corner_is_transparent() {
        let image = logo_image();
        assert!(image.is_ok(), "{image:?}");
        let corner = image
            .ok()
            .and_then(|i| i.data)
            .and_then(|d| d.get(3).copied());
        assert_eq!(corner, Some(0));
    }
}
