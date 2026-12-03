//! What keeps a share's picture flowing.
//!
//! A share is "publish the screen track, keep feeding it, stop both". The feeding differs by
//! source: a captured monitor or window is pictures the app encodes ([`CapturedFeed`]); OBS
//! over WHIP is frames already encoded that go straight to the transport (spec 012). The
//! share holds whichever feed it has as a [`ShareFeed`], so adding a kind of source is a new
//! implementation here, not a branch in the share.

use elementium_platform::{BoxFuture, CaptureHandle};

use super::publish::{ShareEnd, ShareStopError};

/// One share's source of video, from the moment it is published until it stops.
pub trait ShareFeed: elementium_platform::MaybeSend + std::fmt::Debug {
    /// Which kind of feed, for spans and the diagnostics overlay.
    fn label(&self) -> &'static str;

    /// `Some` once the source has ended by itself. Polling ends nothing; the share then
    /// stops the feed.
    fn ended(&self) -> Option<ShareEnd>;

    /// What to tell the user when the source ended for a reason they can act on (OBS began
    /// sending something a call cannot carry). `None` when it simply stopped or went away.
    fn end_notice(&self) -> Option<String> {
        None
    }

    /// Stop feeding and release the source.
    ///
    /// # Errors
    /// [`ShareStopError`] when the source could not stop cleanly; it is gone either way.
    fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), ShareStopError>>;
}

/// A monitor or window the platform captures; the app's pipeline encodes its pictures.
#[derive(Debug)]
pub struct CapturedFeed {
    capture: CaptureHandle,
}

impl CapturedFeed {
    #[must_use]
    pub const fn new(capture: CaptureHandle) -> Self {
        Self { capture }
    }
}

impl ShareFeed for CapturedFeed {
    fn label(&self) -> &'static str {
        "captured"
    }

    fn ended(&self) -> Option<ShareEnd> {
        self.capture.source_ended().then_some(ShareEnd::SourceGone)
    }

    fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), ShareStopError>> {
        let stopped = self.capture.stop().map_err(ShareStopError::Capture);
        Box::pin(async move { stopped })
    }
}

#[cfg(test)]
mod tests {
    use elementium_platform::{CaptureEnd, CaptureHandle, CaptureStopError};

    use super::{CapturedFeed, ShareFeed};
    use crate::share::publish::{ShareEnd, ShareStopError};

    /// A capture whose source went away reads as `SourceGone`, and not before.
    #[test]
    fn a_captured_feed_ends_when_its_source_goes() {
        let end = CaptureEnd::default();
        let feed = CapturedFeed::new(CaptureHandle::new(|| Ok(())).with_end(end.clone()));
        assert_eq!(feed.ended(), None);
        end.signal();
        assert_eq!(feed.ended(), Some(ShareEnd::SourceGone));
    }

    /// The backend's stop failure is passed on as the capture's, not swallowed.
    #[test]
    fn a_captured_feed_reports_a_failed_stop() {
        let feed: Box<dyn ShareFeed> = Box::new(CapturedFeed::new(CaptureHandle::new(|| {
            Err(CaptureStopError::Backend {
                source: "stuck".into(),
            })
        })));
        let stopped = bevy::tasks::block_on(feed.stop());
        assert!(matches!(stopped, Err(ShareStopError::Capture(_))));
    }
}
