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
//! a local value, the graph and the network are shared with `rewrite` ([`crate::dec`]). A cut with a function the ISOP or the factoring cannot take (the source's memory
//! limits) is skipped; the source reads a null graph there. Not ported: don't cares (`-d`, the
//! containing cone) and the node-level traces. The pass works on AND gates; an XOR row of a
//! session is a leaf.

use crate::cut::reconv_cut;
use crate::dec;
use crate::factor::{DecGraph, truth_to_graph};
use crate::net::NetError;
use crate::network::LocalLit;
use crate::prelude::*;
use crate::sparse::IdMap;
use crate::storage::{FaninView, Storage};
use crate::tt::Tt;
use crate::window::{MffcScratch, cone_between};

/// The most leaves of a cone the source accepts (`Abc_CommandRefactor`).
pub const MAX_CONE_LEAVES: usize = 15;

/// The fanout limit of the cut (`Abc_NtkManCutStart(.., 2, 1000)`: the first number).
const NODE_FANOUT_STOP: usize = 2;

/// Nodes with more fanouts than this are not refactored.
const FANOUT_LIMIT: usize = 1000;

/// Whether `root` has few enough fanouts to be refactored (`Abc_NtkRefactor`: more than 1000 are
/// skipped). The decision and the splice of the host both ask.
#[must_use]
pub fn fanout_ok<S: Storage>(aig: &S, root: u32) -> bool {
    aig.num_fanouts(root) <= FANOUT_LIMIT
}

/// The options of [`refactor_in`] (the switches of the command).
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
    /// The options as `Abc_CommandRefactor` completes them: `-z` sets `-M` to 0 and `-M` of 0
    /// sets `-z`. The one copy of the rule, used by the serial loop and the host.
    ///
    /// # Errors
    /// `node_size_max` outside `2..=15`.
    pub fn completed(self) -> Result<RefactorParams, NetError> {
        if !(2..=MAX_CONE_LEAVES).contains(&self.node_size_max) {
            return Err(NetError(format!(
                "the cone size is {}: it must be 2 to {MAX_CONE_LEAVES}",
                self.node_size_max
            )));
        }
        let mut p = self;
        if p.use_zeros {
            p.min_saved = 0;
        }
        if p.min_saved == 0 {
            p.use_zeros = true;
        }
        Ok(p)
    }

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

/// Marks of the nodes of one cone by node number: the row of the table of the cone of each node
/// that has one, a sparse map ([`IdMap`]) that a call clears, so its size is that of the largest
/// cone and not of the network. One per scratch, made once, never per call.
#[derive(Default)]
struct ConeMarks {
    row: IdMap<u32>,
}

thread_local! {
    /// The marks of the Aig package copy of the refactoring, which keeps no scratch.
    static CONE_MARKS: std::cell::RefCell<ConeMarks> = std::cell::RefCell::new(ConeMarks::default());
}

/// The function of the cone of `root` over `leaves` (variable `i` is `leaves[i]`). The tables
/// of the cone nodes are the rows of one array of words, found through marks that a call clears, so a call
/// allocates the rows and no table per node. A gate is an AND, or an XOR where the view says so
/// ([`FaninView::view_is_xor`]); a node with no fanins in the view that is no leaf is the
/// constant 0.
pub fn cone_truth<S: FaninView + ?Sized>(aig: &S, root: u32, leaves: &[u32]) -> Tt {
    CONE_MARKS.with(|m| cone_truth_with(aig, root, leaves, &mut m.borrow_mut()))
}

fn cone_truth_with<S: FaninView + ?Sized>(
    aig: &S,
    root: u32,
    leaves: &[u32],
    marks: &mut ConeMarks,
) -> Tt {
    let n = u8::try_from(leaves.len()).unwrap_or(u8::MAX);
    let nw = Tt::zero(n).words().len();
    let mask = if n >= 6 {
        u64::MAX
    } else {
        (1u64 << (1u32 << n)) - 1
    };
    marks.row.clear();
    let mut rows: Vec<u64> = Vec::with_capacity(32 * nw);
    let add = |marks: &mut ConeMarks, id: u32, rows: &mut Vec<u64>, words: &[u64]| {
        marks
            .row
            .insert(id, u32::try_from(rows.len() / nw).unwrap_or(u32::MAX));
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
        if marks.row.contains(id) {
            continue;
        }
        let Some(f) = aig.view_fanins(id) else {
            let zero = vec![0u64; nw];
            add(marks, id, &mut rows, &zero);
            continue;
        };
        if done {
            // A fanin that is not in the cone is the constant 0, as in the table before.
            let xor = aig.view_is_xor(id);
            let at = |marks: &ConeMarks, l: LocalLit| marks.row.get(l.node()).map(|r| r as usize);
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
                let (x, y) = (get(r0, f[0]), get(r1, f[1]));
                rows[at_row + k] = if xor {
                    (x ^ y) & if k == 0 { mask } else { !0 }
                } else {
                    x & y
                };
            }
            marks
                .row
                .insert(id, u32::try_from(at_row / nw).unwrap_or(u32::MAX));
        } else {
            stack.push((id, true));
            stack.push((f[1].node(), false));
            stack.push((f[0].node(), false));
        }
    }
    if let Some(r) = marks.row.get(root) {
        let r = r as usize;
        Tt::from_words(n, rows[r * nw..(r + 1) * nw].to_vec())
    } else {
        Tt::zero(n)
    }
}

/// The replacement [`evaluate`] chose for a root: the graph over its leaves.
#[derive(Clone, Debug)]
pub struct Candidate {
    /// The root to replace.
    pub root: u32,
    /// The gain in nodes (the MFFC for a constant cone).
    pub gain: i64,
    graph: DecGraph,
    leaves: Vec<LocalLit>,
    update_level: bool,
    /// The fewest nodes the replacement must save (0 with `-z`).
    min_saved: i64,
}

impl Candidate {
    /// The nodes the candidate reads: the leaves of its cone.
    #[must_use]
    pub fn support(&self) -> Vec<u32> {
        self.leaves.iter().map(|l| l.node()).collect()
    }

    /// Whether the cone is a constant: the replacement reads no leaf and frees the whole MFFC of
    /// the root.
    #[must_use]
    pub fn is_const(&self) -> bool {
        dec::DecShape::is_const(&self.graph)
    }

    /// Whether a gain of `gain` nodes is taken: the constant always, else at least `min_saved`.
    #[must_use]
    pub fn accepts(&self, gain: i64) -> bool {
        self.is_const() || gain >= self.min_saved
    }

    /// Whether the root is a live AND node and every leaf is alive.
    #[must_use]
    pub fn alive<S: Storage>(&self, aig: &S) -> bool {
        aig.is_live(self.root)
            && aig.is_and(self.root)
            && self.leaves.iter().all(|l| aig.is_live(l.node()))
    }

    /// The nodes of the cone between the root and the leaves, root included, the leaves left out
    /// (what `cone_truth` reads). The walk costs the size of the cone, which the cut bounds.
    #[must_use]
    pub fn cone<S: Storage>(&self, aig: &S) -> Vec<u32> {
        let leaves: Vec<u32> = self.leaves.iter().map(|l| l.node()).collect();
        cone_between(aig, self.root, &leaves)
    }

    /// The gain of the candidate on the network as it is now: the MFFC and the pricing measured
    /// again, `None` when the graph no longer fits (a gate would be the root or above the level
    /// bound). The root and the leaves must be alive ([`Candidate::alive`]); nothing is written.
    pub fn price<S: Storage>(&self, aig: &S, scratch: &mut MffcScratch) -> Option<i64> {
        if self.is_const() {
            return Some(i64::from(scratch.label(aig, self.root, &[])));
        }
        let required = if self.update_level {
            aig.required_level(self.root)
        } else {
            i64::MAX
        };
        let ids: Vec<u32> = self.leaves.iter().map(|l| l.node()).collect();
        let saved = i64::from(scratch.label(aig, self.root, &ids));
        let added = dec::count_new(
            aig,
            scratch,
            self.root,
            &self.graph,
            &self.leaves,
            saved,
            required,
        )?;
        Some(saved - added)
    }

    /// Builds the graph over the leaves (hashed, so a gate that exists is reused) and gives the
    /// literal that takes the place of the root. The first half of [`apply`].
    pub fn build<S: Storage>(&self, aig: &mut S) -> LocalLit {
        let prov = aig.prov(self.root);
        dec::build(aig, &self.graph, &self.leaves, false, prov)
    }
}

/// The state of the evaluations that ABC keeps in the network and the manager: the MFFC labels
/// and the marks of the cone tables. The caller owns it and passes it by `&mut`; [`evaluate`]
/// reads the network through `&S` only. A host with several threads owns one per thread.
#[derive(Default)]
pub struct Scratch {
    mffc: MffcScratch,
    marks: ConeMarks,
    considered: u32,
}

impl Scratch {
    /// A scratch with nothing labelled.
    #[must_use]
    pub fn new() -> Scratch {
        Scratch::default()
    }

    /// The roots evaluated so far (`considered` of the stats).
    #[must_use]
    pub fn considered(&self) -> u32 {
        self.considered
    }
}

/// `Abc_NodeRefactor`: the graph to put in place of `root` when its gain is taken, or `None`.
/// `params` is as [`refactor_in`] completes it (`-z` and `-M 0` agree). Reads the network only.
pub fn evaluate<S: Storage>(
    aig: &S,
    root: u32,
    params: RefactorParams,
    scratch: &mut Scratch,
) -> Option<Candidate> {
    if !aig.is_and(root) || !fanout_ok(aig, root) || dec::skips_root(aig, root) {
        return None;
    }
    scratch.considered += 1;
    let required = if params.update_level {
        aig.required_level(root)
    } else {
        i64::MAX
    };
    let ids = reconv_cut(aig, root, params.node_size_max, NODE_FANOUT_STOP)?;
    let n = u8::try_from(ids.len()).ok()?;
    let t = cone_truth_with(aig, root, &ids, &mut scratch.marks);
    let leaves: Vec<LocalLit> = ids.iter().map(|&i| LocalLit::new(i, false)).collect();
    if t.is_zero() || t.is_one() {
        // always accepted: the constant
        let saved = i64::from(scratch.mffc.label(aig, root, &[]));
        let mut graph = if t.is_zero() {
            DecGraph::const0()
        } else {
            DecGraph::const1()
        };
        graph.leaves = u32::from(n);
        return Some(Candidate {
            root,
            gain: saved,
            graph,
            leaves,
            update_level: params.update_level,
            min_saved: 0,
        });
    }
    let graph = truth_to_graph(&t)?;
    let saved = i64::from(scratch.mffc.label(aig, root, &ids));
    let added = dec::count_new(aig, &scratch.mffc, root, &graph, &leaves, saved, required)?;
    let min_saved = if params.use_zeros {
        0
    } else {
        params.min_saved
    };
    if saved - added < min_saved {
        return None;
    }
    Some(Candidate {
        root,
        gain: saved - added,
        graph,
        leaves,
        update_level: params.update_level,
        min_saved,
    })
}

/// The gain of `cand` on the network as it is now, or `None` when the root or a leaf of the cone
/// is no longer alive or the graph no longer fits. The MFFC and the pricing are measured again;
/// nothing is written to the network.
pub fn revalidate<S: Storage>(aig: &S, cand: &Candidate, scratch: &mut Scratch) -> Option<i64> {
    if !cand.alive(aig) {
        return None;
    }
    cand.price(aig, &mut scratch.mffc)
}

/// Builds the graph over its leaves and replaces the root by it (`Dec_GraphUpdateNetwork`).
pub fn apply<S: Storage>(aig: &mut S, cand: &Candidate) {
    let new = cand.build(aig);
    aig.replace(cand.root, new, cand.update_level);
}

/// `Abc_NtkRefactor` on the network in memory, as ABC runs it: the nodes are visited in the order of
/// their ids, and the result has the ids of `Abc_NtkReassignIds`.
///
/// # Errors
/// `node_size_max` outside `2..=15`.
#[cfg(any(test, feature = "testing"))]
pub fn refactor_net(
    mut aig: crate::inc::IncAig,
    params: RefactorParams,
) -> Result<(crate::inc::IncAig, RefactorStats), NetError> {
    let stats = refactor_in(&mut aig, params)?;
    Ok((aig, stats))
}

/// `Abc_NtkRefactor` on any [`Storage`], in place: the one copy of the port, run on an `IncAig` or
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
    let params = params.completed()?;
    // `Abc_AigCleanup`, the first step of the command
    aig.cleanup();
    if params.update_level {
        aig.start_reverse_levels();
    }
    let mut stats = RefactorStats::default();
    let mut scratch = Scratch::new();
    let n_ids = aig.num_ids();
    for id in 0..n_ids {
        let Some(cand) = evaluate(&*aig, id, params, &mut scratch) else {
            continue;
        };
        apply(aig, &cand);
        stats.gained += u32::try_from(cand.gain).unwrap_or(0);
        stats.refactored += 1;
    }
    aig.renumber();
    stats.considered = scratch.considered();
    Ok(stats)
}
