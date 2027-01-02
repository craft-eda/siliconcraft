//! Generated sums of products `a * b + c` modulo `2^w` in several architectures, with errors.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests unwrap, and a, b, x, y name literals"
)]

use craft_prove::{Cone, Goal, Lit};

/// The rows of partial products.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Rows {
    /// One AND for each pair of bits, with corrected signs (Baugh and Wooley).
    And,
    /// Radix-4 Booth digits.
    Booth,
}

/// The counter tree.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Tree {
    Dadda,
    /// Full adders on the oldest signals of a column.
    Wallace,
    /// One row after the other.
    Array,
}

/// The final adder.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Final {
    Ripple,
    BrentKung,
    KoggeStone,
    Sklansky,
}

/// How a circuit is built.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Arch {
    pub(crate) rows: Rows,
    pub(crate) tree: Tree,
    pub(crate) last: Final,
    /// Counters in other gates: the sum as four minterms, the carry as three products.
    pub(crate) minterms: bool,
    /// The addend goes into the tree; else a second adder adds it.
    pub(crate) fused: bool,
}

/// An error at the place of this number. The rare ones are wrong under one assignment of the
/// leaves only ([`rare_value`]), which no random pattern meets.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Fault {
    None,
    /// A partial product reads the next bit of the operand.
    Product(usize),
    /// A partial product is complemented; for the top ones that is a wrong sign.
    Flip(usize),
    /// The carry of a counter is 0.
    LostCarry(usize),
    /// A carry of the final adder is that of the bit alone.
    Prefix(usize),
    RareProduct(usize),
    RareCarry(usize),
    RarePrefix(usize),
}

/// What to compute.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Shape {
    /// The bits of each factor.
    pub(crate) n: usize,
    /// The bits of the result.
    pub(crate) w: usize,
    /// The bits of the addend, 0 for none.
    pub(crate) c: usize,
    pub(crate) signed: bool,
}

/// The value of leaf `i` in the one assignment of a rare fault.
pub(crate) fn rare_value(i: usize) -> bool {
    craft_sim::mix(i as u64 + 4242) & 1 == 1
}

/// The number of places of each kind of fault: partial products, counters, prefix cells.
pub(crate) type Places = [usize; 3];

struct Build<'a> {
    cone: &'a mut Cone,
    leaves: &'a [Lit],
    arch: Arch,
    fault: Fault,
    places: Places,
}

impl Build<'_> {
    /// An AND without constants where that needs no gate.
    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        match (a, b) {
            (Lit::FALSE, _) | (_, Lit::FALSE) => Lit::FALSE,
            (Lit::TRUE, x) | (x, Lit::TRUE) => x,
            _ => self.cone.and(a, b).unwrap(),
        }
    }

    fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.and(!a, !b)
    }

    fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        for (x, y) in [(a, b), (b, a)] {
            if x.node() == 0 {
                return y.flip(x.is_compl());
            }
        }
        self.cone.xor(a, b).unwrap()
    }

    /// `l`, wrong under the rare assignment.
    fn rare(&mut self, l: Lit) -> Lit {
        let mut all = Lit::TRUE;
        for (i, &x) in self.leaves.iter().enumerate() {
            all = self.and(all, x.flip(!rare_value(i)));
        }
        self.xor(l, all)
    }

    /// The carry of a counter, with its fault.
    fn carry(&mut self, k: Lit) -> Lit {
        self.places[1] += 1;
        let at = self.places[1];
        if self.fault == Fault::LostCarry(at) {
            Lit::FALSE
        } else if self.fault == Fault::RareCarry(at) {
            self.rare(k)
        } else {
            k
        }
    }

    fn full(&mut self, a: Lit, b: Lit, c: Lit) -> (Lit, Lit) {
        let (s, k) = if self.arch.minterms {
            let m = [1, 2, 4, 7].map(|i| {
                let x = self.and(a.flip(i & 1 == 0), b.flip(i >> 1 & 1 == 0));
                self.and(x, c.flip(i >> 2 == 0))
            });
            let (p, q) = (self.or(m[0], m[1]), self.or(m[2], m[3]));
            let (x, y, z) = (self.and(a, b), self.and(a, c), self.and(b, c));
            let t = self.or(y, z);
            (self.or(p, q), self.or(x, t))
        } else {
            let p = self.xor(a, b);
            let (g, t) = (self.and(a, b), self.and(p, c));
            (self.xor(p, c), self.or(g, t))
        };
        (s, self.carry(k))
    }

    fn half(&mut self, a: Lit, b: Lit) -> (Lit, Lit) {
        let (s, k) = (self.xor(a, b), self.and(a, b));
        (s, self.carry(k))
    }

    fn put(&mut self, cols: &mut [Vec<Lit>], k: usize, l: Lit) {
        if k >= cols.len() || l == Lit::FALSE {
            return;
        }
        self.places[0] += 1;
        let at = self.places[0];
        cols[k].push(if self.fault == Fault::Flip(at) {
            !l
        } else if self.fault == Fault::RareProduct(at) {
            self.rare(l)
        } else {
            l
        });
    }

    /// The partial products by column. The constants of the signs come as one number.
    fn rows(&mut self, [a, b]: [&[Lit]; 2], signed: bool, w: usize) -> Vec<Vec<Lit>> {
        let mut cols = vec![Vec::new(); w];
        let (n, m) = (a.len(), b.len());
        let mut ones: Vec<usize> = Vec::new();
        let wrong = |s: &Self, at: usize| s.fault == Fault::Product(s.places[0] + at + 1);
        if self.arch.rows == Rows::And {
            for (i, &y) in b.iter().enumerate() {
                for j in 0..n {
                    let x = a[(j + usize::from(wrong(self, 0))) % n];
                    let p = self.and(x, y);
                    let minus = signed && ((i == m - 1) != (j == n - 1));
                    self.put(&mut cols, i + j, p.flip(minus));
                }
            }
            if signed {
                ones.extend([n - 1, m - 1]);
                ones.extend(n + m - 1..w);
            }
        } else {
            let digits = if signed { m.div_ceil(2) } else { m / 2 + 1 };
            for d in 0..digits {
                let k = 2 * d;
                let lo = if k == 0 {
                    Lit::FALSE
                } else {
                    bit(b, k - 1, signed)
                };
                let (mid, hi) = (bit(b, k, signed), bit(b, k + 1, signed));
                let one = self.xor(lo, mid);
                let (x, y) = (self.and(lo, mid), self.and(!lo, !mid));
                let (p, q) = (self.and(x, !hi), self.and(y, hi));
                let two = self.or(p, q);
                // The row `a * digit`, with a sign, complemented for a negative digit.
                let mut row = Vec::new();
                for j in 0..=n {
                    let j = j + usize::from(wrong(self, row.len()));
                    let below = if j == 0 {
                        Lit::FALSE
                    } else {
                        bit(a, j - 1, signed)
                    };
                    let (p, q) = (self.and(one, bit(a, j, signed)), self.and(two, below));
                    let r = self.or(p, q);
                    row.push(self.xor(r, hi));
                }
                for (j, l) in row.into_iter().enumerate() {
                    // A sign with a negative weight: `-s = !s - 1`.
                    let top = signed && j == n;
                    self.put(&mut cols, k + j, l.flip(top));
                    if top {
                        ones.extend(k + j..w);
                    }
                }
                if !signed {
                    self.put(&mut cols, k + n + 1, !hi);
                    ones.extend(k + n + 1..w);
                }
                self.put(&mut cols, k, hi);
            }
        }
        let mut sum = vec![false; w];
        for o in ones {
            for s in sum.iter_mut().skip(o) {
                *s = !*s;
                if *s {
                    break;
                }
            }
        }
        for (c, s) in cols.iter_mut().zip(sum) {
            c.extend(s.then_some(Lit::TRUE));
        }
        cols
    }

    /// The columns as two rows.
    fn reduce(&mut self, mut cols: Vec<Vec<Lit>>) -> [Vec<Lit>; 2] {
        let w = cols.len();
        let carry = |cols: &mut [Vec<Lit>], k: usize, c: Lit| {
            if k + 1 < w {
                cols[k + 1].push(c);
            }
        };
        match self.arch.tree {
            Tree::Dadda => {
                let most = cols.iter().map(Vec::len).max().unwrap_or(0);
                let mut heights = vec![2];
                while heights[heights.len() - 1] < most {
                    heights.push(heights[heights.len() - 1] * 3 / 2);
                }
                for h in heights.into_iter().rev() {
                    for k in 0..w {
                        while cols[k].len() > h {
                            let few = cols[k].len() == h + 1;
                            let t: Vec<Lit> = cols[k].drain(..if few { 2 } else { 3 }).collect();
                            let (s, c) = if few {
                                self.half(t[0], t[1])
                            } else {
                                self.full(t[0], t[1], t[2])
                            };
                            cols[k].push(s);
                            carry(&mut cols, k, c);
                        }
                    }
                }
            }
            Tree::Wallace => {
                while cols.iter().any(|c| c.len() > 2) {
                    let mut next = vec![Vec::new(); w];
                    for k in 0..w {
                        for t in cols[k].chunks(3) {
                            let (s, c) = match *t {
                                [x, y, z] => self.full(x, y, z),
                                [x, y] if cols[k].len() > 2 => self.half(x, y),
                                _ => {
                                    next[k].extend(t);
                                    continue;
                                }
                            };
                            next[k].push(s);
                            carry(&mut next, k, c);
                        }
                    }
                    cols = next;
                }
            }
            Tree::Array => {
                for k in 0..w {
                    while cols[k].len() > 2 {
                        let t: Vec<Lit> = cols[k].drain(..3).collect();
                        let (s, c) = self.full(t[0], t[1], t[2]);
                        cols[k].insert(0, s);
                        carry(&mut cols, k, c);
                    }
                }
            }
        }
        [0, 1].map(|i| {
            let row = cols.iter().map(|c| c.get(i).copied());
            row.map(|l| l.unwrap_or(Lit::FALSE)).collect()
        })
    }

    /// The generate and propagate of two neighbours.
    fn join(&mut self, hi: (Lit, Lit), lo: (Lit, Lit)) -> (Lit, Lit) {
        self.places[2] += 1;
        let at = self.places[2];
        let t = self.and(hi.1, lo.0);
        let mut g = self.or(hi.0, t);
        if self.fault == Fault::Prefix(at) {
            g = hi.0;
        } else if self.fault == Fault::RarePrefix(at) {
            g = self.rare(g);
        }
        (g, self.and(hi.1, lo.1))
    }

    fn add(&mut self, [a, b]: [&[Lit]; 2]) -> Vec<Lit> {
        if self.arch.last == Final::Ripple {
            let mut c = Lit::FALSE;
            let mut sum = Vec::new();
            for (&x, &y) in a.iter().zip(b) {
                let (s, k) = self.full(x, y, c);
                sum.push(s);
                c = k;
            }
            return sum;
        }
        let mut gp = vec![(Lit::FALSE, Lit::FALSE)];
        for (&x, &y) in a.iter().zip(b) {
            gp.push((self.and(x, y), self.xor(x, y)));
        }
        let (n, p) = (gp.len(), gp.iter().map(|x| x.1).collect::<Vec<_>>());
        let spans: Vec<usize> = (0..32).map(|k| 1 << k).filter(|&d| d < n).collect();
        match self.arch.last {
            Final::KoggeStone => {
                for d in spans {
                    let old = gp.clone();
                    for i in d..n {
                        gp[i] = self.join(old[i], old[i - d]);
                    }
                }
            }
            Final::Sklansky => {
                for d in spans {
                    for i in (0..n).filter(|i| i & d != 0) {
                        gp[i] = self.join(gp[i], gp[(i & !(d - 1)) - 1]);
                    }
                }
            }
            _ => {
                for &d in &spans {
                    for i in (2 * d - 1..n).step_by(2 * d) {
                        gp[i] = self.join(gp[i], gp[i - d]);
                    }
                }
                for &d in spans.iter().rev() {
                    for i in (3 * d - 1..n).step_by(2 * d) {
                        gp[i] = self.join(gp[i], gp[i - d]);
                    }
                }
            }
        }
        (1..n).map(|i| self.xor(p[i], gp[i - 1].0)).collect()
    }
}

/// Bit `i` of a word, extended.
fn bit(x: &[Lit], i: usize, signed: bool) -> Lit {
    let above = if signed { x[x.len() - 1] } else { Lit::FALSE };
    x.get(i).copied().unwrap_or(above)
}

/// The leaves of a cone for `shape`: the bits of `a`, `b` and `c`.
fn operands(cone: &mut Cone, shape: Shape) -> Vec<Lit> {
    let n = 2 * shape.n + shape.c;
    (0..n)
        .map(|i| cone.leaf(u32::try_from(i).unwrap()).unwrap())
        .collect()
}

/// `a * b + c` over the operands, and the number of places for faults.
pub(crate) fn mul_add(
    cone: &mut Cone,
    operands: &[Lit],
    shape: Shape,
    arch: Arch,
    fault: Fault,
) -> (Vec<Lit>, Places) {
    let Shape { n, w, signed, .. } = shape;
    let (a, rest) = operands.split_at(n);
    let (b, c) = rest.split_at(n);
    let mut m = Build {
        cone,
        leaves: operands,
        arch,
        fault,
        places: [0; 3],
    };
    let sum = if arch.fused || c.is_empty() {
        let mut cols = m.rows([a, b], signed, w);
        for (k, &l) in c.iter().enumerate() {
            m.put(&mut cols, k, l);
        }
        let [x, y] = m.reduce(cols);
        m.add([&x, &y])
    } else {
        let cols = m.rows([a, b], signed, w.min(2 * n));
        let [x, y] = m.reduce(cols);
        let p = m.add([&x, &y]);
        let p: Vec<Lit> = (0..w).map(|i| bit(&p, i, signed)).collect();
        let c: Vec<Lit> = (0..w).map(|i| bit(c, i, false)).collect();
        m.add([&p, &c])
    };
    (sum, m.places)
}

/// `a * b - c` modulo `2^w`, without signs: the complement of `c` is in the tree, and a 1 in a
/// counter of the first column.
pub(crate) fn mul_sub(
    cone: &mut Cone,
    operands: &[Lit],
    Shape { n, w, c, .. }: Shape,
    arch: Arch,
) -> Vec<Lit> {
    let (a, rest) = operands.split_at(n);
    let (b, minus) = rest.split_at(n);
    let mut m = Build {
        cone,
        leaves: operands,
        arch,
        fault: Fault::None,
        places: [0; 3],
    };
    let mut cols = m.rows([a, b], false, w);
    for (k, &l) in minus.iter().enumerate() {
        m.put(&mut cols, k, !l);
    }
    (c..w).for_each(|k| m.put(&mut cols, k, Lit::TRUE));
    let (s, k) = m.full(cols[0][0], cols[0][1], Lit::TRUE);
    cols[0] = vec![s];
    cols[1].push(k);
    let [x, y] = m.reduce(cols);
    m.add([&x, &y])
}

/// The cone of two circuits for one shape, a goal for each result bit, and the places for faults
/// in the second.
pub(crate) fn pair(shape: Shape, archs: [Arch; 2], fault: Fault) -> (Cone, Vec<Goal>, Places) {
    let mut cone = Cone::new(u32::try_from(2 * shape.n + shape.c).unwrap(), 0);
    let x = operands(&mut cone, shape);
    let (a, _) = mul_add(&mut cone, &x, shape, archs[0], Fault::None);
    cone.second_side();
    let (b, places) = mul_add(&mut cone, &x, shape, archs[1], fault);
    let goals = a.iter().zip(&b).map(|(&a, &b)| Goal::Equal(a, b)).collect();
    (cone, goals, places)
}

/// An architecture by its letters: `a`, `b` (AND rows, Booth), `d`, `w`, `a` (Dadda, Wallace,
/// array), `r`, `b`, `k`, `s` (ripple, Brent-Kung, Kogge-Stone, Sklansky), `n`, `o` (gates of a
/// full adder, minterms), `f`, `s` (addend in the tree, second adder).
pub(crate) fn arch(s: &str) -> Arch {
    let c: Vec<char> = s.chars().collect();
    Arch {
        rows: if c[0] == 'b' { Rows::Booth } else { Rows::And },
        tree: match c[1] {
            'd' => Tree::Dadda,
            'w' => Tree::Wallace,
            _ => Tree::Array,
        },
        last: match c[2] {
            'r' => Final::Ripple,
            'b' => Final::BrentKung,
            'k' => Final::KoggeStone,
            _ => Final::Sklansky,
        },
        minterms: c[3] == 'o',
        fused: c[4] == 'f',
    }
}
