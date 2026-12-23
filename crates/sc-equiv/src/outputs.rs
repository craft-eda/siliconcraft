//! The files a run writes into its run directory.
//!
//! ```text
//! equiv/.sc-equiv-run           the marker of a folder a run created
//! equiv/verdict.json            the verdict (no times, no memory)
//! equiv/stats.json              counts, peak memory, SAT calls, load average
//! equiv/rounds.jsonl            one JSON line per round and phase of the induction loops, appended as they end
//! equiv/register-unmatched.txt the names of the registers the pairing by name left unmatched, netlist runs
//! equiv/drops.tsv              the dropped items of the loops with their provenance, and the kept lemmas
//! equiv/roots.tsv              the roots of the drops with the registers that carry an x in their witness
//! equiv/points.tsv             the claims of the engine `cones` with their register map entries
//! equiv/report.txt              the diagnostics and the counts, for a reader
//! equiv/cert/model.aig          the miter, every bad
//! equiv/cert/witness.aig        the witness of the lemmas
//! equiv/cert/checker.log        the log of the certificate checker
//! equiv/cert/witness-ric3.aig   the certificate of rIC3, when it answered UNSAT
//! equiv/cert/ric3-checker.log   the log of the certificate checker on it
//! equiv/cert/ric3.log           standard error of rIC3, when it ran
//! equiv/cover/cover.aig         the cover model
//! equiv/cover/c<i>.witness      the checked trace of cover target i
//! equiv/cover/run<k>.witness    the same for the targets that it names (engine `cones`)
//! equiv/cex/b<i>.witness        the checked counterexample of bad i
//! equiv/cex/b<i>.vcd            the same trace as a waveform of gold and impl names
//! ```

use std::path::{Path, PathBuf};

use sc_api::diag::Diagnostic;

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

    /// `equiv/rounds.jsonl`: one JSON line per round and per phase of the induction loops,
    /// appended when it ends, so a run that is cut off leaves its rows (`run::row_line`).
    #[must_use]
    pub fn rounds(&self) -> PathBuf {
        self.root.join("rounds.jsonl")
    }

    /// `equiv/points.tsv`: one row for each claim of the engine `cones`.
    #[must_use]
    pub fn points(&self) -> PathBuf {
        self.root.join("points.tsv")
    }

    /// `equiv/report.txt`.
    #[must_use]
    pub fn report(&self) -> PathBuf {
        self.root.join("report.txt")
    }

    /// `equiv/register-unmatched.txt`: the unmatched register bits of both sides by stem, with
    /// the nearby gold stems of each flop stem (netlist runs; bounded, see `sc_equiv_search::regreport`).
    #[must_use]
    pub fn register_unmatched(&self) -> PathBuf {
        self.root.join("register-unmatched.txt")
    }

    /// `equiv/facts.tsv`: the facts of the RTL mapping and the candidates they gave.
    #[must_use]
    pub fn facts(&self) -> PathBuf {
        self.root.join("facts.tsv")
    }

    /// `equiv/drops.tsv`: the items the loops over the paired candidates dropped, with round
    /// and cause, and the lemmas they kept, in literals of `model.aig`.
    #[must_use]
    pub fn drops(&self) -> PathBuf {
        self.root.join("drops.tsv")
    }

    /// `equiv/roots.tsv`: the roots of the drops (the dropped items that no earlier drop
    /// explains), with the registers that carry an x in their witness.
    #[must_use]
    pub fn roots(&self) -> PathBuf {
        self.root.join("roots.tsv")
    }

    /// `equiv/cert/model.aig`.
    #[must_use]
    pub fn model(&self) -> PathBuf {
        self.root.join("cert/model.aig")
    }

    /// `equiv/cert/witness.aig`.
    #[must_use]
    pub fn witness(&self) -> PathBuf {
        self.root.join("cert/witness.aig")
    }

    /// `equiv/cert/step.aig`: one step of the two designs, for the checker of the engine `cones`.
    #[must_use]
    pub fn cone_step(&self) -> PathBuf {
        self.root.join("cert/step.aig")
    }

    /// `equiv/cert/step.claims`: what the literals of `step.aig` are.
    #[must_use]
    pub fn cone_claims(&self) -> PathBuf {
        self.root.join("cert/step.claims")
    }

    /// `equiv/cert/cones.cert`: the register map and the proofs of the engine `cones`.
    #[must_use]
    pub fn cone_certificate(&self) -> PathBuf {
        self.root.join("cert/cones.cert")
    }

    /// `equiv/cert/model-partial.aig`: the cone of influence of the bads of a partial proof in
    /// `model.aig`.
    #[must_use]
    pub fn model_partial(&self) -> PathBuf {
        self.root.join("cert/model-partial.aig")
    }

    /// `equiv/cert/witness-partial.aig`: the witness of a partial proof.
    #[must_use]
    pub fn witness_partial(&self) -> PathBuf {
        self.root.join("cert/witness-partial.aig")
    }

    /// `equiv/cert/checker-partial.log`.
    #[must_use]
    pub fn checker_partial_log(&self) -> PathBuf {
        self.root.join("cert/checker-partial.log")
    }

    /// `equiv/cert/checker.log`.
    #[must_use]
    pub fn checker_log(&self) -> PathBuf {
        self.root.join("cert/checker.log")
    }

    /// `equiv/cert/witness-ric3.aig`: where rIC3 writes its certificate or witness.
    #[must_use]
    pub fn ric3_witness(&self) -> PathBuf {
        self.root.join("cert/witness-ric3.aig")
    }

    /// `equiv/cert/ric3-checker.log`.
    #[must_use]
    pub fn ric3_checker_log(&self) -> PathBuf {
        self.root.join("cert/ric3-checker.log")
    }

    /// `equiv/cert/ric3.log`.
    #[must_use]
    pub fn ric3_log(&self) -> PathBuf {
        self.root.join("cert/ric3.log")
    }

    /// `equiv/cover/cover.aig`.
    #[must_use]
    pub fn cover(&self) -> PathBuf {
        self.root.join("cover/cover.aig")
    }

    /// The trace of cover target `i`.
    #[must_use]
    pub fn cover_trace(&self, i: u32) -> PathBuf {
        self.root.join(format!("cover/c{i}.witness"))
    }

    /// The trace `k` of the engine `cones`, which stands for the cover targets that it names.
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
