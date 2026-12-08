//! One command of the logic optimisation script as a pass on the stored body.
//!
//! [`LogicCommand`] runs one command (`balance`, `rewrite [-z]`, `refactor [-z]`,
//! `resub -K 6 -N 2`, `&get -n; &fraig -x`, `&dc2`) of the script of [`sc_logic::recipe`] on a
//! session of each module of the stored Bit IR (`sc_logic::BitNet`), and ends with one commit
//! that compacts the module: the dead rows go and the live rows are numbered in session order.
//!
//! The serial reference mode of the optimisation stays one session for the whole script
//! (`script_in`): after a reopen the reader lists of a node come in another order (the lists of
//! a session are in the order of the edits, a reopen builds them again by the id of the reader),
//! and `Aux::ghosts` and the `abc_id` numbers of ABC are lost, so a chain of per-command passes
//! gives the same answer as one session on every recorded row (the test
//! `reopen_chain_equals_one_session_on_every_recorded_row` of `sc-logic`) and not the same
//! network node for node.
//!
//! **Which `balance`.** The command `balance` of this pass is the port of the cut-based balancing
//! of mockturtle (`sc_logic::mt_balance`, on the whole body, by level in parallel). The scripts of
//! the stage `logic_opt` (`command_in`, `RECIPE_A_COMMANDS`, `script_in`) still run the serial
//! `balance` of ABC (`balance_in`), which is also what `LogicCommand::serial` runs under the
//! feature `testing`.
//!
//! **The prune.** The compaction takes out the roles of outputs on a row that goes and refuses
//! any other role on one. The pass hands `commit_compact_hooked` the hook [`prune_module`], which
//! runs on the cloned value between the write of the session and the compaction: it takes out
//! the roles of unread outputs and operand bits and the roles of the regions that lost an input,
//! and returns the regions that are lost. The cost follows the regions of the module. The notes
//! of the roles (`SYN0918`, `SYN0921`, `SYN0923`, and `SYN0924` for the roles that the commit
//! dropped, which is none while the session pins every node that holds a role) are in
//! [`StepReport::notes`], in module order. Nothing here emits them or dissolves
//! [`StepReport::lost`]: [`run_script`] returns both to its caller, and no stage calls it yet.
//!
//! **The check.** The evidence of a run is the `sc_bit::NodeMap` of each module, in module
//! order; the check [`CompactionRefinement`] pairs the leaves of the cut through it.
//!
//! **Cost.** Flat is the only supported mode, so the stored body is one module and the pass is
//! one session on it; the open, the commit and the compaction are parallel inside it
//! (`KernelPar`) and the result is the same at any thread count. `balance` is parallel by level
//! (its replay is the serial part, see `sc_logic::mt_balance`); `rewrite`, `refactor` and `resub`
//! run on the driver host, `fraig` runs the parallel sweep and `dc2` runs per unit of region tag
//! and connected component (`sc_logic::dc2_units`; the serial write back and the largest unit are
//! its serial part). A design with several modules (a hierarchical
//! block, later) is done module after module: a stated departure from "parallel by default",
//! whose cost grows with the module count; the memory is that of the largest module, never of
//! the design. The parts of the peak (session arrays, the columns the commit writes, the copy the
//! runner keeps for the undo, the compaction lists, the cut store of `rewrite`) are measured on
//! the page "Logic optimisation" (`logic_command_parts`).

use sc_api::diag::Diagnostic;
use sc_core::id::DpRegionId;
use sc_kernel::{Env, Job};
use sc_logic::dar::Dc2Params;
#[cfg(feature = "testing")]
use sc_logic::dar::dc2_in;
use sc_logic::dc2_units::{Dc2Error, Dc2Stats, par_dc2_in};
use sc_logic::frozen::{ACTIVE_EDIT, ACTIVE_SWEEP, EDIT, SWEEP};
use sc_logic::mt_balance::{MtBalanceParams, mt_balance_in};
#[cfg(feature = "testing")]
use sc_logic::recipe::fraig_script_in;
#[cfg(feature = "testing")]
use sc_logic::recipe::par_fraig_script_with;
use sc_logic::recipe::{RECIPE_A_COMMANDS, ScriptError, command_in, par_fraig_script_in};
use sc_logic::refactor::RefactorParams;
use sc_logic::resub::ResubParams;
use sc_logic::rwr::RewriteParams;
use sc_logic::{AigOps, BitNet, Edit, Faults, KernelPar, Storage, SweepError};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta, run_pass_at};

use crate::arith::{ModulePrune, prune_module, prune_notes_of};
use crate::codes::{SYN0924, SYN0925, SYN0927};
use crate::dce::BitSubject;
use crate::matchlib::MatchLib;
use crate::rewrite::{
    BitCfg, BitFaults, BitTarget, CompactionRefinement, RefactorGen, Renumbering, ResubGen,
    RewriteGen,
};
use sc_pass::rewrite::{RoundCfg, run_round};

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
}

impl ScriptCommand {
    /// Every command, in the order of the table of names; `conflicts` is the budget of `fraig`.
    #[must_use]
    pub fn each(conflicts: u64) -> [ScriptCommand; 8] {
        [
            ScriptCommand::Balance,
            ScriptCommand::Rewrite,
            ScriptCommand::RewriteZ,
            ScriptCommand::Refactor,
            ScriptCommand::RefactorZ,
            ScriptCommand::Resub,
            ScriptCommand::Fraig { conflicts },
            ScriptCommand::Dc2,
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
pub enum StepFault {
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
    /// `balance` keeps the candidate with the later arrival time.
    BalanceKeepsWorse,
    /// `balance` stores the results of the nodes of a level in the order the tasks may finish.
    BalanceResultsUnordered,
    /// The first shard of each round of the parallel sweep runs with a budget of 0 conflicts.
    SweepBudgetDropped,
    /// A unit of `dc2` may hold gates of several region tags.
    Dc2UnitCrossesTag,
    /// `dc2` writes the answers of its units back in the order the units finish (the small ones
    /// first), not in unit order.
    Dc2UnitsInCompletionOrder,
    /// `dc2` drops a unit that an earlier write made stale, instead of running it again.
    Dc2StaleUnitNotRetried,
    /// The refactoring of `dc2` marks the nodes a replacement frees by the cone alone, also in a
    /// window of 12 leaves or fewer.
    DarRefactorMarksMffcOnly,
}

impl StepFault {
    /// Every fault, in a fixed order.
    pub const ALL: [StepFault; 12] = [
        StepFault::PairById,
        StepFault::SkipLeafAlive,
        StepFault::SkipDivisorAlive,
        StepFault::SkipReprice,
        StepFault::CompletionOrder,
        StepFault::BalanceKeepsWorse,
        StepFault::BalanceResultsUnordered,
        StepFault::SweepBudgetDropped,
        StepFault::Dc2UnitCrossesTag,
        StepFault::Dc2UnitsInCompletionOrder,
        StepFault::Dc2StaleUnitNotRetried,
        StepFault::DarRefactorMarksMffcOnly,
    ];

    /// The name of the fault as the `MUTATE:` line of a case writes it after `logic_command.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            StepFault::PairById => "pair_by_id",
            StepFault::SkipLeafAlive => "skip_leaf_alive",
            StepFault::SkipDivisorAlive => "skip_divisor_alive",
            StepFault::SkipReprice => "skip_reprice",
            StepFault::CompletionOrder => "completion_order",
            StepFault::BalanceKeepsWorse => "balance_keeps_worse",
            StepFault::BalanceResultsUnordered => "balance_results_unordered",
            StepFault::SweepBudgetDropped => "sweep_budget_dropped",
            StepFault::Dc2UnitCrossesTag => "dc2_unit_crosses_tag",
            StepFault::Dc2UnitsInCompletionOrder => "dc2_units_in_completion_order",
            StepFault::Dc2StaleUnitNotRetried => "dc2_stale_unit_not_retried",
            StepFault::DarRefactorMarksMffcOnly => "dar_refactor_marks_mffc_only",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<StepFault> {
        StepFault::ALL.into_iter().find(|f| f.name() == name)
    }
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
    /// The check pairs the leaves by their raw ids and not through the map ([`StepFault`]).
    pub pair_by_id: bool,
    /// The commit has no prune hook: a role left on a row that goes is refused (`BIT0126`).
    pub no_hook: bool,
    /// The roles that the commit dropped are not noted.
    pub silent_roles_dropped: bool,
    /// The pass does not keep the map of a module as evidence.
    pub map_not_kept: bool,
    /// `resub` runs with `-K 3`, which the port refuses (`SYN0925`).
    pub bad_resub: bool,
    /// The faults of the session (`sc_logic::Faults`), on from the open of each module.
    pub session: Faults,
    /// No node is frozen (the guards of `sc_logic::frozen` are off).
    pub thaw: bool,
    /// The gates of the regions that have roles all get the class of the array regions, so every
    /// command leaves them alone.
    pub arith_as_edit: bool,
    /// The faults of the splice of the driver host (`rewrite`).
    pub host: BitFaults,
    /// The driver host applies a wave in the order its decisions finish.
    pub completion_order: bool,
}

impl From<StepFault> for StepFaults {
    fn from(f: StepFault) -> StepFaults {
        match f {
            StepFault::PairById => StepFaults {
                pair_by_id: true,
                ..StepFaults::default()
            },
            StepFault::SkipLeafAlive => StepFaults {
                host: BitFaults {
                    skip_leaf_alive: true,
                    ..BitFaults::default()
                },
                ..StepFaults::default()
            },
            StepFault::SkipDivisorAlive => StepFaults {
                host: BitFaults {
                    skip_divisor_alive: true,
                    ..BitFaults::default()
                },
                ..StepFaults::default()
            },
            StepFault::SkipReprice => StepFaults {
                host: BitFaults {
                    skip_reprice: true,
                    ..BitFaults::default()
                },
                ..StepFaults::default()
            },
            StepFault::CompletionOrder => StepFaults {
                completion_order: true,
                ..StepFaults::default()
            },
            StepFault::BalanceKeepsWorse => StepFaults {
                session: Faults {
                    mt_balance_keeps_worse: true,
                    ..Faults::default()
                },
                ..StepFaults::default()
            },
            StepFault::BalanceResultsUnordered => StepFaults {
                session: Faults {
                    mt_balance_results_unordered: true,
                    ..Faults::default()
                },
                ..StepFaults::default()
            },
            StepFault::SweepBudgetDropped => StepFaults {
                session: Faults {
                    par_sweep_first_shard_unbudgeted: true,
                    ..Faults::default()
                },
                ..StepFaults::default()
            },
            StepFault::Dc2UnitCrossesTag => StepFaults {
                session: Faults {
                    dc2_unit_crosses_tag: true,
                    ..Faults::default()
                },
                ..StepFaults::default()
            },
            StepFault::Dc2UnitsInCompletionOrder => StepFaults {
                session: Faults {
                    dc2_units_completion_order: true,
                    ..Faults::default()
                },
                ..StepFaults::default()
            },
            StepFault::Dc2StaleUnitNotRetried => StepFaults {
                session: Faults {
                    dc2_stale_not_retried: true,
                    ..Faults::default()
                },
                ..StepFaults::default()
            },
            StepFault::DarRefactorMarksMffcOnly => StepFaults {
                session: Faults {
                    dar_refactor_marks_mffc_only: true,
                    ..Faults::default()
                },
                ..StepFaults::default()
            },
        }
    }
}

/// What a run of the pass did, summed over the modules.
#[derive(Clone, Debug, Default)]
pub struct StepReport {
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
    /// The cuts the host's decisions skipped for a leaf that was no longer alive.
    pub cuts_bad: u64,
    /// The units of `dc2` (0 for another command).
    pub units: u64,
    /// The gates of the largest unit of `dc2`: the serial unit of the command.
    pub largest_unit: u64,
    /// The gates in all the units of `dc2`.
    pub unit_gates: u64,
    /// The units of `dc2` that an earlier write made stale and a later round ran again.
    pub units_retried: u64,
}

/// The frozen class of each region of module `m` that has roles, as (region tag, class) ascending
/// by tag: a region with an `RData` role (the read of an array) is [`EDIT`], any other [`SWEEP`]
/// (`arith_as_edit`, a test fault, makes them all [`EDIT`]). The cost follows the regions of the
/// module.
pub(crate) fn mark_classes(
    ir: &sc_bit::BitIr,
    m: sc_bit::BModuleId,
    arith_as_edit: bool,
) -> Vec<(u32, u8)> {
    let mut v: Vec<(u32, u8)> = ir
        .arith_regions_of(m)
        .filter(|(_, ports)| !ports.is_empty())
        .map(|(r, ports)| {
            let array = ports.iter().any(|p| matches!(p.0, sc_db::Role::RData(_)));
            (
                sc_bit::hash::tag_of(Some(r)),
                if array || arith_as_edit { EDIT } else { SWEEP },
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

/// One command of the script on the stored body of every module, with a compaction at the end.
#[derive(Debug)]
pub struct LogicCommand {
    /// The command.
    pub command: ScriptCommand,
    /// Test-only faults.
    pub faults: StepFaults,
    /// What the last run did.
    pub report: StepReport,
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

impl LogicCommand {
    /// The pass for `command`.
    #[must_use]
    pub fn new(command: ScriptCommand) -> LogicCommand {
        LogicCommand {
            command,
            faults: StepFaults::default(),
            report: StepReport::default(),
            keep_mux: None,
            #[cfg(feature = "testing")]
            serial: false,
            #[cfg(feature = "testing")]
            shard_cost: None,
        }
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
                let k = if self.faults.bad_resub { 3 } else { 6 };
                Some(Hosted::Resub(ResubParams::new(k, 2)))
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
        net: sc_logic::BitNet<&'a mut sc_bit::BitIr>,
        module: sc_bit::BModuleId,
        opened: sc_logic::OpenReport,
        hosted: Hosted,
        name: &str,
        env: &Env,
    ) -> Result<sc_logic::BitNet<&'a mut sc_bit::BitIr>, Diagnostic> {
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
            Hosted::Rewrite(_) => target.with_cut_bank().map_err(first)?,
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
        target.into_checked_net().map_err(first)
    }

    /// One round of `generator` on `target`. The fault `completion_order` runs the waves on the
    /// calling thread, where the order the decisions finish is the order of the wave, so a case is
    /// the same at any thread count.
    fn round<'a, G: sc_pass::rewrite::Generator<BitTarget<'a>>>(
        target: &mut BitTarget<'a>,
        generator: &G,
        completion_order: bool,
        env: &Env,
    ) -> Result<sc_pass::rewrite::RoundOut<u32>, Diagnostic> {
        let first = |mut f: Vec<Diagnostic>| f.swap_remove(0);
        let cfg = RoundCfg::default();
        if completion_order {
            sc_kernel::serial(|| run_round(target, generator, &env.live, None, &cfg))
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

    /// Freezes the nodes of the session that the command must leave alone (`sc_logic::frozen`).
    /// The gates of an array region (a region with an `RData` role) and, with a library for
    /// `keep_mux`, the four-way multiplexer shapes are frozen for every command; the gates of the
    /// other regions with roles only for the sweep and `dc2`, because a marked region runs the
    /// current script (`balance`, `rewrite`, `refactor`, `resub`) and no sweep and no `dc2`. The
    /// classes the command honours are set first: only a node frozen for the command leaves the
    /// table of gates. The set is made again from the rows after each open, never carried over by
    /// raw id.
    ///
    /// Limit of the chain of commands: the next open of a module merges the duplicates that the
    /// guards of the command before left in it (a frozen reader that read a key which another gate
    /// held), and `freeze` makes the set again from the roles and marks, which the commit and the
    /// compaction keep. `logic_opt.keep_mux` is not read by `LogicCommand`: the shapes are frozen
    /// only when the caller gives the library to [`LogicCommand::with_keep_mux`].
    fn freeze<B>(&self, net: &mut BitNet<B>) -> Result<(), Diagnostic>
    where
        B: std::borrow::BorrowMut<sc_bit::BitIr> + Sync,
    {
        net.set_frozen_active(match self.command {
            ScriptCommand::Fraig { .. } | ScriptCommand::Dc2 => ACTIVE_SWEEP,
            _ => ACTIVE_EDIT,
        });
        if !self.faults.thaw {
            let classes = mark_classes(
                net.body().ir(),
                net.body().module(),
                self.faults.arith_as_edit,
            );
            net.freeze_marks(&KernelPar, &classes);
            if let Some(lib) = &self.keep_mux {
                net.freeze_mux(&|tt| !lib.matches(tt, 6).is_empty())?;
            }
        }
        Ok(())
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "logic_command",
        "Run one command of the logic optimisation script on the stored body of each module and compact it",
        IrKind::Bit,
    )
    .with_phases(&["logic_command"])
    .with_codes(&["SYN0918", "SYN0921", "SYN0923", "SYN0924", "SYN0925", "SYN0927"])
    .with_repeatable()
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });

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
    ) -> Result<Option<Dc2Stats>, Diagnostic> {
        let text = if self.faults.bad_resub && self.command == ScriptCommand::Resub {
            "resub -K 3 -N 2"
        } else {
            self.command.text()
        };
        let failed = |e: &dyn std::fmt::Display| {
            Diagnostic::new(
                SYN0925,
                format!("the command `{text}` failed on module `{module}`: {e}"),
            )
        };
        match self.command {
            ScriptCommand::Balance => {
                #[cfg(feature = "testing")]
                if self.serial {
                    // the reference of the tests: `Abc_NtkBalance`, serial
                    return command_in(net, text).map(|()| None).map_err(|e| failed(&e));
                }
                mt_balance_in(net, MtBalanceParams::default()).map(|_| None)
            }
            ScriptCommand::Fraig { conflicts } => {
                // The parallel sweep; the serial reference only under `testing`.
                #[cfg(feature = "testing")]
                let ran = if self.serial {
                    fraig_script_in(net, conflicts, job)
                } else if let Some(cost) = self.shard_cost {
                    par_fraig_script_with(net, conflicts, cost, job).map(|_| ())
                } else {
                    par_fraig_script_in(net, conflicts, job).map(|_| ())
                };
                #[cfg(not(feature = "testing"))]
                let ran = par_fraig_script_in(net, conflicts, job).map(|_| ());
                ran.map(|()| None).map_err(|e| match e {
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
                    return Ok(None);
                }
                par_dc2_in(net, Dc2Params::default(), job)
                    .map(Some)
                    .map_err(|e| match e {
                        Dc2Error::Job(d) => d,
                        e @ Dc2Error::Unit { .. } => failed(&e),
                    })
            }
            _ => command_in(net, text).map(|()| None).map_err(|e| failed(&e)),
        }
    }
}

impl Pass<BitSubject> for LogicCommand {
    type Evidence = Renumbering;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<Renumbering, Diagnostic> {
        let _phase = env.live.phase("logic_command");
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
                if let Some(d) = self.run_command(&mut net, &name, &env.job)? {
                    let r = &mut self.report;
                    r.units += u64::from(d.units);
                    r.unit_gates += d.gates;
                    r.largest_unit = r.largest_unit.max(u64::from(d.largest));
                    r.units_retried += u64::from(d.retried);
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
    for (k, &c) in commands.iter().enumerate() {
        let mut pass = make(c);
        pass.faults = faults;
        let check = pass.check();
        run_pass_at(
            env,
            u32::try_from(k).unwrap_or(u32::MAX),
            &mut pass,
            subject,
            &check,
        )?;
        out.notes.extend(pass.report.notes.iter().cloned());
        out.lost.extend(pass.report.lost.iter().copied());
        out.lost.sort_unstable();
        out.lost.dedup();
        out.steps.push(pass.report);
    }
    Ok(())
}

/// Runs `commands` one after the other, each as its own pass through the runner with its check
/// (`run_pass_at`, the k-th command is occurrence k), and returns the notes and the lost regions
/// to the caller: nothing emits the notes or dissolves the regions here, and no stage calls it.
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
