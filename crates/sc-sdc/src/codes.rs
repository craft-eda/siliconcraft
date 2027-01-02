//! Diagnostic codes of the SDC reader and writer (`SDC`).

use craft_api::diag::{Code, CodeInfo};

/// SDC syntax error: an unclosed brace, quote or bracket.
pub const SDC0001: Code = Code::error("SDC0001");
/// An SDC command or option the reader does not support (error).
pub const SDC0002: Code = Code::error("SDC0002");
/// An SDC command or option the reader ignores (note, folded per construct).
pub const SDC0003: Code = Code::note("SDC0003");
/// An SDC command that is not known (error).
pub const SDC0004: Code = Code::error("SDC0004");
/// An SDC value of the wrong type or range.
pub const SDC0005: Code = Code::error("SDC0005");
/// An unknown option of a known command (error).
pub const SDC0006: Code = Code::error("SDC0006");
/// A variable that is not defined.
pub const SDC0007: Code = Code::error("SDC0007");
/// An `expr` that is not numeric, divides by zero or is not finite.
pub const SDC0008: Code = Code::error("SDC0008");
/// SDC nesting, list or expansion limit exceeded.
pub const SDC0009: Code = Code::error("SDC0009");
/// A required SDC argument or option is missing.
pub const SDC0010: Code = Code::error("SDC0010");
/// Two SDC options that exclude each other.
pub const SDC0011: Code = Code::error("SDC0011");
/// An unknown `sdc_version` (warning).
pub const SDC0012: Code = Code::warning("SDC0012");
/// A bracket command that is not an object query or `expr`.
pub const SDC0013: Code = Code::error("SDC0013");
/// An extra or unexpected SDC argument.
pub const SDC0014: Code = Code::error("SDC0014");
/// A command the reader skips although skipping it can make timing optimistic (warning).
pub const SDC0015: Code = Code::warning("SDC0015");
/// An object that cannot be resolved relative to the current instance (error).
pub const SDC0016: Code = Code::error("SDC0016");
/// A name that depends on a hierarchy separator the model cannot hold (error).
pub const SDC0017: Code = Code::error("SDC0017");
/// The size of a collection that is not known when the file is read (error).
pub const SDC0018: Code = Code::error("SDC0018");
/// A `set_driving_cell` library cell that the loaded libraries do not have (warning).
pub const SDC0019: Code = Code::warning("SDC0019");
/// A `set_case_analysis` value that is not 0 or 1.
pub const SDC0020: Code = Code::error("SDC0020");
/// `-reference_pin` of an I/O delay together with a latency inclusion flag (error).
pub const SDC0021: Code = Code::error("SDC0021");
/// An SDC option written as the start of its name, read as the whole option (note).
pub const SDC0022: Code = Code::note("SDC0022");
/// An SDC flag given more than once, read as given once (note).
pub const SDC0023: Code = Code::note("SDC0023");
/// An SDC command that the flow leaves out (warning).
pub const SDC0024: Code = Code::warning("SDC0024");
/// A skip of the flow whose line is not the start of a command (error).
pub const SDC0025: Code = Code::error("SDC0025");
/// An option of a command that starts the names of several options (error).
pub const SDC0026: Code = Code::error("SDC0026");
/// A skip of the flow that names a file that is not read (error).
pub const SDC0027: Code = Code::error("SDC0027");
/// The SDC writer leaves out a constraint that has no SDC command (warning).
pub const SDC0028: Code = Code::warning("SDC0028");
/// The SDC writer leaves out a declaration of the flow (note).
pub const SDC0029: Code = Code::note("SDC0029");
/// The SDC writer cannot write a name, pattern or text (error).
pub const SDC0030: Code = Code::error("SDC0030");
/// The SDC writer cannot write a number that is not finite (error).
pub const SDC0031: Code = Code::error("SDC0031");
/// The SDC writer cannot write a command that lacks a part SDC needs (error).
pub const SDC0032: Code = Code::error("SDC0032");
/// `set_clock_gating_check` skipped: no gating check is done, so its margins are not applied (warning).
pub const SDC0033: Code = Code::warning("SDC0033");
/// `set_wire_load_mode` skipped: no wire load model is applied, so the mode selects nothing (note).
pub const SDC0034: Code = Code::note("SDC0034");

/// Every code of this crate, in code order.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SDC0001,
        summary: "SDC syntax error",
        explanation: "The SDC text breaks the syntax: an unclosed brace, quote or bracket, \
                      text after a closing brace or quote, a file that is not valid UTF-8, or a \
                      backslash escape the reader does not support: `\\a`, `\\b`, `\\f`, `\\v`, \
                      `\\x`, `\\u`, `\\U` and octal escapes, which Tcl turns into other \
                      characters. The location is the byte range of the problem. Severity: \
                      error.",
    },
    CodeInfo {
        code: SDC0002,
        summary: "SDC command or option not supported",
        explanation: "The SDC file uses a command or option that the reader knows and does \
                      not support, such as an object query, `list`, `expr`, `sizeof_collection` or `add_to_collection` used as a command, a `list` element with an unbalanced brace or a backslash, or an option \
                      whose result would make timing optimistic, or a variable with a namespace \
                      (`$::x`, `$ns::x`). The message names it. Severity: error.",
    },
    CodeInfo {
        code: SDC0003,
        summary: "SDC command or option ignored",
        explanation: "The SDC file uses a command or option the reader accepts and skips \
                      because it cannot make timing results optimistic: it does not change timing \
                      (`-quiet`, `-comment`), its gap only makes results pessimistic, or it is a \
                      limit that is not a timing check, such as a design rule, area or power \
                      limit. The note says which. A skipped command that can \
                      make results optimistic is `SDC0015`. One note per command or option, at \
                      its first use, with the number of uses in the message and in the payload \
                      `count`. Severity: note.",
    },
    CodeInfo {
        code: SDC0004,
        summary: "unknown SDC command",
        explanation: "The SDC file uses a command the reader does not know. An unknown \
                      command could change timing, so it is an error. Check the spelling. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0005,
        summary: "SDC value of the wrong type or range",
        explanation: "A value is not what the command or option needs: an object query where \
                      text fits, a hierarchy separator that is not one of the six SDC lists, an instance name for `current_instance` with a wildcard or an empty level, text mixed with queries in a `list`, a query used as a pattern, a query that is not `get_clocks` \
                      or that carries flags where clock names are needed, a name that is not \
                      text, or a number outside what the option takes (finite, sign, \
                      bounds, whole number, a list of the wrong shape or a unit that is not \
                      known). The message names the argument. Severity: error.",
    },
    CodeInfo {
        code: SDC0006,
        summary: "unknown option of a known command",
        explanation: "A command the reader knows has an option that it does not list, such as \
                      an unknown option of `create_clock` or of an object query such as \
                      `get_ports`. An option that several options start with is `SDC0026`. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0007,
        summary: "SDC variable not defined",
        explanation: "A `$name` or `${name}` names a variable that no earlier `set` defined. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0008,
        summary: "SDC expression is not a finite number",
        explanation: "An `expr` or the condition of an `if` has an operand that is not a plain \
                      decimal number (optional sign, digits with at most one `.`, an optional \
                      exponent, at most 64 bytes; `0x10`, `Inf`, a string or a word such as \
                      `yes` is refused, never compared as a string), an integer with a leading \
                      zero (Tcl reads it as octal), a division by zero, a division of two \
                      integers whose quotient is not whole (Tcl truncates; write `10.0/4`), a \
                      result that is not finite, such as `1e999`, or text after an operand. \
                      Only numbers, `$name` and `[command]` operands (in the braced condition \
                      of an `if`), unary `+ - !`, binary `+ - * /`, the comparisons \
                      `< <= > >= == !=`, `&&`, `||` and parentheses are accepted. Severity: \
                      error.",
    },
    CodeInfo {
        code: SDC0009,
        summary: "SDC limit exceeded",
        explanation: "Brackets, braces or parentheses are nested deeper than the limit of \
                      64, a list has more than 1048576 \
                      elements, a file copies more than 64 MiB out of variables in total, or \
                      the sizes of collections need more than 67108864 pattern matching \
                      steps. Severity: error.",
    },
    CodeInfo {
        code: SDC0010,
        summary: "SDC required argument or option missing",
        explanation: "A command or option is missing something it requires, such as the \
                      pattern of `get_ports`, the value of `-clock`, a clock name list that \
                      is empty, the value of `set`, the separator of `set_hierarchy_separator` or `-hsc`, `-name` with `-add`, or the clock of an \
                      I/O delay. The message names it. Severity: \
                      error.",
    },
    CodeInfo {
        code: SDC0011,
        summary: "SDC options exclude each other",
        explanation: "Two options of one command, or an option and an argument, cannot be \
                      used together, such as `-cells` and `-data_pins` on `all_registers`. The \
                      message names both. Severity: error.",
    },
    CodeInfo {
        code: SDC0012,
        summary: "unknown SDC version",
        explanation: "`set sdc_version` names a version outside 1.1 to 2.2. The reader goes \
                      on as if the version were 2.2. Severity: warning.",
    },
    CodeInfo {
        code: SDC0013,
        summary: "bracket command not allowed in SDC",
        explanation: "A bracket holds something other than one object query (`get_ports`, \
                      `get_pins`, `get_cells`, `get_nets`, `get_clocks`, `all_inputs`, \
                      `all_outputs`, `all_registers`), `list`, `expr`, `sizeof_collection` or \
                      `add_to_collection`. Tcl commands such as `foreach`, \
                      `lindex` or `proc` are not supported. An empty bracket, or a bracket \
                      with more than one command, is an error too. Severity: error.",
    },
    CodeInfo {
        code: SDC0014,
        summary: "SDC unexpected argument",
        explanation: "A command or option has an argument it does not take, such as a pattern \
                      for `all_inputs`, a third word for `set`, a second instance for `current_instance`, or an option that is given twice. The \
                      message names it. Severity: error.",
    },
    CodeInfo {
        code: SDC0015,
        summary: "command not supported yet; timing may be optimistic",
        explanation: "The SDC file uses a command the reader skips, and skipping it can make \
                      timing results optimistic, because the command would add a constraint or \
                      change a model that the timing does not apply yet. The message says what \
                      is not applied or not done. One warning per command, at its first use, with the number \
                      of uses in the message and in the payload `count`. Severity: warning.",
    },
    CodeInfo {
        code: SDC0016,
        summary: "SDC object cannot be resolved relative to the current instance",
        explanation: "`current_instance` names an instance below the top, and an object in the \
                      file would be resolved relative to it, but the reader cannot express that \
                      for this object: a port or clock query, `all_inputs`, `all_outputs` or \
                      `all_registers`, `current_design`, a bare name whose kind is not known when it is read, a \
                      `-regexp`, `-nocase` or `-hierarchical` query, or a pattern that begins with \
                      the hierarchy separator. The constraint model holds no current instance, \
                      so the reader rewrites names of cells, pins and nets to start at the top \
                      and rejects the rest instead of reading them as top level objects. Use \
                      `current_instance` with no argument first, or write the full path. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0017,
        summary: "SDC name depends on a hierarchy separator the model cannot hold",
        explanation: "`set_hierarchy_separator` or `-hsc` made a character other than `/` the \
                      hierarchy separator, and a name or pattern cannot be rewritten to the \
                      model's form, which splits levels at `/`: it contains a `/`, which would \
                      then be part of a level name, or a backslash, which may escape the separator, or \
                      it is a `-regexp` pattern, or it is a bare name, port or clock name that \
                      contains the separator. The reader refuses it \
                      instead of guessing where the levels split. Write the name with the default \
                      separator. Severity: error.",
    },
    CodeInfo {
        code: SDC0018,
        summary: "size of a collection not known when the file is read",
        explanation: "`sizeof_collection` needs a number while the file is read, and the \
                      reader cannot give one: the collection holds cells, pins, nets, clocks \
                      or registers, or a `-regexp`, `-nocase` or `-hierarchical` query, or it \
                      is a `get_ports`, `all_inputs` or `all_outputs` query and the caller gave \
                      no list of the top module ports, or it holds a bare name, or two parts of the collection name the \
                      same port, so the size depends on how duplicates are counted. Write the \
                      condition without the size, or name each port once. Severity: error.",
    },
    CodeInfo {
        code: SDC0019,
        summary: "driving cell not found in the libraries the command names",
        explanation: "`set_driving_cell -lib_cell` names a library cell that no loaded library \
                      has, or that is not in the library `-library` names. The command is \
                      stored as written. It is a warning because only the timer uses a \
                      driving cell, and it gives `TIM0205` (error) when it resolves the \
                      command; flows that never time, such as synthesis, read the file \
                      unchanged. With no library loaded nothing is checked. The message names \
                      the file, the line and the cell. Correct the name, or use the library \
                      the file is written for. Severity: warning.",
    },
    CodeInfo {
        code: SDC0020,
        summary: "set_case_analysis value that is not 0 or 1",
        explanation: "`set_case_analysis` takes 0, 1, `rising` or `falling` in SDC 2.2. The \
                      reader stores a constant, so `rising`, `falling` and any other text are \
                      refused: an edge is not a constant, and dropping the command would time \
                      paths that the file makes false. The message names the value. Use 0 or \
                      1. Severity: error.",
    },
    CodeInfo {
        code: SDC0021,
        summary: "reference pin with a latency inclusion flag",
        explanation: "`set_input_delay` or `set_output_delay` has `-reference_pin` and also \
                      `-source_latency_included` or `-network_latency_included`. The delay \
                      then counts from the clock arrival at the pin, which already says \
                      what latency is in it, so the flag has no meaning; another tool \
                      ignores the flag with a warning and the result would differ from the \
                      file's intent. The message names the flag. Use one or the other. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0022,
        summary: "SDC option written as the start of its name",
        explanation: "The SDC file writes an option as the first letters of its name, such as \
                      `-async` for `-asynchronous`, and no other option of the command starts \
                      with those letters, so the reader reads the whole option. The note names \
                      the text, the option and the command. An option that several options \
                      start with is `SDC0006`. Write the whole name to remove the note. \
                      Severity: note.",
    },
    CodeInfo {
        code: SDC0023,
        summary: "SDC flag given more than once",
        explanation: "The SDC file gives a flag, an option without a value, twice in one \
                      command. A flag that is given again says the same as before, so the \
                      reader reads it once. The note names the flag and the command. An \
                      option with a value that is given twice is `SDC0014`. Severity: note.",
    },
    CodeInfo {
        code: SDC0024,
        summary: "SDC command left out by the flow",
        explanation: "The flow that reads the file names a command of it, by file and line, \
                      that is not read: the file stays as the upstream wrote it and the \
                      command has no effect. The message gives the line and the reason of the \
                      flow. It is a warning because the constraint is missing from the \
                      timing. Remove the skip when the reader or the design can handle the \
                      command. Severity: warning.",
    },
    CodeInfo {
        code: SDC0026,
        summary: "SDC option written as the start of several options",
        explanation: "The SDC file writes an option as the first letters of its name, and \
                      more than one option of the command starts with those letters, so the \
                      reader cannot tell which one is meant. The message names the text and \
                      the options. Write the whole name. An option that only one option \
                      starts with is read as that option (`SDC0022`). Severity: error.",
    },
    CodeInfo {
        code: SDC0027,
        summary: "skip of the flow that names a file that is not read",
        explanation: "The flow names a file of an SDC list to leave a command out of, and the \
                      flow does not read that file. Nothing is skipped, so the skip would \
                      hide a change of the file list. The message gives the file, the line and \
                      the reason. Correct the file name or remove the skip. Severity: error.",
    },
    CodeInfo {
        code: SDC0028,
        summary: "constraint with no SDC command left out of the written file",
        explanation: "The constraints hold a setting that is not an SDC command (the latency \
                      of a clock at the ports, set by `timing.set_io_latency`), so the \
                      written SDC file does not have it and a tool that reads the file times \
                      the design differently from this tool. The message gives the number of \
                      such settings and the first. Severity: warning.",
    },
    CodeInfo {
        code: SDC0029,
        summary: "declaration of the flow left out of the written SDC file",
        explanation: "The constraints hold declarations of the flow that name objects the \
                      netlist cannot have (`unresolved` of `io.read_sdc`). They are not SDC \
                      commands and change no timing, so the written file does not have them. \
                      The message gives their number. Severity: note.",
    },
    CodeInfo {
        code: SDC0030,
        summary: "SDC name or text cannot be written",
        explanation: "A name, pattern or text of a constraint cannot be written so that it \
                      reads back as itself: it has a backslash or an unbalanced brace (which \
                      the reader does not unescape), starts with a dash (it would read as an \
                      option), or, in a list of mixed names and queries, has a character that \
                      needs quoting. The message names the text. Severity: error.",
    },
    CodeInfo {
        code: SDC0031,
        summary: "SDC number is not finite",
        explanation: "A value of a constraint is not a finite number, so no SDC text reads \
                      back as it. The message names the command. Severity: error.",
    },
    CodeInfo {
        code: SDC0032,
        summary: "constraint lacks a part SDC needs",
        explanation: "The constraint cannot be written as an SDC command that reads back as \
                      itself: an input or output delay without a clock, an exception with a \
                      transition at its end point and no end point, or a list of `-through` \
                      transitions that does not match the list. The message names the command \
                      and the part. Severity: error.",
    },
    CodeInfo {
        code: SDC0033,
        summary: "clock gating check margins not applied",
        explanation: "The SDC file uses `set_clock_gating_check`, which sets the setup and hold \
                      margins of the clock gating checks. The timer does not do gating checks \
                      yet, so the command is skipped and no margin is applied. A design with \
                      clock gating cells or gating logic on the clock network is not checked \
                      for the enable arriving in time. One warning per file, at the first use, \
                      with the number of uses in the message and in the payload `count`. \
                      Severity: warning.",
    },
    CodeInfo {
        code: SDC0034,
        summary: "wire load mode ignored",
        explanation: "The SDC file uses `set_wire_load_mode`, which picks how a wire load \
                      model applies to nets that cross the hierarchy (`top`, `enclosed` or \
                      `segmented`). The timer applies no wire load model, and the wire load \
                      commands that name or select a model are errors, so the mode has nothing \
                      to select and the command is skipped. Wire delay comes from the wire \
                      model of the timer. One note per file, at the first use, with the number \
                      of uses in the message and in the payload `count`. Severity: note.",
    },
    CodeInfo {
        code: SDC0025,
        summary: "skip of the flow that matches no command",
        explanation: "The flow names a line of an SDC file to leave out, and no command of \
                      the file starts on that line (the file changed, the line is inside a \
                      command or in a comment, or the command is in a branch that is not \
                      read). Nothing is skipped, so the skip would hide a change of the file. \
                      The message gives the line and the reason. Correct the line. \
                      Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn sdc_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("SDC"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 34);
    }
}
