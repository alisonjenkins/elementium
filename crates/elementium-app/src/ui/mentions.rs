//! Mention autocomplete: typing `@` in the composer offers the room's members.
//!
//! An `@` at the start of the text or after a space, followed by what is typed up to the caret,
//! is a [`MentionQuery`]. The first time a query opens in a room, the room's joined members
//! are read from the client; the list shows those whose name or user id matches, best first.
//! Up and Down move the highlight, Enter or Tab (or a click) picks, Escape closes it until the
//! next `@`. Picking replaces `@query` with the person's name and a space, and remembers whom
//! that name means ([`MentionDraft`]), so the sent message links the name and lists them in
//! `m.mentions`. A name the user edits afterwards no longer matches, and is sent as plain text.
//!
//! Nothing here runs per frame: the composer's text changing, a key, a pick or the members
//! arriving each drive one pass.

mod view;

use bevy::prelude::*;
use bevy::text::{EditableText, EditableTextSystems, FontCx, LayoutCx};
use elementium_client::{Media, Mention, RoomMember};

use crate::client_bridge::{AuthState, BridgeSet, ClientHandle, RoomOpenState};
use crate::redraw::NextFrame;
use crate::runtime::AsyncBridge;
use crate::ui::avatars::AvatarSystems;
use crate::ui::composer::ComposerInput;
use crate::ui::focus::{FocusSet, FocusStop, UiFocus};

pub use view::MentionsViewPlugin;

/// Rows the list shows at most.
pub const MAX_ROWS: usize = 8;

/// The longest query that still counts as one: past this, the `@` was not a mention.
const MAX_QUERY: usize = 64;

/// What is being typed after an `@`: the `@`'s byte index, the caret's, and the text between.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionQuery {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// A member the list can offer: whom, the name a pick inserts, and their picture.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Candidate {
    pub user_id: String,
    pub name: String,
    /// Their picture's `mxc://` URI, if they set one.
    pub avatar: Option<String>,
}

/// The autocomplete's state.
#[derive(Resource, Debug, Default)]
pub struct MentionPicker {
    /// The room whose members [`Self::members`] holds.
    pub room_id: Option<String>,
    /// Everyone who could be mentioned in that room, own account left out.
    pub members: Vec<Candidate>,
    /// A read of the members is under way for this room.
    loading: Option<String>,
    /// The `@` being typed, if any.
    pub query: Option<MentionQuery>,
    /// The members matching it, best first, at most [`MAX_ROWS`].
    pub results: Vec<Candidate>,
    /// The highlighted result.
    pub selected: usize,
    /// Escape closed the list for the `@` at this byte index.
    dismissed: Option<usize>,
    /// An arrow key moved the highlight this frame, so the caret it also moved goes back.
    keep_caret: bool,
}

impl MentionPicker {
    /// The list is on screen: an `@` is being typed, something matches, and Escape has not
    /// closed it.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.query
            .as_ref()
            .is_some_and(|query| self.dismissed != Some(query.start))
            && !self.results.is_empty()
    }

    /// The pictures of the people the open list shows, for the avatar cache to fetch.
    #[must_use]
    pub fn shown_avatars(&self) -> Vec<Media> {
        if !self.is_open() {
            return Vec::new();
        }
        self.results
            .iter()
            .filter_map(|candidate| candidate.avatar.as_deref())
            .map(Media::plain)
            .collect()
    }

    /// The highlighted member, while the list is open.
    #[must_use]
    pub fn highlighted(&self) -> Option<&Candidate> {
        self.is_open()
            .then(|| self.results.get(self.selected))
            .flatten()
    }

    fn refresh(&mut self) {
        let results = self
            .query
            .as_ref()
            .map(|query| matching(&self.members, &query.text))
            .unwrap_or_default();
        if results != self.results {
            self.results = results;
            self.selected = 0;
        }
    }

    /// Move the highlight by `by`, wrapping round either end.
    const fn step(&mut self, by: isize) {
        let len = self.results.len();
        let Some(shift) = by.unsigned_abs().checked_rem(len) else {
            return;
        };
        let from = self.selected.wrapping_add(len);
        let to = if by < 0 {
            from.wrapping_sub(shift)
        } else {
            from.wrapping_add(shift)
        };
        self.selected = match to.checked_rem(len) {
            Some(index) => index,
            None => 0,
        };
    }
}

/// Whom the names picked into the composer mean, until the text is sent or cleared.
#[derive(Resource, Debug, Default)]
pub struct MentionDraft {
    room_id: Option<String>,
    picked: Vec<Candidate>,
}

impl MentionDraft {
    /// The mentions in `body`: every place a picked name still appears whole, longest names
    /// first so "Alice Smith" wins over "Alice".
    #[must_use]
    pub fn mentions_in(&self, room_id: &str, body: &str) -> Vec<Mention> {
        if self.room_id.as_deref() != Some(room_id) {
            return Vec::new();
        }
        mentions_in(body, &self.picked)
    }

    /// The names picked so far, oldest first.
    #[must_use]
    pub fn picked(&self) -> &[Candidate] {
        &self.picked
    }
}

/// Every whole-word place one of `picked`'s names appears in `body`, not overlapping, in body
/// order. Longer names are placed first.
#[must_use]
pub fn mentions_in(body: &str, picked: &[Candidate]) -> Vec<Mention> {
    let mut names: Vec<&Candidate> = picked.iter().collect();
    names.sort_by_key(|candidate| std::cmp::Reverse(candidate.name.len()));
    names.dedup_by(|a, b| a.name == b.name);
    let mut found: Vec<Mention> = Vec::new();
    for candidate in names {
        if candidate.name.is_empty() {
            continue;
        }
        for (start, _) in body.match_indices(candidate.name.as_str()) {
            let end = start.saturating_add(candidate.name.len());
            let free = found
                .iter()
                .all(|taken| end <= taken.start || start >= taken.end);
            if free && word_edges(body, start, end) {
                found.push(Mention {
                    user_id: candidate.user_id.clone(),
                    start,
                    end,
                });
            }
        }
    }
    found.sort_by_key(|mention| mention.start);
    found
}

/// `body[start..end]` is not part of a longer word.
fn word_edges(body: &str, start: usize, end: usize) -> bool {
    let before = body
        .get(..start)
        .and_then(|head| head.chars().next_back())
        .is_none_or(|c| !c.is_alphanumeric());
    let after = body
        .get(end..)
        .and_then(|tail| tail.chars().next())
        .is_none_or(|c| !c.is_alphanumeric());
    before && after
}

/// The `@` being typed when the caret is at byte `caret` of `text`, if any: an `@` at the start
/// or after a space or opening bracket, with no space between it and the caret.
#[must_use]
pub fn mention_query(text: &str, caret: usize) -> Option<MentionQuery> {
    let head = text.get(..caret)?;
    let start = head.rfind('@')?;
    let typed = head.get(start.saturating_add(1)..)?;
    if typed.chars().any(char::is_whitespace) || typed.len() > MAX_QUERY {
        return None;
    }
    let opens = head
        .get(..start)
        .and_then(|before| before.chars().next_back())
        .is_none_or(|c| c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\''));
    opens.then(|| MentionQuery {
        start,
        end: caret,
        text: typed.to_owned(),
    })
}

/// The people `members` offers for `query`, best first, at most [`MAX_ROWS`].
///
/// Names that start with it come first, then names with a word that does, then user ids (their
/// local part) that do, then names or local parts holding it. Ties go alphabetically. Case does
/// not matter.
#[must_use]
pub fn matching(members: &[Candidate], query: &str) -> Vec<Candidate> {
    let query = query.to_lowercase();
    let mut ranked: Vec<(u8, String, &Candidate)> = members
        .iter()
        .filter_map(|candidate| {
            let name = candidate.name.to_lowercase();
            // The local part only: every id holds its server, which would match everyone.
            let id = candidate
                .user_id
                .trim_start_matches('@')
                .split(':')
                .next()
                .unwrap_or_default()
                .to_lowercase();
            let rank = if name.starts_with(&query) {
                0
            } else if name
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word.starts_with(&query))
            {
                1
            } else if id.starts_with(&query) {
                2
            } else if name.contains(&query) || id.contains(&query) {
                3
            } else {
                return None;
            };
            // A name that is a user id sorts by its local part, not under '@'.
            Some((rank, name.trim_start_matches('@').to_owned(), candidate))
        })
        .collect();
    ranked.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    ranked
        .into_iter()
        .take(MAX_ROWS)
        .map(|(_, _, candidate)| candidate.clone())
        .collect()
}

/// The name `member` set, if any that is not blank.
fn shown(member: &RoomMember) -> Option<&str> {
    member
        .display_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

/// The members to offer, own account left out. Each goes by their display name, or their user
/// id when they have none or share it with someone else, so a name names one person.
#[must_use]
pub fn candidates(members: &[RoomMember], own_user_id: Option<&str>) -> Vec<Candidate> {
    members
        .iter()
        .filter(|member| Some(member.user_id.as_str()) != own_user_id)
        .map(|member| {
            let name = shown(member).filter(|name| {
                members
                    .iter()
                    .filter(|other| shown(other) == Some(name))
                    .count()
                    == 1
            });
            Candidate {
                user_id: member.user_id.clone(),
                name: name.map_or_else(|| member.user_id.clone(), ToOwned::to_owned),
                avatar: member.avatar.clone(),
            }
        })
        .collect()
}

/// The systems that settle the list each frame; its view runs after them, so a change shows in
/// the same frame instead of waiting for the next one, which may be a minute away.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MentionsSet;

/// Pick the result at this index of [`MentionPicker::results`].
#[derive(Message, Debug, Clone, Copy, PartialEq, Eq)]
pub struct PickMention(pub usize);

/// The members of a room have been read.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
struct MembersRead {
    room_id: String,
    members: Vec<RoomMember>,
}

/// The mention autocomplete's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct MentionsPlugin;

impl Plugin for MentionsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<PickMention>()
            .add_message::<MembersRead>()
            .init_resource::<MentionPicker>()
            .init_resource::<MentionDraft>()
            // The avatar cache fetches the pictures of whom the list shows.
            .configure_sets(Update, MentionsSet.before(AvatarSystems))
            .add_systems(
                Update,
                (
                    handle_keys.after(BridgeSet).before(FocusSet),
                    (follow_composer, take_members)
                        .chain()
                        .after(FocusSet)
                        .in_set(MentionsSet),
                ),
            )
            .add_systems(
                PostUpdate,
                (keep_caret, insert_pick).chain().after(EditableTextSystems),
            );
    }
}

/// Where the caret is in the composer. With no text layout (a headless app) edits are never
/// applied, so the caret is taken to be at the end.
fn caret(input: &EditableText, laid_out: bool) -> usize {
    let text_len = input.value().to_string().len();
    if laid_out {
        input.editor().raw_selection().focus().index().min(text_len)
    } else {
        text_len
    }
}

/// The composer's text or caret changed: find the `@` being typed, and read the room's members
/// when the list first opens there.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn follow_composer(
    inputs: Query<&EditableText, (With<ComposerInput>, Changed<EditableText>)>,
    layout: Option<Res<LayoutCx>>,
    open: Res<RoomOpenState>,
    auth: Res<AuthState>,
    mut picker: ResMut<MentionPicker>,
    mut draft: ResMut<MentionDraft>,
    client: Option<Res<ClientHandle>>,
    bridge: Option<Res<AsyncBridge>>,
) {
    let room_id = match &*open {
        RoomOpenState::Open(room) => Some(room.room_id.clone()),
        _ => None,
    };
    if picker.room_id.is_some() && picker.room_id != room_id {
        *picker = MentionPicker::default();
    }
    if draft.room_id != room_id {
        *draft = MentionDraft {
            room_id: room_id.clone(),
            picked: Vec::new(),
        };
    }
    let Some(input) = inputs.iter().next() else {
        return;
    };
    let text = input.value().to_string();
    if text.is_empty() && !draft.picked.is_empty() {
        draft.picked.clear();
    }
    let query = room_id
        .as_ref()
        .and_then(|_| mention_query(&text, caret(input, layout.is_some())));
    if query == picker.query {
        return;
    }
    let opened = picker.query.is_none() && query.is_some();
    if query.as_ref().map(|query| query.start) != picker.dismissed {
        picker.dismissed = None;
    }
    picker.query = query;
    picker.refresh();
    let (Some(room_id), true) = (room_id, opened) else {
        return;
    };
    // Read the members afresh each time the list opens, so newcomers show; after the first
    // read the client answers from its store.
    if picker.loading.as_ref() == Some(&room_id) {
        return;
    }
    let (Some(client), Some(bridge)) = (client, bridge) else {
        return;
    };
    picker.loading = Some(room_id.clone());
    let own = match &*auth {
        AuthState::SignedIn(account) => Some(account.user_id.clone()),
        _ => None,
    };
    tracing::debug!(
        own_known = own.is_some(),
        "reading members for mention autocomplete"
    );
    bridge.spawn(
        client.port().room_members(room_id.clone()),
        move |result, world: &mut World| match result {
            Ok(members) => {
                world.write_message(MembersRead { room_id, members });
            }
            Err(error) => {
                tracing::warn!(%error, "room members not read; no mention autocomplete");
                let mut picker = world.resource_mut::<MentionPicker>();
                if picker.loading.as_ref() == Some(&room_id) {
                    picker.loading = None;
                }
            }
        },
    );
}

/// The room's members arrived: offer them.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn take_members(
    mut reads: MessageReader<MembersRead>,
    open: Res<RoomOpenState>,
    auth: Res<AuthState>,
    mut picker: ResMut<MentionPicker>,
) {
    let Some(read) = reads.read().last() else {
        return;
    };
    if picker.loading.as_ref() == Some(&read.room_id) {
        picker.loading = None;
    }
    if !matches!(&*open, RoomOpenState::Open(room) if room.room_id == read.room_id) {
        return;
    }
    let own = match &*auth {
        AuthState::SignedIn(account) => Some(account.user_id.as_str()),
        _ => None,
    };
    picker.room_id = Some(read.room_id.clone());
    picker.members = candidates(&read.members, own);
    picker.refresh();
    tracing::debug!(
        members = picker.members.len(),
        shown = picker.results.len(),
        "mention candidates ready"
    );
}

/// While the list is open in the focused composer, the arrows move the highlight, Enter or Tab
/// picks and Escape closes it. It takes those keys, so the composer does not send and the focus
/// model does not move.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn handle_keys(
    keys: Option<ResMut<ButtonInput<KeyCode>>>,
    focus: Res<UiFocus>,
    mut picker: ResMut<MentionPicker>,
    mut picks: MessageWriter<PickMention>,
) {
    let Some(mut keys) = keys else {
        return;
    };
    if !picker.is_open() || focus.stop != FocusStop::Composer {
        return;
    }
    if keys.clear_just_pressed(KeyCode::Escape) {
        picker.dismissed = picker.query.as_ref().map(|query| query.start);
        return;
    }
    if keys.clear_just_pressed(KeyCode::ArrowUp) {
        picker.step(-1);
        picker.keep_caret = true;
    }
    if keys.clear_just_pressed(KeyCode::ArrowDown) {
        picker.step(1);
        picker.keep_caret = true;
    }
    let enter = keys.clear_just_pressed(KeyCode::Enter);
    let tab = keys.clear_just_pressed(KeyCode::Tab);
    if enter || tab {
        picks.write(PickMention(picker.selected));
    }
}

/// The text field also moved its caret on Up or Down; put it back at the end of the query, after
/// the field has applied its edits.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn keep_caret(
    mut picker: ResMut<MentionPicker>,
    mut inputs: Query<&mut EditableText, With<ComposerInput>>,
    font: Option<ResMut<FontCx>>,
    layout: Option<ResMut<LayoutCx>>,
    next: Option<ResMut<NextFrame>>,
) {
    if !picker.keep_caret {
        return;
    }
    picker.keep_caret = false;
    // The highlight moved after this frame's layout; draw one more to show it.
    if let Some(mut next) = next {
        next.asap();
    }
    let (Some(query), Some(mut font), Some(mut layout)) = (picker.query.clone(), font, layout)
    else {
        return;
    };
    for mut input in &mut inputs {
        input
            .editor_mut()
            .driver(&mut font, &mut layout.0)
            .move_to_byte(query.end);
    }
}

/// Replace `@query` with the picked name and a space, and remember whom it means.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "mentions.pick", skip_all)]
fn insert_pick(
    mut picks: MessageReader<PickMention>,
    mut picker: ResMut<MentionPicker>,
    mut draft: ResMut<MentionDraft>,
    mut inputs: Query<&mut EditableText, With<ComposerInput>>,
    font: Option<ResMut<FontCx>>,
    layout: Option<ResMut<LayoutCx>>,
    next: Option<ResMut<NextFrame>>,
) {
    let Some(PickMention(index)) = picks.read().last().copied() else {
        return;
    };
    // The text changed after this frame's layout; draw one more so the list closes and the
    // name shows.
    if let Some(mut next) = next {
        next.asap();
    }
    let (Some(query), Some(candidate)) = (picker.query.clone(), picker.results.get(index).cloned())
    else {
        return;
    };
    let Some(mut input) = inputs.iter_mut().next() else {
        return;
    };
    let text = input.value().to_string();
    if text.get(query.start..query.end) != Some(format!("@{}", query.text).as_str()) {
        tracing::warn!("composer changed under the mention list; pick dropped");
        return;
    }
    let inserted = format!("{} ", candidate.name);
    if let (Some(mut font), Some(mut layout)) = (font, layout) {
        let mut driver = input.editor_mut().driver(&mut font, &mut layout.0);
        driver.select_byte_range(query.start, query.end);
        driver.insert_or_replace_selection(&inserted);
    } else {
        // No text layout (a headless app): put the text in directly; there is no caret to keep.
        let mut replaced = text;
        replaced.replace_range(query.start..query.end, &inserted);
        input.editor_mut().set_text(&replaced);
    }
    tracing::info!(query_len = query.text.len(), "mention picked");
    draft.picked.push(candidate);
    picker.query = None;
    picker.results.clear();
    picker.selected = 0;
}

#[cfg(test)]
mod tests;
