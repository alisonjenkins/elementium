# Tasks: Share OBS Output Over WHIP

**Input**: spec.md, plan.md, research.md, data-model.md, contracts/

**Tests**: Mandatory (constitution III). Each test task is run and seen failing before the
task after it. Each story tests its observability signals (constitution II).

## Format: `[ID] [P?] [Story] Description`

Stories: **US1** passthrough share from OBS; **US2** settings (on/off, port, token);
**US3** fallback transcode with opportunistic hardware encode; **US4** status, preview and
warnings.

## Phase 1: Setup

- [ ] T001 Add `whip-ingest` feature to `crates/elementium-webrtc/Cargo.toml` (off for wasm), `httparse` and `subtle` as workspace deps, `h264-reader` (research R3)
- [ ] T002 [P] Create `crates/elementium-webrtc/fuzz/` with empty `http_head`, `slice_sniffer`, `sps` targets wired into `just fuzz`

## Phase 2: Foundational seams (blocks all stories)

- [ ] T003 [P] Test: `PublishSpec` default keeps today's codec choice; dictated H.264 is refused with `CodecNotAllowed` when the room disallows it — `crates/elementium-webrtc/src/engine.rs` tests
- [ ] T004 Implement `PublishSpec`, `MediaSession::publish_with`, `SessionError::CodecNotAllowed` in `crates/elementium-platform/src/call_media.rs`; LiveKit honours it in `engine.rs` (`publish_codec` takes the dictated codec) and announces the dictated size
- [ ] T005 [P] Test then implement `EncodedShareSource`, `EncodedMedia`, `EncodedShareEnd` and `FakeEncodedShareSource` in `crates/elementium-platform/src/encoded_share.rs`
- [ ] T006 Test then implement `ShareFeed` with `CapturedFeed` in `crates/elementium-app/src/share/feed.rs`; `ScreenShare` holds a `Box<dyn ShareFeed>`; existing share tests stay green

## Phase 3: US1 passthrough (MVP)

- [ ] T007 [P] [US1] Test: HTTP front end routes and limits per `contracts/whip-endpoint.md` (401 before body read, 409, 411, 413, 415, 431, 405, 404, OPTIONS) — `whip/http.rs`
- [ ] T008 [US1] Implement `whip/http.rs`: loopback listener (127.0.0.1 and ::1), 5 s timeout, `httparse`, constant-time bearer check
- [ ] T009 [P] [US1] Test: SDP gate accepts H.264 pm=1 + Opus, refuses others with the reason — `whip/gate.rs`
- [ ] T010 [P] [US1] Test: SPS → size/profile for 720p/1080p/odd-crop fixtures; slice sniffer flags a B-slice — `whip/gate.rs`
- [ ] T011 [US1] Implement `whip/gate.rs`
- [ ] T012 [US1] Test (harness): str0m WHIP client posts an offer and streams a recorded H.264 + Opus clip; frames out of `WhipIngest` are byte-identical — `crates/elementium-webrtc/tests/whip_ingest.rs`
- [ ] T013 [US1] Implement `whip/session.rs` (ICE-lite loopback, recvonly, MediaData → EncodedMedia, non-loopback sources refused, 10 s no-media end) and `whip/mod.rs` (`WhipIngest` implements `EncodedShareSource`)
- [ ] T014 [US1] Test then implement keyframe forwarding: writer request → one PLI within 500 ms, bursts coalesce; non-contiguous frames dropped until keyframe
- [ ] T015 [US1] Test (fake source + fake session): `start_obs_share` publishes Screen as H.264 at the SPS size on the first keyframe, writes frames, publishes ScreenAudio for Opus, ends cleanly on each `EncodedShareEnd` — `crates/elementium-app/src/call/controls.rs`
- [ ] T016 [US1] Implement `PassthroughFeed` and `start_obs_share`; wire `WhipIngest` at `call/real.rs` (native only)
- [ ] T017 [US1] E2EE test: passthrough H.264 frames encrypt/decrypt against the livekit-client vectors in `elementium-e2ee::h264`
- [ ] T018 [US1] Observability: spans and metrics per spec; tests assert session-state spans and the gate-refusal reason field; token never in captured logs

## Phase 4: US2 settings

- [ ] T019 [P] [US2] Test then implement `ObsWhipPrefs` load/save (defaults on/8189, bad fields fall back) — `crates/elementium-app/src/obs/prefs.rs`
- [ ] T020 [P] [US2] Test then implement `WhipToken` in `SecretStore` (create once, regenerate, redacted Debug)
- [ ] T021 [US2] Share menu on the call bar ("Screen or window", "OBS" / "OBS (off)") and OBS setup card (URL, token copy/regenerate, port, on/off) — `crates/elementium-app/src/ui/obs_setup.rs`
- [ ] T022 [US2] Test: disabled → no listener and no WHIP session armed; enabled but not picked → no listener; port busy → `PortBusy` shown with the setting

## Phase 5: US3 fallback transcode

- [ ] T023 [US3] Test: `CodecNotAllowed` on publish and a mid-call regression both switch to `TranscodeFeed`; the indicator says "transcode" and why
- [ ] T024 [US3] Implement `TranscodeFeed`: decode via the remote-share decoder factory, push pictures into the screen sink; audio stays passthrough
- [ ] T025 [US3] Test: screen encoder in transcode uses the hardware backend when the probe reports one, software when it fails to start (fake probe)

## Phase 6: US4 status, preview, warnings

- [ ] T026 [P] [US4] "Live from OBS" self-view card (size, fps, bitrate); "Show preview" toggle decodes via the remote-share path, off by default
- [ ] T027 [P] [US4] Bandwidth warning when OBS bitrate exceeds the SFU estimate for 5 s
- [ ] T028 [P] [US4] Echo warning: setup card text, plus PipeWire link check from OBS to Photon's playback nodes at share start (Linux backend behind the share-audio trait)

## Phase 7: Polish

- [ ] T029 Fuzz each target 10 min; fix and add regression cases
- [ ] T030 Mutation testing on changed code only
- [ ] T031 Manual quickstart on ali-desktop; record R1/R4/R5 results in research.md; measure SC-1..SC-6
- [ ] T032 Follow-up spec stub: WHIP simulcast (Alison, 2026-11-30: after basic functionality works)

## Dependencies

T001 → T003–T006 → US1 (T007–T018) → US2, US3, US4 (independent of each other) → Polish.
MVP = Phases 1–3 with the token hard-coded off a dev env var (replaced by US2).
