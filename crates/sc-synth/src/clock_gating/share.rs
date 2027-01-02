//! Sharing of clock gates: equal enable functions (S1) and implied enables (S2).
//!
//! The input is the sorted array of keyed flops and its cut into groups (one group: same
//! module, clock, synchronous control and enable literal). The groups are in the order of the
//! key `(module, clock, control, enable)`, so the groups of one family (module, clock, control)
//! are next to each other and a family is found by a binary search.
//!
//! The steps, each parallel over groups, pairs, batches or tasks:
//!
//! 1. Signatures: 4 words of 64 patterns per enable literal, by chunks of `SIG_CHUNK` groups
//!    (many small tasks for work stealing), for the groups whose family has at least two groups.
//!    The union cone is simulated on the shared kernel (`sc_check::ConeSim`, tables sized by
//!    the cone), so a Bit IR edited by `replace_uses` (a fanin with a higher node ID) gives the
//!    right function. A leaf pattern is a function of the seed and the node ID only, so the
//!    result does not depend on the threads or on which literals share a cone.
//! 2. S1: the groups of a family are sorted by `(family, signature, group)` with the parallel
//!    sort. Groups with unique signatures in their family are done. Colliding classes (`len >= 2`)
//!    are grouped by module; across modules in parallel (`try_map`, `for_ranges_mut`), each module
//!    builds one `ConeSim` over the union cone of its colliding enables (reusing its
//!    `ConeSim::index`), refines with 16 biased/random pattern words, then participates in:
//!   - Guided simulation (`[@mishchenko05; @mishchenko06c]`): parallel bounded justification
//!     across active modules generates partial leaf patterns that force rare enables active or
//!     separate pairs in a colliding class, packed with distance-1 neighbors on a seeded random
//!     background and simulated in up to `GUIDED_ROUNDS` rounds, dropping singleton classes and
//!     converged modules immediately.
//!   - SAT rounds: remaining classes across active modules are paired `(rep, member)`, packed
//!     deterministically per module into cost-balanced batches, and evaluated together via
//!     `try_map_costed` (`SatCone`, shared cone encoding per batch). `Holds` merges `member` into
//!     `rep`; `Undecided` stays apart (`open_equal`, retried on a fresh solver if the batch ran
//!     earlier queries); `Refuted` collects counterexamples (with a bounded anti-shielding probe
//!     after round 0 or when a constant-signature `member` did not flip). All counterexamples of
//!     each active module (with distance-1 neighbors) are simulated together on its cached
//!     `ConeSim` in parallel across modules to split every remaining class at once.
//! 3. The gated groups: a group (with the groups merged into it) of at least the least width.
//! 4. S2, with `implication` on: each group below the least width looks for gated groups of
//!    its family whose enable its own may imply, first by the parts of its own enable (the literals
//!    of its AND tree, at most `CONJUNCTS` nodes, each found by binary search among the gated
//!    enables of the family, which are sorted), then by the signatures: an index of the gated
//!    enables of the family sorted by the number of ones in the signature, scanned from the
//!    ones of the small group upward for at most `SCAN_PER_CANDIDATE` times `max_candidates`
//!    entries (a superset has at least as many ones). It proves its enable implies each
//!    candidate (one `SatCone` per small-group task, `try_map_costed`), and joins the gate with
//!    the fewest ones in its signature among those proved, ties by group index. A group whose
//!    scan ends at the limit with fewer candidates than `max_candidates`, and a group whose
//!    signature has no ones (so it carries no information), end in the class `SearchLimited`
//!    unless they join a gate.
//!
//! Cost of S2 per small group: at most `CONJUNCTS` binary searches over the gated enables of
//! its family, plus the scan limit, plus one proof per candidate; the product of small and gated
//! groups is never made. The index is built once per run: one entry per gated group, sorted in
//! parallel.
//!
//! Serial parts, all edit-sized: packing batches from the sorted pair list, merging verdicts,
//! and building the maps of merges and joins.
//!
//! Memory: threads times the union cone of the enables of one signature chunk, plus per active
//! colliding module one `ConeSim` (including its `LocalIndex`) sized by its colliding cones, plus
//! threads times one batch `SatCone` (`BATCH_GATES` + slack), plus 32 bytes per group for its
//! signature.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_kernel::{Job, for_ranges_mut, sort_by, try_map, try_map_costed};
use craft_sat::Budget;
use craft_sim::{GOLDEN, mix};
use sc_check::{CheckOpts, ConeSim, LocalIndex, Patterns, keyed};

use super::prove::{Probe, SatCone, Verdict, cone_cost, prove};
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

/// Maximum simulation words per guided or counterexample refinement batch (64 patterns per word).
const MAX_SIM_WORDS: usize = 16;

/// Maximum guided simulation rounds on colliding classes before SAT.
const GUIDED_ROUNDS: usize = 3;

/// Maximum DFS steps per guided justification attempt.
const MAX_JUSTIFY_STEPS: usize = 4096;

/// Maximum backtracks per guided justification attempt.
const MAX_JUSTIFY_BACKTRACKS: usize = 16;

/// Target incremental cone gates per SAT batch (`try_map_costed`).
const BATCH_GATES: u64 = 100_000;

/// Conflict budget for the anti-shielding probe when a constant-signature member did not flip.
const PROBE_CONFLICTS: u64 = 64;

/// Salt mixed into extra random/biased simulation on colliding classes.
const BIASED_SALT: u64 = 0xB1A5_ED51_9001_3377;

/// Salt mixed into guided simulation seeds so background bits differ from Step 1.
const GUIDED_SALT: u64 = 0x5EED_61D3_9421_A001;

/// Salt mixed into counterexample refinement seeds.
const CEX_SALT: u64 = 0xC3C3_5A7E_1142_8001;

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

/// Seeded patterns for the cone leaves (4 words in Step 1).
fn leaf_patterns(cone: &ConeSim<'_>, seed: u64, words: u32) -> Patterns {
    keyed(
        seed,
        cone.leaves().iter().map(|n| u64::from(n.raw())),
        words,
    )
}

/// 4 words of 64 patterns per literal of `lits` (literals of one module), by simulating the
/// union cone of the literals on the shared kernel with seeded leaf patterns. The result is a
/// function of `ir`, `lits` and `seed`, and of the cone of each literal alone (a leaf has the
/// same patterns in every cone).
///
/// # Errors
/// The errors of the cone (a loop, a node of another module).
pub(crate) fn signatures(
    ir: &BitIr,
    module: BModuleId,
    lits: &[Lit],
    seed: u64,
) -> Result<Vec<[u64; 4]>, Diagnostic> {
    let cone = ConeSim::new(ir, module, lits)?;
    let vals = cone.run(&leaf_patterns(&cone, seed, 4))?;
    Ok(lits
        .iter()
        .map(|&l| std::array::from_fn(|w| vals.word(l, u32::try_from(w).unwrap_or(0)).unwrap_or(0)))
        .collect())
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

    /// Whether a flop of group `g` has an enable that the hold search found.
    fn has_found(&self, g: usize) -> bool {
        let at = self.groups[g];
        self.keyed[at.at..at.at + at.len]
            .iter()
            .any(|k| k.found != super::NOT_FOUND)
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

/// Backtracking choice saved during guided justification.
struct Choice {
    trail_len: usize,
    goals_snap: Vec<(Lit, bool)>,
    alt: [(Lit, bool); 2],
    alt_len: u8,
}

/// Bounded iterative backward justifier over one module's cone index
/// (`[@mishchenko05; @mishchenko06c]`).
struct Justifier<'a> {
    ir: &'a BitIr,
    ix: &'a LocalIndex,
    mark: Vec<u8>,
    trail: Vec<usize>,
    goals: Vec<(Lit, bool)>,
    choices: Vec<Choice>,
}

impl<'a> Justifier<'a> {
    fn new(ir: &'a BitIr, ix: &'a LocalIndex) -> Self {
        Justifier {
            ir,
            ix,
            mark: vec![0; ix.len()],
            trail: Vec::new(),
            goals: Vec::new(),
            choices: Vec::new(),
        }
    }

    fn lit_val(&self, l: Lit) -> Option<bool> {
        let n = l.node();
        if n.raw() == 0 {
            return Some(l.is_compl());
        }
        let k = self.ix.get(n)?;
        match self.mark[k] {
            1 => Some(l.is_compl()),
            2 => Some(!l.is_compl()),
            _ => None,
        }
    }

    fn backtrack(&mut self) -> bool {
        let Some(c) = self.choices.pop() else {
            return false;
        };
        for &k in &self.trail[c.trail_len..] {
            self.mark[k] = 0;
        }
        self.trail.truncate(c.trail_len);
        self.goals = c.goals_snap;
        for i in (0..c.alt_len as usize).rev() {
            self.goals.push(c.alt[i]);
        }
        true
    }

    fn clear_trail(&mut self) {
        for k in self.trail.drain(..) {
            self.mark[k] = 0;
        }
        self.goals.clear();
        self.choices.clear();
    }

    fn conflict(&mut self, backtracks: &mut usize) -> bool {
        if *backtracks < MAX_JUSTIFY_BACKTRACKS && self.backtrack() {
            *backtracks += 1;
            true
        } else {
            self.clear_trail();
            false
        }
    }

    fn push_and(&mut self, n: NodeId, need: bool, seed: u64, backtracks: usize) -> bool {
        let [a, b] = self.ir.fanins(n);
        if need {
            if self.lit_val(a) == Some(false) || self.lit_val(b) == Some(false) {
                return false;
            }
            self.goals.push((b, true));
            self.goals.push((a, true));
            return true;
        }
        let (va, vb) = (self.lit_val(a), self.lit_val(b));
        if va == Some(false) || vb == Some(false) {
            return true;
        }
        if va == Some(true) {
            self.goals.push((b, false));
        } else if vb == Some(true) {
            self.goals.push((a, false));
        } else {
            let pick_b = mix(seed ^ u64::from(n.raw())) & 1 == 1;
            let (first, second) = if pick_b { (b, a) } else { (a, b) };
            if backtracks < MAX_JUSTIFY_BACKTRACKS {
                self.choices.push(Choice {
                    trail_len: self.trail.len(),
                    goals_snap: self.goals.clone(),
                    alt: [(second, false), (Lit::FALSE, false)],
                    alt_len: 1,
                });
            }
            self.goals.push((first, false));
        }
        true
    }

    fn push_xor(&mut self, n: NodeId, need: bool, seed: u64, backtracks: usize) -> bool {
        let [a, b] = self.ir.fanins(n);
        match (self.lit_val(a), self.lit_val(b)) {
            (Some(va), Some(vb)) => (va ^ vb) == need,
            (Some(va), None) => {
                self.goals.push((b, need ^ va));
                true
            }
            (None, Some(vb)) => {
                self.goals.push((a, need ^ vb));
                true
            }
            (None, None) => {
                let va = mix(seed ^ u64::from(n.raw())) & 1 == 1;
                if backtracks < MAX_JUSTIFY_BACKTRACKS {
                    self.choices.push(Choice {
                        trail_len: self.trail.len(),
                        goals_snap: self.goals.clone(),
                        alt: [(a, !va), (b, need ^ !va)],
                        alt_len: 2,
                    });
                }
                self.goals.push((b, need ^ va));
                self.goals.push((a, va));
                true
            }
        }
    }

    /// Attempts to justify `targets` (`(lit, value)`), returning leaf assignments on success.
    /// Places targets requiring `node = true` first so `AndTrue` gates propagate before `AndFalse`
    /// choices are made.
    fn justify(&mut self, targets: &[(Lit, bool)], seed: u64) -> Option<Vec<(NodeId, bool)>> {
        self.clear_trail();
        let mut ordered = targets.to_vec();
        ordered.sort_by_key(|&(l, want)| usize::from(!(want ^ l.is_compl())));
        for &g in ordered.iter().rev() {
            self.goals.push(g);
        }
        let mut steps = 0usize;
        let mut backtracks = 0usize;
        while let Some((lit, want)) = self.goals.pop() {
            steps += 1;
            if steps > MAX_JUSTIFY_STEPS {
                self.clear_trail();
                return None;
            }
            let n = lit.node();
            let need = want ^ lit.is_compl();
            if n.raw() == 0 || self.ir.node_kind(n) == NodeKind::Const0 {
                if need && !self.conflict(&mut backtracks) {
                    return None;
                }
                continue;
            }
            let Some(k) = self.ix.get(n) else {
                self.clear_trail();
                return None;
            };
            let expect = if need { 2 } else { 1 };
            if self.mark[k] == expect {
                continue;
            }
            if self.mark[k] != 0 {
                if !self.conflict(&mut backtracks) {
                    return None;
                }
                continue;
            }
            self.mark[k] = expect;
            self.trail.push(k);
            let ok = match self.ir.node_kind(n) {
                NodeKind::And => self.push_and(n, need, seed, backtracks),
                NodeKind::Xor => self.push_xor(n, need, seed, backtracks),
                _ => true,
            };
            if !ok && !self.conflict(&mut backtracks) {
                return None;
            }
        }
        let pat: Vec<(NodeId, bool)> = self
            .trail
            .iter()
            .filter_map(|&k| {
                let n = self.ix.node(k);
                (!matches!(
                    self.ir.node_kind(n),
                    NodeKind::And | NodeKind::Xor | NodeKind::Const0
                ))
                .then_some((n, self.mark[k] == 2))
            })
            .collect();
        self.clear_trail();
        Some(pat)
    }
}

/// Packs partial leaf assignments `(leaf_idx, val)` into `words` of 64 patterns over a seeded
/// random background, filling remaining empty bit slots with distance-1 neighbors
/// (`[@mishchenko06c, sec 3.1]`).
fn pack_partial_patterns(
    pats: &[Vec<(u32, bool)>],
    leaves: &[NodeId],
    words: u32,
    seed: u64,
) -> Patterns {
    let mut out = keyed(seed, leaves.iter().map(|n| u64::from(n.raw())), words);
    let w = words as usize;
    let total_slots = 64 * w;
    if total_slots == 0 || pats.is_empty() {
        return out;
    }
    let mut present = vec![0u64; leaves.len() * w];
    let mut slot_used = vec![false; total_slots];
    let mut cursor = 0usize;
    let mut packed: Vec<usize> = Vec::with_capacity(pats.len().min(total_slots));
    for (p_idx, pat) in pats.iter().enumerate() {
        let found = (0..total_slots).find_map(|off| {
            let b = (cursor + off) % total_slots;
            let (word_off, mask) = (b / 64, 1u64 << (b % 64));
            let ok = pat.iter().all(|&(li, val)| {
                let idx = li as usize * w + word_off;
                (present[idx] & mask) == 0 || out.bit(li, u32::try_from(b).unwrap_or(0)) == val
            });
            ok.then_some(b)
        });
        if let Some(b) = found {
            let (word_off, mask) = (b / 64, 1u64 << (b % 64));
            for &(li, val) in pat {
                present[li as usize * w + word_off] |= mask;
                let cell = &mut out.row_mut(li)[word_off];
                if val {
                    *cell |= mask;
                } else {
                    *cell &= !mask;
                }
            }
            slot_used[b] = true;
            cursor = (b + 1) % total_slots;
            packed.push(p_idx);
        }
    }
    if !packed.is_empty() {
        for (b2, used) in slot_used.iter().enumerate() {
            if *used {
                continue;
            }
            let p_idx = packed[b2 % packed.len()];
            let pat = &pats[p_idx];
            if pat.is_empty() {
                continue;
            }
            let flip_at = (b2 / packed.len()) % pat.len();
            let (word_off, mask) = (b2 / 64, 1u64 << (b2 % 64));
            for (k, &(li, val)) in pat.iter().enumerate() {
                let v = val ^ (k == flip_at);
                let cell = &mut out.row_mut(li)[word_off];
                if v {
                    *cell |= mask;
                } else {
                    *cell &= !mask;
                }
            }
        }
    }
    out
}

/// Converts node-indexed partial patterns into `cone.leaves()` indices.
fn map_to_leaves(leaves: &[NodeId], pats: &[Vec<(NodeId, bool)>]) -> Vec<Vec<(u32, bool)>> {
    pats.iter()
        .map(|pat| {
            pat.iter()
                .filter_map(|&(n, v)| {
                    leaves
                        .binary_search(&n)
                        .ok()
                        .and_then(|i| u32::try_from(i).ok())
                        .map(|li| (li, v))
                })
                .collect()
        })
        .collect()
}

/// Seen 0/1 flags (`0b01` = saw 0, `0b10` = saw 1) for colliding groups in one module.
struct ModSeen {
    groups: Vec<usize>,
    bits: Vec<u8>,
}

impl ModSeen {
    fn new(entries: &[(usize, u8)]) -> Self {
        let mut sorted = entries.to_vec();
        sorted.sort_unstable_by_key(|&(g, _)| g);
        sorted.dedup_by_key(|e| e.0);
        let mut groups = Vec::with_capacity(sorted.len());
        let mut bits = Vec::with_capacity(sorted.len());
        for (g, b) in sorted {
            groups.push(g);
            bits.push(b);
        }
        ModSeen { groups, bits }
    }

    fn get(&self, g: usize) -> u8 {
        self.groups.binary_search(&g).map_or(0, |i| self.bits[i])
    }

    fn set(&mut self, g: usize, v: u8) {
        if let Ok(i) = self.groups.binary_search(&g) {
            self.bits[i] = v;
        }
    }
}

/// Updates `seen` (`bit 0` = saw 0, `bit 1` = saw 1) and splits `classes` using `cone.run(pats)`.
/// Drops singleton classes (`len < 2`) and returns whether any class split.
fn refine_classes(
    grp: &Groups<'_>,
    cone: &ConeSim<'_>,
    pats: &Patterns,
    classes: &mut Vec<Vec<usize>>,
    seen_bits: &mut ModSeen,
) -> Result<bool, Diagnostic> {
    let vals = cone.run(pats)?;
    let words = pats.words();
    let before = classes.len();
    let before_total: usize = classes.iter().map(Vec::len).sum();
    let mut next: Vec<Vec<usize>> = Vec::with_capacity(before);
    for cls in classes.drain(..) {
        let mut buckets: BTreeMap<Vec<u64>, Vec<usize>> = BTreeMap::new();
        for g in cls {
            let en = grp.en(g);
            let mut row = Vec::with_capacity(words as usize);
            let mut seen = seen_bits.get(g);
            for w in 0..words {
                let word = vals.word(en, w).unwrap_or(0);
                if word != 0 {
                    seen |= 0b10;
                }
                if word != u64::MAX {
                    seen |= 0b01;
                }
                row.push(word);
            }
            seen_bits.set(g, seen);
            buckets.entry(row).or_default().push(g);
        }
        for sub in buckets.into_values() {
            if sub.len() >= 2 {
                next.push(sub);
            }
        }
    }
    next.sort_by_key(|c| c[0]);
    let after_total: usize = next.iter().map(Vec::len).sum();
    let changed = next.len() != before || after_total != before_total;
    *classes = next;
    Ok(changed)
}

/// Builds 16 words of mixed uniform + biased random patterns (8 uniform, 4 sparse-1 at p=1/8,
/// 4 sparse-0 at p=7/8) for colliding classes before guided simulation.
fn biased_patterns(cone: &ConeSim<'_>, seed: u64) -> Patterns {
    let leaves = cone.leaves();
    let words = 16usize;
    let mut rows = Vec::with_capacity(leaves.len() * words);
    let mut buf = [0u64; 16];
    let mut tmp = [0u64; 4];
    for n in leaves {
        let key = u64::from(n.raw());
        craft_sim::keyed_row(seed ^ BIASED_SALT, key, &mut buf[0..8]);
        craft_sim::keyed_row(seed ^ BIASED_SALT ^ 1, key, &mut buf[8..12]);
        craft_sim::keyed_row(seed ^ BIASED_SALT ^ 2, key, &mut tmp);
        for (d, &t) in buf[8..12].iter_mut().zip(&tmp) {
            *d &= t;
        }
        craft_sim::keyed_row(seed ^ BIASED_SALT ^ 3, key, &mut tmp);
        for (d, &t) in buf[8..12].iter_mut().zip(&tmp) {
            *d &= t;
        }
        craft_sim::keyed_row(seed ^ BIASED_SALT ^ 4, key, &mut buf[12..16]);
        craft_sim::keyed_row(seed ^ BIASED_SALT ^ 5, key, &mut tmp);
        for (d, &t) in buf[12..16].iter_mut().zip(&tmp) {
            *d |= t;
        }
        craft_sim::keyed_row(seed ^ BIASED_SALT ^ 6, key, &mut tmp);
        for (d, &t) in buf[12..16].iter_mut().zip(&tmp) {
            *d |= t;
        }
        rows.extend_from_slice(&buf);
    }
    Patterns::from_rows(16, rows).unwrap_or_else(|| leaf_patterns(cone, seed ^ BIASED_SALT, 16))
}

/// One node-indexed partial leaf assignment or SAT counterexample.
type LeafPat = Vec<(NodeId, bool)>;

/// Per-module initial colliding classes collected from S1 signatures.
#[derive(Default)]
struct ModInit {
    module: u32,
    classes: Vec<Vec<usize>>,
    seen: Vec<(usize, u8)>,
}

/// Per-module state and scratch buffers for S1 colliding-class refinement.
struct ModSlot<'a> {
    cone: ConeSim<'a>,
    module: BModuleId,
    classes: Vec<Vec<usize>>,
    seen: ModSeen,
    guided_done: bool,
    pats: Vec<LeafPat>,
    cexs: Vec<LeafPat>,
    err: Option<Diagnostic>,
}

/// Justifies one colliding group (alone when still constant in simulation, or against its class
/// representative).
fn justify_target(
    grp: &Groups<'_>,
    just: &mut Justifier<'_>,
    flags: &ModSeen,
    rep_opt: Option<usize>,
    g: usize,
    seed: u64,
) -> Option<LeafPat> {
    let en_g = grp.en(g);
    let g_seen = flags.get(g);
    match rep_opt {
        None => {
            let want = g_seen != 0b10;
            just.justify(&[(en_g, want)], seed)
        }
        Some(rep) => {
            let en_rep = grp.en(rep);
            if g_seen == 0b11 {
                just.justify(&[(en_g, true), (en_rep, false)], seed)
                    .or_else(|| just.justify(&[(en_rep, true), (en_g, false)], seed))
            } else {
                let want_g = g_seen != 0b10;
                just.justify(&[(en_g, want_g), (en_rep, !want_g)], seed)
                    .or_else(|| just.justify(&[(en_g, want_g)], seed))
                    .or_else(|| just.justify(&[(en_rep, want_g), (en_g, !want_g)], seed))
            }
        }
    }
}

/// Runs bounded backward justification across active colliding modules (`[@mishchenko05; @mishchenko06c]`).
fn guided_refine(
    ir: &BitIr,
    grp: &Groups<'_>,
    active: &mut Vec<ModSlot<'_>>,
    seed: u64,
) -> Result<(), Diagnostic> {
    for round in 0..GUIDED_ROUNDS {
        let mut jobs: Vec<(usize, Option<usize>, usize)> = Vec::new();
        for (mi, slot) in active.iter().enumerate() {
            if slot.guided_done || slot.classes.is_empty() {
                continue;
            }
            for cls in &slot.classes {
                let rep = cls[0];
                if slot.seen.get(rep) != 0b11 {
                    jobs.push((mi, None, rep));
                }
                for &m in &cls[1..] {
                    jobs.push((mi, Some(rep), m));
                }
            }
        }
        if jobs.is_empty() {
            break;
        }
        let round_seed = seed ^ GUIDED_SALT ^ u64::try_from(round).unwrap_or(0);
        let chunk_sz = jobs.len().div_ceil(16).clamp(32, 256);
        let generated: Vec<Vec<(usize, LeafPat)>> =
            try_map(&chunks(jobs.len(), chunk_sz), |_, &(lo, hi)| {
                let mut cur: Option<(usize, Justifier<'_>)> = None;
                let mut out = Vec::new();
                for &(mi, rep_opt, g) in &jobs[lo..hi] {
                    let just = match &mut cur {
                        Some((prev, j)) if *prev == mi => j,
                        _ => {
                            let j = Justifier::new(ir, active[mi].cone.index());
                            &mut cur.insert((mi, j)).1
                        }
                    };
                    let s = round_seed ^ mix(u64::try_from(g).unwrap_or(0).wrapping_add(1));
                    if let Some(p) = justify_target(grp, just, &active[mi].seen, rep_opt, g, s) {
                        out.push((mi, p));
                    }
                }
                Ok(out)
            })?;
        for (mi, p) in generated.into_iter().flatten() {
            active[mi].pats.push(p);
        }
        let bounds: Vec<usize> = (0..=active.len()).collect();
        for_ranges_mut(active, &bounds, |_, slots| {
            let slot = &mut slots[0];
            if slot.guided_done {
                return;
            }
            let pats_raw = std::mem::take(&mut slot.pats);
            if pats_raw.is_empty() {
                slot.guided_done = true;
                return;
            }
            let leaf_pats = map_to_leaves(slot.cone.leaves(), &pats_raw);
            let words = u32::try_from((leaf_pats.len() * 2).div_ceil(64).clamp(1, MAX_SIM_WORDS))
                .unwrap_or(1);
            let pats = pack_partial_patterns(&leaf_pats, slot.cone.leaves(), words, round_seed);
            match refine_classes(grp, &slot.cone, &pats, &mut slot.classes, &mut slot.seen) {
                Ok(changed) => {
                    if !changed || slot.classes.is_empty() {
                        slot.guided_done = true;
                    }
                }
                Err(e) => slot.err = Some(e),
            }
        });
        for slot in active.iter_mut() {
            if let Some(e) = slot.err.take() {
                return Err(e);
            }
        }
        active.retain(|s| !s.classes.is_empty());
    }
    Ok(())
}

/// One deterministic batch of equality proofs in one module.
struct EqBatch {
    module: BModuleId,
    pairs: Vec<(usize, usize)>,
    cost: u64,
}

/// Packs pairs `(rep, member)` in `module` into cost-balanced batches using a reusable stamp over
/// `ix` so pairs sharing a cone stay in one `SatCone`.
fn pack_eq_batches(
    ir: &BitIr,
    module: BModuleId,
    grp: &Groups<'_>,
    ix: &LocalIndex,
    pairs: &[(usize, usize)],
) -> Vec<EqBatch> {
    let target_pairs = if pairs.len() <= 32 {
        4
    } else if pairs.len() <= 128 {
        8
    } else {
        (pairs.len() / 16).clamp(16, 32)
    };
    let mut stamp = vec![0u32; ix.len()];
    let mut mark = 1u32;
    let mut out = Vec::new();
    let mut cur_pairs: Vec<(usize, usize)> = Vec::new();
    let mut cur_cost = 0u64;
    let mut cur_limit = BATCH_GATES;

    let new_gates = |stamp: &mut [u32], mark: u32, roots: [Lit; 2]| -> u64 {
        let mut added = 0u64;
        let mut stack = vec![roots[0].node(), roots[1].node()];
        while let Some(n) = stack.pop() {
            if n.raw() == 0 {
                continue;
            }
            let Some(k) = ix.get(n) else {
                continue;
            };
            if stamp[k] == mark {
                continue;
            }
            stamp[k] = mark;
            added += 1;
            if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                for f in ir.fanins(n) {
                    stack.push(f.node());
                }
            }
        }
        added
    };

    for &(rep, member) in pairs {
        let roots = [grp.en(rep), grp.en(member)];
        let mut added = new_gates(&mut stamp, mark, roots);
        if !cur_pairs.is_empty()
            && (cur_cost + added > cur_limit || cur_pairs.len() >= target_pairs)
        {
            out.push(EqBatch {
                module,
                pairs: std::mem::take(&mut cur_pairs),
                cost: cur_cost,
            });
            mark = mark.wrapping_add(1);
            if mark == 0 {
                stamp.fill(0);
                mark = 1;
            }
            cur_cost = 0;
            added = new_gates(&mut stamp, mark, roots);
        }
        if cur_pairs.is_empty() {
            cur_limit = BATCH_GATES.max(added.saturating_add(BATCH_GATES / 4));
        }
        cur_pairs.push((rep, member));
        cur_cost += added;
    }
    if !cur_pairs.is_empty() {
        out.push(EqBatch {
            module,
            pairs: cur_pairs,
            cost: cur_cost,
        });
    }
    out
}

/// Outcome of one pair in a SAT batch.
enum EqVerdict {
    Holds,
    Undecided,
    Refuted { cexs: Vec<Vec<(NodeId, bool)>> },
}

/// Evaluates one SAT batch on a single `SatCone`, retrying any `Exhausted` pair once on a fresh
/// `SatCone` if prior queries ran on the shared solver, and probing the opposite witness after
/// round 0 or when a constant-signature member did not flip.
fn run_eq_batch(
    ir: &BitIr,
    grp: &Groups<'_>,
    batch: &EqBatch,
    seen_bits: &ModSeen,
    probe_opp: bool,
    opts: &ShareOpts,
    job: &Job,
) -> Result<(Vec<EqVerdict>, u64), Diagnostic> {
    let mut cone = SatCone::new(ir, batch.module);
    let restrict = batch.pairs.len() > 1;
    let budget = opts.prove.budget;
    let child = job.child(None);
    let mut verdicts = Vec::with_capacity(batch.pairs.len());
    let mut extra_calls = 0u64;
    for &(rep, member) in &batch.pairs {
        let rel = Relation {
            m: batch.module,
            kind: RelKind::Equal,
            a: grp.en(rep),
            b: grp.en(member),
        };
        let (mut verdict, mut member_val) = cone.prove_relation(&rel, budget, restrict, &child)?;
        if verdict == Verdict::Undecided && cone.queries() > 1 {
            let (fresh_v, calls) = prove(ir, &rel, &opts.prove, &child)?;
            extra_calls += calls;
            verdict = fresh_v;
            member_val = None;
        }
        match verdict {
            Verdict::Holds => verdicts.push(EqVerdict::Holds),
            Verdict::Undecided | Verdict::Loop => verdicts.push(EqVerdict::Undecided),
            Verdict::Refuted { cex, .. } => {
                let mut cexs = vec![cex];
                let m_seen = seen_bits.get(member);
                let const_unflipped = m_seen != 0b11 && member_val == Some(m_seen == 0b10);
                if (probe_opp || const_unflipped)
                    && let Some(mv) = member_val
                {
                    let probe_budget = Budget::conflicts(
                        budget
                            .conflicts
                            .map_or(PROBE_CONFLICTS, |c| c.min(PROBE_CONFLICTS)),
                    );
                    match cone.probe_lits(
                        &[(rel.a, mv), (rel.b, !mv)],
                        probe_budget,
                        [rel.a, rel.b],
                        restrict,
                        &child,
                    )? {
                        Probe::Sat(alt_cex) => cexs.push(alt_cex),
                        Probe::Unsat if const_unflipped => {
                            if let Probe::Sat(alt_cex) = cone.probe_lits(
                                &[(rel.b, !mv)],
                                probe_budget,
                                [rel.a, rel.b],
                                restrict,
                                &child,
                            )? {
                                cexs.push(alt_cex);
                            }
                        }
                        Probe::Unsat | Probe::Exhausted => {}
                    }
                }
                verdicts.push(EqVerdict::Refuted { cexs });
            }
        }
    }
    Ok((verdicts, cone.queries() + extra_calls))
}

/// Accumulated outcomes of batched SAT equality rounds.
#[derive(Default)]
struct SatOut {
    classes: BTreeMap<usize, Vec<usize>>,
    open_pairs: Vec<(usize, usize)>,
    solver_calls: u64,
}

/// Runs batched SAT equality proofs and global CEX splitting across all active modules.
fn sat_refine(
    ir: &BitIr,
    grp: &Groups<'_>,
    active: &mut Vec<ModSlot<'_>>,
    opts: &ShareOpts,
    job: &Job,
    sat: &mut SatOut,
) -> Result<(), Diagnostic> {
    let mut r_idx = 0u64;
    while !active.is_empty() {
        let per_mod_batches = try_map(active, |mi, slot| {
            let mut pairs = Vec::new();
            for cls in &slot.classes {
                let rep = cls[0];
                for &member in &cls[1..] {
                    pairs.push((rep, member));
                }
            }
            Ok(
                pack_eq_batches(ir, slot.module, grp, slot.cone.index(), &pairs)
                    .into_iter()
                    .map(|b| (mi, b))
                    .collect::<Vec<_>>(),
            )
        })?;
        let all_batches: Vec<(usize, EqBatch)> = per_mod_batches.into_iter().flatten().collect();
        let probe_opp = r_idx >= 1;
        let done = try_map_costed(
            &all_batches,
            |(_, b)| b.cost,
            |_, (mi, b)| run_eq_batch(ir, grp, b, &active[*mi].seen, probe_opp, opts, job),
        )?;
        let mut refuted_by_mod: Vec<BTreeMap<usize, Vec<usize>>> =
            (0..active.len()).map(|_| BTreeMap::new()).collect();
        for ((mi, batch), (verdicts, calls)) in all_batches.iter().zip(done) {
            sat.solver_calls += calls;
            for (&(rep, member), v) in batch.pairs.iter().zip(verdicts) {
                match v {
                    EqVerdict::Holds => sat.classes.entry(rep).or_default().push(member),
                    EqVerdict::Undecided => sat.open_pairs.push((rep, member)),
                    EqVerdict::Refuted { cexs } => {
                        refuted_by_mod[*mi].entry(rep).or_default().push(member);
                        active[*mi].cexs.extend(cexs);
                    }
                }
            }
        }
        for (slot, ref_map) in active.iter_mut().zip(refuted_by_mod) {
            slot.classes = ref_map.into_values().filter(|m| m.len() >= 2).collect();
        }
        let bounds: Vec<usize> = (0..=active.len()).collect();
        for_ranges_mut(active, &bounds, |_, slots| {
            let slot = &mut slots[0];
            let cexs = std::mem::take(&mut slot.cexs);
            if slot.classes.is_empty() || cexs.is_empty() {
                return;
            }
            let chunk_cap = MAX_SIM_WORDS * 64;
            for (ci, chunk) in cexs.chunks(chunk_cap).enumerate() {
                if slot.classes.is_empty() {
                    break;
                }
                let leaf_cexs = map_to_leaves(slot.cone.leaves(), chunk);
                let words = u32::try_from(leaf_cexs.len().div_ceil(64).clamp(1, MAX_SIM_WORDS))
                    .unwrap_or(1);
                let cex_seed = opts.prove.seed
                    ^ CEX_SALT
                    ^ r_idx.wrapping_mul(GOLDEN)
                    ^ u64::try_from(ci).unwrap_or(0);
                let pats = pack_partial_patterns(&leaf_cexs, slot.cone.leaves(), words, cex_seed);
                if let Err(e) =
                    refine_classes(grp, &slot.cone, &pats, &mut slot.classes, &mut slot.seen)
                {
                    slot.err = Some(e);
                    return;
                }
            }
        });
        for slot in active.iter_mut() {
            if let Some(e) = slot.err.take() {
                return Err(e);
            }
        }
        active.retain(|s| !s.classes.is_empty());
        r_idx += 1;
    }
    Ok(())
}

/// Collects colliding S1 classes per module, builds their cached `ConeSim`, and runs initial
/// biased simulation in parallel across modules.
fn init_colliding_modules<'a>(
    ir: &'a BitIr,
    grp: &Groups<'_>,
    sigs: &[[u64; 4]],
    seed: u64,
) -> Result<Vec<ModSlot<'a>>, Diagnostic> {
    let total = grp.groups.len();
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

    let mut by_module: BTreeMap<u32, ModInit> = BTreeMap::new();
    let mut pos = 0usize;
    while pos < entries.len() {
        let e = entries[pos];
        let end = pos + entries[pos..].partition_point(|x| (x.family, x.sig) == (e.family, e.sig));
        if end - pos >= 2 {
            let m_raw = grp.first(e.group).m;
            let slot = by_module.entry(m_raw).or_insert_with(|| ModInit {
                module: m_raw,
                ..ModInit::default()
            });
            let mut cls = Vec::with_capacity(end - pos);
            for item in &entries[pos..end] {
                let g = item.group;
                let has_one = item.sig.iter().any(|&w| w != 0);
                let has_zero = item.sig.iter().any(|&w| w != u64::MAX);
                slot.seen
                    .push((g, (u8::from(has_one) << 1) | u8::from(has_zero)));
                cls.push(g);
            }
            slot.classes.push(cls);
        }
        pos = end;
    }
    drop(entries);

    let modules: Vec<ModInit> = by_module.into_values().collect();
    let slots = try_map(&modules, |_, init| {
        let module = BModuleId::new(init.module);
        let active_lits: Vec<Lit> = init
            .classes
            .iter()
            .flat_map(|c| c.iter().map(|&g| grp.en(g)))
            .collect();
        let cone = ConeSim::new(ir, module, &active_lits)?;
        let mut mod_classes = init.classes.clone();
        let mut flags = ModSeen::new(&init.seen);
        let bpats = biased_patterns(&cone, seed);
        refine_classes(grp, &cone, &bpats, &mut mod_classes, &mut flags)?;
        Ok((!mod_classes.is_empty()).then_some(ModSlot {
            cone,
            module,
            classes: mod_classes,
            seen: flags,
            guided_done: false,
            pats: Vec::new(),
            cexs: Vec::new(),
            err: None,
        }))
    })?;
    Ok(slots.into_iter().flatten().collect())
}

/// Computes the sharing of `groups` (see the module doc).
///
/// # Errors
/// The errors of the proofs (`SYN0912` for a cone on a loop, the errors of the check).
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
            let got = signatures(ir, BModuleId::new(m), &lits, opts.prove.seed)?;
            for (&i, s) in need.iter().zip(got) {
                sig[i - lo] = s;
            }
            at = end;
        }
        Ok(sig)
    })?
    .concat();

    // 2. S1: equal-enable classes refined by biased simulation, guided simulation, and batched SAT.
    let mut active = init_colliding_modules(ir, &grp, &sigs, opts.prove.seed)?;
    guided_refine(ir, &grp, &mut active, opts.prove.seed)?;
    let mut sat = SatOut::default();
    sat_refine(ir, &grp, &mut active, opts, job, &mut sat)?;
    out.solver_calls += sat.solver_calls;

    // A class is applied when it reaches the least width.
    let equal = |&(rep, member): &(usize, usize)| Relation {
        m: grp.module(rep),
        kind: RelKind::Equal,
        a: grp.en(rep),
        b: grp.en(member),
    };
    let len = |i: usize| groups[i].len;
    let mut extra: BTreeMap<usize, usize> = BTreeMap::new();
    let mut absorbed: BTreeSet<usize> = BTreeSet::new();
    for (rep, members) in sat.classes {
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
    for (rep, member) in sat.open_pairs {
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
            // A group with a found enable keeps no enable of its own to join with.
            if grp.has_found(small) {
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
            let module = grp.module(t.group);
            let mut cone = SatCone::new(ir, module);
            let restrict = t.cands.len() > 1;
            let child = job.child(None);
            let mut proved: Vec<usize> = Vec::new();
            let (mut open, mut extra_calls) = (false, 0u64);
            for &c in &t.cands {
                let rel = implies(grp, t.group, c);
                let (mut v, _) = cone.prove_relation(&rel, opts.prove.budget, restrict, &child)?;
                if v == Verdict::Undecided && cone.queries() > 1 {
                    let (fresh_v, asked) = prove(ir, &rel, &opts.prove, &child)?;
                    extra_calls += asked;
                    v = fresh_v;
                }
                match v {
                    Verdict::Holds => proved.push(c),
                    Verdict::Undecided => open = true,
                    Verdict::Refuted { .. } | Verdict::Loop => {}
                }
            }
            // The tightest enable: the fewest ones in the signature, ties by group index.
            let join = proved.into_iter().min_by_key(|&c| (ones(&sigs[c]), c));
            Ok(Answer {
                join,
                open,
                calls: cone.queries() + extra_calls,
            })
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

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, c, m"
)]
mod tests {
    use craft_bit::DffSpec;

    use super::*;
    use crate::clock_gating::Key;

    fn share_opts(conflicts: u64, implication: bool) -> ShareOpts {
        ShareOpts {
            min_width: 4,
            implication,
            max_candidates: 8,
            prove: CheckOpts {
                sim_words: 4,
                budget: Budget::conflicts(conflicts),
                escalation: 0,
                members: 1,
                local: false,
                seed: 1,
            },
        }
    }

    fn parity_pair(ir: &mut BitIr, m: BModuleId, prefix: &str, n: u32) -> (Lit, Lit) {
        let xs: Vec<Lit> = (0..n)
            .map(|i| ir.add_input(m, prefix, i).unwrap())
            .collect();
        let mut p1 = xs[0];
        for &x in &xs[1..] {
            p1 = ir.xor(m, p1, x, None).unwrap();
        }
        let mut p2 = xs[xs.len() - 1];
        for &x in xs[..xs.len() - 1].iter().rev() {
            p2 = ir.xor(m, p2, x, None).unwrap();
        }
        (p1, p2)
    }

    fn add_group(
        ir: &mut BitIr,
        m: BModuleId,
        clk: Lit,
        en: Lit,
        width: usize,
        keyed: &mut Vec<Keyed>,
        groups: &mut Vec<Group>,
    ) -> usize {
        let gi = groups.len();
        let at = keyed.len();
        for i in 0..width {
            let seq_id = ir.seq_count();
            let d = ir.add_input(m, &format!("ds{seq_id}"), 0).unwrap();
            let (seq, q) = ir
                .dff(
                    m,
                    DffSpec {
                        clk,
                        d,
                        en: Some(en),
                        async_ctrl: None,
                        sync_ctrl: None,
                    },
                    &format!("q{gi}_{i}"),
                    None,
                )
                .unwrap();
            keyed.push(Keyed {
                m: m.raw(),
                key: Key {
                    clk,
                    srst: None,
                    en,
                },
                node: q.node(),
                seq,
                found: crate::clock_gating::NOT_FOUND,
            });
        }
        groups.push(Group { at, len: width });
        gi
    }

    #[test]
    fn fresh_solver_fallback_recovers_batch_undecided_in_s1_and_s2() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let c0 = ir.add_input(m, "c0", 0).unwrap();
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let ab1 = ir.and(m, a, b, None).unwrap();
        let ab2 = ir.and(m, b, a, None).unwrap();
        let (p1, p2) = parity_pair(&mut ir, m, "px", 8);
        let g1_en = ir.and(m, c0, p1, None).unwrap();
        let s_en = ir.and(m, c0, p2, None).unwrap();

        let mut keyed = Vec::new();
        let mut groups = Vec::new();
        let mut lits = [(ab1, 4usize), (ab2, 4), (p1, 4), (p2, 4)];
        lits.sort_by_key(|&(l, _)| l);
        let mut idx_of = BTreeMap::new();
        for (l, w) in lits {
            let gi = add_group(&mut ir, m, clk, l, w, &mut keyed, &mut groups);
            idx_of.insert(l, gi);
        }
        let grp = Groups {
            keyed: &keyed,
            groups: &groups,
        };
        let gi_ab1 = idx_of[&ab1];
        let gi_ab2 = idx_of[&ab2];
        let gi_p1 = idx_of[&p1];
        let gi_p2 = idx_of[&p2];
        let job = Job::default();
        let opts_one = share_opts(1, false);

        // S1: single-pair batch (`queries() == 1`) does not call fresh fallback (`calls == 1`).
        let seen_all =
            ModSeen::new(&[(gi_ab1, 0b11), (gi_ab2, 0b11), (gi_p1, 0b11), (gi_p2, 0b11)]);
        let single_batch = EqBatch {
            module: m,
            pairs: vec![(gi_p1, gi_p2)],
            cost: 1,
        };
        let (sv, single_calls) =
            run_eq_batch(&ir, &grp, &single_batch, &seen_all, false, &opts_one, &job).unwrap();
        assert!(matches!(sv.as_slice(), [EqVerdict::Undecided]));
        assert_eq!(single_calls, 1);

        // S1: two-pair batch where pair 0 holds (`queries() == 1`) and pair 1 hits `Undecided` at
        // `queries() == 2 > 1`, triggering the fresh fallback (`calls == 3`).
        let multi_batch = EqBatch {
            module: m,
            pairs: vec![(gi_ab1, gi_ab2), (gi_p1, gi_p2)],
            cost: 1,
        };
        let (mv, multi_calls) =
            run_eq_batch(&ir, &grp, &multi_batch, &seen_all, false, &opts_one, &job).unwrap();
        assert!(matches!(
            mv.as_slice(),
            [EqVerdict::Holds, EqVerdict::Undecided]
        ));
        assert_eq!(multi_calls, 3);

        // S2 (`implied`): small group `s_en = c0 & p2` evaluates `[c0 (Holds, q=1), g1_en (Undecided,
        // q=2 -> fresh fallback +1)]` -> 3 calls in S2, joining `c0`.
        let mut s2_keyed = Vec::new();
        let mut s2_groups = Vec::new();
        let mut s2_lits = [(c0, 4usize), (g1_en, 4), (s_en, 1)];
        s2_lits.sort_by_key(|&(l, _)| l);
        let mut s2_idx = BTreeMap::new();
        for (l, w) in s2_lits {
            let gi = add_group(&mut ir, m, clk, l, w, &mut s2_keyed, &mut s2_groups);
            s2_idx.insert(l, gi);
        }
        let res = run(&ir, &s2_keyed, &s2_groups, &share_opts(1, true), &job).unwrap();
        assert_eq!(res.fates.get(&s2_idx[&s_en]), Some(&Fate::Joined));
        assert_eq!(
            res.joined.keys().copied().collect::<Vec<_>>(),
            [s2_idx[&c0]]
        );
        // S1 asks `(g1_en, s_en)` once (`1` call, undecided at `conflicts=0`); S2 asks 2
        // candidates plus 1 fresh fallback (`3` calls) -> 4 calls total.
        assert_eq!(res.solver_calls, 4);
    }

    #[test]
    fn justifier_handles_backtracking_over_and_false_and_respects_budget() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 1).unwrap();
        let ab = ir.and(m, a, b, None).unwrap();
        // `target = !(a & b) & a`: fanin[0] is `ab.not()`, fanin[1] is `a`.
        let target = ir.and(m, ab.not(), a, None).unwrap();
        let cone_nodes = LocalIndex::cone_nodes(&ir, m, [target].into_iter()).unwrap();
        let ix = LocalIndex::of_nodes(cone_nodes);
        let mut just = Justifier::new(&ir, &ix);
        // Find a seed that chooses `a = 0` first on `ab == 0`, forcing backtrack to `b = 0`.
        let seed_backtrack = (0..64u64)
            .find(|&s| mix(s ^ u64::from(ab.node().raw())) & 1 == 0)
            .unwrap();
        let mut pat = just.justify(&[(target, true)], seed_backtrack).unwrap();
        pat.sort_by_key(|&(n, _)| n);
        assert_eq!(pat, vec![(a.node(), true), (b.node(), false)]);

        // Five free binary `!(a_i & b_i)` choices (`2^5 = 32` combinations) ahead of unsatisfiable
        // `!(c & d) & (c & d)` exceed `MAX_JUSTIFY_BACKTRACKS` (16) and return `None`.
        let c = ir.add_input(m, "c", 0).unwrap();
        let d = ir.add_input(m, "d", 1).unwrap();
        let cd = ir.and(m, c, d, None).unwrap();
        let mut chain = ir.and(m, cd.not(), cd, None).unwrap();
        for i in 0..5u32 {
            let ai = ir.add_input(m, "ba", i).unwrap();
            let bi = ir.add_input(m, "bb", i).unwrap();
            let abi = ir.and(m, ai, bi, None).unwrap();
            chain = ir.and(m, abi.not(), chain, None).unwrap();
        }
        let cone2 = LocalIndex::cone_nodes(&ir, m, [chain].into_iter()).unwrap();
        let ix2 = LocalIndex::of_nodes(cone2);
        let mut just2 = Justifier::new(&ir, &ix2);
        assert!(just2.justify(&[(chain, true)], 7).is_none());
    }

    #[test]
    fn const_unflipped_probe_falls_back_to_single_literal_when_member_implies_rep() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let mut rep = Lit::TRUE;
        for i in 0..4u32 {
            let x = ir.add_input(m, "rx", i).unwrap();
            rep = ir.and(m, rep, x, None).unwrap();
        }
        let mut extra = Lit::TRUE;
        for i in 0..4u32 {
            let y = ir.add_input(m, "ry", i).unwrap();
            extra = ir.and(m, extra, y, None).unwrap();
        }
        let member = ir.and(m, rep, extra, None).unwrap();
        // `member` implies `rep` (`rep < member`), so `(rep = 0, member = 1)` is UNSAT.
        let mut keyed = Vec::new();
        let mut groups = Vec::new();
        let g_rep = add_group(&mut ir, m, clk, rep, 4, &mut keyed, &mut groups);
        let g_mem = add_group(&mut ir, m, clk, member, 4, &mut keyed, &mut groups);
        let grp = Groups {
            keyed: &keyed,
            groups: &groups,
        };
        // Both rare-1 (`0b01`): SAT finds `rep = 1, member = 0` (`const_unflipped = true`),
        // `(rep = 0, member = 1)` returns `Unsat`, fallback `(member = 1)` succeeds (`cexs.len() == 2`).
        let seen = ModSeen::new(&[(g_rep, 0b01), (g_mem, 0b01)]);
        let batch = EqBatch {
            module: m,
            pairs: vec![(g_rep, g_mem)],
            cost: 1,
        };
        let (verdicts, _) = run_eq_batch(
            &ir,
            &grp,
            &batch,
            &seen,
            false,
            &share_opts(1000, false),
            &Job::default(),
        )
        .unwrap();
        let [EqVerdict::Refuted { cexs }] = verdicts.as_slice() else {
            panic!("expected Refuted");
        };
        assert_eq!(cexs.len(), 2);
        let cone = ConeSim::new(&ir, m, &[member]).unwrap();
        let leaf_pats = map_to_leaves(cone.leaves(), cexs);
        let pats = pack_partial_patterns(&leaf_pats, cone.leaves(), 1, 1);
        let vals = cone.run(&pats).unwrap();
        assert_ne!(vals.word(member, 0).unwrap(), 0);
    }
}
