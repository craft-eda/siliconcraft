//! Checks of the cell models of `io.write_cell_models` by simulation. Tests only, all ignored:
//! they need the simulators and the PDK models of `nix develop .#ref`
//! (`nix develop .#ref -c cargo nextest run -p xtask-stack cell_models --run-ignored only`).
//!
//! - **Against the PDK models.** For each cell, our model and the PDK functional model of the
//!   same cell sit side by side in `iverilog` (the models of the kit with the power-up state of
//!   `power_sim::with_power_up`, `-DUNIT_DELAY=#1` as the power run). The stimulus is a random
//!   walk over the input pins: each step flips one input bit, waits 10 time units so that every
//!   value has settled, and compares all outputs with `!==` (a difference in `x` or `z` counts).
//!   The first `WARM_UP` steps are not compared: the PDK primitives start at a power-up value and
//!   ours at `x`, and a random walk reaches a defined state in a few steps. The same stimulus
//!   file is read for every simulator.
//! - **In Verilator.** The same bench prints the outputs of our model after each step. Verilator
//!   (two-state, `--timing`) must build the models without a warning, and every step whose
//!   `iverilog` outputs are all 0 or 1 must give the same bits.
//! - **Race.** A shift register of three flops on one clock gives the same outputs in both
//!   declaration orders in Verilator, and the outputs of a shift register.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "the generators of a bench text and one run of two simulators"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};
use sc_core::id::LibCellId;
use sc_db::LibSet;
use sc_db::library::{Master, PinDirection, PinUse};

use super::power_sim::{UNIT_DELAY_DEFINE, model_files};

/// The steps not compared at the start.
const WARM_UP: usize = 60;

/// The steps of a cell with no state and of a cell with state.
const STEPS_COMB: usize = 1500;
const STEPS_SEQ: usize = 6000;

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

fn signal_pins(m: &Master) -> impl Iterator<Item = &sc_db::library::MasterPin> {
    m.pins
        .iter()
        .filter(|p| !matches!(p.use_, PinUse::Power | PinUse::Ground))
}

/// The cell has a flop, a latch or a clock gate.
fn is_state(m: &Master) -> bool {
    m.seq.is_some()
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
}

/// The stimulus of cell number `k`: `steps` lines of `w` bits, each differing from the line
/// before in one bit, from a random start.
fn stimulus(k: usize, w: usize, steps: usize) -> String {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ (k as u64 + 1).wrapping_mul(0xbf58_476d_1ce4_e5b9));
    let mut v: Vec<bool> = (0..w).map(|_| rng.next() & 1 == 1).collect();
    let mut out = String::new();
    for _ in 0..steps {
        let i = usize::try_from(rng.next() % w as u64).unwrap_or(0);
        v[i] = !v[i];
        out.extend(v.iter().rev().map(|&b| if b { '1' } else { '0' }));
        out.push('\n');
    }
    out
}

/// The bench of cell number `k` (see the module comment): `both` adds the PDK model.
fn bench(k: usize, m: &Master, steps: usize, both: bool) -> String {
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
    let _ = writeln!(t, "  integer s, comp, mism, chg;");
    if both {
        let _ = writeln!(t, "  reg [{}:0] last;", o - 1);
    }
    let _ = writeln!(t, "  initial begin");
    let _ = writeln!(t, "    $readmemb(\"stim_{k}.mem\", mem);");
    let _ = writeln!(t, "    comp = 0; mism = 0; chg = 0; v = 0;");
    if both {
        let _ = writeln!(t, "    last = {o}'bx;");
    }
    let _ = writeln!(t, "    for (s = 0; s < {steps}; s = s + 1) begin");
    let _ = writeln!(t, "      v = mem[s];");
    let _ = writeln!(t, "      #10;");
    let _ = writeln!(t, "      $display(\"T {k} %0d %b\", s, om);");
    if both {
        let _ = writeln!(t, "      if (s >= {WARM_UP}) begin");
        let _ = writeln!(t, "        comp = comp + 1;");
        let _ = writeln!(
            t,
            "        if (om !== op) begin mism = mism + 1; if (mism <= 3) $display(\"MISMATCH {} step %0d in=%b model=%b pdk=%b\", s, v, om, op); end",
            m.name
        );
        let _ = writeln!(t, "        if (op !== last) chg = chg + 1;");
        let _ = writeln!(t, "        last = op;");
        let _ = writeln!(t, "      end");
    }
    let _ = writeln!(t, "    end");
    if both {
        let _ = writeln!(
            t,
            "    $display(\"RESULT {} %0d %0d %0d\", comp, mism, chg);",
            m.name
        );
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

/// What the models of one run of the bench did.
#[derive(Debug, Default)]
struct Report {
    /// The cells with no model difference, with the number of steps compared and of output
    /// changes of the PDK model.
    equal: BTreeMap<String, (u64, u64)>,
    /// The cells that differ, with the number of differing steps.
    differ: BTreeMap<String, u64>,
    /// The cells with no PDK model file or no behaviour, which only had to compile.
    unchecked: Vec<String>,
    /// The Verilator lines (`k step bits`) that disagree with `iverilog` on a defined value.
    verilator_differs: Vec<String>,
    /// How many Verilator lines were compared.
    verilator_compared: usize,
    /// The warnings of Verilator, with the models only.
    warnings: Vec<String>,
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
        let steps = if is_state(m) { STEPS_SEQ } else { STEPS_COMB };
        longest = longest.max(steps);
        let n = signal_pins(m)
            .filter(|p| p.direction == PinDirection::Input)
            .count()
            .max(1);
        std::fs::write(w.join(format!("stim_{k}.mem")), stimulus(k, n, steps))?;
        tb_both.push_str(&bench(k, m, steps, true));
        tb_ours.push_str(&bench(k, m, steps, false));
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
    for l in out.lines() {
        if let Some(r) = l.strip_prefix("RESULT ") {
            let f: Vec<&str> = r.split_whitespace().collect();
            let (name, comp, mism, chg) = (
                f[0].to_owned(),
                f[1].parse::<u64>()?,
                f[2].parse::<u64>()?,
                f[3].parse::<u64>()?,
            );
            if mism == 0 {
                report.equal.insert(name, (comp, chg));
            } else {
                report.differ.insert(name, mism);
            }
        } else if l.starts_with("MISMATCH") {
            eprintln!("{l}");
        }
    }
    let seen = report.equal.len() + report.differ.len();
    if seen != with_pdk.len() {
        bail!("{} cells reported of {}", seen, with_pdk.len());
    }
    let iv_trace = parse_trace(&out);

    // Verilator: the models alone, the same stimulus. The bench has no warning of its own in
    // the default set, so the warnings are those of the models.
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
        if *s < WARM_UP || bits.chars().any(|c| c != '0' && c != '1') {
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
    eprintln!(
        "equal {}, differ {:?}, unchecked {}, verilator lines compared {}, differ {}, warnings {}",
        r.equal.len(),
        r.differ,
        r.unchecked.len(),
        r.verilator_compared,
        r.verilator_differs.len(),
        r.warnings.len()
    );
}

#[test]
#[ignore = "needs iverilog, Verilator and the PDK models of `nix develop .#ref`"]
fn our_models_equal_the_pdk_models_for_every_cell_of_the_routed_ibex() {
    let libs = libs();
    let cells = ibex_cells();
    let r = compare(&libs, &cells).unwrap();
    print(&r);
    assert!(r.differ.is_empty(), "cells that differ: {:?}", r.differ);
    assert_eq!(r.equal.len() + r.unchecked.len(), cells.len());
    assert_eq!(r.unchecked, PHYSICAL, "{:?}", r.unchecked);
    // The run is no empty comparison: every output of the PDK model changed, and the kinds
    // of cell the netlist has are in it.
    for (name, (compared, changes)) in &r.equal {
        assert!(*compared > 1000, "{name}: {compared} steps");
        assert!(*changes > 0, "{name}: the outputs never changed");
    }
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
    assert!(r.unchecked.is_empty(), "{:?}", r.unchecked);
    for (name, (compared, changes)) in &r.equal {
        assert!(*compared > 1000, "{name}: {compared} steps");
        assert!(*changes > 0, "{name}: the outputs never changed");
    }
    assert!(r.verilator_differs.is_empty(), "{:?}", r.verilator_differs);
    assert!(
        r.warnings.is_empty(),
        "Verilator warnings: {:#?}",
        r.warnings
    );
}

/// A shift register of three `dfxtp_1` flops on one clock in the order `order` of the
/// declarations, simulated in Verilator with the model text `models`. Returns the lines of
/// outputs after each clock cycle.
fn shift_register(models: &str, order: [u32; 3], cycles: u32) -> Result<Vec<String>> {
    let verilator = var("SC_VERILATOR");
    let dir = tempfile::tempdir()?;
    let w = dir.path();
    let mut body = String::new();
    for i in order {
        let d = if i == 1 {
            "a".to_owned()
        } else {
            format!("q{}", i - 1)
        };
        let _ = writeln!(
            body,
            "  sky130_fd_sc_hd__dfxtp_1 f{i} (.D({d}), .CLK(clk), .Q(q{i}));"
        );
    }
    let mut rng = Rng(7);
    let mut tb = format!(
        "`timescale 1ns/1ps\nmodule tb;\n  reg clk, a;\n  wire q1, q2, q3;\n{body}  initial begin\n    clk = 0; a = 0;\n"
    );
    for i in 0..cycles {
        let _ = writeln!(
            tb,
            "    a = 1'b{}; #5 clk = 1; #5 clk = 0; $display(\"{i} %b%b%b\", q1, q2, q3);",
            rng.next() & 1
        );
    }
    tb.push_str("    $finish;\n  end\nendmodule\n");
    std::fs::write(w.join("tb.v"), tb)?;
    std::fs::write(w.join("models.v"), models)?;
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
    Ok(run(cmd, "the shift register")?
        .lines()
        .filter(|l| l.contains(' ') && !l.starts_with('-'))
        .map(str::to_owned)
        .collect())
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
    let libs = libs();
    let id = libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
    let models = sc_io::verilog::write_cells(&libs, &[id]).unwrap().text;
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
    let libs = libs();
    let id = libs.cell("sky130_fd_sc_hd__dfxtp_1").unwrap();
    let models = sc_io::verilog::write_cells(&libs, &[id]).unwrap().text;
    assert!(models.contains("sc_q <= D;"), "{models}");
    let blocking = models.replace("sc_q <= D;", "sc_q = D;");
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

/// A wrong model is found: one flop, one gate and one clock gate, each with one change.
#[test]
#[ignore = "needs iverilog, Verilator and the PDK models of `nix develop .#ref`"]
fn a_wrong_model_is_found_by_the_comparison() {
    let libs = libs();
    let cells: Vec<String> = [
        "dfrtp_1", "nand2_1", "dlclkp_1", "dlxtp_1", "dfbbp_1", "xor2_1",
    ]
    .iter()
    .map(|c| format!("sky130_fd_sc_hd__{c}"))
    .collect();
    let fine = compare(&libs, &cells).unwrap();
    assert!(fine.differ.is_empty(), "{:?}", fine.differ);
    let mutants: [(&str, &str, &str); 6] = [
        ("dfrtp_1", "sc_q <= 1'b0;", "sc_q <= 1'b1;"),
        ("nand2_1", "~A | ~B", "~A | B"),
        ("dlclkp_1", "CLK & sc_lat", "CLK | sc_lat"),
        ("dlxtp_1", "if (GATE) sc_q <= D;", "if (!GATE) sc_q <= D;"),
        (
            "dfbbp_1",
            "if (sc_clear & sc_preset) sc_q <= 1'b1;",
            "if (sc_clear & sc_preset) sc_q <= 1'b0;",
        ),
        ("xor2_1", "A ^ B", "A | B"),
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
            "{cell}: {:?}",
            r.differ
        );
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
    assert_eq!(r.equal.len() + r.unchecked.len(), cells.len());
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
