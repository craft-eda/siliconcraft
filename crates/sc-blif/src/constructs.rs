//! The construct table of the BLIF reader and the inventory of the reference.
//!
//! The inventory (`data/blif-inventory.tsv`) lists every construct of the reference with its
//! section; `cargo xtask coverage` checks the table against it.

use craft_api::construct_table;
use craft_api::coverage::Construct;

/// The versions of the reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["1992-07-28"];

/// How the reader treats each construct of the reference, and of the commands that real files
/// have beyond it (version `extra` in the inventory).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("model", "the name of the model, read; a file without it has the empty name"; ".model");
    Supported("model", "the input signals, read; several lines are joined"; ".inputs");
    Supported("model", "the output signals, read; several lines are joined"; ".outputs");
    Supported("model", "the clock signals, read; several lines are joined"; ".clock");
    Supported("model", "ends the model; implied at the end of the file or at the next `.model`"; ".end");
    Ignored("model", "the models after the first are skipped (BLF0102); only `.subckt` could use them"; "further models");
    Supported("syntax", "a `#` starts a comment that ends with the line"; "comment");
    Supported("syntax", "a backslash at the end of a line joins the next line"; "line continuation");
    Supported("logic gate", "a single-output cover; the rows give the on-set (output 1) or the off-set (output 0), not both (BLF0006); the function is the OR of the rows"; ".names");
    Supported("logic gate", "no row: constant 0; one row `1` and no input: constant 1"; "constant");
    Ignored("external don't care", "the network after `.exdc` is skipped up to `.end`; it holds don't-care conditions, which no result of the reader depends on (BLF0101)"; ".exdc");
    Supported("latch", "read into the model with its type, control and initial value; a conversion to a combinational AIG refuses it (BLF0013)"; ".latch");
    Error("library gate", "a gate of a technology library is not read (BLF0002)"; ".gate", ".mlatch");
    Error("model reference", "the instance of another model is not read (BLF0002)"; ".subckt");
    Error("subfile reference", "another file is never read (BLF0002)"; ".search");
    Ignored("fsm description", "the description of the same circuit as a state machine is skipped (BLF0101); the logic of the model is the circuit"; ".start_kiss", ".end_kiss", ".i", ".o", ".p", ".s", ".r", ".latch_order", ".code");
    Ignored("clock constraint", "skipped (BLF0101)"; ".cycle", ".clock_event");
    Ignored("delay constraint", "skipped (BLF0101); the numbers belong to a timing model that this reader does not have"; ".area", ".delay", ".wire_load_slope", ".wire", ".input_arrival", ".default_input_arrival", ".output_required", ".default_output_required", ".input_drive", ".default_input_drive", ".max_input_load", ".default_max_input_load", ".output_load", ".default_output_load");
    Ignored("extension", "a name and a number of a producer, skipped (BLF0101)"; ".id");
    Ignored("extension", "default timing and load values of a producer, skipped (BLF0101)"; ".default_arrival", ".default_drive", ".default_required", ".default_slope", ".default_input_load", ".default_input_fanout_load", ".default_input_ext_pins", ".default_output_fanout_load", ".default_output_ext_pins", ".default_max_transition", ".default_max_fanout");
    Ignored("extension", "power scale factors of a producer, skipped (BLF0101)"; ".scale_internal_power", ".scale_switching_power");
};

/// The inventory of the reference, one construct per line.
pub const INVENTORY: &str = include_str!("../data/blif-inventory.tsv");

/// The commands the reader skips, with the context of their row.
pub(crate) const IGNORED: &[(&str, &str)] = &[
    (".exdc", "external don't care"),
    (".start_kiss", "fsm description"),
    (".end_kiss", "fsm description"),
    (".latch_order", "fsm description"),
    (".code", "fsm description"),
    (".cycle", "clock constraint"),
    (".clock_event", "clock constraint"),
    (".area", "delay constraint"),
    (".delay", "delay constraint"),
    (".wire_load_slope", "delay constraint"),
    (".wire", "delay constraint"),
    (".input_arrival", "delay constraint"),
    (".default_input_arrival", "delay constraint"),
    (".output_required", "delay constraint"),
    (".default_output_required", "delay constraint"),
    (".input_drive", "delay constraint"),
    (".default_input_drive", "delay constraint"),
    (".max_input_load", "delay constraint"),
    (".default_max_input_load", "delay constraint"),
    (".output_load", "delay constraint"),
    (".default_output_load", "delay constraint"),
    (".id", "extension"),
    (".default_arrival", "extension"),
    (".default_drive", "extension"),
    (".default_required", "extension"),
    (".default_slope", "extension"),
    (".default_input_load", "extension"),
    (".default_input_fanout_load", "extension"),
    (".default_input_ext_pins", "extension"),
    (".default_output_fanout_load", "extension"),
    (".default_output_ext_pins", "extension"),
    (".default_max_transition", "extension"),
    (".default_max_fanout", "extension"),
    (".scale_internal_power", "extension"),
    (".scale_switching_power", "extension"),
];

/// The commands that are errors, with the context of their row.
pub(crate) const UNSUPPORTED: &[(&str, &str)] = &[
    (".gate", "library gate"),
    (".mlatch", "library gate"),
    (".subckt", "model reference"),
    (".search", "subfile reference"),
];

/// The commands inside a `.start_kiss` block, which the reader skips with the block.
pub(crate) const KISS: &[&str] = &[".i", ".o", ".p", ".s", ".r"];
