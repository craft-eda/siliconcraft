//! `synth.map` with `map.scope = critical | noncritical`: the region of each module is picked
//! from the slack of the gates of an earlier map, covered apart under the provider's times
//! and spliced into the netlist in one transaction.
//!
//! The provider is asked serially before the parallel covers; the covers run one task per
//! region (`sc_kernel::try_map`, results in module order); the splices run serially in module
//! order. So the netlist is the same at any thread count.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::{BModuleId, BitIr, Lit};
use sc_core::id::{InstId, NetId};
use sc_db::{MasterRef, Snapshot};
use sc_kernel::Env;
use sc_synth::codes::{SYN0414, SYN0415};
use sc_synth::timing::wire_model;
use sc_synth::{
    CellLine, Critical, CutRank, DelayMode, LIT_NETS, LitNets, MAP_RECORD, MapKnobs, MapOpts,
    MapRecord, MatchLib, ModuleNets, ModuleTimes, ProviderKnobs, Region, RegionRun, Relax,
    StoredLitNets, TimingProvider, cover_region, is_buffer, next_names, region, seq_work, splice,
};
use sc_timing::{TimingKnobs, WireKnobs};

use super::provider::{NetlistTiming, ProviderOpts};

/// What a scoped map did.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ScopeReport {
    /// The modules with a non-empty region.
    pub regions: u32,
    /// The gates the regions replaced.
    pub replaced: u32,
    /// The gates the splices made.
    pub created: u32,
    /// The gates the exclusions kept out of the scope.
    pub excluded: u32,
    /// The outputs of the region covers relaxed to their delay-optimal arrival.
    pub relaxed: u32,
    /// The worst gate slack before the map, in ps.
    pub worst_slack_before_ps: Option<f64>,
}

/// The outcome of [`plan`]: the transaction to commit, or nothing to do.
pub(super) enum Planned {
    /// Nothing to remap: the note says why.
    Noop(Diagnostic),
    /// The new literal table and map record, and the report; the splices are in the
    /// transaction.
    Spliced(LitNets, MapRecord, ScopeReport),
}

/// A provider on the netlist of `snap`.
pub(super) fn provider(
    env: &Env,
    snap: &Snapshot,
    nets: LitNets,
) -> Result<NetlistTiming, Diagnostic> {
    let pk = ProviderKnobs::from_values(&env.knobs)?;
    let tk = TimingKnobs::from_values(&env.knobs)?;
    let wk = WireKnobs::from_values(&env.knobs)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.delay and .wire to their values"
    )]
    let (delay, wire) = (
        DelayMode::from_knob(&pk.delay).expect("a delay mode of the knob"),
        wire_model(&pk.wire).expect("a wire model of the knob"),
    );
    NetlistTiming::new(snap, &tk, &wk, ProviderOpts { delay }, wire, nets, &env.job)
}

/// The least finite slack of the gates of `nets`, in ps.
pub(super) fn worst_gate_slack(
    prov: &mut NetlistTiming,
    nets: &LitNets,
    job: &sc_kernel::Job,
) -> Result<Option<f64>, Diagnostic> {
    let mut worst: Option<f64> = None;
    for e in &nets.modules {
        let lits: Vec<Lit> = e.gates.iter().map(|g| g.0).collect();
        for s in prov.slack(e.bit, &lits, job)? {
            if s.is_finite() {
                worst = Some(worst.map_or(s, |w: f64| w.min(s)));
            }
        }
    }
    Ok(worst)
}

/// The readers of each net of the design: the instances with a pin on it, and the nets with
/// a port. One pass over the pins and ports.
struct Readers {
    pins: Vec<(u32, u32)>,
    ports: BTreeSet<u32>,
}

impl Readers {
    fn new(d: &sc_db::Design) -> Readers {
        let mut pins = Vec::new();
        for p in 0..d.pins.len() {
            if *d.pins.alive.get(p)
                && let Some(n) = *d.pins.net.get(p)
            {
                pins.push((n.raw(), d.pins.inst.get(p).raw()));
            }
        }
        pins.sort_unstable();
        let mut ports = BTreeSet::new();
        for p in 0..d.ports.len() {
            let id = sc_core::id::PortId::new(p);
            if d.ports.is_alive(id)
                && let Some(n) = d.ports.net_of(id)
            {
                ports.insert(n.raw());
            }
        }
        Readers { pins, ports }
    }

    /// The instances with a pin on net `n`.
    fn insts(&self, n: NetId) -> impl Iterator<Item = u32> + '_ {
        let lo = self.pins.partition_point(|e| e.0 < n.raw());
        self.pins[lo..]
            .iter()
            .take_while(move |e| e.0 == n.raw())
            .map(|e| e.1)
    }

    /// Whether net `n` is read by anything but the instances of `region`.
    fn outside(&self, n: NetId, region: &BTreeSet<u32>) -> bool {
        self.ports.contains(&n.raw()) || self.insts(n).any(|i| !region.contains(&i))
    }
}

/// The gates that another step touched: no map row or another master, a buffer, or a pin on
/// a net that a buffer drives or reads. Ascending instance IDs.
fn excluded_gates(d: &sc_db::Design, nets: &LitNets, record: &MapRecord) -> BTreeSet<u32> {
    let libs = d.libs.as_deref();
    let buffer = |i: u32| match (*d.insts.master.get(i), libs) {
        (MasterRef::LibCell(c), Some(l)) => is_buffer(l.master(c)),
        _ => false,
    };
    let mut buffer_nets: BTreeSet<u32> = BTreeSet::new();
    for i in 0..d.insts.len() {
        if *d.insts.alive.get(i) && buffer(i) {
            for p in d.pins_of(InstId::new(i)) {
                if let Some(n) = *d.pins.net.get(p.raw()) {
                    buffer_nets.insert(n.raw());
                }
            }
        }
    }
    let mut out = BTreeSet::new();
    for e in &nets.modules {
        for &(_, i) in &e.gates {
            let live = i.raw() < d.insts.len() && *d.insts.alive.get(i.raw());
            let touched = !live
                || match *d.insts.master.get(i.raw()) {
                    MasterRef::LibCell(c) => record.cell(i) != Some(c),
                    MasterRef::Module(_) => true,
                }
                || buffer(i.raw())
                || d.pins_of(i).iter().any(|p| {
                    d.pins
                        .net
                        .get(p.raw())
                        .is_some_and(|n| buffer_nets.contains(&n.raw()))
                });
            if touched {
                out.insert(i.raw());
            }
        }
    }
    out
}

/// One region to cover: its module, entry, region, outputs and times.
struct Job1 {
    m: BModuleId,
    e: ModuleNets,
    region: Region,
    outputs: Vec<Lit>,
    times: ModuleTimes,
}

/// Picks the regions, covers them and splices them into `t`.
#[allow(
    clippy::too_many_lines,
    reason = "the steps of one scoped map, in order"
)]
pub(super) fn plan(
    env: &Env,
    snap: &Snapshot,
    t: &mut sc_db::Txn<'_>,
    bit: &BitIr,
    lib: &MatchLib,
    map: &MapKnobs,
    opts: MapOpts,
) -> Result<Planned, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let design = &snap.design;
    let (Some(stored), Some(record)) = (
        design.ext::<StoredLitNets>(&LIT_NETS),
        design.ext::<MapRecord>(&MAP_RECORD),
    ) else {
        return Err(one(Diagnostic::new(
            SYN0415,
            format!(
                "map.scope = {} needs the netlist, literal table and map record of an earlier map: run synth.map with map.scope = all first",
                map.scope
            ),
        )));
    };
    let Some(lib_set) = design.libs.as_deref() else {
        return Err(one(Diagnostic::new(
            sc_synth::codes::SYN0507,
            "the design holds no library set: run `lib.load` first",
        )));
    };
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps map.critical to its values"
    )]
    let critical = Critical::from_knobs(
        &map.critical,
        map.critical_slack,
        map.critical_range,
        map.critical_percent,
    )
    .expect("a selector of the knob");
    let nets = stored.lit_nets();
    let work = seq_work(bit, lib, &opts)?;
    let mut prov = provider(env, snap, nets.clone()).map_err(one)?;
    let job = &env.job;
    // The slack of every gate, in module order, then gate order.
    let mut slack = Vec::new();
    let mut ids = Vec::new();
    for e in &nets.modules {
        let lits: Vec<Lit> = e.gates.iter().map(|g| g.0).collect();
        slack.extend(prov.slack(e.bit, &lits, job).map_err(one)?);
        ids.extend(e.gates.iter().map(|g| g.1.raw()));
    }
    let picked = critical.pick(&slack, &ids);
    let worst = slack
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .min_by(f64::total_cmp);
    let excluded = excluded_gates(design, &nets, record);
    let is_excluded = |i: InstId| excluded.contains(&i.raw());
    let readers = Readers::new(design);
    let crit = map.scope == "critical";
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "the knob registry keeps map.scope_halo in 0..=8"
    )]
    let halo = if crit { map.scope_halo as u32 } else { 0 };
    let mut jobs: Vec<Job1> = Vec::new();
    let mut k = 0;
    let mut n_excluded = 0u32;
    for e in &nets.modules {
        let mut roots = Vec::new();
        for &(l, i) in &e.gates {
            let p = picked[k];
            k += 1;
            if is_excluded(i) {
                n_excluded += 1;
            } else if p == crit {
                roots.push((l, i));
            }
        }
        if roots.is_empty() {
            continue;
        }
        let reg = region(&work, e.bit, e, &roots, halo, &is_excluded);
        let insts: BTreeSet<u32> = reg.gates.iter().map(|g| g.1.raw()).collect();
        let outputs: Vec<Lit> = reg
            .gates
            .iter()
            .filter(|(l, _)| e.net(*l).is_some_and(|n| readers.outside(n, &insts)))
            .map(|g| g.0)
            .collect();
        let gate_ids: Vec<InstId> = insts.iter().map(|&i| InstId::new(i)).collect();
        let b = prov
            .times(e.bit, &gate_ids, &reg.leaves, &outputs, job)
            .map_err(one)?;
        jobs.push(Job1 {
            m: e.bit,
            e: e.clone(),
            region: reg,
            outputs,
            times: ModuleTimes::from_bounds(&b),
        });
    }
    if jobs.is_empty() {
        return Ok(Planned::Noop(
            Diagnostic::new(
                SYN0414,
                format!(
                    "map.scope = {} with map.critical = {}: no gate is in the scope ({} gates, {} excluded); the netlist is unchanged",
                    map.scope,
                    map.critical,
                    slack.len(),
                    n_excluded
                ),
            )
            .with_payload(serde_json::json!({
                "scope": map.scope, "critical": map.critical,
                "gates": slack.len(), "excluded": n_excluded,
            })),
        ));
    }
    let pk = ProviderKnobs::from_values(&env.knobs).map_err(one)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.wire to its values"
    )]
    let wire = wire_model(&pk.wire).expect("a wire model of the knob");
    let model = CellLine::new(lib_set, lib, map.gain, map.fanout_term);
    let run = RegionRun {
        model: &model,
        wire: &*wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: if map.relax == "worst" {
            Relax::Worst
        } else {
            Relax::PerOutput
        },
    };
    let covers = sc_kernel::try_map(&jobs, |_, j| {
        cover_region(
            &work, j.m, &j.e, &j.region, &j.outputs, &j.times, lib, &opts, &run,
        )
    })
    .map_err(one)?;
    let mut names = next_names(design);
    let mut table: BTreeMap<u32, ModuleNets> = nets
        .modules
        .iter()
        .map(|e| (e.bit.raw(), e.clone()))
        .collect();
    let mut report = ScopeReport {
        excluded: n_excluded,
        worst_slack_before_ps: worst,
        ..ScopeReport::default()
    };
    let (mut removed, mut added) = (Vec::new(), Vec::new());
    for (j, c) in jobs.iter().zip(&covers) {
        let next = names.entry(j.e.module.raw()).or_insert(0);
        let s = splice(&work, t, lib_set, &j.e, &j.region, &j.outputs, c, next).map_err(one)?;
        report.regions += 1;
        report.replaced += u32::try_from(s.deleted.len()).unwrap_or(u32::MAX);
        report.created += u32::try_from(s.created.len()).unwrap_or(u32::MAX);
        report.relaxed += c.timing.as_ref().map_or(0, |t| t.relaxed);
        removed.extend(s.deleted);
        added.extend(s.created);
        table.insert(j.m.raw(), s.nets);
    }
    let lit_nets = LitNets {
        modules: table.into_values().collect(),
    };
    Ok(Planned::Spliced(
        lit_nets,
        record.edited(&removed, &added),
        report,
    ))
}

/// Stores the literal table and the map record in `t`.
pub(super) fn store(
    t: &mut sc_db::Txn<'_>,
    nets: &LitNets,
    record: MapRecord,
) -> Result<(), Diagnostic> {
    t.set_extension(Arc::new(StoredLitNets::new(nets)))
        .map_err(Diagnostic::from)?;
    t.set_extension(Arc::new(record))
        .map_err(Diagnostic::from)?;
    Ok(())
}
