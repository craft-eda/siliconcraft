//! `&dc2`: the heavy rewriting of the `dar` package, a port of ABC `&dc2`.
//!
//! Source: ABC `src/base/abcc/abcRewrite.c` (`Abc_CommandAbc9Dc2`: `fUpdateLevel = 1`),
//! `src/aig/gia/giaAig.c` (`Gia_ManCompress2`, `Gia_ManToAig`, `Gia_ManFromAig`),
//! `src/base/abci/abcDar.c` (`Abc_NtkToDar`), `src/opt/dar/darScript.c` (`Dar_ManCompress2`),
//! `darCore.c` (`Dar_ManDefaultRwrParams`, `Dar_ManRewrite`), `darCut.c` (`dar_cut.rs`),
//! `darLib.c` ([`crate::dar_lib`]), `darRefact.c` (`dar_refactor.rs`) and `darBalance.c`
//! (`dar_balance.rs`), with the Aig package of `src/aig/aig` (`IncAig`,
//! `algo/aigpkg.rs`, [`crate::AigPackage`]), all of `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
//! The method is Mishchenko, Chatterjee and Brayton, "DAG-aware AIG rewriting", DAC 2006.
//!
//! What the pass does. The script is `compress2` of ABC: rewrite (without the level rule),
//! refactor, balance, rewrite, rewrite with zero gain, balance, refactor with zero gain, rewrite
//! with zero gain, balance, each step on the network written again in the order of a walk from
//! the outputs. The rewrite step visits the AND nodes in id order; the 4-input cuts of a node
//! (at most 8, kept while the network changes) are matched to the class of their function in
//! the library of subgraphs; every kept subgraph (5 for each class) is priced in the current
//! network, a node that exists counting as free unless it is in the maximum fanout-free cone
//! (MFFC) of the root, and the best gain is taken (at least 1, with zero gain at least 0). The
//! root keeps its id and takes the structure of the replacement.
//!
//! The pass is serial per job: its decisions depend on the state the previous node left, as in
//! the source, so the walk over the nodes is inherently ordered and is not split (it costs time
//! in proportion to the network it is given, which for a whole module is the module; parallel
//! work on a body waits for a host that cuts the body into independent jobs). It is sized by the
//! network; no part grows with the design beyond the walk itself. The conversions of
//! `&get -n; &dc2; &put` are four rebuilds in place in the order of a walk from the outputs
//! ([`crate::AigPackage::aig_dup_dfs`]; `&get -n` and `&put` are the begin and the commit of a
//! rebuild), because the node order is what the pass depends on.
//!
//! [`dc2_in`] is the one copy of the script, on any [`Storage`]: an `IncAig` or the session of a
//! Bit IR module ([`crate::BitNet`]). On a session a cut does not cross a region tag, a node a
//! role holds is no root and ends a cone, a root that holds a role is not replaced by a node of
//! another region, and every gate made takes the tag and origin of the root it stands for; an XOR
//! row is a leaf and is copied over the images of its operands. On an `IncAig` none of this
//! changes the result.

use crate::algo::aigmffc::AigMffc;
use crate::dar_balance::balance_in;
use crate::dar_cut::{Cuts, DarBank, SLOTS, Set};
use crate::dar_lib::{Best, Eval, Priced, Query};
use crate::dar_refactor::{RefactorParams, refactor};
use crate::dec::{may_take_over, skips_root};
use crate::network::LocalLit;
use crate::prelude::*;
use crate::storage::Storage;

/// The value standing for no limit on the level (`ABC_INFINITY`).
pub(crate) const INFINITY: i32 = 1_000_000_000;

/// The options of `&dc2`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Dc2Params {
    /// Keep the levels (`-l` toggles it; on by default).
    pub update_level: bool,
}

impl Default for Dc2Params {
    fn default() -> Dc2Params {
        Dc2Params { update_level: true }
    }
}

/// The parameters of one rewrite step (`Dar_RwrPar_t` as `Dar_ManCompress2` sets them).
#[derive(Copy, Clone, Debug)]
pub struct RwrParams {
    /// Keep the levels: a replacement may not put the root above its required level.
    pub update_level: bool,
    /// Take a gain of 0.
    pub use_zeros: bool,
}

/// How often the cut memory is considered for a restart (`% 50000` in the source).
pub const RECYCLE_EVERY: u32 = 50_000;

/// What the decision for one root is: see [`evaluate_set`].
#[derive(Clone, Debug)]
pub enum DarDecision {
    /// A cut of no leaf or of one other node: this literal replaces the root at once (no gain is
    /// priced).
    Lit(LocalLit),
    /// A subgraph of the library over a cut of 3 or 4 leaves.
    Rwr(DarRwr),
}

/// The subgraph that [`evaluate_set`] chose, with what is needed to price it again on the network
/// as it is ([`DarRwr::price`]) and to build it ([`DarRwr::build`]).
#[derive(Clone, Debug)]
pub struct DarRwr {
    query: Query,
    best: Best,
}

impl DarRwr {
    /// The gain in nodes the decision priced.
    #[must_use]
    pub fn gain(&self) -> i32 {
        self.best.gain
    }

    /// The level the root had to stay within when the decision was made.
    #[must_use]
    pub fn required(&self) -> i32 {
        self.query.required
    }

    /// The four leaves of the cut (the fourth is 0 for a 3-leaf cut).
    #[must_use]
    pub fn support(&self) -> [u32; 4] {
        self.query.leaves
    }

    /// The price of the chosen subgraph on the network as it is, under the required level
    /// `required`: `Eval::price` (the match of the leaves, the MFFC label, the numbers with the
    /// root rule, the level bound, the gain and the rule of roles). `None` when a leaf is gone or
    /// the subgraph no longer qualifies (gain below 1, or 0 with `-z`).
    pub fn price<S: Storage>(
        &self,
        aig: &S,
        eval: &mut Eval,
        mffc: &mut AigMffc,
        required: i32,
    ) -> Option<Priced> {
        let q = Query {
            required,
            ..self.query
        };
        eval.price(aig, mffc, &q, self.best.out)
    }

    /// Builds the subgraph over its leaves (hashed, so a gate that exists is reused) and gives
    /// the literal that takes the place of the root, with the phase of the root.
    pub fn build<S: Storage>(&self, aig: &mut S, eval: &mut Eval) -> LocalLit {
        let root = self.query.root;
        let prov = aig.prov(root);
        let new = eval.build_best(aig, &self.best, prov);
        new.not_if(aig.phase_real(new) != aig.phase_real(LocalLit::new(root, false)))
    }
}

/// The level a root may not exceed: its required level when the reverse levels are kept.
pub fn required_now<S: Storage>(aig: &S, root: u32) -> i32 {
    if aig.has_reverse_levels() {
        i32::try_from(aig.required_level(root)).unwrap_or(INFINITY)
    } else {
        INFINITY
    }
}

/// The decision of `Dar_ManRewrite` for the root `root` over its cut set `set`: the one copy,
/// called by the serial loop (the set made at the visit) and by the driver host (the set of the
/// bank). Reads the network only. `None` when the root is no root (not an AND, or skipped by
/// [`skips_root`]), the set is missing, or nothing qualifies.
pub fn evaluate_set<S: Storage>(
    aig: &S,
    root: u32,
    p: RwrParams,
    set: Option<&Set>,
    eval: &mut Eval,
    mffc: &mut AigMffc,
) -> Option<DarDecision> {
    if !aig.is_and(root) || skips_root(aig, root) {
        return None;
    }
    let set = set?;
    // a cut that is a constant or a single other node replaces the node at once
    let hit = set.iter().take(SLOTS).find(|c| {
        c.used
            && (c.n == 0
                || (c.n == 1
                    && c.leaves[0] != root
                    && aig.is_live(c.leaves[0])
                    && may_take_over(aig, root, c.leaves[0])))
    });
    if let Some(c) = hit {
        let new = if c.n == 0 {
            LocalLit::FALSE.not_if(c.truth != 0)
        } else {
            LocalLit::new(c.leaves[0], c.truth == 0x5555)
        };
        return Some(DarDecision::Lit(new));
    }
    let required = required_now(aig, root);
    let mut best = Best::new(0);
    let mut chosen: Option<Query> = None;
    for cut in set {
        if !cut.used || cut.n < 3 {
            continue;
        }
        let mut leaves = [0u32; 4];
        leaves[..usize::from(cut.n)].copy_from_slice(&cut.leaves[..usize::from(cut.n)]);
        let q = Query {
            root,
            leaves,
            truth: cut.truth,
            required,
            use_zeros: p.use_zeros,
        };
        let before = (best.gain, best.level);
        eval.eval(aig, mffc, &q, &mut best);
        if (best.gain, best.level) != before {
            chosen = Some(q);
        }
    }
    let min_saved = i32::from(!p.use_zeros);
    if best.gain < min_saved {
        return None;
    }
    chosen.map(|query| DarDecision::Rwr(DarRwr { query, best }))
}

/// [`evaluate_set`] over the sets of a [`DarBank`].
pub fn evaluate_in<S: Storage>(
    aig: &S,
    root: u32,
    p: RwrParams,
    bank: &DarBank,
    eval: &mut Eval,
    mffc: &mut AigMffc,
) -> Option<DarDecision> {
    evaluate_set(aig, root, p, bank.get(root), eval, mffc)
}

/// The visit of a root by the serial loop before its decision: counts it, restarts the cut memory
/// when the rule of the source says so (`Counter % recycle_every == 0` and a small cone), and
/// makes the set of the root from the references now.
pub(crate) fn visit<S: Storage>(
    cuts: &mut Cuts,
    aig: &S,
    cur: u32,
    counter: &mut u32,
    recycle_every: u32,
) {
    *counter += 1;
    if counter.is_multiple_of(recycle_every) && aig.aig_dag_size(cur) < cuts.nodes.len() / 100 {
        cuts.restart(aig);
    }
    cuts.clear(cur);
    cuts.compute_rec(aig, cur);
}

/// [`visit`] for the test-only lazy sets of the driver host.
#[cfg(any(test, feature = "testing"))]
pub fn visit_lazy<S: Storage>(
    cuts: &mut Cuts,
    aig: &S,
    cur: u32,
    counter: &mut u32,
    recycle_every: u32,
) {
    visit(cuts, aig, cur, counter, recycle_every);
}

macro_rules! serial_opts {
    ($vis:vis) => {
        /// The test-only choices of the serial loop, one for each departure of the driver host.
        #[derive(Copy, Clone, Debug)]
        $vis struct SerialOpts {
            /// Replace with the session `replace` (the root dies, the cascade merges at once)
            /// and not `Aig_ObjReplace`.
            $vis session_replace: bool,
            /// Visit the first gate made in the step (`id == nNodesOld`, `darCore.c:126`).
            $vis visit_first_new: bool,
            /// The period of the restart rule.
            $vis recycle_every: u32,
        }
    };
}
#[cfg(any(test, feature = "testing"))]
serial_opts!(pub);
#[cfg(not(any(test, feature = "testing")))]
serial_opts!(pub(crate));

impl Default for SerialOpts {
    fn default() -> SerialOpts {
        SerialOpts {
            session_replace: false,
            visit_first_new: true,
            recycle_every: RECYCLE_EVERY,
        }
    }
}

/// `Dar_ManRewrite`: one pass over the nodes.
fn rewrite<S: Storage>(aig: &mut S, p: RwrParams, eval: &mut Eval, o: SerialOpts) {
    aig.aig_cleanup();
    if p.update_level {
        aig.start_reverse_levels();
    }
    let mut cuts = Cuts::default();
    let mut mffc = AigMffc::new();
    let n_old = aig.num_ids();
    let mut counter = 0u32;
    let mut id = 0;
    while id < aig.num_ids() {
        let cur = id;
        id += 1;
        if !aig.is_and(cur) || skips_root(&*aig, cur) {
            continue;
        }
        if cur > n_old || (cur == n_old && !o.visit_first_new) {
            break;
        }
        visit(&mut cuts, &*aig, cur, &mut counter, o.recycle_every);
        let Some(d) = evaluate_set(&*aig, cur, p, cuts.get(cur), eval, &mut mffc) else {
            continue;
        };
        cuts.clear(cur);
        let new = match d {
            DarDecision::Lit(l) => l,
            DarDecision::Rwr(c) => c.build(aig, eval),
        };
        if o.session_replace {
            if aig.num_fanouts(cur) == 0 {
                aig.delete_node(cur);
            } else {
                aig.replace(cur, new, true);
            }
        } else {
            aig.aig_replace(cur, new, p.update_level);
        }
    }
    if p.update_level {
        aig.stop_reverse_levels();
    }
}

/// `Dar_ManCompress2`: the script on a network in the order of a walk from the outputs.
fn compress2<S: Storage>(a: &mut S, update_level: bool) {
    let mut eval = Eval::new();
    let mut step = |a: &mut S, level: bool, zeros: bool| {
        rewrite(
            a,
            RwrParams {
                update_level: level,
                use_zeros: zeros,
            },
            &mut eval,
            SerialOpts::default(),
        );
        a.aig_dup_dfs();
    };
    let refac = |a: &mut S, zeros: bool| {
        refactor(
            a,
            RefactorParams {
                update_level,
                use_zeros: zeros,
            },
            SerialOpts::default(),
        );
        a.aig_dup_dfs();
    };
    a.aig_dup_dfs();
    step(a, false, false);
    refac(a, false);
    balance_in(a, update_level);
    step(a, update_level, false);
    step(a, update_level, true);
    balance_in(a, update_level);
    refac(a, true);
    step(a, update_level, true);
    balance_in(a, update_level);
}

/// One of the steps of `Dar_ManCompress2` on the network as it is, the way the script runs it
/// (the level rule as given, no `Abc_NtkToDar` copy before it): `Dar_ManRewrite`,
/// `Dar_ManRefactor` or `Dar_ManBalance`, each followed by the copy in the order of a walk from the
/// outputs that the script makes after it, except the balance (it makes the new network). The
/// session labels `Dar_ManRewrite [-z]`, `Dar_ManRefactor [-z]` and `Dar_ManBalance` name these
/// steps; they are not ABC commands. A balance on its own first deletes what nothing reads, so
/// the counts of readers are those of the live network (in the script nothing is unread there).
#[cfg(any(test, feature = "testing"))]
pub fn dar_step_in<S: Storage>(a: &mut S, step: DarStep, update_level: bool, use_zeros: bool) {
    match step {
        DarStep::Rewrite => {
            rewrite(
                a,
                RwrParams {
                    update_level,
                    use_zeros,
                },
                &mut Eval::new(),
                SerialOpts::default(),
            );
            a.aig_dup_dfs();
        }
        DarStep::Refactor => {
            refactor(
                a,
                RefactorParams {
                    update_level,
                    use_zeros,
                },
                SerialOpts::default(),
            );
            a.aig_dup_dfs();
        }
        DarStep::Balance => {
            a.aig_cleanup();
            balance_in(a, update_level);
        }
    }
}

/// A step of `Dar_ManCompress2`, run alone by [`dar_step_in`].
#[cfg(any(test, feature = "testing"))]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DarStep {
    /// `Dar_ManRewrite`.
    Rewrite,
    /// `Dar_ManRefactor`.
    Refactor,
    /// `Dar_ManBalance`.
    Balance,
}

/// `&get -n; &dc2; &put` (`Gia_ManCompress2`) on the network of `s` in place: heavy rewriting of
/// an AIG. `&get -n` and `&put` are the begin and the commit of a rebuild: the network is copied
/// three times in the order of a walk from the outputs before the script (`Abc_NtkToDar`,
/// `Gia_ManFromAig`, `Gia_ManToAig`; the script makes the fourth copy) and the script ends with a balance that makes the network
/// `&put` writes. On a session the caller commits.
pub fn dc2_in<S: Storage>(s: &mut S, params: Dc2Params) {
    s.aig_dup_dfs();
    s.aig_dup_dfs();
    s.aig_dup_dfs();
    compress2(s, params.update_level);
}

/// The rewrite step of [`dar_step_in`] with the test-only choices `o` of the serial loop, followed
/// by the copy in the order of a walk from the outputs.
#[cfg(any(test, feature = "testing"))]
pub fn dar_rewrite_with<S: Storage>(a: &mut S, p: RwrParams, o: SerialOpts) {
    rewrite(a, p, &mut Eval::new(), o);
    a.aig_dup_dfs();
}

/// The refactor step of [`dar_step_in`] with the test-only choices `o` of the serial loop (the
/// session `replace` and the visit of the first new gate; the period of the restart is for the
/// rewrite step only), followed by the copy in the order of a walk from the outputs.
#[cfg(any(test, feature = "testing"))]
pub fn dar_refactor_with<S: Storage>(a: &mut S, p: RefactorParams, o: SerialOpts) {
    refactor(a, p, o);
    a.aig_dup_dfs();
}
