//! The step store: where the runner keeps each step's output design.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use craft_api::diag::Diagnostic;
use craft_api::fact::FactSet;
use craft_db::Db;
use craft_db::checkpoint::{self, CheckpointHash, Digest, OwnedCheckpoint, Reader};
use craft_worker::Workers;

use crate::codes::{
    CHECKPOINT_OUTSIDE_RUN, CHECKPOINT_UNRESOLVED, STORE_ALIAS, STORE_BUILD, STORE_BUILD_HERMETIC,
    STORE_HASH, STORE_MISSING,
};
use crate::flow::StepPath;
use crate::rundir::{RunDir, checkpoints_in};
use crate::sections::section_registry;
use crate::sink::io_error;
use craft_cmd_base::BuildId;

/// The tool version a checkpoint records and a resume compares:
/// `"<build> workers:<blake3 hex of the canonical JSON of Workers::identity()>"`. A set
/// without pins hashes the empty object, so a checkpoint made with other pins fails the same
/// check as one made by another build.
///
/// # Panics
/// Never: the identity is a map of strings.
#[must_use]
#[allow(
    clippy::expect_used,
    reason = "a map of strings always serialises to JSON"
)]
pub fn tool_version(build: &BuildId, workers: &Workers) -> String {
    let pins = serde_json::to_value(workers.identity()).expect("a map of strings is JSON");
    let hash = blake3::hash(&craft_api::json::canonical_bytes(&pins));
    format!("{} workers:{}", build.text, hash.to_hex())
}

/// A design loaded from a checkpoint.
#[derive(Debug)]
pub struct Loaded {
    /// The design.
    pub db: Db,
    /// The design facts recorded in the checkpoint.
    pub facts: FactSet,
    /// Notes found while loading, such as `APP0603`.
    pub notes: Vec<Diagnostic>,
}

/// Saves and loads the output design of each step.
pub trait StepStore: Send {
    /// Whether this store supports explicit owned recovery baselines. Pure capability check.
    /// A supporting store must implement save, discard and the pure exact owner query,
    /// including owners retained after a failed or partially published save.
    fn supports_recovery_baselines(&self) -> bool {
        false
    }

    /// Reports an exact Pending or Ready recovery owner without filesystem access.
    fn owns_recovery_baseline(&self, _step: &StepPath, _hash: CheckpointHash) -> bool {
        false
    }

    /// Saves a Session recovery baseline without adopting or replacing another file.
    /// # Errors
    /// `APP1101` for unsupported stores, or an ownership, encoding or I/O error.
    fn save_recovery_baseline(
        &mut self,
        _step: &StepPath,
        _hash: CheckpointHash,
        _facts: FactSet,
        _db: &Db,
    ) -> Result<(), Diagnostic> {
        Err(Diagnostic::new(
            crate::codes::RECOVERY_UNSUPPORTED,
            "store does not support recovery baselines",
        ))
    }

    /// Removes only the matching recovery owner created by this store.
    /// # Errors
    /// `APP1101` for unsupported stores, or an ownership or I/O error.
    fn discard_recovery_baseline(
        &mut self,
        _step: &StepPath,
        _hash: CheckpointHash,
    ) -> Result<(), Diagnostic> {
        Err(Diagnostic::new(
            crate::codes::RECOVERY_UNSUPPORTED,
            "store does not support recovery baselines",
        ))
    }
    /// Writes the output of `step`.
    ///
    /// # Errors
    /// `IO0002` or a `DB01xx` code if the file cannot be written.
    fn save(
        &mut self,
        step: &StepPath,
        hash: CheckpointHash,
        facts: FactSet,
        db: &Db,
    ) -> Result<(), Diagnostic>;

    /// Loads the design a step starts from.
    ///
    /// # Errors
    /// `APP0601` if there is none, `APP0602` if its hash is not `hash`, `APP0605` under
    /// `--hermetic` if another build wrote it, or a `DB01xx` code if the file is bad.
    fn load(&self, step: &StepPath, hash: CheckpointHash) -> Result<Loaded, Diagnostic>;

    /// Records that the output of `step` is the output of `input`, so no checkpoint of its
    /// own is needed. `hash` is the hash of `step`, `input_hash` that of `input`. Returns
    /// false if the store cannot do that, for example because `input` is not held by this
    /// run; the caller then calls [`StepStore::save`].
    ///
    /// # Errors
    /// `IO0002` or `APP0504`/`APP0505` if the alias cannot be written.
    fn alias(
        &mut self,
        _step: &StepPath,
        _hash: CheckpointHash,
        _input: &StepPath,
        _input_hash: CheckpointHash,
    ) -> Result<bool, Diagnostic> {
        Ok(false)
    }
}

/// The largest alias file: three short lines.
const ALIAS_MAX: u64 = 1024;

/// What the alias file of a query step holds: its own hash and the step and hash of the
/// checkpoint that holds its design.
#[derive(Debug)]
struct Alias {
    hash: CheckpointHash,
    source: StepPath,
    source_hash: CheckpointHash,
}

fn parse_hex(s: &str) -> Option<CheckpointHash> {
    if s.len() != 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(s.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(CheckpointHash(Digest(out)))
}

impl Alias {
    fn text(&self) -> String {
        format!(
            "hash {}\nsource {}\nsource_hash {}\n",
            self.hash,
            self.source.as_str(),
            self.source_hash
        )
    }

    fn parse(text: &str) -> Option<Alias> {
        let mut lines = text.strip_suffix('\n')?.split('\n');
        let hash = parse_hex(lines.next()?.strip_prefix("hash ")?)?;
        let source = StepPath::parse(lines.next()?.strip_prefix("source ")?).ok()?;
        let source_hash = parse_hex(lines.next()?.strip_prefix("source_hash ")?)?;
        if lines.next().is_some() {
            return None;
        }
        Some(Alias {
            hash,
            source,
            source_hash,
        })
    }
}

fn damaged(step: &StepPath, why: &str) -> Diagnostic {
    let mut d = Diagnostic::new(
        STORE_ALIAS,
        format!(
            "the alias file for step `{}` is damaged: {why}",
            step.as_str()
        ),
    );
    d.step = Some(step.as_str().to_owned());
    d
}

/// Removes a file; one that is not there is fine.
fn remove_file(path: &Path) -> Result<(), Diagnostic> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(io_error("remove", path, &e)),
        _ => Ok(()),
    }
}

fn alias_file_of(checkpoints: &Path, step: &StepPath) -> PathBuf {
    checkpoints.join(format!("{}.alias", step.as_str()))
}

/// Reads and parses an alias file. It never reads more than [`ALIAS_MAX`] bytes.
fn read_alias(path: &Path, step: &StepPath) -> Result<Alias, Diagnostic> {
    let f = std::fs::File::open(path).map_err(|e| io_error("read", path, &e))?;
    let mut bytes = Vec::new();
    f.take(ALIAS_MAX + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_error("read", path, &e))?;
    if bytes.len() as u64 > ALIAS_MAX {
        return Err(damaged(step, "it is too large"));
    }
    let text = String::from_utf8(bytes).map_err(|_| damaged(step, "it is not text"))?;
    Alias::parse(&text).ok_or_else(|| damaged(step, "it does not have the three expected lines"))
}

fn wrong_hash(step: &StepPath, got: CheckpointHash, want: CheckpointHash) -> Diagnostic {
    let mut d = Diagnostic::new(
        STORE_HASH,
        format!(
            "the stored checkpoint for step `{}` has hash {got}, expected {want}: a knob, param, \
             input file, pipeline or the step path changed",
            step.as_str()
        ),
    );
    d.step = Some(step.as_str().to_owned());
    d
}

/// Loads the design of `step` from the folder `dir` of a run: its checkpoint, or the
/// checkpoint its alias names. `None` if the folder holds neither.
fn load_in(
    dir: &Path,
    step: &StepPath,
    hash: CheckpointHash,
    tool: &str,
    hermetic: bool,
) -> Result<Option<Loaded>, Diagnostic> {
    let own = file_of(dir, step);
    if own.is_file() {
        return load_copy(&own, step, hash, tool, hermetic).map(Some);
    }
    let alias = alias_file_of(dir, step);
    if !alias.is_file() {
        return Ok(None);
    }
    let a = read_alias(&alias, step)?;
    if a.hash != hash {
        return Err(wrong_hash(step, a.hash, hash));
    }
    let source = file_of(dir, &a.source);
    if !source.is_file() {
        return Err(source_missing(step, &a.source));
    }
    via(
        step,
        &a.source,
        load_copy(&source, &a.source, a.source_hash, tool, hermetic),
    )
    .map(Some)
}

/// The error for an alias whose source checkpoint is not there.
fn source_missing(step: &StepPath, source: &StepPath) -> Diagnostic {
    let mut d = Diagnostic::new(
        STORE_MISSING,
        format!(
            "no stored checkpoint for step `{}`: its alias source `{}` is missing",
            step.as_str(),
            source.as_str()
        ),
    );
    d.step = Some(step.as_str().to_owned());
    d
}

/// Names the query step `step` in the result of loading its alias source `source`: a changed
/// source is `APP0602` and a missing one `APP0601`, both on `step`, and the notes are about
/// `step` too.
fn via(
    step: &StepPath,
    source: &StepPath,
    r: Result<Loaded, Diagnostic>,
) -> Result<Loaded, Diagnostic> {
    let name = step.as_str().to_owned();
    match r {
        Ok(mut l) => {
            for n in &mut l.notes {
                n.message = format!("{} (alias source of query step `{name}`)", n.message);
                n.step = Some(name.clone());
            }
            Ok(l)
        }
        Err(d) if d.code() == STORE_HASH => {
            let mut e = Diagnostic::new(
                STORE_HASH,
                format!(
                    "the alias source `{}` of query step `{name}` has changed: {}",
                    source.as_str(),
                    d.message
                ),
            );
            e.step = Some(name);
            Err(e)
        }
        Err(d) if d.code() == STORE_MISSING => Err(source_missing(step, source)),
        Err(d) => Err(d),
    }
}

fn file_of(checkpoints: &Path, step: &StepPath) -> PathBuf {
    checkpoints.join(format!("{}.sckpt", step.as_str()))
}

fn check_hash(r: &Reader, want: CheckpointHash, step: &StepPath) -> Result<(), Diagnostic> {
    if r.hash() == want {
        return Ok(());
    }
    let mut d = Diagnostic::new(
        STORE_HASH,
        format!(
            "the stored checkpoint for step `{}` has hash {}, expected {want}: a knob, param, \
             input file or the step path changed",
            step.as_str(),
            r.hash()
        ),
    );
    d.step = Some(step.as_str().to_owned());
    Err(d)
}

/// Loads a file this process did not write: copy it, map the copy, then check it.
fn load_copy(
    path: &Path,
    step: &StepPath,
    hash: CheckpointHash,
    tool: &str,
    hermetic: bool,
) -> Result<Loaded, Diagnostic> {
    let scratch =
        tempfile::tempdir().map_err(|e| io_error("create a scratch folder for", path, &e))?;
    let r = Reader::open_copy(path, scratch.path())?;
    check_hash(&r, hash, step)?;
    checked_reader(&r, step, tool, hermetic)
}

/// Load trusted service input using the same copied reader and identity checks as resume.
///
/// # Errors
/// The diagnostics of the checkpoint reader.
#[cfg(unix)]
pub fn load_service_input(
    path: &Path,
    tool: &str,
    hermetic: bool,
) -> Result<(Loaded, CheckpointHash), Diagnostic> {
    let step = StepPath::parse("session_input.initial")?;
    load_file(path, &step, tool, hermetic)
}

/// Loads the checkpoint file `path`, which this process did not write, by copy-then-map, and
/// returns it with its hash. `name` names it in the messages.
///
/// # Errors
/// `IO0002` if the scratch folder cannot be made; the diagnostics of the checkpoint reader;
/// `APP0605` under `hermetic` for another build.
pub(crate) fn load_file(
    path: &Path,
    name: &StepPath,
    tool: &str,
    hermetic: bool,
) -> Result<(Loaded, CheckpointHash), Diagnostic> {
    let scratch =
        tempfile::tempdir().map_err(|e| io_error("create a scratch folder for", path, &e))?;
    let reader = Reader::open_copy(path, scratch.path())?;
    let loaded = checked_reader(&reader, name, tool, hermetic)?;
    Ok((loaded, reader.hash()))
}

fn checked_reader(
    r: &Reader,
    step: &StepPath,
    tool: &str,
    hermetic: bool,
) -> Result<Loaded, Diagnostic> {
    let mut notes = Vec::new();
    if r.tool_version() != tool {
        let msg = format!(
            "the checkpoint for step `{}` was written by `{}`, this run is `{tool}`",
            step.as_str(),
            r.tool_version(),
        );
        let mut d = if hermetic {
            Diagnostic::new(STORE_BUILD_HERMETIC, msg)
        } else {
            Diagnostic::new(STORE_BUILD, msg)
        };
        d.step = Some(step.as_str().to_owned());
        if hermetic {
            return Err(d);
        }
        notes.push(d);
    }
    let db = Db::from_checkpoint(r, &section_registry())?;
    Ok(Loaded {
        db,
        facts: r.facts(),
        notes,
    })
}

fn missing(step: &StepPath, why: &str) -> Diagnostic {
    let mut d = Diagnostic::new(
        STORE_MISSING,
        format!("no stored checkpoint for step `{}`: {why}", step.as_str()),
    );
    d.step = Some(step.as_str().to_owned());
    d
}

/// Loads the input of a step from `<input_run>/checkpoints/<step>.sckpt`.
///
/// The file is copied into a scratch folder before it is mapped, so changes to the source
/// later do not affect the design. It needs no run directory, so it can run before one
/// exists.
///
/// # Errors
/// `APP0601` without an input run or file, `APP0602` for another hash, `APP0605` under
/// `hermetic` for another build or other worker pins (`tool` is [`tool_version`]), or a
/// `DB01xx` code for a bad file.
pub fn load_input(
    input_run: Option<&Path>,
    step: &StepPath,
    hash: CheckpointHash,
    tool: &str,
    hermetic: bool,
) -> Result<Loaded, Diagnostic> {
    let run = input_run.ok_or_else(|| missing(step, "no input run was given"))?;
    let dir = checkpoints_in(run);
    load_in(&dir, step, hash, tool, hermetic)?.ok_or_else(|| {
        missing(
            step,
            &format!("`{}` does not exist", file_of(&dir, step).display()),
        )
    })
}

/// The path of the checkpoint that holds the design of `step` in the run directory `run`:
/// its own checkpoint, or the source its alias names. This is what a tool that opens a step
/// (a viewer or a server) loads. The stored hash of the source is checked against the hash
/// the alias records; no step hash is needed.
///
/// # Errors
/// `APP0601` if the run has neither a checkpoint nor an alias for `step`, or the alias source
/// is missing; `APP0602` if the source has another hash than the alias records; `APP0604` for
/// a damaged alias; a `DB01xx` code for a bad checkpoint file.
pub fn resolve_step(run: &Path, step: &StepPath) -> Result<PathBuf, Diagnostic> {
    let dir = checkpoints_in(run);
    let own = file_of(&dir, step);
    if own.is_file() {
        return Ok(own);
    }
    let alias = alias_file_of(&dir, step);
    if !alias.is_file() {
        return Err(missing(
            step,
            "the run holds neither a checkpoint nor an alias",
        ));
    }
    let a = read_alias(&alias, step)?;
    let source = file_of(&dir, &a.source);
    if !source.is_file() {
        return Err(source_missing(step, &a.source));
    }
    let scratch =
        tempfile::tempdir().map_err(|e| io_error("create a scratch folder for", &source, &e))?;
    let r = Reader::open_copy(&source, scratch.path())?;
    via(
        step,
        &a.source,
        check_hash(&r, a.source_hash, &a.source).map(|()| Loaded {
            db: Db::new(),
            facts: r.facts(),
            notes: Vec::new(),
        }),
    )?;
    Ok(source)
}

/// A [`StepStore`] that keeps checkpoints in a run directory.
///
/// Every constructor takes a [`RunDir`], so the files it owns can only be in a run
/// directory (issue #31). Anything else is read by copy-then-map.
#[derive(Debug)]
pub struct CheckpointStore {
    root: PathBuf,
    checkpoints: PathBuf,
    input: Option<PathBuf>,
    tool: String,
    hermetic: bool,
    owned: BTreeMap<String, OwnedCheckpoint>,
    aliases: BTreeMap<String, Alias>,
    recovery: BTreeMap<String, RecoveryOwner>,
    /// Keeps the folder of [`CheckpointStore::temp`] alive.
    #[allow(
        dead_code,
        reason = "held only so that dropping the store removes the folder"
    )]
    _held_temp: Option<tempfile::TempDir>,
}

#[derive(Debug)]
struct RecoveryOwner {
    hash: CheckpointHash,
    file: Option<OwnedCheckpoint>,
    ready: bool,
}

fn recovery_conflict(step: &StepPath) -> Diagnostic {
    Diagnostic::new(
        crate::codes::RECOVERY_OWNERSHIP,
        format!(
            "recovery baseline `{}` has no matching exclusive owner",
            step.as_str()
        ),
    )
}

impl CheckpointStore {
    /// A store in `run`. `input` is the directory of another run to load inputs from. The
    /// checkpoints record, and a resume compares, [`tool_version`] of `build` and `workers`.
    #[must_use]
    pub fn new(
        run: &RunDir,
        input: Option<PathBuf>,
        build: &BuildId,
        workers: &Workers,
        hermetic: bool,
    ) -> CheckpointStore {
        CheckpointStore {
            root: run.root().to_path_buf(),
            checkpoints: run.checkpoints(),
            input,
            tool: tool_version(build, workers),
            hermetic,
            owned: BTreeMap::new(),
            aliases: BTreeMap::new(),
            recovery: BTreeMap::new(),
            _held_temp: None,
        }
    }

    /// A store in a new run directory inside a temporary folder, for sessions without a run
    /// directory. The folder is removed when the store is dropped.
    ///
    /// # Errors
    /// `IO0002` if the folder cannot be created.
    pub fn temp(build: &BuildId, workers: &Workers) -> Result<CheckpointStore, Diagnostic> {
        CheckpointStore::temp_resuming(build, workers, None, false)
    }

    /// Like [`CheckpointStore::temp`], but reads the inputs it did not write from the run
    /// directory `input`, and treats a checkpoint of another build as an error if `hermetic`.
    ///
    /// # Errors
    /// `IO0002` if the folder cannot be created.
    pub fn temp_resuming(
        build: &BuildId,
        workers: &Workers,
        input: Option<PathBuf>,
        hermetic: bool,
    ) -> Result<CheckpointStore, Diagnostic> {
        let dir = tempfile::tempdir()
            .map_err(|e| io_error("create", Path::new("a temporary folder"), &e))?;
        let run = RunDir::create(&dir.path().join("run"))?;
        let store = CheckpointStore::new(&run, input, build, workers, hermetic);
        Ok(CheckpointStore {
            _held_temp: Some(dir),
            ..store
        })
    }
}

impl CheckpointStore {
    /// The file that holds the checkpoint of `step` in this store.
    #[must_use]
    pub fn file_of(&self, step: &StepPath) -> PathBuf {
        file_of(&self.checkpoints, step)
    }

    /// The path to write the checkpoint of `step` to: the file name inside the canonical
    /// `checkpoints` folder, which must be the `checkpoints` folder of the canonical run
    /// directory. A link at the file path is not followed: the writer renames over it.
    fn owned_path(&self, step: &StepPath) -> Result<PathBuf, Diagnostic> {
        Ok(self
            .owned_dir(step)?
            .join(format!("{}.sckpt", step.as_str())))
    }

    /// The canonical `checkpoints` folder, checked as for [`CheckpointStore::owned_path`].
    fn owned_dir(&self, step: &StepPath) -> Result<PathBuf, Diagnostic> {
        let refuse = |why: String| {
            let mut d = Diagnostic::new(
                CHECKPOINT_OUTSIDE_RUN,
                format!(
                    "the checkpoint for step `{}` would be written outside the run directory: {why}",
                    step.as_str()
                ),
            );
            d.step = Some(step.as_str().to_owned());
            d
        };
        let real = |p: &Path, name: &str| {
            p.canonicalize().map_err(|e| {
                let mut d = Diagnostic::new(
                    CHECKPOINT_UNRESOLVED,
                    format!(
                        "the checkpoint for step `{}` cannot be written: the {name} cannot be resolved ({e})",
                        step.as_str()
                    ),
                );
                d.step = Some(step.as_str().to_owned());
                d
            })
        };
        let root = real(&self.root, "run directory")?;
        let dir = real(&self.checkpoints, "`checkpoints` folder")?;
        if dir != root.join("checkpoints") {
            return Err(refuse(
                "the `checkpoints` folder is not the `checkpoints` folder of the run directory"
                    .to_owned(),
            ));
        }
        Ok(dir)
    }
}

impl StepStore for CheckpointStore {
    fn owns_recovery_baseline(&self, step: &StepPath, hash: CheckpointHash) -> bool {
        self.recovery
            .get(step.as_str())
            .is_some_and(|owner| owner.hash == hash)
    }

    fn supports_recovery_baselines(&self) -> bool {
        true
    }

    fn save_recovery_baseline(
        &mut self,
        step: &StepPath,
        hash: CheckpointHash,
        facts: FactSet,
        db: &Db,
    ) -> Result<(), Diagnostic> {
        let path = self.owned_path(step)?;
        if self.owned.contains_key(step.as_str()) || self.aliases.contains_key(step.as_str()) {
            return Err(recovery_conflict(step));
        }
        if let Some(owner) = self.recovery.get_mut(step.as_str()) {
            if owner.hash != hash {
                return Err(recovery_conflict(step));
            }
            if owner.ready {
                return Ok(());
            }
            if let Some(file) = &owner.file {
                file.sync_parent()
                    .map_err(|e| io_error("sync", &path, &e))?;
                owner.ready = true;
                return Ok(());
            }
        } else {
            if std::fs::symlink_metadata(&path).is_ok()
                || std::fs::symlink_metadata(alias_file_of(&self.owned_dir(step)?, step)).is_ok()
            {
                return Err(recovery_conflict(step));
            }
            self.recovery.insert(
                step.as_str().to_owned(),
                RecoveryOwner {
                    hash,
                    file: None,
                    ready: false,
                },
            );
        }
        match checkpoint::write_noclobber(db, hash, &self.tool, facts, &path) {
            Ok(written) => {
                if let Some(owner) = self.recovery.get_mut(step.as_str()) {
                    owner.file = Some(written.file);
                    owner.ready = true;
                }
                Ok(())
            }
            Err(error) => {
                if let Some(owner) = self.recovery.get_mut(step.as_str()) {
                    owner.file = error.published;
                }
                Err(error.error.into())
            }
        }
    }

    fn discard_recovery_baseline(
        &mut self,
        step: &StepPath,
        hash: CheckpointHash,
    ) -> Result<(), Diagnostic> {
        let path = self.owned_path(step)?;
        let owner = self
            .recovery
            .get(step.as_str())
            .filter(|owner| owner.hash == hash)
            .ok_or_else(|| recovery_conflict(step))?;
        // A pre-publication failure owns no destination, even if another writer now
        // placed matching bytes there. Ownership is never inferred from contents.
        if owner.file.is_some() {
            remove_file(&path)?;
        }
        self.recovery.remove(step.as_str());
        Ok(())
    }

    fn save(
        &mut self,
        step: &StepPath,
        hash: CheckpointHash,
        facts: FactSet,
        db: &Db,
    ) -> Result<(), Diagnostic> {
        if self.recovery.contains_key(step.as_str()) {
            return Err(recovery_conflict(step));
        }
        let path = self.owned_path(step)?;
        let written = checkpoint::write(db, hash, &self.tool, facts, &path)?;
        self.owned.insert(step.as_str().to_owned(), written.file);
        // A step has a checkpoint or an alias, never both.
        self.aliases.remove(step.as_str());
        remove_file(&alias_file_of(&self.owned_dir(step)?, step))
    }

    fn alias(
        &mut self,
        step: &StepPath,
        hash: CheckpointHash,
        input: &StepPath,
        input_hash: CheckpointHash,
    ) -> Result<bool, Diagnostic> {
        if self.recovery.contains_key(step.as_str()) {
            return Err(recovery_conflict(step));
        }
        // The design must be in this run: a run directory is read alone by a later resume.
        let recovery_input = self
            .recovery
            .get(input.as_str())
            .is_some_and(|owner| owner.ready && owner.hash == input_hash);
        let (source, source_hash) = if self.owned.contains_key(input.as_str()) || recovery_input {
            (input.clone(), input_hash)
        } else if let Some(a) = self.aliases.get(input.as_str()) {
            (a.source.clone(), a.source_hash)
        } else {
            return Ok(false);
        };
        let alias = Alias {
            hash,
            source,
            source_hash,
        };
        let dir = self.owned_dir(step)?;
        let path = alias_file_of(&dir, step);
        let write = || -> std::io::Result<()> {
            let mut f = tempfile::NamedTempFile::new_in(&dir)?;
            f.write_all(alias.text().as_bytes())?;
            f.persist(&path).map_err(|e| e.error)?;
            Ok(())
        };
        write().map_err(|e| io_error("write", &path, &e))?;
        self.aliases.insert(step.as_str().to_owned(), alias);
        // A step has a checkpoint or an alias, never both.
        self.owned.remove(step.as_str());
        remove_file(&file_of(&dir, step))?;
        Ok(true)
    }

    fn load(&self, step: &StepPath, hash: CheckpointHash) -> Result<Loaded, Diagnostic> {
        if let Some(owner) = self.recovery.get(step.as_str()) {
            if owner.hash != hash || !owner.ready {
                return Err(recovery_conflict(step));
            }
            let file = owner.file.as_ref().ok_or_else(|| recovery_conflict(step))?;
            let r = Reader::open_owned(file)?;
            check_hash(&r, hash, step)?;
            return Ok(Loaded {
                db: Db::from_checkpoint(&r, &section_registry())?,
                facts: r.facts(),
                notes: Vec::new(),
            });
        }
        if let Some(a) = self.aliases.get(step.as_str()) {
            if a.hash != hash {
                return Err(wrong_hash(step, a.hash, hash));
            }
            return via(step, &a.source, self.load(&a.source, a.source_hash));
        }
        if let Some(file) = self.owned.get(step.as_str()) {
            let r = Reader::open_owned(file)?;
            check_hash(&r, hash, step)?;
            return Ok(Loaded {
                db: Db::from_checkpoint(&r, &section_registry())?,
                facts: r.facts(),
                notes: Vec::new(),
            });
        }
        if let Some(l) = load_in(&self.checkpoints, step, hash, &self.tool, self.hermetic)? {
            return Ok(l);
        }
        load_input(self.input.as_deref(), step, hash, &self.tool, self.hermetic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::fact::Fact;
    use craft_db::tables::MasterRef;

    fn build() -> BuildId {
        BuildId::from_parts("0.0.0", Some("abc"), false)
    }

    fn tool() -> String {
        tool_version(&build(), &Workers::default())
    }

    fn step() -> StepPath {
        StepPath::parse("place.global").unwrap()
    }

    fn hash(s: &str) -> CheckpointHash {
        CheckpointHash::root(s.as_bytes())
    }

    fn design() -> Db {
        let mut db = Db::new();
        let mut t = db.begin();
        let m = t.add_module("top");
        t.add_inst(craft_db::ROOT_SCOPE, "u0", m, MasterRef::Module(m))
            .unwrap();
        t.add_inst(craft_db::ROOT_SCOPE, "u1", m, MasterRef::Module(m))
            .unwrap();
        let _ = t.commit("test");
        db
    }

    fn insts(db: &Db) -> u32 {
        db.snapshot().design.insts.len()
    }

    fn facts() -> FactSet {
        let mut f = FactSet::new();
        f.insert(Fact::ALL[0]);
        f
    }

    #[test]
    fn recovery_ownership_cannot_adopt_matching_foreign_or_ordinary_files() {
        let mut store = CheckpointStore::temp(&build(), &Workers::default()).unwrap();
        let path = StepPath::parse("session_recovery.r1").unwrap();
        let db = design();
        let h = hash("recovery");
        store.save(&path, h, facts(), &db).unwrap();
        let file = store.owned_path(&path).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        assert!(
            store
                .save_recovery_baseline(&path, h, facts(), &db)
                .is_err()
        );
        assert!(store.discard_recovery_baseline(&path, h).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        store.owned.clear();
        assert!(
            store
                .save_recovery_baseline(&path, h, facts(), &db)
                .is_err()
        );
        assert!(store.discard_recovery_baseline(&path, h).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        let source = StepPath::parse("ordinary.source").unwrap();
        store.save(&source, h, facts(), &db).unwrap();
        assert!(store.alias(&path, h, &source, h).unwrap());
        let alias = alias_file_of(&store.owned_dir(&path).unwrap(), &path);
        let bytes = std::fs::read(&alias).unwrap();
        assert!(
            store
                .save_recovery_baseline(&path, h, facts(), &db)
                .is_err()
        );
        assert!(store.discard_recovery_baseline(&path, h).is_err());
        assert_eq!(std::fs::read(alias).unwrap(), bytes);
    }

    #[test]
    fn recovery_owns_exact_identity_and_protects_ordinary_writes() {
        let mut store = CheckpointStore::temp(&build(), &Workers::default()).unwrap();
        let path = StepPath::parse("session_recovery.r1").unwrap();
        let db = design();
        let h = hash("recovery");
        assert!(store.supports_recovery_baselines());
        store
            .save_recovery_baseline(&path, h, facts(), &db)
            .unwrap();
        let file = store.owned_path(&path).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        store
            .save_recovery_baseline(&path, h, facts(), &db)
            .unwrap();
        assert!(store.save(&path, h, facts(), &db).is_err());
        assert!(store.alias(&path, h, &path, h).is_err());
        assert!(
            store
                .discard_recovery_baseline(&path, hash("wrong"))
                .is_err()
        );
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        let loaded = store.load(&path, h).unwrap();
        assert_eq!(insts(&loaded.db), insts(&db));
        std::fs::remove_file(&file).unwrap();
        store.discard_recovery_baseline(&path, h).unwrap();
        assert!(store.recovery.is_empty());
        assert!(store.discard_recovery_baseline(&path, h).is_err());
    }

    #[test]
    fn recovery_retries_a_retained_post_publication_owner_without_rewriting() {
        let mut store = CheckpointStore::temp(&build(), &Workers::default()).unwrap();
        let path = StepPath::parse("session_recovery.r1").unwrap();
        let file = store.owned_path(&path).unwrap();
        let h = hash("recovery");
        let written = checkpoint::write_noclobber(&design(), h, &tool(), facts(), &file).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        store.recovery.insert(
            path.as_str().to_owned(),
            RecoveryOwner {
                hash: h,
                file: Some(written.file),
                ready: false,
            },
        );
        assert!(store.load(&path, h).is_err());
        // The same ownership state is installed when directory sync fails after publish.
        store
            .save_recovery_baseline(&path, h, FactSet::new(), &Db::new())
            .unwrap();
        assert_eq!(std::fs::read(file).unwrap(), bytes);
        assert_eq!(store.load(&path, h).unwrap().facts, facts());
        assert!(store.recovery[&path.as_str().to_owned()].ready);
    }

    #[cfg(unix)]
    #[test]
    fn recovery_cleanup_failure_retains_one_owner_and_prepublication_failure_owns_no_target() {
        use std::os::unix::fs::PermissionsExt;
        let mut store = CheckpointStore::temp(&build(), &Workers::default()).unwrap();
        let path = StepPath::parse("session_recovery.r1").unwrap();
        let h = hash("recovery");
        let db = design();
        store
            .save_recovery_baseline(&path, h, facts(), &db)
            .unwrap();
        let dir = store.owned_dir(&path).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let failed = store.discard_recovery_baseline(&path, h);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = failed.unwrap_err();
        assert_eq!(error.code().as_str(), "IO0002");
        assert_eq!(store.recovery.len(), 1);
        assert!(store.recovery[path.as_str()].file.is_some());
        store.discard_recovery_baseline(&path, h).unwrap();
        assert!(store.recovery.is_empty());
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let failed = store.save_recovery_baseline(&path, h, facts(), &db);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(failed.unwrap_err().code().as_str(), "DB0101");
        assert!(store.recovery[path.as_str()].file.is_none());
        let file = store.owned_path(&path).unwrap();
        let foreign = checkpoint::write(&db, h, &tool(), facts(), &file).unwrap();
        let bytes = std::fs::read(&file).unwrap();
        store.discard_recovery_baseline(&path, h).unwrap();
        assert_eq!(std::fs::read(file).unwrap(), bytes);
        drop(foreign);
    }

    /// A finished run directory holding the step, written by `tool`.
    fn finished(tool: &str) -> (tempfile::TempDir, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("run")).unwrap();
        let path = run.checkpoints().join("place.global.sckpt");
        checkpoint::write(&design(), hash("a"), tool, facts(), &path).unwrap();
        let root = run.root().to_path_buf();
        (t, root)
    }

    fn truncate(path: &Path) {
        std::fs::File::create(path).unwrap();
    }

    fn pinned(version: &str) -> Workers {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join("workers.json");
        let text = serde_json::json!({
            "format": 1,
            "workers": {"sat": {"path": "/opt/sat", "version": version, "blake3": "cd".repeat(32)}}
        });
        std::fs::write(&manifest, text.to_string()).unwrap();
        Workers::from_manifest(&manifest).unwrap()
    }

    #[test]
    fn tool_version_names_build_and_pin_hash() {
        let empty = blake3::hash(b"{}").to_hex().to_string();
        assert_eq!(
            tool_version(&build(), &Workers::default()),
            format!("{} workers:{empty}", build().text)
        );
        let a = tool_version(&build(), &pinned("1"));
        let b = tool_version(&build(), &pinned("2"));
        assert_ne!(a, b);
        assert_ne!(a, tool());
        assert!(a.starts_with(&format!("{} workers:", build().text)), "{a}");
        assert_eq!(a, tool_version(&build(), &pinned("1")));
    }

    #[test]
    fn other_worker_pins_note_and_fail_hermetic() {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let mut s = CheckpointStore::new(&run, None, &build(), &pinned("1"), false);
        s.save(&step(), hash("a"), facts(), &design()).unwrap();
        let path = run.checkpoints().join("place.global.sckpt");
        let other = tool_version(&build(), &pinned("2"));
        let l = load_copy(&path, &step(), hash("a"), &other, false).unwrap();
        assert_eq!(l.notes.len(), 1);
        assert_eq!(l.notes[0].code().as_str(), "APP0603");
        let msg = &l.notes[0].message;
        let written = tool_version(&build(), &pinned("1"));
        assert!(
            msg.ends_with(&format!(
                "was written by `{written}`, this run is `{other}`"
            )),
            "{msg}"
        );
        let e = load_copy(&path, &step(), hash("a"), &other, true).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0605");
        let same = tool_version(&build(), &pinned("1"));
        assert!(load_copy(&path, &step(), hash("a"), &same, true).is_ok());
    }

    #[test]
    fn store_round_trips_word_and_bit() {
        use std::sync::Arc;

        let mut db = design();
        let mut word = craft_word::WordIr::new();
        let wm = word.add_module("top").unwrap();
        word.add_op(wm, craft_word::OpSpec::Undef { width: 3 }, None, None)
            .unwrap();
        let mut bit = craft_bit::BitIr::new();
        let bm = bit.add_module("top");
        let a = bit.add_input(bm, "a", 0).unwrap();
        bit.add_output(bm, "y", 0, a.not()).unwrap();
        let mut t = db.begin();
        t.set_extension(Arc::new(word)).unwrap();
        t.set_extension(Arc::new(bit)).unwrap();
        let _ = t.commit("ir");
        let mut s = CheckpointStore::temp(&build(), &Workers::default()).unwrap();
        s.save(&step(), hash("a"), facts(), &db).unwrap();
        let l = s.load(&step(), hash("a")).unwrap();
        assert!(l.db.snapshot().design.content_eq(&db.snapshot().design));
        let new = l.db.snapshot();
        assert!(!new.design.extensions.contains_key("word.golden"));
    }

    #[test]
    fn save_then_load() {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let mut s = CheckpointStore::new(&run, None, &build(), &Workers::default(), false);
        s.save(&step(), hash("a"), facts(), &design()).unwrap();
        assert!(run.checkpoints().join("place.global.sckpt").is_file());
        let l = s.load(&step(), hash("a")).unwrap();
        assert_eq!(insts(&l.db), 2);
        assert_eq!(l.facts, facts());
        assert_eq!(l.notes.len(), 0);
    }

    #[test]
    fn load_missing() {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let s = CheckpointStore::new(&run, None, &build(), &Workers::default(), false);
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code().as_str(),
            "APP0601"
        );
        let s = CheckpointStore::new(
            &run,
            Some(t.path().to_path_buf()),
            &build(),
            &Workers::default(),
            false,
        );
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code().as_str(),
            "APP0601"
        );
    }

    #[test]
    fn load_wrong_hash() {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let mut s = CheckpointStore::new(&run, None, &build(), &Workers::default(), false);
        s.save(&step(), hash("a"), facts(), &design()).unwrap();
        assert_eq!(
            s.load(&step(), hash("b")).unwrap_err().code().as_str(),
            "APP0602"
        );
        let (_t, input) = finished(&tool());
        assert_eq!(
            load_input(Some(&input), &step(), hash("b"), &tool(), false)
                .unwrap_err()
                .code()
                .as_str(),
            "APP0602"
        );
    }

    #[test]
    fn input_copy_survives_truncation() {
        let (_t, input) = finished(&tool());
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let s = CheckpointStore::new(
            &run,
            Some(input.clone()),
            &build(),
            &Workers::default(),
            false,
        );
        let l = s.load(&step(), hash("a")).unwrap();
        truncate(&input.join("checkpoints/place.global.sckpt"));
        assert_eq!(insts(&l.db), 2);
        let e = s.load(&step(), hash("a")).unwrap_err();
        assert!(
            e.code().as_str().starts_with("DB01"),
            "{}",
            e.code().as_str()
        );
    }

    const OUTSIDE: &str = "would be written outside the run directory: the `checkpoints` folder is not the `checkpoints` folder of the run directory";

    #[cfg(unix)]
    fn refused_through_link(link_to: &str) {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let elsewhere = t.path().join(link_to);
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::remove_dir(run.checkpoints()).unwrap();
        std::os::unix::fs::symlink(&elsewhere, run.checkpoints()).unwrap();
        let mut s = CheckpointStore::new(&run, None, &build(), &Workers::default(), false);
        let e = s.save(&step(), hash("a"), facts(), &design()).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0504");
        assert_eq!(e.step.as_deref(), Some("place.global"));
        assert!(e.message.ends_with(OUTSIDE), "{}", e.message);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code().as_str(),
            "APP0601"
        );
    }

    #[cfg(unix)]
    #[test]
    fn checkpoints_folder_linked_outside_is_refused() {
        refused_through_link("elsewhere");
    }

    #[cfg(unix)]
    #[test]
    fn checkpoints_folder_linked_into_the_run_dir_is_refused() {
        refused_through_link("r/work");
    }

    #[cfg(unix)]
    #[test]
    fn leftover_link_at_the_checkpoint_path_is_replaced() {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let target = t.path().join("target.sckpt");
        std::fs::write(&target, b"keep").unwrap();
        let file = run.checkpoints().join("place.global.sckpt");
        std::os::unix::fs::symlink(&target, &file).unwrap();
        let mut s = CheckpointStore::new(&run, None, &build(), &Workers::default(), false);
        s.save(&step(), hash("a"), facts(), &design()).unwrap();
        assert!(!std::fs::symlink_metadata(&file).unwrap().is_symlink());
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
        assert_eq!(insts(&s.load(&step(), hash("a")).unwrap().db), 2);
    }

    #[test]
    fn unresolvable_checkpoints_folder_names_no_host_path() {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        std::fs::remove_dir(run.checkpoints()).unwrap();
        let mut s = CheckpointStore::new(&run, None, &build(), &Workers::default(), false);
        let e = s.save(&step(), hash("a"), facts(), &design()).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0505");
        assert!(
            e.message
                .contains("the `checkpoints` folder cannot be resolved ("),
            "{}",
            e.message
        );
        let host = t.path().to_string_lossy().into_owned();
        assert!(!e.message.contains(&host), "{}", e.message);
    }

    #[test]
    fn stray_checkpoint_is_copied() {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let path = run.checkpoints().join("place.global.sckpt");
        checkpoint::write(&design(), hash("a"), &tool(), facts(), &path).unwrap();
        let s = CheckpointStore::new(&run, None, &build(), &Workers::default(), false);
        let l = s.load(&step(), hash("a")).unwrap();
        truncate(&path);
        assert_eq!(insts(&l.db), 2);
    }

    #[test]
    fn load_input_needs_no_run_dir() {
        let (_t, input) = finished(&tool());
        let l = load_input(Some(&input), &step(), hash("a"), &tool(), true).unwrap();
        assert_eq!(insts(&l.db), 2);
        assert_eq!(l.facts, facts());
        let e = load_input(None, &step(), hash("a"), &tool(), false).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0601");
    }

    #[test]
    fn other_build_notes() {
        let (_t, input) = finished("other");
        let l = load_input(Some(&input), &step(), hash("a"), &tool(), false).unwrap();
        assert_eq!(l.notes.len(), 1);
        assert_eq!(l.notes[0].code().as_str(), "APP0603");
        assert_eq!(l.notes[0].severity(), craft_api::diag::Severity::Note);
        let e = load_input(Some(&input), &step(), hash("a"), &tool(), true).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0605");
        assert_eq!(e.severity(), craft_api::diag::Severity::Error);
    }

    #[test]
    fn temp_store_round_trips() {
        let mut s = CheckpointStore::temp(&build(), &Workers::default()).unwrap();
        s.save(&step(), hash("a"), facts(), &design()).unwrap();
        assert_eq!(insts(&s.load(&step(), hash("a")).unwrap().db), 2);
    }

    fn loading_store(
        stray_tool: Option<(&str, &str)>,
        input: Option<PathBuf>,
        hermetic: bool,
    ) -> (tempfile::TempDir, CheckpointStore) {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        if let Some((tool, h)) = stray_tool {
            let path = run.checkpoints().join("place.global.sckpt");
            checkpoint::write(&design(), hash(h), tool, facts(), &path).unwrap();
        }
        let s = CheckpointStore::new(&run, input, &build(), &Workers::default(), hermetic);
        (t, s)
    }

    #[test]
    fn load_notes_from_both_branches() {
        let (_a, s) = loading_store(Some(("other", "a")), None, false);
        let l = s.load(&step(), hash("a")).unwrap();
        assert_eq!(l.notes[0].code().as_str(), "APP0603");
        let (_b, input) = finished("other");
        let (_c, s) = loading_store(None, Some(input), false);
        let l = s.load(&step(), hash("a")).unwrap();
        assert_eq!(l.notes[0].code().as_str(), "APP0603");
    }

    #[test]
    fn load_passes_hermetic_on() {
        let (_a, s) = loading_store(Some(("other", "a")), None, true);
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code().as_str(),
            "APP0605"
        );
        let (_b, input) = finished("other");
        let (_c, s) = loading_store(None, Some(input), true);
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code().as_str(),
            "APP0605"
        );
    }

    #[test]
    fn stray_with_wrong_hash_errors_despite_good_input() {
        let (_b, input) = finished(&tool());
        let (_a, s) = loading_store(Some((&tool(), "x")), Some(input), false);
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code().as_str(),
            "APP0602"
        );
    }

    #[test]
    fn valid_stray_is_preferred_over_input() {
        // The input run is from another build, so using it would add a note.
        let (_b, input) = finished("other");
        let (_a, s) = loading_store(Some((&tool(), "a")), Some(input), false);
        let l = s.load(&step(), hash("a")).unwrap();
        assert_eq!(l.notes.len(), 0);
    }

    fn query() -> StepPath {
        StepPath::parse("report.q").unwrap()
    }

    #[test]
    fn alias_loads_the_design_of_its_source() {
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let mut s = CheckpointStore::new(&run, None, &build(), &Workers::default(), false);
        s.save(&step(), hash("a"), facts(), &design()).unwrap();
        assert!(s.alias(&query(), hash("b"), &step(), hash("a")).unwrap());
        // An alias of the alias names the checkpoint, not the alias.
        let q2 = StepPath::parse("report.q2").unwrap();
        assert!(s.alias(&q2, hash("c"), &query(), hash("b")).unwrap());
        let text = std::fs::read_to_string(run.checkpoints().join("report.q2.alias")).unwrap();
        assert_eq!(
            text,
            format!(
                "hash {}\nsource place.global\nsource_hash {}\n",
                hash("c"),
                hash("a")
            )
        );
        assert!(!run.checkpoints().join("report.q.sckpt").exists());
        let l = s.load(&q2, hash("c")).unwrap();
        assert_eq!(insts(&l.db), 2);
        assert_eq!(l.facts, facts());
        assert_eq!(
            s.load(&q2, hash("x")).unwrap_err().code().as_str(),
            "APP0602"
        );
        // A later run reads the files alone.
        let (_a, later) = loading_store(None, Some(run.root().to_path_buf()), false);
        let l = later.load(&q2, hash("c")).unwrap();
        assert_eq!(insts(&l.db), 2);
        let e = later.load(&q2, hash("x")).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0602");
    }

    #[test]
    fn alias_of_a_step_this_run_does_not_hold_is_refused() {
        let (_b, input) = finished(&tool());
        let t = tempfile::tempdir().unwrap();
        let run = RunDir::create(&t.path().join("r")).unwrap();
        let mut s = CheckpointStore::new(&run, Some(input), &build(), &Workers::default(), false);
        assert!(!s.alias(&query(), hash("b"), &step(), hash("a")).unwrap());
        assert!(!run.checkpoints().join("report.q.alias").exists());
    }

    #[test]
    fn damaged_alias_text_is_refused() {
        let good = format!("hash {}\nsource a\nsource_hash {}\n", hash("a"), hash("b"));
        assert!(Alias::parse(&good).is_some());
        let up = good.to_uppercase();
        for bad in [
            String::new(),
            good.trim_end().to_owned(),
            good.replace("source a", "source A"),
            good.replace("source a", "source a/b"),
            good.replace(&hash("a").to_string(), "abc"),
            format!("{good}extra\n"),
            up,
        ] {
            assert!(Alias::parse(&bad).is_none(), "{bad:?}");
        }
    }
}
