//! The scoped rewrites of the netlist as the commands run them: the stage `map` with
//! `map.scope = critical | noncritical` and the round loop of the stage `remap` of `synthesize`. The round
//! itself is `sc_synth::rewrite::run_rounds`; this module holds what needs the timer and the
//! commands: the timer view, the marked cells (`set_dont_touch`) and the generator of the scope.

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_bit::BitIr;
use craft_core::id::NetId;
use craft_db::Snapshot;
use craft_kernel::Ctx;
use craft_kernel::{Analyses, Lease};
use sc_check::CheckOpts;
use sc_opt::guard::exclude_marked;
use sc_synth::codes::SYN0507;
use sc_synth::net_region::design_gates;
use sc_synth::rewrite::{
    Ended, EngineState, RemapGenerator, RoundError, RoundHooks, Rounds, Selector, fixed_names,
    run_rounds,
};
use sc_synth::{CellLine, CutRank, MapKnobs, MapOpts, MatchLib, NoWire, RegionRun, Relax};

use sc_timing::{GainView, Timing, TimingKnobs};

/// The least finite slack of the gates of the design, in ps.
pub(crate) fn worst_gate_slack(
    prov: &mut GainView,
    d: &craft_db::Design,
    fixed: &sc_synth::net_region::FixedCells,
    job: &craft_kernel::Job,
) -> Result<Option<f64>, Diagnostic> {
    let mut worst: Option<f64> = None;
    for (_, gates) in design_gates(d, fixed)? {
        let outs: Vec<&[NetId]> = gates.iter().map(|g| g.outputs.as_slice()).collect();
        for s in prov.inst_slack(&outs, job)? {
            if s.is_finite() {
                worst = Some(worst.map_or(s, |w: f64| w.min(s)));
            }
        }
    }
    Ok(worst)
}

/// The state and the timer view of a scoped map, leased from `an`: the gates of the design (the
/// leaf names of the cells the RTL instantiates stay out of regions), then the view of the
/// timer on its netlist, then the marked cells and nets taken out of the gate lists
/// (`set_dont_touch`), whose notes are emitted here. Give both back with
/// [`craft_kernel::Analyses::give_back`] when the command is done.
///
/// # Errors
/// The errors of the state and of the timer view.
pub(crate) fn prepare(
    ctx: &mut Ctx,
    an: &mut Analyses,
    snap: &Snapshot,
    bit: &BitIr,
) -> Result<(Lease<Timing>, Lease<EngineState>), Diagnostic> {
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
    let key = sc_timing::TimingKey::of(&ctx.env)?;
    let mut prov = an.lease::<Timing>(&ctx.db, &mut ctx.env, (), key)?;
    let view = prov.gain(&ctx.db, &ctx.env)?;
    drop(bounds_phase);
    for n in view.model_notes().to_vec() {
        ctx.env.emit(n);
    }
    // The marked cells and nets of `set_dont_touch` are no gates of a region.
    let blocked = exclude_marked(&mut st, design, &view.dont_touch());
    for d in blocked.diagnostics("map", design, design) {
        ctx.env.emit(d);
    }
    Ok((prov, st))
}

/// The stage `map` with `map.scope = critical | noncritical`: one round of the round driver with the
/// rewrite the scope names, with the timer view and the state of [`prepare`] held by `hooks`.
///
/// # Errors
/// As [`run_rounds`].
#[allow(
    clippy::too_many_arguments,
    reason = "the steps of one scoped map, in order"
)]
pub(crate) fn run(
    ctx: &mut craft_kernel::Cx<'_>,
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
    // The cover reads the model of the step (`m1`): the line of the cell at `timing.gain_target`
    // with the fanout term, the one the timer prices; `map.gain` and `map.fanout_term` do not
    // apply to a scoped map, and a value given for them is the note `APP1439`.
    let tk = TimingKnobs::from_values(&ctx.env.knobs).map_err(one)?;
    for n in sc_timing::regime::fixed_notes(
        sc_timing::regime::GAIN_MODEL,
        &ctx.env.knobs,
        &sc_timing::Regime::cover_fixed(tk.gain_target),
    ) {
        ctx.env.emit(n);
    }
    let env = &ctx.env;
    let wire = NoWire;
    let model = CellLine::gain(lib_set, lib, &tk).priced_at(
        sc_synth::rewrite::Hooks::current().cell_gain(sc_synth::CellGain::of_knob(&map.cell_gain)),
        lib_set,
        lib,
    );
    let crit = map.scope == "critical";
    let run = RegionRun {
        model: &model,
        wire: &wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: sc_synth::rewrite::Hooks::current().relax(Relax::of_knob(&map.relax)),
        // Only a critical remap chooses between cells with two outputs and single-output cells;
        // the area recovery never takes one.
        groups: crit && opts.multi_output,
        group_margin: None,
    };
    // The epsilon of `wns_range` is the measured error of the timer of the model of this step;
    // no step measures one yet, so `map.critical_range` applies (notes `SYN0461`, `SYN0465`).
    let select = Selector {
        mode: map.critical.clone(),
        slack_ps: map.critical_slack,
        percent: map.critical_percent,
        range: map.critical_range,
        range_given: env.knobs.is_given("map.critical_range"),
        narrow: map.critical_narrow,
        model: sc_timing::regime::GAIN_MODEL.to_owned(),
        measured: None,
    };
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "the knob registry keeps map.scope_halo in 0..=8 and map.region_cost above 0"
    )]
    let (halo, bound) = (map.scope_halo as u32, map.region_cost as u64);
    let on = crit && opts.multi_output && map.multi_output_critical;
    let guard = sc_synth::rewrite::Hooks::current().group_range(on.then_some(
        sc_synth::rewrite::GroupRange {
            share: map.critical_range,
            narrow: map.critical_narrow,
            any_family: false,
            no_seeds: false,
        },
    ));
    let critical = RemapGenerator::critical(run, select.clone(), halo).guarding_groups(guard);
    let area = RemapGenerator::area(run, select, None, false, false);
    let rw: &RemapGenerator<'_> = if crit { &critical } else { &area };
    let mut rounds = Rounds {
        limit: 1,
        generator: rw,
        plain: None,
        lib,
        opts,
        region_cost: bound,
        widen: 0,
        widened: 0,
        checks,
        phase: None,
        label: "map",
        undo: None,
    };
    run_rounds(ctx, an, &mut rounds, hooks)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use craft_core::id::{InstId, ModuleId, NetId};
    use craft_db::{Db, MasterRef};
    use craft_kernel::Rollback;
    use sc_synth::net_region::design_gates;
    use sc_synth::rewrite::{EngineState, ScopeReport};

    use sc_opt::rewrite::fixtures::{chain, sky130};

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
        let new = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(inv))
            .unwrap();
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
        let none = sc_synth::net_region::FixedCells::default();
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
        use craft_kernel::Analyses;
        let (mut db, g0, g1) = chain(1);
        let (mut env, mut an) = (craft_kernel::Env::default(), Analyses::new());
        let none = sc_synth::net_region::FixedCells::default();
        let fresh = |db: &Db| {
            let st = EngineState::new(
                &db.snapshot().design,
                sc_synth::net_region::FixedCells::default(),
            )
            .unwrap();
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
        use craft_kernel::Analyses;
        let (mut db, g0, g1) = chain(1);
        let (mut env, mut an) = (craft_kernel::Env::default(), Analyses::new());
        let mut st = an
            .lease::<EngineState>(
                &db,
                &mut env,
                sc_synth::net_region::FixedCells::default(),
                (),
            )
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
            .lease::<EngineState>(
                &db,
                &mut env,
                sc_synth::net_region::FixedCells::default(),
                (),
            )
            .unwrap();
        assert_eq!((st.gates().to_vec(), st.names().clone()), (gates0, names0));
    }

    #[test]
    fn a_released_mark_leaves_no_undo_record() {
        let (mut db, _g0, g1) = chain(1);
        let start = db.snapshot();
        let mut st =
            EngineState::new(&start.design, sc_synth::net_region::FixedCells::default()).unwrap();
        st.on_mark(1);
        let _g7 = swap(&mut db, &mut st, g1, "g7", 8);
        let after = st.gates().to_vec();
        st.on_release(1);
        st.on_back_to(1, &db);
        assert_eq!(st.gates(), after);
        assert_eq!(st.names().get(&0), Some(&8));
    }
}
