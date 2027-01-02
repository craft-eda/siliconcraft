//! The locations of the pins of cut blocks in a placement view.

use craft_core::geom::{Point, Rect};
use craft_core::id::PinId;
use craft_db::{Db, DesignPlacement, PlacementOverlay, PlacementView};

fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// The committed placement has no place for the pins of a cut block, so a reader that wants
/// one is given the overlay that has it.
#[test]
fn only_an_overlay_with_the_table_locates_a_block_pin() {
    let mut db = Db::new();
    let _ = db.begin().commit("empty");
    let snap = db.snapshot();
    assert_eq!(DesignPlacement::new(&snap).block_pin(PinId::new(0)), None);
    let die = Rect::new(pt(0, 0), pt(100, 100));
    let mut o = PlacementOverlay::new(die, die, Vec::new(), Vec::new(), 0, snap.design.generation);
    assert_eq!(o.block_pin(PinId::new(0)), None);
    o.set_block_pins([(PinId::new(2), pt(5, 6)), (PinId::new(0), pt(1, 2))]);
    assert_eq!(o.block_pin(PinId::new(0)), Some(pt(1, 2)));
    assert_eq!(o.block_pin(PinId::new(2)), Some(pt(5, 6)));
    assert_eq!(o.block_pin(PinId::new(1)), None);
    // A pin named twice keeps the last location.
    o.set_block_pins([(PinId::new(7), pt(5, 6)), (PinId::new(7), pt(8, 9))]);
    assert_eq!(o.block_pin(PinId::new(7)), Some(pt(8, 9)));
    o.set_block_pins([(PinId::new(0), pt(1, 2)), (PinId::new(2), pt(5, 6))]);
    // A clone is another view with the same table, and the table is no move.
    let c = o.clone();
    assert_ne!(c.id(), o.id());
    assert_eq!(c.block_pin(PinId::new(2)), Some(pt(5, 6)));
    assert_eq!(o.version(), 0);
}

/// The table is part of the floorplan: after a move it is refused (a debug build asserts).
#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "set_block_pins after the first move")]
fn the_table_cannot_be_set_after_a_move() {
    let mut db = Db::new();
    let _ = db.begin().commit("empty");
    let snap = db.snapshot();
    let die = Rect::new(pt(0, 0), pt(100, 100));
    let mut o = PlacementOverlay::new(die, die, Vec::new(), Vec::new(), 1, snap.design.generation);
    o.place(
        craft_core::id::InstId::new(0),
        pt(1, 1),
        craft_core::geom::Orient::N,
    );
    o.set_block_pins([(PinId::new(0), pt(1, 2))]);
}
