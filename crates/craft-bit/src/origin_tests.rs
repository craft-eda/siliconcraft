//! Tests of the origin attribute: the builder, the verifier and the stored scope tree.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use craft_core::id::{LibCellId, NameId};
use craft_db::DpRegionTable;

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

fn code<T: std::fmt::Debug>(r: Result<T, craft_api::diag::Diagnostic>) -> String {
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

// ---- the stored scope tree ----

/// Parent rows of the scopes: 0 is the root, 1 and 2 hang on it, 3 and 4 on 1, 5 on 2.
const TREE: [u32; 6] = [u32::MAX, 0, 0, 1, 1, 2];

#[test]
fn the_tree_stored_with_the_module_is_set_once_and_refuses_a_parent_that_is_not_smaller() {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    ir.set_module_scopes(m, 6).unwrap();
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
    // A tree whose parent is not a smaller scope is refused.
    let mut other = BitIr::new();
    let m2 = other.add_module("m");
    other.set_module_scopes(m2, 6).unwrap();
    assert_eq!(
        other
            .set_scope_tree(m2, &[u32::MAX, 2, 0, 1, 1, 2], &["", "", "", "", "", ""])
            .unwrap_err()
            .code()
            .as_str(),
        "BIT0115"
    );
}

#[test]
fn the_scope_table_is_the_platform_scope_tree_with_dissolved_scopes() {
    use craft_core::scope::ScopeState;
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    ir.set_module_scopes(m, 3).unwrap();
    assert!(ir.scope_table(m).is_none(), "no tree, no table");
    ir.set_scope_tree(m, &[u32::MAX, 0, 1], &["", "u1", "v"])
        .unwrap();
    ir.set_scope_modules(m, &[None, Some("mid"), None]).unwrap();
    let t = ir.scope_table(m).unwrap();
    let paths: Vec<&str> = t
        .paths()
        .iter()
        .map(craft_core::hier_name::HierPath::as_flat)
        .collect();
    assert_eq!(paths, ["", "u1", "u1/v"]);
    // The top is the module itself, a scope the tree did not name has no module.
    let modules: Vec<&str> = t.rows().iter().map(|r| r.module.as_str()).collect();
    assert_eq!(modules, ["top", "mid", ""]);
    let states: Vec<ScopeState> = t.rows().iter().map(|r| r.state).collect();
    assert_eq!(
        states,
        [
            ScopeState::Kept,
            ScopeState::Dissolved,
            ScopeState::Dissolved
        ]
    );
    // A name that is no segment gives no table.
    let m2 = ir.add_module("bad");
    ir.set_module_scopes(m2, 2).unwrap();
    ir.set_scope_tree(m2, &[u32::MAX, 0], &["", "a/b"]).unwrap();
    assert!(ir.scope_table(m2).is_none());
}
