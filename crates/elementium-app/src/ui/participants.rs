//! The participant list: who is in the call.
//!
//! Drawn on a texture-backed quad while a call is held. The names come from [`crate::call::members::CallMembers`]; this device is always first,
//! marked "(you)", whether or not its camera is on.

mod view;

pub use view::ParticipantsViewPlugin;
