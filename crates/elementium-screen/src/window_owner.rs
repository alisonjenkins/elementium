//! Picks the window-owner resolver for the running compositor.

use std::sync::Arc;

use elementium_platform::{NoWindowOwner, WindowOwnerResolver};

/// Returns the resolver for the running compositor, or [`NoWindowOwner`] when none applies.
///
/// niri is detected by its `NIRI_SOCKET` variable. Other compositors (`KWin`, Hyprland, sway) add
/// a branch in [`compositor_owner`]; callers only ever see the trait.
#[must_use]
pub fn detect_window_owner() -> Arc<dyn WindowOwnerResolver + Send + Sync> {
    let fallback: Arc<dyn WindowOwnerResolver + Send + Sync> = Arc::new(NoWindowOwner);
    compositor_owner().unwrap_or(fallback)
}

#[cfg(target_os = "linux")]
fn compositor_owner() -> Option<Arc<dyn WindowOwnerResolver + Send + Sync>> {
    let niri = crate::niri::NiriWindowOwner::from_env()?;
    let resolver: Arc<dyn WindowOwnerResolver + Send + Sync> = Arc::new(niri);
    Some(resolver)
}

#[cfg(not(target_os = "linux"))]
fn compositor_owner() -> Option<Arc<dyn WindowOwnerResolver + Send + Sync>> {
    None
}
