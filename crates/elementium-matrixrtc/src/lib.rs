#![cfg_attr(
    target_arch = "wasm32",
    allow(
        clippy::future_not_send,
        reason = "the browser's ports are !Send on wasm32, where everything runs on the one browser thread"
    )
)]
//! Native `MatrixRTC` signalling. The wire shapes are in
//! `specs/009-standalone-3d-rewrite/contracts/matrixrtc-wire.md`.

pub mod http;
pub mod keys;
pub mod membership;
pub mod membership_send;
pub mod namespace;
pub mod sfu_grant;
pub mod to_device;
pub mod transports;
