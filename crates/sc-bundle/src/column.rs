//! Column files: raw little-endian arrays, written with a running blake3 hash and read back
//! with a length and hash check.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Read, Write};
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::codes;
use crate::{Diag, Hash};

#[cfg(not(target_endian = "little"))]
compile_error!("bundle columns are little-endian and this crate reads them in place");

/// The element type of a column.
pub trait Dtype: bytemuck::Pod + Send + Sync {
    /// The dtype name in a manifest.
    const NAME: &'static str;
}

impl Dtype for i32 {
    const NAME: &'static str = "i32";
}
impl Dtype for u32 {
    const NAME: &'static str = "u32";
}
impl Dtype for u64 {
    const NAME: &'static str = "u64";
}
impl Dtype for u8 {
    const NAME: &'static str = "u8";
}
impl Dtype for f32 {
    const NAME: &'static str = "f32";
}

/// One column of a manifest.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ColumnEntry {
    /// The file name, in the part directory.
    pub file: String,
    /// The element type: `i32`, `u32`, `u64`, `u8` or `f32`.
    pub dtype: String,
    /// The number of elements.
    pub len: u64,
    /// The blake3 hash of the file, 64 lower-case hex digits.
    pub blake3: String,
}

/// The columns a writer has finished, by name.
pub(crate) type Registry = Arc<Mutex<BTreeMap<String, ColumnEntry>>>;

/// The lower-case hex form of a hash.
#[must_use]
pub fn hex(hash: &Hash) -> String {
    craft_core::digest::hex(hash)
}

/// A hash from its hex form.
///
/// # Errors
///
/// [`codes::MANIFEST_VALUE`] when the text is not 64 lower-case hex digits.
pub fn parse_hex(text: &str, what: &str) -> Result<Hash, Diag> {
    craft_core::digest::parse_hex(text).ok_or_else(|| {
        Diag::new(
            codes::MANIFEST_VALUE,
            format!(
                "{what}: `{}` is not a blake3 hash of 64 lower-case hex digits",
                clip(text)
            ),
        )
    })
}

/// At most 80 characters of a text read from a file, for a message.
pub(crate) fn clip(s: &str) -> String {
    let mut out: String = s.chars().take(80).collect();
    if out.len() < s.len() {
        out.push_str("...");
    }
    out
}

pub(crate) fn check_name(name: &str) -> Result<(), Diag> {
    if craft_core::names::plain_file_name(name) {
        Ok(())
    } else {
        Err(Diag::new(
            codes::NAME,
            format!("`{}` is not a plain file name", clip(name)),
        ))
    }
}

pub(crate) fn io_err(path: &Path, what: &str, e: &std::io::Error) -> Diag {
    Diag::new(codes::IO, format!("{what} {}: {e}", path.display()))
}

/// The size of the write buffer of a column, and of the blocks of the hash of a small write.
const BUF: usize = 1 << 20;

/// A column being written: values are buffered, written and hashed in order. The file is
/// written under a temporary name and renamed when [`ColumnWriter::finish`] has checked that
/// exactly the declared number of values arrived. Its memory is one buffer of 1 MiB.
pub struct ColumnWriter<T: Dtype> {
    name: String,
    tmp: PathBuf,
    path: PathBuf,
    /// The open file; `None` once it is finished.
    out: Option<BufWriter<File>>,
    hasher: blake3::Hasher,
    buf: Vec<u8>,
    len: u64,
    written: u64,
    registry: Registry,
    _t: PhantomData<T>,
}

impl<T: Dtype> ColumnWriter<T> {
    pub(crate) fn create(
        dir: &Path,
        name: &str,
        len: u64,
        registry: Registry,
    ) -> Result<Self, Diag> {
        check_name(name)?;
        let file = format!("{name}.bin");
        let path = dir.join(&file);
        let tmp = dir.join(format!("{file}.part"));
        let f = File::create(&tmp).map_err(|e| io_err(&tmp, "cannot create", &e))?;
        Ok(Self {
            name: name.to_owned(),
            tmp,
            path,
            out: Some(BufWriter::with_capacity(BUF, f)),
            hasher: blake3::Hasher::new(),
            buf: Vec::with_capacity(BUF),
            len,
            written: 0,
            registry,
            _t: PhantomData,
        })
    }

    /// The column name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The number of values written so far.
    #[must_use]
    pub fn written(&self) -> u64 {
        self.written
    }

    /// Appends one value.
    ///
    /// # Errors
    ///
    /// [`codes::WRITE_COUNT`] past the declared length, [`codes::IO`] on a write error.
    pub fn push(&mut self, v: T) -> Result<(), Diag> {
        self.extend(std::slice::from_ref(&v))
    }

    /// Appends values.
    ///
    /// # Errors
    ///
    /// [`codes::WRITE_COUNT`] past the declared length, [`codes::IO`] on a write error.
    pub fn extend(&mut self, vs: &[T]) -> Result<(), Diag> {
        let n = vs.len() as u64;
        if self.written + n > self.len {
            return Err(Diag::new(
                codes::WRITE_COUNT,
                format!(
                    "column `{}`: more than the declared {} values written",
                    self.name, self.len
                ),
            ));
        }
        self.written += n;
        let bytes: &[u8] = bytemuck::cast_slice(vs);
        if self.buf.len() + bytes.len() > BUF {
            self.flush_buf()?;
        }
        if bytes.len() >= BUF {
            // A large slice is hashed on all threads and written without a copy.
            self.hasher.update_rayon(bytes);
            self.file()?
                .write_all(bytes)
                .map_err(|e| io_err(&self.tmp, "cannot write", &e))?;
        } else {
            self.buf.extend_from_slice(bytes);
        }
        Ok(())
    }

    fn file(&mut self) -> Result<&mut BufWriter<File>, Diag> {
        let name = &self.name;
        self.out
            .as_mut()
            .ok_or_else(|| Diag::new(codes::IO, format!("column `{name}` was finished")))
    }

    fn flush_buf(&mut self) -> Result<(), Diag> {
        if !self.buf.is_empty() {
            self.hasher.update(&self.buf);
            let buf = std::mem::take(&mut self.buf);
            let r = self.file()?.write_all(&buf);
            self.buf = buf;
            r.map_err(|e| io_err(&self.tmp, "cannot write", &e))?;
            self.buf.clear();
        }
        Ok(())
    }

    /// Checks the count, renames the file into place and records the column in its part.
    ///
    /// # Errors
    ///
    /// [`codes::WRITE_COUNT`] when fewer values than declared were written, [`codes::IO`] on a
    /// write or rename error.
    pub fn finish(mut self) -> Result<ColumnEntry, Diag> {
        if self.written != self.len {
            return Err(Diag::new(
                codes::WRITE_COUNT,
                format!(
                    "column `{}`: {} values written, {} declared",
                    self.name, self.written, self.len
                ),
            ));
        }
        self.flush_buf()?;
        let f = self
            .out
            .take()
            .ok_or_else(|| {
                Diag::new(
                    codes::IO,
                    format!("column `{}` was finished twice", self.name),
                )
            })?
            .into_inner()
            .map_err(|e| io_err(&self.tmp, "cannot write", e.error()))?;
        f.sync_all()
            .map_err(|e| io_err(&self.tmp, "cannot sync", &e))?;
        drop(f);
        std::fs::rename(&self.tmp, &self.path)
            .map_err(|e| io_err(&self.path, "cannot rename to", &e))?;
        let entry = ColumnEntry {
            file: format!("{}.bin", self.name),
            dtype: T::NAME.to_owned(),
            len: self.len,
            blake3: hex(self.hasher.finalize().as_bytes()),
        };
        let mut reg = self
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        reg.insert(self.name.clone(), entry.clone());
        Ok(entry)
    }
}

/// A writer that is dropped before it finished, after an error or a wrong count, removes its
/// temporary file, so a failed part leaves no `.part` file behind.
impl<T: Dtype> Drop for ColumnWriter<T> {
    fn drop(&mut self) {
        if self.out.take().is_some() {
            let _ = std::fs::remove_file(&self.tmp);
        }
    }
}

/// Fails with [`codes::NOT_REGULAR`] unless `path` is a regular file (after links), so a reader
/// never opens a pipe, a device or a folder; [`codes::IO`] when it cannot be looked at.
pub(crate) fn regular_file(path: &Path) -> Result<u64, Diag> {
    let m = std::fs::metadata(path).map_err(|e| io_err(path, "cannot stat", &e))?;
    if !m.is_file() {
        return Err(Diag::new(
            codes::NOT_REGULAR,
            format!("{} is not a regular file", path.display()),
        ));
    }
    Ok(m.len())
}

/// Writes a whole column at once.
pub(crate) fn write_all<T: Dtype>(
    dir: &Path,
    name: &str,
    values: &[T],
    registry: &Registry,
) -> Result<ColumnEntry, Diag> {
    let mut w = ColumnWriter::<T>::create(dir, name, values.len() as u64, registry.clone())?;
    w.extend(values)?;
    w.finish()
}

/// `n` zero values. The memory is reserved first and let go, so that a length this host cannot
/// hold (a sparse file of a huge size, say) is `BND0009`, not an abort; then it is taken
/// zeroed, which the system gives without writing it, so the read is the only pass over it.
pub(crate) fn zeroed<T: Dtype>(n: u64, name: &str) -> Result<Vec<T>, Diag> {
    let too_long = || {
        Diag::new(
            codes::COUNT_RANGE,
            format!("column `{name}`: {n} values do not fit the memory of this host"),
        )
    };
    let n = usize::try_from(n).map_err(|_| too_long())?;
    let mut probe: Vec<T> = Vec::new();
    probe.try_reserve_exact(n).map_err(|_| too_long())?;
    drop(probe);
    Ok(vec![T::zeroed(); n])
}

/// Reads a column of a manifest from `dir`, after checking its dtype, that its length is
/// `expect` and that the file size is exactly that length; then checks the hash. The
/// allocation is the size of the file on disk, checked before it is made, and nothing past
/// the end of the file is read. The hash runs on all threads.
///
/// # Errors
///
/// [`codes::COLUMN_DTYPE`], [`codes::COLUMN_LENGTH`], [`codes::FILE_SIZE`],
/// [`codes::COLUMN_HASH`], [`codes::NAME`], [`codes::MANIFEST_VALUE`], [`codes::COUNT_RANGE`],
/// [`codes::IO`].
pub fn read_column<T: Dtype>(
    dir: &Path,
    name: &str,
    entry: &ColumnEntry,
    expect: u64,
) -> Result<Vec<T>, Diag> {
    if entry.dtype != T::NAME {
        return Err(Diag::new(
            codes::COLUMN_DTYPE,
            format!(
                "column `{name}` is {}, expected {}",
                clip(&entry.dtype),
                T::NAME
            ),
        ));
    }
    if entry.len != expect {
        return Err(Diag::new(
            codes::COLUMN_LENGTH,
            format!(
                "column `{name}`: manifest length {}, the part counts give {expect}",
                entry.len
            ),
        ));
    }
    check_name(&entry.file)?;
    let want = parse_hex(&entry.blake3, &format!("column `{name}`"))?;
    let path = dir.join(&entry.file);
    regular_file(&path)?;
    let mut f = File::open(&path).map_err(|e| io_err(&path, "cannot open", &e))?;
    let size = f
        .metadata()
        .map_err(|e| io_err(&path, "cannot stat", &e))?
        .len();
    let elem = std::mem::size_of::<T>() as u64;
    if entry.len.checked_mul(elem) != Some(size) {
        return Err(Diag::new(
            codes::FILE_SIZE,
            format!(
                "column `{name}`: file {} has {size} bytes, the manifest says {} values of {elem} bytes",
                path.display(),
                entry.len
            ),
        ));
    }
    let mut v = zeroed::<T>(entry.len, name)?;
    {
        let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut v);
        f.read_exact(bytes)
            .map_err(|e| io_err(&path, "cannot read", &e))?;
        let mut hasher = blake3::Hasher::new();
        hasher.update_rayon(bytes);
        if *hasher.finalize().as_bytes() != want {
            return Err(Diag::new(
                codes::COLUMN_HASH,
                format!(
                    "column `{name}`: file {} does not have its manifest hash",
                    path.display()
                ),
            ));
        }
    }
    let mut probe = [0u8; 1];
    match f.read(&mut probe) {
        Ok(0) => Ok(v),
        Ok(_) => Err(Diag::new(
            codes::FILE_SIZE,
            format!(
                "column `{name}`: file {} grew while it was read",
                path.display()
            ),
        )),
        Err(e) => Err(io_err(&path, "cannot read", &e)),
    }
}

/// Reads an optional column: `None` when the manifest does not list it. `expect` gives the
/// length the part counts give from the manifest length.
pub(crate) fn read_opt<T: Dtype>(
    dir: &Path,
    columns: &BTreeMap<String, ColumnEntry>,
    name: &str,
    expect: impl FnOnce(u64) -> Result<u64, Diag>,
) -> Result<Option<Vec<T>>, Diag> {
    match columns.get(name) {
        None => Ok(None),
        Some(e) => {
            let n = expect(e.len)?;
            read_column(dir, name, e, n).map(Some)
        }
    }
}

/// Reads a required column.
pub(crate) fn read_req<T: Dtype>(
    dir: &Path,
    columns: &BTreeMap<String, ColumnEntry>,
    name: &str,
    expect: u64,
) -> Result<Vec<T>, Diag> {
    let e = columns.get(name).ok_or_else(|| {
        Diag::new(
            codes::COLUMN_MISSING,
            format!("required column `{name}` is not in the manifest"),
        )
    })?;
    read_column(dir, name, e, expect)
}

#[cfg(test)]
mod tests {
    use super::zeroed;

    #[test]
    fn a_length_this_host_cannot_hold_is_a_code() {
        let e = zeroed::<u64>(u64::MAX / 16, "node_x").unwrap_err();
        assert_eq!(e.code().as_str(), "BND0009");
        assert!(e.message.contains("column `node_x`"), "{}", e.message);
        assert_eq!(zeroed::<u32>(3, "a").unwrap(), vec![0, 0, 0]);
    }
}
