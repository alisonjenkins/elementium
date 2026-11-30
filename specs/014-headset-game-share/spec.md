# Feature Specification: Share Headset Games From the Steam Frame

**Created**: 2026-11-30
**Status**: Accepted (questions answered 2026-11-30)
**Input**: Alison, via the project thread: "I will want to stream games from the steam frame
on headset if possible as efficiently as possible", then chose "Photon on the Frame, HW
encode" over a headset-to-desktop WHIP sender and PC-streamed games only.

**Depends on**: spec 009 US5 (the aarch64 Steam Frame build, postponed until the ARM
builders exist), spec 012 (`EncodedShareSource` and the encoded passthrough branch,
PR #225), spec 010 (no release on an OS without its decoder sandbox; SteamOS is Linux but
the seccomp policy is per architecture, so it needs an aarch64 policy).

## Why this exists

Alison wants to share the game she is playing on the Steam Frame into a Photon call, with
its sound, while the game keeps running well and the battery lasts.

Games streamed from her PC to the headset are already covered: the game runs on the
desktop, and desktop Photon shares its window. This spec is about games that run **on the
headset**.

The Frame's CPU is a phone SoC (Snapdragon 8 Gen 3) that the game is already using. A
software H.264 encode costs 0.7 to 1.7 of its 8 cores at 720p30 to 1080p60 (frame-control,
libx264 ultrafast). The SoC's video block (Qualcomm iris, H.264 and HEVC) does the same job
for about 0.6 ms of GPU time per frame and 5 to 7% of one core, including audio
(framecorder, author-reported). That gap is the whole design: capture on the GPU, encode in
the video block, and hand the encoded stream to the call without touching the pixels on the
CPU.

## Facts this rests on (unverified on Alison's hardware; T-verify tasks check each)

From community tools on SteamOS 0.3.0, kernel 6.18, aarch64 (frame-control
`docs/how-the-frame-works.md`, framecorder, stream-frame), September to November 2026:

- SteamVR's `vrcompositor` is the top layer. Each app runs in its own
  `gamescope --backend openvr` as a SteamVR overlay; games run on Xwayland.
- gamescope publishes a **PipeWire video node** for what it composites.
- The hardware encoder is the upstream **iris** V4L2 memory-to-memory driver
  (`/dev/video-enc0`). ffmpeg's `h264_v4l2m2m` crashes on it; framecorder drives V4L2
  directly and gets H.264 or HEVC.
- The VR compositor's scanout buffer can be imported into Vulkan with zero copies (UBWC
  tiled), but reading another process's framebuffer needs `CAP_SYS_ADMIN`.
- Game audio is available as the PipeWire default-sink monitor and as per-app streams.

## Outcome required

1. On the Frame build, the share picker lists **running headset apps** (each gamescope
   instance), by the app's name, next to the normal sources.
2. Picking one shares that app's picture as the call's screen share and, by default, its
   audio as the share-audio track (the existing app-audio picker, pre-selected to the
   game's PipeWire stream; never Photon's own call output).
3. The video is captured as a dmabuf and encoded by the **iris hardware encoder** to H.264.
   No frame is read back to the CPU, converted on the CPU, or encoded in software on the
   normal path.
4. The encoded frames go out through spec 012's encoded passthrough branch: E2EE framing,
   then the `MediaWriter`. Keyframe requests from the SFU become V4L2 forced keyframes,
   rate-limited to one per 500 ms.
5. When the hardware encoder is missing or fails to start, Photon **offers** a software
   encode as a fallback (Alison, 2026-11-30): the share card says the hardware encoder isn't
   available, names the cost (about 0.7 of a core at 720p30, taken from the game, and more
   battery drain), and has a "Share with software encoding" button. Software is never used
   while the hardware encoder works, and never starts without that click. The share card
   then shows "software encode" for as long as it runs. When the call cannot take H.264 at
   all, the software path encodes the codec the call needs (VP8) under the same rule.
6. Stopping the share, closing the game, or leaving the call stops capture and encode and
   releases the encoder.
7. A later stage (outcome 7, stage 3) adds the **VR view**: what Alison actually sees in
   the headset, one eye, unwarped, through a small privileged helper process (see Security).

## Measured targets

On a Steam Frame, flat game in a headset window, 1280x720 at 30 fps, H.264 at 4 Mbit/s,
four-person call, compared with the same game with no share running:

- **SC-1:** Photon's added CPU while sharing is under 10% of one core (video and audio).
- **SC-2:** the game's frame rate drops by no more than 2% and its frame time by no more
  than 0.7 ms at the 90th percentile.
- **SC-3:** added battery drain while sharing is under 1 W, measured from the battery's
  power reading over 10 minutes.
- **SC-4:** added glass-to-glass latency from the headset to a remote desktop viewer is
  under 100 ms at p95.
- **SC-5:** RAM added while sharing is under 30 MB (encoder buffers included; no frame
  copies).
- **SC-6:** idle cost is zero: no PipeWire stream, no encoder handle and no thread while
  no headset share is running.

## Design

### Seams (constitution VI)

- **Capture:** a new `ScreenCaptureBackend` implementation in `elementium-screen`,
  `GamescopeCapture`, selected in `platform.rs` for the Steam Frame build. It lists
  gamescope PipeWire nodes (by node properties, not by name matching on a string Valve
  might change), and connects to the chosen one directly through PipeWire. If the Frame
  turns out to expose the XDG ScreenCast portal for these nodes, the existing portal
  backend is used instead and this one is not built (T-verify-2).
- **Frames stay on the GPU:** the stream negotiates dmabuf, NV12 (or the UBWC-tiled
  variant the encoder accepts) first. This extends spec 011's dmabuf frame type. A
  shared-memory format is negotiated only if dmabuf is refused, and then the share card says
  "CPU copy".
- **Encode:** a new `EncoderBackend::V4l2M2m` in `elementium-codec`, behind a
  `v4l2-encoder` cargo feature that only the Linux aarch64 build turns on. It uses the
  `v4l2r` crate (ChromeOS's Rust V4L2 bindings), imports the capture dmabuf on the encoder's
  OUTPUT queue (`V4L2_MEMORY_DMABUF`), and reads H.264 access units from the CAPTURE queue.
  `available_encoders()` probes the device's formats so the codec is only offered when the
  encoder really exists (the rule in `EncoderBackend`'s docs).
- **Into the call:** the capture and encoder together form an `EncodedShareSource` (spec
  012), so the engine's passthrough branch, keyframe plumbing, re-timestamping and E2EE
  are reused unchanged. Nothing in the call engine knows the source is a headset.
- **Audio:** the existing share-audio backend (PipeWire app streams), with the game's
  stream pre-selected through the window-owner trait (gamescope app id to PipeWire client).
  Opus encode in software is fine here: it is a small fraction of a core.

### Quality setting

Default **720p30 at 4 Mbit/s**. A "Share quality" choice on the share card and in Settings
offers **1080p30 at 6 Mbit/s**, with the cost spelled out next to it: more encoder and GPU
time, more upload, and more battery drain (the figure measured in stage 2 replaces the
estimate once known). The choice is remembered. (Alison, 2026-11-30.)

### Encoder settings

H.264 Constrained Baseline or Main without B-frames (what receivers decode and what spec
012's codec gate accepts), CBR, 1 s keyframe interval, single layer. The bitrate follows the
SFU's estimate through `V4L2_CID_MPEG_VIDEO_BITRATE`, changed at most once a second.
Resolution is scaled on the GPU (gamescope's output size, or a compute pass) and never on
the CPU. HEVC is not offered: browsers in Element Call can't all decode it.

### Stages

1. **Flat games, hardware encode.** Outcomes 1 to 6. No privileges beyond PipeWire access.
2. **Measure on hardware.** SC-1 to SC-6 recorded; tune bitrate and resolution defaults.
3. **VR view** (outcome 7), only after stage 2 has been measured on the headset
   (Alison, 2026-11-30: flat version first). A separate helper binary, `photon-vr-capture`, the only part
   with `CAP_SYS_ADMIN`. It imports the compositor's scanout buffer, crops one eye, unwarps
   and converts it to NV12 in a compute shader, and passes the resulting dmabuf to Photon
   over a Unix socket (`SCM_RIGHTS`). The main app never has the capability.

### Security (constitution: memory safety first)

- No new C dependency. `v4l2r` is Rust; its ioctls are `unsafe` inside the crate. Any new
  `unsafe` in Photon (dmabuf fd handling, if `v4l2r` doesn't cover it) follows Alison's
  spec 011 rule: bounds-checked, fuzzed where it parses, with a tested fallback.
- The encoder only ever sees frames Photon captured locally. Nothing from the call is fed
  to it, so it is not on the remote attack surface that spec 010 sandboxes.
- The stage 3 helper is small, does one thing, and accepts no input except "start",
  "stop" and a size. It holds `CAP_SYS_ADMIN` only as a file capability on its own binary,
  drops every other capability, runs under seccomp with an allow list, and refuses to start
  if its parent isn't Photon. Installing it needs Developer Mode, and the UI says so.
- Remote video Photon *receives* on the Frame is still decoded only in the spec 010
  sandbox, which needs its aarch64 seccomp policy before a SteamOS release.

### Observability (constitution II)

Over OTLP: capture format negotiated (dmabuf or shm), encoder device and formats found,
encode time per frame, frames dropped and why, keyframes forced, bitrate changes, and
whether the hardware path was used. The diagnostics overlay shows the share path as
"Headset → iris H.264 (zero copy)" or names what is missing.

## Testing (constitution III: shown failing first)

- **Picker:** with a fake PipeWire registry holding two gamescope nodes and other nodes,
  the picker lists exactly the two apps with their names.
- **Format negotiation:** dmabuf NV12 is preferred; when only shm is offered the share
  starts and reports "CPU copy".
- **Encoder probe:** with a fake V4L2 device that lists H.264, `best_backend` returns
  `V4l2M2m`; with none, or one that fails to start, the share card offers the software
  fallback with its cost, and nothing is encoded in software until it is accepted.
- **Quality:** 720p30 is the default; choosing 1080p30 shows its cost, is remembered, and
  changes the encoder's size and bitrate.
- **Passthrough:** frames from a fake encoder reach a fake `MediaWriter` byte-identical, and
  a keyframe request forces exactly one keyframe within 500 ms, with bursts coalescing.
- **Lifecycle:** closing the game's node, stopping the share and leaving the call each
  release the encoder and the PipeWire stream (SC-6).
- **Audio:** the game's stream is pre-selected; Photon's own output is never offered.
- **Hardware (manual, on the Frame):** SC-1 to SC-6 with a real game, Element Call in a
  desktop browser as the receiver.
- **Stage 3 helper:** refuses a parent that isn't Photon, refuses unknown commands, and its
  seccomp policy is tested by a deliberate violation.
- Mutation testing on the changed code only.

## Verification tasks before implementation

- **T-verify-1:** on Alison's Frame, confirm gamescope's PipeWire node exists per app and
  which formats and modifiers it offers.
- **T-verify-2:** whether the XDG ScreenCast portal is available in the Frame's session.
- **T-verify-3:** iris encoder formats, the input formats it accepts (NV12, UBWC), and
  whether it takes a gamescope dmabuf directly.
- **T-verify-4:** power and frame-time measurement method on the Frame (SC-2, SC-3).

## Out of scope

- PC-streamed games: desktop Photon's window share already handles them.
- A headset-to-desktop WHIP sender (option not chosen).
- Sharing in both eyes or as stereo 3D video.
- The headset's passthrough cameras.
- Recording or clips.

## Decisions (Alison, 2026-11-30)

1. **Software fallback:** offered only as a fallback when hardware encode is unavailable,
   with its cost explained, and never used while the hardware encoder works (outcome 5).
2. **Quality:** 720p30 by default, with a 1080p30 option that explains its cost.
3. **VR view:** flat version first; the VR view (stage 3) waits until the flat version has
   been measured on the headset.

## Open questions for Alison

None.
