# Feature Specification: Standalone 3D Elementium

**Created**: 2026-11-25
**Status**: Draft
**Input**: Alison, via the project thread: rework Elementium so it no longer depends on the
Element project; make everything 3D and all of it in Rust; usable as a desktop app, in a
browser and on the Steam Frame; with proper screen sharing including audio.

## Why this exists

Elementium began as a lighter native base for Element: Element Web runs inside a desktop
shell, and native Rust code underneath it replaces the browser's media stack. That shape
has stopped serving the project.

- **Most of the effort goes into someone else's client.** Element Web is fetched, patched,
  re-synced and rebuilt against every upstream release (spec 007 exists only for that).
  Element Call is bundled alongside it. The JS shims that bridge the page to the native
  media path are where several of the worst faults lived, including the black-canvas
  screen share described in spec 008.
- **The interface is not ours to change.** A fully 3D interface, and a build that runs on a
  standalone VR headset, cannot be bolted onto a 2D web client.
- **The native media work is the valuable part and it outlives the shell.** Signalling to
  the SFU, frame encryption compatible with LiveKit, encoding (with hardware acceleration),
  screen and application-audio capture and secret storage are already native. They are
  what makes proper screen sharing with audio possible, which a browser cannot offer.

So Elementium becomes its own Matrix client: one Rust codebase, a 3D interface throughout,
no runtime or build dependency on Element Web, Element Call, the Element Web fork or the
Widget API, and the existing native media work carried over.

## What is already true

Worth stating so planning does not re-derive it:

- The native media crates exist and work end to end for the camera path:
  `elementium-webrtc` (WebRTC and LiveKit SFU signalling on str0m), `elementium-e2ee`
  (LiveKit-compatible frame encryption), `elementium-codec` (encoders, including VAAPI
  hardware encode), `elementium-screen` (PipeWire screen capture and per-application audio
  capture, spec 008), `elementium-keyring` (OS secret storage), `elementium-media`,
  `elementium-types`.
- **Outbound video is broken at the far end.** Backlog item M2
  (`specs/BACKLOG-2026-08-09-media.md`) is open: video into Elementium renders smoothly,
  video out of it shows one keyframe and then a frozen picture. The receiver asked for a
  keyframe about once a second for a whole call. An encoder bitrate overshoot was found
  and fixed and is a *candidate* mechanism, not a confirmed one. Per the constitution
  (principle V) this spec states the outcome required, not a root cause.
- The parts to retire are distinct and identifiable: the Tauri shell (`src-tauri/`), the JS
  shims and frontend (`frontend/`), the Element Web fetch, patch, sync and PR scripts
  (`scripts/*element-web*`, `element-web-config/`, `element-web-dist/`,
  `element-web-patches.md`), and the bundled Element Call.
- The ScreenCast portal provides no audio on Linux; share audio is captured separately
  (spec 008). This constrains every desktop platform's share-audio promise, not only Linux.

## Clarifications

### Session 2026-11-25

- Q: Does desktop screen sharing with audio need Windows and macOS in the first release,
  or Linux only? → A: Linux only for the first release; Windows and macOS follow later.
  All platform-specific capture and media code sits behind a common interface so those
  platforms are added as new implementations, not by reworking callers (FR-018, FR-018a).
- Q: Does the rewrite live in this repository or a new one? → A: This repository; the new
  tree replaces the current one here (FR-024).
- Q: How is the rewrite built and checked? → A: With observability and test-driven
  development throughout, and mutation testing to show the tests can fail (constitution
  1.5.0, principles II and III); this adds media-health metrics and a user-exportable
  diagnostics file (FR-025, FR-026).
- Q: Which protocol versions does it follow? → A: The latest stable Matrix specification
  and the current group-call and SFU proposal revisions, extended only on purpose
  (constitution 1.6.0, principle VII; FR-027).
- Q: Which MatrixRTC grant path does the native client speak: the delegated path, the
  legacy path, or both? → A: Both, preferring delegated. Both sit behind one trait. The
  delegated path (MSC4533 token via the homeserver, MSC4515/MSC4519 discovery, MSC4195
  delayed leave) is used when the homeserver advertises it; otherwise the client falls
  back to the legacy OpenID then lk-jwt-service `/sfu/get` path (research R15,
  contracts/matrixrtc-wire.md §2).

## User Scenarios & Testing *(mandatory)*

The stories are a phased delivery. Each one is releasable on its own and builds on the
ones before it.

### US1 (P1) — Chat on the desktop in a 3D client that owes nothing to Element

A user installs Elementium on their Linux desktop, signs in to their Matrix account, and
reads and sends messages, including in encrypted rooms, in a 3D interface. Nothing from
Element Web or Element Call is present in the build or loaded at runtime.

**Why this priority**: it is the foundation every other story stands on (the client
core, the 3D interface, sign-in, encryption), and on its own it already replaces the
Element-based client for everyday chat.

**Independent Test**: on a clean Linux machine, install the build, sign in with an
existing account on a public homeserver, verify the session from another client, read
history in an encrypted room and exchange messages with a user on another client. Confirm
by inspecting the build's inputs that no Element Web, Element Call or shim artefact is
among them.

**Acceptance Scenarios**:

1. **Given** a fresh install, **When** the user signs in with a password, **Then** they
   reach their room list and it reflects their account's joined rooms.
2. **Given** a homeserver that only offers single sign-on, **When** the user signs in,
   **Then** they complete the provider's flow and return to Elementium signed in.
3. **Given** a signed-in new session, **When** the user verifies it from another of their
   sessions (emoji or QR), **Then** both sides show it as verified and previously sent
   encrypted history becomes readable once keys are restored.
4. **Given** the user has server-side key backup, **When** they enter their recovery key or
   passphrase, **Then** history in encrypted rooms decrypts.
5. **Given** an open room, **When** another user sends a message, **Then** it appears in
   the timeline without the user acting; **When** the user sends one, **Then** it is
   delivered and shown as sent.
6. **Given** the app was closed, **When** it is reopened, **Then** the user is still signed
   in and their secrets were stored with the operating system's secret store, not in plain
   files.

---

### US2 (P2) — Join and hold a group call with video on the desktop

A user starts or joins a call in a room. Others in the call, whether on Elementium or on
another MatrixRTC client such as Element Call, see and hear them, and they see and hear
the others. Media is end-to-end encrypted.

**Why this priority**: calls over the SFU were the original reason for the native media
stack. Without them the client is chat-only.

**Independent Test**: start a call in a test room from Elementium and join it from Element
Call in a browser. Check audio and video both ways for 10 minutes, with receiver-side frame
counters, and check that the media was encrypted.

**Acceptance Scenarios**:

1. **Given** a room with no active call, **When** the user starts one, **Then** a call is
   advertised in the room and other MatrixRTC clients can join it.
2. **Given** an active call started by another MatrixRTC client, **When** the user joins,
   **Then** they receive every participant's audio and video and every participant receives
   theirs.
3. **Given** an active call, **When** the user's camera is on, **Then** the far end's
   picture keeps updating for the whole call, not one frame followed by a freeze.
4. **Given** an active call, **When** a participant joins or leaves, **Then** encryption
   keys are rotated or shared so that the joiner can decrypt from then on and the leaver
   cannot decrypt later media.
5. **Given** an active call, **When** the user mutes, changes device or leaves, **Then**
   the change takes effect for others and leaving releases the camera and microphone.

---

### US3 (P3) — Share a screen or a single application, with its audio, on the desktop

A user in a call shares a monitor or a single application window. The others see it and
hear the sound it makes, without hearing the user's other applications.

**Why this priority**: proper screen sharing with audio is the headline reason Elementium
is a native app and not a browser tab. It depends on US2.

**Independent Test**: in a call with Element Call in a browser, share one application that
plays sound while a second application also plays sound. Confirm the far end sees the
window updating and hears the first application only.

**Acceptance Scenarios**:

1. **Given** an active call, **When** the user shares a monitor, **Then** others see its
   content updating live.
2. **Given** an active call, **When** the user shares one application, **Then** others see
   that application and hear its audio, and do not hear other applications.
3. **Given** a share in progress, **When** the user stops it or the shared window closes,
   **Then** the share ends for everyone and capture stops on the user's machine.
4. **Given** the system picker is open, **When** the user cancels it, **Then** no share
   starts and the call is undisturbed.
5. **Given** application-scoped audio is not available for the chosen source, **When** the
   share starts, **Then** the user is told what audio, if any, is being shared before
   anyone hears it.

---

### US4 (P4) — Use Elementium from a web browser

A user opens Elementium in a desktop browser and gets the same 3D client: sign-in,
encrypted chat and calls. Screen sharing works as far as the browser allows.

**Why this priority**: it reaches users who cannot or will not install an app, from the
same codebase. It comes after the desktop because the desktop is where the full media
feature set lives.

**Independent Test**: open the hosted build in a current desktop browser, sign in, chat in
an encrypted room and join a call with a desktop Elementium user.

**Acceptance Scenarios**:

1. **Given** a supported browser, **When** the user opens the web build, **Then** they can
   sign in and use every US1 capability.
2. **Given** a supported browser, **When** the user joins a call, **Then** audio and video
   work both ways with other MatrixRTC clients.
3. **Given** the browser offers screen capture, **When** the user shares, **Then** the share
   works and includes audio only where the browser provides it, and the user is told when
   it does not.
4. **Given** the browser lacks a capability the 3D interface needs, **When** the user opens
   the web build, **Then** they are told what is missing instead of getting a blank page.

---

### US5 (P5) — Use Elementium on the Steam Frame headset

A user runs Elementium standalone on a Steam Frame, sees their rooms and timelines
arranged around them in VR, reads and writes messages, and joins calls.

**Why this priority**: it is the most distinctive target and the one the 3D interface is
ultimately shaped for, but it depends on everything before it and on hardware that is
not yet generally available.

**Independent Test**: install the headset build, sign in, read and reply in an encrypted
room using the headset's input, and join a call with a desktop participant.

**Acceptance Scenarios**:

1. **Given** the headset build is installed, **When** the user launches it, **Then** the
   interface appears in VR at a comfortable distance and holds a steady frame rate.
2. **Given** a room is open in VR, **When** the user writes a message with the headset's
   text input, **Then** it is sent.
3. **Given** a call is joined in VR, **When** others speak and show video, **Then** the user
   hears them and sees their video in the scene.
4. **Given** tracking is lost or the headset is removed, **When** the user returns, **Then**
   the session and any call continue.

---

### Edge Cases

- The machine has no GPU able to draw the 3D interface, or the browser has no suitable
  graphics support: the user is told why, rather than shown a blank window.
- A message cannot be decrypted (missing keys, unverified sender): the timeline says so
  per message and updates when keys arrive.
- The user loses their recovery key: they can still sign in and use new messages, and are
  told that older encrypted history is unavailable.
- The homeserver or SFU is unreachable, or the connection drops mid-call: the user is told,
  the client reconnects when it can, and a call resumes without the user rejoining.
- A very large account (hundreds of rooms, long timelines) must stay responsive.
- A far-end client asks for a keyframe repeatedly: the request is answered, and the rate of
  requests is visible in diagnostics so a regression of M2 is caught.
- A participant on another MatrixRTC client uses a codec or encryption setting Elementium
  does not support: the user is told whose media cannot be shown.
- The shared application is closed or minimised mid-share.
- The user's own call audio would be captured by an application-audio share (echo).
- Text must stay legible in 3D, at all distances and angles the interface allows, and in
  VR.
- Users who cannot use a pointer or VR controllers still reach every action from a
  keyboard on desktop and web.

## Requirements *(mandatory)*

### Functional Requirements

**Independence**

- **FR-001**: Elementium MUST build and run without Element Web, Element Call, any fork of
  either, or the Matrix Widget API, on every platform.
- **FR-002**: The desktop shell, the JS shims and the scripts that fetch, patch, sync and
  bundle Element Web and Element Call MUST be removed from the product once the
  stories that replace them have shipped.
- **FR-003**: The existing native media capabilities (SFU signalling, frame encryption,
  hardware-accelerated encoding, screen and application-audio capture, OS secret storage)
  MUST be carried over, not reimplemented from scratch.

**Interface**

- **FR-004**: Every screen of the client MUST be presented in a 3D interface, on every
  platform.
- **FR-005**: The interface MUST be fully usable with keyboard and pointer on desktop and
  web, and with the headset's own input in VR.
- **FR-006**: Text MUST remain legible at every position and angle the interface places it.

**Account and chat**

- **FR-007**: Users MUST be able to sign in with a password or with single sign-on
  (including OIDC-based homeservers), and to sign out.
- **FR-008**: The client MUST keep the room list and timelines up to date in real time.
- **FR-009**: Users MUST be able to read and send messages in unencrypted and end-to-end
  encrypted rooms.
- **FR-010**: Users MUST be able to verify their own sessions and other users, and to set
  up, use and restore server-side key backup.
- **FR-011**: Session credentials and encryption secrets MUST be kept in the platform's
  secure storage where one exists, and MUST NOT be written to logs.

**Calls**

- **FR-012**: Users MUST be able to start, join and leave group calls over a Matrix SFU,
  interoperable both ways with other MatrixRTC clients such as Element Call.
- **FR-013**: Call media MUST be end-to-end encrypted, with keys distributed and rotated as
  participants join and leave.
- **FR-014**: Outbound video MUST play continuously at the far end for the whole call; a
  receiver MUST NOT be left with a single frame. (Fixes backlog M2.)
- **FR-015**: Users MUST be able to mute and unmute, turn the camera on and off and change
  devices during a call.

**Screen sharing**

- **FR-016**: On the desktop, users MUST be able to share a whole monitor or a single
  application window.
- **FR-017**: On the desktop, a share MUST be able to carry the shared source's audio, and
  for an application share only that application's audio.
- **FR-018**: Desktop screen sharing with audio MUST be available on Linux in the first
  release. Windows and macOS follow in later releases.
- **FR-018a**: Platform-specific capture and media back-ends (screen and window capture,
  application and system audio capture, hardware encode, and other OS-specific media
  services) MUST be isolated behind a common interface, so that additional operating
  systems can be added without changing their callers.
- **FR-019**: In the browser build, screen sharing MUST work to the extent the browser
  allows, and the user MUST be told when audio or a source type is not available.
- **FR-020**: The user MUST always be told what is being shared, video and audio, while a
  share is active.

**Platforms**

- **FR-021**: Elementium MUST ship as a native desktop app (Linux first), as a web build for
  current desktop browsers, and as a standalone app for the Steam Frame.
- **FR-022**: All platforms MUST be built from one codebase, with platform differences
  limited to what the platform forces (capture, input, display).

**Diagnostics**

- **FR-023**: Call diagnostics MUST report, per call, the counters needed to tell a sender
  fault from a receiver fault (frames sent, frames decoded at the far end where known,
  keyframe requests received and answered), following constitution principle II.
- **FR-025**: Each call MUST report media health per track: frame rate sent and shown,
  keyframe and PLI rate, jitter, packet loss, round-trip time, and audio underruns and
  overruns.
- **FR-026**: The user MUST be able to save call diagnostics and recent logs to one file
  from the app, on every platform, with no key, token, SDP or message content in it.

**Interoperability**

- **FR-027**: Elementium MUST follow the latest stable Matrix specification and the current
  revisions of the group-call and SFU proposals that other current clients use. Anything
  it adds MUST be namespaced, recorded with its reason, and optional, so that clients
  without it keep working in the same rooms and calls. Deprecated forms MUST be used only
  while a current client still needs them. The targeted versions MUST be recorded, and
  reviewed when upstream changes.

**Project**

- **FR-024**: The rewrite MUST live in this repository, replacing the current tree, so that
  its history, specs and constitution stay with it.

### Key Entities

- **Account session**: a signed-in device on a homeserver; its credentials, device
  identity and verification state.
- **Encryption identity**: the user's cross-signing keys, device keys and key backup,
  protected by a recovery key or passphrase.
- **Room**: a conversation with members, state and a timeline; may be encrypted.
- **Timeline event**: a message or state change in a room; may be undecryptable until keys
  arrive.
- **Call**: a MatrixRTC session in a room, with its participants, their media tracks and
  the encryption keys in use.
- **Media track**: one participant's audio, camera video, screen video or screen audio.
- **Share source**: a monitor or application chosen to share, with the audio scope that
  goes with it.
- **Platform build**: desktop, web or headset; which capabilities it offers and which it
  must explain as unavailable.

## Success Criteria *(mandatory)*

### Measurable Outcomes

- **SC-001**: The build contains zero Element Web, Element Call, shim or Widget API
  artefacts, checked by listing its inputs.
- **SC-002**: A new user signs in and reaches their room list in under 2 minutes on desktop,
  and the room list appears within 5 seconds of launch for an already-signed-in account
  with 200 rooms.
- **SC-003**: A message sent from another client appears in an open timeline within
  2 seconds of the homeserver accepting it.
- **SC-004**: Encrypted history decrypts after verification or backup restore for at least
  99% of events that another of the user's sessions can decrypt.
- **SC-005**: In a 10-minute call with Element Call, both clients render each other's audio
  and video for the whole call; the far end's decoded frame count advances throughout and it
  requests a keyframe no more than once per 30 seconds after the first 10 seconds (against
  about once a second today, backlog M2).
- **SC-006**: In a 10-minute application share with audio, the far end sees the window
  updating, hears that application, does not hear a second application playing at the
  same time, and audio stays within 150 ms of the picture.
- **SC-007**: The desktop interface holds at least 60 frames per second, and the headset
  holds the headset's native refresh rate, while scrolling a timeline and during a call.
- **SC-008**: Every user story's acceptance scenarios pass on its target platform, and
  US1–US2 pass on all three platforms by the time US5 ships.
- **SC-009**: A user new to Elementium completes sign-in, opens a room and sends a message
  on each platform on the first attempt, without help, in at least 9 of 10 trials.
- **SC-010**: After a one-line change to interface code, rebuilding the desktop
  development build takes 3 seconds or less on the reference development machine, so the
  3D interface can be tuned by eye in a fast edit-run loop.

## Assumptions

- **Chat scope for P1** is what the input names: sign-in, sync, E2EE with verification and
  backup, room list, timeline, sending and receiving. Threads, spaces, reactions, media
  upload, notifications and room administration come in later stories or specs; they are
  not cut, just not first.
- **Platforms**: Linux is the first desktop platform. The web build targets current
  desktop browsers; mobile browsers are out of scope. The Steam Frame build runs
  standalone on the headset, not streamed from a PC.
- **Interoperability** targets the MatrixRTC and LiveKit behaviour that current Element
  Call releases use; older call protocols (legacy one-to-one VoIP) are out of scope.
- **The old client keeps working** until US1 ships; it is retired as each story replaces
  what it did, not all at once.
- **Reference development machine** (SC-010) is Alison's desktop: a current x86_64
  Linux workstation with a high-core-count desktop CPU and fast local SSD storage.
- **M2's root cause is not yet known.** The bitrate overshoot fix is a candidate. The
  diagnosis must be completed (constitution principle V) as part of US2, and SC-005 is the
  test that the fix worked.
- **Steam Frame availability**: US5 assumes hardware or a faithful development target is
  available when that story starts. If it is not, US5 waits and US1–US4 are unaffected.
- **Screen-share audio on other desktop platforms** depends on what each operating system
  exposes. Linux ships first (FR-018, decided by Alison 2026-11-25); how Windows and macOS
  expose application audio is worked out when they are taken on.
- **Product name**: Decision (2026-11-25): the product's display name is **Photon**. It is
  used from the first release, so no rename or data migration is needed. Crate names, the
  repository name and branch names stay as they are. The reverse-DNS domain is still open
  (see Open questions below), and the app id, data directory, keyring service and
  extension namespace all follow it.

## Open questions

- **Which domain for the Photon namespace?** For Alison: the reverse-DNS app id, data
  directory, keyring service name and `EXTENSION_NAMESPACE` (research R15) need a domain
  she controls. Until one is chosen, `io.elementium` stays the provisional value. It must
  be settled before the first release and before any extension ships.

## Notes for `/speckit.plan`

Recorded here, not as requirements, so planning starts from what is already known:

- **A rendering-stack spike comes first.** It must show one codebase drawing the 3D
  interface natively on Linux, in a browser and through OpenXR on an ARM64 headset.
  - Pharos's stack (Dioxus with WebGL2/WebXR) was considered and rejected: it cannot deliver
    a native desktop app, and native desktop is where screen sharing with audio lives.
  - **Bevy on wgpu, with OpenXR for the headset**, is the leading candidate. The spike
    should confirm text rendering quality, input on all three targets, an ARM64 SteamOS
    OpenXR build, and a wasm build.
- **matrix-rust-sdk** is the expected client layer (sync, E2EE, verification, key backup,
  OIDC), replacing what Element Web does today.
- **Media carry-over**: str0m-based WebRTC and LiveKit signalling, LiveKit-compatible frame
  E2EE, the codecs including VAAPI, PipeWire screen and application-audio capture, and the
  keyring move across. The browser build cannot use the native media path and needs the
  browser's own WebRTC and capture; planning decides where that seam sits.
- **Rust traits per platform** (Alison, 2026-11-25): screen and window capture,
  application and system audio capture, hardware encode and other OS-specific media
  (and secret storage) are each defined as Rust traits, with the Linux code (PipeWire and
  the portal, VAAPI) as the first implementation. Windows and macOS are then new trait
  implementations; callers do not change. The browser build's capture should implement
  the same traits where the browser allows.
- **Retired**: `src-tauri/`, `frontend/` (including the shims), the `scripts/*element-web*`
  scripts, `element-web-config/`, `element-web-dist/`, `element-web-patches.md` and the
  bundled Element Call. Specs 007 (Element Web upgrade) and the shim-related parts of 008
  become obsolete.
- The constitution's principles (named errors, instrumentation that separates cause from
  consequence, tests shown to fail, no secrets in logs, diagnosis before fix) apply
  unchanged.
