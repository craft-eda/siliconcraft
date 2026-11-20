//! The SAIF check of the random-input simulation (`bench timing-correlate --power
//! --simulate`): Verilator simulates the same netlist with the same stimulus and writes a SAIF
//! file, `io.read_saif` reads it back, and the activity and the power it gives are compared
//! with the counts of the `iverilog` path.
//!
//! - **Simulator.** Verilator (`SC_VERILATOR`) with `--trace-saif --trace-underscore`, the same
//!   functional models of the cells as the counts path (the primitives with the power-up state
//!   of that path), `-DUNIT_DELAY=#1` as there, two-state, no `--timing`. The testbench is a
//!   Verilog module (`sc_vtb`: the clock, the input vector and the design as `dut`) and a C++
//!   main that reads the stimulus file of the counts path. The scope of the design in the file
//!   is `TOP/sc_vtb/dut`.
//! - **Window.** The warm-up is simulated without tracing. The file is opened at the sample
//!   before the first counted cycle (the time of the file starts there) and closed at the
//!   sample after the last one, so `DURATION` is the counted cycles times the clock period.
//!   The writer of Verilator counts only what it is given: the harness gives it the state after
//!   each active edge and after each falling edge (every time the simulation changes the
//!   clock), never the state in between.
//! - **What the writer does.** A bit that is 1 when the file opens counts one transition (its
//!   value before the first dump is 0), and the time between two dumps counts for the value of
//!   the first. So the counts of the file and the counts path (which samples each net once per
//!   cycle, just before the active edge, and counts the clock network by its rising edges)
//!   differ in two known ways, both at the ends of the window, and the comparison predicts
//!   every net exactly: see [`compare`].

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use super::power::Nets;
use super::power_regs::{Driver, NetInfo};
use super::power_sim::{Counts, Plan, Spec, TOOL_LIMIT, UNIT_DELAY_DEFINE, dut_instance, hex_row};
use crate::pulp::proctree::{descendants, processes, rss_kib};

/// The folder of the run, relative to the work folder.
pub const DIR: &str = "sim_verilator";

/// The SAIF file the harness writes, relative to the folder of the run.
pub const SAIF_FILE: &str = "sim.saif";

/// The kind of file a Verilator run writes. Verilator allows one trace kind in a translation
/// (`--trace`, `--trace-fst` and `--trace-saif` exclude each other), so the SAIF file, the VCD and
/// the FST are three runs of the same sources, models, stimulus and dump times, each in a folder
/// of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trace {
    /// The SAIF writer of Verilator.
    Saif,
    /// A VCD file.
    Vcd,
    /// An FST file.
    Fst,
}

impl Trace {
    /// The folder of the run, relative to the work folder.
    #[must_use]
    pub fn dir(self) -> &'static str {
        match self {
            Trace::Saif => DIR,
            Trace::Vcd => "sim_verilator_vcd",
            Trace::Fst => "sim_verilator_fst",
        }
    }

    /// The file the run writes, relative to its folder.
    #[must_use]
    pub fn file(self) -> &'static str {
        match self {
            Trace::Saif => SAIF_FILE,
            Trace::Vcd => "sim.vcd",
            Trace::Fst => "sim.fst",
        }
    }

    fn flag(self) -> &'static str {
        match self {
            Trace::Saif => "--trace-saif",
            Trace::Vcd => "--trace",
            Trace::Fst => "--trace-fst",
        }
    }

    fn header(self) -> &'static str {
        match self {
            Trace::Saif => "verilated_saif_c.h",
            Trace::Vcd => "verilated_vcd_c.h",
            Trace::Fst => "verilated_fst_c.h",
        }
    }

    fn class(self) -> &'static str {
        match self {
            Trace::Saif => "VerilatedSaifC",
            Trace::Vcd => "VerilatedVcdC",
            Trace::Fst => "VerilatedFstC",
        }
    }
}

/// The flags of the translation of a run of `trace`: [`FLAGS`] with its trace flag.
#[must_use]
pub fn flags(trace: Trace) -> Vec<&'static str> {
    FLAGS
        .iter()
        .map(|f| {
            if *f == "--trace-saif" {
                trace.flag()
            } else {
                f
            }
        })
        .collect()
}

/// The module of the testbench.
pub const TB_MODULE: &str = "sc_vtb";

/// The instance path of the design in the file: the root scope of the model, the testbench and
/// the instance of the design.
pub const SCOPE: &str = "TOP/sc_vtb/dut";

/// The flags of the translation, in order. `-Wno-PINMISSING` leaves out one warning, for two
/// causes the netlist has on purpose: the load cells leave their output pin open, and each of
/// the 143 `conb_1` tie cells connects only one of its two outputs (`HI` and `LO`). The flag also
/// silences a missing input pin, which reads 0 in a two-state simulation. The counts path runs
/// first in the same command and refuses that case: an unconnected input pin reads `z` in
/// `iverilog`, and the run fails on a sampled net that is not 0 or 1 (a gate that reads it
/// gives `x`, see the test
/// `a_missing_input_pin_is_refused_by_the_counts_path`). Every other warning is an error of the
/// run.
pub const FLAGS: [&str; 7] = [
    "--cc",
    "--exe",
    "--trace-saif",
    "--trace-underscore",
    "--timescale 1ns/1ps",
    "-Wno-PINMISSING",
    UNIT_DELAY_DEFINE,
];

/// The testbench: the clock and the input vector, and the design as `dut`.
#[must_use]
pub fn testbench(s: &Spec<'_>) -> String {
    format!(
        "`timescale 1ns/1ps\nmodule {TB_MODULE} (input clk, input [{}:0] in);\n{}endmodule\n",
        s.inputs.len().max(1) - 1,
        dut_instance(s)
    )
}

/// The C++ main: it reads the stimulus file (one hexadecimal row per line, the first input bit
/// being the lowest bit), runs the clock with the high phase from half a period to a full
/// period, opens the file before the first counted active edge with the time at 0 and closes it
/// at the last sample, so the file covers `plan.counted()` periods.
///
/// # Errors
/// A period that is not an even number of picoseconds, or a plan without a warm-up.
#[allow(
    clippy::too_many_lines,
    reason = "one template of C++ with its constants"
)]
pub fn main_cpp(s: &Spec<'_>, period_ps: u64, trace: Trace) -> Result<String> {
    if period_ps == 0 || !period_ps.is_multiple_of(2) {
        bail!("the clock period of {period_ps} ps is not an even number of picoseconds");
    }
    if s.plan.warmup == 0 || s.plan.counted() == 0 {
        bail!("the plan needs a warm-up and counted cycles");
    }
    let nin = s.inputs.len().max(1);
    let words = nin.div_ceil(32);
    let load = if nin <= 32 {
        "top->in = w[0];".to_owned()
    } else if nin <= 64 {
        "top->in = (static_cast<uint64_t>(w[1]) << 32) | w[0];".to_owned()
    } else {
        "for (unsigned i = 0; i < WORDS; i++) top->in[i] = w[i];".to_owned()
    };
    Ok(format!(
        r#"// Generated by `cargo xtask bench timing-correlate --power --simulate`.
#include "V{TB_MODULE}.h"
#include "verilated.h"
#include "{header}"
#include <cstdint>
#include <cstdio>
#include <fstream>
#include <string>
#include <vector>

static const unsigned WORDS = {words};
static const uint64_t HALF = {half};
static const unsigned WARM = {warm};
static const unsigned TOTAL = {total};

static bool parse(const std::string& s, std::vector<uint32_t>& w) {{
  w.assign(WORDS, 0);
  const size_t n = s.size();
  for (size_t i = 0; i < n; i++) {{
    const char c = s[n - 1 - i];
    unsigned v;
    if (c >= '0' && c <= '9') v = c - '0';
    else if (c >= 'a' && c <= 'f') v = c - 'a' + 10;
    else if (c >= 'A' && c <= 'F') v = c - 'A' + 10;
    else return false;
    for (unsigned k = 0; k < 4; k++) {{
      const size_t bit = i * 4 + k;
      if (((v >> k) & 1) && bit / 32 < WORDS) w[bit / 32] |= 1u << (bit % 32);
    }}
  }}
  return true;
}}

static void load(V{TB_MODULE}* top, const std::vector<uint32_t>& w) {{
  {load}
}}

int main() {{
  std::vector<std::vector<uint32_t>> rows;
  std::ifstream in("stim.hex");
  std::string line;
  while (std::getline(in, line)) {{
    if (line.empty()) continue;
    std::vector<uint32_t> w;
    if (!parse(line, w)) {{ std::fprintf(stderr, "bad row in stim.hex\n"); return 2; }}
    rows.push_back(w);
  }}
  if (rows.size() != TOTAL + 1) {{
    std::fprintf(stderr, "stim.hex has %zu rows, expected %u\n", rows.size(), TOTAL + 1);
    return 2;
  }}
  VerilatedContext ctx;
  ctx.traceEverOn(true);
  V{TB_MODULE} top_v{{&ctx}};
  V{TB_MODULE}* top = &top_v;
  {class}* tfp = nullptr;
  uint64_t t = 0;
  top->clk = 0;
  load(top, rows[0]);
  top->eval();
  for (unsigned c = 0; c + 1 < TOTAL; c++) {{
    if (c + 1 == WARM) {{
      t = 0;
      ctx.time(0);
      tfp = new {class};
      top->trace(tfp, 99);
      tfp->open("{file}");
      tfp->dump(t);
    }}
    t += HALF;
    ctx.time(t);
    top->clk = 1;
    top->eval();
    load(top, rows[c + 1]);
    top->eval();
    if (tfp) tfp->dump(t);
    t += HALF;
    ctx.time(t);
    top->clk = 0;
    top->eval();
    if (tfp) tfp->dump(t);
  }}
  tfp->close();
  delete tfp;
  top->final();
  return 0;
}}
"#,
        header = trace.header(),
        class = trace.class(),
        file = trace.file(),
        half = period_ps / 2,
        warm = s.plan.warmup,
        total = s.plan.total(),
    ))
}

/// What a run of Verilator took.
#[derive(Debug, Clone)]
pub struct Timing {
    /// The version line of the tool.
    pub version: String,
    /// The translation to C++.
    pub translate: Duration,
    /// The C++ compile and link.
    pub build: Duration,
    /// The simulation.
    pub simulate: Duration,
    /// The peak resident set in kB of the processes of each step (sampled every 100 ms), in the
    /// order translate, build, simulate; 0 when the system does not give it.
    pub peak_kb: [u64; 3],
    /// The size of the file in bytes.
    pub bytes: u64,
}

/// The resident set in kB of `root` and its descendants.
fn tree_rss_kb(root: u32) -> u64 {
    rss_kib(root)
        + descendants(root, &processes())
            .into_iter()
            .map(rss_kib)
            .sum::<u64>()
}

/// Kills the descendants of `root` (a SIGKILL each, deepest first, scanned again until none is
/// left), then `root`. A tool that is killed leaves no compiler job behind.
fn kill_tree(root: u32) {
    let pid = |p: u32| i32::try_from(p).ok().map(Pid::from_raw);
    for _ in 0..100 {
        let tree = descendants(root, &processes());
        if tree.is_empty() {
            break;
        }
        for p in tree.into_iter().rev() {
            if let Some(p) = pid(p) {
                let _ = kill(p, Signal::SIGKILL);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if let Some(p) = pid(root) {
        let _ = kill(p, Signal::SIGKILL);
    }
}

/// Kills the tree of a tool when it is dropped before the tool was waited for: on the limit, on
/// an error and on a panic.
struct TreeGuard(Option<u32>);

impl Drop for TreeGuard {
    fn drop(&mut self) {
        if let Some(root) = self.0 {
            kill_tree(root);
        }
    }
}

/// Runs `cmd` with its output in `log`, killed with all its descendants after `TOOL_LIMIT`.
/// Returns whether it succeeded, its output, the wall time and the peak resident set of the
/// process and its descendants in kB.
///
/// The tool stays in the process group of this process, so Ctrl-C in the terminal reaches the
/// whole tree (make and its compiler jobs) as well as this process. The limit, an error and a
/// panic kill the tree through [`TreeGuard`].
///
/// # Errors
/// The tool cannot start, or it ran past the limit.
fn run_measured(cmd: Command, log: &Path, what: &str) -> Result<(bool, String, Duration, u64)> {
    run_measured_for(cmd, log, what, TOOL_LIMIT)
}

/// [`run_measured`] with the limit given.
pub(super) fn run_measured_for(
    mut cmd: Command,
    log: &Path,
    what: &str,
    limit: Duration,
) -> Result<(bool, String, Duration, u64)> {
    let file =
        std::fs::File::create(log).with_context(|| format!("cannot create {}", log.display()))?;
    #[allow(clippy::disallowed_methods, reason = "a timing report, not a result")]
    let start = Instant::now();
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::from(file.try_clone()?))
        .stderr(Stdio::from(file))
        .spawn()
        .with_context(|| format!("cannot run {what}"))?;
    let root = child.id();
    let mut guard = TreeGuard(Some(root));
    let mut peak = 0;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        peak = peak.max(tree_rss_kb(root));
        if start.elapsed() >= limit {
            kill_tree(root);
            child.wait()?;
            guard.0 = None;
            bail!("{what} ran longer than {limit:?} and was killed");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    guard.0 = None;
    let wall = start.elapsed();
    let text = String::from_utf8_lossy(&std::fs::read(log)?).into_owned();
    Ok((status.success(), text, wall, peak))
}

/// Translates, builds and runs the testbench in `dir` (the stimulus `rows` are written there).
/// Returns the path of the SAIF file.
///
/// # Errors
/// A tool that fails, a translation that prints a warning, a run that prints anything.
#[allow(clippy::too_many_arguments, reason = "the files and tools of one run")]
pub fn run(
    dir: &Path,
    verilator: &Path,
    netlist: &Path,
    models: &[PathBuf],
    include: &Path,
    spec: &Spec<'_>,
    rows: &[Vec<bool>],
    period_ps: u64,
    jobs: usize,
    trace: Trace,
) -> Result<(PathBuf, Timing)> {
    std::fs::create_dir_all(dir)?;
    let mut stim = String::new();
    for row in rows {
        stim.push_str(&hex_row(row));
        stim.push('\n');
    }
    std::fs::write(dir.join("stim.hex"), stim)?;
    std::fs::write(dir.join("tb.v"), testbench(spec))?;
    std::fs::write(dir.join("main.cpp"), main_cpp(spec, period_ps, trace)?)?;
    let bin = verilator.join("bin/verilator");
    let version = {
        let out = Command::new(&bin)
            .arg("--version")
            .output()
            .with_context(|| format!("cannot run {}", bin.display()))?;
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    };
    // The translation. Its report lines start with "- "; anything else is a warning.
    let mut cmd = Command::new(&bin);
    cmd.current_dir(dir)
        .args(flags(trace).iter().flat_map(|f| f.split(' ')))
        .args(["--Mdir", "obj", "-o", "sim", "--top-module", TB_MODULE])
        .args(["-j", &jobs.to_string()])
        .arg(format!("-I{}", include.display()))
        .arg("tb.v")
        .arg(netlist)
        .args(models)
        .arg("main.cpp");
    let (ok, text, translate, rss0) = run_measured(cmd, &dir.join("translate.log"), "verilator")?;
    let other: Vec<&str> = text
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with("- "))
        .collect();
    if !ok || !other.is_empty() {
        bail!(
            "verilator printed {} (see {}):\n{}",
            if ok { "warnings" } else { "errors" },
            dir.join("translate.log").display(),
            other
                .iter()
                .take(10)
                .copied()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    // The C++ compile and link.
    let mut cmd = Command::new("make");
    cmd.current_dir(dir).args([
        "-C",
        "obj",
        "-f",
        &format!("V{TB_MODULE}.mk"),
        "-j",
        &jobs.to_string(),
    ]);
    let (ok, text, build, rss1) = run_measured(cmd, &dir.join("build.log"), "make")?;
    if !ok {
        bail!(
            "the build of the simulation failed (see {}):\n{}",
            dir.join("build.log").display(),
            text.lines().rev().take(10).collect::<Vec<_>>().join("\n")
        );
    }
    // The simulation: it prints nothing in a clean run.
    let mut cmd = Command::new(dir.join("obj/sim"));
    cmd.current_dir(dir);
    let (ok, text, simulate, rss2) = run_measured(cmd, &dir.join("sim.log"), "the simulation")?;
    if !ok || !text.trim().is_empty() {
        bail!(
            "the simulation {} (see {}):\n{}",
            if ok {
                "printed output, which a clean run does not"
            } else {
                "failed"
            },
            dir.join("sim.log").display(),
            text.lines().take(10).collect::<Vec<_>>().join("\n")
        );
    }
    let saif = dir.join(trace.file());
    let bytes = std::fs::metadata(&saif)
        .with_context(|| format!("the simulation wrote no {}", saif.display()))?
        .len();
    Ok((
        saif,
        Timing {
            version,
            translate,
            build,
            simulate,
            peak_kb: [rss0, rss1, rss2],
            bytes,
        },
    ))
}

/// What `list_out` of `io.read_saif` says: the entries and the nets by class, and the activity
/// of the annotated nets.
#[derive(Debug, Default)]
pub struct List {
    /// The entries of the file by class: the count and the first names.
    pub entries: BTreeMap<String, (u64, Vec<String>)>,
    /// The nets of the netlist by class.
    pub nets: BTreeMap<String, u64>,
    /// By net name: density per ns and probability.
    pub annotated: HashMap<String, (f64, f64)>,
    /// By net name: the values of the line as written (density, probability, `IG`, `TG`, time at
    /// X or Z in ns and, for a waveform, the excursions).
    pub raw: HashMap<String, Vec<String>>,
    /// The names below the scope of the entries that no net has the name of.
    pub no_net: Vec<String>,
    /// The nets with no entry.
    pub no_entry: Vec<String>,
}

/// The names a class keeps.
const FIRST: usize = 3;

/// Reads the list file.
///
/// # Errors
/// A line that is not one of the two forms.
pub fn parse_list(text: &str) -> Result<List> {
    let mut out = List::default();
    for l in text.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        match f.as_slice() {
            ["entry", name, class, net] => {
                if *class == "no_net" {
                    let prefix = format!("{SCOPE}/");
                    out.no_net.push(
                        name.strip_prefix(prefix.as_str())
                            .unwrap_or(name)
                            .to_owned(),
                    );
                }
                let e = out.entries.entry((*class).to_owned()).or_default();
                e.0 += 1;
                if e.1.len() < FIRST {
                    e.1.push(if net.is_empty() {
                        (*name).to_owned()
                    } else {
                        format!("{name} -> {net}")
                    });
                }
            }
            ["net", name, "annotated", d, p, ig, tg, txz, rest @ ..] if rest.len() <= 1 => {
                *out.nets.entry("annotated".to_owned()).or_default() += 1;
                let num = |x: &str| -> Result<f64> {
                    x.parse().with_context(|| format!("bad number in `{l}`"))
                };
                out.annotated.insert((*name).to_owned(), (num(d)?, num(p)?));
                let mut raw: Vec<String> = [d, p, ig, tg, txz]
                    .iter()
                    .map(|s| (**s).to_owned())
                    .collect();
                raw.extend(rest.iter().map(|s| (*s).to_owned()));
                out.raw.insert((*name).to_owned(), raw);
            }
            ["net", name, class] => {
                *out.nets.entry((*class).to_owned()).or_default() += 1;
                if *class == "no_entry" {
                    out.no_entry.push((*name).to_owned());
                }
            }
            _ => bail!("unknown line in the list of io.read_saif: `{l}`"),
        }
    }
    Ok(out)
}

/// The reason of each class of entries, as the report states it.
#[must_use]
pub fn entry_reason(class: &str) -> &'static str {
    match class {
        "matched:name" => "the name is the name of a net of the netlist",
        "matched:divider" => "the name matches once the divider of the file is replaced",
        "matched:escape" => "the name matches once its escapes are removed",
        "matched:bus_bit" => "the name is a bit of a bus of the netlist",
        "matched:port" => "a PORT entry of the scope, to the net of the port",
        "outside_scope" => {
            "the root scope of the model and the testbench: its clock and input vector"
        }
        "no_net" => "under the scope, and no net has the name",
        "cell_internal" => "a net inside a cell instance (a cell model): no net of the netlist",
        "input_pin" => "an input pin of a cell: the net it reads has its own entry",
        "pin_no_net" => "a pin on no net: a supply pin, or an output left open",
        "duplicate_same" => {
            "the output pin of a cell whose net has its own entry (same name for the same value)"
        }
        "duplicate" => "an earlier entry owns the net",
        _ => "an entry that is not used",
    }
}

/// The right-hand sides of the `assign` statements of a netlist: the nets that the netlist
/// reader merges into the port that the statement ties them to.
#[must_use]
pub fn assigned_nets(netlist: &str) -> std::collections::HashSet<String> {
    netlist
        .lines()
        .filter_map(|l| l.trim().strip_prefix("assign "))
        .filter_map(|l| l.split_once('=').map(|(_, r)| r))
        .map(|r| r.trim().trim_end_matches(';').trim().to_owned())
        .collect()
}

/// The reasons of the entries with no net and of the nets with no entry, with the failures when
/// the netlist does not give one.
///
/// - An entry with no net is the right side of an `assign` of the netlist: the netlist reader
///   merges it into the port, the simulator keeps both.
/// - A net with no entry that is no net of the netlist file (`names`) is a net that the flow
///   adds (the power nets): the simulator has no signal for it.
#[must_use]
pub fn explain_unmatched(
    list: &List,
    names: &std::collections::HashSet<&str>,
    netlist: &str,
) -> (Vec<String>, Vec<String>) {
    let assigned = assigned_nets(netlist);
    let mut lines = Vec::new();
    let mut bad = Vec::new();
    let unexplained: Vec<&String> = list
        .no_net
        .iter()
        .filter(|n| !assigned.contains(*n))
        .collect();
    lines.push(format!(
        "entries with no net (`no_net`): {}, each the right side of one of the {} `assign` \
         statements of the netlist (the netlist reader keeps one name of two joined nets and the \
         simulator writes both, so the activity of the other name is not used); {} are not",
        list.no_net.len(),
        assigned.len(),
        unexplained.len()
    ));
    if !unexplained.is_empty() {
        bad.push(format!(
            "SAIF: {} entries with no net are no right side of an assign, first: {}",
            unexplained.len(),
            unexplained
                .iter()
                .take(5)
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let extra: Vec<&String> = list
        .no_entry
        .iter()
        .filter(|n| !names.contains(n.as_str()))
        .collect();
    lines.push(format!(
        "nets of the design with no entry and no net in the netlist file: {} ({}), the nets the \
         flow adds; the simulator has no signal for them and they take the default source; \
         supply nets of the netlist (class `supply`, a supply pin of a cell and no signal pin): {}",
        extra.len(),
        extra
            .iter()
            .take(5)
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(", "),
        list.nets.get("supply").copied().unwrap_or(0)
    ));
    (lines, bad)
}

/// What the comparison of the file with the counts found.
#[derive(Debug, Default)]
pub struct Comparison {
    /// Nets of the netlist counted by their changes, by (value at the first sample, value at
    /// the last sample): 00, 01, 10, 11.
    pub data: [u64; 4],
    /// Nets counted by their rising edges.
    pub clocks: u64,
    /// Nets whose `TC` of the file is the changes of the counts plus 1.
    pub tc_plus1: u64,
    /// Nets whose `TC` equals the changes of the counts.
    pub tc_equal: u64,
    /// Nets whose time at 1 is half a cycle more, equal, half a cycle less than the cycles at
    /// 1 of the counts.
    pub t1_half_more: u64,
    pub t1_equal: u64,
    pub t1_half_less: u64,
    /// The nets with no activity in the list.
    pub missing: Vec<String>,
    /// The nets counted by their changes whose `TC` or time at 1 is not what the two rules
    /// predict, with the values. The two simulators differ in the flops (see the design page),
    /// so these are counted by class and not failures, except the race-free ones.
    pub unexplained: Vec<String>,
    /// The nets counted by their changes that the file does not give as the two rules predict,
    /// by net class (the position in the class names of the report).
    pub unexplained_by_class: BTreeMap<usize, u64>,
    /// The nets counted by their changes with no flop or latch in their fan-in cone (see
    /// [`race_free`]), of the nets compared.
    pub race_free: u64,
    /// The race-free nets whose values are not what the two rules predict: failures, since no
    /// simulator race can reach them.
    pub race_free_unexplained: Vec<String>,
    /// The clock nets whose `TC` or time at 1 is not what the counts predict: failures.
    pub clock_unexplained: Vec<String>,
    /// The largest difference of the density against the counts, relative to the density of the
    /// counts, over all nets counted by their changes that have at least `FLOOR` changes (the
    /// nets that do not match the prediction too).
    pub max_rel_density: f64,
    /// The largest difference of the probability, absolute, over all nets counted by their
    /// changes.
    pub max_abs_prob: f64,
}

/// The counts below which a relative difference of the density is not given.
const FLOOR: f64 = 100.0;

/// The nets whose fan-in cone, back to the primary inputs and the tie cells, holds no flop and
/// no other sequential cell. The state of such a net is a function of the inputs of the same
/// cycle, so the order in which a simulator evaluates the sequential cells cannot reach it.
/// A net driven by a flop or another sequential cell is not race-free; a combinational net is
/// when every net it reads is. A combinational loop is not.
///
/// Work: one visit of every net and read, in an explicit stack (no recursion on deep cones).
#[must_use]
pub fn race_free(nets: &[NetInfo]) -> Vec<bool> {
    // 0 unknown, 1 on the stack, 2 free, 3 not free.
    let mut state = vec![0_u8; nets.len()];
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for start in 0..nets.len() {
        if state[start] != 0 {
            continue;
        }
        stack.push((start, 0));
        state[start] = 1;
        while let Some(&(n, k)) = stack.last() {
            let net = &nets[n];
            match net.driver {
                Driver::Flop | Driver::Other => {
                    state[n] = 3;
                    stack.pop();
                }
                Driver::None | Driver::Tie => {
                    state[n] = 2;
                    stack.pop();
                }
                Driver::Comb => {
                    if let Some(&r) = net.reads.get(k) {
                        match state[r] {
                            0 => {
                                state[r] = 1;
                                stack.push((r, 0));
                            }
                            // A net on the stack is a loop; a net that is not free ends it.
                            1 | 3 => {
                                state[n] = 3;
                                stack.pop();
                            }
                            _ => {
                                if let Some(top) = stack.last_mut() {
                                    top.1 += 1;
                                }
                            }
                        }
                    } else {
                        state[n] = 2;
                        stack.pop();
                    }
                }
            }
        }
    }
    state.iter().map(|&x| x == 2).collect()
}

/// Compares the activity of the file (`list`) with the counts of the simulation of `iverilog`,
/// net by net. The file covers `plan.counted()` periods of `period_ps`.
///
/// Both measure the same simulation, so the difference is only in the two ends of the window
/// and the clock network, and each net is predicted exactly. With `a` the value at the first
/// sample, `z` the value at the last, `changes` and `ones` the totals of the counts (the cycles
/// with a change, and the samples at 1), and `n` the counted cycles:
///
/// - **`TC`** of a net counted by its changes is `changes + a`: the writer counts the 0 to 1
///   change of the start of a net that starts at 1, and counts the change between the sample
///   before the window and the first sample, like the counts do.
/// - **`T1`** is `ones + (a - z) / 2` cycles: the writer gives the time between two dumps to
///   the value of the first, and the dumps are a half cycle apart, so the first half cycle
///   goes to the value at the start and the last half cycle to the value at the end, where
///   the counts give a full cycle to each sample.
/// - A net of the **clock network** is counted by its rising edges: `pulses` of them, so `TC`
///   is `2 pulses` (both edges) and `T1` is `pulses / 2` cycles (high for half of each).
///
/// A net whose values are other than this is `unexplained`, counted by its class (`class`, the
/// class of each net of `nets`). A net in `race_free` (see [`race_free`]) must have exactly
/// these values, and is a failure otherwise.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::too_many_arguments,
    reason = "counts are far below 2^52, and the rounded differences are 0, 1 or small; the inputs of one comparison"
)]
pub fn compare(
    nets: &[NetInfo],
    class: &[usize],
    race_free: &[bool],
    data: &[usize],
    clocks: &[usize],
    counts: &Counts,
    plan: &Plan,
    list: &List,
    period_ps: u64,
    tc_start: bool,
) -> Comparison {
    let mut out = Comparison::default();
    let n = f64::from(plan.counted());
    let duration_ns = n * period_ps as f64 / 1000.0;
    let check = |out: &mut Comparison,
                 index: usize,
                 want_tc: f64,
                 want_t1_half: f64,
                 changes: f64,
                 ones: f64,
                 clock: bool| {
        let net = &nets[index];
        let Some(&(d, p)) = list.annotated.get(&net.name) else {
            out.missing.push(net.name.clone());
            return;
        };
        let tc = d * duration_ns;
        let t1_half = 2.0 * p * n;
        // The largest differences cover every net with a value, whether it matches the
        // prediction or not.
        if !clock {
            if changes >= FLOOR {
                out.max_rel_density = out.max_rel_density.max(((tc - changes) / changes).abs());
            }
            out.max_abs_prob = out.max_abs_prob.max((t1_half / 2.0 / n - ones / n).abs());
        }
        let whole = (tc - tc.round()).abs() <= 1e-3 && (t1_half - t1_half.round()).abs() <= 1e-3;
        let message = if !whole {
            Some(format!(
                "{}: TC {tc} and 2 T1/period {t1_half} are not whole numbers",
                net.name
            ))
        } else if (tc - want_tc).abs() > 1e-3 || (t1_half - want_t1_half).abs() > 1e-3 {
            Some(format!(
                "{}: TC {tc} (predicted {want_tc}), 2 T1/period {t1_half} (predicted \
                 {want_t1_half})",
                net.name
            ))
        } else {
            None
        };
        if let Some(m) = message {
            if clock {
                out.clock_unexplained.push(m);
            } else {
                *out.unexplained_by_class.entry(class[index]).or_default() += 1;
                if race_free[index] {
                    out.race_free_unexplained.push(m.clone());
                }
                out.unexplained.push(m);
            }
            return;
        }
        if !clock {
            match (tc - changes).round() as i64 {
                0 => out.tc_equal += 1,
                _ => out.tc_plus1 += 1,
            }
            match (t1_half - 2.0 * ones).round() as i64 {
                1 => out.t1_half_more += 1,
                -1 => out.t1_half_less += 1,
                _ => out.t1_equal += 1,
            }
        }
    };
    for (k, &i) in data.iter().enumerate() {
        let changes: f64 = counts.batches.iter().map(|b| f64::from(b.changes[k])).sum();
        let ones: f64 = counts.batches.iter().map(|b| f64::from(b.ones[k])).sum();
        let (a, z) = (counts.first[k], counts.last[k]);
        out.data[usize::from(a) * 2 + usize::from(z)] += 1;
        // A SAIF file counts the 0 to 1 of a net that starts at 1; a VCD or an FST does not.
        let want_tc = changes
            + if tc_start {
                f64::from(u8::from(a))
            } else {
                0.0
            };
        let want_t1_half = 2.0 * ones + f64::from(u8::from(a)) - f64::from(u8::from(z));
        out.race_free += u64::from(race_free[i]);
        check(&mut out, i, want_tc, want_t1_half, changes, ones, false);
    }
    for (k, &i) in clocks.iter().enumerate() {
        let pulses: f64 = counts.batches.iter().map(|b| f64::from(b.pulses[k])).sum();
        out.clocks += 1;
        // The counts path: density 2 pulses / n, probability pulses / (2 n).
        check(
            &mut out,
            i,
            2.0 * pulses,
            pulses,
            2.0 * pulses,
            pulses / 2.0,
            true,
        );
    }
    out
}

/// What the comparison of the VCD and the FST with the SAIF file of the same run found, net by
/// net.
#[derive(Debug, Default)]
pub struct TraceCmp {
    /// The nets with activity in the SAIF file.
    pub nets: u64,
    /// The nets whose line (density, probability, `IG`, `TG`, time at X or Z, excursions) is the
    /// same in the VCD and in the FST.
    pub vcd_fst_equal: u64,
    /// The nets whose lines differ, or that one of the files does not give.
    pub vcd_fst_differ: Vec<String>,
    /// The entry and net classes of the VCD and the FST, equal or not.
    pub classes_equal: bool,
    /// Nets whose `TC` in the SAIF file equals the `TC` of the VCD.
    pub tc_equal: u64,
    /// Nets whose `TC` in the SAIF file is one more: the net is 1 at the first dump, and the
    /// writer of the SAIF file counts that as a change from 0.
    pub tc_plus1: u64,
    /// The nets whose `TC` differs by more than that, or by that on a net that is not 1 at the
    /// first dump (and the reverse).
    pub tc_unexplained: Vec<String>,
    /// Nets whose time at 1 and time at X or Z are the same in both.
    pub times_equal: u64,
    /// Nets whose value at the first dump of the trace is not the value of the first sample of
    /// the counts path (the simulators evaluate the sequential cells in another order).
    pub start_differs: u64,
    /// The nets whose times differ, or whose `IG`, `TG` or excursions are not 0.
    pub times_unexplained: Vec<String>,
}

/// Compares the SAIF file, the VCD and the FST of the same run (`ticks` long, in the unit of
/// the files) net by net.
///
/// The VCD and the FST must give the same line for every net, exactly as written. The SAIF file
/// must give the same time at 1, the same time at X or Z and the same `TC` as the VCD, with one
/// named exception: the writer of Verilator counts a net that is 1 at the first dump as one
/// change from 0, which a VCD does not, so `TC` is one more exactly on the nets that are 1 at
/// the first dump. That set is known from the counts for the nets counted by their changes
/// (`counts.first`); a clock net must be equal.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::too_many_arguments,
    clippy::similar_names,
    clippy::float_cmp,
    reason = "counts and ticks are far below 2^52; the inputs of one comparison; the probabilities over one tick are exactly 0 or 1, and the times are whole numbers"
)]
pub fn compare_traces(
    nets: &[NetInfo],
    data: &[usize],
    counts: &Counts,
    saif: &List,
    vcd: &List,
    fst: &List,
    start: &List,
    ticks: u64,
) -> TraceCmp {
    let mut out = TraceCmp {
        classes_equal: vcd
            .entries
            .iter()
            .map(|(k, v)| (k, v.0))
            .eq(fst.entries.iter().map(|(k, v)| (k, v.0)))
            && vcd.nets == fst.nets,
        ..TraceCmp::default()
    };
    // The nets that are 1 at the first dump: the VCD read over the first tick alone (the first
    // change after the dump at tick 0 is a half period later) gives a probability of 1.
    let starts_at_one = starts_at_one(start);
    for (name, (_, p)) in &start.annotated {
        if *p != 0.0 && *p != 1.0 {
            out.tc_unexplained
                .push(format!("{name}: probability {p} over the first tick"));
        }
    }
    // The first value of the counts path, which the sequential cells of the two simulators can
    // set differently: counted, and no failure.
    let counts_one: std::collections::HashSet<&str> = data
        .iter()
        .enumerate()
        .filter(|(k, _)| counts.first[*k])
        .map(|(_, &i)| nets[i].name.as_str())
        .collect();
    out.start_differs = data
        .iter()
        .filter(|&&i| {
            starts_at_one.contains(nets[i].name.as_str())
                != counts_one.contains(nets[i].name.as_str())
        })
        .count() as u64;
    let dur_ns = ticks as f64 / 1000.0;
    let mut names: Vec<&String> = saif.raw.keys().collect();
    names.sort();
    for name in names {
        out.nets += 1;
        let (Some(v), Some(f)) = (vcd.raw.get(name), fst.raw.get(name)) else {
            out.vcd_fst_differ
                .push(format!("{name}: no activity in the VCD or the FST"));
            continue;
        };
        if v == f {
            out.vcd_fst_equal += 1;
        } else {
            out.vcd_fst_differ
                .push(format!("{name}: VCD {v:?}, FST {f:?}"));
            continue;
        }
        let s = &saif.raw[name];
        let num = |x: &String| x.parse::<f64>().unwrap_or(f64::NAN);
        let (tc_s, tc_v) = (num(&s[0]) * dur_ns, num(&v[0]) * dur_ns);
        let (txz_s, txz_v) = (num(&s[4]) * 1000.0, num(&v[4]) * 1000.0);
        let t1_s = num(&s[1]) * (ticks as f64 - txz_s);
        let t1_v = num(&v[1]) * (ticks as f64 - txz_v);
        let whole = |x: f64| (x - x.round()).abs() <= 1e-3;
        if ![tc_s, tc_v, txz_s, txz_v, t1_s, t1_v]
            .iter()
            .all(|x| whole(*x))
        {
            out.times_unexplained.push(format!(
                "{name}: values that are no whole ticks or toggles (SAIF {s:?}, VCD {v:?})"
            ));
            continue;
        }
        let diff = (tc_s.round() - tc_v.round()) as i64;
        let start = i64::from(starts_at_one.contains(name));
        match diff {
            d if d == start && d == 0 => out.tc_equal += 1,
            d if d == start => out.tc_plus1 += 1,
            d => out.tc_unexplained.push(format!(
                "{name}: TC {} in the SAIF file, {} in the VCD, difference {d} (the net is {} at the first dump)",
                tc_s.round(),
                tc_v.round(),
                start
            )),
        }
        let zero = |x: &String| num(x) == 0.0;
        if t1_s.round() == t1_v.round()
            && txz_s.round() == txz_v.round()
            && zero(&s[2])
            && zero(&s[3])
            && v.get(5).is_some_and(zero)
        {
            out.times_equal += 1;
        } else {
            out.times_unexplained.push(format!(
                "{name}: T1 {} / {} ticks, X or Z {} / {} ticks (SAIF / VCD), SAIF {s:?}, VCD {v:?}",
                t1_s.round(),
                t1_v.round(),
                txz_s.round(),
                txz_v.round()
            ));
        }
    }
    out
}

/// The text of [`compare_traces`] as the report prints it, and the failures.
#[must_use]
pub fn describe_traces(c: &TraceCmp) -> (Vec<String>, Vec<String>) {
    let mut lines = Vec::new();
    let mut bad = Vec::new();
    lines.push(format!(
        "VCD against FST, net by net, exact: {} of {} nets with the same line (density, \
         probability, IG, TG, time at X or Z, excursions), {} differ; the classes of the \
         entries and nets of the two lists are {}",
        c.vcd_fst_equal,
        c.nets,
        c.vcd_fst_differ.len(),
        if c.classes_equal {
            "equal"
        } else {
            "different"
        }
    ));
    lines.push(format!(
        "VCD against the SAIF file of Verilator, net by net, exact: time at 1 and time at X or Z \
         equal on {} nets, {} differ; TC equal on {} nets and one more in the SAIF file on {} \
         (the nets that are 1 at the first dump: the writer of the SAIF file counts the start as \
         a change from 0, a VCD has no change there; the value at the first dump is read from the \
         VCD over its first tick, and differs from the first sample of the counts on {} nets: the \
         simulators evaluate the sequential cells in another order), {} unexplained",
        c.times_equal,
        c.times_unexplained.len(),
        c.tc_equal,
        c.tc_plus1,
        c.start_differs,
        c.tc_unexplained.len()
    ));
    let first = |v: &[String]| {
        v.iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n      ")
    };
    if !c.vcd_fst_differ.is_empty() {
        bad.push(format!(
            "VCD and FST differ on {} nets, first:\n      {}",
            c.vcd_fst_differ.len(),
            first(&c.vcd_fst_differ)
        ));
    }
    if !c.classes_equal {
        bad.push("the classes of the VCD list and the FST list differ".to_owned());
    }
    if !c.tc_unexplained.is_empty() {
        bad.push(format!(
            "VCD and SAIF: {} nets differ in TC beyond the start convention, first:\n      {}",
            c.tc_unexplained.len(),
            first(&c.tc_unexplained)
        ));
    }
    if !c.times_unexplained.is_empty() {
        bad.push(format!(
            "VCD and SAIF: {} nets differ in time or have glitches or excursions, first:\n      {}",
            c.times_unexplained.len(),
            first(&c.times_unexplained)
        ));
    }
    (lines, bad)
}

/// The nets that are 1 at the first dump of the trace: the VCD read over its first tick alone
/// (the first change after the dump at tick 0 is a half period later) gives them a probability
/// of 1.
#[must_use]
#[allow(
    clippy::float_cmp,
    reason = "the probability over one tick is exactly 0 or 1"
)]
pub fn starts_at_one(start: &List) -> std::collections::HashSet<String> {
    start
        .annotated
        .iter()
        .filter(|(_, (_, p))| *p == 1.0)
        .map(|(n, _)| n.clone())
        .collect()
}

/// What the `nets_out` files of the SAIF run, the VCD run and the FST run give, net by net.
#[derive(Debug, Default)]
pub struct NetsCmp {
    /// The nets of the SAIF run.
    pub nets: u64,
    /// The nets with the same density, probability and source in the VCD run and in the FST run,
    /// bit for bit.
    pub fst_vcd_equal: u64,
    /// The nets that differ, or that one of the runs lacks.
    pub fst_vcd_differ: Vec<String>,
    /// The nets that took their activity from the file in both runs, with the same density and
    /// probability bit for bit.
    pub annotated_equal: u64,
    /// The nets that took their activity from the file in both runs, that are 1 at the first
    /// dump, and whose SAIF density is the VCD density with one change more, bit for bit, and
    /// whose probabilities are equal: the correction that the SAIF writer needs.
    pub annotated_tc_plus1: u64,
    /// The annotated nets that differ in another way.
    pub annotated_unexplained: Vec<String>,
    /// The nets that took the activity of another source (propagation) in both runs, equal bit
    /// for bit.
    pub other_equal: u64,
    /// The nets of another source that differ: the fan-out of the correction, for the run that
    /// applies the correction to settle.
    pub other_differ: Vec<String>,
    /// The nets with another source in the SAIF run than in the VCD run.
    pub source_differs: Vec<String>,
}

/// Compares the activity of every net as `power.report` took it after the SAIF file, the VCD and
/// the FST of one simulation (`ticks` long in ps), exactly: the VCD and the FST equal bit for
/// bit, and the VCD equal to the SAIF file bit for bit except on the nets that are 1 at the
/// first dump, where the SAIF density is `(TC + 1) / window` and the probability the same.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    reason = "ticks and toggle counts are far below 2^52"
)]
pub fn compare_nets(
    saif: &Nets,
    vcd: &Nets,
    fst: &Nets,
    one_at_start: &std::collections::HashSet<String>,
    ticks: u64,
) -> NetsCmp {
    let mut out = NetsCmp::default();
    let dur_ns = ticks as f64 / 1000.0;
    let same = |a: (f64, f64), b: (f64, f64)| {
        a.0.to_bits() == b.0.to_bits() && a.1.to_bits() == b.1.to_bits()
    };
    for (name, &s) in &saif.acts {
        out.nets += 1;
        let (Some(&v), Some(&f)) = (vcd.acts.get(name), fst.acts.get(name)) else {
            out.fst_vcd_differ
                .push(format!("{name}: no activity in the VCD run or the FST run"));
            continue;
        };
        let (src_s, src_v, src_f) = (&saif.source[name], &vcd.source[name], &fst.source[name]);
        if same(v, f) && src_v == src_f {
            out.fst_vcd_equal += 1;
        } else {
            out.fst_vcd_differ
                .push(format!("{name}: VCD {v:?} ({src_v}), FST {f:?} ({src_f})"));
            continue;
        }
        let annotated = |x: &str| x == "annotated";
        if annotated(src_s) != annotated(src_v) {
            out.source_differs
                .push(format!("{name}: SAIF {src_s}, VCD {src_v}"));
        } else if !annotated(src_s) {
            if src_s == src_v && same(s, v) {
                out.other_equal += 1;
            } else {
                out.other_differ
                    .push(format!("{name}: SAIF {s:?} ({src_s}), VCD {v:?} ({src_v})"));
            }
        } else if same(s, v) {
            out.annotated_equal += 1;
        } else {
            let toggles = (v.0 * dur_ns).round();
            let expected = (toggles + 1.0) / dur_ns;
            if one_at_start.contains(name)
                && s.0.to_bits() == expected.to_bits()
                && s.1.to_bits() == v.1.to_bits()
            {
                out.annotated_tc_plus1 += 1;
            } else {
                out.annotated_unexplained.push(format!(
                    "{name}: SAIF {s:?}, VCD {v:?} (the net is {} at the first dump; one more \
                     toggle gives density {expected})",
                    u8::from(one_at_start.contains(name))
                ));
            }
        }
    }
    out
}

/// The text of [`compare_nets`] as the report prints it, and the failures.
#[must_use]
pub fn describe_nets(c: &NetsCmp) -> (Vec<String>, Vec<String>) {
    let lines = vec![
        format!(
            "VCD run against FST run, every net of the design as power.report took it, bit for \
             bit: {} of {} nets equal (density, probability, source), {} differ",
            c.fst_vcd_equal,
            c.nets,
            c.fst_vcd_differ.len()
        ),
        format!(
            "VCD run against SAIF run, bit for bit: {} nets annotated in both and equal, {} \
             annotated and 1 at the first dump with the SAIF density one toggle higher exactly \
             (the correction), {} annotated and different in another way; {} nets of another \
             source equal and {} differ (the propagation from the corrected nets); {} nets with \
             another source",
            c.annotated_equal,
            c.annotated_tc_plus1,
            c.annotated_unexplained.len(),
            c.other_equal,
            c.other_differ.len(),
            c.source_differs.len()
        ),
    ];
    let first = |v: &[String]| {
        v.iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n      ")
    };
    let mut bad = Vec::new();
    for (what, v) in [
        ("VCD run and FST run differ on", &c.fst_vcd_differ),
        (
            "VCD run and SAIF run differ beyond the correction on annotated",
            &c.annotated_unexplained,
        ),
        (
            "VCD run and SAIF run have another source on",
            &c.source_differs,
        ),
    ] {
        if !v.is_empty() {
            bad.push(format!(
                "{what} {} nets, first:\n      {}",
                v.len(),
                first(v)
            ));
        }
    }
    (lines, bad)
}

/// The text of the comparison, as the report prints it, and the failures.
#[must_use]
pub fn describe(c: &Comparison, class_names: &[String]) -> (Vec<String>, Vec<String>) {
    let mut lines = Vec::new();
    let mut bad = Vec::new();
    let data: u64 = c.data.iter().sum();
    lines.push(format!(
        "per net, {data} nets counted by their changes: {} have the file values that the two end \
         rules predict from the counts, {} differ (counted by class; the order in which the \
         other simulator evaluates the sequential cells can reach them, and the race-free nets \
         below are gated); {} nets counted by their rising edges: {} differ from the \
         prediction (gated)",
        data - c.unexplained.len() as u64,
        c.unexplained.len(),
        c.clocks,
        c.clock_unexplained.len()
    ));
    let by_class: Vec<String> = c
        .unexplained_by_class
        .iter()
        .map(|(k, n)| format!("{} {n}", class_names.get(*k).map_or("?", String::as_str)))
        .collect();
    lines.push(format!(
        "  nets that differ from the prediction, by class: {}",
        if by_class.is_empty() {
            "none".to_owned()
        } else {
            by_class.join(", ")
        }
    ));
    lines.push(format!(
        "  race-free nets (no flop or latch in the fan-in cone, so the order of the sequential \
         cells cannot reach them): {} of {data}, {} differ from the prediction (gated, none \
         allowed)",
        c.race_free,
        c.race_free_unexplained.len()
    ));
    lines.push(format!(
        "  start/end value of the nets counted by changes (0 or 1): 0/0 {}, 0/1 {}, 1/0 {}, 1/1 {}",
        c.data[0], c.data[1], c.data[2], c.data[3]
    ));
    lines.push(format!(
        "  TC of the file against the changes of the counts: equal on {}, one more on {} among the nets that match (the \
         nets that start at 1: the writer counts the 0 to 1 of the start; predicted {})",
        c.tc_equal,
        c.tc_plus1,
        c.data[2] + c.data[3]
    ));
    lines.push(format!(
        "  T1 of the file against the cycles at 1 of the counts: equal on {}, half a cycle more \
         on {}, half a cycle less on {} (the first half cycle goes to the value at the start, \
         the last to the value at the end, where the counts give a cycle to each sample; \
         predicted {} and {})",
        c.t1_equal, c.t1_half_more, c.t1_half_less, c.data[2], c.data[1]
    ));
    lines.push(format!(
        "  clock network ({} nets): TC is twice the rising edges of the counts and T1 half of \
         them, because the file sees both edges",
        c.clocks
    ));
    lines.push(format!(
        "  largest difference of the density against the counts over all nets counted by their \
         changes (those with at least {FLOOR} changes): {:.3e} relative; of the probability: \
         {:.3e} absolute",
        c.max_rel_density, c.max_abs_prob
    ));
    if !c.missing.is_empty() {
        bad.push(format!(
            "SAIF: {} nets have no activity from the file, first: {}",
            c.missing.len(),
            c.missing
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !c.race_free_unexplained.is_empty() {
        let mut why = String::new();
        for u in c.race_free_unexplained.iter().take(5) {
            let _ = write!(why, "\n      {u}");
        }
        bad.push(format!(
            "SAIF: {} race-free nets differ from the prediction, first:{why}",
            c.race_free_unexplained.len()
        ));
    }
    if !c.clock_unexplained.is_empty() {
        let mut why = String::new();
        for u in c.clock_unexplained.iter().take(5) {
            let _ = write!(why, "\n      {u}");
        }
        bad.push(format!(
            "SAIF: {} clock nets differ from the counts, first:{why}",
            c.clock_unexplained.len()
        ));
    }
    (lines, bad)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timing::power_regs::Driver;
    use crate::timing::power_sim::{Batch, InBit, Role};

    fn net(name: &str) -> NetInfo {
        net_with(name, Driver::None, &[])
    }

    fn net_with(name: &str, driver: Driver, reads: &[usize]) -> NetInfo {
        NetInfo {
            name: name.to_owned(),
            base: name.to_owned(),
            bit: None,
            driver,
            clock: false,
            reads: reads.to_vec(),
            function: None,
            depth: 0,
            driver_pin: None,
        }
    }

    fn plan() -> Plan {
        Plan {
            seed: 0,
            q: 0.1,
            warmup: 3,
            batches: 2,
            batch_cycles: 5,
            reset: 0,
        }
    }

    fn inputs(n: usize) -> Vec<InBit> {
        (0..n)
            .map(|i| InBit {
                port: format!("p{i}"),
                bit: None,
                name: format!("p{i}"),
                role: Role::Random,
            })
            .collect()
    }

    fn spec<'a>(inp: &'a [InBit], p: &'a Plan) -> Spec<'a> {
        Spec {
            top: "top",
            clock: "clk_i",
            inputs: inp,
            data: &[],
            clocks: &[],
            plan: p,
        }
    }

    #[test]
    fn the_testbench_has_the_clock_the_input_vector_and_the_design_as_dut() {
        let (inp, p) = (inputs(3), plan());
        let t = testbench(&spec(&inp, &p));
        assert!(
            t.contains("module sc_vtb (input clk, input [2:0] in);"),
            "{t}"
        );
        assert!(
            t.contains("top dut (.clk_i(clk), .p0(in[0]), .p1(in[1]), .p2(in[2]));"),
            "{t}"
        );
    }

    #[test]
    fn the_main_opens_the_file_at_the_sample_before_the_window_and_closes_it_at_the_last() {
        let (inp, p) = (inputs(3), plan());
        let c = main_cpp(&spec(&inp, &p), 13_000, Trace::Saif).unwrap();
        // Warm-up 3, counted 10: 13 cycles, the loop ends before the last edge, and the file
        // opens at the start of the cycle 2 (the sample before the first counted cycle).
        assert!(c.contains("static const unsigned WARM = 3;"), "{c}");
        assert!(c.contains("static const unsigned TOTAL = 13;"), "{c}");
        assert!(c.contains("static const uint64_t HALF = 6500;"), "{c}");
        assert!(
            c.contains("for (unsigned c = 0; c + 1 < TOTAL; c++)"),
            "{c}"
        );
        assert!(c.contains("if (c + 1 == WARM) {"), "{c}");
        assert!(c.contains("t = 0;"), "{c}");
        assert!(c.contains("top->in = w[0];"), "{c}");
        let wide = main_cpp(&spec(&inputs(70), &p), 13_000, Trace::Saif).unwrap();
        assert!(wide.contains("static const unsigned WORDS = 3;"), "{wide}");
        assert!(
            wide.contains("for (unsigned i = 0; i < WORDS; i++) top->in[i] = w[i];"),
            "{wide}"
        );
        let mid = main_cpp(&spec(&inputs(40), &p), 13_000, Trace::Saif).unwrap();
        assert!(mid.contains("static_cast<uint64_t>(w[1]) << 32"), "{mid}");
    }

    #[test]
    fn a_period_that_is_odd_and_a_plan_without_a_warm_up_are_refused() {
        let (inp, p) = (inputs(1), plan());
        let e = main_cpp(&spec(&inp, &p), 13_001, Trace::Saif).unwrap_err();
        assert!(e.to_string().contains("not an even number"), "{e}");
        let q = Plan { warmup: 0, ..p };
        let e = main_cpp(&spec(&inp, &q), 13_000, Trace::Saif).unwrap_err();
        assert!(e.to_string().contains("needs a warm-up"), "{e}");
    }

    #[test]
    fn the_list_is_read_by_class() {
        let text = "entry\tTOP/sc_vtb/dut/a\tmatched:name\ta\n\
                    entry\tTOP/clk\toutside_scope\t\n\
                    net\ta\tannotated\t0.25\t0.5\t0\t0\t0\n\
                    net\tb\tno_entry\n";
        let l = parse_list(text).unwrap();
        assert_eq!(l.entries["matched:name"].0, 1);
        assert_eq!(l.entries["outside_scope"].1, ["TOP/clk"]);
        assert_eq!(l.nets["annotated"], 1);
        assert_eq!(l.nets["no_entry"], 1);
        assert_eq!(l.annotated["a"], (0.25, 0.5));
        let e = parse_list("what\t1\n").unwrap_err();
        assert!(e.to_string().contains("unknown line"), "{e}");
    }

    /// Four nets and a clock net of a window of 10 cycles of 10 ns, with the values the two
    /// rules give: the file of each net is written by hand from `changes`, `ones`, the first
    /// and the last value.
    fn fixture() -> (Vec<NetInfo>, Counts, Plan) {
        // a: a primary input, b: a flop, c: a tie cell, d: a gate that reads the flop.
        let nets = vec![
            net("a"),
            net_with("b", Driver::Flop, &[]),
            net_with("c", Driver::Tie, &[]),
            net_with("d", Driver::Comb, &[1]),
            net("clk"),
        ];
        let counts = Counts {
            batches: vec![
                Batch {
                    changes: vec![2, 3, 0, 4],
                    ones: vec![3, 1, 5, 2],
                    pulses: vec![5],
                },
                Batch {
                    changes: vec![2, 1, 0, 2],
                    ones: vec![2, 4, 5, 3],
                    pulses: vec![5],
                },
            ],
            first: vec![false, false, true, true],
            last: vec![false, true, true, false],
            ..Counts::default()
        };
        (nets, counts, plan())
    }

    /// The list a writer that follows the rules gives for the fixture: the density per ns is
    /// `TC / 100` (100 ns) and the probability `T1 / 100 ns`, with `T1` in cycles times 10 ns.
    fn list_for(tc: [f64; 5], t1_half: [f64; 5]) -> List {
        let mut l = List::default();
        for (i, n) in ["a", "b", "c", "d", "clk"].iter().enumerate() {
            // 2 p n is t1_half, so p = t1_half / 20.
            l.annotated
                .insert((*n).to_owned(), (tc[i] / 100.0, t1_half[i] / 20.0));
        }
        l
    }

    /// The class names of the fixture: the classes 1 and 2 are `register file` and
    /// `plain flops` of the report.
    fn names() -> Vec<String> {
        ["clock network", "register file", "plain flops", "tie cells"]
            .iter()
            .map(|n| (*n).to_owned())
            .collect()
    }

    /// The comparison of the fixture: the classes of a, b, c, d and the clock are 1, 2, 3, 2, 0.
    fn cmp_of(nets: &[NetInfo], counts: &Counts, plan: &Plan, l: &List) -> Comparison {
        compare(
            nets,
            &[1, 2, 3, 2, 0],
            &race_free(nets),
            &[0, 1, 2, 3],
            &[4],
            counts,
            plan,
            l,
            10_000,
            true,
        )
    }

    #[test]
    fn a_net_is_race_free_when_no_flop_or_latch_is_in_its_cone() {
        let nets = vec![
            net("in"),                                // 0
            net_with("tie", Driver::Tie, &[]),        // 1
            net_with("g1", Driver::Comb, &[0, 1]),    // 2: inputs and a tie
            net_with("f", Driver::Flop, &[2]),        // 3: a flop
            net_with("g2", Driver::Comb, &[2, 3]),    // 4: reads a flop
            net_with("g3", Driver::Comb, &[4]),       // 5: behind a net that reads a flop
            net_with("l", Driver::Other, &[0]),       // 6: a latch or a clock gate
            net_with("g4", Driver::Comb, &[0, 6]),    // 7: reads a latch
            net_with("loop1", Driver::Comb, &[9]),    // 8: a loop
            net_with("loop2", Driver::Comb, &[8, 0]), // 9
            net_with("g5", Driver::Comb, &[2, 2]),    // 10: reads one free net twice
        ];
        assert_eq!(
            race_free(&nets),
            [
                true, true, true, false, false, false, false, false, false, false, true
            ]
        );
    }

    #[test]
    fn the_fan_in_cone_of_a_long_chain_is_walked_without_recursion() {
        let mut nets = vec![net("in")];
        for i in 1..200_000 {
            nets.push(net_with("g", Driver::Comb, &[i - 1]));
        }
        assert!(race_free(&nets).iter().all(|&f| f));
        nets[0] = net_with("f", Driver::Flop, &[]);
        assert!(race_free(&nets).iter().all(|&f| !f));
    }

    #[test]
    fn a_killed_tool_leaves_no_descendant_behind() {
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("pid");
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(format!(
            "sleep 600 & echo $! > {}; wait",
            pid_file.display()
        ));
        let e = run_measured_for(cmd, &dir.path().join("log"), "sh", Duration::from_secs(1))
            .unwrap_err();
        assert!(e.to_string().contains("was killed"), "{e}");
        let grandchild: u32 = std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // Gone, or an unreaped zombie (state Z) that no longer runs.
        let state = std::fs::read_to_string(format!("/proc/{grandchild}/stat"))
            .ok()
            .and_then(|t| {
                t.rsplit_once(')')
                    .and_then(|(_, r)| r.split_whitespace().next().map(str::to_owned))
            });
        assert!(
            state.is_none() || state.as_deref() == Some("Z"),
            "the sleep {grandchild} is still running: {state:?}"
        );
    }

    #[test]
    fn each_net_is_predicted_from_the_counts_and_the_two_values() {
        let (nets, counts, plan) = fixture();
        // changes 4, 4, 0, 6; ones 5, 5, 10, 5; first 0, 0, 1, 1; last 0, 1, 1, 0.
        // TC = changes + first: 4, 4, 1, 7. 2 T1/period = 2 ones + first - last: 10, 9, 20, 11.
        // The clock net: 10 pulses, TC 20, 2 T1/period 10.
        let l = list_for([4.0, 4.0, 1.0, 7.0, 20.0], [10.0, 9.0, 20.0, 11.0, 10.0]);
        let c = cmp_of(&nets, &counts, &plan, &l);
        assert!(c.unexplained.is_empty(), "{:?}", c.unexplained);
        assert!(c.unexplained_by_class.is_empty());
        // The input and the tie cell are race-free, the flop and the gate behind it are not.
        assert_eq!(c.race_free, 2);
        assert_eq!(c.missing, Vec::<String>::new());
        assert_eq!(c.data, [1, 1, 1, 1]);
        assert_eq!((c.tc_equal, c.tc_plus1), (2, 2));
        assert_eq!((c.t1_equal, c.t1_half_more, c.t1_half_less), (2, 1, 1));
        assert_eq!(c.clocks, 1);
        let (lines, bad) = describe(&c, &names());
        assert!(bad.is_empty(), "{bad:?}");
        assert!(
            lines
                .iter()
                .any(|l| l.contains("race-free nets") && l.contains(": 2 of 4, 0 differ")),
            "{lines:?}"
        );
        assert!(lines[0].contains("4 nets counted by their changes: 4 have the file values"));
        assert!(lines[0].contains("1 nets counted by their rising edges: 0 differ"));
    }

    #[test]
    fn a_net_off_by_one_in_tc_or_in_t1_and_a_missing_net_fail_with_the_values() {
        let (nets, counts, plan) = fixture();
        // Net a one transition too many, net b a half cycle too much at 1; net d missing.
        let mut l = list_for([5.0, 4.0, 1.0, 7.0, 20.0], [10.0, 10.0, 20.0, 11.0, 10.0]);
        l.annotated.remove("d");
        let c = cmp_of(&nets, &counts, &plan, &l);
        assert_eq!(c.missing, ["d"]);
        // Net a (class 1, race-free) and net b (class 2, a flop).
        assert_eq!(c.unexplained_by_class, BTreeMap::from([(1, 1), (2, 1)]));
        assert_eq!(c.race_free_unexplained.len(), 1);
        assert_eq!(c.unexplained.len(), 2, "{:?}", c.unexplained);
        assert!(
            c.unexplained[0].contains("a: TC 5 (predicted 4)"),
            "{:?}",
            c.unexplained
        );
        assert!(c.unexplained[1].contains("b: TC 4 (predicted 4), 2 T1/period 10 (predicted 9)"));
        let (lines, bad) = describe(&c, &names());
        assert!(
            bad[0].contains("1 nets have no activity from the file, first: d"),
            "{bad:?}"
        );
        // A race-free net off its prediction is a failure with its values; the flop that is off
        // its prediction (the race can reach it) is counted by class only.
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert!(
            bad[1].contains("1 race-free nets differ from the prediction, first:")
                && bad[1].contains("a: TC 5 (predicted 4)"),
            "{bad:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.contains("by class: register file 1, plain flops 1")),
            "{lines:?}"
        );
    }

    #[test]
    fn a_clock_net_counted_once_per_cycle_is_not_the_rule() {
        let (nets, counts, plan) = fixture();
        // The clock net with TC 10 (the rising edges only) instead of 20.
        let l = list_for([4.0, 4.0, 1.0, 7.0, 10.0], [10.0, 9.0, 20.0, 11.0, 10.0]);
        let c = cmp_of(&nets, &counts, &plan, &l);
        assert_eq!(c.unexplained.len(), 0);
        assert_eq!(c.clock_unexplained.len(), 1);
        assert!(
            c.clock_unexplained[0].contains("clk: TC 10 (predicted 20)"),
            "{:?}",
            c.clock_unexplained
        );
        let (_, bad) = describe(&c, &names());
        assert!(
            bad[0].contains("1 clock nets differ from the counts"),
            "{bad:?}"
        );
    }

    /// Both simulators on one small netlist: the counts of `iverilog`, the file of Verilator
    /// read back with the reader (`sc_saif`), and the comparison of the two.
    #[allow(
        clippy::too_many_lines,
        reason = "one run of both simulators and its checks"
    )]
    fn both(
        netlist: &str,
        cells: &[&str],
        inputs: &[InBit],
        data: &[&str],
        clocks: &[&str],
        plan: &Plan,
        rows: &[Vec<bool>],
    ) -> (Counts, Comparison, HashMap<String, (f64, f64, f64)>) {
        let var = |v: &str| {
            std::env::var_os(v).unwrap_or_else(|| panic!("{v} is not set (nix develop .#ref)"))
        };
        let (iverilog, verilator, models) = (
            PathBuf::from(var("SC_IVERILOG")),
            PathBuf::from(var("SC_VERILATOR")),
            PathBuf::from(var("SC_SKY130_MODELS")),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.v");
        std::fs::write(&path, netlist).unwrap();
        let masters: Vec<String> = cells
            .iter()
            .map(|m| format!("sky130_fd_sc_hd__{m}"))
            .collect();
        let (files, include) =
            crate::timing::power_sim::model_files(&models, &masters, &dir.path().join("models"))
                .unwrap();
        // By the convention of these netlists a net named `q...` is the output of a flop, and
        // every other net is a primary input or a gate of the inputs.
        let nets: Vec<NetInfo> = data
            .iter()
            .chain(clocks)
            .map(|n| {
                net_with(
                    n,
                    if n.starts_with('q') {
                        Driver::Flop
                    } else {
                        Driver::None
                    },
                    &[],
                )
            })
            .collect();
        let d: Vec<&NetInfo> = nets[..data.len()].iter().collect();
        let c: Vec<&NetInfo> = nets[data.len()..].iter().collect();
        let sp = Spec {
            top: "top",
            clock: "clk_i",
            inputs,
            data: &d,
            clocks: &c,
            plan,
        };
        let (counts, _) = crate::timing::power_sim::run(
            &dir.path().join("iv"),
            &iverilog,
            &path,
            &files,
            &include,
            &sp,
            rows,
        )
        .unwrap();
        let (saif, _) = run(
            &dir.path().join("vl"),
            &verilator,
            &path,
            &files,
            &include,
            &sp,
            rows,
            10_000,
            2,
            Trace::Saif,
        )
        .unwrap();
        let bytes = std::fs::read(&saif).unwrap();
        let (file, notes) = sc_saif::read(&bytes, "sim.saif").unwrap();
        // The two forms the annex does not have, which the reader accepts with a note: the time
        // scale `1ps` without a space, and a header without DESIGN, DATE, VENDOR and VERSION.
        let codes: Vec<&str> = notes.iter().map(|n| n.code().as_str()).collect();
        assert_eq!(codes, ["SAF0122", "SAF0119"], "{notes:?}");
        let duration_ps = f64::from(plan.counted()) * 10_000.0;
        assert_eq!(file.header.duration, Some(duration_ps));
        let mut list = List::default();
        let mut raw = HashMap::new();
        file.walk_entries(|e| {
            if e.scope != SCOPE || e.kind != sc_saif::EntryKind::Net {
                return;
            }
            let a = &e.instance.nets[e.index].activity;
            let (t0, t1, tc) = (a.t0().unwrap(), a.t1().unwrap(), a.tc().unwrap());
            assert_eq!(t0 + t1, duration_ps, "{}", e.local);
            list.annotated.insert(
                e.local.to_owned(),
                (tc / (duration_ps / 1000.0), t1 / (t0 + t1)),
            );
            raw.insert(e.local.to_owned(), (tc, t1, t0));
        });
        let idx: Vec<usize> = (0..data.len()).collect();
        let cidx: Vec<usize> = (data.len()..nets.len()).collect();
        let cmp = compare(
            &nets,
            &vec![0; nets.len()],
            &race_free(&nets),
            &idx,
            &cidx,
            &counts,
            plan,
            &list,
            10_000,
            true,
        );
        (counts, cmp, raw)
    }

    /// The flag `-Wno-PINMISSING` lets Verilator accept a gate with a missing input pin, which
    /// reads 0 there. The counts path of the same command reads `z` and refuses the run.
    #[test]
    #[ignore = "needs iverilog and the cell models of `nix develop .#ref`"]
    fn a_missing_input_pin_is_refused_by_the_counts_path() {
        let var = |v: &str| {
            std::env::var_os(v).unwrap_or_else(|| panic!("{v} is not set (nix develop .#ref)"))
        };
        let (iverilog, models) = (
            PathBuf::from(var("SC_IVERILOG")),
            PathBuf::from(var("SC_SKY130_MODELS")),
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("n.v");
        std::fs::write(
            &path,
            "module top (clk_i, p0, y);\n input clk_i; input p0; output y;\n \
             sky130_fd_sc_hd__and2_1 g1 (.A(p0), .X(y));\nendmodule\n",
        )
        .unwrap();
        let masters = vec!["sky130_fd_sc_hd__and2_1".to_owned()];
        let (files, include) =
            crate::timing::power_sim::model_files(&models, &masters, &dir.path().join("models"))
                .unwrap();
        let inputs = inputs(1);
        let p = plan();
        let nets = [net("p0"), net("y"), net("clk_i")];
        let data: Vec<&NetInfo> = nets[..2].iter().collect();
        let clocks: Vec<&NetInfo> = nets[2..].iter().collect();
        let sp = Spec {
            top: "top",
            clock: "clk_i",
            inputs: &inputs,
            data: &data,
            clocks: &clocks,
            plan: &p,
        };
        let rows: Vec<Vec<bool>> = (0..=p.total()).map(|c| vec![c % 2 == 0]).collect();
        let e = crate::timing::power_sim::run(
            &dir.path().join("iv"),
            &iverilog,
            &path,
            &files,
            &include,
            &sp,
            &rows,
        )
        .unwrap_err();
        let msg = format!("{e:#}");
        assert!(
            msg.contains("a value that is not 0 or 1 in `A0 1x`"),
            "the counts path did not refuse a missing input pin: {msg}"
        );
    }

    /// A NAND, an inverter and a flop, nine rows chosen by hand (the netlist and the rows of
    /// the counter test of `power_sim`): the file has the values that the counts and the two
    /// rules give, net by net.
    #[test]
    #[ignore = "needs iverilog, Verilator and the cell models of `nix develop .#ref`"]
    fn the_file_of_verilator_has_the_counts_of_three_gates_with_the_two_end_rules() {
        let inputs = vec![
            InBit {
                port: "a".into(),
                bit: None,
                name: "a".into(),
                role: Role::Random,
            },
            InBit {
                port: "b".into(),
                bit: None,
                name: "b".into(),
                role: Role::Random,
            },
        ];
        let p = Plan {
            seed: 0,
            q: 0.0,
            warmup: 2,
            batches: 2,
            batch_cycles: 3,
            reset: 0,
        };
        let ab = [
            (0, 0),
            (1, 1),
            (1, 1),
            (0, 1),
            (1, 1),
            (1, 0),
            (1, 0),
            (1, 1),
            (0, 0),
        ];
        let rows: Vec<Vec<bool>> = ab.iter().map(|&(a, b)| vec![a == 1, b == 1]).collect();
        let (counts, cmp, raw) = both(
            "module top (clk_i, a, b, y, q);\n input clk_i; input a; input b; output y; \
             output q;\n wire n1;\n sky130_fd_sc_hd__nand2_1 g1 (.A(a), .B(b), .Y(n1));\n \
             sky130_fd_sc_hd__inv_1 g2 (.A(n1), .Y(y));\n \
             sky130_fd_sc_hd__dfxtp_1 f1 (.D(y), .CLK(clk_i), .Q(q));\nendmodule\n",
            &["dfxtp_1", "inv_1", "nand2_1"],
            &inputs,
            &["a", "b", "n1", "y", "q"],
            &["clk_i"],
            &p,
            &rows,
        );
        assert!(cmp.unexplained.is_empty(), "{:?}", cmp.unexplained);
        assert!(cmp.missing.is_empty(), "{:?}", cmp.missing);
        // By hand, from the counts of the counter test (changes [2, 2, 4, 4, 4] over the two
        // batches, the first sample [1, 1, 0, 1, 0]): TC is the changes plus 1 for a net that
        // starts at 1.
        assert_eq!(counts.first, [true, true, false, true, false]);
        for (net, tc) in [("a", 3.0), ("b", 3.0), ("n1", 4.0), ("y", 5.0), ("q", 4.0)] {
            assert_eq!(raw[net].0, tc, "{net}");
        }
        // The clock: 6 rising edges, so 12 changes, high for 6 half cycles of 5000 ps.
        assert_eq!(raw["clk_i"].0, 12.0);
        assert_eq!(raw["clk_i"].1, 30_000.0);
        assert_eq!(cmp.data, [2, 0, 0, 3]);
        assert_eq!((cmp.tc_equal, cmp.tc_plus1), (2, 3));
    }

    /// A shift register whose capture flop has a clock that passes two more cells: Verilator,
    /// which has no delay on the outputs, gives the file that the counts give with the unit delay
    /// of the models (the second output lags the first by one cycle), so no net is unexplained.
    #[test]
    #[ignore = "needs iverilog, Verilator and the cell models of `nix develop .#ref`"]
    fn a_capture_flop_with_a_late_clock_gives_the_same_file_as_the_delayed_counts() {
        let inputs = vec![InBit {
            port: "a".into(),
            bit: None,
            name: "a".into(),
            role: Role::Random,
        }];
        let p = Plan {
            seed: 0,
            q: 0.0,
            warmup: 2,
            batches: 2,
            batch_cycles: 4,
            reset: 0,
        };
        let rows: Vec<Vec<bool>> = (0..=10).map(|c| vec![c == 4]).collect();
        let (_, cmp, raw) = both(
            "module top (clk_i, a, q1, q2);\n input clk_i; input a; output q1; output q2;\n \
             wire c1, c2;\n \
             sky130_fd_sc_hd__clkbuf_16 b1 (.A(clk_i), .X(c1));\n \
             sky130_fd_sc_hd__clkbuf_16 b2 (.A(c1), .X(c2));\n \
             sky130_fd_sc_hd__dfxtp_1 f1 (.D(a), .CLK(clk_i), .Q(q1));\n \
             sky130_fd_sc_hd__dfxtp_1 f2 (.D(q1), .CLK(c2), .Q(q2));\nendmodule\n",
            &["clkbuf_16", "dfxtp_1"],
            &inputs,
            &["a", "q1", "q2"],
            &["clk_i", "c2"],
            &p,
            &rows,
        );
        assert!(cmp.unexplained.is_empty(), "{:?}", cmp.unexplained);
        // One pulse of q1 and one of q2, each a high time of one cycle and two changes.
        assert_eq!((raw["q1"].0, raw["q2"].0), (2.0, 2.0));
        assert_eq!((raw["q1"].1, raw["q2"].1), (10_000.0, 10_000.0));
    }

    /// Launch flop on the clock, capture flop on a clock that passes a clock gate and a buffer
    /// (the structure of the clock tree of the reference netlist), random data and enable.
    #[test]
    #[ignore = "needs iverilog, Verilator and the cell models of `nix develop .#ref`"]
    fn a_capture_flop_behind_a_clock_gate_sees_the_value_from_before_the_edge() {
        let inputs = vec![
            InBit {
                port: "a".into(),
                bit: None,
                name: "a".into(),
                role: Role::Random,
            },
            InBit {
                port: "en".into(),
                bit: None,
                name: "en".into(),
                role: Role::Random,
            },
        ];
        let p = Plan {
            seed: 7,
            q: 0.5,
            warmup: 4,
            batches: 2,
            batch_cycles: 200,
            reset: 0,
        };
        let rows = crate::timing::power_sim::stimulus(&inputs, &p);
        let (_, cmp, _) = both(
            "module top (clk_i, a, en, q1, q2);\n input clk_i; input a; input en; output q1; \
             output q2;\n wire gclk, leaf;\n \
             sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk_i), .GATE(en), .GCLK(gclk));\n \
             sky130_fd_sc_hd__clkbuf_4 b1 (.A(gclk), .X(leaf));\n \
             sky130_fd_sc_hd__dfxtp_1 f1 (.D(a), .CLK(clk_i), .Q(q1));\n \
             sky130_fd_sc_hd__dfxtp_1 f2 (.D(q1), .CLK(leaf), .Q(q2));\nendmodule\n",
            &["dlclkp_1", "clkbuf_4", "dfxtp_1"],
            &inputs,
            &["a", "en", "q1", "q2"],
            &["clk_i", "gclk", "leaf"],
            &p,
            &rows,
        );
        assert!(cmp.unexplained.is_empty(), "{:?}", cmp.unexplained);
    }

    /// A shift register of three flops on one clock, declared in the order capture first and
    /// launch last (Verilator and the counts differ) and in the other order (they agree).
    #[test]
    #[ignore = "needs iverilog, Verilator and the cell models of `nix develop .#ref`"]
    fn a_shift_register_on_one_clock_depends_on_the_declaration_order_of_its_flops() {
        let inputs = vec![InBit {
            port: "a".into(),
            bit: None,
            name: "a".into(),
            role: Role::Random,
        }];
        let p = Plan {
            seed: 7,
            q: 0.5,
            warmup: 4,
            batches: 2,
            batch_cycles: 200,
            reset: 0,
        };
        let rows = crate::timing::power_sim::stimulus(&inputs, &p);
        for order in [[3, 2, 1], [1, 2, 3]] {
            let mut body = String::new();
            for i in order {
                let d = if i == 1 {
                    "a".to_owned()
                } else {
                    format!("q{}", i - 1)
                };
                let _ = writeln!(
                    body,
                    " sky130_fd_sc_hd__dfxtp_1 f{i} (.D({d}), .CLK(clk_i), .Q(q{i}));"
                );
            }
            let (_, cmp, _) = both(
                &format!(
                    "module top (clk_i, a, q1, q2, q3);\n input clk_i; input a; output q1; \
                     output q2; output q3;\n{body}endmodule\n"
                ),
                &["dfxtp_1"],
                &inputs,
                &["a", "q1", "q2", "q3"],
                &["clk_i"],
                &p,
                &rows,
            );
            if order == [1, 2, 3] {
                assert!(
                    cmp.unexplained.is_empty(),
                    "{order:?}: {:?}",
                    cmp.unexplained
                );
            } else {
                // Verilator evaluates the tables of the sequential primitives with blocking
                // assignments and ignores the delay of the instance (`UNIT_DELAY`): the order
                // of the evaluation depends on the declaration order of the cells, and in this
                // order the capture flop takes the new value of the launch flop. The input `a`
                // has no flop in its cone, so no order reaches it.
                assert_eq!(cmp.race_free, 1, "{order:?}");
                assert!(cmp.race_free_unexplained.is_empty(), "{order:?}");
                assert_eq!(
                    cmp.unexplained_by_class,
                    BTreeMap::from([(0, 2)]),
                    "{order:?}"
                );
                assert_eq!(cmp.unexplained.len(), 2, "{order:?}: {:?}", cmp.unexplained);
                assert!(
                    cmp.unexplained[0].starts_with("q2: "),
                    "{:?}",
                    cmp.unexplained
                );
                assert!(
                    cmp.unexplained[1].starts_with("q3: "),
                    "{:?}",
                    cmp.unexplained
                );
            }
        }
    }

    #[test]
    fn entries_with_no_net_are_the_right_sides_of_assigns_and_the_rest_fails() {
        let netlist = "module top (a, o);\n assign o[1] = net7;\n  assign o[0] = net8 ;\n wire x;\nendmodule\n";
        assert_eq!(
            assigned_nets(netlist),
            ["net7", "net8"].iter().map(|s| (*s).to_owned()).collect()
        );
        let l = List {
            no_net: vec!["net7".into(), "net9".into()],
            no_entry: vec!["VDD".into(), "x".into()],
            ..List::default()
        };
        let names: std::collections::HashSet<&str> = ["x"].into_iter().collect();
        let (lines, bad) = explain_unmatched(&l, &names, netlist);
        assert!(
            lines[0].contains("entries with no net (`no_net`): 2"),
            "{lines:?}"
        );
        assert!(lines[0].contains("1 are not"), "{lines:?}");
        assert!(
            bad[0].contains("1 entries with no net are no right side of an assign, first: net9")
        );
        assert!(
            lines[1].contains("no net in the netlist file: 1 (VDD)")
                && lines[1]
                    .contains("(class `supply`, a supply pin of a cell and no signal pin): 0"),
            "{lines:?}"
        );
    }

    fn nets(rows: &[(&str, f64, f64, &str)]) -> Nets {
        let mut n = Nets::default();
        for (name, d, p, src) in rows {
            n.acts.insert((*name).to_owned(), (*d, *p));
            n.source.insert((*name).to_owned(), (*src).to_owned());
        }
        n
    }

    /// A window of 1000 ns: 1000000 ps.
    const TICKS: u64 = 1_000_000;

    fn one(names: &[&str]) -> std::collections::HashSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn the_nets_of_the_three_runs_are_equal_except_for_the_toggle_of_a_net_that_starts_at_1() {
        // `a` has 4 toggles in 1000 ns (0.004); `b` starts at 1 and has 6 in the VCD (0.006) and
        // 7 in the SAIF file (0.007); `c` is propagated and the same.
        let saif = nets(&[
            ("a", 0.004, 0.4, "annotated"),
            ("b", 0.007, 1.0, "annotated"),
            ("c", 0.5, 0.25, "propagated"),
        ]);
        let vcd = nets(&[
            ("a", 0.004, 0.4, "annotated"),
            ("b", 0.006, 1.0, "annotated"),
            ("c", 0.5, 0.25, "propagated"),
        ]);
        let c = compare_nets(&saif, &vcd, &vcd, &one(&["b"]), TICKS);
        assert_eq!(
            (
                c.nets,
                c.fst_vcd_equal,
                c.annotated_equal,
                c.annotated_tc_plus1,
                c.other_equal
            ),
            (3, 3, 1, 1, 1)
        );
        assert!(c.annotated_unexplained.is_empty() && c.other_differ.is_empty());
        let (_, bad) = describe_nets(&c);
        assert!(bad.is_empty(), "{bad:?}");
    }

    #[test]
    fn a_difference_beyond_the_correction_fails_with_the_net_and_the_values() {
        let saif = nets(&[
            ("a", 0.004, 0.4, "annotated"),
            ("b", 0.007, 1.0, "annotated"),
            ("d", 0.5, 0.25, "propagated"),
            ("e", 0.1, 0.5, "annotated"),
        ]);
        // `a` is one toggle off though it does not start at 1, `b` is two toggles off, `d`
        // (propagated) differs, `e` is propagated in the VCD run.
        let vcd = nets(&[
            ("a", 0.003, 0.4, "annotated"),
            ("b", 0.005, 1.0, "annotated"),
            ("d", 0.6, 0.25, "propagated"),
            ("e", 0.1, 0.5, "propagated"),
        ]);
        let c = compare_nets(&saif, &vcd, &vcd, &one(&["b"]), TICKS);
        assert_eq!(c.annotated_equal + c.annotated_tc_plus1, 0);
        assert_eq!(c.annotated_unexplained.len(), 2);
        assert!(
            c.annotated_unexplained[0].starts_with("a: SAIF (0.004, 0.4), VCD (0.003, 0.4) (the net is 0 at the first dump; one more toggle gives density 0.004)"),
            "{:?}",
            c.annotated_unexplained
        );
        assert!(
            c.annotated_unexplained[1].starts_with(
                "b: SAIF (0.007, 1.0), VCD (0.005, 1.0) (the net is 1 at the first dump"
            )
        );
        assert_eq!(c.other_differ.len(), 1);
        assert_eq!(c.source_differs, ["e: SAIF annotated, VCD propagated"]);
        let (_, bad) = describe_nets(&c);
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert!(bad[0].starts_with(
            "VCD run and SAIF run differ beyond the correction on annotated 2 nets, first:"
        ));
        assert!(bad[1].starts_with("VCD run and SAIF run have another source on 1 nets"));
        // A probability that differs on a net that starts at 1 is not the correction.
        let saif = nets(&[("b", 0.007, 0.9, "annotated")]);
        let vcd = nets(&[("b", 0.006, 1.0, "annotated")]);
        let c = compare_nets(&saif, &vcd, &vcd, &one(&["b"]), TICKS);
        assert_eq!(c.annotated_tc_plus1, 0);
        assert_eq!(c.annotated_unexplained.len(), 1);
    }

    #[test]
    fn the_vcd_and_the_fst_run_must_agree_bit_for_bit() {
        let saif = nets(&[("a", 0.004, 0.4, "annotated"), ("b", 0.0, 0.0, "default")]);
        let vcd = saif_copy(&saif);
        // One ulp of the density, and another source, and a net the FST run lacks.
        let mut fst = saif_copy(&saif);
        fst.acts
            .insert("a".into(), (f64::from_bits(0.004_f64.to_bits() + 1), 0.4));
        let c = compare_nets(&saif, &vcd, &fst, &one(&[]), TICKS);
        assert_eq!(c.fst_vcd_equal, 1);
        assert_eq!(c.fst_vcd_differ.len(), 1);
        assert!(c.fst_vcd_differ[0].starts_with("a: VCD (0.004, 0.4) (annotated), FST (0.004"));
        let mut fst = saif_copy(&saif);
        fst.source.insert("b".into(), "propagated".into());
        let c = compare_nets(&saif, &vcd, &fst, &one(&[]), TICKS);
        assert_eq!(c.fst_vcd_differ.len(), 1);
        let mut fst = saif_copy(&saif);
        fst.acts.remove("b");
        let c = compare_nets(&saif, &vcd, &fst, &one(&[]), TICKS);
        assert_eq!(
            c.fst_vcd_differ,
            ["b: no activity in the VCD run or the FST run"]
        );
    }

    fn saif_copy(n: &Nets) -> Nets {
        Nets {
            acts: n.acts.clone(),
            source: n.source.clone(),
        }
    }
}
