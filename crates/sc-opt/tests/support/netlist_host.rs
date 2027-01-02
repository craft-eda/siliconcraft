//! The host of the netlist cases (`.sn`) of the passes of this crate: it reads the netlist
//! text, runs the pass `repair_design` on it through the runner of `craft-pass`
//! (`run_pass`, the way a pipeline runs a pass) and prints the result with the diagnostics.
//!
//! A `RUN:` line that starts with `netlist(` is a pipeline (`netlist(repair_design{legalize=true})`)
//! run by `sc_opt::host::run_netlist`, the code `pass.run` calls.
//! The `RUN:` line is `repair_design [<knob>=<value> ...] [serial] [legalize] [twice] [threads=<n>] [block=<module>]`:
//! `resize_block=<instance>` runs no pass but resizes that instance with the edit API;
//! `serial` runs one net per wave, `legalize` places the new cells, `twice` runs the pass again on its own result and prints the notes of the second run, `threads` is the pool size
//! (default 1). `run.self_check` is on.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobDef, KnobValue, Knobs as _};
use craft_db::Db;
use craft_kernel::Ctx;
use craft_lit::{Case, Failure, Outcome};
use craft_pass::{NoCheck, run_pass};
use sc_libbuild::netlist_text::NetlistText;
use sc_opt::RepairDesign;
use sc_opt::hooks::{
    BandFault, DrvFault, EditFault, EngineFault, Fault, HoldFault, JointFault, LogicalFault,
    RebufferFault, RecoverBuffersFault, RecoverFault, RemapFault, RemapUnitFault, RemoveFault,
    RestructureFault, SizeFault, TreesFault, TrialFault, arm, arm_remap,
};

#[path = "../../../sc-cmd-timing/tests/passes_support/function.rs"]
mod function;

fn failure(d: &Diagnostic) -> Failure {
    Failure {
        code: d.code().as_str().to_owned(),
        message: d.message.clone(),
        bad_request: false,
    }
}

fn bad_request(message: String) -> Failure {
    Failure {
        code: String::new(),
        message,
        bad_request: true,
    }
}

/// The knobs of the crates under test.
fn knob_defs() -> Vec<KnobDef> {
    let mut k = Vec::new();
    k.extend(sc_opt::OptKnobs::defs());
    k.extend(sc_opt::OptBufferKnobs::defs());
    k.extend(sc_opt::OptRepairDesignKnobs::defs());
    k.extend(sc_timing::TimingKnobs::defs());
    k.extend(sc_timing::WireKnobs::defs());
    k.extend(sc_timing::HfnKnobs::defs());
    k.extend(sc_synth::knobs::SynthKnobs::defs());
    k.extend(sc_synth::MapKnobs::defs());
    k.extend(sc_check::CheckKnobs::defs());
    k.extend(craft_sat::SatKnobs::defs());
    k.push(craft_kernel::backend_knob("sta"));
    k
}

fn knob_value(name: &str, default: &KnobValue, text: &str) -> Result<KnobValue, Failure> {
    let bad = || bad_request(format!("knob `{name}` has no value `{text}`"));
    Ok(match default {
        KnobValue::Bool(_) => KnobValue::Bool(text.parse().map_err(|_| bad())?),
        KnobValue::Int(_) => KnobValue::Int(text.parse().map_err(|_| bad())?),
        KnobValue::Float(_) => KnobValue::Float(text.parse().map_err(|_| bad())?),
        KnobValue::Str(_) => KnobValue::Str(text.to_owned()),
        _ => return Err(bad_request(format!("knob `{name}` is not a scalar"))),
    })
}

/// The fault of the remap rounds that a `MUTATE:` name is, which `arm_remap` arms.
fn remap_fault_of(name: &str) -> Option<RemapFault> {
    match name {
        "remap.corrupt_splices" => Some(RemapFault::CorruptSplices),
        "remap.band_of_slack" => Some(RemapFault::BandOfSlack),
        "remap.no_decompose" => Some(RemapFault::NoDecompose),
        "remap.no_contest" => Some(RemapFault::NoContest),
        "remap.no_tie_band" => Some(RemapFault::NoTieBand),
        "remap.no_widen" => Some(RemapFault::NoWiden),
        "remap.relax_to_latest" => Some(RemapFault::RelaxToLatest),
        "remap.cells_at_target_gain" => Some(RemapFault::CellsAtTargetGain),
        "remap.identity_incumbent" => Some(RemapFault::IdentityIncumbent),
        "remap.groups_in_range" => Some(RemapFault::GroupsInRange),
        "remap.range_no_width" => Some(RemapFault::RangeNoWidth),
        "remap.range_any_family" => Some(RemapFault::RangeAnyFamily),
        "remap.range_no_seeds" => Some(RemapFault::RangeNoSeeds),
        _ => None,
    }
}

/// The fault of the tree step that a `MUTATE:` name is.
fn trees_fault_of(name: &str) -> Option<TreesFault> {
    Some(match name {
        "trees.threshold_exclusive" => TreesFault::ThresholdExclusive,
        "trees.corner_placed" => TreesFault::CornerPlaced,
        "trees.stage_no_root" => TreesFault::StageNoRoot,
        "trees.stale_all" => TreesFault::StaleAll,
        "trees.no_cell_place_check" => TreesFault::NoCellPlaceCheck,
        "trees.no_port_place_check" => TreesFault::NoPortPlaceCheck,
        "trees.mode_drc_runs" => TreesFault::ModeDrcRuns,
        "trees.untimed_by_gain" => TreesFault::UntimedByGain,
        "trees.all_untimed" => TreesFault::AllUntimed,
        "trees.crit_not_selected" => TreesFault::CritNotSelected,
        "trees.crit_root_free" => TreesFault::CritRootFree,
        "trees.crit_band_of_slack" => TreesFault::CritBandOfSlack,
        "trees.crit_no_hold_out" => TreesFault::CritNoHoldOut,
        "trees.gain_not_selected" => TreesFault::GainNotSelected,
        "trees.gain_no_fanout" => TreesFault::GainNoFanout,
        "trees.gain_met_taken" => TreesFault::GainMetTaken,
        "trees.gain_no_fill" => TreesFault::GainNoFill,
        "trees.no_root_over_note" => TreesFault::NoRootOverNote,
        "trees.through_driver_moves" => TreesFault::ThroughDriverMoves,
        _ => return None,
    })
}

/// The fault of the restructuring that a `MUTATE:` name is.
fn restructure_fault_of(name: &str) -> Option<RestructureFault> {
    Some(match name {
        "restructure.corrupt_splices" => RestructureFault::CorruptSplices,
        "restructure.keep_without_gain" => RestructureFault::KeepWithoutGain,
        "restructure.start_when_met" => RestructureFault::StartWhenMet,
        "restructure.cells_unplaced" => RestructureFault::CellsUnplaced,
        "restructure.no_decompose" => RestructureFault::NoDecompose,
        "restructure.no_fallback" => RestructureFault::NoFallback,
        "restructure.buffers_no_gates" => RestructureFault::BuffersNoGates,
        "restructure.rules_unchecked" => RestructureFault::RulesUnchecked,
        "restructure.no_anchor" => RestructureFault::NoAnchor,
        "restructure.unbounded_regions" => RestructureFault::UnboundedRegions,
        "restructure.no_repair" => RestructureFault::NoRepair,
        "restructure.no_hold" => RestructureFault::NoHold,
        "restructure.uncovered_fails" => RestructureFault::UncoveredFails,
        "restructure.keep_undone_notes" => RestructureFault::KeepUndoneNotes,
        "restructure.no_die_clamp" => RestructureFault::NoDieClamp,
        "restructure.no_least_gain" => RestructureFault::NoLeastGain,
        "restructure.no_form_note" => RestructureFault::NoFormNote,
        "restructure.no_sop" => RestructureFault::NoSop,
        "restructure.cells_at_target_gain" => RestructureFault::CellsAtTargetGain,
        "restructure.new_cells_unsized" => RestructureFault::NewCellsUnsized,
        "restructure.no_region_judge" => RestructureFault::NoRegionJudge,
        "restructure.judge_worst_only" => RestructureFault::JudgeWorstOnly,
        "restructure.total_band_of_round" => RestructureFault::TotalBandOfRound,
        "restructure.worse_form_wins" => RestructureFault::WorseFormWins,
        "restructure.gates_by_name" => RestructureFault::GatesByName,
        "restructure.no_left_out_note" => RestructureFault::NoLeftOutNote,
        "restructure.notes_in_second_run" => RestructureFault::NotesInSecondRun,
        "restructure.library_first" => RestructureFault::LibraryFirst,
        "restructure.no_rules_again" => RestructureFault::NoRulesAgain,
        "restructure.second_judgement_replaces" => RestructureFault::SecondJudgementReplaces,
        "restructure.no_repair_rounds" => RestructureFault::NoRepairRounds,
        "restructure.repair_rounds_when_met" => RestructureFault::RepairRoundsWhenMet,
        "restructure.rounds_met_at_zero" => RestructureFault::RoundsMetAtZero,
        "restructure.repair_rounds_met_at_zero" => RestructureFault::RepairRoundsMetAtZero,
        "restructure.no_repair_round_limit" => RestructureFault::NoRepairRoundLimit,
        "restructure.repair_round_keeps_trees" => RestructureFault::RepairRoundKeepsTrees,
        "restructure.rebuffer_all_roots" => RestructureFault::RebufferAllRoots,
        "restructure.rebuffer_knob_bound" => RestructureFault::RebufferKnobBound,
        _ => return None,
    })
}

/// The fault of the area recovery that a `MUTATE:` name is.
fn recover_fault_of(name: &str) -> Option<RecoverFault> {
    Some(match name {
        "recover.smallest_member" => RecoverFault::SmallestMember,
        "recover.rules_unchecked" => RecoverFault::RulesUnchecked,
        "recover.slack_unchecked" => RecoverFault::SlackUnchecked,
        "recover.no_margin" => RecoverFault::NoMargin,
        "recover.budget_reset" => RecoverFault::BudgetReset,
        "recover.keep_worse" => RecoverFault::KeepWorse,
        "recover.no_retry" => RecoverFault::NoRetry,
        "recover.hold_unchecked" => RecoverFault::HoldUnchecked,
        "recover.fixed_goes" => RecoverFault::FixedGoes,
        "recover.clock_goes" => RecoverFault::ClockGoes,
        "recover.marked_goes" => RecoverFault::MarkedGoes,
        "recover.no_pass_limit" => RecoverFault::NoPassLimit,
        "recover.by_instance" => RecoverFault::ByInstance,
        "recover.judge_settled" => RecoverFault::JudgeSettled,
        "recover.retry_rules" => RecoverFault::RetryRules,
        "recover.one_size" => RecoverFault::OneSize,
        "recover.hold_floor_moves" => RecoverFault::HoldFloorMoves,
        "recover.rules_by_count" => RecoverFault::RulesByCount,
        "recover.no_evidence" => RecoverFault::NoEvidence,
        "recover.any_footprint" => RecoverFault::AnyFootprint,
        _ => return None,
    })
}

fn size_fault_of(name: &str) -> Option<SizeFault> {
    Some(match name {
        "size.no_gain_filter" => SizeFault::NoGainFilter,
        "size.rank_by_gain" => SizeFault::RankByGain,
        "size.cone_unchecked" => SizeFault::ConeUnchecked,
        "size.shared_net" => SizeFault::SharedNet,
        "size.keep_worse" => SizeFault::KeepWorse,
        "size.no_retry" => SizeFault::NoRetry,
        "size.no_pass_limit" => SizeFault::NoPassLimit,
        "size.fixed_goes" => SizeFault::FixedGoes,
        "size.marked_goes" => SizeFault::MarkedGoes,
        "size.rules_unchecked" => SizeFault::RulesUnchecked,
        "size.clock_goes" => SizeFault::ClockGoes,
        "size.load_goes_up" => SizeFault::LoadGoesUp,
        "size.no_quota" => SizeFault::NoQuota,
        "size.cone_no_worst" => SizeFault::ConeNoWorst,
        "size.no_tabu" => SizeFault::NoTabu,
        "size.keep_misplaced" => SizeFault::KeepMisplaced,
        _ => return None,
    })
}

/// A fault of the two sizing passes on the placed timer, `recover_area` and `size_setup`.
fn sizing_fault_of(name: &str) -> Option<Fault> {
    recover_fault_of(name)
        .map(Fault::from)
        .or_else(|| size_fault_of(name).map(Fault::from))
        .or_else(|| band_fault_of(name).map(Fault::from))
        .or_else(|| joint_fault_of(name).map(Fault::from))
        .or_else(|| recover_buffers_fault_of(name).map(Fault::from))
}

/// The fault of the buffer recovery that a `MUTATE:` name is.
fn recover_buffers_fault_of(name: &str) -> Option<RecoverBuffersFault> {
    Some(match name {
        "recover_buffers.none_goes" => RecoverBuffersFault::NoneGoes,
        "recover_buffers.slack_unchecked" => RecoverBuffersFault::SlackUnchecked,
        "recover_buffers.rules_unchecked" => RecoverBuffersFault::RulesUnchecked,
        "recover_buffers.clock_goes" => RecoverBuffersFault::ClockGoes,
        "recover_buffers.marked_goes" => RecoverBuffersFault::MarkedGoes,
        "recover_buffers.keep_worse" => RecoverBuffersFault::KeepWorse,
        "recover_buffers.no_margin" => RecoverBuffersFault::NoMargin,
        "recover_buffers.hold_unchecked" => RecoverBuffersFault::HoldUnchecked,
        "recover_buffers.no_pass_limit" => RecoverBuffersFault::NoPassLimit,
        "recover_buffers.fanout_unchecked" => RecoverBuffersFault::FanoutUnchecked,
        "recover_buffers.named_input_goes" => RecoverBuffersFault::NamedInputGoes,
        _ => return None,
    })
}

fn joint_fault_of(name: &str) -> Option<JointFault> {
    Some(match name {
        "joint.earliest_arc" => JointFault::EarliestArc,
        "joint.no_carry" => JointFault::NoCarry,
        "joint.no_bound" => JointFault::NoBound,
        "joint.no_anneal" => JointFault::NoAnneal,
        "joint.no_area_weight" => JointFault::NoAreaWeight,
        "joint.end_on_last" => JointFault::EndOnLast,
        "joint.runs_when_placed" => JointFault::RunsWhenPlaced,
        _ => return None,
    })
}

fn band_fault_of(name: &str) -> Option<BandFault> {
    Some(match name {
        "band.total" => BandFault::Total,
        "band.no_joint" => BandFault::NoJoint,
        "band.one_rung" => BandFault::OneRung,
        "band.no_slew" => BandFault::NoSlew,
        "band.no_isolate" => BandFault::NoIsolate,
        "band.isolate_all" => BandFault::IsolateAll,
        "band.no_min_gain" => BandFault::NoMinGain,
        "band.gain_of_one_pass" => BandFault::GainOfOnePass,
        "band.cone_again" => BandFault::ConeAgain,
        "band.settled_stays" => BandFault::SettledStays,
        _ => return None,
    })
}

fn engine_fault_of(name: &str) -> Option<EngineFault> {
    Some(match name {
        "engine.wns_only" => EngineFault::WnsOnly,
        "engine.skip_restore" => EngineFault::SkipRestore,
        "engine.reverse_moves" => EngineFault::ReverseMoves,
        "engine.gasp_wns_only" => EngineFault::GaspWnsOnly,
        "engine.bidir_moves" => EngineFault::BidirMoves,
        "engine.bidir_clone" => EngineFault::BidirClone,
        "engine.through_clone" => EngineFault::ThroughClone,
        "engine.bidir_split" => EngineFault::BidirSplit,
        "engine.never_better" => EngineFault::NeverBetter,
        "engine.progress_wns_only" => EngineFault::ProgressWnsOnly,
        "engine.no_pass_budget" => EngineFault::NoPassBudget,
        "engine.no_patience" => EngineFault::NoPatience,
        "engine.end_on_last" => EngineFault::EndOnLast,
        "engine.no_band" => EngineFault::NoBand,
        "engine.no_revisit" => EngineFault::NoRevisit,
        "engine.no_retry" => EngineFault::NoRetry,
        "engine.retry_ends_no_move" => EngineFault::RetryEndsNoMove,
        "engine.no_crit_window" => EngineFault::NoCritWindow,
        "engine.rank_no_wire" => EngineFault::RankNoWire,
        "engine.rebuf_one_sink" => EngineFault::RebufOneSink,
        "engine.rebuf_pin_at_cell" => EngineFault::RebufPinAtCell,
        "engine.unbuffer_one_sink" => EngineFault::UnbufferOneSink,
        "engine.no_stall_rebuffer" => EngineFault::NoStallRebuffer,
        "engine.keep_worse_stall" => EngineFault::KeepWorseStall,
        "engine.stall_no_band" => EngineFault::StallNoBand,
        "engine.stall_no_rules_repair" => EngineFault::StallNoRulesRepair,
        "engine.stall_second_judgement_replaces" => EngineFault::StallSecondJudgementReplaces,
        "engine.stall_when_placed" => EngineFault::StallWhenPlaced,
        "engine.no_tabu" => EngineFault::NoTabu,
        "engine.no_block_note" => EngineFault::NoBlockNote,
        _ => return None,
    })
}

/// The fault of the design-rule repair that a `MUTATE:` name is.
fn drv_fault_of(name: &str) -> Option<DrvFault> {
    Some(match name {
        "drv.no_clamp" => DrvFault::NoClamp,
        "drv.no_clamp_propagate" => DrvFault::NoClampPropagate,
        "drv.clamp_no_update" => DrvFault::ClampNoUpdate,
        "drv.no_untimed" => DrvFault::NoUntimed,
        "drv.untimed_input_default" => DrvFault::UntimedInputDefault,
        "drv.bidir_moves" => DrvFault::BidirMoves,
        "drv.driver_cap_for_repeaters" => DrvFault::DriverCapForRepeaters,
        "drv.no_left_late" => DrvFault::NoLeftLate,
        "drv.port_load_free" => DrvFault::PortLoadFree,
        "drv.no_left_over" => DrvFault::NoLeftOver,
        "drv.resize_slew_only" => DrvFault::ResizeSlewOnly,
        "drv.resize_no_area" => DrvFault::ResizeNoArea,
        "drv.buffer_nearest_load" => DrvFault::BufferNearestLoad,
        "drv.any_family" => DrvFault::AnyFamily,
        "drv.plan_one_sink" => DrvFault::PlanOneSink,
        "drv.plan_pin_loads" => DrvFault::PlanPinLoads,
        "drv.port_load_stays" => DrvFault::PortLoadStays,
        "drv.port_load_any" => DrvFault::PortLoadAny,
        "drv.port_load_two" => DrvFault::PortLoadTwo,
        "drv.port_load_through" => DrvFault::PortLoadThrough,
        "drv.resize_largest" => DrvFault::ResizeLargest,
        "drv.resize_table_only" => DrvFault::ResizeTableOnly,
        "drv.no_slew_cap" => DrvFault::NoSlewCap,
        "drv.fixed_shape" => DrvFault::FixedShape,
        "drv.junction_other" => DrvFault::JunctionOther,
        "drv.region_flat" => DrvFault::RegionFlat,
        "drv.no_length_margin" => DrvFault::NoLengthMargin,
        "drv.tristate_tree" => DrvFault::TristateTree,
        "drv.port_no_floor" => DrvFault::PortNoFloor,
        "drv.backstop" => DrvFault::Backstop,
        "drv.no_fallback_note" => DrvFault::NoFallbackNote,
        "drv.no_requeue" => DrvFault::NoRequeue,
        "drv.no_dedupe" => DrvFault::NoDedupe,
        "drv.port_no_fanout" => DrvFault::PortNoFanout,
        "drv.cross_no_reuse" => DrvFault::CrossNoReuse,
        "drv.cross_reuse_any" => DrvFault::CrossReuseAny,
        "drv.no_block_note" => DrvFault::NoBlockNote,
        _ => return None,
    })
}

fn fault_of(name: &str) -> Result<Fault, Failure> {
    if let Some(f) = engine_fault_of(name) {
        return Ok(f.into());
    }
    if let Some(f) = drv_fault_of(name) {
        return Ok(f.into());
    }
    if let Some(f) = trees_fault_of(name) {
        return Ok(f.into());
    }
    if let Some(f) = restructure_fault_of(name) {
        return Ok(f.into());
    }
    if let Some(f) = sizing_fault_of(name) {
        return Ok(f);
    }
    Ok(match name {
        "repair_design.skip_last_move" => EditFault::SkipLastMove.into(),
        "repair_design.block_resize" => EditFault::BlockResize.into(),
        "remove.fixed_goes" => RemoveFault::FixedGoes.into(),
        "remove.port_net_goes" => RemoveFault::PortNetGoes.into(),
        "remove.netlist_candidate" => RemoveFault::NetlistCandidate.into(),
        "remove.clock_goes" => RemoveFault::ClockGoes.into(),
        "remove.loop_is_root" => RemoveFault::LoopIsRoot.into(),
        "remove.not_plain_goes" => RemoveFault::NotPlainGoes.into(),
        "rebuffer.fail_after_second_level" => RebufferFault::FailAfterSecondLevel.into(),
        "rebuffer.always_new" => RebufferFault::AlwaysNew.into(),
        "rebuffer.dont_touch_ignored" => RebufferFault::DontTouchIgnored.into(),
        "rebuffer.isolate_off" => RebufferFault::IsolateOff.into(),
        "rebuffer.output_port_dropped" => RebufferFault::OutputPortDropped.into(),
        "rebuffer.port_no_drive_miscounted" => RebufferFault::PortNoDriveMiscounted.into(),
        "rebuffer.clock_net_taken" => RebufferFault::ClockNetTaken.into(),
        "rebuffer.dp_sinks_exclusive" => RebufferFault::DpSinksExclusive.into(),
        "rebuffer.driver_max_slack" => RebufferFault::DriverMaxSlack.into(),
        "rebuffer.no_upstream_charge" => RebufferFault::NoUpstreamCharge.into(),
        "rebuffer.side_loads_ignored" => RebufferFault::SideLoadsIgnored.into(),
        "rebuffer.driver_marked_resized" => RebufferFault::DriverMarkedResized.into(),
        "rebuffer.no_cheapest" => RebufferFault::NoCheapest.into(),
        "rebuffer.two_outputs_resized" => RebufferFault::TwoOutputsResized.into(),
        "rebuffer.base_slack_ignored" => RebufferFault::BaseSlackIgnored.into(),
        "rebuffer.no_area_bound" => RebufferFault::NoAreaBound.into(),
        "rebuffer.failing_only_off" => RebufferFault::FailingOnlyOff.into(),
        "rebuffer.flat_wire" => RebufferFault::FlatWire.into(),
        "hold.largest_buffer" => HoldFault::LargestBuffer.into(),
        "hold.driver_placed" => HoldFault::DriverPlaced.into(),
        "hold.no_setup_room" => HoldFault::NoSetupRoom.into(),
        "hold.zero_rounds_ok" => HoldFault::ZeroRoundsOk.into(),
        "hold.negative_ripple_ok" => HoldFault::NegativeRippleOk.into(),
        "hold.round_limit_late" => HoldFault::RoundLimitLate.into(),
        "hold.keep_without_gain" => HoldFault::KeepWithoutGain.into(),
        "hold.no_hold_guard" => HoldFault::NoHoldGuard.into(),
        "hold.no_harm_retry" => HoldFault::NoHarmRetry.into(),
        "hold.no_swap" => HoldFault::NoSwap.into(),
        "hold.bidir_moves" => HoldFault::BidirMoves.into(),
        "logical.sinks_placed" => LogicalFault::SinksPlaced.into(),
        "logical.buffers_unmarked" => LogicalFault::BuffersUnmarked.into(),
        "logical.default_threshold" => LogicalFault::DefaultThreshold.into(),
        "trial.mode_drc_builds" => TrialFault::ModeDrcBuilds.into(),
        "trial.logical_placed" => TrialFault::LogicalPlaced.into(),
        "trial.no_repair" => TrialFault::NoRepair.into(),
        "trial.no_setup" => TrialFault::NoSetup.into(),
        "trial.setup_no_wire" => TrialFault::SetupNoWire.into(),
        "trial.unit_no_rule" => TrialFault::UnitNoRule.into(),
        "trial.unit_limits_dropped" => TrialFault::UnitLimitsDropped.into(),
        "trial.unit_no_reread" => TrialFault::UnitNoReread.into(),
        "trial.unit_top_walks" => TrialFault::UnitTopWalks.into(),
        "trial.unit_cut_driver_skipped" => TrialFault::UnitCutDriverSkipped.into(),
        "remap.unit_unseeded" => RemapUnitFault::Unseeded.into(),
        "remap.unit_top_keeps_blocks" => RemapUnitFault::TopKeepsBlocks.into(),
        "remap.unit_stale_top_seeds" => RemapUnitFault::StaleTopSeeds.into(),
        _ => return Err(bad_request(format!("no fault `{name}`"))),
    })
}

/// Marks the modules of the `block=<module>` options of a `RUN:` line as blocks (`design.block`).
fn mark_blocks(text: &mut NetlistText, run: &str) -> Result<(), Failure> {
    for name in run
        .split_whitespace()
        .filter_map(|w| w.strip_prefix("block="))
    {
        let mut t = text.db_mut().begin();
        craft_db::set_block(&mut t, name)
            .map_err(|e| bad_request(format!("block `{name}`: {e}")))?;
        let _ = t.commit("block");
    }
    Ok(())
}

/// The `resize_block=<instance>` option of a `RUN:` line: instead of the pass, the edit API
/// resizes that instance of the top (the plan no planner makes), so a case shows the guard of
/// the block instances. The error of the edit is the failure of the case.
fn resize_block(text: &mut NetlistText, inst: &str) -> Result<(), Failure> {
    let snap = text.db().snapshot();
    let d = &snap.design;
    let libs = d
        .libs
        .clone()
        .ok_or_else(|| bad_request("no library".to_owned()))?;
    let id = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(craft_core::id::InstId::new)
        .find(|&i| d.inst_name(i) == inst)
        .ok_or_else(|| bad_request(format!("no instance `{inst}`")))?;
    let cell = |n: &str| {
        libs.cell(n)
            .ok_or_else(|| bad_request(format!("no cell `{n}`")))
    };
    let plan = sc_opt::ResizePlan {
        inst: id,
        from: cell("sky130_fd_sc_hd__inv_1")?,
        to: cell("sky130_fd_sc_hd__inv_2")?,
    };
    let top = d
        .top
        .ok_or_else(|| bad_request("no top module".to_owned()))?;
    let mut names = sc_opt::Names::scan(d, &[top]);
    let mut t = text.db_mut().begin();
    sc_opt::apply(
        &mut t,
        &libs,
        &mut names,
        &[],
        &[plan],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .map_err(|e| failure(&e))?;
    let _ = t.commit("resize");
    Ok(())
}

/// Runs the pass on `text` with the options of the `RUN:` line; the printed netlist and the
/// diagnostics, with the database after.
fn execute(
    run: &str,
    text: &mut NetlistText,
    fault: Option<Fault>,
    remap_fault: Option<RemapFault>,
) -> Result<Vec<Diagnostic>, Failure> {
    mark_blocks(text, run)?;
    if let Some(inst) = run
        .split_whitespace()
        .find_map(|w| w.strip_prefix("resize_block="))
    {
        let _armed = fault.map(arm);
        resize_block(text, inst)?;
        return Ok(Vec::new());
    }
    execute_pass(run, text, fault, remap_fault)
}

/// [`execute`] for the pass or the pipeline of the `RUN:` line.
fn execute_pass(
    run: &str,
    text: &mut NetlistText,
    fault: Option<Fault>,
    remap_fault: Option<RemapFault>,
) -> Result<Vec<Diagnostic>, Failure> {
    if run.trim_start().starts_with("netlist(") {
        // `block=<module>` is the last option, and not part of the pipeline text.
        let run = run.split(" block=").next().unwrap_or(run);
        // A pipeline, as `pass.run` runs it: `sc_opt::host::run_netlist` with the options of the
        // pass in braces. A trailing ` threads=N` sets the size of the pool (default 1).
        let (run, threads) = match run.trim().rsplit_once(" threads=") {
            Some((r, n)) => (
                r,
                n.parse::<usize>()
                    .map_err(|_| bad_request(format!("bad threads `{n}`")))?,
            ),
            None => (run.trim(), 1),
        };
        let rc = text.wire_rc();
        let r = craft_kernel::run_at(threads, || {
            let _armed = fault.map(arm);
            let _remap = remap_fault.map(arm_remap);
            sc_opt::host::run_netlist(text.db_mut(), run, rc)
        })
        .map_err(|d| failure(&d))?;
        return r.map_err(|d| failure(&d));
    }
    let mut words = run.split_whitespace();
    if words.next() != Some("repair_design") {
        return Err(bad_request(format!("no pass in `{run}`")));
    }
    let defs = knob_defs();
    let mut ctx = Ctx::new(std::mem::replace(text.db_mut(), Db::new()));
    for d in &defs {
        ctx.env.knobs.insert(d.name.clone(), d.default.clone());
    }
    ctx.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(true));
    if let Some((r, c)) = text.wire_rc() {
        ctx.env
            .knobs
            .insert("wire.signal_r_kohm_per_um".to_owned(), KnobValue::Float(r));
        ctx.env
            .knobs
            .insert("wire.signal_c_ff_per_um".to_owned(), KnobValue::Float(c));
    }
    let (mut serial, mut legalize, mut threads, mut twice) = (false, false, 1_usize, false);
    for w in words {
        match w.split_once('=') {
            None if w == "serial" => serial = true,
            None if w == "legalize" => legalize = true,
            None if w == "twice" => twice = true,
            Some(("block", _)) => {}
            Some(("threads", n)) => {
                threads = n
                    .parse()
                    .map_err(|_| bad_request(format!("threads `{n}`")))?;
            }
            Some((k, v)) => {
                let def = defs
                    .iter()
                    .find(|d| d.name == k)
                    .ok_or_else(|| bad_request(format!("no knob `{k}`")))?;
                ctx.env
                    .knobs
                    .insert(k.to_owned(), knob_value(k, &def.default, v)?);
            }
            None => return Err(bad_request(format!("no option `{w}`"))),
        }
    }
    let mut pass =
        RepairDesign::from_knobs(&ctx.db, &ctx.env.knobs, legalize).map_err(|d| failure(&d))?;
    pass.serial = serial;
    let r = craft_kernel::run_at(threads, || {
        let _armed = fault.map(arm);
        let mut r = sc_synth::with_subject(&mut ctx.db, |s| {
            run_pass(&mut ctx.env, &mut pass, s, &NoCheck)
        });
        if twice && r.is_ok() {
            // The notes of the first run are dropped: the case reads the second.
            let _ = ctx.env.events.take_sorted();
            r = sc_synth::with_subject(&mut ctx.db, |s| {
                run_pass(&mut ctx.env, &mut pass, s, &NoCheck)
            });
        }
        (r, ctx)
    })
    .map_err(|d| failure(&d))?;
    let (r, mut ctx) = r;
    let diags: Vec<Diagnostic> = ctx
        .env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect();
    *text.db_mut() = std::mem::replace(&mut ctx.db, Db::new());
    match r {
        Ok(_) => Ok(diags),
        Err(d) => Err(failure(&d)),
    }
}

/// The case `case` of the file `path` under the fault `fault`.
pub(crate) fn run_netlist(
    path: &str,
    base: &std::path::Path,
    case: &Case,
    fault: Option<&str>,
) -> Result<Outcome, Failure> {
    let remap_fault = fault.and_then(remap_fault_of);
    let fault = fault
        .filter(|f| remap_fault_of(f).is_none())
        .map(fault_of)
        .transpose()?;
    let read = || {
        NetlistText::read(&case.input, path, base).map_err(|ds| {
            ds.iter()
                .find(|d| d.severity() == craft_api::diag::Severity::Error)
                .map_or_else(|| bad_request("the text does not read".to_owned()), failure)
        })
    };
    let before = read()?;
    let mut text = read()?;
    let diags = execute(&case.run, &mut text, fault, remap_fault)?;
    let mut printed = text.print().map_err(|d| failure(&d))?;
    for d in &diags {
        let _ = writeln!(printed, "// diag {}: {}", d.code().as_str(), d.message);
    }
    // The check reads one instance of each module: a block that several instances use is given
    // a copy for each of them in a scratch database first.
    let (b, a) = (uniquified(before.db())?, uniquified(text.db())?);
    let function = function::same_function(&b.design, &a.design);
    Ok(Outcome {
        printed,
        function,
        reference: Ok(()),
    })
}

/// The latest snapshot of `db`, with a module of several instances given a copy for each (in a
/// fork: `db` is not changed). A uniquify that fails fails the case: the check would read a design
/// that still shares a module.
fn uniquified(db: &Db) -> Result<craft_db::Snapshot, Failure> {
    let mut f = db.fork();
    if sc_synth::needs_copies(&f.snapshot().design) {
        let mut t = f.begin();
        craft_db::uniquify(&mut t).map_err(|e| {
            bad_request(format!(
                "the function check could not give each instance of a shared module a copy: {e}"
            ))
        })?;
        let _ = t.commit("uniquify");
    }
    Ok(f.snapshot())
}

/// The printed text of a run on `text` at `threads` threads, for the identity test.
pub(crate) fn print_at(run: &str, case_input: &str, path: &str, base: &std::path::Path) -> String {
    print_with(run, case_input, path, base, None)
}

/// [`print_at`] with the fault named `fault` (a `MUTATE:` name) armed.
pub(crate) fn print_with(
    run: &str,
    case_input: &str,
    path: &str,
    base: &std::path::Path,
    fault: Option<&str>,
) -> String {
    let mut text = NetlistText::read(case_input, path, base).unwrap();
    let remap_fault = fault.and_then(remap_fault_of);
    let fault = fault
        .filter(|f| remap_fault_of(f).is_none())
        .map(|f| fault_of(f).unwrap());
    let diags = match execute(run, &mut text, fault, remap_fault) {
        Ok(d) => d,
        Err(f) => return format!("error {}: {}", f.code, f.message),
    };
    let mut printed = text.print().unwrap();
    for d in &diags {
        let _ = writeln!(printed, "// diag {}: {}", d.code().as_str(), d.message);
    }
    printed
}

/// The legality of the placement (`sc_place::check`) after a run of `run` on `case_input`, with
/// the fault named `fault` (a `MUTATE:` name) armed; an empty `run` reads the placement of the
/// input. For the tests of a pass that must leave a legal placement legal.
pub(crate) fn legality_after(
    run: &str,
    case_input: &str,
    path: &str,
    base: &std::path::Path,
    fault: Option<&str>,
) -> sc_place::CheckReport {
    let mut text = NetlistText::read(case_input, path, base).unwrap();
    if !run.is_empty() {
        let fault = fault.map(|f| fault_of(f).unwrap());
        if let Err(f) = execute(run, &mut text, fault, None) {
            panic!("error {}: {}", f.code, f.message);
        }
    }
    let snap = text.db().snapshot();
    let (model, _) = sc_place::PlaceModel::build(&snap, &craft_kernel::Job::new(None)).unwrap();
    sc_place::check(&model, &model.objs.at, &model.objs.orient)
}
