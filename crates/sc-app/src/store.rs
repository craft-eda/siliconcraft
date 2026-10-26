//! The step store: where the runner keeps each step's output design.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sc_api::diag::Diagnostic;
use sc_api::fact::FactSet;
use sc_db::Db;
use sc_db::checkpoint::{self, CheckpointHash, OwnedCheckpoint, Reader};
use sc_worker::Workers;

use crate::buildid::BuildId;
use crate::codes::{
    CHECKPOINT_OUTSIDE_RUN, CHECKPOINT_UNRESOLVED, STORE_BUILD, STORE_HASH, STORE_MISSING,
};
use crate::flow::StepPath;
use crate::rundir::{RunDir, checkpoints_in};
use crate::sections::section_registry;
use crate::sink::io_error;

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
    let hash = blake3::hash(&sc_api::json::canonical_bytes(&pins));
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
    /// `APP0601` if there is none, `APP0602` if its hash is not `hash`, `APP0603` under
    /// `--hermetic` if another build wrote it, or a `DB01xx` code if the file is bad.
    fn load(&self, step: &StepPath, hash: CheckpointHash) -> Result<Loaded, Diagnostic>;
}

fn file_of(checkpoints: &Path, step: &StepPath) -> PathBuf {
    checkpoints.join(format!("{}.sckpt", step.as_str()))
}

fn check_hash(r: &Reader, want: CheckpointHash, step: &StepPath) -> Result<(), Diagnostic> {
    if r.hash() == want {
        return Ok(());
    }
    let mut d = Diagnostic::error(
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
    let mut notes = Vec::new();
    if r.tool_version() != tool {
        let msg = format!(
            "the checkpoint for step `{}` was written by `{}`, this run is `{tool}`",
            step.as_str(),
            r.tool_version(),
        );
        let mut d = if hermetic {
            Diagnostic::error(STORE_BUILD, msg)
        } else {
            Diagnostic::note(STORE_BUILD, msg)
        };
        d.step = Some(step.as_str().to_owned());
        if hermetic {
            return Err(d);
        }
        notes.push(d);
    }
    let db = Db::from_checkpoint(&r, &section_registry())?;
    Ok(Loaded {
        db,
        facts: r.facts(),
        notes,
    })
}

fn missing(step: &StepPath, why: &str) -> Diagnostic {
    let mut d = Diagnostic::error(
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
/// `APP0601` without an input run or file, `APP0602` for another hash, `APP0603` under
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
    let path = file_of(&checkpoints_in(run), step);
    if !path.is_file() {
        return Err(missing(
            step,
            &format!("`{}` does not exist", path.display()),
        ));
    }
    load_copy(&path, step, hash, tool, hermetic)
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
    /// Keeps the folder of [`CheckpointStore::temp`] alive.
    #[allow(
        dead_code,
        reason = "held only so that dropping the store removes the folder"
    )]
    _held_temp: Option<tempfile::TempDir>,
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
    /// The path to write the checkpoint of `step` to: the file name inside the canonical
    /// `checkpoints` folder, which must be the `checkpoints` folder of the canonical run
    /// directory. A link at the file path is not followed: the writer renames over it.
    fn owned_path(&self, step: &StepPath) -> Result<PathBuf, Diagnostic> {
        let refuse = |why: String| {
            let mut d = Diagnostic::error(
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
                let mut d = Diagnostic::error(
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
        Ok(dir.join(format!("{}.sckpt", step.as_str())))
    }
}

impl StepStore for CheckpointStore {
    fn save(
        &mut self,
        step: &StepPath,
        hash: CheckpointHash,
        facts: FactSet,
        db: &Db,
    ) -> Result<(), Diagnostic> {
        let path = self.owned_path(step)?;
        let written = checkpoint::write(db, hash, &self.tool, facts, &path)?;
        self.owned.insert(step.as_str().to_owned(), written.file);
        Ok(())
    }

    fn load(&self, step: &StepPath, hash: CheckpointHash) -> Result<Loaded, Diagnostic> {
        if let Some(file) = self.owned.get(step.as_str()) {
            let r = Reader::open_owned(file)?;
            check_hash(&r, hash, step)?;
            return Ok(Loaded {
                db: Db::from_checkpoint(&r, &section_registry())?,
                facts: r.facts(),
                notes: Vec::new(),
            });
        }
        let own = file_of(&self.checkpoints, step);
        if own.is_file() {
            return load_copy(&own, step, hash, &self.tool, self.hermetic);
        }
        load_input(self.input.as_deref(), step, hash, &self.tool, self.hermetic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_api::fact::Fact;
    use sc_db::tables::MasterRef;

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
        t.add_inst("u0", m, MasterRef::Module(m)).unwrap();
        t.add_inst("u1", m, MasterRef::Module(m)).unwrap();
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
        assert_eq!(l.notes[0].code.as_str(), "APP0603");
        let msg = &l.notes[0].message;
        let written = tool_version(&build(), &pinned("1"));
        assert!(
            msg.ends_with(&format!(
                "was written by `{written}`, this run is `{other}`"
            )),
            "{msg}"
        );
        let e = load_copy(&path, &step(), hash("a"), &other, true).unwrap_err();
        assert_eq!(e.code.as_str(), "APP0603");
        let same = tool_version(&build(), &pinned("1"));
        assert!(load_copy(&path, &step(), hash("a"), &same, true).is_ok());
    }

    #[test]
    fn store_round_trips_word_and_bit() {
        use std::sync::Arc;

        let mut db = design();
        let mut word = sc_word::WordIr::new();
        let wm = word.add_module("top").unwrap();
        word.add_op(wm, sc_word::OpSpec::DontCare { width: 3 }, None, None)
            .unwrap();
        let mut bit = sc_bit::BitIr::new();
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
            s.load(&step(), hash("a")).unwrap_err().code.as_str(),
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
            s.load(&step(), hash("a")).unwrap_err().code.as_str(),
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
            s.load(&step(), hash("b")).unwrap_err().code.as_str(),
            "APP0602"
        );
        let (_t, input) = finished(&tool());
        assert_eq!(
            load_input(Some(&input), &step(), hash("b"), &tool(), false)
                .unwrap_err()
                .code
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
        assert!(e.code.as_str().starts_with("DB01"), "{}", e.code.as_str());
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
        assert_eq!(e.code.as_str(), "APP0504");
        assert_eq!(e.step.as_deref(), Some("place.global"));
        assert!(e.message.ends_with(OUTSIDE), "{}", e.message);
        assert_eq!(std::fs::read_dir(&elsewhere).unwrap().count(), 0);
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code.as_str(),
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
        assert_eq!(e.code.as_str(), "APP0505");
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
        assert_eq!(e.code.as_str(), "APP0601");
    }

    #[test]
    fn other_build_notes() {
        let (_t, input) = finished("other");
        let l = load_input(Some(&input), &step(), hash("a"), &tool(), false).unwrap();
        assert_eq!(l.notes.len(), 1);
        assert_eq!(l.notes[0].code.as_str(), "APP0603");
        assert_eq!(l.notes[0].severity, sc_api::diag::Severity::Note);
        let e = load_input(Some(&input), &step(), hash("a"), &tool(), true).unwrap_err();
        assert_eq!(e.code.as_str(), "APP0603");
        assert_eq!(e.severity, sc_api::diag::Severity::Error);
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
        assert_eq!(l.notes[0].code.as_str(), "APP0603");
        let (_b, input) = finished("other");
        let (_c, s) = loading_store(None, Some(input), false);
        let l = s.load(&step(), hash("a")).unwrap();
        assert_eq!(l.notes[0].code.as_str(), "APP0603");
    }

    #[test]
    fn load_passes_hermetic_on() {
        let (_a, s) = loading_store(Some(("other", "a")), None, true);
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code.as_str(),
            "APP0603"
        );
        let (_b, input) = finished("other");
        let (_c, s) = loading_store(None, Some(input), true);
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code.as_str(),
            "APP0603"
        );
    }

    #[test]
    fn stray_with_wrong_hash_errors_despite_good_input() {
        let (_b, input) = finished(&tool());
        let (_a, s) = loading_store(Some((&tool(), "x")), Some(input), false);
        assert_eq!(
            s.load(&step(), hash("a")).unwrap_err().code.as_str(),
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
}
