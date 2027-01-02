//! `cargo xtask bench timing`: the speed of the timer through its Rust API.
//!
//! For each design (`ibex.minimal` and a generated layered netlist
//! of up to a million cells, see `design.rs`) it measures, at 16 threads in the `correlate`
//! delay mode with Steiner wires unless `--set` says otherwise:
//!
//! - the full update (`Timer::update_full`); best of `--repeat`;
//! - an edit trace (`trace.rs`, generated from `--seed` or read from a file) replayed through
//!   the database and the incremental update: per step the commit, the sync and one lazy
//!   slack query; the median of the steps that resize is "resize then one lazy slack"; a
//!   second replay evaluates each resize with `Timer::evaluate` (median), commits it and
//!   reads `Timer::cone_stats`; a third runs a full update after each of the first steps;
//! - the bytes the timer holds per pin, with the counting allocator of `craft-alloc-probe`
//!   (live bytes after a build and a full update, minus before; the database is not counted).
//!
//! The load average is read before and after every design and printed with it: the machine
//! is shared. Every time is the best of `--repeat` runs (the minimum of the medians of a
//! replay). The numbers are compared with the targets and, for a design with a pinned entry,
//! with `bench/reference/timing-speed.toml`: a value above its pinned number times the factor
//! fails, so does a target missed that is not listed as a known miss there. `--set` and
//! `--sweep` change a knob for a measurement and skip the reference. `--change-log` measures
//! how far back a reader of the change log asks before a rebuild is cheaper.
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use craft_api::knob::{KnobDef, KnobValue, KnobValues, Knobs as _};
use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, PinId};
use craft_db::{Db, LibSet, MasterRef, PlaceStatus};
use craft_kernel::{Job, run_at};
use sc_timing::delay::PackedLib;
use sc_timing::{El, Estimator, Move, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};
use serde::Deserialize;

use super::design::{ibex, sky130, synthetic};
use super::stats::median;
use super::trace::{Edit, Trace, generate};

/// The reference numbers, relative to the workspace root.
const REFERENCE: &str = "bench/reference/timing-speed.toml";

/// The seed of the generated design and, by default, of the trace (the seed of the CI
/// property tests).
pub const SEED: u64 = 20_261_025;

/// Steps of the third replay, which runs a full update after every step.
const FULL_STEPS: usize = 3;

const SC: Scenario = Scenario(0);

/// The speed targets (spec section 10), the factor that a regression may reach and the pinned
/// numbers of each design.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    /// The targets.
    pub targets: Targets,
    /// The regression limits.
    pub regression: Regression,
    /// The pinned numbers.
    #[serde(default)]
    pub design: Vec<Pinned>,
}

/// The targets, per design, on 16 cores.
#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct Targets {
    /// The full update in `correlate` mode, in seconds; absent until it is pinned.
    #[serde(default)]
    pub full_correlate_s: Option<f64>,
    /// A resize and one lazy slack, median, in microseconds.
    pub resize_slack_us: f64,
    /// `Timer::evaluate`, median, in microseconds.
    pub evaluate_us: f64,
    /// Bytes per pin per scenario, the database excluded.
    pub bytes_per_pin: f64,
}

/// How far a number may move from its pinned value.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Regression {
    /// A time above its pinned value times this fails.
    pub time_factor: f64,
    /// Bytes per pin above the pinned value times this fail.
    pub bytes_factor: f64,
}

/// The numbers of one design and where they were measured.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Pinned {
    /// The design.
    pub name: String,
    /// Instances.
    pub cells: usize,
    /// Pins and ports.
    pub pins: usize,
    /// Steps of the trace.
    pub steps: usize,
    /// The load average (1 minute) at the end of the measurement.
    pub load_average: f64,
    /// Seconds; a number that is absent is not pinned and not checked against a pin.
    #[serde(default)]
    pub full_correlate_s: Option<f64>,
    /// Microseconds.
    #[serde(default)]
    pub resize_slack_us: Option<f64>,
    /// Microseconds.
    #[serde(default)]
    pub evaluate_us: Option<f64>,
    /// Bytes.
    #[serde(default)]
    pub bytes_per_pin: Option<f64>,
    /// Targets this design misses, each recorded with its profile on the design page.
    #[serde(default)]
    pub known_misses: Vec<String>,
}

/// Reads the reference file.
///
/// # Errors
/// A file that cannot be read or parsed.
pub fn load_reference(root: &Path) -> Result<Reference> {
    let p = root.join(REFERENCE);
    let text =
        std::fs::read_to_string(&p).with_context(|| format!("cannot read {}", p.display()))?;
    parse_reference(&text).with_context(|| p.display().to_string())
}

fn parse_reference(text: &str) -> Result<Reference> {
    let r: Reference = toml::from_str(text)?;
    for p in &r.design {
        for m in &p.known_misses {
            if !METRICS.contains(&m.as_str()) {
                bail!("design {}: unknown known miss `{m}`", p.name);
            }
        }
    }
    Ok(r)
}

/// The names of the targets, as the reference spells them.
const METRICS: [&str; 4] = [
    "full_correlate_s",
    "resize_slack_us",
    "evaluate_us",
    "bytes_per_pin",
];

/// What one design measured.
#[derive(Debug, Clone, Default)]
pub struct Metrics {
    /// The design.
    pub name: String,
    /// Instances.
    pub cells: usize,
    /// Pins and ports.
    pub pins: usize,
    /// Steps of the trace.
    pub steps: usize,
    /// Seconds to build the timer.
    pub build_s: f64,
    /// Seconds.
    pub full_correlate_s: f64,
    /// Microseconds, median over the steps that resize.
    pub resize_slack_us: f64,
    /// Microseconds, median over all steps.
    pub step_us: f64,
    /// Milliseconds the whole lazy replay takes (commits, syncs and queries of every step).
    pub total_ms: f64,
    /// Microseconds per step, the mean of the replay.
    pub mean_us: f64,
    /// Microseconds, median of the steps of each kind: resize, move, insert, remove.
    pub kind_us: [f64; 4],
    /// Microseconds of the sync alone, median over the steps that resize.
    pub resize_sync_us: f64,
    /// Microseconds.
    pub evaluate_us: f64,
    /// Evaluations, of those truncated, of those that did not apply.
    pub evaluated: [u64; 3],
    /// The comparison of the cones with their commits: compared, disagreed, truncated.
    pub cone: [u64; 3],
    /// Seconds of a full update after one edit (build and update), median.
    pub full_step_s: f64,
    /// The syncs that built the timer again, in the lazy replay, of the steps.
    pub rebuilds: u64,
    /// The syncs that patched a topology edit, in the lazy replay.
    pub topology: u64,
    /// Vertices computed forward and backward and endpoints checked, per step, in the lazy replay.
    pub work: [f64; 3],
    /// Bytes per pin of the timer state: `bytes` less `lib_bytes`, over the pins.
    pub bytes_per_pin: f64,
    /// Bytes the timer holds after the first full update, the packed library included.
    pub bytes: i64,
    /// Bytes of the packed library of the library set (an allocator delta around one build).
    /// It comes from the library set, not the design, so `bytes_per_pin` leaves it out.
    pub lib_bytes: i64,
    /// The load average (1 minute) before and after.
    pub load: [f64; 2],
}

/// The 1 minute load average.
fn load_average() -> f64 {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|t| t.split_whitespace().next().and_then(|w| w.parse().ok()))
        .unwrap_or(f64::NAN)
}

#[allow(
    clippy::disallowed_methods,
    reason = "a printed measurement, not a result"
)]
fn now() -> Instant {
    Instant::now()
}

fn us(t: Instant) -> f64 {
    t.elapsed().as_secs_f64() * 1e6
}

fn secs(t: Instant) -> f64 {
    t.elapsed().as_secs_f64()
}

/// The best (smallest) of the numbers, NaN when there is none.
fn best(v: impl IntoIterator<Item = f64>) -> f64 {
    v.into_iter().fold(f64::NAN, f64::min)
}

/// The names a trace refers to, resolved in a design.
struct Resolved {
    insts: HashMap<String, InstId>,
    pins: HashMap<String, PinId>,
}

fn resolve_design(db: &Db, trace: &Trace) -> Result<Resolved> {
    let mut want_inst: HashSet<&str> = HashSet::new();
    let mut want_pin: HashMap<&str, Vec<&str>> = HashMap::new();
    for s in &trace.steps {
        match &s.edit {
            Edit::Resize { inst, .. } | Edit::Move { inst, .. } => {
                want_inst.insert(inst);
            }
            Edit::InsertBuffer { pin, .. } => {
                let (i, p) = pin.rsplit_once('/').context("a pin name has no `/`")?;
                want_pin.entry(i).or_default().push(p);
            }
            Edit::RemoveBuffer { .. } => {}
        }
    }
    let snap = db.snapshot();
    let d = &snap.design;
    let mut r = Resolved {
        insts: HashMap::new(),
        pins: HashMap::new(),
    };
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let name = d.inst_name(i);
        let id = InstId::new(i);
        if want_inst.contains(&*name) {
            r.insts.insert(name.to_string(), id);
        }
        if let Some(ports) = want_pin.get(&*name) {
            for p in d.pins_of(id) {
                let port = d.names.get(d.pins.port.get(p.raw()).raw());
                if ports.contains(&&**port) {
                    r.pins.insert(format!("{name}/{port}"), p);
                }
            }
        }
    }
    for n in &want_inst {
        if !r.insts.contains_key(*n) {
            bail!("the trace names the instance `{n}`, which the design lacks");
        }
    }
    Ok(r)
}

/// The kind of an edit, for the table.
fn kind_of(e: &Edit) -> usize {
    match e {
        Edit::Resize { .. } => 0,
        Edit::Move { .. } => 1,
        Edit::InsertBuffer { .. } => 2,
        Edit::RemoveBuffer { .. } => 3,
    }
}

/// The move that a resize edit is, for `Timer::evaluate`.
fn resize_move(e: &Edit, res: &Resolved, libs: &LibSet) -> Option<Move> {
    let Edit::Resize { inst, to } = e else {
        return None;
    };
    Some(Move::Resize {
        inst: *res.insts.get(inst)?,
        to: libs.cell(to)?,
    })
}

/// Commits `e` as one change of the database. An edit that changes nothing (a buffer that is
/// not there, a pin on no net) still commits an empty group, which an undo takes back.
#[allow(
    clippy::many_single_char_names,
    reason = "e the edit, t the transaction, p a pin, c a cell, n a net"
)]
fn apply(
    db: &mut Db,
    e: &Edit,
    res: &Resolved,
    libs: &LibSet,
    bufs: &mut HashMap<String, InstId>,
) -> Result<()> {
    let mut t = db.begin();
    match e {
        Edit::Resize { inst, to } => {
            let (id, c) = (
                res.insts[inst],
                libs.cell(to).with_context(|| format!("no cell {to}"))?,
            );
            t.set_master(id, MasterRef::LibCell(c))
                .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        }
        Edit::Move { inst, at } => {
            let id = res.insts[inst];
            let orient = *t.design().insts.orient.get(id.raw());
            t.place(
                id,
                Point { x: at[0], y: at[1] },
                orient,
                PlaceStatus::Placed,
            )
            .map_err(|e| anyhow::anyhow!("{e:?}"))?;
        }
        Edit::InsertBuffer {
            pin,
            cell,
            name,
            at,
        } => {
            let p = *res.pins.get(pin).with_context(|| format!("no pin {pin}"))?;
            let net = *t.design().pins.net.get(p.raw());
            let top = t.design().top.context("no top module")?;
            let c = libs.cell(cell).with_context(|| format!("no cell {cell}"))?;
            if let Some(n) = net {
                let m = |e: craft_db::DbError| anyhow::anyhow!("{e:?}");
                let buf = t
                    .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(c))
                    .map_err(m)?;
                let out = t
                    .add_net(craft_db::ROOT_SCOPE, &format!("n_{name}"), top)
                    .map_err(m)?;
                let pa = t.add_pin(buf, "A").map_err(m)?;
                t.connect(pa, Some(n)).map_err(m)?;
                let px = t.add_pin(buf, "X").map_err(m)?;
                t.connect(px, Some(out)).map_err(m)?;
                t.connect(p, Some(out)).map_err(m)?;
                t.place(
                    buf,
                    Point { x: at[0], y: at[1] },
                    Orient::N,
                    PlaceStatus::Placed,
                )
                .map_err(m)?;
                bufs.insert(name.clone(), buf);
            }
        }
        Edit::RemoveBuffer { inst } => {
            if let Some(buf) = bufs.remove(inst) {
                let m = |e: craft_db::DbError| anyhow::anyhow!("{e:?}");
                let design = t.design().clone();
                let pins = design.pins_of(buf);
                let nin = *design.pins.net.get(pins[0].raw());
                if let Some(nout) = *design.pins.net.get(pins[1].raw()) {
                    for &p in design.net_pins().row(nout.index()) {
                        if p != pins[1] {
                            t.connect(p, nin).map_err(m)?;
                        }
                    }
                }
                t.delete_inst(buf).map_err(m)?;
            }
        }
    }
    let _ = t.commit("trace");
    Ok(())
}

/// The vertices of the pins a trace queries, in the timer.
fn resolve_vertices(t: &Timer, trace: &Trace) -> HashMap<String, VertexId> {
    let want: HashSet<&str> = trace
        .steps
        .iter()
        .map(|s| match &s.query {
            super::trace::Query::Slack(n) => n.as_str(),
        })
        .collect();
    let mut out = HashMap::new();
    for v in 0..t.graph().vertex_src.len() {
        let id = VertexId(u32::try_from(v).unwrap_or(u32::MAX));
        let n = t.name(id);
        if want.contains(n.as_str()) {
            out.insert(n, id);
        }
    }
    out
}

/// A timer on the committed placement of `db` with the estimator of its wire models.
///
/// # Errors
/// The errors of `Timer::from_db`.
pub(crate) fn timer_of(
    db: &Db,
    k: &TimingKnobs,
    wk: &WireKnobs,
    job: &Job,
) -> std::result::Result<(Timer, Estimator), craft_api::diag::Diagnostic> {
    let snap = db.snapshot();
    let mut para = Estimator::new();
    let (t, _) = Timer::from_db(
        db,
        &craft_db::DesignPlacement::of(db.id(), &snap),
        &mut para,
        k,
        wk,
        job,
    )?;
    Ok((t, para))
}

/// Brings `t` and its estimator `para` up to date with `db` on its committed placement.
fn sync(
    t: &mut Timer,
    para: &mut Estimator,
    db: &Db,
    job: &Job,
) -> std::result::Result<(), craft_api::diag::Diagnostic> {
    let snap = db.snapshot();
    t.sync(
        db,
        &craft_db::DesignPlacement::of(db.id(), &snap),
        para,
        job,
    )
}

/// One step of a replay.
struct Sample {
    kind: usize,
    commit_us: f64,
    sync_us: f64,
    slack_us: f64,
}

impl Sample {
    fn total(&self) -> f64 {
        self.commit_us + self.sync_us + self.slack_us
    }
}

/// What a replay gave.
struct Replay {
    samples: Vec<Sample>,
    rebuilds: u64,
    topology: u64,
    work: [u64; 3],
}

/// Replays `trace` with a lazy slack query after each edit; the timer is up to date at the
/// start. The design keeps the edits: take them back with [`undo_to`].
fn replay(
    db: &mut Db,
    t: &mut Timer,
    para: &mut Estimator,
    trace: &Trace,
    res: &Resolved,
    libs: &LibSet,
    job: &Job,
) -> Result<Replay> {
    let mut verts = resolve_vertices(t, trace);
    let mut bufs = HashMap::new();
    let before = t.incr_stats();
    let mut samples = Vec::with_capacity(trace.steps.len());
    for s in &trace.steps {
        let c0 = now();
        apply(db, &s.edit, res, libs, &mut bufs)?;
        let commit_us = us(c0);
        let s0 = now();
        let rebuilds = t.incr_stats().rebuilds;
        sync(t, para, db, job).map_err(|d| anyhow::anyhow!("sync: {}", d.message))?;
        let sync_us = us(s0);
        if t.incr_stats().rebuilds != rebuilds {
            // The vertices were numbered again.
            verts = resolve_vertices(t, trace);
        }
        let super::trace::Query::Slack(q) = &s.query;
        let v = *verts
            .get(q)
            .with_context(|| format!("no pin {q} in the timer"))?;
        let q0 = now();
        t.slack(v, SC, El::Late)
            .map_err(|d| anyhow::anyhow!("slack: {}", d.message))?;
        samples.push(Sample {
            kind: kind_of(&s.edit),
            commit_us,
            sync_us,
            slack_us: us(q0),
        });
    }
    let after = t.incr_stats();
    Ok(Replay {
        samples,
        rebuilds: after.rebuilds - before.rebuilds,
        topology: after.topology - before.topology,
        work: [
            after.forward - before.forward,
            after.backward - before.backward,
            after.endpoints - before.endpoints,
        ],
    })
}

/// Takes back every group committed after the history had `base` groups, never one before,
/// and brings the timer to the design again.
fn undo_to(db: &mut Db, t: &mut Timer, para: &mut Estimator, base: usize, job: &Job) -> Result<()> {
    while db.history().len() > base {
        db.undo().map_err(|e| anyhow::anyhow!("undo: {e:?}"))?;
    }
    sync(t, para, db, job).map_err(|d| anyhow::anyhow!("sync: {}", d.message))?;
    t.update(job)
        .map_err(|d| anyhow::anyhow!("update: {}", d.message))
}

fn med(v: impl Iterator<Item = f64>) -> f64 {
    median(&v.collect::<Vec<_>>()).unwrap_or(f64::NAN)
}

/// The knobs of a measurement: the defaults with `set` applied; the `correlate` delay mode and
/// Steiner wires unless `set` names `timing.delay_calc` or `timing.wire`.
///
/// # Errors
/// An unknown knob, or a value that does not parse or is out of range.
pub fn knobs(set: &[String]) -> Result<TimingKnobs> {
    let mut kv = KnobValues::new();
    let defs: Vec<KnobDef> = TimingKnobs::defs()
        .into_iter()
        .chain(WireKnobs::defs())
        .collect();
    for d in &defs {
        kv.insert(d.name.clone(), d.default.clone());
    }
    for s in set {
        let (name, value) = s
            .split_once('=')
            .with_context(|| format!("`{s}` is not NAME=VALUE"))?;
        let d = defs
            .iter()
            .find(|d| d.name == name)
            .with_context(|| format!("unknown knob `{name}`"))?;
        let v = match &d.default {
            KnobValue::Int(_) => KnobValue::Int(value.parse()?),
            KnobValue::Float(_) | KnobValue::Unset => KnobValue::Float(value.parse()?),
            KnobValue::Bool(_) => KnobValue::Bool(value.parse()?),
            KnobValue::Str(_) => KnobValue::Str(value.to_owned()),
            KnobValue::Map(_) | KnobValue::List(_) => {
                bail!("`{name}` is not a number, flag or word")
            }
        };
        d.check(&v).map_err(|e| anyhow::anyhow!("{name}: {e:?}"))?;
        kv.insert(name.to_owned(), v);
    }
    let mut k = TimingKnobs::from_values(&kv).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    if !set.iter().any(|s| s.starts_with("timing.delay_calc=")) {
        "correlate".clone_into(&mut k.delay_calc);
    }
    if !set.iter().any(|s| s.starts_with("timing.wire=")) {
        "steiner".clone_into(&mut k.wire);
    }
    Ok(k)
}

fn wire_knobs(set: &[String]) -> Result<WireKnobs> {
    let mut kv = KnobValues::new();
    for d in WireKnobs::defs() {
        kv.insert(d.name.clone(), d.default.clone());
    }
    for s in set {
        if let Some((n, v)) = s.split_once('=')
            && n.starts_with("wire.")
        {
            kv.insert(n.to_owned(), KnobValue::Int(v.parse()?));
        }
    }
    WireKnobs::from_values(&kv).map_err(|d| anyhow::anyhow!("{}", d.message))
}

/// Everything about one design.
///
/// # Errors
/// A failure of the timer or of an edit of the trace.
#[allow(clippy::too_many_lines, reason = "one measurement after the other")]
#[allow(
    clippy::many_single_char_names,
    clippy::cast_precision_loss,
    reason = "t is a timer, f a fresh one, m the metrics; counts and times become f64"
)]
pub fn measure(
    name: &str,
    db: &mut Db,
    libs: &LibSet,
    trace: &Trace,
    set: &[String],
    repeat: usize,
    alloc: &craft_alloc_probe::Live,
) -> Result<Metrics> {
    let job = Job::new(None);
    let wk = wire_knobs(set)?;
    let est = knobs(set)?;
    let snap = db.snapshot();
    let pins = (0..snap.design.pins.len())
        .filter(|&p| *snap.design.pins.alive.get(p))
        .count()
        + (0..snap.design.io_pins.len())
            .filter(|&p| *snap.design.io_pins.alive.get(p))
            .count();
    let cells = (0..snap.design.insts.len())
        .filter(|&p| *snap.design.insts.alive.get(p))
        .count();
    drop(snap);
    let mut m = Metrics {
        name: name.to_owned(),
        cells,
        pins,
        steps: trace.steps.len(),
        load: [load_average(), f64::NAN],
        ..Metrics::default()
    };
    let new = |k: &TimingKnobs, db: &Db| -> Result<(Timer, Estimator)> {
        timer_of(db, k, &wk, &job).map_err(|d| anyhow::anyhow!("{name}: {}", d.message))
    };
    let upd = |t: &mut Timer| -> Result<()> {
        t.update_full(&job)
            .map_err(|d| anyhow::anyhow!("{name}: {}", d.message))
    };
    // Memory: the live bytes of a timer and its estimator after the first full update. A
    // first timer loads the FLUTE tables, which are static and not per pin.
    {
        let (mut warm, _p) = new(&est, db)?;
        upd(&mut warm)?;
    }
    alloc.start();
    let l0 = alloc.live();
    let (mut t, tp) = new(&est, db)?;
    upd(&mut t)?;
    let l1 = alloc.live();
    // The packed library the timer built: the same allocator delta around one build.
    let p0 = alloc.live();
    let packed = PackedLib::build(libs).map_err(|d| anyhow::anyhow!("{name}: {}", d.message))?;
    let p1 = alloc.live();
    alloc.stop();
    drop(packed);
    m.bytes = i64::try_from(l1 - l0).unwrap_or(i64::MAX);
    m.lib_bytes = i64::try_from(p1 - p0).unwrap_or(i64::MAX);
    m.bytes_per_pin = (m.bytes - m.lib_bytes) as f64 / pins as f64;
    drop(t);
    drop(tp);
    // The full updates, best of `repeat`.
    let mut builds = Vec::new();
    let mut fulls = Vec::new();
    let mut t = None;
    for _ in 0..repeat {
        let b0 = now();
        let (mut x, xp) = new(&est, db)?;
        builds.push(secs(b0));
        let u0 = now();
        upd(&mut x)?;
        fulls.push(secs(u0));
        // Again on the same timer: the second run reuses nothing but the graph.
        let u1 = now();
        upd(&mut x)?;
        fulls.push(secs(u1));
        t = Some((x, xp));
    }
    m.build_s = best(builds);
    m.full_correlate_s = best(fulls);
    let (mut t, mut para) = t.context("repeat must be at least 1")?;
    // The lazy replay, undone and run again `repeat` times.
    let res = resolve_design(db, trace)?;
    let base = db.history().len();
    let mut lazy: Vec<Vec<Sample>> = Vec::new();
    for _ in 0..repeat {
        t.update(&job)
            .map_err(|d| anyhow::anyhow!("update: {}", d.message))?;
        let r = replay(db, &mut t, &mut para, trace, &res, libs, &job)?;
        m.rebuilds = r.rebuilds;
        m.topology = r.topology;
        m.work = r.work.map(|x| x as f64 / trace.steps.len().max(1) as f64);
        lazy.push(r.samples);
        // The incremental timer must equal a fresh one after the whole trace.
        let a = t
            .wns_tns(SC, El::Late)
            .map_err(|d| anyhow::anyhow!("wns: {}", d.message))?;
        let (mut f, _fp) = new(&est, db)?;
        upd(&mut f)?;
        let b = f
            .wns_tns(SC, El::Late)
            .map_err(|d| anyhow::anyhow!("wns: {}", d.message))?;
        if a.0.map(f64::to_bits) != b.0.map(f64::to_bits) || a.1.to_bits() != b.1.to_bits() {
            bail!("{name}: the incremental timer gives {a:?} after the trace, a fresh one {b:?}");
        }
        drop(f);
        undo_to(db, &mut t, &mut para, base, &job)?;
    }
    let ok = |s: &&Sample| s.kind == 0;
    m.resize_slack_us = best(
        lazy.iter()
            .map(|r| med(r.iter().filter(ok).map(Sample::total))),
    );
    m.resize_sync_us = best(
        lazy.iter()
            .map(|r| med(r.iter().filter(ok).map(|s| s.sync_us))),
    );
    m.total_ms = best(
        lazy.iter()
            .map(|r| r.iter().map(Sample::total).sum::<f64>() / 1000.0),
    );
    m.mean_us = m.total_ms * 1000.0 / m.steps.max(1) as f64;
    m.step_us = best(lazy.iter().map(|r| med(r.iter().map(Sample::total))));
    for k in 0..4 {
        m.kind_us[k] = best(
            lazy.iter()
                .map(|r| med(r.iter().filter(|s| s.kind == k).map(Sample::total))),
        );
    }
    // The evaluated replay: each resize is evaluated on the timer brought up to date, then
    // committed, synced and updated, so the cone is compared with the commit.
    let mut ev = Vec::new();
    let limit = est.cone_limit.try_into().unwrap_or(u32::MAX);
    for _ in 0..repeat {
        let mut bufs = HashMap::new();
        let mut times = Vec::new();
        let mut counts = [0_u64; 3];
        for s in &trace.steps {
            if let Some(mv) = resize_move(&s.edit, &res, libs) {
                t.update(&job)
                    .map_err(|d| anyhow::anyhow!("update: {}", d.message))?;
                let snap = db.snapshot();
                let at = craft_db::DesignPlacement::of(db.id(), &snap);
                let e0 = now();
                let r = t.evaluate(&mv, sc_timing::Scenario(0), limit, &at, &mut para, &job);
                let dt = us(e0);
                match r {
                    Ok(d) => {
                        times.push(dt);
                        counts[0] += 1;
                        counts[1] += u64::from(d.truncated);
                    }
                    Err(_) => counts[2] += 1,
                }
            }
            apply(db, &s.edit, &res, libs, &mut bufs)?;
            sync(&mut t, &mut para, db, &job)
                .map_err(|d| anyhow::anyhow!("sync: {}", d.message))?;
            t.update(&job)
                .map_err(|d| anyhow::anyhow!("update: {}", d.message))?;
        }
        let c = t.cone_stats();
        m.cone = [c.evaluated, c.disagreed, c.truncated];
        m.evaluated = counts;
        ev.push(med(times.into_iter()));
        undo_to(db, &mut t, &mut para, base, &job)?;
    }
    m.evaluate_us = best(ev);
    // A full update after each of the first steps: build, update, one query.
    let mut full = Vec::new();
    let mut bufs = HashMap::new();
    for s in trace.steps.iter().take(FULL_STEPS) {
        apply(db, &s.edit, &res, libs, &mut bufs)?;
        let f0 = now();
        let (mut f, _fp) = new(&est, db)?;
        upd(&mut f)?;
        full.push(secs(f0));
    }
    m.full_step_s = med(full.into_iter());
    undo_to(db, &mut t, &mut para, base, &job)?;
    m.load[1] = load_average();
    Ok(m)
}

/// One measured number with its target (`None`: the reference states none) and its pinned value
/// (`None`: not pinned).
type Row = (&'static str, f64, Option<f64>, Option<f64>);

/// The checked numbers of `m`, with the targets and the pins of `p`, the entry of its design.
fn rows_of(m: &Metrics, t: &Targets, p: Option<&Pinned>) -> [Row; 4] {
    [
        (
            "full_correlate_s",
            m.full_correlate_s,
            t.full_correlate_s,
            p.and_then(|p| p.full_correlate_s),
        ),
        (
            "resize_slack_us",
            m.resize_slack_us,
            Some(t.resize_slack_us),
            p.and_then(|p| p.resize_slack_us),
        ),
        (
            "evaluate_us",
            m.evaluate_us,
            Some(t.evaluate_us),
            p.and_then(|p| p.evaluate_us),
        ),
        (
            "bytes_per_pin",
            m.bytes_per_pin,
            Some(t.bytes_per_pin),
            p.and_then(|p| p.bytes_per_pin),
        ),
    ]
}

/// The numbers of the design of `m` that its entry in the reference does not pin, so `check`
/// compares them with no pin. A design with no entry names none.
#[must_use]
pub fn unpinned(m: &Metrics, r: &Reference) -> Vec<&'static str> {
    let Some(p) = r.design.iter().find(|p| p.name == m.name) else {
        return Vec::new();
    };
    rows_of(m, &r.targets, Some(p))
        .into_iter()
        .filter(|(.., pin)| pin.is_none())
        .map(|(n, ..)| n)
        .collect()
}

/// The failures of `m` against the reference: a number above its pinned value times the
/// factor, and a target missed that the pinned entry does not list as a known miss. A number
/// that is not pinned is compared with no pin (see [`unpinned`]); a target that the reference
/// states is still checked.
#[must_use]
pub fn check(m: &Metrics, r: &Reference) -> Vec<String> {
    let mut bad = Vec::new();
    let missed = |v: f64, target: Option<f64>| target.filter(|t| v.is_nan() || v > *t);
    let Some(p) = r.design.iter().find(|p| p.name == m.name) else {
        for (n, v, target, _) in rows_of(m, &r.targets, None) {
            if let Some(t) = missed(v, target) {
                bad.push(format!("{}: {n} = {v:.3} misses the target {t}", m.name));
            }
        }
        return bad;
    };
    if (m.cells, m.pins, m.steps) != (p.cells, p.pins, p.steps) {
        bad.push(format!(
            "{}: {} cells, {} pins, {} steps against the pinned {}, {}, {}; pin the numbers again",
            m.name, m.cells, m.pins, m.steps, p.cells, p.pins, p.steps
        ));
    }
    for (n, v, target, pin) in rows_of(m, &r.targets, Some(p)) {
        let factor = if n == "bytes_per_pin" {
            r.regression.bytes_factor
        } else {
            r.regression.time_factor
        };
        if let Some(pin) = pin
            && (v.is_nan() || v > pin * factor)
        {
            bad.push(format!(
                "{}: {n} = {v:.3} is above the pinned {pin} (load average {}) times {factor}",
                m.name, p.load_average
            ));
        }
        if let Some(t) = missed(v, target)
            && !p.known_misses.iter().any(|k| k == n)
        {
            bad.push(format!(
                "{}: {n} = {v:.3} misses the target {t} and is not a known miss",
                m.name
            ));
        }
    }
    bad
}

/// [`check`], after printing the numbers of the design that the reference does not pin.
fn check_and_note(m: &Metrics, r: &Reference) -> Vec<String> {
    let open = unpinned(m, r);
    if !open.is_empty() {
        println!(
            "  not pinned, not checked against a pin: {}",
            open.join(", ")
        );
    }
    check(m, r)
}

/// The text of `m`: the numbers against the targets.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "a printed byte count")]
pub fn report(m: &Metrics, t: &Targets) -> String {
    let mut s = String::new();
    let mark = |v: f64, target: f64| if v <= target { "met" } else { "MISS" };
    let _ = writeln!(
        s,
        "{}: {} cells, {} pins, {} steps, load average {:.1} before and {:.1} after",
        m.name, m.cells, m.pins, m.steps, m.load[0], m.load[1]
    );
    let rows = [
        ("build timer", m.build_s, "s", f64::NAN),
        (
            "full update, correlate",
            m.full_correlate_s,
            "s",
            t.full_correlate_s.unwrap_or(f64::NAN),
        ),
        (
            "resize then one lazy slack (median)",
            m.resize_slack_us,
            "us",
            t.resize_slack_us,
        ),
        ("evaluate (median)", m.evaluate_us, "us", t.evaluate_us),
        (
            "bytes per pin (library excluded)",
            m.bytes_per_pin,
            "B",
            t.bytes_per_pin,
        ),
        ("packed library bytes", m.lib_bytes as f64, "B", f64::NAN),
    ];
    for (n, v, unit, target) in rows {
        if target.is_nan() {
            let _ = writeln!(s, "  {n:<38} {v:>12.3} {unit}");
        } else {
            let _ = writeln!(
                s,
                "  {n:<38} {v:>12.3} {unit:<3} target {target:<8} {}",
                mark(v, target)
            );
        }
    }
    let _ = writeln!(
        s,
        "  lazy replay: total {:.1} ms, mean {:.1} us per step\n  steps (median, us): all {:.1}, resize {:.1}, move {:.1}, insert {:.1}, remove {:.1}; \
         resize sync alone {:.1}",
        m.total_ms,
        m.mean_us,
        m.step_us,
        m.kind_us[0],
        m.kind_us[1],
        m.kind_us[2],
        m.kind_us[3],
        m.resize_sync_us
    );
    let _ = writeln!(
        s,
        "  one full update per edit: {:.3} s; syncs that rebuilt {}, that patched a topology edit {}",
        m.full_step_s, m.rebuilds, m.topology
    );
    let _ = writeln!(
        s,
        "  evaluate: {} done, {} truncated, {} not applicable; cone against commit: {} compared, \
         {} disagreed, {} truncated",
        m.evaluated[0], m.evaluated[1], m.evaluated[2], m.cone[0], m.cone[1], m.cone[2]
    );
    let _ = writeln!(
        s,
        "  work per step in the lazy replay: {:.0} vertices forward, {:.0} backward, {:.0} endpoints",
        m.work[0], m.work[1], m.work[2]
    );
    let _ = writeln!(
        s,
        "  timer memory: {} bytes (the packed library included); packed library: {} bytes (from the \
         library set, not counted per pin); bytes per pin = (timer memory - packed library) / pins",
        m.bytes, m.lib_bytes
    );
    s
}

/// The block that pins `m` in the reference file.
#[must_use]
pub fn pin_block(m: &Metrics) -> String {
    format!(
        "[[design]]\nname = \"{}\"\ncells = {}\npins = {}\nsteps = {}\nload_average = {:.1}\n\
         full_correlate_s = {:.3}\nresize_slack_us = {:.1}\n\
         evaluate_us = {:.2}\nbytes_per_pin = {:.1}\n",
        m.name,
        m.cells,
        m.pins,
        m.steps,
        m.load[1],
        m.full_correlate_s,
        m.resize_slack_us,
        m.evaluate_us,
        m.bytes_per_pin
    )
}

/// The cells of a generated design named `synth-<n>k` or `synth-<n>m`.
fn synth_cells(name: &str) -> Option<usize> {
    let rest = name.strip_prefix("synth-")?;
    let (num, unit) = rest.split_at(rest.len().checked_sub(1)?);
    let n: usize = num.parse().ok()?;
    match unit {
        "k" => Some(n * 1000),
        "m" => Some(n * 1_000_000),
        _ => None,
    }
}

/// The options of `bench timing`.
pub struct Opts {
    /// The designs: `ibex.minimal`, `synth-1m`, `synth-<n>k`.
    pub designs: Vec<String>,
    /// `gen`, or the path of a trace file.
    pub trace: String,
    /// The seed of a generated trace.
    pub seed: u64,
    /// The steps of a generated trace; the pinned number of the design, or 1000, when none.
    pub steps: Option<usize>,
    /// Runs of each measurement; the best counts.
    pub repeat: usize,
    /// Knobs for the measurement.
    pub set: Vec<String>,
    /// A knob and values, `NAME=V1,V2`: one measurement per value.
    pub sweep: Option<String>,
    /// Where to write the generated trace.
    pub write_trace: Option<PathBuf>,
    /// Threads of the pool.
    pub threads: usize,
    /// Print the blocks that pin the numbers.
    pub pin: bool,
    /// The measurement of the change log.
    pub change_log: bool,
    /// Only `Timer::evaluate`: each resize of the trace is evaluated this many times on the
    /// unchanged timer, with the cone size of each, and nothing else runs (for a profiler).
    pub evaluate_only: Option<usize>,
}

/// Why the numbers of a run cannot be compared with the pinned ones, if they cannot: the pinned
/// numbers are of the generated trace of the default seed at 16 threads with the default knobs.
fn reference_skipped(o: &Opts) -> Option<&'static str> {
    if o.trace != "gen" {
        Some("the trace is a file")
    } else if o.steps.is_some() {
        Some("the steps are given")
    } else if o.seed != SEED {
        Some("the seed is not the default")
    } else if !o.set.is_empty() || o.sweep.is_some() {
        Some("a knob is changed")
    } else if o.threads != 16 {
        Some("the threads are not 16")
    } else {
        None
    }
}

/// Runs the same command line in a release build and ends this process with its exit code: the
/// measurements need optimisation, and `cargo xtask` builds a debug build.
fn rerun_release(root: &Path) -> Result<()> {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    eprintln!("bench timing: building and running the release build");
    let status = std::process::Command::new(cargo)
        .current_dir(root)
        .args([
            "run",
            "--quiet",
            "--release",
            "--package",
            "xtask-stack",
            "--",
        ])
        .args(&args)
        .status()
        .context("cannot run cargo")?;
    std::process::exit(status.code().unwrap_or(1));
}

/// Runs the command.
///
/// # Errors
/// A failure to build a design or measure it, or a number beyond the reference.
pub fn run(root: &Path, o: &Opts, alloc: &'static craft_alloc_probe::Live) -> Result<()> {
    if cfg!(debug_assertions) {
        return rerun_release(root);
    }
    let reference = load_reference(root)?;
    let libs = sky130()?;
    let names = if o.designs.is_empty() {
        reference.design.iter().map(|p| p.name.clone()).collect()
    } else {
        o.designs.clone()
    };
    let mut bad = Vec::new();
    let mut pins = String::new();
    for name in &names {
        println!("{name}: building the design");
        let mut db = if name == "ibex.minimal" {
            ibex(root, &libs)?
        } else if let Some(n) = synth_cells(name) {
            synthetic(&libs, n, SEED)?
        } else {
            bail!("unknown design `{name}` (ibex.minimal, synth-1m, synth-<n>k)");
        };
        let steps = o
            .steps
            .or_else(|| {
                reference
                    .design
                    .iter()
                    .find(|p| p.name == *name)
                    .map(|p| p.steps)
            })
            .unwrap_or(1000);
        let trace = if o.trace == "gen" {
            let snap = db.snapshot();
            generate(&snap.design, o.seed, steps)?
        } else {
            Trace::parse(
                &std::fs::read_to_string(&o.trace)
                    .with_context(|| format!("cannot read {}", o.trace))?,
            )?
        };
        if let Some(p) = &o.write_trace {
            std::fs::write(p, trace.to_jsonl()?)?;
        }
        if o.change_log {
            run_at(o.threads, || {
                change_log(name, &mut db, &libs, &trace, &o.set)
            })
            .map_err(|d| anyhow::anyhow!("{}", d.message))??;
            continue;
        }
        if let Some(reps) = o.evaluate_only {
            run_at(o.threads, || {
                evaluate_only(name, &mut db, &libs, &trace, &o.set, reps)
            })
            .map_err(|d| anyhow::anyhow!("{}", d.message))??;
            continue;
        }
        let runs: Vec<(String, Vec<String>)> = match &o.sweep {
            None => vec![(String::new(), o.set.clone())],
            Some(s) => {
                let (knob, values) = s.split_once('=').context("--sweep is NAME=V1,V2,...")?;
                values
                    .split(',')
                    .map(|v| {
                        let mut set = o.set.clone();
                        set.push(format!("{knob}={v}"));
                        (format!("{knob}={v}"), set)
                    })
                    .collect()
            }
        };
        for (label, set) in &runs {
            let m = run_at(o.threads, || {
                measure(name, &mut db, &libs, &trace, set, o.repeat, alloc)
            })
            .map_err(|d| anyhow::anyhow!("{}", d.message))??;
            if !label.is_empty() {
                println!("sweep {label}");
            }
            print!("{}", report(&m, &reference.targets));
            if o.pin {
                pins.push_str(&pin_block(&m));
                pins.push('\n');
            }
            match reference_skipped(o) {
                None => bad.extend(check_and_note(&m, &reference)),
                Some(why) => println!("  reference not checked: {why}"),
            }
        }
    }
    if !pins.is_empty() {
        println!("---- pin\n{pins}");
    }
    if !bad.is_empty() {
        for b in &bad {
            println!("FAIL {b}");
        }
        bail!("{} numbers beyond the reference", bad.len());
    }
    Ok(())
}

/// Times `Timer::evaluate` alone: the timer is built and updated once, then each resize of the
/// trace is evaluated `repeats` times with nothing committed (the evaluation puts the timer back),
/// so a profiler sees the evaluation and little else. Prints the median and minimum time per
/// call and the vertices and endpoints of the cones.
#[allow(
    clippy::cast_precision_loss,
    reason = "counts become f64 for the statistics"
)]
fn evaluate_only(
    name: &str,
    db: &mut Db,
    libs: &LibSet,
    trace: &Trace,
    set: &[String],
    repeats: usize,
) -> Result<()> {
    let job = Job::new(None);
    let wk = wire_knobs(set)?;
    let est = knobs(set)?;
    let (mut t, mut para) =
        timer_of(db, &est, &wk, &job).map_err(|d| anyhow::anyhow!("{name}: {}", d.message))?;
    t.update_full(&job)
        .map_err(|d| anyhow::anyhow!("{name}: {}", d.message))?;
    let res = resolve_design(db, trace)?;
    let limit = est.cone_limit.try_into().unwrap_or(u32::MAX);
    let snap = db.snapshot();
    let at = craft_db::DesignPlacement::of(db.id(), &snap);
    let (mut times, mut verts, mut ends, mut skipped) = (Vec::new(), Vec::new(), Vec::new(), 0_u64);
    // FNV-1a over the bits of every answer: equal digests are equal answers.
    let mut digest = 0xcbf2_9ce4_8422_2325_u64;
    let mut mix = |x: u64| {
        for b in x.to_le_bytes() {
            digest = (digest ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    let w0 = now();
    for s in &trace.steps {
        let Some(mv) = resize_move(&s.edit, &res, libs) else {
            continue;
        };
        for _ in 0..repeats {
            let call_job = Job::new(None);
            let e0 = now();
            let r = t.evaluate(&mv, SC, limit, &at, &mut para, &call_job);
            let dt = us(e0);
            match r {
                Ok(d) => {
                    times.push(dt);
                    verts.push(call_job.progress().done as f64);
                    ends.push(d.endpoints.len() as f64);
                    for (v, x) in &d.endpoints {
                        mix(u64::from(v.0));
                        mix(x[0].to_bits());
                        mix(x[1].to_bits());
                    }
                    mix(d.wns.to_bits());
                    mix(d.tns.to_bits());
                    mix(u64::from(d.truncated));
                }
                Err(_) => skipped += 1,
            }
        }
    }
    println!(
        "{name}: evaluate only, {} calls ({skipped} refused), wall {:.2} s, load average {:.1}",
        times.len(),
        secs(w0),
        load_average()
    );
    println!(
        "  per call: median {:.1} us, min {:.1} us, mean {:.1} us",
        med(times.iter().copied()),
        times.iter().copied().fold(f64::INFINITY, f64::min),
        times.iter().sum::<f64>() / times.len().max(1) as f64
    );
    println!("  digest of the answers: {digest:016x}");
    println!(
        "  cone vertices: median {:.0}, mean {:.1}, max {:.0}; endpoints changed: median {:.0}",
        med(verts.iter().copied()),
        verts.iter().sum::<f64>() / verts.len().max(1) as f64,
        verts.iter().copied().fold(0.0, f64::max),
        med(ends.iter().copied())
    );
    Ok(())
}

/// How far back a reader of the change log asks before a rebuild is cheaper: batches of `B`
/// edits (one commit each) are synced and read in full, and the time is set against building
/// the timer again.
fn change_log(name: &str, db: &mut Db, libs: &LibSet, trace: &Trace, set: &[String]) -> Result<()> {
    let job = Job::new(None);
    let k = knobs(set)?;
    let wk = wire_knobs(set)?;
    let res = resolve_design(db, trace)?;
    let (mut t, mut para) =
        timer_of(db, &k, &wk, &job).map_err(|d| anyhow::anyhow!("{}", d.message))?;
    t.update(&job)
        .map_err(|d| anyhow::anyhow!("{}", d.message))?;
    let mut fresh = Vec::new();
    for _ in 0..3 {
        let f0 = now();
        let (mut f, _fp) =
            timer_of(db, &k, &wk, &job).map_err(|d| anyhow::anyhow!("{}", d.message))?;
        f.update_full(&job)
            .map_err(|d| anyhow::anyhow!("{}", d.message))?;
        fresh.push(secs(f0));
    }
    let rebuild = best(fresh);
    println!(
        "{name}: change log, load average {:.1}; a fresh timer and full update takes {rebuild:.3} s",
        load_average()
    );
    println!("  batch  epochs  incremental_s  rebuilds  vs_fresh");
    // Every batch takes fresh edits that change the design: a repeated resize is no edit.
    let mut edits = trace
        .steps
        .iter()
        .filter(|s| matches!(s.edit, Edit::Resize { .. } | Edit::Move { .. }));
    for b in [1_usize, 4, 16, 64, 128, 256, 384, 512, 768, 1024] {
        let mut bufs = HashMap::new();
        let r0 = t.incr_stats().rebuilds;
        let mut times = Vec::new();
        for _ in 0..2 {
            for _ in 0..b {
                let s = edits
                    .next()
                    .context("the trace has too few resizes and moves; raise --steps")?;
                apply(db, &s.edit, &res, libs, &mut bufs)?;
            }
            let t0 = now();
            sync(&mut t, &mut para, db, &job).map_err(|d| anyhow::anyhow!("{}", d.message))?;
            t.update(&job)
                .map_err(|d| anyhow::anyhow!("{}", d.message))?;
            times.push(secs(t0));
        }
        let inc = best(times);
        println!(
            "  {b:>5}  {b:>6}  {inc:>13.4}  {:>8}  {:>7.2}",
            t.incr_stats().rebuilds - r0,
            inc / rebuild
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timing::design::{sky130, synthetic};
    use crate::timing::trace::generate;

    fn root() -> PathBuf {
        crate::xtask_dir().to_path_buf().join("..")
    }

    #[test]
    fn bench_reference_parses() {
        let r = load_reference(&root()).unwrap();
        assert!((r.targets.bytes_per_pin - 320.0).abs() < f64::EPSILON);
        assert!(r.targets.full_correlate_s.is_none_or(|t| t > 0.0));
        assert!((r.targets.resize_slack_us - 100.0).abs() < f64::EPSILON);
        assert!((r.targets.evaluate_us - 10.0).abs() < f64::EPSILON);
        assert!(r.regression.time_factor > 1.0 && r.regression.bytes_factor >= 1.0);
        for p in &r.design {
            assert!(p.cells > 0 && p.pins > p.cells && p.steps > 0, "{p:?}");
            assert!(
                p.bytes_per_pin.is_none_or(|b| b > 0.0) && p.load_average >= 0.0,
                "{p:?}"
            );
        }
        // The designs of the reference are designs the command builds.
        for p in &r.design {
            assert!(
                p.name == "ibex.minimal" || synth_cells(&p.name).is_some(),
                "unknown design {}",
                p.name
            );
        }
        // A misspelt field or known miss is an error.
        let text = std::fs::read_to_string(root().join(REFERENCE)).unwrap();
        assert!(parse_reference(&text.replace("evaluate_us", "evaluate_ms")).is_err());
        let bad = format!(
            "{text}\n[[design]]\nname = \"x\"\ncells = 1\npins = 2\nsteps = 1\nload_average = 1.0\nfull_correlate_s = 1.0\nresize_slack_us = 1.0\nevaluate_us = 1.0\nbytes_per_pin = 1.0\nknown_misses = [\"speed\"]\n"
        );
        assert!(parse_reference(&bad).is_err());
    }

    fn reference() -> Reference {
        parse_reference(
            "[targets]\nfull_correlate_s = 2.0\nresize_slack_us = 100.0\n\
             evaluate_us = 10.0\nbytes_per_pin = 320.0\n\
             [regression]\ntime_factor = 1.5\nbytes_factor = 1.02\n\
             [[design]]\nname = \"d\"\ncells = 10\npins = 40\nsteps = 5\nload_average = 1.0\n\
             full_correlate_s = 1.0\nresize_slack_us = 200.0\n\
             evaluate_us = 8.0\nbytes_per_pin = 300.0\nknown_misses = [\"resize_slack_us\"]\n",
        )
        .unwrap()
    }

    fn at_pins() -> Metrics {
        Metrics {
            name: "d".into(),
            cells: 10,
            pins: 40,
            steps: 5,
            full_correlate_s: 1.0,
            resize_slack_us: 200.0,
            evaluate_us: 8.0,
            bytes_per_pin: 300.0,
            ..Metrics::default()
        }
    }

    #[test]
    fn a_regression_or_an_unlisted_miss_fails() {
        let r = reference();
        assert_eq!(check(&at_pins(), &r), Vec::<String>::new());
        // 50 percent over the pinned time fails, below it does not.
        let m = Metrics {
            full_correlate_s: 1.49,
            ..at_pins()
        };
        assert_eq!(check(&m, &r), Vec::<String>::new());
        let m = Metrics {
            full_correlate_s: 1.51,
            ..at_pins()
        };
        let bad = check(&m, &r);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(
            bad[0].contains("full_correlate_s") && bad[0].contains("pinned"),
            "{bad:?}"
        );
        // Bytes have their own factor.
        let m = Metrics {
            bytes_per_pin: 307.0,
            ..at_pins()
        };
        assert!(check(&m, &r)[0].contains("bytes_per_pin"));
        // A target missed that is not listed fails even within the factor of the pin.
        let m = Metrics {
            evaluate_us: 11.0,
            ..at_pins()
        };
        let bad = check(&m, &r);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].contains("not a known miss"), "{bad:?}");
        // Another design size needs new pins.
        let m = Metrics {
            cells: 11,
            ..at_pins()
        };
        assert!(check(&m, &r)[0].contains("pin the numbers again"));
        // A NaN is a failure, not a pass.
        let m = Metrics {
            evaluate_us: f64::NAN,
            ..at_pins()
        };
        assert_ne!(check(&m, &r), Vec::<String>::new());
    }

    /// A number the reference does not pin (not measured in `correlate` mode yet) is not
    /// checked against a pin, and the report says so; a target it misses still fails.
    #[test]
    fn an_unpinned_number_is_skipped_and_named_and_its_target_still_holds() {
        let r = parse_reference(
            "[targets]\nresize_slack_us = 100.0\nevaluate_us = 10.0\nbytes_per_pin = 320.0\n\
             [regression]\ntime_factor = 1.5\nbytes_factor = 1.02\n\
             [[design]]\nname = \"d\"\ncells = 10\npins = 40\nsteps = 5\nload_average = 1.0\n\
             known_misses = [\"resize_slack_us\"]\n",
        )
        .unwrap();
        // Far above any pin it could have had: nothing is pinned, nothing regresses.
        let slow = Metrics {
            full_correlate_s: 1e6,
            resize_slack_us: 1e6,
            ..at_pins()
        };
        assert_eq!(check(&slow, &r), Vec::<String>::new());
        assert_eq!(
            unpinned(&slow, &r),
            [
                "full_correlate_s",
                "resize_slack_us",
                "evaluate_us",
                "bytes_per_pin"
            ]
        );
        // The targets that exist still hold: evaluate_us is not a known miss.
        let m = Metrics {
            evaluate_us: 11.0,
            ..at_pins()
        };
        let bad = check(&m, &r);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].contains("evaluate_us") && bad[0].contains("not a known miss"));
        // A fully pinned design names nothing.
        assert_eq!(unpinned(&at_pins(), &reference()), Vec::<&str>::new());
    }

    #[test]
    fn undo_to_takes_back_the_trace_and_never_the_setup() {
        use super::super::trace::Step;
        let libs = sky130().unwrap();
        let mut db = synthetic(&libs, 400, 3).unwrap();
        let orig = db.snapshot().design;
        let base = db.history().len();
        assert!(base >= 1, "the netlist is a group of the history");
        let mut steps = generate(&orig, 5, 30).unwrap().steps;
        // A step that changes nothing: a buffer that is not there. It still commits a group.
        let q = steps[0].query.clone();
        steps.insert(
            0,
            Step {
                edit: Edit::RemoveBuffer {
                    inst: "nobuf".into(),
                },
                query: q,
            },
        );
        let trace = Trace { steps };
        let res = resolve_design(&db, &trace).unwrap();
        let job = Job::new(None);
        let k = knobs(&[]).unwrap();
        let (mut t, mut para) = timer_of(&db, &k, &WireKnobs::default(), &job).unwrap();
        t.update(&job).unwrap();
        let mut bufs = HashMap::new();
        for s in &trace.steps {
            apply(&mut db, &s.edit, &res, &libs, &mut bufs).unwrap();
        }
        assert!(!db.snapshot().design.content_eq(&orig));
        assert_eq!(db.history().len(), base + trace.steps.len());
        undo_to(&mut db, &mut t, &mut para, base, &job).unwrap();
        assert!(db.snapshot().design.content_eq(&orig));
        assert_eq!(db.history().len(), base);
        // Asked again, it takes back nothing: the setup stays.
        undo_to(&mut db, &mut t, &mut para, base, &job).unwrap();
        assert_eq!(db.history().len(), base);
        assert!(db.snapshot().design.content_eq(&orig));
    }

    #[test]
    fn the_reference_is_checked_only_for_the_pinned_run() {
        let mut o = Opts {
            designs: vec![],
            trace: "gen".into(),
            seed: SEED,
            steps: None,
            repeat: 3,
            set: vec![],
            sweep: None,
            write_trace: None,
            threads: 16,
            pin: false,
            change_log: false,
            evaluate_only: None,
        };
        assert_eq!(reference_skipped(&o), None);
        o.trace = "t.jsonl".into();
        assert!(reference_skipped(&o).unwrap().contains("file"));
        o.trace = "gen".into();
        o.steps = Some(50);
        assert!(reference_skipped(&o).unwrap().contains("steps"));
        o.steps = None;
        o.seed = SEED + 1;
        assert!(reference_skipped(&o).unwrap().contains("seed"));
        o.seed = SEED;
        o.set = vec!["timing.grain=1".into()];
        assert!(reference_skipped(&o).unwrap().contains("knob"));
        o.set.clear();
        o.threads = 4;
        assert!(reference_skipped(&o).unwrap().contains("threads"));
    }

    #[test]
    fn designs_are_named() {
        assert_eq!(synth_cells("synth-1m"), Some(1_000_000));
        assert_eq!(synth_cells("synth-20k"), Some(20_000));
        assert_eq!(synth_cells("synth-"), None);
        assert_eq!(synth_cells("ibex.minimal"), None);
    }

    #[test]
    fn knobs_take_a_set_and_refuse_a_bad_one() {
        let k = knobs(&["timing.grain=16".into(), "timing.level_spare=0.25".into()]).unwrap();
        assert_eq!(k.grain, 16);
        assert!((k.level_spare - 0.25).abs() < f64::EPSILON);
        assert_eq!(k.wire, "steiner");
        assert_eq!(knobs(&["timing.wire=none".into()]).unwrap().wire, "none");
        assert!(knobs(&["timing.grain=0".into()]).is_err());
        assert!(knobs(&["timing.nothing=1".into()]).is_err());
        assert!(knobs(&["timing.grain".into()]).is_err());
    }
}
