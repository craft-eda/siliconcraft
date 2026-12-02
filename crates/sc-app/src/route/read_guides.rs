//! `io.read_guides`: route guides in the ISPD 2018 format as the stored global route, so that
//! `route.detailed` can follow the route of another tool on the same placement.
//!
//! The format does not state the grid, so the command takes the `GCell` side, as `route.global`
//! does, and a rectangle must cover whole `GCell`s of that grid (`RTE0032`). A rectangle becomes one
//! wire per row or column of its layer. The guide stores a `GCell` on one layer as a via to a
//! neighbouring layer on which the net has that `GCell`, or as a pin on the lowest layer; the other
//! cells that lie on no wire join nothing and are counted (`RTE0030`). Rectangles on the routing
//! layers below `min_layer` are the stack down to a pin, which the pin access of detailed routing
//! makes itself: they are skipped and counted (`RTE0031`).
//!
//! **Parallel work.** The checks and the conversion run per chunk of nets, in file order of the
//! nets, so the first error does not depend on the thread count. Serial: reading the text, which is
//! ordered, and one pass over the nets of the design for their names and for those without a guide,
//! each linear in the nets and small beside the rectangles of a real file.

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::id::NetId;
use sc_db::Design;
use sc_db::library::model::LayerKind;
use sc_format::IO0002;
use sc_grid::layers::routing_layers;
use sc_kernel::{Ctx, try_map};
use sc_route::codes::{
    GRID_TOO_LARGE, GUIDE_BELOW_MIN, GUIDE_CELLS_DROPPED, GUIDE_LAYER_UNKNOWN, GUIDE_NET_MISSING,
    GUIDE_NET_UNKNOWN, GUIDE_OFF_GRID, GUIDE_OUTSIDE_DIE, NO_LAYER_PAIR, TOO_MANY_LAYERS,
};
use sc_route::grid::MAX_LAYERS;
use sc_routefmt::guides::{GDE0003, GuideNet, read};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::place::maps::{die, die_grid};
use sc_route::groute::{GViaRow, GWire, Groute, GrouteGrid, GrouteLayer};

/// Nets per task of the conversion.
const NET_GRAIN: usize = 1 << 10;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(ReadGuidesCmd));
}

/// The parameters of `io.read_guides`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReadGuidesParams {
    /// The guide file.
    pub guides: String,
    /// The side of a `GCell` in microns, the grid of the tool that wrote the file; no default,
    /// because the format does not state it. Tiles run from the lower-left corner of the die, the
    /// last column and row clipped.
    pub tile_um: f64,
    /// The lowest routing layer of the stored route; a rectangle on a routing layer below it is
    /// skipped with the note `RTE0031`.
    pub min_layer: String,
    /// The highest routing layer of the stored route; a rectangle above it is `RTE0027`.
    pub max_layer: String,
}

/// The output of `io.read_guides`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct GuidesRead {
    /// The nets with a guide.
    pub nets: u64,
    /// The rectangles read.
    pub rects: u64,
    /// The columns of the grid.
    pub columns: u64,
    /// The rows of the grid.
    pub rows: u64,
    /// The nets with two or more connections and no guide.
    pub missing: u64,
    /// The cells that join nothing.
    pub dropped: u64,
    /// The rectangles below `min_layer`.
    pub below: u64,
}

/// One rectangle in `GCell`s: layer, first and last column, first and last row.
pub(crate) type CellRect = (u8, u16, u16, u16, u16);

/// The wires, vias, pin cells and the count of cells that join nothing of one net.
pub(crate) type NetFromRects = (Vec<GWire>, Vec<GViaRow>, Vec<(u16, u16)>, u64);

/// The route of one net from its rectangles: wires, vias, pin cells and the cells that join
/// nothing. `horizontal` is the direction per layer.
pub(crate) fn route_of(horizontal: &[bool], rects: &[CellRect]) -> NetFromRects {
    // Runs (layer, line, lo, hi) along the layer's direction, merged.
    let mut runs: Vec<GWire> = Vec::new();
    for &(l, x0, x1, y0, y1) in rects {
        if horizontal[usize::from(l)] {
            runs.extend((y0..=y1).map(|y| (l, y, x0, x1)));
        } else {
            runs.extend((x0..=x1).map(|x| (l, x, y0, y1)));
        }
    }
    runs.sort_unstable();
    let mut merged: Vec<GWire> = Vec::with_capacity(runs.len());
    for r in runs {
        if let Some(m) = merged.last_mut()
            && (m.0, m.1) == (r.0, r.1)
            && u32::from(r.2) <= u32::from(m.3) + 1
        {
            m.3 = m.3.max(r.3);
            continue;
        }
        merged.push(r);
    }
    let holds = |l: u8, x: u16, y: u16| {
        let (line, at) = if horizontal[usize::from(l)] {
            (y, x)
        } else {
            (x, y)
        };
        let k = merged.partition_point(|r| (r.0, r.1, r.3) < (l, line, at));
        merged
            .get(k)
            .is_some_and(|r| (r.0, r.1) == (l, line) && r.2 <= at)
    };
    let (mut wires, mut vias, mut pins, mut dropped) = (Vec::new(), Vec::new(), Vec::new(), 0);
    let top = horizontal.len() - 1;
    for &(l, line, lo, hi) in &merged {
        if lo < hi {
            wires.push((l, line, lo, hi));
            continue;
        }
        let (x, y) = if horizontal[usize::from(l)] {
            (lo, line)
        } else {
            (line, lo)
        };
        if usize::from(l) < top && holds(l + 1, x, y) {
            vias.push((l, x, y));
        } else if l > 0 && holds(l - 1, x, y) {
            vias.push((l - 1, x, y));
        } else if l == 0 {
            pins.push((x, y));
        } else {
            dropped += 1;
        }
    }
    vias.sort_unstable();
    vias.dedup();
    pins.sort_unstable();
    (wires, vias, pins, dropped)
}

/// The limits of the stored route and of `route.global`.
///
/// # Errors
/// `RTE0001` above 65535 columns or rows, `RTE0003` above the layers of the router.
fn grid_limits(columns: usize, rows: usize, layers: usize) -> Result<(), Diagnostic> {
    let limit = usize::from(u16::MAX);
    if columns > limit || rows > limit {
        return Err(Diagnostic::new(
            GRID_TOO_LARGE,
            format!("{columns} columns and {rows} rows; at most {limit} of each"),
        ));
    }
    if layers > MAX_LAYERS {
        return Err(Diagnostic::new(
            TOO_MANY_LAYERS,
            format!("{layers} routing layers; at most {MAX_LAYERS}"),
        ));
    }
    Ok(())
}

/// The nets with two or more connections and without a guide: their count and the first names.
fn missing_nets(d: &Design, with_guide: &[bool]) -> (u64, Vec<String>) {
    let net_pins = d.net_pins();
    let mut ports: BTreeMap<u32, u32> = BTreeMap::new();
    for p in 0..d.ports.len() {
        if *d.ports.alive.get(p)
            && let Some(n) = d.ports.net_of(sc_core::id::PortId::new(p))
        {
            *ports.entry(n.raw()).or_default() += 1;
        }
    }
    let (mut count, mut first) = (0, Vec::new());
    for row in 0..d.nets.len() {
        if !*d.nets.alive.get(row) || with_guide[row as usize] {
            continue;
        }
        let k = net_pins.row(row as usize).len() + ports.get(&row).map_or(0, |&c| c as usize);
        if k >= 2 {
            count += 1;
            if first.len() < 5
                && let Ok(n) = sc_io::def::write::net_name(d, NetId::new(row))
            {
                first.push(n);
            }
        }
    }
    (count, first)
}

struct ReadGuidesCmd;

impl Command<Ctx> for ReadGuidesCmd {
    type Params = ReadGuidesParams;
    type Output = GuidesRead;

    /// Keeps the power intent: it stores route guides of existing nets; no cell or net changes.
    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.read_guides",
            "Read route guides in the ISPD 2018 format as the stored global route",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &["guides"],
        )
        .with_plain_strings(&["min_layer", "max_layer"])
        .with_keeps_power_intent()
        .with_description(
            "Reads a guide file in the format of the ISPD 2018 detailed routing contest, per net its name as the DEF names it, `(`, one line `x1 y1 x2 y2 layer` per rectangle in database units, and `)`, and stores it as the global route, in place of `route.global`, so `route.detailed` can follow the route of another tool on the same placement. The format does not state its grid: `tile_um` gives the side of a GCell, as for `route.global`, and every rectangle must cover whole GCells. A rectangle becomes one wire per row or column of its layer. A single GCell on a layer becomes a via to a neighbouring layer on which the net has the GCell, or a pin on the lowest layer; a single GCell with neither joins nothing and is counted in the note `RTE0030`. A rectangle on a routing layer below `min_layer` is the stack down to a pin, which pin access makes itself, and is counted in the note `RTE0031`.\n\n\
            A line of another form is `GDE0001`, a rectangle with bad corners `GDE0002`, a net named twice `GDE0003`, a net the design does not have `RTE0026`, any other layer outside `min_layer` to `max_layer` `RTE0027`, a rectangle outside the die `RTE0028`, a rectangle that does not cover whole GCells `RTE0032`. Nets with two or more connections and no guide are the warning `RTE0029`.",
        )
        .with_examples(const { &[
            Example::flow(
                "Guides written by one run, read back on the same placement",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

[[step]]
path = "route"
command = "route.global"
params = { tile_um = 6.9, min_layer = "met1", max_layer = "met5" }

[[step]]
path = "guides"
command = "io.write_guides"
params = { out = "out/help/read_guides.guide" }

[[step]]
path = "read"
command = "io.read_guides"
params = { guides = "out/help/read_guides.guide", tile_um = 6.9, min_layer = "met1", max_layer = "met5" }
"#,
            ),
        ]})
        .with_see_also(&["io.write_guides", "route.global", "route.detailed"])
        .with_diagnostics(&[
            "IO0001", "IO0002", "GDE0001", "GDE0002", "GDE0003", "GRD0001", "GRD0002", "GRD0003",
            "GRD0011", "GRD0012", "GRD0013", "GRD0014", "GRD0015", "GRD0016", "GRD0017", "RTE0001",
            "RTE0002", "RTE0003",
            "RTE0026", "RTE0027", "RTE0028", "RTE0029", "RTE0030", "RTE0031", "RTE0032",
            "DEF0206",
        ])
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed],
            &[Fact::GlobalRouted],
            &[],
        )
    }

    #[allow(clippy::too_many_lines, reason = "the checks, in file order")]
    fn run(&self, ctx: &mut Ctx, p: ReadGuidesParams) -> Result<GuidesRead, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let area = die(d)?;
        let Some(libs) = d.libs.clone() else {
            return Err(Diagnostic::new(
                sc_grid::codes::NOT_A_ROUTING_LAYER,
                format!(
                    "no library is loaded, so `{}` is not a routing layer",
                    p.min_layer
                ),
            ));
        };
        let (layers, notes) = routing_layers(d, &libs, area, &p.min_layer, &p.max_layer)?;
        for n in notes {
            ctx.env.emit(n);
        }
        let horizontal: Vec<bool> = layers.iter().map(|l| l.tracks.horizontal).collect();
        if !horizontal.contains(&true) || !horizontal.contains(&false) {
            return Err(Diagnostic::new(
                NO_LAYER_PAIR,
                format!(
                    "the layers from `{}` to `{}` lack a horizontal or a vertical layer",
                    p.min_layer, p.max_layer
                ),
            ));
        }
        let all = libs.layers();
        let first = layers[0].id.index();
        let below = (0..first)
            .filter(|&i| all[i].kind == LayerKind::Routing)
            .count();
        let text = std::fs::read_to_string(&p.guides)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot read {}: {e}", p.guides)))?;
        let nets: Vec<GuideNet<'_>> = match read(&text, &p.guides) {
            Ok((n, d)) => {
                for x in d {
                    ctx.env.emit(x);
                }
                n
            }
            Err(mut errs) => {
                let last = errs.pop();
                for x in errs {
                    ctx.env.emit(x);
                }
                return Err(last.unwrap_or_else(|| {
                    Diagnostic::new(IO0002, format!("cannot read {}", p.guides))
                }));
            }
        };
        ctx.env
            .job
            .charge(nets.iter().map(|n| n.rects.len() as u64).sum())?;
        // Names first: every net of the file must be one of the design, once.
        let mut row_of: BTreeMap<String, u32> = BTreeMap::new();
        for row in 0..d.nets.len() {
            if *d.nets.alive.get(row) {
                row_of.insert(sc_io::def::write::net_name(d, NetId::new(row))?, row);
            }
        }
        let mut order: Vec<(u32, usize)> = Vec::with_capacity(nets.len());
        for (k, n) in nets.iter().enumerate() {
            let Some(&row) = row_of.get(n.name) else {
                return Err(Diagnostic::new(
                    GUIDE_NET_UNKNOWN,
                    format!("the guide file has net `{}`, the design does not", n.name),
                )
                .at(n.span.loc(&p.guides)));
            };
            order.push((row, k));
        }
        order.sort_unstable();
        for w in order.windows(2) {
            if w[0].0 == w[1].0 {
                let n = &nets[w[1].1];
                return Err(
                    Diagnostic::new(GDE0003, format!("net `{}` has two guides", n.name))
                        .at(n.span.loc(&p.guides)),
                );
            }
        }
        // The grid.
        let tiles = die_grid(d, p.tile_um, libs.dbu_per_micron())?;
        let [ax, ay] = tiles.axis();
        let (xs, ys) = (ax.edges().to_vec(), ay.edges().to_vec());
        grid_limits(xs.len() - 1, ys.len() - 1, layers.len())?;
        let on_grid = |v: &[i64], c: i32| v.binary_search(&i64::from(c)).is_ok();
        let names: Vec<&str> = layers.iter().map(|l| l.name.as_str()).collect();
        let lower: Vec<&str> = all[..first]
            .iter()
            .filter(|l| l.kind == LayerKind::Routing)
            .map(|l| l.name.as_str())
            .collect();
        // Per chunk of nets their routes, in file order; rows and columns are charged first,
        // because a wide rectangle makes one wire per line.
        let cell = |v: &[i64], c: i32| {
            u16::try_from(v.binary_search(&i64::from(c)).unwrap_or(0)).unwrap_or(u16::MAX)
        };
        let chunks: Vec<&[(u32, usize)]> = order.chunks(NET_GRAIN).collect();
        let job = &ctx.env.job;
        let routes = try_map(&chunks, |_, chunk| {
            let mut out = Vec::with_capacity(chunk.len());
            let mut cells: Vec<CellRect> = Vec::new();
            for &(row, k) in *chunk {
                let n = &nets[k];
                cells.clear();
                let mut below = 0_u64;
                for r in &n.rects {
                    let at = || {
                        format!(
                            "net `{}`: the rectangle from ({}, {}) to ({}, {}) on `{}`",
                            n.name, r.lo.0, r.lo.1, r.hi.0, r.hi.1, r.layer
                        )
                    };
                    if r.lo.0 < area.lo.x
                        || r.lo.1 < area.lo.y
                        || r.hi.0 > area.hi.x
                        || r.hi.1 > area.hi.y
                    {
                        return Err(Diagnostic::new(
                            GUIDE_OUTSIDE_DIE,
                            format!("{} leaves the die", at()),
                        )
                        .at(r.span.loc(&p.guides)));
                    }
                    if !(on_grid(&xs, r.lo.0)
                        && on_grid(&xs, r.hi.0)
                        && on_grid(&ys, r.lo.1)
                        && on_grid(&ys, r.hi.1))
                    {
                        return Err(Diagnostic::new(
                            GUIDE_OFF_GRID,
                            format!("{} does not cover whole GCells of {} um", at(), p.tile_um),
                        )
                        .at(r.span.loc(&p.guides)));
                    }
                    if lower.contains(&r.layer) {
                        below += 1;
                        continue;
                    }
                    let Some(l) = names.iter().position(|x| *x == r.layer) else {
                        return Err(Diagnostic::new(
                            GUIDE_LAYER_UNKNOWN,
                            format!(
                                "net `{}` has a rectangle on `{}`, outside the layers from `{}` to `{}`",
                                n.name, r.layer, names[0], names[names.len() - 1]
                            ),
                        )
                        .at(r.span.loc(&p.guides)));
                    };
                    let (x0, x1) = (cell(&xs, r.lo.0), cell(&xs, r.hi.0) - 1);
                    let (y0, y1) = (cell(&ys, r.lo.1), cell(&ys, r.hi.1) - 1);
                    job.charge(u64::from(if horizontal[l] { y1 - y0 } else { x1 - x0 }))?;
                    cells.push((u8::try_from(l).unwrap_or(u8::MAX), x0, x1, y0, y1));
                }
                out.push((row, below, route_of(&horizontal, &cells)));
            }
            Ok(out)
        })?;
        let (mut count_rects, mut dropped, mut below_min) = (0, 0, 0);
        let mut g = Groute::new(GrouteGrid {
            xs: xs.clone(),
            ys: ys.clone(),
            layers: layers
                .iter()
                .zip(&horizontal)
                .map(|(l, &h)| GrouteLayer {
                    name: l.name.clone(),
                    horizontal: h,
                })
                .collect(),
            pin_layer: -i32::try_from(below).unwrap_or(i32::MAX),
            capacity: None,
        });
        let mut with_guide = vec![false; d.nets.len() as usize];
        for (row, below, (wires, vias, pins, gone)) in routes.into_iter().flatten() {
            with_guide[row as usize] = true;
            dropped += gone;
            below_min += below;
            g.push(row, &wires, &vias, &pins);
        }
        for n in &nets {
            count_rects += n.rects.len() as u64;
        }
        debug_assert_eq!(g.validate(), Ok(()));
        let (missing, first) = missing_nets(d, &with_guide);
        if missing > 0 {
            ctx.env.emit(Diagnostic::new(
                GUIDE_NET_MISSING,
                format!(
                    "{missing} nets with two or more connections have no guide; first: {}",
                    first.join(", ")
                ),
            ));
        }
        if dropped > 0 {
            ctx.env.emit(Diagnostic::new(
                GUIDE_CELLS_DROPPED,
                format!("{dropped} single GCells of the guide file join nothing and are left out"),
            ));
        }
        if below_min > 0 {
            ctx.env.emit(Diagnostic::new(
                GUIDE_BELOW_MIN,
                format!(
                    "{below_min} rectangles of the guide file lie below `{}` and are skipped",
                    p.min_layer
                ),
            ));
        }
        let (columns, rows) = (xs.len() as u64 - 1, ys.len() as u64 - 1);
        let net_count = order.len() as u64;
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(Arc::new(g)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("io.read_guides");
        Ok(GuidesRead {
            nets: net_count,
            rects: count_rects,
            columns,
            rows,
            missing,
            dropped,
            below: below_min,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::{grid_limits, route_of};

    #[test]
    fn the_limits_of_the_grid_are_named() {
        assert!(grid_limits(65535, 65535, 32).is_ok());
        let e = grid_limits(65536, 2, 5).unwrap_err();
        assert_eq!(e.code().as_str(), "RTE0001");
        assert!(e.message.contains("65536 columns"), "{}", e.message);
        let e = grid_limits(2, 65536, 5).unwrap_err();
        assert_eq!(e.code().as_str(), "RTE0001");
        assert!(e.message.contains("65536 rows"), "{}", e.message);
        let e = grid_limits(2, 2, 33).unwrap_err();
        assert_eq!(e.code().as_str(), "RTE0003");
        assert!(e.message.contains("33 routing layers"), "{}", e.message);
    }

    #[test]
    fn rectangles_become_wires_vias_and_pins_by_hand() {
        // met1 horizontal, met2 vertical, met3 horizontal. A wire on met1 in row 0 from column 0
        // to 2, a single cell on met2 over its column 2 (a via), a wire on met2 in column 5 from
        // row 1 to 2, a single cell on met1 under it (a via from below), a lone cell on met1 (a
        // pin) and a lone cell on met3 (nothing).
        let h = [true, false, true];
        let (wires, vias, pins, dropped) = route_of(
            &h,
            &[
                (0, 0, 2, 0, 0),
                (1, 2, 2, 0, 0),
                (1, 5, 5, 1, 2),
                (0, 5, 5, 2, 2),
                (0, 9, 9, 9, 9),
                (2, 7, 7, 7, 7),
            ],
        );
        assert_eq!(wires, [(0, 0, 0, 2), (1, 5, 1, 2)]);
        assert_eq!(vias, [(0, 2, 0), (0, 5, 2)]);
        assert_eq!(pins, [(9, 9)]);
        assert_eq!(dropped, 1);
    }

    #[test]
    fn touching_rectangles_merge_and_wide_ones_give_a_wire_per_line() {
        let h = [true, false];
        // Two pieces of row 1 that touch, then a rectangle over rows 3 and 4.
        let (wires, vias, pins, dropped) =
            route_of(&h, &[(0, 0, 1, 1, 1), (0, 2, 4, 1, 1), (0, 0, 2, 3, 4)]);
        assert_eq!(wires, [(0, 1, 0, 4), (0, 3, 0, 2), (0, 4, 0, 2)]);
        assert!(vias.is_empty() && pins.is_empty());
        assert_eq!(dropped, 0);
    }
}
