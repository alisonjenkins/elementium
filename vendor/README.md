# Vendored crates

Third-party crates Photon builds from this directory instead of crates.io,
through `[patch.crates-io]` in the workspace `Cargo.toml`.

Each one is the published crate's `src/`, licence and README, with the
`[[test]]`, `[[example]]` and `[dev-dependencies]` sections removed from its
`Cargo.toml` (their files are not copied), and any feature that named a
dev-dependency emptied. Local changes are separate commits,
so `git log -- vendor/<crate>` lists them.

## str0m 0.26.0

Published source, no local changes yet.
