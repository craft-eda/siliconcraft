//! The removal of registers that nothing reads, on the Bit IR.
//!
//! [`RemoveUnread`] is a pass of the runner on a [`BitSubject`]. It takes the nodes of
//! [`BitIr::unread_nodes`] (flops, latches, clock gates and the AND and XOR gates that nothing
//! reads, found by one backward walk from the module boundary, the cell and instance inputs
//! and the tri-state port nodes) and kills them in one call of [`BitIr::kill_nodes`].
//!
//! What is read is decided without looking into a callee: every output port bit of a module,
//! every instance input and every cell input counts as read. So a module keeps its interface,
//! and a register that drives an instance input stays whatever the callee does with it.
//!
//! [`BitRefinement`] is the self-check. The pass edits no row but the liveness of nodes, and
//! the node IDs stay, so the check pairs the two sides by node ID: the nodes that are live
//! before and dead after must be killable together on a copy of the input (no live row outside
//! the set reads one of them, which `kill_nodes` checks by its own scan of the rows and not by
//! the walk of the pass), and that copy must be equal to the result row for row. Every
//! remaining cut point of every module then has the logic cone it had before, and a removed
//! node reaches no cut point.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, NodeId, NodeKind};
use sc_db::DpRegionTable;
use sc_kernel::Env;

use crate::codes::{SYN0601, SYN0603, SYN0604, SYN0605, SYN0606};
use crate::runner::{Mismatch, Pass, Refinement, Subject};

/// A Bit IR with the datapath region table its verifier needs.
#[derive(Clone, Debug)]
pub struct BitSubject {
    /// The Bit IR.
    pub ir: BitIr,
    /// The datapath regions of the design.
    pub regions: DpRegionTable,
    /// The library set of the fixed cells, for the loops of the verifier (`sc_bit::verify_with`).
    pub libs: Option<std::sync::Arc<sc_db::LibSet>>,
}

/// The live sequential nodes of `ir`.
fn registers(ir: &BitIr) -> u32 {
    let mut n = 0u32;
    for i in 0..ir.node_count() {
        let id = NodeId::new(i);
        if ir.is_alive(id) && ir.node_kind(id).is_seq() {
            n += 1;
        }
    }
    n
}

impl Subject for BitSubject {
    fn verify(&self) -> Vec<Diagnostic> {
        sc_bit::verify_with(&self.ir, &self.regions, self.libs.as_deref()).diags
    }

    fn metrics(&self) -> Vec<(&'static str, f64)> {
        let mut nodes = 0u32;
        for i in 0..self.ir.node_count() {
            nodes += u32::from(self.ir.is_alive(NodeId::new(i)));
        }
        vec![
            ("nodes", f64::from(nodes)),
            ("registers", f64::from(registers(&self.ir))),
        ]
    }

    fn work(&self) -> u64 {
        u64::from(self.ir.node_count()).max(1)
    }
}

/// What the pass removed from one module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleRemoval {
    /// The module name.
    pub module: String,
    /// The register bits removed: flops, latches and clock gates.
    pub registers: u32,
    /// The AND and XOR gates removed, which fed nothing else.
    pub gates: u32,
}

/// The pass that removes what nothing reads.
#[derive(Debug, Default)]
pub struct RemoveUnread {
    /// What the last run removed, by module in ID order, only modules that lost something.
    pub removed: Vec<ModuleRemoval>,
}

impl RemoveUnread {
    /// The register bits removed by the last run, over all modules.
    #[must_use]
    pub fn registers(&self) -> u32 {
        self.removed.iter().map(|r| r.registers).sum()
    }

    /// The notes of the last run: `SYN0601` for each module that lost register bits.
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        self.removed
            .iter()
            .filter(|r| r.registers > 0)
            .map(|r| {
                Diagnostic::new(
                    SYN0601,
                    format!(
                        "module {}: removed {} register bits that nothing reads, and {} gates that fed only unread nodes",
                        r.module, r.registers, r.gates
                    ),
                )
                .with_payload(serde_json::json!({
                    "module": r.module,
                    "registers": r.registers,
                    "gates": r.gates,
                }))
            })
            .collect()
    }
}

impl Pass<BitSubject> for RemoveUnread {
    fn name(&self) -> &'static str {
        "remove_unread"
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        env.job.check()?;
        self.removed.clear();
        let unread = subject.ir.unread_nodes()?;
        let mut by_module: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
        for &n in &unread {
            let Some(m) = subject.ir.node_module(n) else {
                continue;
            };
            let e = by_module.entry(m.raw()).or_default();
            if subject.ir.node_kind(n) == NodeKind::And || subject.ir.node_kind(n) == NodeKind::Xor
            {
                e.1 += 1;
            } else {
                e.0 += 1;
            }
        }
        subject.ir.kill_nodes(&unread)?;
        for m in subject.ir.modules() {
            if let Some(&(registers, gates)) = by_module.get(&m.raw()) {
                self.removed.push(ModuleRemoval {
                    module: subject.ir.module_name(m).to_owned(),
                    registers,
                    gates,
                });
            }
        }
        Ok(())
    }
}

/// The refinement check of [`RemoveUnread`], by node ID as the module docs say.
#[derive(Debug, Default, Clone, Copy)]
pub struct BitRefinement;

impl Refinement<BitSubject> for BitRefinement {
    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        _env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let (b, a) = (&before.ir, &after.ir);
        if b.node_count() != a.node_count() {
            return Err(Diagnostic::new(
                SYN0604,
                format!(
                    "the Bit IR after the pass has {} nodes instead of {}, so the result cannot be compared with the input",
                    a.node_count(),
                    b.node_count()
                ),
            ));
        }
        let mut removed = Vec::new();
        for i in 0..b.node_count() {
            let n = NodeId::new(i);
            match (b.is_alive(n), a.is_alive(n)) {
                (true, false) => removed.push(n),
                (false, true) => {
                    return Err(Diagnostic::new(
                        SYN0605,
                        format!("{n} is dead before the pass and live after it"),
                    ));
                }
                _ => {}
            }
        }
        let mut expect = b.clone();
        if let Err(e) = expect.kill_nodes(&removed) {
            return Err(Diagnostic::new(
                SYN0603,
                format!(
                    "the nodes removed by the pass cannot be removed from the input together: {}",
                    e.message
                ),
            ));
        }
        if !expect.content_eq(a) {
            return Err(Diagnostic::new(
                SYN0606,
                "the pass changed more than which nodes are live",
            ));
        }
        Ok(Vec::new())
    }
}
