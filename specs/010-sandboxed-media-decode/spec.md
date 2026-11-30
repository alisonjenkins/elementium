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
- `trait DecoderSandbox` (elementium-platform) spawns and confines the child. Each OS has
  its own implementation, chosen at compile time in `platform.rs` (constitution VI keeps
  target cfgs there), and each one reports at runtime which layers it actually applied. See
  "Confinement per OS".
- `trait DecoderTransport` (elementium-platform) carries messages and frame slots between
  parent and child, so the host and the child's loop never touch an OS primitive directly.
  See "IPC".

### Process model

- **One binary.** The child is Photon's own executable (`std::env::current_exe()`, resolved
  once at startup) run as `--media-decoder <kind>`, so there's no second
  executable to package or keep in sync. `main` checks for this argument before Bevy or
  anything else starts.
- **Two children per session:** one for video and one for audio. A video decoder crash then
  never interrupts anyone's voice. Each child holds the decoder state for every remote track
  of its kind, keyed by track id.
- The child has only safe-Rust glue around the C decoders. It links no Matrix, network or
  UI code, and the crate boundary check (`just check-crate-boundaries`) enforces that.

### Confinement per OS

The outcome (outcome 2) is the same everywhere. The mechanism is each OS's own. Every
implementation applies its layers before the child reads an untrusted byte, then reports
`Ready { layers }`. The parent refuses to send packets until then, and shows the reported
layers in the call diagnostics.

| OS | Filesystem | Network | Syscalls / other processes | Resource caps | Rust support |
| --- | --- | --- | --- | --- | --- |
| Linux | Landlock (deny all) | Landlock ABI ≥ 4, seccomp | seccomp-bpf allowlist, `NO_NEW_PRIVS`, `DUMPABLE=0` | `setrlimit` | `landlock`, `seccompiler` (pure Rust) |
| macOS | `sandbox_init` with a deny-default SBPL profile | same profile | same profile; no `process-exec`, no Mach lookups except the bootstrap pipe | `setrlimit` | thin FFI to libsystem; no maintained crate |
| Windows | AppContainer with no capabilities (lowbox token) | AppContainer with no network capability | restricted token, untrusted integrity level, mitigation policies: no dynamic code, no child processes, Win32k lockdown, signed images only | job object: memory cap, one active process, kill on close | `windows` crate |
| OpenBSD | `unveil(NULL, NULL)` with nothing unveiled | `pledge("stdio")` | `pledge("stdio")` | `setrlimit` | `pledge`/`unveil` are two libc calls |
| FreeBSD | Capsicum `cap_enter` | Capsicum | Capsicum | `setrlimit` | `capsicum` crate |

Notes:

- **macOS:** `sandbox_init` is marked deprecated but is still what Chromium, Firefox and
  Safari's WebContent use for their renderers. The App Sandbox entitlement alone can't be
  tighter than the parent app's, so it isn't enough by itself. Hardened runtime without the
  JIT entitlement already blocks `PROT_EXEC` on new pages.
- **Windows:** the child is spawned already confined (`CreateProcessW` with
  `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES` and the mitigation attribute) rather than
  confining itself, so there is no window where it runs unconfined. The other OSes confine
  from inside the child before `Ready`, which is equivalent because the child reads no
  untrusted input until then.
- **OpenBSD** is the simplest: after setup, `pledge("stdio")` leaves only read, write,
  memory and time calls, which is all the decoder loop needs.
- **Unsupported or failed setup:** if an OS has no implementation yet, or a required layer
  fails, Photon does *not* decode in-process silently. It shows the same "couldn't be
  decoded safely" tile as a crash loop. The `PHOTON_IN_PROCESS_DECODE=1` developer setting
  is the only way to decode in-process. **Decided (Alison, 2026-11-29):** no release ships
  on an OS until its sandbox is implemented. Security comes before reach.

### Confinement detail (Linux)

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

`DecoderTransport` gives both sides two things: a message channel with whole-message
framing, and a ring of fixed-size frame slots that only the child can write. The
implementations are:

| OS | Messages | Frame ring |
| --- | --- | --- |
| Linux | `socketpair(AF_UNIX, SOCK_SEQPACKET)` | sealed `memfd` |
| macOS, OpenBSD, FreeBSD | `socketpair(AF_UNIX, SOCK_STREAM)` with a length prefix (macOS has no `SOCK_SEQPACKET`) | `shm_open` + immediate `shm_unlink`, passed as an fd |
| Windows | anonymous duplex named pipe in message mode, handle inherited explicitly | unnamed file-mapping section, handle duplicated into the child; parent maps it read-only |

Everything above the transport, the wire format and the bounds checks below, is shared
code and is identical on every OS.

- **Control and packets:** one channel message per message. Each is encoded with a small fixed-layout format (`postcard`, or a hand-written codec)
  that's decoded in safe Rust with explicit length limits. An encoded packet is at most a few
  hundred KB, which is cheap to copy.
- **Decoded frames:** a ring of N slots, each sized for the largest frame the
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
- **Repeated crashes (Alison, 2026-11-29): the stream stays sandboxed and steps down,
  never out.** Escalation applies to each stream (one person's camera, screen share or
  audio), not to the whole child, so one hostile sender can't affect anyone else.
  1. **Blame the stream.** The host knows which track's packet was in flight when the child
     died or sent a bad message, and counts the crash against that track.
  2. **Quarantine and step down to software.** After 3 crashes in 60 s against one track,
     the host moves that track into a sandboxed child of its own, so the others stop
     restarting with it. A video track on hardware decode switches to software decode
     (libvpx/openh264). Audio has no hardware path, so it only moves.
  3. **Pause the stream.** If it still crashes 3 times in 60 s, the host stops accepting
     that stream. It unsubscribes from the track at the SFU and drops anything still
     arriving before it reaches a decoder. The tile shows "Paused: this camera kept
     crashing the decoder" (or screen share, or audio) with a **Retry** button.
  4. **Retry.** Retry is either the button or automatic, with backoff (30 s, 2 min, 5 min,
     then every 10 min). A retry tries hardware decode first, still in the quarantined
     child. If that crashes, it drops straight to software without counting to 3 again, and
     if software crashes too, it goes back to paused. The one exception is a hardware
     failure that was a `PolicyViolation`, meaning our allowlist is missing a call: retrying
     can't fix that before the allowlist is updated, so hardware is skipped for the rest of
     the call.
  Photon never falls back to in-process decoding, because that would hand an attacker who
  can crash the sandbox the exact path it exists to close. A developer setting
  (`PHOTON_IN_PROCESS_DECODE=1`, off by default and logged at `warn`) allows in-process
  decoding for debugging only. Release builds don't compile it in.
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

**Decided (Alison, 2026-11-29): (a)**, with clear feedback whenever the policy kills the
child, so we know exactly what to add.

#### Knowing why the VAAPI child died

A driver update that needs a new ioctl or syscall must show up as a precise, actionable
report, never as an unexplained crash:

- **Trap, don't just kill.** Rules that a driver might newly need (`ioctl` on the render
  fd, `openat`, `mmap` flags, and any syscall not on the list) return `SECCOMP_RET_TRAP`
  instead of `KILL_PROCESS`. The child's `SIGSYS` handler reads `si_syscall`, `si_arch` and
  the first argument (for `ioctl`, the request number) from `siginfo`. It writes one
  fixed-size `PolicyViolation` message to the IPC socket with async-signal-safe `write`,
  then `_exit`s. `KILL_PROCESS` stays the backstop if the handler itself can't run.
- **Landlock denials** come back as `EACCES` to the driver. The child logs each denied path
  it sees through libva's error and info callbacks (`vaSetErrorCallback`,
  `vaSetInfoCallback`), which are forwarded to the parent as bounded log messages.
- **The parent names it.** The parent turns the report into
  `DecoderChildExited { cause: PolicyViolation { syscall, ioctl, layer } }`. A table in
  safe Rust maps syscall numbers and DRM/i915/amdgpu/VA ioctl numbers to names (for
  example `ioctl DRM_IOCTL_I915_GEM_CREATE_EXT (0xc018645b)`). The report also carries
  the driver name and version (`vaQueryVendorString`), the libva version and the kernel
  version.
- **Where it shows up:**
  - an `error` log line;
  - a `decoder_child.policy_violation` span event and a counter tagged by syscall/ioctl,
    over OTLP to the LGTM stack;
  - the call diagnostics overlay, with a "Copy report" button that copies one line ready to
    paste into an issue.
  The report is still untrusted input: numbers only, bounded, never a free-form string
  from the child.
- **The call keeps going.** After a policy violation, the host restarts that track's
  decoding with openh264 in the same sandboxed child (option (c)) for the rest of the call,
  and requests a keyframe. That is still sandboxed, so it doesn't break the
  no-in-process rule. It doesn't retry VAAPI until the next call, so a missing rule can't
  cause a crash loop.
- **A test proves it.** A test-only command makes the VAAPI child call an ioctl outside the
  allowlist. The test checks that the parent reports the correct name and number, and that
  the track continues on software decode.
- **Finding the list in the first place:** a developer command
  (`just vaapi-syscall-trace`) runs one decode session under `strace -f -e trace=ioctl,%file`
  per driver (Mesa radeonsi, iHD), and turns the output into the allowlist so it can be
  reviewed.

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
  showing frames again within 2 s. A fault aimed at one track must go through the ladder in
  order (quarantine and software, then paused with Retry, then the backed-off retries)
  while the other tracks keep decoding without a restart. There must never be a respawn
  storm.
- **Performance.** A criterion benchmark of the IPC round trip at 720p and 1080p, checked
  against the budget in outcome 5.

## Phases

1. The `DecoderSandbox` and `DecoderTransport` traits, then Linux: software decoders
   (libvpx, openh264, libopus) in two sandboxed children. Confinement, equivalence,
   hostile-child and recovery tests.
2. Fuzz targets running in CI on a schedule (nightly, time-boxed).
3. VAAPI inside the video child, option (a), with the policy-violation reporting above and
   automatic sandboxed software fallback. Until this phase lands, H.264 decodes in software.
4. The other OSes, in this order (Alison, 2026-11-29): Windows, macOS, OpenBSD, FreeBSD.
   Each gets its own `DecoderSandbox` and `DecoderTransport`, and the same confinement,
   equivalence, hostile-child and recovery tests run in CI on that OS. An OS isn't released
   until its sandbox lands.

## Out of scope

- Replacing the C decoders. When a pure-Rust decoder for one of these codecs is production
  ready, it can replace the C one inside the same sandbox.
- Image attachments and avatars. They already decode in pure Rust (`image`, `zune-jpeg`,
  `image-webp`) with size limits.
- Local capture (camera, screen) and encoding. That input comes from the user's own machine,
  not from other participants.

## Open questions for Alison

1. ~~VAAPI decode?~~ (a), with clear reporting of policy violations.
2. ~~Fallback after repeated crashes?~~ Stay sandboxed: quarantine and software decode,
   then pause the stream with a Retry button and backed-off automatic retries.
3. ~~On by default or opt-in?~~ On by default from the first release (Alison, 2026-11-29).
4. ~~May an OS ship before its sandbox?~~ No. Each OS waits for its sandbox.
5. ~~Order after Linux?~~ Windows, macOS, OpenBSD, then FreeBSD.
