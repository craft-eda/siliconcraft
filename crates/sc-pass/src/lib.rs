//! The pass contract: what a transforming step inside a command is, and the one way it runs.
//!
//! A pass edits one IR in place. [`Subject`] is the IR side (implemented on a newtype in the
//! crate that owns the IR), [`Pass`] the pass, [`PassMeta`] its static description (IR, parts
//! read and written, knobs, codes, metrics, phases, facts, the option table, the check) and
//! [`run_pass`] the runner. The crate knows no IR and no diagnostic code of an IR: the subject
//! names the codes and the self-check knobs.

mod analysis;
pub mod codes;
mod facts;
mod meta;
mod run;

pub use analysis::{
    Analyses, Analysis, Key, Lease, Mark, Refresh, Rollback, Stats, Synced, end_step, fail, put_back,
    take,
};
pub use codes::CODES;
pub use facts::{Derived, walk};
pub use meta::{CheckKind, InPassRule, IrKind, OutputBy, Part, PassMeta, Units};
pub use run::{Check, Mismatch, Pass, PassReport, SelfCheck, Subject, SubjectCodes, run_pass};
