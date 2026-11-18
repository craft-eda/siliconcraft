//! `synth.map` with `map.scope = critical | noncritical`: the regions are read from the
//! netlist as it is now (`sc_synth::net_region`), covered apart under the provider's times and
//! spliced into the netlist in one transaction, each region checked by simulation before the
//! transaction commits.
//!
//! The provider is asked serially; the covers and the region checks run in parallel (one task
//! per region, `sc_kernel::try_map`, results in region order); the splices run serially in
//! region order. So the netlist is the same at any thread count.
//!
//! Regions are handled in waves of a few times the thread count: a wave holds the scratch Bit
//! IR of its regions only, so the peak memory is the wave size times the largest region (the
//! region cost bound `map.region_cost`), never the design.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::BitIr;
use sc_check::CheckOpts;
use sc_core::id::{InstId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::Snapshot;
use sc_kernel::Env;
use sc_synth::codes::{SYN0414, SYN0418, SYN0507};
use sc_synth::net_region::{
    GateInst, NetRegion, NetView, check_region, design_gates, grow, import_after, import_region,
    split_by_cost,
};
use sc_synth::timing::{BufferedWire, WireModel, wire_model};
use sc_synth::{
    CellLine, Critical, CutRank, DelayMode, LitNets, MapKnobs, MapOpts, MatchLib, ModuleTimes,
    ProviderKnobs, RegionCover, RegionRun, Relax, cover_region, critical_epsilon, next_names,
    no_buffer, splice,
};

use super::provider::NetlistTiming;

/// The regions of a wave, as a multiple of the thread count: enough that work stealing has
/// many small tasks, few enough that a wave stays small.
const WAVE_PER_THREAD: usize = 4;

/// What a scoped map did.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct ScopeReport {
    /// The regions covered and spliced.
    pub regions: u32,
    /// The gates the regions replaced.
    pub replaced: u32,
    /// The gates the splices made.
    pub created: u32,
    /// The outputs of the region covers relaxed to their delay-optimal arrival.
    pub relaxed: u32,
    /// The worst gate slack before the map, in ps.
    pub worst_slack_before_ps: Option<f64>,
    /// The notes of the planning, in region order.
    pub notes: Vec<Diagnostic>,
}

/// The outcome of [`plan`]: the transaction to commit, or nothing to do.
#[allow(clippy::large_enum_variant, reason = "one value per command run")]
pub(super) enum Planned {
    /// Nothing to remap: the note says why, and the report what was looked at.
    Noop(Diagnostic, ScopeReport),
    /// The splices are in the transaction; the report says what they did.
    Spliced(ScopeReport),
}

/// A provider on the netlist of `snap`.
pub(super) fn provider(env: &mut Env, snap: &Snapshot) -> Result<NetlistTiming, Diagnostic> {
    let pk = ProviderKnobs::from_values(&env.knobs)?;
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps synth.provider.delay and .wire to their values"
    )]
    let (delay, wire) = (
        DelayMode::from_knob(&pk.delay).expect("a delay mode of the knob"),
        wire_model(&pk.wire).expect("a wire model of the knob"),
    );
    super::provider::build_provider(env, snap, LitNets::default(), delay, wire)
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

/// The leaf names of the cells the RTL instantiates, in any module of `bit`: such a cell stays
/// whatever its name. Over-excluding by leaf name is safe: a gate is left out of a region.
pub(super) fn fixed_names(bit: &BitIr) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for m in bit.modules() {
        for c in bit.cells_of(m) {
            let name = bit.str(bit.cell_name(c));
            out.insert(name.rsplit('/').next().unwrap_or(name).to_owned());
        }
    }
    out
}

/// The slack of each gate of `gates`: the least over its output nets (NaN for a gate none of
/// whose nets the timer knows).
fn gate_slacks(
    prov: &mut NetlistTiming,
    gates: &[GateInst],
    job: &sc_kernel::Job,
) -> Result<Vec<f64>, Diagnostic> {
    let nets: Vec<NetId> = gates
        .iter()
        .flat_map(|g| g.outputs.iter().copied())
        .collect();
    let slack = prov.net_slack(&nets, job)?;
    let mut at = 0;
    let mut out = Vec::with_capacity(gates.len());
    for g in gates {
        let mut s = f64::NAN;
        for &x in &slack[at..at + g.outputs.len()] {
            if !x.is_nan() && (s.is_nan() || x < s) {
                s = x;
            }
        }
        at += g.outputs.len();
        out.push(s);
    }
    Ok(out)
}

/// The least finite slack of the gates of the design, in ps.
pub(super) fn worst_gate_slack(
    prov: &mut NetlistTiming,
    d: &sc_db::Design,
    fixed: &BTreeSet<String>,
    job: &sc_kernel::Job,
) -> Result<Option<f64>, Diagnostic> {
    let mut worst: Option<f64> = None;
    for (_, gates) in design_gates(d, fixed)? {
        for s in gate_slacks(prov, &gates, job)? {
            if s.is_finite() {
                worst = Some(worst.map_or(s, |w: f64| w.min(s)));
            }
        }
    }
    Ok(worst)
}

/// One region of a module, read and timed, ready to cover.
struct Prepared {
    /// The place of the region in the plan, for its patterns.
    index: usize,
    module: ModuleId,
    region: NetRegion,
    times: ModuleTimes,
}

/// What a wave of the plan holds besides the regions.
struct Wave<'a> {
    libs: &'a sc_db::LibSet,
    lib: &'a MatchLib,
    opts: &'a MapOpts,
    run: &'a RegionRun<'a>,
    checks: Option<&'a CheckOpts>,
    live: &'a sc_api::live::Live,
}

/// Covers, splices and checks the regions of `wave` (in this order of regions) into `t`.
fn run_wave(
    t: &mut sc_db::Txn<'_>,
    w: &Wave<'_>,
    wave: &[Prepared],
    names: &mut BTreeMap<u32, u32>,
    report: &mut ScopeReport,
) -> Result<(), Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let cover_phase = w.live.phase("cover");
    let covers: Vec<RegionCover> = sc_kernel::try_map(wave, |_, p| {
        cover_region(
            &p.region.ir,
            p.region.module,
            &p.region.nets,
            &p.region.region,
            &p.region.outputs,
            &p.times,
            w.lib,
            w.opts,
            w.run,
        )
    })
    .map_err(one)?;
    drop(cover_phase);
    // The buffer of the cover's cells is looked up once. A region whose cover needs a buffer
    // for an output and finds none is left as it is, and says so.
    let buffer = w.lib.buffer();
    let mut kept: Vec<(&Prepared, &RegionCover)> = Vec::with_capacity(wave.len());
    for (p, c) in wave.iter().zip(&covers) {
        if buffer.is_none() && !c.feeds.is_empty() {
            let name = t
                .name(*t.design().modules.name.get(p.module.raw()))
                .to_owned();
            report.notes.push(no_buffer(&name, c.feeds.len()));
        } else {
            kept.push((p, c));
        }
    }
    let wave: Vec<&Prepared> = kept.iter().map(|k| k.0).collect();
    let mut afters: Vec<NetRegion> = Vec::new();
    for &(p, c) in &kept {
        let splice_phase = w.live.phase("splice");
        let next = names.entry(p.module.raw()).or_insert(0);
        let s = splice(
            &p.region.ir,
            t,
            w.libs,
            buffer,
            &p.region.nets,
            &p.region.region,
            &p.region.outputs,
            c,
            next,
        )
        .map_err(one)?;
        report.regions += 1;
        report.replaced += u32::try_from(s.deleted.len()).unwrap_or(u32::MAX);
        report.created += u32::try_from(s.created.len()).unwrap_or(u32::MAX);
        report.relaxed += c.timing.as_ref().map_or(0, |x| x.relaxed);
        if super::scoped_hook::armed()
            && let Some(first) = s.created.first()
        {
            for pin in t.design().pins_of(first.0) {
                t.connect(pin, None).map_err(|e| one(Diagnostic::from(e)))?;
            }
        }
        drop(splice_phase);
        if w.checks.is_some() {
            let _check = w.live.phase("check");
            // The new gates, read from the netlist as the transaction now has it, by the
            // instances the splice made, never by a name (the names of an open transaction
            // are not those of the database).
            let ids: Vec<InstId> = s.created.iter().map(|c| c.0).collect();
            afters.push(import_after(t.design(), &p.region, p.module, &ids).map_err(one)?);
        }
    }
    if let Some(o) = w.checks {
        let _check = w.live.phase("check");
        // Each region on patterns of its own, fixed by the run seed and the region number.
        let results = sc_kernel::try_map(&wave, |k, _| {
            let seed = o.seed.wrapping_add(wave[k].index as u64);
            check_region(&wave[k].region, &afters[k], &CheckOpts { seed, ..*o })
        });
        results.map_err(one)?;
    }
    Ok(())
}

/// Picks the regions, covers them and splices them into `t`.
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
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
    checks: Option<&CheckOpts>,
) -> Result<Planned, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    let design = &snap.design;
    let Some(lib_set) = design.libs.as_deref() else {
        return Err(one(Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        )));
    };
    let fixed = fixed_names(bit);
    let gates_phase = env.live.phase("region_gates");
    let by_module = design_gates(design, &fixed).map_err(one)?;
    drop(gates_phase);
    let bounds_phase = env.live.phase("bounds");
    let mut prov = provider(env, snap).map_err(one)?;
    let job = &env.job;
    // The slack of every gate over the design, in module order and then instance order.
    let mut slack = Vec::new();
    let mut ids = Vec::new();
    for (_, gates) in &by_module {
        slack.extend(gate_slacks(&mut prov, gates, job).map_err(one)?);
        ids.extend(gates.iter().map(|g| g.inst.raw()));
    }
    let worst = slack
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .min_by(f64::total_cmp);
    // The epsilon of `wns_range` is the measured error of the timer of the model of this step;
    // no step measures one yet, so `map.critical_range` applies (notes `SYN0461`, `SYN0465`).
    // A worst slack that is met picks no gate and has no epsilon.
    let mut selector_notes = Vec::new();
    let epsilon = match (map.critical.as_str(), worst) {
        ("wns_range", Some(wns)) if wns < 0.0 => {
            let model = ProviderKnobs::from_values(&env.knobs).map_err(one)?.delay;
            let (eps, note) = critical_epsilon(
                wns,
                map.critical_range,
                env.knobs.is_given("map.critical_range"),
                None,
                &model,
            );
            selector_notes.extend(note);
            eps
        }
        _ => 0.0,
    };
    #[allow(
        clippy::expect_used,
        reason = "the knob registry keeps map.critical to its values"
    )]
    let critical = Critical::from_knobs(
        &map.critical,
        map.critical_slack,
        epsilon,
        map.critical_percent,
    )
    .expect("a selector of the knob");
    let picked = critical.pick(&slack, &ids);
    drop(bounds_phase);
    let crit = map.scope == "critical";
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "the knob registry keeps map.scope_halo in 0..=8 and map.region_cost above 0"
    )]
    let (halo, bound) = (
        if crit { map.scope_halo as u32 } else { 0 },
        map.region_cost as u64,
    );
    // The regions, in module order: the components of the grown seeds, cut by cost.
    let grow_phase = env.live.phase("grow");
    let mut regions: Vec<(ModuleId, Vec<InstId>)> = Vec::new();
    let mut at = 0;
    for (m, gates) in &by_module {
        let seeds: Vec<InstId> = gates
            .iter()
            .enumerate()
            .filter(|(k, _)| picked[at + k] == crit)
            .map(|(_, g)| g.inst)
            .collect();
        at += gates.len();
        for r in grow(design, gates, &seeds, halo) {
            for part in split_by_cost(design, gates, &r, bound) {
                regions.push((*m, part));
            }
        }
    }
    drop(grow_phase);
    if regions.is_empty() {
        let note = Diagnostic::new(
            SYN0414,
            format!(
                "map.scope = {} with map.critical = {}: no gate is in the scope ({} gates); the netlist is unchanged",
                map.scope,
                map.critical,
                slack.len(),
            ),
        )
        .with_payload(serde_json::json!({
            "scope": map.scope, "critical": map.critical, "gates": slack.len(),
        }));
        let report = ScopeReport {
            worst_slack_before_ps: worst,
            notes: selector_notes,
            ..ScopeReport::default()
        };
        return Ok(Planned::Noop(note, report));
    }
    let view = NetView::new(design);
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
    let w = Wave {
        libs: lib_set,
        lib,
        opts: &opts,
        run: &run,
        checks,
        live: &env.live,
    };
    let mut names = next_names(design);
    let mut report = ScopeReport {
        worst_slack_before_ps: worst,
        notes: selector_notes,
        ..ScopeReport::default()
    };
    let size = sc_kernel::threads().max(1) * WAVE_PER_THREAD;
    let mut done = 0usize;
    while done < regions.len() {
        let end = (done + size).min(regions.len());
        // Serial (the provider needs `&mut`; the reads are small against the covers): the regions are read from the netlist as it was before any splice (a region
        // touches no gate of another) and timed by the provider, which needs `&mut`.
        let mut wave: Vec<Prepared> = Vec::with_capacity(end - done);
        for (at, (m, g)) in regions[done..end].iter().enumerate() {
            let import_phase = env.live.phase("import");
            let region = match import_region(design, &view, *m, g) {
                Ok(r) => r,
                // A region whose nets cannot be told apart is left as it is, and says so.
                Err(d) if d.code().as_str() == sc_synth::codes::SYN0430.as_str() => {
                    report.notes.push(d);
                    continue;
                }
                Err(d) => return Err(one(d)),
            };
            let gate_ids: Vec<InstId> = region.region.gates.iter().map(|x| x.1).collect();
            drop(import_phase);
            let bounds_phase = env.live.phase("bounds");
            let b = prov
                .times_in(
                    &region.nets,
                    &gate_ids,
                    &region.region.leaves,
                    &region.outputs,
                    job,
                )
                .map_err(one)?;
            drop(bounds_phase);
            let times = ModuleTimes::from_bounds(&b);
            if times.missing > 0 {
                report.notes.push(
                    Diagnostic::new(
                        SYN0418,
                        format!(
                            "module {}: {} of {} leaves of the region have no arrival time and are taken at time 0",
                            design.name(*design.modules.name.get(m.raw())),
                            times.missing,
                            region.region.leaves.len()
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "module": design.name(*design.modules.name.get(m.raw())),
                        "missing": times.missing, "leaves": region.region.leaves.len(),
                    })),
                );
            }
            wave.push(Prepared {
                index: done + at,
                module: *m,
                region,
                times,
            });
        }
        if !wave.is_empty() {
            if checks.is_some() {
                let words = checks.map_or(0, |o| u64::from(o.sim_words));
                let nodes: u64 = wave
                    .iter()
                    .map(|p| u64::from(p.region.ir.node_count()))
                    .sum();
                env.job
                    .charge(nodes.max(1).saturating_mul(words))
                    .map_err(one)?;
            }
            run_wave(t, &w, &wave, &mut names, &mut report)?;
        }
        done = end;
    }
    if report.regions == 0 {
        let note = Diagnostic::new(
            SYN0414,
            format!(
                "map.scope = {} with map.critical = {}: no region could be read; the netlist is unchanged",
                map.scope, map.critical,
            ),
        );
        return Ok(Planned::Noop(note, report));
    }
    Ok(Planned::Spliced(report))
}

#[cfg(test)]
mod tests {
    use super::fixed_names;
    use sc_bit::BitIr;
    use sc_core::id::LibCellId;

    #[test]
    fn an_rtl_cell_named_like_a_gate_is_a_fixed_name_by_its_leaf() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        ir.fixed_cell(m, LibCellId::new(0), "g7", &[], &[], None)
            .unwrap();
        ir.fixed_cell(m, LibCellId::new(0), "u/sub/g12", &[], &[], None)
            .unwrap();
        ir.fixed_cell(m, LibCellId::new(0), "keep", &[], &[], None)
            .unwrap();
        let names: Vec<String> = fixed_names(&ir).into_iter().collect();
        assert_eq!(names, ["g12", "g7", "keep"]);
    }
}
