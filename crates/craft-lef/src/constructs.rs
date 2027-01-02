//! The LEF construct table: what the reader uses, drops and rejects.
//!
//! The table covers LEF 6.0 (the LEF/DEF 6.0 Language Reference, chapters 1 to 5), the
//! constructs that 6.0 removes (from the 5.8 Language Reference and the 6.0 What's New) and the
//! obsolete blocks the Si2 5.8 parser still reads. A context is the enclosing block; a context
//! such as `PORT LAYER` names the clauses of a statement. Rows for blocks the reader skips as a
//! whole (`ARRAY`, ...) document what is inside them.
//!
//! The inventory in `data/lef-inventory.tsv` lists the constructs of the references with their
//! version and page; `tests/it/keywords.rs` checks it against this table both ways.
//!
//! [`introduced`] gives, for the constructs that 5.8 or 6.0 adds or that 6.0 removes, the
//! versions between which a file may use them. The reader warns (`LEF0007`) about a construct
//! outside that range, and still reads or skips it as the table says. No construct changes its
//! meaning between 5.7 and 6.0 except `SPACING` and `DESIGNRULEWIDTH` on a pin port layer,
//! which LEF 6.0 ignores (`LEF0010`).

use crate::coverage::Construct;
use crate::lefdef::{Introduced, Version};
use craft_api::construct_table;

/// Every construct the reader knows, by (context, name). The context `top` is the file level.
/// The name is the first keyword of the statement or block. A name ending in `*` matches any
/// name with that prefix. Anything not listed is unknown (`LEF0004`).
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("top", ""; "VERSION", "BUSBITCHARS", "DIVIDERCHAR", "UNITS", "MANUFACTURINGGRID",
        "SITE", "LAYER", "MACRO", "VIA", "VIARULE");
    Supported("top", "a non-default rule of the library"; "NONDEFAULTRULE");
    Supported("UNITS", ""; "DATABASE", "TIME", "CAPACITANCE", "RESISTANCE");
    Supported("SITE", ""; "CLASS", "SYMMETRY", "SIZE");
    Supported("LAYER", ""; "TYPE", "DIRECTION", "PITCH", "OFFSET", "WIDTH", "RESISTANCE",
        "CAPACITANCE", "EDGECAPACITANCE");
    Supported("LAYER", "a routing rule of the library"; "SPACING", "SPACINGTABLE", "AREA",
        "MINWIDTH", "MAXWIDTH", "MINENCLOSEDAREA", "ENCLOSURE", "MINSTEP", "MANUFACTURINGGRID",
        "MAXIMUMDENSITY", "DENSITYCHECKWINDOW", "DENSITYCHECKSTEP", "MINIMUMDENSITY", "MINSIZE",
        "MINIMUMCUT", "THICKNESS");
    Supported("LAYER MINIMUMCUT", "a clause of a minimum cut rule"; "WIDTH", "WITHIN",
        "FROMABOVE", "FROMBELOW", "LENGTH");
    Supported("LAYER", "an antenna rule of the library"; "ANTENNAMODEL", "ANTENNAAREARATIO",
        "ANTENNADIFFAREARATIO", "ANTENNASIDEAREARATIO", "ANTENNADIFFSIDEAREARATIO",
        "ANTENNACUMAREARATIO", "ANTENNACUMDIFFAREARATIO", "ANTENNAAREAFACTOR",
        "ANTENNACUMROUTINGPLUSCUT", "ANTENNAGATEPLUSDIFF", "ANTENNAAREAMINUSDIFF",
        "ANTENNAAREADIFFREDUCEPWL", "ANTENNACUMSIDEAREARATIO", "ANTENNACUMDIFFSIDEAREARATIO",
        "ANTENNASIDEAREAFACTOR");
    Supported("LAYER ANTENNA", "a clause of an antenna rule"; "PWL", "DIFFUSEONLY");
    Supported("LAYER", "the routing rules of LEF58 properties"; "PROPERTY");
    Supported("LAYER PROPERTY", "a routing rule of the library"; "LEF58_SPACING",
        "LEF58_EOLKEEPOUT", "LEF58_LINEENDGAP", "LEF58_CORNERSPACING", "LEF58_WIDTHTABLE", "LEF_CDN_WIDTHTABLE",
        "LEF58_PITCH", "LEF58_RIGHTWAYONGRIDONLY", "LEF58_RECTONLY", "LEF_CDN_RECTONLY",
        "LEF58_CUTCLASS", "LEF58_SPACINGTABLE", "LEF_CDN_SPACINGTABLE", "LEF58_ENCLOSURE",
        "LEF58_AREA", "LEF_CDN_AREA", "LEF58_ENCLOSUREWITHEOL", "LEF_CDN_ENCLOSUREWITHEOL",
        "LEF58_MINWIDTH");
    Supported("LAYER PROPERTY", "the layer type"; "LEF58_TYPE", "LEF_CDN_TYPE");
    Ignored("LAYER PROPERTY", "routing rule in a property lost"; "LEF58_MINSTEP",
        "LEF58_EOLEXTENSIONSPACING", "LEF58_MINIMUMCUT", "LEF58_FORBIDDENSPACING",
        "LEF58_TWOWIRESFORBIDDENSPACING", "LEF58_ANTENNAGATEPLUSDIFF",
        "LEF58_VOLTAGESPACING", "LEF58_BACKSIDE", "LEF58_ENCLOSURETABLE", "LEF58_ARRAYSPACING",
        "LEF58_KEEPOUTZONE", "LEF58_MAXSPACING", "LEF58_REGION", "LEF58_SPANLENGTHTABLE",
        "LEF_CDN_SPANLENGTHTABLE", "LEF58_TRIMMEDMETAL", "LEF_CDN_TRIMMEDMETAL", "LEF58_WIDTH",
        "LEF_CDN_WIDTH");
    Ignored("LAYER PROPERTY", "layout rule in a property lost"; "LEF58_*", "LEF57_*",
        "LEF_CDN_*");
    Ignored("LAYER PROPERTY", "custom properties are lost"; "*");
    Supported("LEF58_SPACING", "a clause of an end of line rule"; "SPACING", "ENDOFLINE",
        "EXACTWIDTH", "WRONGDIRSPACING", "OPPOSITEWIDTH", "WITHIN", "SAMEMASK", "ENDPRLSPACING",
        "PRL", "ENDTOEND", "EXTENSION", "OTHERENDWIDTH", "MAXLENGTH", "MINLENGTH", "TWOSIDES",
        "PARALLELEDGE", "SUBTRACTEOLWIDTH", "TWOEDGES", "SAMEMETAL", "NONEOLCORNERONLY",
        "PARALLELSAMEMASK", "ENCLOSECUT", "ABOVE", "BELOW", "CUTSPACING", "ALLCUTS");
    Ignored("LEF58_SPACING", "end of line rule lost: the clause is not modelled";
        "EXCEPTEXACTWIDTH", "FILLCONCAVECORNER", "WITHCUT", "EQUALRECTWIDTH", "TOCONCAVECORNER",
        "TONOTCHLENGTH");
    Ignored("LEF58_SPACING", "wrong direction spacing rule in a property lost";
        "WRONGDIRECTION");
    Supported("LEF58_SPACING CUT", "a clause of an adjacent cut rule"; "SPACING",
        "CENTERTOCENTER", "ADJACENTCUTS", "WITHIN", "EXCEPTSAMEPGNET", "ENCLOSURE", "ABOVE",
        "BELOW", "ANYCUT", "EXCEPTSAMEMETAL", "METALMASK", "METALWIDTH", "CUTCLASS", "TO", "ALL",
        "PRL", "HORIZONTAL", "VERTICAL");
    Ignored("LEF58_SPACING CUT", "adjacent cut rule lost: the clause is not modelled";
        "EXACTALIGNED", "TWOCUTS", "TWOCUTSSPACING", "SAMECUT", "EACHCUTS", "EXCEPTEVENNUMCUT",
        "EXCEPTALLWITHIN", "EXCEPTLINEENDGAP", "NOPRL", "SIDEPARALLELOVERLAP", "SAMESIDE");
    Ignored("LEF58_SPACING CUT", "cut spacing rule in a property lost: the form is not \
        modelled"; "SAMEMASK", "MAXXY", "SAMENET", "SAMEMETAL", "SAMEVIA", "LAYER",
        "PARALLELOVERLAP", "PARALLELWITHIN", "SAMEMETALSHAREDEDGE", "AREA");
    Ignored("LEF58_SPACING CUT PLAIN", "cut spacing rule in a property lost: a spacing with \
        no further clause is not modelled"; "SPACING");
    Ignored("LEF58_SPACING CUT TWO WITHIN", "adjacent cut rule lost: a range of two `WITHIN` \
        values is not modelled"; "WITHIN");
    Ignored("LEF58_SPACING CUT CENTERTOCENTER PRL", "adjacent cut rule lost: \
        `CENTERTOCENTER` with `PRL` is not modelled"; "CENTERTOCENTER");
    Supported("LEF58_EOLKEEPOUT", "a clause of an end of line keep-out rule"; "EOLKEEPOUT",
        "EXTENSION", "EXCEPTWITHIN", "CORNERONLY", "MASK", "DIFFMASK", "SAMEMASK", "TWOSIDES",
        "RIGHTWAYONLY", "WRONGWAYONLY", "EXCEPTFROM", "BACKEDGE", "FRONTEDGE", "OTHEREOL",
        "EXACTALIGNED", "EXCEPTSAMESIDEMETAL", "EXCEPTNOOPPSIDEMETAL", "EXCEPTLINEENDSPACING",
        "EXCEPTLINEENDGAP", "EOLWITHINCUT", "FROMABOVE", "FROMBELOW", "EXCEPTEOLSPACING",
        "EXCEPTSAMEMETAL");
    Ignored("LEF58_EOLKEEPOUT", "keep-out rule lost: a violation needs every rule of the class \
        to fail, which is not modelled, and each rule alone would be stricter";
        "CLASS", "OTHERENDEOL");
    Ignored("LEF58_EOLKEEPOUT", "keep-out rule lost: the clause changes the window of line ends \
        that face each other, in a way that is stricter for some layouts and weaker for others";
        "FORWARDGAP");
    Ignored("LEF58_EOLKEEPOUT", "clause lost and the rule kept, weaker than the reference: the \
        extra forward window is not checked";
        "EXTRAFORWARDKEEPOUT");
    Supported("LEF58_LINEENDGAP", "a clause of a line end gap condition"; "LINEENDGAP", "WIDTH",
        "MASK");
    Supported("LEF58_CORNERSPACING", "a clause of a corner spacing rule"; "CORNERSPACING",
        "CONVEXCORNER", "CONCAVECORNER", "SAMEMASK", "CORNERONLY", "CORNERTOCORNER", "EXCEPTEOL",
        "EXCEPTJOGLENGTH", "EDGELENGTH", "INCLUDELSHAPE", "MINLENGTH", "EXCEPTNOTCH",
        "EXCEPTSAMENET", "EXCEPTSAMEMETAL", "WIDTH", "SPACING");
    Supported("LEF58_WIDTHTABLE", "a clause of a width table"; "WIDTHTABLE", "WRONGDIRECTION",
        "ORTHOGONAL");
    Supported("LEF58_PITCH", "a clause of a pitch rule"; "PITCH", "FIRSTLASTPITCH");
    Supported("LEF58_RIGHTWAYONGRIDONLY", "a clause of an on-grid rule"; "RIGHTWAYONGRIDONLY",
        "CHECKMASK");
    Supported("LEF58_RECTONLY", "a clause of a rectangle rule"; "RECTONLY",
        "EXCEPTNONCOREPINS");
    Supported("LEF58_AREA", "a clause of an area rule"; "AREA", "MASK", "EXCEPTMINWIDTH",
        "EXCEPTEDGELENGTH", "EXCEPTMINSIZE", "EXCEPTSTEP", "RECTWIDTH", "EXCEPTRECTANGLE");
    Ignored("LEF58_AREA", "area rule lost: the trim layer form is not modelled"; "LAYER",
        "OVERLAP");
    Supported("LEF58_ENCLOSUREWITHEOL", "a clause of a line end enclosure rule";
        "ENCLOSUREWITHEOL", "MASK", "CUTWITHIN", "EXCEPTNOCUTINOTHERMETALLENGTH", "CUTCLASS",
        "FROMABOVE", "FROMBELOW", "ENCLOSURE", "EXCEPTLINEENDSPACING", "ENCLOSURESPACING");
    Supported("LEF58_MINWIDTH", "the width of wires against the direction of the layer";
        "MINWIDTH", "WRONGDIRECTION");
    Ignored("LEF58_MINWIDTH RIGHT DIRECTION", "minimum width of wires along the direction lost";
        "MINWIDTH");
    Ignored("LEF58_MINWIDTH UNREAD", "minimum width lost: not in the known form, not above 0, or a second one for a direction";
        "MINWIDTH");
    Supported("LEF58_TYPE", "the layer type"; "TYPE");
    Ignored("LEF58_TYPE", "layer type lost: the clause is not modelled"; "LAYER", "VIRTUAL",
        "BOUNDARYTAP", "RCBLOCKAGE");
    Supported("LEF58_CUTCLASS", "a clause of a cut class"; "CUTCLASS", "WIDTH", "LENGTH", "CUTS");
    Error("LEF58_CUTCLASS", "cut class orientation is not supported"; "ORIENT");
    Supported("LEF58_SPACINGTABLE", "a clause of a cut spacing table"; "SPACINGTABLE",
        "DEFAULT", "SAMEMASK", "SAMENET", "SAMEMETAL", "SAMEVIA", "LAYER", "NOSTACK", "NONZEROENCLOSURE", "EXCEPTENCLOSURE",
        "CENTERTOCENTER", "CENTERANDEDGE", "NOPRL", "TO", "PRL", "HORIZONTAL", "VERTICAL",
        "MAXXY", "CUTCLASS", "SIDE", "END", "ORTHOGONAL", "WITHIN", "SPACING", "USEDEFAULT");
    Ignored("LEF58_SPACINGTABLE", "cut spacing table lost: the clause is not modelled";
        "PRLFORALIGNEDCUT", "ENDEXTENSION", "SIDEEXTENSION", "EXACTALIGNEDSPACING",
        "NONOPPOSITEENCLOSURESPACING", "OPPOSITEENCLOSURERESIZESPACING");
    Ignored("LEF58_SPACINGTABLE", "cut spacing table lost: the class `ALL` of a layer without \
        cut classes is modelled in a table with `LAYER` only"; "ALL");
    Ignored("LEF58_SPACINGTABLE PRL PAIR", "direction lost and the table kept, stricter than the \
        reference when the second spacing is the larger: the run length of the pair is also \
        measured in the other direction"; "HORIZONTAL", "VERTICAL");
    Ignored("LAYER PROPERTY OTHER KIND", "the property is not applied on a layer of this kind";
        "EOLKEEPOUT", "LINEENDGAP", "CORNERSPACING", "WIDTHTABLE", "PITCH", "RIGHTWAYONGRIDONLY",
        "RECTONLY",
        "CUTCLASS", "SPACINGTABLE", "ENCLOSURE", "AREA", "ENCLOSUREWITHEOL");
    Ignored("LAYER PROPERTY OTHER KIND DEFINED", "the property is lost on a layer of this kind: \
        the reference defines it there with a grammar that the reader does not model";
        "SPACING", "CORNERSPACING", "RECTONLY", "ENCLOSURE", "AREA");
    Supported("LEF58_SPACINGTABLE ROUTING", "a clause of a routing spacing table";
        "SPACINGTABLE", "PARALLELRUNLENGTH", "WRONGDIRECTION", "SAMEMASK", "EXCEPTEOL", "WIDTH",
        "EXCEPTWITHIN", "TWOWIDTHS", "MASK", "PRL", "DIRECTIONALSPANLENGTH",
        "EXACTSPANLENGTHSPACING", "TO", "SPANLENGTH", "EXACTSPACING", "SPACINGTOMINSPAN",
        "EXACTSELFSPACING", "NOEXCEPTEOL", "EOLSPACING");
    Ignored("LEF58_SPACINGTABLE ROUTING", "clause lost and the table kept, stricter than the \
        reference: it applies to every wire, not only to a diagonal one"; "DIAGONAL");
    Ignored("LEF58_SPACINGTABLE ROUTING", "clause lost and the table kept, weaker than the \
        reference: concave corners are not filled before the minimum spacing is checked";
        "FILLCONCAVECORNER");
    Ignored("LEF58_SPACINGTABLE ROUTING", "clause lost and the table kept, stricter than the \
        reference: the excepted wrong direction jogs also need the spacing of the table";
        "EXCEPTJOGLENGTH");
    Ignored("LEF58_SPACINGTABLE ROUTING", "a word of a clause that is lost with the clause";
        "EDGELENGTH", "INCLUDELSHAPE");
    Ignored("LEF58_SPACINGTABLE ROUTING", "spacing table lost, weaker than the reference: the \
        spacing to jogs and protrusions beside a wide wire is not checked"; "JOGTOJOGSPACING");
    Ignored("LEF58_SPACINGTABLE ROUTING", "spacing table lost, weaker than the reference: the \
        additional spacing by the span lengths of two shapes is not checked";
        "PARALLELSPANLENGTH");
    Ignored("LEF58_SPACINGTABLE ROUTING", "spacing table lost, weaker than the reference: the \
        spacing between perpendicular wires near a wide wire is not checked"; "INFLUENCE");
    Supported("LEF58_ENCLOSURE", "a clause of a cut enclosure rule"; "ENCLOSURE", "CUTCLASS",
        "ABOVE", "BELOW", "EOL", "MINLENGTH", "EOLONLY", "SHORTEDGEONEOL", "END", "SIDE", "WIDTH",
        "EXCEPTEXTRACUT", "PRL", "NOSHAREDEDGE");
    Ignored("LEF58_ENCLOSURE", "clause lost and the rule kept, stricter than the reference: the \
        whole cut needs the enclosure, including the part that is exempt"; "HOLLOW");
    Ignored("LEF58_ENCLOSURE", "cut enclosure rule lost: the clause is not modelled";
        "OFFCENTERLINE", "HORIZONTAL", "VERTICAL", "SIDESPACING", "ENDSPACING", "INCLUDEABUTTED",
        "LENGTH", "EXTRACUT", "REDUNDANTCUT", "PARALLEL", "CONCAVECORNERS");
    Supported("LAYER SPACING", "a clause of a spacing rule"; "CENTERTOCENTER", "SAMENET",
        "LAYER", "STACK", "ADJACENTCUTS", "EXCEPTSAMEPGNET", "PARALLELOVERLAP", "AREA", "RANGE",
        "USELENGTHTHRESHOLD", "INFLUENCE", "LENGTHTHRESHOLD", "WITHIN", "PARALLELEDGE",
        "TWOEDGES", "PGONLY", "NOTCHLENGTH", "NOTCHSPACING", "ENDOFLINE", "ENDOFNOTCHWIDTH");
    Supported("LAYER SPACINGTABLE", "a kind or clause of a spacing table";
        "PARALLELRUNLENGTH", "INFLUENCE", "TWOWIDTHS", "PRL", "ORTHOGONAL");
    Supported("VIA", ""; "DEFAULT", "VIARULE", "CUTSIZE", "LAYERS", "CUTSPACING", "ENCLOSURE",
        "ROWCOL", "ORIGIN", "OFFSET", "PATTERN", "RESISTANCE", "LAYER", "RECT", "POLYGON");
    Supported("VIA", "the mask of a via shape"; "RECT MASK", "POLYGON MASK");
    Ignored("VIA", "custom properties are lost"; "PROPERTY");
    Ignored("VIA", "obsolete since 5.6, no meaning for the library"; "TOPOFSTACKONLY");
    Supported("VIARULE", ""; "LAYER", "VIA");
    Ignored("VIARULE", "custom properties are lost"; "PROPERTY");
    Supported("VIARULE LAYER", ""; "DIRECTION", "WIDTH");
    Supported("VIARULE GENERATE", ""; "DEFAULT", "LAYER", "ENCLOSURE", "WIDTH", "RECT",
        "SPACING", "RESISTANCE");
    Supported("MACRO", ""; "CLASS", "ORIGIN", "FOREIGN", "SIZE", "SYMMETRY", "SITE", "PIN", "OBS", "PROPERTY");
    Supported("PROPERTY", "marks an abstract, estimated view"; "sc_abstract");
    Supported("PIN", ""; "DIRECTION", "USE", "PORT", "PROPERTY");
    Supported("PIN PROPERTY", "every port of the pin is connected on its own";
        "LEF58_MUSTJOINALLPORTS", "LEF_CDN_MUSTJOINALLPORTS");
    Supported("PIN PROPERTY", "the pin is reached by a via inside its shapes only";
        "LEF58_VIAINPINONLY", "LEF_CDN_VIAINPINONLY");
    Ignored("PIN PROPERTY", "pin data lost"; "*");
    Supported("PORT", ""; "LAYER", "RECT", "POLYGON", "RECT MASK", "POLYGON MASK");
    Supported("OBS", ""; "LAYER", "RECT", "POLYGON", "RECT MASK", "POLYGON MASK");
    Ignored("top", "names are always case sensitive"; "NAMESCASESENSITIVE");
    Ignored("top", "global spacing settings are lost"; "USEMINSPACING",
        "CLEARANCEMEASURE");
    Ignored("top", "custom properties are lost"; "PROPERTYDEFINITIONS");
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
        "PROTRUSIONWIDTH", "SHRINKAGE", "CAPMULTIPLIER",
        "FILLACTIVESPACING", "MAXADJACENTSLOTSPACING", "MAXCOAXIALSLOTSPACING",
        "MAXEDGESLOTSPACING", "SLOTLENGTH", "SLOTWIDTH", "SLOTWIREWIDTH", "SLOTWIRELENGTH",
        "SPLITWIREWIDTH");
    Supported("LAYER", "the mask count of the layer"; "MASK");
    Ignored("LAYER", "layer height is lost"; "HEIGHT");
    Ignored("LAYER", "antenna rule lost"; "ANTENNALENGTHFACTOR");
    Ignored("LAYER", "current density limits are lost"; "DCCURRENTDENSITY", "ACCURRENTDENSITY");
    Ignored("MACRO", "macro data lost"; "SOURCE", "BUFFER", "INVERTER", "FUNCTION", "GENERATE",
        "GENERATOR", "CLOCKTYPE", "OBSSPACING");
    Supported("MACRO", "no mask shifting"; "FIXEDMASK");
    Ignored("MACRO", "equivalent macros are lost"; "EEQ", "LEQ");
    Ignored("MACRO", "macro density is lost"; "DENSITY");
    Ignored("PIN", "the pin shape type is lost"; "SHAPE");
    Supported("PIN", "an antenna statement of a pin"; "ANTENNAGATEAREA", "ANTENNADIFFAREA",
        "ANTENNAPARTIALMETALAREA", "ANTENNAPARTIALMETALSIDEAREA", "ANTENNAPARTIALCUTAREA",
        "ANTENNAMODEL", "ANTENNAMAXAREACAR", "ANTENNAMAXSIDEAREACAR", "ANTENNAMAXCUTCAR");
    Supported("PIN ANTENNA", "a clause of a pin antenna statement"; "LAYER");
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
    Ignored("PIN", "pin data lost"; "NETEXPR", "SUPPLYSENSITIVITY",
        "GROUNDSENSITIVITY", "CURRENTSOURCE", "IV_TABLES", "LEAKAGE", "MAXDELAY", "MAXLOAD",
        "OUTPUTNOISEMARGIN", "INPUTNOISEMARGIN", "OUTPUTRESISTANCE", "PULLDOWNRES", "RESISTIVE",
        "RISESATCUR", "FALLSATCUR", "RISESLEWLIMIT", "FALLSLEWLIMIT", "RISETHRESH",
        "FALLTHRESH", "RISEVOLTAGETHRESHOLD", "FALLVOLTAGETHRESHOLD", "SCANUSE", "STRUCTURE",
        "TIEOFFR", "VHI", "VLO", "LEQ");
    Supported("NONDEFAULTRULE", "a statement of a non-default rule"; "HARDSPACING", "LAYER",
        "USEVIA", "USEVIARULE", "MINCUTS");
    Ignored("NONDEFAULTRULE", "custom properties are lost"; "PROPERTY");
    Ignored("NONDEFAULTRULE", "a via defined in a non-default rule is lost"; "VIA");
    Ignored("LAYER ARRAYSPACING", "part of a layer rule lost"; "LONGARRAY", "WIDTH",
        "CUTSPACING", "ARRAYCUTS");
    Ignored("PROPERTY", "layout rule in a property lost"; "LEF58_*", "LEF_CDN_*");
    Ignored("PROPERTY", "removed in 6.0 (MACRO OBSSPACING); rule lost"; "LEF58_OBSSPACING");
    Ignored("PROPERTY", "removed in 6.0 (LAYER MANUFACTURINGGRID); rule lost";
        "LEF58_MANUFACTURINGGRID");
    Ignored("MACRO DENSITY", "macro density lost"; "LAYER", "RECT");
    Ignored("OBS LAYER", "power net exception lost"; "EXCEPTPGNET");
    Ignored("OBS LAYER", "the spacing that other shapes keep to the obstruction is lost; a shape with \
        the spacing 0 is stored as one for the router only";
        "SPACING", "DESIGNRULEWIDTH");
    Error("OBS", "path shapes are not supported"; "PATH");
    Error("OBS ITERATE", "iterated shapes are not supported"; "DO");
    Ignored("PORT LAYER", "power net exception lost"; "EXCEPTPGNET");
    Error("PORT LAYER", "LAYER SPACING on a pin shape is not supported before LEF 6.0, which \
        ignores it"; "SPACING");
    Error("PORT LAYER", "LAYER DESIGNRULEWIDTH on a pin shape is not supported before LEF 6.0, \
        which ignores it"; "DESIGNRULEWIDTH");
    Error("PORT", "path shapes are not supported"; "PATH");
    Error("PORT ITERATE", "iterated shapes are not supported"; "DO");
    Ignored("PIN", "antenna data lost"; "ANTENNASIZE", "ANTENNAMETALAREA", "ANTENNAMETALLENGTH");
    Ignored("SITE", "site data lost"; "ROWPATTERN");
    Supported("NONDEFAULTRULE LAYER", "a value of a non-default rule"; "WIDTH", "SPACING",
        "WIREEXTENSION");
    Ignored("NONDEFAULTRULE LAYER", "diagonal routing is not modelled"; "DIAGWIDTH");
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
    Supported("top", "no mask shifting"; "FIXEDMASK");
    Supported("PROPERTY", "the layers whose masks may be shifted";
        "LEF58_LAYERMASKSHIFT", "LEF_CDN_LAYERMASKSHIFT");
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
    Error("PORT LAYER", "`MASK` is a clause of the shapes, not of `LAYER`"; "MASK");
    Error("OBS LAYER", "`MASK` is a clause of the shapes, not of `LAYER`"; "MASK");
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
