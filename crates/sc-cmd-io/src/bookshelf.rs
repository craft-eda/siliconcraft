//! `io.read_bookshelf` and `io.write_bookshelf`: Bookshelf placement benchmarks in and out.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_bookshelf::{Files, masters, read};
use sc_db::{LibSet, LoadedLib};
use sc_io::bookshelf::{BKS0106, BKS0115, BKS0117, BKS0203, FileNames, load, site_size, write};
use sc_kernel::Ctx;
use sc_libbuild::{LibSyntheticKnobs, SourceFile, build_synthetic, source};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::BuildId;
use crate::builtin::blake3_text;
use sc_kernel::fail;

/// The corner name of the synthetic library set.
const CORNER: &str = "bookshelf";

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>, build: &BuildId) {
    reg.add(Box::new(ReadBookshelfCmd {
        build: build.clone(),
    }));
    reg.add(Box::new(WriteBookshelfCmd));
}

fn io_error(what: &str, path: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(sc_format::IO0002, format!("cannot {what} `{path}`: {e}"))
}

/// The parameters of `io.read_bookshelf`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadBookshelfParams {
    /// The `.nodes` file. Its file stem names the top module.
    pub nodes: String,
    /// The `.nets` file.
    pub nets: String,
    /// The `.pl` file.
    pub pl: String,
    /// The `.scl` file.
    pub scl: String,
    /// The `.wts` file. It is read and checked; net weights are not stored.
    pub wts: Option<String>,
    /// Where to write the synthetic library (`.sclib`).
    pub sclib: String,
}

/// The output of `io.read_bookshelf`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BookshelfRead {
    /// The name of the top module.
    pub top: String,
    /// The number of nodes.
    pub nodes: u32,
    /// The number of nodes that are terminals.
    pub terminals: u32,
    /// The number of nets.
    pub nets: u32,
    /// The number of net pins.
    pub pins: u32,
    /// The number of rows.
    pub rows: u32,
    /// The identity of the synthetic library, `blake3:<hex>`.
    pub library: String,
}

struct ReadBookshelfCmd {
    /// The build id, the tool version of the synthetic library.
    build: BuildId,
}

fn read_file(path: &str) -> Result<SourceFile, Diagnostic> {
    let bytes = std::fs::read(path).map_err(|e| io_error("read", path, &e))?;
    Ok(SourceFile {
        path: path.to_owned(),
        bytes,
    })
}

impl Command<Ctx> for ReadBookshelfCmd {
    type Params = ReadBookshelfParams;
    type Output = BookshelfRead;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_bookshelf",
            "Read a Bookshelf placement benchmark",
            CommandKind::Mutation,
            Stability::Experimental,
            &["lib.synthetic"],
            &["nodes", "nets", "pl", "scl", "wts"],
        )
        .with_description(
            "Reads a Bookshelf design (`.nodes`, `.nets`, `.pl`, `.scl` and an optional `.wts`) into an empty design. The `.aux` file is not read.\n\n\
            A Bookshelf design has no cell library. The command groups the nodes into masters, builds a synthetic library from their sizes and pin offsets (knobs `lib.synthetic`; one Bookshelf unit is one micron), writes it to `sclib` and loads it as the library set of the corner `bookshelf`. The top module is named after the file stem of `nodes`.\n\n\
            Without rows the placement site is 1 by 1 and the design has no die (note `BKS0115`). A design takes one library set and one netlist, so a read into a design that has either is an error (`BKS0106`). A resume reopens the `sclib` file and fails if it is missing or changed.",
        )
        .with_examples(const { &[
            Example::flow(
                "Read the tiny benchmark",
                r#"[[step]]
path = "read"
command = "io.read_bookshelf"
params = { nodes = "crates/sc-io/testdata/bookshelf/tiny/tiny.nodes", nets = "crates/sc-io/testdata/bookshelf/tiny/tiny.nets", pl = "crates/sc-io/testdata/bookshelf/tiny/tiny.pl", scl = "crates/sc-io/testdata/bookshelf/tiny/tiny.scl", sclib = "out/help/tiny.sclib" }
"#,
            ),
        ]})
        .with_see_also(&["io.write_bookshelf", "place.global"])
        .with_diagnostics(&["BKS0001", "BKS0101", "BKS0106", "BKS0114", "BKS0115"])
        .with_undoable(true)
        .with_outputs(&["sclib"])
        .with_facts(
            &[],
            &[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed],
            &[],
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one pipeline: read, group, build, load"
    )]
    fn run(&self, ctx: &mut Ctx, p: ReadBookshelfParams) -> Result<BookshelfRead, Diagnostic> {
        let knobs = LibSyntheticKnobs::from_values(&ctx.env.knobs)?.synthetic_knobs();
        // The loader checks this too; failing here saves building the library.
        let design = ctx.db.snapshot().design;
        if design.libs.is_some() || design.top.is_some() || !design.modules.is_empty() {
            return Err(Diagnostic::new(
                BKS0106,
                "the design already has a netlist or a library set".to_owned(),
            ));
        }
        drop(design);
        let top = Path::new(&p.nodes)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                Diagnostic::new(
                    BKS0117,
                    format!("`{}` has no file stem to name the top module", p.nodes),
                )
            })?
            .to_owned();
        let nodes = read_file(&p.nodes)?;
        let nets = read_file(&p.nets)?;
        let pl = read_file(&p.pl)?;
        let scl = read_file(&p.scl)?;
        let wts = p.wts.as_deref().map(read_file).transpose()?;

        let files = Files {
            nodes: (&nodes.bytes, &nodes.path),
            nets: (&nets.bytes, &nets.path),
            pl: (&pl.bytes, &pl.path),
            scl: (&scl.bytes, &scl.path),
            wts: wts.as_ref().map(|f| (f.bytes.as_slice(), f.path.as_str())),
        };
        let design = match read(files) {
            Ok((design, found)) => {
                for d in found {
                    ctx.env.emit(d);
                }
                design
            }
            Err(diags) => return Err(fail(ctx, diags, "reading the Bookshelf files")),
        };
        let grouped =
            masters(&design).map_err(|d| fail(ctx, d, "grouping the Bookshelf masters"))?;
        let site = if let Some(site) = site_size(&design)? {
            site
        } else {
            ctx.env.emit(Diagnostic::new(
                BKS0115,
                "no rows: the placement site defaults to 1 by 1 and the design has no die",
            ));
            (1.0, 1.0)
        };

        let mut inputs = vec![nodes, nets, pl, scl];
        inputs.extend(wts);
        let built = build_synthetic(
            &source(&top, &grouped, site),
            &inputs,
            &knobs,
            &self.build.text,
        )
        .map_err(|d| fail(ctx, d, "building the synthetic library"))?;
        let digest = built.digest;
        let set = LibSet::from_libraries(
            CORNER,
            vec![LoadedLib {
                path: p.sclib.clone(),
                digest,
                library: Arc::new(built.library),
            }],
        )?;

        // Nothing is committed on an error: the transaction is dropped.
        let mut txn = ctx.db.begin();
        let (summary, loaded) = match load(&design, &grouped, set, &top, &mut txn) {
            Ok(r) => r,
            Err(diags) => return Err(fail(ctx, diags, "loading the Bookshelf design")),
        };
        std::fs::write(&p.sclib, &built.bytes).map_err(|e| io_error("write", &p.sclib, &e))?;
        let _ = txn.commit("io.read_bookshelf");
        for d in loaded {
            ctx.env.emit(d);
        }
        Ok(BookshelfRead {
            top,
            nodes: summary.nodes,
            terminals: summary.terminals,
            nets: summary.nets,
            pins: summary.pins,
            rows: summary.rows,
            library: blake3_text(digest),
        })
    }
}

/// The parameters of `io.write_bookshelf`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteBookshelfParams {
    /// The `.aux` file to write.
    pub aux: String,
    /// The `.nodes` file to write.
    pub nodes: String,
    /// The `.nets` file to write.
    pub nets: String,
    /// The `.pl` file to write.
    pub pl: String,
    /// The `.scl` file to write.
    pub scl: String,
}

/// The output of `io.write_bookshelf`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BookshelfWritten {
    /// The `.aux` file that was written.
    pub aux: String,
}

struct WriteBookshelfCmd;

/// The directory of `path`, without `.` components, made absolute.
fn directory(path: &str) -> Result<PathBuf, Diagnostic> {
    let full = std::path::absolute(path).map_err(|e| io_error("resolve", path, &e))?;
    Ok(full.parent().map(Path::to_path_buf).unwrap_or_default())
}

fn base_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

impl Command<Ctx> for WriteBookshelfCmd {
    type Params = WriteBookshelfParams;
    type Output = BookshelfWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_bookshelf",
            "Write the design as Bookshelf files",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Writes the flat design as Bookshelf files: `.aux`, `.nodes`, `.nets`, `.pl` and `.scl`. There is no `.wts`.\n\n\
            The `.aux` file lists base names, so all five files must be in one directory (`BKS0203`). Lengths are exact decimals in microns.\n\n\
            It changes no design state. Notes of the writer, such as unplaced instances written as placed, are diagnostics of the step.",
        )
        .with_examples(const { &[
            Example::flow(
                "Read a benchmark and write it again",
                r#"[[step]]
path = "read"
command = "io.read_bookshelf"
params = { nodes = "crates/sc-io/testdata/bookshelf/tiny/tiny.nodes", nets = "crates/sc-io/testdata/bookshelf/tiny/tiny.nets", pl = "crates/sc-io/testdata/bookshelf/tiny/tiny.pl", scl = "crates/sc-io/testdata/bookshelf/tiny/tiny.scl", sclib = "out/help/tiny-write.sclib" }

[[step]]
path = "write"
command = "io.write_bookshelf"
params = { aux = "out/help/bks/tiny.aux", nodes = "out/help/bks/tiny.nodes", nets = "out/help/bks/tiny.nets", pl = "out/help/bks/tiny.pl", scl = "out/help/bks/tiny.scl" }
"#,
            ),
        ]})
        .with_see_also(&["io.read_bookshelf", "io.write_def"])
        .with_diagnostics(&["BKS0203", "BKS0204", "BKS0206", "BKS0208"])
        .with_outputs(&["aux", "nodes", "nets", "pl", "scl"])
        .with_facts(&[Fact::Netlist, Fact::Floorplan], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteBookshelfParams) -> Result<BookshelfWritten, Diagnostic> {
        let dir = directory(&p.aux)?;
        for (kind, path) in [
            ("nodes", &p.nodes),
            ("nets", &p.nets),
            ("pl", &p.pl),
            ("scl", &p.scl),
        ] {
            if directory(path)? != dir {
                return Err(Diagnostic::new(
                    BKS0203,
                    format!(
                        "the `.{kind}` file `{path}` is not in the directory of the `.aux` file `{}`",
                        p.aux
                    ),
                ));
            }
        }
        let names = FileNames {
            nodes: base_name(&p.nodes),
            nets: base_name(&p.nets),
            pl: base_name(&p.pl),
            scl: base_name(&p.scl),
        };
        let snap = ctx.db.snapshot();
        let w = write(&snap.design, &names)?;
        for d in w.notes {
            ctx.env.emit(d);
        }
        for (path, text) in [
            (&p.aux, &w.aux),
            (&p.nodes, &w.nodes),
            (&p.nets, &w.nets),
            (&p.pl, &w.pl),
            (&p.scl, &w.scl),
        ] {
            std::fs::write(path, text).map_err(|e| io_error("write", path, &e))?;
        }
        Ok(BookshelfWritten { aux: p.aux })
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;
    use std::path::{Path, PathBuf};

    use sc_api::diag::{Diagnostic, Severity};
    use sc_api::fact::{Fact, FactSet};
    use sc_api::knob::{KnobValue, Knobs};
    use sc_core::geom::{Orient, Point};
    use sc_db::checkpoint::CheckpointHash;
    use sc_db::{Db, PlaceStatus};
    use sc_kernel::Ctx;
    use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
    use serde_json::{Value, json};

    use crate::config::step_hashes;
    use crate::flow::Flow;
    use crate::resolve::{parse_set, resolve};
    use crate::{BuildId, Registry};

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn ctx() -> Ctx {
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs()
            .into_iter()
            .chain(LibSyntheticKnobs::defs())
        {
            ctx.env.knobs.insert(d.name, d.default);
        }
        ctx
    }

    fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    /// The files of the tiny design, copied into `dir`.
    fn copy_tiny(dir: &Path) {
        for e in std::fs::read_dir(sc_testdata::bookshelf_tiny()).unwrap() {
            let p = e.unwrap().path();
            std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
        }
    }

    fn read_params(dir: &Path, sclib: &str) -> Value {
        let f = |ext: &str| dir.join(format!("tiny.{ext}")).display().to_string();
        json!({
            "nodes": f("nodes"), "nets": f("nets"), "pl": f("pl"), "scl": f("scl"),
            "wts": f("wts"), "sclib": dir.join(sclib).display().to_string(),
        })
    }

    fn diags(ctx: &mut Ctx) -> Vec<Diagnostic> {
        ctx.env
            .events
            .take_sorted()
            .0
            .into_iter()
            .map(|(_, _, d)| d)
            .collect()
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    fn body_digest(path: &Path) -> String {
        let mut f = std::fs::File::open(path).unwrap();
        let d = sc_db::library::format::body_digest(&mut f)
            .unwrap()
            .unwrap();
        crate::builtin::blake3_text(d)
    }

    #[test]
    fn bookshelf_contracts() {
        let reg = standard();
        let m = reg.command("io.read_bookshelf").unwrap().meta();
        assert_eq!(m.kind, sc_api::command::CommandKind::Mutation);
        assert!(m.undoable);
        assert_eq!(m.stability, sc_api::command::Stability::Experimental);
        assert_eq!(m.knobs, ["lib.synthetic"]);
        assert_eq!(m.inputs, ["nodes", "nets", "pl", "scl", "wts"]);
        assert_eq!(m.outputs, ["sclib"]);
        assert!(m.requires.is_empty() && m.invalidates.is_empty());
        assert_eq!(
            m.provides,
            [Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed]
        );
        let m = reg.command("io.write_bookshelf").unwrap().meta();
        assert_eq!(m.kind, sc_api::command::CommandKind::Query);
        assert!(!m.undoable);
        assert_eq!(m.stability, sc_api::command::Stability::Experimental);
        assert!(m.knobs.is_empty() && m.inputs.is_empty());
        assert_eq!(m.outputs, ["aux", "nodes", "nets", "pl", "scl"]);
        assert_eq!(m.requires, [Fact::Netlist, Fact::Floorplan]);
        assert!(m.provides.is_empty() && m.invalidates.is_empty());
    }

    #[test]
    fn read_bookshelf_tiny() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        let mut ctx = ctx();
        let r = run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(dir.path(), "b.sclib"),
        )
        .unwrap();
        assert_eq!(r["top"], "tiny");
        assert_eq!(
            (
                r["nodes"].clone(),
                r["terminals"].clone(),
                r["nets"].clone()
            ),
            (json!(10), json!(2), json!(8))
        );
        assert_eq!(
            (r["pins"].clone(), r["rows"].clone()),
            (json!(19), json!(5))
        );
        let lib = dir.path().join("b.sclib");
        assert!(lib.exists());
        assert_eq!(r["library"], body_digest(&lib));
        let d = ctx.db.snapshot().design;
        // Facts: library, netlist, floorplan, placed.
        assert!(d.libs.is_some());
        assert_eq!((d.insts.len(), d.nets.len(), d.rows.len()), (10, 8, 5));
        assert!(d.top.is_some() && d.die.is_some());
        let libs = d.libs.as_ref().unwrap();
        assert_eq!(libs.corner, "bookshelf");
        assert_eq!(libs.libs[0].path, lib.display().to_string());
        // The loader notes reach the step as diagnostics.
        assert!(codes(&diags(&mut ctx)).contains(&"BKS0107"));
    }

    #[test]
    fn read_bookshelf_without_wts() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        let mut p = read_params(dir.path(), "b.sclib");
        p.as_object_mut().unwrap().remove("wts");
        let mut ctx = ctx();
        run(&reg, "io.read_bookshelf", &mut ctx, p).unwrap();
        assert_eq!(ctx.db.snapshot().design.insts.len(), 10);
    }

    #[test]
    fn read_bookshelf_knobs_reach_the_library() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        let mut one = ctx();
        let a = run(
            &reg,
            "io.read_bookshelf",
            &mut one,
            read_params(dir.path(), "a.sclib"),
        )
        .unwrap();
        let mut two = ctx();
        two.env
            .knobs
            .insert("lib.synthetic.scale".to_owned(), KnobValue::Int(2));
        let b = run(
            &reg,
            "io.read_bookshelf",
            &mut two,
            read_params(dir.path(), "b.sclib"),
        )
        .unwrap();
        assert_ne!(a["library"], b["library"]);
        let snap = two.db.snapshot();
        let libs = snap.design.libs.as_ref().unwrap();
        assert_eq!(libs.libs[0].library.dbu_per_micron, 2);
    }

    fn hash_of(reg: &Registry, text: &str, set: &[&str]) -> CheckpointHash {
        let flow = Flow::parse(text, "f.toml", reg).unwrap();
        let set: Vec<_> = set.iter().map(|s| parse_set(s).unwrap()).collect();
        let res = resolve(reg, &flow, &set).unwrap();
        step_hashes(reg, &flow, &res, &[0]).unwrap().hashes[0].unwrap()
    }

    fn flow_text(dir: &Path) -> String {
        let p = read_params(dir, "b.sclib");
        let mut out = String::from(
            "[[step]]\npath = \"read\"\ncommand = \"io.read_bookshelf\"\n[step.params]\n",
        );
        for (k, v) in p.as_object().unwrap() {
            let _ = writeln!(out, "{k} = {v}");
        }
        out
    }

    #[test]
    fn read_bookshelf_step_hash_covers_files() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        let text = flow_text(dir.path());
        let base = hash_of(&reg, &text, &[]);
        assert_eq!(base, hash_of(&reg, &text, &[]));
        // The synthetic knobs are in the hash.
        assert_ne!(base, hash_of(&reg, &text, &["lib.synthetic.scale=2"]));
        assert_ne!(
            base,
            hash_of(&reg, &text, &["lib.synthetic.unit_delay_ps=2.0"])
        );
        for ext in ["pl", "nodes", "nets", "scl", "wts"] {
            let path = dir.path().join(format!("tiny.{ext}"));
            let old = std::fs::read(&path).unwrap();
            let mut bytes = old.clone();
            bytes.push(b'\n');
            std::fs::write(&path, bytes).unwrap();
            assert_ne!(base, hash_of(&reg, &text, &[]), "{ext}");
            std::fs::write(&path, old).unwrap();
        }
        assert_eq!(base, hash_of(&reg, &text, &[]));
    }

    #[test]
    fn failed_read_leaves_the_design_untouched() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        // A node that .nodes does not list.
        let nets = dir.path().join("tiny.nets");
        let text = std::fs::read_to_string(&nets)
            .unwrap()
            .replace("a7 I : 1 0", "zz I : 1 0");
        std::fs::write(&nets, text).unwrap();
        let mut ctx = ctx();
        let epoch = ctx.db.snapshot().epoch;
        let e = run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(dir.path(), "b.sclib"),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "BKS0101");
        let snap = ctx.db.snapshot();
        assert_eq!(snap.epoch, epoch);
        assert!(snap.design.libs.is_none() && snap.design.insts.is_empty());
        assert!(snap.design.top.is_none());
        assert!(!dir.path().join("b.sclib").exists());
    }

    #[test]
    fn second_read_fails_and_keeps_the_first() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        let mut ctx = ctx();
        run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(dir.path(), "a.sclib"),
        )
        .unwrap();
        let before = ctx.db.snapshot();
        let e = run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(dir.path(), "b.sclib"),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "BKS0106");
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
        assert!(!dir.path().join("b.sclib").exists());
    }

    #[test]
    fn nodes_path_without_a_file_stem_is_bks0117() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        let mut p = read_params(dir.path(), "a.sclib");
        p["nodes"] = json!("..");
        let mut ctx = ctx();
        let e = run(&reg, "io.read_bookshelf", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "BKS0117");
        assert!(e.message.contains("`..` has no file stem"), "{}", e.message);
    }

    #[test]
    fn rowless_design_gets_the_bks0115_note() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        std::fs::write(dir.path().join("tiny.scl"), "UCLA scl 1.0\n\nNumRows : 0\n").unwrap();
        let mut ctx = ctx();
        let r = run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(dir.path(), "b.sclib"),
        )
        .unwrap();
        assert_eq!(r["rows"], 0);
        let found = diags(&mut ctx);
        let note = found
            .iter()
            .find(|d| d.code().as_str() == "BKS0115")
            .unwrap();
        assert_eq!(note.severity(), Severity::Note);
        assert_eq!(codes(&found).iter().filter(|c| **c == "BKS0115").count(), 1);
        assert!(ctx.db.snapshot().design.die.is_none());
        // A design with rows has no such note.
        let mut with_rows = self::ctx();
        let other = tempfile::tempdir().unwrap();
        copy_tiny(other.path());
        run(
            &reg,
            "io.read_bookshelf",
            &mut with_rows,
            read_params(other.path(), "b.sclib"),
        )
        .unwrap();
        assert!(!codes(&diags(&mut with_rows)).contains(&"BKS0115"));
    }

    #[test]
    fn second_read_fails_before_reading_any_file() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        let mut ctx = ctx();
        run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(dir.path(), "a.sclib"),
        )
        .unwrap();
        let mut p = read_params(dir.path(), "b.sclib");
        p["nodes"] = json!("/nonexistent/x.nodes");
        let e = run(&reg, "io.read_bookshelf", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "BKS0106");
    }

    #[test]
    fn unreadable_input_is_io0002() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        std::fs::remove_file(dir.path().join("tiny.pl")).unwrap();
        let mut ctx = ctx();
        let e = run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(dir.path(), "b.sclib"),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
        assert!(ctx.db.snapshot().design.libs.is_none());
    }

    fn write_params(dir: &Path, aux_dir: &Path) -> Value {
        let f = |d: &Path, ext: &str| d.join(format!("tiny.{ext}")).display().to_string();
        json!({
            "aux": f(aux_dir, "aux"), "nodes": f(dir, "nodes"), "nets": f(dir, "nets"),
            "pl": f(dir, "pl"), "scl": f(dir, "scl"),
        })
    }

    #[test]
    fn write_bookshelf_round_trip_tiny() {
        let reg = standard();
        let src = tempfile::tempdir().unwrap();
        copy_tiny(src.path());
        let mut first = ctx();
        let one = run(
            &reg,
            "io.read_bookshelf",
            &mut first,
            read_params(src.path(), "a.sclib"),
        )
        .unwrap();
        let out = tempfile::tempdir().unwrap();
        let wrote = run(
            &reg,
            "io.write_bookshelf",
            &mut first,
            write_params(out.path(), out.path()),
        )
        .unwrap();
        assert_eq!(
            wrote["aux"],
            out.path().join("tiny.aux").display().to_string()
        );
        for ext in ["aux", "nodes", "nets", "pl", "scl"] {
            assert!(out.path().join(format!("tiny.{ext}")).exists(), "{ext}");
        }
        let mut p = read_params(out.path(), "b.sclib");
        p.as_object_mut().unwrap().remove("wts");
        let mut second = ctx();
        let two = run(&reg, "io.read_bookshelf", &mut second, p).unwrap();
        // The library identity covers the input files, which differ in bytes.
        assert_ne!(one["library"], two["library"]);
        for k in ["top", "nodes", "terminals", "nets", "pins", "rows"] {
            assert_eq!(one[k], two[k], "{k}");
        }
        // A second round gives the same files, library and design.
        let again = tempfile::tempdir().unwrap();
        run(
            &reg,
            "io.write_bookshelf",
            &mut second,
            write_params(again.path(), again.path()),
        )
        .unwrap();
        for ext in ["aux", "nodes", "nets", "pl", "scl"] {
            let f = format!("tiny.{ext}");
            assert_eq!(
                std::fs::read(out.path().join(&f)).unwrap(),
                std::fs::read(again.path().join(&f)).unwrap(),
                "{ext}"
            );
        }
        let mut p = read_params(again.path(), "c.sclib");
        p.as_object_mut().unwrap().remove("wts");
        let mut third = ctx();
        let three = run(&reg, "io.read_bookshelf", &mut third, p).unwrap();
        assert_eq!(two["library"], three["library"]);
        assert!(
            second
                .db
                .snapshot()
                .design
                .content_eq(&third.db.snapshot().design)
        );
        // Nothing to note for a fully placed design.
        assert!(!codes(&diags(&mut first)).contains(&"BKS0206"));
    }

    #[test]
    fn write_bookshelf_one_directory() {
        let reg = standard();
        let src = tempfile::tempdir().unwrap();
        copy_tiny(src.path());
        let mut ctx = ctx();
        run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(src.path(), "a.sclib"),
        )
        .unwrap();
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let e = run(
            &reg,
            "io.write_bookshelf",
            &mut ctx,
            write_params(a.path(), b.path()),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "BKS0203");
        assert_eq!(std::fs::read_dir(a.path()).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(b.path()).unwrap().count(), 0);
        // The same directory spelled differently is the same directory.
        let dotted: PathBuf = a.path().join(".").join("tiny.nodes");
        let mut p = write_params(a.path(), a.path());
        p["nodes"] = json!(dotted.display().to_string());
        run(&reg, "io.write_bookshelf", &mut ctx, p).unwrap();
    }

    #[test]
    fn write_bookshelf_notes_reach_the_step() {
        let reg = standard();
        let src = tempfile::tempdir().unwrap();
        copy_tiny(src.path());
        let mut ctx = ctx();
        run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(src.path(), "a.sclib"),
        )
        .unwrap();
        let mut t = ctx.db.begin();
        t.place(
            sc_core::id::InstId::new(0),
            Point { x: 1, y: 2 },
            Orient::N,
            PlaceStatus::Unplaced,
        )
        .unwrap();
        let _ = t.commit("unplace");
        let _ = diags(&mut ctx);
        let out = tempfile::tempdir().unwrap();
        run(
            &reg,
            "io.write_bookshelf",
            &mut ctx,
            write_params(out.path(), out.path()),
        )
        .unwrap();
        let d = diags(&mut ctx);
        let note = d.iter().find(|d| d.code().as_str() == "BKS0206").unwrap();
        assert_eq!(note.severity(), Severity::Note);
    }

    #[test]
    fn write_bookshelf_error_is_the_writer_diagnostic() {
        let reg = standard();
        let mut ctx = ctx();
        let out = tempfile::tempdir().unwrap();
        let e = run(
            &reg,
            "io.write_bookshelf",
            &mut ctx,
            write_params(out.path(), out.path()),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "BKS0208");
    }

    #[test]
    fn checkpoint_of_a_read_resumes_and_detects_a_changed_library() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        copy_tiny(dir.path());
        let mut ctx = ctx();
        run(
            &reg,
            "io.read_bookshelf",
            &mut ctx,
            read_params(dir.path(), "b.sclib"),
        )
        .unwrap();
        let cp = sc_db::checkpoint::write(
            &ctx.db,
            CheckpointHash::root(b"t"),
            "t",
            FactSet::new(),
            &dir.path().join("a.sccp"),
        )
        .unwrap();
        let (db, _) =
            sc_db::checkpoint::read_owned(&cp.file, &crate::sections::section_registry()).unwrap();
        assert!(db.snapshot().design.content_eq(&ctx.db.snapshot().design));
        // The file under the recorded path changed: a named error, never a stale library.
        let mut other = self::ctx();
        other
            .env
            .knobs
            .insert("lib.synthetic.scale".to_owned(), KnobValue::Int(2));
        run(
            &reg,
            "io.read_bookshelf",
            &mut other,
            read_params(dir.path(), "c.sclib"),
        )
        .unwrap();
        std::fs::copy(dir.path().join("c.sclib"), dir.path().join("b.sclib")).unwrap();
        let e = sc_db::checkpoint::read_owned(&cp.file, &crate::sections::section_registry())
            .err()
            .unwrap();
        assert_eq!(Diagnostic::from(e).code().as_str(), "DB0107");
    }
}
