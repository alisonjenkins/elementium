# Contract: MatrixRTC wire (native, no widget)

**Satisfies**: FR-001, FR-012, FR-013, FR-027 · **Date**: 2026-11-25 · **Owner crate**: `elementium-matrixrtc`

This is what Elementium sends and reads to join a call that Element Call participants also
use. Shapes marked **[capture]** are fixed only after tasks T025–T027 record what Element
Call v0.29.0 actually sends (research R3). Until then they are the best current
understanding, taken from today's shims and matrix-js-sdk.

## Protocol versions (constitution VII)

The targeted spec version and MSC revisions are pinned in research R15. In short: Matrix
v1.19, MSC4143 (slots and sticky `rtc.member`), MSC4195 (LiveKit transport), MSC4354
(sticky events) and MSC4140 (delayed events), at the revisions listed there, tested
against Element Call v0.29.0 and lk-jwt-service v0.10.0. Every unstable name below is used
exactly as its MSC spells it, and moves to the stable name only when a spec release has it.

Each shape here is one of three kinds:

| Kind | Rule |
|---|---|
| Current | What the targeted MSC revision and current Element Call use. Sent and read. |
| Legacy | Deprecated, kept only while a current client needs it. Read only, unless the capture shows a current client cannot see us without it. Its code names the client that needs it, and a removal task is recorded. |
| Extension | Ours. Namespaced under `EXTENSION_NAMESPACE` (crates/elementium-matrixrtc/src/namespace.rs, provisionally `io.elementium`), recorded in research R15 with its reason, optional for other clients. No extension name is written out anywhere else. None today. |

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

The endpoint path and the well-known key are checked against MSC4143 revision
`773fe468f` in the capture **[capture]**.

## 2. SFU grant (LiveKit JWT)

1. `POST /_matrix/client/v3/user/{userId}/openid/request_token` returns an OpenID token.
2. `POST {livekit_service_url}/sfu/get` with
   `{"room": "<room id>", "openid_token": {...}, "device_id": "<device id>"}`
   returns `{"url": "<livekit ws url>", "jwt": "<token>"}`.

This is the shape exercised by `frontend/tests/matrixrtc/membership.spec.ts` and
`test-env/README.md`. lk-jwt-service v0.10.0 calls `/sfu/get` and `/get_token` its
standalone, legacy endpoints. The current grant goes through the homeserver, under an
`io.element.msc4195` unstable prefix (MSC4195). That path and its request body are
**[capture]**. `/sfu/get` is kept as legacy only if the capture shows a deployment still
needs it.

The JWT and OpenID token are secrets. Logs carry neither, only the service host and the
HTTP status (constitution IV).

## 3. Membership

| Direction | Event types |
|---|---|
| Read, current | `org.matrix.msc4143.rtc.member` (sticky, MSC4354), `m.rtc.member` once a spec release has it, and `org.matrix.msc4143.rtc.slot` state |
| Read, legacy | `org.matrix.msc3401.call.member`, `m.call.member` |
| Send | **[capture]**: the current form Element Call v0.29.0 sends. A legacy form only if the capture shows a current client needs it to see us |

Legacy state event, one per device (read only, see above). Shape as today's shims parse it:

```json
{
  "type": "org.matrix.msc3401.call.member",
  "state_key": "_<user id>_<device id>",
  "content": {
    "application": "m.call",
    "call_id": "",
    "scope": "m.room",
    "device_id": "<device id>",
    "expires": 14400000,
    "focus_active": {"type": "livekit", "focus_selection": "oldest_membership"},
    "foci_preferred": [{"type": "livekit", "livekit_service_url": "<url>",
                        "livekit_alias": "<room id>"}]
  }
}
```

The `state_key` form and `expires` value are **[capture]**. MSC4143's sticky-event
`m.rtc.member` form is **[capture]**, including whether the `msc4354_sticky_key` field is
needed.

**Leave**: send empty content (`{}`) for our state key. When the app exits uncleanly, the
`expires` window lets other clients drop us. If the server supports delayed events, a
delayed leave is also scheduled at join **[capture]**.

**Validation**: membership whose `expires` time has passed, or whose focus is not of type
`livekit`, is ignored. Each one ignored is counted by reason.

## 4. Encryption keys

- Type: `io.element.call.encryption_keys` (the unstable name of `m.rtc.encryption_key`).
- Delivery: encrypted to-device (Olm) to each participant device in the membership set.
  Delivery through a room event is read for interop only **[capture]**.
- Content: `{"keys": [{"index": <u8>, "key": "<base64>"}], "call_id": "", "device_id":
  "<device id>", ...}`. The other fields are **[capture]**.
- Rotation (FR-013): on a **join**, send the current key to the new device only. On a
  **leave**, generate a new key, send it to everyone who remains, and switch to it after
  the delay Element Call uses **[capture]**.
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
**[capture]** above becomes a parse-and-emit test against those fixtures. Each test is shown
to fail before the code exists (constitution III).
