//! Tests of the netlist source.

use sc_api::diag::Severity;
use sc_core::geom::{Orient, Point, Rect};
use sc_core::id::ModuleId;
use sc_db::{MasterRef, PlaceStatus, PortDir};
use sc_io::glob::Pattern;
use sc_kernel::Job;

use super::netlist::NetlistSource;
use super::{ObjRef, PinKind, QueryKind, SrcPin, TimingSource};
use crate::para::Placed;

/// The location of `p` in `src` at the committed placement of `snap`.
fn loc(src: &NetlistSource, snap: &sc_db::Snapshot, p: SrcPin) -> Option<Point> {
    src.location(p, &Placed::of(&sc_db::DesignPlacement::new(snap)))
}
use crate::codes::{
    LOOKUP_BUDGET, MULTI_DRIVER, NO_LIBRARY, NO_TOP, PIN_NOT_IN_CELL, SHARED_MODULE,
};
use crate::testdb::{Fixture, leaf, packed};

fn input(src: &NetlistSource) -> super::GraphInput {
    src.input(&packed(), &Job::new(None)).unwrap()
}

/// `top` with the net `a` on the input port `i` and the net `b` on the output port `o`, and an
/// instance `u1` of a module `sub` that holds an inverter `g` from its input `p` to its output
/// `q`. When `inner_first`, the nets of `sub` are numbered before those of `top`. Returns the
/// design and `sub`.
pub(super) fn hierarchy(inner_first: bool) -> (Fixture, ModuleId) {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    let sub = fx.edit(|t| {
        let sub = t.add_module("sub");
        let inner = |t: &mut sc_db::Txn<'_>| {
            let n = t.add_net("n", sub).unwrap();
            let m = t.add_net("m", sub).unwrap();
            let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
            let q = t.add_port(sub, "q", None, PortDir::Output).unwrap();
            t.connect_port(p, Some(n)).unwrap();
            t.connect_port(q, Some(m)).unwrap();
            leaf(t, sub, "g", inv, &[("A", n), ("Y", m)]);
        };
        if inner_first {
            inner(t);
        }
        let a = t.add_net("a", top).unwrap();
        let b = t.add_net("b", top).unwrap();
        if !inner_first {
            inner(t);
        }
        let i = t.add_port(top, "i", None, PortDir::Input).unwrap();
        let o = t.add_port(top, "o", None, PortDir::Output).unwrap();
        t.connect_port(i, Some(a)).unwrap();
        t.connect_port(o, Some(b)).unwrap();
        let u1 = t.add_inst("u1", top, MasterRef::Module(sub)).unwrap();
        for (port, net) in [("p", a), ("q", b)] {
            let pin = t.add_pin(u1, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        sub
    });
    (fx, sub)
}

fn names(src: &NetlistSource, input: &super::GraphInput) -> (Vec<String>, Vec<String>) {
    let pins = input.pins.iter().map(|p| src.names().pin(p.id)).collect();
    let nets = input
        .nets
        .iter()
        .map(|n| src.names().net(n.name_id))
        .collect();
    (pins, nets)
}

#[test]
fn flat_names_join_levels_with_a_slash() {
    let (fx, _) = hierarchy(false);
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let inp = input(&src);
    let (pins, nets) = names(&src, &inp);
    // Leaf pins in pin order, then the ports of the top module. The pins of `u1` are rows 2 and
    // 3 of the pin table but not pins of the source, so the ports start at 4, and the first two
    // ports are those of `sub`.
    assert_eq!(pins, ["u1/g/A", "u1/g/Y", "i", "o"]);
    assert_eq!(
        inp.pins.iter().map(|p| p.id.0).collect::<Vec<_>>(),
        [0, 1, 6, 7]
    );
    // The nets `a` and `n` are one, and so are `b` and `m`; the joined net has the lower ID.
    assert_eq!(nets, ["a", "b"]);
    assert_eq!(inp.nets[0].driver, Some(SrcPin(6)));
    assert_eq!(inp.nets[0].sinks, [SrcPin(0)]);
    assert_eq!(inp.nets[1].driver, Some(SrcPin(1)));
    assert_eq!(inp.nets[1].sinks, [SrcPin(7)]);
    let kinds: Vec<PinKind> = inp.pins.iter().map(|p| p.kind).collect();
    assert_eq!(
        kinds,
        [
            PinKind::CellIn,
            PinKind::CellOut,
            PinKind::InPort,
            PinKind::OutPort
        ]
    );
    assert_eq!(src.objects().name(ObjRef::Cell(0)), "u1/g");
}

#[test]
fn checked_source_matches_legacy_ids_names_diagnostics_and_work() {
    for inner_first in [false, true] {
        let (fx, _) = hierarchy(inner_first);
        let legacy = NetlistSource::new(&fx.snap()).unwrap();
        let job = Job::default();
        let checked = NetlistSource::new_with_job(&fx.snap(), &job).unwrap();
        assert_eq!(job.progress().done, 0);
        let a = Job::default();
        let b = Job::default();
        let old = legacy.input(&packed(), &a).unwrap();
        let new = checked.input(&packed(), &b).unwrap();
        assert_eq!(old, new);
        assert_eq!(names(&legacy, &old), names(&checked, &new));
        assert_eq!(a.progress().done, 6);
        assert_eq!(a.progress(), b.progress());
        let (g, notes) = crate::Graph::build(&old, &packed(), &Job::default(), &legacy).unwrap();
        let (cg, cn) = crate::Graph::build(&new, &packed(), &Job::default(), &checked).unwrap();
        assert_eq!(g, cg);
        assert_eq!(notes, cn);
        b.cancel();
        assert!(!a.is_cancelled() && !job.is_cancelled());
    }
}

#[test]
fn cancelled_timer_stops_before_source_and_packing_start() {
    use crate::build::tests::{trace, visits};
    let (fx, _) = hierarchy(false);
    let snap = fx.snap();
    let job = Job::default();
    job.cancel();
    let _trace = trace("never", 1, &job);
    let Err(e) = crate::Timer::new(
        &snap,
        &crate::TimingKnobs::default(),
        &crate::WireKnobs::default(),
        &job,
    ) else {
        panic!("cancelled timer built")
    };
    assert_eq!(e.code().as_str(), "KRN0003");
    assert_eq!(e.message, "job cancelled");
    assert_eq!(visits(), ["timer.entry"]);
}

#[test]
fn cancellation_stops_inside_source_pin_lookup() {
    use crate::build::tests::{stopped, trace};
    let (fx, _) = hierarchy(false);
    let source = NetlistSource::new(&fx.snap()).unwrap();
    let lib = packed();
    let job = Job::default();
    let _trace = trace("source.input.lookup", 2, &job);
    let e = source.input(&lib, &job).unwrap_err();
    stopped(&e, "source.input.lookup", 2);
    assert_eq!(job.progress().done, 0);
}

#[test]
fn hier_nets_join_to_lowest_net_id() {
    // The nets of `sub` are numbered first, so the joined net is named after `n`, with its path.
    let (fx, _) = hierarchy(true);
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let inp = input(&src);
    let (_, nets) = names(&src, &inp);
    assert_eq!(nets, ["u1/n", "u1/m"]);
    // The pins are the same whichever net names them.
    assert_eq!(inp.nets[0].driver, Some(SrcPin(6)));
    assert_eq!(inp.nets[0].sinks, [SrcPin(0)]);
}

#[test]
fn shared_module_is_tim0101() {
    let (mut fx, sub) = hierarchy(false);
    let top = fx.top;
    fx.edit(|t| {
        t.add_inst("u2", top, MasterRef::Module(sub)).unwrap();
    });
    let e = NetlistSource::new(&fx.snap()).err().unwrap();
    assert_eq!(
        e,
        NetlistSource::new_with_job(&fx.snap(), &Job::default())
            .err()
            .unwrap()
    );
    assert_eq!(e.code().as_str(), SHARED_MODULE.as_str());
    assert_eq!(e.severity(), Severity::Error);
    assert!(
        e.message.contains("`u2`") && e.message.contains("module `sub`"),
        "{}",
        e.message
    );
    assert!(e.message.contains("design.uniquify"), "{}", e.message);
}

#[test]
fn uniquified_design_is_accepted() {
    let (mut fx, sub) = hierarchy(false);
    let top = fx.top;
    fx.edit(|t| {
        t.add_inst("u2", top, MasterRef::Module(sub)).unwrap();
        sc_db::uniquify(t).unwrap();
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let inp = input(&src);
    let (pins, _) = names(&src, &inp);
    assert!(
        pins.contains(&"u1/g/A".to_owned()) && pins.contains(&"u2/g/A".to_owned()),
        "{pins:?}"
    );
}

#[test]
fn no_top_is_tim0102() {
    let db = sc_db::Db::new();
    let e = NetlistSource::new(&db.snapshot()).err().unwrap();
    assert_eq!(e.code().as_str(), NO_TOP.as_str());
}

#[test]
fn multi_driver_net_is_tim0104() {
    let mut fx = Fixture::new();
    let (inv, buf) = (fx.cell("INV"), fx.cell("BUF"));
    let top = fx.top;
    fx.edit(|t| {
        let a = t.add_net("a", top).unwrap();
        let x = t.add_net("x", top).unwrap();
        let y = t.add_net("y", top).unwrap();
        leaf(t, top, "d1", inv, &[("A", a), ("Y", x)]);
        leaf(t, top, "d2", buf, &[("A", y), ("Y", x)]);
        leaf(t, top, "d3", buf, &[("A", y), ("Y", x)]);
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let e = src.input(&packed(), &Job::new(None)).unwrap_err();
    let checked = NetlistSource::new_with_job(&fx.snap(), &Job::default()).unwrap();
    assert_eq!(e, checked.input(&packed(), &Job::default()).unwrap_err());
    assert_eq!(e.code().as_str(), MULTI_DRIVER.as_str());
    assert_eq!(
        e.message,
        "net `x` has more than one driver: `d1/Y` and `d2/Y` (3 drivers in all)"
    );
}

#[test]
fn input_port_and_cell_output_on_one_net_is_tim0104() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let a = t.add_net("a", top).unwrap();
        let p = t.add_port(top, "a", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(a)).unwrap();
        leaf(t, top, "d", inv, &[("A", a), ("Y", a)]);
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let e = src.input(&packed(), &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), MULTI_DRIVER.as_str());
    assert!(
        e.message.contains("`d/Y` and `a`") || e.message.contains("`a` and `d/Y`"),
        "{}",
        e.message
    );
}

#[test]
fn pin_that_the_cell_lacks_is_tim0106() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let a = t.add_net("a", top).unwrap();
        leaf(t, top, "u", inv, &[("A", a), ("Z", a)]);
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let e = src.input(&packed(), &Job::new(None)).unwrap_err();
    let checked = NetlistSource::new_with_job(&fx.snap(), &Job::default()).unwrap();
    assert_eq!(e, checked.input(&packed(), &Job::default()).unwrap_err());
    assert_eq!(e.code().as_str(), PIN_NOT_IN_CELL.as_str());
    assert_eq!(e.message, "pin `u/Z` is not a pin of cell `INV`");
}

#[test]
fn dead_instances_and_unreached_modules_are_not_in_the_source() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let stray = t.add_module("stray");
        let a = t.add_net("a", top).unwrap();
        let s = t.add_net("s", stray).unwrap();
        leaf(t, top, "live", inv, &[("A", a)]);
        let dead = leaf(t, top, "dead", inv, &[("A", a)]);
        leaf(t, stray, "elsewhere", inv, &[("A", s)]);
        t.delete_inst(dead).unwrap();
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let inp = input(&src);
    let (pins, nets) = names(&src, &inp);
    assert_eq!(pins, ["live/A"]);
    assert_eq!(nets, ["a"]);
    assert_eq!(inp.cells.len(), 1);
}

/// A flop, a latch and two inverters in `top`, with a bus net.
fn registers() -> Fixture {
    let mut fx = Fixture::new();
    let (dff, lat, inv) = (fx.cell("DFF"), fx.cell("LAT"), fx.cell("INV"));
    let top = fx.top;
    fx.edit(|t| {
        let d = t.add_net_bit("d", Some(3), top).unwrap();
        let clk = t.add_net("clk", top).unwrap();
        let q = t.add_net("q", top).unwrap();
        leaf(t, top, "r_reg", dff, &[("D", d), ("CK", clk), ("Q", q)]);
        let q2 = t.add_net("q2", top).unwrap();
        leaf(t, top, "l_reg", lat, &[("D", d), ("G", clk), ("Q", q2)]);
        leaf(t, top, "u1", inv, &[("A", q)]);
        leaf(t, top, "u2", inv, &[("A", q)]);
    });
    fx
}

fn find(src: &NetlistSource, kind: QueryKind, pat: &str) -> Vec<String> {
    let mut budget = u64::MAX;
    src.objects()
        .find(kind, &Pattern::parse(pat), &mut budget)
        .unwrap()
        .into_iter()
        .map(|o| src.objects().name(o))
        .collect()
}

#[test]
fn find_matches_flat_names_in_source_order() {
    let fx = registers();
    let src = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(find(&src, QueryKind::Cell, "u*"), ["u1", "u2"]);
    assert_eq!(find(&src, QueryKind::Cell, "??_reg"), Vec::<String>::new());
    assert_eq!(find(&src, QueryKind::Cell, "?_reg"), ["r_reg", "l_reg"]);
    assert_eq!(find(&src, QueryKind::Cell, "*_reg"), ["r_reg", "l_reg"]);
    assert_eq!(find(&src, QueryKind::Register, "*"), ["r_reg", "l_reg"]);
    assert_eq!(find(&src, QueryKind::Pin, "u?/A"), ["u1/A", "u2/A"]);
    assert_eq!(
        find(&src, QueryKind::Pin, "r_reg/*"),
        ["r_reg/D", "r_reg/CK", "r_reg/Q"]
    );
    assert_eq!(find(&src, QueryKind::Net, "*"), ["d[3]", "clk", "q", "q2"]);
    // A literal name is a lookup, and a name that is not there finds nothing.
    assert_eq!(find(&src, QueryKind::Cell, "u2"), ["u2"]);
    assert_eq!(find(&src, QueryKind::Cell, "nope"), Vec::<String>::new());
    assert_eq!(find(&src, QueryKind::Port, "*"), Vec::<String>::new());
    assert!(src.objects().kinds().contains(QueryKind::Register));
}

#[test]
fn find_charges_the_budget_and_runs_out_with_tim0107() {
    let fx = registers();
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let pat = Pattern::parse("*_reg");
    let mut spent = u64::MAX;
    src.objects()
        .find(QueryKind::Cell, &pat, &mut spent)
        .unwrap();
    let used = u64::MAX - spent;
    assert!(used > 4, "{used}");
    let mut exact = used;
    src.objects()
        .find(QueryKind::Cell, &pat, &mut exact)
        .unwrap();
    assert_eq!(exact, 0);
    let mut short = used - 1;
    let e = src
        .objects()
        .find(QueryKind::Cell, &pat, &mut short)
        .unwrap_err();
    assert_eq!(e.code().as_str(), LOOKUP_BUDGET.as_str());
    assert!(e.message.contains("`*_reg`"), "{}", e.message);
    // A literal lookup costs one step, and none left is an error.
    let mut one = 1;
    src.objects()
        .find(QueryKind::Cell, &Pattern::parse("u1"), &mut one)
        .unwrap();
    assert_eq!(one, 0);
    assert!(
        src.objects()
            .find(QueryKind::Cell, &Pattern::parse("u1"), &mut one)
            .is_err()
    );
}

#[test]
fn bus_net_and_port_names_carry_the_bit() {
    let mut fx = Fixture::new();
    let top = fx.top;
    fx.edit(|t| {
        let n = t.add_net_bit("data", Some(2), top).unwrap();
        let p = t.add_port(top, "data", Some(2), PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(find(&src, QueryKind::Port, "data*"), ["data[2]"]);
    assert_eq!(find(&src, QueryKind::Net, "data*"), ["data[2]"]);
}

#[test]
fn a_counted_port_query_finds_the_same_ports_in_the_timer() {
    // `sc_io::sdc::PortNames` counts `sizeof_collection` of a port query with the names and
    // the matcher that this lookup uses, so the two must agree on every pattern.
    let mut fx = Fixture::new();
    let top = fx.top;
    fx.edit(|t| {
        for (name, bit, dir) in [
            ("clk", None, PortDir::Input),
            ("data", Some(0), PortDir::Input),
            ("data", Some(1), PortDir::Input),
            ("q", None, PortDir::Output),
            ("q2", None, PortDir::Output),
        ] {
            let n = match bit {
                Some(b) => t.add_net_bit(name, Some(b), top).unwrap(),
                None => t.add_net(name, top).unwrap(),
            };
            let p = t.add_port(top, name, bit, dir).unwrap();
            t.connect_port(p, Some(n)).unwrap();
        }
    });
    let snap = fx.snap();
    let names = sc_io::sdc::PortNames::from_netlist(&snap.design).unwrap();
    let src = NetlistSource::new(&snap).unwrap();
    for pat in [
        "clk", "data", "data[0]", "data[*]", "data[?]", "d*", "*", "?", "q*", "q?", "nope", "da",
        "dat?",
    ] {
        let mut steps = 1_000_000;
        let counted = names.select(&[pat.to_owned()], &mut steps).unwrap().len();
        let mut found = find(&src, QueryKind::Port, pat);
        found.sort();
        found.dedup();
        assert_eq!(counted, found.len(), "{pat}: {found:?}");
    }
    // The name of a vector names every bit of it, and a scalar is only itself.
    assert_eq!(find(&src, QueryKind::Port, "data"), ["data[0]", "data[1]"]);
    assert_eq!(find(&src, QueryKind::Port, "clk"), ["clk"]);
    assert_eq!(find(&src, QueryKind::Port, "da"), Vec::<String>::new());
}

#[test]
fn locations_follow_the_instance_and_its_orientation() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    let (i, o) = fx.edit(|t| {
        let a = t.add_net("a", top).unwrap();
        let i = leaf(t, top, "u", inv, &[("A", a), ("Y", a)]);
        let o = t.add_port(top, "o", None, PortDir::Output).unwrap();
        t.connect_port(o, Some(a)).unwrap();
        (i, o)
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let inp = input(&src).pins;
    let y = inp
        .iter()
        .find(|p| src.names().pin(p.id) == "u/Y")
        .unwrap()
        .id;
    let a_pin = inp
        .iter()
        .find(|p| src.names().pin(p.id) == "u/A")
        .unwrap()
        .id;
    let port = inp.iter().find(|p| p.kind == PinKind::OutPort).unwrap().id;
    // Unplaced: no location.
    assert_eq!(loc(&src, &fx.snap(), y), None);
    assert_eq!(loc(&src, &fx.snap(), port), None);
    // `Y` has a shape with centre (40, 50) and `A` has none.
    fx.edit(|t| {
        t.place(i, Point { x: 100, y: 200 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(loc(&src, &fx.snap(), y), Some(Point { x: 140, y: 250 }));
    assert_eq!(loc(&src, &fx.snap(), a_pin), None);
    // A buffering pass places a pin of a new cell at its place plus the offset, as here.
    let libs = fx.snap().design.libs.clone().unwrap();
    let m = libs.master(inv);
    let iy = m.pins.iter().position(|p| p.name == "Y").unwrap();
    let ia = m.pins.iter().position(|p| p.name == "A").unwrap();
    let off = crate::stage::pin_offset(m, iy);
    assert_ne!(off, Point { x: 0, y: 0 });
    assert_eq!(
        loc(&src, &fx.snap(), y),
        Some(Point {
            x: 100 + off.x,
            y: 200 + off.y
        })
    );
    assert_eq!(crate::stage::pin_offset(m, ia), Point { x: 0, y: 0 });
    // West: the cell is 460 x 2720, turned by 90 degrees, and the pin is at (2720 - 50, 40).
    fx.edit(|t| {
        t.place(i, Point { x: 100, y: 200 }, Orient::W, PlaceStatus::Placed)
            .unwrap();
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(
        loc(&src, &fx.snap(), y),
        Some(Point {
            x: 100 + 2670,
            y: 200 + 40
        })
    );
    assert_eq!(
        crate::stage::pin_at(m, iy, Point { x: 100, y: 200 }, Orient::W),
        loc(&src, &fx.snap(), y)
    );
    // An I/O pin: the shape centre (5, 5) from the location.
    fx.edit(|t| {
        let io = t.add_io_pin(o).unwrap();
        t.set_io_pin_shape(
            io,
            None,
            Rect::new(Point { x: 0, y: 0 }, Point { x: 10, y: 10 }),
        )
        .unwrap();
        t.place_io_pin(io, Point { x: 1000, y: 0 }, Orient::N, PlaceStatus::Placed)
            .unwrap();
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(loc(&src, &fx.snap(), port), Some(Point { x: 1005, y: 5 }));
}

/// An inout port `p` and a pad cell's `IO` pin on net `n`, and the output `Y` of an inverter on
/// `n` when `with_output`.
fn pad_net(with_output: bool) -> NetlistSource {
    let mut fx = Fixture::new();
    let (pad, inv) = (fx.cell("PAD"), fx.cell("INV"));
    let top = fx.top;
    fx.edit(|t| {
        let n = t.add_net("n", top).unwrap();
        let p = t.add_port(top, "p", None, PortDir::Inout).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        leaf(t, top, "pad", pad, &[("IO", n)]);
        if with_output {
            leaf(t, top, "i", inv, &[("Y", n)]);
        }
    });
    NetlistSource::new(&fx.snap()).unwrap()
}

#[test]
fn inout_pins_alone_on_a_net_are_fine() {
    // No other driver: the lowest of the two inout pins, `pad/IO`, drives; the port is a sink.
    let src = pad_net(false);
    let inp = input(&src);
    assert_eq!(inp, src.input(&packed(), &Job::default()).unwrap());
    let (pins, _) = names(&src, &inp);
    assert_eq!(pins, ["pad/IO", "p"]);
    assert_eq!(inp.pins[1].kind, PinKind::InOutPort);
    assert_eq!(inp.nets[0].driver, Some(SrcPin(0)));
    assert_eq!(inp.nets[0].sinks, [SrcPin(1)]);
}

#[test]
fn inout_pins_are_sinks_when_a_cell_output_drives() {
    let src = pad_net(true);
    let inp = input(&src);
    assert_eq!(inp, src.input(&packed(), &Job::default()).unwrap());
    let (pins, _) = names(&src, &inp);
    assert_eq!(pins, ["pad/IO", "i/Y", "p"]);
    // The pad pin has the lowest ID, yet the output drives and both inout pins are sinks, in
    // ascending ID order.
    assert_eq!(inp.nets[0].driver, Some(SrcPin(1)));
    assert_eq!(inp.nets[0].sinks, [SrcPin(0), SrcPin(2)]);
}

#[test]
fn weak_driver_sink_sort_observes_cancellation_after_returning() {
    use crate::build::tests::{stopped, trace};
    let source = pad_net(true);
    let lib = packed();
    let job = Job::default();
    let _trace = trace("source.input.sort.after", 1, &job);
    let e = source.input(&lib, &job).unwrap_err();
    stopped(&e, "source.input.sort.after", 1);
}

#[test]
fn library_cells_without_a_library_set_are_tim0108() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let a = t.add_net("a", top).unwrap();
        leaf(t, top, "u", inv, &[("A", a)]);
    });
    let mut snap = fx.snap();
    snap.design.libs = None;
    let e = NetlistSource::new(&snap).err().unwrap();
    assert_eq!(e.code().as_str(), NO_LIBRARY.as_str());
    assert_eq!(
        e.message,
        "the design has 1 instances of library cells and no library set"
    );
}

#[test]
fn a_literal_name_finds_every_object_that_has_it() {
    // A scalar net named `a[1]` and bit 1 of the bus `a` have one flat name.
    let mut fx = Fixture::new();
    let top = fx.top;
    fx.edit(|t| {
        t.add_net("a[1]", top).unwrap();
        t.add_net_bit("a", Some(1), top).unwrap();
        t.add_net("b", top).unwrap();
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let literal = find(&src, QueryKind::Net, "a[1]");
    assert_eq!(literal, ["a[1]", "a[1]"]);
    // The pattern path agrees.
    assert_eq!(find(&src, QueryKind::Net, "a[?]"), literal);
}

#[test]
fn a_joined_net_is_found_by_every_member_name_and_listed_once() {
    // `a` and `u1/n` are one net, and so are `b` and `u1/m`; the roots are `a` and `b`.
    let (fx, _) = hierarchy(false);
    let src = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(find(&src, QueryKind::Net, "a"), ["a"]);
    assert_eq!(find(&src, QueryKind::Net, "u1/n"), ["a"]);
    assert_eq!(find(&src, QueryKind::Net, "u1/?"), ["a", "b"]);
    assert_eq!(find(&src, QueryKind::Net, "*"), ["a", "b"]);
    assert_eq!(find(&src, QueryKind::Net, "u1*"), ["a", "b"]);
    // The member names of the first net.
    let mut budget = u64::MAX;
    let objs = src
        .objects()
        .find(QueryKind::Net, &Pattern::parse("a"), &mut budget)
        .unwrap();
    assert_eq!(src.objects().all_names(objs[0]), ["a", "u1/n"]);
    // A cell has its one name.
    assert_eq!(src.objects().all_names(ObjRef::Cell(0)), ["u1/g"]);
}

#[test]
fn hierarchical_patterns_find_the_same_cells_before_and_after_flatten() {
    let (mut fx, _) = hierarchy(false);
    let before = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(find(&before, QueryKind::Cell, "u1/*"), ["u1/g"]);
    assert_eq!(find(&before, QueryKind::Cell, "u2/*"), Vec::<String>::new());
    fx.edit(|t| {
        let f = sc_db::flatten(t).unwrap();
        assert_eq!(f.scopes, 1);
    });
    let snap = fx.snap();
    let after = NetlistSource::new(&snap).unwrap();
    // The cell is now a cell of the top module whose name is its recorded path.
    assert_eq!(find(&after, QueryKind::Cell, "u1/*"), ["u1/g"]);
    assert_eq!(find(&after, QueryKind::Cell, "u1/g"), ["u1/g"]);
    assert_eq!(find(&after, QueryKind::Cell, "u2/*"), Vec::<String>::new());
    // The pattern resolves against the record: the cell belongs to the scope `u1`.
    let rec = snap.design.ext::<sc_db::HierRecord>(&sc_db::HIER).unwrap();
    let index = rec.path_index();
    let (scope, local) = sc_db::HierRecord::scope_of(&index, "u1/g");
    assert_eq!(
        (rec.str(rec.insts()[scope as usize].path), local),
        ("u1", "g")
    );
}
