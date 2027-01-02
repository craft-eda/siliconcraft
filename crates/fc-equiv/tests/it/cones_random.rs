//! The engine `cones` on random small modules against the exact answer of the miter.
//!
//! A module of gold has a few register bits, any op but `TwoState` and `Free`, resets of both
//! kinds, nested clock gates, a net with one or two drivers, a sub-module and a library cell
//! whose output does or does not depend on its input. The implementation is made of truth tables:
//! gold on two-valued registers with a value of its own at each x, then sometimes a wrong bit, a
//! merged, dropped, complemented or copied register, or a wrong name. The miter with the x rail in the
//! registers is then decided by enumeration of its reachable states, with the starts that the
//! check chose, and
//!
//! - no bad is reachable for a bit that the check calls proved, also when others are open;
//! - no cover target is reachable for a bit that the check calls never defined, and one is for each
//!   bit that it calls defined;
//! - the checker accepts the certificate for the bits that are proved, and a certificate with a seeded
//!   error that it accepts is about bits without a reachable difference;
//! - no proved bit reads an output of a cell with an input that is not proved. The miter cannot
//!   show that, because both sides read one free output.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "small test designs"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use fc_equiv::aig::aig::Node as ANode;
use fc_equiv::aig::{Aig, Init, Lit, Side};
use fc_equiv::cert::checker::cones::file::{Certificate, Entry};
use fc_equiv::cert::checker::cones::logic::Name;
use fc_equiv::cones::Fault;
use fc_equiv::cones::testing::{Found, check_models, check_with};
use fc_equiv::model::facts::{Fact, FactKind, Facts, RegLit};
use fc_equiv::model::ir::{
    Base, Bit4, Bits4, CellTarget, ClockGate, Conn, DeclName, Dir, Edge, Inst, InstTarget, Level,
    Model, Module, ModuleId, Node, Op, Port, Reg, RegName, SelectForm, Sig, SigId, net_inst_name,
};
use fc_equiv::model::miter::{Miter, MiterSpec, RegBitRef, StartPair, build, cover};
use fc_equiv::model::rules::Rules;
use fc_equiv::model::seq::ClockSpec;
use fc_equiv::model::step::{Step, one_step};
use fc_equiv::model::verify::verify;
use fc_equiv::testing::rules_of;

use crate::cones_clock_nets::{gate_more, rewire};
use crate::cones_clocks::{PORTS, SHOWN, Seen, both_ports, check_miter, root, spread};

pub struct R(pub u64);

impl R {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    pub fn pct(&mut self, p: usize) -> bool {
        self.below(100) < p
    }
}

pub struct B(pub Module);

pub const MUX: Op = Op::Mux {
    form: SelectForm::Cond,
};

impl B {
    pub fn new(name: &str) -> B {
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
    pub fn sig(&mut self, width: u32) -> SigId {
        self.0.sigs.push(Sig { width, name: None });
        SigId(self.0.sigs.len() as u32 - 1)
    }
    pub fn port(&mut self, name: &str, dir: Dir, sig: SigId) {
        self.0.ports.push(Port {
            name: DeclName::parse(name).unwrap(),
            dir,
            sig,
        });
    }
    pub fn input(&mut self, name: &str, width: u32) -> SigId {
        let s = self.sig(width);
        self.port(name, Dir::In, s);
        s
    }
    pub fn output(&mut self, name: &str, sig: SigId) {
        self.port(name, Dir::Out, sig);
    }
    pub fn node(&mut self, op: Op, args: &[SigId], width: u32) -> SigId {
        let out = self.sig(width);
        self.0.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
        out
    }
    pub fn konst(&mut self, c: Bits4) -> SigId {
        let w = c.width();
        self.node(Op::Const(c), &[], w)
    }
    pub fn bit(&mut self, b: Bit4) -> SigId {
        self.konst(Bits4::new(vec![b]))
    }
    /// A register `name`, which gives its width by its range.
    pub fn reg(&mut self, name: &str, clk: SigId, d: SigId, q: SigId) -> &mut Reg {
        self.0.regs.push(Reg {
            name: RegName::parse(name).unwrap(),
            clk,
            edge: Edge::Pos,
            d,
            en: None,
            sync_rst: None,
            async_rst: None,
            init: None,
            q,
        });
        self.0.regs.last_mut().unwrap()
    }
    fn width(&self, s: SigId) -> u32 {
        self.0.sigs[s.index()].width
    }
    fn fit(&mut self, r: &mut R, s: SigId, w: u32) -> SigId {
        let have = self.width(s);
        match have.cmp(&w) {
            std::cmp::Ordering::Equal => s,
            std::cmp::Ordering::Greater => {
                let lo = r.below((have - w + 1) as usize) as u32;
                self.node(Op::Slice { lo, width: w }, &[s], w)
            }
            std::cmp::Ordering::Less => {
                let signed = r.pct(50);
                self.node(Op::Ext { signed, width: w }, &[s], w)
            }
        }
    }
    fn pick(&mut self, r: &mut R, pool: &[SigId], w: u32) -> SigId {
        let near = pool.len().min(5);
        let i = if r.pct(60) {
            pool.len() - 1 - r.below(near)
        } else {
            r.below(pool.len())
        };
        self.fit(r, pool[i], w)
    }
    /// The cell `BOX` as instance `u0`; its output depends on its input when `through` is set.
    pub fn cell(&mut self, i: SigId, o: SigId, through: bool) {
        self.cell_named("u0", i, o, through);
    }
    pub fn cell_named(&mut self, name: &str, i: SigId, o: SigId, through: bool) {
        let conn = |p: &str, dir, sig| Conn {
            port: p.to_owned(),
            dir,
            sig,
        };
        let deps: &[&str] = if through { &["i"] } else { &[] };
        self.0.insts.push(Inst {
            name: net_inst_name(name).unwrap(),
            target: InstTarget::Cell(CellTarget::new("BOX").with_dep("o", deps)),
            conns: vec![conn("i", Dir::In, i), conn("o", Dir::Out, o)],
        });
    }
}

pub fn model(modules: Vec<Module>) -> Model {
    Model {
        modules,
        top: ModuleId(0),
        wires: BTreeMap::new(),
    }
}

fn constant(r: &mut R, w: u32, x: usize) -> Bits4 {
    let bit = |r: &mut R| match (r.pct(x), r.pct(50)) {
        (true, _) => Bit4::X,
        (_, true) => Bit4::One,
        _ => Bit4::Zero,
    };
    Bits4::new((0..w).map(|_| bit(r)).collect())
}

/// One random node over the signals of `pool`.
fn node(b: &mut B, r: &mut R, pool: &[SigId]) -> SigId {
    let w = 1 + r.below(2) as u32;
    let signed = r.pct(40);
    let red = [
        Op::RedAnd,
        Op::RedOr,
        Op::RedXor,
        Op::RedNand,
        Op::RedNor,
        Op::RedXnor,
        Op::LogNot,
    ];
    let cmp = [
        Op::Lt { signed },
        Op::Le { signed },
        Op::Gt { signed },
        Op::Ge { signed },
    ];
    if r.pct(8) {
        let (a, c, d) = (b.pick(r, pool, 2), b.pick(r, pool, 2), b.pick(r, pool, 2));
        let m = b.node([Op::Mul, Op::Add, Op::Sub][r.below(3)].clone(), &[a, c], 2);
        let args = if r.pct(50) { [m, d] } else { [d, m] };
        return b.node([Op::Add, Op::Sub][r.below(2)].clone(), &args, 2);
    }
    if r.pct(4) {
        let a = b.pick(r, pool, 1);
        return b.node(Op::Repl(2), &[a], 2);
    }
    if r.pct(3) {
        let a = b.pick(r, pool, 2);
        return b.node(Op::Neg, &[a], 2);
    }
    let (op, ws, out): (Op, Vec<u32>, u32) = match r.below(20) {
        0 => (Op::Not, vec![w], w),
        1..=4 => (
            [Op::And, Op::Or, Op::Xor, Op::Xnor][r.below(4)].clone(),
            vec![w, w],
            w,
        ),
        5 => (red[r.below(7)].clone(), vec![2], 1),
        6 => ([Op::LogAnd, Op::LogOr][r.below(2)].clone(), vec![2, w], 1),
        7 => (
            [Op::Add, Op::Sub, Op::Mul][r.below(3)].clone(),
            vec![w, w],
            w,
        ),
        8 => (
            [Op::Div { signed }, Op::Mod { signed }][r.below(2)].clone(),
            vec![w, w],
            w,
        ),
        9 => (cmp[r.below(4)].clone(), vec![w, w], 1),
        10 | 11 => (
            [Op::Eq, Op::Ne, Op::CaseEq, Op::CaseNe][r.below(4)].clone(),
            vec![2, 2],
            1,
        ),
        12 => {
            let pattern = constant(r, 2, 30);
            let op = if signed {
                Op::WildEq { pattern }
            } else {
                Op::WildNe { pattern }
            };
            (op, vec![2], 1)
        }
        13 => (
            [Op::Shl, Op::Shr, Op::AShr][r.below(3)].clone(),
            vec![2, w],
            2,
        ),
        14 => (Op::Concat, vec![1, 1], 2),
        15 => {
            let base = if signed { Base::Up } else { Base::Down };
            (Op::DynSlice { width: w, base }, vec![2, 2], w)
        }
        16..=18 => {
            let form = [SelectForm::Cond, SelectForm::If][r.below(2)];
            (Op::Mux { form }, vec![1, w, w], w)
        }
        _ => {
            let mut args = vec![b.pick(r, pool, 2)];
            let mut wild = Vec::new();
            for _ in 0..=r.below(3) {
                if r.pct(40) {
                    args.push(b.pick(r, pool, 2));
                } else {
                    let l = constant(r, 2, 0);
                    args.push(b.konst(l));
                }
                args.push(b.pick(r, pool, w));
                wild.push(vec![r.pct(25), r.pct(25)]);
            }
            args.push(b.pick(r, pool, w));
            if r.pct(50) {
                wild.clear();
            }
            let form = SelectForm::Case;
            return b.node(Op::Select { form, wild }, &args, w);
        }
    };
    let args: Vec<SigId> = ws.iter().map(|w| b.pick(r, pool, *w)).collect();
    b.node(op, &args, out)
}

/// A sub-module with a register `s_q` between random logic: ports `clk`, `i`, `o`.
fn child(r: &mut R) -> Module {
    let mut b = B::new("sub");
    let clk = b.input("clk", 1);
    let i = b.input("i", 1);
    let q = b.sig(1);
    let x = b.bit(Bit4::X);
    let mut pool = vec![i, x, q];
    for _ in 0..=r.below(2) {
        let n = node(&mut b, r, &pool);
        pool.push(n);
    }
    let d = b.pick(r, &pool, 1);
    b.reg("s_q", clk, d, q);
    let o = b.pick(r, &pool, 1);
    b.output("o", o);
    b.0
}

/// The next value of the state register `q`: from two or three of its four values a step goes to one of
/// them, sometimes to another one, and the default is any value.
fn next_state(b: &mut B, r: &mut R, pool: &[SigId], q: SigId) -> (SigId, Bits4) {
    let two = |v: usize| {
        let bit = |k: usize| {
            if v >> k & 1 == 1 {
                Bit4::One
            } else {
                Bit4::Zero
            }
        };
        Bits4::new(vec![bit(0), bit(1)])
    };
    let mut states: Vec<usize> = (0..4).collect();
    states.remove(r.below(4));
    if r.pct(40) {
        states.remove(r.below(3));
    }
    let leaves = r.pct(12);
    let mut args = vec![q];
    for s in &states {
        args.push(b.konst(two(*s)));
        let on = b.pick(r, pool, 1);
        let to = [0, 1].map(|_| {
            let any = leaves && r.pct(40);
            let v = if any {
                r.below(4)
            } else {
                states[r.below(states.len())]
            };
            b.konst(two(v))
        });
        args.push(b.node(MUX, &[on, to[0], to[1]], 2));
    }
    let other = constant(r, 2, 40);
    args.push(b.konst(other));
    let op = Op::Select {
        form: SelectForm::Case,
        wild: Vec::new(),
    };
    (b.node(op, &args, 2), two(states[0]))
}

/// A random gold model. With `state` its first register is a state register, and for `several` clocks it
/// has two registers at least.
fn gold(r: &mut R, state: bool, several: bool) -> Model {
    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let rst = b.input("rst", 1);
    let a = b.input("a", 1 + u32::from(r.pct(40)));
    let c = constant(r, 2, 80);
    let xc = b.konst(c);
    // An x that an input turns on.
    let (on, xb, zero) = (b.fit(r, a, 1), b.fit(r, xc, 1), b.bit(Bit4::Zero));
    let sx = b.node(MUX, &[on, xb, zero], 1);
    let early = vec![rst, a, xc, sx, a];
    let boxed = r.pct(35).then(|| b.sig(1));
    let boxed2 = boxed.filter(|_| r.pct(50)).map(|_| b.sig(1));
    let held = r.pct(20).then(|| b.input("tst", 1));
    let widths = if state {
        [vec![2], vec![2, 1], vec![2, 1, 1], vec![2, 2]][r.below(4)].clone()
    } else if several {
        [vec![1, 1], vec![2, 1], vec![1, 1, 1]][r.below(3)].clone()
    } else {
        [vec![1], vec![2], vec![1, 1], vec![2, 1], vec![1, 1, 1]][r.below(5)].clone()
    };
    let qs: Vec<SigId> = widths.iter().map(|w| b.sig(*w)).collect();
    let mut pool = early.clone();
    pool.extend(boxed);
    pool.extend(boxed2);
    pool.extend(held);
    pool.extend(qs.iter().chain(&qs));
    let sub = r.pct(25).then(|| child(r));
    let (sub_i, sub_o) = (b.sig(1), b.sig(1));
    if sub.is_some() {
        pool.push(sub_o);
    }
    for _ in 0..2 + r.below(6) {
        let n = node(&mut b, r, &pool);
        pool.push(n);
    }
    for (i, w) in widths.iter().enumerate() {
        let name = if *w == 1 {
            format!("q{i}")
        } else {
            format!("q{i}[{}:0]", w - 1)
        };
        if state && i == 0 {
            let (d, first) = next_state(&mut b, r, &pool, qs[0]);
            let en = r.pct(30).then(|| b.pick(r, &pool, 1));
            let how = r.below(10);
            let value = b.konst(first.clone());
            let reg = b.reg(&name, clk, d, qs[0]);
            reg.en = en;
            match how {
                0..=4 => reg.sync_rst = Some((rst, first)),
                5..=7 => reg.async_rst = Some((rst, Level::High, value)),
                8 => reg.init = Some(first),
                _ => {}
            }
            continue;
        }
        // Sometimes a copy of the register before or a constant.
        if i > 0 && widths[i - 1] == *w && r.pct(25) {
            let mut p = b.0.regs[i - 1].clone();
            (p.q, p.name) = (qs[i], RegName::parse(&name).unwrap());
            b.0.regs.push(p);
            continue;
        }
        if r.pct(15) {
            let v = constant(r, *w, 0);
            let d = if r.pct(60) { qs[i] } else { b.konst(v.clone()) };
            let reset = r.pct(80);
            let reg = b.reg(&name, clk, d, qs[i]);
            reg.sync_rst = reset.then_some((rst, v));
            continue;
        }
        let s = pool[pool.len() - 1 - r.below(pool.len().min(6))];
        let d = b.fit(r, s, *w);
        let en = r.pct(35).then(|| b.pick(r, &pool, 1));
        let own = r.pct(35);
        // With several clocks more registers differ at the start and are right after a reset.
        let sync = r.pct(if several { 65 } else { 40 }).then(|| {
            let s = if own { b.pick(r, &pool, 1) } else { rst };
            (s, constant(r, *w, 15))
        });
        let of_early = if own { b.pick(r, &early, 1) } else { rst };
        let later = (sync.is_none() && r.pct(40)).then(|| {
            let v = constant(r, *w, 15);
            let l = if r.pct(70) { Level::High } else { Level::Low };
            (of_early, l, b.konst(v))
        });
        let init = r
            .pct(if several { 45 } else { 12 })
            .then(|| constant(r, *w, if several { 5 } else { 30 }));
        // A clock gate, sometimes behind another one.
        let mut gated = clk;
        for _ in 0..[0, 0, 0, 1, 2][r.below(5)] {
            let (en, te) = (b.pick(r, &pool, 1), b.pick(r, &pool, 1));
            let gclk = b.sig(1);
            b.0.clock_gates.push(ClockGate {
                clk: gated,
                en,
                te,
                gclk,
            });
            gated = gclk;
        }
        let reg = b.reg(&name, gated, d, qs[i]);
        (reg.en, reg.sync_rst, reg.async_rst, reg.init) = (en, sync, later, init);
    }
    for name in ["y", "z"].iter().take(1 + r.below(2)) {
        let s = pool[pool.len() - 1 - r.below(pool.len().min(4))];
        if r.pct(20) {
            let mut drivers = Vec::new();
            for _ in 0..=r.below(2) {
                let (en, d) = (b.pick(r, &pool, 1), b.pick(r, &pool, 1));
                drivers.push(b.node(Op::Tristate { en, d }, &[], 1));
            }
            if r.pct(15) {
                drivers.push(b.node(Op::Undriven, &[], 1));
            }
            let net = match drivers[..] {
                [one] => one,
                _ => b.node(Op::Resolve, &drivers, 1),
            };
            b.output(name, net);
        } else {
            b.output(name, s);
        }
    }
    if let Some(o) = boxed {
        let i = b.pick(r, &pool, 1);
        b.cell(i, o, r.pct(50));
    }
    if let Some(o) = boxed2 {
        let i = b.pick(r, &pool, 1);
        b.cell_named("u1", i, o, r.pct(50));
    }
    let mut modules = Vec::new();
    if let Some(sub) = sub {
        let i = b.pick(r, &pool, 1);
        let bind = b.node(Op::Slice { lo: 0, width: 1 }, &[i], 1);
        let conn = |port: &str, dir, sig| Conn {
            port: port.to_owned(),
            dir,
            sig,
        };
        b.0.insts.push(Inst {
            name: net_inst_name("u_sub").unwrap(),
            target: InstTarget::Module(ModuleId(1)),
            conns: vec![
                conn("clk", Dir::In, clk),
                conn("i", Dir::In, bind),
                conn("o", Dir::Out, sub_o),
            ],
        });
        modules.push(sub);
    }
    let _ = sub_i;
    modules.insert(0, b.0);
    model(modules)
}

fn spec(steps: u32) -> MiterSpec {
    MiterSpec {
        clock: ClockSpec::One {
            port: "clk".to_owned(),
            edge: Edge::Pos,
        },
        resets: vec![("rst".to_owned(), Level::High)],
        reset_steps: steps,
        start_pairs: vec![],
        constants: vec![],
        ignored_outputs: vec![],
        clock_pairs: None,
    }
}

/// The values of the variables of `aig`, 64 assignments at once.
pub fn sweep(aig: &Aig, of: &mut dyn FnMut(u32) -> u64) -> Vec<u64> {
    let mut v = vec![0u64; aig.num_vars() as usize + 1];
    for k in 1..=aig.num_vars() {
        v[k as usize] = match aig.node(k) {
            Some(ANode::And(a, b)) => word(&v, a) & word(&v, b),
            _ => of(k),
        };
    }
    v
}

pub fn word(v: &[u64], l: Lit) -> u64 {
    v[l.var() as usize] ^ if l.is_negated() { u64::MAX } else { 0 }
}

/// Bit `k` of the assignments `block * 64 ..`.
pub fn pattern(k: usize, block: usize) -> u64 {
    const LOW: [u64; 6] = [
        0xAAAA_AAAA_AAAA_AAAA,
        0xCCCC_CCCC_CCCC_CCCC,
        0xF0F0_F0F0_F0F0_F0F0,
        0xFF00_FF00_FF00_FF00,
        0xFFFF_0000_FFFF_0000,
        0xFFFF_FFFF_0000_0000,
    ];
    if k < 6 {
        LOW[k]
    } else if block >> (k - 6) & 1 == 1 {
        u64::MAX
    } else {
        0
    }
}

/// What the implementation does with one gold register bit.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// A flop of its own, complemented or not.
    Flop(bool),
    /// No flop: the bit is read as this value of another bit, or as a constant.
    Is(usize, bool),
    Constant(bool),
}

/// The register of the top behind gold bit `k`, when its name says so.
fn gold_reg(m: &Model, s: &Step, k: usize) -> Option<Reg> {
    if m.modules.len() > 1 {
        return None;
    }
    m.modules[0].regs.get(s.gold[k].bit.reg as usize).cloned()
}

/// The states of the flops that a run has after `steps` steps from any state with the reset active: the
/// next value of each flop is a table over the inputs and the state. The oracle does not rest on it.
fn after_reset(
    next: &[Vec<bool>],
    inputs: usize,
    rst: Option<(usize, bool)>,
    steps: u32,
) -> Vec<bool> {
    let count = 1usize << next.len();
    let step = |s: usize, i: usize| {
        let at = |t: &Vec<bool>| usize::from(t[s << inputs | i]);
        next.iter().zip(0..).map(|(t, k)| at(t) << k).sum::<usize>()
    };
    let mut now = vec![true; count];
    for t in 0..steps as usize + count {
        // After the phase the states add up.
        let phase = t < steps as usize;
        let mut to = if phase {
            vec![false; count]
        } else {
            now.clone()
        };
        for s in (0..count).filter(|s| now[*s]) {
            for i in 0..1 << inputs {
                if phase && rst.is_some_and(|(k, high)| (i >> k & 1 == 1) != high) {
                    continue;
                }
                to[step(s, i)] = true;
            }
        }
        now = to;
    }
    now
}

/// Facts about the register bits `flops` of the top of gold, from the states `reached` of the flops,
/// which are complemented where `kept` says so. Some of them are false.
fn facts(r: &mut R, s: &Step, (flops, kept): (&[usize], &[Kept]), reached: &[bool]) -> Facts {
    let of_top = |k: &usize| s.gold_origins[s.gold[*k].bit.reg as usize].0 == ModuleId(0);
    let top: Vec<usize> = (0..flops.len()).filter(|k| of_top(&flops[*k])).collect();
    let mut out = Vec::new();
    for all in [true, false, false] {
        let group = top.iter().copied().filter(|_| all || r.pct(60));
        let group: Vec<usize> = group.collect();
        if group.is_empty() || (all && r.pct(30)) {
            continue;
        }
        let of = |state: usize| -> usize {
            let bit = |k: &usize| (state >> k & 1 == 1) != (kept[flops[*k]] == Kept::Flop(true));
            let bits = group.iter().zip(0..);
            bits.map(|(k, at)| usize::from(bit(k)) << at).sum()
        };
        let states = (0..reached.len()).filter(|x| reached[*x]);
        let mut values: BTreeSet<usize> = states.map(of).collect();
        if r.pct(20) {
            let v = r.below(1 << group.len());
            if !values.remove(&v) {
                values.insert(v);
            }
        }
        let inverted = r.pct(20);
        let bits = group.iter().map(|k| {
            let bit = s.gold[flops[*k]].bit;
            RegLit {
                reg: s.gold_origins[bit.reg as usize].1,
                bit: bit.bit,
                inverted,
            }
        });
        let value = |v: &usize| {
            let bit = |k: usize| {
                if (v >> k & 1 == 1) == inverted {
                    Bit4::Zero
                } else {
                    Bit4::One
                }
            };
            Bits4::new((0..group.len()).map(bit).collect())
        };
        out.push(Fact {
            kind: FactKind::Enum,
            source: format!("fact {}", out.len()),
            bits: bits.collect(),
            allowed: values.iter().map(value).collect(),
        });
    }
    Facts {
        modules: vec![out],
        ..Facts::default()
    }
}

/// The implementation of gold by truth tables over the inputs, the cell output and the flops, and the
/// entry of a flop that is a copy of another one: each table reads one of the two. With `rare`, the
/// steps of the reset phase and the level of the reset, the tables have other values where the reset is
/// inactive for the states that no run has after it, and there are facts about them.
fn implement(
    r: &mut R,
    m: &Model,
    s: &Step,
    rare: Option<(u32, bool)>,
    mut seeded: Option<&mut Errors>,
) -> Option<(Model, Option<Fault>, Facts)> {
    let bits = s.gold.len();
    let edges: Vec<u32> = s.ticks.iter().map(|t| t.input.var()).collect();
    let inputs: Vec<(String, u32)> = s
        .aig
        .inputs()
        .filter(|(n, v)| *v <= s.gold_end && !n.starts_with("undefined") && !edges.contains(v))
        .filter(|(n, _)| !is_unread(n))
        .map(|(n, v)| (n.to_owned(), v))
        .collect();
    if bits + inputs.len() > if seeded.is_some() { 7 } else { 10 } {
        return None;
    }
    let mut kept: Vec<Kept> = Vec::new();
    for k in 0..bits {
        let before = (0..k).rev().find(|j| matches!(kept[*j], Kept::Flop(_)));
        // With facts most registers are kept, so that not nearly every netlist is wrong.
        let way = r.below(100);
        let way = if rare.is_some() { way * 4 } else { way };
        let merged = |j: usize| {
            let on = |k: usize| s.gold_ticks.get(k);
            on(j) != on(k)
        };
        if let (Some(e), 0..10, Some(j)) = (&mut seeded, way, before)
            && merged(j)
        {
            e.what.insert("merged");
        }
        kept.push(match (way, before) {
            (0..10, Some(j)) => Kept::Is(j, r.pct(20)),
            (10..18, _) => Kept::Constant(r.pct(50)),
            (18..30, _) => Kept::Flop(true),
            _ => Kept::Flop(false),
        });
    }
    let flops: Vec<usize> = (0..bits)
        .filter(|k| matches!(kept[*k], Kept::Flop(_)))
        .collect();
    let n = inputs.len() + flops.len();
    // Every function of gold for every state that the kept flops give.
    let roots: Vec<(Lit, Lit)> = s
        .compares
        .iter()
        .map(|c| (c.gold, c.undefined))
        .chain(s.gold.iter().map(|g| (g.next, g.undefined)))
        .collect();
    let read = cone_of(&s.aig, roots.iter().flat_map(|r| [r.0, r.1]));
    let mut unread = s.aig.inputs().filter(|i| is_unread(i.0));
    assert!(unread.all(|i| !read.contains(&i.1)));
    let size = 1usize << n;
    let style = r.below(4);
    let mut tables = vec![vec![false; size]; roots.len()];
    let mut undef = tables.clone();
    let xsrc = r.pct(15);
    for block in 0..size.div_ceil(64) {
        let flop = |k: usize| {
            let at = flops.iter().position(|f| *f == k).unwrap();
            pattern(inputs.len() + at, block)
        };
        let not = |x: u64, c: bool| if c { !x } else { x };
        let v = sweep(&s.aig, &mut |v| {
            if let Some(k) = s.gold.iter().position(|g| g.latch.var() == v) {
                return match kept[k] {
                    Kept::Flop(c) => not(flop(k), c),
                    Kept::Is(j, c) => match kept[j] {
                        Kept::Flop(d) => not(flop(j), c != d),
                        _ => 0,
                    },
                    Kept::Constant(c) => not(0, c),
                };
            }
            // The tables are about a step with an edge of every clock.
            if edges.contains(&v) {
                return u64::MAX;
            }
            let at = inputs.iter().position(|i| i.1 == v);
            at.map_or(0, |k| pattern(k, block))
        });
        for ((t, un), (value, undefined)) in tables.iter_mut().zip(&mut undef).zip(&roots) {
            let (x, u) = (word(&v, *value), word(&v, *undefined));
            for lane in 0..64.min(size - block * 64) {
                un[block * 64 + lane] = u >> lane & 1 == 1;
                t[block * 64 + lane] = match (u >> lane & 1 == 1, style) {
                    (true, 0) => false,
                    (true, 1) => true,
                    (true, _) => r.pct(50),
                    _ => x >> lane & 1 == 1,
                };
            }
        }
    }
    let mut said = Facts::default();
    if let Some((steps, high)) = rare {
        let of = |k: &usize| -> Vec<bool> {
            let flip = matches!(kept[*k], Kept::Flop(true));
            let t = &tables[s.compares.len() + k];
            t.iter().map(|x| *x != flip).collect()
        };
        let next: Vec<Vec<bool>> = flops.iter().map(of).collect();
        let rst = inputs.iter().position(|i| i.0 == "rst").map(|k| (k, high));
        let reached = after_reset(&next, inputs.len(), rst, steps);
        said = facts(r, s, (&flops, &kept), &reached);
        let most = [0, 30, 50][r.below(3)];
        for t in &mut tables {
            for (x, at) in t.iter_mut().zip(0..) {
                // The reset takes every state to one of them, so it stays as it is.
                let resets = rst.is_some_and(|(k, high)| (at >> k & 1 == 1) == high);
                if !resets && !reached[at >> inputs.len()] && r.pct(most) {
                    *x ^= true;
                }
            }
        }
    }
    let errors = [0, 0, 0, 1, 1, 2][r.below(6)];
    let few = (rare.is_some() || seeded.is_some()) && r.pct(70);
    for _ in 0..if few { 0 } else { errors } {
        let t = r.below(tables.len());
        let at = r.below(size);
        tables[t][at] ^= true;
        if let Some(e) = &mut seeded {
            e.what.insert("table");
        }
    }

    let mut b = B::new("top");
    let clk = b.input("clk", 1);
    let second = seeded.is_some().then(|| b.input(PORTS[1], 1));
    let ports = [clk, second.unwrap_or(clk)];
    let top = &m.modules[0];
    let mut index = Vec::new();
    let mut of_name: BTreeMap<String, SigId> = BTreeMap::new();
    let is_clock = |p: &&Port| PORTS.contains(&p.name.to_string().as_str());
    for p in { top.ports.iter() }.filter(|p| p.dir == Dir::In && !is_clock(p)) {
        let w = top.sigs[p.sig.index()].width;
        let name = p.name.to_string();
        let whole = b.input(&name, w);
        for lo in 0..w {
            let bit = b.node(Op::Slice { lo, width: 1 }, &[whole], 1);
            let n = if w == 1 {
                name.clone()
            } else {
                format!("{name}[{lo}]")
            };
            of_name.insert(n, bit);
        }
    }
    let cell_os: Vec<SigId> = s.boxes.iter().map(|_| b.sig(1)).collect();
    for (x, o) in s.boxes.iter().zip(&cell_os) {
        of_name.insert(format!("{}.o", x.inst), *o);
    }
    let blind = r.pct(50);
    for (name, _) in &inputs {
        index.push(*of_name.get(name)?);
    }
    let qs: Vec<SigId> = flops.iter().map(|_| b.sig(1)).collect();
    index.extend(&qs);
    // A copy of a flop, or its complement, and what the tables read in place of the flop.
    let copy = (!flops.is_empty() && r.pct(25)).then(|| (r.below(flops.len()), r.pct(40)));
    let copy = copy.map(|(k, not)| {
        let q = b.sig(1);
        let read = if not { b.node(Op::Not, &[q], 1) } else { q };
        (k, not, q, read)
    });
    let turn = std::cell::Cell::new(r.next());
    // The input of a cell reads its output as 0: the cell may be combinational.
    let table = |b: &mut B, t: &[bool], flip: bool, pin: Option<usize>| {
        let one = |x: &bool| if *x == flip { Bit4::Zero } else { Bit4::One };
        let c = b.konst(Bits4::new(t.iter().map(one).collect()));
        let zero = b.bit(Bit4::Zero);
        turn.set(turn.get().rotate_right(1));
        let of = |s: &SigId| match (pin, copy) {
            (Some(p), _) if cell_os[p] == *s || (blind && cell_os.contains(s)) => zero,
            (_, Some((k, _, _, read))) if qs[k] == *s && turn.get() & 1 == 1 => read,
            _ => *s,
        };
        let msb: Vec<SigId> = index.iter().rev().map(of).collect();
        let i = b.node(Op::Concat, &msb, n as u32);
        let base = Base::Up;
        b.node(Op::DynSlice { width: 1, base }, &[c, i], 1)
    };
    // The names of the flops, sometimes with two of them swapped or one unknown.
    let name_of = |k: usize| {
        let l = s.gold[k].latch.var();
        let id = s.aig.latches().iter().position(|x| x.var == l).unwrap();
        s.names
            .iter()
            .find(|x| x.0.index() == id)
            .unwrap()
            .2
            .to_owned()
    };
    let mut names: Vec<String> = flops.iter().map(|k| name_of(*k)).collect();
    if names.len() > 1 && r.pct(5) {
        names.swap(0, 1);
    }
    for name in &mut names {
        if r.pct(8) {
            name.insert_str(0, "other_");
        }
    }
    for ((k, q), name) in flops.iter().zip(&qs).zip(&names) {
        let flip = matches!(kept[*k], Kept::Flop(true));
        let t = s.compares.len() + k;
        let mut d = table(&mut b, &tables[t], flip, None);
        if xsrc && r.pct(40) {
            let u = table(&mut b, &undef[t], false, None);
            let x = b.bit(Bit4::X);
            d = b.node(MUX, &[u, x, d], 1);
        }
        let g = gold_reg(m, s, *k);
        let bitno = s.gold[*k].bit.bit as usize;
        let inv = |x: Bit4| match x {
            Bit4::Zero if flip => Bit4::One,
            Bit4::One if flip => Bit4::Zero,
            x => x,
        };
        let mut asy = None;
        if let Some((_, l, _)) = g.as_ref().and_then(|g| g.async_rst.as_ref())
            && r.pct(if seeded.is_some() { 85 } else { 50 })
            && (rare.is_none() || r.pct(10))
        {
            let v = b.bit([Bit4::Zero, Bit4::One][r.below(2)]);
            asy = Some((*of_name.get("rst").unwrap(), *l, v));
        }
        let init = g
            .as_ref()
            .and_then(|g| g.init.as_ref())
            .filter(|_| r.pct(60))
            .map(|i| Bits4::new(vec![inv(i.bits()[bitno])]));
        let init = if r.pct(4) {
            Some(constant(r, 1, 0))
        } else {
            init.filter(Bits4::is_two_valued)
        };
        if let Some(e) = &mut seeded
            && asy.is_none()
            && g.as_ref().is_some_and(|g| g.async_rst.is_some())
        {
            e.what.insert("reset");
        }
        // The edge, and a gate that is off only where the flop holds, sometimes both wrong.
        let (mut on, mut edge) = (clk, Edge::Pos);
        if let Some(e) = &mut seeded {
            let at = s.gold_ticks.get(*k).map_or(0, |e| *e as usize);
            let of = s.clocks.events.get(at);
            let mut port = of.map_or(0, |e| PORTS.iter().position(|p| *p == e.port).unwrap());
            edge = of.map_or(Edge::Pos, |e| e.edge);
            let gates = edge == Edge::Pos && r.pct(20);
            if r.pct(7) {
                port = 1 - port;
                e.what.insert(if gates { "gate" } else { "clock" });
            } else if !gates && r.pct(5) {
                edge = if edge == Edge::Pos {
                    Edge::Neg
                } else {
                    Edge::Pos
                };
                e.what.insert("edge");
            }
            on = ports[port];
            if gates {
                e.gate = true;
                let own = inputs.len() + flops.iter().position(|f| f == k).unwrap();
                let moves: Vec<bool> = { tables[t].iter().enumerate() }
                    .map(|(at, x)| (*x != flip) != (at >> own & 1 == 1) || r.pct(50))
                    .collect();
                let en = table(&mut b, &moves, false, None);
                let te = b.bit(Bit4::Zero);
                let gclk = b.sig(1);
                b.0.clock_gates.push(ClockGate {
                    clk: on,
                    en,
                    te,
                    gclk,
                });
                on = gclk;
            }
        }
        let reg = b.reg(name, on, d, *q);
        (reg.async_rst, reg.init, reg.edge) = (asy, init.clone(), edge);
        let Some((of, not, copied, _)) = copy.filter(|c| qs[c.0] == *q) else {
            continue;
        };
        debug_assert_eq!(flops[of], *k);
        // The copy has a next value of its own, and the same reset. Its start is its own too, so the two
        // are equal after a step only, or never when the register holds.
        let mut d = table(&mut b, &tables[t], flip, None);
        if not {
            d = b.node(Op::Not, &[d], 1);
        }
        let asy = asy.map(|(rst, l, v)| {
            let v = if not { b.node(Op::Not, &[v], 1) } else { v };
            (rst, l, v)
        });
        let same = r.pct(70);
        let reg = b.reg("copy", on, d, copied);
        (reg.async_rst, reg.edge) = (asy, edge);
        let init = init.filter(|_| same && !not);
        reg.init = init;
    }
    let entry = copy.map(|(k, inverted, ..)| Fault::Flop {
        flop: "copy".to_owned(),
        other: Some(names[k].clone()),
        inverted,
    });
    let mut at = 0;
    for p in top.ports.iter().filter(|p| p.dir == Dir::Out) {
        let w = top.sigs[p.sig.index()].width as usize;
        let name = p.name.to_string();
        if name == SHOWN {
            let en = table(&mut b, &tables[at], false, None);
            let y = like(&mut b, ports, m, p.sig, en, seeded.as_deref_mut());
            b.output(&name, y);
            at += 1;
            continue;
        }
        if s.compares[at].bit.strip_suffix(".en").is_some() {
            let en = table(&mut b, &tables[at], false, None);
            let d = table(&mut b, &tables[at + 1], false, None);
            let net = b.node(Op::Tristate { en, d }, &[], 1);
            b.output(&name, net);
            at += 2;
        } else {
            let mut bits: Vec<SigId> = (0..w)
                .map(|k| {
                    let d = table(&mut b, &tables[at + k], false, None);
                    if !(xsrc && r.pct(40)) {
                        return d;
                    }
                    let u = table(&mut b, &undef[at + k], false, None);
                    let x = b.bit(Bit4::X);
                    b.node(MUX, &[u, x, d], 1)
                })
                .collect();
            bits.reverse();
            let y = b.node(Op::Concat, &bits, w as u32);
            b.output(&name, y);
            at += w;
        }
    }
    // The enables of the clock pins come before the inputs of the cells.
    let enables = s.compares.iter().filter(|c| is_clock_pin(&c.port)).count();
    for (p, o) in cell_os.iter().enumerate() {
        let i = table(&mut b, &tables[at + enables + p], false, Some(p));
        b.cell_named(&s.boxes[p].inst, i, *o, false);
        let gold = top.insts.iter().find_map(|i| match &i.target {
            InstTarget::Cell(c) if i.name == net_inst_name(&s.boxes[p].inst).unwrap() => {
                Some(c.clone())
            }
            _ => None,
        });
        let gold = gold?;
        if !gold.clock_pins.is_empty() {
            let conns = top
                .insts
                .iter()
                .filter(|i| matches!(&i.target, InstTarget::Cell(_)));
            let mine = conns
                .filter(|i| i.name == net_inst_name(&s.boxes[p].inst).unwrap())
                .flat_map(|i| &i.conns)
                .find(|c| c.port == "ck")
                .unwrap();
            let way = root(m, mine.sig);
            let mut port = way.port;
            let name = format!("inst:{}.ck", s.boxes[p].inst);
            let own = s.compares.iter().position(|c| c.port == name);
            let en = own.map(|k| table(&mut b, &tables[k], false, None));
            if r.pct(4) {
                port = 1 - port;
                if let Some(e) = &mut seeded {
                    e.pin = true;
                }
            }
            let is_wired = seeded.as_ref().is_some_and(|e| e.wire.is_some());
            let on = if is_wired {
                let one = b.bit(Bit4::One);
                let ports = if port == way.port {
                    ports
                } else {
                    [ports[1], ports[0]]
                };
                let en = en.unwrap_or(one);
                like(&mut b, ports, m, mine.sig, en, seeded.as_deref_mut())
            } else {
                ports[port]
            };
            b.0.insts.last_mut().unwrap().conns.push(Conn {
                port: "ck".to_owned(),
                dir: Dir::In,
                sig: on,
            });
        }
        b.0.insts.last_mut().unwrap().target = InstTarget::Cell(gold);
    }
    if r.pct(30) {
        // An output of impl only.
        let k = r.below(tables.len());
        let y = table(&mut b, &tables[k], false, None);
        b.output("so", y);
    }
    Some((model(vec![b.0]), entry, said))
}

/// Whether a compared bit of the pin `port` is the enable of the clock pin `ck` of a cell.
pub fn is_clock_pin(port: &str) -> bool {
    port.rsplit_once('.').is_some_and(|(_, pin)| pin == "ck")
}

/// The clock of the netlist for one of gold at a pin or a port: `clk` of the top `m`, from `ports` in place of its
/// ports. A gate has the enable `en`, and a clock without one sometimes has a gate that is always open.
fn like(
    b: &mut B,
    ports: [SigId; 2],
    m: &Model,
    clk: SigId,
    en: SigId,
    errors: Option<&mut Errors>,
) -> SigId {
    let way = root(m, clk);
    let mut errors = errors;
    let wire = errors.as_mut().and_then(|e| e.wire.as_mut());
    let (more, wrong) = wire.map_or((false, false), |w| (w.pct(20), w.pct(4)));
    let is_gated = !way.gates.is_empty();
    let mut on = ports[way.port];
    let mut falls = false;
    if is_gated || more {
        let gate_falls = if is_gated { way.gate_falls } else { way.falls };
        if gate_falls {
            on = b.node(Op::Not, &[on], 1);
            falls = true;
        }
        let te = b.bit(Bit4::Zero);
        let gclk = b.sig(1);
        let clk = on;
        b.0.clock_gates.push(ClockGate { clk, en, te, gclk });
        on = gclk;
    }
    if let Some(e) = errors.filter(|_| wrong) {
        e.pin = true;
        falls = !falls;
    }
    if falls == way.falls {
        on
    } else {
        b.node(Op::Not, &[on], 1)
    }
}

/// The seeded errors of a netlist with several clocks.
#[derive(Default)]
pub struct Errors {
    /// What is wrong, not always with a difference: a register on another `clock` or `edge`, a `gate` on another
    /// clock, no asynchronous `reset`, another value in a `table`, or a pair of registers of two clocks
    /// that is `merged`.
    pub what: BTreeSet<&'static str>,
    /// Whether the clock pin of a cell is on the other port.
    pub pin: bool,
    /// Whether the netlist has a clock gate.
    pub gate: bool,
    /// The draws of the clocks at pins and ports, for a case with such ones.
    pub wire: Option<R>,
}

/// The variables of the logic that `roots` read, and of what the latches there read.
fn cone_of(aig: &Aig, roots: impl Iterator<Item = Lit>) -> BTreeSet<u32> {
    let mut stack: Vec<u32> = roots.map(Lit::var).collect();
    let mut seen = BTreeSet::new();
    while let Some(v) = stack.pop() {
        if !seen.insert(v) {
            continue;
        }
        match aig.node(v) {
            Some(ANode::And(a, b)) => stack.extend([a.var(), b.var()]),
            Some(ANode::Latch(id)) => stack.push(aig.latches()[id.index()].next.var()),
            _ => {}
        }
    }
    seen
}

/// Whether an input is a bit of a sum of gold that nothing reads.
fn is_unread(name: &str) -> bool {
    name.starts_with("unread_")
}

/// The inputs of `aig` that a run chooses, by name and variable: all but the bits of a sum of gold that
/// nothing reads. No function reads one of these, so they have no part in the exact answer.
pub fn run_inputs(aig: &Aig) -> Vec<(String, u32)> {
    let bads = aig.bads().iter().map(|b| b.1);
    let read = cone_of(aig, bads.chain(aig.latches().iter().map(|l| l.next)));
    let (unread, rest): (Vec<_>, Vec<_>) = aig.inputs().partition(|i| is_unread(i.0));
    assert!(unread.iter().all(|i| !read.contains(&i.1)), "{unread:?}");
    rest.into_iter().map(|(n, v)| (n.to_owned(), v)).collect()
}

/// Which bads of `aig` some run from a start reaches.
pub fn reachable(aig: &Aig) -> Vec<bool> {
    let latches = aig.latches();
    let at: BTreeMap<u32, usize> = latches.iter().map(|l| l.var).zip(0..).collect();
    let inputs = run_inputs(aig).into_iter().map(|i| i.1);
    let inputs: BTreeMap<u32, usize> = inputs.zip(0..).collect();
    let free: Vec<usize> = (0..latches.len())
        .filter(|k| latches[*k].init == Init::Free)
        .collect();
    let base: u64 = latches
        .iter()
        .enumerate()
        .filter(|(_, l)| l.init == Init::One)
        .map(|(k, _)| 1u64 << k)
        .sum();
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    let mut stack = Vec::new();
    for s in 0..1u64 << free.len() {
        let state = free
            .iter()
            .enumerate()
            .fold(base, |a, (i, k)| a | (s >> i & 1) << k);
        if seen.insert(state) {
            stack.push(state);
        }
    }
    let lanes = 1usize << inputs.len();
    let mask = if lanes >= 64 {
        u64::MAX
    } else {
        (1 << lanes) - 1
    };
    let mut bad = vec![false; aig.bads().len()];
    while let Some(state) = stack.pop() {
        for block in 0..lanes.div_ceil(64) {
            let v = sweep(aig, &mut |k| match at.get(&k) {
                Some(l) if state >> l & 1 == 1 => u64::MAX,
                Some(_) => 0,
                None => inputs.get(&k).map_or(0, |i| pattern(*i, block)),
            });
            for (b, (_, l)) in bad.iter_mut().zip(aig.bads()) {
                *b |= word(&v, *l) & mask != 0;
            }
            let next: Vec<u64> = latches.iter().map(|l| word(&v, l.next)).collect();
            for lane in 0..lanes.min(64) {
                let to = next
                    .iter()
                    .enumerate()
                    .fold(0, |a, (k, w)| a | (w >> lane & 1) << k);
                if seen.insert(to) {
                    stack.push(to);
                }
            }
        }
    }
    bad
}

/// What the runs were.
#[derive(Default, Debug)]
pub struct Count {
    pub spoiled: u32,
    /// The accepted certificates with a claim about the reset phase, and with several clocks those in
    /// which a register waits for an edge.
    pub in_phase: u32,
    pub waits: u32,
    /// The runs with a proved claim that rests on a chosen value: about one step, in the reset phase,
    /// in a design with a cell, and in one with a reachable difference.
    pub chosen: u32,
    chosen_reset: u32,
    chosen_cell: u32,
    chosen_differ: u32,
    /// The certificates with a spoiled choice.
    spoiled_choice: u32,
    refused: u32,
    pub decided: u32,
    /// The decided modules with the sums of a check of a netlist and with those of one against the Word IR,
    /// and those where the two give other logic.
    sums: [u32; 2],
    sums_differ: [u32; 2],
    /// Those with full sums that the other setting refuses ([`other_answer`]).
    sums_refused: u32,
    pub all_proved: u32,
    some_proved: u32,
    /// Bits that are not proved and that the miter shows a difference for.
    pub differ: u32,
    /// The runs that show a difference on the miter, those that show none there, those that differ for every
    /// start and value, and the modules with a reachable difference at a bit that no run shows.
    replayed: u32,
    excused: u32,
    sure: u32,
    not_shown: u32,
    never: u32,
    with_cell: u32,
    with_cell_proved: u32,
    pub asked_base: u32,
    sub_module: u32,
    impl_loop: u32,
    faulty: u32,
    faulty_proved: u32,
    two_cells: u32,
    /// With a proved bit that a run defines, or that none defines, and that the check leaves open.
    open_defined: u32,
    open_never: u32,
    /// With a bit that only the search defines.
    searched: u32,
    free_inputs: u32,
    /// With a proved bit and a constant start that the map chose, and those of them where another start
    /// of gold shows a difference at such a bit.
    fixed_start: u32,
    fixed_start_needed: u32,
    /// With a flop of the netlist that has an entry, all bits proved and a claim that reads the flop.
    pub flop_entry: u32,
    /// With a flop whose claim the engine does not make, and those of them where it proves all others
    /// and the checker refuses.
    silent: u32,
    silent_refused: u32,
    /// With a claim on a chosen value and a claim about a flop, both proved.
    flop_chosen: u32,
    /// Those of `flop_chosen` with claims in the reset phase.
    flop_chosen_reset: u32,
    /// The certificates with an error in which a value reads a flop with an entry.
    choice_reads_entry: u32,
    no_reset: u32,
    /// With facts of the RTL, and with one that the engine took for false.
    with_facts: u32,
    false_facts: u32,
    /// With all bits proved and a claim that rests on a fact, and those where not all are without it.
    pub on_facts: u32,
    on_facts_needed: u32,
    /// Those of `on_facts` with a claim of a fact in the reset phase, with a claim about a flop, with one on
    /// a chosen value, with both, with a cell.
    on_facts_reset: u32,
    on_facts_flop: u32,
    on_facts_chosen: u32,
    on_facts_both: u32,
    on_facts_cell: u32,
    /// Those of `on_facts` where the engine asks for facts after the chosen values, and those of them where
    /// it proves a point for chosen values twice.
    on_facts_late: u32,
    on_facts_again: u32,
    /// With a claim on a fact beside a bit that is not proved, and with a reachable difference.
    on_facts_partly: u32,
    on_facts_differ: u32,
    /// The certificates with an error in the facts, and those that are accepted.
    spoiled_facts: u32,
    spoiled_facts_accepted: u32,
    /// With facts that the engine did not prove, and those of them where it proves all others and the
    /// checker refuses.
    silent_facts: u32,
    silent_facts_refused: u32,
    /// Without a reachable difference, and not proved, with a true fact about all flops.
    open_with_facts: u32,
}

/// For each compared bit whether it reads, through the register bits that have a claim, an output
/// of a library cell with an input that is not proved.
fn reads_open_cell(s: &Step, found: &Found) -> Vec<bool> {
    let open: BTreeSet<u32> = s
        .boxes
        .iter()
        .filter(|b| b.inputs.iter().any(|k| !found.proved[*k]))
        .flat_map(|b| b.outputs.iter().map(|l| l.var()))
        .collect();
    let through: BTreeMap<u32, [Lit; 2]> = s
        .gold
        .iter()
        .filter(|g| {
            let id = s.aig.latches().iter().position(|l| l.var == g.latch.var());
            let name = s.names.iter().find(|n| Some(n.0.index()) == id).unwrap().2;
            found.table.contains(&format!("register\tgold.{name}\t"))
        })
        .map(|g| (g.latch.var(), [g.next, g.undefined]))
        .collect();
    let reads = |c: &fc_equiv::model::step::Compare| {
        let mut stack: Vec<u32> = [c.gold, c.undefined, c.imp].map(Lit::var).to_vec();
        let mut seen = BTreeSet::new();
        while let Some(v) = stack.pop() {
            if open.contains(&v) {
                return true;
            }
            if !seen.insert(v) {
                continue;
            }
            if let Some(fc_equiv::aig::aig::Node::And(a, b)) = s.aig.node(v) {
                stack.extend([a.var(), b.var()]);
            }
            stack.extend(through.get(&v).into_iter().flatten().map(|l| l.var()));
        }
        false
    };
    s.compares.iter().map(reads).collect()
}

/// Sometimes wrong entries of the register map.
fn faults(
    r: &mut R,
    (g, i): (&Model, &Model),
    sp: &MiterSpec,
    rules: Rules,
    few: bool,
) -> Vec<Fault> {
    if r.pct(60) || few && r.pct(60) {
        return vec![];
    }
    let s = one_step(g, i, sp, &rules, &BTreeSet::new()).unwrap();
    let name = |l: Lit| {
        let id = s
            .aig
            .latches()
            .iter()
            .position(|x| x.var == l.var())
            .unwrap();
        s.names
            .iter()
            .find(|x| x.0.index() == id)
            .unwrap()
            .2
            .to_owned()
    };
    (0..=r.below(3))
        .filter_map(|_| {
            if s.gold.is_empty() {
                return None;
            }
            let gold = name(s.gold[r.below(s.gold.len())].latch);
            Some(match r.below(12) {
                0 => Fault::NoEntry { gold },
                10 | 11 if !s.imp.is_empty() => Fault::Flop {
                    flop: name(s.imp[r.below(s.imp.len())]),
                    other: (r.pct(80)).then(|| name(s.imp[r.below(s.imp.len())])),
                    inverted: r.pct(40),
                },
                1..=3 => Fault::Constant {
                    gold,
                    value: r.pct(50),
                },
                _ => {
                    if s.imp.is_empty() {
                        return None;
                    }
                    Fault::Entry {
                        gold,
                        flop: name(s.imp[r.below(s.imp.len())]),
                        inverted: r.pct(40),
                    }
                }
            })
        })
        .collect()
}

/// The starts of the gold register bits without an initial value that a map chooses.
#[derive(Clone, PartialEq, Default)]
pub struct Starts {
    /// Those that are the start of a flop.
    pub pairs: Vec<StartPair>,
    /// Those that are a constant.
    pub fixed: BTreeMap<RegBitRef, bool>,
}

impl Starts {
    /// The starts that the rule "paired start" gives with the map of a certificate.
    pub fn of(cert: &Certificate, s: &Step) -> Starts {
        let mut out = Starts::default();
        for (g, e) in s.gold.iter().zip(&cert.map).filter(|(g, _)| !g.has_init) {
            match *e {
                None => {}
                Some(Entry::Constant(one)) => _ = out.fixed.insert(g.bit, one),
                Some(Entry::Latch(l, inverted)) => match s.aig.latches()[l as usize].init {
                    Init::Free => out.pairs.push(StartPair {
                        gold: g.bit,
                        imp: s.imp_bits[l as usize - s.gold.len()],
                        inverted,
                    }),
                    known => _ = out.fixed.insert(g.bit, (known == Init::One) != inverted),
                },
            }
        }
        out
    }

    /// The miter from these starts.
    pub fn miter(&self, g: &Model, imp: &Model, spec: &MiterSpec, rules: Rules) -> Miter {
        let m = self.try_miter(g, imp, spec, rules);
        m.unwrap_or_else(|d| panic!("{d:?}"))
    }

    fn try_miter(
        &self,
        g: &Model,
        imp: &Model,
        spec: &MiterSpec,
        rules: Rules,
    ) -> Result<Miter, Vec<Diagnostic>> {
        let mut spec = spec.clone();
        spec.start_pairs.clone_from(&self.pairs);
        let mut m = build(g, imp, &spec, &rules)?;
        let cover = cover(g, imp, &spec, &rules)?;
        let of = |bit: &RegBitRef| {
            let mut all = m.reg_bits.iter();
            all.find(|b| *b.1 == (Side::Gold, *bit)).unwrap().0.var()
        };
        let model = self.fixed.iter().map(|(bit, x)| (of(bit), *x)).collect();
        let covers = self.fixed.iter();
        let covers = covers.map(|(bit, x)| (cover.free_starts[bit].var(), *x));
        m.cover = with_starts(&cover.aig, &covers.collect());
        m.model = with_starts(&m.model, &model);
        Ok(m)
    }
}

/// `aig` with other starts for some latches, by variable.
fn with_starts(aig: &Aig, starts: &BTreeMap<u32, bool>) -> Aig {
    let mut b = Aig::builder();
    let mut ids = Vec::new();
    let names: Vec<&str> = aig.inputs().map(|i| i.0).collect();
    for var in 1..=aig.num_vars() {
        match aig.node(var).unwrap() {
            ANode::Input(k) => _ = b.input(names[k]),
            ANode::Latch(id) => {
                let l = &aig.latches()[id.index()];
                let init = match starts.get(&var) {
                    Some(false) => Init::Zero,
                    Some(true) => Init::One,
                    None => l.init,
                };
                assert!(init == l.init || l.init == Init::Free);
                ids.push(b.latch(l.name.clone(), init));
            }
            ANode::And(x, y) => _ = b.and(x, y),
        }
    }
    for (id, l) in ids.iter().zip(aig.latches()) {
        b.set_next(*id, l.next);
    }
    for (n, l) in aig.bads() {
        b.bad(n.clone(), *l);
    }
    b.finish().unwrap()
}

/// Certificates with seeded errors, for all bits. One that the checker accepts has to be right by
/// the exact answer.
fn spoiled(
    r: &mut R,
    found: &Found,
    (g, imp, sp, rules, facts): Models<'_>,
    (starts, bad): (&Starts, &[bool]),
    (seed, n): (u64, &mut Count),
) {
    let all = vec![true; bad.len()];
    let both = one_step(g, imp, sp, rules, &BTreeSet::new()).unwrap();
    for _ in 0..2 {
        let mut cert = found.files.certificate.clone();
        let mut what = Vec::new();
        for _ in 0..=r.below(2) {
            what.extend(crate::spoil::spoil(&mut |n| r.below(n), &mut cert));
        }
        if !facts.modules.is_empty() && r.pct(20) {
            let new = crate::spoil::random_fact(&mut |n| r.below(n), &cert);
            what.push(format!("{new:?} is new"));
            cert.facts.push(new);
        }
        if what.is_empty() || cert == found.files.certificate {
            continue;
        }
        n.spoiled += 1;
        n.spoiled_choice += u32::from(cert.choices != found.files.certificate.choices);
        let is_entry =
            |l: &Name| matches!(l, Name::State(j) if cert.flops.iter().any(|f| f.0 == *j));
        let reads_entry = cert.choices.leaves.iter().any(is_entry);
        n.choice_reads_entry += u32::from(reads_entry);
        let in_facts = u32::from(cert.facts != found.files.certificate.facts);
        n.spoiled_facts += in_facts;
        if found.files.check(&cert, &all).is_err() {
            n.refused += 1;
            continue;
        }
        n.spoiled_facts_accepted += in_facts;
        assert!(
            !reads_entry,
            "seed {seed}: accepted with {what:?}, and a chosen value reads a flop with an entry"
        );
        let now = Starts::of(&cert, &both);
        let bad = if now == *starts {
            bad.to_vec()
        } else {
            reachable(&now.miter(g, imp, sp, *rules).model)
        };
        assert!(
            !bad.contains(&true),
            "seed {seed}: accepted with {what:?}, and a run from reset shows a difference"
        );
    }
}

/// Certificates of an engine that takes two flops for equal, or one for a constant, and does not say so:
/// the claims about the flops are missing and everything else is proved. One that the checker accepts has
/// to be right by the exact answer.
fn silent(r: &mut R, (g, imp, sp, rules, _): Models<'_>, (seed, n): (u64, &mut Count)) {
    let both = one_step(g, imp, sp, rules, &BTreeSet::new()).unwrap();
    let name = |l: Lit| {
        let id = both.aig.latches().iter().position(|x| x.var == l.var());
        let found = both.names.iter().find(|x| Some(x.0.index()) == id);
        found.unwrap().2.to_owned()
    };
    if both.imp.len() < 2 || !r.pct(40) {
        return;
    }
    let (i, k) = (r.below(both.imp.len()), r.below(both.imp.len()));
    if i == k {
        return;
    }
    let faults = [
        Fault::Flop {
            flop: name(both.imp[i]),
            other: r.pct(80).then(|| name(both.imp[k])),
            inverted: r.pct(40),
        },
        Fault::NoFlopPoints,
    ];
    let found = check_models(g, imp, sp, rules, seed, &faults).unwrap();
    n.silent += 1;
    let all = vec![true; found.proved.len()];
    let cert = &found.files.certificate;
    if found.files.check(cert, &all).is_err() {
        n.silent_refused += u32::from(!found.proved.contains(&false));
        return;
    }
    let m = Starts::of(cert, &both).miter(g, imp, sp, *rules);
    assert!(
        !reachable(&m.model).contains(&true),
        "seed {seed}: accepted with {faults:?}, and a run from reset shows a difference"
    );
}

/// The same for an engine that takes every fact of the RTL for true and does not say so.
fn silent_facts(r: &mut R, (g, imp, sp, rules, facts): Models<'_>, (seed, n): (u64, &mut Count)) {
    if facts.modules.is_empty() || r.pct(30) {
        return;
    }
    let mut faults = vec![Fault::NoFactPoints];
    if r.pct(50) {
        faults.push(Fault::OpenForFree);
    }
    let found = check_with((g, imp), sp, rules, seed, (&faults, None, facts)).unwrap();
    let cert = &found.files.certificate;
    if cert.facts.is_empty() {
        return;
    }
    n.silent_facts += 1;
    let all = vec![true; found.proved.len()];
    if found.files.check(cert, &all).is_err() {
        n.silent_facts_refused += u32::from(!found.proved.contains(&false));
        return;
    }
    let both = one_step(g, imp, sp, rules, &BTreeSet::new()).unwrap();
    let m = Starts::of(cert, &both).miter(g, imp, sp, *rules);
    assert!(
        !reachable(&m.model).contains(&true),
        "seed {seed}: accepted with {faults:?}, and a run from reset shows a difference"
    );
}

/// Gold, the netlist, what to compare, the rules and the facts of the RTL.
type Models<'a> = (&'a Model, &'a Model, &'a MiterSpec, &'a Rules, &'a Facts);

/// A random gold, an implementation, what to compare and the seeded errors.
pub struct Case {
    pub gold: Model,
    pub imp: Model,
    pub spec: MiterSpec,
    pub faults: Vec<Fault>,
    /// What the RTL says about its registers, not always the truth.
    pub facts: Facts,
    /// How gold is built: as in a check of a netlist or against the Word IR, by the seed.
    pub rules: Rules,
    /// The step of gold against itself.
    alone: Step,
    /// Gold and the netlist with each clock on a signal of its own, when they have clocks in vectors.
    pub plain: Option<(Model, Model)>,
    rng: R,
}

/// The rules of the case of a seed: those of a check against the Word IR for an even one, and those of a check
/// of a netlist for an odd one.
fn rules_of_seed(seed: u64) -> Rules {
    rules_of(seed.is_multiple_of(2))
}

/// The case of a seed. `None` for models that are refused.
pub fn draw(seed: u64, n: &mut Count) -> Option<Case> {
    let rng = R(seed.wrapping_mul(0x2545_F491_4F6C_DD1D));
    draw_from(rng, rules_of_seed(seed), false, n)
}

/// A case whose gold has a state register and whose netlist can have other values in the states that no
/// run has.
pub fn draw_states(seed: u64, n: &mut Count) -> Option<Case> {
    let rng = R(seed.wrapping_mul(0x9E6C_63D0_876A_3F6B));
    draw_from(rng, rules_of_seed(seed), true, n)
}

fn draw_from(mut rng: R, rules: Rules, state: bool, n: &mut Count) -> Option<Case> {
    let r = &mut rng;
    let g = gold(r, state, false);
    // A loop through the cell, or a net that a node reads, is refused by the model.
    if verify(&g).is_err() {
        return None;
    }
    let mut sp = spec([0, 1, 1, 1, 1, 2, 3, 4][r.below(8)]);
    match r.below(10) {
        0 => sp.resets.clear(),
        1 | 2 => sp.resets[0].1 = Level::Low,
        _ => {}
    }
    if g.modules[0]
        .ports
        .iter()
        .any(|p| p.name.to_string() == "tst")
        && r.pct(70)
    {
        sp.constants = vec![("tst".to_owned(), r.pct(50))];
    }
    let s = one_step(&g, &g, &sp, &rules, &BTreeSet::new()).ok()?;
    let rare = state.then_some((sp.reset_steps, sp.resets.first()?.1 == Level::High));
    let (imp, copied, facts) = implement(r, &g, &s, rare, None)?;
    if verify(&imp).is_err() {
        n.impl_loop += 1;
        return None;
    }
    if imp.modules[0]
        .ports
        .iter()
        .any(|p| p.name.to_string() == "so")
    {
        sp.ignored_outputs = vec!["so".to_owned()];
    }
    let mut faults = faults(r, (&g, &imp), &sp, rules, state);
    faults.extend(copied.filter(|_| r.pct(85)));
    n.faulty += u32::from(!faults.is_empty());
    Some(Case {
        gold: g,
        imp,
        spec: sp,
        faults,
        facts,
        rules,
        alone: s,
        plain: None,
        rng,
    })
}

/// A case with several clocks, and the seeded errors in its netlist.
pub fn draw_clocks(
    seed: u64,
    n: &mut Count,
    count: &mut Seen,
) -> Option<(Case, BTreeSet<&'static str>)> {
    draw_with_clocks(seed, false, n, count)
}

/// As [`draw_clocks`]. With `wired` the clocks go to pins and output ports behind gates and inverters too, and
/// all of them through vectors and inverters.
pub fn draw_with_clocks(
    seed: u64,
    wired: bool,
    n: &mut Count,
    count: &mut Seen,
) -> Option<(Case, BTreeSet<&'static str>)> {
    let mut rng = R(seed.wrapping_mul(0xD6E8_FEB8_6659_FD93));
    let mut wire = wired.then(|| R(seed.wrapping_mul(0xA24B_AED4_963E_E407)));
    let r = &mut rng;
    // In some the first register is a state register, and there are facts about it.
    let state = r.pct(25);
    let mut g = gold(r, state, true);
    spread(r, &mut g);
    if let Some(w) = &mut wire {
        gate_more(w, &mut g);
    }
    if verify(&g).is_err() {
        return None;
    }
    let mut sp = spec([0, 1, 1, 1, 2, 2, 3][r.below(7)]);
    sp.clock = both_ports();
    match r.below(10) {
        0 => sp.resets.clear(),
        1 | 2 => sp.resets[0].1 = Level::Low,
        _ => {}
    }
    let rules = rules_of_seed(seed);
    let s = one_step(&g, &g, &sp, &rules, &BTreeSet::new()).ok()?;
    let mut errors = Errors {
        wire,
        ..Errors::default()
    };
    let rare = state.then_some((sp.reset_steps, sp.resets.first()?.1 == Level::High));
    let (imp, copied, facts) = implement(r, &g, &s, rare, Some(&mut errors))?;
    if verify(&imp).is_err() {
        return None;
    }
    let ports = imp.modules[0].ports.iter();
    if { ports }.any(|p| p.name.to_string() == "so") {
        sp.ignored_outputs = vec!["so".to_owned()];
    }
    match one_step(&g, &imp, &sp, &rules, &BTreeSet::new()) {
        Err(d) => {
            let codes: Vec<&str> = d.iter().map(|d| d.code().as_str()).collect();
            assert!(errors.pin, "seed {seed}: {d:?}");
            let is_known = |c: &&str| match *c {
                "EQV0365" => true,
                "EQV0366" | "EQV0367" => wired,
                _ => false,
            };
            assert!(codes.iter().all(is_known), "seed {seed}: {d:?}");
            count.other_pin += 1;
            return None;
        }
        Ok(_) => assert!(!errors.pin, "seed {seed}: a cell sees two clocks"),
    }
    let mut faults = faults(r, (&g, &imp), &sp, rules, state);
    faults.extend(copied.filter(|_| r.pct(85)));
    n.faulty += u32::from(!faults.is_empty());
    count.gate += u32::from(errors.gate);
    let pins = |i: &Inst| matches!(&i.target, InstTarget::Cell(c) if !c.clock_pins.is_empty());
    count.cell_clock += u32::from(g.modules[0].insts.iter().any(pins));
    let case = Case {
        gold: g,
        imp,
        spec: sp,
        faults,
        facts,
        rules,
        alone: s,
        plain: None,
        rng,
    };
    let Some(mut w) = errors.wire else {
        return Some((case, errors.what));
    };
    let plain = (case.gold.clone(), case.imp.clone());
    let mut case = case;
    rewire(&mut w, &mut case.gold);
    rewire(&mut w, &mut case.imp);
    // The clocks are the same ones, so the step is.
    let of = |g: &Model, i: &Model| {
        let s = one_step(g, i, &case.spec, &rules, &BTreeSet::new());
        s.unwrap_or_else(|d| panic!("seed {seed}: {d:?}\n{g:?}"))
    };
    let (was, is) = (of(&plain.0, &plain.1), of(&case.gold, &case.imp));
    assert_eq!(was.clocks, is.clocks, "seed {seed}");
    assert_eq!(was.gold_ticks, is.gold_ticks, "seed {seed}");
    assert_eq!(was.imp_ticks, is.imp_ticks, "seed {seed}");
    case.plain = Some(plain);
    Some((case, errors.what))
}

/// The rules with the other setting of the sums.
fn other_sums(rules: Rules) -> Rules {
    rules.with_read_bits_only(!rules.read_bits_only())
}

/// The model `m` without the nodes that nothing reads.
fn only_read(m: &Model) -> Model {
    let mut m = m.clone();
    for md in &mut m.modules {
        loop {
            let mut read: BTreeSet<SigId> = md.ports.iter().map(|p| p.sig).collect();
            for n in &md.nodes {
                read.extend(&n.args);
                if let Op::Tristate { en, d } = n.op {
                    read.extend([en, d]);
                }
            }
            for r in &md.regs {
                read.extend([r.clk, r.d]);
                read.extend(r.en);
                read.extend(r.sync_rst.iter().map(|r| r.0));
                read.extend(r.async_rst.iter().flat_map(|r| [r.0, r.2]));
            }
            read.extend(md.latches.iter().flat_map(|l| [l.en, l.d]));
            read.extend(md.clock_gates.iter().flat_map(|g| [g.clk, g.en, g.te]));
            read.extend(md.insts.iter().flat_map(|i| &i.conns).map(|c| c.sig));
            let before = md.nodes.len();
            md.nodes.retain(|n| read.contains(&n.out));
            if md.nodes.len() == before {
                break;
            }
        }
    }
    m
}

/// The exact answer with `rules`, as the bits with a reachable difference and those that a run defines. `m` is
/// the miter of the other setting; `None` when the two are the same logic or the one of `rules` is too large.
///
/// Also `None`, and counted in `refused`, when the sums in full width refuse the label of a case that nothing
/// reads: the other setting leaves such a case out. The RTL reader gives no node that nothing reads.
fn other_answer(
    (g, imp): (&Model, &Model),
    sp: &MiterSpec,
    (starts, m): (&Starts, &Miter),
    rules: Rules,
    refused: &mut u32,
) -> Option<(Vec<bool>, Vec<bool>)> {
    let other = match starts.try_miter(g, imp, sp, rules) {
        Ok(m) => m,
        Err(d) => {
            let is_label = |d: &Diagnostic| {
                d.code().as_str() == "EQV0311" && d.message.contains("has a label")
            };
            assert!(!rules.read_bits_only() && d.iter().all(is_label), "{d:?}");
            starts.miter(&only_read(g), &only_read(imp), sp, rules);
            *refused += 1;
            return None;
        }
    };
    let size = |a: &Aig| (a.num_ands(), a.num_inputs());
    let is_same = size(&other.model) == size(&m.model) && size(&other.cover) == size(&m.cover);
    let is_large = |a: &Aig| run_inputs(a).len() > 12;
    if is_same || is_large(&other.model) || is_large(&other.cover) {
        return None;
    }
    Some((reachable(&other.model), reachable(&other.cover)))
}

/// Both settings of the sums occur, about as often, and in both some modules have other logic with the other.
pub fn assert_both_sums(n: &Count, runs: u64) {
    let least = u32::try_from(runs / 5).unwrap();
    assert!(u64::from(n.sums_refused) <= 1 + runs / 1000, "{n:?}");
    assert!(n.sums.iter().all(|k| *k >= least), "{n:?}");
    assert!(n.sums_differ.iter().all(|k| *k > 0), "{n:?}");
}

/// A wrong sum in the full width is seen: the exact answer of the sums that are read is another one.
#[test]
fn a_wrong_sum_in_full_width_has_another_exact_answer() {
    use fc_equiv::model::rules::Mutation;
    let wrong = Rules::mutated(Mutation::FuseDropsBorrow).with_read_bits_only(false);
    let (mut right, mut seen) = (0, 0);
    for seed in (2..=1200).step_by(2) {
        let Some(case) = draw(seed, &mut Count::default()) else {
            continue;
        };
        let models = (&case.gold, &case.imp);
        let starts = Starts::default();
        let m = starts.miter(models.0, models.1, &case.spec, case.rules);
        if m.model.latches().len() > 20 || run_inputs(&m.model).len() > 12 {
            continue;
        }
        let answer = |rules| other_answer(models, &case.spec, (&starts, &m), rules, &mut 0);
        let own = (reachable(&m.model), reachable(&m.cover));
        if let Some(full) = answer(other_sums(case.rules)) {
            assert_eq!(full, own, "seed {seed}");
            right += 1;
        }
        seen += u32::from(answer(wrong).is_some_and(|a| a != own));
    }
    println!("{right} with other logic in full width, {seen} with another answer for a wrong sum");
    assert!(right > 0 && seen > 0, "{right} {seen}");
}

pub fn one(seed: u64, case: Option<Case>, n: &mut Count) {
    let Some(case) = case else { return };
    let facts = case.facts;
    let (g, imp, sp, s, faults) = (case.gold, case.imp, case.spec, case.alone, case.faults);
    let plain = case.plain;
    let (mut rng, rules) = (case.rng, case.rules);
    let r = &mut rng;
    // In half of the runs a claim that reads an undefined bit is left open for free values.
    let mut with = faults.clone();
    if r.below(2) == 0 {
        with.push(Fault::OpenForFree);
        // Any function is right for an undefined bit.
        if r.below(3) > 0 {
            with.push(Fault::AnyChoice(seed));
        }
    }
    // The facts come after the chosen values when no claim fails.
    let known = !facts.modules.iter().all(Vec::is_empty);
    if known && r.below(2) == 0 {
        with.push(Fault::FailuresAreOpen);
    }
    let run = |facts: &Facts| -> Found {
        check_with((&g, &imp), &sp, &rules, seed, (&with, None, facts))
            .unwrap_or_else(|d| panic!("seed {seed}: {d:?}"))
    };
    let found = run(&facts);
    let both = one_step(&g, &imp, &sp, &rules, &BTreeSet::new()).unwrap();
    let starts = Starts::of(&found.files.certificate, &both);
    let m = starts.miter(&g, &imp, &sp, rules);
    if m.model.latches().len() > 20 || run_inputs(&m.model).len() > 12 {
        return;
    }
    for (k, reads) in reads_open_cell(&both, &found).into_iter().enumerate() {
        assert!(
            !(reads && found.proved[k]),
            "seed {seed}: compared bit {k} is proved and reads a cell with an open input\n{}",
            found.table
        );
    }
    let bad = reachable(&m.model);
    let cover = reachable(&m.cover);
    assert_eq!(found.proved.len(), bad.len(), "seed {seed}");
    let models = plain.as_ref().map_or((&g, &imp), |p| (&p.0, &p.1));
    check_miter(seed, models, &sp, &starts, (&bad, &cover));
    let others = other_sums(rules);
    let refused = &mut n.sums_refused;
    if let Some(other) = other_answer((&g, &imp), &sp, (&starts, &m), others, refused) {
        assert_eq!(
            other.0, bad,
            "seed {seed}: the other sums show other differences"
        );
        assert_eq!(
            other.1, cover,
            "seed {seed}: the other sums define other bits"
        );
        n.sums_differ[usize::from(rules.read_bits_only())] += 1;
    }
    for (k, o) in m.outputs.iter().enumerate() {
        assert!(
            !(found.proved[k] && bad[k]),
            "seed {seed}: `{}` is proved, and a run from reset shows a difference\n{}",
            o.bit,
            found.table
        );
        assert!(
            !(found.never_defined[k] && cover[k]),
            "seed {seed}: `{}` is called never defined, and a run defines it",
            o.bit
        );
        assert!(
            !found.defined[k] || cover[k],
            "seed {seed}: `{}` is called defined, and no run defines it",
            o.bit
        );
    }
    // What a run shows on the miter makes a bit different, so a reachable state has to show it too.
    let mut shown = vec![false; bad.len()];
    for (bits, of_step) in found.replay(&m).iter().zip(&found.shows) {
        n.replayed += u32::from(!bits.is_empty());
        n.excused += u32::from(bits.is_empty());
        n.sure += u32::from(of_step.1);
        for k in bits {
            shown[*k] = true;
            assert!(
                bad[*k],
                "seed {seed}: a run shows `{}` to differ, and no reachable state does\n{}",
                m.outputs[*k].bit, found.table
            );
        }
    }
    n.not_shown += u32::from(bad != shown);
    let accepted = found.files.check(&found.files.certificate, &found.proved);
    match &accepted {
        Err(why) => panic!(
            "seed {seed}: the certificate is refused: {why}\n{}",
            found.table
        ),
        Ok(s) => {
            n.in_phase += u32::from(s.reset_claims > 0);
            n.waits += u32::from(s.needs.iter().any(|k| *k > 0));
            n.chosen += u32::from(s.chosen > 0);
            n.chosen_reset += u32::from(s.reset_chosen > 0);
            n.chosen_cell += u32::from(s.chosen > 0 && !both.boxes.is_empty());
            let flop = found.table.lines().any(|l| {
                let mut row = l.split('\t');
                row.next() == Some("flop") && row.nth(1) == Some("holds")
            });
            n.flop_chosen += u32::from(s.chosen > 0 && flop);
            n.flop_chosen_reset += u32::from(s.chosen > 0 && flop && s.reset_claims > 0);
            n.chosen_differ += u32::from(s.chosen > 0 && bad.contains(&true));
            if s.on_facts > 0 {
                let all = !found.proved.contains(&false);
                n.on_facts += u32::from(all);
                n.on_facts_partly += u32::from(!all);
                n.on_facts_differ += u32::from(bad.contains(&true));
                n.on_facts_reset += u32::from(all && s.reset_claims > 0);
                n.on_facts_flop += u32::from(all && flop);
                n.on_facts_chosen += u32::from(all && s.chosen > 0);
                n.on_facts_both += u32::from(all && s.chosen > 0 && flop);
                n.on_facts_cell += u32::from(all && !both.boxes.is_empty());
                let late = with.contains(&Fault::FailuresAreOpen);
                n.on_facts_late += u32::from(all && late);
                n.on_facts_again += u32::from(all && found.again > 0);
                if all {
                    let without = run(&Facts::default()).proved.contains(&false);
                    n.on_facts_needed += u32::from(without);
                }
            }
        }
    }
    let models = (&g, &imp, &sp, &rules, &facts);
    n.with_facts += u32::from(known);
    n.false_facts += u32::from(found.facts_dropped > 0);
    n.open_with_facts += u32::from(known && !bad.contains(&true) && found.proved.contains(&false));
    spoiled(r, &found, models, (&starts, &bad), (seed, n));
    // Whether the choice of a constant start matters: some proved bit has a difference without it.
    if !starts.fixed.is_empty() && found.proved.contains(&true) {
        n.fixed_start += 1;
        let free = Starts {
            fixed: BTreeMap::new(),
            ..starts
        };
        let free = reachable(&free.miter(&g, &imp, &sp, rules).model);
        n.fixed_start_needed += u32::from((0..bad.len()).any(|k| found.proved[k] && free[k]));
    }
    silent(r, models, (seed, n));
    silent_facts(r, models, (seed, n));
    let proved = found.proved.iter().filter(|p| **p).count();
    let open = |k: &usize| found.proved[*k] && !found.defined[*k] && !found.never_defined[*k];
    n.open_defined += u32::from((0..bad.len()).any(|k| open(&k) && cover[k]));
    n.open_never += u32::from((0..bad.len()).any(|k| open(&k) && !cover[k]));
    n.searched += u32::from(found.searched > 0);
    n.faulty_proved += u32::from(!faults.is_empty() && proved > 0);
    n.two_cells += u32::from(s.boxes.len() > 1);
    n.free_inputs += u32::from(m.model.inputs().any(|i| i.0.starts_with("free")));
    let read = found.table.contains("\nflop\t") || found.table.starts_with("flop\t");
    n.flop_entry += u32::from(proved == bad.len() && read);
    n.no_reset += u32::from(sp.resets.is_empty());
    n.decided += 1;
    n.sums[usize::from(rules.read_bits_only())] += 1;
    n.all_proved += u32::from(proved == bad.len());
    n.some_proved += u32::from(proved > 0 && proved < bad.len());
    n.differ += u32::from(bad.iter().any(|b| *b));
    n.never += u32::from(found.never_defined.contains(&true));
    n.with_cell += u32::from(!s.boxes.is_empty());
    n.with_cell_proved += u32::from(!s.boxes.is_empty() && proved == bad.len());
    n.asked_base += u32::from(found.base.0 > 0);
    n.sub_module += u32::from(g.modules.len() > 1);
}

/// The flop of the same name has no asynchronous reset, so it does not stand for the register between two edges.
/// The register never leaves its reset value, and that constant is an entry that does.
#[test]
fn an_entry_that_is_wrong_only_without_the_edge_is_replaced() {
    for number in [7_000_445, 7_000_553] {
        let mut n = Count::default();
        let case = draw(number, &mut n);
        one(number, case, &mut n);
        assert_eq!((n.decided, n.all_proved), (1, 1), "seed {number}");
    }
}

/// `SC_CONES_RUNS` and `SC_CONES_SEED` set another range of seeds, for a longer run by hand.
#[test]
fn a_proved_bit_has_no_reachable_difference() {
    let env = |name: &str, d: u64| std::env::var(name).map_or(d, |v| v.parse().unwrap());
    let (from, runs) = (env("SC_CONES_SEED", 1), env("SC_CONES_RUNS", 600));
    let mut n = Count::default();
    for seed in from..from + runs {
        let case = draw(seed, &mut n);
        one(seed, case, &mut n);
    }
    println!("{n:?}");
    assert_both_sums(&n, runs);
    // A bit that some run defines stays open only when the samples and the search miss it.
    assert!(u64::from(n.open_defined) <= runs / 100, "{n:?}");
    // The runs reach every part of the check.
    let least = u32::try_from(runs / 100).unwrap();
    for (what, k) in [
        ("decided", n.decided / 20),
        ("all proved", n.all_proved / 5),
        ("some proved", n.some_proved),
        ("different", n.differ / 5),
        ("with a run that shows a difference", n.replayed / 5),
        ("never defined", n.never),
        ("with a bit that only the search defines", n.searched),
        ("with a cell", n.with_cell / 5),
        ("with a cell and proved", n.with_cell_proved),
        ("with a question in the reset phase", n.asked_base),
        ("with a sub-module", n.sub_module / 5),
        ("with a chosen constant start", n.fixed_start),
        ("proved with the entry of a flop", n.flop_entry),
        ("refused for the claim of a flop alone", n.silent_refused),
        ("where a constant start is needed", n.fixed_start_needed),
        ("with a certificate that is refused", n.refused / 100),
        ("with a certificate that is spoiled", n.spoiled / 200),
        ("with a chosen value", n.chosen / 4),
        ("with a chosen value and a cell", n.chosen_cell),
        ("with a chosen value and a difference", n.chosen_differ),
        ("with a spoiled choice", n.spoiled_choice / 8),
    ] {
        assert!(k >= least / 2, "too few runs {what}: {n:?}");
    }
    // About one run in 600, so a short range can have none. The test
    // `a_chosen_value_in_the_reset_phase_reads_the_inputs_of_the_step` always has it.
    assert!(runs < 5000 || n.chosen_reset > 0, "{n:?}");
    assert!(runs < 5000 || n.flop_chosen > 0, "{n:?}");
    assert!(runs < 5000 || n.choice_reads_entry > 0, "{n:?}");
}

/// What the runs with a random record were like.
#[derive(Default, Debug)]
struct Recorded {
    decided: u32,
    /// With a line that the map leaves out, and with a name.
    left_out: u32,
    names: u32,
    /// Those of `left_out` with all bits proved, and with a reachable difference.
    all_proved: u32,
    differ: u32,
    /// Those of `left_out` where the run without these lines leaves out nothing else.
    same: u32,
    /// Those of all where a bit is not proved, and all are without the record.
    lost: u32,
    /// Those of all where all bits are proved with the record only.
    won: u32,
}

/// The check with a random record. Its lines are about any two register bits, so most of them are wrong.
fn recorded(seed: u64, case: Case, n: &mut Recorded) {
    let (g, imp, sp, rules) = (case.gold, case.imp, case.spec, case.rules);
    let r = &mut R(seed ^ 0x5ec0_4d00);
    let both = one_step(&g, &imp, &sp, &rules, &BTreeSet::new()).unwrap();
    let name = |k: usize| {
        let l = both.gold[k].latch;
        let Some(ANode::Latch(id)) = both.aig.node(l.var()) else {
            unreachable!()
        };
        Some(both.names.get(id)?.1.replace('.', "/"))
    };
    let names: Vec<String> = (0..both.gold.len()).filter_map(name).collect();
    if names.is_empty() {
        return;
    }
    let lines: Vec<String> = (0..=r.below(3))
        .map(|_| {
            let (a, b) = (r.below(names.len()), r.below(names.len()));
            if a == b || r.pct(40) {
                format!("const {} {}", names[a], r.below(2))
            } else {
                let how = if r.pct(50) { "same" } else { "inverted" };
                format!("merge {} {} {how}", names[a], names[b])
            }
        })
        .collect();
    let run = |lines: &[String]| -> Found {
        let text = format!("equiv-record 1\n{}\n", lines.join("\n"));
        let record = fc_equiv::search::record::parse(text.as_bytes());
        assert_eq!(record.entries.len(), lines.len(), "seed {seed}: {text}");
        let none = Facts::default();
        let with = (&[][..], Some(&record), &none);
        check_with((&g, &imp), &sp, &rules, seed, with)
            .unwrap_or_else(|d| panic!("seed {seed}: {d:?}"))
    };
    let found = run(&lines);
    let m = Starts::of(&found.files.certificate, &both).miter(&g, &imp, &sp, rules);
    if m.model.latches().len() > 20 || run_inputs(&m.model).len() > 12 {
        return;
    }
    n.decided += 1;
    let bad = reachable(&m.model);
    for (k, o) in m.outputs.iter().enumerate() {
        assert!(
            !(found.proved[k] && bad[k]),
            "seed {seed}: `{}` is proved with {lines:?}, and a run from reset shows a difference\n{}",
            o.bit,
            found.table
        );
    }
    let accepted = found.files.check(&found.files.certificate, &found.proved);
    assert!(
        accepted.is_ok(),
        "seed {seed}: {accepted:?}\n{}",
        found.table
    );
    let is_out = |l: &String| found.left_out.contains(&format!("`{l}`"));
    let kept: Vec<String> = lines.iter().filter(|l| !is_out(l)).cloned().collect();
    let by_name = found.left_out.iter().any(|l| l.starts_with("the name"));
    if kept.len() < lines.len() {
        n.left_out += 1;
        n.all_proved += u32::from(!found.proved.contains(&false));
        n.differ += u32::from(bad.contains(&true));
        let without = run(&kept);
        let what = format!("seed {seed}: {lines:?} without {:?}", found.left_out);
        // The check starts again a few times only, so a run with fewer lines can leave out one more.
        let of_names = found.left_out.iter().filter(|l| l.starts_with("the name"));
        if of_names.eq(&without.left_out) {
            n.same += 1;
            assert_eq!(found.proved, without.proved, "{what}");
            assert_eq!(found.table, without.table, "{what}");
            assert_eq!(found.files.certificate, without.files.certificate, "{what}");
        }
    }
    n.names += u32::from(by_name);
    let alone = run(&[]);
    let all = |f: &Found| !f.proved.contains(&false);
    if all(&alone) && !all(&found) && std::env::var("SC_CONES_SHOW").is_ok() {
        println!(
            "lost {seed}: {lines:?} left out {:?}\n{}",
            found.left_out, found.table
        );
    }
    n.lost += u32::from(all(&alone) && !all(&found));
    n.won += u32::from(all(&found) && !all(&alone));
}

/// A record of random lines, most of them wrong. No bit is proved that differs, and what is left out
/// makes the run that of a record without these lines. `SC_CONES_SHOW` prints the modules that lose a proof.
#[test]
fn a_random_record_proves_no_wrong_bit_and_costs_no_right_one() {
    let env = |name: &str, d: u64| std::env::var(name).map_or(d, |v| v.parse().unwrap());
    let (from, runs) = (env("SC_CONES_SEED", 1), env("SC_CONES_RUNS", 200));
    let mut n = Recorded::default();
    for seed in from..from + runs {
        if let Some(case) = draw(seed, &mut Count::default()) {
            recorded(seed, case, &mut n);
        }
    }
    println!("{n:?}");
    let least = u32::try_from(runs / 20).unwrap();
    for (what, k) in [
        ("with a line that is left out", n.left_out / 5),
        ("with all proved without a line", n.all_proved / 2),
        ("with a difference", n.differ / 2),
        (
            "with the certificate of the run without these lines",
            n.same / 5,
        ),
        ("with a name that is left out", n.names),
    ] {
        assert!(k >= least, "too few runs {what}: {n:?}");
    }
    // Lines that contradict each other can cost a proof, in few of the modules.
    assert!(100 * n.lost <= 2 * n.decided, "{n:?}");
}

/// The seeded error "nothing is proved for all values" leaves out a claim that folding decides, because the checker
/// proves that one without a step. In this module such a claim was asked again for the states of a fact, and the
/// certificate had the proof of another question about the reset phase than the checker asked.
#[test]
fn a_claim_that_folding_decides_rests_on_no_fact() {
    let mut n = Count::default();
    let case = draw_states(2_102_659, &mut n);
    one(2_102_659, case, &mut n);
    assert_eq!((n.decided, n.all_proved, n.on_facts), (1, 1, 1));
}

/// The same for netlists that need what the RTL says about the values of its registers, some of it false.
#[test]
fn a_bit_proved_on_a_fact_has_no_reachable_difference() {
    let env = |name: &str, d: u64| std::env::var(name).map_or(d, |v| v.parse().unwrap());
    let (from, runs) = (env("SC_CONES_SEED", 1), env("SC_CONES_RUNS", 100));
    let mut n = Count::default();
    for seed in from..from + runs {
        let case = draw_states(seed, &mut n);
        one(seed, case, &mut n);
    }
    println!("{n:?}");
    assert_both_sums(&n, runs);
    let least = u32::try_from(runs / 100).unwrap();
    for (what, k) in [
        ("decided", n.decided / 50),
        ("with a fact that the engine drops", n.false_facts / 10),
        ("proved on a fact", n.on_facts / 5),
        ("that a fact alone proves", n.on_facts_needed / 4),
        (
            "with a question about a fact in the reset phase",
            n.on_facts_reset / 4,
        ),
        (
            "with a certificate with an error in a fact",
            n.spoiled_facts / 10,
        ),
        (
            "refused for the claim of a fact alone",
            n.silent_facts_refused / 2,
        ),
    ] {
        assert!(k >= least, "too few runs {what}: {n:?}");
    }
    // Rarer ones, so a short range can have none.
    let many = u64::from(u32::MAX) * u64::from(runs < 1000);
    for (what, k) in [
        ("and the entry of a flop", n.on_facts_flop),
        ("and a chosen value", n.on_facts_chosen),
        ("and both", n.on_facts_both),
        ("and a cell", n.on_facts_cell),
        ("after the chosen values", n.on_facts_late),
        ("and a second proof for chosen values", n.on_facts_again),
        ("beside an open bit", n.on_facts_partly),
        ("beside a difference", n.on_facts_differ),
    ] {
        assert!(
            u64::from(k) + many >= runs / 1000,
            "too few runs with a fact {what}: {n:?}"
        );
    }
}

/// Every op is monotone: a defined result bit stays when an x of an operand becomes 0 or 1. The
/// graph with structurally defined operands gives the same function.
#[test]
fn cones_random_ops_are_monotone() {
    use fc_equiv::model::blast::{Encoding, XLit, comb_fused};
    let runs: u64 = std::env::var("SC_MONO").map_or(3000, |v| v.parse().unwrap());
    let (mut refused, mut done, mut checks) = (0u32, 0u32, 0u64);
    let mut with_unread = 0u32;
    for seed in 0..runs {
        let r = &mut R(seed.wrapping_mul(0x9E37_79B9));
        let mut b = B::new("top");
        let ins: Vec<SigId> = (0..3).map(|k| b.input(&format!("i{k}"), 2)).collect();
        let mut pool = ins.clone();
        if r.pct(40) {
            let c = constant(r, 2, 40);
            pool.push(b.konst(c));
        }
        for _ in 0..=r.below(3) {
            let n = node(&mut b, r, &pool);
            pool.push(n);
        }
        let o = *pool.last().unwrap();
        b.output("y", o);
        let m = b.0;
        let mut aig = fc_equiv::aig::AigBuilder::new();
        let mut inputs = BTreeMap::new();
        let mut plain = BTreeMap::new();
        for s in &ins {
            let bits: Vec<XLit> = (0..2)
                .map(|_| XLit {
                    v: aig.input("v"),
                    x: aig.input("x"),
                })
                .collect();
            plain.insert(
                *s,
                bits.iter().map(|b| XLit::defined(b.v)).collect::<Vec<_>>(),
            );
            inputs.insert(*s, bits);
        }
        let rules = Rules::exact();
        let a = comb_fused(&m, Encoding::Dual, &rules, &mut aig, &inputs, &[o]);
        let p = comb_fused(&m, Encoding::Dual, &rules, &mut aig, &plain, &[o]);
        let (Ok(a), Ok(p)) = (a, p) else {
            refused += 1;
            continue;
        };
        done += 1;
        let (a, p) = (a.sigs[&o].clone(), p.sigs[&o].clone());
        let n = aig.num_inputs();
        let aig = aig.finish().unwrap();
        let vars: Vec<u32> = aig.inputs().map(|i| i.1).collect();
        // The bits of a sum that nothing reads are inputs too, and no output depends on one.
        let mut unread = aig.inputs().skip(12);
        assert!(unread.all(|(name, _)| name.starts_with("unread_")));
        with_unread += u32::from(n > 12);
        // All 4096 assignments: (value, x) of each output bit.
        let mut out = vec![vec![(false, false, false, false); 4096]; a.len()];
        for block in 0..64 {
            let sweep = |unread: u64| {
                sweep(
                    &aig,
                    &mut |k| match vars.iter().position(|x| *x == k).unwrap() {
                        at @ 0..12 => pattern(at, block),
                        _ => unread,
                    },
                )
            };
            let (v, other) = (sweep(0), sweep(u64::MAX));
            for l in a.iter().chain(&p).flat_map(|l| [l.v, l.x]) {
                assert_eq!(word(&v, l), word(&other, l), "seed {seed}: {m:?}");
            }
            for (o, (a, p)) in out.iter_mut().zip(a.iter().zip(&p)) {
                let w = [a.v, a.x, p.v, p.x].map(|l| word(&v, l));
                for lane in 0..64 {
                    let g = |k: usize| w[k] >> lane & 1 == 1;
                    o[block * 64 + lane] = (g(0), g(1), g(2), g(3));
                }
            }
        }
        for (bit, o) in out.iter().enumerate() {
            for at in 0..4096usize {
                let (v, x, pv, px) = o[at];
                if at & 0xAAA == 0 {
                    assert!(
                        x == px && (x || v == pv),
                        "seed {seed} bit {bit} at {at:03x}: structure {m:?}"
                    );
                }
                if x {
                    continue;
                }
                for k in 0..6 {
                    if at >> (2 * k + 1) & 1 == 0 {
                        continue;
                    }
                    for val in 0..2usize {
                        let to = at & !(3 << (2 * k)) | val << (2 * k);
                        checks += 1;
                        assert!(
                            !o[to].1 && o[to].0 == v,
                            "seed {seed} bit {bit} at {at:03x} to {to:03x}: not monotone {m:?}"
                        );
                    }
                }
            }
        }
    }
    assert!(with_unread > 0, "no sum with a bit that nothing reads");
    println!("done {done} refused {refused} checks {checks}");
}
