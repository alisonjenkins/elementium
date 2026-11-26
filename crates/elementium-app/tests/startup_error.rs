//! FR-025 / constitution I: with no usable GPU adapter the user is told why, in words, instead
//! of getting a blank window. The decision is a pure function; no GPU is needed to test it.

use elementium_app::ui::startup_error::{GpuProbe, StartupError, check_gpu};

fn found(name: &str, software: bool) -> GpuProbe {
    GpuProbe::Found {
        adapter_name: name.to_owned(),
        software,
    }
}

#[test]
fn no_adapter_is_a_startup_error() {
    assert_eq!(
        check_gpu(&GpuProbe::NotFound),
        Err(StartupError::NoGpuAdapter)
    );
}

#[test]
fn a_hardware_adapter_is_fine() {
    assert_eq!(check_gpu(&found("Some GPU", false)), Ok(()));
}

#[test]
fn a_software_adapter_is_slow_but_usable() {
    assert_eq!(check_gpu(&found("llvmpipe", true)), Ok(()));
}

#[test]
fn an_unchecked_target_is_left_to_the_renderer() {
    assert_eq!(check_gpu(&GpuProbe::Unchecked), Ok(()));
}

#[test]
fn the_explanation_says_what_is_wrong_and_what_to_do() {
    let error = StartupError::NoGpuAdapter;
    let title = error.title();
    let body = error.explanation();
    assert!(!title.trim().is_empty(), "title is empty");
    assert!(body.contains("graphics"), "{body}");
    assert!(body.contains("driver"), "{body}");
    assert!(body.contains("Vulkan"), "{body}");
    assert!(
        body.lines().count() >= 2,
        "one idea per line, not a wall of text: {body}"
    );
}

#[test]
fn display_is_the_title_so_logs_carry_the_cause() {
    let error = StartupError::NoGpuAdapter;
    assert_eq!(error.to_string(), error.title());
}
