//! The network: Elmore delays by hand, the timing of an inverter chain against the table of
//! each size, the loop code.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test code"
)]

use sc_size::fit::Grid;
use sc_size::network::{Cell, NONE, Net, Network, Pin, Source, Wire};
use sc_size::{Group, Model};

use crate::common::{by_names, members, sky130};

#[test]
fn elmore_of_a_tree_with_two_sinks_by_hand() {
    // Root 0; node 1 (r 2, c 3); node 2 below 1 (r 4, c 5). Sink A at node 1 with 1 fF, sink B
    // at node 2 with 2 fF. Subtree capacitance: node 2 is 7, node 1 is 3 + 1 + 7 = 11.
    let w = Wire {
        parent: vec![0, 0, 1],
        r: vec![0.0, 2.0, 4.0],
        c: vec![0.0, 3.0, 5.0],
        node: vec![0, 1, 2],
    };
    let (total, d) = w.elmore(&[1.0, 2.0]);
    assert!((total - 11.0).abs() < 1e-12, "{total}");
    assert!((d[0] - 22.0).abs() < 1e-12, "{d:?}");
    assert!((d[1] - 50.0).abs() < 1e-12, "{d:?}");
    // A lumped wire has no delay and its capacitance in the total.
    let (t, d) = Wire::lumped(4.0, 2).elmore(&[1.0, 1.0]);
    assert!((t - 6.0).abs() < 1e-12 && d == vec![0.0, 0.0]);
}

/// Port -> inv -> inv -> inv -> port, each inverter of the group `inv_1 inv_2 inv_4`, wires
/// lumped to `wire_ff` and a load of `load_ff` at the end.
fn chain(sizes: [u32; 3], wire_ff: f64, load_ff: f64) -> (Network, Vec<u32>) {
    let ms = by_names(&["inv_1", "inv_2", "inv_4"]);
    let dm = sky130().libs[0].library.design_rules.max_transition_ps;
    let g = Group::build(&members(&ms), dm).unwrap();
    let a_in = ms[0].1.pins.iter().position(|p| p.name == "A").unwrap();
    let y = ms[0].1.pins.iter().position(|p| p.name == "Y").unwrap();
    let mut pins = vec![Pin {
        cell: NONE,
        pin: 0,
        port_load_ff: 0.0,
    }];
    let mut cells = Vec::new();
    let mut nets = Vec::new();
    let mut prev = 0_u32;
    for (i, &sz) in sizes.iter().enumerate() {
        let mut cp = vec![NONE; ms[0].1.pins.len()];
        let pa = pins.len() as u32;
        pins.push(Pin {
            cell: i as u32,
            pin: a_in as u16,
            port_load_ff: 0.0,
        });
        let py = pins.len() as u32;
        pins.push(Pin {
            cell: i as u32,
            pin: y as u16,
            port_load_ff: 0.0,
        });
        cp[a_in] = pa;
        cp[y] = py;
        cells.push(Cell {
            group: 0,
            size: sz,
            pins: cp,
        });
        nets.push(Net {
            driver: prev,
            sinks: vec![pa],
            wire: Wire::lumped(wire_ff, 1),
        });
        prev = py;
    }
    let out = pins.len() as u32;
    pins.push(Pin {
        cell: NONE,
        pin: 0,
        port_load_ff: load_ff,
    });
    nets.push(Net {
        driver: prev,
        sinks: vec![out],
        wire: Wire::lumped(wire_ff, 1),
    });
    let n = Network {
        groups: vec![g],
        cells,
        pins,
        nets,
        sources: vec![Source {
            pin: 0,
            arrival: [0.0, 0.0],
            slew: [20.0, 20.0],
        }],
    };
    (n, sizes.to_vec())
}

/// The arrival at the end of the chain by the table of each size itself (bilinear, the lookup of
/// the timer inside the table).
fn own_arrival(sizes: &[u32], wire_ff: f64, load_ff: f64) -> [f64; 2] {
    let ms = by_names(&["inv_1", "inv_2", "inv_4"]);
    let mut arr = [0.0_f64; 2];
    let mut slew = [20.0_f64; 2];
    for (i, &sz) in sizes.iter().enumerate() {
        let m = ms[sz as usize].1;
        let load = if i + 1 < sizes.len() {
            let nx = ms[sizes[i + 1] as usize].1;
            let a = nx.pins.iter().find(|p| p.name == "A").unwrap().cap_ff;
            wire_ff + a
        } else {
            wire_ff + load_ff
        };
        let arc = m
            .arcs
            .iter()
            .find(|a| {
                a.kind == craft_db::library::ArcKind::Combinational && a.tables.cell_rise.is_some()
            })
            .unwrap();
        let t = &arc.tables;
        let at = |tab: &Option<craft_db::library::Table>, s: f64| {
            Grid::of(tab.as_ref().unwrap()).unwrap().at(s, load)
        };
        // An inverter: output rise from input fall and the reverse.
        let mut na = [0.0; 2];
        let mut ns = [0.0; 2];
        for ro in 0..2 {
            let ie = 1 - ro;
            let (d, sl) = if ro == 0 {
                (&t.cell_rise, &t.rise_transition)
            } else {
                (&t.cell_fall, &t.fall_transition)
            };
            na[ro] = arr[ie] + at(d, slew[ie]);
            ns[ro] = at(sl, slew[ie]);
        }
        arr = na;
        slew = ns;
    }
    arr
}

#[test]
fn the_envelope_chain_is_below_the_fitted_chain_for_every_sizing() {
    let (wire, load) = (2.0, 10.0);
    for a in 0..3 {
        for b in 0..3 {
            for c in 0..3 {
                let (n, sizes) = chain([a, b, c], wire, load);
                let t = n.time(Model::Env, &sizes).unwrap();
                let end = t.arrival[n.pins.len() - 1];
                let own = own_arrival(&sizes, wire, load);
                for e in 0..2 {
                    assert!(end[e] > 0.0, "{end:?}");
                    assert!(
                        end[e] <= own[e] + 1e-6,
                        "sizes {sizes:?} edge {e}: model {} above table {}",
                        end[e],
                        own[e]
                    );
                }
            }
        }
    }
    // Not vacuous: the chain has delay, and the minorant is not far from the tables.
    let (n, sizes) = chain([0, 1, 2], wire, load);
    let end = n.time(Model::Env, &sizes).unwrap().arrival[n.pins.len() - 1];
    let own = own_arrival(&sizes, wire, load);
    assert!(end[0] > 0.5 * own[0], "{end:?} {own:?}");
}

#[test]
fn a_bigger_load_slows_the_chain_and_a_bigger_last_stage_speeds_it_up() {
    let (n, s) = chain([0, 0, 0], 2.0, 10.0);
    let slow = n.time(Model::Ls, &s).unwrap().arrival[n.pins.len() - 1];
    let (n2, s2) = chain([0, 0, 0], 2.0, 40.0);
    let slower = n2.time(Model::Ls, &s2).unwrap().arrival[n2.pins.len() - 1];
    assert!(slower[0] > slow[0] && slower[1] > slow[1]);
    let (n3, s3) = chain([0, 1, 2], 2.0, 40.0);
    let fast = n3.time(Model::Ls, &s3).unwrap().arrival[n3.pins.len() - 1];
    assert!(fast[0] < slower[0], "{fast:?} {slower:?}");
}

#[test]
fn a_loop_has_its_code_and_no_timing() {
    let (mut n, s) = chain([0, 0, 0], 1.0, 1.0);
    // Net 3 drives the last pin from the input of the first inverter: close the loop.
    let first_in = n.cells[0]
        .pins
        .iter()
        .copied()
        .find(|&p| p != NONE)
        .unwrap();
    let last_out = n.nets.last().unwrap().driver;
    n.nets.push(Net {
        driver: last_out,
        sinks: vec![first_in],
        wire: Wire::lumped(0.0, 1),
    });
    let e = n.time(Model::Env, &s).unwrap_err();
    assert_eq!(*e.code(), sc_size::codes::TIMING_LOOP);
}
