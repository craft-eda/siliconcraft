//! `synth.clock_gating`: clock gates in front of the registers that share an enable, on the Bit IR.
//!
//! The command runs `sc_synth::ClockGating` through the pass runner on a copy of the Bit IR
//! (verify, pass, verify, self-check of the record) and opens its transaction only at the end,
//! so a failure of any step leaves the design as it was. With `synth.clock_gating.enable` off it
//! changes nothing.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::{Fact, FrameFacts};
use sc_api::knob::Knobs as _;
use sc_bit::{BIT, BitIr};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};
use sc_kernel::{Ctx, TaskKey};
use sc_pass::run_pass;
use sc_sat::{Budget, SatKnobs};
use sc_synth::codes::{SYN1213, SYN1214, SYN1215};
use sc_synth::{
    BitSubject, ClockGateKnobs, ClockGateOpts, ClockGateRefinement, ClockGating, DontUse,
    GateClass, GateReport, MatchLib, TOPS, Tops, applied_in, tops_in,
};
use sc_word::{WORD, WordIr};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;
use sc_kernel::fail;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(ClockGateCmd));
}

/// The parameters of `synth.clock_gating`: none. The knobs `synth`, `check` and `sat` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClockGateParams {}

/// The output of `synth.clock_gating`.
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
    /// The queries the pass asked of the solver: one per equality or implication it proved.
    pub solver_calls: u64,
    /// The relations the pass applied that its self-check did not prove again within
    /// `sat.inproc_conflicts` conflicts (`SYN1212`). Counted only with `run.self_check` on; it
    /// is 0 with the self-check off.
    pub reproof_undecided: u32,
    /// The register bits in groups kept apart by an equality the budget did not decide, whether
    /// or not they have a gate anyway (`SYN1206`). These bits are also in another class.
    pub equal_open_bits: u64,
    /// How many of `equal_open_bits` have a gate.
    pub equal_open_gated: u64,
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
    /// A clock that is not traced to a module input through clock gates.
    pub clock_not_traced: u64,
    /// A latch.
    pub latch: u64,
    /// The libraries have no usable clock-gate cell.
    pub no_library_gate: u64,
}

impl GateClasses {
    fn of(r: &GateReport) -> GateClasses {
        GateClasses {
            grouped: r.total(GateClass::Grouped),
            implied: r.total(GateClass::Implied),
            no_enable: r.total(GateClass::NoEnable),
            below_width: r.total(GateClass::BelowWidth),
            implication_undecided: r.total(GateClass::ImplicationUndecided),
            equal_undecided: r.total(GateClass::EqualUndecided),
            search_limited: r.total(GateClass::SearchLimited),
            falling_edge: r.total(GateClass::FallingEdge),
            clock_not_traced: r.total(GateClass::ClockNotTraced),
            latch: r.total(GateClass::Latch),
            no_library_gate: r.total(GateClass::NoLibraryGate),
        }
    }

    fn rows(&self) -> [(&'static str, u64); 11] {
        [
            ("grouped", self.grouped),
            ("implied", self.implied),
            ("no_enable", self.no_enable),
            ("below_width", self.below_width),
            ("implication_undecided", self.implication_undecided),
            ("equal_undecided", self.equal_undecided),
            ("search_limited", self.search_limited),
            ("falling_edge", self.falling_edge),
            ("clock_not_traced", self.clock_not_traced),
            ("latch", self.latch),
            ("no_library_gate", self.no_library_gate),
        ]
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
            solver_calls: 0,
            reproof_undecided: 0,
            equal_open_bits: 0,
            equal_open_gated: 0,
            classes: GateClasses::default(),
        }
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
            "Puts one library clock gate in front of every group of rising-edge flops that share a clock and an enable, on the Bit IR, and counts every other register bit in a class with its own note. The enable the RTL already has becomes the enable of a gate. The step runs after `synth.logic_opt` and before `synth.map`, and does nothing when `synth.clock_gating.enable` is off. The knob is on by default. With the knob on, `synth.lower` keeps every register enable on its flop, so the step reads it as a literal; a register that no gate takes keeps its enable, and `synth.map` builds it as any register with an enable. An enable that no library flop carries (in `sky130_fd_sc_hd` a register with an asynchronous reset and an enable) is then built as logic in front of the data pin after the logic optimisation, which did not see it; `synth.lower` raises `SYN0130` for these registers.\n\n\
            The step first takes the latches in clock-gate form (a latch that is transparent while the clock is low, and an AND of its output with the clock) as clock gates, as `synth.map` does and raises no note for the ones it leaves: `synth.map` takes again, refuses the same latches and raises `SYN0419` to `SYN0422` once. The step counts those latches in the class latch (`SYN1209`). It follows the clock of every flop to a module input through clock gates, library gate cells and buffers, and keys each flop bit by the clock, the chain of gates in front of it, the enable literal (a literal and its complement are two keys) and the synchronous reset when that reset wins over the enable. A key with at least `synth.clock_gating.min_width` flop bits gets one gate, clocked by the clock behind it, with the key enable as its enable and the test enable tied to 0; the flops move behind the gate and drop their enable. A gate never spans two modules.\n\n\
            Gates are shared in two ways. Groups of one clock whose enables are equal functions share one gate: the enables are simulated on 256 patterns, and groups with equal patterns are proved equal by SAT, against the first of the class and then, for the groups refuted, against the first of those (a pair that is not decided stays apart, `SYN1206`). Then, with `synth.clock_gating.implication` on, a group below the least width looks for up to `synth.clock_gating.max_candidates` gated groups of its clock whose enable its own may imply (first the parts of its own enable, then the gated groups ordered by the ones in their patterns, scanned up to a fixed limit; a group whose search ends at the limit is `SYN1217`); it proves each by SAT and joins the gate of the tightest one it proved (`SYN1202`). Such a flop moves behind that gate and keeps its own enable. An implication that is not decided leaves the group ungated (`SYN1205`). Every proof has `synth.clock_gating.implication_conflicts` conflicts, and the pass applies only a relation it proved. The cell is not chosen here: `synth.map` binds each gate to the smallest usable latch-based clock-gate cell, as it does for the gates of the RTL.\n\n\
            Every flop and latch bit is in exactly one class: gated in a group (`SYN1201`), joined an implied gate (`SYN1202`), no enable (`SYN1203`), in a group below the least width, which gets no new gate (`SYN1204`), ungated for an implication not decided (`SYN1205`), ungated because the search for an implied enable ended at its limit (`SYN1217`), in groups kept apart by an equality not decided (`SYN1206`, which also counts the bits of those groups that have a gate), on a falling or inverted clock (`SYN1207`), clock not traced (`SYN1208`), latch (`SYN1209`), or no usable clock-gate cell in the libraries (`SYN1210`, once). The notes are one per module and class, in module order. A second run of the step on its own output gates nothing with the same knobs: the flops that dropped their enable have none left, and a flop that joined an implied gate keeps its enable but its family then has no gated group to join, so it is in a group below the width.\n\n\
            The pass checks itself through the pass runner. The check applies the recorded edits to a copy of the input and requires the result to be that copy, then requires that each moved flop keeps its behaviour: the gate clock is the old clock, the gate has no test enable, and the enable along the new clock with the enable the flop keeps is the old enable. A difference is `SYN1211` and the design is as it was. The relations the edits rest on are proved again by SAT within `sat.inproc_conflicts` conflicts; one that is not decided is the warning `SYN1212` and a count, and does not reject the result. `synth.check` reads a gated clock as an enable on the netlist side. The sign-off is the external checker: it reads a library clock-gate cell as the model gate `clk & latch(en | te)` from the Liberty clock-gate pins of the cell and traces the clock of the registers behind it.",
        )
        .with_examples(const { &[
            Example::flow(
                "Gate a register that has an enable",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synth.lower"

[[step]]
path = "gate"
command = "synth.clock_gating"
"#,
            ).with_worker(),
            Example::flow(
                "Name the pass of the step and give it an option, which wins for that pass only",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "lower"
command = "synth.lower"

[[step]]
path = "gate"
command = "synth.clock_gating"
pipeline = "bit(clock_gating{min_width=2})"
"#,
            ).with_worker(),
        ]})
        .with_see_also(&["synth.lower", "synth.logic_opt", "synth.map", "synth.check"])
        .with_diagnostics(&[
            "SYN0001", "SYN0002", "SYN0005", "SYN0006",
            "SYN1201", "SYN1202", "SYN1203", "SYN1204", "SYN1205", "SYN1206", "SYN1207",
            "SYN1208", "SYN1209", "SYN1210", "SYN1217",
            "SYN1211", "SYN1212", "SYN1213", "SYN1214", "SYN1215", "SYN1216",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&["keys", "group", "share", "apply", "self_check"])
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
        let pass_values = ctx.env.pass_knobs(ClockGating::META.name);
        let knobs = ClockGateKnobs::from_values(&pass_values)?;
        if !knobs.enable {
            ctx.env.emit(Diagnostic::new(
                SYN1215,
                "synth.clock_gating.enable is off, so the step changed nothing",
            ));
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
                "the design holds no Bit IR: run `synth.lower` first",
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
        let reproof = CheckOpts {
            sim_words: u32::try_from(check.sim_words).unwrap_or(u32::MAX),
            budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
            escalation: 0,
            members: MEMBER_TRIES,
            local: check.local_match,
            seed: ctx.env.rng(TaskKey(3)).next_u64(),
        };
        // The pass proves its relations within `implication_conflicts`; the re-proof of the
        // self-check keeps `sat.inproc_conflicts`.
        let prove = CheckOpts {
            budget: Budget::conflicts(u64::try_from(knobs.implication_conflicts).unwrap_or(1)),
            seed: ctx.env.rng(TaskKey(4)).next_u64(),
            ..reproof
        };
        let mut pass = ClockGating::new(
            &lib,
            ClockGateOpts {
                min_width: u32::try_from(knobs.min_width).unwrap_or(u32::MAX),
                implication: knobs.implication,
                prove,
                max_candidates: u32::try_from(knobs.max_candidates).unwrap_or(u32::MAX),
                reproof,
            },
        );
        let refinement = ClockGateRefinement::new(reproof);
        run_pass(&mut ctx.env, &mut pass, &mut subject, &refinement)?;
        let report = &pass.report;
        let out = ClockGateRun {
            enabled: true,
            gates: report.gates,
            groups: report.groups,
            gated_bits: report.gated_bits,
            mean_bits_per_gate: report.mean_bits_per_gate(),
            rtl_gates_taken: report.rtl_gates_taken,
            solver_calls: report.solver_calls,
            reproof_undecided: refinement.undecided(),
            equal_open_bits: report.equal_open.iter().map(|o| o.count.bits).sum(),
            equal_open_gated: report.equal_open.iter().map(|o| o.gated).sum(),
            classes: GateClasses::of(report),
        };
        metrics(ctx, &out);
        // The Bit IR changes only with a gate or a take; else nothing is committed.
        if out.gates > 0 || out.rtl_gates_taken > 0 {
            let mut t = ctx.db.begin();
            if let Err(e) = t.set_extension(Arc::new(subject.ir)) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
            let _ = t.commit("synth.clock_gating");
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
        ("solver_calls".to_owned(), out.solver_calls as f64),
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
