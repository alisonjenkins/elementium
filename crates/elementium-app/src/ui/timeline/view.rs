//! The view: draws the conversation and the composer on one texture-backed quad, as a glass
//! card over the backdrop. Needs the render plugins.

use std::collections::{HashMap, HashSet};

use bevy::input_focus::InputFocus;
use bevy::picking::events::{PointerClick, PointerEnter, PointerLeave};
use bevy::prelude::*;
use bevy::text::EditableText;
use bevy::ui::{UiSystems, UiTargetCamera};
use bevy::ui_widgets::{Activate, Button};
use elementium_client::Media;

use super::arrive::{Arrive, ArrivePlugin};
use super::history::{kept_from_bottom, near_top, prepended};
use super::{
    Attachment, Folded, RowKind, ThreadLink, TimelineRow, TimelineView, fold_state_runs,
    format_size, heading, image_box, note, starts_group,
};
use crate::call::presence::CallPresence;
use crate::call::{CallJoinRequested, CallStatus};
use crate::client_bridge::{
    AnswerInviteRequested, AuthState, CloseThreadRequested, HistoryState, InviteFlow,
    LoadOlderRequested, OpenRoomRequested, OpenThreadRequested, OutgoingState, RoomOpenState,
    RoomsState, TimelineState, ToggleReactionRequested, TypingState,
};
use crate::ui::attach::OpenAttachRequested;
use crate::ui::avatars::{AvatarImage, picture_layer};
use crate::ui::call_bar::{back_to_call_request, join_label, join_request, joinable_room};
use crate::ui::composer::{
    self, ComposerInput, ComposerPlaceholder, composer_notice, placeholder, thread_placeholder,
};
use crate::ui::delete::DeleteRequested;
use crate::ui::edit::{CancelEdit, EditDraft, EditRequested};
use crate::ui::emoji_picker::OpenEmojiPickerRequested;
use crate::ui::files::{FileNotice, SaveFileRequested};
use crate::ui::fit::FitChat;
use crate::ui::fit::PlacedChat;
use crate::ui::focus::{FocusStop, UiFocus};
use crate::ui::focus_ring::{focus_on, ring};
use crate::ui::image_viewer::OpenImageRequested;
use crate::ui::layout::{self, ChatPanel};
use crate::ui::media::{MediaCache, MediaState};
use crate::ui::panel::{
    Panel, PanelLook, PanelQuad, PanelSpec, ensure_scene_camera, spawn_panel_with,
};
use crate::ui::panel_sizes::ToggleRoomsRequested;
use crate::ui::reply::{CancelReply, ReplyDraft, ReplyRequested};
use crate::ui::room_list::RoomSelection;
use crate::ui::save_diagnostics::{SaveDiagnosticsStatus, diagnostics_text};
use crate::ui::style::{
    EDGE_COLOR, LINE, LINE_2, LIVE, MUTED_TEXT, PRIMARY_BUTTON, SECONDARY_BUTTON, TEXT, TEXT_3,
    avatar_color, card, initial, radius, rounded, size, text_font,
};
use crate::ui::text_select::CopyTextRequested;
use crate::ui::typing::typing_line;
use crate::ui::wheel_scroll::{max_scroll, scroll_with_wheel};
use bevy::text::FontWeight;

mod links;
mod unread;

pub use links::{LINK_TEXT, MessageLink, MessageRow};
pub use unread::{MENTION_ROW, MentionTint, UnreadLine, UnreadPill, UnreadPillText};

const PANEL: PanelSpec = layout::TIMELINE;

const TITLE_FONT: f32 = size::TITLE;
const SENDER_FONT: f32 = size::BODY;
const NOTE_FONT: f32 = size::SMALL;
const BODY_FONT: f32 = size::MESSAGE;
/// Message text: a shade softer than headings, for reading at length.
const MESSAGE_TEXT: Color = Color::srgb(0.835, 0.855, 0.902);
const ERROR_COLOR: Color = Color::srgb(1.0, 0.55, 0.5);
const ROOM_AVATAR: f32 = 24.0;
const SENDER_AVATAR: f32 = 32.0;
/// Between a sender's avatar and their messages.
const AVATAR_GAP: f32 = 12.0;

#[derive(Component)]
struct TimelineRows;

/// Older rows went in above the reader: once layout has the new rows, scroll back to this far
/// above the end, so what the reader was looking at stays put.
#[derive(Component)]
struct KeepFromBottom {
    from_bottom: f32,
    /// The rows' height before the older ones went in; a different height means layout ran.
    content_height: f32,
    /// Frames left to wait for layout; the anchor is dropped after, so paging never stalls on it.
    frames_left: u8,
}

/// Layout normally has new rows the frame after they are spawned; this is generous.
const KEEP_FRAMES: u8 = 4;

#[derive(Component)]
struct TitleText;

/// The open room's avatar beside the title.
#[derive(Component)]
struct RoomAvatar;

/// The open room's picture over its initial in the header.
#[derive(Component)]
struct RoomPicture;

#[derive(Component)]
struct RoomInitial;

#[derive(Component)]
struct NoticeText;

#[derive(Component)]
struct SendNoticeText;

#[derive(Component)]
struct TypingText;

#[derive(Component)]
struct DiagnosticsText;

#[derive(Component)]
struct TimelineQuad;

/// The node everything in the timeline is laid out in.
#[derive(Component)]
struct TimelineRoot;

/// The room header's Start call / Join call pill.
#[derive(Component)]
struct HeaderCallButton;

#[derive(Component)]
struct HeaderCallLabel;

/// The header's Back pill, shown while a thread is open.
#[derive(Component)]
struct ThreadBackButton;

/// The composer's frost pill; hidden while the room is only an invite.
#[derive(Component)]
struct ComposerBox;

/// Accept and Decline under an invite's notice.
#[derive(Component)]
struct InviteCard;

#[derive(Component)]
struct InviteAcceptButton;

#[derive(Component)]
struct InviteDeclineButton;

/// "Joining…", "Declining…", or why the answer failed.
#[derive(Component)]
struct InviteStatusText;

/// Space around the timeline's contents, in panel pixels.
const PADDING: f32 = 16.0;

/// The conversation's view. Needs the render plugins.
#[derive(Debug, Default, Clone, Copy)]
pub struct TimelineViewPlugin;

impl Plugin for TimelineViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((ArrivePlugin, links::LinkViewPlugin, unread::UnreadViewPlugin))
            .add_message::<ToggleRoomsRequested>()
            .init_resource::<OpenFolds>()
            .add_systems(Startup, (ensure_scene_camera, spawn_view).chain())
            .add_systems(
                Update,
                (
                    scroll_rows_with_wheel,
                    (ask_for_older, rebuild_rows).chain(),
                    show_title_and_notice,
                    show_room_avatar,
                    collapse_empty_notes,
                    (show_send_notice, show_typing),
                    show_diagnostics_status,
                    show_only_with_a_room,
                    show_header_call_button,
                    join_from_the_header,
                    show_composer_placeholder,
                    show_reply_pill,
                    cancel_from_the_pill,
                    show_thread_back,
                    close_thread_from_the_header,
                    show_the_invite_card,
                    show_invite_status,
                    answer_from_the_card,
                    show_message_images,
                    show_call_notice_join.after(rebuild_rows),
                ),
            )
            .add_systems(PostUpdate, keep_from_bottom.after(UiSystems::Layout))
            .add_plugins(crate::redraw::DrawWhile::<KeepFromBottom>::default());
    }
}

fn font(px: f32) -> TextFont {
    text_font(px, FontWeight::NORMAL)
}

fn bold(px: f32) -> TextFont {
    text_font(px, FontWeight::SEMIBOLD)
}

/// Wrap at spaces, and inside a word too long for the line, such as a long link.
fn wrap_anywhere() -> TextLayout {
    TextLayout::linebreak(LineBreak::WordOrCharacter)
}

fn spawn_view(
    mut commands: Commands,
    mut images: ResMut<Assets<Image>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let Panel { ui_camera, quad } = spawn_panel_with(
        &mut commands,
        &mut images,
        &mut meshes,
        &mut materials,
        PANEL,
        2,
        PanelLook::Glass,
    );
    commands.entity(quad).insert((
        TimelineQuad,
        FitChat(ChatPanel::Timeline),
        Visibility::Hidden,
    ));
    commands.spawn((
        card(Node {
            width: percent(100),
            height: percent(100),
            // Bevy lays the root out in a flex row, so without this one long word in a
            // message widens the whole card past the panel and its right side is cut.
            min_width: px(0),
            flex_direction: FlexDirection::Column,
            padding: UiRect::bottom(px(14)),
            row_gap: px(8),
            ..default()
        }),
        UiTargetCamera(ui_camera),
        TimelineRoot,
        children![
            title_bar(rooms_icon(&mut images)),
            (
                // Everything under the header, inset from the card's edge.
                Node {
                    flex_grow: 1.0,
                    min_height: px(0),
                    min_width: px(0),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(8),
                    padding: UiRect::horizontal(px(PADDING)),
                    ..default()
                },
                children![
                    (
                        // Newest at the bottom. A spacer row pushes a short conversation down; a
                        // long one scrolls, and stays pinned to the newest message while the
                        // reader is at the bottom.
                        Node {
                            flex_grow: 1.0,
                            flex_basis: px(0),
                            flex_direction: FlexDirection::Column,
                            row_gap: px(2),
                            padding: UiRect::horizontal(px(2)),
                            overflow: Overflow::scroll_y(),
                            ..default()
                        },
                        ScrollPosition::default(),
                        TimelineRows,
                    ),
                    unread::unread_pill(),
                    (
                        Text::new(""),
                        font(NOTE_FONT),
                        TextColor(MUTED_TEXT),
                        NoticeText
                    ),
                    invite_card(),
                    (
                        Text::new(""),
                        font(NOTE_FONT),
                        TextColor(MUTED_TEXT),
                        TypingText
                    ),
                    reply_pill(),
                    crate::ui::paste::attachment_preview(font(NOTE_FONT)),
                    (
                        Node {
                            width: percent(100),
                            align_items: AlignItems::Center,
                            column_gap: px(8),
                            flex_shrink: 0.0,
                            ..default()
                        },
                        ComposerBox,
                        children![attach_button(), composer::input_bundle(font(BODY_FONT))],
                    ),
                    (
                        Text::new(""),
                        font(NOTE_FONT),
                        TextColor(ERROR_COLOR),
                        SendNoticeText
                    ),
                    (
                        Text::new(""),
                        font(NOTE_FONT),
                        TextColor(MUTED_TEXT),
                        DiagnosticsText
                    ),
                ],
            ),
        ],
    ));
}

/// "Attach" to the composer's left: opens the file chooser, as Ctrl+Shift+U does.
fn attach_button() -> impl Bundle {
    (
        rounded(
            Node {
                padding: UiRect::axes(px(14), px(8)),
                flex_shrink: 0.0,
                ..default()
            },
            999.0,
        ),
        BackgroundColor(SECONDARY_BUTTON),
        children![(
            Text::new("Attach"),
            font(NOTE_FONT),
            TextColor(EDGE_COLOR.with_alpha(1.0)),
            Pickable::IGNORE,
        )],
        bevy::ui_widgets::observe(
            |_: On<PointerClick>, mut open: MessageWriter<OpenAttachRequested>| {
                open.write(OpenAttachRequested);
            },
        ),
    )
}

/// The sidebar picture on the header's room list button: Lucide's `panel-left` (ISC licence,
/// see `assets/icons/LICENSE-lucide`), white at 48 px so it can be tinted.
fn rooms_icon(images: &mut Assets<Image>) -> Handle<Image> {
    use bevy::asset::RenderAssetUsages;
    use bevy::image::{CompressedImageFormats, ImageSampler, ImageType};
    Image::from_buffer(
        include_bytes!("../../../assets/icons/panel-left.png"),
        ImageType::Extension("png"),
        CompressedImageFormats::NONE,
        true,
        ImageSampler::linear(),
        RenderAssetUsages::RENDER_WORLD,
    )
    .inspect_err(|error| tracing::warn!(%error, "room list icon did not decode"))
    .map(|image| images.add(image))
    .unwrap_or_default()
}

/// The header's button that hides or shows the room list (Ctrl+Shift+B does the same).
fn rooms_toggle(icon: Handle<Image>) -> impl Bundle {
    (
        rounded(
            Node {
                width: px(28),
                height: px(28),
                flex_shrink: 0.0,
                justify_content: JustifyContent::Center,
                align_items: AlignItems::Center,
                ..default()
            },
            radius::CONTROL,
        ),
        BackgroundColor(Color::NONE),
        children![(
            ImageNode {
                image: icon,
                color: MUTED_TEXT,
                ..default()
            },
            Node {
                width: px(18),
                height: px(18),
                ..default()
            },
            Pickable::IGNORE,
        )],
        bevy::ui_widgets::observe(
            |enter: On<PointerEnter>, mut fills: Query<&mut BackgroundColor>| {
                if let Ok(mut fill) = fills.get_mut(enter.entity) {
                    fill.0 = SECONDARY_BUTTON;
                }
            },
        ),
        bevy::ui_widgets::observe(
            |leave: On<PointerLeave>, mut fills: Query<&mut BackgroundColor>| {
                if let Ok(mut fill) = fills.get_mut(leave.entity) {
                    fill.0 = Color::NONE;
                }
            },
        ),
        bevy::ui_widgets::observe(
            |_: On<PointerClick>, mut toggles: MessageWriter<ToggleRoomsRequested>| {
                toggles.write(ToggleRoomsRequested);
            },
        ),
    )
}

/// The room's avatar and name over a thin rule, after the room list's button.
fn title_bar(rooms_icon: Handle<Image>) -> impl Bundle {
    (
        Node {
            height: px(48),
            align_items: AlignItems::Center,
            column_gap: px(10),
            padding: UiRect::new(px(10), px(12), px(0), px(0)),
            border: UiRect::bottom(px(1)),
            flex_shrink: 0.0,
            ..default()
        },
        BorderColor::all(LINE),
        children![
            rooms_toggle(rooms_icon),
            (
                rounded(
                    Node {
                        display: Display::None,
                        flex_shrink: 0.0,
                        padding: UiRect::axes(px(10), px(5)),
                        ..default()
                    },
                    radius::CONTROL,
                ),
                BackgroundColor(SECONDARY_BUTTON),
                ThreadBackButton,
                children![(Text::new("Back"), font(NOTE_FONT))],
            ),
            (
                circle(ROOM_AVATAR),
                BackgroundColor(Color::NONE),
                RoomAvatar,
                children![
                    (
                        Text::new(""),
                        bold(size::CAPTION + 0.5),
                        TextColor(Color::WHITE),
                        RoomInitial
                    ),
                    (
                        picture_layer(None, BorderRadius::all(percent(50))),
                        RoomPicture
                    ),
                ],
            ),
            (
                Node {
                    flex_grow: 1.0,
                    ..default()
                },
                Text::new(""),
                bold(TITLE_FONT),
                TextColor(TEXT),
                TextLayout::no_wrap(),
                TitleText
            ),
            (
                rounded(
                    Node {
                        display: Display::None,
                        flex_shrink: 0.0,
                        padding: UiRect::axes(px(12), px(6)),
                        ..default()
                    },
                    radius::CONTROL,
                ),
                BackgroundColor(PRIMARY_BUTTON),
                HeaderCallButton,
                children![(
                    Text::new(""),
                    bold(size::SMALL),
                    TextColor(Color::WHITE),
                    HeaderCallLabel
                )],
            ),
        ],
    )
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_header_call_button(
    call: Res<CallStatus>,
    room: Res<RoomOpenState>,
    presence: Res<CallPresence>,
    mut buttons: Query<&mut Node, With<HeaderCallButton>>,
    mut labels: Query<&mut Text, With<HeaderCallLabel>>,
) {
    let label = join_label(&call, &room, &presence);
    let display = if label.is_some() {
        Display::Flex
    } else {
        Display::None
    };
    for mut node in &mut buttons {
        if node.display != display {
            node.display = display;
        }
    }
    let text = label.unwrap_or_default();
    for mut shown in &mut labels {
        if shown.0 != text {
            text.clone_into(&mut shown.0);
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_composer_placeholder(
    view: Res<TimelineView>,
    inputs: Query<&EditableText, With<ComposerInput>>,
    mut shown: Query<&mut Text, With<ComposerPlaceholder>>,
) {
    let typed = inputs
        .iter()
        .next()
        .map(|input| input.value().to_string())
        .unwrap_or_default();
    let wanted = if view.in_thread {
        thread_placeholder(&typed)
    } else {
        placeholder(&view.title, &typed)
    };
    for mut text in &mut shown {
        if text.0 != wanted {
            text.0.clone_from(&wanted);
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_thread_back(
    view: Res<TimelineView>,
    mut buttons: Query<&mut Node, With<ThreadBackButton>>,
) {
    let display = if view.in_thread {
        Display::Flex
    } else {
        Display::None
    };
    for mut node in &mut buttons {
        if node.display != display {
            node.display = display;
        }
    }
}

/// The button is spawned inside `children!`, where it cannot be given an observer.
fn close_thread_from_the_header(
    mut commands: Commands,
    added: Query<Entity, Added<ThreadBackButton>>,
) {
    for button in &added {
        commands.entity(button).observe(
            |_: On<PointerClick>, mut closes: MessageWriter<CloseThreadRequested>| {
                closes.write(CloseThreadRequested);
            },
        );
    }
}

/// The button is spawned inside `children!`, where it cannot be given an observer.
fn join_from_the_header(mut commands: Commands, added: Query<Entity, Added<HeaderCallButton>>) {
    for button in &added {
        commands.entity(button).observe(
            |_: On<PointerClick>,
             call: Res<CallStatus>,
             room: Res<RoomOpenState>,
             mut joins: MessageWriter<CallJoinRequested>,
             mut opens: MessageWriter<OpenRoomRequested>| {
                if let Some(join) = join_request(&call, &room) {
                    joins.write(join);
                } else if let Some(back) = back_to_call_request(&call, &room) {
                    opens.write(back);
                }
            },
        );
    }
}

/// Hidden until an invited room is open.
fn invite_card() -> impl Bundle {
    (
        Node {
            display: Display::None,
            flex_direction: FlexDirection::Column,
            row_gap: px(12),
            ..default()
        },
        InviteCard,
        children![
            (
                Node {
                    column_gap: px(16),
                    ..default()
                },
                children![
                    (
                        invite_button("Accept", PRIMARY_BUTTON),
                        ring(FocusStop::InviteAccept),
                        InviteAcceptButton,
                    ),
                    (
                        invite_button("Decline", SECONDARY_BUTTON),
                        ring(FocusStop::InviteDecline),
                        InviteDeclineButton,
                    ),
                ],
            ),
            (
                Text::new(""),
                font(NOTE_FONT),
                TextColor(MUTED_TEXT),
                InviteStatusText,
            ),
        ],
    )
}

fn invite_button(label: &str, color: Color) -> impl Bundle {
    (
        Button,
        rounded(
            Node {
                padding: UiRect::axes(px(28), px(14)),
                ..default()
            },
            14.0,
        ),
        BackgroundColor(color),
        children![(Text::new(label), font(BODY_FONT), Pickable::IGNORE)],
    )
}

/// The conversation and the composer, which an invite's card replaces.
type HiddenByInvite = (
    Or<(With<TimelineRows>, With<ComposerBox>)>,
    Without<InviteCard>,
);

/// An invite shows its card in place of the conversation and the composer.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_the_invite_card(
    view: Res<TimelineView>,
    mut cards: Query<&mut Node, With<InviteCard>>,
    mut hidden: Query<&mut Node, HiddenByInvite>,
) {
    if !view.is_changed() {
        return;
    }
    let (card, rest) = if view.invite {
        (Display::Flex, Display::None)
    } else {
        (Display::None, Display::Flex)
    };
    for mut node in &mut cards {
        if node.display != card {
            node.display = card;
        }
    }
    for mut node in &mut hidden {
        if node.display != rest {
            node.display = rest;
        }
    }
}

/// What the card says under its buttons.
#[must_use]
fn invite_status(flow: &InviteFlow) -> String {
    match (&flow.error, flow.busy, flow.accepting) {
        (_, true, true) => "Joining\u{2026}".to_owned(),
        (_, true, false) => "Declining\u{2026}".to_owned(),
        (Some(error), false, _) => format!("The invite was not answered: {error}"),
        (None, false, _) => String::new(),
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_invite_status(flow: Res<InviteFlow>, mut text: Single<&mut Text, With<InviteStatusText>>) {
    let wanted = invite_status(&flow);
    if text.0 != wanted {
        text.0 = wanted;
    }
}

/// The buttons are spawned inside `children!`, where they cannot be given an observer.
fn answer_from_the_card(
    mut commands: Commands,
    accepts: Query<Entity, Added<InviteAcceptButton>>,
    declines: Query<Entity, Added<InviteDeclineButton>>,
) {
    for (button, accept) in accepts
        .iter()
        .map(|button| (button, true))
        .chain(declines.iter().map(|button| (button, false)))
    {
        let stop = if accept {
            FocusStop::InviteAccept
        } else {
            FocusStop::InviteDecline
        };
        commands.entity(button).observe(
            move |_: On<Activate>,
                  open: Res<RoomOpenState>,
                  mut focus: ResMut<UiFocus>,
                  mut input: ResMut<InputFocus>,
                  mut answers: MessageWriter<AnswerInviteRequested>| {
                focus_on(&mut focus, &mut input, stop);
                if let RoomOpenState::Invited { room_id } = &*open {
                    answers.write(AnswerInviteRequested {
                        room_id: room_id.clone(),
                        accept,
                    });
                }
            },
        );
    }
}

fn circle(size: f32) -> Node {
    Node {
        width: px(size),
        height: px(size),
        flex_shrink: 0.0,
        justify_content: JustifyContent::Center,
        align_items: AlignItems::Center,
        border_radius: BorderRadius::all(percent(50)),
        ..default()
    }
}

/// A message. The first of a run from one sender carries their avatar, name and time; the
/// rest line up under it.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "f32 layout has no overflow to guard"
)]
fn spawn_message(
    rows: &mut ChildSpawnerCommands,
    row: &TimelineRow,
    first: bool,
    can_reply: bool,
) -> Entity {
    let status = note(row).map(|note| (Text::new(note), font(NOTE_FONT), TextColor(MUTED_TEXT)));
    if !first {
        let mut line = rows.spawn(Node {
            flex_direction: FlexDirection::Column,
            flex_shrink: 0.0,
            padding: UiRect::left(px(SENDER_AVATAR + AVATAR_GAP)),
            border_radius: BorderRadius::all(px(radius::ROW)),
            ..default()
        });
        line.with_children(|line| {
            spawn_quote(line, row);
            spawn_body(line, row);
            if let Some(status) = status {
                line.spawn(status);
            }
            if let Some(link) = &row.thread {
                spawn_thread_link(line, link);
            }
            spawn_reactions(line, row, can_reply);
        });
        offer_actions(&mut line, row, can_reply);
        mark_row(&mut line, row);
        unread::tint_mention(&mut line, row);
        return line.id();
    }
    let colour = avatar_color(&row.sender);
    let mut message = rows.spawn(Node {
        column_gap: px(AVATAR_GAP),
        flex_shrink: 0.0,
        margin: UiRect::top(px(10)),
        border_radius: BorderRadius::all(px(radius::ROW)),
        ..default()
    });
    message.with_children(|message| {
        message.spawn((
            circle(SENDER_AVATAR),
            BackgroundColor(colour),
            children![
                (
                    Text::new(initial(&row.sender)),
                    bold(size::BODY - 0.5),
                    TextColor(Color::WHITE),
                ),
                picture_layer(row.avatar.as_ref(), BorderRadius::all(percent(50))),
            ],
        ));
        message
            .spawn(Node {
                flex_direction: FlexDirection::Column,
                flex_grow: 1.0,
                min_width: px(0),
                ..default()
            })
            .with_children(|column| {
                column
                    .spawn(Node {
                        align_items: AlignItems::Baseline,
                        column_gap: px(8),
                        ..default()
                    })
                    .with_children(|header| {
                        header.spawn((
                            Text::new(row.sender.clone()),
                            bold(SENDER_FONT),
                            TextColor(colour.lighter(0.15)),
                        ));
                        header.spawn((
                            Text::new(row.time.clone()),
                            font(size::SMALL - 0.5),
                            TextColor(TEXT_3),
                        ));
                        if let Some(status) = status {
                            header.spawn(status);
                        }
                    });
                spawn_quote(column, row);
                spawn_body(column, row);
                if let Some(link) = &row.thread {
                    spawn_thread_link(column, link);
                }
                spawn_reactions(column, row, can_reply);
            });
    });
    offer_actions(&mut message, row, can_reply);
    mark_row(&mut message, row);
    unread::tint_mention(&mut message, row);
    message.id()
}

/// Names a drawn message by its event id, so a link to it can find it.
fn mark_row(message: &mut EntityCommands, row: &TimelineRow) {
    if let Some(event_id) = &row.event_id {
        message.insert(MessageRow(event_id.clone()));
    }
}

/// A message's content: its picture, its file card, or its text.
fn spawn_body(parent: &mut ChildSpawnerCommands, row: &TimelineRow) {
    match &row.attachment {
        Some(Attachment::Image {
            media,
            width,
            height,
            ..
        }) => {
            let size = image_box(*width, *height);
            parent
                .spawn((
                    rounded(
                        Node {
                            width: px(size.x),
                            height: px(size.y),
                            margin: UiRect::vertical(px(4)),
                            justify_content: JustifyContent::Center,
                            align_items: AlignItems::Center,
                            overflow: Overflow::clip(),
                            ..default()
                        },
                        12.0,
                    ),
                    BackgroundColor(SECONDARY_BUTTON),
                    MessageImage {
                        key: media.key().to_owned(),
                        sized: width.is_some() && height.is_some(),
                    },
                ))
                .observe(open_in_viewer(media.key().to_owned()));
        }
        Some(Attachment::File { name, size, .. }) => {
            parent
                .spawn((
                    rounded(
                        Node {
                            flex_direction: FlexDirection::Column,
                            align_self: AlignSelf::FlexStart,
                            padding: UiRect::axes(px(18), px(12)),
                            margin: UiRect::vertical(px(4)),
                            ..default()
                        },
                        12.0,
                    ),
                    BackgroundColor(SECONDARY_BUTTON),
                ))
                .with_children(|card| {
                    card.spawn((Text::new(name.clone()), font(BODY_FONT), wrap_anywhere()));
                    if let Some(size) = size {
                        card.spawn((
                            Text::new(format_size(*size)),
                            font(NOTE_FONT),
                            TextColor(MUTED_TEXT),
                        ));
                    }
                });
        }
        None => {
            links::spawn_text_body(parent, &row.body);
        }
    }
}

/// Observer for a picture in a message: a click opens it larger in the image viewer.
fn open_in_viewer(key: String) -> impl FnMut(On<PointerClick>, MessageWriter<OpenImageRequested>) {
    move |mut click, mut opens| {
        click.propagate(false);
        opens.write(OpenImageRequested { key: key.clone() });
    }
}

/// A picture's box, waiting for the [`MediaCache`] to have the picture. `sized` is false
/// when the sender gave no size, so the box takes the decoded picture's shape.
#[derive(Component)]
struct MessageImage {
    key: String,
    sized: bool,
}

/// Put each waiting picture in its box once decoded, or say it is not available.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_message_images(
    mut commands: Commands,
    cache: Res<MediaCache>,
    images: Option<Res<Assets<Image>>>,
    mut waiting: Query<(Entity, &MessageImage, &mut Node)>,
) {
    for (entity, image, mut node) in &mut waiting {
        match cache.get(&image.key) {
            Some(MediaState::Ready(handle)) => {
                if !image.sized
                    && let Some(size) = images
                        .as_deref()
                        .and_then(|images| images.get(handle))
                        .map(Image::size)
                {
                    let fitted = image_box(Some(size.x), Some(size.y));
                    node.width = px(fitted.x);
                    node.height = px(fitted.y);
                }
                commands
                    .entity(entity)
                    .remove::<MessageImage>()
                    .insert((ImageNode::new(handle.clone()), BackgroundColor(Color::NONE)));
            }
            Some(MediaState::Failed) => {
                commands
                    .entity(entity)
                    .remove::<MessageImage>()
                    .with_child((
                        Text::new("Image not available"),
                        font(NOTE_FONT),
                        TextColor(MUTED_TEXT),
                    ));
            }
            Some(MediaState::Loading) | None => {}
        }
    }
}

/// Marks a message's hover bar: the quick reactions, Reply, and Edit on own messages.
#[derive(Component)]
pub struct MessageActions;

/// The reactions the hover bar offers, one press each.
const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🎉"];

/// A bar at the message's top right, shown while the pointer is over the message: a quick
/// reaction for each of [`QUICK_REACTIONS`], "+" for the emoji picker, then "Reply", "Copy" on
/// text (the whole message), "Copy link", then "Edit" on this account's own text and "Delete"
/// on any of its own messages. Only a sent message of the room's own timeline can be acted on.
#[allow(
    clippy::too_many_lines,
    reason = "one pill per action, in the order the bar shows them"
)]
fn offer_actions(message: &mut EntityCommands, row: &TimelineRow, can_act: bool) {
    let Some(event_id) = row.event_id.clone().filter(|_| can_act) else {
        return;
    };
    let editable = row.editable;
    let deletable = row.deletable;
    let attachment = row.attachment.clone();
    let text = attachment.is_none().then(|| row.body.clone());
    let mut bar = Entity::PLACEHOLDER;
    message.with_children(|message| {
        bar = message
            .spawn(bar_frame())
            .with_children(|bar| {
                for key in QUICK_REACTIONS {
                    let event_id = event_id.clone();
                    emoji_button(bar, key).observe(
                        move |_: On<PointerClick>,
                              room: Res<RoomOpenState>,
                              mut toggles: MessageWriter<ToggleReactionRequested>| {
                            toggle_reaction(&room, &mut toggles, &event_id, key);
                        },
                    );
                }
                let pick_for = event_id.clone();
                emoji_button(bar, "+").observe(
                    move |_: On<PointerClick>,
                          mut pickers: MessageWriter<OpenEmojiPickerRequested>| {
                        pickers.write(OpenEmojiPickerRequested {
                            event_id: pick_for.clone(),
                        });
                    },
                );
                bar.spawn(bar_divider());
                let reply_to = event_id.clone();
                action_pill(bar, "Reply").observe(
                    move |_: On<PointerClick>, mut replies: MessageWriter<ReplyRequested>| {
                        replies.write(ReplyRequested {
                            event_id: reply_to.clone(),
                        });
                    },
                );
                if let Some(text) = text {
                    action_pill(bar, "Copy").observe(
                        move |_: On<PointerClick>, mut copies: MessageWriter<CopyTextRequested>| {
                            copies.write(CopyTextRequested(text.clone()));
                        },
                    );
                }
                action_pill(bar, "Copy link").observe(links::copy_link(event_id.clone()));
                if let Some((media, name)) = attachment.as_ref().map(saveable) {
                    for (label, open) in [("Save", false), ("Open", true)] {
                        let (media, name) = (media.clone(), name.clone());
                        action_pill(bar, label).observe(
                            move |_: On<PointerClick>, mut saves: MessageWriter<SaveFileRequested>| {
                                saves.write(SaveFileRequested {
                                    media: media.clone(),
                                    name: name.clone(),
                                    open,
                                });
                            },
                        );
                    }
                }
                if editable {
                    let edit = event_id.clone();
                    action_pill(bar, "Edit").observe(
                        move |_: On<PointerClick>, mut edits: MessageWriter<EditRequested>| {
                            edits.write(EditRequested {
                                event_id: edit.clone(),
                            });
                        },
                    );
                }
                if deletable {
                    danger_pill(bar, "Delete").observe(
                        move |_: On<PointerClick>, mut deletes: MessageWriter<DeleteRequested>| {
                            deletes.write(DeleteRequested {
                                event_id: event_id.clone(),
                            });
                        },
                    );
                }
            })
            .id();
    });
    reveal_on_hover(message, bar);
}

/// The hover bar's floating pill, hidden until the pointer is over its message.
fn bar_frame() -> impl Bundle {
    (
        Node {
            position_type: PositionType::Absolute,
            top: px(-BAR_LIFT),
            right: px(BAR_INSET),
            align_items: AlignItems::Center,
            column_gap: px(2),
            padding: UiRect::all(px(3)),
            border: px(1).all(),
            border_radius: BorderRadius::all(px(BAR_RADIUS)),
            ..default()
        },
        BackgroundColor(BAR_FILL),
        BorderColor::all(LINE_2),
        BoxShadow::new(Color::BLACK.with_alpha(0.45), px(0), px(4), px(0), px(12)),
        GlobalZIndex(1),
        Visibility::Hidden,
        MessageActions,
    )
}

/// Shows `bar` and tints the message while the pointer is over it.
fn reveal_on_hover(message: &mut EntityCommands, bar: Entity) {
    message
        .observe(
            move |enter: On<PointerEnter>,
                  mut shown: Query<&mut Visibility, With<MessageActions>>,
                  mut commands: Commands| {
                if let Ok(mut visibility) = shown.get_mut(bar) {
                    *visibility = Visibility::Inherited;
                }
                commands
                    .entity(enter.event_target())
                    .insert(BackgroundColor(MESSAGE_HOVER));
            },
        )
        .observe(
            move |leave: On<PointerLeave>,
                  mut shown: Query<&mut Visibility, With<MessageActions>>,
                  mut commands: Commands| {
                if let Ok(mut visibility) = shown.get_mut(bar) {
                    *visibility = Visibility::Hidden;
                }
                commands
                    .entity(leave.event_target())
                    .insert(BackgroundColor(Color::NONE));
            },
        );
}

/// The file behind a message's attachment, and the name to save it under.
fn saveable(attachment: &Attachment) -> (Media, String) {
    match attachment {
        Attachment::File { media, name, .. } | Attachment::Image { media, name, .. } => {
            (media.clone(), name.clone())
        }
    }
}

/// How far the hover bar rises above its message's top edge, so it sits over the gap and the
/// line above rather than over the message's own words.
const BAR_LIFT: f32 = 18.0;
/// How far the hover bar sits in from the message's right edge.
const BAR_INSET: f32 = 8.0;
const BAR_RADIUS: f32 = 10.0;
/// The hover bar's fill: near solid, so the text under it never shows through.
const BAR_FILL: Color = Color::srgba(0.075, 0.09, 0.14, 0.97);
/// The tint on a message while the pointer is over it.
const MESSAGE_HOVER: Color = Color::srgba(1.0, 1.0, 1.0, 0.012);
/// The side of a square button in the hover bar.
const BAR_BUTTON: f32 = 28.0;
/// The words on the hover bar's Delete.
const DANGER_TEXT: Color = Color::srgb(1.0, 0.478, 0.478);

/// A hover bar button: clear until the pointer is over it.
fn bar_button<'a>(
    bar: &'a mut ChildSpawnerCommands,
    node: Node,
    label: &str,
    text: (TextFont, TextColor),
) -> EntityCommands<'a> {
    let mut button = bar.spawn((
        Node {
            height: px(BAR_BUTTON),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(BAR_RADIUS - 3.0)),
            ..node
        },
        BackgroundColor(Color::NONE),
        children![(Text::new(label), text.0, text.1, Pickable::IGNORE)],
    ));
    button
        .observe(
            |enter: On<PointerEnter>, mut fills: Query<&mut BackgroundColor>| {
                if let Ok(mut fill) = fills.get_mut(enter.event_target()) {
                    fill.0 = HOVER_STRONG;
                }
            },
        )
        .observe(
            |leave: On<PointerLeave>, mut fills: Query<&mut BackgroundColor>| {
                if let Ok(mut fill) = fills.get_mut(leave.event_target()) {
                    fill.0 = Color::NONE;
                }
            },
        );
    button
}

/// The fill under a hover bar button the pointer is over.
const HOVER_STRONG: Color = Color::srgba(1.0, 1.0, 1.0, 0.1);

/// A square hover bar button for a reaction or the emoji picker.
fn emoji_button<'a>(bar: &'a mut ChildSpawnerCommands, key: &str) -> EntityCommands<'a> {
    bar_button(
        bar,
        Node {
            width: px(BAR_BUTTON),
            ..default()
        },
        key,
        (font(size::BODY), TextColor(TEXT)),
    )
}

/// A worded hover bar button, such as "Reply".
fn action_pill<'a>(bar: &'a mut ChildSpawnerCommands, label: &str) -> EntityCommands<'a> {
    bar_button(
        bar,
        Node {
            padding: UiRect::horizontal(px(9)),
            ..default()
        },
        label,
        (text_font(size::SMALL, FontWeight::MEDIUM), TextColor(TEXT)),
    )
}

/// The hover bar's Delete, in a warning colour.
fn danger_pill<'a>(bar: &'a mut ChildSpawnerCommands, label: &str) -> EntityCommands<'a> {
    bar_button(
        bar,
        Node {
            padding: UiRect::horizontal(px(9)),
            ..default()
        },
        label,
        (
            text_font(size::SMALL, FontWeight::MEDIUM),
            TextColor(DANGER_TEXT),
        ),
    )
}

/// The thin line between the hover bar's reactions and its worded buttons.
fn bar_divider() -> (Node, BackgroundColor) {
    (
        Node {
            width: px(1),
            height: px(16),
            margin: UiRect::horizontal(px(3)),
            ..default()
        },
        BackgroundColor(LINE_2),
    )
}

/// Asks to add or take back this account's `key` on a message of the open room.
fn toggle_reaction(
    room: &RoomOpenState,
    toggles: &mut MessageWriter<ToggleReactionRequested>,
    event_id: &str,
    key: &str,
) {
    if let RoomOpenState::Open(room) = room {
        toggles.write(ToggleReactionRequested {
            room_id: room.room_id.clone(),
            event_id: event_id.to_owned(),
            key: key.to_owned(),
        });
    }
}

/// How strongly a chip this account is one of takes the accent colour.
const MINE_FILL_ALPHA: f32 = 0.45;

/// Marks a reaction chip under a message.
#[derive(Component)]
pub struct ReactionChipButton;

/// The reactions under a message, one chip each, such as "👍 2". A chip this account is one of
/// is filled with the accent; a click adds or takes back this account's reaction. Chips in a thread only show.
fn spawn_reactions(parent: &mut ChildSpawnerCommands, row: &TimelineRow, can_react: bool) {
    if row.reactions.is_empty() {
        return;
    }
    let event_id = row.event_id.clone().filter(|_| can_react);
    parent
        .spawn(Node {
            flex_wrap: FlexWrap::Wrap,
            column_gap: px(6),
            row_gap: px(6),
            margin: UiRect::top(px(6)),
            ..default()
        })
        .with_children(|chips| {
            for chip in &row.reactions {
                let fill = if chip.mine {
                    EDGE_COLOR.with_alpha(MINE_FILL_ALPHA)
                } else {
                    SECONDARY_BUTTON
                };
                let mut button = chips.spawn((
                    rounded(
                        Node {
                            padding: UiRect::axes(px(12), px(4)),
                            ..default()
                        },
                        999.0,
                    ),
                    BackgroundColor(fill),
                    ReactionChipButton,
                    children![(
                        Text::new(chip.label.clone()),
                        font(NOTE_FONT),
                        Pickable::IGNORE,
                    )],
                ));
                if let Some(event_id) = event_id.clone() {
                    let key = chip.key.clone();
                    button.observe(
                        move |_: On<PointerClick>,
                              room: Res<RoomOpenState>,
                              mut toggles: MessageWriter<ToggleReactionRequested>| {
                            toggle_reaction(&room, &mut toggles, &event_id, &key);
                        },
                    );
                }
            }
        });
}

/// Marks the "Replying to ..." or "Editing: ..." pill above the composer.
#[derive(Component)]
struct ReplyPill;

/// Marks the pill's label.
#[derive(Component)]
struct ReplyPillText;

/// Marks the pill's close button.
#[derive(Component)]
struct ReplyPillClose;

/// The button is spawned inside `children!`, where it cannot be given an observer.
fn cancel_from_the_pill(mut commands: Commands, added: Query<Entity, Added<ReplyPillClose>>) {
    for button in &added {
        commands.entity(button).observe(
            |_: On<PointerClick>,
             mut replies: MessageWriter<CancelReply>,
             mut edits: MessageWriter<CancelEdit>| {
                replies.write(CancelReply);
                edits.write(CancelEdit);
            },
        );
    }
}

/// "Replying to Alice: lunch?" or "Editing: lunch?" with a close button, over the composer
/// while a reply or an edit is being written.
fn reply_pill() -> impl Bundle {
    (
        rounded(
            Node {
                display: Display::None,
                align_self: AlignSelf::FlexStart,
                align_items: AlignItems::Center,
                column_gap: px(12),
                padding: UiRect::axes(px(16), px(6)),
                max_width: percent(100),
                ..default()
            },
            999.0,
        ),
        BackgroundColor(SECONDARY_BUTTON),
        ReplyPill,
        children![
            (
                // Shrink and cut a long quote so the close button stays inside the pill.
                Node {
                    min_width: px(0),
                    overflow: Overflow::clip_x(),
                    ..default()
                },
                Pickable::IGNORE,
                children![(
                    Text::new(""),
                    font(NOTE_FONT),
                    TextColor(MUTED_TEXT),
                    TextLayout::no_wrap(),
                    Pickable::IGNORE,
                    ReplyPillText,
                )],
            ),
            (
                Node {
                    padding: UiRect::horizontal(px(6)),
                    ..default()
                },
                children![(Text::new("✕"), font(NOTE_FONT), Pickable::IGNORE)],
                ReplyPillClose,
            ),
        ],
    )
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_reply_pill(
    draft: Res<ReplyDraft>,
    editing: Res<EditDraft>,
    mut pill: Single<&mut Node, With<ReplyPill>>,
    mut text: Single<&mut Text, With<ReplyPillText>>,
) {
    if !draft.is_changed() && !editing.is_changed() {
        return;
    }
    let label = editing
        .0
        .as_ref()
        .map(|edit| &edit.label)
        .or_else(|| draft.0.as_ref().map(|reply| &reply.label));
    let (display, label) = label.map_or((Display::None, String::new()), |label| {
        (Display::Flex, label.clone())
    });
    pill.display = display;
    text.0 = label;
}

/// The quoted line of a reply, such as "Alice: lunch?".
#[derive(Component)]
pub struct ReplyQuoteText;

/// The message a reply answers, as a muted line with an accent bar on its left.
fn spawn_quote(parent: &mut ChildSpawnerCommands, row: &TimelineRow) {
    let Some(quote) = &row.quote else {
        return;
    };
    parent.spawn((
        Node {
            border: UiRect::left(px(4)),
            margin: UiRect::vertical(px(4)),
            padding: UiRect::left(px(12)),
            ..default()
        },
        BorderColor::all(EDGE_COLOR),
        children![(
            Text::new(quote.clone()),
            font(NOTE_FONT),
            TextColor(MUTED_TEXT),
            wrap_anywhere(),
            ReplyQuoteText,
        )],
    ));
}

/// "N replies" under a thread's root; a click opens the thread.
fn spawn_thread_link(parent: &mut ChildSpawnerCommands, link: &ThreadLink) {
    let root = link.root.clone();
    parent
        .spawn((
            rounded(
                Node {
                    align_self: AlignSelf::FlexStart,
                    margin: UiRect::top(px(6)),
                    padding: UiRect::axes(px(16), px(6)),
                    ..default()
                },
                999.0,
            ),
            BackgroundColor(SECONDARY_BUTTON),
            children![(
                Text::new(link.label.clone()),
                font(NOTE_FONT),
                TextColor(EDGE_COLOR.with_alpha(1.0)),
                Pickable::IGNORE,
            )],
        ))
        .observe(
            move |_: On<PointerClick>,
                  room: Res<RoomOpenState>,
                  mut opens: MessageWriter<OpenThreadRequested>| {
                if let RoomOpenState::Open(room) = &*room {
                    opens.write(OpenThreadRequested {
                        room_id: room.room_id.clone(),
                        root: root.clone(),
                    });
                }
            },
        );
}

/// The runs of room notices the reader opened, by the id of each run's first row.
#[derive(Resource, Debug, Default)]
pub struct OpenFolds(pub HashSet<String>);

/// Space before a notice's text, so it lines up with message text under the avatars.
const NOTICE_INDENT: f32 = SENDER_AVATAR + AVATAR_GAP;

/// A room notice: one muted line with its time, such as "Lace joined" or "Alison started a
/// video call". A call notice leads with a dot, lit while the call is going, and carries a
/// Join pill when `offer_join` (shown only while the call can be joined).
fn spawn_notice(rows: &mut ChildSpawnerCommands, row: &TimelineRow, offer_join: bool) -> Entity {
    let call = row.kind == RowKind::Call;
    let mut line = rows.spawn(Node {
        align_items: AlignItems::Center,
        column_gap: px(8),
        flex_shrink: 0.0,
        padding: UiRect::left(px(NOTICE_INDENT)),
        margin: UiRect::vertical(px(if call { 6 } else { 2 })),
        ..default()
    });
    line.with_children(|line| {
        if call {
            // Only the newest call can still be going; older dots stay unlit.
            let mut dot = line.spawn((circle(6.0), BackgroundColor(TEXT_3)));
            if offer_join {
                dot.insert(CallNoticeDot);
            }
        }
        // The text sits in a growing column, as a message's does: a text node left to shrink
        // on its own is measured at its narrowest and wraps one letter per line.
        line.spawn(Node {
            flex_grow: 1.0,
            flex_shrink: 1.0,
            min_width: px(0),
            ..default()
        })
        .with_child((
            Text::new(row.body.clone()),
            font(if call { BODY_FONT - 1.0 } else { NOTE_FONT }),
            TextColor(if call { MESSAGE_TEXT } else { MUTED_TEXT }),
            wrap_anywhere(),
            // The time follows the words, fainter, so it reads as part of the line.
            children![(
                TextSpan::new(format!("   {}", row.time)),
                font(size::SMALL - 0.5),
                TextColor(TEXT_3),
            )],
        ));
        if offer_join {
            line.spawn((
                rounded(
                    Node {
                        padding: UiRect::axes(px(14), px(4)),
                        display: Display::None,
                        ..default()
                    },
                    999.0,
                ),
                BackgroundColor(PRIMARY_BUTTON),
                CallNoticeJoin,
                children![(
                    Text::new("Join"),
                    bold(NOTE_FONT),
                    TextColor(Color::WHITE),
                    Pickable::IGNORE,
                )],
            ))
            .observe(
                |_: On<PointerClick>,
                 call: Res<CallStatus>,
                 room: Res<RoomOpenState>,
                 mut joins: MessageWriter<CallJoinRequested>| {
                    if let Some(join) = join_request(&call, &room) {
                        joins.write(join);
                    }
                },
            );
        }
    });
    line.id()
}

/// The newest call notice's Join pill.
#[derive(Component)]
struct CallNoticeJoin;

/// The newest call notice's dot, lit while its call is going.
#[derive(Component)]
struct CallNoticeDot;

/// Whether the open room has a call this device can join now: someone is in it and this
/// device is not in a call.
fn call_joinable(call: &CallStatus, room: &RoomOpenState, presence: &CallPresence) -> bool {
    joinable_room(call, room).is_some_and(|room_id| presence.people_in(room_id) > 0)
}

/// Shows the newest call notice's Join pill, and lights its dot, while the call can be
/// joined. Runs on a change of the call, the room or who is in the call, and when the pill
/// is drawn again.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_call_notice_join(
    call: Res<CallStatus>,
    room: Res<RoomOpenState>,
    presence: Res<CallPresence>,
    added: Query<(), Added<CallNoticeJoin>>,
    mut pills: Query<&mut Node, With<CallNoticeJoin>>,
    mut dots: Query<&mut BackgroundColor, With<CallNoticeDot>>,
) {
    if !(call.is_changed() || room.is_changed() || presence.is_changed() || !added.is_empty()) {
        return;
    }
    let live = call_joinable(&call, &room, &presence);
    let display = if live { Display::Flex } else { Display::None };
    for mut node in &mut pills {
        if node.display != display {
            node.display = display;
        }
    }
    let lit = if live { LIVE } else { TEXT_3 };
    for mut colour in &mut dots {
        if colour.0 != lit {
            colour.0 = lit;
        }
    }
}

/// A folded run of room notices: its summary and a chevron. A click opens or closes it.
fn spawn_fold(rows: &mut ChildSpawnerCommands, key: &str, summary: &str, open: bool) -> Entity {
    let key = key.to_owned();
    rows.spawn((
        rounded(
            Node {
                align_self: AlignSelf::FlexStart,
                align_items: AlignItems::Center,
                column_gap: px(8),
                flex_shrink: 0.0,
                margin: UiRect {
                    left: px(NOTICE_INDENT),
                    top: px(4),
                    bottom: px(4),
                    ..default()
                },
                padding: UiRect::axes(px(12), px(4)),
                ..default()
            },
            999.0,
        ),
        BackgroundColor(SECONDARY_BUTTON),
        children![
            (
                Text::new(summary.to_owned()),
                font(NOTE_FONT),
                TextColor(MUTED_TEXT),
                Pickable::IGNORE,
            ),
            (
                Text::new(if open { "Hide" } else { "Show" }),
                font(NOTE_FONT),
                TextColor(EDGE_COLOR.with_alpha(1.0)),
                Pickable::IGNORE,
            ),
        ],
    ))
    .observe(move |_: On<PointerClick>, mut folds: ResMut<OpenFolds>| {
        if !folds.0.remove(&key) {
            folds.0.insert(key.clone());
        }
    })
    .id()
}

/// A day's name between two faint rules, above its first message.
fn spawn_day_divider(rows: &mut ChildSpawnerCommands, day: &str) -> Entity {
    let rule = || {
        (
            Node {
                flex_grow: 1.0,
                height: px(1),
                ..default()
            },
            BackgroundColor(EDGE_COLOR.with_alpha(0.25)),
        )
    };
    rows.spawn(Node {
        align_items: AlignItems::Center,
        column_gap: px(16),
        flex_shrink: 0.0,
        margin: UiRect::vertical(px(14)),
        ..default()
    })
    .with_children(|divider| {
        divider.spawn(rule());
        divider.spawn((
            Text::new(day.to_owned()),
            font(NOTE_FONT),
            TextColor(MUTED_TEXT),
            TextLayout::no_wrap(),
        ));
        divider.spawn(rule());
    })
    .id()
}

/// The rows node is spawned inside `children!`, where it cannot be given an observer.
fn scroll_rows_with_wheel(mut commands: Commands, added: Query<Entity, Added<TimelineRows>>) {
    for rows in &added {
        commands.entity(rows).observe(scroll_with_wheel);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn keep_from_bottom(
    mut commands: Commands,
    container: Single<
        (
            Entity,
            &mut ScrollPosition,
            &ComputedNode,
            &mut KeepFromBottom,
        ),
        With<TimelineRows>,
    >,
) {
    let (container, mut position, node, mut keep) = container.into_inner();
    if (node.content_size.y - keep.content_height).abs() < 0.5 {
        keep.frames_left = keep.frames_left.saturating_sub(1);
        if keep.frames_left == 0 {
            commands.entity(container).remove::<KeepFromBottom>();
        }
        return;
    }
    position.0.y = kept_from_bottom(keep.from_bottom, max_scroll(node));
    commands.entity(container).remove::<KeepFromBottom>();
}

/// The rows' scroll offset, size, and whether they are waiting to be put back in place.
type RowsScroll = (
    Ref<'static, ScrollPosition>,
    &'static ComputedNode,
    Has<KeepFromBottom>,
);

/// Asks for the open room's older history while the reader is near the top of it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn ask_for_older(
    view: Res<TimelineView>,
    timeline: Res<TimelineState>,
    history: Res<HistoryState>,
    container: Single<RowsScroll, With<TimelineRows>>,
    mut asked: Local<Option<(String, usize)>>,
    mut requests: MessageWriter<LoadOlderRequested>,
) {
    let (position, node, settling) = container.into_inner();
    // The rows are rebuilt this frame or waiting to be put back in place: the offset and
    // height are not the ones the reader sees yet.
    if view.in_thread || view.is_changed() || settling {
        return;
    }
    let Some(room_id) = history.room_id.as_ref() else {
        return;
    };
    if history.loading || history.reached_start {
        return;
    }
    // After a failure, or a page that showed nothing new, ask again only once the reader
    // scrolls, so a broken homeserver is not asked every frame.
    let scrolled = position.is_changed();
    let same_as_last = asked
        .as_ref()
        .is_some_and(|(room, items)| room == room_id && *items == timeline.items.len());
    if (history.error.is_some() || same_as_last) && !scrolled {
        return;
    }
    if !near_top(position.0.y, max_scroll(node)) {
        return;
    }
    *asked = Some((room_id.clone(), timeline.items.len()));
    requests.write(LoadOlderRequested {
        room_id: room_id.clone(),
    });
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn rebuild_rows(
    mut commands: Commands,
    view: Res<TimelineView>,
    folds: Res<OpenFolds>,
    container: Single<(Entity, &mut ScrollPosition, &ComputedNode), With<TimelineRows>>,
    arriving: Query<&Arrive>,
    mut shown: Local<(String, bool, Option<String>)>,
    mut seen: Local<HashSet<String>>,
) {
    if !view.is_changed() && !folds.is_changed() {
        return;
    }
    let (container, mut position, node) = container.into_inner();
    // Layout clamps an offset past the end to the end, so `MAX` keeps the newest row in view
    // after the rows below have been laid out.
    // Opening or leaving a thread is a new list too: it starts at its newest message.
    let new_room = shown.0 != view.title || shown.1 != view.in_thread;
    let max = max_scroll(node);
    if new_room || position.0.y >= max - 1.0 {
        position.0.y = f32::MAX;
    } else if prepended(shown.2.as_deref(), &view.rows) {
        commands.entity(container).insert(KeepFromBottom {
            from_bottom: max - position.0.y.min(max),
            content_height: node.content_size.y,
            frames_left: KEEP_FRAMES,
        });
    }
    if new_room {
        // An anchor taken in the room or list being left would scroll the new one.
        commands.entity(container).remove::<KeepFromBottom>();
        shown.0.clone_from(&view.title);
        shown.1 = view.in_thread;
        // A new list: every row in it is new to the reader, loaded before or not.
        seen.clear();
    }
    // Rows rebuilt mid-arrival carry on where they were.
    let in_flight: HashMap<&str, f32> = arriving
        .iter()
        .map(|arrive| (arrive.key.as_str(), arrive.elapsed_ms))
        .collect();
    shown.2 = view.rows.first().map(|row| row.id.clone());
    let container = &container;
    // Rebuilt whole: a timeline holds the loaded window, a few hundred rows at most.
    commands.entity(*container).despawn_children();
    let mut drawn = Vec::new();
    commands.entity(*container).with_children(|rows| {
        rows.spawn(Node {
            flex_grow: 1.0,
            ..default()
        });
        let mut previous: Option<&TimelineRow> = None;
        // Join is offered on the newest call notice only: older ones are calls that ended.
        let newest_call = view
            .rows
            .iter()
            .rev()
            .find(|row| row.kind == RowKind::Call)
            .map(|row| row.id.as_str());
        for entry in fold_state_runs(&view.rows, &folds.0) {
            match entry {
                Folded::Row(row) => {
                    if let Some(day) = &row.day {
                        drawn.push((format!("day:{day}"), spawn_day_divider(rows, day)));
                    }
                    if row.first_unread {
                        drawn.push(("unread".to_owned(), unread::spawn_unread_line(rows)));
                    }
                    let entity = match row.kind {
                        RowKind::Message => {
                            spawn_message(rows, row, starts_group(previous, row), !view.in_thread)
                        }
                        RowKind::State | RowKind::Created | RowKind::Call => spawn_notice(
                            rows,
                            row,
                            newest_call == Some(row.id.as_str()) && !view.in_thread,
                        ),
                    };
                    drawn.push((row.id.clone(), entity));
                    previous = Some(row);
                }
                Folded::Fold { key, summary, open } => {
                    let first = view.rows.iter().find(|row| row.id == key);
                    if let Some(day) = first.and_then(|row| row.day.as_ref()) {
                        drawn.push((format!("day:{day}"), spawn_day_divider(rows, day)));
                    }
                    if first.is_some_and(|row| row.first_unread) {
                        drawn.push(("unread".to_owned(), unread::spawn_unread_line(rows)));
                    }
                    drawn.push((
                        format!("fold:{key}"),
                        spawn_fold(rows, &key, &summary, open),
                    ));
                    // The row after a fold opens a new group, as after any notice.
                    previous = view.rows.iter().find(|row| row.id == key);
                }
            }
        }
    });
    // Each row fades in the first time it is drawn in this list: all of a room's rows together
    // when it opens, then each message as it is received.
    for (key, row) in drawn {
        let arrive = match in_flight.get(key.as_str()) {
            Some(&elapsed_ms) => Arrive::resumed(key, elapsed_ms),
            None if seen.insert(key.clone()) => Arrive::new(key),
            None => continue,
        };
        commands.entity(row).insert(arrive);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_title_and_notice(
    view: Res<TimelineView>,
    mut title: Single<&mut Text, (With<TitleText>, Without<NoticeText>)>,
    mut notice: Single<&mut Text, (With<NoticeText>, Without<TitleText>)>,
) {
    if !view.is_changed() {
        return;
    }
    heading(&view).clone_into(&mut title.0);
    notice.0 = view.notice.clone().unwrap_or_default();
}

/// The open room's initial in its colour. Keyed by the room's name: the view model carries
/// no id, and the name is what the reader sees.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_room_avatar(
    view: Res<TimelineView>,
    rooms: Res<RoomsState>,
    selection: Res<RoomSelection>,
    mut avatar: Single<&mut BackgroundColor, With<RoomAvatar>>,
    mut letter: Single<&mut Text, With<RoomInitial>>,
    mut picture: Single<&mut AvatarImage, With<RoomPicture>>,
) {
    if !view.is_changed() && !rooms.is_changed() && !selection.is_changed() {
        return;
    }
    let key = selection
        .room_id
        .as_deref()
        .and_then(|id| rooms.rooms.iter().find(|room| room.room_id == id))
        .and_then(|room| room.avatar.as_ref())
        .map(|media| media.key().to_owned())
        .unwrap_or_default();
    picture.set_if_neq(AvatarImage(key));
    avatar.0 = if view.title.is_empty() {
        Color::NONE
    } else {
        avatar_color(&view.title)
    };
    letter.0 = initial(&view.title);
}

type Note = Or<(
    With<NoticeText>,
    With<SendNoticeText>,
    With<TypingText>,
    With<DiagnosticsText>,
)>;

/// A note with nothing to say takes no room, so the composer sits at the foot of the card.
fn collapse_empty_notes(mut notes: Query<(&Text, &mut Node), (Note, Changed<Text>)>) {
    for (text, mut node) in &mut notes {
        let wanted = if text.0.is_empty() {
            Display::None
        } else {
            Display::Flex
        };
        if node.display != wanted {
            node.display = wanted;
        }
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_send_notice(
    outgoing: Res<OutgoingState>,
    files: Res<FileNotice>,
    mut notice: Single<(&mut Text, &mut TextColor), With<SendNoticeText>>,
) {
    let (text, color) = &mut *notice;
    let mut wanted = composer_notice(&outgoing);
    let problem = if wanted.is_empty() {
        wanted.clone_from(&files.text);
        files.failed
    } else {
        true
    };
    if text.0 != wanted {
        text.0 = wanted;
    }
    let tone = if problem { ERROR_COLOR } else { MUTED_TEXT };
    if color.0 != tone {
        color.0 = tone;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_typing(typing: Res<TypingState>, mut text: Single<&mut Text, With<TypingText>>) {
    let wanted = typing_line(&typing.others).unwrap_or_default();
    if text.0 != wanted {
        text.0 = wanted;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_diagnostics_status(
    status: Option<Res<SaveDiagnosticsStatus>>,
    mut text: Single<&mut Text, With<DiagnosticsText>>,
) {
    let wanted = status.map_or_else(String::new, |status| diagnostics_text(&status));
    if text.0 != wanted {
        text.0 = wanted;
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn show_only_with_a_room(
    auth: Res<AuthState>,
    open: Res<RoomOpenState>,
    placed: Option<Res<PlacedChat>>,
    mut quads: Query<&mut Visibility, (With<TimelineQuad>, With<PanelQuad>)>,
) {
    // A watch party can fold the chat away.
    let room_for_it = placed.is_none_or(|placed| placed.0.chat_shown);
    let shown = matches!(*auth, AuthState::SignedIn(_))
        && !matches!(*open, RoomOpenState::Idle)
        && room_for_it;
    let wanted = if shown {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    for mut visibility in &mut quads {
        if *visibility != wanted {
            *visibility = wanted;
        }
    }
}
