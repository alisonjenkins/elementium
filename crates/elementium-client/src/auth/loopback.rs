//! A one-shot HTTP listener on 127.0.0.1 that receives the OAuth redirect (RFC 8252, section 7.3).

use std::net::Ipv4Addr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use url::Url;

const CALLBACK_PATH: &str = "/callback";

/// A browser that opens a connection and says nothing must not hold the listener up for long.
const REQUEST_LINE_TIMEOUT: Duration = Duration::from_secs(5);

/// The request line of a browser's GET is far shorter than this; anything longer is not one.
const REQUEST_LINE_LIMIT: usize = 8192;

const DONE_PAGE: &str = "<!doctype html><meta charset=\"utf-8\"><title>Signed in</title>\
<p>You are signed in. You can close this window and return to the app.</p>";

pub(crate) struct Loopback {
    listener: TcpListener,
    redirect_uri: Url,
}

impl Loopback {
    /// Listen on an OS-chosen port of the IPv4 loopback interface only.
    pub(crate) async fn bind() -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let port = listener.local_addr()?.port();
        let redirect_uri = Url::parse(&format!("http://127.0.0.1:{port}{CALLBACK_PATH}"))
            .map_err(std::io::Error::other)?;
        Ok(Self {
            listener,
            redirect_uri,
        })
    }

    /// The URI to register and to send as `redirect_uri`.
    pub(crate) fn redirect_uri(&self) -> Url {
        self.redirect_uri.clone()
    }

    /// Wait for the redirect that carries `expected_state` and return the URL requested.
    ///
    /// Other requests (a favicon, a stray page, a wrong state) get a 404 and are ignored, so
    /// they can neither end the wait nor complete the sign-in.
    pub(crate) async fn accept_redirect(self, expected_state: &str) -> std::io::Result<Url> {
        let (sender, mut receiver) = mpsc::channel::<Url>(1);
        let mut handlers = JoinSet::new();
        loop {
            tokio::select! {
                accepted = self.listener.accept() => {
                    let (stream, _) = accepted?;
                    handlers.spawn(handle(
                        stream,
                        self.redirect_uri.clone(),
                        expected_state.to_owned(),
                        sender.clone(),
                    ));
                }
                Some(url) = receiver.recv() => return Ok(url),
            }
        }
    }
}

async fn handle(mut stream: TcpStream, base: Url, expected_state: String, sender: mpsc::Sender<Url>) {
    let Ok(Some(target)) = tokio::time::timeout(REQUEST_LINE_TIMEOUT, read_target(&mut stream))
        .await
        .unwrap_or(Ok(None))
    else {
        return;
    };
    let redirect = base.join(&target).ok().filter(|url| {
        url.path() == CALLBACK_PATH
            && url
                .query_pairs()
                .any(|(key, value)| key == "state" && value == expected_state)
    });
    let (status, body) = if redirect.is_some() {
        ("200 OK", DONE_PAGE)
    } else {
        ("404 Not Found", "")
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let written = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
    if let (Some(url), Ok(())) = (redirect, written) {
        let _ = sender.send(url).await;
    }
}

/// The target of a `GET` request line, or `None` for anything else.
async fn read_target(stream: &mut TcpStream) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut chunk = [0_u8; 1024];
    while line.len() < REQUEST_LINE_LIMIT {
        let read = stream.read(&mut chunk).await?;
        let Some(bytes) = chunk.get(..read).filter(|bytes| !bytes.is_empty()) else {
            return Ok(None);
        };
        line.extend_from_slice(bytes);
        if let Some(end) = line.windows(2).position(|pair| pair == b"\r\n") {
            let text = String::from_utf8_lossy(line.get(..end).unwrap_or_default());
            let mut parts = text.split_whitespace();
            return Ok(match (parts.next(), parts.next()) {
                (Some("GET"), Some(target)) => Some(target.to_owned()),
                _ => None,
            });
        }
    }
    Ok(None)
}
