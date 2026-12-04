//! `bench arith`: the isolated bench of the arithmetic catalogue.
//!
//! Adders. Each candidate of `sc_synth::prefix::AdderArch::catalogue` (the ripple, Brent-Kung,
//! Sklansky and Kogge-Stone graphs, the Harris taxonomy `(l, f, t)` between them and the sparse
//! trees) is built alone in a Bit IR module for each width and arrival profile, checked against
//! the sum of its operands, covered for delay by the region cover of the mapper with its inputs
//! at the profile, and its delay, area, cells, levels, fanout and span are recorded
//! (`sc_synth::adders::adder_row`). The model is the M1 cell line of step 2 at the default
//! `timing.gain_target`, no wire, the sky130 kit library with the `dont_use` of
//! `bench/reference/synth.toml`. Each candidate is also priced by the library tables: the module
//! goes through the stage `map` (the area map of the flow) and the netlist timer
//! (`timing.delay_calc = correlate`, the Liberty tables at the real loads, no wire) times it with
//! the inputs at the profile (`set_input_delay` per bit, the reference inverter as driving cell,
//! the fanout-of-4 load of the kit on every output); the row gets that delay and the Liberty area
//! of the netlist. The size and depth of each prefix graph are set against Snir's bound and
//! against the best known sizes of the published table (`bench/reference/arith-published.toml`).
//!
//! Multipliers. Each form of `sc_synth::multipliers::MulForm` (AND rows with Baugh-Wooley rows
//! when signed, radix-4 Booth rows, radix-8 Booth rows as a bench row only; all with the Dadda
//! tree and the adder of the architecture table) is built for each width, signed and unsigned,
//! checked against the integer product (every pattern up to 16 input bits), covered for delay
//! with the inputs at 0, and its rows, full and half adders, final adder (its depth against
//! Snir's bound and the logarithmic depth) and cover are recorded; the counts of the Dadda tree
//! and the Booth row count are set against their published values.
//!
//! Rows run in parallel, results in row order. It prints one table per width and profile and
//! the multiplier table, and writes the rows as JSON to `target/bench/arith/` (or `--out`). Not
//! part of CI; the unit tests are.

#![allow(
    clippy::struct_excessive_bools,
    clippy::items_after_statements,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "a bench: one row per candidate with its marks, one run function, fs and ps"
)]

use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use sc_synth::adders::{AdderRow, Pricing, adder_row, pick};
use sc_synth::prefix::AdderArch;
use sc_synth::{CellLine, CutRank, DontUse, Fs, MapOpts, MatchLib, RegionRun, Relax, TableLine};
use serde::Serialize;

/// The options of `bench arith`.
pub(crate) struct Opts {
    /// The operand widths.
    pub widths: Vec<usize>,
    /// The worker threads.
    pub threads: usize,
    /// The folder of the JSON rows.
    pub out: Option<PathBuf>,
    /// Run the counter tree rows (`tree_bench.rs`) instead of the adder rows.
    pub trees: bool,
    /// Run the rows of the final adder built from an arrival profile (`profile_bench.rs`).
    pub profiles: bool,
}

/// The default widths.
pub(crate) const WIDTHS: [usize; 6] = [8, 16, 24, 32, 53, 64];

/// The arrival profiles of the operand bits, in stages of the reference buffer of the model
/// (`CellLine::stage`). `span` is `ceil(log2 w)` stages: the levels of the shallowest prefix
/// graph of the width, so a ramp is as long as the adder is deep.
pub(crate) const PROFILES: [&str; 5] = ["flat", "late_msb", "late_lsb", "late_b", "tree"];

/// The arrival of bit `i` of operands a and b of width `w` in profile `p`, in stages.
fn profile_stages(p: &str, i: usize, w: usize) -> (f64, f64) {
    #[allow(clippy::cast_precision_loss, reason = "widths are small")]
    let (fi, fw) = (i as f64, w.max(2) as f64);
    let span = fw.log2().ceil();
    let ramp = if w > 1 { fi / (fw - 1.0) } else { 0.0 };
    match p {
        "late_msb" => (span * ramp, span * ramp),
        "late_lsb" => (span * (1.0 - ramp), span * (1.0 - ramp)),
        "late_b" => (0.0, span),
        // The output profile of a column-compression tree: the middle columns arrive last.
        "tree" => {
            let t = span * (1.0 - (2.0 * ramp - 1.0).abs());
            (t, t)
        }
        _ => (0.0, 0.0),
    }
}

/// The size and depth of a prefix graph against the two depth bounds of prefix circuits.
///
/// A prefix circuit on `n` inputs of size `s` (operators) and depth `d` has `s + d >= 2n - 2`
/// (Snir 1986, cited on the design page), and `d >= ceil(log2 n)` (the last prefix depends on all `n` inputs, and an
/// operator has two). The deficiencies are the distances from those bounds: 0 is a graph on the
/// size-plus-depth bound, and a negative number is a miscounted graph. The size counts the
/// operators a prefix reads, not operators nothing reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Snir {
    /// The inputs.
    pub(crate) n: usize,
    /// The operators that some prefix reads.
    pub(crate) size: usize,
    /// The levels to the deepest prefix.
    pub(crate) depth: u32,
    /// `size + depth - (2n - 2)`.
    pub(crate) deficiency: i64,
    /// `depth - ceil(log2 n)`.
    pub(crate) log_gap: i64,
}

pub(crate) fn snir(g: &sc_synth::prefix::PrefixGraph) -> Snir {
    let n = g.positions();
    // The operators a prefix reads: walk down from the tops.
    let mut live = vec![false; n + g.combs.len()];
    let mut stack: Vec<usize> = g.top.clone();
    while let Some(c) = stack.pop() {
        if !std::mem::replace(&mut live[c], true) && c >= n {
            let (hi, lo) = g.combs[c - n];
            stack.push(hi);
            stack.push(lo);
        }
    }
    let size = live[n..].iter().filter(|l| **l).count();
    let depth = g.depth();
    let log2 = if n == 0 {
        0
    } else {
        n.next_power_of_two().ilog2()
    };
    let n_i = i64::try_from(n).unwrap_or(i64::MAX);
    Snir {
        n,
        size,
        depth,
        deficiency: i64::try_from(size).unwrap_or(i64::MAX) + i64::from(depth) - (2 * n_i - 2),
        log_gap: i64::from(depth) - i64::from(log2),
    }
}

/// The prefix graphs of the flat profile that have a row in the published table of sizes, against
/// the best known size and Snir's bound at their depth.
fn print_prefix_comparison(rows: &[Row]) {
    println!(
        "prefix sizes against the published table (best known size, Snir's bound at the depth):"
    );
    for r in rows.iter().filter(|r| r.profile == "flat") {
        if let (Some(best), Some(over)) = (r.best_known_size, r.size_over_best_known) {
            println!(
                "{:>5} {:>12} depth {:>3} size {:>5} best known {:>5} bound {:>5} over best known {:>4}",
                r.width, r.arch, r.prefix_depth, r.prefix_size, best, r.snir_size_bound, over
            );
        }
    }
}

/// One JSON row.
#[derive(Serialize)]
struct Row {
    /// The prefix graph against Snir's bound and the logarithmic depth ([`Snir`]).
    prefix_size: usize,
    prefix_depth: u32,
    /// Snir's bound on the size at this depth, `2n - 2 - depth`.
    snir_size_bound: i64,
    /// The best known size of a prefix adder of this width and depth, and the size of the
    /// method of the same source (`bench/reference/arith-published.toml`), when it has a row.
    best_known_size: Option<usize>,
    arithtreerl_size: Option<usize>,
    /// `prefix_size - best_known_size`.
    size_over_best_known: Option<i64>,
    snir_deficiency: i64,
    log_depth_gap: i64,
    width: usize,
    profile: String,
    arch: String,
    delay_ps: f64,
    area_um2: f64,
    cells: usize,
    op_levels: u32,
    aig_levels: u32,
    fanout_max: u32,
    span: u64,
    patterns: u64,
    best_delay: bool,
    nldm_delay_ps: f64,
    nldm_area_um2: f64,
    best_nldm: bool,
    /// The cover priced by the tables at the real loads and the wire of the span (the pricing
    /// of the selection).
    model_delay_ps: f64,
    model_area_um2: f64,
    /// The same cover without the wire: the tables alone, for the comparison with the timer.
    table_delay_ps: f64,
    um_per_sink: f64,
    best_model: bool,
    /// The candidate the selection rule picks when the required time is the best model delay.
    picked_tight: bool,
    /// The candidate it picks when the required time is 25 percent above the best model delay.
    picked_loose: bool,
    /// The candidate it picks when the required time is 60 percent above.
    picked_slack: bool,
    /// The delay and area of the candidate mapped and timed by the ground truth of the selection
    /// (`sc_opt::datapath::truth::BenchTruth`: the mapper and the timer called directly), against `nldm_*`
    /// (the same through the commands).
    truth_delay_ps: f64,
    truth_area_um2: f64,
}

#[allow(clippy::cast_precision_loss, reason = "fs to ps for the table")]
pub(crate) fn ps(fs: Fs) -> f64 {
    fs as f64 / 1000.0
}

/// The sky130 hd library (`$SC_SKY130_HD`), compiled in a temporary folder, and the `dont_use`
/// list of `library.sky130_hd` in `bench/reference/synth.toml`.
pub(crate) fn library(root: &Path) -> Result<(sc_db::LibSet, Vec<String>)> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .ok_or_else(|| anyhow!("SC_SKY130_HD is not set; run inside `nix develop .#synth`"))?;
    let (tech, cells) = crate::ref_designs::sky130_lefs()?;
    let dir = tempfile::tempdir()?;
    let out = dir.path().join("sky130_fd_sc_hd.sclib");
    sc_libbuild::build_files(
        &hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        &tech,
        &[cells],
        &out,
        &sc_libbuild::FitKnobs::default(),
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|d| anyhow!("building the library: {:?}", d.first().map(|x| &x.message)))?;
    let libs = sc_db::LibSet::load("tt", &[out.display().to_string()])
        .map_err(|d| anyhow!("loading the library: {d}"))?;
    let text = std::fs::read_to_string(root.join("bench/reference/synth.toml"))?;
    let cfg: toml::Value = toml::from_str(&text)?;
    let dont_use = cfg
        .get("library")
        .and_then(|l| l.get("sky130_hd"))
        .and_then(|l| l.get("dont_use"))
        .and_then(toml::Value::as_array)
        .ok_or_else(|| anyhow!("bench/reference/synth.toml: no library.sky130_hd.dont_use"))?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    Ok((libs, dont_use))
}

/// The delay (ps, the latest output arrival) and the Liberty area (um2) of the candidate under
/// the library tables: the stage `map` of the module, then `timing.summary` with
/// `timing.delay_calc = correlate` and no wire, the inputs at `arrive` (ps, bit by bit: a, b).
fn nldm_row(
    reg: &sc_app::Registry,
    libs: &sc_db::LibSet,
    dont_use: &[String],
    arch: AdderArch,
    width: usize,
    arrive: &[(f64, f64)],
    load_ff: f64,
) -> Result<(f64, f64), String> {
    use sc_api::knob::KnobValue;
    let (ir, ..) = sc_synth::adders::adder_module(arch, width, false).map_err(|d| d.message)?;
    let mut ctx = sc_kernel::Ctx::new(sc_db::Db::new());
    let mut knobs = sc_api::knob::KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    knobs.insert(
        "synth.dont_use".to_owned(),
        KnobValue::List(dont_use.to_vec()),
    );
    knobs.insert(
        "timing.delay_calc".to_owned(),
        KnobValue::Str("correlate".to_owned()),
    );
    knobs.insert("timing.wire".to_owned(), KnobValue::Str("none".to_owned()));
    // The benchmarks run the self-checks of our own work (`run.self_check`, off in production).
    knobs.insert("run.self_check".to_owned(), KnobValue::Bool(true));
    ctx.env.knobs = knobs;
    // A period far above any delay: the arrival is the period less the worst slack.
    const PERIOD: f64 = 1.0e6;
    let mut sdc = format!(
        "set_units -time ps -capacitance fF\ncreate_clock -name clk -period {PERIOD}\nset_driving_cell -lib_cell sky130_fd_sc_hd__inv_1 -pin Y [all_inputs]\nset_load {load_ff} [all_outputs]\nset_output_delay 0 -clock clk [all_outputs]\n"
    );
    for (i, (x, y)) in arrive.iter().enumerate() {
        use std::fmt::Write as _;
        let _ = writeln!(sdc, "set_input_delay {x} -clock clk [get_ports {{a[{i}]}}]");
        let _ = writeln!(sdc, "set_input_delay {y} -clock clk [get_ports {{b[{i}]}}]");
    }
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "arith.sdc").map_err(|d| format!("{d:?}"))?;
    let mut t = ctx.db.begin();
    t.set_libs(libs.clone()).map_err(|e| format!("{e:?}"))?;
    t.set_extension(std::sync::Arc::new(ir))
        .map_err(|e| format!("{e:?}"))?;
    t.add_constraints("arith.sdc", "default", cmds)
        .map_err(|e| format!("{e:?}"))?;
    let _ = t.commit("setup");
    let run = |ctx: &mut sc_kernel::Ctx, name: &str| {
        reg.command(name)
            .ok_or_else(|| format!("{name} is not registered"))?
            .run_json(ctx, serde_json::json!({}))
            .map_err(|d| format!("{name}: {} {}", d.code().as_str(), d.message))
    };
    // The `map` stage of `synthesize` alone: its output is under its name.
    let run_window = |ctx: &mut sc_kernel::Ctx, stage: &str| {
        reg.command("synthesize")
            .ok_or_else(|| "synthesize is not registered".to_owned())?
            .run_json(ctx, serde_json::json!({"from": stage, "to": stage}))
            .map_err(|d| format!("synthesize {stage}: {} {}", d.code().as_str(), d.message))
    };
    let map = run_window(&mut ctx, "map")?;
    let area = map["map"]["area_um2"].as_f64().unwrap_or(0.0);
    let sum = run(&mut ctx, "timing.summary")?;
    let wns = sum["checks"][0]["total"]["wns"]
        .as_f64()
        .ok_or_else(|| format!("no setup slack: {sum}"))?;
    Ok((PERIOD - wns, area))
}

/// The load of every output in fF: `fanout` inputs of the reference cell of
/// `library.sky130_hd.reference` in `bench/reference/synth.toml` (the inverter, fanout 4).
fn reference_load_ff(libs: &sc_db::LibSet) -> Result<f64> {
    let cell = libs
        .cell("sky130_fd_sc_hd__inv_1")
        .ok_or_else(|| anyhow!("no sky130_fd_sc_hd__inv_1 in the library"))?;
    let pin = libs
        .master(cell)
        .pins
        .iter()
        .find(|p| p.name == "A")
        .ok_or_else(|| anyhow!("sky130_fd_sc_hd__inv_1 has no pin A"))?;
    Ok(4.0 * pin.cap_ff)
}

/// Runs the bench.
///
/// # Errors
/// When the library cannot be built or loaded, a candidate is not the sum, or a cover fails.
pub(crate) fn run(root: &Path, opts: &Opts) -> Result<()> {
    if opts.trees {
        return crate::tree_bench::run(root, opts);
    }
    if opts.profiles {
        return crate::profile_bench::run(root, opts);
    }
    let (libs, dont_use_list) = library(root)?;
    let dont_use = DontUse::new(&dont_use_list)
        .map_err(|d| anyhow!("the dont_use list: {:?}", d.first().map(|x| &x.message)))?;
    let lib = MatchLib::new(&libs, &dont_use)
        .map_err(|d| anyhow!("the usable library: {:?}", d.first().map(|x| &x.message)))?;
    let gain = sc_timing::TimingKnobs::default().gain_target;
    let line = CellLine::new(&libs, &lib, gain, true);
    let stage = line.stage();
    let wire = sc_synth::timing::NoWire;
    let run = RegionRun {
        model: &line,
        wire: &wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: Relax::PerOutput,
        groups: true,
    };
    let mopts = MapOpts {
        multi_output: true,
        ..MapOpts::default()
    };
    let mut jobs: Vec<(usize, &str, AdderArch)> = Vec::new();
    for &w in &opts.widths {
        for p in PROFILES {
            for a in AdderArch::catalogue(w) {
                jobs.push((w, p, a));
            }
        }
    }
    let table = TableLine::new(&libs, &lib);
    let unit = {
        let u = sc_timing::para::wire_ctx(
            &libs,
            &sc_timing::TimingKnobs::default(),
            &sc_timing::WireKnobs::default(),
        )
        .map_err(|d| anyhow!("the wire estimate: {}", d.message))?
        .unit;
        (f64::midpoint(u.h.0, u.v.0), f64::midpoint(u.h.1, u.v.1))
    };
    let pricing = Pricing {
        table: &table,
        unit,
        run,
    };
    let results: Vec<Result<AdderRow, String>> = sc_kernel::run_at(opts.threads, || {
        sc_kernel::try_map(&jobs, |k, &(w, p, arch)| {
            let to_fs = |s: f64| {
                #[allow(clippy::cast_possible_truncation, reason = "stages times a stage")]
                let v = (s * stage as f64).round() as Fs;
                v
            };
            let (a, b): (Vec<Fs>, Vec<Fs>) = (0..w)
                .map(|i| {
                    let (x, y) = profile_stages(p, i, w);
                    (to_fs(x), to_fs(y))
                })
                .unzip();
            Ok(adder_row(
                &lib,
                &mopts,
                &run,
                Some(&pricing),
                arch,
                w,
                false,
                &a,
                &b,
                k as u64,
            )
            .map_err(|d| format!("{} {}", d.code().as_str(), d.message)))
        })
    })
    .map_err(|d| anyhow!("{}", d.message))?
    .map_err(|d| anyhow!("{}", d.message))?;
    let mut rows: Vec<Row> = Vec::with_capacity(jobs.len());
    for (&(w, p, _), r) in jobs.iter().zip(results) {
        let r = r.map_err(|e| anyhow!("width {w}, profile {p}: {e}"))?;
        let sn = snir(&r.arch.graph(w));
        rows.push(Row {
            prefix_size: sn.size,
            prefix_depth: sn.depth,
            snir_size_bound: 2 * i64::try_from(sn.n).unwrap_or(0) - 2 - i64::from(sn.depth),
            best_known_size: None,
            arithtreerl_size: None,
            size_over_best_known: None,
            snir_deficiency: sn.deficiency,
            log_depth_gap: sn.log_gap,
            width: w,
            profile: p.to_owned(),
            arch: r.arch.family(w),
            delay_ps: ps(r.delay_fs),
            area_um2: r.area_um2,
            cells: r.cells,
            op_levels: r.op_levels,
            aig_levels: r.aig_levels,
            fanout_max: r.fanout_max,
            span: r.span,
            patterns: r.patterns,
            best_delay: false,
            nldm_delay_ps: 0.0,
            nldm_area_um2: 0.0,
            best_nldm: false,
            model_delay_ps: r.priced_delay_fs.map_or(0.0, ps),
            model_area_um2: r.priced_area_um2,
            table_delay_ps: r.plain_delay_fs.map_or(0.0, ps),
            um_per_sink: r.um_per_sink,
            best_model: false,
            picked_tight: false,
            picked_loose: false,
            picked_slack: false,
            truth_delay_ps: 0.0,
            truth_area_um2: 0.0,
        });
    }
    let published = crate::arith_mul::load_prefix_refs(root)?;
    for r in &mut rows {
        if let Some(p) = crate::arith_mul::find_ref(&published, r.width, r.prefix_depth) {
            r.best_known_size = Some(p.best_known);
            r.arithtreerl_size = Some(p.arithtreerl);
            r.size_over_best_known = Some(
                i64::try_from(r.prefix_size).unwrap_or(0)
                    - i64::try_from(p.best_known).unwrap_or(0),
            );
        }
    }
    // The rows of one (width, profile), consecutive.
    let bounds: Vec<(usize, usize)> = {
        let mut b: Vec<(usize, usize)> = Vec::new();
        for (k, r) in rows.iter().enumerate() {
            match b.last_mut() {
                Some(last)
                    if (rows[last.0].width, &rows[last.0].profile) == (r.width, &r.profile) =>
                {
                    last.1 = k + 1;
                }
                _ => b.push((k, k + 1)),
            }
        }
        b
    };
    // The table pricing, one in-process flow per row, in parallel, results in row order.
    let load_ff = reference_load_ff(&libs)?;
    let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0.0.0", None, false))
        .map_err(|d| anyhow!("registry: {}", d.message))?;
    let priced: Vec<Result<(f64, f64), String>> = sc_kernel::run_at(opts.threads, || {
        sc_kernel::try_map(&jobs, |_, &(w, p, arch)| {
            let arr: Vec<(f64, f64)> = (0..w)
                .map(|i| {
                    let (x, y) = profile_stages(p, i, w);
                    (x * ps(stage), y * ps(stage))
                })
                .collect();
            Ok(nldm_row(
                &reg,
                &libs,
                &dont_use_list,
                arch,
                w,
                &arr,
                load_ff,
            ))
        })
    })
    .map_err(|d| anyhow!("{}", d.message))?
    .map_err(|d| anyhow!("{}", d.message))?;
    for (r, n) in rows.iter_mut().zip(priced) {
        let (d, a) = n.map_err(|e| anyhow!("width {}, {} {}: {e}", r.width, r.profile, r.arch))?;
        r.nldm_delay_ps = d;
        r.nldm_area_um2 = a;
    }
    // The ground truth of the selection, row by row, against the netlist timer through the
    // commands.
    let truth =
        sc_opt::datapath::truth::BenchTruth::new(&libs, &dont_use, "sky130_fd_sc_hd__inv_1")
            .map_err(|e| anyhow!("the ground truth: {e}"))?;
    let truths: Vec<Result<(f64, f64), String>> = sc_kernel::run_at(opts.threads, || {
        sc_kernel::try_map(&jobs, |_, &(w, p, arch)| {
            let arr: Vec<(f64, f64)> = (0..w)
                .map(|i| {
                    let (x, y) = profile_stages(p, i, w);
                    (x * ps(stage), y * ps(stage))
                })
                .collect();
            Ok(truth
                .slack(arch, w, &arr, 1.0e6)
                .map(|(s, a)| (1.0e6 - s, a)))
        })
    })
    .map_err(|d| anyhow!("{}", d.message))?
    .map_err(|d| anyhow!("{}", d.message))?;
    for (r, t) in rows.iter_mut().zip(truths) {
        let (d, a) = t.map_err(|e| anyhow!("width {}, {} {}: {e}", r.width, r.profile, r.arch))?;
        r.truth_delay_ps = d;
        r.truth_area_um2 = a;
    }
    // The selection by the ground truth: the pick of the rule at required times of 1.0, 1.25 and
    // 1.6 times the best delay of the group, against the pick by the netlist timer.
    let (mut sel_ok, mut sel_n, mut worst_gap) = (0usize, 0usize, 0.0f64);
    for &(lo, hi) in &bounds {
        let chunk = &rows[lo..hi];
        worst_gap = chunk.iter().fold(worst_gap, |g, r| {
            g.max((r.truth_delay_ps - r.nldm_delay_ps).abs())
        });
        let best = chunk
            .iter()
            .map(|r| r.nldm_delay_ps)
            .fold(f64::INFINITY, f64::min);
        for factor in [1.0, 1.25, 1.6] {
            let req = best * factor;
            let rank = |d: f64, a: f64| (((req - d) * 1000.0).round() as Fs, a);
            let t: Vec<(Fs, f64)> = chunk
                .iter()
                .map(|r| rank(r.truth_delay_ps, r.truth_area_um2))
                .collect();
            let n: Vec<(Fs, f64)> = chunk
                .iter()
                .map(|r| rank(r.nldm_delay_ps, r.nldm_area_um2))
                .collect();
            sel_n += 1;
            sel_ok += usize::from(pick(&t) == pick(&n));
        }
    }
    println!(
        "selection by the ground truth: the pick equals the pick by the netlist timer in {sel_ok} of          {sel_n} (case, required time) pairs; the largest delay gap {worst_gap:.3} ps"
    );
    for &(lo, hi) in &bounds {
        let chunk = &mut rows[lo..hi];
        let best = chunk
            .iter()
            .enumerate()
            .min_by(|x, y| {
                x.1.nldm_delay_ps
                    .total_cmp(&y.1.nldm_delay_ps)
                    .then(x.1.nldm_area_um2.total_cmp(&y.1.nldm_area_um2))
            })
            .map_or(0, |b| b.0);
        chunk[best].best_nldm = true;
    }
    // The model's best of each (width, profile) and the pick of the selection rule at a tight
    // and at a loose required time (`sc_synth::adders::pick`, the rule of the step).
    for &(lo, hi) in &bounds {
        let chunk = &mut rows[lo..hi];
        let best = chunk
            .iter()
            .enumerate()
            .min_by(|x, y| {
                x.1.model_delay_ps
                    .total_cmp(&y.1.model_delay_ps)
                    .then(x.1.model_area_um2.total_cmp(&y.1.model_area_um2))
            })
            .map_or(0, |b| b.0);
        chunk[best].best_model = true;
        let best_fs = (chunk[best].model_delay_ps * 1000.0).round() as Fs;
        for (which, factor) in [(0, 1.0), (1, 1.25), (2, 1.6)] {
            let req = (best_fs as f64 * factor).round() as Fs;
            let ranks: Vec<(Fs, f64)> = chunk
                .iter()
                .map(|r| {
                    (
                        req - (r.model_delay_ps * 1000.0).round() as Fs,
                        r.model_area_um2,
                    )
                })
                .collect();
            if let Some(k) = pick(&ranks) {
                match which {
                    0 => chunk[k].picked_tight = true,
                    1 => chunk[k].picked_loose = true,
                    _ => chunk[k].picked_slack = true,
                }
            }
        }
    }
    // The best delay of each (width, profile), ties by area.
    for &(lo, hi) in &bounds {
        let chunk = &mut rows[lo..hi];
        let best = chunk
            .iter()
            .enumerate()
            .min_by(|x, y| {
                x.1.delay_ps
                    .total_cmp(&y.1.delay_ps)
                    .then(x.1.area_um2.total_cmp(&y.1.area_um2))
            })
            .map_or(0, |b| b.0);
        chunk[best].best_delay = true;
    }
    println!(
        "bench arith: model = Liberty tables at the real loads plus the wire of the span (the \
         pricing of the selection); m1 = cell line at gain {gain}, one stage {:.1} ps, no wire; \
         nldm = the stage `map` and the netlist timer (correlate, no wire)",
        ps(stage)
    );
    println!(
        "{:>5} {:>9} {:>12} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>6} {:>4} {:>4} {:>4} {:>6} {:>5} {:>4} {:>5} {:>5}  sel",
        "width",
        "profile",
        "arch",
        "model_ps",
        "model_um2",
        "table_ps",
        "nldm_ps",
        "nldm_um2",
        "m1_ps",
        "cells",
        "ops",
        "aig",
        "fo",
        "span",
        "s",
        "d",
        "snir",
        "dlog"
    );
    for r in &rows {
        println!(
            "{:>5} {:>9} {:>12} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>6} {:>4} {:>4} {:>4} {:>6} {:>5} {:>4} {:>5} {:>5}  {}{}{}{}{}",
            r.width,
            r.profile,
            r.arch,
            r.model_delay_ps,
            r.model_area_um2,
            r.table_delay_ps,
            r.nldm_delay_ps,
            r.nldm_area_um2,
            r.delay_ps,
            r.cells,
            r.op_levels,
            r.aig_levels,
            r.fanout_max,
            r.span,
            r.prefix_size,
            r.prefix_depth,
            r.snir_deficiency,
            r.log_depth_gap,
            if r.best_model { "model " } else { "" },
            if r.best_nldm { "nldm " } else { "" },
            if r.picked_tight { "pick " } else { "" },
            if r.picked_loose { "x1.25 " } else { "" },
            if r.picked_slack { "x1.6" } else { "" },
        );
    }
    // The rankings: the best architecture of each (width, profile) by each model.
    let (mut agree, mut groups, mut pick_ok) = (0usize, 0usize, 0usize);
    let (mut m1_agree, mut m1_best) = (0usize, std::collections::BTreeSet::new());
    let mut model_best = std::collections::BTreeSet::new();
    for &(lo, hi) in &bounds {
        let chunk = &rows[lo..hi];
        groups += 1;
        let by = |f: fn(&Row) -> bool| chunk.iter().find(|r| f(r)).map(|r| r.arch.clone());
        let (bm, bn, b1) = (
            by(|r| r.best_model),
            by(|r| r.best_nldm),
            by(|r| r.best_delay),
        );
        agree += usize::from(bm == bn);
        m1_agree += usize::from(b1 == bn);
        pick_ok += usize::from(by(|r| r.picked_tight) == bm);
        model_best.insert(bm.unwrap_or_default());
        m1_best.insert(b1.unwrap_or_default());
    }
    // The order of the three parallel architectures (not ripple), pair by pair: the tables
    // alone against the netlist timer (the same load, no wire), and the full model against it.
    let (mut pairs, mut table_ok, mut model_ok) = (0usize, 0usize, 0usize);
    for &(lo, hi) in &bounds {
        let chunk = &rows[lo..hi];
        let par: Vec<&Row> = chunk.iter().filter(|r| r.arch != "ripple").collect();
        for i in 0..par.len() {
            for j in i + 1..par.len() {
                let by_nldm = par[i].nldm_delay_ps < par[j].nldm_delay_ps;
                pairs += 1;
                table_ok += usize::from((par[i].table_delay_ps < par[j].table_delay_ps) == by_nldm);
                model_ok += usize::from((par[i].model_delay_ps < par[j].model_delay_ps) == by_nldm);
            }
        }
    }
    println!(
        "pair order against the netlist timer over {pairs} pairs of the three parallel adders: \
         tables alone {table_ok}, tables with the wire of the span {model_ok}"
    );
    println!(
        "rankings: the best architecture by the model equals the best by the netlist timer in \
         {agree} of {groups} cases (the M1 line: {m1_agree}); the selection rule at a tight \
         required time picks the model's best in {pick_ok} of {groups}; distinct bests: model \
         {model_best:?}, m1 {m1_best:?}"
    );
    print_prefix_comparison(&rows);
    let muls = crate::arith_mul::rows(&lib, &mopts, &run, &opts.widths, opts.threads)?;
    crate::arith_mul::print(&muls);
    let dir = opts
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/arith"));
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("adders.json");
    let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let doc = serde_json::json!({
        "model": "table_line_span_wire",
        "m1_cell_line_gain": gain,
        "gain_target": gain,
        "stage_ps": ps(stage),
        "loadavg": load.trim(),
        "rows": rows,
    });
    std::fs::write(&file, serde_json::to_string_pretty(&doc)?)?;
    let mul_doc = serde_json::json!({
        "model": "m1_cell_line_inputs_at_0",
        "stage_ps": ps(stage),
        "loadavg": load.trim(),
        "rows": muls,
    });
    std::fs::write(
        dir.join("multipliers.json"),
        serde_json::to_string_pretty(&mul_doc)?,
    )?;
    println!("wrote {}", file.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{profile_stages, snir};
    use sc_synth::prefix::{AdderArch, PrefixGraph};

    fn i(n: usize) -> i64 {
        i64::try_from(n).unwrap()
    }

    fn log2(n: usize) -> i64 {
        i64::from(n.next_power_of_two().trailing_zeros())
    }

    #[test]
    fn ripple_is_on_the_size_plus_depth_bound_and_serial() {
        for n in [2usize, 5, 8, 16, 53] {
            let s = snir(&PrefixGraph::ripple(n));
            assert_eq!(
                (s.size, s.depth),
                (n - 1, u32::try_from(n - 1).unwrap()),
                "{n}"
            );
            assert_eq!(s.deficiency, 0, "{n}");
            assert_eq!(s.log_gap, i(n - 1) - log2(n), "{n}");
        }
    }

    #[test]
    fn sklansky_and_kogge_stone_have_their_published_size_and_log_depth() {
        for n in [4usize, 8, 16, 64] {
            let l = log2(n);
            let sk = snir(&PrefixGraph::sklansky(n));
            assert_eq!(i(sk.size), (i(n) / 2) * l, "sklansky {n}");
            assert_eq!(i64::from(sk.depth), l);
            assert_eq!(sk.log_gap, 0);
            assert_eq!(sk.deficiency, (i(n) / 2) * l + l - (2 * i(n) - 2));
            let ks = snir(&PrefixGraph::kogge_stone(n));
            assert_eq!(i(ks.size), i(n) * l - i(n) + 1, "kogge-stone {n}");
            assert_eq!(i64::from(ks.depth), l);
            assert_eq!(ks.log_gap, 0);
        }
    }

    #[test]
    fn the_catalogue_starts_with_the_adder_of_the_architecture_table() {
        // The bench reads the table: the adder of the lowering is the first candidate of every
        // width, so a row of it is the row of the netlists `lower` makes.
        for w in super::WIDTHS {
            assert_eq!(
                AdderArch::catalogue(w)[0],
                AdderArch::CANONICAL,
                "width {w}"
            );
        }
    }

    #[test]
    fn every_catalogue_graph_meets_both_bounds_and_a_miscounted_one_does_not() {
        for n in [3usize, 8, 24, 32, 53, 64] {
            for a in AdderArch::catalogue(n) {
                let s = snir(&a.graph(n));
                assert!(s.deficiency >= 0, "{} {n}: {s:?}", a.name());
                assert!(s.log_gap >= 0, "{} {n}: {s:?}", a.name());
            }
        }
        // A ripple graph with its last operator dropped is no prefix circuit: the top of the last
        // position is the prefix of the one before, so the size is one short and the deficiency is
        // negative.
        let mut g = PrefixGraph::ripple(8);
        g.combs.pop();
        let last = g.top.len() - 1;
        g.top[last] = g.combs.len() + g.top.len() - 1;
        assert!(snir(&g).deficiency < 0);
    }

    #[test]
    fn the_profiles_ramp_over_the_width() {
        assert_eq!(profile_stages("flat", 3, 8), (0.0, 0.0));
        assert_eq!(profile_stages("late_msb", 0, 8), (0.0, 0.0));
        assert_eq!(profile_stages("late_msb", 7, 8), (3.0, 3.0));
        assert_eq!(profile_stages("late_lsb", 0, 8), (3.0, 3.0));
        assert_eq!(profile_stages("late_b", 5, 16), (0.0, 4.0));
        let (t0, _) = profile_stages("tree", 0, 9);
        let (tm, _) = profile_stages("tree", 4, 9);
        assert!(t0 < tm, "{t0} {tm}");
    }
}
