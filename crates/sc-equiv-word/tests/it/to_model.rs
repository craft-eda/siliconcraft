//! Tests of the mapping of the Word IR onto the equivalence model.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::assert_is_empty,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_possible_truncation,
    reason = "test code: a failed unwrap is the failure, and the builders use short names"
)]

use std::collections::BTreeMap;

use sc_api::diag::{Diagnostic, Severity};
use sc_equiv_model::ir::{
    Bit4, Bits4, CellTarget, Dir, InstTarget, Level, Model, Module, ModuleId, Op, Reg, SigId,
};
use sc_equiv_word::codes::{EQV0212, EQV0213};
use sc_equiv_word::{Verified, read_text, to_model};
use sc_word::codes::{WRD0104, WRD0114, WRD0121};
use sc_word::{OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};

fn parse(text: &str) -> WordIr {
    read_text(text, "t.wir")
        .unwrap_or_else(|d| panic!("{d:#?}"))
        .0
}

/// Maps a text; `to_model` has run the verifier of the model.
fn map(text: &str, top: &str) -> Verified {
    to_model(&parse(text), top).unwrap_or_else(|d| panic!("{d:#?}"))
}

fn top_module(m: &Verified) -> &Module {
    &m.model().modules[m.model().top.index()]
}

fn codes(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

// ---- an evaluator of the nodes the mapping builds ----------------------------------------------
//
// It covers every op the mapping emits, follows module instances and takes the values of the
// registers and latches from `state`. A library cell is not evaluated.

const MAX_WIDTH: u32 = 128;

fn mask(w: u32) -> u128 {
    if w >= MAX_WIDTH {
        u128::MAX
    } else {
        (1u128 << w) - 1
    }
}

fn signed(v: u128, w: u32) -> i128 {
    if w < MAX_WIDTH && v >> (w - 1) & 1 == 1 {
        (v | !mask(w)) as i128
    } else {
        v as i128
    }
}

struct Interp<'a> {
    model: &'a Model,
    /// The value of every free node.
    free: u128,
}

struct Ctx<'a> {
    m: &'a Module,
    id: ModuleId,
    inputs: &'a BTreeMap<String, u128>,
    state: &'a BTreeMap<(ModuleId, SigId), u128>,
    memo: BTreeMap<SigId, u128>,
    insts: BTreeMap<usize, BTreeMap<String, u128>>,
}

impl Interp<'_> {
    fn run(
        &self,
        id: ModuleId,
        inputs: &BTreeMap<String, u128>,
        state: &BTreeMap<(ModuleId, SigId), u128>,
    ) -> BTreeMap<String, u128> {
        let m = &self.model.modules[id.index()];
        let mut cx = Ctx {
            m,
            id,
            inputs,
            state,
            memo: BTreeMap::new(),
            insts: BTreeMap::new(),
        };
        m.ports
            .iter()
            .filter(|p| p.dir == Dir::Out)
            .map(|p| (p.name.to_string(), self.get(&mut cx, p.sig)))
            .collect()
    }

    fn get(&self, cx: &mut Ctx<'_>, s: SigId) -> u128 {
        if let Some(v) = cx.memo.get(&s) {
            return *v;
        }
        let w = cx.m.sigs[s.index()].width;
        let v = self.compute(cx, s) & mask(w);
        cx.memo.insert(s, v);
        v
    }

    fn compute(&self, cx: &mut Ctx<'_>, s: SigId) -> u128 {
        let m = cx.m;
        if let Some(p) = m.ports.iter().find(|p| p.dir == Dir::In && p.sig == s) {
            return cx.inputs[p.name.to_string().as_str()];
        }
        if let Some(v) = cx.state.get(&(cx.id, s)) {
            return *v;
        }
        if let Some(i) = m
            .insts
            .iter()
            .position(|i| i.conns.iter().any(|c| c.dir == Dir::Out && c.sig == s))
        {
            let InstTarget::Module(callee) = m.insts[i].target else {
                panic!("a library cell is not evaluated");
            };
            if !cx.insts.contains_key(&i) {
                let mut inputs = BTreeMap::new();
                for c in m.insts[i].conns.iter().filter(|c| c.dir == Dir::In) {
                    inputs.insert(c.port.clone(), self.get(cx, c.sig));
                }
                let out = self.run(callee, &inputs, cx.state);
                cx.insts.insert(i, out);
            }
            let c = m.insts[i]
                .conns
                .iter()
                .find(|c| c.dir == Dir::Out && c.sig == s)
                .unwrap();
            return cx.insts[&i][&c.port];
        }
        let node = m.nodes.iter().find(|n| n.out == s).unwrap();
        let widths: Vec<u32> = node.args.iter().map(|x| m.sigs[x.index()].width).collect();
        let a: Vec<u128> = node.args.iter().map(|x| self.get(cx, *x)).collect();
        let w = m.sigs[s.index()].width;
        let cmp = |signed_cmp: bool| {
            if signed_cmp {
                signed(a[0], widths[0]).cmp(&signed(a[1], widths[1]))
            } else {
                a[0].cmp(&a[1])
            }
        };
        match &node.op {
            Op::Const(b) => b
                .bits()
                .iter()
                .enumerate()
                .map(|(i, x)| u128::from(*x == Bit4::One) << i)
                .sum(),
            Op::Free => self.free,
            Op::Not => !a[0],
            Op::And => a[0] & a[1],
            Op::Or => a[0] | a[1],
            Op::Xor => a[0] ^ a[1],
            Op::RedAnd => u128::from(a[0] == mask(widths[0])),
            Op::RedOr => u128::from(a[0] != 0),
            Op::RedXor => u128::from(a[0].count_ones() % 2),
            Op::Add => a[0].wrapping_add(a[1]),
            Op::Sub => a[0].wrapping_sub(a[1]),
            Op::Neg => a[0].wrapping_neg(),
            Op::Mul => a[0].wrapping_mul(a[1]),
            Op::Div { signed: false } => a[0].checked_div(a[1]).unwrap_or(0),
            Op::Mod { signed: false } => a[0].checked_rem(a[1]).unwrap_or(0),
            Op::Div { signed: true } => signed(a[0], w)
                .checked_div(signed(a[1], w))
                .unwrap_or_else(|| signed(a[0], w).wrapping_neg())
                as u128,
            Op::Mod { signed: true } => {
                signed(a[0], w).checked_rem(signed(a[1], w)).unwrap_or(0) as u128
            }
            Op::Lt { signed } => u128::from(cmp(*signed).is_lt()),
            Op::Le { signed } => u128::from(cmp(*signed).is_le()),
            Op::Gt { signed } => u128::from(cmp(*signed).is_gt()),
            Op::Ge { signed } => u128::from(cmp(*signed).is_ge()),
            Op::Eq => u128::from(a[0] == a[1]),
            Op::Ne => u128::from(a[0] != a[1]),
            Op::Shl => {
                if a[1] >= u128::from(w) {
                    0
                } else {
                    a[0] << a[1]
                }
            }
            Op::Shr => {
                if a[1] >= u128::from(w) {
                    0
                } else {
                    a[0] >> a[1]
                }
            }
            Op::AShr => {
                let sh = a[1].min(u128::from(w) - 1) as u32;
                (signed(a[0], w) >> sh) as u128
            }
            Op::Concat => a
                .iter()
                .zip(&widths)
                .fold(0u128, |acc, (v, vw)| (acc << vw) | v),
            Op::Repl(n) => (0..*n).fold(0u128, |acc, _| (acc << widths[0]) | a[0]),
            Op::Slice { lo, .. } => a[0] >> lo,
            Op::Ext { signed: sext, .. } => {
                if *sext {
                    signed(a[0], widths[0]) as u128
                } else {
                    a[0]
                }
            }
            Op::Mux { .. } => {
                if a[0] == 1 {
                    a[1]
                } else {
                    a[2]
                }
            }
            Op::Tristate { en, d } => {
                // Off, the Word IR value is a free value.
                if self.get(cx, *en) == 1 {
                    self.get(cx, *d)
                } else {
                    self.free
                }
            }
            other => panic!("the test evaluator does not know {other:?}"),
        }
    }
}

fn eval_all(m: &Verified, inputs: &[(&str, u128)], free: u128) -> BTreeMap<String, u128> {
    let ins = inputs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
    let i = Interp {
        model: m.model(),
        free,
    };
    i.run(m.model().top, &ins, &BTreeMap::new())
}

fn eval_out(m: &Verified, out: &str, inputs: &[(&str, u128)], free: u128) -> u128 {
    eval_all(m, inputs, free)[out]
}

// ---- free values ---------------------------------------------------------------------------

#[test]
fn undef_is_free() {
    let m = map(
        "sc.word 1\nmodule \"top\" {\n  %0 = undef : i8\n  output \"y\" %0\n}\n",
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
        ("divu", (|a: u128, b: u128| a / b) as fn(u128, u128) -> u128),
        ("modu", |a, b| a % b),
    ] {
        let m = map(&div_text(op), "top");
        for free in [0x0a, 0x05] {
            // A nonzero divisor gives the quotient or remainder, whatever the free value is.
            assert_eq!(
                eval_out(&m, "y", &[("a", 100), ("b", 7)], free),
                f(100, 7),
                "{op}"
            );
            // A zero divisor gives the free value.
            assert_eq!(
                eval_out(&m, "y", &[("a", 100), ("b", 0)], free),
                free,
                "{op} by zero"
            );
        }
    }
    // The signed forms: the page example values, and the free value for a zero divisor.
    for (op, a, b, want) in [
        ("divs", 0xf9, 0x02, 0xfd),
        ("mods", 0xf9, 0x02, 0xff),
        ("divs", 0x80, 0xff, 0x80),
        ("mods", 0x80, 0xff, 0x00),
        ("divs", 0xf9, 0xfe, 0x03),
        ("mods", 0xf9, 0xfe, 0xff),
    ] {
        let m = map(&div_text(op), "top");
        assert_eq!(eval_out(&m, "y", &[("a", a), ("b", b)], 0x11), want, "{op}");
        assert_eq!(
            eval_out(&m, "y", &[("a", a), ("b", 0)], 0x11),
            0x11,
            "{op}/0"
        );
    }
}

fn onehot_text(n: usize) -> String {
    let inputs: String = (0..n)
        .map(|i| format!("  %{} = input \"d{i}\" : i4\n", i + 1))
        .collect::<Vec<_>>()
        .concat();
    let list: Vec<String> = (0..n).map(|i| format!("%{}", i + 1)).collect();
    format!(
        "sc.word 1\nmodule \"top\" {{\n  %0 = input \"s\" : i{n}\n{inputs}  \
         %{r} = onehot_mux %0, {list} : i4\n  output \"y\" %{r}\n}}\n",
        r = n + 1,
        list = list.join(", ")
    )
}

#[test]
fn onehot_off_is_free() {
    for n in [2usize, 3, 5] {
        let m = map(&onehot_text(n), "top");
        let data: Vec<(String, u128)> = (0..n)
            .map(|i| (format!("d{i}"), (3 + 5 * i as u128) & 15))
            .collect();
        for s in 0u128..(1 << n) {
            let mut inputs: Vec<(&str, u128)> = vec![("s", s)];
            inputs.extend(data.iter().map(|(k, v)| (k.as_str(), *v)));
            let (a, b) = (
                eval_out(&m, "y", &inputs, 0x5),
                eval_out(&m, "y", &inputs, 0xa),
            );
            if s.is_power_of_two() {
                let i = s.trailing_zeros() as usize;
                assert_eq!((a, b), (data[i].1, data[i].1), "n={n} s={s:b}");
            } else {
                assert_eq!((a, b), (0x5, 0xa), "n={n} s={s:b} is not one-hot");
            }
        }
    }
}

#[test]
fn onehot_nodes_grow_linearly() {
    // A select of N bits used to need N constants of N bits. Now no constant is made, and the
    // number of nodes is a small multiple of N.
    for n in [16usize, 64, 256] {
        let m = map(&onehot_text(n), "top");
        let t = top_module(&m);
        assert!(
            t.nodes.iter().all(|x| !matches!(x.op, Op::Const(_))),
            "n={n}"
        );
        assert!(t.nodes.len() <= 10 * n, "n={n}: {} nodes", t.nodes.len());
    }
}

#[test]
fn word_tristate_maps() {
    // The op becomes a model three-state driver that names the enable and the data, with no
    // operands and no free value: the drive is the enable, not a mux with a free value.
    let m = map(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"e\" : i1\n  %1 = input \"d\" : i4\n  \
         %2 = tristate %0, %1 : i4\n  output \"y\" %2\n}\n",
        "top",
    );
    let t = top_module(&m);
    let drivers: Vec<_> = t
        .nodes
        .iter()
        .filter(|n| matches!(n.op, Op::Tristate { .. }))
        .collect();
    assert_eq!(drivers.len(), 1, "{:?}", t.nodes);
    let Op::Tristate { en, d } = drivers[0].op else {
        unreachable!()
    };
    assert!(drivers[0].args.is_empty());
    let input = |name: &str| {
        t.ports
            .iter()
            .find(|p| p.dir == Dir::In && p.name.to_string() == name)
            .unwrap()
            .sig
    };
    assert_eq!((en, d), (input("e"), input("d")));
    assert!(t.nodes.iter().all(|n| n.op != Op::Free), "{:?}", t.nodes);
    // An internal three-state net maps as well: the driver feeds a concatenation of the output.
    let internal = map(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"e\" : i1\n  %1 = input \"d\" : i4\n  \
         %2 = tristate %0, %1 : i4\n  %3 = concat %2, %1 : i8\n  output \"y\" %3\n}\n",
        "top",
    );
    assert!(
        top_module(&internal)
            .nodes
            .iter()
            .any(|n| matches!(n.op, Op::Tristate { .. }))
    );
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

/// The next state of a register by the rule of the model: a reset that is active loads its
/// value, else the register holds without an enable.
fn next_state(m: &Verified, reg: &Reg, inputs: &[(&str, u128)], q: u128) -> u128 {
    let ins: BTreeMap<String, u128> = inputs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
    let i = Interp {
        model: m.model(),
        free: 0,
    };
    let id = m.model().top;
    let module = &m.model().modules[id.index()];
    let state = BTreeMap::new();
    let mut cx = Ctx {
        m: module,
        id,
        inputs: &ins,
        state: &state,
        memo: BTreeMap::new(),
        insts: BTreeMap::new(),
    };
    let value = |bits: &Bits4| {
        bits.bits()
            .iter()
            .enumerate()
            .map(|(k, x)| u128::from(*x == Bit4::One) << k)
            .sum::<u128>()
    };
    if let Some((r, level, v)) = &reg.async_rst {
        assert_eq!(*level, Level::High);
        if i.get(&mut cx, *r) == 1 {
            return i.get(&mut cx, *v);
        }
    }
    if let Some((r, bits)) = &reg.sync_rst
        && i.get(&mut cx, *r) == 1
    {
        return value(bits);
    }
    match reg.en {
        Some(e) if i.get(&mut cx, e) == 0 => q,
        _ => i.get(&mut cx, reg.d),
    }
}

#[test]
fn unreset_reg_is_free_at_start() {
    let m = map(&reg_text("q[3:0]", 4, ""), "top");
    let r = &top_module(&m).regs[0];
    assert_eq!(r.init, None);
    assert!(r.sync_rst.is_none() && r.async_rst.is_none() && r.en.is_none());
    // Without an enable and a reset the register loads `d`.
    assert_eq!(
        next_state(
            &m,
            r,
            &[("clk", 0), ("d", 9), ("r", 1), ("e", 0), ("v", 4)],
            3
        ),
        9
    );
}

/// The constant that an `Op::Const` node of `m` drives the signal `s` with: `Reg::async_rst`
/// holds its value as a signal.
fn const_of(m: &Module, s: SigId) -> Bits4 {
    m.nodes
        .iter()
        .find(|n| n.out == s)
        .and_then(|n| match &n.op {
            Op::Const(b) => Some(b.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("sig {s:?} is not driven by a constant"))
}

#[test]
fn async_reset_constant_maps() {
    let m = map(&reg_text("q[3:0]", 4, " rst async %2, %5"), "top");
    let t = top_module(&m);
    let (sig, level, value) = t.regs[0].async_rst.unwrap();
    assert_eq!(level, Level::High);
    assert_eq!(const_of(t, value), Bits4::from_u64(4, 1));
    let r = t.ports.iter().find(|p| p.name.to_string() == "r").unwrap();
    assert_eq!(sig, r.sig);
    assert_eq!(t.regs[0].init, None);
}

#[test]
fn enable_with_async_reset_next_state() {
    let m = map(&reg_text("q[3:0]", 4, " en %3 rst async %2, %5"), "top");
    let reg = &top_module(&m).regs[0];
    let ins = |r: u128, e: u128| [("clk", 0), ("d", 9), ("r", r), ("e", e), ("v", 4)];
    // (reset, enable) -> next state, with the register at 3 and `d` at 9; the reset value is 1.
    for ((r, e), want) in [((0, 0), 3), ((0, 1), 9), ((1, 0), 1), ((1, 1), 1)] {
        assert_eq!(next_state(&m, reg, &ins(r, e), 3), want, "r={r} e={e}");
    }
    assert_eq!(reg.en, Some(port_sig(top_module(&m), "e")));
}

#[test]
fn sync_reset_constant_without_enable_next_state() {
    let m = map(&reg_text("q[3:0]", 4, " rst sync %2, %5"), "top");
    let t = top_module(&m);
    let reg = &t.regs[0];
    assert_eq!(reg.sync_rst.clone().unwrap().1, Bits4::from_u64(4, 1));
    assert_eq!(reg.en, None);
    let ins = |r: u128| [("clk", 0), ("d", 9), ("r", r), ("e", 0), ("v", 4)];
    assert_eq!(next_state(&m, reg, &ins(1), 3), 1);
    assert_eq!(next_state(&m, reg, &ins(0), 3), 9);
}

#[test]
fn sync_reset_constant_and_enable() {
    let m = map(&reg_text("q[3:0]", 4, " en %3 rst sync %2, %5"), "top");
    let t = top_module(&m);
    let reg = &t.regs[0];
    assert_eq!(reg.sync_rst.clone().unwrap().1, Bits4::from_u64(4, 1));
    assert_eq!(reg.en, Some(port_sig(t, "e")));
    let ins = |r: u128, e: u128| [("clk", 0), ("d", 9), ("r", r), ("e", e), ("v", 4)];
    for ((r, e), want) in [((0, 0), 3), ((0, 1), 9), ((1, 0), 1), ((1, 1), 1)] {
        assert_eq!(next_state(&m, reg, &ins(r, e), 3), want, "r={r} e={e}");
    }
}

#[test]
fn sync_reset_under_the_enable_goes_into_d() {
    // next = e ? (r ? 1 : d) : state.
    let m = map(&reg_text("q[3:0]", 4, " en %3 rst sync_en %2, %5"), "top");
    let t = top_module(&m);
    let reg = &t.regs[0];
    assert!(reg.sync_rst.is_none());
    assert_eq!(reg.en, Some(port_sig(t, "e")));
    let ins = |r: u128, e: u128| [("clk", 0), ("d", 9), ("r", r), ("e", e), ("v", 4)];
    for ((r, e), want) in [((0, 0), 3), ((0, 1), 9), ((1, 0), 3), ((1, 1), 1)] {
        assert_eq!(next_state(&m, reg, &ins(r, e), 3), want, "r={r} e={e}");
    }
}

fn port_sig(t: &Module, name: &str) -> SigId {
    t.ports
        .iter()
        .find(|p| p.name.to_string() == name)
        .unwrap()
        .sig
}

#[test]
fn sync_reset_non_constant_goes_into_d() {
    let m = map(&reg_text("q[3:0]", 4, " rst sync %2, %4"), "top");
    let reg = &top_module(&m).regs[0];
    assert!(reg.sync_rst.is_none());
    assert_eq!(reg.en, None);
    let ins = |r: u128, e: u128| [("clk", 0), ("d", 3), ("r", r), ("e", e), ("v", 9)];
    assert_eq!(next_state(&m, reg, &ins(1, 0), 7), 9);
    assert_eq!(next_state(&m, reg, &ins(0, 0), 7), 3);
    // With an enable the register loads when the reset or the enable is active.
    let m = map(&reg_text("q[3:0]", 4, " en %3 rst sync %2, %4"), "top");
    let reg = &top_module(&m).regs[0];
    for ((r, e), want) in [((0, 0), 7), ((0, 1), 3), ((1, 0), 9), ((1, 1), 9)] {
        assert_eq!(next_state(&m, reg, &ins(r, e), 7), want, "r={r} e={e}");
    }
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
    assert_eq!(codes(m.notes()), ["EQV0213"]);
    let n = &m.notes()[0];
    assert_eq!(n.code(), &EQV0213);
    assert_eq!(n.severity(), Severity::Note);
    assert!(n.message.contains("\"q[x\""), "{}", n.message);
    assert!(n.message.contains("\"top\""), "{}", n.message);
    // The register keeps no declared name and the model verifies.
    assert_eq!(top_module(&m).regs[0].name.0.len(), 0);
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
    // An empty name, and an item or a piece with an empty identifier: the code does not depend
    // on the words of the parser.
    for empty in ["", "a,", ",a", "a..b", "[1:0]"] {
        let e = to_model(&built_reg(&[(empty, 2)]), "top").unwrap_err();
        assert_eq!(codes(&e), ["WRD0121"], "{empty:?}");
        assert!(e[0].message.contains("empty"), "{}", e[0].message);
    }
}

#[test]
fn name_repeating_its_own_bit_is_wrd0121() {
    // `q[0],q[0]` names two bits, with the same label.
    let e = to_model(&built_reg(&[("q[0],q[0]", 2)]), "top").unwrap_err();
    assert_eq!(codes(&e), ["WRD0121"]);
    assert!(e[0].message.contains("\"q[0]\""), "{}", e[0].message);
    assert!(e[0].message.contains("more than once"), "{}", e[0].message);
    // The same label in a vector.
    let e = to_model(&built_reg(&[("q[1:0],q[1]", 3)]), "top").unwrap_err();
    assert_eq!(codes(&e), ["WRD0121"]);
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
    let g = &t.clock_gates[0];
    assert_eq!(g.clk, port_sig(t, "clk"));
    assert_eq!(g.en, port_sig(t, "en"));
    assert_eq!(g.te, port_sig(t, "te"));
    assert_eq!(g.gclk, port_sig(t, "gclk"));
    // The test enable is its own operand, distinct from the enable.
    assert_ne!(g.en, g.te);
    assert_eq!(m.notes().len(), 0);
}

const LIB: &str = "sc.word 1\nlibrary \"INVX1\" {\n  %0 = input \"A\" : i1\n  \
                   %1 = output \"Y\" %0 : i1\n}\nmodule \"top\" {\n  %0 = input \"a\" : i1\n  \
                   %1 = inst \"INVX1\" \"u0\" (%0) : i1\n  output \"y\" %1\n}\n";

const LIB_REG: &str = "sc.word 1\nlibrary \"DFFX1\" {\n  %0 = input \"CK\" : i1\n  \
                       %1 = input \"D\" : i1\n  %2 = output \"Q\" : i1\n  \
                       %3 = output \"QN\" %1 : i1\n}\nmodule \"top\" {\n  \
                       %0 = input \"c\" : i1\n  %1 = input \"d\" : i1\n  \
                       %2, %3 = inst \"DFFX1\" \"u0\" (%0, %1) : i1, i1\n  \
                       output \"q\" %2\n  output \"qn\" %3\n}\n";

#[test]
fn library_inst_carries_the_listed_dependencies_of_its_outputs() {
    let m = map(LIB_REG, "top");
    let inst = &top_module(&m).insts[0];
    assert_eq!(
        inst.target,
        InstTarget::Cell(
            CellTarget::new("DFFX1")
                .with_dep("Q", &[])
                .with_dep("QN", &["D"])
        )
    );
}

const LIB_TWICE: &str = "sc.word 1\nlibrary \"INVX1\" {\n  %0 = input \"A\" : i1\n  \
                         %1 = output \"Y\" %0 : i1\n}\nmodule \"top\" {\n  %0 = input \"a\" : i1\n  \
                         %1 = inst \"INVX1\" \"u0\" (%0) : i1\n  %2 = inst \"INVX1\" \"u1\" (%1) : i1\n  \
                         output \"y\" %2\n}\n";

#[test]
fn instances_of_a_library_cell_share_one_table() {
    let m = map(LIB_TWICE, "top");
    let insts = &top_module(&m).insts;
    let (InstTarget::Cell(first), InstTarget::Cell(second)) = (&insts[0].target, &insts[1].target)
    else {
        panic!("library instances are cells");
    };
    assert!(std::sync::Arc::ptr_eq(&first.name, &second.name));
    assert!(std::sync::Arc::ptr_eq(
        first.deps.as_ref().unwrap(),
        second.deps.as_ref().unwrap()
    ));
}

#[test]
fn library_inst_is_blackbox() {
    let m = map(LIB, "top");
    // The library module has no model module.
    assert_eq!(m.model().modules.len(), 1);
    let inst = &top_module(&m).insts[0];
    assert_eq!(inst.name.as_flat(), "u0");
    assert_eq!(
        inst.target,
        InstTarget::Cell(CellTarget::new("INVX1").with_dep("Y", &["A"]))
    );
    let conns: Vec<_> = inst
        .conns
        .iter()
        .map(|c| (c.port.as_str(), c.dir))
        .collect();
    assert_eq!(conns, [("A", Dir::In), ("Y", Dir::Out)]);
}

#[test]
fn module_inst_keeps_hierarchy_and_reaches_only_used_modules() {
    // `dead` is never instantiated: it is not mapped.
    let text = "sc.word 1\nmodule \"dead\" {\n  %0 = input \"e\" : i1\n  %1 = input \"d\" : i1\n  \
                %2 = latch \"l\" %0, %1 : i1\n  output \"y\" %2\n}\nmodule \"sub\" {\n  \
                %0 = input \"a\" : i1\n  %1 = not %0 : i1\n  output \"y\" %1\n}\nmodule \"top\" {\n  \
                %0 = input \"a\" : i1\n  %1 = inst \"sub\" \"u\" (%0) : i1\n  output \"y\" %1\n}\n";
    let m = map(text, "top");
    let names: Vec<&str> = m.model().modules.iter().map(|x| x.name.as_str()).collect();
    assert_eq!(names, ["sub", "top"]);
    let inst = &top_module(&m).insts[0];
    assert_eq!(inst.target, InstTarget::Module(ModuleId(0)));
    assert_eq!(inst.conns.len(), 2);
    // The instance computes the inverse.
    assert_eq!(eval_out(&m, "y", &[("a", 0)], 0), 1);
    assert_eq!(eval_out(&m, "y", &[("a", 1)], 0), 0);
}

#[test]
fn latch_maps_to_a_high_enable_latch() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"e\" : i1\n  %1 = input \"d\" : i4\n  \
                %2 = latch \"l[3:0]\" %0, %1 : i4\n  output \"y\" %2\n}\n";
    let m = map(text, "top");
    let t = top_module(&m);
    assert_eq!(t.latches.len(), 1);
    let l = &t.latches[0];
    assert_eq!(l.en, port_sig(t, "e"));
    assert_eq!(l.d, port_sig(t, "d"));
    assert_eq!(l.q, port_sig(t, "y"));
    assert_eq!(l.en_level, Level::High);
    assert_eq!(l.name.width(), Some(4));
    assert_eq!(l.name.bit(0), "l[0]");
    assert_eq!(m.notes().len(), 0);
    // A latch name outside the bit count is WRD0121 like a register name.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let e_in = value(
        &mut ir,
        m,
        OpSpec::Input {
            name: "e",
            width: 1,
        },
    );
    let d_in = value(
        &mut ir,
        m,
        OpSpec::Input {
            name: "d",
            width: 4,
        },
    );
    value(
        &mut ir,
        m,
        OpSpec::Latch {
            name: "l[1:0]",
            en: e_in,
            d: d_in,
        },
    );
    let e = to_model(&ir, "top").unwrap_err();
    assert_eq!(codes(&e), ["WRD0121"]);
    assert!(e[0].message.contains("latch"), "{}", e[0].message);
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
         %4 = extract %3, 1 : i1\n  %5 = extract %3, 0 : i1\n  output \"hi\" %4\n  output \"lo\" %5\n}\n",
    )
}

fn feed_back(ir: &mut WordIr, extract_value: usize) {
    let top = module_named(ir, "top");
    let concat = find_op(ir, top, OpKind::Concat);
    let extracts: Vec<_> = ir
        .ops_of(top)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Extract)
        .collect();
    let v = ValueId::new(ir.op_results(extracts[extract_value]).start);
    ir.set_arg(concat, 1, v).unwrap();
}

#[test]
fn word_cycle_through_instance_without_bit_cycle_is_accepted() {
    // z = y[1] and y[1] = a[1] = x: a word cycle, no bit depends on itself.
    let mut ir = inst_cycle_ir();
    feed_back(&mut ir, 0);
    // The cycle rule of the page accepts it. The verifier of the model decides about the
    // whole design, and `to_model` returns its answer.
    match to_model(&ir, "top") {
        Ok(m) => assert_eq!(m.model().modules.len(), 2),
        Err(e) => assert!(!codes(&e).contains(&"WRD0104"), "{e:#?}"),
    }
}

/// The encoder copies the nodes of a cycle of words. A division by zero is one free value in every
/// copy, because the free value is a node of its own and not a part of the division.
#[test]
fn a_division_by_zero_in_a_word_cycle_is_one_free_value() {
    use sc_equiv_model::aig::{AigBuilder, Trace, eval};
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::seq::{ClockSpec, clock_nets_with, one_clock};
    // `q = c ? {s[1] ^ h, h, n} : 0` with `h = a / s[0]`, and `s = q` through the instance.
    let mut ir = parse(
        "sc.word 1\nmodule \"step\" {\n  %0 = input \"s\" : i3\n  %1 = input \"c\" : i1\n  \
         %2 = input \"a\" : i1\n  %3 = input \"n\" : i1\n  %4 = extract %0, 0 : i1\n  \
         %5 = divu %2, %4 : i1\n  %6 = extract %0, 1 : i1\n  %7 = xor %6, %5 : i1\n  \
         %8 = concat %7, %5, %3 : i3\n  %9 = const 0x0 : i3\n  %10 = mux %1, %8, %9 : i3\n  \
         output \"q\" %10\n}\n\
         module \"top\" {\n  %0 = input \"z\" : i3\n  %1 = input \"c\" : i1\n  \
         %2 = input \"a\" : i1\n  %3 = input \"n\" : i1\n  \
         %4 = inst \"step\" \"u\" (%0, %1, %2, %3) : i3\n  output \"y\" %4\n}\n",
    );
    let top = module_named(&ir, "top");
    let inst = find_op(&ir, top, OpKind::Inst);
    let q = ValueId::new(ir.op_results(inst).start);
    ir.set_arg(inst, 0, q).unwrap();
    let v = to_model(&ir, "top").unwrap_or_else(|d| panic!("{d:#?}"));
    let m = v.model();
    let rules = Rules::exact();
    let nets = clock_nets_with(m, &ClockSpec::None, &rules).unwrap();
    let mut b = AigBuilder::new();
    let e = one_clock(m, &nets, Encoding::Two, &rules, &mut b).unwrap();
    let y = port_sig(top_module(&v), "y");
    let aig = b.finish().unwrap();
    let n = aig.num_inputs();
    let mut seen = [false; 3];
    for i in 0..1usize << n {
        let step = (0..n).map(|k| i >> k & 1 == 1).collect();
        let mut run = Trace::default();
        run.steps.push(step);
        let ev = eval(&aig, &run);
        for (s, x) in seen.iter_mut().zip(&e.sigs[&y]) {
            *s |= ev.value(0, x.v);
        }
    }
    // Bit 2 is `h ^ h`, which is 0 for every value of the inputs, the free ones included.
    assert_eq!(seen, [true, true, false]);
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
        // The cycle rule of the page decides about WRD0104; the verifier of the model may
        // refuse the acyclic design for its own reason.
        match to_model(&ir, "top") {
            Ok(_) => assert!(!cyclic, "arg {arg}"),
            Err(e) if cyclic => assert_eq!(codes(&e), ["WRD0104"], "arg {arg}"),
            Err(e) => assert!(!codes(&e).contains(&"WRD0104"), "arg {arg}: {e:#?}"),
        }
    }
}

#[test]
fn recursive_hierarchy_is_wrd0114() {
    let mut ir = WordIr::new();
    let a = ir.add_module("a").unwrap();
    let b = ir.add_module("b").unwrap();
    ir.add_op(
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
    // The Word IR refuses a non-constant asynchronous reset value, so the mapping sees
    // constants only (its own check, EQV0215, is a second line).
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

// ---- the table of operand counts agrees with the builder of the Word IR ---------------------------

#[test]
fn nary_operand_counts_agree_with_the_builder() {
    // The mapping reads operands by position; it relies on the counts that the builder of
    // the Word IR accepts. Two operands are the least for the n-ary ops, one for the unary.
    let kinds = [
        (OpKind::Add, 2),
        (OpKind::And, 2),
        (OpKind::Or, 2),
        (OpKind::Xor, 2),
        (OpKind::Concat, 2),
        (OpKind::Sub, 2),
        (OpKind::Mul, 2),
        (OpKind::Shl, 2),
        (OpKind::Not, 1),
        (OpKind::Neg, 1),
    ];
    for (kind, least) in kinds {
        for n in 1..=3usize {
            let mut ir = WordIr::new();
            let m = ir.add_module("top").unwrap();
            let args: Vec<ValueId> = (0..n)
                .map(|i| {
                    value(
                        &mut ir,
                        m,
                        OpSpec::Input {
                            name: ["a", "b", "c"][i],
                            width: 4,
                        },
                    )
                })
                .collect();
            let fixed_two = matches!(kind, OpKind::Sub | OpKind::Mul | OpKind::Shl);
            let ok = if fixed_two {
                n == 2
            } else if least == 1 {
                n == 1
            } else {
                n >= 2
            };
            let r = ir.add_op(m, OpSpec::Nary { kind, args: &args }, None, None);
            assert_eq!(r.is_ok(), ok, "{kind:?} with {n} operands");
        }
    }
}

// ---- every example of the format page --------------------------------------------------------

/// The `sc.word` blocks of the page, each with the `expect` block that follows it.
fn page_examples() -> Vec<(String, String)> {
    let path = std::path::Path::new(crate::manifest_dir())
        .join("../../docs/site/src/content/docs/formats/word-text.md");
    let page = std::fs::read_to_string(&path).unwrap();
    let mut blocks: Vec<(String, String)> = Vec::new();
    let mut open: Option<(String, String)> = None;
    for line in page.lines() {
        match (&mut open, line) {
            (None, "```sc.word" | "```expect") => {
                open = Some((line[3..].to_owned(), String::new()));
            }
            (Some(_), "```") => blocks.extend(open.take()),
            (Some((_, b)), l) => {
                b.push_str(l);
                b.push('\n');
            }
            (None, _) => {}
        }
    }
    let mut out = Vec::new();
    for pair in blocks.windows(2) {
        if pair[0].0 == "sc.word" && pair[1].0 == "expect" {
            out.push((pair[0].1.clone(), pair[1].1.clone()));
        }
    }
    out
}

/// Reads an example; its top is the last module of the block that is not a library.
fn read_example(text: &str) -> (WordIr, String) {
    let ir = parse(text);
    let top = ir
        .modules()
        .into_iter()
        .rfind(|m| !ir.is_library(*m))
        .map(|m| ir.module_name(m).to_owned())
        .unwrap();
    (ir, top)
}

#[test]
fn every_page_example_maps() {
    let examples = page_examples();
    assert!(examples.len() >= 20, "{} examples", examples.len());
    for (i, (text, _)) in examples.iter().enumerate() {
        let (ir, top) = read_example(text);
        let r = to_model(&ir, &top);
        assert!(r.is_ok(), "example {i}: {r:#?}\n{text}");
    }
}

/// Whether the model has only combinational logic and module instances, with widths the test
/// evaluator holds.
fn combinational(m: &Verified) -> bool {
    m.model().modules.iter().all(|x| {
        x.regs.is_empty()
            && x.latches.is_empty()
            && x.clock_gates.is_empty()
            && x.insts
                .iter()
                .all(|i| matches!(i.target, InstTarget::Module(_)))
            && x.sigs.iter().all(|s| s.width <= 64)
    })
}

/// Checks the defined digits of `got` against the hex text `want` of a value of `width` bits.
fn check_hex(want: &str, got: u128, width: u32, at: &str) {
    let digits = width.div_ceil(4) as usize;
    assert_eq!(want.len(), digits, "{at}: {want}");
    for (k, c) in want.chars().rev().enumerate() {
        if c == 'x' {
            continue;
        }
        let digit = u128::from(c.to_digit(16).unwrap());
        let shift = 4 * k as u32;
        let bits = (width - shift).min(4);
        assert_eq!(
            (got >> shift) & mask(bits),
            digit & mask(bits),
            "{at}: digit {k} of {want}, got {got:#x}"
        );
    }
}

#[test]
fn page_examples_hold_on_the_mapped_model() {
    let (mut examples_run, mut steps_run) = (0, 0);
    for (i, (text, expect)) in page_examples().iter().enumerate() {
        let (ir, top) = read_example(text);
        let m = to_model(&ir, &top).unwrap();
        if !combinational(&m) {
            continue;
        }
        examples_run += 1;
        let top = top_module(&m);
        let out_width = |name: &str| {
            let p = top
                .ports
                .iter()
                .find(|p| p.dir == Dir::Out && p.name.to_string() == name)
                .unwrap();
            top.sigs[p.sig.index()].width
        };
        for line in expect.lines() {
            let (left, right) = line
                .split_once(" -> ")
                .unwrap_or_else(|| (line.strip_suffix(" ->").unwrap(), ""));
            let (head, ins) = left.split_once(':').unwrap();
            let inputs: Vec<(&str, u128)> = ins
                .split_whitespace()
                .map(|kv| {
                    let (k, v) = kv.split_once('=').unwrap();
                    (k, u128::from_str_radix(v, 16).unwrap())
                })
                .collect();
            // The values must not depend on the free values where the page states a digit.
            for free in [0u128, u128::MAX] {
                let got = eval_all(&m, &inputs, free);
                for kv in right.split_whitespace() {
                    let (k, v) = kv.split_once('=').unwrap();
                    check_hex(v, got[k], out_width(k), &format!("example {i} {head} {k}"));
                }
            }
            steps_run += 1;
        }
    }
    assert!(examples_run >= 10, "{examples_run} combinational examples");
    assert!(steps_run >= 30, "{steps_run} steps");
}

// ---- the meaning of single ops ---------------------------------------------------------------

#[test]
fn op_semantics_at_one_point() {
    // a = 0x9c (156, or -100 as 8 bits), b = 3. Each value is worked out by hand.
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i8\n  %1 = input \"b\" : i8\n  \
        %2 = sub %0, %1 : i8\n  %3 = sub %1, %0 : i8\n  %4 = shru %0, %1 : i8\n  \
        %5 = shrs %0, %1 : i8\n  %6 = shl %0, %1 : i8\n  %7 = concat %0, %1 : i16\n  \
        %8 = concat %1, %0 : i16\n  %9 = extract %0, 2 : i3\n  %10 = zext %0 : i12\n  \
        %11 = sext %0 : i12\n  %12 = icmp ult %0, %1 : i1\n  %13 = icmp slt %0, %1 : i1\n  \
        %14 = icmp ugt %0, %1 : i1\n  %15 = icmp sgt %0, %1 : i1\n  %16 = icmp ule %0, %1 : i1\n  \
        %17 = icmp sle %0, %1 : i1\n  %18 = icmp uge %0, %1 : i1\n  %19 = icmp sge %0, %1 : i1\n  \
        %20 = icmp eq %0, %1 : i1\n  %21 = icmp ne %0, %1 : i1\n  %22 = replicate %1, 2 : i16\n  \
        output \"sub\" %2\n  output \"rsub\" %3\n  output \"shru\" %4\n  output \"shrs\" %5\n  \
        output \"shl\" %6\n  output \"cat\" %7\n  output \"rcat\" %8\n  output \"extract\" %9\n  \
        output \"zext\" %10\n  output \"sext\" %11\n  output \"ult\" %12\n  output \"slt\" %13\n  \
        output \"ugt\" %14\n  output \"sgt\" %15\n  output \"ule\" %16\n  output \"sle\" %17\n  \
        output \"uge\" %18\n  output \"sge\" %19\n  output \"eq\" %20\n  output \"ne\" %21\n  \
        output \"rep\" %22\n}\n";
    let m = map(text, "top");
    let want: [(&str, u128); 21] = [
        ("sub", 0x99),
        ("rsub", 0x67),
        ("shru", 0x13),
        ("shrs", 0xf3),
        ("shl", 0xe0),
        ("cat", 0x9c03),
        ("rcat", 0x039c),
        ("extract", 7),
        ("zext", 0x09c),
        ("sext", 0xf9c),
        ("ult", 0),
        ("slt", 1),
        ("ugt", 1),
        ("sgt", 0),
        ("ule", 0),
        ("sle", 1),
        ("uge", 1),
        ("sge", 0),
        ("eq", 0),
        ("ne", 1),
        ("rep", 0x0303),
    ];
    for free in [0, u128::MAX] {
        let got = eval_all(&m, &[("a", 0x9c), ("b", 3)], free);
        for (k, v) in want {
            assert_eq!(got[k], v, "{k}");
        }
    }
}

#[test]
fn mapping_keeps_the_signedness_of_a_predicate() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i8\n  %1 = input \"b\" : i8\n  \
        %2 = icmp slt %0, %1 : i1\n  output \"y\" %2\n}\n";
    let m = map(text, "top");
    assert!(
        top_module(&m)
            .nodes
            .iter()
            .any(|n| n.op == Op::Lt { signed: true })
    );
}

#[test]
fn an_instance_name_with_the_separator_is_eqv0353() {
    let text = LIB.replace("\"u0\"", "\"a/b\"");
    assert_ne!(text, LIB);
    let d = to_model(&parse(&text), "top").unwrap_err();
    assert_eq!(codes(&d), ["EQV0353"], "{d:#?}");
    assert!(d[0].message.contains("`a/b`"), "{}", d[0].message);
}

// ---- arrays ---------------------------------------------------------------------------------

/// A module of `n` elements of `ew` bits (`x` as one integer), an index `i` of `iw` bits and
/// an element `e`: the element `i` and the array with element `i` set to `e`.
fn array_text(n: u32, ew: u32, iw: u32) -> String {
    format!(
        "sc.word 1\nmodule \"top\" {{\n  %0 = input \"x\" : i{w}\n  %1 = input \"i\" : i{iw}\n  \
         %2 = input \"e\" : i{ew}\n  %3 = bitcast %0 : !array<{n} x i{ew}>\n  \
         %4 = array_get %3, %1 : i{ew}\n  %5 = array_inject %3, %1, %2 : !array<{n} x i{ew}>\n  \
         %6 = bitcast %5 : i{w}\n  output \"g\" %4\n  output \"flat\" %6\n}}\n",
        w = n * ew
    )
}

/// The mapped `shiftx` gives bit `s + j` of the operand where it is below the width and a
/// free bit (0 and 1 for the two free values the test passes) elsewhere, for every start.
#[test]
fn shiftx_maps_to_the_meaning_of_the_page() {
    // (operand width, start width, result width): a start of fewer, as many and more bits than
    // the operand needs, and a result wider than the operand.
    let configs: [(u32, u32, u32); 9] = [
        (1, 1, 1),
        (1, 3, 2),
        (5, 2, 3),
        (5, 3, 3),
        (8, 3, 2),
        (8, 4, 5),
        (8, 6, 3),
        (3, 2, 6),
        (7, 40, 4),
    ];
    for (wa, ws, n) in configs {
        let text = format!(
            "sc.word 1\nmodule \"top\" {{\n  %0 = input \"a\" : i{wa}\n  %1 = input \"s\" : i{ws}\n  \
             %2 = shiftx %0, %1 : i{n} anchor 0\n  output \"o\" %2\n}}\n"
        );
        let m = map(&text, "top");
        let starts: Vec<u64> = if ws <= 6 {
            (0..1u64 << ws).collect()
        } else {
            vec![0, 1, 6, 7, 8, 100, 1 << 33, (1 << 40) - 1]
        };
        for a in 0..1u64 << wa {
            for &sv in &starts {
                let inputs = [("a", u128::from(a)), ("s", u128::from(sv))];
                let (lo, hi) = (eval_all(&m, &inputs, 0), eval_all(&m, &inputs, u128::MAX));
                for j in 0..n {
                    let at = sv + u64::from(j);
                    let bit = |v: u128| (v >> j) & 1;
                    if at < u64::from(wa) {
                        let want = u128::from((a >> at) & 1);
                        assert_eq!(
                            (bit(lo["o"]), bit(hi["o"])),
                            (want, want),
                            "wa={wa} ws={ws} n={n} a={a:#x} s={sv} bit {j}"
                        );
                    } else {
                        assert_eq!(
                            (bit(lo["o"]), bit(hi["o"])),
                            (0, 1),
                            "free: wa={wa} ws={ws} n={n} a={a:#x} s={sv} bit {j}"
                        );
                    }
                }
            }
        }
    }
}

/// The mapped model gives the element and the injected array that the page states, for every
/// index, and a free value (the one the test passes) for an element past the end.
#[test]
fn the_array_ops_map_to_the_meaning_of_the_page() {
    // (elements, element width, index width): a count that is and is not a power of two, an
    // index of fewer, as many and more bits than the count needs.
    let configs = [
        (1, 3, 1),
        (1, 2, 4),
        (2, 2, 1),
        (2, 3, 3),
        (3, 2, 1),
        (3, 2, 2),
        (3, 2, 4),
        (4, 1, 2),
        (5, 2, 3),
        (6, 1, 6),
        (7, 1, 3),
        (5, 1, 12),
    ];
    for (n, ew, iw) in configs {
        let m = map(&array_text(n, ew, iw), "top");
        let w = n * ew;
        let stride = (1u64 << w.min(12)) / 97 + 1;
        let mut past_the_end = 0u32;
        for x in (0..1u64 << w.min(12)).step_by(stride as usize) {
            for i in (0..1u64 << iw.min(8)).chain([(1u64 << iw.min(63)) - 1]) {
                for e in 0..1u64 << ew {
                    let inputs = [
                        ("x", u128::from(x)),
                        ("i", u128::from(i)),
                        ("e", u128::from(e)),
                    ];
                    let at = |free: u128| eval_all(&m, &inputs, free);
                    let (lo, hi) = (at(0), at(u128::MAX));
                    let elem_mask = (1u128 << ew) - 1;
                    let ctx = format!("n={n} ew={ew} iw={iw} x={x:#x} i={i} e={e}");
                    if i < u64::from(n) {
                        let shift = ew * i as u32;
                        let want_g = (u128::from(x) >> shift) & elem_mask;
                        let want_flat =
                            (u128::from(x) & !(elem_mask << shift)) | (u128::from(e) << shift);
                        assert_eq!((lo["g"], hi["g"]), (want_g, want_g), "g {ctx}");
                        assert_eq!(
                            (lo["flat"], hi["flat"]),
                            (want_flat, want_flat),
                            "flat {ctx}"
                        );
                    } else {
                        // Past the end: a free element, and the array is unchanged.
                        assert_eq!((lo["g"], hi["g"]), (0, elem_mask), "g is free: {ctx}");
                        assert_eq!(
                            (lo["flat"], hi["flat"]),
                            (u128::from(x), u128::from(x)),
                            "flat is the array: {ctx}"
                        );
                        past_the_end += 1;
                    }
                }
            }
        }
        assert_eq!(
            past_the_end > 0,
            u64::from(n) < 1u64 << iw.min(63),
            "an index past the end occurs exactly when the count is below 2^iw: n={n} iw={iw}"
        );
    }
}

#[test]
fn array_create_freeze_and_a_constant_array_map() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  \
        %2 = input \"c\" : i4\n  %3 = array_create %0, %1, %2 : !array<3 x i4>\n  \
        %4 = freeze %3 : !array<3 x i4>\n  %5 = bitcast %4 : i12\n  \
        %6 = const 0xcba : !array<3 x i4>\n  %7 = bitcast %6 : i12\n  \
        %8 = freeze %0 : i4\n  output \"flat\" %5\n  output \"k\" %7\n  output \"f\" %8\n}\n";
    let m = map(text, "top");
    let got = eval_all(&m, &[("a", 0xa), ("b", 0xb), ("c", 0xc)], 0);
    assert_eq!(got["flat"], 0xcba);
    assert_eq!(got["k"], 0xcba);
    assert_eq!(got["f"], 0xa);
}

#[test]
fn array_nodes_grow_with_the_array_and_not_with_the_index() {
    // The nodes that compare the index have the width of the count, so an index of a million
    // bits costs one more extract and one reduction, not a comparison of its own width per element.
    for n in [16u32, 64, 256] {
        for iw in [1u32, 8, 1 << 20] {
            let text = array_text(n, 1, iw);
            let m = map(&text, "top");
            let t = top_module(&m);
            let kb = 32 - (n - 1).leading_zeros();
            assert!(
                t.nodes.len() <= 12 * n as usize,
                "n={n} iw={iw}: {} nodes",
                t.nodes.len()
            );
            for node in &t.nodes {
                if let Op::Const(b) = &node.op {
                    assert!(
                        b.width() <= kb.max(1) || b.width() == n,
                        "n={n} iw={iw}: a constant of {} bits",
                        b.width()
                    );
                }
            }
            if iw >= 1 << 20 {
                // Only the cut of the index and its reduction see its width.
                let wide = t
                    .nodes
                    .iter()
                    .filter(|x| t.sigs[x.out.index()].width > n.max(kb))
                    .count();
                assert!(wide <= 2, "n={n}: {wide} nodes of the index width");
            }
        }
    }
}

// ---- memories -------------------------------------------------------------------------------

/// A memory of three rows of four bits with two write ports (the second wins) and a read port.
const MEMORY_TEXT: &str = "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  \
    %1 = input \"wa\" : i3\n  %2 = input \"we\" : i1\n  %3 = input \"wd\" : i4\n  \
    %4 = input \"wm\" : i4\n  %5 = input \"w2\" : i1\n  %6 = input \"ra\" : i3\n  \
    %7 = input \"d2\" : i4\n  %8 = input \"m2\" : i4\n  %9 = memory \"mem[0:2][3:0]\" : !array<3 x i4>\n  \
    write_port %9, %0, %1, %2, %3, %4 prio 0\n  write_port %9, %0, %1, %5, %7, %8 prio 1\n  \
    %10 = read_port %9, %6 : i4\n  output \"r\" %10\n}\n";

/// The outputs and the next value of each row register of the model of a memory text, with the
/// rows `rows` as the present state.
fn memory_step(
    m: &Verified,
    inputs: &[(&str, u128)],
    rows: &[u128],
    free: u128,
) -> (u128, Vec<u128>) {
    let model = m.model();
    let id = model.top;
    let module = &model.modules[id.index()];
    assert_eq!(module.regs.len(), rows.len(), "one register for each row");
    let state: BTreeMap<(ModuleId, SigId), u128> = module
        .regs
        .iter()
        .zip(rows)
        .map(|(r, v)| ((id, r.q), *v))
        .collect();
    let ins: BTreeMap<String, u128> = inputs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect();
    let i = Interp { model, free };
    let out = i.run(id, &ins, &state)["r"];
    let mut cx = Ctx {
        m: module,
        id,
        inputs: &ins,
        state: &state,
        memo: BTreeMap::new(),
        insts: BTreeMap::new(),
    };
    let next = module.regs.iter().map(|r| i.get(&mut cx, r.d)).collect();
    (out, next)
}

/// The model of a memory has the meaning of the page for every address, enable and mask, with
/// two ports: the later wins, a mask keeps the other bits, an address past the last row writes
/// nothing and reads a free value. The oracle is written from the page, not from an evaluator.
#[test]
fn a_memory_maps_to_one_register_for_each_row_with_the_meaning_of_the_page() {
    let m = map(MEMORY_TEXT, "top");
    let names = [
        ("clk", 1u32),
        ("wa", 3),
        ("we", 1),
        ("wd", 4),
        ("wm", 4),
        ("w2", 1),
        ("ra", 3),
        ("d2", 4),
        ("m2", 4),
    ];
    let mut seed = 0x1234_5678_9abc_def0u64;
    let mut next_rand = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut past = 0;
    let mut priority = 0;
    for _ in 0..3000 {
        let v: BTreeMap<&str, u128> = names
            .iter()
            .map(|(n, w)| (*n, u128::from(next_rand()) & mask(*w)))
            .collect();
        let rows: Vec<u128> = (0..3).map(|_| u128::from(next_rand()) & 0xf).collect();
        let inputs: Vec<(&str, u128)> = v.iter().map(|(k, x)| (*k, *x)).collect();
        // The page: each port in turn, row = (row & !m) | (d & m).
        let mut want = rows.clone();
        let mut hit_by_both = false;
        for (en, d, k) in [(v["we"], v["wd"], v["wm"]), (v["w2"], v["d2"], v["m2"])] {
            let a = v["wa"] as usize;
            if en == 1 && a < 3 {
                hit_by_both |= want[a] != rows[a] && k & (v["wm"]) != 0;
                want[a] = (want[a] & !k) | (d & k);
            }
        }
        priority += u32::from(hit_by_both && v["w2"] == 1);
        let (lo, next_lo) = memory_step(&m, &inputs, &rows, 0);
        let (hi, next_hi) = memory_step(&m, &inputs, &rows, u128::MAX);
        assert_eq!(next_lo, want, "{inputs:?} {rows:?}");
        assert_eq!(next_hi, want, "{inputs:?} {rows:?}");
        let ra = v["ra"] as usize;
        if ra < 3 {
            assert_eq!((lo, hi), (rows[ra], rows[ra]), "{inputs:?} {rows:?}");
        } else {
            assert_eq!((lo, hi), (0, 0xf), "a free read: {inputs:?}");
            past += 1;
        }
    }
    assert!(past > 100, "reads past the end: {past}");
    assert!(priority > 20, "both ports write one row: {priority}");
}

/// The latches of an array register are named by their bits. The name of the whole register has an item for
/// each element, and one copy of it for each bit would take elements times bits.
#[test]
fn the_names_of_the_latches_grow_with_the_bits() {
    use sc_equiv_model::aig::AigBuilder;
    use sc_equiv_model::blast::Encoding;
    use sc_equiv_model::ir::Edge;
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::seq::{ClockSpec, clock_nets, one_clock};
    let latches = |rows: u32| -> Vec<String> {
        let text = format!(
            "sc.word 1\nmodule \"top\" {{\n  %0 = input \"clk\" : i1\n  \
             %1 = input \"d\" : i{bits}\n  \
             %2 = bitcast %1 : !array<{rows} x i4>\n  \
             %3 = reg \"mem[0:{last}][3:0]\" %0, %2 : !array<{rows} x i4>\n  \
             %4 = bitcast %3 : i{bits}\n  output \"q\" %4\n}}\n",
            bits = rows * 4,
            last = rows - 1
        );
        let ir = read_text(&text, "t.wir")
            .unwrap_or_else(|d| panic!("{d:?}"))
            .0;
        let m = to_model(&ir, "top").unwrap_or_else(|d| panic!("{d:?}"));
        let spec = ClockSpec::One {
            port: "clk".to_owned(),
            edge: Edge::Pos,
        };
        let nets = clock_nets(m.model(), &spec).unwrap_or_else(|d| panic!("{d:?}"));
        let mut b = AigBuilder::new();
        one_clock(m.model(), &nets, Encoding::Two, &Rules::exact(), &mut b)
            .unwrap_or_else(|d| panic!("{d:?}"));
        let aig = b.finish().unwrap();
        aig.latches().iter().map(|l| l.name.clone()).collect()
    };
    assert_eq!(
        latches(2),
        [
            "mem[0][0]",
            "mem[0][1]",
            "mem[0][2]",
            "mem[0][3]",
            "mem[1][0]",
            "mem[1][1]",
            "mem[1][2]",
            "mem[1][3]",
        ]
    );
    let names = latches(1000);
    assert_eq!(names.len(), 4000);
    assert_eq!(
        names.iter().map(String::len).max(),
        Some("mem[999][3]".len())
    );
}

/// The name of an array register lists element 0 first, and element 0 is in the lowest bits of the value
/// (page "Word IR text form", arrays). So bit `k * W + b` has the name of bit `b` of element `k`, as
/// the row `k` of a memory does.
#[test]
fn a_bit_of_an_array_register_has_the_name_of_its_element() {
    for (name, want) in [
        (
            "m[0:2][1:0]",
            [
                "m[0][0]", "m[0][1]", "m[1][0]", "m[1][1]", "m[2][0]", "m[2][1]",
            ],
        ),
        // A variable `logic [1:0] m [2:0]`: element 0 is the left bound.
        (
            "m[2:0][1:0]",
            [
                "m[2][0]", "m[2][1]", "m[1][0]", "m[1][1]", "m[0][0]", "m[0][1]",
            ],
        ),
        // The bits of a flat register `q[5:0]` read as an array.
        (
            "q[1:0],q[3:2],q[5:4]",
            ["q[0]", "q[1]", "q[2]", "q[3]", "q[4]", "q[5]"],
        ),
    ] {
        let text = format!(
            "sc.word 1\nmodule \"top\" {{\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i6\n  \
             %2 = bitcast %1 : !array<3 x i2>\n  %3 = reg \"{name}\" %0, %2 : !array<3 x i2>\n  \
             %4 = bitcast %3 : i6\n  output \"q\" %4\n}}\n"
        );
        let m = map(&text, "top");
        let r = &top_module(&m).regs[0].name;
        let bits: Vec<String> = (0..6).filter_map(|i| r.try_bit(i)).collect();
        assert_eq!(bits, want, "{name}");
    }
}

#[test]
fn the_registers_of_a_memory_are_named_by_row_and_a_memory_with_no_port_keeps_its_rows() {
    let m = map(MEMORY_TEXT, "top");
    let t = top_module(&m);
    let names: Vec<String> = t.regs.iter().map(|r| r.name.to_string()).collect();
    // The name of the memory names all its bits, and row `k` is the run of it that holds the row
    // (the name that `sroa` gives the register of that row).
    assert_eq!(names, ["mem[0][3:0]", "mem[1][3:0]", "mem[2][3:0]"]);
    // One clock for all rows.
    assert!(t.regs.iter().all(|r| r.clk == t.regs[0].clk));
    let rom = "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i2\n  %1 = memory \"rom[0:1][0:0]\" : !array<2 x i1>\n  \
        %2 = read_port %1, %0 : i1\n  output \"r\" %2\n}\n";
    let m = map(rom, "top");
    let t = top_module(&m);
    assert_eq!(t.regs.len(), 2);
    for r in &t.regs {
        assert_eq!(r.d, r.q, "a row without a port keeps its value");
    }
    // A name with punctuation is quoted into the register name.
    let odd = rom.replace("\"rom[0:1][0:0]\"", "\"a[1].b[0:1]\"");
    assert_ne!(odd, rom);
    let t = map(&odd, "top");
    assert_eq!(top_module(&t).regs.len(), 2);
}

/// A register of the module that names a bit of the memory is a clash of two names of one bit:
/// `WRD0158`, raised by the verifier of the Word IR.
#[test]
fn a_register_named_like_a_row_of_a_memory_is_wrd0158() {
    let text = "sc.word 1\nmodule \"top\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"d\" : i4\n  \
        %2 = memory \"mem[0:1][3:0]\" : !array<2 x i4>\n  %3 = reg \"mem[1][3:0]\" %0, %1 : i4\n  \
        %4 = read_port %2, %0 : i4\n  output \"q\" %3\n  output \"r\" %4\n}\n";
    let d = read_text(text, "t.wir").unwrap_err();
    assert_eq!(codes(&d), ["WRD0158"], "{d:#?}");
    assert!(d[0].message.contains("mem[1][3:0]"), "{}", d[0].message);
}

/// The ports apply by their priority, not by where the text lists them: gaps are fine.
#[test]
fn the_write_ports_of_a_memory_apply_by_priority() {
    let text = MEMORY_TEXT
        .replace("prio 0", "prio 5")
        .replace("prio 1", "prio 9");
    let a = map(MEMORY_TEXT, "top");
    let b = map(&text, "top");
    assert_eq!(a.model(), b.model());
}

/// A fault of the oracle of `macc`, to show that the comparison below can fail.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum MaccFault {
    None,
    SignDropped,
    ExtSwapped,
    ShiftIgnored,
}

fn macc_extend(v: i128, wa: u32, sext: bool) -> i128 {
    if sext && (v >> (wa - 1)) & 1 == 1 {
        v - (1i128 << wa)
    } else {
        v
    }
}

/// The three-term sum of `macc_text`, `+-x << s1, +-y * p, +-p * p << s3`, written from the
/// page: every factor is extended to `w` bits, multiplied, shifted left, added or subtracted.
fn macc_oracle(
    (w, n): (u32, u32),
    (signs, sext, s1, s3): (u32, bool, u32, u32),
    (x, y, p): (i128, i128, i128),
    fault: MaccFault,
) -> u128 {
    let sext = (sext && n < w) != (fault == MaccFault::ExtSwapped);
    let shift = |s: u32| {
        if fault == MaccFault::ShiftIgnored {
            0
        } else {
            s
        }
    };
    let sign = |bit: u32, v: i128| {
        if signs >> bit & 1 == 1 && fault != MaccFault::SignDropped {
            -v
        } else {
            v
        }
    };
    let pe = macc_extend(p, n, sext);
    let t1 = sign(0, x << shift(s1));
    let t2 = sign(1, y * pe);
    let t3 = sign(2, (pe * pe) << shift(s3));
    (t1 + t2 + t3).rem_euclid(1i128 << w) as u128
}

fn macc_text(w: u32, n: u32, signs: u32, sext: bool, s1: u32, s3: u32) -> String {
    let sub = |bit: u32| if signs >> bit & 1 == 1 { "sub" } else { "add" };
    let ext = match (n < w, sext) {
        (false, _) => "",
        (true, true) => " sext",
        (true, false) => " zext",
    };
    let sh = |s: u32| {
        if s == 0 {
            String::new()
        } else {
            format!(" shl {s}")
        }
    };
    format!(
        "sc.word 1\nmodule \"top\" {{\n  %0 = input \"x\" : i{w}\n  %1 = input \"y\" : i{w}\n  \
         %2 = input \"p\" : i{n}\n  %3 = macc {} %0{}, {} %1 mul %2{ext}, {} %2 mul %2{ext}{} : i{w}\n  \
         output \"o\" %3\n}}\n",
        sub(0),
        sh(s1),
        sub(1),
        sub(2),
        sh(s3)
    )
}

fn macc_agrees(w: u32, fault: MaccFault) -> bool {
    let n = (w / 2).max(1);
    let mut shifts = vec![0, w - 1];
    if w > 2 {
        shifts.push(1);
    }
    for signs in 0..8 {
        for sext in [false, true] {
            for &s1 in &shifts {
                for &s3 in &shifts {
                    let m = map(&macc_text(w, n, signs, sext, s1, s3), "top");
                    for x in 0..1u64 << w {
                        for y in 0..1u64 << w {
                            for p in 0..1u64 << n {
                                let inputs = [
                                    ("x", u128::from(x)),
                                    ("y", u128::from(y)),
                                    ("p", u128::from(p)),
                                ];
                                let got = eval_out(&m, "o", &inputs, 0);
                                let want = macc_oracle(
                                    (w, n),
                                    (signs, sext, s1, s3),
                                    (i128::from(x), i128::from(y), i128::from(p)),
                                    fault,
                                );
                                if got != want {
                                    return false;
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    true
}

/// The mapped `macc` is the integer sum of the page for every input at the widths 1 to 4.
#[test]
fn macc_maps_to_the_meaning_of_the_page() {
    for w in 1..=4 {
        assert!(macc_agrees(w, MaccFault::None), "width {w}");
    }
}

/// The comparison fails when the oracle drops a sign, swaps the extension or ignores a shift.
#[test]
fn the_macc_comparison_can_fail() {
    for f in [
        MaccFault::SignDropped,
        MaccFault::ExtSwapped,
        MaccFault::ShiftIgnored,
    ] {
        assert!(!macc_agrees(4, f), "{f:?} is not found");
    }
}

/// A `macc` whose stored terms do not fit its operands or result is refused with `EQV0216`
/// and no panic: no term, a product mark without its second operand, a shift at
/// the width.
#[test]
fn a_macc_that_does_not_fit_its_terms_is_eqv0216() {
    let text = macc_text(4, 2, 0, false, 0, 0);
    let good = parse(&text);
    assert!(to_model(&good, "top").is_ok());
    let op = good
        .ops_of(good.modules()[0])
        .into_iter()
        .find(|o| good.op_kind(*o) == OpKind::Macc)
        .unwrap();
    // The terms of the text: a plain term and two zero extended products (flags and shift).
    let cases: [(&str, Vec<u32>, &str); 3] = [
        ("no term", vec![], "terms"),
        ("an operand missing", vec![0, 0, 0, 0, 0, 0], "operands"),
        ("a shift at the width", vec![0, 4, 6, 0, 6, 0], "shift"),
    ];
    for (what, words, reason) in cases {
        let mut ir = good.clone();
        ir.set_macc_words_unchecked(op, &words);
        let ds = to_model(&ir, "top")
            .err()
            .unwrap_or_else(|| panic!("{what} is mapped"));
        assert_eq!(codes(&ds), vec!["EQV0216"], "{what}");
        assert!(ds[0].message.contains(reason), "{what}: {}", ds[0].message);
    }
}

/// With product terms at 8 and 16 bits the mapped model gives the sum of the page on random
/// inputs, extremes included (the proof by SAT of these widths is in `sc-synth`, without
/// products: see `macc_equiv.rs`).
#[test]
fn macc_with_products_maps_to_the_page_at_8_and_16_bits() {
    let mut state = 0x1234_5678_9ABC_DEF1u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for w in [8u32, 16] {
        let n = w / 2;
        let mask = (1u64 << w) - 1;
        for signs in 0..8 {
            for sext in [false, true] {
                for (s1, s3) in [(0, 0), (1, w - 1), (w - 1, 3)] {
                    let m = map(&macc_text(w, n, signs, sext, s1, s3), "top");
                    let mut points = vec![
                        (0, 0, 0),
                        (mask, mask, (1 << n) - 1),
                        (mask, 1, 1 << (n - 1)),
                    ];
                    for _ in 0..40 {
                        points.push((next() & mask, next() & mask, next() & ((1 << n) - 1)));
                    }
                    for (x, y, p) in points {
                        let inputs = [
                            ("x", u128::from(x)),
                            ("y", u128::from(y)),
                            ("p", u128::from(p)),
                        ];
                        assert_eq!(
                            eval_out(&m, "o", &inputs, 0),
                            macc_oracle(
                                (w, n),
                                (signs, sext, s1, s3),
                                (i128::from(x), i128::from(y), i128::from(p)),
                                MaccFault::None
                            ),
                            "w={w} signs={signs} sext={sext} s1={s1} s3={s3} x={x:#x} y={y:#x} p={p:#x}"
                        );
                    }
                }
            }
        }
    }
}
