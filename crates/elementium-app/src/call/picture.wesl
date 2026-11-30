// Draws a video tile's picture straight from the decoder's I420 buffer.
//
// The buffer is uploaded untouched as one R8 texture `y_stride` texels wide: the Y plane's
// rows first, then the U and V planes packed after it at their own stride. Luma is sampled
// with the hardware filter from the top `height` rows. Chroma rows are narrower than the
// texture, so each chroma byte is found by its offset in the buffer and filtered by hand.
// Converting here instead of on the CPU saves a full colour conversion per frame and uploads
// 1.5 bytes per pixel instead of 4.
//
// RGBA pictures (sources that only have RGBA) take the `format == 0` path: an ordinary
// sRGB texture of `width` x `height`.

import bevy_pbr::render::{
    forward_io::{VertexOutput, FragmentOutput},
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::main_pass_post_lighting_processing,
};

struct PictureLayout {
    width: u32,
    height: u32,
    y_stride: u32,
    uv_stride: u32,
    u_offset: u32,
    v_offset: u32,
    rows: u32,
    format: u32,
    mirror: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> picture: PictureLayout;
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var pixels: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var pixels_sampler: sampler;
// The part of the picture shown: left, top, width, height, from 0 to 1 across it.
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var<uniform> view: vec4<f32>;

// One byte of the uploaded buffer, by its offset.
fn byte_at(index: u32) -> f32 {
    let w = max(picture.y_stride, 1u);
    return textureLoad(pixels, vec2<u32>(index % w, index / w), 0).r;
}

// A chroma plane starting at `offset`, bilinearly filtered at `pos` (in chroma samples).
fn chroma(offset: u32, pos: vec2<f32>) -> f32 {
    let last = vec2<f32>(
        f32(max((picture.width + 1u) / 2u, 1u) - 1u),
        f32(max((picture.height + 1u) / 2u, 1u) - 1u),
    );
    let p = pos - vec2<f32>(0.5);
    let base = floor(p);
    let f = clamp(p - base, vec2<f32>(0.0), vec2<f32>(1.0));
    let lo = vec2<u32>(clamp(base, vec2<f32>(0.0), last));
    let hi = vec2<u32>(clamp(base + vec2<f32>(1.0), vec2<f32>(0.0), last));
    let s = picture.uv_stride;
    let a = byte_at(offset + lo.y * s + lo.x);
    let b = byte_at(offset + lo.y * s + hi.x);
    let c = byte_at(offset + hi.y * s + lo.x);
    let d = byte_at(offset + hi.y * s + hi.x);
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    let low = c / 12.92;
    let high = pow((c + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(high, low, c <= vec3<f32>(0.04045));
}

// BT.601 full range, the same coefficients as `elementium_codec::i420_to_rgba`.
fn bt601_full(y: f32, u: f32, v: f32) -> vec3<f32> {
    let cb = u - 0.5;
    let cr = v - 0.5;
    return vec3<f32>(
        y + 1.402 * cr,
        y - 0.344136 * cb - 0.714136 * cr,
        y + 1.772 * cb,
    );
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var uv = in.uv;
    if picture.mirror != 0u {
        uv.x = 1.0 - uv.x;
    }
    uv = view.xy + uv * view.zw;
    var pbr_input = pbr_input_from_standard_material(in, is_front);

    var rgb: vec3<f32>;
    if picture.format == 0u {
        // sRGB texture: the sampler hands back linear colour already.
        rgb = textureSample(pixels, pixels_sampler, uv).rgb;
    } else {
        let size = vec2<f32>(f32(picture.width), f32(picture.height));
        let texture = vec2<f32>(f32(max(picture.y_stride, 1u)), f32(max(picture.rows, 1u)));
        // Keep the filter inside the picture: never blend in row padding or the U plane.
        let at = clamp(uv * size, vec2<f32>(0.5), max(size - vec2<f32>(0.5), vec2<f32>(0.5)));
        let y = textureSample(pixels, pixels_sampler, at / texture).r;
        let half = uv * size * 0.5;
        let u = chroma(picture.u_offset, half);
        let v = chroma(picture.v_offset, half);
        rgb = srgb_to_linear(clamp(bt601_full(y, u, v), vec3<f32>(0.0), vec3<f32>(1.0)));
    }

    pbr_input.material.base_color = vec4<f32>(rgb, 1.0);
    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr_input, pbr_input.material.base_color);
    return out;
}
