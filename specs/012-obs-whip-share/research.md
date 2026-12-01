# Research: Share OBS Output Over WHIP

Format per item: Decision, Rationale, Alternatives considered. Items marked **verify**
are checked with real OBS before the code that depends on them is merged (quickstart.md).

## R1. ICE on loopback

**Decision**: Photon's session is ICE-lite with one host candidate on `127.0.0.1:<udp>`.
It answers connectivity checks from whatever source address OBS uses and accepts only
loopback source addresses.

**Rationale**: OBS's WHIP output (libdatachannel/libjuice) gathers host candidates on its
interfaces; its socket is bound to the wildcard address, so its checks to `127.0.0.1`
leave from `127.0.0.1` and arrive as peer-reflexive candidates. ICE-lite keeps Photon
from sending checks of its own and means no STUN/TURN. Refusing non-loopback sources keeps
the endpoint local even though the SDP lists OBS's LAN candidates. **verify** with OBS on
ali-desktop.

**Alternatives**: full ICE with gathered LAN candidates (exposes a UDP port beyond
loopback, rejected); a TCP candidate (str0m supports it, unnecessary on loopback).

## R2. Receive with str0m, frame level

**Decision**: a second `Rtc` in frame mode (not RTP mode), `enable_h264(true)`,
`enable_opus(true)`, all other codecs off, direction `recvonly` per m-line. Frames come
out of `Event::MediaData` already depacketised and in order; `contiguous == false` drops
until the next keyframe and sends a PLI.

**Rationale**: `peer_connection.rs` already handles `MediaData` and PLI with str0m 0.26;
reuse its patterns. No hand-written depacketiser means no new parser on the hot path to
fuzz.

**Alternatives**: RTP mode and forward RTP packets unchanged (zero-copy of packets, but
LiveKit E2EE is per frame, so frames must be reassembled anyway; rejected).

## R3. SPS parsing

**Decision**: add `h264-reader` (pure Rust, no `unsafe` in the parsing path, used by
`retina`) to `elementium-webrtc` only, for SPS → width, height, profile.

**Rationale**: width/height need frame cropping and, for High profile, skipping scaling
lists: roughly 200 lines of bit reading to get right. A maintained, fuzzed crate is less
risk than new code. Revisit if the crate goes unmaintained or adds `unsafe` in parsing.

**Alternatives**: own SPS parser (more code to own and fuzz); taking the size from
LiveKit's first decoded frame (needs a decode, defeats the point).

## R4. B-frames

**Decision**: sniff the slice header of each slice NAL (first_mb_in_slice and slice_type,
two exp-Golomb values) and end the session with a clear message on the first B-slice
(`slice_type % 5 == 1`).

**Rationale**: WebRTC receivers (browsers, Element Call) do not reorder; B-frames give
stutter or garbage. The SPS's `max_num_reorder_frames` is optional VUI and often absent,
so it cannot be trusted. Two exp-Golomb reads per frame are negligible. Whether OBS's WHIP
output already forces B-frames off: **verify**; the sniffer stays either way because users
can change encoder settings.

**Alternatives**: trust VUI (unreliable); reorder in Photon (adds latency and a decode-like
buffer; rejected).

## R5. OBS behaviour

**Decision**: assume OBS 30+ WHIP: H.264 + Opus, `Authorization: Bearer <token>` from the
"Bearer Token" field, DELETE on stop. Recommend in the setup card: keyframe interval 1 s,
CBR, B-frames 0, audio 48 kHz.

**Verify**: whether OBS answers RTCP PLI with a keyframe (if not, the 1 s keyframe
interval is what bounds SC-4); whether OBS sends trickle-ICE PATCH (we answer 405, which
RFC 9725 allows); whether OBS offers simulcast (follow-up stage).

## R6. Where the controls live

**Decision**: no general settings screen exists, so the controls go where the feature is
used: the call bar's share button gets a two-item menu ("Screen or window", "OBS"), and the
OBS item opens an OBS setup card with URL, token, port, on/off and status. When off, the
item reads "OBS (off)" and the card is where it is turned back on.

**Rationale**: building a settings screen for one feature is out of scope; this keeps the
switch reachable. If a settings screen arrives later, the card's contents move there and
the prefs format is unchanged.

**Alternatives**: environment variable or config file only (not discoverable); a full
settings screen (separate work).

## R7. Port and token

**Decision**: default port 8189, editable (1024–65535); token 32 random bytes, base64url,
in `SecretStore`, persistent until regenerated. Listen only while enabled and picked.

**Rationale**: Alison's decision (spec). 8189 is not a well-known port and sits beside
common WebRTC test ports without colliding with them.

## R8. Timestamps

**Decision**: write frames as they arrive; the existing writer stamps them at write time
(`record_frame_written(Instant::now(), …)`), as it does for local encoders.

**Rationale**: loopback jitter is sub-millisecond, so OBS's own A/V alignment survives.
Carrying OBS's RTP timestamps through would need a new `MediaWriter` parameter for a gain
nobody would see. Revisit if measured lip-sync drift exceeds 20 ms.

## R9. Fallback decoder and encoder

**Decision**: the fallback decodes through the same decoder factory remote shares use
(spec 010 sandbox where available) and pushes `VideoPicture`s into the existing screen
sink; the screen encode worker picks hardware via `best_backend` for the allowed codec.

**Rationale**: reuses two existing, tested paths; the hardware choice is already
opportunistic there.
