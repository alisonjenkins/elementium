# Contract: MatrixRTC wire (native, no widget)

**Satisfies**: FR-001, FR-012, FR-013, FR-027 · **Date**: 2026-11-25 · **Owner crate**: `elementium-matrixrtc`

This is what Elementium sends and reads to join a call that Element Call participants also
use. The shapes below are fixed from the capture of 2026-11-25 (tasks T025–T027, research
R3). A **[capture]** marker that is left open means the capture did not exercise that
path. The reason is given where the marker stands, and in "Not captured" at the end.

## Capture provenance

Two participants joined, talked and left in one encrypted room. Their logs are checked in
as `crates/elementium-matrixrtc/tests/fixtures/element-call-0.29.0-participant-{a,b}.json`
(called **A** and **B** below). Each file is `{meta, entries[]}`.

| Component | Version |
|---|---|
| Element Web | v1.12.25 |
| Element Call (embedded) | 0.29.0 |
| Synapse | 1.166.0 (image tag `:latest`, so this drifts) |
| LiveKit server | 1.13.5 |
| lk-jwt-service | unpinned (`:latest` in `test-env/docker-compose.yml`) |

Citation form: `A[48]` is `entries[48]` of participant A. Every event is logged more than
once (widget frame and top frame, send and recv). A citation names one entry, the one with
`frame: "widget"` and `via: "send"`, or the `kind: "http"` entry when there is one. The
`action`, `data.type` and `url` keys can be grepped to find the others.

**What the capture covers.** The legacy path only. Element Web 1.12.25 does not
implement the newer MSC4515 and MSC4533 widget actions, and Synapse does not implement
sticky events. See "Not captured".

## Protocol versions (constitution VII)

The targeted spec version and MSC revisions are pinned in research R15. In short: Matrix
v1.19, MSC4143 (slots and sticky `rtc.member`), MSC4195 (LiveKit transport), MSC4354
(sticky events) and MSC4140 (delayed events), at the revisions listed there, tested
against Element Call v0.29.0 and an unpinned lk-jwt-service (see Capture provenance). Every unstable name below is used
exactly as its MSC spells it, and moves to the stable name only when a spec release has it.

Each shape here is one of three kinds:

| Kind | Rule |
|---|---|
| Current | What the targeted MSC revision and current Element Call use. Sent and read. |
| Legacy | Deprecated, kept only while a current client needs it. Read only, unless the capture shows a current client cannot see us without it. Its code names the client that needs it, and a removal task is recorded. |
| Extension | Ours. Namespaced under `EXTENSION_NAMESPACE` (crates/elementium-matrixrtc/src/namespace.rs, `com.alisonjenkins.photon`, confirmed 2026-11-25; names look like `com.alisonjenkins.photon.*`), recorded in research R15 with its reason, optional for other clients. No extension name is written out anywhere else. None today. |

## 1. Transport discovery

Order:

1. `GET /_matrix/client/unstable/org.matrix.msc4143/rtc/transports` (authenticated)
   → `{"rtc_transports":[{"type":"livekit","livekit_service_url":"<url>"}]}`
2. Otherwise, the `.well-known/matrix/client` key `org.matrix.msc4143.rtc_foci`
   → `[{"type":"livekit","livekit_service_url":"<url>"}]`
3. Otherwise, a distinct `TransportDiscoveryError::NoneAdvertised`. Never fall back
   silently.

Each step that fails is logged with its cause: HTTP status, parse error or absent key
(constitution II). Elementium uses only transports of type `livekit`. It logs and skips
any other type.

The test-env serves (1) through the nginx shim, because Synapse has no such endpoint
(`test-env/rtc-transports.conf`).

**[capture] left open.** Neither fixture holds a `GET .../rtc/transports` request, a
`.well-known` read or a `get_rtc_transports` widget action (grep `transports`: it appears
only in the capability lists, `A[10]`..`A[21]`, never as a request). Element Call fell back
to the `livekit_service_url` in its own `config.json` (see §2). The endpoint path and the
well-known key therefore stay checked against MSC4143 revision `773fe468f` on paper only.

## 2. SFU grant (LiveKit JWT)

1. `POST /_matrix/client/v3/user/{userId}/openid/request_token` returns an OpenID token.
2. `POST {livekit_service_url}/sfu/get` with
   `{"room": "<room id>", "openid_token": {...}, "device_id": "<device id>"}`
   returns `{"url": "<livekit ws url>", "jwt": "<token>"}`.

Captured (**[capture]** resolved for the legacy path). In order, in both files:

1. The widget calls `get_openid` (`A[42]`, `B[42]`).
2. The host calls `POST /_matrix/client/v3/user/{userId}/openid/request_token` with body
   `{}`. It returns 200 with `access_token`, `token_type`, `matrix_server_name`,
   `expires_in` (`A[44]`).
3. The widget calls `POST {livekit_service_url}/sfu/get` with `room`, `openid_token`
   (the four fields from step 2) and `device_id` (`A[45]`). It returns 200 with `url` and
   `jwt`.
4. The membership state event is sent within 40 ms (`A[48]`).

This is also the shape exercised by `frontend/tests/matrixrtc/membership.spec.ts` and
`test-env/README.md`. lk-jwt-service calls `/sfu/get` its standalone, legacy endpoint.

**Correction.** The earlier text treated `/sfu/get` as legacy that a deployment might still
need. Element Call 0.29.0 against Synapse 1.166.0 used it as its only grant path. So today
`/sfu/get` is what a current client sends, and it stays a **Current** shape until a capture
of the delegated path exists.

**[capture] left open: the delegated path.** The homeserver-side grant (MSC4195 prefix
`io.element.msc4195`, MSC4533 `rtc_livekit_get_token`) never ran. Element Call fell back to
`config.json` (`livekit_service_url`) after about 30 s of retries. The only homeserver call
under that prefix is
`POST /_matrix/client/unstable/io.element.msc4195/rtc/livekit/delegate_delayed_leave`,
which Synapse answered with 404 (`A[126]`, `B[93]`). The request path and body for the
grant are not in the fixtures.

**Path selection.** Decision (2026-11-25, research R15): both paths, preferring delegated.

- Both implement one trait in crates/elementium-matrixrtc/src/sfu_grant.rs. Callers get a
  LiveKit URL and JWT and do not know which path ran.
- Delegated (MSC4533 token via the homeserver, MSC4515/MSC4519 discovery, MSC4195 delayed
  leave) runs when the homeserver advertises it.
- Otherwise, or when the homeserver does not advertise it, the legacy path above runs:
  OpenID `request_token`, then `/sfu/get`.
- The log records which path ran and why, with the HTTP status of any failed delegated
  step (constitution II). It never records a token.
- The legacy path is tested against the 0c fixtures. The delegated path is tested against
  a fake homeserver until a released server implements it; its shapes stay
  **[capture] left open** until then.

The JWT and OpenID token are secrets. Logs carry neither, only the service host and the
HTTP status (constitution IV).

## 3. Membership

| Direction | Event types |
|---|---|
| Read, current | `org.matrix.msc4143.rtc.member` (sticky, MSC4354), `m.rtc.member` once a spec release has it, and `org.matrix.msc4143.rtc.slot` state |
| Read, legacy | `org.matrix.msc3401.call.member`, `m.call.member` |
| Send | `org.matrix.msc3401.call.member` state event, as captured below. This is the only membership form Element Call 0.29.0 sent (`A[48]`, `B[48]`) |

**Correction.** The earlier text assumed the current client sends the sticky
`org.matrix.msc4143.rtc.member` form and that `org.matrix.msc3401.call.member` is legacy,
read only. The capture contradicts that. The widget requested the
`org.matrix.msc4143.rtc.member` send and receive capabilities (`A[12]`) and never sent one:
no entry has that `data.type`. Element Call 0.29.0 sent the `msc3401` state event on join
and on leave. So the legacy-named event is the one that other current clients see. Whether
Elementium sends it, or the not-yet-captured sticky form, is for the owner (research R15).

State event, one per device. Captured from `A[48]` (HTTP form `A[50]`):

```json
{
  "type": "org.matrix.msc3401.call.member",
  "state_key": "_<user id>_<device id>_m.call",
  "content": {
    "application": "m.call",
    "call_id": "",
    "scope": "m.room",
    "device_id": "<device id>",
    "membershipID": "<user id>:<device id>",
    "expires": 14400000,
    "m.call.intent": "video",
    "focus_active": {"type": "livekit", "focus_selection": "multi_sfu"},
    "foci_preferred": [{"type": "livekit", "livekit_service_url": "<url>",
                        "livekit_alias": "<room id>"}]
  }
}
```

**[capture] resolved.** `state_key` is `_@user:server_DEVICE_m.call` (`A[48]`). The
`expires` value is 14400000 ms (4 h). `focus_active.focus_selection` is `multi_sfu`.

**Corrections to the earlier shape.** The state key ends in `_m.call`. The content carries
two fields the contract did not list, `membershipID` and `m.call.intent`. Both were present
in both participants' events. `focus_selection` is `multi_sfu`, not `oldest_membership`.

**[capture] left open: sticky `m.rtc.member`.** No `org.matrix.msc4143.rtc.member` event
was sent, and the fixtures hold no `rtc.slot` state. Synapse 1.166.0 has no sticky events
(MSC4354, MSC4407). One neighbouring fact is captured: the call notification
`org.matrix.msc4075.rtc.notification` (`A[64]`) carries `msc4354_sticky_key`
(`m.call#ROOM`), `slot_id`, `lifetime` 90000 and an `m.relates_to` of type `m.reference`
that points at our membership event. The widget sets `sticky_duration_ms` 110000 beside it.
The server has no sticky support, so it went out as a normal room event, encrypted as
`m.room.encrypted` (`A[72]`). Whether `msc4354_sticky_key` is needed on a membership event
stays open.

**Leave** (captured): send empty content (`{}`) for our state key (`A[108]`, HTTP form
`A[110]`, `B[70]`). When the app exits uncleanly, the `expires` window lets other clients
drop us.

**[capture] resolved, with a negative result.** No delayed leave was scheduled. The fixtures
hold no delayed-event request, and the capability lists show only the request for it
(`org.matrix.msc4157.send.delayed_event`, `A[12]`). The log says "endpoint is not
supported". The one homeserver call that looks related, `delegate_delayed_leave`, returned
404 (`A[126]`, `B[93]`). What a delayed leave looks like on the wire stays open: see "Not
captured".

**Validation**: membership whose `expires` time has passed, or whose focus is not of type
`livekit`, is ignored. Each one ignored is counted by reason.

## 4. Encryption keys

- Type: `io.element.call.encryption_keys` (the unstable name of `m.rtc.encryption_key`).
- Delivery (captured): encrypted to-device. The widget asks the host with
  `send_to_device` and `encrypted: true`, one message per recipient device (`A[87]`). The
  host Olm-encrypts and sends `PUT /sendToDevice/m.room.encrypted/{txn}` with
  `algorithm: m.olm.v1.curve25519-aes-sha2` (`A[89]`). Inbound keys arrive the same way,
  with `sender` and `sender_device_keys` added by the host (`A[90]`).
  **[capture] resolved, negative:** no key was sent as a room event in either file, although
  the widget holds that permission
  (`org.matrix.msc2762.send.event:io.element.call.encryption_keys`, `A[12]`). Delivery
  through a room event is not observed, so it is not read.
- Content (captured, `A[87]`, `A[90]`):
  `{"room_id": "<room id>", "member_id": "<user id>:<device id>",
  "media_key": {"index": <u8>, "key": "<base64>"}, "keys": {"index": <u8>, "key":
  "<base64>"}, "member": {"claimed_device_id": "<device id>", "id": "<user id>:<device
  id>"}}`. `media_key` and `keys` hold the same value in the capture.
  **Correction.** The earlier shape had `keys` as an array and carried `call_id` and
  `device_id`. The capture has `keys` as one object, no `call_id`, no top-level
  `device_id`, and adds `room_id`, `member_id`, `media_key` and `member`.
- Rotation (FR-013): on a **join**, send the current key to the new device only. On a
  **leave**, generate a new key and send it to everyone who remains.
  Captured: when B joined (membership seen at `A[75]`, 67488 ms), A sent its key to B only,
  index 1, 23 ms later (`A[87]`). B sent index 0 to A on joining (`B[65]`). Do not assume
  the first key sent is index 0. When B left (`B[70]`), B sent a key with index 1, 17 ms
  later (`B[83]`), and A received it (`A[102]`).
  **[capture] left open: the delay before switching to a new key.** A, the remaining
  participant, sent no key between B's leave (`A[95]`, 77910 ms) and A's own leave
  (`A[108]`, 85906 ms). The capture is too short to show when Element Call switches over.
- Logs carry the key index, the recipient count and the delivery result. Keys never appear
  in logs. The existing shims already log to-device sends in this redacted form
  (`frontend/src/shim/widget-api-log.ts`), so the Rust crate keeps the same field set.

## 5. Media

After the grant, `CallMediaBackend::connect` joins the LiveKit room at `url` with `jwt`
(contracts/platform-traits.md). Each participant's frame key comes from §4, through
`set_frame_key`. The frame-encryption format is the one `elementium-e2ee` already
interoperates with.

## Conformance tests

- Each current shape has a fixture test that parses the captured event and emits one
  that matches it, field for field.
- Each legacy shape has a read test, and the test's comment names the client that still
  needs it.
- A test fails if anything we send uses a bare `m.` name that the targeted spec version
  or MSC revision does not define (FR-027).
- When R15 moves to a new revision, the fixtures are re-captured and these tests show
  what changed.

## Test fixtures

The redacted capture from T027 lives in `crates/elementium-matrixrtc/tests/fixtures/`. Every
captured shape above becomes a parse-and-emit test against those fixtures. Each test is
shown to fail before the code exists (constitution III). The **[capture]** markers left
open have no fixture, so they get no test until a capture exists.

## Not captured

Each item below is absent from the fixtures. A capture needs an Element Web and a Synapse
that implement the feature. Check which releases do before booking the run. This document
names no version for that.

| Feature | Why it is missing | What would capture it |
|---|---|---|
| MSC4515 `get_rtc_transports` widget action, and transport discovery (§1) | Element Web 1.12.25 does not implement the action. No transports request or well-known read appears in the fixtures. | An Element Web that implements MSC4515, against a homeserver that serves the transports endpoint. |
| MSC4533 `rtc_livekit_get_token` and the MSC4195 delegated grant (§2) | Element Web 1.12.25 does not implement MSC4533. Element Call fell back to `config.json` after about 30 s. | An Element Web that implements MSC4533 and a Synapse that implements MSC4195 delegation. |
| `delegate_delayed_leave` (MSC4533, MSC4195) | Synapse 1.166.0 returned 404 for `POST /_matrix/client/unstable/io.element.msc4195/rtc/livekit/delegate_delayed_leave` (`A[126]`, `B[93]`). | The same pair as the row above. |
| MSC4140 delayed leave | The log says "endpoint is not supported". No delayed event was sent. | A Synapse that supports delayed events and an Element Web that schedules one. |
| MSC4143 `org.matrix.msc4143.rtc.member` and `rtc.slot` | The widget requested the capability and never sent the event (§3). | An Element Call build that sends the sticky form, which needs sticky events on the server. |
| Sticky events (MSC4354, MSC4407) | Synapse 1.166.0 has no sticky events, so the notification went out as a normal event (§3). | A Synapse that implements them. |

