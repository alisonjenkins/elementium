//! Platform back-end traits for Elementium.
//!
//! Every platform-specific capability is a trait here; each platform supplies
//! implementations and the rest of the app depends only on the traits. This crate must not
//! depend on anything platform-specific. See `specs/009-standalone-3d-rewrite/contracts/platform-traits.md`.

pub mod maybe_send;

pub use maybe_send::{BoxFnOnce, BoxFuture, MaybeSend, MaybeSync, Sink};
