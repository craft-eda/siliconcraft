//! The Tcl commands of flow scripts: every command of the Tcl 8.6 command list, classified.
//! The rows that do not depend on flow scripts are `craft_tclcore::TCL_COMMANDS`.
//!
//! A `Supported` row is a command of the interpreter's command table (molt-forked with its
//! `full` profile) or one of ours; an `Error` row gives `APP1318` naming the command. The
//! dispatch reads this table, so the page and the behaviour cannot drift; a test checks the
//! table against the command table of the interpreter.

use craft_api::construct_table;
use craft_api::coverage::{Construct, Support};
use craft_tclcore::TCL_COMMANDS;

/// The context of every row: a command.
pub const COMMAND: &str = "command";

/// The commands flow scripts implement themselves instead of the interpreter.
pub const OURS: &[&str] = &["for", "glob", "parray", "puts", "source", "while"];

/// The rows of the commands flow scripts implement themselves.
const FLOW: &[Construct] = construct_table! {
    Supported(COMMAND, "a loop that also stops at a cancel (APP1317)";
        "for", "while");
    Supported(COMMAND, "writes the line to the run log as the note APP1316; only the channels `stdout` and `stderr`";
        "puts");
    Supported(COMMAND, "writes the array to the run log, the names sorted";
        "parray");
    Supported(COMMAND, "reads only under the folder of the script and the library folders (APP1311); a relative path is relative to the sourcing file";
        "source");
    Supported(COMMAND, "reads only under the folder of the script and the library folders (APP1329), links resolved; the options `-nocomplain`, `-directory`, `-types` with `f` and `d`, and `--` (APP1330 for others); `*`, `?` and `\\` in a pattern; the result sorted in byte order, each path once, at most 10000 paths (APP1331); recorded in `script.json`";
        "glob");
};

const LEN: usize = TCL_COMMANDS.len() + FLOW.len();

/// The rows of the sandbox, then those of flow scripts.
const JOINED: [Construct; LEN] = {
    let mut out = [FLOW[0]; LEN];
    let mut i = 0;
    while i < TCL_COMMANDS.len() {
        out[i] = TCL_COMMANDS[i];
        i += 1;
    }
    let mut j = 0;
    while j < FLOW.len() {
        out[i + j] = FLOW[j];
        j += 1;
    }
    out
};

/// How flow scripts treat each Tcl command: the rows of `craft_tclcore::TCL_COMMANDS` and the
/// rows of the commands flow scripts implement themselves.
pub const CONSTRUCTS: &[Construct] = &JOINED;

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
