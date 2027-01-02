//! The rule check on hand netlists.

use craft_api::diag::Diagnostic;
use craft_core::id::InstId;
use craft_text::glob::Pattern;
use sc_dft::{
    DomainKey, Edge, GateTally, RuleOpts, RuleReport, TestConstants, UnscannedClass, check,
};

use crate::common::{World, record, set_record};

/// Shift: `scan_en` 1 and `test_mode` 1.
fn shift(w: &World) -> TestConstants {
    TestConstants {
        functional: vec![(w.port("scan_en"), false), (w.port("test_mode"), false)],
        shift: vec![(w.port("scan_en"), true), (w.port("test_mode"), true)],
        capture: vec![(w.port("scan_en"), false), (w.port("test_mode"), true)],
    }
}

fn run(w: &World, c: &TestConstants, o: &RuleOpts, threads: usize) -> RuleReport {
    let snap = w.db.snapshot();
    let d = &snap.design;
    check(d, d.libs.as_deref().unwrap(), c, o, threads).unwrap()
}

fn code(d: &Diagnostic) -> &str {
    d.code().as_str()
}

fn find<'a>(ds: &'a [Diagnostic], c: &str) -> &'a Diagnostic {
    ds.iter()
        .find(|d| code(d) == c)
        .unwrap_or_else(|| panic!("no {c} in {:?}", ds.iter().map(code).collect::<Vec<_>>()))
}

#[test]
fn a_clock_from_a_flop_is_uncontrollable() {
    let mut w = World::new();
    w.nets(&["q0", "q1", "d1"]);
    let f0 = w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q0")]);
    let f1 = w.cell("ff1", "dfxtp_1", &[("CLK", "q0"), ("D", "d"), ("Q", "q1")]);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.scannable, vec![f0]);
    assert_eq!(
        r.classes,
        vec![(UnscannedClass::UncontrollableClock, vec![f1])]
    );
    let n = find(&r.notes, "DFT0012");
    assert_eq!(
        n.message,
        "1 flops have a clock that does not reach a top clock port in test mode: `ff1`; the first, because its clock comes from `ff0/Q`"
    );
    assert_eq!(r.violations.len(), 0);
}

#[test]
fn a_clock_through_a_gate_open_in_shift_is_controllable() {
    let mut w = World::new();
    w.nets(&["gclk", "q"]);
    w.cell(
        "icg",
        "sdlclkp_1",
        &[
            ("CLK", "clk"),
            ("GATE", "d"),
            ("SCE", "scan_en"),
            ("GCLK", "gclk"),
        ],
    );
    let f = w.cell("ff", "dfxtp_1", &[("CLK", "gclk"), ("D", "d"), ("Q", "q")]);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.scannable, vec![f]);
    assert_eq!(
        r.domains,
        vec![DomainKey {
            clock: w.port("clk"),
            edge: Edge::Rising
        }]
    );
    assert_eq!(
        r.gates,
        GateTally {
            gates: 1,
            open: 1,
            tied_off: 0,
            logic: 0,
            no_test_pin: 0
        }
    );
    assert_eq!(
        find(&r.notes, "DFT0016").message,
        "1 clock gates: 1 open in shift, 0 with the test pin tied off, 0 with the test pin on logic, 0 without a test pin"
    );
    // Without a value for the scan enable the gate is not provably open.
    let r = run(&w, &TestConstants::default(), &RuleOpts::default(), 1);
    assert_eq!(r.scannable, Vec::<InstId>::new());
    assert_eq!(r.gates.logic, 1);
    assert!(find(&r.notes, "DFT0012").message.contains(
        "a clock gate whose test enable is driven by logic that the test constants do not fix"
    ));
}

#[test]
fn a_gate_without_a_test_pin_blocks_the_clock_and_a_tied_off_test_pin_is_counted() {
    let mut w = World::new();
    w.nets(&["gclk", "q", "gclk2", "q2", "zero"]);
    w.cell(
        "icg",
        "dlclkp_1",
        &[("CLK", "clk"), ("GATE", "d"), ("GCLK", "gclk")],
    );
    w.cell("ff", "dfxtp_1", &[("CLK", "gclk"), ("D", "d"), ("Q", "q")]);
    {
        let zero = w.net("zero");
        let mut t = w.db.begin();
        t.set_net_constant(zero, Some(false)).unwrap();
        let _ = t.commit("zero");
    }
    w.cell(
        "icg2",
        "sdlclkp_1",
        &[
            ("CLK", "clk"),
            ("GATE", "d"),
            ("SCE", "zero"),
            ("GCLK", "gclk2"),
        ],
    );
    let f2 = w.cell(
        "ff2",
        "dfxtp_1",
        &[("CLK", "gclk2"), ("D", "d"), ("Q", "q2")],
    );
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.scannable, vec![f2]);
    assert_eq!(r.gates.no_test_pin, 1);
    assert_eq!(r.gates.tied_off, 1);
    assert!(
        find(&r.notes, "DFT0012")
            .message
            .contains("a clock gate with no test enable that is not open in shift")
    );
}

#[test]
fn an_internal_async_reset_is_a_violation_before_insert() {
    let mut w = World::new();
    w.nets(&["q0", "q1"]);
    w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q0")]);
    w.cell(
        "ff1",
        "dfrtp_1",
        &[("CLK", "clk"), ("D", "d"), ("RESET_B", "q0"), ("Q", "q1")],
    );
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.scannable.len(), 2);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(code(&r.violations[0]), "DFT0006");
    assert_eq!(
        r.violations[0].message,
        "1 asynchronous controls are driven from inside the design and not held: `ff1`: its clear is driven by `ff0/Q`"
    );
}

#[test]
fn a_reset_from_a_port_or_held_by_the_test_mode_is_not_a_violation() {
    let mut w = World::new();
    w.nets(&["q0", "q1", "q2", "rb"]);
    w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q0")]);
    w.cell(
        "ff1",
        "dfrtp_1",
        &[
            ("CLK", "clk"),
            ("D", "d"),
            ("RESET_B", "rst_n"),
            ("Q", "q1"),
        ],
    );
    // The reset fix: the internal reset or the test mode, so the control is 1 (inactive) in test.
    w.cell(
        "fix",
        "or2_1",
        &[("A", "q0"), ("B", "test_mode"), ("X", "rb")],
    );
    w.cell(
        "ff2",
        "dfrtp_1",
        &[("CLK", "clk"), ("D", "d"), ("RESET_B", "rb"), ("Q", "q2")],
    );
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.scannable.len(), 3);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    // Without the test mode value the fix does not hold.
    let mut c = shift(&w);
    c.shift.retain(|e| e.0 != w.port("test_mode"));
    c.capture.clear();
    let r = run(&w, &c, &RuleOpts::default(), 1);
    assert_eq!(code(&r.violations[0]), "DFT0006");
    assert!(
        r.violations[0]
            .message
            .contains("`ff2`: its clear is driven by `fix/X`")
    );
}

#[test]
fn a_reset_that_is_active_under_the_constants_is_a_violation() {
    let mut w = World::new();
    w.nets(&["q1", "inv"]);
    // RESET_B = !test_mode: 0 (active) in shift.
    w.cell("n", "inv_1", &[("A", "test_mode"), ("X", "inv")]);
    w.cell(
        "ff1",
        "dfrtp_1",
        &[("CLK", "clk"), ("D", "d"), ("RESET_B", "inv"), ("Q", "q1")],
    );
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(code(&r.violations[0]), "DFT0007");
    assert_eq!(
        r.violations[0].message,
        "1 asynchronous controls are active under the test constants: `ff1`: the clear is active in shift"
    );
}

#[test]
fn latches_are_counted() {
    let mut w = World::new();
    w.nets(&["q", "ql"]);
    w.cell("ff", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q")]);
    let l = w.cell(
        "lat",
        "dlxtp_1",
        &[("D", "q"), ("GATE", "clk"), ("Q", "ql")],
    );
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.classes, vec![(UnscannedClass::NotAFlop, vec![l])]);
    assert_eq!(
        find(&r.notes, "DFT0015").message,
        "1 latches are not put in a chain: `lat`"
    );
}

#[test]
fn each_class_has_its_own_code_count_and_names() {
    let mut w = World::new();
    w.nets(&["q0", "q1", "q2", "qr", "qs"]);
    let a = w.cell(
        "keep_a",
        "dfxtp_1",
        &[("CLK", "clk"), ("D", "d"), ("Q", "q0")],
    );
    let u = w.cell(
        "skip_b",
        "dfxtp_1",
        &[("CLK", "clk"), ("D", "d"), ("Q", "q1")],
    );
    let s = w.cell(
        "scan_c",
        "sdfxtp_1",
        &[
            ("CLK", "clk"),
            ("D", "d"),
            ("SCD", "d"),
            ("SCE", "scan_en"),
            ("Q", "q2"),
        ],
    );
    let r = w.cell("mem", "ram_1", &[("CLK", "clk"), ("A", "d"), ("Q", "qr")]);
    let opts = RuleOpts {
        exclude: vec![Pattern::parse("skip_*")],
        no_scan_twin_mux: false,
        conflicts: 1000,
    };
    let rep = run(&w, &shift(&w), &opts, 1);
    // Without a mux fallback the plain flop `keep_a` has no scan cell, and `skip_b` is the user's.
    assert_eq!(rep.scannable, vec![s]);
    assert_eq!(
        rep.classes,
        vec![
            (UnscannedClass::ExcludedByUser, vec![u]),
            (UnscannedClass::NoScanTwinExcluded, vec![a]),
            (UnscannedClass::InMacro, vec![r]),
        ]
    );
    assert_eq!(
        find(&rep.notes, "DFT0011").message,
        "1 flops are left out of the chains by `dft.exclude`: `skip_b`"
    );
    assert_eq!(
        find(&rep.notes, "DFT0013").message,
        "1 flops have no scan cell and `dft.no_scan_twin` is `exclude`: `keep_a`"
    );
    assert_eq!(
        find(&rep.notes, "DFT0014").message,
        "1 macros hold state that is not scanned: `mem`"
    );
    assert_eq!(rep.first_names[0], vec!["skip_b".to_owned()]);
    // With the mux fallback both plain flops stay scannable, the user's choice still wins.
    let rep = run(
        &w,
        &shift(&w),
        &RuleOpts {
            exclude: opts.exclude.clone(),
            ..RuleOpts::default()
        },
        1,
    );
    assert_eq!(rep.scannable.len(), 2);
    assert!(rep.scannable.contains(&a) && rep.scannable.contains(&s));
}

/// `x` and `!x` meet again: the enable is 1, which the propagation cannot see.
fn reconvergent(w: &mut World) -> InstId {
    w.nets(&["nx", "en", "gclk", "q"]);
    w.cell("n", "inv_1", &[("A", "d"), ("X", "nx")]);
    w.cell("o", "or2_1", &[("A", "d"), ("B", "nx"), ("X", "en")]);
    w.cell("g", "and2_1", &[("A", "clk"), ("B", "en"), ("X", "gclk")]);
    w.cell("ff", "dfxtp_1", &[("CLK", "gclk"), ("D", "d"), ("Q", "q")])
}

#[test]
fn sat_resolves_a_constant_the_propagation_misses() {
    let mut w = World::new();
    let f = reconvergent(&mut w);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.scannable, vec![f]);
    assert_eq!(r.undecided, 0);
}

#[test]
fn an_undecided_query_is_a_warning_and_a_count() {
    let mut w = World::new();
    let f = reconvergent(&mut w);
    let opts = RuleOpts {
        conflicts: 0,
        ..RuleOpts::default()
    };
    let r = run(&w, &shift(&w), &opts, 1);
    assert_eq!(r.undecided, 1);
    let n = find(&r.notes, "DFT0010");
    assert_eq!(
        n.message,
        "1 nets on clock or control paths are not decided within the budget of `sat.inproc_conflicts`: `en`"
    );
    // The net is read as unknown, so the flop is not scannable.
    assert_eq!(r.scannable, Vec::<InstId>::new());
    assert_eq!(r.classes[0].1, vec![f]);
}

#[test]
fn a_clock_through_logic_that_is_not_constant_is_uncontrollable() {
    let mut w = World::new();
    w.nets(&["g", "q", "q2"]);
    w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q")]);
    w.cell("and", "and2_1", &[("A", "clk"), ("B", "q"), ("X", "g")]);
    let f = w.cell("ff1", "dfxtp_1", &[("CLK", "g"), ("D", "d"), ("Q", "q2")]);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(
        r.classes,
        vec![(UnscannedClass::UncontrollableClock, vec![f])]
    );
    assert!(
        find(&r.notes, "DFT0012")
            .message
            .contains("`and/X`, which the clock does not pass under the test constants")
    );
}

#[test]
fn an_inverted_clock_makes_a_falling_edge_domain() {
    let mut w = World::new();
    w.nets(&["nclk", "q"]);
    w.cell("n", "inv_1", &[("A", "clk"), ("X", "nclk")]);
    let f = w.cell("ff", "dfxtp_1", &[("CLK", "nclk"), ("D", "d"), ("Q", "q")]);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.scannable, vec![f]);
    assert_eq!(
        r.domains[0],
        DomainKey {
            clock: w.port("clk"),
            edge: Edge::Falling
        }
    );
}

#[test]
fn a_loop_and_a_missing_library_are_errors() {
    let mut w = World::new();
    w.nets(&["a", "b"]);
    w.cell("i1", "inv_1", &[("A", "a"), ("X", "b")]);
    w.cell("i2", "inv_1", &[("A", "b"), ("X", "a")]);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(code(&r.violations[0]), "DFT0008");
    assert_eq!(
        r.violations[0].message,
        "module row `(top)` has 2 combinational cells on a loop, the first is `i1`"
    );
}

/// 4 modules below the top, each with flops on two clocks; the order of the report is by
/// domain, path and name.
fn big() -> World {
    let mut w = World::new();
    let mut names: Vec<(String, String)> = Vec::new();
    for i in 0..40 {
        names.push((format!("q{i}"), format!("ff{i:02}")));
    }
    for (q, _) in &names {
        w.nets(&[q.as_str()]);
    }
    for (i, (q, f)) in names.iter().enumerate() {
        let clk = if i % 3 == 0 { "d" } else { "clk" };
        w.cell(f, "dfxtp_1", &[("CLK", clk), ("D", "d"), ("Q", q.as_str())]);
    }
    w
}

#[test]
fn rules_are_identical_at_1_and_8_threads() {
    let w = big();
    let c = shift(&w);
    let o = RuleOpts::default();
    let a = format!("{:?}", run(&w, &c, &o, 1));
    let b = format!("{:?}", run(&w, &c, &o, 8));
    assert_eq!(a, b);
    // The report is not trivial: two domains (a data port used as a clock counts as a port).
    let r = run(&w, &c, &o, 8);
    assert_eq!(r.scannable.len(), 40);
    assert_eq!(
        r.domains
            .iter()
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        2
    );
}

#[test]
fn a_deleted_chain_cell_fails_the_next_check() {
    let mut w = World::new();
    w.nets(&["q0", "q1", "q2"]);
    let f0 = w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q0")]);
    let f1 = w.cell(
        "ff1",
        "dfxtp_1",
        &[("CLK", "clk"), ("D", "q0"), ("Q", "q1")],
    );
    let f2 = w.cell(
        "ff2",
        "dfxtp_1",
        &[("CLK", "clk"), ("D", "q1"), ("Q", "q2")],
    );
    let rec = record(&w, &[f0, f1, f2]);
    set_record(&mut w, rec);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    assert_eq!((r.chains_checked, r.cells_checked), (1, 3));
    {
        let mut t = w.db.begin();
        t.delete_inst(f1).unwrap();
        let _ = t.commit("delete");
    }
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(code(&r.violations[0]), "DFT0001");
    assert_eq!(
        r.violations[0].message,
        "chain `chain0`: the cell was deleted at 1 position (counted from 0): 1 (`ff1`)"
    );
}

#[test]
fn a_wrong_clock_domain_is_an_error() {
    let mut w = World::new();
    w.nets(&["q0", "q1"]);
    let f0 = w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q0")]);
    // The second cell is clocked by a port that is not the chain's.
    let f1 = w.cell(
        "ff1",
        "dfxtp_1",
        &[("CLK", "rst_n"), ("D", "q0"), ("Q", "q1")],
    );
    let rec = record(&w, &[f0, f1]);
    set_record(&mut w, rec);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.violations.len(), 1);
    assert_eq!(code(&r.violations[0]), "DFT0004");
    assert_eq!(
        r.violations[0].message,
        "chain `chain0`: the clock of the cell does not reach the domain of the chain at 1 position (counted from 0): 1 (`ff1`)"
    );
}

#[test]
fn a_deleted_scan_multiplexer_cuts_the_link() {
    let mut w = World::new();
    w.nets(&["q0", "m"]);
    let mux = w.cell("mux", "and2_1", &[("A", "d"), ("B", "scan_en"), ("X", "m")]);
    let f0 = w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "m"), ("Q", "q0")]);
    let mut rec = record(&w, &[f0]);
    // The scan data goes in at the multiplexer in front of the flop.
    rec.chains[0].cells[0].si = w.pin(mux, "A");
    rec.inserted = vec![mux];
    set_record(&mut w, rec);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    {
        let mut t = w.db.begin();
        t.delete_inst(mux).unwrap();
        let _ = t.commit("delete");
    }
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(code(&r.violations[0]), "DFT0002");
    assert_eq!(
        r.violations[0].message,
        "chain `chain0`: a scan in or scan out pin of the cell is gone at 1 position (counted from 0): 0 (`ff0`)"
    );
}

#[test]
fn a_deleted_port_of_the_record_is_an_error() {
    let mut w = World::new();
    w.nets(&["q0"]);
    let f0 = w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q0")]);
    let mut rec = record(&w, &[f0]);
    rec.ports.held.clear();
    set_record(&mut w, rec);
    {
        let p = w.port("test_mode");
        let mut t = w.db.begin();
        t.delete_port(p).unwrap();
        let _ = t.commit("delete port");
    }
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(code(&r.violations[0]), "DFT0003");
    assert!(
        r.violations[0]
            .message
            .starts_with("the test mode port of the scan record (row ")
    );
}

#[test]
fn hierarchy_is_followed_and_a_shared_module_is_an_error() {
    use craft_core::id::ModuleId;
    use craft_db::{MasterRef, PortDir};
    let mut w = World::new();
    let sub: ModuleId;
    {
        let mut t = w.db.begin();
        sub = t.add_module("sub");
        let c = t.add_net(craft_db::ROOT_SCOPE, "c", sub).unwrap();
        let dd = t.add_net(craft_db::ROOT_SCOPE, "dd", sub).unwrap();
        let q = t.add_net(craft_db::ROOT_SCOPE, "q", sub).unwrap();
        for (n, net, dir) in [
            ("c", c, PortDir::Input),
            ("dd", dd, PortDir::Input),
            ("q", q, PortDir::Output),
        ] {
            let p = t.add_port(sub, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        crate::common::add_cell(
            &mut t,
            sub,
            "r",
            "dfxtp_1",
            &[("CLK", c), ("D", dd), ("Q", q)],
        );
        let _ = t.commit("sub");
    }
    w.nets(&["x", "y"]);
    let inst = |name: &str, q: &str, w: &mut World| {
        let (clk, d, qn) = (w.net("clk"), w.net("d"), w.net(q));
        let mut t = w.db.begin();
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, name, w.top, MasterRef::Module(sub))
            .unwrap();
        for (p, n) in [("c", clk), ("dd", d), ("q", qn)] {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        let _ = t.commit("inst");
    };
    inst("u0", "x", &mut w);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert!(r.violations.is_empty(), "{:?}", r.violations);
    assert_eq!(r.scannable.len(), 1);
    assert_eq!(r.domains[0].clock, w.port("clk"));
    inst("u1", "y", &mut w);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(code(&r.violations[0]), "DB0225");
    assert_eq!(
        r.violations[0].message,
        "module `sub` is instantiated more than once (1 more, such as `u1`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
    );
    assert_eq!(r.scannable.len(), 1);
}

#[test]
fn a_disconnected_scan_pin_cuts_the_link() {
    let mut w = World::new();
    let cells = crate::common::three(&mut w);
    let so = ScanRecordPins::so(&w, cells[1]);
    {
        let mut t = w.db.begin();
        t.connect(so, None).unwrap();
        let _ = t.commit("cut");
    }
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.violations.len(), 1, "{:?}", r.violations);
    assert_eq!(code(&r.violations[0]), "DFT0020");
    assert_eq!(
        r.violations[0].message,
        "chain `chain0`: a scan in or scan out pin of the cell is not connected at 1 position (counted from 0): 1 (`ff1`)"
    );
}

struct ScanRecordPins;
impl ScanRecordPins {
    fn so(w: &World, c: InstId) -> craft_core::id::PinId {
        w.pin(c, "Q")
    }
}

#[test]
fn a_deleted_inserted_cell_a_loose_flop_and_a_repeated_cell_are_errors() {
    let mut w = World::new();
    w.nets(&["m", "q9"]);
    let cells = crate::common::three(&mut w);
    let mux = w.cell("mux", "and2_1", &[("A", "d"), ("B", "scan_en"), ("X", "m")]);
    let loose = w.cell(
        "loose",
        "dfxtp_1",
        &[("CLK", "clk"), ("D", "d"), ("Q", "q9")],
    );
    let _ = loose;
    let mut rec = record(&w, &[cells[0], cells[1], cells[2], cells[2]]);
    rec.inserted = vec![mux];
    set_record(&mut w, rec);
    {
        let mut t = w.db.begin();
        t.delete_inst(mux).unwrap();
        let _ = t.commit("delete");
    }
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    let got: Vec<(&str, &str)> = r
        .violations
        .iter()
        .map(|d| (code(d), d.message.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            (
                "DFT0021",
                "1 cells that the insertion added were deleted, rows `3`"
            ),
            ("DFT0023", "1 cells are in the chains more than once: `ff2`"),
            ("DFT0022", "1 scannable flops are in no chain: `loose`"),
        ]
    );
}

/// Three levels: the top holds `mid` once, `mid` holds `leaf` twice. The path of the first
/// instance of the shared module is the path of the occurrence walk of `craft-db`
/// (`u_mid/l0`, the instance order), and the module that is held once gives no diagnostic.
#[test]
fn scope_paths_follow_the_occurrence_walk_on_three_levels() {
    use craft_core::id::ModuleId;
    use craft_db::{MasterRef, PortDir};
    let mut w = World::new();
    let leaf: ModuleId;
    let mid: ModuleId;
    {
        let mut t = w.db.begin();
        leaf = t.add_module("leaf");
        let c = t.add_net(craft_db::ROOT_SCOPE, "c", leaf).unwrap();
        let dd = t.add_net(craft_db::ROOT_SCOPE, "dd", leaf).unwrap();
        let q = t.add_net(craft_db::ROOT_SCOPE, "q", leaf).unwrap();
        for (n, net, dir) in [
            ("c", c, PortDir::Input),
            ("dd", dd, PortDir::Input),
            ("q", q, PortDir::Output),
        ] {
            let p = t.add_port(leaf, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        crate::common::add_cell(
            &mut t,
            leaf,
            "r",
            "dfxtp_1",
            &[("CLK", c), ("D", dd), ("Q", q)],
        );
        mid = t.add_module("mid");
        let mut nets = Vec::new();
        for (n, dir) in [
            ("c", PortDir::Input),
            ("dd", PortDir::Input),
            ("q0", PortDir::Output),
            ("q1", PortDir::Output),
        ] {
            let net = t.add_net(craft_db::ROOT_SCOPE, n, mid).unwrap();
            let p = t.add_port(mid, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
            nets.push(net);
        }
        for (name, q) in [("l0", nets[2]), ("l1", nets[3])] {
            let i = t
                .add_inst(craft_db::ROOT_SCOPE, name, mid, MasterRef::Module(leaf))
                .unwrap();
            for (p, n) in [("c", nets[0]), ("dd", nets[1]), ("q", q)] {
                let pin = t.add_pin(i, p).unwrap();
                t.connect(pin, Some(n)).unwrap();
            }
        }
        let _ = t.commit("modules");
    }
    w.nets(&["x", "y"]);
    {
        let (clk, d, x, y) = (w.net("clk"), w.net("d"), w.net("x"), w.net("y"));
        let mut t = w.db.begin();
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, "u_mid", w.top, MasterRef::Module(mid))
            .unwrap();
        for (p, n) in [("c", clk), ("dd", d), ("q0", x), ("q1", y)] {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        let _ = t.commit("top");
    }
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.violations.len(), 1, "{:?}", r.violations);
    assert_eq!(code(&r.violations[0]), "DB0225");
    assert_eq!(
        r.violations[0].message,
        "module `leaf` is instantiated more than once (1 more, such as `u_mid/l1`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
    );
}

/// A module held by the top and by a child of the top (top holds `x` then `y`, and `x` holds
/// `y`). The walk meets `y` first inside `x`, so its path is `x/uy` and its parent is `x`: the
/// clock of its flop reaches the top port through `x`. The instance of `y` in the top has an
/// undriven clock net, so a parent that is the top instead of `x` leaves the flop without a
/// clock.
#[test]
fn a_module_held_twice_sits_where_the_walk_meets_it_first() {
    use craft_core::id::NetId;
    use craft_db::{MasterRef, PortDir, Txn};
    let mut w = World::new();
    w.nets(&["x", "y", "nc"]);
    let (clk, d, nx, ny, nc) = (
        w.net("clk"),
        w.net("d"),
        w.net("x"),
        w.net("y"),
        w.net("nc"),
    );
    let mut t = w.db.begin();
    let sub = t.add_module("sub");
    let ports = |t: &mut Txn<'_>, m, names: [(&str, PortDir); 3]| {
        let mut nets = Vec::new();
        for (n, dir) in names {
            let net = t.add_net(craft_db::ROOT_SCOPE, n, m).unwrap();
            let p = t.add_port(m, n, None, dir).unwrap();
            t.connect_port(p, Some(net)).unwrap();
            nets.push(net);
        }
        nets
    };
    let n = ports(
        &mut t,
        sub,
        [
            ("c", PortDir::Input),
            ("dd", PortDir::Input),
            ("q", PortDir::Output),
        ],
    );
    crate::common::add_cell(
        &mut t,
        sub,
        "r",
        "dfxtp_1",
        &[("CLK", n[0]), ("D", n[1]), ("Q", n[2])],
    );
    let xm = t.add_module("xm");
    let xn = ports(
        &mut t,
        xm,
        [
            ("ck", PortDir::Input),
            ("dd", PortDir::Input),
            ("q", PortDir::Output),
        ],
    );
    let hold = |t: &mut Txn<'_>, name: &str, parent, master, pins: [(&str, NetId); 3]| {
        let i = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                name,
                parent,
                MasterRef::Module(master),
            )
            .unwrap();
        for (p, net) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
    };
    hold(
        &mut t,
        "uy",
        xm,
        sub,
        [("c", xn[0]), ("dd", xn[1]), ("q", xn[2])],
    );
    let top = w.top;
    let xi = t
        .add_inst(craft_db::ROOT_SCOPE, "x", top, MasterRef::Module(xm))
        .unwrap();
    for (p, net) in [("ck", clk), ("dd", d), ("q", nx)] {
        let pin = t.add_pin(xi, p).unwrap();
        t.connect(pin, Some(net)).unwrap();
    }
    hold(&mut t, "y", top, sub, [("c", nc), ("dd", d), ("q", ny)]);
    let _ = t.commit("diamond");
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.violations.len(), 1, "{:?}", r.violations);
    assert_eq!(code(&r.violations[0]), "DB0225");
    assert_eq!(
        r.violations[0].message,
        "module `sub` is instantiated more than once (1 more, such as `y`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
    );
    assert_eq!(r.scannable.len(), 1);
    assert_eq!(r.domains[0].clock, w.port("clk"));
}

#[test]
fn a_bidirectional_pin_beside_an_output_is_no_second_driver() {
    let mut w = World::new();
    w.nets(&["g", "q"]);
    w.cell("b0", "buf_1", &[("A", "clk"), ("X", "g")]);
    w.cell("pad", "pad_1", &[("IO", "g")]);
    let f = w.cell("ff0", "dfxtp_1", &[("CLK", "g"), ("D", "d"), ("Q", "q")]);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(r.scannable, vec![f], "the clock comes from the buffer");
    assert!(r.classes.is_empty(), "{:?}", r.classes);
}

#[test]
fn a_bidirectional_pin_alone_drives_the_net() {
    let mut w = World::new();
    w.nets(&["g", "q"]);
    w.cell("pad", "pad_1", &[("IO", "g")]);
    let f = w.cell("ff0", "dfxtp_1", &[("CLK", "g"), ("D", "d"), ("Q", "q")]);
    let r = run(&w, &shift(&w), &RuleOpts::default(), 1);
    assert_eq!(
        r.classes,
        vec![(UnscannedClass::UncontrollableClock, vec![f])]
    );
    let n = find(&r.notes, "DFT0012");
    assert!(
        n.message.contains("its clock comes from `pad/IO`"),
        "{}",
        n.message
    );
}
