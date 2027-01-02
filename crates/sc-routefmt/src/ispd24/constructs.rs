//! The ISPD 2024 global routing construct table. The formats have no keywords: a name is a
//! line form.
//!
//! The inventory in `data/ispd24-inventory.tsv` lists the constructs of the contest paper and
//! of the contest evaluator; `tests/it/keywords.rs` checks it against this table both ways.

use craft_api::construct_table;
use craft_format::coverage::Construct;

/// Every line form the readers know. Any other line is `IGR0201` (resources), `IGR0301`
/// (nets) or `IGR0401` (route).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("resources", "";
        "dimensions", "weights", "horizontal_edge_lengths", "vertical_edge_lengths",
        "layer_header", "capacity_row", "blank_line");
    Supported("nets", "";
        "net_name", "net_open", "pin", "net_close", "blank_line");
    Supported("route", "";
        "net_name", "net_open", "segment", "net_close", "blank_line");
};
