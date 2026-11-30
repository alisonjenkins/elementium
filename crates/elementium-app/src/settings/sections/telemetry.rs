//! The telemetry page: whether Photon is sending logs, traces and metrics to a collector, and
//! saving diagnostics by hand.
//!
//! Sending is opt-in and chosen before start-up, because logging starts before the app does:
//! the page says where it is going, or how to turn it on.

use bevy::prelude::*;

use crate::settings::{
    AppSettingsExt, Edit, PageInfo, Row, SettingEdited, SettingsPages, publish_rows,
};
use crate::ui::save_diagnostics::SaveDiagnostics;

/// The page's place in the list.
pub const PAGE: PageInfo = PageInfo {
    id: "telemetry",
    title: "Telemetry",
    order: 80,
};

/// The variable that turns sending on, read at start-up.
pub const ENDPOINT_VARIABLE: &str = "OTEL_EXPORTER_OTLP_ENDPOINT";

/// Where telemetry goes this run, as found at start-up. `None`: it is not sent.
#[derive(Resource, Debug, Default, Clone, PartialEq, Eq)]
pub struct TelemetryEndpoint(pub Option<String>);

impl TelemetryEndpoint {
    /// The endpoint the environment names, if any.
    #[must_use]
    pub fn from_env() -> Self {
        Self(
            std::env::var(ENDPOINT_VARIABLE)
                .ok()
                .filter(|endpoint| !endpoint.trim().is_empty()),
        )
    }
}

/// The rows for `endpoint`.
#[must_use]
pub fn rows(endpoint: &TelemetryEndpoint) -> Vec<Row> {
    let sending = endpoint.0.as_ref().map_or_else(
        || {
            Row::value("otlp", "Sending", "Off").hint(format!(
                "Opt-in: set {ENDPOINT_VARIABLE} to your own collector before starting Photon. \
                 Message content and keys are never sent."
            ))
        },
        |endpoint| {
            Row::value("otlp", "Sending to", endpoint.clone()).hint(
                "Logs, traces and call metrics go to your own OpenTelemetry collector. Message \
                 content and keys are never sent.",
            )
        },
    );
    vec![
        sending,
        Row::note("diagnostics", "Diagnostics file")
            .hint("Recent logs and call details, with secrets removed. Ctrl+Shift+D.")
            .action("save", "Save diagnostics"),
    ]
}

/// The telemetry page.
#[derive(Debug, Default, Clone, Copy)]
pub struct TelemetryPagePlugin;

impl Plugin for TelemetryPagePlugin {
    fn build(&self, app: &mut App) {
        if !app.world().contains_resource::<TelemetryEndpoint>() {
            app.insert_resource(TelemetryEndpoint::from_env());
        }
        app.add_settings_page(PAGE)
            .add_message::<SaveDiagnostics>()
            .add_systems(Update, (act, publish));
    }
}

// Bevy systems take their parameters by value.
#[allow(clippy::needless_pass_by_value)]
fn publish(endpoint: Res<TelemetryEndpoint>, mut pages: ResMut<SettingsPages>) {
    if endpoint.is_changed() || pages.is_added() {
        publish_rows(&mut pages, PAGE.id, rows(&endpoint));
    }
}

fn act(mut edits: MessageReader<SettingEdited>, mut saves: MessageWriter<SaveDiagnostics>) {
    for edit in edits.read().filter(|edit| edit.page == PAGE.id) {
        if edit.edit == Edit::Action("save") {
            saves.write(SaveDiagnostics);
        }
    }
}

#[cfg(test)]
#[allow(clippy::indexing_slicing, reason = "tests index lists they just built")]
mod tests {
    use super::*;
    use crate::settings::Control;

    #[test]
    fn the_page_says_where_telemetry_goes_or_how_to_send_it() {
        let on = rows(&TelemetryEndpoint(Some("http://127.0.0.1:4318".to_owned())));
        assert_eq!(
            on[0].control,
            Control::Value("http://127.0.0.1:4318".to_owned())
        );
        let off = rows(&TelemetryEndpoint(None));
        assert_eq!(off[0].control, Control::Value("Off".to_owned()));
        assert!(
            off[0]
                .hint
                .as_deref()
                .is_some_and(|hint| hint.contains(ENDPOINT_VARIABLE))
        );
    }
}
