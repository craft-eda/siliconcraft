//! `synth.check`: the mapped netlist checked against the frozen Word IR.
//!
//! The command is a query. It lowers the frozen copy of the Word IR, reads the netlist back as
//! a Bit IR and compares the two on the snapshot. It changes nothing.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::knob::Knobs;
use sc_bit::{BIT, BitIr};
use sc_check::{CheckKnobs, CheckOpts, MEMBER_TRIES};
use sc_kernel::{Ctx, TaskKey};
use sc_sat::{Budget, SatKnobs};
use sc_synth::LiveProgress;
use sc_synth::codes::{SYN0006, SYN0110, SYN0532};
use sc_synth::map::units::UNIT_COST;
use sc_synth::{
    DatapathKnobs, DontUse, LIT_NETS, LowerOpts, MatchLib, StoredLitNets, SynthKnobs,
    check_golden_inlined,
};
use sc_word::{VerifyOptions, WORD_GOLDEN, WordIr, verify};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::remove_unread::hold_inputs;
use super::rtl::contract;
use sc_kernel::fail;

/// What the stage `lower` of the netlist side did with the pass `csa_merge` (`Tops::csa`): the
/// golden side runs the same merge with the same pattern sets. A design with no record was not
/// lowered by the stage: nothing was merged.
pub(super) fn csa_record(design: &sc_db::Design) -> sc_synth::CsaRecord {
    design
        .ext::<sc_synth::Tops>(&sc_synth::TOPS)
        .and_then(sc_synth::Tops::csa)
        .unwrap_or(sc_synth::CsaRecord::NOT_RUN)
}

/// Sets the options of the merge on the golden side from the record of the stage `lower`.
pub(super) fn csa_opts(design: &sc_db::Design, o: &mut sc_synth::lower::LowerOpts) {
    let rec = csa_record(design);
    o.csa_trees = rec.merges();
    o.csa_exact = rec.exact_extensions;
}

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(CheckCmd));
}

/// The parameters of `synth.check`: none. The knobs `synth`, `datapath`, `check` and `sat`
/// steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckParams {}

/// The output of `synth.check`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Checking {
    /// The number of modules compared.
    pub modules: u32,
    /// The number of register bits paired by name.
    pub registers: u64,
    /// The number of outputs compared: ports, register pins, and the pins of cells and
    /// instances.
    pub outputs: u64,
    /// The register bits of the frozen Word IR that the netlist lacks and that nothing reads
    /// (the stage `dce` removed them). They are not paired.
    pub unread_registers: u64,
    /// The register bits that the netlist lacks and that were proved to hold their reset value
    /// (`equiv.resets` set). The frozen Word IR side was compared without them, so they are
    /// counted in `unread_registers` too.
    pub held_registers: u64,
    /// The register bits of the netlist that the comparison read as enabled by a gate: their
    /// clock was a gated clock, and the comparison read the gate as an enable of the flop, on
    /// both sides.
    pub gated_registers: u64,
    /// The test ports held at their functional value on both sides (`SYN1310`), as
    /// `module.port = value`: a port of the scan record that the frozen Word IR has too, such as
    /// an RTL test enable. The claim is: equal while these ports are at those values.
    pub held_test_ports: Vec<String>,
    /// The outputs proved equal.
    pub outputs_proved: u64,
    /// The outputs left open within the budgets (`CHK0002`, `SYN0543`): neither proved nor
    /// different.
    pub outputs_unproved: u64,
    /// The recorded relations of the register correspondence that the budgets and the escalation
    /// left open (`SYN1112`, `SYN1122`): assumed as the pass has them, so the check is no proof of
    /// them. Not outputs.
    pub relations_assumed: u64,
    /// The outputs found different. The command fails on one, so a command that ends reports 0.
    pub outputs_different: u64,
    /// The distinct modules of the netlist: the top and the modules below it.
    pub contents: u32,
    /// The occurrences of the modules below the top, the top included: what a flat copy of the
    /// netlist would hold. It is 1 for a netlist of one module.
    pub occurrences: u64,
}

/// The modules of the netlist below the top and their occurrences.
fn content_counts(design: &sc_db::Design) -> (u32, u64) {
    let counts = sc_db::occurrence::occurrence_counts(&design.hier());
    let contents = counts.values().filter(|&&n| n > 0).count();
    let occurrences = counts.values().fold(0u64, |a, &n| a.saturating_add(n));
    (u32::try_from(contents).unwrap_or(u32::MAX), occurrences)
}

struct CheckCmd;

impl Command<Ctx> for CheckCmd {
    type Params = CheckParams;
    type Output = Checking;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.check",
            "Check the netlist against the frozen Word IR",
            CommandKind::Query,
            Stability::Experimental,
            &["synth", "run.self_check", "datapath", "check", "sat", "equiv.resets", "equiv.clock", "equiv.reset_steps"],
            &[],
        )
        .with_description(
            "Checks the mapped netlist against the frozen copy of the Word IR that `elaborate` made. The frozen Word IR is lowered with the rules of the stage `lower`, the netlist is read back as a Bit IR from the Liberty function and sequential data of each cell, and the two are compared on `check.sim_words` words of 64 random patterns and then by SAT within `sat.inproc_conflicts` conflicts a call; an output that this budget leaves undecided is asked again in rounds, with the budget doubled in each round, within `check.escalation_conflicts` conflicts per module. Before SAT, a node of the netlist is matched to a node of the other side by its truth table over points already proved equal (`check.local_match`). Registers, latches and clock gates are cut points, paired by name (`sc_bit::name_key`); a register is compared by its next-state value, and the pins of cells kept as they are and of instances are compared too. The frozen Word IR is lowered with the passes of the stage `lower` that it recorded: `csa_merge` and `legalize_booth` run as the stage ran them (`Tops`), each merged sum and each product written as Booth rows proved against the ops it replaced; a sum or product that is not proved stays as it was (`SYN1722`, `SYN1734`) and the comparison decides. Where the pass `tree_arrival` of the stage `datapath` built a counter tree again from arrival times, the design records its plan: the golden side builds the tree of each plan for the `macc` of the same module, width and addends, so the two sides share its points, and proves it like every tree (a plan that no sum takes or that does not fit its matrix is `SYN1735` and the sum is the Dadda tree; a tree of a plan that is not proved is `SYN1736` and the sum is chained adders); the metrics `plan_replayed`, `plan_refused` and `plan_unproved` count them.\n\n\
            A difference is `CHK0001` naming `synth.check`, with the module, the output and a counterexample. A register that only one side has is `SYN0530`, except a register of the Word IR that the netlist lacks and that nothing reads (the stage `dce` removes those): it is shown unread on the lowered Word IR, left out of the pairing and counted in `unread_registers`. An output that is not decided within these budgets is a `CHK0002` warning and does not fail the command; the warning `SYN0543` gives their number and the command reports the outputs proved, unproved and different. A recorded relation of the register correspondence that these budgets and their escalation leave open is assumed as the pass has it (`SYN1112`, `SYN1122`) and counted in `relations_assumed`: the check is then no proof of it, and `outputs_unproved` stays a count of outputs. The command reports every module that fails, not only the first. A gated clock (a clock gate, or the latch and AND of one) is read as the enable of its flops on both sides (a flop on a complemented gated clock stays on its gate, with a note), so a netlist with gates added after the lowering is compared with the enable of the Word IR; `gated_registers` counts the register bits of the netlist read as enabled this way. A design without a frozen Word IR is `SYN0532`, one without a top module `SYN0518`; a frozen Word IR that fails the verifier is `SYN0006`, and one without a module for the top of the netlist is `SYN0533`. With a scan record, a test port that the record holds at a functional value (the scan enable, the test mode, a held port) and that the frozen Word IR also has, such as an RTL test enable that drives a clock gate, is held at that value on both sides; `SYN1310` and `held_test_ports` list each one.\n\n\
            With `synth.seq_constprop` on and `equiv.resets` set, a register of the frozen Word IR that the netlist lacks and that is reset by a listed port at its active level (for a synchronous reset the top clock `equiv.clock` and a step-0 cone that step 0 overrides) is not `SYN0530` at once: the registers that the stage `dce` replaced by their reset value with `synth.seq_constprop` on are proved to hold it, with the shared prover of that pass (SAT within `sat.inproc_conflicts` conflicts a query, Houdini rounds; an item not decided is dropped with `SYN0913`, a refuted one is `SYN0912`), replaced by the constant on the Word IR side, the constants propagated across the modules with the checked propagation, and then the comparison runs as before. The note `SYN0536` gives, per module, the register bits proved and the rounds. A register that is not proved stays `SYN0530`; a register without a reset is never claimed; a netlist that differs is `CHK0001` as before.\n\n\
            The lowered Word IR is inlined by the function of the stage `lower` (after the constant propagation and its check) and compared with the one module of the netlist; the registers pair by their flat names, and what the inline refuses is `SYN1002` to `SYN1009`. The blocks (`design.block`) stay modules: the Word IR gets the same partial copy as the stage `lower` made, each module of the netlist is compared with the module of that copy, and the instances of the blocks are cut points. The output counts the `contents` (the distinct modules of the netlist: the top and the modules below it) and their `occurrences`.\n\n\
            With a scan record in the design (the stage `scan` of `synthesize` ran), the netlist is read in functional mode: the scan enable, the test mode and the other test ports at their functional values are constants of the netlist side, so a scan cell reads as its plain flop; the ports that only carry test signals (scan in, scan out, the punched ports of the hierarchy, and the constant test ports) are left out of the comparison and the Word IR side is unchanged. Every cell the record lists as added by the stage `scan` (multiplexers, select inverters, reset fixes, the output multiplexer of a shared scan out) must reduce under those constants to a constant or a wire, or drive only scan in pins and scan out ports; a cell that does not is `SYN1307` naming the cell, and one that is gone is `SYN1308`. An input that only carries test signals may be read only by scan in pins, those cells and test ports of child modules; a functional reader is `SYN1309`. This resolution is trusted bookkeeping; the external sign-off, which does not read the record, covers it. Without a record the command is as described above. The chains themselves are proved by `dft.check`.\n\n\
            This is the internal check of our own work. It is not the sign-off verdict: sign-off is `cargo xtask bench sec`, which runs the external checker. The command changes nothing in the design.",
        )
        .with_examples(const { &[
            Example::script(
                "Lower, optimise, map and check a register behind a select",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
read -sources crates/sc-app/help/data/sel_reg.sv -compilation_unit single -label rtl
elaborate -top sel_reg -label elaborate
synthesize -from lower -to lower -label lower
synthesize -from logic_opt -to logic_opt -label opt
io.read_sdc -files crates/sc-app/help/data/sel_reg.sdc -label constraints
synthesize -from map -to map -label map
synth.check -label check
",
            ).with_worker(),
        ]})
        .with_see_also(&["synthesize", "elaborate"])
        .with_diagnostics(&[
            "SYN0006", "SYN0110", "SYN0514", "SYN0515", "SYN0516", "SYN0517", "SYN0518", "SYN0540", "SYN0541",
            "SYN0520", "SYN0521", "SYN0522", "SYN0523", "SYN0524", "SYN0525", "SYN0526",
            "SYN0527", "SYN0528", "SYN0530", "SYN0543", "SYN0532", "SYN0533", "SYN0536", "SYN0912",
            "SYN0911", "SYN0913", "SYN0915", "SYN0916", "APP1002", "CHK0001", "CHK0002",
            "CHK0101", "CHK0102", "CHK0103", "CHK0104", "SYN1002", "SYN1004", "SYN1005",
            "SYN1006", "SYN1007", "SYN1008", "SYN1009", "SYN1011", "SYN1013", "SYN1117", "SYN1119", "SYN1307",
            "SYN1308", "SYN1309", "SYN1715", "SYN1716", "SYN1717", "SYN1718", "SYN1719", "SYN1720", "SYN1721", "SYN1722", "SYN1723", "SYN1734", "SYN1735", "SYN1736", "WRD0140", "SYN0132", "SYN0133",
        ])
        .with_phases(&["check"])
        .with_progress(&[("check", "modules")])
        .with_summary(&["synth.check.registers", "synth.check.outputs"])
        .with_facts(
            contract("synth.check").requires,
            contract("synth.check").provides,
            contract("synth.check").invalidates,
        )
    }

    #[allow(clippy::too_many_lines, reason = "one query in the order of its steps")]
    fn run(&self, ctx: &mut Ctx, _: CheckParams) -> Result<Checking, Diagnostic> {
        let datapath = DatapathKnobs::from_values(&ctx.env.knobs)?;
        let check = CheckKnobs::from_values(&ctx.env.knobs)?;
        let sat = SatKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
        };
        ctx.env.job.check()?;
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(golden) = design.ext::<WordIr>(&WORD_GOLDEN) else {
            return Err(Diagnostic::new(
                SYN0532,
                "the design holds no frozen Word IR: run `elaborate` first",
            ));
        };
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                SYN0110,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let bad: Vec<Diagnostic> = if sc_synth::self_check_on(&ctx.env.knobs)? {
            verify(golden, &design.dp_regions, &VerifyOptions::structural(0))
                .diags
                .into_iter()
                .filter(|d| d.severity() == Severity::Error)
                .collect()
        } else {
            Vec::new()
        };
        if !bad.is_empty() {
            let n = bad.len();
            for d in bad {
                ctx.env.emit(d);
            }
            return Err(Diagnostic::new(
                SYN0006,
                format!("the frozen Word IR of synth.check fails the verifier with {n} errors"),
            ));
        }
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail(ctx, diags, "reading the usable library")),
        };
        let words = u32::try_from(check.sim_words).unwrap_or(u32::MAX);
        let ops: u64 = golden
            .modules()
            .into_iter()
            .filter(|m| !golden.is_library(*m))
            .map(|m| golden.ops_of(m).len() as u64)
            .sum();
        ctx.env
            .job
            .charge(ops.max(1).saturating_mul(u64::from(words)))?;
        let limits = CheckOpts {
            sim_words: words,
            budget: Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
            escalation: u64::try_from(check.escalation_conflicts).unwrap_or(0),
            members: MEMBER_TRIES,
            local: check.local_match,
            seed: ctx.env.rng(TaskKey(0)).next_u64(),
        };
        // The Bit IR that the stage `map` covered and its literal table, for the hints.
        let table = design
            .ext::<StoredLitNets>(&LIT_NETS)
            .map(StoredLitNets::lit_nets);
        let subject = design.ext::<BitIr>(&BIT).zip(table.as_ref());
        let _phase = ctx.env.live.phase("check");
        let hold = {
            // The hold step specialises the frozen Word IR side the way the stage `dce`
            // did, so it runs only with `synth.seq_constprop` on (the knob of the pass).
            let knobs = SynthKnobs::from_values(&ctx.env.knobs)?;
            let has = knobs.scorr
                || (knobs.seq_constprop
                    && !sc_synth::EquivPortKnobs::from_values(&ctx.env.knobs)?
                        .resets
                        .is_empty());
            if has {
                Some(hold_inputs(&ctx.env.knobs)?)
            } else {
                None
            }
        };
        // The lowering of the stage `lower`: every control stays on its flop on the golden side,
        // which runs no `legalize_dff`.
        let args = (
            golden,
            design,
            (libs, &lib),
            {
                let mut o = LowerOpts::for_golden(
                    datapath,
                    sc_synth::lower::prove::TreeProof::from_knobs(&sat, &check),
                );
                csa_opts(design, &mut o);
                o
            },
            subject,
            (&limits, UNIT_COST, hold.as_ref()),
            &ctx.env.job,
        );
        let progress = LiveProgress(&ctx.env.live);
        let checked = match check_golden_inlined(
            args.0, args.1, args.2, args.3, args.4, args.5, args.6, &progress,
        ) {
            Ok(c) => c,
            Err(diags) => return Err(fail(ctx, diags, "checking the netlist")),
        };
        let (contents, occurrences) = content_counts(design);
        let out = Checking {
            modules: checked.modules,
            registers: checked.registers,
            outputs: checked.outputs,
            unread_registers: checked.unread,
            held_registers: checked.held,
            gated_registers: checked.gated_registers,
            held_test_ports: checked.held_test_ports,
            outputs_proved: checked.outputs.saturating_sub(checked.unproved),
            outputs_unproved: checked.unproved,
            relations_assumed: checked.assumed,
            outputs_different: 0,
            contents,
            occurrences,
        };
        for d in checked.notes {
            ctx.env.emit(d);
        }
        #[allow(clippy::cast_precision_loss, reason = "the counts stay far below 2^52")]
        let counts = [
            ("modules", f64::from(out.modules)),
            ("registers", out.registers as f64),
            ("outputs", out.outputs as f64),
            ("unread_registers", out.unread_registers as f64),
            ("held_registers", out.held_registers as f64),
            ("gated_registers", out.gated_registers as f64),
            ("outputs_proved", out.outputs_proved as f64),
            ("outputs_unproved", out.outputs_unproved as f64),
            ("second_skipped", checked.second_skipped as f64),
            ("relations_assumed", out.relations_assumed as f64),
            ("outputs_different", out.outputs_different as f64),
            ("contents", f64::from(out.contents)),
            ("occurrences", out.occurrences as f64),
            ("trees_proved", checked.trees.proved as f64),
            ("trees_out_of_scope", checked.trees.out_of_scope as f64),
            ("trees_chained", checked.trees.chained as f64),
            ("macc_excluded", checked.trees.macc_excluded as f64),
            ("macc_proved_walk", checked.trees.macc_proved_walk as f64),
            ("booth_proved", checked.trees.booth_proved as f64),
            ("booth_excluded", checked.trees.booth_excluded as f64),
            ("plan_replayed", checked.trees.plan_replayed as f64),
            ("plan_refused", checked.trees.plan_refused as f64),
            ("plan_unproved", checked.trees.plan_unproved as f64),
            ("hints.given", checked.hints.given as f64),
            ("hints.proved_table", checked.hints.proved_table as f64),
            ("hints.proved_sat", checked.hints.proved_sat as f64),
            ("hints.refuted", checked.hints.refuted as f64),
            ("hints.open", checked.hints.open as f64),
        ];
        for (name, v) in counts {
            ctx.env
                .events
                .metric(None, &format!("synth.check.{name}"), v);
        }
        Ok(out)
    }
}
