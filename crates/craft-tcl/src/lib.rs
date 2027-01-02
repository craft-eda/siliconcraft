//! The Tcl front end of flow scripts.
//!
//! A Tcl flow script runs in `molt-forked`, a Tcl interpreter in Rust with no host services,
//! on the language-neutral core of `sc_app::script`. Each call table entry is a Tcl command of
//! the same name (`place.global -init center -label place`); the core functions
//! (`checkpoint.save`, `checkpoint.load`, `knob`, `source`, `print`) are Tcl commands too, and
//! `puts` writes to the run log. A failed command is a Tcl error with
//! `-errorcode {SC <code> <step path>}`. See the design page `design/platform/flow-scripts`
//! and the coverage page of the Tcl commands.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod convert;
mod coverage;
mod dispatch;

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use sc_app::Registry;
use sc_app::script::{
    FrontEnd, FrontEndInfo, ScriptError, ScriptInvocation, ScriptReport, ScriptRun,
    execute_script_with,
};
use sc_app::session::CancelHandle;
use sc_app::sink::Sink;
use sc_app::stream::StreamListener;
use sc_app::stream::file::StreamWriter;

pub use convert::{from_tcl, knob_from_tcl, to_tcl};
pub use coverage::{CONSTRUCTS, OURS, refused, row};
pub use craft_tclcore::{
    DEFAULT_MAX_DEPTH, INVENTORY, MOLT_REV, MOLT_VERSION, OutOfRange, STACK_BYTES, VERSIONS,
    float_text,
};
/// The commands of flow scripts that are not commands of the registry or of the interpreter.
pub use dispatch::NAMES as SCRIPT_COMMANDS;

/// The name of the front end, as `script.json` records it.
pub const NAME: &str = "tcl";

/// The limits of the Tcl front end, besides the core's call limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TclLimits {
    /// The deepest nesting of commands (`APP1319`): procedure calls, bodies and command
    /// substitutions each add one.
    pub max_depth: usize,
}

impl Default for TclLimits {
    fn default() -> Self {
        TclLimits {
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }
}

/// The stack a script used, measured by the dispatch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StackUse {
    /// The deepest nesting of commands.
    pub depth: usize,
    /// The bytes of stack between the first command and the deepest one.
    pub bytes: usize,
}

/// The Tcl front end.
#[derive(Debug, Default)]
pub struct Tcl {
    /// The limits.
    pub limits: TclLimits,
    /// The stack the last script used.
    pub used: StackUse,
}

/// The name and the version recorded for a run: the interpreter with its version and rev.
#[must_use]
pub fn info() -> FrontEndInfo {
    FrontEndInfo {
        name: NAME.to_owned(),
        version: format!("molt-forked {MOLT_VERSION} rev {MOLT_REV}"),
    }
}

impl FrontEnd for Tcl {
    fn info(&self) -> FrontEndInfo {
        info()
    }

    fn run(&mut self, run: ScriptRun) -> (ScriptRun, Result<(), ScriptError>) {
        let (run, result, used) = dispatch::evaluate(run, self.limits);
        self.used = used;
        (run, result)
    }
}

/// Runs the Tcl script of `inv` on a thread of its own with a stack of [`STACK_BYTES`], so the
/// recursion limit holds on every platform and in tests. `extra` makes the extra sinks on that
/// thread. Returns the report and the stack the script used.
///
/// # Errors
/// `IO0002` if the thread cannot be started; the errors of `sc_app::script::execute_script`.
pub fn execute(
    reg: Arc<Registry>,
    inv: ScriptInvocation,
    extra: impl FnOnce() -> Vec<Box<dyn Sink>> + Send + 'static,
    live: Vec<Arc<dyn StreamListener>>,
    cancel: CancelHandle,
    limits: TclLimits,
) -> Result<(ScriptReport, StackUse), Diagnostic> {
    execute_with(reg, inv, extra, live, cancel, limits, |_| {})
}

/// [`execute`] that calls `opened` on the script thread with the writer of `stream.jsonl`
/// once the run is open and before the script starts.
///
/// # Errors
/// As [`execute`].
pub fn execute_with(
    reg: Arc<Registry>,
    inv: ScriptInvocation,
    extra: impl FnOnce() -> Vec<Box<dyn Sink>> + Send + 'static,
    live: Vec<Arc<dyn StreamListener>>,
    cancel: CancelHandle,
    limits: TclLimits,
    opened: impl FnOnce(Option<Arc<StreamWriter>>) + Send + 'static,
) -> Result<(ScriptReport, StackUse), Diagnostic> {
    let started = craft_tclcore::run_on_stack(STACK_BYTES, move || {
        let mut front = Tcl {
            limits,
            used: StackUse::default(),
        };
        execute_script_with(reg, inv, &mut front, extra(), live, cancel, opened)
            .map(|r| (r, front.used))
    });
    started.map_err(|e| {
        Diagnostic::new(
            craft_format::IO0002,
            format!("cannot start the thread of the Tcl interpreter: {e}"),
        )
    })?
}
