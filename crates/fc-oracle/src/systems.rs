//! A seeded generator of small transition systems.
//!
//! The same seed gives the same system. Every family can make a system that holds and one that
//! fails; the shaped families fail by a known fault (an unguarded push, a missing priority, an
//! injected token), so a family that stops failing shows up in the share that the tests count.

use crate::Rng;
use fc_ts::{Init, Lit, Ts, TsBuilder};

/// The kinds of system that [`generate`] makes.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum Family {
    /// Random gates, random next-state literals, random initial values and assumptions.
    Random,
    /// A counter with an enable input that wraps at a limit; bad at a count.
    Counter,
    /// A shift register; bad when all bits are set.
    Shift,
    /// A one-hot ring; bad when two bits are set.
    Ring,
    /// A FIFO with a count and two pointers; bad on an overflow or when the pointers disagree.
    Fifo,
    /// A fixed-priority arbiter; bad when two grants are given.
    Arbiter,
    /// A saturating counter; bad at the top count, reached at depth `2^n - 1` and no earlier.
    Saturating,
    /// Random logic with justice properties and fairness.
    RandomLive,
    /// A counter with justice on a count and fairness on the enable.
    CounterLive,
    /// A counter that assumptions cut in the middle (a dead end at a count), with several
    /// assumptions and several properties on both sides of the cut.
    Cut,
    /// A chain of registers that only an assumption reads: its length is the depth of the
    /// failure, and a stuck first register makes the property hold.
    AssumeReg,
    /// A counter that starts at one of two counts (a free register) next to registers with a
    /// literal initial value; the depth of a failure follows the choice.
    FreeInit,
    /// Random sparse logic in a chain, a few steps deep, with assumptions over middle registers.
    Pipeline,
    /// The same with more assumptions, so that many states have no allowed cycle and a
    /// predecessor that is widened over a register may leave the allowed states.
    PipelineDense,
}

/// All families, in the order that `seed % ALL.len()` picks.
pub const ALL: [Family; 14] = [
    Family::Random,
    Family::Counter,
    Family::Shift,
    Family::Ring,
    Family::Fifo,
    Family::Arbiter,
    Family::Saturating,
    Family::RandomLive,
    Family::CounterLive,
    Family::Cut,
    Family::AssumeReg,
    Family::FreeInit,
    Family::Pipeline,
    Family::PipelineDense,
];

/// A generated system.
#[derive(Clone, Debug)]
pub struct Generated {
    /// The system.
    pub ts: Ts,
    /// The family.
    pub family: Family,
    /// Whether the fault of the family was put in (a system that holds has none); `None` for
    /// families without a fault switch.
    pub faulty: Option<bool>,
}

/// The system of `seed`: the family is `ALL[seed % 14]`.
///
/// # Panics
///
/// Only if the generator builds a system that the builder refuses, which is a bug here.
#[must_use]
pub fn generate(seed: u64) -> Generated {
    let family = ALL[(seed % ALL.len() as u64) as usize];
    generate_family(family, &mut Rng::new(seed))
}

/// A system of `family` from `rng`.
///
/// # Panics
///
/// Only if the generator builds a system that the builder refuses, which is a bug here.
#[must_use]
pub fn generate_family(family: Family, rng: &mut Rng) -> Generated {
    let mut b = Gen {
        rng,
        faulty: None,
        dense: false,
    };
    let ts = match family {
        Family::Random => b.random(false),
        Family::Counter => b.counter(false),
        Family::Shift => b.shift(),
        Family::Ring => b.ring(),
        Family::Fifo => b.fifo(),
        Family::Arbiter => b.arbiter(),
        Family::Saturating => b.saturating(),
        Family::RandomLive => b.random(true),
        Family::CounterLive => b.counter(true),
        Family::Cut => b.cut(),
        Family::AssumeReg => b.assume_reg(),
        Family::FreeInit => b.free_init(),
        Family::Pipeline => b.pipeline(),
        Family::PipelineDense => b.pipeline_dense(),
    };
    Generated {
        ts,
        family,
        faulty: b.faulty,
    }
}

struct Gen<'r> {
    rng: &'r mut Rng,
    faulty: Option<bool>,
    dense: bool,
}

fn finish(b: TsBuilder) -> Ts {
    match b.build() {
        Ok(ts) => ts,
        Err(ds) => panic!("the generator made a bad system: {}", ds[0].message),
    }
}

fn or_all(b: &mut TsBuilder, v: &[Lit]) -> Lit {
    v.iter().fold(Lit::FALSE, |a, &x| b.or(a, x))
}

fn and_all(b: &mut TsBuilder, v: &[Lit]) -> Lit {
    v.iter().fold(Lit::TRUE, |a, &x| b.and(a, x))
}

fn eq_const(b: &mut TsBuilder, v: &[Lit], k: u32) -> Lit {
    let bits: Vec<Lit> = v
        .iter()
        .enumerate()
        .map(|(i, &x)| x.not_if(k >> i & 1 == 0))
        .collect();
    and_all(b, &bits)
}

/// `v + en` over the bits of `v`, least significant first.
fn inc(b: &mut TsBuilder, v: &[Lit], en: Lit) -> Vec<Lit> {
    let mut carry = en;
    let mut out = Vec::new();
    for &x in v {
        out.push(b.xor(x, carry));
        carry = b.and(x, carry);
    }
    out
}

/// `v - 1`: the complement of the increment of the complement.
fn dec(b: &mut TsBuilder, v: &[Lit]) -> Vec<Lit> {
    let n: Vec<Lit> = v.iter().map(|&x| !x).collect();
    inc(b, &n, Lit::TRUE).into_iter().map(|x| !x).collect()
}

fn mux_vec(b: &mut TsBuilder, s: Lit, x: &[Lit], y: &[Lit]) -> Vec<Lit> {
    x.iter().zip(y).map(|(&a, &c)| b.mux(s, a, c)).collect()
}

fn pairs_and(b: &mut TsBuilder, v: &[Lit]) -> Lit {
    let mut ps = Vec::new();
    for i in 0..v.len() {
        for j in i + 1..v.len() {
            ps.push(b.and(v[i], v[j]));
        }
    }
    or_all(b, &ps)
}

impl Gen<'_> {
    fn pick(&mut self, pool: &[Lit]) -> Lit {
        let l = pool[self.rng.below(pool.len() as u32) as usize];
        l.not_if(self.rng.chance(50))
    }

    fn random(&mut self, live: bool) -> Ts {
        let ni = self.rng.range(0, 3);
        let nr = self.rng.range(1, 6);
        let na = self.rng.range(2, 14);
        let mut b = TsBuilder::new(ni, nr);
        let mut pool: Vec<Lit> = Vec::new();
        for i in 0..ni {
            pool.push(b.input(i));
        }
        let regs: Vec<Lit> = (0..nr).map(|r| b.reg(r)).collect();
        pool.extend(&regs);
        pool.push(Lit::TRUE);
        for _ in 0..na {
            let (x, y) = (self.pick(&pool), self.pick(&pool));
            let g = b.and(x, y);
            pool.push(g);
        }
        for r in 0..nr {
            let n = self.pick(&pool);
            b.set_next(r, n);
        }
        let mut plain: Vec<u32> = Vec::new();
        for r in 0..nr {
            let init = match self.rng.below(100) {
                0..=44 => Init::Zero,
                45..=59 => Init::One,
                60..=91 => Init::Free,
                _ => match plain.last() {
                    Some(&q) => Init::Lit(regs[q as usize].not_if(self.rng.chance(50))),
                    None => Init::Zero,
                },
            };
            if !matches!(init, Init::Lit(_)) {
                plain.push(r);
            }
            b.set_init(r, init);
        }
        if self.rng.chance(30) {
            let a = self.pick(&pool);
            b.assume(a);
        }
        let state_pool: Vec<Lit> = pool[ni as usize..].to_vec();
        let props = self.rng.range(1, 2);
        if live {
            for _ in 0..props {
                let k = self.rng.range(1, 2);
                let lits: Vec<Lit> = (0..k).map(|_| self.pick(&state_pool)).collect();
                b.justice(&lits);
            }
            if self.rng.chance(40) {
                let f = self.pick(&pool);
                b.fairness(f);
            }
            if self.rng.chance(30) {
                let k = self.rng.range(1, 2);
                let lits: Vec<Lit> = (0..k).map(|_| self.pick(&state_pool)).collect();
                let bad = and_all(&mut b, &lits);
                b.safety(bad);
            }
        } else {
            for _ in 0..props {
                let k = self.rng.range(1, 3);
                let lits: Vec<Lit> = (0..k).map(|_| self.pick(&state_pool)).collect();
                let bad = and_all(&mut b, &lits);
                b.safety(bad);
            }
        }
        finish(b)
    }

    fn counter(&mut self, live: bool) -> Ts {
        let n = self.rng.range(2, 4);
        let has_en = self.rng.chance(70);
        let fault = self.rng.chance(50);
        self.faulty = Some(fault);
        let full = 1u32 << n;
        let mut b = TsBuilder::new(u32::from(has_en), n);
        let c: Vec<Lit> = (0..n).map(|r| b.reg(r)).collect();
        let en = if has_en { b.input(0) } else { Lit::TRUE };
        let (limit, k) = if fault {
            (full, self.rng.range(1, full - 1))
        } else {
            let l = self.rng.range(2, full - 1);
            (l, self.rng.range(l, full - 1))
        };
        let inc_c = inc(&mut b, &c, Lit::TRUE);
        let at_limit = eq_const(&mut b, &c, limit - 1);
        let zeros = vec![Lit::FALSE; n as usize];
        let wrapped = mux_vec(&mut b, at_limit, &zeros, &inc_c);
        let next = mux_vec(&mut b, en, &wrapped, &c);
        for (r, &x) in next.iter().enumerate() {
            b.set_next(r as u32, x);
        }
        if has_en && self.rng.chance(20) {
            b.assume(en);
        }
        let hit = eq_const(&mut b, &c, k);
        if live {
            b.justice(&[hit]);
            match self.rng.below(3) {
                0 => b.fairness(en),
                1 => b.fairness(!en),
                _ => {}
            }
        } else {
            b.safety(hit);
        }
        finish(b)
    }

    fn shift(&mut self) -> Ts {
        let n = self.rng.range(2, 5);
        let fault = self.rng.chance(50);
        self.faulty = Some(fault);
        let mut b = TsBuilder::new(1, n);
        let s: Vec<Lit> = (0..n).map(|r| b.reg(r)).collect();
        let d = b.input(0);
        b.set_next(0, d);
        for r in 1..n {
            b.set_next(r, s[r as usize - 1]);
        }
        if !fault {
            b.assume(!d);
        }
        let bad = and_all(&mut b, &s);
        b.safety(bad);
        finish(b)
    }

    fn ring(&mut self) -> Ts {
        let n = self.rng.range(3, 5);
        let fault = self.rng.chance(50);
        self.faulty = Some(fault);
        let mut b = TsBuilder::new(u32::from(fault), n);
        let r: Vec<Lit> = (0..n).map(|i| b.reg(i)).collect();
        b.set_init(0, Init::One);
        for i in 0..n as usize {
            let prev = r[(i + n as usize - 1) % n as usize];
            let next = if fault && i == 1 {
                let inj = b.input(0);
                b.or(prev, inj)
            } else {
                prev
            };
            b.set_next(i as u32, next);
        }
        let bad = pairs_and(&mut b, &r);
        b.safety(bad);
        finish(b)
    }

    fn fifo(&mut self) -> Ts {
        let k = self.rng.range(1, 2);
        let m = k + 1;
        let fault = self.rng.chance(50);
        self.faulty = Some(fault);
        let mut b = TsBuilder::new(2, 3 * m);
        let regs: Vec<Lit> = (0..3 * m).map(|r| b.reg(r)).collect();
        let (c, wp, rp) = (
            &regs[..m as usize],
            &regs[m as usize..2 * m as usize],
            &regs[2 * m as usize..],
        );
        let (push, pop) = (b.input(0), b.input(1));
        let full = eq_const(&mut b, c, 1 << k);
        let empty = eq_const(&mut b, c, 0);
        let do_push = if fault { push } else { b.and(push, !full) };
        let do_pop = b.and(pop, !empty);
        let up = inc(&mut b, c, Lit::TRUE);
        let down = dec(&mut b, c);
        let only_push = b.and(do_push, !do_pop);
        let only_pop = b.and(do_pop, !do_push);
        let step = mux_vec(&mut b, only_pop, &down, c);
        let c_next = mux_vec(&mut b, only_push, &up, &step);
        let wp_next = inc(&mut b, wp, do_push);
        let rp_next = inc(&mut b, rp, do_pop);
        for (i, x) in c_next.iter().chain(&wp_next).chain(&rp_next).enumerate() {
            b.set_next(i as u32, *x);
        }
        let low = or_all(&mut b, &c[..k as usize]);
        let over = b.and(c[k as usize], low);
        let same: Vec<Lit> = wp.iter().zip(rp).map(|(&x, &y)| !b.xor(x, y)).collect();
        let ptr_eq = and_all(&mut b, &same);
        let mismatch = b.xor(empty, ptr_eq);
        let bad = b.or(over, mismatch);
        b.safety(bad);
        finish(b)
    }

    fn arbiter(&mut self) -> Ts {
        let n = self.rng.range(2, 4);
        let fault = self.rng.chance(50);
        self.faulty = Some(fault);
        let broken = self.rng.range(1, n - 1);
        let mut b = TsBuilder::new(n, 2 * n);
        let req: Vec<Lit> = (0..n).map(|i| b.input(i)).collect();
        let g: Vec<Lit> = (0..n).map(|i| b.reg(i)).collect();
        let pr: Vec<Lit> = (0..n).map(|i| b.reg(n + i)).collect();
        for i in 0..n as usize {
            let lower = or_all(&mut b, &req[..i]);
            let grant = if fault && i as u32 == broken {
                req[i]
            } else {
                b.and(req[i], !lower)
            };
            b.set_next(i as u32, grant);
            b.set_next(n + i as u32, req[i]);
        }
        let two = pairs_and(&mut b, &g);
        let unasked: Vec<Lit> = (0..n as usize).map(|i| b.and(g[i], !pr[i])).collect();
        let none = or_all(&mut b, &unasked);
        let bad = b.or(two, none);
        b.safety(bad);
        finish(b)
    }

    fn saturating(&mut self) -> Ts {
        let n = self.rng.range(2, 5);
        let fault = self.rng.chance(50);
        self.faulty = Some(fault);
        let mut b = TsBuilder::new(0, n + 1);
        let c: Vec<Lit> = (0..n).map(|r| b.reg(r)).collect();
        let flag = b.reg(n);
        let top = eq_const(&mut b, &c, (1 << n) - 1);
        let up = inc(&mut b, &c, Lit::TRUE);
        let next = mux_vec(&mut b, top, &c, &up);
        for (r, &x) in next.iter().enumerate() {
            b.set_next(r as u32, x);
        }
        b.set_next(n, flag);
        let bad = if fault { top } else { b.and(top, flag) };
        b.safety(bad);
        finish(b)
    }

    fn cut(&mut self) -> Ts {
        let n = self.rng.range(3, 4);
        let full = 1u32 << n;
        let has_en = self.rng.chance(50);
        let mut b = TsBuilder::new(u32::from(has_en), n + 1);
        let c: Vec<Lit> = (0..n).map(|r| b.reg(r)).collect();
        let aux = b.reg(n);
        let en = if has_en { b.input(0) } else { Lit::TRUE };
        let up = inc(&mut b, &c, Lit::TRUE);
        let next = mux_vec(&mut b, en, &up, &c);
        for (r, &x) in next.iter().enumerate() {
            b.set_next(r as u32, x);
        }
        // The auxiliary register is free at the start and keeps its value.
        b.set_init(n, Init::Free);
        b.set_next(n, aux);
        let cut = self.rng.range(2, full - 2);
        let at_cut = eq_const(&mut b, &c, cut);
        b.assume(!at_cut);
        if self.rng.chance(50) {
            // A second cut, later or earlier, only when the auxiliary register is set.
            let second = self.rng.range(1, full - 1);
            let hit = eq_const(&mut b, &c, second);
            let both = b.and(hit, aux);
            b.assume(!both);
        }
        if self.rng.chance(40) {
            // An assumption that is always true: it must not change a verdict.
            let x = b.or(aux, !aux);
            b.assume(x);
        }
        for _ in 0..self.rng.range(1, 3) {
            let k = self.rng.range(1, full - 1);
            let mut bad = eq_const(&mut b, &c, k);
            if self.rng.chance(30) {
                bad = b.and(bad, aux);
            }
            b.safety(bad);
        }
        finish(b)
    }

    fn assume_reg(&mut self) -> Ts {
        let len = self.rng.range(1, 4);
        let stuck = self.rng.chance(50);
        self.faulty = Some(!stuck);
        let mut b = TsBuilder::new(2, len + 1);
        let (x, y) = (b.input(0), b.input(1));
        let a: Vec<Lit> = (0..len).map(|i| b.reg(i)).collect();
        let r = b.reg(len);
        for i in 0..len {
            b.set_init(i, Init::One);
        }
        b.set_next(0, if stuck { a[0] } else { y });
        for i in 1..len as usize {
            b.set_next(i as u32, a[i - 1]);
        }
        b.set_next(len, x);
        let forbidden = b.and(a[len as usize - 1], x);
        b.assume(!forbidden);
        b.safety(r);
        finish(b)
    }

    fn free_init(&mut self) -> Ts {
        let n = self.rng.range(2, 4);
        let full = 1u32 << n;
        let flip = self.rng.chance(50);
        // c: n bits, top bit free; d starts as the top bit (or its complement); e as the opposite.
        let mut b = TsBuilder::new(0, n + 2);
        let c: Vec<Lit> = (0..n).map(|r| b.reg(r)).collect();
        let (d, e) = (b.reg(n), b.reg(n + 1));
        let top = c[n as usize - 1];
        b.set_init(n - 1, Init::Free);
        b.set_init(n, Init::Lit(top.not_if(flip)));
        b.set_init(n + 1, Init::Lit(top.not_if(!flip)));
        let next = inc(&mut b, &c, Lit::TRUE);
        for (r, &x) in next.iter().enumerate() {
            b.set_next(r as u32, x);
        }
        b.set_next(n, d);
        b.set_next(n + 1, e);
        let (k1, k2) = (self.rng.range(1, full - 1), self.rng.range(1, full - 1));
        let hit1 = eq_const(&mut b, &c, k1);
        let hit2 = eq_const(&mut b, &c, k2);
        let p1 = b.and(hit1, !d);
        let p2 = b.and(hit2, d);
        let p3 = b.and(d, e);
        b.safety(p1);
        b.safety(p2);
        b.safety(p3);
        finish(b)
    }

    fn pipeline_dense(&mut self) -> Ts {
        self.dense = true;
        self.pipeline()
    }

    fn pipeline(&mut self) -> Ts {
        let n = self.rng.range(4, 8);
        let ni = self.rng.range(1, 2);
        let mut b = TsBuilder::new(ni, n);
        let x: Vec<Lit> = (0..ni).map(|i| b.input(i)).collect();
        let r: Vec<Lit> = (0..n).map(|i| b.reg(i)).collect();
        let first = self.pick(&x);
        b.set_next(0, first);
        for i in 1..n as usize {
            let prev = r[i - 1].not_if(self.rng.chance(10));
            let next = match self.rng.below(4) {
                0 => {
                    let u = self.pick(&x);
                    b.and(prev, u)
                }
                1 => b.or(prev, r[i]),
                _ => prev,
            };
            b.set_next(i as u32, next);
        }
        for i in 0..n {
            let init = match self.rng.below(10) {
                0 => Init::Free,
                1 => Init::One,
                2 if i > 0 => Init::Lit(r[0]),
                _ => Init::Zero,
            };
            b.set_init(i, init);
        }
        let assumptions = if self.dense {
            self.rng.range(2, 4)
        } else {
            self.rng.range(1, 2)
        };
        for _ in 0..assumptions {
            let (p, q) = (self.rng.below(n), self.rng.below(n));
            if p != q {
                let both = b.and(r[p as usize], r[q as usize]);
                b.assume(!both);
            }
        }
        for _ in 0..self.rng.range(1, 2) {
            let last = r[n as usize - 1];
            let other = r[self.rng.below(n) as usize];
            let bad = if self.rng.chance(50) {
                last
            } else {
                b.and(last, other.not_if(self.rng.chance(50)))
            };
            b.safety(bad);
        }
        finish(b)
    }
}
