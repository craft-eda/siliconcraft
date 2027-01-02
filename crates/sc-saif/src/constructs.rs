//! The construct table of the SAIF reader and the inventory of the reference.
//!
//! The inventory (`data/saif-inventory.tsv`) lists the constructs of Annex I of IEEE Std
//! 1801-2018: every keyword of Table I.1, every syntax box and the lexical forms, each with its
//! clause and printed page. `cargo xtask coverage` checks the table against it, and a test of
//! this crate reads one small file for every row. A supported construct is read into the model;
//! an error construct is rejected with its code. No construct is skipped: the reader has no
//! ignored class, because every construct of the annex goes into the model. A form that the
//! grammar does not have and the reader accepts is a supported row with the version `extra` in
//! the inventory, a note code in its text and a case that checks the note.
//!
//! A context is the enclosing construct: `file`, `header`, `forward header`, `TIMESCALE`,
//! `backward info`, `library info`, `RTL info`, `backward instance`, `virtual instance`, `NET`,
//! `PORT`, `COND`, `IOPATH`, `cond_expr`, `LEAKAGE`, `LIBRARY`, `MODULE`, `PORT declaration`,
//! `COND directive`, `IOPATH directive`, `LEAKAGE declaration`, `RTL instance` or `lexical`.

use craft_api::construct_table;
use craft_api::coverage::Construct;

/// The versions of the reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["ieee1801-2018"];

/// How the reader treats each construct.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("file", "the root of all three kinds of file; the header and the direction give the kind";
        "SAIFILE");
    Supported("header", "the version string; a version other than 2.0 is noted (SAF0121); a second string `lib` or `LIB` marks a library forward file, and a forward file without it whose first construct is a `LIBRARY` is read as one (SAF0132)";
        "SAIFVERSION");
    Supported("header", "`backward` or `forward`; with the `lib` marker it gives the kind of file (SAF0112)";
        "DIRECTION");
    Supported("header", "an optional string, kept in the header; an absent one is noted (SAF0119)";
        "DESIGN");
    Supported("header", "an optional string, kept in the header; an absent one is noted (SAF0119)";
        "DATE");
    Supported("header", "an optional string, kept in the header; an absent one is noted (SAF0119)";
        "VENDOR");
    Supported("header", "an optional string, kept in the header; an absent one is noted (SAF0119)";
        "PROGRAM_NAME");
    Supported("header", "an optional string, kept in the header; an absent one is noted (SAF0119)";
        "PROGRAM_VERSION");
    Supported("header", "`/` or `.`; any other character is SAF0110; an absent value takes the default `.` (SAF0120)";
        "DIVIDER");
    Supported("header", "a factor of 1, 10 or 100 and a unit; an absent value takes the default 1 ns (SAF0120); anything else is SAF0111";
        "TIMESCALE");
    Supported("header", "a number; required in a backward file (SAF0105)";
        "DURATION");
    Error("forward header", "the header of a forward file has no time scale and no duration (SAF0109)";
        "TIMESCALE", "DURATION");
    Supported("header", "the items of Syntaxes 2, 24 and 40 in another order are read, with a note (SAF0126)";
        "items in another order");
    Supported("TIMESCALE", "a time unit";
        "s", "ms", "us", "ns", "ps", "fs");
    Supported("TIMESCALE", "the annex shows the factor and the unit as two tokens (`1 ps`); one word (`1ps`) is split, with a note (SAF0122)";
        "factor and unit in one word");
    Supported("backward info", "an instance of the top of the design";
        "INSTANCE", "VIRTUAL_INSTANCE");
    Error("backward info", "a library belongs to a library forward file (SAF0124)";
        "LIBRARY");
    Supported("library info", "the library name, an optional directory and the module declarations";
        "LIBRARY");
    Error("library info", "an instance belongs to a backward or RTL forward file (SAF0124)";
        "INSTANCE", "VIRTUAL_INSTANCE");
    Supported("RTL info", "an instance declaration";
        "INSTANCE");
    Supported("RTL info", "a forward file without the `lib` marker whose first construct is a `LIBRARY` is a library forward file (SAF0132)";
        "LIBRARY");
    Error("RTL info", "a virtual instance belongs to a backward file (SAF0124)";
        "VIRTUAL_INSTANCE");
    Supported("backward instance", "net switching specifications; the nets of all `NET` constructs of the instance are kept in file order";
        "NET");
    Supported("backward instance", "port switching specifications";
        "PORT");
    Supported("backward instance", "leakage specifications: state-dependent timing attributes";
        "LEAKAGE");
    Supported("backward instance", "a nested instance; at most 256 levels (SAF0115)";
        "INSTANCE", "VIRTUAL_INSTANCE");
    Supported("backward instance", "Syntax 22 puts them before the nested instances; the reader accepts them after, with a note (SAF0127)";
        "NET, PORT or LEAKAGE after an instance");
    Supported("backward instance", "Syntaxes 19, 20 and 21 need an entry; an empty construct is read as an empty list, with a note (SAF0129)";
        "NET, PORT or LEAKAGE without an entry");
    Supported("virtual instance", "the port switching specification of a virtual instance";
        "PORT");
    Supported("virtual instance", "Syntax 22 has exactly one `PORT`; none or several are read, with a note (SAF0128)";
        "no PORT or several PORT");
    Error("virtual instance", "a virtual instance holds a port specification only (SAF0109)";
        "NET", "LEAKAGE", "INSTANCE", "VIRTUAL_INSTANCE");
    Supported("NET", "a simple timing or toggle attribute of a net; twice in one entry is SAF0113";
        "T0", "T1", "TX", "TZ", "TB", "TC", "TG", "IG", "IK");
    Error("NET", "a net has simple attributes only (SAF0109)";
        "COND", "IOPATH");
    Supported("PORT", "a simple timing or toggle attribute of a port; twice in one entry is SAF0113";
        "T0", "T1", "TX", "TZ", "TB", "TC", "TG", "IG", "IK");
    Supported("PORT", "state-dependent toggle attributes, or state- and path-dependent ones when an item has `IOPATH`";
        "COND");
    Supported("PORT", "path-dependent toggle attributes";
        "IOPATH");
    Supported("COND", "the default item; one without an edge or up to two with different edges (SAF0114)";
        "COND_DEFAULT");
    Supported("COND", "the edge of an item";
        "RISE", "FALL");
    Supported("COND", "path-dependent toggle attributes as the attribute of an item";
        "IOPATH");
    Supported("COND", "the form of the annex example of I.3.10.3, `(IOPATH B) (TC 2)`, with the toggle attribute after the group of the pins, is read with a note (SAF0123)";
        "IOPATH pins in their own parentheses");
    Supported("COND", "the toggle attribute of an item";
        "TC", "TG", "IG", "IK");
    Supported("IOPATH", "the toggle attribute for the pins that no item names";
        "IOPATH_DEFAULT");
    Supported("IOPATH", "the toggle attribute of an item";
        "TC", "TG", "IG", "IK");
    Supported("cond_expr", "an operator; precedence `!`, `*`, `^`, `|`; expressions nest at most 128 levels (SAF0115)";
        "!", "*", "^", "|");
    Supported("cond_expr", "a parenthesised expression";
        "parentheses");
    Supported("cond_expr", "a pin name, kept as the file spells it";
        "port name");
    Supported("LEAKAGE", "a state-dependent timing item and the default";
        "COND", "COND_DEFAULT");
    Supported("LEAKAGE", "the timing attributes of an item";
        "T1", "T0");
    Supported("LIBRARY", "a module declaration";
        "MODULE");
    Supported("MODULE", "a port declaration or a leakage declaration";
        "PORT", "LEAKAGE");
    Supported("PORT declaration", "`(PORT name directive...)`, the grammar of Syntax 37";
        "single port name form");
    Supported("PORT declaration", "`(PORT (name directive...) ...)`, the form of the example of I.4.8 that Syntax 37 does not have, read with a note (SAF0130)";
        "list of ports form");
    Supported("PORT declaration", "Syntax 37 needs a port name; `(PORT)` is read as no port, with a note (SAF0129)";
        "PORT without a name");
    Supported("PORT declaration", "a state-dependent, SDPD or path-dependent toggle directive";
        "COND", "IOPATH");
    Supported("COND directive", "the default item and the edge word of an item";
        "COND_DEFAULT", "RISE_FALL");
    Supported("COND directive", "the path directive of an SDPD item";
        "IOPATH");
    Supported("IOPATH directive", "the default of a path directive";
        "IOPATH_DEFAULT");
    Supported("LEAKAGE declaration", "a state-dependent timing directive and its default";
        "COND", "COND_DEFAULT");
    Supported("RTL instance", "port and net mapping directives: the RTL name, the mapped name and, for a port, an optional string";
        "PORT", "NET");
    Supported("RTL instance", "a nested declaration; at most 256 levels (SAF0115)";
        "INSTANCE");
    Supported("RTL instance", "Syntax 50 puts the mapping directives before the nested declarations; the reader accepts them after, with a note (SAF0127)";
        "PORT or NET after an instance");
    Supported("lexical", "`//` to the end of the line";
        "line comment");
    Supported("lexical", "`/* */`, not nested";
        "block comment");
    Supported("lexical", "a non-negative decimal integer or real number (SAF0107 for anything else)";
        "number");
    Supported("lexical", "a string on one line (SAF0102)";
        "string");
    Supported("lexical", "a backslash and the character after it (SAF0117)";
        "escaped character");
    Supported("lexical", "a name that is no identifier of I.2.9 is kept as spelled, with a note (SAF0131)";
        "name that is no identifier");
    Supported("lexical", "`/` or `.` as the header says; an escaped divider is part of the identifier";
        "hierarchical separator");
    Supported("lexical", "a trailing `[number]` of an identifier, written plain or with escaped brackets; reported by `names::bus_bit`";
        "bus bit");
};

/// The inventory of the reference, one construct per line.
pub const INVENTORY: &str = include_str!("../data/saif-inventory.tsv");
