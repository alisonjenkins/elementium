//! The emoji reacted with most recently from the picker, newest first, kept between launches
//! in [`RecentEmojiFile`] so the picker can offer them first.

use std::path::PathBuf;

use bevy::prelude::*;
use emojis::Emoji;

/// How many recent emoji the picker keeps: two rows.
pub const KEPT: usize = 2 * super::grid::COLUMNS;

/// The emoji reacted with from the picker, newest first, at most [`KEPT`].
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
pub struct RecentEmoji(pub Vec<String>);

impl RecentEmoji {
    /// Puts `glyph` first, dropping an older copy of it and the oldest past [`KEPT`].
    pub fn remember(&mut self, glyph: &str) {
        self.0.retain(|kept| kept != glyph);
        self.0.insert(0, glyph.to_owned());
        self.0.truncate(KEPT);
    }

    /// The ones that are still emoji, in order.
    #[must_use]
    pub fn emoji(&self) -> Vec<&'static Emoji> {
        self.0
            .iter()
            .filter_map(|glyph| emojis::get(glyph))
            .collect()
    }
}

/// Where the recent emoji are kept between launches. Without a path (tests, previews) they live
/// only until the app closes.
#[derive(Resource, Debug, Default, Clone)]
pub struct RecentEmojiFile(pub Option<PathBuf>);

/// The recent emoji read from `bytes`; nothing when they cannot be read.
#[must_use]
pub fn parse_recent(bytes: &[u8]) -> RecentEmoji {
    serde_json::from_slice::<Vec<String>>(bytes).map_or_else(
        |error| {
            tracing::warn!(%error, "recent emoji unreadable; starting afresh");
            RecentEmoji::default()
        },
        |glyphs| {
            let mut recent = RecentEmoji::default();
            for glyph in glyphs.iter().rev() {
                if emojis::get(glyph).is_some() {
                    recent.remember(glyph);
                }
            }
            recent
        },
    )
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
pub(super) fn load_recent(file: Res<RecentEmojiFile>, mut recent: ResMut<RecentEmoji>) {
    let Some(path) = &file.0 else {
        return;
    };
    match crate::platform::read_session_meta(path) {
        Ok(Some(bytes)) => *recent = parse_recent(&bytes),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "could not read the recent emoji"),
    }
}

/// Writes the recent emoji when a pick changed them.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
pub(super) fn save_recent(file: Res<RecentEmojiFile>, recent: Res<RecentEmoji>) {
    if !recent.is_changed() || recent.is_added() {
        return;
    }
    let Some(path) = &file.0 else {
        return;
    };
    let written = serde_json::to_vec(&recent.0)
        .map_err(std::io::Error::other)
        .and_then(|json| crate::platform::write_session_meta(path, &json));
    match written {
        Ok(()) => tracing::debug!(count = recent.0.len(), "saved recent emoji"),
        Err(error) => tracing::warn!(%error, "could not save the recent emoji"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn the_newest_comes_first_once_and_the_oldest_drop_off() {
        let mut recent = RecentEmoji::default();
        for n in 0..KEPT {
            recent.remember(&n.to_string());
        }
        recent.remember("🚀");
        recent.remember("👍");
        recent.remember("🚀");
        assert_eq!(recent.0.len(), KEPT);
        assert_eq!(&recent.0[..2], ["🚀", "👍"]);
        assert_eq!(recent.0.iter().filter(|glyph| *glyph == "🚀").count(), 1);
    }

    #[test]
    fn a_saved_list_reads_back_in_order_without_strangers() {
        let recent = parse_recent(r#"["🚀", "not an emoji", "👍"]"#.as_bytes());
        assert_eq!(recent.0, ["🚀", "👍"]);
        assert_eq!(recent.emoji().len(), 2);
        assert_eq!(parse_recent(b"{ broken"), RecentEmoji::default());
    }
}
