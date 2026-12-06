//! Wide multiplexers kept out of the logic optimisation.
//!
//! The optimiser rebuilds the gates of a job as it likes, and a four-way multiplexer (two levels
//! of two-way multiplexers, three of them with one select pair) does not survive that: its gates
//! are merged with the logic around them. The mapper can still match the six-input shape to one
//! cell, but only while the shape exists. [`frozen_cones`] finds the shapes in a module before the
//! jobs are cut. The jobs leave their gates out: the data and select sources of a shape are
//! outputs of the jobs that drive them, and the root of a shape is an input of the jobs that read
//! it, so the gates come out of the optimiser as they went in.
//!
//! The scan itself is `sc_logic::frozen::mux_shapes`, the one copy: the same scan freezes the
//! gates of a session for the commands on the whole body (`BitNet::freeze_mux`). This file only
//! reads a module of the Bit IR for it.

use std::collections::BTreeSet;

use sc_bit::{BModuleId, BitIr, NodeId, NodeKind};
use sc_check::comb_cut;
use sc_logic::frozen::{ConeGate, ConeSource, mux_shapes};

use crate::matchlib::MatchLib;

/// A module of the Bit IR as the scan of the shapes reads it.
struct ModuleCones<'a> {
    ir: &'a BitIr,
    /// The gates (node ids), ascending.
    gates: Vec<u32>,
    /// The reads of each gate: its uses as a fanin and as an output of the cut.
    reads: Vec<u32>,
}

impl<'a> ModuleCones<'a> {
    fn new(ir: &'a BitIr, m: BModuleId) -> ModuleCones<'a> {
        let gates: Vec<u32> = ir
            .nodes_of(m)
            .into_iter()
            .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
            .map(NodeId::raw)
            .collect();
        let mut reads: Vec<u32> = vec![0; gates.len()];
        let index = |n: NodeId| gates.binary_search(&n.raw()).ok();
        for &g in &gates {
            for f in ir.fanins(NodeId::new(g)) {
                if let Some(i) = index(f.node()) {
                    reads[i] += 1;
                }
            }
        }
        for (_, l) in comb_cut(ir, m).outputs {
            if let Some(i) = index(l.node()) {
                reads[i] += 1;
            }
        }
        ModuleCones { ir, gates, reads }
    }
}

impl ConeSource for ModuleCones<'_> {
    fn gate_ids(&self) -> Vec<u32> {
        self.gates.clone()
    }

    fn gate(&self, id: u32) -> Option<ConeGate> {
        let n = NodeId::new(id);
        let xor = match self.ir.node_kind(n) {
            NodeKind::And => false,
            NodeKind::Xor => true,
            _ => return None,
        };
        let f = self.ir.fanins(n);
        Some(ConeGate {
            xor,
            fanins: [
                (f[0].node().raw(), f[0].is_compl()),
                (f[1].node().raw(), f[1].is_compl()),
            ],
        })
    }

    fn reads(&self, id: u32) -> u32 {
        self.gates.binary_search(&id).map_or(0, |i| self.reads[i])
    }
}

/// The gates (node IDs) of the four-way multiplexer shapes of module `m` that `lib` has a cell
/// for. See the module documentation.
///
/// # Errors
/// The error of a parallel step (none in practice).
pub fn frozen_cones(
    ir: &BitIr,
    m: BModuleId,
    lib: &MatchLib,
) -> Result<BTreeSet<u32>, sc_api::diag::Diagnostic> {
    mux_shapes(&ModuleCones::new(ir, m), &|tt| {
        !lib.matches(tt, 6).is_empty()
    })
}
