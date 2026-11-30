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

use sc_db::checkpoint::hash::blake3_text;
use sc_kernel::fail;

/// The corner name of the synthetic library set.
const CORNER: &str = "bookshelf";

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>, tool_version: &str) {
    reg.add(Box::new(ReadBookshelfCmd {
        tool_version: tool_version.to_owned(),
    }));
    reg.add(Box::new(WriteBookshelfCmd));
}

fn io_error(what: &str, path: &str, e: &std::io::Error) -> Diagnostic {
    Diagnostic::new(sc_format::IO0002, format!("cannot {what} `{path}`: {e}"))
}

/// The parameters of `io.read_bookshelf`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadBookshelfParams {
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
pub(crate) struct BookshelfRead {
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
    /// The tool version, the text of the build id, of the synthetic library.
    tool_version: String,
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
            &self.tool_version,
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
pub(crate) struct WriteBookshelfParams {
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
pub(crate) struct BookshelfWritten {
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
