//! The refactoring of the `dar` package (the second step of `&dc2`): the cone of the maximum
//! fanout-free cone of a node, collapsed, covered and factored, in both polarities.
//!
//! Source: ABC `src/opt/dar/darRefact.c` (`Dar_ManDefaultRefParams`, `Dar_ManRefactor`,
//! `Dar_ManRefactorTryCuts`, `Dar_RefactTryGraph`, `Dar_RefactBuildGraph`), `src/aig/aig/aigMffc.c`
//! (`Aig_NodeMffcSupp`, `Aig_NodeMffcLabelCut`), `aigWin.c` (`Aig_ManFindCut`, here
//! [`crate::cut::reconv_cut`], the same procedure), `aigDfs.c` (`Aig_ObjCollectCut`),
//! `aigTruth.c` (`Aig_ManCutTruth`), `src/bool/kit/kitIsop.c`, `kitFactor.c` and `kitGraph.c`
//! (here [`crate::isop`] and [`crate::factor`]), `berkeley-abc/abc` at
//! `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
//!
//! What the pass does. Each AND node, in id order and once, is looked at when the cone it frees
//! (its MFFC, not looking more than 10 levels below it) has at least 2 nodes. The leaves of that
//! cone are the cut; a cut of more than 12 leaves is replaced by a reconvergence-driven cut of
//! 12. The function of the cone is covered (the function and its complement) and each cover is
//! factored into a graph; each graph is priced in the network like a rewriting subgraph; the
//! best gain wins, a shallower graph breaking a tie. A constant cone is replaced at once. The
//! root is replaced when the gain is at least 1 (with zero gain at least 0).
//!
//! The decision ([`evaluate`], [`price`], [`build`]) reads the network only and is the one copy: the serial
//! loop (`refactor`) and the driver host of the Bit target (`sc_synth::rewrite::DarRefactorGen`) call it. The
//! host prices a decision again at its splice with [`price`] on the session as it is: the window is made
//! again by the same mark rule, the level limit is the required level now, and the price refuses
//! a window whose support an earlier edit changed.
//!
//! Not ported: the extension of cuts (`fExtend`, off in `&dc2`) and the bi-decomposition manager
//! (not used).

use crate::algo::aigmffc::AigMffc;
use crate::dar::{SerialOpts, required_now};
use crate::dec::{self, DecShape};
use crate::factor::{DecGraph, factor};
use crate::isop::isop;
use crate::network::LocalLit;
use crate::prelude::*;
use crate::refactor::cone_truth;
use crate::storage::Storage;

/// The smallest MFFC that is refactored (`nMffcMin`).
const MFFC_MIN: u32 = 2;
/// The most leaves of a cut (`nLeafMax`).
const LEAF_MAX: usize = 12;
/// The levels below the node the MFFC is followed (`Abc_MaxInt( 0, Aig_ObjLevel(pObj) - 10 )`).
const LEVELS_BELOW: u32 = 10;
/// The fanout limit of the reconvergence-driven cut.
const FANOUT_LIMIT: usize = 50;

/// The options of one refactoring step (`Dar_RefPar_t` as `Dar_ManCompress2` sets them).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RefactorParams {
    /// Keep the levels: a replacement may not put the root above its required level.
    pub update_level: bool,
    /// Take a gain of 0.
    pub use_zeros: bool,
}

struct Best {
    gain: i64,
    graph: Option<DecGraph>,
    /// The level of the root of the graph in the network (`Kit_GraphRootLevel`).
    level: i64,
}

/// What a graph is priced against (`nNodesSaved`, its bound and the level limit).
#[derive(Copy, Clone)]
struct Pricing {
    saved: i64,
    node_max: i64,
    level_max: i64,
}

impl Pricing {
    fn new(saved: u32, required: i64, use_zeros: bool) -> Pricing {
        Pricing {
            saved: i64::from(saved),
            node_max: i64::from(saved) - i64::from(!use_zeros),
            level_max: required,
        }
    }
}

/// The scratch of the decisions of one thread: the labels of the MFFC walk that the pricing of a
/// graph reads. It is as large as the largest cone (and support) walked, nothing in it is the
/// size of the network, and the network is only read, so threads with a scratch each may decide
/// different roots of one network at once.
#[derive(Clone, Debug, Default)]
pub struct Scratch {
    mffc: AigMffc,
}

impl Scratch {
    /// A scratch with nothing labelled.
    #[must_use]
    pub fn new() -> Scratch {
        Scratch::default()
    }
}

/// Which walk marked the nodes that a replacement frees.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Marks {
    /// `Aig_NodeMffcSupp`, not looking below the level of the root less 10: the cone and the
    /// support it visited (a window of 12 leaves or fewer).
    Supp,
    /// `Aig_NodeMffcLabelCut` above the cut: the cone only (the window of more than 12 leaves,
    /// replaced by a reconvergence-driven cut).
    Cone,
}

/// The decision for one root: the window, the graph and what it gains.
#[derive(Clone, Debug)]
pub struct Decision {
    /// The leaves of the cut.
    pub cut: Vec<u32>,
    /// The rule of the marks.
    pub marks: Marks,
    /// The factored graph over the cut.
    pub graph: DecGraph,
    /// The nodes gained.
    pub gain: i64,
    /// The level of the root of the graph in the network.
    pub level: i64,
    /// The level the root had to stay within when the decision was made.
    pub required: i64,
    /// The options the decision was made with.
    pub params: RefactorParams,
}

impl Decision {
    /// The nodes the replacement reads: the leaves of the cut (none for a constant).
    #[must_use]
    pub fn support(&self) -> Vec<u32> {
        if self.is_const() {
            Vec::new()
        } else {
            self.cut.clone()
        }
    }

    /// Whether the cone is a constant: the replacement reads no leaf and frees the whole MFFC.
    #[must_use]
    pub fn is_const(&self) -> bool {
        self.graph.is_const()
    }

    /// Whether a gain of `gain` nodes is taken: the constant always, else above 0, or 0 with `-z`
    /// (`Dar_ManRefactorTryCuts`). The one rule, for the decision and for pricing it again.
    #[must_use]
    pub fn accepts(&self, gain: i64) -> bool {
        self.is_const() || gain > 0 || (gain == 0 && self.params.use_zeros)
    }

    /// The nodes of the cone between the root and the leaves of the cut, root included.
    #[must_use]
    pub fn cone<S: Storage>(&self, aig: &S, root: u32) -> Vec<u32> {
        crate::window::cone_between(aig, root, &self.cut)
    }
}

/// What a graph is priced on: the network, the marks of the window, the root, its leaves and the
/// bounds.
struct Window<'a, S> {
    aig: &'a S,
    mffc: &'a AigMffc,
    root: u32,
    leaves: &'a [LocalLit],
    q: Pricing,
}

impl<S: Storage> Window<'_, S> {
    /// The gain of a graph and the level of its root: the nodes it adds over the leaves, on the
    /// marks of the window (`Dar_RefactTryGraph`). The one price of a graph, for the choice of a
    /// decision and for pricing it again.
    fn price(&self, graph: &DecGraph) -> Option<(i64, i64)> {
        let q = self.q;
        let (added, level) = dec::count_new_level(
            self.aig,
            self.mffc,
            self.root,
            graph,
            self.leaves,
            q.node_max,
            q.level_max,
        )?;
        Some((q.saved - added, level))
    }

    /// The factored form of a cover of `t` in one polarity, priced; keeps it in `best` when it
    /// wins.
    fn try_polarity(&self, t: &crate::tt::Tt, complemented: bool, best: &mut Best) {
        let Some(cover) = isop(t, false) else {
            return;
        };
        let n = u8::try_from(self.leaves.len()).unwrap_or(u8::MAX);
        let graph = factor(&cover.cubes, complemented, n);
        let Some((gain, level)) = self.price(&graph) else {
            return;
        };
        let wins =
            best.gain < gain || (best.gain == gain && (graph.is_const() || level < best.level));
        if wins {
            best.gain = gain;
            best.level = level;
            best.graph = Some(graph);
        }
    }
}

/// `Dar_ManRefactorTryCuts` for the one cut: the best graph and its gain.
fn try_cut<S: Storage>(
    aig: &S,
    root: u32,
    cut: &[u32],
    saved: u32,
    required: i64,
    use_zeros: bool,
    sc: &mut Scratch,
) -> Best {
    let leaves: Vec<LocalLit> = cut.iter().map(|&i| LocalLit::new(i, false)).collect();
    let t = cone_truth(aig, root, cut);
    let mut best = Best {
        gain: -1,
        graph: None,
        level: 0,
    };
    if t.is_zero() || t.is_one() {
        let (size, _) = sc.mffc.supp(aig, root, 0);
        let mut g = if t.is_zero() {
            DecGraph::const0()
        } else {
            DecGraph::const1()
        };
        g.leaves = u32::try_from(cut.len()).unwrap_or(0);
        best.gain = i64::from(size);
        best.graph = Some(g);
        return best;
    }
    let w = Window {
        aig,
        mffc: &sc.mffc,
        root,
        leaves: &leaves,
        q: Pricing::new(saved, required, use_zeros),
    };
    w.try_polarity(&t, false, &mut best);
    w.try_polarity(&!t.clone(), true, &mut best);
    best
}

/// The level the root may not exceed: its required level, or no limit.
#[must_use]
pub fn required_of<S: Storage>(aig: &S, root: u32) -> i64 {
    i64::from(required_now(aig, root))
}

/// The decision of `Dar_ManRefactor` for one root, reading the network only: the window (the
/// MFFC and its support, or a reconvergence-driven cut), the graphs of both polarities and the
/// best of them. `None` when the root is not refactored (a cone of under 2 nodes, no cut, no
/// graph, or a gain that does not qualify).
pub fn evaluate<S: Storage>(
    aig: &S,
    root: u32,
    p: RefactorParams,
    sc: &mut Scratch,
) -> Option<Decision> {
    if !aig.is_and(root) || dec::skips_root(aig, root) {
        return None;
    }
    let level_min = aig.level(root).saturating_sub(LEVELS_BELOW);
    let (mut saved, mut cut) = sc.mffc.supp(aig, root, level_min);
    if saved < MFFC_MIN {
        return None;
    }
    let mut marks = Marks::Supp;
    if cut.len() > LEAF_MAX {
        cut = crate::cut::reconv_cut(aig, root, LEAF_MAX, FANOUT_LIMIT)?;
        saved = sc.mffc.label(aig, root, &cut);
        marks = Marks::Cone;
    } else if aig.aux().faults.dar_refactor_marks_mffc_only {
        sc.mffc.label(aig, root, &cut);
    }
    if cut.is_empty() {
        return None;
    }
    let required = required_of(aig, root);
    let best = try_cut(aig, root, &cut, saved, required, p.use_zeros, sc);
    let graph = best.graph?;
    let d = Decision {
        cut,
        marks,
        graph,
        gain: best.gain,
        level: best.level,
        required,
        params: p,
    };
    d.accepts(d.gain).then_some(d)
}

/// The gain and the level of the root of `d` priced again on the network as it is: the window is
/// made again as `evaluate` makes it (the level limit from the level of the root now, the walk of
/// the support), the marks by the same rule as the decision, then the price of its graph under
/// the bound of the decision and the level limit `required` (the required level of the root now,
/// [`required_of`], at a splice). `None` when the window is no longer the one of
/// the decision (the support is not its cut, or the rule would be the other one) or the graph no
/// longer fits: an earlier edit that freed a leaf of the cut makes the walk go below it, and the
/// graph that reads the leaf would be counted as freed.
pub fn price<S: Storage>(
    aig: &S,
    root: u32,
    d: &Decision,
    required: i64,
    sc: &mut Scratch,
) -> Option<(i64, i64)> {
    if d.graph.is_const() {
        return Some((i64::from(sc.mffc.supp(aig, root, 0).0), 0));
    }
    let level_min = aig.level(root).saturating_sub(LEVELS_BELOW);
    let (size, supp) = sc.mffc.supp(aig, root, level_min);
    let rule = if supp.len() > LEAF_MAX {
        Marks::Cone
    } else {
        Marks::Supp
    };
    if size < MFFC_MIN || rule != d.marks || (rule == Marks::Supp && supp != d.cut) {
        return None;
    }
    let saved = match d.marks {
        // the marks of the walk are in the scratch
        Marks::Supp => size,
        Marks::Cone => sc.mffc.label(aig, root, &d.cut),
    };
    if aig.aux().faults.dar_refactor_marks_mffc_only && d.marks == Marks::Supp {
        sc.mffc.label(aig, root, &d.cut);
    }
    let leaves: Vec<LocalLit> = d.cut.iter().map(|&i| LocalLit::new(i, false)).collect();
    Window {
        aig,
        mffc: &sc.mffc,
        root,
        leaves: &leaves,
        q: Pricing::new(saved, required, d.params.use_zeros),
    }
    .price(&d.graph)
}

/// Builds the graph of `d` over its leaves (hashed, so a gate that exists is reused) and gives the
/// literal that takes the place of `root`.
pub fn build<S: Storage>(aig: &mut S, root: u32, d: &Decision) -> LocalLit {
    let leaves: Vec<LocalLit> = d.cut.iter().map(|&i| LocalLit::new(i, false)).collect();
    let prov = aig.prov(root);
    dec::build(aig, &d.graph, &leaves, false, prov)
}

/// `Dar_ManRefactor`: one pass over the nodes.
pub(crate) fn refactor<S: Storage>(aig: &mut S, p: RefactorParams, o: SerialOpts) {
    aig.aig_cleanup();
    if p.update_level {
        aig.start_reverse_levels();
    }
    let mut sc = Scratch::default();
    let n_old = aig.num_ids();
    let mut id = 0;
    while id < aig.num_ids() {
        let cur = id;
        id += 1;
        if !aig.is_and(cur) || dec::skips_root(&*aig, cur) {
            continue;
        }
        if cur > n_old || (cur == n_old && !o.visit_first_new) {
            break;
        }
        refactor_node(aig, cur, p, o, &mut sc);
    }
    if p.update_level {
        aig.stop_reverse_levels();
    }
    aig.aig_cleanup();
}

fn refactor_node<S: Storage>(
    aig: &mut S,
    cur: u32,
    p: RefactorParams,
    o: SerialOpts,
    sc: &mut Scratch,
) {
    let Some(d) = evaluate(&*aig, cur, p, sc) else {
        return;
    };
    debug_assert_eq!(
        price(&*aig, cur, &d, d.required, sc),
        Some((d.gain, d.level)),
        "a decision priced again on the network it was made on"
    );
    let new = build(aig, cur, &d);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inc::IncAig;

    const PARAMS: RefactorParams = RefactorParams {
        update_level: false,
        use_zeros: false,
    };

    /// `x = L & c`, `z = L & d`, `r = x & z` (the cone of `r` is `L & c & d`, one gate less than
    /// it is), and `L = a & b` also read by `y = L & e`: `L` is a leaf of the window of `r`.
    fn net() -> (IncAig, u32, u32, LocalLit, LocalLit) {
        let mut g = IncAig::new(5);
        let [a, b, c, d, e] = [0, 1, 2, 3, 4].map(|i| g.input(i));
        let l = g.and(a, b);
        let x = g.and(l, c);
        let z = g.and(l, d);
        let r = g.and(x, z);
        let y = g.and(l, e);
        g.add_output(r);
        g.add_output(y);
        (g, r.node(), l.node(), y, e)
    }

    #[test]
    fn a_decision_priced_again_on_the_same_network_gives_its_gain() {
        let (g, r, l, _, _) = net();
        let mut sc = Scratch::default();
        let d = evaluate(&g, r, PARAMS, &mut sc).expect("a decision");
        assert!(d.cut.contains(&l), "{:?}", d.cut);
        assert_eq!(d.marks, Marks::Supp);
        assert_eq!(d.gain, 1);
        assert_eq!(
            price(&g, r, &d, d.required, &mut sc),
            Some((d.gain, d.level))
        );
    }

    #[test]
    fn a_decision_whose_leaf_an_earlier_edit_freed_is_not_priced() {
        let (mut g, r, l, y, e) = net();
        let mut sc = Scratch::default();
        let d = evaluate(&g, r, PARAMS, &mut sc).expect("a decision");
        assert!(d.cut.contains(&l));
        // the other reader of the leaf goes: the walk now passes below the leaf
        g.aig_replace(y.node(), e, false);
        assert_eq!(g.fanouts(l).len(), 2);
        let (_, supp) = sc.mffc.supp(&g, r, 0);
        assert_ne!(supp, d.cut, "the support moved below the leaf");
        assert_eq!(price(&g, r, &d, d.required, &mut sc), None);
    }
}
