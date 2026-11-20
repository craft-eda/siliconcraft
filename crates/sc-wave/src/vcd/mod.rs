//! The VCD reader of this crate: IEEE Std 1364-2005 clause 18, four state files.
//!
//! - `lex`: windows of whole words from a buffered reader (no memory map);
//! - `ids`: the table of identifier codes, built from the `$var` commands;
//! - `header`: the declarations;
//! - `body`: the value changes, scanned over a byte range of the file.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::Arc;

pub(crate) mod body;
pub(crate) mod header;
pub(crate) mod ids;
pub(crate) mod lex;

/// A stream that reads and seeks.
pub(crate) trait ReadSeek: Read + Seek + Send {}
impl<T: Read + Seek + Send> ReadSeek for T {}

/// Where the bytes of a trace come from. Every reader of a range opens its own stream, so
/// ranges can be read in parallel.
#[derive(Clone, Debug)]
pub(crate) enum Source {
    File(PathBuf),
    Mem(Arc<[u8]>),
}

impl Source {
    /// The name for messages.
    pub(crate) fn name(&self) -> String {
        match self {
            Source::File(p) => p.display().to_string(),
            Source::Mem(_) => "<memory>".to_owned(),
        }
    }

    pub(crate) fn len(&self) -> std::io::Result<u64> {
        match self {
            Source::File(p) => Ok(std::fs::metadata(p)?.len()),
            Source::Mem(b) => Ok(b.len() as u64),
        }
    }

    /// A seekable stream at the start (for an FST).
    pub(crate) fn open_seek(&self) -> std::io::Result<Box<dyn ReadSeek>> {
        match self {
            Source::File(p) => Ok(Box::new(std::io::BufReader::new(std::fs::File::open(p)?))),
            Source::Mem(b) => Ok(Box::new(std::io::Cursor::new(b.clone()))),
        }
    }

    /// A stream positioned at `offset`.
    pub(crate) fn open_at(&self, offset: u64) -> std::io::Result<Box<dyn Read + Send>> {
        match self {
            Source::File(p) => {
                let mut f = std::fs::File::open(p)?;
                f.seek(SeekFrom::Start(offset))?;
                Ok(Box::new(f))
            }
            Source::Mem(b) => {
                let mut c = std::io::Cursor::new(b.clone());
                c.set_position(offset);
                Ok(Box::new(c))
            }
        }
    }
}
