//! Library half of the Elementium app: the parts that tests drive without starting Bevy.

pub mod diagnostics_buffer;
pub mod logging;
#[cfg(not(target_arch = "wasm32"))]
pub mod tracing_setup;
