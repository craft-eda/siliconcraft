//! The `ties` stage of `synthesize`: tie cells for constant nets. The stage body: the work is the pass
//! `insert_ties` of `sc-synth` on a netlist subject.
//!
//! A constant net (`<const0>`, `<const1>`, or a net marked by an `assign`) has no form in DEF
//! or Bookshelf. This command moves the loads of such nets onto tie cells of the loaded
//! library: one tie cell per constant value per module (one cell for both values when the
//! chosen cell has an output for each), split where the library's `max_capacitance` of the tie
//! output pin (or `tie.max_fanout`) demands it.

use sc_api::command::{Command, CommandKind, CommandMeta, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_db::PlaceStatus;
use sc_kernel::Ctx;
use sc_pass::run_pass;
use sc_synth::{
    InsertTies, NetlistDce, NetlistDceRefinement, NetlistRefinement, TieKnobs, with_subject,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes::TIE_UNPLACED;
use sc_synth::stats::{NetlistStats, netlist_stats};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    sc_api::command::Registry::add_knobs(reg, TieKnobs::defs());
}

/// The parameters of the `ties` stage: none. The knobs `tie.cell` and `tie.max_fanout`
/// steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct InsertTiesParams {}

/// The output of the `ties` stage.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct TiesInserted {
    /// The number of instances that nothing read, removed before the tie cells (the pass
    /// `netlist_dce`; an instance with `(* keep *)` or `set_dont_touch`, and what it reads,
    /// stays).
    pub unread_instances: u32,
    /// The number of tie cells added for constant 0.
    pub ties_low: u32,
    /// The number of tie cells added for constant 1.
    pub ties_high: u32,
    /// The number of tie cells that serve both constants (counted in `ties_low` and
    /// `ties_high` too).
    pub ties_both: u32,
    /// The number of loads (instance pins and module ports) moved off a constant net.
    pub loads: u32,
    /// The tie cell used for constant 0, if any was added.
    pub cell_low: Option<String>,
    /// The tie cell used for constant 1, if any was added.
    pub cell_high: Option<String>,
    /// The statistics of the netlist after the command: `netlist.*` counts every module instance, a module instantiated `n` times counts `n` times; `netlist.ports` are the ports of the top module and `netlist.instance_pins` leave out power and ground pins. Absent when no library is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netlist: Option<NetlistStats>,
}

impl TiesInserted {
    /// The output of a step that added nothing.
    fn none(unread_instances: u32, netlist: Option<NetlistStats>) -> Self {
        TiesInserted {
            unread_instances,
            ties_low: 0,
            ties_high: 0,
            ties_both: 0,
            loads: 0,
            cell_low: None,
            cell_high: None,
            netlist,
        }
    }
}

/// The environment of a step with the knob values of a pass swapped in; the knobs of the step
/// are put back when this goes out of scope, a panic included.
pub(crate) struct PassKnobs<'a> {
    pub(crate) env: &'a mut sc_kernel::Env,
    saved: Option<sc_api::knob::KnobValues>,
}

impl<'a> PassKnobs<'a> {
    pub(crate) fn swap(env: &'a mut sc_kernel::Env, values: sc_api::knob::KnobValues) -> Self {
        let saved = Some(std::mem::replace(&mut env.knobs, values));
        PassKnobs { env, saved }
    }
}

impl Drop for PassKnobs<'_> {
    fn drop(&mut self) {
        if let Some(k) = self.saved.take() {
            self.env.knobs = k;
        }
    }
}

pub(crate) struct InsertTiesCmd;

impl Command<Ctx> for InsertTiesCmd {
    type Params = InsertTiesParams;
    type Output = TiesInserted;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.insert_ties",
            "Replace constant nets with tie cells",
            CommandKind::Mutation,
            Stability::Experimental,
            &["tie", "synth.dont_use", "synth.self_check_patterns", "run.self_check"],
            &[],
        )
        .with_description(
            "Moves the loads of each constant net onto the output of a tie cell of the loaded library. The cell is chosen by function: a usable cell with no signal input and an output that is constant 0 or constant 1, the smallest area first. A cell is usable when its Liberty `dont_use` flag is off and no pattern of `synth.dont_use` matches its name. The knob `tie.cell` names cells instead; a named cell wins over the Liberty `dont_use` flag (a note), but a cell excluded by a pattern of `synth.dont_use` and named is an error.\n\n\
            Each constant value of each module gets one tie cell. One cell serves both values of a module when the chosen cell gives both from two outputs. A new cell starts where the sum of the load pin capacitances would pass `max_capacitance` of the tie output, or where `tie.max_fanout` loads are reached.\n\n\
            New cells are unplaced. Names are `tie_lo_<k>` and `tie_hi_<k>` per module, and `tie_both_<k>` for a cell that serves both values, with the nets `tie_both_<k>_lo_net` and `tie_both_<k>_hi_net`. A constant net with a driver is an error, and so is a missing tie cell. Running it again changes nothing. The statistics in the output count every module instance, and `logic_depth` is the largest depth of one module: paths that cross a module boundary are not followed.",
        )
        .with_see_also(&["synthesize", "io.read_verilog", "place.global"])
        .with_diagnostics(&["APP0901", "APP0902", "APP0903", "APP0904", "APP0905", "APP0906", "SYN0303", "SYN1601", "SYN1602", "SYN1603", "SYN1604", "SYN1608"])
        .with_phases(&["plan"])
        .with_optional_phases(&["apply"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: InsertTiesParams) -> Result<TiesInserted, Diagnostic> {
        ctx.env.job.check()?;
        // The removal of the unread instances commits before the tie cells. A failure of the
        // stage takes it back through the analyses manager, as `synthesize` does for its stages.
        let start = ctx.env.analyses.mark(&mut ctx.db, &mut []);
        match stage(ctx) {
            Ok(out) => {
                ctx.env.analyses.release(&mut ctx.db, start, &mut [])?;
                Ok(out)
            }
            Err(mut e) => {
                if let Err(u) = ctx.env.analyses.back_to(&mut ctx.db, start, &mut []) {
                    e.message = format!(
                        "{} (and the removal of the unread instances could not be taken back: {})",
                        e.message, u.message
                    );
                }
                ctx.env.analyses.fail();
                Err(e)
            }
        }
    }
}

/// The body of `synth.insert_ties`: the pass `netlist_dce`, then the tie cells.
fn stage(ctx: &mut Ctx) -> Result<TiesInserted, Diagnostic> {
    {
        // The pipeline of the step may leave the pass out; its options win over the knobs of the
        // step for this pass only.
        let unread_instances = if ctx
            .env
            .pipeline_plan(&[NetlistDce::META.name])
            .has(NetlistDce::META.name)
        {
            remove_unread(ctx)?
        } else {
            0
        };
        if !ctx
            .env
            .pipeline_plan(&[InsertTies::META.name])
            .has(InsertTies::META.name)
        {
            return Ok(TiesInserted::none(unread_instances, netlist_stats(&ctx.db)));
        }
        let mut pass = InsertTies::default();
        let values = ctx.env.pass_knobs(InsertTies::META.name);
        // The database is lent to the subject for the run and the knobs of the step are put
        // back, whatever happens.
        {
            let guard = PassKnobs::swap(&mut ctx.env, values);
            let env = &mut *guard.env;
            with_subject(&mut ctx.db, |subject| {
                run_pass(env, &mut pass, subject, &NetlistRefinement)
            })?;
        }
        let r = &pass.report;
        let added = r.ties_low + r.ties_high - r.ties_both;
        if added > 0 {
            let snap = ctx.db.snapshot();
            let design = &snap.design;
            let placed = (0..design.insts.len()).any(|i| {
                *design.insts.alive.get(i) && *design.insts.status.get(i) != PlaceStatus::Unplaced
            });
            if placed {
                ctx.env.emit(Diagnostic::new(
                    TIE_UNPLACED,
                    format!("{added} tie cells are unplaced in a placed design"),
                ));
            }
        }
        Ok(TiesInserted {
            unread_instances,
            ties_low: r.ties_low,
            ties_high: r.ties_high,
            ties_both: r.ties_both,
            loads: r.loads,
            cell_low: r.cell_low.clone(),
            cell_high: r.cell_high.clone(),
            netlist: netlist_stats(&ctx.db),
        })
    }
}

/// Runs the pass `netlist_dce` on the netlist of `ctx`: the instances that nothing reads go, the
/// kept (`(* keep *)`) and don't-touch ones stay with what they read. Returns the number removed.
fn remove_unread(ctx: &mut Ctx) -> Result<u32, Diagnostic> {
    let marks = sc_timing::ctx::dont_touch_marks(ctx)?;
    let mut pass = NetlistDce::new(marks.clone());
    let check = NetlistDceRefinement::new(marks);
    let values = ctx.env.pass_knobs(NetlistDce::META.name);
    {
        let guard = PassKnobs::swap(&mut ctx.env, values);
        let env = &mut *guard.env;
        with_subject(&mut ctx.db, |subject| {
            run_pass(env, &mut pass, subject, &check)
        })?;
    }
    for note in pass.report.notes() {
        ctx.env.emit(note);
    }
    Ok(pass.report.instances())
}
