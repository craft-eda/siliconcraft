//! The `check_*` functions of fused sums (`blast::fuse`, `Rules::fuse_sums`).
//!
//! A fused sum is the same function as the chain of two-operand ops that it replaces, so the
//! oracle is reference arithmetic on `u64` (wrapping, masked to the width), written from the
//! meaning of `+`, `-`, `*`, `<<` and the extensions, and the chain itself (`fuse_sums` off).
//! Each check takes the rule set, so a seeded mutation of the builder can run it and be seen to
//! fail. Value checks: every input to 4 bits and random patterns from 5 to 64 bits here; every
//! input to 8 bits in `tests/it/rules_fuse.rs`. The structure check pins the circuit of four
//! sums, so a change of the term order or of the rows (a change to what synthesis builds)
//! shows.

#![allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::cast_possible_truncation,
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::type_complexity,
    clippy::many_single_char_names,
    reason = "test code: reference arithmetic on small integers; checks take the Copy rule \
              set by reference like the other rule files"
)]

use std::collections::BTreeMap;

use sc_equiv_model::aig::aig::Node as ANode;
use sc_equiv_model::aig::{Aig, AigBuilder, Lit};
use sc_equiv_model::blast::{Encoding, XLit, comb_fused};
use sc_equiv_model::ir::{Bits4, Module, Node, Op, Sig, SigId};
use sc_equiv_model::rules::Rules;

/// One sum: a module, its output, its inputs and the reference value.
pub struct Case {
    pub name: &'static str,
    pub m: Module,
    pub out: SigId,
    pub ins: Vec<SigId>,
    pub eval: Box<dyn Fn(&[u64]) -> u64>,
}

struct B {
    m: Module,
}

impl B {
    fn new() -> B {
        B {
            m: Module {
                name: "m".into(),
                ports: vec![],
                sigs: vec![],
                nodes: vec![],
                regs: vec![],
                latches: vec![],
                clock_gates: vec![],
                insts: vec![],
            },
        }
    }
    fn sig(&mut self, w: u32) -> SigId {
        self.m.sigs.push(Sig {
            width: w,
            name: None,
        });
        SigId(self.m.sigs.len() as u32 - 1)
    }
    fn node(&mut self, op: Op, args: &[SigId], w: u32) -> SigId {
        let out = self.sig(w);
        self.m.nodes.push(Node {
            op,
            args: args.to_vec(),
            out,
        });
        out
    }
    fn konst(&mut self, w: u32, v: u64) -> SigId {
        self.node(Op::Const(Bits4::from_u64(w, v)), &[], w)
    }
    fn ext(&mut self, x: SigId, w: u32, signed: bool) -> SigId {
        self.node(Op::Ext { signed, width: w }, &[x], w)
    }
    fn add(&mut self, a: SigId, b: SigId, w: u32) -> SigId {
        self.node(Op::Add, &[a, b], w)
    }
    fn sub(&mut self, a: SigId, b: SigId, w: u32) -> SigId {
        self.node(Op::Sub, &[a, b], w)
    }
    fn mul(&mut self, a: SigId, b: SigId, w: u32) -> SigId {
        self.node(Op::Mul, &[a, b], w)
    }
    fn shl(&mut self, a: SigId, by: u64, w: u32) -> SigId {
        let k = self.konst(32, by);
        self.node(Op::Shl, &[a, k], w)
    }
    fn finish(
        self,
        name: &'static str,
        out: SigId,
        ins: &[SigId],
        eval: Box<dyn Fn(&[u64]) -> u64>,
    ) -> Case {
        Case {
            name,
            m: self.m,
            out,
            ins: ins.to_vec(),
            eval,
        }
    }
}

pub fn mask(w: u32) -> u64 {
    if w >= 64 { u64::MAX } else { (1 << w) - 1 }
}

/// The low `n` bits of `v` read as two's complement, as a `w` bit value.
fn sext(v: u64, n: u32, w: u32) -> u64 {
    let v = v & mask(n);
    if v >> (n - 1) & 1 == 1 {
        (v | !mask(n)) & mask(w)
    } else {
        v
    }
}

/// The sums at width `w >= 3`. Inputs are `a`, `b`, `c` of `w` bits and narrower ones where a
/// case needs them; no case has more than 24 input bits at `w = 8`.
#[allow(clippy::too_many_lines)]
pub fn cases(w: u32) -> Vec<Case> {
    let n = (w / 3).max(1);
    let half = w.div_ceil(2);
    let k = 0xB5 & mask(w);
    let big = w - 1;
    let mut v: Vec<Case> = Vec::new();
    let m = mask(w);
    // Plain sums.
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.add(a, b, w);
        let y = x.add(s, c, w);
        v.push(x.finish(
            "a+b+c",
            y,
            &[a, b, c],
            Box::new(move |i| i[0].wrapping_add(i[1]).wrapping_add(i[2]) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.sub(c, a, w);
        let y = x.sub(s, b, w);
        v.push(x.finish(
            "c-a-b",
            y,
            &[a, b, c],
            Box::new(move |i| i[2].wrapping_sub(i[0]).wrapping_sub(i[1]) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.add(a, b, w);
        let t = x.add(s, c, w);
        let y = x.node(Op::Neg, &[t], w);
        v.push(x.finish(
            "-(a+b+c)",
            y,
            &[a, b, c],
            Box::new(move |i| i[0].wrapping_add(i[1]).wrapping_add(i[2]).wrapping_neg() & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.sub(b, c, w);
        let t = x.sub(a, s, w);
        let y = x.add(t, c, w);
        v.push(x.finish(
            "a-(b-c)+c",
            y,
            &[a, b, c],
            Box::new(move |i| {
                i[0].wrapping_sub(i[1].wrapping_sub(i[2]))
                    .wrapping_add(i[2])
                    & m
            }),
        ));
    }
    // Constant shifts.
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.shl(a, 2, w);
        let t = x.add(s, b, w);
        let y = x.sub(t, c, w);
        v.push(x.finish(
            "(a<<2)+b-c",
            y,
            &[a, b, c],
            Box::new(move |i| (i[0] << 2).wrapping_add(i[1]).wrapping_sub(i[2]) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.shl(a, u64::from(w), w);
        let t = x.add(s, b, w);
        let y = x.add(t, c, w);
        v.push(x.finish(
            "(a<<w)+b+c",
            y,
            &[a, b, c],
            Box::new(move |i| i[1].wrapping_add(i[2]) & m),
        ));
    }
    // A shift above an `add`, `sub` or `neg`: the x of that node is one literal for all its
    // bits, so a bit of its operands counts wherever the shift puts it.
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.add(a, b, w);
        let sh = x.shl(s, 1, w);
        let y = x.add(sh, c, w);
        v.push(x.finish(
            "((a+b)<<1)+c",
            y,
            &[a, b, c],
            Box::new(move |i| (i[0].wrapping_add(i[1]) << 1).wrapping_add(i[2]) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let ng = x.node(Op::Neg, &[a], w);
        let sh = x.shl(ng, 3, w);
        let s = x.add(sh, b, w);
        let y = x.add(s, c, w);
        v.push(x.finish(
            "((-a)<<3)+b+c",
            y,
            &[a, b, c],
            Box::new(move |i| {
                (i[0].wrapping_neg() << 3)
                    .wrapping_add(i[1])
                    .wrapping_add(i[2])
                    & m
            }),
        ));
    }
    {
        let mut x = B::new();
        let (b, c, d) = (x.sig(w), x.sig(w), x.sig(n));
        let se = x.ext(d, w, true);
        let s = x.add(c, se, w);
        let sh = x.shl(s, 1, w);
        let y = x.add(sh, b, w);
        v.push(x.finish(
            "((c+sext(d))<<1)+b",
            y,
            &[b, c, d],
            Box::new(move |i| (i[1].wrapping_add(sext(i[2], n, w)) << 1).wrapping_add(i[0]) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.add(a, b, w);
        let sh = x.shl(s, u64::from(w), w);
        let y = x.add(sh, c, w);
        v.push(x.finish("((a+b)<<w)+c", y, &[a, b, c], Box::new(move |i| i[2] & m)));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s1 = x.shl(a, 1, w);
        let s = x.shl(s1, 2, w);
        let t = x.add(s, b, w);
        let y = x.add(t, c, w);
        v.push(x.finish(
            "((a<<1)<<2)+b+c",
            y,
            &[a, b, c],
            Box::new(move |i| (i[0] << 3).wrapping_add(i[1]).wrapping_add(i[2]) & m),
        ));
    }
    // Extensions.
    {
        let mut x = B::new();
        let (c, d, e) = (x.sig(w), x.sig(n), x.sig(n));
        let zd = x.ext(d, w, false);
        let se = x.ext(e, w, true);
        let s = x.add(c, zd, w);
        let y = x.add(s, se, w);
        v.push(x.finish(
            "c+zext(d)+sext(e)",
            y,
            &[c, d, e],
            Box::new(move |i| {
                i[0].wrapping_add(i[1] & mask(n))
                    .wrapping_add(sext(i[2], n, w))
                    & m
            }),
        ));
    }
    {
        let mut x = B::new();
        let (b, c, d) = (x.sig(w), x.sig(w), x.sig(big));
        let se = x.ext(d, w, true);
        let s = x.sub(c, se, w);
        let y = x.add(s, b, w);
        v.push(x.finish(
            "c-sext(d)+b",
            y,
            &[b, c, d],
            Box::new(move |i| i[1].wrapping_sub(sext(i[2], big, w)).wrapping_add(i[0]) & m),
        ));
    }
    {
        // A shifted sign extension: the sign bit moves with the shift.
        let mut x = B::new();
        let (b, c, d) = (x.sig(w), x.sig(w), x.sig(n));
        let se = x.ext(d, w, true);
        let sh = x.shl(se, 1, w);
        let s = x.add(c, sh, w);
        let y = x.add(s, b, w);
        v.push(x.finish(
            "c+(sext(d)<<1)+b",
            y,
            &[b, c, d],
            Box::new(move |i| i[1].wrapping_add(sext(i[2], n, w) << 1).wrapping_add(i[0]) & m),
        ));
    }
    // Products.
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let p = x.mul(a, b, w);
        let y = x.add(p, c, w);
        v.push(x.finish(
            "a*b+c",
            y,
            &[a, b, c],
            Box::new(move |i| i[0].wrapping_mul(i[1]).wrapping_add(i[2]) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let p = x.mul(a, b, w);
        let y = x.sub(c, p, w);
        v.push(x.finish(
            "c-a*b",
            y,
            &[a, b, c],
            Box::new(move |i| i[2].wrapping_sub(i[0].wrapping_mul(i[1])) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let p = x.mul(a, b, w);
        let s = x.add(p, c, w);
        let y = x.node(Op::Neg, &[s], w);
        v.push(x.finish(
            "-(a*b+c)",
            y,
            &[a, b, c],
            Box::new(move |i| i[0].wrapping_mul(i[1]).wrapping_add(i[2]).wrapping_neg() & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let p = x.mul(a, b, w);
        let sh = x.shl(p, 1, w);
        let y = x.add(sh, c, w);
        v.push(x.finish(
            "(a*b<<1)+c",
            y,
            &[a, b, c],
            Box::new(move |i| (i[0].wrapping_mul(i[1]) << 1).wrapping_add(i[2]) & m),
        ));
    }
    // Constant factors: the shifted rows of the signed digits.
    for (name, kk) in [
        ("a*K+b+c", k),
        ("a*0+b+c", 0),
        ("a*1+b+c", 1),
        ("a*all-ones+b+c", m),
    ] {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let kc = x.konst(w, kk);
        let p = x.mul(a, kc, w);
        let s = x.add(p, b, w);
        let y = x.add(s, c, w);
        v.push(x.finish(
            name,
            y,
            &[a, b, c],
            Box::new(move |i| i[0].wrapping_mul(kk).wrapping_add(i[1]).wrapping_add(i[2]) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let kc = x.konst(w, k);
        let p = x.mul(kc, a, w);
        let s = x.sub(b, p, w);
        let y = x.add(s, c, w);
        v.push(x.finish(
            "b-K*a+c",
            y,
            &[a, b, c],
            Box::new(move |i| i[1].wrapping_sub(k.wrapping_mul(i[0])).wrapping_add(i[2]) & m),
        ));
    }
    // Products of sign extensions: Baugh-Wooley rows, n + k below the width and not.
    for (name, na, nb) in [
        ("sext*sext n+k<w", n, n),
        ("sext*sext n+k>=w", half, half),
        ("sext*sext n+k>w", half + 1, half),
    ] {
        if na >= w || nb >= w || na == 0 || nb == 0 {
            continue;
        }
        let mut x = B::new();
        let (c, d, e) = (x.sig(w), x.sig(na), x.sig(nb));
        let sd = x.ext(d, w, true);
        let se = x.ext(e, w, true);
        let p = x.mul(sd, se, w);
        let y = x.add(p, c, w);
        v.push(x.finish(
            name,
            y,
            &[c, d, e],
            Box::new(move |i| {
                sext(i[1], na, w)
                    .wrapping_mul(sext(i[2], nb, w))
                    .wrapping_add(i[0])
                    & m
            }),
        ));
    }
    {
        // A signed times an unsigned extension: no Baugh-Wooley, the unsigned rows.
        let mut x = B::new();
        let (c, d, e) = (x.sig(w), x.sig(n), x.sig(n));
        let sd = x.ext(d, w, true);
        let ze = x.ext(e, w, false);
        let p = x.mul(sd, ze, w);
        let y = x.sub(c, p, w);
        v.push(x.finish(
            "c-sext*zext",
            y,
            &[c, d, e],
            Box::new(move |i| i[0].wrapping_sub(sext(i[1], n, w).wrapping_mul(i[2] & mask(n))) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, d, e) = (x.sig(w), x.sig(w), x.sig(n), x.sig(n));
        let p = x.mul(a, b, w);
        let sd = x.ext(d, w, true);
        let se = x.ext(e, w, true);
        let q = x.mul(sd, se, w);
        let y = x.add(p, q, w);
        v.push(x.finish(
            "a*b+sext*sext",
            y,
            &[a, b, d, e],
            Box::new(move |i| {
                i[0].wrapping_mul(i[1])
                    .wrapping_add(sext(i[2], n, w).wrapping_mul(sext(i[3], n, w)))
                    & m
            }),
        ));
    }
    // A repeated leaf, and a value with another reader that ends the tree.
    {
        let mut x = B::new();
        let (a, b) = (x.sig(w), x.sig(w));
        let s = x.add(a, a, w);
        let y = x.add(s, b, w);
        v.push(x.finish(
            "a+a+b",
            y,
            &[a, b],
            Box::new(move |i| i[0].wrapping_add(i[0]).wrapping_add(i[1]) & m),
        ));
    }
    {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.add(a, b, w);
        let t = x.add(s, c, w);
        let y = x.node(Op::Xor, &[s, t], w);
        v.push(x.finish(
            "outside reader",
            y,
            &[a, b, c],
            Box::new(move |i| {
                let s = i[0].wrapping_add(i[1]) & m;
                (s ^ s.wrapping_add(i[2])) & m
            }),
        ));
    }
    {
        // Two operands: stays the adder it was.
        let mut x = B::new();
        let (a, b) = (x.sig(w), x.sig(w));
        let y = x.add(a, b, w);
        v.push(x.finish(
            "a+b",
            y,
            &[a, b],
            Box::new(move |i| i[0].wrapping_add(i[1]) & m),
        ));
    }
    v
}

/// The bits of every input, then the blast of the case: the AIG, the input bits, the x input
/// bits (empty without `with_x`) and the result.
pub struct Built {
    pub aig: Aig,
    pub v: Vec<Vec<Lit>>,
    pub x: Vec<Vec<Lit>>,
    pub out: Vec<XLit>,
}

pub fn build(case: &Case, rules: &Rules, enc: Encoding, with_x: bool) -> Built {
    let mut b = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    let (mut vs, mut xs) = (Vec::new(), Vec::new());
    for (k, s) in case.ins.iter().enumerate() {
        let w = case.m.sigs[s.index()].width;
        let v: Vec<Lit> = (0..w).map(|i| b.input(format!("v{k}_{i}"))).collect();
        let x: Vec<Lit> = if with_x {
            (0..w).map(|i| b.input(format!("x{k}_{i}"))).collect()
        } else {
            vec![Lit::FALSE; w as usize]
        };
        inputs.insert(
            *s,
            v.iter()
                .zip(&x)
                .map(|(&v, &x)| XLit { v, x })
                .collect::<Vec<_>>(),
        );
        vs.push(v);
        xs.push(x);
    }
    let r = comb_fused(&case.m, enc, rules, &mut b, &inputs, &[]).unwrap();
    let out = r.sigs[&case.out].clone();
    Built {
        aig: b.finish().unwrap(),
        v: vs,
        x: xs,
        out,
    }
}

fn word(v: &[u64], l: Lit) -> u64 {
    let w = v[(l.raw() >> 1) as usize];
    if l.raw() & 1 == 1 { !w } else { w }
}

/// The 64-lane word of every variable; the inputs are the first variables.
pub fn simulate(aig: &Aig, input: &mut dyn FnMut(u32) -> u64) -> Vec<u64> {
    let mut v = vec![0u64; aig.num_vars() as usize + 1];
    for var in 1..=aig.num_vars() {
        v[var as usize] = match aig.node(var).unwrap() {
            ANode::Input(_) => input(var),
            ANode::And(x, y) => word(&v, x) & word(&v, y),
            ANode::Latch(_) => 0,
        };
    }
    v
}

/// The value of the bits `l` in lane `k`.
pub fn lane(v: &[u64], l: &[Lit], k: usize) -> u64 {
    l.iter()
        .enumerate()
        .fold(0, |acc, (i, x)| acc | (word(v, *x) >> k & 1) << i)
}

pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// The number of input bits of a case.
pub fn input_bits(case: &Case) -> usize {
    case.ins
        .iter()
        .map(|s| case.m.sigs[s.index()].width as usize)
        .sum()
}

/// Checks the fused circuit and the chain against the reference on the patterns of `rounds`
/// rounds of 64 lanes: every input assignment (`exhaustive`, at most 24 input bits) or random.
pub fn values_of_case(
    case: &Case,
    w: u32,
    rules: &Rules,
    exhaustive: bool,
    rounds: usize,
) -> Result<(), String> {
    let fused = build(case, rules, Encoding::Two, false);
    let chain = build(case, &rules.with_fuse_sums(false), Encoding::Two, false);
    let total: usize = fused.v.iter().map(Vec::len).sum();
    if exhaustive && total > 24 {
        return Err(format!(
            "{}: {total} input bits are too many to enumerate",
            case.name
        ));
    }
    let rounds = if exhaustive {
        (1usize << total).div_ceil(64)
    } else {
        rounds
    };
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ u64::from(w));
    for r in 0..rounds {
        let words: Vec<u64> = (0..64 * 4).map(|_| rng.next()).collect();
        for (side, b) in [("fused", &fused), ("chain", &chain)] {
            let v = simulate(&b.aig, &mut |var| {
                let i = var as usize - 1;
                if exhaustive {
                    if i < 6 {
                        [
                            0xaaaa_aaaa_aaaa_aaaa,
                            0xcccc_cccc_cccc_cccc,
                            0xf0f0_f0f0_f0f0_f0f0,
                            0xff00_ff00_ff00_ff00,
                            0xffff_0000_ffff_0000,
                            0xffff_ffff_0000_0000,
                        ][i]
                    } else if r >> (i - 6) & 1 == 1 {
                        u64::MAX
                    } else {
                        0
                    }
                } else {
                    words[i % words.len()] ^ (i as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15)
                }
            });
            let lanes = if exhaustive && total < 6 {
                1usize << total
            } else {
                64
            };
            for k in 0..lanes {
                let vals: Vec<u64> = b.v.iter().map(|l| lane(&v, l, k)).collect();
                let got = lane(&v, &b.out.iter().map(|x| x.v).collect::<Vec<_>>(), k);
                let want = (case.eval)(&vals);
                if got != want {
                    return Err(format!(
                        "{} at {w} bits, {side}: inputs {vals:?} give {got:#x}, the reference {want:#x}",
                        case.name
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Every sum, exhaustive to 4 bits and random to 64.
///
/// # Errors
///
/// The first difference from the reference.
pub fn check_fused_sums_values(rules: &Rules) -> Result<(), String> {
    for w in 3..=4 {
        for case in cases(w) {
            values_of_case(&case, w, rules, true, 0)?;
        }
    }
    for w in [5, 8, 16, 31, 32, 63, 64] {
        for case in cases(w) {
            values_of_case(&case, w, rules, false, 24)?;
        }
    }
    Ok(())
}

/// With x on the inputs the fused sum has the x rail of the chain, bit for bit: x in any
/// placed bit of any leaf makes every result bit x, and an x bit that a constant shift drops
/// does not.
///
/// # Errors
///
/// The first difference from the chain.
pub fn check_fused_sums_x_rails_match_the_chain(rules: &Rules) -> Result<(), String> {
    for w in [3u32, 4, 8, 16, 33] {
        for case in cases(w) {
            let fused = build(&case, rules, Encoding::Dual, true);
            let chain = build(&case, &rules.with_fuse_sums(false), Encoding::Dual, true);
            // The x inputs in order; a round either draws sparse x at random or, in the
            // single-bit rounds, gives lane `l` of round `r` exactly the x input `64 r + l`.
            let xvars: Vec<u32> = fused
                .aig
                .inputs()
                .filter(|(name, _)| name.starts_with('x'))
                .map(|(_, v)| v)
                .collect();
            let single = xvars.len().div_ceil(64);
            let mut rng = Rng(0x2545_f491_4f6c_dd1d ^ u64::from(w));
            for round in 0..24 + single {
                let words: Vec<u64> = (0..4096).map(|_| rng.next()).collect();
                let run = |b: &Built| {
                    simulate(&b.aig, &mut |var| {
                        let i = var as usize - 1;
                        let wv = words[i % words.len()];
                        match xvars.iter().position(|v| *v == var) {
                            None => wv,
                            Some(o) if round >= 24 => {
                                let at = (round - 24) * 64;
                                if (at..at + 64).contains(&o) {
                                    1u64 << (o - at)
                                } else {
                                    0
                                }
                            }
                            Some(_) => {
                                wv & words[(i * 7 + 3) % words.len()]
                                    & words[(i * 11 + 5) % words.len()]
                            }
                        }
                    })
                };
                let (vf, vc) = (run(&fused), run(&chain));
                for k in 0..64 {
                    for (i, (f, c)) in fused.out.iter().zip(&chain.out).enumerate() {
                        let (xf, xc) = (word(&vf, f.x) >> k & 1, word(&vc, c.x) >> k & 1);
                        if xf != xc {
                            return Err(format!(
                                "{} at {w} bits: the x of result bit {i} is {xf} fused, {xc} in the chain (round {round}, lane {k})",
                                case.name
                            ));
                        }
                        if xf == 0 && (word(&vf, f.v) ^ word(&vc, c.v)) >> k & 1 == 1 {
                            return Err(format!("{} at {w} bits: bit {i} differs", case.name));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// In the two-valued encoding a result bit that may be x is a fresh free input, one per bit,
/// and the value when no x is set.
///
/// # Errors
///
/// A wrong count of free inputs or value.
pub fn check_fused_sums_two_valued_free_bits(rules: &Rules) -> Result<(), String> {
    let w = 8u32;
    let case = &cases(w)[0];
    // An x source on one bit of one operand: an `XLit` with a real x literal, as a division
    // by zero gives upstream.
    let mut b = AigBuilder::new();
    let mut inputs = BTreeMap::new();
    let mut vs = Vec::new();
    let xin = b.input("x_src");
    for (k, s) in case.ins.iter().enumerate() {
        let bits: Vec<Lit> = (0..w).map(|i| b.input(format!("v{k}_{i}"))).collect();
        let xs: Vec<Lit> = (0..w)
            .map(|i| if k == 1 && i == 0 { xin } else { Lit::FALSE })
            .collect();
        inputs.insert(
            *s,
            bits.iter()
                .zip(&xs)
                .map(|(&v, &x)| XLit { v, x })
                .collect::<Vec<_>>(),
        );
        vs.push(bits);
    }
    let r = comb_fused(&case.m, Encoding::Two, rules, &mut b, &inputs, &[]).unwrap();
    let out = r.sigs[&case.out].clone();
    let aig = b.finish().unwrap();
    let free: Vec<u32> = aig
        .inputs()
        .filter(|(n, _)| n.starts_with("arith_free_"))
        .map(|(_, v)| v)
        .collect();
    if free.len() != w as usize {
        return Err(format!("{} free inputs for {w} result bits", free.len()));
    }
    if out.iter().any(|x| x.x != Lit::FALSE) {
        return Err("the two-valued result has an x rail".to_owned());
    }
    let mut rng = Rng(0x1234_5678_9abc_def1);
    for _ in 0..8 {
        let words: Vec<u64> = (0..2048).map(|_| rng.next()).collect();
        let xw = words[0];
        let v = simulate(&aig, &mut |var| {
            if var == xin.var() {
                xw
            } else {
                words[var as usize % words.len()]
            }
        });
        for k in 0..64 {
            let vals: Vec<u64> = vs.iter().map(|l| lane(&v, l, k)).collect();
            let got = lane(&v, &out.iter().map(|x| x.v).collect::<Vec<_>>(), k);
            if xw >> k & 1 == 0 {
                let want = (case.eval)(&vals);
                if got != want {
                    return Err(format!("defined: {vals:?} give {got:#x}, not {want:#x}"));
                }
            } else {
                for (i, f) in free.iter().enumerate() {
                    if got >> i & 1 != v[*f as usize] >> k & 1 {
                        return Err(format!("with x set, bit {i} is not the free input"));
                    }
                }
            }
        }
    }
    Ok(())
}

/// A hash of the structure of the circuit: every gate in creation order, the result literals.
pub fn fingerprint(b: &Built) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut put = |x: u64| {
        h ^= x;
        h = h.wrapping_mul(0x100_0000_01b3);
    };
    for var in 1..=b.aig.num_vars() {
        match b.aig.node(var).unwrap() {
            ANode::Input(_) => put(0),
            ANode::And(x, y) => {
                put(u64::from(x.raw()));
                put(u64::from(y.raw()));
            }
            ANode::Latch(_) => put(1),
        }
    }
    for o in &b.out {
        put(u64::from(o.v.raw()));
    }
    h
}

/// The pinned structures: the term order, the rows and the counters of four sums at 8 bits
/// are the ones synthesis builds (`tests/it/drift` of `sc-app` compares the shapes; this pins
/// the gates). A change that is meant updates the numbers with the rules page.
pub const PINNED: &[(&str, u64)] = &[
    ("a+b+c", 0x2e39_ab52_d801_6c41),
    ("a*b+c", 0xe8f5_9417_6b24_aa56),
    ("(a<<2)+b-c", 0x245c_e5e1_6e55_1dca),
    ("sext*sext n+k<w", 0xeb2a_f113_6ddd_df9c),
];

/// Every pinned sum has the pinned structure.
///
/// # Errors
///
/// The first sum whose structure differs.
pub fn check_fused_sums_structure_is_pinned(rules: &Rules) -> Result<(), String> {
    let all = cases(8);
    for (name, want) in PINNED {
        let case = all.iter().find(|c| c.name == *name).unwrap();
        let got = fingerprint(&build(case, rules, Encoding::Two, false));
        if got != *want {
            return Err(format!(
                "{name}: structure {got:#018x}, pinned {want:#018x}"
            ));
        }
    }
    Ok(())
}

/// The sum with wiring that changes nothing in the middle of the tree has the circuit of the
/// sum without it: a one-operand concatenation, a whole-width slice, a replication once.
///
/// # Errors
///
/// A different structure or value.
pub fn check_fused_sums_look_through_wiring(rules: &Rules) -> Result<(), String> {
    let w = 8u32;
    let base = &cases(w)[0];
    let plain = fingerprint(&build(base, rules, Encoding::Two, false));
    for wrap in 0..3 {
        let mut x = B::new();
        let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
        let s = x.add(a, b, w);
        let wrapped = match wrap {
            0 => x.node(Op::Concat, &[s], w),
            1 => x.node(Op::Slice { lo: 0, width: w }, &[s], w),
            _ => x.node(Op::Repl(1), &[s], w),
        };
        let wrapped = x.node(Op::Concat, &[wrapped], w);
        let y = x.add(wrapped, c, w);
        let case = x.finish(
            "wrapped",
            y,
            &[a, b, c],
            Box::new(move |i| i[0].wrapping_add(i[1]).wrapping_add(i[2]) & mask(w)),
        );
        let got = fingerprint(&build(&case, rules, Encoding::Two, false));
        if got != plain {
            return Err(format!(
                "wiring kind {wrap}: structure {got:#x}, without it {plain:#x}"
            ));
        }
        values_of_case(&case, w, rules, false, 8)?;
    }
    // A wrapper that something else reads is a leaf: a sum with a second reader of the wire
    // keeps its value (the structure is the one of an outside reader).
    let mut x = B::new();
    let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
    let s = x.add(a, b, w);
    let wr = x.node(Op::Concat, &[s], w);
    let t = x.add(wr, c, w);
    let y = x.node(Op::Xor, &[wr, t], w);
    let case = x.finish(
        "wrapped, two readers",
        y,
        &[a, b, c],
        Box::new(move |i| {
            let s = i[0].wrapping_add(i[1]) & mask(w);
            (s ^ s.wrapping_add(i[2])) & mask(w)
        }),
    );
    values_of_case(&case, w, rules, false, 8)
}

/// A signal that the caller reads outside the nodes (a register, a cell pin) is never inside a
/// tree: it keeps its value, and the sum that reads it is the chain through it.
///
/// # Errors
///
/// A missing value, or a value for a signal inside a tree.
pub fn check_fused_sums_external_readers_end_a_tree(rules: &Rules) -> Result<(), String> {
    let w = 8u32;
    let mut x = B::new();
    let (a, b, c) = (x.sig(w), x.sig(w), x.sig(w));
    let inner = x.add(a, b, w);
    let y = x.add(inner, c, w);
    let case = x.finish(
        "a+b read outside",
        y,
        &[a, b, c],
        Box::new(move |i| i[0].wrapping_add(i[1]).wrapping_add(i[2]) & mask(w)),
    );
    let build_with = |external: &[SigId]| {
        let mut bld = AigBuilder::new();
        let mut inputs = BTreeMap::new();
        for (k, s) in case.ins.iter().enumerate() {
            let bits: Vec<XLit> = (0..w)
                .map(|i| XLit::defined(bld.input(format!("v{k}_{i}"))))
                .collect();
            inputs.insert(*s, bits);
        }
        comb_fused(&case.m, Encoding::Two, rules, &mut bld, &inputs, external).unwrap()
    };
    if build_with(&[]).sigs.contains_key(&inner) {
        return Err("a value read once inside the tree has a value".to_owned());
    }
    if !build_with(&[inner]).sigs.contains_key(&inner) {
        return Err("a value read outside the nodes has no value".to_owned());
    }
    values_of_case(&case, w, rules, false, 8)
}

/// A z that reaches the operand of a fused sum is refused as in the chain of ops, also when a
/// constant shift of the width or more drops the addend, and also when it enters through a
/// leaf of the tree.
///
/// # Errors
///
/// A sum that is accepted, or refused with another kind.
pub fn check_fused_sums_z_operands_are_refused(rules: &Rules) -> Result<(), String> {
    use sc_equiv_model::ir::Bit4;
    let w = 8u32;
    for (name, dropped) in [("(z<<w)+b+c", true), ("(z+b)+c", false)] {
        let mut x = B::new();
        let (b, c) = (x.sig(w), x.sig(w));
        let z = x.node(Op::Const(Bits4::repeat(Bit4::Z, w)), &[], w);
        let first = if dropped {
            x.shl(z, u64::from(w), w)
        } else {
            z
        };
        let s = x.add(first, b, w);
        let y = x.add(s, c, w);
        let case = x.finish(name, y, &[b, c], Box::new(|_| 0));
        let blast = |on: bool| {
            let mut bld = AigBuilder::new();
            let mut inputs = BTreeMap::new();
            for (k, sg) in case.ins.iter().enumerate() {
                let bits: Vec<XLit> = (0..w)
                    .map(|i| XLit::defined(bld.input(format!("v{k}_{i}"))))
                    .collect();
                inputs.insert(*sg, bits);
            }
            comb_fused(
                &case.m,
                Encoding::Two,
                &rules.with_fuse_sums(on),
                &mut bld,
                &inputs,
                &[],
            )
        };
        let (fused, chain) = (blast(true), blast(false));
        match (&fused, &chain) {
            (Err(f), Err(c)) if std::mem::discriminant(f) == std::mem::discriminant(c) => {}
            _ => {
                return Err(format!(
                    "{name}: fused gives {:?}, the chain {:?}",
                    fused.map(|_| ()),
                    chain.map(|_| ())
                ));
            }
        }
    }
    Ok(())
}
