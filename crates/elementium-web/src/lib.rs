//! Browser implementations of the platform traits: secret store, devices, screen
//! capture, call media, stats, frame E2EE, and tracing.

#[cfg(target_arch = "wasm32")]
pub mod secret;
pub mod wrap;
