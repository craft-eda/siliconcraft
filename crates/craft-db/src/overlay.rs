//! The placement overlay: die, rows, I/O pins and instance positions that live beside a
//! design and never in it.
//!
//! A trial placement (synthesis timing before placement) plans a floorplan and places the cells
//! without a transaction: the design gets no die, no row, no I/O pin and no `placed` status, and
//! its epoch does not move. Whoever reads positions (the placement model, the timer's Steiner
//! wire model, later the routing estimate behind its `PlacedView`) is given the overlay next to
//! the snapshot and looks a position up here first.
//!
//! The overlay is plain data with private fields. Memory: 12 bytes per instance slot of the design
//! (`Option<OverlayPlace>`), about 40 bytes per I/O pin and about 120 bytes per row (two
//! strings); it copies nothing else of the design. See the design page "Slack and wire models".

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_core::id::{InstId, LayerId, PinId, PortId};

use crate::{Design, PlaceStatus};

/// One placement row of the overlay: the fields of a database row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OverlayRow {
    /// The row name.
    pub name: String,
    /// The site name, as the library set names it.
    pub site: String,
    /// The lower-left corner of the first site.
    pub origin: Point,
    /// The orientation of the row.
    pub orient: Orient,
    /// The number of sites.
    pub count: u32,
    /// The distance between sites.
    pub step: Point,
}

/// One I/O pin of the overlay.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OverlayPin {
    /// The top-module port.
    pub port: PortId,
    /// The pin location.
    pub at: Point,
    /// The pin orientation.
    pub orient: Orient,
    /// The pin shape relative to `at`.
    pub shape: Rect,
    /// The layer of the shape, if it has one.
    pub layer: Option<LayerId>,
}

/// The place of one instance: its lower-left corner and orientation, as `Txn::place` takes them.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct OverlayPlace {
    /// The lower-left corner.
    pub at: Point,
    /// The orientation.
    pub orient: Orient,
}

/// The most moves the log of [`PlacementView::moved_since`] keeps. One entry is a 4-byte
/// instance ID, so the log is at most 256 KiB per overlay (the bound is by length, never by
/// run time). A reader further back than this many moves has derived more than it saves by
/// patching and rebuilds, which is what `None` tells it.
pub const PLACE_LOG_LEN: usize = 1 << 16;

/// The numbers of the overlays of this process, so a reader that keeps a version can tell
/// whether a later object is the one the version belongs to.
static NEXT_VIEW_ID: AtomicU64 = AtomicU64::new(0);

/// Positions of instances with a version, as a reader of placements takes them.
///
/// The version only goes up: every move raises it, a rollback of the design never lowers it
/// (an instance that an undo removes keeps its place, which no pin reads), so a reader that keeps
/// the version it last saw asks [`Self::moved_since`] for what to rederive. Same idiom as
/// `Db::changes_since`. A cursor on a view matches only when [`Self::id`] and the version
/// both match.
///
/// `Send + Sync`: readers look positions up from parallel work.
pub trait PlacementView: Send + Sync {
    /// A number that no other placement view of this process has (the committed placement of
    /// one database is one placement: see [`DesignPlacement::of`]).
    fn id(&self) -> u64;
    /// The version: zero for a new view, and one more for each move.
    fn version(&self) -> u64;
    /// The instances that moved after version `since`, sorted and without repeats. `None`
    /// when the log no longer reaches back to `since` (at most [`PLACE_LOG_LEN`] moves) or
    /// `since` is a version this view has not reached: the reader rebuilds what it derived.
    fn moved_since(&self, since: u64) -> Option<Vec<InstId>>;
    /// The place of instance `i`, if it has one.
    fn inst_place(&self, i: InstId) -> Option<OverlayPlace>;
    /// The I/O pin of top-module port `p`, if it has one.
    fn io_pin(&self, p: PortId) -> Option<OverlayPin>;
    /// The `generation` of the design the view is of: compaction renumbers instances, so a
    /// view of another generation names other instances.
    fn generation(&self) -> u32;
    /// The location of pin `p` of an instance of a block that a timer keeps as one cell
    /// without contents (a cut block), if the view has one: such an instance has no place of
    /// its own that a pin could be derived from. `None` for every other pin, and by default.
    fn block_pin(&self, _p: PinId) -> Option<Point> {
        None
    }
}

/// Die, rows, I/O pins and instance places held outside the committed design.
///
/// The one write to a place is [`Self::place`]. Memory besides the places: the move log, at
/// most [`PLACE_LOG_LEN`] entries of 4 bytes.
#[derive(Debug)]
pub struct PlacementOverlay {
    id: u64,
    die: Rect,
    core: Rect,
    rows: Vec<OverlayRow>,
    io: Vec<OverlayPin>,
    /// Hard placement blockages of the trial, such as its tap cells: area the trial keeps
    /// free. Set before the first move, never moved.
    blockages: Vec<Rect>,
    /// The locations of the pins of the instances of cut blocks, sorted by pin. Set before the
    /// first move, never moved.
    block_pins: Vec<(PinId, Point)>,
    generation: u32,
    /// The place of each instance slot (by instance ID); `None` for an instance that is not in
    /// the trial. It grows when `place` names a slot beyond it, so it may be longer than the
    /// design (an undo removes instances and IDs are not reused).
    inst: Vec<Option<OverlayPlace>>,
    /// The version: the number of moves so far.
    version: u64,
    /// The instances of the last moves, oldest first; entry `k` is the move that made the
    /// version `floor + k + 1`. At most [`PLACE_LOG_LEN`] long.
    log: VecDeque<InstId>,
    /// The version before the oldest entry of `log`.
    floor: u64,
}

impl Clone for PlacementOverlay {
    /// A copy is another object with its own history from here on: it gets a new `id`.
    fn clone(&self) -> PlacementOverlay {
        PlacementOverlay {
            id: NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed),
            die: self.die,
            core: self.core,
            rows: self.rows.clone(),
            io: self.io.clone(),
            blockages: self.blockages.clone(),
            block_pins: self.block_pins.clone(),
            generation: self.generation,
            inst: self.inst.clone(),
            version: self.version,
            log: self.log.clone(),
            floor: self.floor,
        }
    }
}

impl PlacementOverlay {
    /// An overlay with a floorplan and `insts` instance slots, none placed, at version 0.
    /// `generation` is the `generation` of the design the overlay was made for: compaction
    /// renumbers instances and bumps it, so an overlay of an older generation names other
    /// instances and readers refuse it.
    #[must_use]
    pub fn new(
        die: Rect,
        core: Rect,
        rows: Vec<OverlayRow>,
        io: Vec<OverlayPin>,
        insts: usize,
        generation: u32,
    ) -> PlacementOverlay {
        PlacementOverlay {
            id: NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed),
            die,
            core,
            rows,
            io,
            blockages: Vec::new(),
            block_pins: Vec::new(),
            generation,
            inst: vec![None; insts],
            version: 0,
            log: VecDeque::new(),
            floor: 0,
        }
    }

    /// The die.
    #[must_use]
    pub fn die(&self) -> Rect {
        self.die
    }

    /// The core: the area the rows cover.
    #[must_use]
    pub fn core(&self) -> Rect {
        self.core
    }

    /// The rows from the bottom.
    #[must_use]
    pub fn rows(&self) -> &[OverlayRow] {
        &self.rows
    }

    /// The I/O pins, in port ID order.
    #[must_use]
    pub fn io(&self) -> &[OverlayPin] {
        &self.io
    }

    /// The hard placement blockages of the trial, in the order they were added.
    #[must_use]
    pub fn blockages(&self) -> &[Rect] {
        &self.blockages
    }

    /// Adds hard placement blockages (the tap cells of a trial floorplan). They are part of
    /// the floorplan, not a move: the version does not change.
    pub fn add_blockages(&mut self, rects: impl IntoIterator<Item = Rect>) {
        self.blockages.extend(rects);
    }

    /// Sets the locations of the pins of the instances of cut blocks (a block is one fixed
    /// area of the trial and its pins lie on its edge). They are part of the floorplan, not a
    /// move: the version does not change, so call it before the first move. A pin named twice
    /// keeps the last location.
    ///
    /// # Panics
    /// In a debug build, when an instance has been placed already (version above zero): a
    /// reader that derived something from the pins before would not see the change.
    pub fn set_block_pins(&mut self, pins: impl IntoIterator<Item = (PinId, Point)>) {
        debug_assert!(
            self.version == 0,
            "set_block_pins after the first move (version {})",
            self.version
        );
        self.block_pins = pins.into_iter().collect();
        self.block_pins.sort_by_key(|p| p.0);
        let mut out: Vec<(PinId, Point)> = Vec::with_capacity(self.block_pins.len());
        for p in self.block_pins.drain(..) {
            match out.last_mut() {
                Some(l) if l.0 == p.0 => *l = p,
                _ => out.push(p),
            }
        }
        self.block_pins = out;
    }

    /// The locations of the pins of cut blocks, sorted by pin.
    #[must_use]
    pub fn block_pins(&self) -> &[(PinId, Point)] {
        &self.block_pins
    }

    /// The `generation` of the design the overlay was made for.
    #[must_use]
    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// The number of instance slots: the design's at the start, more after a `place` beyond it.
    #[must_use]
    pub fn slots(&self) -> usize {
        self.inst.len()
    }

    /// The places of the instance slots, by instance ID.
    #[must_use]
    pub fn inst_places(&self) -> &[Option<OverlayPlace>] {
        &self.inst
    }

    /// Places instance `i` and records the move (version + 1); the slot table grows when `i`
    /// is beyond it. This is the one write to a place.
    pub fn place(&mut self, i: InstId, at: Point, orient: Orient) {
        if i.index() >= self.inst.len() {
            self.inst.resize(i.index() + 1, None);
        }
        self.inst[i.index()] = Some(OverlayPlace { at, orient });
        self.version += 1;
        if self.log.len() == PLACE_LOG_LEN {
            self.log.pop_front();
            self.floor += 1;
        }
        self.log.push_back(i);
    }

    /// The I/O pin of port `p`. The pins are in port ID order, so the lookup is a binary search.
    #[must_use]
    pub fn io_pin(&self, p: PortId) -> Option<&OverlayPin> {
        self.io
            .binary_search_by_key(&p.raw(), |e| e.port.raw())
            .ok()
            .map(|k| &self.io[k])
    }

    /// The number of instances the trial placed.
    #[must_use]
    pub fn placed(&self) -> usize {
        self.inst.iter().flatten().count()
    }

    /// The width of the row space, `core.hi.x - core.lo.x`, in DBU.
    #[must_use]
    pub fn core_width(&self) -> Dbu {
        self.core.hi.x - self.core.lo.x
    }

    /// The place of instance `i`, if the trial placed it.
    #[must_use]
    pub fn inst_place(&self, i: InstId) -> Option<OverlayPlace> {
        self.inst.get(i.index()).copied().flatten()
    }
}

impl PlacementView for PlacementOverlay {
    fn id(&self) -> u64 {
        self.id
    }

    fn version(&self) -> u64 {
        self.version
    }

    fn moved_since(&self, since: u64) -> Option<Vec<InstId>> {
        if since > self.version || since < self.floor {
            return None;
        }
        let skip = usize::try_from(since - self.floor).ok()?;
        let mut v: Vec<InstId> = self.log.iter().skip(skip).copied().collect();
        v.sort_unstable();
        v.dedup();
        Some(v)
    }

    fn inst_place(&self, i: InstId) -> Option<OverlayPlace> {
        PlacementOverlay::inst_place(self, i)
    }

    fn io_pin(&self, p: PortId) -> Option<OverlayPin> {
        PlacementOverlay::io_pin(self, p).copied()
    }

    fn generation(&self) -> u32 {
        self.generation
    }

    fn block_pin(&self, p: PinId) -> Option<Point> {
        self.block_pins
            .binary_search_by_key(&p, |e| e.0)
            .ok()
            .map(|k| self.block_pins[k].1)
    }
}

/// The ID bit of the committed placement of a database: views of the database have the
/// database ID with this bit, overlays count up from 0 and never reach it.
const COMMITTED: u64 = 1 << 63;

/// The committed placement of a design snapshot as a [`PlacementView`]: the instance columns
/// (an instance with status `Unplaced` has no place) and the first placed I/O pin of each port.
///
/// Its version is the epoch of the snapshot and it reports no moves: the moves of a committed
/// placement are in the change log of the database (`Db::changes_since`), which a reader of
/// both reads anyway. Memory: one 4-byte slot per port; the design is borrowed.
#[derive(Debug)]
pub struct DesignPlacement<'a> {
    id: u64,
    design: &'a Design,
    version: u64,
    /// The first placed I/O pin row of each port, or `u32::MAX`.
    port_io: Vec<u32>,
}

impl<'a> DesignPlacement<'a> {
    /// The committed placement of `snap`, the latest snapshot of the database with ID `db_id`
    /// (`Db::id`). Every view of one database has one ID, so a reader that keeps the cursor of
    /// an earlier snapshot sees the same placement at a higher version.
    #[must_use]
    pub fn of(db_id: u64, snap: &'a crate::Snapshot) -> DesignPlacement<'a> {
        Self::with_id(Self::id_of(db_id), &snap.design, snap.epoch.0)
    }

    /// The ID of the committed placement of the database with ID `db_id`, so a reader can
    /// check that a view with it is of the latest snapshot (its version is the epoch).
    #[must_use]
    pub fn id_of(db_id: u64) -> u64 {
        COMMITTED | db_id
    }

    /// The committed placement of `snap`, a view of its own (a new ID).
    #[must_use]
    pub fn new(snap: &'a crate::Snapshot) -> DesignPlacement<'a> {
        Self::with_id(
            NEXT_VIEW_ID.fetch_add(1, Ordering::Relaxed),
            &snap.design,
            snap.epoch.0,
        )
    }

    fn with_id(id: u64, d: &'a Design, version: u64) -> DesignPlacement<'a> {
        let mut port_io = vec![u32::MAX; d.ports.len() as usize];
        for p in 0..d.io_pins.len() {
            if *d.io_pins.alive.get(p) && *d.io_pins.status.get(p) != PlaceStatus::Unplaced {
                let slot = &mut port_io[d.io_pins.port.get(p).index()];
                if *slot == u32::MAX {
                    *slot = p;
                }
            }
        }
        DesignPlacement {
            id,
            design: d,
            version,
            port_io,
        }
    }
}

impl PlacementView for DesignPlacement<'_> {
    fn id(&self) -> u64 {
        self.id
    }

    fn version(&self) -> u64 {
        self.version
    }

    fn moved_since(&self, since: u64) -> Option<Vec<InstId>> {
        (since <= self.version).then(Vec::new)
    }

    fn inst_place(&self, i: InstId) -> Option<OverlayPlace> {
        let d = self.design;
        if i.raw() >= d.insts.len()
            || !*d.insts.alive.get(i.raw())
            || *d.insts.status.get(i.raw()) == PlaceStatus::Unplaced
        {
            return None;
        }
        Some(OverlayPlace {
            at: Point {
                x: *d.insts.x.get(i.raw()),
                y: *d.insts.y.get(i.raw()),
            },
            orient: *d.insts.orient.get(i.raw()),
        })
    }

    fn io_pin(&self, p: PortId) -> Option<OverlayPin> {
        let row = *self.port_io.get(p.index())?;
        if row == u32::MAX {
            return None;
        }
        let d = self.design;
        Some(OverlayPin {
            port: p,
            at: *d.io_pins.at.get(row),
            orient: *d.io_pins.orient.get(row),
            shape: *d.io_pins.shape.get(row),
            layer: d.io_pins.layer_of(craft_core::id::IoPinId::new(row)),
        })
    }

    fn generation(&self) -> u32 {
        self.design.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pt(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn rect(a: Point, b: Point) -> Rect {
        Rect { lo: a, hi: b }
    }

    fn overlay() -> PlacementOverlay {
        let pin = |p: u32, x: i32| OverlayPin {
            port: PortId::new(p),
            at: pt(x, 0),
            orient: Orient::N,
            shape: rect(pt(-1, -1), pt(1, 1)),
            layer: None,
        };
        PlacementOverlay::new(
            rect(pt(0, 0), pt(100, 80)),
            rect(pt(10, 10), pt(90, 70)),
            Vec::new(),
            vec![pin(1, 10), pin(4, 20), pin(9, 30)],
            3,
            0,
        )
    }

    #[test]
    fn a_new_overlay_places_nothing() {
        let o = overlay();
        assert_eq!(o.placed(), 0);
        assert_eq!(o.inst_place(InstId::new(0)), None);
        assert_eq!(o.inst_place(InstId::new(99)), None);
        assert_eq!(o.core_width(), 80);
    }

    #[test]
    fn place_grows_and_reads_back() {
        let mut o = overlay();
        o.place(InstId::new(1), pt(5, 6), Orient::FS);
        o.place(InstId::new(7), pt(8, 9), Orient::N);
        assert_eq!(o.placed(), 2);
        assert_eq!(
            o.inst_place(InstId::new(1)),
            Some(OverlayPlace {
                at: pt(5, 6),
                orient: Orient::FS
            })
        );
        assert_eq!(o.inst_place(InstId::new(7)).unwrap().at, pt(8, 9));
        assert_eq!(o.inst_place(InstId::new(2)), None);
    }

    #[test]
    fn io_pins_are_found_by_port() {
        let o = overlay();
        assert_eq!(o.io_pin(PortId::new(4)).unwrap().at, pt(20, 0));
        assert_eq!(o.io_pin(PortId::new(9)).unwrap().at, pt(30, 0));
        assert!(o.io_pin(PortId::new(2)).is_none());
    }

    fn ids(v: &[u32]) -> Vec<InstId> {
        v.iter().map(|&i| InstId::new(i)).collect()
    }

    #[test]
    fn every_place_raises_the_version_and_ids_differ() {
        let mut o = overlay();
        let other = overlay();
        assert_ne!(o.id(), other.id());
        assert_ne!(o.id(), o.clone().id(), "a copy is another object");
        assert_eq!(o.version(), 0);
        for k in 0..5u64 {
            o.place(InstId::new(1), pt(i32::try_from(k).unwrap(), 0), Orient::N);
            assert_eq!(o.version(), k + 1);
        }
    }

    #[test]
    fn moved_since_is_sorted_deduplicated_and_exact() {
        let mut o = overlay();
        o.place(InstId::new(2), pt(1, 1), Orient::N);
        o.place(InstId::new(0), pt(1, 1), Orient::N);
        o.place(InstId::new(2), pt(2, 2), Orient::N);
        assert_eq!(o.moved_since(0), Some(ids(&[0, 2])));
        assert_eq!(o.moved_since(1), Some(ids(&[0, 2])));
        assert_eq!(o.moved_since(2), Some(ids(&[2])));
        assert_eq!(o.moved_since(3), Some(Vec::new()));
        assert_eq!(o.moved_since(4), None, "a version not reached yet");
    }

    #[test]
    fn moved_since_past_the_log_is_none() {
        let mut o = overlay();
        let n = PLACE_LOG_LEN as u64;
        for k in 0..=n {
            o.place(
                InstId::new(0),
                pt(i32::try_from(k % 100).unwrap(), 0),
                Orient::N,
            );
        }
        assert_eq!(o.version(), n + 1);
        assert_eq!(o.moved_since(0), None, "the log keeps the last {n} moves");
        assert_eq!(o.moved_since(1), Some(ids(&[0])));
        assert_eq!(o.moved_since(n + 1), Some(Vec::new()));
    }

    #[test]
    fn versions_only_rise_across_an_undo_of_the_db() {
        use crate::{Db, MasterRef, PlaceStatus};
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        let i = t
            .add_inst(crate::ROOT_SCOPE, "u0", top, MasterRef::Module(top))
            .unwrap();
        let _ = t.commit("setup");
        let mut o = overlay();
        o.place(i, pt(1, 1), Orient::N);
        let (v0, e0) = (o.version(), db.snapshot().epoch);
        let mut t = db.begin();
        t.place(i, pt(5, 5), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("move");
        o.place(i, pt(5, 5), Orient::N);
        let (v1, e1) = (o.version(), db.snapshot().epoch);
        assert!(v1 > v0 && e1 > e0);
        db.undo().unwrap();
        let (v2, e2) = (o.version(), db.snapshot().epoch);
        assert_eq!(v2, v1, "an undo of the Db does not touch the overlay");
        assert!(e2 > e1, "an undo publishes a new, higher epoch");
        o.place(i, pt(1, 1), Orient::N);
        assert!(o.version() > v2);
        assert_eq!(o.moved_since(v1), Some(ids(&[0])));
    }

    #[test]
    #[allow(
        clippy::many_single_char_names,
        reason = "a, b instances, p, q ports, t a transaction"
    )]
    fn the_committed_placement_reads_the_design_columns() {
        use crate::{Db, MasterRef, PlaceStatus, PortDir};
        let mut db = Db::new();
        let mut t = db.begin();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let a = t
            .add_inst(crate::ROOT_SCOPE, "a", top, MasterRef::Module(top))
            .unwrap();
        let b = t
            .add_inst(crate::ROOT_SCOPE, "b", top, MasterRef::Module(top))
            .unwrap();
        let p = t.add_port(top, "p", None, PortDir::Input).unwrap();
        let q = t.add_port(top, "q", None, PortDir::Input).unwrap();
        let unplaced = t.add_io_pin(p).unwrap();
        let first = t.add_io_pin(p).unwrap();
        let _ = t.add_io_pin(q).unwrap();
        t.place(a, pt(3, 4), Orient::FS, PlaceStatus::Placed)
            .unwrap();
        t.place_io_pin(first, pt(7, 8), Orient::N, PlaceStatus::Fixed)
            .unwrap();
        let _ = unplaced;
        let _ = t.commit("setup");
        let snap = db.snapshot();
        let v = DesignPlacement::of(db.id(), &snap);
        assert_eq!(
            v.inst_place(a),
            Some(OverlayPlace {
                at: pt(3, 4),
                orient: Orient::FS
            })
        );
        assert_eq!(v.inst_place(b), None, "an unplaced instance has no place");
        assert_eq!(v.inst_place(InstId::new(99)), None);
        assert_eq!(
            v.io_pin(p).map(|x| x.at),
            Some(pt(7, 8)),
            "the first placed pin"
        );
        assert_eq!(v.io_pin(q), None, "a port without a placed pin has none");
        assert_eq!(v.version(), snap.epoch.0);
        assert_eq!(
            v.moved_since(0),
            Some(Vec::new()),
            "moves are in the change log"
        );
        assert_eq!(v.moved_since(v.version() + 1), None);
        let mut t = db.begin();
        t.place(b, pt(1, 1), Orient::N, PlaceStatus::Placed)
            .unwrap();
        let _ = t.commit("move");
        let snap2 = db.snapshot();
        let w = DesignPlacement::of(db.id(), &snap2);
        assert_eq!(w.id(), v.id(), "one database, one committed placement");
        assert!(w.version() > v.version());
        assert_ne!(DesignPlacement::new(&snap2).id(), w.id());
        assert_ne!(overlay().id(), w.id());
        assert_eq!(w.generation(), snap2.design.generation);
    }
}
