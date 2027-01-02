//! The sign-off equivalence check: `cargo xtask bench sec`.
//!
//! Sequential equivalence from reset of a gate netlist against its RTL, decided by rIC3 (the
//! only deciding checker; design page `design/frontend-and-synthesis/equivalence`). The steps:
//!
//! 1. Yosys builds the gold side (the RTL, x-propagated) and the gate side (the netlist with the
//!    cell functions of the Liberty file and the model of the clock gate cell).
//! 2. This module writes the miter wrapper (one assertion per output bit), Yosys writes it as an
//!    AIGER model with one bad-state property per assertion.
//! 3. rIC3 checks all properties in one run. It reports only the first failing property, so when
//!    that run fails, every other property gets a run of its own. rIC3 1.5.2 ignores `--prop`
//!    in its portfolio, so a run for one property is a run on a model from which every other
//!    bad-state property was removed. A failing output is then run again on such a model in
//!    which the unreset flops of the gate start at 0; if it holds there, the difference needs
//!    an unknown initial value and is reported as `differs_unreset`.
//! 4. When every output is proved, a model with only the definedness assertions shows that each
//!    output of the RTL is defined (not x) in some reachable state after the first step. An
//!    output that never is would be proved against nothing; it is `vacuous` and fails the run.
//!
//! The run passes only when every output is proved. A time limit, a refusal, an output without
//! a result, a vacuous output and every difference fail it.
//!
//! The module and its submodules are the verdict modules. They never use `sc_check`, `sc_synth`
//! or `craft_db::library`, directly or through another module of this crate (a test computes the
//! `use` closure from the sources), so the verdict cannot share logic with our synthesis. The
//! caller (`sec_cmd`) turns the design entries into a [`Job`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

mod clockcheck;
mod induct;
mod model;
mod model_check;
pub(crate) mod proc;
mod readcheck;
mod sim;
mod verdict;

pub use induct::Stats as DecompositionStats;
pub use model_check::{Env as ModelCheckEnv, model_check};
pub use readcheck::MARK as READER_REFUSAL;
pub use verdict::{Outcome, SecRow};

use model::{OutputBit, Wrapper, aiger_counts};
use proc::{Exit, run_limited};
use verdict::Ric3;

const CLOCK_MULTI: &str = include_str!("../../bench/reference/sec-clock-multi.ys");
const CLOCK_SYNC: &str = include_str!("../../bench/reference/sec-clock-sync.ys");
const GOLD: &str = include_str!("../../bench/reference/sec-gold.ys");
const GOLD_MID: &str = include_str!("../../bench/reference/sec-gold-mid.ys");
const GATE: &str = include_str!("../../bench/reference/sec-gate.ys");
const GATE_FLAT: &str = include_str!("../../bench/reference/sec-gate-flat.ys");
const TOP: &str = include_str!("../../bench/reference/sec-top.ys");

/// Random simulation that drops state pairs: steps per run, runs and the seed.
const SIM_CYCLES: usize = 2000;
const SIM_ROUNDS: usize = 8;
const SIM_SEED: u64 = 0x5ec0_2026;

/// The checker options of `[sec]` in `bench/reference/synth.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The time limit of one design, in seconds: model building and all checker runs.
    pub timeout_s: u64,
    /// The time limit of one checker run for a single output, in seconds.
    pub per_output_s: u64,
    /// The number of single output runs at the same time.
    pub jobs: usize,
    /// The number of cone checks at the same time (`induct.rs`).
    pub cone_jobs: usize,
    /// The goals (outputs or state pairs) in one cone check; a group that fails is split.
    pub cone_group: usize,
    /// The time limit of one cone check, in seconds.
    pub cone_s: u64,
    /// The engine that decides the step checks of the decomposition.
    pub cone_engine: ConeEngine,
}

/// The external engine for the combinational checks of the decomposition (`induct.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConeEngine {
    /// ABC (`strash; sat` on the miter, the `yosys-abc` next to Yosys).
    Abc,
    /// rIC3, the `kind` engine without its preprocessing.
    Ric3,
}

/// Reads `[sec]` from the text of `bench/reference/synth.toml`.
///
/// # Errors
/// A text without `[sec]` or with an unknown key.
pub fn load_config(text: &str) -> Result<Config> {
    #[derive(Deserialize)]
    struct File {
        sec: Config,
    }
    let f: File = toml::from_str(text).context("bad [sec] table")?;
    if f.sec.jobs == 0
        || f.sec.timeout_s == 0
        || f.sec.per_output_s == 0
        || f.sec.cone_jobs == 0
        || f.sec.cone_group == 0
        || f.sec.cone_s == 0
    {
        bail!("[sec] values must be positive");
    }
    Ok(f.sec)
}

/// What the caller gives to one check.
#[derive(Debug, Clone)]
pub struct Job {
    pub name: String,
    pub top: String,
    /// The Yosys command that reads the RTL of the design (`read_slang ... --top ...`).
    pub gold_read: String,
    pub netlist: PathBuf,
    /// The Liberty file of the cells of the netlist.
    pub liberty: PathBuf,
    /// `bench/reference/models`: the clock gate model and the edge map.
    pub models: PathBuf,
    /// Reset ports of the variant (`bench/corpus/equiv.toml`), `port=level`.
    pub resets: Vec<String>,
    /// Clock ports of the variant (`bench/corpus/equiv.toml`). Never empty: a design without a clock is refused.
    pub clocks: Vec<String>,
    /// The folder of this run; emptied first.
    pub work: PathBuf,
    pub yosys: PathBuf,
    pub ric3: PathBuf,
    pub config: Config,
    /// More than one clock: the clocks are free inputs and tick in any
    /// order. Otherwise one step is one cycle of the one clock, and the design must have that one
    /// clock at its rising edge only (`clockcheck.rs`).
    pub multiclock: bool,
    /// A negative control: one difference is the answer, so after the run for all outputs has
    /// failed, the other outputs get no run of their own and are reported as not run.
    pub control: bool,
    /// Keep every assertion of the miter (`sec-top.ys`). Only the model check turns it off, to see
    /// that a model with merged assertions is refused.
    pub keep_assertions: bool,
}

/// What a check found, with the reason per output that has no proof.
#[derive(Debug, Clone)]
pub struct Report {
    pub row: SecRow,
    /// The output bits that are not proved, with their result.
    pub failing: Vec<(OutputBit, Outcome)>,
    /// Why the run was refused, when it was.
    pub reason: Option<String>,
    pub seconds: f64,
    /// The largest resident set of one process that the run started, in MiB.
    pub peak_child_mib: f64,
    /// What the decomposition did (none for a negative control and for a refused run).
    pub decomposition: Option<DecompositionStats>,
    /// The output bits the decomposition proved.
    pub decomposed: Vec<OutputBit>,
}

impl Report {
    /// Prints the row, the reason per failing output (outputs of one port with the same result
    /// are one line) and the time.
    pub fn print(&self) {
        println!(
            "  {} ({:.1} s, peak {:.0} MiB in one tool process)",
            self.row.line(),
            self.seconds,
            self.peak_child_mib
        );
        if let Some(r) = &self.reason {
            println!("  refused: {r}");
        }
        for line in group_failing(&self.failing) {
            println!("    {line}");
        }
    }

    /// The exit status of the command: an error unless every output is proved.
    ///
    /// # Errors
    /// The design is not fully proved.
    pub fn finish(&self) -> Result<()> {
        if self.row.passes() {
            Ok(())
        } else {
            bail!("{}", self.row.line())
        }
    }
}

/// The text for an outcome that is not a proof.
fn describe(o: &Outcome) -> String {
    match o {
        Outcome::Proved => "proved".to_owned(),
        Outcome::Differs => "differs".to_owned(),
        Outcome::DiffersUnreset => {
            "differs only when the unreset flops of the gate start unknown".to_owned()
        }
        Outcome::Vacuous => {
            "vacuous: the RTL output is undefined in every reachable state after reset".to_owned()
        }
        Outcome::TimedOut => "no result before the time limit".to_owned(),
        Outcome::Undecided(why) => format!("no result: {why}"),
    }
}

/// One line per port and result: `port[lo..=hi]: result`, for the bits of `failing` (sorted by
/// port order of the miter, then bit).
fn group_failing(failing: &[(OutputBit, Outcome)]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut i = 0;
    while i < failing.len() {
        let (first, outcome) = &failing[i];
        let mut j = i;
        while j + 1 < failing.len()
            && failing[j + 1].0.port == first.port
            && failing[j + 1].0.bit == failing[j].0.bit + 1
            && failing[j + 1].1 == *outcome
        {
            j += 1;
        }
        let last = &failing[j].0;
        let range = if i == j {
            format!("{}[{}]", first.port, first.bit)
        } else {
            format!("{}[{}..={}]", first.port, first.bit, last.bit)
        };
        lines.push(format!("{range}: {}", describe(outcome)));
        i = j + 1;
    }
    lines
}

/// Which initial values the unreset flops and latches of the gate take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Init {
    /// Free: any value.
    Free,
    /// Zero.
    Zero,
}

impl Init {
    fn dir(self) -> &'static str {
        match self {
            Init::Free => "free",
            Init::Zero => "init0",
        }
    }

    fn command(self) -> &'static str {
        match self {
            Init::Free => "formalff -ff2anyinit",
            Init::Zero => "setundef -zero -init",
        }
    }
}

/// An AIGER model of the miter.
#[derive(Debug, Clone)]
struct Model {
    aig: PathBuf,
    bits: Vec<OutputBit>,
    /// The first `n_outputs` bits are output bits of the design, up to `n_proof` state pairs, the
    /// rest definedness assertions.
    n_outputs: usize,
    n_proof: usize,
    /// The output bit of each bad-state property, in property order.
    prop_output: Vec<usize>,
    /// The ports of the state pairs that are shared wires of the decomposition (wires that both
    /// sides carry under the same name), not registers: the whole-model run leaves them out.
    shared: BTreeSet<String>,
}

impl Model {
    /// The bad-state property of output bit `output` (every output has one, `build` checks).
    fn prop_of(&self, output: usize) -> Option<usize> {
        self.prop_output.iter().position(|&o| o == output)
    }
}

/// A deadline for the whole run.
#[derive(Debug, Clone, Copy)]
struct Clock {
    start: Instant,
    total: Duration,
}

impl Clock {
    #[allow(clippy::disallowed_methods, reason = "a time limit, not a result")]
    fn new(total: Duration) -> Clock {
        Clock {
            start: Instant::now(),
            total,
        }
    }

    fn remaining(&self) -> Duration {
        self.total.saturating_sub(self.start.elapsed())
    }
}

fn yosys_run(
    job: &Job,
    script: &str,
    name: &str,
    dir: &Path,
    clock: Clock,
) -> Result<Result<(), String>> {
    let file = dir.join(format!("{name}.ys"));
    std::fs::write(&file, script)?;
    let log = dir.join(format!("{name}.log"));
    let mut cmd = Command::new(&job.yosys);
    cmd.current_dir(dir)
        .arg("-q")
        .arg("-l")
        .arg(&log)
        .arg("-s")
        .arg(&file);
    let out = run_limited(
        cmd,
        &dir.join(format!("{name}.out")),
        &dir.join(format!("{name}.err")),
        clock.remaining(),
    )?;
    match out.exit {
        Exit::Done(Some(0)) => Ok(Ok(())),
        Exit::TimedOut => Ok(Err(format!("Yosys script {name} ran out of time"))),
        Exit::Done(_) => {
            let text = std::fs::read_to_string(&log).unwrap_or_default();
            let why = text
                .lines()
                .rfind(|l| l.contains("ERROR"))
                .or_else(|| out.stderr.lines().rfind(|l| !l.trim().is_empty()))
                .unwrap_or("no message");
            // `check -assert` stops at an undriven net; the log names it.
            let net = text
                .lines()
                .find(|l| l.contains("is used but has no driver"))
                .map(|l| format!(" ({})", l.trim()))
                .unwrap_or_default();
            Ok(Err(format!(
                "Yosys script {name} failed: {}{net}",
                why.trim()
            )))
        }
    }
}

/// A Yosys script to run: the text, the name of its files and the folder it runs in.
type Script<'a> = Option<(String, &'a str, &'a Path)>;

/// Runs up to two independent Yosys scripts at the same time. The inner `Err` is the refusal of
/// the first script that failed.
#[allow(
    clippy::disallowed_methods,
    reason = "only the external runs overlap; the result does not depend on the order"
)]
fn yosys_both(
    job: &Job,
    a: &Script<'_>,
    b: &Script<'_>,
    clock: Clock,
) -> Result<Result<(), String>> {
    let run = |s: &Script<'_>| -> Result<Result<(), String>> {
        match s {
            Some((text, name, dir)) => yosys_run(job, text, name, dir, clock),
            None => Ok(Ok(())),
        }
    };
    let (ra, rb) = std::thread::scope(|sc| {
        let h = sc.spawn(|| run(a));
        let rb = run(b);
        (h.join(), rb)
    });
    let ra = ra.map_err(|_| anyhow::anyhow!("a Yosys run panicked"))??;
    let rb = rb?;
    Ok(ra.and(rb))
}

/// The names in a `select -list o:*` file (`module/name` per line), without the module.
fn listed_names(path: &Path) -> Result<Vec<String>> {
    Ok(std::fs::read_to_string(path)
        .with_context(|| format!("cannot read {}", path.display()))?
        .lines()
        .filter_map(|l| l.trim().split_once('/'))
        .map(|(_, n)| n.trim_start_matches('\\').to_owned())
        .collect())
}

/// A refusal text when the design in `pre_il` is not a design of the one clock of the job.
fn single_clock_refusal(job: &Job, side: &str, pre_il: &Path) -> Result<Option<String>> {
    let text = std::fs::read_to_string(pre_il)
        .with_context(|| format!("cannot read {}", pre_il.display()))?;
    let clock = &job.clocks[0];
    let found = clockcheck::violations(&text, &job.top, clock);
    Ok((!found.is_empty()).then(|| clockcheck::refusal(side, clock, &found)))
}

/// Whether `labels` are the assertion numbers 0 to `n - 1`, each once.
fn labels_are_exact(labels: &[usize], n: usize) -> bool {
    let mut sorted = labels.to_vec();
    sorted.sort_unstable();
    sorted == (0..n).collect::<Vec<_>>()
}

/// Builds the AIGER model for `init`. The gold side is built once per run.
///
/// The model has the assertions of the outputs, the state pairs and the definedness of each
/// output (`model::Wrapper`); the caller splits it.
///
/// The inner `Err` is a refusal: a tool did not take the input, or the design is not one that
/// the model can describe. The outer `Err` is a mistake of the caller (a file that cannot be
/// written, a port that does not match).
#[allow(clippy::too_many_lines, reason = "one sequence of tool runs")]
fn build(job: &Job, init: Init, clock: Clock) -> Result<Result<Model, String>> {
    let gold_il = job.work.join("gold.il");
    let gold_pre = job.work.join("gold-clock.il");
    let gold_read_il = job.work.join("gold-read.il");
    let gold_outputs = job.work.join("gold_outputs.txt");
    let dir = job.work.join(init.dir());
    std::fs::create_dir_all(&dir)?;
    let icg = job.models.join("sky130_fd_sc_hd__dlclkp_1.v");
    let edge = job.models.join("clk2fflogic_edge.v");
    let path = |p: &Path| p.display().to_string();
    let netlist_text = std::fs::read_to_string(&job.netlist)
        .with_context(|| format!("cannot read {}", job.netlist.display()))?;
    let names = model::probe_names(&netlist_text);
    let clocking = |pre_il: &Path| {
        model::fill(
            if job.multiclock {
                CLOCK_MULTI
            } else {
                CLOCK_SYNC
            },
            &[("edge_map", path(&edge)), ("pre_il", path(pre_il))],
        )
    };
    // The flat netlist and the RTL up to the clocking block, which are independent. The flops of
    // the netlist that are named after register bits and the public wires of the RTL give the
    // pairing of the registers.
    let flat_il = job.work.join("gate-flat.il");
    let gold_mid = job.work.join("gold-mid.il");
    let flat_script: Script<'_> = if flat_il.exists() {
        None
    } else {
        Some((
            model::fill(
                GATE_FLAT,
                &[
                    ("lib", path(&job.liberty)),
                    ("icg_model", path(&icg)),
                    ("netlist", path(&job.netlist)),
                    ("top", job.top.clone()),
                    ("flat_il", path(&flat_il)),
                ],
            )?,
            "gate-flat",
            &job.work,
        ))
    };
    let mid_script: Script<'_> = if gold_mid.exists() {
        None
    } else {
        Some((
            model::fill(
                GOLD_MID,
                &[
                    ("icg_model", path(&icg)),
                    ("gold_read", job.gold_read.clone()),
                    ("read_il", path(&gold_read_il)),
                    ("top", job.top.clone()),
                    ("clocking", clocking(&gold_pre)?),
                    ("gold_mid", path(&gold_mid)),
                ],
            )?,
            "gold-mid",
            &job.work,
        ))
    };
    if let Err(e) = yosys_both(job, &flat_script, &mid_script, clock)? {
        return Ok(Err(e));
    }
    let flat_text = std::fs::read_to_string(&flat_il)
        .with_context(|| format!("cannot read {}", flat_il.display()))?;
    // The register wires of the netlist: the registers of the RTL that its flops hold.
    let gold_mid_text = std::fs::read_to_string(&gold_mid)
        .with_context(|| format!("cannot read {}", gold_mid.display()))?;
    let wires = model::register_wires(
        &flat_text,
        &job.top,
        &model::wire_shapes(&gold_mid_text, &job.top),
    );
    if matches!(init, Init::Free) {
        println!(
            "  registers: {} registers of the RTL are held in flops named after them ({} flop bits), {} flop names have no register of the RTL; {} more wires have the same name and range on both sides",
            wires.names.len(),
            wires.bits,
            wires.unpaired,
            wires.shared.len()
        );
    }
    let mut probes = names.clone();
    probes.extend(wires.names.iter().cloned());
    // The shared wires serve the decomposition, which a negative control skips: its model stays small
    // so that the whole-model run has the time to find the difference.
    let shared: Vec<String> = if job.control {
        Vec::new()
    } else {
        wires.shared.clone()
    };
    probes.extend(shared.iter().cloned());
    probes.sort();
    probes.dedup();
    let paired_il = job.work.join("gate-paired.il");
    if !paired_il.exists() {
        std::fs::write(
            &paired_il,
            model::insert_in_module(&flat_text, &job.top, &wires.rtlil),
        )?;
    }
    let gate_il = dir.join("gate.il");
    let gate_pre = dir.join("gate-clock.il");
    let gate_outputs = dir.join("gate_outputs.txt");
    // The x-propagated RTL and the clocked netlist, which are independent again.
    let gold_script: Script<'_> = if gold_il.exists() {
        None
    } else {
        Some((
            model::fill(
                GOLD,
                &[
                    ("gold_mid", path(&gold_mid)),
                    ("top", job.top.clone()),
                    ("gold_il", path(&gold_il)),
                    ("gold_outputs", path(&gold_outputs)),
                    ("probe_select", model::select_args(&probes, &["_d", "_x"])),
                ],
            )?,
            "gold",
            &job.work,
        ))
    };
    let gate_script: Script<'_> = if gate_il.exists() {
        None
    } else {
        Some((
            model::fill(
                GATE,
                &[
                    ("flat_il", path(&paired_il)),
                    ("top", job.top.clone()),
                    ("clocking", clocking(&gate_pre)?),
                    ("gate_init", init.command().to_owned()),
                    ("gate_il", path(&gate_il)),
                    ("gate_outputs", path(&gate_outputs)),
                    ("probe_select", model::select_args(&probes, &[""])),
                ],
            )?,
            "gate",
            &dir,
        ))
    };
    if let Err(e) = yosys_both(job, &gold_script, &gate_script, clock)? {
        return Ok(Err(e));
    }
    let unread = readcheck::x_driven_reads(
        &std::fs::read_to_string(&gold_read_il)
            .with_context(|| format!("cannot read {}", gold_read_il.display()))?,
        &job.top,
    );
    if !unread.is_empty() {
        return Ok(Err(readcheck::refusal(&unread)));
    }
    if !job.multiclock
        && let Some(why) = single_clock_refusal(job, "RTL", &gold_pre)?
    {
        return Ok(Err(why));
    }
    if !job.multiclock
        && let Some(why) = single_clock_refusal(job, "netlist", &gate_pre)?
    {
        return Ok(Err(why));
    }
    let real = listed_names(&gate_outputs)?;
    // The outputs of the RTL side are `<name>_d` and `<name>_x`.
    let mut gold_real: Vec<String> = listed_names(&gold_outputs)?
        .iter()
        .map(|n| {
            n.strip_suffix("_d")
                .or_else(|| n.strip_suffix("_x"))
                .unwrap_or(n)
                .to_owned()
        })
        .collect();
    gold_real.sort();
    gold_real.dedup();
    let gold = model::rtlil_ports(&std::fs::read_to_string(&gold_il)?, "gold")?;
    let gate_text = std::fs::read_to_string(&gate_il)?;
    let mut gate = model::rtlil_ports(&gate_text, "gate")?;
    // A state pair compares bit i of the two vectors, so a register that the two sides declare
    // with different ranges (`[7:4]` against `[3:0]`, ascending against descending) is not paired.
    let unpaired = model::range_mismatch(
        (&std::fs::read_to_string(&gold_read_il)?, &job.top),
        (&gate_text, "gate"),
    );
    gate.retain(|p| !unpaired.contains(&p.name) || real.contains(&p.name));
    let resets = model::parse_resets(&job.resets)?;
    let Wrapper {
        text,
        bits,
        n_outputs,
        n_proof,
    } = model::wrapper(&gold, &gate, &real, &gold_real, &resets, &job.clocks)?;
    let wrapper = dir.join("sec_top.v");
    std::fs::write(&wrapper, text)?;
    let (aig, aim, ywa) = (
        dir.join("model.aig"),
        dir.join("model.aim"),
        dir.join("model.ywa"),
    );
    let top = if job.keep_assertions {
        TOP.to_owned()
    } else {
        let loose = TOP.replace("setattr -set keep 1 t:$assert t:$check\n", "");
        if loose == TOP {
            bail!("sec-top.ys has no line that keeps the assertions");
        }
        loose
    };
    let script = model::fill(
        &top,
        &[
            ("gold_il", path(&gold_il)),
            ("gate_il", path(&gate_il)),
            ("wrapper", path(&wrapper)),
            ("aim", path(&aim)),
            ("ywa", path(&ywa)),
            ("aig", path(&aig)),
        ],
    )?;
    if let Err(e) = yosys_run(job, &script, "top", &dir, clock)? {
        return Ok(Err(e));
    }
    let labels = model::ywa_asserts(&std::fs::read_to_string(&ywa)?)?;
    match aiger_counts(&std::fs::read(&aig)?) {
        Some((bad, 0)) if bad == labels.len() => {}
        Some((_, c)) if c != 0 => {
            return Ok(Err(format!(
                "the model has {c} constraints; the check has none (an assumption would restrict the proof)"
            )));
        }
        _ => {
            return Ok(Err(format!(
                "the model has a different number of bad-state properties than assertions in its map ({})",
                labels.len()
            )));
        }
    }
    // Every assertion of the wrapper is a property of the model, once. A missing label would be
    // an assertion that the model builder merged into another or dropped: it would have no
    // result of its own.
    if !labels_are_exact(&labels, bits.len()) {
        return Ok(Err(format!(
            "the witness map has {} assertions for the {} assertions of the wrapper (labels must be exactly o0 to o{})",
            labels.len(),
            bits.len(),
            bits.len().saturating_sub(1)
        )));
    }
    Ok(Ok(Model {
        aig,
        bits,
        n_outputs,
        n_proof,
        prop_output: labels,
        shared: shared.into_iter().collect(),
    }))
}

/// How a checker run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Run {
    TimedOut,
    Done(Ric3),
}

/// The checker and the limits of the runs.
struct Checker<'a> {
    ric3: &'a Path,
    dir: PathBuf,
    clock: Clock,
    per_output: Duration,
    jobs: usize,
    /// Random simulation has already dropped the pairs it refutes (`simulate_pairs`), so the
    /// run does not simulate the model again.
    presimulated: bool,
}

impl Checker<'_> {
    /// One rIC3 run on `aig` for all its bad-state properties, within `limit` and within the
    /// time that is left. `tag` names the log files. rIC3 1.5.2 does not take a property for
    /// its portfolio (`--prop` is read by the other engines only), so a run for one property
    /// is a run on a model that has no other property (`only`).
    fn run(&self, aig: &Path, limit: Duration, tag: &str) -> Result<Run> {
        let limit = limit.min(self.clock.remaining());
        if limit.is_zero() {
            return Ok(Run::TimedOut);
        }
        Ok(
            match proc::ric3_portfolio(self.ric3, &self.dir, aig, tag, limit)? {
                None => Run::TimedOut,
                Some(r) => Run::Done(r),
            },
        )
    }
}

/// Runs `f` on every item with up to `jobs` threads and returns the results in item order.
#[allow(
    clippy::disallowed_methods,
    reason = "only the external runs overlap; results are kept in item order"
)]
fn par_map<T: Sync, R: Send>(items: &[T], jobs: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..jobs.max(1).min(items.len().max(1)) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let Some(item) = items.get(i) else { break };
                    let r = f(item);
                    if let Ok(mut g) = results.lock() {
                        g[i] = Some(r);
                    }
                }
            });
        }
    });
    results
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect()
}

/// The result of checking a model: the row, the outputs that are not proved, and the reason
/// when the checker refused the model.
type Checked = (SecRow, Vec<(OutputBit, Outcome)>, Option<String>);

/// The outcome of a single output run, before the classification of a difference.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Single {
    Proved,
    Fails,
    TimedOut,
    Undecided(String),
}

fn single(r: Result<Run>) -> Single {
    match r {
        Ok(Run::Done(Ric3::Unsat)) => Single::Proved,
        Ok(Run::Done(Ric3::Sat(_))) => Single::Fails,
        Ok(Run::TimedOut) => Single::TimedOut,
        Ok(Run::Done(Ric3::Unknown)) => {
            Single::Undecided("the checker stopped without a result".to_owned())
        }
        Ok(Run::Done(Ric3::Error(e))) => Single::Undecided(format!("the checker failed: {e}")),
        Err(e) => Single::Undecided(format!("cannot run the checker: {e:#}")),
    }
}

/// The model inputs of the reset ports, with the value that is not active: `(index, value)`.
/// The names come from the map file that sits next to the model (`.aim`).
fn held_inputs(aig: &Path, resets: &[model::Reset]) -> Vec<(usize, bool)> {
    let Ok(text) = std::fs::read_to_string(aig.with_extension("aim")) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|l| {
            let mut t = l.split_whitespace();
            let (kind, idx, off, name) = (t.next()?, t.next()?, t.next()?, t.next()?);
            let r = resets.iter().find(|r| r.port == name)?;
            (kind == "input" && off == "0")
                .then(|| idx.parse().ok().map(|i| (i, !r.active_high)))?
        })
        .collect()
}

/// The most rounds in which state pairs that do not hold are dropped.
const PRUNE_ROUNDS: usize = 12;

/// The properties among `bad` that are state pairs of `model`.
fn pair_props(model: &Model, bad: impl IntoIterator<Item = usize>) -> Vec<usize> {
    let mut v: Vec<usize> = bad
        .into_iter()
        .filter(|&b| {
            model
                .prop_output
                .get(b)
                .is_some_and(|&o| o >= model.n_outputs && o < model.n_proof)
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// The model without the properties `props` (state pairs), as a new file `tag`.
fn without_props(model: &Model, props: &[usize], tag: &str) -> Result<Model> {
    let bytes = sim::drop_bad(&std::fs::read(&model.aig)?, props)?;
    let aig = model.aig.with_file_name(format!("model-{tag}.aig"));
    std::fs::write(&aig, bytes)?;
    // The held-input names of the map file stay valid: the inputs do not change.
    std::fs::copy(model.aig.with_extension("aim"), aig.with_extension("aim"))?;
    let prop_output = model
        .prop_output
        .iter()
        .enumerate()
        .filter(|(i, _)| !props.contains(i))
        .map(|(_, &o)| o)
        .collect();
    Ok(Model {
        aig,
        bits: model.bits.clone(),
        n_outputs: model.n_outputs,
        n_proof: model.n_proof,
        prop_output,
        shared: model.shared.clone(),
    })
}

/// The model with the property `prop` only, as a new file `tag` (the model for a run of one
/// output). The state pairs are not part of it: a failure of the run is a failure of `prop`.
fn only(model: &Model, prop: usize, tag: &str) -> Result<PathBuf> {
    let others: Vec<usize> = (0..model.prop_output.len())
        .filter(|&p| p != prop)
        .collect();
    let bytes = sim::drop_bad(&std::fs::read(&model.aig)?, &others)?;
    let aig = model.aig.with_file_name(format!("model-{tag}.aig"));
    std::fs::write(&aig, bytes)?;
    Ok(aig)
}

/// The properties of `model` that belong to bits from `from` on (the definedness assertions).
fn props_from(model: &Model, from: usize) -> Vec<usize> {
    (0..model.prop_output.len())
        .filter(|&p| model.prop_output[p] >= from)
        .collect()
}

/// The registers of the state pairs `props`, with the number of bits of each, for the messages
/// (at most twelve registers).
fn pair_names(model: &Model, props: &[usize]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for &p in props {
        let port = model.bits[model.prop_output[p]].port.as_str();
        match counts.last_mut() {
            Some((last, n)) if *last == port => *n += 1,
            _ => counts.push((port, 1)),
        }
    }
    let mut names: Vec<String> = counts
        .iter()
        .take(12)
        .map(|(port, n)| format!("{port} ({n})"))
        .collect();
    if counts.len() > 12 {
        names.push(format!("... {} registers", counts.len()));
    }
    names.join(", ")
}

/// Checks `free` and, for a difference, classifies it with the model that `zero` builds.
///
/// The state pairs are candidate invariants. A pair that random simulation or the checker
/// shows to be false is dropped from the model and the run is repeated; this cannot make a
/// proof wrong, because every pair that stays is a property that the checker proves together
/// with the outputs.
fn check(
    design: &str,
    resets: &[model::Reset],
    free: Model,
    zero: &dyn Fn() -> Result<Result<Model, String>>,
    c: &Checker,
    control: bool,
) -> Result<Checked> {
    let pairs0 = free.n_proof - free.n_outputs;
    let mut free = free;
    let mut round = 0;
    let first = loop {
        if !c.presimulated && round < PRUNE_ROUNDS && free.n_outputs < free.n_proof {
            let sim = std::fs::read(&free.aig)
                .map_err(anyhow::Error::from)
                .and_then(|b| sim::parse(&b));
            if let Ok(aig) = sim {
                let held = held_inputs(&free.aig, resets);
                let refuted = aig.refuted(SIM_CYCLES, SIM_ROUNDS, SIM_SEED, &held);
                let dropped = pair_props(&free, (0..refuted.len()).filter(|&i| refuted[i]));
                if !dropped.is_empty() {
                    println!(
                        "  simulation drops {} state pairs: {}",
                        dropped.len(),
                        pair_names(&free, &dropped)
                    );
                    free = without_props(&free, &dropped, &format!("s{round}"))?;
                    round += 1;
                    continue;
                }
            }
        }
        if free.prop_output.is_empty() {
            bail!("the model has no bad-state property");
        }
        let r = c.run(&free.aig, c.clock.remaining(), &format!("all{round}"))?;
        if let Run::Done(Ric3::Sat(bad)) = &r {
            let real = bad
                .iter()
                .any(|&b| free.prop_output.get(b).is_some_and(|&o| o < free.n_outputs));
            let mut dropped = pair_props(&free, bad.iter().copied());
            // The checker shows one failing bit at a time; a wire with one false bit usually
            // has more (a register array), so the pairs of the whole wire go.
            let wires: BTreeSet<&str> = dropped
                .iter()
                .map(|&p| free.bits[free.prop_output[p]].port.as_str())
                .collect();
            let all = pair_props(&free, 0..free.prop_output.len());
            dropped = all
                .into_iter()
                .filter(|&p| wires.contains(free.bits[free.prop_output[p]].port.as_str()))
                .collect();
            if !real && !dropped.is_empty() && round < PRUNE_ROUNDS {
                println!(
                    "  the checker drops {} state pairs: {}",
                    dropped.len(),
                    pair_names(&free, &dropped)
                );
                free = without_props(&free, &dropped, &format!("c{round}"))?;
                round += 1;
                continue;
            }
        }
        break r;
    };
    let kept = free
        .prop_output
        .iter()
        .filter(|&&o| o >= free.n_outputs)
        .count();
    println!("  state pairs kept: {kept} of {pairs0}");
    check_model(design, &free, first, zero, c, control)
}

/// Sets the result of every output of `free` from the first run for all properties.
fn check_model(
    design: &str,
    free: &Model,
    first: Run,
    zero: &dyn Fn() -> Result<Result<Model, String>>,
    c: &Checker,
    control: bool,
) -> Result<Checked> {
    let n = free.n_outputs;
    // Every output has a property (`build` checks the labels); an output is proved only by a
    // result for its property.
    let mut out: Vec<Outcome> = vec![Outcome::Undecided("no result".to_owned()); n];
    let mut failing: Vec<usize> = Vec::new();
    // The properties of the outputs; the state pairs only help the proof.
    let real: Vec<usize> = (0..free.prop_output.len())
        .filter(|&p| free.prop_output[p] < n)
        .collect();
    let set = |out: &mut Vec<Outcome>, prop: usize, o: Outcome| out[free.prop_output[prop]] = o;
    match first {
        Run::TimedOut => real
            .iter()
            .for_each(|&p| set(&mut out, p, Outcome::TimedOut)),
        Run::Done(Ric3::Unsat) => real.iter().for_each(|&p| set(&mut out, p, Outcome::Proved)),
        Run::Done(Ric3::Error(e)) => {
            let outcomes = vec![Outcome::Undecided(e.clone()); n];
            return Ok((SecRow::tally(design, &outcomes, true), Vec::new(), Some(e)));
        }
        Run::Done(Ric3::Unknown) => real.iter().for_each(|&p| {
            set(
                &mut out,
                p,
                Outcome::Undecided("the checker stopped without a result".to_owned()),
            );
        }),
        Run::Done(Ric3::Sat(bad)) => {
            let known: Vec<usize> = bad.into_iter().filter(|b| real.contains(b)).collect();
            failing.extend(known.iter().map(|&b| free.prop_output[b]));
            let rest: Vec<usize> = real
                .iter()
                .copied()
                .filter(|p| !known.contains(p))
                .collect();
            let rest = if control {
                // One difference is the answer of a negative control.
                for &p in &rest {
                    set(
                        &mut out,
                        p,
                        Outcome::Undecided("not run (negative control)".to_owned()),
                    );
                }
                Vec::new()
            } else {
                rest
            };
            let results = par_map(&rest, c.jobs, |&p| {
                single(
                    only(free, p, &format!("p{p}"))
                        .and_then(|aig| c.run(&aig, c.per_output, &format!("p{p}"))),
                )
            });
            for (&p, r) in rest.iter().zip(results) {
                match r {
                    Single::Proved => set(&mut out, p, Outcome::Proved),
                    Single::Fails => failing.push(free.prop_output[p]),
                    Single::TimedOut => set(&mut out, p, Outcome::TimedOut),
                    Single::Undecided(w) => set(&mut out, p, Outcome::Undecided(w)),
                }
            }
        }
    }
    failing.sort_unstable();
    failing.dedup();
    if !failing.is_empty() {
        classify(zero, c, &failing, &mut out)?;
    }
    let row = SecRow::tally(design, &out, false);
    let details = out
        .into_iter()
        .enumerate()
        .filter(|(_, o)| *o != Outcome::Proved)
        .map(|(i, o)| (free.bits[i].clone(), o))
        .collect();
    Ok((row, details, None))
}

/// Sets the outcome of every failing output: a difference that is gone when the unreset flops of
/// the gate start at 0 needs an unknown initial value.
fn classify(
    zero: &dyn Fn() -> Result<Result<Model, String>>,
    c: &Checker,
    failing: &[usize],
    out: &mut [Outcome],
) -> Result<()> {
    for &o in failing {
        out[o] = Outcome::Differs;
    }
    let Ok(zero) = zero()? else {
        // No second model: every difference stays a plain difference.
        return Ok(());
    };
    let results = par_map(failing, c.jobs, |&o| match zero.prop_of(o) {
        // Not possible: `build` requires a property for every output.
        None => Single::Fails,
        Some(p) => single(
            only(&zero, p, &format!("z{p}"))
                .and_then(|aig| c.run(&aig, c.per_output, &format!("z{p}"))),
        ),
    });
    for (&o, r) in failing.iter().zip(results) {
        if r == Single::Proved {
            out[o] = Outcome::DiffersUnreset;
        }
    }
    Ok(())
}

/// The outputs of the RTL that no reachable state defines.
///
/// `vac` is the model with the definedness assertions only: its bad-state property of an output
/// bit holds in a state where the RTL output is defined (not x) after the first step. Random
/// simulation shows most of them; the checker is asked for the rest, and a property it proves
/// unreachable is an output that is x in every reachable state. A proof against such an output
/// proves nothing (an x bit of the RTL matches any bit of the netlist), so the output is
/// `Vacuous`. An output for which no answer comes is `Undecided`.
fn vacuity(vac: &Model, resets: &[model::Reset], c: &Checker) -> Result<Vec<(usize, Outcome)>> {
    let n = vac.prop_output.len();
    let output_of = |p: usize| vac.prop_output[p] - vac.n_proof;
    let mut result: Vec<(usize, Outcome)> = Vec::new();
    let mut todo: Vec<usize> = (0..n).collect();
    let sim = std::fs::read(&vac.aig)
        .map_err(anyhow::Error::from)
        .and_then(|b| sim::parse(&b));
    if let Ok(aig) = sim {
        let held = held_inputs(&vac.aig, resets);
        let hit = aig.refuted(SIM_CYCLES, SIM_ROUNDS, SIM_SEED, &held);
        todo.retain(|&p| !hit.get(p).copied().unwrap_or(false));
    }
    let by_simulation = n - todo.len();
    let mut round = 0;
    while !todo.is_empty() {
        let drop: Vec<usize> = (0..n).filter(|p| !todo.contains(p)).collect();
        let aig = vac.aig.with_file_name(format!("model-v{round}.aig"));
        std::fs::write(&aig, sim::drop_bad(&std::fs::read(&vac.aig)?, &drop)?)?;
        let undecided = |why: &str, todo: &[usize], result: &mut Vec<(usize, Outcome)>| {
            result.extend(todo.iter().map(|&p| {
                (
                    output_of(p),
                    Outcome::Undecided(format!(
                        "could not show that the RTL output is defined: {why}"
                    )),
                )
            }));
        };
        match c.run(&aig, c.clock.remaining(), &format!("v{round}"))? {
            Run::Done(Ric3::Unsat) => {
                result.extend(todo.iter().map(|&p| (output_of(p), Outcome::Vacuous)));
                break;
            }
            Run::Done(Ric3::Sat(bad)) => {
                let before = todo.len();
                let found: BTreeSet<usize> = bad.into_iter().filter(|&b| b < todo.len()).collect();
                todo = todo
                    .iter()
                    .enumerate()
                    .filter(|(k, _)| !found.contains(k))
                    .map(|(_, &p)| p)
                    .collect();
                if todo.len() == before {
                    undecided("the checker named no property", &todo, &mut result);
                    break;
                }
            }
            Run::TimedOut => {
                undecided("no result before the time limit", &todo, &mut result);
                break;
            }
            Run::Done(Ric3::Unknown) => {
                undecided("the checker stopped without a result", &todo, &mut result);
                break;
            }
            Run::Done(Ric3::Error(e)) => {
                undecided(&e, &todo, &mut result);
                break;
            }
        }
        round += 1;
    }
    println!(
        "  definedness of the RTL outputs: {n} bits, {by_simulation} by simulation, {} not defined in any reachable state, {} undecided",
        result
            .iter()
            .filter(|(_, o)| *o == Outcome::Vacuous)
            .count(),
        result
            .iter()
            .filter(|(_, o)| matches!(o, Outcome::Undecided(_)))
            .count(),
    );
    Ok(result)
}

/// The row after the definedness of the outputs: an output the RTL leaves x in every state is
/// vacuous, never proved.
fn settle(
    design: &str,
    vac: &Model,
    resets: &[model::Reset],
    checker: &Checker,
    failing: &[(OutputBit, Outcome)],
) -> Result<(SecRow, Vec<(OutputBit, Outcome)>)> {
    let mut out = vec![Outcome::Proved; vac.n_outputs];
    for (bit, outcome) in failing {
        if let Some(i) = vac.bits[..vac.n_outputs].iter().position(|b| b == bit) {
            out[i] = outcome.clone();
        }
    }
    // The same clock: `timeout_s` bounds the whole run.
    if out
        .iter()
        .all(|o| matches!(o, Outcome::Proved | Outcome::Vacuous))
    {
        for (i, outcome) in vacuity(vac, resets, checker)? {
            out[i] = outcome;
        }
    }
    let row = SecRow::tally(design, &out, false);
    let failing = out
        .into_iter()
        .enumerate()
        .filter(|(_, o)| *o != Outcome::Proved)
        .map(|(i, o)| (vac.bits[i].clone(), o))
        .collect();
    Ok((row, failing))
}

/// The report of a run that could not start.
fn refused(job: &Job, why: String, start: Instant) -> Report {
    Report {
        row: SecRow::refused(&job.name, 0),
        failing: Vec::new(),
        reason: Some(why),
        seconds: start.elapsed().as_secs_f64(),
        peak_child_mib: proc::peak_child_mib(),
        decomposition: None,
        decomposed: Vec::new(),
    }
}

/// Runs the whole check of `job`.
///
/// # Errors
/// A file that cannot be written, or an input that does not match (ports, reset or clock
/// names). A tool that refuses the model gives a `refused` row, not an error.
#[allow(
    clippy::disallowed_methods,
    clippy::too_many_lines,
    reason = "wall time is printed, not stored; one sequence of stages"
)]
pub fn run(job: &Job) -> Result<Report> {
    let start = Instant::now();
    if job.clocks.is_empty() {
        return Ok(refused(
            job,
            format!(
                "design `{}` has no clock; the check does not assume one",
                job.name
            ),
            start,
        ));
    }
    if !job.multiclock && job.clocks.len() != 1 {
        return Ok(refused(
            job,
            format!(
                "design `{}` has {} clocks but is modelled with one",
                job.name,
                job.clocks.len()
            ),
            start,
        ));
    }
    if job.work.exists() {
        std::fs::remove_dir_all(&job.work)?;
    }
    std::fs::create_dir_all(&job.work)?;
    let clock = Clock::new(Duration::from_secs(job.config.timeout_s));
    let mut checker = Checker {
        ric3: &job.ric3,
        dir: job.work.clone(),
        clock,
        per_output: Duration::from_secs(job.config.per_output_s),
        jobs: job.config.jobs,
        presimulated: false,
    };
    let resets = model::parse_resets(&job.resets)?;
    let all = match build(job, Init::Free, clock)? {
        Ok(m) => m,
        Err(why) => return Ok(refused(job, why, start)),
    };
    // The proof model has no definedness assertion, the definedness model nothing else.
    let split = |m: &Model, tag: &str| -> Result<(Model, Model)> {
        let vac_props = props_from(m, m.n_proof);
        let proof_props: Vec<usize> = (0..m.prop_output.len())
            .filter(|p| !vac_props.contains(p))
            .collect();
        Ok((
            without_props(m, &vac_props, &format!("{tag}proof"))?,
            without_props(m, &proof_props, &format!("{tag}vac"))?,
        ))
    };
    let (free, vac) = split(&all, "")?;
    println!(
        "  model: {} outputs, {} state pairs, {} bad-state properties ({:.1} s)",
        free.n_outputs,
        free.n_proof - free.n_outputs,
        free.prop_output.len(),
        start.elapsed().as_secs_f64()
    );
    let zero = || {
        build(job, Init::Zero, clock)?.map_or_else(
            |why| Ok(Err(why)),
            |m| split(&m, "z").map(|(proof, _)| Ok(proof)),
        )
    };
    // Random simulation drops the pairs that are false in a run, once for the decomposition and
    // the whole-model run. It counts against the share of time of the decomposition (a negative
    // control has no decomposition and the whole time), and a stopped simulation drops fewer.
    let aig = sim::parse(&std::fs::read(&free.aig)?)?;
    let cone_clock = Clock::new(clock.remaining() * 2 / 5);
    let sim_clock = if job.control { clock } else { cone_clock };
    let (by_sim, sim_complete) =
        simulate_pairs(&free, &aig, &resets, &|| sim_clock.remaining().is_zero());
    checker.presimulated = sim_complete;
    // The decomposed proof first: outputs it proves leave the whole-model run. A negative
    // control wants the difference and the decomposition only proves, so it skips it.
    let decomposed = if job.control {
        None
    } else {
        Some(decompose(job, &free, &aig, &by_sim, cone_clock)?)
    };
    let proved = decomposed
        .as_ref()
        .map(|d| d.proved.clone())
        .unwrap_or_default();
    let (mut row, mut failing, reason) = if proved.len() == free.n_outputs {
        (SecRow::tally(&job.name, &[], false), Vec::new(), None)
    } else {
        let mut done = left_to_the_decomposition(&free, &proved);
        done.extend(by_sim.iter().copied());
        done.sort_unstable();
        done.dedup();
        let rest = without_props(&free, &done, "rest")?;
        let (row, failing, reason) = check(&job.name, &resets, rest, &zero, &checker, job.control)?;
        let failing = without_proved(failing, &free.bits, free.n_outputs, &proved);
        (row, failing, reason)
    };
    if reason.is_none() {
        (row, failing) = settle(&job.name, &vac, &resets, &checker, &failing)?;
    }
    Ok(Report {
        row,
        failing,
        reason,
        seconds: start.elapsed().as_secs_f64(),
        peak_child_mib: proc::peak_child_mib(),
        decomposition: decomposed.map(|d| d.stats),
        decomposed: proved
            .iter()
            .filter_map(|&i| free.bits.get(i).cloned())
            .collect(),
    })
}

/// The entries of `failing` that do not name an output bit the decomposition proved. An output
/// has no property in the model of the whole-model run when it was proved, so the run reports
/// it as without a result; `proved` holds output bit indices (positions in `bits`), not
/// property indices.
fn without_proved(
    failing: Vec<(OutputBit, Outcome)>,
    bits: &[OutputBit],
    n_outputs: usize,
    proved: &BTreeSet<usize>,
) -> Vec<(OutputBit, Outcome)> {
    failing
        .into_iter()
        .filter(|(b, _)| {
            !bits[..n_outputs]
                .iter()
                .position(|x| x == b)
                .is_some_and(|i| proved.contains(&i))
        })
        .collect()
}

/// The pairs (property indices) that random simulation refutes, and whether the simulation ran
/// to its end. `stop` ends it early, which refutes fewer pairs.
fn simulate_pairs(
    free: &Model,
    aig: &sim::Aig,
    resets: &[model::Reset],
    stop: &dyn Fn() -> bool,
) -> (Vec<usize>, bool) {
    if free.n_outputs == free.n_proof {
        return (Vec::new(), true);
    }
    let held = held_inputs(&free.aig, resets);
    let (refuted, complete) = aig.refuted_until(SIM_CYCLES, SIM_ROUNDS, SIM_SEED, &held, stop);
    let by_sim: Vec<usize> = pair_props(free, 0..free.prop_output.len())
        .into_iter()
        .filter(|&p| refuted.get(p).copied().unwrap_or(false))
        .collect();
    if !by_sim.is_empty() {
        println!(
            "  simulation refutes {} candidate pairs: {}",
            by_sim.len(),
            pair_names(free, &by_sim)
        );
    }
    (by_sim, complete)
}

/// The properties that the whole-model run does not get: the outputs that the decomposition
/// proved and the shared wires (they make the model larger and are no registers of the design).
fn left_to_the_decomposition(model: &Model, proved: &BTreeSet<usize>) -> Vec<usize> {
    (0..model.prop_output.len())
        .filter(|&p| {
            let o = model.prop_output[p];
            proved.contains(&o)
                || (o >= model.n_outputs && model.shared.contains(&model.bits[o].port))
        })
        .collect()
}

/// The register correspondence (`induct.rs`) on the pairs that random simulation did not refute
/// (`by_sim` are the ones it did). `cone_clock` is the share of time of the decomposition.
#[allow(
    clippy::disallowed_methods,
    reason = "wall time is printed, not stored"
)]
fn decompose(
    job: &Job,
    free: &Model,
    aig: &sim::Aig,
    by_sim: &[usize],
    cone_clock: Clock,
) -> Result<induct::Decomposed> {
    let begin = Instant::now();
    let mut candidates = pair_props(free, 0..free.prop_output.len());
    let n0 = candidates.len();
    let sim_set: BTreeSet<usize> = by_sim.iter().copied().collect();
    candidates.retain(|p| !sim_set.contains(p));
    let sim_dropped = n0 - candidates.len();
    let dir = job.work.join("cones");
    std::fs::create_dir_all(&dir)?;
    let limit = Duration::from_secs(job.config.cone_s);
    let ric3 = induct::ric3_solver(&job.ric3, dir.clone(), limit, cone_clock);
    let abc_path = job.yosys.with_file_name("yosys-abc");
    if job.config.cone_engine == ConeEngine::Abc && !abc_path.is_file() {
        bail!(
            "the cone checks of the decomposition need ABC, and `{}` is not there (it sits next to Yosys, `SC_YOSYS`); set `[sec] cone_engine = \"ric3\"` to use rIC3 instead",
            abc_path.display()
        );
    }
    let abc = induct::abc_solver(&abc_path, dir, limit, cone_clock);
    let cone: &induct::Solver<'_> = match job.config.cone_engine {
        ConeEngine::Abc => &abc,
        ConeEngine::Ric3 => &ric3,
    };
    let expired = || cone_clock.remaining().is_zero();
    let d = induct::decompose(
        free,
        aig,
        &candidates,
        (&ric3, cone),
        induct::Settings {
            jobs: job.config.cone_jobs,
            group: job.config.cone_group,
            expired: &expired,
        },
    );
    let s = &d.stats;
    println!(
        "  decomposition: {} registers; {} candidate pairs, {} dropped by simulation, {} by the base, {} by the cone closure, {} by the step ({} rounds), {} kept",
        s.latches,
        s.pairs + sim_dropped,
        sim_dropped,
        s.pairs_base_dropped,
        s.pairs_closure_dropped,
        s.pairs_step_dropped,
        s.rounds,
        s.pairs_kept
    );
    println!(
        "  decomposition: {} of {} outputs proved ({} fail the base, {} read registers that no kept pair covers, {} fail the step); {} cone checks ({} cached, {} without result) ({:.1} s)",
        d.proved.len(),
        s.outputs,
        s.outputs_base_failed,
        s.outputs_uncovered,
        s.outputs_step_failed,
        s.checks,
        s.cached,
        s.unknown,
        begin.elapsed().as_secs_f64()
    );
    if !s.uncovered.is_empty() {
        let map = std::fs::read_to_string(free.aig.with_extension("aim")).unwrap_or_default();
        let names: std::collections::BTreeMap<usize, &str> = map
            .lines()
            .filter_map(|l| {
                let mut t = l.split_whitespace();
                (t.next()? == "latch").then_some(())?;
                let idx = t.next()?.parse().ok()?;
                t.next()?;
                Some((idx, t.next()?))
            })
            .collect();
        let list: Vec<String> = s
            .uncovered
            .iter()
            .take(12)
            .map(|(j, n)| {
                format!(
                    "{} ({n})",
                    names.get(j).copied().unwrap_or("register of the RTL side")
                )
            })
            .collect();
        println!(
            "  registers read by goals left out and covered by no pair (latch, goals): {}",
            list.join(", ")
        );
    }
    Ok(d)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::os::unix::fs::PermissionsExt as _;

    use super::verdict::Verdict;
    use super::*;

    /// A stub checker: a shell script that prints recorded rIC3 text.
    fn stub(dir: &Path, body: &str) -> PathBuf {
        let p = dir.join("ric3");
        // The model is the argument before the last (`portfolio`), with or without `--cex`.
        let find = "for a in \"$@\"; do p=\"$l\"; l=\"$a\"; done; aig=\"$p\"\n";
        std::fs::write(&p, format!("#!/bin/sh\n{find}{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// The body of a stub that checks the model it is given the way rIC3 1.5.2 does: it reads
    /// all bad-state properties of the file (the argument before the last), takes no notice of `--prop`,
    /// and says `SAT` with the properties that hold in the model, or `UNSAT`. In these models
    /// the literal 2 is a property that the checker finds (the latch is never 1 in a
    /// simulation, so only the checker can find it) and the literal 0 never holds. With
    /// `first` the witness names only the first property that holds.
    fn mini(first: bool) -> String {
        format!(
            "bad=''; i=0\n\
             for l in $(tail -n +3 \"$aig\"); do\n  if [ \"$l\" = 2 ]; then bad=\"$bad b$i\"; fi\n  i=$((i+1))\ndone\n\
             if [ -z \"$bad\" ]; then printf 'UNSAT\\n0\\n'; exit 0; fi\n\
             {pick}\
             printf 'SAT\\n1\\n%s\\n000\\n.\\n' \"${{bad# }}\"",
            pick = if first {
                "set -- $bad; bad=\" $1\"\n"
            } else {
                ""
            }
        )
    }

    /// A binary AIGER model with one latch (never 1) and the bad-state literals `lits`.
    fn aiger(lits: &[u32]) -> Vec<u8> {
        let mut b = format!("aig 1 0 1 0 0 {}\n0\n", lits.len()).into_bytes();
        for l in lits {
            b.extend_from_slice(format!("{l}\n").as_bytes());
        }
        b
    }

    /// A model of `no` output bits (port `q`) and `np` state pairs (ports `r0`, `r1`, ...).
    /// `props` lists, in property order, the bit of each bad-state property and its literal.
    fn model_with(dir: &Path, name: &str, no: usize, np: usize, props: &[(usize, u32)]) -> Model {
        let aig = dir.join(name);
        std::fs::create_dir_all(dir).unwrap();
        let lits: Vec<u32> = props.iter().map(|p| p.1).collect();
        std::fs::write(&aig, aiger(&lits)).unwrap();
        std::fs::write(aig.with_extension("aim"), "").unwrap();
        let mut bits: Vec<OutputBit> = (0..no)
            .map(|bit| OutputBit {
                port: "q".to_owned(),
                bit,
            })
            .collect();
        bits.extend((0..np).map(|k| OutputBit {
            port: format!("r{k}"),
            bit: 0,
        }));
        Model {
            aig,
            bits,
            n_outputs: no,
            n_proof: no + np,
            prop_output: props.iter().map(|p| p.0).collect(),
            shared: BTreeSet::new(),
        }
    }

    /// Three output bits; output 0 holds (literal 0), outputs 1 and 2 have the literals `a` and
    /// `b` (the properties 1 and 2).
    fn model(dir: &Path, name: &str, a: u32, b: u32) -> Model {
        model_with(dir, name, 3, 0, &[(0, 0), (1, a), (2, b)])
    }

    fn checker<'a>(ric3: &'a Path, dir: &Path, secs: u64) -> Checker<'a> {
        Checker {
            ric3,
            dir: dir.to_path_buf(),
            clock: Clock::new(Duration::from_secs(secs)),
            per_output: Duration::from_secs(secs),
            jobs: 2,
            presimulated: false,
        }
    }

    #[allow(
        clippy::unnecessary_wraps,
        reason = "the type of the `zero` argument of `check`"
    )]
    fn no_second_model() -> Result<Result<Model, String>> {
        Ok(Err("not needed".to_owned()))
    }

    #[test]
    fn a_proof_of_all_properties_passes() {
        let d = tempfile::tempdir().unwrap();
        let ric3 = stub(d.path(), &mini(false));
        let m = model(d.path(), "m.aig", 0, 0);
        let (row, failing, _) = check(
            "d",
            &[],
            m,
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert_eq!((row.outputs, row.proved), (3, 3));
        assert!(row.passes());
        assert_eq!(failing.len(), 0);
    }

    #[test]
    fn timeout_is_fail() {
        // The stub would run for `STUB_SECONDS` if nothing stopped it. A real subprocess limit
        // cannot be counted, so the bound is the stub's own length: any slack below it is
        // load, and only a run that was never stopped reaches it.
        const STUB_SECONDS: u64 = 120;
        let d = tempfile::tempdir().unwrap();
        let ric3 = stub(d.path(), &format!("sleep {STUB_SECONDS}"));
        let m = model(d.path(), "m.aig", 0, 0);
        #[allow(clippy::disallowed_methods, reason = "measures the test only")]
        let t = Instant::now();
        let (row, failing, _) = check(
            "d",
            &[],
            m,
            &no_second_model,
            &checker(&ric3, d.path(), 1),
            false,
        )
        .unwrap();
        assert!(
            t.elapsed() < Duration::from_secs(STUB_SECONDS),
            "the run was not stopped"
        );
        assert_eq!(row.verdict, Verdict::Timeout);
        assert_eq!(
            (row.proved, row.undecided),
            (0, 3),
            "no output is proved without a result"
        );
        assert!(!row.passes());
        assert!(failing.iter().all(|(_, o)| *o == Outcome::TimedOut));
        let report = Report {
            row,
            failing,
            reason: None,
            seconds: 0.0,
            peak_child_mib: 0.0,
            decomposition: None,
            decomposed: Vec::new(),
        };
        assert!(report.finish().unwrap_err().to_string().contains("timeout"));
    }

    #[test]
    fn a_difference_of_one_output_is_not_a_difference_of_the_other() {
        // Property 0 fails, property 1 holds. The checker ignores `--prop` as rIC3 1.5.2 does,
        // so a single output run on the whole model would say that property 1 fails too.
        let d = tempfile::tempdir().unwrap();
        let ric3 = stub(d.path(), &mini(false));
        let m = model(d.path(), "m.aig", 2, 0);
        let (row, failing, _) = check(
            "d",
            &[],
            m,
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert_eq!(row.verdict, Verdict::Differs);
        assert_eq!((row.proved, row.differs), (2, 1));
        assert_eq!(
            failing,
            [(
                OutputBit {
                    port: "q".to_owned(),
                    bit: 1
                },
                Outcome::Differs
            )]
        );
        let report = Report {
            row,
            failing,
            reason: None,
            seconds: 0.0,
            peak_child_mib: 0.0,
            decomposition: None,
            decomposed: Vec::new(),
        };
        assert!(
            report.finish().is_err(),
            "a difference must fail the command"
        );
    }

    #[test]
    fn single_output_runs_list_every_failing_output() {
        let d = tempfile::tempdir().unwrap();
        // The run for all properties names the first failing property only (property 0). The
        // properties 1 and 3 hold, 2 fails: only the output of property 2 is added.
        let ric3 = stub(d.path(), &mini(true));
        let m = model_with(
            d.path(),
            "m.aig",
            5,
            0,
            &[(0, 0), (1, 2), (2, 0), (3, 2), (4, 0)],
        );
        let (row, failing, _) = check(
            "d",
            &[],
            m,
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert_eq!(
            (row.proved, row.differs, row.verdict),
            (3, 2, Verdict::Differs)
        );
        let bits: Vec<usize> = failing.iter().map(|(b, _)| b.bit).collect();
        assert_eq!(bits, [1, 3]);
    }

    #[test]
    fn unreset_difference_is_its_own_class() {
        let d = tempfile::tempdir().unwrap();
        // The model with free initial values fails on property 0. In the model with initial
        // value 0 property 0 holds and property 1 fails: the difference of output 1 needs the
        // unknown start, and the failure of the other property must not be taken for it.
        let ric3 = stub(d.path(), &mini(false));
        let free = model(d.path(), "free.aig", 2, 0);
        let zero_model = model(&d.path().join("zdir"), "zero.aig", 0, 2);
        let zero = || Ok(Ok(zero_model.clone()));
        let (row, failing, _) =
            check("d", &[], free, &zero, &checker(&ric3, d.path(), 60), false).unwrap();
        assert_eq!(row.verdict, Verdict::DiffersUnreset);
        assert_eq!((row.differs, row.differs_unreset, row.proved), (0, 1, 2));
        assert_eq!(failing[0].1, Outcome::DiffersUnreset);
        assert!(!row.passes());
        // When the property fails with initial value 0 too, it is a plain difference.
        let free = model(d.path(), "free2.aig", 2, 0);
        let zero_model = model(&d.path().join("zdir"), "zero2.aig", 2, 0);
        let zero = || Ok(Ok(zero_model.clone()));
        let (row, _, _) =
            check("d", &[], free, &zero, &checker(&ric3, d.path(), 60), false).unwrap();
        assert_eq!((row.differs, row.differs_unreset), (1, 0));
    }

    #[test]
    fn a_difference_without_a_decided_zero_run_stays_a_plain_difference() {
        let d = tempfile::tempdir().unwrap();
        // The run on the model with initial value 0 stops without a result, or runs out of
        // time: the class of the difference is not known, so it is not `differs_unreset`.
        let free = model(d.path(), "free.aig", 2, 0);
        let zero_model = model(&d.path().join("zdir"), "zero.aig", 0, 0);
        let zero = || Ok(Ok(zero_model.clone()));
        for zero_run in ["printf 'UNKNOWN\\n2\\n'", "sleep 120"] {
            let body = format!(
                "case \"$aig\" in *zdir*) {zero_run};; esac\n{}",
                mini(false)
            );
            let ric3 = stub(d.path(), &body);
            let c = Checker {
                per_output: Duration::from_secs(1),
                ..checker(&ric3, d.path(), 30)
            };
            let (row, _, _) = check("d", &[], free.clone(), &zero, &c, false).unwrap();
            assert_eq!((row.differs, row.differs_unreset), (1, 0), "{zero_run}");
            assert_eq!(row.verdict, Verdict::Differs);
        }
    }

    #[test]
    fn a_negative_control_stops_after_the_first_difference() {
        let d = tempfile::tempdir().unwrap();
        // A run for a single output would fail the stub: the control must not start one.
        let body = format!(
            "case \"$aig\" in *model-p*) echo 'single output run' >&2; exit 1;; esac\n{}",
            mini(true)
        );
        let ric3 = stub(d.path(), &body);
        let m = model(d.path(), "m.aig", 2, 2);
        let (row, failing, _) = check(
            "d",
            &[],
            m,
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            true,
        )
        .unwrap();
        assert_eq!((row.differs, row.proved, row.undecided), (1, 0, 2));
        assert_eq!(row.verdict, Verdict::Differs);
        assert!(failing.iter().any(
            |(b, o)| b.bit == 2 && matches!(o, Outcome::Undecided(w) if w.contains("not run"))
        ));
        assert!(failing.iter().any(
            |(b, o)| b.bit == 0 && matches!(o, Outcome::Undecided(w) if w.contains("not run"))
        ));
    }

    #[test]
    fn a_failing_pair_alone_is_dropped_and_never_an_output() {
        let d = tempfile::tempdir().unwrap();
        // Three outputs that hold and two state pairs (wires r0 and r1); the pair r0 fails and
        // only the checker finds it. The run is repeated without it.
        let ric3 = stub(d.path(), &mini(false));
        let m = model_with(
            d.path(),
            "m.aig",
            3,
            2,
            &[(0, 0), (1, 0), (2, 0), (3, 2), (4, 0)],
        );
        let (row, failing, _) = check(
            "d",
            &[],
            m,
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert!(row.passes(), "{}", row.line());
        assert_eq!(failing.len(), 0);
        // The model of the second run has the two outputs and the pair r1, in this order.
        let rest = std::fs::read(d.path().join("model-c0.aig")).unwrap();
        assert_eq!(rest, aiger(&[0, 0, 0, 0]));
        assert!(!d.path().join("model-c1.aig").exists());
    }

    #[test]
    fn a_pair_that_simulation_refutes_is_dropped_without_the_checker() {
        let d = tempfile::tempdir().unwrap();
        // The literal 1 always holds. As a pair it is dropped by the simulation; as an output it
        // is not touched.
        let ric3 = stub(d.path(), &mini(false));
        let m = model_with(d.path(), "m.aig", 2, 1, &[(0, 0), (1, 0), (2, 1)]);
        let (row, _, _) = check(
            "d",
            &[],
            m,
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert!(row.passes());
        assert_eq!(
            std::fs::read(d.path().join("model-s0.aig")).unwrap(),
            aiger(&[0, 0])
        );
    }

    #[test]
    fn the_simulation_runs_once_and_a_run_after_it_does_not_repeat_it() {
        let d = tempfile::tempdir().unwrap();
        let ric3 = stub(d.path(), &mini(false));
        let m = model_with(d.path(), "m.aig", 2, 1, &[(0, 0), (1, 0), (2, 1)]);
        let aig = sim::parse(&std::fs::read(&m.aig).unwrap()).unwrap();
        // The pair (property 2) is refuted; a stopped simulation says it is not complete.
        let (by_sim, complete) = simulate_pairs(&m, &aig, &[], &|| false);
        assert_eq!((by_sim, complete), (vec![2], true));
        let (by_sim, complete) = simulate_pairs(&m, &aig, &[], &|| true);
        assert_eq!((by_sim, complete), (vec![], false));
        // A run that is told the simulation is done does not simulate: the false pair stays.
        let mut c = checker(&ric3, d.path(), 60);
        c.presimulated = true;
        check("d", &[], m, &no_second_model, &c, false).unwrap();
        assert!(!d.path().join("model-s0.aig").exists());
    }

    #[test]
    fn after_the_most_rounds_the_outputs_are_still_decided() {
        let d = tempfile::tempdir().unwrap();
        // More failing pairs than rounds, and the witness names one at a time. When the rounds
        // are used up the pairs that are left stay, the run for all properties still fails, and
        // every output is decided by a run on its own.
        let n_pairs = PRUNE_ROUNDS + 3;
        let ric3 = stub(d.path(), &mini(true));
        let mut props = vec![(0, 0), (1, 0)];
        props.extend((0..n_pairs).map(|k| (2 + k, 2)));
        let m = model_with(d.path(), "m.aig", 2, n_pairs, &props);
        let (row, failing, _) = check(
            "d",
            &[],
            m,
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert!(row.passes(), "{}", row.line());
        assert_eq!((row.outputs, row.proved), (2, 2));
        assert_eq!(failing.len(), 0);
        assert!(
            d.path()
                .join(format!("model-c{}.aig", PRUNE_ROUNDS - 1))
                .exists()
        );
        assert!(!d.path().join(format!("model-c{PRUNE_ROUNDS}.aig")).exists());
    }

    #[test]
    fn dropping_pairs_keeps_every_output_property() {
        let d = tempfile::tempdir().unwrap();
        let m = model_with(
            d.path(),
            "m.aig",
            3,
            2,
            &[(0, 0), (1, 0), (2, 0), (3, 2), (4, 2)],
        );
        // A witness that names outputs and pairs: only the pairs are candidates.
        assert_eq!(pair_props(&m, [0, 1, 2, 3, 4]), [3, 4]);
        assert_eq!(pair_props(&m, [0, 2]), Vec::<usize>::new());
        let rest = without_props(&m, &[3, 4], "t").unwrap();
        assert_eq!(rest.prop_output, [0, 1, 2]);
        assert_eq!(std::fs::read(&rest.aig).unwrap(), aiger(&[0, 0, 0]));
        let some = without_props(&m, &[4], "u").unwrap();
        assert_eq!(some.prop_output, [0, 1, 2, 3]);
        // The model of one output has that property only.
        let one = only(&m, 1, "o").unwrap();
        assert_eq!(std::fs::read(one).unwrap(), aiger(&[0]));
    }

    #[test]
    fn an_output_that_is_never_defined_is_vacuous() {
        let d = tempfile::tempdir().unwrap();
        // The definedness model: bits 0..3 are the outputs (no state pairs), bits 3..6 the
        // assertions, with the literals 1 (a simulation finds a defined state), 2 (only the
        // checker does) and 0 (no state is defined).
        let vac = model_with(d.path(), "vac.aig", 3, 0, &[(3, 1), (4, 2), (5, 0)]);
        let vac = Model {
            bits: (0..6)
                .map(|bit| OutputBit {
                    port: "q".to_owned(),
                    bit: bit % 3,
                })
                .collect(),
            ..vac
        };
        let ric3 = stub(d.path(), &mini(false));
        let found = vacuity(&vac, &[], &checker(&ric3, d.path(), 60)).unwrap();
        assert_eq!(found, [(2, Outcome::Vacuous)]);
        // No answer: not vacuous, not proved either.
        let ric3 = stub(d.path(), "sleep 120");
        let found = vacuity(&vac, &[], &checker(&ric3, d.path(), 1)).unwrap();
        assert_eq!(found.len(), 2, "{found:?}");
        assert!(
            found
                .iter()
                .all(|(_, o)| matches!(o, Outcome::Undecided(_)))
        );
    }

    #[test]
    fn a_model_with_a_missing_or_repeated_assertion_label_is_refused() {
        assert!(labels_are_exact(&[2, 0, 1], 3));
        // An assertion that the model builder merged into another has no label.
        assert!(!labels_are_exact(&[0, 2], 3));
        assert!(!labels_are_exact(&[0, 1, 1], 3));
        assert!(!labels_are_exact(&[0, 1, 2, 3], 3));
    }

    #[test]
    fn a_design_without_a_clock_is_refused() {
        let job = |clocks: &[&str], multiclock: bool| Job {
            name: "d".to_owned(),
            top: "d".to_owned(),
            gold_read: String::new(),
            netlist: PathBuf::from("/nonexistent/n.v"),
            liberty: PathBuf::from("/nonexistent/l.lib"),
            models: PathBuf::from("/nonexistent"),
            resets: Vec::new(),
            clocks: clocks.iter().map(|c| (*c).to_owned()).collect(),
            work: PathBuf::from("/nonexistent/work"),
            yosys: PathBuf::from("/nonexistent/yosys"),
            ric3: PathBuf::from("/nonexistent/ric3"),
            config: Config {
                timeout_s: 1,
                per_output_s: 1,
                jobs: 1,
                cone_jobs: 1,
                cone_group: 4,
                cone_s: 60,
                cone_engine: ConeEngine::Abc,
            },
            multiclock,
            control: false,
            keep_assertions: true,
        };
        let r = run(&job(&[], false)).unwrap();
        assert_eq!(r.row.verdict, Verdict::Refused);
        assert!(r.reason.as_deref().unwrap().contains("has no clock"));
        assert!(!r.row.passes());
        let r = run(&job(&["a", "b"], false)).unwrap();
        assert!(r.reason.as_deref().unwrap().contains("2 clocks"));
    }

    #[test]
    fn failing_outputs_are_grouped_by_port_and_result() {
        let bit = |port: &str, bit: usize| OutputBit {
            port: port.to_owned(),
            bit,
        };
        let failing = vec![
            (bit("a", 0), Outcome::Differs),
            (bit("a", 1), Outcome::Differs),
            (bit("a", 2), Outcome::Differs),
            (bit("a", 3), Outcome::TimedOut),
            (bit("a", 5), Outcome::TimedOut),
            (bit("b", 0), Outcome::TimedOut),
        ];
        assert_eq!(
            group_failing(&failing),
            [
                "a[0..=2]: differs",
                "a[3]: no result before the time limit",
                "a[5]: no result before the time limit",
                "b[0]: no result before the time limit"
            ]
        );
    }

    #[test]
    fn a_refusal_of_the_checker_is_a_refused_row() {
        let d = tempfile::tempdir().unwrap();
        let ric3 = stub(d.path(), "echo 'Error: unsupported model' >&2; exit 1");
        let m = model(d.path(), "m.aig", 0, 0);
        let (row, _, reason) = check(
            "d",
            &[],
            m,
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert_eq!(row.verdict, Verdict::Refused);
        assert_eq!(reason.as_deref(), Some("Error: unsupported model"));
        assert!(!row.passes());
    }

    #[test]
    fn proved_outputs_are_found_by_output_bit_and_never_by_property_index() {
        let d = tempfile::tempdir().unwrap();
        let mut m = model_with(d.path(), "m.aig", 3, 0, &[(0, 0), (1, 0), (2, 0)]);
        // The properties are in another order than the output bits.
        m.prop_output = vec![2, 0, 1];
        let proved = BTreeSet::from([0]);
        // Output bit 0 is the property 1; the property 0 is the output bit 2.
        assert_eq!(left_to_the_decomposition(&m, &proved), [1]);
        let q = |bit| OutputBit {
            port: "q".to_owned(),
            bit,
        };
        let failing = vec![
            (q(0), Outcome::Undecided("no result".to_owned())),
            (q(1), Outcome::Differs),
            (q(2), Outcome::TimedOut),
        ];
        // Output bit 0 was proved by the decomposition, so the run reports it without a result;
        // the other two keep their result, in order.
        let kept = without_proved(failing, &m.bits, m.n_outputs, &proved);
        assert_eq!(
            kept,
            vec![(q(1), Outcome::Differs), (q(2), Outcome::TimedOut)]
        );
        // A state pair (another port, bit 0 too) is never matched with a proved output bit.
        let pair = OutputBit {
            port: "r0".to_owned(),
            bit: 0,
        };
        let mut bits = m.bits.clone();
        bits.push(pair.clone());
        let kept = without_proved(
            vec![(pair.clone(), Outcome::TimedOut)],
            &bits,
            m.n_outputs,
            &BTreeSet::from([0]),
        );
        assert_eq!(kept, vec![(pair, Outcome::TimedOut)]);
    }

    #[test]
    fn the_whole_model_run_keeps_the_registers_and_the_unproved_outputs() {
        let d = tempfile::tempdir().unwrap();
        // Outputs 0 and 1, pairs r0 (a register) and r1 (a shared wire).
        let mut m = model_with(d.path(), "m.aig", 2, 2, &[(0, 0), (1, 0), (2, 0), (3, 0)]);
        m.shared.insert("r1".to_owned());
        let proved = BTreeSet::from([0]);
        assert_eq!(left_to_the_decomposition(&m, &proved), [0, 3]);
    }

    #[test]
    fn the_config_is_read_and_checked() {
        const CONE: &str = "cone_jobs = 3\ncone_group = 8\ncone_s = 9\ncone_engine = \"abc\"\n";
        let c = load_config(&format!(
            "[other]\nx = 1\n[sec]\ntimeout_s = 10\nper_output_s = 5\njobs = 2\n{CONE}"
        ))
        .unwrap();
        assert_eq!((c.timeout_s, c.per_output_s, c.jobs), (10, 5, 2));
        assert_eq!((c.cone_jobs, c.cone_group, c.cone_s), (3, 8, 9));
        assert_eq!(c.cone_engine, ConeEngine::Abc);
        assert!(load_config("[sec]\ntimeout_s = 10\nper_output_s = 5\njobs = 1\n").is_err());
        assert!(
            load_config(&format!(
                "[sec]\ntimeout_s = 10\nper_output_s = 5\njobs = 0\n{CONE}"
            ))
            .is_err()
        );
        assert!(
            load_config(&format!(
                "[sec]\ntimeout_s = 10\nper_output_s = 5\njobs = 1\nextra = 1\n{CONE}"
            ))
            .is_err()
        );
        assert!(load_config("[x]\n").is_err());
    }

    // The independence of the verdict: the `use` closure of the verdict modules.

    /// The code of a source file: the text before its `#[cfg(test)]` module, without comment
    /// lines (a comment may name what the module must not use).
    fn non_test(text: &str) -> String {
        let code = match text.find("\n#[cfg(test)]\nmod ") {
            Some(i) => &text[..i],
            None => text,
        };
        code.lines()
            .filter(|l| !l.trim_start().starts_with("//"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// What in `text` reaches our synthesis, our self-check or the library reader.
    fn forbidden(text: &str) -> Vec<String> {
        let mut found = Vec::new();
        for needle in ["sc_check", "sc_synth", "craft_db::library"] {
            if text.contains(needle) {
                found.push(needle.to_owned());
            }
        }
        // `use craft_db::{..., library::..., ...};`
        let mut rest = text;
        while let Some(i) = rest.find("craft_db::{") {
            let group = &rest[i..];
            let end = group.find("};").map_or(group.len(), |e| e + 2);
            if group[..end]
                .split([',', '{', ' ', '\n', ':'])
                .any(|t| t == "library")
            {
                found.push("craft_db::{library}".to_owned());
            }
            rest = &group[end..];
        }
        found
    }

    /// The `crate::<module>` names that `text` mentions.
    fn crate_modules(text: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        let mut rest = text;
        while let Some(i) = rest.find("crate::") {
            let after = &rest[i + "crate::".len()..];
            let name: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            if !name.is_empty() {
                out.insert(name);
            }
            rest = after;
        }
        // `use crate::{a, b::c};`
        let mut rest = text;
        while let Some(i) = rest.find("crate::{") {
            let group = &rest[i + "crate::{".len()..];
            let end = group.find('}').unwrap_or(group.len());
            for part in group[..end].split(',') {
                let name: String = part
                    .trim()
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                if !name.is_empty() {
                    out.insert(name);
                }
            }
            rest = &group[end..];
        }
        out
    }

    /// All `.rs` files of module `name` under `src` (`name.rs` and `name/**`).
    fn module_files(src: &Path, name: &str) -> Vec<PathBuf> {
        let mut files = Vec::new();
        let single = src.join(format!("{name}.rs"));
        if single.is_file() {
            files.push(single);
        }
        let mut stack = vec![src.join(name)];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    files.push(p);
                }
            }
        }
        files.sort();
        files
    }

    /// The forbidden uses in the closure of the module `root` of a source folder, as
    /// `(file, what)`. `read` replaces the file system in the tests of the check itself.
    fn closure_violations(src: &Path, root: &str) -> Vec<(String, String)> {
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut todo = vec![root.to_owned()];
        let mut bad = Vec::new();
        while let Some(m) = todo.pop() {
            if !seen.insert(m.clone()) {
                continue;
            }
            for f in module_files(src, &m) {
                let text = std::fs::read_to_string(&f).unwrap();
                let code = non_test(&text);
                for w in forbidden(&code) {
                    bad.push((f.display().to_string(), w));
                }
                todo.extend(crate_modules(&code));
            }
        }
        bad
    }

    #[test]
    fn verdict_modules_do_not_reach_our_synthesis() {
        let src = crate::xtask_dir().join("src");
        let bad = closure_violations(&src, "sec");
        assert!(
            bad.is_empty(),
            "the verdict modules reach our synthesis: {bad:?}"
        );
        // The closure is computed, not empty: it holds the submodules.
        assert!(module_files(&src, "sec").len() >= 5);
    }

    #[test]
    fn the_closure_check_finds_a_use_through_another_module() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path();
        std::fs::create_dir(src.join("sec")).unwrap();
        std::fs::write(src.join("sec.rs"), "use crate::helper;\nfn f() {}\n").unwrap();
        std::fs::write(src.join("sec/x.rs"), "fn g() {}\n").unwrap();
        std::fs::write(src.join("helper.rs"), "use crate::deep::run;\n").unwrap();
        std::fs::write(
            src.join("deep.rs"),
            "use craft_db::{Db, library::Library};\n",
        )
        .unwrap();
        let bad = closure_violations(src, "sec");
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].0.ends_with("deep.rs"));
        assert_eq!(bad[0].1, "craft_db::{library}");
        // The other ways in.
        std::fs::write(src.join("deep.rs"), "use sc_check::sweep;\n").unwrap();
        assert_eq!(closure_violations(src, "sec")[0].1, "sc_check");
        std::fs::write(src.join("deep.rs"), "fn f() { sc_synth::run(); }\n").unwrap();
        assert_eq!(closure_violations(src, "sec")[0].1, "sc_synth");
        std::fs::write(src.join("deep.rs"), "use craft_db::library::Lib;\n").unwrap();
        assert_eq!(closure_violations(src, "sec")[0].1, "craft_db::library");
        // A forbidden name in the test module of a module is not a use of the verdict.
        std::fs::write(
            src.join("deep.rs"),
            "fn f() {}\n#[cfg(test)]\nmod tests {\n use sc_check::x;\n}\n",
        )
        .unwrap();
        assert_eq!(closure_violations(src, "sec").len(), 0);
        // A name that is not forbidden, in a group, passes.
        std::fs::write(src.join("deep.rs"), "use craft_db::{Db, LibSet};\n").unwrap();
        assert_eq!(closure_violations(src, "sec").len(), 0);
    }
}
