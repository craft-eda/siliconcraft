//! The pass contract: what a transforming step inside a command is, and the one way it runs.
//!
//! A pass edits one IR in place, or, as a [`Transition`], makes a subject of another IR from its input. [`Subject`] is the IR side (implemented on a newtype in the
//! crate that owns the IR), [`Pass`] the pass, [`PassMeta`] its static description (IR, parts
//! read and written, knobs, codes, metrics, phases, facts, the option table, the check) and
//! [`run_pass`] the runner. The crate knows no IR and no diagnostic code of an IR: the subject
//! names the codes and the self-check knobs.

mod facts;
mod meta;
pub mod names;
mod pipeline;
pub mod rewrite;
mod run;

pub use facts::{Derived, walk};
pub use meta::{
    CheckKind, DefaultValue, HostedPipeline, InPassRule, IrKind, OutputBy, Part, PassDefault,
    PassMeta, Units,
};
pub use pipeline::{Item, Nest, ParseError, PassSpec, Pipeline, Segment};
pub use run::{
    Check, Mismatch, NoCheck, Pass, PassReport, SelfCheck, Subject, SubjectCodes, Transition,
    run_pass, run_pass_at, run_transition, run_transition_at,
};
