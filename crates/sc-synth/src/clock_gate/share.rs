//! Sharing of clock gates: equal enable functions (S1) and implied enables (S2).
//!
//! The input is the sorted array of keyed flops and its cut into groups (one group: same
//! module, clock, synchronous control and enable literal). The groups are in the order of the
//! key `(module, clock, control, enable)`, so the groups of one family (module, clock, control)
//! are next to each other and a family is found by a binary search.
//!
//! The steps, each parallel over groups, pairs or tasks:
//!
//! 1. Signatures: 4 words of 64 patterns per enable literal, by chunks of `SIG_CHUNK` groups
//!    (many small tasks for work stealing), for the groups whose family has at least two groups.
//!    The cone is simulated in post-order, so a Bit IR edited by `replace_uses` (a fanin with a
//!    higher node ID) gives the right function. A leaf pattern is a function of the seed, the
//!    node ID and the word only, so the result does not depend on the threads.
//! 2. S1: the groups of a family are sorted by `(family, signature, group)` with the parallel
//!    sort; the groups after the first of a run of equal signatures are paired with the first.
//!    One proof per pair (`try_map_costed`, costs computed in parallel): `Holds` merges the group
//!    into the first, `Undecided` keeps the pair apart and marks it, `Refuted` (a collision of
//!    the signatures) leaves the group for the next round. The counterexamples of the refuted
//!    proofs of a class are patterns: the refuted groups are simulated under them (`next_round`),
//!    groups with different patterns are different functions and are not paired again, and the
//!    groups with equal patterns are paired with the lowest of them, so the merge is transitive
//!    over the whole class; a round works on refuted groups only, and every round removes the
//!    first group of a class, so the rounds are bounded by the work. A class of `n` groups that
//!    the signatures do not tell apart costs about `n` proofs, not `n * (n - 1) / 2`. A merged class that is still below the least width is not
//!    applied.
//! 3. The gated groups: a group (with the groups merged into it) of at least the least width.
//! 4. S2, with `implication` on: each group left below the least width looks for gated groups of
//!    its family whose enable it may imply, first by the parts of its own enable (the literals
//!    of its AND tree, at most `CONJUNCTS` nodes, each found by binary search among the gated
//!    enables of the family, which are sorted), then by the signatures: an index of the gated
//!    groups of the family sorted by the number of ones in the signature, scanned from the
//!    ones of the small group upward for at most `SCAN_PER_CANDIDATE` times `max_candidates`
//!    entries (a superset has at least as many ones). It proves its enable implies each
//!    candidate (one task per group, `try_map_costed`), and joins the gate with the fewest
//!    ones in its signature among those proved, ties by group index. A group whose scan ends at
//!    the limit with fewer candidates than `max_candidates`, and a group whose signature has
//!    no ones (so it carries no information), end in the class `SearchLimited` unless they
//!    join a gate.
//!
//! Cost of S2 per small group: at most `CONJUNCTS` binary searches over the gated enables of
//! its family, plus the scan limit, plus one proof per candidate; the product of small and gated
//! groups is never made. The index is built once per run: one entry per gated group, sorted in
//! parallel.
//!
//! Serial parts, all edit-sized: the walk over the pair verdicts and the task results (one step
//! per proof or per joined group), the later S1 rounds (refuted groups only), and the maps of
//! merges and joins (one entry per merged or joined group). The concatenations of chunk results
//! are copies.
//!
//! Memory: threads times the union cone of the enables of one signature chunk, plus the largest
//! pair cone and one solver per proof in flight (`prove`), plus 32 bytes per group for its
//! signature, 24 bytes per gated group for the index and one entry per pair or task.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_check::CheckOpts;
use sc_kernel::{Job, sort_by, try_map, try_map_costed};

use super::prove::{Verdict, cone_cost, prove};
use super::record::{RelKind, Relation};
use super::{Group, Keyed};

/// The groups of one signature chunk.
const SIG_CHUNK: usize = 64;

/// The most nodes of the AND tree of a small enable that S2 looks up by binary search.
const CONJUNCTS: usize = 32;

/// The signature scan of S2 looks at this many gated groups for each candidate it may keep. The
/// groups whose scan ends at the limit are counted (`SYN1217`), not skipped.
pub(super) const SCAN_PER_CANDIDATE: usize = 16;

/// The groups of one chunk of the other parallel walks over groups.
const CHUNK: usize = 4096;

/// What the pass shares, and with which budget.
#[derive(Clone, Debug)]
pub(super) struct ShareOpts {
    /// The fewest register bits of a gated group.
    pub min_width: usize,
    /// Whether small groups join the gate of an enable they imply.
    pub implication: bool,
    /// The most gated groups a small group asks about.
    pub max_candidates: usize,
    /// The settings of the proofs; the seed also seeds the signatures.
    pub prove: CheckOpts,
}

/// What became of a group that is not gated on its own.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Fate {
    /// Merged into a gated group of an equal enable.
    Merged,
    /// Joined the gate of an enable it implies.
    Joined,
    /// An implication to a gated enable was not decided.
    ImplicationUndecided,
    /// The search for an implied enable ended at its limit.
    SearchLimited,
}

/// The result of the sharing.
#[derive(Debug, Default)]
pub(super) struct Shared {
    /// The gated groups (indexes into the group array), ascending.
    pub gated: Vec<usize>,
    /// Per gated group: the groups merged into it and their relation index.
    pub merged: BTreeMap<usize, Vec<(usize, u32)>>,
    /// Per gated group: the groups that joined it and their relation index.
    pub joined: BTreeMap<usize, Vec<(usize, u32)>>,
    /// The relations the edits rest on, in the order they are used.
    pub relations: Vec<Relation>,
    /// The groups that are not gated on their own and what became of them.
    pub fates: BTreeMap<usize, Fate>,
    /// The groups kept apart because an equality was not decided.
    pub open_equal: BTreeSet<usize>,
    /// The queries asked.
    pub solver_calls: u64,
}

fn splitmix(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The pattern of a leaf: a function of the seed, the node and the word.
fn leaf(seed: u64, node: NodeId, word: u64) -> u64 {
    splitmix(splitmix(seed ^ u64::from(node.raw())) ^ word)
}

/// 4 words of 64 patterns per literal of `lits` (literals of one module), by simulating the union
/// cone of the literals (see [`simulate`]) with the leaf patterns of [`leaf`]. The result is a
/// function of `ir`, `lits` and `seed`.
pub(crate) fn signatures(ir: &BitIr, module: BModuleId, lits: &[Lit], seed: u64) -> Vec<[u64; 4]> {
    simulate(ir, module, lits, 4, &|n, w| leaf(seed, n, w as u64))
        .as_chunks::<4>()
        .0
        .to_vec()
}

/// `words` words of 64 patterns per literal of `lits` (literals of one module), flat (the words
/// of a literal are next to each other), by simulating the union cone of the literals: And and
/// Xor nodes are computed in post-order (the fanins first, whatever their node IDs), every other
/// node is a leaf whose word `w` is `pattern(node, w)`.
fn simulate(
    ir: &BitIr,
    module: BModuleId,
    lits: &[Lit],
    words: usize,
    pattern: &dyn Fn(NodeId, usize) -> u64,
) -> Vec<u64> {
    let mut visited: BTreeSet<NodeId> = BTreeSet::new();
    let mut order: Vec<NodeId> = Vec::new();
    let mut stack: Vec<(NodeId, bool)> = lits.iter().rev().map(|l| (l.node(), false)).collect();
    while let Some((n, expanded)) = stack.pop() {
        if expanded {
            order.push(n);
            continue;
        }
        if !visited.insert(n) {
            continue;
        }
        if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            stack.push((n, true));
            stack.extend(ir.fanins(n).iter().map(|f| (f.node(), false)));
        } else {
            order.push(n);
        }
    }
    debug_assert!(
        order
            .iter()
            .all(|&n| n.raw() == 0 || ir.node_module(n) == Some(module))
    );
    let nodes: Vec<NodeId> = visited.into_iter().collect();
    let mut vals: Vec<u64> = vec![0; nodes.len() * words];
    let at_of = |n: NodeId| nodes.binary_search(&n).unwrap_or(0);
    let value = |vals: &[u64], l: Lit, w: usize| -> u64 {
        let v = vals.get(at_of(l.node()) * words + w).copied().unwrap_or(0);
        if l.is_compl() { !v } else { v }
    };
    for &n in &order {
        let at = at_of(n);
        let kind = ir.node_kind(n);
        for w in 0..words {
            let v = match kind {
                NodeKind::Const0 => 0,
                NodeKind::And | NodeKind::Xor => {
                    let [left, right] = ir.fanins(n);
                    let (x, y) = (value(&vals, left, w), value(&vals, right, w));
                    if kind == NodeKind::Xor { x ^ y } else { x & y }
                }
                _ => pattern(n, w),
            };
            vals[at * words + w] = v;
        }
    }
    lits.iter()
        .flat_map(|&l| (0..words).map(move |w| (l, w)))
        .map(|(l, w)| value(&vals, l, w))
        .collect()
}

/// The groups in their order and the flops they cover.
struct Groups<'a> {
    keyed: &'a [Keyed],
    groups: &'a [Group],
}

impl Groups<'_> {
    fn first(&self, g: usize) -> &Keyed {
        &self.keyed[self.groups[g].at]
    }

    fn family_of(&self, g: usize) -> (u32, Lit, Option<Lit>) {
        let k = self.first(g);
        (k.m, k.key.clk, k.key.srst)
    }

    fn en(&self, g: usize) -> Lit {
        self.first(g).key.en
    }

    fn module(&self, g: usize) -> BModuleId {
        BModuleId::new(self.first(g).m)
    }

    /// The first and the end of the family of group `g`, by two binary searches.
    fn family(&self, g: usize) -> (usize, usize) {
        let f = self.family_of(g);
        let lo = (0..g).partition_point_by(|i| self.family_of(i) < f);
        let hi = g + (g..self.groups.len()).partition_point_by(|i| self.family_of(i) == f);
        (lo, hi)
    }
}

/// `partition_point` over a range of indexes.
trait PartitionBy {
    fn partition_point_by(self, pred: impl Fn(usize) -> bool) -> usize;
}

impl PartitionBy for std::ops::Range<usize> {
    fn partition_point_by(self, pred: impl Fn(usize) -> bool) -> usize {
        let (mut lo, mut hi) = (self.start, self.end);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if pred(mid) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo - self.start
    }
}

/// One group in the sort of S1.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Entry {
    family: usize,
    sig: [u64; 4],
    group: usize,
}

/// The chunks of `0..total` of `size` items.
fn chunks(total: usize, size: usize) -> Vec<(usize, usize)> {
    (0..total)
        .step_by(size)
        .map(|lo| (lo, (lo + size).min(total)))
        .collect()
}

/// The proof of one relation: the verdict and the queries it asked.
fn ask(
    ir: &BitIr,
    rel: &Relation,
    opts: &ShareOpts,
    job: &Job,
) -> Result<(Verdict, u64), Diagnostic> {
    prove(ir, rel, &opts.prove, &job.child(None))
}

/// Computes the sharing of `groups` (see the module doc).
///
/// # Errors
/// The errors of the proofs (`SYN0912` for a cone on a loop, the errors of the check).
#[allow(
    clippy::too_many_lines,
    reason = "the steps of the module doc in one place"
)]
pub(super) fn run(
    ir: &BitIr,
    keyed: &[Keyed],
    groups: &[Group],
    opts: &ShareOpts,
    job: &Job,
) -> Result<Shared, Diagnostic> {
    let grp = Groups { keyed, groups };
    let total = groups.len();
    debug_assert!((1..total).all(|i| grp.family_of(i - 1) <= grp.family_of(i)));
    let mut out = Shared::default();

    // 1. Signatures of the enables of families with at least two groups.
    let sigs: Vec<[u64; 4]> = try_map(&chunks(total, SIG_CHUNK), |_, &(lo, hi)| {
        let mut sig = vec![[0u64; 4]; hi - lo];
        let mut at = lo;
        while at < hi {
            let m = grp.first(at).m;
            let end = at + (at..hi).partition_point_by(|i| grp.first(i).m == m);
            let need: Vec<usize> = (at..end)
                .filter(|&i| {
                    let (from_g, to_g) = grp.family(i);
                    to_g - from_g >= 2
                })
                .collect();
            let lits: Vec<Lit> = need.iter().map(|&i| grp.en(i)).collect();
            let got = signatures(ir, BModuleId::new(m), &lits, opts.prove.seed);
            for (&i, s) in need.iter().zip(got) {
                sig[i - lo] = s;
            }
            at = end;
        }
        Ok(sig)
    })?
    .concat();

    // 2. S1: classes of equal signatures inside a family, one proof per pair.
    let mut entries: Vec<Entry> = try_map(&chunks(total, CHUNK), |_, &(lo, hi)| {
        Ok((lo..hi)
            .filter_map(|i| {
                let (from_g, to_g) = grp.family(i);
                (to_g - from_g >= 2).then_some(Entry {
                    family: from_g,
                    sig: sigs[i],
                    group: i,
                })
            })
            .collect::<Vec<_>>())
    })?
    .concat();
    sort_by(&mut entries, Ord::cmp);
    let pairs: Vec<(usize, usize)> = try_map(&chunks(entries.len(), CHUNK), |_, &(lo, hi)| {
        Ok((lo..hi)
            .filter_map(|j| {
                let e = entries[j];
                let start = entries[..j].partition_point(|x| (x.family, x.sig) < (e.family, e.sig));
                (start < j).then_some((entries[start].group, e.group))
            })
            .collect::<Vec<_>>())
    })?
    .concat();
    drop(entries);
    let equal = |&(rep, member): &(usize, usize)| Relation {
        m: grp.module(rep),
        kind: RelKind::Equal,
        a: grp.en(rep),
        b: grp.en(member),
    };
    // Rounds: a round proves each pair against its first group. The groups refuted in a round
    // (a collision of the signatures) are split by the counterexamples (`next_round`) and the
    // groups left together are paired with the lowest of them in the next round.
    let mut classes: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let mut open_pairs: Vec<(usize, usize)> = Vec::new();
    let mut round = pairs;
    while !round.is_empty() {
        let costs = try_map(&round, |_, p| Ok(cone_cost(ir, &equal(p))))?;
        let order: Vec<usize> = (0..round.len()).collect();
        let verdicts = try_map_costed(
            &order,
            |&i| costs[i],
            |_, &i| ask(ir, &equal(&round[i]), opts, job),
        )?;
        let mut refuted = Refuted::new();
        for (&(rep, member), (v, calls)) in round.iter().zip(verdicts) {
            out.solver_calls += calls;
            match v {
                Verdict::Holds => classes.entry(rep).or_default().push(member),
                Verdict::Undecided => open_pairs.push((rep, member)),
                // `Loop` is never returned: `ask` passes `SYN0912` on as an error.
                Verdict::Refuted { cex, .. } => {
                    refuted.entry(rep).or_default().push((member, cex));
                }
                Verdict::Loop => {}
            }
        }
        round = next_round(ir, &grp, refuted, opts.prove.seed)?;
    }
    // A class is applied when it reaches the least width.
    let len = |i: usize| groups[i].len;
    let mut extra: BTreeMap<usize, usize> = BTreeMap::new();
    let mut absorbed: BTreeSet<usize> = BTreeSet::new();
    for (rep, members) in classes {
        let total = len(rep) + members.iter().map(|&m| len(m)).sum::<usize>();
        if total < opts.min_width {
            continue;
        }
        extra.insert(rep, total - len(rep));
        let mut list = Vec::with_capacity(members.len());
        for member in members {
            let rel = u32::try_from(out.relations.len()).unwrap_or(u32::MAX);
            out.relations.push(equal(&(rep, member)));
            absorbed.insert(member);
            out.fates.insert(member, Fate::Merged);
            list.push((member, rel));
        }
        out.merged.insert(rep, list);
    }
    // A pair that stays apart by an open proof is marked when merging it could have mattered.
    for (rep, member) in open_pairs {
        if len(rep) + len(member) >= opts.min_width {
            out.open_equal.insert(member);
            if !extra.contains_key(&rep) {
                out.open_equal.insert(rep);
            }
        }
    }

    // 3. The gated groups.
    out.gated = try_map(&chunks(total, CHUNK), |_, &(lo, hi)| {
        Ok((lo..hi)
            .filter(|i| {
                !absorbed.contains(i)
                    && len(*i) + extra.get(i).copied().unwrap_or(0) >= opts.min_width
            })
            .collect::<Vec<_>>())
    })?
    .concat();

    // 4. S2: the groups below the least width join the gate of an enable they imply.
    if opts.implication && !out.gated.is_empty() {
        implied(ir, &grp, &sigs, &absorbed, opts, job, &mut out)?;
    }
    Ok(out)
}

/// The groups refuted against the first group of a class, with the counterexample of each proof.
type Refuted = BTreeMap<usize, Vec<(usize, Vec<(NodeId, bool)>)>>;

/// Per leaf and word: the bits the counterexamples assign, and their values.
type LeafBits = BTreeMap<NodeId, Vec<(u64, u64)>>;

/// The pairs of the next round of S1. `refuted` holds, per first group of a class, the groups
/// whose proof against it failed and the counterexample of that proof. The counterexamples
/// are patterns for a simulation of the refuted groups (one bit per counterexample, a leaf a
/// counterexample does not read is 0): two groups whose patterns differ are different functions,
/// so they are not paired. The groups with the same pattern are paired with the lowest of them.
/// A class of `n` groups that the signatures do not tell apart (enables that are rarely 1) costs
/// `n - 1` proofs and one simulation of each group per round, not `n * (n - 1) / 2` proofs.
///
/// The leaf patterns of a class are built serially (one entry per leaf of a counterexample, which
/// a proof already cost far more); the simulations run in parallel, one task per group.
fn next_round(
    ir: &BitIr,
    grp: &Groups<'_>,
    refuted: Refuted,
    seed: u64,
) -> Result<Vec<(usize, usize)>, Diagnostic> {
    // Per class with at least two refuted groups: the leaf patterns and the groups.
    let mut leaves: Vec<(usize, LeafBits)> = Vec::new();
    let mut tasks: Vec<(usize, usize)> = Vec::new();
    for (_, members) in refuted.into_iter().filter(|(_, m)| m.len() >= 2) {
        let words = members.len().div_ceil(64);
        // Per leaf and word: the bits a counterexample assigns, and their values.
        let mut map = LeafBits::new();
        for (j, (_, cex)) in members.iter().enumerate() {
            for &(n, v) in cex {
                let w = &mut map.entry(n).or_insert_with(|| vec![(0, 0); words])[j / 64];
                w.0 |= 1 << (j % 64);
                w.1 |= u64::from(v) << (j % 64);
            }
        }
        for &(g, _) in &members {
            tasks.push((leaves.len(), g));
        }
        leaves.push((words, map));
    }
    let patterns = try_map(&tasks, |_, &(c, g)| {
        let (words, map) = &leaves[c];
        Ok(simulate(
            ir,
            grp.module(g),
            &[grp.en(g)],
            *words,
            &|n, w| {
                let free = leaf(seed, n, w as u64);
                map.get(&n).map_or(free, |v| (free & !v[w].0) | v[w].1)
            },
        ))
    })?;
    let mut next: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    while at < tasks.len() {
        let class = tasks[at].0;
        let end = at + tasks[at..].partition_point(|t| t.0 == class);
        let mut same: BTreeMap<&[u64], Vec<usize>> = BTreeMap::new();
        for i in at..end {
            same.entry(&patterns[i]).or_default().push(tasks[i].1);
        }
        let mut pairs: Vec<(usize, usize)> = same
            .into_values()
            .flat_map(|g| {
                let first = g[0];
                g.into_iter().skip(1).map(move |m| (first, m))
            })
            .collect();
        pairs.sort_unstable();
        next.extend(pairs);
        at = end;
    }
    Ok(next)
}

/// One small group and the gated groups it asks about, with the cost of the proofs.
struct Task {
    group: usize,
    cands: Vec<usize>,
    /// The search ended at its limit, or the signature carries no information.
    limited: bool,
    cost: u64,
}

/// What a task found: the gated group to join, whether some answer was open, the queries asked.
struct Answer {
    join: Option<usize>,
    open: bool,
    calls: u64,
}

fn implies(grp: &Groups<'_>, small: usize, gate: usize) -> Relation {
    Relation {
        m: grp.module(small),
        kind: RelKind::Implies,
        a: grp.en(small),
        b: grp.en(gate),
    }
}

fn ones(sig: &[u64; 4]) -> u32 {
    sig.iter().map(|w| w.count_ones()).sum()
}

/// What S2 needs to find the candidates of a small group.
struct Index<'a> {
    ir: &'a BitIr,
    grp: &'a Groups<'a>,
    sigs: &'a [[u64; 4]],
    /// The gated groups (ascending).
    gated: &'a [usize],
    /// `(first group of the family, ones in the signature, group)` of the gated groups, sorted.
    by_ones: Vec<(usize, u32, usize)>,
    max: usize,
}

impl Index<'_> {
    /// The gated groups that the enable of `small` may imply, at most `max`: the parts of its
    /// AND tree first, then the signature scan. The flag is set when the scan ended at its limit
    /// before `max` candidates, or was not made because the signature has no ones.
    fn candidates(&self, small: usize) -> (Vec<usize>, bool) {
        let grp = self.grp;
        let (from_g, to_g) = grp.family(small);
        let fam = &self.gated[self.gated.partition_point(|&x| x < from_g)
            ..self.gated.partition_point(|&x| x < to_g)];
        let mut cands: Vec<usize> = Vec::new();
        // The literals of the AND tree, each looked up among the sorted enables of the family.
        let root = grp.en(small);
        let mut todo = vec![root];
        let mut seen = 0;
        while let Some(l) = todo.pop() {
            if seen >= CONJUNCTS || cands.len() >= self.max {
                break;
            }
            seen += 1;
            if l != root
                && let Ok(i) = fam.binary_search_by(|&g| grp.en(g).cmp(&l))
                && !cands.contains(&fam[i])
            {
                cands.push(fam[i]);
            }
            if !l.is_compl() && self.ir.node_kind(l.node()) == NodeKind::And {
                todo.extend(self.ir.fanins(l.node()));
            }
        }
        if cands.len() >= self.max {
            return (cands, false);
        }
        let mine = self.sigs[small];
        let my_ones = ones(&mine);
        if my_ones == 0 {
            return (cands, true);
        }
        let scan = SCAN_PER_CANDIDATE * self.max;
        let start = self
            .by_ones
            .partition_point(|&(f, o, _)| (f, o) < (from_g, my_ones));
        let mut limited = false;
        for (scanned, &(f, _, c)) in self.by_ones[start..].iter().enumerate() {
            if f != from_g {
                break;
            }
            if scanned == scan {
                limited = true;
                break;
            }
            if (0..4).all(|w| mine[w] & !self.sigs[c][w] == 0) && !cands.contains(&c) {
                cands.push(c);
                if cands.len() >= self.max {
                    return (cands, false);
                }
            }
        }
        (cands, limited)
    }
}

/// S2 (see the module doc).
fn implied(
    ir: &BitIr,
    grp: &Groups<'_>,
    sigs: &[[u64; 4]],
    absorbed: &BTreeSet<usize>,
    opts: &ShareOpts,
    job: &Job,
    out: &mut Shared,
) -> Result<(), Diagnostic> {
    let total = grp.groups.len();
    let gated = &out.gated;
    let mut by_ones: Vec<(usize, u32, usize)> =
        try_map(&chunks(gated.len(), CHUNK), |_, &(lo, hi)| {
            Ok(gated[lo..hi]
                .iter()
                .map(|&g| (grp.family(g).0, ones(&sigs[g]), g))
                .collect::<Vec<_>>())
        })?
        .concat();
    sort_by(&mut by_ones, Ord::cmp);
    let index = Index {
        ir,
        grp,
        sigs,
        gated,
        by_ones,
        max: opts.max_candidates,
    };
    let tasks: Vec<Task> = try_map(&chunks(total, CHUNK), |_, &(lo, hi)| {
        let mut found = Vec::new();
        for small in lo..hi {
            if absorbed.contains(&small) || gated.binary_search(&small).is_ok() {
                continue;
            }
            let (cands, limited) = index.candidates(small);
            if cands.is_empty() && !limited {
                continue;
            }
            let cost = cands
                .iter()
                .map(|&c| cone_cost(ir, &implies(grp, small, c)))
                .sum();
            found.push(Task {
                group: small,
                cands,
                limited,
                cost,
            });
        }
        Ok(found)
    })?
    .into_iter()
    .flatten()
    .collect();
    let answers = try_map_costed(
        &tasks,
        |t| t.cost,
        |_, t| {
            let mut proved: Vec<usize> = Vec::new();
            let (mut open, mut calls) = (false, 0);
            for &c in &t.cands {
                let (v, asked) = ask(ir, &implies(grp, t.group, c), opts, job)?;
                calls += asked;
                match v {
                    Verdict::Holds => proved.push(c),
                    Verdict::Undecided => open = true,
                    // `Loop` is never returned: `ask` passes `SYN0912` on as an error.
                    Verdict::Refuted { .. } | Verdict::Loop => {}
                }
            }
            // The tightest enable: the fewest ones in the signature, ties by group index.
            let join = proved.into_iter().min_by_key(|&c| (ones(&sigs[c]), c));
            Ok(Answer { join, open, calls })
        },
    )?;
    for (t, a) in tasks.iter().zip(answers) {
        out.solver_calls += a.calls;
        match a.join {
            Some(gate) => {
                let rel = u32::try_from(out.relations.len()).unwrap_or(u32::MAX);
                out.relations.push(implies(grp, t.group, gate));
                out.joined.entry(gate).or_default().push((t.group, rel));
                out.fates.insert(t.group, Fate::Joined);
            }
            None if a.open => {
                out.fates.insert(t.group, Fate::ImplicationUndecided);
            }
            None if t.limited => {
                out.fates.insert(t.group, Fate::SearchLimited);
            }
            None => {}
        }
    }
    Ok(())
}
