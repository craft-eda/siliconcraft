//! The verifier on the rows an edit touched ([`BitIr::verify_rows`]).
//!
//! A pass that edits a few rows of a large module must not pay the whole verifier for it. The
//! rules of a gate are read from the row alone: its operands exist, are live and belong to its
//! module (`BIT0101`, the one rule of the whole verifier through `lit_fault_of`) and are sorted
//! by literal (`BIT0102`). Cost: the touched rows, nothing else.
//!
//! What a session can break beyond this is a loop through gates, and the session checks it
//! before it writes (`sc_synth::rewrite::BitTarget::finish`: it has the levels of its nodes, which
//! bound the walk). A session cannot make or rename a sequential element, so the rules of the
//! element names are not touched by a commit and stay with [`mod@crate::verify`]. A row that is
//! dead, of another module or no gate is skipped.

use craft_api::diag::Diagnostic;

use crate::codes::{BIT0101, BIT0102};
use crate::ids::{BModuleId, NodeId};
use crate::ir::BitIr;
use crate::kind::NodeKind;
use crate::verify::lit_fault_of;

impl BitIr {
    /// The diagnostics of the rules of a gate for the `rows` of module `m` (see the module), in
    /// order of row.
    #[must_use]
    pub fn verify_rows(&self, m: BModuleId, rows: &[NodeId]) -> Vec<Diagnostic> {
        let mut rows: Vec<NodeId> = rows.to_vec();
        rows.sort_unstable();
        rows.dedup();
        let mut found = Vec::new();
        for n in rows {
            if n.raw() == 0 || n.raw() >= self.node_count() || !self.is_alive(n) {
                continue;
            }
            if self.node_module(n) != Some(m) {
                continue;
            }
            if !matches!(self.node_kind(n), NodeKind::And | NodeKind::Xor) {
                continue;
            }
            let f = *self.nodes.fanin.get(n.raw());
            for (k, raw) in f.into_iter().enumerate() {
                if let Some(fault) = lit_fault_of(self, m.raw(), raw) {
                    found.push(Diagnostic::new(
                        BIT0101,
                        format!("{n} operand {k}: {}", fault.describe(raw)),
                    ));
                }
            }
            if f[0] > f[1] {
                found.push(Diagnostic::new(
                    BIT0102,
                    format!("{n}: operands are not sorted by literal"),
                ));
            }
        }
        found
    }
}
