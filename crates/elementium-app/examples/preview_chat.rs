//! The signed-in screens over the client fake, for looking at the chat's look without a
//! homeserver: signs in, opens the first room and stays there.
//!
//! `cargo run -p elementium-app --example preview_chat --features fake`
//!
//! With `PREVIEW_CALL=1` it also shows a held call with peers, one sharing a screen not yet
//! watched and one whose watched share plays quieter, for the call view's look. With
//! `PREVIEW_CREATE_ROOM=1` it opens the create-room dialog with a name typed in. With
//! `PREVIEW_THREAD=1` it opens the room's thread. With `PREVIEW_REPLY=1` it starts a reply
//! to one message, so the composer shows its "Replying to" pill. With `PREVIEW_EDIT=1` it starts
//! editing one message, so the composer holds its text under an "Editing" pill. With
//! `PREVIEW_DELETE=1` it asks to delete one message, so the delete card shows. With
//! `PREVIEW_EMOJI=1` it opens the emoji picker on one message. With `PREVIEW_SETTINGS=calls` it
//! opens the settings screen on that page. With
//! `PREVIEW_MEDIA=1` the room ends with a picture and a file; adding `PREVIEW_SAVE=1` saves the
//! file to Downloads, so the composer shows the saved notice; adding `PREVIEW_VIEWER=1` opens the
//! picture in the image viewer. With `PREVIEW_ATTACH=1` it sends
//! a picture as if picked in the file chooser. With `PREVIEW_TYPING=1` two people are typing
//! in the room. With
//! `PREVIEW_CALL=1 PREVIEW_SHARE=1` the call also carries our own share of a tab's audio,
//! followed. With `PREVIEW_CALL=1 PREVIEW_CALL_PEOPLE=6` six more people with no camera join, for
//! a big call's layout; adding `PREVIEW_CALL_CAMERAS=10` turns ten of their cameras on. With
//! `PREVIEW_CALL=1 PREVIEW_WATCH=1` alex's share is on the stage, for the watch party; adding
//! `PREVIEW_CARDS=1` has people chat from 40 seconds in, so the folded chat shows cards. With `PREVIEW_MANY_ROOMS=1` the space holds more rooms than its list can show.
//! With `PREVIEW_NOTICES=1` the room ends with room notices and a call notice.
//! `PREVIEW_WINDOW=1920x1080` sizes the window, for screenshots; `PREVIEW_SCREENSHOT=out.png`
//! saves one once the room has shown, then quits. With `PREVIEW_CALL=1`,
//! `PREVIEW_LIVE_VIDEO=30` keeps the camera tile playing at 30 frames a second.

use std::sync::Arc;

use bevy::prelude::*;
use elementium_app::call::CallStatus;
use elementium_app::call::controls::{CallControlRequest, ControlsStatus};
use elementium_app::call::members::{CallMembers, Speaking};
use elementium_app::call::mic_muted::MicMuted;
use elementium_app::call::remote::{RemoteMedia, RemotePlayback};
use elementium_app::call::state::CallState;
use elementium_app::call::tiles::{TileRoster, TileTrack};
use elementium_app::client_bridge::{
    AuthState, ClientHandle, OpenRoomRequested, OpenThreadRequested, RoomOpenState, RoomsState,
    SendFileRequested, SignInRequested,
};
use elementium_app::client_port::{FakePort, Password, PasswordSignIn};
use elementium_app::share::indicator::{AudioIndicator, ShareIndicator, VideoIndicator};
use elementium_app::ui::create_room::{CreateRoomField, OpenCreateRoomRequested};
use elementium_app::ui::delete::DeleteRequested;
use elementium_app::ui::edit::EditRequested;
use elementium_app::ui::emoji_picker::OpenEmojiPickerRequested;
use elementium_app::ui::files::SaveFileRequested;
use elementium_app::ui::focus::OpenPanels;
use elementium_app::ui::image_viewer::OpenImageRequested;
use elementium_app::ui::reply::ReplyRequested;
use elementium_app::ui::room_list::RoomSelection;
use elementium_app::ui::room_list::rail::{RailEntry, RailSelection};
use elementium_app::ui::timeline::{Attachment, TimelineView};
use elementium_app::{assembly, platform};
use elementium_client::fake::FakeClient;
use elementium_client::{
    Decryption, EventItem, EventRef, ItemBody, ItemContent, Media, Membership, QuotedEvent,
    Reaction, ReplyQuote, RoomMember, RoomSummary, SendState, Sender, TimelineItem, UnreadCounts,
};
use elementium_platform::AudioScope;
use elementium_platform::call_media::{FrameSlot, ParticipantId, TrackId, TrackKind};
use elementium_types::VideoFrame;

const USER: &str = "@preview:example.org";
const PASSWORD: &str = "preview";

/// A minute apart, from a fixed start, so the preview looks the same every run.
const START_MS: u64 = 1_700_000_000_000;
const MINUTE_MS: u64 = 60_000;

fn room(id: &str, name: &str, unread: u64) -> RoomSummary {
    RoomSummary {
        call: Vec::new(),
        avatar: None,
        room_id: id.to_owned(),
        display_name: name.to_owned(),
        encrypted: true,
        unread: UnreadCounts {
            messages: 0,
            notifications: unread,
            highlights: 0,
        },
        membership: Membership::Joined,
        kind: elementium_client::RoomKind::Room,
    }
}

fn with_kind(summary: RoomSummary, kind: elementium_client::RoomKind) -> RoomSummary {
    RoomSummary { kind, ..summary }
}

/// The pictures some preview rooms carry, as `(mxc, base colour)`.
const AVATARS: [(&str, [u8; 3]); 3] = [
    ("mxc://example.org/space-avatar", [120, 90, 255]),
    ("mxc://example.org/design-avatar", [255, 140, 60]),
    ("mxc://example.org/sam-avatar", [40, 190, 150]),
];

fn with_avatar(summary: RoomSummary, mxc: &str) -> RoomSummary {
    RoomSummary {
        avatar: Some(elementium_client::Media::plain(mxc)),
        ..summary
    }
}

/// A square picture of soft rings in `colour`, so a picture is easy to tell from an initial.
fn avatar_bytes(colour: [u8; 3]) -> Vec<u8> {
    let image = image::RgbaImage::from_fn(128, 128, |x, y| {
        let (dx, dy) = (x.abs_diff(64), y.abs_diff(64));
        let ring = (dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)) / 96) % 2;
        let [r, g, b] = colour.map(|c| {
            if ring == 0 {
                c
            } else {
                (c / 2).saturating_add(40)
            }
        });
        image::Rgba([r, g, b, 255])
    });
    let mut bytes = Vec::new();
    if let Err(error) = image.write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    ) {
        tracing::warn!(%error, "preview avatar not encoded");
    }
    bytes
}

/// The space the preview opens on: it holds the first three rooms.
const SPACE: &str = "!photon:example.org";

fn message(index: u64, from: &str, body: &str) -> TimelineItem {
    TimelineItem {
        id: index.to_string(),
        body: ItemBody::Event(Box::new(EventItem {
            event_ref: EventRef::Remote {
                event_id: format!("$preview{index}"),
            },
            sender: Sender {
                // Grace has a picture; the others keep their initials.
                avatar: (from == "Grace").then(|| elementium_client::Media::plain(AVATARS[2].0)),
                user_id: format!("@{}:example.org", from.to_lowercase()),
                display_name: Some(from.to_owned()),
            },
            timestamp_ms: START_MS.saturating_add(index.saturating_mul(MINUTE_MS)),
            content: ItemContent::Text {
                body: body.to_owned(),
            },
            decryption: Decryption::Plain,
            send_state: Some(SendState::Sent),
            thread_root: None,
            thread_replies: 0,
            in_reply_to: None,
            reactions: Vec::new(),
            edited: false,
            highlighted: false,
        })),
    }
}

/// The message that starts the room's thread, and its replies.
const THREAD_ROOT: u64 = 5;
const THREAD_REPLIES: [(&str, &str); 2] = [
    ("Linus", "I can do three, I'll bring the headset."),
    ("Ada", "Three works. I'll share my screen."),
];

/// A reply in the room, and the message it answers.
const REPLY: u64 = 7;
const REPLIED_TO: u64 = 4;

/// The message that carries reactions, one of them this account's.
const REACTED: u64 = 4;

/// A message shown as edited, and the one `PREVIEW_EDIT` starts editing.
const EDITED: u64 = 6;
const BEING_EDITED: u64 = 2;

fn reactions() -> Vec<Reaction> {
    [
        ("🎉", 3, true),
        ("👍", 2, false),
        ("😂", 1, false),
        ("❤️", 1, false),
    ]
    .into_iter()
    .map(|(key, count, mine)| Reaction {
        key: key.to_owned(),
        count,
        mine,
    })
    .collect()
}

fn quote_of(index: u64) -> ReplyQuote {
    let quoted = conversation_line(index);
    ReplyQuote {
        event_id: format!("$preview{index}"),
        quoted: quoted.map(|(from, body)| QuotedEvent {
            sender: Sender {
                avatar: None,
                user_id: format!("@{}:example.org", from.to_lowercase()),
                display_name: Some(from.to_owned()),
            },
            content: ItemContent::Text {
                body: body.to_owned(),
            },
        }),
    }
}

/// Who said the room's message at `index`, and what.
fn conversation_line(index: u64) -> Option<(&'static str, &'static str)> {
    (index == REPLIED_TO).then_some((
        "Linus",
        "Screen sharing with audio worked first time for me, which is a pleasant surprise \
         after last week.",
    ))
}

fn in_thread(mut item: TimelineItem) -> TimelineItem {
    if let ItemBody::Event(event) = &mut item.body {
        event.thread_root = Some(format!("$preview{THREAD_ROOT}"));
    }
    item
}

fn conversation() -> Vec<TimelineItem> {
    let day = TimelineItem {
        id: "day".to_owned(),
        body: ItemBody::DateDivider {
            timestamp_ms: START_MS,
        },
    };
    let messages = [
        ("Ada", "Morning! Is the new build up yet?"),
        ("Grace", "Yes, it went out an hour ago."),
        ("Ada", "Nice. The panels look much better with the glass."),
        (
            "Linus",
            "Screen sharing with audio worked first time for me, which is a pleasant surprise \
             after last week.",
        ),
        ("Grace", "Shall we try a call later?"),
        ("Ada", "Sounds good, after lunch."),
        ("Grace", "Same here, mine came through clean."),
    ]
    .into_iter()
    .zip(1_u64..)
    .map(|((from, body), index)| {
        let mut item = message(index, from, body);
        if let ItemBody::Event(event) = &mut item.body {
            if index == THREAD_ROOT {
                event.thread_replies = u32::try_from(THREAD_REPLIES.len()).unwrap_or(u32::MAX);
            }
            if index == REPLY {
                event.in_reply_to = Some(quote_of(REPLIED_TO));
            }
            if index == REACTED {
                event.reactions = reactions();
            }
            event.edited = index == EDITED;
        }
        item
    });
    let replies = THREAD_REPLIES
        .into_iter()
        .zip(20_u64..)
        .map(|((from, body), index)| in_thread(message(index, from, body)));
    std::iter::once(day)
        .chain(messages)
        .chain(replies)
        .chain(media_messages())
        .chain(notices())
        .collect()
}

/// What `PREVIEW_NOTICES` adds: a folded run of room changes, a short run shown line by line,
/// and a call notice sent twice (as Element Call sends it), shown once with Join.
fn notices() -> Vec<TimelineItem> {
    use elementium_client::{CallIntent, MemberChange, RoomChange};
    if std::env::var_os("PREVIEW_NOTICES").is_none() {
        return Vec::new();
    }
    let with = |index: u64, from: &str, content: ItemContent| {
        let mut item = message(index, from, "");
        if let ItemBody::Event(event) = &mut item.body {
            event.content = content;
        }
        item
    };
    let member = |index, from: &str, change| {
        with(
            index,
            from,
            ItemContent::Member {
                user_id: format!("@{}:example.org", from.to_lowercase()),
                name: Some(from.to_owned()),
                change,
            },
        )
    };
    let room = |index, from: &str, change| with(index, from, ItemContent::Room { change });
    vec![
        room(
            30,
            "Grace",
            RoomChange::Topic(Some("Builds and calls".to_owned())),
        ),
        room(31, "Grace", RoomChange::PowerLevels),
        room(32, "Grace", RoomChange::PowerLevels),
        member(33, "Linus", MemberChange::Joined),
        message(34, "Ada", "Calling now, hop on when you can."),
        member(35, "Margaret", MemberChange::Joined),
        with(
            36,
            "Ada",
            ItemContent::CallNotice {
                intent: CallIntent::Video,
            },
        ),
        with(
            36,
            "Ada",
            ItemContent::CallNotice {
                intent: CallIntent::Unspecified,
            },
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(at, mut item)| {
        item.id = format!("notice{at}");
        item
    })
    .collect()
}

/// The picture `PREVIEW_MEDIA` shows, drawn here so the preview carries no real media.
const PICTURE: &str = "mxc://example.org/preview-picture";

/// The file `PREVIEW_MEDIA` shows.
const FILE: &str = "mxc://example.org/preview-file";

fn media_messages() -> Vec<TimelineItem> {
    if std::env::var_os("PREVIEW_MEDIA").is_none() {
        return Vec::new();
    }
    let mut picture = message(8, "Grace", "");
    let mut file = message(9, "Grace", "");
    for (item, content) in [
        (
            &mut picture,
            ItemContent::Image {
                body: "gradient.png".to_owned(),
                media: Media::plain(PICTURE),
                width: Some(640),
                height: Some(400),
            },
        ),
        (
            &mut file,
            ItemContent::File {
                name: "build-notes.pdf".to_owned(),
                size: Some(2_400_000),
                media: Media::plain(FILE),
            },
        ),
    ] {
        if let ItemBody::Event(event) = &mut item.body {
            event.content = content;
        }
    }
    vec![picture, file]
}

/// A blue-to-violet gradient as PNG bytes.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "x and y are below 640, so no step overflows"
)]
fn picture_bytes() -> Vec<u8> {
    // With `PREVIEW_VIEWER`, a grid over the gradient, so a zoom in the viewer shows.
    let grid = std::env::var_os("PREVIEW_VIEWER").is_some();
    let image = image::RgbaImage::from_fn(640, 400, |x, y| {
        if grid && (x % 40 == 0 || y % 40 == 0) {
            return image::Rgba([235, 238, 245, 255]);
        }
        let across = u8::try_from(x * 255 / 640).unwrap_or(u8::MAX);
        let down = u8::try_from(y * 255 / 400).unwrap_or(u8::MAX);
        image::Rgba([across / 2 + 60, 90, 255 - down / 2, 255])
    });
    let mut bytes = Vec::new();
    if let Err(error) = image.write_to(
        &mut std::io::Cursor::new(&mut bytes),
        image::ImageFormat::Png,
    ) {
        tracing::warn!(%error, "preview picture not encoded");
    }
    bytes
}

/// The extra rooms `PREVIEW_MANY_ROOMS` puts in the space, more than the list has room for.
const MANY_ROOMS: [&str; 10] = [
    "Gaming",
    "Art",
    "Hermes",
    "Music",
    "Videos",
    "Food",
    "Watching Stuff",
    "Funny",
    "Advocacy",
    "Last room",
];

fn many_room_id(name: &str) -> String {
    format!("!{}:example.org", name.to_lowercase().replace(' ', "-"))
}

fn client() -> FakeClient {
    let many = std::env::var_os("PREVIEW_MANY_ROOMS").is_some();
    let extra: &[&str] = if many { &MANY_ROOMS } else { &[] };
    let mut children = vec![
        "!general:example.org".to_owned(),
        "!design:example.org".to_owned(),
        "!releases:example.org".to_owned(),
        "!calls:example.org".to_owned(),
    ];
    children.extend(extra.iter().map(|name| many_room_id(name)));
    let client = extra.iter().fold(FakeClient::new(), |client, name| {
        client.with_room(room(&many_room_id(name), name, 0), vec![])
    });
    client
        .with_account(USER, PASSWORD)
        .with_room(room("!general:example.org", "General", 0), conversation())
        .with_members("!general:example.org", general_members())
        .with_room(
            with_avatar(room("!design:example.org", "Design", 4), AVATARS[1].0),
            vec![],
        )
        .with_room(room("!releases:example.org", "Releases", 0), vec![])
        .with_room(room("!random:example.org", "Random", 12), vec![])
        .with_room(
            RoomSummary {
                call: vec![
                    elementium_client::CallMember {
                        user_id: "@grace:example.org".to_owned(),
                        display_name: Some("Grace".to_owned()),
                        avatar: Some(elementium_client::Media::plain(AVATARS[2].0)),
                    },
                    elementium_client::CallMember {
                        user_id: "@linus:example.org".to_owned(),
                        display_name: Some("Linus".to_owned()),
                        avatar: None,
                    },
                ],
                ..room("!calls:example.org", "Call testing", 0)
            },
            vec![],
        )
        .with_room(
            with_kind(
                with_avatar(room(SPACE, "Photon", 0), AVATARS[0].0),
                elementium_client::RoomKind::Space { children },
            ),
            vec![],
        )
        .with_room(
            with_kind(
                with_avatar(room("!sam:example.org", "Sam", 2), AVATARS[2].0),
                elementium_client::RoomKind::Direct,
            ),
            vec![],
        )
        .with_room(
            with_kind(
                room("!robin:example.org", "Robin", 0),
                elementium_client::RoomKind::Direct,
            ),
            vec![],
        )
}

/// Who is in General, for the `@` mention list.
fn general_members() -> Vec<RoomMember> {
    [
        (USER, Some("Preview")),
        ("@ada:example.org", Some("Ada")),
        ("@grace:example.org", Some("Grace")),
        ("@linus:example.org", Some("Linus")),
        ("@robin:example.org", Some("Robin")),
        ("@alexandra:example.org", Some("Alexandra Hale")),
        ("@quiet:example.org", None),
    ]
    .into_iter()
    .map(|(user_id, name)| RoomMember {
        user_id: user_id.to_owned(),
        display_name: name.map(ToOwned::to_owned),
        // Grace has a picture, as in the timeline; the others keep their initials.
        avatar: (user_id == "@grace:example.org").then(|| AVATARS[2].0.to_owned()),
    })
    .collect()
}

/// Sizes the window from `PREVIEW_WINDOW` ("1920x1080"), for screenshots at a known size.
fn size_window(mut windows: Query<&mut Window, With<bevy::window::PrimaryWindow>>) {
    let Some(size) = std::env::var("PREVIEW_WINDOW").ok() else {
        return;
    };
    let Some((width, height)) = size
        .split_once('x')
        .and_then(|(w, h)| w.parse::<u32>().ok().zip(h.parse::<u32>().ok()))
    else {
        return;
    };
    for mut window in &mut windows {
        window.resolution.set_physical_resolution(width, height);
    }
}

/// For `PREVIEW_NOTICES`: two people are in the open room's call, so its notice offers Join.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn people_in_the_call(
    room: Res<RoomOpenState>,
    mut presence: ResMut<elementium_app::call::presence::CallPresence>,
) {
    let RoomOpenState::Open(open) = &*room else {
        return;
    };
    if presence.room_id.as_deref() != Some(open.room_id.as_str()) {
        presence.room_id = Some(open.room_id.clone());
        presence.people = 2;
    }
}

/// For `PREVIEW_SCREENSHOT=path.png`: once the room has shown for a while, saves the window
/// to that path, then quits.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn take_a_screenshot(
    mut commands: Commands,
    view: Res<TimelineView>,
    mut frames: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    use bevy::render::view::screenshot::{Screenshot, save_to_disk};
    if view.rows.is_empty() {
        return;
    }
    *frames = frames.saturating_add(1);
    if *frames == 120 {
        let path = std::env::var("PREVIEW_SCREENSHOT").unwrap_or_default();
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(path));
    }
    if *frames == 180 {
        exit.write(AppExit::Success);
    }
}

fn sign_in(mut requests: MessageWriter<SignInRequested>) {
    requests.write(SignInRequested(PasswordSignIn {
        homeserver: "https://example.org".to_owned(),
        username: USER.to_owned(),
        password: Password::new(PASSWORD.to_owned()),
    }));
}

/// Show the space, then select and open its first room once the list arrives.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_first_room(
    auth: Res<AuthState>,
    rooms: Res<RoomsState>,
    mut opened: Local<bool>,
    mut selection: ResMut<RoomSelection>,
    mut rail: ResMut<RailSelection>,
    mut requests: MessageWriter<OpenRoomRequested>,
) {
    if *opened || !matches!(*auth, AuthState::SignedIn(_)) {
        return;
    }
    let Some(first) = rooms.rooms.first() else {
        return;
    };
    rail.entry = RailEntry::Space(SPACE.to_owned());
    selection.room_id = Some(first.room_id.clone());
    requests.write(OpenRoomRequested {
        room_id: first.room_id.clone(),
    });
    *opened = true;
}

/// Opens the create-room dialog once a room is open, with a name typed in.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_create_room(
    rooms: Res<RoomsState>,
    panels: Res<OpenPanels>,
    mut asked: Local<bool>,
    mut done: Local<bool>,
    mut open: MessageWriter<OpenCreateRoomRequested>,
    mut fields: Query<(&CreateRoomField, &mut bevy::text::EditableText)>,
) {
    if *done || rooms.rooms.is_empty() {
        return;
    }
    if !*asked {
        open.write(OpenCreateRoomRequested);
        *asked = true;
        return;
    }
    if !panels.create_room {
        return;
    }
    for (field, mut text) in &mut fields {
        if *field == CreateRoomField::Name {
            text.queue_edit(bevy::text::TextEdit::Insert("Weekend plans".into()));
        }
    }
    *done = true;
}

/// Starts a reply once the message it answers is on screen.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn start_a_reply(
    view: Res<TimelineView>,
    mut asked: Local<bool>,
    mut requests: MessageWriter<ReplyRequested>,
) {
    let event_id = format!("$preview{REPLIED_TO}");
    if *asked
        || !view
            .rows
            .iter()
            .any(|row| row.event_id.as_ref() == Some(&event_id))
    {
        return;
    }
    requests.write(ReplyRequested { event_id });
    *asked = true;
}

/// Starts editing a message once it is on screen.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn start_an_edit(
    view: Res<TimelineView>,
    mut asked: Local<bool>,
    mut requests: MessageWriter<EditRequested>,
) {
    let event_id = format!("$preview{BEING_EDITED}");
    if *asked
        || !view
            .rows
            .iter()
            .any(|row| row.event_id.as_ref() == Some(&event_id))
    {
        return;
    }
    requests.write(EditRequested { event_id });
    *asked = true;
}

/// Asks to delete the message `PREVIEW_EDIT` would edit once it is on screen.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn ask_to_delete(
    view: Res<TimelineView>,
    mut asked: Local<bool>,
    mut requests: MessageWriter<DeleteRequested>,
) {
    let event_id = format!("$preview{BEING_EDITED}");
    if *asked
        || !view
            .rows
            .iter()
            .any(|row| row.event_id.as_ref() == Some(&event_id) && row.deletable)
    {
        return;
    }
    requests.write(DeleteRequested { event_id });
    *asked = true;
}

/// Opens the emoji picker on the message `PREVIEW_EDIT` would edit once it is on screen.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_the_picker(
    view: Res<TimelineView>,
    mut asked: Local<bool>,
    mut requests: MessageWriter<OpenEmojiPickerRequested>,
) {
    let event_id = format!("$preview{BEING_EDITED}");
    if *asked
        || !view
            .rows
            .iter()
            .any(|row| row.event_id.as_ref() == Some(&event_id))
    {
        return;
    }
    requests.write(OpenEmojiPickerRequested { event_id });
    *asked = true;
}

/// Opens the settings screen on the page `PREVIEW_SETTINGS` names ("calls", say) once the room
/// is on screen.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_the_settings(
    view: Res<TimelineView>,
    pages: Res<elementium_app::settings::SettingsPages>,
    mut screen: ResMut<elementium_app::ui::settings::SettingsScreen>,
    mut asked: Local<bool>,
    mut requests: MessageWriter<elementium_app::ui::settings::OpenSettingsRequested>,
) {
    if *asked || view.rows.is_empty() {
        return;
    }
    let wanted = std::env::var("PREVIEW_SETTINGS").unwrap_or_default();
    screen.page = pages.position(&wanted).unwrap_or_default();
    requests.write(elementium_app::ui::settings::OpenSettingsRequested);
    *asked = true;
}

/// Opens the picture `PREVIEW_MEDIA` shows in the image viewer once it is on screen.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn view_the_picture(
    view: Res<TimelineView>,
    mut asked: Local<bool>,
    mut requests: MessageWriter<OpenImageRequested>,
) {
    if *asked
        || !view.rows.iter().any(|row| {
            matches!(&row.attachment, Some(Attachment::Image { media, .. }) if media.key() == PICTURE)
        })
    {
        return;
    }
    requests.write(OpenImageRequested {
        key: PICTURE.to_owned(),
    });
    *asked = true;
}

/// Saves the file `PREVIEW_MEDIA` shows once it is on screen.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn save_the_file(
    view: Res<TimelineView>,
    mut asked: Local<bool>,
    mut requests: MessageWriter<SaveFileRequested>,
) {
    if *asked {
        return;
    }
    let Some((name, media)) = view.rows.iter().find_map(|row| match &row.attachment {
        Some(Attachment::File { name, media, .. }) => Some((name.clone(), media.clone())),
        _ => None,
    }) else {
        return;
    };
    requests.write(SaveFileRequested {
        media,
        name,
        open: false,
    });
    *asked = true;
}

/// Where the fake client keeps the picture `PREVIEW_ATTACH` sends.
const ATTACHED_PICTURE: &str = "mxc://fake.local/sent-gradient.png";

/// Sends a picture to the room once its timeline is on screen, as the file chooser would.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn attach_a_picture(
    room: Res<RoomOpenState>,
    view: Res<TimelineView>,
    mut sent: Local<bool>,
    mut requests: MessageWriter<SendFileRequested>,
) {
    let RoomOpenState::Open(room) = &*room else {
        return;
    };
    if *sent || view.rows.is_empty() {
        return;
    }
    requests.write(SendFileRequested {
        room_id: room.room_id.clone(),
        thread_root: None,
        filename: "gradient.png".to_owned(),
        bytes: picture_bytes(),
    });
    *sent = true;
}

/// Opens the room's thread once the room is open.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn open_the_thread(
    room: Res<RoomOpenState>,
    mut opened: Local<bool>,
    mut requests: MessageWriter<OpenThreadRequested>,
) {
    let RoomOpenState::Open(room) = &*room else {
        return;
    };
    if *opened {
        return;
    }
    requests.write(OpenThreadRequested {
        room_id: room.room_id.clone(),
        root: format!("$preview{THREAD_ROOT}"),
    });
    *opened = true;
}

/// Shows a held call in the open room, without a media backend, once it is open.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn fake_call(
    selection: Res<RoomSelection>,
    mut shown: Local<bool>,
    mut call: ResMut<CallStatus>,
    mut controls: ResMut<ControlsStatus>,
    mut members: ResMut<CallMembers>,
    mut speaking: ResMut<Speaking>,
    mut mic_muted: ResMut<MicMuted>,
    mut roster: ResMut<TileRoster>,
    mut remote: ResMut<RemoteMedia>,
) {
    let Some(room_id) = selection.room_id.clone() else {
        return;
    };
    if *shown {
        return;
    }
    let participant = |user: &str| ParticipantId {
        user_id: user.to_owned(),
        device_id: "PREVIEW".to_owned(),
    };
    *call = CallStatus {
        room_id: Some(room_id),
        state: CallState::Connected,
        participants: 2,
    };
    controls.microphone_live = true;
    if std::env::var_os("PREVIEW_SHARE").is_some() {
        share_a_tab(&mut controls);
    }
    let mut others = vec![
        participant("@alex:example.org"),
        participant("@sam:example.org"),
    ];
    others.extend(more_people().iter().map(|user| participant(user)));
    *members = CallMembers {
        own: Some(participant(USER)),
        others,
    };
    *speaking = Speaking::new(vec![participant("@alex:example.org")]);
    // sam, and every third extra person, have their microphone off.
    let mut muted = vec!["@sam:example.org".to_owned()];
    muted.extend(more_people().into_iter().step_by(3));
    *mic_muted = MicMuted::new(muted);
    let mut playback = RemotePlayback::default();
    playback.set_volume("@alex:example.org", 150);
    playback.set_watching("@alex:example.org", true);
    playback.set_share_volume("@alex:example.org", 75);
    *remote = RemoteMedia::new(
        vec![
            "@alex:example.org".to_owned(),
            "@sam:example.org".to_owned(),
        ],
        &playback,
    );
    let slot = FrameSlot::default();
    slot.put(camera_frame());
    // `PREVIEW_LIVE_VIDEO=<fps>` keeps the camera tile playing, as a live call does, for
    // measuring what each video frame costs the rest of the app.
    if let Some(fps) = std::env::var("PREVIEW_LIVE_VIDEO")
        .ok()
        .and_then(|fps| fps.parse::<u32>().ok())
        .filter(|fps| *fps > 0)
    {
        let live = slot.clone();
        std::thread::spawn(move || {
            let frame = camera_frame();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1).checked_div(fps).unwrap_or_default());
                live.put(frame.clone());
            }
        });
    }
    let mut tracks = vec![TileTrack {
        track_id: TrackId("preview-camera".to_owned()),
        kind: TrackKind::Camera,
        participant: Some(participant("@alex:example.org")),
        slot,
    }];
    // `PREVIEW_WATCH` puts the share being watched on the stage: a watch party.
    if std::env::var_os("PREVIEW_WATCH").is_some() {
        let slot = FrameSlot::default();
        slot.put(game_frame());
        tracks.push(TileTrack {
            track_id: TrackId("preview-screen".to_owned()),
            kind: TrackKind::Screen,
            participant: Some(participant("@alex:example.org")),
            slot,
        });
    }
    // `PREVIEW_CALL_CAMERAS` of the extra people have their camera on.
    let cameras = std::env::var("PREVIEW_CALL_CAMERAS")
        .ok()
        .and_then(|count| count.parse::<usize>().ok())
        .unwrap_or(0);
    for user in more_people().iter().take(cameras) {
        let slot = FrameSlot::default();
        slot.put(camera_frame());
        tracks.push(TileTrack {
            track_id: TrackId(format!("preview-camera-{user}")),
            kind: TrackKind::Camera,
            participant: Some(participant(user)),
            slot,
        });
    }
    roster.set(tracks);
    *shown = true;
}

/// Watching or no longer watching alex's share, as a call would, so the watch buttons and
/// Escape can be tried without one.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn watch_or_stop(
    mut requests: MessageReader<CallControlRequest>,
    mut roster: ResMut<TileRoster>,
    mut remote: ResMut<RemoteMedia>,
) {
    for request in requests.read() {
        let CallControlRequest::WatchShare { user_id, watched } = request else {
            continue;
        };
        remote.watching.retain(|user| user != user_id);
        let mut tracks: Vec<TileTrack> = roster
            .tracks()
            .iter()
            .filter(|track| {
                track.kind != TrackKind::Screen
                    || track.participant.as_ref().map(|who| &who.user_id) != Some(user_id)
            })
            .cloned()
            .collect();
        if *watched {
            remote.watching.push(user_id.clone());
            remote.watching.sort();
            let slot = FrameSlot::default();
            slot.put(game_frame());
            tracks.push(TileTrack {
                track_id: TrackId("preview-screen".to_owned()),
                kind: TrackKind::Screen,
                participant: Some(ParticipantId {
                    user_id: user_id.clone(),
                    device_id: "PREVIEW".to_owned(),
                }),
                slot,
            });
        }
        roster.set(tracks);
    }
}

/// `PREVIEW_CALL_PEOPLE` more people with no camera in the call, for a big call's layout.
fn more_people() -> Vec<String> {
    const NAMES: [&str; 12] = [
        "robin", "jules", "kit", "noor", "ash", "mika", "rowan", "sasha", "eli", "tam", "remy",
        "lou",
    ];
    let count = std::env::var("PREVIEW_CALL_PEOPLE")
        .ok()
        .and_then(|count| count.parse::<usize>().ok())
        .unwrap_or(0);
    (0..count)
        .map(|n| {
            let name = NAMES
                .get(n.checked_rem(NAMES.len()).unwrap_or(0))
                .copied()
                .unwrap_or("guest");
            match n.checked_div(NAMES.len()).unwrap_or(0) {
                0 => format!("@{name}:example.org"),
                round => format!("@{name}{round}:example.org"),
            }
        })
        .collect()
}

/// Our own share of a browser tab's audio, followed, so the bar shows every button it can.
fn share_a_tab(controls: &mut ControlsStatus) {
    let tab = |name: &str, stream: &str| AudioScope::Application {
        name: name.to_owned(),
        stream: Some(stream.to_owned()),
    };
    controls.screen_live = true;
    controls.screen_indicator = Some(ShareIndicator {
        video: VideoIndicator::Window {
            title: "Browser".to_owned(),
        },
        audio: AudioIndicator::Application {
            name: "Tab two".to_owned(),
            stream: Some("12".to_owned()),
        },
    });
    controls.screen_audio_choices = vec![
        AudioScope::NoAudio,
        tab("Tab one", "11"),
        tab("Tab two", "12"),
    ];
    controls.follow_active_tab = true;
}

/// The messages `PREVIEW_CARDS` has people send while the share is watched.
const WATCH_CHAT: [(&str, &str); 4] = [
    ("Robin", "that jump was clean"),
    ("Ada", "no way you made that \u{1f602}"),
    ("Grace", "ok ok one more run then we swap"),
    ("Linus", "who has the snacks"),
];

/// Has people send [`WATCH_CHAT`] in the open room, one a second from 40 seconds in: the
/// watch party shows them as cards. Frames come from input, so move the mouse to see them.
fn chat_while_watching(
    mut view: ResMut<TimelineView>,
    mut started: Local<Option<std::time::Instant>>,
    mut sent: Local<usize>,
) {
    let start = *started.get_or_insert_with(std::time::Instant::now);
    let due = start
        .elapsed()
        .as_secs()
        .saturating_sub(40)
        .try_into()
        .unwrap_or(usize::MAX)
        .min(WATCH_CHAT.len());
    if view.rows.is_empty() || *sent >= due {
        return;
    }
    let Some((sender, body)) = WATCH_CHAT.get(*sent) else {
        return;
    };
    view.rows.push(elementium_app::ui::timeline::TimelineRow {
        id: format!("preview-watch-chat-{}", *sent),
        sender: (*sender).to_owned(),
        time: "22:31".to_owned(),
        body: (*body).to_owned(),
        ..default()
    });
    *sent = sent.saturating_add(1);
}

/// A shared game for `PREVIEW_WATCH`: a sky over green hills with a sun, at 16:9.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::as_conversions,
    clippy::many_single_char_names,
    reason = "a fixed small picture, every value in range"
)]
fn game_frame() -> VideoFrame {
    const WIDTH: u32 = 960;
    const HEIGHT: u32 = 540;
    let mut data = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let (u, v) = (x as f32 / WIDTH as f32, y as f32 / HEIGHT as f32);
            let hill = 0.06f32.mul_add((u * 7.0).sin(), 0.55);
            let sun = ((u - 0.72) * 1.78).hypot(v - 0.25) < 0.07;
            let [r, g, b] = if sun {
                [1.0, 0.85, 0.45]
            } else if v > hill {
                [0.12, 0.25f32.mul_add(1.0 - v, 0.30), 0.14]
            } else {
                [0.35f32.mul_add(v, 0.30), 0.30f32.mul_add(v, 0.50), 0.85]
            };
            data.extend([r, g, b].map(|c| (c * 255.0) as u8));
            data.push(255);
        }
    }
    VideoFrame {
        width: WIDTH,
        height: HEIGHT,
        data,
        timestamp_us: 0,
    }
}

/// A still that reads as a camera picture: a lit figure against a dim room.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::as_conversions,
    clippy::many_single_char_names,
    reason = "a fixed small picture, every value in range"
)]
fn camera_frame() -> VideoFrame {
    const WIDTH: u32 = 640;
    const HEIGHT: u32 = 360;
    let mut data = Vec::with_capacity((WIDTH * HEIGHT * 4) as usize);
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let (u, v) = (x as f32 / WIDTH as f32, y as f32 / HEIGHT as f32);
            let head = ((u - 0.5) * 1.78).hypot(v - 0.40) < 0.17;
            let shoulders = ((u - 0.5) * 1.78 / 2.2).hypot(v - 1.05) < 0.20;
            let [r, g, b] = if head {
                [0.80, 0.62, 0.52]
            } else if shoulders {
                [0.22, 0.36, 0.55]
            } else {
                [
                    0.18f32.mul_add(u, 0.16),
                    0.10f32.mul_add(v, 0.15),
                    0.12f32.mul_add(1.0 - u, 0.20),
                ]
            };
            data.extend([r, g, b].map(|c| (c * 255.0) as u8));
            data.push(255);
        }
    }
    VideoFrame {
        width: WIDTH,
        height: HEIGHT,
        data,
        timestamp_us: 0,
    }
}

fn main() -> AppExit {
    let logging = platform::init_logging();
    let mut app = App::new();
    app.add_plugins(platform::default_plugins(&logging));
    assembly::add_call_plugins(&mut app);
    let client = client();
    if std::env::var_os("PREVIEW_TYPING").is_some() {
        client.set_others_typing("!general:example.org", &["Sam", "Robin"]);
    }
    assembly::build(
        &mut app,
        ClientHandle::new(Arc::new(FakePort::new({
            client.set_media(PICTURE, picture_bytes());
            client.set_media(FILE, b"preview file".to_vec());
            for (mxc, colour) in AVATARS {
                client.set_media(mxc, avatar_bytes(colour));
            }
            client.set_media(ATTACHED_PICTURE, picture_bytes());
            client
        }))),
        logging.diagnostics(),
        logging.call_lines(),
    );
    app.add_systems(Startup, (sign_in, size_window))
        .add_systems(Update, open_first_room);
    if std::env::var_os("PREVIEW_CALL").is_some() {
        app.add_systems(Update, (fake_call.after(open_first_room), watch_or_stop));
    }
    if std::env::var_os("PREVIEW_CREATE_ROOM").is_some() {
        app.add_systems(Update, open_create_room.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_REPLY").is_some() {
        app.add_systems(Update, start_a_reply.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_EDIT").is_some() {
        app.add_systems(Update, start_an_edit.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_DELETE").is_some() {
        app.add_systems(Update, ask_to_delete.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_EMOJI").is_some() {
        app.add_systems(Update, open_the_picker.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_SETTINGS").is_some() {
        app.add_systems(Update, open_the_settings.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_VIEWER").is_some() {
        app.add_systems(Update, view_the_picture.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_SAVE").is_some() {
        app.add_systems(Update, save_the_file.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_ATTACH").is_some() {
        app.add_systems(Update, attach_a_picture.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_THREAD").is_some() {
        app.add_systems(Update, open_the_thread.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_CARDS").is_some() {
        app.add_systems(Update, chat_while_watching.after(open_first_room));
    }
    if std::env::var_os("PREVIEW_NOTICES").is_some() {
        app.add_systems(Update, people_in_the_call);
    }
    if std::env::var_os("PREVIEW_SCREENSHOT").is_some() {
        // Run with `PHOTON_REDRAW=continuous` so frames keep coming until the shot.
        app.add_systems(Update, take_a_screenshot);
    }
    let exit = app.run();
    drop(logging);
    exit
}
