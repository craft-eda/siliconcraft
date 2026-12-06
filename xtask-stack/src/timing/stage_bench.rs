//! `cargo xtask bench timing-correlate --stages`: the stage bench.
//!
//! Generated stage nets (`sc_testdata::stage_nets`: one driver, its wire and 1 to 64 sinks, in
//! sky130, 288 nets of a fixed seed) are placed as a DEF and timed by each side:
//!
//! - the judge: `OpenROAD` on the DEF with the platform RC and `estimate_parasitics -placement`
//!   (the front judge's timer), and `OpenROAD` on the same DEF with our SPEF (`io.write_spef`),
//!   so the delay calculation and the wire trees are split;
//! - the timer of `siliconcraft` on the same DEF (`correlate`, the Steiner wire, the effective
//!   capacitance), and each caller's view of the same stage: `StageCalc` (the stage of the
//!   repair and `rebuffer`) and the one-stage tree of `sc_buffer::tree::evaluate`.
//!
//! Per net, edge and term (the driver delay and slew, the wire delay and slew at each sink,
//! the slew at the driver input, the delay from the driver input to the most critical sink),
//! the values of the sides are paired in columns and summarised as the median, the 95th
//! percentile and the worst absolute error and the relative error. The numbers that are gated
//! are kept as limits in `bench/reference/timing.toml` (`[stages]`), each with the value of the
//! measured run; `--record` writes the summary to `bench/results/timing-stages/`.
//!
//! The values of a pin come from the pin properties of the tools (`arrival_max_*`,
//! `slew_max_*`): a driver delay is the arrival at its output minus the arrival at its input,
//! a wire delay the arrival at the sink minus that at the driver output.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use sc_core::geom::Point;
use sc_db::{Db, LibSet};
use sc_kernel::Job;
use sc_testdata::stage_nets::{self, DriverKind, StageNet};
use sc_timing::stage::{StageDetail, StageWire};
use sc_timing::{El, Scenario, Timer, TimingKnobs, WireKnobs};
use serde::{Deserialize, Serialize};

use super::stats::quantile;

/// The suite folder of the records under `bench/results/`.
pub(crate) const SUITE: &str = "timing-stages";
/// The version of the record layout.
pub(crate) const SCHEMA_VERSION: u32 = 1;
/// The target of the records (and the folder of the target under the suite).
pub(crate) const TARGET: &str = "timing-stages-sky130";
const LIMITS: &str = "bench/reference/timing.toml";
const WORK_DIR: &str = "out/timing/stages";

/// The delay calculator that the judge pins (`set_delay_calculator`): the one `OpenSTA` of the
/// pinned build uses when none is set, checked on every run (`judge_default_is_the_pin`).
pub(crate) const JUDGE_CALCULATOR: &str = "dmp_ceff_elmore";

/// The values of the pins of the nets: per pin name, the late arrival and slew by edge in ps.
type Pins = BTreeMap<String, ([f64; 2], [f64; 2])>;

/// What a stage gives per edge `[rise, fall]`, in ps.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Terms {
    /// The slew at the input of the driver.
    pub in_slew: [f64; 2],
    /// The delay of the driver.
    pub delay: [f64; 2],
    /// The slew at the driver output.
    pub slew: [f64; 2],
    /// The wire delay at each sink.
    pub wire: Vec<[f64; 2]>,
    /// The slew at each sink.
    pub sink_slew: Vec<[f64; 2]>,
    /// The delay from the driver to the most critical sink: the largest driver delay plus wire
    /// delay over the sinks and edges.
    pub path: f64,
}

/// The names of the pins that a net reads: the driver input, the driver output, the sinks.
fn pin_names(n: &StageNet) -> Vec<String> {
    let mut v = vec![in_name(n), out_name(n)];
    for (j, s) in n.sinks.iter().enumerate() {
        v.push(format!("{}/{}", n.sink_name(j), s.pin));
    }
    v
}

fn is_port(n: &StageNet) -> bool {
    matches!(n.kind, DriverKind::Port | DriverKind::PortCell)
}

fn in_name(n: &StageNet) -> String {
    if is_port(n) {
        n.in_port()
    } else {
        format!("{}/{}", n.driver_name(), n.in_pin)
    }
}

fn out_name(n: &StageNet) -> String {
    if is_port(n) {
        n.in_port()
    } else {
        format!("{}/{}", n.driver_name(), n.out_pin)
    }
}

/// The terms of net `n` from the values of its pins.
fn terms_of(n: &StageNet, pins: &Pins) -> Terms {
    let get = |name: &str| {
        pins.get(name)
            .copied()
            .unwrap_or(([f64::NAN; 2], [f64::NAN; 2]))
    };
    let (a_in, s_in) = get(&in_name(n));
    let (a_out, s_out) = get(&out_name(n));
    let delay = match n.kind {
        DriverKind::Port | DriverKind::PortCell | DriverKind::Flop => a_out,
        DriverKind::Buf => [a_out[0] - a_in[0], a_out[1] - a_in[1]],
        // Inverting: the output rise follows the input fall.
        DriverKind::Inv | DriverKind::Nand2 => [a_out[0] - a_in[1], a_out[1] - a_in[0]],
    };
    let mut wire = Vec::new();
    let mut sink_slew = Vec::new();
    for (j, s) in n.sinks.iter().enumerate() {
        let (a, sl) = get(&format!("{}/{}", n.sink_name(j), s.pin));
        wire.push([a[0] - a_out[0], a[1] - a_out[1]]);
        sink_slew.push(sl);
    }
    let (delay, wire) = port_fold(n, delay, wire);
    Terms {
        in_slew: s_in,
        delay,
        slew: s_out,
        path: path_of(delay, &wire),
        wire,
        sink_slew,
    }
}

/// A port with a driving cell: `OpenSTA` puts the incremental delay of the cell into the arc to
/// the sinks and has arrival 0 at the port, where the timer has it at the port. Both sides are
/// given as `OpenSTA` has them: the delay of the driver folded into each wire delay.
fn port_fold(n: &StageNet, delay: [f64; 2], wire: Vec<[f64; 2]>) -> ([f64; 2], Vec<[f64; 2]>) {
    if !is_port(n) {
        return (delay, wire);
    }
    (
        [0.0; 2],
        wire.into_iter()
            .map(|w| [w[0] + delay[0], w[1] + delay[1]])
            .collect(),
    )
}

/// The largest driver delay plus wire delay over the sinks and edges.
fn path_of(delay: [f64; 2], wire: &[[f64; 2]]) -> f64 {
    wire.iter()
        .flat_map(|w| [delay[0] + w[0], delay[1] + w[1]])
        .fold(f64::NAN, f64::max)
}

/// The terms of a stage detail of a caller.
fn detail_terms(n: &StageNet, d: &StageDetail, in_slew: [f64; 2]) -> Terms {
    let wire: Vec<[f64; 2]> = (0..d.sink[0].len())
        .map(|k| [d.sink[0][k].delay_ps, d.sink[1][k].delay_ps])
        .collect();
    let (delay, wire) = port_fold(n, d.delay_ps, wire);
    Terms {
        in_slew,
        delay,
        slew: d.out_slew_ps,
        sink_slew: (0..d.sink[0].len())
            .map(|k| [d.sink[0][k].slew_ps, d.sink[1][k].slew_ps])
            .collect(),
        path: path_of(delay, &wire),
        wire,
    }
}

// ----------------------------------------------------------------------------------------
// Our side

/// The design of the generated nets: the DEF builds the netlist and the placement, the SDC the
/// constraints.
fn build_db(libs: &LibSet, def: &str, sdc: &str) -> Result<Db> {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone())
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let parsed = sc_def::read(def.as_bytes(), "stage.def").map_err(|d| {
        anyhow::anyhow!(
            "the DEF does not read: {}",
            d.iter()
                .take(3)
                .map(|d| d.message.clone())
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    sc_io::def::load(&parsed.0, sc_io::def::LoadOptions::default(), &mut t).map_err(|d| {
        anyhow::anyhow!(
            "the DEF does not load: {}",
            d.iter()
                .take(3)
                .map(|d| d.message.clone())
                .collect::<Vec<_>>()
                .join("; ")
        )
    })?;
    let cons = sc_io::sdc::read(sdc.as_bytes(), "stage.sdc")
        .map_err(|d| anyhow::anyhow!("the SDC does not read: {d:?}"))?
        .0;
    t.add_constraints("stage.sdc", "default", cons)
        .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    let _ = t.commit("stage nets");
    Ok(db)
}

/// The timer of the corpus flow on `db`; `lumped` takes the lumped net model.
fn timer_of(db: &Db, wire: &crate::place_eval::WireRc, lumped: bool) -> Result<Timer> {
    let mut k = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "steiner".to_owned(),
        ..TimingKnobs::default()
    };
    if lumped {
        "lumped".clone_into(&mut k.net_model);
    }
    let w = WireKnobs {
        signal_r_kohm_per_um: wire.signal.resistance_kohm_per_um,
        signal_c_ff_per_um: wire.signal.capacitance_ff_per_um,
        clock_r_kohm_per_um: wire.clock.resistance_kohm_per_um,
        clock_c_ff_per_um: wire.clock.capacitance_ff_per_um,
        ..WireKnobs::default()
    };
    let (mut t, ()) = super::bench::timer_of(db, &k, &w, &Job::new(None))
        .map_err(|d| anyhow::anyhow!("timer: {}", d.message))
        .map(|(t, _)| (t, ()))?;
    t.update(&Job::new(None))
        .map_err(|d| anyhow::anyhow!("timer update: {}", d.message))?;
    Ok(t)
}

/// The values of the pins of `n` in the timer.
fn timer_pins(t: &mut Timer, n: &StageNet) -> Result<Pins> {
    let late = El::Late.idx();
    let mut out = Pins::new();
    for name in pin_names(n) {
        let v = t
            .vertex(&name)
            .with_context(|| format!("the timer has no pin {name}"))?;
        let tags = t
            .arrival(v, Scenario(0))
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        let arr = match tags.as_slice() {
            [one] => one.1[late],
            [] => [f64::NAN; 2],
            // The clock pin of a flop has a tag per clock edge; no term reads its arrival.
            _ if n.kind == DriverKind::Flop && name == in_name(n) => [f64::NAN; 2],
            _ => bail!("{name} has {} arrival tags", tags.len()),
        };
        let slew = t
            .slew(v, Scenario(0))
            .map_err(|d| anyhow::anyhow!("{}", d.message))?[late];
        out.insert(name, (arr, slew));
    }
    Ok(out)
}

/// The stage of net `n` as the buffering and the repair steps ask for it, through the timer's
/// stage model: the detail of `StageCalc::driver_stage_detail` or of `port_stage_detail`, and
/// the evaluation of the one-stage tree.
fn caller_terms(t: &mut Timer, db: &Db, n: &StageNet, in_slew: [f64; 2]) -> Result<(Terms, f64)> {
    let sc = Scenario(0);
    let snap = db.snapshot();
    let placement = sc_db::DesignPlacement::of(db.id(), &snap);
    let out = t.vertex(&out_name(n)).context("no driver pin")?;
    let flat = t.vertex_net(out).context("the driver pin has no net")?;
    let guard = t
        .drc_ready(sc)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let ready = guard.ready();
    let st = ready.net_stage(flat, &placement).context("no stage")?;
    let inputs = ready.driver_inputs();
    let at = st.at.unwrap_or(Point { x: 0, y: 0 });
    let d = |e: sc_api::diag::Diagnostic| anyhow::anyhow!("{}", e.message);
    let detail = if let Some((pin, cell, out_pin)) = st.driver {
        let calc = guard
            .stage_calc(sc, StageWire::Signal)
            .map_err(d)?
            .with_inputs(&inputs);
        let v = guard.pin_vertex(pin).context("no driver vertex")?;
        calc.driver_stage_detail(cell, out_pin, v.0, at, &st.sinks)
            .map_err(d)?
    } else {
        let port = guard.net_driver_port(flat).context("no driver port")?;
        guard
            .port_stage_detail(sc, port, at, &st.sinks, false)
            .map_err(d)?
            .context("no stage for the port")?
    };
    // The tree of one stage with every leaf required at 0: its critical delay is the driver
    // delay plus the worst wire delay, each the worse edge.
    let model = guard
        .placed_stage(sc, StageWire::Signal, &inputs)
        .map_err(d)?;
    let (cell, out_pin, driver, port) = match st.driver {
        Some((pin, cell, out_pin)) => (
            cell,
            out_pin,
            guard.pin_vertex(pin).context("no driver vertex")?.0,
            None,
        ),
        None => (
            sc_core::id::LibCellId::new(0),
            0,
            sc_buffer::NO_DRIVER,
            Some(guard.net_driver_port(flat).context("no driver port")?.raw()),
        ),
    };
    let tree = sc_buffer::tree::StageTree {
        root: sc_buffer::tree::RootStage {
            cell,
            out_pin,
            driver,
            port,
            at,
            sinks: st
                .sinks
                .iter()
                .map(|s| sc_buffer::tree::TreeSink {
                    at: s.at,
                    cap_ff: s.cap_ff,
                    load: sc_buffer::tree::Load::Leaf { q_ps: 0.0 },
                })
                .collect(),
        },
        bufs: Vec::new(),
    };
    let ev = sc_buffer::tree::evaluate(&model, &tree).map_err(d)?;
    Ok((detail_terms(n, &detail, in_slew), ev.d_drv_ps + ev.crit_ps))
}

/// Everything our side has for one net.
#[derive(Clone, Debug)]
struct Ours {
    timer: Terms,
    caller: Terms,
    /// The driver delay plus the critical delay of the one-stage tree (`TreeEval::d_drv_ps` and `crit_ps` of `sc_buffer::tree::evaluate`; the second leaves the driver out).
    tree_path: f64,
}

fn our_side(
    libs: &LibSet,
    nets: &[StageNet],
    def: &str,
    sdc: &str,
    wire: &crate::place_eval::WireRc,
) -> Result<Vec<Ours>> {
    let db = build_db(libs, def, sdc)?;
    let mut t = timer_of(&db, wire, false)?;
    let mut out = Vec::with_capacity(nets.len());
    for n in nets {
        let pins = timer_pins(&mut t, n)?;
        let timer = terms_of(n, &pins);
        let (caller, tree_path) = caller_terms(&mut t, &db, n, timer.in_slew)?;
        out.push(Ours {
            timer,
            caller,
            tree_path,
        });
    }
    Ok(out)
}

// ----------------------------------------------------------------------------------------
// The judge

/// The sky130 library set of the platform LEF files and the Liberty file of the kit, as the
/// judge reads them.
fn libset(hd: &Path, tech: &Path, cells: &Path) -> Result<LibSet> {
    use sc_libbuild::{LibInputs, SourceFile, build};
    let file = |p: &Path| -> Result<SourceFile> {
        Ok(SourceFile {
            bytes: std::fs::read(p).with_context(|| format!("cannot read {}", p.display()))?,
            path: p.display().to_string(),
        })
    };
    let inputs = LibInputs {
        liberty: file(&hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"))?,
        tech_lef: file(tech)?,
        cell_lefs: vec![file(cells)?],
    };
    let built = build(&inputs, "stage-bench").map_err(|d| {
        anyhow::anyhow!(
            "lib build: {}",
            d.first().map_or("", |x| x.message.as_str())
        )
    })?;
    let lib = sc_db::LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: std::sync::Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).map_err(|e| anyhow::anyhow!("library set: {e:?}"))
}

/// The tools of the run.
struct Tools {
    openroad: PathBuf,
    hd: PathBuf,
    tech_lef: PathBuf,
    cells_lef: PathBuf,
    set_rc: PathBuf,
    root: PathBuf,
}

/// The script of the judge: the files, the constraints, the parasitics (`spef`: the file of
/// ours, else the placement estimate), the pinned calculator and the pin values of `names`.
fn judge_script(
    t: &Tools,
    def: &Path,
    sdc: &Path,
    spef: Option<&Path>,
    calc: Option<&str>,
    names: &[(String, bool)],
    out: &Path,
) -> String {
    let mut s = String::new();
    let _ = writeln!(s, "read_lef {}", t.tech_lef.display());
    let _ = writeln!(s, "read_lef {}", t.cells_lef.display());
    let _ = writeln!(
        s,
        "read_liberty {}",
        t.hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib").display()
    );
    let _ = writeln!(s, "read_def {}", def.display());
    let _ = writeln!(s, "read_sdc {}", sdc.display());
    let _ = writeln!(s, "source {}", t.set_rc.display());
    s.push_str("set sta_recovery_removal_checks_enabled 0\n");
    if let Some(c) = calc {
        let _ = writeln!(s, "set_delay_calculator {c}");
    }
    match spef {
        Some(p) => {
            let _ = writeln!(s, "read_spef {}", p.display());
        }
        None => s.push_str("estimate_parasitics -placement\n"),
    }
    let _ = writeln!(s, "set f [open {} w]", out.display());
    s.push_str(
        "proc sc_dump {f name port} {\n  \
         if {$port} { set o [get_ports $name] } else { set o [get_pins $name] }\n  \
         puts $f \"$name [get_property $o arrival_max_rise] [get_property $o arrival_max_fall] [get_property $o slew_max_rise] [get_property $o slew_max_fall]\"\n}\n",
    );
    s.push_str("set sta_report_default_digits 6\n");
    for (n, port) in names {
        if *port {
            // A port object has no arrival property: its slew is the line of `report_slews`.
            let _ = writeln!(s, "puts \"SCPORT {n}\"\nsta::report_slews [get_ports {n}]");
        } else {
            let _ = writeln!(s, "sc_dump $f {n} 0");
        }
    }
    s.push_str("close $f\n");
    s
}

/// Runs the judge and returns the values of the pins in ps.
fn judge(
    t: &Tools,
    work: &Path,
    tag: &str,
    nets: &[StageNet],
    spef: Option<&Path>,
    calc: Option<&str>,
) -> Result<Pins> {
    let mut names: Vec<(String, bool)> = Vec::new();
    for n in nets {
        for (i, name) in pin_names(n).into_iter().enumerate() {
            // The input and the output of a port net are the port; `i` 0 and 1 name the same.
            if is_port(n) && i == 1 {
                continue;
            }
            names.push((name, is_port(n) && i < 2));
        }
    }
    let dump = work.join(format!("{tag}.pins"));
    let script = work.join(format!("{tag}.tcl"));
    std::fs::write(
        &script,
        judge_script(
            t,
            &work.join("stage.def"),
            &work.join("stage.sdc"),
            spef,
            calc,
            &names,
            &dump,
        ),
    )?;
    let out = Command::new(&t.openroad)
        .args(["-no_init", "-no_splash", "-exit"])
        .arg(&script)
        .current_dir(work)
        .output()
        .with_context(|| format!("cannot run {}", t.openroad.display()))?;
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(work.join(format!("{tag}.log")), &log)?;
    if !out.status.success() {
        bail!(
            "OpenROAD {tag} failed ({}):\n{}",
            out.status,
            log.lines().rev().take(15).collect::<Vec<_>>().join("\n")
        );
    }
    let text = std::fs::read_to_string(&dump).context("the judge wrote no pin file")?;
    let unit_ps = 1.0e3; // the properties are in the time unit of the library, ns
    let mut pins = Pins::new();
    // The ports: the arrival is the input delay, 0; the slew the larger of the late values of
    // the line `name ^ min:max v min:max` after the tag.
    let mut lines = log.lines();
    while let Some(l) = lines.next() {
        let Some(name) = l.strip_prefix("SCPORT ") else {
            continue;
        };
        let row = lines
            .next()
            .with_context(|| format!("no slew line for port {name}"))?;
        let w: Vec<&str> = row.split_whitespace().collect();
        let late = |x: &str| -> Result<f64> {
            x.rsplit(':')
                .next()
                .and_then(|v| v.parse::<f64>().ok())
                .map(|v| v * unit_ps)
                .with_context(|| format!("bad slew `{x}` of port {name}"))
        };
        let [_, "^", r, "v", f] = w.as_slice() else {
            bail!("bad slew line `{row}` of port {name}");
        };
        pins.insert(name.to_owned(), ([0.0; 2], [late(r)?, late(f)?]));
    }
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let [name, ar, af, sr, sf] = w.as_slice() else {
            bail!("bad judge line `{l}`");
        };
        let v = |x: &str| -> f64 { x.parse::<f64>().map_or(f64::NAN, |v| v * unit_ps) };
        pins.insert((*name).to_owned(), ([v(ar), v(af)], [v(sr), v(sf)]));
    }
    Ok(pins)
}

/// Writes our SPEF of the DEF: the flow of `io.read_def`, `io.read_sdc` and `io.write_spef`
/// runs in this process (the registry of `sc-app`), so the wires are those the timer uses.
fn our_spef(t: &Tools, work: &Path, wire: &crate::place_eval::WireRc) -> Result<PathBuf> {
    use crate::corpus::step_text;
    use sc_app::Registry;
    use sc_app::flow::Flow;
    use sc_app::prepare::{RunOptions, prepare};
    use sc_app::session::Session;
    use sc_cmd_base::BuildId;
    use serde_json::json;
    let sclib = work.join("sky130_fd_sc_hd.sclib");
    sc_libbuild::build_files(
        &t.hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        &t.tech_lef,
        std::slice::from_ref(&t.cells_lef),
        &sclib,
        &sc_libbuild::FitKnobs::default(),
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|d| {
        anyhow::anyhow!(
            "lib build: {}",
            d.first().map_or("", |x| x.message.as_str())
        )
    })?;
    let knobs = crate::place_eval::step_knobs(wire)?;
    let mut flow = String::new();
    flow += &step_text(
        "load",
        "lib.load",
        &json!({"corner": "tt", "sclib": [sclib.to_string_lossy()]}),
    )?;
    flow += "\n";
    flow += &step_text(
        "def",
        "io.read_placed_def",
        &json!({"def": work.join("stage.def").to_string_lossy()}),
    )?;
    flow += "\n";
    flow += &step_text(
        "constraints",
        "io.read_sdc",
        &json!({"files": [work.join("stage.sdc").to_string_lossy()]}),
    )?;
    flow += "\n";
    let spef = work.join("stage.spef");
    flow += &step_text(
        "spef",
        "io.write_spef",
        &json!({"path": spef.to_string_lossy()}),
    )?;
    flow += &knobs;
    std::fs::write(work.join("spef.toml"), &flow)?;
    let build = BuildId::from_parts(env!("CARGO_PKG_VERSION"), None, false);
    let reg = std::sync::Arc::new(
        Registry::standard(&build).map_err(|d| anyhow::anyhow!("registry: {}", d.message))?,
    );
    let workers =
        sc_worker::Workers::from_env().map_err(|d| anyhow::anyhow!("workers: {}", d.message))?;
    let parsed = Flow::parse(&flow, "spef.toml", &reg)
        .map_err(|d| anyhow::anyhow!("flow: {}", d.message))?;
    let opts = RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build: build.clone(),
        workers: workers.clone(),
    };
    let prepared =
        prepare(&reg, &parsed, &opts).map_err(|d| anyhow::anyhow!("prepare: {}", d.message))?;
    let mut session = Session::new(std::sync::Arc::clone(&reg), build, &workers)
        .map_err(|d| anyhow::anyhow!("session: {}", d.message))?;
    let mut sinks: Vec<Box<dyn sc_app::sink::Sink>> = Vec::new();
    let report = session
        .run_prepared(&parsed, &prepared, &opts, None, &mut sinks)
        .map_err(|d| anyhow::anyhow!("run: {}", d.message))?;
    if !report.ok {
        bail!("the SPEF flow failed");
    }
    Ok(spef)
}

// ----------------------------------------------------------------------------------------
// Columns

/// One term of a column: its name and how the two sides give it.
const TERMS: [&str; 6] = ["delay", "slew", "wire", "sink_slew", "in_slew", "path"];

/// The pairs (value, reference) of `term` over the nets, edges and sinks.
pub(super) fn pairs(term: &str, a: &Terms, b: &Terms) -> Vec<(f64, f64)> {
    let two = |x: [f64; 2], y: [f64; 2]| vec![(x[0], y[0]), (x[1], y[1])];
    let many = |x: &[[f64; 2]], y: &[[f64; 2]]| -> Vec<(f64, f64)> {
        x.iter().zip(y).flat_map(|(p, q)| two(*p, *q)).collect()
    };
    match term {
        "delay" => two(a.delay, b.delay),
        "slew" => two(a.slew, b.slew),
        "in_slew" => two(a.in_slew, b.in_slew),
        "wire" => many(&a.wire, &b.wire),
        "sink_slew" => many(&a.sink_slew, &b.sink_slew),
        _ => vec![(a.path, b.path)],
    }
}

/// The summary of one term of one column.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct Stat {
    /// The number of pairs.
    pub n: usize,
    /// The median absolute error in ps.
    pub median_abs_ps: f64,
    /// The 95th percentile of the absolute error in ps.
    pub p95_abs_ps: f64,
    /// The worst absolute error in ps.
    pub worst_abs_ps: f64,
    /// The median relative error (of the pairs whose reference is at least 1 ps).
    pub median_rel: f64,
    /// The 95th percentile of the relative error.
    pub p95_rel: f64,
    /// The worst relative error.
    pub worst_rel: f64,
}

pub(super) fn stat(p: &[(f64, f64)]) -> Stat {
    let ok: Vec<(f64, f64)> = p
        .iter()
        .copied()
        .filter(|(a, b)| a.is_finite() && b.is_finite())
        .collect();
    let abs: Vec<f64> = ok.iter().map(|(a, b)| (a - b).abs()).collect();
    let rel: Vec<f64> = ok
        .iter()
        .filter(|(_, b)| b.abs() >= 1.0)
        .map(|(a, b)| ((a - b) / b).abs())
        .collect();
    let q = |v: &[f64], x: f64| quantile(v, x).unwrap_or(0.0);
    Stat {
        n: ok.len(),
        median_abs_ps: q(&abs, 0.5),
        p95_abs_ps: q(&abs, 0.95),
        worst_abs_ps: abs.iter().copied().fold(0.0, f64::max),
        median_rel: q(&rel, 0.5),
        p95_rel: q(&rel, 0.95),
        worst_rel: rel.iter().copied().fold(0.0, f64::max),
    }
}

/// The columns: the name and the terms that it has.
const COLUMNS: [(&str, &str, &[&str]); 5] = [
    (
        "caller_vs_timer",
        "StageCalc (driver_stage_detail, port_stage_detail) against the timer",
        &["delay", "slew", "wire", "sink_slew", "path"],
    ),
    (
        "tree_vs_timer",
        "tree::evaluate of the one-stage tree against the timer",
        &["path"],
    ),
    (
        "timer_vs_sta_on_our_spef",
        "the timer against OpenSTA on our SPEF: the delay calculation",
        &TERMS,
    ),
    (
        "sta_on_our_spef_vs_sta_on_openroad",
        "OpenSTA on our SPEF against OpenSTA on the trees of OpenROAD: the trees",
        &TERMS,
    ),
    ("timer_vs_judge", "the timer against the judge", &TERMS),
];

/// The values of the four sides of every net.
struct Sides {
    ours: Vec<Ours>,
    spef: Vec<Terms>,
    judge: Vec<Terms>,
}

fn column_pairs(col: &str, term: &str, s: &Sides, k: usize) -> Vec<(f64, f64)> {
    let o = &s.ours[k];
    match col {
        "caller_vs_timer" => pairs(term, &o.caller, &o.timer),
        "tree_vs_timer" => vec![(o.tree_path, o.timer.path)],
        "timer_vs_sta_on_our_spef" => pairs(term, &o.timer, &s.spef[k]),
        "sta_on_our_spef_vs_sta_on_openroad" => pairs(term, &s.spef[k], &s.judge[k]),
        _ => pairs(term, &o.timer, &s.judge[k]),
    }
}

/// The summary of every column and term: `column -> term -> Stat`.
fn summary(s: &Sides) -> BTreeMap<String, BTreeMap<String, Stat>> {
    let mut out = BTreeMap::new();
    for (col, _, terms) in COLUMNS {
        let mut m = BTreeMap::new();
        for term in terms {
            let all: Vec<(f64, f64)> = (0..s.ours.len())
                .flat_map(|k| column_pairs(col, term, s, k))
                .collect();
            m.insert((*term).to_owned(), stat(&all));
        }
        out.insert(col.to_owned(), m);
    }
    out
}

/// The driver-slew error of the timer against the judge per driver class (the cell, or `port`).
fn slew_by_class(nets: &[StageNet], s: &Sides) -> BTreeMap<String, Stat> {
    let mut by: BTreeMap<String, Vec<(f64, f64)>> = BTreeMap::new();
    for (k, n) in nets.iter().enumerate() {
        let class = if n.cell.is_empty() {
            "port".to_owned()
        } else {
            format!(
                "{}{}",
                n.kind.name(),
                n.cell.rsplit_once("__").map_or("", |x| x.1)
            )
        };
        by.entry(class)
            .or_default()
            .extend(pairs("slew", &s.ours[k].timer, &s.judge[k]));
    }
    by.into_iter().map(|(k, v)| (k, stat(&v))).collect()
}

/// The cost of one stage evaluation by the number of sinks, in us per net.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct Cost {
    /// The sink counts of the bucket, `lo..=hi`.
    pub sinks: (usize, usize),
    /// The number of nets.
    pub nets: usize,
    /// `StageCalc::driver_stage_detail` or `port_stage_detail` (the caller's rule).
    pub stage_calc_us: f64,
    /// The timer's own rule on the net (`ceff` net model): the update of the timer over the
    /// nets of the bucket, per net.
    pub timer_ceff_us: f64,
    /// The same with the lumped net model.
    pub timer_lumped_us: f64,
}

#[allow(
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    reason = "the bench times its own evaluations; net counts are small"
)]
fn costs(libs: &LibSet, nets: &[StageNet], wire: &crate::place_eval::WireRc) -> Result<Vec<Cost>> {
    let buckets = [(1, 3), (4, 12), (13, 32), (33, 64)];
    let mut out = Vec::new();
    for (lo, hi) in buckets {
        let sel: Vec<StageNet> = nets
            .iter()
            .filter(|n| (lo..=hi).contains(&n.sinks.len()))
            .cloned()
            .collect();
        let def = stage_nets::def(&sel);
        let sdc = stage_nets::sdc(&sel);
        let db = build_db(libs, &def, &sdc)?;
        let best = |lumped: bool| -> Result<f64> {
            let mut b = f64::MAX;
            for _ in 0..3 {
                let t0 = Instant::now();
                let _t = timer_of(&db, wire, lumped)?;
                b = b.min(t0.elapsed().as_secs_f64());
            }
            Ok(b)
        };
        let ceff = best(false)?;
        let lumped = best(true)?;
        let mut t = timer_of(&db, wire, false)?;
        let t0 = Instant::now();
        let reps = 5;
        for _ in 0..reps {
            for n in &sel {
                caller_terms(&mut t, &db, n, [0.0; 2])?;
            }
        }
        let calc = t0.elapsed().as_secs_f64() / f64::from(reps);
        let per = |x: f64| x * 1e6 / sel.len() as f64;
        out.push(Cost {
            sinks: (lo, hi),
            nets: sel.len(),
            stage_calc_us: per(calc),
            timer_ceff_us: per(ceff),
            timer_lumped_us: per(lumped),
        });
    }
    Ok(out)
}

// ----------------------------------------------------------------------------------------
// The run

/// The record of a run (`--record`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Record {
    pub schema_version: u32,
    /// `<stamp>-<target>`.
    pub id: String,
    pub target_id: String,
    pub siliconcraft_commit: String,
    pub siliconcraft_dirty: bool,
    pub openroad: String,
    pub judge_calculator: String,
    pub nets: usize,
    pub seed: u64,
    pub columns: BTreeMap<String, BTreeMap<String, Stat>>,
    pub slew_by_class: BTreeMap<String, Stat>,
    pub cost: Vec<Cost>,
}

/// Checks a record file `<stamp>-timing-stages.json` of the suite folder.
///
/// # Errors
/// A file that is not a record, has another schema version or whose name differs from its id.
pub(crate) fn validate(rel: &Path, text: &str) -> Result<Record> {
    let r: Record = serde_json::from_str(text).context("not a timing-stages record")?;
    if r.schema_version != SCHEMA_VERSION {
        bail!(
            "schema version {} is not {SCHEMA_VERSION}",
            r.schema_version
        );
    }
    let name = format!("{}/{}.json", r.target_id, r.id);
    if rel.to_str() != Some(name.as_str()) {
        bail!("the file is {}, its content names {name}", rel.display());
    }
    if !r.id.ends_with(&format!("-{}", r.target_id)) {
        bail!("the id `{}` does not end in -{}", r.id, r.target_id);
    }
    Ok(r)
}

/// The limits of `[stages]` in `bench/reference/timing.toml`: per key
/// `<column>.<term>.<statistic>` the limit and the value of the run that set it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StageLimits {
    limit: BTreeMap<String, Limit>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limit {
    /// The value above which the bench fails.
    max: f64,
    /// The value of the run that set `max`.
    #[allow(dead_code, reason = "read by people, next to the limit")]
    measured: f64,
}

/// The gated numbers of a summary: the median and the 95th percentile of the absolute error of
/// every term of every column, in ps.
fn gated(s: &BTreeMap<String, BTreeMap<String, Stat>>) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    for (c, terms) in s {
        for (t, st) in terms {
            out.insert(format!("{c}.{t}.median_abs_ps"), st.median_abs_ps);
            out.insert(format!("{c}.{t}.p95_abs_ps"), st.p95_abs_ps);
        }
    }
    out
}

/// The keys whose value is above its limit, or that have no limit.
fn check(limits: &StageLimits, got: &BTreeMap<String, f64>) -> Vec<String> {
    let mut bad = Vec::new();
    for (k, v) in got {
        match limits.limit.get(k) {
            Some(l) if *v > l.max => bad.push(format!("{k}: {v:.3} ps is above {}", l.max)),
            Some(_) => {}
            None => bad.push(format!("{k}: no limit in {LIMITS} [stages]")),
        }
    }
    for k in limits.limit.keys() {
        if !got.contains_key(k) {
            bad.push(format!(
                "{k}: a limit of {LIMITS} that the run does not measure"
            ));
        }
    }
    bad
}

fn print_summary(s: &BTreeMap<String, BTreeMap<String, Stat>>) {
    for (col, why, _) in COLUMNS {
        println!("{col}: {why}");
        for (term, st) in &s[col] {
            println!(
                "  {term:<10} n {:>5}  abs ps median {:>8.3} p95 {:>9.3} worst {:>10.3}   rel median {:>6.3} p95 {:>6.3}",
                st.n, st.median_abs_ps, st.p95_abs_ps, st.worst_abs_ps, st.median_rel, st.p95_rel
            );
        }
    }
}

/// What a run does besides measuring.
#[derive(Clone, Debug)]
pub(crate) struct Mode {
    /// Write the record.
    pub record: bool,
    /// Print the limits instead of checking them.
    pub print_limits: bool,
    /// The checkpoints of built clock trees, by name: the clock-tree column alone.
    pub clock_trees: Vec<(String, PathBuf)>,
}

/// Runs the stage bench.
///
/// # Errors
/// A missing tool, a failing tool, a number above its limit.
#[allow(
    clippy::too_many_lines,
    clippy::disallowed_methods,
    reason = "one run of the bench in order; wall times are printed"
)]
pub(crate) fn run(root: &Path, mode: &Mode) -> Result<()> {
    if !mode.clock_trees.is_empty() {
        return clock_trees(root, &mode.clock_trees);
    }
    let (record, set_limits) = (mode.record, mode.print_limits);
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?;
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
    let (tech_lef, cells_lef) = crate::ref_designs::sky130_lefs()?;
    let t = Tools {
        openroad: crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?,
        hd,
        tech_lef: tech_lef.clone(),
        cells_lef: cells_lef.clone(),
        set_rc: orfs.join("flow/platforms/sky130hd/setRC.tcl"),
        root: root.to_path_buf(),
    };
    let wire = crate::place_eval::kit_wire(
        &std::fs::read_to_string(root.join("bench/reference/synth.toml"))?,
        crate::pulp::kit::Kit::Sky130,
    )?;
    let nets = stage_nets::bench_nets();
    let work = root.join(WORK_DIR);
    std::fs::create_dir_all(&work)?;
    let def = stage_nets::def(&nets);
    let sdc = stage_nets::sdc(&nets);
    std::fs::write(work.join("stage.def"), &def)?;
    std::fs::write(work.join("stage.sdc"), &sdc)?;

    let libs = libset(&t.hd, &tech_lef, &cells_lef)?;
    let t0 = Instant::now();
    let ours = our_side(&libs, &nets, &def, &sdc, &wire)?;
    println!(
        "our side: {} nets in {:.1} s",
        nets.len(),
        t0.elapsed().as_secs_f64()
    );

    let t0 = Instant::now();
    let spef = our_spef(&t, &work, &wire)?;
    let on_spef = judge(
        &t,
        &work,
        "judge_spef",
        &nets,
        Some(&spef),
        Some(JUDGE_CALCULATOR),
    )?;
    let on_or = judge(
        &t,
        &work,
        "judge_openroad",
        &nets,
        None,
        Some(JUDGE_CALCULATOR),
    )?;
    let default_calc = judge(&t, &work, "judge_default", &nets, None, None)?;
    println!("judge: {:.1} s", t0.elapsed().as_secs_f64());
    // The pin: the calculator OpenSTA uses when none is set is the pinned one.
    for (k, v) in &on_or {
        let d = default_calc.get(k).context("the default run lacks a pin")?;
        let same = |a: &[f64; 2], b: &[f64; 2]| {
            a.iter()
                .zip(b)
                .all(|(x, y)| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()))
        };
        if !same(&v.0, &d.0) || !same(&v.1, &d.1) {
            bail!(
                "the default delay calculator of OpenSTA differs from `{JUDGE_CALCULATOR}` at {k}; pin the new one (JUDGE_CALCULATOR and the judge script of `pulp/front.rs`)"
            );
        }
    }
    let to_terms = |pins: &Pins| -> Vec<Terms> { nets.iter().map(|n| terms_of(n, pins)).collect() };
    let sides = Sides {
        ours,
        spef: to_terms(&on_spef),
        judge: to_terms(&on_or),
    };
    let sum = summary(&sides);
    print_summary(&sum);
    let by_class = slew_by_class(&nets, &sides);
    println!("driver slew, timer against the judge, by class:");
    for (c, st) in &by_class {
        println!(
            "  {c:<14} n {:>4} median {:>7.3} p95 {:>8.3} worst {:>9.3} ps",
            st.n, st.median_abs_ps, st.p95_abs_ps, st.worst_abs_ps
        );
    }
    let cost = costs(&libs, &nets, &wire)?;
    println!("cost per net (us), by sinks:");
    for c in &cost {
        println!(
            "  {:>2}..{:<2} nets {:>3}: StageCalc {:>8.1}  timer ceff {:>8.1}  timer lumped {:>8.1}",
            c.sinks.0, c.sinks.1, c.nets, c.stage_calc_us, c.timer_ceff_us, c.timer_lumped_us
        );
    }

    let got = gated(&sum);
    if set_limits {
        let mut text = String::from(
            "\n[stages]\n# `max` is the limit of `bench timing-correlate --stages`; `measured` the run that set it.\n",
        );
        for (k, v) in &got {
            let _ = writeln!(
                text,
                "[stages.limit.\"{k}\"]\nmax = {:.3}\nmeasured = {v:.3}",
                v * 1.05 + 0.01
            );
        }
        println!("{text}");
    } else {
        let file: toml::Value = toml::from_str(&std::fs::read_to_string(root.join(LIMITS))?)?;
        let limits: StageLimits = file
            .get("stages")
            .cloned()
            .with_context(|| format!("{LIMITS} has no [stages]"))?
            .try_into()
            .context("bad [stages]")?;
        let bad = check(&limits, &got);
        for b in &bad {
            println!("  FAIL {b}");
        }
        if !bad.is_empty() {
            bail!(
                "beyond the limits of {LIMITS} [stages]: {} numbers",
                bad.len()
            );
        }
    }
    write_rows(&work, &nets, &sides)?;
    if record {
        crate::benchmarks::require_recordable(root)?;
        let git = |args: &[&str]| -> String {
            Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
                .unwrap_or_default()
        };
        let (commit, dirty) = crate::pulp::pnr::source_state(git);
        #[allow(
            clippy::disallowed_methods,
            reason = "the stamp names when the record was made"
        )]
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let id = format!("{}-{TARGET}", crate::pulp::results::utc_stamp(secs));
        let rec = Record {
            schema_version: SCHEMA_VERSION,
            id: id.clone(),
            target_id: TARGET.to_owned(),
            siliconcraft_commit: commit,
            siliconcraft_dirty: dirty,
            openroad: std::env::var("SC_OPENROAD").unwrap_or_default(),
            judge_calculator: JUDGE_CALCULATOR.to_owned(),
            nets: nets.len(),
            seed: stage_nets::BENCH_SEED,
            columns: sum,
            slew_by_class: by_class,
            cost,
        };
        let path = crate::pulp::results::write_new(
            &root.join("bench/results").join(SUITE),
            TARGET,
            &id,
            &(serde_json::to_string_pretty(&rec)? + "\n"),
        )?;
        println!("recorded {}", path.display());
    }
    let _ = &t.root;
    Ok(())
}

/// The clock-tree column of each checkpoint of `trees`: printed, and every stage and register
/// written to `clock-<name>.json` in the work folder.
#[allow(
    clippy::disallowed_methods,
    reason = "the wall time of each checkpoint is printed"
)]
fn clock_trees(root: &Path, trees: &[(String, PathBuf)]) -> Result<()> {
    let wire = crate::place_eval::kit_wire(
        &std::fs::read_to_string(root.join("bench/reference/synth.toml"))?,
        crate::pulp::kit::Kit::Sky130,
    )?;
    let work = root.join(WORK_DIR);
    let scratch = work.join("clock-scratch");
    std::fs::create_dir_all(&scratch)?;
    for (name, file) in trees {
        let t0 = Instant::now();
        let c = super::stage_clock::measure(name, file, &scratch, &wire)
            .with_context(|| format!("clock tree `{name}` ({})", file.display()))?;
        super::stage_clock::print(&c);
        println!("  in {:.1} s", t0.elapsed().as_secs_f64());
        std::fs::write(
            work.join(format!("clock-{name}.json")),
            serde_json::to_string(&c)? + "\n",
        )?;
    }
    let _ = std::fs::remove_dir_all(&scratch);
    Ok(())
}

/// `rows.json`: one row per net, edge and term with the value of every side.
#[allow(clippy::many_single_char_names, reason = "the four sides of a row")]
fn write_rows(work: &Path, nets: &[StageNet], s: &Sides) -> Result<()> {
    #[derive(Serialize)]
    struct Row<'a> {
        net: u32,
        kind: &'a str,
        topology: &'a str,
        sinks: usize,
        in_slew_ps: u32,
        term: &'a str,
        edge: &'a str,
        sink: Option<usize>,
        caller: f64,
        timer: f64,
        sta_on_our_spef: f64,
        sta_on_openroad: f64,
    }
    let mut rows = Vec::new();
    for (k, n) in nets.iter().enumerate() {
        let (c, t, p, j) = (&s.ours[k].caller, &s.ours[k].timer, &s.spef[k], &s.judge[k]);
        let mut put = |term: &'static str,
                       edge: &'static str,
                       sink: Option<usize>,
                       f: &dyn Fn(&Terms) -> f64| {
            rows.push(Row {
                net: n.index,
                kind: n.kind.name(),
                topology: n.topology.name(),
                sinks: n.sinks.len(),
                in_slew_ps: n.in_slew_ps,
                term,
                edge,
                sink,
                caller: f(c),
                timer: f(t),
                sta_on_our_spef: f(p),
                sta_on_openroad: f(j),
            });
        };
        for (e, edge) in ["rise", "fall"].into_iter().enumerate() {
            put("in_slew", edge, None, &|x| x.in_slew[e]);
            put("delay", edge, None, &|x| x.delay[e]);
            put("slew", edge, None, &|x| x.slew[e]);
            for i in 0..n.sinks.len() {
                put("wire", edge, Some(i), &|x| {
                    x.wire.get(i).map_or(f64::NAN, |w| w[e])
                });
                put("sink_slew", edge, Some(i), &|x| {
                    x.sink_slew.get(i).map_or(f64::NAN, |w| w[e])
                });
            }
        }
        put("path", "worst", None, &|x| x.path);
    }
    std::fs::write(work.join("rows.json"), serde_json::to_string(&rows)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn net(kind: DriverKind) -> StageNet {
        stage_nets::generate(5, 40)
            .into_iter()
            .find(|n| n.kind == kind)
            .unwrap()
    }

    fn pins_of(n: &StageNet, a_in: [f64; 2], a_out: [f64; 2], a_sink: [f64; 2]) -> Pins {
        let mut p = Pins::new();
        p.insert(in_name(n), (a_in, [20.0; 2]));
        p.insert(out_name(n), (a_out, [30.0, 40.0]));
        for (j, s) in n.sinks.iter().enumerate() {
            p.insert(
                format!("{}/{}", n.sink_name(j), s.pin),
                (a_sink, [35.0, 45.0]),
            );
        }
        p
    }

    #[test]
    fn an_inverter_delay_crosses_the_edges_and_a_buffer_keeps_them() {
        let inv = net(DriverKind::Inv);
        let t = terms_of(
            &inv,
            &pins_of(&inv, [1.0, 10.0], [100.0, 200.0], [101.0, 202.0]),
        );
        // Output rise 100 follows input fall 10; output fall 200 follows input rise 1.
        assert_eq!(t.delay, [90.0, 199.0]);
        assert_eq!(t.wire[0], [1.0, 2.0]);
        assert_eq!(t.in_slew, [20.0; 2]);
        let buf = net(DriverKind::Buf);
        let t = terms_of(
            &buf,
            &pins_of(&buf, [1.0, 10.0], [100.0, 200.0], [101.0, 202.0]),
        );
        assert_eq!(t.delay, [99.0, 190.0]);
        // The path is the largest delay plus wire delay: 190 + 2.
        assert_eq!(t.path, 192.0);
    }

    #[test]
    fn a_port_with_a_driving_cell_has_its_delay_in_the_wire_like_opensta() {
        let n = net(DriverKind::PortCell);
        // The timer's form: the delay at the port, the sinks after it.
        let t = terms_of(&n, &pins_of(&n, [0.0; 2], [300.0, 250.0], [305.0, 256.0]));
        assert_eq!(t.delay, [0.0; 2]);
        assert_eq!(t.wire[0], [305.0, 256.0]);
        assert_eq!(t.path, 305.0);
    }

    #[test]
    fn the_statistics_are_the_quantiles_of_the_absolute_error() {
        let p: Vec<(f64, f64)> = (1..=100)
            .map(|k| (f64::from(k) + 2.0, f64::from(k)))
            .collect();
        let s = stat(&p);
        assert_eq!(s.n, 100);
        assert_eq!(s.median_abs_ps, 2.0);
        assert_eq!(s.worst_abs_ps, 2.0);
        // A pair with a reference below 1 ps has no relative error; NaN pairs are not counted.
        let s = stat(&[(0.5, 0.25), (f64::NAN, 3.0)]);
        assert_eq!(s.n, 1);
        assert_eq!(s.median_rel, 0.0);
    }

    #[test]
    fn a_number_above_its_limit_or_without_one_fails() {
        let limits: StageLimits = toml::from_str(
            "[limit.\"a.delay.median_abs_ps\"]\nmax = 1.0\nmeasured = 0.9\n\
             [limit.\"a.delay.p95_abs_ps\"]\nmax = 2.0\nmeasured = 1.9\n",
        )
        .unwrap();
        let mut got = BTreeMap::new();
        got.insert("a.delay.median_abs_ps".to_owned(), 0.5);
        got.insert("a.delay.p95_abs_ps".to_owned(), 2.5);
        got.insert("a.slew.median_abs_ps".to_owned(), 0.1);
        let bad = check(&limits, &got);
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert!(
            bad[0].contains("a.delay.p95_abs_ps: 2.500 ps is above 2"),
            "{bad:?}"
        );
        assert!(
            bad[1].contains("a.slew.median_abs_ps") && bad[1].contains("no limit"),
            "{bad:?}"
        );
        // A limit that the run does not measure fails too.
        got.remove("a.delay.p95_abs_ps");
        got.remove("a.slew.median_abs_ps");
        let bad = check(&limits, &got);
        assert!(bad[0].contains("does not measure"), "{bad:?}");
    }

    #[test]
    fn a_record_is_read_back_only_under_its_own_name() {
        let r = Record {
            schema_version: SCHEMA_VERSION,
            id: format!("20261124T000000Z-{TARGET}"),
            target_id: TARGET.to_owned(),
            siliconcraft_commit: "c".to_owned(),
            siliconcraft_dirty: false,
            openroad: String::new(),
            judge_calculator: JUDGE_CALCULATOR.to_owned(),
            nets: 1,
            seed: 1,
            columns: BTreeMap::new(),
            slew_by_class: BTreeMap::new(),
            cost: Vec::new(),
        };
        let text = serde_json::to_string(&r).unwrap();
        let name = format!("{TARGET}/{}.json", r.id);
        assert!(validate(Path::new(&name), &text).is_ok());
        let e = validate(Path::new("x/y.json"), &text)
            .unwrap_err()
            .to_string();
        assert!(e.contains("its content names"), "{e}");
    }
}
