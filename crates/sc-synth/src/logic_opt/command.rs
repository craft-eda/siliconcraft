//! One command of the logic optimisation script as a pass on the stored body.
//!
//! [`LogicCommand`] runs one command (`balance`, `rewrite [-z]`, `refactor [-z]`,
//! `resub -K 6 -N 2`, `&get -n; &fraig -x`, `&dc2`) of the script of [`craft_logic::recipe`] on a
//! session of each module of the stored Bit IR (`craft_logic::BitNet`), and ends with one commit
//! that compacts the module: the dead rows go and the live rows are numbered in session order.
//!
//! The serial reference mode of the optimisation stays one session for the whole script
//! (`script_in`): after a reopen the reader lists of a node come in another order (the lists of
//! a session are in the order of the edits, a reopen builds them again by the id of the reader),
//! and `Aux::ghosts` and the `abc_id` numbers of ABC are lost, so a chain of per-command passes
//! gives the same answer as one session on every recorded row (the test
//! `reopen_chain_equals_one_session_on_every_recorded_row` of `craft-logic`) and not the same
//! network node for node.
//!
//! **Which `balance`.** The command `balance` of this pass is the port of ABC's `Abc_NtkBalance`
//! (`craft_logic::balance_in`, AND-tree balancing that keeps the sharing), the `balance` of the script
//! that the recorded rows come from. `LogicCommand` and `LogicCommand::serial` run the same
//! decision code for it. It is the one serial pass of the pipeline: one walk over the network, and
//! its cost grows with the design; the parallel ABC balance of the `dar` package replaces it later.
//!
//! **The prune.** The compaction takes out the roles of outputs on a row that goes and refuses
//! any other role on one. The pass hands `commit_compact_hooked` the hook [`prune_module`], which
//! runs on the cloned value between the write of the session and the compaction: it takes out
//! the roles of unread outputs and operand bits and the roles of the regions that lost an input,
//! and returns the regions that are lost. The cost follows the regions of the module. The notes
//! of the roles (`SYN0918`, `SYN0921`, `SYN0923`, and `SYN0924` for the roles that the commit
//! dropped, which is none while the session pins every node that holds a role) are in
//! [`StepReport::notes`], in module order. Nothing here emits them or dissolves
//! [`StepReport::lost`]: [`run_script`] returns both to its caller, and the stage `logic_opt` does
//! it once, at the end of its pipeline, in its transaction.
//!
//! **The check.** The evidence of a run is the `craft_bit::NodeMap` of each module, in module
//! order; the check [`CompactionRefinement`] pairs the leaves of the cut through it.
//!
//! **Cost.** Flat is the only supported mode, so the stored body is one module and the pass is
//! one session on it; the open, the commit and the compaction are parallel inside it
//! (`KernelPar`) and the result is the same at any thread count. `balance` is serial (ABC's
//! `balance_in`, one walk over the network); `rewrite`, `refactor` and `resub`
//! run on the driver host, `fraig` runs the parallel sweep and `dc2` runs per unit of region tag
//! and connected component (`craft_logic::dc2_units`; the serial write back and the largest unit are
//! its serial part). A design with several modules (a hierarchical
//! block, later) is done module after module: a stated departure from "parallel by default",
//! whose cost grows with the module count; the memory is that of the largest module, never of
//! the design. The parts of the peak (session arrays, the columns the commit writes, the copy the
//! runner keeps for the undo, the compaction lists, the cut store of `rewrite`) are measured on
//! the page "Logic optimisation" (`logic_command_parts`).

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::{KnobValue, KnobValues};
use craft_core::id::DpRegionId;
use craft_kernel::{Env, Job};
use craft_logic::area_extract::{AreaExtractParams, AreaExtractStats, par_area_extract_in};
use craft_logic::dar::Dc2Params;
#[cfg(feature = "testing")]
use craft_logic::dar::dc2_in;
use craft_logic::dc_resub::DcParams;
use craft_logic::dc2_units::{Dc2Error, Dc2Stats, par_dc2_in};
use craft_logic::frozen::{ACTIVE_SWEEP, EDIT, SWEEP};
#[cfg(feature = "testing")]
use craft_logic::recipe::fraig_script_in;
#[cfg(feature = "testing")]
use craft_logic::recipe::par_fraig_script_with;
use craft_logic::recipe::{RECIPE_A_COMMANDS, ScriptError, command_in, par_fraig_script_in};
use craft_logic::refactor::RefactorParams;
use craft_logic::resub::ResubParams;
use craft_logic::rwr::RewriteParams;
use craft_logic::{AigOps, BitNet, Edit, Faults, KernelPar, Storage, SweepError};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta, run_pass_at};

use crate::arith::{ModulePrune, prune_module, prune_notes_of};
use crate::codes::{SYN0924, SYN0925, SYN0927, SYN0930, SYN0932};
use crate::dce::BitSubject;
use crate::matchlib::MatchLib;
use crate::rewrite::{
    BitCfg, BitFaults, BitTarget, CompactionRefinement, RefactorGen, Renumbering, ResubGen,
    RewriteGen,
};
use craft_pass::rewrite::{RoundCfg, run_round};

/// A command of the script: its name in a pipeline text and its port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptCommand {
    /// `balance`.
    Balance,
    /// `rewrite`.
    Rewrite,
    /// `rewrite -z`.
    RewriteZ,
    /// `refactor`.
    Refactor,
    /// `refactor -z`.
    RefactorZ,
    /// `resub -K 6 -N 2`.
    Resub,
    /// `&get -n; &fraig -x -C <conflicts>`: the sweep, with at most `conflicts` conflicts at a
    /// node.
    Fraig {
        /// The conflict budget of one query, at least 1.
        conflicts: u64,
    },
    /// `&dc2`.
    Dc2,
    /// The area cover and the extraction of common divisors on the logic without a region tag,
    /// at most `rounds` rounds for each unit.
    Fx {
        /// The most rounds of a unit, at least 1.
        rounds: u32,
        /// The conflicts of a proof of the resubstitution with don't cares on the nodes of the
        /// cover, or `None` for rounds without it.
        dc_conflicts: Option<u64>,
    },
    /// Cofactor the late roots of the body on their late signal (`craft_logic::late_cofactor_in`),
    /// on the times of [`LogicCommand::late_times`]: the body of the pass `late_cofactor` of
    /// `sc-opt`, which makes the times from a trial map. Not a command of a pipeline text.
    LateCofactor(craft_logic::LateParams),
}

impl ScriptCommand {
    /// Every command, in the order of the table of names; `conflicts` is the budget of `fraig`.
    #[must_use]
    pub fn each(conflicts: u64) -> [ScriptCommand; 9] {
        [
            ScriptCommand::Balance,
            ScriptCommand::Rewrite,
            ScriptCommand::RewriteZ,
            ScriptCommand::Refactor,
            ScriptCommand::RefactorZ,
            ScriptCommand::Resub,
            ScriptCommand::Fraig { conflicts },
            ScriptCommand::Dc2,
            ScriptCommand::Fx {
                rounds: AreaExtractParams::default().rounds,
                dc_conflicts: Some(DcParams::default().conflicts),
            },
        ]
    }

    /// The name of the command in a pipeline text.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ScriptCommand::Balance => "balance",
            ScriptCommand::Rewrite => "rewrite",
            ScriptCommand::RewriteZ => "rewrite_z",
            ScriptCommand::Refactor => "refactor",
            ScriptCommand::RefactorZ => "refactor_z",
            ScriptCommand::Resub => "resub",
            ScriptCommand::Fraig { .. } => "fraig",
            ScriptCommand::Dc2 => "dc2",
            ScriptCommand::Fx { .. } => "fx",
            ScriptCommand::LateCofactor(_) => "late_cofactor",
        }
    }

    /// The command as ABC writes it.
    #[must_use]
    pub fn text(self) -> &'static str {
        match self {
            ScriptCommand::Balance => "balance",
            ScriptCommand::Rewrite => "rewrite",
            ScriptCommand::RewriteZ => "rewrite -z",
            ScriptCommand::Refactor => "refactor",
            ScriptCommand::RefactorZ => "refactor -z",
            ScriptCommand::Resub => "resub -K 6 -N 2",
            ScriptCommand::Fraig { .. } => "&get -n; &fraig",
            ScriptCommand::Dc2 => "&dc2",
            ScriptCommand::Fx { .. } => "&if -a -K 4; &fx; &st; &dc2",
            ScriptCommand::LateCofactor(_) => "late_cofactor",
        }
    }

    /// The command called `name`; `conflicts` is read by `fraig` only and must be given there.
    ///
    /// # Errors
    /// The text of the problem: a name that is no command, `fraig` without a conflict budget or
    /// with a budget of 0.
    pub fn parse(name: &str, conflicts: Option<u64>) -> Result<ScriptCommand, String> {
        if name == "fraig" {
            return match conflicts {
                Some(c) if c >= 1 => Ok(ScriptCommand::Fraig { conflicts: c }),
                Some(_) => Err("the option `conflicts` of `fraig` is at least 1".to_owned()),
                None => Err("the command `fraig` needs the option `conflicts`".to_owned()),
            };
        }
        ScriptCommand::each(1)
            .into_iter()
            .find(|c| c.name() == name)
            .ok_or_else(|| {
                let names: Vec<&str> = ScriptCommand::each(1).iter().map(|c| c.name()).collect();
                format!(
                    "`{name}` is no command of the logic optimisation: the commands are {}",
                    names.join(", ")
                )
            })
    }

    /// The command that ABC writes as `text` (one of [`RECIPE_A_COMMANDS`]).
    ///
    /// # Errors
    /// The text of the problem for a text that is none of them.
    pub fn from_text(text: &str) -> Result<ScriptCommand, String> {
        ScriptCommand::each(1)
            .into_iter()
            .find(|c| c.text() == text && !matches!(c, ScriptCommand::Fraig { .. }))
            .ok_or_else(|| format!("`{text}` is no command of the script of the worker"))
    }

    /// The script of the worker as commands: the eleven commands of the current script, and with
    /// two `recipes` the sweep and `&dc2` after them (`recipes` below 2 is the current script
    /// alone, as in `script_in`).
    ///
    /// # Errors
    /// The text of the problem: a command of the script that is unknown, or `recipes` of 2 or
    /// more with a conflict budget of 0.
    pub fn script(recipes: u32, conflicts: u64) -> Result<Vec<ScriptCommand>, String> {
        let mut v = RECIPE_A_COMMANDS
            .iter()
            .map(|c| ScriptCommand::from_text(c))
            .collect::<Result<Vec<_>, _>>()?;
        if recipes >= 2 {
            v.push(ScriptCommand::parse("fraig", Some(conflicts))?);
            v.push(ScriptCommand::Dc2);
        }
        Ok(v)
    }
}

/// The test-only fault of the pass that an IR text can show (the `MUTATE:` line of a case).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HookSwitch {
    /// The check pairs the leaves by their raw ids and not through the map.
    PairById,
    /// The host does not look for a leaf that an earlier splice of the wave freed.
    SkipLeafAlive,
    /// The host does not look for a divisor of a `resub` decision that an earlier splice freed.
    SkipDivisorAlive,
    /// The host does not price a decision again at its splice.
    SkipReprice,
    /// The host applies the decisions of a wave in the order they finish.
    CompletionOrder,
    /// The first shard of each round of the parallel sweep runs with a budget of 0 conflicts.
    SweepBudgetDropped,
    /// A unit of `dc2` may hold gates of several region tags.
    Dc2UnitCrossesTag,
    /// The cut bank of `rewrite` keeps the set of a node that an edit took out of the table.
    BankKeepsGone,
    /// The cut bank of `rewrite` frees the set of a site as soon as it is made.
    BankFreesMadeSites,
    /// The cut bank of `rewrite` keeps the set of a node above an edit as it was.
    BankKeepsStale,
    /// `dc2` writes the answers of its units back in the order the units finish (the small ones
    /// first), not in unit order.
    Dc2UnitsInCompletionOrder,
    /// `dc2` drops a unit that an earlier write made stale, instead of running it again.
    Dc2StaleUnitNotRetried,
    /// The refactoring of `dc2` marks the nodes a replacement frees by the cone alone, also in a
    /// window of 12 leaves or fewer.
    DarRefactorMarksMffcOnly,
    /// The cover of `fx` gives every node the first cut of its set.
    AreaCoverTakesFirstCut,
    /// The extraction of `fx` takes the divisor with the smallest saving each time.
    AreaLeastDivisorFirst,
    /// `fx` keeps a round that does not have fewer AND gates.
    AreaKeepsAnyRound,
    /// A unit of `fx` may hold gates with a region tag.
    AreaWorksInRegions,
    /// The don't-care step of `fx` keeps a candidate that the solver refuted.
    DcTakesRefuted,
    /// The don't-care step of `fx` keeps a candidate whose proof the budget left open.
    DcTakesOpen,
    /// The don't-care step of `fx` does not prove a candidate again whose window changed.
    DcStaleNotChecked,
    /// The don't-care step of `fx` keeps a candidate that saves no literal.
    DcKeepsAny,
}

impl HookSwitch {
    /// Every fault, in a fixed order.
    pub const ALL: [HookSwitch; 17] = [
        HookSwitch::PairById,
        HookSwitch::SkipLeafAlive,
        HookSwitch::SkipDivisorAlive,
        HookSwitch::SkipReprice,
        HookSwitch::CompletionOrder,
        HookSwitch::BankKeepsGone,
        HookSwitch::BankFreesMadeSites,
        HookSwitch::BankKeepsStale,
        HookSwitch::SweepBudgetDropped,
        HookSwitch::Dc2UnitCrossesTag,
        HookSwitch::Dc2UnitsInCompletionOrder,
        HookSwitch::Dc2StaleUnitNotRetried,
        HookSwitch::DarRefactorMarksMffcOnly,
        HookSwitch::AreaCoverTakesFirstCut,
        HookSwitch::AreaLeastDivisorFirst,
        HookSwitch::AreaKeepsAnyRound,
        HookSwitch::AreaWorksInRegions,
    ];
}

/// The test-only faults of the pass `balance` (the `MUTATE:` line of a case writes `balance.<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BalanceFault {
    /// The check pairs the leaves by their raw ids and not through the map.
    PairById,
}

impl BalanceFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [BalanceFault] = &[BalanceFault::PairById];

    /// The name of the fault in the `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            BalanceFault::PairById => "pair_by_id",
        }
    }

    /// The fault of the run that this hook switches on.
    #[must_use]
    pub fn step(self) -> HookSwitch {
        match self {
            BalanceFault::PairById => HookSwitch::PairById,
        }
    }
}

/// The test-only faults of the pass `rewrite` (the `MUTATE:` line of a case writes `rewrite.<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RewriteFault {
    /// The host does not look for a leaf that an earlier splice of the wave freed.
    SkipLeafAlive,
    /// The host does not price a decision again at its splice.
    SkipReprice,
    /// The host applies the decisions of a wave in the order they finish.
    CompletionOrder,
    /// The cut bank keeps the set of a node that an edit took out of the table.
    BankKeepsGone,
    /// The cut bank frees the set of a site as soon as it is made.
    BankFreesMadeSites,
    /// The cut bank keeps the set of a node above an edit as it was.
    BankKeepsStale,
}

impl RewriteFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [RewriteFault] = &[
        RewriteFault::SkipLeafAlive,
        RewriteFault::SkipReprice,
        RewriteFault::CompletionOrder,
        RewriteFault::BankKeepsGone,
        RewriteFault::BankFreesMadeSites,
        RewriteFault::BankKeepsStale,
    ];

    /// The name of the fault in the `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            RewriteFault::SkipLeafAlive => "skip_leaf_alive",
            RewriteFault::SkipReprice => "skip_reprice",
            RewriteFault::CompletionOrder => "completion_order",
            RewriteFault::BankKeepsGone => "bank_keeps_gone",
            RewriteFault::BankFreesMadeSites => "bank_frees_made_sites",
            RewriteFault::BankKeepsStale => "bank_keeps_stale",
        }
    }

    /// The fault of the run that this hook switches on.
    #[must_use]
    pub fn step(self) -> HookSwitch {
        match self {
            RewriteFault::SkipLeafAlive => HookSwitch::SkipLeafAlive,
            RewriteFault::SkipReprice => HookSwitch::SkipReprice,
            RewriteFault::CompletionOrder => HookSwitch::CompletionOrder,
            RewriteFault::BankKeepsGone => HookSwitch::BankKeepsGone,
            RewriteFault::BankFreesMadeSites => HookSwitch::BankFreesMadeSites,
            RewriteFault::BankKeepsStale => HookSwitch::BankKeepsStale,
        }
    }
}

/// The test-only faults of the pass `refactor` (the `MUTATE:` line of a case writes `refactor.<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefactorFault {
    /// The host does not look for a leaf that an earlier splice of the wave freed.
    SkipLeafAlive,
    /// The host does not price a decision again at its splice.
    SkipReprice,
    /// The host applies the decisions of a wave in the order they finish.
    CompletionOrder,
}

impl RefactorFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [RefactorFault] = &[
        RefactorFault::SkipLeafAlive,
        RefactorFault::SkipReprice,
        RefactorFault::CompletionOrder,
    ];

    /// The name of the fault in the `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            RefactorFault::SkipLeafAlive => "skip_leaf_alive",
            RefactorFault::SkipReprice => "skip_reprice",
            RefactorFault::CompletionOrder => "completion_order",
        }
    }

    /// The fault of the run that this hook switches on.
    #[must_use]
    pub fn step(self) -> HookSwitch {
        match self {
            RefactorFault::SkipLeafAlive => HookSwitch::SkipLeafAlive,
            RefactorFault::SkipReprice => HookSwitch::SkipReprice,
            RefactorFault::CompletionOrder => HookSwitch::CompletionOrder,
        }
    }
}

/// The test-only faults of the pass `resub` (the `MUTATE:` line of a case writes `resub.<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResubFault {
    /// The host does not look for a divisor that an earlier splice freed.
    SkipDivisorAlive,
    /// The host does not price a decision again at its splice.
    SkipReprice,
    /// The host applies the decisions of a wave in the order they finish.
    CompletionOrder,
}

impl ResubFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [ResubFault] = &[
        ResubFault::SkipDivisorAlive,
        ResubFault::SkipReprice,
        ResubFault::CompletionOrder,
    ];

    /// The name of the fault in the `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ResubFault::SkipDivisorAlive => "skip_divisor_alive",
            ResubFault::SkipReprice => "skip_reprice",
            ResubFault::CompletionOrder => "completion_order",
        }
    }

    /// The fault of the run that this hook switches on.
    #[must_use]
    pub fn step(self) -> HookSwitch {
        match self {
            ResubFault::SkipDivisorAlive => HookSwitch::SkipDivisorAlive,
            ResubFault::SkipReprice => HookSwitch::SkipReprice,
            ResubFault::CompletionOrder => HookSwitch::CompletionOrder,
        }
    }
}

/// The test-only faults of the pass `fraig` (the `MUTATE:` line of a case writes `fraig.<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FraigFault {
    /// The first shard of each round of the parallel sweep runs with a budget of 0 conflicts.
    BudgetDropped,
}

impl FraigFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [FraigFault] = &[FraigFault::BudgetDropped];

    /// The name of the fault in the `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FraigFault::BudgetDropped => "budget_dropped",
        }
    }

    /// The fault of the run that this hook switches on.
    #[must_use]
    pub fn step(self) -> HookSwitch {
        match self {
            FraigFault::BudgetDropped => HookSwitch::SweepBudgetDropped,
        }
    }
}

/// The test-only faults of the pass `dc2` (the `MUTATE:` line of a case writes `dc2.<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dc2Fault {
    /// A unit of `dc2` may hold gates of several region tags.
    UnitCrossesTag,
    /// `dc2` writes the answers of its units back in the order the units finish.
    UnitsInCompletionOrder,
    /// `dc2` drops a unit that an earlier write made stale, instead of running it again.
    StaleUnitNotRetried,
    /// The refactoring of `dc2` marks the nodes a replacement frees by the cone alone, also in a
    /// window of 12 leaves or fewer.
    DarRefactorMarksMffcOnly,
}

/// The test-only faults of the pass `fx` (the `MUTATE:` line of a case writes
/// `fx.<name>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FxFault {
    /// The cover gives every node the first cut of its set, with no ranking and no area recovery.
    CoverTakesFirstCut,
    /// The extraction takes the divisor with the smallest saving each time.
    LeastDivisorFirst,
    /// A round that does not have fewer AND gates than the job it started from is kept.
    KeepsAnyRound,
    /// A unit may hold gates with a region tag.
    WorksInRegions,
    /// The resubstitution with don't cares keeps a candidate that the solver refuted with a
    /// counter-example.
    DcTakesRefuted,
    /// The resubstitution with don't cares keeps a candidate whose proof the conflict budget
    /// left open.
    DcTakesOpen,
    /// The resubstitution with don't cares does not prove a candidate again when an earlier
    /// commit of its batch changed its window.
    DcStaleNotChecked,
    /// The resubstitution with don't cares keeps a candidate whatever its literals, and
    /// replaces a fanin that other nodes read.
    DcKeepsAny,
}

impl FxFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [FxFault] = &[
        FxFault::CoverTakesFirstCut,
        FxFault::LeastDivisorFirst,
        FxFault::KeepsAnyRound,
        FxFault::WorksInRegions,
        FxFault::DcTakesRefuted,
        FxFault::DcTakesOpen,
        FxFault::DcStaleNotChecked,
        FxFault::DcKeepsAny,
    ];

    /// The name of the fault in the `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FxFault::CoverTakesFirstCut => "cover_takes_first_cut",
            FxFault::LeastDivisorFirst => "least_divisor_first",
            FxFault::KeepsAnyRound => "keeps_any_round",
            FxFault::WorksInRegions => "works_in_regions",
            FxFault::DcTakesRefuted => "dc_takes_refuted",
            FxFault::DcTakesOpen => "dc_takes_open",
            FxFault::DcStaleNotChecked => "dc_stale_not_checked",
            FxFault::DcKeepsAny => "dc_keeps_any",
        }
    }

    /// The fault of the run that this hook switches on.
    #[must_use]
    pub fn step(self) -> HookSwitch {
        match self {
            FxFault::CoverTakesFirstCut => HookSwitch::AreaCoverTakesFirstCut,
            FxFault::LeastDivisorFirst => HookSwitch::AreaLeastDivisorFirst,
            FxFault::KeepsAnyRound => HookSwitch::AreaKeepsAnyRound,
            FxFault::WorksInRegions => HookSwitch::AreaWorksInRegions,
            FxFault::DcTakesRefuted => HookSwitch::DcTakesRefuted,
            FxFault::DcTakesOpen => HookSwitch::DcTakesOpen,
            FxFault::DcStaleNotChecked => HookSwitch::DcStaleNotChecked,
            FxFault::DcKeepsAny => HookSwitch::DcKeepsAny,
        }
    }
}

impl Dc2Fault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [Dc2Fault] = &[
        Dc2Fault::UnitCrossesTag,
        Dc2Fault::UnitsInCompletionOrder,
        Dc2Fault::StaleUnitNotRetried,
        Dc2Fault::DarRefactorMarksMffcOnly,
    ];

    /// The name of the fault in the `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Dc2Fault::UnitCrossesTag => "unit_crosses_tag",
            Dc2Fault::UnitsInCompletionOrder => "units_in_completion_order",
            Dc2Fault::StaleUnitNotRetried => "stale_unit_not_retried",
            Dc2Fault::DarRefactorMarksMffcOnly => "dar_refactor_marks_mffc_only",
        }
    }

    /// The fault of the run that this hook switches on.
    #[must_use]
    pub fn step(self) -> HookSwitch {
        match self {
            Dc2Fault::UnitCrossesTag => HookSwitch::Dc2UnitCrossesTag,
            Dc2Fault::UnitsInCompletionOrder => HookSwitch::Dc2UnitsInCompletionOrder,
            Dc2Fault::StaleUnitNotRetried => HookSwitch::Dc2StaleUnitNotRetried,
            Dc2Fault::DarRefactorMarksMffcOnly => HookSwitch::DarRefactorMarksMffcOnly,
        }
    }
}

/// Every hook of the passes of the script as `(pass, name, fault)`, in a fixed order.
#[must_use]
pub fn fault_hooks() -> Vec<(&'static str, &'static str, HookSwitch)> {
    let mut v = Vec::new();
    v.extend(
        BalanceFault::ALL
            .iter()
            .map(|f| ("balance", f.name(), f.step())),
    );
    v.extend(
        RewriteFault::ALL
            .iter()
            .map(|f| ("rewrite", f.name(), f.step())),
    );
    v.extend(
        RefactorFault::ALL
            .iter()
            .map(|f| ("refactor", f.name(), f.step())),
    );
    v.extend(
        ResubFault::ALL
            .iter()
            .map(|f| ("resub", f.name(), f.step())),
    );
    v.extend(
        FraigFault::ALL
            .iter()
            .map(|f| ("fraig", f.name(), f.step())),
    );
    v.extend(Dc2Fault::ALL.iter().map(|f| ("dc2", f.name(), f.step())));
    v.extend(FxFault::ALL.iter().map(|f| ("fx", f.name(), f.step())));
    v
}

/// The test-only faults of the pass, all off by default. The text form of the Bit IR has no
/// roles of arithmetic regions, so the faults of the roles are not `MUTATE:` hooks of a case:
/// their tests build the roles on the value (`tests/it/logic_command.rs`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each fault is its own independent switch of the tests"
)]
pub struct StepFaults {
    /// The check pairs the leaves by their raw ids and not through the map ([`HookSwitch`]).
    pub pair_by_id: bool,
    /// The commit has no prune hook: a role left on a row that goes is refused (`BIT0126`).
    pub no_hook: bool,
    /// The roles that the commit dropped are not noted.
    pub silent_roles_dropped: bool,
    /// The pass does not keep the map of a module as evidence.
    pub map_not_kept: bool,
    /// `resub` runs with `-K 3`, which the port refuses (`SYN0925`).
    pub bad_resub: bool,
    /// The faults of the session (`craft_logic::Faults`), on from the open of each module.
    pub session: Faults,
    /// No node is frozen (the guards of `craft_logic::frozen` are off).
    pub thaw: bool,
    /// The faults of the splice of the driver host (`rewrite`).
    pub host: BitFaults,
    /// The driver host applies a wave in the order its decisions finish.
    pub completion_order: bool,
    /// The body of `late_cofactor` gives its note `SYN0930` also for a module with no root.
    pub late_zero_root_note: bool,
}

/// The faults of a run with the faults `session` of the session and no other.
fn session_fault(session: Faults) -> StepFaults {
    StepFaults {
        session,
        ..StepFaults::default()
    }
}

/// The session fault of a switch of the don't-care step of `fx`; no fault for another switch.
fn dc_fault(f: HookSwitch) -> Faults {
    Faults {
        fx_dc_takes_refuted: f == HookSwitch::DcTakesRefuted,
        fx_dc_takes_open: f == HookSwitch::DcTakesOpen,
        fx_dc_stale_not_checked: f == HookSwitch::DcStaleNotChecked,
        fx_dc_keeps_any: f == HookSwitch::DcKeepsAny,
        ..Faults::default()
    }
}

impl From<HookSwitch> for StepFaults {
    fn from(f: HookSwitch) -> StepFaults {
        match f {
            HookSwitch::PairById => StepFaults {
                pair_by_id: true,
                ..StepFaults::default()
            },
            HookSwitch::SkipLeafAlive => StepFaults {
                host: BitFaults {
                    skip_leaf_alive: true,
                    ..BitFaults::default()
                },
                ..StepFaults::default()
            },
            HookSwitch::SkipDivisorAlive => StepFaults {
                host: BitFaults {
                    skip_divisor_alive: true,
                    ..BitFaults::default()
                },
                ..StepFaults::default()
            },
            HookSwitch::SkipReprice => StepFaults {
                host: BitFaults {
                    skip_reprice: true,
                    ..BitFaults::default()
                },
                ..StepFaults::default()
            },
            HookSwitch::CompletionOrder => StepFaults {
                completion_order: true,
                ..StepFaults::default()
            },
            HookSwitch::BankKeepsGone => StepFaults {
                host: BitFaults {
                    bank_keeps_gone: true,
                    ..BitFaults::default()
                },
                ..StepFaults::default()
            },
            HookSwitch::BankFreesMadeSites => StepFaults {
                host: BitFaults {
                    bank_frees_made_sites: true,
                    ..BitFaults::default()
                },
                ..StepFaults::default()
            },
            HookSwitch::BankKeepsStale => StepFaults {
                host: BitFaults {
                    bank_keeps_stale: true,
                    ..BitFaults::default()
                },
                ..StepFaults::default()
            },
            HookSwitch::SweepBudgetDropped => session_fault(Faults {
                par_sweep_first_shard_unbudgeted: true,
                ..Faults::default()
            }),
            HookSwitch::Dc2UnitCrossesTag => session_fault(Faults {
                dc2_unit_crosses_tag: true,
                ..Faults::default()
            }),
            HookSwitch::Dc2UnitsInCompletionOrder => session_fault(Faults {
                dc2_units_completion_order: true,
                ..Faults::default()
            }),
            HookSwitch::Dc2StaleUnitNotRetried => session_fault(Faults {
                dc2_stale_not_retried: true,
                ..Faults::default()
            }),
            HookSwitch::DarRefactorMarksMffcOnly => session_fault(Faults {
                dar_refactor_marks_mffc_only: true,
                ..Faults::default()
            }),
            HookSwitch::AreaCoverTakesFirstCut => session_fault(Faults {
                area_cover_first_cut: true,
                ..Faults::default()
            }),
            HookSwitch::AreaLeastDivisorFirst => session_fault(Faults {
                fx_least_divisor: true,
                ..Faults::default()
            }),
            HookSwitch::AreaKeepsAnyRound => session_fault(Faults {
                fx_keeps_any_round: true,
                ..Faults::default()
            }),
            HookSwitch::AreaWorksInRegions => session_fault(Faults {
                fx_in_regions: true,
                ..Faults::default()
            }),
            HookSwitch::DcTakesRefuted
            | HookSwitch::DcTakesOpen
            | HookSwitch::DcStaleNotChecked
            | HookSwitch::DcKeepsAny => session_fault(dc_fault(f)),
        }
    }
}

/// What a command that works per unit counted on one module.
#[derive(Clone, Debug, Default)]
struct CommandStats {
    /// The units of `dc2` or `fx`.
    units: Option<Dc2Stats>,
    /// The rounds of `fx`.
    area: Option<AreaExtractStats>,
    /// What the parallel sweep of `fraig` counted.
    sweep: Option<craft_logic::par_sweep::ParStats>,
    /// What the late cofactoring did.
    late: Option<craft_logic::LateStats>,
}

/// What a run of the pass did, summed over the modules.
#[derive(Clone, Debug, Default)]
pub struct StepReport {
    /// What the late cofactoring did, summed over the modules (`craft_logic::LateStats::plus`).
    pub late: craft_logic::LateStats,
    /// The modules done.
    pub modules: u32,
    /// The notes of the roles, in module order: `SYN0918`, `SYN0921`, `SYN0923` and `SYN0924`.
    pub notes: Vec<Diagnostic>,
    /// The regions that lost an input or every output, sorted: their roles are out of the Bit
    /// IR and the caller dissolves them.
    pub lost: Vec<DpRegionId>,
    /// Rows that the compaction dropped.
    pub rows_dropped: u64,
    /// Rows that got another id.
    pub rows_moved: u64,
    /// Roles that the commit dropped (a chain that ended at a gate that did not survive).
    pub roles_dropped: u64,
    /// The roots the driver host made a window for (0 for a command that does not run on it).
    pub windows: u64,
    /// The replacements the host proposed.
    pub proposed: u64,
    /// The replacements the host applied.
    pub spliced: u64,
    /// The decisions that lost a claim and were made again in a later wave.
    pub conflicts: u64,
    /// The decisions dropped for a loop.
    pub cycles: u64,
    /// The decisions the splice refused (what they read had changed): not tried again.
    pub refused_at_splice: u64,
    /// The cuts the host's decisions skipped for a leaf that was no longer alive.
    pub cuts_bad: u64,
    /// The cut sets the bank made (0 for a command with no bank).
    pub cut_sets_made: u64,
    /// The cut sets made for a node that had had one before.
    pub cut_sets_made_again: u64,
    /// Of those, for a node whose set had been freed.
    pub cut_sets_made_after_free: u64,
    /// Of those, for a node whose set an edit had dropped.
    pub cut_sets_made_after_drop: u64,
    /// Of those, for a node that held a stale set.
    pub cut_sets_made_stale: u64,
    /// The cut sets the bank freed.
    pub cut_sets_freed: u64,
    /// The most cut sets the bank held at any time.
    pub cut_sets_held_peak: u64,
    /// The units of `dc2` (0 for another command).
    pub units: u64,
    /// The gates of the largest unit of `dc2`: the serial unit of the command.
    pub largest_unit: u64,
    /// The gates in all the units of `dc2`.
    pub unit_gates: u64,
    /// The units of `dc2` that an earlier write made stale and a later round ran again.
    pub units_retried: u64,
    /// The rounds of `fx` that were kept, over the units (0 for another command).
    pub fx_rounds_kept: u64,
    /// The rounds of `fx` that were not kept.
    pub fx_rounds_dropped: u64,
    /// The nodes of the covers of `fx`, over the rounds.
    pub fx_cover_nodes: u64,
    /// The divisors that `fx` extracted, over the rounds.
    pub fx_divisors: u64,
    /// The AND gates of the units of `fx` that kept a round, before.
    pub fx_ands_before: u64,
    /// The AND gates of the same units after their last kept round.
    pub fx_ands_after: u64,
    /// The nodes that the don't-care step of `fx` looked at, over the rounds.
    pub fx_dc_nodes: u64,
    /// The nodes that it gave another function or other fanins.
    pub fx_dc_changed: u64,
    /// The nodes that it freed.
    pub fx_dc_freed: u64,
    /// Its solver calls.
    pub fx_dc_calls: u64,
    /// Its calls that the conflict budget left open (the candidate is dropped).
    pub fx_dc_open: u64,
    /// Its candidates proved again at the commit.
    pub fx_dc_proved_again: u64,
    /// Its candidates dropped at the commit.
    pub fx_dc_dropped: u64,
    /// The rounds of the sweep of `fraig` (0 for another command).
    pub sweep_rounds: u64,
    /// The shards of the sweep, over all rounds.
    pub sweep_shards: u64,
    /// The nodes that had a representative when the SAT part started.
    pub sweep_candidates: u64,
    /// The SAT queries of the sweep.
    pub sweep_sat_calls: u64,
    /// The pairs the sweep proved.
    pub sweep_proved: u64,
    /// The pairs a counter-example told apart.
    pub sweep_disproved: u64,
    /// The pairs the budget left open.
    pub sweep_open: u64,
    /// The nodes merged by hashing, without a call.
    pub sweep_structural: u64,
    /// The whole simulations of the network (each costs the nodes of the body).
    pub sweep_flushes: u64,
    /// The nodes settled by the sweep (a cost counter).
    pub sweep_settles: u64,
    /// The nodes checked against the counter-examples between two whole simulations.
    pub sweep_local_checks: u64,
    /// The nodes that got a variable in the solvers of the shards.
    pub sweep_cone_nodes: u64,
    /// The nodes the walks of the counter-examples visited.
    pub sweep_cex_walk: u64,
    /// The conflicts of the solvers of the shards.
    pub sweep_conflicts: u64,
    /// The propagations of the solvers of the shards.
    pub sweep_propagations: u64,
}

impl StepReport {
    /// Adds the counters of a cut bank at the end of a round.
    pub fn add_bank(&mut self, st: craft_logic::cut_bank::BankStats) {
        self.cut_sets_made += st.made;
        self.cut_sets_made_again += st.made_again;
        self.cut_sets_made_after_free += st.made_after_free;
        self.cut_sets_made_after_drop += st.made_after_drop;
        self.cut_sets_made_stale += st.made_stale;
        self.cut_sets_freed += st.freed;
        self.cut_sets_held_peak = self.cut_sets_held_peak.max(st.held_peak);
    }
}

/// The frozen class of each region of module `m` that has roles, as (region tag, class) ascending
/// by tag: a region with an `RData` role (the read of an array) is [`EDIT`], any other [`SWEEP`].
/// A command of the script makes both classes active; `expand_xor` only [`EDIT`], so it expands
/// the XOR rows of an arithmetic region. The cost follows the regions of the module.
pub(crate) fn mark_classes(ir: &craft_bit::BitIr, m: craft_bit::BModuleId) -> Vec<(u32, u8)> {
    let mut v: Vec<(u32, u8)> = ir
        .arith_regions_of(m)
        .filter(|(_, ports)| !ports.is_empty())
        .map(|(r, ports)| {
            let array = ports
                .iter()
                .any(|p| matches!(p.0, craft_db::Role::RData(_)));
            (
                craft_bit::hash::tag_of(Some(r)),
                if array { EDIT } else { SWEEP },
            )
        })
        .collect();
    v.sort_unstable();
    v
}

/// The options of a command that runs on the driver host.
#[derive(Clone, Copy, Debug)]
enum Hosted {
    Rewrite(RewriteParams),
    Refactor(RefactorParams),
    Resub(ResubParams),
}

/// The times of one module for [`ScriptCommand::LateCofactor`], by Bit IR node (the raw id of
/// the row, as the module is when the pass opens it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LateModule {
    /// The arrival in gate units of each node whose literal (or its complement) has a net in the
    /// trial map with an arrival, ascending by node.
    pub arrival: Vec<(u32, u32)>,
    /// The slack in fs of each node whose net has a negative slack, ascending by node.
    pub slack_fs: Vec<(u32, i64)>,
}

/// The times of [`ScriptCommand::LateCofactor`]: the gate unit and the times of each module.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LateTimes {
    /// One gate unit in fs.
    pub unit_fs: i64,
    /// The stage gain of the ideal buffer tree that the readers of a select signal are charged
    /// for (`timing.gain_target`, above 1); at or below 1 nothing is charged.
    pub tree_gain: f64,
    /// The delay of one stage of that tree in fs (`CellLine::stage`).
    pub stage_fs: i64,
    /// The gates the pass may make in a module, in thousandths of a percent of the AND gates
    /// of the module as the pass opens it.
    pub budget_milli_pct: u64,
    /// The times of each module that has a root, ascending by module.
    pub modules: Vec<(craft_bit::BModuleId, LateModule)>,
}

impl LateTimes {
    /// The times of module `m`, none when it has no root.
    #[must_use]
    pub fn module(&self, m: craft_bit::BModuleId) -> Option<&LateModule> {
        self.modules
            .binary_search_by_key(&m.raw(), |e| e.0.raw())
            .ok()
            .map(|i| &self.modules[i].1)
    }

    /// The levels that a select signal with `readers` readers is later for the buffer tree in
    /// front of them: the stages of the ideal tree of the gain regime
    /// (`craft_db::library::ideal_tree_stages`, the count the timer and the fanout term of the
    /// mapper use) for a gain of `readers` (each reader stands for one input pin of the size
    /// of the pin the signal drives), times the stage delay, in gate units rounded to the
    /// nearest.
    #[must_use]
    pub fn select_charge(&self, readers: u32) -> u32 {
        if self.tree_gain.is_nan() || self.tree_gain <= 1.0 || self.unit_fs <= 0 {
            return 0;
        }
        let stages = craft_db::library::ideal_tree_stages(f64::from(readers), self.tree_gain);
        let fs = i64::from(stages).saturating_mul(self.stage_fs.max(0));
        u32::try_from(fs.saturating_add(self.unit_fs / 2) / self.unit_fs).unwrap_or(u32::MAX)
    }
}

/// Runs the late cofactoring on the session `net` with the times `times` of its module (of
/// `all`): the arrival of each local node from the row it names, the roots the output slots whose
/// driver has a negative slack, in slot order; the gate unit of `all`, and the budget its share
/// of the AND gates of the session. The count of the AND gates and the table of arrivals are
/// one serial pass over the nodes of the module each (a binary search for each node), small next
/// to the trial map that made the times. A cancelled job keeps its code; a scratch session that does
/// not open is `SYN0932`, naming module `name`.
fn late_in_module<B>(
    net: &mut BitNet<B>,
    params: craft_logic::LateParams,
    all: &LateTimes,
    times: &LateModule,
    name: &str,
    job: &Job,
) -> Result<craft_logic::LateStats, Diagnostic>
where
    B: std::borrow::BorrowMut<craft_bit::BitIr> + Sync,
{
    use craft_logic::Network as _;
    let ids = net.num_ids();
    let ands = u64::try_from((0..ids).filter(|&l| net.and_fanins(l).is_some()).count())
        .unwrap_or(u64::MAX);
    let budget = ands.saturating_mul(all.budget_milli_pct) / 100_000;
    let params = craft_logic::LateParams {
        unit_fs: all.unit_fs,
        budget: u32::try_from(budget).unwrap_or(u32::MAX),
        ..params
    };
    let row_of = |local: u32| net.body().row_of(local);
    let fixed: Vec<Option<u32>> = (0..ids)
        .map(|local| {
            row_of(local).and_then(|row| {
                times
                    .arrival
                    .binary_search_by_key(&row, |e| e.0)
                    .ok()
                    .map(|at| times.arrival[at].1)
            })
        })
        .collect();
    let roots: Vec<craft_logic::LateRoot> = (0..net.num_outputs())
        .filter_map(|slot| {
            let row = row_of(net.output(slot).node())?;
            let at = times.slack_fs.binary_search_by_key(&row, |e| e.0).ok()?;
            Some(craft_logic::LateRoot {
                slot,
                slack_fs: times.slack_fs[at].1,
            })
        })
        .collect();
    craft_logic::late_cofactor_in(net, &params, &roots, &fixed, &|n| all.select_charge(n), job)
        .map_err(|e| match e {
            craft_logic::LateError::Job(d) => d,
            e @ craft_logic::LateError::Trial { .. } => Diagnostic::new(
                SYN0932,
                format!("the pass `late_cofactor` in module `{name}`: {e}"),
            ),
        })
}

/// The note `SYN0930` of the late cofactoring of module `name`.
fn late_note(name: &str, l: &craft_logic::LateStats) -> Diagnostic {
    Diagnostic::new(
        SYN0930,
        format!(
            "late_cofactor in module `{name}`: latest root at {} to {} gate units; {} roots, worst slack {} fs, {} with a gain, {} replaced in {} rounds (gain {} fs, {} gates made), {} left for the budget, {} lost at the commit, {} left for the readers of their select signal (at most {} readers of one), {} windows over the bound",
            l.worst_before,
            l.worst_after,
            l.roots,
            l.worst_slack_fs,
            l.gainers,
            l.replaced,
            l.rounds,
            l.gain_fs,
            l.made,
            l.over_budget,
            l.lost,
            l.charged,
            l.select_readers,
            l.over_window,
        ),
    )
}

/// One command of the script on the stored body of every module, with a compaction at the end.
#[derive(Debug)]
pub struct LogicCommand {
    /// The command.
    pub command: ScriptCommand,
    /// Test-only faults.
    pub faults: StepFaults,
    /// What the last run did.
    pub report: StepReport,
    /// Which entry of its name in the pipeline this is (0 for the first): the phase and the
    /// metric keys of the pass carry it.
    pub occurrence: u32,
    /// The times of [`ScriptCommand::LateCofactor`]: the arrivals and the negative slacks of
    /// the nodes of each module, read from a trial map. None: no root.
    pub late_times: Option<std::sync::Arc<LateTimes>>,
    /// The cut size and the nodes added of `resub` (the options `k` and `n`).
    resub: (u32, u32),
    /// The library whose cells the four-way multiplexer shapes are kept for
    /// (`logic_opt.keep_mux`): with it the shapes of each module are frozen; none: not.
    keep_mux: Option<std::sync::Arc<MatchLib>>,
    /// Whether `balance` runs the serial `balance_in` of ABC, `rewrite`, `refactor` and `resub`
    /// the serial loop of the port, and `fraig` the serial sweep, and not the port of mockturtle,
    /// the driver host and the parallel sweep.
    #[cfg(feature = "testing")]
    serial: bool,
    /// The cost of a shard of the parallel sweep, when a test cuts the shards small.
    #[cfg(feature = "testing")]
    shard_cost: Option<u64>,
}

/// The description that every pass of the script shares: the parts, knobs, codes, facts and
/// check. The phase of a pass is its name.
macro_rules! command_meta {
    ($name:literal, $about:literal) => {
        PassMeta::new($name, $about, IrKind::Bit)
            .with_parts(&[Fact::Bit, Fact::Library], &[Fact::Bit])
            .with_knobs(&["logic_opt", "synth.self_check_patterns", "run.self_check"])
            .with_phases(&[$name])
            .with_codes(&[
                "SYN0918", "SYN0921", "SYN0923", "SYN0924", "SYN0925", "SYN0927",
            ])
            .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
            .with_check(CheckKind::Output {
                by: OutputBy::Simulate {
                    patterns: "synth.self_check_patterns",
                },
            })
    };
}

impl LogicCommand {
    /// The pass for `command`.
    #[must_use]
    pub fn new(command: ScriptCommand) -> LogicCommand {
        LogicCommand {
            command,
            faults: StepFaults::default(),
            report: StepReport::default(),
            occurrence: 0,
            late_times: None,
            resub: (6, 2),
            keep_mux: None,
            #[cfg(feature = "testing")]
            serial: false,
            #[cfg(feature = "testing")]
            shard_cost: None,
        }
    }

    /// The pass that the entry `name` of a pipeline makes, with the options in `values` (the knobs
    /// `logic_opt.zeros`, `logic_opt.resub_cut`, `logic_opt.resub_steps` and
    /// `logic_opt.conflicts`, each read only by the pass that has it, so an option that the pass
    /// does not have stays unread). The stage and the IR-text host both make their passes here, so
    /// an entry without an option has the one default of the registered knob.
    ///
    /// # Errors
    /// `SYN0925` for a name that is no pass of the script and for a knob whose value is missing,
    /// of another type or out of the range of the port.
    pub fn from_knobs(name: &str, values: &KnobValues) -> Result<LogicCommand, Diagnostic> {
        let bad = |what: String| Diagnostic::new(SYN0925, format!("the pass `{name}`: {what}"));
        let flag = |knob: &str| match values.get(knob) {
            Some(KnobValue::Bool(b)) => Ok(*b),
            other => Err(bad(format!(
                "the knob `{knob}` is {other:?}, not true or false"
            ))),
        };
        let int = |knob: &str| match values.get(knob) {
            Some(KnobValue::Int(n)) => {
                u32::try_from(*n).map_err(|_| bad(format!("the knob `{knob}` is {n}, not a count")))
            }
            other => Err(bad(format!(
                "the knob `{knob}` is {other:?}, not an integer"
            ))),
        };
        let mut resub = (0, 0);
        let command = match name {
            "balance" => ScriptCommand::Balance,
            "rewrite" if flag("logic_opt.zeros")? => ScriptCommand::RewriteZ,
            "rewrite" => ScriptCommand::Rewrite,
            "refactor" if flag("logic_opt.zeros")? => ScriptCommand::RefactorZ,
            "refactor" => ScriptCommand::Refactor,
            "resub" => {
                resub = (int("logic_opt.resub_cut")?, int("logic_opt.resub_steps")?);
                ScriptCommand::Resub
            }
            "fraig" => match int("logic_opt.conflicts")? {
                0 => {
                    return Err(bad(
                        "the knob `logic_opt.conflicts` is at least 1".to_owned()
                    ));
                }
                c => ScriptCommand::Fraig {
                    conflicts: u64::from(c),
                },
            },
            "dc2" => ScriptCommand::Dc2,
            "fx" => match int("logic_opt.fx_rounds")? {
                0 => {
                    return Err(bad(
                        "the knob `logic_opt.fx_rounds` is at least 1".to_owned()
                    ));
                }
                rounds => ScriptCommand::Fx {
                    rounds,
                    dc_conflicts: if flag("logic_opt.fx_dc")? {
                        Some(u64::from(int("logic_opt.fx_dc_conflicts")?))
                    } else {
                        None
                    },
                },
            },
            other => {
                return Err(bad(format!(
                    "`{other}` is no pass of the logic optimisation"
                )));
            }
        };
        let mut pass = LogicCommand::new(command);
        if command == ScriptCommand::Resub {
            pass.resub = resub;
        }
        Ok(pass)
    }

    /// The pass whose `fraig` cuts the shards of the parallel sweep at `shard_cost` estimated
    /// cone nodes, so a small design has several shards in a round. Not a knob: a constructor of
    /// the tests.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn with_shard_cost(command: ScriptCommand, shard_cost: u64) -> LogicCommand {
        LogicCommand {
            shard_cost: Some(shard_cost),
            ..LogicCommand::new(command)
        }
    }

    /// The pass whose `balance` runs ABC `balance_in`, whose `rewrite`, `refactor` and `resub`
    /// (and their `-z` forms) run the serial loop of the port (ABC's visit order, its
    /// incremental cut store) and whose `fraig` runs the serial sweep: the reference of the
    /// parity rows and of the tests of the host and of the parallel sweep. Not a knob: a
    /// constructor of the tests.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn serial(command: ScriptCommand) -> LogicCommand {
        LogicCommand {
            serial: true,
            ..LogicCommand::new(command)
        }
    }

    /// The options of the port when the command runs on the driver host, none for a command
    /// that does not (or for the serial reference).
    fn hosted(&self) -> Option<Hosted> {
        #[cfg(feature = "testing")]
        if self.serial {
            return None;
        }
        match self.command {
            ScriptCommand::Rewrite => Some(Hosted::Rewrite(RewriteParams::default())),
            ScriptCommand::RewriteZ => Some(Hosted::Rewrite(RewriteParams {
                use_zeros: true,
                ..RewriteParams::default()
            })),
            ScriptCommand::Refactor => Some(Hosted::Refactor(RefactorParams::default())),
            ScriptCommand::RefactorZ => Some(Hosted::Refactor(RefactorParams::zeros())),
            ScriptCommand::Resub => {
                // `bad_resub` is the fault `-K 3`, which the options check refuses
                let k = if self.faults.bad_resub {
                    3
                } else {
                    self.resub.0
                };
                Some(Hosted::Resub(ResubParams::new(k, self.resub.1)))
            }
            _ => None,
        }
    }

    /// Runs `rewrite`, `refactor` or `resub` on the whole stored body of the module through the
    /// driver:
    /// one round from every gate, waves of roots in id order, the replacements applied in the
    /// order the driver resolves them. Gives back the session, checked for loops.
    fn run_host<'a>(
        &mut self,
        net: craft_logic::BitNet<&'a mut craft_bit::BitIr>,
        module: craft_bit::BModuleId,
        opened: craft_logic::OpenReport,
        hosted: Hosted,
        name: &str,
        env: &Env,
    ) -> Result<craft_logic::BitNet<&'a mut craft_bit::BitIr>, Diagnostic> {
        let first = |mut f: Vec<Diagnostic>| f.swap_remove(0);
        // `Abc_AigCleanup`, the first step of the command: the gates nothing reads go with their
        // cones (what a role holds stays). The scan of the ids is parallel; the deletions are serial
        // and the size of the dead cones.
        let mut net = net;
        Edit::cleanup(&mut net);
        // ABC's level rule: the reverse levels, kept current by every `replace` of the splice
        net.start_reverse_levels();
        let target = BitTarget::from_net(net, module, BitCfg::default(), opened).without_cuts();
        // `refactor` makes the cut of each root in its decision and keeps no store of cuts
        let mut target = match hosted {
            Hosted::Rewrite(_) => target.with_cut_bank(),
            Hosted::Refactor(_) | Hosted::Resub(_) => target,
        }
        .with_faults(self.faults.host);
        let completion_order = self.faults.completion_order;
        let out = match hosted {
            Hosted::Rewrite(params) => {
                let mut generator = RewriteGen::new(params);
                generator.completion_order = completion_order;
                let out = Self::round(&mut target, &generator, completion_order, env)?;
                self.report.cuts_bad += generator.cuts_bad();
                out
            }
            Hosted::Refactor(params) => {
                let mut generator = RefactorGen::new(params).map_err(|e| {
                    Diagnostic::new(
                        SYN0925,
                        format!(
                            "the command `{}` failed on module `{name}`: {e}",
                            self.command.text()
                        ),
                    )
                })?;
                generator.completion_order = completion_order;
                Self::round(&mut target, &generator, completion_order, env)?
            }
            Hosted::Resub(params) => {
                let mut generator = ResubGen::new(params).map_err(|e| {
                    Diagnostic::new(
                        SYN0925,
                        format!(
                            "the command `resub -K {} -N {}` failed on module `{name}`: {e}",
                            params.cut_max, params.steps_max
                        ),
                    )
                })?;
                generator.completion_order = completion_order;
                Self::round(&mut target, &generator, completion_order, env)?
            }
        };
        let rep = &mut self.report;
        rep.windows += out.windows as u64;
        rep.proposed += out.proposed as u64;
        rep.spliced += out.spliced as u64;
        rep.conflicts += out.conflicts as u64;
        rep.cycles += out.cycles as u64;
        rep.refused_at_splice += out.refused_at_splice as u64;
        if let Some(bank) = target.cut_bank() {
            rep.add_bank(bank.stats());
        }
        target.into_checked_net().map_err(first)
    }

    /// One round of `generator` on `target`. The fault `completion_order` runs the waves on the
    /// calling thread, where the order the decisions finish is the order of the wave, so a case is
    /// the same at any thread count.
    fn round<'a, G: craft_pass::rewrite::Generator<BitTarget<'a>>>(
        target: &mut BitTarget<'a>,
        generator: &G,
        completion_order: bool,
        env: &Env,
    ) -> Result<craft_pass::rewrite::RoundOut<u32>, Diagnostic> {
        let first = |mut f: Vec<Diagnostic>| f.swap_remove(0);
        let cfg = RoundCfg::default();
        if completion_order {
            craft_kernel::serial(|| run_round(target, generator, &env.live, None, &cfg))
        } else {
            run_round(target, generator, &env.live, None, &cfg)
        }
        .map_err(first)
    }

    /// The pass with the four-way multiplexer shapes of `lib` frozen (`logic_opt.keep_mux`).
    #[must_use]
    pub fn with_keep_mux(mut self, lib: std::sync::Arc<MatchLib>) -> LogicCommand {
        self.keep_mux = Some(lib);
        self
    }

    /// Freezes the nodes of the session that the command must leave alone (`craft_logic::frozen`).
    /// The gates of every region that has roles (arrays and arithmetic) and, with a library for
    /// `keep_mux`, the four-way multiplexer shapes are frozen for every command: the level rule
    /// of `rewrite`, `refactor` and `resub` is the one of ABC, the largest level of the whole
    /// body, so a marked adder, which is not on the deepest path, would be given the slack of the
    /// body and made deeper (a ripple of full adders). The classes the command honours are set
    /// first: only a node frozen for the command leaves the table of gates. The set is made again
    /// from the rows after each open, never carried over by raw id.
    ///
    /// Limit of the chain of commands: the next open of a module merges the duplicates that the
    /// guards of the command before left in it (a frozen reader that read a key which another gate
    /// held), and `freeze` makes the set again from the roles and marks, which the commit and the
    /// compaction keep. `logic_opt.keep_mux` is not read by `LogicCommand`: the shapes are frozen
    /// only when the caller gives the library to [`LogicCommand::with_keep_mux`].
    fn freeze<B>(&self, net: &mut BitNet<B>) -> Result<(), Diagnostic>
    where
        B: std::borrow::BorrowMut<craft_bit::BitIr> + Sync,
    {
        net.set_frozen_active(ACTIVE_SWEEP);
        if !self.faults.thaw {
            let classes = mark_classes(net.body().ir(), net.body().module());
            net.freeze_marks(&KernelPar, &classes);
            if let Some(lib) = &self.keep_mux {
                net.freeze_mux(&|tt| !lib.matches(tt, 6).is_empty())?;
            }
        }
        Ok(())
    }

    /// The description of the pass `balance`.
    pub const BALANCE: PassMeta = command_meta!(
        "balance",
        "Balance the AND trees of the stored body, keeping the sharing (one serial walk)"
    )
    .with_repeatable();

    /// The description of the pass `rewrite`: option `zeros` accepts replacements of equal size.
    pub const REWRITE: PassMeta = command_meta!(
        "rewrite",
        "Rewrite the 4-cuts of the stored body with the library of optimal structures"
    )
    .with_options(&[("zeros", "logic_opt.zeros")])
    .with_repeatable();

    /// The description of the pass `refactor`: option `zeros` accepts replacements of equal size.
    pub const REFACTOR: PassMeta = command_meta!(
        "refactor",
        "Refactor the reconvergence-driven cuts of the stored body"
    )
    .with_options(&[("zeros", "logic_opt.zeros")])
    .with_repeatable();

    /// The description of the pass `resub`: options `k` (leaves of the cut) and `n` (nodes added).
    pub const RESUB: PassMeta = command_meta!(
        "resub",
        "Resubstitute each node of the stored body by divisors of its cut"
    )
    .with_options(&[("k", "logic_opt.resub_cut"), ("n", "logic_opt.resub_steps")])
    .with_repeatable();

    /// The description of the pass `fraig`: option `conflicts` bounds the proof at a node.
    pub const FRAIG: PassMeta = command_meta!(
        "fraig",
        "Merge the nodes of the stored body that SAT sweeping proves equal"
    )
    .with_options(&[("conflicts", "logic_opt.conflicts")])
    .with_repeatable();

    /// The description of the pass `dc2`.
    pub const DC2: PassMeta = command_meta!(
        "dc2",
        "Heavy DAG-aware rewriting of the stored body, by unit of region tag and component"
    )
    .with_repeatable();

    /// The description of the pass `fx`: option `rounds` bounds the rounds of a unit.
    pub const FX: PassMeta = command_meta!(
        "fx",
        "Cover the logic without a region tag by cuts of four inputs for area and extract the common divisors of the nodes, by unit"
    )
    .with_options(&[
        ("rounds", "logic_opt.fx_rounds"),
        ("dc", "logic_opt.fx_dc"),
        ("dc_conflicts", "logic_opt.fx_dc_conflicts"),
    ])
    .with_repeatable();

    /// The description of [`ScriptCommand::LateCofactor`] as the body of the pass
    /// `late_cofactor`; the pass that a pipeline names is `sc_opt::late_cofactor::LateCofactor`,
    /// which makes the times with a trial map and runs this body.
    pub const LATE_COFACTOR: PassMeta = command_meta!(
        "late_cofactor",
        "Cofactor the late roots of the stored body on their late signal, on given times"
    );

    /// The passes of the script, in the order of the table of names.
    pub const METAS: [PassMeta; 7] = [
        LogicCommand::BALANCE,
        LogicCommand::REWRITE,
        LogicCommand::REFACTOR,
        LogicCommand::RESUB,
        LogicCommand::FRAIG,
        LogicCommand::DC2,
        LogicCommand::FX,
    ];

    /// The description of the pass that runs `command`.
    #[must_use]
    pub const fn meta_of(command: ScriptCommand) -> PassMeta {
        match command {
            ScriptCommand::Balance => LogicCommand::BALANCE,
            ScriptCommand::Rewrite | ScriptCommand::RewriteZ => LogicCommand::REWRITE,
            ScriptCommand::Refactor | ScriptCommand::RefactorZ => LogicCommand::REFACTOR,
            ScriptCommand::Resub => LogicCommand::RESUB,
            ScriptCommand::Fraig { .. } => LogicCommand::FRAIG,
            ScriptCommand::Dc2 => LogicCommand::DC2,
            ScriptCommand::Fx { .. } => LogicCommand::FX,
            ScriptCommand::LateCofactor(_) => LogicCommand::LATE_COFACTOR,
        }
    }

    /// The pass with the cut of `resub` at `k` leaves and `n` new nodes (the options `k` and
    /// `n`; the `resub -K 6 -N 2` of the script of ABC for a pass made by [`LogicCommand::new`]).
    #[must_use]
    pub fn with_resub(mut self, k: u32, n: u32) -> LogicCommand {
        self.resub = (k, n);
        self
    }

    /// The check that goes with the pass (the fault `PairById` is a fault of the check).
    #[must_use]
    pub fn check(&self) -> CompactionRefinement {
        CompactionRefinement {
            pair_by_id: self.faults.pair_by_id,
        }
    }

    /// The note `SYN0924` for `dropped` roles that the commit of module `module` dropped, none
    /// for 0 (and none under the fault `silent_roles_dropped`).
    #[must_use]
    pub fn dropped_note(&self, module: &str, dropped: u32) -> Option<Diagnostic> {
        if dropped == 0 || self.faults.silent_roles_dropped {
            return None;
        }
        Some(Diagnostic::new(
            SYN0924,
            format!(
                "the command `{}` dropped {dropped} {} of arithmetic regions in module `{module}` at its commit",
                self.command.text(),
                if dropped == 1 { "role" } else { "roles" },
            ),
        ))
    }

    /// Runs the command on the session `net` of module `module`. The error of a cancelled job
    /// or an exhausted budget is returned as it is; a sweep that stops with pairs pending is `SYN0927`; any other error is `SYN0925`.
    fn run_command<S: Storage + Sync>(
        &self,
        net: &mut S,
        module: &str,
        job: &Job,
    ) -> Result<CommandStats, Diagnostic> {
        let text = if self.command == ScriptCommand::Resub {
            let k = if self.faults.bad_resub {
                3
            } else {
                self.resub.0
            };
            format!("resub -K {k} -N {}", self.resub.1)
        } else {
            self.command.text().to_owned()
        };
        let failed = |e: &dyn std::fmt::Display| {
            Diagnostic::new(
                SYN0925,
                format!("the command `{text}` failed on module `{module}`: {e}"),
            )
        };
        match self.command {
            // `Abc_NtkBalance`; the serial reference runs the same code
            ScriptCommand::Balance => command_in(net, &text)
                .map(|()| CommandStats::default())
                .map_err(|e| failed(&e)),
            ScriptCommand::Fraig { conflicts } => {
                // The parallel sweep; the serial reference only under `testing`.
                #[cfg(feature = "testing")]
                let ran = if self.serial {
                    fraig_script_in(net, conflicts, job).map(|()| None)
                } else if let Some(cost) = self.shard_cost {
                    par_fraig_script_with(net, conflicts, cost, job).map(Some)
                } else {
                    par_fraig_script_in(net, conflicts, job).map(Some)
                };
                #[cfg(not(feature = "testing"))]
                let ran = par_fraig_script_in(net, conflicts, job).map(Some);
                ran.map(|sweep| CommandStats {
                    sweep,
                    ..CommandStats::default()
                })
                .map_err(|e| match e {
                    ScriptError::Sweep(SweepError::Job(d)) => d,
                    ScriptError::Sweep(SweepError::Stalled(m)) => Diagnostic::new(
                        SYN0927,
                        format!("the command `{text}` stopped on module `{module}`: {m}"),
                    ),
                    ScriptError::Sweep(e) => failed(&e),
                    ScriptError::Commands(e) | ScriptError::Answer(e) => failed(&e),
                })
            }
            ScriptCommand::Dc2 => {
                // The units; the whole-session run only under `testing`.
                #[cfg(feature = "testing")]
                if self.serial {
                    dc2_in(net, Dc2Params::default());
                    return Ok(CommandStats::default());
                }
                par_dc2_in(net, Dc2Params::default(), job)
                    .map(|units| CommandStats {
                        units: Some(units),
                        area: None,
                        sweep: None,
                        late: None,
                    })
                    .map_err(|e| match e {
                        Dc2Error::Job(d) => d,
                        e @ Dc2Error::Unit { .. } => failed(&e),
                    })
            }
            ScriptCommand::Fx {
                rounds,
                dc_conflicts,
            } => {
                let dc = dc_conflicts.map(|conflicts| DcParams {
                    conflicts,
                    ..DcParams::default()
                });
                par_area_extract_in(net, AreaExtractParams { rounds, dc }, job)
                    .map(|area| CommandStats {
                        units: Some(area.units.clone()),
                        area: Some(area),
                        sweep: None,
                        late: None,
                    })
                    .map_err(|e| match e {
                        Dc2Error::Job(d) => d,
                        e @ Dc2Error::Unit { .. } => failed(&e),
                    })
            }
            // run by `run`, which has the times of the module
            ScriptCommand::LateCofactor(_) => Ok(CommandStats::default()),
            _ => command_in(net, &text)
                .map(|()| CommandStats::default())
                .map_err(|e| failed(&e)),
        }
    }
}

impl Pass<BitSubject> for LogicCommand {
    type Evidence = Renumbering;

    fn meta(&self) -> PassMeta {
        LogicCommand::meta_of(self.command)
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<Renumbering, Diagnostic> {
        let _phase = env.live.phase_nth(self.meta().name, self.occurrence);
        self.report = StepReport::default();
        let mut maps: Renumbering = Vec::new();
        let mut lost: Vec<DpRegionId> = Vec::new();
        for m in subject.ir.modules() {
            env.job.check()?;
            let name = subject.ir.module_name(m).to_owned();
            let (mut net, open) =
                BitNet::open_with(&mut subject.ir, m, &KernelPar, self.faults.session)?;
            self.freeze(&mut net)?;
            let net = if let Some(hosted) = self.hosted() {
                self.run_host(net, m, open, hosted, &name, env)?
            } else {
                let mut ran = self.run_command(&mut net, &name, &env.job)?;
                if let ScriptCommand::LateCofactor(p) = self.command
                    && let Some(all) = self.late_times.clone()
                    && let Some(t) = all.module(m)
                {
                    ran.late = Some(late_in_module(&mut net, p, &all, t, &name, &env.job)?);
                }
                let r = &mut self.report;
                if let Some(d) = ran.units {
                    r.units += u64::from(d.units);
                    r.unit_gates += d.gates;
                    r.largest_unit = r.largest_unit.max(u64::from(d.largest));
                    r.units_retried += u64::from(d.retried);
                }
                if let Some(w) = ran.sweep {
                    r.sweep_rounds += u64::from(w.rounds);
                    r.sweep_shards += u64::from(w.shards);
                    r.sweep_candidates += u64::from(w.sweep.candidates);
                    r.sweep_sat_calls += u64::from(w.sweep.sat_calls);
                    r.sweep_proved += u64::from(w.sweep.proved);
                    r.sweep_disproved += u64::from(w.sweep.disproved);
                    r.sweep_open += u64::from(w.sweep.open);
                    r.sweep_structural += u64::from(w.sweep.structural);
                    r.sweep_flushes += u64::from(w.flushes);
                    r.sweep_settles += w.settles;
                    r.sweep_local_checks += u64::from(w.local_checks);
                    r.sweep_cone_nodes += w.cone_nodes;
                    r.sweep_cex_walk += w.cex_walk;
                    r.sweep_conflicts += w.conflicts;
                    r.sweep_propagations += w.propagations;
                }
                if let Some(l) = ran.late {
                    // A module none of whose late nodes is a root gets no note: nothing was
                    // tried there (the pass in `sc-opt` says so once, `SYN0942`).
                    if l.roots > 0 || self.faults.late_zero_root_note {
                        r.notes.push(late_note(&name, &l));
                    }
                    r.late = r.late.plus(&l);
                }
                if let Some(a) = ran.area {
                    r.fx_rounds_kept += a.rounds_kept;
                    r.fx_rounds_dropped += a.rounds_dropped;
                    r.fx_cover_nodes += a.cover_nodes;
                    r.fx_divisors += a.divisors;
                    r.fx_ands_before += a.ands_before;
                    r.fx_ands_after += a.ands_after;
                    r.fx_dc_nodes += a.dc.nodes;
                    r.fx_dc_changed += a.dc.changed;
                    r.fx_dc_freed += a.dc.freed;
                    r.fx_dc_calls += a.dc.calls;
                    r.fx_dc_open += a.dc.open;
                    r.fx_dc_proved_again += a.dc.proved_again;
                    r.fx_dc_dropped += a.dc.dropped;
                }
                net
            };
            let no_hook = self.faults.no_hook;
            let (_, done, (map, prune)) = net.commit_compact_hooked(&KernelPar, |ir, m| {
                Ok(if no_hook {
                    ModulePrune::default()
                } else {
                    prune_module(ir, m)
                })
            })?;
            let dropped = self.dropped_note(&name, done.roles_dropped);
            let r = &mut self.report;
            r.modules += 1;
            r.notes
                .extend(prune_notes_of(&prune.outputs, &prune.operands));
            r.roles_dropped += u64::from(done.roles_dropped);
            r.notes.extend(dropped);
            r.rows_dropped += u64::from(map.dropped());
            r.rows_moved += u64::from(map.moved());
            lost.extend(prune.lost);
            if !self.faults.map_not_kept {
                maps.push((m, map));
            }
        }
        lost.sort_unstable();
        lost.dedup();
        self.report.lost = lost;
        Ok(maps)
    }
}

/// What a script of commands did.
#[derive(Clone, Debug, Default)]
pub struct ScriptReport {
    /// The notes of every command, in command order and module order inside one.
    pub notes: Vec<Diagnostic>,
    /// The regions that were lost by any command, sorted: the caller dissolves them once, at the
    /// end of its run, in its transaction.
    pub lost: Vec<DpRegionId>,
    /// The report of each command.
    pub steps: Vec<StepReport>,
}

/// [`run_script`] that fills `out` as it goes, so that the commands before a failed one are in
/// `out` (they ran, were checked and cleared their roles) when it returns the error.
///
/// # Errors
/// The error of the runner or of the pass; the subject is as it was before the failed command.
pub fn run_script_into(
    env: &mut Env,
    subject: &mut BitSubject,
    commands: &[ScriptCommand],
    faults: StepFaults,
    out: &mut ScriptReport,
) -> Result<(), Diagnostic> {
    run_script_with(env, subject, commands, faults, out, LogicCommand::new)
}

/// [`run_script_into`] with the serial loop of the port for `rewrite` (the reference of the
/// tests of the driver host).
///
/// # Errors
/// As [`run_script_into`].
#[cfg(feature = "testing")]
pub fn run_script_serial(
    env: &mut Env,
    subject: &mut BitSubject,
    commands: &[ScriptCommand],
    faults: StepFaults,
) -> Result<ScriptReport, Diagnostic> {
    let mut out = ScriptReport::default();
    run_script_with(
        env,
        subject,
        commands,
        faults,
        &mut out,
        LogicCommand::serial,
    )?;
    Ok(out)
}

fn run_script_with(
    env: &mut Env,
    subject: &mut BitSubject,
    commands: &[ScriptCommand],
    faults: StepFaults,
    out: &mut ScriptReport,
    make: fn(ScriptCommand) -> LogicCommand,
) -> Result<(), Diagnostic> {
    // The occurrence of a command counts the commands of the same pass before it (`rewrite -z`
    // is the pass `rewrite`), as the stage does: the phase and the metric keys carry it.
    let mut seen: std::collections::BTreeMap<&'static str, u32> = std::collections::BTreeMap::new();
    for &c in commands {
        let n = seen.entry(LogicCommand::meta_of(c).name).or_insert(0);
        let occurrence = *n;
        *n += 1;
        let mut pass = make(c);
        pass.faults = faults;
        pass.occurrence = occurrence;
        let check = pass.check();
        run_pass_at(env, occurrence, &mut pass, subject, &check)?;
        out.notes.extend(pass.report.notes.iter().cloned());
        out.lost.extend(pass.report.lost.iter().copied());
        out.lost.sort_unstable();
        out.lost.dedup();
        out.steps.push(pass.report);
    }
    Ok(())
}

/// Runs `commands` one after the other, each as its own pass through the runner with its check
/// (`run_pass_at`; the occurrence of a command counts the commands of the same pass before it, as
/// in the stage), and returns the notes and the lost regions to the caller: nothing emits the
/// notes or dissolves the regions here.
///
/// # Errors
/// The error of the runner or of the pass (use [`run_script_into`] to keep the report of the
/// commands before it).
pub fn run_script(
    env: &mut Env,
    subject: &mut BitSubject,
    commands: &[ScriptCommand],
    faults: StepFaults,
) -> Result<ScriptReport, Diagnostic> {
    let mut out = ScriptReport::default();
    run_script_into(env, subject, commands, faults, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::LateTimes;

    fn times(tree_gain: f64, stage_fs: i64) -> LateTimes {
        LateTimes {
            unit_fs: 10_000,
            tree_gain,
            stage_fs,
            ..LateTimes::default()
        }
    }

    /// The charge of a select signal is the stage count of the ideal tree at the stage gain
    /// (no stage up to the gain, one up to its square, two up to its cube) times the stage
    /// delay in gate units, rounded to the nearest; a gain of 1 or less charges nothing.
    #[test]
    fn the_charge_of_a_select_signal_is_the_stages_of_the_ideal_tree_in_gate_units() {
        let t = times(4.0, 10_000);
        let got: Vec<u32> = [1, 4, 5, 16, 17, 64, 65]
            .iter()
            .map(|&r| t.select_charge(r))
            .collect();
        assert_eq!(got, [0, 0, 1, 1, 2, 2, 3]);
        // a stage of 1.4 gate units: one stage is 1 unit, two are 3 (2.8 rounded)
        let slow = times(4.0, 14_000);
        assert_eq!(slow.select_charge(16), 1);
        assert_eq!(slow.select_charge(17), 3);
        // a stage of 0.4 gate units: one stage rounds to nothing, two to one unit
        let fast = times(4.0, 4_000);
        assert_eq!(fast.select_charge(16), 0);
        assert_eq!(fast.select_charge(17), 1);
        assert_eq!(times(1.0, 10_000).select_charge(1000), 0);
        assert_eq!(times(f64::NAN, 10_000).select_charge(1000), 0);
    }
}
