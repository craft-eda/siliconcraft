//! `finish.fillers`: filler and decap cells in every free site of the rows.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Dbu, Point};
use sc_db::library::MasterClass;
use sc_db::{MasterRef, PlaceStatus};
use sc_kernel::Ctx;
use sc_place::codes::{FILL_GAP_LEFT, FILL_MASTER, FILL_NAME_TAKEN, NO_TOP};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::place::rowfill::{FillMaster, Layout, coverage, fill_gaps, merged, sites};
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(FillersCmd));
}

/// The parameters of `finish.fillers`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FillersParams {
    /// The filler masters, cells of class `CORE SPACER` of the row site. There is no default.
    pub filler_masters: Vec<String>,
    /// The decap masters, cells of class `CORE SPACER` of the row site that the library
    /// uses as decoupling capacitors; LEF has no class for them, so the caller names them.
    /// Not given: no decap cells.
    #[serde(default)]
    pub decap_masters: Option<Vec<String>>,
}

/// The output of `finish.fillers`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct FillersOut {
    /// The filler cells added.
    pub fillers: u32,
    /// The decap cells added.
    pub decaps: u32,
    /// The row sites that the new cells cover.
    pub sites_filled: u64,
    /// The row sites left empty: gaps narrower than the smallest master.
    pub sites_left: u64,
    /// The gaps left empty.
    pub gaps_left: u32,
}

struct FillersCmd;

fn bad(msg: String) -> Diagnostic {
    Diagnostic::new(FILL_MASTER, msg)
}

struct RowPlan {
    insts: Vec<(String, usize, Dbu)>,
    left: Vec<(Dbu, Dbu)>,
    sites: u64,
}

impl Command<Ctx> for FillersCmd {
    type Params = FillersParams;
    type Output = FillersOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "finish.fillers",
            "Fill the free row sites with filler and decap cells",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_description(
            "Adds fixed filler and decap cells with no nets to every free site of every row, so that each row site holds exactly one cell. Run it after the last placement step; a cell that overlaps another is not repaired here, `place.check` with `require_filled` reports it.\n\n\
            A free span of a row is filled from its left end with the decap masters first, the widest first, and then the filler masters, the widest first, each as often as it fits: the common practice of filling with the largest cells first, so that a row has few cells and the decoupling capacitance goes where space allows. The cells take the orientation of their row and are named `FILL_<row>_<k>` and `DECAP_<row>_<k>`, `k` counted from 0 or after the highest existing one of the row. A free span narrower than the smallest master stays empty and is counted in the warning `PLC1003`; a master of one site avoids it.\n\n\
            A master that is not of class `CORE SPACER`, not of the site of every row, not allowed in the orientation of a row, or whose width is not a whole number of sites is `PLC1001`; a name that is taken is `PLC1002`. Nothing is placed under a hard placement blockage; a halo made of soft or partial blockages is filled. A span is rounded inward to the site grid of its row, so a macro whose width is not a whole number of sites leaves no filler off the grid. A second run fills the gaps a change left: the numbers `<k>` of a row go on after the highest one of that row.",
        )
        .with_examples(const { &[Example::flow(
            "Fill the free sites of a legalised sky130 placement",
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
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "legalize"
command = "place.legalize"
params = { scope = "all" }

[[step]]
path = "fill"
command = "finish.fillers"
params = { filler_masters = ["sky130_fd_sc_hd__fill_1", "sky130_fd_sc_hd__fill_2", "sky130_fd_sc_hd__fill_4", "sky130_fd_sc_hd__fill_8"], decap_masters = ["sky130_fd_sc_hd__decap_4"] }
"#,
        )]})
        .with_see_also(&["place.check", "place.detailed", "floorplan.tapcells"])
        .with_diagnostics(&["PLC1001", "PLC1002", "PLC1003", "PLC0001"])
        .with_phases(&["plan", "commit"])
        .with_undoable(true)
        .with_plain_strings(&["filler_masters", "decap_masters"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::GlobalRouted],
        )
    }

    #[allow(clippy::too_many_lines, reason = "planning, checks and the commit")]
    fn run(&self, ctx: &mut Ctx, p: FillersParams) -> Result<FillersOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let phase = ctx.env.live.phase("plan");
        let lay = Layout::read(&snap)?;
        let libs = lay.libs();
        let top = snap
            .design
            .top
            .ok_or_else(|| Diagnostic::new(NO_TOP, "the design has no top module"))?;
        if p.filler_masters.is_empty() {
            return Err(bad("`filler_masters` is empty".into()));
        }
        // Decaps first, then fillers, each the widest first (ties by name).
        let mut masters: Vec<(FillMaster, String)> = Vec::new();
        let named = p
            .decap_masters
            .iter()
            .flatten()
            .map(|n| (n, true))
            .chain(p.filler_masters.iter().map(|n| (n, false)));
        for (name, decap) in named {
            let c = libs
                .cell(name)
                .ok_or_else(|| bad(format!("`{name}` is not a cell of the library set")))?;
            let m = libs.master(c);
            if m.class != MasterClass::CoreSpacer {
                return Err(bad(format!(
                    "`{name}` is not a filler cell (class CORE SPACER)"
                )));
            }
            if m.size.x <= 0 {
                return Err(bad(format!("`{name}` has no width")));
            }
            for r in &lay.rows {
                let ok = m.site.is_some_and(|s| {
                    libs.sites()
                        .get(s.index())
                        .is_some_and(|x| x.name == r.site)
                });
                if !ok {
                    return Err(bad(format!(
                        "`{name}` is not a cell of site `{}` of row `{}`",
                        r.site, r.name
                    )));
                }
                if m.size.x % r.sw != 0 {
                    return Err(bad(format!(
                        "the width of `{name}` is not a whole number of sites of row `{}`",
                        r.name
                    )));
                }
                if !sc_floorplan::tap::allows(m.symmetry, r.orient) {
                    return Err(bad(format!(
                        "`{name}` does not allow the orientation {:?} of row `{}`",
                        r.orient, r.name
                    )));
                }
            }
            masters.push((
                FillMaster {
                    cell: c,
                    width: m.size.x,
                    decap,
                },
                name.clone(),
            ));
        }
        masters.sort_by(|a, b| {
            (!a.0.decap, std::cmp::Reverse(a.0.width), &a.1).cmp(&(
                !b.0.decap,
                std::cmp::Reverse(b.0.width),
                &b.1,
            ))
        });
        let widths: Vec<Dbu> = masters.iter().map(|(m, _)| m.width).collect();

        let mut spans = lay.row_spans();
        let hard = lay.row_hard();
        let rows = &lay.rows;
        for (s, h) in spans.iter_mut().zip(hard) {
            s.extend(h);
        }
        let plans: Vec<RowPlan> = sc_kernel::map_range(rows.len(), |k| {
            let r = &rows[k];
            let (gaps, _) = coverage(
                r.rect.lo.x,
                r.rect.hi.x,
                r.sw,
                &merged(spans[k].clone()),
                &[],
            );
            let (cells, left) = fill_gaps(&gaps, &widths);
            let (mut nf, mut nd) = (
                lay.next_index(&r.name, false),
                lay.next_index(&r.name, true),
            );
            let mut filled = 0u64;
            let insts = cells
                .into_iter()
                .map(|(x, m)| {
                    filled += sites(i64::from(widths[m]), r.sw);
                    let name = if masters[m].0.decap {
                        nd += 1;
                        format!("DECAP_{}_{}", r.name, nd - 1)
                    } else {
                        nf += 1;
                        format!("FILL_{}_{}", r.name, nf - 1)
                    };
                    (name, m, x)
                })
                .collect();
            RowPlan {
                insts,
                left,
                sites: filled,
            }
        });
        drop(phase);

        // Two rows of one name would give the same instance names.
        let mut named: Vec<&str> = rows
            .iter()
            .zip(&plans)
            .filter(|(_, pl)| !pl.insts.is_empty())
            .map(|(r, _)| r.name.as_str())
            .collect();
        named.sort_unstable();
        if let Some(dup) = named
            .iter()
            .zip(named.iter().skip(1))
            .find_map(|(a, b)| (a == b).then_some(*a))
        {
            return Err(Diagnostic::new(
                FILL_NAME_TAKEN,
                format!("two rows are named `{dup}`, so their instances would get the same names"),
            ));
        }
        let mut out = FillersOut {
            fillers: 0,
            decaps: 0,
            sites_filled: 0,
            sites_left: 0,
            gaps_left: 0,
        };
        let mut first = Vec::new();
        for (r, pl) in rows.iter().zip(&plans) {
            out.sites_filled += pl.sites;
            for (_, m, _) in &pl.insts {
                if masters[*m].0.decap {
                    out.decaps += 1;
                } else {
                    out.fillers += 1;
                }
            }
            for &(a, b) in &pl.left {
                out.gaps_left += 1;
                out.sites_left += sites(i64::from(b) - i64::from(a), r.sw);
                if first.len() < 10 {
                    first.push(format!("row {} x {a}..{b}", r.name));
                }
            }
        }

        let phase = ctx.env.live.phase("commit");
        let mut t = ctx.db.begin();
        let applied = (|| {
            for (r, pl) in rows.iter().zip(&plans) {
                for (name, m, x) in &pl.insts {
                    let id = t.add_inst(name, top, MasterRef::LibCell(masters[*m].0.cell))?;
                    t.place(
                        id,
                        Point {
                            x: *x,
                            y: r.rect.lo.y,
                        },
                        r.orient,
                        PlaceStatus::Fixed,
                    )?;
                }
            }
            Ok::<(), sc_db::DbError>(())
        })();
        if let Err(e) = applied {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        if out.fillers + out.decaps > 0 {
            let _ = t.commit("finish.fillers");
        }
        drop(phase);
        if out.gaps_left > 0 {
            ctx.env.emit(Diagnostic::new(
                FILL_GAP_LEFT,
                format!(
                    "{} sites in {} gaps are narrower than the smallest master and stay empty; first: {}",
                    out.sites_left,
                    out.gaps_left,
                    first.join("; ")
                ),
            ));
        }
        ctx.env
            .events
            .metric(None, "finish.fillers.fillers", f64::from(out.fillers));
        ctx.env
            .events
            .metric(None, "finish.fillers.decaps", f64::from(out.decaps));
        Ok(out)
    }
}
