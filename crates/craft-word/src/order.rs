//! The topological form of a Word IR: every op after the combinational ops it reads.
//!
//! The rows of a module are never reordered, and an edit that makes an op adds a row at the
//! end, so a pass that rewrites ops leaves readers before their operands.
//! [`WordIr::topological_order`] gives, for one module and read-only, a stable order: the ops
//! keep their order, except that a combinational op that a later op reads is placed before its
//! first reader (a depth-first walk over the operands, in operand order). Registers, latches,
//! clock gates and instances do not pull their operands: they read in the next cycle or across a
//! module, so they, the ports and every other source keep their place and their order, which
//! the pairing of state by name and of instances by position relies on.
//! [`WordIr::reorder_module`] puts one module in an order: it kills the rows of its ops and adds
//! them again at the end of the tables in that order, with new IDs, so the other modules, the
//! strings and the constants are untouched and the cost is that of the module. The port rows
//! stay (the verifier requires them), so an output port still comes before the moved ops.

use craft_api::diag::Diagnostic;
use craft_core::sorted::SortedMap;

use crate::attach::MEMBER_PORT;
use crate::ids::{NONE, OpId, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::numbering::is_numbered;
use crate::op::{OpKind, SrcSpan};
use crate::rank::ValueRank;
use crate::ty::Ty;

/// Whether an op of this kind reads its operands in the same cycle, so they come first. A port
/// row does not move, so an output pulls nothing.
fn pulls(k: OpKind) -> bool {
    !matches!(
        k,
        OpKind::Reg
            | OpKind::Memory
            | OpKind::WritePort
            | OpKind::Latch
            | OpKind::ClockGate
            | OpKind::Inst
            | OpKind::Input
            | OpKind::Output
            | OpKind::Undef
            | OpKind::Const
    )
}

/// The live ops of `m` in the topological order described in the module documentation.
fn order_of(ir: &WordIr, m: WModuleId) -> Vec<OpId> {
    let ops = ir.ops_of(m);
    let rank = ValueRank::of_results(ir, &ops);
    let mut pos_of = vec![usize::MAX; rank.len()];
    for (i, op) in ops.iter().enumerate() {
        for r in ir.op_results(*op) {
            if let Some(k) = rank.rank(r) {
                pos_of[k as usize] = i;
            }
        }
    }
    let mut state = vec![0u8; ops.len()];
    let mut order = Vec::with_capacity(ops.len());
    // A frame: the op, its operands and the next operand to visit.
    let mut stack: Vec<(usize, Vec<ValueId>, usize)> = Vec::new();
    for root in 0..ops.len() {
        if state[root] != 0 {
            continue;
        }
        state[root] = 1;
        let args = if pulls(ir.op_kind(ops[root])) {
            ir.op_args(ops[root])
        } else {
            Vec::new()
        };
        stack.push((root, args, 0));
        while let Some((i, args, k)) = stack.last_mut() {
            if let Some(a) = args.get(*k).copied() {
                *k += 1;
                let p = rank
                    .rank(a.raw())
                    .map(|r| pos_of[r as usize])
                    .filter(|p| *p != usize::MAX);
                if let Some(p) = p
                    && state[p] == 0
                    && is_numbered(ir.op_kind(ops[p]))
                {
                    state[p] = 1;
                    let pa = if pulls(ir.op_kind(ops[p])) {
                        ir.op_args(ops[p])
                    } else {
                        Vec::new()
                    };
                    stack.push((p, pa, 0));
                }
            } else {
                state[*i] = 2;
                order.push(ops[*i]);
                stack.pop();
            }
        }
    }
    order
}

impl WordIr {
    /// The live ops of module `m` in topological order (see the module documentation), read
    /// only, so modules can be ordered in parallel.
    #[must_use]
    pub fn topological_order(&self, m: WModuleId) -> Vec<OpId> {
        order_of(self, m)
    }

    /// Puts the live ops of module `m` in `order`, which must list each of them once (as
    /// [`WordIr::topological_order`] does): the rows of the ops that are no port are killed and
    /// added again at the end of the tables, with new op and value IDs, in that order. Ports
    /// are rows that the verifier keeps (`WRD0120`: input `i` stays operand `i` of an instance,
    /// port indices count every row), so they stay where they are: an output port still comes
    /// before the ops that were moved, and its operand is the new value. Operands, names,
    /// marks, source places and the `inout` ports and attach lists of the module are kept; the
    /// attach members that name an instance follow it. Other modules are not touched.
    ///
    /// # Errors
    /// `WRD0003` on a golden value, `WRD0103` when the module does not exist, or when `order`
    /// is not a permutation of the live ops of the module.
    pub fn reorder_module(
        &mut self,
        m: WModuleId,
        order: &[OpId],
    ) -> Result<ReorderMap, Diagnostic> {
        self.check_editable()?;
        self.check_module(m)?;
        let mut live = self.ops_of(m);
        let mut given = order.to_vec();
        live.sort_unstable();
        given.sort_unstable();
        if live != given {
            return Err(Diagnostic::new(
                crate::codes::WRD0103,
                format!("the order is not a permutation of the live ops of {m}"),
            ));
        }
        let is_port = |k: OpKind| matches!(k, OpKind::Input | OpKind::Output);
        let moved: Vec<OpId> = order
            .iter()
            .copied()
            .filter(|o| !is_port(self.op_kind(*o)))
            .collect();
        let base_op = self.ops_alive.len();
        let mut next_value = self.values_op.len();
        let mut op_map: SortedMap<u32, u32> = SortedMap::new();
        // The new value of each value of a moved op; a port value keeps its ID.
        let mut value_map: SortedMap<u32, u32> = SortedMap::new();
        for (i, op) in moved.iter().enumerate() {
            op_map.insert(op.raw(), base_op + u32::try_from(i).unwrap_or(NONE));
            for r in self.op_results(*op) {
                value_map.insert(r, next_value);
                next_value += 1;
            }
        }
        let map = |a: ValueId| ValueId::new(value_map.get(&a.raw()).copied().unwrap_or(a.raw()));
        let rows: Vec<_> = moved
            .iter()
            .map(|op| {
                let args: Vec<ValueId> = self.op_args(*op).iter().map(|a| map(*a)).collect();
                let results: Vec<Ty> = self
                    .op_results(*op)
                    .map(|r| self.value_ty(ValueId::new(r)))
                    .collect();
                (
                    self.op_kind(*op),
                    args,
                    self.op_attr(*op),
                    results,
                    self.op_dp_region(*op),
                    self.op_anchor(*op),
                    self.op_span(*op)
                        .map(|s| (s.file.to_owned(), s.start, s.end)),
                )
            })
            .collect();
        // The output ports read the new values.
        let outputs: Vec<(OpId, ValueId)> = order
            .iter()
            .filter(|o| self.op_kind(**o) == OpKind::Output)
            .filter_map(|o| self.op_args(*o).first().map(|a| (*o, map(*a))))
            .collect();
        for op in &moved {
            self.ops_alive.set(op.raw(), false);
        }
        for (o, v) in outputs {
            let [start, _] = *self.ops_args.get(o.raw());
            self.args_value.set(start, v.raw());
        }
        for (kind, args, attr, results, dp, anchor, span) in &rows {
            let span = span.as_ref().map(|(file, start, end)| SrcSpan {
                file,
                start: *start,
                end: *end,
            });
            let new = self.add_op_unchecked(m, *kind, args, *attr, results, *dp, span);
            if let Some(a) = anchor {
                self.ops_anchor.set(new.raw(), a.words());
            }
        }
        let entries = self.wires.by_module[m.index()].entries.clone();
        for e in entries {
            let [start, count] = *self.wires.entry_members.get(e);
            for i in start..start + count {
                let [kind, a] = *self.wires.member_a.get(i);
                if kind != MEMBER_PORT {
                    self.wires
                        .member_a
                        .set(i, [kind, op_map.get(&a).copied().unwrap_or(a)]);
                }
            }
        }
        let mut values: Vec<(u32, u32)> = value_map.iter().map(|(a, b)| (*a, *b)).collect();
        values.sort_unstable_by_key(|p| p.1);
        let mut ops: Vec<(u32, u32)> = op_map.iter().map(|(a, b)| (*a, *b)).collect();
        ops.sort_unstable();
        let mut by_before = values.clone();
        by_before.sort_unstable();
        Ok(ReorderMap {
            values,
            by_before,
            ops,
        })
    }
}

/// Where the ops and values of a module went in [`WordIr::reorder_module`]: every op that is no
/// port got a new op and new values at the end of the tables, in the order given. A port, and
/// the value of a port, keep their IDs.
#[derive(Clone, Debug, Default)]
pub struct ReorderMap {
    /// `(before, after)` of each moved value, ascending by after.
    values: Vec<(u32, u32)>,
    /// `(before, after)` of each moved value, ascending by before.
    by_before: Vec<(u32, u32)>,
    /// `(before, after)` of each moved op, ascending by before.
    ops: Vec<(u32, u32)>,
}

impl ReorderMap {
    /// The value after the call of the value `v` before it (a port value stays).
    #[must_use]
    pub fn after(&self, v: ValueId) -> ValueId {
        match self.by_before.binary_search_by_key(&v.raw(), |p| p.0) {
            Ok(i) => ValueId::new(self.by_before[i].1),
            Err(_) => v,
        }
    }

    /// The value before the call of the value `v` after it (a port value stays).
    #[must_use]
    pub fn before(&self, v: ValueId) -> ValueId {
        match self.values.binary_search_by_key(&v.raw(), |p| p.1) {
            Ok(i) => ValueId::new(self.values[i].0),
            Err(_) => v,
        }
    }

    /// The op after the call of the op `o` before it.
    #[must_use]
    pub fn after_op(&self, o: OpId) -> OpId {
        match self.ops.binary_search_by_key(&o.raw(), |p| p.0) {
            Ok(i) => OpId::new(self.ops[i].1),
            Err(_) => o,
        }
    }
}
