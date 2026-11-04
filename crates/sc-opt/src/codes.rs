//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// The buffer list has no usable buffer.
pub const NO_BUFFER: Code = Code::error("OPT0001");
/// An `opt.buffers` entry is not a library cell.
pub const NOT_A_CELL: Code = Code::error("OPT0002");
/// The design is not uniquified.
pub const NOT_UNIQUIFIED: Code = Code::error("OPT0003");
/// The self-check of an edit failed.
pub const SELF_CHECK: Code = Code::error("OPT0004");
/// An `opt.buffers` entry is not a buffer by function.
pub const NOT_A_BUFFER: Code = Code::error("OPT0020");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: NO_BUFFER,
        summary: "no usable buffer",
        explanation: "The list of buffers that `opt.buffer` may insert is empty after the \
                      filters. With `opt.buffers` empty the list is every buffer of the \
                      library set (found by function); a cell is left out when its Liberty \
                      `dont_use` flag is set, a pattern of `synth.dont_use` matches it, or it \
                      has a special purpose, is sequential or has no area. With `opt.buffers` set, the list is its entries \
                      after the same filters. The message names the list and the filter that \
                      removed each entry. Give a library with a buffer, or change \
                      `opt.buffers` or `synth.dont_use`. Severity: error.",
    },
    CodeInfo {
        code: NOT_A_CELL,
        summary: "buffer entry is not a library cell",
        explanation: "An entry of `opt.buffers` names no cell of the loaded library set. The \
                      message names the entry and its position. Cell names are matched \
                      exactly. Severity: error.",
    },
    CodeInfo {
        code: NOT_UNIQUIFIED,
        summary: "design is not uniquified",
        explanation: "A module has more than one instance, so its nets have no single place \
                      in the hierarchy and a buffer tree cannot be built per module segment \
                      without changing the other instances. The message names the module and \
                      two of its instances. Run `design.uniquify` for the modules the \
                      buffered nets pass through. Severity: error.",
    },
    CodeInfo {
        code: SELF_CHECK,
        summary: "buffer or resize edit failed its self-check",
        explanation: "The edit that `opt.buffer` made does not pass the independent check of \
                      the edit: an operation of a kind the edit may not use (`connect_port`, a \
                      deletion, a constant, a bulk transaction), a new instance that is not a \
                      buffer or is in another module than its nets, a pin or a net that is no \
                      longer driven by the driver it had (through new buffers only, one \
                      driver per net), a buffer that drives nothing, or a resize to a cell \
                      with another pin map, function or sequential behaviour. The message \
                      names the check, the net or pin and the reason, and the transaction is \
                      dropped, so the design is unchanged. This is a bug in the tool, not in \
                      the input; report the message. Severity: error.",
    },
    CodeInfo {
        code: NOT_A_BUFFER,
        summary: "buffer entry is not a buffer",
        explanation: "An entry of `opt.buffers` is a library cell, but not a buffer by \
                      function: it must have one input and one output that copies it. The \
                      message names the entry. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_end_with_severity() {
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid(), "{name}");
            assert!(name.starts_with("OPT"), "{name}");
            assert!(c.explanation.ends_with("Severity: error."), "{name}");
        }
        assert_eq!(CODES.len(), 5);
    }
}
