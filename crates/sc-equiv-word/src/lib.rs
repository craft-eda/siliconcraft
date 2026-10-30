//! The Word IR side of the equivalence checker: an own reader of the Word IR text form, written
//! from the format page only, and the mapping into the equivalence model.
//!
//! The reader is strict: it takes the canonical text of the page and refuses everything else.
//! [`parse()`] returns the tree of [`ast`] or the errors, [`print()`] writes the canonical text of
//! a tree. The rules that the page puts on a parsed text are checked, except the absence of a
//! combinational cycle and the grammar of the names of registers, which belong to the mapping.

pub mod ast;
mod check;
pub mod codes;
#[cfg(feature = "testing")]
pub mod fuzz;
pub mod lex;
pub mod parse;
pub mod print;
pub mod to_model;

pub use parse::{parse, parse_named};
pub use print::print;
pub use sc_equiv_model as model;

/// The path of the inventory of the construct table, from the root of the repository. It has
/// one row per construct id of the format page.
pub const INVENTORY_PATH: &str = "crates/sc-equiv-word/data/word-text-inventory.tsv";

/// The text of the inventory file.
pub const INVENTORY: &str = include_str!("../data/word-text-inventory.tsv");

/// The constructs of the text form, one per id of the construct table of the format page, as
/// (id, support). The support is `supported`, or `error` and the code that refuses the
/// construct; a note after a colon says what the reader does beyond the plain parse.
pub const CONSTRUCTS: &[(&str, &str)] = &[
    ("hdr", "supported"),
    (
        "hdr.version",
        "error EQV0201: a version other than 1 is refused",
    ),
    ("lex.string", "supported"),
    ("lex.hex", "supported"),
    ("lex.dec", "supported"),
    ("lex.value", "supported"),
    (
        "layout",
        "supported: only the canonical layout is read; any other spacing, blank line, leading zero, upper-case hex digit or missing final newline is EQV0202",
    ),
    (
        "region",
        "supported: dp_region lines and #k tags are parsed and kept in the tree; they have no meaning for the value",
    ),
    (
        "loc",
        "supported: the loc clause is parsed and kept in the tree; it has no meaning for the value",
    ),
    ("module", "supported"),
    ("library", "supported"),
    ("type", "supported"),
    ("op.input", "supported"),
    ("op.output", "supported"),
    ("op.output.lib", "supported"),
    ("op.const", "supported"),
    ("op.dontcare", "supported"),
    ("op.add", "supported"),
    ("op.sub", "supported"),
    ("op.mul", "supported"),
    ("op.neg", "supported"),
    ("op.divu", "supported"),
    ("op.modu", "supported"),
    ("op.divs", "supported"),
    ("op.mods", "supported"),
    ("op.and", "supported"),
    ("op.or", "supported"),
    ("op.xor", "supported"),
    ("op.not", "supported"),
    ("op.and_r", "supported"),
    ("op.or_r", "supported"),
    ("op.xor_r", "supported"),
    ("op.icmp.eq", "supported"),
    ("op.icmp.ne", "supported"),
    ("op.icmp.ult", "supported"),
    ("op.icmp.ule", "supported"),
    ("op.icmp.ugt", "supported"),
    ("op.icmp.uge", "supported"),
    ("op.icmp.slt", "supported"),
    ("op.icmp.sle", "supported"),
    ("op.icmp.sgt", "supported"),
    ("op.icmp.sge", "supported"),
    ("op.shl", "supported"),
    ("op.shru", "supported"),
    ("op.shrs", "supported"),
    ("op.slice", "supported"),
    ("op.concat", "supported"),
    ("op.replicate", "supported"),
    ("op.zext", "supported"),
    ("op.sext", "supported"),
    ("op.mux", "supported"),
    ("op.onehot_mux", "supported"),
    (
        "op.tristate",
        "supported: parsed; the mapping into the model decides what it supports",
    ),
    ("reg.plain", "supported"),
    ("reg.en", "supported"),
    ("reg.sync", "supported"),
    ("reg.async", "supported"),
    ("reg.en.sync", "supported"),
    ("reg.en.async", "supported"),
    ("latch", "supported"),
    ("clock_gate", "supported"),
    (
        "clock.multi",
        "supported: parsed like any other op; the mapping into the model refuses state outside the single clock rule",
    ),
    ("inst.module", "supported"),
    ("inst.library", "supported"),
    (
        "name.item",
        "supported: the name string is kept verbatim; the mapping into the model reads the name",
    ),
    (
        "name.list",
        "supported: the name string is kept verbatim; the mapping into the model reads the name",
    ),
    (
        "name.path",
        "supported: the name string is kept verbatim; the mapping into the model reads the name",
    ),
    (
        "name.index",
        "supported: the name string is kept verbatim; the mapping into the model reads the name",
    ),
    (
        "name.range",
        "supported: the name string is kept verbatim; the mapping into the model reads the name",
    ),
    (
        "name.dims",
        "supported: the name string is kept verbatim; the mapping into the model reads the name",
    ),
    (
        "name.escape",
        "supported: the name string is kept verbatim; the mapping into the model reads the name",
    ),
    (
        "name.genblk",
        "supported: the name string is kept verbatim; the mapping into the model reads the name",
    ),
];
