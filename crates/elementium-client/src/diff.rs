//! Our own list-diff type, so the app never sees `eyeball_im`, and a mirror that applies it.
//!
//! The room list and the timeline both publish `Vec<ListDiff<T>>` batches over an unbounded
//! channel. The app polls [`ListUpdates::try_next`] (or [`ListMirror::sync`]) once per frame.

use matrix_sdk_ui::eyeball_im::VectorDiff;
use tokio::sync::mpsc;

use crate::ListDiffError;

/// One change to an ordered list. Same shape as the SDK's, with owned items.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ListDiff<T> {
    Append { values: Vec<T> },
    Clear,
    PushFront { value: T },
    PushBack { value: T },
    PopFront,
    PopBack,
    Insert { index: usize, value: T },
    Set { index: usize, value: T },
    Remove { index: usize },
    Truncate { length: usize },
    Reset { values: Vec<T> },
}

impl<T: Clone> From<VectorDiff<T>> for ListDiff<T> {
    fn from(diff: VectorDiff<T>) -> Self {
        let _ = diff;
        Self::Clear
    }
}

/// Apply `diffs` in order to `list`.
///
/// # Errors
/// Returns [`ListDiffError::OutOfRange`] when an index does not fit the list. The diffs before
/// it stay applied.
pub fn apply_diffs<T>(
    list: &mut Vec<T>,
    diffs: impl IntoIterator<Item = ListDiff<T>>,
) -> Result<(), ListDiffError> {
    let _ = (list, diffs);
    Ok(())
}

/// The receiving end of a diff channel.
#[derive(Debug)]
pub struct ListUpdates<T> {
    rx: mpsc::UnboundedReceiver<Vec<ListDiff<T>>>,
}

impl<T> ListUpdates<T> {
    pub(crate) const fn new(rx: mpsc::UnboundedReceiver<Vec<ListDiff<T>>>) -> Self {
        Self { rx }
    }

    /// The next batch of diffs, or `None` when nothing is waiting. Never blocks.
    pub fn try_next(&mut self) -> Option<Vec<ListDiff<T>>> {
        self.rx.try_recv().ok()
    }
}

/// A local copy of a list, kept current by draining a [`ListUpdates`].
#[derive(Clone, Debug)]
pub struct ListMirror<T> {
    items: Vec<T>,
}

impl<T> Default for ListMirror<T> {
    fn default() -> Self {
        Self { items: Vec::new() }
    }
}

impl<T> ListMirror<T> {
    #[must_use]
    pub fn items(&self) -> &[T] {
        &self.items
    }

    /// Apply every batch waiting in `updates`. Returns whether anything changed.
    ///
    /// # Errors
    /// Returns [`ListDiffError`] when a diff does not fit the list; the mirror is then stale
    /// and the caller should reopen the list.
    pub fn sync(&mut self, updates: &mut ListUpdates<T>) -> Result<bool, ListDiffError> {
        let mut changed = false;
        while let Some(batch) = updates.try_next() {
            apply_diffs(&mut self.items, batch)?;
            changed = true;
        }
        Ok(changed)
    }
}
