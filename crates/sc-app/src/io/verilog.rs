//! `io.read_verilog` and `io.write_verilog`: structural Verilog netlists.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_format::IO0002;
use sc_io::verilog;
use sc_kernel::Ctx;
use sc_verilog::Netlist;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(ReadVerilogCmd));
    reg.add(Box::new(WriteVerilogCmd));
}

/// The parameters of `io.read_verilog`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadVerilogParams {
    /// The structural Verilog files. Their modules make one netlist.
    pub files: Vec<String>,
    /// The name of the top module. Without it the top is the one module that no other module
    /// instantiates.
    pub top: Option<String>,
}

/// The output of `io.read_verilog`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct VerilogRead {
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
            "Reads structural Verilog files into the design and uses the loaded libraries for the cells. The modules of all files make one netlist.\n\n\
            The top module is `top` if given. Otherwise it is the one module that no other module instantiates. An instance whose master is neither a module nor a library cell is an error.\n\n\
            The design takes one netlist, so a second read is an error. A failed read leaves the design as it was. Constructs the reader ignores are reported as notes, one per kind.",
        )
        .with_examples(const { &[
            Example::flow(
                "Read a flat sky130 netlist",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }
"#,
            ),
        ]})
        .with_see_also(&["io.write_verilog", "lib.load", "io.read_def"])
        .with_diagnostics(&["IO0002", "VLG0001", "VLG0101", "VLG0102", "VLG0103", "VLG0104", "VLG0106", "VLG0109", "VLG0111", "VLG0003", "VLG0112", "VLG0113"])
        .with_undoable(true)
        .with_facts(&[Fact::Library], &[Fact::Netlist], &[])
        .with_plain_strings(&["top"])
    }

    fn run(&self, ctx: &mut Ctx, p: ReadVerilogParams) -> Result<VerilogRead, Diagnostic> {
        let mut diags: Vec<Diagnostic> = Vec::new();
        let mut netlists: Vec<Netlist> = Vec::new();
        let mut unreadable = false;
        let mut sources = Vec::new();
        for f in &p.files {
            match std::fs::read(f) {
                Ok(bytes) => sources.push((f, bytes)),
                Err(e) => {
                    unreadable = true;
                    diags.push(Diagnostic::new(IO0002, format!("cannot read {f}: {e}")));
                }
            }
        }
        if unreadable {
            return Err(fail(ctx, diags, "reading Verilog"));
        }
        let mut failed = false;
        for (f, bytes) in &sources {
            match sc_verilog::read(bytes, f) {
                Ok((nl, d)) => {
                    diags.extend(d);
                    netlists.push(nl);
                }
                Err(d) => {
                    failed = true;
                    diags.extend(d);
                }
            }
        }
        if failed {
            return Err(fail(ctx, diags, "reading Verilog"));
        }
        let mut t = ctx.db.begin();
        t.bulk();
        let loaded = verilog::load(&netlists, p.top.as_deref(), &mut t);
        // The trees and the file bytes are not needed past the load: free them before the
        // commit.
        drop(netlists);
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
pub struct WriteVerilogParams {
    /// The Verilog file to write.
    pub out: String,
    /// `stored` writes the modules the database has. `recorded` writes the logical hierarchy
    /// that `design.flatten` recorded, built from the cells and nets the flat design has now.
    pub hierarchy: WriteHierarchy,
}

/// Which hierarchy `io.write_verilog` writes.
#[derive(Copy, Clone, Debug, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WriteHierarchy {
    /// The modules the database has.
    Stored,
    /// The hierarchy recorded by `design.flatten`, rebuilt from the flat design.
    Recorded,
}

/// The output of `io.write_verilog`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct VerilogWritten {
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
pub struct VerilogNetlist {
    /// The size of the file written, in bytes.
    pub netlist_bytes: u64,
    /// The statistics of the netlist written.
    #[serde(flatten)]
    pub stats: Option<crate::synth::stats::NetlistStats>,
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
            Example::flow(
                "Write a netlist back out",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "write"
command = "io.write_verilog"
params = { out = "out/help/flat.v", hierarchy = "stored" }
"#,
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
                recorded = sc_db::unflatten(&snap.design).map_err(Diagnostic::from)?;
                &recorded
            }
            WriteHierarchy::Stored => &snap.design,
        };
        let (text, modules) = verilog::write_counted(design)?;
        std::fs::write(&p.out, &text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.out)))?;
        let top = design.top.map_or_else(String::new, |m| {
            sc_core::names::NameLookup::name(design, *design.modules.name.get(m.raw())).to_owned()
        });
        Ok(VerilogWritten {
            out: p.out,
            modules,
            top,
            netlist: VerilogNetlist {
                netlist_bytes: text.len() as u64,
                stats: crate::synth::stats::design_stats(design),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use sc_api::command::CommandKind;
    use sc_api::diag::{Diagnostic, Severity};
    use sc_api::fact::Fact;
    use sc_api::knob::Knobs;
    use sc_db::Db;
    use sc_kernel::Ctx;
    use sc_libbuild::LibFitKnobs;
    use serde_json::json;

    use crate::flow::Flow;
    use crate::prepare::{RunOptions, prepare};
    use crate::{BuildId, Registry};

    fn build() -> BuildId {
        BuildId::from_parts("0.0.0", None, false)
    }

    fn standard() -> Registry {
        Registry::standard(&build()).unwrap()
    }

    fn ctx() -> Ctx {
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs() {
            ctx.env.knobs.insert(d.name, d.default);
        }
        ctx
    }

    fn run(
        reg: &Registry,
        id: &str,
        ctx: &mut Ctx,
        p: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    /// Writes the test netlist into `dir` and returns its path.
    fn netlist_path(dir: &std::path::Path) -> String {
        let path = dir.join("sky130_small.v");
        std::fs::write(&path, sc_io::testdata::SKY130_SMALL_V).unwrap();
        path.display().to_string()
    }

    /// A session with the sky130 library built and loaded.
    fn session(reg: &Registry, dir: &std::path::Path) -> Ctx {
        let hd = sc_io::testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        let sclib = dir.join("hd.sclib").display().to_string();
        let mut ctx = ctx();
        let p = json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": sclib,
        });
        run(reg, "lib.build", &mut ctx, p).unwrap();
        run(
            reg,
            "lib.load",
            &mut ctx,
            json!({"corner": "tt", "sclib": [sclib]}),
        )
        .unwrap();
        // The notes of the library build are not the subject of the tests.
        let _ = ctx.env.events.take_sorted();
        ctx
    }

    fn events(ctx: &mut Ctx) -> Vec<Diagnostic> {
        let (events, _) = ctx.env.events.take_sorted();
        events.into_iter().map(|(_, _, d)| d).collect()
    }

    #[test]
    fn read_verilog_contract() {
        let reg = standard();
        let m = reg.command("io.read_verilog").unwrap().meta();
        assert_eq!(m.inputs, ["files"]);
        assert!(m.outputs.is_empty() && m.knobs.is_empty());
        assert_eq!(m.requires, [Fact::Library]);
        assert_eq!(m.provides, [Fact::Netlist]);
        assert_eq!(m.invalidates, []);
        assert!(m.undoable);
        assert_eq!(m.kind, CommandKind::Mutation);
    }

    #[test]
    fn write_verilog_contract() {
        let reg = standard();
        let m = reg.command("io.write_verilog").unwrap().meta();
        assert!(m.inputs.is_empty() && m.knobs.is_empty());
        assert_eq!(m.outputs, ["out"]);
        assert_eq!(m.requires, [Fact::Netlist]);
        assert!(m.provides.is_empty() && m.invalidates.is_empty());
        assert_eq!(m.kind, CommandKind::Query);
    }

    #[test]
    fn read_verilog_without_library_fails_contract() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.v");
        std::fs::write(&a, "module m (); endmodule\n").unwrap();
        let text = format!(
            "[[step]]\npath = \"read\"\ncommand = \"io.read_verilog\"\n\
             params = {{ files = [{:?}] }}\n",
            a.display().to_string()
        );
        let flow = Flow::parse(&text, "f.toml", &reg).unwrap();
        let opts = RunOptions {
            from: None,
            to: None,
            set: Vec::new(),
            hermetic: false,
            python: false,
            build: build(),
            workers: sc_worker::Workers::default(),
        };
        let e = prepare(&reg, &flow, &opts).err().unwrap();
        assert_eq!(e.code().as_str(), "APP0701");
        assert!(e.message.contains("library"), "{}", e.message);
    }

    #[test]
    fn read_verilog_sky130() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let r = run(
            &reg,
            "io.read_verilog",
            &mut ctx,
            json!({"files": [netlist_path(dir.path())]}),
        )
        .unwrap();
        assert_eq!(r["top"], "top");
        assert_eq!(r["modules"], 2);
        assert_eq!(r["insts"], 20);
        let stats = run(&reg, "db.stats", &mut ctx, json!({})).unwrap();
        assert_eq!(stats["modules"], r["modules"]);
        assert_eq!(stats["insts"], r["insts"]);
        // Nets: the constant nets are rows of the count.
        assert_eq!(stats["nets"], r["nets"]);
        let d = ctx.db.snapshot().design;
        assert!(d.top.is_some());
    }

    #[test]
    fn write_verilog_round_trip_sky130() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut a = session(&reg, dir.path());
        run(
            &reg,
            "io.read_verilog",
            &mut a,
            json!({"files": [netlist_path(dir.path())]}),
        )
        .unwrap();
        let out = dir.path().join("out.v").display().to_string();
        let w = run(
            &reg,
            "io.write_verilog",
            &mut a,
            json!({"out": out, "hierarchy": "stored"}),
        )
        .unwrap();
        assert_eq!(w["out"], json!(out));
        assert_eq!(w["modules"], 2);
        let dir2 = tempfile::tempdir().unwrap();
        let mut b = session(&reg, dir2.path());
        run(&reg, "io.read_verilog", &mut b, json!({"files": [out]})).unwrap();
        assert!(a.db.snapshot().design.content_eq(&b.db.snapshot().design));
        // The text is the same bytes every time, and from either session.
        let again = dir.path().join("again.v").display().to_string();
        run(
            &reg,
            "io.write_verilog",
            &mut a,
            json!({"out": again, "hierarchy": "stored"}),
        )
        .unwrap();
        let out_b = dir2.path().join("out.v").display().to_string();
        run(
            &reg,
            "io.write_verilog",
            &mut b,
            json!({"out": out_b, "hierarchy": "stored"}),
        )
        .unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(bytes, std::fs::read(&again).unwrap());
        assert_eq!(bytes, std::fs::read(&out_b).unwrap());
    }

    #[test]
    fn write_verilog_round_trip_keeps_the_top_only_with_top() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut first = session(&reg, dir.path());
        run(
            &reg,
            "io.read_verilog",
            &mut first,
            json!({"files": [netlist_path(dir.path())], "top": "stage"}),
        )
        .unwrap();
        let out = dir.path().join("out.v").display().to_string();
        let written = run(
            &reg,
            "io.write_verilog",
            &mut first,
            json!({"out": out, "hierarchy": "stored"}),
        )
        .unwrap();
        assert_eq!(written["top"], "stage");
        let read_back = |top: Option<&str>| {
            let dir2 = tempfile::tempdir().unwrap();
            let mut other = session(&reg, dir2.path());
            let mut params = json!({"files": [out.clone()]});
            if let Some(t) = top {
                params["top"] = json!(t);
            }
            run(&reg, "io.read_verilog", &mut other, params).unwrap();
            let design = other.db.snapshot().design;
            drop(dir2);
            design
        };
        let same = read_back(Some("stage"));
        assert!(first.db.snapshot().design.content_eq(&same));
        let other = read_back(None);
        assert!(!first.db.snapshot().design.content_eq(&other));
    }

    #[test]
    fn failed_read_leaves_the_design_untouched() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let before = ctx.db.snapshot().design;
        let epoch = ctx.db.snapshot().epoch;
        let bad = dir.path().join("bad.v");
        std::fs::write(
            &bad,
            "module m (a); input a; no_such_cell u (.A(a)); endmodule\n",
        )
        .unwrap();
        let e = run(
            &reg,
            "io.read_verilog",
            &mut ctx,
            json!({"files": [bad.display().to_string()]}),
        )
        .unwrap_err();
        assert_eq!(e.severity(), Severity::Error);
        assert!(e.code().as_str().starts_with("VLG01"), "{e:?}");
        assert!(before.content_eq(&ctx.db.snapshot().design));
        assert_eq!(ctx.db.snapshot().epoch, epoch);
        // A syntax error is also a failed read.
        std::fs::write(&bad, "module m (a;\n").unwrap();
        let e = run(
            &reg,
            "io.read_verilog",
            &mut ctx,
            json!({"files": [bad.display().to_string()]}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0001");
        assert!(before.content_eq(&ctx.db.snapshot().design));
        assert_eq!(ctx.db.snapshot().epoch, epoch);
        // Nothing was committed, so the newest group is still `lib.load`: undo reverts it.
        ctx.db.undo().unwrap();
        assert!(ctx.db.snapshot().design.libs.is_none());
        ctx.db.redo().unwrap();
        assert!(ctx.db.snapshot().design.libs.is_some());
        // The design is still empty, so a good read works.
        run(
            &reg,
            "io.read_verilog",
            &mut ctx,
            json!({"files": [netlist_path(dir.path())]}),
        )
        .unwrap();
    }

    #[test]
    fn second_read_is_vlg0109() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let p = json!({"files": [netlist_path(dir.path())]});
        run(&reg, "io.read_verilog", &mut ctx, p.clone()).unwrap();
        let before = ctx.db.snapshot().design;
        let e = run(&reg, "io.read_verilog", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0109");
        assert!(before.content_eq(&ctx.db.snapshot().design));
    }

    #[test]
    fn missing_file_is_io0002_and_every_one_is_reported() {
        let reg = standard();
        let mut ctx = ctx();
        let p = json!({"files": ["/nonexistent/a.v", "/nonexistent/b.v"]});
        let e = run(&reg, "io.read_verilog", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
        let rest = events(&mut ctx);
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].code().as_str(), "IO0002");
    }

    #[test]
    fn all_errors_reach_the_step_with_spans() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let bad = dir.path().join("bad.v");
        std::fs::write(
            &bad,
            "module m (a); input a; no_cell_1 u1 (.A(a)); no_cell_2 u2 (.A(a)); endmodule\n",
        )
        .unwrap();
        let first = run(
            &reg,
            "io.read_verilog",
            &mut ctx,
            json!({"files": [bad.display().to_string()]}),
        )
        .unwrap_err();
        let rest = events(&mut ctx);
        let errors: Vec<_> = std::iter::once(&first)
            .chain(rest.iter())
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert!(errors.len() >= 2, "{errors:?}");
        assert!(errors.iter().all(|d| !d.locations.is_empty()), "{errors:?}");
    }

    #[test]
    fn notes_and_warnings_are_emitted_on_success() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let f = dir.path().join("n.v");
        std::fs::write(
            &f,
            "(* keep *) module m (a, y); input a; output y;\n\
             sky130_fd_sc_hd__inv_1 u (.A(a), .Y(y)); endmodule\n",
        )
        .unwrap();
        run(
            &reg,
            "io.read_verilog",
            &mut ctx,
            json!({"files": [f.display().to_string()]}),
        )
        .unwrap();
        let got = events(&mut ctx);
        assert!(
            got.iter().any(|d| d.severity() == Severity::Note),
            "{got:?}"
        );
        assert!(
            got.iter().all(|d| d.code().as_str().starts_with("VLG")),
            "{got:?}"
        );
        assert!(got.iter().all(|d| d.severity() != Severity::Error));
        assert!(got.iter().all(|d| !d.locations.is_empty()), "{got:?}");
    }

    #[test]
    fn read_verilog_top_param_and_unknown_param() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let r = run(
            &reg,
            "io.read_verilog",
            &mut ctx,
            json!({"files": [netlist_path(dir.path())], "top": "stage"}),
        )
        .unwrap();
        assert_eq!(r["top"], "stage");
        let e = run(
            &reg,
            "io.read_verilog",
            &mut ctx,
            json!({"files": [], "x": 1}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");
    }

    #[test]
    fn write_verilog_errors() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx();
        let out = dir.path().join("o.v").display().to_string();
        let e = run(
            &reg,
            "io.write_verilog",
            &mut ctx,
            json!({"out": out, "hierarchy": "stored"}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0201");
        assert!(!std::path::Path::new(&out).exists());
        let mut c = session(&reg, dir.path());
        run(
            &reg,
            "io.read_verilog",
            &mut c,
            json!({"files": [netlist_path(dir.path())]}),
        )
        .unwrap();
        let e = run(
            &reg,
            "io.write_verilog",
            &mut c,
            json!({"out": "/nonexistent/dir/o.v", "hierarchy": "stored"}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
    }
}
