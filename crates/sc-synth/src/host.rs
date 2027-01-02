//! The passes that a generic `pass.<ir>` command and the pass tests run on an IR text.
//!
//! [`WordText::read`] and [`BitText::read`] read the canonical text of an IR into a database of
//! their own (the datapath regions of the text are in it), [`run_word`] and [`run_bit`] run the
//! pipeline of a pass text on it through [`craft_pass::run_pass`], so a pass runs here as it runs in
//! a flow, with the input check, the result check and the self-check, and `print` writes the
//! canonical text of the result.
//!
//! - Passes. A pass runs here on the IR of its anchor only: the Word IR passes `ff_extract`, `canonicalize`, `width_reduce`, `gvn` and `lower`, and the
//!   Bit IR passes `dce`, `clock_gating`, `strash`, `dissolve_adders`, `expand_xor`, `balance`, `rewrite`, `refactor`, `resub`, `fraig` and `dc2`. `lower` and `clock_gating` read the library set
//!   that [`run_text`] is given. A nest (`modules(..)`) is refused (`SYN1505`): every pass here
//!   already runs its units in parallel.
//! - Regions. A pipeline that names `dissolve_adders` lowers with the arithmetic marks of the
//!   stage `lower` ([`LowerOpts::in_flow`]): the regions and their records go into the database
//!   of the text, and the printed Bit IR has their tags and one `// record` line for each live
//!   region with a record. The regions that `dissolve_adders` ends and those that `expand_xor`
//!   and the logic passes lose end after the Bit IR segment, as the stage `logic_opt` ends them.
//! - Netlist. [`run_netlist`] runs the pass `insert_ties` on a database that holds the netlist,
//!   through the runner on a [`crate::netlist::NetlistSubject`] (the database is lent for the call and is back
//!   in place on every exit, a panic included). It takes a design, not a text: the text of a
//!   netlist (`sc.netlist 1`, the library lines and structural Verilog) is read by
//!   `sc_libbuild::netlist_text`, because this crate takes no file reader. Its options are
//!   `max_fanout` (an integer from 0 to 1000000, `tie.max_fanout`) and `dont_use` (a list of
//!   name patterns, `synth.dont_use`).
//! - Techmap. [`run_techmap`] maps a Bit IR text to a netlist through the runner (`Techmap`, with
//!   its read-back check) in a database of its own that holds the library set, and gives the
//!   database and the notes of the mapping. The runner of the cases writes the Verilog of the
//!   database, because this crate has no writer. Its options are `cut_size`, `priority_cuts`,
//!   `multi_output`, `tied_pins` (`map.tied_pins`), `scan`, `no_scan_twin` (`mux` or
//!   `exclude`), `exclude` (a list of
//!   patterns) and `dont_use`.
//! - Options. The options of a pass are the knobs of the pipeline text: `canonicalize` takes
//!   one boolean for each compare rule (`arms`, `decoders`, `min_max`, `sub_compare`, `add_eq`,
//!   `add_eq_shared`, `add_ult`, and `undef`, which is on by default and off turns the rule `undef_arm` off; the rules `const_fold` to `or_eq_ult` have none) and `narrow`
//!   takes `facts`; `legalize_booth` takes `rows`, `mode` and `margin_pct` (the delays of the library set of the text when it has one, else the unit delays and `SYN1732`); `lower` takes none (every register control stays on its flop, whatever the library; `legalize_dff` chooses);
//!   `legalize_dff` takes `carriers` (which controls a usable flop carries), `gating` and
//!   `holds` (the rule `holds` for groups of at least that many flops);
//!   `clock_gating` takes `min_width`, `implication`, `implication_conflicts`,
//!   `max_candidates`, `hold`, `hold_levels`, `hold_candidates`, `hold_conflicts`, `hold_vars`, `hold_flops`, `hold_cover`, `hold_cover_vars`, `hold_cover_alphas`, `hold_cover_steps` and `constraint_roots` (the knobs `synth.clock_gating.*`); `rewrite` and `refactor` take `zeros`, `resub` takes `k` and `n`, `fraig` takes `conflicts`; `balance`, `dc2` and `dissolve_adders` take none. Another option, or a value of another type, is `SYN1504`.
//! - Mutations. [`Mutation`] names the test-only fault hooks of the passes (`fold.<name>`,
//!   `width_reduce.<rule>`, `facts.<rule>`, `gvn.<fault>`, `strash.<fault>`, `expand_xor.<fault>`, `dissolve_adders.<fault>`, `balance.<fault>`, `rewrite.<fault>`, `refactor.<fault>`, `resub.<fault>`, `fraig.<fault>`, `dc2.<fault>`, `resource_share.<fault>`, `dce.read_register`, `dce.ignore_keep`, `dce.read_at_one_instance`, `dce.register_filter`, `insert_ties.wrong_value`,
//!   `insert_ties.skip_load`, `ff_extract.onehot_unproved`, `ff_extract.onehot_no_assumptions`, `ff_extract.onehot_total`, `ff_extract.onehot_flip_hold`, `ff_extract.onehot_flip_reset`, `ff_extract.onehot_in_place`, `ff_extract.onehot_drop_hold_bit`, `ff_extract.onehot_no_cond_entry`, `ff_extract.onehot_cond_flip`, `ff_extract.onehot_no_window`, `ff_extract.onehot_rest_held` and `ff_extract.onehot_join_cond`). The pass tests run a case against a mutation and must see
//!   it fail; no command reads one.
//! - Cost. One run reads the text, runs the passes one after the other (each in parallel inside)
//!   and prints; nothing here loops over modules times the design.

use std::fmt::Write as _;
use std::sync::Arc;

use craft_api::diag::{Code, Diagnostic};
use craft_api::knob::{KnobValue, Knobs as _};
use craft_bit::BitIr;
use craft_core::id::DpRegionId;
use craft_db::{Db, DpRegionTable, LibSet};
use craft_kernel::{Env, fail_in};
use craft_pass::{IrKind, Item, PassMeta, PassSpec, Pipeline, run_pass, run_transition};
use craft_sat::SatKnobs;
use craft_word::{
    FactRule, FoldFlag, FoldMutation, FoldOpts, NarrowRule, NumberFault, UndefRecord, UndefRecords,
    WordIr,
};
use sc_check::CheckKnobs;

use crate::clock_gating::{
    ClockGateFault, ClockGateOpts, ClockGateRefinement, ClockGating, roots_of_design,
};
use crate::codes::{
    SYN0110, SYN1214, SYN1501, SYN1502, SYN1503, SYN1504, SYN1505, SYN1506, SYN1507, SYN1508,
    SYN1510, SYN1511,
};
use crate::dce::{BitRefinement, BitSubject, Dce, DceFault};
use crate::dissolve_adders::{DissolveAdders, DissolveFault};
use crate::expand_xor::{ExpandXor, ExpandXorFault};
use crate::ff_extract::{Carriers, ControlFault, FfExtract, FlopKind};
use crate::inline::{Inline, PIN_MATCH_STEPS, PinFault};
use crate::inline_check::InlineRefinement;
use crate::inline_pass::{BoundaryPins, boundary_pins};
use crate::insert_ties::{InsertTies, TieFault, TieKnobs};
use crate::knobs::{ClockGateKnobs, DatapathKnobs, DftKnobs, LogicOptKnobs};
use crate::legalize_dff::{DffFault, LegalizeDff, LegalizeRefinement, carriers_of};
use crate::logic_opt::command::{HookSwitch, LogicCommand, fault_hooks};
use crate::lower::LowerOpts;
use crate::lower::casts::CastFault;
use crate::lower_pass::{Lower, LowerRefinement};
use crate::map::{MapOpts, NoScanTwin, ScanMap};
use crate::matchlib::{DontUse, MatchLib};
use crate::netlist::{NetlistRefinement, with_subject};
use crate::port_constants::{FactFault, PortConstants, PropagationRefinement};
use crate::rewrite::RewriteRefinement;
use crate::scan_pass::{Scan, ScanPorts};
use crate::strash::{Strash, StrashFault};
use crate::techmap::{Techmap, TechmapFault, TechmapRefinement};
use crate::uniquify::UniquifyFault;
use crate::word::{WordRefinement, WordSubject};
use crate::{
    BoothFault, BoothMode, Canonicalize, CsaFault, CsaMerge, CsaRefinement, ExpandArrayGet,
    ExpandFault, ExpandMul, ExpandRefinement, ExpandShiftx, FlattenArrayReg, FlattenFault,
    FlattenRefinement, Gvn, LegalizeBooth, MarkArrayReads, MarkFault, MemoryMap, MemoryMapFault,
    MemoryMapRefinement, MemoryShare, MemoryShareFault, MulFault, Predecode, PredecodeFault,
    RefineFault, RefineUndef, ResourceShare, RetypeArrayReg, RetypeFault, RetypeRefinement,
    ShareFault, ShiftxFault, SplitFault, SplitHoldRuns, SplitRefinement, Sroa, SroaFault,
    SroaRefinement, WidthReduce,
};
use craft_db::constraints::Constraints;

/// A test-only fault of a pass, by name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mutation {
    /// A fault of a compare rule of `canonicalize`.
    Fold(FoldMutation),
    /// A fault of a rule of `narrow`.
    WidthReduce(NarrowRule),
    /// A fault of the analysis that `narrow` reads.
    Facts(FactRule),
    /// A fault of `remove_unread`.
    Dce(DceFault),
    /// A fault of `insert_ties`.
    Ties(TieFault),
    /// A fault of the cast lowering of `lower`.
    Lower(CastFault),
    /// A fault of the numbering of `gvn`.
    Gvn(NumberFault),
    /// A fault of the hold entries of a `onehot_mux` in `ff_extract`.
    FfExtract(ControlFault),
    /// A fault of the structural hashing of `strash`.
    Strash(StrashFault),
    /// A fault of `expand_xor`.
    ExpandXor(ExpandXorFault),
    /// A fault of `dissolve_adders`.
    Dissolve(DissolveFault),
    /// A fault of the sharing of `resource_share`.
    ResourceShare(ShareFault),
    /// A fault of a pass of the script of the logic optimisation: the pass, the name of the hook
    /// and its fault.
    Command(&'static str, &'static str, HookSwitch),
    /// A fault of `expand_array_get`.
    ExpandArrayGet(ExpandFault),
    /// A fault of `expand_shiftx`.
    ExpandShiftx(ShiftxFault),
    /// A fault of `predecode`.
    Predecode(PredecodeFault),
    /// A fault of the exact passes of `techmap`.
    Techmap(TechmapFault),
    /// A fault of `expand_mul`.
    ExpandMul(MulFault),
    /// A fault of `legalize_booth`.
    LegalizeBooth(BoothFault),
    /// A fault of `mark_array_reads`.
    MarkArrayReads(MarkFault),
    /// A fault of `refine_undef`.
    RefineUndef(RefineFault),
    /// A fault of `csa_merge`.
    CsaMerge(CsaFault),
    /// A fault of `sroa`.
    Sroa(SroaFault),
    /// A fault of `retype_array_reg`.
    RetypeArrayReg(RetypeFault),
    /// A fault of `flatten_array_reg`.
    FlattenArrayReg(FlattenFault),
    /// A fault of `split_hold_runs`.
    SplitHoldRuns(SplitFault),
    /// A fault of `memory_share`.
    MemoryShare(MemoryShareFault),
    /// A fault of `memory_map`.
    MemoryMap(MemoryMapFault),
    /// A fault of `legalize_dff`.
    LegalizeDff(DffFault),
    /// A fault of `clock_gating`.
    ClockGating(ClockGateFault),
    /// A fault of the inline.
    Pins(PinFault),
    /// A fault of `port_constants`.
    PortFacts(FactFault),
    /// A fault of `uniquify`.
    Uniquify(UniquifyFault),
}

/// The names of the faults of `canonicalize`, as the `MUTATE:` line of a case writes them after
/// `fold.`.
const FOLD_MUTATIONS: &[(&str, FoldMutation)] = &[
    ("decoder_off_by_one", FoldMutation::DecoderOffByOne),
    ("decoder_any_base", FoldMutation::DecoderAnyBase),
    ("min_max_arms", FoldMutation::MinMaxArms),
    ("borrow_low", FoldMutation::BorrowLow),
    ("add_eq_plain_k", FoldMutation::AddEqPlainK),
    ("add_eq_no_carry_in", FoldMutation::AddEqNoCarryIn),
    ("add_eq_window_no_carry", FoldMutation::AddEqWindowNoCarry),
    ("add_eq_sub_plain", FoldMutation::AddEqSubPlain),
    ("add_eq_own_bit", FoldMutation::AddEqOwnBit),
    ("sub_eq_any_k", FoldMutation::SubEqAnyK),
    ("add_ult_no_one", FoldMutation::AddUltNoOne),
    ("shift_off", FoldMutation::ShiftOff),
    ("arm_complement", FoldMutation::ArmComplement),
    (
        "array_get_create_off_by_one",
        FoldMutation::ArrayGetCreateOffByOne,
    ),
    (
        "array_get_inject_always_hit",
        FoldMutation::ArrayGetInjectAlwaysHit,
    ),
    ("array_get_wraps_index", FoldMutation::ArrayGetWrapsIndex),
    ("array_get_keeps_undef", FoldMutation::ArrayGetKeepsUndef),
    (
        "array_get_inject_keeps_undef",
        FoldMutation::ArrayGetInjectKeepsUndef,
    ),
    (
        "array_get_hit_skips_base",
        FoldMutation::ArrayGetHitSkipsBase,
    ),
    ("onehot_same_first", FoldMutation::OnehotSameFirst),
    ("onehot_same_unproved", FoldMutation::OnehotSameUnproved),
    ("onehot_pair_swap", FoldMutation::OnehotPairSwap),
    ("undef_on", FoldMutation::UndefOn),
    ("div_pow2_u_off", FoldMutation::DivPow2UOff),
    ("mod_pow2_u_off", FoldMutation::ModPow2UOff),
    ("div_pow2_s_no_bias", FoldMutation::DivPow2SNoBias),
    ("div_pow2_s_off", FoldMutation::DivPow2SOff),
    ("mod_pow2_s_no_bias", FoldMutation::ModPow2SNoBias),
    ("mod_pow2_s_off", FoldMutation::ModPow2SOff),
];

impl Mutation {
    /// The mutation called `name`: `fold.<fault>`, `width_reduce.<rule>` or `facts.<rule>`.
    ///
    /// # Errors
    /// `SYN1506` for a name that is none of them.
    pub fn parse(name: &str) -> Result<Mutation, Diagnostic> {
        let found = name.split_once('.').and_then(|(group, rest)| match group {
            "fold" => FOLD_MUTATIONS
                .iter()
                .find(|(n, _)| *n == rest)
                .map(|(_, m)| Mutation::Fold(*m)),
            "width_reduce" => NarrowRule::ALL
                .iter()
                .find(|r| r.name() == rest)
                .map(|r| Mutation::WidthReduce(*r)),
            "facts" => FactRule::ALL
                .iter()
                .find(|r| r.name() == rest)
                .map(|r| Mutation::Facts(*r)),
            "dce" => match rest {
                "read_register" => Some(Mutation::Dce(DceFault::ReadRegister)),
                "ignore_keep" => Some(Mutation::Dce(DceFault::IgnoreKeep)),
                "read_at_one_instance" => Some(Mutation::Dce(DceFault::ReadAtOneInstance)),
                "register_filter" => Some(Mutation::Dce(DceFault::RegisterFilter)),
                "crosses_block" => Some(Mutation::Dce(DceFault::CrossesBlock)),
                _ => None,
            },
            "lower" => match rest {
                "bitcast_swaps_low_bits" => Some(Mutation::Lower(CastFault::BitcastSwapsLowBits)),
                "macc_sign_dropped" => Some(Mutation::Lower(CastFault::MaccSignDropped)),
                "macc_baugh_wooley_sign_positive" => {
                    Some(Mutation::Lower(CastFault::MaccBaughWooleySignPositive))
                }
                "macc_sub_pow_noop" => Some(Mutation::Lower(CastFault::MaccSubPowNoop)),
                "macc_shift_ignored" => Some(Mutation::Lower(CastFault::MaccShiftIgnored)),
                "macc_constant_dropped" => Some(Mutation::Lower(CastFault::MaccConstantDropped)),
                "macc_csd_sign_flipped" => Some(Mutation::Lower(CastFault::MaccCsdSignFlipped)),
                "product_ext_ignored" => Some(Mutation::Lower(CastFault::ProductExtIgnored)),
                "product_const_ignored" => Some(Mutation::Lower(CastFault::ProductConstIgnored)),
                _ => None,
            },
            "gvn" => NumberFault::ALL
                .iter()
                .find(|f| f.name() == rest)
                .map(|f| Mutation::Gvn(*f)),
            "ff_extract" => ControlFault::ALL
                .iter()
                .find(|f| f.name() == rest)
                .map(|f| Mutation::FfExtract(*f)),
            "strash" => StrashFault::parse(rest).map(Mutation::Strash),
            "expand_xor" => ExpandXorFault::parse(rest).map(Mutation::ExpandXor),
            "dissolve_adders" => DissolveFault::parse(rest).map(Mutation::Dissolve),
            "balance" | "rewrite" | "refactor" | "resub" | "fraig" | "dc2" | "fx" => fault_hooks()
                .into_iter()
                .find(|(p, n, _)| *p == group && *n == rest)
                .map(|(p, n, f)| Mutation::Command(p, n, f)),
            "resource_share" => ShareFault::parse(rest).map(Mutation::ResourceShare),
            "expand_array_get" => ExpandFault::parse(rest).map(Mutation::ExpandArrayGet),
            "expand_shiftx" => ShiftxFault::parse(rest).map(Mutation::ExpandShiftx),
            "predecode" => PredecodeFault::parse(rest).map(Mutation::Predecode),
            "techmap" => TechmapFault::parse(rest).map(Mutation::Techmap),
            "expand_mul" => MulFault::parse(rest).map(Mutation::ExpandMul),
            "legalize_booth" => BoothFault::parse(rest).map(Mutation::LegalizeBooth),
            "mark_array_reads" => MarkFault::parse(rest).map(Mutation::MarkArrayReads),
            "refine_undef" => RefineFault::parse(rest).map(Mutation::RefineUndef),
            "csa_merge" => CsaFault::parse(rest).map(Mutation::CsaMerge),
            "sroa" => SroaFault::parse(rest).map(Mutation::Sroa),
            "retype_array_reg" => RetypeFault::parse(rest).map(Mutation::RetypeArrayReg),
            "flatten_array_reg" => FlattenFault::parse(rest).map(Mutation::FlattenArrayReg),
            "split_hold_runs" => SplitFault::parse(rest).map(Mutation::SplitHoldRuns),
            "memory_share" => MemoryShareFault::parse(rest).map(Mutation::MemoryShare),
            "memory_map" => MemoryMapFault::parse(rest).map(Mutation::MemoryMap),
            "legalize_dff" => DffFault::parse(rest).map(Mutation::LegalizeDff),
            "clock_gating" => ClockGateFault::parse(rest).map(Mutation::ClockGating),
            "inline" => PinFault::parse(rest).map(Mutation::Pins),
            "port_constants" => FactFault::parse(rest).map(Mutation::PortFacts),
            "uniquify" => UniquifyFault::parse(rest).map(Mutation::Uniquify),
            "insert_ties" => match rest {
                "wrong_value" => Some(Mutation::Ties(TieFault::WrongValue)),
                "skip_load" => Some(Mutation::Ties(TieFault::SkipLoad)),
                _ => None,
            },
            _ => None,
        });
        found.ok_or_else(|| {
            Diagnostic::new(
                SYN1506,
                format!(
                    "`{name}` is no mutation: use `fold.<fault>`, `width_reduce.<rule>`, `facts.<rule>`, `dce.read_register`, `dce.ignore_keep`, `dce.read_at_one_instance`, `dce.register_filter`, `dce.crosses_block`, `gvn.<fault>`, `strash.<fault>`, `resource_share.<fault>`, `expand_array_get.<fault>`, `expand_mul.<fault>`, `legalize_booth.<fault>`, `csa_merge.<fault>`, `sroa.<fault>`, `memory_map.<fault>`, `legalize_dff.<fault>`, `clock_gating.<fault>`, `inline.<fault>`, `port_constants.<fault>`, `uniquify.<fault>`, `insert_ties.wrong_value`, `insert_ties.skip_load`, `ff_extract.onehot_unproved`, `ff_extract.onehot_no_assumptions`, `ff_extract.onehot_total`, `ff_extract.onehot_flip_hold`, `ff_extract.onehot_flip_reset`, `ff_extract.onehot_in_place`, `ff_extract.onehot_drop_hold_bit`, `ff_extract.onehot_no_cond_entry`, `ff_extract.onehot_cond_flip`, `ff_extract.onehot_no_window`, `ff_extract.onehot_rest_held`, `ff_extract.onehot_join_cond`, `lower.bitcast_swaps_low_bits`, `lower.bitcast_closes_open_bits`, `lower.freeze_keeps_open_bits`, `lower.macc_sign_dropped`, `lower.macc_baugh_wooley_sign_positive`, `lower.macc_sub_pow_noop`, `lower.macc_shift_ignored`, `lower.macc_constant_dropped` or `lower.macc_csd_sign_flipped`"
                ),
            )
        })
    }

    /// The name of the mutation, as `parse` takes it (`group.fault`).
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Mutation::Fold(m) => {
                let n = FOLD_MUTATIONS
                    .iter()
                    .find(|(_, f)| f == m)
                    .map_or("?", |(n, _)| *n);
                format!("fold.{n}")
            }
            Mutation::WidthReduce(r) => format!("width_reduce.{}", r.name()),
            Mutation::Facts(r) => format!("facts.{}", r.name()),
            Mutation::Dce(DceFault::ReadRegister) => "dce.read_register".to_owned(),
            Mutation::Dce(DceFault::IgnoreKeep) => "dce.ignore_keep".to_owned(),
            Mutation::Dce(DceFault::ReadAtOneInstance) => "dce.read_at_one_instance".to_owned(),
            Mutation::Dce(DceFault::RegisterFilter) => "dce.register_filter".to_owned(),
            Mutation::Dce(DceFault::CrossesBlock) => "dce.crosses_block".to_owned(),
            Mutation::Ties(TieFault::WrongValue) => "insert_ties.wrong_value".to_owned(),
            Mutation::Ties(TieFault::SkipLoad) => "insert_ties.skip_load".to_owned(),
            Mutation::Lower(CastFault::None) => "lower.none".to_owned(),
            Mutation::Lower(CastFault::BitcastSwapsLowBits) => {
                "lower.bitcast_swaps_low_bits".to_owned()
            }
            Mutation::Lower(CastFault::MaccSignDropped) => "lower.macc_sign_dropped".to_owned(),
            Mutation::Lower(CastFault::MaccBaughWooleySignPositive) => {
                "lower.macc_baugh_wooley_sign_positive".to_owned()
            }
            Mutation::Lower(CastFault::MaccSubPowNoop) => "lower.macc_sub_pow_noop".to_owned(),
            Mutation::Lower(CastFault::MaccShiftIgnored) => "lower.macc_shift_ignored".to_owned(),
            Mutation::Lower(CastFault::MaccConstantDropped) => {
                "lower.macc_constant_dropped".to_owned()
            }
            Mutation::Lower(CastFault::MaccCsdSignFlipped) => {
                "lower.macc_csd_sign_flipped".to_owned()
            }
            Mutation::Lower(CastFault::ProductExtIgnored) => "lower.product_ext_ignored".to_owned(),
            Mutation::Lower(CastFault::ProductConstIgnored) => {
                "lower.product_const_ignored".to_owned()
            }
            Mutation::Gvn(f) => format!("gvn.{}", f.name()),
            Mutation::FfExtract(f) => format!("ff_extract.{}", f.name()),
            Mutation::Strash(f) => format!("strash.{}", f.name()),
            Mutation::ExpandXor(f) => format!("expand_xor.{}", f.name()),
            Mutation::Dissolve(f) => format!("dissolve_adders.{}", f.name()),
            Mutation::Command(p, n, _) => format!("{p}.{n}"),
            Mutation::ResourceShare(f) => format!("resource_share.{}", f.name()),
            Mutation::ExpandArrayGet(f) => format!("expand_array_get.{}", f.name()),
            Mutation::ExpandShiftx(f) => format!("expand_shiftx.{}", f.name()),
            Mutation::Predecode(f) => format!("predecode.{}", f.name()),
            Mutation::Techmap(f) => format!("techmap.{}", f.name()),
            Mutation::ExpandMul(f) => format!("expand_mul.{}", f.name()),
            Mutation::LegalizeBooth(f) => format!("legalize_booth.{}", f.name()),
            Mutation::MarkArrayReads(f) => format!("mark_array_reads.{}", f.name()),
            Mutation::RefineUndef(f) => format!("refine_undef.{}", f.name()),
            Mutation::CsaMerge(f) => format!("csa_merge.{}", f.name()),
            Mutation::Sroa(f) => format!("sroa.{}", f.name()),
            Mutation::RetypeArrayReg(f) => format!("retype_array_reg.{}", f.name()),
            Mutation::FlattenArrayReg(f) => format!("flatten_array_reg.{}", f.name()),
            Mutation::SplitHoldRuns(f) => format!("split_hold_runs.{}", f.name()),
            Mutation::MemoryShare(f) => format!("memory_share.{}", f.name()),
            Mutation::MemoryMap(f) => format!("memory_map.{}", f.name()),
            Mutation::LegalizeDff(f) => format!("legalize_dff.{}", f.name()),
            Mutation::ClockGating(f) => format!("clock_gating.{}", f.name()),
            Mutation::Pins(f) => format!("inline.{}", f.name()),
            Mutation::PortFacts(f) => format!("port_constants.{}", f.name()),
            Mutation::Uniquify(f) => format!("uniquify.{}", f.name()),
        }
    }

    /// Every mutation, in a fixed order.
    #[must_use]
    pub fn all() -> Vec<Mutation> {
        let mut v: Vec<Mutation> = FOLD_MUTATIONS
            .iter()
            .map(|(_, m)| Mutation::Fold(*m))
            .collect();
        v.extend(NarrowRule::ALL.iter().map(|r| Mutation::WidthReduce(*r)));
        v.extend(FactRule::ALL.iter().map(|r| Mutation::Facts(*r)));
        v.extend(NumberFault::ALL.iter().map(|f| Mutation::Gvn(*f)));
        v.extend(StrashFault::ALL.iter().map(|f| Mutation::Strash(*f)));
        v.extend(ExpandXorFault::ALL.iter().map(|f| Mutation::ExpandXor(*f)));
        v.extend(DissolveFault::ALL.iter().map(|f| Mutation::Dissolve(*f)));
        v.extend(
            fault_hooks()
                .into_iter()
                .map(|(p, n, f)| Mutation::Command(p, n, f)),
        );
        v.extend(ShareFault::ALL.iter().map(|f| Mutation::ResourceShare(*f)));
        v.extend(
            ExpandFault::ALL
                .iter()
                .map(|f| Mutation::ExpandArrayGet(*f)),
        );
        v.extend(ShiftxFault::ALL.iter().map(|f| Mutation::ExpandShiftx(*f)));
        v.extend(PredecodeFault::ALL.iter().map(|f| Mutation::Predecode(*f)));
        v.extend(TechmapFault::ALL.iter().map(|f| Mutation::Techmap(*f)));
        v.extend(MulFault::ALL.iter().map(|f| Mutation::ExpandMul(*f)));
        v.extend(BoothFault::ALL.iter().map(|f| Mutation::LegalizeBooth(*f)));
        v.extend(MarkFault::ALL.iter().map(|f| Mutation::MarkArrayReads(*f)));
        v.extend(RefineFault::ALL.iter().map(|f| Mutation::RefineUndef(*f)));
        v.extend(CsaFault::ALL.iter().map(|f| Mutation::CsaMerge(*f)));
        v.extend(SroaFault::ALL.iter().map(|f| Mutation::Sroa(*f)));
        v.extend(
            RetypeFault::ALL
                .iter()
                .map(|f| Mutation::RetypeArrayReg(*f)),
        );
        v.extend(
            FlattenFault::ALL
                .iter()
                .map(|f| Mutation::FlattenArrayReg(*f)),
        );
        v.extend(SplitFault::ALL.iter().map(|f| Mutation::SplitHoldRuns(*f)));
        v.extend(
            MemoryShareFault::ALL
                .iter()
                .map(|f| Mutation::MemoryShare(*f)),
        );
        v.extend(MemoryMapFault::ALL.iter().map(|f| Mutation::MemoryMap(*f)));
        v.extend(DffFault::ALL.iter().map(|f| Mutation::LegalizeDff(*f)));
        v.extend(
            ClockGateFault::ALL
                .iter()
                .map(|f| Mutation::ClockGating(*f)),
        );
        v.extend(PinFault::ALL.iter().map(|f| Mutation::Pins(*f)));
        v.extend(FactFault::ALL.iter().map(|f| Mutation::PortFacts(*f)));
        v.extend(UniquifyFault::ALL.iter().map(|f| Mutation::Uniquify(*f)));
        v.push(Mutation::Dce(DceFault::ReadRegister));
        v.push(Mutation::Dce(DceFault::IgnoreKeep));
        v.push(Mutation::Dce(DceFault::ReadAtOneInstance));
        v.push(Mutation::Dce(DceFault::RegisterFilter));
        v.push(Mutation::Dce(DceFault::CrossesBlock));
        v.push(Mutation::Ties(TieFault::WrongValue));
        v.push(Mutation::Ties(TieFault::SkipLoad));
        v.extend(ControlFault::ALL.iter().map(|f| Mutation::FfExtract(*f)));
        v.push(Mutation::Lower(CastFault::BitcastSwapsLowBits));
        v.push(Mutation::Lower(CastFault::MaccSignDropped));
        v.push(Mutation::Lower(CastFault::MaccBaughWooleySignPositive));
        v.push(Mutation::Lower(CastFault::MaccSubPowNoop));
        v.push(Mutation::Lower(CastFault::MaccShiftIgnored));
        v.push(Mutation::Lower(CastFault::MaccConstantDropped));
        v.push(Mutation::Lower(CastFault::MaccCsdSignFlipped));
        v.push(Mutation::Lower(CastFault::ProductExtIgnored));
        v.push(Mutation::Lower(CastFault::ProductConstIgnored));
        v
    }
}

/// A Word IR read from text, with the database that holds its regions.
pub struct WordText {
    db: Db,
    /// The Word IR.
    pub ir: WordIr,
    /// The undef records that the passes of [`run_word`] wrote (the merges of `gvn`), one run
    /// for each pass that wrote any. Not part of the text of the IR.
    pub undef: UndefRecords,
}

impl WordText {
    /// Reads the canonical text of a Word IR. `file` names the text in the diagnostics.
    ///
    /// # Errors
    /// The diagnostics of the reader (`WRD0201` to `WRD0207`, then the verifier's).
    pub fn read(text: &str, file: &str) -> Result<WordText, Vec<Diagnostic>> {
        let mut db = Db::new();
        let mut txn = db.begin();
        let (ir, _) = craft_word::text::parse(text, file, &mut txn)?;
        let _ = txn.commit("pass.word");
        Ok(WordText {
            db,
            ir,
            undef: UndefRecords::default(),
        })
    }

    /// The canonical text of the IR.
    #[must_use]
    pub fn print(&self) -> String {
        craft_word::text::print(&self.ir, &self.db.snapshot().design)
    }

    /// The text of the IR followed by the undef records, one line each (`// undef: <module>
    /// anchor <anchor> = <value>`), for the pass tests.
    #[must_use]
    pub fn print_with_records(&self) -> String {
        let mut out = self.print();
        for r in self.undef.rows() {
            let _ = writeln!(out, "{r}");
        }
        out
    }

    /// The database that holds the regions of the text, for a host that runs passes which read
    /// more of the design.
    #[must_use]
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The datapath regions of the text.
    #[must_use]
    pub fn regions(&self) -> DpRegionTable {
        self.db.snapshot().design.dp_regions.clone()
    }
}

/// A Bit IR read from text, with the database that holds its regions.
pub struct BitText {
    db: Db,
    /// The Bit IR.
    pub ir: BitIr,
    /// The lines of the clock roots of the last `clock_gating` run with
    /// `constraint_roots`: the count, then each note; printed as `// roots` and `// note` lines.
    pub notes: Vec<String>,
}

impl BitText {
    /// Reads the canonical text of a Bit IR. `file` names the text in the diagnostics.
    ///
    /// # Errors
    /// The diagnostics of the reader (`BIT0601` to `BIT0607`, then the verifier's).
    pub fn read(text: &str, file: &str) -> Result<BitText, Vec<Diagnostic>> {
        let mut db = Db::new();
        let mut txn = db.begin();
        let ir = craft_bit::text::parse(text, file, &mut txn)?;
        let _ = txn.commit("pass.bit");
        Ok(BitText {
            db,
            ir,
            notes: Vec::new(),
        })
    }

    /// Stores the constraints `cmds` of the file `name` in the database of the text, in the mode
    /// `mode`, for the passes that read the constraints (`clock_gating` with
    /// `constraint_roots`).
    ///
    /// # Errors
    /// The error of the database when it refuses the file.
    pub fn add_constraints(
        &mut self,
        name: &str,
        mode: &str,
        cmds: Vec<craft_db::constraints::Constraint>,
    ) -> Result<(), Diagnostic> {
        let mut t = self.db.begin();
        t.add_constraints(name, mode, cmds)
            .map_err(Diagnostic::from)?;
        let _ = t.commit("pass.constraints");
        Ok(())
    }

    /// A Bit IR with the database `db` that holds its regions, for a test that gives the
    /// database more than a text does (a library set that is set already).
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn from_parts(db: Db, ir: BitIr) -> BitText {
        BitText {
            db,
            ir,
            notes: Vec::new(),
        }
    }

    /// The canonical text of the IR, then one line for each live region with an arithmetic
    /// record (`// record <name> <kind> parent <name or ->`), in ID order: the regions that a
    /// lowering with the marks made and that no pass ended.
    #[must_use]
    pub fn print(&self) -> String {
        use craft_core::names::NameLookup as _;
        let snap = self.db.snapshot();
        let d = &snap.design;
        let mut out = craft_bit::text::print(&self.ir, d);
        let name = |r: DpRegionId| d.name(*d.dp_regions.name.get(r.raw())).to_owned();
        for k in 0..d.dp_regions.len() {
            let r = DpRegionId::new(k);
            if !d.dp_regions.is_alive(r) {
                continue;
            }
            if let Some(rec) = d.dp_regions.record(r) {
                let parent = rec.parent.map_or_else(|| "-".to_owned(), name);
                let _ = writeln!(out, "// record {} {:?} parent {parent}", name(r), rec.kind);
            }
        }
        for line in &self.notes {
            let _ = writeln!(out, "// {line}");
        }
        out
    }

    /// The database that holds the regions of the text, for a host that runs passes which read
    /// more of the design.
    #[must_use]
    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The datapath regions of the text.
    #[must_use]
    pub fn regions(&self) -> DpRegionTable {
        self.db.snapshot().design.dp_regions.clone()
    }
}

fn err(code: Code, message: String) -> Diagnostic {
    Diagnostic::new(code, message)
}

/// Reads `text` as a pipeline of the IR `ir`, and gives the passes in the order they run.
fn passes(text: &str, ir: IrKind) -> Result<Vec<PassSpec>, Diagnostic> {
    let pipeline = Pipeline::parse(text).map_err(|e| {
        err(
            SYN1501,
            format!("pipeline `{text}`, column {}: {}", e.column, e.message),
        )
    })?;
    if pipeline.anchor != ir {
        return Err(err(
            SYN1502,
            format!(
                "pipeline `{text}` is anchored on `{}`, but the command works on `{}`",
                pipeline.anchor.anchor(),
                ir.anchor()
            ),
        ));
    }
    if let Some(next) = pipeline.next.first() {
        return Err(err(
            SYN1507,
            format!(
                "pipeline `{text}`, column {}: the segment on `{}` follows a pass that changes the IR, which this command does not run",
                next.column,
                next.anchor.anchor()
            ),
        ));
    }
    let mut out = Vec::new();
    for item in &pipeline.items {
        match item {
            Item::Pass(p) => out.push(p.clone()),
            Item::Nest(n) => {
                return Err(err(
                    SYN1505,
                    format!(
                        "pipeline `{text}`, column {}: the passes here run their units in parallel and take no `{}(..)` nest",
                        n.column, n.unit
                    ),
                ));
            }
        }
    }
    Ok(out)
}

fn unknown_pass(spec: &PassSpec, hosted: &[PassMeta]) -> Diagnostic {
    let names: Vec<&str> = hosted.iter().map(|m| m.name).collect();
    err(
        SYN1503,
        format!(
            "column {}: `{}` is not a pass that can run on this IR text; the passes are {}",
            spec.column,
            spec.name,
            names.join(", ")
        ),
    )
}

fn bool_option(spec: &PassSpec, key: &str, value: &KnobValue) -> Result<bool, Diagnostic> {
    match value {
        KnobValue::Bool(b) => Ok(*b),
        other => Err(err(
            SYN1504,
            format!(
                "column {}: option `{key}` of `{}` is a boolean, not {other:?}",
                spec.column, spec.name
            ),
        )),
    }
}

fn no_options(spec: &PassSpec) -> Result<(), Diagnostic> {
    match spec.options.first() {
        None => Ok(()),
        Some((k, _)) => Err(err(
            SYN1504,
            format!(
                "column {}: `{}` has no option `{k}`",
                spec.column, spec.name
            ),
        )),
    }
}

const FLAGS: &[(&str, FoldFlag)] = &[
    ("arms", FoldFlag::Arms),
    ("decoders", FoldFlag::Decoders),
    ("min_max", FoldFlag::MinMax),
    ("sub_compare", FoldFlag::SubCompare),
    ("add_eq", FoldFlag::AddEq),
    ("add_eq_shared", FoldFlag::AddEqShared),
    ("add_ult", FoldFlag::AddUlt),
];

/// The Word IR passes of a pipeline text, built with their options and the mutation.
enum WordPass {
    FfExtract(FfExtract),
    Canonicalize(Canonicalize),
    WidthReduce(WidthReduce),
    Gvn(Gvn),
    ResourceShare(ResourceShare),
    MemoryShare(MemoryShare),
    MemoryMap(MemoryMap),
    Sroa(Sroa),
    RetypeArrayReg(RetypeArrayReg),
    FlattenArrayReg(FlattenArrayReg),
    SplitHoldRuns(SplitHoldRuns),
    ExpandArrayGet(ExpandArrayGet),
    ExpandShiftx(ExpandShiftx),
    Predecode(Predecode),
    ExpandMul(ExpandMul),
    LegalizeBooth(LegalizeBooth),
    MarkArrayReads(MarkArrayReads),
    RefineUndef(RefineUndef),
    CsaMerge(CsaMerge),
    /// The pass that hands the Bit IR over; it ends its segment.
    Lower(CastFault),
}

/// The passes that run on a Word IR text.
pub const WORD_PASSES: &[PassMeta] = &[
    FfExtract::META,
    Canonicalize::META,
    WidthReduce::META,
    Gvn::META,
    ResourceShare::META,
    MemoryShare::META,
    MemoryMap::META,
    RetypeArrayReg::META,
    FlattenArrayReg::META,
    Sroa::META,
    SplitHoldRuns::META,
    ExpandArrayGet::META,
    ExpandShiftx::META,
    Predecode::META,
    ExpandMul::META,
    LegalizeBooth::META,
    MarkArrayReads::META,
    RefineUndef::META,
    CsaMerge::META,
    Lower::META,
];

fn canonicalize_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut opts = FoldOpts::all();
    for (k, v) in &spec.options {
        // `undef` is the one option with the inverted sense: off turns the rule
        // `undef_arm` off.
        if k == "undef" {
            opts = opts.with(FoldFlag::NoUndefArm, !bool_option(spec, k, v)?);
            continue;
        }
        let Some((_, flag)) = FLAGS.iter().find(|(n, _)| n == k) else {
            return Err(err(
                SYN1504,
                format!(
                    "column {}: `canonicalize` has no option `{k}`; the options are {}, undef",
                    spec.column,
                    FLAGS.iter().map(|f| f.0).collect::<Vec<_>>().join(", ")
                ),
            ));
        };
        opts = opts.with(*flag, bool_option(spec, k, v)?);
    }
    if let Some(Mutation::Fold(m)) = mutation {
        opts = opts.mutated(m);
    }
    Ok(WordPass::Canonicalize(Canonicalize::with(opts)))
}

/// The pass `expand_array_get` of a pipeline text.
fn expand_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = ExpandArrayGet::from_knobs(&host_env("expand").knobs)?;
    for (k, v) in &spec.options {
        if k != "decoded" {
            return Err(err(
                SYN1504,
                format!(
                    "column {}: `expand_array_get` has no option `{k}`; the option is decoded",
                    spec.column
                ),
            ));
        }
        p.cfg.decoded = bool_option(spec, k, v)?;
    }
    if let Some(Mutation::ExpandArrayGet(f)) = mutation {
        p.cfg.fault = Some(f);
    }
    Ok(WordPass::ExpandArrayGet(p))
}

/// The pass `expand_shiftx` of a pipeline text.
fn extract_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = ExpandShiftx::from_knobs(&host_env("expand").knobs)?;
    for (k, v) in &spec.options {
        if k != "tree" {
            return Err(err(
                SYN1504,
                format!(
                    "column {}: `expand_shiftx` has no option `{k}`; the option is tree",
                    spec.column
                ),
            ));
        }
        p.cfg.tree = bool_option(spec, k, v)?;
    }
    if let Some(Mutation::ExpandShiftx(f)) = mutation {
        p.cfg.fault = Some(f);
    }
    Ok(WordPass::ExpandShiftx(p))
}

/// The pass `csa_merge` of a pipeline text.
fn csa_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = CsaMerge::from_knobs(&host_env("csa_merge").knobs)?;
    for (k, v) in &spec.options {
        match k.as_str() {
            "trees" => p.cfg.off = !bool_option(spec, k, v)?,
            "exact_extensions" => p.cfg.exact = bool_option(spec, k, v)?,
            _ => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: `csa_merge` has no option `{k}`; the options are trees and exact_extensions",
                        spec.column
                    ),
                ));
            }
        }
    }
    if let Some(Mutation::CsaMerge(f)) = mutation {
        p.cfg.fault = Some(f);
    }
    Ok(WordPass::CsaMerge(p))
}

/// The pass `memory_share` of a pipeline text.
fn memory_share_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = MemoryShare::default();
    for (k, v) in &spec.options {
        if k != "conflicts" {
            return Err(err(
                SYN1504,
                format!(
                    "column {}: `memory_share` has no option `{k}`; the option is conflicts",
                    spec.column
                ),
            ));
        }
        p.cfg.conflicts = Some(u64::try_from(int_option(spec, k, v, 1, 1_000_000)?).unwrap_or(1));
    }
    if let Some(Mutation::MemoryShare(f)) = mutation {
        p.cfg.fault = Some(f);
    }
    Ok(WordPass::MemoryShare(p))
}

/// The pass `memory_map` of a pipeline text.
fn memory_map_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = MemoryMap::from_knobs(&host_env("memory_map").knobs)?;
    no_options(spec)?;
    if let Some(Mutation::MemoryMap(f)) = mutation {
        p.cfg.fault = Some(f);
    }
    Ok(WordPass::MemoryMap(p))
}

/// The pass `retype_array_reg` of a pipeline text.
fn retype_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = RetypeArrayReg::default();
    no_options(spec)?;
    if let Some(Mutation::RetypeArrayReg(f)) = mutation {
        p.fault = Some(f);
    }
    Ok(WordPass::RetypeArrayReg(p))
}

/// The pass `flatten_array_reg` of a pipeline text.
fn flatten_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = FlattenArrayReg::default();
    no_options(spec)?;
    if let Some(Mutation::FlattenArrayReg(f)) = mutation {
        p.fault = Some(f);
    }
    Ok(WordPass::FlattenArrayReg(p))
}

/// The pass `split_hold_runs` of a pipeline text.
fn split_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = SplitHoldRuns::default();
    no_options(spec)?;
    if let Some(Mutation::SplitHoldRuns(f)) = mutation {
        p.fault = Some(f);
    }
    Ok(WordPass::SplitHoldRuns(p))
}

/// The pass `sroa` of a pipeline text.
fn sroa_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = Sroa::from_knobs(&host_env("sroa").knobs)?;
    no_options(spec)?;
    if let Some(Mutation::Sroa(f)) = mutation {
        p.cfg.fault = Some(f);
    }
    Ok(WordPass::Sroa(p))
}

/// The pass `predecode` of a pipeline text.
fn predecode_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    no_options(spec)?;
    let mut p = Predecode::new();
    if let Some(Mutation::Predecode(f)) = mutation {
        p.fault = Some(f);
    }
    Ok(WordPass::Predecode(p))
}

/// The pass `expand_mul` of a pipeline text.
fn mul_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    no_options(spec)?;
    let mut p = ExpandMul::new();
    if let Some(Mutation::ExpandMul(f)) = mutation {
        p.fault = Some(f);
    }
    Ok(WordPass::ExpandMul(p))
}

/// The pass `legalize_booth` of a pipeline text: the options `rows`, `mode` and `margin_pct` are
/// its knobs `synth.word.legalize_booth.*`. The delays of the estimate are those of the library
/// set of the text when it has one (see [`word_segment`]), else the unit delays.
fn booth_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    let mut p = LegalizeBooth::from_knobs(&host_env("legalize_booth").knobs)?;
    for (k, v) in &spec.options {
        match (k.as_str(), v) {
            ("rows", _) => p.cfg.rows = bool_option(spec, k, v)?,
            ("mode", KnobValue::Str(m)) if BoothMode::parse(m).is_some() => {
                p.cfg.mode = BoothMode::parse(m).unwrap_or_default();
            }
            ("margin_pct", KnobValue::Float(f)) if (0.0..=100.0).contains(f) => {
                p.cfg.margin_pct = *f;
            }
            ("margin_pct", KnobValue::Int(i)) if (0..=100).contains(i) => {
                p.cfg.margin_pct = f64::from(i32::try_from(*i).unwrap_or(0));
            }
            ("mode" | "margin_pct", other) => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: option `{k}` of `legalize_booth` takes {}, not {other:?}",
                        spec.column,
                        if k == "mode" {
                            "auto, always or never"
                        } else {
                            "a number from 0 to 100"
                        }
                    ),
                ));
            }
            _ => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: `legalize_booth` has no option `{k}`; the options are rows, mode and margin_pct",
                        spec.column
                    ),
                ));
            }
        }
    }
    if let Some(Mutation::LegalizeBooth(f)) = mutation {
        p.cfg.fault = Some(f);
    }
    Ok(WordPass::LegalizeBooth(p))
}

fn word_pass(spec: &PassSpec, mutation: Option<Mutation>) -> Result<WordPass, Diagnostic> {
    match spec.name.as_str() {
        n if n == FfExtract::META.name => {
            no_options(spec)?;
            let mut p = FfExtract::default();
            if let Some(Mutation::FfExtract(f)) = mutation {
                p.fault = f;
            }
            Ok(WordPass::FfExtract(p))
        }
        n if n == Canonicalize::META.name => canonicalize_pass(spec, mutation),
        n if n == WidthReduce::META.name => {
            let mut p = WidthReduce::default();
            for (k, v) in &spec.options {
                if k != "facts" {
                    return Err(err(
                        SYN1504,
                        format!(
                            "column {}: `narrow` has no option `{k}`; the option is facts",
                            spec.column
                        ),
                    ));
                }
                p.facts = bool_option(spec, k, v)?;
            }
            match mutation {
                Some(Mutation::WidthReduce(r)) => p.mutant = Some(r),
                Some(Mutation::Facts(r)) => p.fact_mutant = Some(r),
                _ => {}
            }
            Ok(WordPass::WidthReduce(p))
        }
        n if n == Gvn::META.name => {
            no_options(spec)?;
            let mut p = Gvn::default();
            if let Some(Mutation::Gvn(f)) = mutation {
                p.fault = Some(f);
            }
            Ok(WordPass::Gvn(p))
        }
        n if n == ResourceShare::META.name => {
            let mut p = ResourceShare::default();
            for (k, v) in &spec.options {
                if k != "conflicts" {
                    return Err(err(
                        SYN1504,
                        format!(
                            "column {}: `resource_share` has no option `{k}`; the option is conflicts",
                            spec.column
                        ),
                    ));
                }
                p.conflicts =
                    Some(u64::try_from(int_option(spec, k, v, 1, 1_000_000)?).unwrap_or(1));
            }
            if let Some(Mutation::ResourceShare(f)) = mutation {
                p.fault = Some(f);
            }
            Ok(WordPass::ResourceShare(p))
        }
        n if n == MemoryShare::META.name => memory_share_pass(spec, mutation),
        n if n == MemoryMap::META.name => memory_map_pass(spec, mutation),
        n if n == Sroa::META.name => sroa_pass(spec, mutation),
        n if n == RetypeArrayReg::META.name => retype_pass(spec, mutation),
        n if n == FlattenArrayReg::META.name => flatten_pass(spec, mutation),
        n if n == SplitHoldRuns::META.name => split_pass(spec, mutation),
        n if n == ExpandArrayGet::META.name => expand_pass(spec, mutation),
        n if n == ExpandShiftx::META.name => extract_pass(spec, mutation),
        n if n == Predecode::META.name => predecode_pass(spec, mutation),
        n if n == ExpandMul::META.name => mul_pass(spec, mutation),
        n if n == LegalizeBooth::META.name => booth_pass(spec, mutation),
        n if n == MarkArrayReads::META.name => {
            no_options(spec)?;
            let mut p = MarkArrayReads::new();
            if let Some(Mutation::MarkArrayReads(f)) = mutation {
                p.fault = Some(f);
            }
            Ok(WordPass::MarkArrayReads(p))
        }
        n if n == RefineUndef::META.name => {
            no_options(spec)?;
            let mut p = RefineUndef::new();
            if let Some(Mutation::RefineUndef(f)) = mutation {
                p.fault = Some(f);
            }
            Ok(WordPass::RefineUndef(p))
        }
        n if n == CsaMerge::META.name => csa_pass(spec, mutation),
        n if n == Lower::META.name => {
            no_options(spec)?;
            let fault = match mutation {
                Some(Mutation::Lower(f)) => f,
                _ => CastFault::None,
            };
            Ok(WordPass::Lower(fault))
        }
        _ => Err(unknown_pass(spec, WORD_PASSES)),
    }
}

/// The environment of a hosted run: the default knobs of the synthesis passes with the self-checks
/// on (`run.self_check`), run seed 1.
fn env(step: &str) -> Env {
    host_env(step)
}

/// The environment of a hosted run, for the passes of other crates that run on IR text (the
/// command crates host their own passes with it): the default knobs of the synthesis passes with
/// the self-checks on, run seed 1, the step named `step`.
#[must_use]
pub fn host_env(step: &str) -> Env {
    let mut env = Env::default();
    for d in crate::knobs::dev_knob_defs()
        .into_iter()
        .chain(TieKnobs::defs())
        .chain(DatapathKnobs::defs())
        .chain(ClockGateKnobs::defs())
        .chain(LogicOptKnobs::defs())
        .chain(DftKnobs::defs())
        .chain(CheckKnobs::defs())
        .chain(SatKnobs::defs())
    {
        env.knobs.insert(d.name, d.default);
    }
    step.clone_into(&mut env.step);
    env.seed = 1;
    env
}

/// The regions that a lowering with the arithmetic marks opened, in ID order from the next free
/// region of the text: name, record and the addends of a counter tree (empty for none).
type Marked = Vec<(String, craft_db::ArithRecord, Vec<craft_db::Addend>)>;

/// The Bit IR of the Word IR `subject`, by the pass `lower` through the runner: the library set
/// of the session (`libs`), the usable cells it gives under `synth.dont_use`. With `marks` the
/// adders, carry chains and counter trees are regions as the stage `lower` makes them
/// ([`LowerOpts::in_flow`]), returned for the caller to add to the database of the text;
/// without, there are no arithmetic regions.
fn lower_word(
    subject: &WordSubject,
    env: &mut Env,
    libs: Option<&Arc<LibSet>>,
    fault: CastFault,
    marks: bool,
) -> Result<(BitSubject, Marked), Diagnostic> {
    let Some(libs) = libs else {
        return Err(err(
            SYN0110,
            "the design holds no library set: run `lib.load` first".to_owned(),
        ));
    };
    let dont_use =
        DontUse::from_knobs(&env.knobs).map_err(|d| fail_in(env, d, "reading synth.dont_use"))?;
    let lib = MatchLib::new(libs, &dont_use)
        .map_err(|d| fail_in(env, d, "reading the usable library"))?;
    let datapath = DatapathKnobs::from_values(&env.knobs)?;
    let base = subject.regions.len();
    let mut opts = if marks {
        LowerOpts::in_flow(datapath.array_marks, base)
    } else {
        LowerOpts::for_flow()
    };
    opts.cast_fault = fault;
    let mut pass = Lower::new(libs, &lib, &subject.regions, base, opts);
    let refinement = LowerRefinement::default();
    let made = run_transition(env, &mut pass, subject, &refinement);
    for d in refinement.take_rest() {
        env.emit(d);
    }
    let (to, _) = made?;
    let rest = &pass.rest;
    let marked = rest
        .regions
        .iter()
        .enumerate()
        .map(|(k, (name, record))| {
            let addends = rest.region_addends.get(k).cloned().unwrap_or_default();
            (name.clone(), *record, addends)
        })
        .collect();
    Ok((to, marked))
}

/// Runs the Word IR passes `list` on `subject`, in order. A `lower` at the end hands the Bit
/// IR over, with the regions it marked when `marks` (see [`lower_word`]).
fn word_segment(
    subject: &mut WordSubject,
    list: &mut [WordPass],
    env: &mut Env,
    libs: Option<&Arc<LibSet>>,
    marks: bool,
) -> Result<Option<(BitSubject, Marked)>, Diagnostic> {
    let n = list.len();
    for (i, p) in list.iter_mut().enumerate() {
        match p {
            WordPass::FfExtract(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::Canonicalize(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::WidthReduce(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::Gvn(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::ResourceShare(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::MemoryShare(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::MemoryMap(p) => {
                p.cfg.evidence = true;
                let check = MemoryMapRefinement::default();
                let ran = run_pass(env, p, subject, &check);
                for d in check.take_rest() {
                    env.emit(d);
                }
                ran?
            }
            WordPass::RetypeArrayReg(p) => run_pass(env, p, subject, &RetypeRefinement::default())?,
            WordPass::FlattenArrayReg(p) => {
                run_pass(env, p, subject, &FlattenRefinement::default())?
            }
            WordPass::SplitHoldRuns(p) => run_pass(env, p, subject, &SplitRefinement)?,
            WordPass::Sroa(p) => {
                p.cfg.evidence = true;
                let check = SroaRefinement::default();
                let ran = run_pass(env, p, subject, &check);
                for d in check.take_rest() {
                    env.emit(d);
                }
                ran?
            }
            WordPass::ExpandArrayGet(p) => {
                p.cfg.evidence = true;
                let check = ExpandRefinement::default();
                let ran = run_pass(env, p, subject, &check);
                for d in check.take_rest() {
                    env.emit(d);
                }
                ran?
            }
            WordPass::ExpandShiftx(p) => {
                p.cfg.evidence = true;
                let check = ExpandRefinement::default();
                let ran = run_pass(env, p, subject, &check);
                for d in check.take_rest() {
                    env.emit(d);
                }
                ran?
            }
            WordPass::Predecode(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::ExpandMul(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::LegalizeBooth(p) => {
                // The delays of the library set of the text, when the estimate reads them.
                if p.cfg.active() && p.cfg.mode == BoothMode::Auto {
                    match libs {
                        Some(libs) => {
                            let dont_use = DontUse::from_knobs(&env.knobs)
                                .map_err(|d| fail_in(env, d, "reading synth.dont_use"))?;
                            let lib = MatchLib::new(libs, &dont_use)
                                .map_err(|d| fail_in(env, d, "reading the usable library"))?;
                            let cfg = std::mem::take(p);
                            *p = cfg.with_lib(&lib);
                        }
                        None => p.with_units("the pass test gives no library set".to_owned()),
                    }
                }
                run_pass(env, p, subject, &WordRefinement)?
            }
            WordPass::MarkArrayReads(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::RefineUndef(p) => run_pass(env, p, subject, &WordRefinement)?,
            WordPass::CsaMerge(p) => run_pass(env, p, subject, &CsaRefinement)?,
            WordPass::Lower(fault) => {
                if i + 1 != n {
                    return Err(err(
                        SYN1508,
                        format!(
                            "`{}` hands the Bit IR over, so it ends its segment: the passes after it need `bit(..)`",
                            Lower::META.name
                        ),
                    ));
                }
                return lower_word(subject, env, libs, *fault, marks).map(Some);
            }
        };
    }
    Ok(None)
}

fn word_subject(text: &WordText) -> WordSubject {
    WordSubject {
        ir: text.ir.clone(),
        regions: text.regions(),
        onehot_conflicts: 1000,
    }
}

/// Runs the Word IR pipeline `pipeline` (`word(canonicalize)`) on `text`. Each pass runs through
/// the runner, with its self-check. A failed pass leaves `text` as the passes before it made
/// it. A pipeline that changes the IR is run by [`run_text`].
///
/// # Errors
/// `SYN1501` to `SYN1506` for the pipeline and the mutation, and whatever the runner and the
/// pass raise.
pub fn run_word(
    text: &mut WordText,
    pipeline: &str,
    mutation: Option<Mutation>,
) -> Result<(), Diagnostic> {
    let specs = passes(pipeline, IrKind::Word)?;
    let mut list = Vec::new();
    for s in &specs {
        list.push(word_pass(s, mutation)?);
    }
    let mut subject = word_subject(text);
    let mut env = env("pass.word");
    if word_segment(&mut subject, &mut list, &mut env, None, false)?.is_some() {
        return Err(err(
            SYN1507,
            format!("pipeline `{pipeline}` changes the IR: run it across IRs"),
        ));
    }
    text.ir = subject.ir;
    for p in &list {
        let records = match p {
            WordPass::Gvn(g) => &g.records,
            WordPass::ExpandArrayGet(e) => &e.records,
            WordPass::ExpandShiftx(e) => &e.records,
            WordPass::RefineUndef(e) => &e.records,
            _ => continue,
        };
        if !records.is_empty() {
            let run = text.undef.next_run();
            let rows: Vec<UndefRecord> = records
                .iter()
                .map(|r| UndefRecord { run, ..r.clone() })
                .collect();
            text.undef = text.undef.appended(&rows);
        }
    }
    Ok(())
}

/// The passes that run on a Bit IR text.
pub const BIT_PASSES: &[PassMeta] = &[
    PortConstants::META,
    Inline::META,
    Dce::META,
    LegalizeDff::META,
    ClockGating::META,
    Strash::META,
    DissolveAdders::META,
    ExpandXor::META,
    LogicCommand::BALANCE,
    LogicCommand::REWRITE,
    LogicCommand::REFACTOR,
    LogicCommand::RESUB,
    LogicCommand::FRAIG,
    LogicCommand::DC2,
    LogicCommand::FX,
];

fn bit_subject(text: &BitText, libs: Option<&Arc<LibSet>>) -> BitSubject {
    BitSubject {
        ir: text.ir.clone(),
        regions: text.regions(),
        libs: libs.cloned(),
        tops: Vec::new(),
        kept: Vec::new(),
    }
}

/// Runs `f` with the options of one pass set as knobs of `env`, and puts the knobs back as they
/// were afterwards, so the options of a pass do not reach the passes after it in its segment.
fn with_knobs<R>(env: &mut Env, set: &[(String, KnobValue)], f: impl FnOnce(&mut Env) -> R) -> R {
    let own = env.knobs.with_options(set);
    let saved = std::mem::replace(&mut env.knobs, own);
    let r = f(env);
    env.knobs = saved;
    r
}

/// The knob of the option `key` of `clock_gating`, with its value checked against the type.
fn clock_gating_option(
    spec: &PassSpec,
    key: &str,
    value: &KnobValue,
) -> Result<(&'static str, KnobValue), Diagnostic> {
    let (knob, int) = match key {
        "min_width" => ("synth.clock_gating.min_width", true),
        "implication" => ("synth.clock_gating.implication", false),
        "implication_conflicts" => ("synth.clock_gating.implication_conflicts", true),
        "max_candidates" => ("synth.clock_gating.max_candidates", true),
        "hold" => ("synth.clock_gating.hold", false),
        "hold_levels" => ("synth.clock_gating.hold_levels", true),
        "hold_candidates" => ("synth.clock_gating.hold_candidates", true),
        "hold_conflicts" => ("synth.clock_gating.hold_conflicts", true),
        "hold_vars" => ("synth.clock_gating.hold_vars", true),
        "hold_flops" => ("synth.clock_gating.hold_flops", true),
        "hold_cover" => ("synth.clock_gating.hold_cover", false),
        "hold_cover_vars" => ("synth.clock_gating.hold_cover_vars", true),
        "hold_cover_alphas" => ("synth.clock_gating.hold_cover_alphas", true),
        "hold_cover_steps" => ("synth.clock_gating.hold_cover_steps", true),
        "constraint_roots" => ("synth.clock_gating.constraint_roots", false),
        _ => {
            return Err(err(
                SYN1504,
                format!(
                    "column {}: `clock_gating` has no option `{key}`; the options are min_width, implication, implication_conflicts, max_candidates, hold, hold_levels, hold_candidates, hold_conflicts, hold_vars, hold_flops, hold_cover, hold_cover_vars, hold_cover_alphas, hold_cover_steps and constraint_roots",
                    spec.column
                ),
            ));
        }
    };
    match (int, value) {
        (true, KnobValue::Int(_)) | (false, KnobValue::Bool(_)) => Ok((knob, value.clone())),
        (_, other) => Err(err(
            SYN1504,
            format!(
                "column {}: option `{key}` of `clock_gating` is {}, not {other:?}",
                spec.column,
                if int { "an integer" } else { "a boolean" }
            ),
        )),
    }
}

/// Runs the pass `clock_gating` of `spec` on `subject`: the usable cells of the library set
/// `libs` under `synth.dont_use`, the options of `spec` as the knobs `synth.clock_gating.*`.
fn clock_gating_pass(
    subject: &mut BitSubject,
    cons: (&Constraints, &mut Vec<String>),
    spec: &PassSpec,
    mutation: Option<Mutation>,
    env: &mut Env,
    libs: Option<&Arc<LibSet>>,
) -> Result<(), Diagnostic> {
    let Some(libs) = libs else {
        return Err(err(
            SYN1214,
            "the design holds no library set: run `lib.load` first".to_owned(),
        ));
    };
    let mut set = Vec::new();
    for (k, v) in &spec.options {
        let (knob, value) = clock_gating_option(spec, k, v)?;
        set.push((knob.to_owned(), value));
    }
    let fault = match mutation {
        Some(Mutation::ClockGating(f)) => Some(f),
        _ => None,
    };
    with_knobs(env, &set, |env| {
        clock_gating_run(subject, cons, env, libs, fault)
    })
}

/// Runs the pass `clock_gating` on `subject` with the knobs `synth.clock_gating.*` of `env`.
fn clock_gating_run(
    subject: &mut BitSubject,
    (cons, notes): (&Constraints, &mut Vec<String>),
    env: &mut Env,
    libs: &Arc<LibSet>,
    fault: Option<ClockGateFault>,
) -> Result<(), Diagnostic> {
    let opts = ClockGateOpts::from_knobs(
        &ClockGateKnobs::from_values(&env.knobs)?,
        &CheckKnobs::from_values(&env.knobs)?,
        &SatKnobs::from_values(&env.knobs)?,
        env,
    );
    let dont_use =
        DontUse::from_knobs(&env.knobs).map_err(|d| fail_in(env, d, "reading synth.dont_use"))?;
    let lib = MatchLib::new(libs, &dont_use)
        .map_err(|d| fail_in(env, d, "reading the usable library"))?;
    let refinement = ClockGateRefinement::new(opts.reproof);
    let mut pass = ClockGating::new(&lib, opts);
    pass.fault = fault;
    if ClockGateKnobs::from_values(&env.knobs)?.constraint_roots {
        let found = roots_of_design(&subject.ir, cons, libs, None, &env.job, fault)?;
        notes.clear();
        notes.push(format!("roots {}", found.roots.len()));
        notes.extend(
            found
                .notes
                .iter()
                .map(|d| format!("note {}: {}", d.code().as_str(), d.message)),
        );
        pass.roots = found.roots;
    }
    run_pass(env, &mut pass, subject, &refinement)?;
    // With the roots of the constraints in use a case also reads where each trace stopped.
    if pass.roots_in_use() {
        notes.extend(
            pass.notes()
                .iter()
                .filter(|d| d.code().as_str() == "SYN1208")
                .map(|d| format!("note {}: {}", d.code().as_str(), d.message)),
        );
    }
    Ok(())
}

/// The usable flops that the option `flops` of `legalize_dff` lists: each entry is one flop,
/// its controls joined by `+` (`enable`, `sync_reset`, `sync_set`, `clear`, `preset`; `plain` for
/// a flop with none).
fn flop_kinds(spec: &PassSpec, entries: &[String]) -> Result<Vec<FlopKind>, Diagnostic> {
    let mut out = Vec::new();
    for e in entries {
        let mut kind = FlopKind::default();
        for t in e.split('+') {
            match t {
                "plain" => {}
                "enable" => kind.enable = true,
                "sync_reset" => kind.sync_reset = true,
                "sync_set" => kind.sync_set = true,
                "clear" => kind.clear = true,
                "preset" => kind.preset = true,
                _ => {
                    return Err(err(
                        SYN1504,
                        format!(
                            "column {}: `{t}` is no control of a flop in option `flops` of `legalize_dff`; the controls are plain, enable, sync_reset, sync_set, clear and preset, joined by +",
                            spec.column
                        ),
                    ));
                }
            }
        }
        out.push(kind);
    }
    Ok(out)
}

/// Runs the pass `legalize_dff` of `spec` on `subject`. The usable flops are those of the
/// library set `libs` under `synth.dont_use`, or the list of the option `flops`; the option
/// `gating` (`synth.clock_gating.enable`) keeps every enable on its flop.
fn legalize_dff_pass(
    subject: &mut BitSubject,
    spec: &PassSpec,
    mutation: Option<Mutation>,
    env: &mut Env,
    libs: Option<&Arc<LibSet>>,
) -> Result<(), Diagnostic> {
    let (mut flops, mut gating, mut holds) = (None, false, None);
    for (k, v) in &spec.options {
        match (k.as_str(), v) {
            ("flops", KnobValue::List(l)) => flops = Some(flop_kinds(spec, l)?),
            ("gating", _) => gating = bool_option(spec, k, v)?,
            ("holds", KnobValue::Int(n)) if *n >= 1 => {
                holds = Some(u32::try_from(*n).unwrap_or(u32::MAX));
            }
            ("flops", other) => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: option `flops` of `legalize_dff` is a list of strings, not {other:?}",
                        spec.column
                    ),
                ));
            }
            _ => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: `legalize_dff` has no option `{k}` of this value; the options are flops, gating and holds (a width of at least 1)",
                        spec.column
                    ),
                ));
            }
        }
    }
    let carriers = match (flops, libs) {
        (Some(f), _) => {
            let c = Carriers::new(f);
            if gating { c.with_clock_gate() } else { c }
        }
        (None, Some(libs)) => {
            let dont_use = DontUse::from_knobs(&env.knobs)
                .map_err(|d| fail_in(env, d, "reading synth.dont_use"))?;
            let lib = MatchLib::new(libs, &dont_use)
                .map_err(|d| fail_in(env, d, "reading the usable library"))?;
            carriers_of(&lib, gating)
        }
        (None, None) => {
            return Err(err(
                SYN0110,
                "the design holds no library set: run `lib.load` first".to_owned(),
            ));
        }
    };
    let mut pass = LegalizeDff::new(carriers.clone());
    if let Some(w) = holds {
        pass = pass.with_holds(w);
    }
    if let Some(Mutation::LegalizeDff(f)) = mutation {
        pass.fault = Some(f);
    }
    let check = LegalizeRefinement::new(carriers);
    run_pass(env, &mut pass, subject, &check)?;
    for d in check.take_open() {
        env.emit(d);
    }
    Ok(())
}

/// Runs the pass of the script of the logic optimisation that `spec` names (`balance`,
/// `rewrite`, `refactor`, `resub`, `fraig` or `dc2`) on `subject`. The options are the ones of the
/// option table of the pass (`zeros` of `rewrite` and `refactor`, `k` and `n` of `resub` and
/// `conflicts` of `fraig`), each the knob it names, checked against the definition of the knob
/// (type and range); a value that the text does not give is the default of the knob, as in the
/// stage. Another option or a value that the knob refuses is `SYN1504`. The pass runs with its
/// check `CompactionRefinement`; the regions it lost are given back.
fn command_pass(
    subject: &mut BitSubject,
    spec: &PassSpec,
    mutation: Option<Mutation>,
    env: &mut Env,
) -> Result<Vec<DpRegionId>, Diagnostic> {
    let Some(meta) = LogicCommand::METAS.iter().find(|m| m.name == spec.name) else {
        return Err(unknown_pass(spec, BIT_PASSES));
    };
    let defs = LogicOptKnobs::defs();
    let mut set = Vec::new();
    for (k, v) in &spec.options {
        let Some((_, knob)) = meta.options.iter().find(|(o, _)| o == k) else {
            let names: Vec<&str> = meta.options.iter().map(|(o, _)| *o).collect();
            return Err(err(
                SYN1504,
                format!(
                    "column {}: `{}` has no option `{k}`; the options are {}",
                    spec.column,
                    spec.name,
                    if names.is_empty() {
                        "none".to_owned()
                    } else {
                        names.join(", ")
                    }
                ),
            ));
        };
        if let Some(def) = defs.iter().find(|d| d.name == *knob) {
            def.check(v).map_err(|d| {
                err(
                    SYN1504,
                    format!(
                        "column {}: option `{k}` of `{}`: {}",
                        spec.column, spec.name, d.message
                    ),
                )
            })?;
        }
        set.push((k.as_str(), v.clone()));
    }
    let values = env.knobs.with_options(&meta.knob_options(set));
    let mut pass = LogicCommand::from_knobs(&spec.name, &values)?;
    if let Some(Mutation::Command(p, _, f)) = mutation
        && p == spec.name
    {
        pass.faults = f.into();
    }
    let check = pass.check();
    run_pass(env, &mut pass, subject, &check)?;
    // the notes of the roles come in module order; the regions lost are ended by the caller
    // after its segment, as the stage ends them
    for d in std::mem::take(&mut pass.report.notes) {
        env.emit(d);
    }
    Ok(std::mem::take(&mut pass.report.lost))
}

/// The name of the pass `inline`: the copy of every instance into the one root, with a buffer
/// on each pin of the option `pins` (a list of patterns of the pins of the scopes) that a
/// pattern matches.
const INLINE: &str = Inline::META.name;
/// The name of the pass `port_constants`: the facts of the ports of the instances; the option
/// `pins` names the port bits that take none.
const PORT_CONSTANTS: &str = PortConstants::META.name;

/// The patterns of the option `pins` of `spec`; any other option is `SYN1504`.
fn pin_patterns(spec: &PassSpec) -> Result<Vec<String>, Diagnostic> {
    let mut patterns: Vec<String> = Vec::new();
    for (k, v) in &spec.options {
        match (k.as_str(), v) {
            ("pins", KnobValue::List(l)) => patterns.clone_from(l),
            ("blocks", KnobValue::List(_)) => {}
            _ => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: `{}` has no option `{k}` of this type; the options are `pins` and `blocks`, lists of patterns and definition names",
                        spec.column, spec.name
                    ),
                ));
            }
        }
    }
    Ok(patterns)
}

/// The pass `dce` takes the option `blocks` only (the modules the walk does not cross); any other
/// option is `SYN1504`.
fn only_blocks(spec: &PassSpec) -> Result<(), Diagnostic> {
    match spec.options.iter().find(|(k, _)| k != "blocks") {
        None => Ok(()),
        Some((k, _)) => Err(err(
            SYN1504,
            format!(
                "column {}: `{}` has no option `{k}`; the option is `blocks`, a list of definition names",
                spec.column, spec.name
            ),
        )),
    }
}

/// Takes the modules named by the option `blocks` of `spec` as the kept modules of `subject`
/// (the blocks of a hierarchy record in an empty database), as `design.block` marks them.
fn host_blocks(subject: &mut BitSubject, spec: &PassSpec) -> Result<(), Diagnostic> {
    let mut blocks: Vec<String> = Vec::new();
    for (k, v) in &spec.options {
        if let ("blocks", KnobValue::List(l)) = (k.as_str(), v) {
            blocks.clone_from(l);
        }
    }
    if blocks.is_empty() {
        return Ok(());
    }
    let mut db = craft_db::Db::new();
    let rec = blocks
        .iter()
        .fold(craft_db::HierRecord::default(), |r, b| r.with_block(b));
    let mut t = db.begin();
    t.set_extension(Arc::new(rec))
        .map_err(|e| err(SYN1504, format!("column {}: {e}", spec.column)))?;
    let _ = t.commit("blocks");
    let snap = db.snapshot();
    subject.kept = crate::tops::blocks_in(&subject.ir, &snap.design);
    if let Some(missing) = blocks.iter().find(|b| {
        !subject
            .ir
            .modules()
            .into_iter()
            .any(|m| subject.ir.module_name(m) == b.as_str())
    }) {
        return Err(err(
            SYN1511,
            format!(
                "column {}: the block `{missing}` of `{}` is no module of the text",
                spec.column, spec.name
            ),
        ));
    }
    Ok(())
}

/// The boundary pins that the option `pins` of `spec` names on the Bit IR of `subject`, whose
/// one root is the top.
fn host_pins(
    subject: &BitSubject,
    spec: &PassSpec,
    env: &mut Env,
    libs: Option<&Arc<LibSet>>,
) -> Result<Option<Arc<BoundaryPins>>, Diagnostic> {
    let patterns = pin_patterns(spec)?;
    if patterns.is_empty() {
        return Ok(None);
    }
    let Some(libs) = libs else {
        return Err(err(
            SYN0110,
            "the design holds no library set: run `lib.load` first".to_owned(),
        ));
    };
    let dont_use =
        DontUse::from_knobs(&env.knobs).map_err(|d| fail_in(env, d, "reading synth.dont_use"))?;
    let lib = MatchLib::new(libs, &dont_use)
        .map_err(|d| fail_in(env, d, "reading the usable library"))?;
    let top = crate::inline::single_top(&subject.ir.roots())?;
    Ok(boundary_pins(
        env,
        &subject.ir,
        top,
        Some(libs),
        &patterns,
        &subject.kept,
        &lib,
        PIN_MATCH_STEPS,
    )?
    .map(Arc::new))
}

/// The port bits of the instances of the boundaries of `subject` that the option `pins` of `spec`
/// names (no buffer is made): the bits that take no fact.
fn host_surviving_pins(
    subject: &BitSubject,
    spec: &PassSpec,
) -> Result<crate::specialise::PinKeep, Diagnostic> {
    let patterns = pin_patterns(spec)?;
    if patterns.is_empty() || subject.kept.is_empty() {
        return Ok(crate::specialise::PinKeep::new());
    }
    let top = crate::inline::single_top(&subject.ir.roots())?;
    crate::inline::surviving_pin_keep(&subject.ir, top, &subject.kept, &patterns, PIN_MATCH_STEPS)
}

/// Runs the inline of the stage `lower` on the Bit IR of `subject`, whose one root is the top.
fn inline_pass(
    subject: &mut BitSubject,
    spec: &PassSpec,
    mutation: Option<Mutation>,
    env: &mut Env,
    libs: Option<&Arc<LibSet>>,
) -> Result<(), Diagnostic> {
    host_blocks(subject, spec)?;
    let pins = host_pins(subject, spec, env, libs)?;
    subject.tops = subject.ir.roots();
    let mut pass = Inline {
        pins,
        fault: match mutation {
            Some(Mutation::Pins(f)) => Some(f),
            _ => None,
        },
        ..Inline::default()
    };
    run_pass(env, &mut pass, subject, &InlineRefinement::default())?;
    Ok(())
}

/// Runs the facts of the ports on the Bit IR of `subject`.
fn port_constants_pass(
    subject: &mut BitSubject,
    spec: &PassSpec,
    mutation: Option<Mutation>,
    env: &mut Env,
    libs: Option<&Arc<LibSet>>,
) -> Result<(), Diagnostic> {
    host_blocks(subject, spec)?;
    let pins = host_pins(subject, spec, env, libs)?;
    let mut keep = pins.map(|p| p.keep.clone()).unwrap_or_default();
    keep.extend(host_surviving_pins(subject, spec)?);
    subject.tops = subject.ir.roots();
    let mut pass = PortConstants {
        keep,
        fault: match mutation {
            Some(Mutation::PortFacts(f)) => Some(f),
            _ => None,
        },
        ..PortConstants::default()
    };
    let check = PropagationRefinement::default();
    let ran = run_pass(env, &mut pass, subject, &check);
    for d in check.take_rest() {
        env.emit(d);
    }
    ran.map(|_| ())
}

/// Runs the Bit IR passes `specs` on `subject`, in order, and gives the regions to end,
/// ascending: those that `dissolve_adders` ended and those that `expand_xor` and the logic
/// passes lost, as the stage `logic_opt` collects them.
fn bit_segment(
    subject: &mut BitSubject,
    cons: &Constraints,
    notes: &mut Vec<String>,
    specs: &[PassSpec],
    mutation: Option<Mutation>,
    env: &mut Env,
    libs: Option<&Arc<LibSet>>,
) -> Result<Vec<DpRegionId>, Diagnostic> {
    let mut ended: Vec<DpRegionId> = Vec::new();
    for s in specs {
        if s.name == Dce::META.name {
            only_blocks(s)?;
        } else if s.name != ClockGating::META.name
            && s.name != LegalizeDff::META.name
            && s.name != Strash::META.name
            && s.name != DissolveAdders::META.name
            && s.name != ExpandXor::META.name
            && s.name != INLINE
            && s.name != PORT_CONSTANTS
            && !LogicCommand::METAS.iter().any(|m| m.name == s.name)
        {
            return Err(unknown_pass(s, BIT_PASSES));
        }
    }
    for s in specs {
        if s.name == INLINE {
            inline_pass(subject, s, mutation, env, libs)?;
        } else if s.name == PORT_CONSTANTS {
            port_constants_pass(subject, s, mutation, env, libs)?;
        } else if s.name == ClockGating::META.name {
            clock_gating_pass(subject, (cons, &mut *notes), s, mutation, env, libs)?;
        } else if s.name == LegalizeDff::META.name {
            legalize_dff_pass(subject, s, mutation, env, libs)?;
        } else if LogicCommand::METAS.iter().any(|m| m.name == s.name) {
            ended.extend(command_pass(subject, s, mutation, env)?);
        } else if s.name == DissolveAdders::META.name {
            ended.extend(dissolve_pass(subject, s, mutation, env)?);
        } else if s.name == Strash::META.name {
            no_options(s)?;
            let mut pass = Strash::default();
            if let Some(Mutation::Strash(f)) = mutation {
                pass.fault = Some(f);
            }
            run_pass(env, &mut pass, subject, &RewriteRefinement)?;
        } else if s.name == ExpandXor::META.name {
            no_options(s)?;
            let mut pass = ExpandXor::default();
            if let Some(Mutation::ExpandXor(f)) = mutation {
                pass.fault = Some(f);
            }
            run_pass(env, &mut pass, subject, &RewriteRefinement)?;
            ended.extend(pass.report.lost.iter().copied());
        } else {
            let mut pass = Dce::default();
            if let Some(Mutation::Dce(f)) = mutation {
                pass.fault = Some(f);
            }
            // The stage `dce` seals the blocks and the modules with a port bit that a constraint
            // names; a case has no constraints, so only the option `blocks` seals a module.
            subject.kept = Vec::new();
            host_blocks(subject, s)?;
            run_pass(env, &mut pass, subject, &BitRefinement)?;
        }
    }
    ended.sort_unstable();
    ended.dedup();
    Ok(ended)
}

/// Ends the regions `ended` in the text `bit`: their tags (and roles) come off the Bit IR and
/// their records are dissolved in the database of the text, in one transaction, as the stage
/// `logic_opt` ends them.
fn end_regions(bit: &mut BitText, ended: &[DpRegionId]) -> Result<(), Diagnostic> {
    if ended.is_empty() {
        return Ok(());
    }
    if let (Some(ir), _) = bit.ir.clear_dp_regions_batch(ended) {
        bit.ir = ir;
    }
    let mut t = bit.db.begin();
    let live: Vec<DpRegionId> = ended
        .iter()
        .copied()
        .filter(|&r| r.raw() < t.design().dp_regions.len() && t.design().dp_regions.is_alive(r))
        .collect();
    t.dissolve_dp_regions(&live).map_err(Diagnostic::from)?;
    let _ = t.commit("pass.bit.end_regions");
    Ok(())
}

/// Runs `dissolve_adders` (it has no option: another is `SYN1504`) with its check
/// `RewriteRefinement`, and gives the regions it ended.
fn dissolve_pass(
    subject: &mut BitSubject,
    spec: &PassSpec,
    mutation: Option<Mutation>,
    env: &mut Env,
) -> Result<Vec<DpRegionId>, Diagnostic> {
    no_options(spec)?;
    let mut pass = DissolveAdders::default();
    if let Some(Mutation::Dissolve(f)) = mutation {
        pass.fault = Some(f);
    }
    run_pass(env, &mut pass, subject, &RewriteRefinement)?;
    Ok(std::mem::take(&mut pass.report.regions))
}

/// Runs the Bit IR pipeline `pipeline` (`bit(dce)`) on `text`. The tops of the
/// design are the modules that nothing instantiates; the modules that the option `blocks` of
/// `inline` or `port_constants` names are kept. `clock_gating` needs a library set, so it runs
/// through [`run_text`].
///
/// # Errors
/// `SYN1501` to `SYN1505` for the pipeline, and whatever the runner and the pass raise.
pub fn run_bit(
    text: &mut BitText,
    pipeline: &str,
    mutation: Option<Mutation>,
) -> Result<(), Diagnostic> {
    let specs = passes(pipeline, IrKind::Bit)?;
    let mut subject = bit_subject(text, None);
    let mut env = env("pass.bit");
    let cons = text.db().snapshot().design.constraints.clone();
    let mut notes = Vec::new();
    let ended = bit_segment(
        &mut subject,
        &cons,
        &mut notes,
        &specs,
        mutation,
        &mut env,
        None,
    )?;
    text.notes = notes;
    text.ir = subject.ir;
    end_regions(text, &ended)
}

/// An IR text that a pipeline runs on: the subject that the segments of a pipeline hand over.
#[allow(
    clippy::large_enum_variant,
    reason = "one value lives for one pipeline run; a box would add a move to every segment"
)]
pub enum IrText {
    /// A Word IR.
    Word(WordText),
    /// A Bit IR.
    Bit(BitText),
}

impl IrText {
    /// The IR of the text.
    #[must_use]
    pub fn ir(&self) -> IrKind {
        match self {
            IrText::Word(_) => IrKind::Word,
            IrText::Bit(_) => IrKind::Bit,
        }
    }

    /// The canonical text of the IR.
    #[must_use]
    pub fn print(&self) -> String {
        match self {
            IrText::Word(w) => w.print(),
            IrText::Bit(b) => b.print(),
        }
    }
}

/// Runs a pipeline of several segments on `text`: the first segment is anchored on the IR of
/// `text`, a pass that changes the IR ends its segment, and the next segment is anchored on the
/// IR it handed over (`word(width_reduce,lower),bit(dce)`). Every pass runs through the one
/// runner, as in [`run_word`] and [`run_bit`]; the handover is [`craft_pass::run_transition`].
/// `libs` is the library set that `lower` reads. A failed pass drops `text`.
///
/// # Errors
/// `SYN1501` to `SYN1506` for the pipeline, `SYN0110` for a `lower` without a library set, and
/// whatever the runner and the pass raise.
pub fn run_text(
    text: IrText,
    pipeline: &str,
    mutation: Option<Mutation>,
    libs: Option<&Arc<LibSet>>,
) -> Result<IrText, Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        err(
            SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    // The one pass of this host that reads the region records: with it, `lower` marks the
    // arithmetic as the stage `lower` does.
    let marks = parsed.segments().iter().any(|(anchor, items)| {
        *anchor == IrKind::Bit
            && items
                .iter()
                .any(|i| matches!(i, Item::Pass(p) if p.name == DissolveAdders::META.name))
    });
    let mut cur = text;
    for (anchor, items) in parsed.segments() {
        if anchor != cur.ir() {
            return Err(err(
                SYN1502,
                format!(
                    "pipeline `{pipeline}` has a segment on `{}`, but the subject is on `{}` there",
                    anchor.anchor(),
                    cur.ir().anchor()
                ),
            ));
        }
        let mut specs = Vec::new();
        for item in items {
            match item {
                Item::Pass(p) => specs.push(p.clone()),
                Item::Nest(n) => {
                    return Err(err(
                        SYN1505,
                        format!(
                            "pipeline `{pipeline}`, column {}: the passes here run their units in parallel and take no `{}(..)` nest",
                            n.column, n.unit
                        ),
                    ));
                }
            }
        }
        cur = match cur {
            IrText::Word(mut word) => {
                let mut list = Vec::new();
                for s in &specs {
                    list.push(word_pass(s, mutation)?);
                }
                let mut subject = word_subject(&word);
                let mut env = env("pass.word");
                match word_segment(&mut subject, &mut list, &mut env, libs, marks)? {
                    None => {
                        word.ir = subject.ir;
                        IrText::Word(word)
                    }
                    // The database of the text goes with the subject: the regions are its, and
                    // those the lowering marked are added in ID order.
                    Some((bit, marked)) => {
                        let mut db = word.db;
                        add_marked(&mut db, marked)?;
                        IrText::Bit(BitText {
                            db,
                            ir: bit.ir,
                            notes: Vec::new(),
                        })
                    }
                }
            }
            IrText::Bit(mut bit) => {
                let mut subject = bit_subject(&bit, libs);
                let mut env = env("pass.bit");
                let cons = bit.db().snapshot().design.constraints.clone();
                let mut notes = Vec::new();
                let ended = bit_segment(
                    &mut subject,
                    &cons,
                    &mut notes,
                    &specs,
                    mutation,
                    &mut env,
                    libs,
                )?;
                bit.notes = notes;
                bit.ir = subject.ir;
                end_regions(&mut bit, &ended)?;
                IrText::Bit(bit)
            }
        };
    }
    Ok(cur)
}

/// Adds the regions `marked` of a lowering to `db`, in one transaction: each with its record,
/// and the addends of a counter tree on its region.
fn add_marked(db: &mut Db, marked: Marked) -> Result<(), Diagnostic> {
    if marked.is_empty() {
        return Ok(());
    }
    let mut t = db.begin();
    for (name, record, addends) in marked {
        let id = t.add_dp_region_with(&name, record);
        if !addends.is_empty() {
            t.set_dp_addends(id, addends).map_err(Diagnostic::from)?;
        }
    }
    let _ = t.commit("pass.lower.regions");
    Ok(())
}

// ---- the netlist ---------------------------------------------------------------------------------

/// The passes that run on a netlist.
pub const NETLIST_PASSES: &[PassMeta] = &[InsertTies::META, Scan::META];

/// Runs the netlist pipeline `pipeline` (`netlist(insert_ties)`) on `db`, which holds the netlist
/// (the text side, which reads files, is `sc_libbuild::netlist_text`). Each pass runs through
/// the runner on a [`crate::netlist::NetlistSubject`], with its self-check; a failed pass takes
/// its commit back.
///
/// # Errors
/// `SYN1501` to `SYN1506` for the pipeline and the mutation, and whatever the runner and the
/// pass raise.
pub fn run_netlist(
    db: &mut Db,
    pipeline: &str,
    mutation: Option<Mutation>,
) -> Result<(), Diagnostic> {
    let specs = passes(pipeline, IrKind::Netlist)?;
    for s in &specs {
        if s.name != InsertTies::META.name && s.name != Scan::META.name {
            return Err(unknown_pass(s, NETLIST_PASSES));
        }
    }
    with_subject(db, |subject| {
        for spec in &specs {
            if spec.name == Scan::META.name {
                let (mut env, ports) = scan_env(spec)?;
                let mut pass = Scan::new(ports);
                run_pass(&mut env, &mut pass, subject, &craft_pass::NoCheck)?;
                continue;
            }
            let mut env = netlist_env(spec)?;
            let mut pass = InsertTies::default();
            if let Some(Mutation::Ties(f)) = mutation {
                pass.fault = Some(f);
            }
            run_pass(&mut env, &mut pass, subject, &NetlistRefinement)?;
        }
        Ok(())
    })
}

/// The environment and the test port names of the pass `scan` of `spec`: `chains`, `max_length`,
/// `mix`, `gate_test_enable`, `reset_fix`, `no_scan_twin` and `exclude` are the knobs `dft.*`,
/// `scan_enable`, `test_mode` (strings) and `scan_in`, `scan_out` (lists) the names of the test
/// ports, `dont_use` is `synth.dont_use`.
fn scan_env(spec: &PassSpec) -> Result<(Env, ScanPorts), Diagnostic> {
    let mut env = env("pass.netlist");
    let mut ports = ScanPorts::default();
    let defs = DftKnobs::defs();
    for (k, v) in &spec.options {
        let wrong = |what: &str| {
            err(
                SYN1504,
                format!(
                    "column {}: option `{k}` of `scan` is {what}, not {v:?}",
                    spec.column
                ),
            )
        };
        match (k.as_str(), v) {
            ("scan_enable", KnobValue::Str(s)) => ports.scan_enable = Some(s.clone()),
            ("test_mode", KnobValue::Str(s)) => ports.test_mode = Some(s.clone()),
            ("scan_enable" | "test_mode", _) => return Err(wrong("a string")),
            ("scan_in", KnobValue::List(l)) => ports.scan_in.clone_from(l),
            ("scan_out", KnobValue::List(l)) => ports.scan_out.clone_from(l),
            ("dont_use", KnobValue::List(_)) => {
                env.knobs.insert("synth.dont_use".to_owned(), v.clone());
            }
            ("scan_in" | "scan_out" | "dont_use", _) => return Err(wrong("a list of strings")),
            _ => {
                let name = format!("dft.{k}");
                let Some(def) = defs.iter().find(|d| d.name == name) else {
                    return Err(err(
                        SYN1504,
                        format!(
                            "column {}: `scan` has no option `{k}`; the options are scan_enable, test_mode, scan_in, scan_out, dont_use and {}",
                            spec.column,
                            defs.iter()
                                .map(|d| d.name.trim_start_matches("dft."))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ),
                    ));
                };
                let value = def.check(v).map_err(|d| {
                    err(
                        SYN1504,
                        format!(
                            "column {}: option `{k}` of `scan`: {}",
                            spec.column, d.message
                        ),
                    )
                })?;
                env.knobs.insert(name, value);
            }
        }
    }
    Ok((env, ports))
}

/// The environment of one netlist pass: the hosted defaults with the options of `spec` set
/// (`max_fanout` is `tie.max_fanout`, `dont_use` is `synth.dont_use`).
fn netlist_env(spec: &PassSpec) -> Result<Env, Diagnostic> {
    let mut env = env("pass.netlist");
    for (k, v) in &spec.options {
        let (knob, value) = match (k.as_str(), v) {
            ("max_fanout", KnobValue::Int(n)) if (0..=1_000_000).contains(n) => {
                ("tie.max_fanout", v.clone())
            }
            ("max_fanout", KnobValue::Int(n)) => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: option `max_fanout` of `{}` is an integer from 0 to 1000000, not {n}",
                        spec.column, spec.name
                    ),
                ));
            }
            ("dont_use", KnobValue::List(_)) => ("synth.dont_use", v.clone()),
            ("max_fanout" | "dont_use", other) => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: option `{k}` of `{}` is {}, not {other:?}",
                        spec.column,
                        spec.name,
                        if k == "max_fanout" {
                            "an integer"
                        } else {
                            "a list of strings"
                        }
                    ),
                ));
            }
            _ => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: `{}` has no option `{k}`; the options are max_fanout and dont_use",
                        spec.column, spec.name
                    ),
                ));
            }
        };
        env.knobs.insert(knob.to_owned(), value);
    }
    Ok(env)
}

// ---- the technology map ---------------------------------------------------------------------------

/// The passes that run on a Bit IR text and give a netlist.
pub const TECHMAP_PASSES: &[PassMeta] = &[Techmap::META];

/// A netlist that [`run_techmap`] made: the database that holds it and the library set, and the
/// notes of the mapping (those of the sequential mapping, then those of the read-back check).
pub struct Techmapped {
    /// The database of the netlist.
    pub db: Db,
    /// The notes, in the order the command emits them.
    pub notes: Vec<Diagnostic>,
    /// The most exact passes that the area cover of a module ran (`Mapped::exact_passes`).
    pub exact_passes: u32,
}

fn int_option(
    spec: &PassSpec,
    key: &str,
    value: &KnobValue,
    lo: i64,
    hi: i64,
) -> Result<i64, Diagnostic> {
    match value {
        KnobValue::Int(n) if (lo..=hi).contains(n) => Ok(*n),
        other => Err(err(
            SYN1504,
            format!(
                "column {}: option `{key}` of `{}` is an integer from {lo} to {hi}, not {other:?}",
                spec.column, spec.name
            ),
        )),
    }
}

/// The map options of the options of the pass `techmap` in `spec`, and the `dont_use` patterns.
fn techmap_options(spec: &PassSpec) -> Result<(MapOpts, Vec<String>, bool), Diagnostic> {
    // The exact passes as the stage `map` runs them: until one gains nothing, at most the
    // default of `map.exact_passes`.
    let mut opts = MapOpts {
        exact_passes: u8::try_from(crate::MapKnobs::default().exact_passes).unwrap_or(u8::MAX),
        exact_stop: true,
        ..MapOpts::default()
    };
    let mut tied_pins = false;
    let (mut scan, mut twin, mut exclude, mut dont_use) =
        (false, NoScanTwin::Mux, Vec::new(), Vec::new());
    for (k, v) in &spec.options {
        match k.as_str() {
            "cut_size" => opts.cut_size = u8::try_from(int_option(spec, k, v, 2, 6)?).unwrap_or(6),
            "priority_cuts" => {
                opts.priority_cuts = u16::try_from(int_option(spec, k, v, 1, 64)?).unwrap_or(8);
            }
            "multi_output" => opts.multi_output = bool_option(spec, k, v)?,
            "exact_passes" => {
                opts.exact_passes = u8::try_from(int_option(spec, k, v, 0, 64)?).unwrap_or(8);
            }
            "tied_pins" => tied_pins = bool_option(spec, k, v)?,
            "scan" => scan = bool_option(spec, k, v)?,
            "no_scan_twin" => match v {
                KnobValue::Str(s) if s == "mux" => twin = NoScanTwin::Mux,
                KnobValue::Str(s) if s == "exclude" => twin = NoScanTwin::Exclude,
                other => {
                    return Err(err(
                        SYN1504,
                        format!(
                            "column {}: option `no_scan_twin` of `techmap` is `mux` or `exclude`, not {other:?}",
                            spec.column
                        ),
                    ));
                }
            },
            "exclude" | "dont_use" => match v {
                KnobValue::List(l) if k == "exclude" => exclude.clone_from(l),
                KnobValue::List(l) => dont_use.clone_from(l),
                other => {
                    return Err(err(
                        SYN1504,
                        format!(
                            "column {}: option `{k}` of `techmap` is a list of strings, not {other:?}",
                            spec.column
                        ),
                    ));
                }
            },
            _ => {
                return Err(err(
                    SYN1504,
                    format!(
                        "column {}: `techmap` has no option `{k}`; the options are cut_size, priority_cuts, multi_output, tied_pins, exact_passes, scan, no_scan_twin, exclude and dont_use",
                        spec.column
                    ),
                ));
            }
        }
    }
    if scan {
        opts.scan = Some(ScanMap::new(&exclude, twin).map_err(|mut d| d.swap_remove(0))?);
    }
    Ok((opts, dont_use, tied_pins))
}

/// Runs the pipeline `pipeline` (`bit(techmap)`) on `text`: the Bit IR is mapped to the usable
/// cells of `libs` (under `dont_use`) into a database of its own, through the runner, which
/// verifies the Bit IR, the netlist and reads the netlist back against the Bit IR.
///
/// # Errors
/// `SYN1501` to `SYN1505` for the pipeline, and whatever the runner and the pass raise.
pub fn run_techmap(
    text: &BitText,
    pipeline: &str,
    libs: &Arc<LibSet>,
) -> Result<Techmapped, Diagnostic> {
    run_techmap_with(text, pipeline, libs, None)
}

/// As [`run_techmap`], with a fault of the exact passes of the pass (test only).
///
/// # Errors
/// As [`run_techmap`].
pub fn run_techmap_with(
    text: &BitText,
    pipeline: &str,
    libs: &Arc<LibSet>,
    fault: Option<TechmapFault>,
) -> Result<Techmapped, Diagnostic> {
    let specs = passes(pipeline, IrKind::Bit)?;
    let [spec] = &specs[..] else {
        return Err(err(
            SYN1507,
            format!("pipeline `{pipeline}`: the map is the one pass of its pipeline"),
        ));
    };
    if spec.name != Techmap::META.name {
        return Err(unknown_pass(spec, TECHMAP_PASSES));
    }
    let (opts, patterns, tied_pins) = techmap_options(spec)?;
    let mut env = env("pass.bit");
    if !patterns.is_empty() {
        env.knobs
            .insert("synth.dont_use".to_owned(), KnobValue::List(patterns));
    }
    let dont_use = DontUse::from_knobs(&env.knobs)
        .map_err(|d| fail_in(&mut env, d, "reading synth.dont_use"))?;
    let lib = MatchLib::new(libs, &dont_use)
        .map_err(|d| fail_in(&mut env, d, "reading the usable library"))?;
    let lib = lib.with_tied_pins(tied_pins);
    // The database of the text: the datapath regions of the case are in it.
    let mut db = Db::from_snapshot(&text.db.snapshot());
    {
        let mut t = db.begin();
        t.set_libs((**libs).clone())
            .map_err(|e| err(SYN1510, format!("the library set does not set: {e}")))?;
        let _ = t.commit("pass.techmap");
    }
    let from = bit_subject(text, Some(libs));
    let refinement = TechmapRefinement::default();
    let mut pass = Techmap::new(&mut db, libs, &lib, &opts);
    pass.fault = fault;
    let made = run_transition(&mut env, &mut pass, &from, &refinement).map(|_| ());
    let mapped = pass.mapped.take();
    let exact_passes = mapped.as_ref().map_or(0, |m| m.exact_passes);
    let mut notes = mapped.map(|m| m.notes.clone()).unwrap_or_default();
    drop(pass);
    notes.extend(refinement.take_notes());
    made?;
    let (emitted, _) = env.events.take_sorted();
    notes.extend(emitted.into_iter().map(|(_, _, d)| d));
    Ok(Techmapped {
        db,
        notes,
        exact_passes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_options_of_a_pass_are_its_own_and_the_knobs_come_back() {
        let mut env = env("t");
        let before = KnobValue::List(vec!["a*".to_owned()]);
        let own = KnobValue::List(vec!["x*".to_owned()]);
        env.knobs
            .insert("synth.dont_use".to_owned(), before.clone());
        let seen = with_knobs(
            &mut env,
            &[("synth.dont_use".to_owned(), own.clone())],
            |e| e.knobs.get("synth.dont_use").cloned(),
        );
        assert_eq!(seen, Some(own));
        assert_eq!(env.knobs.get("synth.dont_use"), Some(&before));
    }

    #[test]
    fn a_failed_pass_gives_the_knobs_back_too() {
        let mut env = env("t");
        let before = env.knobs.get("logic_opt.conflicts").cloned();
        assert!(
            before.is_some(),
            "the default knobs hold logic_opt.conflicts"
        );
        let r: Result<(), Diagnostic> = with_knobs(
            &mut env,
            &[("logic_opt.conflicts".to_owned(), KnobValue::Int(5))],
            |_| Err(err(SYN1504, "x".to_owned())),
        );
        assert!(r.is_err());
        assert_eq!(env.knobs.get("logic_opt.conflicts").cloned(), before);
    }
}
