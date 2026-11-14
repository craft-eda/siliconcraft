//! Tests of the origin attribute: the builder, the verifier and the carry through a splice.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use sc_core::id::{LibCellId, NameId};
use sc_db::DpRegionTable;

use crate::aiger::{JobSpec, export_job, read, splice_job, splice_job_scoped};
use crate::origin::ParentRows;
use crate::*;

fn regions() -> DpRegionTable {
    let mut t = DpRegionTable::default();
    t.name.push(NameId::new(0));
    t.alive.push(true);
    t
}

fn codes(ir: &BitIr) -> Vec<String> {
    verify(ir, &regions())
        .diags
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn code<T: std::fmt::Debug>(r: Result<T, sc_api::diag::Diagnostic>) -> String {
    r.unwrap_err().code().as_str().to_owned()
}

// ---- the builder ----

#[test]
fn every_row_starts_in_the_scope_of_its_module() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    ir.add_input(leaf, "x", 0).unwrap();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let g = ir.and(m, a, a.not(), None).unwrap();
    let spec = DffSpec {
        clk: a,
        d: g,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(m, spec, "q", None).unwrap();
    let (c, outs) = ir
        .cell(m, CellKind::HalfAdder, LibCellId::new(0), &[a, g], None)
        .unwrap();
    let (i, io) = ir.inst(m, leaf, "u", &[a]).unwrap();
    assert_eq!(ir.module_scopes(m), 1);
    for l in [a, g, q, outs[0], outs[1]] {
        assert_eq!(ir.node_origin(l.node()), 0);
    }
    assert_eq!(io, Vec::<Lit>::new());
    assert_eq!((ir.cell_origin(c), ir.inst_origin(i)), (0, 0));
    assert!(verify(&ir, &regions()).is_ok());
}

#[test]
fn an_origin_is_a_scope_of_the_module() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let a = ir.add_input(m, "a", 0).unwrap();
    let g = ir.and(m, a, a.not(), None).unwrap();
    assert_eq!(code(ir.set_node_origin(g.node(), 1)), "BIT0115");
    ir.set_module_scopes(m, 3).unwrap();
    ir.set_node_origin(g.node(), 2).unwrap();
    assert_eq!(ir.node_origin(g.node()), 2);
    assert_eq!(code(ir.set_node_origin(g.node(), 3)), "BIT0115");
    assert_eq!(ir.node_origin(g.node()), 2);
    // The count cannot drop below an origin in use, or to 0.
    assert_eq!(code(ir.set_module_scopes(m, 2)), "BIT0115");
    assert_eq!(code(ir.set_module_scopes(m, 0)), "BIT0115");
    ir.set_node_origin(g.node(), 0).unwrap();
    ir.set_module_scopes(m, 1).unwrap();
    // A module that does not exist takes no count.
    assert!(ir.set_module_scopes(BModuleId::new(9), 2).is_err());
}

#[test]
fn the_outputs_of_a_cell_and_an_instance_follow_their_row() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let x = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, x).unwrap();
    ir.add_output(leaf, "z", 0, x.not()).unwrap();
    let m = ir.add_module("m");
    ir.set_module_scopes(m, 4).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let (c, outs) = ir
        .cell(m, CellKind::HalfAdder, LibCellId::new(0), &[a, a], None)
        .unwrap();
    let (i, io) = ir.inst(m, leaf, "u", &[a]).unwrap();
    assert_eq!(io.len(), 2);
    // Setting an output sets the row and so its siblings.
    ir.set_node_origin(outs[1].node(), 3).unwrap();
    assert_eq!(ir.cell_origin(c), 3);
    assert_eq!(ir.node_origin(outs[0].node()), 3);
    ir.set_inst_origin(i, 2).unwrap();
    assert_eq!(ir.node_origin(io[0].node()), 2);
    assert_eq!(ir.node_origin(io[1].node()), 2);
    ir.set_cell_origin(c, 1).unwrap();
    assert_eq!(ir.node_origin(outs[1].node()), 1);
    assert_eq!(code(ir.set_cell_origin(c, 4)), "BIT0115");
    assert_eq!(code(ir.set_inst_origin(i, 4)), "BIT0115");
    assert!(verify(&ir, &regions()).is_ok());
}

// ---- the verifier ----

fn two_scopes() -> (BitIr, BModuleId, Lit, CellId, BInstId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let x = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, x).unwrap();
    let m = ir.add_module("m");
    ir.set_module_scopes(m, 2).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let g = ir.and(m, a, a.not(), None).unwrap();
    let (c, _) = ir
        .cell(m, CellKind::HalfAdder, LibCellId::new(0), &[a, g], None)
        .unwrap();
    let (i, _) = ir.inst(m, leaf, "u", &[a]).unwrap();
    (ir, m, g, c, i)
}

#[test]
fn the_verifier_names_an_origin_outside_the_scopes() {
    let (ir, _, g, c, i) = two_scopes();
    assert_eq!(codes(&ir), Vec::<String>::new());
    let mut bad = ir.clone();
    bad.nodes.origin.set(g.node().raw(), 2);
    assert_eq!(codes(&bad), ["BIT0115"]);
    let mut bad = ir.clone();
    bad.cells.origin.set(c.raw(), 2);
    assert_eq!(codes(&bad), ["BIT0115"]);
    let mut bad = ir.clone();
    bad.insts.origin.set(i.raw(), 2);
    assert_eq!(codes(&bad), ["BIT0115"]);
    // A dead row is checked as well: the loader keeps dead rows.
    let mut bad = ir.clone();
    bad.nodes.origin.set(g.node().raw(), 2);
    bad.nodes.alive.set(g.node().raw(), false);
    assert!(codes(&bad).contains(&"BIT0115".to_owned()));
}

#[test]
fn the_verifier_names_a_derived_origin_that_is_stored() {
    let (ir, m, _, _, _) = two_scopes();
    let out = ir
        .nodes_of(m)
        .into_iter()
        .find(|n| ir.node_kind(*n) == NodeKind::CellOut)
        .unwrap();
    let mut bad = ir.clone();
    bad.nodes.origin.set(out.raw(), 1);
    assert_eq!(codes(&bad), ["BIT0115"]);
    let mut bad = ir.clone();
    bad.nodes.origin.set(0, 1);
    assert_eq!(codes(&bad), ["BIT0115"]);
    let mut bad = ir.clone();
    bad.modules.scopes.set(m.raw(), 0);
    assert_eq!(codes(&bad), ["BIT0115"]);
}

// ---- the carry through a splice ----

/// Parent rows of the scopes: 0 is the root, 1 and 2 hang on it, 3 and 4 on 1, 5 on 2.
const TREE: [u32; 6] = [u32::MAX, 0, 0, 1, 1, 2];

struct Fix {
    ir: BitIr,
    m: BModuleId,
    inputs: Vec<Lit>,
    out: Lit,
}

/// `((a & b) & c) & d` with the origins 3, 4 and 5, read by one output port.
fn chain() -> Fix {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    ir.set_module_scopes(m, 6).unwrap();
    let inputs: Vec<Lit> = ["a", "b", "c", "d"]
        .iter()
        .map(|n| ir.add_input(m, n, 0).unwrap())
        .collect();
    let g1 = ir.and(m, inputs[0], inputs[1], None).unwrap();
    let g2 = ir.and(m, g1, inputs[2], None).unwrap();
    let g3 = ir.and(m, g2, inputs[3], None).unwrap();
    for (g, o) in [(g1, 3), (g2, 4), (g3, 5)] {
        ir.set_node_origin(g.node(), o).unwrap();
    }
    ir.add_output(m, "y", 0, g3).unwrap();
    Fix {
        ir,
        m,
        inputs,
        out: g3,
    }
}

/// The origins of the live gates of `m` in node order.
fn gate_origins(ir: &BitIr, m: BModuleId) -> Vec<u32> {
    ir.nodes_of(m)
        .into_iter()
        .filter(|n| ir.is_alive(*n) && ir.node_kind(*n) == NodeKind::And)
        .map(|n| ir.node_origin(n))
        .collect()
}

/// The literal the last output port of `m` reads.
fn driver(ir: &BitIr, m: BModuleId) -> Lit {
    let p = ir.ports_of(m).into_iter().last().unwrap();
    Lit::from_raw(*ir.ports.driver.get(p.raw()))
}

#[test]
fn three_identity_rounds_move_no_origin() {
    let mut f = chain();
    let want = vec![3, 4, 5];
    assert_eq!(gate_origins(&f.ir, f.m), want);
    for round in 0..3 {
        let job = JobSpec {
            module: f.m,
            region: None,
            inputs: f.inputs.clone(),
            outputs: vec![driver(&f.ir, f.m)],
        };
        let (aig, _) = export_job(&f.ir, &job).unwrap();
        let stats = splice_job_scoped(&mut f.ir, &job, &aig, &ParentRows(&TREE)).unwrap();
        assert_eq!((stats.added, stats.removed), (3, 3), "round {round}");
        assert_eq!(gate_origins(&f.ir, f.m), want, "round {round}");
        assert!(verify(&f.ir, &regions()).is_ok());
    }
    // The output is a new node: the old gates are dead.
    assert_ne!(driver(&f.ir, f.m).node(), f.out.node());
}

#[test]
fn the_splice_without_a_tree_carries_origins_too() {
    let mut f = chain();
    let job = JobSpec {
        module: f.m,
        region: None,
        inputs: f.inputs.clone(),
        outputs: vec![f.out],
    };
    let (aig, _) = export_job(&f.ir, &job).unwrap();
    splice_job(&mut f.ir, &job, &aig).unwrap();
    assert_eq!(gate_origins(&f.ir, f.m), [3, 4, 5]);
}

/// The AIG `(a & b) & (c & d)`: the first gate is the old first gate again.
const REBALANCED: &str = "aag 7 4 0 1 3\n2\n4\n6\n8\n14\n10 2 4\n12 6 8\n14 10 12\n";

#[test]
fn a_changed_gate_takes_the_origin_of_the_root_it_serves() {
    let mut f = chain();
    let job = JobSpec {
        module: f.m,
        region: None,
        inputs: f.inputs.clone(),
        outputs: vec![f.out],
    };
    let aig = read(REBALANCED.as_bytes(), "t").unwrap();
    splice_job_scoped(&mut f.ir, &job, &aig, &ParentRows(&TREE)).unwrap();
    // `a & b` is kept (3); `c & d` is new and serves the root (5); the root keeps 5.
    assert_eq!(gate_origins(&f.ir, f.m), [3, 5, 5]);
}

/// Two outputs of the scopes 3 and 4 read one xor; the answer reads one new and in its place.
fn shared() -> (BitIr, JobSpec) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    ir.set_module_scopes(m, 6).unwrap();
    let [a, b, c, d] = ["a", "b", "c", "d"].map(|n| ir.add_input(m, n, 0).unwrap());
    let s = ir.xor(m, c, d, None).unwrap();
    let o1 = ir.and(m, a, s, None).unwrap();
    let o2 = ir.and(m, b, s, None).unwrap();
    ir.set_node_origin(o1.node(), 3).unwrap();
    ir.set_node_origin(o2.node(), 4).unwrap();
    ir.add_output(m, "y", 0, o1).unwrap();
    ir.add_output(m, "z", 0, o2).unwrap();
    let job = JobSpec {
        module: m,
        region: None,
        inputs: vec![a, b, c, d],
        outputs: vec![o1, o2],
    };
    (ir, job)
}

/// 10 = c & d, 12 = a & 10, 14 = b & 10.
const SHARED_ANSWER: &[u8] = b"aag 7 4 0 2 3\n2\n4\n6\n8\n12\n14\n10 6 8\n12 2 10\n14 4 10\n";

#[test]
fn a_gate_shared_by_roots_of_two_scopes_takes_their_lowest_common_ancestor() {
    let (mut ir, job) = shared();
    let aig = read(SHARED_ANSWER, "t").unwrap();
    splice_job_scoped(&mut ir, &job, &aig, &ParentRows(&TREE)).unwrap();
    let m = job.module;
    // Scopes 3 and 4 both hang on 1: the shared gate takes 1, the roots keep 3 and 4.
    assert_eq!(gate_origins(&ir, m), [1, 3, 4]);
}

#[test]
fn the_tree_stored_with_the_module_gives_the_common_parent_of_two_siblings() {
    let (mut ir, job) = shared();
    let m = job.module;
    ir.set_scope_tree(m, &TREE, &["", "a", "b", "c", "d", "e"])
        .unwrap();
    // A second set is refused, and the stored tree is the one given.
    assert!(
        ir.set_scope_tree(m, &TREE, &["", "a", "b", "c", "d", "e"])
            .is_err()
    );
    let (parents, names) = ir.scope_tree(m).unwrap();
    assert_eq!(parents, TREE);
    assert_eq!(ir.str(names[3]), "c");
    let trees = ir.scope_trees();
    let tree = trees
        .get(&m.raw())
        .map_or(crate::ModuleScopes::Flat, |v| crate::ModuleScopes::Rows(v));
    let aig = read(SHARED_ANSWER, "t").unwrap();
    splice_job_scoped(&mut ir, &job, &aig, &tree).unwrap();
    // The siblings 3 and 4 hang on 1: the shared gate takes 1, not the module.
    assert_eq!(gate_origins(&ir, m), [1, 3, 4]);
    // A tree whose parent is not a smaller scope is refused.
    let (mut other, job2) = shared();
    assert_eq!(
        other
            .set_scope_tree(
                job2.module,
                &[u32::MAX, 2, 0, 1, 1, 2],
                &["", "", "", "", "", ""]
            )
            .unwrap_err()
            .code()
            .as_str(),
        "BIT0115"
    );
}

#[test]
fn without_a_tree_the_common_ancestor_is_the_module() {
    let (mut ir, job) = shared();
    let aig = read(SHARED_ANSWER, "t").unwrap();
    splice_job(&mut ir, &job, &aig).unwrap();
    assert_eq!(gate_origins(&ir, job.module), [0, 3, 4]);
}
