//! The pin times of a checkpoint under several timing models: the reading side of
//! `bench timing-correlate --predict`.
//!
//! `read_many` is a hidden harness entry point (as [`super::reference::measure`]). It loads a
//! checkpoint into a `Db` of its own, and for each [`Candidate`] builds one timer (a knob set,
//! the buffered-net model or not, and the placement: none, the trial placement of
//! `synth.wire.*`, or the committed placement of the checkpoint) and reads the late arrival and
//! slack of every pin of a data net and the slack of every endpoint. It also returns the
//! structure of the nets (driver pin, sink pins, the kind of the driver cell), so the caller can
//! match pins of two checkpoints by instance path and through buffers and inverter pairs.
//!
//! Work and memory: one timer at a time, the database, one trial overlay shared by the
//! candidates that ask for it, and per candidate 32 bytes per pin plus the flat name of every
//! pin. The reads walk every pin serially (as `reference`). The code reads no clock: the caller
//! passes `now`. Nothing here is a pass and nothing changes the database.

use std::path::Path;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_core::id::{DpRegionId, NetId};
use sc_core::names::NameLookup as _;
use sc_db::library::Repeater;
use sc_db::{DesignPlacement, PlacementOverlay, PlacementView, Role};
use sc_synth::WireTrialKnobs;
use sc_timing::{El, Estimator, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

use sc_opt::trial::trial_placement;

/// Where a candidate's timer gets its positions from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// No position: the wire model of the candidate must be `none`.
    None,
    /// The trial placement of `synth.wire.*` (`trial_placement`), made once per call.
    Trial,
    /// The committed placement of the checkpoint.
    Committed,
}

/// One timing model: the knobs that make it and where its positions come from.
#[derive(Clone, Debug)]
pub struct Candidate {
    /// The name in the report.
    pub name: String,
    /// `NAME=VALUE` knobs set on top of the base ones (`timing.delay_calc`, `timing.wire`,
    /// `timing.buffered`).
    pub knobs: Vec<String>,
    /// The positions.
    pub placement: Placement,
}

/// What a driver cell is, from its Liberty cell and never from its name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriverKind {
    /// A port, or a cell the library set does not know.
    Other,
    /// A buffer.
    Buffer,
    /// An inverter.
    Inverter,
    /// A cell with a sequential part.
    Sequential,
    /// Any other cell.
    Logic,
}

/// A net of the timer that carries data: its driver pin and its sinks.
#[derive(Clone, Debug)]
pub struct NetStruct {
    /// The flat name of the driver pin (a port has no `/`).
    pub driver: String,
    /// What the driver is.
    pub kind: DriverKind,
    /// The library cell of the driver, empty for a port.
    pub cell: String,
    /// The flat names of the sink pins and output ports, in graph order.
    pub sinks: Vec<String>,
}

/// The late values of one pin.
#[derive(Clone, Copy, Debug)]
pub struct PinTimes {
    /// The late arrival per edge (rise, fall) in ps, NaN where there is none.
    pub arrival: [f64; 2],
    /// The late slack of the pin in ps (the worse edge), infinity when unconstrained.
    pub slack: f64,
    /// The earliest late required time of the pin over its tags and edges in ps, infinity when
    /// unconstrained (the scalar the timer view reads).
    pub required: f64,
}

/// Which side of an arithmetic region a role net is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RoleSide {
    /// An operand bit or the carry-in (`A`, `B`, `Cin`, `FuseA`, `FuseB`).
    Operand,
    /// A sum bit or the carry-out (`Sum`, `Cout`).
    Result,
}

/// A net that is a role of an arithmetic region, read at its driver pin.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleNet {
    /// The flat name of the driver pin, as in [`NetStruct::driver`].
    pub driver: String,
    /// The side of the region.
    pub side: RoleSide,
    /// The name of the region record.
    pub region: String,
    /// The role in the region (`Sum(3)`, `A(0)`).
    pub role: String,
}

/// One timer's answer.
#[derive(Clone, Debug, Default)]
pub struct Reading {
    /// The name of the candidate.
    pub name: String,
    /// The nets, in graph order.
    pub nets: Vec<NetStruct>,
    /// The times of the pins of `nets`: per net the driver, then its sinks.
    pub pins: Vec<PinTimes>,
    /// The late slack of every constrained endpoint, by endpoint name.
    pub endpoints: Vec<(String, f64)>,
    /// The role nets of the arithmetic regions of the checkpoint, in region order, then port
    /// order. A net that is a role of several regions is listed once per role.
    pub roles: Vec<RoleNet>,
    /// Seconds to build, update and read, by the caller's clock.
    pub secs: f64,
}

pub(crate) fn late_arrival(t: &mut Timer, v: VertexId) -> Result<[f64; 2], Diagnostic> {
    let mut best = [f64::NAN; 2];
    for i in 0..t.scenarios().len() {
        let sc = Scenario(u16::try_from(i).unwrap_or(u16::MAX));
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

fn late_required(t: &mut Timer, v: VertexId) -> Result<f64, Diagnostic> {
    let mut best = f64::INFINITY;
    for i in 0..t.scenarios().len() {
        let sc = Scenario(u16::try_from(i).unwrap_or(u16::MAX));
        for (_, a) in t.required(v, sc)? {
            for &x in &a[El::Late.idx()] {
                if x.is_finite() && x < best {
                    best = x;
                }
            }
        }
    }
    Ok(best)
}

/// Reads the checkpoint `ckpt` with each candidate.
///
/// `sets` are knobs of the whole call; a candidate adds its own. `scratch` is a folder for the
/// copy of the checkpoint. `now` gives seconds from any origin.
///
/// # Errors
/// What the load, the trial placement or a timer report.
#[doc(hidden)]
pub fn read_many(
    host: &crate::Host<'_>,
    ckpt: &Path,
    scratch: &Path,
    sets: &[String],
    candidates: &[Candidate],
    now: &dyn Fn() -> f64,
) -> Result<Vec<Reading>, Diagnostic> {
    let mut ctx = (host.load)(ckpt, scratch, sets)?;
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        )
    })?;
    let trial: Option<PlacementOverlay> =
        if candidates.iter().any(|c| c.placement == Placement::Trial) {
            let k = WireTrialKnobs::from_values(&ctx.env.knobs)?;
            Some(trial_placement(&snap, &k, &mut ctx.env)?.overlay)
        } else {
            None
        };
    let committed = DesignPlacement::of(ctx.db.id(), &snap);
    let mut out = Vec::new();
    for c in candidates {
        let started = now();
        let mut knobs = ctx.env.knobs.clone();
        for s in &c.knobs {
            let (k, v) = (host.parse_set)(s)?;
            knobs.insert(k, v);
        }
        let tk = TimingKnobs::from_values(&knobs)?;
        let wk = WireKnobs::from_values(&knobs)?;
        let env = sc_kernel::Env {
            knobs,
            ..sc_kernel::Env::default()
        };
        let model = sc_opt::buffered::of_knobs_spacing(&env, libs, &tk, &wk)?;
        let at: &dyn PlacementView = match (c.placement, &trial) {
            (Placement::Trial, Some(o)) => o,
            _ => &committed,
        };
        let (mut t, _) = match c.placement {
            Placement::None => {
                Timer::new_buffered(&snap, &tk, &wk, model.as_ref().map(|m| &m.0), &ctx.env.job)?
            }
            _ => Timer::new_placed(
                &snap,
                at,
                &mut Estimator::new(),
                &tk,
                &wk,
                model.as_ref().map(|m| &m.0),
                &ctx.env.job,
            )?,
        };
        t.update_full(&ctx.env.job)?;
        let mut r = read_timer(&mut t, libs)?;
        r.roles = role_nets(&t, &snap.design);
        r.name.clone_from(&c.name);
        r.secs = now() - started;
        out.push(r);
    }
    Ok(out)
}

/// The role nets of the arithmetic regions of `d` that have a driver in the timer `t`. Only the
/// roles of adders, sums and products (not the selects and data of memory reads) are listed.
fn role_nets(t: &Timer, d: &sc_db::Design) -> Vec<RoleNet> {
    let mut out = Vec::new();
    for r in 0..d.dp_regions.len() {
        let id = DpRegionId::new(r);
        if d.dp_regions.record(id).is_none() {
            continue;
        }
        let region = d.name(*d.dp_regions.name.get(r)).to_owned();
        for &(role, net, _) in d.dp_regions.ports(id) {
            let Some(net) = net else { continue };
            let side = match role {
                Role::A(_) | Role::B(_) | Role::Cin | Role::FuseA(..) | Role::FuseB(..) => {
                    RoleSide::Operand
                }
                Role::Sum(_) | Role::Cout => RoleSide::Result,
                Role::Row(..) | Role::RData(_) => continue,
            };
            let driver = t
                .flat_net(NetId::new(net.raw()))
                .and_then(|n| t.net_driver(n));
            if let Some(v) = driver {
                out.push(RoleNet {
                    driver: t.name(v),
                    side,
                    region: region.clone(),
                    role: format!("{role:?}"),
                });
            }
        }
    }
    out
}

fn read_timer(t: &mut Timer, libs: &sc_db::LibSet) -> Result<Reading, Diagnostic> {
    let slack = t.pin_slack_all(Scenario::WORST, El::Late)?;
    let mut r = Reading::default();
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
        let cell = t.cell_name(d).unwrap_or_default();
        let kind = match libs.cell(&cell).map(|c| libs.master(c)) {
            None => DriverKind::Other,
            Some(m) if m.seq.is_some() => DriverKind::Sequential,
            Some(m) => match m.repeater().map(|p| p.kind) {
                Some(Repeater::Buffer) => DriverKind::Buffer,
                Some(Repeater::Inverter) => DriverKind::Inverter,
                None => DriverKind::Logic,
            },
        };
        r.nets.push(NetStruct {
            driver: t.name(d),
            kind,
            cell,
            sinks: sinks.iter().map(|&s| t.name(s)).collect(),
        });
        for v in std::iter::once(d).chain(sinks) {
            r.pins.push(PinTimes {
                arrival: late_arrival(t, v)?,
                slack: slack.get(v.0 as usize).copied().unwrap_or(f64::INFINITY),
                required: late_required(t, v)?,
            });
        }
    }
    let eps: Vec<(usize, f64)> = t.endpoint_slacks(Scenario::WORST, El::Late)?;
    for (i, s) in eps {
        let v = t.endpoints()[i].vertex;
        r.endpoints.push((t.name(v), s));
    }
    Ok(r)
}
