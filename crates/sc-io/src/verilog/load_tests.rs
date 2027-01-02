use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{FootprintId, LibCellId, ModuleId, NetId, PortId, SiteId};
use craft_core::names::NameLookup;
use craft_db::library::{
    DelayKind, Footprint, Library, Master, MasterClass, MasterPin, PinDirection, PinUse, Site,
    SiteClass, Symmetry,
};
use craft_db::{BusKind, Db, Design, LibSet, LoadedLib, MasterRef, PortDir};
use hashbrown::HashMap;

use super::{
    Body, Ctx, Head, LoadSummary, MAX_NET_BITS, Text, TextModules, load, load_from, load_texts,
    load_with, row_bound, text_bytes,
};
use crate::verilog::Netlist;
use crate::verilog::read;

type Loaded = Result<(LoadSummary, Vec<Diagnostic>), Vec<Diagnostic>>;

fn pin(name: &str, dir: PinDirection) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.to_owned(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: None,
        three_state: None,
        thresholds: craft_db::library::PinThresholds::default(),
        shapes: vec![],
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

fn masters_of(cells: &[(&str, &[&str])]) -> Vec<Master> {
    cells
        .iter()
        .map(|(n, pins)| Master {
            fixed_mask: false,
            mask_shift: Vec::new(),
            name: (*n).to_owned(),
            class: MasterClass::Core,
            size: Point { x: 460, y: 2720 },
            site: Some(SiteId::new(0)),
            symmetry: Symmetry::default(),
            area_um2: None,
            dont_use: false,
            special: Vec::new(),
            has_liberty: *n == "LIBBIT",
            liberty_footprint: None,
            vt_class: None,
            estimated: false,
            buses: if *n == "XBUS" {
                vec![craft_db::library::MasterBus {
                    name: "D".to_owned(),
                    pins: vec![0, 1],
                }]
            } else {
                Vec::new()
            },
            pins: pins
                .iter()
                .map(|p| {
                    pin(
                        p,
                        if *p == "Y" || p.starts_with('Q') {
                            PinDirection::Output
                        } else {
                            PinDirection::Input
                        },
                    )
                })
                .collect(),
            obstructions: vec![],
            seq: None,
            arcs: vec![],
            family: None,
            footprint: FootprintId::new(0),
            io: None,
            frame: craft_db::library::MasterFrame::default(),
            leakage_nw: None,
            leakage_states: Vec::new(),
            low_power: craft_db::library::MasterLowPower::default(),
        })
        .collect()
}

fn library(masters: Vec<Master>) -> Library {
    Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "t".to_owned(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Unit { delay_ps: 1.0 },
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: vec![],
        layers: vec![],
        sites: vec![Site {
            name: "unit".to_owned(),
            class: SiteClass::Core,
            size: Point { x: 460, y: 2720 },
            symmetry: Symmetry::default(),
        }],
        masters,
        families: vec![],
        footprints: vec![Footprint {
            members: (0..8).map(LibCellId::new).collect(),
        }],
    }
}

/// A library with `BUS2(D[0], D[1], Q)`, `INV(A, Y)`, `NAND2(A, B, Y)`, `TIEH(Y)` and
/// `XBUS(D[0], D[1], Q)`, whose bus `D` has an ascending Liberty type: `D[0]` is the most
/// significant bit. `OBUS(A, Q[0], Q[1])` and `SPARSE(D[0], D[2], Q)` have no Liberty and
/// `LIBBIT(A[0], A[1], Y)` has Liberty and no bus group.
pub(crate) fn libset() -> LibSet {
    let cells: [(&str, &[&str]); 8] = [
        ("BUS2", &["D[0]", "D[1]", "Q"]),
        ("INV", &["A", "Y"]),
        ("LIBBIT", &["A[0]", "A[1]", "Y"]),
        ("NAND2", &["A", "B", "Y"]),
        ("OBUS", &["A", "Q[0]", "Q[1]"]),
        ("SPARSE", &["D[0]", "D[2]", "Q"]),
        ("TIEH", &["Y"]),
        ("XBUS", &["D[0]", "D[1]", "Q"]),
    ];
    let lib = library(masters_of(&cells));
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "t.sclib".to_owned(),
            digest: [0; 32],
            library: Arc::new(lib),
        }],
    )
    .unwrap()
}

pub(crate) fn db_with_libs() -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let _ = t.commit("libs");
    db
}

pub(crate) fn netlists<'a>(files: &[&'a str]) -> Vec<crate::verilog::Netlist<'a>> {
    files
        .iter()
        .enumerate()
        .map(|(i, s)| read(s.as_bytes(), &format!("f{i}.v")).unwrap().0)
        .collect()
}

/// The load of the parse models of `files`, checked to be what [`load_texts`] gives.
fn run(files: &[&str], top: Option<&str>) -> (Db, Loaded) {
    let _ = from_text(files, top);
    run_models(files, top)
}

fn run_models(files: &[&str], top: Option<&str>) -> (Db, Loaded) {
    let mut db = db_with_libs();
    let nl = netlists(files);
    let mut t = db.begin();
    let res = load(&nl, top, &mut t);
    let _ = t.commit("load");
    (db, res)
}

fn ok(files: &[&str]) -> (Design, LoadSummary, Vec<Diagnostic>) {
    let (db, res) = run(files, None);
    let (s, d) = res.unwrap_or_else(|e| panic!("{e:#?}"));
    (db.snapshot().design, s, d)
}

fn fail(files: &[&str], top: Option<&str>) -> Vec<Diagnostic> {
    let (db, res) = run(files, top);
    let d = res.unwrap_err();
    let design = db.snapshot().design;
    assert_eq!(design.modules.len(), 0, "the design must stay empty");
    assert_eq!(design.nets.len(), 0);
    d
}

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

fn count(d: &[Diagnostic], code: &str) -> usize {
    d.iter().filter(|d| d.code().as_str() == code).count()
}

fn module_names(d: &Design) -> Vec<String> {
    (0..d.modules.len())
        .map(|i| d.name(*d.modules.name.get(i)).to_owned())
        .collect()
}

fn net_names(d: &Design) -> Vec<(String, Option<i32>)> {
    (0..d.nets.len())
        .map(|i| (d.net_name(i).into_owned(), d.nets.bit_of(NetId::new(i))))
        .collect()
}

fn net(d: &Design, name: &str) -> NetId {
    let hits: Vec<u32> = (0..d.nets.len())
        .filter(|&i| d.net_name(i) == name)
        .collect();
    assert_eq!(hits.len(), 1, "net {name}");
    NetId::new(hits[0])
}

fn port_net(d: &Design, p: u32) -> Option<NetId> {
    d.ports.net_of(PortId::new(p))
}

fn inst_pins(d: &Design, inst: &str) -> Vec<(String, Option<i32>, Option<NetId>)> {
    let i = (0..d.insts.len())
        .find(|&i| d.inst_name(i) == inst)
        .unwrap();
    let mut pins = d.pins_of(craft_core::id::InstId::new(i));
    pins.sort_by_key(|p| p.raw());
    pins.iter()
        .map(|p| {
            (
                d.name(*d.pins.port.get(p.raw())).to_owned(),
                d.pins.bit_of(*p),
                *d.pins.net.get(p.raw()),
            )
        })
        .collect()
}

const HIER: &str = "
module sub (input a, output y); INV u (.A(a), .Y(y)); endmodule
module top (input i, output o);
  wire m;
  sub s0 (.a(i), .y(m));
  sub s1 (.a(m), .y(o));
endmodule
";

#[test]
fn loads_hierarchy_in_canonical_order() {
    let (d, s, notes) = ok(&[HIER]);
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(module_names(&d), ["sub", "top"]);
    assert_eq!(s.top, ModuleId::new(1));
    assert_eq!(d.top, Some(ModuleId::new(1)));
    assert_eq!((s.modules, s.insts, s.nets), (2, 3, 5));
    let nets: Vec<String> = net_names(&d).into_iter().map(|n| n.0).collect();
    assert_eq!(nets, ["a", "y", "i", "o", "m"]);
    assert_eq!(d.ports.len(), 4);
    assert_eq!(port_net(&d, 0), Some(NetId::new(0)));
    assert_eq!(port_net(&d, 3), Some(NetId::new(3)));
    assert_eq!(
        inst_pins(&d, "u"),
        [
            ("A".to_owned(), None, Some(NetId::new(0))),
            ("Y".to_owned(), None, Some(NetId::new(1))),
        ]
    );
    assert_eq!(
        inst_pins(&d, "s0"),
        [
            ("a".to_owned(), None, Some(NetId::new(2))),
            ("y".to_owned(), None, Some(NetId::new(4))),
        ]
    );
    assert_eq!(
        inst_pins(&d, "s1"),
        [
            ("a".to_owned(), None, Some(NetId::new(4))),
            ("y".to_owned(), None, Some(NetId::new(3))),
        ]
    );
    assert!(matches!(d.insts.master.get(0), MasterRef::LibCell(_)));
    assert_eq!(*d.insts.master.get(1), MasterRef::Module(ModuleId::new(0)));
}

#[test]
fn modules_after_the_top_subtree_follow_file_order() {
    let src =
        "module z; endmodule module a; endmodule module top; z u (); endmodule module b; endmodule";
    let (db, res) = run(&[src], Some("top"));
    res.unwrap();
    assert_eq!(module_names(&db.snapshot().design), ["z", "top", "a", "b"]);
}

#[test]
fn vectors_use_bit_rows() {
    let src = "
module sub (input [1:0] a, output y); NAND2 u (.A(a[1]), .B(a[0]), .Y(y)); endmodule
module top (input [1:0] i, output o); sub s (.a(i), .y(o)); endmodule";
    let (d, _, notes) = ok(&[src]);
    assert!(notes.is_empty(), "{notes:?}");
    let bits: Vec<Option<i32>> = (0..d.ports.len())
        .map(|i| d.ports.bit_of(PortId::new(i)))
        .collect();
    assert_eq!(bits, [Some(1), Some(0), None, Some(1), Some(0), None]);
    assert_eq!(*d.ports.dir.get(2), PortDir::Output);
    assert_eq!(d.buses.len(), 2);
    assert_eq!(*d.buses.kind.get(0), BusKind::Port);
    assert_eq!((*d.buses.msb.get(0), *d.buses.lsb.get(0)), (1, 0));
    assert_eq!(
        net_names(&d),
        [
            ("a".to_owned(), Some(1)),
            ("a".to_owned(), Some(0)),
            ("y".to_owned(), None),
            ("i".to_owned(), Some(1)),
            ("i".to_owned(), Some(0)),
            ("o".to_owned(), None),
        ]
    );
    let pins = inst_pins(&d, "s");
    assert_eq!(pins[0].1, Some(1));
    assert_eq!(pins[1].1, Some(0));
    assert_eq!(pins[0].2, Some(NetId::new(3)));
    assert_eq!(pins[1].2, Some(NetId::new(4)));
    assert_eq!(pins[2], ("y".to_owned(), None, Some(NetId::new(5))));
}

#[test]
fn wire_buses_part_selects_and_concats() {
    let src = "
module m (input [3:0] a, output [1:0] y);
  wire [1:0] w;
  wire [0:1] r;
  assign w = a[3:2];
  NAND2 u0 (.A(w[1]), .B(w[0]), .Y(y[1]));
  INV u1 (.A(a[0]), .Y(y[0]));
  sub2 s (.p({a[1], a[0]}), .q(r));
endmodule
module sub2 (input [1:0] p, output [0:1] q); endmodule";
    let (d, _, notes) = ok(&[src]);
    assert_eq!(count(&notes, "VLG0113"), 1);
    // sub2 first (p, q), then m: a, y, then r; w folds into a.
    let want: Vec<(String, Option<i32>)> = [
        ("p", Some(1)),
        ("p", Some(0)),
        ("q", Some(0)),
        ("q", Some(1)),
        ("a", Some(3)),
        ("a", Some(2)),
        ("a", Some(1)),
        ("a", Some(0)),
        ("y", Some(1)),
        ("y", Some(0)),
        ("r", Some(0)),
        ("r", Some(1)),
    ]
    .iter()
    .map(|(n, b)| ((*n).to_owned(), *b))
    .collect();
    assert_eq!(net_names(&d), want);
    // `w` folds into `a`, so only `r` keeps a net bus row.
    assert_eq!(d.buses.len(), 5);
    assert_eq!(*d.buses.kind.get(3), BusKind::Port);
    assert_eq!(*d.buses.kind.get(4), BusKind::Net);
    assert_eq!(d.name(*d.buses.name.get(4)), "r");
}

#[test]
fn a_wire_bus_is_kept_only_when_every_bit_is_a_net() {
    let (d, _, _) = ok(&["module m; wire x; wire [1:0] w; assign x = w[0]; endmodule"]);
    assert_eq!(
        net_names(&d),
        [("x".to_owned(), None), ("w".to_owned(), Some(1))]
    );
    assert_eq!(d.buses.len(), 0);
}

#[test]
fn feedthrough_ports_share_a_net() {
    let src = "module m (o1, o2); output o1, o2; wire n; assign o1 = o2; assign o2 = n; endmodule";
    let (d, s, notes) = ok(&[src]);
    assert_eq!(s.nets, 1);
    assert_eq!(net_names(&d), [("o1".to_owned(), None)]);
    assert_eq!(port_net(&d, 0), port_net(&d, 1));
    assert_eq!(port_net(&d, 0), Some(NetId::new(0)));
    assert_eq!(count(&notes, "VLG0113"), 1);
    assert!(notes[0].message.contains('2'), "{}", notes[0].message);
}

#[test]
fn assign_joins_by_union_and_keeps_the_left_name() {
    let src = "module m (input a); wire x, y; assign x = y; INV u (.A(a), .Y(y)); endmodule";
    let (d, _, _) = ok(&[src]);
    assert_eq!(
        net_names(&d),
        [("a".to_owned(), None), ("x".to_owned(), None)]
    );
    assert_eq!(inst_pins(&d, "u")[1].2, Some(NetId::new(1)));
}

#[test]
fn a_port_name_beats_the_left_side() {
    let src = "module m (input a); wire x; assign x = a; endmodule";
    let (d, s, _) = ok(&[src]);
    assert_eq!(s.nets, 1);
    assert_eq!(net_names(&d), [("a".to_owned(), None)]);
}

#[test]
fn net_declaration_assignment_is_an_assign() {
    let src = "module m (input a, output y); wire w = a; INV u (.A(w), .Y(y)); endmodule";
    let (d, _, notes) = ok(&[src]);
    assert_eq!(net_names(&d).len(), 2);
    assert_eq!(count(&notes, "VLG0113"), 1);
    assert_eq!(inst_pins(&d, "u")[0].2, Some(NetId::new(0)));
}

#[test]
fn supply_nets_are_constant() {
    let (d, _, _) = ok(&["module m; supply0 gnd; supply1 vdd; wire w; endmodule"]);
    let g = net(&d, "gnd");
    let v = net(&d, "vdd");
    assert_eq!(d.nets.constant_of(g), Some(false));
    assert_eq!(d.nets.constant_of(v), Some(true));
    assert_eq!(d.nets.constant_of(net(&d, "w")), None);
}

#[test]
fn constants_use_const_nets() {
    let src = "
module m (output z, input a);
  assign z = 1'b0;
  NAND2 u (.A(1'b0), .B(1'bx), .Y(z));
  NAND2 v (.A(1'b0), .B(a), .Y());
  NAND2 w (.A(1'b1), .B(a), .Y());
endmodule";
    let (d, s, notes) = ok(&[src]);
    let z = net(&d, "z");
    assert_eq!(d.nets.constant_of(z), Some(false));
    let c0 = net(&d, "<const0>");
    let c1 = net(&d, "<const1>");
    assert_eq!(d.nets.constant_of(c0), Some(false));
    assert_eq!(d.nets.constant_of(c1), Some(true));
    assert_eq!(s.nets, 4);
    let u = inst_pins(&d, "u");
    assert_eq!(u[0].2, Some(c0));
    assert_eq!(u[1].2, None);
    assert_eq!(u[2].2, Some(z));
    assert_eq!(inst_pins(&d, "v")[0].2, Some(c0));
    assert_eq!(inst_pins(&d, "w")[0].2, Some(c1));
    assert_eq!(count(&notes, "VLG0114"), 1);
}

#[test]
fn x_in_an_assign_is_a_note() {
    let (d, _, notes) = ok(&["module m (output [1:0] z); assign z = 2'bx1; endmodule"]);
    assert_eq!(count(&notes, "VLG0114"), 1);
    assert_eq!(d.nets.constant_of(NetId::new(0)), None);
    assert_eq!(d.nets.constant_of(NetId::new(1)), Some(true));
}

#[test]
fn constant_conflicts_and_bad_assign_sides() {
    let d = fail(
        &["module m (output z); assign z = 1'b0; assign z = 1'b1; endmodule"],
        None,
    );
    assert_eq!(codes(&d), ["VLG0119"]);
    let d = fail(&["module m; supply0 g; assign g = 1'b1; endmodule"], None);
    assert_eq!(codes(&d), ["VLG0119"]);
    let d = fail(&["module m; wire a; assign 1'b0 = a; endmodule"], None);
    assert_eq!(codes(&d), ["VLG0110"]);
    let d = fail(&["module m; wire a; assign 1'b0 = 1'b1; endmodule"], None);
    assert_eq!(codes(&d), ["VLG0110"]);
}

#[test]
fn width_mismatch() {
    let d = fail(
        &["module m (input [3:0] a, output y); INV u (.A(a), .Y(y)); endmodule"],
        None,
    );
    assert_eq!(codes(&d), ["VLG0104"]);
    let d = fail(
        &["module m (input a, output y); INV u (.A({1000000{1'b0}}), .Y(y)); endmodule"],
        None,
    );
    assert_eq!(codes(&d), ["VLG0104"]);
    let d = fail(
        &["module m (input [3:0] a, input b); wire [1:0] w; assign w = a; endmodule"],
        None,
    );
    assert_eq!(codes(&d), ["VLG0104"]);
    let src = "module s (input [3:0] p); endmodule module m (input a); s u (.p(1'b0)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0104"]);
}

#[test]
fn implicit_net_note() {
    let src = "module m (input a, output y); INV u (.A(a), .Y(w)); INV v (.A(w), .Y(y)); endmodule";
    let (d, _, notes) = ok(&[src]);
    assert_eq!(
        net_names(&d),
        [
            ("a".to_owned(), None),
            ("y".to_owned(), None),
            ("w".to_owned(), None)
        ]
    );
    assert_eq!(codes(&notes), ["VLG0112"]);
    assert_eq!(inst_pins(&d, "u")[1].2, inst_pins(&d, "v")[0].2);
}

#[test]
fn nettype_none_rejects() {
    let src =
        "`default_nettype none\nmodule m (input a, output y); INV u (.A(a), .Y(w)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0103"]);
    let src = "module m (input a, output y); wire [1:0] v; INV u (.A(v[2]), .Y(y)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0115"]);
    let src = "module m (input a, output y); wire [1:0] v; INV u (.A(v[0:1]), .Y(y)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0115"]);
    let src = "module m (input a, output y); INV u (.A(a[0]), .Y(y)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0115"]);
    let src = "module m (input a, output y); assign y = nope; endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0103"]);
    let src = "module m (a); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0103"]);
}

#[test]
fn stub_module_uses_library_cell() {
    let src = "
module INV (A, Y); input A; output Y; endmodule
module top (input a, output y); INV u (.A(a), .Y(y)); endmodule";
    let (d, s, notes) = ok(&[src]);
    assert_eq!(module_names(&d), ["top"]);
    assert_eq!(s.modules, 1);
    assert_eq!(codes(&notes), ["VLG0116"]);
    assert!(notes[0].message.contains("INV"));
    let inv = d.libs.as_ref().unwrap().cell("INV").unwrap();
    assert_eq!(*d.insts.master.get(0), MasterRef::LibCell(inv));
}

#[test]
fn module_shadows_cell() {
    let src = "module INV (A, Y); input A; output Y; wire w; assign Y = A; endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0117"]);
    let src = "module INV (A, Y); input A; output Y; TIEH t (.Y(Y)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0117"]);
}

#[test]
fn duplicate_names() {
    let d = fail(&["module a; endmodule", "module a; endmodule"], None);
    assert_eq!(codes(&d), ["VLG0107"]);
    let src = "module m (input a, input a); endmodule";
    assert!(codes(&fail(&[src], None)).iter().all(|c| *c == "VLG0107"));
    let src = "module m; wire a; wire a; endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0107"]);
    let src = "module m (input a); wire a; endmodule";
    ok(&[src]);
    let src = "module m (input a); wire [1:0] a; endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0107"]);
    let src = "module m; TIEH t (); TIEH t (); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0107"]);
}

#[test]
fn top_is_ambiguous() {
    let d = fail(&["module a; endmodule module b; endmodule"], None);
    assert_eq!(codes(&d), ["VLG0106"]);
    assert!(
        d[0].message.contains("`a`") && d[0].message.contains("`b`"),
        "{}",
        d[0].message
    );
    let d = fail(&["module a; endmodule"], Some("nope"));
    assert_eq!(codes(&d), ["VLG0106"]);
    let (db, res) = run(&["module a; endmodule module b; endmodule"], Some("b"));
    assert_eq!(res.unwrap().0.top, ModuleId::new(0));
    assert_eq!(db.snapshot().design.top, Some(ModuleId::new(0)));
    assert_eq!(module_names(&db.snapshot().design), ["b", "a"]);
    assert_eq!(codes(&fail(&[""], None)), ["VLG0106"]);
}

#[test]
fn self_instantiation() {
    let d = fail(&["module a; a u (); endmodule"], Some("a"));
    assert_eq!(codes(&d), ["VLG0108"]);
    let d = fail(
        &["module a; b u (); endmodule module b; a v (); endmodule"],
        None,
    );
    assert!(codes(&d).contains(&"VLG0108"), "{d:?}");
}

#[test]
fn unknown_master_and_pin() {
    let d = fail(&["module m; FOO u (); INV v (.Q(w)); endmodule"], None);
    assert_eq!(codes(&d), ["VLG0101", "VLG0102"]);
    let src = "module s (input p); endmodule module m; s u (.q(1'b0)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0102"]);
    let src = "module m (input a); INV u (.A(a), .A(a)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0120"]);
}

#[test]
fn ordered_connections() {
    let d = fail(
        &["module m (input a, output y); INV u (a, y); endmodule"],
        None,
    );
    assert_eq!(codes(&d), ["VLG0105"]);
    let src = "
module s (input p, output q); endmodule
module m (input a, output y); s u (a, y); s v (a, ); endmodule";
    let (d, _, _) = ok(&[src]);
    assert_eq!(inst_pins(&d, "u")[1].2, Some(NetId::new(3)));
    assert_eq!(inst_pins(&d, "v")[1].2, None);
    let src = "module s (input p); endmodule module m (input a); s u (a, a); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0102"]);
}

#[test]
fn second_load_rejected() {
    let mut db = db_with_libs();
    let nl = netlists(&["module a; endmodule"]);
    let mut t = db.begin();
    load(&nl, None, &mut t).unwrap();
    let _ = t.commit("one");
    let mut t = db.begin();
    let e = load(&nl, None, &mut t).unwrap_err();
    let _ = t.commit("two");
    assert_eq!(codes(&e), ["VLG0109"]);
    assert_eq!(db.snapshot().design.modules.len(), 1);
}

#[test]
fn no_library_set() {
    let mut db = Db::new();
    let nl = netlists(&["module a; endmodule"]);
    let mut t = db.begin();
    let e = load(&nl, None, &mut t).unwrap_err();
    assert_eq!(codes(&e), ["VLG0111"]);
}

#[test]
fn net_bit_bound() {
    let mut db = db_with_libs();
    let nl = netlists(&["module m; wire [99:0] a, b; endmodule"]);
    let mut t = db.begin();
    let e = load_with(&nl, None, &mut t, 150).unwrap_err();
    let _ = t.commit("x");
    assert_eq!(codes(&e), ["VLG0006"]);
    assert_eq!(db.snapshot().design.nets.len(), 0);
    let mut t = db.begin();
    load_with(&nl, None, &mut t, 200).unwrap();
}

/// The notes of the reads of `files` and the result of [`load_texts`], with each module read
/// alone (a batch is one module in tests) and the tables spilled every few rows, checked to be
/// what the reads and [`load`] of the parse models give.
fn from_text(files: &[&str], top: Option<&str>) -> (Db, Loaded) {
    let names: Vec<String> = (0..files.len()).map(|i| format!("f{i}.v")).collect();
    let texts: Vec<Text<'_>> = files
        .iter()
        .zip(&names)
        .map(|(s, f)| Text {
            file: f,
            bytes: s.as_bytes(),
            release: None,
        })
        .collect();
    let dir = tempfile::tempdir().unwrap();
    let mut db = db_with_libs();
    let mut t = db.begin();
    let got = load_texts(&texts, top, &mut t, Some(dir.path()));
    let _ = t.commit("load");
    let mut notes: Vec<Diagnostic> = files
        .iter()
        .zip(&names)
        .flat_map(|(s, f)| read(s.as_bytes(), f).unwrap().1)
        .collect();
    let (want_db, want) = run_models(files, top);
    let want = match want {
        Ok((s, d)) => {
            notes.extend(d);
            Ok((s, notes))
        }
        Err(e) => {
            notes.extend(e);
            Err(notes)
        }
    };
    assert_eq!(format!("{got:?}"), format!("{want:?}"));
    let (a, b) = (db.snapshot().design, want_db.snapshot().design);
    assert!(a.content_eq(&b));
    assert_eq!(module_names(&a), module_names(&b));
    assert_eq!(net_names(&a), net_names(&b));
    (db, got)
}

#[test]
fn a_load_of_texts_a_module_at_a_time_is_the_load_of_the_parse_models() {
    from_text(&[HIER], None).1.unwrap();
    let notes = "module leaf (input a, output y); wire [1:0] w; INV u (.A(a), .Y(w[0])); \
                 assign y = w[0]; assign w[1] = 1'bx; endmodule\n\
                 (* keep *) module top (input i, output o); leaf l (.a(i), .y(n)); \
                 INV b (.A(n), .Y(o)); INV z (.A(1'b0), .Y()); endmodule\n\
                 module INV (input A, output Y); endmodule\n";
    from_text(
        &[notes, "module spare (input s); INV q (.A(s)); endmodule"],
        Some("top"),
    )
    .1
    .unwrap();
    let errors = "module a (input x, output x); INV u (.A(x), .Q(x)); endmodule\n\
                  module b (input p); NOPE n (.A(p)); a i (.z(p)); wire [1:0] q = 3'b0; endmodule\n\
                  module c (input [3:0] w); INV u (.A(w), .Y()); INV u (.A(w[0])); endmodule\n\
                  module a; endmodule\nmodule INV (input A, output Y); BUF b (); endmodule\n";
    assert!(from_text(&[errors], None).1.unwrap_err().len() >= 6);
    let cycle = "module p; q u (); endmodule\nmodule q; p v (); endmodule\n";
    assert_eq!(
        codes(&from_text(&[cycle], None).1.unwrap_err()),
        ["VLG0108"]
    );
    from_text(&[HIER], Some("nope")).1.unwrap_err();
}

#[test]
fn a_load_of_texts_past_the_budget_stops_where_one_module_after_another_stops() {
    let src = "module a (input x, output y); wire [9:0] w; INV u (.A(x), .Q(y)); endmodule\n\
               module b (input [9:0] p); a i (.x(p[0])); wire [99:0] big; endmodule\n";
    let texts = [Text {
        file: "f0.v",
        bytes: src.as_bytes(),
        release: None,
    }];
    let nl = netlists(&[src]);
    for max in [10, 30, 40, 200] {
        let libs = libset();
        let (text, _, heads) = TextModules::new(&texts, &libs, max).unwrap();
        let mut db = db_with_libs();
        let mut t = db.begin();
        let got = load_from(&text, Some(heads), None, &mut t, max, None);
        let mut db = db_with_libs();
        let mut t = db.begin();
        let want = load_with(&nl, None, &mut t, max);
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "{max}");
    }
}

#[test]
fn the_check_of_one_module_stops_at_the_first_net_past_the_bound() {
    let nl = netlists(&["module m; wire [99:0] a, b, c, d, e, f; endmodule"]);
    let rows = AtomicU64::new(0);
    let head = Head::of(&nl[0].modules[0], &libset(), (&rows, 150));
    // `a` fits, `b` does not, and the nets after it are not looked at.
    assert_eq!(rows.load(Ordering::Relaxed), 200);
    assert!(head.declared.unwrap().0.is_none());
}

#[test]
fn modules_checked_at_a_time_share_the_bound() {
    let src = (0..20)
        .map(|i| format!("module m{i}; wire [99:0] a; endmodule\n"))
        .collect::<Vec<_>>()
        .concat();
    let texts = [Text {
        file: "f0.v",
        bytes: src.as_bytes(),
        release: None,
    }];
    let libs = libset();
    for (max, fit) in [(250, 2), (1_000, 10), (2_000, 20)] {
        let (_, _, heads) = TextModules::new(&texts, &libs, max).unwrap();
        let made = heads
            .iter()
            .filter(|h| h.declared.as_ref().unwrap().0.is_some())
            .count();
        assert_eq!(made, fit, "{max}");
    }
}

#[test]
fn a_second_module_of_a_name_takes_no_rows_from_the_first() {
    // The second `m` is past the bound alone and is the heavier text, so it is checked first.
    let nets = |n: usize| {
        (0..n)
            .map(|i| format!("b{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let light = "module m (input a); wire [99:0] w; endmodule\n";
    let heavy = format!("module m (input a); wire [99:0] {}; endmodule\n", nets(40));
    // Two copies of which each fits and both together do not.
    let half = format!("module m (input a); wire [99:0] {}; endmodule\n", nets(6));
    for src in [format!("{light}{heavy}"), format!("{half}{half}")] {
        let texts = [Text {
            file: "f0.v",
            bytes: src.as_bytes(),
            release: None,
        }];
        let (text, _, heads) = TextModules::new(&texts, &libset(), 1_000).unwrap();
        let mut db = db_with_libs();
        let mut t = db.begin();
        let got = load_from(&text, Some(heads), None, &mut t, 1_000, None);
        assert_eq!(codes(&got.unwrap_err()), ["VLG0107"]);
    }
    // The kept module alone is past the bound: its error stays.
    let src = format!("{heavy}{light}");
    let e = load_with(&netlists(&[&src]), None, &mut db_with_libs().begin(), 1_000).unwrap_err();
    assert_eq!(codes(&e), ["VLG0107", "VLG0006"]);
}

#[test]
fn the_check_of_one_body_stops_at_the_first_assign_past_the_bound() {
    let nl = netlists(&["module m; wire [99:0] a, b, c, d; \
                         assign a = b; assign b = c; assign c = d; endmodule"]);
    let libs = libset();
    let ctx = Ctx {
        mod_index: HashMap::new(),
        sigs: vec![],
        libs: &libs,
    };
    let count = |max| {
        let rows = AtomicU64::new(0);
        let body = Body::of(&nl[0].modules[0], &ctx, (&rows, max));
        (body.ok, rows.load(Ordering::Relaxed))
    };
    let (ok, all) = count(1_000);
    assert!(ok);
    // Half of the rows of the body stop it at the second of the three assigns.
    assert_eq!(count(all / 2), (false, all / 3 * 2));
}

#[test]
fn the_row_bound_follows_the_size_of_the_text() {
    assert_eq!(row_bound(0), 1 << 26);
    assert_eq!(row_bound(1_000), (1 << 26) + 8_000);
    // About 530 MB of text reach the bound of the IDs.
    assert_eq!(row_bound(1 << 29), MAX_NET_BITS);
    assert_eq!(row_bound(u64::MAX), MAX_NET_BITS);
    // The text of a file counts once, whatever the number of its modules.
    let (a, b) = (
        "module a; endmodule module b; endmodule",
        "module c; endmodule",
    );
    assert_eq!(text_bytes(&netlists(&[a, b])), (a.len() + b.len()) as u64);
}

#[test]
fn each_repeated_connection_of_a_bus_pin_is_one_error() {
    let conns = ".D(d), ".repeat(4);
    let src = format!("module m (input [1:0] d, output q); BUS2 u ({conns}.Q(q)); endmodule");
    let d = fail(&[&src], None);
    assert_eq!(codes(&d), ["VLG0120"; 3]);
    assert!(
        d.iter()
            .all(|e| e.message == "a pin of instance `u` is connected twice")
    );
    // The same pin by the name of its bus and by the name of one bit.
    let src =
        "module m (input [1:0] d, output q); BUS2 u (.D(d), .\\D[1] (d[0]), .Q(q)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0120"]);
}

#[test]
fn many_assign_bits_count_against_the_bound() {
    let mut db = db_with_libs();
    let nl = netlists(&[
        "module m; wire [99:0] a; wire [99:0] b; assign a = b; assign b = a; endmodule",
    ]);
    let mut t = db.begin();
    let e = load_with(&nl, None, &mut t, 300).unwrap_err();
    assert_eq!(codes(&e), ["VLG0006"]);
}

fn hand_module(src: &str, range: Option<(i32, i32)>) -> Netlist<'_> {
    let mut nl = netlists(&[src]);
    nl[0].modules[0].decls[0].range = range;
    nl.remove(0)
}

#[test]
fn reserved_bit_value_leaves_the_transaction_untouched() {
    let nl = [hand_module(
        "module m; wire w; endmodule",
        Some((i32::MIN, i32::MIN)),
    )];
    let mut db = db_with_libs();
    let mut t = db.begin();
    let e = load(&nl, None, &mut t).unwrap_err();
    assert_eq!(codes(&e), ["VLG0005"]);
    let _ = t.commit("x");
    assert_eq!(db.snapshot().design.modules.len(), 0);
    let nl = [hand_module(
        "module m (input a); endmodule",
        Some((i32::MIN, 0)),
    )];
    let mut t = db.begin();
    assert_eq!(codes(&load(&nl, None, &mut t).unwrap_err()), ["VLG0005"]);
}

#[test]
fn reserved_net_names() {
    for src in [
        "module m; wire \\<const0> ; endmodule",
        "module m (input \\<const1> ); endmodule",
        "module m; supply1 \\<const1> ; endmodule",
        "module m (output y); INV u (.A(\\<const0> ), .Y(y)); endmodule",
    ] {
        assert_eq!(codes(&fail(&[src], None)), ["VLG0118"], "{src}");
    }
}

#[test]
fn escaped_names_load_verbatim() {
    let (d, _, _) =
        ok(&["module m (input \\a[0] , output y); INV u (.A(\\a[0] ), .Y(y)); endmodule"]);
    assert_eq!(net_names(&d)[0], ("a[0]".to_owned(), None));
}

#[test]
fn one_net_declaration_per_port_and_one_namespace_for_nets_and_instances() {
    let src = "module m (input a); wire a; wire a; endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0107"]);
    let src = "module m (input a); INV u (.A(a), .Y(u)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0107"]);
    let src = "module m (input a); wire u; INV u (.A(a), .Y()); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0107"]);
}

#[test]
fn diagnostics_point_at_the_expression() {
    let src = "module m (input a); wire [1:0] w; assign {2{a}} = w; endmodule";
    let d = fail(&[src], None);
    assert_eq!(codes(&d), ["VLG0110"]);
    let at = src.find("{2{a}}").unwrap() as u64 + 3;
    let craft_api::diag::Location::Span { start, .. } = &d[0].locations[0] else {
        panic!()
    };
    assert_eq!(*start, at);
}

#[test]
fn joined_note_counts_net_bits() {
    let src = "module m (input a); wire x, y; assign x = a; assign y = a; endmodule";
    let (_, _, notes) = ok(&[src]);
    assert_eq!(count(&notes, "VLG0113"), 1);
    assert!(
        notes[0].message.starts_with("2 net bits"),
        "{}",
        notes[0].message
    );
}

#[test]
fn a_bus_port_of_a_library_cell_takes_its_bit_pins_most_significant_first() {
    // BUS2 has the pins D[0], D[1]: the port D is [1:0], so the first bit of the connection
    // goes to D[1].
    let src = "module m (input [1:0] a, output y); BUS2 u (.D(a), .Q(y)); endmodule";
    let (d, _, diags) = ok(&[src]);
    assert!(diags.is_empty(), "{diags:?}");
    let pins = inst_pins(&d, "u");
    let net_of = |name: &str| pins.iter().find(|p| p.0 == name).unwrap().2;
    let top = d.top.unwrap();
    let port_net = |bit: i32| {
        let p = (0..d.ports.len())
            .find(|&i| *d.ports.module.get(i) == top && d.ports.bit_of(PortId::new(i)) == Some(bit))
            .unwrap();
        Some(NetId::new(*d.ports.net.get(p)))
    };
    assert_eq!(net_of("D[1]"), port_net(1));
    assert_eq!(net_of("D[0]"), port_net(0));
    assert_ne!(net_of("D[1]"), net_of("D[0]"));
}

#[test]
fn a_bus_connection_of_the_wrong_width_is_vlg0104() {
    let src = "module m (input [2:0] a, output y); BUS2 u (.D(a), .Q(y)); endmodule";
    let d = fail(&[src], None);
    assert_eq!(codes(&d), ["VLG0104"]);
    assert!(
        d[0].message.contains("3 bits wide and the pin is 2"),
        "{}",
        d[0].message
    );
}

#[test]
fn a_name_that_is_neither_a_pin_nor_a_bus_is_still_vlg0102() {
    let src = "module m (input [1:0] a, output y); BUS2 u (.E(a), .Q(y)); endmodule";
    assert_eq!(codes(&fail(&[src], None)), ["VLG0102"]);
}

#[test]
fn a_bus_with_an_ascending_type_takes_its_most_significant_bit_first() {
    // XBUS declares D[0] as the most significant bit (Liberty RM p91, Example 11: bit_from 0,
    // bit_to 3), so the first bit of the connection, a[1], goes to D[0].
    let src = "module m (input [1:0] a, output y); XBUS u (.D(a), .Q(y)); endmodule";
    let (d, _, diags) = ok(&[src]);
    assert!(diags.is_empty(), "{diags:?}");
    let pins = inst_pins(&d, "u");
    let net_of = |name: &str| pins.iter().find(|p| p.0 == name).unwrap().2;
    let top = d.top.unwrap();
    let port_net = |bit: i32| {
        let p = (0..d.ports.len())
            .find(|&i| *d.ports.module.get(i) == top && d.ports.bit_of(PortId::new(i)) == Some(bit))
            .unwrap();
        Some(NetId::new(*d.ports.net.get(p)))
    };
    assert_eq!(net_of("D[0]"), port_net(1));
    assert_eq!(net_of("D[1]"), port_net(0));
}
