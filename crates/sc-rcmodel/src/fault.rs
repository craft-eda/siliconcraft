//! What is wrong with a file, and where.

use std::fmt;

/// How bad a fault is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// The file is read, and something in it has no effect.
    Note,
    /// The file is read, and something in it cannot be used.
    Warning,
    /// The file is not read.
    Error,
}

/// The kind of a fault. Each has one meaning and one severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code {
    /// The name, such as `RCM0101`.
    pub id: &'static str,
    /// How bad it is.
    pub severity: Severity,
    /// What it means, in one sentence.
    pub title: &'static str,
}

const fn code(id: &'static str, severity: Severity, title: &'static str) -> Code {
    Code {
        id,
        severity,
        title,
    }
}

/// Not JSON, or a key that is there twice.
pub const RCM0101: Code = code("RCM0101", Severity::Error, "The text is not valid JSON.");
/// More than the reader takes.
pub const RCM0102: Code = code(
    "RCM0102",
    Severity::Error,
    "The file has more of something than the reader is told to take.",
);
/// Another format or version.
pub const RCM0103: Code = code(
    "RCM0103",
    Severity::Error,
    "The file is not an interconnect model of version 1.",
);
/// A key that the format does not have.
pub const RCM0104: Code = code(
    "RCM0104",
    Severity::Error,
    "The format has no such key at this place.",
);
/// A key that is missing.
pub const RCM0105: Code = code("RCM0105", Severity::Error, "A key is missing.");
/// A value of the wrong kind or out of its range.
pub const RCM0106: Code = code(
    "RCM0106",
    Severity::Error,
    "A value is of another kind than the format says, or outside its range.",
);
/// A name without the thing that it names.
pub const RCM0107: Code = code(
    "RCM0107",
    Severity::Error,
    "A name stands for something that the file does not have.",
);
/// A record that is there twice.
pub const RCM0108: Code = code(
    "RCM0108",
    Severity::Error,
    "Two records have the same shapes at the same points.",
);
/// Patterns of a cut that cannot be compared.
pub const RCM0109: Code = code(
    "RCM0109",
    Severity::Error,
    "The neighbours of the far pattern of a cut are not further away than those of the close one.",
);
/// A record that cannot be used.
pub const RCM0201: Code = code(
    "RCM0201",
    Severity::Warning,
    "A record breaks the format and is not used.",
);
/// Patterns that were solved for another geometry.
pub const RCM0202: Code = code(
    "RCM0202",
    Severity::Warning,
    "The patterns were solved for another geometry, and the corner has no capacitance.",
);
/// The builder did not finish the file.
pub const RCM0203: Code = code(
    "RCM0203",
    Severity::Warning,
    "The file says that it is incomplete.",
);

/// All codes of this crate.
pub const CODES: &[Code] = &[
    RCM0101, RCM0102, RCM0103, RCM0104, RCM0105, RCM0106, RCM0107, RCM0108, RCM0109, RCM0201,
    RCM0202, RCM0203,
];

/// Something that is wrong with a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    /// The kind.
    pub code: Code,
    /// The keys that lead to the place, from the outer object on. Empty for the file as a whole.
    pub place: String,
    /// What is wrong there.
    pub text: String,
}

impl Fault {
    pub(crate) fn new(code: Code, place: &str, text: impl Into<String>) -> Self {
        Self {
            code,
            place: place.to_owned(),
            text: text.into(),
        }
    }
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.code.id)?;
        if !self.place.is_empty() {
            write!(f, "{}: ", self.place)?;
        }
        write!(f, "{}", self.text)
    }
}

impl std::error::Error for Fault {}
