//! The construct table of the layer map reader: the elements of a `KLayout` technology file.
//!
//! Only `technology`, its `reader-options` and their `lefdef` element are read; every other
//! child of those three is classified here, and the children of an ignored element are not
//! looked at. The inventory in `data/gds-layermap-inventory.tsv` lists the elements of the
//! technology files of the two platforms the project reads (see the design page on GDS stream
//! out); `tests/it/keywords.rs` checks it against this table both ways.

use craft_api::construct_table;
use craft_format::coverage::Construct;

/// Every element the reader knows. Any other child of `technology`, `reader-options` or `lefdef`
/// is `GDS0002`.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("technology", "the nesting that holds the layer map"; "reader-options");
    Ignored("technology", "no layer map data";
        "name", "description", "group", "dbu", "base-path", "original-base-path",
        "layer-properties_file", "add-other-layers", "writer-options", "connectivity");
    Supported("reader-options", "the LEF and DEF reader options hold the layer map"; "lefdef");
    Ignored("reader-options", "options of other formats";
        "gds2", "common", "dxf", "cif", "mag");
    Supported("lefdef", "the string of the layer map: `layer_map('name : layer/datatype';...)`";
        "layer-map");
    Supported("lefdef", "database unit in microns; checked against the library set"; "dbu");
    Supported("lefdef", "suffix of the layer name of wires"; "routing-suffix", "routing-suffix-string");
    Supported("lefdef", "suffix of the layer name of the wires of special nets; without it the wire suffix"; "special-routing-suffix-string");
    Supported("lefdef", "suffix of the layer name of via shapes; without it the special via suffix"; "via-geometry-suffix");
    Supported("lefdef", "suffix of the layer name of the via shapes of special wiring; without it the via suffix"; "special-via_geometry-suffix-string");
    Supported("lefdef", "suffix of the layer name of pin shapes; without it the special pin suffix"; "pins-suffix");
    Supported("lefdef", "suffix of the layer name of the pins on supply nets; without it the pin suffix"; "special-pins-suffix-string");
    Supported("lefdef", "suffix of the layer name of labels"; "labels-suffix");
    Supported("lefdef", "the mapped name of the layer of the die outline"; "cell-outline-layer");
    Ignored("lefdef", "what the KLayout reader produces, property names and file lists; the writer writes the shapes of the design";
        "blockages-datatype", "blockages-suffix", "inst-property-name", "labels-datatype",
        "lef-files", "lef-labels-datatype", "lef-labels-suffix", "macro-resolution-mode",
        "map-file", "net-property-name", "obstructions-datatype", "obstructions-suffix",
        "pin-property-name", "pins-datatype", "placement-blockage-layer", "produce-blockages",
        "produce-cell-outlines", "produce-fills", "produce-inst-names", "produce-labels",
        "produce-lef-labels", "produce-lef-pins", "produce-net-names", "produce-obstructions",
        "produce-pin-names", "produce-pins", "produce-placement-blockages", "produce-regions",
        "produce-routing", "produce-special-routing", "produce-via-geometry", "read-all-layers",
        "read-lef-with-def", "region-layer", "routing-datatype", "routing-datatype-string",
        "separate-groups", "special-fills-datatype-string", "special-fills-suffix-string",
        "special-lef_pins-datatype-string", "special-lef_pins-suffix-string",
        "special-pins-datatype-string", "special-routing-datatype-string",
        "special-via_geometry-datatype-string",
        "via-cellname-prefix", "via-geometry-datatype");
};
