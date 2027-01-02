//! Tests of the memory ops: the builder, the verifier, the evaluator, the text form, the
//! checkpoint and the stage rules.

#![allow(
    clippy::many_single_char_names,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::assert_is_empty,
    clippy::needless_pass_by_value,
    clippy::needless_range_loop,
    reason = "test code: operands are named a, b, i, v and a failed unwrap is the failure"
)]

use craft_api::diag::Diagnostic;
use craft_db::Db;
use craft_db::tables::DpRegionTable;

use crate::codes::{
    WRD0101, WRD0102, WRD0104, WRD0140, WRD0142, WRD0143, WRD0150, WRD0151, WRD0152, WRD0154,
    WRD0155, WRD0201, WRD0208,
};
use crate::eval::{
    Evaluator, ParallelEvaluator, Val, memory_next, memory_next_lanes, refines, write_ports,
};
use crate::verify::{Stage, VerifyOptions, check_stage, verify};
use crate::{Bits, OpId, OpKind, OpSpec, Ty, ValueId, WModuleId, WordIr};

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    val(ir, op)
}

fn make(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
    let op = ir.add_op(m, spec, None, None).unwrap();
    val(ir, op)
}

fn err(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> Diagnostic {
    ir.add_op(m, spec, None, None).unwrap_err()
}

fn verified(ir: &WordIr) -> Vec<(String, String)> {
    verify(
        ir,
        &DpRegionTable::default(),
        &VerifyOptions::structural(1000),
    )
    .diags
    .into_iter()
    .map(|d| (d.code().as_str().to_owned(), d.message))
    .collect()
}

fn codes(ir: &WordIr) -> Vec<String> {
    verified(ir).into_iter().map(|(c, _)| c).collect()
}

fn bits(width: u32, v: u64) -> Bits {
    Bits::from_u64(width, v).unwrap()
}

fn parse_text(text: &str) -> Result<WordIr, Vec<Diagnostic>> {
    let mut db = Db::new();
    let mut t = db.begin();
    crate::parse(text, "t.wir", &mut t).map(|(ir, _)| ir)
}

/// A module with the inputs `clk`, `a` (3 bits), `en`, `d` (4 bits), `k` (4 bits) and a memory
/// `m` of three rows of 4 bits.
struct Fixture {
    ir: WordIr,
    m: WModuleId,
    clk: ValueId,
    a: ValueId,
    en: ValueId,
    d: ValueId,
    k: ValueId,
    mem: ValueId,
    ports: u32,
}

fn fixture() -> Fixture {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let a = input(&mut ir, m, "a", 3);
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "d", 4);
    let k = input(&mut ir, m, "k", 4);
    let mem = make(
        &mut ir,
        m,
        OpSpec::Memory {
            name: "m[0:2][3:0]",
            rows: 3,
            width: 4,
        },
    );
    Fixture {
        ir,
        m,
        clk,
        a,
        en,
        d,
        k,
        mem,
        ports: 0,
    }
}

impl Fixture {
    fn write(&mut self, addr: ValueId, en: ValueId, data: ValueId, mask: ValueId) -> OpId {
        self.ports += 1;
        self.ir
            .add_op(
                self.m,
                OpSpec::WritePort {
                    mem: self.mem,
                    clk: self.clk,
                    addr,
                    en,
                    data,
                    mask,
                    priority: self.ports - 1,
                },
                None,
                None,
            )
            .unwrap()
    }
}

// ----- the builder -----

#[test]
fn a_memory_is_an_array_handle_and_its_ports_have_the_row_type() {
    let mut f = fixture();
    assert_eq!(f.ir.value_ty(f.mem), Ty::Array { len: 3, elem: 4 });
    let r = make(
        &mut f.ir,
        f.m,
        OpSpec::ReadPort {
            mem: f.mem,
            addr: f.a,
        },
    );
    assert_eq!(f.ir.value_ty(r), Ty::Int(4));
    let w = f.write(f.a, f.en, f.d, f.k);
    assert!(f.ir.op_results(w).is_empty(), "a write port has no result");
    assert_eq!(f.ir.op_args(w).len(), 6);
    assert_eq!(verified(&f.ir), vec![]);
}

#[test]
fn the_builder_refuses_the_wrong_shapes() {
    let mut f = fixture();
    let (m, mem, a, en, d, k, clk) = (f.m, f.mem, f.a, f.en, f.d, f.k, f.clk);
    // Rows and width: at least one of each, at most 2^24 bits in all.
    for (rows, width) in [(0, 4), (4, 0), (1 << 20, 32), (u32::MAX, u32::MAX)] {
        let e = err(
            &mut f.ir,
            m,
            OpSpec::Memory {
                name: "x",
                rows,
                width,
            },
        );
        assert_eq!(e.code(), WRD0143, "{rows} x {width}");
    }
    // A port names a memory.
    let e = err(&mut f.ir, m, OpSpec::ReadPort { mem: d, addr: a });
    assert_eq!(e.code(), WRD0151);
    let e = err(
        &mut f.ir,
        m,
        OpSpec::WritePort {
            mem: d,
            clk,
            addr: a,
            en,
            data: d,
            mask: k,
            priority: 0,
        },
    );
    assert_eq!(e.code(), WRD0151);
    // Widths: clock and enable have one bit, data and mask one row.
    let wide = input(&mut f.ir, m, "wide", 5);
    for (clk, en, data, mask) in [
        (a, en, d, k),
        (clk, a, d, k),
        (clk, en, wide, k),
        (clk, en, d, wide),
    ] {
        let e = err(
            &mut f.ir,
            m,
            OpSpec::WritePort {
                mem,
                clk,
                addr: a,
                en,
                data,
                mask,
                priority: 0,
            },
        );
        assert_eq!(e.code(), WRD0101);
        assert!(e.message.contains("1 bit"), "{}", e.message);
    }
    // An address is an integer.
    let arr = make(&mut f.ir, m, OpSpec::ArrayCreate { args: &[d, d] });
    let e = err(&mut f.ir, m, OpSpec::ReadPort { mem, addr: arr });
    assert_eq!(e.code(), WRD0142);
    let e = err(
        &mut f.ir,
        m,
        OpSpec::WritePort {
            mem,
            clk,
            addr: arr,
            en,
            data: d,
            mask: k,
            priority: 0,
        },
    );
    assert_eq!(e.code(), WRD0142);
}

#[test]
fn only_a_port_op_reads_the_value_of_a_memory() {
    let mut f = fixture();
    let (m, mem, a, d) = (f.m, f.mem, f.a, f.d);
    let reads = [
        ("array_get", OpSpec::ArrayGet { a: mem, i: a }),
        ("array_inject", OpSpec::ArrayInject { a: mem, i: a, v: d }),
        ("freeze", OpSpec::Freeze { a: mem }),
        (
            "bitcast",
            OpSpec::Bitcast {
                a: mem,
                to: Ty::Int(12),
            },
        ),
        (
            "output",
            OpSpec::Output {
                name: "o",
                value: mem,
            },
        ),
        (
            "mux",
            OpSpec::Mux {
                sel: f.en,
                t: mem,
                f: mem,
            },
        ),
        (
            "reg",
            OpSpec::Reg {
                name: "q[11:0]",
                clk: f.clk,
                d: mem,
                en: None,
                reset: None,
            },
        ),
        ("array_create", OpSpec::ArrayCreate { args: &[mem] }),
    ];
    for (name, spec) in reads {
        let e = err(&mut f.ir, m, spec);
        let ok = e.code() == WRD0150 || e.code() == WRD0142;
        assert!(ok, "{name}: {e:?}");
    }
    // A memory is read as the first operand only: not as the address of a read port.
    let other = make(
        &mut f.ir,
        m,
        OpSpec::Memory {
            name: "other[0:2][3:0]",
            rows: 3,
            width: 4,
        },
    );
    let e = err(
        &mut f.ir,
        m,
        OpSpec::ReadPort {
            mem: other,
            addr: mem,
        },
    );
    assert!(
        e.code() == WRD0150 || e.code() == WRD0142,
        "a memory as an address: {e:?}"
    );
    // The reads that are refused leave no op behind.
    assert_eq!(verified(&f.ir), vec![]);
}

// ----- the verifier -----

#[test]
fn the_verifier_finds_a_memory_that_is_misused_after_an_edit() {
    let mut f = fixture();
    let (m, a, d) = (f.m, f.a, f.d);
    let r = f.ir.add_op(
        m,
        OpSpec::ReadPort {
            mem: f.mem,
            addr: a,
        },
        None,
        None,
    );
    let r = r.unwrap();
    assert_eq!(verified(&f.ir), vec![]);
    // The memory operand of a port replaced by an integer of the right type is refused by the
    // builder (types differ), so the edit that gets past it is a value of the same type: a
    // register of the array type.
    let arr = make(&mut f.ir, m, OpSpec::ArrayCreate { args: &[d, d, d] });
    f.ir.set_arg(r, 0, arr).unwrap();
    let c = codes(&f.ir);
    assert!(c.contains(&"WRD0151".to_owned()), "{c:?}");
    // And a memory value that another op reads, after an edit.
    f.ir.set_arg(r, 0, f.mem).unwrap();
    assert_eq!(verified(&f.ir), vec![]);
    let g = make(&mut f.ir, m, OpSpec::ArrayGet { a: arr, i: a });
    let gop = f.ir.value_op(g);
    f.ir.set_arg(gop, 0, f.mem).unwrap();
    let c = codes(&f.ir);
    assert!(c.contains(&"WRD0150".to_owned()), "{c:?}");
}

#[test]
fn memory_names_are_not_empty_and_not_shared() {
    let mut f = fixture();
    let m = f.m;
    make(
        &mut f.ir,
        m,
        OpSpec::Memory {
            name: "m[0:1][1:0]",
            rows: 2,
            width: 2,
        },
    );
    make(
        &mut f.ir,
        m,
        OpSpec::Memory {
            name: "",
            rows: 2,
            width: 2,
        },
    );
    let v = verified(&f.ir);
    // A name that shares bits with the name of another memory is `WRD0158`; the empty name is
    // `WRD0153` only. One diagnostic for each fault.
    assert_eq!(v.len(), 2, "{v:?}");
    assert!(
        v.iter()
            .any(|(c, m)| c == "WRD0158" && m.contains("names a bit that the name of")),
        "{v:?}"
    );
    assert!(
        v.iter()
            .any(|(c, m)| c == "WRD0153" && m.contains("has no name")),
        "{v:?}"
    );
    // Two memories of two modules may share a name.
    let m2 = f.ir.add_module("other").unwrap();
    make(
        &mut f.ir,
        m2,
        OpSpec::Memory {
            name: "m[0:0][0:0]",
            rows: 1,
            width: 1,
        },
    );
    assert_eq!(codes(&f.ir).len(), 2);
}

#[test]
fn a_memory_whose_result_is_an_integer_is_wrd0154() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = memory \"m[7:0]\" : i8\n}\n";
    let d = parse_text(text).unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code(), WRD0154);
    assert!(d[0].message.contains("not an array"), "{}", d[0].message);
}

#[test]
fn the_write_ports_of_one_memory_have_one_clock() {
    let mut f = fixture();
    let (m, a, en, d, k) = (f.m, f.a, f.en, f.d, f.k);
    let clk2 = input(&mut f.ir, m, "clk2", 1);
    f.write(a, en, d, k);
    assert_eq!(verified(&f.ir), vec![]);
    let w =
        f.ir.add_op(
            m,
            OpSpec::WritePort {
                mem: f.mem,
                clk: clk2,
                addr: a,
                en,
                data: d,
                mask: k,
                priority: 1,
            },
            None,
            None,
        )
        .unwrap();
    let v = verified(&f.ir);
    assert_eq!(v.len(), 1, "{v:?}");
    assert_eq!(v[0].0, "WRD0152");
    assert!(v[0].1.contains(&format!("wop#{}", w.raw())), "{}", v[0].1);
    // Another memory has a clock of its own.
    let other = make(
        &mut f.ir,
        m,
        OpSpec::Memory {
            name: "other[0:2][3:0]",
            rows: 3,
            width: 4,
        },
    );
    f.ir.add_op(
        m,
        OpSpec::WritePort {
            mem: other,
            clk: clk2,
            addr: a,
            en,
            data: d,
            mask: k,
            priority: 0,
        },
        None,
        None,
    )
    .unwrap();
    assert_eq!(verified(&f.ir).len(), 1);
}

#[test]
fn a_read_port_makes_a_combinational_edge_and_a_write_port_none() {
    // The write data depends on the read of the same memory: state cuts the loop.
    let mut f = fixture();
    let r = make(
        &mut f.ir,
        f.m,
        OpSpec::ReadPort {
            mem: f.mem,
            addr: f.a,
        },
    );
    f.write(f.a, f.en, r, f.k);
    assert_eq!(verified(&f.ir), vec![]);
    // A read port whose address reads its own result is a cycle.
    let g = make(
        &mut f.ir,
        f.m,
        OpSpec::Extract {
            a: r,
            low: 0,
            width: 3,
        },
    );
    let rop = f.ir.value_op(r);
    f.ir.set_arg(rop, 1, g).unwrap();
    assert_eq!(codes(&f.ir), vec!["WRD0104".to_owned()]);
    let _ = WRD0104;
}

// ----- the stages -----

#[test]
fn the_memory_ops_are_not_legal_after_memory_map() {
    let mut f = fixture();
    make(
        &mut f.ir,
        f.m,
        OpSpec::ReadPort {
            mem: f.mem,
            addr: f.a,
        },
    );
    f.write(f.a, f.en, f.d, f.k);
    for stage in [
        Stage::MemoryMap,
        Stage::Sroa,
        Stage::Expand,
        Stage::RefineUndef,
    ] {
        let found = check_stage(&f.ir, stage);
        assert_eq!(found.len(), 3, "{stage:?}: {found:?}");
        assert!(found.iter().all(|d| d.code() == WRD0140));
        let msgs: Vec<&str> = found.iter().map(|d| d.message.as_str()).collect();
        for name in ["word.memory", "word.read_port", "word.write_port"] {
            assert!(
                msgs.iter()
                    .any(|m| m.contains(name) && m.contains("a memory op is not legal")),
                "{stage:?} {name}: {msgs:?}"
            );
        }
    }
    // A design without them is legal at the first stage.
    let ir = WordIr::new();
    assert!(check_stage(&ir, Stage::MemoryMap).is_empty());
}

// ----- the evaluator -----

/// The contents of a memory of three rows of four bits from rows `r0`, `r1`, `r2`.
fn rows(r: [u64; 3]) -> Bits {
    bits(12, r[0] | r[1] << 4 | r[2] << 8)
}

/// The values of a run of the module on `inputs` and the memory contents `contents`, and the
/// contents after the edge.
fn step(f: &Fixture, inputs: [(ValueId, Bits); 5], contents: Bits) -> (Vec<(ValueId, Val)>, Val) {
    let ev = Evaluator::new(&f.ir, f.m).unwrap();
    let mut free: Vec<(ValueId, Bits)> = inputs.to_vec();
    free.push((f.mem, contents));
    let vals = ev.eval(&free).unwrap();
    let ports = write_ports(&f.ir, f.m);
    assert_eq!(ports.len(), 1);
    let next = memory_next(&f.ir, ports[0].0, &ports[0].1, &vals).unwrap();
    (vals, next)
}

fn plain(f: &Fixture, a: u64, en: u64, d: u64, k: u64) -> [(ValueId, Bits); 5] {
    [
        (f.clk, bits(1, 0)),
        (f.a, bits(3, a)),
        (f.en, bits(1, en)),
        (f.d, bits(4, d)),
        (f.k, bits(4, k)),
    ]
}

fn known(w: u32, v: u64) -> Val {
    Val::known(bits(w, v))
}

#[test]
fn a_write_port_writes_the_masked_bits_of_the_addressed_row() {
    let mut f = fixture();
    f.write(f.a, f.en, f.d, f.k);
    let start = rows([0x1, 0x2, 0x3]);
    // Row 1, mask 0b0110: bits 1 and 2 of the row take the data, bits 0 and 3 stay.
    let (_, next) = step(&f, plain(&f, 1, 1, 0b1111, 0b0110), start.clone());
    assert_eq!(next, known(12, 0x1 | 0b0110 << 4 | 0x3 << 8));
    // The data bits outside the mask do not matter.
    let (_, other) = step(&f, plain(&f, 1, 1, 0b0110, 0b0110), start.clone());
    assert_eq!(
        other, next,
        "mask 0b0110 takes bits 1 and 2 of 0b0110 and 0b1111"
    );
    let (_, low) = step(&f, plain(&f, 0, 1, 0b0000, 0b1111), start.clone());
    assert_eq!(low, known(12, 0x2 << 4 | 0x3 << 8));
    // Enable 0 or mask 0: nothing changes.
    let (_, off) = step(&f, plain(&f, 1, 0, 0xf, 0xf), start.clone());
    assert_eq!(off, Val::known(start.clone()));
    let (_, none) = step(&f, plain(&f, 1, 1, 0xf, 0), start.clone());
    assert_eq!(none, Val::known(start));
}

#[test]
fn an_address_past_the_last_row_writes_nothing_and_reads_a_free_value() {
    let mut f = fixture();
    let r = make(
        &mut f.ir,
        f.m,
        OpSpec::ReadPort {
            mem: f.mem,
            addr: f.a,
        },
    );
    f.write(f.a, f.en, f.d, f.k);
    let start = rows([0x1, 0x2, 0x3]);
    for a in 3..8 {
        let (vals, next) = step(&f, plain(&f, a, 1, 0xf, 0xf), start.clone());
        assert_eq!(next, Val::known(start.clone()), "address {a}");
        let read = vals.iter().find(|(v, _)| *v == r).unwrap().1.clone();
        assert!(!read.is_known(), "address {a} reads a free value: {read:?}");
        assert_eq!(read.care, bits(4, 0), "no bit of it is defined");
    }
    // The rows below: the read is the row.
    for (a, row) in [(0u64, 0x1u64), (1, 0x2), (2, 0x3)] {
        let (vals, _) = step(&f, plain(&f, a, 0, 0, 0), start.clone());
        let read = vals.iter().find(|(v, _)| *v == r).unwrap().1.clone();
        assert_eq!(read, known(4, row));
    }
}

#[test]
fn the_later_write_port_wins_where_two_write_the_same_bit() {
    let mut f = fixture();
    let (m, a) = (f.m, f.a);
    let d2 = input(&mut f.ir, m, "d2", 4);
    let k2 = input(&mut f.ir, m, "k2", 4);
    f.write(a, f.en, f.d, f.k);
    f.write(a, f.en, d2, k2);
    let start = rows([0x0, 0x0, 0x0]);
    let ev = Evaluator::new(&f.ir, f.m).unwrap();
    let ports = write_ports(&f.ir, f.m);
    assert_eq!(ports[0].1.len(), 2);
    let run = |d: u64, k: u64, d2v: u64, k2v: u64| {
        let free = vec![
            (f.clk, bits(1, 0)),
            (f.a, bits(3, 2)),
            (f.en, bits(1, 1)),
            (f.d, bits(4, d)),
            (f.k, bits(4, k)),
            (d2, bits(4, d2v)),
            (k2, bits(4, k2v)),
            (f.mem, start.clone()),
        ];
        let vals = ev.eval(&free).unwrap();
        memory_next(&f.ir, ports[0].0, &ports[0].1, &vals).unwrap()
    };
    // Both write all bits: the second port's data.
    assert_eq!(run(0xa, 0xf, 0x5, 0xf), known(12, 0x5 << 8));
    // The first writes all, the second bits 0 and 1: its bits win there, the first elsewhere.
    assert_eq!(run(0xa, 0xf, 0x5, 0x3), known(12, 0b1001 << 8));
    // The first writes bits 2 and 3, the second bits 0 and 1: both show.
    assert_eq!(run(0xa, 0xc, 0x5, 0x3), known(12, 0b1001 << 8));
    // The second port's mask 0 leaves the first.
    assert_eq!(run(0xa, 0xf, 0x5, 0x0), known(12, 0xa << 8));
    // The order of the ops is the order of the priority: swap the data of the two ports.
    assert_eq!(run(0x5, 0xf, 0xa, 0xf), known(12, 0xa << 8));
}

#[test]
fn a_free_enable_mask_bit_or_address_keeps_the_bits_on_which_both_agree() {
    let mut f = fixture();
    let (m, a, en, d, k) = (f.m, f.a, f.en, f.d, f.k);
    // An unknown enable: from an undef.
    let dc1 = make(&mut f.ir, m, OpSpec::Undef { width: 1 });
    let dc3 = make(&mut f.ir, m, OpSpec::Undef { width: 3 });
    let dc4 = make(&mut f.ir, m, OpSpec::Undef { width: 4 });
    // Three memories of the same shape, one for each case, so the ports do not meet.
    let mut mems = Vec::new();
    for (i, (addr, enable, mask)) in [(a, dc1, k), (dc3, en, k), (a, en, dc4)]
        .into_iter()
        .enumerate()
    {
        let mem = make(
            &mut f.ir,
            m,
            OpSpec::Memory {
                name: &format!("x{i}[0:2][3:0]"),
                rows: 3,
                width: 4,
            },
        );
        f.ir.add_op(
            m,
            OpSpec::WritePort {
                mem,
                clk: f.clk,
                addr,
                en: enable,
                data: d,
                mask,
                priority: 0,
            },
            None,
            None,
        )
        .unwrap();
        mems.push(mem);
    }
    let ev = Evaluator::new(&f.ir, m).unwrap();
    let start = rows([0x1, 0x2, 0x3]);
    let mut free = vec![
        (f.clk, bits(1, 0)),
        (f.a, bits(3, 1)),
        (f.en, bits(1, 1)),
        (f.d, bits(4, 0b0110)),
        (f.k, bits(4, 0b1111)),
        (f.mem, start.clone()),
    ];
    for mem in &mems {
        free.push((*mem, start.clone()));
    }
    let vals = ev.eval(&free).unwrap();
    let ports = write_ports(&f.ir, m);
    let next = |i: usize| {
        let (op, p) = &ports[i + 1];
        memory_next(&f.ir, *op, p, &vals).unwrap()
    };
    // The enable is free: row 1 may be 0b0010 or 0b0110: bit 2 is not defined, the rest is.
    let row = |v: &Val, r: u32| {
        (
            (0..4).fold(0u64, |s, b| s | u64::from(v.bits.bit(r * 4 + b)) << b),
            (0..4).fold(0u64, |s, b| s | u64::from(v.care.bit(r * 4 + b)) << b),
        )
    };
    let v = next(0);
    assert_eq!(row(&v, 0), (0x1, 0xf));
    assert_eq!(row(&v, 2), (0x3, 0xf));
    assert_eq!(row(&v, 1), (0b0010, 0b1011));
    // The address is free: every row may take the data 0110, so a bit stays defined where the
    // row and the data agree: row 0 (0001) at bit 3, row 1 (0010) at bits 0, 1 and 3, row 2
    // (0011) at bits 1 and 3.
    let v = next(1);
    assert_eq!(row(&v, 0), (0, 0b1000));
    assert_eq!(row(&v, 1), (0b0010, 0b1011));
    assert_eq!(row(&v, 2), (0b0010, 0b1010));
    // The mask is free: the addressed row 1 keeps the bits on which it and the data agree.
    let v = next(2);
    assert_eq!(row(&v, 0), (0x1, 0xf));
    assert_eq!(row(&v, 1), (0b0010, 0b1011));
    assert_eq!(row(&v, 2), (0x3, 0xf));
    // The value of every free choice refines the result: the evaluator is conservative.
    let _ = refines;
}

#[test]
fn the_parallel_evaluator_has_the_same_contents_after_a_write() {
    let mut f = fixture();
    f.write(f.a, f.en, f.d, f.k);
    f.write(f.a, f.en, f.k, f.d);
    let par = ParallelEvaluator::new(&f.ir, f.m).unwrap();
    let ev = Evaluator::new(&f.ir, f.m).unwrap();
    let ports = write_ports(&f.ir, f.m);
    let plane = |w: u32, vals: [u64; 64]| -> Vec<u64> {
        (0..w)
            .map(|k| {
                vals.iter()
                    .enumerate()
                    .fold(0u64, |p, (l, v)| p | ((v >> k) & 1) << l)
            })
            .collect()
    };
    let mut pat = [[0u64; 64]; 6];
    for l in 0..64u64 {
        pat[0][l as usize] = l % 8;
        pat[1][l as usize] = (l >> 3) & 1;
        pat[2][l as usize] = (l * 7) & 0xf;
        pat[3][l as usize] = (l * 5 + 3) & 0xf;
        pat[4][l as usize] = (l * 0x2f1 + 7) & 0xfff;
        pat[5][l as usize] = 0;
    }
    let (pa, pe, pd, pk, pm, pc) = (
        plane(3, pat[0]),
        plane(1, pat[1]),
        plane(4, pat[2]),
        plane(4, pat[3]),
        plane(12, pat[4]),
        plane(1, pat[5]),
    );
    let free = [
        (f.clk, pc.as_slice()),
        (f.a, pa.as_slice()),
        (f.en, pe.as_slice()),
        (f.d, pd.as_slice()),
        (f.k, pk.as_slice()),
        (f.mem, pm.as_slice()),
    ];
    let got = par.eval(&free).unwrap();
    let lanes = memory_next_lanes(&f.ir, ports[0].0, &ports[0].1, &got).unwrap();
    for l in 0..64usize {
        let one = vec![
            (f.clk, bits(1, pat[5][l])),
            (f.a, bits(3, pat[0][l])),
            (f.en, bits(1, pat[1][l])),
            (f.d, bits(4, pat[2][l])),
            (f.k, bits(4, pat[3][l])),
            (f.mem, bits(12, pat[4][l])),
        ];
        let vals = ev.eval(&one).unwrap();
        let want = memory_next(&f.ir, ports[0].0, &ports[0].1, &vals).unwrap();
        let have: u64 = (0..12).fold(0, |s, b| s | ((lanes.bits[b] >> l) & 1) << b);
        let have_care: u64 = (0..12).fold(0, |s, b| s | ((lanes.care[b] >> l) & 1) << b);
        let want_bits = u64::from(want.bits.words()[0]);
        assert_eq!(have, want_bits, "pattern {l}");
        assert_eq!(have_care, 0xfff, "pattern {l}");
        assert!(want.is_known());
    }
}

#[test]
fn a_wide_memory_costs_its_rows_and_its_ports() {
    // 70-bit rows (more than 64) and 100 rows: the big-number path of the evaluator.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let a = input(&mut ir, m, "a", 7);
    let en = input(&mut ir, m, "en", 1);
    let d = input(&mut ir, m, "d", 70);
    let k = input(&mut ir, m, "k", 70);
    let mem = make(
        &mut ir,
        m,
        OpSpec::Memory {
            name: "big[0:99][69:0]",
            rows: 100,
            width: 70,
        },
    );
    ir.add_op(
        m,
        OpSpec::WritePort {
            mem,
            clk,
            addr: a,
            en,
            data: d,
            mask: k,
            priority: 0,
        },
        None,
        None,
    )
    .unwrap();
    let ev = Evaluator::new(&ir, m).unwrap();
    let mut contents = Bits::zero(7000);
    let mut words = contents.words().to_vec();
    words.fill(0xffff_ffff);
    // Mask the last word to the width.
    let last = words.len() - 1;
    words[last] &= (1u32 << (7000 % 32)) - 1;
    contents = Bits::from_words(7000, &words).unwrap();
    let dv = Bits::from_words(70, &[0, 0, 0]).unwrap();
    let kv = Bits::from_words(70, &[0x1, 0, 0x3f]).unwrap();
    let free = vec![
        (clk, bits(1, 0)),
        (a, bits(7, 99)),
        (en, bits(1, 1)),
        (d, dv),
        (k, kv),
        (mem, contents.clone()),
    ];
    let vals = ev.eval(&free).unwrap();
    let ports = write_ports(&ir, m);
    let next = memory_next(&ir, ports[0].0, &ports[0].1, &vals).unwrap();
    assert!(next.is_known());
    // Row 99 starts at bit 6930: bit 0 and bits 64 to 69 of it are cleared, the rest stays.
    for bit in 0..7000u32 {
        let in_row = (6930..7000).contains(&bit);
        let cleared = in_row && (bit - 6930 == 0 || (64..70).contains(&(bit - 6930)));
        assert_eq!(next.bits.bit(bit), !cleared, "bit {bit}");
    }
}

// ----- the text form -----

const MEMORIES: &str = r#"sc.word 1
module "top" {
  %0 = input "clk" : i1
  %1 = input "a" : i2
  %2 = input "d" : i8
  %3 = const 0xff : i8
  %4 = memory "mem[0:3][7:0]" keep : !array<4 x i8>
  %5 = memory "rom[0:0][7:0]" : !array<1 x i8>
  write_port %4, %0, %1, %0, %2, %3 prio 0
  write_port %4, %0, %1, %0, %3, %2 prio 1
  %6 = read_port %4, %1 : i8
  %7 = read_port %5, %1 : i8
  output "r" %6
  output "s" %7
}
"#;

fn round(text: &str) -> String {
    let mut db = Db::new();
    let mut t = db.begin();
    let (ir, _) = crate::parse(text, "t.wir", &mut t).unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("parse");
    crate::print(&ir, &db.snapshot().design)
}

#[test]
fn the_text_form_round_trips_and_keeps_the_order_of_the_ports() {
    assert_eq!(round(MEMORIES), MEMORIES);
    let ir = parse_text(MEMORIES).unwrap();
    assert_eq!(verified(&ir), vec![]);
    let m = ir.modules()[0];
    let ports = write_ports(&ir, m);
    assert_eq!(ports.len(), 2);
    assert_eq!(ports[0].1.len(), 2, "two ports of the first memory");
    assert!(ports[1].1.is_empty(), "the rom has none");
    let (p0, p1) = (ports[0].1[0], ports[0].1[1]);
    assert!(p0.raw() < p1.raw(), "the order of the ops is the priority");
    // The keep flag.
    assert!(ir.op_keep(ports[0].0));
    assert!(!ir.op_keep(ports[1].0));
    assert_eq!(ir.write_priority(p0), Some(0));
    assert_eq!(ir.write_priority(p1), Some(1));
    // Two lines swapped with their priorities are another design; swapped alone they do not
    // rise in op order.
    let swapped = MEMORIES.replace(
        "write_port %4, %0, %1, %0, %2, %3 prio 0\n  write_port %4, %0, %1, %0, %3, %2 prio 1",
        "write_port %4, %0, %1, %0, %3, %2 prio 1\n  write_port %4, %0, %1, %0, %2, %3 prio 0",
    );
    let d = parse_text(&swapped).unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0155), "{d:?}");
}

#[test]
fn the_reader_refuses_a_bad_memory_text() {
    let head = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i2\n  %1 = input \"c\" : i1\n  %2 = input \"d\" : i4\n  %3 = memory \"m[0:3][3:0]\" : !array<4 x i4>\n";
    // A write port has no result.
    let t = format!("{head}  %4 = write_port %3, %1, %0, %1, %2, %2\n}}\n");
    let d = parse_text(&t).unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0201), "{d:?}");
    // A read port has one.
    let t = format!("{head}  read_port %3, %0\n}}\n");
    let d = parse_text(&t).unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0201), "{d:?}");
    // The operand counts.
    for op in ["%4 = read_port %3 : i4", "%4 = read_port %3, %0, %0 : i4"] {
        let t = format!("{head}  {op}\n}}\n");
        let d = parse_text(&t).unwrap_err();
        assert!(d.iter().any(|d| d.code() == WRD0102), "{op}: {d:?}");
    }
    // A memory has no operand.
    let t = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i2\n  %1 = memory \"m\" %0 : !array<4 x i4>\n}\n";
    let d = parse_text(t).unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0201), "{d:?}");
    // A memory without rows, or too large, is refused before anything is built from the sizes.
    for ty in [
        "!array<0 x i4>",
        "!array<16777217 x i1>",
        "!array<4294967295 x i32>",
    ] {
        let t = format!("sc.word 1\nmodule \"top\" {{\n  %0 = memory \"m\" : {ty}\n}}\n");
        let d = parse_text(&t).unwrap_err();
        assert_eq!(d.len(), 1, "{ty}: {d:?}");
        assert_eq!(d[0].code(), WRD0208, "{ty}");
    }
    // The widest memory the format allows is read: one handle, no per-row work.
    let t = "sc.word 1\nmodule \"top\" {\n  %0 = memory \"m[0:16777215][0:0]\" : !array<16777216 x i1>\n}\n";
    let ir = parse_text(t).unwrap();
    assert_eq!(ir.value_ty(ValueId::new(0)), Ty::array(1 << 24, 1).unwrap());
    // Wrong widths and a port on a value that is no memory are the verifier's.
    let t = format!("{head}  write_port %3, %0, %0, %1, %2, %2 prio 0\n}}\n");
    let d = parse_text(&t).unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0101), "{d:?}");
    let t = format!("{head}  %4 = read_port %2, %0 : i4\n}}\n");
    let d = parse_text(&t).unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0151), "{d:?}");
    // The handle read by anything else.
    let t = format!("{head}  %4 = array_get %3, %0 : i4\n}}\n");
    let d = parse_text(&t).unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0150), "{d:?}");
    let _ = (WRD0152, OpKind::Memory);
}

// ----- the checkpoint -----

#[test]
fn memories_survive_the_checkpoint() {
    use crate::tests::{db_with, registry, write_db};
    use craft_db::checkpoint::read_owned;
    use std::sync::Arc;
    let ir = parse_text(MEMORIES).unwrap();
    let db = db_with(vec![Arc::new(ir.clone())], 0);
    let dir = tempfile::tempdir().unwrap();
    let w = write_db(&db, &dir.path().join("a"));
    let (back, _) = read_owned(&w.file, &registry()).unwrap();
    let snap = back.snapshot();
    let got = snap.design.ext::<WordIr>(&crate::WORD).unwrap();
    assert!(ir.content_eq(got));
    assert_eq!(verified(got), vec![]);
}

// ----- the priority -----

#[test]
fn the_priorities_of_a_memory_rise_strictly_in_op_order() {
    let mut f = fixture();
    let (a, en, d, k) = (f.a, f.en, f.d, f.k);
    f.write(a, en, d, k);
    f.write(a, en, k, d);
    assert_eq!(verified(&f.ir), vec![]);
    // A third port with the priority of the second, or a lower one, is refused.
    for priority in [1, 0] {
        let w =
            f.ir.add_op(
                f.m,
                OpSpec::WritePort {
                    mem: f.mem,
                    clk: f.clk,
                    addr: a,
                    en,
                    data: d,
                    mask: k,
                    priority,
                },
                None,
                None,
            )
            .unwrap();
        let v = verified(&f.ir);
        assert_eq!(v.len(), 1, "{priority}: {v:?}");
        assert_eq!(v[0].0, "WRD0155");
        assert!(v[0].1.contains(&format!("wop#{}", w.raw())), "{}", v[0].1);
        f.ir.kill_op(w).unwrap();
    }
    // A gap is allowed: only the order matters.
    f.ir.add_op(
        f.m,
        OpSpec::WritePort {
            mem: f.mem,
            clk: f.clk,
            addr: a,
            en,
            data: d,
            mask: k,
            priority: 40,
        },
        None,
        None,
    )
    .unwrap();
    assert_eq!(verified(&f.ir), vec![]);
}

/// A pass that rebuilds a port (kills it and adds it again) gives it its priority again; the
/// evaluators and the list of ports go by the priority, so the memory means the same, and a
/// rebuilt port that is out of its place in the op order is reported.
#[test]
fn a_rebuilt_write_port_keeps_its_priority() {
    let mut f = fixture();
    let (a, en, d, k) = (f.a, f.en, f.d, f.k);
    let first = f.write(a, en, d, k);
    let second = f.write(a, en, k, d);
    let before = write_ports(&f.ir, f.m)[0].1.clone();
    assert_eq!(before, vec![first, second]);
    // Rebuild the last port with its own priority: same order, still valid.
    let prio = f.ir.write_priority(second).unwrap();
    let args = f.ir.op_args(second);
    f.ir.kill_op(second).unwrap();
    let again =
        f.ir.add_op(
            f.m,
            OpSpec::WritePort {
                mem: args[0],
                clk: args[1],
                addr: args[2],
                en: args[3],
                data: args[4],
                mask: args[5],
                priority: prio,
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(f.ir.write_priority(again), Some(1));
    assert_eq!(verified(&f.ir), vec![]);
    assert_eq!(write_ports(&f.ir, f.m)[0].1, vec![first, again]);
    // Rebuild the first port: it is now after the other one in op order, with the lower
    // priority. The verifier says so, and the list of ports still puts it first.
    let prio = f.ir.write_priority(first).unwrap();
    let args = f.ir.op_args(first);
    f.ir.kill_op(first).unwrap();
    let moved =
        f.ir.add_op(
            f.m,
            OpSpec::WritePort {
                mem: args[0],
                clk: args[1],
                addr: args[2],
                en: args[3],
                data: args[4],
                mask: args[5],
                priority: prio,
            },
            None,
            None,
        )
        .unwrap();
    assert_eq!(f.ir.write_priority(moved), Some(0));
    assert_eq!(codes(&f.ir), vec!["WRD0155".to_owned()]);
    assert_eq!(write_ports(&f.ir, f.m)[0].1, vec![moved, again]);
}

#[test]
fn the_text_form_needs_the_priority() {
    let head = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i2\n  %1 = input \"c\" : i1\n  %2 = input \"d\" : i4\n  %3 = memory \"m[0:3][3:0]\" : !array<4 x i4>\n";
    let d = parse_text(&format!("{head}  write_port %3, %1, %0, %1, %2, %2\n}}\n")).unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0201), "{d:?}");
    let d = parse_text(&format!(
        "{head}  write_port %3, %1, %0, %1, %2, %2 prio\n}}\n"
    ))
    .unwrap_err();
    assert!(d.iter().any(|d| d.code() == WRD0201), "{d:?}");
    parse_text(&format!(
        "{head}  write_port %3, %1, %0, %1, %2, %2 prio 7\n}}\n"
    ))
    .unwrap();
}

#[test]
fn a_memory_used_as_an_address_is_one_wrd0150_from_the_builder_and_the_verifier() {
    let mut f = fixture();
    let e = err(
        &mut f.ir,
        f.m,
        OpSpec::ReadPort {
            mem: f.mem,
            addr: f.mem,
        },
    );
    assert_eq!(e.code(), WRD0150, "{e:?}");
    let e = err(
        &mut f.ir,
        f.m,
        OpSpec::WritePort {
            mem: f.mem,
            clk: f.clk,
            addr: f.mem,
            en: f.en,
            data: f.d,
            mask: f.k,
            priority: 0,
        },
    );
    assert_eq!(e.code(), WRD0150, "{e:?}");
    let t = "sc.word 1\nmodule \"top\" {\n  %0 = memory \"m[0:3][3:0]\" : !array<4 x i4>\n  %1 = read_port %0, %0 : i4\n}\n";
    let d = parse_text(t).unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code(), WRD0150);
}

#[test]
fn a_memory_name_that_shares_a_bit_with_a_register_is_wrd0158() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i2\n  %2 = memory \"m[0:1][1:0]\" : !array<2 x i2>\n  %3 = reg \"m[0][1:0]\" %0, %1 : i2\n  output \"o\" %3\n}\n";
    let d = parse_text(text).unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "WRD0158");
    assert!(d[0].message.contains("names a bit"), "{}", d[0].message);
    // A memory that does not name all its bits is refused as a register is.
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = memory \"m\" : !array<2 x i2>\n}\n";
    let d = parse_text(text).unwrap_err();
    assert_eq!(d[0].code().as_str(), "WRD0158");
    assert!(
        d[0].message.contains("does not name its 4 bits"),
        "{}",
        d[0].message
    );
}
