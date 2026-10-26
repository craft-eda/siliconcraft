//! The built-in commands: `db.stats`, `db.migrate`, `lib.build` and `design.uniquify`.

use std::path::{Path, PathBuf};

use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_db::checkpoint::{CheckpointError, migrate};
use sc_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, build_files};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::buildid::BuildId;
use crate::codes;
use crate::registry::Registry;

/// Adds the built-in commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry, build: &BuildId) {
    reg.add(Box::new(StatsCmd));
    reg.add(Box::new(MigrateCmd));
    reg.add(Box::new(UniquifyCmd));
    reg.add(Box::new(LibBuildCmd {
        build: build.clone(),
    }));
}

/// The parameters of `db.stats`: none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DbStatsParams {}

/// The output of `db.stats`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DbStats {
    /// The step epoch of the latest snapshot, or `None` when it is older than the step start.
    pub epoch: Option<u64>,
    /// Live modules.
    pub modules: u32,
    /// Live instances.
    pub insts: u32,
    /// Live nets.
    pub nets: u32,
    /// Live pins.
    pub pins: u32,
}

/// Counts the rows of a table that are alive.
fn live<'a>(alive: impl Iterator<Item = &'a bool>) -> u32 {
    // A table has at most `u32::MAX` rows, so the count cannot overflow.
    alive.fold(0, |n, a| n + u32::from(*a))
}

struct StatsCmd;

impl Command<Ctx> for StatsCmd {
    type Params = DbStatsParams;
    type Output = DbStats;

    fn meta(&self) -> CommandMeta {
        CommandMeta {
            id: "db.stats",
            doc: "Counts the live rows of the design and gives the step epoch.",
            kind: CommandKind::Query,
            undoable: false,
            cancellable: false,
            stability: Stability::Stable,
            knobs: &[],
            inputs: &[],
            outputs: &[],
            requires: &[],
            provides: &[],
            invalidates: &[],
        }
    }

    fn run(&self, ctx: &mut Ctx, _: DbStatsParams) -> Result<DbStats, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        Ok(DbStats {
            epoch: ctx.db.step_epoch(snap.epoch).map(|e| e.0),
            modules: live(d.modules.alive.iter()),
            insts: live(d.insts.alive.iter()),
            nets: live(d.nets.alive.iter()),
            pins: live(d.pins.alive.iter()),
        })
    }
}

/// The parameters of `design.uniquify`: none.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DesignUniquifyParams {}

/// The output of `design.uniquify`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DesignUniquified {
    /// The number of module copies made.
    pub copies: u32,
}

struct UniquifyCmd;

impl Command<Ctx> for UniquifyCmd {
    type Params = DesignUniquifyParams;
    type Output = DesignUniquified;

    fn meta(&self) -> CommandMeta {
        CommandMeta {
            id: "design.uniquify",
            doc: "Copies shared modules so that every module reached from the top has exactly one instance. The instance with the lowest ID keeps the original; a copy is named `<name>_<k>`.",
            kind: CommandKind::Mutation,
            undoable: true,
            cancellable: false,
            stability: Stability::Experimental,
            knobs: &[],
            inputs: &[],
            outputs: &[],
            requires: &[Fact::Netlist],
            provides: &[],
            invalidates: &[Fact::Placed, Fact::Legal, Fact::Parasitics],
        }
    }

    fn run(&self, ctx: &mut Ctx, _: DesignUniquifyParams) -> Result<DesignUniquified, Diagnostic> {
        let mut t = ctx.db.begin();
        let copies = sc_db::uniquify(&mut t).map_err(Diagnostic::from)?;
        if copies > 0 {
            let _ = t.commit("design.uniquify");
        }
        Ok(DesignUniquified { copies })
    }
}

/// The parameters of `db.migrate`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DbMigrateParams {
    /// The checkpoint to migrate.
    pub path: String,
    /// Where to write the result. Without it, `path` is replaced, which a flow of more than one step refuses (`APP0306`).
    pub out: Option<String>,
}

/// The output of `db.migrate`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DbMigrated {
    /// The schema version of the input.
    pub found: u32,
    /// The schema version of the output.
    pub current: u32,
}

// The migration list is empty, so no older-schema upgrade is tested yet.
struct MigrateCmd;

impl Command<Ctx> for MigrateCmd {
    type Params = DbMigrateParams;
    type Output = DbMigrated;

    fn meta(&self) -> CommandMeta {
        CommandMeta {
            id: "db.migrate",
            doc: "Brings a checkpoint to the current schema version. Only schema version 1 exists, so a valid checkpoint is verified and copied unchanged.",
            kind: CommandKind::Query,
            undoable: false,
            cancellable: false,
            stability: Stability::Stable,
            knobs: &[],
            inputs: &["path"],
            outputs: &["out"],
            requires: &[],
            provides: &[],
            invalidates: &[],
        }
    }

    fn run(&self, _: &mut Ctx, p: DbMigrateParams) -> Result<DbMigrated, Diagnostic> {
        let scratch = tempfile::tempdir().map_err(|e| io_error(&p.path, &e))?;
        let from = Path::new(&p.path);
        let reg = crate::sections::section_registry();
        let found = match &p.out {
            Some(out) => migrate(from, Path::new(out), scratch.path(), &reg)?,
            None => migrate(from, from, scratch.path(), &reg)?,
        };
        Ok(DbMigrated {
            found,
            current: sc_db::checkpoint::SCHEMA_VERSION,
        })
    }
}

/// The parameters of `lib.build`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibBuildParams {
    /// The Liberty file.
    pub liberty: String,
    /// The technology LEF file.
    pub tech_lef: String,
    /// The cell LEF files.
    pub cell_lefs: Vec<String>,
    /// Where to write the `.sclib` file.
    pub out: String,
}

/// The output of `lib.build`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LibBuilt {
    /// The identity of the library, `blake3:<hex>`.
    pub digest: String,
    /// The input hash of the build, `blake3:<hex>`. It includes the tool version.
    pub input_hash: String,
    /// The `.sclib` file that was written.
    pub out: String,
}

/// Emits every diagnostic but the first error and returns that error as the failure of the
/// command. The runner records the returned error once, so it is not also emitted. Without an
/// error, everything is emitted and the failure is the internal error `APP0801`, which names
/// `what`.
pub(crate) fn fail(ctx: &mut Ctx, diags: Vec<Diagnostic>, what: &str) -> Diagnostic {
    let first = diags.iter().position(|d| d.severity == Severity::Error);
    let mut failure = None;
    for (i, d) in diags.into_iter().enumerate() {
        if Some(i) == first {
            failure = Some(d);
        } else {
            ctx.env.emit(d);
        }
    }
    failure.unwrap_or_else(|| {
        Diagnostic::error(
            codes::SILENT_FAILURE,
            format!("{what} failed without an error diagnostic"),
        )
    })
}

/// `lib.build` lives here and not in `sc-libbuild`, which cannot depend on the kernel context.
struct LibBuildCmd {
    /// The build id, the tool version of the library.
    build: BuildId,
}

pub(crate) fn blake3_text(bytes: [u8; 32]) -> String {
    format!("blake3:{}", blake3::Hash::from_bytes(bytes).to_hex())
}

impl Command<Ctx> for LibBuildCmd {
    type Params = LibBuildParams;
    type Output = LibBuilt;

    fn meta(&self) -> CommandMeta {
        CommandMeta {
            id: "lib.build",
            doc: "Builds a compiled library (`.sclib`) from a Liberty file, a technology LEF file and cell LEF files. It writes a file and changes no design state.",
            kind: CommandKind::Query,
            undoable: false,
            cancellable: false,
            stability: Stability::Experimental,
            knobs: &["lib.fit"],
            inputs: &["liberty", "tech_lef", "cell_lefs"],
            outputs: &["out"],
            requires: &[],
            provides: &[],
            invalidates: &[],
        }
    }

    fn run(&self, ctx: &mut Ctx, p: LibBuildParams) -> Result<LibBuilt, Diagnostic> {
        let knobs = LibFitKnobs::from_values(&ctx.env.knobs)?.fit_knobs();
        let cells: Vec<PathBuf> = p.cell_lefs.iter().map(PathBuf::from).collect();
        let built = build_files(
            Path::new(&p.liberty),
            Path::new(&p.tech_lef),
            &cells,
            Path::new(&p.out),
            &knobs,
            &self.build.text,
        );
        match built {
            Ok(b) => {
                for d in b.diags {
                    ctx.env.emit(d);
                }
                Ok(LibBuilt {
                    digest: blake3_text(b.digest),
                    input_hash: blake3_text(b.input_hash),
                    out: p.out,
                })
            }
            Err(diags) => Err(fail(ctx, diags, &format!("building `{}`", p.out))),
        }
    }
}

fn io_error(path: &str, e: &std::io::Error) -> CheckpointError {
    CheckpointError::Io {
        path: path.to_owned(),
        kind: e.kind(),
        message: e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Diagnostic;
    use sc_api::fact::FactSet;
    use sc_api::knob::Knobs;
    use sc_db::Db;
    use sc_db::MasterRef;
    use sc_db::checkpoint::{CheckpointHash, Reader, SCHEMA_VERSION, write};
    use serde_json::json;

    use super::*;
    use crate::BuildId;

    fn ctx_with_insts() -> Ctx {
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        t.add_inst("u0", top, MasterRef::Module(top)).unwrap();
        let dead = t.add_inst("u1", top, MasterRef::Module(top)).unwrap();
        t.add_inst("u2", top, MasterRef::Module(top)).unwrap();
        t.delete_inst(dead).unwrap();
        let _ = t.commit("setup");
        Ctx::new(db)
    }

    fn checkpoint(dir: &Path) -> String {
        let ctx = ctx_with_insts();
        let path = dir.join("in.sccp");
        write(
            &ctx.db,
            CheckpointHash::root(b"t"),
            "test",
            FactSet::new(),
            &path,
        )
        .unwrap();
        path.to_string_lossy().into_owned()
    }

    fn build_id() -> BuildId {
        BuildId::from_parts("0.0.0", None, false)
    }

    fn standard() -> Registry {
        Registry::standard(&build_id()).unwrap()
    }

    fn run(
        reg: &Registry,
        id: &str,
        ctx: &mut Ctx,
        p: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    #[test]
    fn standard_has_builtins() {
        let reg = standard();
        for id in ["db.stats", "db.migrate"] {
            assert!(reg.command(id).is_some(), "{id}");
        }
        assert_eq!(reg.command("db.migrate").unwrap().meta().inputs, ["path"]);
        assert_eq!(reg.command("db.migrate").unwrap().meta().outputs, ["out"]);
    }

    #[test]
    fn design_uniquify_contract() {
        let reg = standard();
        let m = reg.command("design.uniquify").unwrap().meta();
        assert_eq!(m.kind, CommandKind::Mutation);
        assert!(m.undoable && !m.cancellable);
        assert_eq!(m.stability, Stability::Experimental);
        assert!(m.knobs.is_empty() && m.inputs.is_empty() && m.outputs.is_empty());
        assert_eq!(m.requires, [Fact::Netlist]);
        assert_eq!(m.provides, []);
        assert_eq!(m.invalidates, [Fact::Placed, Fact::Legal, Fact::Parasitics]);
    }

    #[test]
    fn design_uniquify_runs() {
        let reg = standard();
        let mut ctx = Ctx::new(Db::new());
        let e = run(&reg, "design.uniquify", &mut ctx, json!({})).unwrap_err();
        assert_eq!(e.code.as_str(), "DB0013");
        let e = run(&reg, "design.uniquify", &mut ctx, json!({"x": 1})).unwrap_err();
        assert_eq!(e.code.as_str(), "API0001");
        let mut t = ctx.db.begin();
        let leaf = t.add_module("leaf");
        let top = t.add_module("top");
        t.add_inst("a", top, MasterRef::Module(leaf)).unwrap();
        t.add_inst("b", top, MasterRef::Module(leaf)).unwrap();
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("setup");
        let out = run(&reg, "design.uniquify", &mut ctx, json!({})).unwrap();
        assert_eq!(out["copies"], 1);
        ctx.db.undo().unwrap();
        let out = run(&reg, "db.stats", &mut ctx, json!({})).unwrap();
        assert_eq!(out["modules"], 2);
    }

    #[test]
    fn design_uniquify_without_copies_commits_nothing() {
        let reg = standard();
        let mut ctx = Ctx::new(Db::new());
        let mut t = ctx.db.begin();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let _ = t.commit("setup");
        let out = run(&reg, "design.uniquify", &mut ctx, json!({})).unwrap();
        assert_eq!(out["copies"], 0);
        // The newest group is the setup, not an empty uniquify group.
        ctx.db.undo().unwrap();
        let out = run(&reg, "db.stats", &mut ctx, json!({})).unwrap();
        assert_eq!(out["modules"], 0);
    }

    #[test]
    fn db_stats_counts() {
        let reg = standard();
        let mut ctx = ctx_with_insts();
        let out = run(&reg, "db.stats", &mut ctx, json!({})).unwrap();
        assert_eq!(out["insts"], 2);
        assert_eq!(out["modules"], 1);
        ctx.db.start_step();
        let mut t = ctx.db.begin();
        t.add_module("m2");
        let _ = t.commit("m2");
        let out = run(&reg, "db.stats", &mut ctx, json!({})).unwrap();
        assert_eq!(out["epoch"], 1);
        assert_eq!(out["modules"], 2);
    }

    #[test]
    fn db_stats_rejects_unknown_param() {
        let reg = standard();
        let mut ctx = ctx_with_insts();
        let e = run(&reg, "db.stats", &mut ctx, json!({"x": 1})).unwrap_err();
        assert_eq!(e.code.as_str(), "API0001");
    }

    #[test]
    fn db_migrate_current() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let from = checkpoint(dir.path());
        let out = dir.path().join("out.sccp");
        let mut ctx = Ctx::new(Db::new());
        let r = run(
            &reg,
            "db.migrate",
            &mut ctx,
            json!({"path": from, "out": out}),
        )
        .unwrap();
        assert_eq!(r["found"], SCHEMA_VERSION);
        assert_eq!(r["current"], SCHEMA_VERSION);
        Reader::open_copy(&out, dir.path()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn db_migrate_in_place() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let from = checkpoint(dir.path());
        let mut ctx = Ctx::new(Db::new());
        let inode = |p: &str| std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(p).unwrap());
        let before = inode(&from);
        let r = run(&reg, "db.migrate", &mut ctx, json!({"path": from})).unwrap();
        assert_eq!(r["found"], SCHEMA_VERSION);
        assert_ne!(inode(&from), before, "the file was replaced by rename");
        Reader::open_copy(Path::new(&from), dir.path()).unwrap();
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["in.sccp"]);
    }

    #[test]
    fn db_migrate_fixit_params() {
        let d: Diagnostic = CheckpointError::OldSchema {
            path: "x.sccp".into(),
            found: 1,
            current: 2,
        }
        .into();
        let fix = &d.fixits[0];
        assert_eq!(fix.command, "db.migrate");
        let p: DbMigrateParams = serde_json::from_value(fix.params.clone()).unwrap();
        assert_eq!(p.path, "x.sccp");
        assert!(p.out.is_none());
    }

    #[test]
    fn db_migrate_not_a_checkpoint() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("bad.sccp");
        std::fs::write(
            &bad,
            b"not a checkpoint at all, but long enough to hold a header ........",
        )
        .unwrap();
        let before = std::fs::read(&bad).unwrap();
        let mut ctx = Ctx::new(Db::new());
        let e = run(&reg, "db.migrate", &mut ctx, json!({"path": bad})).unwrap_err();
        assert_eq!(std::fs::read(&bad).unwrap(), before);
        assert_eq!(e.code.as_str(), "DB0102");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// The standard registry plus a `t.read` command that reads one input file.
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct ReadParams {
        path: String,
    }

    struct ReadCmd;

    impl Command<Ctx> for ReadCmd {
        type Params = ReadParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta {
                id: "t.read",
                doc: "A test command.",
                kind: CommandKind::Query,
                undoable: false,
                cancellable: false,
                stability: Stability::Experimental,
                knobs: &[],
                inputs: &["path"],
                outputs: &[],
                requires: &[],
                provides: &[],
                invalidates: &[],
            }
        }

        fn run(&self, _: &mut Ctx, p: ReadParams) -> Result<(), Diagnostic> {
            drop(p.path);
            Ok(())
        }
    }

    fn lib_reg() -> Registry {
        let mut reg = Registry::new();
        for krate in crate::codes::registered() {
            for table in krate.codes {
                reg.add_codes(table);
            }
        }
        reg.add_knobs(crate::knobs::RunKnobs::defs());
        reg.add_knobs(crate::knobs::DiagKnobs::defs());
        reg.add_knobs(LibFitKnobs::defs());
        add_all(&mut reg, &build_id());
        reg.add(Box::new(ReadCmd));
        reg.finish().unwrap()
    }

    fn lib_ctx() -> Ctx {
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs() {
            ctx.env.knobs.insert(d.name, d.default);
        }
        ctx
    }

    /// Three input files with the given bytes, and the path of the output.
    struct Files {
        dir: tempfile::TempDir,
    }

    impl Files {
        fn new(liberty: &[u8]) -> Files {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(dir.path().join("a.lib"), liberty).unwrap();
            std::fs::write(dir.path().join("t.tlef"), b"not a lef").unwrap();
            std::fs::write(dir.path().join("c.lef"), b"also not a lef").unwrap();
            Files { dir }
        }

        fn path(&self, name: &str) -> String {
            self.dir.path().join(name).display().to_string()
        }

        fn params(&self, out: &str) -> serde_json::Value {
            json!({
                "liberty": self.path("a.lib"),
                "tech_lef": self.path("t.tlef"),
                "cell_lefs": [self.path("c.lef")],
                "out": self.path(out),
            })
        }
    }

    fn lib_flow(f: &Files, out: &str) -> String {
        format!(
            "[[step]]\npath = \"lib\"\ncommand = \"lib.build\"\n\
             params = {{ liberty = {:?}, tech_lef = {:?}, cell_lefs = [{:?}], out = {:?} }}\n\
             [[step]]\npath = \"use\"\ncommand = \"t.read\"\nparams = {{ path = {:?} }}\n",
            f.path("a.lib"),
            f.path("t.tlef"),
            f.path("c.lef"),
            f.path(out),
            f.path(out)
        )
    }

    fn prepared(text: &str, set: &[&str], from: Option<&str>) -> crate::prepare::Prepared {
        let reg = lib_reg();
        let flow = crate::flow::Flow::parse(text, "f.toml", &reg).unwrap();
        let opts = crate::prepare::RunOptions {
            from: from.map(str::to_owned),
            to: None,
            set: set
                .iter()
                .map(|s| crate::resolve::parse_set(s).unwrap())
                .collect(),
            hermetic: false,
            python: false,
            build: build_id(),
            workers: sc_worker::Workers::default(),
        };
        crate::prepare::prepare(&reg, &flow, &opts).unwrap()
    }

    #[test]
    fn standard_has_lib_build() {
        let reg = standard();
        let m = reg.command("lib.build").unwrap().meta();
        assert_eq!(m.knobs, ["lib.fit"]);
        assert_eq!(m.inputs, ["liberty", "tech_lef", "cell_lefs"]);
        assert_eq!(m.outputs, ["out"]);
        assert!(m.requires.is_empty() && m.provides.is_empty() && m.invalidates.is_empty());
        assert!(reg.knob("lib.fit.gain_min").is_some());
    }

    #[test]
    fn fail_without_an_error_is_app0801() {
        let mut ctx = lib_ctx();
        let warn = Diagnostic::warning(sc_io::IO0002, "w");
        let e = super::fail(&mut ctx, vec![warn.clone()], "doing x");
        assert_eq!(e.code.as_str(), "APP0801");
        assert!(e.message.contains("doing x"), "{}", e.message);
        let (events, _) = ctx.env.events.take_sorted();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].2, warn);
    }

    #[test]
    fn lib_build_reports_every_diagnostic() {
        let reg = standard();
        let f = Files::new(b"library (x) { cell (");
        let p = f.params("o.sclib");
        let expected = sc_libbuild::build_files(
            Path::new(&f.path("a.lib")),
            Path::new(&f.path("t.tlef")),
            &[std::path::PathBuf::from(f.path("c.lef"))],
            Path::new(&f.path("o.sclib")),
            &sc_libbuild::FitKnobs::default(),
            &build_id().text,
        )
        .unwrap_err();
        assert!(expected.len() > 1, "{expected:?}");
        let mut ctx = lib_ctx();
        let first = run(&reg, "lib.build", &mut ctx, p).unwrap_err();
        let (events, _) = ctx.env.events.take_sorted();
        let mut got: Vec<Diagnostic> = events.into_iter().map(|(_, _, d)| d).collect();
        got.push(first.clone());
        for d in &expected {
            assert_eq!(got.iter().filter(|g| *g == d).count(), 1, "{d:?}");
        }
        assert_eq!(got.len(), expected.len());
        // The returned error is the first error and is not also an event.
        let first_error = expected
            .iter()
            .find(|d| d.severity == sc_api::diag::Severity::Error)
            .unwrap();
        assert_eq!(&first, first_error);
        assert!(!std::path::Path::new(&f.path("o.sclib")).exists());
    }

    #[test]
    fn lib_build_out_in_hash() {
        let f = Files::new(b"one");
        let base = prepared(&lib_flow(&f, "x.sclib"), &[], None);
        let again = prepared(&lib_flow(&f, "x.sclib"), &[], None);
        assert_eq!(base.hashes.hashes[0], again.hashes.hashes[0]);
        let other_out = prepared(&lib_flow(&f, "y.sclib"), &[], None);
        assert_ne!(base.hashes.hashes[0], other_out.hashes.hashes[0]);
        std::fs::write(f.dir.path().join("a.lib"), b"two").unwrap();
        let changed = prepared(&lib_flow(&f, "x.sclib"), &[], None);
        assert_ne!(base.hashes.hashes[0], changed.hashes.hashes[0]);
    }

    #[test]
    fn produced_input_uses_producer_hash() {
        let f = Files::new(b"one");
        let text = lib_flow(&f, "x.sclib");
        // `x.sclib` does not exist, and `prepare` still succeeds.
        assert!(!Path::new(&f.path("x.sclib")).exists());
        let full = prepared(&text, &[], None);
        // A stale file at the output path is never read: the hashes stay the same.
        std::fs::write(f.path("x.sclib"), b"stale bytes").unwrap();
        let stale = prepared(&text, &[], None);
        assert_eq!(stale.hashes, full.hashes);
        std::fs::remove_file(f.path("x.sclib")).unwrap();
        let producer = full.hashes.hashes[0].unwrap();
        let entry = full.hashes.inputs[1].as_ref().unwrap()["step.path"].clone();
        assert_eq!(entry, json!(format!("step:lib:{producer}")));
        // A `lib.fit` knob changes the producer hash and so the reader hash.
        let knob = prepared(&text, &["lib.fit.gain_samples=17"], None);
        assert_ne!(knob.hashes.hashes[1], full.hashes.hashes[1]);
        // Resuming at the reader gives the reader the same hash.
        let from = prepared(&text, &[], Some("use"));
        assert_eq!(from.hashes.hashes[1], full.hashes.hashes[1]);
    }
}
