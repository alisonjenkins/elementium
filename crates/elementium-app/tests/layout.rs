//! The panels' positions, checked against each other (no window, no GPU).

use elementium_app::ui::layout::{
    CALL_BAR, OVERLAY_Z, PASSPHRASE, RECOVERY, ROOM_LIST, SIGN_IN, TIMELINE, VERIFICATION,
    fits_in_view, overlaps,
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
