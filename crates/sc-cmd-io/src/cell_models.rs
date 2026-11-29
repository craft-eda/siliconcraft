//! `io.write_cell_models`: race-free Verilog models of the library cells.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_format::IO0002;
use sc_io::gds::used_masters;
use sc_io::verilog::{Selection, VLG0218, VLG0219, VLG0223, VLG0224, write_models};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The rows of instances that one chunk of the scan for the cells in use covers.
const SCAN_ROWS: u32 = 1 << 16;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(WriteCellModelsCmd));
}

/// The parameters of `io.write_cell_models`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct WriteCellModelsParams {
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
pub(crate) struct CellModelsWritten {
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
