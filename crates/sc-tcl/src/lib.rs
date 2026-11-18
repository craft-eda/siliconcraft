//! The Tcl front end of flow scripts.
//!
//! A Tcl flow script runs in `molt-forked`, a Tcl interpreter in Rust with no host services,
//! on the language-neutral core of `sc_app::script`. Each call table entry is a Tcl command of
//! the same name (`place.global -init center -label place`); the core functions
//! (`checkpoint.save`, `checkpoint.load`, `knob`, `source`, `print`) are Tcl commands too, and
//! `puts` writes to the run log. A failed command is a Tcl error with
//! `-errorcode {SC <code> <step path>}`. See the design page `design/platform/flow-scripts`
//! and the coverage page of the Tcl commands.

mod convert;
mod coverage;
mod dispatch;

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_app::Registry;
use sc_app::script::{
    FrontEnd, FrontEndInfo, ScriptError, ScriptInvocation, ScriptReport, ScriptRun, execute_script,
};
use sc_app::session::CancelHandle;
use sc_app::sink::Sink;
use sc_app::stream::StreamListener;

pub use convert::{OutOfRange, float_text, from_tcl, to_tcl};
pub use coverage::{CONSTRUCTS, INVENTORY, OURS, VERSIONS, refused, row};

/// The name of the front end, as `script.json` records it.
pub const NAME: &str = "tcl";

/// The version of molt-forked in `Cargo.lock`.
pub const MOLT_VERSION: &str = "0.6.0";

/// The git rev of molt-forked in `Cargo.lock`.
pub const MOLT_REV: &str = "0c960aebc56218744cb3ba2986bf2fe083050ebc";

/// The default of [`TclLimits::max_depth`]: Tcl's own default recursion limit
/// (`interp recursionlimit`).
pub const DEFAULT_MAX_DEPTH: usize = 1000;

/// The stack of the thread that runs the interpreter: room for [`DEFAULT_MAX_DEPTH`] nested
/// commands (about 4 KB each, measured) and the interpreter's own recursion limit of four
/// levels per command (about 1 KB each), with more than three times that to spare; see the
/// design page.
pub const STACK_BYTES: usize = 32 << 20;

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
    // One thread, joined at once: the order of work does not change.
    let thread = std::thread::Builder::new()
        .name("tcl".to_owned())
        .stack_size(STACK_BYTES)
        .spawn(move || {
            let mut front = Tcl {
                limits,
                used: StackUse::default(),
            };
            execute_script(reg, inv, &mut front, extra(), live, cancel).map(|r| (r, front.used))
        })
        .map_err(|e| {
            Diagnostic::new(
                sc_format::IO0002,
                format!("cannot start the thread of the Tcl interpreter: {e}"),
            )
        })?;
    thread
        .join()
        .unwrap_or_else(|p| std::panic::resume_unwind(p))
}
