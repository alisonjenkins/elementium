//! The device picker: a card over everything that lists the microphones and cameras a call can
//! switch to.
//!
//! Ctrl+Shift+G opens or closes it while a call is up; opening it asks the controls for the
//! devices ([`CallControlRequest::ListDevices`]). While it is open it holds the keyboard
//! ([`FocusStop::DevicePicker`]): Up, Down, Home and End move the highlight, Enter switches to
//! the highlighted device and closes the card, and Escape closes it without switching.

mod view;

use bevy::input_focus::InputFocus;
use bevy::prelude::*;

use crate::call::CallStatus;
use crate::call::controls::{CallControlRequest, ControlsStatus};
use crate::client_bridge::AuthState;
use crate::ui::call_bar::held_call_room;
use crate::ui::focus::{FocusSet, FocusStop, GateStops, OpenPanels, UiFocus};

pub use view::DevicePickerViewPlugin;

/// The letter after Ctrl+Shift that opens and closes the picker.
pub const PICKER_KEY: KeyCode = KeyCode::KeyG;

/// Ask for the picker to open. Ignored out of a call, while signed out, while the passphrase
/// prompt is up, or while another dialog is open.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct OpenDevicePickerRequested;

/// Ask for the picker to close without switching.
#[derive(Message, Debug, Clone, Copy, Default)]
pub struct CloseDevicePicker;

/// One row of the picker. `None` is the system default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeviceChoice {
    Microphone(Option<String>),
    Camera(Option<String>),
}

impl DeviceChoice {
    /// Whether the call already uses this device.
    #[must_use]
    pub fn in_use(&self, controls: &ControlsStatus) -> bool {
        match self {
            Self::Microphone(id) => *id == controls.microphone_device,
            Self::Camera(id) => *id == controls.camera_device,
        }
    }

    /// The request that switches the call to this device.
    #[must_use]
    pub fn request(&self) -> CallControlRequest {
        match self {
            Self::Microphone(id) => CallControlRequest::ChangeMicrophone(id.clone()),
            Self::Camera(id) => CallControlRequest::ChangeCamera(id.clone()),
        }
    }
}

/// The row the picker has highlighted.
#[derive(Resource, Debug, Default, PartialEq, Eq)]
pub struct DevicePicker {
    pub selected: Option<DeviceChoice>,
    /// A key has moved the highlight since the picker opened.
    pub moved: bool,
}

/// The rows in order: the default microphone, the listed microphones, then the same for cameras.
#[must_use]
pub fn choices(controls: &ControlsStatus) -> Vec<DeviceChoice> {
    let mics = controls
        .microphones
        .iter()
        .map(|mic| DeviceChoice::Microphone(Some(mic.id.clone())));
    let cams = controls
        .cameras
        .iter()
        .map(|cam| DeviceChoice::Camera(Some(cam.id.clone())));
    std::iter::once(DeviceChoice::Microphone(None))
        .chain(mics)
        .chain(std::iter::once(DeviceChoice::Camera(None)))
        .chain(cams)
        .collect()
}

/// A row's text: the device's label, or the default's, marked when the call uses it.
#[must_use]
pub fn choice_label(choice: &DeviceChoice, controls: &ControlsStatus) -> String {
    let named = |list: &[elementium_types::MediaDevice], id: &str| {
        list.iter()
            .find(|device| device.id == id)
            .map_or_else(|| id.to_owned(), |device| device.label.clone())
    };
    let label = match choice {
        DeviceChoice::Microphone(None) => "Default microphone".to_owned(),
        DeviceChoice::Camera(None) => "Default camera".to_owned(),
        DeviceChoice::Microphone(Some(id)) => named(&controls.microphones, id),
        DeviceChoice::Camera(Some(id)) => named(&controls.cameras, id),
    };
    if choice.in_use(controls) {
        format!("{label}  (in use)")
    } else {
        label
    }
}

/// The highlight once the devices are known: the one kept if it is still listed, else the
/// microphone in use, else the first row.
#[must_use]
pub fn keep_selection(
    rows: &[DeviceChoice],
    kept: Option<&DeviceChoice>,
    controls: &ControlsStatus,
) -> Option<DeviceChoice> {
    kept.filter(|choice| rows.contains(choice))
        .or_else(|| {
            rows.iter().find(|choice| {
                matches!(choice, DeviceChoice::Microphone(_)) && choice.in_use(controls)
            })
        })
        .or_else(|| rows.first())
        .cloned()
}

/// The picker's logic. No rendering.
#[derive(Debug, Default, Clone, Copy)]
pub struct DevicePickerPlugin;

impl Plugin for DevicePickerPlugin {
    fn build(&self, app: &mut App) {
        app.add_message::<OpenDevicePickerRequested>()
            .add_message::<CloseDevicePicker>()
            .add_message::<CallControlRequest>()
            .init_resource::<DevicePicker>()
            .init_resource::<CallStatus>()
            .init_resource::<ControlsStatus>()
            .add_systems(
                Update,
                (
                    (shortcut_and_escape, close_picker, open_picker)
                        .chain()
                        .before(FocusSet),
                    (follow_devices, handle_keys).chain().after(FocusSet),
                ),
            );
    }
}

fn close(panels: &mut OpenPanels, focus: &mut UiFocus, input: &mut InputFocus) {
    panels.device_picker = false;
    if focus.stop == FocusStop::DevicePicker {
        focus.stop = FocusStop::RoomList;
        input.clear();
    }
}

/// Ctrl+Shift+G opens or closes the picker; Escape closes it. Runs before the focus model so
/// Escape's move lands on a screen without the card.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn shortcut_and_escape(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    panels: Res<OpenPanels>,
    mut open: MessageWriter<OpenDevicePickerRequested>,
    mut cancel: MessageWriter<CloseDevicePicker>,
) {
    let Some(keys) = keys else {
        return;
    };
    let ctrl = keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let toggle = ctrl && shift && keys.just_pressed(PICKER_KEY);
    if panels.device_picker && (toggle || keys.just_pressed(KeyCode::Escape)) {
        cancel.write(CloseDevicePicker);
    } else if toggle {
        open.write(OpenDevicePickerRequested);
    }
}

/// A close request, signing out, or the call ending under the card closes it.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn close_picker(
    mut closes: MessageReader<CloseDevicePicker>,
    auth: Res<AuthState>,
    call: Res<CallStatus>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
) {
    let asked = closes.read().count() > 0;
    let gone = !matches!(*auth, AuthState::SignedIn(_)) || held_call_room(&call).is_none();
    if panels.device_picker && (asked || gone) {
        close(&mut panels, &mut focus, &mut input);
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value, clippy::too_many_arguments)]
fn open_picker(
    mut requests: MessageReader<OpenDevicePickerRequested>,
    auth: Res<AuthState>,
    call: Res<CallStatus>,
    controls: Res<ControlsStatus>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut picker: ResMut<DevicePicker>,
    mut sends: MessageWriter<CallControlRequest>,
) {
    if requests.read().count() == 0 || panels.device_picker {
        return;
    }
    if !matches!(*auth, AuthState::SignedIn(_))
        || held_call_room(&call).is_none()
        || panels.gate != GateStops::Open
        || panels.create_room
        || panels.start_dm
        || panels.room_switcher
        || panels.sign_out
        || panels.delete_confirm
        || panels.image_viewer
        || panels.emoji_picker
    {
        return;
    }
    panels.device_picker = true;
    *picker = DevicePicker {
        selected: keep_selection(&choices(&controls), None, &controls),
        moved: false,
    };
    focus.stop = FocusStop::DevicePicker;
    input.clear();
    tracing::info!("device picker opened");
    sends.write(CallControlRequest::ListDevices);
}

/// Keeps the highlight on a listed row as the devices arrive or change. Until a key moves it,
/// it follows the microphone in use.
// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn follow_devices(
    controls: Res<ControlsStatus>,
    panels: Res<OpenPanels>,
    mut picker: ResMut<DevicePicker>,
) {
    if !panels.device_picker || !controls.is_changed() {
        return;
    }
    let kept = picker.moved.then(|| picker.selected.clone()).flatten();
    let wanted = keep_selection(&choices(&controls), kept.as_ref(), &controls);
    if picker.selected != wanted {
        picker.selected = wanted;
    }
}

/// Where a key moves the highlight in `rows`.
fn moved_to(rows: &[DeviceChoice], selected: Option<&DeviceChoice>, key: KeyCode) -> Option<usize> {
    let last = rows.len().checked_sub(1)?;
    let at = selected.and_then(|choice| rows.iter().position(|row| row == choice));
    match key {
        KeyCode::Home => Some(0),
        KeyCode::End => Some(last),
        KeyCode::ArrowUp => Some(at.map_or(0, |at| at.saturating_sub(1))),
        KeyCode::ArrowDown => Some(at.map_or(0, |at| at.saturating_add(1).min(last))),
        _ => None,
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
#[tracing::instrument(name = "device_picker.keys", skip_all)]
fn handle_keys(
    keys: Option<Res<ButtonInput<KeyCode>>>,
    controls: Res<ControlsStatus>,
    mut panels: ResMut<OpenPanels>,
    mut focus: ResMut<UiFocus>,
    mut input: ResMut<InputFocus>,
    mut picker: ResMut<DevicePicker>,
    mut sends: MessageWriter<CallControlRequest>,
) {
    let Some(keys) = keys else {
        return;
    };
    if !panels.device_picker || focus.stop != FocusStop::DevicePicker {
        return;
    }
    if keys.just_pressed(KeyCode::Enter) {
        if let Some(choice) = picker.selected.take()
            && !choice.in_use(&controls)
        {
            tracing::info!(?choice, "device picked");
            sends.write(choice.request());
        }
        close(&mut panels, &mut focus, &mut input);
        return;
    }
    let rows = choices(&controls);
    for key in [
        KeyCode::ArrowUp,
        KeyCode::ArrowDown,
        KeyCode::Home,
        KeyCode::End,
    ] {
        if keys.just_pressed(key)
            && let Some(row) =
                moved_to(&rows, picker.selected.as_ref(), key).and_then(|at| rows.get(at))
            && picker.selected.as_ref() != Some(row)
        {
            picker.selected = Some(row.clone());
            picker.moved = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use elementium_types::{MediaDevice, MediaDeviceKind};

    use super::*;

    fn controls() -> ControlsStatus {
        ControlsStatus {
            microphones: vec![MediaDevice {
                id: "mic".into(),
                label: "Desk mic".into(),
                kind: MediaDeviceKind::AudioInput,
            }],
            cameras: vec![MediaDevice {
                id: "cam".into(),
                label: "Webcam".into(),
                kind: MediaDeviceKind::VideoInput,
            }],
            camera_device: Some("cam".into()),
            ..ControlsStatus::default()
        }
    }

    #[test]
    fn the_rows_are_the_defaults_then_the_devices_by_kind() {
        assert_eq!(
            choices(&controls()),
            [
                DeviceChoice::Microphone(None),
                DeviceChoice::Microphone(Some("mic".into())),
                DeviceChoice::Camera(None),
                DeviceChoice::Camera(Some("cam".into())),
            ]
        );
    }

    #[test]
    fn rows_show_the_label_and_mark_the_one_in_use() {
        let controls = controls();
        let labels: Vec<_> = choices(&controls)
            .iter()
            .map(|choice| choice_label(choice, &controls))
            .collect();
        assert_eq!(
            labels,
            [
                "Default microphone  (in use)",
                "Desk mic",
                "Default camera",
                "Webcam  (in use)"
            ]
        );
    }

    #[test]
    fn the_arrows_stop_at_the_ends() {
        let rows = choices(&controls());
        assert_eq!(moved_to(&rows, rows.first(), KeyCode::ArrowUp), Some(0));
        assert_eq!(moved_to(&rows, rows.last(), KeyCode::ArrowDown), Some(3));
        assert_eq!(moved_to(&rows, None, KeyCode::ArrowDown), Some(0));
        assert_eq!(moved_to(&[], None, KeyCode::End), None);
    }
}
