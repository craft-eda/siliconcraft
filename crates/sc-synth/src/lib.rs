//! The synthesis passes and the subjects they run on.
//!
//! - `craft_pass::run_pass`: the one runner. It verifies the input, runs a `craft_pass::Pass`, verifies
//!   the result, checks it against the input through a `craft_pass::Check`, records metrics and
//!   charges the job. `passes` gives the two subjects below their codes and self-check knobs.
//! - [`dce`]: the Bit IR subject and the removal of registers that nothing reads.
//! - [`word`]: the Word IR subject and its refinement check on fixed-seed random patterns.
//! - [`knobs`]: the knob sets of the synthesis commands.
//! - [`mod@ff_extract`]: the hold multiplexers and synchronous resets of registers as their controls.
//! - [`mod@lower`]: the lowering of the Word IR to the Bit IR.
//! - [`map`]: priority cuts of the Bit IR, their matches to library cells, the cover, the
//!   sequential mapping and the mapped netlist.
//! - [`clock_gating`]: the clock gate insertion of the Bit IR.
//! - [`mod@aig_estimate`]: the area estimate of an AIG.
//! - [`mod@logic_opt`]: the script commands of the logic optimisation stage.
//! - [`matchlib`]: the usable library cells by NPN class, and `dont_use`.
//! - [`codes`]: the `SYN` diagnostic codes.
//!
//! The self-check is a check of our own work. Sign-off stays with the external checker.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod adders;
pub mod aig_estimate;
pub mod arch;
pub mod arith;
pub mod bit_objects;
pub mod booth_prove;
pub mod check;
pub mod clock_gate_record;
pub mod clock_gating;
pub mod codes;
pub mod csa_merge;
pub mod datapath;
pub mod equiv_record;
pub mod exact;
pub mod expand_array_get;
pub mod expand_mul;
pub mod expand_shiftx;
pub mod ff_extract;
pub mod golden_check;
pub mod golden_word;
pub mod host;
pub mod inline;
pub mod inline_check;
pub mod inline_pass;
pub mod insert_ties;
pub mod keep_mark;
pub mod knobs;
pub mod legalize_booth;
pub mod logic_opt;
pub mod lower;
pub mod lower_pass;
pub mod map;
pub mod mark_array_reads;
pub mod matchlib;
pub mod memory_map;
pub mod memory_share;
pub mod multipliers;
pub mod netlist;
mod passes;
pub mod predecode;
pub mod refine_undef;
pub mod relax_record;
pub mod seq_constprop;
pub mod stats;
pub mod width_reduce;
pub use passes::runner_codes;
pub mod canonicalize;
pub mod dce;
pub mod dissolve_adders;
pub mod expand_xor;
pub mod flatten;
pub mod flatten_array_reg;
pub mod gvn;
pub mod legalize_dff;
pub mod pins;
pub mod port_constants;
pub mod prefix;
pub mod prefix_enum;
pub mod prefix_min;
pub mod prefix_profile;
pub mod prefix_scan;
pub mod progress;
pub mod resource_share;
pub mod retype_array_reg;
pub mod rewrite;
pub mod row_check;
pub mod scan_pass;
pub mod scorr;
mod seq_model;
pub mod specialise;
pub mod sroa;
pub mod stored;
pub mod strash;
pub mod tdm;
pub mod techmap;
pub mod timing;
pub mod tops;
pub mod tree_arrival;
pub mod tree_record;
pub mod tree_row;
pub mod uniquify;
pub mod word;

pub use canonicalize::{CanonCounts, Canonicalize, canonicalize, canonicalize_with};
pub use check::{
    Checked, GoldMode, GoldenBit, GoldenHooks, TreeCounts, check_golden, check_golden_held,
    check_golden_hooked, check_golden_inlined, check_golden_units, check_golden_with, check_opts,
    golden_bit, golden_bit_with,
};
pub use clock_gate_record::{CLOCK_GATING, ClockGateRecord};
pub use clock_gating::{
    ClassCount, ClockGateFault, ClockGateOpts, ClockGateRefinement, ClockGating, ConstraintRoots,
    DataBit, EqualOpen, GateClass, GateEn, GateOp, GateRecord, GateReport, NoModel, RelKind,
    Relation, Rewrites, RootsIn, Stop, Why, constraint_roots, defines_clocks, roots_of_design,
};
pub use codes::CODES;
pub use craft_logic::{LateParams, LateStats};
pub use csa_merge::{CsaCfg, CsaEvidence, CsaFault, CsaMerge, CsaRefinement, csa_merge};
pub use dce::{BitRefinement, BitSubject, Dce, DceFault, ModuleRemoval};
pub use dissolve_adders::{DissolveAdders, DissolveFault, DissolveReport};
pub use equiv_record::{EQUIV_RECORD, EquivRecord, RecordKind, RecordRow};
pub use expand_array_get::{
    ExpandArrayGet, ExpandCfg, ExpandCounts, ExpandEvidence, ExpandFault, ExpandRefinement,
    MechOpts, MechShape, mech,
};
pub use expand_mul::{ExpandMul, MulCounts, MulFault};
pub use expand_shiftx::{ExpandShiftx, ShiftxCfg, ShiftxFault};
pub use expand_xor::{ExpandXor, ExpandXorFault, ExpandXorReport};
pub use ff_extract::{
    Carriers, ControlCounts, ControlFault, ENUMERATE_SELECTS, FfExtract, FlopKind, Known, Limit,
    ProofBudget, Taken, Unproven, ff_extract, has_unknown, holds::verify_holds, registers_of,
    take_controls_among, take_controls_faulted, take_controls_with, verify_controls,
};
pub use ff_extract::{SplitCounts, SplitFault, SplitHoldRuns, SplitRefinement};
pub use flatten::flatten_design;
pub use flatten_array_reg::{
    FlatReg, FlattenArrayReg, FlattenCounts, FlattenEvidence, FlattenFault, FlattenRefinement,
};
pub use gvn::{Gvn, NumberingCounts, gvn};
pub use inline::PinFault;
pub use inline_check::InlineRefinement;
pub use inline_pass::{BoundaryPins, Inline, InlineOut, PlanRegions, boundary_pins};
pub use insert_ties::{InsertTies, TieFault, TieKnobs, TiesReport};
pub use knobs::{
    ClockGateKnobs, CsaMergeKnobs, DatapathKnobs, DftKnobs, EquivPortKnobs, ExpandArrayGetKnobs,
    ExpandShiftxKnobs, LegalizeBoothKnobs, LogicOptKnobs, MapKnobs, RunSelfCheck, SynthKnobs,
    WireTrialKnobs, WordPassKnobs, dev_knob_defs, self_check_on,
};
pub use legalize_booth::{
    BoothCfg, BoothCounts, BoothDelays, BoothEstimate, BoothEvidence, BoothFault, BoothMode,
    BoothProduct, FactorRead, LegalizeBooth, legalize_booth, legalize_booth_with_evidence,
};
pub use legalize_dff::{
    DffFault, DffReport, HoldEvidence, LegalizeDff, LegalizeRefinement, carriers_of,
};
#[cfg(feature = "testing")]
pub use logic_opt::command::run_script_serial;
pub use logic_opt::command::{
    BalanceFault, Dc2Fault, FraigFault, FxFault, HookSwitch, LateModule, LateTimes, LogicCommand,
    RefactorFault, ResubFault, RewriteFault, ScriptCommand, ScriptReport, StepFaults, StepReport,
    fault_hooks, run_script, run_script_into,
};
pub use lower::{LowerOpts, Lowered, ValueMap, lower, lower_live, lower_with};
pub use lower_pass::{Lower, LowerRefinement, LoweringRest};
pub use map::net_region;
pub use map::{
    AreaFlowEngine, BandIn, BuildCounts, CellGain, CellLine, CostModel, Cover, CoverEngine,
    CoverInput, CoverTiming, Critical, Cut, CutKnobs, CutMatcher, CutRank, CutStore, CutTimes,
    Cuts, DFF_NODES, Decompose, DelayInputs, FS_INF, Form, Fs, GATE_NODES, Gate, GroupMargin,
    MapOpts, Mapped, MatchDelay, MinArea, ModIndex, ModuleTimes, MuxBind, NetlistStats, NoScanTwin,
    PinBind, Priced, Region, RegionCover, RegionRun, Relax, RoundStats, ScanCounts, ScanMap,
    SeqBinding, SeqMap, SeqPending, Site, Spliced, TimerError, carriers, carriers_for_gating,
    check_netlist, check_netlist_units, check_netlist_with, copy_nets_by_name, copy_origins, cover,
    cover_demands, cover_groups, cover_passes, cover_region, cover_timed, cover_timed_groups,
    critical_band_ps, critical_epsilon, cut_matches, enumerate, enumerate_priced,
    enumerate_slot_nodes, enumerate_timed, enumerate_timed_slots, fs_of_ps, import, import_counted,
    is_buffer, map_design, map_design_live, map_design_with, map_seq, map_seq_build,
    map_seq_build_scan, map_seq_cuts, map_seq_priced, map_seq_within, next_names, no_buffer,
    same_structure, scalar_ports, splice, take_clock_gates, uninstantiated, write,
};
pub use mark_array_reads::{MarkArrayReads, MarkCounts, MarkFault};
pub use matchlib::{
    ArcDelay, AreaEstimate, DelayEstimate, DontUse, Excluded, FlopTwin, Match, MatchLib,
    MatchedOutput, MultiCell, MultiLeftOut, MultiMatch, MultiOutput, MultiReason, Reason,
    RegionBuffer, ScanMux, best_tie, tie_cell, usable,
};
pub use memory_map::{MemoryMap, MemoryMapCfg, MemoryMapCounts, MemoryMapEvidence, MemoryMapFault};
pub use memory_share::{MemoryShare, MemoryShareCfg, MemoryShareCounts, MemoryShareFault};
pub use netlist::{NetlistRefinement, NetlistSubject, netlist_codes, with_subject};
pub use port_constants::{FactFault, PortConstants, PropagationRefinement};
pub use predecode::{Predecode, PredecodeCounts, PredecodeFault};
pub use progress::{CheckProgress, LiveProgress};
pub use refine_undef::{RefineCounts, RefineFault, RefineUndef};
pub use relax_record::{RELAX_AREA, RelaxRecord, Room};
pub use resource_share::{ExclusiveCounts, ResourceShare, ShareFault, ShareOpts, resource_share};
pub use retype_array_reg::{
    RetypeArrayReg, RetypeCounts, RetypeEvidence, RetypeFault, RetypeRefinement,
};
pub use row_check::{
    ArrayCheck, ArrayEvidence, ArrayReg, MemoryMapRefinement, Regroup, ReplacedValue, RowHooks,
    SroaRefinement,
};
pub use scan_pass::{Scan, ScanPorts, ScanSelect};
#[cfg(feature = "testing")]
pub use scorr::ScorrFault;
pub use scorr::base::GoldBase;
pub use scorr::check::{Copies, Occurrences, Placement, add_copies, occurrences_of};
pub use scorr::{ModuleSweep, Scorr, SeqRefinement};
pub use seq_constprop::{Facts, HoldInputs, ProofSet, SeqConstprop};
pub use specialise::{
    EqPremise, Equated, Fixed, Forced, ModuleConstants, PinKeep, Premise, Propagated,
    check_propagation, propagate_port_constants, propagate_port_constants_in,
    propagate_port_constants_keeping, tops_in,
};
pub use sroa::{Sroa, SroaCfg, SroaCounts, SroaEvidence, SroaFault};
pub use stored::{LIT_NETS, RelationKind, RelationRow, SEQ_RELATIONS, SeqRelations, StoredLitNets};
pub use strash::{Strash, StrashFault, StrashReport};
pub use techmap::{Techmap, TechmapFault, TechmapRefinement, techmap_codes};
pub use timing::{LitNets, ModuleNets, NetShape, NetWire, NoWire, WireModel, region_times};
pub use tops::{
    ArrayRecord, BoothRecord, CsaRecord, TOPS, Tops, applied_in, blocks_in, is_module_of, pin_rows,
    pins_in, sealed_in, word_ids_of,
};
pub use tree_record::{TREE_ARRIVAL, TreePlan, TreeRecord, TreeRecordFault};
pub use uniquify::{
    Uniquify, UniquifyFault, UniquifyRefinement, UnitRefusal, block_units, needs_copies,
    shared_modules,
};
pub use width_reduce::{NarrowCounts, WidthReduce, narrow};
pub use word::{WordRefinement, WordSubject};
