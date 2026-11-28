//! Known bits, value ranges and demanded bits of the values of one Word IR module.
//!
//! This is the analysis of the pass `narrow` (bitwidth analysis: Stephenson, Babb and
//! Amarasinghe, PLDI 2000, with the known-zero and known-one bits of Budiu et al., Euro-Par
//! 2000, and the demanded bits of a result as in the backward analysis of Mahlke et al., 2001).
//! It is read-only: [`Facts::compute`] takes the dense view of a module ([`Dense`], made by
//! `FoldGraph::dense`) and gives, for each value:
//!
//! - the bits that are 0 and the bits that are 1 for every input and every choice of the free
//!   values (`zero`, `one`), and for a value of at most 64 bits an unsigned interval;
//! - the bits that some reader needs (`demanded`): a change of the other bits of the value
//!   changes no demanded bit of any reader, whatever the free values are.
//!
//! Forward rules are in [`forward`], the backward ones here. Every rule is derived from the
//! table of the ops in `formats/word-text.md`: a division by zero, a `onehot_mux` whose select
//! is not one-hot and a `dontcare` are free values, so nothing is known of them, and a shift by
//! the width or more gives 0 or the sign fill.
//!
//! - Cycles. A value on a word cycle, and every value that reads one, gets no fact (all bits
//!   unknown) and demands all bits of its operands.
//! - State. Ports, `reg`, `latch`, `clock_gate`, `inst` and `tristate` results have no fact;
//!   whatever reads a value through them demands all of it.
//! - Demand and known bits together. A demanded rule uses the known bits of another operand only
//!   where that operand cannot change under the pass: a constant, or a value that is demanded
//!   whole (the select of a `mux`, the amount of a shift), so a fact about a value is never
//!   used to drop a bit of an operand that the same pass changes.
//! - Work. One forward and one backward visit of the nodes in topological order, each node
//!   costing its width in limbs.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::similar_names,
    clippy::needless_range_loop,
    clippy::match_same_arms,
    reason = "a, b are operands, w a width, d a demanded mask; one match arm for each op kind; the tables are indexed by node, in step"
)]

pub mod forward;
pub mod limbs;
pub mod rules;

use crate::bits::Bits;
use crate::ids::NONE;
use crate::op::OpKind;
use forward::{Fv, transfer};
use limbs as l;
pub use rules::FactRule;
use rules::FactRule as R;

/// The dense view of a module that the analysis reads: one entry for each value, in node order.
#[derive(Clone, Copy, Debug)]
pub struct Dense<'a> {
    /// The kind of the op of each node.
    pub kind: &'a [OpKind],
    /// The attributes of the op.
    pub attr: &'a [[u32; 2]],
    /// The width of the value.
    pub width: &'a [u32],
    /// The operand nodes of a combinational op (empty for a source).
    pub args: &'a [Vec<u32>],
    /// The index in `consts` of a constant node, or `NONE`.
    pub konst: &'a [u32],
    /// The constants.
    pub consts: &'a [Bits],
    /// The combinational nodes in topological order. A node that is not in it is a source or
    /// is on a cycle or reads one.
    pub order: &'a [u32],
    /// Every operand of every op that is no combinational op with one result: what is read
    /// whole.
    pub sinks: &'a [u32],
}

/// The facts of the values of one module.
#[derive(Clone, Debug)]
pub struct Facts {
    fwd: Vec<Fv>,
    dem: Vec<Vec<u64>>,
    visited: Vec<bool>,
}

impl Facts {
    /// Computes the facts of the module `d`. `mutant` breaks one rule (tests only).
    #[must_use]
    pub fn compute(d: &Dense<'_>, mutant: Option<FactRule>) -> Facts {
        let n = d.kind.len();
        let mut fwd: Vec<Fv> = (0..n).map(|i| Fv::full(d.width[i])).collect();
        let mut visited = vec![false; n];
        for i in 0..n {
            if d.konst[i] != NONE {
                fwd[i] = Fv::konst(&d.consts[d.konst[i] as usize]);
            }
            if d.kind[i] == OpKind::DontCare && mutant == Some(R::DontcareFree) {
                fwd[i] = Fv::konst(&Bits::zero(d.width[i]));
            }
        }
        for &k in d.order {
            let i = k as usize;
            visited[i] = true;
            if d.kind[i] == OpKind::Const {
                continue;
            }
            let args: Vec<&Fv> = d.args[i].iter().map(|a| &fwd[*a as usize]).collect();
            let f = transfer(d.kind[i], d.attr[i], d.width[i], &args, mutant);
            fwd[i] = f;
        }
        let dem = backward(d, &fwd, &visited, mutant);
        Facts { fwd, dem, visited }
    }

    /// The forward facts of node `n`.
    #[must_use]
    pub fn of(&self, n: u32) -> &Fv {
        &self.fwd[n as usize]
    }

    /// The bits of node `n` that some reader needs.
    #[must_use]
    pub fn demanded(&self, n: u32) -> &[u64] {
        &self.dem[n as usize]
    }

    /// Whether the node was visited: it is a combinational op that is on no cycle and reads
    /// none.
    #[must_use]
    pub fn is_visited(&self, n: u32) -> bool {
        self.visited[n as usize]
    }

    /// The number of nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.fwd.len()
    }

    /// Whether the module has no node.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.fwd.is_empty()
    }
}

/// The offsets of the operands of a `concat` of result width `w`: operand `i` starts at the
/// returned bit (the first operand is the most significant).
fn concat_offsets(d: &Dense<'_>, args: &[u32], w: u32) -> Vec<u32> {
    let mut at = w;
    args.iter()
        .map(|a| {
            at -= d.width[*a as usize];
            at
        })
        .collect()
}

fn backward(d: &Dense<'_>, fwd: &[Fv], visited: &[bool], mutant: Option<R>) -> Vec<Vec<u64>> {
    let m = |r: R| mutant == Some(r);
    let n = d.kind.len();
    let mut dem: Vec<Vec<u64>> = (0..n).map(|i| l::zeros(d.width[i])).collect();
    let all = |dem: &mut Vec<Vec<u64>>, a: u32| {
        dem[a as usize] = l::ones(d.width[a as usize]);
    };
    for a in d.sinks {
        all(&mut dem, *a);
    }
    // A combinational op that was not visited reads its operands whole.
    for i in 0..n {
        if !visited[i] && !d.args[i].is_empty() {
            for a in &d.args[i] {
                all(&mut dem, *a);
            }
        }
    }
    for &k in d.order.iter().rev() {
        let i = k as usize;
        let w = d.width[i];
        let dm = dem[i].clone();
        if l::is_zero(&dm) {
            continue;
        }
        let args = &d.args[i];
        let give = |dem: &mut Vec<Vec<u64>>, a: u32, mask: &[u64]| {
            let t = &mut dem[a as usize];
            *t = l::or(t, mask);
        };
        let high = l::highest(&dm).unwrap_or(0);
        let low_bit = l::lowest(&dm).unwrap_or(0);
        match d.kind[i] {
            OpKind::Add | OpKind::Sub | OpKind::Neg | OpKind::Mul => {
                let keep = if m(R::DemandAdd) { high } else { high + 1 };
                let mask = l::low(w, keep);
                for a in args {
                    give(&mut dem, *a, &mask);
                }
            }
            OpKind::Shl => {
                let b = &fwd[args[1] as usize];
                let mask = match b.small_value() {
                    Some(c) if c < u64::from(w) => l::shr(&dm, w, c as u32),
                    Some(_) => l::zeros(w),
                    None => l::low(w, high + 1),
                };
                give(&mut dem, args[0], &mask);
                if !m(R::DemandShl) {
                    all(&mut dem, args[1]);
                }
            }
            OpKind::ShrU | OpKind::ShrS => {
                let b = &fwd[args[1] as usize];
                let signed = d.kind[i] == OpKind::ShrS;
                let mut mask = match b.small_value() {
                    Some(c) if c < u64::from(w) => l::shl(&dm, w, c as u32),
                    Some(_) => l::zeros(w),
                    None => {
                        let from = low_bit + u32::from(m(R::DemandShr));
                        let mut x = l::ones(w);
                        let keep = l::low(w, from.min(w));
                        x = l::and_not(&x, &keep);
                        x
                    }
                };
                if signed && !m(R::DemandShr) {
                    // The fill is the sign bit.
                    l::put(&mut mask, w - 1, true);
                }
                give(&mut dem, args[0], &mask);
                all(&mut dem, args[1]);
            }
            OpKind::And | OpKind::Or => {
                let is_and = d.kind[i] == OpKind::And;
                for (j, a) in args.iter().enumerate() {
                    let mut mask = dm.clone();
                    for (o, b) in args.iter().enumerate() {
                        if o == j || d.konst[*b as usize] == NONE {
                            continue;
                        }
                        let f = &fwd[*b as usize];
                        // Where a constant operand is 0 (`and`) or 1 (`or`), the result does
                        // not depend on this operand.
                        let settled = if is_and { &f.zero } else { &f.one };
                        mask = if (is_and && m(R::DemandAnd)) || (!is_and && m(R::DemandOr)) {
                            l::and(&mask, settled)
                        } else {
                            l::and_not(&mask, settled)
                        };
                    }
                    give(&mut dem, *a, &mask);
                }
            }
            OpKind::Xor | OpKind::Not => {
                for a in args {
                    give(&mut dem, *a, &dm);
                }
            }
            OpKind::AndR | OpKind::OrR | OpKind::XorR | OpKind::Icmp => {
                if !m(R::DemandAll) {
                    for a in args {
                        all(&mut dem, *a);
                    }
                }
            }
            OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS => {
                if !m(R::DemandAll) {
                    for a in args {
                        all(&mut dem, *a);
                    }
                }
            }
            OpKind::Slice => {
                let a = args[0];
                let low = if m(R::DemandSlice) { 0 } else { d.attr[i][0] };
                let mut mask = l::zeros(d.width[a as usize]);
                l::insert(&mut mask, low, &dm, w);
                give(&mut dem, a, &mask);
            }
            OpKind::Concat => {
                let offs = concat_offsets(d, args, w);
                let offs: Vec<u32> = if m(R::DemandConcat) {
                    offs.into_iter().rev().collect()
                } else {
                    offs
                };
                for (a, at) in args.iter().zip(offs) {
                    let wa = d.width[*a as usize];
                    give(&mut dem, *a, &l::extract(&dm, at, wa));
                }
            }
            OpKind::Replicate => {
                let a = args[0];
                let wa = d.width[a as usize];
                let copies = if m(R::DemandReplicate) {
                    1
                } else {
                    d.attr[i][0]
                };
                let mut mask = l::zeros(wa);
                for j in 0..copies {
                    mask = l::or(&mask, &l::extract(&dm, j * wa, wa));
                }
                give(&mut dem, a, &mask);
            }
            OpKind::Zext | OpKind::Sext => {
                let a = args[0];
                let wa = d.width[a as usize];
                let mut mask = l::extract(&dm, 0, wa);
                if d.kind[i] == OpKind::Sext && !m(R::DemandExt) && high >= wa {
                    l::put(&mut mask, wa - 1, true);
                }
                give(&mut dem, a, &mask);
            }
            OpKind::Mux => {
                if !m(R::DemandMux) {
                    all(&mut dem, args[0]);
                }
                let sel = &fwd[args[0] as usize];
                let sel_const = d.konst[args[0] as usize] != NONE;
                let pick = if sel_const { sel.small_value() } else { None };
                if pick != Some(0) {
                    give(&mut dem, args[1], &dm);
                }
                if pick != Some(1) {
                    give(&mut dem, args[2], &dm);
                }
            }
            OpKind::OnehotMux => {
                all(&mut dem, args[0]);
                for a in &args[1..] {
                    give(&mut dem, *a, &dm);
                }
            }
            _ => {
                // Any other kind (a port or a state op that was visited by mistake): whole.
                for a in args {
                    all(&mut dem, *a);
                }
            }
        }
    }
    dem
}
