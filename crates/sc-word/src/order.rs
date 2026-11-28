//! The topological form of a Word IR: every op after the combinational ops it reads.
//!
//! The ops of a module are rows that are never reordered, and an edit that makes an op adds a
//! row at the end, so a pass that rewrites ops leaves readers before their operands.
//! [`WordIr::topological`] rebuilds the value with fresh IDs in a stable order: the ops keep
//! their order, except that a combinational op that a later op reads is placed before its first
//! reader (a depth-first walk over the operands, in operand order). Registers, latches, clock
//! gates and instances do not pull their operands: they read in the next cycle or across a
//! module, so they, the ports and every other source keep their place and their order, which
//! the pairing of state by name and of instances by position relies on. Killed ops and killed
//! modules' rows are dropped; strings and constants are shared, so names and constant ranges
//! stay as they are.

use std::sync::Arc;

use sc_api::diag::Diagnostic;

use crate::attach::{Member, MemberOf, ModWires};
use crate::ids::{NONE, OpId, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::numbering::is_numbered;
use crate::op::OpKind;
use crate::rank::ValueRank;

/// Whether an op of this kind reads its operands in the same cycle, so they come first.
fn pulls(k: OpKind) -> bool {
    !matches!(
        k,
        OpKind::Reg
            | OpKind::Latch
            | OpKind::ClockGate
            | OpKind::Inst
            | OpKind::Input
            | OpKind::DontCare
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
    /// A copy with the ops of every module in topological order (see the module
    /// documentation). Op and value IDs are new; the modules, strings, constants, names, marks,
    /// source places, `inout` ports and attach lists are the same.
    ///
    /// # Errors
    /// The diagnostics of the edits that rebuild the `inout` ports and the attach lists, which
    /// only a fault of this function can cause.
    pub fn topological(&self) -> Result<WordIr, Diagnostic> {
        let mut n = WordIr::new();
        n.role = self.role;
        n.strings = self.strings.clone();
        n.intern = self.intern.clone();
        n.consts_words = self.consts_words.clone();
        let modules = self.modules_alive.len();
        for i in 0..modules {
            n.modules_name.push(*self.modules_name.get(i));
            n.modules_alive.push(*self.modules_alive.get(i));
            n.modules_library.push(*self.modules_library.get(i));
            Arc::make_mut(&mut n.ports).push(Vec::new());
            Arc::make_mut(&mut n.mod_ops).push(Arc::new(Vec::new()));
            Arc::make_mut(&mut n.wires.by_module).push(ModWires::default());
        }
        let orders: Vec<Vec<OpId>> = (0..modules)
            .map(|i| {
                if *self.modules_alive.get(i) {
                    order_of(self, WModuleId::new(i))
                } else {
                    Vec::new()
                }
            })
            .collect();
        let mut op_map = vec![NONE; self.op_count() as usize];
        let mut value_map = vec![NONE; self.value_count() as usize];
        let (mut next_op, mut next_value) = (0u32, 0u32);
        for op in orders.iter().flatten() {
            op_map[op.index()] = next_op;
            next_op += 1;
            for r in self.op_results(*op) {
                value_map[r as usize] = next_value;
                next_value += 1;
            }
        }
        for (i, order) in orders.iter().enumerate() {
            let m = WModuleId::new(u32::try_from(i).unwrap_or(NONE));
            for op in order {
                let args: Vec<ValueId> = self
                    .op_args(*op)
                    .iter()
                    .map(|a| ValueId::new(value_map[a.raw() as usize]))
                    .collect();
                let results: Vec<u32> = self
                    .op_results(*op)
                    .map(|r| self.value_width(ValueId::new(r)))
                    .collect();
                n.add_op_unchecked(
                    m,
                    self.op_kind(*op),
                    &args,
                    self.op_attr(*op),
                    &results,
                    self.op_dp_region(*op),
                    self.op_span(*op),
                );
            }
        }
        for m in 0..modules {
            let id = WModuleId::new(m);
            for (k, p) in self.inout_ports(id).iter().enumerate() {
                let at = n.add_inout(id, p.name, p.width)?;
                if p.vector {
                    n.set_inout_vector(id, at)?;
                }
                debug_assert_eq!(at as usize, k);
            }
            for e in self.attach_entries(id) {
                let members: Vec<Member> = e
                    .members
                    .iter()
                    .map(|mem| {
                        let of = match mem.of {
                            MemberOf::Port { port } => MemberOf::Port { port },
                            MemberOf::Pin { inst, pin } => MemberOf::Pin {
                                inst: OpId::new(op_map[inst.index()]),
                                pin,
                            },
                            MemberOf::Drive { inst, result } => MemberOf::Drive {
                                inst: OpId::new(op_map[inst.index()]),
                                result,
                            },
                            MemberOf::Load { inst, pin } => MemberOf::Load {
                                inst: OpId::new(op_map[inst.index()]),
                                pin,
                            },
                        };
                        Member {
                            of,
                            lo: mem.lo,
                            hi: mem.hi,
                        }
                    })
                    .collect();
                n.add_attach(id, e.name, &members)?;
            }
        }
        Ok(n)
    }
}
