//! Which rows a cell may start on, from its master and the supply rails of the rows. The
//! placement model and the track mask choice of the floorplan share it.

use craft_core::geom::{Dbu, Orient};
use craft_core::id::LibCellId;

use crate::library::model::{MasterClass, PinUse};

/// Which rows a cell may start on (the row of its lower edge), from its master and the supply
/// rails of the rows.
///
/// A cell of an odd number of rows is flipped with its row and its rails fit every row; a cell
/// of an even number of rows has the same rail at its lower and upper edge, so it fits every
/// second row only (C.-H. Wang et al., "An Effective Legalization Algorithm for
/// Mixed-Cell-Height Standard Cells", ASP-DAC 2017; H. Li et al., "Routability-Driven and
/// Fence-Aware Legalization for Mixed-Cell-Height Circuits", DAC 2018, section 2). The rail of a
/// master edge is the use (power or ground) of the supply pin whose shape lies on that edge; the
/// rail of a row is that of the cells of one row of its site with unlike rails on their two
/// edges ([`row_rail`]).
#[derive(Copy, Clone, Eq, PartialEq, Debug, Default)]
pub enum RowFit {
    /// Not a cell of the rows: a block, a pad, cover or ring, a block instance or a port, and
    /// a master taller than a row that is not a whole number of rows tall or has no supply pin
    /// shape on its lower or its upper edge (a macro of a Bookshelf design, a LEF macro
    /// without supply pins). Legalisation does not place one that is taller than a row.
    #[default]
    NotCell,
    /// Any row, in the orientation of the row: a cell of one row, and a cell of an odd number
    /// of rows with one rail at its lower edge and the other at its upper edge.
    Any,
    /// A cell of an even number of rows whose lower rail is that of a row that is not flipped
    /// about the x axis (`N`, `FN`): it starts on such rows only.
    Plain,
    /// A cell of an even number of rows whose lower rail is that of a flipped row (`FS`, `S`):
    /// it starts on such rows only.
    Flipped,
    /// A cell of several rows with supply pin shapes on both edges whose rows cannot be
    /// derived: power and ground on one edge, an even number of rows with unlike rails on the
    /// two edges, an odd number with the same rail on both, or an even number while the cells
    /// of one row do not give the rail of the rows ([`row_rail`] is `None`).
    Unknown,
}

impl RowFit {
    /// True when a cell with this fit may start on a row of orientation `row`.
    #[must_use]
    pub fn allows(self, row: Orient) -> bool {
        match self {
            RowFit::NotCell | RowFit::Any => true,
            RowFit::Plain => !flipped(row),
            RowFit::Flipped => flipped(row),
            RowFit::Unknown => false,
        }
    }
}

/// True for an orientation that is flipped about the x axis: the lower edge of the master is the
/// upper edge of the placed cell.
#[must_use]
pub fn flipped(o: Orient) -> bool {
    matches!(o, Orient::S | Orient::FS)
}

/// The supply of one edge of a master.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
enum Edge {
    /// No supply pin shape lies on the edge.
    Bare,
    /// The supply pins with a shape on the edge are of this one kind (power or ground).
    Rail(PinUse),
    /// Power and ground pins both have a shape on the edge.
    Both,
}

/// The supply of the lower and of the upper edge of `master`, from the supply pins (power or
/// ground) with a shape that lies on the edge.
fn edge_rails(master: &crate::library::Master) -> (Edge, Edge) {
    let h = master.size.y;
    let mut low: [bool; 2] = [false; 2];
    let mut high: [bool; 2] = [false; 2];
    for p in &master.pins {
        let k = match p.use_ {
            PinUse::Power => 0,
            PinUse::Ground => 1,
            _ => continue,
        };
        for s in &p.shapes {
            low[k] |= s.rect.lo.y <= 0 && s.rect.hi.y > 0;
            high[k] |= s.rect.lo.y < h && s.rect.hi.y >= h;
        }
    }
    let one = |e: [bool; 2]| match e {
        [true, false] => Edge::Rail(PinUse::Power),
        [false, true] => Edge::Rail(PinUse::Ground),
        [true, true] => Edge::Both,
        [false, false] => Edge::Bare,
    };
    (one(low), one(high))
}

/// The supply at the lower edge of a row that is not flipped: the lower rail of the core cells
/// of one row of `site` that have one supply on the lower edge and the other on the upper
/// edge, when there is at least one and they all agree. A master with the same supply on both
/// edges, or with both supplies on an edge, says nothing on the rail (a cell that only ends a
/// row may have one supply shape over its whole height) and is left out; it does not end the
/// derivation. Masters that disagree give no rail: there is no majority and no default.
#[must_use]
pub fn row_rail(libs: &crate::LibSet, site: &str, row_h: Dbu) -> Option<PinUse> {
    let site = libs.site(site)?;
    let mut rail = None;
    for c in 0..libs.cell_count() {
        let m = libs.master(LibCellId::new(c));
        if m.class != MasterClass::Core || m.site != Some(site) || m.size.y != row_h {
            continue;
        }
        let (Edge::Rail(low), Edge::Rail(high)) = edge_rails(m) else {
            continue;
        };
        if low == high {
            continue;
        }
        if rail.is_some_and(|r| r != low) {
            return None;
        }
        rail = Some(low);
    }
    rail
}

/// The [`RowFit`] of an instance of `master` on rows of height `row_h` with the rail `rail`.
#[must_use]
pub fn row_fit(master: &crate::library::Master, row_h: Dbu, rail: Option<PinUse>) -> RowFit {
    if master.class == MasterClass::Block || fixed_class(master.class) {
        return RowFit::NotCell;
    }
    let h = master.size.y;
    if row_h <= 0 || h <= row_h {
        return RowFit::Any;
    }
    let (low, high) = match edge_rails(master) {
        (Edge::Bare, _) | (_, Edge::Bare) => return RowFit::NotCell,
        _ if h % row_h != 0 => return RowFit::NotCell,
        (Edge::Rail(low), Edge::Rail(high)) => (low, high),
        // Power and ground on one edge: a cell of the rows whose rows cannot be read.
        _ => return RowFit::Unknown,
    };
    match ((h / row_h) % 2 == 0, low == high, rail) {
        (false, false, _) => RowFit::Any,
        (true, true, Some(rail)) if low == rail => RowFit::Plain,
        (true, true, Some(_)) => RowFit::Flipped,
        _ => RowFit::Unknown,
    }
}

/// True when an instance of `b` may start on every row an instance of `a` may, on rows of any
/// height and rail: the two masters have one height and the same supply on their lower edges
/// and on their upper edges, so their [`RowFit`] is the same whatever the rows are. So `b` in
/// the place and orientation of a legal `a` is on its rows and on its rail; its width is not
/// read here. It is a sufficient test: two cells of one row with unlike supply shapes fit the
/// same rows too and are refused.
#[must_use]
pub fn same_row_fit(a: &crate::library::Master, b: &crate::library::Master) -> bool {
    let not_cell =
        |m: &crate::library::Master| m.class == MasterClass::Block || fixed_class(m.class);
    a.size.y == b.size.y && not_cell(a) == not_cell(b) && edge_rails(a) == edge_rails(b)
}

/// A class of master that placement never places: the instance must come placed and stays where
/// it is, whatever its status. A block is not one: an unplaced block is a movable macro (mixed-size placement, `PLC0503`).
#[must_use]
pub fn fixed_class(c: MasterClass) -> bool {
    matches!(c, MasterClass::Pad | MasterClass::Cover | MasterClass::Ring)
}
