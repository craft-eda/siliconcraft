//! The VHDL construct table: how the frontend treats each construct of IEEE Std 1076-2008
//! and IEEE Std 1076.6-2004.
//!
//! The inventory `data/vhdl-inventory.tsv` lists the constructs of the standards with the
//! clause that defines each; `cargo xtask coverage` checks the table and the inventory
//! against each other. The GHDL worker reports every construct outside the exchange schema
//! as a construct record, and [`lookup_vhdl`] classifies it.

use craft_api::coverage::Construct;

/// The inventory of VHDL constructs of the published references.
pub const VHDL_INVENTORY: &str = include_str!("../data/vhdl-inventory.tsv");

/// The versions of the published references that the VHDL inventory cites.
pub const VHDL_VERSIONS: &[&str] = &["1076-2008", "1076.6-2004"];

/// One row per VHDL construct: supported, ignored with a note, or an error.
pub const VHDL_CONSTRUCTS: &[Construct] = craft_api::construct_table! {
    Supported("lexical", "Whitespace is skipped by the GHDL lexer."; "white space");
    Supported("lexical", "Single-line and delimited comments carry no logic."; "line comment", "block comment");
    Supported("lexical", "Basic identifiers are case-insensitive and stored in canonical lower case by GHDL."; "basic identifier");
    Supported("lexical", "Extended identifiers are preserved and escaped for the Word IR."; "extended identifier");
    Supported("lexical", "Character, string, bit-string and abstract literals are evaluated by the worker."; "character literal", "string literal", "bit string literal", "abstract literal");

    Supported("library", "Library and use clauses resolve design units across libraries in analysis order."; "library clause", "use clause");
    Supported("library", "Context declarations and references are resolved by GHDL."; "context declaration", "context reference");
    Supported("library", "Packages, package bodies and generic package instantiations are elaborated by GHDL."; "package declaration", "package body", "package instantiation");

    Supported("type", "Enumeration types map to binary-encoded bit vectors of minimum width, with note RTL0430."; "enumeration type");
    Supported("type", "Constrained integer and natural ranges map to signed or unsigned bit vectors of the range width."; "integer type");
    Error("type", "Floating-point types are not in the Word IR."; "floating type");
    Error("type", "Physical types (such as time) have no hardware representation in the Word IR."; "physical type");
    Supported("type", "Constrained one-dimensional bit/std_logic vectors map to packed bits; arrays of vectors or records map to unpacked arrays."; "array type");
    Supported("type", "Records map to unpacked structs, split leaf by leaf at ports."; "record type");
    Supported("type", "Subtypes constrain bounds and resolution during elaboration."; "subtype declaration");
    Error("type", "Access types are dynamic heap pointers; simulation only."; "access type");
    Error("type", "File types perform host I/O; simulation only."; "file type");
    Error("type", "Protected types hold shared mutable state; simulation only."; "protected type");
    Supported("type", "Resolved std_logic and std_logic_vector with multiple drivers map to the tri-state merge; user resolution functions are not supported."; "resolution function");
    Error("type", "VHDL-AMS nature types are analog constructs."; "nature type");

    Supported("declaration", "Constants are evaluated at elaboration time and emitted as constants or constant tables."; "constant declaration");
    Supported("declaration", "Signals map to module nets or variables; signal assignments inside processes use non-blocking delta-cycle semantics."; "signal declaration");
    Supported("declaration", "Process and subprogram variables map to blocking variables; a variable read before write in a clocked process holds state."; "variable declaration");
    Error("declaration", "Shared variables allow unsynchronised concurrent mutation; simulation only."; "shared variable");
    Error("declaration", "File declarations perform host I/O; simulation only."; "file declaration");
    Supported("declaration", "Object and non-object aliases are resolved by the worker."; "alias declaration");
    Ignored("declaration", "User attribute declarations and specifications other than `keep` have no effect on the synthesised logic."; "attribute declaration", "attribute specification");
    Supported("declaration", "The attribute `keep` on a signal or variable sets the keep flag of the register or latch that holds it."; "attribute keep");
    Error("declaration", "Disconnection specifications model guarded signal timing; not in the synthesis subset."; "disconnection specification");
    Ignored("declaration", "Group declarations carry metadata only and have no effect on the synthesised logic."; "group declaration");
    Supported("declaration", "Synthesizable functions and procedures are inlined as subroutines or evaluated at elaboration time."; "subprogram declaration", "subprogram body", "subprogram instantiation");
    Error("declaration", "Impure or foreign subprograms without a synthesizable body are simulation-only."; "impure or foreign subprogram");
    Error("declaration", "VHDL-AMS quantity and terminal declarations are analog constructs."; "quantity or terminal declaration");

    Supported("expression", "VHDL-2008 condition operator `??` converts bit/std_ulogic to boolean."; "condition operator");
    Supported("expression", "Bitwise and boolean logical operators (and, or, nand, nor, xor, xnor, not, unary reductions)."; "logical operator");
    Supported("expression", "Relational operators (=, /=, <, <=, >, >=)."; "relational operator");
    Supported("expression", "VHDL-2008 matching relational operators (?=, ?/=, ?<, ?<=, ?>, ?>=) treat '-' as a don't-care mask."; "matching relational operator");
    Supported("expression", "Shift and rotate operators (sll, srl, sla, sra, rol, ror)."; "shift operator");
    Supported("expression", "Addition and subtraction operators (+, -)."; "adding operator");
    Supported("expression", "Array and vector concatenation (&)."; "concatenation operator");
    Supported("expression", "Unary plus and negation (+, -)."; "sign operator");
    Supported("expression", "Multiplication, division, remainder and modulo (*, /, mod, rem)."; "multiplying operator");
    Supported("expression", "Exponentiation (**) and absolute value (abs)."; "miscellaneous operator");
    Supported("expression", "Positional, named, range and `others` aggregates for vectors, arrays and records."; "aggregate");
    Supported("expression", "Indexed element access for vectors and arrays."; "indexed name");
    Supported("expression", "Constant and dynamic slice selection on vectors and arrays."; "slice name");
    Supported("expression", "Record field selection and package-qualified names."; "selected name");
    Supported("expression", "Type conversions between closely related vector and integer types."; "type conversion");
    Supported("expression", "Qualified expressions `T'(expr)` resolved by GHDL."; "qualified expression");
    Supported("expression", "Function calls (IEEE built-ins, constant-evaluated or inlined subroutines)."; "function call");
    Error("expression", "Allocators (`new`) allocate dynamic heap memory; simulation only."; "allocator");
    Error("expression", "External names reach across hierarchy boundaries; not synthesizable hardware."; "external name");
    Error("expression", "Access dereference (`.all`) operates on heap pointers; simulation only."; "dereference");

    Supported("statement", "Sequential signal assignment (`<=`) lowers as a non-blocking assignment."; "signal assignment");
    Supported("statement", "Sequential variable assignment (`:=`) lowers as a blocking assignment."; "variable assignment");
    Supported("statement", "VHDL-2008 sequential conditional and selected assignments."; "conditional assignment", "selected assignment");
    Ignored("statement", "Waveform `after` delays have no effect on the synthesised logic."; "after delay");
    Error("statement", "Signal `force` and `release` statements are simulation-only verification overrides."; "force or release");
    Supported("statement", "`if ... elsif ... else` sequential statements."; "if statement");
    Supported("statement", "`case` statements with static choices and `others`."; "case statement");
    Supported("statement", "VHDL-2008 matching `case?` statements treat `'-'` bits in choices as wildcards."; "matching case statement");
    Supported("statement", "`for` loops with static discrete bounds unrolled by lowering."; "for loop");
    Supported("statement", "`while` and plain loops unrolled up to `frontend.unroll_limit`."; "while loop", "infinite loop");
    Error("statement", "Loops whose bounds cannot be resolved during lowering are not synthesizable."; "unbounded loop");
    Supported("statement", "`next` and `exit` loop control statements."; "next statement", "exit statement");
    Supported("statement", "`return` from functions and procedures."; "return statement");
    Supported("statement", "`null` empty sequential statement."; "null statement");
    Supported("statement", "Sequential procedure calls inlined as subroutines."; "procedure call");
    Supported("statement", "`wait until rising_edge(clk)` / `falling_edge(clk)` single-wait clocked process template (IEEE 1076.6)."; "wait until clock");
    Error("statement", "General `wait for`, `wait on` or multiple `wait` statements are not synthesizable."; "wait statement");
    Ignored("statement", "Sequential `assert` and `report` statements are simulation diagnostics and have no effect on the synthesised logic."; "assertion statement", "report statement");
    Error("statement", "VHDL-AMS `break` statements are analog constructs."; "break statement");

    Supported("concurrent", "Process statements classified as clocked or combinational."; "process statement");
    Supported("concurrent", "Clocked processes matching IEEE 1076.6 edge templates (`rising_edge`, `falling_edge`, `clk'event`, async/sync reset)."; "clocked process");
    Supported("concurrent", "Combinational processes (`process(all)` or explicit sensitivity list; an incomplete list raises RTL0208)."; "combinational process");
    Supported("concurrent", "Concurrent simple, conditional (`when ... else`) and selected (`with ... select`) signal assignments."; "concurrent signal assignment", "concurrent conditional assignment", "concurrent selected assignment");
    Supported("concurrent", "Concurrent procedure calls lowered as combinational processes."; "concurrent procedure call");
    Ignored("concurrent", "Concurrent `assert` statements are simulation diagnostics and have no effect on the synthesised logic."; "concurrent assertion");
    Supported("concurrent", "Un-guarded `block` statements flattened into the enclosing architecture."; "block statement");
    Error("concurrent", "Guarded blocks with guard expressions are not in the synthesis subset."; "guarded block");
    Supported("concurrent", "`for`, `if` and `case` generate statements elaborated and unrolled by GHDL."; "for generate", "if generate", "case generate");
    Error("concurrent", "VHDL-AMS simultaneous statements are analog constructs."; "simultaneous statement");

    Supported("hierarchy", "Entities and architectures elaborate to one Word module per distinct generic and port-bound specialisation."; "entity declaration", "architecture body");
    Supported("hierarchy", "Generics are evaluated at elaboration time by GHDL."; "generic clause");
    Supported("hierarchy", "Ports of modes `in`, `out`, `inout` and `buffer`."; "port clause");
    Supported("hierarchy", "Component declarations, component instantiations and direct entity instantiations; unbound components map to library cells."; "component declaration", "component instantiation", "direct entity instantiation");
    Error("hierarchy", "Explicit configuration declarations and specifications are not supported in version 1."; "configuration declaration", "configuration specification");

    Supported("ieee_1164", "`std_logic` / `std_ulogic` 9-value logic mapped to 4-state (`0`/`L`->0, `1`/`H`->1, `U`/`X`/`W`/`-`->x, `Z`->z)."; "std_logic");
    Supported("ieee_1164", "`std_logic_vector` / `std_ulogic_vector` packed bit vectors with declared direction and bounds."; "std_logic_vector");
    Supported("ieee_1164", "`rising_edge` and `falling_edge` recognised in clocked process templates."; "rising_edge and falling_edge");
    Supported("ieee_1164", "Bit/std_logic conversion functions (`to_bit`, `to_bitvector`, `to_stdulogic`, `to_stdlogicvector`, `to_stdulogicvector`)."; "to_bit and to_stdlogic");
    Supported("ieee_1164", "Strength-stripping conversions (`to_x01`, `to_x01z`, `to_ux01`)."; "to_x01 and to_ux01");
    Error("ieee_1164", "`is_x` tests four-state metavalues at run time; not synthesizable hardware."; "is_x");

    Supported("numeric_std", "`unsigned` and `signed` vector types from `ieee.numeric_std`."; "unsigned and signed");
    Supported("numeric_std", "Built-in `numeric_std` arithmetic operators (`+`, `-`, `*`, `/`, `rem`, `mod`, `abs`)."; "numeric_std arithmetic");
    Supported("numeric_std", "Built-in `numeric_std` relational comparisons (`=`, `/=`, `<`, `<=`, `>`, `>=`)."; "numeric_std compare");
    Supported("numeric_std", "Built-in `numeric_std` shifts and rotates (`shift_left`, `shift_right`, `rotate_left`, `rotate_right`)."; "numeric_std shift and rotate");
    Supported("numeric_std", "Built-in `numeric_std` sizing and conversions (`resize`, `to_unsigned`, `to_signed`, `to_integer`)."; "numeric_std resize and convert");
    Supported("numeric_std", "`std_match` wildcard comparison with `'-'` don't-care bits."; "std_match");

    Supported("attribute", "Static array and range attributes (`'length`, `'left`, `'right`, `'high`, `'low`, `'range`, `'reverse_range`, `'ascending`) evaluated by GHDL."; "array and range attribute");
    Supported("attribute", "Static scalar type attributes (`'pos`, `'val`, `'succ`, `'pred`, `'leftof`, `'rightof`, `'subtype`, `'element`) evaluated by GHDL."; "type attribute");
    Supported("attribute", "Signal `'event` attribute recognised in IEEE 1076.6 clocked process templates."; "event attribute");
    Error("attribute", "Signal timing attributes (`'delayed`, `'stable`, `'quiet`, `'transaction`, `'last_event`, `'last_active`, `'last_value`, `'active`) are simulation-only."; "signal timing attribute");
    Error("attribute", "`'image` and `'value` string conversion attributes are simulation-only unless folded in an ignored report/assert."; "image and value attribute");
    Error("attribute", "`'path_name`, `'instance_name` and `'simple_name` are simulation-only unless folded in an ignored report/assert."; "name path attribute");

    Ignored("verification", "Embedded PSL verification directives and units have no effect on the synthesised logic."; "psl directive");
    Supported("verification", "`synthesis translate_off` / `translate_on` comment directives handled by GHDL."; "translate_off directive");
};

/// Looks up a VHDL construct by context and name.
#[must_use]
pub fn lookup_vhdl(context: &str, name: &str) -> Option<&'static Construct> {
    VHDL_CONSTRUCTS
        .iter()
        .find(|c| c.context == context && c.name == name)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use craft_api::coverage::Support;

    use super::*;

    fn items() -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
        VHDL_INVENTORY
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with('#') && !l.starts_with("name\t"))
            .map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                assert_eq!(f.len(), 5, "{l}");
                (f[0], f[1], f[2], f[3])
            })
            .collect()
    }

    #[test]
    fn vhdl_inventory_and_table_align() {
        let mut inv = BTreeSet::new();
        for (name, ctx, version, _) in items() {
            assert!(VHDL_VERSIONS.contains(&version), "{ctx} {name}: {version}");
            assert!(inv.insert((ctx, name)), "duplicate inventory {ctx} {name}");
        }
        let mut tbl = BTreeSet::new();
        for c in VHDL_CONSTRUCTS {
            assert!(!c.note.is_empty(), "{} {} has no note", c.context, c.name);
            assert!(
                !(c.context == "expression" && c.support == Support::Ignored),
                "{} is Ignored in expression",
                c.name
            );
            assert!(
                tbl.insert((c.context, c.name)),
                "duplicate table {} {}",
                c.context,
                c.name
            );
        }
        let missing: Vec<_> = inv.difference(&tbl).collect();
        let extra: Vec<_> = tbl.difference(&inv).collect();
        assert!(
            missing.is_empty(),
            "missing from VHDL_CONSTRUCTS: {missing:?}"
        );
        assert!(extra.is_empty(), "extra in VHDL_CONSTRUCTS: {extra:?}");
    }
}
