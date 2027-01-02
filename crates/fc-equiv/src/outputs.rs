//! The files a run writes into its run directory.
//!
//! ```text
//! equiv/.sc-equiv-run           the marker of a folder a run created
//! equiv/verdict.json            the verdict (no times, no memory)
//! equiv/stats.json              counts, peak memory, SAT calls, load average
//! equiv/points.tsv              the claims with their register map entries
//! equiv/report.txt              the diagnostics and the counts, for a reader
//! equiv/cert/step.aig           one step of the two designs
//! equiv/cert/step.claims        what the literals of `step.aig` are
//! equiv/cert/cones.cert         the register map and the proofs
//! equiv/cert/checker.log        the log of the certificate checker
//! equiv/cert/model.aig          the miter, when a run from reset is replayed
//! equiv/cover/cover.aig         the cover model
//! equiv/cover/run<k>.witness    a checked trace for the cover targets that it names
//! equiv/cex/b<i>.witness        the checked counterexample of bad i
//! equiv/cex/b<i>.confirm        what the check of the gold start said about it
//! equiv/cex/b<i>.vcd            the same trace as a waveform of gold and impl names
//! equiv/cex/b<i>.clocks         with several clocks the edges of each step of the trace
//! ```

use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;

use crate::codes::EQV0013;

/// The paths of the files of one run.
#[derive(Debug, Clone)]
pub struct Layout {
    root: PathBuf,
}

impl Layout {
    /// The layout below `run_dir`.
    #[must_use]
    pub fn new(run_dir: &Path) -> Self {
        Self {
            root: run_dir.join("equiv"),
        }
    }

    /// The directory `equiv/` of the run.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `equiv/.sc-equiv-run`: the marker of a folder a run created. Only such a folder is cleared.
    #[must_use]
    pub fn marker(&self) -> PathBuf {
        self.root.join(".sc-equiv-run")
    }

    /// `equiv/verdict.json`.
    #[must_use]
    pub fn verdict(&self) -> PathBuf {
        self.root.join("verdict.json")
    }

    /// `equiv/stats.json`.
    #[must_use]
    pub fn stats(&self) -> PathBuf {
        self.root.join("stats.json")
    }

    /// `equiv/points.tsv`: one row for each claim.
    #[must_use]
    pub fn points(&self) -> PathBuf {
        self.root.join("points.tsv")
    }

    /// `equiv/report.txt`.
    #[must_use]
    pub fn report(&self) -> PathBuf {
        self.root.join("report.txt")
    }

    /// `equiv/cert/model.aig`.
    #[must_use]
    pub fn model(&self) -> PathBuf {
        self.root.join("cert/model.aig")
    }

    /// `equiv/cert/step.aig`: one step of the two designs, for the certificate checker.
    #[must_use]
    pub fn cone_step(&self) -> PathBuf {
        self.root.join("cert/step.aig")
    }

    /// `equiv/cert/step.claims`: what the literals of `step.aig` are.
    #[must_use]
    pub fn cone_claims(&self) -> PathBuf {
        self.root.join("cert/step.claims")
    }

    /// `equiv/cert/cones.cert`: the register map and the proofs.
    #[must_use]
    pub fn cone_certificate(&self) -> PathBuf {
        self.root.join("cert/cones.cert")
    }

    /// `equiv/cert/checker.log`.
    #[must_use]
    pub fn checker_log(&self) -> PathBuf {
        self.root.join("cert/checker.log")
    }

    /// `equiv/cover/cover.aig`.
    #[must_use]
    pub fn cover(&self) -> PathBuf {
        self.root.join("cover/cover.aig")
    }

    /// The trace `k` of the cover, which stands for the cover targets that it names.
    #[must_use]
    pub fn cover_run(&self, k: usize) -> PathBuf {
        self.root.join(format!("cover/run{k}.witness"))
    }

    /// The counterexample of bad `i`.
    #[must_use]
    pub fn cex(&self, i: u32) -> PathBuf {
        self.root.join(format!("cex/b{i}.witness"))
    }

    /// The waveform of the counterexample of bad `i`.
    #[must_use]
    pub fn cex_vcd(&self, i: u32) -> PathBuf {
        self.root.join(format!("cex/b{i}.vcd"))
    }

    /// The clock edges of the counterexample of bad `i`.
    #[must_use]
    pub fn cex_clocks(&self, i: u32) -> PathBuf {
        self.root.join(format!("cex/b{i}.clocks"))
    }
}

/// Writes `bytes` to `path`, creating the directories above it.
///
/// # Errors
///
/// `EQV0013` naming the file (without its directory) and the cause.
pub fn write_file(path: &Path, bytes: &[u8]) -> Result<(), Diagnostic> {
    let fail = |e: std::io::Error| {
        let name = path
            .file_name()
            .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        Diagnostic::new(EQV0013, format!("cannot write {name}: {e}"))
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(fail)?;
    }
    std::fs::write(path, bytes).map_err(fail)
}
