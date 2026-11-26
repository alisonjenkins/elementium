//! The namespace for every event type and field name this client invents.
//!
//! Anything the Matrix specs do not define goes under [`EXTENSION_NAMESPACE`], so we never
//! squat on `m.*` or another project's prefix (research R15).

/// Reverse-DNS namespace of this client's extensions: `com.alisonjenkins.photon.*`.
pub const EXTENSION_NAMESPACE: &str = "com.alisonjenkins.photon";

/// Builds an extension event type or field name: `extension_name("x")` is
/// `com.alisonjenkins.photon.x`. This is the only place the namespace is joined to a suffix.
#[must_use]
pub fn extension_name(suffix: &str) -> String {
    format!("{EXTENSION_NAMESPACE}.{suffix}")
}

#[cfg(test)]
// Panicking on a bad test setup is the correct failure.
#[allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{EXTENSION_NAMESPACE, extension_name};
    use std::path::{Path, PathBuf};

    #[test]
    fn extension_name_joins_namespace_and_suffix_with_a_dot() {
        assert_eq!(
            extension_name("rtc.thing"),
            format!("{EXTENSION_NAMESPACE}.rtc.thing")
        );
        assert_eq!(EXTENSION_NAMESPACE, "com.alisonjenkins.photon");
    }

    fn rust_sources(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("read {dir:?}: {e}"));
        for entry in entries {
            let path = entry
                .unwrap_or_else(|e| panic!("entry in {dir:?}: {e}"))
                .path();
            if path.is_dir() {
                rust_sources(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                out.push(path);
            }
        }
    }

    // The needle is the namespace plus a trailing dot, i.e. an extension *name* prefix. The
    // bare namespace is also the app id in `elementium-types`, a different thing that happens
    // to share the string, so it is allowed. Decided overnight, review.
    #[test]
    fn no_other_source_spells_the_extension_namespace() {
        let needle = ["com", "alisonjenkins", "photon", ""].join(".");
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");

        let mut files = Vec::new();
        rust_sources(&crates, &mut files);
        assert!(files.len() > 1, "scan found no sources under {crates:?}");

        let offenders: Vec<_> = files
            .iter()
            .filter(|p| !p.ends_with("elementium-matrixrtc/src/namespace.rs"))
            .filter(|p| std::fs::read_to_string(p).is_ok_and(|text| text.contains(&needle)))
            .collect();
        assert!(
            offenders.is_empty(),
            "extension namespace must only be spelled in namespace.rs, use extension_name(): {offenders:?}"
        );
    }
}
