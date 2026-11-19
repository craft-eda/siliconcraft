//! The reference of the buffered-net model: real buffer trees built, read and discarded.
//!
//! `measure` is a hidden entry point (as `run_timer_per_round`). It loads a checkpoint into a
//! `Db` of its own (the caller passes a path, never a database: a dropped transaction still
//! moves the high-water marks and keeps its names), reads every net of the unbuffered design
//! through the timer, once without the buffered-net model and once for each variant of the
//! model, then runs the `opt.buffer` internals on that `Db` (its trial placement, trees,
//! commit, the placement of the new buffers in the overlay and, with `repair`, the repair
//! rounds and, on the committed placement, the recovery), builds a timer on the result and
//! reads the same original driver and sink pins. The `Db` is dropped on return.
//!
//! The answer is per original net and original sink: the delay from the original driver output
//! pin and the slew, per edge, the slack at the driver pin, the buffers and their area, and the
//! endpoint slacks. It is not a `BufferedModel`: the trait has no net key.
//!
//! This is a harness entry, not a pass: the reads walk every sink serially, one timer at a time,
//! at a cost linear in the design; every timer builds and updates in parallel. Memory: the
//! database, one timer at a time, a copy of the trial overlay, and per read 64 bytes per net and
//! 32 per sink, plus the flat name of every pin (once, in [`NetInfo`]) and of every endpoint (in
//! each read). The code reads no clock: the caller passes `now`.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_db::{DesignPlacement, LibSet, PlacementOverlay, PlacementView};
use sc_kernel::Ctx;
use sc_synth::WireTrialKnobs;
use sc_timing::graph::ArcKind;
use sc_timing::{El, Estimator, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

use super::buffer::{Extra, run_with};
use crate::place::trial::trial_placement;

/// Where the placement comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Point {
    /// The unbuffered netlist at the trial placement of `opt.buffer`.
    Trial,
    /// The committed placement of the checkpoint (global placement done, trees stripped).
    Committed,
}

/// A variant of the model: the knob values that make it, `timing.buffered_*`.
#[derive(Clone, Debug)]
pub struct VariantSpec {
    /// The name in the report.
    pub name: String,
    /// `NAME=VALUE` knobs set on top of the base ones.
    pub knobs: Vec<String>,
}

/// An original net, as the unbuffered design has it.
#[derive(Clone, Debug)]
pub struct NetInfo {
    /// The flat name of the driver pin.
    pub driver: String,
    /// The library cell of the driver, empty for a port.
    pub driver_cell: String,
    /// The largest load the Liberty file allows on the driver's output pin in fF, NaN for a
    /// port or a pin with no limit: the drive class of the driver (a stronger cell drives more).
    pub drive_cap_ff: f64,
    /// The flat names of the sink pins and output ports.
    pub sinks: Vec<String>,
    /// The Manhattan distance from the driver to each sink in database units, 0 where a pin has
    /// no place.
    pub dist_dbu: Vec<i64>,
}

/// What one timer says of one net.
#[derive(Clone, Copy, Debug, Default)]
pub struct NetRead {
    /// The late slew at the driver pin per edge.
    pub driver_slew: [f64; 2],
    /// The late slack at the driver pin, infinity when unconstrained.
    pub slack: f64,
    /// The buffers of the net: the model's count, or the real tree's.
    pub buffers: u32,
    /// Their area in um^2.
    pub area_um2: f64,
    /// A model read: the net takes the model. A real read: the net has a tree.
    pub flag: bool,
    /// A real read: the driver was resized (the cell differs from the original).
    pub resized: bool,
}

/// What one timer says of one sink: the late delay from the original driver pin and the slew,
/// per edge (rise, fall); NaN where there is none.
#[derive(Clone, Copy, Debug)]
pub struct SinkRead {
    /// The delay in ps.
    pub delay: [f64; 2],
    /// The slew in ps.
    pub slew: [f64; 2],
}

/// One timer's answer for every net of [`Measurement::nets`], sinks in the same order.
#[derive(Clone, Debug, Default)]
pub struct Read {
    /// Per net.
    pub nets: Vec<NetRead>,
    /// Per sink, the nets one after the other.
    pub sinks: Vec<SinkRead>,
    /// The late slack of every timed endpoint, by endpoint name.
    pub endpoints: Vec<(String, f64)>,
    /// Seconds to build, update and read, by the caller's clock.
    pub secs: f64,
}

/// The whole measurement.
#[derive(Debug)]
pub struct Measurement {
    /// The original nets.
    pub nets: Vec<NetInfo>,
    /// The optimal spacing of the best cell in um and its steady slew in ps: the units of the
    /// length and driver slew bins.
    pub spacing: Option<(f64, f64)>,
    /// Database units per um.
    pub dbu_per_um: f64,
    /// The timer without the model.
    pub unbuffered: Read,
    /// The model, by variant.
    pub models: Vec<(String, Read)>,
    /// The real trees alone (no repair rounds).
    pub trees: Read,
    /// The real trees and the repair rounds, when asked.
    pub repaired: Option<Read>,
    /// The buffers `opt.buffer` committed in the reference run, trees alone.
    pub tree_buffers: u64,
    /// The `OPT` diagnostics of the reference run, trees alone, counted by code (`OPT0024` nets
    /// with fixed loads over their limit, `OPT0032` punched ports, and the rest).
    pub tree_notes: BTreeMap<String, u64>,
    /// The same for the run with the repair rounds.
    pub repaired_notes: BTreeMap<String, u64>,
    /// Seconds of the trial placement (0 on the committed placement).
    pub place_secs: f64,
    /// Seconds of the reference run, trees alone.
    pub tree_secs: f64,
}

/// The original driver and sinks of a net, as vertices of one timer.
struct Verts {
    driver: VertexId,
    sinks: Vec<VertexId>,
}

/// The nets of the unbuffered timer: their description, their vertices, their graph index.
type Original = (Vec<NetInfo>, Vec<Verts>, Vec<u32>);

fn load(path: &Path, scratch: &Path, sets: &[String]) -> Result<Ctx, Diagnostic> {
    let (db, _) = sc_db::checkpoint::read(path, scratch, &crate::sections::section_registry())?;
    let mut ctx = Ctx::new(db);
    // Every knob at its default, then the caller's.
    let reg = crate::Registry::standard(&crate::BuildId::from_parts("0.0.0", None, false))?;
    for k in reg.knobs() {
        ctx.env.knobs.insert(k.name.clone(), k.default.clone());
    }
    for s in sets {
        let (k, v) = crate::resolve::parse_set(s)?;
        ctx.env.knobs.insert(k, v);
    }
    Ok(ctx)
}

fn timer_on(
    snap: &sc_db::Snapshot,
    at: &dyn PlacementView,
    knobs: (&TimingKnobs, &WireKnobs),
    model: Option<&sc_timing::Buffered>,
    ctx: &Ctx,
) -> Result<Timer, Diagnostic> {
    let (mut t, _) = Timer::new_placed(
        snap,
        at,
        &mut Estimator::new(),
        knobs.0,
        knobs.1,
        model,
        &ctx.env.job,
    )?;
    t.update_full(&ctx.env.job)?;
    Ok(t)
}

/// The largest load of the output pin `pin` of the cell named `cell`, NaN when unknown.
fn drive_cap(libs: &LibSet, cell: &str, pin: &str) -> f64 {
    libs.cell(cell)
        .and_then(|c| libs.master(c).pins.iter().find(|p| p.name == pin))
        .and_then(|p| p.max_cap_ff)
        .unwrap_or(f64::NAN)
}

/// The nets of the unbuffered timer that are read: a driver, a sink, no constant, not on the
/// clock network. A net whose driver has no arrival (an input without an input delay) is read
/// too, with NaN hops: its buffers still count.
fn original_nets(t: &mut Timer, at: &dyn PlacementView, libs: &LibSet) -> Original {
    let (mut infos, mut verts, mut ix) = (Vec::new(), Vec::new(), Vec::new());
    for n in 0..t.net_count() {
        let Some(d) = t.net_driver(n) else { continue };
        let sinks: Vec<VertexId> = t
            .graph()
            .nets
            .sinks
            .row(n as usize)
            .iter()
            .map(|&s| VertexId(s))
            .collect();
        if sinks.is_empty()
            || t.graph().nets.tie[n as usize]
            || t.clock_net().is_member(d)
            || t.clock_net().in_ideal_net(d)
        {
            continue;
        }
        let dp = t.location(d, at);
        let dist = sinks
            .iter()
            .map(|&s| match (dp, t.location(s, at)) {
                (Some(a), Some(b)) => i64::from((a.x - b.x).abs()) + i64::from((a.y - b.y).abs()),
                _ => 0,
            })
            .collect();
        let name = t.name(d);
        let cell = t.cell_name(d).unwrap_or_default();
        let pin = name.rsplit('/').next().unwrap_or("");
        infos.push(NetInfo {
            driver_cell: cell.clone(),
            drive_cap_ff: if cell.is_empty() {
                f64::NAN
            } else {
                drive_cap(libs, &cell, pin)
            },
            driver: name,
            sinks: sinks.iter().map(|&s| t.name(s)).collect(),
            dist_dbu: dist,
        });
        verts.push(Verts { driver: d, sinks });
        ix.push(n);
    }
    (infos, verts, ix)
}

/// The scenarios of the timer, each in turn: arrivals and slews have no worst over the
/// scenarios.
fn scenarios_of(t: &Timer) -> Vec<Scenario> {
    (0..t.scenarios().len())
        .map(|i| Scenario(u16::try_from(i).unwrap_or(u16::MAX)))
        .collect()
}

/// The late arrival per edge at `v`: the largest over the tags and the scenarios.
fn late_arrival(t: &mut Timer, v: VertexId) -> Result<[f64; 2], Diagnostic> {
    let mut best = [f64::NAN; 2];
    for sc in scenarios_of(t) {
        for (_, a) in t.arrival(v, sc)? {
            for (b, &x) in best.iter_mut().zip(&a[El::Late.idx()]) {
                if x.is_finite() && (b.is_nan() || x > *b) {
                    *b = x;
                }
            }
        }
    }
    Ok(best)
}

/// The late slew per edge at `v`: the largest over the scenarios (the one value, with one
/// scenario).
fn late_slew(t: &mut Timer, v: VertexId) -> Result<[f64; 2], Diagnostic> {
    let mut best: Option<[f64; 2]> = None;
    for sc in scenarios_of(t) {
        let s = t.slew(v, sc)?[El::Late.idx()];
        best = Some(match best {
            None => s,
            Some(mut b) => {
                for (b, x) in b.iter_mut().zip(s) {
                    if b.is_nan() || x > *b {
                        *b = x;
                    }
                }
                b
            }
        });
    }
    Ok(best.unwrap_or([f64::NAN; 2]))
}

/// How a read finds the buffers of a net.
enum Source<'a> {
    /// The model's selection: the graph nets `ix` of the nets read.
    Model(&'a [u32]),
    /// The real tree below the driver; the library gives the area.
    Real(&'a LibSet),
    /// Neither.
    Plain,
}

/// Reads `verts` from `t`.
fn read(t: &mut Timer, verts: &[Verts], source: &Source<'_>) -> Result<Read, Diagnostic> {
    let slack = t.pin_slack_all(Scenario::WORST, El::Late)?;
    let mut out = Read::default();
    for (i, v) in verts.iter().enumerate() {
        let d = late_arrival(t, v.driver)?;
        let mut nr = NetRead {
            driver_slew: late_slew(t, v.driver)?,
            slack: slack
                .get(v.driver.0 as usize)
                .copied()
                .unwrap_or(f64::INFINITY),
            ..NetRead::default()
        };
        match source {
            Source::Model(ix) => {
                if let Some((b, a)) = t.buffered_cost(ix[i]) {
                    nr.buffers = b;
                    nr.area_um2 = a;
                    nr.flag = true;
                }
            }
            Source::Real(libs) => {
                (nr.buffers, nr.area_um2, nr.flag) = real_tree(t, v, libs);
            }
            Source::Plain => {}
        }
        out.nets.push(nr);
        for &s in &v.sinks {
            let a = late_arrival(t, s)?;
            out.sinks.push(SinkRead {
                delay: [a[0] - d[0], a[1] - d[1]],
                slew: late_slew(t, s)?,
            });
        }
    }
    for (i, s) in t.endpoint_slacks(Scenario::WORST, El::Late)? {
        let name = t.name(t.endpoints()[i].vertex);
        out.endpoints.push((name, s));
    }
    Ok(out)
}

/// The buffers below the driver of an original net in a timer of the buffered design: every
/// sink of its net (and of the nets behind them) that is not an original sink, counted with the
/// area of its cell. The net has a tree when it holds a buffer or the driver's net no longer
/// holds every original sink.
fn real_tree(t: &Timer, v: &Verts, libs: &LibSet) -> (u32, f64, bool) {
    let g = t.graph();
    let orig: HashSet<u32> = v.sinks.iter().map(|s| s.0).collect();
    let (mut count, mut area, mut top) = (0_u32, 0.0, 0_usize);
    let mut stack = vec![v.driver.0];
    let mut first = true;
    while let Some(x) = stack.pop() {
        for &a in g.fanout.row(x as usize) {
            let ai = a.0 as usize;
            if g.arcs.disabled[ai] || !matches!(g.arcs.kind[ai], ArcKind::Net(_)) {
                continue;
            }
            let s = g.arcs.to[ai];
            if first {
                top += 1;
            }
            if orig.contains(&s) {
                continue;
            }
            count += 1;
            if let Some(c) = t.cell_name(VertexId(s))
                && let Some(id) = libs.cell(&c)
            {
                area += libs.master(id).area_um2.unwrap_or(0.0);
            }
            for &b in g.fanout.row(s as usize) {
                let bi = b.0 as usize;
                if matches!(g.arcs.kind[bi], ArcKind::Cell(_)) && !g.arcs.disabled[bi] {
                    stack.push(g.arcs.to[bi]);
                }
            }
        }
        first = false;
    }
    (count, area, count > 0 || top != orig.len())
}

/// The vertices of the original driver and sinks by name in a timer of another netlist.
fn verts_by_name(t: &Timer, infos: &[NetInfo]) -> Result<Vec<Verts>, Diagnostic> {
    let find = |n: &str| {
        t.vertex(n).ok_or_else(|| {
            Diagnostic::new(
                sc_timing::codes::INVARIANT,
                format!("the original pin `{n}` is not in the buffered design"),
            )
        })
    };
    infos
        .iter()
        .map(|i| {
            Ok(Verts {
                driver: find(&i.driver)?,
                sinks: i.sinks.iter().map(|s| find(s)).collect::<Result<_, _>>()?,
            })
        })
        .collect()
}

/// Reads the original nets `infos` from a timer of a buffered design, as the reference does
/// after its run: the pins are found by name, the trees below the drivers are counted. Tests
/// use it on a timer of their own to check the reference against the command.
///
/// # Errors
/// An original pin missing from the design; what the timer reports.
#[doc(hidden)]
pub fn read_by_name(t: &mut Timer, infos: &[NetInfo], libs: &LibSet) -> Result<Read, Diagnostic> {
    let verts = verts_by_name(t, infos)?;
    let mut r = read(t, &verts, &Source::Real(libs))?;
    for ((n, v), i) in r.nets.iter_mut().zip(&verts).zip(infos) {
        n.resized = t.cell_name(v.driver).unwrap_or_default() != i.driver_cell;
    }
    Ok(r)
}

/// The `OPT` diagnostics the run emitted, by code.
fn opt_notes(ctx: &mut Ctx) -> BTreeMap<String, u64> {
    let mut m = BTreeMap::new();
    for (_, _, d) in ctx.env.events.take_sorted().0 {
        let code = d.code().as_str();
        if code.starts_with("OPT") {
            *m.entry(code.to_owned()).or_default() += 1;
        }
    }
    m
}

/// The result of the real side.
struct Real {
    read: Read,
    buffers: u64,
    notes: BTreeMap<String, u64>,
    secs: f64,
}

/// The real side on `ctx`: the trees (and the repair rounds with `repair`) on the placement
/// `overlay` (the committed one for [`Point::Committed`]), then a timer on the result.
fn real_side(
    ctx: &mut Ctx,
    point: Point,
    overlay: Option<PlacementOverlay>,
    repair: bool,
    infos: &[NetInfo],
    knobs: (&TimingKnobs, &WireKnobs),
    now: &dyn Fn() -> f64,
) -> Result<Real, Diagnostic> {
    let started = now();
    let mut end: Option<PlacementOverlay> = None;
    let out = run_with(
        ctx,
        point == Point::Committed,
        &mut Extra {
            repair,
            overlay_out: Some(&mut end),
            overlay_in: overlay,
            legalize_changed: false,
            trees_only: false,
            select: super::buffer::Select::Threshold,
            logical: false,
        },
    )?;
    let secs = now() - started;
    let notes = opt_notes(ctx);
    let snap = ctx.db.snapshot();
    let committed = DesignPlacement::of(ctx.db.id(), &snap);
    let at: &dyn PlacementView = match &end {
        Some(o) => o,
        None => &committed,
    };
    let mut t = timer_on(&snap, at, knobs, None, ctx)?;
    let libs = snap.design.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        )
    })?;
    let read = read_by_name(&mut t, infos, libs)?;
    Ok(Real {
        read,
        buffers: out.buffers,
        notes,
        secs,
    })
}

/// What the model side reads on the unbuffered design.
struct ModelSide {
    nets: Vec<NetInfo>,
    unbuffered: Read,
    models: Vec<(String, Read)>,
    spacing: Option<(f64, f64)>,
    dbu_per_um: f64,
}

/// The unbuffered timer and one timer per variant, on the placement `at`.
fn model_side(
    ctx: &Ctx,
    at: &dyn PlacementView,
    variants: &[VariantSpec],
    now: &dyn Fn() -> f64,
) -> Result<ModelSide, Diagnostic> {
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        )
    })?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let mut tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    "steiner".clone_into(&mut tk.wire);
    "off".clone_into(&mut tk.buffered);
    let started = now();
    let mut t0 = timer_on(&snap, at, (&tk, &wk), None, ctx)?;
    let (nets, verts, ix) = original_nets(&mut t0, at, libs);
    let mut unbuffered = read(&mut t0, &verts, &Source::Plain)?;
    unbuffered.secs = now() - started;
    drop(t0);
    let (mut models, mut spacing) = (Vec::new(), None);
    for v in variants {
        let mut knobs = ctx.env.knobs.clone();
        for s in &v.knobs {
            let (k, val) = crate::resolve::parse_set(s)?;
            knobs.insert(k, val);
        }
        let mut vk = TimingKnobs::from_values(&knobs)?;
        "steiner".clone_into(&mut vk.wire);
        "on".clone_into(&mut vk.buffered);
        let env = sc_kernel::Env {
            knobs,
            ..sc_kernel::Env::default()
        };
        let Some((b, _, sp)) = crate::timing::buffered::of_knobs_spacing(&env, libs, &vk, &wk)?
        else {
            continue;
        };
        spacing = spacing.or(sp);
        let started = now();
        let mut t = timer_on(&snap, at, (&vk, &wk), Some(&b), ctx)?;
        let mut r = read(&mut t, &verts, &Source::Model(&ix))?;
        r.secs = now() - started;
        models.push((v.name.clone(), r));
    }
    Ok(ModelSide {
        nets,
        unbuffered,
        models,
        spacing,
        dbu_per_um: f64::from(libs.dbu_per_micron()),
    })
}

/// Measures the model against the real trees on the checkpoint `ckpt`.
///
/// `sets` are the knobs of the run (`NAME=VALUE`: the delay mode, the wire RC, the buffer list,
/// whatever `opt.buffer` reads); each variant adds its own on top of `timing.buffered = on`.
/// `scratch` is a folder for the copy of the checkpoint. `now` gives seconds from any origin.
///
/// # Errors
/// What the load, the placement, the timers or the tree build report.
#[doc(hidden)]
pub fn measure(
    ckpt: &Path,
    scratch: &Path,
    sets: &[String],
    point: Point,
    variants: &[VariantSpec],
    repair: bool,
    now: &dyn Fn() -> f64,
) -> Result<Measurement, Diagnostic> {
    let mut ctx = load(ckpt, scratch, sets)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let mut tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    "steiner".clone_into(&mut tk.wire);
    "off".clone_into(&mut tk.buffered);
    let placed = now();
    let overlay = match point {
        Point::Trial => {
            let snap = ctx.db.snapshot();
            let k = WireTrialKnobs::from_values(&ctx.env.knobs)?;
            Some(trial_placement(&snap, &k, &mut ctx.env)?.overlay)
        }
        Point::Committed => None,
    };
    let place_secs = now() - placed;
    let side = {
        let snap = ctx.db.snapshot();
        let committed = DesignPlacement::of(ctx.db.id(), &snap);
        let at: &dyn PlacementView = match &overlay {
            Some(o) => o,
            None => &committed,
        };
        model_side(&ctx, at, variants, now)?
    };
    let trees = real_side(
        &mut ctx,
        point,
        overlay.clone(),
        false,
        &side.nets,
        (&tk, &wk),
        now,
    )?;
    drop(ctx);
    let repaired = if repair {
        let mut ctx = load(ckpt, scratch, sets)?;
        Some(real_side(
            &mut ctx,
            point,
            overlay,
            true,
            &side.nets,
            (&tk, &wk),
            now,
        )?)
    } else {
        None
    };
    Ok(Measurement {
        nets: side.nets,
        spacing: side.spacing,
        dbu_per_um: side.dbu_per_um,
        unbuffered: side.unbuffered,
        models: side.models,
        tree_buffers: trees.buffers,
        tree_notes: trees.notes,
        tree_secs: trees.secs,
        trees: trees.read,
        repaired_notes: repaired
            .as_ref()
            .map(|r| r.notes.clone())
            .unwrap_or_default(),
        repaired: repaired.map(|r| r.read),
        place_secs,
    })
}
