//! The Word IR: word-level circuits for synthesis.
//!
//! A [`WordIr`] holds modules of word-level ops over values of a fixed bit width. It is
//! stored in a design as the extension [`ext::WORD`] and as its frozen copy
//! [`ext::WORD_GOLDEN`], and read and written through checkpoint sections. [`verify()`] checks
//! the invariants of a value, and [`eval_comb`] evaluates a module, the one Word IR interpreter.

pub mod affine;
pub mod attach;
pub mod bits;
pub mod codes;
mod decode;
pub mod decoders;
pub mod eval;
pub mod ext;
pub mod facts;
pub mod fold;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod guards;
pub mod ids;
pub mod import;
pub mod ir;
pub mod knobs;
pub(crate) mod macc;
pub mod numbering;
pub mod op;
pub mod order;
pub mod rank;
pub mod select_form;
pub mod seqname;
pub mod text;
pub mod ty;
pub mod undef;
pub mod units;
pub mod verify;

pub use attach::{Attach, InoutPort, Member, MemberOf, WordHier};
pub use bits::Bits;
pub use codes::CODES;
pub use decoders::{DecoderGroup, decoder_groups};
pub use eval::{
    Evaluator, GateNext, LaneVal, Lanes, ParallelEvaluator, PlaneVals, Val, clock_gate_next,
    eval_comb, latch_next, latch_next_lanes, memory_next, memory_next_lanes, refines, reg_next,
    reg_next_lanes, write_ports,
};
pub use ext::{WORD, WORD_GOLDEN};
pub use facts::{FactRule, Facts};
pub use fold::{
    ArrayFolds, BRef, Built, BuiltOp, FoldFlag, FoldGraph, FoldMutation, FoldOpts, FoldPlan,
    FoldStats, ModuleTable, NarrowOpts, NarrowRule, NarrowStats, Node, Rule, TermBuilder,
    array_get_folds,
};
pub use ids::{MAX_WIDTH, NONE, OpId, StrId, ValueId, WModuleId};
pub use import::{ImportError, NameClash, PartModule, Stand, Take, link};
pub use ir::{Probes, RegShape, Role, WordIr};
pub use knobs::WordKnobs;
pub use numbering::{
    NumberFault, Numbering, ValueKey, ValueTable, is_numbered, number_module, number_module_with,
};
pub use op::{Ext, MaccTerm, OpKind, OpSpec, Pred, Reset, ResetKind, SrcSpan};
pub use rank::ValueRank;
pub use seqname::{
    NameStep, Overlaps, array_element_name, array_name_of_flat, bit_count, bit_names, element_name,
    name_of_bits, overlap, packed_steps, quote_name, slot_array_name,
};
pub use text::{MAX_CONST_WORDS, MAX_TEXT_BYTES, parse, print};
pub use ty::Ty;
pub use undef::{Anchor, Leaf, UNDEF_RECORDS, UndefRecord, UndefRecords, Value as UndefValue};
pub use verify::{
    OneHot, OneHotProver, PortReads, RegReads, Report, SelectDecode, Stage, StructuralProver,
    VerifyOptions, check_stage, check_undef_single_use, port_reads, select_decode_under, verify,
};

#[cfg(test)]
mod array_tests;
#[cfg(test)]
mod attach_tests;
#[cfg(test)]
mod eval_care_tests;
#[cfg(test)]
mod eval_tests;
#[cfg(test)]
mod import_tests;
#[cfg(test)]
mod macc_tests;
#[cfg(test)]
mod memory_tests;
#[cfg(test)]
mod shiftx_tests;
#[cfg(test)]
mod tests;

/// The folder of this crate, read at run time: `env!` keeps the path of the worktree whose build
/// was cloned for a new worktree (`cargo xtask ci` checks that tests do not use it).
#[cfg(test)]
pub(crate) fn manifest_dir() -> &'static str {
    static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| {
            panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest")
        })
    })
}
