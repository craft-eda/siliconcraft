#![allow(clippy::unwrap_used, reason = "tests")]

use sc_equiv_model::ir::{
    Bit4, Bits4, Conn, DeclName, Edge, Inst, Level, ModuleId, Port, Reg, RegName, Sig,
    gold_inst_name,
};

use super::*;

fn module(name: &str) -> Module {
    Module {
        name: name.to_owned(),
        ports: Vec::new(),
        sigs: Vec::new(),
        nodes: Vec::new(),
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: Vec::new(),
        insts: Vec::new(),
    }
}

fn sig(m: &mut Module, width: u32) -> SigId {
    m.sigs.push(Sig { width, name: None });
    SigId(u32::try_from(m.sigs.len() - 1).unwrap())
}

fn input(m: &mut Module, name: &str, width: u32) -> SigId {
    let s = sig(m, width);
    m.ports.push(Port {
        name: DeclName::parse(&format!("{name}[{}:0]", width - 1)).unwrap(),
        dir: Dir::In,
        sig: s,
    });
    s
}

fn emit(m: &mut Module, op: Op, args: &[SigId], width: u32) -> SigId {
    let out = sig(m, width);
    let args = args.to_vec();
    m.nodes.push(Node { op, args, out });
    out
}

fn tied(m: &mut Module, width: u32) -> SigId {
    emit(m, Op::Const(Bits4::repeat(Bit4::One, width)), &[], width)
}

/// A register `r` with the reset value `value`; gives its output.
fn reg(m: &mut Module, value: SigId) -> SigId {
    let w = width(m, value);
    let (clk, rst, q) = (sig(m, 1), sig(m, 1), sig(m, w));
    m.regs.push(Reg {
        name: RegName::parse("r").unwrap(),
        clk,
        edge: Edge::Pos,
        d: q,
        en: None,
        sync_rst: None,
        async_rst: Some((rst, Level::Low, value)),
        init: None,
        q,
    });
    q
}

fn checked(modules: &[Module]) -> Result<(), String> {
    check(modules, 0, &BTreeMap::new(), Rules::exact()).map_err(|d| {
        assert_eq!(*d[0].code(), EQV0126);
        d[0].message.clone()
    })
}

/// The check of one module whose reset value `value` makes from the input `v` of four bits and a constant `c`.
fn of(value: impl FnOnce(&mut Module, SigId, SigId) -> SigId) -> Result<(), String> {
    let mut m = module("top");
    let v = input(&mut m, "v", 4);
    let c = tied(&mut m, 4);
    let value = value(&mut m, v, c);
    reg(&mut m, value);
    checked(&[m])
}

/// Wiring is followed bit by bit: only the bits that the value reads count.
#[test]
fn wiring_carries_a_constant_bit_by_bit() {
    let slice = |lo| Op::Slice { lo, width: 4 };
    let ext = |signed| Op::Ext { signed, width: 6 };
    assert_eq!(of(|_, _, c| c), Ok(()));
    // `{v, c}` and `{c, v}`: the low half, the high half, and one bit across the border.
    for (lo, v_low, is_ok) in [
        (0, false, true),
        (1, false, false),
        (4, false, false),
        (4, true, true),
        (3, true, false),
        (0, true, false),
    ] {
        let got = of(|m, v, c| {
            let args = if v_low { [c, v] } else { [v, c] };
            let both = emit(m, Op::Concat, &args, 8);
            emit(m, slice(lo), &[both], 4)
        });
        assert_eq!(got.is_ok(), is_ok, "{lo} {v_low}: {got:?}");
    }
    let top_bits = Op::Slice { lo: 4, width: 2 };
    for (signed, is_ok) in [(false, true), (true, false)] {
        let got = of(|m, v, _| {
            let wide = emit(m, ext(signed), &[v], 6);
            emit(m, top_bits.clone(), &[wide], 2)
        });
        assert_eq!(got.is_ok(), is_ok, "{signed}");
    }
    assert!(of(|m, _, c| emit(m, ext(true), &[c], 6)).is_ok());
    for (from_v, is_ok) in [(false, true), (true, false)] {
        let got = of(|m, v, c| emit(m, Op::Repl(2), &[if from_v { v } else { c }], 8));
        assert_eq!(got.is_ok(), is_ok, "{from_v}");
    }
}

/// Every operand of an operator has to be a constant, in every place.
#[test]
fn an_operator_needs_all_its_operands() {
    assert_eq!(of(|m, _, c| emit(m, Op::Add, &[c, c], 4)), Ok(()));
    for args in [0, 1] {
        let got = of(|m, v, c| {
            let mut a = [c, c];
            a[args] = v;
            emit(m, Op::And, &a, 4)
        });
        assert!(
            got.unwrap_err()
                .contains("(it follows `v` of module `top`)")
        );
    }
}

#[test]
fn what_has_no_constant_varies() {
    let follows = |r: Result<(), String>, what: &str| {
        let e = r.unwrap_err();
        let want = format!(
            "the reset branch assigns bit 0 of `r` a value that is not a constant (it follows {what})"
        );
        assert_eq!(e, want);
    };
    let logic = "logic of module `top`";
    for op in [Op::Undriven, Op::Free, Op::Resolve, Op::Add] {
        follows(of(|m, _, _| emit(m, op, &[], 4)), logic);
    }
    let got = of(|m, _, c| {
        let en = tied(m, 1);
        emit(m, Op::Tristate { en, d: c }, &[], 4)
    });
    follows(got, logic);
    // A signal without a driver, as the outputs of instances, latches and clock gates are here.
    follows(of(|m, _, _| sig(m, 4)), logic);
    // A register is no constant, also when it never leaves its reset value.
    follows(of(|m, _, c| reg(m, c)), "`r` of module `top`");
    // `assign a = b; assign b = a;`
    let got = of(|m, _, _| {
        let (a, b) = (sig(m, 4), sig(m, 4));
        for (from, to) in [(a, b), (b, a)] {
            let args = vec![from, from];
            m.nodes.push(Node {
                op: Op::And,
                args,
                out: to,
            });
        }
        a
    });
    follows(got, "itself through logic of module `top`");
}

/// One bit that two paths read is no loop.
#[test]
fn a_bit_that_is_read_twice_is_followed_once() {
    let got = of(|m, _, c| {
        let mut s = c;
        // Without the memory of the bits this is 2^64 paths.
        for _ in 0..64 {
            s = emit(m, Op::Xor, &[s, s], 4);
        }
        s
    });
    assert_eq!(got, Ok(()));
}

fn instance(m: &mut Module, name: &str, of: u32, port: &str, sig: SigId) {
    m.insts.push(Inst {
        name: gold_inst_name(name).unwrap(),
        target: InstTarget::Module(ModuleId(of)),
        conns: vec![Conn {
            port: format!("{port}[3:0]"),
            dir: Dir::In,
            sig,
        }],
    });
}

/// The port of a module is followed into each instance of it, in each module that holds one.
#[test]
fn every_instance_has_to_tie_the_port() {
    // `top` holds `mid` and `leaf`, `mid` holds `leaf`; `varies` says which connection reads an input.
    let design = |varies: Option<&str>| {
        let (mut top, mut mid, mut leaf) = (module("top"), module("mid"), module("leaf"));
        let (v, c) = (input(&mut top, "v", 4), tied(&mut top, 4));
        let pick = |at| if varies == Some(at) { v } else { c };
        instance(&mut top, "a", 1, "p", pick("a"));
        instance(&mut top, "b", 2, "p", pick("b"));
        let p = input(&mut mid, "p", 4);
        instance(&mut mid, "c", 2, "p", p);
        let p = input(&mut leaf, "p", 4);
        reg(&mut leaf, p);
        checked(&[top, mid, leaf])
    };
    assert_eq!(design(None), Ok(()));
    for at in ["a", "b"] {
        assert!(
            design(Some(at))
                .unwrap_err()
                .contains("`v` of module `top`")
        );
    }
    // A port that one instance leaves out, and a module that nothing holds.
    let mut leaf = module("leaf");
    let p = input(&mut leaf, "p", 4);
    reg(&mut leaf, p);
    let mut top = module("top");
    let c = tied(&mut top, 4);
    instance(&mut top, "a", 1, "p", c);
    assert_eq!(checked(&[top.clone(), leaf.clone()]), Ok(()));
    instance(&mut top, "b", 1, "other", c);
    for top in [top, module("top")] {
        assert!(checked(&[top, leaf.clone()]).is_err());
    }
}
