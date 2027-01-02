#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]
//! Tests of the flat copy.

use crate::flat::inline_all;
use crate::*;

/// `leaf(a, b)` is a flop on `a ^ b`; `top` has two leaves in series.
fn two_levels() -> (BitIr, BModuleId) {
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
    ir.add_output(leaf, "y", 0, q.not()).unwrap();
    let top = ir.add_module("top");
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let (_, o1) = ir.inst(top, leaf, "u1", &[clk, a, b]).unwrap();
    let (_, o2) = ir.inst(top, leaf, "u2", &[clk, o1[0], b]).unwrap();
    ir.add_output(top, "y", 0, o2[0]).unwrap();
    (ir, top)
}

#[test]
fn every_instance_is_copied_with_its_path_in_the_names() {
    let (ir, top) = two_levels();
    let (flat, stats) = inline_all(&ir, top).unwrap();
    assert_eq!(stats.occurrences, 3);
    let m = flat.modules()[0];
    assert_eq!(flat.insts_of(m), []);
    let nodes = flat.nodes_of(m);
    let xors = nodes
        .iter()
        .filter(|&&n| flat.node_kind(n) == NodeKind::Xor)
        .count();
    let mut dffs: Vec<String> = nodes
        .iter()
        .filter_map(|&n| flat.seq_of(n))
        .map(|s| flat.str(flat.seq_name(s)).to_owned())
        .collect();
    dffs.sort();
    assert_eq!(xors, 2);
    assert_eq!(dffs, ["u1/q", "u2/q"]);
}

#[test]
fn an_instance_that_feeds_its_own_input_leaves_no_live_placeholder() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    ir.add_output(leaf, "y0", 0, a).unwrap();
    ir.add_output(leaf, "y1", 0, b).unwrap();
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    // The second input is the complement of the first output: acyclic once flat.
    let (_, o) = ir.inst(top, leaf, "u", &[x, Lit::TRUE]).unwrap();
    ir.set_inst_input(BInstId::new(0), 1, o[0].not()).unwrap();
    ir.add_output(top, "y", 0, o[1]).unwrap();
    let (flat, _) = inline_all(&ir, top).unwrap();
    let m = flat.modules()[0];
    let p = flat.ports_of(m);
    let y = Lit::from_raw(*flat.ports.driver.get(p.last().unwrap().raw()));
    let x = Lit::from_raw(*flat.ports.driver.get(p[0].raw()));
    assert_eq!(y, x.not());
    assert!(
        flat.nodes_of(m)
            .iter()
            .all(|&n| flat.node_kind(n) == NodeKind::Input)
    );
}

#[test]
fn a_register_that_reads_itself_through_an_instance_is_copied() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let spec = DffSpec {
        clk,
        d: a,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (_, q) = ir.dff(leaf, spec, "r", None).unwrap();
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let c = ir.add_input(top, "clk", 0).unwrap();
    let (_, o) = ir.inst(top, leaf, "u", &[c, Lit::TRUE]).unwrap();
    // A toggle: the data input is the complement of the instance's own output.
    ir.set_inst_input(BInstId::new(0), 1, o[0].not()).unwrap();
    ir.add_output(top, "y", 0, o[0]).unwrap();
    let (flat, _) = inline_all(&ir, top).unwrap();
    let m = flat.modules()[0];
    let seq = flat
        .nodes_of(m)
        .into_iter()
        .find_map(|n| flat.seq_of(n))
        .unwrap();
    let info = flat.seq_info(seq);
    assert_eq!(info.data, Lit::new(info.node, false).not());
    let clk = flat.nodes_of(m)[0];
    assert_eq!(info.clk.unwrap().node(), clk);
}

#[test]
fn a_flop_that_enables_itself_is_copied() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let d = ir.add_input(leaf, "d", 0).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: Some(Lit::TRUE),
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (s, q) = ir.dff(leaf, spec, "q", None).unwrap();
    // The enable reads the flop's own output.
    let en = ir.and(leaf, q, d, None).unwrap();
    ir.seqs.ctrl.set(s.raw(), [clk.raw(), en.raw()]);
    ir.add_output(leaf, "y", 0, q).unwrap();
    let top = ir.add_module("top");
    let c = ir.add_input(top, "clk", 0).unwrap();
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, o) = ir.inst(top, leaf, "u", &[c, x]).unwrap();
    ir.add_output(top, "y", 0, o[0]).unwrap();
    let (flat, _) = inline_all(&ir, top).unwrap();
    let m = flat.modules()[0];
    let seq = flat
        .nodes_of(m)
        .into_iter()
        .find_map(|n| flat.seq_of(n))
        .unwrap();
    let info = flat.seq_info(seq);
    let en = info.en.unwrap();
    assert_eq!(flat.node_kind(en.node()), NodeKind::And);
    assert!(flat.fanins(en.node()).iter().any(|l| l.node() == info.node));
}
