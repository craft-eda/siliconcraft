//! The loop check of [`BitBody::apply`]: a parallel Kahn pass over the body as the batch would
//! leave it, run in the read-only phase, so a batch that closes a loop writes nothing.
//!
//! A replacement can close a loop through gates the batch does not name (`m = g & c`,
//! `y = m & d`, `g` replaced by `y`: `m` reads `y`, which reads `m`), and so can a made gate or a
//! `set_ops` row. The check is on the result, not on the edits: the final operands of every gate
//! are laid out (the session's rows with the writes of the scan, the gates made), the in-degree of
//! every gate is the number of its operand edges that name a gate, the successor lists are a CSR
//! built with atomic counters and cursors, and the gates with in-degree 0 are peeled in waves
//! (Kahn, as `craft_kernel::levels` does it; `craft-bit` is below the kernel, so the pass is written on
//! [`Par`]). A gate left with an in-degree is on a loop or behind one.
//!
//! Cost: O(n) time, like the scan of the blocks, and about 32 bytes for each node while it runs
//! (the final operands 8, the in-degrees 4, the successor counts 4, the offsets 4, the cursors 4
//! and at most 8 for the lists). Parallel: the layout, the counts, the offsets, the CSR and the
//! waves wider than [`INLINE`]. Serial: the scan of the offsets over blocks (O(n / 16,384)) and
//! the waves narrower than [`INLINE`] (inherently ordered: a chain is as many waves as it is
//! long, each too small to be worth a task); the zero fill of the arrays (a store each).

use std::sync::atomic::Ordering;

use super::fanmode::RefCounts;
use super::*;

/// A wave of fewer gates runs on the calling thread.
const INLINE: usize = 1024;

/// Whether the node of the literal `x` is a gate of `fin`.
#[inline]
fn is_gate(fin: &[[u32; 2]], x: u32) -> bool {
    fin[(x >> 1) as usize][0] < NOGATE
}

/// The successor lists as a CSR: the offsets of every node and the readers, from the counts of
/// the readers of each node. A sum for each block, a scan over the blocks (serial, one step for
/// each block), a running sum inside each block, and the fill with an atomic cursor for each
/// node, so the lists hold the same readers at any thread count (their order is not read).
fn successors<P: Par>(par: &P, fin: &[[u32; 2]], succ_count: &RefCounts) -> (Vec<u32>, RefCounts) {
    let n = fin.len();
    let blocks = n.div_ceil(BLOCK);
    let sums: Vec<u32> = par.map(blocks, |b| {
        (b * BLOCK..((b + 1) * BLOCK).min(n))
            .map(|l| succ_count.get(l as u32))
            .sum()
    });
    let mut start = Vec::with_capacity(blocks);
    let mut total = 0u32;
    for s in &sums {
        start.push(total);
        total += s;
    }
    let mut off = vec![0u32; n + 1];
    par.parts_mut(&mut off[..n], &block_bounds(n, BLOCK), |b, dst| {
        let mut run = start[b];
        for (i, d) in dst.iter_mut().enumerate() {
            *d = run;
            run += succ_count.get((b * BLOCK + i) as u32);
        }
    });
    off[n] = total;
    let items = RefCounts::zeroed(par, total as usize);
    let cursor = RefCounts::zeroed(par, n);
    par.map(blocks, |b| {
        for l in (b * BLOCK).max(1)..((b + 1) * BLOCK).min(n) {
            if fin[l][0] >= NOGATE {
                continue;
            }
            for x in fin[l] {
                if is_gate(fin, x) {
                    let t = x >> 1;
                    let at = off[t as usize] + cursor.at(t).fetch_add(1, Ordering::Relaxed);
                    items.at(at).store(l as u32, Ordering::Relaxed);
                }
            }
        }
    });
    (off, items)
}

/// The lowest gate of `fin` (final operands, one entry for each local id) that is on a loop or
/// behind one, none when the body is acyclic.
pub(super) fn find_loop<P: Par>(par: &P, fin: &[[u32; 2]]) -> Option<u32> {
    let n = fin.len();
    let blocks = n.div_ceil(BLOCK);
    let succ_count = RefCounts::zeroed(par, n);
    let indeg = RefCounts::zeroed(par, n);
    let gates: usize = par
        .map(blocks, |b| {
            let mut gates = 0;
            for l in (b * BLOCK).max(1)..((b + 1) * BLOCK).min(n) {
                if fin[l][0] >= NOGATE {
                    continue;
                }
                gates += 1;
                for x in fin[l] {
                    if is_gate(fin, x) {
                        succ_count.at(x >> 1).fetch_add(1, Ordering::Relaxed);
                        indeg.at(l as u32).fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            gates
        })
        .into_iter()
        .sum();
    let (off, items) = successors(par, fin, &succ_count);
    // the waves
    let first: Vec<Vec<u32>> = par.map(blocks, |b| {
        ((b * BLOCK).max(1)..((b + 1) * BLOCK).min(n))
            .filter(|&l| fin[l][0] < NOGATE && indeg.get(l as u32) == 0)
            .map(|l| l as u32)
            .collect()
    });
    let mut wave = join(par, &first);
    let mut peeled = 0usize;
    let release = |t: u32, next: &mut Vec<u32>| {
        for i in off[t as usize]..off[t as usize + 1] {
            let s = items.get(i);
            if indeg.at(s).fetch_sub(1, Ordering::AcqRel) == 1 {
                next.push(s);
            }
        }
    };
    while !wave.is_empty() {
        peeled += wave.len();
        wave = if wave.len() < INLINE {
            let mut next = Vec::new();
            for &t in &wave {
                release(t, &mut next);
            }
            next
        } else {
            let cur = &wave;
            let parts: Vec<Vec<u32>> = par.map(cur.len().div_ceil(INLINE), |c| {
                let mut next = Vec::new();
                for &t in &cur[c * INLINE..((c + 1) * INLINE).min(cur.len())] {
                    release(t, &mut next);
                }
                next
            });
            join(par, &parts)
        };
    }
    if peeled == gates {
        return None;
    }
    // the gates that were not peeled still have an in-degree: the lowest names the message
    par.map(blocks, |b| {
        ((b * BLOCK).max(1)..((b + 1) * BLOCK).min(n))
            .find(|&l| fin[l][0] < NOGATE && indeg.get(l as u32) > 0)
            .map(|l| l as u32)
    })
    .into_iter()
    .flatten()
    .next()
}
