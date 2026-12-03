//! Refactoring of AIG cones by collapse and re-factoring: a port of ABC `refactor`.
//!
//! Source: ABC `src/base/abci/abcRefactor.c` (`Abc_NtkRefactor`, `Abc_NodeRefactor`,
//! `Abc_NodeConeTruth`), `src/base/abci/abcReconv.c` (the cut, here
//! [`crate::cut::reconv_cut`]), `src/bool/kit/kitGraph.c` (`Kit_TruthToGraph`, here
//! [`crate::factor::truth_to_graph`]), `kitIsop.c` ([`crate::isop`]), `kitFactor.c` and `kitSop.c`
//! ([`crate::factor`]), `src/bool/dec/decAbc.c` (`Dec_GraphToNetworkCount`,
//! `Dec_GraphUpdateNetwork`, here [`crate::dec`]), and the command `Abc_CommandRefactor`
//! (`src/base/abcc/abcRewrite.c`: defaults and the meaning of `-z`), all of `berkeley-abc/abc`
//! at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`. The method is Mishchenko, Chatterjee and
//! Brayton, "DAG-aware AIG rewriting", DAC 2006 for the pricing; the cone, the cover and the
//! factoring are the ones of ABC named above.
//!
//! What the pass does. Each AND node, in id order and once (nodes made by the pass are not
//! visited; nodes with more than 1000 fanouts are skipped), gets a reconvergence-driven cut of at
//! most `node_size_max` leaves. The function of the cone over the cut is computed as a truth
//! table, converted to an ISOP (the smaller of the function and its complement) and factored
//! algebraically into a graph. A constant cone is replaced by the constant at once. Otherwise the
//! graph is priced in the current network: a node that exists already is free unless it is in the
//! maximum fanout-free cone (MFFC) of the root, which is freed by the replacement; with
//! `update_level` the root may not rise above its required level. The root is replaced when the
//! gain (nodes freed minus nodes added) is at least `min_saved` (`-z`: 0).
//!
//! Restructured against the source: the truth table is a [`Tt`] of the cut size, the manager is
//! a local value, the graph and the network are shared with `rewrite` ([`crate::dec`],
//! [`IncAig`]). A cut with a function the ISOP or the factoring cannot take (the source's memory
//! limits) is skipped; the source reads a null graph there. Not ported: don't cares (`-d`, the
//! containing cone) and the node-level traces. The pass reads and writes AIGs: a network with
//! an XOR gate is refused (use [`crate::Xag::to_aig`] and [`crate::from_aig`]).

use crate::cut::reconv_cut;
use crate::dec;
use crate::factor::{DecGraph, truth_to_graph};
use crate::inc::IncAig;
use crate::net::{NetError, Xag};
use crate::network::LocalLit;
use crate::prelude::*;
use crate::rwr::{from_inc, to_inc};
use crate::storage::Storage;
use crate::tt::Tt;

/// The most leaves of a cone the source accepts (`Abc_CommandRefactor`).
pub const MAX_CONE_LEAVES: usize = 15;

/// The fanout limit of the cut (`Abc_NtkManCutStart(.., 2, 1000)`: the first number).
const NODE_FANOUT_STOP: usize = 2;

/// Nodes with more fanouts than this are not refactored.
const FANOUT_LIMIT: usize = 1000;

/// The options of [`refactor`] (the switches of the command).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RefactorParams {
    /// The most leaves of the cone (`-N`, 10).
    pub node_size_max: usize,
    /// The fewest nodes a replacement must save (`-M`, 1).
    pub min_saved: i64,
    /// Keep the levels: the root may not rise above its required level (`-l`, on).
    pub update_level: bool,
    /// Take replacements without gain (`-z`); also set when `min_saved` is 0.
    pub use_zeros: bool,
}

impl Default for RefactorParams {
    fn default() -> RefactorParams {
        RefactorParams {
            node_size_max: 10,
            min_saved: 1,
            update_level: true,
            use_zeros: false,
        }
    }
}

impl RefactorParams {
    /// The command with `-z`.
    #[must_use]
    pub fn zeros() -> RefactorParams {
        RefactorParams {
            use_zeros: true,
            ..RefactorParams::default()
        }
    }
}

/// The counts of a run (`Abc_NtkManRefPrintStats`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RefactorStats {
    /// Nodes looked at.
    pub considered: u32,
    /// Nodes replaced.
    pub refactored: u32,
    /// The sum of the gains of the replaced nodes.
    pub gained: u32,
}

/// Marks of the nodes of one cone by node number: a stamp per node (a row of the table of the
/// cone) that an epoch clears at once. One array per thread, made once and grown with the
/// network, never per call.
#[derive(Default)]
struct ConeMarks {
    stamp: Vec<u32>,
    row: Vec<u32>,
    epoch: u32,
}

thread_local! {
    static CONE_MARKS: std::cell::RefCell<ConeMarks> = std::cell::RefCell::new(ConeMarks::default());
}

/// The function of the cone of `root` over `leaves` (variable `i` is `leaves[i]`). The tables
/// of the cone nodes are the rows of one array of words, found by the stamps of
/// [`ConeMarks`], so a call allocates the rows and no table per node.
pub(crate) fn cone_truth<S: Storage>(aig: &S, root: u32, leaves: &[u32]) -> Tt {
    CONE_MARKS.with(|m| cone_truth_with(aig, root, leaves, &mut m.borrow_mut()))
}

fn cone_truth_with<S: Storage>(aig: &S, root: u32, leaves: &[u32], marks: &mut ConeMarks) -> Tt {
    let n = u8::try_from(leaves.len()).unwrap_or(u8::MAX);
    let nw = Tt::zero(n).words().len();
    let mask = if n >= 6 {
        u64::MAX
    } else {
        (1u64 << (1u32 << n)) - 1
    };
    if marks.stamp.len() < aig.num_ids() as usize {
        marks.stamp.resize(aig.num_ids() as usize, 0);
        marks.row.resize(aig.num_ids() as usize, 0);
    }
    marks.epoch += 1;
    let epoch = marks.epoch;
    let mut rows: Vec<u64> = Vec::with_capacity(32 * nw);
    let add = |marks: &mut ConeMarks, id: u32, rows: &mut Vec<u64>, words: &[u64]| {
        marks.stamp[id as usize] = epoch;
        marks.row[id as usize] = u32::try_from(rows.len() / nw).unwrap_or(u32::MAX);
        rows.extend_from_slice(words);
    };
    for (i, &l) in leaves.iter().enumerate() {
        add(
            marks,
            l,
            &mut rows,
            Tt::var(n, u8::try_from(i).unwrap_or(0)).words(),
        );
    }
    // postorder without recursion
    let mut stack = vec![(root, false)];
    while let Some((id, done)) = stack.pop() {
        if marks.stamp[id as usize] == epoch {
            continue;
        }
        let Some(f) = aig.and_fanins(id) else {
            let zero = vec![0u64; nw];
            add(marks, id, &mut rows, &zero);
            continue;
        };
        if done {
            // A fanin that is not in the cone is the constant 0, as in the table before.
            let at = |marks: &ConeMarks, l: LocalLit| {
                (marks.stamp[l.node() as usize] == epoch)
                    .then(|| marks.row[l.node() as usize] as usize)
            };
            let (r0, r1) = (at(marks, f[0]), at(marks, f[1]));
            let at_row = rows.len();
            rows.resize(at_row + nw, 0);
            for k in 0..nw {
                let get = |r: Option<usize>, l: LocalLit| {
                    let w = r.map_or(0, |r| rows[r * nw + k]);
                    if l.is_compl() {
                        let c = !w;
                        if k == 0 { c & mask } else { c }
                    } else {
                        w
                    }
                };
                rows[at_row + k] = get(r0, f[0]) & get(r1, f[1]);
            }
            marks.stamp[id as usize] = epoch;
            marks.row[id as usize] = u32::try_from(at_row / nw).unwrap_or(u32::MAX);
        } else {
            stack.push((id, true));
            stack.push((f[1].node(), false));
            stack.push((f[0].node(), false));
        }
    }
    if marks.stamp[root as usize] == epoch {
        let r = marks.row[root as usize] as usize;
        Tt::from_words(n, rows[r * nw..(r + 1) * nw].to_vec())
    } else {
        Tt::zero(n)
    }
}

struct Rf<'a, S: Storage> {
    aig: &'a mut S,
    params: RefactorParams,
    stats: RefactorStats,
}

struct Found {
    graph: DecGraph,
    leaves: Vec<LocalLit>,
}

impl<S: Storage> Rf<'_, S> {
    /// `Abc_NodeRefactor`: the graph to put in place of `node`, or `None`.
    fn best_for(&mut self, node: u32) -> Option<Found> {
        self.stats.considered += 1;
        let required = if self.params.update_level {
            self.aig.required_level(node)
        } else {
            i64::MAX
        };
        let ids = reconv_cut(
            &*self.aig,
            node,
            self.params.node_size_max,
            NODE_FANOUT_STOP,
        )?;
        let n = u8::try_from(ids.len()).ok()?;
        let t = cone_truth(&*self.aig, node, &ids);
        let leaves: Vec<LocalLit> = ids.iter().map(|&i| LocalLit::new(i, false)).collect();
        if t.is_zero() || t.is_one() {
            // always accepted: the constant
            self.aig.next_trav();
            let saved = i64::from(self.aig.mffc_label(node, &[]));
            self.stats.gained += u32::try_from(saved).unwrap_or(0);
            self.stats.refactored += 1;
            let mut graph = if t.is_zero() {
                DecGraph::const0()
            } else {
                DecGraph::const1()
            };
            graph.leaves = u32::from(n);
            return Some(Found { graph, leaves });
        }
        let graph = truth_to_graph(&t)?;
        self.aig.next_trav();
        let saved = i64::from(self.aig.mffc_label(node, &ids));
        let added = dec::count_new(&*self.aig, node, &graph, &leaves, saved, required)?;
        let min_saved = if self.params.use_zeros {
            0
        } else {
            self.params.min_saved
        };
        if saved - added < min_saved {
            return None;
        }
        self.stats.gained += u32::try_from(saved - added).unwrap_or(0);
        self.stats.refactored += 1;
        Some(Found { graph, leaves })
    }

    fn run(&mut self) {
        let n_ids = self.aig.num_ids();
        for id in 0..n_ids {
            if !self.aig.is_and(id)
                || self.aig.num_fanouts(id) > FANOUT_LIMIT
                || dec::skips_root(&*self.aig, id)
            {
                continue;
            }
            let Some(found) = self.best_for(id) else {
                continue;
            };
            let prov = self.aig.prov(id);
            let new = dec::build(&mut *self.aig, &found.graph, &found.leaves, false, prov);
            self.aig.replace(id, new, self.params.update_level);
        }
    }
}

/// Refactors `x` (`Abc_NtkRefactor`): one pass over the nodes.
///
/// # Errors
/// A network with an XOR gate, or `node_size_max` outside `2..=15`.
pub fn refactor(x: &Xag, params: RefactorParams) -> Result<(Xag, RefactorStats), NetError> {
    let (aig, stats) = refactor_net(to_inc(x)?, params)?;
    Ok((from_inc(&aig), stats))
}

/// [`refactor`] on the network in memory, as ABC runs it: the nodes are visited in the order of
/// their ids, and the result has the ids of `Abc_NtkReassignIds`.
///
/// # Errors
/// `node_size_max` outside `2..=15`.
pub fn refactor_net(
    mut aig: IncAig,
    params: RefactorParams,
) -> Result<(IncAig, RefactorStats), NetError> {
    let stats = refactor_in(&mut aig, params)?;
    Ok((aig, stats))
}

/// [`refactor_net`] on any [`Storage`], in place: the one copy of the port, run on an `IncAig` or
/// on the session of a Bit IR module ([`crate::BitNet`]).
///
/// The walk over the ids is the loop of ABC. A node that nothing reads and a role holds is no root
/// ([`dec::skips_root`]); a root that holds a role is not replaced by a node of another region tag
/// ([`dec::may_take_over`]). Cuts stay inside one region tag, the cone is read through the AND
/// view (an XOR row of a session is a leaf), and gates are built in the tag and with the origin of
/// the root. On an `IncAig` none of this changes its result.
///
/// # Errors
/// `node_size_max` outside `2..=15`.
pub fn refactor_in<S: Storage>(
    aig: &mut S,
    params: RefactorParams,
) -> Result<RefactorStats, NetError> {
    if !(2..=MAX_CONE_LEAVES).contains(&params.node_size_max) {
        return Err(NetError(format!(
            "the cone size is {}: it must be 2 to {MAX_CONE_LEAVES}",
            params.node_size_max
        )));
    }
    let mut params = params;
    // `Abc_CommandRefactor`: -z sets M to 0 and M of 0 sets -z
    if params.use_zeros {
        params.min_saved = 0;
    }
    if params.min_saved == 0 {
        params.use_zeros = true;
    }
    // `Abc_AigCleanup`, the first step of the command
    aig.cleanup();
    if params.update_level {
        aig.start_reverse_levels();
    }
    let mut rf = Rf {
        aig,
        params,
        stats: RefactorStats::default(),
    };
    rf.run();
    rf.aig.renumber();
    Ok(rf.stats)
}
