//! Window owner lookup over niri's IPC socket.
//!
//! niri lists each screencast with the `PipeWire` node it feeds and the window it captures. That
//! window's pid and app id say which process owns the share. Every request uses its own
//! connection, because niri's IPC answers one request per line.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use elementium_platform::screen::ShareSource;
use elementium_platform::{WindowOwner, WindowOwnerResolver};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tracing::debug;

/// The environment variable niri sets to its IPC socket path.
const SOCKET_ENV: &str = "NIRI_SOCKET";
/// Bounds each socket read and write, so a wedged compositor cannot hang share start.
const IO_TIMEOUT: Duration = Duration::from_secs(1);
/// Lookups per share. The `PipeWire` node id is still null while a cast starts, so one lookup
/// can miss a cast that appears a moment later.
const CAST_ATTEMPTS: u32 = 5;
/// Pause between lookups. Four pauses make ~400 ms, within the ~500 ms start budget.
const CAST_RETRY_PAUSE: Duration = Duration::from_millis(100);

/// Owner lookup against a running niri. Built from `NIRI_SOCKET` by [`Self::from_env`].
#[derive(Debug, Clone)]
// The name carries the compositor on purpose: callers select the backend by it.
#[allow(clippy::module_name_repetitions)]
pub struct NiriWindowOwner {
    socket: PathBuf,
}

impl NiriWindowOwner {
    /// Returns a resolver when `NIRI_SOCKET` is set, and `None` otherwise.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        std::env::var_os(SOCKET_ENV).map(|socket| Self {
            socket: PathBuf::from(socket),
        })
    }

    fn lookup(&self, node: u32) -> Result<Resolution, NiriError> {
        let casts = parse_casts(&send_request(&self.socket, "Casts")?)?;
        let windows = parse_windows(&send_request(&self.socket, "Windows")?)?;
        Ok(resolve(&casts, &windows, node))
    }
}

impl WindowOwnerResolver for NiriWindowOwner {
    fn owner_of(&self, source: &ShareSource) -> Option<WindowOwner> {
        let ShareSource::Window { id, .. } = source else {
            return None;
        };
        let node = match id.parse::<u32>() {
            Ok(node) => node,
            Err(error) => {
                debug!(id = %id, error = %error, "niri owner: share id is not a PipeWire node id");
                return None;
            }
        };
        for attempt in 0..CAST_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(CAST_RETRY_PAUSE);
            }
            match self.lookup(node) {
                Ok(Resolution::Owner(owner)) => return Some(owner),
                Ok(Resolution::NoCastYet) => {}
                Ok(Resolution::Unknown) => {
                    debug!(
                        node,
                        "niri owner: cast or window does not identify one owner"
                    );
                    return None;
                }
                Err(error) => {
                    debug!(node, error = %error, "niri owner lookup failed");
                    return None;
                }
            }
        }
        debug!(
            node,
            attempts = CAST_ATTEMPTS,
            "niri owner: no cast for the node yet"
        );
        None
    }
}

/// Why a niri IPC step failed. Each variant names the step that failed.
#[derive(Debug, thiserror::Error)]
enum NiriError {
    #[error("connect to niri socket {path}: {source}")]
    Connect {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("set timeouts for the {request} request: {source}")]
    Configure {
        request: &'static str,
        source: std::io::Error,
    },
    #[error("write the {request} request: {source}")]
    Write {
        request: &'static str,
        source: std::io::Error,
    },
    #[error("read the {request} reply: {source}")]
    Read {
        request: &'static str,
        source: std::io::Error,
    },
    #[error("niri closed the socket before answering {request}")]
    NoReply { request: &'static str },
    #[error("parse the {request} reply: {source}")]
    Parse {
        request: &'static str,
        source: serde_json::Error,
    },
    #[error("niri refused {request}: {message}")]
    Remote {
        request: &'static str,
        message: String,
    },
}

/// One screencast, as niri lists it. Only the fields the owner lookup reads.
#[derive(Debug, Deserialize)]
struct Cast {
    /// `None` while the cast is starting.
    pw_node_id: Option<u32>,
    /// Kept as raw JSON: a `{"Window":{"id":N}}` target is the only kind this lookup uses, and
    /// the other target kinds must not fail the whole list.
    target: serde_json::Value,
}

/// One window, as niri lists it. Only the fields the owner lookup reads.
#[derive(Debug, Deserialize)]
struct Window {
    id: u64,
    pid: Option<i32>,
    app_id: Option<String>,
    title: Option<String>,
}

/// niri's reply envelope: `{"Ok": ...}` or `{"Err": "message"}`.
#[derive(Debug, Deserialize)]
enum Reply<T> {
    Ok(T),
    Err(String),
}

#[derive(Debug, Deserialize)]
struct CastsOk {
    #[serde(rename = "Casts")]
    casts: Vec<Cast>,
}

#[derive(Debug, Deserialize)]
struct WindowsOk {
    #[serde(rename = "Windows")]
    windows: Vec<Window>,
}

/// What the casts and windows say about one node.
#[derive(Debug, PartialEq, Eq)]
enum Resolution {
    Owner(WindowOwner),
    /// No cast has this node id yet. The caller may retry.
    NoCastYet,
    /// A cast or window exists, but it does not name exactly one owner. Do not retry.
    Unknown,
}

/// Sends one request on a fresh connection and returns the one-line reply.
fn send_request(socket: &Path, request: &'static str) -> Result<String, NiriError> {
    let stream = UnixStream::connect(socket).map_err(|source| NiriError::Connect {
        path: socket.to_path_buf(),
        source,
    })?;
    stream
        .set_read_timeout(Some(IO_TIMEOUT))
        .and_then(|()| stream.set_write_timeout(Some(IO_TIMEOUT)))
        .map_err(|source| NiriError::Configure { request, source })?;
    let mut writer = &stream;
    writer
        .write_all(format!("\"{request}\"\n").as_bytes())
        .map_err(|source| NiriError::Write { request, source })?;
    let mut line = String::new();
    let read = BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|source| NiriError::Read { request, source })?;
    if read == 0 {
        return Err(NiriError::NoReply { request });
    }
    Ok(line)
}

fn parse_reply<T: DeserializeOwned>(request: &'static str, line: &str) -> Result<T, NiriError> {
    let reply = serde_json::from_str::<Reply<T>>(line)
        .map_err(|source| NiriError::Parse { request, source })?;
    match reply {
        Reply::Ok(body) => Ok(body),
        Reply::Err(message) => Err(NiriError::Remote { request, message }),
    }
}

fn parse_casts(line: &str) -> Result<Vec<Cast>, NiriError> {
    parse_reply::<CastsOk>("Casts", line).map(|body| body.casts)
}

fn parse_windows(line: &str) -> Result<Vec<Window>, NiriError> {
    parse_reply::<WindowsOk>("Windows", line).map(|body| body.windows)
}

/// The window id a cast captures, or `None` for an output or nothing target.
fn captured_window(target: &serde_json::Value) -> Option<u64> {
    target.get("Window")?.get("id")?.as_u64()
}

/// Works out the owner of the window behind `PipeWire` `node`, from niri's casts and windows.
fn resolve(casts: &[Cast], windows: &[Window], node: u32) -> Resolution {
    let Some(cast) = casts.iter().find(|cast| cast.pw_node_id == Some(node)) else {
        return Resolution::NoCastYet;
    };
    let Some(window_id) = captured_window(&cast.target) else {
        return Resolution::Unknown;
    };
    let Some(target) = windows.iter().find(|window| window.id == window_id) else {
        return Resolution::Unknown;
    };
    let Some(pid) = target
        .pid
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid > 0)
    else {
        return Resolution::Unknown;
    };
    // X11 apps under a bridge (xwayland-satellite) all report the bridge's pid. If another
    // window with this pid belongs to a different app, the pid names no single owner.
    let shared_with_other_app = windows.iter().any(|window| {
        window.id != target.id && window.pid == target.pid && window.app_id != target.app_id
    });
    if shared_with_other_app {
        return Resolution::Unknown;
    }
    Resolution::Owner(WindowOwner {
        pid,
        app_id: target.app_id.clone(),
        title: target.title.clone(),
    })
}

#[cfg(test)]
// Test fixtures panic on bad setup by design, and the fixed JSON indexes are known-good.
#[allow(clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::{UnixListener, UnixStream};

    use super::*;

    // Replies are one line each, as niri sends them.
    const CASTS_REPLY: &str = r#"{"Ok":{"Casts":[{"stream_id":1,"session_id":1,"kind":"PipeWire","target":{"Window":{"id":7}},"is_dynamic_target":true,"is_active":true,"pid":null,"pw_node_id":4001},{"stream_id":2,"session_id":2,"kind":"PipeWire","target":{"Output":{"name":"Example-1"}},"is_dynamic_target":false,"is_active":true,"pid":null,"pw_node_id":4002},{"stream_id":3,"session_id":3,"kind":"PipeWire","target":{"Nothing":{}},"is_dynamic_target":false,"is_active":false,"pid":null,"pw_node_id":null},{"stream_id":4,"session_id":4,"kind":"PipeWire","target":{"Window":{"id":9}},"is_dynamic_target":false,"is_active":true,"pid":null,"pw_node_id":null}]}}"#;

    const WINDOWS_REPLY: &str = r#"{"Ok":{"Windows":[{"id":7,"title":"Example page","app_id":"org.example.Browser","pid":4242,"is_focused":true,"layout":{"pos_in_scrolling_layout":[1,1]}},{"id":8,"title":"Second page","app_id":"org.example.Browser","pid":4242,"is_focused":false},{"id":9,"title":null,"app_id":null,"pid":null}]}}"#;

    /// Same pid as window 7, but a different app: the bridge case.
    const BRIDGED_WINDOWS_REPLY: &str = r#"{"Ok":{"Windows":[{"id":7,"title":"Example page","app_id":"org.example.Browser","pid":4242},{"id":10,"title":"Example chat","app_id":"org.example.Chat","pid":4242}]}}"#;

    fn casts() -> Vec<Cast> {
        parse_casts(CASTS_REPLY).expect("casts fixture parses")
    }

    fn windows() -> Vec<Window> {
        parse_windows(WINDOWS_REPLY).expect("windows fixture parses")
    }

    fn owner(pid: u32, app_id: &str, title: &str) -> Resolution {
        Resolution::Owner(WindowOwner {
            pid,
            app_id: Some(app_id.to_owned()),
            title: Some(title.to_owned()),
        })
    }

    #[test]
    fn a_share_matches_its_cast_by_node_id() {
        let got = resolve(&casts(), &windows(), 4001);
        assert_eq!(got, owner(4242, "org.example.Browser", "Example page"));
    }

    #[test]
    fn two_windows_of_one_app_still_name_one_owner() {
        // Window 8 shares pid 4242 and app id with window 7, so the owner is certain.
        let got = resolve(&casts(), &windows(), 4001);
        assert!(matches!(got, Resolution::Owner(ref o) if o.pid == 4242));
    }

    #[test]
    fn a_cast_still_starting_is_not_yet_resolved() {
        // Node 4003 is in no cast. Cast 4 has a window but a null node, so it must not match.
        let got = resolve(&casts(), &windows(), 4003);
        assert_eq!(got, Resolution::NoCastYet);
    }

    #[test]
    fn an_output_cast_has_no_window_owner() {
        let got = resolve(&casts(), &windows(), 4002);
        assert_eq!(got, Resolution::Unknown);
    }

    #[test]
    fn a_pid_shared_with_another_app_is_unknown() {
        let bridged = parse_windows(BRIDGED_WINDOWS_REPLY).expect("bridged fixture parses");
        let got = resolve(&casts(), &bridged, 4001);
        assert_eq!(got, Resolution::Unknown);
    }

    #[test]
    fn a_window_without_a_pid_is_unknown() {
        let no_pid = [Window {
            id: 7,
            pid: None,
            app_id: Some("org.example.Browser".to_owned()),
            title: None,
        }];
        assert_eq!(resolve(&casts(), &no_pid, 4001), Resolution::Unknown);
    }

    #[test]
    fn a_non_positive_pid_is_unknown() {
        let zero = [Window {
            id: 7,
            pid: Some(0),
            app_id: None,
            title: None,
        }];
        assert_eq!(resolve(&casts(), &zero, 4001), Resolution::Unknown);
        let negative = [Window {
            id: 7,
            pid: Some(-1),
            app_id: None,
            title: None,
        }];
        assert_eq!(resolve(&casts(), &negative, 4001), Resolution::Unknown);
    }

    #[test]
    fn a_niri_error_reply_is_an_error() {
        let got = parse_casts(r#"{"Err":"Example refusal"}"#);
        assert!(matches!(
            got,
            Err(NiriError::Remote {
                request: "Casts",
                ..
            })
        ));
    }

    #[test]
    fn a_reply_that_is_not_json_is_a_parse_error() {
        let got = parse_windows("not json");
        assert!(matches!(
            got,
            Err(NiriError::Parse {
                request: "Windows",
                ..
            })
        ));
    }

    #[test]
    fn a_monitor_share_is_never_resolved() {
        let resolver = NiriWindowOwner {
            socket: PathBuf::from("/nonexistent/example-niri.sock"),
        };
        let source = ShareSource::Monitor {
            id: "0".to_owned(),
            name: "Example output".to_owned(),
        };
        assert_eq!(resolver.owner_of(&source), None);
    }

    #[test]
    fn a_missing_socket_gives_none_without_retrying() {
        let resolver = NiriWindowOwner {
            socket: PathBuf::from("/nonexistent/example-niri.sock"),
        };
        let source = ShareSource::Window {
            id: "4001".to_owned(),
            title: "Example page".to_owned(),
        };
        assert_eq!(resolver.owner_of(&source), None);
    }

    #[test]
    fn owner_of_reads_both_replies_from_a_socket() {
        let dir =
            std::env::temp_dir().join(format!("elementium-niri-test-{}-owner", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create test socket directory");
        let socket = dir.join("niri.sock");
        let listener = UnixListener::bind(&socket).expect("bind fake niri socket");

        // A fake niri: answers the Casts request, then the Windows request.
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (stream, _) = listener.accept().expect("accept client");
                let mut request = String::new();
                BufReader::new(&stream)
                    .read_line(&mut request)
                    .expect("read request");
                let reply = if request.contains("Casts") {
                    CASTS_REPLY
                } else {
                    WINDOWS_REPLY
                };
                let mut writer = &stream;
                writer
                    .write_all(format!("{reply}\n").as_bytes())
                    .expect("write reply");
            }
        });

        let resolver = NiriWindowOwner {
            socket: socket.clone(),
        };
        let source = ShareSource::Window {
            id: "4001".to_owned(),
            title: "Example page".to_owned(),
        };
        let got = resolver.owner_of(&source);
        // If the client stopped after one request, the fake niri still waits on its second
        // accept. This connection releases it, so a failure reports instead of hanging.
        let _ = UnixStream::connect(&socket);
        server.join().expect("fake niri thread finishes");
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            got,
            Some(WindowOwner {
                pid: 4242,
                app_id: Some("org.example.Browser".to_owned()),
                title: Some("Example page".to_owned()),
            })
        );
    }
}
