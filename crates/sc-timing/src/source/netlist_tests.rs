//! Tests of the netlist source.

use craft_api::diag::Severity;
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::ModuleId;
use craft_core::names::NameLookup;
use craft_db::{MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
use craft_text::glob::Pattern;

use super::netlist::NetlistSource;
use super::{ObjRef, PinKind, QueryKind, SrcPin, TimingSource};
use crate::para::Placed;

/// The location of `p` in `src` at the committed placement of `snap`.
fn loc(src: &NetlistSource, snap: &craft_db::Snapshot, p: SrcPin) -> Option<Point> {
    src.location(p, &Placed::of(&craft_db::DesignPlacement::new(snap)))
}
use crate::codes::{LOOKUP_BUDGET, MULTI_DRIVER, NO_LIBRARY, NO_TOP, PIN_NOT_IN_CELL};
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
        let inner = |t: &mut craft_db::Txn<'_>| {
            let n = t.add_net(craft_db::ROOT_SCOPE, "n", sub).unwrap();
            let m = t.add_net(craft_db::ROOT_SCOPE, "m", sub).unwrap();
            let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
            let q = t.add_port(sub, "q", None, PortDir::Output).unwrap();
            t.connect_port(p, Some(n)).unwrap();
            t.connect_port(q, Some(m)).unwrap();
            leaf(t, sub, "g", inv, &[("A", n), ("Y", m)]);
        };
        if inner_first {
            inner(t);
        }
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
        let b = t.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap();
        if !inner_first {
            inner(t);
        }
        let i = t.add_port(top, "i", None, PortDir::Input).unwrap();
        let o = t.add_port(top, "o", None, PortDir::Output).unwrap();
        t.connect_port(i, Some(a)).unwrap();
        t.connect_port(o, Some(b)).unwrap();
        let u1 = t
            .add_inst(craft_db::ROOT_SCOPE, "u1", top, MasterRef::Module(sub))
            .unwrap();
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
fn cancellation_stops_before_the_pin_lookup() {
    use crate::build::tests::{stopped, trace};
    let (fx, _) = hierarchy(false);
    let source = NetlistSource::new(&fx.snap()).unwrap();
    let lib = packed();
    let job = Job::default();
    let _trace = trace("source.input.pins", 1, &job);
    let e = source.input(&lib, &job).unwrap_err();
    stopped(&e, "source.input.pins", 1);
    assert_eq!(job.progress().done, 0);
}

#[test]
fn a_joined_net_takes_the_name_of_the_shallowest_level_whatever_the_net_numbers() {
    // The nets of `sub` are numbered first, so the lowest net of the class is `n`, with its
    // path; the joined net is named `a`, the name the top module gives, and `u1/n` still finds
    // it.
    let (fx, _) = hierarchy(true);
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let inp = input(&src);
    let (_, nets) = names(&src, &inp);
    assert_eq!(nets, ["a", "b"]);
    assert_eq!(find(&src, QueryKind::Net, "u1/n"), ["a"]);
    assert_eq!(find(&src, QueryKind::Net, "u1/m"), ["b"]);
    assert_eq!(find(&src, QueryKind::Net, "a"), ["a"]);
    let mut budget = u64::MAX;
    let objs = src
        .objects()
        .find(QueryKind::Net, &Pattern::parse("a"), &mut budget)
        .unwrap();
    assert_eq!(src.objects().all_names(objs[0]), ["u1/n", "a"]);
    // The class is still ordered by its lowest net: `n` first.
    assert_eq!(src.flat.net_root, [0, 1]);
    assert_eq!(src.flat.net_name, [2, 3]);
    // The pins are the same whichever net names them.
    assert_eq!(inp.nets[0].driver, Some(SrcPin(6)));
    assert_eq!(inp.nets[0].sinks, [SrcPin(0)]);
}

#[test]
fn shared_module_is_db0225() {
    let (mut fx, sub) = hierarchy(false);
    let top = fx.top;
    fx.edit(|t| {
        t.add_inst(craft_db::ROOT_SCOPE, "u2", top, MasterRef::Module(sub))
            .unwrap();
    });
    let e = NetlistSource::new(&fx.snap()).err().unwrap();
    assert_eq!(
        e,
        NetlistSource::new_with_job(&fx.snap(), &Job::default())
            .err()
            .unwrap()
    );
    assert_eq!(e.code().as_str(), "DB0225");
    assert_eq!(e.severity(), Severity::Error);
    assert_eq!(
        e.message,
        "module `sub` is instantiated more than once (1 more, such as `u2`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
    );
}

#[test]
fn uniquified_design_is_accepted() {
    let (mut fx, sub) = hierarchy(false);
    let top = fx.top;
    fx.edit(|t| {
        t.add_inst(craft_db::ROOT_SCOPE, "u2", top, MasterRef::Module(sub))
            .unwrap();
        craft_db::uniquify(t).unwrap();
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
    let db = craft_db::Db::new();
    let e = NetlistSource::new(&db.snapshot()).err().unwrap();
    assert_eq!(e.code().as_str(), NO_TOP.as_str());
}

#[test]
fn multi_driver_net_is_tim0104() {
    let mut fx = Fixture::new();
    let (inv, buf) = (fx.cell("INV"), fx.cell("BUF"));
    let top = fx.top;
    fx.edit(|t| {
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
        let x = t.add_net(craft_db::ROOT_SCOPE, "x", top).unwrap();
        let y = t.add_net(craft_db::ROOT_SCOPE, "y", top).unwrap();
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
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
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
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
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
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
        let s = t.add_net(craft_db::ROOT_SCOPE, "s", stray).unwrap();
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
        let d = t
            .add_net_bit(craft_db::ROOT_SCOPE, "d", Some(3), top)
            .unwrap();
        let clk = t.add_net(craft_db::ROOT_SCOPE, "clk", top).unwrap();
        let q = t.add_net(craft_db::ROOT_SCOPE, "q", top).unwrap();
        leaf(t, top, "r_reg", dff, &[("D", d), ("CK", clk), ("Q", q)]);
        let q2 = t.add_net(craft_db::ROOT_SCOPE, "q2", top).unwrap();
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

/// A pattern with a literal start matches only the names that start so: the names between are
/// the only ones that cost steps, and the hits are those of a scan of all the names.
#[test]
fn a_pattern_with_a_literal_prefix_matches_the_range_of_names_that_start_with_it() {
    let mut fx = Fixture::new();
    let top = fx.top;
    fx.edit(|t| {
        for n in ["aa1", "aa2", "ab1", "b1", "ba1", "zz"] {
            t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
        }
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let spent = |pat: &str| {
        let mut budget = 10_000;
        let hits = src
            .objects()
            .find(QueryKind::Net, &Pattern::parse(pat), &mut budget)
            .unwrap();
        (hits.len(), 10_000 - budget)
    };
    // Same hits as a scan: `a*1` finds `aa1` and `ab1`, `*1` the four that end in 1.
    let (prefix_hits, prefix_cost) = spent("a*1");
    let (scan_hits, scan_cost) = spent("*1");
    assert_eq!((prefix_hits, scan_hits), (2, 4));
    // The range holds `aa1`, `aa2` and `ab1`; the scan matches every name.
    assert!(prefix_cost < scan_cost, "{prefix_cost} {scan_cost}");
    // A prefix that no name has finds nothing and costs nothing.
    assert_eq!(spent("q*"), (0, 0));
    // A name that is the prefix itself is in the range.
    assert_eq!(spent("zz*").0, 1);
}

#[test]
fn bus_net_and_port_names_carry_the_bit() {
    let mut fx = Fixture::new();
    let top = fx.top;
    fx.edit(|t| {
        let n = t
            .add_net_bit(craft_db::ROOT_SCOPE, "data", Some(2), top)
            .unwrap();
        let p = t.add_port(top, "data", Some(2), PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
    });
    let src = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(find(&src, QueryKind::Port, "data*"), ["data[2]"]);
    assert_eq!(find(&src, QueryKind::Net, "data*"), ["data[2]"]);
}

#[test]
fn a_counted_port_query_finds_the_same_ports_in_the_timer() {
    // `sc_sdc::PortNames` counts `sizeof_collection` of a port query with the names and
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
                Some(b) => t
                    .add_net_bit(craft_db::ROOT_SCOPE, name, Some(b), top)
                    .unwrap(),
                None => t.add_net(craft_db::ROOT_SCOPE, name, top).unwrap(),
            };
            let p = t.add_port(top, name, bit, dir).unwrap();
            t.connect_port(p, Some(n)).unwrap();
        }
    });
    let snap = fx.snap();
    let names = sc_io::sdc::port_names_from_netlist(&snap.design).unwrap();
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
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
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
        let n = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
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
    // No other driver: the port drives, not the lower inout pin `pad/IO`: a pad is reached from
    // its port.
    let src = pad_net(false);
    let inp = input(&src);
    assert_eq!(inp, src.input(&packed(), &Job::default()).unwrap());
    let (pins, _) = names(&src, &inp);
    assert_eq!(pins, ["pad/IO", "p"]);
    assert_eq!(inp.pins[1].kind, PinKind::InOutPort);
    assert_eq!(inp.nets[0].driver, Some(SrcPin(1)));
    assert_eq!(inp.nets[0].sinks, [SrcPin(0)]);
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
fn cancellation_stops_before_the_nets_are_made() {
    use crate::build::tests::{stopped, trace};
    let source = pad_net(true);
    let lib = packed();
    let job = Job::default();
    let _trace = trace("source.input.nets", 1, &job);
    let e = source.input(&lib, &job).unwrap_err();
    stopped(&e, "source.input.nets", 1);
}

#[test]
fn library_cells_without_a_library_set_are_tim0108() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
        let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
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
        t.add_net(craft_db::ROOT_SCOPE, "a[1]", top).unwrap();
        t.add_net_bit(craft_db::ROOT_SCOPE, "a", Some(1), top)
            .unwrap();
        t.add_net(craft_db::ROOT_SCOPE, "b", top).unwrap();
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
        let f = craft_db::flatten(t).unwrap();
        assert_eq!(f.scopes, 1);
    });
    let snap = fx.snap();
    let after = NetlistSource::new(&snap).unwrap();
    // The cell is now a cell of the top module whose name is its recorded path.
    assert_eq!(find(&after, QueryKind::Cell, "u1/*"), ["u1/g"]);
    assert_eq!(find(&after, QueryKind::Cell, "u1/g"), ["u1/g"]);
    assert_eq!(find(&after, QueryKind::Cell, "u2/*"), Vec::<String>::new());
    // The pattern resolves against the record: the cell belongs to the scope `u1`.
    let d = &snap.design;
    let cell = (0..d.insts.len())
        .find(|&i| d.inst_name(i) == "u1/g")
        .unwrap();
    assert_eq!(
        (
            craft_db::hierarchy::scope_path(d, d.insts.scope.get(cell).raw()),
            d.inst_local(cell)
        ),
        (Some("u1"), "g")
    );
}

/// The estimator key of a net is the net that names it, so the network that `io.read_spef` stores
/// on a net of the top module (it looks up the nets of the top module only) is the one the timer
/// reads. On a child-first design the lowest net of the class is in `sub`, where the old key
/// (the root) pointed and no network is ever stored.
#[test]
fn the_estimator_key_of_a_joined_net_is_its_top_net_on_a_child_first_design() {
    let (fx, _) = hierarchy(true);
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let inp = input(&src);
    let (g, _) = crate::Graph::build(&inp, &packed(), &Job::default(), &src).unwrap();
    let d = src.design();
    let named = |name: &str, module: &str| {
        (0..d.nets.len())
            .find(|&n| {
                d.net_name(n) == name
                    && d.name(*d.modules.name.get(d.nets.parent.get(n).raw())) == module
            })
            .unwrap()
    };
    let (top_a, sub_n) = (named("a", "top"), named("n", "sub"));
    let key = crate::prop::wire::key_of(&g, 0);
    assert_eq!(key.raw(), top_a, "a stored network on the top net is found");
    assert_eq!(
        src.flat.net_root[0], sub_n,
        "the old key was the lowest net"
    );
    assert_ne!(key.raw(), src.flat.net_root[0]);
}

#[test]
fn a_net_named_by_an_inner_name_is_found_before_and_after_flatten() {
    // The nets of `sub` are numbered first: before the flatten `u1/n` is a design net of the
    // class of `a`, after it the record of the hierarchy gives the name.
    let (mut fx, _) = hierarchy(true);
    let before = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(find(&before, QueryKind::Net, "u1/n"), ["a"]);
    assert_eq!(find(&before, QueryKind::Net, "u1/m"), ["b"]);
    fx.edit(|t| {
        craft_db::flatten(t).unwrap();
    });
    let after = NetlistSource::new(&fx.snap()).unwrap();
    assert_eq!(find(&after, QueryKind::Net, "a"), ["a"]);
    assert_eq!(find(&after, QueryKind::Net, "u1/n"), ["a"]);
    assert_eq!(find(&after, QueryKind::Net, "u1/m"), ["b"]);
    assert_eq!(find(&after, QueryKind::Net, "u1/?"), ["a", "b"]);
    let mut budget = u64::MAX;
    let objs = after
        .objects()
        .find(QueryKind::Net, &Pattern::parse("a"), &mut budget)
        .unwrap();
    assert_eq!(after.objects().all_names(objs[0]), ["a", "u1/n"]);
    // A name no scope gave stays unfound.
    assert_eq!(find(&after, QueryKind::Net, "u1/x"), Vec::<String>::new());
}

/// A generated design with what the source rules tell apart: a module instance with a joined
/// boundary, an instance of it in a module the top does not reach whose net has the lowest ID of
/// the class, inout pins and ports on nets with and without a driver, input ports, dead cells,
/// tied nets and floating nets. `clash`: one net gets a second driver.
#[allow(
    clippy::many_single_char_names,
    reason = "short names in a test design"
)]
fn generated(seed: u64, cells: usize, clash: bool) -> Fixture {
    let mut fx = Fixture::new();
    let (inv, pad) = (fx.cell("INV"), fx.cell("PAD"));
    let top = fx.top;
    let mut s = seed;
    fx.edit(|t| {
        let mut next = move |m: usize| usize::try_from(splitmix(&mut s) % m as u64).unwrap();
        let unreached = t.add_module("unreached");
        let sub = t.add_module("sub");
        // The net of the unreached module comes first: the lowest ID of the class.
        let low = t.add_net(craft_db::ROOT_SCOPE, "low", unreached).unwrap();
        let inner = t.add_net(craft_db::ROOT_SCOPE, "inner", sub).unwrap();
        let p = t.add_port(sub, "p", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(inner)).unwrap();
        let there = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "there",
                unreached,
                MasterRef::Module(sub),
            )
            .unwrap();
        let pin = t.add_pin(there, "p").unwrap();
        t.connect(pin, Some(low)).unwrap();
        let mut nets = Vec::new();
        for m in [top, sub] {
            let scope = if m == top { "t" } else { "s" };
            nets.push(
                (0..=cells / 2)
                    .map(|i| {
                        t.add_net(craft_db::ROOT_SCOPE, &format!("{scope}{i}"), m)
                            .unwrap()
                    })
                    .collect::<Vec<_>>(),
            );
        }
        let here = t
            .add_inst(craft_db::ROOT_SCOPE, "here", top, MasterRef::Module(sub))
            .unwrap();
        let pin = t.add_pin(here, "p").unwrap();
        t.connect(pin, Some(nets[0][0])).unwrap();
        for (k, name) in ["i0", "i1", "i2"].iter().enumerate() {
            let port = t.add_port(top, name, None, PortDir::Input).unwrap();
            t.connect_port(port, Some(nets[0][k + 1])).unwrap();
        }
        for k in 0..16 {
            let port = t
                .add_port(top, &format!("io{k}"), None, PortDir::Inout)
                .unwrap();
            t.connect_port(port, Some(nets[0][next(nets[0].len())]))
                .unwrap();
            let port = t
                .add_port(top, &format!("o{k}"), None, PortDir::Output)
                .unwrap();
            t.connect_port(port, Some(nets[0][next(nets[0].len())]))
                .unwrap();
        }
        for k in 0..8 {
            t.set_net_constant(nets[0][next(nets[0].len())], Some(k % 2 == 0))
                .unwrap();
        }
        // Each cell output has its own net, so the only driver clash is the one asked for.
        for i in 0..cells {
            let side = next(2);
            let m = if side == 0 { top } else { sub };
            let list = &nets[side];
            let name = format!("c{i}");
            if next(16) == 0 {
                leaf(t, m, &name, pad, &[("IO", list[next(list.len())])]);
            } else {
                let y = list[(i / 2 + 4).min(list.len() - 1)];
                let a = list[next(list.len())];
                let inst = if i / 2 + 4 >= list.len() || i % 2 == 1 {
                    leaf(t, m, &name, inv, &[("A", a)])
                } else {
                    leaf(t, m, &name, inv, &[("A", a), ("Y", y)])
                };
                if next(64) == 0 {
                    t.delete_inst(inst).unwrap();
                }
            }
        }
        if clash {
            leaf(t, top, "second", inv, &[("Y", nets[0][1])]);
        }
    });
    fx
}

fn splitmix(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The parallel source and input against the serial walks of the admitted path, on generated
/// designs, at 1 and 8 threads, with the errors.
#[test]
fn the_parallel_source_and_input_equal_the_serial_walks() {
    use super::build::{Allocation, BuildFailure, FlatNetlist};
    use super::input_build::{self, SourceView, input_walk, parallel_input};
    let text = |e: input_build::BuildFailure| match e {
        input_build::BuildFailure::Diagnostic(d) => (d.code().as_str().to_owned(), d.message),
        input_build::BuildFailure::Storage(_) => panic!("ordinary storage cannot refuse"),
    };
    let flat = |e: BuildFailure| match e {
        BuildFailure::Diagnostic(d) => d,
        BuildFailure::Storage(_) => panic!("ordinary storage cannot refuse"),
    };
    let mut errors = 0;
    for (seed, cells, clash) in [
        (1, 40, false),
        (2, 300, false),
        (3, 12_000, false),
        (4, 12_000, true),
        (5, 40, true),
    ] {
        let fx = generated(seed, cells, clash);
        let snap = fx.snap();
        let d = &snap.design;
        let want = FlatNetlist::build(d, None, &Allocation { bounds: None }, None)
            .map_err(flat)
            .unwrap();
        let job = Job::new(None);
        let want_input = input_walk(
            SourceView { d, flat: &want },
            &job,
            &input_build::Allocation { bounds: None },
        )
        .map_err(text);
        errors += usize::from(want_input.is_err());
        let want_work = job.progress().done;
        for threads in [1, 8] {
            craft_kernel::run_at(threads, || {
                let got = FlatNetlist::parallel_build(d, None, None)
                    .map_err(flat)
                    .unwrap();
                assert!(
                    got == want,
                    "seed {seed}: the flat netlist at {threads} threads"
                );
                let job = Job::new(None);
                let input = parallel_input(SourceView { d, flat: &got }, &job).map_err(text);
                assert!(
                    input == want_input,
                    "seed {seed}: the input at {threads} threads"
                );
                assert_eq!(job.progress().done, want_work);
            })
            .unwrap();
        }
    }
    assert_eq!(errors, 2);
}

/// An instance in a module the top does not reach joins nothing: the net of its pin and the port
/// net of the module it instantiates stay apart, and the net of a reached module that is on
/// the flat net is named after its lowest member that the top reaches.
#[test]
fn an_instance_in_an_unreached_module_joins_no_nets() {
    let fx = generated(1, 40, false);
    let src = NetlistSource::new(&fx.snap()).unwrap();
    let d = src.design();
    let of = |name: &str| (0..d.nets.len()).find(|&n| d.net_name(n) == name).unwrap();
    let inner = src.flat.flat_net[of("inner") as usize];
    assert_ne!(
        inner,
        u32::MAX,
        "the net of the reached module is on a flat net"
    );
    assert_eq!(src.flat.flat_net[of("t0") as usize], inner);
    assert_eq!(src.flat.flat_net[of("low") as usize], u32::MAX);
    assert_eq!(src.flat.net_root[inner as usize], of("inner"));
}

/// A source that counts the names asked of it.
struct CountingNames {
    inner: NetlistSource,
    asked: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl super::Names for CountingNames {
    fn pin(&self, pin: SrcPin) -> String {
        self.asked
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        super::Names::pin(&self.inner, pin)
    }
    fn net_bit(&self, name_id: u32) -> (String, Option<i32>) {
        self.inner.net_bit(name_id)
    }
}

impl TimingSource for CountingNames {
    fn input(
        &self,
        lib: &crate::delay::PackedLib,
        job: &Job,
    ) -> Result<super::GraphInput, craft_api::diag::Diagnostic> {
        self.inner.input(lib, job)
    }
    fn objects(&self) -> &dyn super::ObjectIndex {
        self.inner.objects()
    }
    fn names(&self) -> &dyn super::Names {
        self
    }
    fn location(&self, pin: SrcPin, at: &Placed<'_>) -> Option<Point> {
        self.inner.location(pin, at)
    }
    fn as_netlist(&self) -> Option<&NetlistSource> {
        Some(&self.inner)
    }
}

/// The tables of a build that no full update reads are the same at 1, 8 and 16 threads, and the
/// flags of the clock pins equal a serial search.
#[test]
fn the_tables_of_a_build_are_the_same_at_any_thread_count() {
    let mut fx = Fixture::new();
    let (dff, inv) = (fx.cell("DFF"), fx.cell("INV"));
    let top = fx.top;
    fx.edit(|t| {
        let clk = t.add_net(craft_db::ROOT_SCOPE, "clk", top).unwrap();
        let port = t.add_port(top, "clk", None, PortDir::Input).unwrap();
        t.connect_port(port, Some(clk)).unwrap();
        let mut q = t.add_net(craft_db::ROOT_SCOPE, "q0", top).unwrap();
        // A register output through inverters into another clock pin, and a tied data pin.
        let tied = t.add_net(craft_db::ROOT_SCOPE, "tied", top).unwrap();
        t.set_net_constant(tied, Some(false)).unwrap();
        for i in 0..3000 {
            let d = t
                .add_net(craft_db::ROOT_SCOPE, &format!("d{i}"), top)
                .unwrap();
            leaf(t, top, &format!("g{i}"), inv, &[("A", q), ("Y", d)]);
            q = t
                .add_net(craft_db::ROOT_SCOPE, &format!("q{}", i + 1), top)
                .unwrap();
            let (ck, data) = if i % 100 == 99 { (d, tied) } else { (clk, d) };
            leaf(
                t,
                top,
                &format!("f{i}"),
                dff,
                &[("CK", ck), ("D", data), ("Q", q)],
            );
        }
    });
    let snap = fx.snap();
    let build = || {
        crate::timer::Timer::new(
            &snap,
            &crate::knobs::TimingKnobs::default(),
            &crate::knobs::WireKnobs::default(),
            &Job::new(None),
        )
        .unwrap()
        .0
    };
    let one = craft_kernel::run_at(1, build).unwrap();
    for threads in [8, 16] {
        let t = craft_kernel::run_at(threads, build).unwrap();
        assert_eq!(t.info, one.info);
        assert_eq!(t.sv[0].loads, one.sv[0].loads);
        assert_eq!(t.drives, one.drives);
        assert_eq!(t.ep_of, one.ep_of);
        assert_eq!(t.clk_reach, one.clk_reach);
        assert_eq!(t.tied, one.tied);
    }
    // The serial search: back from the clock pins (those with a check, or an edge arc) over
    // every arc but the checks.
    let g = one.graph();
    let mut seen = vec![false; g.vertices()];
    let is_clock_pin = |v: usize| {
        g.fanout.row(v).iter().any(|a| {
            let ai = a.0 as usize;
            !g.arcs.disabled[ai]
                && match g.arcs.kind[ai] {
                    crate::graph::ArcKind::Check(_) => true,
                    crate::graph::ArcKind::Cell(m) => {
                        matches!(
                            g.models[m as usize],
                            crate::delay::ArcModel::Lib(k)
                                if matches!(
                                    one.sv[0].lib.arcs[k as usize].kind,
                                    craft_db::library::ArcKind::RisingEdge
                                        | craft_db::library::ArcKind::FallingEdge
                                )
                        )
                    }
                    crate::graph::ArcKind::Net(_) => false,
                }
        })
    };
    let mut todo: Vec<usize> = (0..g.vertices())
        .filter(|&v| g.is_live(u32::try_from(v).unwrap()) && is_clock_pin(v))
        .collect();
    for &v in &todo {
        seen[v] = true;
    }
    assert_eq!(todo.len(), 3000);
    while let Some(v) = todo.pop() {
        for a in g.fanin.row(v) {
            let ai = a.0 as usize;
            if !matches!(g.arcs.kind[ai], crate::graph::ArcKind::Check(_)) {
                let u = g.arcs.from[ai] as usize;
                if !seen[u] {
                    seen[u] = true;
                    todo.push(u);
                }
            }
        }
    }
    for (v, &s) in seen.iter().enumerate() {
        assert_eq!(
            one.clk_reach
                .contains(crate::types::VertexId(u32::try_from(v).unwrap())),
            s,
            "vertex {v}"
        );
    }
    assert_ne!(one.tied.count(), 0);
}

/// A build without constraints on 3000 registers: every endpoint is in a note and only the listed
/// ones get a name.
#[test]
fn the_timer_build_names_only_the_pins_its_notes_list() {
    let mut fx = Fixture::new();
    let (dff, inv) = (fx.cell("DFF"), fx.cell("INV"));
    let top = fx.top;
    fx.edit(|t| {
        let clk = t.add_net(craft_db::ROOT_SCOPE, "clk", top).unwrap();
        let port = t.add_port(top, "clk", None, PortDir::Input).unwrap();
        t.connect_port(port, Some(clk)).unwrap();
        let mut q = t.add_net(craft_db::ROOT_SCOPE, "q0", top).unwrap();
        for i in 0..3000 {
            let d = t
                .add_net(craft_db::ROOT_SCOPE, &format!("d{i}"), top)
                .unwrap();
            leaf(t, top, &format!("g{i}"), inv, &[("A", q), ("Y", d)]);
            q = t
                .add_net(craft_db::ROOT_SCOPE, &format!("q{}", i + 1), top)
                .unwrap();
            leaf(
                t,
                top,
                &format!("f{i}"),
                dff,
                &[("CK", clk), ("D", d), ("Q", q)],
            );
        }
    });
    let snap = fx.snap();
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let src = CountingNames {
        inner: NetlistSource::new(&snap).unwrap(),
        asked: asked.clone(),
    };
    let libs = snap.design.libs.clone().unwrap();
    let (t, notes) = crate::timer::Timer::with_source(
        Box::new(src),
        &craft_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        &libs,
        &snap.design.constraints,
        &crate::knobs::TimingKnobs::default(),
        &crate::knobs::WireKnobs::default(),
        None,
        &Job::new(None),
    )
    .unwrap();
    assert!(
        notes
            .iter()
            .any(|n| n.message.starts_with("3000 endpoints")),
        "{notes:?}"
    );
    assert!(t.graph().vertices() > 12_000);
    let asked = asked.load(std::sync::atomic::Ordering::Relaxed);
    assert!(asked <= 64, "{asked} names were made");
}

/// `Timer::vertex` finds the name of a pin or a port bit: the name is exact,
/// wildcards are plain characters, and the name of a vector is no vertex. The ID lookups agree.
#[test]
fn a_name_lookup_is_exact_and_the_id_lookups_agree() {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    let (a, port0, port1) = fx.edit(|t| {
        let n = t.add_net(craft_db::ROOT_SCOPE, "n", top).unwrap();
        let m = t.add_net(craft_db::ROOT_SCOPE, "m", top).unwrap();
        let g = leaf(t, top, "a*b", inv, &[("Y", m)]);
        let a = t.add_pin(g, "A").unwrap();
        t.connect(a, Some(n)).unwrap();
        let bit0 = t.add_port(top, "data", Some(0), PortDir::Output).unwrap();
        let bit1 = t.add_port(top, "data", Some(1), PortDir::Output).unwrap();
        t.connect_port(bit0, Some(m)).unwrap();
        t.connect_port(bit1, Some(m)).unwrap();
        (a, bit0, bit1)
    });
    let snap = fx.snap();
    let (t, _) = crate::timer::Timer::new(
        &snap,
        &crate::knobs::TimingKnobs::default(),
        &crate::knobs::WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    let pin = t.vertex("a*b/A").unwrap();
    assert_eq!(t.pin_vertex(a), Some(pin));
    assert_eq!(t.vertex("*/A"), None);
    assert_eq!(t.vertex("a?b/A"), None);
    assert_eq!(t.vertex("data"), None);
    assert_eq!(
        t.name(crate::types::VertexId(t.port_vertex(port0).unwrap())),
        "data[0]"
    );
    assert_eq!(
        t.name(crate::types::VertexId(t.port_vertex(port1).unwrap())),
        "data[1]"
    );
    assert_eq!(
        t.port_vertex(port0).map(crate::types::VertexId),
        t.vertex("data[0]")
    );
    assert_eq!(t.vertex("nothing"), None);
}

/// A pin of a module instance is no vertex; the pin inside it and the top port are.
#[test]
fn a_pin_of_a_module_instance_has_no_vertex() {
    let (fx, _) = hierarchy(false);
    let snap = fx.snap();
    let d = &snap.design;
    let (t, _) = crate::timer::Timer::new(
        &snap,
        &crate::knobs::TimingKnobs::default(),
        &crate::knobs::WireKnobs::default(),
        &Job::new(None),
    )
    .unwrap();
    let mut module_pins = 0;
    let mut leaf_pins = 0;
    for p in 0..d.pins.len() {
        let inst = *d.pins.inst.get(p);
        let id = craft_core::id::PinId::new(p);
        match *d.insts.master.get(inst.raw()) {
            MasterRef::Module(_) => {
                module_pins += 1;
                assert_eq!(t.pin_vertex(id), None);
            }
            MasterRef::LibCell(_) => {
                leaf_pins += 1;
                assert_eq!(
                    t.name(t.pin_vertex(id).unwrap()).split('/').next(),
                    Some("u1")
                );
            }
        }
    }
    assert_eq!((module_pins, leaf_pins), (2, 2));
    let i = craft_core::id::PortId::new(
        (0..d.ports.len())
            .find(|&p| d.name(*d.ports.name.get(p)) == "i" && *d.ports.module.get(p) == fx.top)
            .unwrap(),
    );
    assert_eq!(t.port_vertex(i).map(crate::types::VertexId), t.vertex("i"));
    assert!(t.port_vertex(i).is_some());
}

/// `hierarchy(false)` with a second instance `u2` of `sub` on the nets `c` and `d`, and `sub`
/// marked as a block.
fn two_blocks() -> Fixture {
    let (mut fx, sub) = hierarchy(false);
    let top = fx.top;
    fx.edit(|t| {
        let c = t.add_net(craft_db::ROOT_SCOPE, "c", top).unwrap();
        let d = t.add_net(craft_db::ROOT_SCOPE, "d", top).unwrap();
        let u2 = t
            .add_inst(craft_db::ROOT_SCOPE, "u2", top, MasterRef::Module(sub))
            .unwrap();
        for (port, net) in [("p", c), ("q", d)] {
            let pin = t.add_pin(u2, port).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        t.set_extension(std::sync::Arc::new(
            craft_db::HierRecord::default().with_block("sub"),
        ))
        .unwrap();
    });
    fx
}

/// A shared module is `DB0225` for the plain source and a pair of cells without arcs for the
/// cut one: the pins of an instance are on the nets outside, the contents are not read.
#[test]
fn a_cut_block_is_one_cell_without_arcs() {
    let fx = two_blocks();
    let snap = fx.snap();
    assert_eq!(
        NetlistSource::new(&snap).err().unwrap().code().as_str(),
        "DB0225"
    );
    let src = NetlistSource::new_cut_blocks(&snap).unwrap();
    let got = input(&src);
    assert_eq!(got.cells.len(), 2);
    assert!(
        got.cells
            .iter()
            .all(|c| c.model == super::CellModel::Arcs(Vec::new()))
    );
    let (pins, nets) = names(&src, &got);
    let on = |name: &str| got.pins[pins.iter().position(|p| p == name).unwrap()];
    for u in ["u1", "u2"] {
        let (p, q) = (on(&format!("{u}/p")), on(&format!("{u}/q")));
        assert_eq!((p.kind, q.kind), (PinKind::CellIn, PinKind::CellOut));
        assert_eq!((p.lib_pin, q.lib_pin), (Some(0), Some(1)));
        assert_eq!(p.cell, q.cell);
    }
    // Two instances: their pins, the two ports; none of the contents (`u1/g/A`).
    assert_eq!(got.pins.len(), 6, "{pins:?}");
    assert!(pins.iter().all(|p| !p.contains("/g/")), "{pins:?}");
    // The nets outside stay apart: a, b, c, d, none of the inner ones.
    assert_eq!(nets.len(), 4, "{nets:?}");
    let net_of = |name: &str| &got.nets[nets.iter().position(|n| n == name).unwrap()];
    assert_eq!(net_of("a").sinks, vec![on("u1/p").id]);
    assert_eq!(net_of("b").driver, Some(on("u1/q").id));
    assert_eq!(net_of("c").sinks, vec![on("u2/p").id]);
    assert_eq!(net_of("d").driver, Some(on("u2/q").id));
}

/// The serial and the parallel construction of a source with cut blocks agree, at any thread
/// count, and a pin that is no port of its block is `TIM0825` in both.
#[test]
fn cut_blocks_are_the_same_in_the_serial_and_parallel_builds() {
    use super::build::{Allocation, BuildFailure, FlatNetlist};
    use super::input_build::{self, SourceView, input_walk, parallel_input};
    let text = |e: input_build::BuildFailure| match e {
        input_build::BuildFailure::Diagnostic(d) => (d.code().as_str().to_owned(), d.message),
        input_build::BuildFailure::Storage(_) => panic!("ordinary storage cannot refuse"),
    };
    let flat = |e: BuildFailure| match e {
        BuildFailure::Diagnostic(d) => d,
        BuildFailure::Storage(_) => panic!("ordinary storage cannot refuse"),
    };
    let mut fx = two_blocks();
    for stray in [false, true] {
        if stray {
            fx.edit(|t| {
                let u = t.design().insts.len();
                let inst = craft_core::id::InstId::new(u - 1);
                t.add_pin(inst, "zz").unwrap();
            });
        }
        let snap = fx.snap();
        let d = &snap.design;
        let cut: Vec<bool> = (0..d.modules.len())
            .map(|m| d.names.get(d.modules.name.get(m).raw()).as_ref() == "sub")
            .collect();
        let want = FlatNetlist::build(d, None, &Allocation { bounds: None }, Some(&cut))
            .map_err(flat)
            .unwrap();
        let job = Job::new(None);
        let want_input = input_walk(
            SourceView { d, flat: &want },
            &job,
            &input_build::Allocation { bounds: None },
        )
        .map_err(text);
        assert_eq!(want_input.is_err(), stray);
        if stray {
            let (code, message) = want_input.as_ref().err().unwrap();
            assert_eq!(code, "TIM0825");
            assert!(
                message.contains("u2/zz") && message.contains("sub"),
                "{message}"
            );
        }
        for threads in [1, 8] {
            craft_kernel::run_at(threads, || {
                let got = FlatNetlist::parallel_build(d, None, Some(&cut))
                    .map_err(flat)
                    .unwrap();
                assert!(got == want, "the flat netlist at {threads} threads");
                let input =
                    parallel_input(SourceView { d, flat: &got }, &Job::new(None)).map_err(text);
                assert!(input == want_input, "the input at {threads} threads");
            })
            .unwrap();
        }
    }
}

/// A block `blk` with the given ports `(name, bit, dir)`, one instance `ub` of it in the module
/// `parent` (the top, or `mid` that the top has once), and a net for each pin of the instance.
fn block_fixture(parent_mid: bool, ports: &[(&str, Option<i32>, PortDir)]) -> Fixture {
    let mut fx = Fixture::new();
    let top = fx.top;
    fx.edit(|t| {
        let blk = t.add_module("blk");
        let mid = t.add_module("mid");
        let parent = if parent_mid { mid } else { top };
        if parent_mid {
            let um = t
                .add_inst(craft_db::ROOT_SCOPE, "um", top, MasterRef::Module(mid))
                .unwrap();
            let _ = um;
        }
        let ub = t
            .add_inst(craft_db::ROOT_SCOPE, "ub", parent, MasterRef::Module(blk))
            .unwrap();
        for (k, &(name, bit, dir)) in ports.iter().enumerate() {
            let inner = t
                .add_net(craft_db::ROOT_SCOPE, &format!("in{k}"), blk)
                .unwrap();
            let p = t.add_port(blk, name, bit, dir).unwrap();
            t.connect_port(p, Some(inner)).unwrap();
            let outer = t
                .add_net(craft_db::ROOT_SCOPE, &format!("n{k}"), parent)
                .unwrap();
            let pin = t.add_pin_bit(ub, name, bit).unwrap();
            t.connect(pin, Some(outer)).unwrap();
        }
        t.set_extension(std::sync::Arc::new(
            craft_db::HierRecord::default().with_block("blk"),
        ))
        .unwrap();
    });
    fx
}

/// The input of the cut source with the pins as `(name, kind, lib_pin)`.
fn cut_pins(fx: &Fixture) -> Vec<(String, PinKind, Option<u16>)> {
    let src = NetlistSource::new_cut_blocks(&fx.snap()).unwrap();
    let got = input(&src);
    let (pins, _) = names(&src, &got);
    pins.into_iter()
        .zip(&got.pins)
        .map(|(n, p)| (n, p.kind, p.lib_pin))
        .collect()
}

/// Each bit of a bus port of a block is a pin of its own, and the pin of a bit is found by its
/// bit: the position of a port bit is its place among the port bits of the block.
#[test]
fn a_bus_port_of_a_cut_block_has_a_pin_for_each_bit() {
    let fx = block_fixture(
        false,
        &[
            ("d", Some(0), PortDir::Input),
            ("d", Some(1), PortDir::Input),
            ("q", None, PortDir::Output),
        ],
    );
    let pins = cut_pins(&fx);
    // The pin names carry no bit; the pins come in row order, one position for each bit.
    let got: Vec<_> = pins.iter().map(|p| (p.0.as_str(), p.1, p.2)).collect();
    assert_eq!(
        got,
        [
            ("ub/d", PinKind::CellIn, Some(0)),
            ("ub/d", PinKind::CellIn, Some(1)),
            ("ub/q", PinKind::CellOut, Some(2))
        ]
    );
}

/// A block below a module that is no block keeps the path of the module in its pin names.
#[test]
fn a_block_below_a_module_has_the_path_in_its_names() {
    let fx = block_fixture(
        true,
        &[("p", None, PortDir::Input), ("q", None, PortDir::Output)],
    );
    let pins = cut_pins(&fx);
    let names: Vec<&str> = pins.iter().map(|p| p.0.as_str()).collect();
    assert_eq!(names, ["um/ub/p", "um/ub/q"], "{pins:?}");
    assert_eq!(pins[1].1, PinKind::CellOut);
}

/// An inout port of a block is an inout pin of the cell, in the serial and the parallel build.
#[test]
fn an_inout_port_of_a_cut_block_is_an_inout_pin() {
    use super::input_build::{self, SourceView, input_walk};
    let fx = block_fixture(
        false,
        &[("io", None, PortDir::Inout), ("p", None, PortDir::Input)],
    );
    let pins = cut_pins(&fx);
    assert_eq!(
        pins,
        [
            ("ub/io".to_owned(), PinKind::CellInOut, Some(0)),
            ("ub/p".to_owned(), PinKind::CellIn, Some(1))
        ]
    );
    let snap = fx.snap();
    let d = &snap.design;
    let cut: Vec<bool> = (0..d.modules.len())
        .map(|m| d.names.get(d.modules.name.get(m).raw()).as_ref() == "blk")
        .collect();
    let flat = super::build::FlatNetlist::build(
        d,
        None,
        &super::build::Allocation { bounds: None },
        Some(&cut),
    )
    .ok()
    .unwrap();
    let serial = input_walk(
        SourceView { d, flat: &flat },
        &Job::new(None),
        &input_build::Allocation { bounds: None },
    )
    .ok()
    .unwrap();
    let src = NetlistSource::new_cut_blocks(&snap).unwrap();
    assert_eq!(serial, input(&src));
}

/// A block of 0x7FFF port bits is numbered; one more bit is `TIM0826`.
#[test]
fn a_block_with_too_many_port_bits_is_tim0826() {
    let wide = |bits: i32| {
        let ports: Vec<(&str, Option<i32>, PortDir)> =
            (0..bits).map(|b| ("d", Some(b), PortDir::Input)).collect();
        let mut fx = Fixture::new();
        let top = fx.top;
        fx.edit(|t| {
            let blk = t.add_module("blk");
            t.add_inst(craft_db::ROOT_SCOPE, "ub", top, MasterRef::Module(blk))
                .unwrap();
            for &(name, bit, dir) in &ports {
                t.add_port(blk, name, bit, dir).unwrap();
            }
            t.set_extension(std::sync::Arc::new(
                craft_db::HierRecord::default().with_block("blk"),
            ))
            .unwrap();
        });
        NetlistSource::new_cut_blocks(&fx.snap())
            .unwrap()
            .input(&packed(), &Job::new(None))
    };
    assert!(wide(0x7FFF).is_ok());
    let e = wide(0x8000).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0826");
    assert!(
        e.message.contains("blk") && e.message.contains("32767"),
        "{}",
        e.message
    );
}

/// A design without a block gives the same input from both sources, on the generated designs
/// (a hierarchy, pads, a module that is not reached) with a marked module that has no
/// instance.
#[test]
fn a_design_without_blocks_gives_the_same_input_in_both_modes() {
    for seed in [1, 2, 3] {
        let mut fx = generated(seed, 40, false);
        for marked in [false, true] {
            if marked {
                fx.edit(|t| {
                    t.set_extension(std::sync::Arc::new(
                        craft_db::HierRecord::default().with_block("unreached"),
                    ))
                    .unwrap();
                });
            }
            let snap = fx.snap();
            let plain = NetlistSource::new(&snap).unwrap();
            let cut = NetlistSource::new_cut_blocks(&snap).unwrap();
            assert!(input(&plain) == input(&cut), "seed {seed}, marked {marked}");
        }
    }
}

/// The cut source takes the job: a cancelled job stops the build.
#[test]
fn a_cut_source_build_can_be_cancelled() {
    let fx = two_blocks();
    let job = Job::default();
    job.cancel();
    let e = NetlistSource::new_cut_blocks_with_job(&fx.snap(), &job)
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), "KRN0003");
}

/// The block input pins of a cut source are counted for `TIM0827`: the input pins, not the
/// output pins.
#[test]
fn the_block_input_pins_are_counted() {
    let src = NetlistSource::new_cut_blocks(&two_blocks().snap()).unwrap();
    assert_eq!(src.block_input_pins(), 2);
    assert_eq!(
        NetlistSource::new(&hierarchy(false).0.snap())
            .unwrap()
            .block_input_pins(),
        0
    );
}

/// A chain of `n` inverters in `top`, the first on the input port `i`, the last on `o`.
fn chain(n: usize) -> Fixture {
    let mut fx = Fixture::new();
    let inv = fx.cell("INV");
    let top = fx.top;
    fx.edit(|t| {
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
            leaf(
                t,
                top,
                &format!("g{k}"),
                inv,
                &[("A", nets[k]), ("Y", nets[k + 1])],
            );
        }
    });
    fx
}

#[test]
fn the_name_index_is_the_same_in_any_number_of_tasks_and_threads() {
    use std::collections::BTreeMap;
    let fx = chain(300);
    let src = NetlistSource::new(&fx.snap()).unwrap();
    for kind in [
        QueryKind::Port,
        QueryKind::Pin,
        QueryKind::Cell,
        QueryKind::Net,
        QueryKind::Register,
    ] {
        // The serial reference: the objects in the order `named_objects` makes them.
        let mut want: BTreeMap<String, Vec<ObjRef>> = BTreeMap::new();
        for (name, o) in src.named_objects(kind) {
            want.entry(name).or_default().push(o);
        }
        for chunk in [1, 7, 64, usize::MAX] {
            for threads in [1, 8, 16] {
                let got = craft_kernel::run_at(threads, || src.build_names(kind, chunk))
                    .unwrap()
                    .to_map();
                assert_eq!(
                    got, want,
                    "{kind:?}, tasks of {chunk} rows, {threads} threads"
                );
            }
        }
    }
    // A name and a prefix are found in the sorted list.
    let pins = src.build_names(QueryKind::Pin, 1);
    assert_eq!(pins.get("g7/A").len(), 1);
    assert_eq!(pins.get("g7/Z"), []);
    let with_prefix: Vec<_> = pins
        .with_prefix("g29/")
        .map(|(n, _)| n.to_owned())
        .collect();
    assert_eq!(with_prefix, ["g29/A", "g29/Y"]);
}

#[test]
fn the_name_index_applies_an_edit_to_the_list_as_to_a_map() {
    use super::name_index::NameIndex;
    let o = |i| ObjRef::Cell(i);
    let mut idx = NameIndex::new(vec![
        ("b".to_owned(), o(2)),
        ("a".to_owned(), o(1)),
        ("b".to_owned(), o(3)),
    ]);
    assert_eq!(idx.get("b"), [o(2), o(3)], "the stable order");
    idx.remove("b", o(2));
    idx.insert("b".to_owned(), o(4));
    idx.insert("c".to_owned(), o(5));
    assert_eq!(idx.get("b"), [o(3), o(4)]);
    idx.remove("c", o(5));
    assert_eq!(idx.get("c"), []);
    let names: Vec<_> = idx.with_prefix("").map(|(n, _)| n.to_owned()).collect();
    assert_eq!(names, ["a", "b", "b"]);
    idx.remove("a", o(1));
    assert_eq!(idx.get("a"), []);
}
