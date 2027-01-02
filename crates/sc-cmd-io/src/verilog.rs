//! `io.read_verilog` and `io.write_verilog`: structural Verilog netlists.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_format::IO0002;
use craft_kernel::Ctx;
use sc_io::verilog;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use craft_kernel::fail;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(ReadVerilogCmd));
    reg.add(Box::new(WriteVerilogCmd));
}

/// The parameters of `io.read_verilog`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadVerilogParams {
    /// The structural Verilog files. Their modules make one netlist.
    pub files: Vec<String>,
    /// The name of the top module. Without it the top is the one module that no other module
    /// instantiates.
    pub top: Option<String>,
}

/// The output of `io.read_verilog`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct VerilogRead {
    /// The name of the top module.
    pub top: String,
    /// The number of modules made.
    pub modules: u32,
    /// The number of instances made.
    pub insts: u32,
    /// The number of net rows made, constant nets included.
    pub nets: u32,
}

struct ReadVerilogCmd;

impl Command<Ctx> for ReadVerilogCmd {
    type Params = ReadVerilogParams;
    type Output = VerilogRead;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_verilog",
            "Read structural Verilog into the design",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["files"],
        )
        .with_description(
            "Reads structural Verilog files into the design and uses the loaded libraries for the cells. The modules of all files make one netlist. A file that is gzip-compressed (found by its first bytes, not its name) is read as the text it holds (`VLG0122` for a damaged stream).\n\n\
            The top module is `top` if given. Otherwise it is the one module that no other module instantiates. An instance whose master is neither a module nor a library cell is an error.\n\n\
            The design takes one netlist, so a second read is an error. A failed read leaves the design as it was. Constructs the reader ignores are reported as notes, one per kind.",
        )
        .with_examples(const { &[
            Example::script(
                "Read a flat sky130 netlist",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
",
            ),
        ]})
        .with_see_also(&["io.write_verilog", "lib.load", "io.read_def"])
        .with_diagnostics(&["IO0002", "VLG0122", "VLG0001", "VLG0101", "VLG0102", "VLG0103", "VLG0104", "VLG0106", "VLG0109", "VLG0111", "VLG0003", "VLG0112", "VLG0113"])
        .with_undoable(true)
        .with_facts(&[Fact::Library], &[Fact::Netlist], &[])
        .with_plain_strings(&["top"])
    }

    fn run(&self, ctx: &mut Ctx, p: ReadVerilogParams) -> Result<VerilogRead, Diagnostic> {
        let mut diags: Vec<Diagnostic> = Vec::new();
        let mut unreadable = false;
        let mut sources = Vec::new();
        let scratch = ctx.env.scratch.clone();
        for f in &p.files {
            match text_of(f, scratch.as_deref()) {
                Ok(text) => sources.push((f, text)),
                Err(d) => {
                    unreadable = true;
                    diags.push(d);
                }
            }
        }
        if unreadable {
            return Err(fail(ctx, diags, "reading Verilog"));
        }
        // The load reads the modules from the mapped texts a batch at a time and gives back the
        // pages it has gone past, and moves the tables it makes to the scratch folder, so
        // neither the parse trees nor the design need be in memory at once.
        let releases: Vec<Box<dyn Fn(std::ops::Range<usize>) + Sync + '_>> = sources
            .iter()
            .map(|(_, text)| {
                Box::new(move |r| {
                    let _ = text.release(r);
                }) as Box<dyn Fn(std::ops::Range<usize>) + Sync>
            })
            .collect();
        let texts: Vec<verilog::Text<'_>> = sources
            .iter()
            .zip(&releases)
            .map(|((f, text), release)| verilog::Text {
                file: f.as_str(),
                bytes: text.bytes(),
                release: Some(&**release),
            })
            .collect();
        let spill = scratch.unwrap_or_else(std::env::temp_dir);
        let mut t = ctx.db.begin();
        t.bulk();
        let loaded = verilog::load_texts(&texts, p.top.as_deref(), &mut t, Some(&spill));
        drop(texts);
        drop(releases);
        drop(sources);
        match loaded {
            Ok((s, d)) => {
                diags.extend(d);
                let top = t.name(*t.design().modules.name.get(s.top.raw())).to_owned();
                let _ = t.commit("io.read_verilog");
                for d in diags {
                    ctx.env.emit(d);
                }
                Ok(VerilogRead {
                    top,
                    modules: s.modules,
                    insts: s.insts,
                    nets: s.nets,
                })
            }
            Err(d) => {
                // The loader may leave the transaction part-filled on an internal error, so
                // it is dropped, never committed.
                drop(t);
                diags.extend(d);
                Err(fail(ctx, diags, "reading Verilog"))
            }
        }
    }
}

/// The parameters of `io.write_verilog`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteVerilogParams {
    /// The Verilog file to write.
    pub out: String,
    /// `stored` writes the modules the database has. `recorded` writes the logical hierarchy
    /// that `design.flatten` recorded, built from the cells and nets the flat design has now.
    pub hierarchy: WriteHierarchy,
}

/// Which hierarchy `io.write_verilog` writes.
#[derive(Copy, Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WriteHierarchy {
    /// The modules the database has.
    Stored,
    /// The hierarchy recorded by `design.flatten`, rebuilt from the flat design.
    Recorded,
}

/// The output of `io.write_verilog`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct VerilogWritten {
    /// The file written.
    pub out: String,
    /// The number of modules written.
    pub modules: u32,
    /// The top module of the design. Pass it as `top` to `io.read_verilog` to get the same top
    /// back.
    pub top: String,
    /// The size of the file and the statistics of the netlist written: `netlist.*` counts every module instance, a module instantiated `n` times counts `n` times; `netlist.ports` are the ports of the top module and `netlist.instance_pins` leave out power and ground pins. Absent when no library is loaded.
    pub netlist: VerilogNetlist,
}

/// The `netlist` of the output of `io.write_verilog`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct VerilogNetlist {
    /// The size of the file written, in bytes.
    pub netlist_bytes: u64,
    /// The statistics of the netlist written.
    #[serde(flatten)]
    pub stats: Option<sc_synth::stats::NetlistStats>,
}

struct WriteVerilogCmd;

impl Command<Ctx> for WriteVerilogCmd {
    type Params = WriteVerilogParams;
    type Output = VerilogWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_verilog",
            "Write the design as structural Verilog",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Writes the netlist of the design as structural Verilog. Reading the file again with the same libraries gives an equal netlist.\n\n\
            The result names the top module. Pass it as `top` to `io.read_verilog` to get the same top back.\n\n\
            `hierarchy` has no default: `stored` writes the modules the database has. With `hierarchy = \"recorded\"`, a design that was flattened is written with its logical hierarchy: one module for each module of the recorded tree, the cells and nets of the flat design as they are now, and the modules of kept definitions. Instances of one module that were changed apart are written as separate modules named `<module>_<k>`.\n\n\
            It changes no design state. A name that cannot be written as a Verilog identifier, or a cell that is not in the library set, is an error. The statistics in the output count every module instance, and `logic_depth` is the largest depth of one module: paths that cross a module boundary are not followed.",
        )
        .with_examples(const { &[
            Example::script(
                "Write a netlist back out",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.write_verilog -out out/help/flat.v -hierarchy stored -label write
",
            ),
        ]})
        .with_see_also(&["io.read_verilog", "io.write_def"])
        .with_diagnostics(&[
            "VLG0201", "VLG0202", "VLG0204", "DB0025", "DB0026", "DB0030", "DB0031",
        ])
        .with_outputs(&["out"])
        .with_facts(&[Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteVerilogParams) -> Result<VerilogWritten, Diagnostic> {
        let snap = ctx.db.snapshot();
        let recorded;
        let design = match p.hierarchy {
            WriteHierarchy::Recorded => {
                recorded = craft_db::unflatten(&snap.design).map_err(Diagnostic::from)?;
                &recorded
            }
            WriteHierarchy::Stored => &snap.design,
        };
        let (text, modules) = verilog::write_counted(design)?;
        std::fs::write(&p.out, &text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.out)))?;
        let top = design.top.map_or_else(String::new, |m| {
            craft_core::names::NameLookup::name(design, *design.modules.name.get(m.raw()))
                .to_owned()
        });
        Ok(VerilogWritten {
            out: p.out,
            modules,
            top,
            netlist: VerilogNetlist {
                netlist_bytes: text.len() as u64,
                stats: sc_synth::stats::design_stats(design),
            },
        })
    }
}

/// The text of the Verilog file at `path`, mapped: a copy of the file, or, when it starts with
/// the gzip magic bytes, its text decompressed, in an unlinked file in `scratch` (the system's
/// temporary directory without one). The model borrows names from the text until the load
/// ends, and a mapped copy keeps that text in pages the kernel can drop rather than in memory
/// of the process; a copy, because a mapping of a file that another process can shorten is
/// unsound.
fn text_of(
    path: &str,
    scratch: Option<&std::path::Path>,
) -> Result<craft_mmap::Mapped, Diagnostic> {
    use std::io::Read as _;
    let cannot_read =
        |e: std::io::Error| Diagnostic::new(IO0002, format!("cannot read {path}: {e}"));
    let scratch = scratch.map_or_else(std::env::temp_dir, std::path::Path::to_path_buf);
    let mut head = Vec::with_capacity(2);
    std::fs::File::open(path)
        .and_then(|f| f.take(2).read_to_end(&mut head))
        .map_err(cannot_read)?;
    if head != [0x1f, 0x8b] {
        return craft_mmap::Mapped::copy_of(std::path::Path::new(path), &scratch)
            .map_err(cannot_read);
    }
    let file = std::fs::File::open(path).map_err(cannot_read)?;
    let mut damaged = None;
    let text = craft_mmap::Mapped::written(&scratch, |w| {
        sc_io::gzip::stream(file, w).map_err(|e| match e {
            sc_io::gzip::StreamError::Io(e) => e,
            sc_io::gzip::StreamError::Damaged(e) => {
                let io = std::io::Error::new(e.kind(), e.to_string());
                damaged = Some(e);
                io
            }
        })
    });
    match (text, damaged) {
        (Ok(t), _) => Ok(t),
        (Err(_), Some(e)) => Err(Diagnostic::new(
            sc_io::codes::VLG0122,
            format!("cannot decompress {path}: {e}"),
        )),
        (Err(e), None) => Err(cannot_read(e)),
    }
}
