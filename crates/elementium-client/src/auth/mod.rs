//! Signing in and out.

pub mod password;

pub use password::{PasswordCredentials, sign_in_with_password};

/// 256 bits: the size of the key the store's passphrase stands in for.
const STORE_PASSPHRASE_BYTES: usize = 32;

/// A fresh store passphrase from the operating system's CSPRNG.
pub(crate) fn new_store_passphrase() -> Result<Vec<u8>, getrandom::Error> {
    let mut bytes = vec![0_u8; STORE_PASSPHRASE_BYTES];
    getrandom::getrandom(&mut bytes)?;
    Ok(bytes)
}
