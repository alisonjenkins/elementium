//! What the user is told when the app cannot start (FR-025): no usable GPU adapter.
//!
//! The decision is pure ([`check_gpu`]); [`platform::probe_gpu`](crate::platform::probe_gpu)
//! gathers the probe. Without an adapter Bevy cannot draw anything, not even this text, so
//! `main` shows the explanation on the terminal and in the log, and exits non-zero.

/// What the adapter probe found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuProbe {
    /// An adapter exists. `software` marks a CPU rasteriser: slow, but it renders.
    Found {
        adapter_name: String,
        software: bool,
    },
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

impl StartupError {
    /// One short line naming the problem.
    #[must_use]
    pub const fn title(&self) -> &'static str {
        match self {
            Self::NoGpuAdapter => "No usable graphics adapter was found",
        }
    }

    /// Short lines saying what to check, one idea per line.
    #[must_use]
    pub const fn explanation(&self) -> &'static str {
        match self {
            Self::NoGpuAdapter => {
                "Elementium draws everything on the graphics card, and this device offers none it can use.\n\
                 Check that your graphics driver is installed and up to date.\n\
                 On Linux, check that a Vulkan driver is present: run `vulkaninfo`.\n\
                 The log file lists what was probed."
            }
        }
    }
}

impl std::fmt::Display for StartupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.title())
    }
}

impl std::error::Error for StartupError {}

/// Decide from the probe whether the app can start.
///
/// # Errors
/// Returns [`StartupError::NoGpuAdapter`] when the probe found no adapter.
pub const fn check_gpu(probe: &GpuProbe) -> Result<(), StartupError> {
    match probe {
        GpuProbe::NotFound => Err(StartupError::NoGpuAdapter),
        GpuProbe::Found { .. } | GpuProbe::Unchecked => Ok(()),
    }
}
