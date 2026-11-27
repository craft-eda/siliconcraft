//! The sandboxed Tcl interpreter shared by flow scripts (`sc-tcl`) and UPF files (`sc-upf`).
//!
//! # Sandbox guarantees
//!
//! - No host service is reachable from a script: no files (`open`, `file`, `glob`, `source`),
//!   no processes (`exec`, `exit`), no clock (`clock`, `time`), no event loop, no loading of
//!   packages and no output channel (`puts`, `parray`). Every such command is refused by name
//!   ([`TCL_COMMANDS`], [`HOST_OUTPUT`]) before it runs; a test checks that every command of
//!   the interpreter is classified, so a new one cannot slip through.
//! - `env` starts empty: the process environment is never imported.
//! - Nesting is bounded: the nesting of commands by [`Limits::max_depth`]
//!   ([`TclLimitError::Depth`]), what nests without a command by the recursion limit of the
//!   interpreter, and the size of values by the limits of the interpreter. Each is a typed
//!   error ([`TclLimitError`]), never an abort.
//! - The interpreter runs on a thread with a stack of [`Limits::stack_bytes`]
//!   ([`run_on_stack`]), so the limits hold in every build and in test threads.
//! - Loops are not bounded by time or count; a host command that can run long checks its
//!   own cancel.
//!
//! Two ways to build a [`Sandbox`]: [`Sandbox::new`] for readers (the commands are a static
//! table, the dispatch is ours) and [`Sandbox::with_commands`] for a front end that dispatches
//! every command itself (`sc-tcl`).
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod convert;
mod coverage;
mod limits;
mod sandbox;

pub use convert::{OutOfRange, float_text, int_of};
pub use coverage::{HOST_OUTPUT, INVENTORY, LOOPS, TCL_COMMANDS, VERSIONS, is_host_service, row};
pub use limits::{
    DEFAULT_MAX_DEPTH, LEVELS_PER_COMMAND, Limits, STACK_BYTES, TclLimitError, run_on_stack,
};
pub use molt_forked::{CommandSet, Exception, Interp, MoltResult, ResultCode, Value};
pub use sandbox::{Core, HostCommand, Sandbox, TclError, glob_filter, kind_of, runnable_names};

/// The version of molt-forked in `Cargo.lock`.
pub const MOLT_VERSION: &str = "0.6.0";

/// The git rev of molt-forked in `Cargo.lock`.
pub const MOLT_REV: &str = "9875d8d44636bec011ff363250720f73cb2f5138";
