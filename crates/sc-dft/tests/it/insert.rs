//! The stage `scan` on hand netlists: chains, ports, gates, resets, hierarchy.

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, ModuleId, NetId};
use craft_db::{MasterRef, PortDir};
use sc_dft::{
    Edge, InsertOpts, InsertReport, Mix, RuleOpts, RuleReport, ScanEnd, ScanRecord, TestConstants,
    TestSignal, check, insert,
};

use crate::common::{World, add_cell};

pub(crate) fn code(d: &Diagnostic) -> &str {
    d.code().as_str()
}

pub(crate) fn has<'a>(ds: &'a [Diagnostic], c: &str) -> &'a Diagnostic {
    ds.iter()
        .find(|d| code(d) == c)
        .unwrap_or_else(|| panic!("no {c} in {:?}", ds.iter().map(code).collect::<Vec<_>>()))
}

impl World {
    pub(crate) fn const0(&mut self) {
        let mut t = self.db.begin();
        t.add_const_net(self.top, false).unwrap();
        let _ = t.commit("const");
    }

    /// A scan flop as the stage `map` leaves it: the scan in and the scan enable on constant 0.
    pub(crate) fn sflop(
        &mut self,
        name: &str,
        cell: &str,
        clk: &str,
        d: &str,
        qpin: &str,
        q: &str,
    ) -> InstId {
        if self.try_net("<const0>").is_none() {
            self.const0();
        }
        self.cell(
            name,
            cell,
            &[
                ("CLK", clk),
                ("D", d),
                ("SCD", "<const0>"),
                ("SCE", "<const0>"),
                (qpin, q),
            ],
        )
    }

    /// A plain flop behind the multiplexer of the test-ready mapping.
    pub(crate) fn pflop(
        &mut self,
        name: &str,
        cell: &str,
        d: &str,
        q: &str,
        extra: &[(&str, &str)],
    ) -> InstId {
        if self.try_net("<const0>").is_none() {
            self.const0();
        }
        let mx = format!("{name}_mx");
        self.nets(&[&mx]);
        self.cell(
            &format!("{name}_scanmux"),
            "mux2_1",
            &[("A0", d), ("A1", "<const0>"), ("S", "<const0>"), ("X", &mx)],
        );
        let qpin = if cell == "dfqn_1" { "QN" } else { "Q" };
        let mut pins = vec![("CLK", "clk"), ("D", mx.as_str()), (qpin, q)];
        pins.extend_from_slice(extra);
        self.cell(name, cell, &pins)
    }

    pub(crate) fn try_net(&self, name: &str) -> Option<NetId> {
        let d = self.db.snapshot().design;
        (0..d.nets.len())
            .map(NetId::new)
            .find(|&n| d.nets.is_alive(n) && d.net_name(n) == name)
    }

    /// The name of the net on pin `port` of `inst`.
    pub(crate) fn net_name(&self, inst: InstId, port: &str) -> String {
        let d = self.db.snapshot().design;
        let pin = d
            .pins_of(inst)
            .into_iter()
            .find(|&p| self.db.name(*d.pins.port.get(p.raw())) == port)
            .unwrap_or_else(|| panic!("no pin {port}"));
        let n = d
            .pins
            .net
            .get(pin.raw())
            .unwrap_or_else(|| panic!("pin {port} open"));
        d.net_name(n).into_owned()
    }

    pub(crate) fn record(&self) -> ScanRecord {
        ScanRecord::of(&self.db.snapshot().design).unwrap().clone()
    }

    pub(crate) fn name_of(&self, inst: InstId) -> String {
        let d = self.db.snapshot().design;
        d.inst_name(inst).into_owned()
    }
}

pub(crate) fn consts(w: &World, o: &InsertOpts) -> TestConstants {
    let mut c = TestConstants::default();
    let d = w.db.snapshot().design;
    for (name, explicit, shift, cap) in [
        (
            o.scan_enable.as_deref().unwrap_or("scan_en"),
            o.scan_enable.is_some(),
            true,
            false,
        ),
        (
            o.test_mode.as_deref().unwrap_or("test_mode"),
            o.test_mode.is_some(),
            true,
            true,
        ),
    ] {
        if let Some(p) = sc_dft::existing_test_port(&d, name, explicit) {
            c.functional.push((p, false));
            c.shift.push((p, shift));
            c.capture.push((p, cap));
        }
    }
    c
}

pub(crate) fn rules(w: &World, o: &InsertOpts, threads: usize) -> RuleReport {
    let snap = w.db.snapshot();
    let d = &snap.design;
    check(
        d,
        d.libs.as_deref().unwrap(),
        &consts(w, o),
        &RuleOpts::default(),
        threads,
    )
    .unwrap()
}

pub(crate) fn run(
    w: &mut World,
    o: &InsertOpts,
    threads: usize,
) -> Result<InsertReport, Diagnostic> {
    let r = rules(w, o, threads);
    let snap = w.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let mut t = w.db.begin();
    let out = insert(&mut t, libs, &r, o, &|_| true, threads);
    if out.is_ok() {
        let _ = t.commit("dft.insert");
    }
    out
}

/// The rule check after the insertion, with the constants of the record.
pub(crate) fn after(w: &World) -> RuleReport {
    let snap = w.db.snapshot();
    let d = &snap.design;
    let c = TestConstants::of_record(ScanRecord::of(d).unwrap());
    check(d, d.libs.as_deref().unwrap(), &c, &RuleOpts::default(), 1).unwrap()
}

pub(crate) fn clean(w: &World) -> RuleReport {
    let r = after(w);
    assert!(
        r.violations.is_empty(),
        "{:?}",
        r.violations
            .iter()
            .map(|v| v.message.clone())
            .collect::<Vec<_>>()
    );
    r
}

/// `n` scan flops `f00`.. on `clk`, each from `d` and to its own `q<i>`.
pub(crate) fn flops(w: &mut World, n: usize) -> Vec<InstId> {
    (0..n)
        .map(|i| {
            let q = format!("q{i}");
            w.nets(&[&q]);
            w.sflop(&format!("f{i:02}"), "sdfxtp_1", "clk", "d", "Q", &q)
        })
        .collect()
}

/// One flop per entry of `cells`, each with its output on a net of its own: a scan flop
/// (`sdfxtp_1`, `sdfqn_1`, `sdfhqn_1`) as the mapping leaves it, or a plain flop (`dfxtp_1`,
/// `dfqn_1`) behind its multiplexer.
pub(crate) fn sflop_chain(w: &mut World, cells: &[&str]) -> Vec<InstId> {
    cells
        .iter()
        .enumerate()
        .map(|(i, cell)| {
            let q = format!("q{i}");
            w.nets(&[&q]);
            let name = format!("f{i:02}");
            if cell.starts_with("df") {
                return w.pflop(&name, cell, "d", &q, &[]);
            }
            let pin = if cell.ends_with("qn_1") { "QN" } else { "Q" };
            w.sflop(&name, cell, "clk", "d", pin, &q)
        })
        .collect()
}

pub(crate) fn names(w: &World, c: &sc_dft::Chain) -> Vec<String> {
    c.cells.iter().map(|x| w.name_of(x.inst)).collect()
}

#[test]
fn one_domain_one_chain_in_logical_order() {
    let mut w = World::new();
    let f = flops(&mut w, 3);
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    let rec = w.record();
    assert_eq!(rec.chains.len(), 1);
    assert_eq!(names(&w, &rec.chains[0]), ["f00", "f01", "f02"]);
    assert_eq!(r.chains[0].length, 3);
    assert_eq!(
        (r.chains[0].scan_in.as_str(), r.chains[0].scan_out.as_str()),
        ("scan_in_0", "scan_out_0")
    );
    // The scan in of each cell is on the net of the scan out of the one before.
    assert_eq!(w.net_name(f[1], "SCD"), "q0");
    assert_eq!(w.net_name(f[2], "SCD"), "q1");
    assert_eq!(w.net_name(f[0], "SCD"), "scan_in_0");
    assert_eq!(w.net_name(f[0], "SCE"), "scan_en");
    assert_eq!(rec.ports.scan_enable, w.port("scan_en"));
    assert!(rec.ports.test_mode.is_none());
    assert_eq!(r.ports_created, ["scan_in_0", "scan_out_0"]);
    let n = has(&r.notes, "DFT0026");
    assert_eq!(n.message, "scan in ports created: `scan_in_0`");
    assert_eq!(
        has(&r.notes, "DFT0027").message,
        "scan out ports created: `scan_out_0`"
    );
    assert_eq!(
        has(&r.notes, "DFT0028").message,
        "the scan enable is the existing input port `scan_en`, which nothing reads"
    );
    let a = clean(&w);
    assert_eq!(a.chains_checked, 1);
    assert_eq!(a.cells_checked, 3);
}

#[test]
fn chains_balance_within_one() {
    let mut w = World::new();
    flops(&mut w, 10);
    let o = InsertOpts {
        chains: 3,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let lens: Vec<usize> = w.record().chains.iter().map(|c| c.cells.len()).collect();
    assert_eq!(lens, [4, 3, 3]);
    clean(&w);
}

#[test]
fn max_length_sets_the_chain_count() {
    let mut w = World::new();
    flops(&mut w, 10);
    let o = InsertOpts {
        max_length: 4,
        ..InsertOpts::default()
    };
    let r = run(&mut w, &o, 1).unwrap();
    assert_eq!(r.chains.len(), 3);
    assert_eq!(
        r.ports_created,
        [
            "scan_in_0",
            "scan_out_0",
            "scan_in_1",
            "scan_out_1",
            "scan_in_2",
            "scan_out_2"
        ]
    );
    clean(&w);
}

fn world_two_clocks() -> World {
    let mut w = World::with(&["clk", "clk2", "scan_en", "test_mode", "rst_n", "d"]);
    w.nets(&["q0", "q1", "q2"]);
    w.sflop("a0", "sdfxtp_1", "clk", "d", "Q", "q0");
    w.sflop("a1", "sdfxtp_1", "clk", "d", "Q", "q1");
    w.sflop("b0", "sdfxtp_1", "clk2", "d", "Q", "q2");
    w
}

#[test]
fn two_clocks_give_two_domains() {
    let mut w = world_two_clocks();
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    let rec = w.record();
    assert_eq!(rec.chains.len(), 2);
    assert_eq!(rec.chains[0].domain.clock, w.port("clk"));
    assert_eq!(rec.chains[1].domain.clock, w.port("clk2"));
    assert_eq!(
        r.chains.iter().map(|c| c.length).collect::<Vec<_>>(),
        [2, 1]
    );
    assert_ne!(rec.chains[0].scan_in, rec.chains[1].scan_in);
    assert_eq!(rec.chains[0].partition, "clk_rise");
    clean(&w);
}

#[test]
fn edges_put_falling_edge_cells_first() {
    let mut w = World::new();
    w.nets(&["q0", "q1", "q2"]);
    w.sflop("a0", "sdfxtp_1", "clk", "d", "Q", "q0");
    w.sflop("b0", "sdfxtn_1", "clk", "d", "Q", "q1");
    w.sflop("a1", "sdfxtp_1", "clk", "d", "Q", "q2");
    let o = InsertOpts {
        mix: Mix::Edges,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let rec = w.record();
    assert_eq!(rec.chains.len(), 1);
    assert_eq!(names(&w, &rec.chains[0]), ["b0", "a0", "a1"]);
    assert_eq!(rec.chains[0].domain.edge, Edge::Rising);
    clean(&w);
    // Without the mix the edges are two chains.
    let mut w2 = World::new();
    w2.nets(&["q0", "q1", "q2"]);
    w2.sflop("a0", "sdfxtp_1", "clk", "d", "Q", "q0");
    w2.sflop("b0", "sdfxtn_1", "clk", "d", "Q", "q1");
    run(&mut w2, &InsertOpts::default(), 1).unwrap();
    assert_eq!(w2.record().chains.len(), 2);
}

#[test]
fn a_falling_cell_after_a_rising_one_is_a_chain_clock_error() {
    // The record of `edges` allows falling cells only before the rising ones.
    let mut w = World::new();
    w.nets(&["q0", "q1"]);
    w.sflop("a0", "sdfxtp_1", "clk", "d", "Q", "q0");
    w.sflop("b0", "sdfxtn_1", "clk", "d", "Q", "q1");
    let o = InsertOpts {
        mix: Mix::Edges,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let mut rec = w.record();
    rec.chains[0].cells.reverse();
    crate::common::set_record(&mut w, rec);
    let r = after(&w);
    let v = has(&r.violations, "DFT0004");
    assert!(v.message.contains("position"), "{}", v.message);
}

#[test]
fn shared_scan_out_gets_a_mux_on_scan_enable() {
    let mut w = World::new();
    let f = flops(&mut w, 2);
    {
        let mut t = w.db.begin();
        let n = t.add_net(craft_db::ROOT_SCOPE, "dout", w.top).unwrap();
        let p = t.add_port(w.top, "dout", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let _ = t.commit("out");
    }
    let drv = w.cell("drv", "buf_1", &[("A", "q1"), ("X", "dout")]);
    let o = InsertOpts {
        shared_scan_out: vec!["dout".into()],
        ..InsertOpts::default()
    };
    let r = run(&mut w, &o, 1).unwrap();
    let rec = w.record();
    let ScanEnd::SharedPort { port, mux: Some(m) } = rec.chains[0].scan_out else {
        panic!("not shared with a mux")
    };
    assert_eq!(port, w.port("dout"));
    assert_eq!(w.net_name(m, "S"), "scan_en");
    assert_eq!(w.net_name(m, "A1"), "q1");
    // The port keeps its net and its name (a written netlist names the port bit by it): the
    // mux drives it, and the driver of the function moved to another net.
    let d = w.db.snapshot().design;
    let net = d.ports.net_of(port).unwrap();
    assert_eq!(d.net_name(net), "dout");
    assert_eq!(w.net_name(m, "X"), "dout");
    assert_ne!(w.net_name(m, "A0"), "dout");
    assert_eq!(w.net_name(drv, "X"), w.net_name(m, "A0"));
    assert_eq!(r.ports_created, ["scan_in_0"]);
    assert!(r.notes.iter().all(|n| code(n) != "DFT0027"));
    let _ = f;
    clean(&w);
}

#[test]
fn a_flop_that_drives_a_shared_scan_out_directly_keeps_its_chain() {
    let mut w = World::new();
    let f = flops(&mut w, 2);
    let n = w.net("q1");
    {
        let mut t = w.db.begin();
        let p = t.add_port(w.top, "dout", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let _ = t.commit("out");
    }
    let o = InsertOpts {
        shared_scan_out: vec!["dout".into()],
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let rec = w.record();
    let ScanEnd::SharedPort { port, mux: Some(m) } = rec.chains[0].scan_out else {
        panic!("not shared with a mux")
    };
    // The flop and both data inputs of the mux are on the function net, never on the net of
    // the port (a loop through the mux).
    let d = w.db.snapshot().design;
    let port_net = d.ports.net_of(port).unwrap();
    let out = d.net_name(port_net).into_owned();
    assert_eq!(out, "q1");
    assert_eq!(w.net_name(m, "X"), out);
    assert_ne!(w.net_name(m, "A0"), out);
    assert_eq!(w.net_name(m, "A0"), w.net_name(m, "A1"));
    assert_eq!(w.net_name(f[1], "Q"), w.net_name(m, "A0"));
    clean(&w);
}

#[test]
fn a_shared_scan_out_net_with_another_driving_port_is_refused() {
    // A feedthrough: the input port `thru` is on the net of the output port `dout`.
    let mut w = World::new();
    flops(&mut w, 2);
    let n = w.net("q1");
    {
        let mut t = w.db.begin();
        let p = t.add_port(w.top, "dout", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let p = t.add_port(w.top, "thru", None, PortDir::Input).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let _ = t.commit("ports");
    }
    let o = InsertOpts {
        shared_scan_out: vec!["dout".into()],
        ..InsertOpts::default()
    };
    let e = run(&mut w, &o, 1).unwrap_err();
    assert_eq!(code(&e), "DFT0034");
    assert!(
        e.message.contains("`dout`") && e.message.contains("`thru`"),
        "{}",
        e.message
    );
}

#[test]
fn two_shared_scan_outs_on_one_net_are_refused() {
    let mut w = World::new();
    flops(&mut w, 2);
    let n = w.net("q1");
    {
        let mut t = w.db.begin();
        for name in ["o0", "o1"] {
            let p = t.add_port(w.top, name, None, PortDir::Output).unwrap();
            t.connect_port(p, Some(n)).unwrap();
        }
        let _ = t.commit("ports");
    }
    let o = InsertOpts {
        shared_scan_out: vec!["o0".into(), "o1".into()],
        chains: 2,
        ..InsertOpts::default()
    };
    let e = run(&mut w, &o, 2).unwrap_err();
    assert_eq!(code(&e), "DFT0034");
    assert!(
        e.message.contains("another shared scan out"),
        "{}",
        e.message
    );
}

#[test]
fn shared_scan_in_adds_no_cell() {
    let mut w = World::new();
    let f = flops(&mut w, 2);
    let before = w.db.snapshot().design.insts.len();
    let o = InsertOpts {
        shared_scan_in: vec!["d".into()],
        ..InsertOpts::default()
    };
    let r = run(&mut w, &o, 1).unwrap();
    assert_eq!(w.db.snapshot().design.insts.len(), before);
    assert_eq!(r.ports_created, ["scan_out_0"]);
    assert_eq!(w.net_name(f[0], "SCD"), "d");
    assert!(matches!(
        w.record().chains[0].scan_in,
        ScanEnd::SharedPort { mux: None, .. }
    ));
    clean(&w);
}

fn gate_world(sce: &str) -> (World, InstId) {
    let mut w = World::new();
    w.nets(&["gclk", "q0"]);
    if sce == "<const0>" {
        w.const0();
    }
    let g = w.cell(
        "icg",
        "sdlclkp_1",
        &[
            ("CLK", "clk"),
            ("GATE", "d"),
            ("SCE", sce),
            ("GCLK", "gclk"),
        ],
    );
    w.sflop("f0", "sdfxtp_1", "gclk", "d", "Q", "q0");
    (w, g)
}

#[test]
fn inserted_clock_gate_test_enable_goes_to_scan_enable() {
    let (mut w, g) = gate_world("<const0>");
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    assert_eq!((r.gates_rewired, r.gates_kept), (1, 0));
    assert_eq!(w.net_name(g, "SCE"), "scan_en");
    assert_eq!(
        has(&r.notes, "DFT0040").message,
        "1 clock gate test enables wired to the scan enable, 0 kept as they are"
    );
    let a = clean(&w);
    assert_eq!((a.gates.gates, a.gates.open), (1, 1));
}

#[test]
fn an_rtl_driven_test_enable_is_kept_and_counted() {
    let (mut w, g) = gate_world("test_mode");
    let o = InsertOpts {
        test_mode: Some("test_mode".into()),
        ..InsertOpts::default()
    };
    let r = run(&mut w, &o, 1).unwrap();
    assert_eq!((r.gates_rewired, r.gates_kept), (0, 1));
    assert_eq!(w.net_name(g, "SCE"), "test_mode");
    assert_eq!(
        has(&r.notes, "DFT0040").message,
        "0 clock gate test enables wired to the scan enable, 1 kept as they are"
    );
}

#[test]
fn an_internal_reset_is_held_inactive_in_test_mode() {
    let mut w = World::with(&["clk", "scan_en", "rst_n", "d"]);
    w.nets(&["q0", "q1", "rq"]);
    // The reset of f0 comes from a gate on the reset port and a data signal.
    w.cell("rg", "and2_1", &[("A", "rst_n"), ("B", "d"), ("X", "rq")]);
    w.pflop("f0", "dfrtp_1", "d", "q0", &[("RESET_B", "rq")]);
    w.pflop("f1", "dfrtp_1", "q0", "q1", &[("RESET_B", "rst_n")]);
    let o = InsertOpts::default();
    let pre = rules(&w, &o, 1);
    assert_eq!(code(&pre.violations[0]), "DFT0006");
    let r = run(&mut w, &o, 1).unwrap();
    assert_eq!((r.reset_fixes, r.reset_gates, r.held_ports), (1, 1, 1));
    let rec = w.record();
    let tm = rec.ports.test_mode.unwrap();
    assert_eq!(tm, w.port("test_mode"));
    assert_eq!(rec.ports.held.len(), 1);
    assert_eq!(rec.ports.held[0].0, w.port("rst_n"));
    assert!(rec.ports.held[0].1.shift && rec.ports.held[0].1.capture == Some(true));
    assert_eq!(
        has(&r.notes, "DFT0025").message,
        "the test mode port `test_mode` was created: it is read by the reset fixes"
    );
    assert_eq!(
        has(&r.notes, "DFT0041").message,
        "1 asynchronous controls driven from inside the design are forced inactive by 1 gates on the test mode"
    );
    assert_eq!(
        has(&r.notes, "DFT0042").message,
        "1 top ports hold asynchronous controls inactive in test: `rst_n=1`"
    );
    // The reset pin is on the output of an OR with the test mode.
    let f0 = rec.chains[0].cells[0].inst;
    let g = {
        let d = w.db.snapshot().design;
        let net = w.net_name(f0, "RESET_B");
        (0..d.insts.len())
            .map(InstId::new)
            .find(|&i| {
                d.insts.is_alive(i) && w.name_of(i).starts_with('g') && w.net_name_or(i, "X") == net
            })
            .unwrap()
    };
    assert_eq!(w.net_name(g, "B"), "test_mode");
    assert_eq!(w.net_name(g, "A"), "rq");
    clean(&w);
}

impl World {
    fn net_name_or(&self, inst: InstId, port: &str) -> String {
        let d = self.db.snapshot().design;
        d.pins_of(inst)
            .into_iter()
            .find(|&p| self.db.name(*d.pins.port.get(p.raw())) == port)
            .and_then(|p| *d.pins.net.get(p.raw()))
            .map(|n| d.net_name(n).into_owned())
            .unwrap_or_default()
    }
}

#[test]
fn a_held_async_port_is_held_in_test_and_free_in_functional_mode() {
    let mut w = World::with(&["clk", "scan_en", "rst_n", "d"]);
    w.nets(&["q0", "q1"]);
    w.pflop("f0", "dfrtp_1", "d", "q0", &[("RESET_B", "rst_n")]);
    w.pflop("f1", "dfrtp_1", "q0", "q1", &[("RESET_B", "rst_n")]);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    let rec = w.record();
    let rst = w.port("rst_n");
    assert_eq!(rec.ports.held.len(), 1);
    assert_eq!(rec.ports.held[0].0, rst);
    assert_eq!(rec.ports.held[0].1.functional, None);
    assert!(rec.ports.held[0].1.shift);
    assert_eq!(rec.ports.held[0].1.capture, Some(true));
    // The constants of the record hold it in shift and capture, not in functional mode.
    let c = TestConstants::of_record(&rec);
    assert!(
        c.functional.iter().all(|e| e.0 != rst),
        "{:?}",
        c.functional
    );
    assert!(c.shift.contains(&(rst, true)));
    assert!(c.capture.contains(&(rst, true)));
    // The record keeps the value through its bytes.
    let back = ScanRecord::from_bytes(&rec.to_bytes().unwrap()).unwrap();
    assert_eq!(back, rec);
    clean(&w);
}

#[test]
fn a_port_needed_at_both_values_is_an_error() {
    let mut w = World::with(&["clk", "scan_en", "rst_n", "d"]);
    w.nets(&["q0", "q1", "rn"]);
    w.cell("iv", "inv_1", &[("A", "rst_n"), ("X", "rn")]);
    w.pflop("f0", "dfrtp_1", "d", "q0", &[("RESET_B", "rst_n")]);
    w.pflop("f1", "dfrtp_1", "q0", "q1", &[("RESET_B", "rn")]);
    let e = run(&mut w, &InsertOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0039");
    assert_eq!(
        e.message,
        "the port `rst_n` must be 0 for some asynchronous controls and 1 for others to be inactive"
    );
}

#[test]
fn a_chain_through_qn_records_the_inversion() {
    let mut w = World::new();
    w.nets(&["q0", "q1"]);
    w.sflop("f0", "sdfqn_1", "clk", "d", "QN", "q0");
    w.sflop("f1", "sdfxtp_1", "clk", "d", "Q", "q1");
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    let rec = w.record();
    assert_eq!(
        rec.chains[0]
            .cells
            .iter()
            .map(|c| c.inverted)
            .collect::<Vec<_>>(),
        [true, false]
    );
    assert_eq!(r.chains[0].inverting, 1);
    let d = w.db.snapshot().design;
    let so = rec.chains[0].cells[0].so;
    assert_eq!(w.db.name(*d.pins.port.get(so.raw())), "QN");
    clean(&w);
}

#[test]
fn a_qn_flop_behind_its_multiplexer_records_the_inversion() {
    // `dfqn_1` stores the complement of its data pin and shows the state on `QN`: the data
    // arrives at `QN` inverted, though the output function is the state itself.
    let mut w = World::new();
    sflop_chain(
        &mut w,
        &["dfqn_1", "dfxtp_1", "dfqn_1", "sdfhqn_1", "sdfqn_1"],
    );
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    let rec = w.record();
    assert_eq!(
        rec.chains[0]
            .cells
            .iter()
            .map(|c| c.inverted)
            .collect::<Vec<_>>(),
        [true, false, true, true, true]
    );
    assert_eq!(r.chains[0].inverting, 4);
    clean(&w);
}

#[test]
fn a_flop_whose_next_state_follows_its_data_pin_in_both_senses_is_an_error() {
    let mut w = World::new();
    w.nets(&["q0"]);
    w.pflop("f0", "dfxor_1", "d", "q0", &[("E", "d")]);
    let e = run(&mut w, &InsertOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0061");
    assert_eq!(
        e.message,
        "flop `f0`: the next state is neither the pin `D` that its multiplexer drives nor its complement"
    );
}

#[test]
fn a_flop_whose_next_state_does_not_read_its_data_pin_is_an_error() {
    let mut w = World::new();
    w.nets(&["q0"]);
    w.pflop("f0", "dfnd_1", "d", "q0", &[("E", "d")]);
    let before = w.db.snapshot();
    let e = run(&mut w, &InsertOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0061");
    assert_eq!(
        e.message,
        "flop `f0`: the next state is neither the pin `D` that its multiplexer drives nor its complement"
    );
    assert!(w.db.snapshot().design.content_eq(&before.design));
}

#[test]
fn a_next_state_that_reads_too_many_pins_is_its_own_error() {
    let mut w = World::new();
    w.nets(&["q0"]);
    let extra: Vec<(String, &str)> = (0..11).map(|i| (format!("E{i:02}"), "d")).collect();
    let extra: Vec<(&str, &str)> = extra.iter().map(|(p, n)| (p.as_str(), *n)).collect();
    w.pflop("f0", "dfwide_1", "d", "q0", &extra);
    let before = w.db.snapshot();
    let e = run(&mut w, &InsertOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0063");
    assert_eq!(
        e.message,
        "flop `f0`: the next state reads 11 pins besides `D`, more than the 10 whose values the check of its polarity tries"
    );
    assert!(w.db.snapshot().design.content_eq(&before.design));
}

#[test]
fn a_flop_with_q_and_qn_behind_its_multiplexer_takes_q() {
    let mut w = World::new();
    w.nets(&["q0", "qn0", "q1"]);
    w.pflop("f0", "dfbq_1", "d", "q0", &[("QN", "qn0")]);
    w.pflop("f1", "dfqn_1", "d", "q1", &[]);
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    let rec = w.record();
    let d = w.db.snapshot().design;
    let cells = &rec.chains[0].cells;
    assert_eq!(w.db.name(*d.pins.port.get(cells[0].so.raw())), "Q");
    assert_eq!(
        cells.iter().map(|c| c.inverted).collect::<Vec<_>>(),
        [false, true]
    );
    assert_eq!(r.chains[0].inverting, 1);
    clean(&w);
    let s = crate::shift::report(&w, 1000, 1);
    crate::shift::clean(&s);
    assert_eq!(s.proved, 3);
}

#[test]
fn a_plain_flop_goes_through_its_multiplexer() {
    let mut w = World::new();
    w.nets(&["q0", "q1"]);
    let f0 = w.pflop("f0", "dfxtp_1", "d", "q0", &[]);
    w.pflop("f1", "dfxtp_1", "q0", "q1", &[]);
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    assert_eq!(r.mux_cells, 2);
    let rec = w.record();
    assert_eq!(rec.inserted.len(), 2);
    let m = rec.inserted[0];
    assert_eq!(w.name_of(m), "f0_scanmux");
    assert_eq!(w.net_name(m, "S"), "scan_en");
    assert_eq!(w.net_name(m, "A1"), "scan_in_0");
    assert_eq!(w.net_name(m, "A0"), "d");
    let d = w.db.snapshot().design;
    assert_eq!(
        w.db.name(*d.pins.port.get(rec.chains[0].cells[0].si.raw())),
        "A1"
    );
    assert_eq!(
        w.db.name(*d.pins.port.get(rec.chains[0].cells[0].so.raw())),
        "Q"
    );
    let _ = f0;
    clean(&w);
}

#[test]
fn a_flop_output_with_no_function_is_not_taken_for_the_state() {
    let mut w = World::new();
    w.nets(&["q0"]);
    w.pflop("f0", "dfu_1", "d", "q0", &[]);
    let e = run(&mut w, &InsertOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0045");
    assert_eq!(
        e.message,
        "flop `f0` has the output `Q` with no function and no other output that shows its stored value: the library does not say which pin is the state"
    );
}

#[test]
fn a_flop_with_no_scan_cell_and_no_multiplexer_is_an_error() {
    let mut w = World::new();
    w.nets(&["q0"]);
    w.cell("f0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q0")]);
    let e = run(&mut w, &InsertOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0043");
    assert_eq!(
        e.message,
        "flop `f0` has no scan cell and no multiplexer in front of its data pin: map the design with `scan` on before the stage `scan`"
    );
}

#[test]
fn a_taken_scan_port_name_gets_a_new_name() {
    let mut w = World::new();
    w.nets(&["q0", "y"]);
    // The input `scan_en` is read by functional logic.
    w.cell("fn", "and2_1", &[("A", "scan_en"), ("B", "d"), ("X", "y")]);
    w.sflop("f0", "sdfxtp_1", "clk", "d", "Q", "q0");
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    let rec = w.record();
    assert_ne!(rec.ports.scan_enable, w.port("scan_en"));
    assert_eq!(rec.ports.scan_enable, w.port("scan_en_1"));
    assert_eq!(
        has(&r.notes, "DFT0029").message,
        "the name `scan_en` of the scan enable is taken: the port is `scan_en_1`"
    );
    assert_eq!(
        has(&r.notes, "DFT0024").message,
        "the scan enable port `scan_en_1` was created"
    );
    clean(&w);
}

#[test]
fn named_ports_are_checked() {
    let mut w = World::new();
    flops(&mut w, 2);
    let o = InsertOpts {
        scan_in: vec!["si".into(), "sj".into()],
        ..InsertOpts::default()
    };
    let e = run(&mut w, &o, 1).unwrap_err();
    assert_eq!(code(&e), "DFT0035");
    assert_eq!(
        e.message,
        "2 ports are named for scan in, and the chains are 1"
    );
    let o = InsertOpts {
        scan_in: vec!["si".into()],
        shared_scan_in: vec!["d".into()],
        ..InsertOpts::default()
    };
    assert_eq!(code(&run(&mut w, &o, 1).unwrap_err()), "DFT0036");
    let o = InsertOpts {
        shared_scan_out: vec!["d".into()],
        ..InsertOpts::default()
    };
    let e = run(&mut w, &o, 1).unwrap_err();
    assert_eq!(code(&e), "DFT0034");
    assert_eq!(
        e.message,
        "the port `d` named for the shared scan out is not an output"
    );
    let o = InsertOpts {
        scan_out: vec!["clk".into()],
        ..InsertOpts::default()
    };
    assert_eq!(code(&run(&mut w, &o, 1).unwrap_err()), "DFT0034");
    // Named ports are used as given.
    let o = InsertOpts {
        scan_in: vec!["si".into()],
        scan_out: vec!["so".into()],
        scan_enable: Some("scan_en".into()),
        ..InsertOpts::default()
    };
    let r = run(&mut w, &o, 1).unwrap();
    assert_eq!(r.ports_created, ["si", "so"]);
}

#[test]
fn insert_twice_is_an_error() {
    let mut w = World::new();
    flops(&mut w, 2);
    run(&mut w, &InsertOpts::default(), 1).unwrap();
    // The second run: the rule check of the stitched design is clean, the record is there.
    let r = rules(&w, &InsertOpts::default(), 1);
    let snap = w.db.snapshot();
    let mut t = w.db.begin();
    let e = insert(
        &mut t,
        snap.design.libs.as_deref().unwrap(),
        &r,
        &InsertOpts::default(),
        &|_| true,
        1,
    )
    .unwrap_err();
    assert_eq!(code(&e), "DFT0031");
}

#[test]
fn no_scannable_flop_is_an_error() {
    let mut w = World::new();
    let e = run(&mut w, &InsertOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0032");
}

#[test]
fn the_test_mode_is_the_select_of_a_shared_scan_out_when_asked() {
    let mut w = World::new();
    flops(&mut w, 1);
    {
        let mut t = w.db.begin();
        let n = t.add_net(craft_db::ROOT_SCOPE, "dout", w.top).unwrap();
        let p = t.add_port(w.top, "dout", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let _ = t.commit("out");
    }
    let o = InsertOpts {
        shared_scan_out: vec!["dout".into()],
        shared_out_select: TestSignal::TestMode,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let ScanEnd::SharedPort { mux: Some(m), .. } = w.record().chains[0].scan_out else {
        panic!()
    };
    assert_eq!(w.net_name(m, "S"), "test_mode");
}

// ---- hierarchy --------------------------------------------------------------------------

/// A leaf module `name` with ports `clk`, `d`, `q` and two scan flops in a row.
pub(crate) fn leaf(w: &mut World, name: &str) -> ModuleId {
    let mut t = w.db.begin();
    let m = t.add_module(name);
    for (p, dir) in [
        ("clk", PortDir::Input),
        ("d", PortDir::Input),
        ("q", PortDir::Output),
    ] {
        let n = t.add_net(craft_db::ROOT_SCOPE, p, m).unwrap();
        let port = t.add_port(m, p, None, dir).unwrap();
        t.connect_port(port, Some(n)).unwrap();
    }
    let n0 = t.add_net(craft_db::ROOT_SCOPE, "n0", m).unwrap();
    let z = t.add_const_net(m, false).unwrap();
    let net = |t: &craft_db::Txn<'_>, n: &str| {
        let d = t.design();
        (0..d.nets.len())
            .map(NetId::new)
            .find(|&i| d.nets.is_alive(i) && *d.nets.parent.get(i.raw()) == m && d.net_name(i) == n)
            .unwrap()
    };
    let (clk, dd, q) = (net(&t, "clk"), net(&t, "d"), net(&t, "q"));
    add_cell(
        &mut t,
        m,
        "ff0",
        "sdfxtp_1",
        &[("CLK", clk), ("D", dd), ("SCD", z), ("SCE", z), ("Q", n0)],
    );
    add_cell(
        &mut t,
        m,
        "ff1",
        "sdfxtp_1",
        &[("CLK", clk), ("D", n0), ("SCD", z), ("SCE", z), ("Q", q)],
    );
    let _ = t.commit("leaf");
    m
}

pub(crate) fn instance(
    w: &mut World,
    name: &str,
    m: ModuleId,
    clk: &str,
    d: &str,
    q: &str,
) -> InstId {
    let (cn, dn, qn) = (w.net(clk), w.net(d), w.net(q));
    let mut t = w.db.begin();
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, w.top, MasterRef::Module(m))
        .unwrap();
    for (p, n) in [("clk", cn), ("d", dn), ("q", qn)] {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    let _ = t.commit("inst");
    i
}

pub(crate) fn hier() -> World {
    let mut w = World::new();
    w.nets(&["qa", "qb"]);
    let a = leaf(&mut w, "leaf_a");
    let b = leaf(&mut w, "leaf_b");
    instance(&mut w, "ua", a, "clk", "d", "qa");
    instance(&mut w, "ub", b, "clk", "d", "qb");
    w
}

fn ports_of(w: &World, module: &str) -> usize {
    let d = w.db.snapshot().design;
    let m = (0..d.modules.len())
        .find(|&i| w.db.name(*d.modules.name.get(i)) == module)
        .unwrap();
    d.module_ports(ModuleId::new(m)).len()
}

#[test]
fn two_instances_of_a_module_get_two_segments() {
    let mut w = hier();
    assert_eq!((ports_of(&w, "leaf_a"), ports_of(&w, "leaf_b")), (3, 3));
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    assert_eq!(r.chains.len(), 1);
    assert_eq!((r.chains[0].length, r.chains[0].segments), (4, 2));
    let rec = w.record();
    assert_eq!(names(&w, &rec.chains[0]), ["ff0", "ff1", "ff0", "ff1"]);
    // One port each for the scan enable, the link in and the link out per leaf: punched once
    // per module boundary, the chain crosses it in both modules.
    assert_eq!((ports_of(&w, "leaf_a"), ports_of(&w, "leaf_b")), (6, 6));
    let a = clean(&w);
    assert_eq!(a.cells_checked, 4);
}

/// A module that the design instantiates twice cannot get a scan cell of its own: the cell would
/// be in both occurrences. The insertion says so and changes nothing.
#[test]
fn scan_into_a_module_with_two_occurrences_is_refused() {
    let mut w = World::new();
    w.nets(&["qa", "qb"]);
    let a = leaf(&mut w, "leaf_a");
    instance(&mut w, "ua", a, "clk", "d", "qa");
    instance(&mut w, "ub", a, "clk", "d", "qb");
    let epoch = w.db.snapshot().epoch;
    let e = run(&mut w, &InsertOpts::default(), 1).unwrap_err();
    // The rule check reports a module with two occurrences (`DB0225`), and the insertion refuses a
    // design with a violation.
    assert_eq!(e.code().as_str(), "DFT0033");
    assert!(
        e.message.contains("DB0225") && e.message.contains("`leaf_a`"),
        "{}",
        e.message
    );
    assert_eq!(w.db.snapshot().epoch, epoch);
}

/// A mid module `mid` with ports `clk`, `d`, `q` that holds two instances of `leaf`, in a row.
fn mid(w: &mut World, leaf: ModuleId) -> ModuleId {
    let mut t = w.db.begin();
    let m = t.add_module("mid");
    let mut nets = Vec::new();
    for (p, dir) in [
        ("clk", PortDir::Input),
        ("d", PortDir::Input),
        ("q", PortDir::Output),
    ] {
        let n = t.add_net(craft_db::ROOT_SCOPE, p, m).unwrap();
        let port = t.add_port(m, p, None, dir).unwrap();
        t.connect_port(port, Some(n)).unwrap();
        nets.push(n);
    }
    let link = t.add_net(craft_db::ROOT_SCOPE, "link", m).unwrap();
    for (name, d, q) in [("l0", nets[1], link), ("l1", link, nets[2])] {
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, name, m, MasterRef::Module(leaf))
            .unwrap();
        for (p, n) in [("clk", nets[0]), ("d", d), ("q", q)] {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
    }
    let _ = t.commit("mid");
    m
}

#[test]
fn three_levels_get_one_segment_per_instance_and_one_port_per_boundary() {
    let mut w = World::new();
    w.nets(&["qa"]);
    let l = leaf(&mut w, "leaf");
    let m = mid(&mut w, l);
    instance(&mut w, "um", m, "clk", "d", "qa");
    // The leaf is shared by the two instances: make one module per instance.
    {
        let mut t = w.db.begin();
        craft_db::uniquify(&mut t).unwrap();
        let _ = t.commit("uniquify");
    }
    assert_eq!(ports_of(&w, "mid"), 3);
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    assert_eq!(r.chains.len(), 1);
    assert_eq!((r.chains[0].length, r.chains[0].segments), (4, 2));
    let rec = w.record();
    assert_eq!(names(&w, &rec.chains[0]), ["ff0", "ff1", "ff0", "ff1"]);
    // Each leaf module: the scan enable, the link in and the link out. The mid module: the
    // scan enable, and one in and one out for the chain across its boundary.
    for name in ["leaf", "leaf_1"] {
        assert_eq!(ports_of(&w, name), 6, "{name}");
    }
    assert_eq!(ports_of(&w, "mid"), 6);
    assert_eq!(clean(&w).cells_checked, 4);
}

#[test]
fn a_shared_module_blocks_the_insertion() {
    let mut w = World::new();
    w.nets(&["qa", "qb"]);
    let a = leaf(&mut w, "leaf_a");
    instance(&mut w, "ua", a, "clk", "d", "qa");
    instance(&mut w, "ub", a, "clk", "d", "qb");
    let e = run(&mut w, &InsertOpts::default(), 1).unwrap_err();
    assert_eq!(code(&e), "DFT0033");
    assert!(
        e.message.starts_with("the rule check found DB0225: "),
        "{}",
        e.message
    );
}

#[test]
fn insert_is_identical_at_1_and_8_threads() {
    let mut one = hier();
    let mut eight = hier();
    let o = InsertOpts {
        chains: 2,
        ..InsertOpts::default()
    };
    let r1 = run(&mut one, &o, 1).unwrap();
    let r8 = run(&mut eight, &o, 8).unwrap();
    assert_eq!(r1.chains, r8.chains);
    assert_eq!(
        r1.notes
            .iter()
            .map(|n| n.message.clone())
            .collect::<Vec<_>>(),
        r8.notes
            .iter()
            .map(|n| n.message.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(
        one.record().to_bytes().unwrap(),
        eight.record().to_bytes().unwrap()
    );
    assert!(
        one.db
            .snapshot()
            .design
            .content_eq(&eight.db.snapshot().design)
    );
}

#[test]
fn a_default_name_that_the_design_reads_is_not_a_test_port() {
    let mut w = World::new();
    w.nets(&["y"]);
    w.cell("fn", "and2_1", &[("A", "scan_en"), ("B", "d"), ("X", "y")]);
    let d = w.db.snapshot().design;
    assert_eq!(sc_dft::existing_test_port(&d, "scan_en", false), None);
    assert_eq!(
        sc_dft::existing_test_port(&d, "scan_en", true),
        Some(w.port("scan_en"))
    );
    assert_eq!(
        sc_dft::existing_test_port(&d, "test_mode", false),
        Some(w.port("test_mode"))
    );
    assert_eq!(
        sc_dft::existing_test_port(&d, "clk", true),
        Some(w.port("clk"))
    );
    assert_eq!(sc_dft::existing_test_port(&d, "nope", true), None);
}

#[test]
fn a_test_pin_on_logic_is_not_rewired_even_if_it_is_0_in_shift() {
    let mut w = World::new();
    w.nets(&["gclk", "q0", "tp"]);
    w.const0();
    // The test pin is the output of an AND with a constant 0: 0 under every constant, but logic.
    w.cell(
        "tpg",
        "and2_1",
        &[("A", "d"), ("B", "<const0>"), ("X", "tp")],
    );
    let g = w.cell(
        "icg",
        "sdlclkp_1",
        &[
            ("CLK", "clk"),
            ("GATE", "d"),
            ("SCE", "tp"),
            ("GCLK", "gclk"),
        ],
    );
    w.sflop("f0", "sdfxtp_1", "gclk", "d", "Q", "q0");
    let r = run(&mut w, &InsertOpts::default(), 1).unwrap();
    assert_eq!((r.gates_rewired, r.gates_kept), (0, 1));
    assert_eq!(w.net_name(g, "SCE"), "tp");
}

#[test]
fn reset_fix_off_blocks_an_internal_reset() {
    let mut w = World::with(&["clk", "scan_en", "rst_n", "d"]);
    w.nets(&["q0", "rq"]);
    w.cell("rg", "and2_1", &[("A", "rst_n"), ("B", "d"), ("X", "rq")]);
    w.pflop("f0", "dfrtp_1", "d", "q0", &[("RESET_B", "rq")]);
    let o = InsertOpts {
        reset_fix: false,
        ..InsertOpts::default()
    };
    let e = run(&mut w, &o, 1).unwrap_err();
    assert_eq!(code(&e), "DFT0033");
    assert!(
        e.message.starts_with("the rule check found DFT0006: "),
        "{}",
        e.message
    );
}

#[test]
fn a_port_with_two_roles_is_an_error() {
    let mut w = World::new();
    flops(&mut w, 2);
    let o = InsertOpts {
        scan_in: vec!["scan_en".into()],
        scan_enable: Some("scan_en".into()),
        ..InsertOpts::default()
    };
    let e = run(&mut w, &o, 1).unwrap_err();
    assert_eq!(code(&e), "DFT0034");
    assert_eq!(
        e.message,
        "the port `scan_en` is given a second role (scan in); each test port has one role"
    );
    // A clock cannot be a shared scan in.
    let o = InsertOpts {
        shared_scan_in: vec!["clk".into()],
        ..InsertOpts::default()
    };
    let e = run(&mut w, &o, 1).unwrap_err();
    assert_eq!(code(&e), "DFT0034");
    assert!(
        e.message
            .contains("is a clock or holds an asynchronous control"),
        "{}",
        e.message
    );
}

#[test]
fn edges_with_two_chains_record_the_edge_of_each_chain() {
    let mut w = World::new();
    w.nets(&["q0", "q1", "q2", "q3"]);
    w.sflop("a0", "sdfxtp_1", "clk", "d", "Q", "q0");
    w.sflop("a1", "sdfxtp_1", "clk", "d", "Q", "q1");
    w.sflop("b0", "sdfxtn_1", "clk", "d", "Q", "q2");
    w.sflop("b1", "sdfxtn_1", "clk", "d", "Q", "q3");
    let o = InsertOpts {
        mix: Mix::Edges,
        chains: 2,
        ..InsertOpts::default()
    };
    run(&mut w, &o, 1).unwrap();
    let rec = w.record();
    assert_eq!(names(&w, &rec.chains[0]), ["b0", "b1"]);
    assert_eq!(rec.chains[0].domain.edge, Edge::Falling);
    assert_eq!(rec.chains[1].domain.edge, Edge::Rising);
    clean(&w);
}

// ---- a shared scan enable ---------------------------------------------------------------

/// Three scan flops, an input `en_pin` that the functional design may use, a functional output
/// `dout` and the options that share the scan enable, the scan in (`d`) and the scan out
/// (`dout`) of the only chain with those ports, under the test mode port `test_mode`.
pub(crate) fn shared_world() -> (World, InsertOpts, Vec<InstId>) {
    let mut w = World::with(&["clk", "test_mode", "rst_n", "d", "en_pin"]);
    let f = flops(&mut w, 3);
    {
        let mut t = w.db.begin();
        let n = t.add_net(craft_db::ROOT_SCOPE, "dout", w.top).unwrap();
        let p = t.add_port(w.top, "dout", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let _ = t.commit("out");
    }
    w.cell("drv", "buf_1", &[("A", "q2"), ("X", "dout")]);
    let o = InsertOpts {
        test_mode: Some("test_mode".into()),
        shared_scan_enable: Some("en_pin".into()),
        shared_scan_in: vec!["d".into()],
        shared_scan_out: vec!["dout".into()],
        ..InsertOpts::default()
    };
    (w, o, f)
}

fn top_port_names(w: &World) -> Vec<String> {
    let d = w.db.snapshot().design;
    (0..d.ports.len())
        .filter(|&p| d.ports.is_alive(craft_core::id::PortId::new(p)))
        .map(|p| w.db.name(*d.ports.name.get(p)).to_owned())
        .collect()
}

#[test]
fn shared_scan_enable_without_test_mode_is_an_error() {
    let (mut w, mut o, _) = shared_world();
    o.test_mode = None;
    let e = run(&mut w, &o, 1).unwrap_err();
    assert_eq!(code(&e), "DFT0060");
    assert!(
        e.message
            .contains("`shared_scan_enable` is named without `test_mode`"),
        "{}",
        e.message
    );
}

#[test]
fn shared_ports_add_no_top_port() {
    let (mut w, o, f) = shared_world();
    let before = top_port_names(&w);
    let r = run(&mut w, &o, 1).unwrap();
    assert_eq!(top_port_names(&w), before);
    assert_eq!(r.ports_created, Vec::<String>::new());
    let rec = w.record();
    assert!(rec.ports.gated);
    assert_eq!(rec.ports.scan_enable, w.port("en_pin"));
    assert_eq!(rec.ports.test_mode, Some(w.port("test_mode")));
    // The AND of the gate and the multiplexer of the shared scan out; nothing else.
    assert_eq!(rec.inserted.len(), 2);
    // The scan cells and the output multiplexer read the gated enable, not the pin.
    let se = w.net_name(f[0], "SCE");
    assert_ne!(se, "en_pin");
    let ScanEnd::SharedPort { mux: Some(m), .. } = rec.chains[0].scan_out else {
        panic!("not shared with a mux")
    };
    assert_eq!(w.net_name(m, "S"), se);
    let and = rec.inserted.iter().copied().find(|&i| i != m).unwrap();
    assert_eq!(w.net_name(and, "A"), "en_pin");
    assert_eq!(w.net_name(and, "B"), "test_mode");
    assert_eq!(w.net_name(and, "X"), se);
    // The constants of the record: the pin is free in functional mode, 1 in shift, 0 in capture.
    let c = TestConstants::of_record(&rec);
    let (pin, tm) = (w.port("en_pin"), w.port("test_mode"));
    assert_eq!(c.functional, [(tm, false)]);
    assert!(c.shift.contains(&(pin, true)) && c.shift.contains(&(tm, true)));
    assert!(c.capture.contains(&(pin, false)) && c.capture.contains(&(tm, true)));
    clean(&w);
}

#[test]
fn bits_of_vector_ports_can_be_shared() {
    let mut w = World::with(&["clk", "test_mode", "rst_n", "d"]);
    flops(&mut w, 2);
    {
        let mut t = w.db.begin();
        for (name, bit, dir) in [
            ("bus_i", 1, PortDir::Input),
            ("bus_i", 2, PortDir::Input),
            ("bus_o", 3, PortDir::Output),
        ] {
            let n = t.add_net(craft_db::ROOT_SCOPE, name, w.top).unwrap();
            let p = t.add_port(w.top, name, Some(bit), dir).unwrap();
            t.connect_port(p, Some(n)).unwrap();
        }
        let _ = t.commit("bus");
    }
    let o = InsertOpts {
        test_mode: Some("test_mode".into()),
        shared_scan_enable: Some("bus_i[2]".into()),
        shared_scan_in: vec!["bus_i[1]".into()],
        shared_scan_out: vec!["bus_o[3]".into()],
        ..InsertOpts::default()
    };
    let r = run(&mut w, &o, 1).unwrap();
    assert_eq!(r.ports_created, Vec::<String>::new());
    assert_eq!(
        (r.chains[0].scan_in.as_str(), r.chains[0].scan_out.as_str()),
        ("bus_i[1]", "bus_o[3]")
    );
    // A name without a bit does not name a bit of a vector.
    let (mut w2, mut o2, _) = shared_world();
    o2.shared_scan_in = vec!["nothing[1]".into()];
    let e = run(&mut w2, &o2, 1).unwrap_err();
    assert_eq!(code(&e), "DFT0034");
    assert_eq!(
        e.message,
        "the port `nothing[1]` named for the shared scan in is not a port of the top module (a bit of a vector port is `name[bit]`)"
    );
}
