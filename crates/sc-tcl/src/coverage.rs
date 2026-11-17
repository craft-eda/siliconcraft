//! The Tcl commands of flow scripts: every command of the Tcl 8.6 command list, classified.
//!
//! A `Supported` row is a command of the interpreter's command table (molt-forked with its
//! `full` profile) or one of ours; an `Error` row gives `APP1318` naming the command. The
//! dispatch reads this table, so the page and the behaviour cannot drift; a test checks the
//! table against the command table of the interpreter.

use sc_api::construct_table;
use sc_api::coverage::{Construct, Support};

/// The context of every row: a command.
pub const COMMAND: &str = "command";

/// The inventory: the commands of the Tcl 8.6 manual.
pub const INVENTORY: &str = include_str!("../data/tcl86-commands.tsv");

/// The versions the inventory cites.
pub const VERSIONS: &[&str] = &["8.6"];

/// The commands flow scripts implement themselves instead of the interpreter.
pub const OURS: &[&str] = &["for", "parray", "puts", "source", "while"];

/// How flow scripts treat each Tcl command.
pub const CONSTRUCTS: &[Construct] = construct_table! {
    Supported(COMMAND, "";
        "append", "apply", "array", "break", "catch", "concat", "continue", "dict", "error",
        "eval", "expr", "foreach", "global", "if", "incr", "join", "lappend", "lassign",
        "lindex", "linsert", "list", "llength", "lmap", "lrange", "lrepeat", "lreplace",
        "lreverse", "proc", "rename", "return", "set", "split", "string", "subst", "switch",
        "throw", "try", "unset", "uplevel", "upvar");
    Supported(COMMAND, "`info level`, `info frame` and `info script` are not in the interpreter";
        "info");
    Supported(COMMAND, "a loop that also stops at a cancel (APP1317)";
        "for", "while");
    Supported(COMMAND, "writes the line to the run log as the note APP1316; only the channels `stdout` and `stderr`";
        "puts");
    Supported(COMMAND, "writes the array to the run log, the names sorted";
        "parray");
    Supported(COMMAND, "reads only under the folder of the script and the library folders (APP1311); a relative path is relative to the sourcing file";
        "source");
    Error(COMMAND, "APP1318: files and channels are a host service";
        "cd", "chan", "close", "eof", "fblocked", "fconfigure", "fcopy", "file", "flush",
        "gets", "glob", "open", "pwd", "read", "seek", "socket", "tell");
    Error(COMMAND, "APP1318: processes are a host service";
        "exec", "exit", "pid");
    Error(COMMAND, "APP1318: the clock is a host service and makes runs differ";
        "clock", "time");
    Error(COMMAND, "APP1318: the event loop is a host service";
        "after", "bgerror", "fileevent", "update", "vwait");
    Error(COMMAND, "APP1318: loading code and packages is a host service";
        "auto_execok", "auto_import", "auto_load", "auto_mkindex", "auto_qualify",
        "auto_reset", "load", "package", "pkg::create", "pkg_mkIndex", "tcl_findLibrary",
        "tm", "unknown", "unload");
    Error(COMMAND, "APP1318: a package, and `package` is off";
        "dde", "http", "msgcat", "platform", "platform::shell", "registry", "safe",
        "tcltest");
    Error(COMMAND, "APP1318: child interpreters are a host service";
        "interp");
    Error(COMMAND, "APP1318: not in the interpreter";
        "binary", "coroutine", "encoding", "format", "history", "lsearch", "lset", "lsort",
        "my", "namespace", "next", "nextto", "oo::class", "oo::copy", "oo::define",
        "oo::objdefine", "oo::object", "regexp", "regsub", "scan", "self", "tailcall",
        "tcl::prefix", "tcl_endOfWord", "tcl_startOfNextWord", "tcl_startOfPreviousWord",
        "tcl_wordBreakAfter", "tcl_wordBreakBefore", "trace", "variable", "yield", "yieldto",
        "zlib");
    Error(COMMAND, "APP1318: not commands in the interpreter; the functions and operators work inside `expr`";
        "tcl::mathfunc::*", "tcl::mathop::*");
    Error(COMMAND, "APP1318: a test command of the interpreter, not Tcl";
        "assert_eq");
};

/// The row of the command `name`, if the table has one.
#[must_use]
pub fn row(name: &str) -> Option<&'static Construct> {
    CONSTRUCTS.iter().find(|c| c.name == name).or_else(|| {
        CONSTRUCTS.iter().find(|c| {
            c.name
                .strip_suffix('*')
                .is_some_and(|p| name.starts_with(p))
        })
    })
}

/// True if flow scripts refuse the Tcl command `name` (`APP1318`).
#[must_use]
pub fn refused(name: &str) -> bool {
    row(name).is_some_and(|r| r.support == Support::Error)
}
