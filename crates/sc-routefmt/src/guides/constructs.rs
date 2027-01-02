//! The route guide construct table. The format has no keywords: a name is a line form.
//!
//! The inventory in `data/guides-inventory.tsv` lists the constructs of the ISPD 2018 contest
//! paper; `tests/it/keywords.rs` checks it against this table both ways.

use craft_api::construct_table;
use craft_format::coverage::Construct;

/// Every line form the reader knows. Any other line is `GDE0001`.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("file", ""; "net_name", "open_paren", "rectangle", "close_paren", "blank_line");
};
