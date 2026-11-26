use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, Nonce};
use aes_gcm::{Aes256Gcm, KeyInit};
use argon2::Argon2;
use tracing::debug;

use crate::error::{Result, SecretStoreError};
use crate::{SENSITIVE_KEYS, SecretStore};

const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 12;
const KEY_LEN: usize = 32;

pub struct FileBackend {
    path: PathBuf,
    /// `Zeroizing` wipes the derived AES key from memory on drop, rather than leaving it
    /// sitting in freed heap memory -- matches `elementium-e2ee`'s handling of key material.
    key: zeroize::Zeroizing<[u8; KEY_LEN]>,
}

impl FileBackend {
    /// Create a new file backend with the given password.
    /// The file is created at `~/.config/Elementium/secrets.enc` (or platform equivalent).
    ///
    /// # Errors
    /// Returns an error if the config directory cannot be determined, the secrets
    /// file cannot be read or created, or the password fails to decrypt existing data.
    pub fn new(password: &str) -> Result<Self> {
        Self::open_at(secrets_file_path()?, password)
    }

    /// Open (or create) the secrets file at `path` with the given password.
    ///
    /// Refuses a `path` that exists but is not a regular file owned by the current user,
    /// so a symlink or a directory is never followed or overwritten.
    ///
    /// # Errors
    /// Returns [`SecretStoreError::UnsafePath`] for a symlink, non-regular file or a file
    /// owned by another user. Also returns an error if the file cannot be read or created,
    /// or the password fails to decrypt existing data.
    pub fn open_at(path: PathBuf, password: &str) -> Result<Self> {
        ensure_safe_secrets_path(&path)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        // If file exists, derive key from existing salt. Otherwise generate new salt.
        let key = if path.exists() {
            let data = fs::read(&path)?;
            if data.len() < SALT_LEN + NONCE_LEN {
                return Err(SecretStoreError::TruncatedFile(data.len()));
            }
            let salt = data
                .get(..SALT_LEN)
                .ok_or(SecretStoreError::TruncatedFile(data.len()))?;
            derive_key(password, salt)?
        } else {
            // New file — generate salt + write empty store
            let salt = random_bytes::<SALT_LEN>();
            let key = derive_key(password, &salt)?;
            let backend = Self {
                path: path.clone(),
                key: key.clone(),
            };
            backend.write_map_with_salt(&HashMap::new(), salt)?;
            return Ok(Self { path, key });
        };

        let backend = Self { path, key };

        // Verify we can decrypt
        backend.read_map()?;

        debug!("encrypted file backend ready at {:?}", backend.path);
        Ok(backend)
    }

    fn read_map(&self) -> Result<HashMap<String, String>> {
        ensure_safe_secrets_path(&self.path)?;
        if !self.path.exists() {
            return Ok(HashMap::new());
        }

        let data = fs::read(&self.path)?;
        if data.len() < SALT_LEN + NONCE_LEN {
            return Err(SecretStoreError::TruncatedFile(data.len()));
        }

        let nonce_start = SALT_LEN;
        let ciphertext_start = SALT_LEN + NONCE_LEN;

        let nonce_bytes = data
            .get(nonce_start..ciphertext_start)
            .ok_or(SecretStoreError::TruncatedFile(data.len()))?;
        #[allow(deprecated)]
        let nonce = aes_gcm::Nonce::from_slice(nonce_bytes);
        let ciphertext = data
            .get(ciphertext_start..)
            .ok_or(SecretStoreError::TruncatedFile(data.len()))?;

        let cipher = Aes256Gcm::new_from_slice(self.key.as_slice())
            .map_err(SecretStoreError::InvalidKeyLength)?;

        let plaintext = cipher
            .decrypt(nonce, ciphertext)
            .map_err(SecretStoreError::Decryption)?;

        let map: HashMap<String, String> = serde_json::from_slice(&plaintext)?;
        Ok(map)
    }

    fn write_map(&self, map: &HashMap<String, String>) -> Result<()> {
        // Read existing salt or generate new one
        let salt = if self.path.exists() {
            let existing = fs::read(&self.path)?;
            existing
                .get(..SALT_LEN)
                .map_or_else(random_bytes::<SALT_LEN>, |salt_bytes| {
                    let mut s = [0u8; SALT_LEN];
                    s.copy_from_slice(salt_bytes);
                    s
                })
        } else {
            random_bytes::<SALT_LEN>()
        };
        self.write_map_with_salt(map, salt)
    }

    /// Write the file with `salt`, which must be the one `self.key` was derived from, or the
    /// next open derives a different key and cannot decrypt it.
    fn write_map_with_salt(
        &self,
        map: &HashMap<String, String>,
        salt: [u8; SALT_LEN],
    ) -> Result<()> {
        ensure_safe_secrets_path(&self.path)?;
        let plaintext = serde_json::to_vec(map)?;

        // aes-gcm 0.11 moved nonce generation behind the `Generate` trait, and the
        // `getrandom`-backed `generate()` is the direct replacement for passing `OsRng`:
        // same source of randomness, one fewer moving part at the call site.
        let nonce: Nonce<Aes256Gcm> = aes_gcm::aead::Generate::generate();

        let cipher = Aes256Gcm::new_from_slice(self.key.as_slice())
            .map_err(SecretStoreError::InvalidKeyLength)?;

        let ciphertext = cipher
            .encrypt(&nonce, plaintext.as_ref())
            .map_err(SecretStoreError::Encryption)?;

        // Build output: [salt][nonce][ciphertext]
        let capacity = SALT_LEN
            .checked_add(NONCE_LEN)
            .and_then(|n| n.checked_add(ciphertext.len()))
            .ok_or(SecretStoreError::OutputTooLarge)?;
        let mut output = Vec::with_capacity(capacity);
        output.extend_from_slice(&salt);
        output.extend_from_slice(&nonce);
        output.extend_from_slice(&ciphertext);

        // Atomic write via tempfile + rename
        let parent = self.path.parent().ok_or_else(|| {
            SecretStoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "no parent directory",
            ))
        })?;

        let tmp = tempfile::NamedTempFile::new_in(parent)?;
        fs::write(tmp.path(), &output)?;
        set_owner_only(tmp.path())?;
        tmp.persist(&self.path)
            .map_err(|e| SecretStoreError::Io(e.error))?;

        Ok(())
    }
}

impl SecretStore for FileBackend {
    fn get(&self, key: &str) -> Result<Option<String>> {
        let map = self.read_map()?;
        Ok(map.get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        let mut map = self.read_map()?;
        map.insert(key.to_string(), value.to_string());
        self.write_map(&map)
    }

    fn delete(&self, key: &str) -> Result<()> {
        let mut map = self.read_map()?;
        map.remove(key);
        self.write_map(&map)
    }

    fn get_all(&self) -> Result<HashMap<String, String>> {
        let map = self.read_map()?;
        Ok(map
            .into_iter()
            .filter(|(k, _)| SENSITIVE_KEYS.contains(&k.as_str()))
            .collect())
    }
}

fn derive_key(password: &str, salt: &[u8]) -> Result<zeroize::Zeroizing<[u8; KEY_LEN]>> {
    let mut key = zeroize::Zeroizing::new([0u8; KEY_LEN]);
    Argon2::default()
        .hash_password_into(password.as_bytes(), salt, key.as_mut_slice())
        .map_err(SecretStoreError::KeyDerivation)?;
    Ok(key)
}

fn random_bytes<const N: usize>() -> [u8; N] {
    use rand::RngCore;
    let mut buf = [0u8; N];
    rand::thread_rng().fill_bytes(&mut buf);
    buf
}

/// Refuse a secrets path that exists but is not a regular file owned by the current user.
/// A path that does not exist yet is fine: it is created. `symlink_metadata` reports a
/// symlink as itself rather than following it to the target.
fn ensure_safe_secrets_path(path: &Path) -> Result<()> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(SecretStoreError::Io(e)),
    };
    let reason = if meta.file_type().is_symlink() {
        "it is a symlink"
    } else if !meta.is_file() {
        "it is not a regular file"
    } else if !owned_by_current_user(&meta) {
        "it belongs to another user"
    } else {
        return Ok(());
    };
    Err(SecretStoreError::UnsafePath {
        path: path.to_path_buf(),
        reason,
    })
}

#[cfg(unix)]
fn owned_by_current_user(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == rustix::process::geteuid().as_raw()
}

/// Ownership has no portable meaning off Unix, so only the file-type checks apply there.
#[cfg(not(unix))]
const fn owned_by_current_user(_meta: &fs::Metadata) -> bool {
    true
}

/// Restrict the secrets file to its owner (mode 0600).
#[cfg(unix)]
fn set_owner_only(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
const fn set_owner_only(_path: &Path) -> Result<()> {
    Ok(())
}

pub(crate) fn secrets_file_path() -> Result<PathBuf> {
    let config_dir = dirs::config_dir().ok_or_else(|| {
        SecretStoreError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "could not determine config directory",
        ))
    })?;
    Ok(config_dir.join("Elementium").join("secrets.enc"))
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() -> Result<()> {
        let dir = tempfile::tempdir().map_err(SecretStoreError::Io)?;
        let path = dir.path().join("secrets.enc");

        let backend = FileBackend {
            path,
            key: derive_key("test-password", &random_bytes::<SALT_LEN>())?,
        };

        backend.set("mx_access_token", "syt_secret123")?;
        backend.set("mx_pickle_key", "pickle!")?;

        // This test function returns `Result` (clippy forbids `assert!`/`panic!` inside one:
        // `panic_in_result_fn`), so failures are reported via `Err`, not a panic. The old
        // `check()` misused `SecretStoreError::Decryption` for this -- a String standing in
        // for "this assertion failed", not a decryption cause -- and no longer compiles now
        // that `Decryption` wraps a real `aes_gcm::Error`. `Io` is a generic, already-`String`
        // -free carrier that fits this purely test-local use.
        let check = |cond: bool, msg: &str| -> Result<()> {
            if cond {
                Ok(())
            } else {
                Err(SecretStoreError::Io(std::io::Error::other(msg.to_owned())))
            }
        };

        check(
            backend.get("mx_access_token")? == Some("syt_secret123".to_string()),
            "mx_access_token mismatch",
        )?;
        check(
            backend.get("mx_pickle_key")? == Some("pickle!".to_string()),
            "mx_pickle_key mismatch",
        )?;
        check(
            backend.get("nonexistent")?.is_none(),
            "nonexistent should be None",
        )?;

        backend.delete("mx_access_token")?;
        check(
            backend.get("mx_access_token")?.is_none(),
            "mx_access_token should be deleted",
        )?;

        Ok(())
    }

    #[test]
    fn a_new_file_opens_again_with_the_same_password() -> Result<()> {
        let dir = tempfile::tempdir().map_err(SecretStoreError::Io)?;
        let path = dir.path().join("secrets.enc");

        FileBackend::open_at(path.clone(), "test-password")?
            .set("mx_access_token", "syt_secret123")?;

        let reopened = FileBackend::open_at(path, "test-password")?;
        if reopened.get("mx_access_token")? == Some("syt_secret123".to_string()) {
            Ok(())
        } else {
            Err(SecretStoreError::Io(std::io::Error::other(
                "the secret did not survive a reopen",
            )))
        }
    }

    fn unsafe_reason(result: &Result<()>) -> Option<&'static str> {
        match result {
            Err(SecretStoreError::UnsafePath { reason, .. }) => Some(*reason),
            _ => None,
        }
    }

    #[test]
    fn a_missing_path_is_safe_because_it_will_be_created() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("absent.enc");
        assert!(ensure_safe_secrets_path(&missing).is_ok());
    }

    #[test]
    fn a_regular_file_owned_by_us_is_safe() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("secrets.enc");
        fs::write(&path, b"data").expect("write");
        assert!(ensure_safe_secrets_path(&path).is_ok());
    }

    #[test]
    fn a_directory_at_the_path_is_refused_as_not_a_regular_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        assert_eq!(
            unsafe_reason(&ensure_safe_secrets_path(dir.path())),
            Some("it is not a regular file")
        );
    }

    #[test]
    fn a_path_under_a_regular_file_is_an_io_error_not_a_pass() {
        let dir = tempfile::tempdir().expect("tempdir");
        let blocker = dir.path().join("blocker");
        fs::write(&blocker, b"not a directory").expect("write");
        let beneath = blocker.join("secrets.enc");
        let result = ensure_safe_secrets_path(&beneath);
        assert!(
            matches!(result, Err(SecretStoreError::Io(_))),
            "a metadata error other than NotFound must surface, got {result:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_at_the_path_is_refused_and_not_followed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("target.enc");
        fs::write(&target, b"data").expect("write");
        let link = dir.path().join("secrets.enc");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        assert_eq!(
            unsafe_reason(&ensure_safe_secrets_path(&link)),
            Some("it is a symlink")
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_owned_by_another_user_is_refused_and_root_owned_is_not_ours() {
        // `/` is owned by root. Only a non-root test run can see it as foreign; a root run
        // owns it, so the assertion is skipped there rather than made to fail.
        let euid = rustix::process::geteuid().as_raw();
        if euid == 0 {
            return;
        }
        let meta = fs::metadata("/").expect("stat /");
        assert!(!owned_by_current_user(&meta), "root's / read as ours");
        assert_eq!(
            unsafe_reason(&ensure_safe_secrets_path(Path::new("/"))),
            Some("it is not a regular file"),
            "/ is a directory, so the type check fires before ownership"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_file_we_created_is_owned_by_the_current_user() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("ours.enc");
        fs::write(&path, b"data").expect("write");
        let meta = fs::symlink_metadata(&path).expect("stat");
        assert!(owned_by_current_user(&meta));
    }

    #[cfg(unix)]
    #[test]
    fn set_owner_only_restricts_the_file_to_mode_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("loose.enc");
        fs::write(&path, b"data").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("chmod");
        set_owner_only(&path).expect("set_owner_only");
        let mode = fs::metadata(&path).expect("stat").permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
