//! The algorithms that read a network through the traits take the inputs the storage says it has
//! (`Storage::input_node`), not the nodes `1..=n`: a session of a Bit IR module has its cut points
//! (ports, register outputs) where the module has them, so a gate can come before an input.
//!
//! The module: inputs `clk`, `a`, `b` are nodes 1 to 3, `g = a & b` is node 4, the register `q`
//! (data `a`) is node 5, `h = g & q` is node 6. The inputs of the session are the nodes 1, 2, 3, 5.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use craft_bit::flat::Serial;
use craft_bit::{BitIr, DffSpec, Lit};
use craft_logic::cut::{CutOrder, CutParams, enumerate};
use craft_logic::{BitNet, Network, Storage, depth, isomorphic, levels};

/// `h = g & q` (or `g & !q`) with the gate made before the register or after it.
fn session(register_first: bool, negate_q: bool) -> BitNet<Box<BitIr>> {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let dff = |ir: &mut BitIr| {
        let spec = DffSpec {
            clk,
            d: a,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        ir.dff(m, spec, "r", None).unwrap().1
    };
    let (g, q): (Lit, Lit) = if register_first {
        let q = dff(&mut ir);
        (ir.and(m, a, b, None).unwrap(), q)
    } else {
        let g = ir.and(m, a, b, None).unwrap();
        (g, dff(&mut ir))
    };
    let q = if negate_q { q.not() } else { q };
    let h = ir.and(m, g, q, None).unwrap();
    ir.add_output(m, "h", 0, h).unwrap();
    BitNet::open_scratch(Box::new(ir), m, &Serial).unwrap().0
}

fn input_nodes(net: &BitNet<Box<BitIr>>) -> Vec<u32> {
    (0..net.num_inputs()).map(|i| net.input_node(i)).collect()
}

#[test]
fn the_inputs_of_a_session_are_where_the_module_has_them() {
    let net = session(false, false);
    assert_eq!(input_nodes(&net), [1, 2, 3, 5]);
    assert!(net.gate_of(4).is_some() && net.gate_of(6).is_some());
}

#[test]
fn the_cuts_of_a_gate_before_a_register_input_have_the_register_as_a_leaf() {
    let net = session(false, false);
    let st = enumerate(
        &net,
        CutParams {
            k: 4,
            limit: 8,
            order: CutOrder::Abc,
        },
    );
    let leaves = |n: u32| -> Vec<Vec<u32>> {
        st.get(n)
            .unwrap()
            .iter()
            .map(|c| c.leaves().to_vec())
            .collect()
    };
    // the gate is a gate: it has the cut over its operands, not only its own
    assert!(leaves(4).contains(&vec![2, 3]), "{:?}", leaves(4));
    // the register is a leaf of the reader, with the operands of the gate
    assert!(leaves(6).contains(&vec![2, 3, 5]), "{:?}", leaves(6));
    assert!(leaves(6).contains(&vec![4, 5]), "{:?}", leaves(6));
}

#[test]
fn levels_and_depth_count_from_the_inputs_of_the_session() {
    let net = session(false, false);
    let lv = levels(&net);
    assert_eq!((lv[4], lv[5], lv[6]), (1, 0, 2));
    assert_eq!(depth(&net), 2);
}

#[test]
fn isomorphic_pairs_the_inputs_by_their_place_among_the_inputs() {
    // the same network with the register made before the gate: the same inputs at other nodes
    let (a, b) = (session(false, false), session(true, false));
    assert_ne!(input_nodes(&a), input_nodes(&b));
    assert!(isomorphic(&a, &b));
    assert!(
        !isomorphic(&a, &session(false, true)),
        "polarity of the register"
    );
}
