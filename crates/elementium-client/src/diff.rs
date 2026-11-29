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
        match diff {
            VectorDiff::Append { values } => Self::Append {
                values: values.into_iter().collect(),
            },
            VectorDiff::Clear => Self::Clear,
            VectorDiff::PushFront { value } => Self::PushFront { value },
            VectorDiff::PushBack { value } => Self::PushBack { value },
            VectorDiff::PopFront => Self::PopFront,
            VectorDiff::PopBack => Self::PopBack,
            VectorDiff::Insert { index, value } => Self::Insert { index, value },
            VectorDiff::Set { index, value } => Self::Set { index, value },
            VectorDiff::Remove { index } => Self::Remove { index },
            VectorDiff::Truncate { length } => Self::Truncate { length },
            VectorDiff::Reset { values } => Self::Reset {
                values: values.into_iter().collect(),
            },
        }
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
    for diff in diffs {
        let len = list.len();
        let out_of_range = |op, index| ListDiffError::OutOfRange { op, index, len };
        match diff {
            ListDiff::Append { values } => list.extend(values),
            ListDiff::Clear => list.clear(),
            ListDiff::PushFront { value } => list.insert(0, value),
            ListDiff::PushBack { value } => list.push(value),
            ListDiff::PopFront => {
                if len > 0 {
                    list.remove(0);
                }
            }
            ListDiff::PopBack => {
                list.pop();
            }
            ListDiff::Insert { index, value } => {
                if index > len {
                    return Err(out_of_range("insert", index));
                }
                list.insert(index, value);
            }
            ListDiff::Set { index, value } => {
                let slot = list
                    .get_mut(index)
                    .ok_or_else(|| out_of_range("set", index))?;
                *slot = value;
            }
            ListDiff::Remove { index } => {
                if index >= len {
                    return Err(out_of_range("remove", index));
                }
                list.remove(index);
            }
            ListDiff::Truncate { length } => list.truncate(length),
            ListDiff::Reset { values } => *list = values,
        }
    }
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
    ///
    /// When nothing is waiting, the next batch sent wakes the UI
    /// ([`elementium_platform::ui_wake`]), so the UI need not poll for it.
    pub fn try_next(&mut self) -> Option<Vec<ListDiff<T>>> {
        elementium_platform::ui_wake::poll_once(|cx| self.rx.poll_recv(cx)).flatten()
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn try_next_is_none_on_an_empty_channel_then_yields_each_batch_once() {
        let (tx, rx) = mpsc::unbounded_channel::<Vec<ListDiff<u8>>>();
        let mut updates = ListUpdates::new(rx);
        assert_eq!(updates.try_next(), None);
        assert!(tx.send(vec![ListDiff::Clear]).is_ok());
        assert_eq!(updates.try_next(), Some(vec![ListDiff::Clear]));
        assert_eq!(updates.try_next(), None);
    }
}
