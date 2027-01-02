//! The Tcl commands of the sandbox: every command of the Tcl 8.6 command list that does not
//! depend on the caller, classified.
//!
//! A `Supported` row is a command of the interpreter's command table (molt-forked with its
//! `full` profile); an `Error` row is refused by name before it runs. Flow scripts add rows for
//! the commands they implement themselves (`craft-tcl`). A test checks the table against the
//! command table of the interpreter.

use craft_api::construct_table;
use craft_api::coverage::{Construct, Support};

/// The context of every row: a command.
pub(crate) const COMMAND: &str = "command";

/// The inventory: the commands of the Tcl 8.6 manual.
pub const INVENTORY: &str = include_str!("../data/tcl86-commands.tsv");

/// The versions the inventory cites.
pub const VERSIONS: &[&str] = &["8.6"];

/// The commands of the interpreter that write to the host or read its files: the plain sandbox
/// refuses them, a caller that provides its own version (`craft-tcl`) gives them rows of its own.
pub const HOST_OUTPUT: &[&str] = &["parray", "puts", "source"];

/// The file commands that are not commands of the interpreter and that a caller may provide in
/// a bounded form of its own (`craft-tcl` gives `glob` a row of flow scripts). The plain sandbox
/// refuses them as host services.
pub const HOST_FILES: &[&str] = &["glob"];

/// The loops of the interpreter, which a caller may replace by its own (`craft-tcl` stops them at a
/// cancel). The plain sandbox runs them as they are.
pub const LOOPS: &[&str] = &["for", "while"];

/// How the sandbox treats each Tcl command that does not depend on the caller: the commands of
/// the interpreter it runs as they are, and the commands it refuses. The rows of [`HOST_OUTPUT`]
/// and [`LOOPS`] and of [`HOST_FILES`] are the caller's (flow scripts give them their own rows).
pub const TCL_COMMANDS: &[Construct] = construct_table! {
    Supported(COMMAND, "";
        "append", "apply", "array", "break", "catch", "concat", "continue", "dict", "error",
        "eval", "expr", "foreach", "global", "if", "incr", "join", "lappend", "lassign",
        "lindex", "linsert", "list", "llength", "lmap", "lrange", "lrepeat", "lreplace",
        "lreverse", "proc", "rename", "return", "set", "split", "string", "subst", "switch",
        "throw", "try", "unset", "uplevel", "upvar");
    Supported(COMMAND, "`info level`, `info frame` and `info script` are not in the interpreter";
        "info");
    Error(COMMAND, "files and channels are a host service";
        "cd", "chan", "close", "eof", "fblocked", "fconfigure", "fcopy", "file", "flush",
        "gets", "open", "pwd", "read", "seek", "socket", "tell");
    Error(COMMAND, "processes are a host service";
        "exec", "exit", "pid");
    Error(COMMAND, "the clock is a host service and makes runs differ";
        "clock", "time");
    Error(COMMAND, "the event loop is a host service";
        "after", "bgerror", "fileevent", "update", "vwait");
    Error(COMMAND, "loading code and packages is a host service";
        "auto_execok", "auto_import", "auto_load", "auto_mkindex", "auto_qualify",
        "auto_reset", "load", "package", "pkg::create", "pkg_mkIndex", "tcl_findLibrary",
        "tm", "unknown", "unload");
    Error(COMMAND, "a package, and `package` is off";
        "dde", "http", "msgcat", "platform", "platform::shell", "registry", "safe",
        "tcltest");
    Error(COMMAND, "child interpreters are a host service";
        "interp");
    Error(COMMAND, "not in the interpreter";
        "binary", "coroutine", "encoding", "format", "history", "lsearch", "lset", "lsort",
        "my", "namespace", "next", "nextto", "oo::class", "oo::copy", "oo::define",
        "oo::objdefine", "oo::object", "regexp", "regsub", "scan", "self", "tailcall",
        "tcl::prefix", "tcl_endOfWord", "tcl_startOfNextWord", "tcl_startOfPreviousWord",
        "tcl_wordBreakAfter", "tcl_wordBreakBefore", "trace", "variable", "yield", "yieldto",
        "zlib");
    Error(COMMAND, "not commands in the interpreter; the functions and operators work inside `expr`";
        "tcl::mathfunc::*", "tcl::mathop::*");
    Error(COMMAND, "a test command of the interpreter, not Tcl";
        "assert_eq");
};

/// The row of the command `name` in [`TCL_COMMANDS`], if the table has one.
#[must_use]
pub fn row(name: &str) -> Option<&'static Construct> {
    TCL_COMMANDS.iter().find(|c| c.name == name).or_else(|| {
        TCL_COMMANDS.iter().find(|c| {
            c.name
                .strip_suffix('*')
                .is_some_and(|p| name.starts_with(p))
        })
    })
}

/// True if the plain sandbox refuses the command `name`: an `Error` row, or a command of
/// [`HOST_OUTPUT`] or [`HOST_FILES`].
#[must_use]
pub fn is_host_service(name: &str) -> bool {
    HOST_OUTPUT.contains(&name)
        || HOST_FILES.contains(&name)
        || row(name).is_some_and(|r| r.support == Support::Error)
}
