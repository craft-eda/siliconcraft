//! The diagnostic codes of the waveform reader (`WAV01xx`).

use sc_api::diag::{Code, CodeInfo};

/// Waveform file cannot be read.
pub const WAV0101: Code = Code::error("WAV0101");
/// Waveform format not supported.
pub const WAV0102: Code = Code::error("WAV0102");
/// Waveform header not valid.
pub const WAV0103: Code = Code::error("WAV0103");
/// Waveform values not valid.
pub const WAV0104: Code = Code::error("WAV0104");
/// Waveform reader failed on the file.
pub const WAV0105: Code = Code::error("WAV0105");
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
/// Time stamps go back.
pub const WAV0125: Code = Code::warning("WAV0125");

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
        summary: "waveform header not valid",
        explanation: "The header (the declarations before the first value) could not be read. The message gives the reason of the reader. The header of a VCD ends at `$enddefinitions`; an FST has its hierarchy in a block of its own. Severity: error.",
    },
    CodeInfo {
        code: WAV0104,
        summary: "waveform values not valid",
        explanation: "A value, a time stamp or a block of the trace could not be read. The message gives the reason of the reader and the first signals of the pass that failed. The file may be truncated or written by a tool that does not follow the format. Severity: error.",
    },
    CodeInfo {
        code: WAV0105,
        summary: "waveform reader failed on the file",
        explanation: "The library that reads the trace stopped on the file with a failure it does not report as an error. The result of that read is dropped. The message gives the stage and the text of the failure. Report the file. Severity: error.",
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
        explanation: "A value of the trace is one of the other states of a nine state signal (`h`, `u`, `w`, `l`, `-`). It is counted as X time, and a change to or from it as a transition through X. The message gives how many values and the first signal. Severity: warning.",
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
        explanation: "Some bits have no value for the first part of the window, because the trace gives their first value later. That time is reported as time without a value, not as 0, 1, X or Z. The message gives how many bits and the first names. Severity: note.",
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
        explanation: "The last time stamp of a VCD could not be found in the end of the file, so the end of the trace is the time of its last change, and a window without an end stops there. Time after the last change is not counted. Severity: warning.",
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
        explanation: "The last line of a VCD is a vector or real value that has no identifier after it, so the file was cut. The reader drops that value. The values before it are counted. Severity: warning.",
    },
    CodeInfo {
        code: WAV0125,
        summary: "time stamps go back",
        explanation: "A VCD has a time stamp lower than an earlier one. The reader library drops every change under such a stamp, so those changes are not counted. The message gives how many stamps and the first. Fix the tool that wrote the file. Severity: warning.",
    },
];
