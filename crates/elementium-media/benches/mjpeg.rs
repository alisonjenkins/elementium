//! Camera MJPEG decode cost, with and without restart markers.
//!
//! `cargo bench -p elementium-media --bench mjpeg`. With restart markers each frame is
//! decoded in parallel bands; without them it takes one thread. The fixture is photo-like
//! (smooth lighting, soft shapes, an edge, film-grain noise), because noise-only images
//! make Huffman decoding dominate in a way real camera frames don't.

#![allow(
    clippy::expect_used,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::suboptimal_flops
)]

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use elementium_media::mjpeg::{decode_to_i420, decode_to_rgba};

fn photo_rgb(w: usize, h: usize) -> Vec<u8> {
    let mut out = vec![0_u8; w * h * 3];
    let mut seed = 0x9e37_79b9_u32;
    for y in 0..h {
        for x in 0..w {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = f32::from(((seed >> 27) as u8) as i16 - 16);
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let lighting = 120.0 + 90.0 * (1.0 - fy) * (0.35 + 0.65 * fx);
            let (dx, dy) = (fx - 0.45, fy - 0.55);
            let blob = (60.0 * (0.35 - (dx * dx * 1.6 + dy * dy).sqrt()) / 0.35).max(0.0);
            let edge = if fx > 0.78 { -35.0 } else { 0.0 };
            let base = lighting + blob + edge + noise;
            let i = (y * w + x) * 3;
            out[i] = (base * 1.05).clamp(0.0, 255.0) as u8;
            out[i + 1] = (base * 0.95).clamp(0.0, 255.0) as u8;
            out[i + 2] = (base * 0.88).clamp(0.0, 255.0) as u8;
        }
    }
    out
}

fn jpeg(w: u16, h: u16, sampling: jpeg_encoder::SamplingFactor, restart: Option<u16>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = jpeg_encoder::Encoder::new(&mut out, 85);
    encoder.set_sampling_factor(sampling);
    if let Some(interval) = restart {
        encoder.set_restart_interval(interval);
    }
    encoder
        .encode(
            &photo_rgb(usize::from(w), usize::from(h)),
            w,
            h,
            jpeg_encoder::ColorType::Rgb,
        )
        .expect("encode fixture");
    out
}

fn decode(c: &mut Criterion) {
    let mut group = c.benchmark_group("mjpeg_to_i420");
    group.throughput(Throughput::Elements(1));
    for (w, h) in [(1280_u16, 720_u16), (1920, 1080)] {
        for (name, sampling) in [
            ("420", jpeg_encoder::SamplingFactor::F_2_2),
            ("422", jpeg_encoder::SamplingFactor::F_2_1),
        ] {
            let per_row = w.div_ceil(16);
            let banded = jpeg(w, h, sampling, Some(per_row));
            let whole = jpeg(w, h, sampling, None);
            group.bench_function(format!("{w}x{h}_{name}_restart_every_row"), |b| {
                b.iter(|| decode_to_i420(&banded).expect("decode"));
            });
            group.bench_function(format!("{w}x{h}_{name}_no_restart"), |b| {
                b.iter(|| decode_to_i420(&whole).expect("decode"));
            });
            group.bench_function(format!("{w}x{h}_{name}_rgba_restart_every_row"), |b| {
                b.iter(|| decode_to_rgba(&banded).expect("decode"));
            });
            group.bench_function(format!("{w}x{h}_{name}_rgba_no_restart"), |b| {
                b.iter(|| decode_to_rgba(&whole).expect("decode"));
            });
        }
    }
    group.finish();
}

criterion_group!(benches, decode);
criterion_main!(benches);
