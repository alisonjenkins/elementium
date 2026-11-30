//! The stream key OBS presents as its bearer token, kept in the platform's secret store.
//!
//! Made on first use from the OS random source, so the user never has to invent one, and
//! made again on request. It never reaches the log: [`super::StreamKey`] redacts itself.

use std::fmt::Write as _;

use elementium_platform::secret::{SecretGetError, SecretStore, SecretValue};
use elementium_platform::{BoxError, BoxFuture};

use super::StreamKey;

/// The key's name in the secret store. Never changed once released, or the key is lost.
const SECRET: &str = "obs_whip_stream_key";

/// Random bytes in a key: 256 bits, shown as 64 hex digits.
const KEY_BYTES: usize = 32;

/// The stream key could not be read, made or kept.
#[derive(Debug, thiserror::Error)]
pub enum StreamKeyError {
    #[error("the system gave no random bytes for a stream key")]
    Random(#[source] getrandom::Error),
    #[error("the secret store could not keep the stream key")]
    Store(#[source] BoxError),
}

/// Where the stream key is kept.
pub trait StreamKeyStore: Send + Sync {
    /// The key kept, `None` when none has been made.
    ///
    /// # Errors
    /// [`StreamKeyError::Store`] when the store cannot be read.
    fn load(&self) -> BoxFuture<'_, Result<Option<StreamKey>, StreamKeyError>>;

    /// Keep `key`, replacing any other.
    ///
    /// # Errors
    /// [`StreamKeyError::Store`] when the store refuses.
    fn save(&self, key: StreamKey) -> BoxFuture<'_, Result<(), StreamKeyError>>;
}

/// A fresh random key.
///
/// # Errors
/// [`StreamKeyError::Random`] when the OS has no random source.
pub fn generate() -> Result<StreamKey, StreamKeyError> {
    let mut bytes = [0_u8; KEY_BYTES];
    getrandom::fill(&mut bytes).map_err(StreamKeyError::Random)?;
    let hex = bytes.iter().fold(String::new(), |mut hex, byte| {
        // Writing to a String cannot fail.
        let _ = write!(hex, "{byte:02x}");
        hex
    });
    Ok(StreamKey::from_secret(hex))
}

/// The kept key, or a new one kept now.
///
/// # Errors
/// [`StreamKeyError`] when the store cannot be read or written, or no random bytes come.
pub async fn load_or_make(store: &dyn StreamKeyStore) -> Result<StreamKey, StreamKeyError> {
    if let Some(key) = store.load().await? {
        return Ok(key);
    }
    remake(store).await
}

/// A new key, kept in place of the old one.
///
/// # Errors
/// [`StreamKeyError`] when no random bytes come or the store refuses.
pub async fn remake(store: &dyn StreamKeyStore) -> Result<StreamKey, StreamKeyError> {
    let key = generate()?;
    store.save(key.clone()).await?;
    Ok(key)
}

/// [`StreamKeyStore`] over the platform's [`SecretStore`].
#[derive(Debug)]
pub struct SecretStreamKeys<S>(S);

impl<S: SecretStore> SecretStreamKeys<S> {
    #[must_use]
    pub const fn new(store: S) -> Self {
        Self(store)
    }
}

impl<S: SecretStore + Send + Sync> StreamKeyStore for SecretStreamKeys<S> {
    fn load(&self) -> BoxFuture<'_, Result<Option<StreamKey>, StreamKeyError>> {
        Box::pin(async move {
            match self.0.get(SECRET).await {
                Ok(value) => Ok(String::from_utf8(value.expose().to_vec())
                    .ok()
                    .filter(|key| !key.is_empty())
                    .map(StreamKey::from_secret)),
                Err(SecretGetError::NotFound { .. }) => Ok(None),
                Err(error) => Err(StreamKeyError::Store(Box::new(error))),
            }
        })
    }

    fn save(&self, key: StreamKey) -> BoxFuture<'_, Result<(), StreamKeyError>> {
        Box::pin(async move {
            let value = SecretValue::new(key.expose().as_bytes().to_vec());
            self.0
                .set(SECRET, value)
                .await
                .map_err(|error| StreamKeyError::Store(Box::new(error)))
        })
    }
}

#[cfg(all(test, feature = "fake"))]
mod tests {
    use elementium_platform::fake::FakeSecretStore;

    use super::{SecretStreamKeys, generate, load_or_make, remake};

    #[test]
    fn a_key_is_64_hex_digits_and_differs_each_time() {
        let (a, b) = (generate(), generate());
        assert!(a.is_ok() && b.is_ok());
        let (Ok(a), Ok(b)) = (a, b) else { return };
        assert_eq!(a.expose().len(), 64);
        assert!(a.expose().bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn the_first_use_makes_and_keeps_a_key_and_later_uses_read_it() {
        let store = SecretStreamKeys::new(FakeSecretStore::default());
        let first = bevy::tasks::block_on(load_or_make(&store)).ok();
        let again = bevy::tasks::block_on(load_or_make(&store)).ok();
        assert!(first.is_some());
        assert_eq!(first, again);
    }

    #[test]
    fn remaking_replaces_the_kept_key() {
        let store = SecretStreamKeys::new(FakeSecretStore::default());
        let first = bevy::tasks::block_on(load_or_make(&store)).ok();
        let second = bevy::tasks::block_on(remake(&store)).ok();
        let kept = bevy::tasks::block_on(load_or_make(&store)).ok();
        assert_ne!(first, second);
        assert_eq!(second, kept);
    }
}
