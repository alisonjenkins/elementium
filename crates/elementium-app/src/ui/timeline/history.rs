//! When the timeline asks for older history, and how it keeps its place once that history
//! arrives above the rows already shown. Plain functions over offsets and rows, no Bevy.

use super::TimelineRow;

/// How close to the top, in logical pixels, the view gets before it asks for older history:
/// about four rows, so the next page is usually in before the reader reaches the top.
pub const NEAR_TOP: f32 = 200.0;

/// Whether a view scrolled to `offset`, of a list that scrolls at most `max`, is near enough
/// the top to want older history. A list shorter than the view (`max` of 0) always is, so a
/// quiet room fills its view.
#[must_use]
pub fn near_top(offset: f32, max: f32) -> bool {
    offset.min(max) <= NEAR_TOP
}

/// Whether `rows` is the earlier list with older rows put before it: the row that used to be
/// first is still there, further down.
#[must_use]
pub fn prepended(first_before: Option<&str>, rows: &[TimelineRow]) -> bool {
    first_before.is_some_and(|first| rows.iter().skip(1).any(|row| row.id == first))
}

/// The offset that keeps the reader `from_bottom` pixels above the end of a list that now
/// scrolls at most `max`.
#[must_use]
pub fn kept_from_bottom(from_bottom: f32, max: f32) -> f32 {
    (max - from_bottom).clamp(0.0, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str) -> TimelineRow {
        TimelineRow {
            avatar: None,
            id: id.to_owned(),
            sender: String::new(),
            time: String::new(),
            body: String::new(),
            status: None,
            day: None,
            thread: None,
            event_id: None,
            quote: None,
            reactions: Vec::new(),
            edited: false,
            editable: false,
            deletable: false,
            attachment: None,
            kind: super::super::RowKind::Message,
            mentions_me: false,
            first_unread: false,
        }
    }

    #[test]
    fn the_top_of_a_long_list_wants_older_history_and_the_bottom_does_not() {
        assert!(near_top(0.0, 2000.0));
        assert!(near_top(NEAR_TOP, 2000.0));
        assert!(!near_top(NEAR_TOP + 1.0, 2000.0));
        assert!(!near_top(f32::MAX, 2000.0));
    }

    #[test]
    fn a_list_shorter_than_the_view_wants_older_history() {
        assert!(near_top(f32::MAX, 0.0));
    }

    #[test]
    fn rows_put_before_the_old_first_row_count_as_prepended() {
        let after = [row("a"), row("b"), row("c")];
        assert!(prepended(Some("b"), &after));
        assert!(!prepended(Some("a"), &after), "nothing went before it");
        assert!(!prepended(Some("z"), &after), "another list");
        assert!(!prepended(None, &after), "nothing was shown");
    }

    #[test]
    fn the_reader_stays_the_same_distance_above_the_end() {
        assert!((kept_from_bottom(300.0, 1500.0) - 1200.0).abs() < 1e-3);
        assert!(
            kept_from_bottom(300.0, 100.0).abs() < 1e-3,
            "clamped at the top"
        );
    }
}
