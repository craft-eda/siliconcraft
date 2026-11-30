//! `floorplan.place_macro`: place macros by hand, from the step, a TOML file or a placed DEF.
//!
//! The checks are in `sc_floorplan::macro_place`; this command reads the source, turns it into
//! corners in DBU and commits the placements in one transaction.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Orient, Point};
use sc_core::names::NameLookup as _;
use sc_core::units::DbuPerMicron;
use sc_db::library::MasterClass;
use sc_db::{LibSet, MasterRef, PlaceStatus};
use sc_def::{self as def, DefOrient, Placement};
use sc_floorplan::codes;
use sc_floorplan::macro_place::{MacroAt, place_macros};
use sc_format::IO0002;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

pub(crate) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(PlaceMacroCmd));
}

/// An orientation of the DEF reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
pub enum OrientParam {
    /// No change.
    N,
    /// Turned by 180 degrees.
    S,
    /// Turned by 270 degrees.
    E,
    /// Turned by 90 degrees.
    W,
    /// Mirrored about the y axis.
    FN,
    /// Mirrored about the x axis.
    FS,
    /// Mirrored, then turned (`MY90`).
    FE,
    /// Mirrored, then turned (`MX90`).
    FW,
}

impl OrientParam {
    fn orient(self) -> Orient {
        match self {
            OrientParam::N => Orient::N,
            OrientParam::S => Orient::S,
            OrientParam::E => Orient::E,
            OrientParam::W => Orient::W,
            OrientParam::FN => Orient::FN,
            OrientParam::FS => Orient::FS,
            OrientParam::FE => Orient::FE,
            OrientParam::FW => Orient::FW,
        }
    }
}

/// The status the placed macros get.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum StatusParam {
    /// `FIXED`: the placement steps keep the macros where they are.
    Fixed,
    /// `PLACED`: a mixed-size global placement may move them.
    Placed,
}

/// One macro of `floorplan.place_macro`, also one `[[macro]]` table of its file.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MacroParam {
    /// The instance name of the macro (a block instance).
    pub instance: String,
    /// The lower-left corner of the placed outline in microns, as a DEF component location.
    pub at_um: [f64; 2],
    /// The orientation: `N`, `S`, `E`, `W`, `FN`, `FS`, `FE` or `FW`.
    pub orient: OrientParam,
}

/// The parameters of `floorplan.place_macro`: exactly one of `macros`, `file` and `def`, and
/// the status. None has a default.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceMacroParams {
    /// The macros, each with its instance, corner and orientation.
    #[serde(default)]
    pub macros: Option<Vec<MacroParam>>,
    /// A TOML file of `[[macro]]` tables with `instance`, `at_um` and `orient`.
    #[serde(default)]
    pub file: Option<String>,
    /// A placed DEF: every component that is a block instance of the design gives its location
    /// and orientation; the other components are skipped.
    #[serde(default)]
    pub def: Option<String>,
    /// `fixed` or `placed`: the status of every macro of the step.
    pub status: StatusParam,
}

/// The file form of `floorplan.place_macro`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MacroFile {
    #[serde(rename = "macro", default)]
    macros: Vec<MacroParam>,
}

/// The output of `floorplan.place_macro`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceMacroOut {
    /// The macros placed.
    pub placed: u32,
    /// The macros among them that were placed or fixed before.
    pub replaced: u32,
    /// The components of a placed DEF that are no block instance of the design, skipped; 0
    /// without `def`.
    pub skipped: u32,
}

struct PlaceMacroCmd;

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// The corner `um` of macro `name` in DBU (`FLP0065` when it is not a whole number of DBU).
fn corner(units: DbuPerMicron, name: &str, um: [f64; 2]) -> Result<Point, Diagnostic> {
    let one = |v: f64| {
        units.to_dbu(v).map_err(|_| {
            Diagnostic::new(
                codes::MACRO_VALUE,
                format!(
                    "macro `{name}` is given the corner ({}, {}) um, which is not a whole number of DBU ({} per micron) within the coordinate range",
                    um[0],
                    um[1],
                    units.get()
                ),
            )
        })
    };
    Ok(Point {
        x: one(um[0])?,
        y: one(um[1])?,
    })
}

fn def_orient(o: DefOrient) -> Orient {
    match o {
        DefOrient::N => Orient::N,
        DefOrient::S => Orient::S,
        DefOrient::E => Orient::E,
        DefOrient::W => Orient::W,
        DefOrient::Fn => Orient::FN,
        DefOrient::Fs => Orient::FS,
        DefOrient::Fe => Orient::FE,
        DefOrient::Fw => Orient::FW,
    }
}

/// The block components of the placed DEF `path`: those whose name is a block instance of the
/// design, and those whose master is a block of `libs` (an unknown name, refused later as
/// `FLP0056`). Returns them with the count of the other components.
fn from_def(
    ctx: &mut Ctx,
    path: &str,
    libs: &LibSet,
    is_block: &dyn Fn(&str) -> bool,
) -> Result<(Vec<MacroAt>, usize), Diagnostic> {
    let bytes = std::fs::read(path)
        .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {path}: {e}")))?;
    let (model, notes) = match def::read(&bytes, path) {
        Ok(r) => r,
        Err(d) => return Err(sc_kernel::fail(ctx, d, "reading DEF")),
    };
    drop(bytes);
    for n in notes {
        ctx.env.emit(n);
    }
    let lib_dbu = libs.dbu_per_micron();
    let file_dbu = model.dbu.as_ref().map_or(lib_dbu, |d| d.value);
    if file_dbu == 0 || !lib_dbu.is_multiple_of(file_dbu) {
        return Err(Diagnostic::new(
            codes::MACRO_VALUE,
            format!(
                "{path} has {file_dbu} database units per micron and the library set {lib_dbu}; the library's must be a whole multiple of the file's"
            ),
        ));
    }
    let scale = i64::from(lib_dbu / file_dbu);
    let block_master = |m: &str| {
        libs.cell(m)
            .is_some_and(|c| libs.master(c).class == MasterClass::Block)
    };
    let mut out = Vec::new();
    let mut skipped = 0;
    for c in &model.components {
        let name = c.name.value.as_str();
        if !is_block(name) && !block_master(&c.master.value) {
            skipped += 1;
            continue;
        }
        let (pt, o) = match c.place {
            Placement::Placed(p, o) | Placement::Fixed(p, o) | Placement::Cover(p, o) => (p, o),
            Placement::Unplaced => {
                return Err(Diagnostic::new(
                    codes::MACRO_DEF_UNPLACED,
                    format!("component `{name}` of {path} is a macro and has no position"),
                ));
            }
        };
        let fit = |v: i32| {
            i32::try_from(i64::from(v) * scale).map_err(|_| {
                Diagnostic::new(
                    codes::MACRO_VALUE,
                    format!(
                        "component `{name}` of {path} at ({}, {}) leaves the coordinate range in the units of the library set",
                        pt.x, pt.y
                    ),
                )
            })
        };
        out.push(MacroAt {
            name: name.to_owned(),
            at: Point {
                x: fit(pt.x)?,
                y: fit(pt.y)?,
            },
            orient: def_orient(o),
        });
    }
    Ok((out, skipped))
}

impl Command<Ctx> for PlaceMacroCmd {
    type Params = PlaceMacroParams;
    type Output = PlaceMacroOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "floorplan.place_macro",
            "Place macros by hand at given positions and orientations",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["file", "def"],
        )
        .with_description(
            "Places block instances (macros) where the user says, with the status `status` (`fixed` or `placed`). The macros come from exactly one source (`FLP0067`): `macros`, a list of `{ instance, at_um, orient }`; `file`, a TOML file of `[[macro]]` tables with the same fields; or `def`, a placed DEF, whose components that are block instances of the design give their location and orientation (the other components are skipped and counted; a block component without a position is `FLP0068`). `at_um` is the lower-left corner of the placed outline, as a DEF component location; `orient` is a DEF orientation. Macros the step does not name stay as they are.\n\n\
            Every check runs before the change, in input order: an unknown instance is `FLP0056`, an instance that is not a block `FLP0057`, an instance given twice `FLP0058`, an orientation the `SYMMETRY` of the master does not allow `FLP0059` (`N`, and what the declared mirrors and the turn by 90 degrees reach from it), a corner off the manufacturing grid of the technology `FLP0060`, a design without rows `FLP0061`, an outline outside the core (the box of the rows) `FLP0062` or the coordinate range `FLP0063`, a corner that is not a whole number of DBU `FLP0065`, a file that is not the TOML form `FLP0066`. Then no two macros of the design may overlap, the given ones where given and the others where they are placed (`FLP0064`). The step chooses nothing: no position, orientation, halo or channel. `floorplan.macro_halos` adds the halos; the placement steps keep fixed macros where they are. A failed check changes nothing.",
        )
        .with_examples(const { &[Example::flow(
            "Place the listed macros, fixed (this netlist has no macro, so the list is empty)",
            r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "macros"
command = "floorplan.place_macro"
params = { status = "fixed", macros = [] }
"#,
        )]})
        .with_see_also(&["floorplan.init", "floorplan.macro_halos", "io.read_placed_def"])
        .with_diagnostics(&["FLP0009", "FLP0010", "FLP0056", "FLP0057", "FLP0058", "FLP0059", "FLP0060", "FLP0061", "FLP0062", "FLP0063", "FLP0064", "FLP0065", "FLP0066", "FLP0067", "FLP0068", "IO0002"])
        .with_undoable(true)
        .with_plain_strings(&["macros[].instance"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: PlaceMacroParams) -> Result<PlaceMacroOut, Diagnostic> {
        let sources = [p.macros.is_some(), p.file.is_some(), p.def.is_some()]
            .into_iter()
            .filter(|s| *s)
            .count();
        if sources != 1 {
            return Err(Diagnostic::new(
                codes::MACRO_SOURCE,
                format!(
                    "floorplan.place_macro takes exactly one of `macros`, `file` and `def`, and has {sources}"
                ),
            ));
        }
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let libs = d.libs.clone().ok_or_else(|| {
            Diagnostic::new(
                sc_kernel::codes::NO_LIBRARY,
                "the design has no library set",
            )
        })?;
        let units = DbuPerMicron::new(libs.dbu_per_micron()).map_err(|_| {
            Diagnostic::new(codes::MACRO_VALUE, "the library has no DBU per micron")
        })?;
        let to_dbu = |list: &[MacroParam]| -> Result<Vec<MacroAt>, Diagnostic> {
            list.iter()
                .map(|m| {
                    Ok(MacroAt {
                        name: m.instance.clone(),
                        at: corner(units, &m.instance, m.at_um)?,
                        orient: m.orient.orient(),
                    })
                })
                .collect()
        };
        let (want, skipped) = if let Some(list) = &p.macros {
            (to_dbu(list)?, 0)
        } else if let Some(file) = &p.file {
            let text = std::fs::read_to_string(file)
                .map_err(|e| Diagnostic::new(IO0002, format!("cannot read `{file}`: {e}")))?;
            let parsed: MacroFile = toml::from_str(&text).map_err(|e| {
                Diagnostic::new(
                    codes::MACRO_FILE,
                    format!("`{file}` is not a macro placement file: {e}"),
                )
            })?;
            (to_dbu(&parsed.macros)?, 0)
        } else {
            let path = p.def.clone().unwrap_or_default();
            let t = &d.insts;
            let blocks: std::collections::HashSet<&str> = (0..t.len())
                .filter(|&i| *t.alive.get(i))
                .filter(|&i| {
                    matches!(*t.master.get(i), MasterRef::LibCell(c)
                        if libs.master(c).class == MasterClass::Block)
                })
                .map(|i| d.name(*t.name.get(i)))
                .collect();
            from_def(ctx, &path, &libs, &|n| blocks.contains(n))?
        };
        let plan = place_macros(&snap, &want)?;
        drop(snap);
        let status = match p.status {
            StatusParam::Fixed => PlaceStatus::Fixed,
            StatusParam::Placed => PlaceStatus::Placed,
        };
        let mut t = ctx.db.begin();
        let applied = (|| {
            for &(id, at, o) in &plan.place {
                t.place(id, at, o, status)?;
            }
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        if plan.place.is_empty() {
            drop(t);
        } else {
            let _ = t.commit("floorplan.place_macro");
        }
        Ok(PlaceMacroOut {
            placed: count(plan.place.len()),
            replaced: count(plan.replaced),
            skipped: count(skipped),
        })
    }
}
