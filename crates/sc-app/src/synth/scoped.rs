//! The scoped rewrites of the netlist as the commands run them: `synth.map` with
//! `map.scope = critical | noncritical` and the round loop of `opt.remap_timing`. The round
//! itself is `sc_synth::rewrite::run_rounds`; this module holds what needs the timer and the
//! commands: the provider, the marked cells (`set_dont_touch`) and the generator of the scope.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_bit::BitIr;
use sc_check::CheckOpts;
use sc_core::id::{InstId, ModuleId, NetId};
use sc_db::Snapshot;
use sc_kernel::{Analyses, Lease};
use sc_kernel::{Ctx, Env};
use sc_synth::codes::SYN0507;
use sc_synth::net_region::{GateInst, design_gates};
use sc_synth::rewrite::{
    Ended, EngineState, RemapGenerator, RoundError, RoundHooks, RoundTiming, Rounds, Selector,
    fixed_names, run_rounds,
};
use sc_synth::timing::{BufferedWire, WireModel, wire_model};
use sc_synth::{
    CellLine, CutRank, DelayMode, LitNets, MapKnobs, MapOpts, MatchLib, ProviderKnobs, RegionRun,
    Relax,
};

use super::provider::{NetlistTiming, ProviderScope};

impl RoundTiming for NetlistTiming {
    fn gate_slack_ready(
        &mut self,
        gates: &[(ModuleId, Vec<GateInst>)],
        job: &sc_kernel::Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        NetlistTiming::gate_slack_ready(self, gates, job)
    }

    fn times_in(
        &mut self,
        e: &sc_synth::ModuleNets,
        gates: &[InstId],
        inputs: &[sc_bit::Lit],
        outputs: &[sc_bit::Lit],
        job: &sc_kernel::Job,
    ) -> Result<sc_synth::Bounds, Diagnostic> {
        NetlistTiming::times_in(self, e, gates, inputs, outputs, job)
    }

    fn net_is_constant(&self, n: NetId) -> bool {
        NetlistTiming::net_is_constant(self, n)
    }

    fn sync(&mut self, db: &sc_db::Db, job: &sc_kernel::Job) -> Result<(), Diagnostic> {
        NetlistTiming::sync(self, db, job)
    }
}

/// Takes the gates out of `st` that `dont_touch` marks, or that have a pin on a marked net: a
/// region never holds them, so a marked net stays a leaf net and nothing replaces a marked
/// instance. Returns the objects that stopped the remap. One pass over the pins of the
/// design, once per command, and only when a net is marked.
pub(crate) fn exclude_marked(
    st: &mut EngineState,
    d: &sc_db::Design,
    dt: &sc_db::dont_touch::DontTouch,
) -> sc_opt::Blocked {
    use sc_opt::{Blocked, Fix, Object};
    let mut blocked = Blocked::default();
    if dt.is_empty() {
        return blocked;
    }
    let mut hit: BTreeSet<InstId> = BTreeSet::new();
    if dt.nets().next().is_some() {
        for p in 0..d.pins.len() {
            if let Some(n) = *d.pins.net.get(p)
                && dt.net(n)
            {
                let inst = *d.pins.inst.get(p);
                if st.is_gate(inst) {
                    hit.insert(inst);
                    blocked.add(Object::Net(n), Fix::Remap);
                }
            }
        }
    }
    for i in dt.insts() {
        if st.is_gate(i) {
            hit.insert(i);
            blocked.add(Object::Inst(i), Fix::Remap);
        }
    }
    let hit: Vec<InstId> = hit.into_iter().collect();
    st.exclude(d, &hit);
    blocked
}

/// A provider on the netlist of `snap`.
pub(crate) fn provider(env: &mut Env, snap: &Snapshot) -> Result<NetlistTiming, Diagnostic> {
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
pub(crate) fn worst_gate_slack(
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

/// The state and the provider of a scoped map, leased from `an`: the gates of the design (the
/// leaf names of the cells the RTL instantiates stay out of regions), then the provider of
/// synthesis on its netlist, then the marked cells and nets taken out of the gate lists
/// (`set_dont_touch`), whose notes are emitted here. Give both back with
/// [`sc_kernel::Analyses::give_back`] when the command is done.
///
/// # Errors
/// The errors of the state and of the provider.
pub(crate) fn prepare(
    ctx: &mut Ctx,
    an: &mut Analyses,
    snap: &Snapshot,
    bit: &BitIr,
) -> Result<(Lease<NetlistTiming>, Lease<EngineState>), Diagnostic> {
    let design = &snap.design;
    if design.libs.as_deref().is_none() {
        return Err(Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        ));
    }
    let gates_phase = ctx.env.live.phase("region_gates");
    let mut st = an.lease::<EngineState>(&ctx.db, &mut ctx.env, fixed_names(bit), ())?;
    drop(gates_phase);
    let bounds_phase = ctx.env.live.phase("bounds");
    let knobs = ctx.env.knobs.clone();
    let prov = an.lease::<NetlistTiming>(&ctx.db, &mut ctx.env, ProviderScope::Synth, knobs)?;
    drop(bounds_phase);
    // The marked cells and nets of `set_dont_touch` are no gates of a region.
    let blocked = exclude_marked(&mut st, design, &prov.dont_touch());
    for d in blocked.diagnostics("synth.map", design, design) {
        ctx.env.emit(d);
    }
    Ok((prov, st))
}

/// `synth.map` with `map.scope = critical | noncritical`: one round of the round driver with the
/// rewrite the scope names, with the provider and the state of [`prepare`] held by `hooks`.
///
/// # Errors
/// As [`run_rounds`].
#[allow(
    clippy::too_many_arguments,
    reason = "the steps of one scoped map, in order"
)]
pub(crate) fn run(
    ctx: &mut Ctx,
    an: &mut Analyses,
    lib: &MatchLib,
    map: &MapKnobs,
    opts: &MapOpts,
    checks: Option<&CheckOpts>,
    hooks: &mut dyn RoundHooks,
) -> Result<Ended, RoundError> {
    let one = |d: Diagnostic| RoundError::Round(vec![d]);
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    let Some(lib_set) = design.libs.as_deref() else {
        return Err(one(Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        )));
    };
    let env = &ctx.env;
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
    let crit = map.scope == "critical";
    let run = RegionRun {
        model: &model,
        wire: &*wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: if map.relax == "worst" {
            Relax::Worst
        } else {
            Relax::PerOutput
        },
        // Only a critical remap chooses between cells with two outputs and single-output cells;
        // the area recovery never takes one.
        groups: crit && opts.multi_output,
    };
    // The epsilon of `wns_range` is the measured error of the timer of the model of this step;
    // no step measures one yet, so `map.critical_range` applies (notes `SYN0461`, `SYN0465`).
    let select = Selector {
        mode: map.critical.clone(),
        slack_ps: map.critical_slack,
        percent: map.critical_percent,
        range: map.critical_range,
        range_given: env.knobs.is_given("map.critical_range"),
        model: pk.delay.clone(),
        measured: None,
    };
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "the knob registry keeps map.scope_halo in 0..=8 and map.region_cost above 0"
    )]
    let (halo, bound) = (map.scope_halo as u32, map.region_cost as u64);
    let critical = RemapGenerator::critical(run, select.clone(), halo);
    let area = RemapGenerator::area(run, select, None, false, false);
    let rw: &dyn sc_synth::rewrite::RegionGenerator = if crit { &critical } else { &area };
    let mut rounds = Rounds {
        limit: 1,
        generator: rw,
        lib,
        opts,
        region_cost: bound,
        checks,
        phase: None,
        label: "synth.map",
        undo: None,
    };
    run_rounds(ctx, an, &mut rounds, hooks)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use sc_core::id::{InstId, ModuleId, NetId};
    use sc_db::{Db, MasterRef};
    use sc_kernel::Rollback;
    use sc_synth::net_region::design_gates;
    use sc_synth::rewrite::{EngineState, ScopeReport};

    use crate::synth::rewrite::tests::{chain, sky130};

    /// Replaces the instance `old` by an inverter `name` on the same nets, in one transaction, and
    /// patches `st` with the commit (the name counter of the module moves to `counter`).
    fn swap(db: &mut Db, st: &mut EngineState, old: InstId, name: &str, counter: u32) -> InstId {
        let before = db.snapshot();
        let d = &before.design;
        let pins: Vec<(String, NetId)> = d
            .pins_of(old)
            .into_iter()
            .map(|p| {
                (
                    db.name(*d.pins.port.get(p.raw())).to_owned(),
                    d.pins.net.get(p.raw()).unwrap(),
                )
            })
            .collect();
        let top = ModuleId::new(0);
        let inv = sky130().cell("sky130_fd_sc_hd__inv_1").unwrap();
        let mut t = db.begin();
        t.delete_inst(old).unwrap();
        let new = t.add_inst(name, top, MasterRef::LibCell(inv)).unwrap();
        for (port, net) in &pins {
            let pin = t.add_pin(new, port).unwrap();
            t.connect(pin, Some(*net)).unwrap();
        }
        let report = ScopeReport {
            created_ids: vec![(top, new)],
            deleted_ids: vec![(top, old)],
            ..ScopeReport::default()
        };
        st.push_commit(
            &before.design,
            t.design(),
            BTreeMap::from([(0, counter)]),
            &report,
        )
        .unwrap();
        let _ = t.commit("round");
        new
    }

    #[test]
    fn commits_are_patched_in_place_and_taken_off_newest_first() {
        let (mut db, _g0, g1) = chain(1);
        let none = BTreeSet::new();
        let start = db.snapshot();
        let mut st = EngineState::new(&start.design, none.clone()).unwrap();
        st.on_mark(1);
        let gates0 = st.gates().to_vec();
        let names0 = st.names().clone();
        assert_eq!(names0, sc_synth::next_names(&start.design));
        let g7 = swap(&mut db, &mut st, g1, "g7", 8);
        let fresh = |db: &Db| design_gates(&db.snapshot().design, &none).unwrap();
        let gates1 = st.gates().to_vec();
        assert_eq!(gates1, fresh(&db));
        assert_ne!(gates1, gates0);
        st.on_mark(2);
        let _g8 = swap(&mut db, &mut st, g7, "g8", 9);
        let gates2 = st.gates().to_vec();
        assert_eq!(gates2, fresh(&db));
        assert_ne!(gates2, gates1);
        assert_eq!(st.names().get(&0), Some(&9));
        // The newest mark goes first: the state is the one after the first commit, not the
        // one before it.
        st.on_back_to(2, &db);
        assert_eq!(st.gates(), gates1);
        assert_eq!(st.names().get(&0), Some(&8));
        st.on_back_to(1, &db);
        assert_eq!(st.gates(), gates0);
        assert_eq!(*st.names(), names0);
        // A mark that is not open takes nothing off.
        st.on_back_to(1, &db);
        assert_eq!(st.gates(), gates0);
    }

    #[test]
    fn a_state_the_manager_serves_equals_a_fresh_one() {
        use sc_kernel::Analyses;
        let (mut db, g0, g1) = chain(1);
        let (mut env, mut an) = (sc_kernel::Env::default(), Analyses::new());
        let none = BTreeSet::new();
        let fresh = |db: &Db| {
            let st = EngineState::new(&db.snapshot().design, BTreeSet::new()).unwrap();
            (st.gates().to_vec(), st.names().clone())
        };
        let mut st = an
            .lease::<EngineState>(&db, &mut env, none.clone(), ())
            .unwrap();
        // A gate taken out for the loop, a round patched in under a mark and kept.
        st.exclude(&db.snapshot().design, &[g0]);
        let mark = an.mark(&mut db, &mut [&mut *st]);
        let _g7 = swap(&mut db, &mut st, g1, "g7", 8);
        an.release(&mut db, mark, &mut [&mut *st]).unwrap();
        st.at(db.snapshot().epoch);
        an.give_back(&db, st);
        // The next user gets every gate, with the names of the design: what a fresh build gives.
        let st = an
            .lease::<EngineState>(&db, &mut env, none.clone(), ())
            .unwrap();
        assert_eq!((st.gates().to_vec(), st.names().clone()), fresh(&db));
        an.give_back(&db, st);
        // A commit the state was not patched with: built again, and equal to a fresh one.
        let mut t = db.begin();
        t.add_module("other");
        let _ = t.commit("other");
        let st = an.lease::<EngineState>(&db, &mut env, none, ()).unwrap();
        assert_eq!((st.gates().to_vec(), st.names().clone()), fresh(&db));
        assert_eq!(an.stats()[0].1.rebuilds, 1);
        an.give_back(&db, st);
    }

    #[test]
    fn a_state_whose_round_was_taken_back_is_the_state_before_it() {
        use sc_kernel::Analyses;
        let (mut db, g0, g1) = chain(1);
        let (mut env, mut an) = (sc_kernel::Env::default(), Analyses::new());
        let mut st = an
            .lease::<EngineState>(&db, &mut env, BTreeSet::new(), ())
            .unwrap();
        let (gates0, names0) = (st.gates().to_vec(), st.names().clone());
        st.exclude(&db.snapshot().design, &[g0]);
        let mark = an.mark(&mut db, &mut [&mut *st]);
        let _g7 = swap(&mut db, &mut st, g1, "g7", 8);
        assert_ne!(st.gates(), gates0);
        assert_eq!(an.back_to(&mut db, mark, &mut [&mut *st]).unwrap(), 1);
        an.give_back(&db, st);
        // After the take-back and the return the state is the one before the round.
        let st = an
            .lease::<EngineState>(&db, &mut env, BTreeSet::new(), ())
            .unwrap();
        assert_eq!((st.gates().to_vec(), st.names().clone()), (gates0, names0));
    }

    #[test]
    fn a_released_mark_leaves_no_undo_record() {
        let (mut db, _g0, g1) = chain(1);
        let start = db.snapshot();
        let mut st = EngineState::new(&start.design, BTreeSet::new()).unwrap();
        st.on_mark(1);
        let _g7 = swap(&mut db, &mut st, g1, "g7", 8);
        let after = st.gates().to_vec();
        st.on_release(1);
        st.on_back_to(1, &db);
        assert_eq!(st.gates(), after);
        assert_eq!(st.names().get(&0), Some(&8));
    }
}
