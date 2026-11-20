//! The diagnostic codes of the waveform reader (`WAV01xx`).

use sc_api::diag::{Code, CodeInfo};

/// Waveform file cannot be read.
pub const WAV0101: Code = Code::error("WAV0101");
/// Waveform format not supported.
pub const WAV0102: Code = Code::error("WAV0102");
/// FST header not valid.
pub const WAV0103: Code = Code::error("WAV0103");
/// FST values not valid.
pub const WAV0104: Code = Code::error("WAV0104");
// `WAV0105` (the library of the FST reader stopped on a file) and `WAV0125` (time stamps go
// back, a warning of the library) are retired and never reused: the FST reader of
// `third-party/fst-reader` reports every fault as an error, so no call is guarded, and time
// stamps that go back are the error `WAV0137`.
/// Timescale missing.
pub const WAV0106: Code = Code::warning("WAV0106");
/// Timescale unit not known.
pub const WAV0107: Code = Code::warning("WAV0107");
/// Real variables not counted.
pub const WAV0108: Code = Code::warning("WAV0108");
/// String variables not counted.
pub const WAV0109: Code = Code::warning("WAV0109");
/// Event variables not counted.
pub const WAV0110: Code = Code::warning("WAV0110");
/// True for the codes that count the variables of a kind the activity does not count
/// ([`WAV0108`], [`WAV0109`], [`WAV0110`]).
#[must_use]
pub fn is_uncounted_kind(code: &Code) -> bool {
    [&WAV0108, &WAV0109, &WAV0110]
        .iter()
        .any(|c| c.as_str() == code.as_str())
}
/// Value outside 0, 1, X and Z counted as X.
pub const WAV0111: Code = Code::warning("WAV0111");
/// Vector range missing or not matching its width.
pub const WAV0112: Code = Code::note("WAV0112");
/// Window begins after it ends.
pub const WAV0113: Code = Code::error("WAV0113");
/// Window ends after the end of the file.
pub const WAV0114: Code = Code::warning("WAV0114");
/// Window begins at or after the end of the file.
pub const WAV0115: Code = Code::warning("WAV0115");
/// Bits without a value for part of the window.
pub const WAV0116: Code = Code::note("WAV0116");
/// Scope not found.
pub const WAV0117: Code = Code::error("WAV0117");
/// Variable not in the trace.
pub const WAV0118: Code = Code::error("WAV0118");
/// Last time of the trace not found.
pub const WAV0119: Code = Code::warning("WAV0119");
/// Clock changes through X or Z.
pub const WAV0120: Code = Code::warning("WAV0120");
/// Clock not usable.
pub const WAV0121: Code = Code::error("WAV0121");
/// Samples with X, Z or no value.
pub const WAV0122: Code = Code::warning("WAV0122");
/// Value of another kind than its variable.
pub const WAV0123: Code = Code::error("WAV0123");
/// File ends inside a value.
pub const WAV0124: Code = Code::warning("WAV0124");
/// Variable declaration not valid.
pub const WAV0126: Code = Code::error("WAV0126");
/// Variable type not known.
pub const WAV0127: Code = Code::error("WAV0127");
/// Scope declaration not valid.
pub const WAV0128: Code = Code::error("WAV0128");
/// Timescale given more than once.
pub const WAV0129: Code = Code::warning("WAV0129");
/// Timescale factor not 1, 10 or 100.
pub const WAV0130: Code = Code::warning("WAV0130");
/// Type word of a later standard read in its general form.
pub const WAV0131: Code = Code::note("WAV0131");
/// Word not allowed at this place.
pub const WAV0132: Code = Code::error("WAV0132");
/// Command not closed.
pub const WAV0133: Code = Code::error("WAV0133");
/// Time stamp not valid.
pub const WAV0134: Code = Code::error("WAV0134");
/// Value change not valid.
pub const WAV0135: Code = Code::error("WAV0135");
/// Value wider than its variable.
pub const WAV0136: Code = Code::error("WAV0136");
/// Time stamps go back.
pub const WAV0137: Code = Code::error("WAV0137");
/// Value changes of identifier codes that no variable declares.
pub const WAV0138: Code = Code::warning("WAV0138");
/// Dump off periods are unset time.
pub const WAV0139: Code = Code::note("WAV0139");
/// Extended VCD not supported.
pub const WAV0140: Code = Code::error("WAV0140");
/// Limit of the reader exceeded.
pub const WAV0141: Code = Code::error("WAV0141");
/// Resource not available.
pub const WAV0142: Code = Code::error("WAV0142");
/// Identifier code declared with different widths.
pub const WAV0143: Code = Code::error("WAV0143");
/// More errors than listed.
pub const WAV0144: Code = Code::error("WAV0144");
/// More than 2^32 bits selected.
pub const WAV0145: Code = Code::error("WAV0145");
/// FST file cannot be read.
pub const WAV0146: Code = Code::error("WAV0146");
/// FST feature not supported.
pub const WAV0147: Code = Code::error("WAV0147");
/// FST limit exceeded.
pub const WAV0148: Code = Code::error("WAV0148");
/// FST attributes not used.
pub const WAV0149: Code = Code::note("WAV0149");
/// Clock gets its first value at the level of an edge.
pub const WAV0150: Code = Code::warning("WAV0150");
/// FST time zero not 0.
pub const WAV0151: Code = Code::note("WAV0151");
/// Sampling window begins after the end of the file.
pub const WAV0152: Code = Code::warning("WAV0152");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: WAV0101,
        summary: "waveform file cannot be read",
        explanation: "The file could not be opened or read. The message gives the path and the system error. Check the path and the permissions. Severity: error.",
    },
    CodeInfo {
        code: WAV0102,
        summary: "waveform format not supported",
        explanation: "The reader opens VCD and FST files. The file is in another format, or its first bytes are not those of VCD or FST. Convert the file or fix the tool that wrote it. Severity: error.",
    },
    CodeInfo {
        code: WAV0103,
        summary: "FST header not valid",
        explanation: "The blocks of an FST file that describe it (the header, the geometry, the hierarchy, the table of its data sections) could not be read: they are not valid, or the file is cut or incomplete. The message gives the reason. The file is not read through its side file `.fst.hier`. The header faults of a VCD have the codes `WAV0126` to `WAV0133`. Severity: error.",
    },
    CodeInfo {
        code: WAV0104,
        summary: "FST values not valid",
        explanation: "A block of the values of an FST file is not valid, or the file ends inside it. The message gives the reason and the first signal of the pass that failed. The value faults of a VCD have the codes `WAV0134` to `WAV0137`. Severity: error.",
    },
    CodeInfo {
        code: WAV0106,
        summary: "timescale missing",
        explanation: "The file has no `$timescale`. The times are reported in the units of the file, and no conversion to seconds is made. Write the time scale in the trace. Severity: warning.",
    },
    CodeInfo {
        code: WAV0107,
        summary: "timescale unit not known",
        explanation: "The time scale of the file has a unit the reader does not know. The times are reported in the units of the file, and no conversion to seconds is made. Severity: warning.",
    },
    CodeInfo {
        code: WAV0108,
        summary: "real variables not counted",
        explanation: "The trace has variables of type real. Their time and transitions are not counted, as they have no value of 0, 1, X or Z. The message gives how many and the first names. Severity: warning.",
    },
    CodeInfo {
        code: WAV0109,
        summary: "string variables not counted",
        explanation: "The trace has variables that hold strings. They are not counted. The message gives how many and the first names. Severity: warning.",
    },
    CodeInfo {
        code: WAV0110,
        summary: "event variables not counted",
        explanation: "The trace has event variables. An event has no value, so it has no time at a value. They are not counted. The message gives how many and the first names. Severity: warning.",
    },
    CodeInfo {
        code: WAV0111,
        summary: "value outside 0, 1, X and Z counted as X",
        explanation: "A value of the trace is one of the other states of a nine state signal (`h`, `u`, `w`, `l`, `-`, `?`, in either case). It is counted as X time, and a change to or from it as a transition through X. The message gives how many values and the first signal. Severity: warning.",
    },
    CodeInfo {
        code: WAV0112,
        summary: "vector range missing or not matching its width",
        explanation: "A vector of the trace has no range, or a range of another width than its value. Its bits are numbered from 0 at the least significant bit. Severity: note.",
    },
    CodeInfo {
        code: WAV0113,
        summary: "window begins after it ends",
        explanation: "The begin of the window is after its end. Give `begin` not after `end`. Severity: error.",
    },
    CodeInfo {
        code: WAV0114,
        summary: "window ends after the end of the file",
        explanation: "The end of the window is after the last time of the trace. The window ends at the last time. The message gives both times. Severity: warning.",
    },
    CodeInfo {
        code: WAV0115,
        summary: "window begins at or after the end of the file",
        explanation: "The begin of the window is at or after the last time of the trace. The window is empty: no time is counted and no transition is found. Severity: warning.",
    },
    CodeInfo {
        code: WAV0116,
        summary: "bits without a value for part of the window",
        explanation: "Some bits have no value for part of the window: the trace gives their first value later, or the dump was off (`$dumpoff`, a blackout of an FST). That time is reported as time without a value (`unset`), not as 0, 1, X or Z. The message gives how many bits and the first names. Severity: note.",
    },
    CodeInfo {
        code: WAV0117,
        summary: "scope not found",
        explanation: "The scope that was asked for is not in the hierarchy of the trace. The message gives the name. Severity: error.",
    },
    CodeInfo {
        code: WAV0118,
        summary: "variable not in the trace",
        explanation: "A selection names a variable index that the trace does not have. Severity: error.",
    },
    CodeInfo {
        code: WAV0119,
        summary: "last time of the trace not found",
        explanation: "The last time stamp of a VCD could not be found: the last 16 MiB of the file have no line that starts a time stamp, or a scan from each of the first lines that do has an error. The end of the trace is then the last time stamp the read saw, and a window without an end stops there. Time after it is not counted. The message says which. Severity: warning.",
    },
    CodeInfo {
        code: WAV0120,
        summary: "clock changes through X or Z",
        explanation: "The clock of a sampling goes to or from X or Z. Such a change is not an edge. The message gives how many changes. Severity: warning.",
    },
    CodeInfo {
        code: WAV0121,
        summary: "clock not usable",
        explanation: "The clock of a sampling is not a variable of one bit with values, or is not in the trace. The message gives the reason. Severity: error.",
    },
    CodeInfo {
        code: WAV0122,
        summary: "samples with X, Z or no value",
        explanation: "Some sampled values are X, Z or have no value at the edge. They are reported as unknown in their own plane. The message gives how many bits and cycles. Severity: warning.",
    },
    CodeInfo {
        code: WAV0123,
        summary: "value of another kind than its variable",
        explanation: "The reader gave a value that is not a bit vector for a variable that is one. The pass is dropped. Severity: error.",
    },
    CodeInfo {
        code: WAV0124,
        summary: "file ends inside a value",
        explanation: "The file ends after a vector, real or string value that has no identifier code after it, so it was cut. The reader drops that value. The values before it are counted. Severity: warning.",
    },
    CodeInfo {
        code: WAV0126,
        summary: "variable declaration not valid",
        explanation: "A `$var` command of a VCD has the wrong number of fields, a size that is not a decimal number from 1, an identifier code with a character outside `!` to `~`, a name that is not UTF-8 text (it is never read as another name), or a fifth field that is not an index `[i]` or `[msb:lsb]`. The message gives the byte offset and the reason. Severity: error.",
    },
    CodeInfo {
        code: WAV0127,
        summary: "variable type not known",
        explanation: "The type of a `$var` command is neither one of IEEE Std 1364-2005 clause 18 nor one of the types of a later standard that the reader accepts (`WAV0131`). The message gives the word and the byte offset. Severity: error.",
    },
    CodeInfo {
        code: WAV0128,
        summary: "scope declaration not valid",
        explanation: "A `$scope` command has no type or no name, has a name that is not UTF-8 text, has a type that is not known, or a `$upscope` has no open scope to close. The message gives the byte offset and the reason. Severity: error.",
    },
    CodeInfo {
        code: WAV0129,
        summary: "timescale given more than once",
        explanation: "A VCD has more than one `$timescale`. The first is used and the later ones are ignored. The message gives how many were ignored. Severity: warning.",
    },
    CodeInfo {
        code: WAV0130,
        summary: "timescale factor not 1, 10 or 100",
        explanation: "The number of the `$timescale` is not 1, 10 or 100, or is not a number. The times stay in ticks of the file, and no conversion to seconds is made. Severity: warning.",
    },
    CodeInfo {
        code: WAV0131,
        summary: "type word of a later standard read in its general form",
        explanation: "A `$scope` or `$var` has a type word that IEEE Std 1364-2005 does not list but SystemVerilog dumps use. A scope of such a type is read as a scope, a variable of such a type as a bit vector of its size (`string` and `shortreal` as the string and real variables of `WAV0109` and `WAV0108`). The message gives how many and the first words. Severity: note.",
    },
    CodeInfo {
        code: WAV0132,
        summary: "word not allowed at this place",
        explanation: "A word of a VCD is where it cannot be: a `$` word that is no command of clause 18, a declaration command after `$enddefinitions`, a simulation command in the header, `$end` without a command, or text outside a command in the header. The message gives the word and the byte offset. Severity: error.",
    },
    CodeInfo {
        code: WAV0133,
        summary: "command not closed",
        explanation: "The file ends before the `$end` of a command. For a header this means the file has no `$enddefinitions`. The message gives the command. Severity: error.",
    },
    CodeInfo {
        code: WAV0134,
        summary: "time stamp not valid",
        explanation: "A `#` word of the body is not followed by an unsigned decimal integer that fits in 64 bits. A real number such as `#1.5e3` is not a time stamp of IEEE Std 1364-2005. The message gives the word and the byte offset. Severity: error.",
    },
    CodeInfo {
        code: WAV0135,
        summary: "value change not valid",
        explanation: "A word of the body is not a value change of IEEE Std 1364-2005 clause 18: it does not start with 0, 1, x, X, z, Z, b, B, r, R, s, S, or has digits outside 0, 1, x, X, z, Z in a vector, or a value has no identifier code. A word that starts with s or S is a string value and is read as one. The message gives the word and the byte offset. Severity: error.",
    },
    CodeInfo {
        code: WAV0136,
        summary: "value wider than its variable",
        explanation: "A vector value has more digits than the size of the variable with its identifier code. A shorter value is extended on the left as clause 18 says. The message gives the sizes and the byte offset. Severity: error.",
    },
    CodeInfo {
        code: WAV0137,
        summary: "time stamps go back",
        explanation: "A time stamp of a VCD is lower than an earlier one, so the order of the changes is not defined. The message gives the two stamps and the byte offset of the second. Equal stamps are allowed. Severity: error.",
    },
    CodeInfo {
        code: WAV0138,
        summary: "value changes of identifier codes that no variable declares",
        explanation: "The body of a VCD has value changes with identifier codes that no `$var` declares. They are not counted. The message gives how many changes and the first codes. Severity: warning.",
    },
    CodeInfo {
        code: WAV0139,
        summary: "dump off periods are unset time",
        explanation: "The file has `$dumpoff` commands (a VCD) or blackouts (an FST). While the dump is off the file says nothing about the variables: IEEE Std 1364-2005 lists them as X, which means that dumping stopped, not that their values are X. The reader does not read the values of a `$dumpoff` command (in an FST: the changes to X at the time of a blackout that turns the dump off), and the time of the period is unset, like the time before the first value of a bit; it is not X time. The dump off forgets the known value of a bit: the value before the period is not carried over it, and a value that ends the period is no toggle. The message gives the periods and their ticks in the window. Severity: note.",
    },
    CodeInfo {
        code: WAV0140,
        summary: "extended VCD not supported",
        explanation: "The file uses extended VCD (clause 18.3 and 18.4): a `$dumpports` command, `$vcdclose`, a `$var port` or a port value change `p`. The reader reads the four state format only. Severity: error.",
    },
    CodeInfo {
        code: WAV0141,
        summary: "limit of the reader exceeded",
        explanation: "A fixed limit of the reader is exceeded: scopes nested deeper than 256, a variable of more than 1048576 bits, variables of more than 268435456 bits in all (aliases count, as a read gives their bits too), a word longer than the read window of 1 MiB, or a header of more than 2^32 identifier codes. The message names the limit and the byte offset. Severity: error.",
    },
    CodeInfo {
        code: WAV0142,
        summary: "resource not available",
        explanation: "The process could not get the memory it asked for: for the bits or the cells of a read, for the blocks of a sampling, or for a block of an FST file (the size comes from the file). The message gives the size. A size that the file states is checked against the limits first, so a file that is not valid is `WAV0148`. Ask for fewer bits or give the process more. Severity: error.",
    },
    CodeInfo {
        code: WAV0143,
        summary: "identifier code declared with different widths",
        explanation: "Two `$var` commands share an identifier code (they are aliases) but have different sizes or kinds. The message gives the code and both declarations. Severity: error.",
    },
    CodeInfo {
        code: WAV0144,
        summary: "more errors than listed",
        explanation: "The reader lists at most 16 errors of a file; the 17th and later are not listed. The result is an error whatever the later part of the file holds. Severity: error.",
    },
    CodeInfo {
        code: WAV0145,
        summary: "more than 2^32 bits selected",
        explanation: "A sampling selects more than 4294967295 bits in all. A block names a bit by a 32 bit index, so the selection must be cut into calls with fewer bits. The message gives the number of bits. Severity: error.",
    },
    CodeInfo {
        code: WAV0146,
        summary: "FST file cannot be read",
        explanation: "The system failed while the reader read a block of an FST file (an I/O error, not a file that is cut or not valid: those are `WAV0103` and `WAV0104`). The message gives the system error and the path. Check the file and the disk. Severity: error.",
    },
    CodeInfo {
        code: WAV0147,
        summary: "FST feature not supported",
        explanation: "The FST file uses a part of the format that the reader does not read: a file in a gzip wrapper, a gzip header with flags, or a variable of the port type (extended VCD, as `WAV0140`). The message names it. Write the file without it. Severity: error.",
    },
    CodeInfo {
        code: WAV0148,
        summary: "FST limit exceeded",
        explanation: "A size of an FST file is more than the file can hold or more than the reader accepts: a count of signals, time steps or blackouts larger than the bytes that carry it, scopes nested deeper than 256, a variable of more than 1048576 bits, variables of more than 268435456 bits in all (aliases count), or an LZ4 block that states more than 1 GiB of output. The reader checks every size before it allocates. The message names the limit. Severity: error.",
    },
    CodeInfo {
        code: WAV0149,
        summary: "FST attributes not used",
        explanation: "The hierarchy of an FST file has attributes (source locations, comments, enum tables, types of VHDL, pack and array notes). They do not change a value or a name, and the reader does not use them. The message gives how many. Severity: note.",
    },
    CodeInfo {
        code: WAV0150,
        summary: "clock gets its first value at the level of an edge",
        explanation: "The clock of a sampling gets a value from no value inside the window, after the first time of the file or at the first one after the dump was off, and the value is the level an edge of the chosen kind goes to (1 for rising, 0 for falling, either for both). It is no edge, because the level before it is not known, so the first cycle may be missing. A first value at the first time of the file is the initial level and is not counted. The message gives how many times. Severity: warning.",
    },
    CodeInfo {
        code: WAV0151,
        summary: "FST time zero not 0",
        explanation: "The header of an FST file has a time zero other than 0. The times of the file are ticks from the start of the trace, and the reader does not add the offset, so a window and the times of a result are in those ticks. The message gives the offset. Severity: note.",
    },
    CodeInfo {
        code: WAV0152,
        summary: "sampling window begins after the end of the file",
        explanation: "The begin of the window of a sampling is after the last time of the trace, so no edge is sampled and the result has no cycles. The message gives both times. Severity: warning.",
    },
];
