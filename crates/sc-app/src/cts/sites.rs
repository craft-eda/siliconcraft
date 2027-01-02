//! The free sites for the buffer a clock gate drives alone (the root buffer of a tree below a
//! gate). The build plans that buffer on a site and times it there, so the stem from the gate
//! (the gate's own output net, whose wire the gate drives) is the one the design gets; the
//! commit places it on that site and legalisation keeps it there (`Scope::Over` with the
//! buffer among the kept obstacles).
//!
//! The obstacles are those of the placement of the clock cells: fixed objects, blockages,
//! multi-row objects and the clock gates. The other cells are not obstacles; they make room
//! (`cmd.rs::place_clock_cells`).

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::id::InstId;
use craft_db::Snapshot;
use sc_ctree::{Adopted, Obj, Role};
use sc_place::{FreeSites, ObjSrc, PlaceModel};

use super::build::Cells;

/// The free sites and the clock cells that the build plans on them.
pub(super) struct Sites<'a> {
    free: FreeSites,
    cells: &'a Cells,
    libs: std::sync::Arc<craft_db::LibSet>,
}

/// A buffer on its site: the lower-left corner, the orientation of its row and the point of
/// its input pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct OnSite {
    pub origin: Point,
    pub orient: Orient,
    pub pin: Point,
}

impl<'a> Sites<'a> {
    /// The free sites of the design of `snap` with the clock gates of `a` as obstacles.
    ///
    /// # Errors
    /// The errors of `PlaceModel::build`; `KRN0002` and `KRN0003` from `job`.
    pub fn new(
        snap: &Snapshot,
        a: &Adopted,
        cells: &'a Cells,
        job: &craft_kernel::Job,
    ) -> Result<(Sites<'a>, Vec<Diagnostic>), Diagnostic> {
        let libs = snap.design.libs.clone().ok_or_else(|| {
            Diagnostic::new(sc_ctree::codes::NO_LIBRARY, "the design has no library set")
        })?;
        let (model, notes) = PlaceModel::build(snap, job)?;
        let mut gates: std::collections::BTreeSet<InstId> = std::collections::BTreeSet::new();
        for tr in a.record.trees() {
            for i in 0..tr.len() {
                if tr.role(i) == Role::Gate
                    && let Obj::Pin(pin) = tr.obj(i)
                    && let Some((_, _, inst)) = super::build::master_pin(&snap.design, pin)
                {
                    gates.insert(inst);
                }
            }
        }
        let obstacles: Vec<bool> = model
            .objs
            .src
            .iter()
            .map(|s| matches!(s, ObjSrc::Inst(i) if gates.contains(i)))
            .collect();
        let free = FreeSites::new(&model, &obstacles)?;
        Ok((Sites { free, cells, libs }, notes))
    }

    /// The place of cell `c` (an index of the model) on the free site whose input pin is
    /// nearest `at` (an input pin point): the nearest free corner for the corner the cell has
    /// with its pin at `at` in orientation N, and the same for the flipped row, the nearer pin
    /// of the two.
    pub fn place(&self, c: u16, at: Point) -> Option<OnSite> {
        let c = usize::from(c);
        let w = sc_cts::DelayModel::cells(&self.cells.model)
            .get(c)?
            .width_dbu;
        let master = self.libs.master(*self.cells.ids.get(c)?);
        let input = usize::from(self.cells.pins.get(c)?.0);
        let pin_at = |o: Point, r: Orient| master.pin_point(input, o, r);
        let mut best: Option<(i64, OnSite)> = None;
        for guess in [Orient::N, Orient::FS] {
            // The corner the cell would have with its pin at `at` in this orientation.
            let probe = pin_at(Point::default(), guess)?;
            let want = Point {
                x: at.x.saturating_sub(probe.x),
                y: at.y.saturating_sub(probe.y),
            };
            let Some((origin, orient)) = self.free.nearest(want, w) else {
                continue;
            };
            let Some(pin) = pin_at(origin, orient) else {
                continue;
            };
            let d = craft_core::geom::manhattan(pin, at);
            if best.is_none_or(|b| d < b.0) {
                best = Some((
                    d,
                    OnSite {
                        origin,
                        orient,
                        pin,
                    },
                ));
            }
        }
        best.map(|b| b.1)
    }

    /// Takes the site of `s` for cell `c`; false when it is not free.
    pub fn take(&mut self, c: u16, s: OnSite) -> bool {
        let Some(m) = sc_cts::DelayModel::cells(&self.cells.model).get(usize::from(c)) else {
            return false;
        };
        self.free.take(s.origin, m.width_dbu)
    }
}

impl sc_cts::tune::Sites for Sites<'_> {
    fn site(&self, cell: u16, at: Point) -> Option<Point> {
        self.place(cell, at).map(|s| s.pin)
    }

    fn pitch_dbu(&self) -> i64 {
        self.free.site_pitch()
    }
}
