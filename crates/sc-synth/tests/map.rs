//! The mapped netlist: names, pins by master index, the round trip through Verilog and
//! determinism.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "tests; the fixture is one long design"
)]

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, DffSpec, Lit};
use sc_core::id::LibCellId;
use sc_core::names::NameLookup;
use sc_db::{Db, Design, LibSet, LoadedLib, MasterRef};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::codes::{SYN0501, SYN0502, SYN0504, SYN0505};
use sc_synth::{
    Cover, DontUse, MapOpts, MatchLib, NetlistStats, SeqMap, cover_demands, enumerate_priced,
    map_design, map_seq, reg_name, write,
};

// ---- the library -------------------------------------------------------------------------------

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn libs() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = sc_io::testdata::sky130_hd();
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

fn match_lib() -> &'static MatchLib {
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
fn design() -> BitIr {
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
fn and_design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let and = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, and).unwrap();
    ir.add_output(m, "p", 0, and.not()).unwrap();
    ir
}

fn new_db() -> Db {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs().clone()).unwrap();
    let _ = t.commit("libs");
    db
}

/// Maps `ir` into a fresh database.
fn mapped(ir: &BitIr) -> (Db, sc_synth::Mapped) {
    let mut db = new_db();
    let mut t = db.begin();
    let out =
        map_design(ir, match_lib(), libs(), &MapOpts::default(), &mut t).unwrap_or_else(|d| {
            panic!("{d:#?}");
        });
    let _ = t.commit("map");
    (db, out)
}

// ---- reading the design back -------------------------------------------------------------------

fn module_name(d: &Design, id: sc_core::id::ModuleId) -> String {
    d.name(*d.modules.name.get(id.raw())).to_owned()
}

fn net_text(d: &Design, n: sc_core::id::NetId) -> String {
    let name = d.name(*d.nets.name.get(n.raw()));
    match d.nets.bit_of(n) {
        Some(b) => format!("{name}[{b}]"),
        None => name.to_owned(),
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
        let name = d.name(*d.insts.name.get(inst.raw()));
        let port = d.name(*d.pins.port.get(p));
        let pin = d
            .pins
            .bit_of(sc_core::id::PinId::new(p))
            .map_or(port.to_owned(), |b| format!("{port}[{b}]"));
        let net = d.pins.net.get(p).map_or("-".to_owned(), |n| net_text(d, n));
        out.insert((format!("{m}/{name}"), pin), net);
    }
    out
}

/// The instances: `module/instance` to the master name.
fn instances(d: &Design) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for i in 0..d.insts.name.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        let m = module_name(d, *d.insts.parent.get(i));
        let name = d.name(*d.insts.name.get(i));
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
        assert_eq!(reg_name(from), to, "{from}");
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
    // The net of a register is its element name, scalar.
    let nets: Vec<String> = (0..snap.design.nets.len())
        .filter(|&i| *snap.design.nets.alive.get(i))
        .map(|i| net_text(&snap.design, sc_core::id::NetId::new(i)))
        .collect();
    for n in ["q[5]", "mem[3][5]", "g[1].c[3]", "r", "lat"] {
        assert!(nets.contains(&n.to_owned()), "{n} in {nets:?}");
    }
}

#[test]
fn gates_ports_and_constants() {
    let (db, out) = mapped(&and_design());
    let snap = db.snapshot();
    let d = &snap.design;
    let inst = instances(d);
    // One AND and one inverter (or one NAND and one inverter), named in cover order.
    assert_eq!(inst.len(), 2, "{inst:?}");
    assert!(inst.contains_key("top/g0") && inst.contains_key("top/g1"));
    assert_eq!(out.stats.gates, 2);
    assert_eq!(out.stats.cells(), 2);
    // The net of a gate that a port reads is named after the port, and the second port
    // is on the same net through its own name.
    let conn = connections(d);
    let nets: Vec<&String> = conn.values().collect();
    assert!(nets.iter().any(|n| *n == "o"), "{conn:?}");
    assert!(nets.iter().any(|n| *n == "p"), "{conn:?}");
    assert_eq!(d.top.map(|t| module_name(d, t)), Some("top".to_owned()));
    // Every port is connected.
    for p in 0..d.ports.net.len() {
        let id = sc_core::id::PortId::new(p);
        assert!(d.ports.net_of(id).is_some(), "port {p} is unconnected");
    }
    assert!(out.stats.area_um2 > 0.0);
    assert_eq!(out.stats.seq_area_um2, 0.0);
}

#[test]
fn constants_are_constant_nets() {
    let (db, _) = mapped(&design());
    let snap = db.snapshot();
    let d = &snap.design;
    let one = (0..d.nets.len())
        .filter(|&i| *d.nets.alive.get(i))
        .map(sc_core::id::NetId::new)
        .find(|&n| d.nets.constant_of(n) == Some(true))
        .expect("a constant 1 net");
    assert_eq!(net_text(d, one), "<const1>");
    // The port `one` is on it, and no tie cell was placed.
    let port = (0..d.ports.net.len())
        .map(sc_core::id::PortId::new)
        .find(|&p| d.name(*d.ports.name.get(p.raw())) == "one")
        .unwrap();
    assert_eq!(d.ports.net_of(port), Some(one));
    assert!(
        instances(d)
            .values()
            .all(|m| !m.contains("conb") && !m.contains("tie"))
    );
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
    assert_eq!(at("top/u_leaf", "y"), "u_leaf_y");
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
    assert_eq!(module_name(d, sc_core::id::ModuleId::new(0)), "leaf");
}

#[test]
fn region_tags_reach_the_instances() {
    let mut db = new_db();
    let mut t = db.begin();
    let region = t.add_dp_region("dp0");
    let _ = t.commit("regions");
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = input(&mut ir, m, "a", 0);
    let b = input(&mut ir, m, "b", 0);
    let and = ir.and(m, a, b, Some(region)).unwrap();
    ir.add_output(m, "o", 0, and).unwrap();
    let mut t = db.begin();
    map_design(&ir, match_lib(), libs(), &MapOpts::default(), &mut t).unwrap();
    let _ = t.commit("map");
    let snap = db.snapshot();
    let d = &snap.design;
    let tagged: Vec<_> = (0..d.insts.name.len())
        .filter(|&i| d.insts.dp_region_of(sc_core::id::InstId::new(i)) == Some(region))
        .collect();
    assert_eq!(tagged.len(), 1);
}

fn verilog_of(d: &Design) -> String {
    sc_io::verilog::write(d).unwrap()
}

#[test]
fn map_then_write_verilog_then_read_round_trips() {
    let (db, out) = mapped(&design());
    let text = verilog_of(&db.snapshot().design);
    assert!(text.contains("q_reg[5]"), "{text}");
    let (netlist, _) = sc_io::verilog::read(text.as_bytes(), "mapped.v").unwrap();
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
    let (netlist2, _) = sc_io::verilog::read(text2.as_bytes(), "mapped.v").unwrap();
    let mut again = new_db();
    let mut t = again.begin();
    sc_io::verilog::load(&[netlist2], Some("top"), &mut t).unwrap();
    let _ = t.commit("read");
    assert_eq!(verilog_of(&again.snapshot().design), text2);
    // A pin that was on `en` is still on `en`.
    let conn = connections(&snap_back.design);
    assert_eq!(conn[&("top/u_icg".to_owned(), "GATE".to_owned())], "en");
}

#[test]
fn map_is_deterministic() {
    let ir = design();
    let run = || {
        let (db, out) = mapped(&ir);
        (
            verilog_of(&db.snapshot().design),
            out.stats.clone(),
            out.notes
                .iter()
                .map(|n| n.message.clone())
                .collect::<Vec<_>>(),
        )
    };
    let first = sc_kernel::determinism_check(run);
    for threads in [1, 8, 16] {
        let again = sc_kernel::pool(threads).unwrap().install(run);
        assert_eq!(again, first, "{threads} threads");
    }
}

// ---- the writer's own checks --------------------------------------------------------------------

/// The pieces of a mapping of module `top` of `ir`, so a test can break one.
fn pieces(ir: &BitIr) -> (BitIr, Vec<(BModuleId, Cover)>, SeqMap) {
    let mut work = ir.clone();
    let mut covers = Vec::new();
    let mut merged = SeqMap::default();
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
fn a_cover_with_a_wrong_input_count_is_syn0504() {
    let (work, mut covers, seq) = pieces(&and_design());
    covers[0].1.gates[0].inputs.pop();
    let mut db = new_db();
    let err = write_into(&work, &covers, &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0504);
    assert!(err.message.contains("input pins"), "{}", err.message);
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
fn an_element_without_a_binding_is_syn0504() {
    let (work, covers, mut seq) = pieces(&design());
    seq.bindings.pop();
    let mut db = new_db();
    let err = write_into(&work, &covers, &seq, &mut db).unwrap_err();
    assert_eq!(err.code(), SYN0504);
    assert!(err.message.contains("has no binding"), "{}", err.message);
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
    assert_eq!(errs[0].code(), sc_bit::BIT0002);
    let d = t.design();
    assert!(
        (0..d.modules.len()).all(|i| !*d.modules.alive.get(i)),
        "nothing was written"
    );
}
