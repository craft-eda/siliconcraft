//! Timing-driven global placement on a generated sky130 design (needs `SC_SKY130_HD`).
//!
//! The design is a layered random netlist of sky130 high-density cells with one clock, a tenth
//! of the cells flops, floorplanned by `floorplan.init`. `timing_driven_bits_1_8_16` is part of
//! the gate. `measure_timing_driven` is the measurement behind the design page
//! `timing-driven-placement`; run it with
//! `nix develop -c cargo nextest run -p sc-app --run-ignored only measure_timing_driven --no-capture`.
//! `measure_convergence` is the convergence measurement of the design page `global-placement`,
//! and `sky130_reference_change_is_in_microns` pins its 6000-cell case.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::sync::OnceLock;

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobType, KnobValue, Knobs};
use sc_app::{BuildId, Registry};
use sc_db::Db;
use sc_kernel::{Ctx, Job, run_at};
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use sc_place::knobs::DpKnobs;
use sc_place::knobs::{PlaceGlobalKnobs, PlaceMlgKnobs, PlaceTimingKnobs};
use sc_timing::{El, Scenario, Timer, TimingKnobs, WireKnobs};
use serde_json::{Value, json};

/// A splitmix64 stream, so the netlist is the same on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap()).unwrap()
    }
}

/// Combinational cells: name, input pins, output pin.
const GATES: [(&str, &[&str], &str); 7] = [
    ("inv_1", &["A"], "Y"),
    ("buf_1", &["A"], "X"),
    ("nand2_1", &["A", "B"], "Y"),
    ("nor2_1", &["A", "B"], "Y"),
    ("and2_1", &["A", "B"], "X"),
    ("xor2_1", &["A", "B"], "X"),
    ("a21oi_1", &["A1", "A2", "B1"], "Y"),
];

const INPUTS: usize = 200;
const OUTPUTS: usize = 50;

const LEVELS: usize = 20;

/// A netlist of `cells` cells, one in ten a flop, in `LEVELS` levels of gates between the
/// flops: a gate of level `k` reads a net of level `k - 1` (level 0 is the input ports and the
/// flop outputs), the one at the same relative place in the level with probability 0.7 (give or
/// take 8) and any other with probability 0.3, so a placer has some locality to find and the
/// design still has long nets. Flops read the last level. The last `OUTPUTS` gates drive the
/// output ports. The longest path is `LEVELS` gates.
fn verilog(cells: usize, seed: u64) -> String {
    let mut rng = Rng(seed);
    let flops = cells / 10;
    let gates = cells - flops;
    let per = gates / LEVELS;
    let level_of = |g: usize| (g / per).min(LEVELS - 1);
    let mut ports = vec!["clk".to_owned()];
    ports.extend((0..INPUTS).map(|i| format!("in{i}")));
    ports.extend((0..OUTPUTS).map(|i| format!("out{i}")));
    let mut v = format!("module top ({});\n  input clk;\n", ports.join(", "));
    for i in 0..INPUTS {
        writeln!(v, "  input in{i};").unwrap();
    }
    for i in 0..OUTPUTS {
        writeln!(v, "  output out{i};").unwrap();
    }
    let out_of = |g: usize| (g >= gates - OUTPUTS).then(|| format!("out{}", g - (gates - OUTPUTS)));
    for g in 0..gates {
        if out_of(g).is_none() {
            writeln!(v, "  wire n{g};").unwrap();
        }
    }
    for f in 0..flops {
        writeln!(v, "  wire q{f};").unwrap();
    }
    // The nets of each level: level 0 is the inputs and the flop outputs.
    let mut nets: Vec<Vec<String>> = vec![Vec::new(); LEVELS + 1];
    nets[0].extend((0..INPUTS).map(|i| format!("in{i}")));
    nets[0].extend((0..flops).map(|f| format!("q{f}")));
    for g in 0..gates {
        let k = level_of(g);
        let prev = &nets[k];
        let at = g - k * per;
        let mut pick = || {
            if rng.below(10) < 7 {
                let c = at * prev.len() / per.max(1);
                let j = (c + rng.below(17)).saturating_sub(8).min(prev.len() - 1);
                prev[j].clone()
            } else {
                prev[rng.below(prev.len())].clone()
            }
        };
        let (name, ins, o) = GATES[pick_index(g, seed)];
        let mut conns = Vec::new();
        for p in ins {
            conns.push(format!(".{p}({})", pick()));
        }
        let out = out_of(g).unwrap_or_else(|| format!("n{g}"));
        conns.push(format!(".{o}({out})"));
        writeln!(v, "  sky130_fd_sc_hd__{name} g{g} ({});", conns.join(", ")).unwrap();
        if out_of(g).is_none() {
            nets[k + 1].push(out);
        }
    }
    let last = &nets[LEVELS];
    for f in 0..flops {
        let d = &last[rng.below(last.len())];
        writeln!(
            v,
            "  sky130_fd_sc_hd__dfxtp_1 f{f} (.CLK(clk), .D({d}), .Q(q{f}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The gate kind of gate `g`: a fixed mix from the seed.
fn pick_index(g: usize, seed: u64) -> usize {
    let mut r = Rng(seed ^ (g as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
    r.below(GATES.len())
}

fn sdc(period_ps: u32) -> String {
    format!(
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period {period_ps} -waveform {{0 {}}} [get_ports clk]\n\
         set_input_delay 100 -clock clk [get_ports in*]\n\
         set_input_transition 30 [get_ports in*]\n\
         set_output_delay 150 -clock clk [get_ports out*]\n\
         set_load 10 [get_ports out*]\n",
        period_ps / 2
    )
}

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn new_ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
        .chain(PlaceGlobalKnobs::defs())
        .chain(PlaceMlgKnobs::defs())
        .chain(PlaceTimingKnobs::defs())
        .chain(DpKnobs::defs())
        .chain(TimingKnobs::defs())
        .chain(WireKnobs::defs())
        .chain([
            sc_kernel::backend_knob("place"),
            sc_kernel::backend_knob("sta"),
        ])
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx.env.step = "step".into();
    ctx
}

fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// The sky130 `.sclib`, built once.
fn sclib(reg: &Registry) -> &'static str {
    static LIB: OnceLock<(tempfile::TempDir, String)> = OnceLock::new();
    &LIB.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let hd = sc_io::testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        let out = dir.path().join("hd.sclib").display().to_string();
        let p = json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        });
        run(reg, "lib.build", &mut new_ctx(), p).unwrap();
        (dir, out)
    })
    .1
}

/// The inputs of a measurement that the environment sets. Only the ignored measurement tests
/// read the environment ([`Measure::from_env`]); the gate tests use [`Measure::default`].
#[derive(Default)]
struct Measure {
    /// `SC_TD_NETLIST` and `SC_TD_SDC`: a netlist and its constraints in place of the
    /// generated design.
    design: Option<(std::path::PathBuf, std::path::PathBuf)>,
    /// `SC_TD_DELAY_CALC`: `timing.delay_calc`.
    delay_calc: Option<String>,
    /// `SC_GP_KNOBS`: `place.global` knobs for every run (`knob=value`, `,` between them).
    gp_knobs: String,
}

impl Measure {
    fn from_env() -> Self {
        let design = match (std::env::var("SC_TD_NETLIST"), std::env::var("SC_TD_SDC")) {
            (Ok(v), Ok(c)) => Some((v.into(), c.into())),
            (Err(_), Err(_)) => None,
            _ => panic!("SC_TD_NETLIST and SC_TD_SDC are set together"),
        };
        Self {
            design,
            delay_calc: std::env::var("SC_TD_DELAY_CALC").ok(),
            gp_knobs: std::env::var("SC_GP_KNOBS").unwrap_or_default(),
        }
    }
}

/// A floorplanned session on the generated design with a clock of `period_ps`, or on the
/// netlist and constraints of `ms.design` (the pinned designs).
fn session(
    reg: &Registry,
    dir: &std::path::Path,
    cells: usize,
    period_ps: u32,
    ms: &Measure,
) -> Ctx {
    let mut ctx = new_ctx();
    if let Some(mode) = &ms.delay_calc {
        set(&mut ctx, "timing.delay_calc", KnobValue::Str(mode.clone()));
    }
    set_global(reg, &mut ctx, &ms.gp_knobs);
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(reg)]}),
    )
    .unwrap();
    let (v, c) = ms.design.clone().unwrap_or_else(|| {
        let (v, c) = (dir.join("d.v"), dir.join("d.sdc"));
        std::fs::write(&v, verilog(cells, 20_261_027)).unwrap();
        std::fs::write(&c, sdc(period_ps)).unwrap();
        (v, c)
    });
    run(reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    run(reg, "io.read_sdc", &mut ctx, json!({"files": [c]})).unwrap();
    run(
        reg,
        "floorplan.init",
        &mut ctx,
        json!({
            "utilisation": 0.5,
            "aspect_ratio": 1.0,
            "core_margin_um": 2.0,
            "site": "unithd",
            "io_layer": "met2",
        }),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn set(ctx: &mut Ctx, name: &str, v: KnobValue) {
    ctx.env.knobs.insert(name.to_owned(), v);
}

/// Sets the `place.global` knobs of `pairs` (`knob=value`, `,` between them), each checked
/// against its registered definition, so an unknown name or a value out of range fails.
fn set_global(reg: &Registry, ctx: &mut Ctx, pairs: &str) {
    for kv in pairs.split(',').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap();
        let name = format!("place.global.{k}");
        let def = reg
            .knob(&name)
            .unwrap_or_else(|| panic!("unknown knob `{name}`"));
        let value = match def.ty {
            KnobType::Int { .. } => KnobValue::Int(v.parse().unwrap()),
            KnobType::Float { .. } => KnobValue::Float(v.parse().unwrap()),
            _ => panic!("`{name}` is not a number knob"),
        };
        let value = def
            .check(&value)
            .unwrap_or_else(|e| panic!("{}", e.message));
        set(ctx, &name, value);
    }
}

/// The committed positions of the instances, as bits.
fn positions(ctx: &Ctx) -> Vec<(i32, i32)> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(|i| (*d.insts.x.get(i), *d.insts.y.get(i)))
        .collect()
}

/// Timing on from iteration `start` and the first iteration from there on that starts at an
/// overflow of at most `start_overflow`, every `interval` iterations.
fn timing_on(ctx: &mut Ctx, start: i64, start_overflow: f64, interval: i64) {
    set(ctx, "place.timing.enabled", KnobValue::Bool(true));
    set(ctx, "place.timing.start_iter", KnobValue::Int(start));
    set(
        ctx,
        "place.timing.start_overflow",
        KnobValue::Float(start_overflow),
    );
    set(ctx, "place.timing.interval", KnobValue::Int(interval));
}

/// The metric named `name`, in iteration order.
fn series(ctx: &mut Ctx, name: &str) -> Vec<(Option<u32>, u64)> {
    let (_, m) = ctx.env.events.take_sorted();
    m.into_iter()
        .filter(|m| m.name == name)
        .map(|m| (m.iter, m.value.to_bits()))
        .collect()
}

/// The committed positions, the slack series (iteration and bits) and the HPWL bits of a run.
type Run = (Vec<(i32, i32)>, Vec<(Option<u32>, u64)>, u64);

#[test]
fn timing_driven_bits_1_8_16() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut first: Option<Run> = None;
    for threads in [1, 8, 16] {
        let mut ctx = session(&reg, dir.path(), 3000, 4800, &Measure::default());
        timing_on(&mut ctx, 20, 1.0, 15);
        let out = run_at(threads, || {
            run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap()
        })
        .unwrap();
        let wns = series(&mut ctx, "place.timing.wns");
        let got = (
            positions(&ctx),
            wns,
            out["hpwl_dbu"].as_f64().unwrap().to_bits(),
        );
        // The timing updates ran, and the clock is tight enough that nets were weighted.
        assert!(got.1.len() >= 3, "{} timing updates", got.1.len());
        assert!(f64::from_bits(got.1[0].1) < 0.0, "no violation to weight");
        match &first {
            None => first = Some(got),
            Some(f) => {
                assert!(f.0 == got.0, "positions differ at {threads} threads");
                assert!(f.1 == got.1, "slacks differ at {threads} threads");
                assert_eq!(f.2, got.2, "HPWL differs at {threads} threads");
            }
        }
    }
}

/// The reference HPWL change of the penalty schedule is in microns: on sky130 (1000 DBU per
/// micron) the default is 3.5e8 DBU. Read as 3.5e5 DBU, the generated 6000-cell design takes
/// 457 iterations (1441 at 12 000 cells, `ibex-small` the limit of 3000); in microns 225.
#[test]
fn sky130_reference_change_is_in_microns() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path(), 6000, 4800, &Measure::default());
    let out = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let iters = out["iters"].as_u64().unwrap();
    assert!(iters <= 300, "{iters} iterations");
    assert!(out["overflow"].as_f64().unwrap() <= 0.1);
}

/// What a flow gives: WNS and TNS of the setup check at the end, and the HPWL.
fn flow_result(reg: &Registry, ctx: &mut Ctx) -> (f64, f64, f64, Vec<(u32, f64)>, u64) {
    #[allow(
        clippy::disallowed_methods,
        reason = "the measurement prints the seconds of the solver; nothing reads them back"
    )]
    let t0 = std::time::Instant::now();
    let g = run(reg, "place.global", ctx, json!({"init": "center"})).unwrap();
    println!("  place.global {:.1} s", t0.elapsed().as_secs_f64());
    let (_, m) = ctx.env.events.take_sorted();
    let wns_series: Vec<(u32, f64)> = m
        .iter()
        .filter(|m| m.name == "place.timing.wns")
        .map(|m| (m.iter.unwrap_or(0), m.value))
        .collect();
    run(reg, "place.legalize", ctx, json!({"scope": "all"})).unwrap();
    run(reg, "place.detailed", ctx, json!({})).unwrap();
    let (_, m) = ctx.env.events.take_sorted();
    let hpwl = m
        .iter()
        .rfind(|m| m.name == "place.hpwl.dbu")
        .map(|m| m.value)
        .unwrap();
    let snap = ctx.db.snapshot();
    let timing = TimingKnobs {
        wire: "steiner".into(),
        ..TimingKnobs::from_values(&ctx.env.knobs).unwrap()
    };
    let (mut t, _) = Timer::new(
        &snap,
        &timing,
        &WireKnobs::from_values(&ctx.env.knobs).unwrap(),
        &Job::new(None),
    )
    .unwrap();
    t.update_full(&Job::new(None)).unwrap();
    let (wns, tns) = t.wns_tns(Scenario(0), El::Late).unwrap();
    (
        wns.unwrap(),
        tns,
        hpwl,
        wns_series,
        g["iters"].as_u64().unwrap(),
    )
}

/// The measurement of the design page: knob off and on, after global placement,
/// legalisation and detailed placement, on the generated design. Prints a table.
///
/// `SC_TD_DELAY_CALC` sets `timing.delay_calc` for the weights and the final slacks, and
/// `SC_GP_KNOBS` (`knob=value` pairs, `,` between them) sets `place.global` knobs in every run.
/// With `SC_TD_NETLIST` and `SC_TD_SDC` set, the design is that netlist and constraint file
/// (`SC_TD_CELLS` and `SC_TD_PERIOD` are then ignored); the seconds of `place.global` are printed.
///
/// `SC_TD_CELLS` (default 20000), `SC_TD_PERIOD` in ps (default 10000) and `SC_TD_CONFIGS`, a
/// comma list of `start_iter:start_overflow:interval:weight_max:alpha` (default
/// `1:0.5:15:3:0.5`, the defaults of the knobs). The first update and the number of updates
/// are printed.
#[test]
#[ignore = "measurement; needs SC_SKY130_HD (nix develop)"]
fn measure_timing_driven() {
    let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_owned());
    let cells: usize = env("SC_TD_CELLS", "20000").parse().unwrap();
    let period: u32 = env("SC_TD_PERIOD", "10000").parse().unwrap();
    let configs = env("SC_TD_CONFIGS", "1:0.5:15:3:0.5");
    let ms = Measure::from_env();
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    println!(
        "design: {} (cells and period apply to the generated one: {cells}, {period} ps)",
        std::env::var("SC_TD_NETLIST").unwrap_or_else(|_| "generated".into())
    );
    let mut off = session(&reg, dir.path(), cells, period, &ms);
    let (w0, t0, h0, _, i0) = flow_result(&reg, &mut off);
    println!("off: WNS {w0:.2} ps  TNS {t0:.1} ps  HPWL {h0:.0}  iters {i0}");
    for c in configs.split(',') {
        let f: Vec<&str> = c.split(':').collect();
        let mut on = session(&reg, dir.path(), cells, period, &ms);
        timing_on(
            &mut on,
            f[0].parse().unwrap(),
            f[1].parse().unwrap(),
            f[2].parse().unwrap(),
        );
        set(
            &mut on,
            "place.timing.weight_max",
            KnobValue::Float(f[3].parse().unwrap()),
        );
        set(
            &mut on,
            "place.timing.alpha",
            KnobValue::Float(f[4].parse().unwrap()),
        );
        let (w1, t1, h1, s, i1) = flow_result(&reg, &mut on);
        println!(
            "on {c}: WNS {w1:.2} ps  TNS {t1:.1} ps  HPWL {h1:.0}  iters {i1}  ({} updates from {:?}; dWNS {:+.1}%  dTNS {:+.1}%  dHPWL {:+.2}%)",
            s.len(),
            s.first().map(|u| u.0),
            100.0 * (w1 - w0) / w0.abs(),
            100.0 * (t1 - t0) / t0.abs(),
            100.0 * (h1 - h0) / h0
        );
    }
}

/// The convergence measurement of the design page `global-placement`: `place.global` (no
/// timing weights), `place.legalize` and `place.detailed` on the design of `session` once per
/// configuration of `SC_GP_CONFIGS` (`;` between configurations, `,` between `knob=value`
/// pairs of `place.global` number knobs, each checked against the registry; an empty
/// configuration is the defaults), on top of `SC_GP_KNOBS` (the same form, every run). The
/// design is that of `SC_TD_CELLS` and `SC_TD_PERIOD`, or `SC_TD_NETLIST` and `SC_TD_SDC`
/// (see `measure_timing_driven`). Prints the
/// iterations, the final overflow, whether `PLC0401` was raised, the HPWL after each step, and
/// the overflow, penalty factor and HPWL every `SC_GP_EVERY` (100) iterations. Run it with
/// `nix develop -c cargo nextest run -p sc-app --run-ignored only measure_convergence --no-capture`.
#[test]
#[ignore = "measurement; needs SC_SKY130_HD"]
fn measure_convergence() {
    let env = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_owned());
    let cells: usize = env("SC_TD_CELLS", "20000").parse().unwrap();
    let period: u32 = env("SC_TD_PERIOD", "10000").parse().unwrap();
    let every: u32 = env("SC_GP_EVERY", "100").parse().unwrap();
    let ms = Measure::from_env();
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    for c in env("SC_GP_CONFIGS", "").split(';') {
        let mut ctx = session(&reg, dir.path(), cells, period, &ms);
        set_global(&reg, &mut ctx, c);
        #[allow(
            clippy::disallowed_methods,
            reason = "the measurement prints the seconds of the solver; nothing reads them back"
        )]
        let t0 = std::time::Instant::now();
        let g = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
        let secs = t0.elapsed().as_secs_f64();
        let (d, m) = ctx.env.events.take_sorted();
        let limit = d.iter().any(|(_, _, d)| d.code().as_str() == "PLC0401");
        let at = |name: &str, it: u32| {
            m.iter()
                .find(|m| m.name == name && m.iter == Some(it))
                .map_or(f64::NAN, |m| m.value)
        };
        let iters = g["iters"].as_u64().unwrap();
        let last = u32::try_from(iters).unwrap();
        let mut trace = String::new();
        for it in (1..=last).filter(|i| i % every == 0 || *i == last) {
            write!(
                trace,
                "\n    it {it}: overflow {:.4} lambda {:.4e} hpwl {:.4e}",
                at("place.global.overflow", it),
                at("place.global.lambda", it),
                at("place.global.hpwl", it)
            )
            .unwrap();
        }
        let hp = |m: &[sc_api::event::Metric]| {
            m.iter()
                .rfind(|m| m.name == "place.hpwl.dbu")
                .map_or(f64::NAN, |m| m.value)
        };
        run(&reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
        let (_, ml) = ctx.env.events.take_sorted();
        run(&reg, "place.detailed", &mut ctx, json!({})).unwrap();
        let (_, md) = ctx.env.events.take_sorted();
        println!(
            "config [{c}]: iters {iters}  overflow {:.4}  PLC0401 {limit}  HPWL GP {:.0} LG {:.0} DP {:.0}  global {secs:.1} s{trace}",
            g["overflow"].as_f64().unwrap(),
            g["hpwl_dbu"].as_f64().unwrap(),
            hp(&ml),
            hp(&md),
        );
    }
}
