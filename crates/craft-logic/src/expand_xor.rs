//! Every XOR row of a network as three AND gates.
//!
//! The whole-body passes of the logic optimisation see an XOR row as a leaf: a cut, a cone and a
//! supergate stop at it, so no pass restructures the logic through it. This pass makes the form
//! they see: `a ^ b` becomes `!(!(a & !b) & !(!a & b))` ([`AigOps::xor_as_ands_prov`]), so the
//! cuts of the passes after it run through the three ANDs. The measurement is on the design page
//! "Bit optimisation".
//!
//! The pass is an edit, not a rebuild: for each XOR row the three ANDs are made in the tag and with
//! the origin of the row, and the row is replaced by the result ([`Edit::replace`]), which moves
//! the readers, the outputs and the role references of the row to it and deletes the row. The
//! table of gates is kept, no node is renumbered, and a module with no XOR row is not touched. An
//! XOR row that is frozen for the running command ([`crate::frozen`]) stays as it is.
//!
//! Cost. The XOR rows are found by a scan of the ids in blocks, in parallel; the edits are
//! serial, because each reads the operands the earlier ones left, and cost in proportion to the
//! XOR rows (and what the cascade of `replace` merges). The scan reads one row per id and keeps a
//! list of the ids it found.

use crate::algo::{AigOps, Edit};
use crate::net::Kind;
use crate::storage::{Prov, Storage};
use craft_bit::flat::Par;

/// The ids of a block of the scan.
const BLOCK: u32 = 16 * 1024;

/// What the pass did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExpandStats {
    /// The XOR rows made three ANDs.
    pub expanded: u64,
    /// The XOR rows that stayed, frozen for the running command.
    pub frozen: u64,
}

/// The XOR rows of `s` that are not frozen, in id order, and the number that are.
fn scan<S: Storage + Sync, P: Par>(s: &S, par: &P) -> (Vec<u32>, u64) {
    let n = s.num_ids();
    let blocks = n.div_ceil(BLOCK) as usize;
    let parts: Vec<(Vec<u32>, u64)> = par.map(blocks, |k| {
        let lo = u32::try_from(k).unwrap_or(u32::MAX) * BLOCK;
        let (mut ids, mut frozen) = (Vec::new(), 0u64);
        for v in lo..lo.saturating_add(BLOCK).min(n) {
            if s.gate_of(v).is_some_and(|g| g.kind == Kind::Xor) {
                if s.frozen(v) {
                    frozen += 1;
                } else {
                    ids.push(v);
                }
            }
        }
        (ids, frozen)
    });
    let frozen = parts.iter().map(|p| p.1).sum();
    (parts.into_iter().flat_map(|p| p.0).collect(), frozen)
}

/// `a ^ b` as three ANDs for every XOR row of `s` that is not frozen. Serial edits, the rows from
/// the highest level down.
///
/// The replacement of a row changes the operands of its readers, and an XOR reader that changes
/// its operands is made again as a fresh row (the cascade of `replace`). The readers go first (a
/// reader is on a higher level than its operands) so that this is rare, and a fresh row, which the
/// session numbers above every id it had, is found by a look at the ids a replacement added and is
/// expanded next. A row that a replacement leaves alive (a fault of the tests) is not tried
/// again, so the work ends.
pub fn expand_xor_in<S: Storage + Sync, P: Par>(s: &mut S, par: &P) -> ExpandStats {
    let (mut rows, frozen) = scan(&*s, par);
    let mut stats = ExpandStats {
        expanded: 0,
        frozen,
    };
    let (polarity_lost, tag_lost) = {
        let f = &s.aux().faults;
        (f.expand_xor_polarity_lost, f.rebuild_tag_lost)
    };
    // the highest level is the last, so it is taken first
    rows.sort_by_key(|&v| s.level(v));
    while let Some(v) = rows.pop() {
        // an earlier replacement may have merged or deleted the row
        let Some(g) = s.gate_of(v).filter(|g| g.kind == Kind::Xor) else {
            continue;
        };
        if !s.is_live(v) {
            continue;
        }
        let prov = if tag_lost { Prov::default() } else { s.prov(v) };
        if s.num_fanouts(v) == 0 && !s.pinned(v) {
            // nothing reads it and no role holds it (its readers went in this run)
            s.delete_node(v);
            continue;
        }
        let [a, b] = g.fanins;
        let first = s.num_ids();
        let r = s.xor_as_ands_prov(a, b, prov);
        let r = if polarity_lost { r.not() } else { r };
        if s.num_fanouts(v) == 0 {
            // only a role holds the row: `replace` has no reader to move, so the pin moves by
            // hand and the row, with no pin left, goes
            s.note_replace(v, r);
            s.delete_node(v);
        } else {
            s.replace(v, r, true);
        }
        stats.expanded += 1;
        for id in first..s.num_ids() {
            if s.gate_of(id).is_some_and(|g| g.kind == Kind::Xor) && !s.frozen(id) && s.is_live(id)
            {
                rows.push(id);
            }
        }
    }
    stats
}
