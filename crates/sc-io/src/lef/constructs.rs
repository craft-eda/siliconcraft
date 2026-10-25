//! The LEF construct table: what the reader uses, drops and rejects.

use crate::coverage::{Construct, Support};

const fn sup(context: &'static str, name: &'static str) -> Construct {
    Construct {
        context,
        name,
        support: Support::Supported,
        note: "",
    }
}

const fn ign(context: &'static str, name: &'static str, note: &'static str) -> Construct {
    Construct {
        context,
        name,
        support: Support::Ignored,
        note,
    }
}

const fn err(context: &'static str, name: &'static str, note: &'static str) -> Construct {
    Construct {
        context,
        name,
        support: Support::Error,
        note,
    }
}

const LAYER_LOST: &str = "its rules are dropped; the compiled library does not use them";
const ANTENNA_LOST: &str = "antenna rules are dropped; antenna checks cannot use them";
const MACRO_LOST: &str = "is dropped; the compiled library does not use it";

/// Every construct the reader knows, by (context, name). The context `top` is the file level.
/// The name is the first keyword of the statement or block. Anything not listed is unknown
/// (`LEF0004`).
pub const CONSTRUCTS: &[Construct] = &[
    sup("top", "VERSION"),
    sup("top", "BUSBITCHARS"),
    sup("top", "DIVIDERCHAR"),
    sup("top", "UNITS"),
    sup("top", "MANUFACTURINGGRID"),
    sup("top", "SITE"),
    sup("top", "LAYER"),
    sup("top", "MACRO"),
    sup("UNITS", "DATABASE"),
    sup("UNITS", "TIME"),
    sup("UNITS", "CAPACITANCE"),
    sup("UNITS", "RESISTANCE"),
    sup("SITE", "CLASS"),
    sup("SITE", "SYMMETRY"),
    sup("SITE", "SIZE"),
    sup("LAYER", "TYPE"),
    sup("LAYER", "DIRECTION"),
    sup("LAYER", "PITCH"),
    sup("LAYER", "OFFSET"),
    sup("LAYER", "WIDTH"),
    sup("LAYER", "RESISTANCE"),
    sup("LAYER", "CAPACITANCE"),
    sup("LAYER", "EDGECAPACITANCE"),
    sup("MACRO", "CLASS"),
    sup("MACRO", "ORIGIN"),
    sup("MACRO", "SIZE"),
    sup("MACRO", "SYMMETRY"),
    sup("MACRO", "SITE"),
    sup("MACRO", "PIN"),
    sup("MACRO", "OBS"),
    sup("PIN", "DIRECTION"),
    sup("PIN", "USE"),
    sup("PIN", "PORT"),
    sup("PORT", "LAYER"),
    sup("PORT", "RECT"),
    sup("OBS", "LAYER"),
    sup("OBS", "RECT"),
    err("PORT", "POLYGON", "polygon shapes are not supported"),
    err("OBS", "POLYGON", "polygon shapes are not supported"),
    err(
        "PORT",
        "RECT MASK",
        "multi-patterning masks are not supported",
    ),
    err(
        "OBS",
        "RECT MASK",
        "multi-patterning masks are not supported",
    ),
    ign(
        "top",
        "NAMESCASESENSITIVE",
        "is dropped; names are always case sensitive",
    ),
    ign(
        "top",
        "USEMINSPACING",
        "is dropped; the compiled library has no spacing rules",
    ),
    ign(
        "top",
        "CLEARANCEMEASURE",
        "is dropped; the compiled library has no spacing rules",
    ),
    ign(
        "top",
        "PROPERTYDEFINITIONS",
        "the block is dropped; custom properties are lost",
    ),
    ign("top", "VIA", "the block is dropped; via shapes are lost"),
    ign(
        "top",
        "VIARULE",
        "the block is dropped; via generation rules are lost",
    ),
    ign(
        "top",
        "NONDEFAULTRULE",
        "the block is dropped; non-default routing rules are lost",
    ),
    ign(
        "top",
        "SPACING",
        "the block is dropped; same-net spacing rules are lost",
    ),
    ign(
        "top",
        "BEGINEXT",
        "the block is dropped; vendor extensions are lost",
    ),
    ign(
        "top",
        "NOWIREEXTENSIONATPIN",
        "is dropped; wire extension at pins is not modelled",
    ),
    ign("UNITS", "POWER", "is dropped; power units are not used"),
    ign("UNITS", "CURRENT", "is dropped; current units are not used"),
    ign("UNITS", "VOLTAGE", "is dropped; voltage units are not used"),
    ign(
        "UNITS",
        "FREQUENCY",
        "is dropped; frequency units are not used",
    ),
    ign("LAYER", "SPACING", LAYER_LOST),
    ign("LAYER", "SPACINGTABLE", LAYER_LOST),
    ign("LAYER", "AREA", LAYER_LOST),
    ign("LAYER", "THICKNESS", "is dropped; layer thickness is lost"),
    ign("LAYER", "HEIGHT", "is dropped; layer height is lost"),
    ign("LAYER", "MINWIDTH", LAYER_LOST),
    ign("LAYER", "MAXWIDTH", LAYER_LOST),
    ign("LAYER", "MINENCLOSEDAREA", LAYER_LOST),
    ign("LAYER", "ENCLOSURE", LAYER_LOST),
    ign(
        "LAYER",
        "PROPERTY",
        "is dropped; custom properties are lost",
    ),
    ign("LAYER", "ANTENNAMODEL", ANTENNA_LOST),
    ign("LAYER", "ANTENNAAREARATIO", ANTENNA_LOST),
    ign("LAYER", "ANTENNADIFFAREARATIO", ANTENNA_LOST),
    ign("LAYER", "ANTENNASIDEAREARATIO", ANTENNA_LOST),
    ign("LAYER", "ANTENNADIFFSIDEAREARATIO", ANTENNA_LOST),
    ign("LAYER", "ANTENNACUMAREARATIO", ANTENNA_LOST),
    ign("LAYER", "ANTENNACUMDIFFAREARATIO", ANTENNA_LOST),
    ign(
        "LAYER",
        "DCCURRENTDENSITY",
        "is dropped; current density limits are lost",
    ),
    ign(
        "LAYER",
        "ACCURRENTDENSITY",
        "is dropped; current density limits are lost",
    ),
    ign("LAYER", "TABLEENTRIES", LAYER_LOST),
    ign(
        "LAYER",
        "MAXIMUMDENSITY",
        "is dropped; metal density rules are lost",
    ),
    ign(
        "LAYER",
        "DENSITYCHECKWINDOW",
        "is dropped; metal density rules are lost",
    ),
    ign(
        "LAYER",
        "DENSITYCHECKSTEP",
        "is dropped; metal density rules are lost",
    ),
    ign(
        "LAYER",
        "MINIMUMDENSITY",
        "is dropped; metal density rules are lost",
    ),
    ign("LAYER", "WIREEXTENSION", LAYER_LOST),
    ign(
        "MACRO",
        "FOREIGN",
        "is dropped; the link to the layout source is lost",
    ),
    ign("MACRO", "SOURCE", MACRO_LOST),
    ign("MACRO", "EEQ", "is dropped; equivalent macros are lost"),
    ign("MACRO", "LEQ", "is dropped; equivalent macros are lost"),
    ign(
        "MACRO",
        "PROPERTY",
        "is dropped; custom properties are lost",
    ),
    ign("MACRO", "DENSITY", "is dropped; macro density is lost"),
    ign("PIN", "SHAPE", "is dropped; the pin shape type is lost"),
    ign("PIN", "ANTENNAGATEAREA", ANTENNA_LOST),
    ign("PIN", "ANTENNADIFFAREA", ANTENNA_LOST),
    ign("PIN", "ANTENNAPARTIALMETALAREA", ANTENNA_LOST),
    ign("PIN", "ANTENNAPARTIALMETALSIDEAREA", ANTENNA_LOST),
    ign("PIN", "ANTENNAPARTIALCUTAREA", ANTENNA_LOST),
    ign("PIN", "ANTENNAMODEL", ANTENNA_LOST),
    ign(
        "PIN",
        "MUSTJOIN",
        "is dropped; pin connectivity hints are lost",
    ),
    ign("PIN", "TAPERRULE", "is dropped; the taper rule is lost"),
    ign("PORT", "CLASS", "is dropped; the port class is lost"),
    ign("PORT", "VIA", "is dropped; via shapes in the port are lost"),
    ign("PORT", "WIDTH", "is dropped; the path width is lost"),
    ign(
        "OBS",
        "VIA",
        "is dropped; via shapes in the obstruction are lost",
    ),
    ign("OBS", "WIDTH", "is dropped; the path width is lost"),
];

/// Finds the row for `name` inside `context`.
#[must_use]
pub fn find(context: &str, name: &str) -> Option<&'static Construct> {
    crate::coverage::lookup(CONSTRUCTS, context, name)
}
