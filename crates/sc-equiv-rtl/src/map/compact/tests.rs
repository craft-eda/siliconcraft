#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::BTreeMap;

use sc_equiv_model::aig::{AigBuilder, Trace, eval};
use sc_equiv_model::blast::{self, Encoding, XLit};
use sc_equiv_model::ir::{
    CellTarget, ClockGate, Conn, DeclName, Edge, Inst, InstTarget, Latch, Level, Model, ModuleId,
    NamePiece, Port, Reg, RegName, SelectForm, gold_inst_name,
};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;

use super::*;

/// A small generator (xorshift), so that the cases are the same in every run.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        u32::try_from((self.0 >> 20) % u64::from(n)).unwrap()
    }
}

fn name(s: &str) -> DeclName {
    DeclName::from_pieces(vec![NamePiece {
        prefix: s.to_owned(),
        selectors: Vec::new(),
        written: None,
    }])
}

struct Build {
    m: Module,
    rng: Rng,
}

impl Build {
    fn new(rng: Rng) -> Build {
        Build {
            m: Module {
                name: "t".to_owned(),
                ports: Vec::new(),
                sigs: Vec::new(),
                nodes: Vec::new(),
                regs: Vec::new(),
                latches: Vec::new(),
                clock_gates: Vec::new(),
                insts: Vec::new(),
            },
            rng,
        }
    }

    fn sig(&mut self, width: u32) -> SigId {
        self.m.sigs.push(Sig { width, name: None });
        SigId(u32::try_from(self.m.sigs.len() - 1).unwrap())
    }

    fn port(&mut self, label: &str, dir: Dir, sig: SigId) {
        self.m.ports.push(Port {
            name: name(label),
            dir,
            sig,
        });
    }

    fn emit(&mut self, op: Op, args: Vec<SigId>, width: u32) -> SigId {
        let out = self.sig(width);
        self.m.nodes.push(Node { op, args, out });
        out
    }

    fn w(&self, s: SigId) -> u32 {
        self.m.sigs[s.index()].width
    }

    /// A signal of `width` bits made of the signals of `pool`.
    fn of_width(&mut self, pool: &[SigId], width: u32) -> SigId {
        let s = pool[self.rng.below(u32::try_from(pool.len()).unwrap()) as usize];
        let have = self.w(s);
        if have < width {
            let rest = self.of_width(pool, width - have);
            let args = if self.rng.below(2) == 0 {
                vec![s, rest]
            } else {
                vec![rest, s]
            };
            return self.emit(Op::Concat, args, width);
        }
        let lo = self.rng.below(have - width + 1);
        self.emit(Op::Slice { lo, width }, vec![s], width)
    }

    /// `s` with the bits `[lo, lo + width(piece))` replaced, as the lowering writes them.
    fn splice(&mut self, s: SigId, lo: u32, piece: SigId) -> SigId {
        let (w, pw) = (self.w(s), self.w(piece));
        let mut args = Vec::new();
        if lo + pw < w {
            let (lo, width) = (lo + pw, w - lo - pw);
            args.push(self.emit(Op::Slice { lo, width }, vec![s], width));
        }
        args.push(piece);
        if lo > 0 {
            args.push(self.emit(Op::Slice { lo: 0, width: lo }, vec![s], lo));
        }
        self.emit(Op::Concat, args, w)
    }

    fn constant(&mut self, width: u32) -> SigId {
        let bits = (0..width)
            .map(|_| match self.rng.below(8) {
                0 => Bit4::X,
                1..=3 => Bit4::One,
                _ => Bit4::Zero,
            })
            .collect();
        self.emit(Op::Const(Bits4::new(bits)), Vec::new(), width)
    }

    /// A write of up to 9 bits somewhere in a signal of `wide` bits: the old and the new value.
    fn write(&mut self, pool: &[SigId], wide: u32) -> (SigId, SigId) {
        let old = self.of_width(pool, wide);
        let pw = 1 + self.rng.below(9);
        let piece = self.of_width(pool, pw);
        let lo = self.rng.below(wide - pw + 1);
        (old, self.splice(old, lo, piece))
    }

    /// One random signal over `pool`.
    fn step(&mut self, pool: &[SigId]) -> SigId {
        let wide = 48 + self.rng.below(40);
        match self.rng.below(12) {
            0 => {
                let w = 1 + self.rng.below(70);
                self.constant(w)
            }
            1 | 2 => self.write(pool, wide).1,
            3..=5 => {
                let (old, new) = self.write(pool, wide);
                let c = self.of_width(pool, 1);
                let form = SelectForm::If;
                self.emit(Op::Mux { form }, vec![c, new, old], wide)
            }
            6 => {
                let (old, one) = self.write(pool, wide);
                let piece = self.of_width(pool, 5);
                let lo = self.rng.below(wide - 5);
                let two = self.splice(old, lo, piece);
                let sel = self.of_width(pool, 2);
                let label = |v: u64| Op::Const(Bits4::from_u64(2, v));
                let k1 = self.emit(label(1), Vec::new(), 2);
                let k2 = self.emit(label(2), Vec::new(), 2);
                let op = Op::Select {
                    form: SelectForm::Case,
                    wild: Vec::new(),
                };
                self.emit(op, vec![sel, k1, one, k2, two, old], wide)
            }
            7 => {
                let (x, y) = (self.of_width(pool, 7), self.of_width(pool, 7));
                self.emit(Op::Xor, vec![x, y], 7)
            }
            8 => {
                let (w, n) = (1 + self.rng.below(20), 1 + self.rng.below(3));
                let x = self.of_width(pool, w);
                self.emit(Op::Repl(n), vec![x], w * n)
            }
            9 => {
                let (w, more) = (1 + self.rng.below(40), self.rng.below(20));
                let x = self.of_width(pool, w);
                let (signed, width) = (self.rng.below(2) == 0, w + more);
                self.emit(Op::Ext { signed, width }, vec![x], width)
            }
            10 => {
                let w = 1 + self.rng.below(70);
                self.emit(Op::Undriven, Vec::new(), w)
            }
            _ => {
                let (x, y) = (self.of_width(pool, 6), self.of_width(pool, 6));
                self.emit(Op::Eq, vec![x, y], 1)
            }
        }
    }
}

impl Build {
    /// A register, a latch, a clock gate and an instance that read signals of `pool`. Gives what they read.
    fn state(&mut self, pool: &[SigId]) -> Vec<SigId> {
        let one = [0; 9].map(|_| self.of_width(pool, 1));
        let [d, load, held] = [0; 3].map(|_| self.of_width(pool, 30));
        let pin = self.of_width(pool, 12);
        let [q, h] = [0; 2].map(|_| self.sig(30));
        let gclk = self.sig(1);
        self.m.regs.push(Reg {
            name: RegName::parse("q[29:0]").unwrap(),
            clk: one[0],
            edge: Edge::Pos,
            d,
            en: Some(one[1]),
            sync_rst: Some((one[2], Bits4::from_u64(30, 5))),
            async_rst: Some((one[3], Level::Low, load)),
            init: None,
            q,
        });
        self.m.latches.push(Latch {
            name: RegName::parse("h[29:0]").unwrap(),
            en: one[4],
            en_level: Level::High,
            d: held,
            q: h,
        });
        self.m.clock_gates.push(ClockGate {
            clk: one[5],
            en: one[6],
            te: one[7],
            gclk,
        });
        self.m.insts.push(Inst {
            name: gold_inst_name("u").unwrap(),
            target: InstTarget::Cell(CellTarget {
                name: "cell".into(),
                deps: None,
                clock_pins: Vec::new().into(),
                inert: None,
                unmodelled: None,
            }),
            conns: [("a", pin), ("b", one[8])]
                .map(|(port, sig)| Conn {
                    port: port.to_owned(),
                    dir: Dir::In,
                    sig,
                })
                .to_vec(),
        });
        one.into_iter().chain([d, load, held, pin]).collect()
    }
}

/// A module of random wiring, conditionals and logic, its outputs and what its registers, latches, clock
/// gates and instances read.
fn random(seed: u64) -> (Module, Vec<SigId>) {
    let mut b = Build::new(Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1));
    let mut pool = Vec::new();
    for w in [1, 3, 40, 64] {
        let sig = b.sig(w);
        b.port(&format!("i{w}"), Dir::In, sig);
        pool.push(sig);
    }
    for _ in 0..40 {
        let s = b.step(&pool);
        pool.push(s);
    }
    let outs: Vec<SigId> = (0..6).map(|k| pool[pool.len() - 1 - k * 5]).collect();
    // One of the outputs and one signal in the middle are variables with a name.
    b.m.sigs[outs[0].index()].name = Some(name("v"));
    b.m.sigs[pool[pool.len() / 2].index()].name = Some(name("w"));
    for (k, s) in outs.iter().enumerate() {
        b.port(&format!("o{k}"), Dir::Out, *s);
    }
    let read = b.state(&pool);
    (b.m, outs.into_iter().chain(read).collect())
}

/// The outputs on random inputs with x bits, as text.
fn values(m: &Module, outs: &[SigId], seed: u64) -> Vec<String> {
    let mut aig = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    let mut count = 0;
    for p in m.ports.iter().filter(|p| p.dir == Dir::In) {
        let bits: Vec<XLit> = (0..m.sigs[p.sig.index()].width)
            .map(|i| XLit {
                v: aig.input(format!("{}[{i}].v", p.name)),
                x: aig.input(format!("{}[{i}].x", p.name)),
            })
            .collect();
        count += bits.len();
        inputs.insert(p.sig, bits);
    }
    let rules = Rules::exact();
    let b = blast::comb(m, Encoding::Dual, &rules, &mut aig, &inputs, false).expect("blast");
    let lits: Vec<Vec<XLit>> = outs.iter().map(|s| b.sigs[s].clone()).collect();
    let g = aig.finish().unwrap();
    let mut rng = Rng(seed | 1);
    let steps: Vec<Vec<bool>> = (0..24)
        .map(|_| {
            (0..count)
                .flat_map(|_| [rng.below(2) == 1, rng.below(5) == 0])
                .collect()
        })
        .collect();
    let trace = Trace {
        init: Vec::new(),
        steps,
    };
    let e = eval(&g, &trace);
    let mut out = Vec::new();
    for t in 0..trace.steps.len() {
        for bits in &lits {
            let text = bits
                .iter()
                .map(|l| match (e.value(t, l.x), e.value(t, l.v)) {
                    (true, _) => 'x',
                    (_, true) => '1',
                    _ => '0',
                });
            out.push(text.collect());
        }
    }
    out
}

#[test]
fn random_modules_keep_every_value_and_x() {
    let (mut before, mut after) = (0, 0);
    for seed in 1..400 {
        let (m, outs) = random(seed);
        let mut small = m.clone();
        run(&mut small).unwrap();
        let (want, got) = (values(&m, &outs, seed), values(&small, &outs, seed));
        assert_eq!(want, got, "seed {seed}");
        before += node_bits(&m);
        after += node_bits(&small);
    }
    assert!(after * 2 < before, "{after} of {before}");
}

/// Nodes that read signals whose nodes come later, as in a cycle of words: every signal that is read
/// has one driver.
#[test]
fn a_signal_that_is_read_before_its_node_keeps_its_driver() {
    for seed in 1..100 {
        let (mut m, _) = random(seed);
        m.nodes.reverse();
        m.sigs.iter_mut().for_each(|s| s.name = None);
        run(&mut m).unwrap();
        let model = Model {
            modules: vec![m],
            top: ModuleId(0),
            wires: BTreeMap::new(),
        };
        assert_eq!(verify(&model), Ok(()), "seed {seed}");
    }
}

/// Two nodes that drive one signal are a fault of the mapping: both stay, and the verifier reports
/// them.
#[test]
fn two_nodes_that_drive_one_signal_both_stay() {
    let mut b = Build::new(Rng(1));
    let (c, d) = (b.sig(4), b.sig(4));
    b.port("c", Dir::In, c);
    b.port("d", Dir::In, d);
    let out = b.emit(Op::Not, vec![c], 4);
    b.m.nodes.push(Node {
        op: Op::Not,
        args: vec![d],
        out,
    });
    b.port("o", Dir::Out, out);
    run(&mut b.m).unwrap();
    assert_eq!(b.m.nodes.len(), 2);
    let model = Model {
        modules: vec![b.m],
        top: ModuleId(0),
        wires: BTreeMap::new(),
    };
    let codes: Vec<_> = verify(&model)
        .unwrap_err()
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert_eq!(codes, ["EQV0302"]);
}

/// Two nodes that drive one signal without a name stay too when only another node reads it.
#[test]
fn two_nodes_that_drive_one_inner_signal_both_stay() {
    type Second = fn(SigId) -> (Op, Vec<SigId>);
    let seconds: [Second; 3] = [
        |i| (Op::Slice { lo: 4, width: 4 }, vec![i]),
        |_| (Op::Const(Bits4::from_u64(4, 5)), Vec::new()),
        |i| (Op::Concat, vec![i]),
    ];
    for (k, second) in seconds.into_iter().enumerate() {
        let mut b = Build::new(Rng(1));
        let i = b.sig(8);
        b.port("i", Dir::In, i);
        let low = b.emit(Op::Slice { lo: 0, width: 4 }, vec![i], 4);
        let twice = b.emit(Op::Slice { lo: 2, width: 4 }, vec![i], 4);
        let (op, args) = second(if k == 2 { low } else { i });
        b.m.nodes.push(Node {
            op,
            args,
            out: twice,
        });
        let o = b.emit(Op::Not, vec![twice], 4);
        b.port("o", Dir::Out, o);
        run(&mut b.m).unwrap();
        let drivers = b.m.nodes.iter().filter(|n| n.out == twice).count();
        assert_eq!(drivers, 2, "{k}");
    }
}

/// The bits of the results of all nodes.
fn node_bits(m: &Module) -> u64 {
    let width = |n: &Node| u64::from(m.sigs[n.out.index()].width);
    m.nodes.iter().map(width).sum()
}

/// `n` conditional writes of one element each to a variable of `n * 8` bits.
fn loop_cost(n: u32) -> u64 {
    let mut b = Build::new(Rng(1));
    let (c, d) = (b.sig(n), b.sig(8));
    let held = b.sig(n * 8);
    let mut cur = b.emit(Op::Not, vec![held], n * 8);
    for lo in 0..n {
        let bit = b.emit(Op::Slice { lo, width: 1 }, vec![c], 1);
        let new = b.splice(cur, lo * 8, d);
        let form = SelectForm::If;
        cur = b.emit(Op::Mux { form }, vec![bit, new, cur], n * 8);
    }
    b.port("o", Dir::Out, cur);
    run(&mut b.m).unwrap();
    node_bits(&b.m)
}

/// For each element its old value, a mux of 8 bits, the slices of its condition and its old value,
/// and its place in the result: nothing grows with the width of the variable.
#[test]
fn a_loop_of_writes_costs_its_elements() {
    assert_eq!(loop_cost(64), 64 * (8 + 8 + 1 + 8 + 8));
    assert_eq!(loop_cost(512), 512 * (8 + 8 + 1 + 8 + 8));
}

/// 20 bits that both arms of a conditional have from one source stay behind it when they may carry a z or the
/// drive of a net: the model refuses such an arm. The result of an operator goes past it, and the
/// conditional that is left has the one bit that differs.
#[test]
fn what_can_carry_a_drive_stays_behind_its_conditional() {
    type Source = fn(&mut Build) -> SigId;
    let sources: [(Source, u32); 7] = [
        (
            |b| {
                let d = b.sig(20);
                b.emit(Op::Not, vec![d], 20)
            },
            1,
        ),
        (
            |b| b.emit(Op::Const(Bits4::repeat(Bit4::X, 20)), Vec::new(), 20),
            1,
        ),
        (|b| b.sig(20), 21),
        (|b| b.emit(Op::Undriven, Vec::new(), 20), 21),
        (
            |b| {
                let (en, d) = (b.sig(1), b.sig(20));
                b.emit(Op::Tristate { en, d }, Vec::new(), 20)
            },
            21,
        ),
        (
            |b| {
                let d = b.emit(Op::Undriven, Vec::new(), 20);
                b.emit(Op::Resolve, vec![d, d], 20)
            },
            21,
        ),
        (
            |b| b.emit(Op::Const(Bits4::repeat(Bit4::Z, 20)), Vec::new(), 20),
            21,
        ),
    ];
    for (k, (source, width)) in sources.into_iter().enumerate() {
        let mut b = Build::new(Rng(1));
        let (cond, x, y) = (b.sig(1), b.sig(1), b.sig(1));
        // Two constants of one value are two nodes.
        let same = source(&mut b);
        let constant = matches!(b.m.nodes.last(), Some(n) if matches!(n.op, Op::Const(_)));
        let other = if constant { source(&mut b) } else { same };
        let [one, two] = [(same, x), (other, y)].map(|(a, s)| b.emit(Op::Concat, vec![a, s], 21));
        let form = SelectForm::If;
        let out = b.emit(Op::Mux { form }, vec![cond, one, two], 21);
        b.port("y", Dir::Out, out);
        run(&mut b.m).unwrap();
        let left = b.m.nodes.iter();
        let left = left.filter(|n| matches!(n.op, Op::Mux { .. }));
        let widths: Vec<u32> = left.map(|n| b.w(n.out)).collect();
        assert_eq!(widths, [width], "{k}");
    }
}

/// A conditional whose arms agree in few bits keeps its shape, and one whose arms agree in all of
/// them keeps the node: its condition is still checked for a z.
#[test]
fn a_conditional_with_little_to_pass_on_stays() {
    let mut b = Build::new(Rng(1));
    let (cond, held) = (b.sig(1), b.sig(12));
    // The result of an operator, so that nothing but the count of the bits keeps the node.
    let old = b.emit(Op::Not, vec![held], 12);
    let piece = b.sig(4);
    let new = b.splice(old, 4, piece);
    let form = SelectForm::If;
    let some = b.emit(Op::Mux { form }, vec![cond, new, old], 12);
    let all = b.emit(Op::Mux { form }, vec![cond, old, old], 12);
    b.port("y", Dir::Out, some);
    b.port("z", Dir::Out, all);
    run(&mut b.m).unwrap();
    let muxes: Vec<SigId> =
        b.m.nodes
            .iter()
            .filter(|n| matches!(n.op, Op::Mux { .. }))
            .map(|n| n.out)
            .collect();
    assert_eq!(muxes, [some, all]);
}
