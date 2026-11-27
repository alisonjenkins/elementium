# Data Model: Standalone 3D Elementium

**Feature**: [spec.md](./spec.md) · **Plan**: [plan.md](./plan.md) · **Date**: 2026-11-25

Entities from the spec's Key Entities, with the fields, relationships, validation rules and
state transitions planning needs. Most Matrix state is owned by the client SDK and its
store (research R2); this document names what the application layer reads and holds, not
the SDK's internal schema.

Ownership legend:

- **SDK**: persisted and owned by the Matrix client layer; the app reads it through
  observable streams and never writes its own copy.
- **App**: held by Elementium in memory for a lifetime stated per entity.
- **Secret**: stored only through `SecretStore` (contracts/platform-traits.md), never in a
  plain file and never logged (constitution IV).

---

## AccountSession — SDK + Secret

A signed-in device on one homeserver. One per account; multi-account is out of scope for
US1.

| Field | Type | Notes |
|---|---|---|
| `user_id` | Matrix user id | validated by the SDK's parser; never truncated in logs |
| `device_id` | Matrix device id | |
| `homeserver` | URL | discovered from `.well-known`, redacted per constitution IV in logs |
| `auth_kind` | `Password` \| `Oidc` | which flow created the session |
| `tokens` | access + refresh | **Secret**. Refresh handled by the SDK; the app persists the result through `SecretStore` |
| `store_passphrase` | bytes | **Secret**. Unlocks the SDK's encrypted local store |
| `verification` | `Unverified` \| `Verified` | from the SDK's own-device trust state |

State transitions:

```text
SignedOut --login(password|oidc)--> SignedIn(Unverified)
SignedIn(Unverified) --verify(emoji|qr) or restore(recovery key)--> SignedIn(Verified)
SignedIn(*) --token refresh fails permanently--> SoftLoggedOut --re-auth--> SignedIn(*)
SignedIn(*) --logout--> SignedOut   (secrets deleted from SecretStore; store wiped)
```

Validation: a session restored at launch whose secret is missing from `SecretStore`
is a distinct error (`SessionRestoreError::SecretMissing`), not a silent sign-out
(constitution I).

## EncryptionIdentity — SDK + Secret

Cross-signing keys, device keys, key backup and the recovery key or passphrase.

| Field | Notes |
|---|---|
| `cross_signing` | `Absent` \| `Present{trusted: bool}` |
| `backup` | `Disabled` \| `Enabled{version}` \| `Restoring{done, total}` |
| `recovery` | `Disabled` \| `Incomplete` \| `Enabled` (SDK recovery state) |

The recovery key is shown once at setup and never stored by the app. Restore progress
(`done`, `total`) feeds the "history is decrypting" indicator.

## Room — SDK

| Field | Notes |
|---|---|
| `room_id` | |
| `display_name` | computed by the SDK |
| `encrypted` | bool |
| `unread` | counts and highlight counts |
| `membership` | `Joined` \| `Invited` \| `Left` |
| `active_call` | `Option<CallSummary>`, derived from MatrixRTC membership state (see Call) |

The room list is the SDK's sliding-sync room list service. Ordering and filters are the
SDK's; the 3D layout only places what it is given.

## TimelineEvent — SDK

| Field | Notes |
|---|---|
| `event_id` / local echo id | local echo until the server accepts it |
| `sender` | user id + display name + avatar |
| `content` | `Text` \| `Notice` \| `Emote` \| `Unsupported{type}` for US1 |
| `decryption` | `Plain` \| `Decrypted{trust}` \| `UnableToDecrypt{reason}` |
| `send_state` | `Sending` \| `Sent` \| `Failed{error}` (own events only) |

Transitions: `UnableToDecrypt` → `Decrypted` when keys arrive (backup restore, forwarded
key). The timeline item updates in place; the 3D view re-renders that item only.

`Unsupported{type}` is shown as a one-line placeholder naming the type, so later stories
(reactions, media, threads) add renderers without changing the model.

## Call — App (lifetime: from join to leave)

A MatrixRTC session in a room, as seen by this device.

| Field | Notes |
|---|---|
| `room_id` | |
| `transport` | the chosen SFU (LiveKit URL + JWT service), from MSC4143 transports (contracts/matrixrtc-wire.md) |
| `own_membership` | our membership event state key and expiry |
| `participants` | `Vec<Participant>` keyed by (user id, device id, membership id) |
| `key_ring` | `CallKeyRing`, see below |
| `state` | see transitions |
| `diagnostics` | `CallDiagnostics` (contracts/call-diagnostics.md) |

State transitions:

```text
Idle --join--> Joining{membership_sent, jwt, sfu_connected}
Joining --all three done--> Connected
Connected --SFU signalling lost--> Reconnecting{attempt} --restored--> Connected
Reconnecting --gave up--> Failed{error}
Connected|Reconnecting --leave--> Leaving --membership removed, media released--> Idle
```

Each `Joining` sub-step reports separately, so "never sent membership", "JWT refused" and
"SFU unreachable" are three different failures in the log (constitution II).

Transitions the diagram leaves open (decided overnight, review; implemented in
`crates/elementium-app/src/call/state.rs`):

- `Joining` steps: the membership and the JWT start together; the SFU connection starts
  when the JWT arrives and cannot complete before it. The membership may land after the SFU.
  A step reported twice, or any event that does not apply, is refused and changes nothing.
- `Tick` is a no-op outside a waiting reconnect, never an error.
- A `Joining` sub-step failing goes to `Failed` with a step-specific error
  (`MembershipNotSent`, `JwtRefused`, `SfuUnreachable`); no automatic retry.
- `Joining|Failed --leave--> Leaving` as well, so a half-made join removes its membership
  and releases media. `Failed` cannot `join` again; it must leave first.
- `Reconnecting{attempt}`: attempt 1 starts at once on signalling loss. After a failed
  attempt the next waits `1 s * 2^(n-1)`, capped at 30 s. After 6 failed attempts the call
  goes to `Failed{ReconnectGaveUp}`. Both numbers are a `ReconnectPolicy`, not fixed.
- `Leaving` ends in `Idle` once both the membership removal and the media release have
  reported, in either order. A failed step reports `LeaveStepFailed{step, reason}` and counts
  as finished for that step; nothing is retried (the server-side delayed leave covers a failed
  removal). Each failure is logged as a warning. Outside `Leaving` it is an invalid transition.

### Participant

| Field | Notes |
|---|---|
| `user_id`, `device_id`, `membership_id` | identity as advertised in membership |
| `tracks` | `Vec<MediaTrack>` |
| `encryption_key_index` | latest key index received from them |
| `decrypt_state` | `NoKey` \| `Decrypting` \| `Failing{since}` |

### CallKeyRing — Secret in memory (never persisted, never logged)

| Field | Notes |
|---|---|
| `own_keys` | ring of our keys by index; rotated on membership change |
| `remote_keys` | per participant, per index |

Rules (FR-013): on a participant **join**, the current key is sent to them; on a
participant **leave**, a new own key is generated, distributed, and used after the
agreed delay. Logs carry key *indices* and counts only.

## MediaTrack — App

| Field | Notes |
|---|---|
| `kind` | `Audio` \| `Video` |
| `source` | `Microphone` \| `Camera` \| `ScreenVideo` \| `ScreenAudio` |
| `direction` | `Local` \| `Remote{participant}` |
| `codec` | negotiated codec name |
| `muted` | bool |

At most one track per (`direction`, `source`) per participant. Camera and screen video
are separate tracks, as are microphone and screen audio (carried over from spec 008).

## ShareSource — App (lifetime: one share)

| Field | Notes |
|---|---|
| `kind` | `Monitor` \| `Window` |
| `handle` | platform-opaque handle returned by `ScreenCaptureBackend` |
| `audio_scope` | `None` \| `Application{app}` \| `SystemMix` \| `Unavailable{reason}` |
| `audio_scope_shown` | bool; must be true before audio is published (FR-020, US3 #5) |

Validation: `audio_scope` is decided before the share is published; when application
scope is unavailable the share falls back to `SystemMix` only after the user is told
(spec 008's rule, kept).

## PlatformBuild — compile-time

| Variant | Offers | Explains as unavailable |
|---|---|---|
| `Desktop(Linux)` | all FRs | — |
| `Web` | US1, calls, browser-limited share | share audio where the browser has none; window capture where the browser has none |
| `Headset(SteamFrame)` | US1, calls | screen share (not in scope for US5) |

Represented as a capability set computed at startup from the compiled backends and runtime
probes, so the UI asks "is share-audio available?" rather than "am I on the web?".
