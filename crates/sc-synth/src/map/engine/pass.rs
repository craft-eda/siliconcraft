//! A forward pass over the waves of a [`Body`]: one value per node from the values of earlier
//! nodes.
//!
//! The value of a node is made by `node(values, i)` from the table of values made so far, so it
//! may read any node of an earlier wave, whichever chunk made it. The pass knows nothing of what
//! a value means (a depth, an arrival, a flow). Chunk, batch and wave are units of scheduling
//! only: the table is global and the result does not depend on the chunking or the thread count.
//!
//! Memory: the table (one value per node, design-sized) and the outputs of one batch (threads
//! times one chunk). Serial: the walk over the waves and the copy of a batch into the table.

use craft_kernel::{WaveStats, map_range, run_waves};

use super::body::Body;

/// The values of all nodes of `body`: `node(values, i)` for the node at local index `i`, in
/// waves, with the chunks of a wave cut by `cost(i)`. The entries of nodes not made yet are
/// `init`.
pub(in crate::map) fn forward<V: Copy + Send + Sync>(
    body: &Body<'_>,
    chunk_cost: u64,
    init: V,
    cost: impl Fn(usize) -> u32 + Sync,
    node: impl Fn(&[V], usize) -> V + Sync,
) -> (Vec<V>, WaveStats) {
    let mut values = map_range(body.len(), |_| init);
    let stats = run_waves(
        &body.waves,
        &mut values,
        chunk_cost,
        |_, v| cost(v as usize),
        |seen, chunk| {
            chunk
                .iter()
                .map(|&v| node(seen, v as usize))
                .collect::<Vec<V>>()
        },
        |seen, chunk, out| {
            for (&v, x) in chunk.iter().zip(out) {
                seen[v as usize] = x;
            }
        },
    );
    (values, stats)
}
