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
//!    that run fails, every other property gets a run of its own. A failing output is then run
//!    again on a model in which the unreset flops of the gate start at 0; if it holds there, the
//!    difference needs an unknown initial value and is reported as `differs_unreset`.
//!
//! The run passes only when every output is proved. A time limit, a refusal, an output without
//! a result and every difference fail it.
//!
//! The module and its submodules are the verdict modules. They never use `sc_check`, `sc_synth`
//! or `sc_db::library`, directly or through another module of this crate (a test computes the
//! `use` closure from the sources), so the verdict cannot share logic with our synthesis. The
//! caller (`ref_designs`) turns the design entries into a [`Job`].

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

mod model;
mod model_check;
mod proc;
mod sim;
mod verdict;

pub use model_check::{Env as ModelCheckEnv, model_check};
pub use verdict::{Outcome, SecRow};

use model::{OutputBit, Wrapper};
use proc::{Exit, run_limited};
use verdict::{Ric3, parse_ric3};

const CLOCK_MULTI: &str = include_str!("../../bench/reference/sec-clock-multi.ys");
const CLOCK_SYNC: &str = include_str!("../../bench/reference/sec-clock-sync.ys");
const GOLD: &str = include_str!("../../bench/reference/sec-gold.ys");
const GATE: &str = include_str!("../../bench/reference/sec-gate.ys");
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
    if f.sec.jobs == 0 || f.sec.timeout_s == 0 || f.sec.per_output_s == 0 {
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
    /// Reset ports of `bench/reference/synth.toml`, `port=level`.
    pub resets: Vec<String>,
    /// Clock ports of `bench/designs.toml`.
    pub clocks: Vec<String>,
    /// The folder of this run; emptied first.
    pub work: PathBuf,
    pub yosys: PathBuf,
    pub ric3: PathBuf,
    pub config: Config,
    /// More than one clock (`bench/designs.toml`): the clocks are free inputs and tick in any
    /// order. Otherwise one step is one cycle of the one clock.
    pub multiclock: bool,
    /// A negative control: one difference is the answer, so after the run for all outputs has
    /// failed, the other outputs get no run of their own and are reported as not run.
    pub control: bool,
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
}

impl Report {
    /// Prints the row, the reason per failing output (outputs of one port with the same result
    /// are one line) and the time.
    pub fn print(&self) {
        println!("  {} ({:.1} s)", self.row.line(), self.seconds);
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
    /// The first `n_outputs` bits are output bits of the design, the rest state pairs.
    n_outputs: usize,
    /// The output bit of each bad-state property, in property order.
    prop_output: Vec<usize>,
}

impl Model {
    /// The bad-state property of output bit `output`, if the model has one (an assertion that
    /// is constant true is removed when the model is built).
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
            Ok(Err(format!("Yosys script {name} failed: {}", why.trim())))
        }
    }
}

/// Builds the AIGER model for `init`. The gold side is built once per run.
///
/// The inner `Err` is a refusal: a tool did not take the input. The outer `Err` is a mistake of
/// the caller (a file that cannot be written, a port that does not match).
#[allow(clippy::too_many_lines, reason = "one sequence of tool runs")]
fn build(
    job: &Job,
    init: Init,
    clock: Clock,
    excluded: &BTreeSet<OutputBit>,
) -> Result<Result<Model, String>> {
    let gold_il = job.work.join("gold.il");
    let dir = job.work.join(init.dir());
    std::fs::create_dir_all(&dir)?;
    let icg = job.models.join("sky130_fd_sc_hd__dlclkp_1.v");
    let edge = job.models.join("clk2fflogic_edge.v");
    let path = |p: &Path| p.display().to_string();
    let netlist_text = std::fs::read_to_string(&job.netlist)
        .with_context(|| format!("cannot read {}", job.netlist.display()))?;
    let names = model::probe_names(&netlist_text);
    let clocking = model::fill(
        if job.multiclock {
            CLOCK_MULTI
        } else {
            CLOCK_SYNC
        },
        &[("edge_map", path(&edge))],
    )?;
    if !gold_il.exists() {
        let script = model::fill(
            GOLD,
            &[
                ("icg_model", path(&icg)),
                ("gold_read", job.gold_read.clone()),
                ("top", job.top.clone()),
                ("clocking", clocking.clone()),
                ("gold_il", path(&gold_il)),
                ("probe_select", model::select_args(&names, &["_d", "_x"])),
            ],
        )?;
        if let Err(e) = yosys_run(job, &script, "gold", &job.work, clock)? {
            return Ok(Err(e));
        }
    }
    let gate_il = dir.join("gate.il");
    let gate_outputs = dir.join("gate_outputs.txt");
    let script = model::fill(
        GATE,
        &[
            ("lib", path(&job.liberty)),
            ("icg_model", path(&icg)),
            ("netlist", path(&job.netlist)),
            ("top", job.top.clone()),
            ("clocking", clocking.clone()),
            ("gate_init", init.command().to_owned()),
            ("gate_il", path(&gate_il)),
            ("gate_outputs", path(&gate_outputs)),
            ("probe_select", model::select_args(&names, &[""])),
        ],
    )?;
    if !gate_il.exists()
        && let Err(e) = yosys_run(job, &script, "gate", &dir, clock)?
    {
        return Ok(Err(e));
    }
    let real: Vec<String> = std::fs::read_to_string(&gate_outputs)
        .with_context(|| format!("cannot read {}", gate_outputs.display()))?
        .lines()
        .filter_map(|l| l.trim().split_once('/'))
        .map(|(_, n)| n.trim_start_matches('\\').to_owned())
        .collect();
    let gold = model::rtlil_ports(&std::fs::read_to_string(&gold_il)?, "gold")?;
    let gate = model::rtlil_ports(&std::fs::read_to_string(&gate_il)?, "gate")?;
    let resets = model::parse_resets(&job.resets)?;
    let Wrapper {
        text,
        bits,
        n_outputs,
    } = model::wrapper(&gold, &gate, &real, &resets, &job.clocks, excluded)?;
    let wrapper = dir.join("sec_top.v");
    std::fs::write(&wrapper, text)?;
    let (aig, aim, ywa) = (
        dir.join("model.aig"),
        dir.join("model.aim"),
        dir.join("model.ywa"),
    );
    let script = model::fill(
        TOP,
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
    if model::aiger_bad_count(&std::fs::read(&aig)?) != Some(labels.len()) {
        return Ok(Err(format!(
            "the model has a different number of bad-state properties than assertions in its map ({})",
            labels.len()
        )));
    }
    if let Some(l) = labels.iter().find(|&&l| l >= bits.len()) {
        bail!(
            "the witness map names assertion o{l} but the wrapper has {} outputs",
            bits.len()
        );
    }
    Ok(Ok(Model {
        aig,
        bits,
        n_outputs,
        prop_output: labels,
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
}

impl Checker<'_> {
    /// One rIC3 run on `aig`, for all properties or for the property `prop`, within `limit`
    /// and within the time that is left. `tag` names the log files.
    fn run(&self, aig: &Path, prop: Option<usize>, limit: Duration, tag: &str) -> Result<Run> {
        let limit = limit.min(self.clock.remaining());
        if limit.is_zero() {
            return Ok(Run::TimedOut);
        }
        let mut cmd = Command::new(self.ric3);
        cmd.current_dir(&self.dir)
            .args(["check", "--ui", "false", "--cex"])
            .arg(aig)
            .arg("portfolio");
        if let Some(p) = prop {
            cmd.arg("--prop").arg(p.to_string());
        }
        let out = run_limited(
            cmd,
            &self.dir.join(format!("ric3-{tag}.out")),
            &self.dir.join(format!("ric3-{tag}.err")),
            limit,
        )?;
        Ok(match out.exit {
            Exit::TimedOut => Run::TimedOut,
            Exit::Done(_) => Run::Done(parse_ric3(&out.stdout, &out.stderr)),
        })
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
                .is_some_and(|&o| o >= model.n_outputs)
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
        prop_output,
    })
}

/// The names of at most eight state pairs, for the messages.
fn pair_names(model: &Model, props: &[usize]) -> String {
    let mut names: Vec<String> = props
        .iter()
        .take(8)
        .map(|&p| {
            let b = &model.bits[model.prop_output[p]];
            format!("{}[{}]", b.port, b.bit)
        })
        .collect();
    if props.len() > 8 {
        names.push("...".to_owned());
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
    let pairs0 = free.bits.len() - free.n_outputs;
    let mut free = free;
    let mut round = 0;
    let first = loop {
        if round < PRUNE_ROUNDS && free.n_outputs < free.bits.len() {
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
            break Run::Done(Ric3::Unsat);
        }
        let r = c.run(&free.aig, None, c.clock.remaining(), &format!("all{round}"))?;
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
    // An output without a property is proved when the model is built.
    let mut out: Vec<Outcome> = vec![Outcome::Proved; n];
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
        Run::Done(Ric3::Unsat) => {}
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
                single(c.run(&free.aig, Some(p), c.per_output, &format!("p{p}")))
            });
            for (&p, r) in rest.iter().zip(results) {
                match r {
                    Single::Proved => {}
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
        // The assertion is constant true when the unreset flops start at 0.
        None => Single::Proved,
        Some(p) => single(c.run(&zero.aig, Some(p), c.per_output, &format!("z{p}"))),
    });
    for (&o, r) in failing.iter().zip(results) {
        if r == Single::Proved {
            out[o] = Outcome::DiffersUnreset;
        }
    }
    Ok(())
}

/// Runs the whole check of `job`.
///
/// # Errors
/// A file that cannot be written, or an input that does not match (ports, reset or clock
/// names). A tool that refuses the model gives a `refused` row, not an error.
#[allow(
    clippy::disallowed_methods,
    reason = "wall time is printed, not stored"
)]
pub fn run(job: &Job) -> Result<Report> {
    let start = Instant::now();
    if job.work.exists() {
        std::fs::remove_dir_all(&job.work)?;
    }
    std::fs::create_dir_all(&job.work)?;
    let clock = Clock::new(Duration::from_secs(job.config.timeout_s));
    let none = BTreeSet::new();
    let checker = Checker {
        ric3: &job.ric3,
        dir: job.work.clone(),
        clock,
        per_output: Duration::from_secs(job.config.per_output_s),
        jobs: job.config.jobs,
    };
    let resets = model::parse_resets(&job.resets)?;
    let free = match build(job, Init::Free, clock, &none)? {
        Ok(m) => m,
        Err(why) => {
            return Ok(Report {
                row: SecRow::refused(&job.name, 0),
                failing: Vec::new(),
                reason: Some(why),
                seconds: start.elapsed().as_secs_f64(),
            });
        }
    };
    println!(
        "  model: {} outputs, {} state pairs, {} bad-state properties ({:.1} s)",
        free.n_outputs,
        free.bits.len() - free.n_outputs,
        free.prop_output.len(),
        start.elapsed().as_secs_f64()
    );
    let zero = || build(job, Init::Zero, clock, &none);
    let (row, failing, reason) = check(&job.name, &resets, free, &zero, &checker, job.control)?;
    Ok(Report {
        row,
        failing,
        reason,
        seconds: start.elapsed().as_secs_f64(),
    })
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
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn bits(n: usize) -> Vec<OutputBit> {
        (0..n)
            .map(|bit| OutputBit {
                port: "q".to_owned(),
                bit,
            })
            .collect()
    }

    /// A model of three outputs: output 0 has no property (constant true), outputs 1 and 2 have
    /// the properties 0 and 1.
    fn model(dir: &Path, name: &str) -> Model {
        let aig = dir.join(name);
        std::fs::write(&aig, "aig 0 0 0 0 0 2\n").unwrap();
        Model {
            aig,
            bits: bits(3),
            n_outputs: 3,
            prop_output: vec![1, 2],
        }
    }

    fn checker<'a>(ric3: &'a Path, dir: &Path, secs: u64) -> Checker<'a> {
        Checker {
            ric3,
            dir: dir.to_path_buf(),
            clock: Clock::new(Duration::from_secs(secs)),
            per_output: Duration::from_secs(secs),
            jobs: 2,
        }
    }

    const DIFFERENCE: &str = "printf 'SAT\\n1\\nb0\\n000\\n1\\n.\\n'";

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
        let ric3 = stub(d.path(), "printf 'UNSAT\\n0\\n'");
        let m = model(d.path(), "m.aig");
        let (row, failing, _) = check(
            "d",
            &[],
            m.clone(),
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
        let d = tempfile::tempdir().unwrap();
        let ric3 = stub(d.path(), "sleep 120");
        let m = model(d.path(), "m.aig");
        #[allow(clippy::disallowed_methods, reason = "measures the test only")]
        let t = Instant::now();
        let (row, failing, _) = check(
            "d",
            &[],
            m.clone(),
            &no_second_model,
            &checker(&ric3, d.path(), 1),
            false,
        )
        .unwrap();
        assert!(
            t.elapsed() < Duration::from_secs(30),
            "the run was not stopped"
        );
        assert_eq!(row.verdict, Verdict::Timeout);
        assert_eq!(
            (row.proved, row.undecided),
            (1, 2),
            "the output without a property is proved"
        );
        assert!(!row.passes());
        assert!(failing.iter().all(|(_, o)| *o == Outcome::TimedOut));
        let report = Report {
            row,
            failing,
            reason: None,
            seconds: 0.0,
        };
        assert!(report.finish().unwrap_err().to_string().contains("timeout"));
    }

    #[test]
    fn stub_differs_fails() {
        let d = tempfile::tempdir().unwrap();
        // The recorded difference text for the all-property run, a proof for the others.
        let body =
            format!("case \"$*\" in *--prop*) printf 'UNSAT\\n0\\n';; *) {DIFFERENCE};; esac");
        let ric3 = stub(d.path(), &body);
        let m = model(d.path(), "m.aig");
        let (row, failing, _) = check(
            "d",
            &[],
            m.clone(),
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
        };
        assert!(
            report.finish().is_err(),
            "a difference must fail the command"
        );
    }

    #[test]
    fn single_output_runs_list_every_failing_output() {
        let d = tempfile::tempdir().unwrap();
        // The all-property run fails on property 0; of the others, property 1 fails too.
        let body = format!(
            "case \"$*\" in *'--prop 1'*) {DIFFERENCE};; *--prop*) printf 'UNSAT\\n0\\n';; *) {DIFFERENCE};; esac"
        );
        let ric3 = stub(d.path(), &body);
        let m = model(d.path(), "m.aig");
        let (row, failing, _) = check(
            "d",
            &[],
            m.clone(),
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert_eq!(
            (row.proved, row.differs, row.verdict),
            (1, 2, Verdict::Differs)
        );
        let names: Vec<usize> = failing.iter().map(|(b, _)| b.bit).collect();
        assert_eq!(names, [1, 2]);
    }

    #[test]
    fn unreset_difference_is_its_own_class() {
        let d = tempfile::tempdir().unwrap();
        // The model with free initial values fails on property 0. On the model with initial
        // value 0 (file name `zero`) every property holds.
        let body = format!(
            "case \"$*\" in *zero*) printf 'UNSAT\\n0\\n';; *--prop*) printf 'UNSAT\\n0\\n';; *) {DIFFERENCE};; esac"
        );
        let ric3 = stub(d.path(), &body);
        let free = model(d.path(), "free.aig");
        let zero_model = model(d.path(), "zero.aig");
        let zero = || Ok(Ok(zero_model.clone()));
        let (row, failing, _) = check(
            "d",
            &[],
            free.clone(),
            &zero,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert_eq!(row.verdict, Verdict::DiffersUnreset);
        assert_eq!((row.differs, row.differs_unreset, row.proved), (0, 1, 2));
        assert_eq!(failing[0].1, Outcome::DiffersUnreset);
        assert!(!row.passes());
        // When the difference stays with initial value 0 it is a plain difference.
        let ric3 = stub(d.path(), DIFFERENCE);
        let (row, _, _) = check(
            "d",
            &[],
            free.clone(),
            &zero,
            &checker(&ric3, d.path(), 60),
            false,
        )
        .unwrap();
        assert_eq!((row.differs, row.differs_unreset), (2, 0));
    }

    #[test]
    fn a_difference_without_a_decided_zero_run_stays_a_plain_difference() {
        let d = tempfile::tempdir().unwrap();
        // The run on the model with initial value 0 stops without a result, or runs out of
        // time: the class of the difference is not known, so it is not `differs_unreset`.
        let free = model(d.path(), "free.aig");
        let zero_model = model(d.path(), "zero.aig");
        let zero = || Ok(Ok(zero_model.clone()));
        for zero_run in ["printf 'UNKNOWN\\n2\\n'", "sleep 120"] {
            let body = format!(
                "case \"$*\" in *zero.aig*) {zero_run};; *--prop*) printf 'UNSAT\\n0\\n';; *) {DIFFERENCE};; esac"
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
        // A run for a single output would be a failure of the stub: the control must not start one.
        let body = format!(
            "case \"$*\" in *--prop*) echo 'single output run' >&2; exit 1;; *) {DIFFERENCE};; esac"
        );
        let ric3 = stub(d.path(), &body);
        let m = model(d.path(), "m.aig");
        let (row, failing, _) = check(
            "d",
            &[],
            m.clone(),
            &no_second_model,
            &checker(&ric3, d.path(), 60),
            true,
        )
        .unwrap();
        assert_eq!((row.differs, row.proved, row.undecided), (1, 1, 1));
        assert_eq!(row.verdict, Verdict::Differs);
        assert!(failing.iter().any(
            |(b, o)| b.bit == 2 && matches!(o, Outcome::Undecided(w) if w.contains("not run"))
        ));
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
        let m = model(d.path(), "m.aig");
        let (row, _, reason) = check(
            "d",
            &[],
            m.clone(),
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
    fn the_config_is_read_and_checked() {
        let c = load_config("[other]\nx = 1\n[sec]\ntimeout_s = 10\nper_output_s = 5\njobs = 2\n")
            .unwrap();
        assert_eq!((c.timeout_s, c.per_output_s, c.jobs), (10, 5, 2));
        assert!(load_config("[sec]\ntimeout_s = 10\nper_output_s = 5\njobs = 0\n").is_err());
        assert!(
            load_config("[sec]\ntimeout_s = 10\nper_output_s = 5\njobs = 1\nextra = 1\n").is_err()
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
        for needle in ["sc_check", "sc_synth", "sc_db::library"] {
            if text.contains(needle) {
                found.push(needle.to_owned());
            }
        }
        // `use sc_db::{..., library::..., ...};`
        let mut rest = text;
        while let Some(i) = rest.find("sc_db::{") {
            let group = &rest[i..];
            let end = group.find("};").map_or(group.len(), |e| e + 2);
            if group[..end]
                .split([',', '{', ' ', '\n', ':'])
                .any(|t| t == "library")
            {
                found.push("sc_db::{library}".to_owned());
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
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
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
        std::fs::write(src.join("deep.rs"), "use sc_db::{Db, library::Library};\n").unwrap();
        let bad = closure_violations(src, "sec");
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].0.ends_with("deep.rs"));
        assert_eq!(bad[0].1, "sc_db::{library}");
        // The other ways in.
        std::fs::write(src.join("deep.rs"), "use sc_check::sweep;\n").unwrap();
        assert_eq!(closure_violations(src, "sec")[0].1, "sc_check");
        std::fs::write(src.join("deep.rs"), "fn f() { sc_synth::run(); }\n").unwrap();
        assert_eq!(closure_violations(src, "sec")[0].1, "sc_synth");
        std::fs::write(src.join("deep.rs"), "use sc_db::library::Lib;\n").unwrap();
        assert_eq!(closure_violations(src, "sec")[0].1, "sc_db::library");
        // A forbidden name in the test module of a module is not a use of the verdict.
        std::fs::write(
            src.join("deep.rs"),
            "fn f() {}\n#[cfg(test)]\nmod tests {\n use sc_check::x;\n}\n",
        )
        .unwrap();
        assert_eq!(closure_violations(src, "sec").len(), 0);
        // A name that is not forbidden, in a group, passes.
        std::fs::write(src.join("deep.rs"), "use sc_db::{Db, LibSet};\n").unwrap();
        assert_eq!(closure_violations(src, "sec").len(), 0);
    }
}
