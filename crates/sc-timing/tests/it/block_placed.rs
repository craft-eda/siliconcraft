//! Block port times exchanged on a placed design with the Steiner wire model (needs
//! `SC_SKY130_HD`).
//!
//! The block `blk` is one buffer, `i -> g1 -> o`. The top has, for each instance `bN`, a
//! register `r0_N` that drives `i` (and, for an instance with `extra`, a buffer `x_N` that
//! loads that net), the register `r1_N` that captures `o` (and `r2_N` that loads that net for an
//! instance with `extra`). The block instance has no place; its cut pins lie where
//! [`Pins`] puts them: the pins of `g1` of the flat design, moved by the row of the instance.
//!
//! What is exact: with the block used once, the cut pin `i` is where the pin `g1/A` is, so the
//! net `i` has the same tree and the same pin capacitance as the flat net, and the load, the
//! arrival and the slew of the driver and the slew at the pin are the bits of the flat timer.
//! What is not: the net `o`. The block timer times `g1` with a lumped load (the exchange runs
//! without a wire), so the start at the cut pin `o` has the slew and the arrival of that load,
//! while the flat timer has the wire of `o` on `g1`. The slack at `r1/D` is within
//! [`OUTPUT_SLACK_PS`] of the flat one, not equal.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a, b, r, t, u are ports, instances and the timer"
)]

use std::fmt::Write as _;
use std::sync::Arc;

use crate::block_exchange::{SC, net, port, top_port};
use crate::common;

use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, ModuleId, NetId, PinId};
use craft_core::names::NameLookup as _;
use craft_db::block::BlockCopy;
use craft_db::constraints::Cmd;
use craft_db::{
    Db, Design, DesignPlacement, HierRecord, MasterRef, OverlayPin, OverlayPlace, PlaceStatus,
    PlacementView, PortDir, Snapshot, Txn,
};
use craft_kernel::Job;
use sc_timing::{
    Boundary, El, Estimator, MAX_ROUNDS, PortTimes, Seeding, Timer, TimingKnobs, WireKnobs,
    block_rule_constraints, block_slew_constraints, exchange_rounds,
};

/// How far the slack at the register behind the cut output pin may be above the flat slack, in
/// ps: the wire of that net (30 um behind the output of a weak sky130 buffer, 49 ps measured)
/// is the part the block timer does not see, so the cut slack is the optimistic one.
const OUTPUT_SLACK_PS: f64 = 60.0;

/// The distance between two instances, in DBU (sky130: 1000 per um).
const ROW: i32 = 40_000;

fn steiner() -> TimingKnobs {
    TimingKnobs {
        wire: "steiner".to_owned(),
        ..TimingKnobs::default()
    }
}

fn lumped() -> TimingKnobs {
    TimingKnobs {
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    }
}

fn cell(
    t: &mut Txn<'_>,
    m: ModuleId,
    name: &str,
    kind: &str,
    pins: &[(&str, NetId)],
    at: Point,
) -> InstId {
    let libs = common::sky130();
    let id = libs.cell(&format!("sky130_fd_sc_hd__{kind}")).unwrap();
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, m, MasterRef::LibCell(id))
        .unwrap();
    for (p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(*n)).unwrap();
    }
    t.place(i, at, Orient::N, PlaceStatus::Placed).unwrap();
    i
}

/// The design and what the tests look up in it.
struct Fx {
    db: Db,
    /// The buffer inside the block.
    g1: InstId,
    /// The block instances, in order.
    blocks: Vec<InstId>,
}

/// A top with one instance of the block for each `(name, extra)`; `sdc` is added.
fn build(insts: &[(&str, bool)], sdc: &str) -> Fx {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let top = t.add_module("top");
    let blk = t.add_module("blk");
    t.set_top(Some(top)).unwrap();
    let (bi, bo) = (net(&mut t, blk, "i"), net(&mut t, blk, "o"));
    port(&mut t, blk, "i", PortDir::Input, bi);
    port(&mut t, blk, "o", PortDir::Output, bo);
    let g1 = cell(
        &mut t,
        blk,
        "g1",
        "buf_1",
        &[("A", bi), ("X", bo)],
        Point { x: 30_000, y: 0 },
    );
    let clk = net(&mut t, top, "clk");
    top_port(&mut t, top, "clk", PortDir::Input, clk);
    let mut text = String::from("create_clock -name clk -period 10 [get_ports clk]\n");
    let mut blocks = Vec::new();
    for (k, &(n, extra)) in insts.iter().enumerate() {
        let y = i32::try_from(k).unwrap() * ROW;
        let nm = |s: &str| format!("{s}_{n}");
        let (d, qi, o, yy) = (
            net(&mut t, top, &nm("d")),
            net(&mut t, top, &nm("qi")),
            net(&mut t, top, &nm("o")),
            net(&mut t, top, &nm("y")),
        );
        top_port(&mut t, top, &nm("d"), PortDir::Input, d);
        top_port(&mut t, top, &nm("y"), PortDir::Output, yy);
        cell(
            &mut t,
            top,
            &nm("r0"),
            "dfxtp_1",
            &[("CLK", clk), ("D", d), ("Q", qi)],
            Point { x: 0, y },
        );
        if extra {
            let xn = net(&mut t, top, &nm("xn"));
            cell(
                &mut t,
                top,
                &nm("x"),
                "buf_4",
                &[("A", qi), ("X", xn)],
                Point { x: 10_000, y },
            );
            let zn = net(&mut t, top, &nm("zn"));
            cell(
                &mut t,
                top,
                &nm("r2"),
                "dfxtp_1",
                &[("CLK", clk), ("D", o), ("Q", zn)],
                Point {
                    x: 60_000,
                    y: y + 10_000,
                },
            );
        }
        let u = t
            .add_inst(craft_db::ROOT_SCOPE, n, top, MasterRef::Module(blk))
            .unwrap();
        for (p, x) in [("i", qi), ("o", o)] {
            let pin = t.add_pin(u, p).unwrap();
            t.connect(pin, Some(x)).unwrap();
        }
        blocks.push(u);
        cell(
            &mut t,
            top,
            &nm("r1"),
            "dfxtp_1",
            &[("CLK", clk), ("D", o), ("Q", yy)],
            Point { x: 60_000, y },
        );
        write!(
            text,
            "set_input_delay 1 -clock clk [get_ports d_{n}]\n\
             set_output_delay 1 -clock clk [get_ports y_{n}]\n"
        )
        .unwrap();
    }
    text.push_str(sdc);
    t.set_extension(Arc::new(HierRecord::default().with_block("blk")))
        .unwrap();
    t.add_constraints("t.sdc", "default", common::sdc(&text, "t.sdc"))
        .unwrap();
    let _ = t.commit("top");
    Fx { db, g1, blocks }
}

/// The block alone, the design whose top is the block, with the clock of the top.
fn block_db() -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    let blk = t.add_module("blk");
    t.set_top(Some(blk)).unwrap();
    let (bi, bo) = (net(&mut t, blk, "i"), net(&mut t, blk, "o"));
    port(&mut t, blk, "i", PortDir::Input, bi);
    port(&mut t, blk, "o", PortDir::Output, bo);
    cell(
        &mut t,
        blk,
        "g1",
        "buf_1",
        &[("A", bi), ("X", bo)],
        Point { x: 0, y: 0 },
    );
    t.add_constraints(
        "b.sdc",
        "default",
        common::sdc("create_clock -name clk -period 10\n", "b.sdc"),
    )
    .unwrap();
    let _ = t.commit("block");
    db
}

fn pin_named(d: &Design, inst: InstId, port: &str) -> PinId {
    d.pins_of(inst)
        .into_iter()
        .find(|p| &**d.names.get(d.pins.port.get(p.raw()).raw()) == port)
        .unwrap_or_else(|| panic!("no pin {port}"))
}

/// The committed placement with the locations of the cut pins of the block instances.
struct Pins<'a> {
    base: DesignPlacement<'a>,
    pins: Vec<(PinId, Point)>,
}

impl<'a> Pins<'a> {
    /// The pin `i` of instance `k` where `g1/A` is, and `o` where `g1/X` is, `k` rows up.
    fn of(snap: &'a Snapshot, fx: &Fx) -> Pins<'a> {
        let d = &snap.design;
        let mut pins = Vec::new();
        for (k, &u) in fx.blocks.iter().enumerate() {
            let dy = i32::try_from(k).unwrap() * ROW;
            for (port, leaf) in [("i", "A"), ("o", "X")] {
                let at = d.pin_point(pin_named(d, fx.g1, leaf)).unwrap();
                pins.push((
                    pin_named(d, u, port),
                    Point {
                        x: at.x,
                        y: at.y + dy,
                    },
                ));
            }
        }
        Pins {
            base: DesignPlacement::new(snap),
            pins,
        }
    }

    fn without(snap: &'a Snapshot) -> Pins<'a> {
        Pins {
            base: DesignPlacement::new(snap),
            pins: Vec::new(),
        }
    }
}

impl PlacementView for Pins<'_> {
    fn id(&self) -> u64 {
        self.base.id()
    }
    fn version(&self) -> u64 {
        self.base.version()
    }
    fn moved_since(&self, since: u64) -> Option<Vec<InstId>> {
        self.base.moved_since(since)
    }
    fn inst_place(&self, i: InstId) -> Option<OverlayPlace> {
        self.base.inst_place(i)
    }
    fn io_pin(&self, p: craft_core::id::PortId) -> Option<OverlayPin> {
        self.base.io_pin(p)
    }
    fn generation(&self) -> u32 {
        self.base.generation()
    }
    fn block_pin(&self, p: PinId) -> Option<Point> {
        self.pins.iter().find(|e| e.0 == p).map(|e| e.1)
    }
}

fn job() -> Job {
    Job::new(None)
}

fn flat_timer(snap: &Snapshot) -> Timer {
    let (mut t, _) = Timer::new_placed(
        snap,
        &DesignPlacement::new(snap),
        &mut Estimator::new(),
        &steiner(),
        &WireKnobs::default(),
        None,
        &job(),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&job()).unwrap();
    t
}

/// The block times of the exchange of the top with the block, without a wire.
fn seeds(snap: &Snapshot) -> Arc<Boundary> {
    let block = block_db();
    let w = WireKnobs::default();
    let x = exchange_rounds(
        snap,
        &[&block.snapshot()],
        (&lumped(), &w),
        (SC, MAX_ROUNDS),
        &job(),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    Arc::clone(&x.seeds_blocks)
}

fn cut_timer(snap: &Snapshot, view: &dyn PlacementView, b: &Arc<Boundary>) -> Timer {
    let (mut t, _) = Timer::new_seeded(
        snap,
        &steiner(),
        &WireKnobs::default(),
        view,
        (true, Seeding::Blocks(Arc::clone(b))),
        &job(),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    t.update(&job()).unwrap();
    t
}

fn slew_bits(t: &mut Timer, pin: &str) -> Vec<u64> {
    let v = t.vertex(pin).unwrap_or_else(|| panic!("no pin {pin}"));
    let s = t.slew(v, SC).unwrap();
    s.iter().flatten().map(|x| x.to_bits()).collect()
}

fn arrival_bits(t: &mut Timer, pin: &str) -> Vec<Vec<u64>> {
    let v = t.vertex(pin).unwrap_or_else(|| panic!("no pin {pin}"));
    t.arrival(v, SC)
        .unwrap()
        .iter()
        .map(|(_, a)| a.iter().flatten().map(|x| x.to_bits()).collect())
        .collect()
}

fn slack(t: &mut Timer, pin: &str) -> f64 {
    let v = t.vertex(pin).unwrap_or_else(|| panic!("no pin {pin}"));
    let s = t.slack(v, SC, El::Late).unwrap().unwrap();
    s[0].min(s[1])
}

/// The block used once, cut and seeded, against the flat timer on the same placement: the
/// net that the block loads is the net of the flat design bit for bit, and the net that the
/// block drives is within the stated bound.
#[test]
fn a_block_used_once_gives_the_flat_steiner_values_at_the_cut_nets() {
    let fx = build(&[("b1", false)], "");
    let snap = fx.db.snapshot();
    let mut flat = flat_timer(&snap);
    let view = Pins::of(&snap, &fx);
    let seeds = seeds(&snap);
    let mut cut = cut_timer(&snap, &view, &seeds);
    // Exact: the load of the driver (its arrival and slew move with it) and the slew at the
    // pin, per analysis kind and edge.
    assert_eq!(slew_bits(&mut cut, "b1/i"), slew_bits(&mut flat, "b1/g1/A"));
    assert_eq!(
        slew_bits(&mut cut, "r0_b1/Q"),
        slew_bits(&mut flat, "r0_b1/Q")
    );
    assert_eq!(
        arrival_bits(&mut cut, "r0_b1/Q"),
        arrival_bits(&mut flat, "r0_b1/Q")
    );
    assert_eq!(
        arrival_bits(&mut cut, "b1/i"),
        arrival_bits(&mut flat, "b1/g1/A")
    );
    // Without the capacitance of the block at the cut pin the same net is another net: the
    // fold is what makes it equal.
    let mut bare = (*seeds).clone();
    for ports in bare.blocks.values_mut() {
        for t in ports.values_mut() {
            if let PortTimes::End { load, .. } = t {
                *load = sc_timing::prop::NetLoad::default();
            }
        }
    }
    let mut bare = cut_timer(&snap, &view, &Arc::new(bare));
    assert_ne!(
        slew_bits(&mut bare, "r0_b1/Q"),
        slew_bits(&mut flat, "r0_b1/Q")
    );
    assert_ne!(
        slew_bits(&mut bare, "b1/i"),
        slew_bits(&mut flat, "b1/g1/A")
    );
    // The load read at the cut output pin is the net of the flat design as the driver sees it:
    // the pi model of the net, wire included, the sum of the pin load and the port load.
    let (ctx, _) = cut.cut_boundary(SC).unwrap();
    let PortTimes::End { load, .. } = &ctx.blocks["blk"]["o"] else {
        panic!("an output pin has an end");
    };
    let read = load.pin[0].max(load.pin[1]) + load.port[El::Late.idx()];
    let flat_load = flat
        .driven_load(SC, flat.vertex("b1/g1/X").unwrap())
        .unwrap()
        .unwrap();
    assert!(
        (read - flat_load).abs() < 1e-9,
        "read {read} fF, pi total of the flat net {flat_load} fF"
    );
    // Approximate: the net behind the block.
    let (want, got) = (slack(&mut flat, "r1_b1/D"), slack(&mut cut, "r1_b1/D"));
    assert!(
        got > want && got - want < OUTPUT_SLACK_PS,
        "flat {want} ps, cut {got} ps"
    );
}

/// The reader of the design-rule context takes the worst over the instances: the largest late
/// slew and the smallest early slew at the input pins, the largest load at the output pins,
/// each as the single instance has it.
#[test]
fn two_instances_take_the_worst_slew_and_load() {
    let both = build(&[("b1", false), ("b2", true)], "");
    let one = build(&[("b1", false)], "");
    let two = build(&[("b2", true)], "");
    let ctx_of = |fx: &Fx| -> Boundary {
        let snap = fx.db.snapshot();
        let view = Pins::of(&snap, fx);
        let s = seeds(&snap);
        cut_timer(&snap, &view, &s).cut_boundary(SC).unwrap().0
    };
    let (c, c1, c2) = (ctx_of(&both), ctx_of(&one), ctx_of(&two));
    let start = |b: &Boundary| match &b.blocks["blk"]["i"] {
        PortTimes::Start { slew, .. } => *slew,
        PortTimes::End { .. } => panic!("an input pin has a start"),
    };
    let load = |b: &Boundary| match &b.blocks["blk"]["o"] {
        PortTimes::End { load, .. } => *load,
        PortTimes::Start { .. } => panic!("an output pin has an end"),
    };
    let (s, s1, s2) = (start(&c), start(&c1), start(&c2));
    let mut differ = false;
    for rf in sc_timing::Rf::ALL {
        let late = (El::Late.idx(), rf.idx());
        let early = (El::Early.idx(), rf.idx());
        assert_eq!(
            s[late.0][late.1].to_bits(),
            s1[late.0][late.1].max(s2[late.0][late.1]).to_bits(),
            "late {rf:?}"
        );
        assert_eq!(
            s[early.0][early.1].to_bits(),
            s1[early.0][early.1].min(s2[early.0][early.1]).to_bits(),
            "early {rf:?}"
        );
        differ |= s1[late.0][late.1].to_bits() != s2[late.0][late.1].to_bits();
    }
    assert!(differ, "the two instances see different slews");
    let (l, l1, l2) = (load(&c), load(&c1), load(&c2));
    for rf in sc_timing::Rf::ALL {
        assert_eq!(
            l.pin[rf.idx()].to_bits(),
            l1.pin[rf.idx()].max(l2.pin[rf.idx()]).to_bits(),
            "load {rf:?}"
        );
        assert_ne!(l1.pin[rf.idx()].to_bits(), l2.pin[rf.idx()].to_bits());
    }
}

/// A cut pin with no location keeps the refusal of a wire model; so does a timer rooted at a
/// block.
#[test]
fn an_unlocated_cut_pin_keeps_the_refusal() {
    let fx = build(&[("b1", false)], "");
    let snap = fx.db.snapshot();
    let s = seeds(&snap);
    let none = Pins::without(&snap);
    let e = Timer::new_seeded(
        &snap,
        &steiner(),
        &WireKnobs::default(),
        &none,
        (true, Seeding::Blocks(Arc::clone(&s))),
        &job(),
    )
    .err()
    .unwrap();
    assert_eq!(e.code().as_str(), "TIM0832", "{}", e.message);
    assert!(e.message.contains("b1/"), "{}", e.message);
    // One pin of two located is not enough.
    let mut half = Pins::of(&snap, &fx);
    half.pins.truncate(1);
    let e = Timer::new_seeded(
        &snap,
        &steiner(),
        &WireKnobs::default(),
        &half,
        (true, Seeding::Blocks(Arc::clone(&s))),
        &job(),
    )
    .err()
    .unwrap();
    assert_eq!(e.code().as_str(), "TIM0832", "{}", e.message);
    // A timer rooted at the block has no cut pin to place a load at.
    let block = block_db();
    let bs = block.snapshot();
    let e = Timer::new_seeded(
        &bs,
        &steiner(),
        &WireKnobs::default(),
        &DesignPlacement::new(&bs),
        (false, Seeding::Ports(s)),
        &job(),
    )
    .err()
    .unwrap();
    assert_eq!(e.code().as_str(), "TIM0832", "{}", e.message);
}

fn module_named(d: &Design, name: &str) -> ModuleId {
    (0..d.modules.len())
        .find(|&m| d.modules.is_alive(ModuleId::new(m)) && d.name(*d.modules.name.get(m)) == name)
        .map_or_else(|| panic!("module {name}"), ModuleId::new)
}

/// The rules of the top go to the block: the slew at the cut input pins and the load behind the
/// cut output pins, the worst over the instances.
#[test]
fn the_rules_of_the_top_go_to_the_block() {
    let fx = build(&[("b1", false), ("b2", true)], "");
    let snap = fx.db.snapshot();
    let view = Pins::of(&snap, &fx);
    let s = seeds(&snap);
    let mut cut = cut_timer(&snap, &view, &s);
    let (ctx, _) = cut.cut_boundary(SC).unwrap();
    let blk = module_named(&snap.design, "blk");
    let c = block_rule_constraints(&cut, &snap.design, blk, &ctx).unwrap();
    let cmds: Vec<&Cmd> = c.cmds.iter().map(|k| &k.cmd).collect();
    // The slew at the input port: the worst over the two instances, per edge.
    let PortTimes::Start { slew, .. } = &ctx.blocks["blk"]["i"] else {
        panic!("start");
    };
    let mut seen = 0;
    for c in &cmds {
        if let Cmd::SetInputTransition { value, rf, .. } = c {
            let k = usize::from(matches!(rf, craft_db::constraints::RiseFall::Fall));
            assert_eq!(value.to_bits(), slew[El::Late.idx()][k].to_bits());
            seen += 1;
        }
    }
    assert_eq!(seen, 2, "one per edge");
    // The load at the output port: the worst over the two instances.
    let PortTimes::End { load, .. } = &ctx.blocks["blk"]["o"] else {
        panic!("end");
    };
    let want = load
        .pin
        .iter()
        .map(|p| p + load.port[El::Late.idx()])
        .fold(0.0_f64, f64::max);
    let loads: Vec<f64> = cmds
        .iter()
        .filter_map(|c| match c {
            Cmd::SetLoad { value, .. } => Some(*value),
            _ => None,
        })
        .collect();
    assert_eq!(loads.len(), 1);
    assert_eq!(loads[0].to_bits(), want.to_bits());
    assert!(want > 0.0);
    // The slew-only form has the same transitions and no load.
    let sl = block_slew_constraints(&cut, &snap.design, blk, &ctx).unwrap();
    let transitions = |k: &sc_timing::BlockConstraints| {
        k.cmds
            .iter()
            .filter(|c| matches!(c.cmd, Cmd::SetInputTransition { .. }))
            .count()
    };
    assert_eq!(transitions(&sl), 2);
    assert!(
        sl.cmds
            .iter()
            .all(|c| !matches!(c.cmd, Cmd::SetLoad { .. })),
        "block_slew_constraints emits no set_load"
    );
    // The block timed with the constraints sees the same limits, resolved.
    let copy =
        BlockCopy::new_with_constraints(&fx.db, blk, &c.file, &c.mode, c.cmds.clone()).unwrap();
    let bs = copy.db().snapshot();
    let (b, _) = Timer::new_seeded(
        &bs,
        &lumped(),
        &WireKnobs::default(),
        &DesignPlacement::new(&bs),
        (false, Seeding::Ports(Arc::new(ctx))),
        &job(),
    )
    .unwrap_or_else(|d| panic!("{d:?}"));
    let o = b.vertex("o").unwrap();
    let got = b
        .resolved()
        .out_load
        .iter()
        .find(|l| l.0 == o)
        .map(|l| l.1[El::Late.idx()])
        .unwrap();
    assert_eq!(got.to_bits(), want.to_bits(), "the load at the output port");
}
