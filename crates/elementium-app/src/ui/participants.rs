//! The participant list: who is in the call.
//!
//! Drawn on a texture-backed quad while a call is held. The names come from [`crate::call::members::CallMembers`]; this device is always first,
//! marked "(you)", whether or not its camera is on.

mod view;

pub use view::ParticipantsViewPlugin;

use crate::call::controls::ControlsStatus;

/// The user id a member line names: its first word, so "(you)" is not part of it.
#[must_use]
pub fn line_user(line: &str) -> &str {
    line.split(' ').next().unwrap_or(line)
}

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

#[cfg(test)]
mod tests {
    use super::line_user;

    #[test]
    fn a_line_names_its_user_without_the_you_mark() {
        assert_eq!(line_user("@me:x.test (you)"), "@me:x.test");
        assert_eq!(line_user("@a:x.test"), "@a:x.test");
        assert_eq!(line_user(""), "");
    }
}
