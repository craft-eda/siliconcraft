//! The loop check of a session of the Bit target, made before it is written back.
//!
//! A loop through gates passes a gate whose operands an edit set (a gate whose operands no edit
//! set keeps the levels it had, and levels strictly fall along the fanin edges of an acyclic
//! body). Take the node of the loop with the least level: its operand on the loop is a node of
//! at least its level, which is an edge that an edit made and so a touched gate. The walk
//! therefore starts at every touched gate `r` and follows the fanin edges to nodes that are `r`
//! itself or have a level above `r`; it stops at every other node, because below the level of
//! `r` no node reaches `r` along edges that keep the levels. A loop found is `BIT0103` with the
//! message of the verifier of the Bit IR.
//!
//! Cost: for an acyclic body whose levels hold, two fanin edges for each touched gate; for a
//! bad edge, the part of its cone above the level of the gate. The visits go to the probes of
//! the IR (`BitIr::note_visits`), so a cost test sees them. Memory: the walk of one gate.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_bit::{BIT0103, BModuleId};
use craft_logic::{Fanouts, Network, Storage};

/// The most nodes of a loop that its message lists, as in the verifier.
const SHOWN: usize = 8;

/// How a node is named in the message: its row, or the local id of a gate made in the session.
fn name(row_of: &impl Fn(u32) -> Option<u32>, n: u32) -> String {
    match row_of(n) {
        Some(r) => craft_bit::NodeId::new(r).to_string(),
        None => format!("local node {n}"),
    }
}

/// How a node of the loop reads in the message: its name and its kind.
fn describe<N: Storage>(net: &N, row_of: &impl Fn(u32) -> Option<u32>, n: u32) -> String {
    let kind = match net.gate_of(n).map(|g| g.kind) {
        Some(craft_logic::Kind::Xor) => "xor",
        _ => "and",
    };
    format!("{} ({kind})", name(row_of, n))
}

/// The `BIT0103` diagnostics of the loops through the gates of `from` (local ids), see the
/// module.
pub(super) fn loops_from<S>(
    net: &craft_logic::BitNet<S>,
    module: BModuleId,
    from: &[u32],
) -> Vec<Diagnostic>
where
    S: std::borrow::BorrowMut<craft_bit::BitIr> + Sync,
{
    let row_of = |n: u32| net.body().row_of(n);
    let mut found = Vec::new();
    let mut visits = 0u64;
    for &root in from {
        if net.gate_of(root).is_none() {
            continue;
        }
        let floor = net.level(root);
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        // The path from the root: (node, fanins taken).
        let mut path: Vec<(u32, u8)> = vec![(root, 0)];
        'walk: while let Some(&(n, next)) = path.last() {
            let fanins = net.gate_of(n).map(|g| g.fanins);
            let Some(fanins) = fanins.filter(|_| next < 2) else {
                path.pop();
                continue;
            };
            if let Some(top) = path.last_mut() {
                top.1 += 1;
            }
            let c = fanins[usize::from(next)].node();
            visits += 1;
            if c == root {
                let ring: Vec<u32> = path.iter().map(|p| p.0).collect();
                let mut text: Vec<String> = ring
                    .iter()
                    .take(SHOWN)
                    .map(|&r| describe(net, &row_of, r))
                    .collect();
                if ring.len() > SHOWN {
                    text.push(format!("... {} more", ring.len() - SHOWN));
                }
                text.push(describe(net, &row_of, root));
                found.push(Diagnostic::new(
                    BIT0103,
                    format!(
                        "{}: it is on a loop through logic in module {}: {}",
                        name(&row_of, root),
                        net.body().ir().module_name(module),
                        text.join(" -> ")
                    ),
                ));
                break 'walk;
            }
            if c == 0 || net.level(c) <= floor || !seen.insert(c) {
                continue;
            }
            path.push((c, 0));
        }
    }
    net.body().ir().note_visits(visits);
    found
}
