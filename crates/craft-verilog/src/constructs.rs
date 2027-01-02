//! The structural Verilog construct table: what the reader uses, drops and rejects.
//!
//! The reader covers the netlist subset of IEEE 1800-2023: modules with ports, nets and
//! `assign`, instances with named or ordered connections, and the constants and selects that
//! connect them. A context is `keyword` (a reserved word), `directive` (a compiler directive,
//! written with its backtick) or `syntax` (a form that is not a keyword, named in snake
//! case). The reader has no preprocessor, so every directive except the ones listed as
//! supported or ignored is an error; preprocess the netlist first.
//!
//! The inventory in `data/verilog-inventory.tsv` cites each row by clause and page of IEEE Std
//! 1800-2023. It lists all 248 reserved keywords of Annex B and all compiler directives of
//! clause 22, so no reserved word is unknown. The syntax forms are the ones the reader names.

use craft_api::construct_table;
use craft_format::coverage::Construct;

/// Every construct the reader knows, by (context, name). Anything not listed is not a
/// reserved word the reader recognises; it reads as a module name or a syntax error.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported("keyword", ""; "module", "macromodule", "endmodule", "input", "output", "inout",
        "wire", "tri", "supply0", "supply1", "assign", "parameter", "localparam");
    Supported("directive", ""; "`default_nettype");
    Supported("syntax", ""; "escaped_identifier", "line_comment", "block_comment",
        "sized_literal", "unsized_literal", "bit_select", "part_select", "concatenation",
        "replication", "named_connection", "ordered_connection", "ansi_port_list",
        "non_ansi_port_list", "implicit_net", "empty_named_connection");
    Supported("syntax", "the type is not stored"; "typed_parameter");
    Supported("syntax", "same meaning as an assign statement"; "net_decl_assignment");
    Ignored("keyword", "signedness does not change connectivity"; "signed", "unsigned");
    Ignored("keyword", "timing checks are skipped whole; timing is lost"; "specify",
        "endspecify");
    Ignored("directive", "the time scale is lost"; "`timescale");
    Ignored("directive", "the cell marker is lost"; "`celldefine", "`endcelldefine");
    Ignored("directive", "only resets the default net type to wire"; "`resetall");
    Ignored("syntax", "attributes have no effect on connectivity"; "attribute_instance");
    Error("syntax", "an attribute named `UPF_*` is power intent and a netlist cannot carry it";
        "upf_attribute");
    Ignored("syntax", "the delay on an assign is lost"; "delay_control");
    Error("keyword", "behavioural code is not supported"; "always", "always_comb", "always_ff",
        "always_latch", "initial", "final", "begin", "end", "if", "else", "case", "casex",
        "casez", "endcase", "default", "for", "foreach", "forever", "repeat", "while", "do",
        "break", "continue", "return", "fork", "join", "join_any", "join_none", "disable",
        "wait", "wait_order", "force", "release", "deassign", "forkjoin", "randcase",
        "randsequence", "unique", "unique0", "priority", "iff", "posedge", "negedge", "edge");
    Error("keyword", "generate blocks are not supported"; "generate", "endgenerate", "genvar");
    Error("keyword", "functions and tasks are not supported"; "function", "endfunction", "task",
        "endtask", "automatic", "static", "extern", "export", "import", "pure", "virtual",
        "void");
    Error("keyword", "classes and object-oriented code are not supported"; "class", "endclass",
        "extends", "implements", "new", "this", "super", "null", "local", "protected", "rand",
        "randc", "constraint", "solve", "before", "soft");
    Error("keyword", "interfaces and packages are not supported"; "interface", "endinterface",
        "modport", "package", "endpackage", "program", "endprogram", "clocking", "endclocking",
        "checker", "endchecker", "bind", "config", "endconfig", "design", "instance", "cell",
        "liblist", "library", "use", "incdir", "include", "global", "let", "alias");
    Error("keyword", "assertions and coverage are not supported"; "assert", "assume", "cover",
        "restrict", "expect", "property", "endproperty", "sequence", "endsequence",
        "covergroup", "endgroup", "coverpoint", "cross", "bins", "binsof", "ignore_bins",
        "illegal_bins", "wildcard", "dist", "first_match", "intersect", "throughout", "within",
        "matches", "with", "inside", "tagged", "accept_on", "reject_on", "sync_accept_on",
        "sync_reject_on", "eventually", "nexttime", "s_always", "s_eventually", "s_nexttime",
        "s_until", "s_until_with", "until", "until_with", "strong", "weak", "implies");
    Error("keyword", "primitive gates are not supported; instantiate a library cell";
        "and", "nand", "or", "nor", "xor", "xnor", "not", "buf", "bufif0", "bufif1", "notif0",
        "notif1", "nmos", "pmos", "rnmos", "rpmos", "cmos", "rcmos", "tran", "tranif0",
        "tranif1", "rtran", "rtranif0", "rtranif1", "pulldown", "pullup");
    Error("keyword", "user-defined primitives are not supported"; "primitive", "endprimitive",
        "table", "endtable");
    Error("keyword", "only wire, tri, supply0 and supply1 nets are supported"; "wand", "wor",
        "triand", "trior", "tri0", "tri1", "trireg", "uwire", "interconnect", "nettype");
    Error("keyword", "variables and data types are not supported; use wire"; "reg", "logic",
        "bit", "byte", "shortint", "int", "longint", "integer", "time", "real", "realtime",
        "shortreal", "string", "chandle", "event", "enum", "struct", "union", "packed", "type",
        "typedef", "var", "const", "context", "ref", "untyped");
    Error("keyword", "parameter overrides are not supported; the reader needs fixed values";
        "defparam", "specparam");
    Error("keyword", "drive strengths and net modifiers are not supported"; "highz0", "highz1",
        "pull0", "pull1", "strong0", "strong1", "weak0", "weak1", "small", "medium", "large",
        "scalared", "vectored", "pulsestyle_ondetect", "pulsestyle_onevent", "showcancelled",
        "noshowcancelled", "ifnone", "timeunit", "timeprecision");
    Error("directive", "there is no preprocessor: preprocess the netlist first"; "`include",
        "`define", "`undef", "`undefineall", "`ifdef", "`ifndef", "`else", "`elsif", "`endif",
        "`line", "`pragma", "`begin_keywords", "`end_keywords", "`unconnected_drive",
        "`nounconnected_drive", "`__FILE__", "`__LINE__");
    Error("syntax", "parameter values are not supported; write the value into the netlist";
        "parameter_value_assignment");
    Error("syntax", "indexed part selects are not supported; use a constant part select";
        "indexed_part_select");
    Error("syntax", "implicit named connections are not supported; write .a(a)";
        "implicit_named_connection");
    Error("syntax", "wildcard connections are not supported; name every connection";
        "wildcard_connection");
    Error("syntax", "hierarchical references are not supported"; "hierarchical_reference");
    Error("syntax", "real numbers are not supported"; "real_literal");
    Error("syntax", "strings are not supported"; "string_literal");
    Error("syntax", "the width is unknown: write a sized literal";
        "unsized_literal_in_connection");
    Error("syntax", "the width is unknown: write a sized literal"; "unbased_unsized_literal");
    Error("syntax", "net delays are not supported; the delay would be lost silently"; "net_delay");
    Error("syntax", "drive strengths are not supported"; "drive_strength");
    Error("syntax", "end labels are not supported; remove the label"; "end_label");
    Error("syntax", "instance arrays are not supported; write each instance"; "instance_array");
    Error("syntax", "operators are not supported in a connection or an assign";
        "operator");
};

#[cfg(test)]
mod tests {
    use super::*;
    use craft_format::coverage::Support;
    use craft_format::coverage::lookup;

    fn support(ctx: &str, name: &str) -> Support {
        lookup(CONSTRUCTS, ctx, name)
            .unwrap_or_else(|| panic!("no row for {ctx} {name}"))
            .support
    }

    #[test]
    fn structural_subset_is_supported() {
        for k in [
            "module",
            "macromodule",
            "endmodule",
            "input",
            "output",
            "inout",
            "wire",
            "tri",
            "supply0",
            "supply1",
            "assign",
            "parameter",
            "localparam",
        ] {
            assert_eq!(support("keyword", k), Support::Supported, "{k}");
        }
        assert_eq!(support("directive", "`default_nettype"), Support::Supported);
        for s in [
            "escaped_identifier",
            "line_comment",
            "block_comment",
            "sized_literal",
            "unsized_literal",
            "bit_select",
            "part_select",
            "concatenation",
            "replication",
            "named_connection",
            "ordered_connection",
            "ansi_port_list",
            "non_ansi_port_list",
            "implicit_net",
            "empty_named_connection",
            "net_decl_assignment",
        ] {
            assert_eq!(support("syntax", s), Support::Supported, "{s}");
        }
    }

    #[test]
    fn dropped_constructs_are_ignored() {
        for k in ["signed", "unsigned", "specify", "endspecify"] {
            assert_eq!(support("keyword", k), Support::Ignored, "{k}");
        }
        for d in ["`timescale", "`celldefine", "`endcelldefine", "`resetall"] {
            assert_eq!(support("directive", d), Support::Ignored, "{d}");
        }
        assert_eq!(support("syntax", "attribute_instance"), Support::Ignored);
        assert_eq!(support("syntax", "delay_control"), Support::Ignored);
    }

    #[test]
    fn everything_else_is_an_error_with_a_reason() {
        for k in [
            "always",
            "initial",
            "generate",
            "class",
            "interface",
            "and",
            "nand",
            "primitive",
            "reg",
            "logic",
            "wand",
            "wor",
            "triand",
            "trior",
            "tri0",
            "tri1",
            "trireg",
            "uwire",
            "defparam",
            "table",
        ] {
            assert_eq!(support("keyword", k), Support::Error, "{k}");
        }
        for d in ["`include", "`define", "`ifdef", "`undef"] {
            assert_eq!(support("directive", d), Support::Error, "{d}");
        }
        for s in [
            "parameter_value_assignment",
            "indexed_part_select",
            "implicit_named_connection",
            "wildcard_connection",
            "hierarchical_reference",
            "real_literal",
            "string_literal",
            "unsized_literal_in_connection",
            "unbased_unsized_literal",
        ] {
            assert_eq!(support("syntax", s), Support::Error, "{s}");
        }
        for c in CONSTRUCTS
            .iter()
            .filter(|c| c.support != Support::Supported)
        {
            assert!(!c.note.is_empty(), "{} {} needs a note", c.context, c.name);
        }
    }

    #[test]
    fn rows_are_unique() {
        let mut seen = std::collections::HashSet::new();
        for c in CONSTRUCTS {
            assert!(seen.insert((c.context, c.name)), "{} {}", c.context, c.name);
        }
    }
}
