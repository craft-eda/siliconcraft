//! `cargo xtask frontend corpus`: the RTL corpus of `bench/frontend` through the frontend.
//!
//! - `ibex.toml` and `epfl.toml` are manifests: a nix input `root` (`SC_IBEX`, `SC_EPFL`),
//!   the shared `[rtl]` settings and one `[[design]]` per design. The paths are relative to the
//!   root; a path that starts with `BENCH/` is under `bench/frontend`. The files are read by
//!   `read` with the roots `IBEX=$SC_IBEX` (and so on) and `BENCH=<repo>/bench/frontend`,
//!   so the logical paths are the same on every machine.
//! - `sv-tests.tsv` lists the tests that the selection rule ([`selected`]) picks from
//!   `$SC_SV_TESTS` and the outcome that each must have: `ok` or the first error code.
//!
//! Every design runs through the commands `read` and `elaborate` of an
//! [`sc_app::session::Session`] with the pinned worker, and the manifest designs run twice. The
//! sizes that the limits bound are measured on a second path: the exchange of the same request
//! is read and lowered with `frontend.array_warn_bits` 0, so that every array is reported, and
//! the peaks of the lowering are read from the result.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use sc_api::diag::{Diagnostic, Location, Severity};
use sc_api::event::{Event, EventBody};
use sc_api::knob::KnobValue;
use sc_app::Registry;
use sc_app::flow::Flow;
use sc_app::prepare::{RunOptions, prepare};
use sc_app::session::Session;
use sc_app::sink::Sink;
use sc_cmd_base::BuildId;
use sc_db::Extension as _;
use sc_db::checkpoint::CHUNK_ROWS;
use sc_frontend::exchange::MAX_EXCHANGE_BYTES;
use sc_frontend::exchange::bundle::SlangOptions;
use sc_frontend::lower::{LowerOptions, MAX_SPLIT_BITS, Peaks, lower};
use sc_frontend::rtl::{RTL, Rtl};
use sc_word::{OpKind, VerifyOptions, WORD, WordIr, verify};
use sc_worker::Workers;
use serde::Deserialize;

use crate::frontend::Worker;

/// The directory of the corpus manifests, relative to the workspace root.
const BENCH_DIR: &str = "bench/frontend";
/// The nix input roots: the environment variable and the logical root name of its files.
const ROOTS: [(&str, &str); 4] = [
    ("SC_IBEX", "IBEX"),
    ("SC_EPFL", "EPFL"),
    ("SC_SV_TESTS", "SVTESTS"),
    ("SC_COMMON_CELLS", "COMMON_CELLS"),
];
/// The one library a manifest design can name (`$SC_SKY130_HD`).
const LIBRARY: &str = "sky130_hd";
/// The chapters of IEEE 1800-2023 whose constructs the frontend supports: lexical conventions,
/// data types, aggregate types, procedures, assignments, operators, procedural programming,
/// tasks and functions, compiler directives, modules and packages (the chapters of the
/// directories `chapter-N` of sv-tests).
const CHAPTERS: [u32; 11] = [5, 6, 7, 9, 10, 11, 12, 13, 22, 23, 26];

/// The designs of the corpus.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Design {
    /// The `small` configuration of Ibex, both entries of `ibex.toml`.
    Ibex,
    /// The `small` configuration of Ibex with the library clock gate (the pinned design).
    IbexSmallIcg,
    /// The gray-coded clock domain crossing FIFO of `common_cells` (the pinned design).
    CdcFifoGray,
    /// The 20 Verilog circuits of the EPFL suite.
    Epfl,
    /// The sv-tests subset.
    SvTests,
}

// ---------------------------------------------------------------------------------------
// Manifests

/// A manifest file: `root`, the shared `[rtl]` settings and the designs.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    /// The environment variable of the nix input that holds the files.
    pub root: String,
    /// The tier of the corpus the designs belong to.
    pub tier: String,
    /// The settings that every design shares.
    pub rtl: RtlSettings,
    /// The designs.
    pub design: Vec<Entry>,
}

/// The shared RTL settings.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RtlSettings {
    /// The language of the sources.
    pub format: String,
    /// The top modules.
    pub top: Vec<String>,
    /// `single` or `per_file`.
    pub compilation_unit: String,
    /// Sources that every design reads before its own.
    #[serde(default)]
    pub sources: Vec<String>,
    /// Headers that every design can include.
    #[serde(default)]
    pub headers: Vec<String>,
    /// The include directories.
    #[serde(default)]
    pub include_dirs: Vec<String>,
    /// The macro definitions, `NAME` or `NAME=VALUE`.
    #[serde(default)]
    pub defines: Vec<String>,
    /// The parameter overrides of the top modules.
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
}

/// One design of a manifest.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    /// The stable name of the design in reports.
    pub id: String,
    /// Free text for filtering.
    #[serde(default)]
    pub tags: Vec<String>,
    /// The top modules, in place of the shared ones.
    pub top: Option<Vec<String>>,
    /// The source files, after the shared ones.
    pub sources: Vec<String>,
    /// The header files, after the shared ones.
    #[serde(default)]
    pub headers: Vec<String>,
    /// The library the design instantiates cells of (`sky130_hd`); it is loaded before
    /// `read`, so the cells become library modules.
    pub library: Option<String>,
}

/// The logical name of the root whose environment variable is `var`.
pub(crate) fn root_name(var: &str) -> Option<&'static str> {
    ROOTS.iter().find(|(v, _)| *v == var).map(|(_, n)| *n)
}

impl Manifest {
    /// Parses a manifest and checks its root and its settings.
    pub(crate) fn parse(text: &str) -> Result<Manifest> {
        let m: Manifest = toml::from_str(text).context("parsing the manifest")?;
        if root_name(&m.root).is_none() {
            bail!(
                "root `{}` is none of {}",
                m.root,
                ROOTS.map(|(v, _)| v).join(", ")
            );
        }
        if m.rtl.compilation_unit != "single" && m.rtl.compilation_unit != "per_file" {
            bail!(
                "compilation_unit `{}` is neither `single` nor `per_file`",
                m.rtl.compilation_unit
            );
        }
        if !matches!(m.tier.as_str(), "gate" | "nightly" | "weekly") {
            bail!("tier `{}` is none of gate, nightly, weekly", m.tier);
        }
        if !matches!(m.rtl.format.as_str(), "sv" | "verilog") {
            bail!("format `{}` is neither `sv` nor `verilog`", m.rtl.format);
        }
        if m.rtl.top.is_empty() {
            bail!("the manifest names no top module");
        }
        if m.design.is_empty() {
            bail!("the manifest holds no design");
        }
        let mut seen = BTreeSet::new();
        for d in &m.design {
            if !seen.insert(d.id.as_str()) {
                bail!("design `{}` appears twice", d.id);
            }
            if m.rtl.sources.is_empty() && d.sources.is_empty() {
                bail!("design `{}` has no sources", d.id);
            }
            if let Some(lib) = d.library.as_deref().filter(|l| *l != LIBRARY) {
                bail!("design `{}`: library `{lib}` is not `{LIBRARY}`", d.id);
            }
        }
        Ok(m)
    }
}

/// A job for the commands: host paths, roots and settings.
#[derive(Debug, Clone)]
pub(crate) struct Job {
    pub sources: Vec<PathBuf>,
    pub headers: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    pub defines: Vec<String>,
    pub roots: Vec<String>,
    pub unit: String,
    pub top: Vec<String>,
    pub parameters: Vec<String>,
    /// The knobs to set, as `--set` does, in order.
    pub knobs: Vec<(String, KnobValue)>,
    /// The library to load before `read`.
    pub library: Option<String>,
    /// The target VHDL library passed to `read` (`library`), if any.
    pub vhdl_library: Option<String>,
}

impl Job {
    /// The parameters of the `read` step for this job.
    pub(crate) fn read_params(&self) -> serde_json::Value {
        let paths = |v: &[PathBuf]| -> Vec<String> {
            v.iter().map(|p| p.to_string_lossy().into_owned()).collect()
        };
        let mut read = serde_json::json!({
            "sources": paths(&self.sources),
            "headers": paths(&self.headers),
            "include_dirs": paths(&self.include_dirs),
            "defines": self.defines,
            "roots": self.roots,
        });
        if !self.unit.is_empty() {
            read["compilation_unit"] = serde_json::Value::String(self.unit.clone());
        }
        if let Some(lib) = &self.vhdl_library {
            read["library"] = serde_json::Value::String(lib.clone());
        }
        read
    }
}

/// The directory `bench/reference` that `REF/` names, beside the frontend corpus `bench`.
fn reference_dir(bench: &Path) -> PathBuf {
    bench.parent().unwrap_or(bench).join("reference")
}

/// The host path of `entry`: under `bench` when it starts with `BENCH/`, under `bench/reference`
/// when it starts with `REF/`, else under `root`.
pub(crate) fn host_path(root: &Path, bench: &Path, entry: &str) -> PathBuf {
    if let Some(rest) = entry.strip_prefix("BENCH/") {
        bench.join(rest)
    } else if let Some(rest) = entry.strip_prefix("REF/") {
        reference_dir(bench).join(rest)
    } else {
        root.join(entry)
    }
}

/// A design of a manifest, ready to run.
pub(crate) struct Planned {
    pub(crate) id: String,
    pub(crate) tags: Vec<String>,
    pub(crate) job: Job,
    /// The sources from `BENCH/`, which stand in for files of the design.
    pub(crate) stand_ins: Vec<String>,
}

/// The jobs of the designs of `m`.
pub(crate) fn manifest_jobs(m: &Manifest, name: &str, root: &Path, bench: &Path) -> Vec<Planned> {
    let roots = vec![
        format!("{name}={}", root.display()),
        format!("BENCH={}", bench.display()),
        format!("REF={}", reference_dir(bench).display()),
    ];
    let parameters: Vec<String> = m
        .rtl
        .parameters
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    m.design
        .iter()
        .map(|d| {
            let entries: Vec<&String> = m.rtl.sources.iter().chain(&d.sources).collect();
            let stand_ins = entries
                .iter()
                .filter(|e| e.starts_with("BENCH/"))
                .map(|e| (*e).clone())
                .collect();
            let job = Job {
                sources: entries.iter().map(|e| host_path(root, bench, e)).collect(),
                headers: m
                    .rtl
                    .headers
                    .iter()
                    .chain(&d.headers)
                    .map(|e| host_path(root, bench, e))
                    .collect(),
                include_dirs: m
                    .rtl
                    .include_dirs
                    .iter()
                    .map(|e| host_path(root, bench, e))
                    .collect(),
                defines: m.rtl.defines.clone(),
                roots: roots.clone(),
                unit: m.rtl.compilation_unit.clone(),
                top: d.top.clone().unwrap_or_else(|| m.rtl.top.clone()),
                parameters: parameters.clone(),
                library: d.library.clone(),
                vhdl_library: None,
                knobs: Vec::new(),
            };
            Planned {
                id: d.id.clone(),
                tags: d.tags.clone(),
                job,
                stand_ins,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------------------
// Running a job through the commands

/// What a flow run left.
pub(crate) struct Run {
    /// The diagnostics of the events, in order.
    pub diags: Vec<Diagnostic>,
    /// Whether every step ended well.
    pub ok: bool,
    /// The Word IR, when `elaborate` ran to the end.
    pub word: Option<Word>,
    /// The RTL of the design.
    pub(crate) rtl: Option<Rtl>,
}

/// The Word IR of a run: its text and the counts of its ops.
pub(crate) struct Word {
    /// The encoded sections of the `word` extension: name, rows and every chunk.
    pub bytes: Vec<u8>,
    pub summary: Summary,
    pub verify_errors: Vec<String>,
    /// The text round trip, when it was asked for: the bytes of the text and the time it took,
    /// or what is wrong.
    pub text: Option<Result<(usize, Duration), String>>,
}

/// The counts of a Word IR.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Summary {
    pub modules: u64,
    /// The modules among them that are library cells.
    pub library: u64,
    pub ops: u64,
    pub registers: u64,
    pub latches: u64,
}

/// A sink that keeps the diagnostics.
struct Collect(Arc<Mutex<Vec<Diagnostic>>>);

impl Sink for Collect {
    fn events(&mut self, events: &[Event]) -> Result<(), Diagnostic> {
        if let Ok(mut v) = self.0.lock() {
            for e in events {
                if let EventBody::Diagnostic { diagnostic, .. } = &e.body {
                    v.push((**diagnostic).clone());
                }
            }
        }
        Ok(())
    }
}

/// Prints `ir` as text, reads the text back and compares: the IR must have the same live
/// structure and print to the same bytes. The answer is the size of the text and the time, or
/// the difference.
///
/// The cost is linear in the size of the text, plus `n log n` for the string pools and `v log v`
/// for the names of the reader. The memory is the text, the token list and syntax tree of the
/// reader, the IR it builds (the first build is freed before the second) and the two copies
/// of `structurally_equal`.
#[allow(clippy::disallowed_methods, reason = "a timing report, not a result")]
fn text_round_trip(ir: &WordIr, design: &sc_db::Design) -> Result<(usize, Duration), String> {
    let start = Instant::now();
    let text = sc_word::print(ir, design);
    if text.len() > sc_word::MAX_TEXT_BYTES {
        return Err(format!(
            "the text form has {} bytes, more than the {} that the reader takes",
            text.len(),
            sc_word::MAX_TEXT_BYTES
        ));
    }
    let mut db = sc_db::Db::new();
    let mut txn = db.begin();
    let again = match sc_word::parse(&text, "corpus", &mut txn) {
        Ok((again, _)) => again,
        Err(d) => {
            let first = d.first().map_or_else(String::new, |d| {
                format!("{} {}", d.code().as_str(), d.message)
            });
            return Err(format!("the text form does not read back: {first}"));
        }
    };
    let _ = txn.commit("parse");
    if !sc_word::text::structurally_equal(ir, &again) {
        return Err("the text form reads back as a different Word IR".into());
    }
    if sc_word::print(&again, &db.snapshot().design) != text {
        return Err("the text form does not print back to itself".into());
    }
    Ok((text.len(), start.elapsed()))
}

/// The bytes of the sections that the checkpoint of `ir` would hold.
fn word_bytes(ir: &WordIr) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for sec in ir.sections().map_err(|e| anyhow!("word sections: {e:?}"))? {
        out.extend_from_slice(sec.name.as_bytes());
        out.extend_from_slice(&sec.rows.to_le_bytes());
        let chunks = usize::try_from(sec.rows.div_ceil(u64::from(CHUNK_ROWS)))?;
        for i in 0..chunks {
            out.extend((sec.chunk)(i));
        }
    }
    Ok(out)
}

/// The counts of `ir`.
fn summarize(ir: &WordIr) -> Summary {
    let mut s = Summary::default();
    for m in ir.modules() {
        s.modules += 1;
        s.library += u64::from(ir.is_library(m));
        for op in ir.ops_of(m) {
            s.ops += 1;
            match ir.op_kind(op) {
                OpKind::Reg => s.registers += 1,
                OpKind::Latch => s.latches += 1,
                _ => {}
            }
        }
    }
    s
}

/// The command that runs one stage of `synthesize` alone: `synthesize:<stage>`. The stages are
/// not commands; [`step_text`] writes this form as `synthesize` with the window `from = <stage>,
/// to = <stage>`, and the printed output of such a step is the output of the stage
/// (`pulp/step_output.rs`).
pub(crate) const STAGE_PREFIX: &str = "synthesize:";

/// The `[[step]]` text of one step.
pub(crate) fn step_text(path: &str, command: &str, params: &serde_json::Value) -> Result<String> {
    let window;
    let (command, params) = if let Some(stage) = command.strip_prefix(STAGE_PREFIX) {
        let mut w = serde_json::json!({"from": stage, "to": stage});
        // The parameters of the step besides the window (`scan`, `scan_ports`).
        if let (Some(extra), Some(win)) = (params.as_object(), w.as_object_mut()) {
            for (k, v) in extra {
                win.insert(k.clone(), v.clone());
            }
        }
        window = w;
        ("synthesize", &window)
    } else {
        (command, params)
    };
    let params = toml::Value::try_from(params).context("step parameters")?;
    Ok(format!(
        "[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {params}\n"
    ))
}

/// What runs jobs: the registry and the pinned workers.
pub(crate) struct Runner {
    reg: Arc<Registry>,
    workers: Workers,
    /// The compiled library, built on first use into `dir`.
    sclib: std::sync::OnceLock<PathBuf>,
    dir: tempfile::TempDir,
}

impl Runner {
    pub(crate) fn new() -> Result<Runner> {
        let reg = Registry::standard(&BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false))
            .map_err(|d| anyhow!("registry: {}", d.message))?;
        let workers = Workers::from_env().map_err(|d| anyhow!("workers: {}", d.message))?;
        Ok(Runner {
            reg: Arc::new(reg),
            workers,
            sclib: std::sync::OnceLock::new(),
            dir: tempfile::tempdir()?,
        })
    }

    /// The library set of `job` at the `tt` corner, none when the job names no library.
    fn libset(&self, job: &Job) -> Result<Option<sc_db::LibSet>> {
        if job.library.is_none() {
            return Ok(None);
        }
        let path = self.library()?.display().to_string();
        let libs =
            sc_db::LibSet::load("tt", &[path]).map_err(|d| anyhow!("loading the library: {d}"))?;
        Ok(Some(libs))
    }

    /// The compiled sky130 hd library (`$SC_SKY130_HD`), built once per run of the command.
    fn library(&self) -> Result<&Path> {
        if let Some(p) = self.sclib.get() {
            return Ok(p);
        }
        let hd = input_dir("SC_SKY130_HD")?;
        let (tech, cells) = crate::ref_designs::sky130_lefs()?;
        let out = self.dir.path().join("sky130_fd_sc_hd.sclib");
        sc_libbuild::build_files(
            &hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            &tech,
            &[cells],
            &out,
            &sc_libbuild::FitKnobs::default(),
            env!("CARGO_PKG_VERSION"),
        )
        .map_err(|d| {
            anyhow!(
                "building the library: {}",
                d.iter()
                    .map(|d| format!("{} {}", d.code().as_str(), d.message))
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        })?;
        Ok(self.sclib.get_or_init(|| out))
    }

    /// Runs `read` and `elaborate` for `job`.
    pub(crate) fn run(&self, job: &Job) -> Result<Run> {
        self.run_checked(job, false)
    }

    /// Runs `read` only; `Run::rtl` holds the RTL.
    pub(crate) fn read(&self, job: &Job) -> Result<Run> {
        self.run_with(job, false, &Macros::read_only())
    }

    /// Like `run`, with the macro libraries loaded and the black boxes passed to
    /// `elaborate`.
    pub(crate) fn run_with_macros(&self, job: &Job, macros: &Macros) -> Result<Run> {
        self.run_with(job, false, macros)
    }

    /// Like `run`; with `text_check` the Word IR is also printed as text, read back and
    /// compared (`text_round_trip`).
    pub(crate) fn run_checked(&self, job: &Job, text_check: bool) -> Result<Run> {
        self.run_with(job, text_check, &Macros::default())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the flow text, the run and the Word IR in one sequence"
    )]
    fn run_with(&self, job: &Job, text_check: bool, macros: &Macros) -> Result<Run> {
        let read = job.read_params();
        let mut elaborate = serde_json::json!({"top": job.top, "parameters": job.parameters});
        if !macros.black_boxes.is_empty() {
            elaborate["black_boxes"] = serde_json::Value::Array(macros.black_boxes.clone());
        }
        let mut text = String::new();
        let mut sclibs: Vec<String> = Vec::new();
        if let Some(lib) = &job.library {
            if lib != LIBRARY {
                bail!("library `{lib}` is not `{LIBRARY}`");
            }
            sclibs.push(self.library()?.to_string_lossy().into_owned());
        }
        sclibs.extend(
            macros
                .sclibs
                .iter()
                .map(|p| p.to_string_lossy().into_owned()),
        );
        if !sclibs.is_empty() {
            let load = serde_json::json!({"corner": "tt", "sclib": sclibs});
            text += &step_text("load", "lib.load", &load)?;
        }
        text += &step_text("read", "read", &read)?;
        if !macros.read_only {
            text += &step_text("elaborate", "elaborate", &elaborate)?;
        }
        let flow = Flow::parse(&text, "corpus.toml", &self.reg)
            .map_err(|d| anyhow!("flow: {}", d.message))?;
        let build = BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false);
        // The benchmarks run the self-checks of our own work (`run.self_check`, off in
        // production), unless the job sets the knob itself.
        let mut set = job.knobs.clone();
        if !set.iter().any(|(k, _)| k == "run.self_check") {
            set.push(("run.self_check".to_owned(), KnobValue::Bool(true)));
        }
        let opts = RunOptions {
            from: None,
            to: None,
            set,
            hermetic: false,
            python: false,
            build: build.clone(),
            workers: self.workers.clone(),
        };
        let prepared =
            prepare(&self.reg, &flow, &opts).map_err(|d| anyhow!("prepare: {}", d.message))?;
        let mut session = Session::new(Arc::clone(&self.reg), build, &self.workers)
            .map_err(|d| anyhow!("session: {}", d.message))?;
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut sinks: Vec<Box<dyn Sink>> = vec![Box::new(Collect(Arc::clone(&seen)))];
        let report = session
            .run_prepared(&flow, &prepared, &opts, None, &mut sinks)
            .map_err(|d| anyhow!("run: {}", d.message))?;
        let diags = seen.lock().map_err(|_| anyhow!("poisoned"))?.clone();
        let snap = session.db().snapshot();
        let word = snap
            .design
            .ext::<WordIr>(&WORD)
            .map(|ir| -> Result<Word> {
                let report = verify(ir, &snap.design.dp_regions, &VerifyOptions::structural(0));
                let verify_errors: Vec<String> = report
                    .diags
                    .iter()
                    .filter(|d| d.severity() == Severity::Error)
                    .map(|d| format!("{} {}", d.code().as_str(), d.message))
                    .collect();
                let text = (text_check && verify_errors.is_empty())
                    .then(|| text_round_trip(ir, &snap.design));
                Ok(Word {
                    bytes: word_bytes(ir)?,
                    summary: summarize(ir),
                    verify_errors,
                    text,
                })
            })
            .transpose()?;
        let rtl = snap.design.ext::<Rtl>(&RTL).cloned();
        Ok(Run {
            diags,
            ok: report.ok,
            word,
            rtl,
        })
    }
}

/// The macro libraries and black boxes of a run (`bench corpus elaborate` with views).
#[derive(Default)]
pub(crate) struct Macros {
    /// The compiled libraries of the views, for `lib.load`.
    pub sclibs: Vec<PathBuf>,
    /// The `black_boxes` entries of `elaborate`.
    pub black_boxes: Vec<serde_json::Value>,
    /// Stop after `read`.
    pub read_only: bool,
}

impl Macros {
    fn read_only() -> Macros {
        Macros {
            read_only: true,
            ..Macros::default()
        }
    }
}

/// The first error code of `diags`, or `None`.
fn first_error(diags: &[Diagnostic]) -> Option<String> {
    diags
        .iter()
        .find(|d| d.severity() == Severity::Error)
        .map(|d| d.code().as_str().to_owned())
}

// ---------------------------------------------------------------------------------------
// Measuring

/// The sizes that the limits bound, for one design.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Measure {
    /// The bytes of the exchange the worker wrote.
    pub exchange_bytes: u64,
    /// The peaks of the lowering.
    pub peaks: Peaks,
    /// The storage of every array, as `(name, bits)`.
    pub arrays: Vec<(String, u64)>,
    /// The best of three lowering times, with `--time`. Never part of the report.
    pub lower_time: Option<Duration>,
    /// The evaluator time on the largest module, with `--time`. Never part of the report.
    pub eval_time: Option<EvalTime>,
}

/// The time of `sc_word::Evaluator` on the module of a design with the most live ops.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EvalTime {
    /// The module name.
    pub module: String,
    /// Its live ops.
    pub ops: usize,
    /// The best of three preparations.
    pub prepare: Duration,
    /// The best of three runs of `EVAL_PATTERNS` patterns, divided by the pattern count.
    pub per_pattern: Duration,
}

impl EvalTime {
    /// The line of `--time` for design `id`.
    fn line(&self, id: &str) -> String {
        format!(
            "{id}\t{}\t{}\t{:.3}\t{:.1}\n",
            self.module,
            self.ops,
            self.prepare.as_secs_f64() * 1e3,
            self.per_pattern.as_secs_f64() * 1e6
        )
    }
}

/// The patterns of one timed run of the evaluator.
const EVAL_PATTERNS: u32 = 64;

/// Times the evaluator on the largest ordinary module of `ir`: preparation, and evaluation of
/// `EVAL_PATTERNS` patterns of pseudo-random free values (a fixed splitmix64 stream), best of
/// three. A timing report for `--time`, not a result.
#[allow(clippy::disallowed_methods, reason = "a timing report, not a result")]
fn time_eval(ir: &WordIr) -> Result<Option<EvalTime>> {
    let Some(m) = ir
        .modules()
        .into_iter()
        .filter(|m| !ir.is_library(*m))
        .max_by_key(|m| (ir.ops_of(*m).len(), std::cmp::Reverse(*m)))
    else {
        return Ok(None);
    };
    let ops = ir.ops_of(m);
    let sources: Vec<sc_word::ValueId> = ops
        .iter()
        .filter(|o| {
            matches!(
                ir.op_kind(**o),
                OpKind::Input | OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Inst
            )
        })
        .flat_map(|o| ir.op_results(*o).map(sc_word::ValueId::new))
        .collect();
    let mut seed = 0x5eed_u64;
    let mut next = || {
        seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = seed;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let patterns: Vec<Vec<(sc_word::ValueId, sc_word::Bits)>> = (0..EVAL_PATTERNS)
        .map(|_| {
            sources
                .iter()
                .map(|v| {
                    let w = ir.value_width(*v);
                    let words: Vec<u32> = (0..w.div_ceil(32))
                        .map(|i| {
                            let x = u32::try_from(next() >> 32).unwrap_or(0);
                            let rest = w - 32 * i;
                            if rest < 32 { x & ((1 << rest) - 1) } else { x }
                        })
                        .collect();
                    sc_word::Bits::from_words(w, &words).map(|b| (*v, b))
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(|d| anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let fail = |d: Diagnostic| anyhow!("evaluator: {}: {}", d.code().as_str(), d.message);
    let mut prepare = Duration::MAX;
    let mut run = Duration::MAX;
    for _ in 0..3 {
        let t = Instant::now();
        let ev = sc_word::Evaluator::new(ir, m).map_err(fail)?;
        prepare = prepare.min(t.elapsed());
        let t = Instant::now();
        for p in &patterns {
            ev.eval(p).map_err(fail)?;
        }
        run = run.min(t.elapsed());
    }
    Ok(Some(EvalTime {
        module: ir.module_name(m).to_owned(),
        ops: ops.len(),
        prepare,
        per_pattern: run / EVAL_PATTERNS,
    }))
}

/// The best of three runs of `lower` on `ex`. A timing report for `--time`, not a result.
#[allow(clippy::disallowed_methods, reason = "a timing report, not a result")]
fn best_of_three(
    ex: &sc_frontend::exchange::Exchange,
    opts: &LowerOptions,
    libs: Option<&sc_db::LibSet>,
) -> Duration {
    (0..3)
        .map(|_| {
            let t = Instant::now();
            let _ = lower(ex, opts, libs);
            t.elapsed()
        })
        .min()
        .unwrap_or_default()
}

/// Elaborates and lowers the request of `rtl` on the second path.
fn measure(
    worker: &Worker,
    rtl: &Rtl,
    job: &Job,
    libs: Option<&sc_db::LibSet>,
    time: bool,
) -> Result<Measure> {
    let params: Vec<(String, String)> = job
        .parameters
        .iter()
        .filter_map(|p| p.split_once('='))
        .map(|(n, v)| (n.to_owned(), v.to_owned()))
        .collect();
    let bytes = worker.elaborate(&sc_frontend::slang::request(
        rtl,
        &job.top,
        &params,
        &SlangOptions::default(),
    ))?;
    let ex = sc_frontend::exchange::read(&bytes)
        .map_err(|d| anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let opts = LowerOptions {
        array_warn_bits: 0,
        ..LowerOptions::defaults()
    };
    let lowered = lower(&ex, &opts, libs).map_err(|d| {
        anyhow!(
            "lowering: {}",
            first_error(&d).unwrap_or_else(|| "failed".into())
        )
    })?;
    let lower_time = time.then(|| best_of_three(&ex, &opts, libs));
    let eval_time = if time { time_eval(&lowered.ir)? } else { None };
    let mut arrays = Vec::new();
    for d in &lowered.diags {
        if d.code().as_str() != "RTL0212" {
            continue;
        }
        let var = d.payload["variable"].as_str().unwrap_or("?");
        let bits = d.payload["bits"].as_u64().unwrap_or(0);
        let file = d.locations.iter().find_map(|l| match l {
            Location::Span { file, .. } => Some(file.as_str()),
            Location::Object { .. } => None,
        });
        let name = match file {
            Some(f) => format!("{var} ({f})"),
            None => var.to_owned(),
        };
        arrays.push((name, bits));
    }
    Ok(Measure {
        exchange_bytes: bytes.len() as u64,
        peaks: lowered.peaks,
        arrays,
        lower_time,
        eval_time,
    })
}

// ---------------------------------------------------------------------------------------
// The result and the report

/// What one design gave.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct DesignResult {
    pub id: String,
    pub summary: Summary,
    pub measure: Measure,
    /// The folded notes: construct (`context/name`) or code to the number of uses.
    pub notes: BTreeMap<String, u64>,
    /// The folded warnings, by code.
    pub warnings: BTreeMap<String, u64>,
    /// The paths of the stand-in files used.
    pub stand_ins: Vec<String>,
    /// The tags of the design.
    pub tags: Vec<String>,
}

/// The diagnostics of `diags` with severity `sev`, folded: a construct diagnostic by
/// `code context/name` with its count, any other by code.
fn folded(diags: &[Diagnostic], sev: Severity) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for d in diags.iter().filter(|d| d.severity() == sev) {
        let key = match (
            d.payload["context"].as_str(),
            d.payload["construct"].as_str(),
        ) {
            (Some(c), Some(n)) => format!("{} {c}/{n}", d.code().as_str()),
            _ => d.code().as_str().to_owned(),
        };
        let count = d.payload["count"].as_u64().unwrap_or(1);
        *out.entry(key).or_insert(0) += count;
    }
    out
}

/// The smallest power of two that is at least `n` (1 for 0).
pub(crate) fn pow2_ceil(n: u64) -> u64 {
    n.max(1).next_power_of_two()
}

/// The report of the manifest designs: one line each, the notes by construct and the arrays.
/// Deterministic: sorted, no times and no paths.
pub(crate) fn design_report(results: &[DesignResult]) -> String {
    let mut out = String::new();
    for r in results {
        let _ = writeln!(
            out,
            "{} [{}]: {} modules{}, {} ops, {} registers, {} latches; exchange {} bytes; unrolled {} iterations, {} calls; split set {} bits; {} arrays",
            r.id,
            r.tags.join(", "),
            r.summary.modules,
            if r.summary.library == 0 {
                String::new()
            } else {
                format!(" ({} library)", r.summary.library)
            },
            r.summary.ops,
            r.summary.registers,
            r.summary.latches,
            r.measure.exchange_bytes,
            r.measure.peaks.iterations,
            r.measure.peaks.calls,
            r.measure.peaks.split_bits,
            r.measure.arrays.len(),
        );
        for s in &r.stand_ins {
            let _ = writeln!(out, "  stand-in source: {s}");
        }
    }
    let mut notes: BTreeMap<&str, u64> = BTreeMap::new();
    for r in results {
        for (k, v) in &r.notes {
            *notes.entry(k).or_insert(0) += v;
        }
    }
    let mut warnings: BTreeMap<&str, u64> = BTreeMap::new();
    for r in results {
        for (k, v) in &r.warnings {
            *warnings.entry(k).or_insert(0) += v;
        }
    }
    for (label, map) in [("notes by construct", &notes), ("warnings", &warnings)] {
        if map.is_empty() {
            let _ = writeln!(out, "{label}: none");
        } else {
            let _ = writeln!(out, "{label}:");
            for (k, v) in map {
                let _ = writeln!(out, "  {k}: {v}");
            }
        }
    }
    let mut arrays: Vec<(&str, &str, u64)> = results
        .iter()
        .flat_map(|r| {
            r.measure
                .arrays
                .iter()
                .map(move |(n, b)| (r.id.as_str(), n.as_str(), *b))
        })
        .collect();
    arrays.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(b.0)).then(a.1.cmp(b.1)));
    if arrays.is_empty() {
        out.push_str("arrays: none\n");
    } else {
        out.push_str("arrays (storage in bits):\n");
        for (id, name, bits) in arrays {
            let _ = writeln!(out, "  {id} {name}: {bits}");
        }
    }
    out
}

/// The largest values over the measures, each with the design that holds it.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Largest {
    pub iterations: (u64, String),
    pub calls: (u64, String),
    pub split_bits: (u64, String),
    pub exchange_bytes: (u64, String),
    pub array_bits: (u64, String),
}

impl Largest {
    /// Takes the values of `m`, found in design `id`. The first design with the largest value
    /// is kept.
    pub(crate) fn take(&mut self, id: &str, m: &Measure) {
        let max_array = m.arrays.iter().map(|(_, b)| *b).max().unwrap_or(0);
        for (slot, v) in [
            (&mut self.iterations, m.peaks.iterations),
            (&mut self.calls, m.peaks.calls),
            (&mut self.split_bits, m.peaks.split_bits),
            (&mut self.exchange_bytes, m.exchange_bytes),
            (&mut self.array_bits, max_array),
        ] {
            if v > slot.0 {
                *slot = (v, id.to_owned());
            }
        }
    }

    /// The lines of the report.
    pub(crate) fn report(&self, label: &str) -> String {
        let mut out = String::new();
        let line = |what: &str, s: &(u64, String)| {
            if s.1.is_empty() {
                format!("  largest {what}: 0\n")
            } else {
                format!("  largest {what}: {} ({})\n", s.0, s.1)
            }
        };
        let _ = writeln!(out, "{label}:");
        out.push_str(&line("loop iterations of one procedure", &self.iterations));
        out.push_str(&line("inlined calls of one procedure", &self.calls));
        out.push_str(&line("split cycle in result bits", &self.split_bits));
        out.push_str(&line("exchange in bytes", &self.exchange_bytes));
        out.push_str(&line("array storage in bits", &self.array_bits));
        out
    }
}

// ---------------------------------------------------------------------------------------
// The manifest designs

/// Runs the designs of one manifest: two runs each, equal Word IR, a clean verifier.
fn run_manifest(
    runner: &Runner,
    worker: &Worker,
    root: &Path,
    bench: &Path,
    file: &str,
    only_id: Option<&str>,
    time: bool,
) -> Result<Vec<DesignResult>> {
    let text =
        std::fs::read_to_string(bench.join(file)).with_context(|| format!("reading {file}"))?;
    let m = Manifest::parse(&text).with_context(|| file.to_owned())?;
    let name = root_name(&m.root).with_context(|| format!("{file}: root {}", m.root))?;
    let mut results = Vec::new();
    let mut failures = Vec::new();
    for Planned {
        id,
        tags,
        job,
        stand_ins,
    } in manifest_jobs(&m, name, root, bench)
        .into_iter()
        .filter(|p| only_id.is_none_or(|i| p.id == i))
    {
        let first = runner
            .run_checked(&job, true)
            .with_context(|| format!("design {id}, first run"))?;
        if !first.ok || first.word.is_none() {
            let errors: Vec<String> = first
                .diags
                .iter()
                .filter(|d| d.severity() == Severity::Error)
                .take(15)
                .map(|d| format!("{} {}", d.code().as_str(), d.message))
                .collect();
            failures.push(format!("{id}: did not elaborate: {}", errors.join("; ")));
            continue;
        }
        let (Some(word), Some(rtl)) = (&first.word, &first.rtl) else {
            failures.push(format!("{id}: no Word IR or RTL in the design"));
            continue;
        };
        // The warnings of slang itself (`RTL0402`) are printed; every warning of the frontend
        // fails the run, `RTL0212` (array storage above `frontend.array_warn_bits`) first.
        let own: Vec<(String, u64)> = folded(&first.diags, Severity::Warning)
            .into_iter()
            .filter(|(code, _)| code != sc_frontend::codes::SLANG_WARNING.as_str())
            .collect();
        if !own.is_empty() {
            failures.push(format!("{id}: warnings {own:?}"));
        }
        if job.library.is_some() && word.summary.library == 0 {
            failures.push(format!(
                "{id}: the library is loaded but no cell became a library module"
            ));
        }
        if !word.verify_errors.is_empty() {
            failures.push(format!("{id}: the verifier says {}", word.verify_errors[0]));
        }
        match &word.text {
            Some(Ok((bytes, took))) => println!(
                "text round trip: {id}: ok, {bytes} bytes, {:.2} s",
                took.as_secs_f64()
            ),
            Some(Err(e)) => failures.push(format!("{id}: text round trip: {e}")),
            None => {}
        }
        let second = runner
            .run(&job)
            .with_context(|| format!("design {id}, second run"))?;
        match &second.word {
            Some(w2) if w2.bytes == word.bytes => {}
            _ => failures.push(format!(
                "{id}: two runs give different encoded `word` sections"
            )),
        }
        if second.diags != first.diags {
            failures.push(format!("{id}: two runs give different diagnostics"));
        }
        let libs = runner.libset(&job)?;
        let measure =
            measure(worker, rtl, &job, libs.as_ref(), time).with_context(|| id.clone())?;
        results.push(DesignResult {
            id,
            summary: word.summary,
            measure,
            notes: folded(&first.diags, Severity::Note),
            warnings: folded(&first.diags, Severity::Warning),
            stand_ins,
            tags,
        });
    }
    if !failures.is_empty() {
        for f in &failures {
            eprintln!("corpus: {f}");
        }
        bail!("{} designs failed in {file}", failures.len());
    }
    Ok(results)
}

// ---------------------------------------------------------------------------------------
// sv-tests

/// The metadata of one test, from the comment block at the top of the file.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Meta {
    pub top_module: Option<String>,
    pub defines: Vec<String>,
    pub should_fail: bool,
    /// The modules the file declares, in order (a line that starts with `module` or
    /// `macromodule`).
    pub modules: Vec<String>,
}

impl Meta {
    /// The top module of a test: the metadata, else `top` when declared, else the first module.
    pub(crate) fn top(&self) -> Option<String> {
        self.top_module.clone().or_else(|| {
            if self.modules.iter().any(|m| m == "top") {
                Some("top".to_owned())
            } else {
                self.modules.first().cloned()
            }
        })
    }
}

/// The name of the module that `line` declares, if it starts a module declaration.
fn module_name(line: &str) -> Option<String> {
    let mut words = line.split_whitespace();
    let first = words.next()?;
    if first != "module" && first != "macromodule" {
        return None;
    }
    let mut name = words.next()?;
    if name == "automatic" || name == "static" {
        name = words.next()?;
    }
    let end = name
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(name.len());
    (end > 0).then(|| name[..end].to_owned())
}

/// Reads the `:key: value` lines of the first comment block.
pub(crate) fn parse_meta(text: &str) -> Meta {
    let mut meta = Meta::default();
    let mut inside = false;
    let mut done = false;
    for line in text.lines() {
        let t = line.trim();
        if let Some(m) = module_name(t) {
            meta.modules.push(m);
        }
        if done {
            continue;
        }
        if !inside {
            inside = t.starts_with("/*");
            continue;
        }
        if t.starts_with("*/") {
            inside = false;
            done = true;
            continue;
        }
        let Some(rest) = t.strip_prefix(':') else {
            continue;
        };
        let Some((key, value)) = rest.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match key {
            "top_module" if !value.is_empty() => meta.top_module = Some(value.to_owned()),
            "defines" => meta.defines = value.split_whitespace().map(str::to_owned).collect(),
            "should_fail_because" => meta.should_fail = true,
            _ => {}
        }
    }
    meta
}

/// The selection rule. A file is a candidate when it is a `.sv` or `.v` file anywhere below the
/// directory of one of the [`CHAPTERS`]. A candidate is a helper when another candidate of the
/// chapter includes it by name. A candidate that is not a helper and declares a module, which
/// the frontend needs as a top, is a test. Helpers are given to every test of the chapter as
/// headers.
pub(crate) fn selected(meta: &Meta, helper: bool) -> bool {
    !helper && !meta.modules.is_empty()
}

/// The strings of the `` `include "..." `` directives of `text`.
pub(crate) fn includes_of(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut rest = line;
        while let Some(at) = rest.find("`include") {
            rest = &rest[at + "`include".len()..];
            if let Some(q) = rest.trim_start().strip_prefix('"')
                && let Some(end) = q.find('"')
            {
                out.push(q[..end].to_owned());
            }
        }
    }
    out
}

/// Whether the file at `rel` (below the chapter) is named by the include string `inc`.
fn is_named_by(rel: &str, inc: &str) -> bool {
    rel == inc || rel.ends_with(&format!("/{inc}"))
}

/// A selected test.
#[derive(Debug)]
struct Test {
    /// The path below the root: `tests/chapter-N/<path>`.
    path: String,
    meta: Meta,
    /// The helper files of the chapter, as paths below the root.
    helpers: Vec<String>,
}

/// The `.sv` and `.v` files below `dir`, as `/` separated paths relative to `dir`, sorted.
fn rtl_files(dir: &Path, rel: &str, out: &mut Vec<String>) -> Result<()> {
    let mut entries: Vec<(String, bool)> = std::fs::read_dir(dir)
        .with_context(|| format!("reading {}", dir.display()))?
        .filter_map(std::result::Result::ok)
        .map(|e| {
            (
                e.file_name().to_string_lossy().into_owned(),
                e.path().is_dir(),
            )
        })
        .collect();
    entries.sort();
    for (name, is_dir) in entries {
        let here = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        if is_dir {
            rtl_files(&dir.join(&name), &here, out)?;
        } else if Path::new(&name)
            .extension()
            .is_some_and(|e| e == "sv" || e == "v")
        {
            out.push(here);
        }
    }
    Ok(())
}

/// The selected tests of the checkout at `root`, sorted by path.
fn select_tests(root: &Path) -> Result<Vec<Test>> {
    let mut out = Vec::new();
    for ch in CHAPTERS {
        let base = format!("tests/chapter-{ch}");
        let dir = root.join(&base);
        let mut files = Vec::new();
        rtl_files(&dir, "", &mut files)?;
        let mut cands = Vec::new();
        for f in files {
            let p = dir.join(&f);
            let text =
                std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
            cands.push((f, parse_meta(&text), includes_of(&text)));
        }
        let helper: Vec<bool> = cands
            .iter()
            .map(|(rel, _, _)| {
                cands
                    .iter()
                    .any(|(_, _, incs)| incs.iter().any(|i| is_named_by(rel, i)))
            })
            .collect();
        let helpers: Vec<String> = cands
            .iter()
            .zip(&helper)
            .filter(|(_, h)| **h)
            .map(|((rel, _, _), _)| format!("{base}/{rel}"))
            .collect();
        for ((rel, meta, _), h) in cands.into_iter().zip(helper) {
            if selected(&meta, h) {
                out.push(Test {
                    path: format!("{base}/{rel}"),
                    meta,
                    helpers: helpers.clone(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The rows of `sv-tests.tsv`: `(test, expected)`, after the header line.
pub(crate) fn parse_tsv(text: &str) -> Result<Vec<(String, String)>> {
    let mut lines = text.lines();
    if lines.next() != Some("test\texpected") {
        bail!("sv-tests.tsv has no header `test, expected`");
    }
    let mut rows: Vec<(String, String)> = Vec::new();
    for (i, line) in lines.enumerate() {
        let cols: Vec<&str> = line.split('\t').collect();
        let [name, want] = cols[..] else {
            bail!(
                "sv-tests.tsv row {} has {} fields, not 2",
                i + 2,
                cols.len()
            );
        };
        let code_like = want.len() == 7
            && want[..3].chars().all(|c| c.is_ascii_uppercase())
            && want[3..].chars().all(|c| c.is_ascii_digit());
        if want != "ok" && !code_like {
            bail!(
                "sv-tests.tsv row {}: `{want}` is neither `ok` nor a code",
                i + 2
            );
        }
        if let Some((prev, _)) = rows.last()
            && prev.as_str() >= name
        {
            bail!(
                "sv-tests.tsv row {}: `{name}` is not after `{prev}` (the rows are sorted and unique)",
                i + 2
            );
        }
        rows.push((name.to_owned(), want.to_owned()));
    }
    Ok(rows)
}

/// The text of `sv-tests.tsv` for the rows.
pub(crate) fn tsv_text(rows: &[(String, String)]) -> String {
    let mut out = String::from("test\texpected\n");
    for (t, e) in rows {
        let _ = writeln!(out, "{t}\t{e}");
    }
    out
}

/// The result of one test.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TestOutcome {
    pub test: String,
    /// `ok` or the first error code.
    pub outcome: String,
    /// The construct (`context/name`) of each `RTL0302` error.
    pub constructs: Vec<String>,
    /// The name of the slang diagnostic of the first error, when slang raised it.
    pub slang: Option<String>,
    pub measure: Option<Measure>,
    pub should_fail: bool,
}

/// The constructs of the `RTL0302` errors of `diags`, sorted and without repeats.
pub(crate) fn unsupported_constructs(diags: &[Diagnostic]) -> Vec<String> {
    let set: BTreeSet<String> = diags
        .iter()
        .filter(|d| d.severity() == Severity::Error && d.code().as_str() == "RTL0302")
        .filter_map(|d| {
            Some(format!(
                "{}/{}",
                d.payload["context"].as_str()?,
                d.payload["construct"].as_str()?
            ))
        })
        .collect();
    set.into_iter().collect()
}

/// The name of the slang diagnostic of the first error, if it came from slang.
fn first_slang_name(diags: &[Diagnostic]) -> Option<String> {
    diags
        .iter()
        .find(|d| d.severity() == Severity::Error)
        .and_then(|d| d.payload["slang"].as_str())
        .map(str::to_owned)
}

/// The job for one test: its file, the helpers of its chapter as headers, and the directories
/// of the chapter and of the helpers for `include`.
fn test_job(root: &Path, t: &Test) -> Job {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut add = |p: &str| {
        if let Some(parent) = Path::new(p).parent() {
            let d = root.join(parent);
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    };
    let chapter: String = t.path.splitn(3, '/').take(2).collect::<Vec<_>>().join("/");
    add(&format!("{chapter}/x"));
    for h in &t.helpers {
        add(h);
    }
    Job {
        sources: vec![root.join(&t.path)],
        headers: t.helpers.iter().map(|h| root.join(h)).collect(),
        include_dirs: dirs,
        defines: t.meta.defines.clone(),
        roots: vec![format!("SVTESTS={}", root.display())],
        unit: "single".to_owned(),
        top: t.meta.top().into_iter().collect(),
        parameters: Vec::new(),
        library: None,
        vhdl_library: None,
        knobs: Vec::new(),
    }
}

/// The report of the sv-tests run: the count per outcome and the constructs behind each
/// `RTL0302`. Deterministic.
pub(crate) fn sv_report(outcomes: &[TestOutcome]) -> String {
    let mut by_outcome: BTreeMap<&str, u64> = BTreeMap::new();
    let mut constructs: BTreeMap<&str, u64> = BTreeMap::new();
    let mut slang: BTreeMap<&str, u64> = BTreeMap::new();
    for o in outcomes {
        *by_outcome.entry(o.outcome.as_str()).or_insert(0) += 1;
        if let Some(n) = &o.slang {
            *slang.entry(n.as_str()).or_insert(0) += 1;
        }
        for c in &o.constructs {
            *constructs.entry(c.as_str()).or_insert(0) += 1;
        }
    }
    let mut out = format!("sv-tests: {} tests\n", outcomes.len());
    for (k, v) in &by_outcome {
        let _ = writeln!(out, "  {k}: {v}");
    }
    if !constructs.is_empty() {
        out.push_str("constructs behind RTL0302 (tests that use each):\n");
        let mut v: Vec<(&&str, &u64)> = constructs.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        for (k, n) in v {
            let _ = writeln!(out, "  {k}: {n}");
        }
    }
    if !slang.is_empty() {
        out.push_str("first error from slang, by diagnostic (tests):\n");
        let mut v: Vec<(&&str, &u64)> = slang.iter().collect();
        v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
        for (k, n) in v {
            let _ = writeln!(out, "  {k}: {n}");
        }
    }
    out
}

/// Runs the sv-tests subset and compares with `sv-tests.tsv`; with `bless` writes the file
/// from the outcomes instead.
fn run_sv_tests(
    runner: &Runner,
    worker: &Worker,
    root: &Path,
    bench: &Path,
    bless: bool,
    time: bool,
) -> Result<(Vec<TestOutcome>, Largest)> {
    let tests = select_tests(root)?;
    let mut outcomes = Vec::new();
    let mut largest = Largest::default();
    let mut measure_errors = Vec::new();
    for t in &tests {
        let job = test_job(root, t);
        let run = runner.run(&job).with_context(|| t.path.clone())?;
        let (outcome, measure) = match first_error(&run.diags) {
            Some(code) => (code, None),
            None if run.ok => {
                let m = match &run.rtl {
                    Some(rtl) => match measure(worker, rtl, &job, None, time) {
                        Ok(m) => Some(m),
                        Err(e) => {
                            measure_errors.push(format!("{}: measuring: {e:#}", t.path));
                            None
                        }
                    },
                    None => None,
                };
                if let Some(m) = &m {
                    largest.take(&t.path, m);
                }
                ("ok".to_owned(), m)
            }
            None => ("RUN".to_owned(), None),
        };
        outcomes.push(TestOutcome {
            test: t.path.clone(),
            constructs: unsupported_constructs(&run.diags),
            slang: first_slang_name(&run.diags),
            outcome,
            measure,
            should_fail: t.meta.should_fail,
        });
    }
    if !measure_errors.is_empty() {
        for e in &measure_errors {
            eprintln!("corpus: {e}");
        }
        bail!("{} sv-tests could not be measured", measure_errors.len());
    }
    let accepted: Vec<&str> = outcomes
        .iter()
        .filter(|o| o.should_fail && o.outcome == "ok")
        .map(|o| o.test.as_str())
        .collect();
    let stray: Vec<&str> = outcomes
        .iter()
        .filter(|o| o.outcome == "RUN")
        .map(|o| o.test.as_str())
        .collect();
    let tsv = bench.join("sv-tests.tsv");
    let actual: Vec<(String, String)> = outcomes
        .iter()
        .map(|o| (o.test.clone(), o.outcome.clone()))
        .collect();
    if bless {
        if !accepted.is_empty() || !stray.is_empty() {
            bail!(
                "refusing to bless: {} tests marked should_fail are accepted ({}) and {} runs ended without a diagnostic ({})",
                accepted.len(),
                accepted.join(", "),
                stray.len(),
                stray.join(", ")
            );
        }
        std::fs::write(&tsv, tsv_text(&actual))?;
        println!("corpus: wrote {} rows to {}", actual.len(), tsv.display());
        return Ok((outcomes, largest));
    }
    let want = parse_tsv(&std::fs::read_to_string(&tsv).context("reading sv-tests.tsv")?)?;
    let mut problems = Vec::new();
    let want_map: BTreeMap<&str, &str> =
        want.iter().map(|(t, e)| (t.as_str(), e.as_str())).collect();
    for (t, got) in &actual {
        match want_map.get(t.as_str()) {
            None => problems.push(format!(
                "{t}: selected but not in sv-tests.tsv (outcome {got})"
            )),
            Some(e) if *e != got => problems.push(format!("{t}: expected {e}, got {got}")),
            Some(_) => {}
        }
    }
    let have: BTreeSet<&str> = actual.iter().map(|(t, _)| t.as_str()).collect();
    for (t, _) in &want {
        if !have.contains(t.as_str()) {
            problems.push(format!("{t}: in sv-tests.tsv but not selected"));
        }
    }
    for t in accepted {
        problems.push(format!("{t}: marked should_fail but accepted"));
    }
    if !problems.is_empty() {
        for p in &problems {
            eprintln!("corpus: {p}");
        }
        bail!("{} sv-tests problems", problems.len());
    }
    Ok((outcomes, largest))
}

// ---------------------------------------------------------------------------------------
// The command

/// How many times the largest corpus exchange `MAX_EXCHANGE_BYTES` must hold.
const EXCHANGE_MARGIN: u64 = 16;

/// Checks the limits against the corpus. `array_warn_bits` is `measured`: its default must equal
/// the value the rule gives for the largest array of the manifest designs. The others are
/// `proposed`: the corpus peak must stay below the limit (`all` holds the peaks of every design
/// run), and the rule's value is printed as evidence only; `MAX_EXCHANGE_BYTES` must hold
/// [`EXCHANGE_MARGIN`] times the largest exchange.
pub(crate) fn check_limits(all: &Largest, array_derived: u64, opts: &LowerOptions) -> Result<()> {
    let mut wrong = Vec::new();
    let unroll_peak = all.iterations.0.max(all.calls.0);
    if unroll_peak >= opts.unroll_limit {
        wrong.push(format!(
            "frontend.unroll_limit {} is not above the corpus peak {unroll_peak}",
            opts.unroll_limit
        ));
    }
    if all.split_bits.0 >= MAX_SPLIT_BITS {
        wrong.push(format!(
            "MAX_SPLIT_BITS {MAX_SPLIT_BITS} is not above the corpus peak {}",
            all.split_bits.0
        ));
    }
    if all.exchange_bytes.0.saturating_mul(EXCHANGE_MARGIN) > MAX_EXCHANGE_BYTES {
        wrong.push(format!(
            "MAX_EXCHANGE_BYTES {MAX_EXCHANGE_BYTES} is below {EXCHANGE_MARGIN} times the corpus peak {}",
            all.exchange_bytes.0
        ));
    }
    if opts.array_warn_bits != array_derived {
        wrong.push(format!(
            "frontend.array_warn_bits defaults to {} but the corpus gives {array_derived}",
            opts.array_warn_bits
        ));
    }
    if wrong.is_empty() {
        Ok(())
    } else {
        bail!("{}", wrong.join("; "))
    }
}

/// The directory of the nix input `var`.
fn input_dir(var: &str) -> Result<PathBuf> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .with_context(|| format!("{var} is not set; run inside `nix develop .#synth`"))
}

/// One design of the manifests as the equivalence check reads it: the request bundle of the
/// worker's `--ast-json` mode and the size of the sources and headers in it.
pub(crate) struct EquivInput {
    pub(crate) id: String,
    pub(crate) bundle: Vec<u8>,
    pub(crate) source_bytes: u64,
}

/// The bundles of the manifest designs: `ibex-small` and `cdc-fifo-gray` for those names, every
/// design of `ibex.toml`, `common-cells.toml` and `epfl.toml` for `None`. The frontend reads the
/// design once to find the files; the bundle is built from its RTL with the default options.
pub(crate) fn equiv_inputs(root: &Path, only: Option<&str>) -> Result<Vec<EquivInput>> {
    let bench = root.join(BENCH_DIR);
    let runner = Runner::new()?;
    let mut out = Vec::new();
    for (var, file) in [
        ("SC_IBEX", "ibex.toml"),
        ("SC_COMMON_CELLS", "common-cells.toml"),
        ("SC_EPFL", "epfl.toml"),
    ] {
        let text =
            std::fs::read_to_string(bench.join(file)).with_context(|| format!("reading {file}"))?;
        let m = Manifest::parse(&text).with_context(|| file.to_owned())?;
        let name = root_name(&m.root).with_context(|| format!("{file}: root {}", m.root))?;
        let planned = manifest_jobs(&m, name, &input_dir(var)?, &bench);
        for p in planned
            .into_iter()
            .filter(|p| only.is_none_or(|o| o == p.id))
        {
            let run = runner
                .run(&p.job)
                .with_context(|| format!("design {}", p.id))?;
            let rtl = run
                .rtl
                .with_context(|| format!("{}: the frontend left no RTL", p.id))?;
            let params: Vec<(String, String)> = p
                .job
                .parameters
                .iter()
                .filter_map(|q| q.split_once('='))
                .map(|(n, v)| (n.to_owned(), v.to_owned()))
                .collect();
            let source_bytes = rtl
                .files()
                .iter()
                .map(|(_, _, text)| text.len() as u64)
                .sum();
            out.push(EquivInput {
                id: p.id,
                bundle: sc_frontend::slang::request(
                    &rtl,
                    &p.job.top,
                    &params,
                    &SlangOptions::default(),
                ),
                source_bytes,
            });
        }
    }
    if out.is_empty() {
        bail!("no manifest design named {only:?}");
    }
    Ok(out)
}

/// Prints the lowering times (`--time`) after the report, with the load average. This is the
/// only output that holds wall-clock time; the report above it stays deterministic.
fn print_times(times: &str, evals: &str) {
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let load = load
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ");
    println!("\ntime: lowering only, best of 3, release build advised; load average {load}");
    println!("time: design\tms");
    print!("{times}");
    if !evals.is_empty() {
        println!(
            "\ntime: sc_word::Evaluator on the module with the most ops, best of 3, {EVAL_PATTERNS} patterns"
        );
        println!("time: design\tmodule\tops\tprepare ms\tus per pattern");
        print!("{evals}");
    }
}

/// Runs the corpus: the selected design or all, and prints the report.
pub fn run(root: &Path, only: Option<Design>, bless: bool, time: bool) -> Result<()> {
    if bless && only != Some(Design::SvTests) {
        bail!("--bless needs --design sv-tests");
    }
    let bench = root.join(BENCH_DIR);
    let runner = Runner::new()?;
    let worker = Worker::from_env()?;
    // `ibex` runs both entries of `ibex.toml`; `ibex-small-icg` runs the second alone.
    let want = |d: Design| match (only, d) {
        (None, _) | (Some(Design::IbexSmallIcg), Design::Ibex) => true,
        (o, d) => o == Some(d),
    };
    let only_id = (only == Some(Design::IbexSmallIcg)).then_some("ibex-small-icg");
    let mut largest = Largest::default();
    let mut array_rule = Largest::default();
    let mut report = String::new();
    let mut times = String::new();
    let mut evals = String::new();
    for (design, var, file) in [
        (Design::Ibex, "SC_IBEX", "ibex.toml"),
        (Design::Epfl, "SC_EPFL", "epfl.toml"),
        (Design::CdcFifoGray, "SC_COMMON_CELLS", "common-cells.toml"),
    ] {
        if !want(design) {
            continue;
        }
        let only_id = if design == Design::Ibex {
            only_id
        } else {
            None
        };
        let results = run_manifest(
            &runner,
            &worker,
            &input_dir(var)?,
            &bench,
            file,
            only_id,
            time,
        )?;
        report.push_str(&design_report(&results));
        for r in &results {
            largest.take(&r.id, &r.measure);
            array_rule.take(&r.id, &r.measure);
            if let Some(t) = r.measure.lower_time {
                let _ = writeln!(times, "{}\t{:.3}", r.id, t.as_secs_f64() * 1e3);
            }
            if let Some(e) = &r.measure.eval_time {
                evals.push_str(&e.line(&r.id));
            }
        }
    }
    if want(Design::SvTests) {
        let (outcomes, svl) = run_sv_tests(
            &runner,
            &worker,
            &input_dir("SC_SV_TESTS")?,
            &bench,
            bless,
            time,
        )?;
        report.push_str(&sv_report(&outcomes));
        if time {
            let (n, total) = outcomes
                .iter()
                .filter_map(|o| o.measure.as_ref()?.lower_time)
                .fold((0_u32, Duration::ZERO), |(n, s), t| (n + 1, s + t));
            let _ = writeln!(
                times,
                "sv-tests ({n} lowered tests, sum of the best of three)\t{:.3}",
                total.as_secs_f64() * 1e3
            );
        }
        for o in &outcomes {
            if let Some(m) = &o.measure {
                largest.take(&o.test, m);
            }
        }
        report.push_str(&svl.report("sv-tests subset"));
    }
    report.push_str(&largest.report("largest over the designs run"));
    report.push_str(
        &array_rule.report("largest over the manifest designs (ibex, epfl, common cells)"),
    );
    let unroll_rule = pow2_ceil(4 * largest.iterations.0.max(largest.calls.0));
    let array = pow2_ceil(2 * array_rule.array_bits.0);
    let _ = writeln!(
        report,
        "evidence: the rule for unroll_limit (largest unroll times 4, rounded up to a power of two) gives {unroll_rule}; the default is proposed. array_warn_bits {array} (largest array of the manifest designs times 2, rounded up to a power of two) is the measured default.",
    );
    print!("{report}");
    if time {
        print_times(&times, &evals);
    }
    if only.is_none() {
        check_limits(&largest, array, &LowerOptions::defaults())?;
        println!(
            "limits: the proposed limits are above the corpus peaks; array_warn_bits equals the derived value; no frontend warning in a manifest design"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bench_dir() -> PathBuf {
        crate::xtask_dir().join("../bench/frontend")
    }

    #[test]
    fn corpus_toml_parses() {
        for file in ["ibex.toml", "epfl.toml"] {
            let text = std::fs::read_to_string(bench_dir().join(file)).unwrap();
            let m = Manifest::parse(&text).unwrap_or_else(|e| panic!("{file}: {e:#}"));
            assert!(root_name(&m.root).is_some(), "{file}: root {}", m.root);
            assert_eq!(m.tier, "gate");
        }
        let ibex =
            Manifest::parse(&std::fs::read_to_string(bench_dir().join("ibex.toml")).unwrap())
                .unwrap();
        assert_eq!(ibex.root, "SC_IBEX");
        assert_eq!(ibex.rtl.top, ["ibex_top"]);
        let epfl =
            Manifest::parse(&std::fs::read_to_string(bench_dir().join("epfl.toml")).unwrap())
                .unwrap();
        assert_eq!(epfl.root, "SC_EPFL");
        assert_eq!(epfl.design.len(), 20);
    }

    #[test]
    fn manifest_rejects_a_bad_root_and_unit() {
        let base = |root: &str, unit: &str| {
            format!(
                "root = \"{root}\"\ntier = \"gate\"\n[rtl]\nformat = \"sv\"\ntop = [\"t\"]\ncompilation_unit = \"{unit}\"\n[[design]]\nid = \"a\"\nsources = [\"a.sv\"]\n"
            )
        };
        assert!(Manifest::parse(&base("SC_IBEX", "single")).is_ok());
        let e = Manifest::parse(&base("SC_NOPE", "single")).unwrap_err();
        assert!(e.to_string().contains("root `SC_NOPE`"), "{e}");
        let e = Manifest::parse(&base("SC_IBEX", "both")).unwrap_err();
        assert!(e.to_string().contains("compilation_unit `both`"), "{e}");
    }

    #[test]
    fn bench_sources_resolve_under_bench() {
        let root = Path::new("/r");
        let bench = Path::new("/b");
        assert_eq!(
            host_path(root, bench, "BENCH/ibex/x.sv"),
            Path::new("/b/ibex/x.sv")
        );
        assert_eq!(host_path(root, bench, "rtl/x.sv"), Path::new("/r/rtl/x.sv"));
        assert_eq!(
            host_path(root, Path::new("/w/bench/frontend"), "REF/ibex/x.sv"),
            Path::new("/w/bench/reference/ibex/x.sv")
        );
    }

    #[test]
    fn sv_tests_tsv_is_sorted_and_unique() {
        let text = std::fs::read_to_string(bench_dir().join("sv-tests.tsv")).unwrap();
        let rows = parse_tsv(&text).unwrap();
        assert!(rows.len() > 300, "{}", rows.len());
        assert_eq!(tsv_text(&rows), text, "the file is in canonical form");
        let e = parse_tsv("test\texpected\nb\tok\na\tok\n").unwrap_err();
        assert!(e.to_string().contains("not after"), "{e}");
        let e = parse_tsv("test\texpected\na\tok\na\tok\n").unwrap_err();
        assert!(e.to_string().contains("not after"), "{e}");
        let e = parse_tsv("test\texpected\na\tmaybe\n").unwrap_err();
        assert!(e.to_string().contains("neither `ok` nor a code"), "{e}");
        let e = parse_tsv("a\tb\n").unwrap_err();
        assert!(e.to_string().contains("no header"), "{e}");
        assert!(parse_tsv("test\texpected\na\tRTL0302\n").is_ok());
    }

    #[test]
    fn metadata_is_read_from_the_first_comment() {
        let text = "// c\n/*\n:name: x\n:top_module: top\n:defines: A=1 B\n:should_fail_because: no\n*/\nmodule top; endmodule\n";
        let m = parse_meta(text);
        assert_eq!(m.top_module.as_deref(), Some("top"));
        assert_eq!(m.defines, ["A=1", "B"]);
        assert!(m.should_fail);
        assert_eq!(parse_meta("module top; endmodule\n").modules, ["top"]);
        assert_eq!(parse_meta("x\n"), Meta::default());
    }

    #[test]
    fn selection_takes_tests_with_a_module_and_not_helpers() {
        let meta = parse_meta("module m; endmodule\n");
        assert!(selected(&meta, false));
        assert!(!selected(&meta, true), "a helper is not a test");
        assert!(!selected(&Meta::default(), false), "no module, no top");
        assert_eq!(meta.top().as_deref(), Some("m"));
        let two = parse_meta("module a; endmodule\nmacromodule top (\n);\nmodule automatic b;\n");
        assert_eq!(two.modules, ["a", "top", "b"]);
        assert_eq!(two.top().as_deref(), Some("top"));
    }

    #[test]
    fn includes_name_the_helpers() {
        let text = "`include \"a.sv\" // c\n`define X `include FN\n  `include \"d/defs.sv\"\n";
        assert_eq!(includes_of(text), ["a.sv", "d/defs.sv"]);
        assert!(is_named_by("d/defs.sv", "d/defs.sv"));
        assert!(is_named_by("include_directory/defs.sv", "defs.sv"));
        assert!(!is_named_by("xdefs.sv", "defs.sv"));
    }

    #[test]
    fn selection_walks_subdirectories() {
        let dir = tempfile::tempdir().unwrap();
        let chapter = dir.path().join("tests/chapter-7/structures");
        std::fs::create_dir_all(&chapter).unwrap();
        std::fs::write(chapter.join("a.sv"), "module top; endmodule\n").unwrap();
        for ch in CHAPTERS {
            std::fs::create_dir_all(dir.path().join(format!("tests/chapter-{ch}"))).unwrap();
        }
        let c22 = dir.path().join("tests/chapter-22");
        std::fs::create_dir_all(c22.join("include_directory")).unwrap();
        std::fs::write(
            c22.join("t.sv"),
            "`include \"include_directory/defs.sv\"\nmodule top; endmodule\n",
        )
        .unwrap();
        std::fs::write(
            c22.join("include_directory/defs.sv"),
            "module helper; endmodule\n",
        )
        .unwrap();
        let tests = select_tests(dir.path()).unwrap();
        let paths: Vec<&str> = tests.iter().map(|t| t.path.as_str()).collect();
        assert_eq!(
            paths,
            ["tests/chapter-22/t.sv", "tests/chapter-7/structures/a.sv"]
        );
        assert_eq!(
            tests[0].helpers,
            ["tests/chapter-22/include_directory/defs.sv"]
        );
        let job = test_job(dir.path(), &tests[0]);
        assert_eq!(job.headers.len(), 1);
        assert_eq!(job.include_dirs.len(), 2);
    }

    #[test]
    fn a_limit_below_the_corpus_peak_or_a_wrong_measured_default_fails() {
        let opts = LowerOptions::defaults();
        let mut all = Largest {
            iterations: (61, "ibex".to_owned()),
            ..Largest::default()
        };
        assert!(check_limits(&all, opts.array_warn_bits, &opts).is_ok());
        // A proposed knob below the peak fails.
        let low = LowerOptions {
            unroll_limit: 61,
            ..opts
        };
        let e = check_limits(&all, opts.array_warn_bits, &low).unwrap_err();
        assert!(
            e.to_string()
                .contains("frontend.unroll_limit 61 is not above the corpus peak 61"),
            "{e}"
        );
        // A measured knob that differs from the rule fails.
        let e = check_limits(&all, 1, &opts).unwrap_err();
        assert!(
            e.to_string()
                .contains("frontend.array_warn_bits defaults to"),
            "{e}"
        );
        // The exchange limit holds 16 times the peak, and not one byte more.
        all.exchange_bytes = (MAX_EXCHANGE_BYTES / 16, "y".to_owned());
        assert!(check_limits(&all, opts.array_warn_bits, &opts).is_ok());
        all.exchange_bytes.0 += 1;
        let e = check_limits(&all, opts.array_warn_bits, &opts)
            .unwrap_err()
            .to_string();
        assert!(e.contains("is below 16 times the corpus peak"), "{e}");
        // The constants are checked against their peaks.
        all.split_bits = (MAX_SPLIT_BITS, "x".to_owned());
        all.exchange_bytes = (MAX_EXCHANGE_BYTES, "y".to_owned());
        let e = check_limits(&all, opts.array_warn_bits, &opts)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("MAX_SPLIT_BITS") && e.contains("MAX_EXCHANGE_BYTES"),
            "{e}"
        );
    }

    fn fake(id: &str, bits: &[u64], flip: bool) -> DesignResult {
        let mut arrays: Vec<(String, u64)> = bits
            .iter()
            .enumerate()
            .map(|(i, b)| (format!("m{i}"), *b))
            .collect();
        if flip {
            arrays.reverse();
        }
        let notes = BTreeMap::from([
            ("RTL0301 statement/wait".to_owned(), 1),
            ("RTL0301 system/$display".to_owned(), 2),
        ]);
        DesignResult {
            id: id.to_owned(),
            summary: Summary {
                modules: 2,
                library: 1,
                ops: 10,
                registers: 3,
                latches: 1,
            },
            measure: Measure {
                exchange_bytes: 1000,
                peaks: Peaks {
                    iterations: 7,
                    calls: 2,
                    split_bits: 0,
                },
                arrays,
                lower_time: None,
                eval_time: None,
            },
            notes,
            warnings: BTreeMap::from([("RTL0212".to_owned(), 1)]),
            stand_ins: vec!["BENCH/ibex/prim_clock_gating.sv".to_owned()],
            tags: vec!["cpu".to_owned(), "rv32".to_owned()],
        }
    }

    #[test]
    fn report_is_deterministic() {
        let a = [fake("a", &[64, 992], false), fake("b", &[32], false)];
        let b = [fake("a", &[64, 992], true), fake("b", &[32], true)];
        let (ra, rb) = (design_report(&a), design_report(&b));
        assert_eq!(ra, rb);
        assert_eq!(ra, design_report(&a));
        assert!(ra.contains("a [cpu, rv32]: 2 modules (1 library), 10 ops, 3 registers, 1 latches; exchange 1000 bytes; unrolled 7 iterations, 2 calls; split set 0 bits; 2 arrays"), "{ra}");
        assert!(
            ra.contains("  stand-in source: BENCH/ibex/prim_clock_gating.sv"),
            "{ra}"
        );
        assert!(ra.contains("  RTL0301 statement/wait: 2\n"), "{ra}");
        assert!(
            ra.contains("  a m1: 992\n") || ra.contains("  a m0: 992\n"),
            "{ra}"
        );
        // The largest array is listed first.
        let first = ra
            .lines()
            .skip_while(|l| !l.starts_with("arrays"))
            .nth(1)
            .unwrap();
        assert!(first.ends_with(": 992"), "{first}");
    }

    #[test]
    fn largest_keeps_the_first_maximum() {
        let mut l = Largest::default();
        let m = fake("x", &[10, 20], false).measure;
        l.take("one", &m);
        l.take("two", &m);
        assert_eq!(l.array_bits, (20, "one".to_owned()));
        assert_eq!(l.iterations, (7, "one".to_owned()));
        assert_eq!(l.split_bits, (0, String::new()));
        assert!(
            l.report("x")
                .contains("largest split cycle in result bits: 0\n")
        );
    }

    #[test]
    fn powers_of_two_round_up() {
        assert_eq!(pow2_ceil(0), 1);
        assert_eq!(pow2_ceil(1), 1);
        assert_eq!(pow2_ceil(992 * 2), 2048);
        assert_eq!(pow2_ceil(2048), 2048);
        assert_eq!(pow2_ceil(2049), 4096);
    }

    #[test]
    fn notes_fold_by_construct_and_code() {
        use sc_api::diag::Diagnostic;
        let construct = Diagnostic::new(sc_frontend::codes::RTL0301, "m").with_payload(
            serde_json::json!({"context": "statement", "construct": "wait", "count": 3}),
        );
        let plain = Diagnostic::new(sc_api::diag::Code::note("WRD0110"), "m");
        let warning = Diagnostic::new(sc_frontend::codes::RTL0212, "w");
        let notes = folded(&[construct, plain, warning.clone()], Severity::Note);
        let warnings = folded(&[warning], Severity::Warning);
        assert_eq!(warnings["RTL0212"], 1);
        assert_eq!(notes.len(), 2);
        assert_eq!(notes["RTL0301 statement/wait"], 3);
        assert_eq!(notes["WRD0110"], 1);
    }

    #[test]
    fn sv_report_counts_outcomes_and_constructs() {
        let o = |t: &str, out: &str, c: &[&str]| TestOutcome {
            test: t.to_owned(),
            outcome: out.to_owned(),
            constructs: c.iter().map(|s| (*s).to_owned()).collect(),
            slang: None,
            measure: None,
            should_fail: false,
        };
        let r = sv_report(&[
            o("a", "ok", &[]),
            o("b", "RTL0302", &["statement/wait", "class/class"]),
            o("c", "RTL0302", &["statement/wait"]),
        ]);
        assert_eq!(
            r,
            "sv-tests: 3 tests\n  RTL0302: 2\n  ok: 1\nconstructs behind RTL0302 (tests that use each):\n  statement/wait: 2\n  class/class: 1\n"
        );
    }
}

#[cfg(test)]
mod pinned_tests {
    use super::*;
    use crate::ref_designs::pinned_designs;
    use crate::ref_synth::{CONFIG, Config};

    fn workspace() -> PathBuf {
        crate::xtask_dir().join("..")
    }

    fn manifest(root: &Path, file: &str) -> Manifest {
        Manifest::parse(&std::fs::read_to_string(root.join(file)).unwrap()).unwrap()
    }

    /// The sources of an entry in order (shared ones first), with the `REF/` prefix written as
    /// the repository path it stands for.
    fn entry_sources(m: &Manifest, id: &str) -> Vec<String> {
        let d = m.design.iter().find(|d| d.id == id).unwrap();
        m.rtl
            .sources
            .iter()
            .chain(&d.sources)
            .map(|s| match s.strip_prefix("REF/") {
                Some(rest) => format!("bench/reference/{rest}"),
                None => s.clone(),
            })
            .collect()
    }

    /// The `NAME=VALUE` overrides, sorted: their order carries no meaning.
    fn params(m: &Manifest) -> Vec<String> {
        sorted(
            m.rtl
                .parameters
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect(),
        )
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[test]
    fn pinned_entries_match_designs() {
        let root = workspace();
        let cfg: Config =
            toml::from_str(&std::fs::read_to_string(root.join(CONFIG)).unwrap()).unwrap();
        let pinned = pinned_designs(&root).unwrap();
        assert_eq!(pinned.len(), 2);
        for d in &pinned {
            let name = &d.name;
            let r = d
                .frontend
                .as_ref()
                .unwrap_or_else(|| panic!("{name}: no `frontend` entry in bench/designs.toml"));
            let m = manifest(&root, &r.file);
            let e = m
                .design
                .iter()
                .find(|e| e.id == r.id)
                .unwrap_or_else(|| panic!("{name}: {} has no design `{}`", r.file, r.id));
            let s = &cfg.design[name];
            assert_eq!(m.root, d.source.env, "{name}: the nix input");
            assert_eq!(
                e.top.clone().unwrap_or_else(|| m.rtl.top.clone()),
                std::slice::from_ref(&d.top),
                "{name}: top"
            );
            // The inputs of the reference synthesis: the entry of its own manifest with the
            // replacements applied, else the sources listed in synth.toml.
            let (want_sources, want_params, want_defines, want_includes) = match &s.manifest {
                Some(sm) => {
                    let sm_file = manifest(&root, &sm.file);
                    let mut src = entry_sources(&sm_file, &sm.id);
                    for rep in &s.replace {
                        let from = rep.from.replace("BENCH/", "bench/frontend/");
                        let at = src
                            .iter()
                            .position(|x| x.replace("BENCH/", "bench/frontend/") == from)
                            .unwrap_or_else(|| panic!("{name}: replace of {}", rep.from));
                        src[at].clone_from(&rep.to);
                    }
                    (
                        src,
                        params(&sm_file),
                        sm_file.rtl.defines.clone(),
                        sm_file.rtl.include_dirs.clone(),
                    )
                }
                None => (
                    s.sources.clone(),
                    sorted(s.parameters.clone()),
                    s.defines.clone(),
                    s.include_dirs.clone(),
                ),
            };
            assert_eq!(entry_sources(&m, &r.id), want_sources, "{name}: sources");
            assert_eq!(params(&m), want_params, "{name}: parameters of synth.toml");
            assert_eq!(m.rtl.defines, want_defines, "{name}: defines");
            assert_eq!(
                m.rtl.include_dirs, want_includes,
                "{name}: include directories"
            );
            if d.manifest.is_none() {
                assert_eq!(
                    params(&m),
                    sorted(d.parameters.clone()),
                    "{name}: parameters of designs.toml"
                );
            }
        }
        // The Ibex entry reads the library clock gate and needs the library.
        let ibex = manifest(&root, "bench/frontend/ibex.toml");
        let icg = ibex
            .design
            .iter()
            .find(|d| d.id == "ibex-small-icg")
            .unwrap();
        assert_eq!(icg.library.as_deref(), Some("sky130_hd"));
        assert!(
            icg.sources
                .contains(&"REF/ibex/prim_clock_gating.sv".to_owned())
        );
    }
}
