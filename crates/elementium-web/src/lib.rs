//! Browser implementations of the platform traits: secret store, devices, screen
//! capture, call media, stats, frame E2EE, and tracing.

#[cfg(target_arch = "wasm32")]
pub mod browser_pump;
pub mod call_media;
pub mod constraints;
pub mod devices;
pub mod diagnostics_buffer;
#[cfg(target_arch = "wasm32")]
pub mod download;
pub mod e2ee;
#[cfg(target_arch = "wasm32")]
pub mod e2ee_attach;
pub mod e2ee_worker;
pub mod redact;
pub mod screen;
#[cfg(target_arch = "wasm32")]
pub mod secret;
pub mod stats;
pub mod track_pump;
#[cfg(target_arch = "wasm32")]
pub mod tracing_layer;
pub mod wrap;
