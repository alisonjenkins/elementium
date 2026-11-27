//! The panels' positions, checked against each other (no window, no GPU).

use elementium_app::ui::layout::{
    CALL_BAR, LOGO, OVERLAY_Z, PASSPHRASE, RECOVERY, ROOM_LIST, SIGN_IN, SIGNED_OUT, TIMELINE,
    VERIFICATION, fit_scale, fits_in_view, fitted, overlaps,
};
use elementium_app::ui::panel::PanelSpec;

/// A 16:9 window, the narrowest the layout promises to fit.
const ASPECT: f32 = 16.0 / 9.0;

#[test]
fn the_room_list_and_timeline_sit_side_by_side() {
    assert!(!overlaps(&ROOM_LIST, &TIMELINE));
}

#[test]
fn the_call_bar_clears_the_chat_panels() {
    assert!(!overlaps(&CALL_BAR, &ROOM_LIST));
    assert!(!overlaps(&CALL_BAR, &TIMELINE));
}

#[test]
fn verification_and_recovery_do_not_cover_each_other() {
    assert!(!overlaps(&VERIFICATION, &RECOVERY));
}

#[test]
fn the_overlays_are_in_front_of_the_chat() {
    for overlay in [VERIFICATION, RECOVERY] {
        assert!((overlay.transform.translation.z - OVERLAY_Z).abs() < 0.1);
    }
    for chat in [SIGN_IN, PASSPHRASE, ROOM_LIST, TIMELINE] {
        assert!(chat.transform.translation.z < OVERLAY_Z);
    }
}

#[test]
fn every_panel_fits_in_a_wide_window() {
    for (name, spec) in [
        ("sign-in", SIGN_IN),
        ("passphrase", PASSPHRASE),
        ("room list", ROOM_LIST),
        ("timeline", TIMELINE),
        ("verification", VERIFICATION),
        ("recovery", RECOVERY),
        ("call bar", CALL_BAR),
    ] {
        assert!(fits_in_view(&spec, ASPECT), "{name} is cut off");
    }
}

#[test]
fn overlaps_tells_a_small_gap_from_a_small_overlap() {
    let mut right = ROOM_LIST;
    right.transform.translation.x = ROOM_LIST.transform.translation.x + ROOM_LIST.world.x + 0.01;
    assert!(!overlaps(&ROOM_LIST, &right));
    right.transform.translation.x -= 0.02;
    assert!(overlaps(&ROOM_LIST, &right));
}

#[test]
fn the_passphrase_prompt_takes_the_sign_in_panels_place() {
    // Sign-in is hidden while the prompt shows, so the two never compete for the space.
    assert!(overlaps(&PASSPHRASE, &SIGN_IN));
}

/// The spec a panel ends up with once its group is scaled.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn scaled(spec: &PanelSpec, scale: f32) -> PanelSpec {
    PanelSpec {
        world: spec.world * scale,
        transform: fitted(spec, scale),
        ..*spec
    }
}

#[test]
fn the_logo_sits_above_the_sign_in_panel_without_covering_it() {
    assert!(!overlaps(&LOGO, &SIGN_IN));
    const { assert!(LOGO.transform.translation.y > SIGN_IN.transform.translation.y) };
}

#[test]
fn the_signed_out_screen_fits_any_window_from_tall_to_ultrawide() {
    for tenths in 4..=40 {
        let aspect = f32::from(u8::try_from(tenths).unwrap_or(u8::MAX)) / 10.0;
        let scale = fit_scale(&SIGNED_OUT, aspect);
        for spec in SIGNED_OUT {
            assert!(
                fits_in_view(&scaled(&spec, scale), aspect),
                "cut off at aspect {aspect} (scale {scale})"
            );
        }
        assert!(!overlaps(&scaled(&LOGO, scale), &scaled(&SIGN_IN, scale)));
    }
}

#[test]
fn a_wide_window_keeps_the_design_size_and_a_tall_one_shrinks() {
    assert!((fit_scale(&SIGNED_OUT, ASPECT) - 1.0).abs() < f32::EPSILON);
    let portrait = fit_scale(&SIGNED_OUT, 9.0 / 16.0);
    assert!(portrait < 0.7, "portrait scale {portrait}");
    assert!(portrait > 0.3, "portrait scale {portrait}");
}

#[test]
fn the_fitted_group_uses_most_of_a_narrow_window() {
    let aspect = 0.6;
    let scale = fit_scale(&SIGNED_OUT, aspect);
    let grown = scale * 1.1;
    assert!(
        SIGNED_OUT
            .iter()
            .any(|spec| !fits_in_view(&scaled(spec, grown), aspect)),
        "scale {scale} leaves room to spare"
    );
}

#[test]
fn fitting_keeps_each_panel_on_its_own_plane() {
    let moved = fitted(&LOGO, 0.5);
    assert!((moved.translation.z - LOGO.transform.translation.z).abs() < f32::EPSILON);
    assert!(
        LOGO.transform
            .translation
            .y
            .mul_add(-0.5, moved.translation.y)
            .abs()
            < 1e-6
    );
    assert!((moved.scale.x - 0.5).abs() < f32::EPSILON);
}

#[test]
fn a_panel_placed_too_close_to_the_camera_no_longer_fits_in_view() {
    let mut near = SIGN_IN;
    near.transform.translation.z = 1.5;
    assert!(fits_in_view(&SIGN_IN, ASPECT) && !fits_in_view(&near, ASPECT));
}
