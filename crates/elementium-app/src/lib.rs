//! Library half of the Elementium app: the parts that tests drive without starting Bevy.

pub mod call;
pub mod diagnostics_buffer;
pub mod logging;
pub mod platform;
pub mod runtime;
pub mod share;
#[cfg(not(target_arch = "wasm32"))]
pub mod tracing_setup;
pub mod xr;
