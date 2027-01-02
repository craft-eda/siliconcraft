//! A block instance as one cell without arcs in the timer of the top (needs `SC_SKY130_HD`).
//!
//! The top is `a -> u0 -> r0/D` and `r0/Q -> b1 -> b2 -> y`, with `b1` and `b2` instances of
//! the block `blk` (one buffer inside). The path to `r0/D` does not cross a block, so its
//! numbers are those of the same design without the blocks. The blocks are cut: their contents
//! are not in the graph and the outputs of `b1` and `b2` carry no arrival.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a, b, r, t, u, y are ports, instances and the timer"
)]

use crate::{Committed, common};

use craft_core::geom::{Orient, Point};
use craft_db::{Db, HierRecord, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
use sc_timing::{El, Scenario, Timer, TimingKnobs, WireKnobs};

const SC: Scenario = Scenario(0);

const SDC: &str = "create_clock -name clk -period 10 [get_ports clk]\n\
                   set_input_delay 1 -clock clk [get_ports a]\n\
                   set_output_delay 1 -clock clk [get_ports y]\n";

/// The design; `blocks` adds the two instances of `blk` (and marks it as a block when `mark`).
fn design(blocks: bool, mark: bool) -> Db {
    let libs = common::sky130();
    let cell = |n: &str| libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    let blk = t.add_module("blk");
    t.set_top(Some(top)).unwrap();
    let net = |t: &mut craft_db::Txn<'_>, n: &str| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
    let nets: Vec<_> = ["clk", "a", "n0", "q0", "m", "yn"]
        .iter()
        .map(|n| net(&mut t, n))
        .collect();
    for (name, dir, n) in [
        ("clk", PortDir::Input, 0),
        ("a", PortDir::Input, 1),
        ("y", PortDir::Output, 5),
    ] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(nets[n])).unwrap();
    }
    // Inside the block: i -> buffer -> o.
    let (bi, bo) = (
        t.add_net(craft_db::ROOT_SCOPE, "i", blk).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "o", blk).unwrap(),
    );
    for (name, dir, n) in [("i", PortDir::Input, bi), ("o", PortDir::Output, bo)] {
        let p = t.add_port(blk, name, None, dir).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    }
    let leaf = |t: &mut craft_db::Txn<'_>,
                m,
                name: &str,
                c: &str,
                pins: &[(&str, craft_core::id::NetId)]| {
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, name, m, MasterRef::LibCell(cell(c)))
            .unwrap();
        for (p, n) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(*n)).unwrap();
        }
        if m == top {
            t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
                .unwrap();
        }
    };
    leaf(&mut t, blk, "g", "buf_1", &[("A", bi), ("X", bo)]);
    leaf(
        &mut t,
        top,
        "u0",
        "buf_1",
        &[("A", nets[1]), ("X", nets[2])],
    );
    leaf(
        &mut t,
        top,
        "r0",
        "dfxtp_1",
        &[("CLK", nets[0]), ("D", nets[2]), ("Q", nets[3])],
    );
    if blocks {
        for (name, i, o) in [("b1", nets[3], nets[4]), ("b2", nets[4], nets[5])] {
            let u = t
                .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::Module(blk))
                .unwrap();
            for (p, n) in [("i", i), ("o", o)] {
                let pin = t.add_pin(u, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
            }
        }
    }
    if mark {
        t.set_extension(std::sync::Arc::new(HierRecord::default().with_block("blk")))
            .unwrap();
    }
    t.add_constraints("t.sdc", "default", common::sdc(SDC, "t.sdc"))
        .unwrap();
    let _ = t.commit("design");
    db
}

fn knobs() -> TimingKnobs {
    TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    }
}

fn cut_timer(db: &Db) -> Timer {
    let (mut t, _) = Timer::new_cut_blocks(
        &db.snapshot(),
        &knobs(),
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&Job::new(None)).unwrap();
    t
}

fn plain_timer(db: &Db) -> Timer {
    let (mut t, _) = Timer::new(
        &db.snapshot(),
        &knobs(),
        &WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&Job::new(None)).unwrap();
    t
}

fn slack(t: &mut Timer, pin: &str) -> Option<f64> {
    let v = t.vertex(pin).unwrap_or_else(|| panic!("no pin {pin}"));
    t.slack(v, SC, El::Late).unwrap().map(|s| s[0].min(s[1]))
}

fn tags(t: &mut Timer, pin: &str) -> usize {
    let v = t.vertex(pin).unwrap_or_else(|| panic!("no pin {pin}"));
    t.arrival(v, SC).unwrap().len()
}

/// Without the opt-in a block used twice is `DB0225`, as before.
#[test]
fn a_shared_block_is_db0225_without_the_opt_in() {
    let db = design(true, true);
    let e = Timer::new(
        &db.snapshot(),
        &knobs(),
        &WireKnobs::default(),
        &Job::new(None),
    )
    .err()
    .unwrap();
    assert_eq!(e.code().as_str(), "DB0225", "{}", e.message);
}

/// The path that crosses no block has the slack of the same design without the blocks, and
/// that slack is worked out by hand from the arrival at the port.
#[test]
fn a_path_beside_the_cut_blocks_keeps_its_slack() {
    let reference = design(false, false);
    let mut want = plain_timer(&reference);
    let mut got = cut_timer(&design(true, true));
    let s = slack(&mut got, "r0/D").unwrap();
    assert_eq!(s.to_bits(), slack(&mut want, "r0/D").unwrap().to_bits());
    // The period is 10 ns and the data arrives at 1 ns (the input delay) plus the buffer: the
    // slack is 10 ns less the arrival and the setup time (pinned value).
    assert_eq!(s, 8_826.426_318_523_565, "{s}");
    let v = got.vertex("a").unwrap();
    let a = got.arrival(v, SC).unwrap();
    assert!((a[0].1[El::Late.idx()][0] - 1_000.0).abs() < 1e-9, "{a:?}");
}

/// The block outputs are untimed start points: no arrival, no slack at the output port; the
/// block inputs have the arrival from the register and no slack (no check at the cell). The
/// contents of the block are not in the graph.
#[test]
fn the_cut_blocks_have_no_contents_and_untimed_outputs() {
    let db = design(true, true);
    let mut t = cut_timer(&db);
    assert!(t.vertex("b1/g/A").is_none() && t.vertex("b2/g/X").is_none());
    assert_eq!(tags(&mut t, "b1/i"), 1);
    assert_eq!(slack(&mut t, "b1/i"), None);
    assert_eq!(tags(&mut t, "b1/o"), 0);
    assert_eq!(tags(&mut t, "b2/i"), 0);
    assert_eq!(tags(&mut t, "y"), 0);
    assert_eq!(slack(&mut t, "y"), None);
}

/// The block input pins add no load: a note counts them (`TIM0827`), one for each input pin of
/// the two instances, and a design without a block has none.
#[test]
fn the_block_input_pins_without_load_are_a_note() {
    let note = |db: &Db| {
        let (_, notes) = Timer::new_cut_blocks(
            &db.snapshot(),
            &knobs(),
            &WireKnobs::default(),
            &Job::new(None),
        )
        .unwrap();
        notes
            .into_iter()
            .filter(|d| d.code().as_str() == "TIM0827")
            .map(|d| d.message)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        note(&design(true, true)),
        ["2 block input pins add no load to their nets"]
    );
    assert_eq!(note(&design(false, true)), Vec::<String>::new());
}

/// A rebuild of a cut timer keeps the mode, also for the timer that a rebuild made: after two
/// changes of the constraints (each builds the timer again) a block is still one cell without
/// contents, and the shared block is no `DB0225`.
#[test]
fn a_rebuild_keeps_the_blocks_cut() {
    let mut db = design(true, true);
    let mut t = cut_timer(&db);
    let before = slack(&mut t, "r0/D").unwrap();
    for (n, delay) in [(1, 2), (2, 3)] {
        let mut x = db.begin();
        let name = format!("e{n}.sdc");
        x.add_constraints(
            &name,
            "default",
            common::sdc(
                &format!("set_input_delay {delay} -clock clk [get_ports a]\n"),
                &name,
            ),
        )
        .unwrap();
        let _ = x.commit("delay");
        t.sync_db(&db, &Job::new(None)).unwrap();
        assert_eq!(t.incr_stats().rebuilds, n);
        t.update(&Job::new(None)).unwrap();
        assert!(t.vertex("b1/g/A").is_none() && t.vertex("b2/g/X").is_none());
        assert_eq!(tags(&mut t, "b1/i"), 1);
        assert_eq!(tags(&mut t, "b1/o"), 0);
        // The later input delay is 1 ns more each time: the slack is 1 ns less.
        let after = slack(&mut t, "r0/D").unwrap();
        assert_eq!(
            (before - after).to_bits(),
            (f64::from(u32::try_from(n).unwrap()) * 1_000.0).to_bits(),
            "{before} {after}"
        );
    }
}
