# Contract: Rust seams

## `elementium_platform::encoded_share`

```rust
pub struct EncodedMedia {
    pub track: TrackKind,      // Screen or ScreenAudio
    pub keyframe: bool,
    pub data: PlaintextMedia,
}

pub trait EncodedShareSource: MaybeSend + MaybeSync {
    /// Codec of the video it delivers; known once the offer is accepted.
    fn video_codec(&self) -> VideoCodec;
    /// Coded size from the SPS; `None` before the first keyframe.
    fn size(&self) -> Option<(u32, u32)>;
    /// Next frame, or `None` once the source has ended (see `end_reason`).
    fn next(&self) -> BoxFuture<'_, Option<EncodedMedia>>;
    /// Ask the far end for a keyframe. Cheap; coalesced and rate-limited inside.
    fn request_keyframe(&self);
    /// Why it ended, once `next` has returned `None`.
    fn end_reason(&self) -> Option<EncodedShareEnd>;
    /// Stop and release the socket.
    fn stop(&self) -> BoxFuture<'_, ()>;
}
```

The fake (`FakeEncodedShareSource`) replays a list of `EncodedMedia`, can end with any
`EncodedShareEnd`, and counts keyframe requests.

## `elementium_platform::call_media`

```rust
#[derive(Default)]
pub struct PublishSpec { pub codec: Option<VideoCodec>, pub size: Option<(u32, u32)> }

trait MediaSession {
    fn publish_with(&self, track: TrackKind, spec: PublishSpec)
        -> BoxFuture<'_, Result<TrackId, SessionError>>;
    // `publish(track)` keeps its signature and calls `publish_with(track, Default)`.
}

enum SessionError { /* … */ CodecNotAllowed { codec: VideoCodec } }
```

## `elementium_app::share::feed`

```rust
pub trait ShareFeed: Send {
    fn label(&self) -> &'static str;               // "captured" | "passthrough" | "transcode"
    fn poll_end(&mut self) -> Option<ShareEnd>;
    fn stop(self: Box<Self>) -> BoxFuture<'static, Result<(), ShareStopError>>;
}
```
