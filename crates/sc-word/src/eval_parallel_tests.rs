//! The word-parallel evaluator against the reference evaluator, bit for bit.
//!
//! Random modules (fixed seeds) cover every op kind: widths from 1 to 200 bits, don't-care
//! sources, zero divisors, shifts in and out of range, signed ops, one-hot and other selects,
//! registers, latches and clock gates. Each module runs on 64 patterns; every pattern is also
//! run through [`Evaluator`], and value bits and care bits must be equal for every value.

use std::collections::BTreeSet;

use super::*;
use crate::bits::Bits;
use crate::eval::{Val, latch_next, memory_next, reg_next, write_ports};
use crate::op::{OpSpec, Reset, ResetKind};
use crate::ty::Ty;

/// `SplitMix64`.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number below `n`.
    fn below(&mut self, n: u32) -> u32 {
        u32::try_from(self.next() % u64::from(n)).unwrap_or(0)
    }

    fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }
}

const WIDTHS: [u32; 16] = [1, 2, 3, 4, 5, 7, 8, 16, 31, 32, 33, 63, 64, 65, 100, 130];

/// A random module under construction.
struct Gen {
    ir: WordIr,
    m: WModuleId,
    rng: Rng,
    /// Every value and its width.
    vals: Vec<(ValueId, u32)>,
    kinds: BTreeSet<u8>,
    names: u32,
    /// The memories made so far, each with the clock of its write ports.
    memories: Vec<(ValueId, ValueId)>,
    /// The write ports made so far: the priority of the next one, rising for every memory.
    ports_made: u32,
}

fn bits_of(width: u32, words: &[u32]) -> Bits {
    Bits::from_words(width, words).unwrap_or_else(|_| Bits::zero(width))
}

/// `width` bits from the words of `r`, the top bits cleared.
fn random_bits(rng: &mut Rng, width: u32) -> Bits {
    let words: Vec<u32> = (0..width.div_ceil(32))
        .map(|_| u32::try_from(rng.next() & 0xffff_ffff).unwrap_or(0))
        .collect();
    let mut b = Bits::zero(width);
    for k in 0..width {
        if words[(k / 32) as usize] >> (k % 32) & 1 == 1 {
            b = set_bit(&b, k);
        }
    }
    b
}

fn set_bit(b: &Bits, k: u32) -> Bits {
    let mut w = b.words().to_vec();
    w[(k / 32) as usize] |= 1 << (k % 32);
    bits_of(b.width(), &w)
}

impl Gen {
    fn new(seed: u64) -> Gen {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let mut g = Gen {
            ir,
            m,
            rng: Rng(seed),
            vals: Vec::new(),
            kinds: BTreeSet::new(),
            names: 0,
            memories: Vec::new(),
            ports_made: 0,
        };
        for _ in 0..3 {
            g.input(1);
        }
        for _ in 0..5 {
            let w = WIDTHS[g.rng.below(16) as usize];
            g.input(w);
        }
        g
    }

    fn name(&mut self, prefix: &str) -> String {
        self.names += 1;
        format!("{prefix}{}", self.names)
    }

    fn input(&mut self, width: u32) -> ValueId {
        let name = self.name("i");
        self.add(OpSpec::Input { name: &name, width }).unwrap()
    }

    /// Adds an op; `None` when the checked builder refuses it.
    fn add(&mut self, spec: OpSpec<'_>) -> Option<ValueId> {
        let op = self.ir.add_op(self.m, spec, None, None).ok()?;
        self.kinds.insert(self.ir.op_kind(op).code());
        let r = self.ir.op_results(op);
        if r.is_empty() {
            return None;
        }
        let v = ValueId::new(r.start);
        let w = self.ir.value_width(v);
        self.vals.push((v, w));
        Some(v)
    }

    fn width(&self, v: ValueId) -> u32 {
        self.ir.value_width(v)
    }

    fn pick(&mut self) -> ValueId {
        let i = self.rng.below(u32::try_from(self.vals.len()).unwrap_or(1));
        self.vals[i as usize].0
    }

    /// `v` resized to `w` bits: an extract, or a zero or sign extension.
    fn fit(&mut self, v: ValueId, w: u32) -> Option<ValueId> {
        let cw = self.width(v);
        match cw.cmp(&w) {
            std::cmp::Ordering::Equal => Some(v),
            std::cmp::Ordering::Greater => {
                let low = self.rng.below(cw - w + 1);
                self.add(OpSpec::Extract {
                    a: v,
                    low,
                    width: w,
                })
            }
            std::cmp::Ordering::Less => {
                let kind = if self.rng.chance(50) {
                    OpKind::Zext
                } else {
                    OpKind::Sext
                };
                self.add(OpSpec::Ext {
                    kind,
                    a: v,
                    width: w,
                })
            }
        }
    }

    /// A value of width `w`: an existing one or a resized one.
    fn pick_w(&mut self, w: u32) -> Option<ValueId> {
        let same: Vec<ValueId> = self
            .vals
            .iter()
            .filter(|(_, x)| *x == w)
            .map(|(v, _)| *v)
            .collect();
        if !same.is_empty() && self.rng.chance(60) {
            let i = self.rng.below(u32::try_from(same.len()).unwrap_or(1));
            return Some(same[i as usize]);
        }
        let v = self.pick();
        self.fit(v, w)
    }

    /// A shift amount of width `w`: often small, so the shift is in range.
    fn amount(&mut self, w: u32) -> Option<ValueId> {
        if self.rng.chance(60) {
            let v = self.pick();
            let low = self.fit(v, w.min(3))?;
            return self.fit(low, w);
        }
        self.pick_w(w)
    }

    fn constant(&mut self, w: u32) -> Option<ValueId> {
        let b = match self.rng.below(5) {
            0 => Bits::zero(w),
            1 => bits_of(w, &vec![u32::MAX; w.div_ceil(32) as usize]),
            2 => set_bit(&Bits::zero(w), w - 1),
            _ => random_bits(&mut self.rng, w),
        };
        self.add(OpSpec::Const(&b))
    }

    #[allow(clippy::too_many_lines, reason = "one arm per kind of random op")]
    fn step(&mut self) {
        let n = self.rng.below(100);
        let v = self.pick();
        let w = self.width(v);
        match n {
            0..=3 => {
                let cw = WIDTHS[self.rng.below(16) as usize];
                self.add(OpSpec::Undef { width: cw });
            }
            4..=6 => {
                let cw = WIDTHS[self.rng.below(16) as usize];
                self.constant(cw);
            }
            7..=14 => {
                let kind =
                    [OpKind::Add, OpKind::And, OpKind::Or, OpKind::Xor][self.rng.below(4) as usize];
                let count = 2 + self.rng.below(2) as usize;
                let mut args = vec![v];
                for _ in 1..count {
                    if let Some(x) = self.pick_w(w) {
                        args.push(x);
                    }
                }
                self.add(OpSpec::Nary { kind, args: &args });
            }
            15..=24 => {
                let kind = [
                    OpKind::Sub,
                    OpKind::Mul,
                    OpKind::DivU,
                    OpKind::DivS,
                    OpKind::ModU,
                    OpKind::ModS,
                ][self.rng.below(6) as usize];
                if let Some(x) = self.pick_w(w) {
                    self.add(OpSpec::Nary {
                        kind,
                        args: &[v, x],
                    });
                }
            }
            25..=28 => {
                let kind = [OpKind::Neg, OpKind::Not][self.rng.below(2) as usize];
                self.add(OpSpec::Nary { kind, args: &[v] });
            }
            29..=32 => {
                let kind = [OpKind::AndR, OpKind::OrR, OpKind::XorR][self.rng.below(3) as usize];
                self.add(OpSpec::Nary { kind, args: &[v] });
            }
            33..=40 => {
                let pred = Pred::from_code(self.rng.below(10)).unwrap();
                if let Some(x) = self.pick_w(w) {
                    self.add(OpSpec::Icmp { pred, a: v, b: x });
                }
            }
            41..=50 => {
                let kind = [OpKind::Shl, OpKind::ShrU, OpKind::ShrS][self.rng.below(3) as usize];
                if let Some(by) = self.amount(w) {
                    self.add(OpSpec::Nary {
                        kind,
                        args: &[v, by],
                    });
                }
            }
            51..=54 => {
                let width = 1 + self.rng.below(w);
                let low = self.rng.below(w - width + 1);
                self.add(OpSpec::Extract { a: v, low, width });
            }
            55..=58 => {
                let x = self.pick();
                if w + self.width(x) <= 200 {
                    self.add(OpSpec::Nary {
                        kind: OpKind::Concat,
                        args: &[v, x],
                    });
                }
            }
            59..=60 => {
                let count = 1 + self.rng.below(3);
                if w * count <= 200 {
                    self.add(OpSpec::Replicate { a: v, count });
                }
            }
            61..=64 => {
                let kind = [OpKind::Zext, OpKind::Sext][self.rng.below(2) as usize];
                let width = w + 1 + self.rng.below(70);
                self.add(OpSpec::Ext { kind, a: v, width });
            }
            65..=72 => {
                if let (Some(sel), Some(x)) = (self.pick_w(1), self.pick_w(w)) {
                    self.add(OpSpec::Mux { sel, t: v, f: x });
                }
            }
            73..=78 => {
                let count = 2 + self.rng.below(4);
                let Some(sel) = self.pick_w(count) else {
                    return;
                };
                let mut data = vec![v];
                for _ in 1..count {
                    if let Some(x) = self.pick_w(w) {
                        data.push(x);
                    }
                }
                self.add(OpSpec::OnehotMux { sel, data: &data });
            }
            79..=82 => {
                if let Some(en) = self.pick_w(1) {
                    self.add(OpSpec::Tristate { en, data: v });
                }
            }
            83..=90 => self.register(v),
            91..=94 => {
                if let Some(en) = self.pick_w(1) {
                    let name = self.name("l");
                    self.add(OpSpec::Latch {
                        name: &name,
                        en,
                        d: v,
                    });
                }
            }
            _ => {
                if let (Some(clk), Some(en), Some(te)) =
                    (self.pick_w(1), self.pick_w(1), self.pick_w(1))
                {
                    let name = self.name("g");
                    self.add(OpSpec::ClockGate {
                        name: &name,
                        clk,
                        en,
                        te,
                    });
                }
            }
        }
    }

    /// An array value of the module, if there is one.
    fn pick_array(&mut self) -> Option<ValueId> {
        let arrays: Vec<ValueId> = self
            .vals
            .iter()
            .map(|(v, _)| *v)
            .filter(|v| self.ir.value_ty(*v).is_array())
            .collect();
        (!arrays.is_empty())
            .then(|| arrays[self.rng.below(u32::try_from(arrays.len()).unwrap_or(1)) as usize])
    }

    /// An index: a small value of 1 to 5 bits (often in range), or a value that is partly
    /// unknown (a quotient, which is free for a zero divisor).
    fn index(&mut self) -> Option<ValueId> {
        let iw = [1, 2, 3, 5][self.rng.below(4) as usize];
        if self.rng.chance(20) {
            let x = self.pick_w(iw)?;
            let y = self.pick_w(iw)?;
            return self.add(OpSpec::Nary {
                kind: OpKind::DivU,
                args: &[x, y],
            });
        }
        self.amount(iw)
    }

    /// A sum of two to four terms with narrower and full-width factors.
    fn macc_step(&mut self) {
        let base = self.pick();
        let w = self.width(base);
        if self.ir.value_ty(base).is_array() || w > 70 {
            return;
        }
        let mut terms = Vec::new();
        for _ in 0..2 + self.rng.below(3) {
            let narrow = w > 1 && self.rng.chance(50);
            let fw = if narrow { 1 + self.rng.below(w - 1) } else { w };
            let pick = |g: &mut Gen| {
                let v = g.pick();
                (!g.ir.value_ty(v).is_array()).then_some(v)
            };
            let Some(a) = pick(self).and_then(|v| self.fit(v, fw)) else {
                return;
            };
            let b = if self.rng.chance(40) {
                let Some(x) = pick(self).and_then(|v| self.fit(v, fw)) else {
                    return;
                };
                Some(x)
            } else {
                None
            };
            terms.push(crate::MaccTerm {
                sub: self.rng.chance(40),
                a,
                b,
                ext: match (narrow, self.rng.chance(50)) {
                    (false, _) => crate::Ext::None,
                    (true, true) => crate::Ext::Sext,
                    (true, false) => crate::Ext::Zext,
                },
                shift: if w > 1 && self.rng.chance(40) {
                    self.rng.below(w)
                } else {
                    0
                },
            });
        }
        self.add(OpSpec::Macc {
            terms: &terms,
            width: w,
        });
    }

    /// One random array op: arrays of 1 to 6 elements of up to 40 bits, index widths from 1 to
    /// 5 bits so that indexes in and out of range both occur.
    fn array_step(&mut self) {
        match self.rng.below(10) {
            9 => self.macc_step(),
            8 => {
                // An extract at a computed start: starts in and past the end of the operand.
                let a = self.pick();
                let w = self.width(a);
                if self.ir.value_ty(a).is_array() {
                    return;
                }
                let width = 1 + self.rng.below(w.min(9) + 3);
                if let Some(start) = self.index() {
                    self.add(OpSpec::Shiftx { a, start, width });
                }
            }
            0 => {
                let v = self.pick();
                let w = self.width(v);
                if self.ir.value_ty(v).is_array() || w > 40 {
                    return;
                }
                let mut args = vec![v];
                for _ in 0..self.rng.below(5) {
                    if let Some(x) = self.pick_w(w) {
                        args.push(x);
                    }
                }
                self.add(OpSpec::ArrayCreate { args: &args });
            }
            1 => {
                let v = self.pick();
                let w = self.width(v);
                let t = self.ir.value_ty(v);
                if w > 120 {
                    return;
                }
                let to = if t.is_array() && self.rng.chance(40) {
                    Ty::Int(w)
                } else {
                    let divs: Vec<u32> = (1..=w).filter(|e| w.is_multiple_of(*e)).collect();
                    let e = divs[self.rng.below(u32::try_from(divs.len()).unwrap_or(1)) as usize];
                    Ty::array(w / e, e).unwrap()
                };
                self.add(OpSpec::Bitcast { a: v, to });
            }
            2 | 3 => {
                if let (Some(a), Some(i)) = (self.pick_array(), self.index()) {
                    self.add(OpSpec::ArrayGet { a, i });
                }
            }
            4 | 5 => {
                let Some(a) = self.pick_array() else { return };
                let Ty::Array { elem, .. } = self.ir.value_ty(a) else {
                    return;
                };
                if let (Some(i), Some(v)) = (self.index(), self.pick_w(elem)) {
                    self.add(OpSpec::ArrayInject { a, i, v });
                }
            }
            6 => {
                let v = self.pick();
                self.add(OpSpec::Freeze { a: v });
            }
            _ => {
                let Some(t) = self.pick_array() else { return };
                let ty = self.ir.value_ty(t);
                let same: Vec<ValueId> = self
                    .vals
                    .iter()
                    .map(|(v, _)| *v)
                    .filter(|v| self.ir.value_ty(*v) == ty)
                    .collect();
                let f = same[self.rng.below(u32::try_from(same.len()).unwrap_or(1)) as usize];
                if let Some(sel) = self.pick_w(1) {
                    self.add(OpSpec::Mux { sel, t, f });
                }
            }
        }
    }

    /// One random memory op: a memory of 1 to 6 rows of up to 40 bits, a read port or a write
    /// port of one of them, with addresses of 1 to 5 bits so that addresses in and out of range
    /// both occur. The write ports of a memory share its clock.
    fn memory_step(&mut self) {
        let pick = |g: &mut Gen| {
            let n = u32::try_from(g.memories.len()).ok().filter(|n| *n > 0)?;
            Some(g.memories[g.rng.below(n) as usize])
        };
        match self.rng.below(6) {
            0 => {
                let rows = 1 + self.rng.below(6);
                let width = [1, 2, 3, 8, 33, 40][self.rng.below(6) as usize];
                let Some(clk) = self.pick_w(1) else { return };
                let name = self.name("mem");
                let spec = OpSpec::Memory {
                    name: &name,
                    rows,
                    width,
                };
                if let Some(mem) = self.add(spec) {
                    self.memories.push((mem, clk));
                }
            }
            1 | 2 => {
                if let (Some((mem, _)), Some(addr)) = (pick(self), self.index()) {
                    self.add(OpSpec::ReadPort { mem, addr });
                }
            }
            _ => {
                let Some((mem, clk)) = pick(self) else { return };
                let Ty::Array { elem, .. } = self.ir.value_ty(mem) else {
                    return;
                };
                if let (Some(addr), Some(en), Some(data), Some(mask)) = (
                    self.index(),
                    self.pick_w(1),
                    self.pick_w(elem),
                    self.pick_w(elem),
                ) {
                    self.ports_made += 1;
                    let priority = self.ports_made;
                    self.add(OpSpec::WritePort {
                        mem,
                        clk,
                        addr,
                        en,
                        data,
                        mask,
                        priority,
                    });
                }
            }
        }
    }

    fn register(&mut self, d: ValueId) {
        let w = self.width(d);
        let Some(clk) = self.pick_w(1) else { return };
        let en = if self.rng.chance(50) {
            self.pick_w(1)
        } else {
            None
        };
        let reset = if self.rng.chance(50) {
            let signal = self.pick_w(1);
            let value = self.constant(w);
            signal.zip(value).map(|(signal, value)| Reset {
                kind: if self.rng.chance(50) {
                    ResetKind::Async
                } else if en.is_some() && self.rng.chance(50) {
                    ResetKind::SyncEn
                } else {
                    ResetKind::Sync
                },
                signal,
                value,
            })
        } else {
            None
        };
        let name = self.name("r");
        self.add(OpSpec::Reg {
            name: &name,
            clk,
            d,
            en,
            reset,
        });
    }

    /// The values the caller gives: inputs and the results of state.
    fn sources(&self) -> Vec<ValueId> {
        self.vals
            .iter()
            .map(|(v, _)| *v)
            .filter(|v| {
                matches!(
                    self.ir.op_kind(self.ir.value_op(*v)),
                    OpKind::Input
                        | OpKind::Reg
                        | OpKind::Memory
                        | OpKind::Latch
                        | OpKind::ClockGate
                )
            })
            .collect()
    }
}

/// 64 patterns of `width` bits, as the value of each pattern. Pattern 0 is all zeros and
/// pattern 1 all ones; the others mix random values, small values, single bits, the minimum
/// signed value and sparse values, so that zero divisors, shifts in range and one-hot selects
/// occur.
fn lane_values(rng: &mut Rng, width: u32) -> Vec<Bits> {
    (0..64)
        .map(|l| match (l, rng.below(7)) {
            (0, _) => Bits::zero(width),
            (1, _) => bits_of(width, &vec![u32::MAX; width.div_ceil(32) as usize]),
            (_, 0) => random_bits(rng, width),
            (_, 1) => {
                let mut b = Bits::zero(width);
                for k in 0..width.min(4) {
                    if rng.chance(50) {
                        b = set_bit(&b, k);
                    }
                }
                b
            }
            (_, 2) => set_bit(&Bits::zero(width), rng.below(width)),
            (_, 3) => set_bit(&Bits::zero(width), width - 1),
            (_, 4) => {
                let (x, y) = (random_bits(rng, width), random_bits(rng, width));
                let z = random_bits(rng, width);
                let w: Vec<u32> = x
                    .words()
                    .iter()
                    .zip(y.words())
                    .zip(z.words())
                    .map(|((a, b), c)| a & b & c)
                    .collect();
                bits_of(width, &w)
            }
            (_, 5) => {
                let mut b = bits_of(width, &vec![u32::MAX; width.div_ceil(32) as usize]);
                for k in 0..width.min(4) {
                    if rng.chance(50) {
                        let mut w = b.words().to_vec();
                        w[(k / 32) as usize] &= !(1 << (k % 32));
                        b = bits_of(width, &w);
                    }
                }
                b
            }
            _ => Bits::zero(width),
        })
        .collect()
}

/// The bit planes of 64 patterns.
fn planes(width: u32, lanes: &[Bits]) -> Vec<u64> {
    (0..width)
        .map(|k| {
            lanes
                .iter()
                .enumerate()
                .fold(0u64, |p, (l, b)| p | u64::from(b.bit(k)) << l)
        })
        .collect()
}

/// Pattern `l` of planes, as a [`Bits`].
fn lane(p: &[u64], l: usize) -> Bits {
    let width = u32::try_from(p.len()).unwrap_or(0);
    let mut words = vec![0u32; p.len().div_ceil(32)];
    for (k, x) in p.iter().enumerate() {
        if x >> l & 1 == 1 {
            words[k / 32] |= 1 << (k % 32);
        }
    }
    bits_of(width, &words)
}

/// What a comparison saw.
#[derive(Default)]
struct Seen {
    /// Values with a care mask that is neither full nor empty.
    partial: u32,
    /// Values with no care bit.
    unknown: u32,
    /// Signed divide or remainder of the minimum value by -1, both known.
    min_by_minus_one: u32,
    /// Divide or remainder by a known zero of a known value.
    zero_divisor: u32,
    /// Shifts whose amount has a care mask that is neither full nor empty.
    partial_amount: u32,
    /// Memories with at least one write port.
    writes: u32,
    /// Next contents of such a memory that are not fully defined.
    partial_writes: u32,
}

/// Counts the corner cases that the operands of `op` hit in one pattern.
fn count_corners(ir: &WordIr, op: OpId, want: &[(ValueId, Val)], seen: &mut Seen) {
    let kind = ir.op_kind(op);
    let args = ir.op_args(op);
    if args.len() != 2 {
        return;
    }
    let get = |i: usize| want.iter().find(|(v, _)| *v == args[i]).map(|(_, x)| x);
    let (Some(a), Some(b)) = (get(0), get(1)) else {
        return;
    };
    let ones = |x: &Val| (0..x.bits.width()).all(|k| x.bits.bit(k));
    let zero = |x: &Val| (0..x.bits.width()).all(|k| !x.bits.bit(k));
    let min = |x: &Val| {
        let w = x.bits.width();
        x.bits.bit(w - 1) && (0..w - 1).all(|k| !x.bits.bit(k))
    };
    match kind {
        OpKind::DivS | OpKind::ModS if a.is_known() && b.is_known() => {
            if min(a) && ones(b) {
                seen.min_by_minus_one += 1;
            }
            if zero(b) {
                seen.zero_divisor += 1;
            }
        }
        OpKind::DivU | OpKind::ModU if a.is_known() && b.is_known() && zero(b) => {
            seen.zero_divisor += 1;
        }
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS
            if !b.is_known() && b.care.words().iter().any(|w| *w != 0) =>
        {
            seen.partial_amount += 1;
        }
        _ => {}
    }
}

/// Runs `g` on 64 patterns through both evaluators and compares every value, and the next
/// state of every register and latch. `tamper` changes the word-parallel result first.
fn compare(
    g: &Gen,
    rng: &mut Rng,
    seen: &mut Seen,
    tamper: impl Fn(&mut PlaneVals<'_>),
) -> Result<(), String> {
    let sources = g.sources();
    let lanes: Vec<(ValueId, Vec<Bits>)> = sources
        .iter()
        .map(|v| (*v, lane_values(rng, g.width(*v))))
        .collect();
    let given: Vec<(ValueId, Vec<u64>)> = lanes
        .iter()
        .map(|(v, l)| (*v, planes(g.width(*v), l)))
        .collect();
    let free: Vec<(ValueId, &[u64])> = given.iter().map(|(v, p)| (*v, p.as_slice())).collect();
    let par = ParallelEvaluator::new(&g.ir, g.m).map_err(|d| d.message)?;
    let mut got = par.eval(&free).map_err(|d| d.message)?;
    tamper(&mut got);
    let reference = Evaluator::new(&g.ir, g.m).map_err(|d| d.message)?;
    for l in 0..64 {
        let one: Vec<(ValueId, Bits)> = lanes.iter().map(|(v, b)| (*v, b[l].clone())).collect();
        let want = reference.eval(&one).map_err(|d| d.message)?;
        let ids: Vec<ValueId> = got.iter().map(|(v, _)| v).collect();
        let want_ids: Vec<ValueId> = want.iter().map(|(v, _)| *v).collect();
        if ids != want_ids {
            return Err(format!("pattern {l}: values {ids:?}, want {want_ids:?}"));
        }
        for (v, val) in &want {
            let p = got.get(*v).unwrap();
            let have = Val {
                bits: lane(p.bits, l),
                care: lane(p.care, l),
            };
            if have != *val {
                return Err(format!(
                    "pattern {l}: {v} ({}) bits {:?} care {:?}, want bits {:?} care {:?}",
                    g.ir.op_kind(g.ir.value_op(*v)).name(),
                    have.bits,
                    have.care,
                    val.bits,
                    val.care
                ));
            }
            if val.is_known() {
                continue;
            }
            if val.care.words().iter().all(|w| *w == 0) {
                seen.unknown += 1;
            } else {
                seen.partial += 1;
            }
        }
        for (mem, ports) in write_ports(&g.ir, g.m) {
            let have = memory_next_lanes(&g.ir, mem, &ports, &got).map_err(|d| d.message)?;
            let want = memory_next(&g.ir, mem, &ports, &want).map_err(|d| d.message)?;
            let have = Val {
                bits: lane(&have.bits, l),
                care: lane(&have.care, l),
            };
            if have != want {
                return Err(format!(
                    "pattern {l}: next contents of {mem} after {} ports, bits {:?} care {:?}, want bits {:?} care {:?}",
                    ports.len(),
                    have.bits,
                    have.care,
                    want.bits,
                    want.care
                ));
            }
            seen.writes += u32::from(!ports.is_empty());
            seen.partial_writes += u32::from(!want.is_known());
        }
        for op in g.ir.ops_of(g.m) {
            count_corners(&g.ir, op, &want, seen);
            let (par_next, ref_next) = match g.ir.op_kind(op) {
                OpKind::Reg => (reg_next_lanes(&g.ir, op, &got), reg_next(&g.ir, op, &want)),
                OpKind::Latch => (
                    latch_next_lanes(&g.ir, op, &got),
                    latch_next(&g.ir, op, &want),
                ),
                _ => continue,
            };
            let (p, r) = (
                par_next.map_err(|d| d.message)?,
                ref_next.map_err(|d| d.message)?,
            );
            let have = Val {
                bits: lane(&p.bits, l),
                care: lane(&p.care, l),
            };
            if have != r {
                return Err(format!(
                    "pattern {l}: next state of {op} ({}) bits {:?} care {:?}, want bits {:?} care {:?}",
                    g.ir.op_kind(op).name(),
                    have.bits,
                    have.care,
                    r.bits,
                    r.care
                ));
            }
        }
    }
    Ok(())
}

fn module(seed: u64) -> Gen {
    let mut g = Gen::new(seed);
    for i in 0..60 {
        g.step();
        if i % 3 == 0 {
            g.array_step();
        }
        if i % 3 == 1 {
            g.memory_step();
        }
    }
    g
}

#[test]
fn parallel_evaluator_equals_the_reference_on_random_modules() {
    let mut kinds = BTreeSet::new();
    let mut seen = Seen::default();
    for seed in 0..160u64 {
        let g = module(seed);
        let mut rng = Rng(seed ^ 0xA5A5);
        if let Err(e) = compare(&g, &mut rng, &mut seen, |_| {}) {
            panic!("module of seed {seed}: {e}");
        }
        kinds.extend(g.kinds);
    }
    let missing: Vec<&str> = OpKind::ALL
        .iter()
        .filter(|k| !matches!(k, OpKind::Output | OpKind::Inst))
        .filter(|k| !kinds.contains(&k.code()))
        .map(|k| k.name())
        .collect();
    assert!(missing.is_empty(), "no random module has {missing:?}");
    assert!(seen.partial >= 2000, "partial care masks: {}", seen.partial);
    assert!(seen.unknown >= 2000, "unknown values: {}", seen.unknown);
    assert!(
        seen.min_by_minus_one >= 5,
        "minimum signed value by -1: {}",
        seen.min_by_minus_one
    );
    assert!(
        seen.zero_divisor >= 50,
        "zero divisors: {}",
        seen.zero_divisor
    );
    assert!(
        seen.partial_amount >= 50,
        "shift amounts with partial care: {}",
        seen.partial_amount
    );
    assert!(seen.writes >= 2000, "memories with ports: {}", seen.writes);
    assert!(
        seen.partial_writes >= 100,
        "contents that are not fully defined: {}",
        seen.partial_writes
    );
}

#[test]
fn comparison_finds_a_wrong_care_bit_and_a_wrong_value_bit() {
    let find = |g: &Gen| {
        g.vals
            .iter()
            .find(|(v, w)| *w > 1 && g.ir.op_kind(g.ir.value_op(*v)) == OpKind::Add)
            .map(|(v, _)| *v)
    };
    let (g, target) = (0..)
        .map(module)
        .find_map(|g| find(&g).map(|t| (g, t)))
        .unwrap();
    let mut seen = Seen::default();
    let care = compare(&g, &mut Rng(1), &mut seen, |vals| {
        let i = vals.values.binary_search(&target).unwrap();
        let at = vals.offs[i];
        vals.care[at] ^= 1 << 5;
    });
    let msg = care.unwrap_err();
    assert!(
        msg.contains(&format!("{target} (word.add)")),
        "the message names the value: {msg}"
    );
    let bit = compare(&g, &mut Rng(1), &mut seen, |vals| {
        let i = vals.values.binary_search(&target).unwrap();
        let at = vals.offs[i];
        vals.bits[at] ^= 1 << 9;
    });
    assert!(bit.is_err(), "a wrong value bit is found");
}

#[test]
fn free_values_are_refused_like_the_reference() {
    let mut g = Gen::new(9);
    let out = g.vals[0].0;
    let wide = g.vals[3].0;
    let w = g.width(wide);
    let par = ParallelEvaluator::new(&g.ir, g.m).unwrap();
    let one = vec![0u64; 1];
    // Wrong plane count.
    let e = par.eval(&[(out, &[0u64; 3])]).unwrap_err();
    assert_eq!(e.code(), WRD0302, "{}", e.message);
    assert!(
        e.message.contains("has 3 bits, and the value has 1"),
        "{}",
        e.message
    );
    // Given twice.
    let e = par.eval(&[(out, &one), (out, &one)]).unwrap_err();
    assert_eq!(e.code(), WRD0302, "{}", e.message);
    assert!(e.message.contains("is given twice"), "{}", e.message);
    // Not a value.
    let e = par.eval(&[(ValueId::new(9999), &one)]).unwrap_err();
    assert_eq!(e.code(), WRD0302, "{}", e.message);
    assert!(e.message.contains("does not exist"), "{}", e.message);
    // An op reads a source that is not given.
    let x = g.pick_w(w).unwrap();
    g.add(OpSpec::Nary {
        kind: OpKind::Not,
        args: &[x],
    });
    let par = ParallelEvaluator::new(&g.ir, g.m).unwrap();
    let e = par.eval(&[]).unwrap_err();
    assert_eq!(e.code(), WRD0301, "{}", e.message);
    let reference = Evaluator::new(&g.ir, g.m).unwrap().eval(&[]).unwrap_err();
    assert_eq!(e.message, reference.message);
}

#[test]
fn next_state_helpers_check_their_op() {
    let mut g = Gen::new(11);
    let d = g.vals[3].0;
    let en = g.vals[0].0;
    g.add(OpSpec::Latch { name: "lq", en, d });
    let latch_value = g.vals.last().unwrap().0;
    let latch = g.ir.value_op(latch_value);
    let par = ParallelEvaluator::new(&g.ir, g.m).unwrap();
    let given: Vec<(ValueId, Vec<u64>)> = g
        .sources()
        .iter()
        .map(|v| (*v, vec![0u64; g.width(*v) as usize]))
        .collect();
    let free: Vec<(ValueId, &[u64])> = given.iter().map(|(v, p)| (*v, p.as_slice())).collect();
    let vals = par.eval(&free).unwrap();
    let e = reg_next_lanes(&g.ir, latch, &vals).unwrap_err();
    assert_eq!(e.code(), WRD0303, "{}", e.message);
    assert!(
        e.message.contains("reg_next needs a word.reg"),
        "{}",
        e.message
    );
    let input = g.ir.value_op(en);
    let e = latch_next_lanes(&g.ir, input, &vals).unwrap_err();
    assert_eq!(e.code(), WRD0303, "{}", e.message);
}

#[test]
fn wide_onehot_mux_agrees_with_reference_evaluator() {
    for n in [64usize, 256, 2048] {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        let sel = ir
            .add_op(
                m,
                OpSpec::Input {
                    name: "sel",
                    width: n as u32,
                },
                None,
                None,
            )
            .unwrap();
        let sel = ValueId::new(ir.op_results(sel).start);
        let sel_dc = ir.add_op(m, OpSpec::Undef { width: n as u32 }, None, None).unwrap();
        let sel_dc = ValueId::new(ir.op_results(sel_dc).start);
        let mask = ir
            .add_op(
                m,
                OpSpec::Input {
                    name: "mask",
                    width: n as u32,
                },
                None,
                None,
            )
            .unwrap();
        let mask = ValueId::new(ir.op_results(mask).start);
        let use_dc_op = ir
            .add_op(m, OpSpec::Input { name: "use_dc", width: 1 }, None, None)
            .unwrap();
        let use_dc_val = ValueId::new(ir.op_results(use_dc_op).start);
        let mux_sel = ir
            .add_op(
                m,
                OpSpec::Mux {
                    sel: use_dc_val,
                    t: sel_dc,
                    f: sel,
                },
                None,
                None,
            )
            .unwrap();
        let mux_sel = ValueId::new(ir.op_results(mux_sel).start);
        // Keep data deterministic per row with an extra don't-care bit on one lane.
        let mut data = Vec::with_capacity(n);
        let d_in = ir
            .add_op(m, OpSpec::Input { name: "d", width: 4 }, None, None)
            .unwrap();
        let d_in = ValueId::new(ir.op_results(d_in).start);
        for i in 0..n {
            let k = Bits::from_u64(4, (i as u64) & 0xf).unwrap();
            let c = ir.add_op(m, OpSpec::Const(&k), None, None).unwrap();
            let c = ValueId::new(ir.op_results(c).start);
            let x = ir
                .add_op(
                    m,
                    OpSpec::Nary {
                        kind: OpKind::Xor,
                        args: &[d_in, c],
                    },
                    None,
                    None,
                )
                .unwrap();
            data.push(ValueId::new(ir.op_results(x).start));
        }
        let oh = ir
            .add_op(
                m,
                OpSpec::OnehotMux {
                    sel: mux_sel,
                    data: &data,
                },
                None,
                None,
            )
            .unwrap();
        let oh = ValueId::new(ir.op_results(oh).start);
        let oh2 = ir
            .add_op(
                m,
                OpSpec::OnehotMux {
                    sel: mask,
                    data: &data,
                },
                None,
                None,
            )
            .unwrap();
        let oh2 = ValueId::new(ir.op_results(oh2).start);

        let words_n = n.div_ceil(64);
        let mut sel_planes = vec![0u64; n];
        let mut mask_planes = vec![0u64; n];
        // Lanes 0..n/2: exactly one bit hot; lane 60: 0 hot; lane 61: 2 hot; lane 62: don't care.
        for lane in 0..64usize {
            if lane < 58 {
                let bit = (lane * 37) % n;
                sel_planes[bit] |= 1u64 << lane;
                mask_planes[bit] |= 1u64 << lane;
            } else if lane == 61 {
                sel_planes[0] |= 1u64 << lane;
                sel_planes[n - 1] |= 1u64 << lane;
                mask_planes[1] |= 1u64 << lane;
            } else if lane == 62 {
                sel_planes[2] |= 1u64 << lane;
            }
        }
        let mut use_dc_plane = [0u64];
        use_dc_plane[0] |= 1u64 << 62;
        let d_planes = [0x0123_4567_89ab_cdefu64, 0xfedc_ba98_7654_3210u64, 0xaaaa_5555_aaaa_5555u64, 0x0f0f_f0f0_3333_ccccu64];

        let par = ParallelEvaluator::new(&ir, m).unwrap();
        let par_out = par
            .eval(&[
                (sel, &sel_planes),
                (mask, &mask_planes),
                (use_dc_val, &use_dc_plane),
                (d_in, &d_planes),
            ])
            .unwrap();

        let ref_ev = Evaluator::new(&ir, m).unwrap();
        let mut got_vals = Vec::with_capacity(64);
        let lane_bits = |planes: &[u64], lane: usize| -> Bits {
            let mut ws = vec![0u32; planes.len().div_ceil(32)];
            for (b, p) in planes.iter().enumerate() {
                if (p >> lane) & 1 == 1 {
                    ws[b / 32] |= 1u32 << (b % 32);
                }
            }
            Bits::from_words(planes.len() as u32, &ws).unwrap()
        };
        let mut ref_oh_b = [0u64; 4];
        let mut ref_oh_c = [0u64; 4];
        let mut ref_oh2_b = [0u64; 4];
        let mut ref_oh2_c = [0u64; 4];
        for lane in 0..64usize {
            let r = ref_ev
                .eval(&[
                    (sel, lane_bits(&sel_planes, lane)),
                    (mask, lane_bits(&mask_planes, lane)),
                    (use_dc_val, lane_bits(&use_dc_plane, lane)),
                    (d_in, lane_bits(&d_planes, lane)),
                ])
                .unwrap();
            let vo = &r.iter().find(|(id, _)| *id == oh).unwrap().1;
            let vo2 = &r.iter().find(|(id, _)| *id == oh2).unwrap().1;
            for k in 0..4usize {
                if vo.bits.bit(k as u32) {
                    ref_oh_b[k] |= 1u64 << lane;
                }
                if vo.care.bit(k as u32) {
                    ref_oh_c[k] |= 1u64 << lane;
                }
                if vo2.bits.bit(k as u32) {
                    ref_oh2_b[k] |= 1u64 << lane;
                }
                if vo2.care.bit(k as u32) {
                    ref_oh2_c[k] |= 1u64 << lane;
                }
            }
            got_vals.push(lane);
        }
        let _ = (words_n, got_vals);
        let p_oh = par_out.get(oh).unwrap();
        let p_oh2 = par_out.get(oh2).unwrap();
        assert_eq!(p_oh.bits, &ref_oh_b, "n={n} oh bits");
        assert_eq!(p_oh.care, &ref_oh_c, "n={n} oh care");
        assert_eq!(p_oh2.bits, &ref_oh2_b, "n={n} oh2 bits");
        assert_eq!(p_oh2.care, &ref_oh2_c, "n={n} oh2 care");
    }
}
