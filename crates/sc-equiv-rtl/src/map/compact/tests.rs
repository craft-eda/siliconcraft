#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::BTreeMap;

use sc_equiv_model::aig::{AigBuilder, Trace, eval};
use sc_equiv_model::blast::{self, Encoding, XLit};
use sc_equiv_model::ir::{DeclName, Model, ModuleId, NamePiece, Port, SelectForm};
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
        match self.rng.below(9) {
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
            _ => {
                let (x, y) = (self.of_width(pool, 6), self.of_width(pool, 6));
                self.emit(Op::Eq, vec![x, y], 1)
            }
        }
    }
}

/// A module of random wiring, conditionals and logic, and its outputs.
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
    (b.m, outs)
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
        rewrite(&mut small).unwrap();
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
        rewrite(&mut m).unwrap();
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
    rewrite(&mut b.m).unwrap();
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
    rewrite(&mut b.m).unwrap();
    node_bits(&b.m)
}

/// For each element its old value, a mux of 8 bits, the slices of its condition and its old value,
/// and its place in the result: nothing grows with the width of the variable.
#[test]
fn a_loop_of_writes_costs_its_elements() {
    assert_eq!(loop_cost(64), 64 * (8 + 8 + 1 + 8 + 8));
    assert_eq!(loop_cost(512), 512 * (8 + 8 + 1 + 8 + 8));
}

/// A conditional whose arms agree in few bits keeps its shape, and one whose arms agree in all of
/// them keeps the node: its condition is still checked for a z.
#[test]
fn a_conditional_with_little_to_pass_on_stays() {
    let mut b = Build::new(Rng(1));
    let (cond, old) = (b.sig(1), b.sig(12));
    let piece = b.sig(4);
    let new = b.splice(old, 4, piece);
    let form = SelectForm::If;
    let some = b.emit(Op::Mux { form }, vec![cond, new, old], 12);
    let all = b.emit(Op::Mux { form }, vec![cond, old, old], 12);
    b.port("y", Dir::Out, some);
    b.port("z", Dir::Out, all);
    rewrite(&mut b.m).unwrap();
    let muxes: Vec<SigId> =
        b.m.nodes
            .iter()
            .filter(|n| matches!(n.op, Op::Mux { .. }))
            .map(|n| n.out)
            .collect();
    assert_eq!(muxes, [some, all]);
}

/// A slice of the whole input of `half` bits and `more` slices of one bit, each of the one before.
fn slices(half: u32, more: u32) -> Module {
    let mut b = Build::new(Rng(1));
    let i = b.sig(half);
    b.port("i", Dir::In, i);
    let whole = Op::Slice { lo: 0, width: half };
    let one = b.emit(whole, vec![i], half);
    let low = Op::Slice { lo: 1, width: 1 };
    let mut last = b.emit(low.clone(), vec![one], 1);
    for _ in 1..more {
        last = b.emit(Op::Slice { lo: 0, width: 1 }, vec![last], 1);
    }
    b.port("o", Dir::Out, last);
    b.m
}

/// A module at the bound keeps every node, and one bit more is rewritten, with the same function.
#[test]
fn only_a_module_above_the_bound_is_rewritten() {
    let half = u32::try_from(LARGE).unwrap() - 2;
    for (more, rewritten) in [(2, false), (3, true)] {
        let mut m = slices(half, more);
        assert_eq!(node_bits(&m), u64::from(half + more));
        let before = m.nodes.clone();
        run(&mut m).unwrap();
        assert_eq!(m.nodes != before, rewritten, "{more}");
        let want = if rewritten {
            // The one bit of the input that is read.
            1
        } else {
            before.len()
        };
        assert_eq!(m.nodes.len(), want);
        if rewritten {
            let [n] = &m.nodes[..] else { unreachable!() };
            assert_eq!(n.op, Op::Slice { lo: 1, width: 1 });
            assert_eq!(n.args, [m.ports[0].sig]);
        }
    }
}
