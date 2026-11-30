//! Where every panel sits in the scene, as plain data.
//!
//! The views take their [`PanelSpec`] from here, so one test can check the screens against
//! each other instead of each file only knowing its own position.
//!
//! Three planes face the camera (looking down -Z from [`CAMERA_Z`]):
//! - z = 0, signed out: the sign-in panel alone, or in its place the passphrase prompt while
//!   the browser's secret store is shut.
//! - z = 0, signed in: the room list and the timeline, side by side, or stacked in a tall
//!   window.
//! - z = [`STAGE_Z`]: the call's video tiles and participant list, in front of the chat while a
//!   call is held. The stage takes the room list's side of the window and more, with the call
//!   bar under it; the room list is hidden for the call and the participants sit over the top
//!   of the timeline. They follow the chat into its stacked shape, and while a call is held the
//!   stage, timeline and call bar are centred and scaled as one group.
//! - z = [`OVERLAY_Z`]: verification and recovery, in front of the chat when they are on.
//!
//! Within a plane no two panels that can be on at the same time overlap. An overlay covers
//! part of the chat on purpose: it is a step the user must finish or dismiss.

use bevy::prelude::*;

use super::panel::PanelSpec;

/// Distance of the scene camera from the origin.
pub const CAMERA_Z: f32 = 1.8;

/// The plane the overlays sit on, in front of the chat.
pub const OVERLAY_Z: f32 = 0.4;

/// Sits a little low so the logo above it and the panel are centred as one group.
pub const SIGN_IN: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 640),
    world: Vec2::new(1.2, 0.8),
    transform: Transform::from_xyz(0.0, -0.1, 0.0),
};

/// The Photon logo above the sign-in panel while signed out. Its pixels are the logo crop.
pub const LOGO: PanelSpec = PanelSpec {
    pixels: UVec2::new(940, 640),
    world: Vec2::new(0.47, 0.32),
    transform: Transform::from_xyz(0.0, 0.5, 0.0),
};

/// The screens shown while signed out, scaled together by [`fit_scale`].
pub const SIGNED_OUT: [PanelSpec; 2] = [SIGN_IN, LOGO];

/// Share of the view kept clear around a scaled group, so it never touches the edge.
pub const FIT_MARGIN: f32 = 0.06;

/// The passphrase prompt takes the sign-in panel's place: sign-in is hidden while it shows.
pub const PASSPHRASE: PanelSpec = SIGN_IN;

pub const ROOM_LIST: PanelSpec = PanelSpec {
    pixels: UVec2::new(720, 960),
    world: Vec2::new(0.9, 1.2),
    transform: Transform::from_xyz(-0.55, 0.0, 0.0),
};

/// Taller than wide, nearly the view's height at design size, so more of the conversation
/// shows. The pixels keep the other panels' density, about 873 a unit.
pub const TIMELINE: PanelSpec = PanelSpec {
    pixels: UVec2::new(960, 1188),
    world: Vec2::new(1.1, 1.36),
    transform: Transform::from_xyz(0.65, 0.0, 0.0),
};

/// The chat panels side by side, as a wide window shows them.
pub const SIGNED_IN: [PanelSpec; 2] = [ROOM_LIST, TIMELINE];

/// The room list above the timeline, as a tall window shows them. The pair is centred, with
/// a 0.05 gap: 1.2 + 0.05 + 1.36 high in all.
pub const STACKED_ROOM_LIST: PanelSpec = PanelSpec {
    transform: Transform::from_xyz(0.0, 0.705, 0.0),
    ..ROOM_LIST
};

pub const STACKED_TIMELINE: PanelSpec = PanelSpec {
    transform: Transform::from_xyz(0.0, -0.625, 0.0),
    ..TIMELINE
};

pub const STACKED: [PanelSpec; 2] = [STACKED_ROOM_LIST, STACKED_TIMELINE];

/// The call bar under the stacked timeline, a 0.05 gap below it, centred under the stage.
pub const STACKED_CALL_BAR: PanelSpec = PanelSpec {
    transform: Transform::from_xyz(0.0, -1.425, 0.0),
    ..CALL_BAR
};

/// Over the top of the stacked timeline, as [`PARTICIPANTS`] sits on the side-by-side one.
pub const STACKED_PARTICIPANTS: PanelSpec =
    seen_as(PARTICIPANTS_PIXELS, 0.0, -0.125, PARTICIPANTS_SEEN);

/// Above the stacked timeline with a 0.05 gap, over the room list it hides for the call.
pub const STACKED_STAGE: PanelSpec = seen_as(STAGE_PIXELS, 0.0, 0.655, STAGE_SEEN);

/// A panel that follows the chat's shape: the chat panels and the call's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatPanel {
    RoomList,
    Timeline,
    CallBar,
    Participants,
    /// Where the video tiles go; not a panel of its own.
    Stage,
}

/// Where the chat and call panels go in a window of some shape, before scaling by `scale`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChatLayout {
    pub room_list: PanelSpec,
    pub timeline: PanelSpec,
    pub call_bar: PanelSpec,
    pub participants: PanelSpec,
    pub stage: PanelSpec,
    pub scale: f32,
    /// Whether the room list shows. A narrow window hides it for a call.
    pub rooms_shown: bool,
    /// Whether the chat shows. A watch party can fold it away for the stream, and the room
    /// list opened over it in a narrow call hides it.
    pub chat_shown: bool,
    /// Whether the room list has a column of its own at this window size. Where it has not,
    /// showing it opens it over the chat instead ([`PanelSizes::drawer`]).
    pub rooms_fit: bool,
    /// The gap that drags the room list's width, in window pixels, while it can be dragged.
    pub rooms_divider: Option<Rect>,
    /// The gap that drags the call's chat width, in window pixels, while it can be dragged.
    pub chat_divider: Option<Rect>,
}

impl ChatLayout {
    /// The spec of one panel, at full size.
    #[must_use]
    pub const fn spec(&self, panel: ChatPanel) -> PanelSpec {
        match panel {
            ChatPanel::RoomList => self.room_list,
            ChatPanel::Timeline => self.timeline,
            ChatPanel::CallBar => self.call_bar,
            ChatPanel::Participants => self.participants,
            ChatPanel::Stage => self.stage,
        }
    }

    /// Side by side at design size, out of a call: where the panels sit with no window.
    #[must_use]
    pub const fn design() -> Self {
        Self {
            room_list: ROOM_LIST,
            timeline: TIMELINE,
            call_bar: CALL_BAR,
            participants: PARTICIPANTS,
            stage: STAGE,
            scale: 1.0,
            rooms_shown: true,
            chat_shown: true,
            rooms_fit: true,
            rooms_divider: None,
            chat_divider: None,
        }
    }

    const fn stacked() -> Self {
        Self {
            room_list: STACKED_ROOM_LIST,
            timeline: STACKED_TIMELINE,
            call_bar: STACKED_CALL_BAR,
            participants: STACKED_PARTICIPANTS,
            stage: STACKED_STAGE,
            scale: 1.0,
            rooms_shown: true,
            chat_shown: true,
            rooms_fit: true,
            rooms_divider: None,
            chat_divider: None,
        }
    }

    const fn panels(&self) -> [PanelSpec; 5] {
        [
            self.room_list,
            self.timeline,
            self.call_bar,
            self.participants,
            self.stage,
        ]
    }

    /// Every panel moved so the stage, timeline and call bar are centred as one group, as the
    /// camera sees them. The room list is hidden in a call, so it does not count.
    #[allow(
        clippy::arithmetic_side_effects,
        reason = "f32 geometry has no overflow to guard"
    )]
    fn centred_for_call(mut self) -> Self {
        let group = [self.stage, self.timeline, self.call_bar];
        let (low, high) = group.iter().fold(
            (Vec2::splat(f32::MAX), Vec2::splat(f32::MIN)),
            |(low, high), spec| {
                let (min, max) = seen_bounds(spec);
                (low.min(min), high.max(max))
            },
        );
        let shift = -(low + high) / 2.0;
        for spec in [
            &mut self.room_list,
            &mut self.timeline,
            &mut self.call_bar,
            &mut self.participants,
            &mut self.stage,
        ] {
            // A nearer panel moves further on screen; shift it less so it keeps its place.
            let z = spec.transform.translation.z;
            let moved = shift * (CAMERA_Z - z) / CAMERA_Z;
            spec.transform.translation += moved.extend(0.0);
        }
        self
    }

    /// The panels the window must hold: the chat out of a call, and in one the timeline and
    /// the call's panels, the room list being hidden.
    fn fitted_scale(&self, aspect: f32, in_call: bool) -> f32 {
        let panels = self.panels();
        let held = if in_call {
            panels.get(1..)
        } else {
            panels.get(..2)
        };
        fit_scale(held.unwrap_or(&panels), aspect)
    }
}

/// Side by side or stacked, whichever shows the panels larger at this width over height, out
/// of a call.
///
/// Wide windows keep the side-by-side design size; windows narrower than about square stack
/// the panels.
#[must_use]
pub fn chat_layout(aspect: f32) -> ChatLayout {
    chat_layout_in_call(aspect, false)
}

/// As [`chat_layout`], but while a call is held the stage takes the room list's side and the
/// call bar must fit too, so the group is centred with them and may shrink a little.
#[must_use]
pub fn chat_layout_in_call(aspect: f32, in_call: bool) -> ChatLayout {
    let [side, stacked] = [ChatLayout::design(), ChatLayout::stacked()].map(|layout| {
        let layout = if in_call {
            layout.centred_for_call()
        } else {
            layout
        };
        ChatLayout {
            scale: layout.fitted_scale(aspect, in_call),
            ..layout
        }
    });
    if stacked.scale > side.scale {
        stacked
    } else {
        side
    }
}

/// The window's edge left clear around the floating panels, in window pixels.
pub const ISLAND_MARGIN: f32 = 12.0;
/// The gap between two floating panels, in window pixels. Where a panel can be resized, its
/// gap is the handle that drags it.
pub const ISLAND_GAP: f32 = 10.0;
/// The room list's width beside the chat until the user drags it, spaces rail included.
pub const ROOM_COLUMN: f32 = 318.0;
/// The narrowest the room list can be dragged: the spaces rail and short room names.
pub const ROOMS_MIN: f32 = 220.0;
/// The widest the room list can be dragged.
pub const ROOMS_MAX: f32 = 560.0;
/// Out of a call the chat keeps at least this width beside the room list.
pub const CHAT_MIN: f32 = 360.0;
/// Narrower than this, the room list goes above the chat instead of beside it.
pub const STACK_BELOW: f32 = 760.0;
/// The room list's share of a tall window's height when stacked.
const STACKED_ROOM_SHARE: f32 = 0.38;

/// The sizes the user chose for the chat's panels, and whether they want the room list.
///
/// Every width is a wish: the layout clamps it to its bounds and to what the window can
/// hold, so a value saved on a wide screen still lays out on a small one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PanelSizes {
    /// The room list's width in a column, in window pixels.
    pub rooms_width: f32,
    /// The chat's width beside a call, or `None` for a share of the window.
    pub call_chat_width: Option<f32>,
    /// The user hid the room list where it has a column.
    pub rooms_hidden: bool,
    /// The user opened the room list where it has no column: it covers the chat until
    /// closed.
    pub drawer: bool,
}

impl Default for PanelSizes {
    fn default() -> Self {
        Self {
            rooms_width: ROOM_COLUMN,
            call_chat_width: None,
            rooms_hidden: false,
            drawer: false,
        }
    }
}

/// World units a window pixel spans on the chat's plane, for a window this many pixels high.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn world_per_pixel(window_height: f32) -> f32 {
    2.0 * CAMERA_Z * (PerspectiveProjection::default().fov / 2.0).tan() / window_height.max(1.0)
}

/// The window less its margin: the area the floating panels share.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn inner_rect(window: Vec2) -> Rect {
    Rect::from_corners(Vec2::splat(ISLAND_MARGIN), window - ISLAND_MARGIN)
}

/// The gap between two side-by-side panels, from `left`'s right edge to `right`'s left.
const fn gap_between(left: Rect, right: Rect) -> Rect {
    Rect::from_corners(
        Vec2::new(left.max.x, left.min.y),
        Vec2::new(right.min.x, left.max.y),
    )
}

/// Where the chat's panels float out of a call.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IslandRects {
    /// The room list, unless the user hid it.
    pub rooms: Option<Rect>,
    pub chat: Rect,
    /// The gap that drags the room list's width, when it is beside the chat.
    pub divider: Option<Rect>,
}

/// Where the room list and the timeline float in a window of this size, out of a call, at
/// the default sizes.
///
/// In window pixels with the origin top left: the rooms in a column on the left and the chat
/// filling the rest, or in a narrow window the rooms above the chat.
#[must_use]
pub fn island_rects(window: Vec2) -> [Rect; 2] {
    let rects = island_rects_with(window, &PanelSizes::default());
    [rects.rooms.unwrap_or_default(), rects.chat]
}

/// As [`island_rects`], at the user's sizes. A hidden room list gives the chat the window.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn island_rects_with(window: Vec2, sizes: &PanelSizes) -> IslandRects {
    let inner = inner_rect(window);
    if sizes.rooms_hidden {
        return IslandRects {
            rooms: None,
            chat: inner,
            divider: None,
        };
    }
    if window.x < STACK_BELOW {
        let rooms_height = ((inner.height() - ISLAND_GAP) * STACKED_ROOM_SHARE).round();
        let split = inner.min.y + rooms_height;
        return IslandRects {
            rooms: Some(Rect::from_corners(inner.min, Vec2::new(inner.max.x, split))),
            chat: Rect::from_corners(Vec2::new(inner.min.x, split + ISLAND_GAP), inner.max),
            divider: None,
        };
    }
    let widest = (inner.width() - ISLAND_GAP - CHAT_MIN).clamp(ROOMS_MIN, ROOMS_MAX);
    let split = inner.min.x + sizes.rooms_width.clamp(ROOMS_MIN, widest).round();
    let rooms = Rect::from_corners(inner.min, Vec2::new(split, inner.max.y));
    let chat = Rect::from_corners(Vec2::new(split + ISLAND_GAP, inner.min.y), inner.max);
    IslandRects {
        rooms: Some(rooms),
        chat,
        divider: Some(gap_between(rooms, chat)),
    }
}

/// The panel on the chat's plane that the camera sees covering `rect` of the window, with a
/// pixel for each window pixel it covers.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::as_conversions,
    reason = "f32 geometry; sizes are rounded, positive and far below u32::MAX"
)]
pub fn on_chat_plane(rect: Rect, window: Vec2) -> PanelSpec {
    let per = world_per_pixel(window.y);
    let centre = rect.center();
    let size = rect.size().round().max(Vec2::ONE);
    PanelSpec {
        pixels: UVec2::new(size.x as u32, size.y as u32),
        world: rect.size() * per,
        transform: Transform::from_xyz(
            (centre.x - window.x / 2.0) * per,
            (window.y / 2.0 - centre.y) * per,
            0.0,
        ),
    }
}

/// A panel `z` nearer the camera than the chat's plane that covers the whole window, with a
/// pixel for each window pixel. For overlays over everything, such as the image viewer.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn over_window(window: Vec2, z: f32) -> PanelSpec {
    let flat = on_chat_plane(Rect::from_corners(Vec2::ZERO, window), window);
    // Nearer the camera, the same view covers less of the world.
    let nearer = (CAMERA_Z - z) / CAMERA_Z;
    PanelSpec {
        pixels: flat.pixels,
        world: flat.world * nearer,
        transform: Transform::from_translation(
            (flat.transform.translation.truncate() * nearer).extend(z),
        ),
    }
}

/// The chat as floating panels filling a window of this size, out of a call, at the default
/// sizes.
///
/// The call's panels keep their design places: they show only in a call, which is laid
/// out by [`call_islands`].
#[must_use]
pub fn islands(window: Vec2) -> ChatLayout {
    islands_with(window, &PanelSizes::default())
}

/// As [`islands`], at the user's sizes.
#[must_use]
pub fn islands_with(window: Vec2, sizes: &PanelSizes) -> ChatLayout {
    let rects = island_rects_with(window, sizes);
    let [default_rooms, _] = island_rects(window);
    ChatLayout {
        room_list: on_chat_plane(rects.rooms.unwrap_or(default_rooms), window),
        timeline: on_chat_plane(rects.chat, window),
        rooms_shown: rects.rooms.is_some(),
        rooms_divider: rects.divider,
        ..ChatLayout::design()
    }
}

/// The chat card's share of the width left beside the stage in a call, and its bounds in
/// window pixels, until the user drags it.
const CALL_CHAT_SHARE: f32 = 0.3;
const CALL_CHAT_AUTO_MIN: f32 = 340.0;
const CALL_CHAT_AUTO_MAX: f32 = 520.0;
/// The narrowest and widest the chat beside a call can be dragged.
pub const CALL_CHAT_MIN: f32 = 300.0;
pub const CALL_CHAT_MAX: f32 = 760.0;
/// The stage card keeps at least this width: the chat and then the room list give way first,
/// and where the room list still does not fit it leaves its column.
pub const STAGE_MIN: f32 = 640.0;
/// The stage card's share of a narrow window's height, the chat taking the rest below it.
const STACKED_STAGE_SHARE: f32 = 0.55;
/// The strip at the foot of the stage card that the call's controls float in, in window
/// pixels.
pub const CALL_CONTROLS_HEIGHT: f32 = 72.0;
/// How far the tiles keep from the stage card's sides and top, in window pixels.
pub const STAGE_INSET: f32 = 10.0;

/// Where a call's floating panels go in a window, in window pixels with the origin top left.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CallRects {
    /// The room list: in its column when the window holds one, or over the chat when the
    /// user opened it where it has none.
    pub rooms: Option<Rect>,
    /// The stage card: the tiles and, at its foot, the controls.
    pub card: Rect,
    /// Where the tiles go, inside the card.
    pub stage: Rect,
    pub chat: Rect,
    /// False while the room list covers the chat.
    pub chat_shown: bool,
    /// Whether the window holds a column for the room list beside the call.
    pub rooms_fit: bool,
    /// The gap that drags the room list's width, while it has its column.
    pub rooms_divider: Option<Rect>,
    /// The gap that drags the chat's width, while the chat is beside the stage.
    pub chat_divider: Option<Rect>,
}

/// Where a call's panels float in a window of this size, at the default sizes.
#[must_use]
pub fn call_island_rects(window: Vec2) -> CallRects {
    call_island_rects_with(window, &PanelSizes::default())
}

/// Where a call's panels float in a window of this size, at the user's sizes.
///
/// A wide window keeps the room list on the left, then the stage card, then the chat. When
/// the stage would be narrower than [`STAGE_MIN`] the chat and then the room list shrink to
/// their least, and if that is not enough the room list leaves its column: then it shows
/// only when opened over the chat. A window narrower than [`STACK_BELOW`] puts the stage card
/// above the chat.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn call_island_rects_with(window: Vec2, sizes: &PanelSizes) -> CallRects {
    let inner = inner_rect(window);
    if window.x < STACK_BELOW {
        let split = inner.min.y + ((inner.height() - ISLAND_GAP) * STACKED_STAGE_SHARE).round();
        let card = Rect::from_corners(inner.min, Vec2::new(inner.max.x, split));
        let chat = Rect::from_corners(Vec2::new(inner.min.x, split + ISLAND_GAP), inner.max);
        return CallRects {
            rooms: sizes.drawer.then_some(chat),
            card,
            stage: stage_in(card),
            chat,
            chat_shown: !sizes.drawer,
            rooms_fit: false,
            rooms_divider: None,
            chat_divider: None,
        };
    }
    let wanted_chat = |beside: f32| {
        sizes
            .call_chat_width
            .unwrap_or_else(|| {
                (beside * CALL_CHAT_SHARE).clamp(CALL_CHAT_AUTO_MIN, CALL_CHAT_AUTO_MAX)
            })
            .clamp(CALL_CHAT_MIN, CALL_CHAT_MAX)
    };
    // Whether the room list keeps a column, and how wide it and the chat are.
    let mut rooms_width = sizes.rooms_width.clamp(ROOMS_MIN, ROOMS_MAX);
    let mut chat_width = wanted_chat(inner.width() - rooms_width - ISLAND_GAP);
    let mut over = 2.0f32.mul_add(ISLAND_GAP, rooms_width + chat_width + STAGE_MIN) - inner.width();
    let chat_gives = over.clamp(0.0, chat_width - CALL_CHAT_MIN);
    chat_width -= chat_gives;
    over -= chat_gives;
    let rooms_give = over.clamp(0.0, rooms_width - ROOMS_MIN);
    rooms_width -= rooms_give;
    over -= rooms_give;
    let rooms_fit = over <= 0.0;
    let docked = rooms_fit && !sizes.rooms_hidden;
    if !docked {
        // The stage keeps its least width while the chat can give; past that the stage gives.
        chat_width = wanted_chat(inner.width())
            .min(inner.width() - ISLAND_GAP - STAGE_MIN)
            .max(CALL_CHAT_MIN);
    }
    let chat_width = chat_width.round();
    let rooms = docked.then(|| {
        Rect::from_corners(
            inner.min,
            Vec2::new(inner.min.x + rooms_width.round(), inner.max.y),
        )
    });
    let left = rooms.map_or(inner.min.x, |rooms| rooms.max.x + ISLAND_GAP);
    let split = inner.max.x - chat_width;
    let card = Rect::from_corners(
        Vec2::new(left, inner.min.y),
        Vec2::new(split - ISLAND_GAP, inner.max.y),
    );
    let chat = Rect::from_corners(Vec2::new(split, inner.min.y), inner.max);
    let drawer = !rooms_fit && sizes.drawer;
    CallRects {
        rooms: rooms.or_else(|| drawer.then_some(chat)),
        card,
        stage: stage_in(card),
        chat,
        chat_shown: !drawer,
        rooms_fit,
        rooms_divider: rooms.map(|rooms| gap_between(rooms, card)),
        chat_divider: (!drawer).then(|| gap_between(card, chat)),
    }
}

/// Where the tiles go in a stage card: inset from its sides and top, above the controls.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn stage_in(card: Rect) -> Rect {
    Rect::from_corners(
        card.min + STAGE_INSET,
        Vec2::new(card.max.x - STAGE_INSET, card.max.y - CALL_CONTROLS_HEIGHT),
    )
}

/// As [`on_chat_plane`], for a panel on the [`STAGE_Z`] plane: it is drawn smaller and
/// nearer the view's centre so the camera sees it covering `rect`.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn on_stage_plane(rect: Rect, window: Vec2) -> PanelSpec {
    on_plane(rect, window, STAGE_Z)
}

/// As [`on_chat_plane`], for a panel `z` in front of the chat's plane, drawn so the camera
/// sees it covering `rect`.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn on_plane(rect: Rect, window: Vec2, z: f32) -> PanelSpec {
    let near = (CAMERA_Z - z) / CAMERA_Z;
    let seen = on_chat_plane(rect, window);
    PanelSpec {
        pixels: seen.pixels,
        world: seen.world * near,
        transform: Transform::from_translation(
            (seen.transform.translation.truncate() * near).extend(z),
        ),
    }
}

/// The chat and the call as floating panels filling a window of this size, while a call is
/// held, at the default sizes.
///
/// The call bar's panel is the whole stage card, its controls at the card's foot; the
/// stage is drawn over the rest of it. The participants card is not shown.
#[must_use]
pub fn call_islands(window: Vec2) -> ChatLayout {
    call_islands_with(window, &PanelSizes::default())
}

/// As [`call_islands`], at the user's sizes.
#[must_use]
pub fn call_islands_with(window: Vec2, sizes: &PanelSizes) -> ChatLayout {
    let rects = call_island_rects_with(window, sizes);
    let [rooms_out_of_call, _] = island_rects(window);
    ChatLayout {
        room_list: on_chat_plane(rects.rooms.unwrap_or(rooms_out_of_call), window),
        timeline: on_chat_plane(rects.chat, window),
        call_bar: on_chat_plane(rects.card, window),
        participants: PARTICIPANTS,
        stage: on_stage_plane(rects.stage, window),
        scale: 1.0,
        rooms_shown: rects.rooms.is_some(),
        chat_shown: rects.chat_shown,
        rooms_fit: rects.rooms_fit,
        rooms_divider: rects.rooms_divider,
        chat_divider: rects.chat_divider,
    }
}

/// A call with the chat folded away, for a watch party: the stage card fills the window, and
/// the room list and the chat are hidden.
#[must_use]
pub fn folded_call_islands(window: Vec2) -> ChatLayout {
    folded_call_islands_with(window, &PanelSizes::default())
}

/// As [`folded_call_islands`]; the sizes only matter once the chat is unfolded.
#[must_use]
pub fn folded_call_islands_with(window: Vec2, sizes: &PanelSizes) -> ChatLayout {
    let card = inner_rect(window);
    ChatLayout {
        call_bar: on_chat_plane(card, window),
        stage: on_stage_plane(stage_in(card), window),
        rooms_shown: false,
        chat_shown: false,
        rooms_divider: None,
        chat_divider: None,
        ..call_islands_with(window, sizes)
    }
}

/// How far in front of the video the call's controls float while a screen is watched: in
/// front of the stage chrome too, so their pill wins the pointer over its strip.
pub const CONTROLS_OVER_VIDEO: f32 = 0.002;

/// A watch party's call: the stream takes the whole stage card, and the controls float over
/// its foot instead of taking a strip of it.
#[must_use]
pub fn watch_islands_with(window: Vec2, sizes: &PanelSizes) -> ChatLayout {
    let card = call_island_rects_with(window, sizes).card;
    float_controls(&call_islands_with(window, sizes), card, window)
}

/// As [`watch_islands_with`], with the chat folded away: the card fills the window.
#[must_use]
pub fn folded_watch_islands_with(window: Vec2, sizes: &PanelSizes) -> ChatLayout {
    float_controls(
        &folded_call_islands_with(window, sizes),
        inner_rect(window),
        window,
    )
}

/// `layout` with its stage over all of `card` and the call bar's panel only the strip at the
/// card's foot, drawn [`CONTROLS_OVER_VIDEO`] in front of the stage.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn float_controls(layout: &ChatLayout, card: Rect, window: Vec2) -> ChatLayout {
    let stage = Rect::from_corners(card.min + STAGE_INSET, card.max - STAGE_INSET);
    let strip = Rect::from_corners(
        Vec2::new(card.min.x, card.max.y - CALL_CONTROLS_HEIGHT),
        card.max,
    );
    ChatLayout {
        stage: on_stage_plane(stage, window),
        call_bar: on_plane(strip, window, STAGE_Z + CONTROLS_OVER_VIDEO),
        ..*layout
    }
}

/// The spec a chat panel's quad and image are made with, before any window moves or resizes
/// it.
#[must_use]
pub const fn design_spec(panel: ChatPanel) -> PanelSpec {
    ChatLayout::design().spec(panel)
}

pub const VERIFICATION: PanelSpec = PanelSpec {
    pixels: UVec2::new(800, 800),
    world: Vec2::new(0.9, 0.9),
    transform: Transform::from_xyz(-0.5, -0.1, OVERLAY_Z),
};

pub const RECOVERY: PanelSpec = PanelSpec {
    pixels: UVec2::new(800, 800),
    world: Vec2::new(0.9, 0.9),
    transform: Transform::from_xyz(0.5, -0.1, OVERLAY_Z),
};

/// The in-call controls, under the stage on the chat's plane. It only shows during a call.
pub const CALL_BAR: PanelSpec = PanelSpec {
    pixels: UVec2::new(1280, 112),
    world: Vec2::new(1.6, 0.14),
    transform: Transform::from_xyz(-0.75, -0.675, 0.0),
};

/// The plane the call stage sits on: in front of the chat, behind the overlays.
pub const STAGE_Z: f32 = 0.2;

/// The stage's size as seen on the chat's plane: wide enough for one camera at 16:9 to fill
/// it, so the call's pictures get most of the window. It stays shorter than the timeline:
/// a 16:9 camera at this width is only 0.9 tall.
const STAGE_SEEN: Vec2 = Vec2::new(1.6, 1.1);
/// A thousand pixels a unit, as the other panels have, so the avatar cards' text keeps its
/// size.
const STAGE_PIXELS: UVec2 = UVec2::new(1600, 1100);

/// Where the call's video tiles go: over the room list, which a call hides.
///
/// It reaches out to the room list's left, 0.05 clear of the timeline, and centred level
/// with it. The
/// tiles are quads, and the avatar cards one panel the stage's size.
pub const STAGE: PanelSpec = seen_as(STAGE_PIXELS, -0.75, 0.0, STAGE_SEEN);

/// The participant card's size as seen on the chat's plane: well inside the timeline's sides,
/// so its edge never lies on top of the timeline's.
const PARTICIPANTS_SEEN: Vec2 = Vec2::new(0.84, 0.3);
const PARTICIPANTS_PIXELS: UVec2 = UVec2::new(672, 240);

/// Who is in the call, over the top of the timeline while in a call, 0.03 below its top edge.
pub const PARTICIPANTS: PanelSpec = seen_as(PARTICIPANTS_PIXELS, 0.65, 0.5, PARTICIPANTS_SEEN);

/// A panel on the [`STAGE_Z`] plane that the camera sees with centre (`x`, `y`) and size
/// `seen` on the chat's plane, so it lines up with the chat panel under it instead of
/// looking larger and further out.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
const fn seen_as(pixels: UVec2, x: f32, y: f32, seen: Vec2) -> PanelSpec {
    let near = (CAMERA_Z - STAGE_Z) / CAMERA_Z;
    PanelSpec {
        pixels,
        world: Vec2::new(seen.x * near, seen.y * near),
        transform: Transform::from_xyz(x * near, y * near, STAGE_Z),
    }
}

/// Whether two panels' rectangles share any area when seen from the camera. Panels facing
/// the camera are axis-aligned, so this is a rectangle test on x and y.
#[must_use]
pub fn overlaps(a: &PanelSpec, b: &PanelSpec) -> bool {
    let (a_min, a_max) = seen_bounds(a);
    let (b_min, b_max) = seen_bounds(b);
    a_min.x < b_max.x && b_min.x < a_max.x && a_min.y < b_max.y && b_min.y < a_max.y
}

/// Whether the whole panel is inside the view of a camera at [`CAMERA_Z`] with Bevy's default
/// vertical field of view and the given width over height.
#[must_use]
pub fn fits_in_view(spec: &PanelSpec, aspect: f32) -> bool {
    let (min, max) = bounds(spec);
    let half_height = half_view_height(spec);
    let half_width = half_height * aspect;
    min.x >= -half_width && max.x <= half_width && min.y >= -half_height && max.y <= half_height
}

/// How far inside `under`'s top or foot edge `over` may start and still count as covering it
/// from that edge: the call cards are inset 0.03 so they do not touch their panel's edge.
const EDGE_INSET_SLACK: f32 = 0.05;

/// How much of `under`'s height, from its top and as a fraction, `over` hides when seen
/// from the camera. Zero when they do not overlap, or when `over` starts lower than a small
/// inset below `under`'s top.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn covered_from_top(under: &PanelSpec, over: &PanelSpec) -> f32 {
    let (under_min, under_max) = seen_bounds(under);
    let (over_min, over_max) = seen_bounds(over);
    let apart = over_max.x <= under_min.x
        || over_min.x >= under_max.x
        || over_max.y <= under_min.y
        || over_min.y >= under_max.y;
    if apart || over_max.y < under_max.y - EDGE_INSET_SLACK {
        return 0.0;
    }
    ((under_max.y - over_min.y) / (under_max.y - under_min.y)).clamp(0.0, 1.0)
}

/// How much of `under`'s height, from its foot and as a fraction, `over` hides when seen
/// from the camera.
///
/// Zero when they do not overlap, or when `over` starts higher than a small inset above
/// `under`'s foot.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn covered_from_bottom(under: &PanelSpec, over: &PanelSpec) -> f32 {
    let (under_min, under_max) = seen_bounds(under);
    let (over_min, over_max) = seen_bounds(over);
    let apart = over_max.x <= under_min.x
        || over_min.x >= under_max.x
        || over_max.y <= under_min.y
        || over_min.y >= under_max.y;
    if apart || over_min.y > under_min.y + EDGE_INSET_SLACK {
        return 0.0;
    }
    ((over_max.y - under_min.y) / (under_max.y - under_min.y)).clamp(0.0, 1.0)
}

/// The largest scale, at most 1, at which every panel in `specs`, scaled about the view's
/// centre, fits a window of the given width over height with [`FIT_MARGIN`] to spare.
///
/// A narrow or portrait window shrinks the group; a wide one leaves it at its design size.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn fit_scale(specs: &[PanelSpec], aspect: f32) -> f32 {
    let room = 1.0 - FIT_MARGIN;
    specs.iter().fold(1.0_f32, |scale, spec| {
        let (min, max) = bounds(spec);
        let half_height = half_view_height(spec);
        let half_width = half_height * aspect;
        let reach = Vec2::new(min.x.abs().max(max.x.abs()), min.y.abs().max(max.y.abs()));
        let fits = Vec2::new(half_width, half_height) * room / reach;
        scale.min(fits.min_element())
    })
}

/// Where a panel goes when its group is scaled by `scale` about the view's centre. It stays
/// on its own plane.
#[must_use]
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
pub fn fitted(spec: &PanelSpec, scale: f32) -> Transform {
    let mut transform = spec.transform;
    transform.translation = spec.transform.translation * Vec3::new(scale, scale, 1.0);
    transform.scale = Vec3::new(scale, scale, 1.0);
    transform
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn half_view_height(spec: &PanelSpec) -> f32 {
    (CAMERA_Z - spec.transform.translation.z) * (PerspectiveProjection::default().fov / 2.0).tan()
}

#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn bounds(spec: &PanelSpec) -> (Vec2, Vec2) {
    let centre = spec.transform.translation.truncate();
    let half = spec.world / 2.0;
    (centre - half, centre + half)
}

/// The panel's rectangle as the camera sees it, projected onto the chat's plane.
#[must_use]
pub fn seen_rect(spec: &PanelSpec) -> Rect {
    let (min, max) = seen_bounds(spec);
    Rect::from_corners(min, max)
}

/// The panel's rectangle as the camera sees it, projected onto the chat's plane: a panel
/// nearer the camera looks larger and further from the centre.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 geometry has no overflow to guard"
)]
fn seen_bounds(spec: &PanelSpec) -> (Vec2, Vec2) {
    let (min, max) = bounds(spec);
    let scale = CAMERA_Z / (CAMERA_Z - spec.transform.translation.z);
    (min * scale, max * scale)
}
