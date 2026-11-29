# Feature Specification: Sandboxed Remote-Media Decoding

**Created**: 2026-11-29
**Status**: Draft (for review)
**Input**: Alison, via the project thread: keep Photon as memory safe as possible to protect
users from attacks. From the memory-safety audit she chose "quick wins, then sandbox".

## Why this exists

The bytes other people send during a call are the largest attack surface in Photon. Every
remote video and audio packet is handed to a decoder written in C or C++:

| Stream          | Decoder                        | Language |
| --------------- | ------------------------------ | -------- |
| VP8 video       | libvpx (`env-libvpx-sys`)      | C        |
| H.264 video     | openh264 (`openh264-sys2`)     | C++      |
| H.264 video, HW | VAAPI driver (Mesa / iHD)      | C        |
| Opus audio      | libopus (`audiopus_sys`)       | C        |

There is no production-ready pure-Rust decoder for any of these, and Element Call and other
MatrixRTC clients send exactly these codecs, so replacing them is not an option today. C
media libraries have a record of memory-corruption bugs exploited in the wild, such as
CVE-2023-5217 in libvpx's VP8 code and CVE-2023-4863 in libwebp's decoder. E2EE does not
help: a malicious participant is inside the call and holds the key.

Today a bug in any of these decoders runs with Photon's full privileges. That means the
Matrix access token, the E2EE keys in the crypto store, the keyring, the user's files and the
network. This spec moves remote-media decoding into a separate process that can do almost
nothing. Then a decoder exploit gains no access to the account or the keys.

PR #103 is a recent example of the risk. The `turbojpeg` crate's *safe* API let libjpeg-turbo
overflow a Rust `Vec` on every self-view frame.

## Outcome required

1. Every decode of media received from another participant runs in a sandboxed child
   process. Photon's main process never hands a remote packet to a C/C++ decoder.
2. A compromised decoder process cannot:
   - read or write files, the crypto store or the keyring
   - open sockets or reach the network
   - talk to D-Bus, PipeWire or the compositor
   - `ptrace` the parent or execute anything else
3. A crash or hang in the decoder never takes down Photon or the call. The affected tracks
   recover by themselves within about 2 seconds (restart plus keyframe request), and the UI
   says what happened.
4. The main process treats everything the child sends as hostile input. It parses that input
   in safe Rust and checks it against bounds before using it.
5. It costs little: under 1 ms of added p99 latency per 720p30 video frame, under 0.5 ms per
   20 ms Opus packet, and under 5% extra CPU in a four-person call.

## Design

### Seams (constitution VI)

The pipelines already decode through traits. `video_pipeline.rs` and `room.rs` use
`elementium_codec::VideoDecoder` via `NegotiatedDecoder`, and `audio_pipeline.rs` uses
`OpusDecoder`. The change goes in at those seams:

- `trait VideoDecoderFactory` / `trait AudioDecoderFactory` (elementium-codec): the pipelines
  ask a factory for a decoder rather than calling `NegotiatedDecoder::new` directly.
- `SandboxedVideoDecoder` / `SandboxedOpusDecoder` implement the existing traits by forwarding
  to a `DecoderHost`. The pipelines can't tell the sandboxed and in-process decoders apart.
- `trait DecoderSandbox` (elementium-platform) spawns and confines the child. The Linux
  implementation comes first. Other OSes get theirs later (macOS `sandbox_init` / App
  Sandbox, Windows AppContainer). Until then they use the in-process factory and say so
  once in the log.

### Process model

- **One binary.** The child is `/proc/self/exe --media-decoder <kind>`, so there's no second
  executable to package or keep in sync. `main` checks for this argument before Bevy or
  anything else starts.
- **Two children per session:** one for video and one for audio. A video decoder crash then
  never interrupts anyone's voice. Each child holds the decoder state for every remote track
  of its kind, keyed by track id.
- The child has only safe-Rust glue around the C decoders. It links no Matrix, network or
  UI code, and the crate boundary check (`just check-crate-boundaries`) enforces that.

### Confinement (Linux)

The child applies all of this to itself before it reads any untrusted byte. It reports
`Ready` only after the last step succeeds, and the parent refuses to send it packets until
then.

1. Close every fd except the IPC socket and the shared-memory fd, and clear the environment.
2. `PR_SET_NO_NEW_PRIVS`, `PR_SET_DUMPABLE=0` (blocks ptrace and core dumps of decoded
   frames), and `PR_SET_PDEATHSIG=SIGKILL`.
3. **Landlock** (`landlock` crate, pure Rust): a ruleset that handles every filesystem access
   right and allows none, so no path can be opened. Landlock ABI ≥ 4 also denies TCP bind
   and connect.
4. **seccomp-bpf** (`seccompiler` crate, pure Rust, from Firecracker): a default-deny
   allowlist. It covers `read`, `write`, `recvmsg`, `sendmsg`, `mmap`, `munmap`, `mprotect`
   (without `PROT_EXEC` on new mappings), `brk`, `madvise`, `futex`, `clock_gettime`,
   `sched_yield`, `exit_group` and `rt_sigreturn`. A missing rule kills the process
   (`SECCOMP_RET_KILL_PROCESS`), so a gap shows up as a test failure rather than staying
   silent.
5. `setrlimit`: an address-space cap (`RLIMIT_AS`, e.g. 1 GiB for video and 128 MiB for
   audio), `RLIMIT_NOFILE` set to the current count, and `RLIMIT_NPROC` set to 0.
6. Optional hardening, used where unprivileged user namespaces are available: a new user,
   pid and network namespace (`CLONE_NEWUSER | CLONE_NEWPID | CLONE_NEWNET`). It isn't
   required, because seccomp and Landlock already give outcome 2, and some distributions
   disable user namespaces.

A kernel without Landlock (before 5.13) still gets seccomp. Photon logs at `warn` which
layers are active and shows them in the call diagnostics.

### IPC

- **Control and packets:** a `socketpair(AF_UNIX, SOCK_SEQPACKET)`. Each message is one
  datagram, encoded with a small fixed-layout format (`postcard`, or a hand-written codec)
  that's decoded in safe Rust with explicit length limits. An encoded packet is at most a few
  hundred KB, which is cheap to copy.
- **Decoded frames:** a sealed `memfd` ring of N slots, each sized for the largest frame the
  track negotiated. The child writes a frame into a free slot and sends
  `Frame { track, slot, width, height, strides }`. The parent maps the ring read-only and
  checks that the slot index and geometry fit inside the slot before it builds an
  `I420Frame` view. Returning a slot is a message from the parent. There are no pointers on
  the wire, and the child can never make the parent read outside its own mapping. If
  zero-copy turns out not to be worth it, copying a 720p frame (1.4 MB) out of the ring is
  about 0.1 ms. Measure before choosing.
- **Audio:** decoded PCM (20 ms of stereo f32 is 7.7 KB) goes back inline on the socket.
- **Backpressure:** a bounded queue per track. When the child falls behind, the parent drops
  delta frames for that track and asks the SFU for a keyframe. This matches the in-process
  behaviour on a slow decoder.

### Failure and recovery

- **Child exits, crashes or misses a heartbeat (e.g. 2 s without any reply while packets are
  pending):** the host kills it if it's still alive, respawns it with exponential backoff
  (100 ms up to 5 s), recreates decoders for the live tracks and requests a keyframe (PLI)
  for each video track.
- **Repeated crashes:** after 5 crashes in 60 s, the host stops restarting that child for the
  rest of the call. The affected tiles show "Video from this person couldn't be decoded
  safely", plus the equivalent for audio. Photon never falls back to in-process decoding
  silently, because that would hand an attacker who can crash the sandbox the exact path it
  exists to close. A developer setting (`PHOTON_IN_PROCESS_DECODE=1`, off by default and
  logged at `warn`) allows in-process decoding for debugging.
- **Constitution I:** each error names its cause, such as `DecoderChildExited { signal }`,
  `SandboxSetupFailed { layer, errno }` or `MalformedChildMessage { reason }`. The last one
  is treated as a compromise: Photon kills the child and doesn't trust it again in that call.

### Hardware decode (VAAPI)

The VAAPI H.264 path needs `/dev/dri/renderD*` and DRM ioctls. That makes it hard to fit
into a tight seccomp policy, and the driver code is C either way. There are three options,
and phase 1 doesn't depend on which one is picked:

- **(a)** Put VAAPI inside the video child: Landlock allows only the render node, and seccomp
  allows `ioctl` on that fd with a DRM request allowlist. This is the strongest option, but
  driver updates can add ioctls.
- **(b)** Keep VAAPI in-process. Our safe-Rust `h264_params` parser already refuses anything
  outside Constrained Baseline before the driver sees it, but the driver still parses slice
  data.
- **(c)** Use software decode only, and disable VAAPI decode while sandboxing is on.

Recommendation: (c) for phase 1, then (a) behind a setting once it's measured.

### Observability (constitution II)

- Spans: `decoder_child.spawn`, `decoder_child.sandbox` (one field per layer applied),
  `decoder_child.exit`.
- Metrics over the existing OTLP pipeline: IPC round-trip latency per frame (histogram),
  child restarts, dropped frames due to backpressure and child RSS.
- The call diagnostics overlay shows "Decoding: sandboxed (seccomp + landlock)" or the
  reason it isn't sandboxed.

## Testing (constitution III: shown failing first)

- **Confinement tests.** A test-only child command tries each forbidden action: open
  `/etc/passwd`, `socket(AF_INET)`, `connect` to the session bus, `execve`, `ptrace(parent)`
  and `mmap(PROT_EXEC)`. Each must fail, or the child must be killed by seccomp. Each test is
  first run against an unconfined child to show that it detects the action.
- **Equivalence.** VP8, H.264 and Opus fixtures decode to byte-identical output in-process
  and sandboxed.
- **Hostile child.** A fake child sends an out-of-range slot, geometry larger than its slot,
  truncated messages and a flood. The parent rejects each one with `MalformedChildMessage`,
  kills the child and never panics.
- **Fuzzing.** A `cargo-fuzz` target on the parent-side message decoder, plus targets on our
  own Rust parsers that face the network (`h264_params`, the E2EE frame trailer and the
  LiveKit protobuf entry points).
- **Recovery.** A fault-injection command makes the child abort mid-call. The track must be
  showing frames again within 2 s, and a crash loop must produce the error tile instead of
  a respawn storm.
- **Performance.** A criterion benchmark of the IPC round trip at 720p and 1080p, checked
  against the budget in outcome 5.

## Phases

1. Linux, software decoders (libvpx, openh264, libopus) in two sandboxed children; VAAPI
   decode disabled while sandboxed. Confinement, equivalence, hostile-child and recovery
   tests.
2. Fuzz targets running in CI on a schedule (nightly, time-boxed).
3. VAAPI in the sandbox, option (a), behind a setting, if the measurements justify it.
4. Other OSes, as their `DecoderSandbox` implementations land.

## Out of scope

- Replacing the C decoders. When a pure-Rust decoder for one of these codecs is production
  ready, it can replace the C one inside the same sandbox.
- Image attachments and avatars. They already decode in pure Rust (`image`, `zune-jpeg`,
  `image-webp`) with size limits.
- Local capture (camera, screen) and encoding. That input comes from the user's own machine,
  not from other participants.

## Open questions for Alison

1. VAAPI decode: (a), (b) or (c) above? The recommendation is (c) for phase 1.
2. Is it acceptable never to fall back to in-process decoding silently? After repeated
   crashes the person's tile shows an error instead.
3. Should the sandbox be on by default from the first release, or opt-in for one release
   while the performance is measured on real calls?
