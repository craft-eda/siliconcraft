//! The corpora of `bench corpus`: which package, manifest and result folders a run uses.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::ValueEnum;

/// A corpus: a released package of RTL designs with a generated manifest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
pub enum Corpus {
    /// The PULP benchmark suite (`SC_PULP_BENCH`, `bench/corpus/pulp.toml`).
    #[default]
    Pulp,
    /// The rtl-bench suite (`SC_RTL_BENCH`, `bench/corpus/rtl-bench.toml`).
    RtlBench,
    /// The EPFL combinational benchmark suite (`SC_EPFL`, `bench/corpus/epfl.toml`). Its rows
    /// stop at the stage `logic_opt`: the suite has no clock and no constraints.
    Epfl,
}

impl Corpus {
    /// Every corpus, in the order of the checks.
    pub const ALL: [Corpus; 3] = [Corpus::Pulp, Corpus::RtlBench, Corpus::Epfl];

    /// The name in paths and design ids.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Corpus::Pulp => "pulp",
            Corpus::RtlBench => "rtl-bench",
            Corpus::Epfl => "epfl",
        }
    }

    /// The environment variable that points at the package.
    pub(crate) fn env(self) -> &'static str {
        match self {
            Corpus::Pulp => "SC_PULP_BENCH",
            Corpus::RtlBench => "SC_RTL_BENCH",
            Corpus::Epfl => "SC_EPFL",
        }
    }

    /// The manifest, relative to the workspace root.
    pub(crate) fn manifest(self) -> String {
        format!("bench/corpus/{}.toml", self.name())
    }

    /// The directory of the recorded result files, relative to the workspace root.
    pub(crate) fn results_dir(self) -> String {
        format!("bench/results/corpus/{}", self.name())
    }

    /// The directory of the result files of a run that is not recorded.
    pub(crate) fn scratch_dir(self) -> String {
        format!("target/bench/corpus/{}", self.name())
    }

    /// The directory of the logs of the sweeps, relative to the workspace root.
    pub(crate) fn logs_dir(self) -> String {
        format!("out/corpus/{}", self.name())
    }

    /// The name of a target in a summary and in the output of `stale`: the target itself for
    /// PULP, `<corpus>/<target>` for another corpus, so two corpora never share a heading.
    pub(crate) fn label(self, target: &str) -> String {
        match self {
            Corpus::Pulp => target.to_owned(),
            other @ (Corpus::RtlBench | Corpus::Epfl) => format!("{}/{target}", other.name()),
        }
    }

    /// The id of a variant in the result files.
    pub(crate) fn design_id(self, variant: &str) -> String {
        format!("{}/{variant}", self.name())
    }

    /// The directory of the package.
    ///
    /// # Errors
    /// The variable is not set.
    pub(crate) fn package(self) -> Result<PathBuf> {
        std::env::var_os(self.env())
            .map(PathBuf::from)
            .with_context(|| {
                format!(
                    "{} is not set; run inside `nix develop .#synth` or `.#ref`",
                    self.env()
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_the_name_and_pulp_keeps_its_own() {
        assert_eq!(Corpus::Pulp.manifest(), "bench/corpus/pulp.toml");
        assert_eq!(Corpus::Pulp.results_dir(), "bench/results/corpus/pulp");
        assert_eq!(Corpus::Pulp.scratch_dir(), "target/bench/corpus/pulp");
        assert_eq!(Corpus::RtlBench.manifest(), "bench/corpus/rtl-bench.toml");
        assert_eq!(
            Corpus::RtlBench.results_dir(),
            "bench/results/corpus/rtl-bench"
        );
        assert_eq!(
            Corpus::RtlBench.design_id("boom.smallv3"),
            "rtl-bench/boom.smallv3"
        );
        assert_eq!(Corpus::RtlBench.env(), "SC_RTL_BENCH");
        assert_eq!(Corpus::Epfl.manifest(), "bench/corpus/epfl.toml");
        assert_eq!(Corpus::Epfl.env(), "SC_EPFL");
        assert_eq!(Corpus::Epfl.design_id("adder"), "epfl/adder");
        assert_eq!(Corpus::Epfl.label("synth"), "epfl/synth");
        assert_eq!(Corpus::default(), Corpus::Pulp);
    }
}
