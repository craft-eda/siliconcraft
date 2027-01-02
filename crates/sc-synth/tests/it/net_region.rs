//! Regions read from the netlist as it is now: the gates of a flattened module, their growth,
//! the read of a region from Liberty functions, the remap of a region and its self-check.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "tests; the fixtures are long and the literals are named as in the formulas"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_bit::{BitIr, Lit, NodeKind};
use craft_core::id::{InstId, ModuleId, NetId};
use craft_core::names::NameLookup;
use craft_db::{Db, Design, MasterRef};
use craft_sat::Budget;
use sc_check::CheckOpts;
use sc_synth::codes::{SYN0428, SYN0429, SYN0431, SYN0432, SYN0433};
use sc_synth::fs_of_ps;
use sc_synth::net_region::{
    FixedCells, LeftOut, NetRegion, NetView, check_region, design_gates, grow, import_after,
    import_region, import_region_with, left_out, region_gates, split_by_cost,
};
use sc_synth::{
    CellLine, CutRank, DontUse, MapOpts, MatchLib, ModuleTimes, RegionCover, RegionRun, Relax,
    cover_region, is_buffer, map_design, next_names, splice,
};

use crate::common::fixture::{cell, libs, match_lib, new_db};

fn none() -> FixedCells {
    FixedCells::default()
}

/// `leaf`: `y = !(a & b) ^ c`; `top` instantiates it twice, on its own inputs.
fn two_leaves() -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let c = ir.add_input(leaf, "c", 0).unwrap();
    let ab = ir.and(leaf, a, b, None).unwrap();
    let y = ir.xor(leaf, ab.not(), c, None).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    let top = ir.add_module("top");
    let mut outs = Vec::new();
    for (k, name) in ["u1", "u2"].into_iter().enumerate() {
        let ins: Vec<Lit> = ["a", "b", "c"]
            .iter()
            .map(|p| ir.add_input(top, &format!("{p}{}", k + 1), 0).unwrap())
            .collect();
        let (_, o) = ir.inst(top, leaf, name, &ins).unwrap();
        outs.push(o[0]);
    }
    ir.add_output(top, "o1", 0, outs[0]).unwrap();
    ir.add_output(top, "o2", 0, outs[1]).unwrap();
    ir
}

fn mapped(ir: &BitIr, opts: &MapOpts) -> Db {
    let mut db = new_db();
    let mut t = db.begin();
    map_design(ir, match_lib(), libs(), opts, &mut t).unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

/// The mapped `two_leaves`, flattened into `top`.
fn flat() -> Db {
    let mut db = mapped(&two_leaves(), &MapOpts::default());
    let mut t = db.begin();
    craft_db::flatten(&mut t).unwrap();
    let _ = t.commit("flatten");
    db
}

fn top(d: &Design) -> ModuleId {
    d.top.unwrap()
}

fn inst_name(d: &Design, i: InstId) -> String {
    d.inst_name(i).into_owned()
}

fn master_name(d: &Design, i: InstId) -> String {
    let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
        panic!("not a cell")
    };
    d.libs.as_deref().unwrap().master(c).name.clone()
}

fn net_name(d: &Design, n: NetId) -> String {
    d.net_name(n).into_owned()
}

/// The gate that drives the net read by the output port `port`.
fn driver_of_port(d: &Design, port: &str) -> InstId {
    let p = (0..d.ports.len())
        .find(|&p| d.name(*d.ports.name.get(p)) == port)
        .unwrap();
    let net = d.ports.net_of(craft_core::id::PortId::new(p)).unwrap();
    let gates = region_gates(d, top(d), &none()).unwrap();
    gates
        .iter()
        .find(|g| g.outputs.contains(&net))
        .unwrap_or_else(|| panic!("no gate drives {port}"))
        .inst
}

fn opts() -> CheckOpts {
    CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(1000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 11,
    }
}

// ---- B1: the gates and their growth -------------------------------------------------------

#[test]
fn region_gates_of_a_flat_netlist_are_the_mapper_cells_by_leaf_name() {
    let before = mapped(&two_leaves(), &MapOpts::default());
    let bd = before.snapshot();
    let leaf = (0..bd.design.modules.len())
        .map(ModuleId::new)
        .find(|&m| d_name(&bd.design, m) == "leaf")
        .unwrap();
    let per_leaf = region_gates(&bd.design, leaf, &none()).unwrap().len();
    assert!(per_leaf >= 2, "the leaf is mapped to gates");
    let db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    assert_eq!(gates.len(), 2 * per_leaf);
    for g in &gates {
        let n = inst_name(d, g.inst);
        assert!(
            n.starts_with("u1/g") || n.starts_with("u2/g"),
            "{n} is named by its path and `g<k>`"
        );
        assert_ne!(g.outputs.len(), 0);
    }
    assert!(gates.windows(2).all(|w| w[0].inst < w[1].inst), "ascending");
    // The same gates through the one pass over all modules.
    let all = design_gates(d, &none()).unwrap();
    assert_eq!(all.len(), 1);
    assert_eq!(all[0].0, top(d));
    assert_eq!(all[0].1, gates);
}

fn d_name(d: &Design, m: ModuleId) -> String {
    d.name(*d.modules.name.get(m.raw())).to_owned()
}

/// Adds a buffer on the output net of `g` (its readers stay on the old net) and a cell that the
/// RTL instantiates, named `u_keep`, and a cell the RTL instantiates under the name `g99`.
fn add_non_gates(db: &mut Db, g: InstId) -> (InstId, InstId, InstId) {
    let snap = db.snapshot();
    let d = &snap.design;
    let net = region_gates(d, top(d), &none())
        .unwrap()
        .iter()
        .find(|x| x.inst == g)
        .unwrap()
        .outputs[0];
    let mut t = db.begin();
    let m = top(d);
    let out = t.add_net(craft_db::ROOT_SCOPE, "buf_out", m).unwrap();
    let buf = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "buf0",
            m,
            MasterRef::LibCell(cell("buf_1")),
        )
        .unwrap();
    for (pin, n) in [("A", net), ("X", out)] {
        let p = t.add_pin(buf, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let mut keep = Vec::new();
    for name in ["u_keep", "g99"] {
        let o = t
            .add_net(craft_db::ROOT_SCOPE, &format!("{name}_o"), m)
            .unwrap();
        let i = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                name,
                m,
                MasterRef::LibCell(cell("and2_1")),
            )
            .unwrap();
        for (pin, n) in [("A", net), ("B", net), ("X", o)] {
            let p = t.add_pin(i, pin).unwrap();
            t.connect(p, Some(n)).unwrap();
        }
        keep.push(i);
    }
    let _ = t.commit("extras");
    (buf, keep[0], keep[1])
}

#[test]
fn a_buffer_and_a_cell_not_named_as_a_gate_are_not_region_gates() {
    let mut db = flat();
    let snap = db.snapshot();
    let g = driver_of_port(&snap.design, "o1");
    let (buf, keep, g99) = add_non_gates(&mut db, g);
    let snap = db.snapshot();
    let d = &snap.design;
    let insts: BTreeSet<u32> = region_gates(d, top(d), &none())
        .unwrap()
        .iter()
        .map(|x| x.inst.raw())
        .collect();
    assert!(!insts.contains(&buf.raw()), "a buffer is a leaf");
    assert!(!insts.contains(&keep.raw()), "u_keep is not named g<k>");
    // `g99` looks like a gate by its name; the RTL instantiated it, so the caller says so.
    assert!(insts.contains(&g99.raw()), "by its name alone it is a gate");
    let mut fixed = FixedCells::default();
    fixed.insert_exact("g99");
    let insts: BTreeSet<u32> = region_gates(d, top(d), &fixed)
        .unwrap()
        .iter()
        .map(|x| x.inst.raw())
        .collect();
    assert!(
        !insts.contains(&g99.raw()),
        "an RTL cell named g<k> is not a region gate"
    );
}

/// The mark decides, not the name: a cell the mapper marks keep (the buffer of a pin that a
/// constraint names) is no gate of a region, even when its name and function are those of one.
#[test]
fn a_cell_marked_keep_is_no_region_gate_whatever_it_is_called() {
    let mut db = flat();
    let snap = db.snapshot();
    let g = driver_of_port(&snap.design, "o1");
    let (_, _, g99) = add_non_gates(&mut db, g);
    let gates = |db: &Db| -> BTreeSet<u32> {
        let snap = db.snapshot();
        let d = &snap.design;
        region_gates(d, top(d), &none())
            .unwrap()
            .iter()
            .map(|x| x.inst.raw())
            .collect()
    };
    assert!(
        gates(&db).contains(&g99.raw()),
        "a gate by name and function"
    );
    let mut t = db.begin();
    t.set_inst_keep(g99, true).unwrap();
    let _ = t.commit("keep");
    assert!(
        !gates(&db).contains(&g99.raw()),
        "the keep mark takes it out of the regions"
    );
}

/// A gate is known by what it is under `FixedCells::with_any_name`: `u_keep` and `g99` are the
/// same cell on the same nets, one under the name of another writer. By name only `g99` is a
/// gate; by kind both are, and their regions read the same. A buffer stays a leaf, and the
/// cells that stay on purpose (the RTL instantiates them, the keep mark) are counted.
#[test]
fn with_any_name_a_cell_is_a_gate_by_what_it_is_and_the_cells_left_out_are_counted() {
    let mut db = flat();
    let snap = db.snapshot();
    let g = driver_of_port(&snap.design, "o1");
    let (buf, other, g99) = add_non_gates(&mut db, g);
    let by_kind = none().with_any_name(true);
    let gates = |db: &Db, fixed: &FixedCells| -> BTreeSet<u32> {
        let snap = db.snapshot();
        let d = &snap.design;
        region_gates(d, top(d), fixed)
            .unwrap()
            .iter()
            .map(|x| x.inst.raw())
            .collect()
    };
    let named = gates(&db, &none());
    assert!(named.contains(&g99.raw()) && !named.contains(&other.raw()));
    let mut want = named.clone();
    want.insert(other.raw());
    assert_eq!(gates(&db, &by_kind), want, "the cell of another name too");
    assert!(!want.contains(&buf.raw()), "a buffer is still a leaf");
    {
        let snap = db.snapshot();
        let d = &snap.design;
        let view = NetView::new(d);
        let ours = import_region_with(d, &view, top(d), &[g99], &by_kind.rule()).unwrap();
        let theirs = import_region_with(d, &view, top(d), &[other], &by_kind.rule()).unwrap();
        assert_eq!(ours.region.gates.len(), theirs.region.gates.len());
        assert_eq!(ours.leaf_nets, theirs.leaf_nets, "the same leaves");
        // The rule by name refuses the same instance, and says that the name is why.
        let e = import_region_with(d, &view, top(d), &[other], &none().rule())
            .err()
            .unwrap();
        assert_eq!(e.code().as_str(), SYN0428.as_str());
        assert!(
            e.message.contains("its name `u_keep` is not `g<k>`"),
            "{}",
            e.message
        );
        assert_eq!(left_out(d, &by_kind).unwrap(), LeftOut::default());
    }
    // A cell the RTL instantiates stays, under any name, and is counted.
    let mut fixed = FixedCells::default();
    fixed.insert_exact("u_keep");
    let fixed = fixed.with_any_name(true);
    assert_eq!(gates(&db, &fixed), named);
    let count = |db: &Db, fixed: &FixedCells| {
        let snap = db.snapshot();
        left_out(&snap.design, fixed).unwrap()
    };
    let rtl_only = LeftOut {
        rtl: 1,
        ..LeftOut::default()
    };
    assert_eq!(count(&db, &fixed), rtl_only);
    // The keep mark too.
    let mut t = db.begin();
    t.set_inst_keep(g99, true).unwrap();
    let _ = t.commit("keep");
    let both = LeftOut {
        kept: 1,
        rtl: 1,
        ..LeftOut::default()
    };
    assert_eq!(count(&db, &fixed), both);
    assert_eq!(both.total(), 2);
    assert!(!gates(&db, &fixed).contains(&g99.raw()));
    // A cell of another writer with an input that is not connected is no gate by kind, and is
    // counted: a region with it could not be read (`SYN0515`).
    let open = {
        let snap = db.snapshot();
        let d = &snap.design;
        let (m, a) = (top(d), net_by_name(d, "u_keep_o"));
        let mut t = db.begin();
        let o = t.add_net(craft_db::ROOT_SCOPE, "u_open_o", m).unwrap();
        let i = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "u_open",
                m,
                MasterRef::LibCell(cell("and2_1")),
            )
            .unwrap();
        for (pin, n) in [("A", Some(a)), ("B", None), ("X", Some(o))] {
            let p = t.add_pin(i, pin).unwrap();
            if n.is_some() {
                t.connect(p, n).unwrap();
            }
        }
        let _ = t.commit("open");
        i
    };
    assert!(!gates(&db, &fixed).contains(&open.raw()));
    let three = LeftOut { open: 1, ..both };
    assert_eq!(count(&db, &fixed), three);
}

/// The gates that drive the input nets of `g`, by an independent walk of the pins.
fn fanin_gates(d: &Design, g: InstId) -> BTreeSet<u32> {
    let all = region_gates(d, top(d), &none()).unwrap();
    let MasterRef::LibCell(c) = *d.insts.master.get(g.raw()) else {
        panic!()
    };
    let m = d.libs.as_deref().unwrap().master(c);
    let mut out = BTreeSet::new();
    for p in d.pins_of(g) {
        let name = d.name(*d.pins.port.get(p.raw()));
        let dir = m.pins.iter().find(|q| q.name == name).unwrap().direction;
        if dir != craft_db::library::PinDirection::Input {
            continue;
        }
        let n = d.pins.net.get(p.raw()).unwrap();
        for x in &all {
            if x.outputs.contains(&n) {
                out.insert(x.inst.raw());
            }
        }
    }
    out
}

#[test]
fn growth_takes_halo_levels_of_fanin_gates() {
    let db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let seed = driver_of_port(d, "o1");
    let r0 = grow(d, &gates, &[seed], 0);
    assert_eq!(r0, vec![vec![seed]]);
    let r1 = grow(d, &gates, &[seed], 1);
    let mut want = fanin_gates(d, seed);
    assert!(!want.is_empty(), "the xor reads a gate");
    want.insert(seed.raw());
    assert_eq!(r1.len(), 1);
    let got: BTreeSet<u32> = r1[0].iter().map(|i| i.raw()).collect();
    assert_eq!(got, want);
    assert!(r1[0].windows(2).all(|w| w[0] < w[1]));
    for i in &r1[0] {
        assert!(
            inst_name(d, *i).starts_with("u1/"),
            "the other leaf is not reached"
        );
    }
}

/// One full adder, `s = a ^ b ^ c` and `co = maj(a, b, c)`, and a gate that reads `s`.
fn adder_design() -> Db {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let e = ir.add_input(m, "e", 0).unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    let s = ir.xor(m, x, c, None).unwrap();
    let ab = ir.and(m, a, b, None).unwrap();
    let ac = ir.and(m, a, c, None).unwrap();
    let bc = ir.and(m, b, c, None).unwrap();
    let t = ir.and(m, ab.not(), ac.not(), None).unwrap();
    let co = ir.and(m, t, bc.not(), None).unwrap().not();
    let z = ir.and(m, s, e, None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    ir.add_output(m, "co", 0, co).unwrap();
    mapped(&ir, &MapOpts::default())
}

#[test]
fn growth_takes_a_cell_with_two_outputs_whole() {
    let db = adder_design();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let adder = gates
        .iter()
        .find(|g| g.outputs.len() == 2)
        .expect("a cell with two outputs");
    let z = driver_of_port(d, "z");
    assert_ne!(z, adder.inst);
    // Seeded at the gate that reads one output, one level takes the whole cell once.
    let r = grow(d, &gates, &[z], 1);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].iter().filter(|i| **i == adder.inst).count(), 1);
    // Both output nets of the cell are roots of the region; the one the port reads is an output.
    let view = NetView::new(d);
    let nr = import_region(d, &view, top(d), &r[0]).unwrap();
    let rows: Vec<_> = nr.nets.gates.iter().filter(|g| g.1 == adder.inst).collect();
    assert_eq!(rows.len(), 2, "a row for each root of the cell");
    assert!(
        nr.output_nets.iter().any(|n| adder.outputs.contains(n)),
        "the carry is read by a port"
    );
}

#[test]
fn disjoint_seeds_give_separate_regions_in_instance_order() {
    let db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let (s1, s2) = (driver_of_port(d, "o1"), driver_of_port(d, "o2"));
    let r = grow(d, &gates, &[s2, s1], 1);
    assert_eq!(r.len(), 2, "{r:?}");
    assert!(r[0][0] < r[1][0], "ordered by the smallest instance");
    assert!(r[0].contains(&s1) && r[1].contains(&s2));
    // The cut by cost: a bound above the region keeps it, a bound of one gate cuts it.
    assert_eq!(
        split_by_cost(d, &gates, &r[0], 1_000_000),
        vec![r[0].clone()]
    );
    let parts = split_by_cost(d, &gates, &r[0], 1);
    assert_eq!(parts.len(), r[0].len());
    let all: BTreeSet<u32> = parts.iter().flatten().map(|i| i.raw()).collect();
    assert_eq!(all, r[0].iter().map(|i| i.raw()).collect::<BTreeSet<_>>());
}

// ---- B2: the read of one region -----------------------------------------------------------

/// The value of `l` of `ir` under the values of its input nodes.
fn eval(ir: &BitIr, l: Lit, env: &BTreeMap<u32, bool>) -> bool {
    let n = l.node();
    let v = if n.raw() == 0 {
        false
    } else {
        match ir.node_kind(n) {
            NodeKind::And => {
                let [a, b] = ir.fanins(n);
                eval(ir, a, env) & eval(ir, b, env)
            }
            NodeKind::Xor => {
                let [a, b] = ir.fanins(n);
                eval(ir, a, env) ^ eval(ir, b, env)
            }
            _ => env[&n.raw()],
        }
    };
    v ^ l.is_compl()
}

/// The leaf of `r` whose net name contains `what`.
fn leaf_by_name(d: &Design, r: &NetRegion, what: &str) -> Lit {
    let k = r
        .leaf_nets
        .iter()
        .position(|n| net_name(d, *n).contains(what))
        .unwrap_or_else(|| {
            panic!(
                "no leaf {what} in {:?}",
                r.leaf_nets
                    .iter()
                    .map(|n| net_name(d, *n))
                    .collect::<Vec<_>>()
            )
        });
    r.region.leaves[k]
}

#[test]
fn a_flat_region_computes_the_liberty_functions_of_its_gates() {
    let db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let seed = driver_of_port(d, "o1");
    let reg = &grow(d, &gates, &[seed], 8)[0];
    let view = NetView::new(d);
    let r = import_region(d, &view, top(d), reg).unwrap();
    assert_eq!(r.outputs.len(), 1, "only y is read outside");
    assert_eq!(net_name(d, r.output_nets[0]), "o1");
    assert_eq!(r.leaf_nets.len(), 3);
    let (a, b, c) = (
        leaf_by_name(d, &r, "a1"),
        leaf_by_name(d, &r, "b1"),
        leaf_by_name(d, &r, "c1"),
    );
    for row in 0..8u32 {
        let (va, vb, vc) = (row & 1 == 1, row & 2 == 2, row & 4 == 4);
        let env: BTreeMap<u32, bool> = [
            (a.node().raw(), va),
            (b.node().raw(), vb),
            (c.node().raw(), vc),
        ]
        .into();
        assert_eq!(
            eval(&r.ir, r.outputs[0], &env),
            !(va & vb) ^ vc,
            "row {row}"
        );
    }
    // The table of the region: a net for each leaf and each root, a gate for each root.
    assert_eq!(r.nets.gates.len(), reg.len());
    assert!(r.nets.nets.windows(2).all(|w| w[0].0.raw() < w[1].0.raw()));
    for (l, i) in &r.region.gates {
        assert!(r.nets.net(*l).is_some(), "{} {i:?}", l.raw());
    }
}

#[test]
fn a_net_read_only_inside_the_region_is_no_output() {
    let db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let seed = driver_of_port(d, "o1");
    let reg = &grow(d, &gates, &[seed], 8)[0];
    assert!(reg.len() >= 2);
    let view = NetView::new(d);
    let r = import_region(d, &view, top(d), reg).unwrap();
    let internal = r.region.gates.len() - r.outputs.len();
    assert!(internal >= 1, "a net between two gates is internal");
    // The seed alone: its fanin gates are outside, and a leaf.
    let one = import_region(d, &view, top(d), &[seed]).unwrap();
    assert_eq!(one.outputs.len(), 1);
    assert_eq!(one.region.gates.len(), 1);
}

/// A module with `y = a & b`, mapped to one `and2`.
fn one_and() -> Db {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let y = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    mapped(&ir, &MapOpts::default())
}

#[test]
fn a_gate_resized_to_another_function_is_read_as_it_is() {
    let mut db = one_and();
    let snap = db.snapshot();
    let d = &snap.design;
    let g = region_gates(d, top(d), &none()).unwrap()[0].inst;
    assert!(master_name(d, g).contains("and2"), "{}", master_name(d, g));
    let view = NetView::new(d);
    let before = import_region(d, &view, top(d), &[g]).unwrap();
    let mut t = db.begin();
    t.set_master(g, MasterRef::LibCell(cell("or2_1"))).unwrap();
    let _ = t.commit("swap");
    let snap = db.snapshot();
    let d = &snap.design;
    let after = import_region(d, &NetView::new(d), top(d), &[g]).unwrap();
    assert_eq!(
        after.nets.gates[0].1, before.nets.gates[0].1,
        "the same instance"
    );
    let f = |r: &NetRegion, va: bool, vb: bool| {
        let env: BTreeMap<u32, bool> = r
            .region
            .leaves
            .iter()
            .zip([va, vb])
            .map(|(l, v)| (l.node().raw(), v))
            .collect();
        eval(&r.ir, r.outputs[0], &env)
    };
    for (va, vb) in [(false, false), (false, true), (true, false), (true, true)] {
        assert_eq!(f(&before, va, vb), va & vb);
        assert_eq!(f(&after, va, vb), va | vb, "the netlist is the truth");
    }
}

#[test]
fn a_resized_gate_is_read_by_its_new_master() {
    let mut db = one_and();
    let snap = db.snapshot();
    let g = region_gates(&snap.design, top(&snap.design), &none()).unwrap()[0].inst;
    let mut t = db.begin();
    t.set_master(g, MasterRef::LibCell(cell("and2_4"))).unwrap();
    let _ = t.commit("resize");
    let snap = db.snapshot();
    let d = &snap.design;
    assert!(master_name(d, g).ends_with("and2_4"));
    let r = import_region(d, &NetView::new(d), top(d), &[g]).unwrap();
    let env = |va, vb| -> BTreeMap<u32, bool> {
        r.region
            .leaves
            .iter()
            .zip([va, vb])
            .map(|(l, v)| (l.node().raw(), v))
            .collect()
    };
    assert!(eval(&r.ir, r.outputs[0], &env(true, true)));
    assert!(!eval(&r.ir, r.outputs[0], &env(true, false)));
    assert_eq!(r.nets.gates[0].1, g);
}

#[test]
fn a_constant_net_and_a_tie_cell_read_as_constants_and_leaves() {
    let mut db = one_and();
    let snap = db.snapshot();
    let m = top(&snap.design);
    let mut t = db.begin();
    let one = t.add_const_net(m, true).unwrap();
    // `nand2(1, b)`: an inverter of `b`, on a constant net.
    let out = t.add_net(craft_db::ROOT_SCOPE, "inv_o", m).unwrap();
    let b = {
        let d = t.design();
        (0..d.nets.len())
            .map(NetId::new)
            .find(|n| d.nets.is_alive(*n) && net_name(d, *n) == "b")
            .unwrap()
    };
    let g1 = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g500",
            m,
            MasterRef::LibCell(cell("nand2_1")),
        )
        .unwrap();
    for (pin, n) in [("A", one), ("B", b), ("Y", out)] {
        let p = t.add_pin(g1, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    // A tie cell and an `and2` that reads it: the tie output is a leaf, never a constant.
    let hi = t.add_net(craft_db::ROOT_SCOPE, "tie_hi", m).unwrap();
    let tie = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "tie0",
            m,
            MasterRef::LibCell(cell("conb_1")),
        )
        .unwrap();
    let p = t.add_pin(tie, "HI").unwrap();
    t.connect(p, Some(hi)).unwrap();
    let out2 = t.add_net(craft_db::ROOT_SCOPE, "and_o", m).unwrap();
    let g2 = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g501",
            m,
            MasterRef::LibCell(cell("and2_1")),
        )
        .unwrap();
    for (pin, n) in [("A", hi), ("B", b), ("X", out2)] {
        let p = t.add_pin(g2, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let _ = t.commit("constants");
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, m, &none()).unwrap();
    let tie_name = inst_name(d, tie);
    assert!(
        gates.iter().all(|g| inst_name(d, g.inst) != tie_name),
        "a tie cell is no gate"
    );
    let view = NetView::new(d);
    let inv = import_region(d, &view, m, &[g1]).unwrap();
    assert_eq!(inv.leaf_nets, vec![b], "the constant net is no leaf");
    assert_eq!(
        inv.region.gates[0].0,
        inv.region.leaves[0].not(),
        "an inverter of b"
    );
    let and = import_region(d, &view, m, &[g2]).unwrap();
    assert_eq!(and.leaf_nets.len(), 2, "the tie output and b");
    assert!(and.leaf_nets.contains(&hi));
}

#[test]
fn an_instance_that_is_no_region_gate_is_syn0428() {
    let mut db = flat();
    let snap = db.snapshot();
    let g = driver_of_port(&snap.design, "o1");
    let (buf, _, _) = add_non_gates(&mut db, g);
    let snap = db.snapshot();
    let d = &snap.design;
    let e = import_region(d, &NetView::new(d), top(d), &[g, buf])
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), SYN0428.as_str());
    assert!(e.message.contains("buf0"), "{}", e.message);
    assert!(e.message.contains("g<k>"), "{}", e.message);
}

#[test]
fn a_region_of_constant_gates_only_is_syn0432_and_is_not_read() {
    let mut db = one_and();
    let snap = db.snapshot();
    let m = top(&snap.design);
    let mut t = db.begin();
    let zero = t.add_const_net(m, false).unwrap();
    let out = t.add_net(craft_db::ROOT_SCOPE, "z_o", m).unwrap();
    let g = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g600",
            m,
            MasterRef::LibCell(cell("and2_1")),
        )
        .unwrap();
    for (pin, n) in [("A", zero), ("B", zero), ("X", out)] {
        let p = t.add_pin(g, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let _ = t.commit("const gate");
    let snap = db.snapshot();
    let d = &snap.design;
    let e = import_region(d, &NetView::new(d), m, &[g]).err().unwrap();
    assert_eq!(e.code().as_str(), SYN0432.as_str());
    assert!(e.message.contains("g600"), "{}", e.message);
    assert!(e.message.contains("z_o"), "{}", e.message);
}

#[test]
fn a_gate_with_a_tied_input_is_cut_out_and_the_region_is_read() {
    // `g600 = and2(y, 0)` reads the net `y` of the real gate and is constant. The region of both
    // is read without the constant gate: it is no root, and `y` is an output because the cut
    // gate reads it from outside.
    let mut db = one_and();
    let snap = db.snapshot();
    let m = top(&snap.design);
    let g = region_gates(&snap.design, m, &none()).unwrap()[0].inst;
    let y = snap
        .design
        .pins_of(g)
        .into_iter()
        .find(|p| snap.design.name(*snap.design.pins.port.get(p.raw())) == "X")
        .and_then(|p| *snap.design.pins.net.get(p.raw()))
        .unwrap();
    let mut t = db.begin();
    let zero = t.add_const_net(m, false).unwrap();
    let out = t.add_net(craft_db::ROOT_SCOPE, "z_o", m).unwrap();
    let c = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g600",
            m,
            MasterRef::LibCell(cell("and2_1")),
        )
        .unwrap();
    for (pin, n) in [("A", y), ("B", zero), ("X", out)] {
        let p = t.add_pin(c, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let _ = t.commit("const gate");
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), m, &[g, c]).unwrap();
    assert_eq!(r.region.gates.len(), 1);
    assert_eq!(r.region.gates[0].1, g);
    assert_eq!(r.output_nets, vec![y]);
    // The region is remapped: the real gate is replaced and read back, the constant gate stays.
    let (created, after) = remap(&mut db, &r, true);
    assert_ne!(created.len(), 0);
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    let snap = db.snapshot();
    assert!(
        *snap.design.insts.alive.get(c.raw()),
        "the constant gate stays"
    );
}

#[test]
fn a_gate_that_reads_a_cut_gate_folds_the_constant_and_the_region_is_remapped() {
    // `c = and2(y, 0)` is constant; `h = or2(c, a)` reads it, so the constant must fold there:
    // `h` is the net `a`, an output equal to a leaf.
    let mut db = one_and();
    let snap = db.snapshot();
    let m = top(&snap.design);
    let g = region_gates(&snap.design, m, &none()).unwrap()[0].inst;
    let pin_net = |name: &str| {
        snap.design
            .pins_of(g)
            .into_iter()
            .find(|p| snap.design.name(*snap.design.pins.port.get(p.raw())) == name)
            .and_then(|p| *snap.design.pins.net.get(p.raw()))
            .unwrap()
    };
    let (y, a) = (pin_net("X"), pin_net("A"));
    let mut t = db.begin();
    let zero = t.add_const_net(m, false).unwrap();
    let z = t.add_net(craft_db::ROOT_SCOPE, "z_c", m).unwrap();
    let h_out = t.add_net(craft_db::ROOT_SCOPE, "h_o", m).unwrap();
    let c = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g600",
            m,
            MasterRef::LibCell(cell("and2_1")),
        )
        .unwrap();
    for (pin, n) in [("A", y), ("B", zero), ("X", z)] {
        let p = t.add_pin(c, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let h = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g601",
            m,
            MasterRef::LibCell(cell("or2_1")),
        )
        .unwrap();
    for (pin, n) in [("A", z), ("B", a), ("X", h_out)] {
        let p = t.add_pin(h, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let _ = t.commit("cut gate read inside");
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), m, &[g, c, h]).unwrap();
    let gates: Vec<_> = r.region.gates.iter().map(|x| x.1).collect();
    assert_eq!(
        gates,
        vec![g, h],
        "the constant gate is no gate of the region"
    );
    // `h` reads the constant, so its output is the leaf `a`: no logic of its own.
    let (created, after) = remap(&mut db, &r, true);
    assert_ne!(created.len(), 0);
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    let snap = db.snapshot();
    assert!(
        *snap.design.insts.alive.get(c.raw()),
        "the constant gate stays"
    );
}

#[test]
fn a_cell_with_one_constant_output_and_one_not_refuses_the_region_with_syn0433() {
    // A full adder with two inputs tied to 0: the carry is the constant 0, the sum is the third
    // input. A splice would delete the whole cell and leave the readers of the carry without a
    // driver, so the cell is not cut and the region is refused.
    let mut db = adder_design();
    let snap = db.snapshot();
    let d = &snap.design;
    let m = top(d);
    let gates = region_gates(d, m, &none()).unwrap();
    let adder = gates
        .iter()
        .find(|g| g.outputs.len() == 2)
        .expect("a cell with two outputs")
        .clone();
    let ins: Vec<_> = d
        .pins_of(adder.inst)
        .into_iter()
        .filter(|p| {
            d.pins
                .net
                .get(p.raw())
                .is_some_and(|n| !adder.outputs.contains(&n))
        })
        .collect();
    assert!(ins.len() >= 2);
    let mut t = db.begin();
    let zero = t.add_const_net(m, false).unwrap();
    for p in &ins[..2] {
        t.connect(*p, Some(zero)).unwrap();
    }
    let _ = t.commit("tie two inputs");
    let snap = db.snapshot();
    let d = &snap.design;
    let e = import_region(d, &NetView::new(d), m, &[adder.inst])
        .err()
        .unwrap();
    assert_eq!(e.code().as_str(), SYN0433.as_str(), "{}", e.message);
}

// ---- B3: the remap of a flat region ---------------------------------------------------------

fn times(r: &NetRegion) -> ModuleTimes {
    let mut t = ModuleTimes::default();
    for l in &r.region.leaves {
        t.inputs.push((*l, 0));
    }
    let req = fs_of_ps(200.0).unwrap();
    for l in &r.outputs {
        t.outputs.push((*l, req));
    }
    t
}

/// Covers `r`, splices it into a transaction of `db` and returns the new gates and, when asked,
/// the region read again before the commit.
fn remap(db: &mut Db, r: &NetRegion, read_again: bool) -> (Vec<InstId>, Option<NetRegion>) {
    remap_in(db, r, read_again, match_lib()).unwrap_or_else(|e| panic!("{e:#?}"))
}

/// As [`remap`] with the usable cells `lib`; the diagnostic of the splice when it refuses.
fn remap_in(
    db: &mut Db,
    r: &NetRegion,
    read_again: bool,
    lib: &MatchLib,
) -> Result<(Vec<InstId>, Option<NetRegion>), Diagnostic> {
    remap_with(db, r, read_again, lib, |_| {})
}

/// As [`remap_in`] with `tweak` applied to the cover before the splice.
fn remap_with(
    db: &mut Db,
    r: &NetRegion,
    read_again: bool,
    lib: &MatchLib,
    tweak: impl FnOnce(&mut RegionCover),
) -> Result<(Vec<InstId>, Option<NetRegion>), Diagnostic> {
    let snap = db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let model = CellLine::new(libs, lib, 4.0, true);
    let wire = sc_synth::timing::NoWire;
    let run = RegionRun {
        model: &model,
        wire: &wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: Relax::PerOutput,
        groups: false,
        group_margin: None,
    };
    let mut cover = cover_region(
        &r.ir,
        r.module,
        &r.nets,
        &r.region,
        &r.outputs,
        &times(r),
        lib,
        &MapOpts::default(),
        &run,
    )
    .unwrap_or_else(|e| panic!("{e:#?}"));
    tweak(&mut cover);
    let names = next_names(d);
    let mut next = names.get(&r.nets.module.raw()).copied().unwrap_or(0);
    let mut t = db.begin();
    let sp = splice(
        &r.ir,
        &mut t,
        libs,
        lib.buffer(),
        &r.nets,
        &r.region,
        &r.outputs,
        &cover,
        &r.scope_ids,
        &mut next,
    )?;
    let created: Vec<InstId> = sp.created.iter().map(|c| c.0).collect();
    let after = read_again.then(|| {
        import_after(t.design(), r, r.nets.module, &created).unwrap_or_else(|e| panic!("{e:#?}"))
    });
    let _ = t.commit("remap");
    Ok((created, after))
}

#[test]
fn a_flat_region_is_covered_and_spliced_and_reads_back() {
    let mut db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let seed = driver_of_port(d, "o1");
    let reg = grow(d, &gates, &[seed], 8)[0].clone();
    let outside: BTreeMap<u32, String> = gates
        .iter()
        .filter(|g| !reg.contains(&g.inst))
        .map(|g| (g.inst.raw(), inst_name(d, g.inst)))
        .collect();
    let r = import_region(d, &NetView::new(d), top(d), &reg).unwrap();
    let out_nets = r.output_nets.clone();
    let (created, after) = remap(&mut db, &r, true);
    assert_ne!(created.len(), 0);
    let after = after.unwrap();
    check_region(&r, &after, &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    let snap = db.snapshot();
    let d = &snap.design;
    // The instances outside the region keep their IDs and names; the output nets keep theirs.
    for (i, n) in &outside {
        assert_eq!(&inst_name(d, InstId::new(*i)), n);
        assert!(*d.insts.alive.get(*i));
    }
    for n in &out_nets {
        assert!(d.nets.is_alive(*n));
        assert_eq!(net_name(d, *n), "o1");
    }
    for i in &reg {
        assert!(
            !*d.insts.alive.get(i.raw()) || created.contains(i),
            "replaced"
        );
    }
}

#[test]
fn check_region_finds_a_wrong_splice() {
    let mut db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let seed = driver_of_port(d, "o1");
    let reg = grow(d, &gates, &[seed], 8)[0].clone();
    let r = import_region(d, &NetView::new(d), top(d), &reg).unwrap();
    let (created, _) = remap(&mut db, &r, false);
    // Swap the cell that drives the output for one of another function with the same pins.
    let out = r.output_nets[0];
    let snap = db.snapshot();
    let d = &snap.design;
    let driver = region_gates(d, top(d), &none())
        .unwrap()
        .iter()
        .find(|g| created.contains(&g.inst) && g.outputs.contains(&out))
        .unwrap()
        .inst;
    let name = master_name(d, driver);
    // Cells with the same pin names: `X` for and, or and xor, `Y` for nand, nor and xnor.
    let other = if name.contains("xnor2") {
        "nor2_1"
    } else if name.contains("xor2") || name.contains("and2") {
        "or2_1"
    } else if name.contains("nand2") {
        "nor2_1"
    } else {
        panic!("a cell to swap: {name}")
    };
    let mut t = db.begin();
    t.set_master(driver, MasterRef::LibCell(cell(other)))
        .unwrap();
    let _ = t.commit("wrong");
    let snap = db.snapshot();
    let d = &snap.design;
    let after = import_after(d, &r, top(d), &created).unwrap();
    let e = check_region(&r, &after, &opts()).err().unwrap();
    assert_eq!(e.code().as_str(), SYN0429.as_str());
    assert!(
        e.message.contains(&format!("n{}", out.raw())),
        "{}",
        e.message
    );
}

#[test]
fn the_remap_is_the_same_at_any_thread_count() {
    let db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let seeds = [driver_of_port(d, "o1"), driver_of_port(d, "o2")];
    let regions = grow(d, &gates, &seeds, 8);
    assert_eq!(regions.len(), 2);
    let view = NetView::new(d);
    let rs: Vec<NetRegion> = regions
        .iter()
        .map(|g| import_region(d, &view, top(d), g).unwrap())
        .collect();
    let libs = d.libs.as_deref().unwrap();
    let cover_all = |threads: usize| -> Vec<Vec<(u32, u32, Vec<u32>)>> {
        let run_all = || {
            let model = CellLine::new(libs, match_lib(), 4.0, true);
            let wire = sc_synth::timing::NoWire;
            let run = RegionRun {
                model: &model,
                wire: &wire,
                rank: CutRank::Arrival { area_slot: true },
                relax: Relax::PerOutput,
                groups: false,
                group_margin: None,
            };
            craft_kernel::try_map(&rs, |_, r| {
                cover_region(
                    &r.ir,
                    r.module,
                    &r.nets,
                    &r.region,
                    &r.outputs,
                    &times(r),
                    match_lib(),
                    &MapOpts::default(),
                    &run,
                )
            })
            .unwrap()
            .into_iter()
            .map(|c| {
                c.gates
                    .iter()
                    .map(|g| {
                        (
                            g.root.raw(),
                            g.cell.raw(),
                            g.inputs.iter().map(|l| l.raw()).collect(),
                        )
                    })
                    .collect()
            })
            .collect()
        };
        craft_kernel::pool(threads).unwrap().install(run_all)
    };
    assert_eq!(cover_all(1), cover_all(4));
}

#[test]
fn a_splice_keeps_the_datapath_region_of_the_gates_it_replaces() {
    let mut db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let seed = driver_of_port(d, "o1");
    let reg = grow(d, &gates, &[seed], 8)[0].clone();
    // Tag the gates of the region with one datapath region.
    let mut t = db.begin();
    let dp = t.add_dp_region("mul");
    for i in &reg {
        t.set_inst_dp_region(*i, Some(dp)).unwrap();
    }
    let _ = t.commit("tag");
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), top(d), &reg).unwrap();
    let tagged = r
        .region
        .nodes
        .iter()
        .filter(|n| r.ir.node_dp_region(**n) == Some(dp))
        .count();
    assert_eq!(
        tagged,
        r.region.nodes.len(),
        "every node of the region is tagged"
    );
    let (created, _) = remap(&mut db, &r, false);
    let snap = db.snapshot();
    let d = &snap.design;
    assert_ne!(created.len(), 0);
    for i in &created {
        assert_eq!(d.insts.dp_region_of(*i), Some(dp), "{}", inst_name(d, *i));
    }
}

/// `y1 = a & b` and `y2 = !(a & b)`: two outputs on the two phases of one node.
fn both_phases() -> Db {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let y = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "y1", 0, y).unwrap();
    ir.add_output(m, "y2", 0, y.not()).unwrap();
    mapped(&ir, &MapOpts::default())
}

#[test]
fn a_region_with_both_phases_of_a_node_as_outputs_is_covered_and_spliced() {
    let mut db = both_phases();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let all: Vec<InstId> = gates.iter().map(|g| g.inst).collect();
    let r = import_region(d, &NetView::new(d), top(d), &all).unwrap();
    let (created, after) = remap(&mut db, &r, true);
    assert_ne!(created.len(), 0);
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
}

// ---- B4: a region output that the cover does not drive with a gate -----------------------------

fn net_by_name(d: &Design, name: &str) -> NetId {
    (0..d.nets.len())
        .map(NetId::new)
        .find(|n| d.nets.is_alive(*n) && net_name(d, *n) == name)
        .unwrap_or_else(|| panic!("no net {name}"))
}

/// `one_and` (`y = a & b`, `and2` gate) with `z = a | y` (an `or2` gate: `z` equals `a`) read
/// by an inverter outside the region. Returns the region gates and the net `z`.
fn absorbed() -> (Db, Vec<InstId>, NetId) {
    absorbed_by("or2_1", "X")
}

/// As `absorbed` with `z = !(a | y)` (`nor2`), which equals `!a`: a wire to a leaf, negated.
fn absorbed_negated() -> (Db, Vec<InstId>, NetId) {
    absorbed_by("nor2_1", "Y")
}

fn absorbed_by(cell_name: &str, out_pin: &str) -> (Db, Vec<InstId>, NetId) {
    let mut db = one_and();
    let snap = db.snapshot();
    let m = top(&snap.design);
    let d = &snap.design;
    let gates = region_gates(d, m, &none()).unwrap();
    assert_eq!(gates.len(), 1);
    let and = gates[0].inst;
    let (a, y) = (net_by_name(d, "a"), net_by_name(d, "y"));
    let mut t = db.begin();
    let z = t.add_net(craft_db::ROOT_SCOPE, "z", m).unwrap();
    let or = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g700",
            m,
            MasterRef::LibCell(cell(cell_name)),
        )
        .unwrap();
    for (pin, n) in [("A", a), ("B", y), (out_pin, z)] {
        let p = t.add_pin(or, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let w = t.add_net(craft_db::ROOT_SCOPE, "w", m).unwrap();
    let inv = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g701",
            m,
            MasterRef::LibCell(cell("inv_1")),
        )
        .unwrap();
    for (pin, n) in [("A", z), ("Y", w)] {
        let p = t.add_pin(inv, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let _ = t.commit("absorbed");
    (db, vec![and, or], z)
}

#[test]
fn a_region_output_equal_to_a_leaf_is_covered_and_spliced_and_reads_back() {
    let (mut db, gates, z) = absorbed();
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), top(d), &gates).unwrap();
    assert!(r.output_nets.contains(&z), "z is read outside the region");
    let (created, after) = remap(&mut db, &r, true);
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    let snap = db.snapshot();
    // The net z keeps its identity and a buffer from the net `a` drives it.
    assert!(snap.design.nets.is_alive(z));
    let a = net_by_name(&snap.design, "a");
    assert_fed(&snap.design, &created, z, a, false);
}

/// `one_and` with `z = !a & y` (`and2b`: `z` is constant 0 though no node folds), read by an
/// inverter outside the region. Returns the region gates and the net `z`.
fn contradiction() -> (Db, Vec<InstId>, NetId) {
    let mut db = one_and();
    let snap = db.snapshot();
    let m = top(&snap.design);
    let d = &snap.design;
    let gates = region_gates(d, m, &none()).unwrap();
    let and = gates[0].inst;
    let (a, y) = (net_by_name(d, "a"), net_by_name(d, "y"));
    let mut t = db.begin();
    let z = t.add_net(craft_db::ROOT_SCOPE, "z", m).unwrap();
    let g = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g700",
            m,
            MasterRef::LibCell(cell("and2b_1")),
        )
        .unwrap();
    for (pin, n) in [("A_N", a), ("B", y), ("X", z)] {
        let p = t.add_pin(g, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let w = t.add_net(craft_db::ROOT_SCOPE, "w", m).unwrap();
    let inv = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g701",
            m,
            MasterRef::LibCell(cell("inv_1")),
        )
        .unwrap();
    for (pin, n) in [("A", z), ("Y", w)] {
        let p = t.add_pin(inv, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let _ = t.commit("contradiction");
    (db, vec![and, g], z)
}

#[test]
fn a_constant_region_output_is_covered_and_spliced_and_reads_back() {
    let (mut db, gates, z) = contradiction();
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), top(d), &gates).unwrap();
    assert!(r.output_nets.contains(&z), "z is read outside the region");
    let (created, after) = remap(&mut db, &r, true);
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    // A buffer drives z, from a constant net.
    let snap = db.snapshot();
    let d = &snap.design;
    let buf = buffer_driving(d, &created, z);
    let src = pin_net(d, buf, "A").unwrap();
    assert!(
        d.nets.constant_of(src).is_some(),
        "the buffer reads a constant net"
    );
}

#[test]
fn a_region_output_equal_to_a_negated_leaf_is_covered_and_spliced_and_reads_back() {
    let (mut db, gates, z) = absorbed_negated();
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), top(d), &gates).unwrap();
    assert!(r.output_nets.contains(&z), "z is read outside the region");
    let (created, after) = remap(&mut db, &r, true);
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    // An inverter reads `a` and feeds the buffer that drives z.
    let snap = db.snapshot();
    let a = net_by_name(&snap.design, "a");
    assert_fed(&snap.design, &created, z, a, true);
}

/// The net on pin `pin` of `inst`.
fn pin_net(d: &Design, inst: InstId, pin: &str) -> Option<NetId> {
    d.pins_of(inst)
        .into_iter()
        .find(|p| d.name(*d.pins.port.get(p.raw())) == pin)
        .and_then(|p| *d.pins.net.get(p.raw()))
}

fn is_buffer_inst(d: &Design, i: InstId) -> bool {
    let MasterRef::LibCell(c) = *d.insts.master.get(i.raw()) else {
        return false;
    };
    is_buffer(d.libs.as_deref().unwrap().master(c))
}

/// The created buffer whose output is the net `z`.
fn buffer_driving(d: &Design, created: &[InstId], z: NetId) -> InstId {
    let found: Vec<InstId> = created
        .iter()
        .copied()
        .filter(|&i| is_buffer_inst(d, i) && pin_net(d, i, "X") == Some(z))
        .collect();
    assert_eq!(
        found.len(),
        1,
        "one created buffer drives {}",
        net_name(d, z)
    );
    found[0]
}

/// The net `z` is driven by a created buffer that reads `src`, directly or (`inverted`)
/// through a created inverter that reads `src`.
fn assert_fed(d: &Design, created: &[InstId], z: NetId, src: NetId, inverted: bool) {
    let buf = buffer_driving(d, created, z);
    let read = pin_net(d, buf, "A").unwrap();
    if !inverted {
        assert_eq!(read, src, "the buffer reads {}", net_name(d, src));
        return;
    }
    // The complement of `src` is made by a created cell, not read from `src` itself.
    assert_ne!(read, src);
    assert!(
        created
            .iter()
            .any(|&i| !is_buffer_inst(d, i)
                && pin_net(d, i, "X").or(pin_net(d, i, "Y")) == Some(read)),
        "a created gate drives {}",
        net_name(d, read)
    );
}

/// `y = a & b` (an output port) and `z = last(y, w)` with `w = a | y`: `last` is `and2` for
/// `z = y`, `nand2` for `z = !y`. `z` is read by an inverter outside the region. Returns the
/// region gates and the net `z`.
fn over_a_root(last: &str, out_pin: &str) -> (Db, Vec<InstId>, NetId) {
    let mut db = one_and();
    let snap = db.snapshot();
    let m = top(&snap.design);
    let d = &snap.design;
    let and = region_gates(d, m, &none()).unwrap()[0].inst;
    let (a, y) = (net_by_name(d, "a"), net_by_name(d, "y"));
    let mut t = db.begin();
    let (w, z, o) = (
        t.add_net(craft_db::ROOT_SCOPE, "w", m).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "z", m).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "o", m).unwrap(),
    );
    let mut add = |name: &str, c: &str, pins: &[(&str, NetId)]| {
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, name, m, MasterRef::LibCell(cell(c)))
            .unwrap();
        for &(pin, n) in pins {
            let p = t.add_pin(i, pin).unwrap();
            t.connect(p, Some(n)).unwrap();
        }
        i
    };
    let or = add("g700", "or2_1", &[("A", a), ("B", y), ("X", w)]);
    let g = add("g701", last, &[("A", y), ("B", w), (out_pin, z)]);
    let _ = add("g702", "inv_1", &[("A", z), ("Y", o)]);
    let _ = t.commit("over a root");
    (db, vec![and, or, g], z)
}

/// The literal of the region output on the net `n`.
fn output_lit(r: &NetRegion, n: NetId) -> Lit {
    *r.outputs
        .iter()
        .find(|&&l| r.nets.net(l) == Some(n))
        .unwrap_or_else(|| panic!("no output on the net"))
}

#[test]
fn a_region_output_that_is_a_wire_to_another_output_is_driven_by_a_buffer_from_its_net() {
    // The mapper gives `z = y` a gate of its own; the cover is edited so that `z` is a wire
    // to the root of `y`, the shape the splice has to drive with a buffer.
    let (mut db, gates, z) = over_a_root("and2_1", "X");
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), top(d), &gates).unwrap();
    let y = net_by_name(d, "y");
    let (zl, yl) = (output_lit(&r, z), output_lit(&r, y));
    let (created, _) = remap_with(&mut db, &r, false, match_lib(), |c| {
        c.gates.retain(|g| g.roots().all(|x| x != zl));
        c.feeds.push((zl, yl));
    })
    .unwrap_or_else(|e| panic!("{e:#?}"));
    let snap = db.snapshot();
    assert_fed(&snap.design, &created, z, y, false);
}

#[test]
fn a_region_output_that_complements_another_output_is_driven_by_a_buffer_from_an_inverter() {
    let (mut db, gates, z) = over_a_root("nand2_1", "Y");
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), top(d), &gates).unwrap();
    assert!(r.output_nets.contains(&z), "z is read outside the region");
    let (created, after) = remap(&mut db, &r, true);
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    let snap = db.snapshot();
    let y = net_by_name(&snap.design, "y");
    assert_fed(&snap.design, &created, z, y, true);
}

#[test]
fn a_dont_use_pattern_on_the_smallest_buffer_picks_another_buffer() {
    let smallest = match_lib().buffer().unwrap().cell;
    let name = libs().master(smallest).name.clone();
    let lib = MatchLib::new(libs(), &DontUse::new(&[name]).unwrap()).unwrap();
    let other = lib.buffer().unwrap();
    assert_ne!(other.cell, smallest);
    let (mut db, gates, z) = absorbed();
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), top(d), &gates).unwrap();
    let (created, after) = remap_in(&mut db, &r, true, &lib).unwrap();
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    let snap = db.snapshot();
    let buf = buffer_driving(&snap.design, &created, z);
    assert_eq!(
        *snap.design.insts.master.get(buf.raw()),
        MasterRef::LibCell(other.cell)
    );
}

#[test]
fn a_splice_without_a_usable_buffer_refuses_a_cover_that_needs_one_and_changes_nothing() {
    let names: Vec<String> = (0..libs().cell_count())
        .map(craft_core::id::LibCellId::new)
        .filter(|&c| is_buffer(libs().master(c)))
        .map(|c| libs().master(c).name.clone())
        .collect();
    assert_ne!(names.len(), 0);
    let lib = MatchLib::new(libs(), &DontUse::new(&names).unwrap()).unwrap();
    assert_eq!(lib.buffer(), None);
    let (mut db, gates, z) = absorbed();
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), top(d), &gates).unwrap();
    let before = db.snapshot().design.insts.len();
    let e = remap_in(&mut db, &r, false, &lib).err().unwrap();
    assert_eq!(e.code().as_str(), SYN0431.as_str());
    assert!(e.message.contains("module top"), "{}", e.message);
    assert!(e.message.contains("1 output(s)"), "{}", e.message);
    // The transaction was dropped: no instance was added and z keeps its driver.
    let snap = db.snapshot();
    assert_eq!(snap.design.insts.len(), before);
    assert!(snap.design.nets.is_alive(z));
}

// ---- B5: two nets of one region that compute the same function ---------------------------------

/// `one_and` (`y = a & b`) with two inverters on `y` (nets `z1` and `z2`: one literal, two
/// nets), both read by a cell that the RTL instantiates, outside the region. Returns the region
/// gates and the nets `z1` and `z2`.
fn duplicated() -> (Db, Vec<InstId>, NetId, NetId) {
    let mut db = one_and();
    let snap = db.snapshot();
    let m = top(&snap.design);
    let d = &snap.design;
    let gates = region_gates(d, m, &none()).unwrap();
    let and = gates[0].inst;
    let y = net_by_name(d, "y");
    let mut t = db.begin();
    let mut region = vec![and];
    let mut zs = Vec::new();
    for (k, name) in ["z1", "z2"].into_iter().enumerate() {
        let z = t.add_net(craft_db::ROOT_SCOPE, name, m).unwrap();
        let g = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("g{}", 700 + k),
                m,
                MasterRef::LibCell(cell("inv_1")),
            )
            .unwrap();
        for (pin, n) in [("A", y), ("Y", z)] {
            let p = t.add_pin(g, pin).unwrap();
            t.connect(p, Some(n)).unwrap();
        }
        region.push(g);
        zs.push(z);
    }
    let w = t.add_net(craft_db::ROOT_SCOPE, "w", m).unwrap();
    let keep = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "u_keep",
            m,
            MasterRef::LibCell(cell("and2_1")),
        )
        .unwrap();
    for (pin, n) in [("A", zs[0]), ("B", zs[1]), ("X", w)] {
        let p = t.add_pin(keep, pin).unwrap();
        t.connect(p, Some(n)).unwrap();
    }
    let _ = t.commit("duplicated");
    (db, region, zs[0], zs[1])
}

#[test]
fn two_nets_with_one_function_are_read_apart_and_both_stay_driven() {
    let (mut db, gates, z1, z2) = duplicated();
    let snap = db.snapshot();
    let d = &snap.design;
    let r = import_region(d, &NetView::new(d), top(d), &gates)
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    assert!(r.output_nets.contains(&z1) && r.output_nets.contains(&z2));
    assert_eq!(r.region.gates.len(), 3);
    let (created, after) = remap(&mut db, &r, true);
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    let snap = db.snapshot();
    let d = &snap.design;
    for n in [z1, z2] {
        assert!(d.nets.is_alive(n));
        assert!(
            created
                .iter()
                .any(|&i| pin_net(d, i, "X").or(pin_net(d, i, "Y")) == Some(n)),
            "net {} has no driver",
            net_name(d, n)
        );
    }
}

/// `one_and` with two inverters in series on the leaf `a` (`p = !a`, `q = !p`: `q` carries the
/// literal of the leaf), `q` read by a cell that the RTL instantiates, outside the region.
/// Returns the region gates and the net `q`.
fn series() -> (Db, Vec<InstId>, NetId) {
    let mut db = one_and();
    let snap = db.snapshot();
    let m = top(&snap.design);
    let a = net_by_name(&snap.design, "a");
    let mut t = db.begin();
    let (p, q, w) = (
        t.add_net(craft_db::ROOT_SCOPE, "p", m).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "q", m).unwrap(),
        t.add_net(craft_db::ROOT_SCOPE, "w", m).unwrap(),
    );
    let mut region = Vec::new();
    for (k, (i, o)) in [(a, p), (p, q)].into_iter().enumerate() {
        let g = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                &format!("g{}", 700 + k),
                m,
                MasterRef::LibCell(cell("inv_1")),
            )
            .unwrap();
        for (pin, n) in [("A", i), ("Y", o)] {
            let pin = t.add_pin(g, pin).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        region.push(g);
    }
    let keep = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "u_keep",
            m,
            MasterRef::LibCell(cell("and2_1")),
        )
        .unwrap();
    for (pin, n) in [("A", q), ("B", q), ("X", w)] {
        let pin = t.add_pin(keep, pin).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    let _ = t.commit("series");
    (db, region, q)
}

#[test]
fn a_root_net_with_the_literal_of_a_leaf_is_read_apart_and_fed_from_the_leaf() {
    let (mut db, gates, q) = series();
    let snap = db.snapshot();
    let d = &snap.design;
    let a = net_by_name(d, "a");
    let r = import_region(d, &NetView::new(d), top(d), &gates)
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    assert_eq!(r.output_nets, vec![q]);
    let (created, after) = remap(&mut db, &r, true);
    check_region(&r, &after.unwrap(), &opts()).unwrap_or_else(|e| panic!("{e:#?}"));
    let snap = db.snapshot();
    assert!(snap.design.nets.is_alive(q));
    assert_fed(&snap.design, &created, q, a, false);
}

#[test]
fn critical_remap_keeps_role_nets_as_region_outputs() {
    use craft_db::{ArithKind, ArithRecord, Role};
    let mut db = flat();
    let (seed, internal_inst, internal_net, plain_outputs) = {
        let snap = db.snapshot();
        let d = &snap.design;
        let gates = region_gates(d, top(d), &none()).unwrap();
        let seed = driver_of_port(d, "o1");
        let reg = &grow(d, &gates, &[seed], 8)[0];
        let view = NetView::new(d);
        let r = import_region(d, &view, top(d), reg).unwrap();
        // A gate whose net is read only inside the region.
        let (lit, inst) = r
            .nets
            .gates
            .iter()
            .copied()
            .find(|(l, _)| !r.outputs.contains(l))
            .expect("an internal gate");
        (seed, inst, r.nets.net(lit).unwrap(), r.outputs.len())
    };
    // The net becomes a role net of an arithmetic region that the internal gate carries.
    let mut t = db.begin();
    let region = t.add_dp_region_with(
        "add",
        ArithRecord {
            kind: ArithKind::Add,
            width: 1,
            parent: None,
            arch: 0,
        },
    );
    t.set_inst_dp_region(internal_inst, Some(region)).unwrap();
    t.set_dp_ports(region, vec![(Role::Sum(0), Some(internal_net), false)])
        .unwrap();
    let _ = t.commit("mark");
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let reg = &grow(d, &gates, &[seed], 8)[0];
    let view = NetView::new(d);
    let r = import_region(d, &view, top(d), reg).unwrap();
    assert_eq!(r.outputs.len(), plain_outputs + 1);
    assert!(r.output_nets.contains(&internal_net));
}

/// An operand of a counter tree is a `FuseA` net whose driver and readers are untagged gates (the
/// partial products and the counters carry no region): it is a boundary signal of the `Sum` region
/// of the tree all the same and stays an output of a scratch region, or the splice would
/// reuse or leave floating a net that the record names.
#[test]
fn a_fuse_role_net_with_an_untagged_driver_and_untagged_readers_is_a_region_output() {
    use craft_db::{Addend, ArithKind, ArithRecord, Ext, Role};
    let mut db = flat();
    let (seed, internal_net, plain_outputs) = {
        let snap = db.snapshot();
        let d = &snap.design;
        let gates = region_gates(d, top(d), &none()).unwrap();
        let seed = driver_of_port(d, "o1");
        let reg = &grow(d, &gates, &[seed], 8)[0];
        let view = NetView::new(d);
        let r = import_region(d, &view, top(d), reg).unwrap();
        let (lit, _) = r
            .nets
            .gates
            .iter()
            .copied()
            .find(|(l, _)| !r.outputs.contains(l))
            .expect("an internal gate");
        (seed, r.nets.net(lit).unwrap(), r.outputs.len())
    };
    let mut t = db.begin();
    let region = t.add_dp_region_with(
        "add",
        ArithRecord {
            kind: ArithKind::Sum,
            width: 1,
            parent: None,
            arch: 0,
        },
    );
    // No instance carries the region: the final adder is elsewhere.
    t.set_dp_addends(
        region,
        vec![Addend {
            neg: false,
            product: false,
            ext: Ext::None,
            width_a: 1,
            width_b: 0,
            signed_a: false,
            signed_b: false,
            shift: 0,
            constant: false,
        }],
    )
    .unwrap();
    t.set_dp_ports(region, vec![(Role::FuseA(0, 0), Some(internal_net), false)])
        .unwrap();
    let _ = t.commit("mark");
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let reg = &grow(d, &gates, &[seed], 8)[0];
    let view = NetView::new(d);
    let r = import_region(d, &view, top(d), reg).unwrap();
    assert_eq!(r.outputs.len(), plain_outputs + 1);
    assert!(r.output_nets.contains(&internal_net));
}

/// A net between a gate of a `Sum` region and a gate of no region is a boundary of the arithmetic
/// mark even when no role names it: the scratch region has it as an output, so a splice keeps the
/// net and the mark. Mutation: `marked_boundary` that tests only the adder kinds fails it.
#[test]
fn a_net_from_a_sum_region_gate_to_other_logic_is_a_region_output() {
    use craft_db::{ArithKind, ArithRecord};
    let mut db = flat();
    let (seed, internal_inst, internal_net, plain_outputs) = {
        let snap = db.snapshot();
        let d = &snap.design;
        let gates = region_gates(d, top(d), &none()).unwrap();
        let seed = driver_of_port(d, "o1");
        let reg = &grow(d, &gates, &[seed], 8)[0];
        let view = NetView::new(d);
        let r = import_region(d, &view, top(d), reg).unwrap();
        let (lit, inst) = r
            .nets
            .gates
            .iter()
            .copied()
            .find(|(l, _)| !r.outputs.contains(l))
            .expect("an internal gate");
        (seed, inst, r.nets.net(lit).unwrap(), r.outputs.len())
    };
    let mut t = db.begin();
    let region = t.add_dp_region_with(
        "top.sum0",
        ArithRecord {
            kind: ArithKind::Sum,
            width: 1,
            parent: None,
            arch: 0,
        },
    );
    t.set_inst_dp_region(internal_inst, Some(region)).unwrap();
    let _ = t.commit("mark");
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let reg = &grow(d, &gates, &[seed], 8)[0];
    let r = import_region(d, &NetView::new(d), top(d), reg).unwrap();
    assert_eq!(r.outputs.len(), plain_outputs + 1);
    assert!(r.output_nets.contains(&internal_net));
}

/// The scope part of a flat instance name (`u0` of `u0/g3`), empty for a bare name.
fn scope_of(name: &str) -> String {
    craft_core::hier_name::split_leaf(name)
        .0
        .unwrap_or_default()
        .to_owned()
}

/// A region of gates under a scope is replaced by cells named in that scope (`u0/g<k>`), the
/// scope of the root they are chosen for, with a number no cell of the module has: the
/// hierarchy record stays true after the remap.
#[test]
fn a_region_under_a_scope_is_spliced_into_that_scope() {
    let mut db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let gates = region_gates(d, top(d), &none()).unwrap();
    let seed = driver_of_port(d, "o1");
    let scope = scope_of(&inst_name(d, seed));
    assert!(
        !scope.is_empty(),
        "the gates of the flat design are in scopes"
    );
    let reg = grow(d, &gates, &[seed], 8)[0].clone();
    assert!(
        reg.iter().all(|i| scope_of(&inst_name(d, *i)) == scope),
        "the region lies in one scope"
    );
    let r = import_region(d, &NetView::new(d), top(d), &reg).unwrap();
    let (created, _) = remap(&mut db, &r, false);
    assert_ne!(created.len(), 0);
    let snap = db.snapshot();
    let d = &snap.design;
    for i in &created {
        let name = inst_name(d, *i);
        assert_eq!(scope_of(&name), scope, "{name}");
        assert!(
            craft_core::hier_name::split_leaf(&name).1.starts_with('g'),
            "{name}"
        );
    }
    let all: Vec<String> = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .map(|i| d.inst_name(i).into_owned())
        .collect();
    let distinct: BTreeSet<&String> = all.iter().collect();
    assert_eq!(distinct.len(), all.len(), "no name twice: {all:?}");
    // The numbers are unique over the module whatever the scope.
    let locals: Vec<&str> = all
        .iter()
        .map(|n| craft_core::hier_name::split_leaf(n).1)
        .filter(|l| l.starts_with('g'))
        .collect();
    let distinct: BTreeSet<&&str> = locals.iter().collect();
    assert_eq!(distinct.len(), locals.len(), "{locals:?}");
}

/// An RTL cell of an inlined body is kept by its full name: `u0/g0` stays out of the regions and
/// `u1/g0`, the same local name in another scope, is still a gate. A cell of a module without a
/// scope tree is kept by its local name in every scope.
#[test]
fn a_fixed_cell_of_a_body_is_kept_by_its_full_name_and_not_by_its_leaf() {
    let db = flat();
    let snap = db.snapshot();
    let d = &snap.design;
    let all = region_gates(d, top(d), &none()).unwrap();
    let names: Vec<String> = all.iter().map(|g| inst_name(d, g.inst)).collect();
    assert!(
        names.iter().any(|n| n == "u1/g0") && names.iter().any(|n| n == "u2/g0"),
        "{names:?}"
    );
    let mut fixed = FixedCells::default();
    fixed.insert_exact("u1/g0");
    let rest: Vec<String> = region_gates(d, top(d), &fixed)
        .unwrap()
        .iter()
        .map(|g| inst_name(d, g.inst))
        .collect();
    assert_eq!(rest.len(), names.len() - 1, "{rest:?}");
    assert!(rest.iter().any(|n| n == "u2/g0"), "{rest:?}");
    assert!(!rest.iter().any(|n| n == "u1/g0"), "{rest:?}");
    // By local name, every scope loses its `g0`.
    let mut by_leaf = FixedCells::default();
    by_leaf.insert_leaf("g0");
    let rest: Vec<String> = region_gates(d, top(d), &by_leaf)
        .unwrap()
        .iter()
        .map(|g| inst_name(d, g.inst))
        .collect();
    assert!(!rest.iter().any(|n| n.ends_with("/g0")), "{rest:?}");
}
