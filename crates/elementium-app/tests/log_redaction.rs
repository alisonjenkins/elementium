//! Constitution IV: no secret reaches a log sink, whichever field or message carries it.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use elementium_app::logging::{redacting_json_layer, redacting_layer};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::prelude::*;

const ACCESS_TOKEN: &str = "syt_YWxpY2U_AbCdEfGhIjKlMnOp_0aBcDe";
const JWT: &str =
    "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJAYWxpY2U6ZXhhbXBsZS5vcmcifQ.c2lnbmF0dXJlLWJ5dGVz";
const CALL_KEY: &str = "DAlNV2nCv56RhJ8PxpQMcw==";
const SDP_FINGERPRINT: &str = "sha-256 4A:3F:19:C2:DE:AD:BE:EF";
const SDP_ICE_PWD: &str = "x9Qw3rTzLm0pVb7YkJhG2sDf";
const SDP: &str = concat!(
    "v=0\r\no=- 4611731400430051336 2 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n",
    "a=ice-ufrag:4ZcD\r\na=ice-pwd:x9Qw3rTzLm0pVb7YkJhG2sDf\r\n",
    "a=fingerprint:sha-256 4A:3F:19:C2:DE:AD:BE:EF\r\nm=audio 9 UDP/TLS/RTP/SAVPF 111\r\n",
);

#[derive(Clone, Default)]
struct Sink(Arc<Mutex<Vec<u8>>>);

impl Sink {
    fn text(&self) -> String {
        let bytes = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

impl io::Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl MakeWriter<'_> for Sink {
    type Writer = Self;

    fn make_writer(&self) -> Self {
        self.clone()
    }
}

fn emit_secrets() {
    tracing::info!(access_token = ACCESS_TOKEN, "login finished");
    tracing::info!("sending request with Authorization: Bearer {ACCESS_TOKEN}");
    tracing::info!(session = %JWT, "livekit jwt issued");
    tracing::info!("jwt in message body {JWT} end");
    tracing::info!(key = CALL_KEY, index = 1, "call key rotated");
    tracing::info!(
        payload = r#"{"type":"io.element.call.encryption_keys","keys":{"index":1,"key":"DAlNV2nCv56RhJ8PxpQMcw=="}}"#,
        "widget send"
    );
    tracing::info!(sdp = %SDP, "local description set");
    tracing::info!("offer was:\n{SDP}\nsent");
}

fn assert_clean(output: &str) {
    for secret in [
        ACCESS_TOKEN,
        JWT,
        CALL_KEY,
        SDP_FINGERPRINT,
        SDP_ICE_PWD,
        "4611731400430051336",
    ] {
        assert!(!output.contains(secret), "{secret} leaked:\n{output}");
    }
}

#[test]
fn text_layer_removes_every_secret_kind() {
    let sink = Sink::default();
    let subscriber = tracing_subscriber::registry().with(redacting_layer(sink.clone()));
    tracing::subscriber::with_default(subscriber, emit_secrets);
    let output = sink.text();
    assert_clean(&output);
    assert!(
        output.contains("<redacted"),
        "removal must be visible: {output}"
    );
}

#[test]
fn json_layer_removes_every_secret_kind() {
    let sink = Sink::default();
    let subscriber = tracing_subscriber::registry().with(redacting_json_layer(sink.clone()));
    tracing::subscriber::with_default(subscriber, emit_secrets);
    let output = sink.text();
    assert_clean(&output);
    assert!(
        output.contains("<redacted"),
        "removal must be visible: {output}"
    );
}

#[test]
fn secrets_in_span_fields_are_removed() {
    let sink = Sink::default();
    let subscriber = tracing_subscriber::registry().with(redacting_layer(sink.clone()));
    tracing::subscriber::with_default(subscriber, || {
        let span = tracing::info_span!("sync", access_token = ACCESS_TOKEN);
        span.in_scope(|| tracing::info!("syncing"));
    });
    assert_clean(&sink.text());
}

#[test]
fn ordinary_lines_pass_through_untouched() {
    let sink = Sink::default();
    let subscriber = tracing_subscriber::registry().with(redacting_layer(sink.clone()));
    tracing::subscriber::with_default(subscriber, || {
        tracing::info!(
            room = "!abc:example.org",
            peers = 3,
            "call joined; token refresh not needed"
        );
    });
    let output = sink.text();
    assert!(
        output.contains("!abc:example.org")
            && output.contains("peers=3")
            && output.contains("call joined; token refresh not needed"),
        "diagnostic value must survive: {output}"
    );
}
