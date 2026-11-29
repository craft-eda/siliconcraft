//! The built-in commands: `db.stats`, `db.migrate`, `lib.build` and `design.uniquify`.

use std::path::{Path, PathBuf};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_db::checkpoint::{CheckpointError, migrate};
use sc_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, build_files_multi};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::buildid::BuildId;
use crate::codes;

/// Adds the built-in commands to `reg`.
pub(crate) fn add_infrastructure(reg: &mut dyn sc_api::command::Registry<Ctx>) {
    reg.add(Box::new(MigrateCmd));
}

/// The commands of this file that move to a command crate (`db.stats`, `design.uniquify`,
/// `lib.build`).
pub(crate) fn add_pending(reg: &mut dyn sc_api::command::Registry<Ctx>, build: &BuildId) {
    reg.add(Box::new(StatsCmd));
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

pub(crate) struct StatsCmd;

impl Command<Ctx> for StatsCmd {
    type Params = DbStatsParams;
    type Output = DbStats;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "db.stats",
            "Count the live objects of the design",
            CommandKind::Query,
            Stability::Stable,
            &[],
            &[],
        )
        .with_description(
            "Counts the live modules, instances, nets and pins of the design and gives the step epoch of the latest snapshot. Deleted rows are not counted.\n\n\
            Use it to check what a read or a transformation did. It reads the design and changes nothing.\n\n\
            A single `sc db stats` starts with an empty design and prints zeros. Run it as a step of a flow to count a design that earlier steps built.",
        )
        .with_examples(const { &[
            Example::flow(
                "Count a netlist after reading it",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "stats"
command = "db.stats"
"#,
            ),
        ]})
        .with_see_also(&["design.uniquify", "io.read_verilog"])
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
    /// The statistics of the netlist after the command: `netlist.*` counts every module instance, a module instantiated `n` times counts `n` times; `netlist.ports` are the ports of the top module and `netlist.instance_pins` leave out power and ground pins. Absent when no library is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netlist: Option<crate::synth::stats::NetlistStats>,
}

pub(crate) struct UniquifyCmd;

impl Command<Ctx> for UniquifyCmd {
    type Params = DesignUniquifyParams;
    type Output = DesignUniquified;

    /// Keeps the power intent: the hook of the record follows the copies, and `check_change` refuses a change that would lose names.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "design.uniquify",
            "Give every module exactly one instance",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_keeps_power_intent()
        .with_description(
            "Copies each module that is instantiated more than once, so that every module reached from the top has exactly one instance. The instance with the lowest ID keeps the original module. The other instances get a copy named `<name>_<k>`.\n\n\
            Use it before a step that needs a flat, unique netlist, such as timing. A design in which every module already has one instance is not changed, and the command reports zero copies.\n\n\
            The command can be undone. It invalidates `placed`, `legal` and `parasitics`, because the copies are new objects. The statistics in the output count every module instance, and `logic_depth` is the largest depth of one module: paths that cross a module boundary are not followed.",
        )
        .with_examples(const { &[
            Example::flow(
                "Copy a module that is used twice",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/hier.v"] }

[[step]]
path = "uniquify"
command = "design.uniquify"
"#,
            ),
        ]})
        .with_see_also(&["io.read_verilog", "db.stats"])
        .with_diagnostics(&["DB0013", "PWI0004", "PWI0005", "PWI0006", "PWI0007", "PWI0008", "PWI0009", "PWI0013"])
        .with_undoable(true)
        .with_facts(
            &[Fact::Netlist],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: DesignUniquifyParams) -> Result<DesignUniquified, Diagnostic> {
        let before = ctx.db.snapshot();
        let mut t = ctx.db.begin();
        let copies = sc_db::uniquify(&mut t).map_err(Diagnostic::from)?;
        if copies > 0 {
            sc_power_intent::check_change(&before.design, t.design())?;
            for n in t.commit("design.uniquify").notes {
                ctx.env.emit(n);
            }
        }
        Ok(DesignUniquified {
            copies,
            netlist: crate::synth::stats::netlist_stats(&ctx.db),
        })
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
pub(crate) struct MigrateCmd;

impl Command<Ctx> for MigrateCmd {
    type Params = DbMigrateParams;
    type Output = DbMigrated;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "db.migrate",
            "Bring a checkpoint to the current schema version",
            CommandKind::Query,
            Stability::Stable,
            &[],
            &["path"],
        )
        .with_description(
            "Reads a checkpoint, brings it to the current schema version and writes the result. Only schema version 1 exists, so a valid checkpoint is verified and copied unchanged.\n\n\
            Use it to check a checkpoint file or to upgrade one after the schema changed. The result goes to `out`. Without `out` the input file is replaced, and a flow with more than one step refuses that (`APP0306`).\n\n\
            It does not use the design of the session.",
        )
        .with_examples(const { &[
            Example::command("Check a checkpoint and copy it", "db migrate --path out/help/base/checkpoints/netlist.sckpt --out out/help/migrated.sckpt"),
        ]})
        .with_see_also(&["db.stats"])
        .with_diagnostics(&["DB0101", "DB0102", "DB0103", "DB0104", "DB0105", "DB0106", "APP0306"])
        .with_outputs(&["out"])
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
    /// Further Liberty files of the same corner, built into the same library after `liberty`
    /// (a kit that ships its cells in several files). They must have the units and thresholds
    /// of `liberty`.
    #[serde(default)]
    pub extra_liberty: Vec<String>,
    /// The technology LEF file.
    pub tech_lef: String,
    /// The cell LEF files.
    pub cell_lefs: Vec<String>,
    /// Wire resistance and capacitance of routing layers, for a technology LEF that has none
    /// (the ASAP7 LEF). A layer that has values in the LEF too takes these (note `LB0076`);
    /// a layer the LEF lacks is `LB0075`. They are stored in the library and covered by its
    /// input hash, so one library (one corner) has one set.
    #[serde(default)]
    pub layer_rc: Vec<LayerRcParam>,
    /// Via resistance of cut layers.
    #[serde(default)]
    pub via_rc: Vec<ViaRcParam>,
    /// Where to write the `.sclib` file.
    pub out: String,
}

/// The wire RC of one routing layer (`lib.build` `layer_rc`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LayerRcParam {
    /// The layer name in the technology LEF.
    pub layer: String,
    /// Resistance in kOhm per micron.
    pub resistance_kohm_per_um: f64,
    /// Capacitance in fF per micron.
    pub capacitance_ff_per_um: f64,
}

/// The resistance of the vias of one cut layer (`lib.build` `via_rc`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ViaRcParam {
    /// The cut layer name in the technology LEF.
    pub layer: String,
    /// Resistance of one via in kOhm.
    pub resistance_kohm: f64,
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
    let first = diags.iter().position(|d| d.severity() == Severity::Error);
    let mut failure = None;
    for (i, d) in diags.into_iter().enumerate() {
        if Some(i) == first {
            failure = Some(d);
        } else {
            ctx.env.emit(d);
        }
    }
    failure.unwrap_or_else(|| {
        Diagnostic::new(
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
        CommandMeta::new(
            "lib.build",
            "Build a compiled library from Liberty and LEF files",
            CommandKind::Query,
            Stability::Experimental,
            &["lib.fit"],
            &["liberty", "extra_liberty", "tech_lef", "cell_lefs"],
        )
        .with_description(
            "Builds a compiled library (a `.sclib` file) from a Liberty file (or several of one corner, with `extra_liberty`), a technology LEF file and the cell LEF files. A cell LEF file may define the sites its macros use. A technology LEF without layer resistance and capacitance gets them from `layer_rc` and `via_rc`; the LEF file is not changed. The compiled library holds the cells, pins, timing tables, delay fits and geometry that the other commands use.\n\n\
            Run it once per library and corner, then load the result with `lib.load`. The output file is deterministic: the same inputs and the same tool version give the same bytes. The result reports the digest of the library, which is its identity.\n\n\
            It writes a file and changes no design state. Notes about Liberty and LEF settings that the reader ignores go to standard error.",
        )
        .with_examples(const { &[
            Example::command("Build the sky130 high-density library", "lib build --liberty $HD/sky130_fd_sc_hd__tt_025C_1v80.lib --tech-lef $HD/sky130_fd_sc_hd__nom.tlef --cell-lefs $HD/cells/*.lef --out out/help/example.sclib 2>out/help/lib-build.log"),
        ]})
        .with_see_also(&["lib.load"])
        .with_diagnostics(&["LIB0001", "LEF0001", "LB0003", "LB0004", "LB0006", "LB0013", "LB0012", "LB0073", "LB0074", "LB0075", "LB0076", "LB0077", "LB0078", "LB0079", "LB0080"])
        .with_outputs(&["out"])
        .with_plain_strings(&["layer_rc[].layer", "via_rc[].layer"])
    }

    fn run(&self, ctx: &mut Ctx, p: LibBuildParams) -> Result<LibBuilt, Diagnostic> {
        let knobs = LibFitKnobs::from_values(&ctx.env.knobs)?.fit_knobs();
        let cells: Vec<PathBuf> = p.cell_lefs.iter().map(PathBuf::from).collect();
        let more: Vec<PathBuf> = p.extra_liberty.iter().map(PathBuf::from).collect();
        let built = build_files_multi(
            Path::new(&p.liberty),
            &more,
            Path::new(&p.tech_lef),
            &cells,
            Path::new(&p.out),
            &knobs,
            &sc_libbuild::TechRc {
                layers: p
                    .layer_rc
                    .iter()
                    .map(|l| sc_libbuild::LayerRc {
                        layer: l.layer.clone(),
                        resistance_kohm_per_um: l.resistance_kohm_per_um,
                        capacitance_ff_per_um: l.capacitance_ff_per_um,
                    })
                    .collect(),
                vias: p
                    .via_rc
                    .iter()
                    .map(|v| sc_libbuild::ViaRc {
                        layer: v.layer.clone(),
                        resistance_kohm: v.resistance_kohm,
                    })
                    .collect(),
            },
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
    use crate::registry::Registry;
    use sc_api::command::Registry as _;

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
        assert_eq!(
            m.invalidates,
            [
                Fact::Placed,
                Fact::Legal,
                Fact::Parasitics,
                Fact::GlobalRouted
            ]
        );
    }

    #[test]
    fn design_uniquify_runs() {
        let reg = standard();
        let mut ctx = Ctx::new(Db::new());
        let e = run(&reg, "design.uniquify", &mut ctx, json!({})).unwrap_err();
        assert_eq!(e.code().as_str(), "DB0013");
        let e = run(&reg, "design.uniquify", &mut ctx, json!({"x": 1})).unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");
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
        assert_eq!(e.code().as_str(), "API0001");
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
        assert_eq!(e.code().as_str(), "DB0102");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// The standard registry plus a `t.read` command that reads one input file.
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct ReadParams {
        /// The file to read.
        path: String,
    }

    struct ReadCmd;

    impl Command<Ctx> for ReadCmd {
        type Params = ReadParams;
        type Output = ();

        fn meta(&self) -> CommandMeta {
            CommandMeta::new(
                "t.read",
                "A test command.",
                CommandKind::Query,
                Stability::Experimental,
                &[],
                &["path"],
            )
            .with_stub_help()
        }

        fn run(&self, _: &mut Ctx, p: ReadParams) -> Result<(), Diagnostic> {
            drop(p.path);
            Ok(())
        }
    }

    fn lib_reg() -> Registry {
        Registry::standard_with_extra(&build_id(), |reg| reg.add(Box::new(ReadCmd))).unwrap()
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
        assert_eq!(
            m.inputs,
            ["liberty", "extra_liberty", "tech_lef", "cell_lefs"]
        );
        assert_eq!(m.outputs, ["out"]);
        assert!(m.requires.is_empty() && m.provides.is_empty() && m.invalidates.is_empty());
        assert!(reg.knob("lib.fit.gain_min").is_some());
    }

    #[test]
    fn fail_without_an_error_is_app0801() {
        let mut ctx = lib_ctx();
        let warn =
            Diagnostic::new(sc_format::IO0002, "w").with_severity(sc_api::diag::Severity::Warning);
        let e = super::fail(&mut ctx, vec![warn.clone()], "doing x");
        assert_eq!(e.code().as_str(), "APP0801");
        assert!(e.message.contains("doing x"), "{}", e.message);
        let (events, _) = ctx.env.events.take_sorted();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].2, warn);
    }

    #[test]
    fn lib_build_takes_the_wire_rc_parameters() {
        let reg = standard();
        let f = Files::new(b"library (x) { }");
        let mut p = f.params("o.sclib");
        p["layer_rc"] = json!([{
            "layer": "M2", "resistance_kohm_per_um": -1.0, "capacitance_ff_per_um": 0.2
        }]);
        let e = run(&reg, "lib.build", &mut lib_ctx(), p.clone()).unwrap_err();
        assert_eq!(e.code().as_str(), "LB0077");
        assert!(
            e.message.contains("resistance of layer `M2`"),
            "{}",
            e.message
        );
        // A repeated layer is LB0078.
        let row = json!({
            "layer": "M2", "resistance_kohm_per_um": 1.0, "capacitance_ff_per_um": 0.2
        });
        p["layer_rc"] = json!([row.clone(), row]);
        let e = run(&reg, "lib.build", &mut lib_ctx(), p.clone()).unwrap_err();
        assert_eq!(e.code().as_str(), "LB0078");
        // An unknown field of a row is refused.
        p["layer_rc"] = json!([{
            "layer": "M2", "resistance_kohm_per_um": 1.0, "capacitance_ff_per_um": 0.2,
            "extra": 1.0
        }]);
        let e = run(&reg, "lib.build", &mut lib_ctx(), p).unwrap_err();
        assert!(e.message.contains("extra"), "{}", e.message);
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
            .find(|d| d.severity() == sc_api::diag::Severity::Error)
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
