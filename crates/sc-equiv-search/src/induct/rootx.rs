//! The x evidence of the roots of a loop (untrusted, diagnostic only).
//!
//! A root with a stored witness state (frame 0, then the inputs of frames 0 and 1) is replayed
//! on the kernel model for two frames. The sequential support of the item within the step
//! from frame 0 to frame 1 is the latches in the combinational cone of its literals (read at
//! frame 1) and the latches in the cones of their next-state functions (read at frame 0). The x
//! rails of the support are the x-rail latches in it and the rail of each value register in it
//! (so an item over value registers only gets evidence too). Of those rails, `x1` are the
//! registers whose x rail is 1 at frame 1, and `made` those of them whose rail was 0 at frame
//! 0: the next-state logic made an x from defined values, so the root is not explained by an x
//! that was already there.
//!
//! Cost. One two-frame simulation per batch of 64 roots (the lanes are the roots), plus one
//! walk of each root's cone and of the next-state cones of its latches. Parallel over the
//! batches; the result is in root order and the same at any thread count. Memory: per batch in
//! flight the kernel values (`16 * vars` bytes), one stamp word per variable (`4 * vars`
//! bytes) and two words per x-rail latch, so peak memory is `threads * (20 * vars + 16 *
//! rails)` bytes.

use super::{CtiStore, Item, Rel, RootRow, two_frames};
use crate::simulate::SimModel;
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Lit, RailMap};
use sc_sim::Values;
use std::collections::BTreeMap;

/// The registers that carry an x at frame 1 of the witness of one root.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RootX {
    /// The item id of the root.
    pub id: u32,
    /// The value literals (positive, in the search AIG) of the registers in the cone of the
    /// item whose x rail is 1 at frame 1, in literal order.
    pub x1: Vec<Lit>,
    /// Of those, the registers whose x rail was 0 at frame 0.
    pub made: Vec<Lit>,
}

/// The literals an item reads.
fn item_lits(item: &Item) -> Vec<Lit> {
    let mut v = item.excuse.clone();
    match item.rel {
        Rel::Equal(a, b) | Rel::Inverse(a, b) => v.extend([a, b]),
        Rel::Holds(a) => v.push(a),
    }
    v
}

/// The x evidence of the roots with a stored witness, in the order of `roots`. A root without
/// a stored state is left out. Memory and cost: see the module.
pub(super) fn root_x(
    model: &SimModel,
    aig: &Aig,
    rails: &RailMap,
    items: &[Item],
    roots: &[RootRow],
    store: &CtiStore,
) -> Vec<RootX> {
    let (ni, nl) = (aig.inputs().count(), aig.latches().len());
    if store.count == 0 || store.width != nl + 2 * ni {
        return Vec::new();
    }
    // The x-rail latches: rail variable to the value literal it guards.
    let mut value_of: BTreeMap<u32, Lit> = BTreeMap::new();
    for (v, x) in rails.iter() {
        if matches!(aig.node(x.var()), Some(Node::Latch(_))) {
            value_of.entry(x.var()).or_insert(v.positive());
        }
    }
    let xvars: Vec<u32> = value_of.keys().copied().collect();
    // The rail of each value register: value variable to x-rail variable.
    let rail_of: BTreeMap<u32, u32> = value_of.iter().map(|(&x, v)| (v.var(), x)).collect();
    let tables = RailTables {
        xvars,
        value_of,
        rail_of,
    };
    let pending: Vec<(&RootRow, usize)> = roots
        .iter()
        .filter_map(|r| r.dropped.store.map(|s| (r, s as usize)))
        .filter(|&(_, s)| s < store.count)
        .collect();
    let batches: Vec<&[(&RootRow, usize)]> = pending.chunks(64).collect();
    let done = sc_kernel::try_map(&batches, |_, batch| {
        Ok(batch_x(model, aig, items, store, &tables, batch))
    })
    .unwrap_or_default();
    done.into_iter().flatten().collect()
}

/// The x-rail latches of the search AIG.
struct RailTables {
    /// The rail variables, ascending.
    xvars: Vec<u32>,
    /// The rail variable to the value literal it guards.
    value_of: BTreeMap<u32, Lit>,
    /// The value variable to its rail variable.
    rail_of: BTreeMap<u32, u32>,
}

fn batch_x(
    model: &SimModel,
    aig: &Aig,
    items: &[Item],
    store: &CtiStore,
    tables: &RailTables,
    batch: &[(&RootRow, usize)],
) -> Vec<RootX> {
    let RailTables {
        xvars,
        value_of,
        rail_of,
    } = tables;
    let (ni, nl) = (aig.inputs().count(), aig.latches().len());
    let col = |k: usize| -> u64 {
        batch
            .iter()
            .enumerate()
            .fold(0u64, |w, (j, &(_, s))| w | u64::from(store.bit(s, k)) << j)
    };
    let st0: Vec<u64> = (0..nl).map(&col).collect();
    let in0: Vec<u64> = (0..ni).map(|i| col(nl + i)).collect();
    let in1: Vec<u64> = (0..ni).map(|i| col(nl + ni + i)).collect();
    let mut values = Values::new(model.seq().graph(), 1)
        .unwrap_or_else(|| panic!("the values of a root batch do not fit"));
    let at = |w: &dyn Fn(Lit) -> u64| -> Vec<u64> {
        xvars.iter().map(|&v| w(Lit::new(v, false))).collect()
    };
    let (x0, x1) = two_frames(
        model,
        &mut values,
        &in0,
        &st0,
        &in1,
        |w0| Some(at(w0)),
        |x0, w1| (x0, at(w1)),
    )
    .unwrap_or_default();
    let mut stamp = vec![0u32; aig.num_vars() as usize + 1];
    batch
        .iter()
        .enumerate()
        .map(|(lane, &(root, _))| {
            let id = root.dropped.id as usize;
            let mark = u32::try_from(lane + 1).unwrap_or(u32::MAX);
            // Phase 1: the latches in the cone of the item at frame 1. Phase 2: the latches in
            // the cones of their next-state functions, which the item reads at frame 0.
            let mut support: Vec<u32> = Vec::new();
            let mut stack: Vec<u32> = item_lits(&items[id]).iter().map(|l| l.var()).collect();
            for phase in 0..2 {
                let mut next_stack: Vec<u32> = Vec::new();
                while let Some(v) = stack.pop() {
                    if stamp[v as usize] == mark {
                        continue;
                    }
                    stamp[v as usize] = mark;
                    match aig.node(v) {
                        Some(Node::And(a, b)) => stack.extend([a.var(), b.var()]),
                        Some(Node::Latch(l)) => {
                            support.push(v);
                            if phase == 0
                                && let Some(latch) = aig.latch(l)
                            {
                                next_stack.push(latch.next.var());
                            }
                        }
                        _ => {}
                    }
                }
                stack = next_stack;
            }
            // The x rails of the support: its x-rail latches and the rail of each value latch.
            let mut support_rails: Vec<u32> = Vec::new();
            for &v in &support {
                if value_of.contains_key(&v) {
                    support_rails.push(v);
                }
                if let Some(&x) = rail_of.get(&v) {
                    support_rails.push(x);
                }
            }
            support_rails.sort_unstable();
            support_rails.dedup();
            let (mut one, mut made) = (Vec::new(), Vec::new());
            for v in support_rails {
                let Ok(k) = xvars.binary_search(&v) else {
                    continue;
                };
                if !x1.is_empty() && x1[k] >> lane & 1 == 1 {
                    one.push(value_of[&v]);
                    if x0[k] >> lane & 1 == 0 {
                        made.push(value_of[&v]);
                    }
                }
            }
            // The stamps of this lane are cleared by the next lane's different mark.
            one.sort_unstable();
            made.sort_unstable();
            RootX {
                id: root.dropped.id,
                x1: one,
                made,
            }
        })
        .collect()
}
