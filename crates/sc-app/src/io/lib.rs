//! `lib.load`: loads compiled libraries into the design.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::{Diagnostic, Severity};
use sc_api::fact::Fact;
use sc_db::library::{
    Domain, InputLevels, IoRole, Library, Master, OutputLevels, PinDirection, PinUse, Polarity,
    Role,
};
use sc_db::{DbError, LibSet, match_cells};
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::builtin::blake3_text;
use crate::codes::NO_LIBRARY;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(LibLoadCmd));
    reg.add(Box::new(LibIoCellsCmd));
}

/// The parameters of `lib.load`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibLoadParams {
    /// The name of the corner the libraries are for.
    pub corner: String,
    /// The compiled library files, in `LibCellId` order.
    pub sclib: Vec<String>,
    /// More corners after the one above, in declaration order. Each has its own library files;
    /// its cells are matched to those of the first corner by name. Empty: one corner.
    #[serde(default)]
    pub corners: Vec<CornerSpec>,
}

/// A corner after the first one of `lib.load`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CornerSpec {
    /// The name of the corner. Unique among the corners of the design.
    pub name: String,
    /// The compiled library files of the corner, in `LibCellId` order of the corner.
    pub sclib: Vec<String>,
    /// The name of the RC corner that goes with this corner. Omitted: the name of the corner.
    #[serde(default)]
    pub rc: Option<String>,
}

/// The output of `lib.load`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LibLoaded {
    /// The name of the corner.
    pub corner: String,
    /// The number of library cells in the set.
    pub cells: u32,
    /// The identity of each library, `blake3:<hex>`, in load order.
    pub libraries: Vec<String>,
    /// The corners after the first, in declaration order. Not shown when there are none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub corners: Vec<CornerLoaded>,
}

/// A corner after the first one, as loaded.
#[derive(Debug, Serialize, JsonSchema)]
pub struct CornerLoaded {
    /// The name of the corner.
    pub name: String,
    /// The name of its RC corner.
    pub rc: String,
    /// The number of cells of the first corner that this corner lacks. They are not usable.
    pub missing: u32,
    /// The identity of each library, `blake3:<hex>`, in load order.
    pub libraries: Vec<String>,
}

struct LibLoadCmd;

impl Command<Ctx> for LibLoadCmd {
    type Params = LibLoadParams;
    type Output = LibLoaded;

    /// Keeps the power intent: it loads library masters; no cell or net of the design changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "lib.load",
            "Load compiled libraries for one or more corners",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["sclib", "corners[].sclib"],
        )
        .with_keeps_power_intent()
        .with_description(
            "Loads compiled libraries (`.sclib` files) for one corner into the design. After it the design has masters with sizes, pins and timing, and the fact `library` holds.\n\n\
            The design takes one library set. A second load is an error. The files are listed in cell ID order, and the cells of two libraries must not share a name.\n\n\
            `corners` adds more corners after the first, each with its own `.sclib` files and an optional RC corner name (default: the corner name). The first corner is the reference: other corners match its cells by name. The usable cells are those of the first corner that every corner has. A cell that a corner lacks is a note (`DB0210`) naming the corner, and an instance of it is an error. A cell that two corners share must have the same pins and the same timing arcs (from pin, to pin, sense and timing type); table values may differ. Corner names are unique. Without `corners` the design has one corner.\n\n\
            Every command that reads a netlist, a floorplan or a placement needs the library first.",
        )
        .with_examples(const { &[
            Example::command("Load the library built by `lib.build`", "lib load --corner tt --sclib out/help/hd.sclib"),
        ]})
        .with_see_also(&["lib.build", "io.read_verilog"])
        .with_diagnostics(&["DB0201", "DB0202", "DB0203", "DB0205", "DB0206", "DB0207", "DB0208", "DB0209", "DB0210", "DB0211", "SCL0001", "SCL0002", "SCL0004"])
        .with_undoable(true)
        .with_facts(&[], &[Fact::Library], &[])
        .with_plain_strings(&["corner", "corners[].name", "corners[].rc"])
    }

    fn run(&self, ctx: &mut Ctx, p: LibLoadParams) -> Result<LibLoaded, Diagnostic> {
        let set = LibSet::load(&p.corner, &p.sclib)?;
        // Everything is read and checked before the first change, so a failure leaves the design
        // as it was.
        let mut names = vec![p.corner.as_str()];
        let mut extra = Vec::new();
        for c in &p.corners {
            if names.contains(&c.name.as_str()) {
                return Err(DbError::DuplicateCorner(c.name.clone()).into());
            }
            names.push(&c.name);
            let other = LibSet::load(&c.name, &c.sclib)?;
            let (map, diags) = match_cells(&set, &other, &c.name);
            let missing = map.iter().filter(|m| m.is_none()).count();
            let mut errors = Vec::new();
            for d in diags {
                if d.severity() == Severity::Error {
                    errors.push(d);
                } else {
                    ctx.env.emit(d);
                }
            }
            if !errors.is_empty() {
                let first = errors.remove(0);
                for d in errors {
                    ctx.env.emit(d);
                }
                return Err(first);
            }
            extra.push((c, other, missing));
        }
        let corners = extra
            .iter()
            .map(|(c, s, missing)| CornerLoaded {
                name: c.name.clone(),
                rc: c.rc.clone().unwrap_or_else(|| c.name.clone()),
                missing: u32::try_from(*missing).unwrap_or(u32::MAX),
                libraries: s.libs.iter().map(|l| blake3_text(l.digest)).collect(),
            })
            .collect();
        let out = LibLoaded {
            corner: p.corner,
            cells: set.cell_count(),
            libraries: set.libs.iter().map(|l| blake3_text(l.digest)).collect(),
            corners,
        };
        let mut t = ctx.db.begin();
        t.set_libs(set)?;
        for (c, other, _) in extra {
            t.add_corner(&c.name, c.rc.as_deref().unwrap_or(&c.name), other)?;
        }
        let _ = t.commit("lib.load");
        Ok(out)
    }
}

/// The parameters of `lib.io_cells`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LibIoCellsParams {
    /// List only the cells that have this role. A cell whose role is not decided is listed when
    /// the role is one of its candidates.
    #[serde(default)]
    pub role: Option<IoRole>,
}

/// The output of `lib.io_cells`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LibIoCells {
    /// The I/O cells, library by library in load order, each library in cell name order.
    pub cells: Vec<IoCellOut>,
}

/// One I/O cell.
#[derive(Debug, Serialize, JsonSchema)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each Liberty cell attribute"
)]
pub struct IoCellOut {
    /// The cell name.
    pub name: String,
    /// The name of the library of the cell.
    pub library: String,
    /// The role, when one marker decides it alone.
    pub role: Option<IoRole>,
    /// The candidates, when the markers do not decide the role.
    pub candidates: Vec<IoRole>,
    /// The LEF class and subclass.
    pub class: String,
    /// Width and height in microns.
    pub size_um: [f64; 2],
    /// The placement site, if the macro names one.
    pub site: Option<String>,
    /// Liberty `pad_cell`.
    pub pad_cell: bool,
    /// Liberty `is_filler_cell`.
    pub is_filler_cell: bool,
    /// Liberty `dont_touch`.
    pub dont_touch: bool,
    /// Liberty `dont_use`.
    pub dont_use: bool,
    /// Liberty `bond_pads`.
    pub bond_pads: Option<u32>,
    /// The signal pins.
    pub signal_pins: Vec<IoSignalPin>,
    /// The power and ground pins.
    pub supply_pins: Vec<IoSupplyPin>,
    /// What a supply pad provides, from its `is_pad` pins.
    pub supplies: Vec<IoSupply>,
    /// For a supply pad whose Liberty file marks no pad pin: the power and ground pins, among
    /// which the supply is not decided.
    pub supply_candidates: Vec<String>,
}

/// A signal pin of an I/O cell.
#[derive(Debug, Serialize, JsonSchema)]
pub struct IoSignalPin {
    /// The pin name.
    pub name: String,
    /// The direction.
    pub direction: PinDirection,
    /// Liberty `is_pad`: the pin is the pad.
    pub pad: bool,
    /// Liberty `drive_current` in mA.
    pub drive_current_ma: Option<f64>,
    /// Liberty `related_power_pin`.
    pub power: Option<String>,
    /// Liberty `related_ground_pin`.
    pub ground: Option<String>,
    /// The input levels the pin names (Liberty `input_voltage`), in volts.
    pub input_levels: Option<InputLevels>,
    /// The output levels the pin names (Liberty `output_voltage`), in volts.
    pub output_levels: Option<OutputLevels>,
}

/// A power or ground pin of an I/O cell.
#[derive(Debug, Serialize, JsonSchema)]
pub struct IoSupplyPin {
    /// The pin name.
    pub name: String,
    /// Power or ground, from the LEF `USE`.
    pub polarity: Polarity,
    /// Liberty `is_pad`: the pin is the pad.
    pub pad: bool,
    /// The voltage in volts, from the `voltage_map` of the Liberty file.
    pub voltage_v: Option<f64>,
}

/// A supply that a supply pad provides.
#[derive(Debug, Serialize, JsonSchema)]
pub struct IoSupply {
    /// The pad pin.
    pub pin: String,
    /// Power or ground.
    pub polarity: Polarity,
    /// The rail the pad connects, when the pad pin is a Liberty `pg_pin`.
    pub rail: Option<String>,
    /// The related power or ground pin of a Liberty `pin` marked as the pad, as written.
    pub related: Option<String>,
    /// The domain, when a marker decides it.
    pub domain: Option<Domain>,
    /// The candidates, when no marker decides the domain.
    pub domain_candidates: Vec<Domain>,
    /// The voltage of the rail in volts.
    pub voltage_v: Option<f64>,
}

struct LibIoCellsCmd;

fn class_words(m: &Master) -> String {
    match m.io.as_ref().and_then(|i| i.sub) {
        Some(s) => s.lef_words().to_owned(),
        None => match m.class {
            sc_db::library::MasterClass::Pad => "PAD".to_owned(),
            sc_db::library::MasterClass::Cover => "COVER".to_owned(),
            c => format!("{c:?}"),
        },
    }
}

/// The name of the supply pin at `index` of the master.
fn related_name(m: &sc_db::library::Master, index: Option<u16>) -> Option<String> {
    m.pins.get(usize::from(index?)).map(|q| q.name.clone())
}

fn cell_out(lib: &Library, c: &sc_db::library::IoCell) -> IoCellOut {
    let m = &lib.masters[c.master];
    let um = |d: i32| f64::from(d) / f64::from(lib.dbu_per_micron);
    let io = m.io.clone().unwrap_or_default();
    let (role, candidates) = match &c.role {
        Role::Decided(r) => (Some(*r), Vec::new()),
        Role::Ambiguous(v) => (None, v.clone()),
    };
    let mut signal_pins = Vec::new();
    let mut supply_pins = Vec::new();
    for p in &m.pins {
        let pad = p.pad.clone().unwrap_or_default();
        match p.use_ {
            PinUse::Power | PinUse::Ground => supply_pins.push(IoSupplyPin {
                name: p.name.clone(),
                polarity: if p.use_ == PinUse::Power {
                    Polarity::Power
                } else {
                    Polarity::Ground
                },
                pad: pad.is_pad,
                voltage_v: p.supply.as_ref().and_then(|s| s.volts),
            }),
            _ => signal_pins.push(IoSignalPin {
                name: p.name.clone(),
                direction: p.direction,
                pad: pad.is_pad,
                drive_current_ma: pad.drive_current_ma,
                power: related_name(m, p.related.power),
                ground: related_name(m, p.related.ground),
                input_levels: pad.input_voltage,
                output_levels: pad.output_voltage,
            }),
        }
    }
    IoCellOut {
        name: m.name.clone(),
        library: lib.name.clone(),
        role,
        candidates,
        class: class_words(m),
        size_um: [um(m.size.x), um(m.size.y)],
        site: m.site.map(|s| lib.sites[s.index()].name.clone()),
        pad_cell: io.pad_cell,
        is_filler_cell: io.is_filler_cell,
        dont_touch: io.dont_touch,
        dont_use: m.dont_use,
        bond_pads: io.bond_pads,
        signal_pins,
        supply_pins,
        supplies: c
            .supplies
            .iter()
            .map(|s| IoSupply {
                pin: s.pin.clone(),
                polarity: s.polarity,
                rail: s.rail.clone(),
                related: s.related.clone(),
                domain: s.domain,
                domain_candidates: if s.domain.is_some() {
                    Vec::new()
                } else {
                    vec![Domain::Core, Domain::Io]
                },
                voltage_v: s.volts,
            })
            .collect(),
        supply_candidates: c.supply_candidates.clone(),
    }
}

impl Command<Ctx> for LibIoCellsCmd {
    type Params = LibIoCellsParams;
    type Output = LibIoCells;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "lib.io_cells",
            "List the I/O cells of the loaded libraries by role",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Lists the I/O cells of the loaded libraries with their role: signal pad, supply pad, corner, filler, bond pad, bump or break. A role comes only from a marker that decides it alone: the LEF subclasses `PAD INPUT`, `PAD OUTPUT`, `PAD INOUT` (signal pad), `PAD POWER` (supply pad), `COVER BUMP` (bump) and the corner subclasses of `ENDCAP` (corner), and the Liberty `is_pad` marker for a cell of class `PAD` without a subclass. A cell whose markers do not decide is listed with its candidates and no role: `PAD SPACER` (corner, filler or break) and a plain `COVER` cell (bond pad). Nothing is decided from a name or a shape.\n\n\
            Each cell shows its size, site, Liberty flags, signal pins (direction, pad marker, drive current, supply pins and voltage levels) and power pins. A supply pad shows the supply its `is_pad` pins provide: the rail (when the pad pin is a Liberty `pg_pin`) or the related pin as written (when it is a `pin`), power or ground, and the voltage when `voltage_map` gives it. The domain of a rail is the I/O ring when a pad pin of a signal pad is powered from it; for any other rail no marker decides and both domains are listed as candidates. A supply pad without a Liberty pad marker lists its power and ground pins as candidates. Voltages are in volts and currents in mA.\n\n\
            `role` lists only the cells with that role, and the cells that have it as a candidate. The query reads the design's libraries and changes nothing.",
        )
        .with_examples(const { &[
            Example::flow(
                "The bond pad of the IHP I/O library",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/io.sclib"] }

[[step]]
path = "io_cells"
command = "lib.io_cells"
params = { role = "bond_pad" }
"#,
            ),
        ]})
        .with_see_also(&["lib.load", "lib.build"])
        .with_diagnostics(&["APP0802"])
        .with_facts(&[Fact::Library], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: LibIoCellsParams) -> Result<LibIoCells, Diagnostic> {
        let snap = ctx.db.snapshot();
        let Some(set) = snap.design.libs.as_deref() else {
            return Err(Diagnostic::new(
                NO_LIBRARY,
                "lib.io_cells: the design holds no library: run `lib.load` first",
            ));
        };
        let mut cells = Vec::new();
        for l in &set.libs {
            for c in l.library.io_cells() {
                let keep = match (&p.role, &c.role) {
                    (None, _) => true,
                    (Some(r), Role::Decided(d)) => r == d,
                    (Some(r), Role::Ambiguous(v)) => v.contains(r),
                };
                if keep {
                    cells.push(cell_out(&l.library, &c));
                }
            }
        }
        Ok(LibIoCells { cells })
    }
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Diagnostic;
    use sc_api::knob::Knobs;
    use sc_db::Db;
    use sc_db::MasterRef;
    use sc_kernel::Ctx;
    use sc_libbuild::LibFitKnobs;
    use serde_json::json;

    use crate::{BuildId, Registry};

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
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

    /// Builds sky130 into `out` and returns the digest of the library.
    fn build_sky130(reg: &Registry, ctx: &mut Ctx, out: &str) -> String {
        let dir = sc_testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        let p = json!({
            "liberty": dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": dir.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        });
        let built = run(reg, "lib.build", ctx, p).unwrap();
        built["digest"].as_str().unwrap().to_owned()
    }

    #[test]
    fn lib_load_contract() {
        let reg = standard();
        let m = reg.command("lib.load").unwrap().meta();
        assert_eq!(m.inputs, ["sclib", "corners[].sclib"]);
        assert!(m.outputs.is_empty() && m.knobs.is_empty());
        assert_eq!(m.provides, [sc_api::fact::Fact::Library]);
        assert!(m.requires.is_empty() && m.invalidates.is_empty());
        assert!(m.undoable);
        assert_eq!(m.kind, sc_api::command::CommandKind::Mutation);
    }

    #[test]
    fn lib_load_sky130() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("hd.sclib").display().to_string();
        let mut ctx = ctx();
        let digest = build_sky130(&reg, &mut ctx, &out);
        let r = run(
            &reg,
            "lib.load",
            &mut ctx,
            json!({"corner": "tt", "sclib": [out]}),
        )
        .unwrap();
        assert_eq!(r["corner"], "tt");
        assert_eq!(r["cells"], 437);
        assert_eq!(r["libraries"], json!([digest]));
        let snap = ctx.db.snapshot();
        let libs = snap.design.libs.as_ref().unwrap();
        let cell = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
        drop(snap);
        let mut t = ctx.db.begin();
        let top = t.add_module("top");
        t.add_inst("u0", top, MasterRef::LibCell(cell)).unwrap();
        let _ = t.commit("inst");
    }

    #[test]
    fn lib_load_twice_is_db0205() {
        let reg = standard();
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("hd.sclib").display().to_string();
        let mut ctx = ctx();
        build_sky130(&reg, &mut ctx, &out);
        let p = json!({"corner": "tt", "sclib": [out]});
        run(&reg, "lib.load", &mut ctx, p.clone()).unwrap();
        let e = run(&reg, "lib.load", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "DB0205");
    }

    #[test]
    fn lib_load_missing_file_is_db0206() {
        let reg = standard();
        let mut ctx = ctx();
        let p = json!({"corner": "tt", "sclib": ["/nonexistent/x.sclib"]});
        let e = run(&reg, "lib.load", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "DB0206");
        assert!(ctx.db.snapshot().design.libs.is_none());
    }

    #[test]
    fn lib_load_no_files_is_db0204() {
        let reg = standard();
        let mut ctx = ctx();
        let e = run(
            &reg,
            "lib.load",
            &mut ctx,
            json!({"corner": "tt", "sclib": []}),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "DB0204");
    }

    #[test]
    fn lib_load_rejects_unknown_param() {
        let reg = standard();
        let mut ctx = ctx();
        let p = json!({"corner": "tt", "sclib": [], "x": 1});
        let e = run(&reg, "lib.load", &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "API0001");
    }
}
