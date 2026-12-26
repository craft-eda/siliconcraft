//! Delay-driven cofactoring of a root on one late signal (the generalised select transform).
//!
//! A late signal `x` that enters the cone of a root `f` deep keeps every gate between them above
//! it. Cofactoring moves it to the top: `f = x ? f|x=1 : f|x=0`, both cofactors are built from
//! the other signals and one select at the root reads `x`. The late signal is then two gates
//! below the root, whatever the depth at which it entered.
//!
//! Sources: Berman, Hathaway et al., "Efficient techniques for timing
//! correction", ISCAS 1990 (`berman90` in `docs/references.toml`): the generalised select
//! transform. Mishchenko, Brayton and Jang, "Global delay optimization using structural choices",
//! FPGA 2010 (`mishchenko10`): the window between a critical leaf and its root, the cofactors
//! with constants propagated, the select at the top; its open implementation is the command
//! `speedup` of ABC (`Abc_NtkSpeedup`, `Abc_NtkSpeedupNode`, `src/base/abci/abcSpeedup.c`,
//! repository `berkeley-abc/abc`, commit `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`).
//!
//! For each root (an output slot the caller names), in the order given:
//! 1. Candidates: the nodes on the critical paths below the root (a fanin whose level is one
//!    below its reader), breadth first, at most `depth` levels below the root and at most
//!    `candidates` of them ([`CofactorParams`]). A candidate is an internal node or an input.
//! 2. The window of a candidate `x`: the AND gates on a path from `x` to the root (the gates
//!    above `x` that read it or a gate of the window). A window of more than `window` gates is
//!    skipped. A frozen gate and a gate of another region tag are not in a window; a path through it keeps `x` below it, which
//!    keeps the function (the select at `x = 1` reads the rest of the cone at `x = 1` too).
//! 3. The two cofactors: the window copied with `x` the constant 1, then 0, by hashed
//!    construction (constants fold, a gate that exists is shared), each AND supergate of the
//!    copy built as the balancing of [`crate::balance`] builds it (the two earliest leaves
//!    first, `crate::balance::Run`). The gates of the window that a gate outside it reads
//!    stay; the copies are duplication, counted in [`CofactorStats::nodes_added`].
//! 4. The select `x ? c1 : c0`, folded: equal cofactors give the cofactor, complement cofactors
//!    an XOR (as three ANDs), a constant cofactor an AND or an OR.
//! 5. The candidate whose select has the lowest level wins (ties: fewer new gates, then the
//!    lower node id). It replaces the root ([`Edit::replace`], levels updated) only when its
//!    level is strictly below the level of the root: the gain is measured on the built form.
//!    The gates made and not used are deleted.
//!
//! Departures, each stated:
//! - Unit delay: a level is one gate, the arrival of an input is its level
//!   ([`AigOps::set_level`]), as in the balancing passes. The source reads the delays of a
//!   LUT library.
//! - One critical signal at a time, and the window is every path from it to the root, not two
//!   levels of fanins; several late signals of one root take several calls (the netlist pass
//!   runs rounds).
//! - The source adds the select as a structural choice and leaves it to the mapper; here the
//!   select replaces the root when it is at a lower level, and the caller's cover and timer
//!   judge it.
//!
//! Cost and parallelism: serial over the roots of one call, because each root reads the levels
//! the replacements below it left. The caller runs one call per region of a design, in parallel;
//! the network of a call is the scratch network of one region. Per root: one walk of the critical
//! cone (at most `candidates` candidates), the cone of the root down to `depth` levels, and for
//! each candidate one window and two copies of it; the copy walks keep arrays of the size of the
//! network of the call (the region).

use crate::algo::{AigOps, Edit, is_pinned};
use crate::balance::{BalanceParams, NO_IMAGE, Rebuild, Run};
use crate::net::Gate;
use crate::network::{LocalLit, Network};
use crate::storage::{Prov, Storage};

/// The candidates tried for one root by the case runs of this crate: the critical cone of a deep
/// root holds many nodes, and each candidate costs two copies of its window. The pass
/// `late_cofactor` gives its own bound (`logic_opt.late_cofactor_candidates`).
pub const CANDIDATES: usize = 32;

/// The most gates of the cone below a root that the windows are cut from, in multiples of the
/// window bound. A cone cut there only shortens windows: a gate left out keeps reading `x`, which
/// keeps the function.
pub(crate) const CONE_FACTOR: usize = 8;

/// The parameters of [`cofactor_in`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CofactorParams {
    /// The most levels between the root and a candidate.
    pub depth: u32,
    /// The most gates of a window.
    pub window: usize,
    /// The most candidates tried for one root.
    pub candidates: usize,
}

/// What [`cofactor_in`] did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CofactorStats {
    /// Roots looked at (an AND gate that is not frozen).
    pub tried: u32,
    /// Roots replaced by a select.
    pub replaced: u32,
    /// Roots whose best select was not at a lower level.
    pub no_gain: u32,
    /// Windows skipped for their size.
    pub over_window: u32,
    /// The gates of the selects that replaced a root (made, not found).
    pub nodes_added: u32,
    /// The late signal (a node id) of the select of the last root replaced, none when no root
    /// was replaced. A caller that counts the readers of a select signal reads it.
    pub signal: Option<u32>,
}

/// The switches of the tests, read once.
#[derive(Copy, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each rule is its own independent switch of the tests"
)]
struct Rules {
    polarity: bool,
    gain: bool,
    bound: bool,
    best: bool,
}

impl Rules {
    fn of<S: Storage>(s: &S) -> Rules {
        let f = &s.aux().faults;
        Rules {
            polarity: !f.cofactor_polarity_swapped,
            gain: !f.cofactor_no_gain,
            bound: !f.cofactor_window_unbounded,
            best: !f.cofactor_earliest,
        }
    }
}

/// Whether `n` is a gate a window of a root in region tag `tag` may hold: an AND gate of that
/// tag that is not frozen (a window never crosses a region, as the balancing passes have it).
pub(crate) fn rebuildable<S: Storage>(s: &S, n: u32, tag: u32) -> bool {
    s.and_fanins(n).is_some() && !s.frozen(n) && s.cut_tag(n) == tag
}

/// Settles the level of every gate that `roots` (node ids) read from the levels the inputs
/// have now ([`AigOps::set_level`]): one walk, fanins first, over the AND and XOR gates, each
/// gate one above its latest fanin. A caller that set the input levels of an open session
/// calls it before it reads the level of a gate; the session computed those levels with
/// every input at 0. Cost: the gates the roots read, and one flag for each node.
pub fn settle_levels<S: Storage>(s: &mut S, roots: &[u32]) {
    settle_arrivals(s, roots, |_| None, false);
}

/// [`settle_levels`] with arrivals: a node (gate or input) for which `fixed` gives a level
/// takes that level, a gate without one is one above its latest fanin (with `unfixed_at_zero`,
/// a fault of the tests, at 0), and an input without one keeps its level. Every node below the
/// roots is walked, also below a node with a fixed level, so the levels a window reads below it
/// are settled too. Cost: the nodes the roots read, and one flag for each node.
pub fn settle_arrivals<S: Storage>(
    s: &mut S,
    roots: &[u32],
    fixed: impl Fn(u32) -> Option<u32>,
    unfixed_at_zero: bool,
) {
    let mut done = vec![false; s.num_ids() as usize];
    let mut stack: Vec<(u32, bool)> = roots.iter().map(|&r| (r, false)).collect();
    while let Some((v, expanded)) = stack.pop() {
        if done[v as usize] {
            continue;
        }
        let Some(g) = s.gate_of(v) else {
            if let Some(level) = fixed(v) {
                s.set_level(v, level);
            }
            done[v as usize] = true;
            continue;
        };
        if expanded {
            let level = match fixed(v) {
                Some(level) => level,
                None if unfixed_at_zero => 0,
                None => {
                    1 + g
                        .fanins
                        .iter()
                        .map(|f| s.level(f.node()))
                        .max()
                        .unwrap_or(0)
                }
            };
            s.set_level(v, level);
            done[v as usize] = true;
        } else {
            stack.push((v, true));
            for f in g.fanins {
                if !done[f.node() as usize] {
                    stack.push((f.node(), false));
                }
            }
        }
    }
}

/// The candidates of root `v`: the nodes on its critical paths, breadth first, fanin 0 first, at
/// most `depth` levels below it, at most `candidates` of them.
fn candidates<S: Storage>(s: &S, v: u32, depth: u32, cap: usize) -> Vec<u32> {
    let top = s.level(v);
    let tag = s.cut_tag(v);
    let mut seen: Vec<u32> = vec![v];
    let mut out: Vec<u32> = Vec::new();
    let mut at = 0;
    while at < seen.len() && out.len() < cap {
        let u = seen[at];
        at += 1;
        if u != v && !rebuildable(s, u, tag) {
            continue;
        }
        let Some(f) = s.and_fanins(u) else {
            continue;
        };
        for c in f.map(LocalLit::node) {
            let critical = s.level(c).saturating_add(1) == s.level(u);
            if c == 0 || !critical || top - s.level(c) > depth || seen.contains(&c) {
                continue;
            }
            seen.push(c);
            out.push(c);
            if out.len() == cap {
                break;
            }
        }
    }
    out
}

/// The gates below root `v` that a window may hold, in increasing (level, id): rebuildable gates
/// above level `level(v) - depth`, at most `cap` of them.
fn cone_of<S: Storage>(s: &S, v: u32, depth: u32, cap: usize) -> Vec<u32> {
    let floor = s.level(v).saturating_sub(depth);
    let tag = s.cut_tag(v);
    let mut cone = vec![v];
    let mut at = 0;
    while at < cone.len() {
        let u = cone[at];
        at += 1;
        let Some(f) = s.and_fanins(u) else {
            continue;
        };
        for c in f.map(LocalLit::node) {
            if cone.len() >= cap {
                break;
            }
            if s.level(c) > floor && rebuildable(s, c, tag) && !cone.contains(&c) {
                cone.push(c);
            }
        }
    }
    cone.sort_unstable_by_key(|&u| (s.level(u), u));
    cone
}

/// The window of candidate `x` in `cone` (sorted by level): the gates of the cone that read `x`
/// or a gate of the window, ascending by id.
fn window_of<S: Storage>(s: &S, cone: &[u32], x: u32) -> Vec<u32> {
    let mut w: Vec<u32> = Vec::new();
    for &u in cone {
        if u == x {
            continue;
        }
        let Some(f) = s.and_fanins(u) else {
            continue;
        };
        if f.iter()
            .any(|l| l.node() == x || w.binary_search(&l.node()).is_ok())
        {
            let at = w.binary_search(&u).unwrap_or_else(|i| i);
            w.insert(at, u);
        }
    }
    w
}

/// The network a cofactor copy reads: the gates of the window are gates, every other node is a
/// leaf that stays as it is. The copy is made in the same network, above the old nodes.
struct Copy<'a, S: Storage> {
    s: &'a mut S,
    window: &'a [u32],
    nodes: u32,
}

impl<S: Storage> Rebuild for Copy<'_, S> {
    fn num_inputs(&self) -> u32 {
        Network::num_inputs(self.s)
    }
    fn input_node(&self, i: u32) -> u32 {
        Storage::input_node(self.s, i)
    }
    fn input_lit(&self, i: u32) -> LocalLit {
        self.s.input(i)
    }
    fn num_nodes(&self) -> usize {
        self.nodes as usize
    }
    fn gate(&self, node: u32) -> Option<Gate> {
        if self.window.binary_search(&node).is_ok() {
            self.s.gate_of(node)
        } else {
            None
        }
    }
    fn prov(&self, node: u32) -> Prov {
        self.s.prov(node)
    }
    fn is_boundary(&self, _node: u32) -> bool {
        false
    }
    fn is_frozen(&self, _node: u32) -> bool {
        false
    }
    fn outputs(&self) -> Vec<LocalLit> {
        Vec::new()
    }
    fn reads(&mut self) -> Vec<u32> {
        (0..self.nodes)
            .map(|n| u32::try_from(self.s.num_fanouts(n)).unwrap_or(u32::MAX))
            .collect()
    }
    fn and(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit {
        self.s.and_prov(a, b, prov)
    }
    fn xor(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit {
        self.s.xor_prov(a, b, prov)
    }
    fn has_and(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit> {
        self.s.and_lookup_in(a, b, tag)
    }
    fn level(&self, l: LocalLit) -> u32 {
        self.s.level(l.node())
    }
}

/// The copy of root `v` over `window` with `x` the constant `value`, balanced.
fn cofactor<S: Storage>(s: &mut S, window: &[u32], v: u32, x: u32, value: bool) -> LocalLit {
    let nodes = s.num_ids();
    let mut net = Copy { s, window, nodes };
    let mut run = Run::new(&mut net, BalanceParams::default());
    run.copy[x as usize] = if value {
        LocalLit::TRUE
    } else {
        LocalLit::FALSE
    }
    .raw();
    run.balance_from(v);
    let c = run.copy[v as usize];
    debug_assert_ne!(c, NO_IMAGE, "the root of a window has a copy");
    LocalLit::from_raw(c)
}

/// `x ? t : e` with the folds: equal operands, complement operands (an XOR as three ANDs) and a
/// constant operand (an AND or an OR); else three ANDs (`Abc_AigMux`).
pub fn select<S: Storage>(
    s: &mut S,
    x: LocalLit,
    t: LocalLit,
    e: LocalLit,
    prov: Prov,
) -> LocalLit {
    if t == e {
        return t;
    }
    if t == e.not() {
        // x = 1 gives t, x = 0 gives !t: the complement of x ^ t
        return s.xor_as_ands_prov(x, t, prov).not();
    }
    if t == LocalLit::TRUE {
        return s.and_prov(x.not(), e.not(), prov).not();
    }
    if t == LocalLit::FALSE {
        return s.and_prov(x.not(), e, prov);
    }
    if e == LocalLit::TRUE {
        return s.and_prov(x, t.not(), prov).not();
    }
    if e == LocalLit::FALSE {
        return s.and_prov(x, t, prov);
    }
    let a = s.and_prov(x, t, prov);
    let b = s.and_prov(x.not(), e, prov);
    s.and_prov(a.not(), b.not(), prov).not()
}

/// The gates from id `first` on that `l` reads, and whether one of them is `v` or reads `v`
/// (a select that read its root would close a loop).
pub(crate) fn new_gates<S: Storage>(s: &S, l: LocalLit, v: u32, first: u32) -> (u32, bool) {
    let mut stack = vec![l.node()];
    let mut seen: Vec<u32> = Vec::new();
    let mut loops = false;
    while let Some(n) = stack.pop() {
        if n == v {
            loops = true;
        }
        if n < first || seen.contains(&n) {
            continue;
        }
        seen.push(n);
        if let Some(g) = s.gate_of(n) {
            stack.extend(g.fanins.map(LocalLit::node));
        }
    }
    (u32::try_from(seen.len()).unwrap_or(u32::MAX), loops)
}

/// Deletes the gates from id `first` on that nothing reads, the last made first.
pub(crate) fn drop_unread<S: Storage>(s: &mut S, first: u32) {
    for id in (first..s.num_ids()).rev() {
        if s.is_live(id) && s.gate_of(id).is_some() && s.num_fanouts(id) == 0 && !is_pinned(s, id) {
            s.delete_node(id);
        }
    }
}

/// The best select of root `v`: its literal, level, new gates and candidate.
#[derive(Copy, Clone)]
struct Best {
    lit: LocalLit,
    level: u32,
    added: u32,
    x: u32,
}

/// Cofactors root `v` on its best candidate; counts what it did in `stats`.
fn cofactor_root<S: Storage>(
    s: &mut S,
    v: u32,
    params: &CofactorParams,
    rules: Rules,
    stats: &mut CofactorStats,
) {
    stats.tried += 1;
    let level = s.level(v);
    let cands = candidates(s, v, params.depth, params.candidates);
    let cone = cone_of(
        s,
        v,
        params.depth,
        params.window.saturating_mul(CONE_FACTOR).max(1),
    );
    let prov = s.prov(v);
    let first = s.num_ids();
    let mut best: Option<Best> = None;
    for &x in &cands {
        let window = window_of(s, &cone, x);
        if window.binary_search(&v).is_err() {
            continue;
        }
        if rules.bound && window.len() > params.window {
            stats.over_window += 1;
            continue;
        }
        let c1 = cofactor(s, &window, v, x, true);
        let c0 = cofactor(s, &window, v, x, false);
        let xl = LocalLit::new(x, false);
        let lit = if rules.polarity {
            select(s, xl, c1, c0, prov)
        } else {
            select(s, xl, c0, c1, prov)
        };
        let (added, loops) = new_gates(s, lit, v, first);
        if loops || lit.node() == v {
            continue;
        }
        let here = Best {
            lit,
            level: s.level(lit.node()),
            added,
            x,
        };
        let better =
            best.is_none_or(|b| (here.level, here.added, here.x) < (b.level, b.added, b.x));
        if better {
            best = Some(here);
        }
        if !rules.best && here.level < level {
            best = Some(here);
            break;
        }
    }
    match best {
        Some(b) if b.level < level || !rules.gain => {
            stats.replaced += 1;
            stats.nodes_added += b.added;
            stats.signal = Some(b.x);
            s.replace(v, b.lit, true);
        }
        _ => stats.no_gain += 1,
    }
    drop_unread(s, first);
}

/// Cofactors each root in `roots` (output numbers, in that order) on the late signal that gives
/// it the lowest level, with the levels of the inputs as arrivals ([`AigOps::set_level`]); the
/// module says what it does. A root that is not an AND gate, or is frozen, is left as it is.
///
/// Serial over the roots (each reads the levels the edits before it left); the caller runs the
/// regions in parallel. The arrays are of the size of the network of the call.
pub fn cofactor_in<S: Storage>(s: &mut S, roots: &[u32], params: &CofactorParams) -> CofactorStats {
    let rules = Rules::of(s);
    let nodes: Vec<u32> = roots.iter().map(|&k| s.output(k).node()).collect();
    settle_levels(s, &nodes);
    let mut stats = CofactorStats::default();
    for &k in roots {
        let v = s.output(k).node();
        if s.is_live(v) && rebuildable(s, v, s.cut_tag(v)) {
            cofactor_root(s, v, params, rules, &mut stats);
        }
    }
    // the deletions listed the nodes they took out of the table; no cut store reads them
    let _ = s.take_unhashed();
    stats
}

/// [`cofactor_in`] on a copy of a test network: every output a root, the inputs at the levels
/// of `arrivals` (input number, level; 0 for an input it does not name).
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn cofactor_net(
    src: &crate::inc::IncAig,
    arrivals: &[(u32, u32)],
    params: &CofactorParams,
    faults: crate::storage::Faults,
) -> (crate::inc::IncAig, CofactorStats) {
    let mut a = src.clone();
    a.aux_mut().faults = faults;
    for &(i, level) in arrivals {
        if i < a.num_inputs() {
            let n = Storage::input_node(&a, i);
            a.set_level(n, level);
        }
    }
    let roots: Vec<u32> = (0..a.num_outputs()).collect();
    let stats = cofactor_in(&mut a, &roots, params);
    (a, stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inc::IncAig;
    use crate::net::Kind;
    use crate::network::{Build, Fanouts};
    use crate::sweep::Rng;

    fn eval(a: &IncAig, bits: u64) -> Vec<bool> {
        let n = a.num_ids() as usize;
        let mut val = vec![false; n];
        for i in 0..a.num_inputs() {
            val[Storage::input_node(a, i) as usize] = bits >> i & 1 == 1;
        }
        let order = a.dfs();
        for v in order {
            if let Some(g) = a.gate_of(v) {
                let [p, q] = g.fanins.map(|l| val[l.node() as usize] ^ l.is_compl());
                val[v as usize] = match g.kind {
                    Kind::And => p && q,
                    Kind::Xor => p ^ q,
                };
            }
        }
        (0..a.num_outputs())
            .map(|k| {
                let l = a.output(k);
                val[l.node() as usize] ^ l.is_compl()
            })
            .collect()
    }

    /// The level of each output with the inputs at `arrivals`.
    fn arrival(a: &IncAig, arrivals: &[(u32, u32)]) -> Vec<u32> {
        let mut lvl = vec![0u32; a.num_ids() as usize];
        for &(i, l) in arrivals {
            lvl[Storage::input_node(a, i) as usize] = l;
        }
        for v in a.dfs() {
            if let Some(g) = a.gate_of(v) {
                lvl[v as usize] = 1 + g
                    .fanins
                    .iter()
                    .map(|f| lvl[f.node() as usize])
                    .max()
                    .unwrap_or(0);
            }
        }
        (0..a.num_outputs())
            .map(|k| lvl[a.output(k).node() as usize])
            .collect()
    }

    #[test]
    fn random_networks_keep_their_function_and_no_root_gets_later() {
        let mut rng = Rng::new(0x5eed);
        let mut replaced = 0;
        let num = |rng: &mut Rng, n: usize| u32::try_from(rng.below(n)).unwrap_or(0);
        for _ in 0..300 {
            let inputs = 3 + num(&mut rng, 6);
            let mut a = IncAig::new(inputs);
            let mut lits: Vec<LocalLit> = (0..inputs).map(|i| a.input(i)).collect();
            for _ in 0..(4 + rng.below(40)) {
                let p = lits[rng.below(lits.len())];
                let q = lits[rng.below(lits.len())];
                let l = a.and(p.not_if(rng.below(2) == 1), q.not_if(rng.below(2) == 1));
                lits.push(l);
            }
            for _ in 0..=rng.below(3) {
                let k = lits.len() - 1 - rng.below(3);
                a.push_output(lits[k].not_if(rng.below(2) == 1));
            }
            let late = num(&mut rng, inputs as usize);
            let arrivals = [(late, 1 + num(&mut rng, 8))];
            let params = CofactorParams {
                depth: 16,
                window: 64,
                candidates: CANDIDATES,
            };
            let (b, stats) = cofactor_net(&a, &arrivals, &params, crate::Faults::default());
            replaced += stats.replaced;
            for (x, y) in arrival(&a, &arrivals).iter().zip(arrival(&b, &arrivals)) {
                assert!(y <= *x, "an output went from level {x} to {y}");
            }
            for bits in 0..(1u64 << inputs) {
                assert_eq!(eval(&a, bits), eval(&b, bits), "inputs {bits:b}");
            }
        }
        assert!(replaced > 0, "no root was replaced in the random networks");
    }

    #[test]
    fn the_levels_of_the_gates_follow_the_levels_set_on_the_inputs() {
        let mut a = IncAig::new(3);
        let (x, y, z) = (a.input(0), a.input(1), a.input(2));
        let g = a.and(x, y);
        let h = a.and(g, z);
        a.push_output(h);
        assert_eq!(a.level(h.node()), 2);
        let n = Storage::input_node(&a, 0);
        a.set_level(n, 5);
        // setting an input level leaves the gates as the session computed them
        assert_eq!(a.level(h.node()), 2);
        settle_levels(&mut a, &[h.node()]);
        assert_eq!(a.level(g.node()), 6);
        assert_eq!(a.level(h.node()), 7);
    }

    #[test]
    fn the_select_folds_constants_equal_and_complement_operands() {
        let mut a = IncAig::new(2);
        let (x, y) = (a.input(0), a.input(1));
        let p = Prov::default();
        assert_eq!(select(&mut a, x, y, y, p), y);
        assert_eq!(
            select(&mut a, x, LocalLit::FALSE, LocalLit::FALSE, p),
            LocalLit::FALSE
        );
        let before = a.num_ids();
        // one gate for a constant operand
        let and = select(&mut a, x, y, LocalLit::FALSE, p);
        assert_eq!(a.num_ids(), before + 1);
        let or = select(&mut a, x, LocalLit::TRUE, y, p);
        assert_eq!(a.num_ids(), before + 2);
        a.push_output(and);
        a.push_output(or);
        let xnor = select(&mut a, x, y, y.not(), p);
        a.push_output(xnor);
        for bits in 0..4u64 {
            let (xv, yv) = (bits & 1 == 1, bits >> 1 & 1 == 1);
            assert_eq!(eval(&a, bits), vec![xv && yv, xv || yv, xv == yv]);
        }
    }
}
