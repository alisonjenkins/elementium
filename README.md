# Photon

A Matrix client written in Rust, drawn in 3D with Bevy, with MatrixRTC calls and screen
sharing (video and audio) over a LiveKit SFU.

It runs as a desktop app. A browser build is in progress (`just web-build`), and XR
headsets are the target after that.

The browser build of `main` is hosted at <https://alisonjenkins.github.io/photon/>
(`.github/workflows/web-pages.yml`). It needs WebGPU, so use a current Chrome or Edge;
calls also need WebRTC encoded transforms.

## Running it

```sh
nix develop      # the toolchain and native libraries
just dev         # the desktop app, with developer conveniences
just test        # the workspace tests
just             # every other recipe
```

`just dev-hot` runs it with hot patching.

## Layout

| Path | What |
|---|---|
| `crates/elementium-app` | The app: Bevy UI, calls, screen share |
| `crates/elementium-client` | The Matrix client, over matrix-rust-sdk |
| `crates/elementium-webrtc`, `-media`, `-codec`, `-e2ee`, `-screen` | The native call stack |
| `crates/elementium-matrixrtc` | MatrixRTC membership and SFU authorisation |
| `frontend/tests`, `test-env` | The call harness: a local homeserver and SFU, with Element Web and Element Call participants as the far end |
| `specs/` | Specs, plans and task lists |
| `docs/` | Notes on observability and past investigations |

Crate names keep their old `elementium` prefix.

## The test harness

The only Element code left is the harness's far end: an unmodified Element Web release,
downloaded by `test-env/fetch-element-web.sh`, so calls are checked against a real
Element Call. See `test-env/README.md`.
