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

Drop it when a str0m release resets the buffers for an `a=ssrc` swap too:
delete `vendor/str0m` and the patch entry, then run `cargo update -p str0m`.
