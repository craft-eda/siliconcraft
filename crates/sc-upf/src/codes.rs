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
/// A power domain whose commands never gave `-elements`.
pub const UPF0074: Code = Code::error("UPF0074");
/// A name that has to be a simple name is not.
pub const UPF0027: Code = Code::error("UPF0027");
/// A supply port, net or set is made twice.
pub const UPF0028: Code = Code::error("UPF0028");
/// `-update` on the first command for an object.
pub const UPF0029: Code = Code::error("UPF0029");
/// A later command for an object lacks `-update`.
pub const UPF0030: Code = Code::error("UPF0030");
/// A refinement conflicts with an earlier value.
pub const UPF0031: Code = Code::error("UPF0031");
/// A named supply object is not there.
pub const UPF0032: Code = Code::error("UPF0032");
/// A value is not valid for its option.
pub const UPF0033: Code = Code::error("UPF0033");
/// Options that exclude each other are given together.
pub const UPF0034: Code = Code::error("UPF0034");
/// A required option or argument is missing.
pub const UPF0035: Code = Code::error("UPF0035");
/// A supply state name has two values.
pub const UPF0036: Code = Code::error("UPF0036");
/// A supply has two variation ranges.
pub const UPF0037: Code = Code::error("UPF0037");
/// A legacy command is read in its current form.
pub const UPF0038: Code = Code::note("UPF0038");
/// A handle of a strategy or a switch has several sets.
pub const UPF0039: Code = Code::error("UPF0039");
/// `-interchangeable` has no effect.
pub const UPF0040: Code = Code::note("UPF0040");
/// The primary supply set of a domain has a power or ground association already.
pub const UPF0041: Code = Code::error("UPF0041");
/// A net made with `-domain` is a function of a supply set.
pub const UPF0042: Code = Code::error("UPF0042");
/// `-reuse` does not follow 6.24.
pub const UPF0043: Code = Code::error("UPF0043");

/// A name does not resolve: no such instance, domain, port or net.
pub const UPF0044: Code = Code::error("UPF0044");
/// `-model`, `-models` or `-lib` selects elements, which the reader does not support.
pub const UPF0045: Code = Code::error("UPF0045");
/// An instance is named by two domains at the same precedence.
pub const UPF0046: Code = Code::error("UPF0046");
/// An element is in the extent of an atomic domain.
pub const UPF0047: Code = Code::error("UPF0047");
// UPF0048 is retired (a warning for a power domain without `-elements`, now the error `UPF0074`); the number is not reused.
/// `-available_supplies` or `-boundary_supplies` in an update without the base command.
pub const UPF0049: Code = Code::error("UPF0049");
/// The scope of `find_objects` is not `.` or below the current scope.
pub const UPF0050: Code = Code::error("UPF0050");
/// A search pattern of `find_objects` is not valid.
pub const UPF0051: Code = Code::error("UPF0051");
/// A `find_objects` option has no effect with this `-object_type`.
pub const UPF0052: Code = Code::note("UPF0052");
/// `find_objects` does not search the pins of leaf cells.
pub const UPF0053: Code = Code::note("UPF0053");
/// A logic port is made again with another direction.
pub const UPF0054: Code = Code::error("UPF0054");
/// A port is connected to two logic nets.
pub const UPF0055: Code = Code::error("UPF0055");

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
    },    CodeInfo {
        code: UPF0074,
        summary: "power domain without elements",
        explanation: "6.20: `-elements` shall be used at least once in the specification of a power domain, in the first command or in an update; the empty list `{}` counts. No command for the domain gave it. The message names the domain. Severity: error.",
    },
    CodeInfo {
        code: UPF0027,
        summary: "name is not a simple name",
        explanation: "The command creates an object in the current scope (6.16, 6.18, 6.19, 6.20, 6.24, 6.25, 6.26) or names a state, and the name has a `/` or a `.`. A simple name has neither. The message gives the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0028,
        summary: "supply object already made",
        explanation: "A supply port, net or set with this name is already made in the scope (one name space, 6.26). The message gives the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0029,
        summary: "-update on the first command for an object",
        explanation: "5.10: it is an error to give `-update` on the first command of its kind for an object, also on a supply set that no earlier command made (6.26) and a domain that no earlier command made (6.16, 6.20). The message names the command and the object. Severity: error.",
    },
    CodeInfo {
        code: UPF0030,
        summary: "later command for an object without -update",
        explanation: "5.10: it is an error to leave out `-update` on a later command of the same kind for the same object, also on a domain (6.16, 6.20) and on a supply set handle, which its domain, switch or strategy defines (6.26). The message names the command and the object. Severity: error.",
    },
    CodeInfo {
        code: UPF0031,
        summary: "value conflicts with an earlier command",
        explanation: "5.10: a later command gives a value that conflicts with the value an earlier command gave for the same argument: a supply set function on another net, or a `-resolve` that differs from the one of the command that made the net (6.24). The message gives both values. Severity: error.",
    },
    CodeInfo {
        code: UPF0032,
        summary: "named supply object does not exist",
        explanation: "The command names a supply port, net or set that no earlier command made and the design does not have, or an instance that is not in the design. 6.4, 6.8, 6.14, 6.24 and 6.26 make this an error. A name with a handle of a domain, switch or strategy is checked when those are read. The message gives the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0033,
        summary: "option value not valid",
        explanation: "The value of an option or an argument is not one of the values its clause gives, or it is not a list of the shape the clause gives. The message names the command, the option and the value. Severity: error.",
    },
    CodeInfo {
        code: UPF0034,
        summary: "options exclude each other",
        explanation: "The command has two options that the standard makes exclusive: `-ports` and `-cells`, `-domain`, `-elements` or `-pg_type` (6.14), `-nets` and `-sets` (6.40, 6.44), `-elements` and `-subdomains` (6.20), `-regexp` and `-exact`, `-non_leaf` and `-leaf_only`, `-traverse_macros` with `-leaf_only`, `-non_leaf` or `-transitive FALSE` (6.31). The message names them. Severity: error.",
    },
    CodeInfo {
        code: UPF0035,
        summary: "required option missing",
        explanation: "The standard requires an option, or a combination of options, that the command does not have (6.10, 6.14, 6.24, 6.31, 6.40, 6.43, 6.44, 6.54). The message names what is needed. Severity: error.",
    },
    CodeInfo {
        code: UPF0036,
        summary: "supply state has two values",
        explanation: "A state name of a supply object is defined twice with different values, in one command or in two. The message names the state and the object. Severity: error.",
    },
    CodeInfo {
        code: UPF0037,
        summary: "supply has two variation ranges",
        explanation: "6.54: a supply has a variation range already and the command gives another. Equal ranges are accepted. The message gives both ranges. Severity: error.",
    },
    CodeInfo {
        code: UPF0038,
        summary: "legacy command read in its current form",
        explanation: "The command is a legacy or deprecated command of Annex D. The reader reads it as the current commands that Annex D names (D.3) and keeps those. The message names the command and its replacement. Write the replacement. Severity: note.",
    },
    CodeInfo {
        code: UPF0039,
        summary: "handle of a strategy or switch with several sets",
        explanation: "6.10: `associate_supply_set -handle` names a supply set handle of a strategy or a power switch, which takes one supply set, and the command lists more than one. The message gives the handle. Severity: error.",
    },
    CodeInfo {
        code: UPF0040,
        summary: "-interchangeable has no effect",
        explanation: "6.44: electrically equivalent supplies are always interchangeable, so `-interchangeable` means something only with `-function_only`. The option is kept as written. Severity: note.",
    },
    CodeInfo {
        code: UPF0041,
        summary: "primary supply set already has its nets",
        explanation: "6.43: `set_domain_supply_net` for a domain whose primary supply set has a power or ground association from an earlier `set_domain_supply_net`. The message names the domain. The same holds when `-supply {primary set}` or `associate_supply_set -handle domain.primary` gave the primary set a power or ground function of a supply set. The other ways are checked when the domains are resolved. Severity: error.",
    },
    CodeInfo {
        code: UPF0042,
        summary: "net of a domain bound to a supply set function",
        explanation: "6.24: it is an error to associate a supply net made with `-domain` with a function of a supply set. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: UPF0043,
        summary: "-reuse not valid",
        explanation: "6.24 a: `-reuse` needs a supply net that an earlier `create_supply_net -domain` made in the same scope, and the domain of the command must not have the net yet. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: UPF0044,
        summary: "name does not resolve",
        explanation: "A name in a domain, logic or `find_objects` command is not there: an element or a port instance that the design does not have, a domain, subdomain or logic net that no earlier command made, or a `-domain` that names no domain. 8.3.2 asks for names to be defined before they are used. The message names the command, the name and what was expected. Severity: error.",
    },
    CodeInfo {
        code: UPF0045,
        summary: "-model, -models and -lib are not supported",
        explanation: "5.9.1 b to f let `-model`, `-models` and `-lib` add the instances of a model to an element list. The reader does not follow models through the design yet, so it refuses them instead of dropping them. The message names the command. Name the instances with `-elements`, or find them with `find_objects -object_type model`. Severity: error.",
    },
    CodeInfo {
        code: UPF0046,
        summary: "no unique power domain for an instance",
        explanation: "5.7.2 and 5.7.9: two domains that are not atomic name the same instance in their element lists, at the same precedence, so the rules do not give one domain for it. `-exclude_elements` is ignored for precedence, so an exclude of the instance does not remove the conflict. The message names the instance and both domains. Severity: error.",
    },
    CodeInfo {
        code: UPF0047,
        summary: "element in the extent of an atomic domain",
        explanation: "6.20: an instance that is below an instance of an atomic domain cannot be in the extent of another domain, unless the atomic domain excludes it. The same instance in an atomic and a plain domain is the atomic one (5.7.2) and no error. The message names the instance and both domains. Severity: error.",
    },

    CodeInfo {
        code: UPF0049,
        summary: "-available_supplies or -boundary_supplies without the base command",
        explanation: "6.20: it is an error to give `-available_supplies` in an update when the base command has none, and `-boundary_supplies` when no command gave `-available_supplies`. The message names the option and the domain. Severity: error.",
    },
    CodeInfo {
        code: UPF0050,
        summary: "find_objects scope not valid",
        explanation: "6.31: the scope of `find_objects` is `.` or an instance below the current scope. A name that starts with `/` or `..` is an error. A name that is no scope of the design is reported with the codes of the scopes. The message names the scope. Severity: error.",
    },
    CodeInfo {
        code: UPF0051,
        summary: "search pattern not valid",
        explanation: "6.31.2: the pattern of `find_objects` has an unclosed `[` or `{`, an empty part, more than 64 parts, a regular expression that does not compile (the reader accepts the syntax of the `regex` crate, which has no back references and differs from Tcl in places such as `\\B`), a `{` nested too deep or a `/` with `-regexp`. The message gives the reason. Severity: error.",
    },
    CodeInfo {
        code: UPF0052,
        summary: "find_objects option has no effect",
        explanation: "6.31: `-non_leaf` and `-leaf_only` apply to the object types model, inst, port and supply_port only. With net or process they are read and have no effect. The message names the option and the type. Severity: note.",
    },
    CodeInfo {
        code: UPF0053,
        summary: "pins of leaf cells are not searched",
        explanation: "`find_objects -leaf_only` asks for the logic ports of leaf cells, with `-object_type port` or with no `-object_type` (6.31: the default types include logic ports). The design view gives no pin lists of cells, so the search finds none; the supply ports of leaf cells come from the library and are found with `-object_type supply_port`. Severity: note.",
    },
    CodeInfo {
        code: UPF0054,
        summary: "logic port made with another direction",
        explanation: "6.19: a logic port is equivalent to a module port of the same name and direction. A second `create_logic_port` for a name, or a module port of the design of that name, has another direction. The message names the port and both directions. Severity: error.",
    },
    CodeInfo {
        code: UPF0055,
        summary: "port connected to two logic nets",
        explanation: "6.13 e: the same port name is in the port lists of `connect_logic_net` commands with different net names. The message names the port and both nets. Severity: error.",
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
        assert_eq!(CODES.len(), 55);
    }
}
