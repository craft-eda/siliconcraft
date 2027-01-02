//! The stage `dce`: the registers that nothing reads, removed from the Bit IR.
//!
//! The command runs `sc_synth::Dce` through the pass runner on a copy of the Bit IR
//! (verify, pass, verify, self-check) and opens its transaction only at the end, so a failure
//! of any step leaves the design as it was.

use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Stability};
use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_bit::{BIT, BitIr};
use craft_kernel::{Ctx, TaskKey, fail};
use craft_pass::run_pass;
use craft_sat::{Budget, SatKnobs};
use craft_word::{WORD, WordIr};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};
use sc_synth::codes::{SYN0110, SYN0602, SYN0608};
use sc_synth::{
    BitRefinement, BitSubject, ClockGateKnobs, Dce, DffReport, DontUse, EQUIV_RECORD,
    EquivPortKnobs, EquivRecord, HoldInputs, LegalizeDff, LegalizeRefinement, MatchLib, RecordKind,
    RecordRow, RelationKind, RelationRow, SEQ_RELATIONS, Scorr, SeqConstprop, SeqRelations,
    SynthKnobs, TOPS, Tops, applied_in, pins_in, sealed_in, tops_in,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;

/// The parameters of the stage `dce`: none. The knob `synth` steers it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RemoveUnreadParams {}

/// The output of the stage `dce`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct UnreadRemoval {
    /// The number of modules that lost a register bit.
    pub modules: u32,
    /// The register bits removed: flops, latches and clock gates.
    pub registers_removed: u32,
    /// The register bits that `synth.seq_constprop` proved to hold their reset value and
    /// replaced by it (they are then unread and counted in `registers_removed` too).
    pub registers_held: u32,
    /// The register bits removed because nothing reads them (`registers_removed` less
    /// `registers_held`).
    pub registers_unread: u32,
    /// The gates folded by the constants of the hold step.
    pub gates_folded: u32,
    /// The register bits whose reset is a listed port at its active level, the candidates of the
    /// hold step, over the modules as they are in the Bit IR (a shared module counts once).
    /// Counted by the hold step: 0 when it does not run (`equiv.resets` empty or
    /// `synth.seq_constprop` off).
    pub hold_reset_listed: u32,
    /// The register bits with no reset, or a constant one, which are never candidates; counted
    /// by the hold step like `hold_reset_listed`.
    pub hold_reset_none: u32,
    /// The register bits with another reset (`SYN0904`, `SYN0909`, `SYN0910`); counted by the
    /// hold step like `hold_reset_listed`.
    pub hold_reset_other: u32,
    /// The AND and XOR gates removed, which fed only unread nodes, in every module (also in a
    /// module that lost no register bit).
    pub gates_removed: u32,
    /// The flops whose holds in the data became part of their enable (`legalize_dff`, the rule
    /// `holds`).
    pub holds_taken: u32,
    /// The flops whose walk of that rule met its bound (`MAX_GATES`) and left gates as leaves,
    /// whether or not they took a hold.
    pub holds_capped: u32,
    /// The register bits of the design before.
    pub registers_before: u32,
    /// The register correspondence of `synth.scorr`.
    pub seq: SeqSweep,
    /// The register bits of the design after.
    pub registers_after: u32,
}

/// What the register correspondence (`synth.scorr`) did: simulation candidates, what the
/// induction proved and applied, and the cost of the proof. All zero with the knob off.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub(crate) struct SeqSweep {
    /// The registers that stayed at one value in the simulation.
    pub candidate_const: u32,
    /// The registers that stayed equal to or opposite to another register in the simulation.
    pub candidate_merge: u32,
    /// The register bits replaced by a constant (proved by induction).
    pub proved_const: u32,
    /// The register bits merged into another register (equal or opposite, proved).
    pub merged: u32,
    /// Of the replaced and merged register bits, those with no reset control at all.
    pub no_reset: u32,
    /// Of the replaced and merged register bits, those with no asynchronous reset (they may
    /// have a synchronous one). Includes `no_reset`.
    pub no_async: u32,
    /// The candidates refuted by a counterexample.
    pub refuted: u32,
    /// The candidates dropped on the conflict budget or the round cap.
    pub undecided: u32,
    /// The simulation steps per lane, summed over the modules.
    pub sim_steps: u64,
    /// The latest simulation round that changed a class or the constants, over the modules.
    pub sim_last_change: u32,
    /// The rounds of the induction, summed over the modules.
    pub rounds: u32,
    /// The fixed points of the induction (the first and each retry), summed over the modules.
    pub attempts: u32,
    /// The solver calls.
    pub calls: u64,
    /// The conflicts of all calls.
    pub conflicts: u64,
    /// The flops whose asynchronous control reads their own output, read as a free value.
    pub async_loops: u32,
    /// The applied relations that the self-check (`run.self_check`) could not decide again
    /// within the budget (`SYN1121`); the result is kept. 0 when the self-check is off.
    pub reproof_undecided: u32,
}

/// The counts, the relations applied and the golden side of a run of the correspondence.
type SeqRun = (SeqSweep, Vec<RelationRow>, Option<Arc<sc_synth::GoldBase>>);

/// The register correspondence of `synth.scorr`, through the runner, with its notes.
fn scorr(ctx: &mut Ctx, subject: &mut BitSubject, flat: bool) -> Result<SeqRun, Diagnostic> {
    if !SynthKnobs::from_values(&ctx.env.knobs)?.scorr {
        return Ok((SeqSweep::default(), Vec::new(), None));
    }
    let inputs = hold_inputs(&ctx.env.knobs)?;
    let check = CheckKnobs::from_values(&ctx.env.knobs)?;
    let sat = SatKnobs::from_values(&ctx.env.knobs)?;
    let opts = CheckOpts {
        sim_words: u32::try_from(check.sim_words).unwrap_or(u32::MAX),
        budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
        escalation: 0,
        members: MEMBER_TRIES,
        local: check.local_match,
        seed: ctx.env.rng(TaskKey(3)).next_u64(),
    };
    let side = super::golden_side::golden_side(ctx, &inputs)?;
    let gold = side.base;
    for d in side.notes {
        ctx.env.emit(d);
    }
    #[allow(clippy::cast_precision_loss, reason = "counts far below 2^52")]
    for (name, v) in [
        ("trees_proved", side.trees.proved as f64),
        ("trees_out_of_scope", side.trees.out_of_scope as f64),
        ("trees_chained", side.trees.chained as f64),
        ("macc_excluded", side.trees.macc_excluded as f64),
        ("macc_proved_walk", side.trees.macc_proved_walk as f64),
        ("booth_proved", side.trees.booth_proved as f64),
        ("booth_excluded", side.trees.booth_excluded as f64),
        ("plan_replayed", side.trees.plan_replayed as f64),
        ("plan_refused", side.trees.plan_refused as f64),
        ("plan_unproved", side.trees.plan_unproved as f64),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.remove_unread.{name}"), v);
    }
    let (mut pass, refinement) = Scorr::new(opts, gold.clone(), flat);
    run_pass(&mut ctx.env, &mut pass, subject, &refinement)?;
    let sum = |f: fn(&sc_synth::ModuleSweep) -> u32| -> u32 { pass.modules.iter().map(f).sum() };
    let out = SeqSweep {
        candidate_const: sum(|m| m.candidate_const),
        candidate_merge: sum(|m| m.candidate_merge),
        proved_const: pass.constants(),
        merged: pass.merged(),
        no_reset: sum(|m| m.proved_no_reset),
        no_async: sum(|m| m.proved_no_async),
        refuted: sum(|m| m.refuted),
        undecided: sum(|m| m.undecided),
        sim_steps: pass.total(|m| m.sim_steps),
        sim_last_change: pass
            .modules
            .iter()
            .map(|m| m.sim_last_change)
            .max()
            .unwrap_or(0),
        rounds: sum(|m| m.rounds),
        attempts: sum(|m| m.attempts),
        calls: pass.total(|m| m.calls),
        conflicts: pass.total(|m| m.conflicts),
        async_loops: sum(|m| m.async_loops),
        reproof_undecided: refinement.undecided(),
    };
    for d in pass.notes().into_iter().chain(refinement.notes()) {
        ctx.env.emit(d);
    }
    let run = ctx
        .db
        .snapshot()
        .design
        .ext::<SeqRelations>(&SEQ_RELATIONS)
        .map_or(0, SeqRelations::next_run);
    Ok((out, pass.rows(run, flat), Some(gold)))
}

/// The metrics of the register correspondence.
#[allow(clippy::cast_precision_loss, reason = "counts far below 2^52")]
fn seq_metrics(ctx: &mut Ctx, seq: &SeqSweep) {
    for (name, v) in [
        ("seq_candidate_const", f64::from(seq.candidate_const)),
        ("seq_candidate_merge", f64::from(seq.candidate_merge)),
        ("seq_proved_const", f64::from(seq.proved_const)),
        ("seq_merged", f64::from(seq.merged)),
        ("seq_no_reset", f64::from(seq.no_reset)),
        ("seq_no_async", f64::from(seq.no_async)),
        ("seq_refuted", f64::from(seq.refuted)),
        ("seq_undecided", f64::from(seq.undecided)),
        ("seq_sim_steps", seq.sim_steps as f64),
        ("seq_sim_last_change", f64::from(seq.sim_last_change)),
        ("seq_rounds", f64::from(seq.rounds)),
        ("seq_attempts", f64::from(seq.attempts)),
        ("seq_calls", seq.calls as f64),
        ("seq_conflicts", seq.conflicts as f64),
        ("seq_reproof_undecided", f64::from(seq.reproof_undecided)),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.remove_unread.{name}"), v);
    }
}

/// What the hold step counted.
#[derive(Default)]
struct HoldCounts {
    replaced: u32,
    folded: u32,
    listed: u32,
    none: u32,
    other: u32,
    /// The claims proved and applied, by module and node.
    proven: Vec<(craft_bit::BModuleId, craft_bit::NodeId, bool)>,
}

/// The pass `legalize_dff`: the controls that no usable flop of the library carries go into the
/// data. With `synth.clock_gating.enable` on every enable stays on its flop.
///
/// What it did (`DffReport`).
fn legalize_step(ctx: &mut Ctx, subject: &mut BitSubject) -> Result<DffReport, Diagnostic> {
    let Some(libs) = subject.libs.clone() else {
        return Err(Diagnostic::new(
            SYN0110,
            "the design holds no library set: run `lib.load` first",
        ));
    };
    let dont_use =
        DontUse::from_knobs(&ctx.env.knobs).map_err(|d| fail(ctx, d, "reading synth.dont_use"))?;
    let lib =
        MatchLib::new(&libs, &dont_use).map_err(|d| fail(ctx, d, "reading the usable library"))?;
    let gate_knobs = ClockGateKnobs::from_values(&ctx.env.knobs)?;
    let gating = gate_knobs.enable;
    let carriers = sc_synth::carriers_of(&lib, gating);
    let mut pass = LegalizeDff::new(carriers.clone());
    if gate_knobs.data_holds {
        pass = pass.with_holds(u32::try_from(gate_knobs.min_width).unwrap_or(u32::MAX));
    }
    let check = LegalizeRefinement::new(carriers);
    run_pass(&mut ctx.env, &mut pass, subject, &check)?;
    for d in check.take_open() {
        ctx.env.emit(d);
    }
    Ok(pass.report)
}

/// The hold step: the facts, the proof and the rewrite of `subject`, through the pass runner.
fn hold_step(
    ctx: &mut Ctx,
    subject: &mut BitSubject,
    pins: &sc_synth::PinKeep,
) -> Result<HoldCounts, Diagnostic> {
    let mut inputs = hold_inputs(&ctx.env.knobs)?;
    // The constants that replace registers never fold into a port bit that a constraint names.
    inputs.pins.clone_from(pins);
    let check = CheckKnobs::from_values(&ctx.env.knobs)?;
    let sat = SatKnobs::from_values(&ctx.env.knobs)?;
    let opts = CheckOpts {
        sim_words: u32::try_from(check.sim_words).unwrap_or(u32::MAX),
        budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
        escalation: 0,
        members: MEMBER_TRIES,
        local: check.local_match,
        seed: ctx.env.rng(TaskKey(2)).next_u64(),
    };
    let (mut hold, refinement) = SeqConstprop::proving(inputs, opts);
    run_pass(&mut ctx.env, &mut hold, subject, &refinement)?;
    let mut out = HoldCounts {
        replaced: hold.replaced,
        folded: hold.folded,
        ..HoldCounts::default()
    };
    for (_, c) in &hold.modules {
        out.listed += c.listed;
        out.none += c.none;
        out.other += c.other + c.synchroniser + c.kept;
    }
    for d in hold.notes() {
        ctx.env.emit(d);
    }
    out.proven = hold.proven();
    Ok(out)
}

/// The register facts of this run for sign-off (`equiv_record`): the proved hold claims and the
/// applied relations, named by flat register name on the golden side and expanded over the
/// occurrences of their module in the whole design. Without the golden side
/// (`synth.scorr` off) nothing is recorded: the record is a hint, so a missing entry costs
/// only a proof.
fn record_entries(
    bit: &BitIr,
    gold: Option<&sc_synth::GoldBase>,
    proven: &[(craft_bit::BModuleId, craft_bit::NodeId, bool)],
    rows: &[RelationRow],
    flat: bool,
) -> Vec<RecordRow> {
    let Some(gold) = gold else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for &(m, n, v) in proven {
        let Some(label) = bit.leaf_label(n) else {
            continue;
        };
        for (a, _) in gold.record_names(bit.module_name(m), flat, label.0, "") {
            out.push(RecordRow {
                kind: if v { RecordKind::One } else { RecordKind::Zero },
                a,
                b: String::new(),
            });
        }
    }
    for r in rows {
        let kind = match r.kind {
            RelationKind::Zero => RecordKind::Zero,
            RelationKind::One => RecordKind::One,
            RelationKind::Equal => RecordKind::Same,
            RelationKind::Complement => RecordKind::Inverted,
        };
        for (a, b) in gold.record_names(&r.module, r.flat, &r.register, &r.rep) {
            out.push(RecordRow { kind, a, b });
        }
    }
    out
}

pub(crate) struct RemoveUnreadCmd;

/// The live register bits of a Bit IR.
fn registers(ir: &BitIr) -> u32 {
    (0..ir.node_count())
        .map(craft_bit::NodeId::new)
        .filter(|&n| ir.is_alive(n) && ir.node_kind(n).is_seq())
        .count()
        .try_into()
        .unwrap_or(u32::MAX)
}

/// The reset ports and the clock port of the run, from `equiv.resets` and `equiv.clock`.
///
/// # Errors
///
/// `APP1002` when `equiv.clock` is neither empty, `["none"]` nor pairs of a port and an edge.
pub(super) fn hold_inputs(values: &craft_api::knob::KnobValues) -> Result<HoldInputs, Diagnostic> {
    let k = EquivPortKnobs::from_values(values)?;
    // `settings` is the one reading of the shape; an empty clock is not an error here.
    let clock = if k.clock.is_empty() {
        None
    } else {
        match fc_equiv::clock::parse(
            &k.clock,
            craft_kernel::codes::EQUIV_CLOCK_MISSING,
            craft_kernel::codes::EQUIV_CLOCK_BAD,
        )? {
            fc_equiv::model::seq::ClockSpec::One { port, .. } => Some(port),
            // The facts are about one clock. Without it no synchronous reset is claimed.
            fc_equiv::model::seq::ClockSpec::None | fc_equiv::model::seq::ClockSpec::Several(_) => {
                None
            }
        }
    };
    Ok(HoldInputs {
        resets: k
            .resets
            .iter()
            .map(|(port, level)| (port.clone(), level != "low"))
            .collect(),
        clock,
        pins: sc_synth::PinKeep::new(),
        scorr: SynthKnobs::from_values(values)?.scorr,
        reset_steps: u32::try_from(k.reset_steps).unwrap_or(u32::MAX),
        // Without a reset phase no register starts at its reset value, as the sign-off reads it.
        skip_hold: k.reset_steps == 0 || !SynthKnobs::from_values(values)?.seq_constprop,
        incomplete_hold: false,
        correlate_enables: false,
    })
}

impl Command<Ctx> for RemoveUnreadCmd {
    type Params = RemoveUnreadParams;
    type Output = UnreadRemoval;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.remove_unread",
            "Remove the registers that nothing reads from the Bit IR",
            CommandKind::Mutation,
            Stability::Experimental,
            &["synth", "run.self_check", "equiv.resets", "equiv.clock", "equiv.reset_steps", "check", "sat", "datapath"],
            &[],
        )
        .with_description(
            "Removes the flops, latches and clock gates of the Bit IR whose output nothing reads, and the AND and XOR gates that fed only them. A node is read when an output port bit of a top, a cell input or a tri-state port node reaches it through the operands, clocks, enables, data and controls of nodes that are themselves read, and through the instance tree: an instance input is read when the callee reads the input bit, and an output bit of a callee is read when an instance output of it is read, in any module. A register that only feeds itself, or only other unread registers, is unread too, and so is a loop through a child that nothing outside reads. The walk is one pass over the design and is linear in its size.\n\n\
            A module is shared by its instances, so a node of a callee is read when any instance reads it. The gates the walk finds unread are removed in every module, with or without a register; an output port bit that no instance reads and whose driver is removed is driven by 0, and an instance input that reads a removed node is connected to 0. The ports and instances stay. The walk does not cross the modules with a port bit that a constraint names, nor the members and survivors of the groups of merged modules (the netlist holds one module for a group and the check one for each member): their output bits and the pins of their instances count as read. A clock gate is removed only when nothing reads its output, which includes the clocks of the registers that are kept.\n\n\
            The pass runs through the pass runner. With `run.self_check` on (it is off by default, and tests, CI and the benchmarks turn it on), the result is compared with the input: the nodes that are live before and dead after must be removable together from a copy of the input, by a scan of the rows that does not share the walk of the pass, and the copy must be equal to the result. The note `SYN0601` gives the register bits and gates removed for each module that lost a register bit; gates that nothing reads in a module without such a loss are removed without a note and counted in `gates_removed`. The result must also be unread in the walk across the instance tree run again on the input. A self-check that fails is `SYN0603` to `SYN0607`. `synth.check` accounts for the removed registers: it shows on the lowered Word IR that nothing reads them and leaves them out of the pairing. The self-check is a check of our own work; sign-off is the external checker.\n\n\
            The command first runs the pass `legalize_dff`: the enable and the synchronous reset or set to a constant of each register that no usable flop of the library carries go into the data of the flop, exactly (`next = rst ? v : en ? d : q`); the controls that a usable flop carries stay, the asynchronous controls always stay, and with `synth.clock_gating.enable` on every enable stays on its flop (a clock gate carries it), counted by the note `SYN0130` for each module with the bits that no library flop carries (a mapping builds those as logic in front of the data pin, after the logic optimisation). The check of the pass compares the next state of every flop with its controls unfolded, and finds a flop that keeps a control that no usable flop carries (`SYN0139`).

            With `synth.seq_constprop` on, which is the default, the command first reads the reset and clock facts: which input bit of which module is, through instance pins and complements only, a port of the top listed in `equiv.resets` at its active level, or the port of `equiv.clock`. The meet over all instances decides, a kept module gets no reset or clock fact on its inputs, and the trace ends at the ports of the modules that nothing instantiates. Then the claims of the fixpoint across modules and the constants it finds at module ports are proved with SAT within `sat.inproc_conflicts` conflicts a query (each register's exact next state is its reset value, with every claim and port constant substituted; an item that is not decided is dropped with the note `SYN0913` and the fixpoint runs again without it, a refuted one is the error `SYN0912`), every proven register is replaced by its constant, the constants are propagated across the modules as in the stage `lower` (a port bit that a constraint names takes none, and a merged group takes only the facts that the stage recorded; checked as in the stage `lower`) and the result is compared with the input by proving the final claims again (`SYN0914`); the registers and cones that nothing reads then go with the removal below. The note `SYN0901` gives the register bits replaced and the gates folded for each module. It raises the notes `SYN0903` (no reset listed), `SYN0948` (`equiv.reset_steps` is 0: no reset is forced, so nothing is claimed), `SYN0904`, `SYN0909` and `SYN0910` (registers whose reset is not a listed port, comes from a synchroniser or enters through a kept boundary, by module) and the warnings `SYN0911` and `SYN0916` (a listed name that the top lacks).\n\n\
            The output counts the register bits replaced by their reset constant (`registers_held`), the register bits removed because nothing reads them (`registers_unread`) and the gates the constants folded (`gates_folded`), beside the totals. The step runs on the body that the stage `lower` made: the body is one module plus the blocks, so every instance is specialised by its own context, and what holds in one instance of a module and not in another is found; the instances of the blocks are kept as they are.\n\n\
            With `synth.scorr` on, which is the default, the command first makes the golden side as `synth.check` makes it: the frozen Word IR lowered again (`SYN1116` without one, `SYN0110` without a library set), the constants propagated, and the copy that the stage `lower` recorded made again. The register correspondence asks the base of each candidate there, and the facts the command proves are recorded for sign-off (`equiv_record`) by their flat names on that golden side, over every occurrence of their module; with the knob off they are not recorded and `SYN0608` says so.",
        )
        .with_see_also(&["synthesize", "synth.check"])
        .with_diagnostics(&[
            "SYN0001", "SYN0002", "SYN0005", "SYN0006", "SYN0601", "SYN0602", "SYN0603", "SYN0604",
            "SYN0605", "SYN0606", "SYN0607", "SYN0608", "SYN0901", "SYN0902", "SYN0903", "SYN0904", "SYN0905", "SYN0906", "SYN0907", "SYN0908",
            "SYN0909", "SYN0910", "SYN0911", "SYN0912", "SYN0913", "SYN0914", "SYN0915", "SYN0132", "SYN0133", "SYN1721", "SYN1722", "SYN1723", "SYN1734", "SYN1735", "SYN1736", "WRD0140",
            "SYN0130", "SYN0139", "SYN0145", "SYN0916", "SYN0948", "SYN1101", "SYN1102", "SYN1103", "SYN1119", "SYN1123", "SYN1124", "SYN1125", "SYN1120", "SYN1121", "SYN0110", "SYN1116", "APP1002",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["unread", "unread_check"])
        .with_optional_phases(&[
            "legalize_dff", "rewrite_check", "facts", "fixpoint", "proof", "rewrite", "reprove", "rebuild",
        ])
        .with_summary(&["synth.remove_unread.registers_removed", "synth.remove_unread.gates_removed"])
        .with_facts(
            contract("synth.remove_unread").requires,
            contract("synth.remove_unread").provides,
            contract("synth.remove_unread").invalidates,
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one command in phases: hold, correspondence, removal"
    )]
    fn run(&self, ctx: &mut Ctx, _: RemoveUnreadParams) -> Result<UnreadRemoval, Diagnostic> {
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(bit) = design.ext::<BitIr>(&BIT) else {
            return Err(Diagnostic::new(
                SYN0602,
                "the design holds no Bit IR: run the stage `lower` of `synthesize` first",
            ));
        };
        // The body is the copy that the stage `lower` made: the flat body, with the
        // boundaries (`applied_in`) kept.
        // The port bits that a constraint names, from the record of the stage `lower`.
        let pins = design
            .ext::<WordIr>(&WORD)
            .map(|w| pins_in(bit, w, design.ext::<Tops>(&TOPS)))
            .unwrap_or_default();
        let mut subject = BitSubject {
            ir: bit.clone(),
            regions: design.dp_regions.clone(),
            libs: design.libs.clone(),
            tops: design
                .ext::<WordIr>(&WORD)
                .map(|w| tops_in(bit, w, design.ext::<Tops>(&TOPS)))
                .unwrap_or_default(),
            kept: design
                .ext::<WordIr>(&WORD)
                .map(|w| applied_in(bit, w, design.ext::<Tops>(&TOPS)))
                .unwrap_or_default(),
        };
        // The passes of the step: `after` keeps their order, so a pipeline can only leave some out
        // (the enable knobs agree with it, checked when the flow is prepared).
        let plan = ctx.env.pipeline_plan(&[
            LegalizeDff::META.name,
            SeqConstprop::META.name,
            Scorr::META.name,
            Dce::META.name,
        ]);
        let folded_report = if plan.has(LegalizeDff::META.name) {
            legalize_step(ctx, &mut subject)?
        } else {
            DffReport::default()
        };
        let legalized = folded_report.enables + folded_report.resets + folded_report.holds > 0;
        let held = if plan.has(SeqConstprop::META.name)
            && SynthKnobs::from_values(&ctx.env.knobs)?.seq_constprop
        {
            hold_step(ctx, &mut subject, &pins)?
        } else {
            HoldCounts::default()
        };
        // The body is flat when the stage `lower` copied every instance into the top; a block
        // that the flat policy kept is an instance of the body too.
        let flat = design.ext::<WordIr>(&WORD).is_some_and(|w| {
            let tops = design.ext::<Tops>(&TOPS);
            let top = tops_in(bit, w, tops);
            tops.is_some_and(Tops::copied)
                && !top
                    .first()
                    .is_some_and(|&t| sc_synth::inline::reaches_boundary(bit, t, &subject.kept))
        });
        let (seq, rows, gold) = if plan.has(Scorr::META.name) {
            scorr(ctx, &mut subject, flat)?
        } else {
            (SeqSweep::default(), Vec::new(), None)
        };
        let entries = record_entries(bit, gold.as_deref(), &held.proven, &rows, flat);
        let has_gold_names = gold
            .as_deref()
            .is_some_and(sc_synth::GoldBase::names_registers);
        drop(gold);
        let facts = held.proven.len() + rows.len();
        if facts > 0 && !has_gold_names {
            ctx.env.emit(Diagnostic::new(
                SYN0608,
                format!(
                    "{facts} register facts are not recorded for sign-off: `synth.scorr` is off"
                ),
            ));
        }
        let mut pass = Dce::default();
        if plan.has(Dce::META.name) {
            // The walk of unread nodes crosses no block and no module with a port bit that a
            // constraint names (`sealed_in`).
            subject.kept = design
                .ext::<WordIr>(&WORD)
                .map(|w| sealed_in(bit, w, design.ext::<Tops>(&TOPS)))
                .unwrap_or_default();
            run_pass(&mut ctx.env, &mut pass, &mut subject, &BitRefinement)?;
        }
        let out = UnreadRemoval {
            modules: u32::try_from(pass.removed.iter().filter(|r| r.registers > 0).count())
                .unwrap_or(u32::MAX),
            registers_removed: pass.registers(),
            registers_held: held.replaced,
            registers_unread: pass.registers().saturating_sub(held.replaced),
            gates_folded: held.folded,
            hold_reset_listed: held.listed,
            hold_reset_none: held.none,
            hold_reset_other: held.other,
            gates_removed: pass.removed.iter().map(|r| r.gates).sum(),
            seq,
            holds_taken: u32::try_from(folded_report.holds).unwrap_or(u32::MAX),
            holds_capped: u32::try_from(folded_report.holds_capped).unwrap_or(u32::MAX),
            registers_before: registers(bit),
            registers_after: registers(&subject.ir),
        };
        for (name, v) in [
            ("registers_removed", out.registers_removed),
            ("registers_held", out.registers_held),
            ("registers_unread", out.registers_unread),
            ("gates_folded", out.gates_folded),
            ("hold_reset_listed", out.hold_reset_listed),
            ("hold_reset_none", out.hold_reset_none),
            ("hold_reset_other", out.hold_reset_other),
            ("gates_removed", out.gates_removed),
            ("holds_taken", out.holds_taken),
            ("holds_capped", out.holds_capped),
        ] {
            ctx.env
                .events
                .metric(None, &format!("synth.remove_unread.{name}"), f64::from(v));
        }
        seq_metrics(ctx, &out.seq);
        for d in pass.notes() {
            ctx.env.emit(d);
        }
        // Without the removal pass in the pipeline, the hold step is what can have changed the IR.
        let held_changes = !plan.has(Dce::META.name) && held.replaced + held.folded > 0;
        if pass.removed.is_empty()
            && out.seq.proved_const + out.seq.merged == 0
            && !held_changes
            && !legalized
        {
            return Ok(out);
        }
        let mut t = ctx.db.begin();
        let mut ir = subject.ir;
        for n in super::marks::prune_notes(&mut ir) {
            ctx.env.emit(n);
        }
        let bit = Arc::new(ir);
        if let Err(e) = t.set_extension(bit.clone() as Arc<dyn craft_db::Extension>) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        // The room that `relax_area` measured was of the Bit IR before this change.
        t.remove_extension(&sc_synth::RELAX_AREA);
        // A region that lost a boundary signal ends here, with its note.
        match super::marks::dissolve_lost(&mut t, &bit) {
            Ok(notes) => {
                for n in notes {
                    ctx.env.emit(n);
                }
            }
            Err(e) => {
                drop(t);
                return Err(e);
            }
        }
        // The relations the pass applied, appended as one more run of the record.
        if !rows.is_empty() {
            let old = snap
                .design
                .ext::<SeqRelations>(&SEQ_RELATIONS)
                .cloned()
                .unwrap_or_default();
            if let Err(e) = t.set_extension(Arc::new(old.appended(&rows))) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        // The facts for sign-off, appended as one more batch of the record.
        if !entries.is_empty() {
            let old = snap
                .design
                .ext::<EquivRecord>(&EQUIV_RECORD)
                .cloned()
                .unwrap_or_default();
            if let Err(e) = t.set_extension(Arc::new(old.appended(&entries))) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        let _ = t.commit("synth.remove_unread");
        Ok(out)
    }
}
