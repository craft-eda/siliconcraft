//! The construct table of the reader and the inventory of the format.
//!
//! The format is defined by this project, so the inventory (`data/model-inventory.tsv`) lists its keys by the
//! object that they are in, and the rules on them. The reader ignores nothing: a key is read, and what breaks
//! a rule is an error or, in a record, a warning.

use craft_api::construct_table;
use craft_api::coverage::Construct;

/// The versions of the format that inventory entries cite.
pub const VERSIONS: &[&str] = &["1"];

/// The inventory text.
pub const INVENTORY: &str = include_str!("../data/model-inventory.tsv");

/// How the reader treats each construct. A context is the object that a key is in.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("file", "the whole file; `notes` is kept and not read";
        "format", "version", "name", "drawn_scale", "sources", "layers", "vias", "geometry", "resistance", "capacitance", "corners", "left_out", "incomplete", "notes");
    Supported("source", "where data comes from";
        "title", "revision", "licence", "url", "sha256");
    Supported("layer", "a layer as it is drawn";
        "role", "direction", "width", "spacing", "masks", "unmasked", "stands_for", "aliases");
    Supported("via kind", "a kind of via";
        "lower", "upper", "sizes", "aliases");
    Supported("corner", "the sets of a corner";
        "geometry", "resistance", "capacitance");
    Supported("set", "the origin of an entry, and the set that it takes the rest from";
        "from", "like");
    Supported("geometry set", "heights and dielectrics";
        "dielectrics", "above", "metals", "vias");
    Supported("via in silicon", "how the cuts of a via kind change in silicon";
        "bias");
    Supported("bias of a cut", "how far the sides of a cut move outward in silicon";
        "shorter", "longer");
    Supported("dielectric", "a flat dielectric";
        "name", "bottom", "top", "permittivity");
    Supported("metal", "the metal of a layer in silicon";
        "bottom", "thickness", "slope", "linings", "damage", "bias", "bottom_move", "thickness_change", "line_ends", "mask_factor");
    Supported("table", "numbers over axes of drawn or silicon sizes";
        "axes", "values", "outside");
    Supported("by masks", "a table for some pairs of masks";
        "pairs", "table");
    Supported("polynomial", "the change of a thickness";
        "ranges", "sizes", "density", "density_limits", "limits", "window");
    Supported("resistance set", "resistances by layer and by via";
        "nominal_temperature", "wires", "vias");
    Supported("wire resistance", "the resistance of a wire";
        "square", "resistivity", "bias", "coefficients");
    Supported("via resistance", "the resistance of a cut";
        "cuts", "per_area", "cover", "coefficients");
    Supported("capacitance set", "what a solver found for a geometry";
        "geometry", "solved_for", "by", "capacitors", "checked", "patterns");
    Supported("capacitor", "a capacitor between two plates";
        "lower", "upper", "marker", "size", "per_area", "per_edge");
    Supported("record", "a solved pattern; one that breaks the format is left out (RCM0201)";
        "pattern", "use", "shapes", "box", "per", "axes", "fixed", "drawn", "charge", "potential", "missing", "asked", "reached");
    Supported("shape", "a rectangle of a pattern";
        "group", "layer", "via", "permittivity", "times", "x", "y", "z", "slope", "linings", "damage", "repeat", "floating");
    Supported("left out", "what the file says it lacks";
        "what", "why");
    Supported("origin", "where an entry comes from";
        "source", "class");
    Supported("stand-in", "the layer that a layer stands for";
        "layer", "where");
    Supported("axis", "an axis of a table";
        "name", "sizes", "points");
    Supported("lining", "a film around the metal";
        "side", "top", "rise", "permittivity");
    Supported("damage", "the changed dielectric beside the metal";
        "bottom", "top", "permittivity", "side");
    Supported("range", "a range of a polynomial";
        "up_to", "terms");
    Supported("window", "where the density is taken";
        "size", "step");
    Supported("line ends", "how much longer the end of a wire is in silicon";
        "least_ratio", "by_masks", "cut_apart");
    Supported("cut", "the resistance of a cut of one size";
        "size", "ohm");
    Supported("check", "how well a rule gives the patterns of a layer";
        "rule", "layer", "patterns", "mean", "worst");
    Supported("box", "the space that a pattern was solved in";
        "x", "y", "z", "sides");
    Supported("sides of a box", "what its walls do";
        "x", "y", "top", "bottom");
    Supported("axis of a record", "an axis of the solved points";
        "sets", "points");
    Supported("drawn", "the drawn wire of a pattern for a check";
        "width", "spacing", "mask", "masks", "density");
    Supported("missing point", "a point without a result";
        "at", "why");
    Supported("repeat", "a shape that is there many times";
        "along", "step", "times");
    Error("text", "two equal keys in one object (RCM0101)";
        "key twice");
    Error("text", "infinity and NaN are no JSON (RCM0101)";
        "number that is not finite");
    Error("text", "more bytes, depth, axes, points, shapes or values than the limits (RCM0102)";
        "beyond the limits");
    Error("file", "another version has another meaning (RCM0103)";
        "another version");
    Error("file", "a key that the format does not have, outside `notes` and records (RCM0104)";
        "unknown key");
    Error("capacitance set", "two records with the same shapes at the same points (RCM0108)";
        "same pattern twice");
    Error("capacitance set", "a cut with a far pattern whose neighbours are as near as those of the close one (RCM0109)";
        "far pattern no further away");
};

/// The rows of [`CONSTRUCTS`] that the writer of the crate emits: every key that is read.
pub const WRITES: &[(&str, &str)] = &[
    ("file", "format"),
    ("file", "version"),
    ("file", "name"),
    ("file", "drawn_scale"),
    ("file", "sources"),
    ("file", "layers"),
    ("file", "vias"),
    ("file", "geometry"),
    ("file", "resistance"),
    ("file", "capacitance"),
    ("file", "corners"),
    ("file", "left_out"),
    ("file", "incomplete"),
    ("file", "notes"),
    ("source", "title"),
    ("source", "revision"),
    ("source", "licence"),
    ("source", "url"),
    ("source", "sha256"),
    ("layer", "role"),
    ("layer", "direction"),
    ("layer", "width"),
    ("layer", "spacing"),
    ("layer", "masks"),
    ("layer", "unmasked"),
    ("layer", "stands_for"),
    ("layer", "aliases"),
    ("via kind", "lower"),
    ("via kind", "upper"),
    ("via kind", "sizes"),
    ("via kind", "aliases"),
    ("corner", "geometry"),
    ("corner", "resistance"),
    ("corner", "capacitance"),
    ("set", "from"),
    ("set", "like"),
    ("geometry set", "dielectrics"),
    ("geometry set", "above"),
    ("geometry set", "metals"),
    ("geometry set", "vias"),
    ("via in silicon", "bias"),
    ("bias of a cut", "shorter"),
    ("bias of a cut", "longer"),
    ("dielectric", "name"),
    ("dielectric", "bottom"),
    ("dielectric", "top"),
    ("dielectric", "permittivity"),
    ("metal", "bottom"),
    ("metal", "thickness"),
    ("metal", "slope"),
    ("metal", "linings"),
    ("metal", "damage"),
    ("metal", "bias"),
    ("metal", "bottom_move"),
    ("metal", "thickness_change"),
    ("metal", "line_ends"),
    ("metal", "mask_factor"),
    ("table", "axes"),
    ("table", "values"),
    ("table", "outside"),
    ("by masks", "pairs"),
    ("by masks", "table"),
    ("polynomial", "ranges"),
    ("polynomial", "sizes"),
    ("polynomial", "density"),
    ("polynomial", "density_limits"),
    ("polynomial", "limits"),
    ("polynomial", "window"),
    ("resistance set", "nominal_temperature"),
    ("resistance set", "wires"),
    ("resistance set", "vias"),
    ("wire resistance", "square"),
    ("wire resistance", "resistivity"),
    ("wire resistance", "bias"),
    ("wire resistance", "coefficients"),
    ("via resistance", "cuts"),
    ("via resistance", "per_area"),
    ("via resistance", "cover"),
    ("via resistance", "coefficients"),
    ("capacitance set", "geometry"),
    ("capacitance set", "solved_for"),
    ("capacitance set", "by"),
    ("capacitance set", "capacitors"),
    ("capacitance set", "checked"),
    ("capacitance set", "patterns"),
    ("capacitor", "lower"),
    ("capacitor", "upper"),
    ("capacitor", "marker"),
    ("capacitor", "size"),
    ("capacitor", "per_area"),
    ("capacitor", "per_edge"),
    ("record", "pattern"),
    ("record", "use"),
    ("record", "shapes"),
    ("record", "box"),
    ("record", "per"),
    ("record", "axes"),
    ("record", "fixed"),
    ("record", "drawn"),
    ("record", "charge"),
    ("record", "potential"),
    ("record", "missing"),
    ("record", "asked"),
    ("record", "reached"),
    ("shape", "group"),
    ("shape", "layer"),
    ("shape", "via"),
    ("shape", "permittivity"),
    ("shape", "times"),
    ("shape", "x"),
    ("shape", "y"),
    ("shape", "z"),
    ("shape", "slope"),
    ("shape", "linings"),
    ("shape", "damage"),
    ("shape", "repeat"),
    ("shape", "floating"),
    ("left out", "what"),
    ("left out", "why"),
    ("origin", "source"),
    ("origin", "class"),
    ("stand-in", "layer"),
    ("stand-in", "where"),
    ("axis", "name"),
    ("axis", "sizes"),
    ("axis", "points"),
    ("lining", "side"),
    ("lining", "top"),
    ("lining", "rise"),
    ("lining", "permittivity"),
    ("damage", "bottom"),
    ("damage", "top"),
    ("damage", "permittivity"),
    ("damage", "side"),
    ("range", "up_to"),
    ("range", "terms"),
    ("window", "size"),
    ("window", "step"),
    ("line ends", "least_ratio"),
    ("line ends", "by_masks"),
    ("line ends", "cut_apart"),
    ("cut", "size"),
    ("cut", "ohm"),
    ("check", "rule"),
    ("check", "layer"),
    ("check", "patterns"),
    ("check", "mean"),
    ("check", "worst"),
    ("box", "x"),
    ("box", "y"),
    ("box", "z"),
    ("box", "sides"),
    ("sides of a box", "x"),
    ("sides of a box", "y"),
    ("sides of a box", "top"),
    ("sides of a box", "bottom"),
    ("axis of a record", "sets"),
    ("axis of a record", "points"),
    ("drawn", "width"),
    ("drawn", "spacing"),
    ("drawn", "mask"),
    ("drawn", "masks"),
    ("drawn", "density"),
    ("missing point", "at"),
    ("missing point", "why"),
    ("repeat", "along"),
    ("repeat", "step"),
    ("repeat", "times"),
];
