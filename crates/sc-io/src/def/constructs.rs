//! The DEF construct table: what the reader uses, drops and rejects.
//!
//! The table covers DEF 6.0 (the LEF/DEF 6.0 Language Reference, chapter "DEF Syntax"), the
//! constructs that 6.0 removes (from the 5.8 Language Reference and the 6.0 What's New) and the
//! sections that only the Si2 5.8 parser grammar reads. A file that declares VERSION 5.7 is
//! read with the 5.8 rules and checked against them without the additions that the 5.8 What's
//! New lists. A context is the enclosing statement or section; a context such as `PINS PORT`
//! names the clauses of a statement. Rows for sections the reader skips as a whole (`STYLES`,
//! `FILLS`, ...) document what is inside them.
//!
//! The inventory in `data/def-inventory.tsv` lists the constructs of the references with their
//! version and page; `tests/it/keywords.rs` checks it against this table both ways.
//!
//! [`introduced`] gives, for the constructs that one version adds or removes, the versions
//! between which a file may use them. The reader warns (`DEF0008`) about a construct outside
//! that range, and still reads or skips it as the table says.

use crate::coverage::Construct;
use crate::lefdef::Introduced;
pub use crate::lefdef::Version;
use sc_api::construct_table;

/// Every construct the reader knows, by (context, name). The context `top` is the file level.
/// The name is the first keyword of the statement or section, or the keyword of the clause. A
/// name ending in `*` matches any name with that prefix. Anything not listed is unknown
/// (`DEF0004`).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("top", ""; "VERSION", "DIVIDERCHAR", "BUSBITCHARS", "DESIGN", "UNITS", "DIEAREA",
        "ROW", "TRACKS", "COMPONENTS", "PINS", "NETS", "BLOCKAGES", "REGIONS", "GROUPS", "VIAS",
        "SPECIALNETS", "GCELLGRID", "SCANCHAINS");
    Ignored("top", "the technology name is not used"; "TECHNOLOGY");
    Ignored("top", "history text is lost"; "HISTORY");
    Ignored("top", "custom properties are lost"; "PROPERTYDEFINITIONS");
    Ignored("top", "styles are lost"; "STYLES");
    Supported("top", ""; "NONDEFAULTRULES");
    Ignored("top", "component mask shifts are lost"; "COMPONENTMASKSHIFT");
    Ignored("top", "pin properties are lost"; "PINPROPERTIES");
    Ignored("top", "slots are lost"; "SLOTS");
    Ignored("top", "fill shapes are lost"; "FILLS");
    Ignored("top", "vendor extensions are lost"; "BEGINEXT");
    Ignored("top", "names are always case sensitive"; "NAMESCASESENSITIVE");
    Ignored("top", "array floorplan is lost"; "ARRAY", "FLOORPLAN", "CANPLACE", "DEFAULTCAP");
    Error("top", "sites that cannot be occupied are not supported"; "CANNOTOCCUPY");
    Ignored("top", "obsolete section is lost"; "ASSERTIONS", "CONSTRAINTS", "IOTIMINGS",
        "FLOORPLANCONSTRAINTS", "TIMINGDISABLES", "PARTITIONS");
    Error("top", "aliases are not supported"; "&ALIAS");
    Supported("UNITS", ""; "DISTANCE", "MICRONS");
    Supported("ROW", ""; "DO", "BY", "STEP");
    Ignored("ROW", "row properties are lost"; "PROPERTY");
    Supported("TRACKS", ""; "X", "Y", "DO", "STEP", "LAYER");
    Ignored("TRACKS", "track mask assignments are lost"; "MASK", "SAMEMASK");
    Ignored("TRACKS", "track data is lost"; "PROPERTY", "WIDTH", "NDR");
    Supported("GCELLGRID", ""; "X", "Y", "DO", "STEP");
    Supported("COMPONENTS", ""; "PLACED", "FIXED", "UNPLACED", "COVER");
    Ignored("COMPONENTS", "component data is lost"; "EEQMASTER", "SOURCE", "WEIGHT", "PHYSICAL",
        "PINPROPERTY", "PROPERTY");
    Ignored("COMPONENTS", "component mask shift is lost"; "MASKSHIFT");
    Ignored("COMPONENTS", "the routing halo is lost"; "ROUTEHALO");
    Error("COMPONENTS", "component halos are not supported"; "HALO");
    Error("COMPONENTS", "use GROUPS to assign components to a region"; "REGION");
    Error("COMPONENTS", "soft fixed placement is not supported"; "SOFTFIXED");
    Supported("PINS", ""; "NET", "SPECIAL", "DIRECTION", "USE", "PORT");
    Ignored("PINS", "pin data is lost"; "NETEXPR", "SUPPLYSENSITIVITY", "GROUNDSENSITIVITY",
        "PROPERTY");
    Ignored("PINS", "antenna data is lost"; "ANTENNAPINPARTIALMETALAREA",
        "ANTENNAPINPARTIALMETALSIDEAREA", "ANTENNAPINPARTIALCUTAREA", "ANTENNAPINDIFFAREA",
        "ANTENNAMODEL", "ANTENNAPINGATEAREA", "ANTENNAPINMAXAREACAR", "ANTENNAPINMAXSIDEAREACAR",
        "ANTENNAPINMAXCUTCAR");
    Supported("PINS PORT", ""; "LAYER", "PLACED", "FIXED", "COVER", "PORT");
    Error("PINS PORT", "a polygon pin shape is not supported: an I/O pin holds rectangles"; "POLYGON");
    Error("PINS PORT", "a via pin shape is not supported: an I/O pin holds rectangles on one layer, and the reader does not expand a via into them"; "VIA");
    Ignored("PINS PORT", "pin shape data is lost"; "MASK", "SPACING", "DESIGNRULEWIDTH",
        "PROPERTY");
    Ignored("PINPROPERTIES", "pin properties are lost"; "PIN", "PROPERTY");
    Supported("NETS", ""; "PIN", "USE");
    Ignored("NETS", "net data is lost"; "SHIELDNET", "VPIN", "SUBNET", "XTALK",
        "SOURCE", "FIXEDBUMP", "FREQUENCY", "ORIGINAL", "PATTERN", "ESTCAP", "WEIGHT", "PROPERTY",
        "SYNTHESIZED");
    Supported("NETS", "the wire widths of the net"; "NONDEFAULTRULE");
    Supported("NETS", "regular wiring"; "COVER", "FIXED", "ROUTED", "NOSHIELD");
    Error("NETS", "must-join nets are not supported"; "MUSTJOIN");
    Error("NETS", "a wildcard connection is not supported"; "(* pin)");
    Ignored("NETS PATTERN", "the net routing pattern is lost"; "BALANCED", "STEINER", "TRUNK",
        "WIREDLOGIC");
    Supported("NETS wiring", ""; "NEW", "RECT", "VIRTUAL", "WIDTH");
    Error("NETS wiring", "multi-patterning masks are not supported"; "MASK");
    Error("NETS wiring", "non-Manhattan wire styles are not supported"; "STYLE");
    Supported("NETS wiring", "the wire width of the path"; "TAPER", "TAPERRULE");
    Ignored("NETS wiring", "the shield mark of the wiring is lost"; "SHIELD");
    Ignored("NETS wiring", "route properties are lost"; "PROPERTY");
    Supported("SPECIALNETS", "special wiring"; "COVER", "FIXED", "ROUTED");
    Error("SPECIALNETS", "shield wiring is not supported"; "SHIELD");
    Supported("SPECIALNETS", "the use and the pin names of the wildcard connections"; "USE",
        "(* pin)");
    Ignored("SPECIALNETS", "the connection of a component pin or an I/O pin is lost";
        "(compName pinName)");
    Ignored("SPECIALNETS", "special net data is lost"; "VOLTAGE",
        "SOURCE", "FIXEDBUMP", "ORIGINAL", "PATTERN", "ESTCAP", "WEIGHT", "PROPERTY",
        "SYNTHESIZED");
    Supported("SPECIALNETS wiring", ""; "NEW", "SHAPE", "RECT", "VIA", "DO", "BY", "STEP");
    Error("SPECIALNETS wiring", "multi-patterning masks are not supported"; "MASK");
    Error("SPECIALNETS wiring", "polygon special wiring is not supported"; "POLYGON");
    Error("SPECIALNETS wiring", "non-Manhattan wire styles are not supported"; "STYLE");
    Ignored("SPECIALNETS wiring", "route properties are lost"; "PROPERTY");
    Supported("SPECIALNETS SHAPE", ""; "RING", "PADRING", "BLOCKRING", "STRIPE", "FOLLOWPIN",
        "IOWIRE", "COREWIRE", "BLOCKWIRE", "BLOCKAGEWIRE", "FILLWIRE", "FILLWIREOPC", "DRCFILL");
    Supported("BLOCKAGES", ""; "LAYER", "PLACEMENT", "SOFT", "PARTIAL", "RECT");
    Error("BLOCKAGES", "polygon blockages are not supported"; "POLYGON");
    Ignored("BLOCKAGES", "the link of a blockage to its component is lost; the blockage stays at its rectangles";
        "COMPONENT");
    Error("BLOCKAGES", "a placement blockage for blocks only is not supported"; "ONLYBLOCKS");
    Error("BLOCKAGES", "a partial blockage without flops is not supported"; "NOFLOPS");
    Ignored("BLOCKAGES", "blockage data is lost"; "FILLS", "SLOTS", "PUSHDOWN", "EXCEPTPGNET", "ONLYPGNET",
        "SPACING", "DESIGNRULEWIDTH", "MASK", "NAME", "PROPERTY");
    Supported("REGIONS", ""; "TYPE");
    Ignored("REGIONS", "region properties are lost"; "PROPERTY");
    Supported("REGIONS TYPE", ""; "FENCE", "GUIDE");
    Supported("GROUPS", ""; "REGION", "COMPONENTS", "compNamePattern");
    Ignored("BLOCKAGES LAYER", "a density limit on a layer blockage is lost"; "PARTIAL");
    Ignored("GROUPS", "group data is lost"; "SOFT", "PROPERTY", "POWERDOMAIN");
    Error("GROUPS", "hierarchical groups are not supported"; "GROUPS", "HINSTS");
    Error("GROUPS", "a region given as a rectangle is not supported; define it in REGIONS";
        "REGION rect");
    Ignored("GROUPS SOFT", "soft group limits are lost"; "MAXHALFPERIMETER", "MAXX", "MAXY");
    Supported("VIAS", ""; "VIARULE", "CUTSIZE", "LAYERS", "CUTSPACING", "ENCLOSURE", "ROWCOL",
        "ORIGIN", "OFFSET", "PATTERN", "RECT");
    Error("VIAS", "polygon via shapes are not supported"; "POLYGON");
    Error("VIAS", "multi-patterning masks are not supported"; "MASK");
    Ignored("VIAS", "via properties are lost"; "PROPERTY");
    Ignored("VIAS", "the via pattern name is lost"; "PATTERNNAME");
    Ignored("STYLES", "styles are lost"; "STYLE");
    Supported("NONDEFAULTRULES", "the wire width per layer"; "LAYER");
    Ignored("NONDEFAULTRULES", "the spacing and via parts of a non-default rule are lost";
        "HARDSPACING", "VIA", "VIARULE", "MINCUTS", "PROPERTY");
    Supported("NONDEFAULTRULES LAYER", "the wire width"; "WIDTH");
    Ignored("NONDEFAULTRULES LAYER", "the spacing and extension of a non-default rule are lost";
        "DIAGWIDTH", "SPACING", "WIREEXT");
    Ignored("SLOTS", "slots are lost"; "LAYER", "RECT", "POLYGON");
    Ignored("FILLS", "fill shapes are lost"; "LAYER", "VIA", "MASK", "OPC", "RECT", "POLYGON",
        "PROPERTY");
    Supported("SCANCHAINS", ""; "PARTITION", "MAXBITS", "COMMONSCANPINS", "START", "FLOATING",
        "ORDERED", "STOP", "IN", "OUT", "BITS", "PIN");
    Ignored("SCANCHAINS", "the properties of a scan chain or an ordered list are lost"; "PROPERTY");
    Ignored("SCANCHAINS", "the name of an ordered list is lost"; "NAME");
    Ignored("PROPERTYDEFINITIONS", "custom properties are lost"; "DESIGN", "COMPONENT",
        "COMPONENTPIN", "GROUP", "NET", "SPECIALNET", "REGION", "ROW", "NONDEFAULTRULE", "BLOCKAGE",
        "PIN", "PINSHAPE", "ROUTE", "SCANCHAIN", "SPECIALROUTE", "VIA", "TRACK", "INTEGER", "REAL",
        "STRING", "NAMEMAPSTRING", "RANGE");
    Ignored("BEGINEXT", "vendor extension lost"; "ENDEXT");
    Ignored("CONSTRAINTS", "obsolete constraint is lost"; "NET", "PATH", "SUM", "DIFF",
        "WIREDLOGIC", "MAXDIST", "RISEMIN", "RISEMAX", "FALLMIN", "FALLMAX");
    Ignored("IOTIMINGS", "obsolete timing data is lost"; "RISE", "FALL", "VARIABLE", "SLEWRATE",
        "CAPACITANCE", "DRIVECELL", "FROMPIN", "TOPIN", "PARALLEL");
    Ignored("FLOORPLANCONSTRAINTS", "obsolete floorplan constraint is lost"; "HORIZONTAL",
        "VERTICAL", "ALIGN", "MAX", "MIN", "EQUAL", "BOTTOMLEFT", "TOPRIGHT", "ROWS", "COMPONENTS");
    Ignored("TIMINGDISABLES", "obsolete timing data is lost"; "FROMPIN", "TOPIN", "THRUPIN",
        "MACRO", "REENTRANTPATHS");
    Ignored("PARTITIONS", "obsolete partition data is lost"; "TURNOFF", "SETUPRISE", "SETUPFALL",
        "HOLDRISE", "HOLDFALL", "FROMCLOCKPIN", "FROMCOMPPIN", "FROMIOPIN", "TOCLOCKPIN",
        "TOCOMPPIN", "TOIOPIN", "RISE", "FALL", "RISEMIN", "RISEMAX", "FALLMIN", "FALLMAX", "MIN",
        "MAX", "PINS");
    Ignored("COMPONENTS", "obsolete component data is lost"; "FOREIGN", "GENERATE");
    Ignored("DEFAULTCAP", "obsolete pin capacitance is lost"; "MINPINS", "WIRECAP");
    Supported("NETS USE", ""; "ANALOG", "CLOCK", "GROUND", "POWER", "RESET", "SCAN", "SIGNAL",
        "TIEOFF");
    Supported("PINS USE", ""; "ANALOG", "CLOCK", "GROUND", "POWER", "RESET", "SCAN", "SIGNAL",
        "TIEOFF");
    Supported("PINS DIRECTION", ""; "INPUT", "OUTPUT", "INOUT");
    Supported("PINS DIRECTION", "FEEDTHRU is stored as INOUT"; "FEEDTHRU");
    Supported("ORIENT", ""; "N", "S", "E", "W", "FN", "FS", "FE", "FW");
    Ignored("COMPONENTS SOURCE", "the component source is lost"; "NETLIST", "DIST", "USER",
        "TIMING");
    Ignored("NETS SOURCE", "the net source is lost"; "DIST", "NETLIST", "TEST", "TIMING", "USER");
    Ignored("NAMESCASESENSITIVE", "names are always case sensitive"; "ON", "OFF");
    Ignored("PINS ANTENNAMODEL", "antenna data is lost"; "OXIDE1", "OXIDE2", "OXIDE3", "OXIDE4",
        "OXIDE5", "OXIDE6", "OXIDE7", "OXIDE8", "OXIDE9", "OXIDE10", "OXIDE11", "OXIDE12",
        "OXIDE13", "OXIDE14", "OXIDE15", "OXIDE16", "OXIDE17", "OXIDE18", "OXIDE19", "OXIDE20",
        "OXIDE21", "OXIDE22", "OXIDE23", "OXIDE24", "OXIDE25", "OXIDE26", "OXIDE27", "OXIDE28",
        "OXIDE29", "OXIDE30", "OXIDE31", "OXIDE32");
};

/// The Supported rows (context, name) that [`crate::def::write()`] emits. A test reads back the
/// output of a design that uses every feature and checks that the rows the reader meets are
/// exactly these. The coverage page marks them. The writer leaves out `COVER` (the database
/// has no cover status), `SPECIAL`, `PORT` and `USE` (the database has none) and the
/// `FEEDTHRU` direction (stored as `INOUT`). `compNamePattern` is the DEF 5.8 form of a group's
/// member list and `COMPONENTS` its DEF 6.0 form; a version writes one of them.
pub const WRITTEN: &[(&str, &str)] = &[
    ("top", "VERSION"),
    ("top", "DIVIDERCHAR"),
    ("top", "BUSBITCHARS"),
    ("top", "DESIGN"),
    ("top", "UNITS"),
    ("top", "DIEAREA"),
    ("top", "ROW"),
    ("top", "TRACKS"),
    ("top", "COMPONENTS"),
    ("top", "PINS"),
    ("top", "NETS"),
    ("top", "BLOCKAGES"),
    ("top", "REGIONS"),
    ("top", "GROUPS"),
    ("top", "VIAS"),
    ("top", "SPECIALNETS"),
    ("top", "GCELLGRID"),
    ("top", "SCANCHAINS"),
    ("SCANCHAINS", "PARTITION"),
    ("SCANCHAINS", "MAXBITS"),
    ("SCANCHAINS", "COMMONSCANPINS"),
    ("SCANCHAINS", "START"),
    ("SCANCHAINS", "FLOATING"),
    ("SCANCHAINS", "ORDERED"),
    ("SCANCHAINS", "STOP"),
    ("SCANCHAINS", "IN"),
    ("SCANCHAINS", "OUT"),
    ("SCANCHAINS", "BITS"),
    ("SCANCHAINS", "PIN"),
    ("GCELLGRID", "X"),
    ("GCELLGRID", "Y"),
    ("GCELLGRID", "DO"),
    ("GCELLGRID", "STEP"),
    ("VIAS", "VIARULE"),
    ("VIAS", "CUTSIZE"),
    ("VIAS", "LAYERS"),
    ("VIAS", "CUTSPACING"),
    ("VIAS", "ENCLOSURE"),
    ("VIAS", "ROWCOL"),
    ("VIAS", "ORIGIN"),
    ("VIAS", "OFFSET"),
    ("VIAS", "PATTERN"),
    ("VIAS", "RECT"),
    ("NETS", "ROUTED"),
    ("NETS", "FIXED"),
    ("NETS", "COVER"),
    ("NETS", "NOSHIELD"),
    ("NETS wiring", "RECT"),
    ("NETS wiring", "VIRTUAL"),
    ("NETS wiring", "WIDTH"),
    ("SPECIALNETS", "ROUTED"),
    ("SPECIALNETS", "FIXED"),
    ("SPECIALNETS", "COVER"),
    ("SPECIALNETS wiring", "SHAPE"),
    ("SPECIALNETS wiring", "RECT"),
    ("SPECIALNETS wiring", "VIA"),
    ("SPECIALNETS SHAPE", "STRIPE"),
    ("SPECIALNETS SHAPE", "FOLLOWPIN"),
    ("UNITS", "DISTANCE"),
    ("UNITS", "MICRONS"),
    ("ROW", "DO"),
    ("ROW", "BY"),
    ("ROW", "STEP"),
    ("TRACKS", "X"),
    ("TRACKS", "Y"),
    ("TRACKS", "DO"),
    ("TRACKS", "STEP"),
    ("TRACKS", "LAYER"),
    ("COMPONENTS", "PLACED"),
    ("COMPONENTS", "FIXED"),
    ("COMPONENTS", "UNPLACED"),
    ("PINS", "NET"),
    ("PINS", "DIRECTION"),
    ("PINS", "PORT"),
    ("PINS PORT", "PORT"),
    ("PINS PORT", "LAYER"),
    ("PINS PORT", "PLACED"),
    ("PINS PORT", "FIXED"),
    ("PINS DIRECTION", "INPUT"),
    ("PINS DIRECTION", "OUTPUT"),
    ("PINS DIRECTION", "INOUT"),
    ("NETS", "PIN"),
    ("BLOCKAGES", "LAYER"),
    ("BLOCKAGES", "PLACEMENT"),
    ("BLOCKAGES", "SOFT"),
    ("BLOCKAGES", "PARTIAL"),
    ("BLOCKAGES", "RECT"),
    ("REGIONS", "TYPE"),
    ("REGIONS TYPE", "FENCE"),
    ("REGIONS TYPE", "GUIDE"),
    ("GROUPS", "REGION"),
    ("GROUPS", "COMPONENTS"),
    ("GROUPS", "compNamePattern"),
    ("ORIENT", "N"),
    ("ORIENT", "S"),
    ("ORIENT", "E"),
    ("ORIENT", "W"),
    ("ORIENT", "FN"),
    ("ORIENT", "FS"),
    ("ORIENT", "FE"),
    ("ORIENT", "FW"),
];

/// Constructs that a version adds or removes: (context, name, first version, version that
/// removes it). A construct that is not listed exists in every checked version. The first
/// version `V5_7` means "in 5.7 already", as the 5.8 What's New lists only what 5.8 adds.
pub const INTRODUCED: &[Introduced] = &[
    ("top", "COMPONENTMASKSHIFT", Version::V5_8, None),
    ("COMPONENTS", "MASKSHIFT", Version::V5_8, None),
    ("BLOCKAGES", "MASK", Version::V5_8, None),
    ("FILLS", "MASK", Version::V5_8, None),
    ("TRACKS", "MASK", Version::V5_8, None),
    ("TRACKS", "SAMEMASK", Version::V5_8, None),
    ("PINS PORT", "MASK", Version::V5_8, None),
    ("VIAS", "MASK", Version::V5_8, None),
    ("NETS wiring", "MASK", Version::V5_8, None),
    ("NETS wiring", "RECT", Version::V5_8, None),
    ("NETS wiring", "VIRTUAL", Version::V5_8, None),
    ("SPECIALNETS wiring", "MASK", Version::V5_8, None),
    ("SPECIALNETS wiring", "VIA", Version::V5_8, None),
    ("BLOCKAGES", "ONLYPGNET", Version::V6_0, None),
    ("BLOCKAGES", "NAME", Version::V6_0, None),
    ("BLOCKAGES", "PROPERTY", Version::V6_0, None),
    ("BLOCKAGES", "ONLYBLOCKS", Version::V6_0, None),
    ("BLOCKAGES", "NOFLOPS", Version::V6_0, None),
    ("COMPONENTS", "SOFTFIXED", Version::V6_0, None),
    ("COMPONENTS", "PHYSICAL", Version::V6_0, None),
    ("COMPONENTS", "PINPROPERTY", Version::V6_0, None),
    ("PINS", "PROPERTY", Version::V6_0, None),
    ("PINS PORT", "PROPERTY", Version::V6_0, None),
    ("NETS wiring", "SHIELD", Version::V6_0, None),
    ("NETS wiring", "PROPERTY", Version::V6_0, None),
    ("NETS wiring", "WIDTH", Version::V6_0, None),
    ("SPECIALNETS wiring", "PROPERTY", Version::V6_0, None),
    ("FILLS", "PROPERTY", Version::V6_0, None),
    ("SCANCHAINS", "PROPERTY", Version::V6_0, None),
    ("SCANCHAINS", "NAME", Version::V6_0, None),
    ("VIAS", "PROPERTY", Version::V6_0, None),
    ("TRACKS", "PROPERTY", Version::V6_0, None),
    (
        "GROUPS",
        "compNamePattern",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("BLOCKAGES LAYER", "PARTIAL", Version::V6_0, None),
    ("TRACKS", "WIDTH", Version::V6_0, None),
    ("TRACKS", "NDR", Version::V6_0, None),
    ("GROUPS", "POWERDOMAIN", Version::V6_0, None),
    ("GROUPS", "GROUPS", Version::V6_0, None),
    ("GROUPS", "HINSTS", Version::V6_0, None),
    ("GROUPS", "COMPONENTS", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "BLOCKAGE", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "PIN", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "PINSHAPE", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "ROUTE", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "SCANCHAIN", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "SPECIALROUTE", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "VIA", Version::V6_0, None),
    ("PROPERTYDEFINITIONS", "TRACK", Version::V6_0, None),
    ("COMPONENTS", "SOURCE", Version::V5_7, Some(Version::V6_0)),
    ("COMPONENTS", "WEIGHT", Version::V5_7, Some(Version::V6_0)),
    ("COMPONENTS", "REGION", Version::V5_7, Some(Version::V6_0)),
    (
        "COMPONENTS SOURCE",
        "NETLIST",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    (
        "COMPONENTS SOURCE",
        "DIST",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    (
        "COMPONENTS SOURCE",
        "USER",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    (
        "COMPONENTS SOURCE",
        "TIMING",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("NETS", "SYNTHESIZED", Version::V5_7, Some(Version::V6_0)),
    ("NETS", "VPIN", Version::V5_7, Some(Version::V6_0)),
    ("NETS", "SUBNET", Version::V5_7, Some(Version::V6_0)),
    ("NETS", "XTALK", Version::V5_7, Some(Version::V6_0)),
    ("NETS", "ESTCAP", Version::V5_7, Some(Version::V6_0)),
    ("NETS", "ORIGINAL", Version::V5_7, Some(Version::V6_0)),
    ("NETS", "SOURCE", Version::V5_7, Some(Version::V6_0)),
    ("NETS SOURCE", "DIST", Version::V5_7, Some(Version::V6_0)),
    ("NETS SOURCE", "NETLIST", Version::V5_7, Some(Version::V6_0)),
    ("NETS SOURCE", "TEST", Version::V5_7, Some(Version::V6_0)),
    ("NETS SOURCE", "TIMING", Version::V5_7, Some(Version::V6_0)),
    ("NETS SOURCE", "USER", Version::V5_7, Some(Version::V6_0)),
    (
        "NETS PATTERN",
        "BALANCED",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    (
        "NETS PATTERN",
        "WIREDLOGIC",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("NETS", "NOSHIELD", Version::V5_7, Some(Version::V6_0)),
    ("NETS wiring", "TAPER", Version::V5_7, Some(Version::V6_0)),
    (
        "NETS wiring",
        "TAPERRULE",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("NETS wiring", "STYLE", Version::V5_7, Some(Version::V6_0)),
    ("PINS", "NETEXPR", Version::V5_7, Some(Version::V6_0)),
    ("PINS PORT", "SPACING", Version::V5_7, Some(Version::V6_0)),
    (
        "PINS PORT",
        "DESIGNRULEWIDTH",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("top", "PINPROPERTIES", Version::V5_7, Some(Version::V6_0)),
    ("top", "STYLES", Version::V5_7, Some(Version::V6_0)),
    ("top", "SLOTS", Version::V5_7, Some(Version::V6_0)),
    ("top", "BEGINEXT", Version::V5_7, Some(Version::V6_0)),
    ("top", "&ALIAS", Version::V5_7, Some(Version::V6_0)),
    ("PINPROPERTIES", "PIN", Version::V5_7, Some(Version::V6_0)),
    (
        "PINPROPERTIES",
        "PROPERTY",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("STYLES", "STYLE", Version::V5_7, Some(Version::V6_0)),
    ("SLOTS", "LAYER", Version::V5_7, Some(Version::V6_0)),
    ("SLOTS", "RECT", Version::V5_7, Some(Version::V6_0)),
    ("SLOTS", "POLYGON", Version::V5_7, Some(Version::V6_0)),
    ("BEGINEXT", "ENDEXT", Version::V5_7, Some(Version::V6_0)),
    (
        "SPECIALNETS",
        "SYNTHESIZED",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("SPECIALNETS", "SOURCE", Version::V5_7, Some(Version::V6_0)),
    (
        "SPECIALNETS",
        "ORIGINAL",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("SPECIALNETS", "ESTCAP", Version::V5_7, Some(Version::V6_0)),
    (
        "SPECIALNETS wiring",
        "STYLE",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    (
        "SPECIALNETS SHAPE",
        "BLOCKAGEWIRE",
        Version::V5_7,
        Some(Version::V6_0),
    ),
    ("BLOCKAGES", "SLOTS", Version::V5_7, Some(Version::V6_0)),
    (
        "BLOCKAGES",
        "DESIGNRULEWIDTH",
        Version::V5_7,
        Some(Version::V6_0),
    ),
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
    fn introduced_has_known_entries() {
        assert_eq!(
            introduced("COMPONENTS", "MASKSHIFT"),
            Some((Version::V5_8, None))
        );
        assert_eq!(
            introduced("COMPONENTS", "SOFTFIXED"),
            Some((Version::V6_0, None))
        );
        assert_eq!(
            introduced("top", "STYLES"),
            Some((Version::V5_7, Some(Version::V6_0)))
        );
        assert_eq!(introduced("top", "VERSION"), None);
        for (context, name, first, removed) in INTRODUCED {
            assert!(
                CONSTRUCTS
                    .iter()
                    .any(|c| c.context == *context && c.name == *name),
                "{context}: {name} has no row"
            );
            if let Some(removed) = removed {
                assert!(first < removed, "{context}: {name}");
            }
        }
    }

    #[test]
    fn rows_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for c in CONSTRUCTS {
            assert!(
                seen.insert((c.context, c.name)),
                "{}: {}",
                c.context,
                c.name
            );
        }
    }
}
