//! The LEF construct table: what the reader uses, drops and rejects.
//!
//! The table covers LEF 6.0 (the LEF/DEF 6.0 Language Reference, chapters 1 to 5), the
//! constructs that 6.0 removes (from the 5.8 Language Reference and the 6.0 What's New) and the
//! obsolete blocks the Si2 5.8 parser still reads. A context is the enclosing block; a context
//! such as `PORT LAYER` names the clauses of a statement. Rows for blocks the reader skips as a
//! whole (`NONDEFAULTRULE`, `ARRAY`, ...) document what is inside them.
//!
//! The inventory in `data/lef-inventory.tsv` lists the constructs of the references with their
//! version and page; `tests/it/keywords.rs` checks it against this table both ways.
//!
//! [`introduced`] gives, for the constructs that 5.8 or 6.0 adds or that 6.0 removes, the
//! versions between which a file may use them. The reader warns (`LEF0007`) about a construct
//! outside that range, and still reads or skips it as the table says. No construct changes its
//! meaning between 5.7 and 6.0 except `SPACING` and `DESIGNRULEWIDTH` on a pin port layer,
//! which LEF 6.0 ignores (`LEF0010`).

use crate::coverage::{Construct, construct_table};
use crate::lefdef::{Introduced, Version};

/// Every construct the reader knows, by (context, name). The context `top` is the file level.
/// The name is the first keyword of the statement or block. A name ending in `*` matches any
/// name with that prefix. Anything not listed is unknown (`LEF0004`).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("top", ""; "VERSION", "BUSBITCHARS", "DIVIDERCHAR", "UNITS", "MANUFACTURINGGRID",
        "SITE", "LAYER", "MACRO", "VIA", "VIARULE");
    Supported("UNITS", ""; "DATABASE", "TIME", "CAPACITANCE", "RESISTANCE");
    Supported("SITE", ""; "CLASS", "SYMMETRY", "SIZE");
    Supported("LAYER", ""; "TYPE", "DIRECTION", "PITCH", "OFFSET", "WIDTH", "RESISTANCE",
        "CAPACITANCE", "EDGECAPACITANCE");
    Supported("LAYER", "a routing rule of the library"; "SPACING", "SPACINGTABLE", "AREA",
        "MINWIDTH", "MAXWIDTH", "MINENCLOSEDAREA", "ENCLOSURE", "MINSTEP", "MANUFACTURINGGRID",
        "MAXIMUMDENSITY", "DENSITYCHECKWINDOW", "DENSITYCHECKSTEP", "MINIMUMDENSITY");
    Supported("LAYER SPACING", "a clause of a spacing rule"; "CENTERTOCENTER", "SAMENET",
        "LAYER", "STACK", "ADJACENTCUTS", "EXCEPTSAMEPGNET", "PARALLELOVERLAP", "AREA", "RANGE",
        "USELENGTHTHRESHOLD", "INFLUENCE", "LENGTHTHRESHOLD", "WITHIN", "PARALLELEDGE",
        "TWOEDGES", "PGONLY", "NOTCHLENGTH", "NOTCHSPACING", "ENDOFLINE", "ENDOFNOTCHWIDTH");
    Supported("LAYER SPACINGTABLE", "a kind or clause of a spacing table";
        "PARALLELRUNLENGTH", "INFLUENCE", "TWOWIDTHS", "PRL", "ORTHOGONAL");
    Supported("VIA", ""; "DEFAULT", "VIARULE", "CUTSIZE", "LAYERS", "CUTSPACING", "ENCLOSURE",
        "ROWCOL", "ORIGIN", "OFFSET", "PATTERN", "RESISTANCE", "LAYER", "RECT", "POLYGON");
    Error("VIA", "multi-patterning masks are not supported"; "RECT MASK", "POLYGON MASK");
    Ignored("VIA", "custom properties are lost"; "PROPERTY");
    Supported("VIARULE", ""; "LAYER", "VIA");
    Ignored("VIARULE", "custom properties are lost"; "PROPERTY");
    Supported("VIARULE LAYER", ""; "DIRECTION", "WIDTH");
    Supported("VIARULE GENERATE", ""; "DEFAULT", "LAYER", "ENCLOSURE", "WIDTH", "RECT",
        "SPACING", "RESISTANCE");
    Supported("MACRO", ""; "CLASS", "ORIGIN", "SIZE", "SYMMETRY", "SITE", "PIN", "OBS", "PROPERTY");
    Supported("PROPERTY", "marks an abstract, estimated view"; "sc_abstract");
    Supported("PIN", ""; "DIRECTION", "USE", "PORT");
    Supported("PORT", ""; "LAYER", "RECT", "POLYGON");
    Supported("OBS", ""; "LAYER", "RECT", "POLYGON");
    Error("PORT", "multi-patterning masks are not supported"; "RECT MASK", "POLYGON MASK");
    Error("OBS", "multi-patterning masks are not supported"; "RECT MASK", "POLYGON MASK");
    Ignored("top", "names are always case sensitive"; "NAMESCASESENSITIVE");
    Ignored("top", "global spacing settings are lost"; "USEMINSPACING",
        "CLEARANCEMEASURE");
    Ignored("top", "custom properties are lost"; "PROPERTYDEFINITIONS");
    Ignored("top", "non-default routing rules are lost"; "NONDEFAULTRULE");
    Ignored("top", "same-net spacing rules are lost"; "SPACING");
    Ignored("top", "vendor extensions are lost"; "BEGINEXT");
    Ignored("BEGINEXT", "vendor extension lost"; "ENDEXT");
    Ignored("top", "wire extension at pins is not modelled"; "NOWIREEXTENSIONATPIN");
    Ignored("UNITS", "power units are not used"; "POWER");
    Ignored("UNITS", "current units are not used"; "CURRENT");
    Ignored("UNITS", "voltage units are not used"; "VOLTAGE");
    Ignored("UNITS", "frequency units are not used"; "FREQUENCY");
    Ignored("LAYER", "layer rule lost"; "TABLEENTRIES", "WIREEXTENSION", "ARRAYSPACING",
        "PREFERENCLOSURE", "DIAGPITCH", "DIAGWIDTH", "DIAGSPACING", "DIAGMINEDGELENGTH",
        "MINSIZE", "MINIMUMCUT", "PROTRUSIONWIDTH", "SHRINKAGE", "CAPMULTIPLIER",
        "FILLACTIVESPACING", "MAXADJACENTSLOTSPACING", "MAXCOAXIALSLOTSPACING",
        "MAXEDGESLOTSPACING", "SLOTLENGTH", "SLOTWIDTH", "SLOTWIREWIDTH", "SLOTWIRELENGTH",
        "SPLITWIREWIDTH", "MASK");
    Ignored("LAYER", "layer thickness is lost"; "THICKNESS");
    Ignored("LAYER", "layer height is lost"; "HEIGHT");
    Ignored("LAYER", "custom properties are lost"; "PROPERTY");
    Ignored("LAYER", "antenna rule lost"; "ANTENNAMODEL", "ANTENNAAREARATIO",
        "ANTENNADIFFAREARATIO", "ANTENNASIDEAREARATIO", "ANTENNADIFFSIDEAREARATIO",
        "ANTENNACUMAREARATIO", "ANTENNACUMDIFFAREARATIO", "ANTENNAAREAFACTOR",
        "ANTENNACUMROUTINGPLUSCUT", "ANTENNAGATEPLUSDIFF", "ANTENNAAREAMINUSDIFF",
        "ANTENNAAREADIFFREDUCEPWL", "ANTENNACUMSIDEAREARATIO", "ANTENNACUMDIFFSIDEAREARATIO",
        "ANTENNASIDEAREAFACTOR", "ANTENNALENGTHFACTOR");
    Ignored("LAYER", "current density limits are lost"; "DCCURRENTDENSITY", "ACCURRENTDENSITY");
    Ignored("MACRO", "the link to the layout source is lost"; "FOREIGN");
    Ignored("MACRO", "macro data lost"; "SOURCE", "BUFFER", "INVERTER", "FUNCTION", "GENERATE",
        "GENERATOR", "CLOCKTYPE", "FIXEDMASK", "OBSSPACING");
    Ignored("MACRO", "equivalent macros are lost"; "EEQ", "LEQ");
    Ignored("MACRO", "macro density is lost"; "DENSITY");
    Ignored("PIN", "the pin shape type is lost"; "SHAPE");
    Ignored("PIN", "antenna rule lost"; "ANTENNAGATEAREA", "ANTENNADIFFAREA",
        "ANTENNAPARTIALMETALAREA", "ANTENNAPARTIALMETALSIDEAREA", "ANTENNAPARTIALCUTAREA",
        "ANTENNAMODEL");
    Ignored("PIN", "pin connectivity hints are lost"; "MUSTJOIN");
    Ignored("PIN", "the taper rule is lost"; "TAPERRULE");
    Ignored("PORT", "the port class is lost"; "CLASS");
    Ignored("PORT", "via shapes in the port are lost"; "VIA");
    Ignored("PORT", "the path width is lost"; "WIDTH");
    Ignored("OBS", "via shapes in the obstruction are lost"; "VIA");
    Ignored("OBS", "the path width is lost"; "WIDTH");
    Ignored("top", "top-level setting lost"; "MAXVIASTACK");
    Error("top", "aliases and scripts are not supported"; "&ALIAS", "&CREATEFILE", "&OPENFILE",
        "&CLOSEFILE", "&MESSAGE", "&WARNING", "&ERROR", "&FATALERROR", "&DEFINE", "&DEFINEB",
        "&DEFINES");
    Ignored("PIN", "pin data lost"; "PROPERTY", "NETEXPR", "SUPPLYSENSITIVITY",
        "GROUNDSENSITIVITY", "CURRENTSOURCE", "IV_TABLES", "LEAKAGE", "MAXDELAY", "MAXLOAD",
        "OUTPUTNOISEMARGIN", "INPUTNOISEMARGIN", "OUTPUTRESISTANCE", "PULLDOWNRES", "RESISTIVE",
        "RISESATCUR", "FALLSATCUR", "RISESLEWLIMIT", "FALLSLEWLIMIT", "RISETHRESH",
        "FALLTHRESH", "RISEVOLTAGETHRESHOLD", "FALLVOLTAGETHRESHOLD", "SCANUSE", "STRUCTURE",
        "TIEOFFR", "VHI", "VLO", "LEQ");
    Ignored("NONDEFAULTRULE", "non-default rule lost"; "PROPERTY", "HARDSPACING", "LAYER",
        "VIA", "USEVIA", "USEVIARULE", "MINCUTS");
    Ignored("LAYER ARRAYSPACING", "part of a layer rule lost"; "LONGARRAY", "WIDTH",
        "CUTSPACING", "ARRAYCUTS");
    Ignored("PROPERTY", "layout rule in a property lost"; "LEF58_*", "LEF_CDN_*");
    Ignored("PROPERTY", "removed in 6.0 (MACRO OBSSPACING); rule lost"; "LEF58_OBSSPACING");
    Ignored("PROPERTY", "removed in 6.0 (LAYER MANUFACTURINGGRID); rule lost";
        "LEF58_MANUFACTURINGGRID");
    Ignored("MACRO DENSITY", "macro density lost"; "LAYER", "RECT");
    Ignored("OBS LAYER", "power net exception lost"; "EXCEPTPGNET");
    Error("OBS LAYER", "LAYER SPACING on an obstruction is not supported"; "SPACING");
    Error("OBS LAYER", "LAYER DESIGNRULEWIDTH on an obstruction is not supported";
        "DESIGNRULEWIDTH");
    Error("OBS", "path shapes are not supported"; "PATH");
    Error("OBS ITERATE", "iterated shapes are not supported"; "DO");
    Ignored("PORT LAYER", "power net exception lost"; "EXCEPTPGNET");
    Error("PORT LAYER", "LAYER SPACING on a pin shape is not supported before LEF 6.0, which \
        ignores it"; "SPACING");
    Error("PORT LAYER", "LAYER DESIGNRULEWIDTH on a pin shape is not supported before LEF 6.0, \
        which ignores it"; "DESIGNRULEWIDTH");
    Error("PORT", "path shapes are not supported"; "PATH");
    Error("PORT ITERATE", "iterated shapes are not supported"; "DO");
    Ignored("PIN", "antenna data lost"; "ANTENNAMAXAREACAR", "ANTENNAMAXSIDEAREACAR",
        "ANTENNAMAXCUTCAR", "ANTENNASIZE", "ANTENNAMETALAREA", "ANTENNAMETALLENGTH");
    Ignored("SITE", "site data lost"; "ROWPATTERN");
    Ignored("NONDEFAULTRULE LAYER", "non-default rule lost"; "WIDTH", "DIAGWIDTH", "SPACING",
        "WIREEXTENSION");
    Ignored("top", "array floorplan lost"; "ARRAY");
    Ignored("top", "IR drop table lost"; "IRDROP");
    Ignored("top", "noise table lost"; "NOISETABLE");
    Ignored("top", "noise correction table lost"; "CORRECTIONTABLE");
    Ignored("top", "technology setting lost"; "MINFEATURE", "DIELECTRIC");
    Ignored("top", "noise setting lost"; "UNIVERSALNOISEMARGIN", "EDGERATETHRESHOLD1",
        "EDGERATETHRESHOLD2", "EDGERATESCALEFACTOR");
    Ignored("top", "antenna setting lost"; "INPUTPINANTENNASIZE", "OUTPUTPINANTENNASIZE",
        "INOUTPINANTENNASIZE", "ANTENNAINPUTGATEAREA", "ANTENNAINOUTDIFFAREA",
        "ANTENNAOUTPUTDIFFAREA");
    Ignored("top", "mask assignment lost"; "FIXEDMASK");
    Ignored("ARRAY", "array floorplan lost"; "CANPLACE", "CANNOTOCCUPY", "TRACKS", "GCELLGRID",
        "FLOORPLAN", "DEFAULTCAP");
    Ignored("LAYER", "current density limit lost"; "CURRENTDEN");
    Ignored("MACRO", "macro timing data lost"; "TIMING");
    Ignored("TIMING", "macro timing data lost"; "EXTENSION", "FALLCS", "FALLRS", "FALLSATT1",
        "FALLT0", "FROMPIN", "INTRINSIC", "RISECS", "RISERS", "RISESATT1", "RISET0", "SDFCOND",
        "SDFCONDEND", "SDFCONDSTART", "STABLE", "TABLEAXIS", "TABLEDIMENSION", "TABLEENTRIES",
        "TOPIN", "UNATENESS", "VARIABLE", "SETUP", "HOLD", "RECOVERY", "SKEW", "PERIOD", "MPWH",
        "MPWL");
    Ignored("SITE", "custom property lost"; "PROPERTY");
    Ignored("PORT LAYER", "custom property lost"; "PROPERTY");
    Ignored("OBS LAYER", "custom property lost"; "PROPERTY");
    Ignored("OBS LAYER", "obstruction type lost"; "REAL", "ABSTRACT", "NOROUTE");
    Error("PORT LAYER", "multi-patterning masks are not supported"; "MASK");
    Error("OBS LAYER", "multi-patterning masks are not supported"; "MASK");
    Error("PORT", "iterated shapes are not supported"; "PATH ITERATE", "RECT ITERATE",
        "POLYGON ITERATE", "VIA ITERATE");
    Error("OBS", "iterated shapes are not supported"; "PATH ITERATE", "RECT ITERATE",
        "POLYGON ITERATE", "VIA ITERATE");
    Ignored("MACRO", "site pattern lost"; "SITE pattern");
    Ignored("PORT LAYER", "an obstruction kind does not apply to a pin shape"; "REAL", "ABSTRACT",
        "NOROUTE");
    Ignored("PORT VIA", "via shapes in the port are lost"; "MASK", "PROPERTY");
    Ignored("OBS VIA", "via shapes in the obstruction are lost"; "MASK", "PROPERTY");
    Ignored("PROPERTYDEFINITIONS", "custom properties are lost"; "LIBRARY", "LAYER", "VIA",
        "VIARULE", "NONDEFAULTRULE", "MACRO", "PIN", "PORTOBS", "SITE", "INTEGER", "REAL",
        "STRING", "RANGE");
};

/// Constructs that a version adds or removes: (context, name, first version, version that
/// removes it). A construct that is not listed exists in every checked version. The first
/// version `V5_7` means "in 5.7 already", as the 5.8 What's New lists only what 5.8 adds. The
/// `LEF_CDN_` and `LEF58_` property prefixes are not listed: the 6.0 reference ties neither to a
/// version.
pub const INTRODUCED: &[Introduced] = &[
    ("top", "FIXEDMASK", Version::V5_8, None),
    ("MACRO", "FIXEDMASK", Version::V5_8, None),
    ("LAYER", "MASK", Version::V5_8, None),
    ("PORT", "RECT MASK", Version::V5_8, None),
    ("PORT", "POLYGON MASK", Version::V5_8, None),
    ("VIA", "RECT MASK", Version::V5_8, None),
    ("VIA", "POLYGON MASK", Version::V5_8, None),
    ("OBS", "RECT MASK", Version::V5_8, None),
    ("OBS", "POLYGON MASK", Version::V5_8, None),
    ("PORT LAYER", "MASK", Version::V5_8, None),
    ("OBS LAYER", "MASK", Version::V5_8, None),
    ("PORT VIA", "MASK", Version::V5_8, None),
    ("OBS VIA", "MASK", Version::V5_8, None),
    ("LAYER", "MANUFACTURINGGRID", Version::V6_0, None),
    ("MACRO", "OBSSPACING", Version::V6_0, None),
    ("SITE", "PROPERTY", Version::V6_0, None),
    ("PORT LAYER", "PROPERTY", Version::V6_0, None),
    ("OBS LAYER", "PROPERTY", Version::V6_0, None),
    ("PORT VIA", "PROPERTY", Version::V6_0, None),
    ("OBS VIA", "PROPERTY", Version::V6_0, None),
    ("PORT LAYER", "REAL", Version::V6_0, None),
    ("PORT LAYER", "ABSTRACT", Version::V6_0, None),
    ("PORT LAYER", "NOROUTE", Version::V6_0, None),
    ("OBS LAYER", "REAL", Version::V6_0, None),
    ("OBS LAYER", "ABSTRACT", Version::V6_0, None),
    ("OBS LAYER", "NOROUTE", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "PORTOBS", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "SITE", Version::V6_0, None),
    ("PIN", "NETEXPR", Version::V5_7, Some(Version::V6_0)),
    (
        "PROPERTY",
        "LEF58_OBSSPACING",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    (
        "PROPERTY",
        "LEF58_MANUFACTURINGGRID",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("top", "&ALIAS", Version::V5_7, Some(Version::V6_0)),
];

/// The first version that defines the construct and the version that removes it, if the
/// construct changed between 5.7 and 6.0. Returns `None` for a construct that every version
/// defines and for a construct that is not in the table.
#[must_use]
pub fn introduced(context: &str, name: &str) -> Option<(Version, Option<Version>)> {
    crate::lefdef::range(INTRODUCED, context, name)
}

/// Finds the row for `name` inside `context`.
#[must_use]
pub fn find(context: &str, name: &str) -> Option<&'static Construct> {
    crate::coverage::lookup(CONSTRUCTS, context, name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn introduced_entries_have_rows() {
        assert_eq!(
            introduced("PIN", "NETEXPR"),
            Some((Version::V5_7, Some(Version::V6_0)))
        );
        assert_eq!(
            introduced("MACRO", "OBSSPACING"),
            Some((Version::V6_0, None))
        );
        assert_eq!(introduced("top", "VERSION"), None);
        for (context, name, first, removed) in INTRODUCED {
            assert!(
                find(context, name).is_some(),
                "{context}: {name} has no row"
            );
            if let Some(removed) = removed {
                assert!(first < removed, "{context}: {name}");
            }
        }
    }
}
