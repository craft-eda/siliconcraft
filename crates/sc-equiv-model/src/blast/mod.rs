//! Bit-blasting of the model IR into an AIG.
//!
//! Two encodings: [`Encoding::Dual`] gives every bit a value literal and an x literal (the
//! gold side, IEEE 1800 four-state semantics); [`Encoding::Two`] gives every bit a value
//! literal only (the implementation side, where the x literal is `Lit::FALSE`).
//!
//! [`comb`] blasts the combinational nodes of one module in dependency order and sends each op
//! to [`logic`], [`arith`] or [`tristate`]. The blasters raise no diagnostic codes: a failure is
//! a [`Refusal`] that the caller maps to a code.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};
use std::fmt;

use crate::aig::{AigBuilder, Lit};
use crate::ir::{Module, Op, SigId};
use crate::rules::Rules;

pub mod arith;
pub mod logic;
pub mod tristate;

/// How a bit is encoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encoding {
    /// Value rail and x rail.
    Dual,
    /// Value rail only.
    Two,
}

/// One bit: its value literal and its x literal. In [`Encoding::Two`] `x` is `Lit::FALSE`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct XLit {
    /// The value rail.
    pub v: Lit,
    /// The x rail: true when the bit is unknown.
    pub x: Lit,
}

impl XLit {
    /// A bit that is never x.
    #[must_use]
    pub fn defined(v: Lit) -> XLit {
        XLit { v, x: Lit::FALSE }
    }
}

/// The blasted signals of a module, bit 0 first.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Blasted {
    /// The bits of every signal that has a value, by signal.
    pub sigs: BTreeMap<SigId, Vec<XLit>>,
}

/// Why a module could not be blasted.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Refusal {
    /// A blaster or the caller is not ready for the case: a bug or a missing piece, never a
    /// property of the design.
    Internal {
        /// The part that gave up: `comb`, `logic`, `arith` or `tristate`.
        stage: &'static str,
        /// What happened.
        message: String,
    },
}

impl Refusal {
    /// An internal refusal of a stage.
    #[must_use]
    pub fn internal(stage: &'static str, message: impl Into<String>) -> Refusal {
        Refusal::Internal {
            stage,
            message: message.into(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::Internal { stage, message } => {
                write!(f, "internal refusal in {stage}: {message}")
            }
        }
    }
}

impl std::error::Error for Refusal {}

/// Which blaster handles an op.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpClass {
    /// Bitwise, reduction, logical, comparison by equality, structural and selection ops, and
    /// constants and free values: [`logic`].
    Logic,
    /// Addition, subtraction, multiplication, division, ordering comparisons and shifts:
    /// [`arith`].
    Arith,
    /// Tristate drivers: [`tristate`].
    Tristate,
}

impl OpClass {
    /// The blaster of an op.
    #[must_use]
    pub fn of(op: &Op) -> OpClass {
        match op {
            Op::Add
            | Op::Sub
            | Op::Neg
            | Op::Mul
            | Op::Div { .. }
            | Op::Mod { .. }
            | Op::Lt { .. }
            | Op::Le { .. }
            | Op::Gt { .. }
            | Op::Ge { .. }
            | Op::Shl
            | Op::Shr
            | Op::AShr => OpClass::Arith,
            Op::Tristate { .. } => OpClass::Tristate,
            _ => OpClass::Logic,
        }
    }
}

/// Blasts the combinational nodes of `m`.
///
/// `inputs` holds the bits of every signal that the nodes read but no node drives: input ports,
/// register and latch outputs, gated clocks and instance outputs. The nodes are blasted in
/// dependency order, the lowest node index first among the ready ones, so the AIG does not
/// depend on any map order.
///
/// # Errors
///
/// A [`Refusal`] when a signal has no value, the nodes have a loop (the verifier rules both
/// out) or a blaster is not ready for an op.
pub fn comb(
    m: &Module,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
    inputs: &BTreeMap<SigId, Vec<XLit>>,
) -> Result<Blasted, Refusal> {
    let mut values: BTreeMap<SigId, Vec<XLit>> = inputs.clone();
    let mut def: BTreeMap<SigId, usize> = BTreeMap::new();
    for (i, n) in m.nodes.iter().enumerate() {
        if def.insert(n.out, i).is_some() {
            return Err(Refusal::internal(
                "comb",
                format!("sig {} is driven by two nodes", n.out.0),
            ));
        }
    }
    let reads = |i: usize| -> Vec<SigId> {
        let n = &m.nodes[i];
        let mut r = n.args.clone();
        if let Op::Tristate { en, d } = n.op {
            r.push(en);
            r.push(d);
        }
        r
    };
    let mut waiting = vec![0usize; m.nodes.len()];
    let mut users: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut queue = BinaryHeap::new();
    for (i, count) in waiting.iter_mut().enumerate() {
        for s in reads(i) {
            if let Some(&j) = def.get(&s) {
                *count += 1;
                users.entry(j).or_default().push(i);
            } else if !values.contains_key(&s) {
                return Err(Refusal::internal(
                    "comb",
                    format!("sig {} has no value for node {i}", s.0),
                ));
            }
        }
        if *count == 0 {
            queue.push(Reverse(i));
        }
    }
    let mut done = 0usize;
    while let Some(Reverse(i)) = queue.pop() {
        let n = &m.nodes[i];
        let args: Vec<&[XLit]> = reads(i)
            .iter()
            .map(|s| values.get(s).map(Vec::as_slice).unwrap_or_default())
            .collect();
        let width = m.sigs.get(n.out.index()).map_or(0, |s| s.width);
        let bits = match OpClass::of(&n.op) {
            OpClass::Logic => logic::blast(&n.op, &args, width, enc, rules, aig)?,
            OpClass::Arith => arith::blast(&n.op, &args, width, enc, rules, aig)?,
            OpClass::Tristate => tristate::blast(&n.op, &args, width, enc, rules, aig)?,
        };
        values.insert(n.out, bits);
        done += 1;
        for &u in users.get(&i).map(Vec::as_slice).unwrap_or_default() {
            waiting[u] -= 1;
            if waiting[u] == 0 {
                queue.push(Reverse(u));
            }
        }
    }
    if done != m.nodes.len() {
        return Err(Refusal::internal(
            "comb",
            format!("{} nodes are in a combinational loop", m.nodes.len() - done),
        ));
    }
    Ok(Blasted { sigs: values })
}
