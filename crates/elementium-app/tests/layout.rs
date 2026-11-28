//! The panels' positions, checked against each other (no window, no GPU).

use elementium_app::ui::layout::{
    CALL_BAR, LOGO, OVERLAY_Z, PARTICIPANTS, PASSPHRASE, RECOVERY, ROOM_LIST, SIGN_IN, SIGNED_IN,
    SIGNED_OUT, STACKED, STAGE, TIMELINE, VERIFICATION, chat_layout, chat_layout_in_call,
    covered_from_bottom, covered_from_top, fit_scale, fits_in_view, fitted, overlaps, seen_rect,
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
fn the_call_stage_sits_between_the_chat_and_the_overlays_without_covering_itself() {
    for stage in [STAGE, PARTICIPANTS] {
        assert!(stage.transform.translation.z > ROOM_LIST.transform.translation.z);
        assert!(stage.transform.translation.z < OVERLAY_Z);
        assert!(fits_in_view(&stage, ASPECT));
    }
    assert!(!overlaps(&STAGE, &PARTICIPANTS));
    assert!(!overlaps(&STAGE, &CALL_BAR));
    assert!(!overlaps(&PARTICIPANTS, &CALL_BAR));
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
fn a_panel_nearer_the_camera_overlaps_where_it_looks_larger() {
    // Flat, this panel's bottom (-0.58) sits clear of the call bar's top (-0.605); seen from
    // the camera at the stage's depth it reaches past it.
    let mut near = PARTICIPANTS;
    near.world.y = 0.4;
    near.transform.translation.y = -0.38;
    let mut flat = near;
    flat.transform.translation.z = CALL_BAR.transform.translation.z;
    assert!(!overlaps(&flat, &CALL_BAR));
    assert!(overlaps(&near, &CALL_BAR));
}

#[test]
fn the_passphrase_prompt_takes_the_sign_in_panels_place() {
    // Sign-in is hidden while the prompt shows, so the two never compete for the space.
    assert!(overlaps(&PASSPHRASE, &SIGN_IN));
}

#[test]
fn the_stage_hides_the_top_of_the_timeline_and_nothing_of_the_room_list() {
    let hidden = covered_from_top(&TIMELINE, &STAGE);
    assert!((0.3..0.6).contains(&hidden), "{hidden}");
    assert!(covered_from_top(&ROOM_LIST, &STAGE).abs() < f32::EPSILON);
}

#[test]
fn the_call_cards_are_seen_inside_the_chat_panels_they_cover() {
    for aspect in [2.0, 0.5] {
        let layout = chat_layout_in_call(aspect, true);
        for (over, under) in [
            (layout.participants, layout.room_list),
            (layout.stage, layout.timeline),
        ] {
            let (over, under) = (seen_rect(&over), seen_rect(&under));
            assert!(
                under.contains(over.min) && under.contains(over.max),
                "{over:?} spills out of {under:?} at aspect {aspect}"
            );
            assert!(
                over.width() < under.width(),
                "edges coincide at aspect {aspect}"
            );
        }
    }
}

#[test]
fn a_panel_over_the_foot_of_another_hides_none_of_its_top() {
    // The participant list covers the foot of the room list, which needs no room at the top.
    assert!(overlaps(&ROOM_LIST, &PARTICIPANTS));
    assert!(covered_from_top(&ROOM_LIST, &PARTICIPANTS).abs() < f32::EPSILON);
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

#[test]
fn the_chat_fits_any_window_from_tall_to_ultrawide() {
    for tenths in 4..=40 {
        let aspect = f32::from(u8::try_from(tenths).unwrap_or(u8::MAX)) / 10.0;
        let chat = chat_layout(aspect);
        let room_list = scaled(&chat.room_list, chat.scale);
        let timeline = scaled(&chat.timeline, chat.scale);
        assert!(
            fits_in_view(&room_list, aspect) && fits_in_view(&timeline, aspect),
            "cut off at aspect {aspect} (scale {})",
            chat.scale
        );
        assert!(
            !overlaps(&room_list, &timeline),
            "overlap at aspect {aspect}"
        );
    }
}

#[test]
fn a_wide_window_keeps_the_chat_side_by_side_at_design_size() {
    let chat = chat_layout(ASPECT);
    assert!((chat.scale - 1.0).abs() < f32::EPSILON);
    assert_eq!(chat.room_list.transform, ROOM_LIST.transform);
    assert_eq!(chat.timeline.transform, TIMELINE.transform);
}

#[test]
fn a_portrait_window_stacks_the_chat_larger_than_side_by_side() {
    let aspect = 9.0 / 16.0;
    let chat = chat_layout(aspect);
    assert_eq!(chat.timeline.transform, STACKED[1].transform);
    let side = fit_scale(&SIGNED_IN, aspect);
    assert!(
        chat.scale > side * 1.5,
        "stacked {} vs side {side}",
        chat.scale
    );
    assert!(
        chat.room_list.transform.translation.y > chat.timeline.transform.translation.y,
        "the room list sits above the timeline"
    );
}

/// Every aspect from tall (0.4) to ultrawide (4.0), in tenths.
fn aspects() -> impl Iterator<Item = f32> {
    (4_u8..=40).map(|tenths| f32::from(tenths) / 10.0)
}

#[test]
fn in_a_call_every_panel_fits_any_window_from_tall_to_ultrawide() {
    for aspect in aspects() {
        let chat = chat_layout_in_call(aspect, true);
        for (name, spec) in [
            ("room list", chat.room_list),
            ("timeline", chat.timeline),
            ("call bar", chat.call_bar),
            ("participants", chat.participants),
            ("stage", chat.stage),
        ] {
            assert!(
                fits_in_view(&scaled(&spec, chat.scale), aspect),
                "{name} cut off at aspect {aspect} (scale {})",
                chat.scale
            );
        }
    }
}

#[test]
fn in_a_call_the_call_bar_clears_the_chat_in_either_shape() {
    for aspect in aspects() {
        let chat = chat_layout_in_call(aspect, true);
        let bar = scaled(&chat.call_bar, chat.scale);
        for spec in [chat.room_list, chat.timeline, chat.participants] {
            assert!(
                !overlaps(&scaled(&spec, chat.scale), &bar),
                "call bar overlaps at aspect {aspect}"
            );
        }
    }
}

#[test]
fn in_a_call_the_stage_and_participants_follow_the_chat_shape() {
    for aspect in [9.0 / 16.0, ASPECT] {
        let chat = chat_layout_in_call(aspect, true);
        let hidden = covered_from_top(&chat.timeline, &chat.stage);
        assert!(
            (0.3..0.6).contains(&hidden),
            "stage hides {hidden} at {aspect}"
        );
        assert!(covered_from_top(&chat.room_list, &chat.stage).abs() < f32::EPSILON);
        assert!(!overlaps(&chat.timeline, &chat.participants), "at {aspect}");
        assert!(overlaps(&chat.room_list, &chat.participants), "at {aspect}");
        assert!(covered_from_top(&chat.room_list, &chat.participants).abs() < f32::EPSILON);
    }
}

#[test]
fn a_portrait_call_stacks_and_a_wide_one_sits_side_by_side() {
    let tall = chat_layout_in_call(9.0 / 16.0, true);
    assert!(tall.room_list.transform.translation.y > tall.timeline.transform.translation.y);
    let wide = chat_layout_in_call(ASPECT, true);
    assert!(wide.room_list.transform.translation.x < wide.timeline.transform.translation.x);
}

#[test]
fn out_of_a_call_the_layout_is_as_before() {
    for aspect in aspects() {
        assert_eq!(chat_layout_in_call(aspect, false), chat_layout(aspect));
    }
}

#[test]
fn the_participants_card_hides_the_foot_of_the_room_list_and_none_of_the_timeline() {
    for aspect in [2.0, 0.5] {
        let chat = chat_layout_in_call(aspect, true);
        let hidden = covered_from_bottom(&chat.room_list, &chat.participants);
        assert!(
            (0.2..0.6).contains(&hidden),
            "participants hide {hidden} of the room list at {aspect}"
        );
        assert!(covered_from_bottom(&chat.timeline, &chat.participants).abs() < f32::EPSILON);
        assert!(covered_from_bottom(&chat.timeline, &chat.stage).abs() < f32::EPSILON);
    }
}
