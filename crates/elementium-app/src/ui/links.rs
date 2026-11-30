//! Links in messages: finding them in text, deciding what a press on one does, and Matrix
//! permalinks to a message.
//!
//! [`linkify`] splits a message's text into plain runs and links, with no Bevy in it, so tests
//! read what the user would see. [`classify`] says where a link goes: a message or room this
//! account can open in Photon, or a web page for the system browser. Only `http`, `https`,
//! `mailto` and `matrix` links are ever opened; anything else stays plain text.
//!
//! [`LinksPlugin`] handles the two requests the timeline makes: [`OpenLinkRequested`] when a
//! link is pressed, and [`CopyLinkRequested`] from a message's hover bar, which puts a
//! `matrix.to` permalink to the message on the clipboard.

use std::fmt::Write as _;
use std::sync::{Arc, LazyLock};

use bevy::prelude::*;
use regex::Regex;

/// The schemes Photon opens. Everything else (`javascript:`, `file:`, `data:`...) is text.
const SAFE_SCHEMES: [&str; 4] = ["https", "http", "mailto", "matrix"];

/// The host of the Matrix permalinks every client understands.
const MATRIX_TO: &str = "https://matrix.to/#/";

/// One run of a message's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Text(String),
    /// A link: the text as written, and the address it opens.
    Link {
        text: String,
        href: String,
    },
}

/// A link candidate: a safe scheme and the rest up to white space, or a bare `www.` host.
static CANDIDATE: LazyLock<Regex> = LazyLock::new(|| {
    #[allow(clippy::expect_used, reason = "a fixed pattern, covered by the tests")]
    Regex::new(r#"(?i)\b(?:(?:https?://|mailto:|matrix:)|www\.)[^\s<>"]+"#)
        .expect("the link pattern compiles")
});

/// Split `body` into plain text and links, in order. Punctuation that ends a sentence, and a
/// closing bracket with no opening one in the link, stay outside it.
#[must_use]
pub fn linkify(body: &str) -> Vec<Segment> {
    let mut segments = Vec::new();
    let mut rest_from = 0;
    for found in CANDIDATE.find_iter(body) {
        let text = trim_link(found.as_str());
        let Some(href) = href_for(text) else {
            continue;
        };
        let start = found.start();
        let end = start.saturating_add(text.len());
        if let Some(before) = body.get(rest_from..start).filter(|t| !t.is_empty()) {
            segments.push(Segment::Text(before.to_owned()));
        }
        segments.push(Segment::Link {
            text: text.to_owned(),
            href,
        });
        rest_from = end;
    }
    if let Some(after) = body.get(rest_from..).filter(|t| !t.is_empty()) {
        segments.push(Segment::Text(after.to_owned()));
    }
    segments
}

/// `link` without the punctuation a sentence puts after it.
fn trim_link(mut link: &str) -> &str {
    loop {
        let Some(last) = link.chars().last() else {
            return link;
        };
        let unbalanced = |open: char, close: char| {
            last == close && link.matches(open).count() < link.matches(close).count()
        };
        if matches!(last, '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '*' | '_')
            || unbalanced('(', ')')
            || unbalanced('[', ']')
        {
            link = link
                .get(..link.len().saturating_sub(last.len_utf8()))
                .unwrap_or_default();
        } else {
            return link;
        }
    }
}

/// The address a written link opens, or `None` when it is not one Photon opens.
fn href_for(text: &str) -> Option<String> {
    let href = if text
        .get(..4)
        .is_some_and(|start| start.eq_ignore_ascii_case("www."))
    {
        format!("https://{text}")
    } else {
        text.to_owned()
    };
    is_safe(&href).then_some(href)
}

/// Whether `href` is a link Photon may open: a safe scheme, something after it, and no
/// control characters or white space anywhere.
#[must_use]
pub fn is_safe(href: &str) -> bool {
    let Some((scheme, rest)) = href.split_once(':') else {
        return false;
    };
    let rest = rest.trim_start_matches('/');
    SAFE_SCHEMES
        .iter()
        .any(|safe| scheme.eq_ignore_ascii_case(safe))
        && !rest.is_empty()
        && !href.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// A room as a link names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomRef {
    /// `!opaque:server`, or `!opaque` in room version 12.
    Id(String),
    /// `#name:server`.
    Alias(String),
}

/// Where a link goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// One message in a room, with the servers that can route to the room.
    Message {
        room: RoomRef,
        event_id: String,
        via: Vec<String>,
    },
    /// A room.
    Room { room: RoomRef, via: Vec<String> },
    /// Anything else safe, for the system browser or mail app.
    Web(String),
}

/// Where `href` goes, or `None` when it is not a link Photon opens.
#[must_use]
pub fn classify(href: &str) -> Option<LinkTarget> {
    if !is_safe(href) {
        return None;
    }
    Some(matrix_target(href).unwrap_or_else(|| LinkTarget::Web(href.to_owned())))
}

/// The room or message a `matrix.to` or `matrix:` link names; `None` for anything else, such
/// as a link to a person, which the browser shows.
fn matrix_target(href: &str) -> Option<LinkTarget> {
    if let Some(rest) = strip_prefix_ignore_case(href, "matrix:") {
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        return matrix_uri(path, query);
    }
    let rest = strip_prefix_ignore_case(href, MATRIX_TO)?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut parts = path.split('/').map(percent_decode);
    let room = match parts.next()? {
        id if id.starts_with('!') => RoomRef::Id(id),
        alias if alias.starts_with('#') => RoomRef::Alias(alias),
        _ => return None,
    };
    let via = via(query);
    match parts.next().filter(|part| !part.is_empty()) {
        None => Some(LinkTarget::Room { room, via }),
        Some(event_id) if event_id.starts_with('$') => Some(LinkTarget::Message {
            room,
            event_id,
            via,
        }),
        Some(_) => None,
    }
}

/// A `matrix:` URI (spec appendix "Matrix URI scheme"): `roomid/<id>` or `r/<alias>`,
/// optionally followed by `e/<event>`.
fn matrix_uri(path: &str, query: &str) -> Option<LinkTarget> {
    let parts: Vec<String> = path.split('/').map(percent_decode).collect();
    let room = match (parts.first()?.as_str(), parts.get(1)) {
        ("roomid", Some(id)) if !id.is_empty() => RoomRef::Id(format!("!{id}")),
        ("r", Some(alias)) if !alias.is_empty() => RoomRef::Alias(format!("#{alias}")),
        _ => return None,
    };
    let via = via(query);
    match (parts.get(2).map(String::as_str), parts.get(3)) {
        (None, _) => Some(LinkTarget::Room { room, via }),
        (Some("e"), Some(event)) if !event.is_empty() => Some(LinkTarget::Message {
            room,
            event_id: format!("${event}"),
            via,
        }),
        _ => None,
    }
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| text.get(prefix.len()..))
        .flatten()
}

/// The `via` servers in a link's query string.
fn via(query: &str) -> Vec<String> {
    query
        .split('&')
        .filter_map(|pair| pair.strip_prefix("via="))
        .map(percent_decode)
        .filter(|server| !server.is_empty())
        .collect()
}

/// `%XX` escapes decoded. A broken escape, or bytes that are not UTF-8, are kept as written.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        let escaped = (byte == b'%')
            .then(|| bytes.get(i.saturating_add(1)..i.saturating_add(3)))
            .flatten()
            .and_then(|hex| std::str::from_utf8(hex).ok())
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(decoded) = escaped {
            out.push(decoded);
            i = i.saturating_add(3);
        } else {
            out.push(byte);
            i = i.saturating_add(1);
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

/// `text` with every character a `matrix.to` path or query part must escape escaped.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~!$:@=+,;".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// A `matrix.to` permalink to `event_id` in `room_id`, routed through `via`.
#[must_use]
pub fn permalink(room_id: &str, event_id: &str, via: &[String]) -> String {
    let mut link = format!(
        "{MATRIX_TO}{}/{}",
        percent_encode(room_id),
        percent_encode(event_id)
    );
    for (n, server) in via.iter().enumerate() {
        link.push(if n == 0 { '?' } else { '&' });
        link.push_str("via=");
        link.push_str(&percent_encode(server));
    }
    link
}

/// The server part of a room id such as `!abc:example.org`; `None` for a room version 12 id,
/// which names no server.
#[must_use]
pub fn server_of(id: &str) -> Option<&str> {
    id.split_once(':')
        .map(|(_, server)| server)
        .filter(|server| !server.is_empty())
}

/// Ask for a link to be opened: in Photon when it names a room this account is in, otherwise
/// in the system browser.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct OpenLinkRequested {
    pub href: String,
}

/// Ask for a permalink to a message of the open room to be put on the clipboard.
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub struct CopyLinkRequested {
    pub event_id: String,
}

/// Opens one link outside Photon.
pub type OpenExternal = dyn Fn(&str) -> std::io::Result<()> + Send + Sync;

/// Opens a link in the system browser or mail app (a new tab in the browser build). Tests
/// swap in one that only records.
#[derive(Resource, Clone)]
pub struct LinkOpener(pub Arc<OpenExternal>);

impl Default for LinkOpener {
    fn default() -> Self {
        Self(Arc::new(open_external))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn open_external(href: &str) -> std::io::Result<()> {
    open::that_detached(href)
}

#[cfg(target_arch = "wasm32")]
fn open_external(href: &str) -> std::io::Result<()> {
    let window = web_sys::window().ok_or_else(|| std::io::Error::other("no browser window"))?;
    window
        .open_with_url_and_target_and_features(href, "_blank", "noopener,noreferrer")
        .map(|_| ())
        .map_err(|_| std::io::Error::other("the browser refused to open the link"))
}

/// Writes text to the clipboard. Tests swap in one that only records.
pub type WriteClipboard = dyn Fn(&mut World, &str) -> Result<(), String> + Send + Sync;

/// Puts a copied link on the clipboard: the system's on the desktop, the page's in a browser.
#[derive(Resource, Clone)]
pub struct LinkClipboard(pub Arc<WriteClipboard>);

impl Default for LinkClipboard {
    fn default() -> Self {
        Self(Arc::new(|world: &mut World, text: &str| {
            let Some(mut clipboard) = world.get_resource_mut::<bevy::clipboard::Clipboard>() else {
                return Err("no clipboard".to_owned());
            };
            clipboard
                .set_text(text)
                .map_err(|error| format!("{error:?}"))
        }))
    }
}

/// A message to bring into view once its room's timeline has it: opened from a link.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct JumpTarget {
    /// The room and message sought; `None` when there is nothing to find.
    pub sought: Option<(String, String)>,
    /// Older pages still to ask for before giving up.
    pub pages_left: u8,
    /// The message is in the timeline: the view scrolls to it and lights it up.
    pub found: bool,
}

/// How many pages of older history a link may load looking for its message.
pub const JUMP_PAGES: u8 = 20;

/// Opening and copying links. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct LinksPlugin;

impl Plugin for LinksPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenLinkRequested>()
            .add_message::<CopyLinkRequested>()
            .init_resource::<LinkOpener>()
            .init_resource::<LinkClipboard>()
            .init_resource::<JumpTarget>()
            .add_systems(
                Update,
                (open_links, copy_links, seek_jump)
                    .chain()
                    .after(crate::client_bridge::BridgeSet),
            );
    }
}

mod systems;
use systems::{copy_links, open_links, seek_jump};

#[cfg(test)]
mod tests;
