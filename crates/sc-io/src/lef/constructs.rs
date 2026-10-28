//! The LEF construct table: what the reader uses, drops and rejects.
//!
//! The table covers LEF 5.7 (the Cadence LEF/DEF Language Reference 5.7, chapters 1 to 3) and
//! the 5.8 and 6.0 additions (multi-patterning masks, `PROPERTY` and `OBSSPACING` in macros,
//! the obsolete blocks the Si2 parser still reads). A context is the enclosing block; a context
//! such as `PORT LAYER` names the clauses of a statement. Rows for blocks the reader skips as a
//! whole (`VIA`, `ARRAY`, ...) document what is inside them.
//!
//! The inventory in `data/lef-inventory.tsv` lists the constructs of the references with their
//! version and page; `tests/keywords.rs` checks it against this table both ways.
//!
//! The reader reports the declared `VERSION` but does not check constructs against it. Every
//! construct that is newer than 5.7 (masks, `OBSSPACING`, the 6.0 `PROPERTY` statements) is an
//! error or an ignored note already, so a version check would add a second message and never
//! change what is read. The 5.7 reference gives no first version for its statements.

use crate::coverage::{Construct, construct_table};

/// Every construct the reader knows, by (context, name). The context `top` is the file level.
/// The name is the first keyword of the statement or block. A name ending in `*` matches any
/// name with that prefix. Anything not listed is unknown (`LEF0004`).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("top", ""; "VERSION", "BUSBITCHARS", "DIVIDERCHAR", "UNITS", "MANUFACTURINGGRID",
        "SITE", "LAYER", "MACRO");
    Supported("UNITS", ""; "DATABASE", "TIME", "CAPACITANCE", "RESISTANCE");
    Supported("SITE", ""; "CLASS", "SYMMETRY", "SIZE");
    Supported("LAYER", ""; "TYPE", "DIRECTION", "PITCH", "OFFSET", "WIDTH", "RESISTANCE",
        "CAPACITANCE", "EDGECAPACITANCE");
    Supported("MACRO", ""; "CLASS", "ORIGIN", "SIZE", "SYMMETRY", "SITE", "PIN", "OBS", "PROPERTY");
    Supported("PROPERTY", "marks an abstract, estimated view"; "sc_abstract");
    Supported("PIN", ""; "DIRECTION", "USE", "PORT");
    Supported("PORT", ""; "LAYER", "RECT");
    Supported("OBS", ""; "LAYER", "RECT");
    Error("PORT", "polygon shapes are not supported"; "POLYGON");
    Error("OBS", "polygon shapes are not supported"; "POLYGON");
    Error("PORT", "multi-patterning masks are not supported"; "RECT MASK");
    Error("OBS", "multi-patterning masks are not supported"; "RECT MASK");
    Ignored("top", "names are always case sensitive"; "NAMESCASESENSITIVE");
    Ignored("top", "the compiled library has no spacing rules"; "USEMINSPACING",
        "CLEARANCEMEASURE");
    Ignored("top", "custom properties are lost"; "PROPERTYDEFINITIONS");
    Ignored("top", "via shapes are lost"; "VIA");
    Ignored("top", "via generation rules are lost"; "VIARULE");
    Ignored("top", "non-default routing rules are lost"; "NONDEFAULTRULE");
    Ignored("top", "same-net spacing rules are lost"; "SPACING");
    Ignored("top", "vendor extensions are lost"; "BEGINEXT");
    Ignored("BEGINEXT", "vendor extension lost"; "ENDEXT");
    Ignored("top", "wire extension at pins is not modelled"; "NOWIREEXTENSIONATPIN");
    Ignored("UNITS", "power units are not used"; "POWER");
    Ignored("UNITS", "current units are not used"; "CURRENT");
    Ignored("UNITS", "voltage units are not used"; "VOLTAGE");
    Ignored("UNITS", "frequency units are not used"; "FREQUENCY");
    Ignored("LAYER", "layer rule lost"; "SPACING", "SPACINGTABLE", "AREA", "MINWIDTH",
        "MAXWIDTH", "MINENCLOSEDAREA", "ENCLOSURE", "TABLEENTRIES", "WIREEXTENSION",
        "ARRAYSPACING", "PREFERENCLOSURE", "DIAGPITCH", "DIAGWIDTH", "DIAGSPACING",
        "DIAGMINEDGELENGTH", "MINSIZE", "MINIMUMCUT", "MINSTEP", "PROTRUSIONWIDTH", "SHRINKAGE",
        "CAPMULTIPLIER", "FILLACTIVESPACING", "MAXADJACENTSLOTSPACING", "MAXCOAXIALSLOTSPACING",
        "MAXEDGESLOTSPACING", "SLOTLENGTH", "SLOTWIDTH", "SLOTWIREWIDTH", "SLOTWIRELENGTH",
        "SPLITWIREWIDTH", "MASK", "MANUFACTURINGGRID");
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
    Ignored("LAYER", "metal density rules are lost"; "MAXIMUMDENSITY", "DENSITYCHECKWINDOW",
        "DENSITYCHECKSTEP", "MINIMUMDENSITY");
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
    Ignored("VIA", "via data lost"; "PROPERTY", "DEFAULT", "VIARULE", "CUTSIZE", "LAYERS",
        "CUTSPACING", "ENCLOSURE", "ROWCOL", "ORIGIN", "OFFSET", "PATTERN", "RESISTANCE",
        "LAYER", "RECT", "POLYGON");
    Ignored("VIARULE", "via rule lost"; "PROPERTY", "LAYER", "VIA");
    Ignored("LAYER SPACING", "part of a layer rule lost"; "CENTERTOCENTER", "SAMENET", "LAYER",
        "STACK", "ADJACENTCUTS", "EXCEPTSAMEPGNET", "PARALLELOVERLAP", "AREA", "RANGE",
        "USELENGTHTHRESHOLD", "INFLUENCE", "LENGTHTHRESHOLD", "WITHIN", "PARALLELEDGE",
        "TWOEDGES", "PGONLY", "NOTCHLENGTH", "NOTCHSPACING", "ENDOFLINE", "ENDOFNOTCHWIDTH");
    Ignored("LAYER ARRAYSPACING", "part of a layer rule lost"; "LONGARRAY", "WIDTH",
        "CUTSPACING", "ARRAYCUTS");
    Ignored("PROPERTY", "layout rule in a property lost"; "LEF58_*", "LEF_CDN_*");
    Ignored("PROPERTY", "removed in 6.0 (MACRO OBSSPACING); rule lost"; "LEF58_OBSSPACING");
    Ignored("PROPERTY", "removed in 6.0 (LAYER MANUFACTURINGGRID); rule lost";
        "LEF58_MANUFACTURINGGRID");
    Ignored("LAYER SPACINGTABLE", "part of a layer rule lost"; "PARALLELRUNLENGTH", "INFLUENCE",
        "TWOWIDTHS", "PRL");
    Ignored("MACRO DENSITY", "macro density lost"; "LAYER", "RECT");
    Ignored("OBS LAYER", "power net exception lost"; "EXCEPTPGNET");
    Error("OBS LAYER", "LAYER SPACING in a port or obstruction is not supported"; "SPACING");
    Error("OBS LAYER", "LAYER DESIGNRULEWIDTH in a port or obstruction is not supported";
        "DESIGNRULEWIDTH");
    Error("OBS", "path shapes are not supported"; "PATH");
    Error("OBS ITERATE", "iterated shapes are not supported"; "DO");
    Ignored("PORT LAYER", "power net exception lost"; "EXCEPTPGNET");
    Error("PORT LAYER", "LAYER SPACING in a port or obstruction is not supported"; "SPACING");
    Error("PORT LAYER", "LAYER DESIGNRULEWIDTH in a port or obstruction is not supported";
        "DESIGNRULEWIDTH");
    Error("PORT", "path shapes are not supported"; "PATH");
    Error("PORT ITERATE", "iterated shapes are not supported"; "DO");
    Ignored("PIN", "antenna data lost"; "ANTENNAMAXAREACAR", "ANTENNAMAXSIDEAREACAR",
        "ANTENNAMAXCUTCAR", "ANTENNASIZE", "ANTENNAMETALAREA", "ANTENNAMETALLENGTH");
    Ignored("SITE", "site data lost"; "ROWPATTERN");
    Ignored("NONDEFAULTRULE LAYER", "non-default rule lost"; "WIDTH", "DIAGWIDTH", "SPACING",
        "WIREEXTENSION");
    Ignored("VIARULE LAYER", "via rule lost"; "DIRECTION", "WIDTH");
    Ignored("VIARULE GENERATE", "via rule lost"; "DEFAULT", "LAYER", "ENCLOSURE", "WIDTH",
        "RECT", "SPACING", "RESISTANCE");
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
};

/// Finds the row for `name` inside `context`.
#[must_use]
pub fn find(context: &str, name: &str) -> Option<&'static Construct> {
    crate::coverage::lookup(CONSTRUCTS, context, name)
}
