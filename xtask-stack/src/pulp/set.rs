//! The corpus of `bench corpus`: which package, manifest and result folders a run uses.
//!
//! There is one corpus, the rtl-bench suite (`SC_RTL_BENCH`, `bench/corpus/rtl-bench.toml`). A
//! design id is the id of its variant in the manifest.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// The environment variable that points at the package.
pub(crate) const PACKAGE_ENV: &str = "SC_RTL_BENCH";

/// The manifest, relative to the workspace root.
pub(crate) const MANIFEST: &str = "bench/corpus/rtl-bench.toml";

/// The directory of the recorded result files, relative to the workspace root.
pub(crate) const RESULTS_DIR: &str = "bench/results/corpus";

/// The directory of the result files of a run that is not recorded.
pub(crate) const SCRATCH_DIR: &str = "target/bench/corpus";

/// The directory of the logs of the sweeps, relative to the workspace root.
pub(crate) const LOGS_DIR: &str = "out/corpus";

/// The directory of the package.
///
/// # Errors
/// The variable is not set.
pub(crate) fn package() -> Result<PathBuf> {
    std::env::var_os(PACKAGE_ENV)
        .map(PathBuf::from)
        .with_context(|| {
            format!("{PACKAGE_ENV} is not set; run inside `nix develop .#synth` or `.#ref`")
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_of_the_results() {
        assert_eq!(MANIFEST, "bench/corpus/rtl-bench.toml");
        assert_eq!(RESULTS_DIR, "bench/results/corpus");
        assert_eq!(SCRATCH_DIR, "target/bench/corpus");
        assert_eq!(LOGS_DIR, "out/corpus");
        assert_eq!(PACKAGE_ENV, "SC_RTL_BENCH");
    }
}
