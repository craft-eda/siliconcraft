//! The corpus of `bench corpus`: which package, manifest and result folders a run uses.
//!
//! There is one corpus, the rtl-bench suite (`SC_RTL_BENCH`, `bench/corpus/rtl-bench.toml`). Its
//! results keep the folder name and the design ids of the first corpus of the harness (`pulp`),
//! which the pages of the results read.

use std::path::PathBuf;

use anyhow::{Context, Result};

/// The name in paths and design ids of the results.
const NAME: &str = "pulp";

/// The environment variable that points at the package.
pub(crate) const PACKAGE_ENV: &str = "SC_RTL_BENCH";

/// The manifest, relative to the workspace root.
pub(crate) const MANIFEST: &str = "bench/corpus/rtl-bench.toml";

/// The directory of the recorded result files, relative to the workspace root.
pub(crate) fn results_dir() -> String {
    format!("bench/results/corpus/{NAME}")
}

/// The directory of the result files of a run that is not recorded.
pub(crate) fn scratch_dir() -> String {
    format!("target/bench/corpus/{NAME}")
}

/// The directory of the logs of the sweeps, relative to the workspace root.
pub(crate) fn logs_dir() -> String {
    format!("out/corpus/{NAME}")
}

/// The id of a variant in the result files.
pub(crate) fn design_id(variant: &str) -> String {
    format!("{NAME}/{variant}")
}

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
    fn paths_and_ids_keep_the_folder_of_the_results() {
        assert_eq!(MANIFEST, "bench/corpus/rtl-bench.toml");
        assert_eq!(results_dir(), "bench/results/corpus/pulp");
        assert_eq!(scratch_dir(), "target/bench/corpus/pulp");
        assert_eq!(logs_dir(), "out/corpus/pulp");
        assert_eq!(design_id("boom.smallv3"), "pulp/boom.smallv3");
        assert_eq!(PACKAGE_ENV, "SC_RTL_BENCH");
    }
}
