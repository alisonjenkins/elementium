# Contract: Platform back-end traits

**Satisfies**: FR-003, FR-011, FR-018, FR-018a, FR-019, FR-021, FR-022 · **Date**: 2026-11-25

Every platform-specific capability is a Rust trait in one crate, `elementium-platform`,
that depends on nothing platform-specific. Each platform supplies implementations; the
rest of the app depends only on the traits. Adding Windows or macOS is new
implementations of these traits, with no change to callers (Alison, 2026-11-25).

Shapes below are the contract: method names, ownership and error types. Exact signatures
are settled in the tasks, under the workspace lints.

## Rules for every trait

1. **One error enum per trait surface**, one variant per distinct failure, each carrying
   its source (constitution I). The existing `ScreenCapturer`, which returns the shared
   `ElementiumError`, is migrated to this rule rather than copied.
2. **Capabilities are queried, not assumed.** Each trait has a `capabilities()` that
   returns what this implementation can do (for example, `ScreenCaptureCaps { windows:
   bool, app_audio: bool }`). The UI and FR-020 messaging read capabilities and never
   branch on target OS.
3. **Selection happens once, at startup**, in the app crate's `PlatformBackends`
   builder, under `cfg(target_os = ...)` / `cfg(target_arch = "wasm32")`. No `cfg` appears
   anywhere else in call, share or UI code.
4. **Async where the platform is async.** Methods that can block on a portal, a picker or a
   device return futures. Futures are `Send` on native and not on wasm. This is expressed
   with a `MaybeSend` alias in `elementium-platform`, not by duplicating the trait.
5. **A declining implementation says so.** When `start` is refused (user cancelled the
   picker, permission denied) that is a variant (`Cancelled`, `PermissionDenied`), never
   an `Ok` with nothing in it (constitution II).
6. **A fake implementation exists for every trait**, for tests. A fake is no more
   permissive than the real thing (constitution III): if the real one can refuse, the fake
   can be told to refuse.

## Traits

### `ScreenCaptureBackend`

Enumerate and capture monitors and windows.

- `capabilities() -> ScreenCaptureCaps`
- `pick(request: PickRequest) -> Result<ShareSource, PickError>`: the platform picker
  (portal on Linux, `getDisplayMedia` on web)
- `start(source, sink: VideoFrameSink) -> Result<CaptureHandle, CaptureStartError>`
- `CaptureHandle::stop()`. Drop also stops it; a stop that fails is logged at the point of
  discard (constitution I, `Drop` exception).

| Platform | Implementation |
|---|---|
| Linux | `elementium-screen` Wayland (XDG ScreenCast portal → PipeWire) and X11 |
| Web | `getDisplayMedia` through `web-sys` |
| Steam Frame | none (`capabilities()` reports nothing available) |
| Windows / macOS | later: Windows.Graphics.Capture / ScreenCaptureKit |

### `ShareAudioBackend`

Capture the audio that goes with a share.

- `capabilities() -> ShareAudioCaps { application: bool, system_mix: bool }`
- `scope_for(source: &ShareSource) -> AudioScope`: what this share would carry, decided
  before anything is published (FR-020)
- `start(scope, sink: AudioFrameSink) -> Result<CaptureHandle, ShareAudioError>`
- Must exclude Elementium's own playback from the capture (the echo edge case).

| Platform | Implementation |
|---|---|
| Linux | `elementium-screen` / `elementium-media` PipeWire per-application nodes, desktop-mix fallback (spec 008) |
| Web | the audio track of `getDisplayMedia`, where the browser supplies one |
| Windows / macOS | later: WASAPI process loopback / ScreenCaptureKit audio |

### `AudioDevices` and `CameraBackend`

Microphone, speaker and camera enumeration, capture and playback.

| Platform | Implementation |
|---|---|
| Linux, Steam Frame | `elementium-media` (PipeWire capture and playback) |
| Web | `getUserMedia` and `<audio>` / Web Audio |

### `VideoEncoderFactory` / `VideoDecoderFactory`

Create an encoder or decoder for a codec and resolution. Hardware is preferred, with
software fallback. The factory reports which one it chose, so diagnostics can say.

| Platform | Implementation |
|---|---|
| Linux x86_64 | `elementium-codec`: VAAPI, then libvpx / openh264 |
| Steam Frame (aarch64) | `elementium-codec` software first; hardware path decided in research R7 |
| Web | not used. The browser's WebRTC encodes. |

### `CallMediaBackend`

The seam between call logic (MatrixRTC, keys, participants) and the media transport.

- `connect(sfu: SfuGrant) -> Result<MediaSession, ConnectError>`
- `MediaSession::publish(track) / unpublish / subscribe(participant, track)`
- `MediaSession::set_frame_key(participant, index, key)`: frame E2EE keys, from the key
  ring
- `MediaSession::stats() -> TransportStats`: the counters in
  [call-diagnostics.md](./call-diagnostics.md)

| Platform | Implementation |
|---|---|
| Linux, Steam Frame | `elementium-webrtc` (str0m + LiveKit signalling) with `elementium-e2ee` frame encryption |
| Web | browser `RTCPeerConnection` + LiveKit signalling over WebSocket, frame E2EE through `RTCRtpScriptTransform` (research R6) |

LiveKit's signalling protobufs (`livekit-protocol`) and the frame-encryption format are
shared by both implementations. Only the transport differs.

### `SecretStore`

- `get(key) / set(key, value) / delete(key)`, each with its own error variants
- `kind() -> SecretStoreKind`, so the UI can warn when only a weaker store is available

| Platform | Implementation |
|---|---|
| Linux, Steam Frame | `elementium-keyring` (Secret Service, then the encrypted file backend) |
| Web | IndexedDB, wrapped with a key the user's passphrase unlocks (research R2) |

### `XrRuntime` (headset only)

Thin: session lifecycle and tracking-lost / restored events. The rendering itself goes
through the engine's OpenXR plugin (research R1). The trait exists so that call and
session code can react to "headset removed" without depending on the XR crate.

## Not traits

These are the same on every platform, so they stay plain code: MatrixRTC membership and key
distribution logic, the LiveKit protocol, frame-encryption framing, the timeline and room
models, and the 3D interface.
