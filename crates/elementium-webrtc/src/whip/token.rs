//! The bearer token OBS presents.

/// The secret OBS sends as `Authorization: Bearer <token>`. Never printed: `Debug` redacts it,
/// and the only way to read it is [`Self::expose`], named so a reviewer sees each use.
#[derive(Clone, PartialEq, Eq)]
pub struct WhipToken(String);

impl WhipToken {
    /// Wrap a token the caller generated and keeps (in the app, the keyring).
    #[must_use]
    pub const fn from_secret(secret: String) -> Self {
        Self(secret)
    }

    /// The token itself, for comparing with what a client sent or showing it to copy.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for WhipToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WhipToken(<redacted>)")
    }
}

#[cfg(test)]
mod tests {
    use super::WhipToken;

    #[test]
    fn debug_never_shows_the_token() {
        let token = WhipToken::from_secret("hunter2".to_owned());
        assert!(!format!("{token:?}").contains("hunter2"));
    }
}
