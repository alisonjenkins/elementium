# Feature Specification: Share OBS Output Over WHIP

**Created**: 2026-11-30
**Status**: Draft (for review)
**Input**: Alison, via the project thread: "I want to be able to share what OBS is
creating", then chose the WHIP option ("4") over the projector-window, virtual-camera and
PipeWire-source options.

## Why this exists

Today the only ways to get OBS's program output into a Photon call both pay for the picture
twice:

| Path | Cost per frame |
| --- | --- |
| OBS projector window → Photon window share | OBS composites and draws the window; niri hands Photon a dmabuf; Photon converts to I420 and **encodes again** |
| OBS Virtual Camera (v4l2loopback) → Photon camera | OBS reads every frame back from the GPU, copies it through an out-of-tree kernel module, PipeWire copies it to Photon, Photon **encodes again**, and it goes out at camera quality in place of the real webcam |

OBS already encodes its output on the GPU, usually better than Photon's general-purpose
share encoder does, because OBS's settings are tuned by the user for exactly this content.
OBS 30+ can send that encoded output over **WHIP** (WebRTC-HTTP Ingestion Protocol,
RFC 9725): an HTTP POST of an SDP offer, then ordinary WebRTC media. If Photon accepts that
stream locally and forwards the encoded frames to the call as its screen share, the picture
is encoded once, on the GPU, and Photon's media cost is close to zero. This matches the
battery and "runs next to games" goals, and needs no kernel module or C dependency:
Photon already speaks WebRTC through str0m (pure Rust).

## Outcome required

1. The feature is **on by default** and can be turned off. Settings has an "OBS (WHIP) share" section: an
   enable switch, the port (default 8189, editable, validated as a free unprivileged
   port), the token with copy and regenerate buttons, and the full WHIP URL to paste into
   OBS. While enabled, Alison can pick **"OBS (WHIP)"** in the share picker. Photon shows a WHIP URL
   and a bearer token to paste into OBS (Settings → Stream → Service: WHIP), with copy
   buttons, and a status: waiting for OBS → live → stopped.
2. When OBS starts streaming, its video becomes Photon's **screen share** track and its
   audio becomes the **share audio** track. Other participants see an ordinary screen share.
3. Photon does **not decode or re-encode** OBS's video or audio on the send path when the
   call accepts OBS's codecs (H.264 and Opus). Encoded frames are re-packetised, encrypted
   with the existing per-frame E2EE (`elementium-e2ee::h264` framing), and written through
   the existing `MediaWriter`.
4. Keyframe requests from the SFU reach OBS as RTCP PLI. If OBS does not answer them, the
   stream recovers at OBS's next keyframe (the setup panel recommends a 1 s keyframe
   interval).
5. Stopping the stream in OBS, stopping the share in Photon, or leaving the call ends the
   share cleanly and closes the WHIP session (HTTP DELETE or ICE timeout).
6. When the call cannot carry OBS's stream as is (the server does not allow H.264, or OBS
   sends a profile receivers cannot decode), Photon says so in the setup panel and offers
   falls back automatically (Alison, 2026-11-30): decode in the spec 010 sandboxed decoder
   and re-encode with the share encoder. The share card says "OBS → transcode" and why,
   because it costs what this feature exists to save. Encoding in the fallback is
   **opportunistic hardware**: it uses the best hardware encoder for the codec the call
   needs (`elementium_codec::hardware::best_backend`, e.g. VAAPI H.264 or VP8 where the
   GPU has them) and only uses software when no hardware encoder for that codec exists
   or one fails to start.

## Measured targets

On ali-desktop, 1080p30 OBS scene at 6 Mbit/s, H.264 via NVENC/VAAPI in OBS, four-person
call, compared with the projector-window path on main at the time the plan is written:

- **SC-1:** Photon's CPU time per minute while sharing drops by at least 80%.
- **SC-2:** Photon's GPU time for the share path is zero when the local preview is off
  (no encode, no conversion, no upload).
- **SC-3:** Added glass-to-glass latency from OBS output to a remote viewer is no more than
  the projector path's (target: under 50 ms added by Photon, p99).
- **SC-4:** A remote viewer joining mid-share sees a picture within 1.5 s with OBS's
  keyframe interval at 1 s.
- **SC-5:** RAM added while sharing stays under 10 MB (no frame buffers, packet queues
  bounded).
- **SC-6:** Idle cost is zero: no listening socket and no thread while "OBS (WHIP)" is not
  selected.

## Design

### Seams (constitution VI)

- **`EncodedShareSource`** trait (elementium-platform, alongside `ScreenCaptureBackend`):
  a share source that yields already-encoded media. It reports its codec and size, yields
  `EncodedVideoFrame` / `EncodedAudioFrame` values, and accepts `request_keyframe()`.
  Today's share path is unchanged; the engine gains a branch that writes an encoded
  source's frames to the `MediaWriter` directly instead of running an encoder.
- **`WhipIngest`** (new module in `elementium-webrtc`, behind a `whip-ingest` cargo
  feature, off for wasm): the str0m-based implementation of `EncodedShareSource`. It owns a
  tiny HTTP/1.1 endpoint (POST offer → 201 + answer + `Location`, DELETE to end, PATCH
  answered 405 since trickle ICE is not needed on loopback), one str0m `Rtc` in
  receive-only mode, and depacketisation of H.264 and Opus into whole frames.
- **Codec gate**: before accepting OBS's offer, Photon intersects OBS's offered codecs with
  what the call allows (the existing `server_allows` list used by `publish_codec`). The
  answer only accepts H.264 packetization-mode 1 and Opus. The SPS of the first keyframe is
  parsed (pure Rust, bounded) to read the size for `announce_video_size`, and to check the
  profile: Constrained Baseline, Main or High without B-frames pass; anything with
  reordering is refused with a message telling the user to set B-frames to 0 in OBS.
- **Track publish**: the screen-share track is added with H.264 as its codec and OBS's size,
  single layer (no simulcast). `backup_codec_policy` stays `PreferRegression`; if the SFU
  asks for regression to VP8 mid-call, Photon switches to the fallback of outcome 6
  (opportunistic hardware encode) and shows it on the share card.
- **Keyframes**: `MediaWriter::take_keyframe_request(Screen)` is polled by the WHIP task and
  turned into an RTCP PLI to OBS, rate-limited to one per 500 ms.
- **Timestamps**: frames are re-timestamped onto the share track's clock from OBS's RTP
  timestamps, so A/V sync from OBS is preserved; the screen and share-audio tracks share
  one capture-time base as they do today.
- **Other OSes**: WHIP is cross-platform (OBS on Windows and macOS speaks it too), so this
  is not Linux-only. It ships per OS under the same rule as other media features. It is not
  built for the browser: a web page cannot listen on a port.

### Local preview

Decoding OBS's stream just to show Alison her own share is what this feature avoids, and
she can already see OBS. So the self-view tile shows a **"Live from OBS"** card with
resolution, frame rate and bitrate, not the picture. A "Show preview" toggle decodes through
the spec 010 sandboxed decoder (the same path a remote share takes), off by default.

### Bandwidth

OBS's bitrate is fixed by OBS; Photon cannot lower it the way its own encoder adapts. Photon
reads the SFU's bandwidth estimate for the share track and, if OBS's measured bitrate
exceeds it for more than 5 s, shows a warning on the share card naming both numbers. The
setup panel recommends CBR and a bitrate. With a single layer, a low-bandwidth viewer gets
the full stream or pauses; simulcast from OBS is an open question below.

### Audio and echo

OBS's audio is sent as the share-audio track as is (Opus, no re-encode). If OBS's mix
contains Photon's own call audio (OBS "Desktop Audio" capturing Photon's output), everyone
hears themselves. Following the share-audio rule (never send call audio back into the
call), the setup panel warns about this, and Photon checks whether OBS has a PipeWire link
to Photon's playback nodes when the share starts and warns on the share card if so.

### Security (constitution: memory safety first)

- The endpoint binds **127.0.0.1 only** (and ::1), on the configured port, and exists only
  while the feature is enabled **and** "OBS (WHIP)" is selected in a call. It never
  listens otherwise. If the port is taken, the share card says so and names the setting.
- Every session needs a **random 256-bit bearer token**, stored in the keyring
  (`SecretStore`) and kept until Alison regenerates it, compared in constant time. One WHIP session at a time; a second POST gets 409.
- The HTTP parser is minimal and bounded: request line and headers under 8 KB, body
  (SDP offer) under 64 KB, one request per connection, 5 s read timeout. Fuzzed.
- All RTP/RTCP and DTLS handling is str0m's (pure Rust). The depacketiser and SPS parser
  are new safe Rust with explicit bounds; both fuzzed with `cargo fuzz`. No new `unsafe`.
- Media from OBS is treated like any untrusted input: frame size capped by the negotiated
  maximum, packet queues bounded, a stalled or malformed stream ends the share rather than
  growing memory.
- E2EE is unchanged: frames are encrypted by the existing writer path before they reach
  the socket (`PlaintextMedia` cannot reach the socket unencrypted).

### Observability (constitution II)

Over the existing OTLP pipeline: WHIP session state changes (spans), bitrate and frame rate
in from OBS, keyframe requests sent and keyframes received, frames dropped (queue full),
codec-gate refusals with reason, and the bandwidth-warning trigger. The call diagnostics
overlay shows the share path as "OBS → passthrough (H.264)" or "OBS → transcode".

## Testing (constitution III: shown failing first)

- **Protocol.** A Rust WHIP client test harness (str0m as the sender) posts an offer,
  streams a short recorded H.264 + Opus clip, and the test asserts the frames written to a
  fake `MediaWriter` are byte-identical to the clip's access units.
- **Auth and limits.** Wrong or missing token → 401; second session → 409; oversized
  headers/body → 413/431; DELETE ends the share; idle socket closed after timeout.
- **Settings.** Enabled by default. Turned off: nothing listens and the picker has no OBS
  entry. Enabled but not selected in a call: still nothing listens.
  Changing the port takes effect on the next share; an invalid or busy port is reported.
- **Fallback encoder.** With a hardware encoder probe that reports hardware, the transcode
  path uses it; with one that fails to start, it falls back to software and says so.
- **Codec gate.** Offers without H.264, with packetization-mode 0, with B-frames (SPS
  `max_num_reorder_frames > 0` / High profile with reordering), and a server that disallows
  H.264 each produce the right refusal or the fallback prompt.
- **Keyframes.** A keyframe request on the writer produces exactly one PLI within 500 ms,
  and bursts coalesce.
- **E2EE.** Passthrough H.264 frames encrypted by Photon decrypt with the livekit-client
  2.21.0 vectors already used by `elementium-e2ee::h264`.
- **Fuzzing.** HTTP request parser, H.264 depacketiser (STAP-A, FU-A), SPS parser.
- **Manual.** Real OBS (current release) on ali-desktop into a call with Element Call in a
  browser as the receiver, checking SC-1 to SC-4.
- Mutation testing on the changed code only.

## Out of scope

- The projector-window and virtual-camera paths: they already work and need no change.
- OBS as Photon's **camera** (rather than share). Easy to add later as a second consumer of
  `EncodedShareSource`; not asked for.
- Publishing Photon's call into OBS (the other direction). Discussed and not chosen.
- Remote WHIP sources (another machine on the LAN). Loopback only for now.
- WHEP, SRT, RTMP, NDI ingest.

## Decisions (Alison, 2026-11-30)

1. **Fallback:** yes. When the call cannot take OBS's stream as is, decode and re-encode,
   using hardware encoding opportunistically (outcome 6).
2. **Port and token:** a fixed, configurable port (default 8189) and a token saved in the
   keyring, so OBS is set up once. The feature is on by default and can be turned off
  in settings. Being on costs nothing until it is picked in a call (SC-6).

## Open questions for Alison

1. **Simulcast.** Simulcast means the sender encodes the same video at several sizes at
   once (for example 1080p, 540p and 270p), and the SFU gives each viewer the layer their
   connection and window can take. Without it, a viewer on a slow link either gets the full
   1080p stream or stalls. Recent OBS releases may be able to send WHIP simulcast. Plan:
   single layer first, check OBS's support during planning, and forward all layers as a
   follow-up if it is there.
