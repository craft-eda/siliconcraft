//! Checks of the cell models of `io.write_cell_models` by simulation. Tests only, all ignored
//! except the ones of the stimulus: they need the simulators and the PDK models of
//! `nix develop .#ref`
//! (`nix develop .#ref -c cargo nextest run -p xtask-stack cell_models --run-ignored only`).
//!
//! - **Against the PDK models.** For each cell, our model and the PDK functional model of the
//!   same cell sit side by side in `iverilog` (the models of the kit with the power-up state of
//!   `with_power_up`, `-DUNIT_DELAY=#1`). The stimulus is a random
//!   walk over the input pins in three phases (see [`Steps`]): single flips, two inputs changing
//!   in one step (every pair of inputs, so a control released together with a clock edge and both
//!   controls released together are in it), and excursions of one input to `x` or `z`. Every
//!   value settles for 10 time units, then all outputs are compared with `!==` (a difference in
//!   `x` or `z` counts) in the first two phases; in the third only the output bits where the PDK
//!   model is 0 or 1 are compared. The first `WARM_UP` steps are not compared: the PDK
//!   primitives start at a power-up value and ours at `x`, and a random walk reaches a defined
//!   state in a few steps. The same stimulus file is read for every simulator.
//! - **Every output moves.** For each output bit the bench counts the changes between 0 and 1
//!   after the warm-up, starting from the first compared value. A bit that changes fewer than
//!   `MIN_TOGGLES` times is named, unless its function is constant.
//! - **In Verilator.** The same bench prints the outputs of our model after each step of the
//!   first two phases. Verilator (two-state, `--timing`) must build the models without a warning
//!   (the default warning set, no `-Wall`), and every step whose `iverilog` outputs are all 0 or
//!   1 must give the same bits.
//! - **Against the manual.** Kinds of cell that the kit does not have (gates of the other edges
//!   and test controls, flops and latches with the other `clear_preset_var` pairs) are checked
//!   against a reference written from the tables of the manual in Rust, on settled values.
//! - **Race.** Structures of the clock tree of the reference netlist (a buffered clock, a gated
//!   clock and a latch in the data path) and a shift register run in `iverilog` and Verilator
//!   with our models in each declaration order; the outputs are those of the registers, the same
//!   in all orders, and a model with blocking assignments is the control.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "the generators of a bench text and one run of two simulators"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::library::{
    ClearPresetValue, Function, GateEdge, GateTest, Master, PinDirection, PinUse, SeqKind,
};

/// The delay of a sequential primitive of the models: the output changes one time unit after
/// its clock, so the captures of one edge all see the values from before the edge.
const UNIT_DELAY_DEFINE: &str = "-DUNIT_DELAY=#1";

/// The primitive `text` with a power-up state: the models of the cells describe no state at
/// time 0, so a flop that no reset reaches would stay unknown for ever. A sequential primitive
/// (it declares `reg Q;`) gets `initial Q = 1'b0;`.
#[must_use]
fn with_power_up(text: &str) -> String {
    text.replacen("reg Q;", "reg Q;\n    initial Q = 1'b0;", 1)
}

#[test]
fn a_sequential_primitive_gets_a_power_up_state_and_a_combinational_one_does_not() {
    let seq =
        "primitive p (Q, D);\n    output Q;\n    reg Q;\n    table\n    endtable\nendprimitive\n";
    let out = with_power_up(seq);
    assert!(
        out.contains("reg Q;\n    initial Q = 1'b0;\n    table"),
        "{out}"
    );
    let comb = "primitive p (Y, A);\n    output Y;\n    table\n    endtable\nendprimitive\n";
    assert_eq!(with_power_up(comb), comb);
}

#[test]
fn the_flops_of_the_models_are_delayed_so_that_the_captures_do_not_race() {
    assert_eq!(UNIT_DELAY_DEFINE, "-DUNIT_DELAY=#1");
}

/// The cell model files for `masters` under `models` (`cells/<folder>/<master>.functional.v`)
/// and the include folder to compile them with. The primitives that the cell files include
/// (`../../models/<primitive>/<file>.v`, relative to the include folder) are copied to
/// `work/models` with [`with_power_up`], and the include folder is `work/cells/x`.
///
/// # Errors
/// A master without a model, a folder that cannot be read or written.
fn model_files(models: &Path, masters: &[String], work: &Path) -> Result<(Vec<PathBuf>, PathBuf)> {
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

/// The steps not compared at the start.
const WARM_UP: usize = 60;

/// The fewest changes between 0 and 1 that an output bit must make during the compared steps.
const MIN_TOGGLES: u64 = 3;

/// The steps of the three phases of the walk.
#[derive(Clone, Copy, Debug)]
struct Steps {
    /// One input bit flips.
    single: usize,
    /// Two input bits flip in one step.
    double: usize,
    /// One input goes to `x` or `z` for a few steps and comes back.
    xz: usize,
    /// Two input bits flip in one step, one of them a clock or an enable: the data or the
    /// control meets the edge in the same time step.
    clocked: usize,
}

impl Steps {
    /// The steps with two-state inputs: the ones Verilator runs.
    fn two_state(self) -> usize {
        self.single + self.double
    }

    fn total(self) -> usize {
        self.single + self.double + self.xz + self.clocked
    }
}

/// The steps of a cell with no state.
const COMB: Steps = Steps {
    single: 1500,
    double: 500,
    xz: 500,
    clocked: 0,
};

/// The steps of a cell with state.
const SEQ: Steps = Steps {
    single: 6000,
    double: 2000,
    xz: 2000,
    clocked: 2000,
};

/// The prefix of the module names of our models in the bench, so that both models of a cell can
/// be in one simulation.
const OURS: &str = "sc_model_";

fn var(name: &str) -> PathBuf {
    std::env::var_os(name).map_or_else(
        || panic!("{name} is not set (nix develop .#ref)"),
        PathBuf::from,
    )
}

/// The distinct cells of the routed ibex netlist, sorted.
fn ibex_cells() -> Vec<String> {
    let root =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is not set"))
            .join("..");
    let zst = std::fs::read(root.join("bench/reference/ibex-routed/netlist.v.zst"))
        .expect("the routed ibex netlist");
    let text = String::from_utf8(zstd::decode_all(&zst[..]).unwrap()).unwrap();
    text.lines()
        .filter_map(|l| l.split_whitespace().next())
        .filter(|w| w.starts_with("sky130_fd_sc_hd__"))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn signal_pins(m: &Master) -> impl Iterator<Item = &craft_db::library::MasterPin> {
    m.pins
        .iter()
        .filter(|p| !matches!(p.use_, PinUse::Power | PinUse::Ground))
}

/// The cell has a flop, a latch or a clock gate.
fn is_state(m: &Master) -> bool {
    m.seq.is_some()
}

/// Whether the function is the same constant for every input: a tie cell output.
fn is_constant(f: Option<&Function>) -> bool {
    match f {
        Some(Function::TruthTable { vars, bits }) => {
            let rows = 1u64 << vars.len();
            let mask = if rows >= 64 {
                u64::MAX
            } else {
                (1 << rows) - 1
            };
            bits & mask == 0 || bits & mask == mask
        }
        Some(Function::Aig(a)) => a.output < 2,
        None => false,
    }
}

/// xorshift64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % n as u64).unwrap_or(0)
    }
}

/// The stimulus of cell number `k`: rows of `w` characters `0`, `1`, `x` or `z` (input `i` is
/// character `i`), in the four phases of `st`, from a random start. A step of the first phase
/// differs from the row before in one bit. A step of the second changes two bits: the pairs of
/// inputs that name no input of `clocks`, none left out, in a new random order on each pass. In
/// the third phase one input goes to `x` or `z`, other inputs flip for one to three steps, and
/// the input comes back with a random value. A step of the fourth changes two bits, one of them
/// an input of `clocks` (the pairs with a clock, in a new random order on each pass). The pairs
/// of the second phase are those of every input pair when `clocks` is empty.
fn stimulus(k: usize, w: usize, st: Steps, clocks: &[usize]) -> Vec<Vec<u8>> {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (k as u64 + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9));
    let mut v: Vec<u8> = (0..w).map(|_| b'0' + (rng.next() & 1) as u8).collect();
    let flip = |c: u8| if c == b'0' { b'1' } else { b'0' };
    let mut rows = Vec::with_capacity(st.total());
    for _ in 0..st.single {
        let i = rng.below(w);
        v[i] = flip(v[i]);
        rows.push(v.clone());
    }
    let all: Vec<(usize, usize)> = (0..w)
        .flat_map(|i| ((i + 1)..w).map(move |j| (i, j)))
        .collect();
    let shuffled = |mut pairs: Vec<(usize, usize)>, rng: &mut Rng| {
        for i in (1..pairs.len()).rev() {
            let j = rng.below(i + 1);
            pairs.swap(i, j);
        }
        pairs
    };
    let apart = shuffled(
        all.iter()
            .copied()
            .filter(|(i, j)| !clocks.contains(i) && !clocks.contains(j))
            .collect(),
        &mut rng,
    );
    let with = shuffled(
        all.iter()
            .copied()
            .filter(|(i, j)| clocks.contains(i) || clocks.contains(j))
            .collect(),
        &mut rng,
    );
    let pair_steps = |rows: &mut Vec<Vec<u8>>,
                      pairs: &[(usize, usize)],
                      n: usize,
                      v: &mut Vec<u8>,
                      rng: &mut Rng| {
        // Every pass over the pairs has a new order, so that the pairs meet every state.
        let mut order = pairs.to_vec();
        for step in 0..n {
            if order.is_empty() {
                let i = rng.below(w);
                v[i] = flip(v[i]);
            } else {
                if step % order.len() == 0 {
                    order = shuffled(order.clone(), rng);
                }
                let (i, j) = order[step % order.len()];
                v[i] = flip(v[i]);
                v[j] = flip(v[j]);
            }
            rows.push(v.clone());
        }
    };
    pair_steps(&mut rows, &apart, st.double, &mut v, &mut rng);
    // `held`: the input that is `x` or `z` and the steps left before it comes back.
    let mut held: Option<(usize, usize)> = None;
    let xz_end = st.single + st.double + st.xz;
    while rows.len() < xz_end {
        match held {
            None if rng.next().is_multiple_of(3) => {
                let i = rng.below(w);
                v[i] = if rng.next() & 1 == 0 { b'x' } else { b'z' };
                held = Some((i, 1 + rng.below(3)));
            }
            Some((i, 0)) => {
                v[i] = b'0' + (rng.next() & 1) as u8;
                held = None;
            }
            _ => {
                let free: Vec<usize> = (0..w)
                    .filter(|&i| held.is_none_or(|(h, _)| h != i))
                    .collect();
                if !free.is_empty() {
                    let i = free[rng.below(free.len())];
                    v[i] = flip(v[i]);
                }
                if let Some((i, n)) = held {
                    held = Some((i, n - 1));
                }
            }
        }
        rows.push(v.clone());
    }
    // The excursion ends before the last phase: an input that is still `x` or `z` gets a value.
    if let Some((i, _)) = held {
        v[i] = b'0' + (rng.next() & 1) as u8;
        if let Some(last) = rows.last_mut() {
            last.clone_from(&v);
        }
    }
    pair_steps(&mut rows, &with, st.clocked, &mut v, &mut rng);
    rows
}

/// The text of the rows for `$readmemb`: the input 0 is the last character.
fn mem_text(rows: &[Vec<u8>]) -> String {
    let mut out = String::new();
    for r in rows {
        out.extend(r.iter().rev().map(|&c| c as char));
        out.push('\n');
    }
    out
}

/// The bench of cell number `k` (see the module comment): `both` adds the PDK model and the
/// comparison.
fn bench(k: usize, m: &Master, st: Steps, both: bool) -> String {
    let ins: Vec<&str> = signal_pins(m)
        .filter(|p| p.direction == PinDirection::Input)
        .map(|p| p.name.as_str())
        .collect();
    let outs: Vec<&str> = signal_pins(m)
        .filter(|p| p.direction == PinDirection::Output)
        .map(|p| p.name.as_str())
        .collect();
    let w = ins.len().max(1);
    let o = outs.len();
    // Our run alone (Verilator) reads the two-state rows only.
    let (steps, file) = if both {
        (st.total(), format!("stim_{k}.mem"))
    } else {
        (st.two_state(), format!("stimv_{k}.mem"))
    };
    let mut t = String::new();
    let _ = writeln!(t, "module tb_{k};");
    let _ = writeln!(t, "  reg [{}:0] mem [0:{}];", w - 1, steps - 1);
    let _ = writeln!(t, "  reg [{}:0] v;", w - 1);
    let _ = writeln!(t, "  wire [{}:0] om;", o - 1);
    if both {
        let _ = writeln!(t, "  wire [{}:0] op;", o - 1);
    }
    let pins = |bus: &str| -> String {
        let mut c: Vec<String> = ins
            .iter()
            .enumerate()
            .map(|(i, n)| format!(".{n}(v[{i}])"))
            .collect();
        c.extend(
            outs.iter()
                .enumerate()
                .map(|(i, n)| format!(".{n}({bus}[{i}])")),
        );
        c.join(", ")
    };
    let _ = writeln!(t, "  {OURS}{} m ({});", m.name, pins("om"));
    if both {
        let _ = writeln!(t, "  {} p ({});", m.name, pins("op"));
    }
    let _ = writeln!(t, "  integer s, i, comp, mism, xbits, xmism, xopt, cmism;");
    if both {
        let _ = writeln!(t, "  integer tg [0:{}];", o - 1);
        let _ = writeln!(t, "  reg [{}:0] known, lm;", o - 1);
    }
    let _ = writeln!(t, "  initial begin");
    let _ = writeln!(t, "    $readmemb(\"{file}\", mem);");
    let _ = writeln!(
        t,
        "    comp = 0; mism = 0; xbits = 0; xmism = 0; xopt = 0; cmism = 0; v = 0;"
    );
    if both {
        let _ = writeln!(
            t,
            "    known = 0; lm = 0; for (i = 0; i < {o}; i = i + 1) tg[i] = 0;"
        );
    }
    let _ = writeln!(t, "    for (s = 0; s < {steps}; s = s + 1) begin");
    let _ = writeln!(t, "      v = mem[s];");
    let _ = writeln!(t, "      #10;");
    let _ = writeln!(t, "      $display(\"T {k} %0d %b\", s, om);");
    if both {
        let two = st.two_state();
        let xz_end = two + st.xz;
        let _ = writeln!(t, "      if (s >= {WARM_UP}) begin");
        let _ = writeln!(t, "        if (s < {two}) begin");
        let _ = writeln!(t, "          comp = comp + 1;");
        let _ = writeln!(
            t,
            "          if (om !== op) begin mism = mism + 1; if (mism <= 3) $display(\"MISMATCH {} step %0d in=%b model=%b pdk=%b\", s, v, om, op); end",
            m.name
        );
        let _ = writeln!(t, "        end else if (s >= {xz_end}) begin");
        let _ = writeln!(t, "          if (om !== op) cmism = cmism + 1;");
        let _ = writeln!(t, "        end else begin");
        let _ = writeln!(t, "          for (i = 0; i < {o}; i = i + 1) begin");
        let _ = writeln!(t, "            if (op[i] === 1'b0 || op[i] === 1'b1) begin");
        let _ = writeln!(t, "              xbits = xbits + 1;");
        let _ = writeln!(
            t,
            "              if (om[i] !== op[i]) begin xmism = xmism + 1; if (xmism <= 3) $display(\"XMISMATCH {} step %0d bit %0d in=%b model=%b pdk=%b\", s, i, v, om, op); end",
            m.name
        );
        let _ = writeln!(
            t,
            "            end else if (om[i] === 1'b0 || om[i] === 1'b1) xopt = xopt + 1;"
        );
        let _ = writeln!(t, "          end");
        let _ = writeln!(t, "        end");
        // The changes of each output bit between 0 and 1, from its first compared value.
        let _ = writeln!(t, "        for (i = 0; i < {o}; i = i + 1)");
        let _ = writeln!(t, "          if (om[i] === 1'b0 || om[i] === 1'b1) begin");
        let _ = writeln!(
            t,
            "            if (known[i] && lm[i] !== om[i]) tg[i] = tg[i] + 1;"
        );
        let _ = writeln!(t, "            lm[i] = om[i]; known[i] = 1'b1;");
        let _ = writeln!(t, "          end");
        let _ = writeln!(t, "      end");
    }
    let _ = writeln!(t, "    end");
    if both {
        let _ = writeln!(
            t,
            "    $write(\"RESULT {} %0d %0d %0d %0d %0d %0d TG\", comp, mism, xbits, xmism, xopt, cmism);",
            m.name
        );
        let _ = writeln!(
            t,
            "    for (i = 0; i < {o}; i = i + 1) $write(\" %0d\", tg[i]);"
        );
        let _ = writeln!(t, "    $write(\"\\n\");");
    }
    let _ = writeln!(t, "  end");
    let _ = writeln!(t, "endmodule");
    t
}

fn run(mut cmd: Command, what: &str) -> Result<String> {
    let out = cmd.output().with_context(|| format!("cannot run {what}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!(
            "{what} failed:\n{}",
            text.lines().take(40).collect::<Vec<_>>().join("\n")
        );
    }
    Ok(text)
}

/// What the models of one cell did in the bench.
#[derive(Debug, Default, Clone)]
struct CellStats {
    /// The steps compared in the first two phases.
    compared: u64,
    /// The output bits compared in the third phase (where the PDK model is 0 or 1).
    xbits: u64,
    /// The output bits of the third phase where ours is not the value of the PDK model.
    xmism: u64,
    /// The output bits of the third phase where the PDK model is `x` or `z` and ours is 0 or 1.
    xopt: u64,
    /// The steps of the fourth phase (a clock changes together with another input) where ours
    /// differs from the PDK model.
    clocked_differ: u64,
    /// The names of the output pins.
    outs: Vec<String>,
    /// Whether the function of each output is constant.
    constant: Vec<bool>,
    /// The changes between 0 and 1 of each output bit.
    toggles: Vec<u64>,
}

impl CellStats {
    /// The output pins that changed fewer than [`MIN_TOGGLES`] times and have no constant
    /// function.
    fn stuck(&self) -> Vec<String> {
        stuck_pins(&self.outs, &self.constant, &self.toggles)
    }

    /// The fewest changes of an output bit with a function that is not constant.
    fn min_toggles(&self) -> Option<u64> {
        self.toggles
            .iter()
            .zip(&self.constant)
            .filter(|(_, c)| !**c)
            .map(|(t, _)| *t)
            .min()
    }
}

/// The pins in `outs` that changed fewer than [`MIN_TOGGLES`] times and are not `constant`.
fn stuck_pins(outs: &[String], constant: &[bool], toggles: &[u64]) -> Vec<String> {
    outs.iter()
        .zip(constant)
        .zip(toggles)
        .filter(|((_, c), t)| !**c && **t < MIN_TOGGLES)
        .map(|((n, _), t)| format!("{n} ({t} changes)"))
        .collect()
}

/// What the models of one run of the bench did.
#[derive(Debug, Default)]
struct Report {
    /// The cells with no difference in the first two phases.
    equal: BTreeMap<String, CellStats>,
    /// The cells that differ in them, with the number of differing steps.
    differ: BTreeMap<String, u64>,
    /// The cells that differ in the third phase, with the number of differing output bits.
    x_differ: BTreeMap<String, u64>,
    /// The cells that differ in the fourth phase, with the number of differing steps.
    clocked_differ: BTreeMap<String, u64>,
    /// The cells with no PDK model file or no behaviour, which only had to compile.
    unchecked: Vec<String>,
    /// All the cells compared, equal or not, with the numbers of the run.
    stats: BTreeMap<String, CellStats>,
    /// The Verilator lines (`k step bits`) that disagree with `iverilog` on a defined value.
    verilator_differs: Vec<String>,
    /// How many Verilator lines were compared.
    verilator_compared: usize,
    /// The warnings of Verilator, with the models only.
    warnings: Vec<String>,
}

impl Report {
    /// The output pins that never moved, by cell.
    fn stuck(&self) -> BTreeMap<String, Vec<String>> {
        self.stats
            .iter()
            .filter_map(|(n, s)| {
                let v = s.stuck();
                (!v.is_empty()).then(|| (n.clone(), v))
            })
            .collect()
    }
}

fn parse_trace(text: &str) -> BTreeMap<(usize, usize), String> {
    let mut m = BTreeMap::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if let ["T", k, s, bits] = f[..]
            && let (Ok(k), Ok(s)) = (k.parse(), s.parse())
        {
            m.insert((k, s), bits.to_owned());
        }
    }
    m
}

/// The positions (among the input pins, in the order of the model) of the pins that clock or
/// enable the cell: the pins of `clocked_on` or the enable of a flop or latch, the clock of a
/// clock gate.
fn clock_inputs(m: &Master) -> Vec<usize> {
    let Some(s) = &m.seq else {
        return Vec::new();
    };
    let mut pins: Vec<u16> = Vec::new();
    if let Some(craft_db::library::Function::TruthTable { vars, .. }) = &s.clocked_on {
        pins.extend(vars.iter().filter_map(|v| match v {
            craft_db::library::FnVar::Pin(p) => Some(*p),
            craft_db::library::FnVar::State(_) => None,
        }));
    }
    if let Some(g) = &s.clock_gate {
        pins.push(g.clock);
    }
    let inputs: Vec<&str> = signal_pins(m)
        .filter(|p| p.direction == PinDirection::Input)
        .map(|p| p.name.as_str())
        .collect();
    pins.iter()
        .filter_map(|&p| {
            inputs
                .iter()
                .position(|n| *n == m.pins[usize::from(p)].name)
        })
        .collect()
}

/// Runs the bench of `cells` of `libs`: our models against the PDK models in `iverilog`, and
/// ours in Verilator.
fn compare(libs: &LibSet, cells: &[String]) -> Result<Report> {
    compare_with(libs, cells, &|t| t)
}

/// [`compare`] with `mutate` applied to the text of our models before the simulation: the
/// controls of the test, which a wrong model must fail.
fn compare_with(
    libs: &LibSet,
    cells: &[String],
    mutate: &dyn Fn(String) -> String,
) -> Result<Report> {
    let (iverilog, verilator, models) = (
        var("SC_IVERILOG"),
        var("SC_VERILATOR"),
        var("SC_SKY130_MODELS"),
    );
    let dir = tempfile::tempdir()?;
    let w = dir.path();
    let ids: Vec<LibCellId> = cells
        .iter()
        .map(|c| libs.cell(c).with_context(|| format!("no cell {c}")))
        .collect::<Result<_>>()?;
    let written = sc_io::verilog::write_cells(libs, &ids)
        .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let ours = mutate(written.text).replace(
        "\nmodule sky130_fd_sc_hd__",
        &format!("\nmodule {OURS}sky130_fd_sc_hd__"),
    );
    std::fs::write(w.join("ours.v"), &ours)?;
    let mut report = Report::default();
    // The cells that are compared: those with an output and a PDK model file.
    let mut with_pdk: Vec<(usize, &Master)> = Vec::new();
    let mut pdk_masters = Vec::new();
    for (k, c) in ids.iter().enumerate() {
        let m = libs.master(*c);
        let has_out = signal_pins(m).any(|p| p.direction == PinDirection::Output);
        let probe = model_files(&models, std::slice::from_ref(&m.name), &w.join("probe"));
        if has_out && probe.is_ok() {
            with_pdk.push((k, m));
            pdk_masters.push(m.name.clone());
        } else {
            report.unchecked.push(m.name.clone());
        }
    }
    let (files, include) = model_files(&models, &pdk_masters, &w.join("pdk"))?;
    let mut tb_both = String::from("`timescale 1ns/1ps\n");
    let mut tb_ours = String::from("`timescale 1ns/1ps\n");
    let mut top_both = String::from("module top;\n");
    let mut top_ours = String::from("module top;\n");
    let mut longest = 0;
    for &(k, m) in &with_pdk {
        let st = if is_state(m) { SEQ } else { COMB };
        longest = longest.max(st.total());
        let n = signal_pins(m)
            .filter(|p| p.direction == PinDirection::Input)
            .count()
            .max(1);
        let rows = stimulus(k, n, st, &clock_inputs(m));
        std::fs::write(w.join(format!("stim_{k}.mem")), mem_text(&rows))?;
        std::fs::write(
            w.join(format!("stimv_{k}.mem")),
            mem_text(&rows[..st.two_state()]),
        )?;
        tb_both.push_str(&bench(k, m, st, true));
        tb_ours.push_str(&bench(k, m, st, false));
        let _ = writeln!(top_both, "  tb_{k} t{k} ();");
        let _ = writeln!(top_ours, "  tb_{k} t{k} ();");
    }
    let end = format!(
        "  initial begin #{} $finish; end\nendmodule\n",
        longest * 10 + 100
    );
    tb_both.push_str(&top_both);
    tb_both.push_str(&end);
    tb_ours.push_str(&top_ours);
    tb_ours.push_str(&end);
    std::fs::write(w.join("tb_both.v"), &tb_both)?;
    std::fs::write(w.join("tb_ours.v"), &tb_ours)?;

    let mut cmd = Command::new(iverilog.join("bin/iverilog"));
    cmd.current_dir(w)
        .args(["-g2012", UNIT_DELAY_DEFINE, "-I"])
        .arg(&include)
        .args(["-o", "sim.vvp", "tb_both.v", "ours.v"])
        .args(&files);
    let log = run(cmd, "iverilog")?;
    if !log.trim().is_empty() {
        bail!(
            "iverilog printed:\n{}",
            log.lines().take(20).collect::<Vec<_>>().join("\n")
        );
    }
    let mut cmd = Command::new(iverilog.join("bin/vvp"));
    cmd.current_dir(w).arg("sim.vvp");
    let out = run(cmd, "vvp")?;
    let by_name: BTreeMap<&str, &Master> = with_pdk
        .iter()
        .map(|&(_, m)| (m.name.as_str(), m))
        .collect();
    for l in out.lines() {
        if let Some(r) = l.strip_prefix("RESULT ") {
            let f: Vec<&str> = r.split_whitespace().collect();
            let name = f[0].to_owned();
            let num = |i: usize| -> Result<u64> { Ok(f[i].parse::<u64>()?) };
            let (comp, mism) = (num(1)?, num(2)?);
            let m = by_name[name.as_str()];
            let out_pins: Vec<&craft_db::library::MasterPin> = signal_pins(m)
                .filter(|p| p.direction == PinDirection::Output)
                .collect();
            let toggles = f[8..]
                .iter()
                .map(|t| Ok(t.parse::<u64>()?))
                .collect::<Result<Vec<u64>>>()?;
            if toggles.len() != out_pins.len() || f[7] != "TG" {
                bail!(
                    "the result of {name} has {} toggle counts: {l}",
                    toggles.len()
                );
            }
            let stats = CellStats {
                compared: comp,
                xbits: num(3)?,
                xmism: num(4)?,
                xopt: num(5)?,
                clocked_differ: num(6)?,
                outs: out_pins.iter().map(|p| p.name.clone()).collect(),
                constant: out_pins
                    .iter()
                    .map(|p| is_constant(p.function.as_ref()))
                    .collect(),
                toggles,
            };
            if stats.clocked_differ > 0 {
                report
                    .clocked_differ
                    .insert(name.clone(), stats.clocked_differ);
            }
            if stats.xmism > 0 {
                report.x_differ.insert(name.clone(), stats.xmism);
            }
            if mism == 0 {
                report.equal.insert(name.clone(), stats.clone());
            } else {
                report.differ.insert(name.clone(), mism);
            }
            report.stats.insert(name, stats);
        } else if l.starts_with("MISMATCH") || l.starts_with("XMISMATCH") {
            eprintln!("{l}");
        }
    }
    let seen = report.equal.len() + report.differ.len();
    if seen != with_pdk.len() {
        bail!("{} cells reported of {}", seen, with_pdk.len());
    }
    let iv_trace = parse_trace(&out);

    // Verilator: the models alone, the same stimulus (the first two phases). The bench has no
    // warning of its own in the default set, so the warnings are those of the models.
    let build = Command::new(verilator.join("bin/verilator"))
        .current_dir(w)
        .args([
            "--binary",
            "--timing",
            "--top-module",
            "top",
            "-Mdir",
            "vobj",
        ])
        .args(["-o", "vsim", "tb_ours.v", "ours.v"])
        .output()
        .context("cannot run verilator")?;
    let blog = String::from_utf8_lossy(&build.stderr).into_owned();
    report.warnings = blog
        .lines()
        .filter(|l| l.starts_with("%Warning") || l.starts_with("%Error"))
        .map(str::to_owned)
        .collect();
    if !build.status.success() {
        bail!(
            "verilator failed:\n{}",
            blog.lines().take(40).collect::<Vec<_>>().join("\n")
        );
    }
    let mut cmd = Command::new(w.join("vobj/vsim"));
    cmd.current_dir(w);
    let vout = run(cmd, "the Verilator simulation")?;
    let v_trace = parse_trace(&vout);
    for ((k, s), bits) in &iv_trace {
        let two = with_pdk
            .iter()
            .find(|&&(i, _)| i == *k)
            .map_or(0, |&(_, m)| {
                if is_state(m) { SEQ } else { COMB }.two_state()
            });
        if *s < WARM_UP || *s >= two || bits.chars().any(|c| c != '0' && c != '1') {
            continue;
        }
        report.verilator_compared += 1;
        if v_trace.get(&(*k, *s)) != Some(bits) {
            report.verilator_differs.push(format!(
                "tb_{k} step {s}: iverilog {bits}, verilator {:?}",
                v_trace.get(&(*k, *s))
            ));
        }
    }
    Ok(report)
}

fn libs() -> LibSet {
    crate::timing::design::sky130().expect("the sky130 library set")
}

/// Cells with no output pin or no PDK model file: they only have to compile.
const PHYSICAL: [&str; 6] = [
    "sky130_fd_sc_hd__diode_2",
    "sky130_fd_sc_hd__fill_1",
    "sky130_fd_sc_hd__fill_2",
    "sky130_fd_sc_hd__fill_4",
    "sky130_fd_sc_hd__fill_8",
    "sky130_fd_sc_hd__tapvpwrvgnd_1",
];

fn print(r: &Report) {
    let min = r
        .stats
        .values()
        .filter_map(CellStats::min_toggles)
        .min()
        .unwrap_or(0);
    let xcmp: u64 = r.stats.values().map(|s| s.xbits).sum();
    let xopt: u64 = r.stats.values().map(|s| s.xopt).sum();
    eprintln!(
        "equal {}, differ {:?}, x differ {:?}, clocked differ {:?}, unchecked {}, fewest changes of an output bit {min}, x phase: {xcmp} bits compared, {xopt} bits where the PDK model is x or z and ours is defined, verilator lines compared {}, differ {}, warnings {}",
        r.equal.len(),
        r.differ,
        r.x_differ,
        r.clocked_differ,
        r.unchecked.len(),
        r.verilator_compared,
        r.verilator_differs.len(),
        r.warnings.len()
    );
}

/// What every comparison of the kit models must show besides equal outputs: the output bits
/// moved (the checker of the walk can fail) and the compared steps are no empty run.
fn assert_moved(r: &Report) {
    for (name, s) in &r.stats {
        assert!(s.compared > 1000, "{name}: {} steps", s.compared);
    }
    let stuck = r.stuck();
    assert!(
        stuck.is_empty(),
        "output pins that never changed: {stuck:#?}"
    );
}

/// What the third and fourth phases of a comparison show, which the manual does not decide:
///
/// - With an input at `x` or `z`, ours differs from the PDK model (where the PDK model is 0 or 1)
///   only in flops with an asynchronous clear or preset. The event of the control going to `x`
///   or `z` is a `negedge` to the sensitivity list, so the block runs and loads the data, while
///   the PDK table keeps a value that holds in both readings of the control.
/// - With a clock changing together with another input, the data or control meets the edge in
///   the same time step, and the result depends on the order in which each model evaluates it.
///   Only cells with a clock or enable differ.
fn assert_x_and_clocked(libs: &LibSet, r: &Report) {
    for name in r.x_differ.keys() {
        let m = libs.master(libs.cell(name).unwrap());
        let s = m
            .seq
            .as_ref()
            .unwrap_or_else(|| panic!("{name} has no state and differs with x or z"));
        assert!(
            s.kind == SeqKind::Flop && (s.clear.is_some() || s.preset.is_some()),
            "{name} differs with x or z and is no flop with a clear or preset"
        );
    }
    for name in r.clocked_differ.keys() {
        assert!(
            is_state(libs.master(libs.cell(name).unwrap())),
            "{name} has no clock and differs when the clock changes with another input"
        );
    }
    let xbits: u64 = r.stats.values().map(|s| s.xbits).sum();
    assert!(xbits > 1000, "{xbits} output bits compared in the x phase");
}

#[test]
fn every_pair_of_inputs_changes_together_in_the_second_phase() {
    for w in 2..=9 {
        let rows = stimulus(1, w, SEQ, &[]);
        let two = &rows[SEQ.single - 1..SEQ.two_state()];
        // The first of these rows is the last of the first phase: each step changes two bits.
        let mut seen: BTreeSet<(usize, usize, bool, bool)> = BTreeSet::new();
        for pair in two.windows(2) {
            let ch: Vec<usize> = (0..w).filter(|&i| pair[0][i] != pair[1][i]).collect();
            assert_eq!(ch.len(), 2, "w {w}: {ch:?}");
            seen.insert((ch[0], ch[1], pair[1][ch[0]] == b'1', pair[1][ch[1]] == b'1'));
        }
        // Each input goes both ways in some pair.
        for bit in 0..w {
            for to in [false, true] {
                assert!(
                    seen.iter()
                        .any(|&(a, b, x, y)| (a == bit && x == to) || (b == bit && y == to)),
                    "w {w}: input {bit} never goes to {to} in a pair"
                );
            }
        }
        // Every pair, and for the smaller cells every pair with every pair of directions: a
        // control released together with a clock edge, and both controls released together.
        for i in 0..w {
            for j in (i + 1)..w {
                assert!(
                    seen.iter().any(|&(a, b, _, _)| (a, b) == (i, j)),
                    "w {w}: the pair {i}, {j} never changes together"
                );
                if (4..=6).contains(&w) {
                    for (x, y) in [(false, false), (false, true), (true, false), (true, true)] {
                        assert!(
                            seen.contains(&(i, j, x, y)),
                            "w {w}: the pair {i}, {j} never goes to {x}, {y}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn inputs_of_the_walk_go_to_x_and_z_and_come_back() {
    let rows = stimulus(3, 5, SEQ, &[]);
    let tail = &rows[SEQ.two_state()..SEQ.two_state() + SEQ.xz];
    assert_eq!(rows.len(), SEQ.total());
    let has = |c: u8| tail.iter().any(|r| r.contains(&c));
    assert!(has(b'x') && has(b'z'));
    // At most one input is undefined at a time, and the walk ends with the excursions closed
    // often: a fifth of the rows or more are fully defined.
    assert!(
        tail.iter()
            .all(|r| r.iter().filter(|&&c| c == b'x' || c == b'z').count() <= 1)
    );
    let defined = tail
        .iter()
        .filter(|r| r.iter().all(|&c| c == b'0' || c == b'1'))
        .count();
    assert!(defined * 5 >= tail.len(), "{defined} of {}", tail.len());
    // The first two phases have no x or z.
    assert!(
        rows[..SEQ.two_state()]
            .iter()
            .all(|r| r.iter().all(|&c| c == b'0' || c == b'1'))
    );
    // The second phase leaves out the pairs with a clock, the fourth has only those.
    let rows = stimulus(3, 4, SEQ, &[0]);
    for pair in rows[SEQ.single - 1..SEQ.two_state()].windows(2) {
        assert_eq!(pair[0][0], pair[1][0], "input 0 changed");
    }
    let last = &rows[SEQ.total() - SEQ.clocked - 1..];
    assert!(last[0].iter().all(|&c| c == b'0' || c == b'1'));
    for pair in last.windows(2) {
        let ch: Vec<usize> = (0..4).filter(|&i| pair[0][i] != pair[1][i]).collect();
        assert!(ch.len() == 2 && ch.contains(&0), "{ch:?}");
    }
}

#[test]
fn the_toggle_check_names_a_pin_that_never_moves_and_not_a_constant_one() {
    let outs = ["Q".to_owned(), "Q_N".to_owned(), "HI".to_owned()];
    // Q_N stuck at a value, HI is a tie cell output.
    let stuck = stuck_pins(&outs, &[false, false, true], &[40, 0, 0]);
    assert_eq!(stuck, ["Q_N (0 changes)"]);
    // Two changes are too few, three are enough.
    assert_eq!(
        stuck_pins(&outs, &[false, false, true], &[40, 2, 0]),
        ["Q_N (2 changes)"]
    );
    assert_eq!(
        stuck_pins(&outs, &[false, false, true], &[40, 3, 0]),
        Vec::<String>::new()
    );
    assert!(is_constant(Some(&Function::TruthTable {
        vars: vec![],
        bits: 1
    })));
    assert!(!is_constant(Some(&Function::TruthTable {
        vars: vec![craft_db::library::FnVar::Pin(0)],
        bits: 0b10
    })));
}

#[test]
#[ignore = "needs iverilog, Verilator and the PDK models of `nix develop .#ref`"]
fn our_models_equal_the_pdk_models_for_every_cell_of_the_routed_ibex() {
    let libs = libs();
    let cells = ibex_cells();
    let r = compare(&libs, &cells).unwrap();
    print(&r);
    assert!(r.differ.is_empty(), "cells that differ: {:?}", r.differ);
    assert_x_and_clocked(&libs, &r);
    assert_eq!(r.equal.len() + r.unchecked.len(), cells.len());
    assert_eq!(r.unchecked, PHYSICAL, "{:?}", r.unchecked);
    assert_moved(&r);
    // The kinds of cell the netlist has are in it.
    for c in [
        "dfrtp_1",
        "dfsbp_1",
        "dfxbp_1",
        "edfxtp_1",
        "edfxbp_1",
        "sdlclkp_1",
        "conb_1",
        "xor2_1",
        "mux2_1",
        "fa_1",
        "ha_1",
        "a2111oi_0",
    ] {
        assert!(
            r.equal.contains_key(&format!("sky130_fd_sc_hd__{c}")),
            "{c}"
        );
    }
    assert!(r.verilator_compared > 100_000, "{}", r.verilator_compared);
    assert!(
        r.verilator_differs.is_empty(),
        "Verilator differs from iverilog: {:?}",
        &r.verilator_differs[..r.verilator_differs.len().min(5)]
    );
    assert!(
        r.warnings.is_empty(),
        "Verilator warnings: {:#?}",
        r.warnings
    );
}

/// The cells of the PDK that have both a latch or a flop with clear and preset, the clock gate
/// without a test pin, the latches and the three-state cells, next to the ones of ibex.
#[test]
#[ignore = "needs iverilog, Verilator and the PDK models of `nix develop .#ref`"]
fn our_models_equal_the_pdk_models_for_the_other_kinds_of_cell() {
    let libs = libs();
    let cells: Vec<String> = [
        "dfbbp_1",
        "dfbbn_1",
        "dfstp_1",
        "dfrtn_1",
        "dfxtp_2",
        "sdfxtp_1",
        "sdfrtp_1",
        "sdfbbp_1",
        "dlxtp_1",
        "dlxtn_1",
        "dlxbp_1",
        "dlrtp_1",
        "dlrtn_1",
        "dlclkp_1",
        "sdlclkp_2",
        "ebufn_1",
        "einvp_1",
        "einvn_1",
        "mux4_1",
        "conb_1",
    ]
    .iter()
    .map(|c| format!("sky130_fd_sc_hd__{c}"))
    .collect();
    let r = compare(&libs, &cells).unwrap();
    print(&r);
    assert!(r.differ.is_empty(), "cells that differ: {:?}", r.differ);
    assert_x_and_clocked(&libs, &r);
    assert!(r.unchecked.is_empty(), "{:?}", r.unchecked);
    assert_moved(&r);
    assert!(r.verilator_differs.is_empty(), "{:?}", r.verilator_differs);
    assert!(
        r.warnings.is_empty(),
        "Verilator warnings: {:#?}",
        r.warnings
    );
}

// ---- Race: structures of the clock tree, in both declaration orders.

/// A bench of `insts` (instance lines of `top`, in the order given) driven by `stmts` (one
/// group of statements for each cycle, applied while the clock `clk` is low), which shows
/// the signals `show` (a comma-separated list, one bit each) after each cycle. The lines are
/// `cycle bits`.
fn race_bench(decl: &str, insts: &[String], stmts: &[String], show: &str) -> String {
    let fmt = "%b".repeat(show.split(',').count());
    let mut tb = format!(
        "`timescale 1ns/1ps\nmodule tb;\n  reg clk, a, en;\n{decl}{}  initial begin\n    clk = 0; a = 0; en = 0;\n",
        insts.join("")
    );
    for (i, s) in stmts.iter().enumerate() {
        let _ = writeln!(
            tb,
            "    {s} #5 clk = 1; #5 clk = 0; #1 $display(\"{i} {fmt}\", {show});"
        );
    }
    tb.push_str("    $finish;\n  end\nendmodule\n");
    tb
}

#[derive(Clone, Copy, Debug)]
enum Sim {
    Verilator,
    Iverilog,
}

/// Runs the bench with the models `models` in `sim` and returns its lines.
fn race_run(sim: Sim, models: &str, tb: &str) -> Result<Vec<String>> {
    let dir = tempfile::tempdir()?;
    let w = dir.path();
    std::fs::write(w.join("tb.v"), tb)?;
    std::fs::write(w.join("models.v"), models)?;
    let out = match sim {
        Sim::Verilator => {
            let verilator = var("SC_VERILATOR");
            let out = Command::new(verilator.join("bin/verilator"))
                .current_dir(w)
                .args([
                    "--binary",
                    "--timing",
                    "--top-module",
                    "tb",
                    "-Mdir",
                    "obj",
                    "tb.v",
                    "models.v",
                ])
                .output()?;
            let log = String::from_utf8_lossy(&out.stderr).into_owned();
            if !out.status.success() || log.contains("%Warning") {
                bail!(
                    "verilator:\n{}",
                    log.lines().take(30).collect::<Vec<_>>().join("\n")
                );
            }
            let mut cmd = Command::new(w.join("obj/Vtb"));
            cmd.current_dir(w);
            run(cmd, "the Verilator simulation")?
        }
        Sim::Iverilog => {
            let iverilog = var("SC_IVERILOG");
            let mut cmd = Command::new(iverilog.join("bin/iverilog"));
            cmd.current_dir(w)
                .args(["-g2012", "-o", "sim.vvp", "tb.v", "models.v"]);
            let log = run(cmd, "iverilog")?;
            if !log.trim().is_empty() {
                bail!("iverilog printed:\n{log}");
            }
            let mut cmd = Command::new(iverilog.join("bin/vvp"));
            cmd.current_dir(w).arg("sim.vvp");
            run(cmd, "vvp")?
        }
    };
    Ok(out
        .lines()
        .filter(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|f| f.parse::<u32>().is_ok())
        })
        .map(str::to_owned)
        .collect())
}

fn models_of(cells: &[&str]) -> String {
    let libs = libs();
    let ids: Vec<LibCellId> = cells
        .iter()
        .map(|c| libs.cell(&format!("sky130_fd_sc_hd__{c}")).unwrap())
        .collect();
    sc_io::verilog::write_cells(&libs, &ids).unwrap().text
}

/// The models with blocking assignments in flops and latches: the race that the models remove.
fn blocking(models: &str) -> String {
    // A latch with a blocking assignment is a combinational latch to Verilator.
    format!(
        "/* verilator lint_off LATCH */\n{}",
        models
            .replace("sc_q <=", "sc_q =")
            .replace("sc_lat <=", "sc_lat =")
    )
}

/// A structure of the race checks.
struct Structure {
    /// The cells of the models.
    cells: &'static [&'static str],
    /// The declarations after `reg clk, a, en;`.
    decl: &'static str,
    /// The instance lines, launch side first.
    insts: Vec<String>,
    /// What the bench shows after each cycle.
    show: &'static str,
    /// The line of cycle `i` for the inputs `a` and `en` of the cycles: the outputs of the
    /// registers by the manual.
    want: fn(&[(u8, u8)]) -> Vec<String>,
}

const CYCLES: usize = 120;

fn inputs() -> Vec<(u8, u8)> {
    let mut rng = Rng(11);
    (0..CYCLES)
        .map(|_| ((rng.next() & 1) as u8, (rng.next() & 1) as u8))
        .collect()
}

fn stmts_of(ins: &[(u8, u8)]) -> Vec<String> {
    ins.iter()
        .map(|(a, en)| format!("a = 1'b{a}; en = 1'b{en};"))
        .collect()
}

/// The result of `s` with the models `models` in `sim` and the instances in the given order.
fn structure_run(s: &Structure, sim: Sim, models: &str, reversed: bool) -> Result<Vec<String>> {
    let mut insts = s.insts.clone();
    if reversed {
        insts.reverse();
    }
    let tb = race_bench(s.decl, &insts, &stmts_of(&inputs()), s.show);
    race_run(sim, models, &tb)
}

/// Checks `s`: in both declaration orders and both simulators our models give the registers of
/// the manual (`iverilog` from the cycle `skip` on, as the flops start at `x`).
fn check_structure(s: &Structure, skip: usize) {
    let models = models_of(s.cells);
    let want = (s.want)(&inputs());
    for sim in [Sim::Verilator, Sim::Iverilog] {
        let from = if matches!(sim, Sim::Iverilog) {
            skip
        } else {
            0
        };
        for reversed in [false, true] {
            let got = structure_run(s, sim, &models, reversed).unwrap();
            assert_eq!(got.len(), want.len(), "{sim:?} reversed {reversed}");
            assert_eq!(
                got[from..],
                want[from..],
                "{sim:?} reversed {reversed}: the outputs differ from the registers"
            );
        }
    }
}

/// The latches of the models as `always @*` blocks, the form that Verilator turns into
/// combinational logic with a blocking assignment. `pragmas` adds the `lint_off` of the two
/// warnings that it gives.
fn star_latches(models: &str, pragmas: bool) -> String {
    let mut out = if pragmas {
        String::from("/* verilator lint_off COMBDLY */\n/* verilator lint_off LATCH */\n")
    } else {
        String::new()
    };
    for l in models.lines() {
        if l.trim_start().starts_with("always @(")
            && !l.contains("posedge")
            && !l.contains("negedge")
        {
            let rest = &l[l.find(')').unwrap() + 1..];
            let _ = writeln!(out, "  always @*{rest}");
        } else {
            out.push_str(l);
            out.push('\n');
        }
    }
    out
}

/// The control: with blocking assignments the result of the structure differs from the manual
/// in at least one order of Verilator, so the check above can fail.
fn blocking_differs(s: &Structure) -> bool {
    let models = blocking(&models_of(s.cells));
    let want = (s.want)(&inputs());
    [false, true]
        .iter()
        .any(|&rev| structure_run(s, Sim::Verilator, &models, rev).unwrap() != want)
}

/// A capture flop with a clock that passes two buffers (the first structure of the clock
/// tree).
fn buffered_clock() -> Structure {
    Structure {
        cells: &["clkbuf_16", "dfxtp_1"],
        decl: "  wire c1, c2, q1, q2;\n",
        insts: vec![
            "  sky130_fd_sc_hd__dfxtp_1 f1 (.D(a), .CLK(clk), .Q(q1));\n".to_owned(),
            "  sky130_fd_sc_hd__clkbuf_16 b1 (.A(clk), .X(c1));\n".to_owned(),
            "  sky130_fd_sc_hd__clkbuf_16 b2 (.A(c1), .X(c2));\n".to_owned(),
            "  sky130_fd_sc_hd__dfxtp_1 f2 (.D(q1), .CLK(c2), .Q(q2));\n".to_owned(),
        ],
        show: "q1,q2",
        // q1 is the input of this cycle, q2 the input of the cycle before.
        want: |ins| {
            (0..ins.len())
                .map(|i| {
                    let prev = if i == 0 { 0 } else { ins[i - 1].0 };
                    format!("{i} {}{prev}", ins[i].0)
                })
                .collect()
        },
    }
}

/// A capture flop behind a clock gate and a buffer (the second structure).
fn gated_clock() -> Structure {
    Structure {
        cells: &["dlclkp_1", "clkbuf_4", "dfxtp_1"],
        decl: "  wire gclk, leaf, q1, q2;\n",
        insts: vec![
            "  sky130_fd_sc_hd__dfxtp_1 f1 (.D(a), .CLK(clk), .Q(q1));\n".to_owned(),
            "  sky130_fd_sc_hd__dlclkp_1 icg (.CLK(clk), .GATE(en), .GCLK(gclk));\n".to_owned(),
            "  sky130_fd_sc_hd__clkbuf_4 b1 (.A(gclk), .X(leaf));\n".to_owned(),
            "  sky130_fd_sc_hd__dfxtp_1 f2 (.D(q1), .CLK(leaf), .Q(q2));\n".to_owned(),
        ],
        show: "q1,q2",
        // q2 takes the old q1 in a cycle with the enable on, and holds otherwise.
        want: |ins| {
            let (mut q1, mut q2) = (0u8, 0u8);
            ins.iter()
                .enumerate()
                .map(|(i, &(a, en))| {
                    if en == 1 {
                        q2 = q1;
                    }
                    q1 = a;
                    format!("{i} {q1}{q2}")
                })
                .collect()
        },
    }
}

/// A transparent-high latch between two flops on one clock (the third structure): the latch
/// opens at the edge that the second flop captures at.
fn latch_in_the_data_path() -> Structure {
    Structure {
        cells: &["dfxtp_1", "dlxtp_1"],
        decl: "  wire q1, lq, q2;\n",
        insts: vec![
            "  sky130_fd_sc_hd__dfxtp_1 f1 (.D(a), .CLK(clk), .Q(q1));\n".to_owned(),
            "  sky130_fd_sc_hd__dlxtp_1 l1 (.D(q1), .GATE(clk), .Q(lq));\n".to_owned(),
            "  sky130_fd_sc_hd__dfxtp_1 f2 (.D(lq), .CLK(clk), .Q(q2));\n".to_owned(),
        ],
        show: "q1,lq,q2",
        // The latch follows q1 while the clock is high, so it holds the input of this cycle at
        // the end; the second flop captured what the latch held before the edge.
        want: |ins| {
            (0..ins.len())
                .map(|i| {
                    let prev = if i == 0 { 0 } else { ins[i - 1].0 };
                    format!("{i} {}{}{prev}", ins[i].0, ins[i].0)
                })
                .collect()
        },
    }
}

#[test]
#[ignore = "needs iverilog and Verilator of `nix develop .#ref`"]
fn a_buffered_clock_gives_the_registers_in_both_orders() {
    check_structure(&buffered_clock(), 3);
}

#[test]
#[ignore = "needs iverilog and Verilator of `nix develop .#ref`"]
fn a_gated_clock_gives_the_registers_in_both_orders() {
    check_structure(&gated_clock(), 12);
}

/// A transparent-low latch between two flops on one clock: it closes at the edge that the
/// second flop captures at, while the first flop changes.
fn closing_latch_in_the_data_path() -> Structure {
    Structure {
        cells: &["dfxtp_1", "dlxtn_1"],
        decl: "  wire q1, lq, q2;\n",
        insts: vec![
            "  sky130_fd_sc_hd__dfxtp_1 f1 (.D(a), .CLK(clk), .Q(q1));\n".to_owned(),
            "  sky130_fd_sc_hd__dlxtn_1 l1 (.D(q1), .GATE_N(clk), .Q(lq));\n".to_owned(),
            "  sky130_fd_sc_hd__dfxtp_1 f2 (.D(lq), .CLK(clk), .Q(q2));\n".to_owned(),
        ],
        show: "q1,lq,q2",
        // The latch is open again after the falling edge and follows q1; the second flop
        // captured the value that the latch held when it closed.
        want: |ins| {
            (0..ins.len())
                .map(|i| {
                    let prev = if i == 0 { 0 } else { ins[i - 1].0 };
                    format!("{i} {}{}{prev}", ins[i].0, ins[i].0)
                })
                .collect()
        },
    }
}

#[test]
#[ignore = "needs iverilog and Verilator of `nix develop .#ref`"]
fn a_latch_that_closes_at_the_edge_gives_the_registers_in_both_orders() {
    check_structure(&closing_latch_in_the_data_path(), 3);
}

#[test]
#[ignore = "needs iverilog and Verilator of `nix develop .#ref`"]
fn a_latch_in_the_data_path_gives_the_registers_in_both_orders() {
    check_structure(&latch_in_the_data_path(), 3);
}

/// The controls of the clock structures: with blocking assignments in the models the buffered
/// and the gated clock give a result that differs from the registers of the manual in at least
/// one order, so the checks above can fail.
#[test]
#[ignore = "needs Verilator of `nix develop .#ref`"]
fn blocking_assignments_break_the_clock_structures() {
    let mut held = Vec::new();
    for (name, s) in [
        ("buffered clock", buffered_clock()),
        ("gated clock", gated_clock()),
    ] {
        if !blocking_differs(&s) {
            held.push(name);
        }
    }
    assert!(
        held.is_empty(),
        "the blocking models give the registers in both orders for: {held:?}"
    );
}

/// The latches stay nonblocking in Verilator: the models as written build with no warning (the
/// race checks above fail on any), and the same latches as `always @*` blocks, which Verilator
/// turns into blocking assignments, are reported as `COMBDLY` (a model with the explicit list
/// removed by hand is the mutation). The structures with a latch give the registers of the
/// manual in both orders with either form, so no structure of the clock tree separates them.
#[test]
#[ignore = "needs Verilator of `nix develop .#ref`"]
fn explicit_sensitivity_lists_keep_the_latch_assignments_nonblocking() {
    let s = latch_in_the_data_path();
    let models = models_of(&["dfxtp_1", "dlxtp_1", "dlclkp_1"]);
    let tb = race_bench(s.decl, &s.insts, &stmts_of(&inputs()), s.show);
    assert!(models.contains("always @(GATE or D)") && !models.contains("always @*"));
    assert!(race_run(Sim::Verilator, &models, &tb).is_ok());
    let star = star_latches(&models, false);
    assert!(star.contains("always @*") && !star.contains("always @(GATE or D)"));
    let e = race_run(Sim::Verilator, &star, &tb)
        .unwrap_err()
        .to_string();
    assert!(e.contains("COMBDLY"), "{e}");
    // With the warning off the star form runs, and gives the registers of the manual.
    let got = race_run(Sim::Verilator, &star_latches(&models, true), &tb).unwrap();
    assert_eq!(got, (s.want)(&inputs()));
}

/// A shift register of three `dfxtp_1` flops on one clock in the order `order` of the
/// declarations, simulated in Verilator with the model text `models`. Returns the lines of
/// outputs after each clock cycle.
fn shift_register(models: &str, order: [u32; 3], cycles: u32) -> Result<Vec<String>> {
    let mut body = Vec::new();
    for i in order {
        let d = if i == 1 {
            "a".to_owned()
        } else {
            format!("q{}", i - 1)
        };
        body.push(format!(
            "  sky130_fd_sc_hd__dfxtp_1 f{i} (.D({d}), .CLK(clk), .Q(q{i}));\n"
        ));
    }
    let mut rng = Rng(7);
    let stmts: Vec<String> = (0..cycles)
        .map(|_| format!("a = 1'b{};", rng.next() & 1))
        .collect();
    let tb = race_bench("  wire q1, q2, q3;\n", &body, &stmts, "q1,q2,q3");
    race_run(Sim::Verilator, models, &tb)
}

/// The outputs the shift register has after each cycle: `q1` the input of this cycle, `q2` that
/// of the cycle before and `q3` that of the cycle before that.
fn expected_shift(cycles: u32) -> Vec<String> {
    let mut rng = Rng(7);
    let a: Vec<u64> = (0..cycles).map(|_| rng.next() & 1).collect();
    (0..cycles as usize)
        .map(|i| {
            let at = |back: usize| if i >= back { a[i - back] } else { 0 };
            format!("{i} {}{}{}", at(0), at(1), at(2))
        })
        .collect()
}

#[test]
#[ignore = "needs Verilator of `nix develop .#ref`"]
fn a_shift_register_gives_the_same_result_in_both_declaration_orders() {
    let models = models_of(&["dfxtp_1"]);
    let want = expected_shift(200);
    for order in [[3, 2, 1], [1, 2, 3], [2, 3, 1]] {
        let got = shift_register(&models, order, 200).unwrap();
        assert_eq!(got, want, "{order:?}");
    }
}

/// The test above can fail: the same flop with a blocking assignment gives different results
/// in the two orders, the race that the models remove.
#[test]
#[ignore = "needs Verilator of `nix develop .#ref`"]
fn a_blocking_flop_depends_on_the_declaration_order() {
    let models = models_of(&["dfxtp_1"]);
    assert!(models.contains("sc_q <= D;"), "{models}");
    let blocking = blocking(&models);
    let want = expected_shift(200);
    let capture_first = shift_register(&blocking, [3, 2, 1], 200).unwrap();
    let launch_first = shift_register(&blocking, [1, 2, 3], 200).unwrap();
    assert!(
        capture_first == want || launch_first == want,
        "neither order is the shift register"
    );
    assert_ne!(
        capture_first, launch_first,
        "the blocking model has no race in Verilator"
    );
}

/// A wrong model is found: one change in each of the kinds of cell, including the release order
/// of two controls, the phase of the latch of a clock gate, the edge of a flop and the polarity
/// of a three-state output.
#[test]
#[ignore = "needs iverilog, Verilator and the PDK models of `nix develop .#ref`"]
fn a_wrong_model_is_found_by_the_comparison() {
    let libs = libs();
    let cells: Vec<String> = [
        "dfrtp_1", "nand2_1", "dlclkp_1", "dlxtp_1", "dfbbp_1", "xor2_1", "ebufn_1", "dfxbp_1",
    ]
    .iter()
    .map(|c| format!("sky130_fd_sc_hd__{c}"))
    .collect();
    let fine = compare(&libs, &cells).unwrap();
    assert!(fine.differ.is_empty(), "{:?}", fine.differ);
    assert_moved(&fine);
    let mutants: [(&str, &str, &str); 11] = [
        ("dfrtp_1", "sc_q <= 1'b0;", "sc_q <= 1'b1;"),
        ("dfrtp_1", "posedge CLK", "negedge CLK"),
        ("nand2_1", "~A | ~B", "~A | B"),
        ("dlclkp_1", "CLK & sc_lat", "CLK | sc_lat"),
        // The latch of the clock gate is transparent in the wrong half cycle.
        ("dlclkp_1", "if (!CLK) sc_lat", "if (CLK) sc_lat"),
        ("dlxtp_1", "if (GATE) sc_q <= D;", "if (!GATE) sc_q <= D;"),
        (
            "dfbbp_1",
            "if (sc_clear & sc_preset) sc_q <= 1'b1;",
            "if (sc_clear & sc_preset) sc_q <= 1'b0;",
        ),
        // The control that stays active after the other ends gives the wrong value.
        (
            "dfbbp_1",
            "else if (sc_clear) sc_q <= 1'b0;",
            "else if (sc_clear) sc_q <= 1'b1;",
        ),
        ("xor2_1", "A ^ B", "A | B"),
        // The three-state output is high impedance while it is enabled.
        ("ebufn_1", "TE_B ? 1'bz : A", "TE_B ? A : 1'bz"),
        // An output tied to a constant: found by the comparison and named by the toggle check.
        ("dfxbp_1", "assign Q_N = sc_qn;", "assign Q_N = 1'b0;"),
    ];
    for (cell, from, to) in mutants {
        let name = format!("sky130_fd_sc_hd__{cell}");
        let r = compare_with(&libs, &cells, &|t| {
            // Only the module of `cell` changes.
            let a = t.find(&format!("module {name} ")).unwrap();
            let b = a + t[a..].find("endmodule").unwrap();
            assert!(
                t[a..b].contains(from),
                "{cell}: no `{from}` in\n{}",
                &t[a..b]
            );
            format!("{}{}{}", &t[..a], t[a..b].replacen(from, to, 1), &t[b..])
        })
        .unwrap();
        assert_eq!(
            r.differ.keys().collect::<Vec<_>>(),
            [&name],
            "{cell} `{from}`: {:?}",
            r.differ
        );
        if to.contains("1'b0;") && from.contains("Q_N") {
            let stuck = r.stuck();
            assert_eq!(
                stuck.keys().collect::<Vec<_>>(),
                [&name],
                "the tied pin is named: {stuck:?}"
            );
            assert!(stuck[&name][0].starts_with("Q_N "), "{stuck:?}");
        }
    }
}

/// Every cell of the kit with a PDK model: our model equals it, and the cells with no PDK model
/// or no output are the ones that only compile.
#[test]
#[ignore = "needs iverilog, Verilator and the PDK models of `nix develop .#ref`"]
fn our_models_equal_the_pdk_models_for_the_whole_sky130_kit() {
    let libs = libs();
    let cells: Vec<String> = (0..libs.cell_count())
        .map(|i| libs.master(LibCellId::new(i)).name.clone())
        .collect();
    let r = compare(&libs, &cells).unwrap();
    print(&r);
    eprintln!("unchecked {:?}", r.unchecked);
    assert!(r.differ.is_empty(), "cells that differ: {:?}", r.differ);
    assert_x_and_clocked(&libs, &r);
    assert_eq!(r.equal.len() + r.unchecked.len(), cells.len());
    assert_moved(&r);
    assert!(
        r.verilator_differs.is_empty(),
        "{:?}",
        &r.verilator_differs[..r.verilator_differs.len().min(5)]
    );
    assert!(r.warnings.is_empty(), "{:#?}", r.warnings);
}

/// The cells of the PDK the writer cannot express, each with the code of its error, and
/// the number of cells written. The writer refuses these only, so a library with one of
/// them needs a model by hand.
#[test]
#[ignore = "needs the sky130 kit of `nix develop .#ref`"]
fn the_cells_the_writer_refuses_in_the_sky130_kit() {
    let libs = libs();
    let mut refused: BTreeMap<String, String> = BTreeMap::new();
    let mut written = 0;
    for i in 0..libs.cell_count() {
        let id = LibCellId::new(i);
        match sc_io::verilog::write_cells(&libs, &[id]) {
            Ok(_) => written += 1,
            Err(d) => {
                refused.insert(libs.master(id).name.clone(), d.code().as_str().to_owned());
            }
        }
    }
    eprintln!("written {written}, refused {refused:#?}");
    assert_eq!(written + refused.len(), libs.cell_count() as usize);
    assert!(refused.is_empty(), "{refused:#?}");
}

// ---- Kinds the kit has no cell for, against a reference written from the manual.

/// The cell `cell` of the kit with `f` applied to it: the pins of a real cell with another
/// sequential part.
fn variant(libs: &LibSet, cell: &str, f: impl FnOnce(&mut Master)) -> Master {
    let mut m = libs
        .master(libs.cell(&format!("sky130_fd_sc_hd__{cell}")).unwrap())
        .clone();
    f(&mut m);
    m
}

/// A reference: gets the settled input values of the step before and of this step and returns the
/// output values (`None` for an unknown one).
type Step = dyn FnMut(&[bool], &[bool]) -> Vec<Option<bool>>;

/// The result of a run against a reference: the output bits compared and the bits that differ.
#[derive(Debug, PartialEq, Eq)]
struct RefResult {
    compared: u64,
    differ: u64,
}

/// Simulates the model of `m` (text `mutate`d) in `sim` on a walk of `st` steps whose pairs
/// leave out the inputs `apart`, and compares each output bit that `reference` gives with
/// the simulation after the warm-up. `reference(prev, cur)` gets the settled input values of the
/// step before and of this step (in the order of the input pins) and returns the output values
/// by the manual, `None` for an unknown one.
fn ref_run(
    m: &Master,
    st: Steps,
    apart: &[usize],
    sim: Sim,
    mutate: &dyn Fn(String) -> String,
    reference: &mut Step,
) -> Result<RefResult> {
    let models = mutate(
        sc_io::verilog::write_masters(&[m])
            .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?
            .text,
    );
    let ins: Vec<&str> = signal_pins(m)
        .filter(|p| p.direction == PinDirection::Input)
        .map(|p| p.name.as_str())
        .collect();
    let outs: Vec<&str> = signal_pins(m)
        .filter(|p| p.direction == PinDirection::Output)
        .map(|p| p.name.as_str())
        .collect();
    let (w, o) = (ins.len(), outs.len());
    let rows = stimulus(99, w, st, apart);
    let conns: Vec<String> = ins
        .iter()
        .enumerate()
        .map(|(i, n)| format!(".{n}(v[{i}])"))
        .chain(
            outs.iter()
                .enumerate()
                .map(|(i, n)| format!(".{n}(o[{i}])")),
        )
        .collect();
    let tb = format!(
        "module tb;\n  reg [{}:0] mem [0:{}];\n  reg [{}:0] v;\n  wire [{}:0] o;\n  {} u ({});\n  integer s;\n  initial begin\n    $readmemb(\"stim.mem\", mem);\n    for (s = 0; s < {}; s = s + 1) begin v = mem[s]; #10; $display(\"T %0d %b\", s, o); end\n    $finish;\n  end\nendmodule\n",
        w - 1,
        rows.len() - 1,
        w - 1,
        o - 1,
        m.name,
        conns.join(", "),
        rows.len()
    );
    let dir = tempfile::tempdir()?;
    let d = dir.path();
    std::fs::write(d.join("tb.v"), tb)?;
    std::fs::write(d.join("models.v"), &models)?;
    std::fs::write(d.join("stim.mem"), mem_text(&rows))?;
    let out = match sim {
        Sim::Iverilog => {
            let iverilog = var("SC_IVERILOG");
            let mut cmd = Command::new(iverilog.join("bin/iverilog"));
            cmd.current_dir(d)
                .args(["-g2012", "-o", "sim.vvp", "tb.v", "models.v"]);
            let log = run(cmd, "iverilog")?;
            if !log.trim().is_empty() {
                bail!("iverilog printed:\n{log}");
            }
            let mut cmd = Command::new(iverilog.join("bin/vvp"));
            cmd.current_dir(d).arg("sim.vvp");
            run(cmd, "vvp")?
        }
        Sim::Verilator => {
            let verilator = var("SC_VERILATOR");
            let out = Command::new(verilator.join("bin/verilator"))
                .current_dir(d)
                .args([
                    "--binary",
                    "--timing",
                    "--top-module",
                    "tb",
                    "-Mdir",
                    "obj",
                    "tb.v",
                    "models.v",
                ])
                .output()?;
            let log = String::from_utf8_lossy(&out.stderr).into_owned();
            if !out.status.success() || log.contains("%Warning") {
                bail!(
                    "verilator:\n{}",
                    log.lines().take(30).collect::<Vec<_>>().join("\n")
                );
            }
            let mut cmd = Command::new(d.join("obj/Vtb"));
            cmd.current_dir(d);
            run(cmd, "the Verilator simulation")?
        }
    };
    let trace: BTreeMap<usize, String> = out
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            match f[..] {
                ["T", s, bits] => Some((s.parse().ok()?, bits.to_owned())),
                _ => None,
            }
        })
        .collect();
    assert_eq!(
        trace.len(),
        rows.len(),
        "{} steps of {}",
        trace.len(),
        rows.len()
    );
    let truth = |r: &[u8]| -> Vec<bool> { r.iter().map(|&c| c == b'1').collect() };
    let mut res = RefResult {
        compared: 0,
        differ: 0,
    };
    for s in 0..rows.len() {
        let cur = truth(&rows[s]);
        let prev = if s == 0 {
            cur.clone()
        } else {
            truth(&rows[s - 1])
        };
        let want = reference(&prev, &cur);
        assert_eq!(want.len(), o);
        if s < WARM_UP {
            continue;
        }
        let bits: Vec<char> = trace[&s].chars().rev().collect();
        for (i, w) in want.iter().enumerate() {
            let Some(w) = w else { continue };
            res.compared += 1;
            if bits[i] != if *w { '1' } else { '0' } {
                res.differ += 1;
            }
        }
    }
    Ok(res)
}

fn position(m: &Master, name: &str) -> usize {
    signal_pins(m)
        .filter(|p| p.direction == PinDirection::Input)
        .position(|p| p.name == name)
        .unwrap_or_else(|| panic!("{} has no input {name}", m.name))
}

const NO_CHANGE: &dyn Fn(String) -> String = &|t| t;

/// The reference of a flop (`latch` false) or a latch (`latch` true) with both controls, made
/// from `dfbbp_1`: Table 11 and Table 15 of the manual on settled values. `neg` is a falling
/// clock edge; `pair` the `clear_preset_var1` and `clear_preset_var2` values.
fn both_controls(
    libs: &LibSet,
    latch: bool,
    neg: bool,
    pair: (ClearPresetValue, ClearPresetValue),
) -> (Master, Box<Step>) {
    let m = variant(libs, "dfbbp_1", |m| {
        let s = m.seq.as_mut().unwrap();
        s.clear_preset_var1 = Some(pair.0);
        s.clear_preset_var2 = Some(pair.1);
        if latch {
            s.kind = SeqKind::Latch;
        }
        if neg {
            s.clocked_on = Some(Function::TruthTable {
                vars: vec![craft_db::library::FnVar::Pin(
                    u16::try_from(m.pins.iter().position(|p| p.name == "CLK").unwrap()).unwrap(),
                )],
                bits: 0b01,
            });
        }
    });
    let (clk, d) = (position(&m, "CLK"), position(&m, "D"));
    let (rb, sb) = (position(&m, "RESET_B"), position(&m, "SET_B"));
    let mut q: Option<bool> = None;
    let r = Box::new(move |prev: &[bool], cur: &[bool]| -> Vec<Option<bool>> {
        let (clear, preset) = (!cur[rb], !cur[sb]);
        // A flop clocks on an edge, a latch is open while the enable is high.
        let edge = if neg {
            prev[clk] && !cur[clk]
        } else {
            !prev[clk] && cur[clk]
        };
        if clear && preset {
            // The value of the first variable while both are active.
            match pair {
                (ClearPresetValue::High, _) => q = Some(true),
                (ClearPresetValue::Low, _) => q = Some(false),
                _ => {}
            }
        } else if clear {
            q = Some(false);
        } else if preset {
            q = Some(true);
        } else if (latch && cur[clk]) || (!latch && edge) {
            q = Some(cur[d]);
        }
        let outs = [q, q.map(|b| !b)];
        // The pins of the model in order: Q, Q_N.
        outs.to_vec()
    });
    (m, r)
}

#[test]
#[ignore = "needs iverilog and Verilator of `nix develop .#ref`"]
fn flops_and_latches_with_both_controls_follow_the_manual_for_each_pair_of_values() {
    use ClearPresetValue::{High, Low, NoChange};
    let libs = libs();
    let st = Steps {
        single: 3000,
        double: 2000,
        xz: 0,
        clocked: 0,
    };
    for latch in [false, true] {
        for neg in [false, true] {
            if latch && neg {
                continue;
            }
            for pair in [(High, Low), (Low, High), (NoChange, NoChange)] {
                let (m, _) = both_controls(&libs, latch, neg, pair);
                // A clock edge together with another change, or a change of the enable
                // together with the data, has no value in the manual: the clock is left out of
                // the pairs. Both controls released together stays in.
                let apart = [position(&m, "CLK")];
                for sim in [Sim::Iverilog, Sim::Verilator] {
                    let (_, mut reference) = both_controls(&libs, latch, neg, pair);
                    let r = ref_run(&m, st, &apart, sim, NO_CHANGE, &mut reference).unwrap();
                    assert!(r.compared > 4000, "{latch} {neg} {pair:?} {sim:?}: {r:?}");
                    assert_eq!(
                        r.differ, 0,
                        "latch {latch} falling {neg} {pair:?} {sim:?}: {r:?}"
                    );
                }
            }
        }
    }
}

/// The model of a clock gate of the kit `sdlclkp_1` with another edge, test control and latch.
fn gate_variant(libs: &LibSet, edge: GateEdge, test: GateTest, latch: bool) -> (Master, Box<Step>) {
    let m = variant(libs, "sdlclkp_1", |m| {
        let g = m.seq.as_mut().unwrap().clock_gate.as_mut().unwrap();
        g.edge = edge;
        g.test = test;
        g.latch_based = latch;
        if test == GateTest::Absent {
            g.test_pin = None;
        }
    });
    let (clk, gate, sce) = (
        position(&m, "CLK"),
        position(&m, "GATE"),
        position(&m, "SCE"),
    );
    let rising = edge == GateEdge::Rising;
    let mut en: Option<bool> = None;
    let r = Box::new(move |_prev: &[bool], cur: &[bool]| -> Vec<Option<bool>> {
        let te = test != GateTest::Absent && cur[sce];
        let pre = cur[gate] || (test == GateTest::BeforeLatch && te);
        // The latch is transparent at the idle level of the clock and holds otherwise
        // (UG Fig. 53 and 54); a gate with no latch has no memory.
        let idle = cur[clk] != rising;
        let eff = if latch {
            if idle {
                en = Some(pre);
            }
            en.map(|e| e || (test == GateTest::AfterLatch && te))
        } else {
            Some(cur[gate] || (test == GateTest::Control && te))
        };
        let out = if rising {
            if cur[clk] { eff } else { Some(false) }
        } else if cur[clk] {
            Some(true)
        } else {
            eff.map(|e| !e)
        };
        vec![out]
    });
    (m, r)
}

fn gate_kinds() -> Vec<(GateEdge, GateTest, bool)> {
    let mut v = Vec::new();
    for edge in [GateEdge::Rising, GateEdge::Falling] {
        for test in [
            GateTest::Absent,
            GateTest::BeforeLatch,
            GateTest::AfterLatch,
        ] {
            v.push((edge, test, true));
        }
        v.push((edge, GateTest::Absent, false));
        v.push((edge, GateTest::Control, false));
    }
    v
}

#[test]
#[ignore = "needs iverilog and Verilator of `nix develop .#ref`"]
fn clock_gates_of_every_edge_and_test_control_follow_the_manual() {
    let libs = libs();
    let st = Steps {
        single: 3000,
        double: 2000,
        xz: 0,
        clocked: 0,
    };
    for (edge, test, latch) in gate_kinds() {
        let (m, _) = gate_variant(&libs, edge, test, latch);
        let apart = [position(&m, "CLK")];
        for sim in [Sim::Iverilog, Sim::Verilator] {
            let (_, mut reference) = gate_variant(&libs, edge, test, latch);
            let r = ref_run(&m, st, &apart, sim, NO_CHANGE, &mut reference).unwrap();
            assert!(
                r.compared > 4000,
                "{edge:?} {test:?} {latch} {sim:?}: {r:?}"
            );
            assert_eq!(r.differ, 0, "{edge:?} {test:?} {latch} {sim:?}: {r:?}");
        }
    }
}

/// The references can fail: the release order of two controls, the phase of the latch of a
/// clock gate and the active level of a latch each give differences when changed in the text.
#[test]
#[ignore = "needs iverilog and Verilator of `nix develop .#ref`"]
fn the_reference_finds_a_wrong_release_order_gate_phase_and_latch_level() {
    use ClearPresetValue::{High, Low};
    let libs = libs();
    let st = Steps {
        single: 3000,
        double: 2000,
        xz: 0,
        clocked: 0,
    };
    let change = |from: &'static str, to: &'static str| -> Box<dyn Fn(String) -> String> {
        Box::new(move |t: String| {
            assert!(t.contains(from), "no `{from}` in\n{t}");
            t.replacen(from, to, 1)
        })
    };
    for sim in [Sim::Iverilog, Sim::Verilator] {
        // Release order: the control that stays active gives the wrong value.
        let (m, mut r) = both_controls(&libs, false, false, (High, Low));
        let apart = [position(&m, "CLK")];
        let bad = change(
            "else if (sc_clear) sc_q <= 1'b0;",
            "else if (sc_clear) sc_q <= 1'b1;",
        );
        let res = ref_run(&m, st, &apart, sim, &*bad, &mut r).unwrap();
        assert!(res.differ > 0, "release order {sim:?}: {res:?}");
        // The same for a latch with both controls.
        let (m, mut r) = both_controls(&libs, true, false, (Low, High));
        let bad = change(
            "else if (~SET_B) sc_q <= 1'b1;",
            "else if (~SET_B) sc_q <= 1'b0;",
        );
        let res = ref_run(&m, st, &apart, sim, &*bad, &mut r).unwrap();
        assert!(res.differ > 0, "latch preset {sim:?}: {res:?}");
        // The latch of the gate is open in the other half cycle.
        let (m, mut r) = gate_variant(&libs, GateEdge::Rising, GateTest::BeforeLatch, true);
        let bad = change("if (!CLK) sc_lat", "if (CLK) sc_lat");
        let res = ref_run(&m, st, &apart, sim, &*bad, &mut r).unwrap();
        assert!(res.differ > 0, "gate phase {sim:?}: {res:?}");
        // The unmutated references still hold (the tests above), so the differences are the
        // mutations.
        let (m, mut r) = gate_variant(&libs, GateEdge::Rising, GateTest::BeforeLatch, true);
        let res = ref_run(&m, st, &apart, sim, NO_CHANGE, &mut r).unwrap();
        assert_eq!(res.differ, 0, "{res:?}");
    }
}
