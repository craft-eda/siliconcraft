//! The architectures of `*` (`blast::mul`): `dadda_bk` equals the array and the product, and
//! it has the internal points of the page "Multiplier architecture".

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::cast_possible_truncation,
    reason = "test code: short names of the page, widths below 64"
)]

use sc_equiv_model::aig::aig::Node;
use sc_equiv_model::aig::{Aig, AigBuilder, Lit};
use sc_equiv_model::blast::mul::{MulArch, dadda_bk};
use sc_equiv_model::blast::{Encoding, XLit, arith};
use sc_equiv_model::ir::Op;
use sc_equiv_model::rules::Rules;

/// How an operand is made from inputs.
#[derive(Clone, Copy, Debug)]
enum Shape {
    /// Every bit an input.
    Plain,
    /// `n` input bits, the bits above copies of bit `n - 1`.
    Sext(usize),
    /// `n` input bits, the bits above the constant 0.
    Zext(usize),
    /// `n` input bits, the bits above the constant 1.
    Ones(usize),
    /// A constant.
    Const(u64),
}

/// The bits of an operand of width `w`.
fn operand(b: &mut AigBuilder, name: &str, w: usize, s: Shape) -> Vec<Lit> {
    match s {
        Shape::Plain => (0..w).map(|i| b.input(format!("{name}{i}"))).collect(),
        Shape::Sext(n) | Shape::Zext(n) | Shape::Ones(n) => {
            let low: Vec<Lit> = (0..n).map(|i| b.input(format!("{name}{i}"))).collect();
            let fill = match s {
                Shape::Sext(_) => low[n - 1],
                Shape::Ones(_) => Lit::TRUE,
                _ => Lit::FALSE,
            };
            (0..w).map(|i| if i < n { low[i] } else { fill }).collect()
        }
        Shape::Const(c) => (0..w)
            .map(|i| {
                if c >> i & 1 == 1 {
                    Lit::TRUE
                } else {
                    Lit::FALSE
                }
            })
            .collect(),
    }
}

/// The product of both architectures through the blaster, on shared operands.
struct Both {
    aig: Aig,
    a: Vec<Lit>,
    b: Vec<Lit>,
    dadda: Vec<Lit>,
    array: Vec<Lit>,
}

fn blast_mul(b: &mut AigBuilder, a: &[Lit], c: &[Lit], arch: MulArch) -> Vec<Lit> {
    let xa: Vec<XLit> = a.iter().map(|&l| XLit::defined(l)).collect();
    let xc: Vec<XLit> = c.iter().map(|&l| XLit::defined(l)).collect();
    let rules = Rules::exact().with_mul(arch);
    let out = arith::blast(
        &Op::Mul,
        &[&xa, &xc],
        u32::try_from(a.len()).unwrap(),
        Encoding::Two,
        &rules,
        b,
    )
    .unwrap();
    out.iter().map(|x| x.v).collect()
}

fn both(w: usize, sa: Shape, sb: Shape) -> Both {
    let mut b = AigBuilder::new();
    let a = operand(&mut b, "a", w, sa);
    let c = operand(&mut b, "b", w, sb);
    let dadda = blast_mul(&mut b, &a, &c, MulArch::DaddaBk);
    let array = blast_mul(&mut b, &a, &c, MulArch::Array);
    Both {
        aig: b.finish().unwrap(),
        a,
        b: c,
        dadda,
        array,
    }
}

/// The 64-pattern word of every variable, with the words of the inputs from `input`.
fn simulate(aig: &Aig, input: &mut dyn FnMut(u32) -> u64) -> Vec<u64> {
    let mut v = vec![0u64; aig.num_vars() as usize + 1];
    for var in 1..=aig.num_vars() {
        v[var as usize] = match aig.node(var).unwrap() {
            Node::Input(_) => input(var),
            Node::And(x, y) => word(&v, x) & word(&v, y),
            Node::Latch(_) => 0,
        };
    }
    v
}

fn word(v: &[u64], l: Lit) -> u64 {
    let w = v[(l.raw() >> 1) as usize];
    if l.raw() & 1 == 1 { !w } else { w }
}

/// The value of the bits `l` in pattern `k`.
fn value(v: &[u64], l: &[Lit], k: usize) -> u64 {
    l.iter()
        .enumerate()
        .fold(0, |acc, (i, x)| acc | (word(v, *x) >> k & 1) << i)
}

fn mask(w: usize) -> u64 {
    if w >= 64 { u64::MAX } else { (1 << w) - 1 }
}

/// A fixed-seed pattern stream (xorshift64).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Checks both architectures against the product on `rounds` rounds of 64 patterns, the input
/// words from `input` (round, variable). Returns the number of patterns.
fn check(t: &Both, w: usize, rounds: usize, input: &mut dyn FnMut(usize, u32) -> u64) -> usize {
    for r in 0..rounds {
        let v = simulate(&t.aig, &mut |var| input(r, var));
        for k in 0..64 {
            let (x, y) = (value(&v, &t.a, k), value(&v, &t.b, k));
            let p = x.wrapping_mul(y) & mask(w);
            assert_eq!(value(&v, &t.dadda, k), p, "dadda_bk {x} * {y} at {w}");
            assert_eq!(value(&v, &t.array, k), p, "array {x} * {y} at {w}");
        }
    }
    rounds * 64
}

/// Every assignment of the inputs (at most 16), 64 per round.
fn exhaustive(t: &Both, w: usize) {
    let n = t.aig.num_inputs();
    assert!(n <= 16);
    let rounds = (1usize << n).div_ceil(64);
    check(t, w, rounds, &mut |r, var| {
        // Input `var` is the input with index `var - 1` (inputs come first).
        let i = var as usize - 1;
        (0..64).fold(0, |acc, k| acc | (((r * 64 + k) >> i & 1) as u64) << k)
    });
}

fn shapes(w: usize) -> Vec<Shape> {
    let mut s = vec![Shape::Plain];
    for n in 1..w {
        s.push(Shape::Sext(n));
        s.push(Shape::Zext(n));
        s.push(Shape::Ones(n));
    }
    s
}

#[test]
fn dadda_bk_equals_the_array_and_the_product_on_every_input_to_8x8() {
    // The soundness evidence of the gold multiplier: synthesis follows the same page, so a
    // fault of the page would cancel in the miter; the array and the product catch it.
    let mut cases = 0;
    for w in 1..=8usize {
        for &sa in &shapes(w) {
            for &sb in &shapes(w) {
                exhaustive(&both(w, sa, sb), w);
                cases += 1;
            }
            for c in 0..1u64 << w {
                exhaustive(&both(w, sa, Shape::Const(c)), w);
                exhaustive(&both(w, Shape::Const(c), sa), w);
                cases += 2;
            }
        }
    }
    // A square and the product with the complement: the folds `a & a` and `a & !a` of the
    // partial products.
    for w in 1..=8usize {
        for invert in [false, true] {
            let mut b = AigBuilder::new();
            let a = operand(&mut b, "a", w, Shape::Plain);
            let c: Vec<Lit> = a.iter().map(|&l| if invert { !l } else { l }).collect();
            let dadda = blast_mul(&mut b, &a, &c, MulArch::DaddaBk);
            let array = blast_mul(&mut b, &a, &c, MulArch::Array);
            let t = Both {
                aig: b.finish().unwrap(),
                a,
                b: c,
                dadda,
                array,
            };
            exhaustive(&t, w);
            cases += 1;
        }
    }
    assert!(cases > 1000, "{cases}");
}

#[test]
fn dadda_bk_equals_the_array_on_random_patterns_to_64_bits() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let cases = [
        (17, Shape::Plain, Shape::Plain),
        (34, Shape::Sext(17), Shape::Sext(17)),
        (32, Shape::Plain, Shape::Plain),
        (64, Shape::Sext(32), Shape::Sext(32)),
        (32, Shape::Zext(17), Shape::Sext(9)),
        (32, Shape::Plain, Shape::Const(0x0f0f_00ff)),
        (17, Shape::Const(0x1_5555), Shape::Plain),
        // Columns of 64 bits: the targets 42 and 63 of the series.
        (64, Shape::Plain, Shape::Plain),
        (64, Shape::Ones(40), Shape::Sext(1)),
        (64, Shape::Sext(63), Shape::Sext(63)),
        (64, Shape::Const(0xb6db_6db6_db6d_b6db), Shape::Plain),
    ];
    for (w, sa, sb) in cases {
        let t = both(w, sa, sb);
        let n = check(&t, w, 16, &mut |_, _| rng.next());
        assert_eq!(n, 1024);
    }
}

// ---- the page, written as a reference on signatures --------------------------------------

/// A bit of the reference: a constant or the 64-pattern word of a signal.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Bit {
    K(bool),
    S(u64),
}

impl Bit {
    fn word(self) -> u64 {
        match self {
            Bit::K(true) => u64::MAX,
            Bit::K(false) => 0,
            Bit::S(w) => w,
        }
    }
    fn not(self) -> Bit {
        match self {
            Bit::K(k) => Bit::K(!k),
            Bit::S(w) => Bit::S(!w),
        }
    }
}

/// The page on signatures. `newest_first` is the mutation: the counters take the youngest
/// bits of a column. Every counter output, inner point and adder carry it makes is kept in
/// `points`.
struct Page {
    newest_first: bool,
    points: Vec<u64>,
}

impl Page {
    fn pp(a: Bit, b: Bit) -> Bit {
        match (a, b) {
            (Bit::K(false), _) | (_, Bit::K(false)) => Bit::K(false),
            (Bit::K(true), x) | (x, Bit::K(true)) => x,
            (Bit::S(x), Bit::S(y)) if x == !y => Bit::K(false),
            (Bit::S(x), Bit::S(y)) => Bit::S(x & y),
        }
    }

    fn place(cols: &mut [Vec<Bit>], k: &mut u64, c: usize, b: Bit) {
        match b {
            _ if c >= cols.len() => {}
            Bit::K(false) => {}
            Bit::K(true) => *k = k.wrapping_add(1 << c),
            Bit::S(_) => cols[c].push(b),
        }
    }

    fn unsigned(&mut self, a: &[Bit], b: &[Bit]) {
        let w = a.len();
        let mut cols = vec![Vec::new(); w];
        let mut k = 0;
        for i in 0..w {
            for j in 0..w - i {
                Self::place(&mut cols, &mut k, i + j, Self::pp(a[i], b[j]));
            }
        }
        self.sum(cols, k);
    }

    fn baugh_wooley(&mut self, a: &[Bit], b: &[Bit], n: usize, kk: usize) {
        let m = a.len().min(n + kk);
        let mut cols = vec![Vec::new(); m];
        let mut k = 0u64;
        for i in 0..n {
            for j in 0..kk {
                if i + j < m {
                    let p = Self::pp(a[i], b[j]);
                    let complement = (i == n - 1) != (j == kk - 1);
                    let p = if complement { p.not() } else { p };
                    Self::place(&mut cols, &mut k, i + j, p);
                }
            }
        }
        for c in [kk - 1, n - 1, n + kk - 1] {
            if c < m {
                k = k.wrapping_add(1 << c);
            }
        }
        self.sum(cols, k);
    }

    fn sum(&mut self, mut cols: Vec<Vec<Bit>>, k: u64) {
        for (c, col) in cols.iter_mut().enumerate() {
            if k >> c & 1 == 1 {
                col.push(Bit::K(true));
            }
        }
        loop {
            let h = cols.iter().map(Vec::len).max().unwrap_or(0);
            if h <= 2 {
                break;
            }
            let mut d = 2;
            while d * 3 / 2 < h {
                d = d * 3 / 2;
            }
            cols = self.stage(cols, d);
        }
        let row = |r: usize| -> Vec<Bit> {
            cols.iter()
                .map(|c| c.get(r).copied().unwrap_or(Bit::K(false)))
                .collect()
        };
        self.adder(&row(0), &row(1));
    }

    fn stage(&mut self, cols: Vec<Vec<Bit>>, d: usize) -> Vec<Vec<Bit>> {
        let mut next = Vec::new();
        let mut carries = Vec::new();
        for mut col in cols {
            if self.newest_first {
                col.reverse();
            }
            let incoming: Vec<Bit> = std::mem::take(&mut carries);
            let h = col.len();
            let (mut n, mut at, mut sums) = (h + incoming.len(), 0, Vec::new());
            while n > d && h - at >= 2 {
                let (x, y) = (col[at].word(), col[at + 1].word());
                let (s, c) = if n == d + 1 || h - at < 3 {
                    at += 2;
                    n -= 1;
                    (x ^ y, x & y)
                } else {
                    let z = col[at + 2].word();
                    at += 3;
                    n -= 2;
                    // The inner point `t = x ^ y` of the full adder.
                    self.points.push(x ^ y);
                    (x ^ y ^ z, x & y | z & (x ^ y))
                };
                self.points.extend([s, c]);
                sums.push(Bit::S(s));
                carries.push(Bit::S(c));
            }
            let mut out = col[at..].to_vec();
            if self.newest_first {
                out.reverse();
            }
            out.extend(incoming);
            out.extend(sums);
            next.push(out);
        }
        next
    }

    /// The carries of the Brent-Kung adder (carry-in 0) into bits 1 to `w - 1`: the group
    /// generate of `0..=i`.
    fn adder(&mut self, a: &[Bit], b: &[Bit]) {
        let mut g = 0u64;
        for (x, y) in a.iter().zip(b).take(a.len() - 1) {
            let (x, y) = (x.word(), y.word());
            g = x & y | (x ^ y) & g;
            self.points.push(g);
        }
    }
}

/// The share of the points of the page that the gold AIG of `w`-bit `*` has, as a node or
/// its complement (constants left out): (found, total).
fn shared_points(w: usize, sa: Shape, sb: Shape, newest_first: bool) -> (usize, usize) {
    let mut b = AigBuilder::new();
    let a = operand(&mut b, "a", w, sa);
    let c = operand(&mut b, "b", w, sb);
    let _ = dadda_bk(&mut b, &a, &c);
    let aig = b.finish().unwrap();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let v = simulate(&aig, &mut |_| rng.next());
    let bits = |l: &[Lit]| -> Vec<Bit> {
        l.iter()
            .map(|&x| match x {
                Lit::FALSE => Bit::K(false),
                Lit::TRUE => Bit::K(true),
                _ => Bit::S(word(&v, x)),
            })
            .collect()
    };
    let (ra, rb) = (bits(&a), bits(&c));
    let mut page = Page {
        newest_first,
        points: Vec::new(),
    };
    match (sa, sb) {
        (Shape::Sext(n), Shape::Sext(k)) => page.baugh_wooley(&ra, &rb, n, k),
        _ => page.unsigned(&ra, &rb),
    }
    let mut have: Vec<u64> = v.iter().flat_map(|&x| [x, !x]).collect();
    have.sort_unstable();
    let points: Vec<u64> = page
        .points
        .iter()
        .copied()
        .filter(|&p| p != 0 && p != u64::MAX)
        .collect();
    let found = points
        .iter()
        .filter(|p| have.binary_search(p).is_ok())
        .count();
    (found, points.len())
}

#[test]
fn gold_has_every_counter_and_carry_of_the_page() {
    for (w, sa, sb) in [
        (6, Shape::Plain, Shape::Plain),
        (8, Shape::Plain, Shape::Plain),
        (12, Shape::Sext(6), Shape::Sext(6)),
        (16, Shape::Sext(8), Shape::Sext(5)),
        (8, Shape::Zext(5), Shape::Plain),
    ] {
        let (found, total) = shared_points(w, sa, sb, false);
        assert!(total > 2 * w, "{w}: {total} points");
        assert_eq!(found, total, "{w} {sa:?} {sb:?}");
    }
}

#[test]
fn a_wrong_counter_order_moves_the_points() {
    // The mutation control of the structure test: counters that take the youngest bits first
    // are not the page, and gold lacks their points.
    for (w, sa, sb) in [
        (8, Shape::Plain, Shape::Plain),
        (12, Shape::Sext(6), Shape::Sext(6)),
    ] {
        let (found, total) = shared_points(w, sa, sb, true);
        assert!(
            found < total,
            "{w}: the mutated order still matches ({found}/{total})"
        );
    }
}
