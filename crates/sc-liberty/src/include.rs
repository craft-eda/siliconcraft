//! `include_file`: the resolver the caller gives to [`crate::read_with`].
//!
//! The reader opens no file. At an `include_file (name);` statement in a `library` or `cell`
//! group (User Guide Volume 1, R-2020.09, p31) it asks the resolver for the file, reads its
//! statements as if they stood at that place, and goes on. The statements of the included file
//! must balance: it cannot close a group of the including file or leave one open (the
//! reference: an include cannot cross a group boundary).
//!
//! [`FolderIncludes`] is the resolver for files on disk; the file access of `include_file` is
//! there and nowhere in the reader.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Opens the files of `include_file` statements. The caller decides where a name may point:
/// the reader passes the name as written and never builds a path itself.
pub trait Includes {
    /// Opens the file `name` of an `include_file` statement in the file `from` (the path the
    /// read was given, or the path an earlier call returned). Returns the path of the file
    /// opened, which names it in diagnostics and identifies it for cycle detection (two names
    /// of one file must give one path), and its text. The error is the reason the file cannot
    /// be opened; it goes into `LIB0019`.
    ///
    /// # Errors
    ///
    /// The reason, as text, when the name is refused or the file cannot be read.
    fn open(&mut self, from: &Path, name: &str) -> Result<(PathBuf, Arc<str>), String>;
}

/// A file a [`FolderIncludes`] read: its path as the reader names it and its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenedFile {
    /// The path the file was first named by.
    pub path: String,
    /// The bytes of the file.
    pub bytes: Vec<u8>,
}

/// The resolver for files on disk, used by every tool that reads Liberty files with includes.
/// A name is a file name (the reference gives no path, User Guide Volume 1, R-2020.09, p31)
/// that is looked up in the folder of the including file, and the file must lie inside one of
/// the folders it was given (after links are resolved). It opens regular files only and never
/// reads anything else. All file access of `include_file` is here, not in the reader.
#[derive(Debug)]
pub struct FolderIncludes {
    /// The folders of the Liberty files, as absolute paths without links.
    roots: Vec<PathBuf>,
    /// The files opened, once each, in the order they were first opened.
    opened: Vec<OpenedFile>,
    /// One path for each real file: the path it was first named by (a Liberty file of the
    /// read is named by the path it was given), and its text once read. The reader needs one
    /// path per file to find a cycle.
    files: HashMap<PathBuf, (PathBuf, Option<Arc<str>>)>,
}

impl FolderIncludes {
    /// A resolver for the Liberty files `liberty_files`: their folders are the places an
    /// include may come from.
    #[must_use]
    pub fn new(liberty_files: &[&Path]) -> Self {
        let mut roots: Vec<PathBuf> = Vec::new();
        let mut files = HashMap::new();
        for f in liberty_files {
            let dir = f.parent().filter(|p| !p.as_os_str().is_empty());
            if let Ok(dir) = std::fs::canonicalize(dir.unwrap_or(Path::new(".")))
                && !roots.contains(&dir)
            {
                roots.push(dir);
            }
            if let Ok(real) = std::fs::canonicalize(f) {
                files
                    .entry(real)
                    .or_insert_with(|| ((*f).to_path_buf(), None));
            }
        }
        FolderIncludes {
            roots,
            opened: Vec::new(),
            files,
        }
    }

    /// The files opened so far that are not Liberty files the resolver was given, once each, in
    /// the order they were first opened.
    #[must_use]
    pub fn opened(&self) -> &[OpenedFile] {
        &self.opened
    }
}

impl Includes for FolderIncludes {
    fn open(&mut self, from: &Path, name: &str) -> Result<(PathBuf, Arc<str>), String> {
        let mut parts = Path::new(name).components();
        if !matches!(
            (parts.next(), parts.next()),
            (Some(std::path::Component::Normal(_)), None)
        ) {
            return Err(
                "only a file name is allowed, no path (Liberty User Guide Volume 1, R-2020.09, p31)"
                    .to_owned(),
            );
        }
        let folder = from.parent().filter(|p| !p.as_os_str().is_empty());
        let path = folder.unwrap_or(Path::new(".")).join(name);
        let real = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;
        if !self.roots.iter().any(|r| real.starts_with(r)) {
            return Err("the file is outside the folders of the Liberty files".to_owned());
        }
        let known = self.files.get(&real).cloned();
        if let Some((first, Some(text))) = &known {
            return Ok((first.clone(), text.clone()));
        }
        // A fifo or a device in the folder would block the read.
        if !std::fs::metadata(&real)
            .map_err(|e| e.to_string())?
            .is_file()
        {
            return Err("the file is not a regular file".to_owned());
        }
        let bytes = std::fs::read(&real).map_err(|e| e.to_string())?;
        let text: Arc<str> = std::str::from_utf8(&bytes)
            .map_err(|_| "the file is not UTF-8 text".to_owned())?
            .into();
        // A Liberty file of the read is an input already; it is read again only to be found
        // as a cycle.
        let first = if let Some((first, None)) = known {
            first
        } else {
            self.opened.push(OpenedFile {
                path: path.display().to_string(),
                bytes,
            });
            path
        };
        self.files.insert(real, (first.clone(), Some(text.clone())));
        Ok((first, text))
    }
}
