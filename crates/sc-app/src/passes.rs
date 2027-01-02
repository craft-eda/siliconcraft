//! The checks that tie the pipeline of a command to its contract.
//!
//! Each command crate declares the pipelines of its own commands (`sc_cmd_synth::PIPELINES`,
//! the passes in the order the command runs them); this module lists the crates and checks.
//! `Registry::finish` checks each pipeline against the `CommandMeta` of its command, one code
//! for each case: the knobs, the codes, the phases, the parts written, the option table, the
//! knob of the check and the facts.

use std::collections::BTreeMap;

use craft_api::command::CommandMeta;
use craft_api::diag::{Code, Diagnostic};
use craft_api::fact::{Fact, FactSet, FrameFacts};
use craft_api::knob::KnobDef;
use craft_pass::{CheckKind, HostedPipeline, IrKind, PassMeta, SubjectCodes, walk};

use crate::codes;

/// The pipelines that the command crates declare, in the order of the crates. The registry
/// checks each one against its command.
pub(crate) fn pipelines() -> impl Iterator<Item = &'static HostedPipeline> {
    sc_cmd_synth::PIPELINES.iter()
}

/// A command that runs a pass, with where in the command it runs.
pub(crate) struct Host {
    /// The command id.
    pub command: &'static str,
    /// The stage or phase of the command, or the empty string.
    pub detail: String,
}

impl Host {
    /// The text of the host: the command, and its stage or phase in brackets.
    pub fn text(&self) -> String {
        if self.detail.is_empty() {
            self.command.to_owned()
        } else {
            format!("{} ({})", self.command, self.detail)
        }
    }
}

/// A pass the tool can run, with the commands that run it.
pub(crate) struct PassRow {
    pub meta: &'static PassMeta,
    pub hosts: Vec<Host>,
}

impl PassRow {
    fn add(&mut self, command: &'static str, detail: String) {
        if !self
            .hosts
            .iter()
            .any(|h| h.command == command && h.detail == detail)
        {
            self.hosts.push(Host { command, detail });
        }
    }
}

/// The row of `meta` in `rows`, added when it is not there.
fn row_of(rows: &mut Vec<PassRow>, meta: &'static PassMeta) -> usize {
    rows.iter()
        .position(|r| r.meta.name == meta.name)
        .unwrap_or_else(|| {
            rows.push(PassRow {
                meta,
                hosts: Vec::new(),
            });
            rows.len() - 1
        })
}

/// Every pass the tool can run, once each: the passes of the hosted pipelines (with their
/// stage), then the others that `pass.run` accepts (the typed tables of `sc-synth`,
/// `sc-cmd-synth` and `sc-opt`). `pass.run` is a host of every pass of those tables; `optimize`
/// is a host, with its phase, of the passes in `sc_cmd_timing::phase_passes`.
pub(crate) fn all_passes() -> Vec<PassRow> {
    let mut rows: Vec<PassRow> = Vec::new();
    for p in pipelines() {
        for m in p.passes {
            let at = row_of(&mut rows, m);
            let detail = if p.stage.is_empty() {
                String::new()
            } else {
                format!("stage {}", p.stage)
            };
            rows[at].add(p.command, detail);
        }
    }
    let phases = sc_cmd_timing::phase_passes();
    let tables: [&'static [PassMeta]; 6] = [
        sc_synth::host::WORD_PASSES,
        sc_synth::host::BIT_PASSES,
        sc_synth::host::NETLIST_PASSES,
        sc_synth::host::TECHMAP_PASSES,
        sc_cmd_synth::host::NETLIST_PASSES,
        sc_opt::host::NETLIST_PASSES,
    ];
    for m in tables.iter().flat_map(|t| t.iter()) {
        let at = row_of(&mut rows, m);
        for (phase, _) in phases.iter().filter(|(_, pass)| *pass == m.name) {
            rows[at].add("optimize", format!("phase {phase}"));
        }
        rows[at].add("pass.run", String::new());
    }
    rows
}

/// The contract a pipeline is checked against: that of its stage, or that of its command
/// (`None` when the registry has no such command).
pub(crate) fn contract_of(
    reg: &crate::registry::Registry,
    p: &HostedPipeline,
) -> Option<CommandMeta> {
    match p.meta {
        Some(f) => Some(f()),
        None => reg
            .command(p.command)
            .map(craft_api::command::ErasedCommand::meta),
    }
}

/// The name of a pipeline in messages: the command, and its stage when it has one.
pub(crate) fn label(p: &HostedPipeline) -> String {
    if p.stage.is_empty() {
        p.command.to_owned()
    } else {
        format!("{} stage {}", p.command, p.stage)
    }
}

/// Knobs under a replayed namespace that no command that replays a pass reads: `elaborate` and
/// the stage `lower` read `synth.word.canonicalize_undef`, and the golden side runs no
/// `canonicalize`, so a pass option may set it for one entry.
const REPLAY_FREE: &[&str] = &["synth.word.canonicalize_undef"];

/// The knobs that `synth.check` and the other commands that replay a pass read, by namespace
/// or full name. A pass option cannot set one of them: the two commands must read one value.
const REPLAYED: &[&str] = &[
    "equiv",
    "synth.seq_constprop",
    "synth.scorr",
    "synth.clock_gating.enable",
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

/// Checks the options of the default pipeline: each one sits on an entry, is an option of its
/// pass (`APP0058`, `APP0059`) and its value fits the knob it sets (`API0004`).
pub(crate) fn check_defaults(
    p: &HostedPipeline,
    knobs: &BTreeMap<String, KnobDef>,
) -> Option<Diagnostic> {
    let label = label(p);
    for d in p.defaults {
        let Some(meta) = p.passes.get(d.at) else {
            return err(
                codes::PASS_DEFAULT_AT,
                format!(
                    "default pipeline of {label} gives options to entry {}, but it has {} passes",
                    d.at,
                    p.passes.len()
                ),
            );
        };
        for (name, value) in d.options {
            let Some((_, knob)) = meta.options.iter().find(|(o, _)| o == name) else {
                return err(
                    codes::PASS_DEFAULT_OPTION,
                    format!(
                        "default pipeline of {label}: pass `{}` has no option `{name}`",
                        meta.name
                    ),
                );
            };
            if let Some(def) = knobs.get(*knob)
                && let Err(e) = def.check(&value.knob())
            {
                return Some(e);
            }
        }
    }
    None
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
                .is_some_and(|d| matches!(d.ty, craft_api::knob::KnobType::Bool));
            let declared = pass.knobs.iter().any(|ns| under(ns, gate));
            let replayed = REPLAYED.iter().any(|ns| under(ns, gate));
            let default_on = matches!(
                knobs.get(gate).map(|d| &d.default),
                Some(craft_api::knob::KnobValue::Bool(true))
            );
            if !boolean || !declared || !replayed {
                return err(
                    codes::PASS_GATE,
                    format!(
                        "the enable knob `{gate}` of pass `{name}` of command `{id}` is unknown, not boolean, not declared by the pass or not replayed"
                    ),
                );
            }
            if default_on == pass.gate_off_by_default {
                return err(
                    codes::PASS_GATE_DEFAULT,
                    format!(
                        "the enable knob `{gate}` of pass `{name}` of command `{id}` is {} by default, and the pass says it is {}",
                        if default_on { "on" } else { "off" },
                        if pass.gate_off_by_default {
                            "off"
                        } else {
                            "on"
                        },
                    ),
                );
            }
        }
        if let Some(k) = pass.input_kinds.iter().find(|k| !is_input_kind(pass.ir, k)) {
            return err(
                codes::PASS_INPUT_KIND,
                format!(
                    "pass `{name}` of command `{id}` declares the input kind `{k}`, which is no op kind of its IR"
                ),
            );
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

/// Whether `kind` names an op of the IR `ir`: the text name of a Word IR op, or the type `!array`
/// (an op with an array value). The other IRs have no op kind to name.
fn is_input_kind(ir: IrKind, kind: &str) -> bool {
    ir == IrKind::Word
        && (kind == "!array"
            || craft_word::OpKind::ALL
                .iter()
                .any(|k| k.name().strip_prefix("word.").unwrap_or(k.name()) == kind))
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
    if !pass.repeatable && passes[..i].iter().any(|p| p.name == name) {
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
        if REPLAYED.iter().any(|ns| under(ns, knob)) && !REPLAY_FREE.contains(knob) {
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
    use crate::registry::Registry;
    use craft_cmd_base::BuildId;
    use craft_pass::{CheckKind, IrKind, OutputBy};
    use sc_synth::{ClockGating, Dce, FfExtract, SeqConstprop, WidthReduce, runner_codes};

    fn registry() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn knob_table(reg: &Registry) -> BTreeMap<String, KnobDef> {
        reg.knobs().map(|k| (k.name.clone(), k.clone())).collect()
    }

    /// The contract of a command or of a stage of `synthesize` (a stage is named by the id of the
    /// body it runs).
    fn stage_meta(reg: &Registry, id: &str) -> CommandMeta {
        let stage = match id {
            "synth.clock_gating" => "clock_gating",
            "synth.remove_unread" => "dce",
            "synth.insert_ties" => "ties",
            _ => return reg.command(id).unwrap().meta(),
        };
        let host = pipelines()
            .find(|p| p.command == "synthesize" && p.stage == stage)
            .unwrap();
        (host.meta.unwrap())()
    }

    /// The code of the first problem of `passes` as the command `id` runs them.
    fn check(id: &str, passes: &[PassMeta]) -> Option<String> {
        let reg = registry();
        let meta = stage_meta(&reg, id);
        check_pipeline(id, &meta, passes, &runner_codes(), &knob_table(&reg))
            .map(|d| d.code().as_str().to_owned())
    }

    fn clock_gate(f: impl FnOnce(PassMeta) -> PassMeta) -> Option<String> {
        check("synth.clock_gating", &[f(ClockGating::META)])
    }

    #[test]
    fn every_pipeline_agrees_with_its_command() {
        let reg = registry();
        for p in pipelines() {
            let meta = contract_of(&reg, p).unwrap();
            assert!(
                check_pipeline(
                    &label(p),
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
                ("w", "synth.clock_gating.min_width"),
                ("w", "synth.clock_gating.implication"),
            ]))
            .as_deref(),
            Some("APP0042")
        );
    }

    #[test]
    fn an_option_on_an_unknown_or_undeclared_knob_is_app0043() {
        assert_eq!(
            clock_gate(|m| m.with_options(&[("w", "synth.clock_gating.nope")])).as_deref(),
            Some("APP0043")
        );
        // The knob exists, but no entry of the knobs of the pass covers it.
        let undeclared = ClockGating::META
            .with_knobs(&["sat"])
            .with_options(&[("w", "synth.clock_gating.min_width")])
            .with_check(CheckKind::Exempt { reason: "x" });
        assert_eq!(
            check("synth.clock_gating", &[undeclared]).as_deref(),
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
        let mut meta = stage_meta(&reg, "synth.clock_gating");
        let knob_list: &'static [&'static str] = Box::leak(Box::new(["synth", "sat", "run", name]));
        meta.knobs = knob_list;
        let opts: &'static [(&str, &str)] = Box::leak(Box::new([("x", name)]));
        let pass = ClockGating::META.with_knobs(knob_list).with_options(opts);
        let d = check_pipeline(
            "synth.clock_gating",
            &meta,
            &[pass],
            &runner_codes(),
            &table,
        )
        .unwrap();
        assert_eq!(d.code().as_str(), "APP0044", "{name}");
        // A run knob is refused the same way, whatever its class.
        let run = ClockGating::META
            .with_knobs(&["synth", "sat", "run"])
            .with_options(&[("seed", "run.seed")]);
        let d =
            check_pipeline("synth.clock_gating", &meta, &[run], &runner_codes(), &table).unwrap();
        assert_eq!(d.code().as_str(), "APP0044");
    }

    #[test]
    fn an_option_on_a_replayed_knob_is_app0045() {
        assert_eq!(
            clock_gate(|m| m.with_options(&[("enable", "synth.clock_gating.enable")])).as_deref(),
            Some("APP0045")
        );
    }

    #[test]
    fn facts_that_differ_from_the_contract_are_app0046() {
        assert_eq!(
            clock_gate(|m| m.with_facts(&[Fact::Bit], &[], &[])).as_deref(),
            Some("APP0046")
        );
        let wrong = FfExtract::META.with_facts(&[Fact::Word], &[Fact::Bit], &[]);
        assert_eq!(check("elaborate", &[wrong]).as_deref(), Some("APP0046"));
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
        let first = FfExtract::META.with_facts(&[Fact::Word], &[], &[Fact::Netlist]);
        let second = WidthReduce::META.with_facts(&[Fact::Netlist], &[], &[]);
        assert_eq!(
            check("elaborate", &[first, second]).as_deref(),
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
                check("synth.clock_gating", &[m]).as_deref(),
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
                check("synth.clock_gating", &[m]).as_deref(),
                Some("APP0053"),
                "{bad}"
            );
        }
    }

    #[test]
    fn an_input_kind_that_is_no_op_of_the_ir_of_the_pass_is_app0057() {
        let word = |kinds: &'static [&'static str]| {
            check(
                "elaborate",
                &[WidthReduce::META.with_after(&[]).with_input_kinds(kinds)],
            )
        };
        for bad in [
            &["array_gett"][..],
            &["array_get", "word.undef"],
            &["Undef"],
        ] {
            assert_eq!(word(bad).as_deref(), Some("APP0057"), "{bad:?}");
        }
        // The text names of Word IR ops are accepted.
        assert_ne!(word(&["array_get", "undef"]).as_deref(), Some("APP0057"));
        // A pass on another IR has no op kind to name.
        assert_eq!(
            clock_gate(|m| m.with_input_kinds(&["undef"])).as_deref(),
            Some("APP0057")
        );
    }

    #[test]
    fn an_enable_knob_that_is_unknown_not_boolean_or_undeclared_is_app0054() {
        for gate in [
            "synth.clock_gating.nope",
            "synth.clock_gating.min_width",
            "sat.inproc_conflicts",
        ] {
            assert_eq!(
                clock_gate(|m| m.with_gate(gate)).as_deref(),
                Some("APP0054"),
                "{gate}"
            );
        }
        assert_eq!(
            clock_gate(|m| m.with_gate("synth.clock_gating.enable")).as_deref(),
            None
        );
    }

    #[test]
    fn an_enable_knob_with_the_other_default_than_the_pass_says_is_app0128() {
        // On by default, and the pass says off.
        assert_eq!(
            clock_gate(|m| m
                .with_gate("synth.clock_gating.enable")
                .with_gate_off_by_default())
            .as_deref(),
            Some("APP0128")
        );
        // Off by default (`synth.word.resource_share`), and the pass says on.
        assert_eq!(
            clock_gate(|m| m.with_gate("synth.word.resource_share")).as_deref(),
            Some("APP0128")
        );
        assert_eq!(
            clock_gate(|m| m
                .with_gate("synth.word.resource_share")
                .with_gate_off_by_default())
            .as_deref(),
            None
        );
    }

    #[test]
    fn a_pass_twice_in_a_pipeline_is_app0051() {
        let a = ClockGating::META;
        assert_eq!(
            check("synth.clock_gating", &[a, a]).as_deref(),
            Some("APP0051")
        );
    }

    #[test]
    fn a_pass_before_the_pass_it_consumes_is_app0052() {
        let rm = Dce::META;
        let hold = SeqConstprop::META;
        assert_eq!(
            check("synth.remove_unread", &[rm, hold]).as_deref(),
            Some("APP0052")
        );
    }

    #[test]
    fn a_runner_code_the_command_does_not_list_is_app0039() {
        let reg = registry();
        let meta = stage_meta(&reg, "synth.clock_gating");
        let mut codes = runner_codes();
        codes.mismatch = craft_api::diag::Code::error("SYN0002X");
        let d = check_pipeline(
            "synth.clock_gating",
            &meta,
            &[ClockGating::META],
            &codes,
            &knob_table(&reg),
        )
        .unwrap();
        assert_eq!(d.code().as_str(), "APP0039");
    }

    fn with_defaults(defaults: &'static [craft_pass::PassDefault]) -> HostedPipeline {
        HostedPipeline {
            command: "synthesize",
            stage: "clock_gating",
            meta: None,
            passes: &[ClockGating::META],
            subject: runner_codes,
            defaults,
        }
    }

    #[test]
    fn an_option_of_a_default_entry_must_be_an_option_of_its_pass_and_fit_its_knob() {
        use craft_pass::{DefaultValue, PassDefault};
        let table = knob_table(&registry());
        let ok = with_defaults(&[PassDefault {
            at: 0,
            options: &[("min_width", DefaultValue::Int(4))],
        }]);
        assert!(check_defaults(&ok, &table).is_none());
        assert_eq!(
            ok.default_plan().passes[0].defaults,
            vec![(
                "synth.clock_gating.min_width".to_owned(),
                craft_api::knob::KnobValue::Int(4)
            )]
        );
        let unknown = with_defaults(&[PassDefault {
            at: 0,
            options: &[("nope", DefaultValue::Int(4))],
        }]);
        let d = check_defaults(&unknown, &table).unwrap();
        assert_eq!(d.code().as_str(), "APP0059");
        assert_eq!(
            d.message,
            "default pipeline of synthesize stage clock_gating: pass `clock_gating` has no option `nope`"
        );
        let bad = with_defaults(&[PassDefault {
            at: 0,
            options: &[("min_width", DefaultValue::Str("x"))],
        }]);
        assert_eq!(
            check_defaults(&bad, &table).unwrap().code().as_str(),
            "API0004"
        );
        let off = with_defaults(&[PassDefault {
            at: 3,
            options: &[],
        }]);
        let d = check_defaults(&off, &table).unwrap();
        assert_eq!(d.code().as_str(), "APP0058");
        assert_eq!(
            d.message,
            "default pipeline of synthesize stage clock_gating gives options to entry 3, but it has 1 passes"
        );
    }
}
