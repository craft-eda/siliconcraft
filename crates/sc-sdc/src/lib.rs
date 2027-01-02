//! SDC reader and writer: scanner, Tcl-subset evaluator, command parsers, writer, port-count
//! helper, construct table, inventory and codes (`SDC0001` to `SDC0034`).
//!
//! No database: `sc-io::sdc` maps between this parse model and `craft_db::constraints`.

mod cmds;
pub mod codes;
pub mod constructs;
pub mod eval;
#[cfg(test)]
mod flow_tests;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod model;
pub mod ports;
mod read;
mod scan;
pub mod scope;
mod write;

// Crate-private aliases keep the `crate::` paths of the reader modules valid.
#[cfg(test)]
pub(crate) use craft_format::span;
pub(crate) use craft_format::{MAX_DEPTH, ReadResult, Span, Spanned, check_len, coverage};
pub(crate) use craft_text::{glob, num};

pub use codes::{
    CODES, SDC0001, SDC0002, SDC0003, SDC0004, SDC0005, SDC0006, SDC0007, SDC0008, SDC0009,
    SDC0010, SDC0011, SDC0012, SDC0013, SDC0014, SDC0015, SDC0016, SDC0017, SDC0018, SDC0019,
    SDC0020, SDC0021, SDC0022, SDC0023, SDC0024, SDC0025, SDC0026, SDC0027, SDC0028, SDC0029,
    SDC0030, SDC0031, SDC0032, SDC0033, SDC0034,
};
pub use constructs::{CONSTRUCTS, EVALUATED, PARSED};
pub use eval::{Skip, Vars};
pub use model::{
    ClockSel, Cmd, Constraint, Constraints, DEFAULT_MODE, EarlyLate, GroupKind, IoDir, LoadKind,
    MinMax, ObjSpec, PathClass, PathSpec, Query, QueryKind, RegisterResult, RiseFall, SenseKind,
    SetupHold, SrcSpan, StartEnd, Unit,
};
pub use ports::{Budget, PortName, PortNames};
pub use read::{read, read_in, read_skipping, read_with};
pub use write::{WRITES, WRITTEN, Written, write};

/// The inventory of the SDC 2.2 application note: one line per command and argument (see the
/// file header).
pub const INVENTORY: &str = include_str!("../data/sdc-inventory.tsv");

/// The versions of the published reference that inventory entries cite.
pub const VERSIONS: &[&str] = &["2.2"];
