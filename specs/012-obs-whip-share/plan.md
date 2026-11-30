# Implementation Plan: Share OBS Output Over WHIP

**Branch**: `012-obs-whip-share` | **Date**: 2026-11-30 | **Spec**: [spec.md](./spec.md)

**Input**: Feature specification from `/specs/012-obs-whip-share/spec.md`

## Summary

OBS streams its GPU-encoded program output to a loopback WHIP endpoint inside Photon.
Photon accepts it with a second, receive-only str0m `Rtc`, takes the whole frames str0m
already depacketises (`Event::MediaData`), and writes them through the call's existing
`MediaWriter` as the `Screen` and `ScreenAudio` tracks. Nothing is decoded or re-encoded
when the call accepts H.264; E2EE, packetisation and pacing are the existing send path.

Reading the code settled the shape:

- The send side already takes **encoded** frames. `MediaWriter::write(TrackKind,
  PlaintextMedia)` is fed by the encode workers in `call/media_pipeline.rs`; an encoded
  source can write to the same writer and skip the pipeline. Keyframe asks already arrive
  per track (`MediaWriter::take_keyframe_request`).
- What is missing is a way to **publish a track with a codec and size the caller
  dictates**. `LiveKitMediaSession::publish` picks the codec itself (`publish_codec`, which
  prefers H.264 only when a hardware encoder exists) and a size from
  `initial_video_size`. Passthrough needs "publish Screen as H.264 at 1920×1080", or the
  SFU announces VP8 and receivers drop every frame.
- Today a share is always **captured**: `ScreenShare` owns a `CaptureHandle` from a
  `ScreenCaptureBackend`, and the OS portal is the picker. OBS is a second kind of share
  feed, so `ScreenShare` gets a feed trait object rather than a growing `match`
  (constitution VI, compose don't branch).
- Photon has **no settings screen**. Prefs are small JSON files under the data dir
  (`ui/panel_sizes.rs` is the model). OBS settings go in their own prefs file, and the
  controls live where the feature is used: a share menu on the call bar with an OBS setup
  card (see research R6).

## Technical Context

**Language/Version**: Rust, workspace 2024 edition, strict deny-lints (see constitution "Rust Standards")

**Primary Dependencies**: `str0m` 0.26 (already used; receive side and SDP answer),
`httparse` (already in the lockfile; request line and headers only), `subtle` (already in
the lockfile; constant-time token compare), `h264-reader` (new, pure Rust: SPS for size and
profile, see research R3), `tokio` (listener), existing `elementium-codec` hardware probe
for the fallback encoder, `SecretStore` for the token

**Storage**: `obs_whip.json` prefs (enabled, port) in the app data dir; token in the keyring
via `SecretStore`

**Testing**: `cargo test --workspace`; a str0m-based WHIP client harness in
`crates/elementium-webrtc/tests/whip_ingest.rs`; `cargo fuzz` targets for the HTTP front
end and the slice-type sniffer; manual run with real OBS (quickstart.md)

**Target Platform**: native desktop (Linux first, then each OS as its sandbox lands, per
the decoder-sandbox policy). Not wasm: a page cannot listen on a port; the feature is
compiled out there.

**Project Type**: desktop application (Bevy UI, Rust media/WebRTC workspace)

**Performance Goals**: spec SC-1..SC-6. The passthrough path does no per-frame work
beyond str0m's depacketisation, one `Vec` move into `PlaintextMedia`, and the existing
encrypt/packetise.

**Constraints**: no new `unsafe`; no listening socket unless enabled **and** picked in a
call; bounded queues; secrets never logged (constitution IV: the token is a secret).

**Scale/Scope**: one WHIP session at a time; one share per user (unchanged)

## Constitution Check

| Principle | How this plan meets it |
| --- | --- |
| I. Errors name their cause | `WhipError` variants per refusal (auth, conflict, limits, codec gate with the reason, port busy); every `#[source]` kept |
| II. Instrumentation | spans for session lifecycle; metrics listed in spec; codec-gate refusals carry the reason as a field; tests assert the signals |
| III. Tests first, shown failing | tasks.md orders each test before its code; the harness test is written first and fails on a missing endpoint |
| IV. Secrets never reach the log | token type wraps `SecretString`-style, `Debug` redacts; the WHIP URL shown in UI omits it; tests grep captured logs for the token |
| V. Diagnosis precedes fix | n/a (feature); fallback reasons are logged before the switch |
| VI. Easy to change | `EncodedShareSource` trait in `elementium-platform` with a fake; `WhipIngest` is the one implementation, chosen at the single wiring point (`call/real.rs`); `ShareFeed` trait object instead of a `match` in `ScreenShare`; new dep recorded in research.md |
| VII. Current protocol | WHIP per RFC 9725; LiveKit publish unchanged except codec/size dictated by caller |
| Rust standards | no `#[allow]` planned; HTTP and SDP handling split into small functions to stay under 100 lines |

Gate: **pass**. No violations to justify.

## Design

### New seams

1. **`elementium-platform::encoded_share`**
   - `EncodedShareSource` trait: `codec() -> VideoCodec`, `size() -> Option<(u32,u32)>`,
     `next() -> BoxFuture<Option<EncodedMedia>>` (video or audio frame, or `None` at end),
     `request_keyframe()`, `stop()`.
   - `EncodedMedia { track: TrackKind, keyframe: bool, data: PlaintextMedia }`.
   - `FakeEncodedShareSource` (can refuse, can end, can stall) for app tests.
2. **`MediaSession::publish_with(track, PublishSpec)`** where `PublishSpec { codec:
   Option<VideoCodec>, size: Option<(u32,u32)> }`. The existing `publish(track)` becomes
   `publish_with(track, PublishSpec::default())`. LiveKit honours a dictated codec only
   when `room.publish_codecs()` allows it, else returns
   `SessionError::CodecNotAllowed` so the caller takes the fallback.
3. **`ShareFeed`** (app, `share/feed.rs`): what keeps a share's video flowing. Two
   implementations: `CapturedFeed` (today's `CaptureHandle`) and `PassthroughFeed` (a task
   that pumps an `EncodedShareSource` into the `MediaWriter` and forwards keyframe asks).
   `TranscodeFeed` (fallback) decodes in the sandboxed decoder and pushes pictures into
   the existing screen sink, so the pipeline's encoder (hardware when available) does the
   rest.

### WHIP ingest (`elementium-webrtc::whip`, feature `whip-ingest`, not on wasm)

- `whip/http.rs`: tokio `TcpListener` on `127.0.0.1:port` and `[::1]:port`; per
  connection read with 5 s timeout into a bounded buffer; `httparse` for the head
  (≤ 8 KB, ≤ 32 headers); body by `Content-Length` (≤ 64 KB, `application/sdp`);
  routes: `POST /whip` → 201 + `Location: /whip/<session>` + `ETag`; `DELETE
  /whip/<session>` → 200; `PATCH` → 405; `OPTIONS` → 204 with `Accept-Post`; others 404.
  `Authorization: Bearer` checked with `subtle::ConstantTimeEq` before the body is read.
- `whip/session.rs`: one str0m `Rtc` (ICE-lite, receive-only, H.264 + Opus only), one UDP
  socket on `127.0.0.1:0`, host candidate on loopback. Drives the str0m poll loop like
  `peer_connection.rs`; turns `Event::MediaData` into `EncodedMedia`; `request_keyframe`
  → `KeyframeRequestKind::Pli`, rate-limited 500 ms; ends on DELETE, ICE disconnect, or
  10 s without media.
- `whip/gate.rs`: SDP-level gate (H.264 packetization-mode=1, Opus), SPS gate via
  `h264-reader` (size; profile), and a slice-type sniffer that ends the session with
  `CodecGate::BFrames` on the first B-slice (cheaper and more reliable than trusting
  `max_num_reorder_frames`, research R4).
- `WhipIngest` implements `EncodedShareSource` and exposes `state()`
  (`Waiting | Live { codec, size, fps, kbps } | Ended(reason)`) for the share card.

### App wiring

- `obs/prefs.rs`: `ObsWhipPrefs { enabled: bool (default true), port: u16 (default
  8189) }`, JSON, same load/save pattern as `panel_sizes.rs`; token in `SecretStore`,
  generated on first use (32 bytes from `getrandom`, base64url), regenerate on request.
- `call/controls.rs`: `start_obs_share(session)` beside `start_screen_share`: arm
  `WhipIngest`, show indicator "Waiting for OBS", publish on first keyframe with the
  dictated codec and size, adopt a `PassthroughFeed`; on `CodecNotAllowed` or a
  mid-call regression, swap to `TranscodeFeed` and mark the indicator "transcode".
- UI: the call bar's share button gets a menu ("Screen or window", "OBS"). The OBS item
  opens the **OBS setup card**: WHIP URL and token with copy buttons, regenerate, port
  field, on/off switch, live status, the echo warning. When off, the menu item reads
  "OBS (off)" and opens the same card with the switch, so it can be turned back on.
- Self-view: "Live from OBS" card with size, fps, bitrate; "Show preview" toggle decodes
  through the remote-share path (off by default).

### Fallback (spec outcome 6)

`TranscodeFeed` decodes OBS's H.264 in the spec 010 decoder (sandboxed where the OS has
it, otherwise the fallback rules of spec 010 apply) and feeds `VideoPicture`s into the
screen sink. The screen encoder is chosen by `elementium_codec::hardware::best_backend`
for the codec the room allows, so encoding is hardware whenever the GPU has an encoder
for that codec and software only when none exists or it fails to start. Opus passes
through unchanged in both modes.

## Project Structure

### Documentation (this feature)

```text
specs/012-obs-whip-share/
├── spec.md
├── plan.md
├── research.md
├── data-model.md
├── quickstart.md
├── contracts/
│   ├── whip-endpoint.md
│   └── rust-seams.md
└── tasks.md
```

### Source Code

```text
crates/elementium-platform/src/
├── encoded_share.rs          # EncodedShareSource, EncodedMedia, fake
└── call_media.rs             # PublishSpec, publish_with, CodecNotAllowed

crates/elementium-webrtc/src/
├── whip/mod.rs               # WhipIngest (EncodedShareSource impl), state
├── whip/http.rs              # loopback listener, bounded HTTP front end
├── whip/session.rs           # receive-only str0m Rtc, keyframe forwarding
├── whip/gate.rs              # SDP, SPS and B-slice gates
└── engine.rs                 # publish_with honours a dictated codec/size
crates/elementium-webrtc/tests/whip_ingest.rs
crates/elementium-webrtc/fuzz/                 # http_head, slice_sniffer, sps targets

crates/elementium-app/src/
├── obs/prefs.rs              # ObsWhipPrefs + token in SecretStore
├── share/feed.rs             # ShareFeed: Captured, Passthrough, Transcode
├── share/publish.rs          # ScreenShare holds a ShareFeed
├── call/controls.rs          # start_obs_share
├── call/real.rs              # wiring point: WhipIngest on native only
└── ui/obs_setup.rs           # share menu item + OBS setup card + self-view card
```

**Structure Decision**: WHIP lives in `elementium-webrtc` because it is the crate that
owns str0m; the app sees only the platform trait. The UI card is one module.

## Complexity Tracking

None.
