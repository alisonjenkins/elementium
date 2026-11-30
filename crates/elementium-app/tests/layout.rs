//! The panels' positions, checked against each other (no window, no GPU).

use elementium_app::ui::layout::{
    CALL_BAR, CAMERA_Z, ChatLayout, LOGO, OVERLAY_Z, PARTICIPANTS, PASSPHRASE, RECOVERY, ROOM_LIST,
    SIGN_IN, SIGNED_IN, SIGNED_OUT, STACKED, STAGE, TIMELINE, VERIFICATION, chat_layout,
    chat_layout_in_call, covered_from_bottom, covered_from_top, fit_scale, fits_in_view, fitted,
    over_window, overlaps, seen_rect, world_per_pixel,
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
    ] {
        // The call bar shows only in a call, where it is checked centred with the stage.
        assert!(fits_in_view(&spec, ASPECT), "{name} is cut off");
    }
}

#[test]
fn the_call_stage_sits_between_the_chat_and_the_overlays_without_covering_itself() {
    // Whether they fit is checked where they are centred, in a call.
    for stage in [STAGE, PARTICIPANTS] {
        assert!(stage.transform.translation.z > ROOM_LIST.transform.translation.z);
        assert!(stage.transform.translation.z < OVERLAY_Z);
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
    near.transform.translation.x = CALL_BAR.transform.translation.x;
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
fn the_stage_takes_the_room_lists_side_and_clears_the_timeline() {
    assert!(overlaps(&ROOM_LIST, &STAGE));
    assert!(!overlaps(&TIMELINE, &STAGE));
    let hidden = covered_from_top(&TIMELINE, &PARTICIPANTS);
    assert!((0.2..0.5).contains(&hidden), "{hidden}");
}

#[test]
fn the_participants_card_is_seen_inside_the_timeline() {
    for aspect in [2.0, 0.5] {
        let layout = chat_layout_in_call(aspect, true);
        let (over, under) = (seen_rect(&layout.participants), seen_rect(&layout.timeline));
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

#[test]
fn a_panel_over_the_top_of_another_hides_none_of_its_foot() {
    // The participant list covers the top of the timeline, which keeps its composer.
    assert!(overlaps(&TIMELINE, &PARTICIPANTS));
    assert!(covered_from_bottom(&TIMELINE, &PARTICIPANTS).abs() < f32::EPSILON);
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
        // The room list is hidden in a call, so it need not fit.
        for (name, spec) in [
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
        for spec in [chat.timeline, chat.participants] {
            assert!(
                !overlaps(&scaled(&spec, chat.scale), &bar),
                "call bar overlaps at aspect {aspect}"
            );
        }
    }
}

#[test]
fn in_a_call_the_stage_and_participants_follow_the_chat_shape() {
    for aspect in aspects() {
        let chat = chat_layout_in_call(aspect, true);
        // Overlapping from the side would hide messages the timeline's padding cannot clear.
        assert!(!overlaps(&chat.timeline, &chat.stage), "at {aspect}");
        assert!(!overlaps(&chat.participants, &chat.stage), "at {aspect}");
        let hidden = covered_from_top(&chat.timeline, &chat.participants);
        assert!(
            (0.2..0.5).contains(&hidden),
            "participants hide {hidden} at {aspect}"
        );
    }
}

#[test]
fn a_portrait_call_stacks_and_a_wide_one_sits_side_by_side() {
    let tall = chat_layout_in_call(9.0 / 16.0, true);
    assert!(tall.stage.transform.translation.y > tall.timeline.transform.translation.y);
    let wide = chat_layout_in_call(ASPECT, true);
    assert!(wide.stage.transform.translation.x < wide.timeline.transform.translation.x);
}

/// The share of the view a panel covers once its group is scaled.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn view_share(spec: &PanelSpec, scale: f32, aspect: f32) -> f32 {
    let seen = seen_rect(&scaled(spec, scale));
    // Bevy's default vertical field of view is PI / 4.
    let half_height = CAMERA_Z * std::f32::consts::FRAC_PI_8.tan();
    seen.width() * seen.height() / (4.0 * half_height * half_height * aspect)
}

#[test]
fn in_a_wide_call_the_stage_is_the_largest_panel_and_a_third_of_the_view() {
    let chat = chat_layout_in_call(ASPECT, true);
    let stage = view_share(&chat.stage, chat.scale, ASPECT);
    assert!(stage > 1.0 / 3.0, "stage covers {stage}");
    for other in [chat.timeline, chat.call_bar, chat.participants] {
        assert!(view_share(&other, chat.scale, ASPECT) < stage);
    }
}

#[test]
fn every_placed_panel_keeps_the_size_it_was_spawned_with() {
    // A layout only moves and scales the quads; their meshes and images are made once.
    let mut layouts: Vec<ChatLayout> = vec![ChatLayout::design()];
    for aspect in aspects() {
        layouts.push(chat_layout_in_call(aspect, true));
        layouts.push(chat_layout_in_call(aspect, false));
    }
    for chat in layouts {
        for (placed, spawned) in [
            (chat.room_list, ROOM_LIST),
            (chat.timeline, TIMELINE),
            (chat.call_bar, CALL_BAR),
            (chat.participants, PARTICIPANTS),
            (chat.stage, STAGE),
        ] {
            assert_eq!(placed.world, spawned.world);
            assert_eq!(placed.pixels, spawned.pixels);
        }
    }
}

#[test]
fn out_of_a_call_the_layout_is_as_before() {
    for aspect in aspects() {
        assert_eq!(chat_layout_in_call(aspect, false), chat_layout(aspect));
    }
}

#[test]
fn the_participants_card_hides_none_of_the_timelines_foot() {
    for aspect in [2.0, 0.5] {
        let chat = chat_layout_in_call(aspect, true);
        assert!(covered_from_bottom(&chat.timeline, &chat.participants).abs() < f32::EPSILON);
        assert!(covered_from_bottom(&chat.timeline, &chat.stage).abs() < f32::EPSILON);
    }
}

/// The height of the view on the chat's plane.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn view_height() -> f32 {
    2.0 * CAMERA_Z * std::f32::consts::FRAC_PI_8.tan()
}

#[test]
fn out_of_a_call_a_wide_window_shows_the_timeline_nearly_the_view_tall() {
    let chat = chat_layout(ASPECT);
    let timeline = seen_rect(&scaled(&chat.timeline, chat.scale));
    let share = timeline.height() / view_height();
    assert!(share > 0.9, "timeline is {share} of the view tall");
}

#[test]
fn a_wide_call_keeps_the_stage_as_large_as_a_square_timeline_left_it() {
    // A 1.1 by 1.1 timeline left the stage at 0.906 of its size in a 16:9 call.
    let chat = chat_layout_in_call(ASPECT, true);
    let stage = seen_rect(&scaled(&chat.stage, chat.scale));
    assert!(stage.width() > 1.449, "stage is {} wide", stage.width());
    let timeline = seen_rect(&scaled(&chat.timeline, chat.scale));
    assert!(
        timeline.height() > 1.2,
        "timeline is {} tall",
        timeline.height()
    );
}

mod islands {
    use bevy::math::{Rect, Vec2};
    use elementium_app::ui::layout::{
        CHAT_MIN, ISLAND_GAP, ISLAND_MARGIN, PanelSizes, ROOM_COLUMN, ROOMS_MAX, ROOMS_MIN,
        island_rects, island_rects_with, islands, islands_with, overlaps, seen_rect,
        world_per_pixel,
    };

    const WIDE: Vec2 = Vec2::new(1920.0, 1080.0);
    const TALL: Vec2 = Vec2::new(700.0, 1000.0);

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    #[test]
    fn a_wide_window_puts_the_rooms_in_a_column_and_the_chat_in_the_rest() {
        let [rooms, chat] = island_rects(WIDE);
        assert_eq!(rooms.min, Vec2::splat(ISLAND_MARGIN));
        assert!(close(rooms.width(), ROOM_COLUMN));
        assert!(close(chat.min.x, rooms.max.x + ISLAND_GAP));
        assert!(close(chat.max.x, WIDE.x - ISLAND_MARGIN), "{chat:?}");
        for rect in [rooms, chat] {
            assert!(close(rect.min.y, ISLAND_MARGIN));
            assert!(close(rect.max.y, WIDE.y - ISLAND_MARGIN));
        }
    }

    #[test]
    fn a_tall_window_stacks_the_rooms_above_the_chat() {
        let [rooms, chat] = island_rects(TALL);
        for rect in [rooms, chat] {
            assert!(close(rect.min.x, ISLAND_MARGIN));
            assert!(close(rect.max.x, TALL.x - ISLAND_MARGIN));
        }
        assert!(close(chat.min.y, rooms.max.y + ISLAND_GAP));
        assert!(close(chat.max.y, TALL.y - ISLAND_MARGIN));
        assert!(chat.height() > rooms.height());
    }

    #[test]
    fn each_panel_has_a_pixel_for_each_pixel_it_covers_on_screen() {
        for window in [WIDE, TALL, Vec2::new(2560.0, 1440.0)] {
            let layout = islands(window);
            for (rect, spec) in island_rects(window)
                .into_iter()
                .zip([layout.room_list, layout.timeline])
            {
                assert_eq!(spec.pixels.as_vec2(), rect.size().round(), "{window}");
            }
        }
    }

    #[test]
    fn the_room_list_takes_the_dragged_width_within_its_bounds() {
        for (wanted, got) in [(400.0, 400.0), (10.0, ROOMS_MIN), (5000.0, ROOMS_MAX)] {
            let sizes = PanelSizes {
                rooms_width: wanted,
                ..PanelSizes::default()
            };
            let rects = island_rects_with(WIDE, &sizes);
            let Some(rooms) = rects.rooms else {
                return assert!(rects.rooms.is_some());
            };
            assert!(close(rooms.width(), got), "{wanted}: {rooms:?}");
            assert!(close(rects.chat.min.x, rooms.max.x + ISLAND_GAP));
            let gap = rects.divider.unwrap_or_default();
            assert!(close(gap.min.x, rooms.max.x) && close(gap.max.x, rects.chat.min.x));
        }
    }

    #[test]
    fn the_chat_keeps_its_least_width_beside_a_wide_room_list() {
        let window = Vec2::new(900.0, 800.0);
        let sizes = PanelSizes {
            rooms_width: ROOMS_MAX,
            ..PanelSizes::default()
        };
        let rects = island_rects_with(window, &sizes);
        assert!(rects.chat.width() >= CHAT_MIN - 0.5, "{rects:?}");
    }

    #[test]
    fn a_hidden_room_list_gives_the_chat_the_whole_window_at_any_width() {
        let sizes = PanelSizes {
            rooms_hidden: true,
            ..PanelSizes::default()
        };
        for window in [WIDE, TALL] {
            let rects = island_rects_with(window, &sizes);
            assert_eq!(rects.rooms, None);
            assert_eq!(rects.divider, None);
            assert!(
                close(rects.chat.min.x, ISLAND_MARGIN) && close(rects.chat.min.y, ISLAND_MARGIN)
            );
            assert!(close(rects.chat.max.x, window.x - ISLAND_MARGIN));
            let layout = islands_with(window, &sizes);
            assert!(!layout.rooms_shown && layout.chat_shown);
        }
    }

    /// The panel's rectangle in window pixels, top left origin, from where the camera sees it.
    fn on_screen(seen: Rect, window: Vec2) -> Rect {
        let per = world_per_pixel(window.y);
        let to_px = |p: Vec2| Vec2::new(p.x / per + window.x / 2.0, window.y / 2.0 - p.y / per);
        Rect::from_corners(to_px(seen.min), to_px(seen.max))
    }

    #[test]
    fn the_camera_sees_each_panel_exactly_where_its_rectangle_is() {
        for window in [WIDE, TALL] {
            let layout = islands(window);
            for (rect, spec) in island_rects(window)
                .into_iter()
                .zip([layout.room_list, layout.timeline])
            {
                let seen = on_screen(seen_rect(&spec), window);
                assert!(close(seen.min.x, rect.min.x) && close(seen.max.x, rect.max.x));
                assert!(close(seen.min.y, rect.min.y) && close(seen.max.y, rect.max.y));
            }
            assert!(!overlaps(&layout.room_list, &layout.timeline));
            assert!((layout.scale - 1.0).abs() < f32::EPSILON);
        }
    }
}

mod call_islands {
    use bevy::math::{Rect, Vec2};
    use elementium_app::ui::layout::{
        CALL_CHAT_MIN, CALL_CONTROLS_HEIGHT, CONTROLS_OVER_VIDEO, ISLAND_GAP, ISLAND_MARGIN,
        PanelSizes, ROOM_COLUMN, ROOMS_MIN, STAGE_INSET, STAGE_MIN, STAGE_Z, call_island_rects,
        call_island_rects_with, call_islands, call_islands_with, folded_call_islands,
        folded_watch_islands_with, overlaps, seen_rect, watch_islands_with, world_per_pixel,
    };

    const WIDE: Vec2 = Vec2::new(1920.0, 1080.0);
    const MIDDLING: Vec2 = Vec2::new(1100.0, 800.0);
    const TALL: Vec2 = Vec2::new(700.0, 1000.0);

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.5
    }

    fn inside(inner: Rect, outer: Rect) -> bool {
        inner.min.x >= outer.min.x - 0.5
            && inner.min.y >= outer.min.y - 0.5
            && inner.max.x <= outer.max.x + 0.5
            && inner.max.y <= outer.max.y + 0.5
    }

    fn window_rect(window: Vec2) -> Rect {
        Rect::new(
            ISLAND_MARGIN,
            ISLAND_MARGIN,
            window.x - ISLAND_MARGIN,
            window.y - ISLAND_MARGIN,
        )
    }

    #[test]
    fn a_wide_call_keeps_the_rooms_then_the_stage_then_the_chat() {
        let rects = call_island_rects(WIDE);
        let Some(rooms) = rects.rooms else {
            return assert!(rects.rooms.is_some(), "a wide window keeps the room list");
        };
        assert!(close(rooms.width(), ROOM_COLUMN));
        assert!(close(rects.card.min.x, rooms.max.x + ISLAND_GAP));
        assert!(close(rects.chat.min.x, rects.card.max.x + ISLAND_GAP));
        assert!(close(rects.chat.max.x, WIDE.x - ISLAND_MARGIN));
        assert!(
            rects.card.width() > 2.0 * rects.chat.width(),
            "the stage gets the most room: {rects:?}"
        );
        for rect in [rooms, rects.card, rects.chat] {
            assert!(close(rect.min.y, ISLAND_MARGIN) && close(rect.max.y, WIDE.y - ISLAND_MARGIN));
        }
    }

    #[test]
    fn a_middling_window_drops_the_rooms_for_the_call() {
        const {
            assert!(
                MIDDLING.x
                    < ROOMS_MIN
                        + CALL_CHAT_MIN
                        + STAGE_MIN
                        + 2.0 * ISLAND_GAP
                        + 2.0 * ISLAND_MARGIN
            );
        };
        let rects = call_island_rects(MIDDLING);
        assert_eq!(rects.rooms, None);
        assert!(close(rects.card.min.x, ISLAND_MARGIN));
        assert!(close(rects.chat.min.x, rects.card.max.x + ISLAND_GAP));
        assert!(rects.card.width() > rects.chat.width());
    }

    #[test]
    fn a_tall_window_puts_the_stage_above_the_chat() {
        let rects = call_island_rects(TALL);
        assert_eq!(rects.rooms, None);
        assert!(close(rects.chat.min.y, rects.card.max.y + ISLAND_GAP));
        for rect in [rects.card, rects.chat] {
            assert!(close(rect.min.x, ISLAND_MARGIN) && close(rect.max.x, TALL.x - ISLAND_MARGIN));
        }
    }

    #[test]
    fn the_tiles_sit_in_the_card_above_the_controls() {
        for window in [WIDE, MIDDLING, TALL] {
            let rects = call_island_rects(window);
            assert!(inside(rects.stage, rects.card), "{window}");
            assert!(
                rects.card.max.y - rects.stage.max.y >= CALL_CONTROLS_HEIGHT - 0.5,
                "the controls get their strip at {window}"
            );
            for rect in [rects.card, rects.chat] {
                assert!(inside(rect, window_rect(window)), "{window}");
            }
        }
    }

    /// The panel's rectangle in window pixels, top left origin, from where the camera sees it.
    fn on_screen(seen: Rect, window: Vec2) -> Rect {
        let per = world_per_pixel(window.y);
        let to_px = |p: Vec2| Vec2::new(p.x / per + window.x / 2.0, window.y / 2.0 - p.y / per);
        Rect::from_corners(to_px(seen.min), to_px(seen.max))
    }

    fn sits_on(spec_seen: Rect, rect: Rect, window: Vec2) -> bool {
        let seen = on_screen(spec_seen, window);
        close(seen.min.x, rect.min.x)
            && close(seen.max.x, rect.max.x)
            && close(seen.min.y, rect.min.y)
            && close(seen.max.y, rect.max.y)
    }

    #[test]
    fn with_the_chat_folded_the_stage_card_takes_the_whole_window() {
        for window in [WIDE, MIDDLING, TALL] {
            let layout = folded_call_islands(window);
            assert!(!layout.chat_shown, "{window}");
            assert!(!layout.rooms_shown, "{window}");
            let card = on_screen(seen_rect(&layout.call_bar), window);
            let whole = window_rect(window);
            assert!(close(card.min.x, whole.min.x) && close(card.max.x, whole.max.x));
            assert!(close(card.min.y, whole.min.y) && close(card.max.y, whole.max.y));
            let stage = on_screen(seen_rect(&layout.stage), window);
            assert!(inside(stage, card), "{window}");
            assert!(card.max.y - stage.max.y >= CALL_CONTROLS_HEIGHT - 0.5);
            assert!(call_islands(window).chat_shown, "unfolded, the chat shows");
        }
    }

    #[test]
    fn while_watching_the_stream_takes_the_whole_card_and_the_controls_float_over_its_foot() {
        let sizes = PanelSizes::default();
        for window in [WIDE, MIDDLING, TALL] {
            let cards = [
                (
                    watch_islands_with(window, &sizes),
                    call_island_rects(window).card,
                ),
                (
                    folded_watch_islands_with(window, &sizes),
                    window_rect(window),
                ),
            ];
            for (layout, card) in cards {
                let stage = Rect::from_corners(card.min + STAGE_INSET, card.max - STAGE_INSET);
                assert!(sits_on(seen_rect(&layout.stage), stage, window), "{window}");
                let strip = Rect::from_corners(
                    Vec2::new(card.min.x, card.max.y - CALL_CONTROLS_HEIGHT),
                    card.max,
                );
                assert!(
                    sits_on(seen_rect(&layout.call_bar), strip, window),
                    "{window}"
                );
                assert!(
                    (layout.call_bar.transform.translation.z - (STAGE_Z + CONTROLS_OVER_VIDEO))
                        .abs()
                        < f32::EPSILON,
                    "the controls float in front of the video"
                );
            }
        }
    }

    #[test]
    fn the_camera_sees_each_call_panel_where_its_rectangle_is() {
        for window in [WIDE, MIDDLING, TALL] {
            let rects = call_island_rects(window);
            let layout = call_islands(window);
            assert!(sits_on(seen_rect(&layout.timeline), rects.chat, window));
            assert!(sits_on(seen_rect(&layout.call_bar), rects.card, window));
            assert!(sits_on(seen_rect(&layout.stage), rects.stage, window));
            assert!((layout.stage.transform.translation.z - STAGE_Z).abs() < f32::EPSILON);
            assert_eq!(layout.stage.pixels.as_vec2(), rects.stage.size().round());
            assert!(!overlaps(&layout.call_bar, &layout.timeline), "{window}");
            assert!((layout.scale - 1.0).abs() < f32::EPSILON);
            assert_eq!(layout.rooms_shown, rects.rooms.is_some());
            if let Some(rooms) = rects.rooms {
                assert!(sits_on(seen_rect(&layout.room_list), rooms, window));
                assert!(!overlaps(&layout.room_list, &layout.call_bar));
            }
        }
    }

    #[test]
    fn a_hidden_room_list_gives_the_stage_its_column() {
        let sizes = PanelSizes {
            rooms_hidden: true,
            ..PanelSizes::default()
        };
        let rects = call_island_rects_with(WIDE, &sizes);
        assert_eq!(rects.rooms, None);
        assert!(rects.rooms_fit, "it would fit; the user hid it");
        assert!(close(rects.card.min.x, ISLAND_MARGIN));
        assert_eq!(rects.rooms_divider, None);
        assert!(rects.chat_divider.is_some());
        assert!(!call_islands_with(WIDE, &sizes).rooms_shown);
    }

    #[test]
    fn the_dragged_widths_are_used_and_the_gaps_sit_between_the_cards() {
        let sizes = PanelSizes {
            rooms_width: 400.0,
            call_chat_width: Some(600.0),
            ..PanelSizes::default()
        };
        let rects = call_island_rects_with(WIDE, &sizes);
        let Some(rooms) = rects.rooms else {
            return assert!(rects.rooms.is_some());
        };
        assert!(close(rooms.width(), 400.0));
        assert!(close(rects.chat.width(), 600.0));
        let (Some(left), Some(right)) = (rects.rooms_divider, rects.chat_divider) else {
            return assert!(
                rects.rooms_divider.is_some() && rects.chat_divider.is_some(),
                "both gaps drag: {rects:?}"
            );
        };
        assert!(close(left.min.x, rooms.max.x) && close(left.max.x, rects.card.min.x));
        assert!(close(right.min.x, rects.card.max.x) && close(right.max.x, rects.chat.min.x));
    }

    #[test]
    fn the_stage_keeps_its_least_width_as_the_window_narrows() {
        let sizes = PanelSizes {
            rooms_width: 560.0,
            call_chat_width: Some(760.0),
            ..PanelSizes::default()
        };
        for width in [1300.0, 1400.0, 1600.0, 1920.0] {
            let rects = call_island_rects_with(Vec2::new(width, 900.0), &sizes);
            assert!(rects.card.width() >= STAGE_MIN - 0.5, "{width}: {rects:?}");
            assert!(rects.chat.width() >= CALL_CHAT_MIN - 0.5);
            if let Some(rooms) = rects.rooms {
                assert!(rooms.width() >= ROOMS_MIN - 0.5);
            }
        }
    }

    #[test]
    fn where_the_rooms_have_no_column_the_drawer_opens_them_over_the_chat() {
        for window in [MIDDLING, TALL] {
            let closed = call_island_rects_with(window, &PanelSizes::default());
            assert!(!closed.rooms_fit && closed.rooms.is_none() && closed.chat_shown);
            let sizes = PanelSizes {
                drawer: true,
                ..PanelSizes::default()
            };
            let open = call_island_rects_with(window, &sizes);
            assert_eq!(open.rooms, Some(open.chat), "{window}");
            assert!(!open.chat_shown);
            let layout = call_islands_with(window, &sizes);
            assert!(layout.rooms_shown && !layout.chat_shown);
            assert!(sits_on(seen_rect(&layout.room_list), open.chat, window));
        }
    }

    #[test]
    fn the_drawer_does_nothing_where_the_rooms_have_a_column() {
        let sizes = PanelSizes {
            drawer: true,
            ..PanelSizes::default()
        };
        assert_eq!(
            call_island_rects_with(WIDE, &sizes),
            call_island_rects(WIDE)
        );
    }
}

/// A ray from the scene camera through the window pixel `at` of a window `window` in size.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    reason = "test geometry; a failed expectation fails the test"
)]
fn through_pixel(at: bevy::math::Vec2, window: bevy::math::Vec2) -> bevy::prelude::Ray3d {
    use bevy::math::{Dir3, Vec3};
    let per = world_per_pixel(window.y);
    let on_chat_plane = Vec3::new(
        (at.x - window.x / 2.0) * per,
        (window.y / 2.0 - at.y) * per,
        0.0,
    );
    let camera = Vec3::new(0.0, 0.0, CAMERA_Z);
    bevy::prelude::Ray3d::new(
        camera,
        Dir3::new(on_chat_plane - camera).expect("a direction"),
    )
}

#[test]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    reason = "test geometry; a failed expectation fails the test"
)]
fn an_overlay_over_the_window_meets_each_window_pixel_at_that_pixel() {
    use bevy::math::Vec2;
    use elementium_app::ui::panel::panel_pixel;
    for window in [Vec2::new(1920.0, 1080.0), Vec2::new(900.0, 1400.0)] {
        let spec = over_window(window, OVERLAY_Z + 0.12);
        assert_eq!(spec.pixels.as_vec2(), window);
        assert!((spec.transform.translation.z - (OVERLAY_Z + 0.12)).abs() < 1e-6);
        for at in [
            Vec2::new(1.0, 1.0),
            window / 2.0,
            Vec2::new(240.0, 600.0),
            window - 1.0,
        ] {
            let hit = panel_pixel(&spec, through_pixel(at, window)).expect("the overlay is hit");
            assert!(
                hit.abs_diff_eq(at, 0.05),
                "{at} landed at {hit} in {window}"
            );
        }
    }
}
