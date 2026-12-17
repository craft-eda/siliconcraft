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
    check_golden_inlined, check_golden_shared,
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
    /// netlist would hold. With `hier.mode = flat` it is 1.
    pub occurrences: u64,
}

/// The modules of the netlist below the top and their occurrences.
fn content_counts(design: &sc_db::Design) -> (u32, u64) {
    let counts = sc_db::occurrence::occurrence_counts(&design.hier());
    let contents = counts.values().filter(|&&n| n > 0).count();
    let occurrences = counts.values().fold(0u64, |a, &n| a.saturating_add(n));
    (u32::try_from(contents).unwrap_or(u32::MAX), occurrences)
}

/// The path of occurrence `o` for the message of a `CHK0001`: `<top>` for a top, else the
/// instance path. A name that is no path segment (empty, or with a `/`) gives the names joined
/// as they are, so the message always shows where the content is.
fn first_at<M: Copy>(table: &sc_db::occurrence::Occurrences<M>, o: u32) -> String {
    if table.parents()[o as usize] == sc_db::occurrence::NO_PARENT {
        return "<top>".to_owned();
    }
    if let Ok(p) = table.path(o) {
        return p.as_flat().to_owned();
    }
    let sep = sc_core::hier_name::SEP.to_string();
    table
        .joined(o, &sep)
        .trim_end_matches(sc_core::hier_name::SEP)
        .to_owned()
}

/// Names the content of each `CHK0001`: the module that differs, how many times it occurs and
/// the path of its first occurrence, so a failure in a shared content is found in the design.
fn name_contents(design: &sc_db::Design, diags: Vec<Diagnostic>) -> Vec<Diagnostic> {
    use sc_db::occurrence::{occurrence_counts, occurrences};
    let hier = design.hier();
    let mut table = None;
    let mut counts = None;
    diags
        .into_iter()
        .map(|d| {
            let Some(name) = d
                .payload
                .get("module")
                .and_then(|m| m.as_str())
                .map(str::to_owned)
            else {
                return d;
            };
            if d.code().as_str() != "CHK0001" {
                return d;
            }
            let Some(m) = (0..design.modules.len())
                .filter(|&m| *design.modules.alive.get(m))
                .map(sc_core::id::ModuleId::new)
                .find(|&m| **design.names.get(design.modules.name.get(m.raw()).raw()) == *name)
            else {
                return d;
            };
            let counts = counts.get_or_insert_with(|| occurrence_counts(&hier));
            let table = table.get_or_insert_with(|| occurrences(&hier));
            let n = counts.get(&m).copied().unwrap_or(0);
            let first = table
                .modules()
                .iter()
                .position(|&x| x == m)
                .and_then(|o| u32::try_from(o).ok())
                .map(|o| first_at(table, o))
                .unwrap_or_default();
            let message = format!(
                "{} (content {name}: {n} occurrence{}, first at {first})",
                d.message,
                if n == 1 { "" } else { "s" }
            );
            let mut d = d;
            d.message = message;
            d
        })
        .collect()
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
            &["synth", "run.self_check", "datapath", "check", "sat", "equiv.resets", "equiv.clock", "equiv.reset_steps", "hier"],
            &[],
        )
        .with_description(
            "Checks the mapped netlist against the frozen copy of the Word IR that `elaborate` made. The frozen Word IR is lowered with the rules of the stage `lower`, the netlist is read back as a Bit IR from the Liberty function and sequential data of each cell, and the two are compared on `check.sim_words` words of 64 random patterns and then by SAT within `sat.inproc_conflicts` conflicts a call; an output that this budget leaves undecided is asked again in rounds, with the budget doubled in each round, within `check.escalation_conflicts` conflicts per module. Before SAT, a node of the netlist is matched to a node of the other side by its truth table over points already proved equal (`check.local_match`). Registers, latches and clock gates are cut points, paired by name (`sc_bit::name_key`); a register is compared by its next-state value, and the pins of cells kept as they are and of instances are compared too.\n\n\
            A difference is `CHK0001` naming `synth.check`, with the module, the output and a counterexample. A register that only one side has is `SYN0530`, except a register of the Word IR that the netlist lacks and that nothing reads (the stage `dce` removes those): it is shown unread on the lowered Word IR, left out of the pairing and counted in `unread_registers`. An output that is not decided within these budgets is a `CHK0002` warning and does not fail the command; the warning `SYN0543` gives their number and the command reports the outputs proved, unproved and different. A recorded relation of the register correspondence that these budgets and their escalation leave open is assumed as the pass has it (`SYN1112`, `SYN1122`) and counted in `relations_assumed`: the check is then no proof of it, and `outputs_unproved` stays a count of outputs. The command reports every module that fails, not only the first. A gated clock (a clock gate, or the latch and AND of one) is read as the enable of its flops on both sides (a flop on a complemented gated clock stays on its gate, with a note), so a netlist with gates added after the lowering is compared with the enable of the Word IR; `gated_registers` counts the register bits of the netlist read as enabled this way. A design without a frozen Word IR is `SYN0532`, one without a top module `SYN0518`; a frozen Word IR that fails the verifier is `SYN0006`, and one without a module for the top of the netlist is `SYN0533`. With a scan record, a test port that the record holds at a functional value (the scan enable, the test mode, a held port) and that the frozen Word IR also has, such as an RTL test enable that drives a clock gate, is held at that value on both sides; `SYN1310` and `held_test_ports` list each one.\n\n\
            With `synth.seq_constprop` on and `equiv.resets` set, a register of the frozen Word IR that the netlist lacks and that is reset by a listed port at its active level (for a synchronous reset the top clock `equiv.clock` and a step-0 cone that step 0 overrides) is not `SYN0530` at once: the registers that the stage `dce` replaced by their reset value with `synth.seq_constprop` on are proved to hold it, with the shared prover of that pass (SAT within `sat.inproc_conflicts` conflicts a query, Houdini rounds; an item not decided is dropped with `SYN0913`, a refuted one is `SYN0912`), replaced by the constant on the Word IR side, the constants propagated across the modules with the checked propagation, and then the comparison runs as before. The note `SYN0536` gives, per module, the register bits proved and the rounds. A register that is not proved stays `SYN0530`; a register without a reset is never claimed; a netlist that differs is `CHK0001` as before.\n\n\
            With `hier.mode = flat` the lowered Word IR is inlined by the function of the stage `lower` (after the constant propagation and its check) and compared with the one module of the netlist; the registers pair by their flat names, and what the inline refuses is `SYN1002` to `SYN1009`.\n\n\
            With `hier.mode = shared` and the record that the stage `lower` copied (`SYN1118` when the record is of the other mode), the lowered Word IR gets the same partial copy and each module of the netlist is compared with the module of that copy, the instances of the boundaries being cut points; each golden module that the stage `lower` merged into a survivor is compared on its own with the netlist module of the survivor (paired through the instance of the same name in the netlist module of its parent; `CHK0001` names both modules when they differ, and a member that no instance pairs is `CHK0101`), so `modules` counts one compare per member. The output counts the `contents` (the distinct modules of the netlist: the top and the modules below it) and their `occurrences`, and a `CHK0001` names the content, its occurrences and the path of the first.\n\n\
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
            "CHK0101", "CHK0102", "CHK0103", "CHK0104", "SYN1002", "SYN1003", "SYN1004", "SYN1005",
            "SYN1006", "SYN1007", "SYN1008", "SYN1009", "SYN1011", "SYN1013", "SYN1117", "SYN1118", "SYN1119", "SYN1307",
            "SYN1308", "SYN1309", "SYN1715", "SYN1716", "SYN1717", "SYN1718", "SYN1719", "SYN1720", "SYN1721", "SYN1722", "SYN1723", "WRD0140", "SYN0132", "SYN0133",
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
        let flat = sc_synth::HierKnobs::from_values(&ctx.env.knobs)?.mode == "flat";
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
        // `hier.mode` has two values: `flat` and `shared`.
        let result = if flat {
            check_golden_inlined(
                args.0, args.1, args.2, args.3, args.4, args.5, args.6, &progress,
            )
        } else {
            check_golden_shared(
                args.0, args.1, args.2, args.3, args.4, args.5, args.6, &progress,
            )
        };
        let checked = match result {
            Ok(c) => c,
            Err(diags) => {
                let diags = if flat {
                    diags
                } else {
                    name_contents(design, diags)
                };
                return Err(fail(ctx, diags, "checking the netlist"));
            }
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

#[cfg(test)]
mod tests {
    use sc_db::occurrence::{HierSource, occurrences};

    use super::first_at;

    /// A tree of modules `0 -> 1 -> 2`, with the instance names given.
    struct Chain(&'static str, &'static str);

    impl HierSource for Chain {
        type Module = u32;

        fn tops(&self) -> Vec<u32> {
            vec![0]
        }

        fn instances(&self, m: u32) -> Vec<(&str, Option<u32>)> {
            match m {
                0 => vec![(self.0, Some(1))],
                1 => vec![(self.1, Some(2))],
                _ => Vec::new(),
            }
        }
    }

    #[test]
    fn the_first_occurrence_is_its_instance_path_or_top() {
        let t = occurrences(&Chain("u", "v"));
        assert_eq!(first_at(&t, 0), "<top>");
        assert_eq!(first_at(&t, 2), "u/v");
    }

    #[test]
    fn a_name_that_is_no_segment_still_gives_the_joined_text() {
        // `a/b` is no segment, so there is no path; the message keeps the names as they are.
        let t = occurrences(&Chain("a/b", "c"));
        assert_eq!(first_at(&t, 2), "a/b/c");
        let t = occurrences(&Chain("", "c"));
        assert_eq!(first_at(&t, 2), "/c");
    }
}
