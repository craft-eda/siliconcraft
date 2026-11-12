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
use sc_core::names::NameLookup;
use sc_db::{MasterRef, Snapshot};
use sc_kernel::Env;
use sc_synth::codes::{SYN0414, SYN0415, SYN0417, SYN0418};
use sc_synth::timing::{BufferedWire, WireModel, wire_model};
use sc_synth::{Bounds, ModIndex, copies_by_origin, copy_nets, copy_origins};
use sc_synth::{
    CellLine, Critical, CutRank, DelayMode, LIT_NETS, LitNets, MAP_RECORD, MapKnobs, MapOpts,
    MapRecord, MatchLib, ModuleNets, ModuleTimes, ProviderKnobs, Region, RegionRun, Relax,
    StoredLitNets, cover_region, is_buffer, next_names, region, seq_work, splice,
};

use super::provider::NetlistTiming;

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
    /// The copies of a module (`design.uniquify`) that a region was spliced into besides the
    /// module the literal table names.
    pub copies: u32,
    /// The notes of the planning, in module order.
    pub notes: Vec<Diagnostic>,
}

/// The outcome of [`plan`]: the transaction to commit, or nothing to do.
pub(super) enum Planned {
    /// Nothing to remap: the note says why, and the report what was looked at.
    Noop(Diagnostic, ScopeReport),
    /// The new literal table and map record, and the report; the splices are in the
    /// transaction.
    Spliced(LitNets, MapRecord, ScopeReport),
}

/// A provider on the netlist of `snap`.
pub(super) fn provider(
    env: &mut Env,
    snap: &Snapshot,
    nets: LitNets,
) -> Result<NetlistTiming, Diagnostic> {
    let pk = ProviderKnobs::from_values(&env.knobs)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.delay and .wire to their values"
    )]
    let (delay, wire) = (
        DelayMode::from_knob(&pk.delay).expect("a delay mode of the knob"),
        wire_model(&pk.wire).expect("a wire model of the knob"),
    );
    super::provider::build_provider(env, snap, nets, delay, wire)
}

/// `wire` with the buffered-net model of `timing.buffered` on top, as the timer of the provider
/// has it.
fn buffered_wire(
    env: &Env,
    libs: &sc_db::LibSet,
    wire: Box<dyn WireModel>,
) -> Result<Box<dyn WireModel>, Diagnostic> {
    let tk = sc_timing::TimingKnobs::from_values(&env.knobs)?;
    let wk = sc_timing::WireKnobs::from_values(&env.knobs)?;
    Ok(
        match crate::timing::buffered::of_knobs(env, libs, &tk, &wk)? {
            Some((b, _)) => Box::new(BufferedWire::new(wire, b.model)),
            None => wire,
        },
    )
}

/// Each module of `nets` with its copies (`design.uniquify`): the entry of the table first,
/// then one entry per copy, read by name ([`copy_nets`]), ascending by copy.
///
/// # Errors
/// `SYN0417` when a copy lacks a net or gate of the entry.
pub(super) fn groups(
    d: &sc_db::Design,
    nets: &LitNets,
) -> Result<Vec<Vec<ModuleNets>>, Diagnostic> {
    let by_origin = copies_by_origin(&copy_origins(d));
    let ix = (!by_origin.is_empty()).then(|| ModIndex::new(d));
    let mut out = Vec::with_capacity(nets.modules.len());
    for e in &nets.modules {
        let mut g = vec![e.clone()];
        if let (Some(ix), Some(cs)) = (&ix, by_origin.get(&e.module.raw())) {
            for &c in cs {
                let name =
                    |m: sc_core::id::ModuleId| d.name(*d.modules.name.get(m.raw())).to_owned();
                g.push(copy_nets(d, ix, e, c).map_err(|why| {
                    Diagnostic::new(
                        SYN0417,
                        format!(
                            "copy {} of module {}: {why}; the netlist is unchanged",
                            name(c),
                            name(e.module)
                        ),
                    )
                })?);
            }
        }
        out.push(g);
    }
    Ok(out)
}

/// `SYN0537` for a table with copies of a gate: a scoped map cannot tell them apart.
fn refuse_copies(nets: &LitNets) -> Result<(), Diagnostic> {
    let Some(e) = nets.modules.iter().find(|e| e.has_copies()) else {
        return Ok(());
    };
    // A literal with several nets: a gate with copies, or a source with a buffer tree.
    let l = e
        .nets
        .windows(2)
        .find(|w| w[0].0 == w[1].0)
        .map(|w| w[0].0.raw())
        .or_else(|| {
            e.gates
                .windows(2)
                .find(|w| w[0].0 == w[1].0)
                .map(|w| w[0].0.raw())
        })
        .unwrap_or(0);
    Err(Diagnostic::new(
        sc_synth::codes::SYN0537,
        format!(
            "module {}: literal {l} has several nets or gates in the literal table (copies of a gate, or a buffer tree on a source)",
            e.module.raw()
        ),
    ))
}

/// The slack of each gate of the module of `g` (gate order): the least over its copies.
fn group_slack(
    prov: &mut NetlistTiming,
    g: &[ModuleNets],
    job: &sc_kernel::Job,
) -> Result<Vec<f64>, Diagnostic> {
    let lits: Vec<Lit> = g[0].gates.iter().map(|x| x.0).collect();
    let mut out = vec![f64::NAN; lits.len()];
    for e in g {
        for (o, s) in out.iter_mut().zip(prov.slack_in(e, &lits, job)?) {
            if !s.is_nan() && (o.is_nan() || s < *o) {
                *o = s;
            }
        }
    }
    Ok(out)
}

/// The gates of the table `e` as instances: for each row the position of its unit, and for each
/// unit the least slack over its rows (NaN when none has one) and the instance ID. A cell with
/// several outputs has a row for each root and is one gate.
fn unit_slacks(e: &ModuleNets, rows: &[f64]) -> (Vec<usize>, Vec<f64>, Vec<u32>) {
    let (unit_of, insts) = e.units();
    let mut per = vec![f64::NAN; insts.len()];
    for (&u, &s) in unit_of.iter().zip(rows) {
        if !s.is_nan() && (per[u].is_nan() || s < per[u]) {
            per[u] = s;
        }
    }
    (unit_of, per, insts.iter().map(|i| i.raw()).collect())
}

/// The least finite slack of the gates of `groups`, in ps.
pub(super) fn worst_gate_slack(
    prov: &mut NetlistTiming,
    groups: &[Vec<ModuleNets>],
    job: &sc_kernel::Job,
) -> Result<Option<f64>, Diagnostic> {
    let mut worst: Option<f64> = None;
    for g in groups {
        for s in group_slack(prov, g, job)? {
            if s.is_finite() {
                worst = Some(worst.map_or(s, |w: f64| w.min(s)));
            }
        }
    }
    Ok(worst)
}

/// The gates of `region` (gates of `g[0]`) in copy `c`, by root literal.
///
/// # Errors
/// `SYN0416` when `c` has no gate of a root literal of the region.
fn gates_in(c: &ModuleNets, region: &Region) -> Result<Region, Diagnostic> {
    let mut gates = Vec::with_capacity(region.gates.len());
    for &(l, _) in &region.gates {
        let k = c
            .gates
            .binary_search_by_key(&l.raw(), |x| x.0.raw())
            .map_err(|_| {
                Diagnostic::new(
                    sc_synth::codes::SYN0416,
                    format!(
                        "module {}: no gate of the region root literal {} in this copy",
                        c.module.raw(),
                        l.raw()
                    ),
                )
            })?;
        gates.push((l, c.gates[k].1));
    }
    Ok(Region {
        gates,
        nodes: region.nodes.clone(),
        leaves: region.leaves.clone(),
    })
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

/// The gates that another step touched, by the instance of the table's entry: in any copy, no
/// map row or another master than the row of the entry's gate, a buffer, or a pin on a net
/// that a buffer drives or reads. Ascending instance IDs.
fn excluded_gates(
    d: &sc_db::Design,
    groups: &[Vec<ModuleNets>],
    record: &MapRecord,
) -> BTreeSet<u32> {
    let libs = d.libs.as_deref();
    let buffer = |i: u32| match (*d.insts.master.get(i), libs) {
        (MasterRef::LibCell(c), Some(l)) => is_buffer(l.master(c)),
        _ => false,
    };
    // The signal nets of the buffers: a constant net or a pin of power or ground is no
    // signal a buffer carries.
    let mut buffer_nets: BTreeSet<u32> = BTreeSet::new();
    for i in 0..d.insts.len() {
        let (true, MasterRef::LibCell(c), Some(l)) = (
            *d.insts.alive.get(i) && buffer(i),
            *d.insts.master.get(i),
            libs,
        ) else {
            continue;
        };
        let m = l.master(c);
        for p in d.pins_of(InstId::new(i)) {
            let name = d.name(*d.pins.port.get(p.raw()));
            let signal = m.pins.iter().any(|mp| {
                mp.name == name
                    && matches!(
                        mp.use_,
                        sc_db::library::PinUse::Signal | sc_db::library::PinUse::Clock
                    )
            });
            if let Some(n) = *d.pins.net.get(p.raw())
                && signal
                && d.nets.constant_of(n).is_none()
            {
                buffer_nets.insert(n.raw());
            }
        }
    }
    let touched = |i: InstId, row: Option<sc_core::id::LibCellId>| {
        let live = i.raw() < d.insts.len() && *d.insts.alive.get(i.raw());
        !live
            || match *d.insts.master.get(i.raw()) {
                MasterRef::LibCell(c) => row != Some(c),
                MasterRef::Module(_) => true,
            }
            || buffer(i.raw())
            || d.pins_of(i).iter().any(|p| {
                d.pins
                    .net
                    .get(p.raw())
                    .is_some_and(|n| buffer_nets.contains(&n.raw()))
            })
    };
    let mut out = BTreeSet::new();
    for g in groups {
        for (k, &(_, i)) in g[0].gates.iter().enumerate() {
            let row = record.cell(i);
            if g.iter().any(|c| touched(c.gates[k].1, row)) {
                out.insert(i.raw());
            }
        }
    }
    out
}

/// One region to cover: its module, entry, region, outputs and times.
struct Job1 {
    m: BModuleId,
    /// The entry of the table, then its copies.
    g: Vec<ModuleNets>,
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
    env: &mut Env,
    snap: &Snapshot,
    t: &mut sc_db::Txn<'_>,
    bit: &BitIr,
    lib: &MatchLib,
    map: &MapKnobs,
    opts: MapOpts,
) -> Result<Planned, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let bounds = env.live.phase("bounds");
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
    refuse_copies(&nets).map_err(one)?;
    let work = seq_work(bit, lib, &opts)?;
    let mut prov = provider(env, snap, nets.clone()).map_err(one)?;
    let job = &env.job;
    let groups = groups(design, &nets).map_err(one)?;
    // The slack of every gate, in module order, then gate order: the least over the copies,
    // so the critical set is the union over the copies.
    // A gate is an instance: a cell with several outputs has a row for each root in the table
    // and counts once, with the least slack of its roots.
    let mut slack = Vec::new();
    let mut ids = Vec::new();
    let mut row_unit: Vec<Vec<usize>> = Vec::with_capacity(groups.len());
    for g in &groups {
        let rows = group_slack(&mut prov, g, job).map_err(one)?;
        let (unit_of, per, unit_ids) = unit_slacks(&g[0], &rows);
        let base = slack.len();
        slack.extend(per);
        ids.extend(unit_ids);
        row_unit.push(unit_of.iter().map(|u| base + u).collect());
    }
    let picked = critical.pick(&slack, &ids);
    let worst = slack
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .min_by(f64::total_cmp);
    let excluded = excluded_gates(design, &groups, record);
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
    let mut notes = Vec::new();
    let mut excluded_seen: BTreeSet<u32> = BTreeSet::new();
    let mut n_excluded = 0u32;
    for (g, units) in groups.into_iter().zip(&row_unit) {
        let e = &g[0];
        let mut roots = Vec::new();
        for (&(l, i), &u) in e.gates.iter().zip(units) {
            let p = picked[u];
            if is_excluded(i) {
                n_excluded += u32::from(excluded_seen.insert(i.raw()));
            } else if p == crit {
                roots.push((l, i));
            }
        }
        if roots.is_empty() {
            continue;
        }
        let reg = region(&work, e.bit, e, &roots, halo, &is_excluded);
        // The outputs: the region roots read outside the region in any copy.
        let in_copies: Vec<Region> = g
            .iter()
            .map(|c| gates_in(c, &reg))
            .collect::<Result<_, _>>()
            .map_err(one)?;
        let insts: Vec<BTreeSet<u32>> = in_copies
            .iter()
            .map(|r| r.gates.iter().map(|x| x.1.raw()).collect())
            .collect();
        let outputs: Vec<Lit> = reg
            .gates
            .iter()
            .filter(|(l, _)| {
                g.iter()
                    .zip(&insts)
                    .any(|(c, r)| c.net(*l).is_some_and(|n| readers.outside(n, r)))
            })
            .map(|x| x.0)
            .collect();
        // The times of every copy, collapsed as scenarios: the latest arrival, the earliest
        // required time and the largest load.
        let mut per: Vec<Bounds> = Vec::with_capacity(g.len());
        for (c, r) in g.iter().zip(&in_copies) {
            let ids: Vec<InstId> = r.gates.iter().map(|x| x.1).collect();
            per.push(
                prov.times_in(c, &ids, &reg.leaves, &outputs, job)
                    .map_err(one)?,
            );
        }
        let times = ModuleTimes::from_bounds(&collapse(&per));
        if times.missing > 0 {
            notes.push(
                Diagnostic::new(
                    SYN0418,
                    format!(
                        "module {}: {} of {} leaves of the region have no arrival time and are taken at time 0",
                        design.name(*design.modules.name.get(e.module.raw())),
                        times.missing,
                        reg.leaves.len()
                    ),
                )
                .with_payload(serde_json::json!({
                    "module": design.name(*design.modules.name.get(e.module.raw())),
                    "missing": times.missing, "leaves": reg.leaves.len(),
                })),
            );
        }
        jobs.push(Job1 {
            m: e.bit,
            g,
            region: reg,
            outputs,
            times,
        });
    }
    if jobs.is_empty() {
        let note = Diagnostic::new(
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
        }));
        let report = ScopeReport {
            excluded: n_excluded,
            worst_slack_before_ps: worst,
            ..ScopeReport::default()
        };
        return Ok(Planned::Noop(note, report));
    }
    drop(bounds);
    let _map = env.live.phase("map");
    let pk = ProviderKnobs::from_values(&env.knobs).map_err(one)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.wire to its values"
    )]
    let wire = buffered_wire(
        env,
        lib_set,
        wire_model(&pk.wire).expect("a wire model of the knob"),
    )
    .map_err(one)?;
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
            &work, j.m, &j.g[0], &j.region, &j.outputs, &j.times, lib, &opts, &run,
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
        // The same cover goes into every copy; the table and the record follow the entry.
        // One name counter for the group, so every copy names its new rows alike.
        let mut next =
            j.g.iter()
                .map(|c| names.get(&c.module.raw()).copied().unwrap_or(0))
                .max()
                .unwrap_or(0);
        let start = next;
        for (n, copy) in j.g.iter().enumerate() {
            next = start;
            let reg = gates_in(copy, &j.region).map_err(one)?;
            let s = splice(&work, t, lib_set, copy, &reg, &j.outputs, c, &mut next).map_err(one)?;
            report.replaced += u32::try_from(s.deleted.len()).unwrap_or(u32::MAX);
            report.created += u32::try_from(s.created.len()).unwrap_or(u32::MAX);
            if n == 0 {
                removed.extend(s.deleted);
                added.extend(s.created);
                table.insert(j.m.raw(), s.nets);
            }
        }
        for copy in &j.g {
            names.insert(copy.module.raw(), next);
        }
        report.regions += 1;
        report.copies += u32::try_from(j.g.len() - 1).unwrap_or(u32::MAX);
        report.relaxed += c.timing.as_ref().map_or(0, |t| t.relaxed);
    }
    report.notes = notes;
    let lit_nets = LitNets {
        modules: table.into_values().collect(),
    };
    Ok(Planned::Spliced(
        lit_nets,
        record.edited(&removed, &added),
        report,
    ))
}

/// The bounds of one region in each copy, as one bounds with a scenario per copy.
fn collapse(per: &[Bounds]) -> Bounds {
    let k = per.len().max(1);
    let first = &per[0];
    let mut b = Bounds {
        scenarios: k,
        inputs: first.inputs.clone(),
        arrival: Vec::with_capacity(first.inputs.len() * k),
        outputs: first.outputs.clone(),
        required: Vec::with_capacity(first.outputs.len() * k),
        load: Vec::with_capacity(first.outputs.len() * k),
        drives: first.drives.clone(),
    };
    for i in 0..first.inputs.len() {
        b.arrival.extend(per.iter().map(|x| x.arrival[i]));
    }
    for i in 0..first.outputs.len() {
        b.required.extend(per.iter().map(|x| x.required[i]));
        b.load.extend(per.iter().map(|x| x.load[i]));
    }
    b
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

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::id::{ModuleId, NetId};

    #[test]
    fn a_table_with_copies_of_a_gate_is_refused_with_syn0537() {
        let e = |gates: Vec<(Lit, InstId)>| ModuleNets {
            bit: BModuleId::new(0),
            module: ModuleId::new(7),
            nets: Vec::new(),
            gates,
        };
        let ok = LitNets {
            modules: vec![e(vec![(Lit::from_raw(4), InstId::new(1))])],
        };
        assert!(refuse_copies(&ok).is_ok());
        let bad = LitNets {
            modules: vec![e(vec![
                (Lit::from_raw(4), InstId::new(1)),
                (Lit::from_raw(4), InstId::new(2)),
            ])],
        };
        let err = refuse_copies(&bad).unwrap_err();
        assert_eq!(err.code().as_str(), "SYN0537");
        let text = "module 7: literal 4 has several nets or gates in the literal table (copies of a gate, or a buffer tree on a source)";
        assert_eq!(err.message, text);
        // A source with one buffer: two nets, one gate. The literal comes from the nets.
        let tree = LitNets {
            modules: vec![ModuleNets {
                bit: BModuleId::new(0),
                module: ModuleId::new(7),
                nets: vec![
                    (Lit::from_raw(4), sc_core::id::NetId::new(1)),
                    (Lit::from_raw(4), sc_core::id::NetId::new(2)),
                ],
                gates: vec![(Lit::from_raw(4), InstId::new(1))],
            }],
        };
        let err = refuse_copies(&tree).unwrap_err();
        assert_eq!(err.code().as_str(), "SYN0537");
        assert_eq!(err.message, text);
    }

    #[test]
    fn a_cell_with_two_outputs_is_one_gate_with_the_least_slack_of_its_roots() {
        let e = ModuleNets {
            bit: BModuleId::new(0),
            module: ModuleId::new(0),
            nets: vec![(Lit::from_raw(4), NetId::new(0))],
            gates: vec![
                (Lit::from_raw(4), InstId::new(30)),
                (Lit::from_raw(6), InstId::new(31)),
                (Lit::from_raw(8), InstId::new(30)),
            ],
        };
        let (unit_of, per, ids) = unit_slacks(&e, &[5.0, -2.0, f64::NAN]);
        assert_eq!(unit_of, vec![0, 1, 0]);
        assert_eq!(per, vec![5.0, -2.0]);
        assert_eq!(ids, vec![30, 31]);
        // The other root has the smaller slack: it decides.
        let (_, per, _) = unit_slacks(&e, &[5.0, -2.0, -9.0]);
        assert_eq!(per, vec![-9.0, -2.0]);
    }
}
