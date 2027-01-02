//! The diagnostic codes of the UPF reader (`UPF0001` and up).

use craft_api::diag::{Code, CodeInfo};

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
/// An expression is not valid.
pub const UPF0056: Code = Code::error("UPF0056");
/// An expression nests too deep.
pub const UPF0057: Code = Code::error("UPF0057");
/// The name is not an object that has power states.
pub const UPF0058: Code = Code::error("UPF0058");
/// Option not valid for this kind of object.
pub const UPF0059: Code = Code::error("UPF0059");
/// Expression refers to an object its power state may not refer to.
pub const UPF0060: Code = Code::error("UPF0060");
/// Power state refers to itself.
pub const UPF0061: Code = Code::error("UPF0061");
/// Simstate conflicts with an earlier one.
pub const UPF0062: Code = Code::error("UPF0062");
/// New fundamental power state after -complete.
pub const UPF0063: Code = Code::error("UPF0063");
/// Abstract power state not defined.
pub const UPF0064: Code = Code::error("UPF0064");
/// Transition names a state the object does not have.
pub const UPF0065: Code = Code::error("UPF0065");
/// Transition from a state to itself.
pub const UPF0066: Code = Code::error("UPF0066");
/// Transition without states.
pub const UPF0067: Code = Code::error("UPF0067");
/// Power expression outside a power model.
pub const UPF0068: Code = Code::error("UPF0068");
/// Name of a group or PST already used.
pub const UPF0069: Code = Code::error("UPF0069");
/// Name defined twice.
pub const UPF0070: Code = Code::error("UPF0070");
/// No PST of that name.
pub const UPF0071: Code = Code::error("UPF0071");
/// `-update` in another scope than the first command.
pub const UPF0072: Code = Code::error("UPF0072");
/// `load_upf -hide_globals`.
pub const UPF0073: Code = Code::error("UPF0073");
/// A power domain whose commands never gave `-elements`.
pub const UPF0074: Code = Code::error("UPF0074");
/// A state of a PST can hold together with an earlier state.
pub const UPF0075: Code = Code::note("UPF0075");
/// The logic expression of a group state refers to a supply port, net or function.
pub const UPF0076: Code = Code::error("UPF0076");
/// The logic expression of a composite domain state refers to a domain that is no subdomain.
pub const UPF0077: Code = Code::error("UPF0077");
/// A power state refers to itself through other states.
pub const UPF0078: Code = Code::error("UPF0078");
/// A legacy PST command is kept as its own record.
pub const UPF0079: Code = Code::note("UPF0079");

// Task 6a
/// A deprecated or legacy option is read in its current form.
pub const UPF0100: Code = Code::note("UPF0100");
/// Lists that have to be of the same length are not.
pub const UPF0101: Code = Code::error("UPF0101");
/// A retention elements list is made twice.
pub const UPF0102: Code = Code::error("UPF0102");
/// `set_partial_on_translation` with two values.
pub const UPF0103: Code = Code::error("UPF0103");
/// A deprecated option without a replacement is kept as written.
pub const UPF0104: Code = Code::note("UPF0104");
/// `name_format` gives an affix twice.
pub const UPF0105: Code = Code::error("UPF0105");
/// A cell definition conflicts with itself or an earlier one.
pub const UPF0106: Code = Code::error("UPF0106");
/// A mapping names a strategy that is not defined.
pub const UPF0107: Code = Code::error("UPF0107");
/// A retention element is no instance, signal, process or list.
pub const UPF0108: Code = Code::error("UPF0108");
/// A strategy names a supply set or handle that does not exist.
pub const UPF0109: Code = Code::error("UPF0109");
/// A legacy or deprecated option is given with its replacement.
pub const UPF0110: Code = Code::error("UPF0110");
/// Options of a strategy exclude each other.
pub const UPF0111: Code = Code::error("UPF0111");
/// A strategy or mapping lacks a required option.
pub const UPF0112: Code = Code::error("UPF0112");
/// A retention parameter is given with its negation.
pub const UPF0113: Code = Code::error("UPF0113");
/// A cell definition lacks a required option.
pub const UPF0114: Code = Code::error("UPF0114");
/// Options of a cell definition exclude each other.
pub const UPF0115: Code = Code::error("UPF0115");
/// An isolation cell definition lacks `-power` or `-ground`.
pub const UPF0116: Code = Code::error("UPF0116");
/// Two definitions of a level-shifter cell conflict.
pub const UPF0117: Code = Code::error("UPF0117");
/// A retention elements list is named in `-exclude_elements`.
pub const UPF0118: Code = Code::error("UPF0118");
/// Attribute command with a wrong combination of options.
pub const UPF0119: Code = Code::error("UPF0119");
/// Port attribute has two values at the highest precedence.
pub const UPF0120: Code = Code::error("UPF0120");
/// Design attribute set again.
pub const UPF0121: Code = Code::note("UPF0121");
/// Model of an attribute command is in no instance.
pub const UPF0122: Code = Code::note("UPF0122");
/// Power switch lacks a required option.
pub const UPF0123: Code = Code::error("UPF0123");
/// Power switch with more than one off state.
pub const UPF0124: Code = Code::error("UPF0124");
/// -update of a power switch gives more than -instances.
pub const UPF0125: Code = Code::error("UPF0125");
/// Power switch not defined.
pub const UPF0126: Code = Code::error("UPF0126");
/// Port map names a port the switch does not have.
pub const UPF0127: Code = Code::error("UPF0127");
/// Power model name already used.
pub const UPF0128: Code = Code::error("UPF0128");
/// Power model defined inside a power model.
pub const UPF0129: Code = Code::error("UPF0129");
/// Power model not defined.
pub const UPF0130: Code = Code::error("UPF0130");
/// Instance has a power model or a scoped file already.
pub const UPF0131: Code = Code::error("UPF0131");
/// Instance is not of a model of the power model.
pub const UPF0132: Code = Code::error("UPF0132");
/// Parameter not defined in the power model.
pub const UPF0133: Code = Code::error("UPF0133");
/// `Add_parameter` outside a power model.
pub const UPF0134: Code = Code::error("UPF0134");
/// Parameter defined twice.
pub const UPF0135: Code = Code::error("UPF0135");
/// Map pair names objects that do not fit.
pub const UPF0136: Code = Code::error("UPF0136");
/// `End_power_model` without `begin_power_model`.
pub const UPF0137: Code = Code::error("UPF0137");
/// `Begin_power_model` without `end_power_model`.
pub const UPF0138: Code = Code::error("UPF0138");
/// Simulation command ignored.
pub const UPF0139: Code = Code::note("UPF0139");
/// `Save_upf` ignored.
pub const UPF0140: Code = Code::note("UPF0140");
/// Handle not in the information model.
pub const UPF0141: Code = Code::error("UPF0141");
/// Property not valid for the object.
pub const UPF0142: Code = Code::error("UPF0142");
/// Class not valid.
pub const UPF0143: Code = Code::error("UPF0143");
/// UPF command after a query.
pub const UPF0144: Code = Code::error("UPF0144");
/// A power model without `-elements` applies to no instance.
pub const UPF0145: Code = Code::note("UPF0145");
/// `Begin_power_model` not a command of a file.
pub const UPF0146: Code = Code::error("UPF0146");
/// Model-only attribute set on instances.
pub const UPF0147: Code = Code::error("UPF0147");
/// Instance-only attribute set for a model.
pub const UPF0148: Code = Code::error("UPF0148");
/// Driver or receiver supply not for the current scope or simple port names.
pub const UPF0149: Code = Code::error("UPF0149");
/// Ack port without a supply set.
pub const UPF0150: Code = Code::error("UPF0150");
/// Name in a switch expression is no control port.
pub const UPF0151: Code = Code::error("UPF0151");
/// Part selects of one port overlap at one precedence.
pub const UPF0152: Code = Code::error("UPF0152");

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
        code: UPF0027,
        summary: "name is not a simple name",
        explanation: "The command creates an object in the current scope (6.16, 6.18, 6.19, 6.20, 6.24, 6.25, 6.26) or names a state, and the name has a `/` or a `.`. A simple name has neither. The message gives the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0028,
        summary: "supply object already made",
        explanation: "A supply port, net or set with this name is already made in the scope (one name space, 6.26). A supply port and a supply net may share a name (10.3.2.2.3), once each; a second port, a second net, or a set of that name is this error. The message gives the name. Severity: error.",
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
    CodeInfo {
        code: UPF0056,
        summary: "an expression is not valid",
        explanation: "6.5.2 and 6.5.4 give the forms of `-logic_expr` and `-supply_expr`, and 5.4 the operators of Table 3. The text is not such an expression: an operator that is not in the table, a missing operand, an unclosed parenthesis or brace, a name that is not a hierarchical name, a literal that is not valid. The message gives the column of the fault, counted from 1 in characters. Severity: error.",
    },
    CodeInfo {
        code: UPF0057,
        summary: "an expression nests too deep",
        explanation: "The expression has parentheses, negations or a chain of relational operators nested deeper than 64 levels. The reader stops there instead of following the text further. The message gives the column. Severity: error.",
    },
    CodeInfo {
        code: UPF0058,
        summary: "the name is not an object that has power states",
        explanation: "4.7.3: power states are defined for supply sets, power domains, composite domains, groups, models and instances. The name given to `add_power_state` or `add_state_transition` is none of these, or it is not the kind the option `-supply`, `-domain`, `-group`, `-model` or `-instance` names (6.5.1, 6.7). A name without a kind option has the kind of the object of that name. The message names the object and what the reader knows of it. Severity: error.",
    },
    CodeInfo {
        code: UPF0059,
        summary: "option not valid for this kind of object",
        explanation: "6.5.6 f, g and 6.5.5: a supply expression and a simstate are for the power states of supply sets only, and a power expression is for power domains, composite domains, groups and models. The message names the option and the kind of the object. Severity: error.",
    },
    CodeInfo {
        code: UPF0060,
        summary: "expression refers to an object its power state may not refer to",
        explanation: "6.5.6 a to d: a supply expression of a supply set refers to supply ports, supply nets and the functions of that supply set, and to the power or the ground function; a logic expression of a supply set refers to logic ports and nets and to its own power states; a logic expression of a power domain or composite domain does not refer to supply ports, nets or functions. The message names the name and the rule. Severity: error.",
    },
    CodeInfo {
        code: UPF0061,
        summary: "power state refers to itself",
        explanation: "6.5.6 q: the logic expression of a power state has a term `object == state` or `object != state` for that same state of that same object. The reader finds the direct reference; a reference through other states is `UPF0078`. The message names the state. Severity: error.",
    },
    CodeInfo {
        code: UPF0062,
        summary: "simstate conflicts with an earlier one",
        explanation: "6.5.6 h to l: a simstate given once as anything but NOT_NORMAL stays as it is; NOT_NORMAL may be refined to any simstate but NORMAL; the predefined states ON (NORMAL), OFF and ERROR (CORRUPT) keep theirs. The message gives both. Severity: error.",
    },
    CodeInfo {
        code: UPF0063,
        summary: "new fundamental power state after -complete",
        explanation: "6.5.6 p and 4.7.3: after a command gave `-complete` for an object, a later command defines a power state that is not a refinement of a defined state. The message names the state and the object. Severity: error.",
    },
    CodeInfo {
        code: UPF0064,
        summary: "abstract power state not defined",
        explanation: "6.5.1: a hierarchical state name `A.S` refines the definite power state `A` of the same object. `A` is not defined for the object by an earlier command or the command itself, or it is UNDEFINED or ERROR. The message names both. Severity: error.",
    },
    CodeInfo {
        code: UPF0065,
        summary: "transition names a state the object does not have",
        explanation: "6.7: a state in `-from`, `-to` or `-paired` is not a power state of the object: not defined by `add_power_state` and not predefined (UNDEFINED, ERROR, and ON and OFF for a supply set). The states of an instance come from its model and are not checked. The message names the state and the object. Severity: error.",
    },
    CodeInfo {
        code: UPF0066,
        summary: "transition from a state to itself",
        explanation: "6.7: the same state is both a `-from` and a `-to` state of a transition, in the lists or in a pair. The message names the transition and the state. Severity: error.",
    },
    CodeInfo {
        code: UPF0067,
        summary: "transition without states",
        explanation: "6.7: a named transition has `-from` and `-to` or `-paired`; at least one of the two choices is required. The message names the transition. Severity: error.",
    },
    CodeInfo {
        code: UPF0068,
        summary: "power expression outside a power model",
        explanation: "6.5.5: a power expression is only valid in a power state definition inside a power model. The message names the state. Severity: error.",
    },
    CodeInfo {
        code: UPF0069,
        summary: "name of a group or PST already used",
        explanation: "5.5, 6.21, 6.23: `create_power_state_group` and `create_pst` make a name in the current scope, which no other object of the scope has: not a supply port, net or set, a domain, an instance, a port or net of the design, a group or a PST. The message names the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0070,
        summary: "name defined twice",
        explanation: "The same name is given twice where one definition is allowed: a state or a transition twice in one command, a state name twice for one PST (6.6). A later command refines with `-update` (5.10). The message names the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0071,
        summary: "no PST of that name",
        explanation: "6.6: `add_pst_state -pst` names a table that no earlier `create_pst` made in the scope. The message names the table. Severity: error.",
    },
    CodeInfo {
        code: UPF0072,
        summary: "-update in another scope than the first command",
        explanation: "5.10: a command with `-update` runs in the same scope as the first command for the object. The message names the object and the scope of the first command. Severity: error.",
    },
    CodeInfo {
        code: UPF0073,
        summary: "load_upf -hide_globals not supported",
        explanation: "6.33: `-hide_globals` makes the global variables and procedures invisible in the loaded file. The interpreter has no namespaces and cannot hide the procedures of the caller, so the option is an error and the file is not run; without the option the loaded file sees the variables and procedures of the caller. The message gives the line. Severity: error.",
    },
    CodeInfo {
        code: UPF0074,
        summary: "power domain without elements",
        explanation: "6.20: `-elements` shall be used at least once in the specification of a power domain, in the first command or in an update; the empty list `{}` counts. No command for the domain gave it. The message names the domain. Severity: error.",
    },
    CodeInfo {
        code: UPF0075,
        summary: "PST states overlap",
        explanation: "6.6 and 6.23: an `add_pst_state` row has a `*` (don't care) that makes it hold together with an earlier row of the same PST: every supply that both rows give has the same state. The rows are read as written. The message names both states. Severity: note.",
    },
    CodeInfo {
        code: UPF0076,
        summary: "group state refers to supply objects",
        explanation: "6.5.6 e: the logic expression of a power state of a group refers to logic ports, logic nets, interval functions and power states only. It names a supply port, a supply net or a function of a supply set that the file made. The message names the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0077,
        summary: "composite domain state refers to a domain that is no subdomain",
        explanation: "6.5.6 d: the logic expression of a power state of a composite domain refers to the power states of its subdomains, not of other domains. It names the power states of a domain that no command gave as a subdomain of the composite domain. The message names the domain. Severity: error.",
    },
    CodeInfo {
        code: UPF0078,
        summary: "power state refers to itself through other states",
        explanation: "6.5.6 q: the logic expression of a power state refers to that state through the logic expressions of other power states, of the same object or of others, by terms `object == state`. The direct reference is `UPF0061`. The message names the state. Severity: error.",
    },
    CodeInfo {
        code: UPF0079,
        summary: "legacy PST command kept as its own record",
        explanation: "Annex D: `create_pst` and `add_pst_state` are legacy commands. Table D.1 replaces them with a power state group and `-supply_expr`, but 6.5.6 f does not allow a supply expression on a group, and 6.5.6 e does not allow a logic expression of a group to name supply nets. No current form can hold a power state table, so the reader keeps the table as its own record of the legacy commands. The message names the command. Severity: note.",
    },
    // Task 6a
    CodeInfo {
        code: UPF0100,
        summary: "deprecated or legacy option read in its current form",
        explanation: "Annex D lists `-use_equivalence` (D.2.2.5 to D.2.2.7), `-isolation_power_net` and `-isolation_ground_net` (D.2.3.8), and `-retention_power_net` and `-retention_ground_net` (D.2.3.9). The reader reads `-use_equivalence` as `-use_functional_equivalence` and the pair of nets as a supply set made of them (`create_supply_set` with the functions power and ground) given to `-isolation_supply` or `-retention_supply`, as Table D.1 says. The message names the option and its replacement. Severity: note.",
    },
    CodeInfo {
        code: UPF0101,
        summary: "lists of different length",
        explanation: "6.45 and Clause 7: lists that go together have the same length (`-clamp_value`, `-isolation_signal`, `-isolation_sense` and `-isolation_supply` of one strategy, a single value counts for any length; the input and output voltage ranges of a level-shifter cell; `-enable` and `-isolated_pins` of an always-on cell). The message names the options and the lengths. Severity: error.",
    },
    CodeInfo {
        code: UPF0102,
        summary: "retention elements list made twice",
        explanation: "6.51: the name of a `set_retention_elements` list is unique within the current scope. The message names the list. Severity: error.",
    },
    CodeInfo {
        code: UPF0103,
        summary: "set_partial_on_translation with different values",
        explanation: "6.47: it is an error to call the command with different values in one UPF description. The message names both values. Severity: error.",
    },
    CodeInfo {
        code: UPF0104,
        summary: "deprecated option kept as written",
        explanation: "6.59 marks `-update_any` of `use_interface_cell` as deprecated and Annex D gives no replacement, so the reader keeps the option as written. The message names the option. Severity: note.",
    },
    CodeInfo {
        code: UPF0105,
        summary: "name_format affix given twice",
        explanation: "6.38: it is an error to specify an affix more than once. An affix that an earlier `name_format` command gave is given again without a reset in between (`name_format` without options resets the formats). The message names the affix. Severity: error.",
    },
    CodeInfo {
        code: UPF0106,
        summary: "cell definition conflicts with another",
        explanation: "Clause 7 and 7.7: it is an error if conflicting information is specified in several commands, and if the save and restore function of a retention cell name the same pin with the same level or edge. The message names the command, the cell and the reason. The reader compares the definitions of one command for one cell; the definitions of a level-shifter cell are compared by UPF0117. Severity: error.",
    },
    CodeInfo {
        code: UPF0107,
        summary: "strategy of a mapping is not defined",
        explanation: "6.36, 6.37, 6.59: the strategy that `map_repeater_cell`, `map_retention_cell` or `use_interface_cell` names has to be defined by an earlier command of the right kind, for the domain given. The message names the strategy and the domain. Severity: error.",
    },
    CodeInfo {
        code: UPF0108,
        summary: "retention element not found",
        explanation: "6.50, 6.51: an element of a retention strategy or list is an instance, a named process, a signal (a state element) or the name of a `set_retention_elements` list. The name is none of them. The message names it. Severity: error.",
    },
    CodeInfo {
        code: UPF0109,
        summary: "strategy supply is no supply set or handle that exists",
        explanation: "A supply option of a strategy (`-isolation_supply`, `-input_supply`, `-output_supply`, `-internal_supply`, `-repeater_supply`, `-retention_supply`, `-inverter_supply_set`, or a `-source` or `-sink` that is no domain) names no supply set made by an earlier command. A handle of a domain the file made is `primary`, a handle given with `-supply`, or `<strategy>.<name>` of a strategy of that domain with a name of 5.3.3.2 for its kind (5.3.3.3). A handle of a name that is no supply set and no domain is checked when its own command is read, as for the supply commands. The message names the name. Severity: error.",
    },
    CodeInfo {
        code: UPF0110,
        summary: "legacy or deprecated option given with its replacement",
        explanation: "Annex D: `-use_equivalence` is the old name of `-use_functional_equivalence`, and the pairs `-isolation_power_net` and `-isolation_ground_net`, `-retention_power_net` and `-retention_ground_net` are read as `-isolation_supply` and `-retention_supply`. The command gives the old option and the one it is read as. The message names both. Severity: error.",
    },
    CodeInfo {
        code: UPF0111,
        summary: "options of a strategy exclude each other",
        explanation: "6.45, 6.46, 6.49: `-no_isolation` and `-no_shift` exclude the options that need an isolation or a shift, and the options of 6.49 that the clause names. The message names the option and the ones it excludes. Severity: error.",
    },
    CodeInfo {
        code: UPF0112,
        summary: "strategy or mapping lacks a required option",
        explanation: "The command needs an option, or a combination of options, that 6.36, 6.37, 6.45 to 6.50 or 6.59 name (`-domain`, `-elements`, `-strategy`, `-lib_cells`, `-save_signal` with `-restore_signal`, `-isolation_sense` with `-isolation_signal`, and the like). A strategy is checked when the files have ended, because an `-update` can still add the option. The message names what is needed. Severity: error.",
    },
    CodeInfo {
        code: UPF0113,
        summary: "retention parameter given with its negation",
        explanation: "6.50: `-parameters` names `RET_SUP_COR` with `NO_RET_SUP_COR`, or `SAV_RES_COR` with `NO_SAV_RES_COR`. The message names the strategy. Severity: error.",
    },
    CodeInfo {
        code: UPF0114,
        summary: "cell definition lacks a required option",
        explanation: "7.2 to 7.7: the definition command needs an option, or a combination of options, that its clause names (`-cells`, `-power` and `-ground`, one of `-enable`, `-pin_groups` and `-no_enable`, the input voltage range of a level-shifter cell and the output range that goes with it, and the like). The message names the command and what is needed. Severity: error.",
    },
    CodeInfo {
        code: UPF0115,
        summary: "options of a cell definition exclude each other",
        explanation: "7.4 to 7.6: the options of the definition command that its clause makes exclusive (`-enable`, `-pin_groups` and `-no_enable`; `-ground` with `-input_ground_pin`; a clamp cell with the other supply pin; a header with the ground pair). The message names the options. Severity: error.",
    },
    CodeInfo {
        code: UPF0116,
        summary: "isolation cell without both -power and -ground",
        explanation: "7.4: for all isolation cells other than the clamp cells of `-clamp_cell`, both `-power` and `-ground` shall be specified. The message names the missing option. Severity: error.",
    },
    CodeInfo {
        code: UPF0117,
        summary: "level-shifter cell definitions conflict",
        explanation: "7.5 and Clause 7: a cell is defined by one command for each stage (`-multi_stage`) and for each of its power and ground parts. Two definitions of the same cell, stage and part that differ are conflicting information. The message names the cell and the part. Severity: error.",
    },
    CodeInfo {
        code: UPF0118,
        summary: "retention elements list in -exclude_elements",
        explanation: "5.9.1 g): `-exclude_elements` adds rooted names to the aggregate exclude list, and the marks of 5.9.3 are of elements of the design. The name of a `set_retention_elements` list is no such element, so the reader refuses it instead of dropping it. Name the elements of the list. The message names the list. Severity: error.",
    },
    CodeInfo {
        code: UPF0119,
        summary: "attribute command with a wrong combination of options",
        explanation: "6.41 a to d and 6.48: `set_design_attributes` needs `-models` or `-elements` and not both, `-exclude_elements` only with `-elements`, and at least one attribute; `set_port_attributes` takes `-model` with `-ports` and `-exclude_ports` only, never with `-elements` or `-exclude_elements`, and needs at least one attribute. The message names the command and the rule. Severity: error.",
    },
    CodeInfo {
        code: UPF0120,
        summary: "port attribute has two values at the highest precedence",
        explanation: "5.7.7: two `set_port_attributes` commands of the same precedence give different values for the same attribute of the same port. The rules do not give one value. The message names the port, the attribute, both values and both lines. Severity: error.",
    },
    CodeInfo {
        code: UPF0121,
        summary: "design attribute set again",
        explanation: "6.41: an attribute of a model or instance is given again at the same precedence with another value. The later command applies. The message names the object, the attribute and both values. Severity: note.",
    },
    CodeInfo {
        code: UPF0122,
        summary: "model of an attribute command is in no instance",
        explanation: "5.8, 6.41, 6.48: the model named by `-models` or `-model` is no module or library cell used by the design, so the command reaches no instance. The command is kept. The message names the model. Severity: note.",
    },
    CodeInfo {
        code: UPF0123,
        summary: "power switch lacks a required option",
        explanation: "6.22: a coarse-grain or both-type switch needs `-output_supply_port`, a fine-grain switch needs `-instances`, a new switch needs at least one `-input_supply_port`, and every on state names an input port of the switch. The message names the switch and the rule. Severity: error.",
    },
    CodeInfo {
        code: UPF0124,
        summary: "power switch with more than one off state",
        explanation: "6.22: a power switch has a single `-off_state` expression. The message names the switch. Severity: error.",
    },
    CodeInfo {
        code: UPF0125,
        summary: "-update of a power switch gives more than -instances",
        explanation: "6.22: `-update` only allows the addition of `-instances`. The message names the switch and the option. Severity: error.",
    },
    CodeInfo {
        code: UPF0126,
        summary: "power switch not defined",
        explanation: "6.35: `map_power_switch` names a switch that no earlier `create_power_switch` made in the scope. The message names the switch. Severity: error.",
    },
    CodeInfo {
        code: UPF0127,
        summary: "port map names a port the switch does not have",
        explanation: "6.35: the switch side of a `-port_map` pair is an input, output, control or acknowledge port of the switch, or a supply net of its supply set. The message names the pair and the switch. Severity: error.",
    },
    CodeInfo {
        code: UPF0128,
        summary: "power model name already used",
        explanation: "6.11, 6.28: it is an error to have two power models with the same name. The message names the model. Severity: error.",
    },
    CodeInfo {
        code: UPF0129,
        summary: "power model defined inside a power model",
        explanation: "6.28: a power model cannot hold the definition of another power model, with `define_power_model` or `begin_power_model`. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: UPF0130,
        summary: "power model not defined",
        explanation: "6.9: `apply_power_model` names a power model that no earlier `define_power_model` or `begin_power_model` made. The message names it. Severity: error.",
    },
    CodeInfo {
        code: UPF0131,
        summary: "instance has a power model or a scoped file already",
        explanation: "6.9, 6.33: a power model is applied once to an instance, and not to an instance that `load_upf -scope` loaded a file for, in either order. The message names the instance. Severity: error.",
    },
    CodeInfo {
        code: UPF0132,
        summary: "instance is not of a model of the power model",
        explanation: "6.9: with `-elements`, the module of each instance has to be a model of `-for`, or the name of the power model without `-for`. The message names the instance and the models. Severity: error.",
    },
    CodeInfo {
        code: UPF0133,
        summary: "parameter not defined in the power model",
        explanation: "6.9: `-parameters` names a parameter that the power model did not define with `add_parameter`. The message names the parameter and the model. Severity: error.",
    },
    CodeInfo {
        code: UPF0134,
        summary: "add_parameter outside a power model",
        explanation: "6.3: parameters are defined for use within a power model, so `add_parameter` runs only in the commands of a power model that `apply_power_model` runs. The message names the parameter. Severity: error.",
    },
    CodeInfo {
        code: UPF0135,
        summary: "parameter defined twice",
        explanation: "6.3 a: the parameter name is already defined in the power model. The message names it. Severity: error.",
    },
    CodeInfo {
        code: UPF0136,
        summary: "map pair names objects that do not fit",
        explanation: "6.9: a pair of `-supply_map` or `-port_map` implies `associate_supply_set`, `connect_logic_net` or `connect_supply_net`, which has to be legal; the objects are of kinds that do not go together or one is not there. The message names the pair. Severity: error.",
    },
    CodeInfo {
        code: UPF0137,
        summary: "end_power_model without begin_power_model",
        explanation: "6.30: `end_power_model` ends the power model that `begin_power_model` opened earlier in the same file. There is none. Severity: error.",
    },
    CodeInfo {
        code: UPF0138,
        summary: "begin_power_model without end_power_model",
        explanation: "6.11, 6.30: a power model of `begin_power_model` ends with the first `end_power_model` of the same file, and the file ended first. The message names the model. Severity: error.",
    },
    CodeInfo {
        code: UPF0139,
        summary: "simulation command ignored",
        explanation: "Clause 9 and 6.12, 6.17, 6.32, 6.53, 6.55 to 6.57: the command controls a simulator (checkers, value conversion, simstate behaviour, assertion, corruption and replay control) and has no power intent for synthesis or place and route. It is read as ignored and its options are not read. The message names the command. Severity: note.",
    },
    CodeInfo {
        code: UPF0140,
        summary: "save_upf ignored",
        explanation: "6.39: `save_upf` writes a UPF file of the power intent built so far. The reader writes no files and the intent does not change, so the command is ignored. The message names the command. Severity: note.",
    },
    CodeInfo {
        code: UPF0141,
        summary: "handle not in the information model",
        explanation: "11.1: the handle of a query is not a handle of an object of the model built so far (a UPF object made by an earlier command, a power model, or an instance of the design), or it is not written as a handle (`/top/instance/name`, the design top module first). The message names the handle. Severity: error.",
    },
    CodeInfo {
        code: UPF0142,
        summary: "property not valid for the object",
        explanation: "11.1.2.1: the property is not a property that the object of the handle has in this reader. The message names the property and the properties the object has. Severity: error.",
    },
    CodeInfo {
        code: UPF0143,
        summary: "class not valid",
        explanation: "11.1.2.3: the class is not a class of the information model of 10.6. The message names it. Severity: error.",
    },
    CodeInfo {
        code: UPF0144,
        summary: "UPF command after a query",
        explanation: "11.1.1: the first query command starts phase 5, where only `set_scope`, `bind_checker`, `find_objects`, `load_upf` and the queries are available. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: UPF0145,
        summary: "power model applies to no instance",
        explanation: "6.9: `apply_power_model` without `-elements` applies the power model to every instance of its models below the current scope, and the design has none. The command is kept and changes nothing. The message names the model and the scope. Severity: note.",
    },
    CodeInfo {
        code: UPF0146,
        summary: "begin_power_model is not a command of a file",
        explanation: "6.11, 6.30: a power model of `begin_power_model` is the text of the file up to the next `end_power_model` of the same file, so the command is read only as a command of the file itself. Inside a procedure, a loop, `if`, `eval` or `catch` there is no such text; use `define_power_model` there. Severity: error.",
    },
    CodeInfo {
        code: UPF0147,
        summary: "model-only attribute set on instances",
        explanation: "5.6, Table 5: the attribute can only be specified for a model, with `set_port_attributes -model` or `set_design_attributes -models`, and the command gives it for instances (`-elements`, or `-ports` without `-model`). The message names the attribute and the command. Severity: error.",
    },
    CodeInfo {
        code: UPF0148,
        summary: "instance-only attribute set for a model",
        explanation: "5.6, Table 5: the attribute can only be specified for instances, and the command gives it with `-model`. The message names the attribute and the command. Severity: error.",
    },
    CodeInfo {
        code: UPF0149,
        summary: "driver or receiver supply on other than the current instance or simple port names",
        explanation: "5.6, Table 5: `UPF_driver_supply` and `UPF_receiver_supply` are specified with `-elements {.}` or with `-ports` that has only simple names. The command gives other elements or a port with a hierarchical name. The message names the attribute and the item. Severity: error.",
    },
    CodeInfo {
        code: UPF0150,
        summary: "acknowledge port without a supply set",
        explanation: "6.22: when no supply set is associated with a switch, it is an error to specify an acknowledge port. The message names the switch. Severity: error.",
    },
    CodeInfo {
        code: UPF0151,
        summary: "name in a switch expression is no control port",
        explanation: "6.22: any name in a Boolean expression of a power switch (a state or an acknowledge value) refers to a control port of the switch. The message names the name and the expression. Severity: error.",
    },
    CodeInfo {
        code: UPF0152,
        summary: "part selects of one port overlap at one precedence",
        explanation: "5.7.7: two `set_port_attributes` commands give different values for one attribute of a port, with part selects that share a bit and the same precedence, so no value is the one that applies. The message names the port, the selects and the values. Severity: error.",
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
                craft_api::diag::Severity::Error => "error",
                craft_api::diag::Severity::Warning => "warning",
                craft_api::diag::Severity::Note => "note",
            };
            assert!(c.explanation.ends_with(&format!("Severity: {sev}.")), "{s}");
            assert_eq!(c.explanation.matches("Severity: ").count(), 1, "{s}");
        }
        assert_eq!(CODES.len(), 130);
    }
}
