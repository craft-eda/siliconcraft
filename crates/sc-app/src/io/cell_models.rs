//! `io.write_cell_models`: race-free Verilog models of the library cells.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_format::IO0002;
use sc_io::gds::used_masters;
use sc_io::verilog::{Selection, VLG0218, VLG0219, VLG0223, VLG0224, write_models};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

/// The rows of instances that one chunk of the scan for the cells in use covers.
const SCAN_ROWS: u32 = 1 << 16;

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
    /// The number of clock gates written from the value of `clock_gating_integrated_cell`
    /// alone, because the library stores no latch group for them.
    pub gates_by_value: u32,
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
            Combinational outputs are continuous assignments of the function of the pin. A three-state output is high impedance while its condition holds. A flop is an `always @(posedge ...)` block that changes its stored bit with nonblocking assignments only; an asynchronous clear or preset is in the sensitivity list with its active edge. A flop with both a clear and a preset follows the `clear_preset_var1` and `clear_preset_var2` values of the library while both are active. A latch is a level-sensitive block with nonblocking assignments. A clock-gating cell is a latch that is transparent while the clock is idle and a gate of the clock with it, by the stored edge and test control; its enable and test pins are active high. A stored latch group is checked against that reading (`VLG0222`); a gate with no group is written from the value alone and counted in one note (`VLG0223`). Pins keep the order of the compiled cell (sorted by name, not the order of the Liberty cell), so a netlist must connect the pins of every instance by name; power and ground pins are left out. The command says so in a note (`VLG0224`).\n\n\
            A cell the writer cannot express is an error that names the cell: a bus port (`VLG0209`), a bidirectional, internal or analog pin (`VLG0210`), a state variable outside a flop or latch (`VLG0211`), a missing function (`VLG0212`), a second clock or enable (`VLG0213`), clear and preset values that do not fit one stored bit (`VLG0214`), a clock gate with observability logic (`VLG0215`), a clock gate whose test pin tag and value disagree (`VLG0221`) or whose latch group does not match (`VLG0222`), a cell with an output and no Liberty data (`VLG0225`) or an inconsistent record (`VLG0226`). A request that selects no cell is `VLG0220`. The file is written as `<path>.partial` and renamed. Cells with no output pin (fill and tap cells) are written as modules with no behaviour and counted in one note (`VLG0218`). The command changes nothing in the design.",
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
            "VLG0215", "VLG0216", "VLG0217", "VLG0218", "VLG0219", "VLG0220", "VLG0221",
            "VLG0222", "VLG0223", "VLG0224", "VLG0225", "VLG0226",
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
        let snap = ctx.db.snapshot();
        let sel = match (&p.cells, p.all) {
            (Some(_), true) => {
                return Err(Diagnostic::new(
                    VLG0219,
                    "`cells` and `all` are both given: use one of them",
                ));
            }
            (Some(names), false) => Selection::Named(names.clone()),
            (None, true) => Selection::All,
            (None, false) => {
                // The cells in use, from chunks of instance rows in parallel.
                let d = &snap.design;
                let chunks = d.insts.len().div_ceil(SCAN_ROWS) as usize;
                let lists = sc_kernel::map_range(chunks, |c| {
                    let lo = u32::try_from(c).unwrap_or(u32::MAX) * SCAN_ROWS;
                    used_masters(d, lo..(lo + SCAN_ROWS).min(d.insts.len()))
                });
                let mut used: Vec<u32> = lists.into_iter().flatten().collect();
                used.sort_unstable();
                used.dedup();
                Selection::Used(used)
            }
        };
        let written = write_models(&snap.design, &sel)?;
        let io =
            |e: std::io::Error| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.path));
        let tmp = format!("{}.partial", p.path);
        if let Err(e) = std::fs::write(&tmp, &written.text) {
            let _ = std::fs::remove_file(&tmp);
            return Err(io(e));
        }
        if let Err(e) = std::fs::rename(&tmp, &p.path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(io(e));
        }
        let logicless = u32::try_from(written.logicless.len()).unwrap_or(u32::MAX);
        let gates_by_value = u32::try_from(written.by_value.len()).unwrap_or(u32::MAX);
        if let Some(first) = written.logicless.first() {
            ctx.env.emit(Diagnostic::new(
                VLG0218,
                format!(
                    "{logicless} cells have no output pin and no sequential part and are written with no behaviour, first {first}"
                ),
            ));
        }
        if let Some(first) = written.by_value.first() {
            ctx.env.emit(Diagnostic::new(
                VLG0223,
                format!(
                    "{gates_by_value} clock gates store no latch group and are written from the value of clock_gating_integrated_cell alone, with the enable and test pins read as active high, first {first}"
                ),
            ));
        }
        ctx.env.emit(Diagnostic::new(
            VLG0224,
            "the ports of the models are in name order, not the order of the Liberty cells: connect the pins of every instance by name",
        ));
        Ok(CellModelsWritten {
            path: p.path,
            modules: written.modules,
            bytes: written.text.len() as u64,
            logicless,
            gates_by_value,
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
        session_with(reg, dir, true)
    }

    /// [`session`] with or without the netlist read.
    fn session_with(reg: &Registry, dir: &std::path::Path, netlist: bool) -> Ctx {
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
        if netlist {
            let path = dir.join("n.v");
            std::fs::write(&path, sc_testdata::SKY130_SMALL_V).unwrap();
            reg.command("io.read_verilog")
                .unwrap()
                .run_json(&mut ctx, json!({"files": [path.display().to_string()]}))
                .unwrap();
        }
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
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[0].code().as_str(), "VLG0218");
        assert_eq!(notes[0].severity(), Severity::Note);
        assert!(
            notes[0].message.contains("first sky130_fd_sc_hd__fill_1"),
            "{}",
            notes[0].message
        );
        // The ports are in name order: every run says so.
        assert_eq!(notes[1].code().as_str(), "VLG0224");
        assert_eq!(notes[1].severity(), Severity::Note);
        assert!(
            notes[1].message.contains("name order") && notes[1].message.contains("by name"),
            "{}",
            notes[1].message
        );
    }

    #[test]
    fn clock_gates_with_no_latch_group_are_counted_in_one_note() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let out = dir.path().join("cells.v").display().to_string();
        let r = run(
            &reg,
            &mut ctx,
            json!({"path": out, "cells": [
                "sky130_fd_sc_hd__sdlclkp_1", "sky130_fd_sc_hd__dlclkp_1", "sky130_fd_sc_hd__nand2_1"
            ]}),
        )
        .unwrap();
        assert_eq!(r["gates_by_value"], 2);
        let notes = events(&mut ctx);
        let codes: Vec<&str> = notes.iter().map(|n| n.code().as_str()).collect();
        assert_eq!(codes, ["VLG0223", "VLG0224"], "{notes:?}");
        assert_eq!(notes[0].severity(), Severity::Note);
        assert!(
            notes[0].message.starts_with("2 clock gates")
                && notes[0].message.contains("active high")
                && notes[0].message.contains("first sky130_fd_sc_hd__dlclkp_1"),
            "{}",
            notes[0].message
        );
        // No gate: no such note.
        let r = run(
            &reg,
            &mut ctx,
            json!({"path": out, "cells": ["sky130_fd_sc_hd__nand2_1"]}),
        )
        .unwrap();
        assert_eq!(r["gates_by_value"], 0);
        let codes: Vec<String> = events(&mut ctx)
            .iter()
            .map(|n| n.code().as_str().to_owned())
            .collect();
        assert_eq!(codes, ["VLG0224"]);
    }

    #[test]
    fn a_request_that_selects_no_cell_is_an_error_and_writes_no_file() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("cells.v").display().to_string();
        // No netlist is loaded: the default selection is empty.
        let mut ctx = session_with(&reg, dir.path(), false);
        let e = run(&reg, &mut ctx, json!({"path": out})).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0220");
        assert!(
            e.message.contains("no instance of a library cell") && e.message.contains("netlist"),
            "{}",
            e.message
        );
        // The empty list of cells.
        let mut ctx = session(&reg, dir.path());
        let e = run(&reg, &mut ctx, json!({"path": out, "cells": []})).unwrap_err();
        assert_eq!(e.code().as_str(), "VLG0220");
        assert_eq!(e.message, "`cells` is empty");
        assert!(!std::path::Path::new(&out).exists());
        assert!(!std::path::Path::new(&format!("{out}.partial")).exists());
    }

    #[test]
    fn the_file_is_written_by_a_rename_and_no_partial_file_stays() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = session(&reg, dir.path());
        let out = dir.path().join("cells.v").display().to_string();
        run(&reg, &mut ctx, json!({"path": out})).unwrap();
        assert!(!std::path::Path::new(&format!("{out}.partial")).exists());
        // A partial file that cannot be written: the error names the path and the file of the
        // earlier run stays as it was.
        let before = std::fs::read_to_string(&out).unwrap();
        std::fs::create_dir(format!("{out}.partial")).unwrap();
        let e = run(
            &reg,
            &mut ctx,
            json!({"path": out, "cells": ["sky130_fd_sc_hd__nand2_1"]}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
        assert!(e.message.contains(&out), "{}", e.message);
        assert_eq!(std::fs::read_to_string(&out).unwrap(), before);
        std::fs::remove_dir(format!("{out}.partial")).unwrap();
        // A target that cannot be replaced (a directory): the error names the path, and the
        // partial file is removed.
        let target = dir.path().join("taken");
        std::fs::create_dir(&target).unwrap();
        let t = target.display().to_string();
        let e = run(&reg, &mut ctx, json!({"path": t})).unwrap_err();
        assert_eq!(e.code().as_str(), "IO0002");
        assert!(e.message.contains(&t), "{}", e.message);
        assert!(!std::path::Path::new(&format!("{t}.partial")).exists());
        assert!(target.is_dir());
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
