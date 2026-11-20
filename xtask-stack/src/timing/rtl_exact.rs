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
use super::rtl_counts::{
    Cell, Known, Layout, Read, Why, buffer_input, gate_enable, layout, pulses, reads, state_pin,
    status,
};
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
    sample_rows_at(w, picks, clock, begin, Edge::Rising)
}

/// [`sample_rows`] at the edges `edge` of the clock.
fn sample_rows_at(
    w: &Wave,
    picks: &[(usize, u32)],
    clock: usize,
    begin: u64,
    edge: Edge,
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
        edge,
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
    let counts_fail = counts_check(snap, &nl, &rep, &gate_w, &by_bit, begin, &mut out)?;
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
    fail.push_str(&counts_fail);
    if !fail.is_empty() {
        bail!("the replay differs from the gate-level simulation:\n{fail}\n{out}");
    }
    Ok(out)
}

/// The bit `t` of a row of words.
fn bit_at(row: &[u64], t: usize) -> bool {
    row[t / 64] >> (t % 64) & 1 == 1
}

/// The check of the counts of the cells (module comment of `rtl_counts`): the list of the parts
/// of every library cell against the check's own list from the Liberty data, the pulses of the
/// nets against the gate-level trace, the counts of every counted part against the scalar count
/// from the gate-level trace, the class of every part that is not counted against the check's
/// own, the stored form of the counts, and the power of both. Returns the failures, empty when
/// all equal; the report lines are appended to `out`.
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "one comparison in order: the layout, the pulses, the parts, the classes, the stored form and the power"
)]
fn counts_check(
    snap: &sc_db::Snapshot,
    nl: &Netlist<'_>,
    rep: &sc_replay::Replay,
    gate_w: &Wave,
    by_bit: &HashMap<String, (usize, u32)>,
    begin: u64,
    out: &mut String,
) -> Result<String> {
    use sc_power::counted::{CellCounts, PartKind};
    use std::sync::Arc;
    let cp = &rep.plan.counted;
    let n = rep.cycles as usize;
    let clock = clock_var(gate_w, CLOCK)?;
    let mut fail = String::new();

    // The list of the parts of every library cell the design uses: the check's own, from the
    // Liberty groups, against the replay's.
    let mut lcs: Vec<usize> = nl.insts.iter().map(|i| i.lc.index()).collect();
    lcs.sort_unstable();
    lcs.dedup();
    let mut layouts: HashMap<usize, Layout> = HashMap::new();
    let mut list_diff = Diff::default();
    for &lc in &lcs {
        let m = nl
            .libs
            .master(LibCellId::new(u32::try_from(lc).unwrap_or(0)));
        let mine = layout(m);
        let theirs = &rep.plan.cell_parts[lc];
        let same = mine.parts.len() == theirs.parts.len()
            && mine
                .parts
                .iter()
                .zip(&theirs.parts)
                .all(|(a, b)| a.0 == b.kind && a.1 == b.items)
            && mine.skipped.len() == theirs.skipped.len()
            && mine.skipped.iter().zip(&theirs.skipped).all(|(a, b)| {
                a.0 == b.0
                    && matches!(
                        (a.1, b.1),
                        (Why::Inout, sc_power::counted::Skip::Inout)
                            | (Why::Clock, sc_power::counted::Skip::Clock)
                    )
            });
        if !same {
            list_diff.add(m.name.clone());
        }
        layouts.insert(lc, mine);
    }
    if list_diff.n > 0 {
        let _ = writeln!(
            fail,
            "the parts of a library cell differ from the list made from the Liberty groups: {} cells (first: {})",
            list_diff.n,
            list_diff.first.join(", ")
        );
    }
    // The instances with at least one part, and the nets of their pins.
    let insts: Vec<u32> = (0..nl.insts.len() as u32)
        .filter(|&k| {
            let l = &layouts[&nl.insts[k as usize].lc.index()];
            !l.parts.is_empty() || !l.skipped.is_empty()
        })
        .collect();
    let mut nets: Vec<u32> = insts
        .iter()
        .flat_map(|&k| nl.pins(k as usize).iter().copied())
        .filter(|&x| x != sc_replay::netlist::NONE)
        .collect();
    nets.sort_unstable();
    nets.dedup();
    let mut no_gate = Diff::default();
    let mut picks = Vec::new();
    let mut pick_of: HashMap<u32, usize> = HashMap::new();
    for &x in &nets {
        match by_bit.get(&nl.net_name(x as usize)) {
            Some(&g) => {
                pick_of.insert(x, picks.len());
                picks.push(g);
            }
            None => no_gate.add(nl.net_name(x as usize)),
        }
    }
    let (rows, cyc) = sample_rows(gate_w, &picks, clock, begin)?;
    if cyc as usize != n {
        bail!("the gate-level trace has {cyc} cycles for the counts, the replay {n}");
    }
    let values = |x: u32| -> Option<Vec<bool>> {
        let r = &rows[*pick_of.get(&x)?];
        Some((0..n).map(|t| bit_at(r, t)).collect())
    };
    let net_of = |k: usize| -> Vec<Option<u32>> {
        nl.pins(k)
            .iter()
            .map(|&x| (x != sc_replay::netlist::NONE).then_some(x))
            .collect()
    };

    // The pulses by the check's own search from the clock port, against the gate-level trace:
    // a pulse net is 0 before each rising edge and, before the falling edge that follows the
    // rising edge of cycle t - 1, 1 exactly when the net pulses in cycle t.
    let clock_nets = nl
        .clock_nets(CLOCK)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let seq_insts: Vec<(&sc_db::library::Master, Vec<Option<u32>>)> = (0..nl.insts.len())
        .filter(|&k| buffer_input(nl.master(k)).is_some() || gate_enable(nl.master(k)).is_some())
        .map(|k| (nl.master(k), net_of(k)))
        .collect();
    let ticks: HashMap<u32, Arc<Vec<bool>>> = pulses(&seq_insts, &clock_nets, &values, n)
        .into_iter()
        .map(|(x, v)| (x, Arc::new(v)))
        .collect();
    let mut tick_nets: Vec<u32> = ticks
        .keys()
        .copied()
        .filter(|x| pick_of.contains_key(x))
        .collect();
    tick_nets.sort_unstable();
    let tick_picks: Vec<(usize, u32)> = tick_nets.iter().map(|x| picks[pick_of[x]]).collect();
    let (fall_rows, _) = sample_rows_at(gate_w, &tick_picks, clock, begin, Edge::Falling)?;
    let (mut tick_bad, mut tick_count) = (Diff::default(), Diff::default());
    for (x, f) in tick_nets.iter().zip(&fall_rows) {
        let rise = values(*x).unwrap_or_default();
        let t = &ticks[x];
        let ok = !rise.iter().any(|&b| b) && (1..n).all(|c| t[c] == bit_at(f, c - 1));
        if !ok {
            tick_bad.add(nl.net_name(*x as usize));
        }
        // The replay's tick row of the net has the same number of pulsing cycles.
        let s = rep.plan.pulse_slot[*x as usize];
        let want = t.iter().filter(|&&b| b).count() as u64;
        if s == sc_replay::netlist::NONE || rep.counts.row(s as usize).ones != want {
            tick_count.add(nl.net_name(*x as usize));
        }
    }
    // The nets that carry a pulse are the same set.
    let mut pulse_set = Diff::default();
    for p in 0..nl.nets.len() {
        let mine = ticks.contains_key(&(p as u32));
        if mine != (rep.plan.pulse_slot[p] != sc_replay::netlist::NONE) {
            pulse_set.add(nl.net_name(p));
        }
    }

    // The scalar counts against the replay's, and the class of every part.
    let flop_matched: std::collections::HashSet<u32> = rep
        .mapping
        .pairs
        .iter()
        .map(|&(fi, _)| nl.flops[fi])
        .collect();
    let simulated = |x: u32| rep.net(x as usize).is_some();
    let pulse_of = |x: u32| ticks.contains_key(&x);
    let (mut items, mut equal_items, mut equal_parts) = (0usize, 0usize, 0usize);
    let (mut differ, mut missing) = (Diff::default(), Diff::default());
    let mut class_diff = Diff::default();
    let mut scalar_classes = [0u64; 7];
    let mut scalar_other = 0u64;
    let mut scalar_counted = [0u64; 3];
    let mut scalar_words: HashMap<u32, Vec<(usize, Vec<u64>)>> = HashMap::new();
    let by_inst: HashMap<u32, usize> = cp.inst.iter().enumerate().map(|(j, &k)| (k, j)).collect();
    for &k in &insts {
        let ku = k as usize;
        let m = nl.master(ku);
        let l = &layouts[&nl.insts[ku].lc.index()];
        let net = net_of(ku);
        let known = Known {
            net: &net,
            simulated: &simulated,
            pulse: &pulse_of,
            matched_flop: flop_matched.contains(&k),
            gate_followed: gate_enable(m)
                .is_some_and(|(o, _)| net[usize::from(o)].is_some_and(pulse_of)),
        };
        let mask = by_inst.get(&k).map_or(0, |&j| cp.mask[j]);
        let mut cell: Option<Cell<'_>> = None;
        let mut mine: Vec<(usize, Vec<u64>)> = Vec::new();
        for (i, (kind, its)) in l.parts.iter().enumerate() {
            let st = status(m, *kind, &known);
            let counted = mask >> i & 1 == 1;
            match st {
                0 => {
                    if !counted {
                        class_diff.add(format!(
                            "{} part {kind:?}: counted by the check, not by the replay",
                            nl.inst_name(ku)
                        ));
                        continue;
                    }
                }
                u8::MAX => {
                    scalar_other += 1;
                    if counted {
                        class_diff.add(format!(
                            "{} part {kind:?}: of the other kind, counted by the replay",
                            nl.inst_name(ku)
                        ));
                    }
                    continue;
                }
                c => {
                    scalar_classes[usize::from(c) - 1] += 1;
                    if counted {
                        class_diff.add(format!("{} part {kind:?}: not counted by the check (class {c}), counted by the replay", nl.inst_name(ku)));
                    }
                    continue;
                }
            }
            let c = cell.get_or_insert_with(|| {
                let pins: Vec<Option<Vec<bool>>> = nl.pins(ku).iter().map(|&x| values(x)).collect();
                let state = state_pin(m).and_then(|(pi, inv)| {
                    pins[pi]
                        .as_ref()
                        .map(|v| v.iter().map(|&b| b != inv).collect())
                });
                let tk: Vec<Option<Vec<bool>>> = net
                    .iter()
                    .map(|x| x.and_then(|x| ticks.get(&x)).map(|t| (**t).clone()))
                    .collect();
                let mut c = Cell {
                    m,
                    pins,
                    state,
                    ticks: tk,
                    n,
                };
                if gate_enable(m).is_some() {
                    c.state = c.gate_state();
                }
                c
            });
            // A part with a pin the gate-level trace has no values for is not compared.
            let usable = reads(m, *kind).iter().all(|r| match r {
                Read::Pin(p) => c.pins[usize::from(*p)].is_some(),
                Read::State => c.state.is_some(),
                Read::Tick(p) => c.ticks[usize::from(*p)].is_some(),
            });
            scalar_counted[match kind {
                PartKind::Leakage => 0,
                PartKind::Pin(_) => 1,
                PartKind::Pulse(_) => 2,
            }] += 1;
            if !usable {
                missing.add(nl.inst_name(ku));
                mine.push((its.len(), Vec::new()));
                continue;
            }
            let want: Vec<u64> = its.iter().map(|&it| c.count(*kind, it)).collect();
            let j = by_inst[&k];
            let at: usize = (0..i)
                .filter(|&q| mask >> q & 1 == 1)
                .map(|q| l.parts[q].1.len())
                .sum();
            let from = cp.cnt_off[j] as usize + at;
            let got = &rep.counters.values()[from..from + its.len()];
            let eq = want.iter().zip(got).filter(|(a, b)| a == b).count();
            items += want.len();
            equal_items += eq;
            if eq == want.len() {
                equal_parts += 1;
            } else {
                let at = want.iter().zip(got).position(|(a, b)| a != b).unwrap_or(0);
                differ.add(format!(
                    "{} part {kind:?} item {:?}: replay {} scalar {}",
                    nl.inst_name(ku),
                    its[at],
                    got[at],
                    want[at]
                ));
            }
            mine.push((its.len(), want));
        }
        for (_, why) in &l.skipped {
            scalar_classes[match why {
                Why::Inout => 6,
                Why::Clock => 3,
            }] += 1;
        }
        if !mine.is_empty() {
            scalar_words.insert(k, mine);
        }
    }
    // The class counts and the total of the parts are the check's own.
    let mut classes_ok = true;
    for (c, f) in sc_replay::plan::PartClass::ALL.iter().zip(&cp.folds) {
        let mine = scalar_classes[c.index()];
        if mine != f.count {
            classes_ok = false;
            let _ = writeln!(
                fail,
                "parts in the class `{}`: the replay {}, the check {mine}",
                c.name(),
                f.count
            );
        }
    }
    let scalar_total: u64 = scalar_counted.iter().sum::<u64>() + scalar_classes.iter().sum::<u64>();
    if scalar_total != cp.total() {
        let _ = writeln!(
            fail,
            "the parts of all instances: the check counts {scalar_total}, the replay {} (counted and classes)",
            cp.total()
        );
    }
    if scalar_other != cp.other_kind {
        let _ = writeln!(
            fail,
            "parts of the other kind (pulse parts off a pulse net, pin parts on one): the replay {}, the check {scalar_other}",
            cp.other_kind
        );
    }
    let _ = writeln!(
        out,
        "counts of the cells: {} instances with parts, {} counted parts ({} leakage, {} pin, {} pulse), {items} counts compared",
        insts.len(),
        cp.counted(),
        scalar_counted[0],
        scalar_counted[1],
        scalar_counted[2],
    );
    let _ = writeln!(
        out,
        "  parts equal in every count: {equal_parts}, counts equal: {equal_items}, parts differ: {}, parts not compared (no gate-level value): {}",
        differ.n, missing.n
    );
    let _ = writeln!(
        out,
        "  parts of all instances: {scalar_total} by the check, {} by the replay; of the other kind: {scalar_other}",
        cp.total()
    );
    for (k, f) in sc_replay::plan::PartClass::ALL.iter().zip(&cp.folds) {
        let _ = writeln!(
            out,
            "  not counted, {}: {} parts by the replay, {} by the check ({})",
            k.name(),
            f.count,
            scalar_classes[k.index()],
            k.about()
        );
    }
    let _ = writeln!(
        out,
        "  nets that carry a pulse: {} (the check's own search), {} by the replay; gated clock nets and clock-tree buffers are among them; pulse rows equal to the gate-level trace: {} nets, differ: {}",
        ticks.len(),
        rep.plan.pulse_nets,
        tick_nets.len() - tick_bad.n,
        tick_bad.n
    );
    let c = rep.counted_report(nl);
    let _ = writeln!(
        out,
        "  output changes: {}, the energy shared over more than one decisive pin: {}, no group applies: {}, with an asynchronous clear or preset: {}",
        c.changes, c.multi, c.unmatched, c.asynchronous
    );
    for (what, d) in [
        ("counts differ", &differ),
        ("counted part with no gate-level value", &missing),
        ("pin with no gate-level net", &no_gate),
        (
            "net whose pulse differs from the gate-level trace",
            &tick_bad,
        ),
        (
            "net whose pulse row of the replay has other cycles than the check's",
            &tick_count,
        ),
        (
            "net that carries a pulse in only one of the two searches",
            &pulse_set,
        ),
        ("part whose class differs", &class_diff),
    ] {
        if d.n > 0 {
            let _ = writeln!(fail, "{what}: {} (first: {})", d.n, d.first.join("; "));
        }
    }
    let _ = classes_ok;
    // The stored form: the annotation of the replay, applied to the design, gives the counts.
    let a = rep
        .cell_counts(nl)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let ann = rep
        .annotation(nl, "rtl", SCOPE)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let dn = sc_power::annotation::DesignNets::of_source(
        &snap.design,
        sc_power::annotation::SourceKind::Replay,
    )
    .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let applied = ann.apply(&snap.design, &dn);
    if applied.cells != a || applied.cells_stale.count != 0 {
        let _ = writeln!(
            fail,
            "the stored counts differ from the counts of the replay"
        );
    }
    // The counts as the scalar code made them, in the layout of the replay's.
    let (rows_a, ends_a, words_a) = a.raw();
    let mut words_b = words_a.to_vec();
    let mut start = 0usize;
    for (j, &row) in rows_a.iter().enumerate() {
        let k = cp.inst[j];
        let _ = row;
        if let Some(parts) = scalar_words.get(&k) {
            let mut at = start + 2;
            for (len, w) in parts {
                if !w.is_empty() {
                    words_b[at..at + len].copy_from_slice(w);
                }
                at += len;
            }
        }
        start = ends_a[j] as usize;
    }
    let b = CellCounts::new(
        a.cycles(),
        a.duration_ns(),
        rows_a.to_vec(),
        ends_a.to_vec(),
        words_b,
    );
    // The power: the model without counts, the counts of the replay and the scalar counts.
    let job = sc_kernel::Job::new(None);
    let mut timer = sc_timing::Timer::new(
        snap,
        &sc_timing::TimingKnobs::default(),
        &sc_timing::WireKnobs::default(),
        &job,
    )
    .map_err(|e| anyhow::anyhow!("timer: {e:?}"))?
    .0;
    let (acts, _) = sc_power::propagate(
        &timer,
        snap,
        &sc_power::PowerKnobs::default(),
        &applied.nets,
        &job,
    )
    .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let mut power = |acts: sc_power::Activities| {
        sc_power::analyse(&mut timer, sc_timing::Scenario(0), snap, &acts, &job)
            .map(|r| r.0)
            .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))
    };
    let model = power(acts.clone())?;
    let from_a = power(acts.clone().with_cell_counts(a))?;
    let from_b = power(acts.with_cell_counts(b))?;
    let _ = writeln!(
        out,
        "power of ibex.minimal in nW, model without counts | counts of the replay (of it from counts):"
    );
    for g in sc_power::Group::ALL {
        let (m0, a0, c0) = (model.groups[&g], from_a.groups[&g], from_a.counted[&g]);
        let _ = writeln!(
            out,
            "  {:<14} leakage {:>12.1} | {:>12.1} ({:>12.1})  internal {:>12.1} | {:>12.1} ({:>12.1})  switching {:>12.1} | {:>12.1}",
            g.name(),
            m0.leakage_nw,
            a0.leakage_nw,
            c0.leakage_nw,
            m0.internal_nw,
            a0.internal_nw,
            c0.internal_nw,
            m0.switching_nw,
            a0.switching_nw
        );
    }
    let (tm, ta) = (model.total(), from_a.total());
    let _ = writeln!(
        out,
        "  total          leakage {:>12.1} | {:>12.1}  internal {:>12.1} | {:>12.1}  switching {:>12.1} | {:>12.1}",
        tm.leakage_nw,
        ta.leakage_nw,
        tm.internal_nw,
        ta.internal_nw,
        tm.switching_nw,
        ta.switching_nw
    );
    if from_a.groups != from_b.groups
        || from_a.counted != from_b.counted
        || from_a.per_inst != from_b.per_inst
    {
        let _ = writeln!(
            fail,
            "the power from the counts of the replay differs from the power from the scalar counts"
        );
    } else {
        let _ = writeln!(
            out,
            "  power from the scalar counts: equal for every group and instance"
        );
    }
    Ok(fail)
}
