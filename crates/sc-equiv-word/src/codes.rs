//! The diagnostic codes of this crate (`EQV0200` to `EQV0299`).

use sc_api::diag::{Code, CodeInfo};

/// The header is missing or its version is not 1.
pub const EQV0201: Code = Code::error("EQV0201");
/// The text does not follow the grammar of the page.
pub const EQV0202: Code = Code::error("EQV0202");
/// An op or predicate is not in the construct table.
pub const EQV0203: Code = Code::error("EQV0203");
/// A value is used but not defined in its module.
pub const EQV0204: Code = Code::error("EQV0204");
/// A value is defined twice in a module.
pub const EQV0205: Code = Code::error("EQV0205");
/// An operand type or a width breaks the rule of its op.
pub const EQV0206: Code = Code::error("EQV0206");
/// The input is above a size cap.
pub const EQV0207: Code = Code::error("EQV0207");
/// An `inst` names a module that the text does not define.
pub const EQV0208: Code = Code::error("EQV0208");
/// A region tag names a region that no `dp_region` line declares.
pub const EQV0209: Code = Code::error("EQV0209");
/// A declared region has no op that uses it.
pub const EQV0210: Code = Code::error("EQV0210");
/// The reader stopped after the maximum number of diagnostics.
pub const EQV0211: Code = Code::error("EQV0211");
/// A port name is used twice in a module.
pub const EQV0212: Code = Code::error("EQV0212");
/// A `dp_region` number is declared twice.
pub const EQV0213: Code = Code::error("EQV0213");
/// A `replicate` count is 0.
pub const EQV0215: Code = Code::error("EQV0215");
/// A constant does not fit its type.
pub const EQV0216: Code = Code::error("EQV0216");
/// An op has a wrong number of operands.
pub const EQV0217: Code = Code::error("EQV0217");
/// A module name is defined twice.
pub const EQV0218: Code = Code::error("EQV0218");
/// A module instantiates itself, directly or through other modules.
pub const EQV0219: Code = Code::error("EQV0219");
/// A `slice` reaches outside its operand.
pub const EQV0220: Code = Code::error("EQV0220");
/// A library module holds a line that is not a port.
pub const EQV0221: Code = Code::error("EQV0221");
/// An `inst` has a different number of arguments than its callee has inputs.
pub const EQV0222: Code = Code::error("EQV0222");
/// The ops of one region are in more than one module.
pub const EQV0223: Code = Code::error("EQV0223");
/// The reset value of an asynchronous reset is not the result of a `const`.
pub const EQV0224: Code = Code::error("EQV0224");
/// An `output` has the form of the other kind of block.
pub const EQV0225: Code = Code::error("EQV0225");
/// A library output lists a value that is not an input, or lists inputs out of order or twice.
pub const EQV0226: Code = Code::error("EQV0226");
/// An `inst` has a different number of results than its callee has outputs.
pub const EQV0227: Code = Code::error("EQV0227");

pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQV0201,
        summary: "Word IR text: bad header or version",
        explanation: "The text does not start with the header line `sc.word 1`, or it names a \
                      version other than 1. The reader knows version 1 only. Write the header as \
                      the format page shows it. Severity: error.",
    },
    CodeInfo {
        code: EQV0202,
        summary: "Word IR text: syntax error",
        explanation: "The text breaks the lexical rules or the grammar of the format page: a \
                      token has the wrong form, a space or a line end is missing or extra, a \
                      line has a wrong number of results or types, or a block is not closed. The \
                      message names what was expected, and the span marks the place. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0203,
        summary: "Word IR text: op not in the construct table",
        explanation: "A line starts an op, or an `icmp` names a predicate, that the construct \
                      table of the format page does not list. The reader does not guess a \
                      meaning. Severity: error.",
    },
    CodeInfo {
        code: EQV0204,
        summary: "Word IR text: value used but not defined",
        explanation: "An operand names a value that no line of the same module defines. A use \
                      may come before the definition, but the definition must be in the module. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0205,
        summary: "Word IR text: value defined twice",
        explanation: "Two result positions of one module have the same value name. A value name \
                      is defined once per module. Severity: error.",
    },
    CodeInfo {
        code: EQV0206,
        summary: "Word IR text: operand type or width breaks the rule of the op",
        explanation: "The width of a type is outside 1 to 16777216, or the widths of the \
                      operands and the result do not obey the width table of the op on the \
                      format page. The message names the op, the rule and the widths found. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0207,
        summary: "Word IR text: input above a size cap",
        explanation: "The text is longer than 2^26 bytes, or its constants together hold more \
                      than 2^22 words of 32 bits (a constant has the words of its type). The \
                      reader stops; no allocation depends on a count in the text. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0208,
        summary: "Word IR text: callee not defined",
        explanation: "An `inst` names a module or library cell that no `module` or `library` \
                      block of the text defines. Severity: error.",
    },
    CodeInfo {
        code: EQV0209,
        summary: "Word IR text: region not declared",
        explanation: "A line carries a region tag `#k` and no `dp_region` line declares region \
                      `k`. Severity: error.",
    },
    CodeInfo {
        code: EQV0210,
        summary: "Word IR text: region not used",
        explanation: "A `dp_region` line declares a region that no line uses as its tag. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0211,
        summary: "Word IR text: too many diagnostics",
        explanation: "The reader found more errors than it reports and stopped. The first 1000 errors are listed, and this one is the last diagnostic. Severity: error.",
    },
    CodeInfo {
        code: EQV0212,
        summary: "Word IR text: port name used twice",
        explanation: "Two `input` or `output` lines of one block have the same port name. Port names are unique among the inputs and outputs of a module. Severity: error.",
    },
    CodeInfo {
        code: EQV0213,
        summary: "Word IR text: region number declared twice",
        explanation: "Two `dp_region` lines have the same region number. Severity: error.",
    },
    CodeInfo {
        code: EQV0215,
        summary: "Word IR text: replicate count is 0",
        explanation: "A `replicate` has a count of 0. The count is at least 1. Severity: error.",
    },
    CodeInfo {
        code: EQV0216,
        summary: "Word IR text: constant does not fit its type",
        explanation: "The value of a `const` needs more bits than the width of its type. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0217,
        summary: "Word IR text: wrong operand count",
        explanation: "An op has fewer or more operands than the operand count rule of the \
                      format page allows. The message names the op and the counts. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0218,
        summary: "Word IR text: module name defined twice",
        explanation: "Two `module` or `library` blocks of the text have the same name. Module names are unique in the text. Severity: error.",
    },
    CodeInfo {
        code: EQV0219,
        summary: "Word IR text: recursive instance",
        explanation: "A module instantiates itself, directly or through other modules. The \
                      hierarchy of the text must have no recursion. Severity: error.",
    },
    CodeInfo {
        code: EQV0220,
        summary: "Word IR text: slice outside its operand",
        explanation: "A `slice` reaches bits above the width of its operand: the offset plus the result width is larger than the operand width. Severity: error.",
    },
    CodeInfo {
        code: EQV0221,
        summary: "Word IR text: library holds more than ports",
        explanation: "A `library` block holds a line that is not an `input` or an `output`. A library module holds ports only. Severity: error.",
    },
    CodeInfo {
        code: EQV0222,
        summary: "Word IR text: wrong argument count of an instance",
        explanation: "An `inst` has a different number of arguments than the callee has inputs. Severity: error.",
    },
    CodeInfo {
        code: EQV0223,
        summary: "Word IR text: region in more than one module",
        explanation: "The lines tagged with one region are not all in the same module. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0224,
        summary: "Word IR text: asynchronous reset value is not a constant",
        explanation: "The reset value of a `reg` with `rst async` is not the result of a `const`. Severity: error.",
    },
    CodeInfo {
        code: EQV0225,
        summary: "Word IR text: output of the wrong form",
        explanation: "A `module` holds an `output` with the library form (a result and listed inputs), or a `library` holds an `output` with the module form (a driver and no result). Severity: error.",
    },
    CodeInfo {
        code: EQV0226,
        summary: "Word IR text: bad inputs of a library output",
        explanation: "A library `output` lists a value that is not an input of its block, or lists the inputs out of input order or more than once. Severity: error.",
    },
    CodeInfo {
        code: EQV0227,
        summary: "Word IR text: wrong result count of an instance",
        explanation: "An `inst` names a different number of results than the callee has outputs. Severity: error.",
    },
];
