//! A truth table as a short straight-line program over registers of lanes.
//!
//! The registers `0..k` hold the inputs; the program writes the others. The table is expanded
//! on its last input (Shannon), constant cofactors folded: `f = s ? hi : lo` is
//! `((hi ^ lo) & s) ^ lo`, and a cofactor that is zero or the complement of the other is one
//! operation. The same program runs over any number of words at once.

/// Registers: 6 inputs and 2 temporaries for each level of the expansion, with room to spare.
pub(crate) const REGS: usize = 20;

pub(crate) const AND: u32 = 0;
pub(crate) const XOR: u32 = 1;
pub(crate) const NOT: u32 = 2;
/// `dst = !a & b`.
pub(crate) const ANDN: u32 = 3;
pub(crate) const ZERO: u32 = 4;
pub(crate) const ONES: u32 = 5;

#[allow(clippy::cast_possible_truncation, reason = "registers are below 20")]
pub(crate) fn op(kind: u32, dst: usize, a: usize, b: usize) -> u32 {
    kind | (dst as u32) << 3 | (a as u32) << 8 | (b as u32) << 13
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Val {
    Zero,
    One,
    Reg(usize),
}

struct Gen {
    ops: Vec<u32>,
}

impl Gen {
    fn fill(&mut self, v: Val, sp: usize) -> usize {
        match v {
            Val::Reg(r) => r,
            Val::Zero => {
                self.ops.push(op(ZERO, sp, 0, 0));
                sp
            }
            Val::One => {
                self.ops.push(op(ONES, sp, 0, 0));
                sp
            }
        }
    }

    /// The value of the table `tt` of `k` inputs, temporaries from `sp` up.
    fn expand(&mut self, tt: u64, k: usize, sp: usize) -> Val {
        if k == 0 {
            return if tt & 1 == 1 { Val::One } else { Val::Zero };
        }
        let half = 1usize << (k - 1);
        let mask = (1u64 << half) - 1;
        let (lo, hi) = (tt & mask, (tt >> half) & mask);
        let s = k - 1;
        if lo == hi {
            return self.expand(lo, k - 1, sp);
        }
        if lo == 0 && hi == mask {
            return Val::Reg(s);
        }
        if lo == mask && hi == 0 {
            self.ops.push(op(NOT, sp, s, 0));
            return Val::Reg(sp);
        }
        if lo == 0 {
            // s & hi
            let h = self.expand(hi, k - 1, sp);
            let h = self.fill(h, sp);
            self.ops.push(op(AND, sp, s, h));
            return Val::Reg(sp);
        }
        if hi == 0 {
            // !s & lo
            let l = self.expand(lo, k - 1, sp);
            let l = self.fill(l, sp);
            self.ops.push(op(ANDN, sp, s, l));
            return Val::Reg(sp);
        }
        // ((hi ^ lo) & s) ^ lo
        let h = self.expand(hi, k - 1, sp);
        let h = self.fill(h, sp);
        let l = self.expand(lo, k - 1, sp + 1);
        let l = self.fill(l, sp + 1);
        self.ops.push(op(XOR, sp, h, l));
        self.ops.push(op(AND, sp, sp, s));
        self.ops.push(op(XOR, sp, sp, l));
        Val::Reg(sp)
    }
}

/// The program of a table of `k` inputs and the register that holds the result.
pub(crate) fn compile(tt: u64, k: usize) -> (Vec<u32>, usize) {
    let mut g = Gen { ops: Vec::new() };
    let v = g.expand(tt, k, k);
    let r = g.fill(v, k);
    (g.ops, r)
}
