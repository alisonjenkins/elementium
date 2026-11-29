//! Passphrase wrapping for the web secret store.
//!
//! No browser types in here, so it runs (and is tested) on the host as well as in wasm.
//! A [`VaultHeader`] records how the master key is derived and proves a passphrase right
//! without exposing any secret; a [`MasterKey`] then seals and opens each value.

use aes_gcm::aead::{Aead, Payload};
use aes_gcm::{Aes256Gcm, KeyInit};
use argon2::{Algorithm, Argon2, Params, Version};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

pub const KEY_LEN: usize = 32;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const CHECKSUM_LEN: usize = 32;
const MAGIC: &[u8; 4] = b"ELSS";
const FORMAT_VERSION: u8 = 1;
/// What the verifier seals. Opening it proves the passphrase without touching a real secret.
const VERIFIER_PLAINTEXT: &[u8] = b"elementium-secret-store-verifier";
const VERIFIER_AAD: &[u8] = b"verifier";
const VALUE_AAD_PREFIX: &[u8] = b"value:";

/// Argon2id cost. Recorded in the header so a later change of defaults still opens old stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    memory_kib: u32,
    iterations: u32,
    parallelism: u32,
}

impl KdfParams {
    // Decided overnight, review: OWASP's second Argon2id profile (19 MiB, t=2, p=1). A
    // browser tab is single-threaded and small-memory, so this is the cost that stays
    // responsive on a phone; raise it if the unlock delay turns out to be tolerable.
    pub const DEFAULT: Self = Self {
        memory_kib: 19 * 1024,
        iterations: 2,
        parallelism: 1,
    };

    /// # Errors
    ///
    /// [`WrapError::KdfParams`] when Argon2 rejects the combination.
    pub fn new(memory_kib: u32, iterations: u32, parallelism: u32) -> Result<Self, WrapError> {
        let params = Self {
            memory_kib,
            iterations,
            parallelism,
        };
        params.argon2()?;
        Ok(params)
    }

    fn argon2(self) -> Result<Argon2<'static>, WrapError> {
        let params = Params::new(
            self.memory_kib,
            self.iterations,
            self.parallelism,
            Some(KEY_LEN),
        )
        .map_err(WrapError::KdfParams)?;
        Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WrapError {
    #[error("the key derivation parameters are not valid")]
    KdfParams(#[source] argon2::Error),
    #[error("the key derivation failed")]
    Kdf(#[source] argon2::Error),
    #[error("the system random number generator failed")]
    Random(#[source] getrandom::Error),
    #[error("the cipher rejected the encryption")]
    Seal,
}

/// Why a stored value would not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("the sealed value is shorter than its own framing")]
    Truncated,
    #[error("the sealed value failed authentication")]
    Authentication,
}

/// Why a stored header would not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum HeaderError {
    #[error("the header is shorter than its own framing")]
    Truncated,
    #[error("the header does not start with the store's magic bytes")]
    BadMagic,
    #[error("the header is format version {0}, which this build does not read")]
    UnknownVersion(u8),
    #[error("the header's checksum does not match its contents")]
    ChecksumMismatch,
    #[error("the header carries key derivation parameters Argon2 rejects")]
    BadKdfParams,
}

#[derive(Debug, thiserror::Error)]
pub enum UnlockFailure {
    /// The header is intact and the derived key does not open its verifier.
    #[error("the passphrase is wrong")]
    WrongPassphrase,
    #[error(transparent)]
    Other(#[from] WrapError),
}

/// The 32-byte key every value is sealed under. Zeroed on drop.
pub struct MasterKey(Zeroizing<[u8; KEY_LEN]>);

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MasterKey(<redacted>)")
    }
}

impl MasterKey {
    fn derive(passphrase: &[u8], salt: &[u8], params: KdfParams) -> Result<Self, WrapError> {
        let mut key = Zeroizing::new([0u8; KEY_LEN]);
        params
            .argon2()?
            .hash_password_into(passphrase, salt, key.as_mut_slice())
            .map_err(WrapError::Kdf)?;
        Ok(Self(key))
    }

    fn cipher(&self) -> Aes256Gcm {
        // The key is exactly KEY_LEN bytes, Aes256Gcm's key size, from the same constant.
        #[allow(deprecated)]
        Aes256Gcm::new(aes_gcm::Key::<Aes256Gcm>::from_slice(self.0.as_slice()))
    }

    /// Seal `plaintext` as `nonce || ciphertext`, bound to `aad`.
    fn seal_with_aad(&self, aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, WrapError> {
        let mut nonce = [0u8; NONCE_LEN];
        // Decided overnight, review: a fresh random 96-bit nonce per value. Random nonces
        // are safe under one key up to about 2^32 messages, far above what a secret store
        // holds, and need no counter state that IndexedDB would have to keep consistent.
        getrandom::fill(&mut nonce).map_err(WrapError::Random)?;
        #[allow(deprecated)]
        let sealed = self
            .cipher()
            .encrypt(
                aes_gcm::Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| WrapError::Seal)?;
        let mut out = Vec::with_capacity(NONCE_LEN.saturating_add(sealed.len()));
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&sealed);
        Ok(out)
    }

    fn open_with_aad(&self, aad: &[u8], blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError> {
        let nonce = blob.get(..NONCE_LEN).ok_or(OpenError::Truncated)?;
        let ciphertext = blob.get(NONCE_LEN..).ok_or(OpenError::Truncated)?;
        #[allow(deprecated)]
        let plain = self
            .cipher()
            .decrypt(
                aes_gcm::Nonce::from_slice(nonce),
                Payload {
                    msg: ciphertext,
                    aad,
                },
            )
            .map_err(|_| OpenError::Authentication)?;
        Ok(Zeroizing::new(plain))
    }

    /// Seal the value stored under `name`.
    ///
    /// # Errors
    ///
    /// [`WrapError`] when the random source or cipher fails.
    pub fn seal_value(&self, name: &str, plaintext: &[u8]) -> Result<Vec<u8>, WrapError> {
        self.seal_with_aad(&value_aad(name), plaintext)
    }

    /// Open the value stored under `name`. A value moved to another name does not open:
    /// the name is authenticated.
    ///
    /// # Errors
    ///
    /// [`OpenError`].
    pub fn open_value(&self, name: &str, blob: &[u8]) -> Result<Zeroizing<Vec<u8>>, OpenError> {
        self.open_with_aad(&value_aad(name), blob)
    }
}

fn value_aad(name: &str) -> Vec<u8> {
    let mut aad = Vec::with_capacity(VALUE_AAD_PREFIX.len().saturating_add(name.len()));
    aad.extend_from_slice(VALUE_AAD_PREFIX);
    aad.extend_from_slice(name.as_bytes());
    aad
}

/// What the store keeps beside the values: the KDF cost, the salt, and a sealed constant
/// that only the right passphrase opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultHeader {
    params: KdfParams,
    salt: [u8; SALT_LEN],
    verifier: Vec<u8>,
}

impl VaultHeader {
    /// Start a new vault under `passphrase`.
    ///
    /// # Errors
    ///
    /// [`WrapError`] when the random source, KDF or cipher fails.
    pub fn create(passphrase: &[u8], params: KdfParams) -> Result<(Self, MasterKey), WrapError> {
        let mut salt = [0u8; SALT_LEN];
        getrandom::fill(&mut salt).map_err(WrapError::Random)?;
        let key = MasterKey::derive(passphrase, &salt, params)?;
        let verifier = key.seal_with_aad(VERIFIER_AAD, VERIFIER_PLAINTEXT)?;
        Ok((
            Self {
                params,
                salt,
                verifier,
            },
            key,
        ))
    }

    /// Derive the key from `passphrase` and check it against the verifier.
    ///
    /// # Errors
    ///
    /// [`UnlockFailure::WrongPassphrase`] when the verifier does not open.
    pub fn unlock(&self, passphrase: &[u8]) -> Result<MasterKey, UnlockFailure> {
        let key = MasterKey::derive(passphrase, &self.salt, self.params)?;
        match key.open_with_aad(VERIFIER_AAD, &self.verifier) {
            Ok(plain) if plain.as_slice() == VERIFIER_PLAINTEXT => Ok(key),
            _ => Err(UnlockFailure::WrongPassphrase),
        }
    }

    /// `magic | version | memory | iterations | parallelism | salt | verifier | sha256`.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(FORMAT_VERSION);
        out.extend_from_slice(&self.params.memory_kib.to_le_bytes());
        out.extend_from_slice(&self.params.iterations.to_le_bytes());
        out.extend_from_slice(&self.params.parallelism.to_le_bytes());
        out.extend_from_slice(&self.salt);
        out.extend_from_slice(&self.verifier);
        // Decided overnight, review: an unkeyed SHA-256 over the header lets "the bytes
        // were damaged" be told apart from "the passphrase is wrong", which an AEAD tag
        // alone cannot do. It does not stop deliberate tampering; an attacker who can write
        // IndexedDB can delete the store anyway.
        let checksum = Sha256::digest(&out);
        out.extend_from_slice(&checksum);
        out
    }

    /// # Errors
    ///
    /// [`HeaderError`] when the bytes are not an intact header of a version this build reads.
    pub fn decode(bytes: &[u8]) -> Result<Self, HeaderError> {
        let split = bytes
            .len()
            .checked_sub(CHECKSUM_LEN)
            .ok_or(HeaderError::Truncated)?;
        let (body, checksum) = bytes
            .split_at_checked(split)
            .ok_or(HeaderError::Truncated)?;
        let mut reader = Reader(body);
        if reader.take(MAGIC.len())? != MAGIC {
            return Err(HeaderError::BadMagic);
        }
        let version = *reader.take(1)?.first().ok_or(HeaderError::Truncated)?;
        if version != FORMAT_VERSION {
            return Err(HeaderError::UnknownVersion(version));
        }
        if Sha256::digest(body).iter().ne(checksum.iter()) {
            return Err(HeaderError::ChecksumMismatch);
        }
        let memory_kib = reader.u32()?;
        let iterations = reader.u32()?;
        let parallelism = reader.u32()?;
        let params = KdfParams::new(memory_kib, iterations, parallelism)
            .map_err(|_| HeaderError::BadKdfParams)?;
        let salt = reader
            .take(SALT_LEN)?
            .try_into()
            .map_err(|_| HeaderError::Truncated)?;
        Ok(Self {
            params,
            salt,
            verifier: reader.0.to_vec(),
        })
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], HeaderError> {
        let (head, tail) = self.0.split_at_checked(n).ok_or(HeaderError::Truncated)?;
        self.0 = tail;
        Ok(head)
    }

    fn u32(&mut self) -> Result<u32, HeaderError> {
        let bytes = self
            .take(4)?
            .try_into()
            .map_err(|_| HeaderError::Truncated)?;
        Ok(u32::from_le_bytes(bytes))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

    use super::*;

    // The cheapest Argon2 allows (8 KiB per lane): the tests check framing, not hardness.
    fn cheap() -> KdfParams {
        KdfParams::new(8, 1, 1).unwrap()
    }

    #[test]
    fn right_passphrase_unlocks_and_values_round_trip() {
        let (header, key) = VaultHeader::create(b"correct horse", cheap()).unwrap();
        let reopened = VaultHeader::decode(&header.encode())
            .unwrap()
            .unlock(b"correct horse")
            .unwrap();
        let sealed = key.seal_value("token", b"s3cret").unwrap();
        assert_eq!(
            reopened.open_value("token", &sealed).unwrap().as_slice(),
            b"s3cret"
        );
    }

    #[test]
    fn default_cost_is_owasp_second_argon2id_profile() {
        assert_eq!(KdfParams::DEFAULT, KdfParams::new(19 * 1024, 2, 1).unwrap());
        assert_eq!(KdfParams::DEFAULT.memory_kib, 19_456);
    }

    #[test]
    fn verifier_that_opens_to_other_bytes_does_not_unlock() {
        let (mut header, key) = VaultHeader::create(b"p", cheap()).unwrap();
        header.verifier = key
            .seal_with_aad(VERIFIER_AAD, b"not the verifier")
            .unwrap();
        let err = header.unlock(b"p").unwrap_err();
        assert!(matches!(err, UnlockFailure::WrongPassphrase), "{err:?}");
    }

    #[test]
    fn wrong_passphrase_is_reported_as_wrong_passphrase() {
        let (header, _) = VaultHeader::create(b"correct horse", cheap()).unwrap();
        let err = header.unlock(b"battery staple").unwrap_err();
        assert!(matches!(err, UnlockFailure::WrongPassphrase), "{err:?}");
    }

    #[test]
    fn sealed_value_does_not_contain_its_plaintext_and_differs_each_time() {
        let (_, key) = VaultHeader::create(b"p", cheap()).unwrap();
        let a = key.seal_value("k", b"plaintext-marker").unwrap();
        let b = key.seal_value("k", b"plaintext-marker").unwrap();
        assert_ne!(a, b, "a nonce is reused");
        assert!(!a.windows(16).any(|w| w == b"plaintext-marker"));
    }

    #[test]
    fn value_moved_to_another_name_does_not_open() {
        let (_, key) = VaultHeader::create(b"p", cheap()).unwrap();
        let sealed = key.seal_value("a", b"v").unwrap();
        assert_eq!(
            key.open_value("b", &sealed).unwrap_err(),
            OpenError::Authentication
        );
    }

    #[test]
    fn flipped_value_bit_and_short_value_are_distinguished() {
        let (_, key) = VaultHeader::create(b"p", cheap()).unwrap();
        let mut sealed = key.seal_value("a", b"v").unwrap();
        let last = sealed.len() - 1;
        sealed[last] ^= 1;
        assert_eq!(
            key.open_value("a", &sealed).unwrap_err(),
            OpenError::Authentication
        );
        assert_eq!(
            key.open_value("a", &[0; 3]).unwrap_err(),
            OpenError::Truncated
        );
    }

    #[test]
    fn damaged_headers_are_corrupt_not_wrong_passphrase() {
        let (header, _) = VaultHeader::create(b"p", cheap()).unwrap();
        let good = header.encode();
        assert_eq!(
            VaultHeader::decode(&good[..10]).unwrap_err(),
            HeaderError::Truncated
        );
        let mut bad_magic = good.clone();
        bad_magic[0] ^= 1;
        assert_eq!(
            VaultHeader::decode(&bad_magic).unwrap_err(),
            HeaderError::BadMagic
        );
        let mut bad_version = good.clone();
        bad_version[4] = 9;
        assert_eq!(
            VaultHeader::decode(&bad_version).unwrap_err(),
            HeaderError::UnknownVersion(9)
        );
        let mut flipped = good.clone();
        let verifier_byte = good.len() - CHECKSUM_LEN - 1;
        flipped[verifier_byte] ^= 1;
        assert_eq!(
            VaultHeader::decode(&flipped).unwrap_err(),
            HeaderError::ChecksumMismatch
        );
        assert_eq!(VaultHeader::decode(&good).unwrap(), header);
    }

    #[test]
    fn kdf_rejects_costs_argon2_refuses() {
        assert!(KdfParams::new(1, 1, 1).is_err());
    }

    #[test]
    fn master_key_debug_hides_the_key() {
        let (_, key) = VaultHeader::create(b"p", cheap()).unwrap();
        assert_eq!(format!("{key:?}"), "MasterKey(<redacted>)");
    }
}
