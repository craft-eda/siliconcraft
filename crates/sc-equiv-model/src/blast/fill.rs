//! The undefined bits of gold as free inputs with a place.
//!
//! The value rail of a bit whose x rail is 1 has no meaning, so gold may take any function
//! there. With a [`Fills`] the blaster makes one free input for each bit that a source of x
//! makes undefined ([`Bit`]) in place of the constant 0, and keeps what is known about the source
//! ([`Place`]): the index and the rows of an array read, or the other arms of a choice. The caller
//! puts a function in the place of each input.
//!
//! Why any function is right: the input is on the value rail only where the x rail of the same bit
//! is 1. By property (b) of [`super::logic`] no defined bit of any later op depends on it, and by
//! property (a) no x rail does. An x constant has the x rail 1. A dynamic slice makes its undefined
//! part itself, so its input is gated by "the index is outside the value" (`Fills::own`).
//!
//! **Arithmetic.** An x bit of an operand makes every bit of a sum, a product or a quotient x. The value
//! that the circuit gives there is a function of the operands, and not every function: `2**k - 1` is all
//! ones below some bit for every `k`. So a result bit `v` with the x rail `x` becomes `v ^ (x & f)`, with a free
//! input `f` of its own (`Fills::arith`). With `f = 0` it is what the circuit gives, and with `f = v ^ w` it
//! is `w` where `x` is 1, for any `w`. Where `x` is 0 it is `v` for each `f`, so (b) holds for the
//! result. The x rail is made before `f` and is not changed, so (a) holds. This argument asks nothing of
//! the circuit but that `x` is the x rail of the bit. In particular:
//!
//! - A fused sum ([`super::fuse`]) is one op: its root gets the inputs, with the x rail of the root,
//!   which is 1 where a leaf is x. No op reads a value inside the tree, so none is changed there.
//! - A product or a sum that is cut to its low bits has inputs on these. The bits above are inputs
//!   already, and nothing reads them.
//! - `/` and `%` share a divider ([`super::arith::DivCache`]) by the literals of their operands. The cache
//!   holds the quotient and the remainder of the circuit. The inputs come after it, for each op its own.
//! - A register that stores a result holds a 0 or a 1 in the next step ([`crate::step`]). The claim about
//!   its next value says "undefined or equal" with the x rail of this value, so there `f` has no say either.
//!   The value that the register has then is the one of the implementation.
//! - [`Op::TwoState`], the exception to (b), reads 0 for an x bit, so it does not depend on `f`.
//!
//! No input is made where the x rail is the constant 0, and none for a sum without an operand that can be x.
//!
//! Not every undefined bit has a place: a division by 0, a shift by an undefined amount, a comparison, an
//! undriven or a three-state net keep the value of the op.

use std::collections::BTreeMap;

use super::{Encoding, Refusal, XLit, logic};
use crate::aig::{AigBuilder, Lit};
use crate::ir::{Base, Bit4, Module, Node, Op, SigId};
use crate::rules::Rules;

/// The kind of a source of undefined bits.
#[derive(Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// The end of a chain of choices `index == k ? row k : ..` over the rows of an array.
    Read,
    /// The part of a dynamic slice outside the value.
    Slice,
    /// A constant x in an arm of a conditional or a select.
    Arm,
    /// A constant x that anything else reads.
    Const,
    /// The result of an arithmetic op with an undefined operand. The value of the bit is that of
    /// the circuit, flipped where the input is 1.
    Arith,
}

/// Where undefined bits come from.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Place {
    /// The kind.
    pub kind: Kind,
    /// The value bits of the index, bit 0 first; empty without one.
    pub idx: Vec<Lit>,
    /// The rows by index ([`Kind::Read`]), the bits of the value as rows of one bit
    /// ([`Kind::Slice`]), the other arms by position ([`Kind::Arm`]) or what the circuit gives as the
    /// one row ([`Kind::Arith`]).
    pub rows: Vec<(u64, Vec<Lit>)>,
}

/// One undefined bit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Bit {
    /// The free input that stands for its value. Its variable is above every variable that its
    /// place reads.
    pub var: Lit,
    /// The place, by position in [`Fills::places`].
    pub place: u32,
    /// The bit of the result of the source.
    pub bit: u32,
    /// The bit of the result: the input itself, or for [`Kind::Arith`] the gate that flips.
    pub out: Lit,
}

/// The undefined bits of an encoding, in the order they were made.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Fills {
    /// The places.
    pub places: Vec<Place>,
    /// The bits.
    pub bits: Vec<Bit>,
}

/// The wiring without bits that [`Around::lits`] looks through, one after the other. Nothing rests on what is
/// behind it: a place then has fewer rows.
const LATE: u32 = 256;

/// What [`Fills::arms`] reads of the module and of the bits made so far.
pub(crate) struct Around<'a> {
    pub(crate) module: &'a Module,
    /// The node that drives each signal.
    pub(crate) def: &'a BTreeMap<SigId, usize>,
    /// The nodes that read each node.
    pub(crate) users: &'a BTreeMap<usize, Vec<usize>>,
    pub(crate) values: &'a BTreeMap<SigId, Vec<XLit>>,
    /// By node, whether its turn has come. Wiring among them can have no bits yet.
    pub(crate) passed: &'a [bool],
}

impl Around<'_> {
    fn constant(&self, s: SigId) -> Option<&[Bit4]> {
        match self.def.get(&s).map(|d| &self.module.nodes[*d].op) {
            Some(Op::Const(b)) => Some(b.bits()),
            _ => None,
        }
    }

    fn lits(&self, s: SigId) -> Option<Vec<Lit>> {
        self.lits_within(s, LATE)
    }

    /// [`Around::lits`] through at most `depth` pieces of wiring without bits.
    fn lits_within(&self, s: SigId, depth: u32) -> Option<Vec<Lit>> {
        if let Some(bits) = self.values.get(&s) {
            return Some(bits.iter().map(|b| b.v).collect());
        }
        // Wiring whose bits are made late has those of its operands, which have their bits or are such wiring too.
        let d = *self.def.get(&s)?;
        let n = self
            .passed
            .get(d)
            .filter(|p| **p)
            .map(|_| &self.module.nodes[d])?;
        let depth = depth.checked_sub(1)?;
        let of = |a: &SigId| self.lits_within(*a, depth);
        match n.op {
            Op::Concat => {
                let parts: Option<Vec<Vec<Lit>>> = n.args.iter().rev().map(of).collect();
                Some(parts?.concat())
            }
            Op::Repl(k) => Some(of(n.args.first()?)?.repeat(k as usize)),
            Op::Slice { lo, width } => {
                let v = of(n.args.first()?)?;
                v.get(lo as usize..(lo + width) as usize)
                    .map(<[Lit]>::to_vec)
            }
            Op::Ext { signed, width } => {
                let mut v = of(n.args.first()?)?;
                let fill = v.last().copied().filter(|_| signed).unwrap_or(Lit::FALSE);
                v.resize(width as usize, fill);
                Some(v)
            }
            _ => None,
        }
    }

    /// The bits of a row. A slice of an array may have no bits yet when the array has.
    fn row(&self, s: SigId) -> Option<Vec<Lit>> {
        self.lits(s).or_else(|| {
            let d = &self.module.nodes[*self.def.get(&s)?];
            let Op::Slice { lo, width } = d.op else {
                return None;
            };
            let v = self.lits(*d.args.first()?)?;
            v.get(lo as usize..(lo + width) as usize)
                .map(<[Lit]>::to_vec)
        })
    }

    /// Node `j` as `index == key ? row : ..`: the index, the key and the row.
    fn step(&self, j: usize) -> Option<(SigId, u64, SigId)> {
        let n = &self.module.nodes[j];
        let Op::Mux { .. } = n.op else { return None };
        let hit = &self.module.nodes[*self.def.get(n.args.first()?)?];
        let Op::Eq = hit.op else { return None };
        let key = self.constant(*hit.args.get(1)?)?;
        if key.len() > 63 {
            return None;
        }
        let mut v = 0u64;
        for (b, x) in key.iter().enumerate() {
            match x {
                Bit4::One => v |= 1 << b,
                Bit4::Zero => {}
                Bit4::X | Bit4::Z => return None,
            }
        }
        Some((*hit.args.first()?, v, *n.args.get(1)?))
    }

    /// The index and the rows of the chain that starts at node `i`, from its last row out.
    fn chain(&self, i: usize) -> (Vec<Lit>, Vec<(u64, Vec<Lit>)>) {
        let mut rows = Vec::new();
        let Some((s, _, _)) = self.step(i) else {
            return (Vec::new(), rows);
        };
        let mut at = i;
        while let Some((s2, key, r)) = self.step(at) {
            let Some(r) = self.row(r).filter(|_| s2 == s) else {
                break;
            };
            rows.push((key, r));
            let next = self.users.get(&at).map(Vec::as_slice).unwrap_or_default();
            let [u] = next else { break };
            if self.module.nodes[*u].args.get(2) != Some(&self.module.nodes[at].out) {
                break;
            }
            at = *u;
        }
        (self.lits(s).unwrap_or_default(), rows)
    }
}

impl Fills {
    fn place(&mut self, p: Place) -> u32 {
        self.places.push(p);
        u32::try_from(self.places.len() - 1).unwrap_or(u32::MAX)
    }

    /// A new free input for bit `bit` of the place `place`.
    fn fresh(&mut self, aig: &mut AigBuilder, place: u32, bit: usize) -> Lit {
        let var = aig.input(format!("undefined{}", self.bits.len()));
        let bit = u32::try_from(bit).unwrap_or(u32::MAX);
        let out = var;
        self.bits.push(Bit {
            var,
            place,
            bit,
            out,
        });
        var
    }

    /// The arms of a conditional or a select that are a constant with x bits, by operand, with a
    /// free input for each x bit. The place holds the rows of the array read when the conditional
    /// is the first one of a chain, else the other arms.
    pub(crate) fn arms(
        &mut self,
        a: &Around<'_>,
        i: usize,
        n: &Node,
        aig: &mut AigBuilder,
    ) -> BTreeMap<usize, Vec<XLit>> {
        let data: Vec<usize> = match &n.op {
            Op::Mux { .. } => vec![1, 2],
            Op::Select { .. } => (2..n.args.len().saturating_sub(1))
                .step_by(2)
                .chain(n.args.len().checked_sub(1))
                .collect(),
            _ => return BTreeMap::new(),
        };
        let mut out = BTreeMap::new();
        for &k in &data {
            let has_x = a
                .constant(n.args[k])
                .is_some_and(|c| c.iter().any(|b| matches!(b, Bit4::X | Bit4::Z)));
            if !has_x {
                continue;
            }
            let (idx, rows) = if k == 2 && matches!(n.op, Op::Mux { .. }) {
                a.chain(i)
            } else {
                (Vec::new(), Vec::new())
            };
            let at = self.place(if rows.len() >= 2 {
                Place {
                    kind: Kind::Read,
                    idx,
                    rows,
                }
            } else {
                Place {
                    kind: Kind::Arm,
                    idx: Vec::new(),
                    rows: data
                        .iter()
                        .filter(|o| **o != k)
                        .filter_map(|o| a.lits(n.args[*o]))
                        .zip(0..)
                        .map(|(l, o)| (o, l))
                        .collect(),
                }
            });
            let bits = a.values.get(&n.args[k]).cloned().unwrap_or_default();
            let bits = bits
                .into_iter()
                .enumerate()
                .map(|(b, x)| {
                    if x.x == Lit::TRUE {
                        XLit {
                            v: self.fresh(aig, at, b),
                            x: x.x,
                        }
                    } else {
                        x
                    }
                })
                .collect();
            out.insert(k, bits);
        }
        out
    }

    /// Puts free inputs on the low `built` bits of the result of an arithmetic op with an operand that
    /// can be undefined. The other bits have no value ([`super::fuse::unread`]).
    pub(crate) fn arith(
        &mut self,
        args: &[&[XLit]],
        rules: Rules,
        aig: &mut AigBuilder,
        bits: &mut [XLit],
        built: usize,
    ) {
        // Without such an operand only a division by 0 is x. It is one of the ops that keep their value.
        if args
            .iter()
            .flat_map(|a| a.iter())
            .all(|b| b.x == Lit::FALSE)
        {
            return;
        }
        let bits = bits.get_mut(..built).unwrap_or_default();
        if bits.iter().all(|b| b.x == Lit::FALSE) {
            return;
        }
        let at = self.place(Place {
            kind: Kind::Arith,
            idx: Vec::new(),
            rows: vec![(0, bits.iter().map(|b| b.v).collect())],
        });
        for (i, b) in bits.iter_mut().enumerate() {
            if b.x == Lit::FALSE {
                continue;
            }
            let f = self.fresh(aig, at, i);
            let mut g = logic::G::new(aig);
            let flip = if logic::mutated(rules, logic::Hook::FillOnDefinedArith) {
                f
            } else {
                g.and(b.x, f)
            };
            b.v = g.xor(b.v, flip);
            if let Some(last) = self.bits.last_mut() {
                last.out = b.v;
            }
        }
    }

    /// Puts free inputs on the bits `bits` of the result of a constant or a dynamic slice that
    /// the op itself makes undefined.
    pub(crate) fn own(
        &mut self,
        op: &Op,
        args: &[&[XLit]],
        rules: Rules,
        aig: &mut AigBuilder,
        bits: &mut [XLit],
    ) -> Result<(), Refusal> {
        match op {
            Op::Const(_) if bits.iter().any(|b| b.x == Lit::TRUE) => {
                let at = self.place(Place {
                    kind: Kind::Const,
                    idx: Vec::new(),
                    rows: Vec::new(),
                });
                for (i, b) in bits.iter_mut().enumerate() {
                    if b.x == Lit::TRUE {
                        b.v = self.fresh(aig, at, i);
                    }
                }
            }
            Op::DynSlice { base, .. } => {
                // On operands that are not x, the x rail of a slice says "outside the value".
                let plain: Vec<Vec<XLit>> = args
                    .iter()
                    .map(|a| a.iter().map(|b| XLit::defined(b.v)).collect())
                    .collect();
                let refs: Vec<&[XLit]> = plain.iter().map(Vec::as_slice).collect();
                let width = u32::try_from(bits.len()).unwrap_or(u32::MAX);
                let two = logic::blast(op, &refs, width, Encoding::Dual, &rules, aig)?;
                let mut at = None;
                for (i, (b, p)) in bits.iter_mut().zip(two).enumerate() {
                    if p.x == Lit::FALSE {
                        continue;
                    }
                    let at = *at.get_or_insert_with(|| {
                        self.place(Place {
                            kind: Kind::Slice,
                            idx: args[1].iter().map(|b| b.v).collect(),
                            rows: if *base == Base::Up {
                                args[0]
                                    .iter()
                                    .zip(0..)
                                    .map(|(b, k)| (k, vec![b.v]))
                                    .collect()
                            } else {
                                Vec::new()
                            },
                        })
                    });
                    let f = self.fresh(aig, at, i);
                    // The slice gives 0 outside the value, so the or adds the input there only.
                    let f = if logic::mutated(rules, logic::Hook::FillInsideTheValue) {
                        f
                    } else {
                        aig.and(p.x, f)
                    };
                    b.v = !aig.and(!p.v, !f);
                }
            }
            _ => {}
        }
        Ok(())
    }
}
