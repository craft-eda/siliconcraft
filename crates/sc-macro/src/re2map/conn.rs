//! The connection matrix between the macros and the cell clusters (Re2MaP section II-A3,
//! the wirelength part; the direct connections of ReMaP section III-A).
//!
//! Every net with at most the large net threshold of pins is decomposed into an edge between
//! every pair of its instances; the edges are summed per pair of a macro and a macro or a
//! cell cluster. The entries are integer counts, so the sum does not depend on the order of
//! the chunks; [`Conn::norm`] divides them by the largest, so the largest is 1.
//!
//! The pass over the nets is parallel over fixed chunks of nets; each chunk sums into its own
//! sparse list and the lists are added in chunk order. Memory: the matrix is macros by
//! (macros + clusters) entries, and a chunk keeps at most its nets' pairs.

use craft_api::diag::Diagnostic;
use sc_place::ObjSrc;

use crate::hier::cluster::Clusters;
use crate::problem::{NONE, Problem};

/// Nets per task of the parallel pass.
const CHUNK: usize = 4096;

/// The connections of the macros.
#[derive(Debug, Default, PartialEq)]
pub struct Conn {
    /// The macros (rows).
    pub macros: usize,
    /// The columns: the macros first, then the clusters.
    pub cols: usize,
    /// The counts, row-major, `macros * cols`.
    pub count: Vec<u64>,
    /// The cluster of each object of the model, [`NONE`] for a macro, a port or an object
    /// outside every cluster.
    pub obj_cluster: Vec<u32>,
}

impl Conn {
    /// The count between macro `m` and column `c`.
    #[must_use]
    pub fn get(&self, m: usize, c: usize) -> u64 {
        self.count[m * self.cols + c]
    }

    /// The normalised matrix: every count over the largest (all 0 when there is none).
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "counts below 2^52 in practice")]
    pub fn norm(&self) -> Vec<f64> {
        let top = self.count.iter().copied().max().unwrap_or(0).max(1) as f64;
        self.count.iter().map(|&c| c as f64 / top).collect()
    }
}

/// The connection matrix of `p` for the clusters `cl`, nets above `large` pins left out.
///
/// # Errors
/// `KRN0003` when the job is cancelled.
pub fn build(
    p: &Problem,
    cl: &Clusters,
    large: usize,
    job: &craft_kernel::Job,
) -> Result<Conn, Diagnostic> {
    let objs = &p.model.objs;
    let n = p.macros.len();
    let cols = n + cl.names.len();
    let mut macro_of = vec![NONE; objs.len()];
    for (m, mac) in p.macros.iter().enumerate() {
        macro_of[mac.obj as usize] = u32::try_from(m).unwrap_or(NONE);
    }
    let obj_cluster: Vec<u32> = (0..objs.len())
        .map(|o| {
            if macro_of[o] != NONE || !matches!(objs.src[o], ObjSrc::Inst(_)) || !objs.movable[o] {
                return NONE;
            }
            let s = p.obj_scope[o];
            if s == NONE {
                NONE
            } else {
                cl.scope_cluster[s as usize]
            }
        })
        .collect();
    // The column of each object: a macro's index, a cluster after the macros, or none.
    let col_of = |o: usize| -> u32 {
        if macro_of[o] != NONE {
            macro_of[o]
        } else if obj_cluster[o] != NONE {
            u32::try_from(n).unwrap_or(NONE) + obj_cluster[o]
        } else {
            NONE
        }
    };
    let nets = p.model.net_count();
    let chunks: Vec<usize> = (0..nets.div_ceil(CHUNK)).collect();
    let per = craft_kernel::try_map(&chunks, |_, &c| {
        job.check()?;
        let mut pairs: Vec<(u32, u32, u64)> = Vec::new();
        let mut cols_on: Vec<u32> = Vec::new();
        for net in c * CHUNK..((c + 1) * CHUNK).min(nets) {
            let pins = p.model.nets.row(net);
            if pins.len() < 2 || pins.len() > large {
                continue;
            }
            // The instances of the net, once each, by their column.
            let mut insts: Vec<u32> = pins.iter().map(|pr| pr.obj).collect();
            insts.sort_unstable();
            insts.dedup();
            cols_on.clear();
            cols_on.extend(
                insts
                    .iter()
                    .map(|&o| col_of(o as usize))
                    .filter(|&x| x != NONE),
            );
            if !cols_on.iter().any(|&x| (x as usize) < n) {
                continue;
            }
            cols_on.sort_unstable();
            // Runs of one column: (column, instances).
            let mut runs: Vec<(u32, u64)> = Vec::new();
            for &x in &cols_on {
                match runs.last_mut() {
                    Some((c, k)) if *c == x => *k += 1,
                    _ => runs.push((x, 1)),
                }
            }
            for (a, &(ca, ka)) in runs.iter().enumerate() {
                if ca as usize >= n {
                    continue;
                }
                for (b, &(cb, kb)) in runs.iter().enumerate() {
                    if a == b {
                        continue;
                    }
                    pairs.push((ca, cb, ka * kb));
                }
            }
        }
        Ok(pairs)
    })?;
    let mut count = vec![0_u64; n * cols];
    for pairs in per {
        for (r, c, k) in pairs {
            count[r as usize * cols + c as usize] += k;
        }
    }
    Ok(Conn {
        macros: n,
        cols,
        count,
        obj_cluster,
    })
}
