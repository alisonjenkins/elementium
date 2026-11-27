//! The animated scene behind the signed-out screens: a glass prism splitting a beam of light,
//! with photons drifting up through the dark.
//!
//! This file is the motion as plain functions of time, so it is tested without a renderer.
//! [`view`] puts it on screen.

use bevy::prelude::*;

pub mod view;

pub use view::BackdropViewPlugin;

/// The box the photons drift in, all behind the panels (which sit at z = 0 and in front).
pub const VOLUME: Rect3 = Rect3 {
    min: Vec3::new(-7.0, -4.0, -9.0),
    max: Vec3::new(7.0, 4.0, -1.5),
};

/// How far a photon sways sideways from its own column.
pub const SWAY: f32 = 0.35;

/// A box given by its two corners.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect3 {
    pub min: Vec3,
    pub max: Vec3,
}

impl Rect3 {
    #[must_use]
    pub fn contains(&self, point: Vec3) -> bool {
        point.cmpge(self.min).all() && point.cmple(self.max).all()
    }

    #[must_use]
    #[allow(
        clippy::arithmetic_side_effects,
        reason = "f32 geometry has no overflow to guard"
    )]
    pub fn size(&self) -> Vec3 {
        self.max - self.min
    }
}

/// One drifting speck of light, fixed by its seed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Photon {
    /// Where it starts, at t = 0.
    pub origin: Vec3,
    /// Upward speed, world units a second.
    pub speed: f32,
    /// Offset of its sway and twinkle, so the photons do not move in step.
    pub phase: f32,
    /// Radius at full brightness.
    pub size: f32,
}

impl Photon {
    /// The photon for `seed`. The same seed always gives the same photon.
    #[must_use]
    pub fn from_seed(seed: u32) -> Self {
        let size = VOLUME.size();
        let x = (VOLUME.min.x + SWAY) + hash01(seed, 1) * 2.0f32.mul_add(-SWAY, size.x);
        Self {
            origin: Vec3::new(
                x,
                hash01(seed, 2).mul_add(size.y, VOLUME.min.y),
                hash01(seed, 3).mul_add(size.z, VOLUME.min.z),
            ),
            speed: hash01(seed, 4).mul_add(0.25, 0.08),
            phase: hash01(seed, 5) * std::f32::consts::TAU,
            size: hash01(seed, 6).mul_add(0.025, 0.012),
        }
    }
}

/// Where `photon` is at `t` seconds, and its radius then.
///
/// It rises at its speed and wraps from the top of [`VOLUME`] back to the bottom, swaying
/// sideways and twinkling as it goes.
#[must_use]
pub fn photon_pose(photon: &Photon, t: f32) -> (Vec3, f32) {
    let height = VOLUME.size().y;
    let risen = photon.speed.mul_add(t, photon.origin.y - VOLUME.min.y);
    let position = Vec3::new(
        SWAY.mul_add(0.3f32.mul_add(t, photon.phase).sin(), photon.origin.x),
        VOLUME.min.y + risen.rem_euclid(height),
        photon.origin.z,
    );
    let twinkle = 0.4f32.mul_add(2.0f32.mul_add(t, photon.phase).sin(), 0.6);
    (position, photon.size * twinkle)
}

/// The prism's slow turn at `t` seconds: round the vertical, with a gentle nod.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn prism_rotation(t: f32) -> Quat {
    Quat::from_rotation_y(0.25 * t) * Quat::from_rotation_x(0.2 * (0.4 * t).sin())
}

/// How bright the beam is at `t` seconds, as a factor around 1.
#[must_use]
pub fn beam_pulse(t: f32) -> f32 {
    0.15f32.mul_add((1.7 * t).sin(), 1.0)
}

/// A number in 0..1 from `seed` and `salt`, the same every time.
#[must_use]
#[allow(
    clippy::as_conversions,
    clippy::cast_precision_loss,
    reason = "a 24-bit integer is exact in an f32"
)]
pub fn hash01(seed: u32, salt: u32) -> f32 {
    let mut h = seed.wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 16;
    h = h.wrapping_mul(0x7FEB_352D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x846C_A68B);
    h ^= h >> 16;
    (h >> 8) as f32 / 16_777_216.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const TIMES: [f32; 7] = [0.0, 0.5, 3.0, 17.0, 120.0, 999.0, 86_400.0];

    #[test]
    fn hashes_fall_in_the_unit_range_and_repeat() {
        for seed in 0..500 {
            let h = hash01(seed, 7);
            assert!((0.0..1.0).contains(&h), "{seed}: {h}");
            assert!((hash01(seed, 7) - h).abs() < f32::EPSILON);
        }
    }

    #[test]
    fn hashes_spread_over_the_range() {
        let low = (0..1000).filter(|&s| hash01(s, 1) < 0.5).count();
        assert!((400..600).contains(&low), "{low} of 1000 below a half");
    }

    #[test]
    fn different_seeds_give_different_photons() {
        assert_ne!(Photon::from_seed(1), Photon::from_seed(2));
        assert_eq!(Photon::from_seed(9), Photon::from_seed(9));
    }

    #[test]
    fn photons_stay_inside_the_volume_at_all_times() {
        for seed in 0..200 {
            let photon = Photon::from_seed(seed);
            for t in TIMES {
                let (position, _) = photon_pose(&photon, t);
                assert!(VOLUME.contains(position), "{seed} at {t}: {position}");
            }
        }
    }

    #[test]
    fn photons_stay_behind_the_panels() {
        const { assert!(VOLUME.max.z < 0.0) };
    }

    #[test]
    fn photons_rise_over_a_short_time() {
        let photon = Photon {
            origin: Vec3::new(0.0, 0.0, -3.0),
            speed: 0.2,
            phase: 0.0,
            size: 0.02,
        };
        let (before, _) = photon_pose(&photon, 0.0);
        let (after, _) = photon_pose(&photon, 1.0);
        assert!((after.y - before.y - 0.2).abs() < 1e-4, "{before} {after}");
    }

    #[test]
    fn a_photon_wraps_from_top_to_bottom() {
        let photon = Photon {
            origin: Vec3::new(0.0, VOLUME.max.y - 0.1, -3.0),
            speed: 1.0,
            phase: 0.0,
            size: 0.02,
        };
        let (position, _) = photon_pose(&photon, 0.5);
        assert!(
            (position.y - (VOLUME.min.y + 0.4)).abs() < 1e-3,
            "{position}"
        );
    }

    #[test]
    fn twinkle_keeps_the_radius_positive_and_bounded() {
        for seed in 0..100 {
            let photon = Photon::from_seed(seed);
            for t in TIMES {
                let (_, radius) = photon_pose(&photon, t);
                assert!(
                    radius > 0.0 && radius <= photon.size,
                    "{seed} at {t}: {radius}"
                );
            }
        }
    }

    #[test]
    fn the_prism_turns_with_a_unit_rotation() {
        for t in TIMES {
            assert!(prism_rotation(t).is_normalized(), "{t}");
        }
        assert!(prism_rotation(0.0).angle_between(prism_rotation(2.0)) > 0.1);
    }

    #[test]
    fn the_beam_pulses_around_full_brightness() {
        for t in TIMES {
            assert!((0.85..=1.15).contains(&beam_pulse(t)), "{t}");
        }
        assert!((beam_pulse(0.0) - beam_pulse(1.0)).abs() > 0.05);
    }

    #[test]
    fn a_point_outside_the_volume_on_one_axis_is_not_contained() {
        for point in [
            Vec3::new(VOLUME.max.x + 1.0, 0.0, -3.0),
            Vec3::new(0.0, VOLUME.max.y + 1.0, -3.0),
            Vec3::new(0.0, 0.0, VOLUME.max.z + 1.0),
            Vec3::new(VOLUME.min.x - 1.0, 0.0, -3.0),
            Vec3::new(0.0, VOLUME.min.y - 1.0, -3.0),
            Vec3::new(0.0, 0.0, VOLUME.min.z - 1.0),
        ] {
            assert!(!VOLUME.contains(point), "{point}");
        }
    }

    #[test]
    fn photons_spread_across_the_volume_and_in_phase() {
        let size = VOLUME.size();
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_phase = f32::INFINITY;
        let mut max_phase = 0.0_f32;
        for seed in 0..500 {
            let photon = Photon::from_seed(seed);
            min_x = min_x.min(photon.origin.x);
            max_x = max_x.max(photon.origin.x);
            min_phase = min_phase.min(photon.phase);
            max_phase = max_phase.max(photon.phase);
        }
        assert!(
            min_x < 0.25f32.mul_add(size.x, VOLUME.min.x),
            "min_x {min_x}"
        );
        assert!(
            max_x > (-0.25f32).mul_add(size.x, VOLUME.max.x),
            "max_x {max_x}"
        );
        assert!(min_phase < 1.0, "min_phase {min_phase}");
        assert!(
            max_phase > 5.0 && max_phase < std::f32::consts::TAU,
            "max_phase {max_phase}"
        );
    }

    #[test]
    fn the_prism_starts_at_the_identity_rotation() {
        let angle = prism_rotation(0.0).angle_between(Quat::IDENTITY);
        assert!(angle < 1e-5, "angle {angle}");
    }

    #[test]
    fn the_beam_pulse_starts_at_one() {
        let pulse = beam_pulse(0.0);
        assert!((pulse - 1.0).abs() < 1e-6, "pulse {pulse}");
    }

    #[test]
    fn hash01_matches_pinned_values_and_salts_differ() {
        const GOLDEN: [(u32, u32, f32); 3] = [
            (1, 1, 0.988_472_4),
            (42, 7, 0.898_283_4),
            (123_456, 3, 0.410_965_4),
        ];
        for (seed, salt, expected) in GOLDEN {
            let actual = hash01(seed, salt);
            assert!(
                (actual - expected).abs() < 1e-6,
                "({seed}, {salt}): {actual} != {expected}"
            );
        }
        assert!((hash01(1, 1) - hash01(1, 2)).abs() > 1e-7);
    }
}
