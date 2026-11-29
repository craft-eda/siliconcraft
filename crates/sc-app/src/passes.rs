//! The default pipelines of the commands that run passes, and the checks that tie them to the
//! contract of their command.
//!
//! A command that runs passes through `sc_pass::run_pass` lists them here in the order it runs
//! them. `Registry::finish` checks each pipeline against the `CommandMeta` of its command, one
//! code for each case: the knobs, the codes, the phases, the parts written, the option table,
//! the knob of the check and the facts.

use std::collections::BTreeMap;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::{Code, Diagnostic};
use sc_api::fact::{Fact, FactSet, FrameFacts};
use sc_api::knob::KnobDef;
use sc_kernel::Ctx;
use sc_pass::{CheckKind, IrKind, PassMeta, Pipeline as PipelineText, SubjectCodes, walk};
use sc_synth::{
    Canonicalise, ClockGatePass, HoldConstants, Narrow, RegisterCorrespondence, RemoveUnread,
    ShareExclusive, TakeControls, ValueNumbering, runner_codes,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::codes;

/// Adds the generic pass commands, `pass.word` and `pass.bit`. Each reads an IR text, runs the
/// pipeline of its `pipeline` param through `sc_synth::host` and prints the canonical text.
pub(crate) fn add_pass_commands(reg: &mut dyn sc_api::command::Registry<Ctx>) {
    reg.add(Box::new(PassWordCmd));
    reg.add(Box::new(PassBitCmd));
}

/// The parameters of `pass.word` and `pass.bit`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PassParams {
    /// The file with the IR text.
    pub path: String,
    /// The pipeline, written as in the `pipeline` key of a flow step, such as `word(narrow)`.
    pub pipeline: String,
    /// Where to write the canonical text of the result. Without it the text is in the output.
    pub out: Option<String>,
}

/// The output of `pass.word` and `pass.bit`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PassRan {
    /// The pipeline as it ran, in its canonical form.
    pub pipeline: String,
    /// The canonical text of the result; empty when `out` is given.
    pub text: String,
}

fn read_input(path: &str) -> Result<String, Diagnostic> {
    std::fs::read_to_string(path).map_err(|e| {
        Diagnostic::new(
            codes::PASS_READ,
            format!("cannot read the IR text `{path}`: {e}"),
        )
    })
}

fn finish(p: &PassParams, text: String) -> Result<PassRan, Diagnostic> {
    let pipeline =
        PipelineText::parse(&p.pipeline).map_or_else(|_| p.pipeline.clone(), |t| t.canonical());
    if let Some(out) = &p.out {
        std::fs::write(out, &text).map_err(|e| {
            Diagnostic::new(
                codes::PASS_WRITE,
                format!("cannot write the result to `{out}`: {e}"),
            )
        })?;
        return Ok(PassRan {
            pipeline,
            text: String::new(),
        });
    }
    Ok(PassRan { pipeline, text })
}

/// The first diagnostic of a failed read.
fn first_of(ds: Vec<Diagnostic>) -> Diagnostic {
    ds.into_iter().next().unwrap_or_else(|| {
        Diagnostic::new(
            codes::SILENT_FAILURE,
            "the IR text failed to read without a diagnostic".to_owned(),
        )
    })
}

struct PassWordCmd;

impl Command<Ctx> for PassWordCmd {
    type Params = PassParams;
    type Output = PassRan;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "pass.word",
            "Run a pipeline of Word IR passes on a text and print the result",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["path"],
        )
        .with_description(
            "Reads the canonical text of a Word IR (`formats/word-text`), runs the passes of `pipeline` on it one after the other and prints the canonical text of the result. Each pass runs as in a flow: its input and result are verified and its self-check runs.\n\n\
            The pipeline is written as in the `pipeline` key of a flow step: `word(canonicalise, narrow)`. The passes are `canonicalise`, `narrow` and `value_numbering`. `canonicalise` takes a boolean option for each compare rule (`arms`, `decoders`, `min_max`, `sub_compare`, `add_eq`, `add_eq_shared`, `add_ult`), `narrow` takes `facts`. A nest is refused.\n\n\
            It does not use the design of the session. The pass tests use it on the files under `tests/passes/`; see the contributing page \"Writing pass tests\".",
        )
        .with_examples(const { &[Example::command(
            "Narrow the sum of a text",
            "pass word --path crates/sc-app/help/data/narrow.sw --pipeline 'word(narrow)'",
        )] })
        .with_see_also(&["pass.bit"])
        .with_diagnostics(&[
            "APP0803", "APP0804", "SYN1501", "SYN1502", "SYN1503", "SYN1504", "SYN1505",
            "SYN0001", "SYN0002", "SYN0006", "WRD0201",
        ])
        .with_outputs(&["out"])
        .with_plain_strings(&["pipeline"])
    }

    fn run(&self, _: &mut Ctx, p: PassParams) -> Result<PassRan, Diagnostic> {
        let text = read_input(&p.path)?;
        let mut word = sc_synth::host::WordText::read(&text, &p.path).map_err(first_of)?;
        sc_synth::host::run_word(&mut word, &p.pipeline, None)?;
        finish(&p, word.print())
    }
}

struct PassBitCmd;

impl Command<Ctx> for PassBitCmd {
    type Params = PassParams;
    type Output = PassRan;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "pass.bit",
            "Run a pipeline of Bit IR passes on a text and print the result",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &["path"],
        )
        .with_description(
            "Reads the text of a Bit IR (`design/frontend-and-synthesis/bit-ir`), runs the passes of `pipeline` on it and prints the canonical text of the result. Each pass runs as in a flow, with its self-check.\n\n\
            The pipeline is written as in the `pipeline` key of a flow step: `bit(remove_unread)`. The pass is `remove_unread`; it takes no option. The tops are the modules that nothing instantiates, and no module is kept. A nest is refused.\n\n\
            It does not use the design of the session. The pass tests use it on the files under `tests/passes/`; see the contributing page \"Writing pass tests\".",
        )
        .with_examples(const { &[Example::command(
            "Remove the register that nothing reads",
            "pass bit --path crates/sc-app/help/data/unread.sb --pipeline 'bit(remove_unread)'",
        )] })
        .with_see_also(&["pass.word"])
        .with_diagnostics(&[
            "APP0803", "APP0804", "SYN1501", "SYN1502", "SYN1503", "SYN1504", "SYN1505",
            "SYN0001", "SYN0006", "BIT0601",
        ])
        .with_outputs(&["out"])
        .with_plain_strings(&["pipeline"])
    }

    fn run(&self, _: &mut Ctx, p: PassParams) -> Result<PassRan, Diagnostic> {
        let text = read_input(&p.path)?;
        let mut bit = sc_synth::host::BitText::read(&text, &p.path).map_err(first_of)?;
        sc_synth::host::run_bit(&mut bit, &p.pipeline, None)?;
        finish(&p, bit.print())
    }
}

/// The passes of one command, in the order the command runs them.
pub(crate) struct Pipeline {
    /// The command id.
    pub command: &'static str,
    /// The passes.
    pub passes: &'static [PassMeta],
    /// The codes the runner raises for the subjects of the passes.
    pub subject: fn() -> SubjectCodes,
}

/// The default pipeline of every command that runs passes.
pub(crate) static PIPELINES: &[Pipeline] = &[
    Pipeline {
        command: "synth.elaborate",
        passes: &[
            TakeControls::META,
            Narrow::META,
            ValueNumbering::META,
            Canonicalise::META,
            ShareExclusive::META,
        ],
        subject: runner_codes,
    },
    Pipeline {
        command: "synth.remove_unread",
        passes: &[
            HoldConstants::META,
            RegisterCorrespondence::META,
            RemoveUnread::META,
        ],
        subject: runner_codes,
    },
    Pipeline {
        command: "synth.clock_gate",
        passes: &[ClockGatePass::META],
        subject: runner_codes,
    },
];

/// The knobs that `synth.check` and the other commands that replay a pass read, by namespace
/// or full name. A pass option cannot set one of them: the two commands must read one value.
const REPLAYED: &[&str] = &[
    "equiv",
    "hier",
    "synth.hold_constants",
    "synth.seq_sweep",
    "synth.clock_gate.enable",
    "synth.word",
];

/// True when `name` is `ns` or below it.
fn under(ns: &str, name: &str) -> bool {
    name == ns
        || name
            .strip_prefix(ns)
            .is_some_and(|rest| rest.starts_with('.'))
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "every check returns the first problem as an Option"
)]
fn err(code: Code, message: String) -> Option<Diagnostic> {
    Some(Diagnostic::new(code, message))
}

/// Checks one pipeline against the meta of its command and the knob registry. The first
/// problem found.
#[allow(
    clippy::too_many_lines,
    reason = "one check for each case, in the order of the codes"
)]
pub(crate) fn check_pipeline(
    id: &str,
    meta: &CommandMeta,
    passes: &[PassMeta],
    subject: &SubjectCodes,
    knobs: &BTreeMap<String, KnobDef>,
) -> Option<Diagnostic> {
    for (i, pass) in passes.iter().enumerate() {
        let name = pass.name;
        if let Some(d) = check_id(id, i, passes) {
            return Some(d);
        }
        if let CheckKind::Exempt { reason } = pass.check {
            if reason.trim().is_empty() {
                return err(
                    codes::PASS_EXEMPT,
                    format!("pass `{name}` of command `{id}` has no check and gives no reason"),
                );
            }
        } else {
            for c in [
                &subject.bad_input,
                &subject.bad_result,
                &subject.mismatch,
                &subject.unchecked,
            ] {
                if !meta.diagnostics.iter().any(|d| *d == c.as_str()) {
                    return err(
                        codes::PASS_CODE,
                        format!(
                            "pass `{name}` of command `{id}` runs through the runner, which raises `{}`, and the command does not list it",
                            c.as_str()
                        ),
                    );
                }
            }
        }
        for k in pass.knobs {
            if !meta.knobs.iter().any(|ns| under(ns, k)) {
                return err(
                    codes::PASS_KNOB,
                    format!(
                        "pass `{name}` of command `{id}` reads knob `{k}`, which no knob namespace of the command covers"
                    ),
                );
            }
        }
        for c in pass.codes {
            if !meta.diagnostics.contains(c) {
                return err(
                    codes::PASS_CODE,
                    format!(
                        "pass `{name}` of command `{id}` raises `{c}`, which the command does not list"
                    ),
                );
            }
        }
        for ph in pass.phases {
            if !meta.phases.contains(ph) && !meta.optional_phases.contains(ph) {
                return err(
                    codes::PASS_PHASE,
                    format!(
                        "pass `{name}` of command `{id}` opens phase `{ph}`, which the command does not list"
                    ),
                );
            }
        }
        for part in pass.writes {
            let covered = [meta.requires, meta.provides, meta.invalidates]
                .iter()
                .any(|l| l.contains(part));
            if !covered {
                return err(
                    codes::PASS_WRITES,
                    format!(
                        "pass `{name}` of command `{id}` writes `{}`, which the contract of the command does not cover",
                        part.name()
                    ),
                );
            }
        }
        if let Some(d) = check_options(id, pass, knobs) {
            return Some(d);
        }
        if let Some(gate) = pass.gate {
            let boolean = knobs
                .get(gate)
                .is_some_and(|d| matches!(d.ty, sc_api::knob::KnobType::Bool));
            let declared = pass.knobs.iter().any(|ns| under(ns, gate));
            let replayed = REPLAYED.iter().any(|ns| under(ns, gate));
            if !boolean || !declared || !replayed {
                return err(
                    codes::PASS_GATE,
                    format!(
                        "the enable knob `{gate}` of pass `{name}` of command `{id}` is unknown, not boolean, not declared by the pass or not replayed"
                    ),
                );
            }
        }
        if let Some(k) = pass.check_knob() {
            let declared = pass.knobs.iter().any(|ns| under(ns, k));
            if !declared || !knobs.contains_key(k) {
                return err(
                    codes::PASS_CHECK_KNOB,
                    format!(
                        "the check of pass `{name}` of command `{id}` reads knob `{k}`, which is unknown or not declared by the pass"
                    ),
                );
            }
        }
    }
    check_facts(id, meta, passes)
}

/// The id of the pass at `i`: its form, that no earlier pass has it, and that each pass it
/// comes `after` is earlier.
fn check_id(id: &str, i: usize, passes: &[PassMeta]) -> Option<Diagnostic> {
    let pass = &passes[i];
    let name = pass.name;
    let mut chars = name.chars();
    let form = chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
    if !form {
        return err(
            codes::PASS_ID,
            format!("pass id `{name}` of command `{id}` is not a lower case name"),
        );
    }
    if [IrKind::Word, IrKind::Bit, IrKind::Netlist, IrKind::Placed]
        .iter()
        .any(|ir| ir.anchor() == name || ir.unit_kinds().contains(&name))
    {
        return err(
            codes::PASS_ID_RESERVED,
            format!(
                "pass id `{name}` of command `{id}` is the name of an anchor or of a unit kind"
            ),
        );
    }
    if passes[..i].iter().any(|p| p.name == name) {
        return err(
            codes::PASS_ID_TWICE,
            format!("command `{id}` runs pass `{name}` twice"),
        );
    }
    for a in pass.after {
        if !passes[..i].iter().any(|p| p.name == *a) {
            return err(
                codes::PASS_AFTER,
                format!(
                    "pass `{name}` of command `{id}` comes after `{a}`, which does not run before it"
                ),
            );
        }
    }
    None
}

/// The option table of one pass: unique names, known and declared semantic knobs that no other
/// command replays.
fn check_options(
    id: &str,
    pass: &PassMeta,
    knobs: &BTreeMap<String, KnobDef>,
) -> Option<Diagnostic> {
    let name = pass.name;
    for (i, (opt, knob)) in pass.options.iter().enumerate() {
        if pass.options[..i].iter().any(|(o, _)| o == opt) {
            return err(
                codes::PASS_OPTION_TWICE,
                format!("pass `{name}` of command `{id}` names option `{opt}` twice"),
            );
        }
        let declared = pass.knobs.iter().any(|ns| under(ns, knob));
        let Some(def) = knobs.get(*knob).filter(|_| declared) else {
            return err(
                codes::PASS_OPTION_KNOB,
                format!(
                    "option `{opt}` of pass `{name}` of command `{id}` sets knob `{knob}`, which is unknown or not declared by the pass"
                ),
            );
        };
        if !def.class.is_semantic() || under("run", knob) || under("diag", knob) {
            return err(
                codes::PASS_OPTION_CLASS,
                format!(
                    "option `{opt}` of pass `{name}` of command `{id}` sets knob `{knob}`, which is not a semantic knob"
                ),
            );
        }
        if REPLAYED.iter().any(|ns| under(ns, knob)) {
            return err(
                codes::PASS_OPTION_REPLAYED,
                format!(
                    "option `{opt}` of pass `{name}` of command `{id}` sets knob `{knob}`, which another command replays"
                ),
            );
        }
    }
    None
}

/// The facts of the prologue, the passes and the epilogue add up to those of the command.
fn check_facts(id: &str, meta: &CommandMeta, passes: &[PassMeta]) -> Option<Diagnostic> {
    let mut parts: Vec<FrameFacts> = vec![meta.prologue];
    parts.extend(passes.iter().map(|p| p.facts));
    parts.push(meta.epilogue);
    let got = walk(&parts);
    if let Some(f) = got.unsatisfiable.iter().next() {
        return err(
            codes::PASS_FACT_ORDER,
            format!(
                "command `{id}` requires `{}` after an earlier part broke it",
                f.name()
            ),
        );
    }
    let want = [
        ("requires", got.requires, meta.requires),
        ("provides", got.provides, meta.provides),
        ("invalidates", got.invalidates, meta.invalidates),
    ];
    for (list, derived, declared) in want {
        let declared: FactSet = declared.iter().copied().collect();
        if derived != declared {
            let names = |s: FactSet| s.iter().map(Fact::name).collect::<Vec<_>>().join(", ");
            return err(
                codes::PASS_FACTS,
                format!(
                    "command `{id}` declares `{list}` [{}], and its prologue, passes and epilogue give [{}]",
                    names(declared),
                    names(derived)
                ),
            );
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buildid::BuildId;
    use crate::registry::Registry;
    use sc_pass::{CheckKind, IrKind, OutputBy};

    fn registry() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn knob_table(reg: &Registry) -> BTreeMap<String, KnobDef> {
        reg.knobs().map(|k| (k.name.clone(), k.clone())).collect()
    }

    /// The code of the first problem of `passes` as the command `id` runs them.
    fn check(id: &str, passes: &[PassMeta]) -> Option<String> {
        let reg = registry();
        let meta = reg.command(id).unwrap().meta();
        check_pipeline(id, &meta, passes, &runner_codes(), &knob_table(&reg))
            .map(|d| d.code().as_str().to_owned())
    }

    fn clock_gate(f: impl FnOnce(PassMeta) -> PassMeta) -> Option<String> {
        check("synth.clock_gate", &[f(ClockGatePass::META)])
    }

    #[test]
    fn every_pipeline_agrees_with_its_command() {
        let reg = registry();
        for p in PIPELINES {
            let meta = reg.command(p.command).unwrap().meta();
            assert!(
                check_pipeline(
                    p.command,
                    &meta,
                    p.passes,
                    &(p.subject)(),
                    &knob_table(&reg)
                )
                .is_none(),
                "{}",
                p.command
            );
        }
    }

    #[test]
    fn a_pass_knob_outside_the_namespaces_of_the_command_is_app0038() {
        assert_eq!(
            clock_gate(|m| m.with_knobs(&["synth", "map"])).as_deref(),
            Some("APP0038")
        );
    }

    #[test]
    fn a_pass_code_the_command_does_not_list_is_app0039() {
        assert_eq!(
            clock_gate(|m| m.with_codes(&["SYN1201", "SYN0301"])).as_deref(),
            Some("APP0039")
        );
    }

    #[test]
    fn a_pass_phase_the_command_does_not_list_is_app0040() {
        assert_eq!(
            clock_gate(|m| m.with_phases(&["keys", "nope"])).as_deref(),
            Some("APP0040")
        );
    }

    #[test]
    fn a_part_the_contract_does_not_cover_is_app0041() {
        assert_eq!(
            clock_gate(|m| m.with_parts(&[], &[Fact::Bit, Fact::Placed])).as_deref(),
            Some("APP0041")
        );
    }

    #[test]
    fn an_option_twice_is_app0042() {
        assert_eq!(
            clock_gate(|m| m.with_options(&[
                ("w", "synth.clock_gate.min_width"),
                ("w", "synth.clock_gate.implication"),
            ]))
            .as_deref(),
            Some("APP0042")
        );
    }

    #[test]
    fn an_option_on_an_unknown_or_undeclared_knob_is_app0043() {
        assert_eq!(
            clock_gate(|m| m.with_options(&[("w", "synth.clock_gate.nope")])).as_deref(),
            Some("APP0043")
        );
        // The knob exists, but no entry of the knobs of the pass covers it.
        let undeclared = ClockGatePass::META
            .with_knobs(&["sat"])
            .with_options(&[("w", "synth.clock_gate.min_width")])
            .with_check(CheckKind::Exempt { reason: "x" });
        assert_eq!(
            check("synth.clock_gate", &[undeclared]).as_deref(),
            Some("APP0043")
        );
    }

    #[test]
    fn an_option_on_a_knob_that_is_not_semantic_is_app0044() {
        let reg = registry();
        let table = knob_table(&reg);
        let name: &'static str = table
            .values()
            .find(|k| !k.class.is_semantic() && !under("run", &k.name) && !under("diag", &k.name))
            .map(|k| &*Box::leak(k.name.clone().into_boxed_str()))
            .unwrap();
        let mut meta = reg.command("synth.clock_gate").unwrap().meta();
        let knob_list: &'static [&'static str] = Box::leak(Box::new(["synth", "sat", "run", name]));
        meta.knobs = knob_list;
        let opts: &'static [(&str, &str)] = Box::leak(Box::new([("x", name)]));
        let pass = ClockGatePass::META.with_knobs(knob_list).with_options(opts);
        let d =
            check_pipeline("synth.clock_gate", &meta, &[pass], &runner_codes(), &table).unwrap();
        assert_eq!(d.code().as_str(), "APP0044", "{name}");
        // A run knob is refused the same way, whatever its class.
        let run = ClockGatePass::META
            .with_knobs(&["synth", "sat", "run"])
            .with_options(&[("seed", "run.seed")]);
        let d = check_pipeline("synth.clock_gate", &meta, &[run], &runner_codes(), &table).unwrap();
        assert_eq!(d.code().as_str(), "APP0044");
    }

    #[test]
    fn an_option_on_a_replayed_knob_is_app0045() {
        assert_eq!(
            clock_gate(|m| m.with_options(&[("enable", "synth.clock_gate.enable")])).as_deref(),
            Some("APP0045")
        );
    }

    #[test]
    fn facts_that_differ_from_the_contract_are_app0046() {
        assert_eq!(
            clock_gate(|m| m.with_facts(&[Fact::Bit], &[], &[])).as_deref(),
            Some("APP0046")
        );
        let wrong = TakeControls::META.with_facts(&[Fact::Word], &[Fact::Bit], &[]);
        assert_eq!(
            check("synth.elaborate", &[wrong]).as_deref(),
            Some("APP0046")
        );
    }

    #[test]
    fn a_check_knob_the_pass_does_not_declare_is_app0047() {
        assert_eq!(
            clock_gate(|m| m.with_check(CheckKind::Output {
                by: OutputBy::Prove {
                    conflicts: "check.nope"
                }
            }))
            .as_deref(),
            Some("APP0047")
        );
        assert_eq!(
            clock_gate(|m| m.with_check(CheckKind::Output {
                by: OutputBy::Prove {
                    conflicts: "check.sim_words"
                }
            }))
            .as_deref(),
            Some("APP0047"),
            "a known knob that the pass does not declare"
        );
    }

    #[test]
    fn a_fact_required_after_it_was_broken_is_app0048() {
        let first = TakeControls::META.with_facts(&[Fact::Word], &[], &[Fact::Netlist]);
        let second = Narrow::META.with_facts(&[Fact::Netlist], &[], &[]);
        assert_eq!(
            check("synth.elaborate", &[first, second]).as_deref(),
            Some("APP0048")
        );
    }

    #[test]
    fn a_pass_without_a_check_and_without_a_reason_is_app0049() {
        assert_eq!(
            clock_gate(|m| m.with_check(CheckKind::Exempt { reason: " " })).as_deref(),
            Some("APP0049")
        );
        // A reason makes it pass the check.
        assert_eq!(
            clock_gate(|m| m.with_check(CheckKind::Exempt {
                reason: "it only renames"
            }))
            .as_deref(),
            None
        );
    }

    #[test]
    fn a_pass_id_that_is_not_a_lower_case_name_is_app0050() {
        for bad in ["", "Clock", "1gate", "clock-gate"] {
            let m =
                PassMeta::new(bad, "x", IrKind::Bit).with_check(CheckKind::Exempt { reason: "x" });
            assert_eq!(
                check("synth.clock_gate", &[m]).as_deref(),
                Some("APP0050"),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_pass_id_that_is_an_anchor_or_a_unit_kind_is_app0053() {
        for bad in [
            "bit", "word", "netlist", "placed", "scopes", "cones", "windows", "nets",
        ] {
            let m =
                PassMeta::new(bad, "x", IrKind::Bit).with_check(CheckKind::Exempt { reason: "x" });
            assert_eq!(
                check("synth.clock_gate", &[m]).as_deref(),
                Some("APP0053"),
                "{bad}"
            );
        }
    }

    #[test]
    fn an_enable_knob_that_is_unknown_not_boolean_or_undeclared_is_app0054() {
        for gate in [
            "synth.clock_gate.nope",
            "synth.clock_gate.min_width",
            "sat.inproc_conflicts",
        ] {
            assert_eq!(
                clock_gate(|m| m.with_gate(gate)).as_deref(),
                Some("APP0054"),
                "{gate}"
            );
        }
        assert_eq!(
            clock_gate(|m| m.with_gate("synth.clock_gate.enable")).as_deref(),
            None
        );
    }

    #[test]
    fn a_pass_twice_in_a_pipeline_is_app0051() {
        let a = ClockGatePass::META;
        assert_eq!(
            check("synth.clock_gate", &[a, a]).as_deref(),
            Some("APP0051")
        );
    }

    #[test]
    fn a_pass_before_the_pass_it_consumes_is_app0052() {
        let rm = RemoveUnread::META;
        let hold = HoldConstants::META;
        assert_eq!(
            check("synth.remove_unread", &[rm, hold]).as_deref(),
            Some("APP0052")
        );
    }

    #[test]
    fn a_runner_code_the_command_does_not_list_is_app0039() {
        let reg = registry();
        let meta = reg.command("synth.clock_gate").unwrap().meta();
        let mut codes = runner_codes();
        codes.mismatch = sc_api::diag::Code::error("SYN0002X");
        let d = check_pipeline(
            "synth.clock_gate",
            &meta,
            &[ClockGatePass::META],
            &codes,
            &knob_table(&reg),
        )
        .unwrap();
        assert_eq!(d.code().as_str(), "APP0039");
    }
}
