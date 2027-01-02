//! The read of UPF files into the record: `read_upf`.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use craft_api::diag::{Code, Diagnostic};
use craft_db::Design;
use sc_upf::{DesignView, FileError, Files, Intent, ReadOpts};

use crate::codes::{FILE_TOO_BIG, INPUT_TOO_BIG, NOT_REGULAR, RECORD_EXISTS};
use crate::record::PowerIntent;
use crate::view::{DesignViewOf, no_library};

/// The largest UPF file the resolver reads, in bytes.
pub const MAX_FILE_BYTES: u64 = 256 << 20;

/// The most bytes of all the UPF files of one read together.
pub const MAX_TOTAL_BYTES: u64 = 1 << 30;

/// The most problems the resolver keeps (a read stops at the first one that fails it).
const MAX_PROBLEMS: usize = 16;

/// The resolver of the files of a read. A file named on the command line may be anywhere: its
/// folder becomes an allowed folder. A file that a UPF file loads (relative to the loading
/// file) must be below an allowed folder after symbolic links are resolved.
///
/// Only regular files are read (a pipe or a device has no size, and opening it may block). The
/// bytes read are bounded per file and in total by reading through a limit, whatever the file
/// system says of the size. The reader of `sc-upf` knows three kinds of file error, so a
/// refusal of this resolver is kept as its `PWI` diagnostic in [`FolderFiles::problems`] and
/// `read_upf` reports it.
#[derive(Debug)]
pub struct FolderFiles {
    /// The allowed folders, canonical, in the order the files were named.
    roots: Vec<PathBuf>,
    file_limit: u64,
    total_limit: u64,
    /// Bytes read so far.
    read: u64,
    problems: Arc<Mutex<Vec<Diagnostic>>>,
}

impl Default for FolderFiles {
    fn default() -> Self {
        Self::with_limits(MAX_FILE_BYTES, MAX_TOTAL_BYTES)
    }
}

impl FolderFiles {
    /// A resolver with the given limits in bytes, per file and for all files.
    #[must_use]
    pub fn with_limits(file: u64, total: u64) -> Self {
        FolderFiles {
            roots: Vec::new(),
            file_limit: file,
            total_limit: total,
            read: 0,
            problems: Arc::default(),
        }
    }

    /// The refusals of this resolver, shared so that they can be read after the resolver was
    /// handed to the reader.
    #[must_use]
    pub fn problems(&self) -> Arc<Mutex<Vec<Diagnostic>>> {
        Arc::clone(&self.problems)
    }

    fn refuse(&self, code: Code, why: String) -> FileError {
        if let Ok(mut p) = self.problems.lock()
            && p.len() < MAX_PROBLEMS
        {
            p.push(Diagnostic::new(code, why.clone()));
        }
        FileError::Unreadable(why)
    }
}

impl Files for FolderFiles {
    fn open(&mut self, from: Option<&Path>, name: &str) -> Result<(PathBuf, Arc<str>), FileError> {
        let path = match from {
            Some(f) => f.parent().unwrap_or_else(|| Path::new("")).join(name),
            None => PathBuf::from(name),
        };
        let canon = std::fs::canonicalize(&path).map_err(|e| {
            let why = format!("{}: {e}", path.display());
            if e.kind() == std::io::ErrorKind::NotFound {
                FileError::NotFound(why)
            } else {
                FileError::Unreadable(why)
            }
        })?;
        if from.is_none() {
            if let Some(dir) = canon.parent()
                && !self.roots.iter().any(|r| r == dir)
            {
                self.roots.push(dir.to_path_buf());
            }
        } else if !self.roots.iter().any(|r| canon.starts_with(r)) {
            return Err(FileError::Refused(format!(
                "`{}` is not below the folder of a file named on the command line",
                canon.display()
            )));
        }
        // A stat does not block; opening a pipe for reading does.
        let meta = std::fs::metadata(&canon)
            .map_err(|e| FileError::Unreadable(format!("{}: {e}", path.display())))?;
        if !meta.is_file() {
            return Err(self.refuse(
                NOT_REGULAR,
                format!("{} is not a regular file", path.display()),
            ));
        }
        let file = std::fs::File::open(&canon)
            .map_err(|e| FileError::Unreadable(format!("{}: {e}", path.display())))?;
        // The file may have been replaced between the stat and the open.
        if !file.metadata().is_ok_and(|m| m.is_file()) {
            return Err(self.refuse(
                NOT_REGULAR,
                format!("{} is not a regular file", path.display()),
            ));
        }
        // One byte past the limit tells that the file is larger; the read never goes further.
        let allowed = self
            .file_limit
            .min(self.total_limit.saturating_sub(self.read));
        let mut bytes = Vec::new();
        file.take(allowed.saturating_add(1))
            .read_to_end(&mut bytes)
            .map_err(|e| FileError::Unreadable(format!("{}: {e}", path.display())))?;
        let got = bytes.len() as u64;
        if got > self.file_limit {
            return Err(self.refuse(
                FILE_TOO_BIG,
                format!(
                    "{} is larger than the limit of {} bytes",
                    path.display(),
                    self.file_limit
                ),
            ));
        }
        if got > allowed {
            return Err(self.refuse(
                INPUT_TOO_BIG,
                format!(
                    "{} takes the UPF files past the limit of {} bytes together",
                    path.display(),
                    self.total_limit
                ),
            ));
        }
        self.read += got;
        let text = String::from_utf8(bytes)
            .map_err(|e| FileError::Unreadable(format!("{}: {e}", path.display())))?;
        Ok((path, Arc::from(text)))
    }
}

/// What a read made, for the report of the step.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Power domains.
    pub domains: u32,
    /// Supply ports.
    pub supply_ports: u32,
    /// Supply nets.
    pub supply_nets: u32,
    /// Supply sets.
    pub supply_sets: u32,
    /// Isolation strategies.
    pub isolation: u32,
    /// Level shifter strategies.
    pub level_shifter: u32,
    /// Repeater strategies.
    pub repeater: u32,
    /// Retention strategies.
    pub retention: u32,
    /// Power states, of all objects.
    pub power_states: u32,
    /// Power switches.
    pub switches: u32,
    /// The notes and warnings of the read, by code.
    pub notes: BTreeMap<String, u32>,
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl Counts {
    /// The counts of `intent` and the diagnostics of the read.
    #[must_use]
    pub fn of(intent: &Intent, notes: &[Diagnostic]) -> Counts {
        use sc_upf::model::StrategyKind as K;
        let by = |k: K| {
            count(
                intent
                    .strategies
                    .iter()
                    .filter(|s| s.strategy.kind == k)
                    .count(),
            )
        };
        let mut by_code: BTreeMap<String, u32> = BTreeMap::new();
        for n in notes {
            *by_code.entry(n.code().as_str().to_owned()).or_insert(0) += 1;
        }
        Counts {
            domains: count(intent.domains.len()),
            supply_ports: count(intent.supply_ports.len()),
            supply_nets: count(intent.supply_nets.len()),
            supply_sets: count(intent.supply_sets.len()),
            isolation: by(K::Isolation),
            level_shifter: by(K::LevelShifter),
            repeater: by(K::Repeater),
            retention: by(K::Retention),
            power_states: count(
                intent
                    .power_states
                    .iter()
                    .map(|p| p.item.states.len())
                    .sum::<usize>(),
            ),
            switches: count(intent.switches.len()),
            notes: by_code,
        }
    }
}

/// Reads the UPF `files` against `design` and gives the record and the notes of the read.
///
/// # Errors
/// `PWI0001` when the design has a record, `PWI0002` and `PWI0003` without a top module or a
/// library set, `PWI0005` and `PWI0006` for a hierarchy that cannot be read as scopes,
/// `PWI0010` to `PWI0012` for a file that is no regular file or past a limit, and the
/// diagnostics of the reader and of the resolution.
pub fn read_upf(
    design: &Design,
    files: &[String],
) -> Result<(PowerIntent, Vec<Diagnostic>), Vec<Diagnostic>> {
    if let Some(old) = PowerIntent::of(design) {
        let names: Vec<String> = old
            .intent
            .files
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        return Err(vec![Diagnostic::new(
            RECORD_EXISTS,
            format!(
                "the design has a power intent record already (read from {}); read all the UPF files in one `io.read_upf`",
                names.join(", ")
            ),
        )]);
    }
    let libs = design.libs.as_deref().ok_or_else(|| vec![no_library()])?;
    let view = Arc::new(DesignViewOf::new(design, libs)?);
    let paths: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
    let shared: Arc<dyn DesignView> = view.clone();
    let files = FolderFiles::default();
    let problems = files.problems();
    let refused =
        move || -> Vec<Diagnostic> { problems.lock().map(|p| p.clone()).unwrap_or_default() };
    let read = sc_upf::read(&paths, Box::new(files), shared, &ReadOpts::default());
    let (model, mut notes) = match read {
        Ok(r) => r,
        Err(errs) => {
            // The refusal of the resolver first, then what the reader made of it.
            let mut out = refused();
            out.extend(errs);
            return Err(out);
        }
    };
    let first = refused();
    if !first.is_empty() {
        // A file that was refused fails the read even when the script caught the error.
        return Err(first);
    }
    match sc_upf::resolve(&model, view.as_ref(), 0) {
        Ok((intent, more)) => {
            notes.extend(more);
            Ok((PowerIntent { intent }, notes))
        }
        Err(mut errs) => {
            notes.append(&mut errs);
            Err(notes)
        }
    }
}
