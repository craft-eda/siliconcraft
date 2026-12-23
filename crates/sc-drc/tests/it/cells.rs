//! The shapes of cells under the scope `all`: the cuts of an obstruction take the net of the
//! metal they land on, and a neck of cell shapes alone is not non-sufficient metal.

use sc_core::geom::Rect;
use sc_db::library::{Enclosure, EnclosureSide};
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Owner, Partition, Rule, Scope, Shape, Tech};

use crate::common::{tech, wire};

const M1: u16 = 0;
const V1: u16 = 1;
const M2: u16 = 2;

/// A shape of a cell: a pin of `owner` or an obstruction.
fn cell(layer: u16, owner: Owner, x0: i32, y0: i32, x1: i32, y1: i32) -> Shape {
    Shape {
        layer,
        owner,
        rect: rect(x0, y0, x1, y1),
        class: Class::Fixed,
    }
}

/// A violation: code, rule, layer, rectangle and owners.
type Found = (String, Rule, u16, Rect, [Option<Owner>; 2]);

/// The violations of a full check in the scope `all`.
fn check_all(t: &Tech, shapes: &[Shape]) -> Vec<Found> {
    let (e, _) = Engine::build(t.clone(), shapes.to_vec(), Scope::All).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive)
        .unwrap()
        .into_iter()
        .map(|v| {
            (
                v.rule.code().as_str().to_owned(),
                v.rule,
                v.layer,
                v.rect,
                v.owners,
            )
        })
        .collect()
}

/// `ENCLOSURE BELOW 0 0` and `ENCLOSURE ABOVE 0 50` on `v1`.
fn enclosed() -> Tech {
    tech(0, |r| {
        for (side, overhang2) in [(EnclosureSide::Below, 0), (EnclosureSide::Above, 50)] {
            r[1].enclosure.push(Enclosure {
                side: Some(side),
                overhang1: 0,
                overhang2,
                width: None,
                except_extra_cut: None,
                length: None,
            });
        }
    })
}

const OBS_A: Owner = Owner::Obstruction(7);
const OBS_B: Owner = Owner::Obstruction(8);
const VDD: Owner = Owner::Net(1);
const VSS: Owner = Owner::Net(2);

#[test]
fn an_obstruction_cut_is_enclosed_by_the_supply_pin_it_lands_on() {
    let t = enclosed();
    // The rail of a cell: the cut and the metal below are obstructions, the metal above is the
    // supply pin.
    let good = [
        cell(M1, OBS_A, 0, 0, 100, 100),
        cell(V1, OBS_A, 0, 0, 100, 100),
        cell(M2, VDD, 0, -50, 100, 150),
    ];
    assert_eq!(check_all(&t, &good), []);
    // The pin without the overhang breaks the enclosure, on the pin's layer.
    let short_pin = [
        cell(M1, OBS_A, 0, 0, 100, 100),
        cell(V1, OBS_A, 0, 0, 100, 100),
        cell(M2, VDD, 0, -20, 100, 120),
    ];
    assert_eq!(
        check_all(&t, &short_pin),
        [(
            "DRC0007".to_owned(),
            Rule::Enclosure,
            M2,
            rect(0, 0, 100, 100),
            [Some(OBS_A), None]
        )]
    );
}

#[test]
fn an_obstruction_cut_on_the_metal_of_two_nets_is_enclosed_by_neither() {
    let t = enclosed();
    // The cut joins the metal of two nets, so it is part of no one net: only the obstruction's
    // own metal encloses it, and there is none.
    let s = [
        cell(V1, OBS_A, 0, 0, 100, 100),
        cell(M1, VSS, 0, 0, 100, 100),
        cell(M2, VDD, 0, -50, 100, 150),
    ];
    let cut = rect(0, 0, 100, 100);
    assert_eq!(
        check_all(&t, &s),
        [
            (
                "DRC0007".to_owned(),
                Rule::Enclosure,
                M1,
                cut,
                [Some(OBS_A), None]
            ),
            (
                "DRC0007".to_owned(),
                Rule::Enclosure,
                M2,
                cut,
                [Some(OBS_A), None]
            ),
        ]
    );
}

#[test]
fn a_via_enclosed_only_by_another_nets_metal_breaks_the_enclosure() {
    let t = enclosed();
    let s = [
        wire(V1, 3, 0, 0, 100, 100),
        wire(M1, 3, 0, 0, 100, 100),
        cell(M2, VDD, 0, -50, 100, 150),
    ];
    assert_eq!(
        check_all(&t, &s),
        [(
            "DRC0007".to_owned(),
            Rule::Enclosure,
            M2,
            rect(0, 0, 100, 100),
            [Some(Owner::Net(3)), None]
        )]
    );
}

#[test]
fn equal_cuts_of_two_cells_on_one_supply_are_one_cut() {
    let t = tech(0, |_| {});
    // Two cells in flipped rows put the same rail cut on the same place; both land on the rail.
    let s = [
        cell(V1, OBS_A, 0, 0, 100, 100),
        cell(V1, OBS_B, 0, 0, 100, 100),
        cell(M2, VDD, -500, -50, 500, 150),
    ];
    assert_eq!(check_all(&t, &s), []);
}

#[test]
fn equal_cuts_of_two_cells_on_two_nets_are_a_cut_short() {
    let t = tech(0, |_| {});
    // The cuts land on the metal of two nets: they belong to no one net and stay a short.
    let s = [
        cell(V1, OBS_A, 0, 0, 100, 100),
        cell(V1, OBS_B, 0, 0, 100, 100),
        cell(M1, VSS, -500, 0, 500, 100),
        cell(M2, VDD, 0, -500, 100, 500),
    ];
    assert_eq!(
        check_all(&t, &s),
        [(
            "DRC0002".to_owned(),
            Rule::CutShort,
            V1,
            rect(0, 0, 100, 100),
            [Some(OBS_A), Some(OBS_B)]
        )]
    );
}

#[test]
fn equal_cuts_of_two_signal_nets_are_a_cut_short() {
    let t = tech(0, |_| {});
    let s = [wire(V1, 3, 0, 0, 100, 100), wire(V1, 4, 0, 0, 100, 100)];
    assert_eq!(
        check_all(&t, &s),
        [(
            "DRC0002".to_owned(),
            Rule::CutShort,
            V1,
            rect(0, 0, 100, 100),
            [Some(Owner::Net(3)), Some(Owner::Net(4))]
        )]
    );
}

#[test]
fn a_neck_of_cell_shapes_alone_is_not_non_sufficient_metal() {
    let t = tech(0, |_| {});
    let pin = Owner::Pin(5, 0);
    // The neck of `a_small_overlap_of_one_net_is_non_sufficient_metal`, as a pin of a cell.
    let s = [
        cell(M1, pin, 0, 0, 1000, 100),
        cell(M1, pin, 990, 90, 2000, 190),
    ];
    assert_eq!(check_all(&t, &s), []);
    // Wiring at the neck makes it the router's: it is checked.
    let wired = [
        cell(M1, VDD, 0, 0, 1000, 100),
        wire(M1, 1, 990, 90, 2000, 190),
    ];
    assert_eq!(
        check_all(&t, &wired),
        [(
            "DRC0012".to_owned(),
            Rule::NsMetal,
            M1,
            rect(990, 90, 1000, 100),
            [Some(VDD), None]
        )]
    );
}

#[test]
fn metal_of_a_net_on_an_obstruction_is_a_short_and_on_a_pin_of_the_net_it_is_not() {
    let t = tech(0, |_| {});
    let obs = cell(M1, OBS_A, 1000, 0, 1170, 330);
    // The pad of a net lands in an isolated obstruction: the obstruction is no net's metal.
    let pad = wire(M1, 3, 1000, 100, 1170, 270);
    let got = check_all(&t, &[obs, pad]);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!((got[0].0.as_str(), got[0].1), ("DRC0001", Rule::Short));
    assert_eq!(got[0].2, M1);
    assert_eq!(got[0].3, rect(1000, 100, 1170, 270));
    assert_eq!(got[0].4, [Some(Owner::Net(3)), Some(OBS_A)]);
    // The same rectangle as a pin of the net it lands on is no short.
    let pin = cell(M1, Owner::Net(3), 1000, 0, 1170, 330);
    assert_eq!(check_all(&t, &[pin, pad]), []);
}
