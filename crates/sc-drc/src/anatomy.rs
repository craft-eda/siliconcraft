//! Where a violation lies against the cells: the distance to the nearest signal pin shape of a
//! cell, the master under it and whether a supply is involved. The facts the routability score
//! reads (`route.check` `anatomy_out`); the check itself is not changed.
//!
//! The rules:
//!
//! - The distance of a violation to a pin shape is the Chebyshev gap between their rectangles
//!   (0 when they touch or overlap). A violation on a routing layer is measured to the pin
//!   shapes of that layer and of the routing layer directly below it through one cut (a wire on
//!   `met1` reaches an `li1` pin through `mcon`). A violation on a cut layer (a via rule) is
//!   measured to the pin shapes of the routing layers directly below and above it, which the
//!   cut connects. A pin shape of any other layer is not near it, however close it lies in
//!   plan view.
//! - A signal pin shape is a fixed shape of a cell (not an obstruction) whose owner is a net
//!   that is not a supply net, or an unconnected signal pin of an instance.
//! - A violation involves a supply when one of its owners is a supply net or the unconnected
//!   power or ground pins.
//! - The master under a violation is that of the lowest-numbered instance whose box holds the
//!   centre of the violation rectangle (half open: the lower and left edges are inside).
//!
//! Both searches use [`Index`], so a query reads the bins near it. Memory: the pin shapes and
//! the cell boxes, one item each.

use std::ops::ControlFlow;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Point, Rect, sideways};
use craft_db::library::LayerKind;
use craft_db::{Design, LibSet, MasterRef};

use crate::index::{Index, Item, ItemKind};
use crate::shape::{Class, Owner, Shape};
use crate::violation::Violation;

/// The smallest bin side, in microns, of the indexes.
const BIN_UM: i64 = 4;

/// The box of a placed instance and the name of its master.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CellBox {
    /// The master name.
    pub master: String,
    /// The footprint in the orientation of the instance.
    pub rect: Rect,
}

/// The footprints of the live, placed library instances of `d`, in instance order.
#[must_use]
pub fn cell_boxes(d: &Design, libs: &LibSet) -> Vec<CellBox> {
    let t = &d.insts;
    let mut out = Vec::new();
    for r in 0..t.len() {
        if !*t.alive.get(r) || *t.status.get(r) == craft_db::PlaceStatus::Unplaced {
            continue;
        }
        let MasterRef::LibCell(c) = *t.master.get(r) else {
            continue;
        };
        if c.raw() >= libs.cell_count() {
            continue;
        }
        let m = libs.master(c);
        let (w, h) = if sideways(*t.orient.get(r)) {
            (m.size.y, m.size.x)
        } else {
            (m.size.x, m.size.y)
        };
        let lo = Point {
            x: *t.x.get(r),
            y: *t.y.get(r),
        };
        out.push(CellBox {
            master: m.name.clone(),
            rect: Rect {
                lo,
                hi: Point {
                    x: lo.x + w,
                    y: lo.y + h,
                },
            },
        });
    }
    out
}

/// The signal pin shapes of the cells of `d`: see the module rules. `supply` gives the supply
/// net of a pin without a net, `supply_nets` are the rows of the supply nets.
///
/// # Errors
/// The first error of the extraction.
pub fn signal_pin_shapes(
    d: &Design,
    libs: &LibSet,
    supply: &(dyn Fn(u32, &str) -> Option<u32> + Sync),
    supply_nets: &[u32],
) -> Result<Vec<Shape>, Diagnostic> {
    let keep = |s: &Shape| {
        s.class == Class::Fixed
            && match s.owner {
                Owner::Net(n) => !supply_nets.contains(&n),
                Owner::Pin(i, _) => i != u32::MAX,
                _ => false,
            }
    };
    Ok(crate::extract::shapes_where(d, libs, supply, &keep)?.0)
}

/// Whether a violation involves a supply: an owner that is a supply net, or the unconnected
/// power or ground pins.
#[must_use]
pub fn involves_supply(v: &Violation, supply_nets: &[u32]) -> bool {
    v.owners.iter().flatten().any(|o| match o {
        Owner::Net(n) => supply_nets.contains(n),
        Owner::FloatingPower | Owner::FloatingGround => true,
        _ => false,
    })
}

/// What [`Locator::locate`] finds for one violation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Where {
    /// The gap to the nearest signal pin shape on the layer of the violation, none when there
    /// is none within the cap.
    pub gap: Option<Dbu>,
    /// The index (into the boxes) of the instance under the centre of the violation.
    pub cell: Option<usize>,
}

/// The two searches.
pub struct Locator {
    pins: Index,
    cells: Index,
    boxes: Vec<Rect>,
    /// Per layer the layers whose pin shapes count for a violation on it.
    layers: Vec<Vec<u16>>,
    cap: Dbu,
}

impl Locator {
    /// The locator over `pins` and the cell boxes `cells`, looking for a pin shape up to `cap`
    /// away.
    ///
    /// # Errors
    /// The error of the index build.
    pub fn new(
        libs: &LibSet,
        dbu_per_um: u32,
        pins: &[Shape],
        cells: &[CellBox],
        cap: Dbu,
    ) -> Result<Locator, Diagnostic> {
        let kind = |l: usize| libs.layers().get(l).map(|x| x.kind);
        let layers = (0..libs.layers().len())
            .map(|l| match kind(l) {
                Some(LayerKind::Routing) => {
                    let below = l.checked_sub(2).filter(|&b| {
                        kind(l - 1) == Some(LayerKind::Cut) && kind(b) == Some(LayerKind::Routing)
                    });
                    [Some(l), below]
                        .into_iter()
                        .flatten()
                        .map(|n| u16::try_from(n).unwrap_or(u16::MAX))
                        .collect()
                }
                Some(LayerKind::Cut) => [l.checked_sub(1), Some(l + 1)]
                    .into_iter()
                    .flatten()
                    .filter(|&n| kind(n) == Some(LayerKind::Routing))
                    .map(|n| u16::try_from(n).unwrap_or(u16::MAX))
                    .collect(),
                _ => Vec::new(),
            })
            .collect();
        let rects: Vec<Rect> = pins
            .iter()
            .map(|s| s.rect)
            .chain(cells.iter().map(|c| c.rect))
            .collect();
        let area = rects.iter().fold(
            Rect {
                lo: Point { x: 0, y: 0 },
                hi: Point { x: 1, y: 1 },
            },
            |a, r| Rect {
                lo: Point {
                    x: a.lo.x.min(r.lo.x),
                    y: a.lo.y.min(r.lo.y),
                },
                hi: Point {
                    x: a.hi.x.max(r.hi.x),
                    y: a.hi.y.max(r.hi.y),
                },
            },
        );
        let bin = i64::from(dbu_per_um) * BIN_UM;
        let nl = libs.layers().len().max(1);
        let pin_items = pins
            .iter()
            .enumerate()
            .map(|(i, s)| Item {
                layer: s.layer,
                rect: s.rect,
                kind: ItemKind::Shape(u32::try_from(i).unwrap_or(u32::MAX)),
            })
            .collect();
        let cell_items = cells
            .iter()
            .enumerate()
            .map(|(i, c)| Item {
                layer: 0,
                rect: c.rect,
                kind: ItemKind::Shape(u32::try_from(i).unwrap_or(u32::MAX)),
            })
            .collect();
        Ok(Locator {
            pins: Index::build(pin_items, area, &vec![bin; nl])?,
            cells: Index::build(cell_items, area, &[bin])?,
            boxes: cells.iter().map(|c| c.rect).collect(),
            layers,
            cap,
        })
    }

    /// The facts of one violation.
    #[must_use]
    pub fn locate(&self, v: &Violation) -> Where {
        let q = Rect {
            lo: Point {
                x: v.rect.lo.x - self.cap,
                y: v.rect.lo.y - self.cap,
            },
            hi: Point {
                x: v.rect.hi.x + self.cap,
                y: v.rect.hi.y + self.cap,
            },
        };
        let mut gap: Option<Dbu> = None;
        for &l in self
            .layers
            .get(usize::from(v.layer))
            .map_or(&[][..], Vec::as_slice)
        {
            self.pins.visit(l, q, |it| {
                let g = chebyshev_gap(it.rect, v.rect);
                if g <= self.cap && gap.is_none_or(|b| g < b) {
                    gap = Some(g);
                }
                ControlFlow::Continue(())
            });
        }
        let (cx, cy) = (
            i32::midpoint(v.rect.lo.x, v.rect.hi.x),
            i32::midpoint(v.rect.lo.y, v.rect.hi.y),
        );
        let mut cell: Option<usize> = None;
        let at = Rect {
            lo: Point { x: cx, y: cy },
            hi: Point { x: cx, y: cy },
        };
        self.cells.visit(0, at, |it| {
            let ItemKind::Shape(i) = it.kind else {
                return ControlFlow::Continue(());
            };
            let b = self.boxes[i as usize];
            let inside = b.lo.x <= cx && cx < b.hi.x && b.lo.y <= cy && cy < b.hi.y;
            if inside && cell.is_none_or(|c| (i as usize) < c) {
                cell = Some(i as usize);
            }
            ControlFlow::Continue(())
        });
        Where { gap, cell }
    }
}

/// The Chebyshev gap between two rectangles: 0 when they touch or overlap.
#[must_use]
pub fn chebyshev_gap(a: Rect, b: Rect) -> Dbu {
    let gx = (a.lo.x.max(b.lo.x) - a.hi.x.min(b.hi.x)).max(0);
    let gy = (a.lo.y.max(b.lo.y) - a.hi.y.min(b.hi.y)).max(0);
    gx.max(gy)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x0: Dbu, y0: Dbu, x1: Dbu, y1: Dbu) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    #[test]
    fn the_gap_is_the_larger_axis_distance_and_zero_when_touching() {
        let a = r(100, 100, 200, 200);
        assert_eq!(chebyshev_gap(a, r(200, 100, 300, 200)), 0);
        assert_eq!(chebyshev_gap(a, r(150, 150, 160, 160)), 0);
        assert_eq!(chebyshev_gap(a, r(250, 100, 300, 200)), 50);
        assert_eq!(chebyshev_gap(a, r(250, 270, 300, 300)), 70);
    }

    fn violation(layer: u16, rect: Rect, owners: [Option<Owner>; 2]) -> Violation {
        Violation {
            layer,
            rect,
            rule: crate::Rule::Short,
            owners,
            measure: None,
        }
    }

    #[test]
    fn a_supply_is_a_supply_net_or_a_floating_power_or_ground_pin() {
        let v = |o| violation(0, r(0, 0, 1, 1), o);
        assert!(involves_supply(
            &v([Some(Owner::Net(7)), Some(Owner::Net(3))]),
            &[3]
        ));
        assert!(involves_supply(
            &v([Some(Owner::Net(7)), Some(Owner::FloatingPower)]),
            &[3]
        ));
        assert!(involves_supply(
            &v([Some(Owner::FloatingGround), None]),
            &[]
        ));
        assert!(!involves_supply(
            &v([Some(Owner::Net(7)), Some(Owner::Pin(1, 2))]),
            &[3]
        ));
        assert!(!involves_supply(&v([None, None]), &[3]));
    }
}
