#![recursion_limit = "256"]
//! Library half of the Elementium app: the parts that tests drive without starting Bevy.

pub mod assembly;
pub mod call;
pub mod client_bridge;
pub mod client_port;
pub mod diagnostics_buffer;
pub mod diagnostics_export;
pub mod logging;
pub mod network;
pub mod notifications;
pub mod obs;
#[cfg(all(feature = "otlp", not(target_arch = "wasm32")))]
pub mod otlp;
pub mod platform;
pub mod redraw;
pub mod runtime;
pub mod session_meta;
pub mod settings;
pub mod share;
pub mod sounds;
#[cfg(feature = "test-control")]
pub mod test_control;
pub mod ui;
pub use platform::tracing_setup;
pub mod xr;
