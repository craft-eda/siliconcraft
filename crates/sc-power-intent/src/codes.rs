//! The diagnostic codes of this crate. Range `PWI00xx`: the power intent record and the read of
//! UPF files into it.

use craft_api::diag::{Code, CodeInfo};

/// The design has a power intent record already.
pub const RECORD_EXISTS: Code = Code::error("PWI0001");
/// The design has no top module.
pub const NO_TOP: Code = Code::error("PWI0002");
/// The design has no library set.
pub const NO_LIBRARY: Code = Code::error("PWI0003");
/// A name of the record could not be followed through a change of the hierarchy.
pub const NAME_LOST: Code = Code::error("PWI0004");
/// A module contains itself.
pub const TOO_DEEP: Code = Code::error("PWI0005");
/// An instance name cannot be a part of a path.
pub const BAD_INSTANCE_NAME: Code = Code::error("PWI0006");
/// The hierarchy is deeper than the limit.
pub const DEPTH_LIMIT: Code = Code::error("PWI0008");
/// A module has two instances of one name.
pub const DUPLICATE_INSTANCE: Code = Code::error("PWI0009");
/// A UPF file is not a regular file.
pub const NOT_REGULAR: Code = Code::error("PWI0010");
/// A UPF file is larger than the limit.
pub const FILE_TOO_BIG: Code = Code::error("PWI0011");
/// The UPF files together are larger than the limit.
pub const INPUT_TOO_BIG: Code = Code::error("PWI0012");
/// A change of the hierarchy would lose names of the power intent.
pub const WOULD_LOSE_NAMES: Code = Code::error("PWI0013");
/// A command that changes cells or nets cannot keep the power intent valid.
pub const REFUSED: Code = Code::error("PWI0014");
/// The copies of a module got the model attributes of the module.
pub const ATTRS_COPIED: Code = Code::note("PWI0007");
/// `io.write_upf` on a design with no power intent record.
pub const NO_RECORD: Code = Code::error("PWI0015");
/// The power intent record has something UPF cannot express.
pub const UNWRITABLE: Code = Code::error("PWI0016");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: RECORD_EXISTS,
        summary: "the design has a power intent record already",
        explanation: "`io.read_upf` reads all the UPF files of a design in one call, because the files refine each other in the order they are read. A design takes one read: a second one would have to refine the record of the first across calls, which is not supported. Read all the files in one `io.read_upf`, or start from a design without the record. The design is unchanged. Severity: error.",
    },
    CodeInfo {
        code: NO_TOP,
        summary: "the design has no top module",
        explanation: "The names of a UPF file are paths from the top module of the design, so the design needs a netlist with a top module before the file is read. Read the netlist with `io.read_verilog` first. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "the design has no library set",
        explanation: "The supply pins and the low-power attributes of the cells come from the compiled libraries (8.3.1 of IEEE Std 1801-2018), so the libraries must be loaded before a UPF file is read. Run `lib.load` first. Severity: error.",
    },
    CodeInfo {
        code: NAME_LOST,
        summary: "a name of the power intent record cannot be followed",
        explanation: "A step that changes the hierarchy (the `uniquify` stage of `synthesize`, `design.flatten`) keeps the names of the power intent record valid through the recorded hierarchy. A name that the design reached before the step and does not reach after it (a scope or an object a step of the same transaction removed) cannot be followed. The record keeps the name, so nothing is dropped silently, and the message names it and the part that is gone. Fix the design or read the UPF again on the changed design. Severity: error.",
    },
    CodeInfo {
        code: TOO_DEEP,
        summary: "a module contains itself",
        explanation: "The scopes of a design are its module instances, expanded from the top. A module that is an instance of itself (directly or through other modules) has no end. The message names the instance path where the expansion stopped. Severity: error.",
    },
    CodeInfo {
        code: DEPTH_LIMIT,
        summary: "the hierarchy is deeper than the limit",
        explanation: "A hierarchy deeper than the limit of the reader (1024 levels) cannot be read as scopes. The message names the instance path where the expansion stopped. Severity: error.",
    },
    CodeInfo {
        code: DUPLICATE_INSTANCE,
        summary: "a module has two instances of one name",
        explanation: "The names of a UPF file are paths of instance names, so the instances of one module need different names. The message names the instance. Severity: error.",
    },
    CodeInfo {
        code: BAD_INSTANCE_NAME,
        summary: "an instance name cannot be a part of a path",
        explanation: "A UPF name is a path of instance names joined with the hierarchy separator. An instance whose name is empty or holds the separator (an escaped Verilog name) cannot be named in a path, so the design cannot be read as scopes. Before `design.flatten` every such instance is refused. In a flattened design an instance of the flattened hierarchy whose name holds the separator is a scope and is named by the segments of its name; a leaf cell, or an instance below a kept instance, with such a name is still refused. The message names the instance and its module. Severity: error.",
    },
    CodeInfo {
        code: NOT_REGULAR,
        summary: "a UPF file is not a regular file",
        explanation: "A UPF file must be a regular file (after symbolic links are resolved). A pipe, a device or a folder has no size to bound, and reading it could block or never end, so it is refused before it is opened. The message names the file. Severity: error.",
    },
    CodeInfo {
        code: FILE_TOO_BIG,
        summary: "a UPF file is larger than the limit",
        explanation: "One UPF file may hold at most 256 MiB. The reader stops at the limit instead of reading the rest, whatever the size the file system reports. The message names the file and the limit. Severity: error.",
    },
    CodeInfo {
        code: INPUT_TOO_BIG,
        summary: "the UPF files together are larger than the limit",
        explanation: "The files of one `io.read_upf` (the files named and the files they load) may hold at most 1 GiB together. The reader stops at the limit. The message names the file that went past it and the limit. Severity: error.",
    },
    CodeInfo {
        code: WOULD_LOSE_NAMES,
        summary: "a change of the hierarchy would lose names of the power intent",
        explanation: "Before the `uniquify` stage of `synthesize` or `design.flatten` changes a design that has a power intent record, the command checks that every name of the record still resolves afterwards. It refuses, and the design is unchanged, when one would not. The message gives the first names and the count. Change the intent so that every name it uses exists in the changed design. Severity: error.",
    },
    CodeInfo {
        code: REFUSED,
        summary: "a command cannot keep the power intent valid",
        explanation: "A command that adds, moves or removes cells or nets has no power domain rule yet: a new cell would land in a domain by the prefix of its name only. While the design has a power intent record with more than one power domain, or one that names anything that is not a top-level port (domain elements, strategy elements or instances, retention elements, connection elements, logic expressions, logic nets, switch instances, power model instances or any name of two parts or more), such a command refuses before it runs, and the design is unchanged. The message names the command, the domains and, for one domain, the first name below the top. Commands that only read, report or write, and the ones that keep the record valid, are not affected. Severity: error.",
    },
    CodeInfo {
        code: ATTRS_COPIED,
        summary: "the copies of a module got its model attributes",
        explanation: "the `uniquify` stage of `synthesize` makes a copy of a module for each further instance. A UPF attribute that names the module as a model (`set_design_attributes -models`, `set_port_attributes -model`) holds for its copies as well, so the record gets the same attribute for each copy. The message gives the number of attributes and copies. Severity: note.",
    },
    CodeInfo {
        code: NO_RECORD,
        summary: "the design has no power intent record to write",
        explanation: "`io.write_upf` writes the power intent record of the design, and the design has none. Read UPF files with `io.read_upf` first. Severity: error.",
    },
    CodeInfo {
        code: UNWRITABLE,
        summary: "the power intent record cannot be written as UPF",
        explanation: "The record holds a combination that no UPF command can express, for example a supply state with a net state and a minimum voltage, or a strategy whose bare names need two scopes. Nothing is written. The message says what the forms of UPF cannot hold. Severity: error.",
    },
];
