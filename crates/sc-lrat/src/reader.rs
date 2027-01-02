//! Reads a binary LRAT proof and gives its steps to the checker. This module is not proved and
//! needs no trust: it can only call [`Checker::add_derived`] and [`Checker::delete`], so a step
//! that it misreads is refused or still follows from the problem.
//!
//! The format is the binary form that `CaDiCaL` writes. A number is a sequence of bytes with seven
//! bits each, the lowest first; the top bit says that more follow. A signed number `n` is `2 * n`,
//! or `2 * -n + 1` when it is negative. A step is `a`, the identifier, the literals, 0, the hints,
//! 0, or `d`, identifiers, 0.

use std::fmt;
use std::io::{self, Read};

use crate::proved::{Checker, Error};

/// The size of the read buffer in bytes.
const BUFFER: usize = 1 << 16;

/// Why a proof was not accepted.
#[derive(Debug)]
pub enum ReadError {
    /// The input failed.
    Io(io::Error),
    /// The input is not binary LRAT, or ends inside a step; with the position in bytes.
    Syntax(u64),
    /// The step that adds this clause has a negative hint, so it is a RAT step. The checker takes
    /// RUP steps only.
    Rat(u64),
    /// The checker refused the step that adds this clause.
    Add(u64, Error),
    /// The checker refused a deletion that comes before the clause with this identifier.
    Delete(u64, Error),
    /// The proof ends without the empty clause.
    Incomplete,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "cannot read the proof: {e}"),
            Self::Syntax(at) => write!(f, "byte {at} of the proof is not binary LRAT"),
            Self::Rat(id) => write!(f, "step {id} is a RAT step, only RUP steps are checked"),
            Self::Add(id, e) => write!(f, "step {id} is refused: {e}"),
            Self::Delete(id, e) => write!(f, "a deletion before step {id} is refused: {e}"),
            Self::Incomplete => write!(f, "the proof ends without the empty clause"),
        }
    }
}

impl std::error::Error for ReadError {}

/// The input with a buffer.
struct Bytes<R> {
    input: R,
    buffer: Vec<u8>,
    at: usize,
    end: usize,
    /// The position of the buffer in the input.
    base: u64,
}

impl<R: Read> Bytes<R> {
    /// The next byte, or `None` at the end of the input.
    #[inline]
    fn next(&mut self) -> Result<Option<u8>, ReadError> {
        if self.at == self.end {
            self.fill()?;
        }
        let byte = self.buffer[..self.end].get(self.at).copied();
        self.at += usize::from(byte.is_some());
        Ok(byte)
    }

    #[cold]
    fn fill(&mut self) -> Result<(), ReadError> {
        self.base += self.end as u64;
        self.at = 0;
        self.end = 0;
        loop {
            match self.input.read(&mut self.buffer) {
                Ok(n) => {
                    self.end = n.min(self.buffer.len());
                    return Ok(());
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(ReadError::Io(e)),
            }
        }
    }

    fn syntax(&self) -> ReadError {
        ReadError::Syntax(self.base + self.at as u64)
    }

    #[inline]
    fn number(&mut self) -> Result<u64, ReadError> {
        let mut value = 0;
        let mut shift = 0;
        loop {
            let Some(byte) = self.next()? else {
                return Err(self.syntax());
            };
            let bits = u64::from(byte & 0x7f);
            if shift > 56 {
                return Err(self.syntax());
            }
            value |= bits << shift;
            if byte < 0x80 {
                return Ok(value);
            }
            shift += 7;
        }
    }
}

/// Checks a proof against the clauses that `checker` holds. `Ok` says that the checker refuted
/// them: [`Checker::is_refuted`] is true.
///
/// # Errors
///
/// [`ReadError`] when the proof is not accepted.
pub fn check_proof(checker: &mut Checker, input: impl Read) -> Result<(), ReadError> {
    let mut bytes = Bytes {
        input,
        buffer: vec![0; BUFFER],
        at: 0,
        end: 0,
        base: 0,
    };
    let mut clause = Vec::new();
    let mut ids = Vec::new();
    while let Some(kind) = bytes.next()? {
        ids.clear();
        match kind {
            b'a' => {
                let id = bytes.number()? >> 1;
                clause.clear();
                loop {
                    let n = bytes.number()?;
                    if n == 0 {
                        break;
                    }
                    let Ok(var) = i32::try_from(n >> 1) else {
                        return Err(bytes.syntax());
                    };
                    clause.push(if n & 1 == 0 { var } else { -var });
                }
                loop {
                    let n = bytes.number()?;
                    if n == 0 {
                        break;
                    }
                    if n & 1 != 0 {
                        return Err(ReadError::Rat(id));
                    }
                    ids.push(n >> 1);
                }
                checker
                    .add_derived(id, &clause, &ids)
                    .map_err(|e| ReadError::Add(id, e))?;
            }
            b'd' => {
                loop {
                    let n = bytes.number()?;
                    if n == 0 {
                        break;
                    }
                    ids.push(n >> 1);
                }
                checker
                    .delete(&ids)
                    .map_err(|e| ReadError::Delete(checker.next_id(), e))?;
            }
            _ => return Err(bytes.syntax()),
        }
    }
    if checker.is_refuted() {
        Ok(())
    } else {
        Err(ReadError::Incomplete)
    }
}
