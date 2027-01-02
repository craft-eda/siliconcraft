#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]
//! Tests of the parallel flat copy: the same body at any thread count, the origin and the region
//! tags of the rows, and the cells of two occurrences of one module.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use craft_core::id::{DpRegionId, LibCellId};

use crate::flat::{FlatPlan, Par, Serial, split_parts};
use crate::flat_refusal_tests::{hand_design, leaf_and_mid, same_behaviour};
use crate::*;

/// A map on `n` threads that take the next index from a counter, so the order of the work
/// changes from run to run and the results are put back in index order.
pub(crate) struct Threads(pub(crate) usize);

impl Par for Threads {
    #[allow(
        clippy::disallowed_methods,
        reason = "craft-bit is below the kernel; the test map takes work from a counter on purpose, so the schedule changes from run to run, and puts the results back by index"
    )]
    fn map<R: Send, F: Fn(usize) -> R + Sync>(&self, n: usize, f: F) -> Vec<R> {
        let next = AtomicUsize::new(0);
        let out: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..self.0 {
                s.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= n {
                            break;
                        }
                        let r = f(i);
                        out.lock().unwrap().push((i, r));
                    }
                });
            }
        });
        let mut v = out.into_inner().unwrap();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|x| x.1).collect()
    }

    #[allow(
        clippy::disallowed_methods,
        reason = "the test map takes parts from a shared iterator on purpose, so the schedule changes from run to run, and puts the results back by part"
    )]
    fn parts_mut<T: Send, R: Send, F: Fn(usize, &mut [T]) -> R + Sync>(
        &self,
        data: &mut [T],
        bounds: &[usize],
        f: F,
    ) -> Vec<R> {
        let todo = Mutex::new(split_parts(data, bounds).into_iter().enumerate());
        let out: Mutex<Vec<(usize, R)>> = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..self.0 {
                s.spawn(|| {
                    loop {
                        let next = todo.lock().unwrap().next();
                        let Some((i, part)) = next else { break };
                        let r = f(i, part);
                        out.lock().unwrap().push((i, r));
                    }
                });
            }
        });
        let mut v = out.into_inner().unwrap();
        v.sort_by_key(|x| x.0);
        v.into_iter().map(|x| x.1).collect()
    }
}

/// A top with `copies` instances of `mid` (two leaves each), each fed by the inputs of the top
/// (every third one with a complemented `b`) and with its own output ports. More than one block
/// of 65,536 rows once flat.
fn wide(copies: usize, tags: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let tags = tags.then_some([DpRegionId::new(0), DpRegionId::new(1)]);
    let (_, mid) = leaf_and_mid(&mut ir, tags);
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    for i in 0..copies {
        let bb = if i % 3 == 0 { b.not() } else { b };
        let (_, o) = ir.inst(top, mid, &format!("m{i}"), &[clk, a, bb]).unwrap();
        ir.add_output(top, &format!("y{i}"), 0, o[0]).unwrap();
        ir.add_output(top, &format!("z{i}"), 0, o[1].not()).unwrap();
    }
    (ir, top)
}

#[test]
fn the_flat_body_is_the_same_at_any_thread_count() {
    for tags in [false, true] {
        let (ir, top) = wide(25_000, tags);
        let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
        let base = tags.then_some(7);
        let one = plan.build(&Serial, base).unwrap();
        // More than one block of rows: the blocks are made apart.
        assert!(one.node_count() > 2 * 65_536, "{}", one.node_count());
        for t in [1, 4, 16] {
            let par = FlatPlan::new(&ir, top, &Threads(t)).unwrap();
            let many = par.build(&Threads(t), base).unwrap();
            assert!(one.content_eq(&many), "{t} threads, tags {tags}");
            assert_eq!(par.region_count(), plan.region_count());
        }
    }
}

#[test]
fn a_wide_flat_body_behaves_as_the_hierarchy() {
    let (ir, top) = wide(300, false);
    let plan = FlatPlan::new(&ir, top, &Threads(4)).unwrap();
    let flat = plan.build(&Threads(4), None).unwrap();
    let fm = flat.modules()[0];
    assert!(same_behaviour((&ir, top), (&flat, fm)));
}

/// The path of the scope of `n`, the name of a flat sequential element without its last part.
fn parent_of_name(name: &str) -> &str {
    name.rsplit_once('/').map_or("", |x| x.0)
}

/// The plan lists the occurrences as the one walk of `craft-db` does: the same modules, parents and
/// paths, in the same order (the walk is the reference of the table).
#[test]
fn the_plan_lists_the_occurrences_of_the_one_walk() {
    // A tree with a dead instance row: neither side lists it.
    let (mut dead, dtop) = wide(3, false);
    let mid = dead
        .modules()
        .into_iter()
        .find(|&m| dead.module_name(m) == "mid")
        .unwrap();
    let ins: Vec<_> = ["k", "p", "q"]
        .iter()
        .map(|n| dead.add_input(dtop, n, 0).unwrap())
        .collect();
    let (gone, _) = dead.inst(dtop, mid, "gone", &ins).unwrap();
    dead.kill_inst(gone).unwrap();
    for (ir, top) in [hand_design(false), wide(5, false), (dead, dtop)] {
        let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
        let walk = craft_db::occurrence::occurrences(&ir.hier(top));
        assert_eq!(walk.cuts(), []);
        assert!((0..u32::try_from(walk.len()).unwrap()).all(|o| walk.name(o) != "gone"));
        assert_eq!(plan.occurrences(), walk.len() as u64);
        assert_eq!(plan.origin_parents(), walk.parents());
        for (o, &m) in (0u32..).zip(walk.modules()) {
            assert_eq!(plan.module(o), m, "{o}");
            assert_eq!(plan.path(o), walk.path(o).unwrap().as_flat(), "{o}");
        }
    }
}

#[test]
fn every_row_carries_the_occurrence_it_came_from() {
    let (ir, top) = hand_design(false);
    let plan = FlatPlan::new(&ir, top, &Threads(4)).unwrap();
    let flat = plan.build(&Threads(4), None).unwrap();
    let m = flat.modules()[0];
    assert_eq!(flat.module_scopes(m), 7);
    // The elements: the flat name is the path of the scope and the name in the module.
    let mut seen = BTreeMap::new();
    for n in flat.nodes_of(m) {
        if let Some(s) = flat.seq_of(n) {
            let name = flat.str(flat.seq_name(s)).to_owned();
            let o = flat.node_origin(n);
            assert_eq!(plan.path(o), parent_of_name(&name), "{name}");
            seen.insert(name, o);
        }
    }
    let names: Vec<&str> = seen.keys().map(String::as_str).collect();
    assert_eq!(names, ["m1/l/q", "m2/l/q", "r", "u1/q", "u2/q"]);
    assert_eq!(seen["r"], 0);
    // The gates: each occurrence has the gates of its module, and no other.
    let mut per: BTreeMap<u32, usize> = BTreeMap::new();
    for n in flat.nodes_of(m) {
        if matches!(
            flat.node_kind(n),
            NodeKind::And | NodeKind::Xor | NodeKind::Dff
        ) {
            *per.entry(flat.node_origin(n)).or_default() += 1;
        }
    }
    for o in 0..7 {
        let module = plan.module(o);
        let gates = ir
            .nodes_of(module)
            .into_iter()
            .filter(|&n| {
                matches!(
                    ir.node_kind(n),
                    NodeKind::And | NodeKind::Xor | NodeKind::Dff
                )
            })
            .count();
        assert_eq!(
            per[&o],
            gates,
            "{} ({})",
            plan.path(o),
            ir.module_name(module)
        );
    }
    // The scope tree is the instance tree, stored with the module, depth first.
    let (stored, names) = flat.scope_tree(m).unwrap();
    assert_eq!(stored, plan.origin_parents());
    for o in 1..7_u32 {
        assert!(stored[o as usize] < o);
        let path = plan.path(o);
        assert_eq!(
            flat.str(names[o as usize]),
            path.rsplit('/').next().unwrap()
        );
    }
    // Each scope also names the module the occurrence was an instance of.
    let modules = flat.scope_modules(m);
    assert_eq!(modules.len(), 7);
    for (o, name) in modules.iter().enumerate() {
        let want = ir.module_name(plan.module(u32::try_from(o).unwrap()));
        assert_eq!(flat.str(name.expect("a module name")), want, "scope {o}");
    }
    let parents = plan.origin_parents();
    assert_eq!(parents[0], u32::MAX);
    for o in 1..7_u32 {
        let (parent, own) = (plan.path(parents[o as usize]), plan.path(o));
        assert_eq!(parent_of_name(&own), parent);
    }
}

#[test]
fn the_regions_of_two_occurrences_of_one_module_are_two_regions() {
    let mut ir = BitIr::new();
    let (leaf, _) = leaf_and_mid(&mut ir, Some([DpRegionId::new(3), DpRegionId::new(5)]));
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let tie = [Lit::TRUE, Lit::FALSE, Lit::FALSE];
    let (_, u1) = ir
        .inst(top, leaf, "u1", &[[clk, a, b].as_slice(), &tie].concat())
        .unwrap();
    let (_, u2) = ir
        .inst(top, leaf, "u2", &[[clk, a, b].as_slice(), &tie].concat())
        .unwrap();
    ir.add_output(top, "y", 0, u1[0]).unwrap();
    ir.add_output(top, "z", 0, u2[0]).unwrap();
    let plan = FlatPlan::new(&ir, top, &Threads(4)).unwrap();
    assert_eq!(plan.region_count(), 4);
    let mut list = Vec::new();
    plan.for_each_region(|o, old| list.push((o, old.raw())));
    // The top has no tag; each leaf has the tags 3 and 5.
    assert_eq!(list, [(1, 3), (1, 5), (2, 3), (2, 5)]);
    let base = 40;
    let flat = plan.build(&Threads(4), Some(base)).unwrap();
    let m = flat.modules()[0];
    // Every tagged gate has the new id of its occurrence and old tag.
    let mut tagged = 0;
    for n in flat.nodes_of(m) {
        let tag = flat.node_dp_region(n);
        if let Some(t) = tag {
            tagged += 1;
            let (o, old) = list[(t.raw() - base) as usize];
            assert_eq!(flat.node_origin(n), o, "{n}");
            let kind = flat.node_kind(n);
            assert!(matches!(kind, NodeKind::Xor | NodeKind::And));
            // The xor `a ^ b` has the old tag 3, the and of the data input 5.
            assert_eq!(old, if kind == NodeKind::Xor { 3 } else { 5 }, "{n}");
        }
    }
    // Two tagged gates in each of the two leaves.
    assert_eq!(tagged, 4);
    // Without a base no tag is carried.
    let untagged = plan.build(&Serial, None).unwrap();
    assert!(
        untagged
            .nodes_of(untagged.modules()[0])
            .into_iter()
            .all(|n| untagged.node_dp_region(n).is_none())
    );
}

/// `leaf(x)` has the fixed cell `f` (`x` on master pin 3, output on pin 7) and the flop `q`
/// fed by it; `top` has `u1` on `x` and `u2` on the complement of the output of `u1`.
fn fixed_pair() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let x = ir.add_input(leaf, "x", 0).unwrap();
    let (_, o) = ir
        .fixed_cell(leaf, LibCellId::new(2), "f", &[(3, x)], &[7], None)
        .unwrap();
    let spec = DffSpec {
        clk,
        d: o[0],
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec, "q", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, u1) = ir.inst(top, leaf, "u1", &[clk, x]).unwrap();
    let (_, u2) = ir.inst(top, leaf, "u2", &[clk, u1[0].not()]).unwrap();
    ir.add_output(top, "y", 0, u2[0]).unwrap();
    (ir, top)
}

#[test]
fn the_fixed_cells_of_two_occurrences_keep_their_pins_and_names() {
    let (ir, top) = fixed_pair();
    let plan = FlatPlan::new(&ir, top, &Threads(4)).unwrap();
    let flat = plan.build(&Threads(4), None).unwrap();
    let m = flat.modules()[0];
    let cells = flat.cells_of(m);
    assert_eq!(cells.len(), 2);
    let by_name: BTreeMap<String, CellId> = cells
        .iter()
        .map(|&c| (flat.str(flat.cell_name(c)).to_owned(), c))
        .collect();
    assert_eq!(by_name.keys().collect::<Vec<_>>(), ["u1/f", "u2/f"]);
    let x = Lit::from_raw(*flat.ports.driver.get(flat.ports_of(m)[1].raw()));
    let (u1, u2) = (by_name["u1/f"], by_name["u2/f"]);
    for (c, o) in [(u1, 1), (u2, 2)] {
        assert_eq!(flat.cell_kind(c), CellKind::Fixed);
        assert_eq!(flat.cell_libcell(c), LibCellId::new(2));
        assert_eq!(flat.cell_master_pins(c), (vec![3], vec![7]));
        assert_eq!(flat.cell_origin(c), o);
        assert_eq!(plan.path(o), format!("u{o}"));
    }
    // `u1/f` reads `x`; `u2/f` reads the complement of the flop of `u1`.
    assert_eq!(flat.cell_inputs(u1), [x]);
    let q1 = flat
        .nodes_of(m)
        .into_iter()
        .find(|&n| {
            flat.seq_of(n)
                .is_some_and(|s| flat.str(flat.seq_name(s)) == "u1/q")
        })
        .unwrap();
    assert_eq!(flat.cell_inputs(u2), [Lit::new(q1, true)]);
    assert!(sc_bit_verifies(&flat));
}

fn sc_bit_verifies(ir: &BitIr) -> bool {
    let dp = craft_db::DpRegionTable::default();
    verify(ir, &dp)
        .diags
        .iter()
        .all(|d| d.severity() != craft_api::diag::Severity::Error)
}

/// `fa(clk, a, b, c)`: a full adder cell and a flop on its sum; the outputs are the flop and the
/// carry. `top(clk, a, b, cin)`: `copies` of it in series on the carry (with complements on
/// the bindings), and the parity of their flops (an XOR chain with complements).
fn adder_chain(copies: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let fa = ir.add_module("fa");
    let clk = ir.add_input(fa, "clk", 0).unwrap();
    let a = ir.add_input(fa, "a", 0).unwrap();
    let b = ir.add_input(fa, "b", 0).unwrap();
    let c = ir.add_input(fa, "c", 0).unwrap();
    let (_, o) = ir
        .cell(fa, CellKind::FullAdder, LibCellId::new(0), &[a, b, c], None)
        .unwrap();
    let spec = DffSpec {
        clk,
        d: o[0],
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(fa, spec, "q", None).unwrap();
    ir.add_output(fa, "y", 0, q).unwrap();
    ir.add_output(fa, "z", 0, o[1]).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let mut carry = ir.add_input(top, "cin", 0).unwrap();
    let mut parity = Lit::FALSE;
    for i in 0..copies {
        let ai = if i % 2 == 0 { a } else { a.not() };
        let (_, o) = ir
            .inst(top, fa, &format!("f{i}"), &[clk, ai, b, carry])
            .unwrap();
        carry = if i % 3 == 0 { o[1].not() } else { o[1] };
        let flop = if i % 4 == 1 { o[0].not() } else { o[0] };
        parity = ir.xor(top, parity, flop, None).unwrap();
    }
    ir.add_output(top, "p", 0, parity).unwrap();
    ir.add_output(top, "c", 0, carry).unwrap();
    (ir, top)
}

/// `xs(x, a)`: an XOR chain of `len` gates on `x` and `a`, with a complement on every third.
/// `top(a, b)`: `copies` of it in series.
fn xor_chain(copies: usize, len: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let xs = ir.add_module("xs");
    let x = ir.add_input(xs, "x", 0).unwrap();
    let a = ir.add_input(xs, "a", 0).unwrap();
    let mut v = x;
    for k in 0..len {
        let op = if k % 3 == 0 { a.not() } else { a };
        v = ir.xor(xs, v, op, None).unwrap();
    }
    ir.add_output(xs, "y", 0, v).unwrap();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let mut v = ir.add_input(top, "b", 0).unwrap();
    for i in 0..copies {
        let (_, o) = ir.inst(top, xs, &format!("x{i}"), &[v, a]).unwrap();
        v = o[0];
    }
    ir.add_output(top, "y", 0, v).unwrap();
    (ir, top)
}

#[test]
fn blocks_of_any_size_give_the_same_body_with_cells_flops_and_chains() {
    for (ir, top) in [adder_chain(100), xor_chain(6, 500), wide(40, true)] {
        let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
        let base = Some(3);
        let real = plan.build(&Serial, base).unwrap();
        for b in [1, 7, 64] {
            for t in [1, 4] {
                let got = plan.build_blocks(&Threads(t), base, b).unwrap();
                assert!(real.content_eq(&got), "blocks of {b}, {t} threads");
            }
        }
    }
}

#[test]
fn a_body_of_several_blocks_with_cells_and_flops_behaves_as_the_hierarchy() {
    let (ir, top) = adder_chain(100);
    let plan = FlatPlan::new(&ir, top, &Threads(4)).unwrap();
    // 100 adders and flops in blocks of 7: more than two blocks of nodes, of flops, of cells
    // and of cell pins.
    let flat = plan.build_blocks(&Threads(4), None, 7).unwrap();
    let fm = flat.modules()[0];
    assert!(flat.node_count() > 3 * 7);
    assert_eq!(flat.cells_of(fm).len(), 100);
    assert!(same_behaviour((&ir, top), (&flat, fm)));
    assert!(sc_bit_verifies(&flat));
}

#[test]
fn a_long_xor_chain_across_blocks_is_copied_with_its_polarity() {
    let (ir, top) = xor_chain(6, 500);
    for t in [1, 4] {
        let plan = FlatPlan::new(&ir, top, &Threads(t)).unwrap();
        let flat = plan.build_blocks(&Threads(t), None, 64).unwrap();
        let fm = flat.modules()[0];
        // 3,000 gates over 47 blocks of 64 rows, each walk a few bindings long.
        assert!(flat.node_count() > 3000);
        assert!(same_behaviour((&ir, top), (&flat, fm)));
    }
}

#[test]
fn the_body_is_in_the_layout_order_of_the_design() {
    // The inputs of the top first, then the occurrences depth first: for the chain of
    // adders each occurrence has one flop, in the order of the instances.
    let (ir, top) = adder_chain(30);
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    let flat = plan.build(&Serial, None).unwrap();
    let m = flat.modules()[0];
    let nodes = flat.nodes_of(m);
    let kinds: Vec<NodeKind> = nodes.iter().map(|&n| flat.node_kind(n)).collect();
    assert!(kinds[..4].iter().all(|k| *k == NodeKind::Input));
    let origins: Vec<u32> = nodes[4..]
        .iter()
        .filter(|&&n| flat.node_kind(n) == NodeKind::Dff)
        .map(|&n| flat.node_origin(n))
        .collect();
    assert_eq!(origins, (1..=30).collect::<Vec<u32>>());
}

#[test]
fn the_level_numbering_is_the_same_design_with_every_gate_after_its_operands() {
    let (ir, top) = adder_chain(30);
    let plan = FlatPlan::new(&ir, top, &Threads(4)).unwrap();
    let layout = plan.build_numbered(&Threads(4), None, 7, false).unwrap();
    let level = plan.build_numbered(&Threads(4), None, 7, true).unwrap();
    let (lm, vm) = (layout.modules()[0], level.modules()[0]);
    assert_eq!(layout.node_count(), level.node_count());
    assert!(same_behaviour((&ir, top), (&level, vm)));
    assert!(same_behaviour((&layout, lm), (&level, vm)));
    assert!(sc_bit_verifies(&level));
    // The numbers differ, and in the level numbering a gate reads only smaller numbers.
    let kinds = |b: &BitIr, m| -> Vec<NodeKind> {
        b.nodes_of(m).into_iter().map(|n| b.node_kind(n)).collect()
    };
    assert_ne!(kinds(&layout, lm), kinds(&level, vm));
    for n in level.nodes_of(vm) {
        if matches!(level.node_kind(n), NodeKind::And | NodeKind::Xor) {
            for f in level.fanins(n) {
                assert!(
                    f.node().raw() < n.raw(),
                    "gate {} reads {}",
                    n.raw(),
                    f.node().raw()
                );
            }
        }
    }
    // Two block sizes give the same level numbering.
    let again = plan.build_numbered(&Threads(1), None, 64, true).unwrap();
    assert!(again.content_eq(&level));
}

#[test]
fn a_loop_through_the_ports_of_instances_is_refused_with_its_message() {
    // Two pass-through instances that read each other: no gate, no register, no node on the
    // loop, so only the bindings show it.
    let mut ir = BitIr::new();
    let wire = ir.add_module("wire");
    let a = ir.add_input(wire, "a", 0).unwrap();
    ir.add_output(wire, "y", 0, a).unwrap();
    let top = ir.add_module("top");
    ir.add_input(top, "x", 0).unwrap();
    let (_, o1) = ir.inst(top, wire, "u1", &[Lit::TRUE]).unwrap();
    let (_, o2) = ir.inst(top, wire, "u2", &[o1[0]]).unwrap();
    ir.set_inst_input(BInstId::new(0), 0, o2[0]).unwrap();
    ir.add_output(top, "y", 0, o2[0]).unwrap();
    let e = FlatPlan::new(&ir, top, &Serial)
        .and_then(|p| p.build(&Serial, None))
        .unwrap_err();
    match e {
        crate::flat::FlatError::Refused(k, m) => {
            assert_eq!(k, crate::flat::FlatRefusal::Loop);
            assert!(
                m.contains("loop through") && m.contains("through the ports of its instances"),
                "{m}"
            );
        }
        crate::flat::FlatError::Build(d) => panic!("a builder error: {}", d.message),
    }
}

#[test]
fn the_roles_of_an_arithmetic_region_follow_it_into_each_occurrence() {
    use craft_db::Role;
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let r = DpRegionId::new(3);
    let y = ir.xor(leaf, a, b, Some(r)).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    ir.set_arith_ports(
        leaf,
        r,
        vec![(Role::A(0), a), (Role::B(0), b), (Role::Sum(0), y)],
    );
    let top = ir.add_module("top");
    let ta = ir.add_input(top, "a", 0).unwrap();
    let tb = ir.add_input(top, "b", 0).unwrap();
    let (_, u1) = ir.inst(top, leaf, "u1", &[ta, tb]).unwrap();
    let (_, u2) = ir.inst(top, leaf, "u2", &[ta, tb.not()]).unwrap();
    ir.add_output(top, "y", 0, u1[0]).unwrap();
    ir.add_output(top, "z", 0, u2[0]).unwrap();
    let plan = FlatPlan::new(&ir, top, &Threads(3)).unwrap();
    let base = 10;
    let flat = plan.build(&Threads(3), Some(base)).unwrap();
    let m = flat.modules()[0];
    let regions: Vec<_> = flat.arith_regions().collect();
    // One region for each occurrence, both in the flat module.
    assert_eq!(regions.len(), 2);
    let mut b_lits = Vec::new();
    for (k, (rm, region, ports)) in regions.iter().enumerate() {
        assert_eq!(*rm, m);
        assert_eq!(region.raw(), base + u32::try_from(k).unwrap());
        let get = |role: Role| ports.iter().find(|p| p.0 == role).unwrap().1;
        // The sum is the gate of the region; the operand bits are inputs of the top.
        let sum = get(Role::Sum(0));
        assert_eq!(flat.node_dp_region(sum.node()), Some(*region));
        assert_eq!(flat.node_kind(get(Role::A(0)).node()), NodeKind::Input);
        assert_eq!(flat.node_kind(get(Role::B(0)).node()), NodeKind::Input);
        b_lits.push(get(Role::B(0)));
    }
    // The second occurrence reads the complement of `b`.
    assert_eq!(b_lits[0].node(), b_lits[1].node());
    assert_ne!(b_lits[0], b_lits[1]);
    // The same flat body at any thread count; without a base there are no roles.
    let again = plan.build(&Serial, Some(base)).unwrap();
    assert!(flat.content_eq(&again));
    assert_eq!(
        plan.build(&Serial, None).unwrap().arith_regions().count(),
        0
    );
}
