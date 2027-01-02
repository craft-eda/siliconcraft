//! `io.write_guides`: the stored global route as route guides in the ISPD 2018 format.
//!
//! The format (S. Mantik, G. Posser, W.-K. Chow, Y. Ding, W.-H. Liu, "ISPD 2018 Initial
//! Detailed Routing Contest and Benchmarks", ISPD 2018, doi 10.1145/3177540.3177562): per net
//! its name, a line `(`, one line `x1 y1 x2 y2 layer` per rectangle (lower-left and
//! upper-right corner in DBU, the layer by name), and a line `)`.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_core::geom::turn_rect;
use craft_core::id::{IoPinId, NetId};
use craft_db::{Design, PlaceStatus};
use craft_format::IO0002;
use craft_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use sc_route::groute::{GROUTE, Groute};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(WriteGuidesCmd));
}

/// The parameters of `io.write_guides`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WriteGuidesParams {
    /// The guide file to write.
    pub out: String,
}

/// The output of `io.write_guides`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct GuidesWritten {
    /// The nets written.
    pub nets: u64,
    /// The rectangles written.
    pub rects: u64,
}

/// One guide rectangle: layer index, lower-left and upper-right corner in DBU.
type Rect = (usize, i64, i64, i64, i64);

/// The I/O pin of a port in the grid of the route: the index of its layer, column, row.
type PortCell = (usize, u16, u16);

/// The placed I/O pins of `d` per net row, in I/O pin order: the layer of the pin as an index into
/// the layers of `g` and the grid cell of its centre, where the router takes the port. A pin on a
/// layer the route does not use has no entry. One pass over the I/O pins, serial: they are few
/// beside the nets.
fn port_cells(d: &Design, g: &Groute) -> BTreeMap<u32, Vec<PortCell>> {
    let mut out: BTreeMap<u32, Vec<PortCell>> = BTreeMap::new();
    let Some(libs) = d.libs.as_ref() else {
        return out;
    };
    // Per library layer its index in the route.
    let index: Vec<Option<usize>> = libs
        .layers()
        .iter()
        .map(|x| g.grid.layers.iter().position(|l| l.name == x.name))
        .collect();
    let at = |edges: &[i64], c: i64| {
        let i = edges.partition_point(|&e| e <= c).saturating_sub(1);
        u16::try_from(i.min(edges.len().saturating_sub(2))).unwrap_or(u16::MAX)
    };
    let io = &d.io_pins;
    for r in 0..io.len() {
        if !*io.alive.get(r) || *io.status.get(r) == PlaceStatus::Unplaced {
            continue;
        }
        let layer = io.layer_of(IoPinId::new(r));
        let Some(l) = layer.and_then(|l| index.get(l.index()).copied().flatten()) else {
            continue;
        };
        let Some(net) = d.ports.net_of(*io.port.get(r)) else {
            continue;
        };
        let Some(s) = turn_rect(*io.shape.get(r), *io.orient.get(r), *io.at.get(r)) else {
            continue;
        };
        let mid = |lo: i32, hi: i32| (i64::from(lo) + i64::from(hi)).div_euclid(2);
        out.entry(net.raw()).or_default().push((
            l,
            at(&g.grid.xs, mid(s.lo.x, s.hi.x)),
            at(&g.grid.ys, mid(s.lo.y, s.hi.y)),
        ));
    }
    out
}

/// The guides of one net of `g`: each wire as the grid cells it runs through on its layer, each via
/// as its grid cell on both layers, each pin grid cell on the lowest routing layer, and the grid
/// cell of each I/O pin of `ports` on every layer from the lowest to the layer of the pin, because
/// the route ends on the lowest layer there; sorted by layer and corner, without repeats. An I/O
/// pin in a grid cell that is no pin of the route is left out: the route does not go there.
fn rects(
    g: &Groute,
    wires: &[(u8, u16, u16, u16)],
    vias: &[(u8, u16, u16)],
    pins: &[(u16, u16)],
    ports: &[PortCell],
    out: &mut Vec<Rect>,
) {
    out.clear();
    let (xs, ys) = (&g.grid.xs, &g.grid.ys);
    let cell = |l: usize, x: u16, y: u16| {
        let (x, y) = (usize::from(x), usize::from(y));
        (l, xs[x], ys[y], xs[x + 1], ys[y + 1])
    };
    for &(l, line, lo, hi) in wires {
        let (l, line, lo, hi) = (
            usize::from(l),
            usize::from(line),
            usize::from(lo),
            usize::from(hi),
        );
        if g.grid.layers[l].horizontal {
            out.push((l, xs[lo], ys[line], xs[hi + 1], ys[line + 1]));
        } else {
            out.push((l, xs[line], ys[lo], xs[line + 1], ys[hi + 1]));
        }
    }
    for &(l, x, y) in vias {
        let l = usize::from(l);
        out.push(cell(l, x, y));
        out.push(cell(l + 1, x, y));
    }
    for &(x, y) in pins {
        out.push(cell(0, x, y));
    }
    for &(top, x, y) in ports.iter().filter(|p| pins.contains(&(p.1, p.2))) {
        out.extend((1..=top).map(|l| cell(l, x, y)));
    }
    out.sort_unstable();
    out.dedup();
}

/// The guide file of `g`, with the I/O pins `ports` per net and `name` giving each net's name; the
/// nets and rectangles written.
fn guide_text(
    g: &Groute,
    ports: &BTreeMap<u32, Vec<PortCell>>,
    name: impl Fn(u32) -> Result<String, Diagnostic>,
) -> Result<(String, u64, u64), Diagnostic> {
    let mut t = String::new();
    let mut r = Vec::new();
    let (mut nets, mut count) = (0_u64, 0_u64);
    for net in g.routes() {
        let io = ports.get(&net.net).map_or(&[][..], Vec::as_slice);
        rects(g, net.wires, net.vias, net.pins, io, &mut r);
        let _ = writeln!(t, "{}\n(", name(net.net)?);
        for &(l, x1, y1, x2, y2) in &r {
            let _ = writeln!(t, "{x1} {y1} {x2} {y2} {}", g.grid.layers[l].name);
        }
        t.push_str(")\n");
        nets += 1;
        count += r.len() as u64;
    }
    Ok((t, nets, count))
}

struct WriteGuidesCmd;

impl Command<Ctx> for WriteGuidesCmd {
    type Params = WriteGuidesParams;
    type Output = GuidesWritten;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "io.write_guides",
            "Write the global route as route guides in the ISPD 2018 format",
            CommandKind::Query,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_outputs(&["out"])
        .with_description(
            "Writes the global route that `route.global` stored as route guides in the format of the ISPD 2018 detailed routing contest, which detailed routers read: per routed net its name as the DEF writer writes it, then `(`, one line `x1 y1 x2 y2 layer` per rectangle in database units, and `)`. A net's guides are the GCells each of its wires runs through on the wire's layer, the GCell of each via on both of its layers, the GCell of each pin on the lowest routing layer and the GCell of each I/O pin of a port on every layer up to its own, sorted by layer and corner. Nets with fewer than two pins are not written. It changes no design state.",
        )
        .with_examples(const { &[
            Example::script(
                "Route guides of a placed DEF after global routing",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def crates/sc-io/testdata/def/sky130_flat.def -label place
route.global -tile_um 6.9 -min_layer met1 -max_layer met5 -label route
io.write_guides -out out/design.guide -label guides
",
            ),
        ]})
        .with_see_also(&["route.global", "io.write_def"])
        .with_diagnostics(&["IO0002", "DEF0206"])
        .with_facts(&[Fact::GlobalRouted], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: WriteGuidesParams) -> Result<GuidesWritten, Diagnostic> {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let Some(g) = d.ext::<Groute>(&GROUTE) else {
            return Err(Diagnostic::new(
                IO0002,
                format!("cannot write {}: the design holds no global route", p.out),
            ));
        };
        let ports = port_cells(d, g);
        let (text, nets, rects) =
            guide_text(g, &ports, |n| sc_io::def::write::net_name(d, NetId::new(n)))?;
        std::fs::write(&p.out, text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {}: {e}", p.out)))?;
        let ev = &mut ctx.env.events;
        #[allow(clippy::cast_precision_loss, reason = "counts")]
        {
            ev.metric(None, "io.write_guides.nets", nets as f64);
            ev.metric(None, "io.write_guides.rects", rects as f64);
        }
        Ok(GuidesWritten { nets, rects })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use super::*;
    use sc_route::groute::{GrouteGrid, GrouteLayer};

    #[test]
    fn the_guides_of_a_hand_route() {
        // Three columns of 100 DBU from x = 10, two rows from y = 0; met1 horizontal, met2
        // vertical. Net 4: met1 on row 0 from column 0 to 1, a via to met2 in grid cell (1, 0),
        // met2 in column 1 from row 0 to 1; pins in (0, 0) and (1, 1). Net 7: both pins in
        // grid cell (2, 1), no wire.
        let mut g = Groute::new(GrouteGrid {
            xs: vec![10, 110, 210, 310],
            ys: vec![0, 100, 200],
            layers: vec![
                GrouteLayer {
                    name: "met1".into(),
                    horizontal: true,
                },
                GrouteLayer {
                    name: "met2".into(),
                    horizontal: false,
                },
            ],
            pin_layer: -1,
            capacity: None,
        });
        g.push(
            4,
            &[(0, 0, 0, 1), (1, 1, 0, 1)],
            &[(0, 1, 0), (0, 1, 1)],
            &[(0, 0), (1, 1)],
        );
        g.push(7, &[], &[], &[(2, 1)]);
        let (text, nets, rects) =
            guide_text(&g, &BTreeMap::new(), |n| Ok(format!("n{n}"))).unwrap();
        assert_eq!(
            text,
            "n4\n(\n\
             10 0 110 100 met1\n\
             10 0 210 100 met1\n\
             110 0 210 100 met1\n\
             110 100 210 200 met1\n\
             110 0 210 100 met2\n\
             110 0 210 200 met2\n\
             110 100 210 200 met2\n\
             )\n\
             n7\n(\n\
             210 100 310 200 met1\n\
             )\n"
        );
        assert_eq!((nets, rects), (2, 8));
    }

    #[test]
    fn the_guide_of_a_port_reaches_the_layer_of_its_pin() {
        // Two columns, two rows, three layers. Net 0: a met2 wire in column 0 with a via to met1 at
        // each end. Its port is on met3 in grid cell (0, 1). The second I/O pin, in (1, 0), is in
        // a grid cell that is no pin of the route.
        let layer = |name: &str, horizontal| GrouteLayer {
            name: name.into(),
            horizontal,
        };
        let mut g = Groute::new(GrouteGrid {
            xs: vec![0, 100, 200],
            ys: vec![0, 100, 200],
            layers: vec![
                layer("met1", true),
                layer("met2", false),
                layer("met3", true),
            ],
            pin_layer: -1,
            capacity: None,
        });
        g.push(
            0,
            &[(1, 0, 0, 1)],
            &[(0, 0, 0), (0, 0, 1)],
            &[(0, 0), (0, 1)],
        );
        let ports = BTreeMap::from([(0, vec![(2, 0, 1), (2, 1, 0)])]);
        let (text, _, rects) = guide_text(&g, &ports, |n| Ok(format!("n{n}"))).unwrap();
        assert_eq!(
            text,
            "n0\n(\n\
             0 0 100 100 met1\n\
             0 100 100 200 met1\n\
             0 0 100 100 met2\n\
             0 0 100 200 met2\n\
             0 100 100 200 met2\n\
             0 100 100 200 met3\n\
             )\n"
        );
        assert_eq!(rects, 6);
    }
}
