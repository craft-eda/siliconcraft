//! The tree of one flat net on hand designs and a hand stage model.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    clippy::single_char_pattern,
    reason = "test code"
)]

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId, ModuleId, NetId};
use craft_db::{Op, PortDir};
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, Src, StageDetail, StageModel, StageSink, Term};
use sc_opt::{
    Hier, Names, NetBuild, NetInput, NetRef, SegInput, Segments, apply, build_net, verify,
};
use sc_steiner::SteinerKnobs;

use crate::common::{World, cell, inst, pin_of, port, sub};

/// The load is the pin capacitance plus `wire` fF per unit of distance to the driver; the slew
/// is 0.
pub(crate) struct Mock {
    pub(crate) wire: f64,
    pub(crate) slew_per_ff: f64,
}

impl StageModel for Mock {
    fn wire_rc(&self) -> (f64, f64) {
        (0.0, self.wire)
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        // The slew of the driver is `slew_per_ff` ps for each fF of load.
        let d = self.stage_detail(cell, at, sinks, 0.0)?;
        let load = d.load_ff[0];
        Ok(StageDetail::uniform(
            load,
            0.0,
            load * self.slew_per_ff,
            sinks.len(),
        ))
    }

    fn stage_detail(
        &self,
        _cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        _in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let wire: f64 = sinks
            .iter()
            .map(|s| f64::from((s.at.x - at.x).abs() + (s.at.y - at.y).abs()) * self.wire)
            .sum();
        Ok(StageDetail::uniform(
            sinks.iter().map(|s| s.cap_ff).sum::<f64>() + wire,
            0.0,
            0.0,
            sinks.len(),
        ))
    }
}

pub(crate) fn buffers(w: &World) -> Vec<BufferCell> {
    let b = |name: &str, area: f64, max_cap: f64| BufferCell {
        cell: cell(&w.libs, name),
        name: name.to_owned(),
        area_um2: area,
        in_cap_ff: 1.0,
        in_fanout: 1.0,
        in_max_trans: f64::INFINITY,
        out_max_cap: max_cap,
        out_max_fanout: f64::INFINITY,
        out_max_trans: f64::INFINITY,
        in_off: Point { x: 0, y: 0 },
        out_off: Point { x: 0, y: 0 },
        width_sites: 0,
    };
    vec![b("BUF1", 2.0, 4.0), b("BUF2", 3.0, 8.0)]
}

pub(crate) fn knobs() -> BuildKnobs {
    BuildKnobs {
        share: 1.0,
        gain: 100.0,
        max_fanout: f64::INFINITY,
        logical: false,
        steiner: SteinerKnobs::new(12, 0.3),
        full: false,
        critical_slack: 0.0,
        vg: false,
        dp_sinks: 64,
        punch: true,
        curve_terms: 8192,
        step_dbu: 1000,
        segments: 0,
    }
}

/// `top`: the driver `g0` (`INV1`) drives `a`; the sinks `s<i>` read it.
struct Star {
    w: World,
    top: ModuleId,
    a: NetId,
    sinks: Vec<InstId>,
}

fn star(n: usize) -> Star {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i0), ("Y", a)]);
    let sinks = (0..n)
        .map(|i| inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]))
        .collect();
    let _ = t.commit("star");
    Star { w, top, a, sinks }
}

/// The input of a net: sink `i` of every segment is at `at(i)`, has `cap` fF.
pub(crate) fn input_of<'a>(
    w: &World,
    segs: &'a Segments,
    at: &dyn Fn(usize) -> Point,
    cap: f64,
    driver: Option<DriverIn>,
    kn: BuildKnobs,
    model: &'a dyn StageModel,
) -> NetInput<'a> {
    let segments = segs
        .segs
        .iter()
        .map(|s| SegInput {
            module_name: "m".into(),
            sinks: (0..s.sinks.len())
                .map(|i| Term {
                    src: Src::Buf(0),
                    at: at(i),
                    cap_ff: cap,
                    fanout: 1.0,
                    max_trans: f64::INFINITY,
                    q_ps: 0.0,
                    timed: true,
                    pts: None,
                })
                .collect(),
            port_loads: vec![(0.0, 0.0); s.ports.len()],
            port_at: vec![None; s.ports.len()],
            parent_inst: None,
            block: false,
            port_out: vec![true; s.ports.len()],
            port_terms: vec![None; s.ports.len()],
            // The driver is at the origin; any other entry is among its sinks.
            entry_at: if s.sinks.is_empty() || matches!(s.entry, sc_opt::Entry::Driver(_)) {
                Point { x: 0, y: 0 }
            } else {
                sc_buffer::cluster::centroid((0..s.sinks.len()).map(at))
            },
        })
        .collect();
    NetInput {
        net_name: "a".into(),
        segs,
        segments,
        driver,
        buffers: buffers(w),
        model,
        knobs: kn,
        root_stage: false,
        keep_port: None,
        keep_driver: false,
        crit: None,
    }
}

pub(crate) fn count(code: &str, b: &NetBuild) -> usize {
    b.notes.iter().filter(|n| n.code().as_str() == code).count()
}

/// Sinks per new net that holds pins, in net order.
fn cluster_sizes(b: &NetBuild) -> Vec<usize> {
    let mut m: BTreeMap<u32, usize> = BTreeMap::new();
    for mv in &b.plan.moves {
        if let NetRef::New(k) = mv.to {
            *m.entry(k).or_default() += 1;
        }
    }
    m.into_values().collect()
}

/// A driver with a capacitance limit and no other limit; the model ignores its cell.
pub(crate) fn driver(max_cap: f64) -> DriverIn {
    DriverIn {
        cell: LibCellId::new(0),
        out_pin: 0,
        pin: 0,
        max_trans: f64::INFINITY,
        max_cap,
        max_fanout: f64::INFINITY,
    }
}

pub(crate) const DRIVER_CAP: f64 = 3.0;

#[test]
fn eight_sinks_in_two_corners_give_two_buffers_at_their_centroids() {
    let s = star(8);
    let snap = s.w.db.snapshot();
    let libs0 = s.w.libs.clone();
    let hier = Hier::new(&snap.design, &libs0).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |i: usize| {
        let (cx, cy) = if i < 4 { (0, 0) } else { (100_000, 100_000) };
        Point {
            x: cx + 10 * (i as i32 % 2),
            y: cy + 10 * ((i as i32 / 2) % 2),
        }
    };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    // A cluster holds at most four sinks of 2 fF (a stage of the largest buffer drives 8 fF).
    let input = input_of(&s.w, &segs, &at, 2.0, Some(driver(DRIVER_CAP)), knobs(), &m);
    let b = build_net(&input).unwrap();
    assert!(b.notes.is_empty(), "{:?}", b.notes);
    assert_eq!(b.plan.buffers.len(), 2);
    assert_eq!(cluster_sizes(&b), [4, 4]);
    let ats: Vec<_> = b.plan.buffers.iter().map(|x| x.at).collect();
    assert_eq!(
        ats,
        [
            Point { x: 5, y: 5 },
            Point {
                x: 100_005,
                y: 100_005
            }
        ]
    );
    // Names follow the plan: `g0` is the driver, so the buffers are `g1` and `g2`, the nets
    // `sc_hfn0` and `sc_hfn1`.
    let mut names = Names::scan(&snap.design, &[s.top]);
    let libs = s.w.libs.clone();
    let mut w = s.w;
    let mut t = w.db.begin();
    let applied = apply(
        &mut t,
        &libs,
        &mut names,
        &[b.plan],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    let d = t.design();
    let got: Vec<String> = applied
        .buffers
        .iter()
        .map(|(i, _)| d.inst_name(i).into_owned())
        .collect();
    assert_eq!(got, ["g1", "g2"]);
    let nets: Vec<String> = applied
        .nets
        .iter()
        .map(|n| d.net_name(n).into_owned())
        .collect();
    assert_eq!(nets, ["sc_hfn0", "sc_hfn1"]);
    verify(&hier, &t).unwrap();
}

/// Pins the cluster bound: ten 1 fF sinks and a stage of 8 fF give clusters of 8 and 2. A bound
/// that is one terminal off (a cluster of 7, or of 9) fails this.
#[test]
fn the_cluster_bound_is_exact() {
    let s = star(10);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |i: usize| Point {
        x: i as i32 * 10,
        y: 0,
    };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), knobs(), &m);
    let b = build_net(&input).unwrap();
    assert_eq!(cluster_sizes(&b), [8, 2]);
    // The cluster of eight needs the large buffer; the cluster of two takes the small one.
    let cells: Vec<_> = b.plan.buffers.iter().map(|x| x.cell).collect();
    assert_eq!(cells, [cell(&s.w.libs, "BUF2"), cell(&s.w.libs, "BUF1")]);
}

#[test]
fn a_net_the_driver_can_serve_is_untouched() {
    let s = star(3);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let at = |_| Point { x: 0, y: 0 };
    let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), knobs(), &m);
    let b = build_net(&input).unwrap();
    assert!(b.plan.buffers.is_empty() && b.plan.moves.is_empty() && b.plan.nets.is_empty());
    assert!(b.notes.is_empty());
}

#[test]
fn terminals_too_far_apart_stop_with_opt0018() {
    let s = star(2);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    // 1 fF per unit of distance: two sinks 1000 apart load a stage with 1000 fF.
    let m = Mock {
        wire: 1.0,
        slew_per_ff: 0.0,
    };
    let at = |i: usize| Point {
        x: i as i32 * 1000,
        y: 0,
    };
    let drv = driver(1.5);
    let input = input_of(&s.w, &segs, &at, 1.0, Some(drv), knobs(), &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0018", &b), 1, "{:?}", b.notes);
    assert!(b.notes[0].message.contains("2"), "{}", b.notes[0].message);
    assert!(b.plan.buffers.is_empty());
    assert_eq!(b.levels, 0);
}

#[test]
fn a_sink_too_large_for_every_buffer_goes_alone_with_opt0016() {
    let s = star(3);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let at = |_| Point { x: 0, y: 0 };
    // 20 fF is above the 8 fF of the largest buffer.
    let input = input_of(
        &s.w,
        &segs,
        &at,
        20.0,
        Some(driver(DRIVER_CAP)),
        knobs(),
        &m,
    );
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0016", &b), 3, "{:?}", b.notes);
    assert!(
        b.notes[0].message.contains("BUF2"),
        "{}",
        b.notes[0].message
    );
    // Each sink has its own buffer, the largest one.
    assert_eq!(b.plan.buffers.len(), 3);
    assert!(
        b.plan
            .buffers
            .iter()
            .all(|x| x.cell == cell(&s.w.libs, "BUF2"))
    );
}

#[test]
fn logical_topology_cuts_by_pin_id_whatever_the_positions() {
    let s = star(10);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    // The positions alternate far apart; the logical order ignores them.
    let at = |i: usize| Point {
        x: (i as i32 % 2) * 1_000_000,
        y: 0,
    };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.logical = true;
    let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(cluster_sizes(&b), [8, 2]);
    let first: Vec<_> = b.plan.moves.iter().take(8).map(|m| m.pin).collect();
    let want: Vec<_> = s.sinks[..8]
        .iter()
        .map(|&i| pin_of(&snap.design, i, "A"))
        .collect();
    assert_eq!(first, want);
}

/// The upward case: the driver is in `m1`, 3000 sinks are in `top`, and `m1` has one local sink.
struct UpBig {
    w: World,
    m1: ModuleId,
    n1: NetId,
    y: InstId,
    local: InstId,
}

fn up_big(n: usize) -> UpBig {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", m1).unwrap();
    let i1 = t.add_net(craft_db::ROOT_SCOPE, "i1", m1).unwrap();
    port(&mut t, m1, "q", PortDir::Output, n1);
    let y = inst(&w.libs, &mut t, m1, "y", "INV1", &[("A", i1), ("Y", n1)]);
    let local = inst(&w.libs, &mut t, m1, "local", "INV1", &[("A", n1)]);
    for i in 0..n {
        inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]);
    }
    sub(&mut t, top, "c1", m1, &[("q", a)]);
    let _ = t.commit("up");
    UpBig {
        w,
        m1,
        n1,
        y,
        local,
    }
}

#[test]
fn upward_the_parent_gets_clusters_and_the_child_a_buffer_in_front_of_its_port_net() {
    let mut u = up_big(3000);
    let snap = u.w.db.snapshot();
    let hier = Hier::new(&snap.design, &u.w.libs).unwrap();
    let segs = hier.segments(u.n1).unwrap();
    assert_eq!(segs.segs.len(), 2);
    let at = |i: usize| Point {
        x: (i as i32 % 55) * 20,
        y: (i as i32 / 55) * 20,
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let input = input_of(&u.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), knobs(), &m);
    let b = build_net(&input).unwrap();
    assert!(b.notes.is_empty(), "{:?}", b.notes);
    assert!(b.levels >= 3, "levels {}", b.levels);
    // Apply and verify; the log has no `ConnectPort`.
    let mut names = Names::scan(&snap.design, &[ModuleId::new(0), u.m1]);
    let mut t = u.w.db.begin();
    apply(
        &mut t,
        &u.w.libs,
        &mut names,
        &[b.plan],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    verify(&hier, &t).unwrap();
    assert!(
        !t.ops()
            .unwrap()
            .iter()
            .any(|o: &Op| matches!(o, Op::ConnectPort { .. })),
        "a port was rebound"
    );
    // The driver's pin moved to a new net; a buffer in `m1` drives the port net from it; the
    // local sink moves to that net too, and the port stays on `n1`.
    let d = t.design();
    let ypin = pin_of(d, u.y, "Y");
    let ynet = (*d.pins.net.get(ypin.raw())).unwrap();
    assert_ne!(ynet, u.n1);
    assert_eq!(*d.nets.parent.get(ynet.raw()), u.m1);
    let lpin = pin_of(d, u.local, "A");
    assert_eq!(
        *d.pins.net.get(lpin.raw()),
        Some(ynet),
        "the local sink shares the driver net with the buffer input"
    );
    let into_n1: Vec<_> = d
        .net_pins()
        .row(u.n1.index())
        .iter()
        .copied()
        .filter(|&p| {
            let i = *d.pins.inst.get(p.raw());
            d.inst_name(i).starts_with('g')
        })
        .collect();
    assert_eq!(into_n1.len(), 1, "one buffer drives the port net");
}

/// The world of the two-port test: `top` instantiates `m1` (`c1`); `y` drives `n1` in `m1`,
/// bound to the output ports `q1` and `q2`, which lead to `a` and `b` of `top`, each with
/// `sinks` 1 fF sinks.
pub(crate) struct TwoPorts {
    pub(crate) w: World,
    pub(crate) m1: ModuleId,
    pub(crate) n1: NetId,
    pub(crate) c1: InstId,
    pub(crate) y: InstId,
    pub(crate) top: ModuleId,
    pub(crate) a: NetId,
    pub(crate) b: NetId,
    /// A net of `m1` with another driver, `z`.
    pub(crate) other: NetId,
}

pub(crate) fn two_ports(sinks: usize) -> TwoPorts {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let (a, b2) = (
        t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap(),
    );
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", m1).unwrap();
    let i1 = t.add_net(craft_db::ROOT_SCOPE, "i1", m1).unwrap();
    port(&mut t, m1, "q1", PortDir::Output, n1);
    port(&mut t, m1, "q2", PortDir::Output, n1);
    let y = inst(&w.libs, &mut t, m1, "y", "INV1", &[("A", i1), ("Y", n1)]);
    let other = t.add_net(craft_db::ROOT_SCOPE, "other", m1).unwrap();
    inst(&w.libs, &mut t, m1, "z", "INV1", &[("A", i1), ("Y", other)]);
    for i in 0..sinks {
        inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]);
        inst(&w.libs, &mut t, top, &format!("t{i}"), "INV1", &[("A", b2)]);
    }
    let c1 = sub(&mut t, top, "c1", m1, &[("q1", a), ("q2", b2)]);
    let _ = t.commit("two ports");
    TwoPorts {
        w,
        m1,
        n1,
        c1,
        y,
        top,
        a,
        b: b2,
        other,
    }
}

#[test]
fn fixed_port_boundaries_beyond_one_stage_are_opt0024() {
    // `m1` drives `n1`, bound to two output ports; each leads to a net with five 1 fF sinks.
    // Each segment exposes 5 fF, one stage drives 8 fF, the two ports together put 10 fF on
    // `n1`, and the driver drives 4 fF. Both nets also leave the design through a port of `top`
    // (no load), so their sinks cannot be pulled to the driver.
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let (a, b2) = (
        t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap(),
    );
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", m1).unwrap();
    let i1 = t.add_net(craft_db::ROOT_SCOPE, "i1", m1).unwrap();
    port(&mut t, m1, "q1", PortDir::Output, n1);
    port(&mut t, m1, "q2", PortDir::Output, n1);
    inst(&w.libs, &mut t, m1, "y", "INV1", &[("A", i1), ("Y", n1)]);
    for i in 0..5 {
        inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]);
        inst(&w.libs, &mut t, top, &format!("t{i}"), "INV1", &[("A", b2)]);
    }
    sub(&mut t, top, "c1", m1, &[("q1", a), ("q2", b2)]);
    port(&mut t, top, "oa", PortDir::Output, a);
    port(&mut t, top, "ob", PortDir::Output, b2);
    let _ = t.commit("two ports");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(n1).unwrap();
    let at = |_| Point { x: 0, y: 0 };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let drv = driver(4.0);
    let input = input_of(&w, &segs, &at, 1.0, Some(drv), knobs(), &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0024", &b), 1, "{:?}", b.notes);
    assert!(b.plan.buffers.is_empty());
    let msg = &b.notes[0].message;
    // The message names the test that failed, with its numbers, and why no port was punched.
    for want in [
        "the 2 fixed port boundaries put 10 fF of pin load",
        "do not fit one stage of `BUF2`: the pin load 10 fF is above the limit 8 fF",
        "no new port: the module is the top; no load behind the fixed ports can move to the \
         entry",
        "they stay on the net over the limit and the tree is built around them",
    ] {
        assert!(msg.contains(want), "{want}: {msg}");
    }
}

/// The driver is in a grandchild and the middle module has no sink of its own: its entry has no
/// place of its own, so it must not fall to the die corner (a false `OPT0024`).
#[test]
fn a_middle_module_without_sinks_is_not_placed_at_the_corner() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let mid = t.add_module("mid");
    let gc = t.add_module("gc");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let nm = t.add_net(craft_db::ROOT_SCOPE, "nm", mid).unwrap();
    let ng = t.add_net(craft_db::ROOT_SCOPE, "ng", gc).unwrap();
    let ig = t.add_net(craft_db::ROOT_SCOPE, "ig", gc).unwrap();
    port(&mut t, gc, "q", PortDir::Output, ng);
    port(&mut t, mid, "r", PortDir::Output, nm);
    inst(&w.libs, &mut t, gc, "y", "INV1", &[("A", ig), ("Y", ng)]);
    sub(&mut t, mid, "g1", gc, &[("q", nm)]);
    sub(&mut t, top, "m1", mid, &[("r", a)]);
    for i in 0..600 {
        inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]);
    }
    let _ = t.commit("deep");
    let snap = w.db.snapshot();
    let libs = w.libs.clone();
    let hier = Hier::new(&snap.design, &libs).unwrap();
    let segs = hier.segments(ng).unwrap();
    assert_eq!(segs.segs.len(), 3);
    // The sinks are far from the origin; a stage from the origin to them is over the limit.
    let at = |i: usize| Point {
        x: 500_000 + (i as i32 % 25) * 20,
        y: 500_000 + (i as i32 / 25) * 20,
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut input = input_of(&w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), knobs(), &m);
    // The driver sits next to its sinks.
    input.segments[0].entry_at = Point {
        x: 500_000,
        y: 500_000,
    };
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
}

/// A weak driver with a loose capacitance limit: only its transition limit makes the tree.
#[test]
fn the_transition_of_the_driver_stage_makes_a_level() {
    let s = star(20);
    let snap = s.w.db.snapshot();
    let libs = s.w.libs.clone();
    let hier = Hier::new(&snap.design, &libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |_| Point { x: 0, y: 0 };
    // 1 ps per fF: 20 sinks of 1 fF give 20 ps at the driver, above 0.9 times 10 ps.
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 1.0,
    };
    let mut drv = driver(100.0);
    drv.max_trans = 10.0;
    let input = input_of(&s.w, &segs, &at, 1.0, Some(drv), knobs(), &m);
    let b = build_net(&input).unwrap();
    assert!(!b.plan.buffers.is_empty(), "the driver stage was not split");
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    // The same driver without the limit keeps the sinks.
    let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(100.0)), knobs(), &m);
    let b = build_net(&input).unwrap();
    assert!(b.plan.buffers.is_empty());
}

/// A fixed-seed generator for the random placements.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, m: u64) -> i32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        i32::try_from((self.0 >> 33) % m).unwrap()
    }
}

/// Nets of 1000, 10,000 and 40,000 sinks on a grid and at random places: every buffer chain
/// ends at the driver's net, no pin moves twice, and every stage of the plan meets the
/// capacitance limit of its buffer and the driver meets its own (stage model of the hand
/// library: the pin capacitances plus a small wire load).
#[test]
fn generated_nets_are_served_by_stages_within_their_limits() {
    // `curve` 64: every level above 64 terminals is ordered along the Hilbert curve.
    for (n, random, curve) in [1000_usize, 10_000, 40_000]
        .into_iter()
        .flat_map(|n| [(n, false), (n, true)])
        .flat_map(|(n, r)| [(n, r, 8192_usize), (n, r, 64)])
    {
        {
            let s = star(n);
            let snap = s.w.db.snapshot();
            let libs = s.w.libs.clone();
            let hier = Hier::new(&snap.design, &libs).unwrap();
            let segs = hier.segments(s.a).unwrap();
            let mut rng = Lcg(20_261_104 + n as u64);
            let width = 1 + (n as f64).sqrt() as usize;
            let places: Vec<Point> = (0..n)
                .map(|i| {
                    if random {
                        Point {
                            x: rng.next(2_000_000),
                            y: rng.next(2_000_000),
                        }
                    } else {
                        Point {
                            x: i32::try_from(i % width).unwrap() * 2000,
                            y: i32::try_from(i / width).unwrap() * 2000,
                        }
                    }
                })
                .collect();
            let at = |i: usize| places[i];
            let m = Mock {
                wire: 0.000_001,
                slew_per_ff: 0.0,
            };
            let k = BuildKnobs {
                curve_terms: curve,
                ..knobs()
            };
            let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(30.0)), k, &m);
            let b = build_net(&input).unwrap();
            assert_eq!(count("OPT0018", &b), 0, "{n} {random}: {:?}", b.notes);
            // The load of each new net: the pins that moved to it and the inputs of buffers.
            let mut load = vec![0.0_f64; b.plan.nets.len()];
            let mut moved = std::collections::BTreeSet::new();
            for mv in &b.plan.moves {
                assert!(moved.insert(mv.pin), "a pin moves twice");
                if let NetRef::New(k) = mv.to {
                    load[k as usize] += 1.0;
                }
            }
            // Pins that stay on the net of the driver, and buffer inputs on it.
            let mut root = (n - moved.len()) as f64;
            for bf in &b.plan.buffers {
                match bf.input {
                    NetRef::New(k) => load[k as usize] += 1.0,
                    NetRef::Existing(_) => root += 1.0,
                }
            }
            for bf in &b.plan.buffers {
                let NetRef::New(k) = bf.output else {
                    panic!("a buffer drives an existing net")
                };
                let limit = if bf.cell == cell(&s.w.libs, "BUF1") {
                    4.0
                } else {
                    8.0
                };
                assert!(
                    load[k as usize] <= limit,
                    "{n} {random}: a stage of {} fF on a buffer of {limit} fF",
                    load[k as usize]
                );
            }
            assert!(root <= 30.0, "{n} {random}: the driver sees {root} fF");
            // Every buffer chain ends at the net of the driver.
            let driver_of: BTreeMap<u32, usize> = b
                .plan
                .buffers
                .iter()
                .enumerate()
                .filter_map(|(i, bf)| match bf.output {
                    NetRef::New(k) => Some((k, i)),
                    NetRef::Existing(_) => None,
                })
                .collect();
            for k in 0..b.plan.nets.len() {
                let mut at_net = NetRef::New(u32::try_from(k).unwrap());
                let mut hops = 0;
                while let NetRef::New(j) = at_net {
                    at_net = b.plan.buffers[driver_of[&j]].input;
                    hops += 1;
                    assert!(hops <= 64, "a loop in the tree");
                }
            }
        }
    }
}

/// The mock with a buffer delay of 1 ps per stage.
struct Slow(Mock);

impl StageModel for Slow {
    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.0.driver_stage_detail(cell, out_pin, driver, at, sinks)
    }

    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let mut d = self.0.stage_detail(cell, at, sinks, in_slew_ps)?;
        d.delay_ps = [1.0; 2];
        Ok(d)
    }

    fn wire_rc(&self) -> (f64, f64) {
        self.0.wire_rc()
    }
}

fn moved(b: &NetBuild, pin: craft_core::id::PinId) -> bool {
    b.plan.moves.iter().any(|m| m.pin == pin)
}

/// Ten sinks on a line; the sink with index 3 is critical (slack -5 ps) in mode `full`.
fn full_case(builder_vg: bool, full: bool) -> (NetBuild, bool) {
    let s = star(10);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |i: usize| Point {
        x: i as i32 * 10,
        y: 0,
    };
    let m = Slow(Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    });
    let mut kn = knobs();
    kn.full = full;
    kn.vg = builder_vg;
    let mut input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), kn, &m);
    for t in &mut input.segments[0].sinks {
        t.q_ps = 100.0;
    }
    input.segments[0].sinks[3].q_ps = -5.0;
    let b = build_net(&input).unwrap();
    let critical = segs.segs[0].sinks[3];
    let is_moved = moved(&b, critical);
    (b, is_moved)
}

/// Mode `full` keeps the critical sink on the driver net (depth 1): the cluster builder holds
/// it out of the clusters, the dynamic program leaves it unbuffered because a buffer costs
/// 1 ps. Without mode `full` the same sink is clustered.
#[test]
fn mode_full_puts_the_most_critical_sink_at_depth_1() {
    for vg in [false, true] {
        let (b, is_moved) = full_case(vg, true);
        assert!(!b.plan.buffers.is_empty(), "vg {vg}");
        assert!(
            !is_moved,
            "vg {vg}: the critical sink was moved behind a buffer"
        );
        assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    }
    let (_, is_moved) = full_case(false, false);
    assert!(is_moved, "without mode full the sink is clustered");
}

#[test]
fn a_net_above_dp_sinks_is_opt0017_and_goes_to_the_cluster_builder() {
    let s = star(10);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |i: usize| Point {
        x: i as i32 * 10,
        y: 0,
    };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.vg = true;
    kn.dp_sinks = 9;
    let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0017", &b), 1, "{:?}", b.notes);
    assert!(
        b.notes[0].message.contains("10") && b.notes[0].message.contains('9'),
        "{}",
        b.notes[0].message
    );
    // The cluster builder's result.
    assert_eq!(cluster_sizes(&b), [8, 2]);
    assert_eq!(b.vg_work, 0);
    // At the limit the dynamic program takes it.
    let mut kn = knobs();
    kn.vg = true;
    kn.dp_sinks = 10;
    let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0017", &b), 0, "{:?}", b.notes);
    assert!(b.vg_work > 0);
    assert!(cluster_sizes(&b).iter().all(|&n| n <= 8));
    // Same plan on a second run.
    let again = build_net(&input).unwrap();
    assert_eq!(format!("{:?}", b.plan), format!("{:?}", again.plan));
}

/// A two-point net across a large die: the sink is 100,000 units from the driver, 0.0001 fF
/// per unit. One stage of the driver (3 fF) reaches 20,000 units, one of `BUF1` (4 fF) 30,000
/// and one of `BUF2` (8 fF) 70,000. The cluster builder alone cannot reduce one terminal
/// (`OPT0018`); the repeaters bridge it.
#[test]
fn a_long_two_point_net_gets_a_repeater_chain_meeting_the_limits() {
    let s = star(1);
    let snap = s.w.db.snapshot();
    let libs0 = s.w.libs.clone();
    let hier = Hier::new(&snap.design, &libs0).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |_| Point { x: 100_000, y: 0 };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.step_dbu = 20_000;
    let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    assert!(b.plan.buffers.len() >= 2, "{:?}", b.plan.buffers);
    // The stages: the driver, then each buffer to the next one or the sink.
    let mut chain: Vec<(i32, f64)> = b
        .plan
        .buffers
        .iter()
        .map(|x| {
            let lim = if x.cell == cell(&s.w.libs, "BUF1") {
                4.0
            } else {
                8.0
            };
            (x.at.x, lim)
        })
        .collect();
    chain.sort_by_key(|c| c.0);
    let load = |from: i32, to: i32| 1.0 + 0.0001 * f64::from(to - from);
    assert!(load(0, chain[0].0) <= DRIVER_CAP + 1e-9);
    for w in chain.windows(2) {
        assert!(load(w[0].0, w[1].0) <= w[0].1 + 1e-9, "{chain:?}");
    }
    let last = chain[chain.len() - 1];
    assert!(load(last.0, 100_000) <= last.1 + 1e-9, "{chain:?}");
    assert!(b.vg_work > 0 && b.vg_candidates > 0);
    // The edit passes the self-check.
    let mut names = Names::scan(&snap.design, &[s.top]);
    let libs = s.w.libs.clone();
    let mut w = s.w;
    let mut t = w.db.begin();
    apply(
        &mut t,
        &libs,
        &mut names,
        &[b.plan],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    verify(&hier, &t).unwrap();
}

/// The driver `y` of `m1` drives the output port `q`, which leads to three 1 fF sinks of `top`
/// 100,000 units away, 0.0001 fF per unit; no port can be punched. The fixed load (3 fF at the
/// sinks) fits one stage of `BUF2` (8 fF) at its own place, but not with the 10 fF of wire from
/// the driver. A buffer at the sinks drives the port net and repeaters reach it from the driver,
/// each stage within its limit.
#[test]
fn a_long_wire_to_a_small_fixed_port_gets_repeaters() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", m1).unwrap();
    let i1 = t.add_net(craft_db::ROOT_SCOPE, "i1", m1).unwrap();
    port(&mut t, m1, "q", PortDir::Output, n1);
    inst(&w.libs, &mut t, m1, "y", "INV1", &[("A", i1), ("Y", n1)]);
    for i in 0..3 {
        inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]);
    }
    sub(&mut t, top, "c1", m1, &[("q", a)]);
    let _ = t.commit("far port");
    let snap = w.db.snapshot();
    let libs = w.libs.clone();
    let hier = Hier::new(&snap.design, &libs).unwrap();
    let segs = hier.segments(n1).unwrap();
    assert_eq!(segs.segs.len(), 2);
    let at = |_| Point { x: 100_000, y: 0 };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.step_dbu = 20_000;
    kn.punch = false;
    let input = input_of(&w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0024", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    // The buffer at the sinks drives the port net; the others are the chain to it.
    let far: Vec<_> = b
        .plan
        .buffers
        .iter()
        .filter(|x| x.output == NetRef::Existing(n1))
        .collect();
    assert_eq!(far.len(), 1, "{:?}", b.plan.buffers);
    assert_eq!(far[0].at, Point { x: 100_000, y: 0 });
    assert!(b.plan.buffers.len() >= 3, "{:?}", b.plan.buffers);
    // Every stage meets its limit: the driver to the first buffer, each buffer to the next and
    // the far one to the three sinks at its own place.
    let mut chain: Vec<(i32, f64)> = b
        .plan
        .buffers
        .iter()
        .map(|x| {
            let lim = if x.cell == cell(&w.libs, "BUF1") {
                4.0
            } else {
                8.0
            };
            (x.at.x, lim)
        })
        .collect();
    chain.sort_by_key(|c| c.0);
    let load = |from: i32, to: i32| 1.0 + 0.0001 * f64::from(to - from);
    assert!(load(0, chain[0].0) <= DRIVER_CAP + 1e-9, "{chain:?}");
    for c in chain.windows(2) {
        assert!(load(c[0].0, c[1].0) <= c[0].1 + 1e-9, "{chain:?}");
    }
    // The edit passes the self-check; no port is added.
    let mut names = Names::scan(&snap.design, &[top, m1]);
    let mut t = w.db.begin();
    apply(
        &mut t,
        &libs,
        &mut names,
        &[b.plan],
        &[],
        craft_db::InstOrigin::Repair,
        &craft_db::dont_touch::DontTouch::none(),
    )
    .unwrap();
    verify(&hier, &t).unwrap();
    assert!(
        !t.ops()
            .unwrap()
            .iter()
            .any(|o: &Op| matches!(o, Op::ConnectPort { .. })),
        "a port was bound"
    );
}

/// What still cannot be met keeps `OPT0018`, with the reason: here the candidate step is
/// coarser than the net.
#[test]
fn opt0018_names_the_reason_when_the_repeaters_cannot_bridge() {
    let s = star(1);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |_| Point { x: 100_000, y: 0 };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.step_dbu = 200_000;
    let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0018", &b), 1, "{:?}", b.notes);
    assert!(
        b.notes[0].message.contains("no placement of buffers"),
        "{}",
        b.notes[0].message
    );
    assert!(b.plan.buffers.is_empty());
}

/// Under `select = stage` two terminals 40,000 units to each side of the driver give it 10 fF: more
/// than one stage of `BUF2` (8 fF), and no cluster and no repeater takes one away. The driver
/// holds 100 fF, so the net breaks no rule: no `OPT0018`, and the bound it exceeds is given back.
/// With a driver of 9 fF the same net is over a limit.
#[test]
fn a_root_above_one_stage_within_the_limits_of_its_driver_is_no_warning() {
    let s = star(2);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |i: usize| Point {
        x: if i == 0 { -40_000 } else { 40_000 },
        y: 0,
    };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.step_dbu = 200_000;
    let mut input = input_of(&s.w, &segs, &at, 1.0, Some(driver(100.0)), kn, &m);
    input.root_stage = true;
    let b = build_net(&input).unwrap();
    assert!(b.notes.is_empty(), "{:?}", b.notes);
    assert!(b.plan.buffers.is_empty());
    let over = b.root_over.expect("the root is above one stage");
    assert_eq!(
        over.to_string(),
        "the load with the wire, 10 fF, is above the limit 8 fF"
    );

    input.driver = Some(driver(9.0));
    let b = build_net(&input).unwrap();
    assert!(b.root_over.is_none());
    assert_eq!(count("OPT0018", &b), 1, "{:?}", b.notes);
    assert!(
        b.notes[0].message.contains(
            "the driver does not carry them: the load with the wire, 10 fF, is above the limit 9 fF"
        ),
        "{}",
        b.notes[0].message
    );
}

/// A driver whose slew is above its limit with one buffer input at its pin (1 ps for each fF
/// against a limit of 0.5 ps) is named as that, not as terminals that are too far apart.
#[test]
fn a_driver_over_its_slew_limit_at_any_load_is_named() {
    let s = star(1);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |_| Point { x: 100_000, y: 0 };
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 1.0,
    };
    let mut kn = knobs();
    kn.step_dbu = 20_000;
    let mut d = driver(DRIVER_CAP);
    d.max_trans = 0.5;
    let input = input_of(&s.w, &segs, &at, 1.0, Some(d), kn, &m);
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    assert_eq!(count("OPT0301", &b), 1, "{:?}", b.notes);
    assert!(
        b.notes[0].message.contains(
            "the slew of the driver is 1 ps with one input of `BUF1` at its pin, above the limit 0.5 ps"
        ),
        "{}",
        b.notes[0].message
    );
    assert!(b.plan.buffers.is_empty());
}

/// In mode `full` with every sink critical, the hold-out is bounded by half a stage: the rest
/// is clustered and the driver is served.
#[test]
fn mode_full_with_every_sink_critical_still_clusters() {
    let s = star(10);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let at = |i: usize| Point {
        x: i as i32 * 10,
        y: 0,
    };
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let mut kn = knobs();
    kn.full = true;
    let mut input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), kn, &m);
    for (i, t) in input.segments[0].sinks.iter_mut().enumerate() {
        t.q_ps = -10.0 + i as f64;
    }
    let b = build_net(&input).unwrap();
    assert_eq!(count("OPT0018", &b), 0, "{:?}", b.notes);
    assert!(!b.plan.buffers.is_empty());
    // The least critical sink is clustered.
    assert!(moved(&b, segs.segs[0].sinks[9]));
}

/// A level above `curve_terms` is ordered along the curve, equal places in input order; at or
/// below it the Steiner tree order stays.
#[test]
fn a_level_above_curve_terms_is_ordered_along_the_curve() {
    use sc_buffer::cluster::{Cx, curve_order};
    let w = star(1).w;
    let bufs = buffers(&w);
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let term = |x: i32, y: i32| Term {
        src: Src::Outer,
        at: Point { x, y },
        cap_ff: 1.0,
        fanout: 1.0,
        max_trans: f64::INFINITY,
        q_ps: 0.0,
        timed: true,
        pts: None,
    };
    // A 2 by 2 grid given in the order lower right, upper right, lower left, upper left, and a
    // second terminal on the lower left place.
    let terms = [
        term(10, 0),
        term(10, 10),
        term(0, 0),
        term(0, 10),
        term(0, 0),
    ];
    assert_eq!(curve_order(&terms), [2, 4, 3, 1, 0]);
    let lut = sc_steiner::Lut::load().unwrap();
    let order = |curve: usize| {
        let k = BuildKnobs {
            curve_terms: curve,
            ..knobs()
        };
        let cx = Cx {
            model: &m,
            bmax: &bufs[1],
            knobs: &k,
            lut,
        };
        cx.order(Point { x: 0, y: 0 }, &terms)
    };
    assert_eq!(order(4), [2, 4, 3, 1, 0]);
    let tree = order(5);
    let mut sorted = tree.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, [0, 1, 2, 3, 4]);
    assert_ne!(tree, [2, 4, 3, 1, 0], "the tree order at the bound");
}

/// The measurement behind `opt.buffer.curve_terms` (ignored; release build:
/// `nix develop -c cargo nextest run -p sc-opt --release --run-ignored only measure_order`):
/// the time of `Cx::order` along the Steiner tree and along the Hilbert curve for levels of
/// 1024 to 65,536 terminals at random places in a square of 2 mm (fixed seed), the best of
/// three runs each, with the timer's default tree parameters (`timing.pd_degree` 11,
/// `timing.pd_alpha` 0.45).
#[test]
#[ignore = "a measurement; prints a table"]
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
fn measure_order() {
    use sc_buffer::cluster::Cx;
    let w = star(1).w;
    let bufs = buffers(&w);
    let m = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    let lut = sc_steiner::Lut::load().unwrap();
    println!("terminals | tree ms | curve ms");
    for n in [1024_usize, 2048, 4096, 8192, 16_384, 32_768, 65_536] {
        let mut rng = Lcg(20_261_106 + n as u64);
        let terms: Vec<Term> = (0..n)
            .map(|_| Term {
                src: Src::Outer,
                at: Point {
                    x: rng.next(2_000_000),
                    y: rng.next(2_000_000),
                },
                cap_ff: 1.0,
                fanout: 1.0,
                max_trans: f64::INFINITY,
                q_ps: 0.0,
                timed: true,
                pts: None,
            })
            .collect();
        let time = |curve: usize| {
            let k = BuildKnobs {
                curve_terms: curve,
                steiner: SteinerKnobs::new(11, 0.45),
                ..knobs()
            };
            let cx = Cx {
                model: &m,
                bmax: &bufs[1],
                knobs: &k,
                lut,
            };
            (0..3)
                .map(|_| {
                    let t0 = std::time::Instant::now();
                    let o = cx.order(Point { x: 0, y: 0 }, &terms);
                    assert_eq!(o.len(), n);
                    t0.elapsed().as_secs_f64() * 1000.0
                })
                .fold(f64::INFINITY, f64::min)
        };
        println!("{n} | {:.1} | {:.1}", time(usize::MAX), time(0));
    }
}

/// A stage model that counts the sinks of every stage it is asked about.
struct Counting<'a> {
    inner: &'a Mock,
    sink_evals: std::sync::atomic::AtomicU64,
}

impl StageModel for Counting<'_> {
    fn wire_rc(&self) -> (f64, f64) {
        self.inner.wire_rc()
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.sink_evals
            .fetch_add(sinks.len() as u64, std::sync::atomic::Ordering::Relaxed);
        self.inner
            .driver_stage_detail(cell, out_pin, driver, at, sinks)
    }

    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        self.sink_evals
            .fetch_add(sinks.len() as u64, std::sync::atomic::Ordering::Relaxed);
        self.inner.stage_detail(cell, at, sinks, in_slew_ps)
    }
}

/// The critical length is the longest wire that the weakest buffer drives to the input of a
/// buffer of its kind within its limits: `BUF1` carries 4 fF, the sink is 1 fF, so 3 fF of wire,
/// 3,000 units at 0.001 fF a unit. A lumped model (no wire cost) has none.
#[test]
fn the_critical_length_is_the_longest_wire_the_weakest_buffer_drives() {
    let w = star(1).w;
    let bufs = buffers(&w);
    let wired = Mock {
        wire: 0.001,
        slew_per_ff: 0.0,
    };
    let l = sc_buffer::vg::critical_len(&wired, &bufs, 1.0)
        .unwrap()
        .unwrap();
    assert!((2999..=3001).contains(&l), "{l}");
    // The share of the limit scales it.
    let half = sc_buffer::vg::critical_len(&wired, &bufs, 0.5)
        .unwrap()
        .unwrap();
    assert!((999..=1001).contains(&half), "{half}");
    // A wire that breaks the limit of a buffer at distance 1 gives 0.
    let steep = Mock {
        wire: 10.0,
        slew_per_ff: 0.0,
    };
    assert_eq!(
        sc_buffer::vg::critical_len(&steep, &bufs, 1.0).unwrap(),
        Some(0)
    );
    let lumped = Mock {
        wire: 0.0,
        slew_per_ff: 0.0,
    };
    assert_eq!(
        sc_buffer::vg::critical_len(&lumped, &bufs, 1.0).unwrap(),
        None
    );
}

/// A net of `n` sinks at random places over a square of 20 mm whose wire load makes the stages
/// wire-dominated, built with the candidate spacing of `segments` (see
/// `BuildKnobs::segments`): the candidate positions and the work of its dynamic programs, and
/// the notes `OPT0018`.
fn wire_dominated(n: usize, segments: i64, step_dbu: i64) -> (u64, u64, usize) {
    let s = star(n);
    let snap = s.w.db.snapshot();
    let libs = s.w.libs.clone();
    let hier = Hier::new(&snap.design, &libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let mut rng = Lcg(20_261_112 + n as u64);
    let places: Vec<Point> = (0..n)
        .map(|_| Point {
            x: rng.next(20_000_000),
            y: rng.next(20_000_000),
        })
        .collect();
    let at = |i: usize| places[i];
    let m = Mock {
        wire: 0.000_01,
        slew_per_ff: 0.0,
    };
    let kn = BuildKnobs {
        segments,
        step_dbu,
        ..knobs()
    };
    let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(30.0)), kn, &m);
    let b = build_net(&input).unwrap();
    (b.vg_candidates, b.vg_work, count("OPT0018", &b))
}

/// The candidate positions of the repeater runs follow the critical length of the buffers, not a
/// fixed step: on a net of wire-dominated stages the dynamic programs try at most a constant
/// number of candidates per terminal (`dp_segments` = 4), and fewer than a fifth of what the
/// fixed step of 1,000 units tries, with no more `OPT0018`.
#[test]
fn the_candidates_of_wire_dominated_runs_are_bounded_by_the_terminals() {
    let n = 1024;
    let (old_cands, old_work, old_fail) = wire_dominated(n, 0, 1000);
    let (new_cands, new_work, new_fail) = wire_dominated(n, 4, 1000);
    println!(
        "candidates {old_cands} -> {new_cands}, work {old_work} -> {new_work}, failed {old_fail} -> {new_fail}"
    );
    assert!(
        new_cands <= 100 * n as u64,
        "{new_cands} candidates for {n} terminals"
    );
    assert!(
        new_cands * 5 < old_cands && new_work * 5 < old_work,
        "candidates {new_cands} against {old_cands}, work {new_work} against {old_work}"
    );
    assert!(
        new_fail <= old_fail,
        "{new_fail} against {old_fail} failed levels"
    );
}

/// The step is the floor of the spacing: where the critical length over the segments is below
/// `step_dbu`, the candidates are those of the step alone. Here the critical length is about
/// 300,000 units, a quarter of it 75,000, and the step 200,000.
#[test]
fn the_candidates_are_never_closer_than_the_step() {
    let n = 32;
    let fixed = wire_dominated(n, 0, 200_000);
    let segmented = wire_dominated(n, 4, 200_000);
    assert!(fixed.0 > 0, "the net needs repeaters");
    assert_eq!(segmented, fixed);
}

/// The time of `build_net` on one net of 25,000 to 800,000 sinks at random places (ignored;
/// release build: `nix develop -c cargo nextest run -p sc-opt --release --run-ignored only
/// measure_build_net --no-capture`).
#[test]
#[ignore = "a measurement; prints a table"]
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
fn measure_build_net() {
    println!(
        "sinks | wire fF per unit | build_net s | buffers | sink evaluations per sink | OPT0018"
    );
    for (n, wire) in [25_000_usize, 50_000, 100_000, 200_000, 400_000, 800_000]
        .into_iter()
        .map(|n| (n, 0.000_000_1))
        .chain(
            [4096, 8192, 16_384, 32_768]
                .into_iter()
                .flat_map(|n| [0.000_001, 0.000_01].into_iter().map(move |w| (n, w))),
        )
    {
        let s = star(n);
        let snap = s.w.db.snapshot();
        let libs = s.w.libs.clone();
        let hier = Hier::new(&snap.design, &libs).unwrap();
        let segs = hier.segments(s.a).unwrap();
        let mut rng = Lcg(20_261_111 + n as u64);
        let places: Vec<Point> = (0..n)
            .map(|_| Point {
                x: rng.next(20_000_000),
                y: rng.next(20_000_000),
            })
            .collect();
        let at = |i: usize| places[i];
        let m = Mock {
            wire,
            slew_per_ff: 0.0,
        };
        let counted = Counting {
            inner: &m,
            sink_evals: std::sync::atomic::AtomicU64::new(0),
        };
        let input = input_of(&s.w, &segs, &at, 1.0, Some(driver(30.0)), knobs(), &counted);
        let t0 = std::time::Instant::now();
        let b = build_net(&input).unwrap();
        let evals = counted
            .sink_evals
            .load(std::sync::atomic::Ordering::Relaxed);
        println!(
            "{n} | {wire} | {:.2} | {} | {:.1} | {}",
            t0.elapsed().as_secs_f64(),
            b.plan.buffers.len(),
            evals as f64 / n as f64,
            count("OPT0018", &b)
        );
    }
}

/// Twenty sinks of 1 fF at the driver (the origin); a new buffer has its output pin 10,000
/// units and its input pin 5,000 units above its place, as a cell has its pins inside its box.
/// A stage starts at the output pin and reaches each buffer input at its pin: from the place of
/// a buffer every sink is 1 fF of wire away. Every stage of the plan, with each pin at its
/// place, meets its limit: a builder that takes the place of a buffer for its pins puts eight
/// sinks on a `BUF2` (16 fF against 8 fF).
#[test]
fn every_stage_starts_and_ends_at_the_pins_of_its_buffers() {
    let s = star(20);
    let snap = s.w.db.snapshot();
    let hier = Hier::new(&snap.design, &s.w.libs).unwrap();
    let segs = hier.segments(s.a).unwrap();
    let origin = Point { x: 0, y: 0 };
    let at = |_| origin;
    let m = Mock {
        wire: 0.0001,
        slew_per_ff: 0.0,
    };
    let mut input = input_of(&s.w, &segs, &at, 1.0, Some(driver(DRIVER_CAP)), knobs(), &m);
    for b in &mut input.buffers {
        b.in_off = Point { x: 0, y: 5000 };
        b.out_off = Point { x: 0, y: 10_000 };
    }
    let b = build_net(&input).unwrap();
    assert!(b.notes.is_empty(), "{:?}", b.notes);
    assert!(!b.plan.buffers.is_empty());
    let cell_of = |c| input.buffers.iter().find(|x| x.cell == c).unwrap();
    // The load of a stage from `from` over `leaves` leaf pins (at the origin) and the inputs of
    // the buffers on `net`, each at its pin.
    let load = |from: Point, net: NetRef, leaves: usize| -> f64 {
        let dist = |p: Point| f64::from((p.x - from.x).abs() + (p.y - from.y).abs());
        let bufs: f64 = b
            .plan
            .buffers
            .iter()
            .filter(|x| x.input == net)
            .map(|x| 1.0 + m.wire * dist(cell_of(x.cell).in_at(x.at)))
            .sum();
        bufs + leaves as f64 * (1.0 + m.wire * dist(origin))
    };
    for (j, x) in b.plan.buffers.iter().enumerate() {
        let NetRef::New(n) = x.output else {
            panic!("buffer {j} drives an old net")
        };
        let leaves = b.plan.moves.iter().filter(|mv| mv.to == x.output).count();
        let c = cell_of(x.cell);
        let l = load(c.out_at(x.at), NetRef::New(n), leaves);
        assert!(
            l <= c.out_max_cap + 1e-9,
            "buffer {j} (`{}`, {leaves} sinks) drives {l} fF against {} fF",
            c.name,
            c.out_max_cap
        );
    }
    let root = load(origin, NetRef::Existing(s.a), 20 - b.plan.moves.len());
    assert!(root <= DRIVER_CAP + 1e-9, "the driver drives {root} fF");
}
