//! `RedactingWriter::flush` emits the event's pending, redacted bytes to the inner writer
//! right away, rather than only when the writer is dropped. constitution III.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use elementium_app::logging::RedactingMakeWriter;
use tracing_subscriber::fmt::MakeWriter;

/// A sink the test can read while a redacting writer built on it is still alive.
#[derive(Clone, Default)]
struct SharedSink(Arc<Mutex<Vec<u8>>>);

impl SharedSink {
    fn contents(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().expect("sink lock")).into_owned()
    }
}

impl Write for SharedSink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().expect("sink lock").extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn flush_hands_the_redacted_event_to_the_inner_writer_before_drop() {
    let sink = SharedSink::default();
    let observed = sink.clone();
    let make = RedactingMakeWriter::new(move || sink.clone());

    let mut writer = make.make_writer();
    writer
        .write_all(b"login access_token=hunter2-secret-value done\n")
        .unwrap();

    assert!(
        observed.contents().is_empty(),
        "write alone must not reach the sink"
    );
    writer.flush().unwrap();

    let emitted = observed.contents();
    assert!(
        emitted.contains("login"),
        "flush did not emit the event: {emitted:?}"
    );
    assert!(
        emitted.contains("<redacted>"),
        "flush emitted unredacted text: {emitted:?}"
    );
    assert!(
        !emitted.contains("hunter2-secret-value"),
        "secret reached the sink: {emitted:?}"
    );
    drop(writer);
}
