//! Explicit accepted-command recovery for a serialized database writer.

use crate::Db;
use crate::db::CommandState;

/// Whether recovery retained the source or installed a fresh one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RollbackIdentity {
    /// The same source and generation survived.
    SameSource,
    /// A replaced or compacted database required a fresh source.
    NewSource,
}

/// Why accepted-command recovery could not complete.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CommandRollbackError {
    /// This checkpoint already completed recovery.
    #[error("command checkpoint already resolved")]
    AlreadyResolved,
    /// The next recovery epoch cannot be represented.
    #[error("command rollback epoch exhausted")]
    EpochExhausted,
}

/// An explicit restore capability for one serialized command slot.
///
/// Capture before any command effect. Complete with [`Self::accept`] only after
/// command, policy and save acceptance, or project failure diagnostics and then call
/// [`Self::restore`]. Dropping the token releases its saved owners without rollback.
/// This is not automatic transaction isolation: the caller serializes command dispatch
/// and holds at most one active checkpoint per command.
///
/// Capture clones the full journal, operation payloads and accounting certificates.
/// It uses ordinary engine allocation, outside view-budget admission. Restore can
/// allocate too; neither path promises recovery from physical allocation failure.
#[must_use = "explicitly accept or restore the command checkpoint"]
pub struct CommandCheckpoint {
    saved: Option<CommandState>,
}

impl std::fmt::Debug for CommandCheckpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CommandCheckpoint")
            .field("pending", &self.saved.is_some())
            .finish_non_exhaustive()
    }
}

impl CommandCheckpoint {
    pub(crate) fn new(saved: CommandState) -> Self {
        Self { saved: Some(saved) }
    }

    /// Discard the accepted state after command, policy and save acceptance.
    pub fn accept(self) {}

    /// Restore the accepted design, complete journal and accounting policy.
    ///
    /// The same source and generation retain all live names, ID reservations and
    /// issued epochs. Replacement or compaction reconstructs a fresh source using
    /// accepted names and reservations. Both publish a fresh recovery epoch, restart
    /// the change log and restore the diagnostic base saved at capture. Project command
    /// failure diagnostics before this call. Success consumes the private saved state.
    ///
    /// # Errors
    /// Returns `AlreadyResolved` after recovery or `EpochExhausted` before changing state.
    pub fn restore(&mut self, current: &mut Db) -> Result<RollbackIdentity, CommandRollbackError> {
        current.restore_command_state(&mut self.saved)
    }
}
