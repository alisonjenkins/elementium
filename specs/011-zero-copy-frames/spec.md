# Feature Specification: Zero-Copy Video Frames

**Created**: 2026-11-29
**Status**: Draft (for review)
**Input**: Alison, via the project thread: "Do an audit to make sure we are doing zero copy
where possible", then "Yes please" to a spec for the structural fix the audit found. The
goal is very low battery draw on laptops and phones, with Photon running next to games.

## Why this exists

The zero-copy audit (2026-11-29, PRs #112, #120, #123, #124) removed the easy copies. What
is left comes from one contract: every video frame that crosses a crate boundary is RGBA.
`elementium_types::VideoFrame` is RGBA, `VideoFrameSink` takes it, and `FrameSlot` (the
preview and tile hand-off in `elementium-platform`) holds it. Encoders and decoders work in
I420, so a frame is converted back and forth:

| Path | Today | Per 720p30 stream |
| --- | --- | --- |
| Camera / screen → encoder | capture → RGBA → `rgba_to_i420` (full size) → `scale_i420` to the send size → libvpx copies into its own image | 2 full-frame conversions + 2 copies |
| Remote decode → tile | libvpx image → `image_to_frame` copy → `i420_to_rgba` → Bevy image upload | 1 copy + 1 conversion, 4 bytes/pixel uploaded instead of 1.5 |
| Self-view preview | a second RGBA frame per captured frame | 1 extra 3.7 MB buffer |

An RGBA 720p frame is 3.7 MB; I420 is 1.4 MB. At 30 fps across a four-person call, the
CPU converts and moves roughly 0.5 GB/s that a GPU shader and shared buffers would make
unnecessary. On a laptop that is the difference between Photon being a background app and
being a visible line in the battery panel.

## Outcome required

1. Video stays I420 from the moment it leaves the capture source or the decoder until the
   GPU draws it. No CPU RGBA conversion on any call path.
2. Colour conversion for display happens on the GPU, in the tile's material, from three
   planes (or one NV12 texture where the platform gives that).
3. A captured frame is shared, not copied, between the self-view preview and the encoder.
   A decoded frame is shared, not copied, between the decoder and its tile.
4. Frame buffers come from a bounded pool and go back to it. Steady-state calls do no
   per-frame heap allocation for video.
5. The pooled frame is the same shape as a slot in the spec 010 decoder-sandbox ring, so a
   sandboxed decoder's output reaches the tile without being copied out of the ring.
6. Later, behind per-OS traits: GPU buffers (dmabuf on Linux, DXGI shared handles on
   Windows, IOSurface on macOS) go from capture to a hardware encoder, and from a hardware
   decoder to the renderer, without visiting the CPU.

## Measured targets

Measured on a 720p30 four-person call (one camera, one screen share, three remote video
tracks) on the reference laptop, against main at the time the plan is written:

- **SC-1:** Photon's CPU time per minute of call drops by at least 30% after stage 1.
- **SC-2:** Bytes uploaded to the GPU per remote video frame drop from 4 to 1.5 per pixel.
- **SC-3:** Zero video-frame heap allocations per second in steady state after stage 2
  (counted with an allocation-counting test harness).
- **SC-4:** Colours match today's output: a reference picture through capture → encode →
  decode → tile stays within ΔE 2 of the CPU path, for BT.601 and BT.709, limited range.
- **SC-5:** No added latency: p99 capture-to-encode and decode-to-present each stay within
  0.5 ms of today.
- **SC-6:** Idle and RAM targets are not made worse: the pool is bounded and drains when a
  call ends (RAM stretch target 50 MB).

## Design

### Seams (constitution VI)

- **`VideoPicture`** (elementium-types) replaces RGBA `VideoFrame` on call paths. It is an
  enum over where the pixels are: `Planar(SharedI420)` now, `Gpu(GpuFrameHandle)` in
  stage 3. RGBA `VideoFrame` stays for still images (avatars, attachments) only.
- **`SharedI420`**: a cheap-to-clone handle (`Arc`) to an immutable I420 buffer with its
  strides and colour space (matrix + range). Clones are reference counts, never pixels.
- **`FramePool`** trait: hands out writable buffers of a given geometry and takes them back
  when the last `SharedI420` handle drops. The in-process pool is a bounded free list per
  geometry. The sandbox implementation (spec 010) is the shared-memory ring: a dropped
  handle sends the "slot returned" message.
- **`VideoFrameSink` / `FrameSlot`** take `VideoPicture`. The preview and the encoder each
  hold a clone of the same handle.
- **Encoders** accept `SharedI420` and scale to the send size with one pass straight from
  the captured planes (or ask the capture source for that size when it can deliver it).
- **Decoders** write into a pool buffer. libvpx's output image is copied once into the pool
  slot (it owns its buffers), or zero times where the decoder can be given external frame
  buffers (`vpx_codec_set_frame_buffer_functions`); measure before choosing.
- **Tiles** upload three `R8Unorm` planes (or one NV12 texture) and draw them with a WGSL
  YUV→RGB material that reads the colour space from the picture. The textures are reused
  while the geometry is unchanged, and use `RenderAssetUsages::RENDER_WORLD` (see the audit).

### Stages

1. **I420 end to end.** `VideoPicture::Planar`, the WGSL material, capture → I420 directly
   (PipeWire BGRx/RGBx already does this after #123; camera MJPEG decodes straight to I420
   with zune-jpeg), encoder single-pass scale, decoder → tile without RGBA. Behind a
   feature flag until the colour tests and the benchmark pass, then the RGBA path is
   removed.
2. **Pooled shared frames.** `FramePool` in-process, then the spec 010 ring implementation
   when the sandbox lands. Preview and encoder share one buffer.
3. **GPU buffers, per OS.** `GpuFrameHandle` and a `GpuFrameImport` trait per OS: Linux
   dmabuf from PipeWire into VAAPI and into wgpu; Windows DXGI; macOS IOSurface. Each needs
   new `unsafe` in `elementium-media` or `elementium-codec` only, reviewed against the
   memory-safety policy. Software fallback when import fails is the stage 1/2 path.
4. **Browser (wasm).** WebCodecs `VideoFrame` maps onto `VideoPicture::Gpu`; the same tile
   material draws it. No CPU copies on the web build either.

### Security (constitution: memory safety first)

- Stages 1 and 2 add no `unsafe`. Planes are slices checked against stride × height before
  use, exactly as the spec 010 parent checks a ring slot.
- A pooled buffer is never handed out while any handle to it is alive (enforced by the
  type: writers get `&mut` only on a buffer with no other owners).
- A remote-controlled geometry (width, height, strides) is bounded by the negotiated
  maximum before a pool buffer is sized for it.

### Observability (constitution II)

- Metrics over the existing OTLP pipeline: pool hits/misses/size per geometry, frames
  dropped for lack of a buffer, CPU colour conversions per second (must read zero after
  stage 1), GPU upload bytes per second.
- The call diagnostics overlay shows the frame path per track ("I420 → GPU", "dmabuf").

## Testing (constitution III: shown failing first)

- **Colour.** Reference pictures (colour bars, skin tones, a gradient) through the GPU
  material, read back with a headless render, compared with the CPU reference within ΔE 2.
  Covers odd sizes and padded strides (the `yuv` short-last-row gotcha from #123).
- **Sharing.** Pointer-equality tests that the preview and the encoder see the same buffer,
  and that a decoded buffer reaches the tile without a copy (same style as the preview test
  in the preview-without-clone PR).
- **Pool.** Buffers return to the pool when the last handle drops; the pool never exceeds
  its bound; a buffer is never reused while a handle is alive (property test).
- **Allocation.** An allocation-counting harness runs a simulated call for 300 frames and
  asserts zero video-sized allocations after warm-up.
- **Benchmarks.** criterion benches for capture → encoder input and decoder → upload at
  720p and 1080p, checked against SC-1 and SC-5. Mutation testing on the changed code only.

## Out of scope

- Changing the codec the app sends (software VP8 today). Hardware H.264 encode through
  VAAPI already exists in `elementium-codec`; whether to use it is the open question below,
  not part of this spec's stages 1 and 2.
- Audio. Audio buffers are small; the audio allocation fixes from the audit are separate.
- Still images (avatars, attachments), which stay RGBA.

## Open questions for Alison

1. Hardware encode: should calls send H.264 through VAAPI where available (much lower
   battery, works with Element Call, but adds a driver to the encode path) or stay on
   software VP8 and do only the copy work here? Recommended: H.264 via VAAPI with software
   VP8 fallback, as its own spec once stage 1 lands.
2. Stage 3 adds new `unsafe` for GPU buffer import on each OS. Is that acceptable inside
   `elementium-media`/`elementium-codec`, given the battery gain, or should stage 3 wait
   until a safe wrapper crate exists? Recommended: allow it, confined to those crates, with
   a software fallback and fuzzed bounds checks.
