//! The construct table of the SPEF reader and the inventory of the reference.
//!
//! The inventory (`data/spef-inventory.tsv`) lists every token of the lexer and every section
//! of the grammar of the SPEF reader of `OpenSTA` (commit in `nix/opensta.nix`: files
//! `parasitics/SpefLex.ll`, `parasitics/SpefParse.yy` and `parasitics/SpefReader.cc`), with the
//! rule or function that reads it; `cargo xtask coverage` checks the table against it. The
//! reader takes the class of every keyword from this table: a supported one is read, an
//! ignored one is skipped with a note (`SPF0120`), an error one is rejected with a code.

use sc_api::construct_table;
use sc_api::coverage::Construct;

/// The versions of the reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["opensta"];

/// How the reader treats each construct. A context is the enclosing section: `header`, `top`
/// (between the sections), `*PORTS`, `*CONN`, `*D_NET`, `*CAP`, `*RES`, `*R_NET`, `*P` and `*I`
/// (the attributes of a connection), `name`, `value` or `lexical`.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("header", "a quoted string, checked and not kept";
        "*SPEF", "*DATE", "*VENDOR", "*PROGRAM", "*VERSION", "*DESIGN_FLOW");
    Supported("header", "the name of the design";
        "*DESIGN");
    Supported("header", "one of `.` `/` `|` `:`; names are read with it";
        "*DIVIDER", "*DELIMITER");
    Supported("header", "one of `[]`, `{}`, `()`, `<>`, `:` or `.`; bus bits of net names are read with it";
        "*BUS_DELIMITER");
    Supported("header", "NS or PS; checked, no time value is read";
        "*T_UNIT");
    Supported("header", "PF or FF; capacitances are converted to fF";
        "*C_UNIT");
    Supported("header", "OHM or KOHM; resistances are converted to kOhm";
        "*R_UNIT");
    Supported("header", "HENRY, MH or UH; checked, no inductance is read";
        "*L_UNIT");
    Supported("top", "";
        "*NAME_MAP", "*PORTS", "*D_NET");
    Ignored("top", "net lists and entity definitions are lost";
        "*POWER_NETS", "*GROUND_NETS", "*DEFINE", "*PDEFINE");
    Ignored("top", "physical ports and their attributes are lost";
        "*PHYSICAL_PORTS");
    Error("top", "a reduced or physical net has no parasitic network the model can hold (SPF0118)";
        "*R_NET", "*D_PNET", "*R_PNET");
    Supported("*NAME_MAP", "an index and the name it stands for";
        "name map entry");
    Supported("name", "a `*<n>` reference in a name, resolved through the name map";
        "name map reference");
    Supported("*PORTS", "the name and the direction of a port";
        "port entry");
    Ignored("*PORTS", "the coordinates, loads, slews and driving cells of the ports list are not kept";
        "*C", "*L", "*S", "*D");
    Supported("*P", "the coordinates of a port connection";
        "*C");
    Ignored("*P", "a load, slew or driving cell of a port connection is not kept";
        "*L", "*S", "*D");
    Supported("*I", "the coordinates and the cell of an instance pin; a pin without a cell is an error (SPF0116)";
        "*C", "*D");
    Ignored("*I", "a load or slew of an instance pin is not kept";
        "*L", "*S");
    Supported("*CONN", "";
        "*P", "*I");
    Ignored("*CONN", "the coordinates of an internal node are not kept";
        "*N");
    Ignored("*D_NET", "the routing confidence is not kept; inductors are not used";
        "*V", "*INDUC");
    Supported("*D_NET", "";
        "*CONN", "*CAP", "*RES", "*END");
    Supported("*D_NET", "a number; the total is the sum of the capacitors";
        "total capacitance");
    Supported("*CAP", "a node and a value";
        "ground capacitor");
    Supported("*CAP", "two nodes and a value";
        "coupling capacitor");
    Supported("*RES", "two nodes and a value";
        "resistor");
    Error("*R_NET", "the section is rejected as a whole (SPF0118)";
        "*DRIVER", "*CELL", "*C2_R1_C1", "*LOADS", "*RC", "*Q", "*K");
    Error("value", "a min:typ:max triple (SPF0113)";
        "triple value");
    Supported("lexical", "`//` to the end of the line, and `/* */`";
        "line comment", "block comment");
    Supported("lexical", "";
        "quoted string", "escaped character");
};

/// The inventory of the reference, one construct per line.
pub const INVENTORY: &str = include_str!("../data/spef-inventory.tsv");

/// The `(context, name)` of every Supported row that the writer emits.
pub const WRITES: &[(&str, &str)] = &[
    ("header", "*SPEF"),
    ("header", "*DESIGN"),
    ("header", "*DATE"),
    ("header", "*VENDOR"),
    ("header", "*PROGRAM"),
    ("header", "*VERSION"),
    ("header", "*DESIGN_FLOW"),
    ("header", "*DIVIDER"),
    ("header", "*DELIMITER"),
    ("header", "*BUS_DELIMITER"),
    ("header", "*T_UNIT"),
    ("header", "*C_UNIT"),
    ("header", "*R_UNIT"),
    ("header", "*L_UNIT"),
    ("top", "*NAME_MAP"),
    ("top", "*PORTS"),
    ("top", "*D_NET"),
    ("*NAME_MAP", "name map entry"),
    ("name", "name map reference"),
    ("*PORTS", "port entry"),
    ("*P", "*C"),
    ("*I", "*C"),
    ("*I", "*D"),
    ("*CONN", "*P"),
    ("*CONN", "*I"),
    ("*D_NET", "*CONN"),
    ("*D_NET", "*CAP"),
    ("*D_NET", "*RES"),
    ("*D_NET", "*END"),
    ("*D_NET", "total capacitance"),
    ("*CAP", "ground capacitor"),
    ("*CAP", "coupling capacitor"),
    ("*RES", "resistor"),
    ("lexical", "quoted string"),
    ("lexical", "escaped character"),
];

/// The row of `name` in `context`.
pub(crate) fn lookup(context: &str, name: &str) -> Option<&'static Construct> {
    CONSTRUCTS
        .iter()
        .find(|c| c.context == context && c.name == name)
}

/// True if `name` is a keyword of any context.
pub(crate) fn known(name: &str) -> bool {
    name.starts_with('*') && CONSTRUCTS.iter().any(|c| c.name == name)
}
