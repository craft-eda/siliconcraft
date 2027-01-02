//! Tests of the flat copy that stops at modules (`FlatPlan::new_with` with a stop set) and of
//! the write-back of the partial copy (`BitIr::replace_body`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: the fixtures name their nodes by one letter"
)]

use craft_bit::flat::{FlatPlan, Serial, inline_all};
use craft_bit::{BModuleId, BitIr, DffSpec, NodeKind, verify};

/// `leaf(a, b)`: a flop on `a ^ b`; `mid(a, b)`: two leaves in series; `wrap(a, b)`: one `mid`;
/// `top(a, b)`: one `mid` and one `wrap`, summed.
fn design(deep: bool) -> (BitIr, BModuleId, BModuleId, BModuleId, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let x = ir.xor(leaf, a, b, None).unwrap();
    let (_, q) = ir
        .dff(
            leaf,
            DffSpec {
                clk,
                d: x,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "q",
            None,
        )
        .unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let mid = ir.add_module("mid");
    let clk = ir.add_input(mid, "clk", 0).unwrap();
    let a = ir.add_input(mid, "a", 0).unwrap();
    let b = ir.add_input(mid, "b", 0).unwrap();
    let (_, o1) = ir.inst(mid, leaf, "l1", &[clk, a, b]).unwrap();
    let (_, o2) = ir.inst(mid, leaf, "l2", &[clk, o1[0], b]).unwrap();
    ir.add_output(mid, "y", 0, o2[0]).unwrap();
    let wrap = ir.add_module("wrap");
    let clk = ir.add_input(wrap, "clk", 0).unwrap();
    let a = ir.add_input(wrap, "a", 0).unwrap();
    let b = ir.add_input(wrap, "b", 0).unwrap();
    // With `deep` the wrap holds a mid (a stop module below a copied module), else a leaf.
    let (_, o) = if deep {
        ir.inst(wrap, mid, "m", &[clk, a, b]).unwrap()
    } else {
        ir.inst(wrap, leaf, "m", &[clk, a, b]).unwrap()
    };
    ir.add_output(wrap, "y", 0, o[0].not()).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let (_, m1) = ir.inst(top, mid, "m1", &[clk, a, b]).unwrap();
    let (_, w1) = ir.inst(top, wrap, "w1", &[clk, m1[0], b]).unwrap();
    let s = ir.and(top, m1[0], w1[0], None).unwrap();
    ir.add_output(top, "y", 0, s).unwrap();
    (ir, top, mid, wrap, leaf)
}

/// The registers by name and the number of nodes of each kind: what does not depend on the
/// order the occurrences are copied in.
fn shape(ir: &BitIr) -> (Vec<String>, [usize; 3]) {
    let m = ir.modules()[0];
    let nodes = ir.nodes_of(m);
    let mut names: Vec<String> = nodes
        .iter()
        .filter_map(|&n| ir.seq_of(n))
        .map(|s| ir.str(ir.seq_name(s)).to_owned())
        .collect();
    names.sort();
    let count = |k: NodeKind| nodes.iter().filter(|&&n| ir.node_kind(n) == k).count();
    (
        names,
        [
            count(NodeKind::And),
            count(NodeKind::Xor),
            count(NodeKind::Dff),
        ],
    )
}

fn partial(ir: &BitIr, m: BModuleId, stop: &[BModuleId]) -> BitIr {
    let plan = FlatPlan::new_with(ir, m, &Serial, None, stop).unwrap();
    plan.build(&Serial, None).unwrap()
}

#[test]
fn an_instance_of_a_stop_module_stays_an_instance_with_its_path() {
    let (ir, top, mid, _, _) = design(true);
    let plan = FlatPlan::new_with(&ir, top, &Serial, None, &[mid]).unwrap();
    // The top and the wrap; the two mids are not occurrences.
    assert_eq!(plan.occurrences(), 2);
    let part = plan.build(&Serial, None).unwrap();
    let m = part.modules()[0];
    let insts = part.insts_of(m);
    let mut names: Vec<&str> = insts.iter().map(|&i| part.str(part.inst_name(i))).collect();
    names.sort_unstable();
    assert_eq!(names, ["m1", "w1/m"]);
    assert!(insts.iter().all(|&i| part.inst_callee(i) == mid));
    // No register of the leaves is copied: they are below the stop module.
    assert!(
        part.nodes_of(m)
            .iter()
            .all(|&n| !matches!(part.node_kind(n), NodeKind::Dff))
    );
    let outs = part
        .nodes_of(m)
        .iter()
        .filter(|&&n| part.node_kind(n) == NodeKind::InstOut)
        .count();
    assert_eq!(outs, 2);
}

#[test]
fn with_no_stop_the_copy_has_no_instance() {
    let (ir, top, _, _, _) = design(true);
    let part = partial(&ir, top, &[]);
    assert_eq!(part.insts_of(part.modules()[0]), []);
}

#[test]
fn the_partial_copy_written_back_flattens_to_the_flat_copy() {
    let (ir, top, mid, _, _) = design(false);
    let (reference, _) = inline_all(&ir, top).unwrap();
    for stop in [vec![mid], vec![mid, top]] {
        let mut ir2 = ir.clone();
        let part = partial(&ir2, top, &stop);
        ir2.replace_body(top, &part).unwrap();
        let gone = ir2.retire_unreachable(top);
        // `wrap` is no longer instantiated; `mid` and `leaf` still are.
        assert_eq!(gone.len(), 1, "{gone:?}");
        let report = verify(&ir2, &craft_db::tables::DpRegionTable::default());
        let errors: Vec<_> = report
            .diags
            .iter()
            .filter(|d| d.severity() == craft_api::diag::Severity::Error)
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        let (again, _) = inline_all(&ir2, top).unwrap();
        assert_eq!(shape(&again), shape(&reference));
    }
}

#[test]
fn the_written_back_body_keeps_the_module_of_each_scope() {
    let (ir, top, mid, _, _) = design(false);
    let mut ir2 = ir.clone();
    let part = partial(&ir2, top, &[mid]);
    let pm = part.modules()[0];
    let names = |b: &BitIr, m| -> Vec<Option<String>> {
        b.scope_modules(m)
            .iter()
            .map(|s| s.map(|s| b.str(s).to_owned()))
            .collect()
    };
    let want = names(&part, pm);
    assert!(
        want.iter().any(Option::is_some),
        "the copy names no module: {want:?}"
    );
    ir2.replace_body(top, &part).unwrap();
    assert_eq!(names(&ir2, top), want);
}
