//! Tests of the SDF of a timer. The library of `timer_tests` has linear tables, so the expected
//! values are computed here from the formulas and the slews the timer reports, never from the
//! arc delays the writer reads.

#![allow(
    clippy::float_cmp,
    clippy::too_many_lines,
    reason = "hand values in numeric tests"
)]

use std::sync::Arc;

use craft_core::id::InstId;
use craft_db::library::SdfCond;
use craft_db::{Db, LibSet, PortDir};
use craft_kernel::Job;
use sc_sdf::{Cell, CheckKind, Edge, Entry, Instance, RValue, Sdf};

use super::{Names, NetSource, SdfOpts, SdfReport, sdf};
use crate::codes::{
    SDF_CHECK_COND, SDF_COND_UNWRITABLE, SDF_CORNER_UNKNOWN, SDF_NET_SOURCE, SDF_NO_FORM, SDF_WHEN,
};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::timer::Timer;
use crate::timer::tests::{
    HEAD, SC, at, ckq_d, design_db_in, hold, inv_d, knobs, libs, libs_edit, setup,
};
use crate::types::{El, Rf};

/// Names as written, without hierarchy.
struct Plain;

impl Names for Plain {
    fn instance(&self, d: &craft_db::Design, inst: InstId, _divider: char) -> String {
        d.inst_name(inst).to_string()
    }
    fn celltype(&self, name: &str) -> String {
        name.to_owned()
    }
    fn pin(&self, _master: &craft_db::library::Master, name: &str) -> String {
        name.to_owned()
    }
    fn port(&self, d: &craft_db::Design, port: craft_core::id::PortId) -> String {
        d.port_names(port.raw()).0
    }
}

type Insts<'a> = &'a [(&'a str, &'a str, &'a [(&'a str, &'a str)])];
type Ports<'a> = &'a [(&'a str, PortDir, &'a str)];

fn add_sdc(db: &mut Db, sdc: &str) {
    let (cmds, _) = sc_io::sdc::read(sdc.as_bytes(), "t.sdc").unwrap();
    let mut t = db.begin();
    t.add_constraints("t.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
}

fn make(libs: LibSet, insts: Insts<'_>, ports: Ports<'_>, sdc: &str) -> Db {
    let mut db = design_db_in(libs, insts, ports);
    add_sdc(&mut db, sdc);
    db
}

fn timer_of(db: &Db, k: &TimingKnobs) -> Timer {
    Timer::from_db_committed(db, k, &WireKnobs::default(), &Job::new(None))
        .unwrap()
        .0
}

fn run(db: &Db, t: &mut Timer, opts: &SdfOpts, threads: usize) -> (Sdf, SdfReport) {
    let snap = db.snapshot();
    let d = &snap.design;
    let r = sdf(t, d, d.libs.as_deref().unwrap(), opts, &Plain, threads).unwrap();
    sc_sdf::check(&r.0).unwrap_or_else(|e| panic!("the model is not writable: {e}"));
    r
}

/// Options with the first corner of the timer as minimum and maximum: triples whose first place
/// is the early side and whose last place is the late side.
fn both(t: &Timer) -> SdfOpts {
    let c = t.scenarios()[0].corner.clone();
    SdfOpts {
        min_corner: Some(c.clone()),
        max_corner: Some(c),
        ..SdfOpts::default()
    }
}

fn cell<'a>(s: &'a Sdf, inst: &str) -> &'a Cell {
    s.cells
        .iter()
        .find(|c| c.instance == Instance::Path(inst.to_owned()))
        .unwrap_or_else(|| panic!("no cell {inst}"))
}

/// The arcs and checks the report says are left out: its list without the note that a clock arc
/// keeps its edge (`TIM0821`), which leaves nothing out.
fn left_out(r: &SdfReport) -> Vec<&(String, String, craft_api::diag::Code)> {
    r.unexpressed
        .iter()
        .filter(|u| u.2.as_str() != "TIM0821")
        .collect()
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}

fn triple(v: RValue) -> (Option<f64>, Option<f64>, Option<f64>) {
    match v {
        RValue::Triple { min, typ, max } => (min, typ, max),
        other => panic!("not a triple: {other:?}"),
    }
}

fn paths<'a>(c: &'a Cell, from: &str, to: &str) -> Vec<&'a Entry> {
    c.entries
        .iter()
        .filter(|e| matches!(e, Entry::IoPath { input, output, .. } if input.port == from && output == to))
        .collect()
}

fn checks(c: &Cell) -> Vec<&sc_sdf::TimingCheck> {
    c.entries
        .iter()
        .filter_map(|e| match e {
            Entry::Check(k) => Some(k),
            _ => None,
        })
        .collect()
}

const RTR_INSTS: Insts<'static> = &[
    (
        "u_ff1",
        "DFF",
        &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
    ),
    ("u_inv", "INV", &[("A", "n_q1"), ("Y", "n_q1b")]),
    (
        "u_ff2",
        "DFF",
        &[("CK", "n_clk"), ("D", "n_q1b"), ("Q", "n_o")],
    ),
    ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_x")]),
];

const RTR_PORTS: Ports<'static> = &[
    ("clk", PortDir::Input, "n_clk"),
    ("din", PortDir::Input, "n_d"),
    ("dout", PortDir::Output, "n_o"),
    ("x", PortDir::Output, "n_x"),
];

fn rtr_sdc() -> String {
    format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_input_transition -min 10 [get_ports din]\n\
         set_input_transition -max 30 [get_ports din]\n\
         set_output_delay 50 -clock clk [get_ports {{dout x}}]\n\
         set_load 4 [get_ports {{dout x}}]\n"
    )
}

fn rtr(libs: LibSet) -> Db {
    make(libs, RTR_INSTS, RTR_PORTS, &rtr_sdc())
}

/// Every delay, clock-to-output and check value of the design is the formula of the library at
/// the slew and load of the timer, the early side in the first place and the late side in the
/// last.
#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one fixture")]
fn every_value_equals_the_timer() {
    let db = rtr(libs());
    let mut t = timer_of(&db, &knobs());
    let opts = both(&t);
    let slew = |t: &mut Timer, pin: &str| {
        let v = at(t, pin);
        t.slew(v, SC).unwrap()
    };
    let s_inv = slew(&mut t, "u_inv/A");
    let s_inv2 = slew(&mut t, "u_inv2/A");
    assert!(
        s_inv2[El::Early.idx()][0] < s_inv2[El::Late.idx()][0],
        "{s_inv2:?}"
    );
    let d2 = slew(&mut t, "u_ff2/D");
    let (s, r) = run(&db, &mut t, &opts, 1);
    assert_eq!(r.untimed_arcs, 0, "{:?}", r.untimed);
    // An inverter: the output rise follows the input fall, and the load is the data pin of the
    // flop (1.5 fF) or the port (4 fF).
    for (inst, s_in, load) in [("u_inv", s_inv, 1.5), ("u_inv2", s_inv2, 4.0)] {
        let p = paths(cell(&s, inst), "A", "Y");
        assert_eq!(p.len(), 1);
        let Entry::IoPath {
            cond,
            input,
            values,
            ..
        } = p[0]
        else {
            unreachable!()
        };
        assert_eq!(*cond, None);
        assert_eq!(input.edge, None);
        let (min, typ, max) = triple(values[0]);
        near(
            min.unwrap(),
            inv_d(true, s_in[El::Early.idx()][Rf::Fall.idx()], load),
        );
        near(
            max.unwrap(),
            inv_d(true, s_in[El::Late.idx()][Rf::Fall.idx()], load),
        );
        assert_eq!(typ, None);
        let (min, _, max) = triple(values[1]);
        near(
            min.unwrap(),
            inv_d(false, s_in[El::Early.idx()][Rf::Rise.idx()], load),
        );
        near(
            max.unwrap(),
            inv_d(false, s_in[El::Late.idx()][Rf::Rise.idx()], load),
        );
    }
    // The clock-to-output arc of the first flop drives the inverter (2 fF) at the slew 0 of
    // the ideal clock, and carries the clock edge.
    let p = paths(cell(&s, "u_ff1"), "CK", "Q");
    let Entry::IoPath { input, values, .. } = p[0] else {
        unreachable!()
    };
    assert_eq!(input.edge, Some(Edge::Posedge));
    let (min, _, max) = triple(values[0]);
    near(min.unwrap(), ckq_d(true, 0.0, 2.0));
    near(max.unwrap(), ckq_d(true, 0.0, 2.0));
    let (_, _, max) = triple(values[1]);
    near(max.unwrap(), ckq_d(false, 0.0, 2.0));
    // The setup limit is the larger of the two data edges at the late slew, the hold limit at
    // the early slew.
    let k = checks(cell(&s, "u_ff2"));
    assert_eq!(k.len(), 1);
    assert_eq!(k[0].kind, CheckKind::SetupHold);
    let su = setup(true, d2[El::Late.idx()][0], 0.0).max(setup(false, d2[El::Late.idx()][1], 0.0));
    let ho = hold(true, d2[El::Early.idx()][0]).max(hold(false, d2[El::Early.idx()][1]));
    let (min, _, max) = triple(k[0].values[0]);
    near(min.unwrap(), su);
    near(max.unwrap(), su);
    let (min, _, max) = triple(k[0].values[1]);
    near(min.unwrap(), ho);
    near(max.unwrap(), ho);
    // The interconnects: no wire model, so zero delays, and every net with a driver and a sink.
    assert_eq!(r.net_source, NetSource::NoWire);
    assert_eq!(r.interconnects, 6);
    assert_eq!(r.checks, 2);
}

/// A scenario of the file is the timer of its corner alone: the minimum place of a two-corner
/// file is the early side of the first corner, the maximum place the late side of the other.
#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one fixture")]
fn every_value_equals_the_timer_in_each_corner() {
    let scale = |name: &str, k: f64| {
        let mut s = libs();
        s.corner = name.to_owned();
        for l in &mut s.libs {
            let lib = Arc::make_mut(&mut l.library);
            for m in &mut lib.masters {
                for a in &mut m.arcs {
                    let n = Arc::make_mut(&mut a.tables);
                    for t in [
                        &mut n.cell_rise,
                        &mut n.cell_fall,
                        &mut n.rise_transition,
                        &mut n.fall_transition,
                        &mut n.rise_constraint,
                        &mut n.fall_constraint,
                    ]
                    .into_iter()
                    .flatten()
                    {
                        t.values.iter_mut().for_each(|v| *v *= k);
                    }
                }
            }
        }
        s
    };
    let one = |name: &str, k: f64| {
        let db = rtr(scale(name, k));
        let mut t = timer_of(&db, &knobs());
        let o = SdfOpts {
            min_corner: Some(name.to_owned()),
            max_corner: Some(name.to_owned()),
            ..SdfOpts::default()
        };
        run(&db, &mut t, &o, 1).0
    };
    let (ff, tt) = (one("ff", 0.5), one("tt", 1.0));
    let mut db = rtr(scale("tt", 1.0));
    let mut x = db.begin();
    x.add_corner("ff", "ff", scale("ff", 0.5)).unwrap();
    let _ = x.commit("corner");
    let mut x = db.begin();
    x.set_scenarios(
        ["tt", "ff"]
            .map(|c| craft_db::ScenarioDef {
                name: c.to_owned(),
                corner: c.to_owned(),
                mode: "default".to_owned(),
                setup: true,
                hold: true,
            })
            .to_vec(),
    )
    .unwrap();
    let _ = x.commit("scenarios");
    let mut t = timer_of(&db, &knobs());
    let o = SdfOpts {
        min_corner: Some("ff".to_owned()),
        typ_corner: Some("tt".to_owned()),
        max_corner: Some("tt".to_owned()),
        ..SdfOpts::default()
    };
    let (two, _) = run(&db, &mut t, &o, 1);
    for (inst, from, to) in [("u_inv", "A", "Y"), ("u_ff1", "CK", "Q")] {
        let get = |s: &Sdf| match paths(cell(s, inst), from, to)[0] {
            Entry::IoPath { values, .. } => values.clone(),
            _ => unreachable!(),
        };
        let (a, b, c) = (get(&ff), get(&tt), get(&two));
        for edge in 0..2 {
            let (min, typ, max) = triple(c[edge]);
            assert_eq!(min, triple(a[edge]).0, "{inst} min");
            assert_eq!(max, triple(b[edge]).2, "{inst} max");
            assert_eq!(typ, triple(b[edge]).2, "{inst} typ");
        }
    }
    let k = |s: &Sdf| checks(cell(s, "u_ff2"))[0].values.clone();
    assert_eq!(triple(k(&two)[0]).0, triple(k(&ff)[0]).0);
    assert_eq!(triple(k(&two)[0]).2, triple(k(&tt)[0]).2);
}

const AND_INSTS: Insts<'static> = &[("u_and", "AND2", &[("A", "na"), ("B", "nb"), ("Y", "ny")])];
const AND_PORTS: Ports<'static> = &[
    ("clk", PortDir::Input, "n_clk"),
    ("a", PortDir::Input, "na"),
    ("b", PortDir::Input, "nb"),
    ("y", PortDir::Output, "ny"),
];

fn and_sdc() -> String {
    format!(
        "{HEAD}set_input_delay 10 -clock clk [get_ports {{a b}}]\n\
         set_input_transition 20 [get_ports {{a b}}]\n\
         set_output_delay 5 -clock clk [get_ports y]\n\
         set_load 3 [get_ports y]\n"
    )
}

/// A two-input gate whose two arcs have the conditions `when_a` and `when_b` and the SDF
/// attributes `sdf_a`.
fn and_gate(when_a: Option<&str>, sdf_a: Option<&str>, when_b: Option<&str>) -> (Db, Timer) {
    let lib = libs_edit(|l| {
        let m = l.masters.iter_mut().find(|m| m.name == "AND2").unwrap();
        m.arcs[0].when = when_a.map(str::to_owned);
        m.arcs[0].sdf = sdf_a.map(|c| SdfCond {
            cond: Some(c.to_owned()),
            ..SdfCond::default()
        });
        m.arcs[1].when = when_b.map(str::to_owned);
    });
    let db = make(lib, AND_INSTS, AND_PORTS, &and_sdc());
    let t = timer_of(&db, &knobs());
    (db, t)
}

#[allow(
    clippy::option_option,
    reason = "None is no path, Some(None) a path without a condition"
)]
fn cond_of(s: &Sdf, from: &str) -> Option<Option<String>> {
    paths(cell(s, "u_and"), from, "Y").first().map(|e| match e {
        Entry::IoPath { cond, .. } => cond.clone(),
        _ => unreachable!(),
    })
}

/// The `sdf_cond` of an arc is written as it stands even when the arc has a `when`; an arc with
/// only a `when` gets the converted condition.
#[test]
fn sdf_cond_wins_over_when() {
    let (db, mut t) = and_gate(Some("B"), Some("B == 1'b1"), Some("A"));
    let (s, r) = run(&db, &mut t, &SdfOpts::default(), 1);
    assert_eq!(cond_of(&s, "A"), Some(Some("B == 1'b1".to_owned())));
    assert_eq!(cond_of(&s, "B"), Some(Some("A".to_owned())));
    assert!(r.unexpressed.is_empty(), "{:?}", r.unexpressed);
    // Without the `sdf_cond` the converted `when` stands.
    let (db, mut t) = and_gate(Some("B"), None, Some("A"));
    let (s, _) = run(&db, &mut t, &SdfOpts::default(), 1);
    assert_eq!(cond_of(&s, "A"), Some(Some("B".to_owned())));
}

/// The Liberty condition becomes the SDF condition; one that is not a Liberty expression is
/// counted with its own code and the path is left out, not written without a condition.
#[test]
fn when_becomes_an_sdf_condition() {
    let (db, mut t) = and_gate(Some("!B"), None, Some("A & !(B | A)"));
    let (s, r) = run(&db, &mut t, &SdfOpts::default(), 1);
    assert_eq!(cond_of(&s, "A"), Some(Some("!B".to_owned())));
    assert_eq!(cond_of(&s, "B"), Some(Some("A && !(B || A)".to_owned())));
    let (db, mut t) = and_gate(Some("B =="), Some("B == 1'b1\u{7}"), Some("A"));
    let (s, r2) = run(&db, &mut t, &SdfOpts::default(), 1);
    // The `sdf_cond` that the grammar cannot hold leaves the path out with its own code.
    assert_eq!(cond_of(&s, "A"), None);
    assert_eq!(r2.unexpressed.len(), 1);
    assert_eq!(r2.unexpressed[0].0, "AND2");
    assert_eq!(r2.unexpressed[0].1, "A -> Y (Combinational)");
    assert_eq!(r2.unexpressed[0].2, SDF_COND_UNWRITABLE);
    let (db, mut t) = and_gate(Some("B =="), None, Some("A"));
    let (s, r3) = run(&db, &mut t, &SdfOpts::default(), 1);
    assert_eq!(cond_of(&s, "A"), None);
    assert_eq!(r3.unexpressed.len(), 1);
    assert_eq!(r3.unexpressed[0].2, SDF_WHEN);
    assert!(
        r3.notes
            .iter()
            .any(|n| *n.code() == SDF_WHEN && n.message.contains("AND2"))
    );
    assert_eq!(
        r.unexpressed,
        [] as [(
            std::string::String,
            std::string::String,
            craft_api::diag::Code
        ); 0]
    );
}

const CHK_INSTS: Insts<'static> = &[
    (
        "u_ff",
        "DFF",
        &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q")],
    ),
    (
        "u_fn",
        "DFFN",
        &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q2")],
    ),
    (
        "u_fr",
        "DFFR",
        &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q3"), ("RB", "n_r")],
    ),
];
const CHK_PORTS: Ports<'static> = &[
    ("clk", PortDir::Input, "n_clk"),
    ("din", PortDir::Input, "n_d"),
    ("rst", PortDir::Input, "n_r"),
    ("q", PortDir::Output, "n_q"),
    ("q2", PortDir::Output, "n_q2"),
    ("q3", PortDir::Output, "n_q3"),
];

/// The clock port of a check carries the edge of the arc, a recovery and removal the release
/// edge of the asynchronous pin, and a width the phase that starts with its edge.
#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one fixture")]
fn check_edges_follow_the_arc() {
    let sdc = format!(
        "{HEAD}set_input_delay 10 -clock clk [get_ports {{din rst}}]\n\
         set_input_transition -min 10 [get_ports rst]\n\
         set_input_transition -max 40 [get_ports rst]\n\
         set_input_transition 20 [get_ports din]\n\
         set_output_delay 5 -clock clk [get_ports {{q q2 q3}}]\n\
         set_load 3 [get_ports {{q q2 q3}}]\n"
    );
    let db = make(libs(), CHK_INSTS, CHK_PORTS, &sdc);
    let mut t = timer_of(&db, &knobs());
    let rb = {
        let v = at(&mut t, "u_fr/RB");
        t.slew(v, SC).unwrap()
    };
    let o = both(&t);
    let (s, r) = run(&db, &mut t, &o, 1);
    let one = |inst: &str| {
        let k = checks(cell(&s, inst));
        let sh: Vec<_> = k
            .iter()
            .filter(|c| c.kind == CheckKind::SetupHold)
            .collect();
        assert_eq!(sh.len(), 1, "{inst}");
        sh[0].reference.spec.clone()
    };
    let ff = one("u_ff");
    assert_eq!((ff.edge, ff.port.as_str()), (Some(Edge::Posedge), "CK"));
    let fn_ = one("u_fn");
    assert_eq!((fn_.edge, fn_.port.as_str()), (Some(Edge::Negedge), "CK"));
    // The asynchronous pin: recovery and removal against the rising clock edge, one check
    // for each release edge of RB, joined in RECREM.
    let rr: Vec<_> = checks(cell(&s, "u_fr"))
        .into_iter()
        .filter(|c| c.kind == CheckKind::RecRem)
        .collect();
    assert_eq!(rr.len(), 2);
    let edges: Vec<_> = rr
        .iter()
        .map(|c| c.data.as_ref().unwrap().spec.edge)
        .collect();
    assert_eq!(edges, [Some(Edge::Posedge), Some(Edge::Negedge)]);
    for (c, rf) in rr.iter().zip(Rf::ALL) {
        assert_eq!(c.reference.spec.edge, Some(Edge::Posedge));
        assert_eq!(c.reference.spec.port, "CK");
        assert_eq!(c.data.as_ref().unwrap().spec.port, "RB");
        // Recovery at the late slew like a setup, removal at the early slew like a hold.
        let (_, _, max) = triple(c.values[0]);
        near(
            max.unwrap(),
            setup(rf == Rf::Rise, rb[El::Late.idx()][rf.idx()], 0.0),
        );
        let (min, _, _) = triple(c.values[1]);
        near(
            min.unwrap(),
            hold(rf == Rf::Rise, rb[El::Early.idx()][rf.idx()]),
        );
    }
    // The minimum pulse width arc: the high phase begins with the rising edge.
    let w: Vec<_> = checks(cell(&s, "u_fr"))
        .into_iter()
        .filter(|c| c.kind == CheckKind::Width)
        .collect();
    assert_eq!(w.len(), 2);
    assert_eq!(w[0].reference.spec.edge, Some(Edge::Posedge));
    assert_eq!(w[1].reference.spec.edge, Some(Edge::Negedge));
    near(triple(w[0].values[0]).2.unwrap(), hold(true, 0.0));
    near(triple(w[1].values[0]).2.unwrap(), hold(false, 0.0));
    assert_eq!(r.untimed_checks, 0, "{:?}", r.untimed);
}

/// A check with a condition and no start or end condition is counted, and the start and end
/// conditions become `SCOND` and `CCOND`.
#[test]
fn check_conditions_come_from_the_start_and_end_conditions() {
    let lib = |when: Option<&str>, start: Option<&str>, end: Option<&str>| {
        libs_edit(|l| {
            let m = l.masters.iter_mut().find(|m| m.name == "DFF").unwrap();
            for a in &mut m.arcs {
                if matches!(
                    a.kind,
                    craft_db::library::ArcKind::SetupRising
                        | craft_db::library::ArcKind::HoldRising
                ) {
                    a.when = when.map(str::to_owned);
                    a.sdf = (start.is_some() || end.is_some()).then(|| SdfCond {
                        cond_start: start.map(str::to_owned),
                        cond_end: end.map(str::to_owned),
                        ..SdfCond::default()
                    });
                }
            }
        })
    };
    let go = |l: LibSet| {
        let db = rtr(l);
        let mut t = timer_of(&db, &knobs());
        run(&db, &mut t, &SdfOpts::default(), 1)
    };
    let (s, r) = go(lib(None, Some("RSTN == 1'b1"), Some("!SE")));
    let k = checks(cell(&s, "u_ff2"));
    assert_eq!(k[0].kind, CheckKind::SetupHold);
    assert_eq!(k[0].scond.as_deref(), Some("RSTN == 1'b1"));
    assert_eq!(k[0].ccond.as_deref(), Some("!SE"));
    assert_eq!(
        left_out(&r),
        [] as [&(
            std::string::String,
            std::string::String,
            craft_api::diag::Code
        ); 0]
    );
    let (s, r) = go(lib(Some("SE"), None, None));
    assert_eq!(checks(cell(&s, "u_ff2")), [] as [&sc_sdf::TimingCheck; 0]);
    assert_eq!(left_out(&r).len(), 2);
    assert!(left_out(&r).iter().all(|u| u.2 == SDF_CHECK_COND));
    assert_eq!(r.unexpressed_counts["TIM0815"], 4);
    let (_, r) = go(lib(None, Some("A && B"), None));
    assert!(left_out(&r).iter().all(|u| u.2 == SDF_COND_UNWRITABLE));
    assert_eq!(left_out(&r).len(), 2);
}

/// The note says where the net delays come from: no wire model, the estimate, or stored
/// parasitics; the interconnect delay is the wire delay of the timer.
#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one fixture")]
fn interconnect_source_is_reported() {
    // No wire model.
    let db = rtr(libs());
    let mut t = timer_of(&db, &knobs());
    let (_, r) = run(&db, &mut t, &SdfOpts::default(), 1);
    assert_eq!(r.net_source, NetSource::NoWire);
    let n = r
        .notes
        .iter()
        .find(|n| *n.code() == SDF_NET_SOURCE)
        .unwrap();
    assert!(n.message.contains("no wire model"), "{}", n.message);
    // The estimate: a loop of two flops through an inverter each, placed 10 um apart. The net
    // `n_a` has the Elmore delay 0.25 ps.
    let insts: Insts<'_> = &[
        (
            "u_ff1",
            "DFF",
            &[("CK", "n_clk"), ("D", "n_b"), ("Q", "n_a")],
        ),
        ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
        (
            "u_ff2",
            "DFF",
            &[("CK", "n_clk"), ("D", "n_c"), ("Q", "n_d")],
        ),
        ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_b")]),
    ];
    let db = make(libs(), insts, &[("clk", PortDir::Input, "n_clk")], HEAD);
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        delay_calc: "correlate".to_owned(),
        ..knobs()
    };
    let mut t = timer_of(&db, &k);
    let (s2, r2) = run(&db, &mut t, &SdfOpts::default(), 1);
    assert_eq!(r2.net_source, NetSource::Estimated);
    assert_eq!(r2.nets_by_origin, [0, 4, 0]);
    // The wire delay by hand from the pi of the net and its Elmore delay: the solve of the sink
    // of `wire::sink` with the driver resistance of the arc, on the driver slew of the timer.
    let wire_delay = {
        use crate::types::Rf;
        let lib_set = libs();
        let (lib, _) = crate::delay::PackedLib::build(&lib_set).unwrap();
        let ff = lib_set.cell("DFF").unwrap();
        let q = lib.pins_of(ff).iter().position(|p| p.name == "Q").unwrap();
        let thr = lib.pins_of(ff)[q].thresholds;
        let arc = lib
            .arcs_of(ff)
            .iter()
            .find(|a| usize::from(a.to_pin) == q)
            .unwrap();
        let calc = crate::delay::calc(crate::delay::DelayMode::Correlate);
        let v = t.vertex("u_ff1/Q").unwrap();
        let net = t.drives[v.0 as usize] as usize;
        let slew = t.slew(v, crate::types::Scenario(0)).unwrap()[crate::types::El::Late.idx()];
        let nw = t.wire.as_ref().unwrap().nets[net].as_ref().unwrap();
        let one = |rf: Rf| {
            let pi = nw.pi[rf.idx()];
            let rd = crate::wire::ceff::arc_resistance(
                &lib,
                arc,
                &thr,
                rf,
                slew[rf.idx()],
                pi.total(),
                calc,
            )
            .unwrap();
            crate::wire::sink::sink_ceff(
                nw.elmore(rf)[0],
                slew[rf.idx()],
                || {
                    Ok(crate::wire::sink::Drive {
                        rd,
                        pi,
                        shape: None,
                    })
                },
                &thr,
                &thr,
                rf,
            )
            .delay
        };
        [one(Rf::Rise), one(Rf::Fall)]
    };
    let top = s2
        .cells
        .iter()
        .find(|c| c.instance == Instance::Top)
        .unwrap();
    let got = top
        .entries
        .iter()
        .find_map(|e| match e {
            Entry::Interconnect { from, to, values } if from == "u_ff1/Q" && to == "u_inv1/A" => {
                Some(values.clone())
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(got.len(), 2);
    for (e, v) in got.into_iter().enumerate() {
        match v {
            RValue::Single(x) => near(x, wire_delay[e]),
            other => panic!("{other:?}"),
        }
    }
    // Stored parasitics: the net `n_q1` has a stored network.
    let mut db = rtr(libs());
    let (net, pins, rc_corner) = {
        let snap = db.snapshot();
        let d = &snap.design;
        let net = (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| &*d.net_name(n) == "n_q1")
            .unwrap();
        (
            net,
            d.net_pins().row(net.index()).to_vec(),
            d.corners[0].rc.clone(),
        )
    };
    let rc = craft_db::RcNet {
        nodes: pins
            .iter()
            .enumerate()
            .map(|(k, &p)| craft_db::RcNode {
                pin: Some(p),
                at: craft_core::geom::Point {
                    x: i32::try_from(k).unwrap(),
                    y: 0,
                },
                layer: None,
            })
            .collect(),
        res: vec![(0, 1, 1.0)],
        gnd: vec![0.0; 2],
        couple: Vec::new(),
    };
    let mut x = db.begin();
    x.set_parasitics(&rc_corner, vec![(net, rc)]).unwrap();
    let _ = x.commit("extract");
    let mut t = timer_of(&db, &knobs());
    let (_, r3) = run(&db, &mut t, &SdfOpts::default(), 1);
    assert_eq!(r3.net_source, NetSource::Extracted);
    assert_eq!(r3.nets_by_origin[0], 1);
    let n = r3
        .notes
        .iter()
        .find(|n| *n.code() == SDF_NET_SOURCE)
        .unwrap();
    assert!(n.message.contains("stored parasitics"), "{}", n.message);
}

/// A three-state arc has no form: it is counted and named by cell and arc, and no path is
/// written for it; the data arc of the cell is.
#[test]
fn an_arc_sdf_cannot_express_is_counted() {
    let insts: Insts<'_> = &[("u_t", "TBUF", &[("A", "na"), ("EN", "ne"), ("Z", "nz")])];
    let ports: Ports<'_> = &[
        ("clk", PortDir::Input, "n_clk"),
        ("a", PortDir::Input, "na"),
        ("en", PortDir::Input, "ne"),
        ("z", PortDir::Output, "nz"),
    ];
    let sdc = format!(
        "{HEAD}set_input_delay 10 -clock clk [get_ports {{a en}}]\n\
         set_output_delay 5 -clock clk [get_ports z]\nset_load 3 [get_ports z]\n"
    );
    let db = make(libs(), insts, ports, &sdc);
    let mut t = timer_of(&db, &knobs());
    let (s, r) = run(&db, &mut t, &SdfOpts::default(), 1);
    assert_eq!(
        r.unexpressed
            .iter()
            .map(|u| (u.0.as_str(), u.1.as_str(), u.2.as_str().to_owned()))
            .collect::<Vec<_>>(),
        [
            ("TBUF", "EN -> Z (ThreeStateDisable)", "TIM0812".to_owned()),
            ("TBUF", "EN -> Z (ThreeStateEnable)", "TIM0812".to_owned()),
        ]
    );
    assert_eq!(r.unexpressed_counts["TIM0812"], 2);
    assert!(r.unexpressed.iter().all(|u| u.2 == SDF_NO_FORM));
    let note = r.notes.iter().find(|n| *n.code() == SDF_NO_FORM).unwrap();
    assert!(
        note.message.contains("TBUF") && note.message.contains("EN -> Z"),
        "{}",
        note.message
    );
    let c = cell(&s, "u_t");
    assert_eq!(paths(c, "A", "Z").len(), 1);
    assert_eq!(paths(c, "EN", "Z"), [] as [&sc_sdf::Entry; 0]);
}

/// A corner that no scenario has, an option outside its list and another mode are errors.
#[test]
fn bad_options_are_errors() {
    let db = rtr(libs());
    let mut t = timer_of(&db, &knobs());
    let snap = db.snapshot();
    let d = &snap.design;
    let l = d.libs.as_deref().unwrap();
    let mut code = |o: SdfOpts| sdf(&mut t, d, l, &o, &Plain, 1).unwrap_err().code().clone();
    let o = SdfOpts {
        min_corner: Some("nope".to_owned()),
        ..SdfOpts::default()
    };
    assert_eq!(code(o), SDF_CORNER_UNKNOWN);
    let o = SdfOpts {
        divider: '#',
        ..SdfOpts::default()
    };
    assert_eq!(code(o).as_str(), "TIM0809");
    let o = SdfOpts {
        timescale_ps: 7,
        ..SdfOpts::default()
    };
    assert_eq!(code(o).as_str(), "TIM0809");
    let o = SdfOpts {
        mode: Some("other".to_owned()),
        ..SdfOpts::default()
    };
    assert_eq!(code(o).as_str(), "TIM0810");
}

/// A long chain of inverters, cut in several chunks: the model and the report are the same at
/// 1 and 8 threads, and so are the bytes.
#[test]
fn sdf_is_identical_at_1_and_8_threads() {
    const N: usize = 400;
    let names: Vec<(String, String, String)> = (0..N)
        .map(|i| (format!("u{i}"), format!("n{i}"), format!("n{}", i + 1)))
        .collect();
    let pins: Vec<[(&str, &str); 2]> = names
        .iter()
        .map(|(_, a, y)| [("A", a.as_str()), ("Y", y.as_str())])
        .collect();
    #[allow(clippy::type_complexity, reason = "one use")]
    let insts: Vec<(&str, &str, &[(&str, &str)])> = names
        .iter()
        .zip(&pins)
        .map(|((n, _, _), p)| (n.as_str(), "INV", &p[..]))
        .collect();
    let last = format!("n{N}");
    let ports = [
        ("clk", PortDir::Input, "n_clk"),
        ("din", PortDir::Input, "n0"),
        ("dout", PortDir::Output, last.as_str()),
    ];
    let sdc = format!(
        "{HEAD}set_input_delay 10 -clock clk [get_ports din]\n\
         set_output_delay 5 -clock clk [get_ports dout]\nset_load 3 [get_ports dout]\n"
    );
    let db = make(libs(), &insts, &ports, &sdc);
    let go = |threads: usize| {
        let mut t = timer_of(&db, &knobs());
        let o = both(&t);
        let (s, r) = run(&db, &mut t, &o, threads);
        let mut bytes = Vec::new();
        sc_sdf::write(&s, &mut bytes).unwrap();
        (bytes, r.iopaths, r.interconnects, r.notes.len())
    };
    let one = go(1);
    assert_eq!(one.1, N);
    assert_eq!(one.2, N + 1);
    assert_eq!(go(8), one);
    assert_eq!(go(8), one);
}

/// An `sdf_cond` on a check arc with no start or end condition holds at both events, and a
/// pair of limits that cannot be joined stands as the halves that SDF can hold.
#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one fixture")]
fn a_check_sdf_cond_holds_at_both_events_and_unjoinable_limits_fall_back() {
    let lib = libs_edit(|l| {
        let m = l.masters.iter_mut().find(|m| m.name == "DFF").unwrap();
        for a in &mut m.arcs {
            if matches!(
                a.kind,
                craft_db::library::ArcKind::SetupRising | craft_db::library::ArcKind::HoldRising
            ) {
                a.sdf = Some(SdfCond {
                    cond: Some("SE".to_owned()),
                    ..SdfCond::default()
                });
            }
        }
    });
    let db = rtr(lib);
    let mut t = timer_of(&db, &knobs());
    let (s, r) = run(&db, &mut t, &SdfOpts::default(), 1);
    let k = checks(cell(&s, "u_ff2"));
    assert_eq!(k[0].kind, CheckKind::SetupHold);
    assert_eq!(k[0].scond.as_deref(), Some("SE"));
    assert_eq!(k[0].ccond.as_deref(), Some("SE"));
    assert_eq!(
        left_out(&r),
        [] as [&(
            std::string::String,
            std::string::String,
            craft_api::diag::Code
        ); 0]
    );
    // Negative hold with a larger setup is joined; a sum of zero is not: the setup stands alone.
    let lib = libs_edit(|l| {
        let m = l.masters.iter_mut().find(|m| m.name == "DFF").unwrap();
        for a in &mut m.arcs {
            if a.kind == craft_db::library::ArcKind::HoldRising {
                let n = Arc::make_mut(&mut a.tables);
                for t in [&mut n.rise_constraint, &mut n.fall_constraint]
                    .into_iter()
                    .flatten()
                {
                    t.values.iter_mut().for_each(|v| *v = -1000.0);
                }
            }
        }
    });
    let db = rtr(lib);
    let mut t = timer_of(&db, &knobs());
    let (s, r) = run(&db, &mut t, &SdfOpts::default(), 1);
    let k = checks(cell(&s, "u_ff2"));
    assert_eq!(k.len(), 1);
    assert_eq!(k[0].kind, CheckKind::Setup);
    assert_eq!(r.unexpressed_counts["TIM0816"], 2);
    assert_eq!(r.unexpressed[0].1, "CK -> D (HoldRising)");
}

/// The clock edge of a clock-to-output path follows `sdf_edges`: `noedge` and `end_edge` leave it
/// out (an `IOPATH` has no output edge), `start_edge` and `both_edges` write it, and an arc
/// without the attribute keeps it, because its kind says it is edge-triggered.
#[test]
fn sdf_edges_noedge_writes_no_clock_edge() {
    use craft_db::library::{ArcKind, SdfEdges};
    let go_both = |e: Option<SdfEdges>| {
        let lib = libs_edit(|l| {
            let m = l.masters.iter_mut().find(|m| m.name == "DFF").unwrap();
            let mut n = 0;
            for a in &mut m.arcs {
                if a.kind == ArcKind::RisingEdge {
                    n += 1;
                    a.sdf = e.map(|e| SdfCond {
                        edges: Some(e),
                        ..SdfCond::default()
                    });
                }
            }
            assert!(n > 0, "the test library has a clock-to-output arc");
        });
        let db = rtr(lib);
        let mut t = timer_of(&db, &knobs());
        let (s, r) = run(&db, &mut t, &SdfOpts::default(), 1);
        let noted = r.unexpressed_counts.get("TIM0821").copied().unwrap_or(0);
        let edges: Vec<Option<Edge>> = paths(cell(&s, "u_ff1"), "CK", "Q")
            .iter()
            .map(|e| match e {
                Entry::IoPath { input, .. } => input.edge,
                _ => unreachable!(),
            })
            .collect();
        assert_ne!(edges, [] as [std::option::Option<sc_sdf::Edge>; 0]);
        (edges, noted)
    };
    let go = |e: Option<SdfEdges>| go_both(e).0;
    // The library default is `noedge`; the writer keeps the edge instead and says so (TIM0821,
    // IEEE Std 1800-2023 32.4.1: a path without an edge annotates every specify path).
    assert!(go_both(None).1 > 0);
    for e in [
        SdfEdges::NoEdge,
        SdfEdges::StartEdge,
        SdfEdges::BothEdges,
        SdfEdges::EndEdge,
    ] {
        assert_eq!(go_both(Some(e)).1, 0, "{e:?}");
    }
    assert!(go(None).iter().all(|e| *e == Some(Edge::Posedge)));
    for e in [SdfEdges::StartEdge, SdfEdges::BothEdges] {
        assert!(go(Some(e)).iter().all(|e| *e == Some(Edge::Posedge)));
    }
    for e in [SdfEdges::NoEdge, SdfEdges::EndEdge] {
        assert!(go(Some(e)).iter().all(Option::is_none), "{e:?}");
    }
}

/// A clock-to-output arc of each clock edge between the same pins, both without an edge, lose one
/// delay: the path written later replaces the first. Each is counted with `TIM0822`, naming both
/// arcs. With the default (no `sdf_edges`) each keeps its edge and nothing is lost.
#[test]
fn two_clock_arcs_without_edge_are_counted() {
    use craft_db::library::{ArcKind, SdfEdges};
    let go = |e: Option<SdfEdges>| {
        let lib = libs_edit(|l| {
            let m = l.masters.iter_mut().find(|m| m.name == "DFF").unwrap();
            let mut fall = m
                .arcs
                .iter()
                .find(|a| a.kind == ArcKind::RisingEdge)
                .unwrap()
                .clone();
            fall.kind = ArcKind::FallingEdge;
            m.arcs.push(fall);
            for a in &mut m.arcs {
                if matches!(a.kind, ArcKind::RisingEdge | ArcKind::FallingEdge) {
                    a.sdf = e.map(|e| SdfCond {
                        edges: Some(e),
                        ..SdfCond::default()
                    });
                }
            }
        });
        let db = rtr(lib);
        let mut t = timer_of(&db, &knobs());
        let (s, r) = run(&db, &mut t, &SdfOpts::default(), 1);
        (paths(cell(&s, "u_ff1"), "CK", "Q").len(), r)
    };
    let (n, r) = go(Some(SdfEdges::NoEdge));
    assert_eq!(n, 2);
    assert_eq!(r.unexpressed_counts["TIM0822"], 2);
    let line = r
        .unexpressed
        .iter()
        .find(|u| u.2.as_str() == "TIM0822")
        .unwrap();
    assert_eq!(line.0, "DFF");
    assert_eq!(
        line.1,
        "CK -> Q (RisingEdge) replaced by CK -> Q (FallingEdge)"
    );
    let (n, r) = go(None);
    assert_eq!(n, 2);
    assert!(!r.unexpressed_counts.contains_key("TIM0822"));
}

/// A start edge on an arc without a clock edge cannot be written: `TIM0823` counts it, with the
/// arc. An end edge, a missing attribute and `noedge` are not counted.
#[test]
fn a_start_edge_on_a_combinational_arc_is_counted() {
    use craft_db::library::{ArcKind, SdfEdges};
    let go = |e: Option<SdfEdges>| {
        let lib = libs_edit(|l| {
            let m = l.masters.iter_mut().find(|m| m.name == "INV").unwrap();
            for a in &mut m.arcs {
                assert_eq!(a.kind, ArcKind::Combinational);
                a.sdf = e.map(|e| SdfCond {
                    edges: Some(e),
                    ..SdfCond::default()
                });
            }
        });
        let db = rtr(lib);
        let mut t = timer_of(&db, &knobs());
        run(&db, &mut t, &SdfOpts::default(), 1).1
    };
    for e in [SdfEdges::StartEdge, SdfEdges::BothEdges] {
        let r = go(Some(e));
        assert!(r.unexpressed_counts["TIM0823"] > 0, "{e:?}");
        let u = r.unexpressed.iter().find(|u| u.2.as_str() == "TIM0823");
        assert_eq!(u.unwrap().0, "INV");
        assert!(u.unwrap().1.contains("A -> Y (Combinational)"));
    }
    for e in [None, Some(SdfEdges::NoEdge), Some(SdfEdges::EndEdge)] {
        assert!(!go(e).unexpressed_counts.contains_key("TIM0823"), "{e:?}");
    }
}

/// A sink that writes the file as it receives it.
struct Bytes(Option<sc_sdf::Writer<Vec<u8>>>);

impl super::SdfSink for Bytes {
    fn header(&mut self, h: &sc_sdf::Header) -> Result<(), craft_api::diag::Diagnostic> {
        self.0 = Some(sc_sdf::Writer::new(h, Vec::new()).map_err(sink_error)?);
        Ok(())
    }
    fn cell(&mut self, c: Cell) -> Result<(), craft_api::diag::Diagnostic> {
        self.0.as_mut().unwrap().cell(&c).map_err(sink_error)
    }
}

#[allow(clippy::needless_pass_by_value, reason = "a map_err function")]
fn sink_error(e: std::io::Error) -> craft_api::diag::Diagnostic {
    crate::timer::invariant(e.to_string())
}

/// A chain of `n` inverters.
fn chain(n: usize) -> Db {
    let names: Vec<(String, String, String)> = (0..n)
        .map(|i| (format!("u{i}"), format!("n{i}"), format!("n{}", i + 1)))
        .collect();
    let pins: Vec<[(&str, &str); 2]> = names
        .iter()
        .map(|(_, a, y)| [("A", a.as_str()), ("Y", y.as_str())])
        .collect();
    #[allow(clippy::type_complexity, reason = "one use")]
    let insts: Vec<(&str, &str, &[(&str, &str)])> = names
        .iter()
        .zip(&pins)
        .map(|((n, _, _), p)| (n.as_str(), "INV", &p[..]))
        .collect();
    let last = format!("n{n}");
    let ports = [
        ("clk", PortDir::Input, "n_clk"),
        ("din", PortDir::Input, "n0"),
        ("dout", PortDir::Output, last.as_str()),
    ];
    let sdc = format!(
        "{HEAD}set_input_delay 10 -clock clk [get_ports din]\n\
         set_output_delay 5 -clock clk [get_ports dout]\nset_load 3 [get_ports dout]\n"
    );
    make(libs(), &insts, &ports, &sdc)
}

/// The cells go to the sink a wave at a time: with one thread no more than 4 chunks of 128
/// instances are alive at once, however many instances the design has, and the bytes of the
/// streamed file are those of the whole model, at any thread count.
#[test]
#[allow(clippy::many_single_char_names, reason = "short names of one fixture")]
fn the_sdf_is_streamed_in_bounded_memory() {
    // More than 4 waves of 512 nets for one thread and fewer than one for eight.
    const N: usize = 2200;
    let db = chain(N);
    let snap = db.snapshot();
    let d = &snap.design;
    let l = d.libs.as_deref().unwrap();
    let mut t = timer_of(&db, &knobs());
    let o = both(&t);
    let streamed = |threads: usize| {
        let mut t = timer_of(&db, &knobs());
        let mut sink = Bytes(None);
        let r = super::sdf_to(&mut t, d, l, &o, &Plain, threads, &mut sink).unwrap();
        (sink.0.unwrap().finish().unwrap(), r)
    };
    let (bytes1, r1) = streamed(1);
    assert_eq!(r1.iopaths, N);
    assert!(
        r1.cells > N + 1,
        "several interconnect cells after the instances"
    );
    assert_eq!(r1.peak_cells, 4 * 128, "one wave of one thread: {r1:?}");
    assert!(r1.peak_cells < r1.cells);
    let (bytes8, r8) = streamed(8);
    assert_eq!(bytes8, bytes1);
    assert_eq!(r8.cells, r1.cells, "the cells do not depend on the waves");
    assert_eq!(
        r8.peak_cells, N,
        "eight threads hold a wave of 4096 instances"
    );
    let (s, _) = run(&db, &mut t, &o, 1);
    let mut whole = Vec::new();
    sc_sdf::write(&s, &mut whole).unwrap();
    assert_eq!(whole, bytes1);
}
