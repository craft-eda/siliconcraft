//! Test faults of the edit and of the engine. All are off in a normal build. With the feature
//! `testing` a test arms one for the calling thread; the guard it gets ends the fault when it is
//! dropped, also on a panic. A thread that arms nothing never sees the fault of another, so the
//! result of a command does not depend on what else runs in the process. A command that runs on
//! a pool thread (`craft_kernel::run_at`) is armed inside the closure.

#[cfg(feature = "testing")]
use std::cell::Cell;

/// A fault of `apply` (pass `repair_design`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditFault {
    /// `apply` leaves out the last pin move of each plan (`repair_design.skip_last_move`).
    SkipLastMove,
    /// `apply` and the clone no longer refuse a resize or a clone of a block instance
    /// (`repair_design.block_resize`).
    BlockResize,
}

/// A fault of the setup search (pass `repair_setup`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineFault {
    /// A pass is judged by the worst slack alone (`engine.wns_only`).
    WnsOnly,
    /// A restore does not go back to the checkpoint (`engine.skip_restore`).
    SkipRestore,
    /// The moves of the sequence are tried in the reverse order (`engine.reverse_moves`).
    ReverseMoves,
    /// A last-gasp pass is judged by the worst slack alone (`engine.gasp_wns_only`).
    GaspWnsOnly,
    /// No pass of the setup search is better than the checkpoint, so every edit is taken back
    /// at the end (`engine.never_better`).
    NeverBetter,
    /// The buffer move plans a net with a terminal of no known direction (`engine.bidir_moves`).
    BidirMoves,
    /// The clone moves a net with a terminal of no known direction (`engine.bidir_clone`).
    BidirClone,
    /// The split moves a net with a terminal of no known direction (`engine.bidir_split`).
    BidirSplit,
    /// The best state of a phase rises by the worst slack alone, so a pass that raises only
    /// the total is no progress (`engine.progress_wns_only`).
    ProgressWnsOnly,
    /// A phase has no most passes (`engine.no_pass_budget`).
    NoPassBudget,
    /// A phase has no patience: it goes on without progress (`engine.no_patience`).
    NoPatience,
    /// A phase ends on its last state, not on its best (`engine.end_on_last`).
    EndOnLast,
    /// A pass is not judged by the total negative slack in the band of the worst slack
    /// (`engine.no_band`).
    NoBand,
    /// The main phase never goes back to a worst endpoint it left stuck (`engine.no_revisit`).
    NoRevisit,
    /// The main phase leaves a worst endpoint stuck without starting again at it with the
    /// moves it took back left out (`engine.no_retry`).
    NoRetry,
    /// A new start at a worst endpoint that finds no move ends the endpoint as one with no
    /// move, where it is left stuck (`engine.retry_ends_no_move`).
    RetryEndsNoMove,
    /// The main phase does not end where it leaves the worst endpoint stuck, so the step never
    /// rebuffers there (`engine.no_stall_rebuffer`).
    NoStallRebuffer,
    /// A rebuffer where the search stalled is kept with the repair after it whatever the timer
    /// says of the result (`engine.keep_worse_stall`).
    KeepWorseStall,
    /// The judge of a stall round reads no band of the worst slack: a round that loses any
    /// worst slack is taken back whatever its total (`engine.stall_no_band`).
    StallNoBand,
    /// A stall round with more design-rule violations is taken back without the design-rule
    /// repair (`engine.stall_no_rules_repair`).
    StallNoRulesRepair,
    /// The judgement after the design-rule repair of a stall round replaces the first one also
    /// when it does not keep the round (`engine.stall_second_judgement_replaces`).
    StallSecondJudgementReplaces,
    /// A step that places the cells it changes still ends its main phase where it leaves the
    /// worst endpoint stuck and rebuffers there (`engine.stall_when_placed`).
    StallWhenPlaced,
    /// The note `OPT0156` for the nets whose buffer plan stopped at a block is not raised
    /// (`engine.no_block_note`).
    NoBlockNote,
    /// A move that was not better and was taken back is made again at the next endpoint: the
    /// search keeps no tabu list (`engine.no_tabu`).
    NoTabu,
    /// An endpoint above the window of the worst slack is still repaired to the margin
    /// (`engine.no_crit_window`).
    NoCritWindow,
    /// The drivers of a path are ranked without the delay of the wire to the sink of the path
    /// (`engine.rank_no_wire`).
    RankNoWire,
    /// The rebuffer move plans a net with the wire of a net of one sink, whatever its sinks
    /// (`engine.rebuf_one_sink`).
    RebufOneSink,
    /// The rebuffer move reads the input pin of a buffer at the place of its cell: a buffer
    /// size has no wire to its pin in its capacitance (`engine.rebuf_pin_at_cell`).
    RebufPinAtCell,
    /// The removal of a buffer reads the slews of the two nets and of the joined net with the
    /// wire of a net of one sink (`engine.unbuffer_one_sink`).
    UnbufferOneSink,
    /// The clone copies a gate with a pin in a `-through` list of an exception
    /// (`engine.through_clone`).
    ThroughClone,
}

/// A fault of the design-rule repair (pass `repair_design`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrvFault {
    /// The design-rule repair reads the violating input slews as they are, not clamped to the
    /// limit of their pin (`drv.no_clamp`).
    NoClamp,
    /// A driver resize takes the largest cell, not the one of least violation
    /// (`drv.resize_largest`).
    ResizeLargest,
    /// A driver resize judges a cell by its table slew at the lumped load only, not also by
    /// the stage the timer times (`drv.resize_table_only`).
    ResizeTableOnly,
    /// A driver whose slew a resize does not fix gets no capacitance limit from the slew left
    /// (`drv.no_slew_cap`).
    NoSlewCap,
    /// The shape factor of a wire slew is the fixed one of the 10/90 thresholds, not the one of
    /// the library (`drv.fixed_shape`).
    FixedShape,
    /// A junction puts the repeater in front of the other branch (`drv.junction_other`).
    JunctionOther,
    /// The fanout repair groups the loads in their order, with no bisection of their box
    /// (`drv.region_flat`).
    RegionFlat,
    /// A split wire is cut at the full length the limit allows, with no margin for the offset of
    /// the pin and the legaliser (`drv.no_length_margin`).
    NoLengthMargin,
    /// A tristate driver gets the tree repair, not only the resize (`drv.tristate_tree`).
    TristateTree,
    /// The drive resistance of the strongest buffer is no floor for the walk of a net an input
    /// port drives (`drv.port_no_floor`).
    PortNoFloor,
    /// A driver with no fanout limit from the constraints, the library or `opt.max_fanout` gets
    /// a built-in limit of 50 loads (`drv.backstop`).
    Backstop,
    /// The note of the fallback fanout limit is not given (`drv.no_fallback_note`).
    NoFallbackNote,
    /// The nets on the input pins of a resized driver are not repaired again
    /// (`drv.no_requeue`).
    NoRequeue,
    /// A pin of a child instance that leads to loads of the buffer only is never reused: its
    /// loads get a new input port (`drv.cross_no_reuse`).
    CrossNoReuse,
    /// The note `OPT0156` for the nets whose plan stopped at a block is not raised
    /// (`drv.no_block_note`).
    NoBlockNote,
    /// A pin of a child instance is reused whatever else is behind it (`drv.cross_reuse_any`).
    CrossReuseAny,
    /// Every key of a flat net that several keys of the work name plans it
    /// (`drv.no_dedupe`).
    NoDedupe,
    /// An input port has no fanout limit (`drv.port_no_fanout`).
    PortNoFanout,
    /// Does not propagate clamped or updated slews downstream along cell fanout in the forward
    /// clamp (`drv.no_clamp_propagate`).
    NoClampPropagate,
    /// The forward clamp keeps its values after a commit: no net is timed again, so the
    /// self-check of `run.self_check` must find the stale state (`drv.clamp_no_update`).
    ClampNoUpdate,
    /// A pin the timer has no slew at (no launch reaches it) is taken as within its limit
    /// (`drv.no_untimed`).
    NoUntimed,
    /// A driver with an input the timer has no slew at is read at the default input slew of the
    /// stage model, not at the slew of the check (`drv.untimed_input_default`).
    UntimedInputDefault,
    /// A repeater is cut at the capacitance limit of the driver of the net, not at the larger of
    /// that and the limit of the repeaters (`drv.driver_cap_for_repeaters`).
    DriverCapForRepeaters,
    /// A net with a terminal of no known direction is planned like any other (`drv.bidir_moves`).
    BidirMoves,
    /// The nets moved over a limit by a later edit are not named (`drv.no_left_late`).
    NoLeftLate,
    /// The loads that stay on the driver do not count against the fanout limit of the repeaters (`drv.port_load_free`).
    PortLoadFree,
    /// The nets left over after their edit are not named (`drv.no_left_over`).
    NoLeftOver,
    /// A driver is resized only when the slew of its own pin is over the limit, not for a load
    /// slew or a capacitance (`drv.resize_slew_only`).
    ResizeSlewOnly,
    /// A resize that clears the net is taken whatever the repeaters would cost
    /// (`drv.resize_no_area`).
    ResizeNoArea,
    /// A repeater is the buffer whose target load is nearest the load of its whole segment, not
    /// the smallest that meets its limits (`drv.buffer_nearest_load`).
    BufferNearestLoad,
    /// The buffers of every family and the buffers with no family stay in the list
    /// (`drv.any_family`).
    AnyFamily,
    /// The plan of a net reads the wire of a net of one sink, whatever the loads of its tree
    /// (`drv.plan_one_sink`).
    PlanOneSink,
    /// The plan of a net with a port load reads the wire of the tree of its pin loads: the
    /// port loads are not counted and their branches are not in the length
    /// (`drv.plan_pin_loads`).
    PlanPinLoads,
    /// The load of an output port of the top module stays on the driver, with no repeater in
    /// front of it (`drv.port_load_stays`).
    PortLoadStays,
    /// An output port with a load above the capacitance limit of every buffer gets repeaters like
    /// any other (`drv.port_load_any`).
    PortLoadAny,
    /// An output port gets repeaters next to another output port of its net
    /// (`drv.port_load_two`).
    PortLoadTwo,
    /// An output port gets repeaters on a net that a `-through` list names and that has another
    /// load (`drv.port_load_through`).
    PortLoadThrough,
}

/// A fault of the tree step (pass `buffer_trees`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreesFault {
    /// A net is selected by `select = threshold` only above the threshold, not at it
    /// (`trees.threshold_exclusive`).
    ThresholdExclusive,
    /// A new buffer is placed with its lower-left corner at the place of its tree, not its
    /// middle (`trees.corner_placed`).
    CornerPlaced,
    /// Under `select = stage` the root of a tree is not asked for one stage of the largest
    /// buffer (`trees.stage_no_root`).
    StageNoRoot,
    /// Every marked tree with a violation is taken out, whatever the rule of the selection says
    /// of the net it restores (`trees.stale_all`).
    StaleAll,
    /// A cell with no place is accepted (`trees.no_cell_place_check`).
    NoCellPlaceCheck,
    /// A connected port with no placed I/O pin is accepted (`trees.no_port_place_check`).
    NoPortPlaceCheck,
    /// `opt.buffer.mode = drc` is accepted and builds trees (`trees.mode_drc_runs`).
    ModeDrcRuns,
    /// A sink no required time reaches is read as timed, so its cluster is held to the gain
    /// (`trees.untimed_by_gain`).
    UntimedByGain,
    /// Every sink is read as untimed, a sink with a required time too, so no cluster is held to
    /// the gain (`trees.all_untimed`).
    AllUntimed,
    /// `opt.buffer.timing_trees` selects no net of the tree regime of the step model
    /// (`trees.crit_not_selected`).
    CritNotSelected,
    /// The root of a net of that regime is not held to the load of the model
    /// (`trees.crit_root_free`).
    CritRootFree,
    /// The critical sinks of such a net do not stay near the root (`trees.crit_no_hold_out`).
    CritNoHoldOut,
    /// The band of the sinks whose net has its root held is a share of the worst slack, not of
    /// the delay of the worst path (`trees.crit_band_of_slack`).
    CritBandOfSlack,
    /// `opt.buffer.gain_trees` selects no net (`trees.gain_not_selected`).
    GainNotSelected,
    /// The count of sinks selects no net and bounds no stage of a tree
    /// (`trees.gain_no_fanout`).
    GainNoFanout,
    /// A net that meets its required time in the step model, or has none, is selected too
    /// (`trees.gain_met_taken`).
    GainMetTaken,
    /// A level of such a tree keeps only the sinks within the band of the most critical one on
    /// its input net, not as many of the most critical as fit (`trees.gain_no_fill`).
    GainNoFill,
    /// The note `OPT0300` for the roots left above one stage of the largest buffer is not raised
    /// (`trees.no_root_over_note`).
    NoRootOverNote,
    /// The driver of a net that a `-through` list names moves to a new net with its other loads
    /// (`trees.through_driver_moves`).
    ThroughDriverMoves,
}

/// A fault of the removal of buffers (pass `remove_buffers`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoveFault {
    /// A buffer with the status fixed is taken out
    /// (`remove.fixed_goes`).
    FixedGoes,
    /// A buffer on a net with a port is taken out (`remove.port_net_goes`).
    PortNetGoes,
    /// A buffer of the netlist (not inserted by a repair step) is a candidate of
    /// `scope = marked` (`remove.netlist_candidate`).
    NetlistCandidate,
    /// A buffer on a clock net is taken out (`remove.clock_goes`).
    ClockGoes,
    /// A buffer in a loop is planned as the root of a tree (`remove.loop_is_root`).
    LoopIsRoot,
    /// A cell that is no plain buffer is a candidate of `scope = all`
    /// (`remove.not_plain_goes`).
    NotPlainGoes,
}

/// A fault of the timing rebuffer (pass `rebuffer`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RebufferFault {
    /// The run fails after the commits of its second level that edited something, so the test
    /// sees that a failed run takes every commit back (`rebuffer.fail_after_second_level`).
    FailAfterSecondLevel,
    /// A tree whose new plan is no better than the old tree is replaced all the same
    /// (`rebuffer.always_new`).
    AlwaysNew,
    /// A root whose tree has a net or buffer that `set_dont_touch` marks is rebuffered
    /// (`rebuffer.dont_touch_ignored`).
    DontTouchIgnored,
    /// `opt.rebuffer.isolate` is read as off (`rebuffer.isolate_off`).
    IsolateOff,
    /// The output ports of the top on a root net are not read as sinks of its tree (`rebuffer.output_port_dropped`).
    OutputPortDropped,
    /// An input port with no driving cell is counted as left out for another reason
    /// (`rebuffer.port_no_drive_miscounted`).
    PortNoDriveMiscounted,
    /// A net driven from the clock network is rebuffered (`rebuffer.clock_net_taken`).
    ClockNetTaken,
    /// A tree with exactly `opt.buffer.dp_sinks` leaves counts as above the threshold
    /// (`rebuffer.dp_sinks_exclusive`).
    DpSinksExclusive,
    /// The driver cell is chosen for the most slack, not the least area among the cells that
    /// meet the target (`rebuffer.driver_max_slack`).
    DriverMaxSlack,
    /// The larger input capacitance of a resized driver is not charged to the stage in front
    /// (`rebuffer.no_upstream_charge`).
    NoUpstreamCharge,
    /// The other loads of the net in front are not checked when a driver is resized
    /// (`rebuffer.side_loads_ignored`).
    SideLoadsIgnored,
    /// A driver that `set_dont_touch` marks is resized (`rebuffer.driver_marked_resized`).
    DriverMarkedResized,
    /// The tree of least area, with no more buffers than it needs, is not offered with the
    /// driver cells (`rebuffer.no_cheapest`).
    NoCheapest,
    /// A cell that drives two nets may be resized (`rebuffer.two_outputs_resized`).
    TwoOutputsResized,
    /// A new driver cell need only meet the relaxed target, not keep the slack of the pair the
    /// keep rule chose (`rebuffer.base_slack_ignored`).
    BaseSlackIgnored,
    /// `opt.rebuffer.area_bound` is read as 0: a wider tree is kept whatever it gains per site
    /// (`rebuffer.no_area_bound`).
    NoAreaBound,
    /// `opt.rebuffer.failing_only` is read as off: a root with slack is planned too
    /// (`rebuffer.failing_only_off`).
    FailingOnlyOff,
    /// The dynamic program reads the flat wire at every length and pin count, where it reads
    /// the wire the timer gives a net of that length and those pins (`rebuffer.flat_wire`).
    FlatWire,
}
/// A fault of the hold repair (pass `repair_hold`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HoldFault {
    /// The buffer of a move is the one of the largest delay, not the smallest delay that covers
    /// the deficit (`hold.largest_buffer`).
    LargestBuffer,
    /// A new buffer is placed at its driver, not at the midpoint of the driver and the sink
    /// (`hold.driver_placed`).
    DriverPlaced,
    /// The setup slack of an endpoint is no limit for the delay of a buffer in front of it
    /// (`hold.no_setup_room`).
    NoSetupRoom,
    /// `max_rounds` of 0 is accepted (`hold.zero_rounds_ok`).
    ZeroRoundsOk,
    /// A negative `ripple_ps` is accepted (`hold.negative_ripple_ok`).
    NegativeRippleOk,
    /// The rounds stop one round after `max_rounds` (`hold.round_limit_late`).
    RoundLimitLate,
    /// A round is kept whether or not the hold figures got strictly better
    /// (`hold.keep_without_gain`).
    KeepWithoutGain,
    /// A round that leaves a hold endpoint below zero and below its slack at the start is kept
    /// (`hold.no_hold_guard`).
    NoHoldGuard,
    /// A round that harmed an endpoint is not made again with fewer moves (`hold.no_harm_retry`).
    NoHarmRetry,
    /// A buffer of this run on the sink pin is never sized to a slower cell
    /// (`hold.no_swap`).
    NoSwap,
    /// A net with a terminal of no known direction gets a hold buffer (`hold.bidir_moves`).
    BidirMoves,
}

/// A fault of the logical trees (pass `logical_trees`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogicalFault {
    /// The pass takes its sinks at their committed places, not every sink at its driver
    /// (`logical.sinks_placed`).
    SinksPlaced,
    /// A new buffer is not marked as inserted by a design-rule step, so `remove_buffers` keeps it
    /// (`logical.buffers_unmarked`). The fault is read by `apply_placed`, which every pass that
    /// inserts buffers shares, so it applies to each of them while it is armed; the case shows it
    /// on `logical_trees`.
    BuffersUnmarked,
    /// Without the option `select` the nets at the threshold get a tree, not the nets one stage
    /// cannot carry (`logical.default_threshold`).
    DefaultThreshold,
}

/// A fault of the buffering on a trial placement (pass `buffer_trial`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrialFault {
    /// `opt.buffer.mode = drc` builds the trees of the nets at the threshold all the same
    /// (`trial.mode_drc_builds`).
    ModeDrcBuilds,
    /// `opt.buffer.topology = logical` runs the trial placement (`trial.logical_placed`).
    LogicalPlaced,
    /// The repair does not run (`trial.no_repair`).
    NoRepair,
    /// The setup repair of `opt.buffer.setup` does not run (`trial.no_setup`).
    NoSetup,
    /// The setup repair of `opt.buffer.setup` reads the committed placement, which has no
    /// position, in place of the trial placement (`trial.setup_no_wire`).
    SetupNoWire,
    /// The blocks of the stage on units get the constraints of the block without the slew and
    /// the load of the top at their ports (`trial.unit_no_rule`).
    UnitNoRule,
    /// The blocks of the stage on units get no design-rule limit of the top
    /// (`trial.unit_limits_dropped`).
    UnitLimitsDropped,
    /// The top is not repaired again after the blocks, whose input loads may have risen
    /// (`trial.unit_no_reread`).
    UnitNoReread,
    /// The top of the stage on units walks into the blocks, as a design with a copy of each
    /// instance does (`trial.unit_top_walks`).
    UnitTopWalks,
    /// The design-rule repair of the top skips a net that a block output pin drives, as it did
    /// before (`trial.unit_cut_driver_skipped`).
    UnitCutDriverSkipped,
}

/// A fault of the order of the phases of the command `optimize`, which is no pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseFault {
    /// `optimize` runs its phases in the reverse order (`optimize.reverse_phases`).
    ReversePhases,
    /// The round of the joint sizing follows the first phase that repairs the setup timing,
    /// not the last one (`optimize.joint_after_first`).
    JointAfterFirst,
}

/// A fault of the critical remap (pass `remap_timing`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemapFault {
    /// Every splice of a region is corrupted, so the check of the region must fail
    /// (`remap.corrupt_splices`).
    CorruptSplices,
    /// The critical band of a round is a share of the magnitude of the worst slack, not of the
    /// delay of the worst path, so it moves with the clock period (`remap.band_of_slack`).
    BandOfSlack,
    /// No region is covered in an arrival-driven form, whatever `opt.remap_timing.decompose`
    /// says (`remap.no_decompose`).
    NoDecompose,
    /// A round that takes an arrival-driven form is not run again without the forms: it is
    /// judged as it is (`remap.no_contest`).
    NoContest,
    /// The two ways of a round tie only on equal worst slacks: the band of
    /// `opt.repair_timing.wns_band_pct` is not read (`remap.no_tie_band`).
    NoTieBand,
    /// A round that makes no edit or is no gain ends the rounds: no round runs on twice the
    /// critical band, whatever `opt.remap_timing.widen` says (`remap.no_widen`).
    NoWiden,
    /// A region with a miss relaxes every output to at least its latest delay-optimal arrival,
    /// not by its worst slack, whatever `map.relax` says (`remap.relax_to_latest`).
    RelaxToLatest,
    /// The covers price every cell at the target gain, whatever `map.cell_gain` says
    /// (`remap.cells_at_target_gain`).
    CellsAtTargetGain,
    /// Every pass of the delay cover takes the identity wiring of a full or half adder as the
    /// incumbent, not the wiring the required times were made over (`remap.identity_incumbent`).
    IdentityIncumbent,
    /// The rounds leave a cell with two outputs wherever its cover takes it, whatever
    /// `map.multi_output_critical` says (`remap.groups_in_range`).
    GroupsInRange,
    /// The range of `map.multi_output_critical` has no width: a cell with two outputs only has
    /// to meet the required times of its roots (`remap.range_no_width`).
    RangeNoWidth,
    /// The range of `map.multi_output_critical` holds for every cell with two outputs, also
    /// one whose family has another drive (`remap.range_any_family`).
    RangeAnyFamily,
    /// The range of `map.multi_output_critical` picks no seed: a cell with two outputs inside
    /// it is covered again only where the selector picks it (`remap.range_no_seeds`).
    RangeNoSeeds,
}

/// A fault of the units of the stage `remap` (pass `remap_timing`, a design with a block that
/// several instances use).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemapUnitFault {
    /// The timer of a block unit is built with no seeds (`remap.unit_unseeded`).
    Unseeded,
    /// The top unit remaps the gates of the block modules too (`remap.unit_top_keeps_blocks`).
    TopKeepsBlocks,
    /// The top unit is remapped on the seeds of the first exchange, not on those of the
    /// exchange after the blocks were remapped (`remap.unit_stale_top_seeds`).
    StaleTopSeeds,
}

/// A fault of the choice of the adder architecture (pass `datapath`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DatapathFault {
    /// The Sklansky and Kogge-Stone graphs are not added to the candidates of a region
    /// (`datapath.no_corners`).
    NoCorners,
    /// A region that meets its required times with a candidate of the catalogue gets graphs of
    /// its arrival profile too (`datapath.profile_for_met`).
    ProfileForMet,
    /// The graphs of an arrival profile are built for equal arrivals
    /// (`datapath.profile_ignores_arrivals`).
    ProfileIgnoresArrivals,
    /// A region wider than the bound on the positions gets graphs of its arrival profile too
    /// (`datapath.profile_any_width`).
    ProfileAnyWidth,
    /// The timer of a block unit is built with no seeds, so its inputs have no arrival and its
    /// outputs no required time (`datapath.unit_unseeded`).
    UnitUnseeded,
    /// The top unit remaps the gates of the block modules too (`datapath.unit_top_keeps_blocks`).
    UnitTopKeepsBlocks,
    /// The constraints of a block unit carry no clock of the top (`datapath.unit_clock_dropped`).
    UnitClockDropped,
    /// A site reads the top unit whatever module it lies in (`datapath.unit_wrong_site_unit`).
    UnitWrongSiteUnit,
    /// The serial adder is no candidate of a region (`datapath.no_serial`).
    NoSerial,
    /// The serial adder is taken at any slack that is not negative: the margin is read as 0
    /// (`datapath.serial_no_margin`).
    SerialNoMargin,
    /// A serial adder behind regions that move to a slower adder is not charged their cost
    /// (`datapath.serial_chains_free`).
    SerialChainsFree,
    /// The serial adder is taken whatever area it saves (`datapath.serial_any_gain`).
    SerialAnyGain,
    /// The slack a region keeps with the serial adder is read from its rank alone, not also from
    /// its slack in the trial map less the cost of the move (`datapath.serial_judge_no_margin`).
    SerialJudgeNoMargin,
    /// With no clock period the serial adder is a candidate with the margin 0
    /// (`datapath.serial_without_period`).
    SerialWithoutPeriod,
    /// The operand bits that have a role are read as the positions from 0 of their operand
    /// (`datapath.pruned_operands_packed`).
    PrunedOperandsPacked,
    /// The gates that a rebuilt region lends to another region are removed with it
    /// (`datapath.shared_gates_killed`).
    SharedGatesKilled,
    /// The check of a rebuilt region reads the gates of other regions below its own as free
    /// inputs (`datapath.shared_check_blind`).
    SharedCheckBlind,
    /// The least gain of the serial adder of a region that shares gates is taken of the area of
    /// the whole adder, not of the share the region gives up (`datapath.shared_full_area`).
    SharedFullArea,
}

/// A fault of the pass `tree_arrival`, the counter trees rebuilt from arrival times.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeFault {
    /// The counters take their inputs by index, not by arrival (`tree_arrival.by_index`).
    ByIndex,
    /// The sum and the carry of every counter are swapped (`tree_arrival.sum_carry_swapped`).
    SumCarrySwapped,
    /// The first counter of each tree is left out (`tree_arrival.counter_dropped`).
    CounterDropped,
    /// The plan reads every arrival as 0 (`tree_arrival.arrivals_ignored`).
    ArrivalsIgnored,
    /// The check of the rebuilt regions is not made (`tree_arrival.check_skipped`).
    CheckSkipped,
    /// The roles of the final adder of a rebuilt region are not set again
    /// (`tree_arrival.stale_roles`).
    StaleRoles,
    /// Every plan is taken, whether its rows are ready earlier than the Dadda tree or not
    /// (`tree_arrival.no_judgement`).
    NoJudgement,
}

/// A fault of the cofactoring of the late roots (pass `late_cofactor`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LateCofactorFault {
    /// The select at 1 picks the cofactor made with the late signal at 0
    /// (`late_cofactor.polarity_swapped`).
    PolaritySwapped,
    /// A root takes its best select also when it is not earlier than the root
    /// (`late_cofactor.no_gain`).
    NoGain,
    /// The cofactors of a window of any size are built (`late_cofactor.window_unbounded`).
    WindowUnbounded,
    /// A root takes the first late signal whose select is earlier, not the earliest select
    /// (`late_cofactor.earliest`).
    Earliest,
    /// A root is ranked by its arrival gain, not capped at its negative slack
    /// (`late_cofactor.gain_uncapped`).
    GainUncapped,
    /// Every root with a gain is committed, whatever the budget (`late_cofactor.budget_ignored`).
    BudgetIgnored,
    /// A root is charged the gates of its trial, not those its commit made, so the cofactors two
    /// roots share are paid twice (`late_cofactor.made_per_trial`).
    MadePerTrial,
    /// A gate without a net in the trial map is at arrival 0, not one gate unit above its latest
    /// fanin (`late_cofactor.unfixed_at_zero`).
    UnfixedAtZero,
    /// A node whose net meets its required time is a root too (`late_cofactor.met_roots_taken`).
    MetRootsTaken,
    /// A node with a negative slack smaller than the least miss is a root too
    /// (`late_cofactor.miss_ignored`).
    MissIgnored,
    /// The arrivals of the trial map are read also when unit levels are asked for
    /// (`late_cofactor.trial_arrivals_kept`).
    TrialArrivalsKept,
    /// The readers of a select signal are not charged: a root is judged on its unit levels
    /// alone (`late_cofactor.fanout_free`).
    FanoutFree,
    /// Only the select gates of a root count as the readers of its select signal, not those of
    /// the roots committed before nor the readers the signal had
    /// (`late_cofactor.fanout_per_root`).
    FanoutPerRoot,
    /// The pass acts whatever the worst slack of its trial is against the margin
    /// (`late_cofactor.margin_ignored`).
    MarginIgnored,
    /// The margin is read in ps, not as a share of the clock period
    /// (`late_cofactor.margin_in_ps`).
    MarginInPs,
    /// The pass gives no note when none of the nodes that miss is a root
    /// (`late_cofactor.no_root_note_dropped`).
    NoRootNoteDropped,
    /// A module with no root gets the note `SYN0930` of the body too
    /// (`late_cofactor.zero_root_note_kept`).
    ZeroRootNoteKept,
    /// The pass gives no note when it runs without its margin gate for want of a clock period
    /// (`late_cofactor.no_period_note_dropped`).
    NoPeriodNoteDropped,
}

/// A fault of the area forms where a trial map shows slack (pass `relax_area`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelaxFault {
    /// The gate passes whatever the margin (`relax_area.no_margin`).
    NoMargin,
    /// The margin is read in ps, not as a share of the clock period (`relax_area.margin_in_ps`).
    MarginInPs,
    /// A design with no timed endpoint passes the gate (`relax_area.no_endpoint_check`).
    NoEndpointCheck,
    /// A design with no clock in its constraints is not turned away before the trial map, and
    /// the gate passes with no period (`relax_area.no_clock_check`).
    NoClockCheck,
    /// The trial map runs although the pass has nothing to apply (`relax_area.no_skip`).
    NoSkip,
    /// No region ends (`relax_area.keep_adders`).
    KeepAdders,
    /// The script does not run again (`relax_area.no_script`).
    NoScript,
    /// The don't-care step of `fx` stays off in the second run (`relax_area.no_dc`).
    NoDc,
    /// `expand_xor` is left out of the second run (`relax_area.no_expand_xor`).
    NoExpandXor,
    /// A script with no `fx` gets no note (`relax_area.no_fx_note`).
    NoFxNote,
    /// No region ends by the slack at its own results when the design misses the margin
    /// (`relax_area.no_own_slack`).
    NoOwnSlack,
    /// Every region of the rule ends when the design misses the margin, whatever the slack at
    /// its results (`relax_area.any_region`).
    AnyRegion,
    /// The don't-care step of `fx` is turned on also when only regions with their own slack end
    /// (`relax_area.dc_with_regions`).
    DcWithRegions,
    /// The regions with slack of their own end also in a design whose worst slack is below
    /// `logic_opt.relax_area_regions_margin` of the period (`relax_area.regions_any_slack`).
    RegionsAnySlack,
}

/// A fault of the restructuring on the placed timer (pass `restructure_timing`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestructureFault {
    /// Every splice of a region is corrupted, so the check of the region must fail
    /// (`restructure.corrupt_splices`).
    CorruptSplices,
    /// A round is kept whatever the placed timer says after its repair
    /// (`restructure.keep_without_gain`).
    KeepWithoutGain,
    /// A design whose worst slack is met is restructured all the same, the gates within the
    /// band of the worst slack as seeds (`restructure.start_when_met`).
    StartWhenMet,
    /// The new cells of a round get no place (`restructure.cells_unplaced`).
    CellsUnplaced,
    /// No region is decomposed by the arrivals of its leaves before its cover
    /// (`restructure.no_decompose`).
    NoDecompose,
    /// A round with an arrival-driven form that is taken back ends the rounds: it is not run
    /// again without the forms (`restructure.no_fallback`).
    NoFallback,
    /// A buffer is no gate of a region, as in the synthesis remap
    /// (`restructure.buffers_no_gates`).
    BuffersNoGates,
    /// A round that adds design-rule violations on the nets its covers touched is kept when its
    /// timing is better (`restructure.rules_unchecked`).
    RulesUnchecked,
    /// The new driver of an output net of a region is placed at the centroid of its pins, not
    /// where the cell that drove the net was (`restructure.no_anchor`).
    NoAnchor,
    /// A region is never cut by `opt.restructure.region_cost`
    /// (`restructure.unbounded_regions`).
    UnboundedRegions,
    /// A round is judged right after its covers: no setup repair runs on them
    /// (`restructure.no_repair`).
    NoRepair,
    /// Every output of a region is asked for its own required time, also one whose slack is
    /// above the band of the worst slack (`restructure.no_hold`).
    NoHold,
    /// A region with logic no usable cell covers fails the round with the error of its cover
    /// (`restructure.uncovered_fails`).
    UncoveredFails,
    /// The notes of the repairs of a round that is taken back stay in the output
    /// (`restructure.keep_undone_notes`).
    KeepUndoneNotes,
    /// A new cell is placed where its centroid or anchor says, also when a part of it is then
    /// outside the die (`restructure.no_die_clamp`).
    NoDieClamp,
    /// A round is kept on any gain of the worst slack, also one inside the band
    /// (`restructure.no_least_gain`).
    NoLeastGain,
    /// A region covered in its own form because its arrival-driven form has no cover is not
    /// counted (`restructure.no_form_note`).
    NoFormNote,
    /// The usable library is built before the stop of a design with no slack to gain
    /// (`restructure.library_first`).
    LibraryFirst,
    /// The design-rule repair does not run again after the setup repair of a round left more
    /// design-rule violations than before the round (`restructure.no_rules_again`).
    NoRulesAgain,
    /// The judgement after the second design-rule repair of a round replaces the first also
    /// when it does not keep the round, so a round that repair did not mend is taken back with
    /// the figures after it (`restructure.second_judgement_replaces`).
    SecondJudgementReplaces,
    /// No repair round follows the rounds, whatever `opt.restructure.repair_rounds` says
    /// (`restructure.no_repair_rounds`).
    NoRepairRounds,
    /// The repair rounds also run after rounds that ended on a design that meets its timing,
    /// and a repair round starts on such a design (`restructure.repair_rounds_when_met`).
    RepairRoundsWhenMet,
    /// The rounds of covers read the margin `opt.repair_timing.setup_margin` as 0: a design at
    /// or above zero is met for their start, their judge, their stop and their seeds
    /// (`restructure.rounds_met_at_zero`).
    RoundsMetAtZero,
    /// The repair rounds read the margin `opt.repair_timing.setup_margin` as 0: a design at or
    /// above zero is met for their start, their judge and their stop
    /// (`restructure.repair_rounds_met_at_zero`).
    RepairRoundsMetAtZero,
    /// The repair rounds go on past `opt.restructure.repair_rounds` while they are kept
    /// (`restructure.no_repair_round_limit`).
    NoRepairRoundLimit,
    /// A repair round builds no buffer tree again before its repair, whatever
    /// `opt.restructure.repair_rebuffer` says (`restructure.repair_round_keeps_trees`).
    RepairRoundKeepsTrees,
    /// The rebuffer of a repair round also plans the roots with a slack of 0 or more
    /// (`restructure.rebuffer_all_roots`).
    RebufferAllRoots,
    /// The rebuffer of a repair round runs under `opt.rebuffer.area_bound`, not with no bound
    /// (`restructure.rebuffer_knob_bound`).
    RebufferKnobBound,
    /// No region is covered in its sum-of-products form, whatever `opt.restructure.sop` says
    /// (`restructure.no_sop`).
    NoSop,
    /// The covers price every cell at the target gain, whatever `map.cell_gain` says
    /// (`restructure.cells_at_target_gain`).
    CellsAtTargetGain,
    /// The cells a round makes are not sized at their splice, whatever
    /// `opt.restructure.size_new` says (`restructure.new_cells_unsized`).
    NewCellsUnsized,
    /// A round that is not kept never runs again on the regions that ended faster,
    /// whatever `opt.restructure.region_judge` says (`restructure.no_region_judge`).
    NoRegionJudge,
    /// A round is judged by its worst slack alone, whatever `opt.restructure.judge_total` says
    /// (`restructure.judge_worst_only`).
    JudgeWorstOnly,
    /// The band of a round kept for its total is below the worst slack before that round, not
    /// below the highest worst slack of the phase (`restructure.total_band_of_round`).
    TotalBandOfRound,
    /// An arrival-driven form of a region is taken when the worst output slack of its cover is
    /// lower than that of the covers before it, not higher (`restructure.worse_form_wins`).
    WorseFormWins,
    /// A cell is a gate of a region only under the name `g<k>` (a buffer or an inverter under
    /// any name), as in the synthesis remap (`restructure.gates_by_name`).
    GatesByName,
    /// The combinational cells that are in no region on purpose are not counted
    /// (`restructure.no_left_out_note`).
    NoLeftOutNote,
    /// The notes that come once per run of the phase come again in the second run of the
    /// first round (`restructure.notes_in_second_run`).
    NotesInSecondRun,
}

/// A fault of the area recovery (pass `recover_area`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoverFault {
    /// A cell takes the smallest member of its family in one step, not the next smaller one
    /// (`recover.smallest_member`).
    SmallestMember,
    /// A step is taken without the design-rule trial of the nets around its cell
    /// (`recover.rules_unchecked`).
    RulesUnchecked,
    /// A step is taken without the judgement of the endpoints of its cone
    /// (`recover.slack_unchecked`).
    SlackUnchecked,
    /// The endpoints are held to slack 0, not to the margin of the setup repair
    /// (`recover.no_margin`).
    NoMargin,
    /// Each step is judged with an empty budget: the losses of the steps accepted before it
    /// in the pass are not counted (`recover.budget_reset`).
    BudgetReset,
    /// A part of a pass that the timer judges worse is kept (`recover.keep_worse`).
    KeepWorse,
    /// A part that is worse is taken back whole and none of it is tried again
    /// (`recover.no_retry`).
    NoRetry,
    /// The hold endpoints are not read after a pass (`recover.hold_unchecked`).
    HoldUnchecked,
    /// A cell with a fixed place is a candidate (`recover.fixed_goes`).
    FixedGoes,
    /// A cell on the clock network is a candidate (`recover.clock_goes`).
    ClockGoes,
    /// A cell `set_dont_touch` marks is a candidate (`recover.marked_goes`).
    MarkedGoes,
    /// The passes do not stop at `opt.recovery.max_passes` (`recover.no_pass_limit`).
    NoPassLimit,
    /// The steps of a pass are judged in instance order (`recover.by_instance`).
    ByInstance,
    /// A step the slack refused alone is judged again in every pass
    /// (`recover.judge_settled`).
    JudgeSettled,
    /// A step a design rule refused is tried again in every pass (`recover.retry_rules`).
    RetryRules,
    /// A cell whose step was kept and left room asks for one size in the next pass too, never
    /// more (`recover.one_size`).
    OneSize,
    /// The hold floor is that of the last kept part, not that of the start of the run
    /// (`recover.hold_floor_moves`).
    HoldFloorMoves,
    /// The design-rule violations of a part are compared by their number, not one by one
    /// (`recover.rules_by_count`).
    RulesByCount,
    /// A part that is worse is halved with no look at what got worse: the endpoints, nets
    /// and hold endpoints the timer names are not read (`recover.no_evidence`).
    NoEvidence,
    /// A step that must keep the placement legal takes a member that does not fit the
    /// footprint of its cell: wider, of another height or of other rows
    /// (`recover.any_footprint`).
    AnyFootprint,
}

/// A fault of the buffer recovery (pass `recover_buffers`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoverBuffersFault {
    /// No buffer passes the filter of a pass, so none is taken out
    /// (`recover_buffers.none_goes`).
    NoneGoes,
    /// The setup figures of the timer are not compared after the commit of a part
    /// (`recover_buffers.slack_unchecked`).
    SlackUnchecked,
    /// The design-rule violations on the nets around a part are not compared after its commit
    /// (`recover_buffers.rules_unchecked`).
    RulesUnchecked,
    /// A buffer on the clock network is a candidate (`recover_buffers.clock_goes`).
    ClockGoes,
    /// A buffer `set_dont_touch` marks, or on a marked net, is a candidate
    /// (`recover_buffers.marked_goes`).
    MarkedGoes,
    /// A part that the timer judges worse is kept (`recover_buffers.keep_worse`).
    KeepWorse,
    /// The endpoints are held to slack 0, not to the margin of the setup repair
    /// (`recover_buffers.no_margin`).
    NoMargin,
    /// The hold endpoints are not read after the commit of a part
    /// (`recover_buffers.hold_unchecked`).
    HoldUnchecked,
    /// The passes do not stop at `opt.recovery.max_passes` (`recover_buffers.no_pass_limit`).
    NoPassLimit,
    /// The filter of a pass reads no fanout limit (`recover_buffers.fanout_unchecked`).
    FanoutUnchecked,
    /// A buffer whose input net a constraint names is a candidate
    /// (`recover_buffers.named_input_goes`).
    NamedInputGoes,
}

/// A fault of the setup sizing (pass `size_setup`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SizeFault {
    /// An offer with no estimated gain is ranked too (`size.no_gain_filter`).
    NoGainFilter,
    /// The offers are ranked by their gain, not by their gain per added area
    /// (`size.rank_by_gain`).
    RankByGain,
    /// An offer the cone of the timer finds no better is picked (`size.cone_unchecked`).
    ConeUnchecked,
    /// Two resizes with pins on one net are picked together (`size.shared_net`).
    SharedNet,
    /// A part of a pass that the timer judges worse is kept (`size.keep_worse`).
    KeepWorse,
    /// A part that is worse is not tried again in halves (`size.no_retry`).
    NoRetry,
    /// The passes do not stop at `opt.sizing.max_passes` (`size.no_pass_limit`).
    NoPassLimit,
    /// A cell with a fixed place gets offers (`size.fixed_goes`).
    FixedGoes,
    /// A cell `set_dont_touch` marks gets offers (`size.marked_goes`).
    MarkedGoes,
    /// An offer a design rule refuses is ranked (`size.rules_unchecked`).
    RulesUnchecked,
    /// A cell with a pin on the clock network gets offers (`size.clock_goes`).
    ClockGoes,
    /// A load of a net of a worst path that is on no worst path is offered the larger cell too
    /// (`size.load_goes_up`).
    LoadGoesUp,
    /// A pass picks every offer with an estimated gain, not a share of them (`size.no_quota`).
    NoQuota,
    /// An offer whose cone ends an endpoint below the worst slack is picked
    /// (`size.cone_no_worst`).
    ConeNoWorst,
    /// A resize that lost alone is offered again in the later passes (`size.no_tabu`).
    NoTabu,
    /// With `legalize`, the resizes stay when the placement of their cells lost the gain
    /// (`size.keep_misplaced`).
    KeepMisplaced,
}

/// A fault of the band sizing (pass `size_band`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandFault {
    /// The passes are judged on every endpoint below the setup margin, not on the band of the
    /// worst slack (`band.total`).
    Total,
    /// No move of a driver and its sink together is offered (`band.no_joint`).
    NoJoint,
    /// A cell is offered only the next step up of its size family (`band.one_rung`).
    OneRung,
    /// The slew above the bound at the pins of the band counts for nothing (`band.no_slew`).
    NoSlew,
    /// No net of the band is offered a split (`band.no_isolate`).
    NoIsolate,
    /// A split moves every sink that can move behind the buffer, whatever its slack
    /// (`band.isolate_all`).
    IsolateAll,
    /// The passes go on after their last passes raised the worst slack by less than the floor
    /// (`band.no_min_gain`).
    NoMinGain,
    /// The floor reads the rise of the worst slack of the last pass alone, not of the last
    /// `opt.sizing.band_gain_passes` passes (`band.gain_of_one_pass`).
    GainOfOnePass,
    /// A move whose cone found no gain in an earlier pass gets a cone again in every pass
    /// (`band.cone_again`).
    ConeAgain,
    /// A move whose cone found no gain stays left out when a resize is kept on a cell next
    /// to it (`band.settled_stays`).
    SettledStays,
}

/// A fault of the joint sizing (pass `size_joint`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JointFault {
    /// The arrival at an output of a member is the earliest over the arcs of the cell, not
    /// the latest (`joint.earliest_arc`).
    EarliestArc,
    /// A cell reads the arrivals at its input pins as the timer has them: what the levels
    /// before it changed is not carried (`joint.no_carry`).
    NoCarry,
    /// A member may make a pin later by any amount: the bound on the margin of a pin is not
    /// asked (`joint.no_bound`).
    NoBound,
    /// The exponent of the multiplier update stays at `opt.sizing.joint_sharpness` in every
    /// iteration (`joint.no_anneal`).
    NoAnneal,
    /// The area of a member has no weight in its cost (`joint.no_area_weight`).
    NoAreaWeight,
    /// The pass ends on the state of its last iteration, not on the best one, so an
    /// iteration that ends below the start is not taken back (`joint.end_on_last`).
    EndOnLast,
    /// The pass runs in a step that places its cells (`joint.runs_when_placed`).
    RunsWhenPlaced,
}

/// A fault of the edit or of the engine, whichever pass it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// A fault of `apply`.
    Edit(EditFault),
    /// A fault of the setup search.
    Engine(EngineFault),
    /// A fault of the design-rule repair.
    Drv(DrvFault),
    /// A fault of the order of the phases.
    Phase(PhaseFault),
    /// A fault of the tree step.
    Trees(TreesFault),
    /// A fault of the removal of buffers.
    Remove(RemoveFault),
    /// A fault of the pass `rebuffer`.
    Rebuffer(RebufferFault),
    /// A fault of the hold repair.
    Hold(HoldFault),
    /// A fault of the pass `logical_trees`.
    Logical(LogicalFault),
    /// A fault of the pass `buffer_trial`.
    Trial(TrialFault),
    /// A fault of the choice of the adder architecture.
    Datapath(DatapathFault),
    /// A fault of the pass `restructure_timing`.
    Restructure(RestructureFault),
    /// A fault of the pass `relax_area`.
    Relax(RelaxFault),
    Recover(RecoverFault),
    /// A fault of the pass `recover_buffers`.
    RecoverBuffers(RecoverBuffersFault),
    /// A fault of the pass `size_setup`.
    Size(SizeFault),
    /// A fault of the pass `size_band`.
    Band(BandFault),
    /// A fault of the pass `size_joint`.
    Joint(JointFault),
    /// A fault of the units of the stage `remap`.
    RemapUnit(RemapUnitFault),
    /// A fault of the pass `late_cofactor`.
    LateCofactor(LateCofactorFault),
    /// A fault of the pass `tree_arrival`.
    Tree(TreeFault),
}

impl From<TreeFault> for Fault {
    fn from(f: TreeFault) -> Fault {
        Fault::Tree(f)
    }
}

impl From<RemapUnitFault> for Fault {
    fn from(f: RemapUnitFault) -> Fault {
        Fault::RemapUnit(f)
    }
}

impl From<LateCofactorFault> for Fault {
    fn from(f: LateCofactorFault) -> Fault {
        Fault::LateCofactor(f)
    }
}

impl From<DatapathFault> for Fault {
    fn from(f: DatapathFault) -> Fault {
        Fault::Datapath(f)
    }
}
impl From<EditFault> for Fault {
    fn from(f: EditFault) -> Fault {
        Fault::Edit(f)
    }
}
impl From<EngineFault> for Fault {
    fn from(f: EngineFault) -> Fault {
        Fault::Engine(f)
    }
}
impl From<DrvFault> for Fault {
    fn from(f: DrvFault) -> Fault {
        Fault::Drv(f)
    }
}
impl From<TreesFault> for Fault {
    fn from(f: TreesFault) -> Fault {
        Fault::Trees(f)
    }
}
impl From<RemoveFault> for Fault {
    fn from(f: RemoveFault) -> Fault {
        Fault::Remove(f)
    }
}
impl From<RebufferFault> for Fault {
    fn from(f: RebufferFault) -> Fault {
        Fault::Rebuffer(f)
    }
}
impl From<HoldFault> for Fault {
    fn from(f: HoldFault) -> Fault {
        Fault::Hold(f)
    }
}
impl From<LogicalFault> for Fault {
    fn from(f: LogicalFault) -> Fault {
        Fault::Logical(f)
    }
}
impl From<TrialFault> for Fault {
    fn from(f: TrialFault) -> Fault {
        Fault::Trial(f)
    }
}
impl From<RelaxFault> for Fault {
    fn from(f: RelaxFault) -> Fault {
        Fault::Relax(f)
    }
}
impl From<RestructureFault> for Fault {
    fn from(f: RestructureFault) -> Fault {
        Fault::Restructure(f)
    }
}
impl From<SizeFault> for Fault {
    fn from(f: SizeFault) -> Fault {
        Fault::Size(f)
    }
}
impl From<BandFault> for Fault {
    fn from(f: BandFault) -> Fault {
        Fault::Band(f)
    }
}
impl From<JointFault> for Fault {
    fn from(f: JointFault) -> Fault {
        Fault::Joint(f)
    }
}
impl From<RecoverFault> for Fault {
    fn from(f: RecoverFault) -> Fault {
        Fault::Recover(f)
    }
}
impl From<RecoverBuffersFault> for Fault {
    fn from(f: RecoverBuffersFault) -> Fault {
        Fault::RecoverBuffers(f)
    }
}
impl From<PhaseFault> for Fault {
    fn from(f: PhaseFault) -> Fault {
        Fault::Phase(f)
    }
}

/// The bits of the faults. Each enum has its own range, which starts where the one before it
/// ends: a base is the base before it plus the number of variants of that enum (`COUNT`, the last
/// variant plus one), so a new enum is added at the end of the table and no number is written by
/// hand. The ranges together must fit the bits of the armed set (`Set`, `SET_BITS`).
#[cfg(feature = "testing")]
mod bits {
    use super::{
        BandFault, DatapathFault, DrvFault, EditFault, EngineFault, HoldFault, JointFault,
        LateCofactorFault, LogicalFault, PhaseFault, RebufferFault, RecoverBuffersFault,
        RecoverFault, RelaxFault, RemapUnitFault, RemoveFault, RestructureFault, SizeFault,
        TreeFault, TreesFault, TrialFault,
    };

    pub(super) const EDIT: u16 = 0;
    pub(super) const ENGINE: u16 = EDIT + EditFault::COUNT as u16;
    pub(super) const DRV: u16 = ENGINE + EngineFault::COUNT as u16;
    pub(super) const TREES: u16 = DRV + DrvFault::COUNT as u16;
    pub(super) const REMOVE: u16 = TREES + TreesFault::COUNT as u16;
    pub(super) const PHASE: u16 = REMOVE + RemoveFault::COUNT as u16;

    pub(super) const REBUFFER: u16 = PHASE + PhaseFault::COUNT as u16;

    pub(super) const HOLD: u16 = REBUFFER + RebufferFault::COUNT as u16;
    pub(super) const LOGICAL: u16 = HOLD + HoldFault::COUNT as u16;
    pub(super) const TRIAL: u16 = LOGICAL + LogicalFault::COUNT as u16;
    pub(super) const DATAPATH: u16 = TRIAL + TrialFault::COUNT as u16;
    pub(super) const RESTRUCTURE: u16 = DATAPATH + DatapathFault::COUNT as u16;
    /// One past the last bit in use.
    pub(super) const RECOVER: u16 = RESTRUCTURE + RestructureFault::COUNT as u16;
    pub(super) const REMAP_UNIT: u16 = RECOVER + RecoverFault::COUNT as u16;
    pub(super) const LATE_COFACTOR: u16 = REMAP_UNIT + RemapUnitFault::COUNT as u16;
    pub(super) const RELAX: u16 = LATE_COFACTOR + LateCofactorFault::COUNT as u16;
    pub(super) const SIZE: u16 = RELAX + RelaxFault::COUNT as u16;
    pub(super) const BAND: u16 = SIZE + SizeFault::COUNT as u16;
    pub(super) const JOINT: u16 = BAND + BandFault::COUNT as u16;
    pub(super) const RECOVER_BUFFERS: u16 = JOINT + JointFault::COUNT as u16;
    pub(super) const TREE: u16 = RECOVER_BUFFERS + RecoverBuffersFault::COUNT as u16;
    pub(super) const END: u16 = TREE + TreeFault::COUNT as u16;

    // A base is a `u16`, so the table has room past the bits of the armed set and this is the
    // one bound.
    const _: () = assert!(END as usize <= super::SET_BITS, "the faults need more bits");
}

#[cfg(feature = "testing")]
impl Fault {
    /// The word of the armed set and the mask in it.
    const fn bit(self) -> (usize, u128) {
        let b = match self {
            Fault::Edit(f) => bits::EDIT + f as u16,
            Fault::Engine(f) => bits::ENGINE + f as u16,
            Fault::Drv(f) => bits::DRV + f as u16,
            Fault::Trees(f) => bits::TREES + f as u16,
            Fault::Remove(f) => bits::REMOVE + f as u16,
            Fault::Phase(f) => bits::PHASE + f as u16,
            Fault::Rebuffer(f) => bits::REBUFFER + f as u16,
            Fault::Hold(f) => bits::HOLD + f as u16,
            Fault::Logical(f) => bits::LOGICAL + f as u16,
            Fault::Trial(f) => bits::TRIAL + f as u16,
            Fault::Datapath(f) => bits::DATAPATH + f as u16,
            Fault::Restructure(f) => bits::RESTRUCTURE + f as u16,
            Fault::Recover(f) => bits::RECOVER + f as u16,
            Fault::RemapUnit(f) => bits::REMAP_UNIT + f as u16,
            Fault::LateCofactor(f) => bits::LATE_COFACTOR + f as u16,
            Fault::Relax(f) => bits::RELAX + f as u16,
            Fault::Size(f) => bits::SIZE + f as u16,
            Fault::Band(f) => bits::BAND + f as u16,
            Fault::Joint(f) => bits::JOINT + f as u16,
            Fault::RecoverBuffers(f) => bits::RECOVER_BUFFERS + f as u16,
            Fault::Tree(f) => bits::TREE + f as u16,
        };
        ((b / 128) as usize, 1_u128 << (b % 128))
    }
}

/// The armed faults of a thread, one bit each.
#[cfg(feature = "testing")]
type Set = [u128; 3];

/// The bits of a [`Set`].
#[cfg(feature = "testing")]
const SET_BITS: usize = 384;

#[cfg(feature = "testing")]
thread_local! {
    static FAULTS: Cell<Set> = const { Cell::new([0; 3]) };
}

/// Whether the fault `f` is armed on this thread.
#[must_use]
pub fn armed(f: impl Into<Fault>) -> bool {
    #[cfg(feature = "testing")]
    {
        let (word, mask) = f.into().bit();
        FAULTS.with(Cell::get)[word] & mask != 0
    }
    #[cfg(not(feature = "testing"))]
    {
        let _fault: Fault = f.into();
        false
    }
}

/// Whether [`crate::edit::apply`] leaves out the last pin move of each plan, so a load stays on
/// the net of the old driver while its buffer is in the netlist.
#[must_use]
pub fn skip_last_move() -> bool {
    armed(EditFault::SkipLastMove)
}

/// Whether a resize or a clone of an instance of a block goes on as for any instance, so the
/// guard of [`crate::guard::refuse_block_instance`] does not stop it.
#[must_use]
pub fn block_resize_allowed() -> bool {
    armed(EditFault::BlockResize)
}

/// The faults of a thread as they were before a test armed one; dropping it puts them back.
#[cfg(feature = "testing")]
#[must_use = "the fault ends when the guard is dropped"]
pub struct Armed {
    before: Set,
}

#[cfg(feature = "testing")]
impl Drop for Armed {
    fn drop(&mut self) {
        FAULTS.with(|s| s.set(self.before));
    }
}

/// Arms `f` on this thread until the guard drops.
#[cfg(feature = "testing")]
pub fn arm(f: impl Into<Fault>) -> Armed {
    let (word, mask) = f.into().bit();
    Armed {
        before: FAULTS.with(|s| {
            let mut now = s.get();
            now[word] |= mask;
            s.replace(now)
        }),
    }
}

/// `apply` leaves out the last pin move of each plan (the self-check of the edit must fail).
#[cfg(feature = "testing")]
pub fn arm_skip_last_move() -> Armed {
    arm(EditFault::SkipLastMove)
}

/// Arms `f` on this thread until the guard drops: the remap rounds corrupt their splices.
#[cfg(feature = "testing")]
pub fn arm_remap(f: RemapFault) -> sc_synth::rewrite::Armed {
    match f {
        RemapFault::CorruptSplices => sc_synth::rewrite::Hooks::corrupt_splices(),
        RemapFault::BandOfSlack => sc_synth::rewrite::Hooks::band_of_worst_slack(),
        RemapFault::NoDecompose => sc_synth::rewrite::Hooks::no_arrival_forms(),
        RemapFault::NoContest => sc_synth::rewrite::Hooks::no_second_way(),
        RemapFault::NoTieBand => sc_synth::rewrite::Hooks::ties_on_equal_slack_only(),
        RemapFault::NoWiden => sc_synth::rewrite::Hooks::never_widens(),
        RemapFault::RelaxToLatest => sc_synth::rewrite::Hooks::relax_to_latest(),
        RemapFault::CellsAtTargetGain => sc_synth::rewrite::Hooks::cells_at_target_gain(),
        RemapFault::IdentityIncumbent => sc_synth::rewrite::Hooks::incumbent_is_identity(),
        RemapFault::GroupsInRange => sc_synth::rewrite::Hooks::groups_in_range(),
        RemapFault::RangeNoWidth => sc_synth::rewrite::Hooks::range_no_width(),
        RemapFault::RangeAnyFamily => sc_synth::rewrite::Hooks::range_any_family(),
        RemapFault::RangeNoSeeds => sc_synth::rewrite::Hooks::range_no_seeds(),
    }
}

/// The `MUTATE:` names of the faults of this crate, which the case host of `tests/support`
/// arms: the group of the enum and the variant in snake case.
pub const MUTATION_NAMES: &[&str] = &[
    "repair_design.skip_last_move",
    "repair_design.block_resize",
    "engine.wns_only",
    "engine.skip_restore",
    "engine.reverse_moves",
    "engine.gasp_wns_only",
    "engine.never_better",
    "drv.no_clamp",
    "drv.resize_largest",
    "drv.resize_table_only",
    "drv.no_slew_cap",
    "drv.fixed_shape",
    "drv.junction_other",
    "drv.region_flat",
    "drv.no_length_margin",
    "drv.tristate_tree",
    "drv.port_no_floor",
    "drv.backstop",
    "drv.no_fallback_note",
    "drv.no_requeue",
    "drv.cross_no_reuse",
    "drv.cross_reuse_any",
    "drv.no_block_note",
    "drv.no_dedupe",
    "drv.port_no_fanout",
    "drv.no_clamp_propagate",
    "drv.clamp_no_update",
    "drv.no_untimed",
    "drv.untimed_input_default",
    "drv.driver_cap_for_repeaters",
    "drv.bidir_moves",
    "drv.no_left_late",
    "drv.port_load_free",
    "drv.no_left_over",
    "drv.resize_slew_only",
    "drv.resize_no_area",
    "drv.buffer_nearest_load",
    "drv.any_family",
    "drv.plan_one_sink",
    "drv.plan_pin_loads",
    "drv.port_load_stays",
    "drv.port_load_any",
    "drv.port_load_two",
    "drv.port_load_through",
    "engine.bidir_moves",
    "engine.bidir_clone",
    "engine.through_clone",
    "engine.bidir_split",
    "engine.progress_wns_only",
    "engine.no_pass_budget",
    "engine.no_patience",
    "engine.end_on_last",
    "engine.no_band",
    "engine.no_revisit",
    "engine.no_retry",
    "engine.retry_ends_no_move",
    "engine.no_stall_rebuffer",
    "engine.keep_worse_stall",
    "engine.stall_no_band",
    "engine.stall_no_rules_repair",
    "engine.stall_second_judgement_replaces",
    "engine.stall_when_placed",
    "engine.no_tabu",
    "engine.no_block_note",
    "engine.no_crit_window",
    "engine.rank_no_wire",
    "engine.rebuf_one_sink",
    "engine.rebuf_pin_at_cell",
    "engine.unbuffer_one_sink",
    "remap.corrupt_splices",
    "remap.band_of_slack",
    "remap.no_decompose",
    "remap.no_contest",
    "remap.no_tie_band",
    "remap.no_widen",
    "remap.relax_to_latest",
    "remap.cells_at_target_gain",
    "remap.identity_incumbent",
    "remap.groups_in_range",
    "remap.range_no_width",
    "remap.range_any_family",
    "remap.range_no_seeds",
    "restructure.corrupt_splices",
    "restructure.keep_without_gain",
    "restructure.start_when_met",
    "restructure.cells_unplaced",
    "restructure.no_decompose",
    "restructure.no_fallback",
    "restructure.buffers_no_gates",
    "restructure.rules_unchecked",
    "restructure.no_anchor",
    "restructure.unbounded_regions",
    "restructure.no_repair",
    "restructure.no_hold",
    "restructure.uncovered_fails",
    "restructure.keep_undone_notes",
    "restructure.no_die_clamp",
    "restructure.no_least_gain",
    "restructure.no_form_note",
    "restructure.library_first",
    "restructure.no_rules_again",
    "restructure.second_judgement_replaces",
    "restructure.no_repair_rounds",
    "restructure.repair_rounds_when_met",
    "restructure.rounds_met_at_zero",
    "restructure.repair_rounds_met_at_zero",
    "restructure.no_repair_round_limit",
    "restructure.repair_round_keeps_trees",
    "restructure.rebuffer_all_roots",
    "restructure.rebuffer_knob_bound",
    "restructure.no_sop",
    "restructure.cells_at_target_gain",
    "restructure.new_cells_unsized",
    "restructure.no_region_judge",
    "restructure.judge_worst_only",
    "restructure.total_band_of_round",
    "restructure.worse_form_wins",
    "restructure.gates_by_name",
    "restructure.no_left_out_note",
    "restructure.notes_in_second_run",
    "recover.smallest_member",
    "recover.rules_unchecked",
    "recover.slack_unchecked",
    "recover.no_margin",
    "recover.budget_reset",
    "recover.keep_worse",
    "recover.no_retry",
    "recover.hold_unchecked",
    "recover.fixed_goes",
    "recover.clock_goes",
    "recover.marked_goes",
    "recover.no_pass_limit",
    "recover.by_instance",
    "recover.judge_settled",
    "recover.retry_rules",
    "recover.one_size",
    "recover.hold_floor_moves",
    "recover.rules_by_count",
    "recover.no_evidence",
    "recover.any_footprint",
    "size.no_gain_filter",
    "size.rank_by_gain",
    "size.cone_unchecked",
    "size.shared_net",
    "size.keep_worse",
    "size.no_retry",
    "size.no_pass_limit",
    "size.fixed_goes",
    "size.marked_goes",
    "size.rules_unchecked",
    "size.clock_goes",
    "size.load_goes_up",
    "size.no_quota",
    "size.cone_no_worst",
    "size.no_tabu",
    "size.keep_misplaced",
    "band.total",
    "band.no_joint",
    "band.one_rung",
    "band.no_slew",
    "band.no_isolate",
    "band.isolate_all",
    "band.no_min_gain",
    "band.gain_of_one_pass",
    "band.cone_again",
    "band.settled_stays",
    "joint.earliest_arc",
    "joint.no_carry",
    "joint.no_bound",
    "joint.no_anneal",
    "joint.no_area_weight",
    "joint.end_on_last",
    "joint.runs_when_placed",
    "recover_buffers.none_goes",
    "recover_buffers.slack_unchecked",
    "recover_buffers.rules_unchecked",
    "recover_buffers.clock_goes",
    "recover_buffers.marked_goes",
    "recover_buffers.keep_worse",
    "recover_buffers.no_margin",
    "recover_buffers.hold_unchecked",
    "recover_buffers.no_pass_limit",
    "recover_buffers.fanout_unchecked",
    "recover_buffers.named_input_goes",
    "trees.threshold_exclusive",
    "trees.corner_placed",
    "remove.fixed_goes",
    "remove.port_net_goes",
    "remove.netlist_candidate",
    "trees.stage_no_root",
    "trees.stale_all",
    "trees.no_cell_place_check",
    "trees.no_port_place_check",
    "trees.mode_drc_runs",
    "trees.untimed_by_gain",
    "trees.all_untimed",
    "trees.crit_not_selected",
    "trees.crit_root_free",
    "trees.crit_band_of_slack",
    "trees.crit_no_hold_out",
    "trees.gain_not_selected",
    "trees.gain_no_fanout",
    "trees.gain_met_taken",
    "trees.gain_no_fill",
    "trees.no_root_over_note",
    "trees.through_driver_moves",
    "remove.clock_goes",
    "remove.loop_is_root",
    "remove.not_plain_goes",
    "rebuffer.fail_after_second_level",
    "rebuffer.always_new",
    "rebuffer.dont_touch_ignored",
    "rebuffer.isolate_off",
    "rebuffer.output_port_dropped",
    "rebuffer.port_no_drive_miscounted",
    "rebuffer.clock_net_taken",
    "rebuffer.dp_sinks_exclusive",
    "rebuffer.driver_max_slack",
    "rebuffer.no_upstream_charge",
    "rebuffer.side_loads_ignored",
    "rebuffer.driver_marked_resized",
    "rebuffer.no_cheapest",
    "rebuffer.two_outputs_resized",
    "rebuffer.base_slack_ignored",
    "rebuffer.no_area_bound",
    "rebuffer.failing_only_off",
    "rebuffer.flat_wire",
    "hold.largest_buffer",
    "hold.driver_placed",
    "hold.no_setup_room",
    "hold.zero_rounds_ok",
    "hold.negative_ripple_ok",
    "hold.round_limit_late",
    "hold.keep_without_gain",
    "hold.no_hold_guard",
    "hold.no_harm_retry",
    "hold.no_swap",
    "hold.bidir_moves",
    "logical.sinks_placed",
    "logical.buffers_unmarked",
    "logical.default_threshold",
    "trial.mode_drc_builds",
    "trial.logical_placed",
    "trial.no_repair",
    "trial.no_setup",
    "trial.setup_no_wire",
    "trial.unit_no_rule",
    "trial.unit_limits_dropped",
    "trial.unit_no_reread",
    "trial.unit_top_walks",
    "trial.unit_cut_driver_skipped",
    "datapath.no_corners",
    "datapath.profile_for_met",
    "datapath.profile_ignores_arrivals",
    "datapath.profile_any_width",
    "datapath.unit_unseeded",
    "datapath.unit_top_keeps_blocks",
    "datapath.unit_clock_dropped",
    "datapath.unit_wrong_site_unit",
    "datapath.no_serial",
    "datapath.serial_no_margin",
    "datapath.serial_chains_free",
    "datapath.serial_any_gain",
    "datapath.serial_judge_no_margin",
    "datapath.serial_without_period",
    "datapath.pruned_operands_packed",
    "datapath.shared_gates_killed",
    "datapath.shared_check_blind",
    "datapath.shared_full_area",
    "tree_arrival.by_index",
    "tree_arrival.sum_carry_swapped",
    "tree_arrival.counter_dropped",
    "tree_arrival.arrivals_ignored",
    "tree_arrival.check_skipped",
    "tree_arrival.stale_roles",
    "tree_arrival.no_judgement",
    "remap.unit_unseeded",
    "remap.unit_top_keeps_blocks",
    "remap.unit_stale_top_seeds",
    "late_cofactor.polarity_swapped",
    "late_cofactor.no_gain",
    "late_cofactor.window_unbounded",
    "late_cofactor.earliest",
    "late_cofactor.gain_uncapped",
    "late_cofactor.budget_ignored",
    "late_cofactor.made_per_trial",
    "late_cofactor.unfixed_at_zero",
    "late_cofactor.met_roots_taken",
    "late_cofactor.miss_ignored",
    "late_cofactor.trial_arrivals_kept",
    "late_cofactor.fanout_free",
    "late_cofactor.fanout_per_root",
    "late_cofactor.margin_ignored",
    "late_cofactor.margin_in_ps",
    "late_cofactor.no_root_note_dropped",
    "late_cofactor.zero_root_note_kept",
    "late_cofactor.no_period_note_dropped",
    "relax_area.no_margin",
    "relax_area.margin_in_ps",
    "relax_area.no_endpoint_check",
    "relax_area.no_clock_check",
    "relax_area.no_skip",
    "relax_area.keep_adders",
    "relax_area.no_script",
    "relax_area.no_dc",
    "relax_area.no_expand_xor",
    "relax_area.no_fx_note",
    "relax_area.no_own_slack",
    "relax_area.any_region",
    "relax_area.dc_with_regions",
    "relax_area.regions_any_slack",
];

#[cfg(all(test, feature = "testing"))]
mod bit_tests {
    use super::*;

    /// The groups of the bit table do not overlap: the last bit of each enum is below the first
    /// bit of the next, in the order the table gives them.
    #[test]
    fn the_bits_of_the_fault_enums_do_not_overlap() {
        let edit = Fault::Edit(EditFault::SkipLastMove);
        let phase = Fault::Phase(PhaseFault::ReversePhases);
        let phase_last = Fault::Phase(PhaseFault::JointAfterFirst);
        let groups = [
            (edit, Fault::Edit(EditFault::BlockResize)),
            (
                Fault::Engine(EngineFault::WnsOnly),
                Fault::Engine(EngineFault::ThroughClone),
            ),
            (
                Fault::Drv(DrvFault::NoClamp),
                Fault::Drv(DrvFault::PortLoadThrough),
            ),
            (
                Fault::Trees(TreesFault::ThresholdExclusive),
                Fault::Trees(TreesFault::ThroughDriverMoves),
            ),
            (
                Fault::Remove(RemoveFault::FixedGoes),
                Fault::Remove(RemoveFault::NotPlainGoes),
            ),
            (phase, phase_last),
            (
                Fault::Rebuffer(RebufferFault::FailAfterSecondLevel),
                Fault::Rebuffer(RebufferFault::FlatWire),
            ),
            (
                Fault::Hold(HoldFault::LargestBuffer),
                Fault::Hold(HoldFault::BidirMoves),
            ),
            (
                Fault::Logical(LogicalFault::SinksPlaced),
                Fault::Logical(LogicalFault::DefaultThreshold),
            ),
            (
                Fault::Trial(TrialFault::ModeDrcBuilds),
                Fault::Trial(TrialFault::UnitCutDriverSkipped),
            ),
            (
                Fault::Restructure(RestructureFault::CorruptSplices),
                Fault::Restructure(RestructureFault::NotesInSecondRun),
            ),
            (
                Fault::Recover(RecoverFault::SmallestMember),
                Fault::Recover(RecoverFault::AnyFootprint),
            ),
            (
                Fault::RemapUnit(RemapUnitFault::Unseeded),
                Fault::RemapUnit(RemapUnitFault::StaleTopSeeds),
            ),
            (
                Fault::LateCofactor(LateCofactorFault::PolaritySwapped),
                Fault::LateCofactor(LateCofactorFault::NoPeriodNoteDropped),
            ),
            (
                Fault::Relax(RelaxFault::NoMargin),
                Fault::Relax(RelaxFault::RegionsAnySlack),
            ),
            (
                Fault::Size(SizeFault::NoGainFilter),
                Fault::Size(SizeFault::KeepMisplaced),
            ),
            (
                Fault::Band(BandFault::Total),
                Fault::Band(BandFault::SettledStays),
            ),
            (
                Fault::Joint(JointFault::EarliestArc),
                Fault::Joint(JointFault::RunsWhenPlaced),
            ),
            (
                Fault::RecoverBuffers(RecoverBuffersFault::NoneGoes),
                Fault::RecoverBuffers(RecoverBuffersFault::NamedInputGoes),
            ),
            (
                Fault::Tree(TreeFault::ByIndex),
                Fault::Tree(TreeFault::NoJudgement),
            ),
        ];
        for w in groups.windows(2) {
            assert!(
                w[0].1.bit() < w[1].0.bit(),
                "{:?} then {:?}",
                w[0].1,
                w[1].0
            );
        }
        for (a, b) in groups {
            assert!(a.bit() <= b.bit());
        }
    }
}

#[cfg(feature = "testing")]
impl RelaxFault {
    /// The number of variants: the last one plus one. A variant added after `RegionsAnySlack`
    /// changes this line.
    const COUNT: u8 = RelaxFault::RegionsAnySlack as u8 + 1;
}

#[cfg(feature = "testing")]
impl RemapUnitFault {
    /// The number of variants: the last one plus one. A variant added after `StaleTopSeeds`
    /// changes this line.
    const COUNT: u8 = RemapUnitFault::StaleTopSeeds as u8 + 1;
}

#[cfg(feature = "testing")]
impl LateCofactorFault {
    /// The number of variants: the last one plus one. A variant added after
    /// `NoPeriodNoteDropped` changes this line.
    const COUNT: u8 = LateCofactorFault::NoPeriodNoteDropped as u8 + 1;
}

#[cfg(feature = "testing")]
impl TreeFault {
    /// The number of variants: the last one plus one. A variant added after `NoJudgement`
    /// changes this line.
    const COUNT: u8 = TreeFault::NoJudgement as u8 + 1;
}

#[cfg(feature = "testing")]
impl DatapathFault {
    /// The number of variants: the last one plus one. A variant added after
    /// `SharedFullArea` changes this line.
    const COUNT: u8 = DatapathFault::SharedFullArea as u8 + 1;
}

#[cfg(feature = "testing")]
impl EditFault {
    /// The number of variants: the last one plus one. A variant added after `BlockResize` changes
    /// this line.
    const COUNT: u8 = EditFault::BlockResize as u8 + 1;
}

#[cfg(feature = "testing")]
impl EngineFault {
    /// The number of variants: the last one plus one. A variant added after `ThroughClone`
    /// changes this line.
    const COUNT: u8 = EngineFault::ThroughClone as u8 + 1;
}

#[cfg(feature = "testing")]
impl DrvFault {
    /// The number of variants: the last one plus one. A variant added after `PortLoadThrough`
    /// changes this line.
    const COUNT: u8 = DrvFault::PortLoadThrough as u8 + 1;
}

#[cfg(feature = "testing")]
impl TreesFault {
    /// The number of variants: the last one plus one. A variant added after `ThroughDriverMoves`
    /// changes this line.
    const COUNT: u8 = TreesFault::ThroughDriverMoves as u8 + 1;
}

#[cfg(feature = "testing")]
impl RebufferFault {
    /// The number of variants: the last one plus one. A variant added after `FlatWire` changes
    /// this line.
    const COUNT: u8 = RebufferFault::FlatWire as u8 + 1;
}

#[cfg(feature = "testing")]
impl RemoveFault {
    /// The number of variants: the last one plus one. A variant added after `NotPlainGoes` changes
    /// this line.
    const COUNT: u8 = RemoveFault::NotPlainGoes as u8 + 1;
}

#[cfg(feature = "testing")]
impl PhaseFault {
    /// The number of variants: the last one plus one. A variant added after `JointAfterFirst`
    /// changes this line.
    const COUNT: u8 = PhaseFault::JointAfterFirst as u8 + 1;
}

#[cfg(feature = "testing")]
impl HoldFault {
    /// The number of variants: the last one plus one. A variant added after `BidirMoves`
    /// changes this line.
    const COUNT: u8 = HoldFault::BidirMoves as u8 + 1;
}

#[cfg(feature = "testing")]
impl LogicalFault {
    /// The number of variants: the last one plus one. A variant added after `DefaultThreshold`
    /// changes this line.
    const COUNT: u8 = LogicalFault::DefaultThreshold as u8 + 1;
}

#[cfg(feature = "testing")]
impl TrialFault {
    /// The number of variants: the last one plus one. A variant added after `UnitCutDriverSkipped`
    /// changes this line.
    const COUNT: u8 = TrialFault::UnitCutDriverSkipped as u8 + 1;
}

#[cfg(feature = "testing")]
impl RestructureFault {
    /// The number of variants: the last one plus one. A variant added after
    /// `NotesInSecondRun` changes this line.
    const COUNT: u8 = RestructureFault::NotesInSecondRun as u8 + 1;
}

#[cfg(feature = "testing")]
impl SizeFault {
    /// The number of variants: the last one plus one. A variant added after
    /// `KeepMisplaced` changes this line.
    const COUNT: u8 = SizeFault::KeepMisplaced as u8 + 1;
}

#[cfg(feature = "testing")]
impl BandFault {
    /// The number of variants: the last one plus one. A variant added after `SettledStays`
    /// changes this line.
    const COUNT: u8 = BandFault::SettledStays as u8 + 1;
}

#[cfg(feature = "testing")]
impl JointFault {
    /// The number of variants: the last one plus one. A variant added after
    /// `RunsWhenPlaced` changes this line.
    const COUNT: u8 = JointFault::RunsWhenPlaced as u8 + 1;
}

#[cfg(feature = "testing")]
impl RecoverFault {
    /// The number of variants: the last one plus one. A variant added after `AnyFootprint`
    /// changes this line.
    const COUNT: u8 = RecoverFault::AnyFootprint as u8 + 1;
}

#[cfg(feature = "testing")]
impl RecoverBuffersFault {
    /// The number of variants: the last one plus one. A variant added after `NamedInputGoes`
    /// changes this line.
    const COUNT: u8 = RecoverBuffersFault::NamedInputGoes as u8 + 1;
}
