//! The WHIP endpoint's HTTP front end: loopback only, one request per connection, bounded.
//!
//! WHIP (RFC 9725) needs four things from HTTP: `POST` an SDP offer and get an answer,
//! `DELETE` the session, and polite refusals for `PATCH` (no trickle ICE on loopback) and
//! `OPTIONS`. That is small enough that a full HTTP server would be mostly attack surface,
//! so this reads one request with hard limits, answers it and closes. Parsing the head is
//! `httparse`'s; deciding what the request means is [`route`], a pure function so every
//! refusal is tested without a socket.
//!
//! The bearer token is checked before the body is read: an unauthenticated client never gets
//! to make Photon buffer 64 KB.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use subtle::ConstantTimeEq as _;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};

use super::token::WhipToken;

/// Largest request head accepted; larger is `431`.
pub const MAX_HEAD_BYTES: usize = 8 * 1024;
/// Most headers accepted; more is `431`.
pub const MAX_HEADERS: usize = 32;
/// Largest SDP offer accepted; larger is `413`. Real offers are 2 to 6 KB.
pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// A client that has not sent its whole request by then is dropped.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);
/// The path OBS is given.
pub const WHIP_PATH: &str = "/whip";

/// What a complete, accepted request asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Options,
    /// An SDP offer to answer.
    Offer {
        sdp: String,
    },
    /// End the session at `/whip/<id>`.
    Delete {
        session: String,
    },
}

/// A request refused before it reached the session, with the status it is answered with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("malformed request")]
    BadRequest,
    #[error("missing or wrong bearer token")]
    Unauthorized,
    #[error("no such resource")]
    NotFound,
    #[error("method not allowed")]
    MethodNotAllowed,
    #[error("Content-Length required")]
    LengthRequired,
    #[error("body too large")]
    BodyTooLarge,
    #[error("Content-Type must be application/sdp")]
    UnsupportedType,
    #[error("request head too large")]
    HeadTooLarge,
}

impl Refusal {
    #[must_use]
    pub const fn status(self) -> u16 {
        match self {
            Self::BadRequest => 400,
            Self::Unauthorized => 401,
            Self::NotFound => 404,
            Self::MethodNotAllowed => 405,
            Self::LengthRequired => 411,
            Self::BodyTooLarge => 413,
            Self::UnsupportedType => 415,
            Self::HeadTooLarge => 431,
        }
    }
}

/// What the head says to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeadOutcome {
    /// The head is not complete yet; read more.
    Partial,
    /// Answer now without reading a body.
    Done(Request),
    /// Read exactly `length` body bytes after `head_len`, then it is an offer.
    ReadBody { head_len: usize, length: usize },
}

/// Decide what the bytes read so far ask for. `buf` starts at the request line.
///
/// # Errors
/// [`Refusal`] for anything that is not a well-formed, authorised WHIP request.
pub fn route(buf: &[u8], token: &WhipToken) -> Result<HeadOutcome, Refusal> {
    let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
    let mut request = httparse::Request::new(&mut headers);
    let head_len = match request.parse(buf) {
        Ok(httparse::Status::Complete(len)) => len,
        Ok(httparse::Status::Partial) if buf.len() >= MAX_HEAD_BYTES => {
            return Err(Refusal::HeadTooLarge);
        }
        Ok(httparse::Status::Partial) => return Ok(HeadOutcome::Partial),
        Err(httparse::Error::TooManyHeaders) => return Err(Refusal::HeadTooLarge),
        Err(_) => return Err(Refusal::BadRequest),
    };
    if head_len > MAX_HEAD_BYTES {
        return Err(Refusal::HeadTooLarge);
    }
    let method = request.method.ok_or(Refusal::BadRequest)?;
    let path = request.path.ok_or(Refusal::BadRequest)?;
    let headers = request.headers;
    let target = Target::of(path)?;
    match (method, target) {
        ("OPTIONS", _) => Ok(HeadOutcome::Done(Request::Options)),
        ("POST", Target::Endpoint) => {
            authorise(headers, token)?;
            if !content_type_is_sdp(headers) {
                return Err(Refusal::UnsupportedType);
            }
            let length = content_length(headers)?;
            Ok(HeadOutcome::ReadBody { head_len, length })
        }
        ("DELETE", Target::Session(session)) => {
            authorise(headers, token)?;
            Ok(HeadOutcome::Done(Request::Delete { session }))
        }
        ("PATCH" | "DELETE" | "GET" | "PUT", _) | ("POST", Target::Session(_)) => {
            Err(Refusal::MethodNotAllowed)
        }
        _ => Err(Refusal::BadRequest),
    }
}

/// The resource a path names.
enum Target {
    Endpoint,
    Session(String),
}

impl Target {
    fn of(path: &str) -> Result<Self, Refusal> {
        if path == WHIP_PATH {
            return Ok(Self::Endpoint);
        }
        let id = path
            .strip_prefix(WHIP_PATH)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()))
            .ok_or(Refusal::NotFound)?;
        Ok(Self::Session(id.to_owned()))
    }
}

fn header<'h>(headers: &'h [httparse::Header<'_>], name: &str) -> Option<&'h [u8]> {
    headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(name))
        .map(|h| h.value)
}

fn authorise(headers: &[httparse::Header<'_>], token: &WhipToken) -> Result<(), Refusal> {
    let presented = header(headers, "authorization")
        .and_then(|value| value.strip_prefix(b"Bearer "))
        .ok_or(Refusal::Unauthorized)?;
    if bool::from(presented.ct_eq(token.expose().as_bytes())) {
        Ok(())
    } else {
        Err(Refusal::Unauthorized)
    }
}

fn content_type_is_sdp(headers: &[httparse::Header<'_>]) -> bool {
    header(headers, "content-type").is_some_and(|value| {
        let media = value.split(|&b| b == b';').next().unwrap_or_default();
        media.trim_ascii().eq_ignore_ascii_case(b"application/sdp")
    })
}

fn content_length(headers: &[httparse::Header<'_>]) -> Result<usize, Refusal> {
    let raw = header(headers, "content-length").ok_or(Refusal::LengthRequired)?;
    let length: usize = std::str::from_utf8(raw)
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .ok_or(Refusal::BadRequest)?;
    if length > MAX_BODY_BYTES {
        return Err(Refusal::BodyTooLarge);
    }
    Ok(length)
}

/// What the session side answers an offer with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub sdp: String,
    pub session: String,
}

/// Why the session side refused an offer, in words for the response body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfferRefusal {
    /// `409`: a session is already live.
    Busy,
    /// `406`: the offer carries nothing this endpoint accepts.
    NotAcceptable { reason: String },
    /// `500`: the session could not be set up.
    Failed { reason: String },
}

/// The session side of the endpoint.
pub trait WhipSessions: Send + Sync {
    /// Answer an offer and start a session.
    ///
    /// # Errors
    /// [`OfferRefusal`] when the offer is refused or no session can start.
    fn offer(&self, sdp: &str) -> Result<Answer, OfferRefusal>;

    /// End the session `id`. `false` when there is no such session.
    fn delete(&self, id: &str) -> bool;
}

/// Bind the loopback endpoint on `port`, IPv4 and IPv6.
///
/// # Errors
/// The bind error when the port is in use or not allowed; IPv6 loopback missing is not an
/// error (some hosts have none), IPv4 is required.
pub async fn bind(port: u16) -> std::io::Result<Vec<TcpListener>> {
    let v4 = TcpListener::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)).await?;
    let mut listeners = vec![v4];
    match TcpListener::bind(SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port)).await {
        Ok(v6) => listeners.push(v6),
        Err(error) => tracing::debug!(%error, "no IPv6 loopback for the WHIP endpoint"),
    }
    Ok(listeners)
}

/// Accept connections on `listener` until the task is dropped, answering each with
/// [`serve_connection`].
pub async fn serve(listener: TcpListener, token: Arc<WhipToken>, sessions: Arc<dyn WhipSessions>) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                tracing::warn!(%error, "WHIP endpoint accept failed");
                continue;
            }
        };
        if !peer.ip().is_loopback() {
            // Bound to loopback, so this cannot happen; refuse rather than trust that.
            tracing::warn!(%peer, "WHIP connection from off this machine refused");
            continue;
        }
        let token = Arc::clone(&token);
        let sessions = Arc::clone(&sessions);
        tokio::spawn(async move {
            if let Err(error) = serve_connection(stream, &token, &*sessions).await {
                tracing::debug!(%error, "WHIP connection ended early");
            }
        });
    }
}

/// Read one request from `stream`, answer it, close.
///
/// # Errors
/// An I/O error or the read timeout; the client then gets no answer.
pub async fn serve_connection(
    mut stream: TcpStream,
    token: &WhipToken,
    sessions: &dyn WhipSessions,
) -> std::io::Result<()> {
    let response = match tokio::time::timeout(READ_TIMEOUT, read_request(&mut stream, token)).await
    {
        Ok(Ok(Ok(request))) => respond(request, sessions),
        Ok(Ok(Err(refusal))) => {
            tracing::info!(status = refusal.status(), reason = %refusal, "WHIP request refused");
            Response::refusal(refusal)
        }
        Ok(Err(error)) => return Err(error),
        Err(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "WHIP request too slow",
            ));
        }
    };
    stream.write_all(&response.to_bytes()).await?;
    stream.shutdown().await
}

async fn read_request(
    stream: &mut TcpStream,
    token: &WhipToken,
) -> std::io::Result<Result<Request, Refusal>> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 2048];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            return Ok(Err(Refusal::BadRequest));
        }
        buf.extend_from_slice(chunk.get(..read).unwrap_or_default());
        match route(&buf, token) {
            Ok(HeadOutcome::Partial) => {}
            Ok(HeadOutcome::Done(request)) => return Ok(Ok(request)),
            Ok(HeadOutcome::ReadBody { head_len, length }) => {
                return read_body(stream, buf, head_len, length).await;
            }
            Err(refusal) => return Ok(Err(refusal)),
        }
    }
}

async fn read_body(
    stream: &mut TcpStream,
    mut buf: Vec<u8>,
    head_len: usize,
    length: usize,
) -> std::io::Result<Result<Request, Refusal>> {
    let mut body = buf.split_off(head_len.min(buf.len()));
    if body.len() > length {
        return Ok(Err(Refusal::BadRequest));
    }
    let mut rest = vec![0_u8; length.saturating_sub(body.len())];
    stream.read_exact(&mut rest).await?;
    body.extend_from_slice(&rest);
    Ok(String::from_utf8(body)
        .map(|sdp| Request::Offer { sdp })
        .map_err(|_| Refusal::BadRequest))
}

fn respond(request: Request, sessions: &dyn WhipSessions) -> Response {
    match request {
        Request::Options => Response::new(204, "No Content")
            .header("Accept-Post", "application/sdp")
            .header("Allow", "OPTIONS, POST, DELETE"),
        Request::Offer { sdp } => match sessions.offer(&sdp) {
            Ok(answer) => Response::new(201, "Created")
                .header("Content-Type", "application/sdp")
                .header("Location", &format!("{WHIP_PATH}/{}", answer.session))
                .header("ETag", &format!("\"{}\"", answer.session))
                .body(answer.sdp),
            Err(OfferRefusal::Busy) => Response::new(409, "Conflict"),
            Err(OfferRefusal::NotAcceptable { reason }) => {
                Response::new(406, "Not Acceptable").body(reason)
            }
            Err(OfferRefusal::Failed { reason }) => {
                Response::new(500, "Internal Server Error").body(reason)
            }
        },
        Request::Delete { session } => {
            if sessions.delete(&session) {
                Response::new(200, "OK")
            } else {
                Response::refusal(Refusal::NotFound)
            }
        }
    }
}

/// An HTTP/1.1 response; always `Connection: close`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    reason: &'static str,
    headers: Vec<(&'static str, String)>,
    pub body: String,
}

impl Response {
    const fn new(status: u16, reason: &'static str) -> Self {
        Self {
            status,
            reason,
            headers: Vec::new(),
            body: String::new(),
        }
    }

    fn refusal(refusal: Refusal) -> Self {
        let response = Self::new(refusal.status(), "Refused").body(refusal.to_string());
        if refusal == Refusal::Unauthorized {
            response.header("WWW-Authenticate", "Bearer")
        } else {
            response
        }
    }

    fn header(mut self, name: &'static str, value: &str) -> Self {
        self.headers.push((name, value.to_owned()));
        self
    }

    fn body(mut self, body: String) -> Self {
        self.body = body;
        self
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = format!("HTTP/1.1 {} {}\r\n", self.status, self.reason);
        for (name, value) in &self.headers {
            out.push_str(name);
            out.push_str(": ");
            out.push_str(value);
            out.push_str("\r\n");
        }
        out.push_str("Content-Length: ");
        out.push_str(&self.body.len().to_string());
        out.push_str("\r\nConnection: close\r\n\r\n");
        out.push_str(&self.body);
        out.into_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::{HeadOutcome, MAX_BODY_BYTES, MAX_HEAD_BYTES, Refusal, Request, route};
    use crate::whip::token::WhipToken;

    fn token() -> WhipToken {
        WhipToken::from_secret("s3cret".to_owned())
    }

    fn post(auth: &str, content_type: &str, length: &str) -> Vec<u8> {
        format!("POST /whip HTTP/1.1\r\nHost: 127.0.0.1\r\n{auth}{content_type}{length}\r\n")
            .into_bytes()
    }

    /// An offer with the right token and headers asks for its body to be read.
    #[test]
    fn an_authorised_offer_asks_for_its_body() {
        let head = post(
            "Authorization: Bearer s3cret\r\n",
            "Content-Type: application/sdp\r\n",
            "Content-Length: 120\r\n",
        );
        assert_eq!(
            route(&head, &token()),
            Ok(HeadOutcome::ReadBody {
                head_len: head.len(),
                length: 120
            })
        );
    }

    /// No token, a wrong one, or another scheme: 401 before anything else is looked at, so
    /// a stranger cannot even learn which headers are missing.
    #[test]
    fn a_missing_or_wrong_token_is_refused_first() {
        for auth in [
            "",
            "Authorization: Bearer nope\r\n",
            "Authorization: Basic s3cret\r\n",
        ] {
            let head = post(auth, "", "");
            assert_eq!(
                route(&head, &token()),
                Err(Refusal::Unauthorized),
                "{auth:?}"
            );
        }
    }

    #[test]
    fn an_offer_that_is_not_sdp_is_refused() {
        let head = post(
            "Authorization: Bearer s3cret\r\n",
            "Content-Type: text/plain\r\n",
            "Content-Length: 1\r\n",
        );
        assert_eq!(route(&head, &token()), Err(Refusal::UnsupportedType));
    }

    #[test]
    fn content_type_parameters_are_allowed() {
        let head = post(
            "Authorization: Bearer s3cret\r\n",
            "Content-Type: application/SDP; charset=utf-8\r\n",
            "Content-Length: 1\r\n",
        );
        assert!(matches!(
            route(&head, &token()),
            Ok(HeadOutcome::ReadBody { .. })
        ));
    }

    #[test]
    fn an_offer_without_a_length_is_refused() {
        let head = post(
            "Authorization: Bearer s3cret\r\n",
            "Content-Type: application/sdp\r\n",
            "",
        );
        assert_eq!(route(&head, &token()), Err(Refusal::LengthRequired));
    }

    #[test]
    fn an_offer_too_large_is_refused_before_reading_it() {
        let length = format!("Content-Length: {}\r\n", MAX_BODY_BYTES + 1);
        let head = post(
            "Authorization: Bearer s3cret\r\n",
            "Content-Type: application/sdp\r\n",
            &length,
        );
        assert_eq!(route(&head, &token()), Err(Refusal::BodyTooLarge));
    }

    #[test]
    fn a_head_that_never_ends_is_refused() {
        let mut head = b"POST /whip HTTP/1.1\r\nX-Pad: ".to_vec();
        head.resize(MAX_HEAD_BYTES, b'a');
        assert_eq!(route(&head, &token()), Err(Refusal::HeadTooLarge));
    }

    #[test]
    fn too_many_headers_are_refused() {
        let mut head = b"POST /whip HTTP/1.1\r\n".to_vec();
        for n in 0..40 {
            head.extend_from_slice(format!("X-{n}: 1\r\n").as_bytes());
        }
        head.extend_from_slice(b"\r\n");
        assert_eq!(route(&head, &token()), Err(Refusal::HeadTooLarge));
    }

    #[test]
    fn an_incomplete_head_asks_for_more() {
        assert_eq!(
            route(b"POST /whip HTTP/1.1\r\nHost:", &token()),
            Ok(HeadOutcome::Partial)
        );
    }

    #[test]
    fn delete_ends_a_named_session_with_the_token() {
        let head = b"DELETE /whip/abc123 HTTP/1.1\r\nAuthorization: Bearer s3cret\r\n\r\n";
        assert_eq!(
            route(head, &token()),
            Ok(HeadOutcome::Done(Request::Delete {
                session: "abc123".to_owned()
            }))
        );
        let unauthorised = b"DELETE /whip/abc123 HTTP/1.1\r\n\r\n";
        assert_eq!(route(unauthorised, &token()), Err(Refusal::Unauthorized));
    }

    /// Trickle ICE is not needed on loopback; RFC 9725 lets the server refuse it.
    #[test]
    fn patch_is_not_allowed() {
        let head = b"PATCH /whip/abc HTTP/1.1\r\nAuthorization: Bearer s3cret\r\n\r\n";
        assert_eq!(route(head, &token()), Err(Refusal::MethodNotAllowed));
    }

    #[test]
    fn options_needs_no_token() {
        assert_eq!(
            route(b"OPTIONS /whip HTTP/1.1\r\n\r\n", &token()),
            Ok(HeadOutcome::Done(Request::Options))
        );
    }

    #[test]
    fn other_paths_are_not_found() {
        for path in ["/", "/whip/", "/whip/../etc", "/whipx", "/whip/a/b"] {
            let head = format!("POST {path} HTTP/1.1\r\n\r\n");
            assert_eq!(
                route(head.as_bytes(), &token()),
                Err(Refusal::NotFound),
                "{path}"
            );
        }
    }
}
