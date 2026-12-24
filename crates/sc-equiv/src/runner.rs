//! The `Runner` trait: where the pinned tools are.

use std::path::PathBuf;

use sc_api::diag::Diagnostic;

/// An external tool of this slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tool {
    /// The pinned certifaiger. The solver and the proof checker are beside its script.
    Certifaiger,
}

/// Who and what a tool is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolIdentity {
    /// The resolved path.
    pub path: PathBuf,
    /// The version string the tool reports.
    pub version: String,
    /// BLAKE3 of the binary, in hex.
    pub blake3: String,
}

/// Finds external tools.
pub trait Runner: Sync {
    /// Find a tool and identify it.
    ///
    /// # Errors
    ///
    /// `EQV0008` when the tool cannot be found or identified.
    fn identify(&self, tool: Tool) -> Result<ToolIdentity, Diagnostic>;

    /// A solver in this process for the certificate checker, in place of the pinned tools:
    /// for tests that have none. Without a proof checker behind it, it certifies nothing.
    #[cfg(any(test, feature = "testing"))]
    fn solver(&self) -> Option<&dyn sc_equiv_cert::solver::Solver> {
        None
    }
}
