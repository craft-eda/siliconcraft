//! The datapath regions of a placed checkpoint: the reading side of
//! `bench timing-correlate --placed DIR --regions`.
//!
//! `read` is a hidden harness entry point (as [`super::predict::read_many`]). It builds one
//! timer on the committed placement with the Steiner wires and, for each live datapath region,
//! reads the area and the number of the cells that carry its tag (`insts.dp_region`), the late
//! arrival at the nets of its operand roles and the worst late slack at the nets of its result
//! roles (the sum bits and the carry out). A role net is read at its driver pin, so a buffer
//! tree that the flow put behind the driver is part of the net and not of the region.
//!
//! Work and memory: one timer and one pass over the instance rows; per region the pins of its
//! role nets. Nothing is a pass and nothing changes the database.

use std::collections::BTreeMap;
use std::path::Path;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_core::id::{DpRegionId, InstId, NetId};
use sc_core::names::NameLookup as _;
use sc_db::{ArithKind, DesignPlacement, MasterRef, Role, Snapshot};
use sc_kernel::Ctx;
use sc_timing::{El, Estimator, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

/// The least, the greatest and the spread of a set of times, in ps.
#[derive(Debug, Clone, PartialEq)]
pub struct Spread {
    /// The least.
    pub min: f64,
    /// The greatest.
    pub max: f64,
}

impl Spread {
    /// The greatest minus the least.
    #[must_use]
    pub fn spread(&self) -> f64 {
        self.max - self.min
    }
}

/// What the placed design says about one region.
#[derive(Debug, Clone, PartialEq)]
pub struct RegionRow {
    /// The name of the region record.
    pub region: String,
    /// What it computes (`add` for an adder).
    pub kind: String,
    /// The operand width.
    pub width: u32,
    /// The architecture code of the record.
    pub arch: u32,
    /// The live cells that carry the tag of the region.
    pub cells: u64,
    /// Their area in um2.
    pub area_um2: f64,
    /// The late arrival at the nets of the operand roles.
    pub operand_arrival: Option<Spread>,
    /// The late slack at the nets of the result roles (the least is the worst).
    pub result_slack: Option<Spread>,
    /// Role nets of the region that the timer has no driver for.
    pub unread: u64,
}

fn load(path: &Path, scratch: &Path, sets: &[String]) -> Result<Ctx, Diagnostic> {
    let (db, _) = sc_db::checkpoint::read(path, scratch, &crate::sections::section_registry())?;
    let mut ctx = Ctx::new(db);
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

fn late_arrival(t: &mut Timer, v: VertexId) -> Result<Option<f64>, Diagnostic> {
    let mut best: Option<f64> = None;
    for i in 0..t.scenarios().len() {
        let sc = Scenario(u16::try_from(i).unwrap_or(u16::MAX));
        for (_, a) in t.arrival(v, sc)? {
            for &x in &a[El::Late.idx()] {
                if x.is_finite() && best.is_none_or(|b| x > b) {
                    best = Some(x);
                }
            }
        }
    }
    Ok(best)
}

fn spread(v: &[f64]) -> Option<Spread> {
    let min = v.iter().copied().reduce(f64::min)?;
    let max = v.iter().copied().reduce(f64::max)?;
    Some(Spread { min, max })
}

/// The rows of the regions of `snap`, timed on its committed placement with the knobs of `ctx`.
///
/// # Errors
/// What the timer build or update reports.
pub fn read_snapshot(ctx: &mut Ctx, snap: &Snapshot) -> Result<Vec<RegionRow>, Diagnostic> {
    let d = &snap.design;
    let libs = d.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        )
    })?;
    // The cells of each region: one pass over the instance rows.
    let mut cells: BTreeMap<u32, (u64, f64)> = BTreeMap::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let Some(r) = d.insts.dp_region_of(InstId::new(i)) else {
            continue;
        };
        let e = cells.entry(r.raw()).or_insert((0, 0.0));
        if let MasterRef::LibCell(c) = d.insts.master.get(i) {
            e.0 += 1;
            e.1 += libs.master(*c).area_um2.unwrap_or(0.0);
        }
    }
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let placement = DesignPlacement::of(ctx.db.id(), snap);
    let (mut t, _) = Timer::new_placed(
        snap,
        &placement,
        &mut Estimator::new(),
        &tk,
        &wk,
        None,
        &ctx.env.job,
    )?;
    t.update_full(&ctx.env.job)?;
    let slack = t.pin_slack_all(Scenario::WORST, El::Late)?;
    let mut out = Vec::new();
    for r in 0..d.dp_regions.len() {
        let id = DpRegionId::new(r);
        let Some(rec) = d.dp_regions.record(id) else {
            continue;
        };
        let (mut arrive, mut slacks, mut unread) = (Vec::new(), Vec::new(), 0u64);
        for &(role, net, _) in d.dp_regions.ports(id) {
            let Some(net) = net else { continue };
            let driver = t
                .flat_net(NetId::new(net.raw()))
                .and_then(|n| t.net_driver(n));
            let Some(v) = driver else {
                unread += 1;
                continue;
            };
            match role {
                Role::A(_) | Role::B(_) => {
                    if let Some(a) = late_arrival(&mut t, v)? {
                        arrive.push(a);
                    }
                }
                Role::Sum(_) | Role::Cout => {
                    if let Some(&s) = slack.get(v.0 as usize)
                        && s.is_finite()
                    {
                        slacks.push(s);
                    }
                }
                _ => {}
            }
        }
        let (n, area) = cells.get(&r).copied().unwrap_or((0, 0.0));
        out.push(RegionRow {
            region: d.name(*d.dp_regions.name.get(r)).to_owned(),
            kind: match rec.kind {
                ArithKind::Add => "add".to_owned(),
                other => format!("{other:?}").to_lowercase(),
            },
            width: rec.width,
            arch: rec.arch,
            cells: n,
            area_um2: area,
            operand_arrival: spread(&arrive),
            result_slack: spread(&slacks),
            unread,
        });
    }
    Ok(out)
}

/// The rows of the regions of the checkpoint `ckpt`.
///
/// `sets` are knobs of the call (`NAME=VALUE`); `scratch` is a folder for the copy of the
/// checkpoint.
///
/// # Errors
/// What the load or the timer reports.
#[doc(hidden)]
pub fn read(ckpt: &Path, scratch: &Path, sets: &[String]) -> Result<Vec<RegionRow>, Diagnostic> {
    let mut ctx = load(ckpt, scratch, sets)?;
    let snap = ctx.db.snapshot();
    read_snapshot(&mut ctx, &snap)
}
