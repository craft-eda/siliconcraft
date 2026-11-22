//! The limits of the sandbox and the thread that carries them.

use molt_forked::{Exception, Value, limits};

/// The default of [`Limits::max_depth`]: Tcl's own default recursion limit
/// (`interp recursionlimit`).
pub const DEFAULT_MAX_DEPTH: usize = 1000;

/// The stack of the thread that runs the interpreter: room for [`DEFAULT_MAX_DEPTH`] nested
/// commands (about 4 KB each, measured) and the interpreter's own recursion limit of
/// [`LEVELS_PER_COMMAND`] levels per command (about 1 KB each), with more than three times
/// that to spare; see the design page `design/platform/flow-scripts`.
pub const STACK_BYTES: usize = 32 << 20;

/// The interpreter's own recursion limit, per nested command: it counts nested evaluations,
/// command substitutions and expression operators, of which a nested command takes up to three
/// in common code (a procedure body, an `if` body, a substitution).
pub const LEVELS_PER_COMMAND: usize = 4;

/// The error code of the nesting limit of commands, as the interpreter's own limits carry theirs.
pub(crate) const DEPTH: &str = "SANDBOX LIMIT DEPTH";

/// The limits of a sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// The deepest nesting of commands: procedure calls, bodies and command substitutions each
    /// add one.
    pub max_depth: usize,
    /// The stack of the thread that runs the interpreter, for [`run_on_stack`].
    pub stack_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_depth: DEFAULT_MAX_DEPTH,
            stack_bytes: STACK_BYTES,
        }
    }
}

impl Limits {
    /// The recursion limit of the interpreter for these limits.
    #[must_use]
    pub const fn recursion_limit(&self) -> usize {
        self.max_depth.saturating_mul(LEVELS_PER_COMMAND)
    }
}

/// A limit of the sandbox that a script reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TclLimitError {
    /// Nesting that needs no command (substitutions, expression operators, brackets in a text):
    /// `MOLT LIMIT NESTING`.
    Nesting,
    /// A value too large to make: `MOLT LIMIT SIZE`.
    Size,
    /// More nested commands than [`Limits::max_depth`].
    Depth,
}

impl TclLimitError {
    /// The limit `ex` is, if it is one.
    #[must_use]
    pub fn of(ex: &Exception) -> Option<TclLimitError> {
        if !ex.is_error() {
            return None;
        }
        match ex.error_code().as_str() {
            limits::NESTING => Some(TclLimitError::Nesting),
            limits::SIZE => Some(TclLimitError::Size),
            DEPTH => Some(TclLimitError::Depth),
            _ => None,
        }
    }

    /// The error code the Tcl error of this limit carries.
    #[must_use]
    pub const fn error_code(self) -> &'static str {
        match self {
            TclLimitError::Nesting => limits::NESTING,
            TclLimitError::Size => limits::SIZE,
            TclLimitError::Depth => DEPTH,
        }
    }

    /// The Tcl error of this limit with `message`.
    #[must_use]
    pub fn exception(self, message: String) -> Exception {
        Exception::molt_err2(Value::from(self.error_code()), Value::from(message))
    }
}

/// Runs `f` (which may borrow from the caller) on a thread of its own with a stack of `stack_bytes`, joins it and gives its result:
/// the limits of the sandbox hold on every platform and in test threads. Build the
/// [`Sandbox`](crate::Sandbox) inside `f`; the interpreter is not `Send`.
///
/// # Errors
/// The thread cannot be started.
///
/// # Panics
/// Resumes a panic of `f` on the caller.
#[allow(
    clippy::disallowed_methods,
    reason = "one thread, joined at once: the order of work does not change"
)]
pub fn run_on_stack<T: Send>(
    stack_bytes: usize,
    f: impl FnOnce() -> T + Send,
) -> Result<T, std::io::Error> {
    // One thread, joined at once: the order of work does not change. A scoped thread, so `f`
    // may borrow from the caller.
    std::thread::scope(|scope| {
        let thread = std::thread::Builder::new()
            .name("tcl".to_owned())
            .stack_size(stack_bytes)
            .spawn_scoped(scope, f)?;
        Ok(thread
            .join()
            .unwrap_or_else(|p| std::panic::resume_unwind(p)))
    })
}
