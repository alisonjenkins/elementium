# Quickstart: validate OBS over WHIP

## Automated

```sh
cargo test -p elementium-webrtc --features whip-ingest --test whip_ingest
cargo test -p elementium-app obs
cargo +nightly fuzz run -O --fuzz-dir crates/elementium-webrtc/fuzz http_head -- -max_total_time=60
```

Expected: the harness test streams a recorded H.264 + Opus clip and the fake writer
receives byte-identical access units; auth/limit/gate tests pass; no fuzz crash.

## Manual, ali-desktop

1. Start Photon (`just dev-hot`), join a call with a second client (Element Call in a
   browser) as viewer.
2. Call bar → Share ▾ → OBS. Copy the URL and token.
3. OBS → Settings → Stream: Service "WHIP", Server = URL, Bearer Token = token.
   Output: hardware H.264, CBR 6000 kbps, keyframe interval 1 s, B-frames 0.
4. Start Streaming. Expected: card goes Waiting → Live (H.264, 1920×1080, 30 fps); the
   viewer sees the scene within 1.5 s; diagnostics overlay shows "OBS → passthrough".
5. Check SC-1/SC-2: compare Photon CPU and GPU (`pidstat`, `radeontop`) against sharing an
   OBS projector window for one minute each.
6. Set B-frames to 2 in OBS and restart streaming. Expected: share ends with the B-frames
   message.
7. Stop Streaming in OBS. Expected: share ends cleanly, port closed (`ss -ltnp | grep 8189`
   empty).
8. Turn OBS off in the card; confirm nothing listens and the menu reads "OBS (off)".

Record in research.md: R1 (loopback ICE), R4/R5 (B-frames default, PLI answered?).
