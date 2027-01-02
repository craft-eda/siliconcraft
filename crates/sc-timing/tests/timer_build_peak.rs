//! The memory the build of a timer holds beyond the timer (needs `SC_SKY130_HD`): the graph
//! input and the scratch of the build are gone when the build returns. It does not look at
//! the peak inside the build.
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
use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
use sc_timing::{Timer, TimingKnobs, WireKnobs};

#[global_allocator]
static ALLOC: Live = Live::new();

/// A chain of `n` inverters between an input and an output port.
fn chain(n: usize) -> Db {
    let libs = common::sky130();
    let inv = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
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
        "t.sdc", "default",
        common::sdc(
            "create_clock -name c -period 1000\nset_input_delay 0 -clock c [get_ports i]\nset_output_delay 0 -clock c [get_ports o]\n",
            "t.sdc",
        ),
    )
    .unwrap();
    let _ = t.commit("design");
    db
}

#[test]
fn the_build_of_a_timer_holds_no_input_beyond_the_build() {
    let n = 20_000;
    let db = chain(n);
    let knobs = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    };
    ALLOC.start();
    let base = ALLOC.live();
    ALLOC.reset_peak();
    let snap = db.snapshot();
    let (timer, _) = Timer::from_db(
        &db,
        &craft_db::DesignPlacement::of(db.id(), &snap),
        &mut sc_timing::Estimator::new(),
        &knobs,
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    let during = ALLOC.peak() - base;
    let kept = ALLOC.live() - base;
    ALLOC.stop();
    let pins = 2 * n + 2;
    let extra = (during - kept) / pins.cast_signed();
    println!("build: peak {during} bytes, kept {kept} bytes, {extra} transient bytes per pin");
    drop(timer);
    assert!(extra <= 12, "{extra} transient bytes per pin");
}
