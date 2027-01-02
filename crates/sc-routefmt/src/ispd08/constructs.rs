//! The ISPD 2008 global routing construct table. The format has no keywords beyond the header
//! words: a name is a line form.
//!
//! The inventory in `data/ispd08-inventory.tsv` lists the constructs of the contest page and
//! of the evaluation script; `tests/it/keywords.rs` checks it against this table both ways.

use craft_api::construct_table;
use craft_format::coverage::Construct;

/// Every line form the readers know. Any other line is `IGR0001` (problem) or `IGR0101`
/// (route).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("problem", "";
        "grid", "vertical_capacity", "horizontal_capacity", "minimum_width", "minimum_spacing",
        "via_spacing", "origin_and_tile", "num_net", "net_header", "pin",
        "adjustment_count", "capacity_adjustment", "blank_line");
    Supported("route", "";
        "net_header", "segment", "net_end", "blank_line");
};
