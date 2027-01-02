//! The construct table of the rules reader and the inventory of the reference.
//!
//! The inventory (`data/rcx-inventory.tsv`) lists every keyword and form of the rules reader of
//! `OpenRCX` (`OpenROAD` commit in `nix/openroad-rev.nix`, file `src/rcx/src/extRCmodel.cpp`),
//! with the function that reads it and the meaning of its columns. The reader takes the class
//! of every keyword from this table: a supported one is read, an ignored one is skipped with a
//! note (`RCX0120`), an error one is rejected (`RCX0105`).

use craft_api::construct_table;
use craft_api::coverage::Construct;

/// The versions of the reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["openrcx"];

/// The inventory text.
pub const INVENTORY: &str = include_str!("../data/rcx-inventory.tsv");

/// How the reader treats each construct. A context is the enclosing place: `top` (between the
/// sections), `Metal` (a section header or its width line), `sub-table` (the header of one
/// table), `DIST` (inside a block) or `row <kind>`.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Ignored("top", "the title line; OpenRCX skips lines whose first word it does not know, this reader only this one";
        "Extraction");
    Supported("top", "ON gives the diagonal tables of the 6-column form `DIAGUNDER k`";
        "DIAGMODEL ON");
    Error("top", "the form with `DIAG_WIDTH` and `DIAG_DIST` tables (RCX0105)";
        "DIAGMODEL TRUE");
    Error("top", "the order of `OVER a UNDER b` headers is different; not read (RCX0105)";
        "OUREVERSEORDER");
    Error("top", "the statistics form of the file is another format (RCX0105)";
        "rcStats");
    Error("top", "the older form of the layer count (RCX0105); use `LayerCount`";
        "Layer");
    Supported("top", "the number of routing layers, 1 to 255";
        "LayerCount");
    Ignored("top", "the data rates of the models are not used";
        "DensityRate");
    Supported("top", "the model number; the tables of model 0 are kept, those of others are dropped with a note";
        "DensityModel");
    Supported("top", "closes the model; the model number follows";
        "END DensityModel");
    Supported("Metal", "the header of the OVER sections of a metal";
        "Metal OVER");
    Supported("Metal", "the header of the RESOVER sections of a metal";
        "Metal RESOVER");
    Supported("Metal", "the header of the UNDER sections of a metal";
        "Metal UNDER");
    Supported("Metal", "the header of the DIAGUNDER sections of a metal";
        "Metal DIAGUNDER");
    Supported("Metal", "the header of the OVERUNDER sections of a metal";
        "Metal OVERUNDER");
    Supported("Metal", "the widths in um of the tables of the section; may be empty";
        "WIDTH");
    Error("Metal", "a diagonal width table of the `DIAGMODEL TRUE` form (RCX0105)";
        "DIAG_WIDTH", "DIAG_DIST");
    Supported("sub-table", "a table of a metal over the layer k below (0 is the substrate)";
        "Metal OVER k");
    Supported("sub-table", "a resistance table of a metal; k is not used";
        "Metal RESOVER k");
    Supported("sub-table", "a table of a metal under the layer k above";
        "Metal UNDER k");
    Supported("sub-table", "a diagonal table of a metal under the layer k above";
        "Metal DIAGUNDER k");
    Supported("sub-table", "a table of a metal over the layer a and under the layer b";
        "Metal OVER a UNDER b");
    Supported("DIST", "the table of one width; the row count is a hint and the width is the table width";
        "DIST count n width w");
    Error("DIST", "the diagonal form of the block header (RCX0105)";
        "DIST diag_width");
    Supported("DIST", "closes the block";
        "END DIST");
    Supported("row OVER", "spacing, coupling, fringe, resistance";
        "OVER row");
    Supported("row UNDER", "spacing, coupling, fringe, resistance";
        "UNDER row");
    Supported("row DIAGUNDER", "spacing, coupling, fringe, resistance";
        "DIAGUNDER row");
    Supported("row OVERUNDER", "spacing, coupling, fringe, resistance";
        "OVERUNDER row");
    Supported("row RESOVER", "first width, second width, fringe, resistance; kept, not used by lookup";
        "RESOVER row");
    Supported("lookup", "the table of the largest width not above the wire width, clamped to the first and last";
        "width index");
    Supported("lookup", "linear between the rows, the first or last row outside them; not on the 4 nm grid of OpenRCX";
        "spacing interpolation");
};

/// The construct of a name in a context, if the table has it.
#[must_use]
pub fn find(context: &str, name: &str) -> Option<&'static Construct> {
    CONSTRUCTS
        .iter()
        .find(|c| c.context == context && c.name == name)
}
