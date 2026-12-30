//! Read-only memory-mapped file access, and the return of free memory to the system.
//!
//! # Audit
//!
//! Mapping a file is unsound if another writer shrinks it while the mapping is alive:
//! a read of a page past the new end raises `SIGBUS` and kills the process. This
//! crate has three constructors, and each rules that out.
//!
//! - [`Mapped::copy_of`] copies the file into an unlinked temporary file in a scratch
//!   directory and maps the copy. No other process can reach the copy, so nothing can
//!   truncate it. Use it for a path that someone else may touch.
//! - [`Mapped::owned`] maps a file this process created through [`OwnedWriter`].
//!   [`OwnedWriter`] writes a temporary file and renames it into place, so this crate
//!   never opens the path for writing afterwards. The mapping keeps a reference to
//!   the inode, so it stays valid after the [`OwnedFile`] is dropped and after
//!   another file is renamed over the path.
//! - [`Mapped::written`] maps an unlinked temporary file in a scratch directory that
//!   this process filled itself, such as the text of a compressed input. As with a
//!   copy, no other process can reach it. [`Spill`] is the same file written over time.
//!
//! # Caller contract for owned files
//!
//! The file must live in a directory that no other process writes, such as the
//! session's run directory. Renaming over the path is safe. Truncating or rewriting
//! the file in place from outside would fault the mapping. Callers outside this
//! contract must use [`Mapped::copy_of`].
//!
//! [`OwnedFile`] comes only from [`OwnedWriter::finish`] or
//! [`OwnedWriter::finish_noclobber`], including its post-publication error owner, so
//! `Mapped::owned` cannot be pointed at a file we did not write.
//!
//! # Free memory
//!
//! [`give_back_free_memory`] asks the allocator to return the pages it holds free to the
//! system. With the `mimalloc` feature it calls `mi_collect` with `force` set, a C function with no
//! arguments that reads no caller memory and is safe to call from any thread at any time.
//! Without the feature it does nothing.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use memmap2::Mmap;
use tempfile::NamedTempFile;

/// The directory that holds `path`, or `.` for a bare file name.
fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

/// Writes a new file next to its final path. Nothing appears at the path until
/// [`OwnedWriter::finish`]; dropping the writer deletes the temporary file.
#[derive(Debug)]
pub struct OwnedWriter {
    temp: NamedTempFile,
    path: PathBuf,
}

/// A failed first publication, retaining ownership if the destination was created.
#[derive(Debug)]
pub struct PublishError {
    /// The failed flush, publication or directory sync.
    pub error: io::Error,
    /// Present only after this writer successfully created the destination.
    pub published: Option<OwnedFile>,
}

impl OwnedWriter {
    /// Starts a new temporary file in the directory of `path`. Never opens `path`.
    ///
    /// The directory must be one that no other process writes (the session's run
    /// directory) if the result will be mapped with [`Mapped::owned`].
    ///
    /// # Errors
    /// Fails when the temporary file cannot be created.
    pub fn create(path: &Path) -> io::Result<OwnedWriter> {
        let temp = NamedTempFile::new_in(parent_dir(path))?;
        Ok(OwnedWriter {
            temp,
            path: path.to_path_buf(),
        })
    }

    /// Flushes the data to disk, moves the file to its path and syncs the directory.
    ///
    /// # Errors
    /// Fails when the sync, the rename or the directory sync fails.
    pub fn finish(self) -> io::Result<OwnedFile> {
        self.temp.as_file().sync_all()?;
        let file = self.temp.persist(&self.path).map_err(|e| e.error)?;
        #[cfg(unix)]
        File::open(parent_dir(&self.path))?.sync_all()?;
        Ok(OwnedFile {
            file,
            path: self.path,
        })
    }

    /// Moves the file to its path like [`OwnedWriter::finish`], without waiting for the disk:
    /// for a scratch file that nothing reads after the process ends. A crash may leave it
    /// short or empty.
    ///
    /// # Errors
    /// Fails when the rename fails.
    pub fn finish_unsynced(self) -> io::Result<OwnedFile> {
        let file = self.temp.persist(&self.path).map_err(|e| e.error)?;
        Ok(OwnedFile {
            file,
            path: self.path,
        })
    }

    /// Publishes a new destination without replacing an existing file.
    ///
    /// # Errors
    /// A collision owns no destination. A later directory sync failure retains the
    /// created file in [`PublishError::published`].
    pub fn finish_noclobber(self) -> Result<OwnedFile, PublishError> {
        let parent = parent_dir(&self.path).to_path_buf();
        self.finish_first_with(|| sync_directory(&parent))
    }

    fn finish_first_with(
        self,
        sync: impl FnOnce() -> io::Result<()>,
    ) -> Result<OwnedFile, PublishError> {
        let unpublished = |error| PublishError {
            error,
            published: None,
        };
        self.temp.as_file().sync_all().map_err(unpublished)?;
        let file = self
            .temp
            .persist_noclobber(&self.path)
            .map_err(|e| unpublished(e.error))?;
        let owned = OwnedFile {
            file,
            path: self.path,
        };
        match sync() {
            Ok(()) => Ok(owned),
            Err(error) => Err(PublishError {
                error,
                published: Some(owned),
            }),
        }
    }
}

fn sync_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

impl Write for OwnedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.temp.as_file_mut().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.temp.as_file_mut().flush()
    }
}

impl Seek for OwnedWriter {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.temp.as_file_mut().seek(pos)
    }
}

/// A file this process wrote with [`OwnedWriter`] and still holds open.
#[derive(Debug)]
pub struct OwnedFile {
    file: File,
    path: PathBuf,
}

impl OwnedFile {
    /// Retries durability of an already published directory entry.
    ///
    /// # Errors
    /// Returns the directory open or sync failure.
    pub fn sync_parent(&self) -> io::Result<()> {
        sync_directory(parent_dir(&self.path))
    }
    /// The path the file was moved to.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// A read-only view of a file's bytes.
#[derive(Debug)]
pub struct Mapped {
    map: Option<Mmap>,
    /// The mapped file: the unlinked file of a [`Mapped::copy_of`] or [`Mapped::written`]
    /// mapping, which this keeps open, or a handle of the owned file.
    file: Option<File>,
}

impl Mapped {
    /// Maps a file written by this process. See the crate docs for why this is sound.
    ///
    /// The file must live in a directory that no other process writes. Renaming over
    /// the path is safe; truncating or rewriting the file in place from outside would
    /// fault the mapping. Otherwise use [`Mapped::copy_of`].
    ///
    /// # Errors
    /// Fails when the file cannot be inspected or mapped.
    pub fn owned(file: &OwnedFile) -> io::Result<Mapped> {
        Ok(Mapped {
            map: map(Source::Owned(file))?,
            file: Some(file.file.try_clone()?),
        })
    }

    /// Copies the file at `path` into an unlinked file in `scratch` and maps the copy,
    /// so later changes to `path` cannot affect the mapping.
    ///
    /// `path` must be a regular file. At most the length found when the file was opened
    /// is copied, so a file that grows during the copy cannot make it unbounded.
    ///
    /// # Errors
    /// Fails with `InvalidInput` when `path` is not a regular file, and otherwise when
    /// `path` cannot be read or the copy cannot be made or mapped.
    pub fn copy_of(path: &Path, scratch: &Path) -> io::Result<Mapped> {
        let src = File::open(path)?;
        let meta = src.metadata()?;
        if !meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a regular file", path.display()),
            ));
        }
        let mut copy = tempfile::tempfile_in(scratch)?;
        io::copy(&mut src.take(meta.len()), &mut copy)?;
        let map = map(Source::Private(&copy))?;
        Ok(Mapped {
            map,
            file: Some(copy),
        })
    }

    /// Writes an unlinked file in `scratch` with `fill` and maps it: bytes this process makes,
    /// such as the text of a compressed input, that a reader goes through once and that need
    /// not stay in memory (see [`Mapped::release`]). No other process can reach the file, so
    /// nothing can change it under the mapping.
    ///
    /// # Errors
    /// The error of `fill`, or a failure to make, write or map the file.
    pub fn written(
        scratch: &Path,
        fill: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<Mapped> {
        let mut spill = Spill::new(scratch)?;
        fill(&mut spill)?;
        spill.map()
    }

    /// The file bytes. Non-empty data starts on a page boundary.
    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        self.map.as_deref().unwrap_or_default()
    }

    /// The number of bytes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.bytes().len()
    }

    /// True when the file has no bytes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_none()
    }

    /// Copies the bytes `range` of the file to the end of what `out` has written, through
    /// the file and not the mapping, so the pages need not be read into this process: on
    /// Linux the kernel copies them, or shares them where the file system can. Copies are
    /// not meant to run at the same time on one mapping: they move one file position.
    ///
    /// # Errors
    /// `UnexpectedEof` when the file is shorter than `range`, or the failure to read or
    /// write.
    pub fn copy_range(&self, range: std::ops::Range<u64>, out: &mut OwnedWriter) -> io::Result<()> {
        let len = range.end.saturating_sub(range.start);
        if len == 0 {
            return Ok(());
        }
        let Some(file) = &self.file else {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        };
        let mut src = file;
        src.seek(SeekFrom::Start(range.start))?;
        let mut dst = out.temp.as_file();
        if io::copy(&mut src.take(len), &mut dst)? == len {
            Ok(())
        } else {
            Err(io::Error::from(io::ErrorKind::UnexpectedEof))
        }
    }

    /// Lets the kernel take back the resident pages of the bytes `range` (clamped to the
    /// file), for a reader that has copied out what it needs from them. The bytes stay
    /// readable: the next read loads them from the file again, and they are the same, since
    /// nothing can change the file under the mapping (see the crate docs). The pages at the
    /// edges of `range` may be taken back with it.
    ///
    /// # Errors
    /// The failure of `madvise`; the mapping is as it was then.
    pub fn release(&self, range: std::ops::Range<usize>) -> io::Result<()> {
        let Some(map) = &self.map else {
            return Ok(());
        };
        let end = range.end.min(map.len());
        if range.start >= end {
            return Ok(());
        }
        release(map, range.start, end - range.start)
    }
}

/// An unlinked file in a scratch directory that this process writes over time and then maps,
/// as [`Mapped::written`] does: bytes that need not stay in memory until they are read again.
#[derive(Debug)]
pub struct Spill {
    w: io::BufWriter<File>,
}

impl Spill {
    /// Starts an empty file in `scratch`.
    ///
    /// # Errors
    /// Fails when the file cannot be made.
    pub fn new(scratch: &Path) -> io::Result<Spill> {
        Ok(Spill {
            w: io::BufWriter::with_capacity(1 << 20, tempfile::tempfile_in(scratch)?),
        })
    }

    /// Maps what was written.
    ///
    /// # Errors
    /// Fails when the bytes cannot be written out or mapped.
    pub fn map(self) -> io::Result<Mapped> {
        let file = self
            .w
            .into_inner()
            .map_err(io::IntoInnerError::into_error)?;
        let map = map(Source::Private(&file))?;
        Ok(Mapped {
            map,
            file: Some(file),
        })
    }
}

impl Write for Spill {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.w.write(buf)
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.w.write_all(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

/// Drops the resident pages of `len` bytes at `offset` of `map`.
#[cfg(unix)]
#[expect(unsafe_code, reason = "the one audited memory map; see the crate docs")]
fn release(map: &Mmap, offset: usize, len: usize) -> io::Result<()> {
    // SAFETY: `map` is a shared, read-only mapping of a file that nothing can change while it
    // is mapped (the same argument as in `map`). Its pages are clean copies of the file, so
    // `MADV_DONTNEED` discards no data: a later access reads the same bytes from the file
    // again, and slices that borrow the mapping keep their contents.
    unsafe { map.unchecked_advise_range(memmap2::UncheckedAdvice::DontNeed, offset, len) }
}

/// Keeps the pages: no such advice here.
#[cfg(not(unix))]
fn release(_map: &Mmap, _offset: usize, _len: usize) -> io::Result<()> {
    Ok(())
}

/// Returns the memory that the allocator holds free to the system, as at the end of a step
/// that dropped a large structure. Returns at once when the allocator is not mimalloc.
pub fn give_back_free_memory() {
    #[cfg(feature = "mimalloc")]
    collect();
}

/// Frees the free pages of mimalloc.
#[cfg(feature = "mimalloc")]
#[expect(unsafe_code, reason = "a call of the allocator; see the crate docs")]
fn collect() {
    // SAFETY: `mi_collect` takes a flag by value, touches only the allocator's own state and
    // may be called from any thread. It frees only pages with no live block, with `force` as
    // well: that flag makes it also go over the pages that the worker threads freed and the
    // pages it would otherwise give back later, which is where most of the free memory of a
    // step is.
    unsafe { libmimalloc_sys::mi_collect(true) }
}

/// What to map.
#[derive(Clone, Copy)]
enum Source<'a> {
    /// A file this process wrote and holds.
    Owned(&'a OwnedFile),
    /// An unlinked copy that only this process can reach.
    Private(&'a File),
}

/// Maps the file read-only. An empty file is not mapped.
#[expect(unsafe_code, reason = "the one audited memory map; see the crate docs")]
fn map(src: Source<'_>) -> io::Result<Option<Mmap>> {
    let file = match src {
        Source::Owned(o) => &o.file,
        Source::Private(f) => f,
    };
    if file.metadata()?.len() == 0 {
        return Ok(None);
    }
    // SAFETY: the only risk is another writer shrinking the file under the mapping.
    // `Private` is an unlinked copy that only this process can reach. `Owned` is a
    // file this process created through `OwnedWriter`, in a directory no other process
    // writes (caller contract); a rename over its path does not change the inode, and
    // the mapping itself keeps the inode referenced.
    let map = unsafe { Mmap::map(file) }?;
    Ok(Some(map))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::{ErrorKind, Write};
    use std::path::Path;

    fn write_owned(path: &Path, bytes: &[u8]) -> OwnedFile {
        let mut w = OwnedWriter::create(path).unwrap();
        w.write_all(bytes).unwrap();
        w.finish().unwrap()
    }

    fn pattern() -> Vec<u8> {
        (0..1_u32 << 20)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect()
    }

    #[test]
    fn a_range_is_copied_after_what_was_written() {
        let dir = tempfile::tempdir().unwrap();
        let src = write_owned(&dir.path().join("src"), &pattern());
        let map = Mapped::owned(&src).unwrap();
        let mut w = OwnedWriter::create(&dir.path().join("dst")).unwrap();
        w.write_all(b"head").unwrap();
        map.copy_range(5..70_005, &mut w).unwrap();
        w.write_all(b"tail").unwrap();
        map.copy_range(7..7, &mut w).unwrap();
        let err = map.copy_range(1 << 20..(1 << 20) + 1, &mut w).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnexpectedEof);
        let dst = w.finish().unwrap();
        let got = std::fs::read(dst.path()).unwrap();
        let want = [b"head".as_slice(), &pattern()[5..70_005], b"tail"].concat();
        assert_eq!(got, want);
    }

    #[test]
    fn an_unsynced_file_is_published_and_maps_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spill");
        let mut w = OwnedWriter::create(&path).unwrap();
        w.write_all(&pattern()).unwrap();
        let owned = w.finish_unsynced().unwrap();
        assert_eq!(owned.path(), path);
        assert_eq!(Mapped::owned(&owned).unwrap().bytes(), pattern());
    }

    #[test]
    fn owned_maps_file_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ck");
        let owned = write_owned(&path, b"hello");
        let m = Mapped::owned(&owned).unwrap();
        assert_eq!(m.bytes(), b"hello");
        assert_eq!(m.len(), 5);
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(entries, vec![path.clone()]);
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
    }

    #[test]
    fn owned_survives_rename_over_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ck");
        let owned = write_owned(&path, b"original");
        let other = dir.path().join("other");
        std::fs::write(&other, b"replaced!!").unwrap();
        std::fs::rename(&other, owned.path()).unwrap();
        let m = Mapped::owned(&owned).unwrap();
        assert_eq!(m.bytes(), b"original");
    }

    #[test]
    fn released_bytes_read_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src");
        std::fs::write(&src, pattern()).unwrap();
        let m = Mapped::copy_of(&src, dir.path()).unwrap();
        let held = m.bytes();
        assert_eq!(held, pattern().as_slice());
        // Inside, from an offset that is not on a page boundary, past the end and empty.
        m.release(5000..300_000).unwrap();
        m.release(0..usize::MAX).unwrap();
        m.release(9..9).unwrap();
        m.release(usize::MAX - 1..usize::MAX).unwrap();
        assert_eq!(held, pattern().as_slice());
        let owned = write_owned(&dir.path().join("a.ck"), &pattern());
        let o = Mapped::owned(&owned).unwrap();
        o.release(0..o.len()).unwrap();
        assert_eq!(o.bytes(), pattern().as_slice());
        let empty = write_owned(&dir.path().join("e.ck"), b"");
        Mapped::owned(&empty).unwrap().release(0..10).unwrap();
    }

    #[test]
    fn unfinished_writer_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = OwnedWriter::create(&dir.path().join("a.ck")).unwrap();
        w.write_all(b"partial").unwrap();
        drop(w);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn first_publication_never_replaces_a_collision() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baseline");
        let mut writer = OwnedWriter::create(&path).unwrap();
        writer.write_all(b"ours").unwrap();
        std::fs::write(&path, b"foreign").unwrap();
        let error = writer.finish_noclobber().unwrap_err();
        assert!(error.published.is_none());
        assert_eq!(error.error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"foreign");
    }

    #[test]
    fn directory_sync_failure_retains_the_published_owner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("baseline");
        let mut writer = OwnedWriter::create(&path).unwrap();
        writer.write_all(b"ours").unwrap();
        let error = writer
            .finish_first_with(|| Err(io::Error::other("sync fault")))
            .unwrap_err();
        assert_eq!(error.error.to_string(), "sync fault");
        let owned = error.published.unwrap();
        assert_eq!(owned.path(), path);
        assert_eq!(Mapped::owned(&owned).unwrap().bytes(), b"ours");
        owned.sync_parent().unwrap();
    }

    #[test]
    fn empty_file_is_empty_slice() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let path = dir.path().join("e.ck");
        let owned = write_owned(&path, b"");
        let m = Mapped::owned(&owned).unwrap();
        assert_eq!(m.len(), 0);
        assert!(m.is_empty());
        assert_eq!(m.bytes(), b"");
        let c = Mapped::copy_of(&path, scratch.path()).unwrap();
        assert_eq!(c.len(), 0);
        assert_eq!(c.bytes(), b"");
    }

    #[test]
    fn copy_survives_truncate_and_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ck");
        let data = pattern();
        write_owned(&path, &data);
        let m = Mapped::copy_of(&path, scratch.path()).unwrap();
        let mut f = File::create(&path).unwrap();
        f.write_all(b"x").unwrap();
        drop(f);
        assert_eq!(m.bytes(), data.as_slice());
    }

    #[test]
    fn copy_leaves_no_file_in_scratch() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ck");
        write_owned(&path, b"data");
        let m = Mapped::copy_of(&path, scratch.path()).unwrap();
        assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);
        assert_eq!(m.bytes(), b"data");
    }

    #[test]
    fn missing_file_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let err = Mapped::copy_of(&dir.path().join("nope"), dir.path()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound);
    }

    #[test]
    fn copy_of_directory_is_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let err = Mapped::copy_of(dir.path(), dir.path()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn copy_of_device_is_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let err = Mapped::copy_of(Path::new("/dev/zero"), dir.path()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }

    #[cfg(unix)]
    #[test]
    fn copy_of_fifo_is_invalid_input() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success());
        // Opening a FIFO for reading blocks until a writer appears, so hold one open.
        let _writer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&fifo)
            .unwrap();
        let err = Mapped::copy_of(&fifo, dir.path()).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidInput);
    }

    #[test]
    fn written_maps_what_was_written_and_an_error_of_the_fill_comes_back() {
        let scratch = tempfile::tempdir().unwrap();
        let bytes = pattern();
        let m = Mapped::written(scratch.path(), |w| w.write_all(&bytes)).unwrap();
        assert_eq!(m.bytes(), &bytes[..]);
        m.release(0..m.len()).unwrap();
        assert_eq!(m.bytes(), &bytes[..]);
        assert!(
            Mapped::written(scratch.path(), |_| Ok(()))
                .unwrap()
                .is_empty()
        );
        let e = Mapped::written(scratch.path(), |_| Err(io::Error::other("no"))).unwrap_err();
        assert_eq!(e.to_string(), "no");
        // Nothing is left in the scratch directory: the file was never linked there.
        assert_eq!(std::fs::read_dir(scratch.path()).unwrap().count(), 0);
    }

    #[test]
    fn mapped_is_send_and_sync() {
        fn check<T: Send + Sync + std::fmt::Debug>() {}
        check::<Mapped>();
    }

    #[test]
    fn sections_are_64_byte_aligned() {
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ck");
        let owned = write_owned(&path, b"abc");
        let m = Mapped::owned(&owned).unwrap();
        assert_eq!(m.bytes().as_ptr() as usize % 64, 0);
        let c = Mapped::copy_of(&path, scratch.path()).unwrap();
        assert_eq!(c.bytes().as_ptr() as usize % 64, 0);
    }

    #[test]
    fn giving_back_free_memory_keeps_the_memory_in_use() {
        let kept: Vec<u64> = (0..1 << 16).collect();
        drop((0..1 << 20).map(|i: u64| vec![i; 4]).collect::<Vec<_>>());
        give_back_free_memory();
        assert!(kept.iter().copied().eq(0..1 << 16));
    }
}
