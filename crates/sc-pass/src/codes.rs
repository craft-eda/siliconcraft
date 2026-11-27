//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A value of the analysis manager is out (leased) or half synced and was asked for again.
pub const ANALYSIS_BUSY: Code = Code::error("PAS0001");
/// An analysis returned from its sync behind the epoch of the database.
pub const ANALYSIS_BEHIND: Code = Code::error("PAS0002");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: ANALYSIS_BUSY,
        summary: "analysis asked for while it is leased or half synced",
        explanation: "The analysis manager keeps one value per analysis type. A lease takes the value out for one holder and gives it back at a serial point; until then, and after a sync that failed, the value is not there to read or to lease again. A command asked for the analysis in that state, which is a bug of the command: a lease must be given back before the next request. A debug build stops at the call instead. The message names the analysis. Severity: error.",
    },
    CodeInfo {
        code: ANALYSIS_BEHIND,
        summary: "analysis is behind the database after its sync",
        explanation: "An analysis reported that it is synced to the database, and its own epoch is not the epoch of the database. The manager never serves such a value. The message names the analysis and the two epochs. This is a bug of the analysis. Severity: error.",
    },
];
