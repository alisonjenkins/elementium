//! The participant list: who is in the call.
//!
//! Drawn on a texture-backed quad while a call is held. The names come from [`crate::call::members::CallMembers`]; this device is always first,
//! marked "(you)", whether or not its camera is on.

mod view;

pub use view::ParticipantsViewPlugin;

use crate::call::controls::ControlsStatus;

/// The small marks on this user's own chip: muted while the microphone is off, and what
/// else this device is sending. Only this device's state is known, so others get none.
#[must_use]
pub fn own_marks(controls: &ControlsStatus) -> Vec<&'static str> {
    let mut marks = Vec::new();
    if !controls.microphone_live {
        marks.push("Muted");
    }
    if controls.camera_live {
        marks.push("Camera");
    }
    if controls.screen_live {
        marks.push("Sharing");
    }
    marks
}
