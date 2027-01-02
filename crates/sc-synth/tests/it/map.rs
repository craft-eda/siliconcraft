//! Why this file is Rust: the writer and cover API on hand-built covers and splices, the round trip through Verilog, error codes of `map_design` itself (no top, wrong cover), and determinism at any thread count. The structure of the mapped netlist of a Bit IR is in `tests/passes/techmap/`.
//!
//! The mapped netlist: names, pins by master index, the round trip through Verilog and
//! determinism.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::many_single_char_names,
    reason = "tests; the fixture is one long design"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, DffSpec, Lit};
use craft_core::id::LibCellId;
use craft_core::names::NameLookup;
use craft_db::{Db, Design, LibSet, LoadedLib, MasterRef};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::codes::{
    SYN0402, SYN0404, SYN0501, SYN0502, SYN0503, SYN0504, SYN0505, SYN0508, SYN0509, SYN0510,
    SYN0511, SYN0512, SYN0513, SYN0534,
};
use sc_synth::{
    Cover, DontUse, MapOpts, MatchLib, NetlistStats, SeqMap, cover_demands, enumerate_priced,
    map_design, map_seq, map_seq_build, map_seq_priced, take_clock_gates, write,
};

use crate::common;

use common::netlist_sim;

// ---- the library -------------------------------------------------------------------------------

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

pub(super) fn libs() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(build(&inputs, "test").unwrap().library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

pub(super) fn match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(libs(), &DontUse::new(&[]).unwrap()).unwrap())
}

fn cell(name: &str) -> LibCellId {
    libs()
        .cell(&format!("sky130_fd_sc_hd__{name}"))
        .unwrap_or_else(|| panic!("no cell {name}"))
}

fn pin_index(cell: LibCellId, pin: &str) -> u16 {
    let m = libs().master(cell);
    u16::try_from(m.pins.iter().position(|p| p.name == pin).unwrap()).unwrap()
}

// ---- the designs -------------------------------------------------------------------------------

fn input(ir: &mut BitIr, m: BModuleId, name: &str, bit: u32) -> Lit {
    ir.add_input(m, name, bit).unwrap()
}

fn dff(ir: &mut BitIr, m: BModuleId, clk: Lit, d: Lit, name: &str) -> Lit {
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    ir.dff(m, spec, name, None).unwrap().1
}

/// A module with registers of the names the netlist must rewrite, a latch, a clock gate cell
/// of the library, a tri-state port, an instance of another module and a constant output.
pub(super) fn design() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let x = input(&mut ir, leaf, "x", 0);
    ir.add_output(leaf, "y", 0, x.not()).unwrap();

    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let en = input(&mut ir, m, "en", 0);
    let a: Vec<Lit> = (0..4).map(|i| input(&mut ir, m, "a", i)).collect();
    let and = ir.and(m, a[0], a[1], None).unwrap();
    let xor = ir.xor(m, a[2], and, None).unwrap();
    let or = ir.and(m, a[3].not(), xor.not(), None).unwrap().not();
    // The library clock gate, connected by master pin index. The pins are not in name order.
    let icg = cell("dlclkp_1");
    let (_, gclk) = ir
        .fixed_cell(
            m,
            icg,
            "u_icg",
            &[(pin_index(icg, "GATE"), en), (pin_index(icg, "CLK"), clk)],
            &[pin_index(icg, "GCLK")],
            None,
        )
        .unwrap();
    let q5 = dff(&mut ir, m, clk, xor, "q[5]");
    let q4 = dff(&mut ir, m, gclk[0], or, "q[4]");
    let mem = dff(&mut ir, m, clk, and, "mem[3][5]");
    let gc = dff(&mut ir, m, clk, a[3], "g[1].c[3]");
    let r = dff(&mut ir, m, clk, en, "r");
    let (_, lat) = ir.latch(m, en, a[0], "lat", None).unwrap();
    let (_, inst_out) = ir.inst(m, leaf, "u_leaf", &[r]).unwrap();
    ir.add_output(m, "qo", 0, q5).unwrap();
    ir.add_output(m, "qo", 1, q4).unwrap();
    ir.add_output(m, "qo", 2, mem).unwrap();
    ir.add_output(m, "qo", 3, gc).unwrap();
    ir.add_output(m, "lq", 0, lat).unwrap();
    ir.add_output(m, "ni", 0, inst_out[0]).unwrap();
    ir.add_output(m, "o", 0, and).unwrap();
    ir.add_output(m, "o", 1, and).unwrap();
    ir.add_output(m, "one", 0, Lit::TRUE).unwrap();
    ir.add_tri_output(m, "t", 0, en, xor, cell("ebufn_1"))
        .unwrap();
    ir
}

/// A module that is only `o = a & b`, `p = !(a & b)`.
pub(super) fn and_design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let and = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, and).unwrap();
    ir.add_output(m, "p", 0, and.not()).unwrap();
    ir
}

pub(super) fn new_db() -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs().clone()).unwrap();
    let _ = t.commit("libs");
    db
}

/// Maps `ir` into a fresh database, and checks the written netlist and its Verilog read-back
/// against the Bit IR (`netlist_sim`).
fn mapped(ir: &BitIr) -> (Db, sc_synth::Mapped) {
    let (work, covers, seq) = pieces(ir);
    let mut db = new_db();
    let mut t = db.begin();
    let stats = write(&work, &covers, &seq, libs(), &mut t).unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    verify(&db, &work, &seq);
    let notes = stats.notes.clone();
    (
        db,
        sc_synth::Mapped {
            stats,
            notes,
            builds: sc_synth::BuildCounts::default(),
            scan: sc_synth::ScanCounts::default(),
            pairs: sc_synth::map::multi::PairStats::default(),
            exact: Default::default(),
            exact_passes: 0,
            exact_limited: 0,
        },
    )
}

/// The written netlist simulates like the Bit IR; so does the design read back from its
/// Verilog, and both have the same pins on the same nets.
fn verify(db: &Db, work: &BitIr, seq: &SeqMap) {
    let snap = db.snapshot();
    let d = &snap.design;
    netlist_sim::check(work, seq, libs(), d).unwrap_or_else(|e| panic!("written netlist: {e}"));
    let text = verilog_of(d);
    let (netlist, _) = craft_verilog::read(text.as_bytes(), "mapped.v").unwrap();
    let mut back = new_db();
    let mut t = back.begin();
    let top = d.top.map(|t| module_name(d, t));
    sc_io::verilog::load(&[netlist], top.as_deref(), &mut t)
        .unwrap_or_else(|e| panic!("the Verilog does not load: {e:#?}\n{text}"));
    let _ = t.commit("read");
    let read = back.snapshot();
    netlist_sim::check(work, seq, libs(), &read.design)
        .unwrap_or_else(|e| panic!("read back: {e}\n{text}"));
    assert_eq!(
        netlist_sim::pin_sets(d),
        netlist_sim::pin_sets(&read.design),
        "the pins on each net changed through Verilog\n{text}"
    );
}

// ---- reading the design back -------------------------------------------------------------------

/// One AND read by two ports, one of them inverted: two gates, an area, and no sequential area.
/// The function and the names of the netlist are the case `one_and_one_inverter_for_two_ports_of_one_gate`.
#[test]
fn the_statistics_of_a_mapping_count_its_gates_and_its_area() {
    let (_, out) = mapped(&and_design());
    assert_eq!(out.stats.gates, 2);
    assert_eq!(out.stats.cells(), 2);
    assert!(out.stats.area_um2 > 0.0, "{}", out.stats.area_um2);
    assert_eq!(out.stats.seq_area_um2, 0.0);
}

fn module_name(d: &Design, id: craft_core::id::ModuleId) -> String {
    d.name(*d.modules.name.get(id.raw())).to_owned()
}

fn net_text(d: &Design, n: craft_core::id::NetId) -> String {
    let name = d.net_name(n);
    match d.nets.bit_of(n) {
        Some(b) => format!("{name}[{b}]"),
        None => name.into_owned(),
    }
}

/// Every pin: `module/instance` and the pin name, to the net it is on (`-` for none).
fn connections(d: &Design) -> BTreeMap<(String, String), String> {
    let mut out = BTreeMap::new();
    for p in 0..d.pins.inst.len() {
        if !*d.pins.alive.get(p) {
            continue;
        }
        let inst = *d.pins.inst.get(p);
        let m = module_name(d, *d.insts.parent.get(inst.raw()));
        let name = d.inst_name(inst);
        let port = d.name(*d.pins.port.get(p));
        let pin = d
            .pins
            .bit_of(craft_core::id::PinId::new(p))
            .map_or(port.to_owned(), |b| format!("{port}[{b}]"));
        let net = d.pins.net.get(p).map_or("-".to_owned(), |n| net_text(d, n));
        out.insert((format!("{m}/{name}"), pin), net);
    }
    out
}

/// The instances: `module/instance` to the master name.
fn instances(d: &Design) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let m = module_name(d, *d.insts.parent.get(i));
        let name = d.inst_name(i);
        let master = match *d.insts.master.get(i) {
            MasterRef::LibCell(c) => libs().master(c).name.clone(),
            MasterRef::Module(m) => module_name(d, m),
        };
        out.insert(format!("{m}/{name}"), master);
    }
    out
}

// ---- tests -------------------------------------------------------------------------------------

#[test]
fn fixed_cell_pins_by_index() {
    let (db, _) = mapped(&design());
    let snap = db.snapshot();
    let conn = connections(&snap.design);
    // The cell the RTL instantiates keeps its name and its master, and each pin is on the net
    // of the pin index it was built with: GATE on `en`, CLK on `clk`, GCLK on the clock of q[4].
    assert_eq!(
        instances(&snap.design)["top/u_icg"],
        "sky130_fd_sc_hd__dlclkp_1"
    );
    let at = |pin: &str| conn[&("top/u_icg".to_owned(), pin.to_owned())].clone();
    assert_eq!(at("GATE"), "en");
    assert_eq!(at("CLK"), "clk");
    let gclk = at("GCLK");
    assert_eq!(gclk, "u_icg_GCLK");
    assert_eq!(conn[&("top/q_reg[4]".to_owned(), "CLK".to_owned())], gclk);
    assert_eq!(
        conn[&("top/q_reg[5]".to_owned(), "CLK".to_owned())],
        "clk",
        "the other registers keep the clock input"
    );
}

#[test]
fn seq_instance_names() {
    for (from, to) in [
        ("q", "q_reg"),
        ("q[5]", "q_reg[5]"),
        ("mem[3][5]", "mem_reg[3][5]"),
        ("s.f[2]", "s.f_reg[2]"),
        ("g[1].c[3]", "g[1].c_reg[3]"),
        ("a\\[3\\]", "a\\[3\\]_reg"),
        ("a\\[3]", "a\\[3]_reg"),
    ] {
        assert_eq!(craft_core::reg_name::make(from), to, "{from}");
    }
    let (db, out) = mapped(&design());
    let snap = db.snapshot();
    let inst = instances(&snap.design);
    let regs: Vec<&str> = inst
        .keys()
        .filter(|k| k.contains("_reg"))
        .map(String::as_str)
        .collect();
    assert_eq!(
        regs,
        [
            "top/g[1].c_reg[3]",
            "top/lat_reg",
            "top/mem_reg[3][5]",
            "top/q_reg[4]",
            "top/q_reg[5]",
            "top/r_reg",
        ]
    );
    assert_eq!(out.stats.flops, 5);
    assert_eq!(out.stats.latches, 1);
    // The net of a register is the port that reads it; with no such port it is the element
    // name as one scalar name.
    let conn = connections(&snap.design);
    for (inst, net) in [
        ("top/q_reg[5]", "qo[0]"),
        ("top/q_reg[4]", "qo[1]"),
        ("top/mem_reg[3][5]", "qo[2]"),
        ("top/g[1].c_reg[3]", "qo[3]"),
        ("top/lat_reg", "lq"),
        ("top/r_reg", "r"),
    ] {
        assert_eq!(conn[&(inst.to_owned(), "Q".to_owned())], net, "{inst}");
    }
}

/// Nodes that are wires to an input in one phase and read in the other (the circuit of the LUT
/// cover test `the_other_phase_of_a_wire_is_the_complement_of_its_end`): the cell mapper puts
/// an inverter on the end of the wire, and the written netlist, simulated and read back from
/// Verilog, computes the Bit IR.
#[test]
fn the_other_phase_of_a_wire_maps_to_an_inverter_on_its_end() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let n3 = ir.and(m, a, b, None).unwrap();
    let n4 = ir.xor(m, a, a, None).unwrap();
    let n5 = ir.and(m, b, n3, None).unwrap();
    let n6 = ir.and(m, b, b.not(), None).unwrap();
    let n7 = ir.and(m, n4.not(), n5, None).unwrap();
    let n8 = ir.and(m, n6.not(), n7.not(), None).unwrap();
    let n9 = ir.and(m, n8.not(), n8.not(), None).unwrap();
    ir.add_output(m, "o", 0, n9).unwrap();
    ir.add_output(m, "p", 0, n8).unwrap();
    let _ = mapped(&ir);
}

/// Random circuits over two to four inputs hold nodes that are wires or constants in one phase
/// and are read in both: every one maps to a netlist that computes the Bit IR (the seeds
/// include those that broke the LUT cover).
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "a test: seeds and input counts are small"
)]
fn random_circuits_with_wires_map_to_netlists_that_simulate() {
    for seed in (0..300u64).chain([1635]) {
        let mut z = seed;
        let mut next = || {
            z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut x = z;
            x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (x ^ (x >> 31)) as usize
        };
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let inputs = 2 + seed as usize % 3;
        let mut pool: Vec<Lit> = (0..inputs)
            .map(|i| input(&mut ir, m, "i", i as u32))
            .collect();
        for _ in 0..8 + seed as usize % 30 {
            let n = pool.len();
            let mut pick = || {
                let l = pool[if next() % 2 == 0 {
                    n - 1 - next() % n.min(4)
                } else {
                    next() % n
                }];
                if next() % 2 == 0 { l.not() } else { l }
            };
            let (a, b) = (pick(), pick());
            let g = if next() % 4 == 0 {
                ir.xor(m, a, b, None).unwrap()
            } else {
                ir.and(m, a, b, None).unwrap()
            };
            pool.push(g);
        }
        let n = pool.len();
        for o in 0..3 {
            ir.add_output(m, "o", o as u32, pool[n - 1 - o]).unwrap();
        }
        let _ = mapped(&ir);
    }
}

#[test]
fn the_table_gives_the_net_of_each_literal_and_the_gate_of_each_root() {
    let ir = design();
    let (_, covers, _) = pieces(&ir);
    let (db, out) = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let table = &out.stats.lit_nets;
    assert_eq!(
        table.modules.iter().map(|e| e.bit).collect::<Vec<_>>(),
        ir.modules(),
        "one entry per module, in module order"
    );
    for (m, cover) in &covers {
        let e = table.module(*m).unwrap();
        assert_eq!(module_name(d, e.module), ir.module_name(*m));
        // Every root has its gate, whose output pin is on the net of the root.
        let roots: Vec<Lit> = cover.gates.iter().map(|g| g.root).collect();
        assert_eq!(e.gates.iter().map(|g| g.0).collect::<Vec<_>>(), roots);
        for &(lit, inst) in &e.gates {
            let net = e.net(lit).unwrap();
            let master = match *d.insts.master.get(inst.raw()) {
                MasterRef::LibCell(c) => libs().master(c),
                MasterRef::Module(_) => panic!("a gate is a cell"),
            };
            let out_pins: Vec<_> = (0..d.pins.inst.len())
                .filter(|&p| *d.pins.alive.get(p) && *d.pins.inst.get(p) == inst)
                .filter(|&p| {
                    let name = d.name(*d.pins.port.get(p));
                    master.pins.iter().any(|mp| {
                        mp.name == name && mp.direction == craft_db::library::PinDirection::Output
                    })
                })
                .collect();
            assert_eq!(out_pins.len(), 1);
            assert_eq!(*d.pins.net.get(out_pins[0]), Some(net), "root {lit:?}");
        }
        // Every net of the table is a net of the module; the literals ascend.
        for w in e.nets.windows(2) {
            assert!(w[0].0.raw() < w[1].0.raw());
        }
        for &(_, n) in &e.nets {
            assert_eq!(*d.nets.parent.get(n.raw()), e.module);
        }
    }
    // Sources: the input ports and the register outputs of `top` are on their own nets.
    let top = ir.modules()[1];
    let e = table.module(top).unwrap();
    let by_name = |name: &str| {
        e.nets
            .iter()
            .find(|(_, n)| net_text(d, *n) == name)
            .map(|x| x.0)
    };
    for name in ["clk", "en", "a[0]", "a[3]"] {
        let lit = by_name(name).unwrap_or_else(|| panic!("{name} has no literal"));
        assert!(!e.is_gate(lit), "{name}");
    }
    let conn = connections(d);
    let q = &conn[&("top/q_reg[5]".to_owned(), "Q".to_owned())];
    assert!(by_name(q).is_some(), "the net {q} of q[5] has its literal");
}

#[test]
fn hierarchy_and_tri_state() {
    let (db, out) = mapped(&design());
    let snap = db.snapshot();
    let d = &snap.design;
    let inst = instances(d);
    assert_eq!(inst["top/u_leaf"], "leaf");
    assert_eq!(inst["top/t_tri"], "sky130_fd_sc_hd__ebufn_1");
    assert_eq!(out.stats.instances, 1);
    assert_eq!(out.stats.tri_cells, 1);
    assert_eq!(out.stats.fixed_cells, 1);
    let conn = connections(d);
    let at = |i: &str, p: &str| conn[&(i.to_owned(), p.to_owned())].clone();
    // The pins of the instance are the ports of the callee.
    assert_eq!(at("top/u_leaf", "x"), "r");
    assert_eq!(at("top/u_leaf", "y"), "ni");
    // The enable of `ebufn` is the pin TE_B, active low: the enable goes through an inverter.
    let te = at("top/t_tri", "TE_B");
    assert_ne!(te, "en");
    assert_eq!(at("top/t_tri", "Z"), "t");
    assert_eq!(
        at("top/t_tri", "A"),
        at("top/q_reg[5]", "D"),
        "the data is the net that feeds q[5]"
    );
    let inverter = conn
        .iter()
        .find(|((i, p), n)| i.starts_with("top/g") && p == "Y" && **n == te)
        .expect("a gate drives TE_B");
    assert_eq!(
        conn[&(inverter.0.0.clone(), "A".to_owned())],
        "en",
        "the inverter reads the enable"
    );
    assert_eq!(d.top.map(|t| module_name(d, t)), Some("top".to_owned()));
    // The callee comes first.
    assert_eq!(module_name(d, craft_core::id::ModuleId::new(0)), "leaf");
}

fn verilog_of(d: &Design) -> String {
    sc_io::verilog::write(d).unwrap()
}

#[test]
fn map_then_write_verilog_then_read_round_trips() {
    let (db, out) = mapped(&design());
    let text = verilog_of(&db.snapshot().design);
    assert!(text.contains("q_reg[5]"), "{text}");
    let (netlist, _) = craft_verilog::read(text.as_bytes(), "mapped.v").unwrap();
    let mut back = new_db();
    let mut t = back.begin();
    let (summary, _) = sc_io::verilog::load(&[netlist], Some("top"), &mut t).unwrap();
    let _ = t.commit("read");
    assert_eq!(summary.modules, 2);
    let snap_back = back.snapshot();
    let snap = db.snapshot();
    assert_eq!(
        instances(&snap_back.design),
        instances(&snap.design),
        "the same instances and masters"
    );
    assert_eq!(
        instances(&snap_back.design).len(),
        (out.stats.cells() + out.stats.instances) as usize
    );
    // Nets that an `assign` joins are one net after the load, so the second text differs from
    // the first; the text is a fixed point from there on.
    let text2 = verilog_of(&snap_back.design);
    let (netlist2, _) = craft_verilog::read(text2.as_bytes(), "mapped.v").unwrap();
    let mut again = new_db();
    let mut t = again.begin();
    sc_io::verilog::load(&[netlist2], Some("top"), &mut t).unwrap();
    let _ = t.commit("read");
    assert_eq!(verilog_of(&again.snapshot().design), text2);
    // A pin that was on `en` is still on `en`.
    let conn = connections(&snap_back.design);
    assert_eq!(conn[&("top/u_icg".to_owned(), "GATE".to_owned())], "en");
}

fn vector_instance_design() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let x: Vec<Lit> = (0..4).map(|i| input(&mut ir, leaf, "x", i)).collect();
    let y = [
        x[0],
        x[1].not(),
        x[2],
        ir.and(leaf, x[3], x[0], None).unwrap(),
    ];
    for (i, lit) in (0u32..).zip(y) {
        ir.add_output(leaf, "y", i, lit).unwrap();
    }
    let m = ir.add_module("top");
    let a: Vec<Lit> = (0..4).map(|i| input(&mut ir, m, "a", i)).collect();
    let (_, outs) = ir.inst(m, leaf, "u_leaf", &a).unwrap();
    for (i, lit) in (0u32..).zip(outs) {
        ir.add_output(m, "o", i, lit).unwrap();
    }
    ir
}

/// Two output ports reading one flop: the first names the net, the second joins it.
fn two_ports_one_flop() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let a = input(&mut ir, m, "a", 0);
    let q = dff(&mut ir, m, clk, a, "q");
    ir.add_output(m, "o1", 0, q).unwrap();
    ir.add_output(m, "o2", 0, q).unwrap();
    ir
}

/// Many modules of different sizes, each with its own flop and logic, all instantiated by `top`.
pub(super) fn many_modules() -> BitIr {
    let mut ir = BitIr::new();
    let mut leaves = Vec::new();
    for k in 0..24u32 {
        let m = ir.add_module(&format!("m{k}"));
        leaves.push((m, k % 7 + 3));
        let clk = input(&mut ir, m, "clk", 0);
        let ins: Vec<Lit> = (0..k % 7 + 2).map(|i| input(&mut ir, m, "a", i)).collect();
        let mut acc = ins[0];
        for (i, &x) in ins.iter().enumerate().skip(1) {
            acc = if (i + k as usize).is_multiple_of(2) {
                ir.and(m, acc, x, None).unwrap()
            } else {
                ir.and(m, acc.not(), x.not(), None).unwrap()
            };
        }
        let q = dff(&mut ir, m, clk, acc, "q");
        ir.add_output(m, "o", 0, q).unwrap();
        ir.add_output(m, "p", 0, acc.not()).unwrap();
    }
    let top = ir.add_module("top");
    for (k, (leaf, n)) in leaves.into_iter().enumerate() {
        let ins: Vec<Lit> = (0..n)
            .map(|i| input(&mut ir, top, &format!("i{k}"), i))
            .collect();
        let (_, outs) = ir.inst(top, leaf, &format!("u{k}"), &ins).unwrap();
        for (i, lit) in (0u32..).zip(outs) {
            ir.add_output(top, &format!("o{k}"), i, lit).unwrap();
        }
    }
    ir
}

/// The modules are mapped in parallel and merged in module order: the written netlist is that
/// of the serial pieces (`pieces`, module by module) in pools of 1, 2, 8 and 16 threads.
#[test]
fn many_modules_map_like_the_serial_pieces_at_any_thread_count() {
    let ir = many_modules();
    let (db, _) = mapped(&ir);
    let want = verilog_of(&db.snapshot().design);
    let run = || {
        let mut db = new_db();
        let mut t = db.begin();
        let out = map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t).unwrap();
        let _ = t.commit("map");
        (verilog_of(&db.snapshot().design), out.stats.clone())
    };
    let first = craft_kernel::determinism_check(run);
    assert_eq!(first.0, want);
    for threads in [1, 2, 8, 16] {
        assert_eq!(
            craft_kernel::pool(threads).unwrap().install(run),
            first,
            "{threads} threads"
        );
    }
}

/// A library with the inverters only (no AND and no flop has a cell).
fn inverters_only() -> MatchLib {
    let dont_use: Vec<String> = "abcdefghjklmnopqrstuvwxyz"
        .chars()
        .map(|c| format!("sky130_fd_sc_hd__{c}*"))
        .collect();
    MatchLib::new(libs(), &DontUse::new(&dont_use).unwrap()).unwrap()
}

/// The error of a module that cannot be covered (`m0`) comes before the error of the sequential
/// mapping of a later module (`m1` has a flop and the library none), as in the serial order.
#[test]
fn an_earlier_cover_error_comes_before_a_later_sequential_mapping_error() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m0");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let o = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, o).unwrap();
    let m = ir.add_module("m1");
    let clk = input(&mut ir, m, "clk", 0);
    let d = input(&mut ir, m, "d", 0);
    let q = dff(&mut ir, m, clk, d, "q");
    ir.add_output(m, "o", 0, q).unwrap();
    let lib = inverters_only();
    let run = || {
        let mut db = new_db();
        let mut t = db.begin();
        let err = map_design(&ir, &lib, libs(), &MapOpts::default(), &mut t).unwrap_err();
        assert_eq!(err.len(), 1);
        err[0].clone()
    };
    for threads in [1, 8] {
        let err = craft_kernel::pool(threads).unwrap().install(run);
        assert!(err.message.starts_with("module `m0`"), "{}", err.message);
        assert_ne!(err.code(), SYN0404);
    }
    // Without the failing cover, the error is the one of the sequential mapping of `m1`.
    let mut ir2 = BitIr::new();
    let m = ir2.add_module("m1");
    let clk = input(&mut ir2, m, "clk", 0);
    let d = input(&mut ir2, m, "d", 0);
    let q = dff(&mut ir2, m, clk, d, "q");
    ir2.add_output(m, "o", 0, q).unwrap();
    let mut db = new_db();
    let mut t = db.begin();
    let err = map_design(&ir2, &lib, libs(), &MapOpts::default(), &mut t).unwrap_err();
    assert_eq!(err[0].code(), SYN0404);
}

/// Modules `m0` (large, so the slowest), `m1` and `m2` that no cell of the library covers: the
/// error is that of the lowest module whichever module fails first.
#[test]
fn the_error_of_the_lowest_module_is_reported_at_any_thread_count() {
    let mut ir = BitIr::new();
    for (k, width) in [(0, 6_000u32), (1, 3), (2, 3)] {
        let m = ir.add_module(&format!("m{k}"));
        let ins: Vec<Lit> = (0..width).map(|i| input(&mut ir, m, "a", i)).collect();
        let mut acc = ins[0];
        for &x in &ins[1..] {
            acc = ir.and(m, acc, x, None).unwrap();
        }
        ir.add_output(m, "o", 0, acc).unwrap();
    }
    let lib = inverters_only();
    let run = || {
        let mut db = new_db();
        let mut t = db.begin();
        let err = map_design(&ir, &lib, libs(), &MapOpts::default(), &mut t).unwrap_err();
        assert_eq!(err.len(), 1);
        err[0].message.clone()
    };
    let first = craft_kernel::determinism_check(run);
    assert!(first.starts_with("module `m0`"), "{first}");
    for threads in [1, 2, 8, 16] {
        for _ in 0..3 {
            assert_eq!(craft_kernel::pool(threads).unwrap().install(run), first);
        }
    }
}

/// The pass is sequential, so its result must not depend on the pool it runs in: the same
/// Verilog, statistics and notes in pools of 1, 2, 8 and 16 threads, and the same through
/// `map_design` as through its pieces.
#[test]
fn map_is_deterministic() {
    for ir in [design(), two_ports_one_flop(), vector_instance_design()] {
        let run = || {
            let mut db = new_db();
            let mut t = db.begin();
            let out = map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t).unwrap();
            let _ = t.commit("map");
            (
                verilog_of(&db.snapshot().design),
                out.stats.clone(),
                out.notes
                    .iter()
                    .map(|n| n.message.clone())
                    .collect::<Vec<_>>(),
            )
        };
        let first = craft_kernel::determinism_check(run);
        for threads in [1, 8, 16] {
            let again = craft_kernel::pool(threads).unwrap().install(run);
            assert_eq!(again, first, "{threads} threads");
        }
        let (db, _) = mapped(&ir);
        assert_eq!(verilog_of(&db.snapshot().design), first.0);
    }
}

/// A module without registers has no builds to price, so no cuts are enumerated for it; the
/// other modules are priced after all are built, and the result is the one of the one-module
/// pass `map_seq_priced`, module by module.
#[test]
fn only_modules_with_registers_are_priced_and_the_result_is_the_serial_one() {
    let ir = design();
    let mut split = ir.clone();
    let mut serial = ir.clone();
    let mut pending = Vec::new();
    for m in ir.modules() {
        pending.push(map_seq_build(&mut split, m, match_lib(), 1 << 24).unwrap());
    }
    let with: Vec<bool> = pending
        .iter()
        .map(sc_synth::SeqPending::has_registers)
        .collect();
    assert_eq!(with, [false, true], "leaf has no register, top has");
    let mut maps = Vec::new();
    for (m, p) in ir.modules().into_iter().zip(pending) {
        let priced = p.price(
            &split,
            m,
            match_lib(),
            &split.nodes_of(m),
            6,
            8,
            &sc_synth::MinArea::new(match_lib()),
        );
        maps.push(p.finish(&mut split, priced).unwrap());
    }
    for (m, map) in ir.modules().into_iter().zip(&maps) {
        let one = map_seq_priced(
            &mut serial,
            m,
            match_lib(),
            1 << 24,
            6,
            8,
            &sc_synth::MinArea::new(match_lib()),
        )
        .unwrap();
        assert_eq!(&one, map);
    }
}

// ---- the capacitance of the cut-point sinks -----------------------------------------------------

#[test]
fn every_cut_point_sink_is_priced_at_its_own_capacitance() {
    use craft_bit::{CutPoint, TriPin};
    use sc_synth::ModuleTimes;
    use sc_synth::map::DemandSink;
    use sc_synth::map::netlist::demand_caps;
    let ir = design();
    let mut work = ir.clone();
    let m = ir.modules()[1];
    let map = map_seq(&mut work, m, match_lib()).unwrap();
    let sinks = map.demand_sinks(&work, m);
    let lit_of = |name: &str, bit: u32| {
        sinks
            .iter()
            .find(|(s, _)| match s {
                DemandSink::Point(CutPoint::Port { name: n, bit: b }) => {
                    work.str(*n) == name && *b == bit
                }
                _ => false,
            })
            .unwrap()
            .1
    };
    let and = lit_of("o", 0);
    assert_eq!(lit_of("o", 1), and);
    // `and` also feeds the flop `mem[3][5]` and is read by logic; `r` feeds the instance.
    let r = sinks
        .iter()
        .find(|(s, _)| matches!(s, DemandSink::Point(CutPoint::Inst { .. })))
        .unwrap()
        .1;
    let mut loads = vec![(and, 10.0), (r, 3.0)];
    loads.sort_by_key(|e| e.0.raw());
    let times = ModuleTimes {
        loads,
        ..ModuleTimes::default()
    };
    let c_ref = 7.0;
    let caps = demand_caps(&work, m, &map, libs(), &times, c_ref);
    assert_eq!(caps.len(), sinks.len());
    assert_eq!(
        caps.len(),
        sc_synth::map::netlist::demands(&work, m, &map, libs())
            .unwrap()
            .len()
    );
    let pin_cap = |cell: LibCellId, pin: u16| libs().master(cell).pins[usize::from(pin)].cap_ff;
    let icg = self::cell("dlclkp_1");
    let ebufn = self::cell("ebufn_1");
    let mut seen = BTreeSet::new();
    for ((s, l), c) in sinks.iter().zip(&caps) {
        let (kind, want) = match s {
            DemandSink::Pin { cell, pin } => ("flop or latch pin", pin_cap(*cell, *pin)),
            DemandSink::Point(CutPoint::Cell { pin, .. }) => ("fixed cell", pin_cap(icg, *pin)),
            DemandSink::Point(CutPoint::Tri { pin, .. }) => {
                let name = if *pin == TriPin::En { "TE_B" } else { "A" };
                ("tri", pin_cap(ebufn, pin_index(ebufn, name)))
            }
            // Two ports share the 10 fF of `and`.
            DemandSink::Point(CutPoint::Port { .. }) if *l == and => ("loaded port", 5.0),
            DemandSink::Point(CutPoint::Port { .. }) => ("port", c_ref),
            DemandSink::Point(CutPoint::Inst { .. }) => ("instance", 3.0),
            DemandSink::Point(p) => panic!("unexpected sink {p:?}"),
        };
        assert!(
            kind == "port" || (want > 0.0 && (want - c_ref).abs() > 1e-9),
            "{kind}"
        );
        assert!((c - want).abs() < 1e-12, "{kind} {s:?}: {c} != {want}");
        seen.insert(kind);
    }
    assert_eq!(seen.len(), 6, "{seen:?}");
}

// ---- the writer's own checks --------------------------------------------------------------------

/// The pieces of a mapping of module `top` of `ir`, so a test can break one.
fn pieces(ir: &BitIr) -> (BitIr, Vec<(BModuleId, Cover)>, SeqMap) {
    let mut work = ir.clone();
    let mut covers = Vec::new();
    let mut merged = SeqMap::default();
    take_clock_gates(&mut work, match_lib()).unwrap();
    for m in ir.modules() {
        let map = map_seq(&mut work, m, match_lib()).unwrap();
        let cuts = enumerate_priced(&work, m, 6, 8, match_lib());
        let demands = sc_synth::map::netlist::demands(&work, m, &map, libs()).unwrap();
        covers.push((
            m,
            cover_demands(&work, m, &cuts, match_lib(), 2, &demands).unwrap(),
        ));
        merged.bindings.extend(map.bindings);
    }
    merged.bindings.sort_by_key(|b| b.seq.raw());
    (work, covers, merged)
}

fn write_into(
    ir: &BitIr,
    covers: &[(BModuleId, Cover)],
    seq: &SeqMap,
    db: &mut Db,
) -> Result<NetlistStats, Diagnostic> {
    let mut t = db.begin();
    write(ir, covers, seq, libs(), &mut t)
}

#[test]
fn a_pin_literal_nothing_drives_is_syn0501() {
    let (work, mut covers, seq) = pieces(&and_design());
    let mut db = new_db();
    write_into(&work, &covers, &seq, &mut db).unwrap();
    // Drop the AND gate: the inverter and both ports read a literal with no driver.
    let gone = covers[0]
        .1
        .gates
        .iter()
        .position(|g| !g.root.is_compl())
        .unwrap();
    covers[0].1.gates.remove(gone);
    let mut db = new_db();
    let err = write_into(&work, &covers, &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0501);
    assert!(err.message.contains("module top"), "{}", err.message);
    assert!(err.message.contains("nothing in the cover drives"));
}

#[test]
fn a_cover_with_a_wrong_input_count_is_syn0509() {
    let (work, mut covers, seq) = pieces(&and_design());
    let k = covers[0]
        .1
        .gates
        .iter()
        .position(|g| g.inputs.len() == 2)
        .unwrap();
    covers[0].1.gates[k].inputs.pop();
    let mut db = new_db();
    let err = write_into(&work, &covers, &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0509);
    assert!(
        err.message.starts_with(&format!(
            "module top: gate {k} has 1 inputs, and cell sky130_fd_sc_hd__"
        )) && err.message.ends_with("has 2 input pins"),
        "{}",
        err.message
    );
}

#[test]
fn a_module_without_a_cover_is_syn0504() {
    let (work, _, seq) = pieces(&and_design());
    let mut db = new_db();
    let err = write_into(&work, &[], &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0504);
    assert!(err.message.contains("module top has no cover"));
}

#[test]
fn an_element_without_a_binding_is_syn0508() {
    let (work, covers, mut seq) = pieces(&design());
    seq.bindings.pop();
    let mut db = new_db();
    let err = write_into(&work, &covers, &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0508);
    assert!(
        err.message.contains("module top: element") && err.message.contains("has no binding"),
        "{}",
        err.message
    );
}

#[test]
fn a_netlist_next_to_a_netlist_is_syn0505() {
    let (work, covers, seq) = pieces(&and_design());
    let mut db = new_db();
    let mut t = db.begin();
    write(&work, &covers, &seq, libs(), &mut t).unwrap();
    let _ = t.commit("first");
    let mut t = db.begin();
    let err = write(&work, &covers, &seq, libs(), &mut t).unwrap_err();
    assert_eq!(err.code(), SYN0505);
}

#[test]
fn a_tri_cell_without_pins_is_syn0502() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let e = input(&mut ir, m, "e", 0);
    // An inverter has no three-state output.
    ir.add_tri_output(m, "t", 0, e, a, cell("inv_1")).unwrap();
    let mut db = new_db();
    let mut t = db.begin();
    let errs = map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t).unwrap_err();
    assert_eq!(errs.len(), 1);
    assert_eq!(errs[0].code(), SYN0502);
    assert!(errs[0].message.contains("sky130_fd_sc_hd__inv_1"));
}

#[test]
fn the_node_budget_covers_the_whole_pass() {
    // A register may need four more nodes (the multiplexer and the synchronous control); the limit leaves room for the
    // nodes that exist and nothing more, so the pass stops before it writes.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let en = input(&mut ir, m, "en", 0);
    let d = input(&mut ir, m, "d", 0);
    let spec = DffSpec {
        clk,
        d,
        en: Some(en),
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    ir.add_output(m, "o", 0, q).unwrap();
    let mut db = new_db();
    let mut t = db.begin();
    let opts = MapOpts {
        node_limit: ir.node_count(),
        ..MapOpts::default()
    };
    let errs = map_design(&ir, match_lib(), libs(), &opts, &mut t).unwrap_err();
    assert_eq!(errs[0].code(), craft_bit::BIT0002);
    let d = t.design();
    assert!(
        (0..d.modules.len()).all(|i| !*d.modules.alive.get(i)),
        "nothing was written"
    );
}

// ---- names that clash ----------------------------------------------------------------------------

/// The scalar nets of a module called `name`, by name.
fn scalar_nets(d: &Design, module: &str, name: &str) -> usize {
    (0..d.nets.len())
        .filter(|&i| *d.nets.alive.get(i))
        .filter(|&i| module_name(d, *d.nets.parent.get(i)) == module)
        .map(craft_core::id::NetId::new)
        .filter(|&n| d.net_name(n) == name && d.nets.bit_of(n).is_none())
        .count()
}

#[test]
fn a_port_named_like_an_instance_or_cell_output_keeps_its_name() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let x = input(&mut ir, leaf, "x", 0);
    ir.add_output(leaf, "y", 0, x.not()).unwrap();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let en = input(&mut ir, m, "en", 0);
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let and = ir.and(m, a, b, None).unwrap();
    let xor = ir.xor(m, a, b, None).unwrap();
    let (_, inst_out) = ir.inst(m, leaf, "u", &[a]).unwrap();
    let icg = cell("dlclkp_1");
    let (_, gclk) = ir
        .fixed_cell(
            m,
            icg,
            "u_icg",
            &[(pin_index(icg, "GATE"), en), (pin_index(icg, "CLK"), clk)],
            &[pin_index(icg, "GCLK")],
            None,
        )
        .unwrap();
    // The instance output and the cell output feed flops, so no port names their nets, and
    // the ports are named like them: `<instance>_<port>` and `<cell>_<pin>`.
    let f1 = dff(&mut ir, m, clk, inst_out[0], "f1");
    let f2 = dff(&mut ir, m, gclk[0], a, "f2");
    ir.add_output(m, "u_y", 0, and).unwrap();
    ir.add_output(m, "u_icg_GCLK", 0, xor).unwrap();
    ir.add_output(m, "o1", 0, f1).unwrap();
    ir.add_output(m, "o2", 0, f2).unwrap();
    let (db, _) = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    for name in ["u_y", "u_y_", "u_icg_GCLK", "u_icg_GCLK_"] {
        assert_eq!(scalar_nets(d, "top", name), 1, "{name}");
    }
}

// ---- the top --------------------------------------------------------------------------------------

#[test]
fn several_roots_are_a_warning_and_leave_the_top_unset() {
    let mut ir = BitIr::new();
    for name in ["alpha", "beta"] {
        let m = ir.add_module(name);
        let a = input(&mut ir, m, "a", 0);
        ir.add_output(m, "y", 0, a.not()).unwrap();
    }
    let mut db = new_db();
    let mut t = db.begin();
    let out = map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t).unwrap();
    let _ = t.commit("map");
    assert_eq!(out.notes.len(), 1, "{:?}", out.notes);
    let note = &out.notes[0];
    assert_eq!(note.code(), SYN0513);
    assert_eq!(
        note.message,
        "2 modules are not instantiated (alpha, beta), so the netlist has no top"
    );
    assert_eq!(db.snapshot().design.top, None);
}

#[test]
fn one_root_is_the_top_without_a_warning() {
    let (db, out) = mapped(&design());
    assert!(out.notes.is_empty(), "{:?}", out.notes);
    let snap = db.snapshot();
    let top = snap.design.top.unwrap();
    assert_eq!(module_name(&snap.design, top), "top");
}

// ---- pins by output index and regions --------------------------------------------------------------

#[test]
fn a_fixed_cell_with_two_outputs_connects_each_pin() {
    // `ha_1` has the outputs COUT and SUM; each goes to its own port.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let ha = cell("ha_1");
    let (_, outs) = ir
        .fixed_cell(
            m,
            ha,
            "u_ha",
            &[(pin_index(ha, "A"), a), (pin_index(ha, "B"), b)],
            &[pin_index(ha, "COUT"), pin_index(ha, "SUM")],
            None,
        )
        .unwrap();
    ir.add_output(m, "carry", 0, outs[0]).unwrap();
    ir.add_output(m, "sum", 0, outs[1]).unwrap();
    let (db, _) = mapped(&ir);
    let conn = connections(&db.snapshot().design);
    assert_eq!(conn[&("top/u_ha".to_owned(), "COUT".to_owned())], "carry");
    assert_eq!(conn[&("top/u_ha".to_owned(), "SUM".to_owned())], "sum");
}

#[test]
fn a_fixed_cell_keeps_its_own_region_tag_also_without_outputs() {
    let mut db = new_db();
    let mut t = db.begin();
    let region = t.add_dp_region("dp0");
    let _ = t.commit("regions");
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let en = input(&mut ir, m, "en", 0);
    let icg = cell("dlclkp_1");
    ir.fixed_cell(
        m,
        icg,
        "u_icg",
        &[(pin_index(icg, "GATE"), en), (pin_index(icg, "CLK"), clk)],
        &[],
        Some(region),
    )
    .unwrap();
    let (work, covers, seq) = pieces(&ir);
    let mut t = db.begin();
    write(&work, &covers, &seq, libs(), &mut t).unwrap();
    let _ = t.commit("map");
    let snap = db.snapshot();
    let d = &snap.design;
    let inst = (0..d.insts.len())
        .find(|&i| d.inst_name(i) == "u_icg")
        .unwrap();
    assert_eq!(
        d.insts.dp_region_of(craft_core::id::InstId::new(inst)),
        Some(region)
    );
}

// ---- one test for each code of the writer ----------------------------------------------------------

#[test]
fn a_cell_that_is_not_fixed_is_syn0503() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let c = input(&mut ir, m, "c", 0);
    let (_, outs) = ir
        .cell(
            m,
            craft_bit::CellKind::FullAdder,
            cell("fa_1"),
            &[a, b, c],
            None,
        )
        .unwrap();
    ir.add_output(m, "s", 0, outs[0]).unwrap();
    let (work, covers, seq) = pieces(&ir);
    let mut db = new_db();
    let err = write_into(&work, &covers, &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0503);
    assert_eq!(err.message, "module top: a FullAdder cell has no pin names");
}

#[test]
fn a_gate_on_a_sequential_cell_is_syn0510() {
    let (work, mut covers, seq) = pieces(&and_design());
    let flop = cell("dfxtp_1");
    covers[0].1.gates[0].cell = flop;
    let mut db = new_db();
    let err = write_into(&work, &covers, &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0510);
    assert_eq!(
        err.message,
        "module top: gate 0 uses cell sky130_fd_sc_hd__dfxtp_1, which is no combinational cell"
    );
}

#[test]
fn a_pin_index_the_master_lacks_is_syn0511() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    ir.fixed_cell(m, cell("inv_1"), "u", &[(250, a)], &[], None)
        .unwrap();
    let (work, covers, seq) = pieces(&ir);
    let mut db = new_db();
    let err = write_into(&work, &covers, &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0511);
    assert_eq!(
        err.message,
        "module top: cell sky130_fd_sc_hd__inv_1 has no pin 250"
    );
}

#[test]
fn a_port_bit_beyond_the_bit_index_is_syn0512() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.add_input(m, "wide", 3_000_000_000).unwrap();
    let (work, covers, seq) = pieces(&ir);
    let mut db = new_db();
    let err = write_into(&work, &covers, &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0512);
    assert_eq!(
        err.message,
        "module top: port bit wide[3000000000] does not fit a bit index"
    );
}

// ---- one name scope ---------------------------------------------------------------------------

fn instance_names(d: &Design) -> BTreeSet<String> {
    instances(d)
        .keys()
        .map(|k| k.split_once('/').unwrap().1.to_owned())
        .collect()
}

#[test]
fn a_port_named_like_a_gate_instance_keeps_its_name() {
    // The AND is gate 0, `g0`, and feeds a flop; the output port is called `g0`.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let and = ir.and(m, a, b, None).unwrap();
    let q = dff(&mut ir, m, clk, and, "r");
    ir.add_output(m, "g0", 0, q).unwrap();
    let (db, _) = mapped(&ir);
    let names = instance_names(&db.snapshot().design);
    assert!(names.contains("g0_"), "{names:?}");
    assert!(!names.contains("g0"), "{names:?}");
}

#[test]
fn a_port_named_like_a_register_instance_keeps_its_name() {
    // The flop `q` is the instance `q_reg`; an output port is called `q_reg`.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let q = dff(&mut ir, m, clk, a, "q");
    let and = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, q).unwrap();
    ir.add_output(m, "q_reg", 0, and).unwrap();
    let (db, _) = mapped(&ir);
    let names = instance_names(&db.snapshot().design);
    assert!(names.contains("q_reg_"), "{names:?}");
    assert!(!names.contains("q_reg"), "{names:?}");
}

/// Modules with a latch whose enable is active low, in a library without an active-low latch:
/// each raises the note `SYN0402`. The notes come in module order, as the serial path gives
/// them, whatever the pool.
#[test]
fn notes_of_many_modules_come_in_module_order() {
    let no_low = MatchLib::new(
        libs(),
        &DontUse::new(&["*__dlxtn*", "*__dlxbn*", "*__dlrtn*", "*__dlrbn*"].map(str::to_owned))
            .unwrap(),
    )
    .unwrap();
    let mut ir = BitIr::new();
    let mut tops = Vec::new();
    for k in 0..24u32 {
        let m = ir.add_module(&format!("m{k:02}"));
        let en = input(&mut ir, m, "en", 0);
        let d = input(&mut ir, m, "d", 0);
        let x = input(&mut ir, m, "x", 0);
        let (_, q) = ir.latch(m, en.not(), d, "lat", None).unwrap();
        let o = ir.and(m, q, x, None).unwrap();
        ir.add_output(m, "o", 0, o).unwrap();
        tops.push(m);
    }
    let top = ir.add_module("top");
    for (k, leaf) in tops.into_iter().enumerate() {
        let ins: Vec<Lit> = (0..3)
            .map(|i| input(&mut ir, top, &format!("i{k}"), i))
            .collect();
        let (_, outs) = ir.inst(top, leaf, &format!("u{k}"), &ins).unwrap();
        ir.add_output(top, &format!("o{k}"), 0, outs[0]).unwrap();
    }
    // The serial reference: the sequential mapping of each module in turn.
    let mut work = ir.clone();
    let mut want = Vec::new();
    for m in ir.modules() {
        let (map, _) = sc_synth::map::map_seq_cuts(
            &mut work,
            m,
            &no_low,
            craft_bit::MAX_NODES,
            6,
            8,
            &sc_synth::MinArea::new(&no_low),
        )
        .unwrap();
        want.extend(map.notes.iter().map(|n| n.message.clone()));
    }
    assert_eq!(want.len(), 24);
    assert!(want.windows(2).all(|w| w[0] < w[1]), "{want:?}");
    let run = || {
        let mut db = new_db();
        let mut t = db.begin();
        let out = map_design(&ir, &no_low, libs(), &MapOpts::default(), &mut t).unwrap();
        out.notes
            .iter()
            .filter(|n| *n.code() == SYN0402)
            .map(|n| n.message.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(craft_kernel::determinism_check(run), want);
    for threads in [1, 2, 8, 16] {
        assert_eq!(
            craft_kernel::pool(threads).unwrap().install(run),
            want,
            "{threads} threads"
        );
    }
}

/// The tables of a module are sized by the module: the cuts of a small module of a design with a
/// large one know a handful of nodes, not the nodes of the design.
#[test]
fn the_cuts_of_a_module_are_sized_by_the_module() {
    let mut ir = BitIr::new();
    let big = ir.add_module("big");
    let ins: Vec<Lit> = (0..5_000).map(|i| input(&mut ir, big, "a", i)).collect();
    let mut acc = ins[0];
    for &x in &ins[1..] {
        acc = ir.and(big, acc, x, None).unwrap();
    }
    ir.add_output(big, "o", 0, acc).unwrap();
    let small = ir.add_module("small");
    let a = input(&mut ir, small, "a", 0);
    let b = input(&mut ir, small, "b", 0);
    let o = ir.and(small, a, b, None).unwrap();
    ir.add_output(small, "o", 0, o).unwrap();
    assert!(ir.node_count() > 9_000);
    let cuts = enumerate_priced(&ir, small, 6, 8, match_lib());
    assert!(cuts.known().len() <= 8, "{}", cuts.known().len());
    assert_eq!(cuts.mappable(o.node()).len(), 1);
    // A node of the other module is unknown, not an index out of range.
    assert_eq!(cuts.of(acc.node()), &[]);
    assert_eq!(cuts.fanout(acc.node()), 1);
}

// ---- clock gates in latch form -----------------------------------------------------------------

fn check_opts() -> sc_check::CheckOpts {
    sc_check::CheckOpts {
        sim_words: 4,
        budget: craft_sat::Budget::conflicts(200_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    }
}

/// Maps `ir` with `lib` through `map_design`, proves the netlist against `ir` (the Bit IR before
/// the clock gates were taken) and returns the masters of the instances, the counts and the
/// notes. The pieces of the same flow are simulated against the edited Bit IR (`mapped`).
fn gated_map(
    ir: &BitIr,
    lib: &MatchLib,
) -> (BTreeMap<String, String>, NetlistStats, Vec<Diagnostic>) {
    let mut db = new_db();
    let mut t = db.begin();
    let out = map_design(ir, lib, libs(), &MapOpts::default(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    let snap = db.snapshot();
    sc_synth::check_netlist(
        ir,
        &snap.design,
        &check_opts(),
        &craft_kernel::Job::default(),
    )
    .unwrap_or_else(|d| panic!("the netlist is not the Bit IR: {d:#?}"));
    (instances(&snap.design), out.stats, out.notes)
}

fn masters(inst: &BTreeMap<String, String>) -> Vec<&str> {
    let mut v: Vec<&str> = inst
        .values()
        .map(|m| m.trim_start_matches("sky130_fd_sc_hd__"))
        .collect();
    v.sort_unstable();
    v
}

// ---- cells with several outputs ------------------------------------------------------------------

/// A full adder on `a`, `b`, `c`: the sum `s` and the carry `co` (a complemented AND node), in
/// the module `top` with outputs `carry` and, when `sum_port`, `sum`, and `z`, the sum AND-ed
/// with `a`, when `with_z`.
struct Adder {
    ir: BitIr,
    m: BModuleId,
    a: Lit,
    b: Lit,
    c: Lit,
    s: Lit,
    co: Lit,
    z: Option<Lit>,
}

fn adder(with_z: bool, sum_port: bool) -> Adder {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let c = input(&mut ir, m, "c", 0);
    let x = ir.xor(m, a, b, None).unwrap();
    let s = ir.xor(m, x, c, None).unwrap();
    let t = ir.and(m, x, c, None).unwrap();
    let u = ir.and(m, a, b, None).unwrap();
    // carry = u | t
    let co = ir.and(m, u.not(), t.not(), None).unwrap().not();
    if sum_port {
        ir.add_output(m, "sum", 0, s).unwrap();
    }
    ir.add_output(m, "carry", 0, co).unwrap();
    let z = with_z.then(|| {
        let z = ir.and(m, s, a, None).unwrap();
        ir.add_output(m, "z", 0, z).unwrap();
        z
    });
    Adder {
        ir,
        m,
        a,
        b,
        c,
        s,
        co,
        z,
    }
}

/// The position of the output pin `pin` among the output pins of `cell`, in pin order.
fn out_pos(cell: LibCellId, pin: &str) -> u8 {
    let m = libs().master(cell);
    let outs: Vec<&str> = m
        .pins
        .iter()
        .filter(|p| p.direction == craft_db::library::PinDirection::Output)
        .map(|p| p.name.as_str())
        .collect();
    u8::try_from(outs.iter().position(|n| *n == pin).unwrap()).unwrap()
}

/// A gate of `cell` with the given outputs (pin name and literal) and inputs.
fn group(cell: LibCellId, outs: &[(&str, Lit)], inputs: Vec<Lit>) -> sc_synth::Gate {
    let mut o: Vec<(u8, Lit)> = outs.iter().map(|(p, l)| (out_pos(cell, p), *l)).collect();
    o.sort_by_key(|x| x.0);
    sc_synth::Gate {
        root: o[0].1,
        cell,
        inputs,
        root_out: o[0].0,
        partners: o[1..].to_vec(),
        copy: 0,
        input_copies: Vec::new(),
    }
}

/// The cover that implements the adder with one `fa_1` (and an AND gate for `z`).
fn adder_cover(ad: &Adder, sum_open: bool) -> Cover {
    let fa = cell("fa_1");
    let mut outs = vec![("COUT", ad.co)];
    if !sum_open {
        outs.push(("SUM", ad.s));
    }
    let mut gates = vec![group(fa, &outs, vec![ad.a, ad.b, ad.c])];
    if let Some(z) = ad.z {
        gates.push(sc_synth::Gate::single(z, cell("and2_1"), vec![ad.s, ad.a]));
    }
    gates.sort_by_key(|g| g.root.raw());
    Cover {
        gates,
        wires: Vec::new(),
        area: 0.0,
        flop_qn: Vec::new(),
        objective_passes: Vec::new(),
        timing: None,
    }
}

fn write_adder(ad: &Adder, cover: Cover) -> Result<(Db, NetlistStats), Diagnostic> {
    let covers = vec![(ad.m, cover)];
    let mut db = new_db();
    let mut t = db.begin();
    let stats = write(&ad.ir, &covers, &SeqMap::default(), libs(), &mut t)?;
    let _ = t.commit("map");
    Ok((db, stats))
}

#[test]
fn a_full_adder_gate_writes_one_instance_with_a_net_on_each_output() {
    let ad = adder(true, false);
    let cover = adder_cover(&ad, false);
    let (db, stats) = write_adder(&ad, cover).unwrap();
    verify(&db, &ad.ir, &SeqMap::default());
    let snap = db.snapshot();
    let d = &snap.design;
    let inst = instances(d);
    assert_eq!(inst["top/g0"], "sky130_fd_sc_hd__fa_1");
    assert_eq!(inst["top/g1"], "sky130_fd_sc_hd__and2_1");
    assert_eq!((stats.gates, stats.cells()), (2, 2));
    let conn = connections(d);
    let at = |inst: &str, pin: &str| conn[&(format!("top/{inst}"), pin.to_owned())].clone();
    // The carry is read by a port and takes its name; the sum is read by a gate only and is
    // `n<k>_<pin>` after the first connected output.
    assert_eq!(at("g0", "COUT"), "carry");
    assert_eq!(at("g0", "SUM"), "n0_SUM");
    assert_eq!(at("g1", "A"), "n0_SUM");
    assert_eq!(
        (at("g0", "A"), at("g0", "B"), at("g0", "CIN")),
        ("a".into(), "b".into(), "c".into())
    );
    // The table: one row for each root, both on the instance of the adder, ascending.
    let e = stats.lit_nets.module(ad.m).unwrap();
    let fa_inst = e
        .gates
        .iter()
        .filter(|g| g.0 == ad.s || g.0 == ad.co)
        .map(|g| g.1)
        .collect::<Vec<_>>();
    assert_eq!(fa_inst.len(), 2, "{:?}", e.gates);
    assert_eq!(fa_inst[0], fa_inst[1], "one instance for both roots");
    assert_eq!(e.gates.len(), 3);
    for w in e.gates.windows(2) {
        assert!(w[0].0.raw() < w[1].0.raw());
    }
    assert_ne!(e.net(ad.s), e.net(ad.co));
    let (unit_of, insts) = e.units();
    assert_eq!(insts.len(), 2, "two gate instances");
    assert_eq!(unit_of.len(), 3);
}

#[test]
fn an_output_that_nothing_reads_stays_unconnected() {
    let ad = adder(false, false);
    // The sum is read by nothing: the cover drives the carry only.
    let (db, stats) = write_adder(&ad, adder_cover(&ad, true)).unwrap();
    verify(&db, &ad.ir, &SeqMap::default());
    let snap = db.snapshot();
    let conn = connections(&snap.design);
    let sum = conn.get(&("top/g0".to_owned(), "SUM".to_owned()));
    assert!(sum.is_none_or(|n| n == "-"), "{sum:?}");
    assert_eq!(conn[&("top/g0".to_owned(), "COUT".to_owned())], "carry");
    assert_eq!(stats.lit_nets.module(ad.m).unwrap().gates.len(), 1);
}

#[test]
fn a_gate_with_an_output_the_cell_lacks_is_syn0534() {
    let ad = adder(false, true);
    let mut cover = adder_cover(&ad, false);
    cover.gates[0].partners[0].0 = 2;
    let err = write_adder(&ad, cover).unwrap_err();
    assert_eq!(*err.code(), SYN0534);
    assert_eq!(
        err.message,
        "module top: gate 0: it drives output 2 of cell sky130_fd_sc_hd__fa_1, which has 2 output pins"
    );
    // Outputs out of pin order are refused too, with a message of their own.
    let mut cover = adder_cover(&ad, false);
    let g = &mut cover.gates[0];
    let (pos, lit) = (g.root_out, g.root);
    g.partners.push((pos, lit));
    let err = write_adder(&ad, cover).unwrap_err();
    assert_eq!(*err.code(), SYN0534);
    assert!(
        err.message.contains("not in pin order and distinct"),
        "{}",
        err.message
    );
}

#[test]
fn the_region_tag_of_a_group_is_the_tag_of_the_root_that_comes_last() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let (r1, r2) = (
        craft_core::id::DpRegionId::new(0),
        craft_core::id::DpRegionId::new(1),
    );
    // Half adder: the AND comes first (region 1), the XOR later (region 2).
    let and = ir.and(m, a, b, Some(r1)).unwrap();
    let xor = ir.xor(m, a, b, Some(r2)).unwrap();
    ir.add_output(m, "c", 0, and).unwrap();
    ir.add_output(m, "s", 0, xor).unwrap();
    let ha = cell("ha_1");
    let cover = Cover {
        gates: vec![group(ha, &[("COUT", and), ("SUM", xor)], vec![a, b])],
        wires: Vec::new(),
        area: 0.0,
        flop_qn: Vec::new(),
        objective_passes: Vec::new(),
        timing: None,
    };
    assert_eq!(cover.gates[0].deciding_root(), xor);
    let mut db = new_db();
    let mut t = db.begin();
    assert_eq!(t.add_dp_region("r0"), r1);
    assert_eq!(t.add_dp_region("r1"), r2);
    let _ = t.commit("regions");
    let mut t = db.begin();
    write(&ir, &[(m, cover)], &SeqMap::default(), libs(), &mut t).unwrap();
    let _ = t.commit("map");
    let snap = db.snapshot();
    let d = &snap.design;
    let i = (0..d.insts.len())
        .find(|&i| d.inst_name(i) == "g0")
        .unwrap();
    assert_eq!(*d.insts.dp_region.get(i), Some(r2));
}

#[test]
fn a_multi_output_netlist_reads_back_and_a_wrong_wiring_is_caught() {
    use craft_kernel::Job;
    use craft_sat::Budget;
    use sc_check::{CHK0001, CheckOpts};
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(200_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    };
    for sum_open in [false, true] {
        let ad = adder(false, !sum_open);
        let (db, _) = write_adder(&ad, adder_cover(&ad, sum_open)).unwrap();
        let snap = db.snapshot();
        sc_synth::check_netlist(&ad.ir, &snap.design, &opts, &Job::default())
            .unwrap_or_else(|d| panic!("sum_open {sum_open}: {d:#?}"));
    }
    // The carry of a full adder fed `a, b, a` is not the carry of `a + b + c`.
    let ad = adder(false, true);
    let mut cover = adder_cover(&ad, false);
    cover.gates[0].inputs[2] = ad.a;
    let (db, _) = write_adder(&ad, cover).unwrap();
    let snap = db.snapshot();
    let errs = sc_synth::check_netlist(&ad.ir, &snap.design, &opts, &Job::default())
        .expect_err("a wrong wiring passed");
    assert!(errs.iter().any(|d| *d.code() == CHK0001), "{errs:#?}");
}

/// The region of both gates of `e`: the nodes of the roots `c` and `s` over the leaves.
fn hand_region(e: &sc_synth::ModuleNets, c: Lit, s: Lit, leaves: [Lit; 2]) -> sc_synth::Region {
    let mut nodes = vec![c.node(), s.node()];
    nodes.sort();
    sc_synth::Region {
        gates: e.gates.clone(),
        nodes,
        leaves: leaves.to_vec(),
    }
}

/// `s = a ^ b`, `c = a & b` as one `ha_1`, both read by ports.
fn half_adder() -> (BitIr, BModuleId, Cover, [Lit; 4]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let c = ir.and(m, a, b, None).unwrap();
    let s = ir.xor(m, a, b, None).unwrap();
    ir.add_output(m, "c", 0, c).unwrap();
    ir.add_output(m, "s", 0, s).unwrap();
    let cover = Cover {
        gates: vec![group(cell("ha_1"), &[("COUT", c), ("SUM", s)], vec![a, b])],
        wires: Vec::new(),
        area: 0.0,
        flop_qn: Vec::new(),
        objective_passes: Vec::new(),
        timing: None,
    };
    (ir, m, cover, [a, b, c, s])
}

#[test]
fn a_splice_deletes_a_cell_with_two_outputs_once_and_keeps_the_table_right() {
    let (ir, m, cover, [a, b, c, s]) = half_adder();
    let mut db = new_db();
    let mut t = db.begin();
    let stats = write(&ir, &[(m, cover)], &SeqMap::default(), libs(), &mut t).unwrap();
    let _ = t.commit("map");
    let e = stats.lit_nets.module(m).unwrap().clone();
    assert_eq!(e.gates.len(), 2, "one row for each root");
    // The region of the sum alone is the whole cell: two rows, one instance.
    let region = hand_region(&e, c, s, [a, b]);
    assert_eq!(region.gates.len(), 2);
    // Replace it by an XOR and an AND.
    let rc = sc_synth::RegionCover {
        gates: vec![
            sc_synth::Gate::single(c, cell("and2_1"), vec![a, b]),
            sc_synth::Gate::single(s, cell("xor2_1"), vec![a, b]),
        ],
        wires: Vec::new(),
        feeds: Vec::new(),
        area: 0.0,
        timing: None,
    };
    let mut next = 1;
    let mut t = db.begin();
    let sp = sc_synth::splice(
        &ir,
        &mut t,
        libs(),
        match_lib().buffer(),
        &e,
        &region,
        &[c, s],
        &rc,
        &[],
        &mut next,
    )
    .unwrap();
    let _ = t.commit("splice");
    assert_eq!(
        sp.deleted.len(),
        1,
        "the cell is deleted once: {:?}",
        sp.deleted
    );
    assert_eq!(sp.created.len(), 2);
    assert_eq!(sp.nets.gates.len(), 2);
    assert_ne!(sp.nets.gates[0].1, sp.nets.gates[1].1);
    verify(&db, &ir, &SeqMap::default());
    let snap = db.snapshot();
    let names: BTreeSet<String> = instances(&snap.design).into_values().collect();
    assert_eq!(
        names,
        BTreeSet::from([
            "sky130_fd_sc_hd__and2_1".to_owned(),
            "sky130_fd_sc_hd__xor2_1".to_owned()
        ])
    );
}

#[test]
fn a_splice_can_place_a_cell_with_two_outputs() {
    // The same netlist with single gates, spliced back into one `ha_1`.
    let (ir, m, cover, [a, b, c, s]) = half_adder();
    let single = Cover {
        gates: vec![
            sc_synth::Gate::single(c, cell("and2_1"), vec![a, b]),
            sc_synth::Gate::single(s, cell("xor2_1"), vec![a, b]),
        ],
        wires: Vec::new(),
        area: 0.0,
        flop_qn: Vec::new(),
        objective_passes: Vec::new(),
        timing: None,
    };
    let mut db = new_db();
    let mut t = db.begin();
    let stats = write(&ir, &[(m, single)], &SeqMap::default(), libs(), &mut t).unwrap();
    let _ = t.commit("map");
    let e = stats.lit_nets.module(m).unwrap().clone();
    let region = hand_region(&e, c, s, [a, b]);
    let rc = sc_synth::RegionCover {
        gates: cover.gates.clone(),
        wires: Vec::new(),
        feeds: Vec::new(),
        area: 0.0,
        timing: None,
    };
    let mut next = 5;
    let mut t = db.begin();
    let sp = sc_synth::splice(
        &ir,
        &mut t,
        libs(),
        match_lib().buffer(),
        &e,
        &region,
        &[c, s],
        &rc,
        &[],
        &mut next,
    )
    .unwrap();
    let _ = t.commit("splice");
    assert_eq!((sp.deleted.len(), sp.created.len()), (2, 1));
    assert_eq!(sp.nets.gates.len(), 2);
    assert_eq!(sp.nets.gates[0].1, sp.nets.gates[1].1);
    verify(&db, &ir, &SeqMap::default());
}

// ---- copies of a gate ----------------------------------------------------------------------------

/// The adder cover with a second copy of the full adder; the AND gate reads the sum of copy 1,
/// the carry port reads copy 0.
fn copied_adder_cover(ad: &Adder) -> Cover {
    let mut c = adder_cover(ad, false);
    let fa = c.gates.iter().position(|g| g.partners.len() == 1).unwrap();
    let mut copy = c.gates[fa].clone();
    copy.copy = 1;
    c.gates.insert(fa + 1, copy);
    let and = c.gates.len() - 1;
    c.gates[and].input_copies = vec![1, 0];
    c
}

#[test]
fn two_copies_of_a_gate_write_two_nets_with_split_readers() {
    let ad = adder(true, false);
    let (db, stats) = write_adder(&ad, copied_adder_cover(&ad)).unwrap();
    verify(&db, &ad.ir, &SeqMap::default());
    let snap = db.snapshot();
    let d = &snap.design;
    let inst = instances(d);
    assert_eq!(inst["top/g0"], "sky130_fd_sc_hd__fa_1");
    assert_eq!(inst["top/g1"], "sky130_fd_sc_hd__fa_1");
    assert_eq!(inst["top/g2"], "sky130_fd_sc_hd__and2_1");
    assert_eq!(stats.gates, 3);
    let conn = connections(d);
    let at = |i: &str, pin: &str| conn[&(format!("top/{i}"), pin.to_owned())].clone();
    // Copy 0 drives the port and its own sum net; copy 1 drives nets of its own.
    assert_eq!(at("g0", "COUT"), "carry");
    assert_eq!(at("g0", "SUM"), "n0_SUM");
    assert_eq!(at("g1", "COUT"), "n1");
    assert_eq!(at("g1", "SUM"), "n1_SUM");
    // The readers are split: the AND gate reads copy 1.
    assert_eq!(at("g2", "A"), "n1_SUM");
    // The table names both copies, in copy order.
    let e = stats.lit_nets.module(ad.m).unwrap();
    assert!(e.has_copies());
    for l in [ad.s, ad.co] {
        let g = e.gates_of(l);
        assert_eq!(g.len(), 2, "{:?}", e.gates);
        assert_ne!(g[0].1, g[1].1);
        let n = e.nets_of(l);
        assert_eq!(n.len(), 2);
        assert_ne!(n[0].1, n[1].1);
        assert_eq!(e.net(l), Some(n[0].1), "net() is copy 0");
    }
    assert_eq!(e.units().1.len(), 3);
    // The Bit IR comparison proves the netlist, with the table as hints.
    let opts = sc_check::CheckOpts {
        sim_words: 4,
        budget: craft_sat::Budget::conflicts(200_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    };
    sc_synth::check_netlist_with(
        &ad.ir,
        d,
        Some(&stats.lit_nets),
        &opts,
        &craft_kernel::Job::default(),
        &|_, _| {},
    )
    .unwrap_or_else(|e| panic!("{e:#?}"));
}

#[test]
fn a_cover_without_copies_writes_the_same_table_as_before() {
    let ad = adder(true, false);
    let (_, stats) = write_adder(&ad, adder_cover(&ad, false)).unwrap();
    let e = stats.lit_nets.module(ad.m).unwrap();
    assert!(!e.has_copies());
    assert_eq!(e.gates.len(), 3);
    for w in e.nets.windows(2) {
        assert!(w[0].0.raw() < w[1].0.raw());
    }
}

#[test]
fn a_gate_that_reads_a_copy_nothing_drives_is_a_fault() {
    let ad = adder(true, false);
    let mut c = adder_cover(&ad, false);
    let and = c.gates.len() - 1;
    c.gates[and].input_copies = vec![1, 0];
    let e = write_adder(&ad, c).unwrap_err();
    assert_eq!(*e.code(), SYN0501, "{e:?}");
    assert!(e.message.contains("copy 1"), "{}", e.message);
}

#[test]
fn a_cover_with_a_copy_is_refused_by_a_splice() {
    let (ir, m, _cover, [a, b, c, s]) = half_adder();
    let single = Cover {
        gates: vec![
            sc_synth::Gate::single(c, cell("and2_1"), vec![a, b]),
            sc_synth::Gate::single(s, cell("xor2_1"), vec![a, b]),
        ],
        wires: Vec::new(),
        area: 0.0,
        flop_qn: Vec::new(),
        objective_passes: Vec::new(),
        timing: None,
    };
    let mut db = new_db();
    let mut t = db.begin();
    let stats = write(&ir, &[(m, single)], &SeqMap::default(), libs(), &mut t).unwrap();
    let _ = t.commit("map");
    let e = stats.lit_nets.module(m).unwrap().clone();
    let region = hand_region(&e, c, s, [a, b]);
    let mut copy = sc_synth::Gate::single(c, cell("and2_1"), vec![a, b]);
    copy.copy = 1;
    let rc = sc_synth::RegionCover {
        gates: vec![copy, sc_synth::Gate::single(s, cell("xor2_1"), vec![a, b])],
        wires: Vec::new(),
        feeds: Vec::new(),
        area: 0.0,
        timing: None,
    };
    let mut next = 5;
    let mut t = db.begin();
    let err = sc_synth::splice(
        &ir,
        &mut t,
        libs(),
        match_lib().buffer(),
        &e,
        &region,
        &[c, s],
        &rc,
        &[],
        &mut next,
    )
    .unwrap_err();
    assert_eq!(*err.code(), sc_synth::codes::SYN0416, "{err:?}");
    assert!(
        err.message.contains("copy of the gate of literal"),
        "{}",
        err.message
    );
}

#[test]
fn copies_that_are_not_numbered_from_zero_without_a_gap_are_refused() {
    let ad = adder(true, false);
    let bad = |f: &dyn Fn(&mut Cover)| {
        let mut c = copied_adder_cover(&ad);
        f(&mut c);
        let e = write_adder(&ad, c).unwrap_err();
        assert_eq!(*e.code(), sc_synth::codes::SYN0538, "{e:?}");
        e.message
    };
    // A gap: copies 0 and 2.
    let m = bad(&|c| c.gates[1].copy = 2);
    assert!(m.contains("copy 1 is missing"), "{m}");
    // A duplicate: copies 0 and 0.
    let m = bad(&|c| c.gates[1].copy = 0);
    assert!(m.contains("there twice"), "{m}");
    // The first copy is 1.
    let m = bad(&|c| c.gates[0].copy = 1);
    assert!(m.contains("copy 0 is missing"), "{m}");
}

#[test]
fn input_copies_of_another_length_than_the_inputs_are_refused() {
    let ad = adder(true, false);
    let mut c = copied_adder_cover(&ad);
    let and = c.gates.len() - 1;
    c.gates[and].input_copies = vec![1];
    let e = write_adder(&ad, c).unwrap_err();
    assert_eq!(*e.code(), sc_synth::codes::SYN0538, "{e:?}");
    assert!(
        e.message.contains("2 inputs and 1 input copies"),
        "{}",
        e.message
    );
    // The helper does not fall back to copy 0 for a short list.
    let g = sc_synth::Gate {
        input_copies: vec![1],
        ..sc_synth::Gate::single(ad.z.unwrap(), cell("and2_1"), vec![ad.s, ad.a])
    };
    assert_eq!((g.input_copy(0), g.input_copy(1)), (1, u16::MAX));
}

#[test]
fn a_gate_at_copy_0_of_a_source_is_refused_by_the_writer_with_its_message() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    ir.add_output(m, "o", 0, a).unwrap();
    ir.add_output(m, "p", 0, b).unwrap();
    let inv = libs().cell("sky130_fd_sc_hd__inv_1").unwrap();
    // A gate rooted at the input `a` that is copy 0: the input is copy 0 itself.
    let cover = sc_synth::Cover {
        gates: vec![sc_synth::Gate::single(a, inv, vec![b])],
        wires: Vec::new(),
        area: 0.0,
        flop_qn: Vec::new(),
        objective_passes: Vec::new(),
        timing: None,
    };
    let mut db = new_db();
    let mut t = db.begin();
    let err = sc_synth::write(
        &ir,
        &[(m, cover)],
        &sc_synth::SeqMap::default(),
        libs(),
        &mut t,
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "SYN0538");
    assert_eq!(
        err.message,
        format!(
            "module top: the gates of the source literal {} are copies [0]: copy 0 is the source itself, so its gates start at copy 1 and none is there twice",
            a.raw()
        )
    );
}

// ---- the complement output of a flop -----------------------------------------------------------

#[test]
fn the_complement_output_is_priced_against_the_cells_that_absorb_the_inversion() {
    // Four readers of `a_i & b_i & !q`. With the complement output (the area of an inverter
    // more than the flop) shared, four AND cells are the smaller cover (4 x and3 + 3.75 against
    // 4 x and3b); at a higher price the cells with an inverted input win.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let d = input(&mut ir, m, "d", 0);
    let q = dff(&mut ir, m, clk, d, "q");
    let a: Vec<Lit> = (0..4).map(|i| input(&mut ir, m, "a", i)).collect();
    let b: Vec<Lit> = (0..4).map(|i| input(&mut ir, m, "b", i)).collect();
    for i in 0..4 {
        let ab = ir.and(m, a[i], b[i], None).unwrap();
        let g = ir.and(m, ab, q.not(), None).unwrap();
        ir.add_output(m, "o", u32::try_from(i).unwrap(), g).unwrap();
    }
    let (inst, _, _) = gated_map(&ir, match_lib());
    let ms = masters(&inst);
    assert!(ms.contains(&"dfxbp_1"), "{ms:?}");
    assert!(
        !ms.iter().any(|m| m.contains("b_") || m.starts_with("inv")),
        "{ms:?}"
    );
}

/// A boundary buffer on a scope the tree of its module has is a row of the record; one on a scope
/// it does not have is `SYN0547`, never a row on the root.
#[test]
fn a_boundary_buffer_row_names_its_scope_or_the_write_fails() {
    let build = |scope: u32| {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        ir.set_module_scopes(m, 2).unwrap();
        ir.set_scope_tree(m, &[u32::MAX, 0], &["", "u1"]).unwrap();
        ir.set_scope_modules(m, &[Some("top"), Some("leaf")])
            .unwrap();
        let a = input(&mut ir, m, "a", 0);
        let buf = cell("buf_1");
        let (c, o) = ir
            .fixed_cell(
                m,
                buf,
                "u1/y$pin",
                &[(pin_index(buf, "A"), a)],
                &[pin_index(buf, "X")],
                None,
            )
            .unwrap();
        ir.set_cell_origin(c, 1).unwrap();
        ir.add_pin_cell(c, scope, "y", None, true);
        ir.add_output(m, "o", 0, o[0]).unwrap();
        ir
    };
    let (db, _) = mapped(&build(1));
    let snap = db.snapshot();
    let rec = snap
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .unwrap();
    assert_eq!(rec.buffers().len(), 1);
    assert_eq!(
        craft_db::hierarchy::scope_path(&snap.design, rec.buffers()[0].inst),
        Some("u1")
    );
    let ir = build(7);
    let (work, covers, seq) = pieces(&ir);
    let mut db = new_db();
    let mut t = db.begin();
    let e = sc_synth::write(&work, &covers, &seq, libs(), &mut t).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0547");
    assert!(
        e.message
            .contains("the boundary buffer u1/y$pin of module top names the scope 7"),
        "{}",
        e.message
    );
}

/// A flat body that carries the scope tree of its inline: the gates are named by the path of
/// the scope they come from, and the design holds a hierarchy record with the scopes (no
/// ports, pins or nets), so a later step sees the hierarchy the body came from.
#[test]
fn a_body_with_a_scope_tree_names_its_gates_by_scope_and_records_the_scopes() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 3).unwrap();
    ir.set_scope_tree(m, &[u32::MAX, 0, 1], &["", "u1", "v"])
        .unwrap();
    ir.set_scope_modules(m, &[Some("top"), Some("mid"), Some("leaf")])
        .unwrap();
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let c = input(&mut ir, m, "c", 0);
    let d = input(&mut ir, m, "d", 0);
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.xor(m, c, d, None).unwrap();
    ir.set_node_origin(x.node(), 1).unwrap();
    ir.set_node_origin(y.node(), 2).unwrap();
    ir.add_output(m, "x", 0, x).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    let (db, _) = mapped(&ir);
    let snap = db.snapshot();
    let d = &snap.design;
    let names: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| d.inst_name(i).into_owned())
        .collect();
    assert!(
        names.iter().any(|n| n.starts_with("u1/g"))
            && names.iter().any(|n| n.starts_with("u1/v/g")),
        "{names:?}"
    );
    let rec = d.ext::<craft_db::HierRecord>(&craft_db::HIER).unwrap();
    let tops = craft_db::TopScopes::of(d);
    let paths: Vec<&str> = tops.iter().map(|h| h.path).collect();
    assert_eq!(paths, ["", "u1", "u1/v"]);
    let parents: Vec<u32> = tops
        .iter()
        .map(|h| {
            if h.id.is_root() {
                u32::MAX
            } else {
                h.parent.raw()
            }
        })
        .collect();
    assert_eq!(parents, [u32::MAX, 0, 1]);
    // Each scope has the module it was an instance of, and the definition is that module.
    let modules: Vec<(&str, &str)> = tops.iter().map(|h| (h.module, h.def)).collect();
    assert_eq!(modules, [("top", "top"), ("mid", "mid"), ("leaf", "leaf")]);
    assert!(rec.validate().is_ok() && rec.validate_against(d).is_ok());
    // The top is kept; every scope the inline took out is dissolved.
    let states: Vec<_> = tops.iter().map(|h| h.state).collect();
    assert_eq!(
        states,
        [
            craft_db::hierarchy::ScopeState::Kept,
            craft_db::hierarchy::ScopeState::Dissolved,
            craft_db::hierarchy::ScopeState::Dissolved
        ]
    );
    // The record lists no boundary, so the hierarchy cannot be written back from it.
    let err = craft_db::unflatten(d).unwrap_err();
    let diag = Diagnostic::from(err);
    assert_eq!(*diag.code(), craft_db::error::DB0046, "{diag:?}");
    assert!(diag.message.contains("3 scopes"), "{}", diag.message);
    // A body with no scope tree has neither the names nor the record.
    let (db, _) = mapped(&and_design());
    assert!(
        db.snapshot()
            .design
            .ext::<craft_db::HierRecord>(&craft_db::HIER)
            .is_none()
    );
}

/// The scopes inside a module that stays are rows of the scope table that the module owns: the
/// instance `gen/u_leaf` of the module `blk` is the instance `u_leaf` in its scope `gen`, and a
/// flatten that expands the two instances of `blk` copies the scope under each of them (the
/// shape of a block with a dissolved scope).
#[test]
fn the_scopes_inside_a_module_are_written_and_a_flatten_copies_them() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let (a, b) = (input(&mut ir, leaf, "a", 0), input(&mut ir, leaf, "b", 0));
    let y = ir.and(leaf, a, b, None).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    let blk = ir.add_module("blk");
    ir.set_module_scopes(blk, 2).unwrap();
    ir.set_scope_tree(blk, &[u32::MAX, 0], &["", "gen"])
        .unwrap();
    ir.set_scope_modules(blk, &[Some("blk"), Some("inner")])
        .unwrap();
    let (p, q) = (input(&mut ir, blk, "p", 0), input(&mut ir, blk, "q", 0));
    let (inst, outs) = ir.inst(blk, leaf, "gen/u_leaf", &[p, q]).unwrap();
    ir.set_inst_origin(inst, 1).unwrap();
    let z = ir.and(blk, outs[0], p.not(), None).unwrap();
    ir.set_node_origin(z.node(), 1).unwrap();
    ir.add_output(blk, "z", 0, z).unwrap();
    let top = ir.add_module("top");
    let (a, b) = (input(&mut ir, top, "a", 0), input(&mut ir, top, "b", 0));
    for (k, name) in ["u1", "u2"].into_iter().enumerate() {
        let (_, outs) = ir.inst(top, blk, name, &[a, b]).unwrap();
        ir.add_output(top, "o", u32::try_from(k).unwrap(), outs[0])
            .unwrap();
    }
    let (mut db, _) = mapped(&ir);
    let d = db.snapshot().design;
    // One scope, owned by `blk`, with the module it was an instance of.
    assert_eq!(d.scopes.len(), 1);
    let gen_scope = craft_core::id::ScopeId::new(1);
    let blk_id = (0..d.modules.len())
        .find(|&m| d.name(*d.modules.name.get(m)) == "blk")
        .map(craft_core::id::ModuleId::new)
        .unwrap();
    assert_eq!(d.scopes.owner_of(gen_scope), Some(blk_id));
    assert_eq!(d.name(d.scopes.path_of(gen_scope).unwrap()), "gen");
    assert_eq!(
        d.scopes.state_of(gen_scope),
        craft_db::hierarchy::ScopeState::Dissolved
    );
    // The instance and the gate of the scope are in it, with local names.
    let in_gen: Vec<(String, String)> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i) && *d.insts.scope.get(i) == gen_scope)
        .map(|i| (d.inst_name(i).into_owned(), d.inst_local(i).to_owned()))
        .collect();
    assert!(
        in_gen.contains(&("gen/u_leaf".to_owned(), "u_leaf".to_owned())),
        "{in_gen:?}"
    );
    assert!(
        in_gen
            .iter()
            .any(|(f, l)| f.starts_with("gen/g") && !l.contains('/'))
    );
    // The top has no tree of its own, so there is no record; the flatten makes one.
    let mut t = db.begin();
    craft_db::flatten(&mut t).unwrap();
    let _ = t.commit("flatten");
    let d = db.snapshot().design;
    let paths: Vec<&str> = craft_db::TopScopes::of(&d).iter().map(|h| h.path).collect();
    // `u_leaf` is an instance too, and its expansion is a scope of the copy of `gen`.
    assert_eq!(
        paths,
        [
            "",
            "u1",
            "u1/gen",
            "u1/gen/u_leaf",
            "u2",
            "u2/gen",
            "u2/gen/u_leaf"
        ]
    );
    let names: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| d.inst_name(i).into_owned())
        .collect();
    for want in ["u1/gen/u_leaf/g0", "u2/gen/u_leaf/g0"] {
        assert!(names.iter().any(|n| n == want), "{want}: {names:?}");
    }
}

/// A port is at the level of its module, whatever its text looks like: a port `gen/x` is not
/// the net `x` of the scope `gen`. The flat name `gen/x` would be that of an object of the
/// scope, so the writer says so (`DB0228`) instead of putting the net in the scope.
#[test]
fn a_port_whose_text_reads_through_a_scope_is_not_put_in_it() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    ir.set_module_scopes(m, 2).unwrap();
    ir.set_scope_tree(m, &[u32::MAX, 0], &["", "gen"]).unwrap();
    ir.set_scope_modules(m, &[Some("m"), Some("inner")])
        .unwrap();
    let a = input(&mut ir, m, "gen/x", 0);
    let b = input(&mut ir, m, "b", 0);
    let y = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    let (work, covers, seq) = pieces(&ir);
    let mut db = new_db();
    let mut t = db.begin();
    let e = write(&work, &covers, &seq, libs(), &mut t).unwrap_err();
    assert_eq!(e.code().as_str(), "DB0228", "{e:?}");
    assert!(e.message.contains("gen/x"), "{}", e.message);
}

/// The record the map writes is about the scopes of the netlist it writes: rows that an earlier
/// flatten or map left (a port, a pin, a net, a sink) go, and the record passes the loader's checks.
#[test]
fn the_map_replaces_the_rows_of_an_old_record() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 2).unwrap();
    ir.set_scope_tree(m, &[u32::MAX, 0], &["", "gen"]).unwrap();
    ir.set_scope_modules(m, &[Some("top"), Some("inner")])
        .unwrap();
    let (a, b) = (input(&mut ir, m, "a", 0), input(&mut ir, m, "b", 0));
    let y = ir.and(m, a, b, None).unwrap();
    ir.set_node_origin(y.node(), 1).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    let (work, covers, seq) = pieces(&ir);
    let mut db = new_db();
    // A record with rows, as a flatten of an earlier design left it, and a block marker.
    let mut t = db.begin();
    let mut b = craft_db::hierarchy::TreeBuilder::default();
    let name = b.pool.id("p");
    b.ports.push(craft_db::hierarchy::HPort {
        inst: 0,
        name,
        bit: None,
        dir: 0,
        local: None,
    });
    let old = craft_db::HierRecord::default()
        .with_block("top")
        .with_tree(b.finish());
    t.set_extension(std::sync::Arc::new(old)).unwrap();
    let _ = t.commit("old record");
    let mut t = db.begin();
    write(&work, &covers, &seq, libs(), &mut t).unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    let snap = db.snapshot();
    let rec = craft_db::hierarchy::scoped(&snap.design).expect("the map writes a rooted record");
    assert!(
        rec.ports().is_empty() && rec.pins().is_empty() && rec.nets().is_empty(),
        "{rec:?}"
    );
    assert!(rec.sinks().is_empty() && rec.buffers().is_empty());
    // The markers stay.
    assert!(rec.is_block("top"));
    // And the record passes the checks of the checkpoint loader.
    rec.validate().unwrap();
    rec.validate_against(&snap.design).unwrap();
}

/// A body of four scopes (`u_a`, `u_a/inner`, `u_b` and the root) with many gates in each.
fn scoped_body() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 4).unwrap();
    ir.set_scope_tree(m, &[u32::MAX, 0, 1, 0], &["", "u_a", "inner", "u_b"])
        .unwrap();
    ir.set_scope_modules(
        m,
        &[Some("top"), Some("mod_a"), Some("mod_in"), Some("mod_b")],
    )
    .unwrap();
    let ins: Vec<Lit> = (0..48).map(|i| input(&mut ir, m, "i", i)).collect();
    for scope in 0..4_u32 {
        let mut acc = ins[scope as usize];
        for (k, &x) in ins.iter().enumerate().skip(4) {
            let step = k + scope as usize;
            acc = match step % 3 {
                0 => ir.xor(m, acc, x, None).unwrap(),
                1 => ir.and(m, acc, x.not(), None).unwrap(),
                _ => ir.and(m, acc.not(), x, None).unwrap(),
            };
            ir.set_node_origin(acc.node(), scope).unwrap();
        }
        ir.add_output(m, "o", scope, acc).unwrap();
    }
    ir
}

/// The origin decides the name of a gate, so the names are part of what must not depend on the
/// thread count: the netlist text and the record are the same in pools of 1, 2, 8 and 16.
#[test]
fn the_names_of_a_scoped_body_are_the_same_at_any_thread_count() {
    let ir = scoped_body();
    let run = || {
        let mut db = new_db();
        let mut t = db.begin();
        map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t).unwrap();
        let _ = t.commit("map");
        let snap = db.snapshot();
        let d = &snap.design;
        let names: Vec<String> = (0..d.insts.len())
            .filter(|&i| *d.insts.alive.get(i))
            .map(|i| d.inst_name(i).into_owned())
            .collect();
        let rec = d.ext::<craft_db::HierRecord>(&craft_db::HIER).unwrap();
        let _ = rec;
        let paths: Vec<String> = craft_db::TopScopes::of(d)
            .iter()
            .map(|h| h.path.to_owned())
            .collect();
        (verilog_of(d), names, paths)
    };
    let first = craft_kernel::determinism_check(run);
    for scope in ["u_a/g", "u_a/inner/g", "u_b/g"] {
        assert!(
            first.1.iter().any(|n| n.starts_with(scope)),
            "{scope}: {:?}",
            first.1
        );
    }
    assert!(
        first.1.iter().any(|n| !n.contains('/')),
        "root gates are bare"
    );
    assert_eq!(first.2, ["", "u_a", "u_a/inner", "u_b"]);
    for threads in [1, 2, 8, 16] {
        assert_eq!(
            craft_kernel::pool(threads).unwrap().install(run),
            first,
            "{threads} threads"
        );
    }
}

#[test]
fn vector_register_clashes_add_underscore_after_reg_before_selectors() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = input(&mut ir, m, "clk", 0);
    let e = input(&mut ir, m, "e", 0);
    let d0 = input(&mut ir, m, "d", 0);
    let d1 = input(&mut ir, m, "d", 1);
    let s0 = dff(&mut ir, m, clk, d0, "state[0]");
    let s1 = dff(&mut ir, m, clk, d1, "state[1]");
    let x0 = ir.xor(m, d0, e, None).unwrap();
    let x1 = ir.xor(m, d1, e, None).unwrap();
    let sr0 = dff(&mut ir, m, clk, x0, "state_reg[0]");
    let sr1 = dff(&mut ir, m, clk, x1, "state_reg[1]");
    let q_0 = dff(&mut ir, m, clk, d0, "q[0]");
    let q_0_u = dff(&mut ir, m, clk, x0, "q_[0]");
    let q_0_r = dff(&mut ir, m, clk, d1, "q_reg[0]");
    let (_, fixed_out) = ir
        .fixed_cell(
            m,
            cell("dfxtp_1"),
            "u_reg[0]",
            &[
                (pin_index(cell("dfxtp_1"), "CLK"), clk),
                (pin_index(cell("dfxtp_1"), "D"), d0),
            ],
            &[pin_index(cell("dfxtp_1"), "Q")],
            None,
        )
        .unwrap();
    let u0 = dff(&mut ir, m, clk, d1, "u[0]");
    for (name, bit, lit) in [
        ("q1", 0, ir.and(m, s0, e, None).unwrap()),
        ("q1", 1, ir.and(m, s1, e, None).unwrap()),
        ("q2", 0, ir.and(m, sr0, e, None).unwrap()),
        ("q2", 1, ir.and(m, sr1, e, None).unwrap()),
        ("qo", 0, ir.and(m, q_0, q_0_u, None).unwrap()),
        ("qo", 1, ir.and(m, q_0_r, e, None).unwrap()),
        ("uo", 0, ir.and(m, fixed_out[0], u0, None).unwrap()),
    ] {
        ir.add_output(m, name, bit, lit).unwrap();
    }
    let (db, _) = mapped(&ir);
    let snap = db.snapshot();
    let names = instance_names(&snap.design);
    for want in [
        "state_reg_[0]",
        "state_reg_[1]",
        "state_reg_reg[0]",
        "state_reg_reg[1]",
        "q_reg_[0]",
        "q__reg[0]",
        "q_reg_reg[0]",
        "u_reg[0]",
        "u_reg_[0]",
    ] {
        assert!(names.contains(want), "missing {want} in {names:?}");
    }
    assert!(!names.contains("state_reg[0]_"), "{names:?}");
    assert!(!names.contains("q_reg[0]_"), "{names:?}");
    assert!(!names.contains("u_reg[0]_"), "{names:?}");
}

/// The record of the stage `map` and the one of `design.flatten` are made by one constructor:
/// for the same instance tree (`top`, `u1` of `mid`, `u1/v` of `leaf`) they have the same
/// rows (paths, names, parents, modules, definitions, order). They differ in the state only
/// where the producers differ: `design.flatten` keeps the border of every scope it expands,
/// the inlined body has none.
#[test]
fn the_map_and_the_flatten_write_the_same_tree_through_one_constructor() {
    use craft_db::hierarchy::ScopeState::{Dissolved, Kept};
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 3).unwrap();
    ir.set_scope_tree(m, &[u32::MAX, 0, 1], &["", "u1", "v"])
        .unwrap();
    ir.set_scope_modules(m, &[Some("top"), Some("mid"), Some("leaf")])
        .unwrap();
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let x = ir.and(m, a, b, None).unwrap();
    ir.set_node_origin(x.node(), 2).unwrap();
    ir.add_output(m, "x", 0, x).unwrap();
    let (db, _) = mapped(&ir);
    let mapped_snap = db.snapshot();
    let from_map = mapped_snap
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .unwrap();

    let mut hier = craft_db::Db::new();
    let mut t = hier.begin();
    let leaf = t.add_module("leaf");
    let mid = t.add_module("mid");
    let top = t.add_module("top");
    t.add_inst(
        craft_db::ROOT_SCOPE,
        "v",
        mid,
        craft_db::MasterRef::Module(leaf),
    )
    .unwrap();
    t.add_inst(
        craft_db::ROOT_SCOPE,
        "u1",
        top,
        craft_db::MasterRef::Module(mid),
    )
    .unwrap();
    t.set_top(Some(top)).unwrap();
    craft_db::flatten(&mut t).unwrap();
    let _ = t.commit("design");
    let flat_snap = hier.snapshot();
    let from_flatten = flat_snap
        .design
        .ext::<craft_db::HierRecord>(&craft_db::HIER)
        .unwrap();

    let rows = |d: &craft_db::Design| -> Vec<(String, String, u32, String, String, u32, u32)> {
        craft_db::TopScopes::of(d)
            .iter()
            .map(|h| {
                (
                    h.path.to_owned(),
                    h.name.to_owned(),
                    if h.id.is_root() {
                        u32::MAX
                    } else {
                        h.parent.raw()
                    },
                    h.module.to_owned(),
                    h.def.to_owned(),
                    h.before_cells,
                    h.seq,
                )
            })
            .collect()
    };
    let _ = (from_map, from_flatten);
    assert_eq!(rows(&mapped_snap.design), rows(&flat_snap.design));
    let states = |d: &craft_db::Design| -> Vec<craft_db::hierarchy::ScopeState> {
        craft_db::TopScopes::of(d).iter().map(|h| h.state).collect()
    };
    assert_eq!(states(&mapped_snap.design), [Kept, Dissolved, Dissolved]);
    assert_eq!(states(&flat_snap.design), [Kept, Kept, Kept]);
}
