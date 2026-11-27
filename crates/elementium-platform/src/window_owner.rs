//! Which process owns a shared window.
//!
//! Callers such as screen-share audio need the process behind a captured window. Only the
//! compositor knows that mapping, so each compositor supplies a [`WindowOwnerResolver`].

use crate::screen::ShareSource;

/// The process behind a shared window, as the compositor reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowOwner {
    /// The owning process id.
    pub pid: u32,
    /// The compositor's application id for the window, when it has one.
    pub app_id: Option<String>,
    /// The window title at the time of the query, when the compositor reports one.
    pub title: Option<String>,
}

/// Finds who owns the window a share captures. `None` when the compositor cannot say.
pub trait WindowOwnerResolver: crate::MaybeSend + crate::MaybeSync {
    /// Returns the owner of the window behind `source`, or `None` when unknown.
    fn owner_of(&self, source: &ShareSource) -> Option<WindowOwner>;
}

/// For compositors with no resolver: never knows.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoWindowOwner;

impl WindowOwnerResolver for NoWindowOwner {
    fn owner_of(&self, _source: &ShareSource) -> Option<WindowOwner> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_window_owner_never_knows_a_window() {
        let source = ShareSource::Window {
            id: "41".to_owned(),
            title: "Example page".to_owned(),
        };
        assert_eq!(NoWindowOwner.owner_of(&source), None);
    }

    #[test]
    fn no_window_owner_never_knows_a_monitor() {
        let source = ShareSource::Monitor {
            id: "0".to_owned(),
            name: "Example output".to_owned(),
        };
        assert_eq!(NoWindowOwner.owner_of(&source), None);
    }
}
