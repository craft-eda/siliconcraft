//! Why this file is Rust: it lowers a Word IR with `ff_extract` and gating as the flow does and counts the classes of the pass, which no hosted pipeline runs.
//!
//! Clock gating of a memory written by rows, from the Word IR.
//!
//! The frontend writes the memory as one register for each row, and each row holds through the
//! `concat` of all rows. `ff_extract` makes each row hold the enable of its register
//! (`controls/arms.rs`), so the clock gate pass gives each row one gate. The test lowers the Word
//! IR as the flow does with gating on, and counts the classes of the pass.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; clk, q, e are the roles of the nets"
)]

use sc_pass::run_pass;
use sc_synth::{
    BitSubject, ClockGateRefinement, ClockGating, FfExtract, GateClass, LowerOpts, WordRefinement,
    WordSubject, carriers_for_gating, lower,
};
use sc_word::{Bits, OpKind, OpSpec, Pred, ValueId, WModuleId, WordIr};

use super::clock_gating::{env, opts, reproof, subject};
use super::common::fixture::{libs, match_lib};

fn val(ir: &WordIr, op: sc_word::OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn add(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
    let op = ir.add_op(m, spec, None, None).unwrap();
    val(ir, op)
}

fn konst(ir: &mut WordIr, m: WModuleId, width: u32, v: u64) -> ValueId {
    let bits = Bits::from_u64(width, v).unwrap();
    add(ir, m, OpSpec::Const(&bits))
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    add(ir, m, OpSpec::Nary { kind, args })
}

/// The memory written as `prim_ram_1p` does: `rows` rows of 8 bits, written when `req && write`,
/// read into `rdata` when `req && !write`. One register for each row; a row reads its own bits
/// as a part of the `concat` of all rows.
fn memory(rows: u32) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("m2").unwrap();
    let input = |ir: &mut WordIr, name: &str, width: u32| add(ir, m, OpSpec::Input { name, width });
    let clk = input(&mut ir, "clk_i", 1);
    let req = input(&mut ir, "req_i", 1);
    let write = input(&mut ir, "write_i", 1);
    let addr = input(&mut ir, "addr_i", 4);
    let wdata = input(&mut ir, "wdata_i", 8);
    let nwrite = nary(&mut ir, m, OpKind::Not, &[write]);
    let wen = nary(&mut ir, m, OpKind::And, &[req, write]);
    let ren = nary(&mut ir, m, OpKind::And, &[req, nwrite]);
    let seed = konst(&mut ir, m, 8, 0);
    let row_regs: Vec<_> = (0..rows)
        .map(|k| {
            ir.add_op(
                m,
                OpSpec::Reg {
                    name: &format!("mem[{k}][7:0]"),
                    clk,
                    d: seed,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap()
        })
        .collect();
    let qs: Vec<ValueId> = row_regs.iter().rev().map(|r| val(&ir, *r)).collect();
    let q = nary(&mut ir, m, OpKind::Concat, &qs);
    let mut rd = konst(&mut ir, m, 8, 0);
    for k in (0..rows).rev() {
        let c = konst(&mut ir, m, 4, u64::from(k));
        let at = add(
            &mut ir,
            m,
            OpSpec::Icmp {
                pred: Pred::Eq,
                a: addr,
                b: c,
            },
        );
        let hit = nary(&mut ir, m, OpKind::And, &[wen, at]);
        let row = add(
            &mut ir,
            m,
            OpSpec::Extract {
                a: q,
                low: 8 * k,
                width: 8,
            },
        );
        let next = add(
            &mut ir,
            m,
            OpSpec::Mux {
                sel: hit,
                t: wdata,
                f: row,
            },
        );
        ir.set_arg(row_regs[k as usize], 1, next).unwrap();
        rd = add(
            &mut ir,
            m,
            OpSpec::Mux {
                sel: at,
                t: row,
                f: rd,
            },
        );
    }
    let rdata = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "rdata_o[7:0]",
                clk,
                d: rd,
                en: Some(ren),
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let rq = val(&ir, rdata);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "rdata_o",
            value: rq,
        },
        None,
        None,
    )
    .unwrap();
    ir
}

struct Outcome {
    gates: u32,
    bits: u64,
    grouped: u64,
    no_enable: u64,
    notes: Vec<(String, String)>,
    flops: Vec<String>,
}

/// Lowers `ir` for gating and runs the clock gate pass; with `controls` the register controls
/// are taken first, as `elaborate` does.
fn gate(ir: &WordIr, controls: bool) -> Outcome {
    let mut s = WordSubject {
        ir: ir.clone(),
        regions: sc_db::DpRegionTable::default(),
        onehot_conflicts: 1000,
    };
    if controls {
        run_pass(
            &mut env(),
            &mut FfExtract::default(),
            &mut s,
            &WordRefinement,
        )
        .unwrap();
    }
    let lo = LowerOpts {
        carriers: Some(carriers_for_gating(match_lib())),
        ..LowerOpts::default()
    };
    let l = lower(&s.ir, libs(), match_lib(), &lo).unwrap();
    let mut flops: Vec<String> = (0..l.bit.seq_count())
        .map(|i| l.bit.str(l.bit.seq_name(sc_bit::SeqId::new(i))).to_owned())
        .collect();
    flops.sort();
    let mut b: BitSubject = subject(l.bit);
    let mut cg = ClockGating::new(match_lib(), opts(4));
    let check = ClockGateRefinement::new(reproof(1000));
    run_pass(&mut env(), &mut cg, &mut b, &check).unwrap();
    Outcome {
        gates: cg.report.gates,
        bits: cg.report.gated_bits,
        grouped: cg.report.total(GateClass::Grouped),
        no_enable: cg.report.total(GateClass::NoEnable),
        notes: cg
            .notes()
            .iter()
            .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
            .collect(),
        flops,
    }
}

#[test]
fn each_row_of_a_memory_gets_a_gate() {
    let ir = memory(16);
    let before = gate(&ir, false);
    // The row holds are data: only the 8 bits of the read register are gated.
    assert_eq!(
        (before.gates, before.bits, before.grouped, before.no_enable),
        (1, 8, 8, 128),
        "{:#?}",
        before.notes
    );
    let after = gate(&ir, true);
    assert_eq!(
        (after.gates, after.bits, after.grouped, after.no_enable),
        (17, 136, 136, 0),
        "{:#?}",
        after.notes
    );
    let msgs = |o: &Outcome, code: &str| -> Vec<String> {
        o.notes
            .iter()
            .filter(|(c, _)| c == code)
            .map(|(_, m)| m.clone())
            .collect()
    };
    let one = msgs(&after, "SYN1201");
    assert_eq!(one.len(), 1, "{:#?}", after.notes);
    assert!(
        one[0].starts_with(
            "module m2: 136 register bits share 17 new clock gates by their enable (mem[15][0], mem[15][1], "
        ),
        "{}",
        one[0]
    );
    assert_eq!(msgs(&after, "SYN1203"), Vec::<String>::new());
    // Before, the 128 flops of the rows have no enable and no gate stops their clock.
    let none = msgs(&before, "SYN1203");
    assert_eq!(none.len(), 1, "{:#?}", before.notes);
    assert!(
        none[0].starts_with(
            "module m2: 128 register bits have no enable, so no gate stops their clock (mem[0][0], "
        ),
        "{}",
        none[0]
    );
    // The flops keep their names.
    assert_eq!(before.flops, after.flops);
    assert_eq!(after.flops.len(), 136);
    assert!(after.flops.contains(&"mem[15][7]".to_owned()));
}
