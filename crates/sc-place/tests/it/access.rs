//! The pins that need access: cell pins on the pin layer, on nets with two pins or more.

use crate::common::{Parts, design, load_db, model, nets as nets_text, nodes, pl, scl};
use craft_core::id::{LayerId, PinId};
use sc_grid::congestion::PlacedView;
use sc_grid::usable::cell_pins_on;
use sc_place::rudy::ModelView;

/// Three cells; the net of `a` and `b` has two pins, the net of `c` alone has one.
fn parts() -> Parts {
    Parts {
        nodes: nodes(&[("a", 2, 2, false), ("b", 2, 2, false), ("c", 2, 2, false)]),
        nets: nets_text(&[&[("a", 0.0, 0.0), ("b", 0.0, 0.0)], &[("c", 0.0, 0.0)]]),
        pl: pl(&[("a", 0, 0, false), ("b", 10, 4, false), ("c", 20, 0, false)]),
        scl: scl(&[(0, 2, 1, 0, 40)]),
    }
}

#[test]
fn access_pins_are_the_chosen_cell_pins_of_nets_with_two_pins_or_more() {
    let db = design(&parts());
    let (m, _) = model(&db);
    let v = ModelView::new(&m, &m.objs.at, &m.objs.orient);
    let rows: Vec<usize> = (0..m.net_count()).map(|n| m.nets.row(n).len()).collect();
    let two = rows.iter().position(|&n| n == 2).unwrap();
    let one = rows.iter().position(|&n| n == 1).unwrap();
    let mut out = Vec::new();
    v.access_pins(two, &|_| true, &mut out);
    assert_eq!(out.len(), 2);
    // A net of one pin has nothing to connect, whatever the filter says.
    v.access_pins(one, &|_| true, &mut out);
    assert_eq!(out, Vec::<craft_core::geom::Point>::new());
    // The filter picks the pins: only the pin of the first slot.
    let first = m.nets.row(two)[0].slot as usize;
    let sc_place::model::PinOrigin::Inst(first_pin) = m.pin_origin[first] else {
        panic!("a cell pin")
    };
    v.access_pins(two, &|p: PinId| p == first_pin, &mut out);
    assert_eq!(out.len(), 1);
    v.access_pins(two, &|_| false, &mut out);
    assert_eq!(out, Vec::<craft_core::geom::Point>::new());
}

#[test]
fn only_pins_of_cells_with_a_shape_on_the_pin_layer_are_cell_pins() {
    let db = design(&parts());
    let snap = db.snapshot();
    let d = &snap.design;
    let libs = d.libs.clone().unwrap();
    // The layer of the first shape of the first pin of the library.
    let layer = libs.master(craft_core::id::LibCellId::new(0)).pins[0].shapes[0].layer;
    let on = cell_pins_on(d, &libs, layer);
    assert_eq!(on.len(), d.pins.len() as usize);
    assert!(
        on.iter().any(|&b| b),
        "the pins of the library are on its layer"
    );
    // A layer with no shape of any pin: no pin is on it.
    let other = LayerId::new(layer.raw() + 1000);
    assert!(cell_pins_on(d, &libs, other).iter().all(|&b| !b));
    // A library whose pins sit on a second layer: they leave the first and are on the second.
    let moved = load_db(&parts(), |lib| {
        let extra = lib.layers[0].clone();
        lib.layers.push(extra);
        for m in &mut lib.masters {
            for p in &mut m.pins {
                for s in &mut p.shapes {
                    s.layer = LayerId::new(1);
                }
            }
        }
    });
    let snap = moved.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    assert!(
        cell_pins_on(&snap.design, &libs, LayerId::new(0))
            .iter()
            .all(|&b| !b)
    );
    assert!(
        cell_pins_on(&snap.design, &libs, LayerId::new(1))
            .iter()
            .any(|&b| b)
    );
}
