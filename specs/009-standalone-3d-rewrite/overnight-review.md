# Overnight run, 2026-11-25 to 2026-11-27: what to review

This note lists what the unattended run decided for you and what it left undone.
Nothing was pushed. All work is on the local branch `009-standalone-3d-rewrite`.

## 1. How to find every decision

Each decision the run made without you carries the words "decided overnight, review".
To list them:

```bash
rg -n -i "decided overnight" --glob '!.claude/**'
```

On 2026-11-27T05:00Z this found 33 markers in 16 files. Most are in research.md (7),
.cargo/mutants.toml (6) and crates/elementium-matrixrtc (13).

## 2. Decisions not marked in a file

Agents reported these in hand-backs only. Each one is a choice you may want to change.

| Area | Decision |
|---|---|
| Test control (T115) | No contract existed, so the protocol is described in the test_control.rs module doc |
| Test control (T115) | `join` is refused unless the call is Idle, and times out after 30 s |
| Test control (T115) | `leave` is allowed from Failed. There are no mute or camera commands |
| Share (T121–T126) | One tracing span per operation: share.start, share.stop, share.audio.start, share.audio.stop |
| Share (T121–T126) | `ShareTransport` is not `Send`. The end of a share is pulled with `poll_end()`, not pushed |
| Share (T121–T126) | `scope_label` duplicates `scope_name` |
| Client mutants | The confirm run scored 88.1%. Later tests kill diff.rs:112 and verification.rs:60/107. Two survivors stay: the QrV1 arm and the Driver::step duplicate check (research.md R14) |
| Mutants config | Line-pinned exclusions drift when code moves. Six were re-anchored (b207a61). Re-check them after edits to those files |
| R12 | No debug-info change was kept. Every setup gained under 20% |
| Web build (T138) | `just web-check` passes. For the app, `future_not_send` and `arc_with_non_send_sync` are allowed by `-A` flags in the recipe, to keep target cfgs out of the source outside platform.rs. The client crate allows them in its lib.rs on wasm32 instead |
| Web build (T138) | The client still has 5 per-function `future_not_send` allows that the crate-wide one makes redundant |
| Dev shell | `flake.nix` builds wasm-bindgen-cli 0.2.130 (the version `Cargo.lock` pins) and adds headless Chromium and chromedriver, so `cargo test --target wasm32-unknown-unknown` runs browser tests. The nixpkgs input is unchanged |
| Web secrets (T144) | The secret's name is bound into the encryption, so a value copied under another name fails to open |
| Web secrets (T144) | Secret names are stored in plain text. Only values are encrypted |
| Web secrets (T144) | `create` refuses to overwrite an existing store. An empty passphrase is refused |
| Web secrets (T144) | Unlocking runs Argon2 on the page thread, so the page freezes while it runs. A worker would fix it |
| Web secrets (T144) | Deleting the database while a store is open hangs; the test closes the store first |
| Web tracing (T141) | `redact.rs` and `diagnostics_buffer.rs` are copied from the app, not shared. Native and web redaction can drift until both move into one crate |
| Web tracing (T141) | The web redaction pattern also covers `passphrase`. The native one does not |
| Web tracing (T141) | Web log lines have no timestamps, because `SystemTime` panics on wasm32 |
| Web tracing (T151) | The download's object URL is revoked right after `click()`. Firefox can cancel a download revoked that early; a short delay before revoking is the usual fix. Only Chromium was tested |
| Call keys | Keys are accepted from any Olm-authenticated sender whose `member_id` matches, not only participants already seen in room state, so a key that arrives before the poll is kept |
| Call keys | On a leave we rotate and send the new key to everyone left, then switch after `DEFAULT_KEY_SWITCH_DELAY_MS`. A joiner gets the current key |
| Call keys | An unknown device is a failed send. There is no plaintext or all-devices fallback |
| Call keys | Some accessors and the client and app key tests were not run red first |
| SC-005 (T117) | Decided overnight, review: SC-005 is measured with a new `native-app-keyframe-rate.spec.ts` (native app with synthetic media, one Chromium far end, the unchanged `keyframe-verdict.ts`) rather than a native mode in `keyframe-rate.spec.ts`, which needs a v4l2loopback camera. Two 600 s runs at 6770541 passed with `pliCount` 0 -> 0 and no decode stall (quickstart §6). The encoder kind and the app's `keyframe_requests_received` are not printed, and only one receiver was tried |
| Web stats (T148) | Received fps is the `framesDecoded` rate, because `getStats()` has no rendered-frame counter |
| Web stats (T148) | Outbound loss is lost over packets sent in the window. RTT falls back to the selected candidate pair when there is no receiver report |
| Web stats (T148) | Playout underruns are `synthesizedSamplesEvents`. Overruns have no browser counter and stay empty |
| Web stats (T148) | The output types are redefined in elementium-web, named after elementium-platform's. Not yet fed from a real `RTCPeerConnection` (T147) |
| Web E2EE (T140) | The browser encrypts frames with `elementium-e2ee` itself, compiled to wasm32, not WebCrypto. One framing implementation for both, and WebCrypto is async, which a per-frame transform can't use |
| Web E2EE (T140) | `elementium-e2ee` now uses `web_time::Instant` (std on native) and aes-gcm without default features. No framing or crypto change; its 55 tests pass |
| Web E2EE (T140) | The unused `rand` was removed from `elementium-e2ee`, and `elementium-types` enables uuid's `js` feature on wasm32 (merge c419a58). Both crates now build alone for wasm32 |
| Web E2EE (T140) | The interop tests run in headless Chromium only. The transform and worker wiring (rest of T149) is not done |
| Web tracing (T141) | The test plants a token, `Bearer`, a password and a passphrase. No message body is planted: keeping bodies out of logs rests on not logging them |
| Web E2EE transform (T149) | Script transform first, then `createEncodedStreams`, else an Unsupported error. Detected by feature. A frame that fails to encrypt or decrypt is dropped and counted |
| Web E2EE transform (T149) | The worker uses default `E2eeOptions`; no ratchet options reach it yet. The caller passes the media kind; no per-frame codec detection |
| Web E2EE transform (T149) | The page posts its compiled wasm module to the worker, because the glue has no wasm URL under the test runner. The worker posts drop totals on every dropped frame, unthrottled |
| Web E2EE transform (T149) | Tested in headless Chromium only (both paths, VP8 and Opus). No H.264 loopback. A worker load failure blocks frames and is not yet shown in the UI. Nothing in the app calls it yet (T147, T150) |
| Web tests | `.cargo/config.toml` sets `WASM_BINDGEN_TEST_TIMEOUT=180`; the runner's default caps a whole test binary at 20 s |
| Frame slots (gap 2) | A frame whose mid has no known participant yet is dropped and counted (`unrouted_frames()`), not held. The count is not logged or shown yet |
| Frame slots (gap 2) | A participant who leaves is forgotten, but their slots stay, so a tile can keep its last frame |
| Frame slots (gap 2) | The tests were written together with the code, not run red first |
| Capture end (gap 4) | X11 treats a window the server no longer lists for 3 frames (~100 ms) as closed. A missing monitor needs the full 90-frame run, because a display change can hide it briefly |
| Capture end (gap 4) | Only the pure decision functions are tested; the capture loops need a real X server or compositor. The legacy callback `ScreenCapturer::start` paths do not signal |
| Web host (T152) | Missing WebGPU stops the page (no WebGL2 fallback). Missing insertable streams shows a banner that calls are unavailable, then loads the app, since chat does not need it |
| Web host (T152) | Fonts: Noto Sans (Latin) plus Noto Sans CJK JP (kana and Han, so Han draws in Japanese forms), one weight each, ~10.6 MB, subset in flake.nix. Hangul is not covered (~3 MB more) |
| Web host (T152) | `wasm-opt -Os --all-features`, and a new `[profile.web]` (opt-level s, thin LTO). The page hides Bevy's intentional "Using exceptions for control flow" error |
| Web host (T152) | `real_client_handle` used to return `BrowserNotReady` on wasm32 because the SDK client is not `Send`, so the app exited early. It now returns a handle over the real client (`web_client.rs`). The canvas, the shipped fonts and the 12 MB wasm size are still untested in a running browser |
| Web client handle | The `!Send` client stays on the page's thread in a `LocalActor` (`elementium-platform`); `WebClientPort` posts each call to it. The `poll_*` methods read an inbox a pump job fills, so room-list, timeline and verification updates show up one frame late. Chosen over an `unsafe impl Send` wrapper, which the codebase has no precedent for. Only the actor is unit-tested; the port is checked by `just web-check` and not yet run in a browser |
| Web media (T145, T146) | None of the browser media code has run: every path needs a real camera, mic or screen, which the run never opened. Only pure logic is tested (constraints, device mapping, error mapping, caps, the `ended`→`CaptureEnd` wiring) |
| Web media (T145, T146) | Video frames come from a hidden `<video>` plus a canvas on `requestAnimationFrame`, not `MediaStreamTrackProcessor`, which Firefox lacks. A hidden tab slows it. Audio uses the deprecated `ScriptProcessorNode`; an `AudioWorklet` is the follow-up |
| Web media (T145, T146) | A dismissed picker and a blocked permission both raise `NotAllowedError`. A message containing "by system" maps to PermissionDenied, anything else to Cancelled |
| Web media (T146) | Share audio is offered only on Chromium (user-agent check). `ShareAudioBackend::start` has no source id, so it takes the latest pick's audio track |
| Web call media (T147) | Joins with `sdk=rust` and `protocol=9`. A failed connect is classified by fetching `/rtc/validate`: 401 or 403 is Unauthorized, a network failure is Unreachable, anything else is Signalling |
| Web call media (T147) | The trait passes only a track kind, so the caller injects a `TrackProvider` that returns the `MediaStreamTrack` for a kind. Nothing in the app provides one yet, so `PlatformBackends` has no browser call media (rest of T150) |
| Web call media (T147) | `publish` waits up to 10 s for `TrackPublished` before adding the transceiver. `unpublish` removes the track and renegotiates; native only mutes |
| Web call media (T147) | VP8 is forced with `setCodecPreferences`. The receive codec is read from the SFU's offer SDP; a codec other than VP8, H.264 or audio is reported as unsupported media |
| Web call media (T147) | A browser without the E2EE transform API cannot join (Signalling error). There is no reconnect: a failed peer connection or a closed socket ends the call |
| Web call media (T147) | Tested in headless Chromium against a scripted in-page SFU with synthetic media only. Not run against a real LiveKit server, Firefox, inbound E2EE through the session, or H.264 receive. Outbound audio stats and inbound frame counts are missing |
| Web capture (fix) | `MediaStreamTrack::clone()` is the JS clone, which made a new live track. `capture_handle` used it, so a camera, mic or screen could stay in use after stopping. Fixed in d703866; there is no test, because a browser cannot list live clones |
| Call plugins (gap 3) | `assembly::add_call_plugins` adds `CallPlugin`, `TilesPlugin` and `SharePlugin`. `TilesPlugin` is not inside `CallPlugin`, because it needs `Assets<Image>` and several tests run `CallPlugin` on `MinimalPlugins` |
| Call diagnostics (gap 3) | Call lines go to their own ring of 360 lines, so a chatty log cannot push them out. Saved diagnostics include the call section. Native only: the browser build has its own diagnostics buffer and its `Logging::call_lines()` is empty |
| Browser passphrase | The browser build asks for a passphrase before sign-in and opens the secret store with it; the passphrase is not kept. A passphrase given by test-control skips the prompt. The prompt takes the sign-in panel's place. Tested headless only: no browser run, and Argon2 may freeze the page before "Unlocking" paints |
| Browser passphrase | "Forget saved sign-in" deletes only the secrets database, not the Matrix SDK store or session metadata, so a different account signing in afterwards may meet stale SDK data |
| OTLP export (R13) | Cargo feature `otlp`, on by default on native and absent on wasm32: with the endpoint unset it costs one env read, so a developer needs no extra flag, and `--no-default-features` removes the dependencies |
| OTLP export (R13) | Crates pinned to one 0.33 set (tracing-opentelemetry 0.34, opentelemetry-otlp 0.33.1 with http-proto and the blocking reqwest client), so export runs on the SDK's own threads and no second runtime is started |
| OTLP export (R13) | Only http/protobuf is supported. `OTEL_EXPORTER_OTLP_PROTOCOL` set to anything else logs a warning and falls back |
| OTLP export (R13) | Redaction wraps the SDK's span processor and logger, because a log record's attributes cannot be edited in place. An attribute whose name is secret-like (`password`, `token`, `key`...) is blanked as a pair with its value |
| OTLP export (R13) | Call metrics are parsed from the `line` field of the `call_diagnostics` event, because the call path emits no structured numeric fields and another agent was editing it. Changing the line format changes the gauges |
| OTLP export (R13) | Export timeout is 2 s per request and shutdown waits at most ~2.5 s. One warning is logged on the first failed export. Targets `hyper*`, `h2`, `reqwest*`, `tower*`, `opentelemetry*` are kept out of the export so it cannot feed itself |
| Open room before first sync | Decided overnight, review. The native-call e2e failed at setup with `There is no room !...`: sign-in returns before the first sync, and `open_room` looked the room up once. A real user hits the same race with a room link opened right after sign-in, so the app was fixed, not the test: `TimelineHandle::open_by_id_within` waits for the room to arrive (client room-update broadcast, subscribed before the first lookup) and gives up with the same `UnknownRoom` error after 30 s (`ROOM_SYNC_WAIT`, real.rs). No sleep, no test-side change. The browser build keeps `open_by_id`: wasm32 has no timer in this crate, so the same race there is open |
| Keyframe requests (PLI/FIR) | Decided overnight, review. The earlier note "the LiveKit path exposes no PLI/FIR signal" was wrong for our stack: the engine is our own str0m code, not the LiveKit client crate. str0m's `Event::KeyframeRequest` already became `PcEvent::KeyframeRequested` (peer_connection.rs, `Event::KeyframeRequest` arm) and was counted in diagnostics, but `room.rs` dropped it in its `Some(_) => {}` arm. No third-party crate was patched |
| Keyframe requests (PLI/FIR) | Path: publisher I/O loop (transport.rs `pc_io_loop`) maps the mid to camera or screen through `send_mids` and sets a latch in `KeyframeRequests` (platform, `call_media.rs`); `LiveKitWriter` hands it out through the new `MediaWriter::take_keyframe_request` (default `false`, so other writers are unchanged). Chosen over a channel: asks coalesce, nothing can fill up, and the capture thread never waits |
| Keyframe requests (PLI/FIR) | The encoder side (`VideoStage` in media_pipeline.rs) polls the writer once per captured picture, for camera and screen. An ask is kept while the picture is paced out or inside the gap, so it is never lost, only delayed |
| Keyframe requests (PLI/FIR) | `MIN_KEYFRAME_GAP` = 500 ms between keyframes when a receiver asks, counted from the last keyframe of any cause. The value is a judgement, not a measurement: about the SFU's retry pace, so a lost keyframe is retried fast while a PLI storm cannot make every frame a keyframe. The 3 s timer stays as the backstop. A timed keyframe that lands while an ask is pending also answers it |
| Keyframe requests (PLI/FIR) | Observability: `info` event "a receiver's keyframe request was honoured" with `track`, `forced`, `asks`, `answered`; `debug` event per ask. Both go out through the existing tracing/OTLP path. No new gauge: the engine's `keyframe_requests_received/answered` counters already exist. Not run against a real SFU: unit tests only |
| Screen share start | Decided overnight, review. The UI hook is two new control requests, `CallControlRequest::StartScreenShare` and `StopScreenShare` (no `src/ui` code writes the mic or camera requests either, so there was no button to copy). `CallControls` runs the whole start itself, through `ScreenBackends` set with `with_screen_backends`: platform picker, then indicator, then the video track, then the share audio. A cancelled or refused start leaves the call untouched and the reason is in `ControlsStatus.screen_error` |
| Screen share start | Decided overnight, review. A share audio that fails to start (capture or publish) is logged and the video share keeps running without audio. The indicator is not rewritten after that, so it can still say "all system sound" while no audio goes out |
| Screen share start | Decided overnight, review. The indicator lives inside the controls and is exposed as `ControlsStatus.screen_indicator`. The Bevy `ShareIndicatorState` resource is not updated and nothing draws it, so "the user is told before audio publishes" holds in the model only |
| Synthetic screen | Decided overnight, review. Only with feature `test-control` and `ELEMENTIUM_TEST_SYNTHETIC_MEDIA=1` (`call/screen.rs`). The screen is one monitor, 640x360 at 10 fps, dark blue with a moving yellow bar; the camera is 320x240, grey and white, so a receiver tells them apart by `frameWidth`. Its audio is a stereo 880 Hz tone at 0.3 level, scope `SystemMix`. In a synthetic run the platform backends are never built, and any source other than the synthetic monitor is refused (`SourceGone`), so no portal opens |
| Test control | Decided overnight, review. `start_screen_share` needs a connected call (else `NotInCall`) and waits until the share is live or `screen_error` is set; `stop_screen_share` needs a live share (else `NotSharing`). `media_state` gained `screen` (`published` or `muted`) |
| Native-call e2e | Decided overnight, review. The share test sits after both key-rotation tests and before the leave test, so a share failure cannot hide the rotation results (the suite is serial). The share is told from the camera by `frameWidth` 640. "Gone" after stop means the counter is absent or has not advanced across two readings 3 s apart, because a stopped track can linger in the browser's stats |
| Call control bar | Decided overnight, review. `ui/call_bar.rs` (+ `call_bar/view.rs`, panel `layout::CALL_BAR` under the chat, 1280x112 px) has four buttons: mic, camera, share, leave. Each label and colour comes from `ControlsStatus`; a press sends the opposite of what the status says (live mic -> `SetMuted(true)`), never a local toggle, so two quick presses before the status updates send the same request twice |
| Call control bar | Decided overnight, review. Keyboard only, as the other panels are (pointing at a tilted quad is not wired up): Ctrl+Shift+M / C / S / L, following the Ctrl+Shift+D/E/K pattern. They work whatever has the focus, so a user typing can still mute. No pointer buttons yet |
| Call control bar | Decided overnight, review. The bar shows while the call is not Idle or Leaving. While Joining or Failed only Leave is offered (the other controls have nothing to act on, and a failed call is held until left). Reconnecting keeps all four |
| Call control bar | Decided overnight, review. `CallBarPlugin` copies `ControlsStatus.screen_indicator` into `ShareIndicatorState` (show or clear) and the view draws its `text()`, which names the video source and the audio scope. This closes the gap two rows up. The controls keep their own indicator for the audio gate; the resource is the UI copy |
| Call control bar | Decided overnight, review. A share audio that fails to start now rewrites the indicator to `AudioIndicator::None` (`ShareIndicator::without_audio`), so the bar says "no audio" for what is really published. Share audio that never carried audio (`Ok(None)`) already said so |
| Call control bar | Decided overnight, review. `ControlsStatus.screen_error` is shown in the bar for `NOTICE_FOR` = 6 s (one sentence's reading time; a judgement, not a measurement), then cleared. A changed error restarts the timer. The status keeps the error until the next start or stop, as before. Not drawn or run against a real window here: headless tests only |
| Reconnect and screen share | Decided overnight, review. The session already republished every track it listed as published, screen video and screen audio included, so the capture is not restarted. The bug was that a reconnect attempt cleared those lists before it connected: after one failed attempt the next restored nothing. The tracks to restore are now kept across failed attempts and consumed by the attempt that connects (`to_republish`, `to_resubscribe`) |
| Reconnect and screen share | Decided overnight, review. A track the reconnect cannot publish again is reported by `CallSession::take_republish_failed`; the owner loop passes it to `CallControls::end_share_if_not_restored` after each attempt. Screen video lost: the whole share ends (capture and audio stopped, indicator cleared) and `screen_error` says so. Only screen audio lost: the picture goes on, the indicator drops its audio promise and `screen_error` says so. No new `ControlsStatus` field. Stopping the share while the call is `Reconnecting` is covered by the Reconnect and stopping a track row |
| Join call | Decided overnight, review. Ctrl+Shift+J sends `CallJoinRequested` for the open room (`RoomOpenState::Open`), following the Ctrl+Shift+M/C/S/L pattern; J was free. It works whatever has the focus, as the other bar shortcuts do. |
| Join call | Decided overnight, review. Joining is offered only while `CallStatus.state` is `Idle`, matching the test control and the owner (which ignores a join while a call is held). A `Failed` call must be left first. An `Opening` or failed room offers nothing. |
| Join call | Decided overnight, review. With a room open and no call the bar slot shows the join hint in the line row, and the quad is visible for it; during a call the bar is unchanged. Whether the room already has a call going is shown since the Ongoing call indicator rows below. |
| Native call e2e tone flake | Decided overnight, review. Root cause: the tone test opened its 15 s listening window when Element Call had the application's audio track attached, but attached is negotiated, not flowing. The application reports its microphone `published` when the track is announced; the publisher connection to the SFU then took 6-18 s to answer in 8 of 8 logged runs ("publishing track" to "publisher answer applied" in `target/app-logs`), and until it does every frame fails to write (`publishing produced no frames on the wire`). One run in 8 had 72 packets (1.4 s of ladder) in the window and failed 4/6; with a slower answer it is 0/6. The test's assumption was wrong, not the tone arithmetic: it now waits for 25 audio packets between two 1 s polls before opening the window, and a failure prints per-track peaks, packet and sample deltas and the keys installed. 6 consecutive 8/8 runs after. Open, product: why the SFU answers the publisher offer 6-18 s after it is sent (it follows the subscriber connection coming up); not investigated. The other tone test (`app-call-audio.spec.ts`) opens its window the same way and was not changed |
| Video size | Decided overnight, review. A video track's announced size is the size its encoder sends. Pictures keep the existing caps (camera 1280x720, screen 1920x1080, whichever side binds first), are shrunk with the aspect ratio kept, and every sent size is rounded down to even (`fit` in media_pipeline.rs). A screen share above the cap is therefore downscaled before encoding, resolution over framerate (15 fps stays). |
| Video size | Decided overnight, review. `MediaSession::publish` runs before any frame exists, so `AddTrack` announces the track's cap (1280x720 camera, 1920x1080 screen) as an upper bound. The encoder worker then reports the real size through `MediaWriter::announce_video_size` before the first packet of each size, and the room sends `UpdateVideoTrack` (livekit-protocol `UpdateLocalVideoTrack`, tag 18) once the SFU's `TrackPublished` has given the sid. A report made earlier is held and sent on confirmation. |
| Video size | Decided overnight, review. A mid-track size change (window resized, monitor switched) takes the same path: the encoder is rebuilt at the new size, the worker reports it, and one `UpdateVideoTrack` follows. Repeats are free. No simulcast layers are announced, so there is no layer table to update. Not verified against a live SFU: no e2e was run. A republished track keeps its sid, so a size reported after it is addressed to the live one (see the Republish row). |
| Republish after unpublish | Decided overnight, review. `unpublish` only mutes and keeps the m-line, and `publish` then sent a second `AddTrack` with the same cid. Read from LiveKit server `pkg/rtc/participant.go` (v1.13.11, github.com/livekit/livekit/blob/master/pkg/rtc/participant.go, `addPendingTrackLocked`): an `AddTrack` whose cid matches an open track is queued behind it (`RequestResponse_QUEUED`) and `TrackPublished` is sent only when that track closes, which a muted m-line never does. So the republish was never confirmed, media flowed on the old muted sid, and nothing sent `muted:false`. Fix: a publish of a key already published on the connection sends no `AddTrack` and no offer; it unmutes the confirmed sid (`PublishState::republish`), or does nothing while the first `AddTrack` is unconfirmed. Not verified against a live SFU: read from source and unit-tested only; `test-env` pins `livekit-server:latest`, not a version. A different codec on republish is not announced (the SFU keeps the first one) |
| Call bar pointer | Decided overnight, review. The app had no pointer routing for panel quads (text fields get clicks only through Bevy's focus, which the quads' textures never receive). Added the minimum, scoped to the call bar: on a left click, `pointer_click` (view) casts the cursor ray from the scene camera, cuts it with the quad's plane (`panel::panel_pixel`, generic over `PanelSpec`) and sends `CallBarClick(point in panel pixels)`. Other panels are not wired |
| Call bar pointer | Decided overnight, review. Hit areas are the drawn UI nodes' own rectangles (`ComputedNode` + `UiGlobalTransform`), published each frame as `CallBarHitAreas` by the view, so they follow the text width. Hidden buttons, an empty join hint and a hidden quad publish no area. The logic (`hit_test`, `clicks`) sees only points and rectangles, so it is tested without a window |
| Call bar pointer | Decided overnight, review. A click and its shortcut share one path: `press_request(action, call, controls)` (the shortcut system now calls it too) and `join_request(call, room)`. A click on a button the bar does not offer (stale area, Joining shows only Leave) sends nothing; the join hint joins only with `RoomOpenState::Open` and `CallStatus` Idle, as Ctrl+Shift+J does. Supersedes "No pointer buttons yet" above |
| Call bar pointer | Decided overnight, review. No hover feedback: no panel has a hover state to reuse. Only the primary window and a left press are read; touch and XR controllers are not. Not run against a real window: the ray-to-pixel maths and the hit test are unit-tested, the cursor-to-ray step is not |
| Reconnect and stopping a track | Decided overnight, review. Closes the gap named in the Reconnect and screen share row. Cause: a reconnect moves every published track into `to_republish` and drops the media session, so an unpublish while `Reconnecting` found nothing published, returned Ok and left the kind queued. A stopped share, a muted microphone and a switched-off camera all came back when the call recovered (the first two with no capture behind them). `CallSession::unpublish` now removes the kind from `to_republish` first, in every state. One fix covers screen, screen audio, microphone and camera; the indicator and capture were already cleared by the controls |
| Reconnect and starting a track | Decided overnight, review. While `Reconnecting` there is no media session, so `CallSession::publish` used to fail with `NoMedia` and a share started in that window was refused. It now queues the kind in `to_republish` (once) and returns the placeholder id `pending-<kind>`; the attempt that connects publishes it. Stop then start again during the wait therefore publishes one new share, not two. The placeholder is not a transport id: `ScreenShare::track_id` is only logged, so it is not replaced after the reconnect. A failed republish of a queued track ends the share through the existing `end_share_if_not_restored` path |
| Publish latency (io loop lock) | Decided overnight, review. Audio reached the SFU 6-18 s after join because the str0m io loops (`pc_io_loop`, `engine::recv_phase`) held the peer-connection `std::sync::Mutex` across the blocking UDP read, ~20 ms of every 20 ms. The mutex is unfair, so the offer, the applied answer and the subscriber answer were starved (measured `lock_wait_ms=5238` for the first publisher offer; the subscriber answer went out 6.5 s after its offer arrived; a regression test saw a 70 s wait). The read now happens unlocked (`wait_for_datagram`) and only `feed_received` takes the lock. After the fix the offer, answer and first frames are all within the same 100 ms. The SFU was not the cause: it answered the publisher within 0.5-1.7 s of the offer, and the `subscriber_primary` and join-response flags were not involved |
| Publish latency (event) | Decided overnight, review. `lock_wait_ms` is kept on the "publisher offer" and "publisher answer applied" events, so a starved connection shows in the log |
| Mic "published" vs live | Decided overnight, review. Open: the UI still reports the mic published when the track is announced. No existing state records frames on the wire (the `write_failed` and `written` counters live in `PublishCounters` inside `pc_io_loop` and are only logged), so a live/announced split needs a new channel from the transport to `CallControls`. Not done. With the lock fix the gap is now ~0.1 s, so the lie is small |
| app-call-audio gate | Decided overnight, review. `app-call-audio.spec.ts` now waits until both inbound streams of each browser deliver at least 25 packets per 2 s poll before opening the tone window, the same gate as `native-app-call.spec.ts`. It drives the old Tauri app, so it was type-checked (`tsc --noEmit`) but not run |
| Ongoing call indicator | Decided overnight, review. The join hint says whether the open room has a call: "Call in progress · N people — Ctrl+Shift+J to join" (1 reads "1 person"), else "Ctrl+Shift+J to start a call". This replaces "Join call (Ctrl+Shift+J)". The line is longer than the old one at the same 20 px font; whether it fits the bar quad is unchecked (the app was not launched). |
| Ongoing call indicator | Decided overnight, review. Membership comes from polling `GET .../rooms/{room}/state` every 5 s while a room is open (`CallPresencePlugin`), through the same `participants_in` / `active_members` reader the running call uses; it is not sync-driven, so a joiner shows up to 5 s late. The client had no existing feed for an idle room. |
| Ongoing call indicator | Decided overnight, review. Expiry is applied by `active_members` against the clock at each poll (`created_ts` or `origin_server_ts`, plus `expires`, default 4 h), so an expired member drops out within one poll. An emptied event (a leave) drops out the same way. This device is excluded by device id; people are counted as distinct user ids, so my own second device counts as one person. |
| Ongoing call indicator | Decided overnight, review. A failed poll keeps the last count instead of flipping to "start a call". With a persistent failure a stale count can stay until the room changes. Only the open room is polled; switching or closing the room resets the count to zero. |
| Ongoing call indicator | Decided overnight, review. `fake` builds and the web build run no feed, so the hint always says "start a call" there; the plugin is added in `main.rs` only for non-fake native builds. |
| SC-006 share spec (T127) | Decided overnight, review. `native-app-share.spec.ts` shares the synthetic window (640x360 picture) to one Element Call peer and checks sees / hears / sync. Synthetic desktop (`call/screen.rs`): application A plays 880 Hz, a second application 1760 Hz; the window's scope is application A only, the monitor's is the mix. The check is that 880 Hz is in every 256 ms stretch and 1760 Hz never arrives. The per-application filter is the synthetic backend's, so this proves the app asks for and publishes the scope it was shown, not that `PipeWire` filters per application (quickstart section 6 stays manual). The watch is 90 s by default; `ELEMENTIUM_SHARE_WATCH_MS=600000` is the ten minutes. |
| SC-006 sync method | Decided overnight, review. Every 2 s (by the clock) one picture is all white and a 100 ms 1320 Hz beep starts within 20 ms of it. The far end's page times the flash with `requestVideoFrameCallback` and the beep with a `ScriptProcessorNode` on the same `performance.now()` clock, pairs them, and requires every pair within 150 ms (first 3 pulses skipped). The analysis is unit tested (`share-sync.test.ts`). Resolution is one 21 ms block. Not in the number: the far end's speaker and monitor latency. |
| SC-006 result | **Not met by the instrument, T127 not ticked.** Seeing and hearing pass over 60-90 s runs: the share is decoded at 10 fps with every flash rendered, application A is in 100% of stretches and 1760 Hz never arrives (peak 0.014-0.023, the leak floor). Sync does not: 14 of 21 pairs were beyond 150 ms (median +107 ms, worst 876 ms). Flashes arrive exactly 2000 ms apart; beeps arrive 2.1 s or 3.0 s apart, 1-6 blocks long, and about a quarter go missing, while the share's audio stream is clean (0.0% concealed, 50 packets/s). The sender emits a beep every 2 s by construction (5 unit-tested 20 ms frames), so the wander is added after the packets arrive. The probable cause is the browser's `MediaStreamAudioSourceNode`, whose own buffer drops and inserts blocks (one block in ten is silent on a clean call) and so does not time the sound the listener hears; the machine ran at load 12-28 meanwhile. `getSynchronizationSources().audioLevel` is absent (no audio-level header extension from the app), so there is no second timing path. The one 10-minute run (2026-11-27, load 31) failed on seeing as well: 264 of about 301 flashes were rendered (gaps up to 28 s in the received picture, not examined further), and on sync 141 of 182 pairs were beyond 150 ms (median -43 ms, so the scatter is the instrument's, not a lead or a lag); one of the two new audio streams was 16% concealed, and the log label does not tell which is the share. This is not a pass or a verified fail of the application's own sync. Next step: time the beep from the playout path instead (receiver `rtpTimestamp` against `estimatedPlayoutTimestamp` with RTCP sender reports, or a decoded-audio tap that does not go through the Web Audio clock), then run the ten minutes on a quiet machine. |

## 3. Known gaps

These are ticked tasks whose code exists but is not yet joined up. Ranked by how much
they block.

1. A real Linux build now joins calls over the signed-in client (merge 3bb5133).
   `ClientHttp` in `elementium-client` is the `HttpPort` adapter. It sends the access token
   only to the homeserver's own origin. `RealCallBuilder` (`call/real.rs`) discovers the
   `LiveKit` service, tries the delegated grant then the legacy one, and polls room state
   for participants. Not yet run against a live homeserver and Element Call: that is
   T116, T117 and T127. Other targets still use `UnwiredCallBuilder`. The owner's and
   builder's choices are marked "decided overnight, review".
   Media pipeline (branch 009-media-pipeline, decided overnight, review): the capture sinks
   in `real.rs` were placeholders and nothing encoded or wrote media. Now:
   - Send: `call/media_pipeline.rs`. The sinks push into bounded drop-oldest queues (50
     microphone buffers, 4 pictures; drops counted and logged on the first and every 100th).
     One worker thread per track encodes: microphone to mono 48 kHz Opus in 20 ms frames
     (any device rate or channel count is folded and resampled first), camera to VP8 at its
     own size, shrunk to fit 1280x720, keyframe every 3 s. Frames go to a new
     `MediaSession::media_writer()` (`MediaWriter::write`, non-blocking `try_send` onto the
     room's media forwarder); `LiveKitMediaSession` writes video as VP8, the codec `publish`
     declares. The writer is bound late, and re-bound on every 1 s call tick, so frames
     captured before the join or during a reconnect are skipped and counted, not queued.
   - Receive: unchanged. The room already decodes remote Opus and plays it on the shared
     output; remote video already filled the frame slots. New: `install_null_shared_sink()`
     in elementium-media, used when synthetic test media is on, so a test call opens no
     speaker.
   - Diagnostics: `run_call` ticks the app's `DiagnosticsReporter` (every 10 s and once at
     the end), merging the pipeline's counters (captured, encoded, queue drops, write
     failures, keyframes, bitrate, fps) into the transport's stats. Inbound tracks are
     counted per mid in the subscriber loop (on `RemoteVideoRouter`, which already maps mid
     to identity) and reported as `in participant=...` entries; `frames_decrypted` repeats
     `frames_received` because decryption happens before the room sees a frame, and an
     owner not yet resolved shows as `unresolved/<mid>`.
   Still open: no encoder bitrate adaptation; inbound jitter, loss and decrypt-failure fields are
   zero or empty in the app's line; the reconnect path rebinds the
   writer but is untested with real media. Closed since: picture-loss requests reach the
   encoder (Keyframe requests rows in §2), and the announced track size follows the encoded
   size (Video size rows in §2).
   Screen share send (branch 009-screen-share-media, decided overnight, review): the pipeline
   has two more tracks, each with its own queue, worker and counters. Screen video is VP8 at
   its native size up to 1920x1080 (larger is shrunk to fit), 2.5 Mbit/s target, paced to
   about 15 fps by dropping a frame that follows the last encoded one by under 60 ms (counted
   in `frames_dropped_pacer`; a capture can deliver 60 fps). Screen audio is Opus, stereo when
   the capture delivers exactly two channels and mono otherwise; the encoder is rebuilt when the
   channel count changes. Queues: 2 pictures, 50 audio buffers. They are written under the
   `Screen` and `ScreenAudio` track keys and listed in the diagnostics as `Screen` and
   `ScreenAudio` outbound lines. Tests over fakes: a screen picture and a stereo buffer pushed
   into their sinks reach the writer under those keys; pacing, 1080p fit and the channel
   switch are unit tests. Not run against a real capture, PipeWire or Element Call: the e2e
   harness has no synthetic screen source and no test-control command that starts a share.
   E2E (`just test-native-call`, 2026-11-27): 7 of 7 pass, tone ladder heard intact and
   in order, video decoded by Element Call, the app reports decoded frames from it, keys
   rotate on join and leave, capture released on leave. 3 of 4 runs failed at setup with
   `open_room` "There is no room" (the app had not yet synced the room); not caused by this
   branch, not investigated.
2. LiveKit now fills a frame slot per participant and source (merge 19b31aa), so
   `MediaSession::frame_slot` gives tiles remote video. Not yet seen against a live SFU: the
   mapping relies on the subscriber `msid` being `PA_<sid>|TR_<sid>`. The old shared
   `{room_id}-sub-video` buffer is still written for the examples and tests that read it,
   which copies each decoded frame once more (~3.5 MB at 720p). `RoomEvent::TrackSubscribed`
   still carries empty sids.
3. Tiles now follow the call (merge 28364c8). `CallSnapshot` carries the session's video
   tracks and the owner sets `TileRoster` when they change. Still open: a remote
   participant who leaves is not unsubscribed, so their tile stays until the call ends.
   `CallSnapshot` no longer derives `PartialEq`/`Eq`, because `FrameSlot` has neither.
4. The Linux capture backends raise `CaptureEnd`: X11 after a window is unlisted for 3
   frames or capture fails for 90; Wayland when the PipeWire stream errors or drops to
   `Unconnected`, or the portal session sends `Closed` (merge 2ffae8d). The `Unconnected`
   change is in elementium-media, so camera capture treats it as failed too (decided
   overnight, review). A lost D-Bus connection does not end a share. None of the Wayland
   paths has been seen against a live session. Closed on branch 009-screen-share-media
   (decided overnight, review): the share sinks feed the pipeline (gap 1), `CallControls`
   owns a running share (`adopt_share`, `ControlsStatus::screen_live`), and the call's 1 s
   tick polls `source_ended`; when it is set the share is stopped (capture, share audio and
   the `Screen` track) and the snapshot is reported. Still open: nothing in the app starts a
   share (no UI request, no test-control command), so a caller must start it with
   `CallControls::screen_sinks` and hand it over with `adopt_share`. Share audio is likewise
   not started by the app.
5. Key exchange is wired (merge 179a30f): keys go out Olm-encrypted to one device each and
   are taken only from decrypted events. Closed on branch 009-gap5-keys-reconnect: our key is
   set on the session before the join and installed between the SFU connect and the first
   publish; `Reconnect` is wired (drop the media session, fresh grant, connect, reinstall
   every stored key, republish, resubscribe); `FrameKey` zeroizes on drop. The trigger is the
   media session's `stats().call.state`: a `Connected` call whose transport says `Ended`
   gets `SignallingLost`. The owner polls it every 1 s and uses the key clock as the
   session clock (decided overnight, review). The native engine now reports `Ended` after the
   signalling loop ends. The browser transport sets `Ended` only on a failed peer connection
   and its own `Reconnecting` is left alone, so a web call reconnects only after that
   failure (decided overnight, review). Still open: a reconnect attempt blocks the owner
   loop, so a leave during an attempt waits for it; the real
   (non-fake) reconnect against a live SFU has not been run. Joins and leaves are seen only
   by the 5 s state poll, so a leaver keeps the old key for up to 5 s plus the switch delay.
6. Spans named in T107 and T111 are only partly emitted.
7. QR verification is only tested as Unsupported and InvalidQr. The mock homeserver has no
   cross-signing.
8. The T121 tests were not run red before the code was written.
9. `elementium-matrixrtc` is now a dependency of the app. Its wasm32 build was not checked.
10. A browser reload still signs you out. `default_session_meta_path()` is `None` on wasm,
    so the restore stops before it reads the secret store the passphrase opens.
11. A reconnect republishes only the camera and microphone, not a live screen share's tracks.
12. `screen_error` can be stale: the call task keeps an old error until it applies the next
    start request, so a status report in that window can restore the old error after the test
    control cleared it. Only after an earlier failed start.
13. Screen-audio diagnostics do not carry `audio_scope` yet: `share::audio::report_scope` is not
    called from the controls.

## 4. Open tasks that need you or a quiet machine

| Task | Why it is still open |
|---|---|
| T061 | Needs the Tauri build, which is retired soon |
| T062 | Mutant scores are below 80% for webrtc (15.0%), media (38.5%), keyring (54.5%) and screen (56.7%) |
| T116, T117, T127 | Need gap 1 fixed, then Playwright with Element Call and the test-env stack |
| T118, T128 | Mutant runs over the call and share code. Each takes hours |
| R12 re-measure | Load was ~20 during the timings, so they are noisy |
| T129–T137 | Retirement deletes the Tauri app and Element Web. Not started: it removes a lot |

## 5. Housekeeping done

- /home reached 0 bytes free at ~04:40Z. Build caches of merged worktrees were deleted,
  which freed ~28 GB.
- The main checkout's target/ (40 GB) was not touched.
- Your stash, the 009-0b-mutants and mut-confirm worktrees, and the main checkout's
  element-web-dist/ were not touched.

## 6. Second overnight run, 2026-11-27 to 2026-11-28

Three fixes, one at a time, each merged into local `main` by fast-forward. Nothing was pushed.

### 6.1 Exit teardown

- The abort you saw on close came from one path: the last `Arc<Inner>` of the client port,
  dropped by Bevy on the main thread after the runtime stopped. 87ed3ea covers that path.
- No other holder of a `matrix_sdk::Client` lives in the Bevy world. Every other clone
  (`CallAccount`, `SessionWatch`, timelines) sits in a task on the executor.
- When the executor stops, its workers drop those tasks with the runtime still in context.
  A new test in `tests/executor_drop.rs` pins this down. It passed first time, so no code
  changed.
- Decided overnight, review: I could not run a signed-in exit, because that needs your
  sign-in. Please close the app once after a call and check the terminal for a panic.

### 6.2 Screen-share frame rate

Merged into local `main` at a6ca941, on top of the login redesign (b495478).

- The pacer is gone. Every picture the capture delivers is encoded and sent. The capture
  already ran at 30 fps (`DEFAULT_CAPTURE_FPS`), so nothing changed there.
- A still screen no longer goes quiet. niri sends a picture only when something changes,
  so the share now repeats its last picture every 1/30 s until a new one arrives.
- The repeat reuses the last converted and scaled I420 picture. Only the encode runs again.
- A keyframe request (PLI) on a still screen is answered by the next repeat, so within
  ~33 ms rather than at the next change.
- The camera does not repeat. A still camera sends its picture once, as before.
- A picture captured while no transport is bound is kept and sent once one binds.
- Queue overflow (the encoder falling behind) is still counted, as `frames_dropped_pacer`.
- New counters on the native build: `keyframe_requests_received`,
  `keyframe_requests_answered` and `fps_captured`.
- `fps_sent` and `fps_captured` are now measured over the last whole second, not
  averaged since the first frame. A share that stops reads 0 within a second.
- Every field reaches OTLP as `elementium.call.<field>`, so Grafana gets
  `elementium.call.fps_captured` and `elementium.call.fps_sent`.
- Decided overnight, review: on a still screen this sends ~30 small frames a second. That
  costs a little bandwidth, but keeps receivers smooth and PLI fast. If you would rather
  repeat less often (say 5 fps), it is one field: `SCREEN_VIDEO.max_framerate` drives both.
  That would slow PLI answers too.
- Decided overnight, review: the browser build reports `fps_captured` as 0, because it has
  no capture-side count.
- I reused my worktree from the first task. The 009-0b-mutants and mut-confirm worktrees
  were left in place.
- `cargo fmt --all` fails on this machine (`elementium-screen/src/macos.rs` is missing on
  Linux), and `cargo fmt -p` reformats ~50 files the change does not touch. Those
  reformats were thrown away. Worth one formatting commit on its own.

### 6.3 Stereo share audio

On branch `009-share-stereo-audio` (d74d8b1, 15026c3). Not merged yet: see 6.4.

- Share audio was already stereo when the app played stereo.
- Before this, quad, 5.1 and 7.1 app audio was folded to mono. It is now folded to stereo,
  with each speaker kept on its side.
- The microphone is unchanged: mono.
- Decided overnight, review: the fold happens in the call pipeline, not by asking
  `PipeWire` for two channels. The microphone shares that capture code, so asking there
  would change it too.
- Decided overnight, review: the channel order is assumed to be `PipeWire`'s default.
  - Quad: FL FR RL RR.
  - 5.1: FL FR FC LFE RL RR.
  - 7.1: FL FR FC LFE RL RR SL SR.
  - An app that sends a different order would get swapped speakers.
- Decided overnight, review: centre, rear and side speakers are mixed in at -3 dB (ITU-R
  BS.775). The centre goes to both sides.
- Decided overnight, review: the LFE (bass) channel is dropped. Full-range mains carry most
  of it.
- Decided overnight, review: the mix is scaled so every speaker at full scale is full
  scale, never over. So sound in the front speakers only comes out quieter than the same
  sound in stereo: about 8 dB for 5.1 and 10 dB for 7.1. If that is too quiet, the
  alternative is less headroom plus a limiter. The scale is `headroom` in
  `downmix_to_stereo` (elementium-media `audio_capture.rs`).
- Decided overnight, review: any other channel count (3, 5, 7, 9 or more) is still folded
  to mono. Its order is not known, and a guess could swap left and right.
- Tests: elementium-media 148 passed. The elementium-app `media_pipeline` tests (26)
  passed.

### 6.4 Morning summary

- Done and on local `main`:
  - Exit teardown (6.1).
  - Screen-share frame rate (6.2), up to f97fbea.
- Done, not merged: stereo share audio (6.3), branch `009-share-stereo-audio`.
  - Blocked on disk. `/home` fell to ~4 GB free while another worktree's build was
    running, so I stopped before the app crate's clippy and full test run.
  - To finish: run clippy and tests for `elementium-app` in that worktree, then
    fast-forward `main`.
- Nothing was pushed.
- What to try:
  1. Sign in, then quit. It should exit cleanly, with no panic.
  2. Share a still window. A receiver should see ~30 fps, and `fps_sent` in the
     diagnostics line should read ~30.
  3. Share a window playing stereo audio (after 6.3 merges, a 5.1 or 7.1 one too). Left
     and right should stay apart.

### 6.5 Share audio: Follow active tab

- Branch `009-share-audio-follow-tab`. When sharing one application's audio, the call bar
  offers a "Follow tab" button (Ctrl+Shift+F, a click, or Tab to it and Enter or Space).
  While on, the share moves to whichever of that application's streams is playing, in the
  same published track.
- Decided, review: Follow is off until turned on. It stays as set until the app closes and
  is not saved.
- Decided, review: a stream that is running but silent counts as playing. PipeWire reports
  running, not loudness, so a paused video that keeps its stream open still holds the share
  for ~2 s after another tab starts.
- Decided, review: during a swap both captures feed the sink for a moment. The new one
  starts before the old one stops, so the share never goes quiet, at the cost of a brief
  overlap.
- Echo safety: virtual and effect outputs are never followed, and our own process is still
  excluded.
- A swap logs at info and a failed swap at warn. Both name stream keys only, never media
  or application names.
