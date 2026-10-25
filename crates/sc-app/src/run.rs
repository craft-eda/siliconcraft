//! `execute`: one run of a flow, from the check to the run directory.
//!
//! The order is fixed: check the flow, load the resume input, check its facts, and only then
//! claim the run directory and build the sinks. A run that fails a check leaves nothing on disk.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::json::canonical_bytes;
use serde::Serialize;

use crate::config::{config_local, config_lock};
use crate::flow::Flow;
use crate::prepare::{RunOptions, prepare};
use crate::registry::Registry;
use crate::rundir::RunDir;
use crate::session::{RunReport, Session, contract_of, facts_text, hash_of};
use crate::sink::jsonl::JsonlSink;
#[cfg(feature = "parquet")]
use crate::sink::parquet::ParquetSink;
use crate::sink::sarif::SarifSink;
use crate::sink::terminal::TerminalSink;
use crate::sink::{Sink, io_error};
use crate::store::{CheckpointStore, Loaded, load_input};

/// Everything one run needs.
pub struct Invocation {
    /// The flow to run.
    pub flow: Flow,
    /// The options: `from`, `to`, `--set`, hermetic mode and the build id.
    pub opts: RunOptions,
    /// The run directory to claim. With `None` the run writes no files: its checkpoints go
    /// to a temporary folder that is removed afterwards.
    pub run_dir: Option<PathBuf>,
    /// The run directory of an earlier run to resume from. It is only read.
    pub input_run: Option<PathBuf>,
    /// Where to write the SARIF log, if anywhere.
    pub sarif: Option<PathBuf>,
    /// The terminal output and whether it uses colour, if the run prints.
    pub terminal: Option<(Box<dyn Write + Send>, bool)>,
}

impl std::fmt::Debug for Invocation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invocation")
            .field("run_dir", &self.run_dir)
            .field("input_run", &self.input_run)
            .field("sarif", &self.sarif)
            .finish_non_exhaustive()
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), Diagnostic> {
    let v = serde_json::to_value(value).map_err(|e| {
        Diagnostic::error(
            sc_api::diag::Code::new("API0002"),
            format!("cannot serialise `{}`: {e}", path.display()),
        )
    })?;
    let mut bytes = canonical_bytes(&v);
    bytes.push(b'\n');
    std::fs::write(path, bytes).map_err(|e| io_error("write", path, &e))
}

/// Loads the input of the first selected step, if it has one, and checks that it records the
/// facts the flow derives for that input step.
fn start_input(
    flow: &Flow,
    inv: &Invocation,
    p: &crate::prepare::Prepared,
) -> Result<Option<Loaded>, Diagnostic> {
    let Some(&first) = p.steps.first() else {
        return Ok(None);
    };
    let Some(j) = flow.steps[first].input else {
        return Ok(None);
    };
    let input = &flow.steps[j].path;
    let loaded = load_input(
        inv.input_run.as_deref(),
        input,
        hash_of(p, flow, j)?,
        &inv.opts.build,
        inv.opts.hermetic,
    )?;
    let want = contract_of(p, flow, j)?;
    if loaded.facts != want {
        return Err(Diagnostic {
            step: Some(input.as_str().to_owned()),
            ..Diagnostic::error(
                crate::codes::FACT_RESUME,
                format!(
                    "the input checkpoint of step `{}` records the facts [{}], but the flow \
                     derives [{}]",
                    input.as_str(),
                    facts_text(loaded.facts),
                    facts_text(want)
                ),
            )
        });
    }
    Ok(Some(loaded))
}

/// Runs a flow.
///
/// The steps are checked and the resume input, if any, is loaded and checked before the run
/// directory is claimed. A run that resumes always writes a new run directory and never
/// writes the input run.
///
/// # Errors
/// The errors of [`prepare`]; `APP0601` if the input run or its checkpoint is missing,
/// `APP0602` if it was written for other knobs, params or input files, `APP0603` under
/// `--hermetic` for another build, and `APP0704` if it records other facts than the flow
/// derives (all of these before any file is created); `APP0501` if the run directory is in
/// use; `IO0002` if a file cannot be written. A failing step is no error: it shows in the
/// report.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the signature takes the registry by value as the plan fixes"
)]
pub fn execute(reg: Arc<Registry>, mut inv: Invocation) -> Result<RunReport, Diagnostic> {
    let p = prepare(&reg, &inv.flow, &inv.opts)?;
    let start = start_input(&inv.flow, &inv, &p)?;
    let mut session = Session::new(Arc::clone(&reg), inv.opts.build.clone())?;
    let mut sinks: Vec<Box<dyn Sink>> = Vec::new();
    if let Some((out, color)) = inv.terminal.take() {
        sinks.push(Box::new(TerminalSink::new(out, color)));
    }
    if let Some(root) = &inv.run_dir {
        let run = RunDir::create(root)?;
        write_json(
            &run.config_lock(),
            &config_lock(&reg, &inv.flow, &p.steps, &p.res, &p.hashes, &p.identity)?,
        )?;
        write_json(&run.config_local(), &config_local(&reg, &p.res))?;
        sinks.push(Box::new(JsonlSink::create(&run.events())?));
        #[cfg(feature = "parquet")]
        sinks.push(Box::new(ParquetSink::create(&run.metrics())?));
        session = session.with_store(Box::new(CheckpointStore::new(
            &run,
            inv.input_run.clone(),
            &inv.opts.build,
            inv.opts.hermetic,
        )));
    }
    if let Some(path) = &inv.sarif {
        let codes = reg.codes().cloned().collect();
        sinks.push(Box::new(SarifSink::create(
            path,
            codes,
            inv.opts.build.clone(),
        )?));
    }
    session.run_prepared(&inv.flow, &p, &inv.opts, start, &mut sinks)
}
