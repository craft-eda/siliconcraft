//! `io.write_cell_models`: race-free Verilog models of the library cells.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_format::IO0002;
use sc_io::verilog::{Selection, VLG0218, VLG0219, write_models};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(WriteCellModelsCmd));
}

/// The parameters of `io.write_cell_models`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteCellModelsParams {
    /// The Verilog file to write.
    pub path: String,
    /// The names of the cells to write. Without it, the cells that the instances of the
    /// design use. Not with `all`.
    #[serde(default)]
    pub cells: Option<Vec<String>>,
    /// Write every cell of the library set. Not with `cells`.
    #[serde(default)]
    pub all: bool,
}

/// The output of `io.write_cell_models`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CellModelsWritten {
    /// The file written, as given.
    pub path: String,
    /// The number of modules written.
    pub modules: u32,
    /// The size of the file, in bytes.
    pub bytes: u64,
    /// The number of cells written with no behaviour: cells with no output pin and no flop,
    /// latch or clock gate.
    pub logicless: u32,
}

struct WriteCellModelsCmd;

impl Command<Ctx> for WriteCellModelsCmd {
    type Params = WriteCellModelsParams;
    type Output = CellModelsWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_cell_models",
            "Write race-free Verilog models of library cells",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Writes one Verilog module for each library cell, from the compiled library alone, so that a gate-level netlist simulates the same in any simulator. The cell files of a kit are not read and not changed.\n\n\
            `cells` lists the cells to write. Without it the file has the cells that the instances of the design use; `all` writes every cell of the library set. Giving both is an error. The modules come in name order and the text is the same for the same library.\n\n\
            Combinational outputs are continuous assignments of the function of the pin. A three-state output is high impedance while its condition holds. A flop is an `always @(posedge ...)` block that changes its stored bit with nonblocking assignments only; an asynchronous clear or preset is in the sensitivity list with its active edge. A flop with both a clear and a preset follows the `clear_preset_var1` and `clear_preset_var2` values of the library while both are active. A latch is a level-sensitive block with nonblocking assignments. A clock-gating cell is a latch that is transparent while the clock is idle and a gate of the clock with it, by the stored edge and test control; its enable and test pins are active high. Pins keep the order of the compiled cell (sorted by name); power and ground pins are left out.\n\n\
            A cell the writer cannot express is an error that names the cell: a bus port (`VLG0209`), a bidirectional, internal or analog pin (`VLG0210`), a state variable outside a flop or latch (`VLG0211`), a missing function (`VLG0212`), a second clock or enable (`VLG0213`), clear and preset without complementary values (`VLG0214`) or a clock gate with observability logic (`VLG0215`). Cells with no output pin (fill and tap cells) are written as modules with no behaviour and counted in one note (`VLG0218`). The command changes nothing in the design.",
        )
        .with_examples(const { &[
            Example::flow(
                "Write the models of the cells a netlist uses",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "models"
command = "io.write_cell_models"
params = { path = "out/help/cells.v" }
"#,
            ),
        ]})
        .with_see_also(&["io.write_verilog", "lib.load"])
        .with_diagnostics(&[
            "IO0002", "VLG0202", "VLG0209", "VLG0210", "VLG0211", "VLG0212", "VLG0213", "VLG0214",
            "VLG0215", "VLG0216", "VLG0217", "VLG0218", "VLG0219",
        ])
        .with_outputs(&["path"])
        .with_plain_strings(&["cells"])
        .with_facts(&[Fact::Library], &[], &[])
    }

    fn run(
        &self,
        ctx: &mut Ctx,
        p: WriteCellModelsParams,
    ) -> Result<CellModelsWritten, Diagnostic> {
        let sel = match (&p.cells, p.all) {
            (Some(_), true) => {
                return Err(Diagnostic::new(
                    VLG0219,
                    "`cells` and `all` are both given: use one of them",
                ));
            }
            (Some(names), false) => Selection::Named(names.clone()),
            (None, true) => Selection::All,
            (None, false) => Selection::Used,
        };
        let snap = ctx.db.snapshot();
        let written = write_models(&snap.design, &sel)?;
        std::fs::write(&p.path, &written.text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.path)))?;
        let logicless = u32::try_from(written.logicless.len()).unwrap_or(u32::MAX);
        if let Some(first) = written.logicless.first() {
            ctx.env.emit(Diagnostic::new(
                VLG0218,
                format!(
                    "{logicless} cells have no output pin and no sequential part and are written with no behaviour, first {first}"
                ),
            ));
        }
        Ok(CellModelsWritten {
            path: p.path,
            modules: written.modules,
            bytes: written.text.len() as u64,
            logicless,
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

    use crate::{BuildId, Registry};

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn run(
        reg: &Registry,
        ctx: &mut Ctx,
        p: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        reg.command("io.write_cell_models")
            .unwrap()
            .run_json(ctx, p)
    }

    /// A session with the sky130 library built and loaded and the small netlist read.
    fn session(reg: &Registry, dir: &std::path::Path) -> Ctx {
        let hd = sc_testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        let sclib = dir.join("hd.sclib").display().to_string();
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs() {
            ctx.env.knobs.insert(d.name, d.default);
        }
        let build = json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": sclib,
        });
        reg.command("lib.build")
            .unwrap()
            .run_json(&mut ctx, build)
            .unwrap();
        reg.command("lib.load")
            .unwrap()
            .run_json(&mut ctx, json!({"corner": "tt", "sclib": [sclib]}))
            .unwrap();
        let netlist = dir.join("n.v");
        std::fs::write(&netlist, sc_testdata::SKY130_SMALL_V).unwrap();
        reg.command("io.read_verilog")
            .unwrap()
            .run_json(&mut ctx, json!({"files": [netlist.display().to_string()]}))
            .unwrap();
        let _ = ctx.env.events.take_sorted();
        ctx
    }

    fn events(ctx: &mut Ctx) -> Vec<Diagnostic> {
        let (events, _) = ctx.env.events.take_sorted();
        events.into_iter().map(|(_, _, d)| d).collect()
    }

    #[test]
    fn contract() {
        let reg = standard();
        let m = reg.command("io.write_cell_models").unwrap().meta();
        assert_eq!(m.outputs, ["path"]);
        assert_eq!(m.requires, [Fact::Library]);
        assert!(m.provides.is_empty() && m.invalidates.is_empty());
        assert_eq!(m.kind, CommandKind::Query);
    }

    #[test]
    fn the_cells_of_the_netlist_are_written_by_default() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let out = dir.path().join("cells.v").display().to_string();
        let r = run(&reg, &mut ctx, json!({"path": out})).unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(r["path"], json!(out));
        assert_eq!(r["bytes"], json!(text.len()));
        assert_eq!(r["logicless"], 0);
        // One module for each distinct cell of the netlist, in name order.
        let used: std::collections::BTreeSet<String> = sc_testdata::SKY130_SMALL_V
            .split_whitespace()
            .filter(|w| w.starts_with("sky130_fd_sc_hd__"))
            .map(str::to_owned)
            .collect();
        let written: Vec<&str> = text
            .lines()
            .filter_map(|l| l.strip_prefix("module "))
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        assert_eq!(written.len() as u64, r["modules"].as_u64().unwrap());
        assert_eq!(written, used.iter().map(String::as_str).collect::<Vec<_>>());
        assert_ne!(written.len(), 0);
        // The text does not depend on the run.
        let again = dir.path().join("again.v").display().to_string();
        run(&reg, &mut ctx, json!({"path": again})).unwrap();
        assert_eq!(std::fs::read_to_string(&again).unwrap(), text);
    }

    #[test]
    fn named_cells_write_only_those_and_count_cells_with_no_logic() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let out = dir.path().join("cells.v").display().to_string();
        let r = run(
            &reg,
            &mut ctx,
            json!({"path": out, "cells": ["sky130_fd_sc_hd__nand2_1", "sky130_fd_sc_hd__fill_1"]}),
        )
        .unwrap();
        assert_eq!(r["modules"], 2);
        assert_eq!(r["logicless"], 1);
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("module sky130_fd_sc_hd__nand2_1 ("), "{text}");
        assert!(text.contains("module sky130_fd_sc_hd__fill_1 ("), "{text}");
        let notes = events(&mut ctx);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].code().as_str(), "VLG0218");
        assert_eq!(notes[0].severity(), Severity::Note);
        assert!(
            notes[0].message.contains("first sky130_fd_sc_hd__fill_1"),
            "{}",
            notes[0].message
        );
    }

    #[test]
    fn a_wrong_request_is_an_error_with_its_code() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let out = dir.path().join("cells.v").display().to_string();
        let e = run(
            &reg,
            &mut ctx,
            json!({"path": out, "cells": [], "all": true}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0219");
        let e = run(&reg, &mut ctx, json!({"path": out, "cells": ["nope_1"]})).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0216");
        assert!(e.message.contains("nope_1"), "{}", e.message);
        let e = run(&reg, &mut ctx, json!({"path": "/nonexistent/dir/c.v"})).unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
        assert!(!std::path::Path::new(&out).exists());
    }
}
