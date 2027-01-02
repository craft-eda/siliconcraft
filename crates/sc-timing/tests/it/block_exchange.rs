//! Block port times exchanged through the cut points (needs `SC_SKY130_HD`).
//!
//! The block `blk` has `i -> g1 -> o`, `i -> rb/D`, `rb/Q -> g2 -> q`, and `j -> g3 -> k`,
//! `j -> rj/D`, with `clk` on both registers. The top has, for each instance `bN`, a register
//! `r0_bN` that drives `i`, registers `r1_bN` and `r2_bN` that capture `o` and `q`, and the
//! port `c` (no input delay) on `j` and `z2_bN` (no output delay) on `k`. The reference is the
//! same design timed through its hierarchy in one timer (a single instance of the block).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a, b, r, t, u, y are ports, instances and the timer"
)]

use std::cell::Cell;
use std::fmt::Write as _;
use std::sync::Arc;

use crate::common;

use craft_core::geom::Rect;
use craft_core::geom::{Orient, Point};
use craft_core::id::NetId;
use craft_core::names::NameLookup as _;
use craft_db::{Db, HierRecord, MasterRef, PlaceStatus, PortDir, Txn};
use craft_kernel::{Job, run_at};
use sc_timing::{
    Boundary, El, MAX_ROUNDS, PortTimes, Scenario, Seeding, Timer, TimingKnobs, WireKnobs,
    exchange_rounds,
};

pub(crate) const SC: Scenario = Scenario(0);

thread_local! {
    /// The gain regime of the synthesis steps: delays from the gain mode, no wire, and no cell
    /// has a position (a design with positions is read in the placed regime).
    pub(crate) static GAIN: Cell<bool> = const { Cell::new(false) };
}

thread_local! {
    /// The block takes its clock from its own port `ck2` of the top, not from `clk`.
    pub(crate) static BLOCK_CLK: Cell<bool> = const { Cell::new(false) };
    /// The data input `j` of the instance `b2` is on its own port `c2`, not on `c`.
    pub(crate) static SPLIT_J: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn gain() -> bool {
    GAIN.with(Cell::get)
}

pub(crate) fn knobs() -> TimingKnobs {
    TimingKnobs {
        delay_calc: if gain() { "gain" } else { "correlate" }.to_owned(),
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    }
}

pub(crate) fn leaf(
    t: &mut Txn<'_>,
    m: craft_core::id::ModuleId,
    name: &str,
    cell: &str,
    pins: &[(&str, NetId)],
) {
    let libs = common::sky130();
    let id = libs.cell(&format!("sky130_fd_sc_hd__{cell}")).unwrap();
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, m, MasterRef::LibCell(id))
        .unwrap();
    for (p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(*n)).unwrap();
    }
    place(t, i);
}

pub(crate) fn place(t: &mut Txn<'_>, i: craft_core::id::InstId) {
    if !gain() {
        t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    }
}

pub(crate) fn net(t: &mut Txn<'_>, m: craft_core::id::ModuleId, n: &str) -> NetId {
    t.add_net(craft_db::ROOT_SCOPE, n, m).unwrap()
}

pub(crate) fn port(
    t: &mut Txn<'_>,
    m: craft_core::id::ModuleId,
    name: &str,
    dir: PortDir,
    n: NetId,
) {
    let p = t.add_port(m, name, None, dir).unwrap();
    t.connect_port(p, Some(n)).unwrap();
}

/// The contents of the block in module `blk`.
pub(crate) fn add_block(t: &mut Txn<'_>, blk: craft_core::id::ModuleId) {
    let n: Vec<NetId> = ["clk", "i", "o", "q", "j", "k", "bq", "jq"]
        .iter()
        .map(|x| net(t, blk, x))
        .collect();
    for (k, (name, dir)) in [
        ("clk", PortDir::Input),
        ("i", PortDir::Input),
        ("o", PortDir::Output),
        ("q", PortDir::Output),
        ("j", PortDir::Input),
        ("k", PortDir::Output),
    ]
    .into_iter()
    .enumerate()
    {
        port(t, blk, name, dir, n[k]);
    }
    leaf(t, blk, "g1", "buf_1", &[("A", n[1]), ("X", n[2])]);
    leaf(
        t,
        blk,
        "rb",
        "dfxtp_1",
        &[("CLK", n[0]), ("D", n[1]), ("Q", n[6])],
    );
    leaf(t, blk, "g2", "buf_1", &[("A", n[6]), ("X", n[3])]);
    leaf(
        t,
        blk,
        "rj",
        "dfxtp_1",
        &[("CLK", n[0]), ("D", n[4]), ("Q", n[7])],
    );
    leaf(t, blk, "g3", "buf_1", &[("A", n[4]), ("X", n[5])]);
}

pub(crate) const BLOCK_SDC: &str = "create_clock -name clk -period 10 [get_ports clk]\n";

/// The block alone, as a design whose top is the block, with the clock table `sdc`.
pub(crate) fn block_db(sdc: &str) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let blk = t.add_module("blk");
    t.set_top(Some(blk)).unwrap();
    add_block(&mut t, blk);
    t.add_constraints("b.sdc", "default", common::sdc(sdc, "b.sdc"))
        .unwrap();
    let _ = t.commit("block");
    db
}

/// The top with one instance of the block for each `(name, extra)`; `extra` hangs a buffer on the
/// net that drives the block input (more load, a later and slower arrival). `sdc` is added.
pub(crate) fn top_db(insts: &[(&str, bool)], sdc: &str) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let top = t.add_module("top");
    let blk = t.add_module("blk");
    t.set_top(Some(top)).unwrap();
    add_block(&mut t, blk);
    let clk = net(&mut t, top, "clk");
    top_port(&mut t, top, "clk", PortDir::Input, clk);
    let c = net(&mut t, top, "c");
    top_port(&mut t, top, "c", PortDir::Input, c);
    let mut text = String::from("create_clock -name clk -period 10 [get_ports clk]\n");
    let blk_clk = if BLOCK_CLK.with(Cell::get) {
        let k = net(&mut t, top, "ck2");
        top_port(&mut t, top, "ck2", PortDir::Input, k);
        k
    } else {
        clk
    };
    for &(n, extra) in insts {
        let jn = if SPLIT_J.with(Cell::get) && n == "b2" {
            let j = net(&mut t, top, "c2");
            top_port(&mut t, top, "c2", PortDir::Input, j);
            j
        } else {
            c
        };
        let nm = |s: &str| format!("{s}_{n}");
        let (d, qn, o, qq, y, z, k) = (
            net(&mut t, top, &nm("d")),
            net(&mut t, top, &nm("q")),
            net(&mut t, top, &nm("o")),
            net(&mut t, top, &nm("qq")),
            net(&mut t, top, &nm("y")),
            net(&mut t, top, &nm("z")),
            net(&mut t, top, &nm("k")),
        );
        for (name, dir, x) in [
            ("d", PortDir::Input, d),
            ("y", PortDir::Output, y),
            ("z", PortDir::Output, z),
            ("z2", PortDir::Output, k),
        ] {
            top_port(&mut t, top, &nm(name), dir, x);
        }
        leaf(
            &mut t,
            top,
            &nm("r0"),
            "dfxtp_1",
            &[("CLK", clk), ("D", d), ("Q", qn)],
        );
        if extra {
            let xn = net(&mut t, top, &nm("xn"));
            leaf(&mut t, top, &nm("x"), "buf_4", &[("A", qn), ("X", xn)]);
        }
        let u = t
            .add_inst(craft_db::ROOT_SCOPE, n, top, MasterRef::Module(blk))
            .unwrap();
        for (p, x) in [
            ("clk", blk_clk),
            ("i", qn),
            ("o", o),
            ("q", qq),
            ("j", jn),
            ("k", k),
        ] {
            let pin = t.add_pin(u, p).unwrap();
            t.connect(pin, Some(x)).unwrap();
        }
        place(&mut t, u);
        leaf(
            &mut t,
            top,
            &nm("r1"),
            "dfxtp_1",
            &[("CLK", clk), ("D", o), ("Q", y)],
        );
        leaf(
            &mut t,
            top,
            &nm("r2"),
            "dfxtp_1",
            &[("CLK", clk), ("D", qq), ("Q", z)],
        );
        write!(
            text,
            "set_input_delay 1 -clock clk [get_ports d_{n}]\n\
             set_output_delay 1 -clock clk [get_ports y_{n}]\n\
             set_output_delay 1 -clock clk [get_ports z_{n}]\n"
        )
        .unwrap();
    }
    text.push_str(sdc);
    t.set_extension(Arc::new(HierRecord::default().with_block("blk")))
        .unwrap();
    t.add_constraints("t.sdc", "default", common::sdc(&text, "t.sdc"))
        .unwrap();
    let _ = t.commit("top");
    db
}

/// Two instances of the block in a chain: `r0 -> b1 (i -> o) -> x -> b2 (i -> o) -> r1`. With
/// `unique` the second instance is a module of its own (a copy of the block), so that the design
/// can be timed flat; without it both are instances of `blk`.
pub(crate) fn chain_db(unique: bool, sdc: &str) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let top = t.add_module("top");
    let blk = t.add_module("blk");
    t.set_top(Some(top)).unwrap();
    add_block(&mut t, blk);
    let blk2 = if unique {
        let m = t.add_module("blk2");
        add_block(&mut t, m);
        m
    } else {
        blk
    };
    let clk = net(&mut t, top, "clk");
    top_port(&mut t, top, "clk", PortDir::Input, clk);
    let c = net(&mut t, top, "c");
    top_port(&mut t, top, "c", PortDir::Input, c);
    let d = net(&mut t, top, "d");
    top_port(&mut t, top, "d", PortDir::Input, d);
    let y = net(&mut t, top, "y");
    top_port(&mut t, top, "y", PortDir::Output, y);
    let n: Vec<NetId> = ["n0", "n1", "n2", "n3", "q1", "q2", "k1", "k2"]
        .iter()
        .map(|x| net(&mut t, top, x))
        .collect();
    leaf(
        &mut t,
        top,
        "r0",
        "dfxtp_1",
        &[("CLK", clk), ("D", d), ("Q", n[0])],
    );
    leaf(&mut t, top, "x", "buf_1", &[("A", n[1]), ("X", n[2])]);
    leaf(
        &mut t,
        top,
        "r1",
        "dfxtp_1",
        &[("CLK", clk), ("D", n[3]), ("Q", y)],
    );
    for (name, m, i, o, q, k) in [
        ("b1", blk, n[0], n[1], n[4], n[6]),
        ("b2", blk2, n[2], n[3], n[5], n[7]),
    ] {
        let u = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::Module(m))
            .unwrap();
        for (p, x) in [
            ("clk", clk),
            ("i", i),
            ("o", o),
            ("q", q),
            ("j", c),
            ("k", k),
        ] {
            let pin = t.add_pin(u, p).unwrap();
            t.connect(pin, Some(x)).unwrap();
        }
        place(&mut t, u);
    }
    t.set_extension(Arc::new(HierRecord::default().with_block("blk")))
        .unwrap();
    let text = format!(
        "create_clock -name clk -period 10 [get_ports clk]\n\
         set_input_delay 1 -clock clk [get_ports d]\n\
         set_output_delay 1 -clock clk [get_ports y]\n{sdc}"
    );
    t.add_constraints("t.sdc", "default", common::sdc(&text, "t.sdc"))
        .unwrap();
    let _ = t.commit("top");
    db
}

pub(crate) fn cut_timer(db: &Db) -> Timer {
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

/// A port of the top with its pin placed, so that a wire model can be built.
pub(crate) fn top_port(
    t: &mut Txn<'_>,
    m: craft_core::id::ModuleId,
    name: &str,
    dir: PortDir,
    n: NetId,
) {
    let p = t.add_port(m, name, None, dir).unwrap();
    t.connect_port(p, Some(n)).unwrap();
    let pin = t.add_io_pin(p).unwrap();
    t.set_io_pin_shape(
        pin,
        None,
        Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
    )
    .unwrap();
    t.place_io_pin(pin, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Placed)
        .unwrap();
}

pub(crate) fn flat_timer(db: &Db) -> Timer {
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

pub(crate) fn seeded(db: &Db, cut: bool, s: Seeding) -> Result<Timer, craft_api::diag::Diagnostic> {
    let snap = db.snapshot();
    let (mut t, _) = Timer::new_seeded(
        &snap,
        &knobs(),
        &WireKnobs::default(),
        &craft_db::DesignPlacement::new(&snap),
        (cut, s),
        &Job::new(None),
    )?;
    t.update(&Job::new(None))?;
    Ok(t)
}

pub(crate) fn slack(t: &mut Timer, pin: &str, el: El) -> Option<f64> {
    let v = t.vertex(pin).unwrap_or_else(|| panic!("no pin {pin}"));
    t.slack(v, SC, el).unwrap().map(|s| s[0].min(s[1]))
}

/// The two sides after the exchange: the top seeded by the block and the block seeded by the
/// top, the notes of the last round and the times the top gave the block first.
struct Exchanged {
    top: Timer,
    block: Timer,
    first: Boundary,
    rounds: usize,
    notes: Vec<(String, String)>,
}

fn exchange_in(
    top: &Db,
    block: &Db,
    max_rounds: usize,
) -> Result<Exchanged, craft_api::diag::Diagnostic> {
    let (first, _) = cut_timer(top).cut_boundary(SC)?;
    let (k, w) = (knobs(), WireKnobs::default());
    let x = exchange_rounds(
        &top.snapshot(),
        &[&block.snapshot()],
        (&k, &w),
        (SC, max_rounds),
        &Job::new(None),
    )?;
    Ok(Exchanged {
        top: x.top,
        block: x.blocks.into_iter().next().unwrap(),
        first,
        rounds: x.rounds,
        notes: x
            .notes
            .into_iter()
            .map(|d| (d.code().as_str().to_owned(), d.message))
            .collect(),
    })
}

fn exchange(top: &Db, block: &Db) -> Result<Exchanged, craft_api::diag::Diagnostic> {
    exchange_in(top, block, MAX_ROUNDS)
}

pub(crate) fn bits(x: Option<f64>) -> Option<u64> {
    x.map(f64::to_bits)
}

/// A block used once: the slacks of the exchange are those of the flat timer bit for bit, for a
/// path from a top register to a block register, from a block register to a top register and
/// through the combinational logic of the block between top registers.
#[test]
fn a_block_used_once_gives_the_flat_slacks() {
    a_block_used_once_gives_the_flat_slacks_in();
}

#[test]
fn a_block_used_once_gives_the_flat_slacks_in_gain() {
    GAIN.with(|g| g.set(true));
    a_block_used_once_gives_the_flat_slacks_in();
}

fn a_block_used_once_gives_the_flat_slacks_in() {
    let top = top_db(&[("b1", false)], "");
    let mut flat = flat_timer(&top);
    let mut x = exchange(&top, &block_db(BLOCK_SDC)).unwrap();
    for el in El::ALL {
        // (i) top register to block register.
        let want = slack(&mut flat, "b1/rb/D", el);
        assert!(want.is_some());
        assert_eq!(
            bits(slack(&mut x.block, "rb/D", el)),
            bits(want),
            "rb/D {el:?}"
        );
        // (ii) block register to top register.
        let want = slack(&mut flat, "r2_b1/D", el);
        assert!(want.is_some());
        assert_eq!(
            bits(slack(&mut x.top, "r2_b1/D", el)),
            bits(want),
            "r2/D {el:?}"
        );
        // (iii) top register through the logic of the block to a top register, and the slack
        // behind the register that the required time of the block reaches.
        let want = slack(&mut flat, "r1_b1/D", el);
        assert!(want.is_some());
        assert_eq!(
            bits(slack(&mut x.top, "r1_b1/D", el)),
            bits(want),
            "r1/D {el:?}"
        );
        let want = slack(&mut flat, "r0_b1/Q", el);
        assert!(want.is_some());
        assert_eq!(
            bits(slack(&mut x.top, "r0_b1/Q", el)),
            bits(want),
            "r0/Q {el:?}"
        );
    }
    // The slack at the cut pin of the top is that of the paths through the block: it is the
    // flat slack of the net.
    let want = slack(&mut flat, "r0_b1/Q", El::Late).unwrap();
    assert!((want - slack(&mut x.top, "b1/i", El::Late).unwrap()).abs() < 1e-9);
}

/// Two instances in different contexts: the block is timed at the worst of them, and the top
/// takes the context of the right instance at each of them.
#[test]
fn two_instances_take_the_worst_context() {
    two_instances_take_the_worst_context_in();
}

#[test]
fn two_instances_take_the_worst_context_in_gain() {
    GAIN.with(|g| g.set(true));
    two_instances_take_the_worst_context_in();
}

fn two_instances_take_the_worst_context_in() {
    let top = top_db(&[("b1", false), ("b2", true)], "");
    let mut x = exchange(&top, &block_db(BLOCK_SDC)).unwrap();
    let mut f1 = flat_timer(&top_db(&[("b1", false)], ""));
    let mut f2 = flat_timer(&top_db(&[("b2", true)], ""));
    for el in El::ALL {
        let s1 = slack(&mut f1, "b1/rb/D", el).unwrap();
        let s2 = slack(&mut f2, "b2/rb/D", el).unwrap();
        assert_ne!(s1.to_bits(), s2.to_bits(), "the contexts differ");
        let got = slack(&mut x.block, "rb/D", el).unwrap();
        assert_eq!(got.to_bits(), s1.min(s2).to_bits(), "{el:?}");
        // A path that starts at a register of the block does not depend on the context: each
        // instance takes its own flat slack.
        for (inst, f) in [("b1", &mut f1), ("b2", &mut f2)] {
            let pin = format!("r2_{inst}/D");
            let want = slack(f, &pin, el).unwrap();
            assert_eq!(
                slack(&mut x.top, &pin, el).unwrap().to_bits(),
                want.to_bits(),
                "{pin} {el:?}"
            );
        }
    }
    // A path through the block takes the delay of the block in the worst context for late (b2,
    // the slower input) and in the best for early (b1): the instance of that context has the
    // flat slack bit for bit and the other one is more pessimistic.
    let late = |t: &mut Timer, p: &str| slack(t, p, El::Late).unwrap();
    assert_eq!(
        late(&mut x.top, "r1_b2/D").to_bits(),
        late(&mut f2, "r1_b2/D").to_bits()
    );
    assert!(late(&mut x.top, "r1_b1/D") < late(&mut f1, "r1_b1/D"));
    let early = |t: &mut Timer, p: &str| slack(t, p, El::Early).unwrap();
    assert_eq!(
        early(&mut x.top, "r1_b1/D").to_bits(),
        early(&mut f1, "r1_b1/D").to_bits()
    );
    assert!(early(&mut x.top, "r1_b2/D") < early(&mut f2, "r1_b2/D"));
}

/// An instance of the block that feeds another instance of it through the logic of the top has
/// a fixed point: the exchange stops before the last round, and the slack of
/// the end of the chain is the flat slack, to the merged slews of the instances (the delay of
/// the block is taken in the worse slew of its two inputs, so the slack is never more
/// optimistic than the flat one).
#[test]
fn chained_instances_reach_a_fixed_point_at_the_flat_slack() {
    chained_instances_reach_a_fixed_point_at_the_flat_slack_in();
}

#[test]
fn chained_instances_reach_a_fixed_point_at_the_flat_slack_in_gain() {
    GAIN.with(|g| g.set(true));
    chained_instances_reach_a_fixed_point_at_the_flat_slack_in();
}

fn chained_instances_reach_a_fixed_point_at_the_flat_slack_in() {
    let top = chain_db(false, "");
    let mut flat = flat_timer(&chain_db(true, ""));
    let mut x = exchange(&top, &block_db(BLOCK_SDC)).unwrap();
    assert!(x.rounds < MAX_ROUNDS, "{} rounds", x.rounds);
    assert!(x.notes.iter().all(|n| n.0 != "TIM0835"), "{:?}", x.notes);
    for el in El::ALL {
        let want = slack(&mut flat, "r1/D", el);
        let got = slack(&mut x.top, "r1/D", el);
        let (want, got) = (want.unwrap(), got.unwrap());
        // Late is never more optimistic than flat. The pin load of a net has no analysis kind,
        // so the block takes the largest load of its instances for early too: hold can be
        // more optimistic, by the delay of that load difference.
        if el == El::Late {
            assert!(got <= want, "{el:?}: {got} against {want}");
        }
        assert!((want - got).abs() < 5.0, "{el:?}: {got} against {want}");
        // The registers of the block see the arrival of the chain: the worst of the two.
        let rb = slack(&mut x.block, "rb/D", el).unwrap();
        let f1 = slack(&mut flat, "b1/rb/D", el).unwrap();
        let f2 = slack(&mut flat, "b2/rb/D", el).unwrap();
        assert!((f1.min(f2) - rb).abs() < 5.0, "{el:?} rb/D");
        if el == El::Late {
            assert!(rb <= f1.min(f2), "{el:?} rb/D");
        }
    }
}

/// With one round only, the chain still changes: `TIM0835` refuses the result and counts the
/// ports, as an unsettled exchange can be more optimistic than a settled one.
#[test]
fn rounds_that_do_not_settle_are_refused_by_tim0835() {
    let top = chain_db(false, "");
    let e = exchange_in(&top, &block_db(BLOCK_SDC), 1).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0835", "{}", e.message);
    assert!(
        e.message.contains("ports still change after 1 rounds"),
        "{}",
        e.message
    );
}

/// A port with no context stays untimed, as in flat timing, and is counted by the note.
#[test]
fn a_port_with_no_context_stays_untimed_and_is_counted() {
    let top = top_db(&[("b1", false)], "");
    let mut flat = flat_timer(&top);
    let mut x = exchange(&top, &block_db(BLOCK_SDC)).unwrap();
    assert_eq!(slack(&mut flat, "b1/rj/D", El::Late), None);
    assert_eq!(slack(&mut x.block, "rj/D", El::Late), None);
    assert_eq!(slack(&mut x.top, "z2_b1", El::Late), None);
    assert_eq!(
        x.notes,
        [(
            "TIM0828".to_owned(),
            "2 block ports have no context and stay untimed".to_owned()
        )]
    );
    // The ports with a context have one: the clock port is no data port and is left out.
    let ports = &x.first.blocks["blk"];
    assert!(ports.contains_key("i") && ports.contains_key("o"));
    assert!(!ports.contains_key("clk"), "{:?}", ports.keys());
    let PortTimes::Start { arrival, .. } = &ports["i"] else {
        panic!("i is read for its arrival")
    };
    assert_eq!(arrival.len(), 1, "one tag: the clock edge of the register");
    assert!(ports["j"].is_empty() && ports["k"].is_empty());
}

/// A cut input pin that no launch reaches (`j`, driven by the port `c` with no input delay) has
/// no timer slew, and its `rule_slew` is the slew of the design-rule check there: the input
/// transition of `c`. The seeds of the block carry no such slew: the time of the pin stays empty.
#[test]
fn a_cut_pin_no_launch_reaches_has_the_check_slew_apart_from_its_times() {
    let top = top_db(&[("b1", false)], "set_input_transition 0.3 [get_ports c]\n");
    let mut t = cut_timer(&top);
    let (ctx, _) = t
        .cut_boundary_with_rules(SC, &craft_kernel::Job::new(None))
        .unwrap();
    let PortTimes::Start {
        arrival,
        slew,
        rule_slew,
    } = &ctx.blocks["blk"]["j"]
    else {
        panic!("j is an input pin")
    };
    assert!(arrival.is_empty(), "no launch reaches j: {arrival:?}");
    for rf in sc_timing::Rf::ALL {
        let (timed, check) = (
            slew[El::Late.idx()][rf.idx()],
            rule_slew[El::Late.idx()][rf.idx()],
        );
        assert!(timed.is_nan(), "the timer has no slew at j: {timed}");
        assert!(
            (check - 300.0).abs() < 1e-6,
            "{rf:?}: check slew {check} ps, wanted 300"
        );
        assert!(rule_slew[El::Early.idx()][rf.idx()].is_nan());
    }
    // A launched pin keeps its timer slew, and the check slew is not below it.
    let PortTimes::Start {
        slew, rule_slew, ..
    } = &ctx.blocks["blk"]["i"]
    else {
        panic!("i is an input pin")
    };
    for rf in sc_timing::Rf::ALL {
        let (timed, check) = (
            slew[El::Late.idx()][rf.idx()],
            rule_slew[El::Late.idx()][rf.idx()],
        );
        assert!(
            timed.is_finite() && check >= timed,
            "{rf:?}: {timed} and {check}"
        );
    }
}

/// Propagated clocks, a different clock table and a wire model are refused with their codes.
#[test]
fn seeds_are_refused_where_they_do_not_hold() {
    let top = top_db(&[("b1", false)], "set_propagated_clock [get_clocks clk]\n");
    let e = seeded(&top, true, Seeding::Blocks(Arc::new(Boundary::default())))
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "TIM0829", "{}", e.message);

    let top = top_db(&[("b1", false)], "");
    let mut t1 = cut_timer(&top);
    let (first, _) = t1.cut_boundary(SC).unwrap();
    let other = block_db("create_clock -name clk -period 12 [get_ports clk]\n");
    let e = seeded(&other, false, Seeding::Ports(Arc::new(first.clone())))
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "TIM0830", "{}", e.message);
    assert!(e.message.contains("`clk`"), "{}", e.message);

    let steiner = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let snap = top.snapshot();
    let e = Timer::new_seeded(
        &snap,
        &steiner,
        &WireKnobs::default(),
        &craft_db::DesignPlacement::new(&snap),
        (true, Seeding::Blocks(Arc::new(first))),
        &Job::new(None),
    )
    .err()
    .unwrap();
    assert_eq!(e.code().as_str(), "TIM0832", "{}", e.message);
}

/// The exchange gives the same answers at 1 and at 8 threads.
#[test]
fn the_exchange_is_the_same_at_any_thread_count() {
    let top = top_db(&[("b1", false), ("b2", true)], "");
    let block = block_db(BLOCK_SDC);
    let run = |threads: usize| {
        run_at(threads, || {
            let mut x = exchange(&top, &block).unwrap();
            let mut s: Vec<Option<u64>> = Vec::new();
            for el in El::ALL {
                s.push(bits(slack(&mut x.block, "rb/D", el)));
                for p in ["r1_b1/D", "r2_b2/D", "r0_b2/Q"] {
                    s.push(bits(slack(&mut x.top, p, el)));
                }
            }
            // The boundary the exchange ended at, read from both sides.
            let top_side = x.top.cut_boundary(SC).unwrap().0;
            let block_side = x.block.port_boundary(SC).unwrap().0;
            (format!("{top_side:?}{block_side:?}"), s)
        })
        .unwrap()
    };
    let one = run(1);
    assert!(run(8) == one, "8 threads differ from 1");
}

/// The summary and the paths of a seeded timer: the seeded endpoints have captures (own kind and
/// class) and the walk back from a seeded start ends at it.
#[test]
fn summary_and_paths_work_on_seeded_timers() {
    use sc_timing::PathFilter;
    use sc_timing::path::{PathClass, StartKind};
    let top = top_db(&[("b1", false)], "");
    let mut x = exchange(&top, &block_db(BLOCK_SDC)).unwrap();
    // The block: paths from the seeded input `i` to a register of the block start at the
    // boundary; the output ports end at it.
    let rows = x.block.summary(SC).unwrap();
    assert!(
        rows.iter().any(|r| r.class == PathClass::Boundary),
        "{rows:?}"
    );
    let rb = x.block.vertex("rb/D").unwrap();
    let f = PathFilter {
        clock: None,
        endpoint: Some(rb),
        through: None,
        tag: None,
        el: El::Late,
    };
    let paths = x.block.critical_paths(SC, 1, &f).unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0].launch.kind, StartKind::Boundary);
    assert_eq!(paths[0].launch.name, "i");
    let flat_slack = slack(&mut flat_timer(&top), "b1/rb/D", El::Late).unwrap();
    assert_eq!(paths[0].slack.to_bits(), flat_slack.to_bits());
    let text =
        sc_timing::report::text::paths_text(&paths, &sc_timing::report::ReportOpts::default());
    assert!(text.contains("block boundary"), "{text}");
    // The top: the cut input pins end at the required times of the block; the walk goes over
    // the through arc and the seeded start of the cut output.
    let rows = x.top.summary(SC).unwrap();
    assert!(
        rows.iter().any(|r| r.class == PathClass::Boundary),
        "{rows:?}"
    );
    let end = x.top.vertex("b1/i").unwrap();
    let f = PathFilter {
        endpoint: Some(end),
        ..f
    };
    let p = x.top.critical_paths(SC, 1, &f).unwrap();
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].launch.kind, StartKind::Register(sc_timing::Rf::Rise));
    // A path through the block: the walk goes back over the through arc to the register of the top.
    let r1 = x.top.vertex("r1_b1/D").unwrap();
    let f1 = PathFilter {
        endpoint: Some(r1),
        ..f
    };
    let p = x.top.critical_paths(SC, 1, &f1).unwrap();
    assert_eq!(p[0].launch.name, "r0_b1");
    assert!(
        p[0].points.iter().any(|pt| pt.name == "b1/o"),
        "{:?}",
        p[0].points
    );
    assert_eq!(
        p[0].slack.to_bits(),
        slack(&mut flat_timer(&top), "r1_b1/D", El::Late)
            .unwrap()
            .to_bits()
    );
    let r2 = x.top.vertex("r2_b1/D").unwrap();
    let f = PathFilter {
        endpoint: Some(r2),
        ..f
    };
    let p = x.top.critical_paths(SC, 1, &f).unwrap();
    assert_eq!(p[0].launch.kind, StartKind::Boundary);
    assert_eq!(p[0].launch.name, "b1/q");
}

/// An exception that starts at a top register and reaches a block register crosses the boundary
/// with an exception state: the exchange is refused with `TIM0833`, as it would hide the
/// violations of the path.
#[test]
fn an_exception_tag_across_the_boundary_is_refused() {
    for sdc in [
        "set_multicycle_path 2 -setup -from [get_cells r0_b1]\n",
        "set_max_delay 8 -from [get_cells r0_b1]\n",
    ] {
        let top = top_db(&[("b1", false)], sdc);
        let e = exchange(&top, &block_db(BLOCK_SDC)).err().unwrap();
        assert_eq!(e.code().as_str(), "TIM0833", "{sdc}: {}", e.message);
        assert!(e.message.contains("blk.i"), "{}", e.message);
    }
}

/// A false path of the constraints of the block that starts at its input port launches at the
/// seeded start: the block timer applies it to the arrivals of the top (no slack at the register
/// it ends at), and the exchange is not refused, as no tag with an exception state is left to
/// cross the boundary.
#[test]
fn an_exception_of_the_block_starting_at_a_seeded_port_launches() {
    let top = top_db(&[("b1", false)], "");
    let sdc = format!("{BLOCK_SDC}set_false_path -from [get_ports i] -to [get_pins rb/D]\n");
    let block = block_db(&sdc);
    let mut x = exchange(&top, &block).unwrap();
    assert!(slack(&mut seeded_plain(), "rb/D", El::Late).is_some());
    assert_eq!(
        slack(&mut x.block, "rb/D", El::Late),
        None,
        "the false path applies"
    );
}

fn seeded_plain() -> Timer {
    let top = top_db(&[("b1", false)], "");
    let (first, _) = cut_timer(&top).cut_boundary(SC).unwrap();
    seeded(&block_db(BLOCK_SDC), false, Seeding::Ports(Arc::new(first))).unwrap()
}

/// Stored parasitics are read whatever the wire knob, and no wire model reads the load from the
/// other side: the seeds are refused with `TIM0832` for a design that has them.
#[test]
fn stored_parasitics_refuse_the_seeds() {
    use craft_db::{RcNet, RcNode};
    let mut top = top_db(&[("b1", false)], "");
    let (first, _) = cut_timer(&top).cut_boundary(SC).unwrap();
    let snap = top.snapshot();
    let d = &snap.design;
    let net = (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| &*d.net_name(n) == "q_b1")
        .unwrap();
    let pins = d.net_pins().row(net.index()).to_vec();
    let node = |pin, x| RcNode {
        pin,
        at: Point { x, y: 0 },
        layer: None,
    };
    let rc = RcNet {
        nodes: vec![node(Some(pins[0]), 0), node(Some(pins[1]), 10)],
        res: vec![(0, 1, 5.0)],
        gnd: vec![0.0, 0.0],
        couple: Vec::new(),
    };
    let corner = d.corners[0].rc.clone();
    let mut tx = top.begin();
    tx.set_parasitics(&corner, vec![(net, rc)]).unwrap();
    let _ = tx.commit("extract");
    let e = seeded(&top, true, Seeding::Blocks(Arc::new(first)))
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "TIM0832", "{}", e.message);
    assert!(e.message.contains("stored parasitics"), "{}", e.message);
}

/// The input and output delays of the constraints of a block do not start or end paths at
/// seeded ports: the slacks are those of the exchange without them.
#[test]
fn io_budgets_of_the_block_constraints_do_not_launch_at_seeded_ports() {
    let top = top_db(&[("b1", false)], "");
    let with = format!(
        "{BLOCK_SDC}set_input_delay 3 -clock clk [get_ports i]\n\\
         set_output_delay 4 -clock clk [get_ports o]\n"
    );
    let mut a = exchange(&top, &block_db(BLOCK_SDC)).unwrap();
    let mut b = exchange(&top, &block_db(&with)).unwrap();
    for el in El::ALL {
        for (t, pin) in [(true, "r1_b1/D"), (true, "r0_b1/Q"), (false, "rb/D")] {
            let (x, y) = if t {
                (slack(&mut a.top, pin, el), slack(&mut b.top, pin, el))
            } else {
                (slack(&mut a.block, pin, el), slack(&mut b.block, pin, el))
            };
            assert_eq!(bits(x), bits(y), "{pin} {el:?}");
        }
    }
}

/// A multicycle path of the constraints of the block from its input port starts its state at the
/// seeded port itself and crosses nothing: the exchange is not refused, and the block timer
/// applies it (one more period of 10 ns at `rb/D`).
#[test]
fn an_exception_started_at_the_seeded_port_itself_is_not_refused() {
    let top = top_db(&[("b1", false)], "");
    let sdc = format!(
        "{BLOCK_SDC}set_multicycle_path 2 -setup -from [get_ports i] -to [get_pins rb/D]\n"
    );
    let mut plain = exchange(&top, &block_db(BLOCK_SDC)).unwrap();
    let mut x = exchange(&top, &block_db(&sdc)).unwrap();
    let want = slack(&mut plain.block, "rb/D", El::Late).unwrap() + 10_000.0;
    let got = slack(&mut x.block, "rb/D", El::Late).unwrap();
    assert!((got - want).abs() < 1e-9, "{got} against {want}");
}

/// A maximum delay of the constraints of the block from its input port starts a path of its own
/// there when the port has no input delay; at a seeded port it starts none, and the state it
/// starts on the arrivals of the top crosses nothing, so the exchange is not refused.
#[test]
fn a_maximum_delay_from_a_seeded_port_invents_no_path() {
    let top = top_db(&[("b1", false)], "");
    let sdc = format!("{BLOCK_SDC}set_max_delay 8 -from [get_ports i] -to [get_pins rb/D]\n");
    let mut x = exchange(&top, &block_db(&sdc)).unwrap();
    let got = slack(&mut x.block, "rb/D", El::Late).unwrap();
    // The one path of the top against the maximum delay: the clock-to-output of `r0_b1` and the
    // net to `i`, 8 ns less its arrival.
    assert!(got > 7000.0 && got < 8000.0, "{got}");
}

/// The block in the gain regime, the exchange with it and the top it gives back.
struct GainSetup {
    top: Db,
    block: Db,
    x: sc_timing::Exchange,
}

fn gain_setup() -> GainSetup {
    GAIN.with(|g| g.set(true));
    let top = top_db(&[("b1", false)], "");
    let block = block_db(BLOCK_SDC);
    let (k, w) = (knobs(), WireKnobs::default());
    let x = exchange_rounds(
        &top.snapshot(),
        &[&block.snapshot()],
        (&k, &w),
        (SC, MAX_ROUNDS),
        &Job::new(None),
    )
    .unwrap();
    GainSetup { top, block, x }
}

/// The exchange hands back what it ended with, so a caller can drop the timers and build them
/// again: the top from the times of the blocks and a block from the times of the top give the
/// slacks of the timers of the last round, bit for bit.
#[test]
fn the_exchange_returns_the_seeds_that_rebuild_its_timers_in_gain() {
    let mut s = gain_setup();
    let mut top = seeded(&s.top, true, s.x.block_seeding()).unwrap();
    // A block built with the seeds of the top without the read-side flag is the block timer of
    // the last round.
    let mut block = seeded(&s.block, false, s.x.exchange_seeding()).unwrap();
    for el in El::ALL {
        for pin in ["r1_b1/D", "r2_b1/D", "r0_b1/Q"] {
            let (a, b) = (slack(&mut top, pin, el), slack(&mut s.x.top, pin, el));
            assert!(a.is_some() && bits(a) == bits(b), "{pin} {el:?}");
        }
        let (a, b) = (
            slack(&mut block, "rb/D", el),
            slack(&mut s.x.blocks[0], "rb/D", el),
        );
        assert!(a.is_some() && bits(a) == bits(b), "rb/D {el:?}");
    }
}

/// A pin on a path across the block reads the flat slack in a block timer built from the seeds
/// of the exchange; without the required times of the top at the output ports for the marked
/// arrivals the same pin reads no slack (the path would read as met).
#[test]
fn a_through_path_pin_of_a_block_timer_reads_the_flat_slack_in_gain() {
    let s = gain_setup();
    let mut flat = flat_timer(&s.top);
    let mut with = seeded(&s.block, false, s.x.top_seeding()).unwrap();
    let mut off = seeded(&s.block, false, s.x.exchange_seeding()).unwrap();
    // A timer made for reads is never exchanged back.
    let e = with.port_boundary(SC).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001", "{}", e.message);
    assert!(e.message.contains("seeded for reads"), "{}", e.message);
    assert!(off.port_boundary(SC).is_ok());
    for el in El::ALL {
        // The input of `g1` is on the path from the top register through the block to the top
        // register; its output only on that path.
        let want = slack(&mut flat, "b1/g1/X", el);
        assert!(want.is_some(), "{el:?}");
        assert_eq!(
            bits(slack(&mut with, "g1/X", el)),
            bits(want),
            "g1/X {el:?}"
        );
        assert_ne!(bits(slack(&mut off, "g1/X", el)), bits(want), "off {el:?}");
        // A pin that no path across the block reaches keeps its slack with the flag.
        assert_eq!(
            bits(slack(&mut with, "rb/D", el)),
            bits(slack(&mut off, "rb/D", el)),
            "rb/D {el:?}"
        );
    }
}

fn inst_named(db: &Db, name: &str) -> craft_core::id::InstId {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .find(|&i| *d.insts.alive.get(i) && d.inst_local(i) == name)
        .map_or_else(|| panic!("inst {name}"), craft_core::id::InstId::new)
}

/// The key of a view of a whole design with the knobs of the tests.
fn plain_key() -> sc_timing::TimingKey {
    sc_timing::TimingKey {
        tk: knobs(),
        wk: WireKnobs::default(),
        bound: 0,
        per_call: false,
        self_check: false,
        unit: None,
    }
}

/// The slacks of `pins` in the gain view of `t` for both analysis kinds, after a sync when asked.
fn view_slacks(
    t: &mut sc_timing::Timing,
    db: &Db,
    env: &craft_kernel::Env,
    sync: bool,
) -> Vec<Option<u64>> {
    let g = t.gain(db, env).unwrap();
    if sync {
        g.sync(db, &env.job).unwrap();
    }
    let timer = g.timer_mut();
    let mut out = Vec::new();
    for el in El::ALL {
        for pin in ["rb/D", "g1/X", "g2/X"] {
            out.push(bits(slack(timer, pin, el)));
        }
    }
    out
}

/// A `GainView` of a seeded unit, synced after an edit of its block, reads what a view built
/// fresh on the edited block reads, and the edit moved the values.
#[test]
fn a_seeded_gain_view_after_a_sync_equals_a_fresh_seeded_build() {
    use craft_kernel::{Analyses, Env};
    use sc_timing::{Timing, TimingKey};
    let mut s = gain_setup();
    let mut env = Env::default();
    let key = TimingKey {
        unit: Some((false, s.x.top_seeding())),
        ..plain_key()
    };
    let mut an = Analyses::new();
    let mut l = an
        .lease::<Timing>(&s.block, &mut env, (), key.clone())
        .unwrap();
    let before = view_slacks(&mut l, &s.block, &env, false);
    assert!(before.iter().all(Option::is_some), "{before:?}");
    let g1 = inst_named(&s.block, "g1");
    let big = common::sky130().cell("sky130_fd_sc_hd__buf_4").unwrap();
    let mut t = s.block.begin();
    t.set_master(g1, MasterRef::LibCell(big)).unwrap();
    let _ = t.commit("resize");
    // The same view, kept across the edit, then synced.
    let after_sync = view_slacks(&mut l, &s.block, &env, true);
    an.give_back(&s.block, l);
    let mut an2 = Analyses::new();
    let mut l2 = an2.lease::<Timing>(&s.block, &mut env, (), key).unwrap();
    let fresh = view_slacks(&mut l2, &s.block, &env, false);
    assert_eq!(after_sync, fresh);
    assert_ne!(after_sync, before, "the edit changed no value");
}

/// The key of a lease compares the boundary by identity: a whole design equals itself, a unit
/// equals itself even when its boundary holds a NaN, and another boundary of the same content,
/// the other kind of unit or the other side are other keys.
#[test]
fn a_timing_key_compares_its_seeding_by_identity() {
    let base = plain_key();
    assert_eq!(base, base.clone());
    assert!(base.unit.is_none());
    let mut b = Boundary::default();
    b.clocks = vec![sc_timing::ClockSig {
        name: "clk".to_owned(),
        period: f64::NAN,
        edges: vec![],
    }];
    let nan = Arc::new(b);
    let key = |cut: bool, s: Seeding| sc_timing::TimingKey {
        unit: Some((cut, s)),
        ..base.clone()
    };
    let k = key(false, Seeding::Ports(Arc::clone(&nan)));
    assert_eq!(k, k.clone(), "a boundary with a NaN is the same value");
    assert_ne!(k, base);
    let copy = Arc::new((*nan).clone());
    assert_ne!(
        k,
        key(false, Seeding::Ports(copy)),
        "the same content is another unit"
    );
    assert_ne!(k, key(true, Seeding::Ports(Arc::clone(&nan))));
    assert_ne!(k, key(false, Seeding::Blocks(Arc::clone(&nan))));
}

/// The module and the net of `net` in module `module` of `db`.
fn net_of(db: &Db, module: &str, net: &str) -> (craft_core::id::ModuleId, NetId) {
    let snap = db.snapshot();
    let d = &snap.design;
    let m = (0..d.modules.len())
        .find(|&m| d.name(*d.modules.name.get(m)) == module)
        .unwrap_or_else(|| panic!("module {module}"));
    let n = (0..d.nets.len())
        .find(|&n| {
            *d.nets.alive.get(n)
                && d.nets.parent.get(n).raw() == m
                && d.net_local(NetId::new(n)) == net
        })
        .unwrap_or_else(|| panic!("net {net}"));
    (craft_core::id::ModuleId::new(m), NetId::new(n))
}

/// The load that a boundary read gives at the root net `net` of `module`, in a view built with
/// the key `key`.
fn root_load(db: &Db, key: sc_timing::TimingKey, module: &str, net: &str) -> f64 {
    use craft_kernel::{Analyses, Env};
    let mut env = Env::default();
    let (m, n) = net_of(db, module, net);
    let mut an = Analyses::new();
    let mut l = an
        .lease::<sc_timing::Timing>(db, &mut env, (), key)
        .unwrap();
    let g = l.gain(db, &env).unwrap();
    g.boundary(m, &[], &[], &[Some(n)], &env.job)
        .unwrap()
        .load_ff[0]
}

/// A boundary read at a block output root of a seeded view gives the load the top puts on the
/// port (its `set_load`), as the same read at the net of the whole design does; the view of the
/// block with no seeds has none. Without the seeded load in the read the first is 0.
#[test]
fn a_boundary_read_at_a_seeded_block_output_has_the_load_of_the_top() {
    GAIN.with(|g| g.set(true));
    let top = top_db(&[("b1", false)], "set_load 3 [get_ports z2_b1]\n");
    let block = block_db(BLOCK_SDC);
    let (k, w) = (knobs(), WireKnobs::default());
    let x = exchange_rounds(
        &top.snapshot(),
        &[&block.snapshot()],
        (&k, &w),
        (SC, MAX_ROUNDS),
        &Job::new(None),
    )
    .unwrap();
    let whole = root_load(&top, plain_key(), "top", "k_b1");
    assert!(whole > 0.0, "{whole}");
    let seeded = root_load(
        &block,
        sc_timing::TimingKey {
            unit: Some((false, x.top_seeding())),
            ..plain_key()
        },
        "blk",
        "k",
    );
    assert_eq!(seeded.to_bits(), whole.to_bits());
    let plain = root_load(&block, plain_key(), "blk", "k");
    assert_eq!(plain.to_bits(), 0.0_f64.to_bits());
}

/// The total negative slack on the endpoints of the kind boundary is a part of the total of the
/// timer, read from the violating endpoints one by one (`TimingReady::tns_of_kind`), so a caller
/// that adds the totals of the two sides counts a path across the cut once.
#[test]
fn the_slack_on_boundary_endpoints_is_a_part_of_the_total() {
    use sc_timing::checks::EndKind;
    // An uncertainty that is most of the period: every setup path of both sides violates.
    let tight = "set_clock_uncertainty -setup 9.95 [get_clocks clk]\n";
    let top = top_db(&[("b1", false)], tight);
    let mut x = exchange(&top, &block_db(&format!("{BLOCK_SDC}{tight}"))).unwrap();
    let mut boundary_total = 0.0;
    for t in [&mut x.top, &mut x.block] {
        let guard = t.timing_ready(SC).unwrap();
        let tr = guard.ready();
        let (_, tns) = tr.wns_tns(El::Late);
        let ends = tr.timer().endpoints();
        let (mut on, mut off) = (0.0, 0.0);
        for (ei, s) in tr.violating_endpoints(El::Late) {
            if ends[ei].kind == EndKind::Boundary {
                on += s;
            } else {
                off += s;
            }
        }
        assert_eq!(
            tr.tns_of_kind(El::Late, EndKind::Boundary).to_bits(),
            on.to_bits()
        );
        // The total is summed in fixed point, so it differs by the rounding of each slack.
        assert!((tns - on - off).abs() < 1e-3, "{tns} {on} {off}");
        boundary_total += on;
    }
    assert!(boundary_total < 0.0, "no boundary endpoint violates");
}

/// The fanout of a net behind a cut point travels with the exchange: the net of a top register
/// that drives a cut input pin has the sinks of the block input as the pin, the net of the block
/// behind an output port has the sinks of the top, and each is checked in the unit of its driver
/// with the sum of both sides.
#[test]
fn the_fanout_of_the_other_side_is_carried_and_checked_at_the_driver() {
    use sc_timing::cons::DrcClass;
    use sc_timing::drc::{DrcNets, DrcSkip};
    let top = top_db(
        &[("b1", true), ("b2", false)],
        "set_max_fanout 2.5 [current_design]\n",
    );
    let block = block_db(&format!("{BLOCK_SDC}set_max_fanout 0.5 [current_design]\n"));
    let mut x = exchange(&top, &block).unwrap();
    // What each side reads at the cut: the block input `i` has the sinks of `g1` and `rb`, the
    // net behind the cut output pin `o` the sink of `r1`.
    let (inside, _) = x.block.port_boundary(SC).unwrap();
    let PortTimes::End { fanout, .. } = &inside.blocks["blk"]["i"] else {
        panic!("an input port has an end");
    };
    assert_eq!((fanout.load, fanout.assumed), (2.0, 0), "{fanout:?}");
    let PortTimes::End { fanout, .. } = &x.first.blocks["blk"]["o"] else {
        panic!("an output pin has an end");
    };
    assert_eq!((fanout.load, fanout.assumed), (1.0, 0), "{fanout:?}");
    // The top: the port `c` drives the input `j` of both instances (2 sinks each, 4), the net of
    // the input `i` of `b1` has one more sink (3 against the limit 2.5) and that of `b2` has
    // none (2); the nets behind its cut outputs belong to the block.
    let top_rep = x
        .top
        .drc_ready(SC)
        .unwrap()
        .ready()
        .design_rules_skipping(DrcNets::All, DrcSkip::CutDriven);
    let values: Vec<f64> = top_rep.of(DrcClass::Fanout).map(|r| r.value).collect();
    assert_eq!(values, [4.0, 3.0], "{values:?}");
    // The block, in its worst context: the net behind an output port has the sinks of the top
    // (the sink of `r1`, 1) and every net has its limit, so each fanout is read; the one assumed
    // sink is the output port `z2` of the top behind `k`, which the top carried.
    let blk_rep = x
        .block
        .drc_ready(SC)
        .unwrap()
        .ready()
        .design_rules_skipping(DrcNets::All, DrcSkip::PortDriven);
    assert!(blk_rep.checked[DrcClass::Fanout as usize] > 0);
    assert_eq!(blk_rep.assumed_fanout_loads, 1);
    // The nets of `g1`, `g2`, `g3` and `rb` each have one sink of fanout 1: the port behind them
    // for the first three (the sink of `r1`, of `r2` and the port of the top), `g2` for `rb`.
    let mut over: Vec<f64> = blk_rep.of(DrcClass::Fanout).map(|r| r.value).collect();
    over.sort_by(f64::total_cmp);
    assert_eq!(over, [1.0; 4], "{over:?}");
}

/// The block `ft`: its input `i` is its output `z` (one net, an `assign z = i`), and the net has
/// two sinks of its own, the buffer `g` and the register `rb`.
fn add_feedthrough(t: &mut Txn<'_>, m: craft_core::id::ModuleId) {
    let n: Vec<NetId> = ["clk", "n", "w", "bq"]
        .iter()
        .map(|x| net(t, m, x))
        .collect();
    port(t, m, "clk", PortDir::Input, n[0]);
    port(t, m, "i", PortDir::Input, n[1]);
    port(t, m, "z", PortDir::Output, n[1]);
    leaf(t, m, "g", "buf_1", &[("A", n[1]), ("X", n[2])]);
    leaf(
        t,
        m,
        "rb",
        "dfxtp_1",
        &[("CLK", n[0]), ("D", n[1]), ("Q", n[3])],
    );
}

fn feedthrough_block_db() -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let m = t.add_module("ft");
    t.set_top(Some(m)).unwrap();
    add_feedthrough(&mut t, m);
    t.add_constraints("b.sdc", "default", common::sdc(BLOCK_SDC, "b.sdc"))
        .unwrap();
    let _ = t.commit("block");
    db
}

/// `r0 -> u0 (i -> z) -> u1 (i -> z) -> r1`: the net of the second block input is the output of
/// the first, and each block passes its input through to its output.
fn feedthrough_top_db(sdc: &str) -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let top = t.add_module("top");
    let ft = t.add_module("ft");
    t.set_top(Some(top)).unwrap();
    add_feedthrough(&mut t, ft);
    let clk = net(&mut t, top, "clk");
    top_port(&mut t, top, "clk", PortDir::Input, clk);
    let d = net(&mut t, top, "d");
    top_port(&mut t, top, "d", PortDir::Input, d);
    let y = net(&mut t, top, "y");
    top_port(&mut t, top, "y", PortDir::Output, y);
    let n: Vec<NetId> = ["n0", "n1", "n2"]
        .iter()
        .map(|x| net(&mut t, top, x))
        .collect();
    leaf(
        &mut t,
        top,
        "r0",
        "dfxtp_1",
        &[("CLK", clk), ("D", d), ("Q", n[0])],
    );
    leaf(
        &mut t,
        top,
        "r1",
        "dfxtp_1",
        &[("CLK", clk), ("D", n[2]), ("Q", y)],
    );
    for (name, i, z) in [("u0", n[0], n[1]), ("u1", n[1], n[2])] {
        let u = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::Module(ft))
            .unwrap();
        for (p, x) in [("clk", clk), ("i", i), ("z", z)] {
            let pin = t.add_pin(u, p).unwrap();
            t.connect(pin, Some(x)).unwrap();
        }
        place(&mut t, u);
    }
    t.set_extension(Arc::new(HierRecord::default().with_block("ft")))
        .unwrap();
    let text = format!(
        "create_clock -name clk -period 10 [get_ports clk]\n\
         set_input_delay 1 -clock clk [get_ports d]\n\
         set_output_delay 1 -clock clk [get_ports y]\n{sdc}"
    );
    t.add_constraints("t.sdc", "default", common::sdc(&text, "t.sdc"))
        .unwrap();
    let _ = t.commit("top");
    db
}

/// A net that loops back through blocks (the output of a block is its input, and it feeds the
/// input of the next) has a fanout that settles: a timer hands the other side only the sinks of
/// its own, never the pins the other side seeded, so the values do not feed back each round.
#[test]
fn the_fanout_of_a_net_through_blocks_settles() {
    use sc_timing::cons::DrcClass;
    use sc_timing::drc::{DrcNets, DrcSkip};
    let top = feedthrough_top_db("set_max_fanout 1.5 [current_design]\n");
    let (k, w) = (knobs(), WireKnobs::default());
    let mut x = exchange_rounds(
        &top.snapshot(),
        &[&feedthrough_block_db().snapshot()],
        (&k, &w),
        (SC, MAX_ROUNDS),
        &Job::new(None),
    )
    .unwrap();
    assert!(x.rounds < MAX_ROUNDS, "{} rounds", x.rounds);
    assert!(
        x.notes.iter().all(|n| n.code().as_str() != "TIM0835"),
        "{:?}",
        x.notes
    );
    // The block hands over the two sinks of its input (`g` and `rb`; the output port `z` is
    // seeded and left out). The net `n0` of the register has them, and behind the feedthrough
    // the net of `u0.z` (the sinks of `u1`: the same two and, behind its feedthrough, the
    // register `r1`): 2 + 2 + 1. The nets behind the cut outputs belong to the blocks.
    let mut blk = x.blocks.remove(0);
    let (inside, _) = blk.port_boundary(SC).unwrap();
    let PortTimes::End { fanout, .. } = &inside.blocks["ft"]["i"] else {
        panic!("an input port has an end");
    };
    assert_eq!((fanout.load, fanout.assumed), (2.0, 0), "{fanout:?}");
    let rep = x
        .top
        .drc_ready(SC)
        .unwrap()
        .ready()
        .design_rules_skipping(DrcNets::All, DrcSkip::CutDriven);
    let values: Vec<f64> = rep.of(DrcClass::Fanout).map(|r| r.value).collect();
    assert_eq!(values, [5.0], "{values:?}");
}

/// The fanout of a cut output pin that the instances read differently is the pair of the
/// instance with the larger load: `b1` has the register and a port behind its output (2, one of
/// them assumed), `b2` three registers (3, none assumed).
#[test]
fn the_worst_fanout_over_instances_is_one_pair() {
    let mut top = top_db(&[("b1", false), ("b2", false)], "");
    let (clk, o1, o2) = {
        let g = |n: &str| net_of(&top, "top", n);
        (g("clk"), g("o_b1"), g("o_b2"))
    };
    let mut t = top.begin();
    // The extra sinks hang on the nets of the outputs of the instances.
    top_port(&mut t, clk.0, "ox_b1", PortDir::Output, o1.1);
    for k in 0..2 {
        let q = net(&mut t, clk.0, &format!("xq{k}"));
        leaf(
            &mut t,
            clk.0,
            &format!("xr{k}"),
            "dfxtp_1",
            &[("CLK", clk.1), ("D", o2.1), ("Q", q)],
        );
    }
    let _ = t.commit("extra sinks");
    let first = cut_timer(&top).cut_boundary(SC).unwrap().0;
    let PortTimes::End { fanout, .. } = &first.blocks["blk"]["o"] else {
        panic!("an output pin has an end");
    };
    assert_eq!((fanout.load, fanout.assumed), (3.0, 0), "{fanout:?}");
}
