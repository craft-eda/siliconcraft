//! The static description of a pass.

use craft_api::fact::{Fact, FrameFacts};

/// A part of the design that a pass reads or writes: the fact that names it.
pub type Part = Fact;

/// The IR a pass works on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrKind {
    /// The Word IR.
    Word,
    /// The Bit IR.
    Bit,
    /// The netlist in the database.
    Netlist,
    /// The placed design.
    Placed,
}

/// How an output check of an optimiser decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputBy {
    /// By simulation on patterns; `patterns` is the knob that gives their count.
    Simulate {
        /// The full name of the knob.
        patterns: &'static str,
    },
    /// By a proof within a conflict budget; `conflicts` is the knob that gives it.
    Prove {
        /// The full name of the knob.
        conflicts: &'static str,
    },
}

/// What a pass that applies claims does with a claim it cannot decide, before it applies
/// anything. The runner never keeps an unproved applied claim either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InPassRule {
    /// The claim, and what rests on it, is dropped.
    DropUndecided,
    /// The pass fails.
    FailUndecided,
}

/// What the runner expects of the check of the result of a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckKind {
    /// Output check of an optimiser: a difference proved, or found by simulation and confirmed
    /// by replay, rejects the result and fails the step; an output that is open within the
    /// budget is a warning and a count.
    Output {
        /// How the check decides.
        by: OutputBy,
    },
    /// Claim proof of a pass that applies facts (hold constants, register relations): the
    /// check proves the applied set again and fails the step on any open or refuted claim.
    Claims {
        /// What the pass does with an undecided claim before it applies anything.
        in_pass: InPassRule,
        /// The knob that gives the conflict budget of the proofs.
        conflicts: &'static str,
    },
    /// Structural check of a pass that rewrites the shape of its subject and no function: the
    /// check compares the structure of the result with the input by rule, with no pattern
    /// count and no budget. A difference rejects the result and fails the step.
    Structural,
    /// No check; the reason is shown in help.
    Exempt {
        /// Why the pass needs none.
        reason: &'static str,
    },
}

/// Whether a pass works on the whole subject or proposes plans per unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Units {
    /// The pass runs once on the whole subject.
    Whole,
    /// The pass proposes a plan for each unit of the subject.
    PerUnit,
}

/// The static description of a pass. Built with [`PassMeta::new`] and the `with_*` methods, so
/// a new field cannot be skipped by a struct literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PassMeta {
    /// The pass id: lower case letters, digits and underscores, starting with a letter. It is
    /// the name in the metrics `<prefix>.<name>.*` and in messages.
    pub name: &'static str,
    /// The one-line summary shown in help.
    pub summary: &'static str,
    /// The IR the pass edits, or the IR it starts from when it changes the IR.
    pub ir: IrKind,
    /// The IR the pass hands over, for a pass that changes the IR (`lower`, `techmap`); `None`
    /// for a pass that edits its IR. A pipeline continues on this IR, so such a pass is the
    /// last of its segment.
    pub produces: Option<IrKind>,
    /// The parts the pass reads.
    pub reads: &'static [Part],
    /// The parts the pass writes. The contract of the command that runs it covers each one.
    pub writes: &'static [Part],
    /// The knobs the pass reads, as full names or namespaces. Each must match a knob namespace
    /// of the command.
    pub knobs: &'static [&'static str],
    /// The options of the pass in a pipeline: the option name and the full name of the knob it
    /// sets. Semantic knobs only, each one in `knobs`.
    pub options: &'static [(&'static str, &'static str)],
    /// The diagnostic codes the pass raises, besides the codes of its subject. Each must be in
    /// the diagnostics of the command.
    pub codes: &'static [&'static str],
    /// The metrics the pass records, as names below `<prefix>.<name>.`, besides the size
    /// metrics of its subject.
    pub metrics: &'static [&'static str],
    /// The phases the pass opens. Each must be a phase or optional phase of the command.
    pub phases: &'static [&'static str],
    /// The facts the pass needs, provides and breaks.
    pub facts: FrameFacts,
    /// The passes whose results this one consumes, in the same pipeline.
    pub after: &'static [&'static str],
    /// The boolean knob that switches the pass on, if the command has one: the pass runs when
    /// the knob is on. A pipeline names the pass if and only if the knob is on for the step.
    pub gate: Option<&'static str>,
    /// Whether the knob `gate` is off by default: the default pipeline leaves the pass out then.
    /// `Registry::finish` checks it against the default of the knob.
    pub gate_off_by_default: bool,
    /// The check of the result.
    pub check: CheckKind,
    /// Whether the pass works on the whole subject or per unit.
    pub units: Units,
    /// The pass charges the work it does to the job itself (`logic_opt` charges each window,
    /// because the charge decides which window runs out of budget). The runner then does not
    /// charge the work of the subject for it: the job is charged once.
    pub charges_own_work: bool,
    /// The kinds of op (their names in the IR) that the pass needs in its subject. Empty: the
    /// pass always runs. Otherwise the runner skips the pass, with no run, no metric and no
    /// event, when the subject holds none of them ([`crate::Subject::holds_kinds`]).
    pub input_kinds: &'static [&'static str],
    /// A pipeline may name the pass more than once, each occurrence with its own options. Its
    /// metric keys and phases carry the occurrence (`<pass>` for the first, `<pass>.<k>` for the
    /// k-th). Any other pass named twice is `APP0118`.
    pub repeatable: bool,
}

impl PassMeta {
    /// A pass with no knob, code, metric, phase or fact, working on the whole subject.
    /// Its check is [`CheckKind::Exempt`] with no reason; every pass sets its own
    /// with [`PassMeta::with_check`].
    #[must_use]
    pub const fn new(name: &'static str, summary: &'static str, ir: IrKind) -> PassMeta {
        PassMeta {
            name,
            summary,
            ir,
            produces: None,
            reads: &[],
            writes: &[],
            knobs: &[],
            options: &[],
            codes: &[],
            metrics: &[],
            phases: &[],
            facts: FrameFacts::NONE,
            after: &[],
            gate: None,
            gate_off_by_default: false,
            check: CheckKind::Exempt { reason: "" },
            units: Units::Whole,
            charges_own_work: false,
            input_kinds: &[],
            repeatable: false,
        }
    }

    /// Marks the pass as one that changes the IR: its result is a subject of `ir`.
    #[must_use]
    pub const fn with_produces(mut self, ir: IrKind) -> Self {
        self.produces = Some(ir);
        self
    }

    /// The IR a pipeline is on after this pass: the IR it hands over, or its own.
    #[must_use]
    pub const fn ir_after(&self) -> IrKind {
        match self.produces {
            Some(ir) => ir,
            None => self.ir,
        }
    }

    /// The parts the pass reads and writes.
    #[must_use]
    pub const fn with_parts(mut self, reads: &'static [Part], writes: &'static [Part]) -> Self {
        self.reads = reads;
        self.writes = writes;
        self
    }

    /// The knobs the pass reads.
    #[must_use]
    pub const fn with_knobs(mut self, knobs: &'static [&'static str]) -> Self {
        self.knobs = knobs;
        self
    }

    /// The option table of the pass.
    #[must_use]
    pub const fn with_options(mut self, options: &'static [(&'static str, &'static str)]) -> Self {
        self.options = options;
        self
    }

    /// The codes the pass raises.
    #[must_use]
    pub const fn with_codes(mut self, codes: &'static [&'static str]) -> Self {
        self.codes = codes;
        self
    }

    /// The metrics the pass records.
    #[must_use]
    pub const fn with_metrics(mut self, metrics: &'static [&'static str]) -> Self {
        self.metrics = metrics;
        self
    }

    /// The phases the pass opens.
    #[must_use]
    pub const fn with_phases(mut self, phases: &'static [&'static str]) -> Self {
        self.phases = phases;
        self
    }

    /// The facts of the pass.
    #[must_use]
    pub const fn with_facts(
        mut self,
        requires: &'static [Fact],
        provides: &'static [Fact],
        invalidates: &'static [Fact],
    ) -> Self {
        self.facts = FrameFacts::new(requires, provides, invalidates);
        self
    }

    /// The passes whose results this one consumes.
    #[must_use]
    pub const fn with_after(mut self, after: &'static [&'static str]) -> Self {
        self.after = after;
        self
    }

    /// The knob that switches the pass on.
    #[must_use]
    pub const fn with_gate(mut self, knob: &'static str) -> Self {
        self.gate = Some(knob);
        self
    }

    /// Says that the knob of [`PassMeta::with_gate`] is off by default.
    #[must_use]
    pub const fn with_gate_off_by_default(mut self) -> Self {
        self.gate_off_by_default = true;
        self
    }

    /// The check of the result.
    #[must_use]
    pub const fn with_check(mut self, check: CheckKind) -> Self {
        self.check = check;
        self
    }

    /// The units the pass works on.
    #[must_use]
    pub const fn with_units(mut self, units: Units) -> Self {
        self.units = units;
        self
    }

    /// Marks the pass as one that charges its own work to the job: the runner does not charge
    /// the size of the subject for it.
    #[must_use]
    pub const fn charging_own_work(mut self) -> Self {
        self.charges_own_work = true;
        self
    }

    /// Marks the pass as one that a pipeline may name more than once.
    #[must_use]
    pub const fn with_repeatable(mut self) -> Self {
        self.repeatable = true;
        self
    }

    /// The kinds of op the pass needs; the runner skips it when the subject holds none.
    #[must_use]
    pub const fn with_input_kinds(mut self, kinds: &'static [&'static str]) -> Self {
        self.input_kinds = kinds;
        self
    }

    /// The knob that gives the pattern count or the budget of the check, if the check has one.
    #[must_use]
    pub const fn check_knob(&self) -> Option<&'static str> {
        match self.check {
            CheckKind::Output {
                by: OutputBy::Simulate { patterns },
            } => Some(patterns),
            CheckKind::Output {
                by: OutputBy::Prove { conflicts },
            }
            | CheckKind::Claims { conflicts, .. } => Some(conflicts),
            CheckKind::Structural | CheckKind::Exempt { .. } => None,
        }
    }
}

/// The passes of one command, or of one stage of a command, in the order they run. A command
/// crate declares the pipelines of its own commands; the registry checks each one against the
/// command (`Registry::finish`).
///
/// A command that is a pipeline of stages (a stage may be a step that is not a pass) declares one
/// entry for each stage that runs passes: `stage` names it and `meta` is the contract of the
/// stage, which the passes are checked against. A command with no stages has one entry with
/// `meta` unset, and the registry takes the contract of the command itself.
#[derive(Debug, Clone, Copy)]
pub struct HostedPipeline {
    /// The command id.
    pub command: &'static str,
    /// The stage of the command, or the empty string.
    pub stage: &'static str,
    /// The contract of the stage: its knobs, codes, phases and facts. Unset: the command's.
    pub meta: Option<fn() -> craft_api::command::CommandMeta>,
    /// The passes.
    pub passes: &'static [PassMeta],
    /// The codes the runner raises for the subjects of the passes.
    pub subject: fn() -> crate::run::SubjectCodes,
    /// The options of the default pipeline, by position in `passes`: an entry that is not
    /// listed has none. Each option is one of the pass (`PassMeta::options`).
    pub defaults: &'static [PassDefault],
}

/// The options one entry of a default pipeline carries.
#[derive(Debug, Clone, Copy)]
pub struct PassDefault {
    /// The position of the entry in `HostedPipeline::passes`.
    pub at: usize,
    /// The option name and its value.
    pub options: &'static [(&'static str, DefaultValue)],
}

/// The value of an option in a default pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DefaultValue {
    /// A boolean.
    Bool(bool),
    /// An integer.
    Int(i64),
    /// A string (one choice of a choice knob).
    Str(&'static str),
}

impl DefaultValue {
    /// The knob value.
    #[must_use]
    pub fn knob(self) -> craft_api::knob::KnobValue {
        match self {
            DefaultValue::Bool(b) => craft_api::knob::KnobValue::Bool(b),
            DefaultValue::Int(i) => craft_api::knob::KnobValue::Int(i),
            DefaultValue::Str(s) => craft_api::knob::KnobValue::Str(s.to_owned()),
        }
    }
}

impl PassMeta {
    /// The options as the knobs they set: each option name through the option table of the
    /// pass, sorted by knob name. A name the pass has no option for is left out (the registry
    /// refuses it). The one mapping of a pipeline text and of a default pipeline.
    #[must_use]
    pub fn knob_options<'a>(
        &self,
        options: impl IntoIterator<Item = (&'a str, craft_api::knob::KnobValue)>,
    ) -> Vec<(String, craft_api::knob::KnobValue)> {
        let mut out: Vec<(String, craft_api::knob::KnobValue)> = options
            .into_iter()
            .filter_map(|(name, v)| {
                self.options
                    .iter()
                    .find(|(o, _)| *o == name)
                    .map(|(_, knob)| ((*knob).to_owned(), v))
            })
            .collect();
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

impl HostedPipeline {
    /// The default options of entry `i` by option name and value, in name order.
    #[must_use]
    pub fn default_specs(&self, i: usize) -> Vec<(&'static str, craft_api::knob::KnobValue)> {
        let mut out: Vec<(&'static str, craft_api::knob::KnobValue)> = self
            .defaults
            .iter()
            .filter(|d| d.at == i)
            .flat_map(|d| d.options.iter())
            .map(|(name, v)| (*name, v.knob()))
            .collect();
        out.sort_by(|a, b| a.0.cmp(b.0));
        out
    }

    /// The default plan of the command with the entries left out whose enable knob is off in
    /// `knobs`: the one place that says which entries a default run has.
    #[must_use]
    pub fn default_plan_for(
        &self,
        knobs: &craft_api::knob::KnobValues,
    ) -> craft_api::pipeline::PipelinePlan {
        let mut plan = self.default_plan();
        let mut at = 0;
        plan.passes.retain(|_| {
            let keep = self.passes[at].gate.is_none_or(|g| {
                matches!(knobs.get(g), Some(craft_api::knob::KnobValue::Bool(true)))
            });
            at += 1;
            keep
        });
        plan
    }

    /// The default pipeline as a plan: the passes in order, each with its default options as
    /// `PassPlan::defaults`, the lowest layer of its knob values: a value of the flow, the step
    /// or `--set` wins, and a default is not given.
    #[must_use]
    pub fn default_plan(&self) -> craft_api::pipeline::PipelinePlan {
        craft_api::pipeline::PipelinePlan {
            passes: self
                .passes
                .iter()
                .enumerate()
                .map(|(i, m)| craft_api::pipeline::PassPlan {
                    name: m.name.to_owned(),
                    options: Vec::new(),
                    defaults: m.knob_options(self.default_specs(i)),
                })
                .collect(),
        }
    }
}
