//! The cut points of `craft-bit` against the cut of `sc-check`. They live here because `sc-check`
//! is above `craft-bit` in the layers.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests unwrap, widths are small, and a, b, x, y name the circuits"
)]

use craft_bit::{BModuleId, BitIr, DffSpec, Lit, is_cut_point};
use craft_core::id::LibCellId;
use sc_check::comb_cut;

/// A module with a flop, XORs, ANDs and complemented edges. Returns the module, the job
/// inputs and the job outputs.
fn circuit() -> (BitIr, BModuleId, Vec<Lit>, Vec<Lit>) {
    let mut ir = BitIr::new();
    let sub = ir.add_module("sub");
    let sx = ir.add_input(sub, "x", 0).unwrap();
    ir.add_output(sub, "o", 0, sx.not()).unwrap();
    let m = ir.add_module("top");
    let ins: Vec<Lit> = (0..6).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let (seq, q) = ir
        .dff(
            m,
            DffSpec {
                clk,
                d: Lit::FALSE,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "q",
            None,
        )
        .unwrap();
    let x0 = ir.xor(m, ins[0], ins[1].not(), None).unwrap();
    let x1 = ir.xor(m, ins[2], ins[3], None).unwrap();
    let a0 = ir.and(m, x0, x1.not(), None).unwrap();
    let a1 = ir.and(m, ins[4], q, None).unwrap();
    let x2 = ir.xor(m, a0, a1, None).unwrap();
    let o0 = ir.and(m, x2.not(), ins[5], None).unwrap();
    let o1 = ir.xor(m, o0, x0, None).unwrap();
    ir.set_seq_data(seq, o1).unwrap();
    let (_, cout) = ir
        .fixed_cell(m, LibCellId::new(3), "u_cell", &[(0, a1)], &[1], None)
        .unwrap();
    let (_, iout) = ir.inst(m, sub, "u_sub", &[x1]).unwrap();
    let both = ir.and(m, cout[0], iout[0], None).unwrap();
    ir.add_output(m, "both", 0, both).unwrap();
    ir.add_output(m, "o", 0, o0).unwrap();
    ir.add_output(m, "o", 1, o1.not()).unwrap();
    ir.add_output(m, "o", 2, x2).unwrap();
    let mut job_in = ins;
    job_in[1] = job_in[1].not();
    job_in.push(q);
    (ir, m, job_in, vec![o0, o1.not(), x2])
}

#[test]
fn is_cut_point_agrees_with_the_cut() {
    let (ir, m, _, _) = circuit();
    let cut = comb_cut(&ir, m);
    let from_cut: Vec<_> = cut.inputs.iter().map(|(_, l)| l.node()).collect();
    let from_pred: Vec<_> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| is_cut_point(&ir, n))
        .collect();
    assert_eq!(from_cut, from_pred);
}
