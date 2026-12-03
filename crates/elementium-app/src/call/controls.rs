//! In-call controls: mute, camera on and off, and device change (T110, FR-015).
//!
//! [`CallControls`] owns the microphone and camera captures and keeps them in step with what
//! the [`CallSession`] publishes. Muting or turning the camera off stops the capture (so the
//! device is released) and unpublishes the track; the call itself stays up. Changing a device
//! starts the new capture first, so a device that fails to open leaves the old one running,
//! then republishes the track.
//!
//! Decided overnight, review: a screen share is started by whoever holds the platform's screen
//! backend (`ScreenShare::start`, fed by [`CallControls::screen_sinks`]) and then handed over
//! with [`CallControls::adopt_share`]. From then on the controls own it: they report it in
//! [`ControlsStatus::screen_live`], end it when the capture reports its source gone
//! ([`CallControls::end_share_if_gone`], run on the call's 1 s tick), and stop it on leave.
//!
//! Decided overnight, review: a UI starts and stops a share with
//! [`CallControlRequest::StartScreenShare`] and [`CallControlRequest::StopScreenShare`], and the
//! controls hold the platform's screen backends ([`ScreenBackends`], set with
//! [`CallControls::with_screen_backends`]) to run the whole start themselves: the platform picker,
//! the indicator, the video track, then the share audio when the source carries any. A failed
//! audio start leaves the share running without audio; a failed or cancelled start leaves the call
//! untouched and is reported in [`ControlsStatus::screen_error`].
//!
//! Decided, review: "Follow active tab" ([`CallControlRequest::SetFollowActiveTab`]) is off by
//! default and lives as long as the controls do, so it outlasts a share but not the app. While it
//! is on, [`CallControls::follow_share_audio`] (run on the call's 1 s tick) moves a share of one
//! application stream to whichever stream of that application is playing, by swapping the capture
//! under the published track; see [`crate::share::follow`] for when it moves.
//!
//! Decided, spec 012: a share can also come from a stream another app sends already encoded
//! (OBS over WHIP), started with [`CallControlRequest::StartStreamShare`] when the controls hold
//! a provider ([`CallControls::with_stream_shares`]). The indicator goes up at the ask; the
//! tracks are published on the call's tick once the stream sends its first picture
//! ([`CallControls::start_stream_share_if_ready`]). From then on it is the share like any other:
//! [`CallControlRequest::StopScreenShare`] ends it, as it ends a wait. Decided 2026-12-01: while
//! the call is up and nothing is shared, the tick keeps the provider listening on standby, so
//! the stream can connect before or after the ask; nothing goes out until the ask.

use bevy::prelude::*;
use elementium_matrixrtc::sfu_grant::SfuGrantProvider;
use elementium_platform::call_media::{CallMediaBackend, MediaWriter, TrackKind, TransportStats};
use elementium_platform::capture::{AudioFrameSink, CaptureHandle, VideoFrameSink};
use elementium_platform::devices::{AudioDeviceError, AudioDevices, CameraBackend, CameraError};
use elementium_platform::{AudioScope, ScreenCaptureBackend, ShareAudioBackend};
use elementium_types::MediaDevice;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

use super::session::{CallSession, CallSessionError, LeaveReport, MembershipPort};
use super::stream_share::{StreamShares, StreamStep};
use crate::share::audio;
use crate::share::follow::{Follower, key_of};
use crate::share::indicator::{ShareIndicator, ShareIndicatorState};
use crate::share::picker::{PickOutcome, SharePickError, pick_source};
use crate::share::publish::{ScreenShare, ShareEnd, ShareStartError};
use elementium_platform::encoded_share::EncodedShareOpenError;

/// What the user asked of the call controls. A UI writes these; whatever owns the
/// [`CallControls`] applies them with [`CallControls::apply`].
#[derive(Message, Debug, Clone, PartialEq, Eq)]
pub enum CallControlRequest {
    SetMuted(bool),
    SetCameraOn(bool),
    /// `None` is the system default input.
    ChangeMicrophone(Option<String>),
    /// `None` is the system default camera.
    ChangeCamera(Option<String>),
    /// Look up the microphones and cameras to pick from, into [`ControlsStatus::microphones`]
    /// and [`ControlsStatus::cameras`].
    ListDevices,
    /// Ask the platform for a monitor or window and share it, with its audio when it has any.
    StartScreenShare,
    /// Share the stream another app sends (OBS over WHIP): listen for it, and go live once it
    /// sends a picture. [`CallControlRequest::StopScreenShare`] stops the wait or the share.
    StartStreamShare,
    StopScreenShare,
    /// Switch what the live share's audio carries to one of
    /// [`ControlsStatus::screen_audio_choices`].
    SetShareAudio(AudioScope),
    /// Turn "Follow active tab" on or off: while on, a share of one application stream moves
    /// to whichever stream of that application is playing.
    SetFollowActiveTab(bool),
    /// Play every device of `user_id` at `percent` of its level; 100 is as sent.
    SetVolume {
        user_id: String,
        percent: u16,
    },
    /// Play `user_id`'s screen-share audio at `percent` of its level, apart from their voice.
    SetShareVolume {
        user_id: String,
        percent: u16,
    },
    /// Show and hear `user_id`'s screen share, or stop. A share is hidden until watched.
    WatchShare {
        user_id: String,
        watched: bool,
    },
    /// The host's network changed. Not the user's ask: the network watch sends it so a call
    /// that lost the SFU tries again on the new network at once. The call owner handles it.
    NetworkChanged,
    Leave,
}

/// What the controls show right now.
#[derive(Resource, Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ControlsStatus {
    /// Microphone is capturing and published.
    pub microphone_live: bool,
    pub camera_live: bool,
    /// A screen share is capturing and published.
    pub screen_live: bool,
    /// What the live share carries, as the user is told; `None` while nothing is shared.
    pub screen_indicator: Option<ShareIndicator>,
    /// Why the last start of a share did not happen, until the next start or stop.
    pub screen_error: Option<String>,
    /// What the live share's audio may be switched to, [`AudioScope::NoAudio`] first; empty
    /// while nothing is shared.
    pub screen_audio_choices: Vec<AudioScope>,
    /// "Follow active tab" is on. Kept across shares.
    pub follow_active_tab: bool,
    /// A stream share was asked for and the stream has not sent a picture yet.
    pub stream_waiting: bool,
    /// The call can share a stream from another app (OBS), so the UI may offer it.
    pub stream_offered: bool,
    /// The live stream share is decoded and re-encoded because the call refused its codec,
    /// which costs what passing it through saves.
    pub stream_transcoded: bool,
    pub microphone_device: Option<String>,
    pub camera_device: Option<String>,
    /// The microphones found by the last [`CallControlRequest::ListDevices`].
    pub microphones: Vec<MediaDevice>,
    /// The cameras found by the last [`CallControlRequest::ListDevices`].
    pub cameras: Vec<MediaDevice>,
}

/// Registers the request message and the status resource. The system that applies requests
/// belongs to whoever owns the session.
pub struct ControlsPlugin;

impl Plugin for ControlsPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<CallControlRequest>()
            .init_resource::<ControlsStatus>();
    }
}

/// Why a control failed. One variant per failure site.
#[derive(Debug, Error)]
pub enum ControlsError {
    #[error("opening the microphone {device:?} failed")]
    Microphone {
        device: Option<String>,
        #[source]
        source: AudioDeviceError,
    },
    #[error("opening the camera {device:?} failed")]
    Camera {
        device: Option<String>,
        #[source]
        source: CameraError,
    },
    #[error("cannot {operation} {track:?} in the call")]
    Session {
        operation: &'static str,
        track: TrackKind,
        #[source]
        source: CallSessionError,
    },
    #[error("this call has no screen capture")]
    ScreenUnavailable,
    #[error("choosing what to share failed")]
    ScreenPick(#[source] SharePickError),
    #[error("the user closed the screen picker without choosing")]
    ScreenCancelled,
    #[error("starting the screen share failed")]
    ScreenStart(#[source] ShareStartError),
    #[error("{scope:?} is not one of the share's audio choices")]
    ShareAudioNotOffered { scope: AudioScope },
    #[error("switching the share's audio failed")]
    ShareAudio(#[source] audio::ShareAudioStartError),
    #[error("this call cannot share a stream from another app")]
    StreamUnavailable,
    #[error("listening for the stream failed")]
    StreamOpen(#[source] EncodedShareOpenError),
    #[error("sharing the stream failed")]
    StreamStart(#[source] super::stream_share::StreamStartError),
    #[error("leaving the call failed")]
    Leave(#[source] CallSessionError),
}

/// What the call's media pipeline takes from the controls' owner: where encoded frames go,
/// and a way to read what the pipeline has done for the diagnostics line.
pub trait MediaTap: elementium_platform::MaybeSend + elementium_platform::MaybeSync {
    /// Point the pipeline at the transport's writer; `None` when there is no transport.
    /// Called again whenever the session may have changed it, so it must be cheap when the
    /// writer is the one already bound.
    fn bind(&self, writer: Option<Arc<dyn MediaWriter>>);

    /// Add the outbound counters the pipeline keeps to `stats`.
    fn add_stats(&self, stats: &mut TransportStats);

    /// The screen share stopped: forget its last picture so it is not sent again.
    fn share_ended(&self) {}
}

/// The platform's screen capture and the audio that goes with it.
#[derive(Clone)]
pub struct ScreenBackends {
    pub capture: Arc<dyn ScreenCaptureBackend>,
    pub audio: Arc<dyn ShareAudioBackend>,
}

impl std::fmt::Debug for ScreenBackends {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScreenBackends").finish_non_exhaustive()
    }
}

/// One local source: the device it uses and, while live, its running capture.
#[derive(Debug, Default)]
struct Source {
    device: Option<String>,
    capture: Option<CaptureHandle>,
}

impl Source {
    const fn live(&self) -> bool {
        self.capture.is_some()
    }
}

pub struct CallControls<A, C> {
    audio: A,
    camera: C,
    audio_sink: AudioFrameSink,
    video_sink: VideoFrameSink,
    microphone: Source,
    camera_source: Source,
    media: Option<Arc<dyn MediaTap>>,
    screen_sinks: Option<(VideoFrameSink, AudioFrameSink)>,
    share: Option<ScreenShare>,
    screen_backends: Option<ScreenBackends>,
    indicator: ShareIndicatorState,
    screen_error: Option<String>,
    share_audio_choices: Vec<AudioScope>,
    microphones: Vec<MediaDevice>,
    cameras: Vec<MediaDevice>,
    follow_active_tab: bool,
    follower: Follower,
    streams: Option<StreamShares>,
}

impl<A: AudioDevices, C: CameraBackend> CallControls<A, C> {
    /// Nothing is capturing until [`Self::begin`] or an enabling control.
    #[must_use]
    pub fn new(
        audio: A,
        camera: C,
        audio_sink: AudioFrameSink,
        video_sink: VideoFrameSink,
    ) -> Self {
        Self {
            audio,
            camera,
            audio_sink,
            video_sink,
            microphone: Source::default(),
            camera_source: Source::default(),
            media: None,
            screen_sinks: None,
            share: None,
            screen_backends: None,
            indicator: ShareIndicatorState::default(),
            screen_error: None,
            share_audio_choices: Vec::new(),
            microphones: Vec::new(),
            cameras: Vec::new(),
            follow_active_tab: false,
            follower: Follower::default(),
            streams: None,
        }
    }

    /// Let the user share the stream `streams` provides (OBS over WHIP).
    #[must_use]
    pub fn with_stream_shares(mut self, streams: StreamShares) -> Self {
        self.streams = Some(streams);
        self
    }

    /// Have `tap` told where frames go, and asked for counters. The sinks given to
    /// [`Self::new`] are expected to feed the same pipeline.
    #[must_use]
    pub fn with_media_tap(mut self, tap: Arc<dyn MediaTap>) -> Self {
        self.media = Some(tap);
        self
    }

    /// Where a screen share's picture and audio go, for [`Self::screen_sinks`].
    #[must_use]
    pub fn with_screen_sinks(mut self, video: VideoFrameSink, audio: AudioFrameSink) -> Self {
        self.screen_sinks = Some((video, audio));
        self
    }

    /// The platform's screen capture, for [`CallControlRequest::StartScreenShare`]. Needs
    /// [`Self::with_screen_sinks`] too.
    #[must_use]
    pub fn with_screen_backends(mut self, backends: ScreenBackends) -> Self {
        self.screen_backends = Some(backends);
        self
    }

    /// The sinks to start a share with (picture, audio), when the call has a pipeline for them.
    #[must_use]
    pub fn screen_sinks(&self) -> Option<(VideoFrameSink, AudioFrameSink)> {
        self.screen_sinks.clone()
    }

    /// Takes over a started share. A share already held is returned so the caller can stop it.
    pub const fn adopt_share(&mut self, share: ScreenShare) -> Option<ScreenShare> {
        self.share.replace(share)
    }

    /// Ends what a reconnect could not put back: without the screen track the whole share ends,
    /// without only its audio the picture goes on. The end is reported in
    /// [`ControlsStatus::screen_error`]. Returns whether anything ended.
    pub async fn end_share_if_not_restored<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> bool
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        let failed = session.take_republish_failed();
        let Some(share) = self.share.as_mut() else {
            return false;
        };
        if failed.contains(&TrackKind::Screen) {
            self.stop_share(session, ShareEnd::ReconnectLost).await;
            self.screen_error = Some(
                "the screen share ended: it could not be restored after reconnecting".to_owned(),
            );
            return true;
        }
        if failed.contains(&TrackKind::ScreenAudio) && share.audio().is_some() {
            if let Err(error) = share.stop_audio(session).await {
                tracing::warn!(%error, "the share audio did not stop cleanly");
            }
            self.indicator.audio_ended();
            self.screen_error = Some(
                "the screen share continues without audio: it could not be restored after reconnecting"
                    .to_owned(),
            );
            return true;
        }
        false
    }

    /// Ends the share if its source has gone (the window closed, the portal session or the
    /// `PipeWire` stream ended): stops the capture and unpublishes the screen tracks, and the
    /// call stays up. A source that says why it ended (OBS began sending B-frames) has its
    /// reason put in [`ControlsStatus::screen_error`]. Returns whether a share ended, so the
    /// caller can report.
    pub async fn end_share_if_gone<M, G, S>(&mut self, session: &mut CallSession<M, G, S>) -> bool
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        let Some(reason) = self.share.as_ref().and_then(ScreenShare::poll_end) else {
            return false;
        };
        let notice = self.share.as_ref().and_then(ScreenShare::end_notice);
        self.stop_share(session, reason).await;
        if let Some(notice) = notice {
            self.screen_error = Some(format!("the share ended: {notice}"));
        }
        true
    }

    async fn stop_share<M, G, S>(&mut self, session: &mut CallSession<M, G, S>, reason: ShareEnd)
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        self.indicator.clear();
        self.share_audio_choices.clear();
        self.follower.reset();
        // A stream share asked for and not yet live is withdrawn; its source stays on standby.
        if let Some(streams) = self.streams.as_mut() {
            streams.withdraw();
        }
        if let Some(share) = self.share.take()
            && let Err(error) = share.stop(session, reason).await
        {
            tracing::warn!(%error, ?reason, "the screen share did not stop cleanly");
        }
        if let Some(tap) = &self.media {
            tap.share_ended();
        }
    }

    /// Asks the platform what to share and shares it: the indicator goes up, then the video
    /// track is published, then the share's audio when the source carries any. Does nothing
    /// while a share is live or a stream share waits. A share audio that will not start leaves the share without audio.
    ///
    /// # Errors
    /// [`ControlsError`] when the call has no screen capture, the user cancels the picker, the
    /// platform refuses or the transport refuses. Nothing keeps capturing after an error.
    pub async fn start_screen_share<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        // One share at a time: a stream waiting for its first picture counts.
        if self.share.is_some() || self.streams.as_ref().is_some_and(StreamShares::waiting) {
            return Ok(());
        }
        let (Some(backends), Some((video_sink, audio_sink))) =
            (self.screen_backends.clone(), self.screen_sinks())
        else {
            return Err(ControlsError::ScreenUnavailable);
        };
        let source = match pick_source(&*backends.capture)
            .await
            .map_err(ControlsError::ScreenPick)?
        {
            PickOutcome::Chosen(source) => source,
            PickOutcome::Cancelled => return Err(ControlsError::ScreenCancelled),
        };
        // Up before the first frame: the user is told what goes out before it does.
        let scope = backends.audio.scope_for(&source);
        let mut choices = backends.audio.choices(&source);
        if scope != AudioScope::NoAudio && !choices.contains(&scope) {
            choices.insert(0, scope.clone());
        }
        self.share_audio_choices = choices;
        self.indicator
            .show(ShareIndicator::for_share(source.clone(), scope));
        let mut share =
            match ScreenShare::start(&*backends.capture, session, source, video_sink).await {
                Ok(share) => share,
                Err(error) => {
                    self.indicator.clear();
                    self.share_audio_choices.clear();
                    return Err(ControlsError::ScreenStart(error));
                }
            };
        match audio::start(&*backends.audio, session, &self.indicator, audio_sink).await {
            Ok(Some(share_audio)) => share.attach_audio(share_audio),
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "the screen share continues without audio");
                // The indicator promised audio; none is published, so it must say so.
                if let Some(shown) = self.indicator.current().cloned() {
                    self.indicator.show(shown.without_audio());
                }
            }
        }
        self.share = Some(share);
        self.follower.reset();
        Ok(())
    }

    /// Opens the stream provider and shows what will go out. The share goes live on a later
    /// [`Self::start_stream_share_if_ready`]. Nothing to do while a share is live or a stream
    /// already waits.
    ///
    /// # Errors
    /// [`ControlsError::StreamUnavailable`] without a provider; [`ControlsError::StreamOpen`]
    /// when it is turned off or cannot listen. Nothing is shown or listening after an error.
    pub async fn start_stream_share(&mut self) -> Result<(), ControlsError> {
        let Some(streams) = self.streams.as_mut() else {
            return Err(ControlsError::StreamUnavailable);
        };
        if self.share.is_some() || streams.waiting() {
            return Ok(());
        }
        streams.open().await.map_err(ControlsError::StreamOpen)?;
        self.indicator
            .show(ShareIndicator::for_stream(streams.name()));
        Ok(())
    }

    /// Publishes a waiting stream share once the stream has sent a picture, or reports the
    /// stream ending or the call refusing it in [`ControlsStatus::screen_error`]. Returns
    /// whether anything changed, so the caller can report.
    pub async fn start_stream_share_if_ready<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> bool
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        let Some(streams) = self.streams.as_mut() else {
            return false;
        };
        if self.share.is_none() {
            // Listen for the whole call, so the stream can connect before or after the ask.
            streams.standby().await;
        }
        let writer = session.media_writer();
        let screen = self.screen_sinks.as_ref().map(|(video, _)| video.clone());
        let name = streams.name().to_owned();
        match streams.poll_start(session, writer, screen).await {
            StreamStep::Idle | StreamStep::Waiting => false,
            StreamStep::Started(share) => {
                self.share = Some(share);
                self.screen_error = None;
                true
            }
            StreamStep::Ended(end) => {
                self.indicator.clear();
                self.screen_error = Some(format!("{name} ended before sharing: {end}"));
                true
            }
            StreamStep::Failed(error) => {
                self.indicator.clear();
                self.screen_error = Some(error_chain(&ControlsError::StreamStart(error)));
                true
            }
        }
    }

    /// Switches what the live share's audio carries: the old audio stops, the indicator shows
    /// `scope`, then the new audio starts. Nothing to do without a share, or when the share
    /// already carries `scope`.
    ///
    /// # Errors
    /// [`ControlsError::ShareAudioNotOffered`] for a scope not in the choices, before anything
    /// stops; [`ControlsError::ShareAudio`] when the new audio will not start, and the share then
    /// goes on without audio and the choices are read again.
    pub async fn set_share_audio<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
        scope: AudioScope,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        let (Some(backends), Some((_, audio_sink))) =
            (self.screen_backends.clone(), self.screen_sinks())
        else {
            return Err(ControlsError::ScreenUnavailable);
        };
        let (Some(share), Some(shown)) = (self.share.as_mut(), self.indicator.current().cloned())
        else {
            return Ok(());
        };
        if audio::scope_shown(&shown).unwrap_or(AudioScope::NoAudio) == scope {
            return Ok(());
        }
        if scope != AudioScope::NoAudio && !self.share_audio_choices.contains(&scope) {
            return Err(ControlsError::ShareAudioNotOffered { scope });
        }
        self.follower.reset();
        if let Err(error) = share.stop_audio(session).await {
            tracing::warn!(%error, "the old share audio did not stop cleanly");
        }
        // Shown before the new audio starts, so the user is told before it goes out.
        self.indicator.show(shown.with_audio(scope));
        match audio::start(&*backends.audio, session, &self.indicator, audio_sink).await {
            Ok(Some(share_audio)) => share.attach_audio(share_audio),
            Ok(None) => {}
            Err(error) => {
                self.indicator.audio_ended();
                // The stream may be gone: a browser replaces a tab's stream when it reloads.
                self.share_audio_choices = share
                    .source()
                    .map(|source| backends.audio.choices(source))
                    .unwrap_or_default();
                return Err(ControlsError::ShareAudio(error));
            }
        }
        Ok(())
    }

    /// One poll of "Follow active tab": while it is on and the share carries one stream of an
    /// application, moves the share's audio to the stream of that application that is playing,
    /// under the same published track. A stream that will not capture leaves the old one
    /// playing. Run on the call's 1 s tick; returns whether the share moved.
    pub async fn follow_share_audio(&mut self, now: Duration) -> bool {
        if !self.follow_active_tab {
            return false;
        }
        let (Some(backends), Some((_, sink))) = (self.screen_backends.clone(), self.screen_sinks())
        else {
            return false;
        };
        let (Some(share), Some(shown)) = (self.share.as_mut(), self.indicator.current().cloned())
        else {
            return false;
        };
        let Some(current) = audio::scope_shown(&shown).filter(|scope| key_of(scope).is_some())
        else {
            self.follower.reset();
            return false;
        };
        let Some(source) = share.source() else {
            return false;
        };
        #[cfg(not(target_arch = "wasm32"))]
        let activity = playing_streams(&backends.audio, source).await;
        #[cfg(target_arch = "wasm32")]
        let activity = backends.audio.stream_activity(source);
        let Some(switch) = self.follower.observe(&current, &activity, now) else {
            return false;
        };
        let Some(share_audio) = share.audio_mut() else {
            return false;
        };
        for stream in &activity {
            if !self.share_audio_choices.contains(&stream.scope) {
                self.share_audio_choices.push(stream.scope.clone());
            }
        }
        // Shown before the new stream is captured, so the user is told before it goes out.
        self.indicator
            .show(shown.clone().with_audio(switch.to.clone()));
        match share_audio
            .switch_capture(&*backends.audio, switch.to.clone(), sink)
            .await
        {
            Ok(()) => {
                tracing::info!(
                    from = key_of(&current),
                    to = key_of(&switch.to),
                    reason = ?switch.reason,
                    "share audio followed the playing stream"
                );
                true
            }
            Err(error) => {
                self.indicator.show(shown);
                self.follower.reset();
                tracing::warn!(
                    to = key_of(&switch.to),
                    error = failure_label(&error),
                    "share audio could not follow the playing stream"
                );
                false
            }
        }
    }

    /// Ends the share the user started. Nothing to do when none is live.
    pub async fn stop_screen_share<M, G, S>(&mut self, session: &mut CallSession<M, G, S>)
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        self.stop_share(session, ShareEnd::UserStopped).await;
    }

    /// Points the media pipeline at the session's current transport. Cheap, so the call loop
    /// repeats it and a reconnect's new transport is picked up.
    pub fn sync_media<M, G, S>(&self, session: &CallSession<M, G, S>)
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        if let Some(tap) = &self.media {
            tap.bind(session.media_writer());
        }
    }

    /// Adds the media pipeline's counters to `stats`.
    pub fn add_media_stats(&self, stats: &mut TransportStats) {
        if let Some(tap) = &self.media {
            tap.add_stats(stats);
        }
    }

    #[must_use]
    pub fn status(&self) -> ControlsStatus {
        ControlsStatus {
            microphone_live: self.microphone.live(),
            camera_live: self.camera_source.live(),
            screen_live: self.share.is_some(),
            screen_indicator: self.indicator.current().cloned(),
            screen_error: self.screen_error.clone(),
            follow_active_tab: self.follow_active_tab,
            stream_waiting: self.streams.as_ref().is_some_and(StreamShares::waiting),
            stream_offered: self.streams.is_some(),
            stream_transcoded: self
                .share
                .as_ref()
                .is_some_and(|share| share.feed_label() == "transcode"),
            // A stream brings its own mix: there is nothing to choose.
            screen_audio_choices: if self.share.as_ref().is_some_and(|s| s.source().is_some()) {
                std::iter::once(AudioScope::NoAudio)
                    .chain(self.share_audio_choices.iter().cloned())
                    .collect()
            } else {
                Vec::new()
            },
            microphone_device: self.microphone.device.clone(),
            camera_device: self.camera_source.device.clone(),
            microphones: self.microphones.clone(),
            cameras: self.cameras.clone(),
        }
    }

    /// Looks up the microphones and cameras. A kind the platform will not list is left empty
    /// and logged; nothing that is capturing changes.
    pub async fn list_devices(&mut self) {
        self.microphones = self.audio.list_inputs().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "listing microphones failed");
            Vec::new()
        });
        self.cameras = self.camera.list().await.unwrap_or_else(|error| {
            tracing::warn!(%error, "listing cameras failed");
            Vec::new()
        });
        tracing::info!(
            microphones = self.microphones.len(),
            cameras = self.cameras.len(),
            "devices listed"
        );
    }

    /// Starts capture for every local track the session published on join, so what is sent
    /// matches what the session lists. A track whose capture fails is unpublished again.
    ///
    /// # Errors
    /// The first failure; the other source is still attempted first.
    pub async fn begin<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        // Before any capture starts, so the first frames have somewhere to go.
        self.sync_media(session);
        let published = |kind| session.published().iter().any(|(k, _)| *k == kind);
        let (want_mic, want_camera) = (
            published(TrackKind::Microphone),
            published(TrackKind::Camera),
        );
        let mut first = None;
        if want_mic && let Err(error) = self.start_microphone(session).await {
            // A track nobody captures for would send silence; take it down.
            let cleanup = unpublish(session, TrackKind::Microphone).await.err();
            first = Some(error);
            first = first.or(cleanup);
        }
        if want_camera && let Err(error) = self.start_camera(session).await {
            let cleanup = unpublish(session, TrackKind::Camera).await.err();
            first = first.or(Some(error)).or(cleanup);
        }
        first.map_or(Ok(()), Err)
    }

    /// Mutes or unmutes: stops or starts microphone capture and its track. The call stays up.
    ///
    /// # Errors
    /// [`ControlsError`] when the device will not open or the transport refuses; the
    /// microphone is then not live.
    pub async fn set_muted<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
        muted: bool,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        if muted {
            self.stop_microphone(session).await
        } else {
            self.start_microphone(session).await
        }
    }

    /// Turns the camera on or off: starts or stops capture and its track.
    ///
    /// # Errors
    /// As [`Self::set_muted`].
    pub async fn set_camera_on<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
        on: bool,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        if on {
            self.start_camera(session).await
        } else {
            self.stop_camera(session).await
        }
    }

    /// Switches the microphone to `device`. While muted this only remembers the choice for
    /// the next unmute. While live the new device opens first; if it fails the old one keeps
    /// running. Then the track is republished.
    ///
    /// # Errors
    /// [`ControlsError`]; after a failed republish the microphone is not live.
    pub async fn change_microphone<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
        device: Option<String>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        if !self.microphone.live() {
            self.microphone.device = device;
            return Ok(());
        }
        let capture = open_microphone(&self.audio, &self.audio_sink, device.clone()).await?;
        // Unpublish first so a failed switch does not leave two tracks sending.
        unpublish(session, TrackKind::Microphone).await?;
        self.microphone = Source {
            device,
            capture: Some(capture),
        };
        self.publish_or_stop_microphone(session).await
    }

    /// Switches the camera to `device`; see [`Self::change_microphone`].
    ///
    /// # Errors
    /// As [`Self::change_microphone`].
    pub async fn change_camera<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
        device: Option<String>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        if !self.camera_source.live() {
            self.camera_source.device = device;
            return Ok(());
        }
        let capture = open_camera(&self.camera, &self.video_sink, device.clone()).await?;
        unpublish(session, TrackKind::Camera).await?;
        self.camera_source = Source {
            device,
            capture: Some(capture),
        };
        self.publish_or_stop_camera(session).await
    }

    /// Stops both captures, then leaves through [`CallSession::leave`].
    ///
    /// # Errors
    /// [`ControlsError::Leave`] when there is nothing to leave; the captures are stopped
    /// regardless.
    pub async fn leave<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
        now: Duration,
    ) -> Result<LeaveReport, ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        self.microphone.capture = None;
        self.camera_source.capture = None;
        self.stop_share(session, ShareEnd::UserStopped).await;
        if let Some(streams) = self.streams.as_mut() {
            streams.cancel().await;
        }
        session.leave(now).await.map_err(ControlsError::Leave)
    }

    /// Runs one request. Only [`CallControlRequest::Leave`] yields a report.
    ///
    /// # Errors
    /// Whatever the control behind `request` returns.
    pub async fn apply<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
        request: CallControlRequest,
        now: Duration,
    ) -> Result<Option<LeaveReport>, ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        match request {
            CallControlRequest::SetMuted(muted) => self.set_muted(session, muted).await,
            CallControlRequest::SetCameraOn(on) => self.set_camera_on(session, on).await,
            CallControlRequest::ChangeMicrophone(device) => {
                self.change_microphone(session, device).await
            }
            CallControlRequest::ChangeCamera(device) => self.change_camera(session, device).await,
            CallControlRequest::ListDevices => {
                self.list_devices().await;
                Ok(())
            }
            CallControlRequest::StartScreenShare => {
                let started = self.start_screen_share(session).await;
                self.screen_error = started.as_ref().err().map(error_chain);
                started
            }
            CallControlRequest::StartStreamShare => {
                let started = self.start_stream_share().await;
                self.screen_error = started.as_ref().err().map(error_chain);
                if started.is_ok() {
                    // A stream already connected on standby goes live now, not a tick later.
                    self.start_stream_share_if_ready(session).await;
                }
                started
            }
            CallControlRequest::SetShareAudio(scope) => {
                let switched = self.set_share_audio(session, scope).await;
                self.screen_error = switched.as_ref().err().map(error_chain);
                switched
            }
            CallControlRequest::SetFollowActiveTab(on) => {
                self.follow_active_tab = on;
                self.follower.reset();
                Ok(())
            }
            CallControlRequest::StopScreenShare => {
                self.screen_error = None;
                self.stop_screen_share(session).await;
                Ok(())
            }
            CallControlRequest::SetVolume { user_id, percent } => {
                session.set_volume(&user_id, percent);
                Ok(())
            }
            CallControlRequest::SetShareVolume { user_id, percent } => {
                session.set_share_volume(&user_id, percent);
                Ok(())
            }
            CallControlRequest::WatchShare { user_id, watched } => {
                session.watch_share(&user_id, watched).await;
                Ok(())
            }
            // The call owner runs it against the session (`CallSession::network_changed`);
            // there is nothing for the controls themselves to do.
            CallControlRequest::NetworkChanged => Ok(()),
            CallControlRequest::Leave => return self.leave(session, now).await.map(Some),
        }
        .map(|()| None)
    }

    async fn start_microphone<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        if !self.microphone.live() {
            let capture = open_microphone(
                &self.audio,
                &self.audio_sink,
                self.microphone.device.clone(),
            )
            .await?;
            self.microphone.capture = Some(capture);
        }
        self.publish_or_stop_microphone(session).await
    }

    async fn stop_microphone<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        // Capture first: the audio must stop even if the transport then refuses.
        self.microphone.capture = None;
        unpublish(session, TrackKind::Microphone).await
    }

    async fn publish_or_stop_microphone<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        let published = publish(session, TrackKind::Microphone).await;
        if published.is_err() {
            self.microphone.capture = None;
        }
        published
    }

    async fn start_camera<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        if !self.camera_source.live() {
            let capture = open_camera(
                &self.camera,
                &self.video_sink,
                self.camera_source.device.clone(),
            )
            .await?;
            self.camera_source.capture = Some(capture);
        }
        self.publish_or_stop_camera(session).await
    }

    async fn stop_camera<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        self.camera_source.capture = None;
        unpublish(session, TrackKind::Camera).await
    }

    async fn publish_or_stop_camera<M, G, S>(
        &mut self,
        session: &mut CallSession<M, G, S>,
    ) -> Result<(), ControlsError>
    where
        M: CallMediaBackend,
        G: SfuGrantProvider,
        S: MembershipPort,
    {
        let published = publish(session, TrackKind::Camera).await;
        if published.is_err() {
            self.camera_source.capture = None;
        }
        published
    }
}

/// An error and its causes on one line, for a status the UI or a harness reads.
fn error_chain(error: &ControlsError) -> String {
    let mut text = error.to_string();
    let mut cause = std::error::Error::source(error);
    while let Some(inner) = cause {
        text.push_str(": ");
        text.push_str(&inner.to_string());
        cause = std::error::Error::source(inner);
    }
    text
}

/// Which streams of `source` play, asked off the call loop: listing them waits on the sound
/// server.
#[cfg(not(target_arch = "wasm32"))]
async fn playing_streams(
    backend: &Arc<dyn ShareAudioBackend>,
    source: &elementium_platform::ShareSource,
) -> Vec<elementium_platform::StreamActivity> {
    let (backend, source) = (Arc::clone(backend), source.clone());
    tokio::task::spawn_blocking(move || backend.stream_activity(&source))
        .await
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "listing the playing streams did not finish");
            Vec::new()
        })
}

/// Why following failed, without the scope: its name holds the tab's title.
const fn failure_label(error: &audio::ShareAudioStartError) -> &'static str {
    use elementium_platform::ShareAudioError;
    match error {
        audio::ShareAudioStartError::IndicatorNotShown => "indicator_not_shown",
        audio::ShareAudioStartError::ScopeNotOffered { .. } => "scope_not_offered",
        audio::ShareAudioStartError::Publish(_) => "publish",
        audio::ShareAudioStartError::Capture { source, .. } => match source {
            ShareAudioError::Cancelled => "cancelled",
            ShareAudioError::PermissionDenied => "permission_denied",
            ShareAudioError::ScopeUnavailable { .. } => "stream_unavailable",
            ShareAudioError::Backend { .. } => "backend",
        },
    }
}

async fn publish<M, G, S>(
    session: &mut CallSession<M, G, S>,
    track: TrackKind,
) -> Result<(), ControlsError>
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    session
        .publish(track)
        .await
        .map(|_id| ())
        .map_err(|source| ControlsError::Session {
            operation: "publish",
            track,
            source,
        })
}

async fn unpublish<M, G, S>(
    session: &mut CallSession<M, G, S>,
    track: TrackKind,
) -> Result<(), ControlsError>
where
    M: CallMediaBackend,
    G: SfuGrantProvider,
    S: MembershipPort,
{
    session
        .unpublish(track)
        .await
        .map_err(|source| ControlsError::Session {
            operation: "unpublish",
            track,
            source,
        })
}

async fn open_microphone<A: AudioDevices>(
    audio: &A,
    sink: &AudioFrameSink,
    device: Option<String>,
) -> Result<CaptureHandle, ControlsError> {
    audio
        .start_capture(device.clone(), sink.clone())
        .await
        .map_err(|source| ControlsError::Microphone { device, source })
}

async fn open_camera<C: CameraBackend>(
    camera: &C,
    sink: &VideoFrameSink,
    device: Option<String>,
) -> Result<CaptureHandle, ControlsError> {
    camera
        .start(device.clone(), sink.clone())
        .await
        .map_err(|source| ControlsError::Camera { device, source })
}
