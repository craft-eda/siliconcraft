//! The diagnostic codes of the UPF reader (`UPF0001` and up).

use sc_api::diag::{Code, CodeInfo};

/// The command is not a UPF 1801-2018 command.
pub const UPF0001: Code = Code::error("UPF0001");
/// The command is of an earlier UPF version that 1801-2018 does not define.
pub const UPF0002: Code = Code::error("UPF0002");
/// `upf_version` names a version other than 3.1.
pub const UPF0003: Code = Code::note("UPF0003");
/// The file caught an error of a UPF command and went on.
pub const UPF0004: Code = Code::error("UPF0004");
/// A Tcl error that no UPF command raised ended the file.
pub const UPF0005: Code = Code::error("UPF0005");
/// A Tcl command that the sandbox does not have.
pub const UPF0006: Code = Code::error("UPF0006");
/// A limit of the sandbox.
pub const UPF0007: Code = Code::error("UPF0007");
/// A procedure took the name of a UPF command.
pub const UPF0008: Code = Code::error("UPF0008");
/// The command or option is not read yet.
pub const UPF0009: Code = Code::error("UPF0009");
/// A command with the wrong arguments.
pub const UPF0010: Code = Code::error("UPF0010");
/// An option that the command does not have.
pub const UPF0011: Code = Code::error("UPF0011");
/// An option given twice.
pub const UPF0012: Code = Code::error("UPF0012");
/// `load_upf` names a file outside the allowed folders.
pub const UPF0013: Code = Code::error("UPF0013");
/// `load_upf` names a file that is not there.
pub const UPF0014: Code = Code::error("UPF0014");
/// A UPF file cannot be read.
pub const UPF0015: Code = Code::error("UPF0015");
/// `load_upf` nests too deep.
pub const UPF0016: Code = Code::error("UPF0016");
/// `set_scope ..` at the design top instance.
pub const UPF0017: Code = Code::error("UPF0017");
/// A scope that is not in the design.
pub const UPF0018: Code = Code::error("UPF0018");
/// A scope that is a leaf cell instance.
pub const UPF0019: Code = Code::error("UPF0019");
/// A name that is not a hierarchical name.
pub const UPF0020: Code = Code::error("UPF0020");
/// `load_upf -scope` twice for one instance.
pub const UPF0021: Code = Code::error("UPF0021");
/// The `-parameters` of `load_upf` are not valid.
pub const UPF0022: Code = Code::error("UPF0022");
/// `set_design_top` names another module than the design top module.
pub const UPF0023: Code = Code::warning("UPF0023");

// UPF0024 is retired (it was a note for `load_upf -hide_globals`, now `UPF0073`); the number is not reused.
/// More diagnostics than the reader keeps.
pub const UPF0025: Code = Code::error("UPF0025");

/// The thread of the interpreter could not start.
pub const UPF0026: Code = Code::error("UPF0026");
/// `load_upf -hide_globals`.
pub const UPF0073: Code = Code::error("UPF0073");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: UPF0001,
        summary: "unknown command, not a UPF 1801-2018 command",
        explanation: "The file runs a command that is no command of IEEE Std 1801-2018, no Tcl command of the sandbox and no procedure of the file. A command of another tool is erroneous by 5.1 and cannot be told from a misspelt one, so both end here. The message names the command and the line of the top-level command that ran it. Write the file to the standard. Severity: error.",
    },
    CodeInfo {
        code: UPF0002,
        summary: "command of an earlier UPF version",
        explanation: "The command was part of UPF 1.0, 2.0 or 2.1 and IEEE Std 1801-2018 does not define it (`set_isolation_control`, `set_retention_control`, `map_isolation_cell`, `map_level_shifter_cell`). The message names the command. Use the current commands of the standard (`set_isolation`, `set_retention`, `use_interface_cell`). Severity: error.",
    },
    CodeInfo {
        code: UPF0003,
        summary: "upf_version names a version other than 3.1",
        explanation: "`upf_version` documents the version the following commands were written for, and 6.58 defines only `3.1`. The reader reads the commands as 1801-2018 commands and notes the other version. The message gives the version and the line. Severity: note.",
    },
    CodeInfo {
        code: UPF0004,
        summary: "the file caught an error of a UPF command",
        explanation: "A command of the file raised an error (the diagnostic before this one) and the file caught it with `catch` or `try` and went on. 5.11 allows that, but the reader does not drop the intent of a command that failed, so the read fails. Remove the catch or fix the command. Severity: error.",
    },
    CodeInfo {
        code: UPF0005,
        summary: "Tcl error in a UPF file",
        explanation: "The file raised a Tcl error that no UPF command of this reader raised: a syntax error of Tcl, `error` or `throw` in the file, a wrong call of a Tcl command, a missing variable. The message gives the text of the interpreter and the line of the top-level command. Severity: error.",
    },
    CodeInfo {
        code: UPF0006,
        summary: "Tcl command not available",
        explanation: "The file runs a Tcl command that the sandbox refuses: a host service (files, processes, the clock, the event loop, packages, output) or a command the interpreter does not have. UPF files read other files only with `load_upf`. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: UPF0007,
        summary: "limit of the sandbox reached",
        explanation: "The file nests commands deeper than the limit of the sandbox, or makes a value that is too large. The message gives the limit. Break the recursion or the value. Severity: error.",
    },
    CodeInfo {
        code: UPF0008,
        summary: "procedure with the name of a UPF command",
        explanation: "The file defines or renames a procedure with the name of a command of the reader, which would replace the command. The message names it. Use another name. Severity: error.",
    },
    CodeInfo {
        code: UPF0009,
        summary: "UPF command or option not read yet",
        explanation: "The command, or the option of the command, is in IEEE Std 1801-2018 and the reader does not read it yet, so it cannot keep its intent. The message names it. The construct table lists which. Severity: error.",
    },
    CodeInfo {
        code: UPF0010,
        summary: "UPF command with the wrong arguments",
        explanation: "The command has too few or too many arguments, an option has no value, or a required argument is missing. The message gives the usage of the command and the line. Severity: error.",
    },
    CodeInfo {
        code: UPF0011,
        summary: "option the UPF command does not have",
        explanation: "The word looks like an option and the command has no such option in IEEE Std 1801-2018. The message names the option and the command. Check the spelling and the version of the file. Severity: error.",
    },
    CodeInfo {
        code: UPF0012,
        summary: "UPF option given twice",
        explanation: "The command takes the option once and the file gives it twice. The message names the option and the command. Severity: error.",
    },
    CodeInfo {
        code: UPF0013,
        summary: "load_upf file outside the allowed folders",
        explanation: "The path of `load_upf` leads outside the folders the caller allows for UPF files. The reader reads nothing from it. The message gives the path. Keep the loaded files below the folder of the loading file or an allowed folder. Severity: error.",
    },
    CodeInfo {
        code: UPF0014,
        summary: "load_upf file not found",
        explanation: "The file that `load_upf` or the call names is not there. The path is relative to the loading file. The message gives the path. Severity: error.",
    },
    CodeInfo {
        code: UPF0015,
        summary: "UPF file cannot be read",
        explanation: "The file exists but cannot be read, is not UTF-8, or is longer than the reader can address. The message gives the path and the cause. Severity: error.",
    },
    CodeInfo {
        code: UPF0016,
        summary: "load_upf nests too deep",
        explanation: "Files load files deeper than the limit of the reader (32 levels), often a file that loads itself. The message gives the file. Severity: error.",
    },
    CodeInfo {
        code: UPF0017,
        summary: "set_scope .. at the design top instance",
        explanation: "6.52: `set_scope ..` is an error when the current scope is the design top instance, which has no parent in this file. Severity: error.",
    },
    CodeInfo {
        code: UPF0018,
        summary: "scope not in the design",
        explanation: "The instance that `set_scope` or `load_upf -scope` names is not in the design below the current scope or the design top instance. The message gives the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0019,
        summary: "scope is a leaf cell instance",
        explanation: "6.52: the instance, or a prefix of the name, is a leaf cell instance, which is no scope. The message gives the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0020,
        summary: "name is not a hierarchical name",
        explanation: "The name has an empty part (`a//b`, a trailing `/`), or a `/` inside a part (an escaped divider), which a hierarchical name of the design cannot hold. The message gives the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0021,
        summary: "load_upf -scope twice for one instance",
        explanation: "6.33: it is an error to load a UPF file with `-scope` more than once for one instance. The message gives the instance. Severity: error.",
    },
    CodeInfo {
        code: UPF0022,
        summary: "load_upf parameters not valid",
        explanation: "The `-parameters` list of `load_upf` is not a list of `{name value}` items: an item has no name or more than two words, a name is not a variable name, or an item has no value (the command has no other way to give one). The message names the item. Severity: error.",
    },
    CodeInfo {
        code: UPF0023,
        summary: "set_design_top names another module",
        explanation: "6.42 does not make it an error when the instance is not of the module that `set_design_top` names, and allows a warning. The message gives both module names. The file is read as written. Severity: warning.",
    },
    CodeInfo {
        code: UPF0025,
        summary: "more diagnostics than the reader keeps",
        explanation: "The file raised more than 1000 diagnostics (errors and notes), often from a loop. The reader keeps the first 1000 (each error with the note that the file caught it) and counts the rest. The message gives the count. Severity: error.",
    },
    CodeInfo {
        code: UPF0026,
        summary: "interpreter thread could not start",
        explanation: "The reader runs the interpreter on a thread with a stack of its own, and the operating system refused to start it. The message gives the cause. Severity: error.",
    },
    CodeInfo {
        code: UPF0073,
        summary: "load_upf -hide_globals not supported",
        explanation: "6.33: `-hide_globals` makes the global variables and procedures invisible in the loaded file. The interpreter has no namespaces and cannot hide the procedures of the caller, so the option is an error and the file is not run; without the option the loaded file sees the variables and procedures of the caller. The message gives the line. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_valid_unique_and_state_their_severity() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid(), "{s}");
            assert!(s.starts_with("UPF"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            let sev = match c.severity() {
                sc_api::diag::Severity::Error => "error",
                sc_api::diag::Severity::Warning => "warning",
                sc_api::diag::Severity::Note => "note",
            };
            assert!(c.explanation.ends_with(&format!("Severity: {sev}.")), "{s}");
            assert_eq!(c.explanation.matches("Severity: ").count(), 1, "{s}");
        }
        assert_eq!(CODES.len(), 26);
    }
}
