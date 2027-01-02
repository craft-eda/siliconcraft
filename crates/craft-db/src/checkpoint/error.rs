//! Checkpoint errors and their diagnostics.

use craft_api::diag::{Code, Diagnostic, FixIt};

/// Code `DB0101`: cannot access checkpoint.
pub const DB0101: Code = Code::error("DB0101");
/// Code `DB0102`: not a checkpoint.
pub const DB0102: Code = Code::error("DB0102");
/// Code `DB0103`: checkpoint has an older schema version.
pub const DB0103: Code = Code::error("DB0103");
/// Code `DB0104`: checkpoint has a newer schema version.
pub const DB0104: Code = Code::error("DB0104");
/// Code `DB0105`: checkpoint chunk is corrupt.
pub const DB0105: Code = Code::error("DB0105");
/// Code `DB0106`: malformed checkpoint.
pub const DB0106: Code = Code::error("DB0106");

/// Code `DB0107`: checkpoint library missing or changed.
pub const DB0107: Code = Code::error("DB0107");
/// Code `DB0108`: checkpoint section has no registered owner.
pub const DB0108: Code = Code::error("DB0108");

/// Why reading or writing a checkpoint failed.
#[derive(thiserror::Error, Debug, Clone, PartialEq, Eq)]
pub enum CheckpointError {
    /// An operating-system call failed.
    #[error("cannot access checkpoint {path}: {message}")]
    Io {
        /// The path involved.
        path: String,
        /// The kind of failure.
        kind: std::io::ErrorKind,
        /// The system message.
        message: String,
    },
    /// The file is not a checkpoint.
    #[error("{path} is not a checkpoint")]
    NotACheckpoint {
        /// The path involved.
        path: String,
    },
    /// The checkpoint has an older schema version than this tool.
    #[error("checkpoint {path} has schema version {found}, this tool reads {current}")]
    OldSchema {
        /// The path involved.
        path: String,
        /// The version in the file.
        found: u32,
        /// The version this tool reads.
        current: u32,
    },
    /// The checkpoint has a newer schema version than this tool.
    #[error(
        "checkpoint {path} has schema version {found}, newer than the {current} this tool reads"
    )]
    NewerSchema {
        /// The path involved.
        path: String,
        /// The version in the file.
        found: u32,
        /// The version this tool reads.
        current: u32,
    },
    /// A hash does not match its bytes.
    #[error("checkpoint section {section} chunk {chunk} is corrupt")]
    Corrupt {
        /// The section name, or `manifest` for the manifest.
        section: String,
        /// The chunk index.
        chunk: u32,
    },
    /// The bytes do not follow the format.
    #[error("malformed checkpoint: {what}")]
    Malformed {
        /// What is wrong.
        what: String,
    },
    /// A library file of the checkpoint is missing, cannot be read or has another digest.
    #[error("{}", library_message(.path, .expected, .found))]
    Library {
        /// The path recorded in the checkpoint, as it was given.
        path: String,
        /// The body digest the checkpoint records.
        expected: [u8; 32],
        /// The body digest of the file now, or `None` when it cannot be read or decoded.
        found: Option<[u8; 32]>,
    },
    /// The file holds a section that is neither a core section nor one of a registered
    /// extension.
    #[error("checkpoint section {section} has no registered owner")]
    UnknownSection {
        /// The section name.
        section: String,
    },
}

#[allow(clippy::ref_option, reason = "thiserror passes the field by reference")]
fn library_message(path: &str, expected: &[u8; 32], found: &Option<[u8; 32]>) -> String {
    let expected = super::hash::blake3_text(*expected);
    match found {
        Some(f) => format!(
            "library {path} has digest {}, the checkpoint records {expected}",
            super::hash::blake3_text(*f)
        ),
        None => {
            format!(
                "library {path} is missing, unreadable or in a layout this sc does not read \
                 (rebuild it with `siliconcraft lib build`), the checkpoint records {expected}"
            )
        }
    }
}

impl From<CheckpointError> for Diagnostic {
    fn from(e: CheckpointError) -> Self {
        let fixit = match &e {
            CheckpointError::OldSchema { path, .. } => Some(FixIt {
                command: "db.migrate".into(),
                params: serde_json::json!({ "path": path }),
            }),
            _ => None,
        };
        let code = match e {
            CheckpointError::Io { .. } => DB0101,
            CheckpointError::NotACheckpoint { .. } => DB0102,
            CheckpointError::OldSchema { .. } => DB0103,
            CheckpointError::NewerSchema { .. } => DB0104,
            CheckpointError::Corrupt { .. } => DB0105,
            CheckpointError::Malformed { .. } => DB0106,
            CheckpointError::Library { .. } => DB0107,
            CheckpointError::UnknownSection { .. } => DB0108,
        };
        let d = Diagnostic::new(code, e.to_string());
        match fixit {
            Some(f) => d.with_fixit(f),
            None => d,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::diag::Diagnostic;

    #[test]
    fn checkpoint_errors_become_diagnostics() {
        let p = || "x.sccp".to_string();
        let errs = [
            CheckpointError::Io {
                path: p(),
                kind: std::io::ErrorKind::NotFound,
                message: "m".into(),
            },
            CheckpointError::NotACheckpoint { path: p() },
            CheckpointError::OldSchema {
                path: p(),
                found: 1,
                current: 2,
            },
            CheckpointError::NewerSchema {
                path: p(),
                found: 3,
                current: 2,
            },
            CheckpointError::Corrupt {
                section: "manifest".into(),
                chunk: 0,
            },
            CheckpointError::Malformed { what: "w".into() },
            CheckpointError::Library {
                path: p(),
                expected: [1; 32],
                found: None,
            },
            CheckpointError::UnknownSection {
                section: "x.a".into(),
            },
        ];
        for (i, e) in errs.into_iter().enumerate() {
            let d: Diagnostic = e.into();
            assert_eq!(d.code().as_str(), format!("DB010{}", i + 1));
        }
    }
}
