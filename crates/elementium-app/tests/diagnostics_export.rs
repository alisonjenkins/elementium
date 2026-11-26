//! FR-026, constitution IV: "Save diagnostics" writes one owner-only file holding the
//! buffered log lines, and no secret.
#![cfg(not(target_arch = "wasm32"))]
#![allow(clippy::expect_used)]

use std::fs;
use std::time::{Duration, SystemTime};

use elementium_app::diagnostics_buffer::{DiagnosticsBuffer, layer};
use elementium_app::diagnostics_export::{ExportError, export, file_name};
use tracing_subscriber::prelude::*;

const ACCESS_TOKEN: &str = "syt_YWxpY2U_AbCdEfGhIjKlMnOp_0aBcDe";
const JWT: &str =
    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJAYWxpY2U6ZXhhbXBsZS5vcmcifQ.c2lnbmF0dXJlLWJ5dGVz";
const CALL_KEY: &str = "DAlNV2nCv56RhJ8PxpQMcw==";

/// A buffer filled the way the app fills it: through the redacting layer.
fn seeded_buffer() -> DiagnosticsBuffer {
    let buffer = DiagnosticsBuffer::new(50);
    let subscriber = tracing_subscriber::registry().with(layer(&buffer));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(room = "!abc:example.org", peers = 3, "call joined");
        tracing::info!(access_token = ACCESS_TOKEN, "login finished");
        tracing::info!("jwt in message body {JWT} end");
        tracing::info!(key = CALL_KEY, index = 1, "call key rotated");
        tracing::warn!("second ordinary line");
    });
    buffer
}

fn at(secs: u64) -> SystemTime {
    SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(secs))
        .expect("test times are in range")
}

#[test]
fn writes_exactly_one_file_holding_the_buffered_lines() {
    let dir = tempfile::tempdir().expect("tempdir");
    let buffer = seeded_buffer();
    let path = export(&buffer.lines(), dir.path(), at(1_800_000_000)).expect("export");

    let entries: Vec<_> = fs::read_dir(dir.path())
        .expect("read dir")
        .map(|e| e.expect("entry").path())
        .collect();
    assert_eq!(entries, vec![path.clone()], "one file, no temp left over");

    let text = fs::read_to_string(&path).expect("read back");
    assert!(text.contains("call joined"), "{text}");
    assert!(text.contains("second ordinary line"), "{text}");
    assert_eq!(text.lines().count(), buffer.lines().len(), "{text}");
}

#[cfg(unix)]
#[test]
fn the_file_is_readable_by_its_owner_only() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let path = export(&seeded_buffer().lines(), dir.path(), at(0)).expect("export");
    let mode = fs::metadata(&path).expect("metadata").permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "mode was {mode:o}");
}

#[test]
fn the_file_holds_no_token_key_or_message_content() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = export(&seeded_buffer().lines(), dir.path(), at(0)).expect("export");
    let text = fs::read_to_string(&path).expect("read back");
    for secret in [ACCESS_TOKEN, JWT, CALL_KEY] {
        assert!(!text.contains(secret), "{secret} leaked:\n{text}");
    }
    assert!(
        text.contains("<redacted"),
        "removal must be visible: {text}"
    );
}

#[test]
fn an_empty_buffer_still_writes_an_empty_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = export(&[], dir.path(), at(0)).expect("export");
    assert_eq!(fs::read_to_string(path).expect("read back"), "");
}

#[test]
fn creates_the_directory_when_it_is_missing() {
    let dir = tempfile::tempdir().expect("tempdir");
    let nested = dir.path().join("a").join("b");
    let path = export(&["x".to_owned()], &nested, at(0)).expect("export");
    assert!(path.starts_with(&nested) && path.is_file(), "{path:?}");
}

#[test]
fn a_directory_that_cannot_be_made_is_a_typed_error_naming_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let blocker = dir.path().join("file");
    fs::write(&blocker, "").expect("blocker");
    let target = blocker.join("sub");
    let error = export(&["x".to_owned()], &target, at(0)).expect_err("must fail");
    assert!(
        matches!(&error, ExportError::CreateDir { path, .. } if *path == target),
        "{error:?}"
    );
}

#[test]
fn the_file_name_is_the_utc_time_in_iso_8601_basic_form() {
    // 2026-11-26T14:03:22Z
    assert_eq!(
        file_name(at(1_795_701_802)),
        "elementium-diagnostics-20261126T140322Z.log"
    );
    assert_eq!(
        file_name(SystemTime::UNIX_EPOCH),
        "elementium-diagnostics-19700101T000000Z.log"
    );
}

#[test]
fn the_file_name_date_is_right_across_century_and_leap_day_boundaries() {
    const DAY: u64 = 86_400;
    // Days since 1970-01-01, from `date -u -d <date> +%s` divided by 86 400.
    for (days, date) in [
        (11_016, "20000229"),
        (11_017, "20000301"),
        (47_540, "21000228"),
        (47_541, "21000301"),
        (157_113, "24000229"),
        (157_114, "24000301"),
    ] {
        assert_eq!(
            file_name(at(days * DAY)),
            format!("elementium-diagnostics-{date}T000000Z.log"),
            "{days} days after the epoch"
        );
    }
}
