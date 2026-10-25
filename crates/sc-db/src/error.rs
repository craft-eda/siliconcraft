//! Database errors and their diagnostics.

use sc_api::diag::{Code, Diagnostic, Location, ObjRef};

/// Why a database call failed. A failing call has no effect.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum DbError {
    /// The object was deleted.
    #[error("{0:?} is deleted")]
    Dead(ObjRef),
    /// The object ID is past the end of its table.
    #[error("{0:?} is out of range")]
    OutOfRange(ObjRef),
    /// A bulk column has the wrong number of rows.
    #[error("column has {got} rows, expected {expected}")]
    LengthMismatch {
        /// The row count the table has.
        expected: u32,
        /// The row count given.
        got: u32,
    },
    /// The undo history is empty.
    #[error("nothing to undo")]
    NothingToUndo,
    /// The redo history is empty.
    #[error("nothing to redo")]
    NothingToRedo,
    /// A generation tag does not match the current one.
    #[error("stale ID: generation {got}, expected {expected}")]
    StaleId {
        /// The current generation.
        expected: u32,
        /// The generation on the ID.
        got: u32,
    },
}

impl From<DbError> for Diagnostic {
    fn from(e: DbError) -> Self {
        let code = match e {
            DbError::Dead(_) => "DB0001",
            DbError::OutOfRange(_) => "DB0002",
            DbError::LengthMismatch { .. } => "DB0003",
            DbError::NothingToUndo => "DB0004",
            DbError::NothingToRedo => "DB0005",
            DbError::StaleId { .. } => "DB0006",
        };
        let d = Diagnostic::error(Code::new(code), e.to_string());
        match e {
            DbError::Dead(obj) | DbError::OutOfRange(obj) => {
                d.at(Location::Object { obj, at: None })
            }
            _ => d,
        }
    }
}
