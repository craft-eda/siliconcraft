//! The random-input simulation of the reference netlist (`bench timing-correlate --power
//! --simulate`): the reference for the activity that `sc-power` propagates.
//!
//! The propagation assumes independent inputs, each with a given change rate and duty. This
//! module draws inputs by exactly that assumption and simulates the netlist, so that the
//! difference to the propagated activity is the error of the method alone (reconvergence, the
//! loops of the registers, the register rule), not of a workload.
//!
//! - **Simulator.** `iverilog` with the functional Verilog models of the cells, zero delay but
//!   for one time unit at the output of each sequential primitive (`-DUNIT_DELAY=#1`). The
//!   outputs of the flops then change one unit after the clock edge, so what a flop captures
//!   does not depend on the order in which the simulator runs the events of the clock paths.
//!   The testbench is generated here from the netlist, from nothing else.
//! - **Stimulus.** Every input bit is a two-state Markov chain that flips with the probability
//!   `q` at each active edge, so its duty is 0.5 and its change rate `q` per cycle. The bits
//!   come from a fixed `splitmix64` stream. The values of all bits of all cycles are written
//!   to a file that the testbench reads, so the stimulus is code of this module and is tested
//!   here. A held input (the test enable, the reset after its first cycles) is a constant row
//!   entry.
//! - **Counting.** The clock has a period of 10 time units. The inputs change at the active
//!   edge (after the registers have taken their data). Once per cycle, just before the active
//!   edge, the testbench compares the value of each net with the value of the previous sample
//!   and counts the change, and counts the cycles at 1. This is the measure of a cycle-based
//!   zero-delay replay: a net that glitches within a cycle and comes back counts nothing. The
//!   work is proportional to the changes: an always block per net lists the net when it
//!   changes, and the sample visits the listed nets only. A net that is not 0 or 1 at a sample
//!   (or at the end of a batch) is counted, and a run with such a value fails.
//! - **Clock nets.** The nets of the clock network (found from the structure: the clock port
//!   and what its buffers and clock gates drive) are low at the sample, so they are counted by
//!   their rising edges instead. One pulse per cycle is a density of two toggles per cycle and
//!   a probability of one half.
//! - **Batches.** The counted cycles come in batches and the counts of each batch are written
//!   separately, so that the interval of a class mean comes from the batch means (Student's
//!   `t`), which holds for correlated cycles, where a binomial interval of the cycles does
//!   not.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use super::power_regs::{NetInfo, PortInfo};

/// The seed of the stimulus.
pub const SEED: u64 = 20_261_119;

/// The cycles of the first reset, inside the warm-up.
pub const RESET_CYCLES: u32 = 4;

/// Time units of a clock period in the testbench; the sample is at 4, the rising edge at 5.
const PERIOD: u32 = 10;

/// The delay of a sequential primitive of the models: the output changes one time unit after
/// its clock, so the captures of one edge all see the values from before the edge.
pub const UNIT_DELAY_DEFINE: &str = "-DUNIT_DELAY=#1";

/// The wall time limit of the compile and of the simulation, each.
pub const TOOL_LIMIT: Duration = Duration::from_mins(30);

/// What one run simulates.
#[derive(Debug, Clone, Copy)]
pub struct Plan {
    pub seed: u64,
    /// The probability that an input bit changes at an active edge.
    pub q: f64,
    /// Cycles run before counting starts.
    pub warmup: u32,
    /// Batches of counted cycles.
    pub batches: u32,
    /// Counted cycles per batch.
    pub batch_cycles: u32,
    /// Cycles at the start in which the reset input is active.
    pub reset: u32,
}

impl Plan {
    /// The counted cycles.
    #[must_use]
    pub fn counted(&self) -> u32 {
        self.batches * self.batch_cycles
    }

    /// The cycles simulated.
    #[must_use]
    pub fn total(&self) -> u32 {
        self.warmup + self.counted()
    }
}

/// What an input bit does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A Markov chain.
    Random,
    /// Low in the first cycles of the reset, high after.
    ResetLow,
    /// Constant.
    Held(bool),
}

/// One input bit of the top module (the clock is not one).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InBit {
    pub port: String,
    pub bit: Option<i32>,
    /// The net name as `power.report` writes it.
    pub name: String,
    pub role: Role,
}

/// The input bits of `ports` in declaration order (a vector from its first declared bit to its
/// last), without the clock, with the role of each: `reset` is [`Role::ResetLow`], the names in
/// `held` take their constant.
///
/// # Errors
/// A held or reset name that is no input bit.
pub fn input_bits(
    ports: &[PortInfo],
    clock: &str,
    reset: &str,
    held: &[(&str, bool)],
) -> Result<Vec<InBit>> {
    let mut out = Vec::new();
    for p in ports.iter().filter(|p| p.input && p.name != clock) {
        let bits: Vec<Option<i32>> = match p.range {
            None => vec![None],
            Some((msb, lsb)) if msb >= lsb => (lsb..=msb).rev().map(Some).collect(),
            Some((msb, lsb)) => (msb..=lsb).map(Some).collect(),
        };
        for bit in bits {
            let name = bit.map_or_else(|| p.name.clone(), |b| format!("{}[{b}]", p.name));
            let role = if name == reset {
                Role::ResetLow
            } else if let Some(&(_, v)) = held.iter().find(|h| h.0 == name) {
                Role::Held(v)
            } else {
                Role::Random
            };
            out.push(InBit {
                port: p.name.clone(),
                bit,
                name,
                role,
            });
        }
    }
    for n in held.iter().map(|h| h.0).chain([reset]) {
        if !out.iter().any(|b| b.name == n) {
            bail!("the input `{n}` held or reset in the simulation is no input bit of the netlist");
        }
    }
    Ok(out)
}

/// A uniform number in `[0, 1)` for step `step` of stream `stream`.
fn unit(seed: u64, stream: u64, step: u64) -> f64 {
    let h =
        crate::bench::splitmix64(seed ^ stream.wrapping_mul(0xD6E8_FEB8_6659_FD93) ^ (step << 24));
    #[allow(clippy::cast_precision_loss, reason = "53 bits fit a double")]
    let u = (h >> 11) as f64 / (1_u64 << 53) as f64;
    u
}

/// The values of the input bits for each cycle: `plan.total() + 1` rows (the extra row is
/// loaded at the last edge). Row `c` holds the inputs of cycle `c`: the bit of a [`Role::Random`]
/// input starts at a random value and flips at each step with the probability `plan.q`.
#[must_use]
pub fn stimulus(bits: &[InBit], plan: &Plan) -> Vec<Vec<bool>> {
    let rows = u64::from(plan.total()) + 1;
    let mut state: Vec<bool> = bits
        .iter()
        .enumerate()
        .map(|(i, b)| match b.role {
            Role::Random => unit(plan.seed, i as u64, 0) < 0.5,
            Role::ResetLow => false,
            Role::Held(v) => v,
        })
        .collect();
    let mut out = Vec::with_capacity(usize::try_from(rows).unwrap_or(0));
    out.push(state.clone());
    for c in 1..rows {
        for (i, b) in bits.iter().enumerate() {
            match b.role {
                Role::Random => {
                    if unit(plan.seed, i as u64, c) < plan.q {
                        state[i] = !state[i];
                    }
                }
                Role::ResetLow => state[i] = c >= u64::from(plan.reset),
                Role::Held(_) => {}
            }
        }
        out.push(state.clone());
    }
    out
}

/// A row as hexadecimal text, the first bit being the lowest bit of the number.
#[must_use]
pub fn hex_row(row: &[bool]) -> String {
    let nibbles = row.len().div_ceil(4).max(1);
    let mut s = String::with_capacity(nibbles);
    for n in (0..nibbles).rev() {
        let mut v = 0_u32;
        for k in 0..4 {
            if row.get(n * 4 + k).copied().unwrap_or(false) {
                v |= 1 << k;
            }
        }
        s.push(char::from_digit(v, 16).unwrap_or('0'));
    }
    s
}

/// The words of the reserved names of IEEE 1364-2005, which a plain identifier may not be.
const KEYWORDS: &[&str] = &[
    "always",
    "and",
    "assign",
    "automatic",
    "begin",
    "buf",
    "bufif0",
    "bufif1",
    "case",
    "casex",
    "casez",
    "cell",
    "cmos",
    "config",
    "deassign",
    "default",
    "defparam",
    "design",
    "disable",
    "edge",
    "else",
    "end",
    "endcase",
    "endconfig",
    "endfunction",
    "endgenerate",
    "endmodule",
    "endprimitive",
    "endspecify",
    "endtable",
    "endtask",
    "event",
    "for",
    "force",
    "forever",
    "fork",
    "function",
    "generate",
    "genvar",
    "highz0",
    "highz1",
    "if",
    "ifnone",
    "incdir",
    "include",
    "initial",
    "inout",
    "input",
    "instance",
    "integer",
    "join",
    "large",
    "liblist",
    "library",
    "localparam",
    "macromodule",
    "medium",
    "module",
    "nand",
    "negedge",
    "nmos",
    "nor",
    "noshowcancelled",
    "not",
    "notif0",
    "notif1",
    "or",
    "output",
    "parameter",
    "pmos",
    "posedge",
    "primitive",
    "pull0",
    "pull1",
    "pulldown",
    "pullup",
    "pulsestyle_ondetect",
    "pulsestyle_onevent",
    "rcmos",
    "real",
    "realtime",
    "reg",
    "release",
    "repeat",
    "rnmos",
    "rpmos",
    "rtran",
    "rtranif0",
    "rtranif1",
    "scalared",
    "showcancelled",
    "signed",
    "small",
    "specify",
    "specparam",
    "strong0",
    "strong1",
    "supply0",
    "supply1",
    "table",
    "task",
    "time",
    "tran",
    "tranif0",
    "tranif1",
    "tri",
    "tri0",
    "tri1",
    "triand",
    "trior",
    "trireg",
    "unsigned",
    "use",
    "uwire",
    "vectored",
    "wait",
    "wand",
    "weak0",
    "weak1",
    "while",
    "wire",
    "wor",
    "xnor",
    "xor",
];

/// Whether `name` is a plain Verilog identifier (not a reserved word).
fn is_plain(name: &str) -> bool {
    let mut c = name.chars();
    c.next()
        .is_some_and(|f| f.is_ascii_alphabetic() || f == '_')
        && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '$')
        && KEYWORDS.binary_search(&name).is_err()
}

/// The reference to a net or port in Verilog: the name, or an escaped identifier (a backslash,
/// the name and a space) when it is not a plain identifier, then `[bit]` for a bus bit. The
/// space ends the escaped identifier, and a bit select after it still selects.
#[must_use]
pub fn reference(base: &str, bit: Option<i32>) -> String {
    let id = if is_plain(base) {
        base.to_owned()
    } else {
        format!("\\{base} ")
    };
    match bit {
        Some(b) => format!("{id}[{b}]"),
        None => id,
    }
}

/// What the testbench needs of the netlist.
#[derive(Debug)]
pub struct Spec<'a> {
    pub top: &'a str,
    pub clock: &'a str,
    pub inputs: &'a [InBit],
    /// The nets counted by their changes (every net but the clock network), in the order of
    /// the counts.
    pub data: &'a [&'a NetInfo],
    /// The nets counted by their rising edges, in the order of the counts.
    pub clocks: &'a [&'a NetInfo],
    pub plan: &'a Plan,
}

/// The files of a run, relative to its folder.
pub const STIM_FILE: &str = "stim.hex";
/// The counts file.
pub const COUNTS_FILE: &str = "counts.txt";

/// The instance of the design under test in a testbench, named `dut`: the clock on `clk` and the
/// input bits on the vector `in` (a scalar by its bit of `in`, a vector as a concatenation from
/// its first declared bit).
#[must_use]
pub fn dut_instance(s: &Spec<'_>) -> String {
    let mut conns: Vec<String> = vec![format!(".{}(clk)", reference(s.clock, None))];
    let mut i = 0;
    while i < s.inputs.len() {
        let port = &s.inputs[i].port;
        let n = s.inputs[i..].iter().take_while(|b| &b.port == port).count();
        if s.inputs[i].bit.is_none() {
            conns.push(format!(".{}(in[{i}])", reference(port, None)));
        } else {
            let parts: Vec<String> = (i..i + n).map(|k| format!("in[{k}]")).collect();
            conns.push(format!(
                ".{}({{{}}})",
                reference(port, None),
                parts.join(", ")
            ));
        }
        i += n;
    }
    format!("  {} dut ({});\n", reference(s.top, None), conns.join(", "))
}

/// The text of the testbench.
#[must_use]
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "the text of one testbench, task by task; the names are those of its variables"
)]
pub fn testbench(s: &Spec<'_>) -> String {
    let p = s.plan;
    let mut t = String::new();
    let nd = s.data.len();
    let nc = s.clocks.len();
    let _ = writeln!(t, "`timescale 1ns/1ps\nmodule sc_tb;");
    let _ = writeln!(
        t,
        "  localparam NIN = {};\n  localparam ND = {nd};\n  localparam NC = {};\n  \
         localparam WARM = {};\n  localparam BATCH = {};\n  localparam NB = {};",
        s.inputs.len().max(1),
        nc.max(1),
        p.warmup,
        p.batch_cycles,
        p.batches
    );
    let _ = writeln!(
        t,
        "  reg clk;\n  reg [NIN-1:0] stim [0:{}];\n  reg [NIN-1:0] in;\n  \
         reg va [0:ND];\n  reg pv [0:ND];\n  reg fl [0:ND];\n  \
         integer lst [0:ND];\n  integer chg [0:ND];\n  integer one [0:ND];\n  \
         integer since [0:ND];\n  integer pul [0:NC];\n  integer nl, c, b, j, k, fd, xn, xs;",
        p.total()
    );
    t.push_str(&dut_instance(s));
    for (k, n) in s.data.iter().enumerate() {
        let r = reference(&n.base, n.bit);
        let _ = writeln!(
            t,
            "  always @(dut.{r}) begin va[{k}] = dut.{r}; if (!fl[{k}]) begin fl[{k}] = 1'b1; \
             lst[nl] = {k}; nl = nl + 1; end end"
        );
    }
    for (k, n) in s.clocks.iter().enumerate() {
        let r = reference(&n.base, n.bit);
        let _ = writeln!(t, "  always @(posedge dut.{r}) pul[{k}] = pul[{k}] + 1;");
    }
    // The start of the counting: every net takes its value, and the unknown ones are counted.
    let _ = writeln!(t, "  task start_counting;\n    begin");
    for (k, n) in s.data.iter().enumerate() {
        let _ = writeln!(t, "      va[{k}] = dut.{};", reference(&n.base, n.bit));
    }
    let _ = writeln!(
        t,
        "      xn = 0;\n      for (k = 0; k < ND; k = k + 1) begin\n        pv[k] = va[k]; \
         fl[k] = 1'b0; chg[k] = 0; one[k] = 0; since[k] = 0;\n        \
         if (va[k] !== 1'b0 && va[k] !== 1'b1) begin\n          \
         if (xn < 10) $fwrite(fd, \"XN %0d\\n\", k);\n          xn = xn + 1;\n        end\n      \
         end\n      nl = 0;\n      for (k = 0; k < NC; k = k + 1) pul[k] = 0;\n      \
         $fwrite(fd, \"X %0d\\n\", xn);\n      $fwrite(fd, \"A0 \");\n      \
         for (k = 0; k < ND; k = k + 1) $fwrite(fd, \"%b\", pv[k]);\n      \
         $fwrite(fd, \"\\n\");\n    end\n  endtask"
    );
    // The sample of cycle j: the changed nets against the previous sample.
    let _ = writeln!(
        t,
        "  task sample(input integer cyc);\n    integer i, n;\n    begin\n      \
         for (i = 0; i < nl; i = i + 1) begin\n        n = lst[i]; fl[n] = 1'b0;\n        \
         if (va[n] !== 1'b0 && va[n] !== 1'b1) xs = xs + 1;\n        \
         if (va[n] !== pv[n]) begin\n          chg[n] = chg[n] + 1;\n          \
         if (pv[n] === 1'b1) one[n] = one[n] + (cyc - since[n]);\n          \
         since[n] = cyc; pv[n] = va[n];\n        end\n      end\n      nl = 0;\n    end\n  \
         endtask"
    );
    // The end of a batch: the cycles at 1 of the nets still at 1, then the counts.
    let _ = writeln!(
        t,
        "  task dump(input integer batch, input integer end_cyc);\n    begin\n      \
         $fwrite(fd, \"B %0d\\n\", batch);\n      \
         for (k = 0; k < ND; k = k + 1) begin\n        \
         if (pv[k] !== 1'b0 && pv[k] !== 1'b1) xs = xs + 1;\n        \
         if (pv[k] === 1'b1) one[k] = one[k] + (end_cyc - since[k]);\n        \
         since[k] = end_cyc;\n        $fwrite(fd, \"D %0d %0d\\n\", chg[k], one[k]);\n        \
         chg[k] = 0; one[k] = 0;\n      end\n      \
         for (k = 0; k < NC; k = k + 1) begin\n        \
         $fwrite(fd, \"P %0d\\n\", pul[k]);\n        pul[k] = 0;\n      end\n    end\n  endtask"
    );
    let _ = writeln!(
        t,
        "  initial begin\n    fd = $fopen(\"{COUNTS_FILE}\", \"w\");\n    \
         $readmemh(\"{STIM_FILE}\", stim);\n    clk = 1'b0;\n    in = stim[0];\n    nl = 0;\n    xs = 0;\n    \
         for (k = 0; k < ND; k = k + 1) fl[k] = 1'b0;\n    \
         for (k = 0; k < NC; k = k + 1) pul[k] = 0;\n    \
         for (c = 0; c < {total}; c = c + 1) begin\n      #{pre} ;\n      \
         if (c == WARM - 1) start_counting;\n      \
         if (c >= WARM) begin\n        sample(c - WARM);\n        \
         if ((c - WARM) % BATCH == BATCH - 1) begin\n          \
         dump((c - WARM) / BATCH, c - WARM + 1);\n        end\n      end\n      \
         #{rise} clk = 1'b1;\n      in <= stim[c + 1];\n      #{fall} clk = 1'b0;\n    end\n    \
         $fwrite(fd, \"A1 \");\n    \
         for (k = 0; k < ND; k = k + 1) $fwrite(fd, \"%b\", pv[k]);\n    \
         $fwrite(fd, \"\\n\");\n    \
         $fwrite(fd, \"XS %0d\\n\", xs);\n    \
         $fwrite(fd, \"END\\n\");\n    $fclose(fd);\n    $finish(0);\n  end\nendmodule",
        total = p.total(),
        pre = PERIOD / 2 - 1,
        rise = 1,
        fall = PERIOD / 2,
    );
    t
}

/// The counts of one batch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Batch {
    /// Per data net: the cycles with a change against the previous sample.
    pub changes: Vec<u32>,
    /// Per data net: the cycles at 1.
    pub ones: Vec<u32>,
    /// Per clock net: the rising edges.
    pub pulses: Vec<u32>,
}

/// What the testbench wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counts {
    pub batches: Vec<Batch>,
    /// The data nets still unknown at the start of the counting: the count and the first
    /// indices.
    pub unknown: (u32, Vec<usize>),
    /// The values that were not 0 or 1 at a sample or at the end of a batch of the counting.
    pub unknown_counted: u32,
    /// Per data net: the value at the sample before the first counted cycle.
    pub first: Vec<bool>,
    /// Per data net: the value at the last sample of the counting.
    pub last: Vec<bool>,
}

/// The values of a line of `0` and `1` characters.
fn bit_string(v: &str, line: &str) -> Result<Vec<bool>> {
    v.chars()
        .map(|c| match c {
            '0' => Ok(false),
            '1' => Ok(true),
            _ => bail!(
                "a value that is not 0 or 1 in `{}`",
                &line[..line.len().min(20)]
            ),
        })
        .collect()
}

/// Reads the counts file of `nd` data nets and `nc` clock nets.
///
/// # Errors
/// A file that is not complete or whose lines do not read.
pub fn parse_counts(text: &str, nd: usize, nc: usize) -> Result<Counts> {
    let mut out = Counts::default();
    let mut cur: Option<Batch> = None;
    let mut ended = false;
    let mut xs: Option<u32> = None;
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let num =
            |x: &str| -> Result<u32> { x.parse().with_context(|| format!("bad number in `{l}`")) };
        match w.as_slice() {
            ["X", n] => out.unknown.0 = num(n)?,
            ["XN", k] => out.unknown.1.push(num(k)? as usize),
            ["XS", n] => xs = Some(num(n)?),
            ["A0", v] => out.first = bit_string(v, l)?,
            ["A1", v] => out.last = bit_string(v, l)?,
            ["A0"] => out.first = Vec::new(),
            ["A1"] => out.last = Vec::new(),
            ["B", _] => {
                out.batches.extend(cur.take());
                cur = Some(Batch::default());
            }
            ["D", c, o] => {
                let b = cur.as_mut().context("a D line before the first batch")?;
                b.changes.push(num(c)?);
                b.ones.push(num(o)?);
            }
            ["P", n] => cur
                .as_mut()
                .context("a P line before the first batch")?
                .pulses
                .push(num(n)?),
            ["END"] => ended = true,
            _ => bail!("unknown line in the counts: `{l}`"),
        }
    }
    out.batches.extend(cur.take());
    if !ended {
        bail!("the counts end without END: the simulation did not finish");
    }
    out.unknown_counted = xs.context("the counts have no XS line")?;
    for (i, b) in out.batches.iter().enumerate() {
        if b.changes.len() != nd || b.ones.len() != nd || b.pulses.len() != nc {
            bail!(
                "batch {i} of the counts has {} data and {} clock nets, expected {nd} and {nc}",
                b.changes.len(),
                b.pulses.len()
            );
        }
    }
    if out.first.len() != nd || out.last.len() != nd {
        bail!(
            "the counts give {} values at the start and {} at the end, expected {nd} of each",
            out.first.len(),
            out.last.len()
        );
    }
    Ok(out)
}

/// Runs `cmd` with its output in `log`, killed after `limit`. Returns whether it exited with
/// success and its output.
///
/// # Errors
/// The tool cannot start, or it ran past the limit.
fn run_limited(
    mut cmd: Command,
    log: &Path,
    limit: Duration,
    what: &str,
) -> Result<(bool, String)> {
    let file =
        std::fs::File::create(log).with_context(|| format!("cannot create {}", log.display()))?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::from(file.try_clone()?))
        .stderr(Stdio::from(file))
        .spawn()
        .with_context(|| format!("cannot run {what}"))?;
    #[allow(clippy::disallowed_methods, reason = "a time limit, not a result")]
    let start = Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if start.elapsed() >= limit {
            child.kill()?;
            child.wait()?;
            bail!("{what} ran longer than {limit:?} and was killed");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = String::from_utf8_lossy(&std::fs::read(log)?).into_owned();
    Ok((status.success(), text))
}

/// What a run took.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub compile: Duration,
    pub simulate: Duration,
}

/// The primitive `text` with a power-up state: the models of the cells describe no state at
/// time 0, so a flop that no reset reaches would stay unknown for ever. A sequential primitive
/// (it declares `reg Q;`) gets `initial Q = 1'b0;`.
#[must_use]
pub fn with_power_up(text: &str) -> String {
    text.replacen("reg Q;", "reg Q;\n    initial Q = 1'b0;", 1)
}

/// The cell model files for `masters` under `models` (`cells/<folder>/<master>.functional.v`)
/// and the include folder to compile them with. The primitives that the cell files include
/// (`../../models/<primitive>/<file>.v`, relative to the include folder) are copied to
/// `work/models` with [`with_power_up`], and the include folder is `work/cells/x`.
///
/// # Errors
/// A master without a model, a folder that cannot be read or written.
pub fn model_files(
    models: &Path,
    masters: &[String],
    work: &Path,
) -> Result<(Vec<PathBuf>, PathBuf)> {
    let mut files = Vec::new();
    for m in masters {
        let short = m.strip_prefix("sky130_fd_sc_hd__").unwrap_or(m);
        // `a21oi_1` is in the folder `a21oi`.
        let folder = short.rsplit_once('_').map_or(short, |s| s.0);
        let file = models
            .join("cells")
            .join(folder)
            .join(format!("{m}.functional.v"));
        if !file.is_file() {
            bail!("no functional model {} for the cell {m}", file.display());
        }
        files.push(file);
    }
    let include = work.join("cells/x");
    std::fs::create_dir_all(&include)?;
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(models.join("models"))
        .context("the models have no `models` folder")?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    dirs.sort();
    for d in dirs {
        let name = d
            .file_name()
            .map(std::ffi::OsStr::to_os_string)
            .unwrap_or_default();
        let to = work.join("models").join(&name);
        std::fs::create_dir_all(&to)?;
        for f in std::fs::read_dir(&d)? {
            let f = f?.path();
            let n = f.file_name().and_then(|n| n.to_str()).unwrap_or("");
            // Only the file of the primitive itself: not the black box or the symbol.
            let ext = |x: &str| {
                std::path::Path::new(n)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case(x))
            };
            if !(ext("v")
                && !n.ends_with(".blackbox.v")
                && !n.ends_with(".symbol.v")
                && !n.contains(".pp."))
            {
                continue;
            }
            let text = std::fs::read_to_string(&f)?;
            std::fs::write(to.join(n), with_power_up(&text))?;
        }
    }
    Ok((files, include))
}

/// Compiles and runs the testbench in `dir` with the stimulus `rows` (see [`stimulus`]): the
/// stimulus, the testbench and the counts are files of that folder.
///
/// # Errors
/// A tool that cannot run or fails, a compile that prints a warning about the netlist, counts
/// that do not read.
#[allow(clippy::too_many_arguments, reason = "the files and tools of one run")]
pub fn run(
    dir: &Path,
    iverilog: &Path,
    netlist: &Path,
    models: &[PathBuf],
    include: &Path,
    spec: &Spec<'_>,
    rows: &[Vec<bool>],
) -> Result<(Counts, Timing)> {
    std::fs::create_dir_all(dir)?;
    let mut stim = String::new();
    for row in rows {
        stim.push_str(&hex_row(row));
        stim.push('\n');
    }
    std::fs::write(dir.join(STIM_FILE), stim)?;
    std::fs::write(dir.join("tb.v"), testbench(spec))?;
    #[allow(clippy::disallowed_methods, reason = "a timing report, not a result")]
    let t0 = Instant::now();
    let mut cmd = Command::new(iverilog.join("bin/iverilog"));
    cmd.current_dir(dir)
        .args(["-g2012", UNIT_DELAY_DEFINE, "-I"])
        .arg(include)
        .args(["-o", "sim.vvp", "tb.v"])
        .arg(netlist)
        .args(models);
    let (ok, text) = run_limited(cmd, &dir.join("iverilog.log"), TOOL_LIMIT, "iverilog")?;
    if !ok || !text.trim().is_empty() {
        bail!(
            "iverilog printed {} (see {}):\n{}",
            if ok { "warnings" } else { "errors" },
            dir.join("iverilog.log").display(),
            text.lines().take(10).collect::<Vec<_>>().join("\n")
        );
    }
    let compile = t0.elapsed();
    #[allow(clippy::disallowed_methods, reason = "a timing report, not a result")]
    let t1 = Instant::now();
    let mut cmd = Command::new(iverilog.join("bin/vvp"));
    cmd.current_dir(dir).arg("sim.vvp");
    let (ok, text) = run_limited(cmd, &dir.join("vvp.log"), TOOL_LIMIT, "vvp")?;
    let simulate = t1.elapsed();
    if !ok || !text.trim().is_empty() {
        bail!(
            "vvp {} (see {}):\n{}",
            if ok {
                "printed output, which a clean run does not"
            } else {
                "failed"
            },
            dir.join("vvp.log").display(),
            text.lines().take(10).collect::<Vec<_>>().join("\n")
        );
    }
    let counts = std::fs::read_to_string(dir.join(COUNTS_FILE)).context("no counts file")?;
    let counts = parse_counts(&counts, spec.data.len(), spec.clocks.len())?;
    if counts.unknown_counted > 0 {
        bail!(
            "{} values were not 0 or 1 at a sample or at the end of a batch of the counting",
            counts.unknown_counted
        );
    }
    Ok((counts, Timing { compile, simulate }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(name: &str, range: Option<(i32, i32)>) -> PortInfo {
        PortInfo {
            name: name.to_owned(),
            range,
            input: true,
        }
    }

    fn bits(n: usize, role: Role) -> Vec<InBit> {
        (0..n)
            .map(|i| InBit {
                port: format!("p{i}"),
                bit: None,
                name: format!("p{i}"),
                role,
            })
            .collect()
    }

    fn plan(q: f64) -> Plan {
        Plan {
            seed: SEED,
            q,
            warmup: 100,
            batches: 10,
            batch_cycles: 1000,
            reset: RESET_CYCLES,
        }
    }

    #[test]
    fn a_random_input_flips_with_the_probability_q_and_is_high_half_the_time() {
        for q in [0.1, 0.3] {
            let rows = stimulus(&bits(400, Role::Random), &plan(q));
            assert_eq!(rows.len(), 100 + 10_000 + 1);
            let (mut flips, mut ones, mut pairs, mut samples) = (0_u64, 0_u64, 0_u64, 0_u64);
            for w in rows.windows(2) {
                for i in 0..400 {
                    flips += u64::from(w[0][i] != w[1][i]);
                    ones += u64::from(w[1][i]);
                    samples += 1;
                    // Two neighbours that both flip: independent inputs flip together with q^2.
                    if i > 0 {
                        pairs += u64::from(w[0][i] != w[1][i] && w[0][i - 1] != w[1][i - 1]);
                    }
                }
            }
            #[allow(clippy::cast_precision_loss, reason = "counts of about 4e6")]
            let (change, duty, both) = (
                flips as f64 / samples as f64,
                ones as f64 / samples as f64,
                pairs as f64 / samples as f64,
            );
            assert!((change - q).abs() < 1.5e-3, "q {q}: change rate {change}");
            assert!((duty - 0.5).abs() < 0.02, "q {q}: duty {duty}");
            assert!(
                (both - q * q).abs() < 1.5e-3,
                "q {q}: neighbours flip together {both}, independent is {}",
                q * q
            );
        }
    }

    #[test]
    fn held_and_reset_inputs_are_constant_rows_and_the_same_seed_gives_the_same_rows() {
        let mut b = bits(4, Role::Random);
        b[1].role = Role::ResetLow;
        b[2].role = Role::Held(false);
        b[3].role = Role::Held(true);
        let rows = stimulus(&b, &plan(0.1));
        let first: Vec<bool> = rows.iter().take(6).map(|r| r[1]).collect();
        assert_eq!(first, [false, false, false, false, true, true]);
        assert!(rows.iter().all(|r| !r[2]), "held low");
        assert!(rows.iter().all(|r| r[3]), "held high");
        assert!(rows.iter().skip(4).all(|r| r[1]), "reset released for good");
        assert_eq!(rows, stimulus(&b, &plan(0.1)));
        let other = Plan {
            seed: SEED + 1,
            ..plan(0.1)
        };
        assert_ne!(rows, stimulus(&b, &other));
    }

    #[test]
    fn a_sequential_primitive_gets_a_power_up_state_and_a_combinational_one_does_not() {
        let seq = "primitive p (Q, D);\n    output Q;\n    reg Q;\n    table\n    endtable\nendprimitive\n";
        let out = with_power_up(seq);
        assert!(
            out.contains("reg Q;\n    initial Q = 1'b0;\n    table"),
            "{out}"
        );
        let comb = "primitive p (Y, A);\n    output Y;\n    table\n    endtable\nendprimitive\n";
        assert_eq!(with_power_up(comb), comb);
    }

    #[test]
    fn rows_are_written_as_hexadecimal_with_the_first_bit_lowest() {
        assert_eq!(hex_row(&[true, false, false, false, true]), "11");
        assert_eq!(hex_row(&[true, true, true, true]), "f");
        assert_eq!(hex_row(&[false, true, false, true, true, false]), "1a");
    }

    #[test]
    fn names_are_escaped_when_a_plain_identifier_cannot_hold_them() {
        assert_eq!(reference("core_busy_q", None), "core_busy_q");
        assert_eq!(reference("a", Some(3)), "a[3]");
        // A flat name with slashes and a bracket is one escaped identifier ending in a space.
        assert_eq!(
            reference("i_ibex/i_ibex_top/core_busy_q[0]", None),
            "\\i_ibex/i_ibex_top/core_busy_q[0] "
        );
        // A bus bit of an escaped vector keeps its select after the space.
        assert_eq!(reference("a/b.c", Some(12)), "\\a/b.c [12]");
        // A reserved word and a name that starts with a digit are escaped too.
        assert_eq!(reference("wire", None), "\\wire ");
        assert_eq!(reference("1x", None), "\\1x ");
        assert_eq!(reference("x$1", None), "x$1");
        assert!(
            KEYWORDS.windows(2).all(|w| w[0] < w[1]),
            "binary search needs order"
        );
    }

    #[test]
    fn the_input_bits_follow_the_declared_order_and_name_a_missing_held_input() {
        let ports = vec![
            port("clk_i", None),
            port("v", Some((2, 0))),
            port("w", Some((0, 1))),
            port("rst_ni", None),
            port("test_en_i", None),
        ];
        let b = input_bits(&ports, "clk_i", "rst_ni", &[("test_en_i", false)]).unwrap();
        let names: Vec<&str> = b.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "v[2]",
                "v[1]",
                "v[0]",
                "w[0]",
                "w[1]",
                "rst_ni",
                "test_en_i"
            ]
        );
        assert_eq!(b[5].role, Role::ResetLow);
        assert_eq!(b[6].role, Role::Held(false));
        let e = input_bits(&ports, "clk_i", "rst_ni", &[("nope", true)]).unwrap_err();
        assert!(
            e.to_string()
                .contains("the input `nope` held or reset in the simulation is no input bit"),
            "{e}"
        );
    }

    #[test]
    fn the_counts_are_read_by_batch_and_an_unfinished_run_is_refused() {
        let text = "X 0\nA0 10\nB 0\nD 2 3\nD 0 1\nP 4\nB 1\nD 1 1\nD 5 6\nP 7\nA1 01\nXS 2\nEND\n";
        let c = parse_counts(text, 2, 1).unwrap();
        assert_eq!(c.unknown_counted, 2);
        assert_eq!(c.batches.len(), 2);
        assert_eq!(c.batches[0].changes, [2, 0]);
        assert_eq!(c.batches[0].ones, [3, 1]);
        assert_eq!(c.batches[1].pulses, [7]);
        let e = parse_counts(&text.replace("END\n", ""), 2, 1).unwrap_err();
        assert!(e.to_string().contains("without END"), "{e}");
        let e = parse_counts(&text.replace("XS 2\n", ""), 2, 1).unwrap_err();
        assert!(e.to_string().contains("no XS line"), "{e}");
        assert_eq!(c.first, [true, false]);
        assert_eq!(c.last, [false, true]);
        let e = parse_counts(&text.replace("A1 01\n", ""), 2, 1).unwrap_err();
        assert!(
            e.to_string()
                .contains("the counts give 2 values at the start and 0 at the end, expected 2"),
            "{e}"
        );
        let e = parse_counts(&text.replace("A0 10", "A0 1x"), 2, 1).unwrap_err();
        assert!(e.to_string().contains("not 0 or 1"), "{e}");
        let e = parse_counts(text, 3, 1).unwrap_err();
        assert!(
            e.to_string()
                .contains("batch 0 of the counts has 2 data and 1 clock nets, expected 3 and 1"),
            "{e}"
        );
        let e = parse_counts("Q 1\n", 1, 0).unwrap_err();
        assert!(e.to_string().contains("unknown line"), "{e}");
    }

    fn net(name: &str, base: &str, bit: Option<i32>) -> NetInfo {
        NetInfo {
            name: name.to_owned(),
            base: base.to_owned(),
            bit,
            driver: super::super::power_regs::Driver::None,
            clock: false,
            reads: Vec::new(),
            function: None,
            depth: 0,
            driver_pin: None,
        }
    }

    #[test]
    fn the_testbench_refers_to_escaped_nets_and_vector_ports() {
        let inputs = vec![
            InBit {
                port: "v".into(),
                bit: Some(1),
                name: "v[1]".into(),
                role: Role::Random,
            },
            InBit {
                port: "v".into(),
                bit: Some(0),
                name: "v[0]".into(),
                role: Role::Random,
            },
            InBit {
                port: "s".into(),
                bit: None,
                name: "s".into(),
                role: Role::Random,
            },
        ];
        let d = [
            net("i/x[0]", "i/x[0]", None),
            net("a/b[3]", "a/b", Some(3)),
            net("s", "s", None),
        ];
        let c = [net("clknet_0_clk", "clknet_0_clk", None)];
        let data: Vec<&NetInfo> = d.iter().collect();
        let clocks: Vec<&NetInfo> = c.iter().collect();
        let p = Plan {
            warmup: 3,
            batches: 2,
            batch_cycles: 5,
            ..plan(0.1)
        };
        let t = testbench(&Spec {
            top: "top",
            clock: "clk_i",
            inputs: &inputs,
            data: &data,
            clocks: &clocks,
            plan: &p,
        });
        assert!(
            t.contains("top dut (.clk_i(clk), .v({in[0], in[1]}), .s(in[2]));"),
            "{t}"
        );
        assert!(
            t.contains("always @(dut.\\i/x[0] ) begin va[0] = dut.\\i/x[0] ;"),
            "{t}"
        );
        assert!(
            t.contains("always @(dut.\\a/b [3]) begin va[1] = dut.\\a/b [3];"),
            "{t}"
        );
        assert!(t.contains("always @(dut.s) begin va[2] = dut.s;"), "{t}");
        assert!(
            t.contains("always @(posedge dut.clknet_0_clk) pul[0] = pul[0] + 1;"),
            "{t}"
        );
        assert!(t.contains("for (c = 0; c < 13; c = c + 1)"), "{t}");
        assert!(t.contains("if (c == WARM - 1) start_counting;"), "{t}");
        // An unknown value at a sample and at the end of a batch is counted and written.
        assert!(
            t.contains("if (va[n] !== 1'b0 && va[n] !== 1'b1) xs = xs + 1;"),
            "{t}"
        );
        assert!(
            t.contains("if (pv[k] !== 1'b0 && pv[k] !== 1'b1) xs = xs + 1;"),
            "{t}"
        );
        assert!(t.contains("$fwrite(fd, \"XS %0d\\n\", xs);"), "{t}");
        // The values at the first and at the last sample, which the comparison with the SAIF
        // of the other simulator needs.
        assert!(t.contains("$fwrite(fd, \"A0 \");"), "{t}");
        assert!(t.contains("$fwrite(fd, \"A1 \");"), "{t}");
    }

    #[test]
    fn the_flops_of_the_models_are_delayed_so_that_the_captures_do_not_race() {
        assert_eq!(UNIT_DELAY_DEFINE, "-DUNIT_DELAY=#1");
    }

    #[test]
    fn a_tool_that_runs_past_its_limit_is_killed_and_named() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("sleep");
        cmd.arg("30");
        let e = run_limited(
            cmd,
            &dir.path().join("l.log"),
            Duration::from_millis(300),
            "sleeper",
        )
        .unwrap_err();
        assert!(
            e.to_string()
                .contains("sleeper ran longer than 300ms and was killed"),
            "{e}"
        );
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo hello; exit 3"]);
        let (ok, text) = run_limited(
            cmd,
            &dir.path().join("l2.log"),
            Duration::from_secs(10),
            "sh",
        )
        .unwrap();
        assert!(!ok);
        assert_eq!(text, "hello\n");
    }

    /// The counter against hand counts on a netlist of three gates (NAND, inverter, flop), with a
    /// stimulus of nine rows chosen by hand. Needs `SC_IVERILOG` and `SC_SKY130_MODELS`
    /// (`nix develop .#ref`), so it is ignored by default: run it with `--run-ignored all`.
    #[test]
    #[ignore = "needs iverilog and the cell models of `nix develop .#ref`"]
    fn the_counter_agrees_with_hand_counts_on_a_netlist_of_three_gates() {
        let (Some(iverilog), Some(models)) = (
            std::env::var_os("SC_IVERILOG"),
            std::env::var_os("SC_SKY130_MODELS"),
        ) else {
            panic!("SC_IVERILOG and SC_SKY130_MODELS are not set");
        };
        let dir = tempfile::tempdir().unwrap();
        let netlist = dir.path().join("n.v");
        std::fs::write(
            &netlist,
            "module top (clk_i, a, b, y, q);\n input clk_i; input a; input b; output y; output q;\n \
             wire n1;\n sky130_fd_sc_hd__nand2_1 g1 (.A(a), .B(b), .Y(n1));\n \
             sky130_fd_sc_hd__inv_1 g2 (.A(n1), .Y(y));\n \
             sky130_fd_sc_hd__dfxtp_1 f1 (.D(y), .CLK(clk_i), .Q(q));\nendmodule\n",
        )
        .unwrap();
        let masters: Vec<String> = ["dfxtp_1", "inv_1", "nand2_1"]
            .iter()
            .map(|m| format!("sky130_fd_sc_hd__{m}"))
            .collect();
        let (files, include) =
            model_files(Path::new(&models), &masters, &dir.path().join("models")).unwrap();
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
        let d: Vec<NetInfo> = ["a", "b", "n1", "y", "q"]
            .iter()
            .map(|n| net(n, n, None))
            .collect();
        let c = [net("clk_i", "clk_i", None)];
        let data: Vec<&NetInfo> = d.iter().collect();
        let clocks: Vec<&NetInfo> = c.iter().collect();
        let p = Plan {
            seed: 0,
            q: 0.0,
            warmup: 2,
            batches: 2,
            batch_cycles: 3,
            reset: 0,
        };
        // The inputs a and b of the cycles 0 to 8.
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
        let spec = Spec {
            top: "top",
            clock: "clk_i",
            inputs: &inputs,
            data: &data,
            clocks: &clocks,
            plan: &p,
        };
        let (counts, _) = run(
            &dir.path().join("sim"),
            Path::new(&iverilog),
            &netlist,
            &files,
            &include,
            &spec,
            &rows,
        )
        .unwrap();
        assert_eq!(counts.unknown.0, 0);
        assert_eq!(counts.unknown_counted, 0);
        // Order a, b, n1, y, q. y = a and b, n1 its complement, q the y of the cycle before.
        assert_eq!(counts.batches[0].changes, [2, 0, 2, 2, 2]);
        assert_eq!(counts.batches[0].ones, [2, 3, 1, 2, 2]);
        assert_eq!(counts.batches[1].changes, [0, 2, 2, 2, 2]);
        assert_eq!(counts.batches[1].ones, [3, 1, 2, 1, 1]);
        // The first counted sample is cycle 1 (a = b = 1, so y = 1, n1 = 0, and q is the y of
        // cycle 0, which is 0), the last is cycle 7 (a = b = 1, q is the y of cycle 6, 0).
        assert_eq!(counts.first, [true, true, false, true, false]);
        assert_eq!(counts.last, [true, true, false, true, false]);
        assert_eq!(counts.batches[0].pulses, [3]);
        assert_eq!(counts.batches[1].pulses, [3]);
    }

    /// A shift register of two flops whose capture flop has a clock that passes two more cells
    /// than the clock of the launch flop. With zero delay on the outputs the launch flop changes
    /// before the capture flop looks at it, and the second output follows the first without a
    /// cycle between them (the counts then depend on the order of the events); with the unit
    /// delay of the models the second output lags the first by exactly one cycle. It also checks
    /// that a stimulus with too few rows is refused, not read as unknown values.
    #[test]
    #[ignore = "needs iverilog and the cell models of `nix develop .#ref`"]
    fn a_capture_flop_with_a_late_clock_sees_the_value_from_before_the_edge() {
        let (Some(iverilog), Some(models)) = (
            std::env::var_os("SC_IVERILOG"),
            std::env::var_os("SC_SKY130_MODELS"),
        ) else {
            panic!("SC_IVERILOG and SC_SKY130_MODELS are not set");
        };
        let dir = tempfile::tempdir().unwrap();
        let netlist = dir.path().join("n.v");
        std::fs::write(
            &netlist,
            "module top (clk_i, a, q1, q2);\n input clk_i; input a; output q1; output q2;\n \
             wire c1, c2;\n \
             sky130_fd_sc_hd__clkbuf_16 b1 (.A(clk_i), .X(c1));\n \
             sky130_fd_sc_hd__clkbuf_16 b2 (.A(c1), .X(c2));\n \
             sky130_fd_sc_hd__dfxtp_1 f1 (.D(a), .CLK(clk_i), .Q(q1));\n \
             sky130_fd_sc_hd__dfxtp_1 f2 (.D(q1), .CLK(c2), .Q(q2));\nendmodule\n",
        )
        .unwrap();
        let masters: Vec<String> = ["clkbuf_16", "dfxtp_1"]
            .iter()
            .map(|m| format!("sky130_fd_sc_hd__{m}"))
            .collect();
        let (files, include) =
            model_files(Path::new(&models), &masters, &dir.path().join("models")).unwrap();
        let inputs = vec![InBit {
            port: "a".into(),
            bit: None,
            name: "a".into(),
            role: Role::Random,
        }];
        let d: Vec<NetInfo> = ["a", "q1", "q2"].iter().map(|n| net(n, n, None)).collect();
        let c = [net("clk_i", "clk_i", None), net("c2", "c2", None)];
        let data: Vec<&NetInfo> = d.iter().collect();
        let clocks: Vec<&NetInfo> = c.iter().collect();
        let p = Plan {
            seed: 0,
            q: 0.0,
            warmup: 2,
            batches: 2,
            batch_cycles: 4,
            reset: 0,
        };
        // One pulse of `a` in cycle 4: q1 is high in cycle 5 and q2 in cycle 6, which is the
        // first cycle of the second batch (the counted cycles are 2 to 9).
        let rows: Vec<Vec<bool>> = (0..=10).map(|c| vec![c == 4]).collect();
        let spec = Spec {
            top: "top",
            clock: "clk_i",
            inputs: &inputs,
            data: &data,
            clocks: &clocks,
            plan: &p,
        };
        let (counts, _) = run(
            &dir.path().join("sim"),
            Path::new(&iverilog),
            &netlist,
            &files,
            &include,
            &spec,
            &rows,
        )
        .unwrap();
        assert_eq!(counts.batches[0].ones, [1, 1, 0]);
        assert_eq!(counts.batches[1].ones, [0, 0, 1]);
        assert_eq!(counts.batches[0].changes, [2, 1, 0]);
        assert_eq!(counts.batches[1].changes, [0, 1, 2]);
        assert_eq!(counts.batches[0].pulses, [4, 4]);
        // Too few rows: the inputs are unknown, and the run does not give counts.
        let e = run(
            &dir.path().join("short"),
            Path::new(&iverilog),
            &netlist,
            &files,
            &include,
            &spec,
            &rows[..3],
        )
        .unwrap_err();
        let msg = format!("{e:#}");
        assert!(
            msg.contains("vvp printed output") || msg.contains("were not 0 or 1"),
            "{msg}"
        );
    }
}
