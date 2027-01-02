//! The construct table of the AIGER reader and the inventory of the references.
//!
//! The inventory (`data/aiger-inventory.tsv`) lists every construct of the two references
//! with the section or page; `cargo xtask coverage` checks the table against it.

use craft_api::construct_table;
use craft_api::coverage::Construct;

/// The versions of the reference that inventory entries cite. The 1.9 series is the format
/// report of 2007 plus the 2011 note.
pub const VERSIONS: &[&str] = &["1.9"];

/// How the reader treats each construct of the references. Every construct is supported: the
/// reader reads it, checks it and keeps it in an [`Aig`](crate::Aig).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("header", "ASCII form"; "aag");
    Supported("header", "binary form"; "aig");
    Supported("header", "counts of the 2007 format"; "M", "I", "L", "O", "A");
    Supported("header", "counts of the 1.9 series; a trailing run of zeros may be left out"; "B", "C", "J", "F");
    Supported("body", "one even literal per line; implicit in the binary form"; "input line");
    Supported("body", "latch literal, next literal and optional reset; the binary form has no latch literal"; "latch line");
    Supported("body", "0, 1 or the latch literal for uninitialised"; "latch reset");
    Supported("body", "one literal per line"; "output", "bad", "constraint", "fairness");
    Supported("body", "one size per justice property"; "justice size");
    Supported("body", "the literals of each justice property in turn"; "justice literal");
    Supported("body", "left side and two operands; cycles and undefined operands are errors"; "ASCII AND");
    Supported("body", "two varint deltas per AND, left side implicit"; "binary AND delta");
    Supported("symbols", "name of an input, latch, output, bad state, constraint, justice property or fairness literal"; "i", "l", "o", "b", "c", "j", "f");
    Supported("comment", "bytes after the line `c` are kept as they are; a last line `c` without a line feed is an empty comment section"; "comment section");
};

/// The inventory of the references, one construct per line.
pub const INVENTORY: &str = include_str!("../data/aiger-inventory.tsv");

/// The `(context, name)` of every row that the writer emits. The writer emits every construct:
/// both forms, every header field (the last four when one is not zero), every section, every
/// symbol kind and the comment section.
pub const WRITES: &[(&str, &str)] = &[
    ("header", "aag"),
    ("header", "aig"),
    ("header", "M"),
    ("header", "I"),
    ("header", "L"),
    ("header", "O"),
    ("header", "A"),
    ("header", "B"),
    ("header", "C"),
    ("header", "J"),
    ("header", "F"),
    ("body", "input line"),
    ("body", "latch line"),
    ("body", "latch reset"),
    ("body", "output"),
    ("body", "bad"),
    ("body", "constraint"),
    ("body", "justice size"),
    ("body", "justice literal"),
    ("body", "fairness"),
    ("body", "ASCII AND"),
    ("body", "binary AND delta"),
    ("symbols", "i"),
    ("symbols", "l"),
    ("symbols", "o"),
    ("symbols", "b"),
    ("symbols", "c"),
    ("symbols", "j"),
    ("symbols", "f"),
    ("comment", "comment section"),
];
