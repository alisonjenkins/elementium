//! Redaction for the web log sinks (constitution IV: secrets are never logged).
//!
//! Decided overnight, review: this copies the patterns and writer wrapper from
//! `elementium-app`'s `logging.rs` instead of sharing them. `elementium-app` pulls in Bevy, so
//! the web crate cannot depend on it, and lifting the module into a new crate would change the
//! native app's module tree while it is being built elsewhere. The one deliberate difference
//! is `passphrase` in the key-value pattern. Move both into one crate in a later change.

use std::borrow::Cow;
use std::io::{self, Write};
use std::sync::LazyLock;

use regex::Regex;
use tracing::Subscriber;
use tracing_subscriber::Layer;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::registry::LookupSpan;

/// What each pattern removes, in the order they run (SDP first, as in the native app).
const PATTERNS: [(&str, &str); 5] = [
    (
        r#"v=0(?:\\r\\n|\\n|\r\n|\n)(?:[a-z]=[^\r\n\\"]*(?:\\r\\n|\\n|\r\n|\n)?)+"#,
        "<redacted:sdp>",
    ),
    (
        r"eyJ[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]{5,}\.[A-Za-z0-9_-]*",
        "<redacted:jwt>",
    ),
    (
        r"\b(?:syt|syr|mat|mct|mrt)_[A-Za-z0-9_-]{8,}",
        "<redacted:token>",
    ),
    (
        r"(?i)\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]+",
        "$1 <redacted:token>",
    ),
    (
        r#"(?i)\b(access_token|refresh_token|id_token|token|password|passwd|passphrase|secret|api_key|apikey|encryption_key|key)(\\*["']?\s*[:=]\s*\\*["']?)[^\s"'\\,}&<]+"#,
        "${1}${2}<redacted>",
    ),
];

static COMPILED: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    PATTERNS
        .iter()
        .map(|&(pattern, replacement)| {
            // The patterns are literals above and run in the tests below, so a bad one fails
            // there, never in a user's session.
            #[allow(clippy::expect_used)]
            let regex = Regex::new(pattern).expect("redaction pattern is a valid regex");
            (regex, replacement)
        })
        .collect()
});

/// Remove secrets from one formatted log line.
#[must_use]
pub fn redact(line: &str) -> Cow<'_, str> {
    let mut out = Cow::Borrowed(line);
    for (regex, replacement) in COMPILED.iter() {
        let replaced = regex.replace_all(&out, *replacement);
        if let Cow::Owned(text) = replaced {
            out = Cow::Owned(text);
        }
    }
    out
}

/// A [`MakeWriter`] whose writers redact each event's text before it reaches `inner`.
#[derive(Debug, Clone)]
pub struct RedactingMakeWriter<M> {
    inner: M,
}

impl<M> RedactingMakeWriter<M> {
    #[must_use]
    pub const fn new(inner: M) -> Self {
        Self { inner }
    }
}

impl<'a, M: MakeWriter<'a>> MakeWriter<'a> for RedactingMakeWriter<M> {
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter::new(self.inner.make_writer())
    }

    fn make_writer_for(&'a self, meta: &tracing::Metadata<'_>) -> Self::Writer {
        RedactingWriter::new(self.inner.make_writer_for(meta))
    }
}

/// Holds one event's bytes and writes them, redacted, in a single call to `inner`, because a
/// secret split across two `write` calls would match neither half.
#[derive(Debug)]
pub struct RedactingWriter<W: Write> {
    pending: Vec<u8>,
    inner: W,
}

impl<W: Write> RedactingWriter<W> {
    const fn new(inner: W) -> Self {
        Self {
            pending: Vec::new(),
            inner,
        }
    }

    fn emit(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let bytes = std::mem::take(&mut self.pending);
        let text = String::from_utf8_lossy(&bytes);
        self.inner.write_all(redact(&text).as_bytes())
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.pending.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.emit()?;
        self.inner.flush()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        // Nowhere left to report a failed log write; the logger cannot log its own failure.
        let _ = self.emit();
    }
}

/// A redacting fmt layer writing to `make_writer`. No timestamps: `SystemTime` panics on wasm32.
#[must_use]
pub fn redacting_layer<S, M>(make_writer: M) -> impl Layer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    M: for<'a> MakeWriter<'a> + 'static,
{
    tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .without_time()
        .with_writer(RedactingMakeWriter::new(make_writer))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io::Write;

    use super::{RedactingWriter, redact};

    #[test]
    fn flush_writes_the_held_bytes_redacted() {
        let mut writer = RedactingWriter::new(Vec::new());
        writer.write_all(b"password=hunter2").unwrap();
        assert!(
            writer.inner.is_empty(),
            "nothing is written before the flush"
        );
        writer.flush().unwrap();
        let out = String::from_utf8_lossy(&writer.inner).into_owned();
        assert!(
            out.contains("password") && !out.contains("hunter2"),
            "{out}"
        );
    }

    #[test]
    fn token_password_and_passphrase_are_removed() {
        let line = "Bearer abc.def password=hunter2 passphrase=horse syt_abcdefghij";
        let out = redact(line);
        for secret in ["abc.def", "hunter2", "horse", "syt_abcdefghij"] {
            assert!(!out.contains(secret), "{secret} survived: {out}");
        }
    }

    #[test]
    fn plain_text_is_unchanged() {
        assert_eq!(redact("call connected"), "call connected");
    }
}
