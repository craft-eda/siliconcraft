//! The structural x reachability of `xreach`: one test per source kind and per edge kind,
//! the per-instance summaries and the union over instances.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test helpers; short names for the signals of small hand-built modules"
)]

use sc_equiv_model::ir::XObligation;
use sc_equiv_model::ir::{
    Base, Bit4, Bits4, CellTarget, ClockGate, Conn, DeclName, Dir, Edge, Inst, InstTarget, Latch,
    Level, Model, Module, ModuleId, Node, Op, Port, Reg, RegName, SelectForm, Sig, SigId,
};
use sc_equiv_model::xreach::{Sources, discharge, reach, reach_with};

struct B(Module);

impl B {
    fn new(name: &str) -> B {
        B(Module {
            name: name.to_owned(),
            ports: vec![],
            sigs: vec![],
            nodes: vec![],
            regs: vec![],
            latches: vec![],
            clock_gates: vec![],
            insts: vec![],
        })
    }
    fn sig(&mut self, width: u32) -> SigId {
        self.0.sigs.push(Sig { width, name: None });
        SigId(u32::try_from(self.0.sigs.len() - 1).unwrap())
    }
    fn port(&mut self, name: &str, dir: Dir, sig: SigId) {
        self.0.ports.push(Port {
            name: DeclName::parse(name).unwrap(),
            dir,
            sig,
        });
    }
    fn input(&mut self, name: &str, width: u32) -> SigId {
        let s = self.sig(width);
        self.port(name, Dir::In, s);
        s
    }
    fn op(&mut self, op: Op, args: &[SigId], width: u32) -> SigId {
        let out = self.sig(width);
        self.0.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
        out
    }
    fn konst(&mut self, bits: Bits4) -> SigId {
        let w = bits.width();
        self.op(Op::Const(bits), &[], w)
    }
    fn reg(&mut self, clk: SigId, d: SigId) -> (SigId, usize) {
        let w = self.0.sigs[d.index()].width;
        let q = self.sig(w);
        self.0.regs.push(Reg {
            name: RegName(vec![]),
            clk,
            edge: Edge::Pos,
            d,
            en: None,
            sync_rst: None,
            async_rst: None,
            init: None,
            q,
        });
        (q, self.0.regs.len() - 1)
    }
    fn inst(&mut self, name: &str, target: InstTarget, conns: &[(&str, Dir, SigId)]) {
        self.0.insts.push(Inst {
            name: name.to_owned(),
            target,
            conns: conns
                .iter()
                .map(|(p, d, s)| Conn {
                    port: (*p).to_owned(),
                    dir: *d,
                    sig: *s,
                })
                .collect(),
        });
    }
}

fn one(m: Module) -> Model {
    Model {
        modules: vec![m],
        top: ModuleId(0),
        x_obligations: Vec::new(),
    }
}

fn x_const(width: u32, x_bit: usize) -> Bits4 {
    let mut b = vec![Bit4::Zero; width as usize];
    b[x_bit] = Bit4::X;
    Bits4::new(b)
}

fn top() -> ModuleId {
    ModuleId(0)
}

#[test]
fn a_top_input_and_a_defined_constant_are_not_reached() {
    let mut b = B::new("t");
    let a = b.input("a", 4);
    let k = b.konst(Bits4::from_u64(4, 5));
    let s = b.op(Op::Add, &[a, k], 4);
    let r = reach(&one(b.0), 1);
    assert!(!r.may_be_x(top(), a));
    assert!(!r.may_be_x(top(), s));
}

#[test]
fn only_the_x_bits_of_a_constant_pass_through_slices() {
    let mut b = B::new("t");
    let c = b.konst(x_const(2, 0));
    let hi = b.op(Op::Slice { lo: 1, width: 1 }, &[c], 1);
    let lo = b.op(Op::Slice { lo: 0, width: 1 }, &[c], 1);
    let cat = b.op(Op::Concat, &[hi, hi], 2);
    let r = reach(&one(b.0), 1);
    assert!(!r.may_be_x(top(), hi));
    assert!(r.may_be_x(top(), lo));
    assert!(!r.may_be_x(top(), cat));
}

#[test]
fn two_state_stops_the_reach() {
    let mut b = B::new("t");
    let c = b.konst(x_const(2, 1));
    let t = b.op(Op::TwoState, &[c], 2);
    let n = b.op(Op::Not, &[t], 2);
    let r = reach(&one(b.0), 1);
    assert!(r.may_be_x(top(), c));
    assert!(!r.may_be_x(top(), n));
}

#[test]
fn division_by_a_nonzero_constant_is_no_source_and_by_a_signal_is_one() {
    let mut b = B::new("t");
    let a = b.input("a", 4);
    let k = b.konst(Bits4::from_u64(4, 3));
    let z = b.konst(Bits4::from_u64(4, 0));
    let q = b.op(Op::Div { signed: false }, &[a, k], 4);
    let qz = b.op(Op::Div { signed: false }, &[a, z], 4);
    let qa = b.op(Op::Mod { signed: false }, &[k, a], 4);
    let r = reach(&one(b.0), 1);
    assert!(!r.may_be_x(top(), q));
    assert!(r.may_be_x(top(), qz));
    assert!(r.may_be_x(top(), qa));
}

#[test]
fn undriven_tristate_and_undriven_signals_are_sources() {
    let mut b = B::new("t");
    let a = b.input("a", 1);
    let u = b.op(Op::Undriven, &[], 1);
    let t = b.op(Op::Tristate { en: a, d: a }, &[], 1);
    let nobody = b.sig(1);
    let o = b.op(Op::And, &[nobody, a], 1);
    let r = reach(&one(b.0), 1);
    assert!(r.may_be_x(top(), u));
    assert!(r.may_be_x(top(), t));
    assert!(r.may_be_x(top(), o));
}

#[test]
fn a_register_with_a_free_start_in_a_loop_on_defined_inputs_is_not_reached() {
    let mut b = B::new("t");
    let clk = b.input("clk", 1);
    let a = b.input("a", 1);
    let d = b.sig(1);
    let (q, _) = b.reg(clk, d);
    b.0.nodes.push(Node {
        op: Op::Xor,
        args: vec![q, a],
        out: d,
    });
    let r = reach(&one(b.0), 1);
    assert!(!r.may_be_x(top(), q));
}

#[test]
fn a_register_takes_the_x_bits_of_its_data() {
    let mut b = B::new("t");
    let clk = b.input("clk", 1);
    let c = b.konst(x_const(2, 0));
    let (q, _) = b.reg(clk, c);
    let hi = b.op(Op::Slice { lo: 1, width: 1 }, &[q], 1);
    let lo = b.op(Op::Slice { lo: 0, width: 1 }, &[q], 1);
    let r = reach(&one(b.0), 1);
    assert!(r.may_be_x(top(), lo));
    assert!(!r.may_be_x(top(), hi));
}

/// A register whose data is defined and one control is reached: every bit.
fn reg_with_control(set: impl Fn(&mut Reg, SigId, SigId)) -> bool {
    let mut b = B::new("t");
    let clk = b.input("clk", 1);
    let a = b.input("a", 2);
    let x = b.konst(x_const(1, 0));
    let x2 = b.konst(x_const(2, 1));
    let (q, i) = b.reg(clk, a);
    let hi = b.op(Op::Slice { lo: 1, width: 1 }, &[q], 1);
    let mut reg = b.0.regs[i].clone();
    set(&mut reg, x, x2);
    b.0.regs[i] = reg;
    reach(&one(b.0), 1).may_be_x(top(), hi)
}

#[test]
fn every_control_of_a_register_reaches_all_its_bits() {
    assert!(!reg_with_control(|_, _, _| {}));
    assert!(reg_with_control(|r, x, _| r.en = Some(x)));
    assert!(reg_with_control(
        |r, x, _| r.sync_rst = Some((x, Bits4::from_u64(2, 0)))
    ));
    assert!(reg_with_control(
        |r, _, _| r.sync_rst = Some((r.clk, x_const(2, 0)))
    ));
    assert!(reg_with_control(
        |r, x, _| r.async_rst = Some((x, Level::High, r.d))
    ));
    assert!(reg_with_control(
        |r, _, x2| r.async_rst = Some((r.clk, Level::High, x2))
    ));
    assert!(reg_with_control(|r, x, _| r.clk = x));
    assert!(reg_with_control(|r, _, _| r.init = Some(x_const(2, 1))));
}

#[test]
fn a_gate_enable_reaches_the_registers_it_clocks_through_a_latch_or_a_clock_gate() {
    for latch in [true, false] {
        let mut b = B::new("t");
        let clk = b.input("clk", 1);
        let a = b.input("a", 1);
        let x = b.konst(x_const(1, 0));
        let gclk = if latch {
            let q = b.sig(1);
            b.0.latches.push(Latch {
                name: RegName(vec![]),
                en: clk,
                en_level: Level::Low,
                d: x,
                q,
            });
            b.op(Op::And, &[clk, q], 1)
        } else {
            let g = b.sig(1);
            b.0.clock_gates.push(ClockGate {
                clk,
                en: x,
                te: a,
                gclk: g,
            });
            g
        };
        let (q, _) = b.reg(gclk, a);
        let (q2, _) = b.reg(clk, a);
        let r = reach(&one(b.0), 1);
        assert!(r.may_be_x(top(), q), "latch {latch}");
        assert!(!r.may_be_x(top(), q2), "latch {latch}");
    }
}

/// `child`: `o = i + 1`, and an internal signal `w = i`.
fn child() -> (Module, SigId) {
    let mut b = B::new("child");
    let i = b.input("i", 2);
    let k = b.konst(Bits4::from_u64(2, 1));
    let o = b.op(Op::Add, &[i, k], 2);
    let w = b.op(Op::Not, &[i], 2);
    b.port("o", Dir::Out, o);
    (b.0, w)
}

#[test]
fn each_instance_of_a_callee_has_its_own_outputs_and_the_callee_the_union() {
    let (c, w) = child();
    let mut b = B::new("t");
    let a = b.input("a", 2);
    let x = b.konst(x_const(2, 0));
    let (o1, o2) = (b.sig(2), b.sig(2));
    let m = InstTarget::Module(ModuleId(1));
    b.inst("u1", m.clone(), &[("i", Dir::In, x), ("o", Dir::Out, o1)]);
    b.inst("u2", m, &[("i", Dir::In, a), ("o", Dir::Out, o2)]);
    let model = Model {
        modules: vec![b.0, c],
        top: ModuleId(0),
        x_obligations: Vec::new(),
    };
    let r = reach(&model, 1);
    assert!(r.may_be_x(top(), o1));
    assert!(!r.may_be_x(top(), o2));
    // The signal inside the callee: reached in `u1`, so reached.
    assert!(r.may_be_x(ModuleId(1), w));

    // Both instances defined: the callee signal is not reached.
    let (c, w) = child();
    let mut b = B::new("t");
    let a = b.input("a", 2);
    let o1 = b.sig(2);
    b.inst(
        "u1",
        InstTarget::Module(ModuleId(1)),
        &[("i", Dir::In, a), ("o", Dir::Out, o1)],
    );
    let model = Model {
        modules: vec![b.0, c],
        top: ModuleId(0),
        x_obligations: Vec::new(),
    };
    let r = reach(&model, 1);
    assert!(!r.may_be_x(top(), o1));
    assert!(!r.may_be_x(ModuleId(1), w));
}

#[test]
fn a_source_inside_a_grandchild_reaches_the_top_and_a_register_in_between() {
    // leaf: o = i / d (d an input: a source); mid: registers the leaf output.
    let mut l = B::new("leaf");
    let i = l.input("i", 2);
    let d = l.input("d", 2);
    let o = l.op(Op::Div { signed: false }, &[i, d], 2);
    l.port("o", Dir::Out, o);
    let mut m = B::new("mid");
    let clk = m.input("clk", 1);
    let mi = m.input("i", 2);
    let lo = m.sig(2);
    m.inst(
        "l",
        InstTarget::Module(ModuleId(2)),
        &[("i", Dir::In, mi), ("d", Dir::In, mi), ("o", Dir::Out, lo)],
    );
    let (q, _) = m.reg(clk, lo);
    m.port("o", Dir::Out, q);
    let mut t = B::new("t");
    let tclk = t.input("clk", 1);
    let a = t.input("a", 2);
    let to = t.sig(2);
    t.inst(
        "m",
        InstTarget::Module(ModuleId(1)),
        &[
            ("clk", Dir::In, tclk),
            ("i", Dir::In, a),
            ("o", Dir::Out, to),
        ],
    );
    let model = Model {
        modules: vec![t.0, m.0, l.0],
        top: ModuleId(0),
        x_obligations: Vec::new(),
    };
    for threads in [1, 4] {
        let r = reach(&model, threads);
        assert!(r.may_be_x(ModuleId(1), q));
        assert!(r.may_be_x(top(), to));
        assert!(!r.may_be_x(top(), a));
    }
}

#[test]
fn a_cell_output_is_no_source_and_an_unbound_input_is() {
    let (c, w) = child();
    let mut b = B::new("t");
    let a = b.input("a", 2);
    let (co, o1) = (b.sig(1), b.sig(2));
    b.inst(
        "c",
        InstTarget::Cell(CellTarget::new("buf")),
        &[("A", Dir::In, a), ("X", Dir::Out, co)],
    );
    b.inst("u", InstTarget::Module(ModuleId(1)), &[("o", Dir::Out, o1)]);
    let model = Model {
        modules: vec![b.0, c],
        top: ModuleId(0),
        x_obligations: Vec::new(),
    };
    // The output of a library cell is two-valued by rule: no source in either run.
    for sources in [Sources::All, Sources::Unmodelled] {
        let r = reach_with(&model, 1, sources);
        assert!(!r.may_be_x(top(), co), "{sources:?}");
        assert!(r.may_be_x(ModuleId(1), w), "{sources:?}");
        // The output the summary ties to the unbound input: fail closed in both runs.
        assert!(r.may_be_x(top(), o1), "{sources:?}");
    }
    let r = reach(&model, 1);
    assert!(r.may_be_x(ModuleId(1), w));
    // The output the summary ties to the unbound input: fail closed.
    assert!(r.may_be_x(top(), o1));
}

#[test]
fn a_mux_passes_data_bits_and_a_reached_selector_reaches_all() {
    let mut b = B::new("t");
    let s = b.input("s", 1);
    let a = b.input("a", 2);
    let c = b.konst(x_const(2, 0));
    let m = b.op(
        Op::Mux {
            form: sc_equiv_model::ir::SelectForm::Cond,
        },
        &[s, a, c],
        2,
    );
    let hi = b.op(Op::Slice { lo: 1, width: 1 }, &[m], 1);
    let xs = b.konst(x_const(1, 0));
    let m2 = b.op(
        Op::Mux {
            form: sc_equiv_model::ir::SelectForm::Cond,
        },
        &[xs, a, a],
        2,
    );
    let r = reach(&one(b.0), 1);
    assert!(!r.may_be_x(top(), hi));
    assert!(r.may_be_x(top(), m));
    assert!(r.may_be_x(top(), m2));
}

/// `pass`: `o = i` and an internal `w = ~i`; with `child`, through an instance of module 2.
fn pass(name: &str, child: Option<ModuleId>) -> (Module, SigId) {
    let mut b = B::new(name);
    let i = b.input("i", 2);
    let w = b.op(Op::Not, &[i], 2);
    let o = match child {
        Some(c) => {
            let o = b.sig(2);
            b.inst(
                "u",
                InstTarget::Module(c),
                &[("i", Dir::In, i), ("o", Dir::Out, o)],
            );
            o
        }
        None => b.op(Op::Concat, &[i], 2),
    };
    b.port("o", Dir::Out, o);
    (b.0, w)
}

#[test]
fn an_x_reaches_a_grandchild_through_the_labels_of_the_middle_module() {
    for x in [true, false] {
        let mut t = B::new("t");
        let a = t.input("a", 2);
        let src = if x { t.konst(x_const(2, 0)) } else { a };
        let o = t.sig(2);
        t.inst(
            "m",
            InstTarget::Module(ModuleId(1)),
            &[("i", Dir::In, src), ("o", Dir::Out, o)],
        );
        let (mid, mw) = pass("mid", Some(ModuleId(2)));
        let (leaf, lw) = pass("leaf", None);
        let model = Model {
            modules: vec![t.0, mid, leaf],
            top: ModuleId(0),
            x_obligations: Vec::new(),
        };
        let r = reach(&model, 1);
        assert_eq!(r.may_be_x(ModuleId(1), mw), x);
        assert_eq!(r.may_be_x(ModuleId(2), lw), x);
        assert_eq!(r.may_be_x(top(), o), x);
    }
}

#[test]
fn a_module_that_nothing_instantiates_has_unknown_inputs() {
    let (t, _) = pass("t", None);
    let (other, w) = pass("other", None);
    let model = Model {
        modules: vec![t, other],
        top: ModuleId(0),
        x_obligations: Vec::new(),
    };
    let r = reach(&model, 1);
    assert!(r.may_be_x(ModuleId(1), w));
}

/// Every signal of every module: whether it may be x.
fn all(model: &Model, threads: usize) -> Vec<Vec<bool>> {
    let r = reach(model, threads);
    model
        .modules
        .iter()
        .enumerate()
        .map(|(m, md)| {
            (0..md.sigs.len())
                .map(|s| {
                    r.may_be_x(
                        ModuleId(u32::try_from(m).unwrap()),
                        SigId(u32::try_from(s).unwrap()),
                    )
                })
                .collect()
        })
        .collect()
}

#[test]
fn the_result_does_not_depend_on_the_thread_count() {
    // Four leaves on one level, fed from an x constant, a top input and each other.
    let mut t = B::new("t");
    let a = t.input("a", 2);
    let x = t.konst(x_const(2, 1));
    let outs: Vec<SigId> = (0..4).map(|_| t.sig(2)).collect();
    let ins = [x, a, outs[0], outs[1]];
    for k in 0..4 {
        t.inst(
            &format!("u{k}"),
            InstTarget::Module(ModuleId(u32::try_from(k + 1).unwrap())),
            &[("i", Dir::In, ins[k]), ("o", Dir::Out, outs[k])],
        );
    }
    let mut modules = vec![t.0];
    for k in 0..4 {
        modules.push(pass(&format!("leaf{k}"), None).0);
    }
    let model = Model {
        modules,
        top: ModuleId(0),
        x_obligations: Vec::new(),
    };
    let one = all(&model, 1);
    assert_eq!(one, all(&model, 4));
    assert!(one[0][outs[0].index()]);
    assert!(!one[0][outs[1].index()]);
    assert!(one[0][outs[2].index()]);
    assert!(!one[0][outs[3].index()]);
}

#[test]
fn a_wildcard_label_bit_is_not_read_and_any_other_label_bit_is() {
    for (wild, reached) in [(true, false), (false, true)] {
        let mut b = B::new("t");
        let s = b.input("s", 2);
        let a = b.input("a", 2);
        let d = b.input("d", 2);
        let label = b.konst(x_const(2, 0));
        let out = b.op(
            Op::Select {
                form: SelectForm::Case,
                wild: vec![vec![wild, false]],
            },
            &[s, label, a, d],
            2,
        );
        let r = reach(&one(b.0), 1);
        assert_eq!(r.may_be_x(top(), out), reached, "wild {wild}");
    }
}

#[test]
fn a_dynamic_slice_is_a_source_only_when_it_may_read_outside() {
    for (width, base, index_w, source) in [
        (4, Base::Up, 2, false),
        (6, Base::Up, 2, true),
        (1, Base::Down, 3, false),
        (2, Base::Down, 2, true),
    ] {
        let mut b = B::new("t");
        let v = b.input("v", 8);
        let i = b.input("i", index_w);
        let out = b.op(Op::DynSlice { width, base }, &[v, i], width);
        let r = reach(&one(b.0), 1);
        assert_eq!(r.may_be_x(top(), out), source, "{width} {base:?} {index_w}");
    }
}

#[test]
fn extension_and_replication_move_bits() {
    let mut b = B::new("t");
    let c = b.konst(x_const(2, 1));
    let sx = b.op(
        Op::Ext {
            signed: true,
            width: 4,
        },
        &[c],
        4,
    );
    let zx = b.op(
        Op::Ext {
            signed: false,
            width: 4,
        },
        &[c],
        4,
    );
    let sx3 = b.op(Op::Slice { lo: 3, width: 1 }, &[sx], 1);
    let zx3 = b.op(Op::Slice { lo: 3, width: 1 }, &[zx], 1);
    let rp = b.op(Op::Repl(2), &[c], 4);
    let rp2 = b.op(Op::Slice { lo: 2, width: 1 }, &[rp], 1);
    let rp3 = b.op(Op::Slice { lo: 3, width: 1 }, &[rp], 1);
    let r = reach(&one(b.0), 1);
    assert!(r.may_be_x(top(), sx3));
    assert!(!r.may_be_x(top(), zx3));
    assert!(!r.may_be_x(top(), rp2));
    assert!(r.may_be_x(top(), rp3));
}

#[test]
fn a_latch_enable_and_a_gate_clock_or_test_enable_reach_their_outputs() {
    for which in 0..3 {
        let mut b = B::new("t");
        let clk = b.input("clk", 1);
        let a = b.input("a", 1);
        let x = b.konst(x_const(1, 0));
        let out = if which == 0 {
            let q = b.sig(1);
            b.0.latches.push(Latch {
                name: RegName(vec![]),
                en: x,
                en_level: Level::Low,
                d: a,
                q,
            });
            q
        } else {
            let g = b.sig(1);
            let (gc, te) = if which == 1 { (x, a) } else { (clk, x) };
            b.0.clock_gates.push(ClockGate {
                clk: gc,
                en: a,
                te,
                gclk: g,
            });
            g
        };
        let r = reach(&one(b.0), 1);
        assert!(r.may_be_x(top(), out), "case {which}");
    }
}

fn name(m: &mut Module, s: SigId, n: &str) {
    m.sigs[s.index()].name = Some(DeclName::parse(n).unwrap());
}

#[test]
fn explain_follows_the_bits_of_own_sources_down_into_the_instances() {
    // leaf: q = i / d (a source); mid: bit 1 of the leaf output through a named wire.
    let mut l = B::new("leaf");
    let i = l.input("i", 2);
    let d = l.input("d", 2);
    let q = l.op(Op::Div { signed: false }, &[i, d], 2);
    name(&mut l.0, q, "q");
    l.port("o", Dir::Out, q);
    let mut m = B::new("mid");
    let mi = m.input("i", 2);
    let lo = m.sig(2);
    m.inst(
        "l",
        InstTarget::Module(ModuleId(2)),
        &[("i", Dir::In, mi), ("d", Dir::In, mi), ("o", Dir::Out, lo)],
    );
    let hi = m.op(Op::Slice { lo: 1, width: 1 }, &[lo], 1);
    name(&mut m.0, hi, "hi");
    let mo = m.op(Op::Concat, &[hi, hi], 2);
    m.port("o", Dir::Out, mo);
    let mut t = B::new("t");
    let a = t.input("a", 2);
    let to = t.sig(2);
    t.inst(
        "m",
        InstTarget::Module(ModuleId(1)),
        &[("i", Dir::In, a), ("o", Dir::Out, to)],
    );
    let model = Model {
        modules: vec![t.0, m.0, l.0],
        top: ModuleId(0),
        x_obligations: Vec::new(),
    };
    let r = reach(&model, 1);
    assert_eq!(r.explain(&model, top(), a), None);
    let p = r.explain(&model, top(), to).unwrap();
    assert_eq!(
        p.to_string(),
        "the x source is a division or remainder whose divisor is not a nonzero two-valued \
         constant in `leaf`, on the path `leaf`.`q` bit 1 -> port `o` of instance `l` in `mid` \
         -> `mid`.`hi` bit 0 -> port `o` of instance `m` in `t`"
    );
}

#[test]
fn explain_skips_a_wildcard_label_bit_and_follows_concat_and_mux_bits() {
    // sel = ~u (u undriven, two steps away); the label's x bit is under a wildcard, so the
    // path goes through the selector, not the label.
    let mut b = B::new("t");
    let a = b.input("a", 2);
    let d = b.input("d", 2);
    let u = b.sig(2);
    name(&mut b.0, u, "u");
    let n = b.op(Op::Not, &[u], 2);
    let sel = b.op(Op::Not, &[n], 2);
    name(&mut b.0, sel, "sel");
    let label = b.konst(x_const(2, 0));
    name(&mut b.0, label, "lab");
    let out = b.op(
        Op::Select {
            form: SelectForm::Case,
            wild: vec![vec![true, false]],
        },
        &[sel, label, a, d],
        2,
    );
    // cat = {k, a}: bit 2 is bit 0 of `k` (x), bits 0 and 1 are `a`.
    let k = b.konst(x_const(1, 0));
    name(&mut b.0, k, "k");
    let cat = b.op(Op::Concat, &[k, a], 3);
    let d3 = b.input("d3", 3);
    let m = b.op(
        Op::Mux {
            form: SelectForm::Cond,
        },
        &[a, d3, cat],
        3,
    );
    let model = one(b.0);
    let r = reach(&model, 1);
    assert_eq!(
        r.explain(&model, top(), out).unwrap().to_string(),
        "the x source is a signal that nothing drives in `t`, on the path `t`.`u` bit 0 -> \
         `t`.`sel` bit 0"
    );
    assert_eq!(
        r.explain(&model, top(), m).unwrap().to_string(),
        "the x source is an x or z bit of a constant in `t`, on the path `t`.`k` bit 0"
    );
}

#[test]
fn explain_follows_a_label_up_to_the_instance_that_reaches_the_input() {
    let mut t = B::new("t");
    let src = t.konst(x_const(2, 0));
    name(&mut t.0, src, "k");
    let o = t.sig(2);
    t.inst(
        "m",
        InstTarget::Module(ModuleId(1)),
        &[("i", Dir::In, src), ("o", Dir::Out, o)],
    );
    let (mid, _) = pass("mid", Some(ModuleId(2)));
    let (leaf, lw) = pass("leaf", None);
    let model = Model {
        modules: vec![t.0, mid, leaf],
        top: ModuleId(0),
        x_obligations: Vec::new(),
    };
    let r = reach(&model, 1);
    let p = r.explain(&model, ModuleId(2), lw).unwrap();
    assert_eq!(p.source, "an x or z bit of a constant in `t`");
    assert_eq!(
        p.to_string(),
        "the x source is an x or z bit of a constant in `t`, on the path `t`.`k` bit 0 -> port \
         `i` of instance `m` in `t` -> port `i` of instance `u` in `mid`"
    );
}

#[test]
fn explain_names_a_register_initial_value_and_a_signal_nothing_drives() {
    let mut b = B::new("t");
    let clk = b.input("clk", 1);
    let a = b.input("a", 2);
    let (q, ri) = b.reg(clk, a);
    b.0.regs[ri].init = Some(x_const(2, 1));
    b.0.regs[ri].name = RegName(vec![DeclName::parse("r").unwrap()]);
    let nobody = b.sig(1);
    name(&mut b.0, nobody, "n");
    let o = b.op(Op::Not, &[nobody], 1);
    let model = one(b.0);
    let r = reach(&model, 1);
    let p = r.explain(&model, top(), q).unwrap();
    assert_eq!(
        p.source,
        "an x or z bit of the initial value of register `r` in `t`"
    );
    let p = r.explain(&model, top(), o).unwrap();
    assert_eq!(
        p.to_string(),
        "the x source is a signal that nothing drives in `t`, on the path `t`.`n` bit 0"
    );
}

// ---- the run for the sources the model does not carry, and the sorting of obligations ----

fn obligation(m: u32, sig: SigId, msg: &str) -> XObligation {
    XObligation {
        module: ModuleId(m),
        sig,
        refusal: sc_api::diag::Diagnostic::new(sc_equiv_model::codes::EQV0320, msg.to_owned()),
        at: " at t.sv:1:1".to_owned(),
    }
}

fn with_obligations(mut model: Model, os: Vec<XObligation>) -> Model {
    model.x_obligations = os;
    model
}

#[test]
fn undriven_and_constants_are_modelled_free_tristate_and_resolve_are_filtered() {
    let mut b = B::new("t");
    let a = b.input("a", 1);
    let u = b.op(Op::Undriven, &[], 1);
    let nobody = b.sig(1);
    let k = b.konst(x_const(1, 0));
    let dv = b.konst(Bits4::from_u64(1, 1));
    let f = b.op(Op::Free, &[], 1);
    let t = b.op(Op::Tristate { en: a, d: a }, &[], 1);
    let rs = b.op(Op::Resolve, &[t, t], 1);
    let d = b.op(Op::Div { signed: false }, &[a, a], 1);
    let model = one(b.0);
    let all = reach_with(&model, 1, Sources::All);
    let un = reach_with(&model, 1, Sources::Unmodelled);
    for s in [u, nobody, k, f, t, rs, d] {
        assert!(all.may_be_x(top(), s), "all {s:?}");
    }
    for s in [u, nobody, k, d, dv, a] {
        assert!(!un.may_be_x(top(), s), "unmodelled {s:?}");
    }
    for s in [f, t, rs] {
        assert!(un.may_be_x(top(), s), "unmodelled {s:?}");
    }
}

#[test]
fn registers_with_x_starts_are_modelled_not_filtered() {
    let mut b = B::new("t");
    let clk = b.input("clk", 1);
    let a = b.input("a", 2);
    let (q, ri) = b.reg(clk, a);
    b.0.regs[ri].init = Some(x_const(2, 1));
    let (q2, ri2) = b.reg(clk, a);
    let v = b.konst(x_const(2, 0));
    let r = b.input("rst", 1);
    b.0.regs[ri2].sync_rst = Some((r, x_const(2, 0)));
    let _ = v;
    let model = one(b.0);
    for s in [q, q2] {
        assert!(reach_with(&model, 1, Sources::All).may_be_x(top(), s));
        assert!(!reach_with(&model, 1, Sources::Unmodelled).may_be_x(top(), s));
    }
}

/// `c` (a free value) selects the index `i` in 1..2 of an 8-bit value; `i` is converted to
/// two-state and the dynamic slice `y = v[i +: 8]` may read outside the value (a modelled
/// source); `z = ~y`. No cell output is involved.
fn free_index_model() -> (Model, SigId, SigId, SigId) {
    let mut b = B::new("t");
    let v = b.input("v", 8);
    let c = b.op(Op::Free, &[], 1);
    let k2 = b.konst(Bits4::from_u64(2, 2));
    let k1 = b.konst(Bits4::from_u64(2, 1));
    let i = b.op(
        Op::Mux {
            form: SelectForm::If,
        },
        &[c, k2, k1],
        2,
    );
    let i2 = b.op(Op::TwoState, &[i], 2);
    let y = b.op(
        Op::DynSlice {
            width: 8,
            base: Base::Up,
        },
        &[v, i2],
        8,
    );
    name(&mut b.0, y, "y");
    let z = b.op(Op::Not, &[y], 8);
    name(&mut b.0, z, "z");
    (one(b.0), c, y, z)
}

#[test]
fn two_state_is_an_edge_of_the_unmodelled_run() {
    let (model, c, y, z) = free_index_model();
    // The dynamic slice is a modelled source: the full run reaches y and z by itself.
    let all = reach_with(&model, 1, Sources::All);
    assert!(all.may_be_x(top(), y) && all.may_be_x(top(), z));
    // The unmodelled run reaches them only through the conversion of the free value.
    let un = reach_with(&model, 1, Sources::Unmodelled);
    assert!(un.may_be_x(top(), c));
    assert!(
        un.may_be_x(top(), y),
        "TwoState must pass the free value on"
    );
    assert!(un.may_be_x(top(), z));
    // The full run stops at the conversion: an operand free of modelled sources is clear.
    let mut b = B::new("t");
    let f = b.op(Op::Free, &[], 2);
    let t = b.op(Op::TwoState, &[f], 2);
    let n = b.op(Op::Not, &[t], 2);
    let m2 = one(b.0);
    assert!(reach_with(&m2, 1, Sources::All).may_be_x(top(), f));
    assert!(!reach_with(&m2, 1, Sources::All).may_be_x(top(), n));
    assert!(reach_with(&m2, 1, Sources::Unmodelled).may_be_x(top(), n));
}

#[test]
fn discharge_refuses_what_a_free_value_reaches_through_a_conversion() {
    let (model, _, y, z) = free_index_model();
    let os = vec![obligation(0, y, "operand y"), obligation(0, z, "operand z")];
    let ds = discharge(&model, os, 1).unwrap_err();
    assert_eq!(ds.len(), 2);
    assert_eq!(ds[0].code().as_str(), "EQV0320");
    assert!(
        ds[0]
            .message
            .starts_with("operand y (the x source is a free value in `t`")
    );
    assert!(
        ds[1]
            .message
            .starts_with("operand z (the x source is a free value in `t`")
    );
}

#[test]
fn discharge_clears_carries_and_orders() {
    // `clear` reads defined inputs only; `modelled` is reached by an x constant; `again` is
    // a second obligation on the same signal.
    let mut b = B::new("t");
    let a = b.input("a", 2);
    let clear = b.op(Op::Not, &[a], 2);
    let k = b.konst(x_const(2, 0));
    let modelled = b.op(Op::Not, &[k], 2);
    let u = b.op(Op::Undriven, &[], 2);
    let model = one(b.0);
    let os = vec![
        obligation(0, clear, "clear"),
        obligation(0, modelled, "first"),
        obligation(0, u, "undriven"),
        obligation(0, modelled, "again"),
    ];
    for threads in [1, 4] {
        let kept = discharge(&model, os.clone(), threads).unwrap();
        let got: Vec<(u32, &str)> = kept
            .iter()
            .map(|o| (o.sig.0, o.refusal.message.as_str()))
            .collect();
        assert_eq!(got, vec![(modelled.0, "first"), (u.0, "undriven")]);
    }
}

#[test]
fn refuse_open_raises_the_recorded_refusal_with_the_source_and_path() {
    let mut b = B::new("t");
    let k = b.konst(x_const(2, 0));
    name(&mut b.0, k, "k");
    let n = b.op(Op::Not, &[k], 2);
    let a = b.input("a", 2);
    let clear = b.op(Op::Not, &[a], 2);
    let m = with_obligations(
        one(b.0),
        vec![obligation(0, n, "converted"), obligation(0, clear, "never")],
    );
    let ds = m.refuse_open(1).unwrap_err();
    assert_eq!(ds.len(), 1);
    assert_eq!(ds[0].code().as_str(), "EQV0320");
    assert_eq!(
        ds[0].message,
        "converted (the x source is an x or z bit of a constant in `t`, on the path `t`.`k` bit 0) at t.sv:1:1"
    );
    assert!(
        with_obligations(one(B::new("e").0), vec![])
            .refuse_open(1)
            .is_ok()
    );
}
