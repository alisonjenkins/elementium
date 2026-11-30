//! OBS over WHIP (spec 012): a loopback WHIP endpoint whose stream becomes the screen share
//! without being decoded or re-encoded.

pub mod gate;
pub mod http;
pub mod token;

pub use token::WhipToken;
