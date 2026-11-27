//! The panels' positions, checked against each other (no window, no GPU).

use elementium_app::ui::layout::{
    CALL_BAR, OVERLAY_Z, PARTICIPANTS, PASSPHRASE, RECOVERY, ROOM_LIST, SIGN_IN, STAGE, TIMELINE,
    VERIFICATION, covered_from_top, fits_in_view, overlaps,
};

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
fn a_panel_over_the_foot_of_another_hides_none_of_its_top() {
    // The participant list covers the foot of the room list, which needs no room at the top.
    assert!(overlaps(&ROOM_LIST, &PARTICIPANTS));
    assert!(covered_from_top(&ROOM_LIST, &PARTICIPANTS).abs() < f32::EPSILON);
}
