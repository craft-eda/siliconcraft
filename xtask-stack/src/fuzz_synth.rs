//! `cargo xtask fuzz synth-diff`: differential fuzzing of a synthesis flow against the sign-off
//! checker (page `design/frontend-and-synthesis/equivalence`).
//!
//! A seeded generator writes small random RTL modules (combinational and sequential, one or two
//! clocks, resets, enables, arithmetic, selects) from constructs that the frontend supports. The
//! flow under test synthesises each module, and the sign-off check (`sec::run`, rIC3) compares
//! the RTL with the netlist. Results are kept apart:
//!
//! - a mismatch: the checker found a difference. The module is saved with its netlist and the
//!   logs, and reduced by statement deletion (delta debugging, Zeller and Hildebrandt 2002);
//! - refused by the reader: the sign-off check refused the RTL because the reader (`read_slang`)
//!   turned a register into a constant x (`sec/readcheck.rs`). Counted on its own, never a pass;
//! - undecided: the checker timed out, refused the model for another reason or left an output
//!   vacuous or without a result. These are counted and logged, never treated as passes, and
//!   never reduced;
//! - a failure of the flow itself (the synthesis script stops): counted and saved like a
//!   mismatch, but it is not a difference.
//!
//! The generator follows the idea of random RTL for testing synthesis tools (Herklotz and Wickerson 2020) but is
//! far smaller. This module is not a verdict module: it uses the entry points of `sec` and never
//! decides anything itself. The flow under test and the gold side of the check share the reader
//! `read_slang`, so a reader bug is invisible to this fuzzing unless the check itself looks for it.
//! Not part of CI.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::pulp::kit_table;

/// The flow under test.
#[derive(clap::ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// The Yosys flow of the reference script (`bench/reference/synth.ys`).
    Reference,
    /// The own synthesis flow.
    Ours,
}

/// `SplitMix64`: the generator of every random choice, so a seed fixes a module.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A value below `n` (`n > 0`).
    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap_or(0)
    }

    /// True with probability `num` in `den`.
    fn chance(&mut self, num: usize, den: usize) -> bool {
        self.below(den) < num
    }
}

/// One statement of a module: it drives `target`, and `text` is its `SystemVerilog`. A signal
/// whose statement was deleted is tied to 0, so every subset of the statements is a valid
/// module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stmt {
    pub target: String,
    pub text: String,
}

/// A generated module `fz`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Case {
    pub seed: u64,
    /// The width of every signal.
    pub width: usize,
    pub two_clock: bool,
    pub inputs: Vec<String>,
    pub regs: Vec<String>,
    pub wires: Vec<String>,
    pub outputs: Vec<String>,
    pub stmts: Vec<Stmt>,
}

impl Case {
    /// The clocks of the checker.
    #[must_use]
    pub fn clocks(&self) -> Vec<String> {
        if self.two_clock {
            vec!["clk".to_owned(), "clk2".to_owned()]
        } else {
            vec!["clk".to_owned()]
        }
    }

    /// The reset ports of the checker, `port=level`.
    #[must_use]
    pub fn resets(&self) -> Vec<String> {
        if self.two_clock {
            vec!["rst_n=0".to_owned(), "rst2_n=0".to_owned()]
        } else {
            vec!["rst_n=0".to_owned()]
        }
    }

    /// The `SystemVerilog` text. A signal that no statement drives is tied to 0.
    #[must_use]
    pub fn render(&self) -> String {
        let w = self.width;
        let mut ports = vec!["input logic clk".to_owned(), "input logic rst_n".to_owned()];
        if self.two_clock {
            ports.push("input logic clk2".to_owned());
            ports.push("input logic rst2_n".to_owned());
        }
        for i in &self.inputs {
            ports.push(format!("input logic [{}:0] {i}", w - 1));
        }
        for o in &self.outputs {
            ports.push(format!("output logic [{}:0] {o}", w - 1));
        }
        let mut t = format!("// fuzz-synth seed {}\nmodule fz (\n", self.seed);
        t.push_str(
            &ports
                .iter()
                .map(|p| format!("  {p}"))
                .collect::<Vec<_>>()
                .join(",\n"),
        );
        t.push_str("\n);\n");
        for s in self.regs.iter().chain(&self.wires) {
            writeln!(t, "  logic [{}:0] {s};", w - 1).ok();
        }
        for s in &self.stmts {
            for line in s.text.lines() {
                t.push_str("  ");
                t.push_str(line);
                t.push('\n');
            }
        }
        let driven: BTreeSet<&str> = self.stmts.iter().map(|s| s.target.as_str()).collect();
        for s in self.regs.iter().chain(&self.wires).chain(&self.outputs) {
            if !driven.contains(s.as_str()) {
                writeln!(t, "  assign {s} = '0;").ok();
            }
        }
        t.push_str("endmodule\n");
        t
    }
}

/// The state of one expression generator.
struct Gen<'a> {
    rng: &'a mut Rng,
    w: usize,
}

impl Gen<'_> {
    fn literal(&mut self) -> String {
        let k = self.rng.below(1 << self.w);
        format!("{}'d{k}", self.w)
    }

    /// A signal of `readable` or a literal, `w` bits wide and unsigned.
    fn whole(&mut self, readable: &[String]) -> String {
        if readable.is_empty() || self.rng.chance(1, 6) {
            self.literal()
        } else {
            readable[self.rng.below(readable.len())].clone()
        }
    }

    /// An operand of any width up to `w` and either sign. The operands of one operator then
    /// differ in width and sign, so the netlist shows which extension the flow gave them (IEEE
    /// 1800-2023 11.8.2 and 11.8.3).
    fn operand(&mut self, readable: &[String]) -> String {
        let a = self.whole(readable);
        if !readable.contains(&a) {
            return a;
        }
        match self.rng.below(6) {
            0 | 1 => format!("$signed({a}[{}:0])", self.rng.below(self.w - 1)),
            2 => format!("$signed({a})"),
            3 => format!("{a}[{}:0]", self.rng.below(self.w - 1)),
            _ => a,
        }
    }

    /// An expression of at most `w` bits over the signals in `readable`.
    fn expr(&mut self, depth: usize, readable: &[String]) -> String {
        if depth == 0 || self.rng.chance(1, 5) {
            return self.operand(readable);
        }
        match self.rng.below(10) {
            0 => {
                format!("(~{})", self.expr(depth - 1, readable))
            }
            1 | 2 => {
                let a = self.expr(depth - 1, readable);
                let op = ["<<", ">>", ">>>"][self.rng.below(3)];
                let c = 1 + self.rng.below(self.w - 1);
                format!("({a} {op} {c})")
            }
            3 | 4 => {
                let c = self.cond(depth - 1, readable);
                let a = self.expr(depth - 1, readable);
                let b = self.expr(depth - 1, readable);
                format!("({c} ? {a} : {b})")
            }
            _ => {
                let ops = ["+", "-", "*", "&", "|", "^", "~^"];
                let op = ops[self.rng.below(ops.len())];
                let a = self.expr(depth - 1, readable);
                let b = self.expr(depth - 1, readable);
                format!("({a} {op} {b})")
            }
        }
    }

    /// A 1 bit condition.
    fn cond(&mut self, depth: usize, readable: &[String]) -> String {
        match self.rng.below(8) {
            0 => self.compare(depth, readable, "<"),
            1 => self.compare(depth, readable, "=="),
            2 => self.compare(depth, readable, "!="),
            3 => {
                format!("(|{})", self.expr(depth, readable))
            }
            4 => {
                format!("(&{})", self.expr(depth, readable))
            }
            5 => {
                format!("(^{})", self.expr(depth, readable))
            }
            6 => {
                format!("(!{})", self.expr(depth, readable))
            }
            _ => {
                let op = ["&&", "||"][self.rng.below(2)];
                let a = self.compare(depth, readable, "<");
                let b = self.compare(depth, readable, "!=");
                format!("({a} {op} {b})")
            }
        }
    }

    fn compare(&mut self, depth: usize, readable: &[String], op: &'static str) -> String {
        let a = self.expr(depth, readable);
        let b = self.expr(depth, readable);
        format!("({a} {op} {b})")
    }
}

/// The statement of register `r`, number `k`. With `two_clock` register 1 is in the second
/// domain, so that both clocks are used.
fn reg_stmt(g: &mut Gen, r: &str, two_clock: bool, k: usize, all: &[String]) -> Stmt {
    let second = two_clock && (k == 1 || (k > 1 && g.rng.chance(1, 2)));
    let (clk, rst) = if second {
        ("clk2", "rst2_n")
    } else {
        ("clk", "rst_n")
    };
    let asynchronous = !second && g.rng.chance(1, 2);
    let reset_value = if g.rng.chance(1, 3) {
        g.literal()
    } else {
        "'0".to_owned()
    };
    let next = g.expr(2, all);
    let enable = g.rng.chance(1, 2).then(|| g.cond(1, all));
    let body = enable.as_ref().map_or_else(
        || format!("{r} <= {next};"),
        |c| format!("if ({c}) {r} <= {next};"),
    );
    let text = if asynchronous {
        format!(
            "always_ff @(posedge {clk} or negedge {rst}) begin\n  if (!{rst}) {r} <= {reset_value};\n  else begin\n    {body}\n  end\nend"
        )
    } else {
        format!(
            "always_ff @(posedge {clk}) begin\n  if (!{rst}) {r} <= {reset_value};\n  else begin\n    {body}\n  end\nend"
        )
    };
    Stmt {
        target: r.to_owned(),
        text,
    }
}

/// The statement of wire `wname`: an `assign` or a `case` on an operand.
fn wire_stmt(g: &mut Gen, wname: &str, readable: &[String]) -> Stmt {
    let text = if g.rng.chance(1, 4) {
        // The items are `w` bits wide and unsigned, so a selector that is not is extended.
        let sel = g.operand(readable);
        let first = g.rng.below((1 << g.w) - 2);
        let mut t = format!("always_comb begin\n  case ({sel})\n");
        for k in first..first + 3 {
            let e = g.expr(1, readable);
            writeln!(t, "    {}'d{k}: {wname} = {e};", g.w).ok();
        }
        let e = g.expr(1, readable);
        write!(t, "    default: {wname} = {e};\n  endcase\nend").ok();
        t
    } else {
        let e = g.expr(2, readable);
        format!("assign {wname} = {e};")
    };
    Stmt {
        target: wname.to_owned(),
        text,
    }
}

/// The module of `seed`. The same seed gives the same module.
#[must_use]
pub fn generate(seed: u64) -> Case {
    let mut rng = Rng(seed);
    let width = 3 + rng.below(3);
    let two_clock = rng.chance(1, 3);
    let n_inputs = 2 + rng.below(3);
    let n_regs = if rng.chance(1, 5) {
        0
    } else {
        1 + rng.below(4)
    };
    let n_wires = rng.below(5);
    let n_outputs = 1 + rng.below(3);
    let names = |p: &str, n: usize| (0..n).map(|i| format!("{p}{i}")).collect::<Vec<_>>();
    let inputs = names("i", n_inputs);
    let regs = names("r", n_regs);
    let wires = names("w", n_wires);
    let outputs = names("o", n_outputs);
    let mut stmts = Vec::new();
    let mut g = Gen {
        rng: &mut rng,
        w: width,
    };
    // Registers may read everything, wires only inputs, registers and earlier wires.
    let all: Vec<String> = inputs.iter().chain(&regs).chain(&wires).cloned().collect();
    for (k, r) in regs.iter().enumerate() {
        stmts.push(reg_stmt(&mut g, r, two_clock, k, &all));
    }
    for (j, wname) in wires.iter().enumerate() {
        let readable: Vec<String> = inputs
            .iter()
            .chain(&regs)
            .chain(&wires[..j])
            .cloned()
            .collect();
        stmts.push(wire_stmt(&mut g, wname, &readable));
    }
    for o in &outputs {
        let e = g.expr(3, &all);
        stmts.push(Stmt {
            target: o.clone(),
            text: format!("assign {o} = {e};"),
        });
    }
    Case {
        seed,
        width,
        two_clock,
        inputs,
        regs,
        wires,
        outputs,
        stmts,
    }
}

/// Delta debugging by deletion (Zeller and Hildebrandt 2002): removes chunks of `items` while `fails` still holds
/// for what is left, with halves, then smaller chunks, until no single item can be removed.
/// `fails(items)` must hold for the input. The result fails and no single item of it can be
/// removed without losing the failure.
pub fn minimise<T: Clone>(items: &[T], mut fails: impl FnMut(&[T]) -> bool) -> Vec<T> {
    let mut cur = items.to_vec();
    let mut n = 2;
    while cur.len() >= 2 {
        let chunk = cur.len().div_ceil(n);
        let mut reduced = false;
        let mut start = 0;
        while start < cur.len() {
            let end = (start + chunk).min(cur.len());
            let cand: Vec<T> = cur[..start].iter().chain(&cur[end..]).cloned().collect();
            if fails(&cand) {
                cur = cand;
                n = n.saturating_sub(1).max(2);
                reduced = true;
                break;
            }
            start = end;
        }
        if !reduced {
            if n >= cur.len() {
                break;
            }
            n = (n * 2).min(cur.len());
        }
    }
    if cur.len() == 1 && fails(&[]) {
        cur.clear();
    }
    cur
}

/// What one case showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Result3 {
    /// Every output is proved.
    Pass,
    /// The checker found a difference.
    Mismatch(String),
    /// The check refused the RTL because the reader made a register a constant x.
    Refused(String),
    /// No difference and no full proof: a time limit, a refusal, a vacuous or an open output.
    Undecided(String),
    /// The flow under test stopped.
    FlowFailed(String),
}

/// Everything one check needs.
struct Env {
    root: PathBuf,
    yosys: PathBuf,
    ric3: PathBuf,
    hd: PathBuf,
    cfg: kit_table::Config,
    sec: crate::sec::Config,
    /// The folder of the work files.
    work: PathBuf,
    /// Our own flow, when it is the flow under test.
    ours: Option<crate::sc_tools::Ours>,
}

/// The time limit of one check in the fuzz run: generated modules are small, so a check that
/// takes longer is undecided and counted as such (proposed, not measured).
const FUZZ_TIMEOUT_S: u64 = 60;
/// The time limit of one rIC3 run for a single output (proposed).
const FUZZ_PER_OUTPUT_S: u64 = 20;
/// The most checks the reduction of one mismatch may run.
const MINIMISE_CALLS: usize = 80;

impl Env {
    fn new(root: &Path, flow: Flow) -> Result<Env> {
        let hd = PathBuf::from(
            std::env::var_os("SC_SKY130_HD")
                .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?,
        );
        let text = std::fs::read_to_string(root.join(kit_table::CONFIG))
            .with_context(|| format!("cannot read {}", kit_table::CONFIG))?;
        let mut cfg: kit_table::Config = toml::from_str(&text)?;
        let work = root.join("out/fuzz-synth/work");
        std::fs::create_dir_all(&work)?;
        let rtl = work.join("rtl.sv");
        let design: kit_table::Design = toml::from_str(&format!(
            "library = \"sky130_hd\"\ntop = \"fz\"\ntarget_ps = 2000\nsources = [\"{}\"]\n",
            rtl.display()
        ))?;
        cfg.design.insert("fz".to_owned(), design);
        let mut sec = crate::sec::load_config(&text)?;
        sec.timeout_s = FUZZ_TIMEOUT_S;
        sec.per_output_s = FUZZ_PER_OUTPUT_S;
        let ours = (flow == Flow::Ours)
            .then(|| crate::sc_tools::Ours::new(root, &cfg, "sky130_hd"))
            .transpose()?;
        Ok(Env {
            ours,
            root: root.to_path_buf(),
            yosys: crate::reference::binary("Yosys", "SC_YOSYS", "bin/yosys")?,
            ric3: crate::reference::binary("rIC3", "SC_RIC3", "bin/ric3")?,
            hd,
            cfg,
            sec,
            work,
        })
    }

    /// Synthesises `case` with the reference flow and checks it. The files stay in `dir`.
    fn check(&self, case: &Case, dir: &Path) -> Result<Result3> {
        if dir.exists() {
            std::fs::remove_dir_all(dir)?;
        }
        std::fs::create_dir_all(dir)?;
        let rtl = self.work.join("rtl.sv");
        std::fs::write(&rtl, case.render())?;
        std::fs::copy(&rtl, dir.join("rtl.sv"))?;
        let netlist = dir.join("netlist.v");
        // A module whose logic is all dead gives a netlist without cells, so the area report of
        // `synthesise` is not used.
        let synthesised = match &self.ours {
            Some(o) => o.synthesise(dir, "fz"),
            None => kit_table::run_script(
                &self.root,
                &self.yosys,
                &self.cfg,
                "fz",
                kit_table::SCRIPT,
                &self.hd,
                dir,
                &netlist,
            )
            .map(|_| ()),
        };
        if let Err(e) = synthesised {
            let why = format!("{e:#}");
            std::fs::write(dir.join("flow.log"), &why)?;
            return Ok(Result3::FlowFailed(first_line(&why)));
        }
        let lib = &self.cfg.library["sky130_hd"];
        let job = crate::sec::Job {
            name: format!("fz{}", case.seed),
            top: "fz".to_owned(),
            gold_read: format!("read_slang {} --top fz", rtl.display()),
            netlist,
            liberty: self.hd.join(&lib.liberty),
            models: self.root.join("bench/reference/models"),
            resets: case.resets(),
            clocks: case.clocks(),
            work: dir.join("sec"),
            yosys: self.yosys.clone(),
            ric3: self.ric3.clone(),
            config: self.sec.clone(),
            multiclock: case.two_clock,
            control: false,
            keep_assertions: true,
        };
        let report = match crate::sec::run(&job) {
            Ok(r) => r,
            Err(e) => {
                let why = format!("{e:#}");
                std::fs::write(dir.join("sec.log"), &why)?;
                return Ok(Result3::Undecided(format!(
                    "checker error: {}",
                    first_line(&why)
                )));
            }
        };
        let text = format!(
            "{}\n{}\n{:#?}\n",
            report.row.line(),
            report.reason.as_deref().unwrap_or(""),
            report.failing
        );
        std::fs::write(dir.join("sec.log"), &text)?;
        let row = &report.row;
        Ok(if row.passes() {
            Result3::Pass
        } else if row.differs + row.differs_unreset > 0 {
            Result3::Mismatch(row.line())
        } else if report
            .reason
            .as_deref()
            .is_some_and(|w| w.contains(crate::sec::READER_REFUSAL))
        {
            Result3::Refused(first_line(report.reason.as_deref().unwrap_or("")))
        } else {
            Result3::Undecided(report.reason.clone().unwrap_or_else(|| row.line()))
        })
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").to_owned()
}

/// The totals of a run.
#[derive(Debug, Default)]
struct Totals {
    cases: usize,
    passed: usize,
    mismatches: Vec<u64>,
    refused: usize,
    undecided: usize,
    flow_failed: Vec<u64>,
}

/// Reads the load average of the host.
fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|t| {
            t.split_whitespace()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ")
                .into()
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Puts the RTL of a case that is not a pass in `dir`, which is `undecided` or `refused`.
fn keep_rtl(out: &Path, kind: &str, seed: u64, from: &Path) -> Result<()> {
    std::fs::create_dir_all(out.join(kind))?;
    std::fs::copy(
        from.join("rtl.sv"),
        out.join(kind).join(format!("{seed}.sv")),
    )?;
    Ok(())
}

fn append(path: &Path, line: &str) -> Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{line}")?;
    Ok(())
}

/// Saves a failing case under `.scratch/experiments/fuzz-synth/<seed>/` and reduces it when the
/// result is a mismatch.
fn save(env: &Env, case: &Case, result: &Result3, from: &Path, out: &Path) -> Result<()> {
    let dest = out.join(case.seed.to_string());
    if dest.exists() {
        std::fs::remove_dir_all(&dest)?;
    }
    std::fs::create_dir_all(&dest)?;
    for f in ["rtl.sv", "netlist.v", "sec.log", "flow.log"] {
        if from.join(f).is_file() {
            std::fs::copy(from.join(f), dest.join(f))?;
        }
    }
    // The tool logs of the checker, not its models.
    let sec = from.join("sec");
    if sec.is_dir() {
        std::fs::create_dir_all(dest.join("sec"))?;
        for e in std::fs::read_dir(&sec)? {
            let e = e?;
            let p = e.path();
            if p.extension().is_some_and(|x| x == "log" || x == "ys") {
                std::fs::copy(&p, dest.join("sec").join(e.file_name()))?;
            }
        }
    }
    std::fs::write(dest.join("result.txt"), format!("{result:?}\n"))?;
    if !matches!(result, Result3::Mismatch(_)) {
        return Ok(());
    }
    let mut calls = 0usize;
    let scratch = env.work.join("min");
    let min = minimise(&case.stmts, |stmts| {
        if calls >= MINIMISE_CALLS {
            return false;
        }
        calls += 1;
        let mut c = case.clone();
        c.stmts = stmts.to_vec();
        matches!(env.check(&c, &scratch), Ok(Result3::Mismatch(_)))
    });
    let mut c = case.clone();
    c.stmts = min;
    let again = env.check(&c, &scratch)?;
    std::fs::write(dest.join("min.sv"), c.render())?;
    std::fs::write(
        dest.join("min.txt"),
        format!(
            "{} statements of {}, {calls} checks, last result {again:?}\n",
            c.stmts.len(),
            case.stmts.len()
        ),
    )?;
    Ok(())
}

/// `cargo xtask fuzz synth-diff`.
///
/// # Errors
/// A missing tool or file, or the own flow, which does not exist yet.
#[allow(
    clippy::disallowed_methods,
    reason = "the time budget of a fuzz run is wall time"
)]
pub fn run(root: &Path, seconds: u32, seed: u64, flow: Flow) -> Result<()> {
    let env = Env::new(root, flow)?;
    let out = root.join(".scratch/experiments/fuzz-synth");
    std::fs::create_dir_all(&out)?;
    // The log and the kept RTL of the cases that are not passes belong to this run.
    for kind in ["undecided", "refused"] {
        if out.join(kind).exists() {
            std::fs::remove_dir_all(out.join(kind))?;
        }
    }
    std::fs::write(
        out.join("undecided.log"),
        format!("fuzz synth-diff: flow reference, seed {seed}, {seconds} s\n"),
    )?;
    let budget = Duration::from_secs(u64::from(seconds));
    let start = Instant::now();
    let mut t = Totals::default();
    println!("fuzz synth-diff: flow reference, seed {seed}, {seconds} s");
    while start.elapsed() < budget {
        let case = generate(seed.wrapping_add(t.cases as u64));
        t.cases += 1;
        let dir = env.work.join("case");
        let result = env.check(&case, &dir)?;
        match &result {
            Result3::Pass => t.passed += 1,
            Result3::Mismatch(why) => {
                println!("  seed {}: MISMATCH {why}", case.seed);
                t.mismatches.push(case.seed);
                save(&env, &case, &result, &dir, &out)?;
            }
            Result3::Refused(why) => {
                t.refused += 1;
                keep_rtl(&out, "refused", case.seed, &dir)?;
                append(
                    &out.join("undecided.log"),
                    &format!("seed {}: refused (reader): {why}", case.seed),
                )?;
            }
            Result3::Undecided(why) => {
                t.undecided += 1;
                keep_rtl(&out, "undecided", case.seed, &dir)?;
                append(
                    &out.join("undecided.log"),
                    &format!("seed {}: undecided: {why}", case.seed),
                )?;
            }
            Result3::FlowFailed(why) => {
                println!("  seed {}: flow failed: {why}", case.seed);
                t.flow_failed.push(case.seed);
                save(&env, &case, &result, &dir, &out)?;
            }
        }
    }
    println!(
        "cases {}, proved {}, mismatches {} {:?}, refused (reader) {}, undecided {}, flow failures {} {:?}, {:.0} s (the reduction of a mismatch is not counted against the budget), load average {}",
        t.cases,
        t.passed,
        t.mismatches.len(),
        t.mismatches,
        t.refused,
        t.undecided,
        t.flow_failed.len(),
        t.flow_failed,
        start.elapsed().as_secs_f64(),
        load_average()
    );
    if !t.mismatches.is_empty() {
        bail!(
            "{} mismatches (saved under .scratch/experiments/fuzz-synth)",
            t.mismatches.len()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use craft_api::coverage::Support;

    use super::*;

    #[test]
    fn generator_is_deterministic() {
        for seed in 0..40 {
            assert_eq!(generate(seed), generate(seed), "seed {seed}");
            assert_eq!(generate(seed).render(), generate(seed).render());
        }
        let texts: BTreeSet<String> = (0..40).map(|s| generate(s).render()).collect();
        assert!(
            texts.len() > 30,
            "seeds give {} different modules",
            texts.len()
        );
    }

    /// The constructs that the text of a module writes, read from the text itself: every word and
    /// operator is mapped, and one that is not is a panic, so a new construct in the generator
    /// cannot slip past the check.
    #[allow(clippy::too_many_lines, reason = "one table of words and operators")]
    fn constructs_of(text: &str) -> BTreeSet<(&'static str, &'static str)> {
        let mut set = BTreeSet::new();
        let mut toks: Vec<String> = Vec::new();
        for line in text.lines().filter(|l| !l.trim_start().starts_with("//")) {
            let b: Vec<char> = line.chars().collect();
            let mut i = 0;
            while i < b.len() {
                let c = b[i];
                if c.is_whitespace() {
                    i += 1;
                } else if c.is_ascii_alphabetic() || c == '_' || c == '$' {
                    let j = (i + 1..b.len())
                        .find(|&j| !(b[j].is_ascii_alphanumeric() || b[j] == '_'))
                        .unwrap_or(b.len());
                    toks.push(b[i..j].iter().collect());
                    i = j;
                } else if c.is_ascii_digit() || c == '\'' {
                    let mut j = i;
                    while j < b.len() && b[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j < b.len() && b[j] == '\'' {
                        j += 1;
                        while j < b.len() && (b[j].is_ascii_alphanumeric()) {
                            j += 1;
                        }
                    }
                    toks.push(b[i..j].iter().collect());
                    i = j;
                } else {
                    let two: String = b[i..(i + 2).min(b.len())].iter().collect();
                    let n = if b[i..].starts_with(&['>', '>', '>']) {
                        3
                    } else if ["~^", "&&", "||", "==", "!=", "<<", ">>", "<="]
                        .contains(&two.as_str())
                    {
                        2
                    } else {
                        1
                    };
                    toks.push(b[i..i + n].iter().collect());
                    i += n;
                }
            }
        }
        let mut in_comb = false;
        let mut prev = String::new();
        for t in &toks {
            let unary = prev.is_empty()
                || ["(", "[", "{", ",", ";", "?", ":", "=", "<=", "~", "!"]
                    .contains(&prev.as_str())
                || [
                    "+", "-", "*", "&", "|", "^", "~^", "<<", ">>", ">>>", "<", "==", "!=", "&&",
                    "||",
                ]
                .contains(&prev.as_str());
            let c: Option<(&'static str, &'static str)> = match t.as_str() {
                "module" => {
                    set.insert(("hierarchy", "ANSI port list"));
                    Some(("hierarchy", "module"))
                }
                "input" => Some(("hierarchy", "input")),
                "output" => Some(("hierarchy", "output")),
                "logic" => Some(("type", "logic")),
                "assign" => {
                    in_comb = false;
                    Some(("procedure", "assign"))
                }
                "always_ff" => {
                    in_comb = false;
                    Some(("procedure", "always_ff"))
                }
                "always_comb" => {
                    in_comb = true;
                    Some(("procedure", "always_comb"))
                }
                "begin" => Some(("statement", "begin")),
                "if" => Some(("statement", "if")),
                "else" => Some(("statement", "else")),
                "case" => Some(("statement", "case")),
                "default" => Some(("statement", "default")),
                "posedge" => Some(("statement", "posedge")),
                "negedge" => Some(("statement", "negedge")),
                "or" => Some(("statement", "event or")),
                "@" => Some(("statement", "event control")),
                "<=" => Some(("statement", "nonblocking assignment")),
                "=" if in_comb => Some(("statement", "blocking assignment")),
                "=" => Some(("expression", "=")),
                "[" => Some(if prev == "logic" {
                    ("declaration", "vector declaration")
                } else {
                    ("expression", "part select")
                }),
                "?" => Some(("expression", "?:")),
                "~" => Some(("expression", "~")),
                "!" => Some(("expression", "!")),
                "&" if unary => Some(("expression", "reduction &")),
                "|" if unary => Some(("expression", "reduction |")),
                "^" if unary => Some(("expression", "reduction ^")),
                "+" => Some(("expression", "+")),
                "-" => Some(("expression", "-")),
                "*" => Some(("expression", "*")),
                "&" => Some(("expression", "&")),
                "|" => Some(("expression", "|")),
                "^" => Some(("expression", "^")),
                "~^" => Some(("expression", "~^")),
                "<<" => Some(("expression", "<<")),
                ">>" => Some(("expression", ">>")),
                ">>>" => Some(("expression", ">>>")),
                "<" => Some(("expression", "<")),
                "==" => Some(("expression", "==")),
                "!=" => Some(("expression", "!=")),
                "&&" => Some(("expression", "&&")),
                "||" => Some(("expression", "||")),
                "'0" => Some(("expression", "unbased unsized literal")),
                "$signed" => Some(("system", "$signed")),
                "(" | ")" | "]" | "{" | "}" | ";" | "," | ":" | "endmodule" | "endcase" | "end" => {
                    None
                }
                w if w.chars().next().is_some_and(|c| c.is_ascii_digit()) => {
                    Some(("expression", "integer literal"))
                }
                w if ["clk", "clk2", "rst_n", "rst2_n", "fz"].contains(&w)
                    || (w.len() > 1
                        && "irwo".contains(&w[..1])
                        && w[1..].bytes().all(|b| b.is_ascii_digit())) =>
                {
                    None
                }
                w => panic!("the construct check does not know `{w}`"),
            };
            set.extend(c);
            prev.clone_from(t);
        }
        set
    }

    #[test]
    fn generator_uses_supported_constructs() {
        let mut seen = BTreeSet::new();
        for seed in 0..300 {
            for (context, name) in constructs_of(&generate(seed).render()) {
                let row = craft_frontend::CONSTRUCTS
                    .iter()
                    .find(|c| c.context == context && c.name == name)
                    .unwrap_or_else(|| panic!("({context}, {name}) is not in the table"));
                assert_eq!(row.support, Support::Supported, "({context}, {name})");
                seen.insert((context, name));
            }
        }
        // The generator reaches the main constructs, and both clock modes.
        for want in [
            ("expression", "*"),
            ("expression", "?:"),
            ("expression", "reduction ^"),
            ("expression", "~^"),
            ("expression", "part select"),
            ("expression", ">>>"),
            ("system", "$signed"),
            ("statement", "case"),
            ("statement", "negedge"),
            ("statement", "event or"),
            ("statement", "blocking assignment"),
            ("declaration", "vector declaration"),
        ] {
            assert!(seen.contains(&want), "{want:?} never generated");
        }
        assert!((0..300).any(|s| generate(s).two_clock));
        assert!((0..300).any(|s| !generate(s).two_clock));
        assert!((0..300).any(|s| generate(s).regs.is_empty()));
    }

    /// The operands of an operator differ in width and sign: a signed part select next to an
    /// unsigned signal of the full width, the case in which the extension decides the result.
    #[test]
    fn the_generator_mixes_the_widths_and_signs_of_the_operands_of_an_operator() {
        let mixed = |seed: u64| {
            let text = generate(seed).render();
            text.lines().any(|l| {
                ["+", "*", "<", "^"].iter().any(|op| {
                    l.split(&format!(" {op} "))
                        .collect::<Vec<_>>()
                        .windows(2)
                        .any(|p| {
                            let left = p[0].rsplit('(').next().unwrap_or("");
                            let whole = left.len() == 2 && "irw".contains(&left[..1]);
                            let part = p[1].strip_prefix("$signed(");
                            whole && part.is_some_and(|r| r.as_bytes().get(2) == Some(&b'['))
                        })
                })
            })
        };
        assert!((0..300).filter(|s| mixed(*s)).count() > 5);
    }

    #[test]
    fn the_construct_reader_sees_what_the_text_writes() {
        let t = "module m (input logic [3:0] a);\n  assign y = (a >> 1) ^ (|a) ? 4'd3 : 'z;\nendmodule\n";
        assert!(std::panic::catch_unwind(|| constructs_of(t)).is_err());
        let t = "module fz (input logic [3:0] i0);\n  assign o0 = (&i0) ? (i0 * i0) : (i0 << 1);\nendmodule\n";
        let got = constructs_of(t);
        assert!(got.contains(&("expression", "reduction &")) && got.contains(&("expression", "*")));
        assert!(got.contains(&("expression", "<<")) && !got.contains(&("expression", "&")));
    }

    #[test]
    fn the_rendered_text_of_a_seed_is_pinned() {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(generate(545).render().as_bytes());
        let hex = digest.iter().fold(String::new(), |mut h, b| {
            write!(h, "{b:02x}").ok();
            h
        });
        assert_eq!(
            hex,
            "4300c50859ff10c0e81dd573e25ad9b1cfa5e01c2731a8f3393eba8ff60bbb11"
        );
    }

    #[test]
    fn deleting_a_statement_ties_its_signal_to_zero() {
        let mut c = generate(5);
        let gone = c.stmts.remove(0);
        let text = c.render();
        assert!(
            text.contains(&format!("assign {} = '0;", gone.target)),
            "{text}"
        );
        assert!(!gone.text.is_empty() && !text.contains(&gone.text));
    }

    #[test]
    fn minimiser_keeps_the_failure() {
        let items: Vec<usize> = (0..50).collect();
        let mut calls = 0;
        let min = minimise(&items, |s| {
            calls += 1;
            s.contains(&37)
        });
        assert_eq!(min, vec![37]);
        assert!(calls < 50 * 3, "{calls} oracle calls");
        // Two statements needed together stay together, nothing else does.
        let min = minimise(&items, |s| s.contains(&3) && s.contains(&44));
        assert_eq!(min, vec![3, 44]);
        // A failure that needs nothing reduces to the empty list.
        assert_eq!(minimise(&items, |_| true).len(), 0);
        // An input that does not fail comes back unchanged.
        assert_eq!(minimise(&items, |_| false), items);
    }

    #[test]
    fn minimiser_reduces_a_module_to_the_marker_statement() {
        let case = generate(11);
        let marker = case.stmts.last().unwrap().clone();
        let min = minimise(&case.stmts, |s| s.contains(&marker));
        assert_eq!(min, vec![marker]);
    }
}
