//! What the user is told when the app cannot start (FR-025): no usable GPU adapter.

/// What the adapter probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuProbe {
    /// An adapter exists. `software` marks a CPU rasteriser: slow, but it renders.
    Found { adapter_name: String, software: bool },
    /// The system has no adapter the renderer could use.
    NotFound,
    /// This target cannot be probed before the renderer starts; the renderer reports its own.
    Unchecked,
}

/// A reason the app cannot start, with text for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupError {
    NoGpuAdapter,
}

impl std::fmt::Display for StartupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("")
    }
}

impl std::error::Error for StartupError {}

impl StartupError {
    /// One short line naming the problem.
    #[must_use]
    pub const fn title(&self) -> &'static str {
        ""
    }

    /// Short lines saying what to check.
    #[must_use]
    pub const fn explanation(&self) -> &'static str {
        ""
    }
}

/// Decide from the probe whether the app can start.
///
/// # Errors
/// Returns [`StartupError::NoGpuAdapter`] when the probe found no adapter.
pub const fn check_gpu(_probe: &GpuProbe) -> Result<(), StartupError> {
    Ok(())
}
