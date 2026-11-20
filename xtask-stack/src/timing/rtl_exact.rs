//! The exact check of the replay (`bench timing-correlate --design ibex.minimal --rtl-trace`).
//!
//! The routed netlist is simulated with the cell models of `io.write_cell_models` (zero delay,
//! flops as nonblocking assignments) under the same testbench and program as the RTL, and the
//! gate-level trace is read with the matcher of `io.read_waveform` (`annotate_wave`). The replay
//! of the RTL trace must equal it, net by net, over the window after the release of the reset:
//!
//! - the toggles of every net the replay simulates;
//! - the time at 1 (as a probability: the replay's cycles at 1, with the edge arithmetic below,
//!   against `T1 / (T0 + T1)` of the gate-level trace);
//! - the value of every matched flop in every cycle: the gate-level flop output equals the RTL
//!   register (the pairing is right).
//!
//! **Window.** The clock rises at `t_k = t_0 + k P` for `k = 0 .. N-1` (the replay reports `t_0`,
//! `t_{N-1}` and `N`; a period that is no whole number of ticks fails). The sample of cycle `k`
//! is the value a net holds from `t_{k-1}` to `t_k`, and every net of the gate-level run changes
//! only at a rising edge. The gate-level window is `[t_0 - P, t_{N-1} - 1]`: the value at its
//! begin is the sample of cycle 0 (held for `P` ticks), the changes in it are those at `t_0` to
//! `t_{N-2}` (the toggles between consecutive samples), and the last sample is held for `P - 1`
//! ticks. So `TC` equals the replay's toggles and `T1 = P * ones - last`, `T0 + T1 = N P - 1`.
//!
//! Every net outside the set the replay simulates is a named class of the plan with its count.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use sc_core::id::LibCellId;
use sc_replay::{Netlist, Params};
use sc_wave::{Edge, SampleOptions, Wave};

use super::power_saif::run_measured_for;
use super::rtl_trace::{
    JOBS, LIMIT, SCOPE, TOP, build_problems, flags, passed_cycles, reset_release, run_problems,
};

/// The clock port of the top module and its signal in the scope.
pub(super) const CLOCK: &str = "clk_i";

/// Builds the gate-level testbench: the packages of the RTL file list (not the RTL of the top
/// module), the testbench, the routed netlist and the cell models of the cells it uses. Returns
/// the path of the simulator.
///
/// # Errors
/// A failed or noisy build.
pub fn build_gate(
    work: &Path,
    verilator: &Path,
    list: &crate::pulp::filelist::FileList,
    sim: &Path,
    snap: &sc_db::Snapshot,
    netlist_text: &[u8],
    vcd: bool,
) -> Result<PathBuf> {
    let libs = super::design::sky130()?;
    let nl = Netlist::new(&snap.design).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let mut ids: Vec<LibCellId> = nl.insts.iter().map(|i| i.lc).collect();
    ids.sort_by_key(|i| i.index());
    ids.dedup();
    let models = sc_io::verilog::write_cells(&libs, &ids)
        .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
    // The netlist leaves the output pins of cells that drive nothing unconnected, which Verilator
    // warns about (`PINMISSING`). That warning is turned off for the file of the netlist only (a
    // control file), after the check that no input pin is open: an open output changes no value.
    // The testbench and the packages keep the check.
    let (mut open_in, mut open_out) = (Vec::new(), 0usize);
    for k in 0..nl.insts.len() {
        for (pi, &n) in nl.pins(k).iter().enumerate() {
            if n != sc_replay::netlist::NONE {
                continue;
            }
            let p = &nl.master(k).pins[pi];
            match p.direction {
                sc_db::library::PinDirection::Input => {
                    open_in.push(format!("{}/{}", nl.inst_name(k), p.name));
                }
                sc_db::library::PinDirection::Output => open_out += 1,
                _ => {}
            }
        }
    }
    if !open_in.is_empty() {
        bail!(
            "{} input pins of the netlist are connected to no net, first: {}",
            open_in.len(),
            open_in
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    println!(
        "gate-level netlist: {open_out} output pins connected to no net (PINMISSING is off for the netlist file)"
    );
    let dir = work.join("gate");
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("models.v"), &models.text)?;
    std::fs::write(dir.join("netlist.v"), netlist_text)?;
    std::fs::write(
        dir.join("lint.vlt"),
        "`verilator_config\nlint_off -rule PINMISSING -file \"*/gate/netlist.v\"\n",
    )?;
    // The RTL of the top module is the netlist: leave out the file that defines it.
    let mut sources: Vec<&PathBuf> = Vec::new();
    for s in &list.sources {
        let text = std::fs::read_to_string(s)
            .with_context(|| format!("cannot read the RTL source {}", s.display()))?;
        if defines_module(&text, TOP) {
            continue;
        }
        sources.push(s);
    }
    let headers = work.join("include");
    let obj = work.join(if vcd { "obj_gate_vcd" } else { "obj_gate" });
    if obj.exists() {
        std::fs::remove_dir_all(&obj)?;
    }
    let mut cmd = Command::new(verilator);
    cmd.current_dir(work)
        .arg(dir.join("lint.vlt"))
        .args(flags(vcd))
        .args([
            "ibex_tb",
            "--Mdir",
            if vcd { "obj_gate_vcd" } else { "obj_gate" },
            "-o",
            "sim",
        ])
        .args(["-j", &JOBS.to_string()])
        .args(list.defines.iter().map(|d| format!("+define+{d}")))
        .arg(format!("+incdir+{}", headers.display()))
        .args(sources)
        .arg(sim.join("tb.sv"))
        .arg(dir.join("netlist.v"))
        .arg(dir.join("models.v"));
    let log = work.join(if vcd {
        "verilator-gate-vcd.log"
    } else {
        "verilator-gate.log"
    });
    let (ok, text, wall, _) = run_measured_for(cmd, &log, "verilator", LIMIT)?;
    let bad = build_problems(&text);
    if !ok || !bad.is_empty() {
        bail!(
            "verilator of the gate-level testbench {} (see {}):\n{}",
            if ok { "printed warnings" } else { "failed" },
            log.display(),
            bad.iter().take(10).copied().collect::<Vec<_>>().join("\n")
        );
    }
    println!("gate-level verilator build: {:.0} s", wall.as_secs_f64());
    Ok(obj.join("sim"))
}

/// Whether `text` defines the module `name`: the word `module`, then exactly that name (a module
/// whose name only starts with it does not count).
fn defines_module(text: &str, name: &str) -> bool {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    text.match_indices("module").any(|(at, _)| {
        let before_ok = text[..at].chars().next_back().is_none_or(|c| !word(c));
        let rest = &text[at + "module".len()..];
        let after = rest.trim_start();
        before_ok
            && rest.len() != after.len()
            && after
                .strip_prefix(name)
                .is_some_and(|r| r.chars().next().is_none_or(|c| !word(c)))
    })
}

/// Runs the simulator `sim` on the program of the RTL run `name`, writing the trace `file` in
/// `dir`; the run must pass with the cycles of the RTL run. Returns the trace.
///
/// # Errors
/// A failed run.
pub fn run_traced(sim: &Path, dir: &Path, name: &str, file: &str, cycles: u64) -> Result<PathBuf> {
    let fst = dir.join(file);
    let _ = std::fs::remove_file(&fst);
    let mut run = Command::new(sim);
    run.current_dir(dir)
        .arg(format!(
            "+program={}",
            dir.join(format!("{name}.hex")).display()
        ))
        .arg(format!("+trace={}", fst.display()));
    let (ok, text, _, _) =
        run_measured_for(run, &dir.join(format!("sim-{file}.log")), "the run", LIMIT)?;
    let bad = run_problems(&text);
    if !ok || !bad.is_empty() {
        bail!(
            "the run of {name} writing {file} failed (see {}):\n{}",
            dir.join(format!("sim-{file}.log")).display(),
            text.lines().rev().take(5).collect::<Vec<_>>().join("\n")
        );
    }
    let c = passed_cycles(&text)?;
    if c != cycles {
        bail!("the run of {name} writing {file} took {c} cycles, the RTL run {cycles}");
    }
    Ok(fst)
}

/// The bit rows of the sampled bits `picks` (variable and position), one row of words per bit, and
/// the cycles.
fn sample_rows(
    w: &Wave,
    picks: &[(usize, u32)],
    clock: usize,
    begin: u64,
) -> Result<(Vec<Vec<u64>>, u64)> {
    let mut vars: Vec<usize> = picks.iter().map(|p| p.0).collect();
    vars.sort_unstable();
    vars.dedup();
    let mut start: HashMap<usize, usize> = HashMap::new();
    let mut total = 0usize;
    for &v in &vars {
        start.insert(v, total);
        total += w.vars()[v].width() as usize;
    }
    let mut rows: Vec<Vec<u64>> = vec![Vec::new(); total];
    let opts = SampleOptions {
        clock,
        edge: Edge::Rising,
        words: 16,
        begin: Some(begin),
        end: None,
        chunk_bits: 0,
    };
    let rep = w
        .sample(&vars, &opts, |b| {
            for k in 0..b.bits {
                rows[b.first_bit + k].extend_from_slice(&b.value[k * b.words..(k + 1) * b.words]);
            }
        })
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let out = picks
        .iter()
        .map(|&(v, pos)| rows[start[&v] + pos as usize].clone())
        .collect();
    Ok((out, rep.cycles))
}

/// The variable of the one-bit signal `name` directly in the scope.
fn clock_var(w: &Wave, name: &str) -> Result<usize> {
    let want = format!("{}.{name}", SCOPE.replace('/', "."));
    (0..w.vars().len())
        .find(|&v| w.full_file_name(v) == want && w.vars()[v].width() == 1)
        .with_context(|| format!("no signal {want}"))
}

/// Fails unless the `n` rising edges of the clock `clock` from `t0` are at `t0 + k p`: the
/// cycles are cut into windows, and in each the edges are as many as the cycles, the first at
/// its time and the last at its time (a window of at most 8 cycles, so an edge that is off its
/// time shows as a window with the wrong first edge, last edge or count).
#[allow(
    clippy::many_single_char_names,
    reason = "the window arithmetic is named as the module comment names it"
)]
fn regular_clock(w: &Wave, clock: usize, t0: u64, p: u64, n: u64) -> Result<()> {
    const WINDOW: u64 = 8;
    let mut a = 0;
    while a < n {
        let b = (a + WINDOW).min(n);
        let (begin, end) = (t0 + a * p, t0 + (b - 1) * p);
        let opts = SampleOptions {
            clock,
            edge: Edge::Rising,
            words: 1,
            begin: Some(begin),
            end: Some(end),
            chunk_bits: 0,
        };
        let rep = w
            .sample(&[clock], &opts, |_| {})
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        if rep.cycles != b - a || rep.first_edge != Some(begin) || rep.last_edge != end {
            bail!(
                "the clock is not regular in the cycles {a} to {}: {} edges, the first at {:?} and \
                 the last at {} where {} edges from {begin} to {end} are expected",
                b - 1,
                rep.cycles,
                rep.first_edge,
                rep.last_edge,
                b - a
            );
        }
        a = b;
    }
    Ok(())
}

/// A difference and its first names.
#[derive(Default)]
struct Diff {
    n: usize,
    first: Vec<String>,
}

impl Diff {
    fn add(&mut self, s: String) {
        self.n += 1;
        if self.first.len() < 5 {
            self.first.push(s);
        }
    }
}

/// Compares the replay of `rtl` with the gate-level trace `gate` and renders the result.
///
/// # Errors
/// Any difference, or a window the arithmetic of the module comment does not hold for.
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::float_cmp,
    reason = "one comparison in order: the replay, the window, the nets and the flops"
)]
pub fn exact_check(snap: &sc_db::Snapshot, rtl: &Path, gate: &Path) -> Result<String> {
    let rtl_w = Wave::open(rtl).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let gate_w = Wave::open(gate).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let begin = reset_release(&rtl_w)?;
    let mut params = Params::new(SCOPE, CLOCK);
    params.begin = Some(begin);
    let nl = Netlist::new(&snap.design).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let rep = sc_replay::replay(&nl, &rtl_w, &params)
        .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let (n, t0, tl) = (rep.cycles, rep.first_edge, rep.last_edge);
    if n < 3 || (tl - t0) % (n - 1) != 0 {
        bail!("the clock is not regular: {n} edges from {t0} to {tl}");
    }
    let p = (tl - t0) / (n - 1);
    if t0 < p {
        bail!("the first edge {t0} is before one period {p}");
    }
    // Every edge, not only the mean: the edges of each of the windows are where a regular clock
    // puts them (the window arithmetic below needs it).
    regular_clock(&rtl_w, clock_var(&rtl_w, CLOCK)?, t0, p, n).context("the RTL trace")?;
    regular_clock(&gate_w, clock_var(&gate_w, CLOCK)?, t0, p, n).context("the gate-level trace")?;
    let (wb, we) = (t0 - p, tl - 1);
    let m = sc_power::annotation::annotate_wave(
        &gate_w,
        SCOPE,
        Some(wb),
        Some(we),
        &gate.display().to_string(),
        &snap.design,
        false,
    )
    .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let ann = &m.matched.annotation;
    let dur = ann.duration_ns();
    let mut by_name: HashMap<String, (f64, f64)> = HashMap::new();
    for i in 0..ann.len() {
        let r = ann.row(i);
        by_name.insert(r.net, (r.density, r.prob));
    }
    let (mut equal, mut no_gate) = (0usize, Diff::default());
    let (mut toggles, mut prob) = (Diff::default(), Diff::default());
    for pos in 0..nl.nets.len() {
        let Some(c) = rep.net(pos) else { continue };
        let name = nl.net_name(pos);
        let Some(&(density, pr)) = by_name.get(&name) else {
            no_gate.add(name);
            continue;
        };
        let tc = (density * dur).round() as u64;
        let want = (p * c.ones - u64::from(c.last)) as f64 / (n * p - 1) as f64;
        let mut ok = true;
        if tc != c.toggles {
            toggles.add(format!("{name}: replay {} gate {tc}", c.toggles));
            ok = false;
        }
        if pr != want {
            prob.add(format!("{name}: replay {want} gate {pr}"));
            ok = false;
        }
        equal += usize::from(ok);
    }
    // The values of the matched flops in every cycle.
    let mut by_bit: HashMap<String, (usize, u32)> = HashMap::new();
    let prefix = format!("{SCOPE}/");
    let vars = gate_w
        .select_scope(SCOPE)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    gate_w.walk_bits(&vars, |e| {
        if let Some(rest) = e.normalised.strip_prefix(&prefix) {
            // A flat netlist keeps the instance path inside one name: the normalised form
            // escapes its `/`.
            by_bit.insert(rest.replace("\\/", "/"), (e.var, e.position));
        }
    });
    let (mut rtl_picks, mut gate_picks) = (Vec::new(), Vec::new());
    let mut no_q = Diff::default();
    for &(fi, tb) in &rep.mapping.pairs {
        let k = nl.flops[fi] as usize;
        let Some(q) = nl.flop_state_net(k) else {
            no_q.add(nl.inst_name(k));
            continue;
        };
        let Some(&g) = by_bit.get(&nl.net_name(q)) else {
            no_q.add(nl.net_name(q));
            continue;
        };
        let b = &rep.trace.bits[tb];
        rtl_picks.push((b.var, b.position));
        gate_picks.push(g);
    }
    let (rows_r, cr) = sample_rows(&rtl_w, &rtl_picks, clock_var(&rtl_w, CLOCK)?, begin)?;
    let (rows_g, cg) = sample_rows(&gate_w, &gate_picks, clock_var(&gate_w, CLOCK)?, begin)?;
    if cr != cg || cr != n {
        bail!("the RTL trace has {cr} cycles, the gate-level trace {cg}, the replay {n}");
    }
    let mut flop_diff = Diff::default();
    let words = (n as usize).div_ceil(64);
    for (i, (a, b)) in rows_r.iter().zip(&rows_g).enumerate() {
        let tail = (n as usize) % 64;
        let differs = (0..words).any(|w| {
            let mask = if w + 1 == words && tail != 0 {
                (1u64 << tail) - 1
            } else {
                u64::MAX
            };
            (a[w] ^ b[w]) & mask != 0
        });
        if differs {
            flop_diff.add(format!("flop {i}"));
        }
    }
    let mut out = String::new();
    let _ = writeln!(
        out,
        "exact check: {n} cycles, period {p} ticks, gate-level window [{wb}, {we}]"
    );
    let _ = writeln!(
        out,
        "  nets simulated by the replay: {}",
        rep.plan
            .class
            .iter()
            .filter(|c| **c == sc_replay::NetClass::Simulated)
            .count()
    );
    let _ = writeln!(out, "  equal in toggles and in time at 1: {equal}");
    let _ = writeln!(out, "  toggles differ: {}", toggles.n);
    let _ = writeln!(out, "  time at 1 differs: {}", prob.n);
    let _ = writeln!(out, "  no gate-level entry: {}", no_gate.n);
    let _ = writeln!(
        out,
        "  matched flops compared in every cycle: {} (output net not found: {}), differ: {}",
        rows_r.len(),
        no_q.n,
        flop_diff.n
    );
    for (i, f) in rep.plan.folds.iter().enumerate() {
        let c = sc_replay::NetClass::ALL[i];
        if c != sc_replay::NetClass::Simulated {
            let _ = writeln!(
                out,
                "  not simulated, {}: {} ({})",
                c.name(),
                f.count,
                c.about()
            );
        }
    }
    let bad = [
        ("toggles differ", &toggles),
        ("time at 1 differs", &prob),
        ("no gate-level entry", &no_gate),
        ("flop output not found", &no_q),
        ("flop values differ", &flop_diff),
    ];
    let mut fail = String::new();
    for (what, d) in bad {
        if d.n > 0 {
            let _ = writeln!(fail, "{what}: {} (first: {})", d.n, d.first.join("; "));
        }
    }
    if !fail.is_empty() {
        bail!("the replay differs from the gate-level simulation:\n{fail}\n{out}");
    }
    Ok(out)
}
