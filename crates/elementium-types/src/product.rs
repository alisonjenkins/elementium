//! The product name, spelled once.
//!
//! Window titles, the `OpenXR` application name, the desktop file, the user agent and storage
//! paths read these. Crate names stay as they are.

/// Name shown to people.
pub const DISPLAY_NAME: &str = "Photon";

/// Reverse-DNS application id.
pub const APP_ID: &str = "com.alisonjenkins.photon";

/// Directory name under the platform's data directory.
pub const DATA_DIR_NAME: &str = APP_ID;

/// Service name under which secrets are stored in the keyring.
pub const KEYRING_SERVICE: &str = APP_ID;
