//! `io.write_guides`: the stored global route as route guides in the ISPD 2018 format.
//!
//! The format (S. Mantik, G. Posser, W.-K. Chow, Y. Ding, W.-H. Liu, "ISPD 2018 Initial
//! Detailed Routing Contest and Benchmarks", ISPD 2018, doi 10.1145/3177540.3177562): per net
//! its name, a line `(`, one line `x1 y1 x2 y2 layer` per rectangle (lower-left and
//! upper-right corner in DBU, the layer by name), and a line `)`.

use std::fmt::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::id::NetId;
use sc_format::IO0002;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use sc_route::groute::{GROUTE, Groute};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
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

/// The guides of one net of `g`: each wire as the grid cells it runs through on its layer, each via
/// as its grid cell on both layers, and each pin grid cell on the lowest routing layer; sorted by
/// layer and corner, without repeats.
fn rects(
    g: &Groute,
    wires: &[(u8, u16, u16, u16)],
    vias: &[(u8, u16, u16)],
    pins: &[(u16, u16)],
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
    out.sort_unstable();
    out.dedup();
}

/// The guide file of `g`, with `name` giving each net's name; the nets and rectangles written.
fn guide_text(
    g: &Groute,
    name: impl Fn(u32) -> Result<String, Diagnostic>,
) -> Result<(String, u64, u64), Diagnostic> {
    let mut t = String::new();
    let mut r = Vec::new();
    let (mut nets, mut count) = (0_u64, 0_u64);
    for net in g.routes() {
        rects(g, net.wires, net.vias, net.pins, &mut r);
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
            "Writes the global route that `route.global` stored as route guides in the format of the ISPD 2018 detailed routing contest, which detailed routers read: per routed net its name as the DEF writer writes it, then `(`, one line `x1 y1 x2 y2 layer` per rectangle in database units, and `)`. A net's guides are the GCells each of its wires runs through on the wire's layer, the GCell of each via on both of its layers and the GCell of each pin on the lowest routing layer, sorted by layer and corner. Nets with fewer than two pins are not written. It changes no design state.",
        )
        .with_examples(const { &[
            Example::flow(
                "Route guides of a placed DEF after global routing",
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
params = { out = "out/design.guide" }
"#,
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
        let (text, nets, rects) = guide_text(g, |n| sc_io::def::write::net_name(d, NetId::new(n)))?;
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
        let (text, nets, rects) = guide_text(&g, |n| Ok(format!("n{n}"))).unwrap();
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
}
