//! The anatomy file of a rule check (`anatomy_out`): per violation, in the order of
//! `violations_out`, how far it lies from a signal pin shape of a cell and which master sits
//! under its centre. The check of the violations is the one of `sc-drc`; this adds two facts
//! about where each one is, for the routability score of a placement (`bench place-eval
//! --route`).
//!
//! Both facts come from an index of rectangles on a grid of buckets (4 um): the keys are sorted
//! in parallel, a query reads the buckets that meet its box, and the answer does not depend on
//! the thread count. The violations are answered in tasks of 4096. Memory: the pin shapes (24
//! bytes) and about two bucket entries per shape, plus one entry per bucket a cell covers.

use std::fmt::Write as _;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect, sideways};
use sc_db::MasterRef;
use sc_drc::{Class, Owner, Violation};
use sc_kernel::{sort_by_key, try_map};

/// The farthest a pin shape is looked for, as a share of a micron: beyond it the answer is
/// "none".
const GAP_CAP_DIV: i64 = 2;
/// The bucket side in microns.
const BUCKET_UM: i64 = 4;
/// The violations per task.
const GRAIN: usize = 4096;
/// The offset that keeps the bucket numbers of a point left of or below the origin positive.
const OFF: i64 = 1 << 30;

fn bucket(v: i64, side: i64) -> i64 {
    v.div_euclid(side) + OFF
}

fn key(bx: i64, by: i64) -> u64 {
    (u64::try_from(by).unwrap_or(0) << 32) | u64::try_from(bx).unwrap_or(0)
}

/// Rectangles in buckets: sorted `(bucket key, rectangle index)`.
struct Buckets {
    side: i64,
    keys: Vec<(u64, u32)>,
    rects: Vec<Rect>,
}

impl Buckets {
    fn new(side: i64, rects: Vec<Rect>) -> Buckets {
        let mut keys = Vec::new();
        for (i, r) in rects.iter().enumerate() {
            let (x0, x1) = (
                bucket(i64::from(r.lo.x), side),
                bucket(i64::from(r.hi.x), side),
            );
            let (y0, y1) = (
                bucket(i64::from(r.lo.y), side),
                bucket(i64::from(r.hi.y), side),
            );
            for by in y0..=y1 {
                for bx in x0..=x1 {
                    keys.push((key(bx, by), u32::try_from(i).unwrap_or(u32::MAX)));
                }
            }
        }
        sort_by_key(&mut keys, |k| *k);
        Buckets { side, keys, rects }
    }

    /// The rectangles in the buckets that meet `[x0, x1] x [y0, y1]`, each bucket's entries in
    /// index order (a rectangle in several buckets is seen several times).
    fn near(&self, x0: i64, y0: i64, x1: i64, y1: i64, mut f: impl FnMut(u32, &Rect)) {
        for by in bucket(y0, self.side)..=bucket(y1, self.side) {
            for bx in bucket(x0, self.side)..=bucket(x1, self.side) {
                let k = key(bx, by);
                let start = self.keys.partition_point(|e| e.0 < k);
                for e in self.keys[start..].iter().take_while(|e| e.0 == k) {
                    f(e.1, &self.rects[e.1 as usize]);
                }
            }
        }
    }
}

/// The Chebyshev gap between two rectangles: 0 when they touch or overlap.
fn gap(a: &Rect, x0: i64, y0: i64, x1: i64, y1: i64) -> i64 {
    let gx = (i64::from(a.lo.x).max(x0) - i64::from(a.hi.x).min(x1)).max(0);
    let gy = (i64::from(a.lo.y).max(y0) - i64::from(a.hi.y).min(y1)).max(0);
    gx.max(gy)
}

/// The anatomy file of `violations`: a header, then per violation the gap in DBU to the nearest
/// signal pin shape of a cell (empty when none lies within half a micron) and the master under
/// the centre of its rectangle (empty when none does).
///
/// # Errors
/// An error of the supply or shape extraction.
pub(super) fn anatomy_text(
    d: &sc_db::Design,
    libs: &sc_db::LibSet,
    violations: &[Violation],
) -> Result<String, Diagnostic> {
    let dbu = i64::from(libs.dbu_per_micron());
    let cap = dbu / GAP_CAP_DIV;
    let side = dbu * BUCKET_UM;
    // The pin shapes of cells that carry a signal: fixed shapes of nets that are not supplies
    // (and the unconnected signal pins of instances).
    let supplies = sc_floorplan::pdn::supply::supply_pins(d)?;
    let supply_nets: Vec<u32> = supplies.iter().map(|s| s.net.raw()).collect();
    let supply = |_: u32, pin: &str| {
        supplies
            .iter()
            .find(|s| s.pins.iter().any(|p| p == pin))
            .map(|s| s.net.raw())
    };
    let keep = |s: &sc_drc::Shape| {
        s.class == Class::Fixed
            && match s.owner {
                Owner::Net(n) => !supply_nets.contains(&n),
                Owner::Pin(i, _) => i != u32::MAX,
                _ => false,
            }
    };
    let (shapes, _) = sc_drc::extract::shapes_where(d, libs, &supply, &keep)?;
    let pins = Buckets::new(side, shapes.iter().map(|s| s.rect).collect());
    drop(shapes);
    // The cells: footprint and master name.
    let mut foot = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    let insts = &d.insts;
    for r in 0..insts.len() {
        if !*insts.alive.get(r) {
            continue;
        }
        let MasterRef::LibCell(cell) = *insts.master.get(r) else {
            continue;
        };
        if cell.raw() >= libs.cell_count() {
            continue;
        }
        let master = libs.master(cell);
        let (width, height) = if sideways(*insts.orient.get(r)) {
            (master.size.y, master.size.x)
        } else {
            (master.size.x, master.size.y)
        };
        let at = Point {
            x: *insts.x.get(r),
            y: *insts.y.get(r),
        };
        foot.push(Rect {
            lo: at,
            hi: Point {
                x: at.x + width,
                y: at.y + height,
            },
        });
        names.push(master.name.as_str());
    }
    let cells = Buckets::new(side, foot);
    let chunks: Vec<&[Violation]> = violations.chunks(GRAIN).collect();
    let parts = try_map(&chunks, |_, part| {
        let mut out = String::new();
        for v in *part {
            let (x0, y0) = (i64::from(v.rect.lo.x), i64::from(v.rect.lo.y));
            let (x1, y1) = (i64::from(v.rect.hi.x), i64::from(v.rect.hi.y));
            let mut best: Option<i64> = None;
            pins.near(x0 - cap, y0 - cap, x1 + cap, y1 + cap, |_, r| {
                let g = gap(r, x0, y0, x1, y1);
                if g <= cap && best.is_none_or(|b| g < b) {
                    best = Some(g);
                }
            });
            let (cx, cy) = (i64::midpoint(x0, x1), i64::midpoint(y0, y1));
            let mut under: Option<u32> = None;
            cells.near(cx, cy, cx, cy, |i, r| {
                let inside = i64::from(r.lo.x) <= cx
                    && cx < i64::from(r.hi.x)
                    && i64::from(r.lo.y) <= cy
                    && cy < i64::from(r.hi.y);
                if inside && under.is_none_or(|u| i < u) {
                    under = Some(i);
                }
            });
            if let Some(g) = best {
                let _ = write!(out, "{g}");
            }
            out.push('\t');
            if let Some(i) = under {
                out.push_str(names[i as usize]);
            }
            out.push('\n');
        }
        Ok(out)
    })?;
    Ok(format!("pin_gap\tcell\n{}", parts.concat()))
}
