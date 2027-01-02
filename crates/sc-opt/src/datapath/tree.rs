//! `tree_arrival` as a pass of the runner on a [`BitSubject`]: the counter tree of every sum
//! region built again from the arrival times of its bits in a trial map, before the choice of
//! the adder architecture (the pass `datapath`) in the same stage.
//!
//! The pass reads the knobs `datapath.*` (`datapath.tree` turns it on), `map.*`, `synth.*`,
//! `timing.*` and `wire.*`, and the constraints of the database it borrows. The Bit IR half is
//! `sc_synth::tree_arrival`: the sites, the plans and the rebuild with its check. This side makes
//! the trial map (the estimate of the pass `datapath`: the area-flow pass, timed by the step
//! model), reads the arrival of every operand role node of the sites from it (the times of the
//! boundary of a region, `trial::site_times`, which the pass `datapath` reads too) and gives the
//! delays of the library: the counters of [`CounterModel::of_library`] and the AND of a partial
//! product from [`GateArcs::from_lib`] (both at the gain of the cover, in fs).
//!
//! One trial serves this pass only: the choice of the adder architecture that follows must time
//! the rebuilt trees, whose rows arrive at other times, so it makes its own.
//!
//! The check is exempt from the runner: the rebuild compares each new region with the region it
//! replaces by simulation and, where that differs, by proof when `run.self_check` is on, and the
//! runner verifies the Bit IR.
//!
//! Parallel: the sites (boundary checks) and the plans run one task for each region (sized by
//! the region: its gates, its matrix); the reads of the times are serial (the timer view takes
//! `&mut self`), one call for each region sized by its operands; the builds into the shared Bit
//! IR are serial and edit-sized (the gates of the rebuilt regions) and the splice is one batched
//! edit. Memory: one netlist in a fork of the database while the trial is timed, then the threads
//! times the largest region (its matrix, its plan, its cone copy for the check).

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs;
use craft_bit::{BIT, BitIr};
use craft_db::Db;
use craft_kernel::{Env, TaskKey, fail_in};
use craft_pass::{CheckKind, IrKind, NoCheck, Pass, PassMeta, run_pass};
use craft_sat::SatKnobs;
use sc_check::{CheckKnobs, CheckOpts};
use sc_synth::codes::{SYN1403, SYN1404, SYN1417, SYN1418, SYN1419};
use sc_synth::tdm::{CounterModel, GateArcs};
use sc_synth::tree_arrival::{
    SumSite, TreeFaults, TreeModel, TreeRebuilt, TreeSkipped, plan_trees, rebuild_trees, sum_sites,
};
use sc_synth::{
    BitSubject, DatapathKnobs, DontUse, MapKnobs, MatchLib, SynthKnobs, TREE_ARRIVAL, TreePlan,
    TreeRecord,
};
use schemars::JsonSchema;
use serde::Serialize;

use super::trial::{Boundary, site_times};
use crate::hooks::{TreeFault, armed};
use crate::trial_map::{map_opts, trial};

/// What the pass `tree_arrival` did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct TreeOut {
    /// Whether `datapath.tree` was on. Off, every count is 0 and nothing changed.
    pub enabled: bool,
    /// The sum regions of the Bit IR.
    pub regions: u64,
    /// The regions with a record, whole roles and an intact boundary.
    pub sites: u64,
    /// The regions whose counter tree was built again.
    pub rebuilt: u64,
    /// The regions left as lowered, by reason.
    pub skipped: BTreeMap<String, u64>,
    /// The regions the self-check compared.
    pub checked: u64,
    /// The outputs of rebuilt regions that the self-check did not decide (`SYN1416`).
    pub check_open: u64,
    /// The full adders of the rebuilt trees.
    pub full_adders: u64,
    /// The half adders of the rebuilt trees.
    pub half_adders: u64,
    /// The gates the rebuilt regions hold.
    pub gates_made: u64,
    /// The gates of the old regions that were removed.
    pub gates_killed: u64,
    /// The trial maps made: 1, 0 without a site.
    pub trials: u64,
    /// The counters the plan timed as the gates they are built of, because the library has no
    /// cell for them (`SYN1418`): `full adder`, `half adder`, both joined by a comma, or empty.
    pub gate_model: String,
    /// Whether the library has no timed XOR, AND or OR cell, so no tree was planned (`SYN1419`).
    pub no_gates: bool,
    /// The sites whose planned tree is not ready earlier than the Dadda tree they have, in the
    /// counter model on their arrivals: they keep it.
    pub kept_no_gain: u64,
    /// One entry for each site, in site order: the time the rows of both trees are ready in the
    /// counter model, and whether it was rebuilt.
    pub report: Vec<TreeRegion>,
}

impl TreeOut {
    /// Whether the pass was off: nothing to report.
    #[must_use]
    pub fn is_off(&self) -> bool {
        !self.enabled
    }
}

/// What the plan of one sum region predicts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct TreeRegion {
    /// The name of the region.
    pub region: String,
    /// When the latest row of the Dadda tree it has is ready, in ps of the counter model on the
    /// arrivals of the trial map.
    pub dadda_ps: f64,
    /// The same for the tree planned from the arrival times.
    pub planned_ps: f64,
    /// Whether the region was rebuilt: the planned rows are ready earlier.
    pub rebuilt: bool,
}

/// `fs` in ps.
#[allow(clippy::cast_precision_loss, reason = "times far below 2^53 fs")]
fn ps_of(fs: u64) -> f64 {
    fs as f64 / 1000.0
}

/// The counter trees of the sum regions, built again from arrival times.
pub struct TreeArrival<'a> {
    /// The database of the design, borrowed for the run: the trial map is written into a fork of
    /// it.
    db: &'a Db,
    /// What the last run did.
    pub out: TreeOut,
    /// True when the last run rebuilt at least one region: the Bit IR of the subject differs.
    pub rebuilt: bool,
    /// The plans of the regions the last run rebuilt, for the record of the design.
    pub plans: Vec<TreePlan>,
}

impl<'a> TreeArrival<'a> {
    /// A pass that reads the constraints of `db`.
    pub fn new(db: &'a Db) -> Self {
        TreeArrival {
            db,
            out: TreeOut::default(),
            rebuilt: false,
            plans: Vec::new(),
        }
    }

    /// The description of the pass. Its check is exempt: the rebuild compares each new region
    /// with the one it replaces, and the runner verifies the Bit IR.
    pub const META: PassMeta = PassMeta::new(
        "tree_arrival",
        "Build the counter tree of every sum region again from the arrival times of a trial map",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit, Fact::Library, Fact::Constraints], &[Fact::Bit])
    .with_knobs(&[
        "datapath",
        "map",
        "synth",
        "run.self_check",
        "check",
        "sat",
        "opt",
        "timing",
        "wire",
    ])
    .with_codes(&[
        "SYN0001", "SYN1403", "SYN1404", "SYN1415", "SYN1416", "SYN1417", "SYN1418", "SYN1419", "OPT0235",
        "OPT0236", "OPT0237", "TIM0828",
    ])
    .with_phases(&["estimate", "plan", "rebuild"])
    .with_facts(
        &[Fact::Bit, Fact::Library, Fact::Constraints],
        &[],
        &[Fact::Netlist],
    )
    .with_check(CheckKind::Exempt {
        reason: "the rebuild compares each new counter tree with the region it replaces by simulation and proof, and the runner verifies the Bit IR",
    });
}

impl Pass<BitSubject> for TreeArrival<'_> {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = TreeOut::default();
        self.rebuilt = false;
        self.plans.clear();
        let mut an = craft_kernel::take(env);
        let r = self.rebuild(subject, env, &mut an);
        craft_kernel::put_back(env, an, r)
    }
}

/// The faults of the tests, read once on the thread of the caller.
fn faults() -> TreeFaults {
    TreeFaults {
        by_index: armed(TreeFault::ByIndex),
        ignore_arrivals: armed(TreeFault::ArrivalsIgnored),
        swap_sum_carry: armed(TreeFault::SumCarrySwapped),
        drop_counter: armed(TreeFault::CounterDropped),
        skip_check: armed(TreeFault::CheckSkipped),
        stale_roles: armed(TreeFault::StaleRoles),
        no_judgement: armed(TreeFault::NoJudgement),
        folded_matrix: false,
    }
}

impl TreeArrival<'_> {
    /// The sites, the trial map, the plans and the rebuild.
    fn rebuild(
        &mut self,
        subject: &mut BitSubject,
        env: &mut Env,
        an: &mut craft_kernel::Analyses,
    ) -> Result<(), Diagnostic> {
        env.job.check()?;
        let faults = faults();
        let knobs = DatapathKnobs::from_values(&env.knobs)?;
        let mut out = TreeOut {
            enabled: knobs.tree,
            ..TreeOut::default()
        };
        if !knobs.tree {
            self.out = out;
            return Ok(());
        }
        let map = MapKnobs::from_values(&env.knobs)?;
        SynthKnobs::from_values(&env.knobs)?;
        let check = CheckKnobs::from_values(&env.knobs)?;
        let sat = SatKnobs::from_values(&env.knobs)?;
        sc_timing::TimingKnobs::from_values(&env.knobs)?;
        let (libs, lib) = usable_library(env, subject)?;
        let bit = &subject.ir;
        let (sites, skipped) = sum_sites(bit, &subject.regions)?;
        note_skipped(env, &mut out, sites.len(), &skipped);
        if sites.is_empty() {
            self.out = out;
            return Ok(());
        }
        let Some(model) = tree_model(env, &mut out, &libs, &lib, sites.len()) else {
            self.out = out;
            return Ok(());
        };

        // The estimate: the trial map with the area-flow pass only, timed.
        let estimate = env.live.phase("estimate");
        let mut first = trial(env, self.db, an, bit, &lib, &libs, &map_opts(&map, 0))?;
        let bounds: Vec<Boundary> = sites
            .iter()
            .map(|s| Boundary {
                module: s.module,
                leaves: s.operands(),
                outs: s.outs.clone(),
            })
            .collect();
        let times = site_times(env, &mut first, &bounds)?;
        first.discard(an);
        drop(estimate);
        out.trials = 1;
        let arrive: Vec<BTreeMap<u32, sc_synth::Fs>> =
            times.into_iter().map(|t| t.arrive).collect();

        let plan_phase = env.live.phase("plan");
        let plans = plan_trees(bit, &sites, &arrive, &model, faults)?;
        drop(plan_phase);
        let snap = self.db.snapshot();
        let design = &snap.design;
        out.report = sites
            .iter()
            .zip(&plans)
            .map(|(s, j)| TreeRegion {
                region: super::region_name(design, s.region),
                dadda_ps: ps_of(j.dadda.0),
                planned_ps: ps_of(j.planned.0),
                rebuilt: false,
            })
            .collect();
        drop(snap);

        let _rebuild = env.live.phase("rebuild");
        let seed = env.rng(TaskKey(11)).next_u64();
        let self_check = sc_synth::self_check_on(&env.knobs)?;
        let effort = CheckOpts {
            escalation: 0,
            ..sc_synth::check_opts(env, &check, &sat)
        };
        let effort = self_check.then_some((&effort, &env.job));
        let mut ir = bit.clone();
        let done = rebuild_trees(&mut ir, &sites, &plans, seed, effort, faults)?;
        self.plans.clone_from(&done.plans);
        note_done(env, &mut out, &sites, &done);
        if !done.rebuilt.is_empty() {
            subject.ir = ir;
            self.rebuilt = true;
        }
        self.out = out;
        Ok(())
    }
}

/// The library set of the subject and its usable cells (`synth.dont_use`).
fn usable_library(
    env: &mut Env,
    subject: &BitSubject,
) -> Result<(Arc<craft_db::LibSet>, MatchLib), Diagnostic> {
    let dont_use = match DontUse::from_knobs(&env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail_in(env, diags, "reading synth.dont_use")),
    };
    let Some(libs) = subject.libs.clone() else {
        return Err(Diagnostic::new(
            SYN1404,
            "the design holds no library set: run `lib.load` first",
        ));
    };
    let lib = match MatchLib::new(&libs, &dont_use) {
        Ok(l) => l,
        Err(diags) => return Err(fail_in(env, diags, "reading the usable library")),
    };
    Ok((libs, lib))
}

/// The counts of the regions and the note of those left as lowered (`SYN1417`).
fn note_skipped(env: &mut Env, out: &mut TreeOut, sites: usize, skipped: &[TreeSkipped]) {
    out.regions = (sites + skipped.len()) as u64;
    out.sites = sites as u64;
    for s in skipped {
        *out.skipped.entry(s.why.name().to_owned()).or_insert(0) += 1;
    }
    if !skipped.is_empty() {
        let list: Vec<String> = out
            .skipped
            .iter()
            .map(|(k, v)| format!("{v} {k}"))
            .collect();
        env.emit(Diagnostic::new(
            SYN1417,
            format!(
                "{} sum regions keep the counter tree of the lowering: {}; the first is region {} ({})",
                skipped.len(),
                list.join(", "),
                skipped[0].region.raw(),
                skipped[0].detail
            ),
        ));
    }
}

/// The delays of the library, or `None` with the note `SYN1419` when it has no timed gates.
fn tree_model(
    env: &mut Env,
    out: &mut TreeOut,
    libs: &craft_db::LibSet,
    lib: &MatchLib,
    sites: usize,
) -> Option<TreeModel> {
    // The delays of the library, all in fs at the gain of the cover: the two-input gates,
    // the counters from their cells, or from the gates where the library has no cell.
    let Some(gates) = GateArcs::from_lib(libs, lib) else {
        out.no_gates = true;
        env.emit(Diagnostic::new(
            SYN1419,
            format!(
                "the usable library has no cell of two inputs with a timed arc for an XOR, an AND or an OR, so the counter trees of the {sites} sum regions have no model in time and keep the tree of the lowering"
            ),
        ));
        return None;
    };
    let (counters, parts) = CounterModel::of_library(lib, &gates);
    if !parts.full_cell || !parts.half_cell {
        let lacks: Vec<&str> = [
            (!parts.full_cell).then_some("full adder"),
            (!parts.half_cell).then_some("half adder"),
        ]
        .into_iter()
        .flatten()
        .collect();
        out.gate_model = lacks.join(",");
        env.emit(Diagnostic::new(
            SYN1418,
            format!(
                "the usable library has no {} cell with an arc from every input to the sum and the carry (or their complements): the plan times it as the gates it is built of, an XOR of {:.1} ps, an AND of {:.1} ps and an OR of {:.1} ps",
                lacks.join(" and no "),
                ps_of(gates.xor),
                ps_of(gates.and),
                ps_of(gates.or)
            ),
        ));
    }
    Some(TreeModel {
        counters,
        and: gates.and,
    })
}

/// The counts and the notes of the rebuild.
fn note_done(env: &mut Env, out: &mut TreeOut, sites: &[SumSite], done: &TreeRebuilt) {
    if let Some(d) = done.open_warning(sites) {
        env.emit(d);
    }
    if !done.moved.is_empty() {
        *out.skipped
            .entry(
                sc_synth::tree_arrival::TreeSkip::OutputMoved
                    .name()
                    .to_owned(),
            )
            .or_insert(0) += done.moved.len() as u64;
        env.emit(Diagnostic::new(
            SYN1417,
            format!(
                "{} sum regions keep the counter tree of the lowering: {} output_moved; the first is region {} (a sum bit that is no gate of the region would be another signal)",
                done.moved.len(),
                done.moved.len(),
                sites[done.moved[0]].region.raw()
            ),
        ));
    }
    for &k in &done.rebuilt {
        out.report[k].rebuilt = true;
    }
    out.kept_no_gain = done.kept_no_gain.len() as u64;
    out.rebuilt = done.rebuilt.len() as u64;
    out.checked = done.checked;
    out.check_open = done.open.len() as u64;
    out.full_adders = done.full;
    out.half_adders = done.half;
    out.gates_made = done.made;
    out.gates_killed = done.killed;
}

/// The body of the pass `tree_arrival` in the stage `datapath`, which the pass test host runs
/// too: with `datapath.tree` on, the pass runs through the runner on the Bit IR and the library
/// set of `db`, and a Bit IR it changed is committed in one transaction (the region records stay:
/// every rebuilt region keeps its tag, its addends and its final adder). With `datapath.tree`
/// off nothing changes and every count is 0.
///
/// # Errors
/// `SYN1403` without a Bit IR, `SYN1404` without a library set, and whatever the runner and the
/// pass raise. The design is as it was.
pub fn rebuild_trees_of(env: &mut Env, db: &mut Db) -> Result<TreeOut, Diagnostic> {
    if !DatapathKnobs::from_values(&env.knobs)?.tree {
        return Ok(TreeOut::default());
    }
    let snap = db.snapshot();
    let design = &snap.design;
    let Some(bit) = design.ext::<BitIr>(&BIT) else {
        return Err(Diagnostic::new(
            SYN1403,
            "the design holds no Bit IR: run the stage `lower` of `synthesize` first",
        ));
    };
    if design.libs.is_none() {
        return Err(Diagnostic::new(
            SYN1404,
            "the design holds no library set: run `lib.load` first",
        ));
    }
    let mut subject = BitSubject {
        ir: bit.clone(),
        regions: design.dp_regions.clone(),
        libs: design.libs.clone(),
        tops: Vec::new(),
        kept: Vec::new(),
    };
    drop(snap);
    let mut pass = TreeArrival::new(db);
    run_pass(env, &mut pass, &mut subject, &NoCheck)?;
    let (out, rebuilt, plans) = (
        std::mem::take(&mut pass.out),
        pass.rebuilt,
        std::mem::take(&mut pass.plans),
    );
    drop(pass);
    if rebuilt {
        // The plans join the record of the design: a region rebuilt again replaces its plan.
        let record = db
            .snapshot()
            .design
            .ext::<TreeRecord>(&TREE_ARRIVAL)
            .map_or_else(|| TreeRecord::of(&plans), |r| r.with(&plans));
        let mut t = db.begin();
        if let Err(e) = t.set_extension(Arc::new(subject.ir)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        if let Err(e) = t.set_extension(Arc::new(record)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("synth.datapath.tree_arrival");
    }
    Ok(out)
}
