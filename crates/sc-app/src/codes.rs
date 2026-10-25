//! The diagnostic codes of this crate, and the list of all code tables.

use sc_api::diag::{Code, CodeInfo};

/// Command ID is not valid.
pub(crate) const COMMAND_ID: Code = Code::new("APP0001");
/// Command ID registered twice.
pub(crate) const COMMAND_DUPLICATE: Code = Code::new("APP0002");
/// Command ID starts with a reserved word.
pub(crate) const COMMAND_RESERVED: Code = Code::new("APP0003");
/// Command ID is a prefix of another command ID.
pub(crate) const COMMAND_PREFIX: Code = Code::new("APP0004");
/// Knob name is not valid.
pub(crate) const KNOB_NAME: Code = Code::new("APP0005");
/// Knob registered twice.
pub(crate) const KNOB_DUPLICATE: Code = Code::new("APP0006");
/// Knob name is a segment prefix of another knob name.
pub(crate) const KNOB_PREFIX: Code = Code::new("APP0007");
/// A command declares a knob namespace that matches no knob.
pub(crate) const NAMESPACE_UNKNOWN: Code = Code::new("APP0008");
/// A knob default fails its own check.
pub(crate) const KNOB_DEFAULT: Code = Code::new("APP0009");
/// Diagnostic code is not valid.
pub(crate) const CODE_INVALID: Code = Code::new("APP0010");
/// Diagnostic code registered twice.
pub(crate) const CODE_DUPLICATE: Code = Code::new("APP0011");
/// A command declares an input or output that is not a path parameter.
pub(crate) const IO_PARAM: Code = Code::new("APP0012");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: COMMAND_ID,
        summary: "command ID is not valid",
        explanation: "A command was registered with an ID that is not two or more dot-separated segments of lower-case letters, digits and underscores, each starting with a letter. Rename the command. The command is not registered. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_DUPLICATE,
        summary: "command ID registered twice",
        explanation: "Two commands were registered with the same ID. The first one is kept. Give each command its own ID. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_RESERVED,
        summary: "command ID starts with a reserved word",
        explanation: "A command ID starts with `flow`, `explain` or `help`. These words are subcommands of the CLI. Rename the command. Severity: error.",
    },
    CodeInfo {
        code: COMMAND_PREFIX,
        summary: "command ID is a prefix of another command ID",
        explanation: "A command ID equals the leading segments of another command ID, such as `a.b` and `a.b.c`. The CLI could not tell a command from a group. Rename one of them. Severity: error.",
    },
    CodeInfo {
        code: KNOB_NAME,
        summary: "knob name is not valid",
        explanation: "A knob was registered with a name that is not two or more dot-separated segments of lower-case letters, digits and underscores, each starting with a letter. Rename the knob. The knob is not registered. Severity: error.",
    },
    CodeInfo {
        code: KNOB_DUPLICATE,
        summary: "knob registered twice",
        explanation: "Two knobs were registered with the same name. The first one is kept. Give each knob its own name. Severity: error.",
    },
    CodeInfo {
        code: KNOB_PREFIX,
        summary: "knob name is a segment prefix of another knob name",
        explanation: "A knob name equals the leading segments of another knob name, such as `a.b` and `a.b.c`. A flow file could not write both. Rename one of them. Severity: error.",
    },
    CodeInfo {
        code: NAMESPACE_UNKNOWN,
        summary: "a command declares a knob namespace that matches no knob",
        explanation: "A command lists a knob namespace in its `knobs` that is no knob name and no leading part of one. This is usually a typo. Fix the namespace or register the knobs. Severity: error.",
    },
    CodeInfo {
        code: KNOB_DEFAULT,
        summary: "a knob default fails its own check",
        explanation: "The default value of a knob does not fit the type or range of the knob. This is a bug in the knob definition. Fix the default or the range. Severity: error.",
    },
    CodeInfo {
        code: CODE_INVALID,
        summary: "diagnostic code is not valid",
        explanation: "A code table lists a code that is not two to four capital letters followed by four digits. Rename the code. Severity: error.",
    },
    CodeInfo {
        code: CODE_DUPLICATE,
        summary: "diagnostic code registered twice",
        explanation: "Two code tables list the same diagnostic code. One code has one meaning. Give each meaning its own code. Severity: error.",
    },
    CodeInfo {
        code: IO_PARAM,
        summary: "a command declares an input or output that is not a path parameter",
        explanation: "A command lists a name in its `inputs` or `outputs` that is no top-level parameter, or whose type is not a string, an optional string or a list of strings. Fix the list or the parameter type. Severity: error.",
    },
];

/// One crate's codes: the crate name, what the codes are for and its code tables.
pub struct CrateCodes {
    /// The crate name, which is also its directory under `crates`.
    pub krate: &'static str,
    /// What the codes are for.
    pub about: &'static str,
    /// The code tables of the crate.
    pub codes: &'static [&'static [CodeInfo]],
}

/// The codes of every crate that has any, in a fixed order.
#[must_use]
pub fn registered() -> Vec<CrateCodes> {
    vec![
        CrateCodes {
            krate: "sc-api",
            about: "Commands, knobs and metrics (`API`).",
            codes: &[sc_api::diag::CODES],
        },
        CrateCodes {
            krate: "sc-kernel",
            about: "Kernel building blocks, backends and budgets (`KRN`).",
            codes: &[sc_kernel::CODES],
        },
        CrateCodes {
            krate: "sc-io",
            about: "File access (`IO`) and the LEF (`LEF`) and Liberty (`LIB`) readers.",
            codes: &[sc_io::CODES],
        },
        CrateCodes {
            krate: "sc-db",
            about: "The database (`DB`) and the `.sclib` reader and writer (`SCL`).",
            codes: &[sc_db::CODES, sc_db::library::format::CODES],
        },
        CrateCodes {
            krate: "sc-libbuild",
            about: "The lib build (`LB`).",
            codes: &[sc_libbuild::codes::CODES],
        },
        CrateCodes {
            krate: "sc-app",
            about: "The registry and the application (`APP`).",
            codes: &[CODES],
        },
    ]
}
