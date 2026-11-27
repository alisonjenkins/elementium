use super::is_export_noise;

#[test]
fn the_http_stack_is_kept_out_of_the_export_but_app_targets_are_not() {
    for noisy in [
        "hyper_util::client::legacy::pool",
        "reqwest::connect",
        "h2",
        "opentelemetry_sdk::trace",
    ] {
        assert!(
            is_export_noise(noisy),
            "{noisy} would feed back into the export"
        );
    }
    for kept in [
        "elementium_app::call",
        "call_diagnostics",
        "hyperion_app",
        "h2o",
    ] {
        assert!(!is_export_noise(kept), "{kept} must be exported");
    }
}
