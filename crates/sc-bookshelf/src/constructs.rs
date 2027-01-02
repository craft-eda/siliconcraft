//! The Bookshelf construct table: what the reader uses, drops and rejects.
//!
//! The context is the file kind: `aux`, `nodes`, `nets`, `wts`, `pl`, `scl`, `shapes` or
//! `route`. A name is a keyword, or the name of a line form (`node_line`, `pin_line`,
//! `position_line`, `weight_line`, ...) where the line has no leading keyword. `UCLA <kind>`
//! is the header line of a file. In the `aux` context a name that starts with `.` is a file
//! kind. Keywords are matched without regard to case, as the Limbo scanner does.
//!
//! The inventory in `data/bookshelf-inventory.tsv` lists the constructs of the Limbo grammar;
//! `tests/it/keywords.rs` checks it against this table both ways.

use craft_api::construct_table;
use craft_format::coverage::Construct;

/// Every construct the reader knows, by (context, name). Anything else in a position where a
/// keyword is expected is unknown (`BKS0004`).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("aux", "any other design key is ignored with a note"; "RowBasedPlacement");
    Supported("aux", ""; ".nodes", ".nets", ".wts", ".pl", ".scl");
    Ignored("aux", "aux key ignored"; "aux_key");
    Ignored("aux", "the extension names the file being read, not a file kind"; "aux");
    Ignored("aux", "the routing grid and capacities are lost"; ".route");
    Error("aux", "non-rectangular nodes need obstruction shapes that the synthetic library does not make"; ".shapes");
    Supported("nodes", ""; "UCLA nodes", "NumNodes", "NumTerminals", "node_line", "terminal",
        "terminal_NI");
    Ignored("nodes", "a fourth word other than terminal and terminal_NI is not stored and gives the BKS0004 warning"; "node_type_word");
    Supported("nets", ""; "UCLA nets", "NumNets", "NumPins", "NetDegree", "pin_line", "I", "O",
        "B");
    Error("nets", "a net needs a name"; "NetDegree without name");
    Ignored("nets", "the pin width and height are not stored"; "pin_size");
    Supported("pl", ""; "UCLA pl", "position_line", "N", "S", "E", "W", "FN", "FS", "FE", "FW",
        "/FIXED", "/FIXED_NI", "/PLACED");
    Ignored("pl", "the node keeps the listed position"; "/UNPLACED");
    Supported("scl", ""; "UCLA scl", "NumRows", "CoreRow", "Horizontal", "Coordinate", "Height",
        "Sitewidth", "Sitespacing", "SubrowOrigin", "NumSites", "End");
    Error("scl", "the synthetic library has one horizontal site"; "Vertical");
    Ignored("scl", "rows are not oriented by the site orientation"; "Siteorient");
    Ignored("scl", "the synthetic site has no symmetry"; "Sitesymmetry");
    Supported("wts", ""; "UCLA wts");
    Ignored("wts", "net weights are not stored"; "weight_line");
    Error("shapes", "non-rectangular nodes need obstruction shapes that the synthetic library does not make";
        "UCLA shapes", "NumNonRectangularNodes", "shape_node_line", "shape_box_line");
    Ignored("route", "the routing grid is lost"; "UCLA route", "Grid", "VerticalCapacity",
        "HorizontalCapacity", "MinWireWidth", "MinWireSpacing", "ViaSpacing", "GridOrigin",
        "TileSize", "BlockagePorosity", "NumNiTerminals", "pin_layer_line", "NumBlockageNodes",
        "blockage_layer_line");
};
