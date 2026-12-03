# Vendored crates

Third-party crates Photon builds from this directory instead of crates.io,
through `[patch.crates-io]` in the workspace `Cargo.toml`.

Each one is the published crate's `src/`, licence and README, with the
`[[test]]`, `[[example]]` and `[dev-dependencies]` sections removed from its
`Cargo.toml` (their files are not copied), and any feature that named a
dev-dependency emptied. Local changes are separate commits,
so `git log -- vendor/<crate>` lists them.

## str0m 0.26.0

Change: a receiver resets its depacketizing buffers when the SSRC feeding a
mid changes, however the new SSRC was signalled.

Why: LiveKit reuses a mid for a participant who rejoins, announcing the new
SSRC with `a=ssrc` in the renegotiated offer. str0m resets the buffers only
for an SSRC it learns from the RTP mid header, so the new sender's packets,
whose sequence numbers start below the old sender's, were dropped as stale.
The rejoined participant stayed silent and frozen.

Second change (2026-12-03): when an m-line without simulcast announces a
different main SSRC with `a=ssrc`, the receive stream of the SSRC it replaces
is removed (`Streams::remove_superseded_streams_rx`, called from `update_media`
in `src/change/sdp.rs`; both marked `Photon change`).

Why: str0m added a second receive stream for the reused mid and kept the old
one. A keyframe request is addressed to "the receive stream of the mid", which
was whichever of the two a `HashMap` yielded first, so the PLI for a rejoined
participant could go to the SSRC nobody sends on any more and be ignored.

Drop it when a str0m release resets the buffers for an `a=ssrc` swap too, and
leaves one receive stream on the mid: delete `vendor/str0m` and the patch
entry, then run `cargo update -p str0m`.

## bevy_winit 0.20.1

Change: a due update waits for the window's next frame only for 250 ms after
the last update, then runs without one (`src/missed_frames.rs`, and the
`Photon change` comments in `src/state.rs`).

Why: the runner runs one update per `RedrawRequested`. A Wayland compositor
sends no frames to a window it is not showing (another workspace, a locked or
blanked screen), so no update ran at all, not even for a wake or the reactive
timeout. Photon stopped half way through signing in until the window was
shown again: 90 minutes on 2026-12-01 while the screen was locked.

Second change (2026-12-02): `bevy_winit::any_window_shown()` reports whether
the compositor answered the last redraw request within the same 250 ms. Photon
uses it to stop decoding video previews nobody can see; winit reports no
occlusion on Wayland, so unanswered frames are the only signal there.

Drop it when a Bevy release keeps updating a window that gets no frames:
delete `vendor/bevy_winit` and the patch entry, then run
`cargo update -p bevy_winit`, and give `call::tiles::report_watched` another source
for whether the window is shown.
