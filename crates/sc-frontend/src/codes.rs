//! The diagnostic codes of this crate.
//!
//! Ranges: `RTL00xx` RTL sources, `RTL01xx` the exchange, `RTL02xx` lowering, `RTL03xx`
//! constructs, `RTL04xx` slang diagnostics.

use sc_api::diag::{Code, CodeInfo};

/// The exchange is not valid JSON of the schema.
pub const EXCHANGE_INVALID: Code = Code::new("RTL0101");
/// The exchange format or version is not supported.
pub const EXCHANGE_VERSION: Code = Code::new("RTL0102");
/// The exchange is not in canonical form.
pub const EXCHANGE_NOT_CANONICAL: Code = Code::new("RTL0103");
/// An index of the exchange is out of range.
pub const INDEX_RANGE: Code = Code::new("RTL0104");
/// An index of the exchange does not point backwards.
pub const INDEX_FORWARD: Code = Code::new("RTL0105");
/// A width or constant rule of the exchange is violated.
pub const WIDTH_RULE: Code = Code::new("RTL0106");
/// The exchange is too large.
pub const EXCHANGE_TOO_LARGE: Code = Code::new("RTL0107");
/// A module of the exchange is not reachable from a top module.
pub const MODULE_UNREACHABLE: Code = Code::new("RTL0109");
/// An expression or statement has more than one parent.
pub const SHARED_NODE: Code = Code::new("RTL0111");
/// A type width is outside the allowed range.
pub const TYPE_WIDTH: Code = Code::new("RTL0112");
/// An instance has the wrong number of connections.
pub const INST_CONNS: Code = Code::new("RTL0113");
/// A struct field select does not fit its base.
pub const FIELD_SELECT: Code = Code::new("RTL0114");
/// A packed member select does not fit its base.
pub const MEMBER_SELECT: Code = Code::new("RTL0115");
/// A range or part select does not fit its type.
pub const RANGE_SELECT: Code = Code::new("RTL0116");
/// A concatenation or replication does not match its result width.
pub const CONCAT_WIDTH: Code = Code::new("RTL0117");
/// The arguments of a call do not match the subroutine.
pub const CALL_ARGS: Code = Code::new("RTL0118");
/// A span starts after its end.
pub const SPAN_ORDER: Code = Code::new("RTL0119");
/// An element select does not match its base.
pub const INDEX_SELECT: Code = Code::new("RTL0120");
/// A local variable has an initialiser in its declaration entry.
pub const LOCAL_INIT: Code = Code::new("RTL0121");
/// The slang worker failed.
pub const SLANG_FAILED: Code = Code::new("RTL0110");
/// A `sys` node names a function that the exchange does not carry.
pub const SYS_NAME: Code = Code::new("RTL0122");
/// A z value outside a tri-state driver.
pub const RTL0201: Code = Code::new("RTL0201");
/// An operand must be constant here.
pub const RTL0213: Code = Code::new("RTL0213");
/// An expression is not a packed value that the expression lowering accepts.
pub const RTL0223: Code = Code::new("RTL0223");
/// A constant exponent is too large to lower.
pub const RTL0224: Code = Code::new("RTL0224");
/// An unknown value reaches a two-state conversion.
pub const RTL0225: Code = Code::new("RTL0225");
/// A construct is ignored, folded per construct.
pub const RTL0301: Code = Code::new("RTL0301");
/// A construct is not supported, folded per construct.
pub const RTL0302: Code = Code::new("RTL0302");
/// A construct record disagrees with the construct table.
pub const RTL0303: Code = Code::new("RTL0303");
/// An error reported by slang.
pub const SLANG_ERROR: Code = Code::new("RTL0401");
/// A warning reported by slang.
pub const SLANG_WARNING: Code = Code::new("RTL0402");
/// A note reported by slang.
pub const SLANG_NOTE: Code = Code::new("RTL0403");

/// Every code of this crate, each with a summary and an explanation that ends with its
/// severity.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EXCHANGE_INVALID,
        summary: "exchange is not valid JSON of the schema",
        explanation: "The bytes of the slang exchange are not JSON, are cut short, or do not \
                      match the exchange schema: a missing required field, an unknown or \
                      duplicate field, or a field of the wrong type. The message gives the \
                      line and column and the reason. The worker and this program disagree \
                      on the format, or the file is damaged. Rebuild the worker from the \
                      pinned source. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_VERSION,
        summary: "exchange format or version not supported",
        explanation: "The `format` or `version` member of the slang exchange is not the one \
                      this program reads. The message names both values. Use a worker built \
                      for this program. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_NOT_CANONICAL,
        summary: "exchange is not canonical",
        explanation: "The slang exchange is valid JSON of the schema, but its bytes differ \
                      from the canonical form (no whitespace, members in schema order, \
                      integers without sign or padding, the string escapes of the format \
                      page), or it omits an optional member instead of writing `null`. The \
                      message gives the offset of the first byte that differs. Only \
                      canonical bytes are accepted, so equal designs give equal bytes. \
                      Severity: error.",
    },
    CodeInfo {
        code: INDEX_RANGE,
        summary: "exchange index out of range",
        explanation: "An index in the slang exchange (a type, module, variable, expression, \
                      statement, subroutine, construct record or file) points past the end \
                      of its table. The message names the table, the index and the table \
                      size. Severity: error.",
    },
    CodeInfo {
        code: INDEX_FORWARD,
        summary: "exchange index does not point backwards",
        explanation: "An operand or child index in the slang exchange is not below the index \
                      of the node that uses it, an instance names a module that is not \
                      earlier in the module list, or an array element or field type is not \
                      earlier in the type list. Tables are in dependency order, so this \
                      cannot be a valid design. The message names the table and both \
                      indices. Severity: error.",
    },
    CodeInfo {
        code: WIDTH_RULE,
        summary: "exchange width or constant rule violated",
        explanation: "The operand and result widths of an expression do not follow the rule \
                      of its operator (the format page lists them), or a constant is not \
                      lower-case hex without leading zeros, does not fit its width, or has \
                      overlapping x and z masks or value bits under them. The message names \
                      the module, the expression and the widths. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_TOO_LARGE,
        summary: "exchange too large",
        explanation: "The slang exchange is larger than the limit of 1 GiB (a proposed \
                      value). Reading holds the input, the parsed tables and one copy for \
                      the canonical check, about three times the input. The message gives \
                      the size and the limit. Severity: error.",
    },
    CodeInfo {
        code: MODULE_UNREACHABLE,
        summary: "exchange module not reachable from a top module",
        explanation: "A module in the slang exchange is neither a top module nor \
                      instantiated, directly or through other modules, by one. The worker \
                      sends only the elaborated hierarchy, so this is a worker bug. The \
                      message names the module. Severity: error.",
    },
    CodeInfo {
        code: SHARED_NODE,
        summary: "exchange node has more than one parent",
        explanation: "An expression or statement of the slang exchange is used by two \
                      parents (two operands, a statement and a procedure, and so on). Nodes \
                      form trees, so a shared node cannot be valid; it would also let a \
                      small file stand for an exponentially large tree. The message names \
                      the second use. Severity: error.",
    },
    CodeInfo {
        code: TYPE_WIDTH,
        summary: "exchange type width out of range",
        explanation: "A `bits` type of the slang exchange has width 0 or a width above the \
                      largest Word IR width. The message names the type and the width. \
                      Severity: error.",
    },
    CodeInfo {
        code: INST_CONNS,
        summary: "exchange instance has the wrong number of connections",
        explanation: "An instance in the slang exchange has a different number of \
                      connections than its callee has ports. The message gives both counts. \
                      Severity: error.",
    },
    CodeInfo {
        code: FIELD_SELECT,
        summary: "exchange field select does not fit its base",
        explanation: "A `field` expression of the slang exchange has a base that is not an \
                      unpacked struct, a field position past the last field, or a result \
                      type that is not the declared type of the field. The message names \
                      the expression. Severity: error.",
    },
    CodeInfo {
        code: MEMBER_SELECT,
        summary: "exchange member select does not fit its base",
        explanation: "A `member` expression of the slang exchange has a width of 0, bits \
                      past the width of its base, a bit offset plus width that overflows, or \
                      a width that differs from its result type. The message gives the \
                      numbers. Severity: error.",
    },
    CodeInfo {
        code: RANGE_SELECT,
        summary: "exchange range or part select does not fit its type",
        explanation: "A `range` or `part` expression of the slang exchange has a base or \
                      result that is not packed, a part width of 0, or a selected width \
                      times element width that differs from its result type. The message \
                      gives the bounds. Severity: error.",
    },
    CodeInfo {
        code: CONCAT_WIDTH,
        summary: "exchange concatenation or replication has the wrong width",
        explanation: "The items of a `concat`, or the count and operand of a `repl`, in the \
                      slang exchange are not packed or do not add up to the width of the \
                      result type. The message names the expression. Severity: error.",
    },
    CodeInfo {
        code: CALL_ARGS,
        summary: "exchange call or system function has wrong arguments",
        explanation: "A `call` expression of the slang exchange has a different number of \
                      arguments than the subroutine has, or an argument whose packed width \
                      differs from the formal; or a `sys` expression does not have exactly \
                      one argument. The message names the subroutine or function and the \
                      argument. Severity: error.",
    },
    CodeInfo {
        code: SYS_NAME,
        summary: "exchange names an unknown system function",
        explanation: "A `sys` expression of the slang exchange names a function other than \
                      `$signed`, `$unsigned`, `$countones`, `$onehot` and `$onehot0`. Every \
                      other system function is a construct record. The worker and this \
                      program disagree on the format. Severity: error.",
    },
    CodeInfo {
        code: SPAN_ORDER,
        summary: "exchange span starts after its end",
        explanation: "A span in the slang exchange has a start offset above its end \
                      offset. The message gives both offsets. Severity: error.",
    },
    CodeInfo {
        code: INDEX_SELECT,
        summary: "exchange element select does not match its base",
        explanation: "An `index` expression of the slang exchange has a base that is neither \
                      a packed vector nor an unpacked array, a packed select whose result \
                      width differs from its element width, or an array select whose result \
                      type is not the element type of the array. The message names the \
                      types. Severity: error.",
    },
    CodeInfo {
        code: LOCAL_INIT,
        summary: "exchange local variable has an initialiser in its entry",
        explanation: "A variable of kind `local` in the slang exchange has a non-null \
                      `init`. The initial value of a local variable is written in its \
                      `local` statement, and `init` stays null, so each initialiser has one \
                      encoding. The message names the variable. Severity: error.",
    },
    CodeInfo {
        code: SLANG_FAILED,
        summary: "slang worker failed",
        explanation: "The slang worker ended with a non-zero exit code, or with exit code 0 \
                      and no exchange file. The message gives the exit code and the end of \
                      the standard error text. Severity: error.",
    },
    CodeInfo {
        code: RTL0201,
        summary: "z value outside a tri-state driver",
        explanation: "A constant has z bits, and it is not the z arm of a conditional that drives a tri-state output. The Word IR has no high-impedance value except in `word.tristate`, so a z bit anywhere else cannot be lowered. The message names the mask of the z bits. Write the tri-state driver as `assign y = en ? data : 'z;`, or remove the z bits. Severity: error.",
    },
    CodeInfo {
        code: RTL0213,
        summary: "operand must be constant here",
        explanation: "An operator needs a constant operand where the RTL gives a computed one: the right side of `==?` and `!=?`, and the exponent of `**` unless the base is the constant 2 and the exponent is unsigned. The message names the operator and what is missing. Rewrite the expression so that the operand is a constant, or shift by the exponent. Severity: error.",
    },
    CodeInfo {
        code: RTL0223,
        summary: "expression is not a packed value",
        explanation: "The expression lowering got a form that is not a packed value: an assignment pattern, a struct field or an unpacked array element. It also gets, in an expression position, an assignment or a subroutine call, which the expression lowering does not lower. The message names the form. Severity: error.",
    },
    CodeInfo {
        code: RTL0224,
        summary: "constant exponent too large",
        explanation: "The exponent of `**` is a constant that needs more than 64 bits, so the repeated multiplication that lowers it would not end. The message gives the width of the exponent. Use a smaller exponent. Severity: error.",
    },
    CodeInfo {
        code: RTL0225,
        summary: "unknown value reaches a 2-state conversion",
        explanation: "A value that can be x, such as a division by zero or an index out of range of a four-state type, is converted to a two-state type. IEEE 1800-2023 6.11.2 turns x into 0 there, but the Word IR has no x: the value stays a don't-care, which optimisation may pick freely. The note is folded: one per run, with the number of conversions and the first location. Make the value defined before the conversion if 0 is meant. Severity: note.",
    },
    CodeInfo {
        code: RTL0301,
        summary: "construct ignored",
        explanation: "The RTL uses a construct that has no effect on the synthesised logic, such as an `initial` block, a delay or a display task. The construct is skipped. There is one note per construct and context, with the number of uses and the first location. Severity: note.",
    },
    CodeInfo {
        code: RTL0302,
        summary: "construct not supported",
        explanation: "The RTL uses a construct that the frontend does not lower, for example a simulation-only construct, 4-state case equality or a class. The coverage page `systemverilog.md` lists every construct with its class and the reason. A construct in a position where its value is needed is reported with this code even if its row is ignored, because a value cannot be dropped. There is one error per construct and context, with the number of uses and the first location. Rewrite the RTL without the construct. Severity: error.",
    },
    CodeInfo {
        code: RTL0303,
        summary: "construct record disagrees with the table",
        explanation: "A construct record names a construct that the construct table does not have, or one that the table marks as supported. The worker and the table disagree, so this is a bug in the tool and not in the RTL. Severity: error.",
    },
    CodeInfo {
        code: SLANG_ERROR,
        summary: "slang error",
        explanation: "slang reported an error while it parsed or elaborated the sources. The \
                      location is the span in the source file and the payload names the \
                      slang diagnostic. Fix the source. Severity: error.",
    },
    CodeInfo {
        code: SLANG_WARNING,
        summary: "slang warning",
        explanation: "slang reported a warning while it parsed or elaborated the sources. The \
                      location is the span in the source file and the payload names the \
                      slang diagnostic. Severity: warning.",
    },
    CodeInfo {
        code: SLANG_NOTE,
        summary: "slang note",
        explanation: "slang reported a note while it parsed or elaborated the sources. The \
                      location is the span in the source file and the payload names the \
                      slang diagnostic. Severity: note.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_use_the_rtl_prefix_and_end_with_severity() {
        // An empty table would pass the loop below without checking anything.
        assert!(!CODES.is_empty());
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid() && s.starts_with("RTL"), "{s}");
            assert!(seen.insert(s), "duplicate {s}");
            assert!(!c.summary.is_empty(), "{s}");
            assert!(
                ["error", "warning", "note"]
                    .iter()
                    .any(|v| c.explanation.ends_with(&format!("Severity: {v}."))),
                "{s}"
            );
        }
    }

    #[test]
    fn exchange_codes_are_registered_with_their_severity() {
        let want = [
            (EXCHANGE_INVALID, "error"),
            (EXCHANGE_VERSION, "error"),
            (EXCHANGE_NOT_CANONICAL, "error"),
            (INDEX_RANGE, "error"),
            (INDEX_FORWARD, "error"),
            (WIDTH_RULE, "error"),
            (EXCHANGE_TOO_LARGE, "error"),
            (MODULE_UNREACHABLE, "error"),
            (SHARED_NODE, "error"),
            (TYPE_WIDTH, "error"),
            (INST_CONNS, "error"),
            (FIELD_SELECT, "error"),
            (MEMBER_SELECT, "error"),
            (RANGE_SELECT, "error"),
            (CONCAT_WIDTH, "error"),
            (CALL_ARGS, "error"),
            (SPAN_ORDER, "error"),
            (INDEX_SELECT, "error"),
            (LOCAL_INIT, "error"),
            (SLANG_FAILED, "error"),
            (SYS_NAME, "error"),
            (RTL0201, "error"),
            (RTL0213, "error"),
            (RTL0223, "error"),
            (RTL0224, "error"),
            (RTL0225, "note"),
            (SLANG_ERROR, "error"),
            (SLANG_WARNING, "warning"),
            (SLANG_NOTE, "note"),
        ];
        for (code, sev) in want {
            let info = CODES
                .iter()
                .find(|c| c.code == code)
                .unwrap_or_else(|| panic!("{} is not registered", code.as_str()));
            assert!(
                info.explanation.ends_with(&format!("Severity: {sev}.")),
                "{}",
                code.as_str()
            );
        }
    }
}
