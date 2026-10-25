//! The built-in commands: `db.stats` and `db.migrate`.

use std::path::Path;

use sc_api::command::{Command, CommandKind, CommandMeta, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_db::checkpoint::{CheckpointError, migrate};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

/// Adds the built-in commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    reg.add(Box::new(StatsCmd));
    reg.add(Box::new(MigrateCmd));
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

/// The parameters of `db.migrate`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DbMigrateParams {
    /// The checkpoint to migrate.
    pub path: String,
    /// Where to write the result. Without it, `path` is replaced.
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

/// The migration list is empty, so no older-schema upgrade is tested yet (issue #52).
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
        }
    }

    fn run(&self, _: &mut Ctx, p: DbMigrateParams) -> Result<DbMigrated, Diagnostic> {
        let scratch = tempfile::tempdir().map_err(|e| io_error(&p.path, &e))?;
        let from = Path::new(&p.path);
        let found = match &p.out {
            Some(out) => migrate(from, Path::new(out), scratch.path())?,
            None => migrate_in_place(from, scratch.path())?,
        };
        Ok(DbMigrated {
            found,
            current: sc_db::checkpoint::SCHEMA_VERSION,
        })
    }
}

/// Migrates `path` into a temporary file in its directory, then renames it over `path`.
/// The rename is atomic on one file system. The temporary directory is removed on every exit.
fn migrate_in_place(path: &Path, scratch: &Path) -> Result<u32, CheckpointError> {
    let name = path.to_string_lossy();
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let tmp = tempfile::Builder::new()
        .prefix(".db-migrate-")
        .tempdir_in(dir)
        .map_err(|e| io_error(&name, &e))?;
    let target = tmp.path().join("migrated.sccp");
    let found = migrate(path, &target, scratch)?;
    std::fs::rename(&target, path).map_err(|e| io_error(&name, &e))?;
    Ok(found)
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
        write(&ctx.db, CheckpointHash::root(b"t"), "test", &path).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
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
        let mut ctx = Ctx::new(Db::new());
        let e = run(&reg, "db.migrate", &mut ctx, json!({"path": bad})).unwrap_err();
        assert_eq!(e.code.as_str(), "DB0102");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
