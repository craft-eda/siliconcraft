//! The don't-care mask of a value: the one rule.
//!
//! The lowering marks the bits of a value that are free (`undef`) and lets a `mux` take the other
//! arm of such a bit. A mark is made by `undef` (unless a record of the golden side gave it a
//! constant) and followed through the ops that move bits (`extract`, `concat`, `replicate`,
//! `zext`, `sext`, `bitcast`) and through a `mux`, where a bit is free when it is free in both
//! arms. Every other op closes its bits (`freeze` too), so a later select never takes their other
//! arm.
//!
//! [`mask_of`] is the only place that says it. The lowering (`lower_bits`, `lower_mux`,
//! `lower_cast`) calls it for each op it lowers, and `expand_shiftx` calls it to find the bits of
//! an operand that the lowering would mark, so the two cannot differ.

use sc_word::{OpId, OpKind, ValueId, WordIr};

/// Whether [`mask_of`] reads the marks of the operands of an op of `kind`.
#[must_use]
pub(crate) fn follows(kind: OpKind) -> bool {
    matches!(
        kind,
        OpKind::Extract
            | OpKind::Concat
            | OpKind::Replicate
            | OpKind::Zext
            | OpKind::Sext
            | OpKind::Bitcast
            | OpKind::Mux
    )
}

/// The operands of `op` whose marks [`mask_of`] reads: all of them, but the select of a `mux`.
#[must_use]
pub(crate) fn mark_operands(word: &WordIr, op: OpId) -> Vec<ValueId> {
    let args = word.op_args(op);
    if word.op_kind(op) == OpKind::Mux {
        args[1..].to_vec()
    } else {
        args
    }
}

/// The mask of the result of `op`, one entry for each bit, `true` where the bit is free; `None`
/// when no bit is. `of` gives the mask of an operand (`None` for an operand with no free bit);
/// `open_undef` is false for an `undef` that a record refined to a constant.
#[must_use]
pub(crate) fn mask_of<'a>(
    word: &WordIr,
    op: OpId,
    open_undef: bool,
    of: &dyn Fn(ValueId) -> Option<&'a Vec<bool>>,
) -> Option<Vec<bool>> {
    let width = word.value_width(ValueId::new(word.op_results(op).start)) as usize;
    let args = word.op_args(op);
    let mask: Option<Vec<bool>> = match word.op_kind(op) {
        OpKind::Undef => open_undef.then(|| vec![true; width]),
        OpKind::Extract => of(args[0]).map(|m| {
            let low = word.op_attr(op)[0] as usize;
            m[low..low + width].to_vec()
        }),
        OpKind::Concat => {
            if args.iter().any(|v| of(*v).is_some()) {
                let mut out = Vec::with_capacity(width);
                for v in args.iter().rev() {
                    match of(*v) {
                        Some(m) => out.extend_from_slice(m),
                        None => out.resize(out.len() + word.value_width(*v) as usize, false),
                    }
                }
                Some(out)
            } else {
                None
            }
        }
        OpKind::Replicate => of(args[0]).map(|m| {
            let count = word.op_attr(op)[0] as usize;
            (0..count).flat_map(|_| m.iter().copied()).collect()
        }),
        OpKind::Zext | OpKind::Sext => of(args[0]).map(|m| {
            let mut m = m.clone();
            let fill = word.op_kind(op) == OpKind::Sext && m.last().copied().unwrap_or(false);
            m.resize(width, fill);
            m
        }),
        OpKind::Bitcast => of(args[0]).cloned(),
        OpKind::Mux => match (of(args[1]), of(args[2])) {
            (Some(t), Some(f)) => Some(t.iter().zip(f).map(|(a, b)| *a && *b).collect()),
            _ => None,
        },
        _ => None,
    };
    mask.filter(|m| m.iter().any(|b| *b))
}

/// The runs `(low bit, width)` of the bits of `v` that the lowering marks as don't-care, by the
/// one rule of `lower::dc::mask_of`. `None` when the search is over `budget` (it charges each op
/// it visits and the width of each mask it builds or reads).
///
/// The lowering lets a `mux` with such a bit on one arm take the other arm, a refinement of the
/// free value that the shift of the golden side cannot make (it holds no `mux` there): a tree that
/// read these bits would differ from the shift on a start that reaches them.
pub(crate) fn free_runs(ir: &WordIr, v: ValueId, budget: u64) -> Option<Vec<(u32, u32)>> {
    let mut masks: std::collections::BTreeMap<u32, Option<Vec<bool>>> =
        std::collections::BTreeMap::new();
    let mut stack: Vec<(ValueId, bool)> = vec![(v, false)];
    let mut work = 0u64;
    while let Some((x, done)) = stack.pop() {
        if masks.contains_key(&x.raw()) {
            continue;
        }
        let op = ir.value_op(x);
        let kind = ir.op_kind(op);
        let operands = mark_operands(ir, op);
        let width = u64::from(ir.value_width(x));
        if kind != OpKind::Undef && !follows(kind) {
            masks.insert(x.raw(), None);
            continue;
        }
        if !done {
            work += 1;
            if work > budget {
                return None;
            }
            stack.push((x, true));
            stack.extend(operands.iter().map(|a| (*a, false)));
            continue;
        }
        let mask = mask_of(ir, op, true, &|a| {
            masks.get(&a.raw()).and_then(Option::as_ref)
        });
        // The reads of the masks of the operands and the mask made.
        work += width
            + operands
                .iter()
                .map(|a| u64::from(ir.value_width(*a)))
                .sum::<u64>();
        if work > budget {
            return None;
        }
        masks.insert(x.raw(), mask);
    }
    let mut runs: Vec<(u32, u32)> = Vec::new();
    if let Some(Some(m)) = masks.get(&v.raw()) {
        let mut at = 0usize;
        while at < m.len() {
            if m[at] {
                let start = at;
                while at < m.len() && m[at] {
                    at += 1;
                }
                runs.push((
                    u32::try_from(start).unwrap_or(u32::MAX),
                    u32::try_from(at - start).unwrap_or(u32::MAX),
                ));
            } else {
                at += 1;
            }
        }
    }
    Some(runs)
}

impl super::Lowerer<'_> {
    /// Records the don't-care bits of the result of `op` by [`mask_of`]; every lowering of an op
    /// that moves bits or selects calls it, so the rule is made nowhere else.
    pub(crate) fn record_dc(&mut self, md: &mut super::ModState, op: OpId) {
        let open = !self.undef_consts.contains_key(&op);
        let mask = mask_of(self.word, op, open, &|v| md.dc.get(&v));
        if let Some(m) = mask {
            md.dc
                .insert(ValueId::new(self.word.op_results(op).start), m);
        }
    }
}
