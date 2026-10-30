//! Tests of the mapping of the Word IR onto the equivalence model.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code: a failed unwrap is the failure, and the builders use short names"
)]

use std::collections::BTreeMap;

use sc_api::diag::{Diagnostic, Severity};
use sc_equiv_model::ir::{Bit4, Bits4, Dir, InstTarget, Level, Model, Module, Op, SigId};
use sc_equiv_model::verify::verify;
use sc_equiv_word::codes::{EQV0211, EQV0212, EQV0213};
use sc_equiv_word::{Mapped, read_text, to_model};
use sc_word::codes::{WRD0104, WRD0114, WRD0121};
use sc_word::{OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};

fn parse(text: &str) -> WordIr {
    read_text(text, "t.wir")
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0
}

fn map(text: &str, top: &str) -> Mapped {
    let m = to_model(&parse(text), top).unwrap_or_else(|d| panic!("{d:#?}"));
    if let Err(d) = verify(&m.model) {
        panic!("the model does not verify: {d:#?}");
    }
    m
}

fn top_module(m: &Mapped) -> &Module {
    &m.model.modules[m.model.top.index()]
}

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

// ---- a small evaluator of the nodes the mapping builds -----------------------------------

struct Eval<'a> {
    m: &'a Module,
    inputs: BTreeMap<&'a str, u64>,
    free: u64,
    memo: BTreeMap<SigId, u64>,
}

impl Eval<'_> {
    fn mask(&self, s: SigId) -> u64 {
        let w = self.m.sigs[s.index()].width;
        if w >= 64 { u64::MAX } else { (1u64 << w) - 1 }
    }

    fn get(&mut self, s: SigId) -> u64 {
        if let Some(v) = self.memo.get(&s) {
            return *v;
        }
        let v = self.compute(s) & self.mask(s);
        self.memo.insert(s, v);
        v
    }

    fn compute(&mut self, s: SigId) -> u64 {
        if let Some(p) = self.m.ports.iter().find(|p| p.dir == Dir::In && p.sig == s) {
            return self.inputs[p.name.to_string().as_str()];
        }
        let node = self.m.nodes.iter().find(|n| n.out == s).unwrap().clone();
        let a: Vec<u64> = node.args.iter().map(|x| self.get(*x)).collect();
        match node.op {
            Op::Const(b) => b
                .bits()
                .iter()
                .enumerate()
                .map(|(i, x)| u64::from(*x == Bit4::One) << i)
                .sum(),
            Op::Free => self.free,
            Op::RedOr => u64::from(a[0] != 0),
            Op::Eq => u64::from(a[0] == a[1]),
            Op::Or => a[0] | a[1],
            Op::Div { signed: false } => a[0].checked_div(a[1]).unwrap_or(0),
            Op::Mod { signed: false } => a[0].checked_rem(a[1]).unwrap_or(0),
            Op::Mux { .. } => {
                if a[0] == 1 {
                    a[1]
                } else {
                    a[2]
                }
            }
            other => panic!("the test evaluator does not know {other:?}"),
        }
    }
}

fn eval_out(m: &Module, out: &str, inputs: &[(&str, u64)], free: u64) -> u64 {
    let port = m
        .ports
        .iter()
        .find(|p| p.dir == Dir::Out && p.name.to_string() == out)
        .unwrap();
    let mut e = Eval {
        m,
        inputs: inputs.iter().copied().collect(),
        free,
        memo: BTreeMap::new(),
    };
    e.get(port.sig)
}

// ---- free values ---------------------------------------------------------------------------

#[test]
fn dontcare_is_free() {
    let m = map(
        "sc.word 1\nmodule \"top\" {\n  %0 = dontcare : i8\n  output \"y\" %0\n}\n",
        "top",
    );
    let t = top_module(&m);
    let y = t.ports.iter().find(|p| p.dir == Dir::Out).unwrap().sig;
    let driver = t.nodes.iter().find(|n| n.out == y).unwrap();
    assert_eq!(driver.op, Op::Free);
    assert_eq!(t.sigs[y.index()].width, 8);
}

fn div_text(op: &str) -> String {
    format!(
        "sc.word 1\nmodule \"top\" {{\n  %0 = input \"a\" : i8\n  %1 = input \"b\" : i8\n  \
         %2 = {op} %0, %1 : i8\n  output \"y\" %2\n}}\n"
    )
}

#[test]
fn div_by_zero_is_free() {
    for (op, f) in [
        ("divu", (|a: u64, b: u64| a / b) as fn(u64, u64) -> u64),
        ("modu", |a, b| a % b),
    ] {
        let m = map(&div_text(op), "top");
        let t = top_module(&m);
        for free in [0x0a, 0x05] {
            // A nonzero divisor gives the quotient or remainder, whatever the free value is.
            assert_eq!(
                eval_out(t, "y", &[("a", 100), ("b", 7)], free),
                f(100, 7),
                "{op}"
            );
            // A zero divisor gives the free value.
            assert_eq!(
                eval_out(t, "y", &[("a", 100), ("b", 0)], free),
                free,
                "{op} by zero"
            );
        }
    }
    // The signed forms keep their signedness.
    for (op, signed_div) in [("divs", true), ("mods", false)] {
        let m = map(&div_text(op), "top");
        let has = top_module(&m).nodes.iter().any(|n| {
            if signed_div {
                n.op == Op::Div { signed: true }
            } else {
                n.op == Op::Mod { signed: true }
            }
        });
        assert!(has, "{op}");
    }
}

#[test]
fn onehot_off_is_free() {
    let m = map(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"s\" : i3\n  %1 = input \"d0\" : i4\n  \
         %2 = input \"d1\" : i4\n  %3 = input \"d2\" : i4\n  %4 = onehot_mux %0, %1, %2, %3 : i4\n  \
         output \"y\" %4\n}\n",
        "top",
    );
    let t = top_module(&m);
    let data = [("d0", 3), ("d1", 9), ("d2", 12)];
    for s in 0u64..8 {
        let inputs = [("s", s), data[0], data[1], data[2]];
        let (a, b) = (
            eval_out(t, "y", &inputs, 0x5),
            eval_out(t, "y", &inputs, 0xa),
        );
        if s.is_power_of_two() {
            let i = s.trailing_zeros() as usize;
            assert_eq!((a, b), (data[i].1, data[i].1), "s={s:03b}");
        } else {
            assert_eq!((a, b), (0x5, 0xa), "s={s:03b} is not one-hot");
        }
    }
}

#[test]
fn tristate_off_is_free() {
    let m = map(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"e\" : i1\n  %1 = input \"d\" : i4\n  \
         %2 = tristate %0, %1 : i4\n  output \"y\" %2\n}\n",
        "top",
    );
    let t = top_module(&m);
    assert_eq!(eval_out(t, "y", &[("e", 1), ("d", 6)], 0xf), 6);
    assert_eq!(eval_out(t, "y", &[("e", 0), ("d", 6)], 0xf), 0xf);
    assert_eq!(eval_out(t, "y", &[("e", 0), ("d", 6)], 0x1), 0x1);
}

// ---- registers -----------------------------------------------------------------------------

fn reg_text(name: &str, width: u32, tail: &str) -> String {
    format!(
        "sc.word 1\nmodule \"top\" {{\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i{width}\n  \
         %2 = input \"r\" : i1\n  %3 = input \"e\" : i1\n  %4 = input \"v\" : i{width}\n  \
         %5 = const 0x1 : i{width}\n  %6 = reg \"{name}\" %0, %1{tail} : i{width}\n  \
         output \"q\" %6\n}}\n"
    )
}

#[test]
fn unreset_reg_is_free_at_start() {
    let m = map(&reg_text("q[3:0]", 4, ""), "top");
    let r = &top_module(&m).regs[0];
    assert_eq!(r.init, None);
    assert!(r.sync_rst.is_none() && r.async_rst.is_none() && r.en.is_none());
}

#[test]
fn async_reset_constant_maps() {
    let m = map(&reg_text("q[3:0]", 4, " rst async %2, %5"), "top");
    let t = top_module(&m);
    let (sig, level, value) = t.regs[0].async_rst.clone().unwrap();
    assert_eq!(level, Level::High);
    assert_eq!(value, Bits4::from_u64(4, 1));
    let r = t.ports.iter().find(|p| p.name.to_string() == "r").unwrap();
    assert_eq!(sig, r.sig);
    assert_eq!(t.regs[0].init, None);
}

#[test]
fn sync_reset_constant_and_enable() {
    let m = map(&reg_text("q[3:0]", 4, " en %3 rst sync %2, %5"), "top");
    let t = top_module(&m);
    let reg = &t.regs[0];
    assert_eq!(reg.sync_rst.clone().unwrap().1, Bits4::from_u64(4, 1));
    let e = t.ports.iter().find(|p| p.name.to_string() == "e").unwrap();
    assert_eq!(reg.en, Some(e.sig));
}

#[test]
fn sync_reset_non_constant_goes_into_d() {
    let m = map(&reg_text("q[3:0]", 4, " rst sync %2, %4"), "top");
    let t = top_module(&m);
    let reg = &t.regs[0];
    assert!(reg.sync_rst.is_none());
    assert_eq!(reg.en, None);
    let ins = [("clk", 0), ("d", 3), ("v", 9)];
    let eval = |r: u64| {
        let mut e = Eval {
            m: t,
            inputs: ins.iter().copied().chain([("r", r), ("e", 0)]).collect(),
            free: 0,
            memo: BTreeMap::new(),
        };
        e.get(reg.d)
    };
    assert_eq!(eval(1), 9);
    assert_eq!(eval(0), 3);
    // With an enable the register loads when the reset or the enable is active.
    let m = map(&reg_text("q[3:0]", 4, " en %3 rst sync %2, %4"), "top");
    let t = top_module(&m);
    let en = t.regs[0].en.unwrap();
    let eval_en = |r: u64, e: u64| {
        let mut ev = Eval {
            m: t,
            inputs: ins.iter().copied().chain([("r", r), ("e", e)]).collect(),
            free: 0,
            memo: BTreeMap::new(),
        };
        ev.get(en)
    };
    assert_eq!(
        [eval_en(0, 0), eval_en(0, 1), eval_en(1, 0), eval_en(1, 1)],
        [0, 1, 1, 1]
    );
}

// ---- names ---------------------------------------------------------------------------------

fn reg_bits(name: &str, width: u32) -> Vec<String> {
    let m = map(&reg_text(name, width, ""), "top");
    let reg = &top_module(&m).regs[0];
    assert_eq!(reg.name.width(), Some(u64::from(width)), "{name}");
    (0..u64::from(width)).map(|i| reg.name.bit(i)).collect()
}

#[test]
fn declared_index_descending_range() {
    assert_eq!(reg_bits("q[7:4]", 4), ["q[4]", "q[5]", "q[6]", "q[7]"]);
}

#[test]
fn declared_index_ascending_range() {
    assert_eq!(reg_bits("q[4:7]", 4), ["q[7]", "q[6]", "q[5]", "q[4]"]);
    assert_eq!(reg_bits("q[0:3]", 4), ["q[3]", "q[2]", "q[1]", "q[0]"]);
}

#[test]
fn generate_and_struct_names() {
    assert_eq!(
        reg_bits("genblk3[1].c[3:0]", 4),
        [
            "genblk3[1].c[0]",
            "genblk3[1].c[1]",
            "genblk3[1].c[2]",
            "genblk3[1].c[3]"
        ]
    );
    assert_eq!(reg_bits("s.g,s.f[3:2]", 3), ["s.f[2]", "s.f[3]", "s.g"]);
    assert_eq!(reg_bits("g[1].h[0].c", 1), ["g[1].h[0].c"]);
}

#[test]
fn multi_selector_names() {
    assert_eq!(
        reg_bits("m[1][1:0],m[0][7:6]", 4),
        ["m[0][6]", "m[0][7]", "m[1][0]", "m[1][1]"]
    );
    assert_eq!(reg_bits("mem[3][7:0]", 8)[0], "mem[3][0]");
}

#[test]
fn escaped_names() {
    // The name is quoted twice: once for the name grammar, once for the string of the text.
    assert_eq!(reg_bits("a\\\\,b[1:0]", 2), ["a\\,b[0]", "a\\,b[1]"]);
    assert_eq!(reg_bits("foo\\\\[3\\\\]", 1), ["foo\\[3\\]"]);
}

#[test]
fn comma_list_name_bit_order() {
    assert_eq!(
        reg_bits("ents[0].valid,ents[0].tag[3:0]", 5),
        [
            "ents[0].tag[0]",
            "ents[0].tag[1]",
            "ents[0].tag[2]",
            "ents[0].tag[3]",
            "ents[0].valid"
        ]
    );
}

/// A top module with one register named `name`, built without the verifier of the reader.
fn built_reg(names: &[(&str, u32)]) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = value(
        &mut ir,
        m,
        OpSpec::Input {
            name: "clk",
            width: 1,
        },
    );
    for (i, (name, w)) in names.iter().enumerate() {
        let d = value(
            &mut ir,
            m,
            OpSpec::Input {
                name: ["d0", "d1", "d2"][i],
                width: *w,
            },
        );
        let q = value(
            &mut ir,
            m,
            OpSpec::Reg {
                name,
                clk,
                d,
                en: None,
                reset: None,
            },
        );
        ir.add_op(
            m,
            OpSpec::Output {
                name: ["q0", "q1", "q2"][i],
                value: q,
            },
            None,
            None,
        )
        .unwrap();
    }
    ir
}

fn value(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> ValueId {
    let op = ir.add_op(m, spec, None, None).unwrap();
    ValueId::new(ir.op_results(op).start)
}

#[test]
fn unparsable_name_is_note_eqv0213() {
    let ir = built_reg(&[("q[x", 4)]);
    let m = to_model(&ir, "top").unwrap();
    assert_eq!(codes(&m.notes), ["EQV0213"]);
    let n = &m.notes[0];
    assert_eq!(n.code(), &EQV0213);
    assert_eq!(n.severity(), Severity::Note);
    assert!(n.message.contains("\"q[x\""), "{}", n.message);
    assert!(n.message.contains("\"top\""), "{}", n.message);
    // The register keeps no declared name and the model verifies.
    assert_eq!(top_module(&m).regs[0].name.0.len(), 0);
    verify(&m.model).unwrap();
}

#[test]
fn register_name_bits_are_wrd0121() {
    // Grammar fine, wrong number of bits.
    let e = to_model(&built_reg(&[("q[3:0]", 8)]), "top").unwrap_err();
    assert_eq!(codes(&e), ["WRD0121"]);
    assert_eq!(e[0].code(), &WRD0121);
    assert!(
        e[0].message.contains("does not name its 8 bits"),
        "{}",
        e[0].message
    );
    // Two registers share the bit q[1].
    let e = to_model(&built_reg(&[("q[1:0]", 2), ("q[2:1]", 2)]), "top").unwrap_err();
    assert_eq!(codes(&e), ["WRD0121"]);
    assert!(e[0].message.contains("\"q[1]\""), "{}", e[0].message);
    // Disjoint names are fine.
    to_model(&built_reg(&[("q[1:0]", 2), ("q[3:2]", 2)]), "top").unwrap();
    // An empty name.
    let e = to_model(&built_reg(&[("", 2)]), "top").unwrap_err();
    assert_eq!(codes(&e), ["WRD0121"]);
    assert!(e[0].message.contains("empty"), "{}", e[0].message);
}

// ---- state and hierarchy ---------------------------------------------------------------------

#[test]
fn word_clock_gate_maps_to_enable() {
    let m = map(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"en\" : i1\n  \
         %2 = input \"te\" : i1\n  %3 = clock_gate \"g\" %0, %1, %2 : i1\n  output \"gclk\" %3\n}\n",
        "top",
    );
    let t = top_module(&m);
    let port = |n: &str| {
        t.ports
            .iter()
            .find(|p| p.name.to_string() == n)
            .unwrap()
            .sig
    };
    let g = &t.clock_gates[0];
    assert_eq!(g.clk, port("clk"));
    assert_eq!(g.en, port("en"));
    assert_eq!(g.te, port("te"));
    assert_eq!(g.gclk, port("gclk"));
}

#[test]
fn word_clock_gate_te_enables() {
    // The model gate opens on `en | te`: the test enable is its own operand, distinct from the
    // enable, so a test enable alone opens it.
    let m = map(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"en\" : i1\n  \
         %2 = input \"te\" : i1\n  %3 = clock_gate \"g\" %0, %1, %2 : i1\n  output \"gclk\" %3\n}\n",
        "top",
    );
    let g = &top_module(&m).clock_gates[0];
    assert_ne!(g.en, g.te);
    // The gate has one name per bit like a register; it parses as `g`.
    assert_eq!(m.notes.len(), 0);
}

const LIB: &str = "sc.word 1\nlibrary \"INVX1\" {\n  %0 = input \"A\" : i1\n  \
                   %1 = output \"Y\" %0 : i1\n}\nmodule \"top\" {\n  %0 = input \"a\" : i1\n  \
                   %1 = inst \"INVX1\" \"u0\" (%0) : i1\n  output \"y\" %1\n}\n";

#[test]
fn library_inst_is_blackbox() {
    let m = map(LIB, "top");
    // The library module has no model module.
    assert_eq!(m.model.modules.len(), 1);
    let inst = &top_module(&m).insts[0];
    assert_eq!(inst.name, "u0");
    assert_eq!(inst.target, InstTarget::Cell("INVX1".to_owned()));
    let conns: Vec<_> = inst
        .conns
        .iter()
        .map(|c| (c.port.as_str(), c.dir))
        .collect();
    assert_eq!(conns, [("A", Dir::In), ("Y", Dir::Out)]);
}

#[test]
fn module_inst_keeps_hierarchy_and_reaches_only_used_modules() {
    // `dead` holds a latch and is never instantiated: it is not mapped, so it is no error.
    let text = "sc.word 1\nmodule \"dead\" {\n  %0 = input \"e\" : i1\n  %1 = input \"d\" : i1\n  \
                %2 = latch \"l\" %0, %1 : i1\n  output \"y\" %2\n}\nmodule \"sub\" {\n  \
                %0 = input \"a\" : i1\n  %1 = not %0 : i1\n  output \"y\" %1\n}\nmodule \"top\" {\n  \
                %0 = input \"a\" : i1\n  %1 = inst \"sub\" \"u\" (%0) : i1\n  output \"y\" %1\n}\n";
    let m = map(text, "top");
    let names: Vec<&str> = m.model.modules.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names, ["sub", "top"]);
    let inst = &top_module(&m).insts[0];
    assert_eq!(
        inst.target,
        InstTarget::Module(sc_equiv_model::ir::ModuleId(0))
    );
    assert_eq!(inst.conns.len(), 2);
}

#[test]
fn latch_is_eqv0211() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"e\" : i1\n  %1 = input \"d\" : i1\n  \
                %2 = latch \"l\" %0, %1 : i1\n  output \"y\" %2\n}\n";
    let e = to_model(&parse(text), "top").unwrap_err();
    assert_eq!(codes(&e), ["EQV0211"]);
    assert_eq!(e[0].code(), &EQV0211);
    assert!(e[0].message.contains("latch \"l\""), "{}", e[0].message);
    assert!(e[0].message.contains("\"top\""), "{}", e[0].message);
}

#[test]
fn top_not_found_is_eqv0212() {
    let ir = parse(LIB);
    for top in ["nope", "INVX1"] {
        let e = to_model(&ir, top).unwrap_err();
        assert_eq!(codes(&e), ["EQV0212"], "{top}");
        assert_eq!(e[0].code(), &EQV0212);
        assert!(e[0].message.contains(top), "{}", e[0].message);
    }
}

#[test]
fn mapping_is_deterministic() {
    let a = map(LIB, "top");
    let b = map(LIB, "top");
    assert_eq!(a, b);
}

// ---- combinational cycles ----------------------------------------------------------------------

fn find_op(ir: &WordIr, m: WModuleId, kind: OpKind) -> sc_word::OpId {
    ir.ops_of(m)
        .into_iter()
        .find(|o| ir.op_kind(*o) == kind)
        .unwrap()
}

fn module_named(ir: &WordIr, name: &str) -> WModuleId {
    ir.modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == name)
        .unwrap()
}

#[test]
fn word_cycle_without_instances_is_wrd0104() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = value(
        &mut ir,
        m,
        OpSpec::Input {
            name: "a",
            width: 4,
        },
    );
    let n1 = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Not,
                args: &[a],
            },
            None,
            None,
        )
        .unwrap();
    let v1 = ValueId::new(ir.op_results(n1).start);
    let v2 = value(
        &mut ir,
        m,
        OpSpec::Nary {
            kind: OpKind::Not,
            args: &[v1],
        },
    );
    ir.set_arg(n1, 0, v2).unwrap();
    let e = to_model(&ir, "top").unwrap_err();
    assert_eq!(codes(&e), ["WRD0104"]);
    assert_eq!(e[0].code(), &WRD0104);
    assert!(
        e[0].message.contains("without instances"),
        "{}",
        e[0].message
    );
}

/// `a = {x, z}` goes through `pass` and `%4` reads bit `lo` of the result. The text is
/// acyclic through the register-free word graph only when `z` is a plain input.
fn inst_cycle_ir() -> WordIr {
    parse(
        "sc.word 1\nmodule \"pass\" {\n  %0 = input \"a\" : i2\n  output \"y\" %0\n}\n\
         module \"top\" {\n  %0 = input \"x\" : i1\n  %1 = input \"z\" : i1\n  \
         %2 = concat %0, %1 : i2\n  %3 = inst \"pass\" \"u\" (%2) : i2\n  \
         %4 = slice %3, 1 : i1\n  %5 = slice %3, 0 : i1\n  output \"hi\" %4\n  output \"lo\" %5\n}\n",
    )
}

fn feed_back(ir: &mut WordIr, slice_value: usize) {
    let top = module_named(ir, "top");
    let concat = find_op(ir, top, OpKind::Concat);
    let slices: Vec<_> = ir
        .ops_of(top)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Slice)
        .collect();
    let v = ValueId::new(ir.op_results(slices[slice_value]).start);
    ir.set_arg(concat, 1, v).unwrap();
}

#[test]
fn word_cycle_through_instance_without_bit_cycle_is_accepted() {
    // z = y[1] and y[1] = a[1] = x: a word cycle, no bit depends on itself.
    let mut ir = inst_cycle_ir();
    feed_back(&mut ir, 0);
    let m = to_model(&ir, "top").unwrap();
    assert_eq!(m.model.modules.len(), 2);
}

#[test]
fn bit_cycle_through_instance_is_wrd0104() {
    // z = y[0] and y[0] = a[0] = z: a bit depends on itself.
    let mut ir = inst_cycle_ir();
    feed_back(&mut ir, 1);
    let e = to_model(&ir, "top").unwrap_err();
    assert_eq!(codes(&e), ["WRD0104"]);
    assert!(
        e[0].message.contains("depends on itself"),
        "{}",
        e[0].message
    );
    assert!(e[0].message.contains("\"top\""), "{}", e[0].message);
}

#[test]
fn bit_cycle_through_library_cell_uses_listed_inputs() {
    // The cell output depends on input A only. B is not read, so feeding Y back into B is no
    // cycle, and feeding it back into A is one.
    let lib = "sc.word 1\nlibrary \"C\" {\n  %0 = input \"A\" : i1\n  %1 = input \"B\" : i1\n  \
               %2 = output \"Y\" %0 : i1\n}\nmodule \"top\" {\n  %0 = input \"x\" : i1\n  \
               %1 = input \"z\" : i1\n  %2 = inst \"C\" \"u\" (%0, %1) : i1\n  output \"y\" %2\n}\n";
    for (arg, cyclic) in [(1, false), (0, true)] {
        let mut ir = parse(lib);
        let top = module_named(&ir, "top");
        let inst = find_op(&ir, top, OpKind::Inst);
        let y = ValueId::new(ir.op_results(inst).start);
        ir.set_arg(inst, arg, y).unwrap();
        let r = to_model(&ir, "top");
        assert_eq!(r.is_err(), cyclic, "arg {arg}");
        if let Err(e) = r {
            assert_eq!(codes(&e), ["WRD0104"]);
        }
    }
}

#[test]
fn recursive_hierarchy_is_wrd0114() {
    let mut ir = WordIr::new();
    let a = ir.add_module("a").unwrap();
    let b = ir.add_module("b").unwrap();
    let ia = ir
        .add_op(
            a,
            OpSpec::Inst {
                callee: b,
                name: "u",
                args: &[],
            },
            None,
            None,
        )
        .unwrap();
    let _ = ia;
    ir.add_op(
        b,
        OpSpec::Inst {
            callee: a,
            name: "v",
            args: &[],
        },
        None,
        None,
    )
    .unwrap();
    let e = to_model(&ir, "a").unwrap_err();
    assert_eq!(codes(&e), ["WRD0114"]);
    assert_eq!(e[0].code(), &WRD0114);
}

#[test]
fn async_reset_value_through_the_api_is_constant() {
    // The Word IR refuses a non-constant asynchronous reset value, so the mapping sees constants.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = value(
        &mut ir,
        m,
        OpSpec::Input {
            name: "clk",
            width: 1,
        },
    );
    let r = value(
        &mut ir,
        m,
        OpSpec::Input {
            name: "r",
            width: 1,
        },
    );
    let d = value(
        &mut ir,
        m,
        OpSpec::Input {
            name: "d",
            width: 2,
        },
    );
    let rv = value(
        &mut ir,
        m,
        OpSpec::Input {
            name: "v",
            width: 2,
        },
    );
    let e = ir.add_op(
        m,
        OpSpec::Reg {
            name: "q[1:0]",
            clk,
            d,
            en: None,
            reset: Some(Reset {
                kind: ResetKind::Async,
                signal: r,
                value: rv,
            }),
        },
        None,
        None,
    );
    assert!(e.is_err());
}

// ---- every example of the format page --------------------------------------------------------

#[test]
fn every_page_example_maps_and_verifies() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/site/src/content/docs/formats/word-text.md");
    let page = std::fs::read_to_string(&path).unwrap();
    let mut blocks = Vec::new();
    let mut open: Option<String> = None;
    for line in page.lines() {
        match (&mut open, line) {
            (None, "```sc.word") => open = Some(String::new()),
            (Some(_), "```") => blocks.extend(open.take()),
            (Some(b), l) => {
                b.push_str(l);
                b.push('\n');
            }
            (None, _) => {}
        }
    }
    assert!(blocks.len() >= 20, "{} blocks", blocks.len());
    for (i, text) in blocks.iter().enumerate() {
        let top = text
            .lines()
            .filter_map(|l| l.strip_prefix("module \""))
            .filter_map(|l| l.split('"').next())
            .next_back()
            .unwrap();
        let ir = parse(text);
        let mapped = to_model(&ir, top);
        // A page example with a latch is outside the one-clock subset.
        match mapped {
            Ok(m) => {
                let r: Result<(), Vec<Diagnostic>> = verify(&m.model);
                assert!(r.is_ok(), "block {i}: {r:#?}\n{text}");
            }
            Err(e) => {
                assert_eq!(codes(&e), ["EQV0211"], "block {i}: {e:#?}\n{text}");
                assert!(text.contains(" = latch "), "block {i}");
            }
        }
    }
}

#[allow(dead_code)]
fn _model_type(_: &Model) {}
