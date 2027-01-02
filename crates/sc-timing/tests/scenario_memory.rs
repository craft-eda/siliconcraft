//! The memory of a timer with two scenarios minus that of one scenario is the values of the
//! second scenario (and the packed library of its corner, when it has one of its own); the
//! graph, the levels and the constraint structure are not copied (needs `SC_SKY130_HD`).
//!
//! Own process: global allocation accounting.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "a test fixture"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

#[path = "it/common/mod.rs"]
mod common;

use craft_alloc_probe::Live;
use craft_core::geom::{Orient, Point};
use craft_db::{Db, MasterRef, PlaceStatus, PortDir, ScenarioDef};
use craft_kernel::Job;
use sc_timing::{El, Scenario, Timer, TimingKnobs, WireKnobs};

#[global_allocator]
static ALLOC: Live = Live::new();

/// A chain of `n` inverters between an input and an output port, with the corner `tt` and a
/// second corner `b` of the same libraries, and the scenarios `scenarios`.
fn chain(n: usize, scenarios: &[(&str, &str)]) -> Db {
    let libs = common::sky130();
    let inv = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let mut second = libs.clone();
    "b".clone_into(&mut second.corner);
    t.add_corner("b", "b", second).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let nets: Vec<_> = (0..=n)
        .map(|k| {
            t.add_net(craft_db::ROOT_SCOPE, &format!("n{k}"), top)
                .unwrap()
        })
        .collect();
    for (name, dir, net) in [
        ("i", PortDir::Input, nets[0]),
        ("o", PortDir::Output, nets[n]),
    ] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    for k in 0..n {
        let u = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("u{k}"),
                top,
                MasterRef::LibCell(inv),
            )
            .unwrap();
        for (pn, net) in [("A", nets[k]), ("Y", nets[k + 1])] {
            let pin = t.add_pin(u, pn).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        t.place(u, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
    t.add_constraints(
        "t.sdc",
        "default",
        common::sdc(
            "create_clock -name c -period 1000\nset_input_delay 0 -clock c [get_ports i]\nset_output_delay 0 -clock c [get_ports o]\n",
            "t.sdc",
        ),
    )
    .unwrap();
    if !scenarios.is_empty() {
        t.set_scenarios(
            scenarios
                .iter()
                .enumerate()
                .map(|(i, (_, corner))| ScenarioDef {
                    name: format!("s{i}"),
                    corner: (*corner).to_owned(),
                    mode: "default".to_owned(),
                    setup: true,
                    hold: true,
                })
                .collect(),
        )
        .unwrap();
    }
    let _ = t.commit("design");
    db
}

/// The bytes the timer of `db` keeps after every scenario has been read.
fn kept(db: &Db) -> (usize, usize) {
    let knobs = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    };
    ALLOC.start();
    let base = ALLOC.live();
    let snap = db.snapshot();
    let (mut timer, _) = Timer::from_db(
        db,
        &craft_db::DesignPlacement::of(db.id(), &snap),
        &mut sc_timing::Estimator::new(),
        &knobs,
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    for el in El::ALL {
        timer.endpoint_slacks(Scenario::WORST, el).unwrap();
        timer.wns_tns(Scenario::WORST, el).unwrap();
    }
    let live = ALLOC.live() - base;
    // The arrays of scenario 0, by capacity: what one more scenario holds as values.
    let v = timer.values(sc_timing::Scenario(0)).unwrap();
    let values = 8 * (v.arrival.capacity() + v.required.capacity() + v.slew.capacity())
        + 4 * (v.tag_lo.capacity() + v.tag_hi.capacity())
        + 4 * v.tag_slots.capacity();
    drop(timer);
    ALLOC.stop();
    (live.cast_unsigned(), values)
}

#[test]
fn a_second_scenario_adds_its_values_only() {
    let n = 5_000;
    // The first timer of the process loads the static tables the later ones share.
    let _ = kept(&chain(n, &[]));
    let (one, values) = kept(&chain(n, &[]));
    let (same, _) = kept(&chain(n, &[("a", "tt"), ("b", "tt")]));
    let (two, _) = kept(&chain(n, &[("a", "tt"), ("b", "b")]));
    println!(
        "inverter chain of {n}: 1 scenario {one} bytes (values {values}); \
         2 scenarios in one corner {same} bytes, +{}; 2 corners {two} bytes, +{}",
        same - one,
        two - one
    );
    // One more scenario of the same corner adds about the values of one: the arrays of the
    // values, the arc delays, the loads and the tags (the arc delays and the loads are a few
    // words per arc and net); the graph is not copied.
    let extra = same - one;
    assert!(extra >= values, "{extra} < the value arrays {values}");
    assert!(
        extra < one / 2 + values,
        "{extra} bytes is a copy of the graph"
    );
    // The second corner adds its packed library on top.
    assert!(two > same);
}
