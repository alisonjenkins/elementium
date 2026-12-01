//! The Linux [`EncodedShareProvider`] for OBS: arms the WHIP endpoint on the chosen port.
//!
//! It is opened on standby for the whole call (see [`crate::call::stream_share`]), and the
//! endpoint closes when the stream ends or the call does.

use std::io::ErrorKind;
use std::sync::Arc;

use elementium_platform::BoxFuture;
use elementium_platform::encoded_share::{
    EncodedShareOpenError, EncodedShareProvider, EncodedShareSource,
};
use elementium_webrtc::whip::session::SessionConfig;
use elementium_webrtc::whip::{WhipIngest, WhipToken};

use super::ObsWhipShared;

/// Opens OBS's WHIP endpoint with what the user chose in settings at the moment of asking.
#[derive(Debug, Clone)]
pub struct WhipShareProvider {
    config: ObsWhipShared,
    session: SessionConfig,
}

impl WhipShareProvider {
    #[must_use]
    pub fn new(config: ObsWhipShared) -> Self {
        Self {
            config,
            session: SessionConfig::default(),
        }
    }

    /// Run sessions with `session` instead of the defaults (tests shorten the timeouts).
    #[must_use]
    pub const fn with_session_config(mut self, session: SessionConfig) -> Self {
        self.session = session;
        self
    }
}

impl EncodedShareProvider for WhipShareProvider {
    fn name(&self) -> &'static str {
        "OBS"
    }

    fn open(&self) -> BoxFuture<'_, Result<Arc<dyn EncodedShareSource>, EncodedShareOpenError>> {
        let config = self.config.get();
        let session = self.session;
        Box::pin(async move {
            if !config.enabled {
                return Err(EncodedShareOpenError::Disabled);
            }
            let Some(key) = config.key else {
                return Err(EncodedShareOpenError::NotSetUp);
            };
            let token = WhipToken::from_secret(key.expose().to_owned());
            let port = config.port;
            match WhipIngest::arm_with(port, token, session).await {
                Ok(ingest) => {
                    tracing::info!(port, "listening for OBS");
                    let source: Arc<dyn EncodedShareSource> = Arc::new(ingest);
                    Ok(source)
                }
                Err(error) if is_port_problem(error.kind()) => {
                    Err(EncodedShareOpenError::PortUnavailable {
                        port,
                        source: Box::new(error),
                    })
                }
                Err(error) => Err(EncodedShareOpenError::Platform(Box::new(error))),
            }
        })
    }
}

/// A bind failure the user fixes by choosing another port.
const fn is_port_problem(kind: ErrorKind) -> bool {
    matches!(
        kind,
        ErrorKind::AddrInUse | ErrorKind::PermissionDenied | ErrorKind::AddrNotAvailable
    )
}

#[cfg(test)]
mod tests {
    use std::net::{Ipv4Addr, TcpListener, TcpStream};

    use elementium_platform::encoded_share::{EncodedShareOpenError, EncodedShareProvider as _};

    use super::WhipShareProvider;
    use crate::obs::{ObsWhipConfig, ObsWhipShared, StreamKey};

    fn free_port() -> u16 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|l| l.local_addr())
            .map_or(0, |a| a.port())
    }

    fn provider(enabled: bool, port: u16, key: Option<&str>) -> WhipShareProvider {
        let shared = ObsWhipShared::default();
        shared.set(ObsWhipConfig {
            enabled,
            port,
            key: key.map(|k| StreamKey::from_secret(k.to_owned())),
        });
        WhipShareProvider::new(shared)
    }

    fn listening(port: u16) -> bool {
        TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok()
    }

    #[tokio::test]
    async fn turned_off_opens_nothing() {
        let port = free_port();
        let opened = provider(false, port, Some("key")).open().await;
        assert!(matches!(opened, Err(EncodedShareOpenError::Disabled)));
        assert!(!listening(port));
    }

    #[tokio::test]
    async fn without_a_key_it_asks_for_setup() {
        let port = free_port();
        let opened = provider(true, port, None).open().await;
        assert!(matches!(opened, Err(EncodedShareOpenError::NotSetUp)));
        assert!(!listening(port));
    }

    #[tokio::test]
    async fn a_taken_port_names_the_port() {
        let taken = TcpListener::bind((Ipv4Addr::LOCALHOST, 0));
        assert!(taken.is_ok());
        let Ok(taken) = taken else { return };
        let port = taken.local_addr().map_or(0, |a| a.port());
        let opened = provider(true, port, Some("key")).open().await;
        assert!(
            matches!(opened, Err(EncodedShareOpenError::PortUnavailable { port: p, .. }) if p == port),
            "{:?}",
            opened.err()
        );
    }

    #[tokio::test]
    async fn opening_listens_until_the_source_stops() {
        let port = free_port();
        let opened = provider(true, port, Some("key")).open().await;
        assert!(opened.is_ok(), "{:?}", opened.err());
        let Ok(source) = opened else { return };
        assert!(listening(port));
        assert_eq!(source.size(), None, "no picture before OBS connects");
        source.stop().await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(!listening(port));
    }

    /// Settings changed after the provider was made apply to the next open.
    #[tokio::test]
    async fn the_config_is_read_at_each_open() {
        let shared = ObsWhipShared::default();
        let provider = WhipShareProvider::new(shared.clone());
        shared.set(ObsWhipConfig {
            enabled: false,
            ..ObsWhipConfig::default()
        });
        assert!(matches!(
            provider.open().await,
            Err(EncodedShareOpenError::Disabled)
        ));
    }
}
