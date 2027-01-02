//! The places `place_created` gives the new cells of a round of `restructure_timing`.
#![allow(clippy::unwrap_used, reason = "tests")]

use craft_core::geom::{Orient, Point};
use craft_core::id::InstId;
use craft_db::PlaceStatus;
use sc_opt::restructure::{Anchors, PortPlaces, place_created};
use sc_synth::net_region::NetView;

use crate::common::{World, inst};

/// The corner of instance `i`, or `None` when it has no place.
fn at(d: &craft_db::Design, i: InstId) -> Option<Point> {
    (*d.insts.status.get(i.raw()) != PlaceStatus::Unplaced).then(|| Point {
        x: *d.insts.x.get(i.raw()),
        y: *d.insts.y.get(i.raw()),
    })
}

/// A chain of four new inverters `c3 -> c2 -> c1 -> c0` behind a placed driver `d`, made in the
/// order `c0, c1, c2, c3`: only `c3` touches a placed cell, and each cell is made before the
/// cell that drives it. Two sweeps in creation order place `c3` and `c2` only; every cell of
/// the chain gets a place, each at its one placed neighbour (the cells are 1 by 1).
#[test]
fn a_chain_of_new_cells_made_away_from_its_placed_driver_is_placed_whole() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let net =
        |t: &mut craft_db::Txn<'_>, name: &str| t.add_net(craft_db::ROOT_SCOPE, name, top).unwrap();
    let src = net(&mut t, "src");
    // y4 is the net of the placed driver; c<k> reads y<k+1> and drives y<k>.
    let y: Vec<_> = (0..5).map(|k| net(&mut t, &format!("y{k}"))).collect();
    let d = inst(
        &w.libs,
        &mut t,
        top,
        "d",
        "INV1",
        &[("A", src), ("Y", y[4])],
    );
    t.place(
        d,
        Point { x: 1000, y: 2000 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    let _ = t.commit("design");

    let mut t = w.db.begin();
    let created: Vec<InstId> = (0..4)
        .map(|k| {
            inst(
                &w.libs,
                &mut t,
                top,
                &format!("c{k}"),
                "INV1",
                &[("A", y[k + 1]), ("Y", y[k])],
            )
        })
        .collect();
    let view = NetView::new(t.design());
    place_created(&mut t, &view, &PortPlaces::new(), &created, &Anchors::new()).unwrap();
    let d = t.design();
    let places: Vec<Option<Point>> = created.iter().map(|&i| at(d, i)).collect();
    let spot = Some(Point { x: 1000, y: 2000 });
    assert_eq!(places, vec![spot; 4], "places of c0, c1, c2, c3");
}
