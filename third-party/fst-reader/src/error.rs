// Copyright 2023 The Regents of the University of California
// Copyright 2024-2026 Cornell University
// released under BSD 3-Clause License
// author: Kevin Laeufer <laeufer@cornell.edu>
//
// The errors of the reader.

use std::fmt;

/// What can go wrong while reading an FST file.
#[derive(Debug)]
pub enum ReaderError {
    /// The system failed to read (not a cut file: that is [`ReaderError::Corrupt`]).
    Io(std::io::Error),
    /// The content is not a valid FST file, or the file is cut.
    Corrupt(String),
    /// A size in the file is more than the file can hold, or more than the reader accepts.
    Limit(String),
    /// An allocation failed. The size comes from the file, so this is not a fault of the file.
    NoMemory(String),
    /// A part of the format that the reader does not read.
    Unsupported(String),
}

impl fmt::Display for ReaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ReaderError::Io(e) => write!(f, "{e}"),
            ReaderError::Corrupt(s)
            | ReaderError::Limit(s)
            | ReaderError::NoMemory(s)
            | ReaderError::Unsupported(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for ReaderError {}

impl From<std::io::Error> for ReaderError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            ReaderError::Corrupt("the file ends inside a block".to_owned())
        } else {
            ReaderError::Io(e)
        }
    }
}

pub(crate) type Result<T> = std::result::Result<T, ReaderError>;

pub(crate) fn corrupt<T>(what: impl Into<String>) -> Result<T> {
    Err(ReaderError::Corrupt(what.into()))
}

/// The error of a walk over the values of chains ([`crate::Chains`]).
#[derive(Debug)]
pub enum ReadSignalsError<E> {
    /// The file could not be read.
    Read(ReaderError),
    /// The callback stopped the read.
    Callback(E),
}

impl<E> From<ReaderError> for ReadSignalsError<E> {
    fn from(e: ReaderError) -> Self {
        Self::Read(e)
    }
}

impl<E> From<std::io::Error> for ReadSignalsError<E> {
    fn from(e: std::io::Error) -> Self {
        Self::Read(e.into())
    }
}
