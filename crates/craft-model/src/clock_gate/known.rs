//! What logic does with a clock when its other operands are known.
//!
//! A bit is known when it has one value in every state and for every input that the run does not hold: a
//! constant of the design, an input port that the run holds, and what follows from known bits by the tables
//! of the operators (IEEE 1800-2023 11.4.7, 11.4.8, 11.4.11, 12.5). An x or z is not known, and neither
//! is the output of a register, a latch or a cell. An operator that is not listed here gives a bit that is not
//! known, so what is missing can only cost a clock that is not followed.
//!
//! Cost: a bit is looked at when a clock meets logic, and once.

use std::collections::BTreeMap;

use super::At;
use crate::ir::{Bit4, Op, SigId};
use crate::seq::{Flat, wire_source};

/// What a node with known operands does with a bit that it reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Left {
    /// Its result does not depend on the bit.
    Nothing,
    /// The same bit of the result is that bit, or its inverse.
    Copy(bool),
}

/// The value of a bit, or the bits that decide it and were not looked at.
type Found = Result<Option<bool>, Vec<At>>;

pub(super) struct Known<'a> {
    flat: &'a Flat,
    /// The node that drives a signal, by signal; `u32::MAX` for none.
    driver: Vec<u32>,
    held: BTreeMap<SigId, bool>,
    /// The bits that were looked at. A bit that is looked at now is not known, so a loop ends.
    seen: BTreeMap<At, Option<bool>>,
    /// The seeded fault that reads a selector as its inverse.
    inverted: bool,
}

impl<'a> Known<'a> {
    pub(super) fn new(flat: &'a Flat, held: &[(String, bool)], inverted: bool) -> Known<'a> {
        let mut driver = vec![u32::MAX; flat.module.sigs.len()];
        for (n, i) in flat.module.nodes.iter().zip(0..) {
            driver[n.out.index()] = i;
        }
        let values: BTreeMap<&str, bool> = held.iter().map(|(n, v)| (n.as_str(), *v)).collect();
        let held = flat.inputs.iter().filter(|i| flat.width(i.1) == 1);
        let held = held.filter_map(|(n, s)| Some((*s, *values.get(n.as_str())?)));
        Known {
            flat,
            driver,
            held: held.collect(),
            seen: BTreeMap::new(),
            inverted,
        }
    }

    /// The node that drives a signal.
    pub(super) fn driver_of(&self, s: SigId) -> Option<usize> {
        let i = self.driver[s.index()];
        (i != u32::MAX).then_some(i as usize)
    }

    /// The value of a bit.
    pub(super) fn value(&mut self, at: At) -> Option<bool> {
        let mut stack = if self.seen.contains_key(&at) {
            Vec::new()
        } else {
            vec![at]
        };
        while let Some(&next) = stack.last() {
            self.seen.insert(next, None);
            match self.look(next) {
                Ok(v) => {
                    self.seen.insert(next, v);
                    stack.pop();
                }
                Err(next) => stack.extend(next),
            }
        }
        self.seen.get(&at).copied().flatten()
    }

    /// The values of `bits`, or those that were not looked at.
    fn all(&self, bits: impl Iterator<Item = At>) -> Result<Vec<Option<bool>>, Vec<At>> {
        let mut out = Vec::new();
        let mut next = Vec::new();
        for at in bits {
            match self.seen.get(&at) {
                Some(v) => out.push(*v),
                None => next.push(at),
            }
        }
        if next.is_empty() { Ok(out) } else { Err(next) }
    }

    fn bits(&self, s: SigId) -> impl Iterator<Item = At> + use<> {
        (0..self.flat.width(s)).map(move |b| (s, b))
    }

    /// Whether some bit of `s` is 1.
    fn is_true(&self, s: SigId) -> Found {
        let v = self.all(self.bits(s))?;
        Ok(if v.contains(&Some(true)) {
            Some(true)
        } else {
            v.iter().all(Option::is_some).then_some(false)
        })
    }

    /// The position of the operand that the choice `i` takes, when its selector is known.
    fn taken(&self, i: usize) -> Result<Option<usize>, Vec<At>> {
        let n = &self.flat.module.nodes[i];
        match &n.op {
            Op::Mux { .. } => Ok(self
                .is_true(n.args[0])?
                .map(|v| if v == self.inverted { 2 } else { 1 })),
            Op::Select { wild, .. } => {
                let sel = self.all(self.bits(n.args[0]))?;
                let items = (n.args.len() - 2) / 2;
                for k in 0..items {
                    let label = self.all(self.bits(n.args[1 + 2 * k]))?;
                    let wild = wild.get(k);
                    let is_read = |b: usize| wild.is_none_or(|w| w.get(b) != Some(&true));
                    let pairs = sel.iter().zip(&label).zip(0usize..);
                    let pairs = pairs.filter(|x| is_read(x.1));
                    let pairs: Vec<Option<bool>> =
                        pairs.map(|((a, c), _)| Some((*a)? == (*c)?)).collect();
                    if pairs.contains(&Some(false)) {
                        continue;
                    }
                    if pairs.contains(&None) {
                        return Ok(None);
                    }
                    return Ok(Some(2 + 2 * k));
                }
                Ok(Some(n.args.len() - 1))
            }
            _ => Ok(None),
        }
    }

    /// Looks at the driver of a bit.
    fn look(&self, (s, b): At) -> Found {
        if let Some(v) = self.held.get(&s) {
            return Ok(Some(*v));
        }
        let i = self.driver[s.index()];
        if i == u32::MAX {
            return Ok(None);
        }
        let i = i as usize;
        let n = &self.flat.module.nodes[i];
        if let Some(from) = wire_source(&self.flat.module, i, b) {
            let v = self.all(std::iter::once(from))?[0];
            let inverts = matches!(n.op, Op::Not | Op::LogNot);
            return Ok(v.map(|v| v != inverts));
        }
        let pair = || self.all(n.args.iter().map(|a| (*a, b)));
        let and = |v: &[Option<bool>]| {
            if v.contains(&Some(false)) {
                Some(false)
            } else {
                v.iter().all(Option::is_some).then_some(true)
            }
        };
        let not = |v: Vec<Option<bool>>| v.into_iter().map(|x| x.map(|x| !x)).collect::<Vec<_>>();
        match &n.op {
            Op::Const(c) => Ok(match c.bits().get(b as usize) {
                Some(Bit4::Zero) => Some(false),
                Some(Bit4::One) => Some(true),
                _ => None,
            }),
            // Above the sign bit of a value that is not signed.
            Op::Ext { .. } => Ok(Some(false)),
            Op::LogNot => Ok(self.is_true(n.args[0])?.map(|v| !v)),
            Op::And => Ok(and(&pair()?)),
            Op::Or => Ok(and(&not(pair()?)).map(|v| !v)),
            Op::Xor | Op::Xnor => {
                let start = Some(n.op == Op::Xnor);
                Ok({ pair()?.into_iter() }.fold(start, |a, v| Some(a? != v?)))
            }
            Op::LogAnd | Op::LogOr => {
                let v = [self.is_true(n.args[0]), self.is_true(n.args[1])];
                let [a, c] = v;
                let v = match (a, c) {
                    (Ok(a), Ok(c)) => vec![a, c],
                    (a, c) => {
                        let left = [a.err(), c.err()].into_iter().flatten().flatten();
                        return Err(left.collect());
                    }
                };
                Ok(if n.op == Op::LogAnd {
                    and(&v)
                } else {
                    and(&not(v)).map(|v| !v)
                })
            }
            Op::Mux { .. } | Op::Select { .. } => match self.taken(i)? {
                Some(k) => Ok(self.all(std::iter::once((n.args[k], b)))?[0]),
                None => Ok(None),
            },
            _ => Ok(None),
        }
    }

    /// What node `i` does with bit `b` of its operand `s`, by its other operands. `None` when they are
    /// not known, or when they do not leave the bit alone.
    pub(super) fn left(&mut self, i: usize, (s, b): At) -> Option<Left> {
        let n = &self.flat.module.nodes[i];
        let others = n.args.iter().filter(|a| **a != s);
        match &n.op {
            Op::And | Op::Or | Op::Xor | Op::Xnor => {
                let &[other] = others.collect::<Vec<_>>().as_slice() else {
                    return None;
                };
                let v = self.value((*other, b))?;
                Some(match n.op {
                    Op::And if v => Left::Copy(false),
                    Op::Or if !v => Left::Copy(false),
                    Op::Xor => Left::Copy(v),
                    Op::Xnor => Left::Copy(!v),
                    _ => Left::Nothing,
                })
            }
            Op::LogAnd | Op::LogOr if self.flat.width(s) == 1 => {
                let &[other] = others.collect::<Vec<_>>().as_slice() else {
                    return None;
                };
                for at in self.bits(*other) {
                    self.value(at);
                }
                let v = self.is_true(*other).ok()??;
                let is_copy = v == (n.op == Op::LogAnd);
                Some(if is_copy {
                    Left::Copy(false)
                } else {
                    Left::Nothing
                })
            }
            Op::Mux { .. } | Op::Select { .. } => {
                let k = loop {
                    match self.taken(i) {
                        Ok(k) => break k?,
                        Err(next) => {
                            for at in next {
                                self.value(at);
                            }
                        }
                    }
                };
                let is_taken = n.args[k] == s;
                Some(if is_taken {
                    Left::Copy(false)
                } else {
                    Left::Nothing
                })
            }
            _ => None,
        }
    }
}
