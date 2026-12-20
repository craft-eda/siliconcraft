//! Narrowing of the ops of a module by what is known of their values: the rules of the pass
//! `narrow`.
//!
//! The pass reads the facts of [`crate::facts`] and rebuilds the module in one visit in
//! topological order, with the constructor of the graph, so a new term is folded and merged with
//! the equal terms like any other (an `extract` of a `zext` is the operand). A node is replaced by
//! a value that agrees with it on the bits that its readers demand; every rule below keeps that.
//!
//! - `known_const`: a value whose demanded bits are all known is the constant of its known
//!   ones (the other bits are not read).
//! - `add_narrow`, `sub_narrow`, `mul_narrow`, `neg_narrow`, `shl_narrow`: the low `k` bits of
//!   these results depend on the low `k` bits of the operands only (a shift also on the whole
//!   amount), so with `k` the greatest of the demanded and the possibly set bits the op is
//!   `zext(op_k(extract(a, 0, k), ...))`. A shift amount of `k` or more still gives 0: the
//!   amount is saturated to all ones when a bit above `k` is set.
//! - `icmp_prefix`: operands whose top bits are known and equal compare on the rest (a signed
//!   compare becomes unsigned: the sign is in the equal part).
//! - `shift_amount`: an amount below `2^j` is `zext(extract(b, 0, j))`, so the lowering builds
//!   fewer stages.
//! - `div_dividend`, `guarded_dividend`: a `divu` or `modu` whose dividend ends below `2^k`
//!   (its range, by the facts or by the guards around the result, [`crate::guards`]) is a
//!   division of `k` bits: `big = or_r(b[k..])`, the quotient is `big ? 0 : zext(divu(a[..k],
//!   b[..k]))` and the remainder `big ? zext(a[..k]) : zext(modu(a[..k], b[..k]))`; a dividend
//!   of range 0 gives 0. A divisor of 0 stays free.
//!
//! Marks. An op with a datapath region tag and the read of an array are frozen in the graph, so
//! they are never changed. A narrowed op keeps its kind, so an arithmetic op stays one, of the
//! smaller width. No rule makes two arithmetic ops from one.

use super::{FoldGraph, Term};
use crate::bits::Bits;
use crate::facts::{Facts, limbs as l};
use crate::ids::NONE;
use crate::op::{OpKind, Pred};

macro_rules! narrow_rules {
    ($($variant:ident => $name:literal, $what:literal;)*) => {
        /// A rule of the narrowing.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum NarrowRule {
            $(
                #[doc = $what]
                $variant,
            )*
        }

        impl NarrowRule {
            /// Every rule, in declaration order.
            pub const ALL: &'static [NarrowRule] = &[$(NarrowRule::$variant),*];

            /// The name that metrics and tests use.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self {
                    $(NarrowRule::$variant => $name,)*
                }
            }
        }
    };
}

narrow_rules! {
    KnownConst => "known_const", "A value whose demanded bits are known is a constant (mutation: one unknown demanded bit is allowed).";
    AddNarrow => "add_narrow", "A sum of `k` demanded or possibly set bits (mutation: `k - 1`).";
    SubNarrow => "sub_narrow", "A difference of `k` bits (mutation: `k - 1`).";
    MulNarrow => "mul_narrow", "A product of `k` bits (mutation: `k - 1`).";
    NegNarrow => "neg_narrow", "A negation of `k` bits (mutation: `k - 1`).";
    ShlNarrow => "shl_narrow", "A left shift of `k` bits with a saturated amount (mutation: the amount is not saturated).";
    IcmpPrefix => "icmp_prefix", "A compare of operands with equal known top bits (mutation: a signed compare stays signed).";
    ShiftAmount => "shift_amount", "A shift amount that is below `2^j` (mutation: `j - 1` bits).";
    DivDividend => "div_dividend", "A dividend below `2^k` by its facts (mutation: `k - 1`).";
    GuardedDividend => "guarded_dividend", "A dividend below `2^k` by the guards of the division (mutation: `k - 1`).";
    DivBig => "div_big", "The select of a narrow division for a divisor above `k` bits (mutation: the select is dropped).";
}

/// What the narrowing may do.
#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools, reason = "the switches of one run")]
pub struct NarrowOpts {
    /// Use the facts. Off, only the dividends of guarded divisions are narrowed.
    pub facts: bool,
    /// The analysis rule to break (tests only).
    pub fact_mutant: Option<crate::facts::FactRule>,
    /// The narrowing rule to break (tests only).
    pub mutant: Option<NarrowRule>,
}

/// What a narrowing run did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NarrowStats {
    /// How often each rule fired, by [`NarrowRule::ALL`] position.
    pub fired: [u32; NarrowRule::ALL.len()],
    /// Divisions whose dividend was narrowed.
    pub divisions: u32,
    /// The dividend bits that became constant 0, summed over those divisions.
    pub dividend_bits: u64,
    /// The result bits that the narrowed ops no longer compute, summed.
    pub bits: u64,
}

impl NarrowStats {
    /// How often `rule` fired.
    #[must_use]
    pub fn count(&self, rule: NarrowRule) -> u32 {
        self.fired[rule as usize]
    }

    /// Adds `other` to this.
    pub fn add(&mut self, other: &NarrowStats) {
        for (a, b) in self.fired.iter_mut().zip(&other.fired) {
            *a += *b;
        }
        self.divisions += other.divisions;
        self.dividend_bits += other.dividend_bits;
        self.bits += other.bits;
    }

    /// The number of rule applications.
    #[must_use]
    pub fn total(&self) -> u32 {
        self.fired.iter().sum()
    }
}

/// What the analysis knows of one node: the facts of the module and the width that the guards
/// of a division give its dividend.
#[derive(Clone, Copy)]
struct Seen<'a> {
    facts: Option<&'a Facts>,
    guard: u32,
}

impl FoldGraph {
    /// Narrows the ops of the module. `facts` is [`Facts::compute`] of [`FoldGraph::dense`] of
    /// this graph before the call, and `guards` is [`crate::guards::dividend_widths`] of its
    /// module. Returns what it did; [`FoldGraph::plan`] lists the edits.
    pub fn run_narrow(
        &mut self,
        facts: Option<&Facts>,
        guards: &[u32],
        opts: NarrowOpts,
    ) -> NarrowStats {
        let mut st = NarrowStats::default();
        let order = std::mem::take(&mut self.order);
        if let Some(f) = facts {
            self.narrow_k = self.tree_widths(&order, f);
        }
        for &k in &order {
            let i = k as usize;
            self.stats.visited += 1;
            let args: Vec<u32> = self.args[i].iter().map(|a| self.rep[*a as usize]).collect();
            let old = std::mem::take(&mut self.args[i]);
            self.args[i].clone_from(&args);
            let guard = guards.get(i).copied().unwrap_or(NONE);
            let seen = Seen { facts, guard };
            if !self.frozen[i]
                && let Some(r) = self.narrow_node(k, &old, &args, seen, opts, &mut st)
            {
                self.rep[i] = r;
                // The old node keeps its operands: nothing reads it any more.
                self.args[i] = old;
            }
        }
        self.order = order;
        st
    }

    fn narrow_node(
        &mut self,
        n: u32,
        old: &[u32],
        args: &[u32],
        seen: Seen<'_>,
        opts: NarrowOpts,
        st: &mut NarrowStats,
    ) -> Option<u32> {
        let kind = self.kind[n as usize];
        let Seen { facts, guard } = seen;
        let Some(f) = facts else {
            return self.dividend(n, old, args, Seen { facts: None, guard }, opts, st);
        };
        if kind == OpKind::Const || l::is_zero(f.demanded(n)) {
            return None;
        }
        if let Some(r) = self.known_const(n, f, opts, st) {
            return Some(r);
        }
        match kind {
            OpKind::Add | OpKind::Sub | OpKind::Mul | OpKind::Neg | OpKind::Shl => {
                self.arith(n, old, args, f, opts, st).or_else(|| {
                    (kind == OpKind::Shl)
                        .then(|| self.amount(n, old, args, f, opts, st))
                        .flatten()
                })
            }
            OpKind::ShrU | OpKind::ShrS => self.amount(n, old, args, f, opts, st),
            OpKind::Icmp => self.icmp_prefix(n, old, args, f, opts, st),
            OpKind::DivU | OpKind::ModU => self.dividend(n, old, args, seen, opts, st),
            _ => None,
        }
    }

    fn fire(st: &mut NarrowStats, r: NarrowRule) {
        st.fired[r as usize] += 1;
    }

    /// Bits `low` to `low + w` of `a`: `a` itself when that is all of it.
    pub(super) fn extract_of(&mut self, a: u32, low: u32, w: u32) -> u32 {
        if low == 0 && w == self.width[a as usize] {
            a
        } else {
            self.mk(Term::extract(a, low, w), None)
        }
    }

    fn zext_to(&mut self, a: u32, w: u32) -> u32 {
        if w == self.width[a as usize] {
            a
        } else {
            self.mk(Term::new(OpKind::Zext, [0, 0], w, vec![a]), None)
        }
    }

    fn known_const(
        &mut self,
        n: u32,
        f: &Facts,
        opts: NarrowOpts,
        st: &mut NarrowStats,
    ) -> Option<u32> {
        let fv = f.of(n);
        let known = l::or(&fv.zero, &fv.one);
        let missing = l::and_not(f.demanded(n), &known);
        let ok = if opts.mutant == Some(NarrowRule::KnownConst) {
            l::popcount(&missing) <= 1
        } else {
            l::is_zero(&missing)
        };
        if !ok {
            return None;
        }
        let bits = fv.known_ones()?;
        Self::fire(st, NarrowRule::KnownConst);
        Some(self.konst(bits))
    }

    /// The width each arithmetic op gets, by node. An `add`, `sub` or `neg` that is the one
    /// operand of another (a single reader of the same width, which is not frozen) is a node of
    /// an addend tree: it takes the width of that reader, so the tree keeps one width and the
    /// lowering still makes one counter tree (an operand of another width, behind a `zext`, is
    /// an adder of its own). The root of a tree and every other op take the least of the bits
    /// that are read and the bits that can be set.
    fn tree_widths(&self, order: &[u32], f: &Facts) -> Vec<u32> {
        let mut reader = vec![NONE; self.kind.len()];
        for &r in order {
            for a in &self.args[r as usize] {
                if self.first_readers[*a as usize] == 1 {
                    reader[*a as usize] = r;
                }
            }
        }
        let mut k = vec![NONE; self.kind.len()];
        for &n in order.iter().rev() {
            let i = n as usize;
            if !matches!(
                self.kind[i],
                OpKind::Add | OpKind::Sub | OpKind::Neg | OpKind::Mul | OpKind::Shl
            ) {
                continue;
            }
            let own = (l::highest(f.demanded(n)).map_or(0, |h| h + 1)).min(f.of(n).used_bits());
            let r = reader[i];
            let inner = r != NONE
                && matches!(self.kind[i], OpKind::Add | OpKind::Sub | OpKind::Neg)
                && matches!(
                    self.kind[r as usize],
                    OpKind::Add | OpKind::Sub | OpKind::Neg
                )
                && self.width[r as usize] == self.width[i];
            k[i] = if inner {
                if self.frozen[r as usize] {
                    self.width[i]
                } else {
                    k[r as usize].min(self.width[i])
                }
            } else {
                own
            };
        }
        k
    }

    fn arith(
        &mut self,
        n: u32,
        old: &[u32],
        args: &[u32],
        f: &Facts,
        opts: NarrowOpts,
        st: &mut NarrowStats,
    ) -> Option<u32> {
        let i = n as usize;
        let (kind, w) = (self.kind[i], self.width[i]);
        let demanded = l::highest(f.demanded(n)).map_or(0, |h| h + 1);
        let own = demanded.min(f.of(n).used_bits());
        let mut k = self
            .narrow_k
            .get(i)
            .copied()
            .filter(|k| *k != NONE)
            .unwrap_or(own);
        let rule = match kind {
            OpKind::Add => NarrowRule::AddNarrow,
            OpKind::Sub => NarrowRule::SubNarrow,
            OpKind::Mul => NarrowRule::MulNarrow,
            OpKind::Neg => NarrowRule::NegNarrow,
            _ => NarrowRule::ShlNarrow,
        };
        if opts.mutant == Some(rule) && rule != NarrowRule::ShlNarrow && k > 1 {
            k -= 1;
        }
        if k == 0 || k >= w {
            return None;
        }
        let mut narrowed: Vec<u32> = Vec::with_capacity(args.len());
        narrowed.push(self.extract_of(args[0], 0, k));
        if kind == OpKind::Shl {
            let j = f.of(old[1]).used_bits();
            let amount = args[1];
            let low = self.extract_of(amount, 0, k);
            let sat = if j <= k || opts.mutant == Some(NarrowRule::ShlNarrow) {
                low
            } else {
                // A bit at or above `k` makes the amount all ones, which is `k` or more.
                let high = self.extract_of(amount, k, w - k);
                let any = self.mk(Term::nary(OpKind::OrR, 1, vec![high]), None);
                let fill = self.mk(Term::new(OpKind::Replicate, [k, 0], k, vec![any]), None);
                self.mk(Term::nary(OpKind::Or, k, vec![low, fill]), None)
            };
            narrowed.push(sat);
        } else {
            for a in &args[1..] {
                narrowed.push(self.extract_of(*a, 0, k));
            }
        }
        let narrow = self.mk(Term::nary(kind, k, narrowed), None);
        let out = self.zext_to(narrow, w);
        Self::fire(st, rule);
        st.bits += u64::from(w - k);
        Some(out)
    }

    fn amount(
        &mut self,
        n: u32,
        old: &[u32],
        args: &[u32],
        f: &Facts,
        opts: NarrowOpts,
        st: &mut NarrowStats,
    ) -> Option<u32> {
        let i = n as usize;
        let (kind, w) = (self.kind[i], self.width[i]);
        let mut j = f.of(old[1]).used_bits().max(1);
        if opts.mutant == Some(NarrowRule::ShiftAmount) && j > 1 {
            j -= 1;
        }
        let b = old[1] as usize;
        let narrow_already =
            self.kind[b] == OpKind::Zext && self.width[self.args[b][0] as usize] <= j;
        if j >= w || self.konst[b] != NONE || narrow_already {
            return None;
        }
        let low = self.extract_of(args[1], 0, j);
        let amount = self.zext_to(low, w);
        if amount == args[1] {
            return None;
        }
        Self::fire(st, NarrowRule::ShiftAmount);
        Some(self.mk(Term::nary(kind, w, vec![args[0], amount]), None))
    }

    fn icmp_prefix(
        &mut self,
        n: u32,
        old: &[u32],
        args: &[u32],
        f: &Facts,
        opts: NarrowOpts,
        st: &mut NarrowStats,
    ) -> Option<u32> {
        let i = n as usize;
        let (fa, fb) = (f.of(old[0]), f.of(old[1]));
        let w = fa.w;
        let mut t = 0;
        while t < w {
            let b = w - 1 - t;
            let same = (l::bit(&fa.zero, b) && l::bit(&fb.zero, b))
                || (l::bit(&fa.one, b) && l::bit(&fb.one, b));
            if !same {
                break;
            }
            t += 1;
        }
        if t == 0 || t >= w {
            return None;
        }
        let pred = Pred::from_code(self.attr[i][0])?;
        let pred = if opts.mutant == Some(NarrowRule::IcmpPrefix) {
            pred
        } else {
            match pred {
                Pred::Slt => Pred::Ult,
                Pred::Sle => Pred::Ule,
                Pred::Sgt => Pred::Ugt,
                Pred::Sge => Pred::Uge,
                p => p,
            }
        };
        let low = w - t;
        let (a, b) = (
            self.extract_of(args[0], 0, low),
            self.extract_of(args[1], 0, low),
        );
        Self::fire(st, NarrowRule::IcmpPrefix);
        Some(self.mk(Term::icmp(pred, a, b), None))
    }

    fn dividend(
        &mut self,
        n: u32,
        old: &[u32],
        args: &[u32],
        seen: Seen<'_>,
        opts: NarrowOpts,
        st: &mut NarrowStats,
    ) -> Option<u32> {
        let Seen { facts: f, guard } = seen;
        let i = n as usize;
        let (kind, w) = (self.kind[i], self.width[i]);
        if !matches!(kind, OpKind::DivU | OpKind::ModU) {
            return None;
        }
        let by_facts = f.map_or(w, |f| f.of(old[0]).used_bits());
        let by_guard = if guard == NONE { w } else { guard };
        let mut k = by_facts.min(by_guard);
        let rule = if by_guard < by_facts {
            NarrowRule::GuardedDividend
        } else {
            NarrowRule::DivDividend
        };
        if opts.mutant == Some(rule) && k > 1 {
            k -= 1;
        }
        if k >= w {
            return None;
        }
        // The array is `k` bits wide. A divisor with a 1 at or above bit `k` is larger than the
        // dividend: the quotient is 0 and the remainder the dividend. Any other divisor divides
        // on its low `k` bits. A divisor of 0 is refined: `big` is 0 and the top bits are 0,
        // where the old division left them free. A constant dividend narrows too: the result
        // has no division of the full width, so it cannot fold back to itself.
        let res = if k == 0 {
            self.konst(Bits::zero(w))
        } else {
            let x = self.extract_of(args[0], 0, k);
            let b = self.extract_of(args[1], 0, k);
            let inner = self.mk(Term::nary(kind, k, vec![x, b]), None);
            let inner = self.zext_to(inner, w);
            let hi = self.extract_of(args[1], k, w - k);
            let big = self.mk(Term::nary(OpKind::OrR, 1, vec![hi]), None);
            let on_big = if kind == OpKind::DivU {
                self.konst(Bits::zero(w))
            } else {
                self.zext_to(x, w)
            };
            Self::fire(st, NarrowRule::DivBig);
            if opts.mutant == Some(NarrowRule::DivBig) {
                inner
            } else {
                self.mk(Term::nary(OpKind::Mux, w, vec![big, on_big, inner]), None)
            }
        };
        Self::fire(st, rule);
        st.divisions += 1;
        st.dividend_bits += u64::from(w - k);
        Some(res)
    }
}
