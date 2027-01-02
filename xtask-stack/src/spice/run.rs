//! `bench timing-spice`: the stages of a design in SPICE against the timer's driver model.
//!
//! The run reads a case (`design.spef`, `paths.json` and the library), takes the stages of its
//! paths, draws a seeded stratified sample, runs every stage in ngspice on the RC network of its
//! net, and compares driver delay, driver slew, wire delay and sink slew with what the timer's
//! model (`ceff` and `sink_ceff`) gives on the same input. The results do not depend on
//! `--jobs`: every deck is a function of its stage, and the rows are in stage order.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use craft_db::LibSet;
use sc_timing::Rf;
use sc_timing::delay::wave::{Extrapolated, WaveError};
use sc_timing::delay::{DelayMode, PackedLib, calc, out_edges};
use sc_timing::wire::ceff::{arc_resistance, ceff};
use sc_timing::wire::elmore::elmore;
use sc_timing::wire::shape_cache::arc_shape;
use sc_timing::wire::sink::{Drive, sink_ceff_with};
use sc_timing::wire::wave::{self, WaveFail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::char::{self, Key, Table};
use super::deck::{self, Crossing, Deck};
use super::pdk::{Kind, Pdk};
use super::replay;
use super::sample::{self, Case, Stage, Stratum};
use crate::timing::extract;

/// How the timer side gets its tables.
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum, Serialize)]
pub enum Mode {
    /// The Liberty tables as they are.
    Lib,
    /// Tables characterised from the same netlist on capacitors.
    #[value(name = "self")]
    SelfChar,
}

/// The driver model scored against SPICE. The harness calls `wire::ceff` and `wire::wave` directly (the
/// evidence arms), so the choice is no timer knob.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, clap::ValueEnum, Serialize)]
pub enum NetModel {
    /// The effective capacitance of the tables.
    Ceff,
    /// The current waveform of the arc through the pi, and its shape at the sinks.
    #[default]
    Waveform,
}

/// The command line.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the switches of the command line, each on its own"
)]
pub struct Options {
    /// The driver model of the timer side.
    pub net_model: NetModel,
    /// The case folder: `design.spef` and `paths.json`.
    pub case: Option<PathBuf>,
    /// The kit.
    pub pdk: Kind,
    /// The compiled libraries (`.sclib`) of the kit.
    pub sclibs: Vec<PathBuf>,
    /// The sample size.
    pub n: usize,
    /// The seed of the sample.
    pub seed: u64,
    /// The mode.
    pub mode: Mode,
    /// The number of ngspice processes at once.
    pub jobs: usize,
    /// The folder of decks and results.
    pub out: Option<PathBuf>,
    /// The folder of the characterisation cache.
    pub char_dir: Option<PathBuf>,
    /// Cells to check on capacitors only (no case needed).
    pub check_cells: Vec<String>,
    /// Also run each stage on one capacitor of the total load and report the ratios.
    pub ratio: bool,
    /// The number of the worst paths whose arcs are all in the sample.
    pub worst_paths: usize,
    /// Run only the stages with these names (as in `rows.json`), each once with weight 1, in
    /// place of the sample.
    pub only: Vec<String>,
    /// Save the driver-pin and sink waveforms, the RC tree and the pin capacitances of every
    /// stage run to `<out>/waves/<tag>/`.
    pub save_waves: bool,
    /// Whether the sink slew of a waveform is floored at the driver slew, as the timer does.
    pub sink_floor: bool,
    /// The factor on every resistor of the nets of the case (1: the nets as they are).
    pub scale_r: f64,
    /// Also time each stage with `OpenSTA` on the same network.
    pub opensta: bool,
}

/// `f` over `items` on `jobs` threads; the results are in the order of `items`.
fn par_map<T: Sync, R: Send>(
    items: &[T],
    jobs: usize,
    f: impl Fn(usize, &T) -> R + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..jobs.max(1) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    if i >= items.len() {
                        break;
                    }
                    let r = f(i, &items[i]);
                    if let Ok(mut o) = out.lock() {
                        o[i] = Some(r);
                    }
                }
            });
        }
    });
    let results: Vec<R> = out
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect();
    // A worker that panics unwinds out of the scope above, so every item has a result.
    assert_eq!(results.len(), items.len(), "an item has no result");
    results
}

/// Everything a deck needs from the tools and the library.
struct Ctx<'a> {
    pdk: &'a Pdk,
    ngspice: PathBuf,
    dir: PathBuf,
    set: &'a LibSet,
    lib: &'a PackedLib,
    net_model: NetModel,
    sink_floor: bool,
    /// `OpenSTA` and the Liberty files it reads, with `--opensta`.
    sta: Option<Sta>,
}

/// `OpenSTA` for the stages of a run.
struct Sta {
    bin: PathBuf,
    liberty: Vec<PathBuf>,
}

/// The load of a deck, what is measured on it and how long the run lasts.
struct Probe {
    net: super::Network,
    pin_c: Vec<f64>,
    probes: Vec<usize>,
    /// The thresholds of the pin at each probe.
    thr: Vec<sc_timing::delay::PinThr>,
    span_ps: f64,
}

impl Probe {
    /// One capacitor of `load` fF, measured at the driver pin with its thresholds `thr`.
    fn capacitor(load: f64, span_ps: f64, thr: sc_timing::delay::PinThr) -> Probe {
        Probe {
            net: super::Network::capacitor(load),
            pin_c: vec![0.0],
            probes: vec![0],
            thr: vec![thr],
            span_ps,
        }
    }
}

/// The file, pins and thresholds of one arc.
struct ArcCtx {
    file: PathBuf,
    pins: Vec<String>,
    in_thr: sc_timing::delay::PinThr,
    out_thr: sc_timing::delay::PinThr,
    /// The position of the arc in `PackedLib::arcs`.
    arc: usize,
}

impl Ctx<'_> {
    fn arc_ctx(&self, cell: &str, from: &str, to: &str) -> Result<ArcCtx> {
        let id = self
            .set
            .cell(cell)
            .with_context(|| format!("no cell {cell}"))?;
        let pins = self.lib.pins_of(id);
        let idx = |n: &str| {
            pins.iter()
                .position(|p| p.name == n)
                .with_context(|| format!("{cell} has no pin {n}"))
        };
        let (fi, ti) = (idx(from)?, idx(to)?);
        let r = self.lib.cell(id).arcs.clone();
        let rel = self
            .lib
            .arcs_of(id)
            .iter()
            .position(|a| usize::from(a.from_pin) == fi && usize::from(a.to_pin) == ti)
            .with_context(|| format!("{cell} has no arc {from} to {to}"))?;
        let (file, spice_pins) = self.pdk.cell(cell, &self.dir)?;
        Ok(ArcCtx {
            file,
            pins: spice_pins,
            in_thr: pins[fi].thresholds,
            out_thr: pins[ti].thresholds,
            arc: r.start as usize + rel,
        })
    }
}

impl ArcCtx {
    /// The deck of the arc of `key` on the load `probe`.
    fn deck<'a>(
        &self,
        pdk: &'a Pdk,
        key: &Key,
        title: String,
        slew: f64,
        probe: Probe,
        wave: Option<String>,
    ) -> impl Fn(bool, f64) -> Deck<'a> + use<'a> {
        let (file, pins, in_thr) = (self.file.clone(), self.pins.clone(), self.in_thr);
        let Probe {
            net,
            pin_c,
            probes,
            thr,
            span_ps,
        } = probe;
        let key = key.clone();
        move |robust, step_scale| Deck {
            title: title.clone(),
            pdk,
            cell: key.cell.clone(),
            cell_file: file.clone(),
            pins: pins.clone(),
            from: key.from.clone(),
            to: key.to.clone(),
            side: key.side.clone(),
            in_edge: if key.in_rise { Rf::Rise } else { Rf::Fall },
            out_edge: if key.out_rise { Rf::Rise } else { Rf::Fall },
            in_slew_ps: slew,
            in_thr,
            probe_thr: thr.clone(),
            series_k: 0.0,
            net: net.clone(),
            pin_c: pin_c.clone(),
            probes: probes.clone(),
            span_ps,
            step_scale,
            robust,
            // Only the run at the normal step writes waveforms: the re-run at a tenth of the
            // step would overwrite them.
            wave: wave
                .clone()
                .filter(|_| (step_scale - 1.0).abs() < 1e-12)
                .map(|w| format!("{w}.wave")),
        }
    }
}

/// The form of a deck: the options it ran with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Form {
    /// The default options of the kit.
    Normal,
    /// Larger `gmin` and more iterations, after a run that did not converge.
    Relaxed,
}

/// Runs a deck in the form `start`. A run that did not converge (and only that: a run that
/// finished without a crossing is a failure) is run once more in the relaxed form when
/// `may_relax`. Returns the crossings and the form they come from.
fn simulate<'a>(
    ctx: &Ctx<'_>,
    tag: &str,
    mk: &impl Fn(bool, f64) -> Deck<'a>,
    scale: f64,
    start: Form,
    may_relax: bool,
) -> Result<(Vec<Crossing>, Form)> {
    let first = mk(start == Form::Relaxed, scale);
    let log = deck::run(&ctx.ngspice, &ctx.dir, tag, &deck::text(&first)?)?;
    match deck::crossings(&first, &log) {
        Ok(c) => Ok((c, start)),
        Err(e) if may_relax && start == Form::Normal && deck::convergence_failure(&log) => {
            let second = mk(true, scale);
            let log = deck::run(
                &ctx.ngspice,
                &ctx.dir,
                &format!("{tag}r"),
                &deck::text(&second)?,
            )?;
            deck::crossings(&second, &log)
                .map(|c| (c, Form::Relaxed))
                .map_err(|e2| e2.context(format!("after the relaxed form ({e})")))
        }
        Err(e) => Err(e),
    }
}

/// The thresholds of the pin of sink `s`: the pin of its cell, or the driver's thresholds for
/// a port.
fn sink_thr(
    ctx: &Ctx<'_>,
    lib: &PackedLib,
    driver: sc_timing::delay::PinThr,
    s: &super::Sink,
) -> Result<sc_timing::delay::PinThr> {
    if s.cell.is_empty() {
        return Ok(driver);
    }
    let sid = ctx.set.cell(&s.cell).context("sink cell")?;
    Ok(lib
        .pins_of(sid)
        .iter()
        .find(|p| p.name == s.pin)
        .context("sink pin")?
        .thresholds)
}

/// The key of a stage.
fn key_of(s: &Stage) -> Key {
    Key {
        cell: s.cell.clone(),
        from: s.from.clone(),
        to: s.to.clone(),
        in_rise: s.in_rise,
        out_rise: s.out_rise,
        side: s.side.clone(),
    }
}

/// What the timer's model gives for one stage.
struct Ours {
    c_eff: f64,
    driver_delay: f64,
    driver_slew: f64,
    /// Per sink: wire delay and slew.
    sinks: Vec<(f64, f64)>,
    table_delay_total: f64,
    table_slew_total: f64,
    /// `Rd` in kOhm.
    rd: f64,
    /// The code of the fallback to the tables of the waveform model, if any: the driver
    /// (`TIM0430`, `TIM0431`, `TIM0432`, `TIM0434`) or the shape at the sinks (`TIM0435`).
    fallback: Option<&'static str>,
    /// Why, for the range fallback: the axis and the side the value lies beyond.
    reason: Option<&'static str>,
    /// The waveform solve continued the load axis (`TIM0436`, `TIM0437`) or the slew axis
    /// (`TIM0439`, `TIM0440`), or both: the result is the waveform's and no fallback.
    extrapolated: Vec<&'static str>,
}

/// The timer's model of the stage on `lib`.
fn ours(
    ctx: &Ctx<'_>,
    model: NetModel,
    lib: &PackedLib,
    stage: &Stage,
    load: &sample::Load,
    arc_i: usize,
) -> Result<Ours> {
    let id = ctx.set.cell(&stage.cell).context("cell")?;
    let pins = lib.pins_of(id);
    let ti = pins
        .iter()
        .position(|p| p.name == stage.to)
        .context("output pin")?;
    let thr = pins[ti].thresholds;
    let out = stage.out_edge();
    let arc = &lib.arcs[arc_i];
    let correlate = calc(DelayMode::Correlate);
    let (tree, of) = load.net.tree(&load.pin_c)?;
    let el = elmore(&tree);
    let mut fallback = None;
    let mut reason = None;
    let mut extrapolated = Vec::new();
    let waved = if model == NetModel::Waveform {
        match wave::solve(lib, arc, &thr, out, stage.in_slew_ps, load.pi) {
            Ok(s) => {
                // A read that continued the load axis is used and counted.
                extrapolated.extend(s.extrapolated().map(|side| match side {
                    Extrapolated::Below => "TIM0436",
                    Extrapolated::Above => "TIM0437",
                }));
                extrapolated.extend(s.slew_side.map(|side| match side {
                    Extrapolated::Below => "TIM0439",
                    Extrapolated::Above => "TIM0440",
                }));
                Some(s.as_ceff())
            }
            Err(f) => {
                fallback = Some(match f {
                    WaveFail::NoWave => "TIM0430",
                    WaveFail::Range(e) => {
                        reason = Some(match e {
                            WaveError::Slew { .. } => "slew has no axis cell",
                            WaveError::Load { value, lo, .. } if value < lo => "load below axis",
                            WaveError::Load { .. } => "load above axis",
                            WaveError::Extrapolated { .. } => "continuation is no waveform",
                            WaveError::SlewExtrapolated { .. } => {
                                "slew continuation is no waveform"
                            }
                            WaveError::Level { .. } | WaveError::Fraction { .. } => "level",
                        });
                        "TIM0431"
                    }
                    WaveFail::NoConverge { .. } => "TIM0432",
                    WaveFail::Extrapolation(_) => "TIM0438",
                    WaveFail::SlewExtrapolation(_) => "TIM0441",
                    WaveFail::Thresholds => "TIM0434",
                });
                None
            }
        }
    } else {
        None
    };
    let on_wave = waved.is_some();
    let o = match waved {
        Some(o) => o,
        None => ceff(lib, arc, &thr, out, stage.in_slew_ps, load.pi, correlate, 8)
            .context("the model gives no result")?,
    };
    // The driving-point waveform of the arc at the input slew of the stage, as `drive_shape` of the
    // timer.
    let shape = if on_wave {
        let s = arc_shape(lib, arc, &thr, out, stage.in_slew_ps, load.pi).map(|(_, s)| s);
        if s.is_none() {
            fallback = Some("TIM0435");
        }
        s
    } else {
        None
    };
    let table = correlate
        .arc(lib, arc, stage.in_slew_ps, load.total, out)
        .context("no table at the total load")?;
    let rd = arc_resistance(lib, arc, &thr, out, o.drv_slew, load.total, correlate)
        .filter(|x| x.is_finite() && *x > 0.0)
        .unwrap_or(0.0);
    let mut sinks = Vec::new();
    for s in &load.net.sinks {
        let sthr = sink_thr(ctx, lib, thr, s)?;
        let r = sink_ceff_with(
            el[of[s.node] as usize],
            o.drv_slew,
            || {
                Ok(Drive {
                    rd: if shape.is_some() { 0.0 } else { rd },
                    pi: load.pi,
                    shape,
                })
            },
            &thr,
            &sthr,
            out,
            ctx.sink_floor,
        );
        sinks.push((r.delay, r.slew));
    }
    Ok(Ours {
        c_eff: o.c_eff,
        driver_delay: o.drv_delay,
        driver_slew: o.drv_slew,
        sinks,
        table_delay_total: table.delay,
        table_slew_total: table.slew,
        rd,
        fallback,
        reason,
        extrapolated,
    })
}

fn one() -> f64 {
    1.0
}

/// The driver delay of each arm of the timer's model on `lib`: the waveform, then the effective
/// capacitance of the tables.
fn arms(
    ctx: &Ctx<'_>,
    lib: &PackedLib,
    stage: &Stage,
    load: &sample::Load,
    arc_i: usize,
) -> Result<[f64; 2]> {
    Ok([
        ours(ctx, NetModel::Waveform, lib, stage, load, arc_i)?.driver_delay,
        ours(ctx, NetModel::Ceff, lib, stage, load, arc_i)?.driver_delay,
    ])
}

/// What `OpenSTA` gives for a stage, with the Liberty tables of the kit beside it.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct StaRow {
    /// The driver delay of `OpenSTA` on the network.
    driver_delay: f64,
    /// The driver delay of `OpenSTA` on one capacitor of the total load: the same design with
    /// every resistor of the net at a millionth, so the arc and the load are those of the run on
    /// the network. None in a file from before this run.
    #[serde(default)]
    cap_delay: Option<f64>,
    /// The delay table of the kit library at the total load.
    table_delay: f64,
    /// The driver delay of each arm of the timer's model on the kit library (the waveform,
    /// then the effective capacitance), whatever the mode of the run.
    arms: [f64; 2],
}

/// The factor on every resistor of a net that makes it one capacitor for `OpenSTA`.
const STA_CAP_R: f64 = 1e-6;

/// `OpenSTA` on the network of `stage` and on one capacitor of its total load, and the timer's
/// arms on the kit library.
fn sta_row(
    ctx: &Ctx<'_>,
    sta: &Sta,
    tag: &str,
    stage: &Stage,
    load: &sample::Load,
    arc_i: usize,
) -> Result<StaRow> {
    let name = stage.name();
    let on = |tag: &str, net: &super::Network| {
        super::run_opensta(
            tag,
            &ctx.dir,
            &sta.bin,
            &sta.liberty,
            &super::StaStage {
                name: &name,
                cell: &stage.cell,
                from: &stage.from,
                to: &stage.to,
                side: &stage.side,
                in_slew_ps: stage.in_slew_ps,
            },
            net,
            stage.out_edge(),
            None,
        )
    };
    let (d, _) = on(&format!("{tag}o"), &load.net)?;
    let mut lumped = load.net.clone();
    for r in &mut lumped.res {
        r.2 *= STA_CAP_R;
    }
    let (cap, _) = on(&format!("{tag}oc"), &lumped)?;
    let table = calc(DelayMode::Correlate)
        .arc(
            ctx.lib,
            &ctx.lib.arcs[arc_i],
            stage.in_slew_ps,
            load.total,
            stage.out_edge(),
        )
        .context("no table at the total load")?;
    Ok(StaRow {
        driver_delay: d.delay,
        cap_delay: Some(cap.delay),
        table_delay: table.delay,
        arms: arms(ctx, ctx.lib, stage, load, arc_i)?,
    })
}

/// One sink of a row.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct SinkRow {
    name: String,
    spice_delay: f64,
    spice_slew: f64,
    ours_delay: f64,
    ours_slew: f64,
}

/// One stage of the sample.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Row {
    index: usize,
    name: String,
    cell: String,
    stratum: Stratum,
    in_slew_ps: f64,
    c_total_ff: f64,
    rd_kohm: f64,
    status: String,
    reason: Option<String>,
    /// The deck form of the run the numbers come from.
    form: Option<Form>,
    /// How many stages of the population the stage stands for (0: on a worst path only); 1 in a
    /// file from before the weights.
    #[serde(default = "one")]
    weight: f64,
    /// The stage is on one of the worst paths; false in a file from before the worst paths.
    #[serde(default)]
    worst: bool,
    spice_driver_delay: f64,
    spice_driver_slew: f64,
    ours_driver_delay: f64,
    ours_driver_slew: f64,
    c_eff: f64,
    sinks: Vec<SinkRow>,
    /// On one capacitor of the total load: SPICE delay and slew, then the table.
    cap: Option<[f64; 4]>,
    /// The `--ratio` run failed (the stage is still ok).
    #[serde(default)]
    cap_failed: bool,
    /// The largest difference of a re-run at a tenth of the step in the same form, in ps.
    rerun_diff_ps: Option<f64>,
    /// The re-run failed (the stage is still ok).
    #[serde(default)]
    rerun_failed: bool,
    /// The driver delay of each arm of the timer's model on the tables of the run: the
    /// waveform, then the effective capacitance of the tables. None in a file from before the
    /// arms.
    #[serde(default)]
    arms: Option<[f64; 2]>,
    /// `--opensta`: the stage in `OpenSTA`.
    #[serde(default)]
    sta: Option<StaRow>,
    /// Why `OpenSTA` gave no value (the stage is still ok).
    #[serde(default)]
    sta_why: Option<String>,
}

/// The inputs of every stage run.
struct Run<'a> {
    ctx: &'a Ctx<'a>,
    mode: Mode,
    seed: u64,
    ratio: bool,
    tables: &'a BTreeMap<Key, Table>,
    /// The folder of the saved waveforms, when they are saved.
    waves: Option<PathBuf>,
}

/// Runs one stage.
fn stage_row(
    run: &Run<'_>,
    pick: sample::Pick,
    stage: &Stage,
    stratum: Stratum,
    load: &sample::Load,
) -> Row {
    let index = pick.index;
    let mut row = Row {
        index,
        name: stage.name(),
        cell: stage.cell.clone(),
        stratum,
        in_slew_ps: stage.in_slew_ps,
        c_total_ff: load.total,
        rd_kohm: load.rd,
        status: "failed".to_owned(),
        reason: None,
        form: None,
        weight: pick.weight,
        worst: pick.worst,
        spice_driver_delay: 0.0,
        spice_driver_slew: 0.0,
        ours_driver_delay: 0.0,
        ours_driver_slew: 0.0,
        c_eff: 0.0,
        sinks: Vec::new(),
        cap: None,
        cap_failed: false,
        rerun_diff_ps: None,
        rerun_failed: false,
        arms: None,
        sta: None,
        sta_why: None,
    };
    match stage_inner(run, index, stage, load, &mut row) {
        Ok(()) => "ok".clone_into(&mut row.status),
        Err(e) => row.reason = Some(format!("{e:#}")),
    }
    row
}

fn stage_inner(
    run: &Run<'_>,
    index: usize,
    stage: &Stage,
    load: &sample::Load,
    row: &mut Row,
) -> Result<()> {
    let ctx = run.ctx;
    let ac = ctx.arc_ctx(&stage.cell, &stage.from, &stage.to)?;
    let key = key_of(stage);
    let patched;
    let lib: &PackedLib = if run.mode == Mode::SelfChar {
        let t = run
            .tables
            .get(&key)
            .with_context(|| format!("no characterisation of {}", key.text()))?;
        patched = char::patch(ctx.lib, ac.arc, stage.out_edge(), t, &ac.out_thr)?;
        &patched
    } else {
        ctx.lib
    };
    let o = ours(ctx, ctx.net_model, lib, stage, load, ac.arc)?;
    row.arms = Some(arms(ctx, lib, stage, load, ac.arc)?);
    row.c_eff = o.c_eff;
    row.ours_driver_delay = o.driver_delay;
    row.ours_driver_slew = o.driver_slew;
    let mut probes = vec![0_usize];
    probes.extend(load.net.sinks.iter().map(|s| s.node));
    let mut probe_thr = vec![ac.out_thr];
    for s in &load.net.sinks {
        probe_thr.push(sink_thr(ctx, lib, ac.out_thr, s)?);
    }
    let el_max = {
        let (tree, _) = load.net.tree(&load.pin_c)?;
        elmore(&tree).iter().copied().fold(0.0, f64::max)
    };
    let span = 2.0 * (o.table_slew_total.max(1.0) + o.table_delay_total) + 4.0 * el_max + 50.0;
    let tag = format!("s{index}");
    let title = format!("{tag} {}", stage.name());
    let mk = ac.deck(
        ctx.pdk,
        &key,
        title.clone(),
        stage.in_slew_ps,
        Probe {
            net: load.net.clone(),
            pin_c: load.pin_c.clone(),
            probes,
            thr: probe_thr.clone(),
            span_ps: span,
        },
        run.waves.as_ref().map(|_| tag.clone()),
    );
    let (cs, form) = simulate(ctx, &tag, &mk, 1.0, Form::Normal, true)?;
    row.form = Some(form);
    row.spice_driver_delay = cs[0].t;
    row.spice_driver_slew = cs[0].slew;
    for (i, s) in load.net.sinks.iter().enumerate() {
        row.sinks.push(SinkRow {
            name: s.pin.clone(),
            spice_delay: cs[i + 1].t - cs[0].t,
            spice_slew: cs[i + 1].slew,
            ours_delay: o.sinks[i].0,
            ours_slew: o.sinks[i].1,
        });
    }
    if let Some(dir) = &run.waves {
        let measured = Measured {
            tag: &tag,
            rf: stage.out_edge(),
            probe_thr: &probe_thr,
            cs: &cs,
        };
        save_stage(dir, ctx, &measured, row, load, &o)
            .with_context(|| format!("saving the waveforms of {tag}"))?;
    }
    if sample::rerun(run.seed, index) {
        // The same form as the run it is compared with, and no second try: a re-run that
        // fails marks this check only.
        match simulate(ctx, &format!("{tag}f"), &mk, 0.1, form, false) {
            Ok((fine, _)) => {
                let mut worst = 0.0_f64;
                for (a, b) in cs.iter().zip(&fine) {
                    worst = worst.max((a.t - b.t).abs()).max((a.slew - b.slew).abs());
                }
                row.rerun_diff_ps = Some(worst);
            }
            Err(_) => row.rerun_failed = true,
        }
    }
    if run.ratio {
        let cap_net = super::Network::capacitor(load.total);
        let mkc = ac.deck(
            ctx.pdk,
            &key,
            format!("{title} cap"),
            stage.in_slew_ps,
            Probe {
                net: cap_net,
                pin_c: vec![0.0],
                probes: vec![0],
                thr: vec![ac.out_thr],
                span_ps: span,
            },
            None,
        );
        match simulate(ctx, &format!("{tag}c"), &mkc, 1.0, form, false) {
            Ok((c, _)) => {
                row.cap = Some([c[0].t, c[0].slew, o.table_delay_total, o.table_slew_total]);
            }
            Err(_) => row.cap_failed = true,
        }
    }
    if let Some(sta) = &ctx.sta {
        match sta_row(ctx, sta, &tag, stage, load, ac.arc) {
            Ok(r) => row.sta = Some(r),
            Err(e) => row.sta_why = Some(format!("{e:#}")),
        }
    }
    Ok(())
}

/// The thresholds of a pin for the edge `rf`, as fractions of the supply.
fn thr_of(t: &sc_timing::delay::PinThr, rf: Rf) -> replay::Thr {
    let e = rf.idx();
    replay::Thr {
        input: t.input[e] / 100.0,
        output: t.output[e] / 100.0,
        lo: t.slew_lower[e] / 100.0,
        hi: t.slew_upper[e] / 100.0,
        derate: t.derate,
    }
}

/// What the run of a stage measured: its tag, the output edge, the thresholds of the probes and
/// the crossings of SPICE.
#[derive(Clone, Copy)]
struct Measured<'a> {
    tag: &'a str,
    rf: Rf,
    probe_thr: &'a [sc_timing::delay::PinThr],
    cs: &'a [Crossing],
}

/// Writes `<dir>/<tag>/`: the waveforms of the run (moved from the deck folder), the RC tree,
/// the thresholds and the numbers of both sides (`stage.json`).
fn save_stage(
    dir: &Path,
    ctx: &Ctx<'_>,
    run: &Measured<'_>,
    row: &Row,
    load: &sample::Load,
    o: &Ours,
) -> Result<()> {
    let Measured {
        tag,
        rf,
        probe_thr,
        cs,
    } = *run;
    let out = dir.join(tag);
    std::fs::create_dir_all(&out)?;
    std::fs::rename(ctx.dir.join(format!("{tag}.wave")), out.join("waves.txt"))
        .context("the deck wrote no waveform file")?;
    let (tree, of) = load.net.tree(&load.pin_c)?;
    let el = elmore(&tree);
    let sinks = load
        .net
        .sinks
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let tn = of[s.node] as usize;
            replay::SinkMeta {
                name: s.pin.clone(),
                node: s.node,
                tree_node: tn,
                thr: thr_of(&probe_thr[i + 1], rf),
                elmore: el[tn],
                ours: [o.sinks[i].0, o.sinks[i].1],
                spice: [cs[i + 1].t - cs[0].t, cs[i + 1].slew],
            }
        })
        .collect();
    let meta = replay::Meta {
        name: row.name.clone(),
        out_rise: rf == Rf::Rise,
        vdd: ctx.pdk.vdd(),
        driver: thr_of(&probe_thr[0], rf),
        driver_ours_spice: [o.driver_delay, o.driver_slew, cs[0].t, cs[0].slew],
        c_eff: o.c_eff,
        rd: o.rd,
        class: format!("{:?}", row.stratum.case),
        tree: replay::TreeMeta {
            parent: tree.parent.clone(),
            r: tree.r.clone(),
            c: tree.c.clone(),
        },
        sinks,
    };
    std::fs::write(out.join("stage.json"), serde_json::to_string_pretty(&meta)?)?;
    Ok(())
}

/// The numbers of a characterisation pass.
#[derive(Default)]
struct CharStats {
    arcs: usize,
    cached: usize,
    decks: usize,
    retried: usize,
    /// The arcs with a point that failed, with the reason.
    failed: Vec<(String, String)>,
}

/// The arcs characterised at once before their tables are written.
const CHAR_CHUNK: usize = 6;

/// An arc that is not in the cache: its digest, its arc context and its grid.
struct Todo {
    key: Key,
    digest: String,
    ac: ArcCtx,
    slews: Vec<f64>,
    loads: Vec<f64>,
}

/// The arc context, grid and cache digest of `key`.
///
/// `remap` replaces a folder in the text of the deck (the decks name their model and cell files
/// under the folder of the run), so a run read back from another folder finds its tables.
fn todo_of(ctx: &Ctx<'_>, key: &Key, simulator: &str, remap: Option<(&str, &str)>) -> Result<Todo> {
    let ac = ctx.arc_ctx(&key.cell, &key.from, &key.to)?;
    let out = if key.out_rise { Rf::Rise } else { Rf::Fall };
    let (slews, loads) = char::axes(ctx.lib, ac.arc, out)?;
    let probe = ac.deck(
        ctx.pdk,
        key,
        "char".to_owned(),
        slews[0],
        Probe::capacitor(loads[0], 100.0, ac.out_thr),
        None,
    )(false, 1.0);
    // Every value of both axes is in the key, not only their number.
    let mut deck_text = deck::text(&probe)?;
    if let Some((from, to)) = remap {
        deck_text = deck_text.replace(from, to);
    }
    let digest = char::digest(
        key,
        &ctx.pdk.data_text(&ac.file)?,
        &format!("{deck_text}{slews:?}{loads:?}"),
        simulator,
    );
    Ok(Todo {
        key: key.clone(),
        digest,
        ac,
        slews,
        loads,
    })
}

/// The characterised tables of `keys`, from the cache or by simulating the grid of each.
fn characterise(
    ctx: &Ctx<'_>,
    keys: &[Key],
    cache: &Path,
    jobs: usize,
) -> Result<(BTreeMap<Key, Table>, CharStats)> {
    let mut stats = CharStats {
        arcs: keys.len(),
        ..CharStats::default()
    };
    let mut tables = BTreeMap::new();
    let mut todo: Vec<Todo> = Vec::new();
    let simulator = ctx.ngspice.display().to_string();
    for key in keys {
        let t = todo_of(ctx, key, &simulator, None)?;
        if let Some(table) = char::read(cache, &t.digest) {
            tables.insert(key.clone(), table);
            stats.cached += 1;
        } else {
            todo.push(t);
        }
    }
    // The arcs run in chunks and each finished arc is written to the cache at once, so a
    // run that is stopped keeps what it has; an arc with a failed point is left out and
    // listed (its stages fail with the reason).
    let mut deck_no = 0_usize;
    for chunk in todo.chunks(CHAR_CHUNK) {
        let mut points: Vec<(usize, usize, usize)> = Vec::new();
        for (k, t) in chunk.iter().enumerate() {
            for i in 0..t.slews.len() {
                for j in 0..t.loads.len() {
                    points.push((k, i, j));
                }
            }
        }
        stats.decks += points.len();
        let base = deck_no;
        deck_no += points.len();
        let res = par_map(&points, jobs, |n, &(k, i, j)| -> Result<(Crossing, bool)> {
            let t = &chunk[k];
            let out = if t.key.out_rise { Rf::Rise } else { Rf::Fall };
            let (slew, load) = (t.slews[i], t.loads[j]);
            let at = calc(DelayMode::Correlate)
                .arc(ctx.lib, &ctx.lib.arcs[t.ac.arc], slew, load, out)
                .map_or(100.0, |a| a.delay + a.slew);
            let mk = t.ac.deck(
                ctx.pdk,
                &t.key,
                format!("char {} {i} {j}", t.key.text()),
                slew,
                Probe::capacitor(load, 2.0 * at + 50.0, t.ac.out_thr),
                None,
            );
            let (c, form) = simulate(ctx, &format!("c{}", base + n), &mk, 1.0, Form::Normal, true)?;
            Ok((c[0], form == Form::Relaxed))
        });
        let mut grids: Vec<Vec<Option<Crossing>>> = chunk
            .iter()
            .map(|t| vec![None; t.slews.len() * t.loads.len()])
            .collect();
        let mut failed: Vec<Option<String>> = vec![None; chunk.len()];
        for ((k, i, j), r) in points.iter().zip(res) {
            match r {
                Ok((c, retried)) => {
                    stats.retried += usize::from(retried);
                    grids[*k][i * chunk[*k].loads.len() + j] = Some(c);
                }
                Err(e) => {
                    failed[*k].get_or_insert_with(|| format!("point {i} {j}: {e:#}"));
                }
            }
        }
        for ((t, g), f) in chunk.iter().zip(grids).zip(failed) {
            if let Some(why) = f {
                stats.failed.push((t.key.text(), why));
                continue;
            }
            let g: Vec<Crossing> = g.into_iter().flatten().collect();
            let table = Table {
                slews: t.slews.clone(),
                loads: t.loads.clone(),
                delay: g.iter().map(|c| c.t).collect(),
                slew: g.iter().map(|c| c.slew).collect(),
            };
            char::write(cache, &t.digest, &table)?;
            tables.insert(t.key.clone(), table);
        }
    }
    Ok((tables, stats))
}

/// The weighted quantile `q` of `(value, weight)` pairs: the smallest value whose cumulative
/// weight, in ascending order of value, reaches `q` of the total weight.
fn quantile(values: &mut [(f64, f64)], q: f64) -> f64 {
    values.sort_by(|a, b| a.0.total_cmp(&b.0));
    let total: f64 = values.iter().map(|v| v.1).sum();
    if values.is_empty() || total <= 0.0 {
        return f64::NAN;
    }
    let target = q * total;
    let mut acc = 0.0;
    for &(v, w) in values.iter() {
        acc += w;
        if acc >= target * (1.0 - 1e-12) {
            return v;
        }
    }
    values[values.len() - 1].0
}

/// Bias (median signed relative error), p95 and p99 of the absolute relative error, p95 and p99
/// of the absolute error in ps, and the count.
#[derive(Default, Clone, Debug, Serialize)]
struct Stat {
    n: usize,
    /// The population the values stand for (the sum of their weights).
    weight: f64,
    bias_pct: f64,
    p95_pct: f64,
    p99_pct: f64,
    p95_ps: f64,
    p99_ps: f64,
    /// The weighted mean of the absolute relative error, in percent.
    mae_pct: f64,
    /// The weighted mean of the absolute error in ps.
    mae_ps: f64,
}

/// The weighted mean of `(value, weight)` pairs, NaN for none.
fn wmean(v: &[(f64, f64)]) -> f64 {
    let w: f64 = v.iter().map(|x| x.1).sum();
    if w <= 0.0 {
        return f64::NAN;
    }
    v.iter().map(|x| x.0 * x.1).sum::<f64>() / w
}

/// The statistics of triples (ours, spice, weight). The relative error is over
/// `max(|spice|, floor)`; every quantile is weighted.
fn errors(triples: &[(f64, f64, f64)], floor: f64) -> Stat {
    let mut rel: Vec<(f64, f64)> = triples
        .iter()
        .map(|&(o, s, w)| (100.0 * (o - s) / s.abs().max(floor), w))
        .collect();
    let mut abs_rel: Vec<(f64, f64)> = rel.iter().map(|&(r, w)| (r.abs(), w)).collect();
    let mut abs_ps: Vec<(f64, f64)> = triples
        .iter()
        .map(|&(o, s, w)| ((o - s).abs(), w))
        .collect();
    Stat {
        n: triples.len(),
        weight: triples.iter().map(|t| t.2).sum(),
        bias_pct: quantile(&mut rel, 0.5),
        p95_pct: quantile(&mut abs_rel, 0.95),
        p99_pct: quantile(&mut abs_rel, 0.99),
        p95_ps: quantile(&mut abs_ps, 0.95),
        p99_ps: quantile(&mut abs_ps, 0.99),
        mae_pct: wmean(&abs_rel),
        mae_ps: wmean(&abs_ps),
    }
}

/// The measures of a set of rows, each value with the weight of its row (`unweighted` gives
/// every value the weight 1, for the worst-path stages). Wire delay and sink slew come twice:
/// per sink (a stage counts as often as it has sinks, so a few nets of hundreds of sinks decide
/// the statistic) and per stage (the weight of a stage is shared by its sinks, so every stage
/// counts once).
fn measures(rows: &[&Row], unweighted: bool) -> Vec<(&'static str, Stat)> {
    let w = |r: &Row| if unweighted { 1.0 } else { r.weight };
    let ok: Vec<&&Row> = rows.iter().filter(|r| r.status == "ok").collect();
    let dd: Vec<(f64, f64, f64)> = ok
        .iter()
        .map(|r| (r.ours_driver_delay, r.spice_driver_delay, w(r)))
        .collect();
    let ds: Vec<(f64, f64, f64)> = ok
        .iter()
        .map(|r| (r.ours_driver_slew, r.spice_driver_slew, w(r)))
        .collect();
    // The weight of a sink: that of its stage, over the stage's sinks when `per_stage`.
    let sinks = |pick: fn(&SinkRow) -> (f64, f64), per_stage: bool| -> Vec<(f64, f64, f64)> {
        ok.iter()
            .flat_map(|r| {
                let k = if per_stage {
                    r.sinks.len().max(1) as f64
                } else {
                    1.0
                };
                r.sinks.iter().map(move |s| {
                    let (o, sp) = pick(s);
                    (o, sp, w(r) / k)
                })
            })
            .collect()
    };
    let delay = |s: &SinkRow| (s.ours_delay, s.spice_delay);
    let slew = |s: &SinkRow| (s.ours_slew, s.spice_slew);
    vec![
        ("driver delay", errors(&dd, 1.0)),
        ("driver slew", errors(&ds, 1.0)),
        ("wire delay", errors(&sinks(delay, false), 1.0)),
        ("sink slew", errors(&sinks(slew, false), 1.0)),
        ("wire dly /st", errors(&sinks(delay, true), 1.0)),
        ("sink slew/st", errors(&sinks(slew, true), 1.0)),
    ]
}

/// The relative error of `o` against `s` in percent, over `max(|s|, 1 ps)`.
fn rel(o: f64, s: f64) -> f64 {
    100.0 * (o - s) / s.abs().max(1.0)
}

/// What a stage is judged by: the largest of the four absolute errors in percent (driver delay,
/// driver slew, and the mean over the sinks of the wire delay and of the sink slew), and the
/// four.
fn stage_error(r: &Row) -> (f64, [f64; 4]) {
    let mean = |f: fn(&SinkRow) -> f64| {
        if r.sinks.is_empty() {
            0.0
        } else {
            r.sinks.iter().map(f).sum::<f64>() / r.sinks.len() as f64
        }
    };
    let e = [
        rel(r.ours_driver_delay, r.spice_driver_delay).abs(),
        rel(r.ours_driver_slew, r.spice_driver_slew).abs(),
        mean(|s| rel(s.ours_delay, s.spice_delay).abs()),
        mean(|s| rel(s.ours_slew, s.spice_slew).abs()),
    ];
    (e.iter().copied().fold(0.0, f64::max), e)
}

/// How many stages the report lists as the worst.
const WORST_STAGES: usize = 10;

/// The stages that failed, by class with the population they stand for, and each one with its
/// reason: a failed stage is part of the report, not dropped from it.
fn failed_text(rows: &[Row]) -> String {
    let failed: Vec<&Row> = rows.iter().filter(|r| r.status != "ok").collect();
    let mut s = String::new();
    let total = rows.len();
    let _ = writeln!(s, "failed stages: {} of {total} run", failed.len());
    let mut by: BTreeMap<Case, (usize, f64)> = BTreeMap::new();
    for r in &failed {
        let e = by.entry(r.stratum.case).or_default();
        e.0 += 1;
        e.1 += r.weight;
    }
    for (c, (n, w)) in by {
        let _ = writeln!(s, "  {c:?}: {n} stages, standing for {w:.0}");
    }
    for r in &failed {
        let _ = writeln!(
            s,
            "  FAILED {} ({:?}, weight {:.0}): {}",
            r.name,
            r.stratum.case,
            r.weight,
            r.reason.as_deref().unwrap_or("no reason")
        );
    }
    s
}

/// The worst stages by name, by the largest of their four errors.
fn worst_text(rows: &[Row]) -> String {
    let mut ok: Vec<(f64, [f64; 4], &Row)> = rows
        .iter()
        .filter(|r| r.status == "ok")
        .map(|r| {
            let (m, e) = stage_error(r);
            (m, e, r)
        })
        .collect();
    ok.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.2.name.cmp(&b.2.name)));
    let mut s = String::new();
    let _ = writeln!(
        s,
        "the {WORST_STAGES} worst stages by their largest absolute error in percent (driver delay, driver slew, mean wire delay, mean sink slew):"
    );
    for (_, e, r) in ok.iter().take(WORST_STAGES) {
        let _ = writeln!(
            s,
            "  {} [{:?}, {} sinks] {:.1} {:.1} {:.1} {:.1}",
            r.name,
            r.stratum.case,
            r.sinks.len(),
            e[0],
            e[1],
            e[2],
            e[3]
        );
    }
    s
}

/// How much of the delay on one capacitor of the total load a side loses to the resistance of
/// the net, in ps of the capacitor delay of SPICE: one minus the side's driver delay over the
/// same side's delay on the capacitor, times `spice_cap`. Each side is divided by its own
/// capacitor delay, so a difference between the tables and the netlist does not enter.
fn shield(driver: f64, cap: f64, spice_cap: f64) -> f64 {
    (1.0 - driver / cap) * spice_cap
}

/// `num / den`, or `n/a` when the denominator is no shielding at all.
fn ratio_text(num: f64, den: f64) -> String {
    if den.abs() < 1e-9 {
        "n/a".to_owned()
    } else {
        format!("{:.3}", num / den)
    }
}

/// The shielding tables of a run with `--ratio`: per class of load and over all, the shielding
/// of the driver delay in SPICE and the ratio of each arm of the timer's model to it; with
/// `--opensta` the same against `OpenSTA` on the tables of the kit library. Sums over the
/// stages, each counted as often as the stages it stands for.
fn shielding_text(rows: &[Row]) -> String {
    let mut s = String::new();
    let used: Vec<&Row> = rows
        .iter()
        .filter(|r| r.status == "ok" && r.weight > 0.0 && r.cap.is_some() && r.arms.is_some())
        .collect();
    let mut groups: BTreeMap<Case, Vec<&Row>> = BTreeMap::new();
    for r in &used {
        groups.entry(r.stratum.case).or_default().push(r);
    }
    let mut sets: Vec<(String, Vec<&Row>)> = groups
        .into_iter()
        .map(|(c, v)| (format!("{c:?}"), v))
        .collect();
    sets.push(("all".to_owned(), used));
    let _ = writeln!(
        s,
        "\nshielding of the driver delay by the resistance of the net: the delay on one capacitor \
         of the total load minus the delay on the net, each side against its own capacitor value, \
         in ps of the capacitor delay of SPICE. `ps` is the mean in SPICE, `%` its share of the \
         capacitor delay; the arms are the sum of the timer's model over the sum of SPICE."
    );
    let _ = writeln!(
        s,
        "{:<12} {:>5} {:>8} {:>9} {:>7} {:>9} {:>9}",
        "class", "n", "pop", "SPICE ps", "%", "waveform", "ceff"
    );
    for (name, set) in &sets {
        let (mut pop, mut sp, mut capsum, mut arm) = (0.0, 0.0, 0.0, [0.0_f64; 2]);
        for r in set {
            let (Some([cd, _, td, _]), Some(a)) = (r.cap, r.arms) else {
                continue;
            };
            pop += r.weight;
            capsum += r.weight * cd;
            sp += r.weight * (cd - r.spice_driver_delay);
            for (sum, own) in arm.iter_mut().zip(a) {
                *sum += r.weight * shield(own, td, cd);
            }
        }
        if set.is_empty() {
            continue;
        }
        let _ = writeln!(
            s,
            "{:<12} {:>5} {:>8.0} {:>9.3} {:>7.2} {:>9} {:>9}",
            name,
            set.len(),
            pop,
            sp / pop,
            100.0 * sp / capsum,
            ratio_text(arm[0], sp),
            ratio_text(arm[1], sp)
        );
    }
    if rows.iter().all(|r| r.sta.is_none()) {
        return s;
    }
    let _ = writeln!(
        s,
        "\nthe same against OpenSTA, both on the tables of the kit library: `ps` is the mean of \
         the driver delay of OpenSTA on one capacitor of the total load minus its driver delay \
         on the net, the arms are the sum of the timer's model (the table at the total load \
         minus the arm) over the sum of OpenSTA, `sta/SPICE` the sum of OpenSTA over the sum of \
         SPICE (each side against its own capacitor value)."
    );
    let _ = writeln!(
        s,
        "{:<12} {:>5} {:>8} {:>9} {:>9} {:>9} {:>9}",
        "class", "n", "pop", "sta ps", "waveform", "ceff", "sta/SPICE"
    );
    for (name, set) in &sets {
        let (mut n, mut pop, mut st, mut arm) = (0_usize, 0.0, 0.0, [0.0_f64; 2]);
        let (mut st_sp, mut sp) = (0.0, 0.0);
        for r in set {
            let (Some([cd, ..]), Some(o)) = (r.cap, &r.sta) else {
                continue;
            };
            let Some(sta_cap) = o.cap_delay else {
                continue;
            };
            n += 1;
            pop += r.weight;
            st += r.weight * (sta_cap - o.driver_delay);
            for (sum, own) in arm.iter_mut().zip(o.arms) {
                *sum += r.weight * (o.table_delay - own);
            }
            st_sp += r.weight * shield(o.driver_delay, sta_cap, cd);
            sp += r.weight * (cd - r.spice_driver_delay);
        }
        if n == 0 {
            continue;
        }
        let _ = writeln!(
            s,
            "{:<12} {:>5} {:>8.0} {:>9.3} {:>9} {:>9} {:>9}",
            name,
            n,
            pop,
            st / pop,
            ratio_text(arm[0], st),
            ratio_text(arm[1], st),
            ratio_text(st_sp, sp)
        );
    }
    let failed: Vec<&str> = rows.iter().filter_map(|r| r.sta_why.as_deref()).collect();
    if let Some(first) = failed.first() {
        let _ = writeln!(
            s,
            "OpenSTA gave no value for {} stages; the first: {first}",
            failed.len()
        );
    }
    s
}

/// The text of the tables: per class and over all (both weighted by the stratum of the draw,
/// so they describe the population of stages), then the worst-path stages as their own row.
fn report(rows: &[Row]) -> String {
    let mut s = String::new();
    let mut classes: BTreeMap<Case, Vec<&Row>> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.weight > 0.0) {
        classes.entry(r.stratum.case).or_default().push(r);
    }
    let all: Vec<&Row> = rows.iter().filter(|r| r.weight > 0.0).collect();
    let _ = writeln!(
        s,
        "ours against SPICE: signed bias (median), p95 and p99 of the absolute error, in percent \
         (relative to max(SPICE, 1 ps)); p95 and p99 in ps. Each value counts as often as the \
         stages it stands for (stratum size over stages drawn); n is the values run, pop the \
         population they stand for. `worst paths` is every stage on a worst path, unweighted. \
         `wire delay` and `sink slew` count every sink as often as its stage; the rows marked `/st` \
         share the weight of a stage over its sinks, so every stage counts once. mae is the mean \
         absolute error."
    );
    let _ = writeln!(
        s,
        "{:<14} {:<13} {:>5} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
        "class", "measure", "n", "pop", "bias%", "p95%", "p99%", "mae%", "p95ps", "p99ps", "maeps"
    );
    let mut groups: Vec<(String, Vec<&Row>, bool)> = classes
        .into_iter()
        .map(|(c, v)| (format!("{c:?}"), v, false))
        .collect();
    groups.push(("all".to_owned(), all, false));
    groups.push((
        "worst paths".to_owned(),
        rows.iter().filter(|r| r.worst).collect(),
        true,
    ));
    for (name, set, unweighted) in groups {
        if set.iter().all(|r| r.status != "ok") {
            // No value to count (a class with only failed stages is in the failed list below).
            continue;
        }
        for (m, e) in measures(&set, unweighted) {
            let _ = writeln!(
                s,
                "{:<14} {:<13} {:>5} {:>8.0} {:>+8.2} {:>8.2} {:>8.2} {:>8.2} {:>8.3} {:>8.3} {:>8.3}",
                name,
                m,
                e.n,
                e.weight,
                e.bias_pct,
                e.p95_pct,
                e.p99_pct,
                e.mae_pct,
                e.p95_ps,
                e.p99_ps,
                e.mae_ps
            );
        }
    }
    s.push('\n');
    s.push_str(&failed_text(rows));
    s.push('\n');
    s.push_str(&worst_text(rows));
    s
}

use std::fmt::Write as _;

/// The most stages listed under a worst-stage heading.
const WORST: usize = 20;

/// The command: the sample of a case, SPICE and the timer's model.
///
/// # Errors
/// A missing tool or input, or a run that cannot go on.
pub fn run(root: &Path, opts: &Options) -> Result<()> {
    let started = Instant::now();
    if opts.opensta && !opts.ratio {
        bail!("--opensta needs --ratio: its table compares the shielding of the driver delay");
    }
    let case_dir = opts.case.as_deref();
    let stem = case_dir
        .and_then(|c| c.file_name())
        .map_or_else(|| "check".to_owned(), |n| n.to_string_lossy().into_owned());
    let out = opts.out.clone().unwrap_or_else(|| {
        root.join(".scratch/timing/spice")
            .join(format!("{stem}-{:?}", opts.pdk).to_lowercase())
    });
    std::fs::create_dir_all(out.join("decks"))?;
    let out = out.canonicalize()?;
    let char_dir = opts.char_dir.clone().unwrap_or_else(|| {
        root.join(".scratch/timing/spice/char")
            .join(format!("{:?}", opts.pdk).to_lowercase())
    });
    let ngspice = PathBuf::from(
        std::env::var_os("SC_NGSPICE").context("SC_NGSPICE is not set (`nix develop .#ref`)")?,
    )
    .join("bin/ngspice");
    let pdk = Pdk::open(opts.pdk, &out)?;
    if opts.sclibs.is_empty() {
        bail!("give the compiled libraries of the kit with --sclib");
    }
    let names: Vec<String> = opts
        .sclibs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let set = LibSet::load("tt", &names).map_err(|e| anyhow::anyhow!("libraries: {e:?}"))?;
    let (lib, _) = PackedLib::build(&set).map_err(|e| anyhow::anyhow!("packed library: {e:?}"))?;
    let ctx = Ctx {
        pdk: &pdk,
        ngspice,
        dir: out.join("decks"),
        set: &set,
        lib: &lib,
        net_model: opts.net_model,
        sink_floor: opts.sink_floor,
        sta: sta_of(root, opts)?,
    };
    let cpu0 = cpu_seconds();
    if !opts.check_cells.is_empty() {
        let r = check_cells(&ctx, opts, &char_dir);
        println!(
            "wall {:.0} s, CPU {:.0} s",
            started.elapsed().as_secs_f64(),
            cpu_seconds() - cpu0
        );
        return r;
    }
    let case = case_dir.context("give --case")?;
    let CaseData {
        stages,
        loads,
        strata,
        left,
    } = read_case(
        root,
        case,
        opts.pdk,
        (&set, &lib),
        opts.jobs,
        opts.worst_paths,
        opts.scale_r,
    )?;
    let always: Vec<usize> = stages
        .iter()
        .enumerate()
        .filter(|(i, s)| s.worst && strata[*i].is_some())
        .map(|(i, _)| i)
        .collect();
    let picked = if opts.only.is_empty() {
        sample::pick(&strata, &always, opts.n, opts.seed)
    } else {
        only_picks(&stages, &strata, &opts.only)?
    };
    println!(
        "{} stages in the dump, {} usable, {} sampled ({} on the worst {} paths)",
        stages.len(),
        strata.iter().flatten().count(),
        picked.len(),
        always.len(),
        opts.worst_paths
    );
    for (why, n) in &left {
        println!("  left out: {n} x {why}");
    }
    // Characterisation (self mode).
    let mut tables = BTreeMap::new();
    let mut char_stats = CharStats::default();
    if opts.mode == Mode::SelfChar {
        let mut keys: Vec<Key> = picked.iter().map(|p| key_of(&stages[p.index])).collect();
        keys.sort();
        keys.dedup();
        let (t, st) = characterise(&ctx, &keys, &char_dir, opts.jobs)?;
        println!(
            "characterisation: {} arcs, {} from the cache, {} decks, {} retried",
            st.arcs, st.cached, st.decks, st.retried
        );
        for (k, why) in &st.failed {
            println!("  characterisation failed: {k} ({why})");
        }
        tables = t;
        char_stats = st;
    }
    let run = Run {
        ctx: &ctx,
        mode: opts.mode,
        seed: opts.seed,
        ratio: opts.ratio,
        tables: &tables,
        waves: if opts.save_waves {
            let w = out.join("waves");
            std::fs::create_dir_all(&w)?;
            Some(w)
        } else {
            None
        },
    };
    let done = AtomicUsize::new(0);
    let rows: Vec<Row> = par_map(&picked, opts.jobs, |_, p| {
        let i = p.index;
        // A picked stage has a stratum, which only a stage with a load has.
        let (Some(load), Some(stratum)) = (loads[i].as_ref().ok(), strata[i]) else {
            return None;
        };
        let r = stage_row(&run, *p, &stages[i], stratum, load);
        let d = done.fetch_add(1, Ordering::Relaxed) + 1;
        if d.is_multiple_of(100) {
            eprintln!("  {d} / {} stages", picked.len());
        }
        Some(r)
    })
    .into_iter()
    .flatten()
    .collect();
    let failed: Vec<&Row> = rows.iter().filter(|r| r.status != "ok").collect();
    let relaxed = rows
        .iter()
        .filter(|r| r.form == Some(Form::Relaxed))
        .count();
    let rerun_failed = rows.iter().filter(|r| r.rerun_failed).count();
    let cap_failed = rows.iter().filter(|r| r.cap_failed).count();
    let json = serde_json::to_string_pretty(&rows)?;
    std::fs::write(out.join("rows.json"), &json)?;
    let digest = char::hex(&Sha256::digest(json.as_bytes()));
    let mut text = report(&rows);
    let reruns: Vec<f64> = rows.iter().filter_map(|r| r.rerun_diff_ps).collect();
    let _ = writeln!(
        text,
        "\nstages run {}, failed {}, run in the relaxed form {} (after a run that did not converge); \
         re-runs failed {}, ratio runs failed {}",
        rows.len(),
        failed.len(),
        relaxed,
        rerun_failed,
        cap_failed
    );
    let mut why: BTreeMap<&str, usize> = BTreeMap::new();
    for r in &failed {
        *why.entry(r.reason.as_deref().unwrap_or("")).or_default() += 1;
    }
    for (w, n) in &why {
        let _ = writeln!(text, "  failed: {n} x {w}");
    }
    for r in failed.iter().take(WORST) {
        let _ = writeln!(
            text,
            "    {} ({})",
            r.name,
            r.reason.as_deref().unwrap_or("")
        );
    }
    let worst_rerun = reruns.iter().copied().fold(0.0, f64::max);
    let _ = writeln!(
        text,
        "re-run at a tenth of the step: {} stages, largest difference {worst_rerun:.4} ps",
        reruns.len()
    );
    if opts.ratio {
        let (mut d, mut s) = (Vec::new(), Vec::new());
        for r in rows.iter().filter(|r| r.status == "ok" && r.weight > 0.0) {
            if let Some([cd, cs, td, ts]) = r.cap {
                d.push((
                    r.ours_driver_delay / td,
                    r.spice_driver_delay / cd,
                    r.weight,
                ));
                s.push((r.ours_driver_slew / ts, r.spice_driver_slew / cs, r.weight));
            }
        }
        let (ed, es) = (errors(&d, 1e-9), errors(&s, 1e-9));
        let _ = writeln!(
            text,
            "ratio to one capacitor of the total load, ours against SPICE: driver delay bias {:+.2}% p95 {:.2}% p99 {:.2}%; driver slew bias {:+.2}% p95 {:.2}% p99 {:.2}%",
            ed.bias_pct, ed.p95_pct, ed.p99_pct, es.bias_pct, es.p95_pct, es.p99_pct
        );
    }
    if opts.ratio {
        text.push_str(&shielding_text(&rows));
    }
    let mut worst: Vec<&Row> = rows.iter().filter(|r| r.status == "ok").collect();
    worst.sort_by(|a, b| {
        let err = |r: &Row| (r.ours_driver_delay - r.spice_driver_delay).abs();
        err(b).total_cmp(&err(a))
    });
    let _ = writeln!(
        text,
        "\nthe {WORST} stages with the largest driver delay error:"
    );
    for r in worst.iter().take(WORST) {
        let _ = writeln!(
            text,
            "  {:<48} {:?} ours {:.2} SPICE {:.2} ps",
            r.name, r.stratum.case, r.ours_driver_delay, r.spice_driver_delay
        );
    }
    std::fs::write(out.join("summary.txt"), &text)?;
    println!("{text}");
    println!("digest {digest}");
    let wall = started.elapsed().as_secs_f64();
    let cpu = cpu_seconds() - cpu0;
    println!(
        "mode {:?}, {:?}, resistance scale {}, jobs {}, wall {wall:.0} s, CPU {cpu:.0} s, {:.1} decks/s, characterisation decks {}, load {}",
        opts.mode,
        opts.pdk,
        opts.scale_r,
        opts.jobs,
        (rows.len() + char_stats.decks) as f64 / wall.max(1e-9),
        char_stats.decks,
        load_average()
    );
    println!("wrote {}", out.join("rows.json").display());
    Ok(())
}

/// `OpenSTA` and its Liberty files when the run asks for it.
fn sta_of(root: &Path, opts: &Options) -> Result<Option<Sta>> {
    if !opts.opensta {
        return Ok(None);
    }
    Ok(Some(Sta {
        bin: PathBuf::from(
            std::env::var_os("SC_OPENSTA")
                .context("SC_OPENSTA is not set (`nix develop .#ref`)")?,
        )
        .join("bin/sta"),
        liberty: sta_libertys(root, opts.pdk)?,
    }))
}

/// The Liberty files `OpenSTA` reads for `pdk`: the file of the sky130 library, the plain
/// files of the ASAP7 kit (the same tables as its CCS files).
fn sta_libertys(root: &Path, pdk: Kind) -> Result<Vec<PathBuf>> {
    let dir = |v: &str| {
        std::env::var_os(v)
            .map(PathBuf::from)
            .with_context(|| format!("{v} is not set"))
    };
    match pdk {
        Kind::Sky130 => Ok(vec![
            dir("SC_SKY130_HD")?.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        ]),
        Kind::Asap7 => {
            let text = std::fs::read_to_string(root.join("bench/reference/synth.toml"))?;
            let e = crate::pulp::kit::entry(&text, crate::pulp::kit::Kit::ASAP7.entry_name())?;
            Ok(crate::pulp::kit::reference_libertys(&dir("SC_ASAP7")?, &e))
        }
    }
}

/// The stages of a case with the load and stratum of each.
struct CaseData {
    stages: Vec<Stage>,
    loads: Vec<std::result::Result<sample::Load, String>>,
    strata: Vec<Option<Stratum>>,
    /// Why stages of the dump are not stages, with their count.
    left: BTreeMap<String, usize>,
}

/// Reads the case folder `case` (`design.spef`, `paths.json`) into stages and their loads.
fn read_case(
    root: &Path,
    case: &Path,
    pdk: Kind,
    (set, lib): (&LibSet, &PackedLib),
    jobs: usize,
    worst_paths: usize,
    scale_r: f64,
) -> Result<CaseData> {
    let spef_path = case.join("design.spef");
    let spef_text =
        std::fs::read_to_string(&spef_path).with_context(|| spef_path.display().to_string())?;
    let spef = extract::read_spef(&spef_text, &spef_path.display().to_string())?;
    let cells = extract::sink_cells(&spef);
    let nets = extract::nets_of_grounded(&spef)?;
    let mut by_driver: BTreeMap<String, usize> = BTreeMap::new();
    for (i, n) in nets.iter().enumerate() {
        if let Some(d) = &n.driver {
            by_driver.insert(d.clone(), i);
        }
    }
    let paths = std::fs::read_to_string(case.join("paths.json"))
        .with_context(|| format!("{}/paths.json", case.display()))?;
    let (stages, mut left) = sample::from_dump(&paths, set, lib, worst_paths)?;
    let config = std::fs::read_to_string(root.join("bench/reference/synth.toml"))?;
    let kit = match pdk {
        Kind::Sky130 => crate::pulp::kit::Kit::SKY130,
        Kind::Asap7 => crate::pulp::kit::Kit::ASAP7,
    };
    let c_per_um = crate::pulp::kit_wire::kit_wire(&config, kit)?
        .signal
        .capacitance_ff_per_um;
    // The load and the stratum of every stage.
    let loads: Vec<std::result::Result<sample::Load, String>> = par_map(&stages, jobs, |_, s| {
        sample::load(s, &by_driver, &nets, &cells, set, lib, scale_r).map_err(|e| format!("{e:#}"))
    });
    let mut strata: Vec<Option<Stratum>> = Vec::new();
    for l in &loads {
        match l {
            Ok(l) => strata.push(Some(Stratum::of(
                l.case,
                l.net.sinks.len(),
                l.net.wire_total(),
                c_per_um,
            ))),
            Err(e) => {
                let why = if e.starts_with("no net driven") {
                    "driver pin without a net in the SPEF"
                } else {
                    "load not usable"
                };
                *left.entry(why.to_owned()).or_default() += 1;
                strata.push(None);
            }
        }
    }
    Ok(CaseData {
        stages,
        loads,
        strata,
        left,
    })
}

/// The measures that `--rescore` compares, with the part of a row each reads.
const BIT_FIELDS: [&str; 5] = [
    "c_eff",
    "driver delay",
    "driver slew",
    "wire delay",
    "sink slew",
];

/// Which of the `BIT_FIELDS` differ in a bit between two rows of the same stage.
fn bit_diff(a: &Row, b: &Row) -> [bool; 5] {
    let ne = |x: f64, y: f64| x.to_bits() != y.to_bits();
    let sinks = |f: fn(&SinkRow) -> f64| a.sinks.iter().zip(&b.sinks).any(|(x, y)| ne(f(x), f(y)));
    [
        ne(a.c_eff, b.c_eff),
        ne(a.ours_driver_delay, b.ours_driver_delay),
        ne(a.ours_driver_slew, b.ours_driver_slew),
        sinks(|s| s.ours_delay),
        sinks(|s| s.ours_slew),
    ]
}

/// The groups of `report`: per class, all, and the worst paths.
fn groups(rows: &[Row]) -> Vec<(String, Vec<&Row>, bool)> {
    let mut classes: BTreeMap<Case, Vec<&Row>> = BTreeMap::new();
    for r in rows.iter().filter(|r| r.weight > 0.0) {
        classes.entry(r.stratum.case).or_default().push(r);
    }
    let mut g: Vec<(String, Vec<&Row>, bool)> = classes
        .into_iter()
        .map(|(c, v)| (format!("{c:?}"), v, false))
        .collect();
    g.push((
        "all".to_owned(),
        rows.iter().filter(|r| r.weight > 0.0).collect(),
        false,
    ));
    g.push((
        "worst paths".to_owned(),
        rows.iter().filter(|r| r.worst).collect(),
        true,
    ));
    g
}

/// `--rescore DIR`: the stages of a finished run (`DIR/rows.json`) with the timer's model of
/// this build in place of the stored one. SPICE is read from the rows, the tables of the `self`
/// mode from the characterisation cache; nothing is simulated. A stage whose arc is not in the
/// cache is listed and dropped from both sides. The text goes to `<out>/rescore.txt`.
///
/// # Errors
/// A missing tool variable or input, or rows that do not belong to the case.
pub fn rescore(root: &Path, opts: &Options, dir: &Path) -> Result<()> {
    let case = opts.case.as_deref().context("give --case")?;
    let out = opts
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/rescore"));
    std::fs::create_dir_all(out.join("decks"))?;
    let out = out.canonicalize()?;
    let char_dir = opts.char_dir.clone().unwrap_or_else(|| {
        root.join(".scratch/timing/spice/char")
            .join(format!("{:?}", opts.pdk).to_lowercase())
    });
    // The simulator path is part of the cache digest; it is not run.
    let ngspice = PathBuf::from(
        std::env::var_os("SC_NGSPICE").context("SC_NGSPICE is not set (`nix develop .#ref`)")?,
    )
    .join("bin/ngspice");
    let pdk = Pdk::open(opts.pdk, &out)?;
    if opts.sclibs.is_empty() {
        bail!("give the compiled libraries of the kit with --sclib");
    }
    let names: Vec<String> = opts
        .sclibs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let set = LibSet::load("tt", &names).map_err(|e| anyhow::anyhow!("libraries: {e:?}"))?;
    let (lib, _) = PackedLib::build(&set).map_err(|e| anyhow::anyhow!("packed library: {e:?}"))?;
    let ctx = Ctx {
        pdk: &pdk,
        ngspice,
        dir: out.join("decks"),
        set: &set,
        lib: &lib,
        net_model: opts.net_model,
        sink_floor: opts.sink_floor,
        sta: sta_of(root, opts)?,
    };
    if dir.canonicalize()? == out {
        bail!("--out is the folder of the stored run: the rescore would replace its rows.json");
    }
    let text = std::fs::read_to_string(dir.join("rows.json"))
        .with_context(|| format!("{}/rows.json", dir.display()))?;
    let stored: Vec<Row> = serde_json::from_str(&text).context("rows.json")?;
    let cd = read_case(
        root,
        case,
        opts.pdk,
        (&set, &lib),
        opts.jobs,
        opts.worst_paths,
        opts.scale_r,
    )?;
    let simulator = ctx.ngspice.display().to_string();
    // The decks of the stored run name its folder.
    let (here, there) = (
        out.display().to_string(),
        dir.canonicalize()?.display().to_string(),
    );
    let mut tables: BTreeMap<Key, Table> = BTreeMap::new();
    let mut missing: std::collections::BTreeSet<Key> = std::collections::BTreeSet::new();
    let ok: Vec<&Row> = stored.iter().filter(|r| r.status == "ok").collect();
    for r in &ok {
        let stage = cd.stages.get(r.index).context("a row outside the case")?;
        if stage.name() != r.name {
            bail!(
                "row {} is `{}`, the case has `{}`",
                r.index,
                r.name,
                stage.name()
            );
        }
        let key = key_of(stage);
        if opts.mode == Mode::Lib || tables.contains_key(&key) || missing.contains(&key) {
            continue;
        }
        let t = todo_of(&ctx, &key, &simulator, Some((&here, &there)))?;
        match char::read(&char_dir, &t.digest) {
            Some(table) => {
                tables.insert(key, table);
            }
            None => {
                missing.insert(key);
            }
        }
    }
    let mut old: Vec<Row> = Vec::new();
    let mut new: Vec<Row> = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    let mut arcs: Vec<usize> = Vec::new();
    let mut stage_extrapolated: Vec<Vec<&'static str>> = Vec::new();
    let mut extrapolations: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut fallback_reasons: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut stage_fallbacks: Vec<Option<(&'static str, Option<&'static str>)>> = Vec::new();
    let mut fallbacks: BTreeMap<&'static str, usize> = BTreeMap::new();
    let mut fallback_by_class: BTreeMap<(Case, &'static str), usize> = BTreeMap::new();
    for r in &ok {
        let stage = &cd.stages[r.index];
        let key = key_of(stage);
        let Ok(load) = &cd.loads[r.index] else {
            dropped.push(format!("{} (load not usable)", r.name));
            continue;
        };
        let ac = ctx.arc_ctx(&stage.cell, &stage.from, &stage.to)?;
        let patched;
        let used: &PackedLib = if opts.mode == Mode::Lib {
            &lib
        } else {
            let Some(table) = tables.get(&key) else {
                dropped.push(format!("{} (no cached arc {})", r.name, key.text()));
                continue;
            };
            patched = char::patch(&lib, ac.arc, stage.out_edge(), table, &ac.out_thr)?;
            &patched
        };
        let o = ours(&ctx, opts.net_model, used, stage, load, ac.arc)?;
        for &code in &o.extrapolated {
            *extrapolations.entry(code).or_default() += 1;
            *fallback_by_class.entry((r.stratum.case, code)).or_default() += 1;
        }
        if let Some(code) = o.fallback {
            *fallbacks.entry(code).or_default() += 1;
            if let Some(why) = o.reason {
                *fallback_reasons.entry(why).or_default() += 1;
            }
            *fallback_by_class.entry((r.stratum.case, code)).or_default() += 1;
        }
        if o.sinks.len() != r.sinks.len() {
            bail!(
                "{}: {} sinks stored, {} now",
                r.name,
                r.sinks.len(),
                o.sinks.len()
            );
        }
        let mut n = (*r).clone();
        n.c_eff = o.c_eff;
        n.ours_driver_delay = o.driver_delay;
        n.ours_driver_slew = o.driver_slew;
        n.arms = Some(arms(&ctx, used, stage, load, ac.arc)?);
        if let Some(sta) = &mut n.sta {
            sta.arms = arms(&ctx, &lib, stage, load, ac.arc)?;
        }
        for (s, v) in n.sinks.iter_mut().zip(&o.sinks) {
            s.ours_delay = v.0;
            s.ours_slew = v.1;
        }
        old.push((*r).clone());
        new.push(n);
        arcs.push(ac.arc);
        stage_fallbacks.push(o.fallback.map(|c| (c, o.reason)));
        stage_extrapolated.push(o.extrapolated);
    }
    // `--opensta`: the stages of the stored run in `OpenSTA`, which needs no simulation.
    if let Some(sta) = &ctx.sta {
        let timed = par_map(&arcs, opts.jobs, |i, &arc| {
            let r = &new[i];
            let stage = &cd.stages[r.index];
            let load = cd.loads[r.index]
                .as_ref()
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            sta_row(&ctx, sta, &format!("s{}", r.index), stage, load, arc)
        });
        for (n, t) in new.iter_mut().zip(timed) {
            match t {
                Ok(row) => (n.sta, n.sta_why) = (Some(row), None),
                Err(e) => (n.sta, n.sta_why) = (None, Some(format!("{e:#}"))),
            }
        }
    }
    let mut s = String::new();
    let _ = writeln!(
        s,
        "rescore of {}: {} ok stages stored, {} rescored, {} dropped (no cached arc)",
        dir.display(),
        ok.len(),
        new.len(),
        dropped.len()
    );
    for d in &dropped {
        let _ = writeln!(s, "  dropped: {d}");
    }
    let _ = writeln!(
        s,
        "\nstored model | this build, both against the stored SPICE (percent; d mae is this build minus stored, in percentage points)"
    );
    let _ = writeln!(
        s,
        "{:<12} {:<13} {:>5} {:>7} {:>7} {:>7} | {:>7} {:>7} {:>7} | {:>7}",
        "class", "measure", "n", "bias", "p95", "mae", "bias", "p95", "mae", "d mae"
    );
    let (go, gn) = (groups(&old), groups(&new));
    for ((name, a, unw), (_, b, _)) in go.iter().zip(&gn) {
        if a.is_empty() {
            continue;
        }
        for ((m, x), (_, y)) in measures(a, *unw).into_iter().zip(measures(b, *unw)) {
            let _ = writeln!(
                s,
                "{:<12} {:<13} {:>5} {:>+7.2} {:>7.2} {:>7.3} | {:>+7.2} {:>7.2} {:>7.3} | {:>+7.3}",
                name,
                m,
                x.n,
                x.bias_pct,
                x.p95_pct,
                x.mae_pct,
                y.bias_pct,
                y.p95_pct,
                y.mae_pct,
                y.mae_pct - x.mae_pct
            );
        }
    }
    if opts.net_model == NetModel::Waveform {
        let _ = writeln!(
            s,
            "\nnet model {:?}, fallbacks to the tables:",
            opts.net_model
        );
        if fallbacks.is_empty() {
            let _ = writeln!(s, "  none");
        }
        for (code, n) in &fallbacks {
            let _ = writeln!(s, "  {code}: {n} of {} stages", new.len());
        }
        for (code, n) in &extrapolations {
            let _ = writeln!(
                s,
                "  {code}: {n} of {} stages (continued, not a fallback)",
                new.len()
            );
        }
        for (why, n) in &fallback_reasons {
            let _ = writeln!(s, "    TIM0431, {why}: {n}");
        }
        for ((c, code), n) in &fallback_by_class {
            let _ = writeln!(s, "    {c:?} {code}: {n}");
        }
    }
    s.push_str(&shielding_text(&new));
    let _ = writeln!(s, "\nrows that differ in a bit, by class");
    let mut by: BTreeMap<Case, (usize, usize, [usize; 5])> = BTreeMap::new();
    for (a, b) in old.iter().zip(&new) {
        let e = by.entry(a.stratum.case).or_default();
        e.0 += 1;
        let d = bit_diff(a, b);
        e.1 += usize::from(d.iter().any(|x| *x));
        for (k, x) in d.iter().enumerate() {
            e.2[k] += usize::from(*x);
        }
    }
    let _ = writeln!(
        s,
        "{:<12} {:>6} {:>8}  per measure: {}",
        "class",
        "rows",
        "differ",
        BIT_FIELDS.join(" / ")
    );
    for (c, (n, d, f)) in by {
        let _ = writeln!(s, "{:<12} {n:>6} {d:>8}  {f:?}", format!("{c:?}"));
    }
    if opts.net_model == NetModel::Waveform {
        // The rows of the waveform model with the fallback of each, for the stages one by one.
        let rows: Vec<serde_json::Value> = new
            .iter()
            .zip(stage_fallbacks.iter().zip(&stage_extrapolated))
            .map(|(r, (f, x))| {
                serde_json::json!({
                    "name": r.name,
                    "fallback": f,
                    "extrapolated": x,
                    "spice_driver_slew": r.spice_driver_slew,
                    "ours_driver_slew": r.ours_driver_slew,
                    "spice_driver_delay": r.spice_driver_delay,
                    "ours_driver_delay": r.ours_driver_delay,
                })
            })
            .collect();
        std::fs::write(
            out.join("rescore-stages.json"),
            serde_json::to_string_pretty(&rows)?,
        )?;
    }
    // The rows of this build, in the form of a run, so the folder can be rescored itself.
    std::fs::write(out.join("rows.json"), serde_json::to_string_pretty(&new)?)?;
    std::fs::write(out.join("rescore.txt"), &s)?;
    println!("{s}");
    println!("wrote {}", out.join("rescore.txt").display());
    Ok(())
}

/// The picks of `--only`: every stage with one of the names, weight 1. A name that no usable
/// stage has is an error.
fn only_picks(
    stages: &[Stage],
    strata: &[Option<Stratum>],
    names: &[String],
) -> Result<Vec<sample::Pick>> {
    let mut picks: Vec<sample::Pick> = Vec::new();
    for n in names {
        let found: Vec<usize> = stages
            .iter()
            .enumerate()
            .filter(|(i, s)| strata[*i].is_some() && s.name() == *n)
            .map(|(i, _)| i)
            .collect();
        if found.is_empty() {
            bail!("--only: no usable stage is named `{n}`");
        }
        for index in found {
            if !picks.iter().any(|p| p.index == index) {
                picks.push(sample::Pick {
                    index,
                    weight: 1.0,
                    worst: false,
                });
            }
        }
    }
    Ok(picks)
}

/// The CPU seconds of this process and its waited children.
fn cpu_seconds() -> f64 {
    use nix::sys::resource::{UsageWho, getrusage};
    use nix::sys::time::TimeValLike;
    #[allow(
        clippy::cast_precision_loss,
        reason = "microseconds of a run: far below 2^53"
    )]
    let t = |u: nix::sys::resource::Usage| {
        let (a, b) = (u.user_time(), u.system_time());
        (a.num_microseconds() + b.num_microseconds()) as f64 * 1e-6
    };
    getrusage(UsageWho::RUSAGE_SELF).map_or(0.0, t)
        + getrusage(UsageWho::RUSAGE_CHILDREN).map_or(0.0, t)
}

/// The first field of `/proc/loadavg`.
fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next().map(str::to_owned))
        .unwrap_or_default()
}

/// The limit of the cell check in `self` mode at the grid points, in percent.
const SELF_GATE_PCT: f64 = 0.5;

/// Cells on capacitors, SPICE against the tables: at the index points in `lib` mode (the
/// kit's own error), at the middle of the grid cells in `self` mode (interpolation only).
fn check_cells(ctx: &Ctx<'_>, opts: &Options, char_dir: &Path) -> Result<()> {
    let correlate = calc(DelayMode::Correlate);
    // One arc per cell and input edge.
    let mut keys: Vec<(Key, ArcCtx)> = Vec::new();
    for cell in &opts.check_cells {
        let id = ctx
            .set
            .cell(cell)
            .with_context(|| format!("no cell {cell} in the libraries"))?;
        let pins = ctx.lib.pins_of(id);
        let first = ctx
            .lib
            .arcs_of(id)
            .iter()
            .find(|a| {
                pins[usize::from(a.to_pin)].func.is_some() && a.delay.iter().any(Option::is_some)
            })
            .with_context(|| format!("{cell} has no combinational arc"))?;
        let (from, to) = (
            pins[usize::from(first.from_pin)].name.clone(),
            pins[usize::from(first.to_pin)].name.clone(),
        );
        for in_rise in [true, false] {
            let in_rf = if in_rise { Rf::Rise } else { Rf::Fall };
            let Some(&out) = out_edges(first.sense, in_rf).first() else {
                continue;
            };
            let out_rise = out == Rf::Rise;
            let side = sample::sensitise(ctx.set, ctx.lib, cell, &from, &to, in_rise, out_rise)
                .map_err(|e| anyhow::anyhow!("{cell}: {e}"))?;
            let key = Key {
                cell: cell.clone(),
                from: from.clone(),
                to: to.clone(),
                in_rise,
                out_rise,
                side,
            };
            let ac = ctx.arc_ctx(cell, &from, &to)?;
            keys.push((key, ac));
        }
    }
    let plain: Vec<Key> = keys.iter().map(|(k, _)| k.clone()).collect();
    let tables = if opts.mode == Mode::SelfChar {
        let (t, st) = characterise(ctx, &plain, char_dir, opts.jobs)?;
        println!(
            "characterisation: {} arcs, {} cached, {} decks",
            st.arcs, st.cached, st.decks
        );
        t
    } else {
        BTreeMap::new()
    };
    // Points: three input slews and four loads of the grid; in self mode the middle of cells.
    let mut tasks: Vec<(usize, f64, f64, bool)> = Vec::new();
    for (k, (key, ac)) in keys.iter().enumerate() {
        let out = if key.out_rise { Rf::Rise } else { Rf::Fall };
        let (s, l) = char::axes(ctx.lib, ac.arc, out)?;
        // The index points of the plan: slews 10, 40, 160 ps (indices 1, 3, 5) and four loads
        // (0, 2, 4, 6) are gated. Lib mode also lists the shortest and the longest slew, `self`
        // mode the middle of the next grid cell (the interpolation of the table); those are
        // not gated: the card is of another version than the module, and a 7 x 7 grid
        // interpolates a delay that is not bilinear.
        let n_s = s.len().min(6);
        let at = |v: &[f64], i: usize, mid: bool| -> f64 {
            let i = i.min(v.len() - 1 - usize::from(mid));
            if mid {
                f64::midpoint(v[i], v[i + 1])
            } else {
                v[i]
            }
        };
        let mut points: Vec<(f64, f64, bool)> = Vec::new();
        for si in [1, 3, 5] {
            for li in [0, 2, 4, 6] {
                points.push((at(&s, si.min(n_s - 1), false), at(&l, li, false), true));
                if opts.mode == Mode::SelfChar {
                    points.push((at(&s, si.min(n_s - 1), true), at(&l, li, true), false));
                }
            }
        }
        if opts.mode == Mode::Lib {
            for si in [0, s.len() - 1] {
                for li in [0, 2, 4, 6] {
                    points.push((at(&s, si, false), at(&l, li, false), false));
                }
            }
        }
        for (sv, lv, gated) in points {
            tasks.push((k, sv, lv, gated));
        }
    }
    let res = par_map(
        &tasks,
        opts.jobs,
        |n, &(k, slew, load, _)| -> Result<(f64, f64, f64, f64)> {
            let (key, ac) = &keys[k];
            let out = if key.out_rise { Rf::Rise } else { Rf::Fall };
            let patched;
            let lib: &PackedLib = if opts.mode == Mode::SelfChar {
                patched = char::patch(ctx.lib, ac.arc, out, &tables[key], &ac.out_thr)?;
                &patched
            } else {
                ctx.lib
            };
            let t = correlate
                .arc(lib, &lib.arcs[ac.arc], slew, load, out)
                .context("no table")?;
            let mk = ac.deck(
                ctx.pdk,
                key,
                format!("check {} {slew} {load}", key.text()),
                slew,
                Probe::capacitor(load, 2.0 * (t.delay + t.slew) + 50.0, ac.out_thr),
                None,
            );
            let (c, _) = simulate(ctx, &format!("k{n}"), &mk, 1.0, Form::Normal, true)?;
            Ok((c[0].t, t.delay, c[0].slew, t.slew))
        },
    );
    let mut worst = 0.0_f64;
    println!(
        "{:<44} {:>7} {:>8} | {:>8} {:>8} {:>7} {:>7} | {:>8} {:>8} {:>7} {:>7}",
        "arc",
        "slew",
        "load",
        "d spice",
        "d table",
        "err%",
        "err ps",
        "s spice",
        "s table",
        "err%",
        "err ps"
    );
    let mut worst_all = 0.0_f64;
    let (mut sum, mut count) = (0.0_f64, 0_usize);
    for ((k, slew, load, gated), r) in tasks.iter().zip(res) {
        let (ds, dt, ss, st) = r?;
        // A delay near zero (a slow input on a small load) has no useful relative error: the
        // denominator is at least 10 ps.
        let (ed, es) = (
            100.0 * (ds - dt) / dt.abs().max(10.0),
            100.0 * (ss - st) / st.abs().max(10.0),
        );
        worst_all = worst_all.max(ed.abs()).max(es.abs());
        if *gated {
            worst = worst.max(ed.abs()).max(es.abs());
            sum += ed.abs() + es.abs();
            count += 2;
        }
        println!(
            "{:<44} {:>7.2} {:>8.2} | {:>8.2} {:>8.2} {:>+7.2} {:>+7.2} | {:>8.2} {:>8.2} {:>+7.2} {:>+7.2}{}",
            keys[*k].0.text().chars().take(44).collect::<String>(),
            slew,
            load,
            ds,
            dt,
            ed,
            ds - dt,
            ss,
            st,
            es,
            ss - st,
            if *gated {
                ""
            } else {
                "  (not listed in the summary)"
            }
        );
    }
    if opts.mode == Mode::SelfChar {
        // The characterised tables must give back SPICE at the grid points: a check of the
        // harness, not of a kit.
        println!(
            "largest error at the grid points {worst:.2} percent (limit {SELF_GATE_PCT} percent); \
             between the points, the interpolation of the 7 x 7 tables: largest {worst_all:.2} percent"
        );
        if worst > SELF_GATE_PCT {
            bail!("the characterised tables do not reproduce SPICE at the grid points");
        }
    } else {
        // The kit's own fidelity against its Liberty tables: reported, never a gate.
        println!(
            "kit fidelity (SPICE against the Liberty tables, {:?}): at the index points of the plan \
             mean {:.2} percent, largest {worst:.2} percent; at every point listed largest {worst_all:.2} percent",
            opts.pdk,
            sum / count.max(1) as f64
        );
    }
    Ok(())
}

/// Writes the case folder `out` for the placed DEF: our SPEF and the path dump of the timer.
///
/// # Errors
/// An input is missing or the flow fails.
pub fn prepare_case(
    root: &Path,
    pdk: Kind,
    def: &Path,
    sdc: &Path,
    sclibs: &[PathBuf],
    out: &Path,
    propagated: bool,
) -> Result<()> {
    let config = std::fs::read_to_string(root.join("bench/reference/synth.toml"))?;
    let kit = match pdk {
        Kind::Sky130 => crate::pulp::kit::Kit::SKY130,
        Kind::Asap7 => crate::pulp::kit::Kit::ASAP7,
    };
    let wire = crate::pulp::kit_wire::kit_wire(&config, kit)?;
    super::case::write(&super::case::Options {
        def: def.to_owned(),
        sdc: sdc.to_owned(),
        sclibs: sclibs.to_vec(),
        out: out.to_owned(),
        propagated,
        wire,
    })
}

/// The compiled libraries of the kit: those given, or built with the `siliconcraft` binary
/// `siliconcraft` (default `target/release/siliconcraft`) into `out/designs/`. The ASAP7 kit lists
/// the CCS files, so its library carries the current waveforms.
///
/// # Errors
/// The build fails.
pub fn libs(root: &Path, pdk: Kind, given: &[PathBuf], sc: Option<&Path>) -> Result<Vec<PathBuf>> {
    if !given.is_empty() {
        return Ok(given.to_vec());
    }
    let kit = match pdk {
        Kind::Sky130 => crate::pulp::kit::Kit::SKY130,
        Kind::Asap7 => crate::pulp::kit::Kit::ASAP7,
    };
    let sc = sc.map_or_else(|| root.join("target/release/siliconcraft"), Path::to_owned);
    Ok(crate::pulp::kit::prepare(root, kit, &sc)?.sclibs)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A row of a file from before the weights, the worst paths and the failed flags reads with
    /// the weight 1 and no worst-path mark.
    #[test]
    fn a_row_from_before_the_weights_reads_with_weight_one() {
        let text = r#"{"index": 2, "name": "g11/Y Af>f", "cell": "BUFx2_ASAP7_75t_R",
            "stratum": {"case": "Shield1", "fanout": 1, "length": 1}, "in_slew_ps": 8.9,
            "c_total_ff": 7.0, "rd_kohm": 1.1, "status": "ok", "reason": null, "retried": false,
            "spice_driver_delay": 30.6, "spice_driver_slew": 29.5, "ours_driver_delay": 29.6,
            "ours_driver_slew": 28.3, "c_eff": 6.6, "sinks": [], "cap": null,
            "rerun_diff_ps": null}"#;
        let r: Row = serde_json::from_str(text).unwrap();
        assert_eq!(r.weight, 1.0);
        assert!(!r.worst && !r.cap_failed && !r.rerun_failed);
        assert_eq!(r.stratum.case, Case::Shield1);
        // A new field that is absent still fails: the defaults cover only these four.
        let broken = text.replace("\"c_eff\": 6.6,", "");
        assert!(serde_json::from_str::<Row>(&broken).is_err());
    }

    #[test]
    fn the_results_of_the_runner_are_in_item_order_at_any_job_count() {
        let items: Vec<u64> = (0..200).collect();
        let a = par_map(&items, 1, |i, v| (i as u64) * 1000 + v * 3);
        let b = par_map(&items, 7, |i, v| (i as u64) * 1000 + v * 3);
        assert_eq!(a, b);
        assert_eq!(a[5], 5015);
    }

    #[test]
    fn the_error_statistics_have_a_signed_bias_and_absolute_tails() {
        // Ours 10 percent high on every value: bias +10, p95 = p99 = 10.
        let t: Vec<(f64, f64, f64)> = (1..=100)
            .map(|i| (1.1 * f64::from(i) * 10.0, f64::from(i) * 10.0, 1.0))
            .collect();
        let e = errors(&t, 1.0);
        assert_eq!(e.n, 100);
        assert!((e.bias_pct - 10.0).abs() < 1e-9 && (e.p95_pct - 10.0).abs() < 1e-9);
        assert!((e.p99_ps - 99.0).abs() < 1.5, "{}", e.p99_ps);
        // The floor keeps a tiny reference from giving a huge relative error.
        let e = errors(&[(1.5, 0.001, 1.0)], 1.0);
        assert!((e.p95_pct - 149.9).abs() < 1e-6, "{}", e.p95_pct);
    }

    /// A row of a class with `n` sinks whose ours values are `ours` times SPICE's (100 ps).
    fn row(name: &str, case: Case, n: usize, ours: f64, status: &str) -> Row {
        Row {
            index: 0,
            name: name.to_owned(),
            cell: "INVx1".to_owned(),
            stratum: Stratum {
                case,
                fanout: 0,
                length: 0,
            },
            in_slew_ps: 10.0,
            c_total_ff: 1.0,
            rd_kohm: 1.0,
            status: status.to_owned(),
            reason: (status != "ok").then(|| "no characterisation of X".to_owned()),
            form: None,
            weight: 1.0,
            worst: false,
            spice_driver_delay: 100.0,
            spice_driver_slew: 100.0,
            ours_driver_delay: 100.0 * ours,
            ours_driver_slew: 100.0 * ours,
            c_eff: 1.0,
            sinks: (0..n)
                .map(|k| SinkRow {
                    name: format!("p{k}"),
                    spice_delay: 100.0,
                    spice_slew: 100.0,
                    ours_delay: 100.0 * ours,
                    ours_slew: 100.0 * ours,
                })
                .collect(),
            cap: None,
            cap_failed: false,
            rerun_diff_ps: None,
            rerun_failed: false,
            arms: None,
            sta: None,
            sta_why: None,
        }
    }

    /// Per class the arms are the sum of the timer's shielding over the sum of SPICE's, each
    /// side against its own capacitor delay and each stage as often as it stands for; a stage
    /// without a capacitor run is not counted.
    #[test]
    fn the_shielding_table_has_the_ratio_of_each_arm_per_class() {
        // SPICE: 100 ps on the capacitor, 90 on the net: 10 ps of shielding. The tables are
        // twice the netlist (200 ps): the waveform at 176 shields 12 %, the tables at 184
        // shield 8 %.
        let mut a = row("a", Case::Shield1, 1, 1.0, "ok");
        a.spice_driver_delay = 90.0;
        a.cap = Some([100.0, 100.0, 200.0, 100.0]);
        a.arms = Some([176.0, 184.0]);
        // A second stage with three times the weight and no shielding on either side but 4 ps
        // of the waveform arm.
        let mut b = row("b", Case::Shield1, 1, 1.0, "ok");
        b.weight = 3.0;
        b.cap = Some([100.0, 100.0, 100.0, 100.0]);
        b.arms = Some([96.0, 100.0]);
        // Not counted: no capacitor run.
        let mut c = row("c", Case::Shield1, 1, 1.0, "ok");
        c.spice_driver_delay = 50.0;
        c.arms = Some([50.0, 50.0]);
        let mut d = row("d", Case::Capacitive, 1, 1.0, "ok");
        d.cap = Some([100.0, 100.0, 100.0, 100.0]);
        d.arms = Some([100.0, 100.0]);
        let text = shielding_text(&[a, b, c, d]);
        let line = |name: &str| -> Vec<String> {
            text.lines()
                .find(|l| l.starts_with(name))
                .unwrap_or_else(|| panic!("no line {name} in {text}"))
                .split_whitespace()
                .map(str::to_owned)
                .collect()
        };
        // n 2, pop 4, mean 10 / 4 ps, 10 of 400 ps, waveform (12 + 3 * 4) / 10, ceff 8 / 10.
        assert_eq!(
            line("Shield1"),
            ["Shield1", "2", "4", "2.500", "2.50", "2.400", "0.800"]
        );
        // No shielding in SPICE: no ratio.
        assert_eq!(
            line("Capacitive"),
            ["Capacitive", "1", "1", "0.000", "0.00", "n/a", "n/a"]
        );
        assert!(!text.contains("OpenSTA"), "{text}");
    }

    /// With `OpenSTA` the second table compares on the tables of the kit library, and says how
    /// many stages the tool gave no value for.
    #[test]
    fn the_shielding_table_against_opensta_reads_the_kit_tables() {
        let mut a = row("a", Case::Shield01, 1, 1.0, "ok");
        a.spice_driver_delay = 95.0;
        a.cap = Some([100.0, 100.0, 100.0, 100.0]);
        a.arms = Some([95.0, 95.0]);
        // OpenSTA has 202 ps on the capacitor where the table of the timer has 200.
        a.sta = Some(StaRow {
            driver_delay: 194.0,
            cap_delay: Some(202.0),
            table_delay: 200.0,
            arms: [188.0, 190.0],
        });
        let mut b = row("b", Case::Shield01, 1, 1.0, "ok");
        b.cap = Some([100.0, 100.0, 100.0, 100.0]);
        b.arms = Some([100.0, 100.0]);
        b.sta_why = Some("b: OpenSTA: Warning: x".to_owned());
        let text = shielding_text(&[a, b]);
        let sta = text
            .split("the same against OpenSTA")
            .nth(1)
            .unwrap_or_else(|| panic!("no second table in {text}"));
        let line: Vec<&str> = sta
            .lines()
            .find(|l| l.starts_with("Shield01"))
            .unwrap()
            .split_whitespace()
            .collect();
        // One stage: 8 ps in OpenSTA against its own capacitor, the arms 12 / 8 and 10 / 8
        // against their table, OpenSTA 8 / 202 of 100 ps over the 5 ps of SPICE.
        assert_eq!(
            line,
            ["Shield01", "1", "1", "8.000", "1.500", "1.250", "0.792"]
        );
        assert!(
            sta.contains("OpenSTA gave no value for 1 stages; the first: b: OpenSTA: Warning: x"),
            "{sta}"
        );
    }

    fn stat<'a>(m: &'a [(&'static str, Stat)], name: &str) -> &'a Stat {
        &m.iter().find(|(n, _)| *n == name).expect("measure").1
    }

    #[test]
    fn one_big_net_decides_the_sink_weighted_median_and_not_the_stage_weighted_one() {
        // One stage of 100 sinks 10 percent high and nine exact stages of one sink.
        let mut rows = vec![row("big", Case::Shield1, 100, 1.1, "ok")];
        for k in 0..9 {
            rows.push(row(&format!("small{k}"), Case::Shield1, 1, 1.0, "ok"));
        }
        let refs: Vec<&Row> = rows.iter().collect();
        let m = measures(&refs, false);
        assert!((stat(&m, "wire delay").bias_pct - 10.0).abs() < 1e-9);
        assert!(stat(&m, "wire dly /st").bias_pct.abs() < 1e-9);
        assert!((stat(&m, "sink slew").bias_pct - 10.0).abs() < 1e-9);
        assert!(stat(&m, "sink slew/st").bias_pct.abs() < 1e-9);
        // Every stage counts once in the stage-weighted rows.
        assert!((stat(&m, "wire dly /st").weight - 10.0).abs() < 1e-9);
        assert!((stat(&m, "wire delay").weight - 109.0).abs() < 1e-9);
    }

    #[test]
    fn the_mean_absolute_error_is_weighted_and_per_class() {
        // Two stages 10 and 30 percent off with weights 3 and 1: mean 15 percent, 15 ps.
        let mut a = row("a", Case::Shield1, 1, 1.1, "ok");
        a.weight = 3.0;
        let mut b = row("b", Case::Shield1, 1, 0.7, "ok");
        b.weight = 1.0;
        let c = row("c", Case::Capacitive, 1, 1.0, "ok");
        let text = report(&[a, b, c]);
        let line = |class: &str| {
            text.lines()
                .find(|l| l.starts_with(class) && l.contains("driver delay"))
                .map(str::to_owned)
                .expect("a line")
        };
        let f: Vec<String> = line("Shield1")
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        // class, measure (2 words), n, pop, bias, p95, p99, mae%, p95ps, p99ps, maeps (index 8 and 11)
        assert_eq!(f[8], "15.00", "{f:?}");
        assert_eq!(f[11], "15.000", "{f:?}");
        assert!(line("Capacitive").contains("0.00"));
    }

    #[test]
    fn a_rescored_row_that_differs_by_one_bit_is_found_per_measure() {
        let a = row("s", Case::Shield1, 2, 1.0, "ok");
        assert_eq!(bit_diff(&a, &a.clone()), [false; 5]);
        let next = |x: f64| f64::from_bits(x.to_bits() + 1);
        let mut b = a.clone();
        b.c_eff = next(b.c_eff);
        assert_eq!(bit_diff(&a, &b), [true, false, false, false, false]);
        let mut b = a.clone();
        b.sinks[1].ours_slew = next(b.sinks[1].ours_slew);
        assert_eq!(bit_diff(&a, &b), [false, false, false, false, true]);
        let mut b = a.clone();
        b.ours_driver_slew = next(b.ours_driver_slew);
        b.sinks[0].ours_delay = next(b.sinks[0].ours_delay);
        assert_eq!(bit_diff(&a, &b), [false, false, true, true, false]);
    }

    #[test]
    fn a_stored_row_reads_back_to_the_same_bits() {
        let a = row("s", Case::Shield01, 3, 1.0 + 1e-13, "ok");
        let back: Row = serde_json::from_str(&serde_json::to_string_pretty(&a).unwrap()).unwrap();
        assert_eq!(bit_diff(&a, &back), [false; 5]);
        assert_eq!(back.name, "s");
        assert_eq!(back.stratum.case, Case::Shield01);
    }

    #[test]
    fn a_failed_stage_is_listed_with_its_class_and_reason_and_the_worst_ten_by_name() {
        let mut rows = vec![row("dead/Y Ar>r", Case::Shield1, 2, 1.0, "failed")];
        rows[0].weight = 7.0;
        // Twelve stages with errors of 1 to 12 percent.
        for k in 1..=12 {
            rows.push(row(
                &format!("stage{k:02}"),
                Case::Shield01,
                1,
                1.0 + f64::from(k) / 100.0,
                "ok",
            ));
        }
        let text = report(&rows);
        assert!(
            text.contains("FAILED dead/Y Ar>r (Shield1, weight 7): no characterisation of X"),
            "{text}"
        );
        assert!(text.contains("Shield1: 1 stages, standing for 7"), "{text}");
        let worst = text.split("worst stages").nth(1).expect("the worst list");
        let listed: Vec<&str> = worst
            .lines()
            .filter(|l| l.trim_start().starts_with("stage"))
            .map(|l| l.split_whitespace().next().unwrap_or(""))
            .collect();
        let want: Vec<String> = (3..=12).rev().map(|k| format!("stage{k:02}")).collect();
        assert_eq!(listed, want.iter().map(String::as_str).collect::<Vec<_>>());
        // The failed stage is not in the statistics.
        assert!(!worst.contains("dead"));
    }

    #[test]
    fn a_value_counts_as_often_as_the_stages_it_stands_for() {
        // 99 values 2 percent low and one value 50 percent low. Alone, the one is the top 1
        // percent and p95 sees 2. When it stands for 50 stages it is a third of the
        // population: p95 sees 50, and the median stays at -2.
        let mut t: Vec<(f64, f64, f64)> = (0..99).map(|_| (98.0, 100.0, 1.0)).collect();
        t.push((50.0, 100.0, 1.0));
        let e = errors(&t, 1.0);
        assert!((e.p95_pct - 2.0).abs() < 1e-9, "{}", e.p95_pct);
        t[99].2 = 50.0;
        let e = errors(&t, 1.0);
        assert!((e.p95_pct - 50.0).abs() < 1e-9, "{}", e.p95_pct);
        assert!((e.bias_pct + 2.0).abs() < 1e-9, "{}", e.bias_pct);
        assert!((e.weight - 149.0).abs() < 1e-9);
        // The weight 0 of a stage that is only on a worst path moves nothing.
        t.push((1000.0, 100.0, 0.0));
        assert_eq!(errors(&t, 1.0).p95_pct.to_bits(), e.p95_pct.to_bits());
    }
}
