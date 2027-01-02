//! The stage `clock_gating`: clock gates in front of the registers that share an enable, on the Bit IR.
//!
//! The command runs `sc_synth::ClockGating` through the pass runner on a copy of the Bit IR
//! (verify, pass, verify, self-check of the record) and opens its transaction only at the end,
//! so a failure of any step leaves the design as it was. With `synth.clock_gating.enable` off it
//! changes nothing.

use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::{Fact, FrameFacts};
use craft_api::knob::Knobs as _;
use craft_bit::{BIT, BitIr};
use craft_kernel::Ctx;
use craft_pass::run_pass;
use craft_sat::SatKnobs;
use craft_word::{WORD, WordIr};
use sc_check::CheckKnobs;
use sc_synth::codes::{SYN1213, SYN1214, SYN1215};
use sc_synth::roots_of_design;
use sc_synth::{
    BitSubject, CLOCK_GATING, ClockGateKnobs, ClockGateOpts, ClockGateRecord, ClockGateRefinement,
    ClockGating, DontUse, GateClass, GateReport, MatchLib, TOPS, Tops, applied_in, tops_in,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use craft_kernel::fail;

/// The parameters of the stage `clock_gating`: none. The knobs `synth`, `check` and `sat` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClockGateParams {}

/// The output of the stage `clock_gating`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct ClockGateRun {
    /// Whether `synth.clock_gating.enable` was on. Off, every count is 0 and nothing changed.
    pub enabled: bool,
    /// The clock gates made.
    pub gates: u32,
    /// The groups that got a gate (the same as `gates`).
    pub groups: u32,
    /// The register bits behind the new gates.
    pub gated_bits: u64,
    /// The register bits behind one new gate, on average; 0 without a gate.
    pub mean_bits_per_gate: f64,
    /// The latches in clock-gate form that became clock gates.
    pub rtl_gates_taken: u32,
    /// The clock roots of the constraints that ended the clock trace besides the module inputs
    /// (`synth.clock_gating.constraint_roots`; 0 with the knob off).
    pub roots: u64,
    /// The queries the pass asked of the solver: one per equality or implication it proved.
    pub solver_calls: u64,
    /// The solvers of the hold search dropped for a new one at a bit boundary
    /// (`synth.clock_gating.hold_vars` and `synth.clock_gating.hold_flops`).
    pub hold_recycles: u64,
    /// The relations the pass applied that its self-check did not prove again within
    /// `sat.inproc_conflicts` conflicts (`SYN1212`). Counted only with `run.self_check` on; it
    /// is 0 with the self-check off.
    pub reproof_undecided: u32,
    /// The register bits in groups kept apart by an equality the budget did not decide, whether
    /// or not they have a gate anyway (`SYN1206`). These bits are also in another class.
    pub equal_open_bits: u64,
    /// How many of `equal_open_bits` have a gate.
    pub equal_open_gated: u64,
    /// The covers of the cover search that the stage built (`synth.clock_gating.hold_cover`).
    pub covers_built: u64,
    /// The Bit IR nodes those covers made.
    pub cover_nodes: u64,
    /// The register bits that got an enable from the cover search.
    pub cover_bits: u64,
    /// Every live flop and latch bit in exactly one class.
    pub classes: GateClasses,
}

/// The register bits of each class.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub(crate) struct GateClasses {
    /// Gated in a group that shares its enable literal.
    pub grouped: u64,
    /// In a group below `synth.clock_gating.min_width` that joined the gate of an enable its own
    /// enable implies (`SYN1202`).
    pub implied: u64,
    /// No enable, or a constant one.
    pub no_enable: u64,
    /// In a group below `synth.clock_gating.min_width`.
    pub below_width: u64,
    /// Left ungated because an implication to a gated enable was not decided within
    /// `synth.clock_gating.implication_conflicts` conflicts (`SYN1205`).
    pub implication_undecided: u64,
    /// Left ungated, in a group that an equality the budget did not decide kept apart. The note
    /// of the equality (`SYN1206`) also counts the bits of such groups that have a gate.
    pub equal_undecided: u64,
    /// Left ungated: the search for an implied enable ended at its limit (`SYN1217`).
    pub search_limited: u64,
    /// A falling-edge or inverted clock.
    pub falling_edge: u64,
    /// A clock that is not traced to a root through clock gates: a module input or, with
    /// `synth.clock_gating.constraint_roots`, a clock source of the constraints.
    pub clock_not_traced: u64,
    /// A latch.
    pub latch: u64,
    /// The libraries have no usable clock-gate cell.
    pub no_library_gate: u64,
    /// Skipped by the hold search: the window of the bit is over a cap (`SYN1218`).
    pub hold_skipped: u64,
    /// The hold search found no condition and a query was not decided (`SYN1219`).
    pub hold_undecided: u64,
    /// The hold search found no condition and no query was undecided (`SYN1220`).
    pub no_hold: u64,
}

impl GateClasses {
    fn of(r: &GateReport) -> GateClasses {
        let mut out = GateClasses::default();
        for c in GateClass::ALL {
            *out.slot(c) = r.total(c);
        }
        out
    }

    /// The field of class `c`.
    fn slot(&mut self, c: GateClass) -> &mut u64 {
        match c {
            GateClass::Grouped => &mut self.grouped,
            GateClass::Implied => &mut self.implied,
            GateClass::NoEnable => &mut self.no_enable,
            GateClass::BelowWidth => &mut self.below_width,
            GateClass::ImplicationUndecided => &mut self.implication_undecided,
            GateClass::EqualUndecided => &mut self.equal_undecided,
            GateClass::SearchLimited => &mut self.search_limited,
            GateClass::FallingEdge => &mut self.falling_edge,
            GateClass::ClockNotTraced => &mut self.clock_not_traced,
            GateClass::Latch => &mut self.latch,
            GateClass::NoLibraryGate => &mut self.no_library_gate,
            GateClass::HoldSkipped => &mut self.hold_skipped,
            GateClass::HoldUndecided => &mut self.hold_undecided,
            GateClass::NoHold => &mut self.no_hold,
        }
    }

    /// The name and bits of every class, in class order.
    fn rows(&self) -> [(&'static str, u64); 14] {
        let mut copy = GateClasses { ..*self };
        GateClass::ALL.map(|c| (c.name(), *copy.slot(c)))
    }
}

impl ClockGateRun {
    fn off() -> ClockGateRun {
        ClockGateRun {
            enabled: false,
            gates: 0,
            groups: 0,
            gated_bits: 0,
            mean_bits_per_gate: 0.0,
            rtl_gates_taken: 0,
            roots: 0,
            solver_calls: 0,
            hold_recycles: 0,
            reproof_undecided: 0,
            equal_open_bits: 0,
            equal_open_gated: 0,
            covers_built: 0,
            cover_nodes: 0,
            cover_bits: 0,
            classes: GateClasses::default(),
        }
    }
}

/// Takes the record of an earlier run out of the design, when there is one (no transaction
/// otherwise, so the epoch stays).
fn clear_record(ctx: &mut Ctx) {
    if ctx
        .db
        .snapshot()
        .design
        .ext::<ClockGateRecord>(&CLOCK_GATING)
        .is_some()
    {
        let mut t = ctx.db.begin();
        t.remove_extension(&CLOCK_GATING);
        let _ = t.commit("synth.clock_gating");
    }
}

pub(crate) struct ClockGateCmd;

impl Command<Ctx> for ClockGateCmd {
    type Params = ClockGateParams;
    type Output = ClockGateRun;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.clock_gating",
            "Put clock gates in front of registers that share an enable, on the Bit IR",
            CommandKind::Mutation,
            Stability::Experimental,
            &["synth", "run.self_check", "check", "sat"],
            &[],
        )
        .with_description(
            "Puts one library clock gate in front of every group of rising-edge flops that share a clock and an enable, on the Bit IR, and counts every other register bit in a class with its own note. The enable the RTL already has becomes the enable of a gate. The step runs after the stage `logic_opt` and before the stage `map`, and does nothing when `synth.clock_gating.enable` is off. The knob is on by default. With the knob on, the stage `lower` keeps every register enable on its flop, so the step reads it as a literal; a register that no gate takes keeps its enable, and the stage `map` builds it as any register with an enable. An enable that no library flop carries (in `sky130_fd_sc_hd` a register with an asynchronous reset and an enable) is then built as logic in front of the data pin after the logic optimisation, which did not see it; the stage `lower` raises `SYN0130` for these registers.\n\n\
            The step first takes the latches in clock-gate form (a latch that is transparent while the clock is low, and an AND of its output with the clock) as clock gates, as the stage `map` does and raises no note for the ones it leaves: the stage `map` takes again, refuses the same latches and raises `SYN0419` to `SYN0422` once. The step counts those latches in the class latch (`SYN1209`). It follows the clock of every flop to a root through clock gates, library gate cells and buffers (a root is a module input or, with `synth.clock_gating.constraint_roots`, a clock source of the constraints, the first one met; the sources the Bit IR cannot resolve are notes `SYN1232` to `SYN1238`), and keys each flop bit by the clock, the chain of gates in front of it, the enable literal (a literal and its complement are two keys) and the synchronous reset when that reset wins over the enable. A key with at least `synth.clock_gating.min_width` flop bits gets one gate, clocked by the clock behind it, with the key enable as its enable and the test enable tied to 0; the flops move behind the gate and drop their enable. A gate never spans two modules.\n\n\
            Gates are shared in two ways. Groups of one clock whose enables are equal functions share one gate: the enables are simulated on 256 random patterns, colliding groups are refined by biased and guided patterns and then proved equal in batched SAT rounds with global counterexample refinement across colliding classes (a pair that is not decided stays apart, `SYN1206`). Then, with `synth.clock_gating.implication` on, a group below the least width looks for up to `synth.clock_gating.max_candidates` gated groups of its clock whose enable its own may imply (first the parts of its own enable, then the gated groups ordered by the ones in their patterns, scanned up to a fixed limit; a group whose search ends at the limit is `SYN1217`); it proves each by SAT and joins the gate of the tightest one it proved (`SYN1202`). Such a flop moves behind that gate and keeps its own enable. An implication that is not decided leaves the group ungated (`SYN1205`). Every proof has `synth.clock_gating.implication_conflicts` conflicts, and the pass applies only a relation it proved. The cell is not chosen here: the stage `map` binds each gate to the smallest usable latch-based clock-gate cell, as it does for the gates of the RTL.\n\n\
            Every flop and latch bit is in exactly one class: gated in a group (`SYN1201`), joined an implied gate (`SYN1202`), no enable (`SYN1203`), in a group below the least width, which gets no new gate (`SYN1204`), ungated for an implication not decided (`SYN1205`), ungated because the search for an implied enable ended at its limit (`SYN1217`), in groups kept apart by an equality not decided (`SYN1206`, which also counts the bits of those groups that have a gate), on a falling or inverted clock (`SYN1207`), clock not traced (`SYN1208`), latch (`SYN1209`), or no usable clock-gate cell in the libraries (`SYN1210`, once). With `synth.clock_gating.hold` on, a bit with no enable is also skipped by the hold search (`SYN1218`), has no hold condition found with a query undecided (`SYN1219`) or with none (`SYN1220`), and the bits of a module with no sequential model stay in `SYN1203` with the note `SYN1224`; `SYN1221` counts the conditions whose node stays in the data of the gated bits because a reader is outside them, `SYN1225` the bits whose data rewrite was not proved, and neither is a class. The notes are one per module and class, in module order. A second run of the step on its own output gates nothing more in the cases the hold search sees: it skips a condition when a gate on the flop's clock has that enable or one that implies it (a condition that stops the clock where the gate does not, or an implication that is not decided, is still a new gate). The flops that dropped their enable have none left, and a flop that joined an implied gate keeps its enable but its family then has no gated group to join, so it is in a group below the width.\n\n\
            The pass checks itself through the pass runner. The check applies the recorded edits to a copy of the input and requires the result to be that copy, then requires that each moved flop keeps its behaviour: the gate clock is the old clock, the gate has no test enable, and the enable along the new clock with the enable the flop keeps is the old enable. A difference is `SYN1211` and the design is as it was. The relations the edits rest on are proved again by SAT within `sat.inproc_conflicts` conflicts; one that is not decided is the warning `SYN1212` and a count, and does not reject the result. `synth.check` reads a gated clock as an enable on the netlist side. The sign-off is the external checker: it reads a library clock-gate cell as the model gate `clk & latch(en | te)` from the Liberty clock-gate pins of the cell and traces the clock of the registers behind it.",
        )
        .with_see_also(&["synthesize", "synth.check"])
        .with_diagnostics(&[
            "SYN0001", "SYN0002", "SYN0005", "SYN0006",
            "SYN1201", "SYN1202", "SYN1203", "SYN1204", "SYN1205", "SYN1206", "SYN1207",
            "SYN1208", "SYN1209", "SYN1210", "SYN1217", "SYN1218", "SYN1219", "SYN1220", "SYN1221", "SYN1222", "SYN1223", "SYN1224", "SYN1225", "SYN1226", "SYN1228", "SYN1230", "SYN1231",
            "SYN1002", "SYN1021", "SYN1232", "SYN1233", "SYN1234", "SYN1235", "SYN1236", "SYN1237", "SYN1238", "TIM0001", "TIM0107",
            "SYN1211", "SYN1212", "SYN1213", "SYN1214", "SYN1215", "SYN1216",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["keys", "hold", "cover", "group", "share", "apply", "rewrite", "self_check"])
        .with_optional_phases(&["take"])
        .with_summary(&["synth.clock_gating.gates", "synth.clock_gating.gated_bits"])
        .with_frame(
            FrameFacts::new(&[Fact::Library], &[], &[]),
            FrameFacts::NONE,
        )
        .with_facts(
            contract("synth.clock_gating").requires,
            contract("synth.clock_gating").provides,
            contract("synth.clock_gating").invalidates,
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one command: knobs, pass, notes, commit"
    )]
    fn run(&self, ctx: &mut Ctx, _: ClockGateParams) -> Result<ClockGateRun, Diagnostic> {
        ctx.env.job.check()?;
        // The options of the pass in the pipeline of the step win for this pass only.
        let plan = ctx
            .env
            .pipeline_plan_or(crate::pipelines::CLOCK_GATING.default_plan());
        let pass_values = ctx.env.pass_knobs_of(&plan, ClockGating::META.name);
        let knobs = ClockGateKnobs::from_values(&pass_values)?;
        if !knobs.enable {
            ctx.env.emit(Diagnostic::new(
                SYN1215,
                "synth.clock_gating.enable is off, so the step changed nothing",
            ));
            // A record of an earlier run would give reasons for a design this run did not touch.
            clear_record(ctx);
            metrics(ctx, &ClockGateRun::off());
            return Ok(ClockGateRun::off());
        }
        let check = CheckKnobs::from_values(&ctx.env.knobs)?;
        let sat = SatKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(bit) = design.ext::<BitIr>(&BIT) else {
            return Err(Diagnostic::new(
                SYN1213,
                "the design holds no Bit IR: run the stage `lower` of `synthesize` first",
            ));
        };
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                SYN1214,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
        };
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
        let opts = ClockGateOpts::from_knobs(&knobs, &check, &sat, &ctx.env);
        let refinement = ClockGateRefinement::new(opts.reproof);
        let mut pass = ClockGating::new(&lib, opts);
        let mut root_notes = Vec::new();
        if knobs.constraint_roots {
            let found = roots_of_design(
                &subject.ir,
                &design.constraints,
                libs,
                design.ext::<Tops>(&TOPS).and_then(Tops::pin_files),
                &ctx.env.job,
                None,
            )?;
            pass.roots = found.roots;
            root_notes = found.notes;
        }
        run_pass(&mut ctx.env, &mut pass, &mut subject, &refinement)?;
        let report = &pass.report;
        let out = ClockGateRun {
            enabled: true,
            gates: report.gates,
            groups: report.groups,
            gated_bits: report.gated_bits,
            mean_bits_per_gate: report.mean_bits_per_gate(),
            rtl_gates_taken: report.rtl_gates_taken,
            roots: pass.roots.len() as u64,
            solver_calls: report.solver_calls,
            hold_recycles: report.hold_recycles,
            reproof_undecided: refinement.undecided(),
            equal_open_bits: report.equal_open.iter().map(|o| o.count.bits).sum(),
            equal_open_gated: report.equal_open.iter().map(|o| o.gated).sum(),
            covers_built: report.cover.covers_built,
            cover_nodes: report.cover.cover_nodes,
            cover_bits: report.cover.found,
            classes: GateClasses::of(report),
        };
        metrics(ctx, &out);
        for (name, v) in pass.report.cover.rows() {
            #[allow(clippy::cast_precision_loss, reason = "counts far below 2^53")]
            ctx.env.events.metric(
                None,
                &format!("synth.clock_gating.hold_cover.{name}"),
                v as f64,
            );
        }
        // The Bit IR changes only with a gate or a take. The record of the classes is set when it
        // differs from the stored one, so `synth.report_clock_gating` reads the last run and a run
        // that changes nothing keeps the epoch.
        let record = ClockGateRecord::of_report(report);
        let new_record = !design
            .ext::<ClockGateRecord>(&CLOCK_GATING)
            .is_some_and(|old| craft_db::Extension::content_eq(old, &record));
        let new_ir = out.gates > 0 || out.rtl_gates_taken > 0;
        if new_ir || new_record {
            let mut t = ctx.db.begin();
            if new_ir && let Err(e) = t.set_extension(Arc::new(subject.ir)) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
            if new_record && let Err(e) = t.set_extension(Arc::new(record)) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
            let _ = t.commit("synth.clock_gating");
        }
        for d in root_notes {
            ctx.env.emit(d);
        }
        for d in pass.notes() {
            ctx.env.emit(d);
        }
        for d in refinement.notes() {
            ctx.env.emit(d);
        }
        Ok(out)
    }
}

/// Records the counts as metrics.
#[allow(clippy::cast_precision_loss, reason = "counts far below 2^53")]
fn metrics(ctx: &mut Ctx, out: &ClockGateRun) {
    let mut rows: Vec<(String, f64)> = vec![
        ("enabled".to_owned(), f64::from(u8::from(out.enabled))),
        ("gates".to_owned(), f64::from(out.gates)),
        ("groups".to_owned(), f64::from(out.groups)),
        ("gated_bits".to_owned(), out.gated_bits as f64),
        ("mean_bits_per_gate".to_owned(), out.mean_bits_per_gate),
        ("rtl_gates_taken".to_owned(), f64::from(out.rtl_gates_taken)),
        ("roots".to_owned(), out.roots as f64),
        ("solver_calls".to_owned(), out.solver_calls as f64),
        ("hold_recycles".to_owned(), out.hold_recycles as f64),
        (
            "reproof_undecided".to_owned(),
            f64::from(out.reproof_undecided),
        ),
        ("equal_open_bits".to_owned(), out.equal_open_bits as f64),
        ("equal_open_gated".to_owned(), out.equal_open_gated as f64),
    ];
    for (class, v) in out.classes.rows() {
        rows.push((format!("bits_{class}"), v as f64));
    }
    for (name, v) in rows {
        ctx.env
            .events
            .metric(None, &format!("synth.clock_gating.{name}"), v);
    }
}
