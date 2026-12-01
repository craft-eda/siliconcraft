//! Groups of decoder outputs: the `eq(x, c)` ops of one value `x` with two or more constants,
//! and the split of `x` into fields through which the lowering builds them.
//!
//! After rule 10 of the canonicalization every decoder output over `x` is an `eq(x, c_k)`. The
//! outputs of one group are built through shared predecoders: `x` is split into two or three
//! fields, each field is decoded once for the field values that the group needs, and each
//! `eq(x, c_k)` is the AND of its field terms. The split is chosen by counting the gates of each
//! candidate split and of the plain form (one AND tree of the bits for each constant); the
//! smallest is built, ties go to the plain form. No threshold: the gate count decides.
//!
//! The count of the plain form is `m (n - 1)` two-input gates for `m` constants of `n` bits. A
//! split into `j` fields has `(f - 1)` gates for each distinct field value of a field of `f`
//! bits, plus `j - 1` gates for each constant to join its field terms.

use std::collections::BTreeMap;

use crate::guards::const_u64;
use crate::ids::{OpId, ValueId};
use crate::ir::WordIr;
use crate::op::{OpKind, Pred};

/// The most constants of one group that are counted (a larger group is built plain).
pub const MAX_CONSTANTS: usize = 4096;
/// The widest value that is split.
pub const MAX_WIDTH: u32 = 64;

/// One `eq` of a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Member {
    /// The op.
    pub op: OpId,
    /// The constant.
    pub value: u64,
    /// Whether the value is the first operand (the constant is the second).
    pub x_first: bool,
}

/// The `eq` ops of one value with two or more constants.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecoderGroup {
    /// The value that is decoded.
    pub x: ValueId,
    /// Its width.
    pub width: u32,
    /// The ops, in op order. Two ops with one constant are both listed.
    pub members: Vec<Member>,
    /// The fields `(low, width)` from the low bits up, or empty when the plain form is the
    /// cheaper.
    pub split: Vec<(u32, u32)>,
}

impl DecoderGroup {
    /// Whether the group is built through predecoders.
    #[must_use]
    pub fn shared(&self) -> bool {
        !self.split.is_empty()
    }
}

/// The gates of the plain form of `m` constants of `n` bits.
#[must_use]
pub fn plain_cost(n: u32, m: u64) -> u64 {
    m * u64::from(n.saturating_sub(1))
}

/// The gates of a split into `fields` of the distinct constants `consts`.
#[must_use]
pub fn split_cost(fields: &[(u32, u32)], consts: &[u64]) -> u64 {
    let mut gates = 0u64;
    for (lo, fw) in fields {
        let mask = if *fw >= 64 {
            u64::MAX
        } else {
            (1u64 << fw) - 1
        };
        let mut seen: Vec<u64> = consts.iter().map(|k| (k >> lo) & mask).collect();
        seen.sort_unstable();
        seen.dedup();
        gates += seen.len() as u64 * u64::from(fw - 1);
    }
    gates + consts.len() as u64 * (fields.len() as u64 - 1)
}

/// The cheapest form of `n` bits: the gates and the split (empty for the plain form, which wins
/// ties). `plain` is the gates of the plain form and `cost` those of a split into the given
/// fields. The candidates are every split into two and every split into three fields.
fn cheapest(n: u32, plain: u64, cost: impl Fn(&[(u32, u32)]) -> u64) -> (u64, Vec<(u32, u32)>) {
    let mut best = plain;
    let mut out: Vec<(u32, u32)> = Vec::new();
    for c in 1..n {
        let f = [(0, c), (c, n - c)];
        let g = cost(&f);
        if g < best {
            best = g;
            out = f.to_vec();
        }
    }
    for c1 in 1..n {
        for c2 in c1 + 1..n {
            let f = [(0, c1), (c1, c2 - c1), (c2, n - c2)];
            let g = cost(&f);
            if g < best {
                best = g;
                out = f.to_vec();
            }
        }
    }
    (best, out)
}

/// The split of `n` bits for the distinct sorted constants `consts` with the fewest gates, or
/// empty when the plain form is not more expensive.
#[must_use]
pub fn best_split(n: u32, consts: &[u64]) -> Vec<(u32, u32)> {
    cheapest(n, plain_cost(n, consts.len() as u64), |f| {
        split_cost(f, consts)
    })
    .1
}

/// The gates of the cheapest form of the decode of the positions `0..n` (a dense range of
/// `bits(n - 1)` bits). It is the count of [`best_split`] with [`split_cost`] for the list
/// `0..n`, in closed form and without the [`MAX_CONSTANTS`] bound: a field of `fw` bits from bit
/// `lo` takes `min(2^fw, ceil(n / 2^lo))` distinct values. The cost is O(l^2) for `l` bits.
#[must_use]
pub fn dense_gates(n: u64) -> u64 {
    if n < 2 {
        return 0;
    }
    let l = 64 - (n - 1).leading_zeros();
    let values = |lo: u32, fw: u32| -> u64 {
        let reach = n.div_ceil(1u64 << lo);
        if fw >= 64 {
            reach
        } else {
            reach.min(1u64 << fw)
        }
    };
    cheapest(l, plain_cost(l, n), |fields| {
        let mut gates = n * (fields.len() as u64 - 1);
        for (lo, fw) in fields {
            gates += values(*lo, *fw) * u64::from(fw - 1);
        }
        gates
    })
    .0
}

/// The decoder groups of `ops` (the ops of one module): the `eq` ops without a datapath tag of
/// one value of at most [`MAX_WIDTH`] bits with a constant, grouped by the value, for the values
/// with two or more distinct constants. In order of the first member.
#[must_use]
pub fn decoder_groups(ir: &WordIr, ops: &[OpId]) -> Vec<DecoderGroup> {
    let mut by: BTreeMap<ValueId, Vec<Member>> = BTreeMap::new();
    for op in ops {
        if ir.op_kind(*op) != OpKind::Icmp
            || ir.icmp_pred(*op) != Some(Pred::Eq)
            || ir.op_dp_region(*op).is_some()
        {
            continue;
        }
        let args = ir.op_args(*op);
        let konst = |v: ValueId| {
            let o = ir.value_op(v);
            (ir.op_kind(o) == OpKind::Const)
                .then(|| const_u64(&ir.const_bits(o)))
                .flatten()
        };
        let (x, value, x_first) = match (konst(args[0]), konst(args[1])) {
            (None, Some(k)) => (args[0], k, true),
            (Some(k), None) => (args[1], k, false),
            _ => continue,
        };
        let w = ir.value_width(x);
        if !(2..=MAX_WIDTH).contains(&w) {
            continue;
        }
        by.entry(x).or_default().push(Member {
            op: *op,
            value,
            x_first,
        });
    }
    let mut groups: Vec<DecoderGroup> = Vec::new();
    for (x, members) in by {
        let mut consts: Vec<u64> = members.iter().map(|m| m.value).collect();
        consts.sort_unstable();
        consts.dedup();
        if consts.len() < 2 {
            continue;
        }
        let width = ir.value_width(x);
        let split = if consts.len() > MAX_CONSTANTS {
            Vec::new()
        } else {
            best_split(width, &consts)
        };
        groups.push(DecoderGroup {
            x,
            width,
            members,
            split,
        });
    }
    groups.sort_by_key(|g| g.members[0].op);
    groups
}
