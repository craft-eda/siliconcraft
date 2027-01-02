//! Structural hashing of a module of the Bit IR, in two passes over the session of
//! `craft_bit::BitBody` in `Counts` mode, each written back by one [`craft_bit::BitBody::apply`]: pass 1
//! (this file) merges and folds in one levelised parallel sweep; pass 2 (`pass2.rs`) recovers the
//! XOR shapes and rehashes what the recovery changed, in rounds. [`strash_module`] runs both.
//!
//! # Method
//!
//! 1. Levels. The successor lists of the gate graph are built with atomics (count the readers of
//!    each gate, `exclusive_scan`, fill with atomic cursors), `craft_kernel::levels` (Kahn) gives the
//!    level of each node (a node without a level is on a loop: `BIT0103`), `craft_kernel::Waves` lists the nodes by
//!    wave, and the lists are dropped.
//! 2. Per wave, in order, in two phases over units cut by cost (`row_offsets`, `cost_ranges_by`
//!    with [`PHASE_TASK_COST`]: a gate costs 1 plus 1 for each operand that is a gate; a wave
//!    under `INLINE_WAVE` is one unit on the calling thread):
//!    - A: every gate is decided on the current operands (a literal is read through `rep`, the
//!      literal that an earlier wave replaced its node by; an AND operand that an earlier wave
//!      gave other operands is read from the side map) and folded: constants, equal operands,
//!      complements and the two-level identities of `fold_and_two_level` (ABC `Aig_And`,
//!      Brummayer and Biere), `fold_xor` (mockturtle `create_xor`). An inner AND of an XOR shape
//!      that pass 2 recovers (`shape_inners`, found on the rows before the sweep) keeps its
//!      operands: of the two-level rules it takes only the folds to a literal, because the
//!      substitution rule would undo the shape; pass 2 decides these gates again once no shape
//!      is left to recover (a shape whose other inner AND folds to a literal is gone by then). A fold to a literal sets
//!      `rep`. A gate with a key offers it to the striped table of the session
//!      (`find_or_insert_min`) as a pending entry (bit 31 set, above every entry of an earlier
//!      wave), so the lowest gate of the wave keeps it and an entry of an earlier wave stays.
//!    - B: the gate is decided again (the state it reads is that of earlier waves, so the answer
//!      is the same and no buffer the width of a wave is kept), and the holder of its key is read.
//!      The holder is the representative: the first gate in topological order, that is the
//!      minimum (wave, local id), the rule of ABC and mockturtle, where the first node made in a
//!      topological build wins. A loser sets `rep` to the holder with its own polarity. The winner
//!      clears the pending bit; a set polarity of an XOR winner is a self-flip (`rep` is its own
//!      complement); an AND winner whose fold changed its operands (the substitution rule) writes
//!      them to the side map, so the gates of later waves read what its row will hold.
//! 3. Write back. A parallel scan over blocks of ids lists the replaced gates, the rows that get
//!    operands and the self-flips, and one `apply` writes them, recounts the references, sweeps
//!    the gates that nothing reads and keeps the roles of arithmetic regions on the node that
//!    takes over. The table that the pass filled is the session's table at commit.
//!
//! Folds read the operands of an AND operand only inside its region: `fanins(n)` is `None` when
//! the tag of `n` is not the tag of the gate (the keys already keep regions apart).
//!
//! # Serial parts and bounds
//!
//! Serial: the fork and join of each wave (O(1)), the narrow waves of `levels` and of the sweep
//! (inherently ordered: a wave needs the one before; a flat body has a narrow tail), the
//! concatenation of the per-block lists of the write-back (edit-sized: a copy of what changed)
//! and the stores of the report. Everything else is per level, node or block.
//!
//! Memory for `n` local ids, in bytes a node. Peak while the levels are built: the offsets 4 and
//! the items 8 of the successor lists (two operands at most), the in-degrees 4 and the levels 4
//! inside `levels`: 20 (the counters and `plain` are gone by then; while the lists are filled
//! the counters 4, `plain` 4 and the offsets 4 are alive, then the items 8). While the waves are
//! made: the levels 4, the order 4 and the sort scratch 4. Steady: the waves 8, `rep` 4, `moved`
//! 1/8, `inners` 1/8, the side map (edit-sized), the table of the session (19 to 39 a gate) and
//! the lists of the write-back and of the held gates (edit-sized, 4 to 12 bytes an edit). Per
//! running thread: one unit of at most `PHASE_TASK_COST` plus one gate of cost.

#![allow(
    clippy::cast_possible_truncation,
    reason = "local ids and edge counts are below MAX_NODES, which is below 2^31"
)]

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use craft_api::diag::Diagnostic;
use craft_bit::flat::{Par, split_parts};
use craft_bit::hash::Striped;
use craft_bit::{
    Applied, ApplyFaults, BIT0007, BIT0103, Batch, BitBody, BitIr, Counts, PassView, View,
};
use craft_kernel::levels::INLINE_WAVE;
use craft_kernel::{Csr, Waves, cost_ranges_by, exclusive_scan, levels, map_range, row_offsets};

mod pass2;
pub use pass2::{Pass2Report, StrashRun, strash_module, strash_module_with};

use crate::net::Prices;
use crate::network::LocalLit;
use crate::strash::{Fold, StrashKey, fold_and, fold_and_two_level, fold_xor, xor_shape};

/// Entries of the table made in the current wave carry this bit (ids are below `MAX_NODES`, which
/// is below 2^31), so every entry of an earlier wave is below them.
const PENDING: u32 = 1 << 31;

/// The cost of one unit of a phase of pass 1, in the units of the cost of a gate (one, plus one
/// for each operand that is a gate). A unit of that cost is a fold, a table probe under a lock
/// and the reads of the operands of the operands: about 60 ns on `layered:1048576` at one thread,
/// some twenty times the unit that `craft_kernel::TASK_COST` assumes (tens of microseconds for
/// 16 384). `TASK_COST` itself made tasks of about 4096 gates, so a wave of 16 384 gates had
/// three or four tasks and most threads waited at the end of each phase. A sixteenth of it makes
/// tasks of about 256 gates (some 60 us), dozens for each wide wave. A function of the costs
/// only, never of the thread count.
pub const PHASE_TASK_COST: u64 = craft_kernel::TASK_COST / 16;

/// Ids of a block of the write-back scan.
const BLOCK: usize = 16_384;

/// A parallel map and a parallel split of a slice over the pool of `craft_kernel`, for the calls of
/// `craft-bit` that take a [`Par`]. The result does not depend on the thread count.
#[derive(Copy, Clone, Debug, Default)]
pub struct KernelPar;

impl Par for KernelPar {
    fn map<R: Send, F: Fn(usize) -> R + Sync>(&self, n: usize, f: F) -> Vec<R> {
        map_range(n, f)
    }

    fn parts_mut<T: Send, R: Send, F: Fn(usize, &mut [T]) -> R + Sync>(
        &self,
        data: &mut [T],
        bounds: &[usize],
        f: F,
    ) -> Vec<R> {
        let parts: Vec<Mutex<Option<&mut [T]>>> = split_parts(data, bounds)
            .into_iter()
            .map(|p| Mutex::new(Some(p)))
            .collect();
        map_range(parts.len(), |k| {
            let taken = parts[k]
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            f(k, taken.unwrap_or_default())
        })
    }
}

/// Settings of the pass. The defaults are the ones of the flow; the other values are for tests.
#[derive(Copy, Clone, Debug)]
pub struct StrashOpts {
    /// Fold with the two-level identities of `Aig_And` (`fold_and_two_level`), else only the
    /// trivial cases (`fold_and`: the `strash` command of ABC).
    pub two_level: bool,
    /// The cost of one unit of a wave ([`PHASE_TASK_COST`] by default).
    pub task_cost: u64,
    /// A wave of fewer nodes runs on the calling thread (`INLINE_WAVE` by default).
    pub inline_wave: usize,
    /// The prices of an AND and of an XOR that decide whether a three-AND XOR shape is recovered
    /// (pass 2): the gain is `and2 * (1 + private inner ANDs) - xor2`, the unit prices by default
    /// (a gate count).
    pub prices: Prices,
}

impl Default for StrashOpts {
    fn default() -> Self {
        StrashOpts {
            two_level: true,
            task_cost: PHASE_TASK_COST,
            inline_wave: INLINE_WAVE,
            prices: Prices::unit(),
        }
    }
}

/// Faults of the pass for the tests: each turns off one rule.
#[doc(hidden)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of a test hook, each turns one rule off"
)]
#[derive(Copy, Clone, Debug, Default)]
pub struct StrashFaults {
    /// The highest gate of a key is the representative.
    pub max_id_wins: bool,
    /// A fold to the constant 0 gives the constant 1.
    pub wrong_constant: bool,
    /// Only the trivial folds of an AND, whatever `StrashOpts::two_level` says.
    pub two_level_off: bool,
    /// The operands of an operand are read in another region too.
    pub fold_across_tags: bool,
    /// Gates of different regions share a key.
    pub merge_across_tags: bool,
    /// A later gate reads the row of an AND the fold changed, not what the fold gave it.
    pub side_map_unread: bool,
    /// An XOR winner whose operands carry an odd polarity is not flipped.
    pub drop_self_flip: bool,
    /// The polarity of an XOR is dropped (a fold or a key).
    pub xor_polarity_lost: bool,
    /// A gate of a region (a tag other than 0) is neither folded nor hashed (what the pass that
    /// skipped the array regions did).
    pub skip_regions: bool,
    /// Pass 2 recovers a shape whose inner AND holds a role.
    pub recover_with_roles: bool,
    /// Pass 2 does not move the role references with the replacements it decides.
    pub pins_not_moved: bool,
    /// Pass 2 prices every inner AND as private, so a shape with shared inner ANDs is recovered.
    pub price_ignores_sharing: bool,
    /// Pass 2 also replaces the shared inner ANDs of a recovered shape by the XOR.
    pub recover_shared: bool,
    /// Pass 2 does not rehash the readers of the nodes it replaced.
    pub no_rehash: bool,
    /// Pass 2 stops after its first round of recoveries.
    pub single_recovery_round: bool,
    /// Pass 2 makes a gate made again whenever it is decided again, even when its operands only
    /// changed to lower ids.
    pub made_always_remade: bool,
    /// Pass 1 gives an inner AND of an XOR shape that pass 2 recovers the operands of the
    /// substitution rule, which undoes the shape.
    pub substitute_shape_inners: bool,
    /// Pass 2 does not decide again the gates that pass 1 held.
    pub held_not_decided_again: bool,
    /// Pass 2 does not decide again the readers of a gate that took other operands when it
    /// decided a held gate again.
    pub readers_of_substituted_not_decided: bool,
    /// The faults of `apply` (the sweep, the roles).
    pub apply: ApplyFaults,
}

/// What the pass did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Pass1Report {
    /// The waves (levels of the gate graph, including the one of the sources).
    pub waves: u32,
    /// Gates that folded to a literal.
    pub folded: u32,
    /// Gates that lost their key to the first gate in topological order.
    pub merged: u32,
    /// AND gates whose operands the fold changed (the substitution rule).
    pub substituted: u32,
    /// XOR gates that are the complement of their row (a self-flip).
    pub flipped: u32,
    /// The phases (two for each wave) that were cut into more than one task.
    pub split_phases: u32,
    /// The tasks of those phases.
    pub tasks: u64,
    /// The write-back.
    pub applied: Applied,
}

/// The state of a run, read by every task.
struct Run<'a> {
    view: PassView<'a>,
    table: Striped<'a>,
    /// For each node, the literal it is read as now (itself when nothing replaced it).
    rep: Vec<AtomicU32>,
    /// The AND gates whose operands the fold changed, as bits.
    moved: Vec<AtomicU64>,
    /// The inner ANDs of the XOR shapes of the rows that pass 2 recovers, as bits
    /// ([`shape_inners`]): the two-level folds give them no other operands. Empty when the
    /// two-level folds are off.
    inners: Vec<AtomicU64>,
    /// The operands of those gates (the key operands), in shards by id.
    side: Vec<Mutex<BTreeMap<u32, [u32; 2]>>>,
    opts: StrashOpts,
    faults: StrashFaults,
    /// The phases that were cut into more than one task, and the tasks of those.
    split: AtomicU32,
    tasks: AtomicU64,
}

const SIDE_SHARDS: usize = 64;

impl Run<'_> {
    /// Whether node `l` is a gate.
    #[inline]
    fn is_gate(&self, l: u32) -> bool {
        l != 0 && self.view.fanin_lits(l).is_some()
    }

    /// The literal `l` is read as now.
    #[inline]
    fn t(&self, l: u32) -> u32 {
        self.rep[(l >> 1) as usize].load(Ordering::Relaxed) ^ (l & 1)
    }

    fn is_inner(&self, n: u32) -> bool {
        !self.faults.substitute_shape_inners
            && self
                .inners
                .get((n / 64) as usize)
                .is_some_and(|w| w.load(Ordering::Relaxed) >> (n % 64) & 1 == 1)
    }

    fn is_moved(&self, n: u32) -> bool {
        self.moved[(n / 64) as usize].load(Ordering::Relaxed) >> (n % 64) & 1 == 1
    }

    fn set_moved(&self, n: u32, ops: [u32; 2]) {
        self.moved[(n / 64) as usize].fetch_or(1 << (n % 64), Ordering::Relaxed);
        self.side[n as usize % SIDE_SHARDS]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(n, ops);
    }

    fn side_ops(&self, n: u32) -> Option<[u32; 2]> {
        self.side[n as usize % SIDE_SHARDS]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&n)
            .copied()
    }

    /// The operands that the AND `n` has now, in literal order: the key operands when a fold gave
    /// it other ones, else its row read through `rep`.
    fn and_ops(&self, n: u32) -> [LocalLit; 2] {
        let [a, b] = if self.is_moved(n) && !self.faults.side_map_unread {
            self.side_ops(n).unwrap_or([0, 0])
        } else {
            let [a, b] = self.view.fanin_lits(n).unwrap_or([0, 0]);
            [self.t(a), self.t(b)]
        };
        [LocalLit::from_raw(a.min(b)), LocalLit::from_raw(a.max(b))]
    }

    /// What the gate `g` is on its current operands: a literal, or the key and polarity of the
    /// gate. `None` for a node that is no gate.
    fn decide(&self, g: u32) -> Option<Fold> {
        self.decide_with(g, true)
    }

    /// Whether the guard kept the operands of the gate `g` that stays: a marked inner AND whose
    /// two-level folds give it other operands. Its operands are those of earlier waves, so the
    /// answer after the sweep is the one of its wave.
    fn held(&self, g: u32) -> bool {
        if !self.is_inner(g) || self.rep[g as usize].load(Ordering::Relaxed) != g << 1 {
            return false;
        }
        match (self.decide_with(g, false), self.decide_with(g, true)) {
            (Some(Fold::Gate { key: a, .. }), Some(Fold::Gate { key: b, .. })) => a != b,
            _ => false,
        }
    }

    /// [`Run::decide`], with the guard on the inner ANDs of shapes or without it.
    fn decide_with(&self, g: u32, guard: bool) -> Option<Fold> {
        let tag = self.view.tag(g);
        if self.faults.skip_regions && tag != 0 {
            return None;
        }
        let f = match self.view.view(g) {
            View::And([a, b]) => {
                let (x, y) = (LocalLit::from_raw(self.t(a)), LocalLit::from_raw(self.t(b)));
                let fan = |n: u32| -> Option<[LocalLit; 2]> {
                    if n == 0 {
                        return None;
                    }
                    let is_and = matches!(self.view.view(n), View::And(_));
                    let same = self.faults.fold_across_tags || self.view.tag(n) == tag;
                    (is_and && same).then(|| self.and_ops(n))
                };
                let f = if self.opts.two_level && !self.faults.two_level_off {
                    match fold_and_two_level(x, y, tag, &fan) {
                        // an inner AND of a shape keeps its operands; the folds to a literal stay
                        Fold::Gate { .. } if guard && self.is_inner(g) => fold_and(x, y, tag),
                        f => f,
                    }
                } else {
                    fold_and(x, y, tag)
                };
                match f {
                    Fold::Lit(l) if self.faults.wrong_constant && l == LocalLit::FALSE => {
                        Fold::Lit(LocalLit::TRUE)
                    }
                    f => f,
                }
            }
            View::Xor([a, b]) => {
                let (x, y) = (LocalLit::from_raw(self.t(a)), LocalLit::from_raw(self.t(b)));
                match fold_xor(x, y, tag) {
                    Fold::Lit(l) if self.faults.xor_polarity_lost => {
                        Fold::Lit(LocalLit::new(l.node(), false))
                    }
                    Fold::Gate { key, .. } if self.faults.xor_polarity_lost => {
                        Fold::Gate { key, flip: false }
                    }
                    f => f,
                }
            }
            _ => return None,
        };
        Some(self.share_regions(f))
    }

    /// The fault that makes gates of other regions share a key.
    fn share_regions(&self, f: Fold) -> Fold {
        match f {
            Fold::Gate { key, flip } if self.faults.merge_across_tags && key.tag() != 0 => {
                let [a, b] = key.fanins();
                let key = if key.is_xor() {
                    StrashKey::xor(a, b, 0).0
                } else {
                    StrashKey::and(a, b, 0)
                };
                Fold::Gate { key, flip }
            }
            f => f,
        }
    }

    /// The id as the table orders it: the fault reverses the order.
    #[inline]
    fn enc(&self, g: u32) -> u32 {
        if self.faults.max_id_wins {
            (PENDING - 1) - g
        } else {
            g
        }
    }

    /// The id of an entry of the table, with the pending bit and the fault undone.
    #[inline]
    fn dec(&self, e: u32) -> u32 {
        self.enc(e & !PENDING)
    }

    /// Phase A of one gate: a literal sets `rep`, a key is offered as pending. Returns whether
    /// the gate folded to a literal.
    fn phase_a(&self, g: u32) -> bool {
        match self.decide(g) {
            Some(Fold::Lit(l)) => {
                self.rep[g as usize].store(l.raw(), Ordering::Relaxed);
                true
            }
            Some(Fold::Gate { key, .. }) => {
                self.table
                    .find_or_insert_min(key.raw(), self.enc(g) | PENDING);
                false
            }
            None => false,
        }
    }

    /// Phase B of one gate: the winner of the key and what the gate becomes. Returns (loser,
    /// substituted, flipped).
    fn phase_b(&self, g: u32) -> (bool, bool, bool) {
        if self.rep[g as usize].load(Ordering::Relaxed) != g << 1 {
            return (false, false, false);
        }
        let Some(Fold::Gate { key, flip }) = self.decide(g) else {
            return (false, false, false);
        };
        let held = self.table.get(&key.raw()).map_or(g, |h| self.dec(h));
        if held != g {
            self.rep[g as usize].store(held << 1 | u32::from(flip), Ordering::Relaxed);
            return (true, false, false);
        }
        // the winner: the entry loses its pending bit
        self.table.offer_min(key.raw(), self.enc(g));
        let mut substituted = false;
        if !key.is_xor() {
            let [x, y] = key.fanins();
            let want = [x.raw(), y.raw()];
            if let View::And([a, b]) = self.view.view(g) {
                let (p, q) = (self.t(a), self.t(b));
                if want != [p.min(q), p.max(q)] {
                    self.set_moved(g, want);
                    substituted = true;
                }
            }
        }
        if flip && !self.faults.drop_self_flip {
            self.rep[g as usize].store(g << 1 | 1, Ordering::Relaxed);
        }
        (false, substituted, flip)
    }

    /// The cost of a gate for the cut of a wave: itself and each operand that is a gate.
    fn cost(&self, g: u32) -> u32 {
        match self.view.fanin_lits(g) {
            Some([a, b]) if g != 0 => {
                1 + u32::from(self.is_gate(a >> 1)) + u32::from(self.is_gate(b >> 1))
            }
            _ => 0,
        }
    }

    /// Runs `f` over the units of a wave and gives the results in unit order.
    fn units<R: Send>(&self, nodes: &[u32], f: impl Fn(&[u32]) -> R + Sync) -> Vec<R> {
        if nodes.len() < self.opts.inline_wave {
            return vec![f(nodes)];
        }
        // a cost that does not fit `u32` (more than a billion gates in one wave) is one unit
        let Some(prefix) = row_offsets(nodes.len(), |i| self.cost(nodes[i])) else {
            return vec![f(nodes)];
        };
        let ranges = cost_ranges_by(&prefix, self.opts.task_cost);
        if ranges.len() > 1 {
            self.split.fetch_add(1, Ordering::Relaxed);
            self.tasks.fetch_add(ranges.len() as u64, Ordering::Relaxed);
        }
        map_range(ranges.len(), |k| f(&nodes[ranges[k].clone()]))
    }
}

/// The readers of every gate: the successor lists of the gate graph (edges from an operand that
/// is a gate to the gate that reads it), built with atomics: count the readers of each gate,
/// `exclusive_scan`, fill with atomic cursors. The order inside a row depends on the timing;
/// nothing reads a row in order. Parallel in every step.
pub(crate) fn reader_csr(view: PassView<'_>) -> Csr<u32> {
    let n = view.id_bound() as usize;
    let is_gate = |l: u32| l != 0 && view.fanin_lits(l).is_some();
    let nblocks = n.div_ceil(BLOCK);
    // the edges (operand, gate) of every gate, in blocks of ids
    let each_edge = |f: &(dyn Fn(u32, u32) + Sync)| {
        let _ = map_range(nblocks, |b| {
            for g in (b * BLOCK).max(1) as u32..((b + 1) * BLOCK).min(n) as u32 {
                if let Some([x, y]) = view.fanin_lits(g) {
                    for o in [x >> 1, y >> 1] {
                        if is_gate(o) {
                            f(o, g);
                        }
                    }
                }
            }
        });
    };
    let counts: Vec<AtomicU32> = map_range(n, |_| AtomicU32::new(0));
    each_edge(&|o, _| {
        counts[o as usize].fetch_add(1, Ordering::Relaxed);
    });
    let plain: Vec<u32> = map_range(n, |i| counts[i].load(Ordering::Relaxed));
    // at most two edges for each gate and ids are below 2^31, so the total fits `u32`
    #[allow(
        clippy::expect_used,
        reason = "at most 2n edges and n is below 2^31, so the scan cannot overflow"
    )]
    let offsets = exclusive_scan(&plain).expect("at most 2n edges fit u32");
    drop(plain);
    // the counters are reused as cursors
    let _ = map_range(n, |i| counts[i].store(0, Ordering::Relaxed));
    let items: Vec<AtomicU32> = map_range(offsets[n] as usize, |_| AtomicU32::new(0));
    each_edge(&|o, g| {
        let at = offsets[o as usize] + counts[o as usize].fetch_add(1, Ordering::Relaxed);
        items[at as usize].store(g, Ordering::Relaxed);
    });
    drop(counts);
    let csr = Csr {
        items: map_range(items.len(), |i| items[i].load(Ordering::Relaxed)),
        offsets,
    };
    drop(items);
    csr
}

/// The levels of the gate graph of the session: the successor lists are built with atomics and
/// dropped when the waves are made. Parallel in every step.
fn waves_of(view: PassView<'_>) -> Result<Waves, Diagnostic> {
    let n = view.id_bound() as usize;
    let succ = reader_csr(view);
    let lv = levels(n, &succ, || Ok(()))?;
    drop(succ);
    if lv.done() != n as u64 {
        return Err(Diagnostic::new(
            BIT0103,
            "the gates of the module make a loop".to_owned(),
        ));
    }
    Ok(Waves::new(&lv))
}

/// Whether pass 2 recovers an XOR shape with `private` inner ANDs that nothing else reads: the
/// three ANDs (or the top and the private ones) are worth more than the XOR under `prices`.
pub(crate) fn recovery_pays(prices: Prices, private: usize) -> bool {
    #[allow(clippy::cast_precision_loss, reason = "a count of at most two")]
    let gain = prices.and2 * (1.0 + private as f64) - prices.xor2;
    gain > 0.0
}

/// The inner ANDs of the XOR shapes (`xor_shape`) of the rows of the session that pass 2
/// recovers by its own rule (no inner AND holds a role, `recovery_pays` on the inner ANDs that
/// only the top reads), as bits by id. Pass 1 gives these no other operands: the substitution
/// rule keeps the gate count of the AND it rewrites, but on an inner AND it undoes the shape, so
/// pass 2 cannot recover it and the XOR stays three ANDs. Parallel over blocks of ids; a bit is
/// set with `fetch_or`, so the result does not depend on the order.
fn shape_inners<B: std::borrow::BorrowMut<BitIr> + Sync>(
    body: &BitBody<B, Counts>,
    opts: StrashOpts,
) -> Vec<AtomicU64> {
    let n = body.id_bound() as usize;
    let bits: Vec<AtomicU64> = map_range(n.div_ceil(64), |_| AtomicU64::new(0));
    let roles: Vec<u32> = body.role_holders().into_iter().map(|(l, _)| l).collect();
    let _ = map_range(n.div_ceil(BLOCK), |b| {
        for t in (b * BLOCK).max(1) as u32..((b + 1) * BLOCK).min(n) as u32 {
            let View::And([a, c]) = body.view(t) else {
                continue;
            };
            let tag = body.tag(t);
            let fan = |m: u32| -> Option<[LocalLit; 2]> {
                match body.view(m) {
                    View::And([x, y]) if m != 0 && body.tag(m) == tag => {
                        Some([LocalLit::from_raw(x.min(y)), LocalLit::from_raw(x.max(y))])
                    }
                    _ => None,
                }
            };
            let Some(s) = xor_shape([LocalLit::from_raw(a), LocalLit::from_raw(c)], &fan) else {
                continue;
            };
            if s.inner.iter().any(|i| roles.binary_search(i).is_ok()) {
                continue;
            }
            let private = s.inner.iter().filter(|&&i| body.refs(i) == 1).count();
            if recovery_pays(opts.prices, private) {
                for i in s.inner {
                    bits[(i / 64) as usize].fetch_or(1 << (i % 64), Ordering::Relaxed);
                }
            }
        }
    });
    bits
}

/// The edits of the write-back scan of one block of ids.
#[derive(Default)]
struct BlockEdits {
    replace: Vec<(u32, u32)>,
    set_ops: Vec<(u32, [u32; 2])>,
    flips: Vec<u32>,
    held: Vec<u32>,
}

impl Run<'_> {
    /// The edits of the gates `lo..hi`, from the final `rep`.
    fn block_edits(&self, lo: u32, hi: u32) -> BlockEdits {
        let mut out = BlockEdits::default();
        for g in lo.max(1)..hi {
            if !self.is_gate(g) {
                continue;
            }
            let r = self.rep[g as usize].load(Ordering::Relaxed);
            if r >> 1 != g {
                out.replace.push((g, r));
                continue;
            }
            if self.held(g) {
                out.held.push(g);
            }
            match self.view.view(g) {
                View::Xor([a, b]) if r & 1 == 1 => {
                    out.flips.push(g);
                    out.set_ops.push((g, [self.t(a) & !1, self.t(b) & !1]));
                }
                View::And(_) if self.is_moved(g) => {
                    if let Some(ops) = self.side_ops(g) {
                        out.set_ops.push((g, ops));
                    }
                }
                _ => {}
            }
        }
        out
    }
}

/// Pass 1 with the faults of the tests (the two passes are only run together, by
/// [`strash_module`]: pass 2 reads the gates that pass 1 held).
///
/// # Errors
///
/// `BIT0007` for a session whose table is not empty, `BIT0103` for a loop, `BIT0101` for a batch
/// that `apply` refuses (nothing is written then).
#[cfg_attr(not(feature = "testing"), allow(dead_code, reason = "a test hook"))]
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the one `Par`, as in every pass of the crate"
)]
pub(crate) fn strash_pass1_with<B: std::borrow::BorrowMut<BitIr> + Sync>(
    body: &mut BitBody<B, Counts>,
    par: &KernelPar,
    opts: StrashOpts,
    faults: StrashFaults,
) -> Result<Pass1Report, Diagnostic> {
    strash_pass1_held(body, par, opts, faults).map(|(r, _)| r)
}

/// [`strash_pass1_with`], and the gates whose operands the guard on the inner ANDs of shapes
/// kept, ascending: [`pass2::strash_pass2_with`] decides them again once no shape is left to recover.
///
/// # Errors
///
/// As [`strash_pass1_with`].
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the one `Par`, as in every pass of the crate"
)]
pub(crate) fn strash_pass1_held<B: std::borrow::BorrowMut<BitIr> + Sync>(
    body: &mut BitBody<B, Counts>,
    par: &KernelPar,
    opts: StrashOpts,
    faults: StrashFaults,
) -> Result<(Pass1Report, Vec<u32>), Diagnostic> {
    let mut report = Pass1Report::default();
    if body.table_len() != 0 {
        return Err(Diagnostic::new(
            BIT0007,
            "strash pass 1 needs the empty table of a fresh `open_counts` session".to_owned(),
        ));
    }
    // without the two-level folds nothing changes the operands of an inner AND: no scan
    let inners = if opts.two_level && !faults.two_level_off {
        shape_inners(body, opts)
    } else {
        Vec::new()
    };
    let (batch, held) = {
        let (view, table) = body.pass_view();
        let n = view.id_bound() as usize;
        let waves = waves_of(view)?;
        report.waves = u32::try_from(waves.len()).unwrap_or(u32::MAX);
        let run = Run {
            view,
            table,
            rep: map_range(n, |l| AtomicU32::new((l as u32) << 1)),
            moved: map_range(n.div_ceil(64), |_| AtomicU64::new(0)),
            inners,
            side: (0..SIDE_SHARDS)
                .map(|_| Mutex::new(BTreeMap::new()))
                .collect(),
            opts,
            faults,
            split: AtomicU32::new(0),
            tasks: AtomicU64::new(0),
        };
        for w in 0..waves.len() {
            let nodes = waves.wave(w);
            let folded: u32 = run
                .units(nodes, |c| {
                    c.iter().map(|&g| u32::from(run.phase_a(g))).sum::<u32>()
                })
                .into_iter()
                .sum();
            report.folded += folded;
            for (loser, subst, flip) in run.units(nodes, |c| {
                c.iter().fold((0_u32, 0_u32, 0_u32), |acc, &g| {
                    let (l, s, f) = run.phase_b(g);
                    (
                        acc.0 + u32::from(l),
                        acc.1 + u32::from(s),
                        acc.2 + u32::from(f),
                    )
                })
            }) {
                report.merged += loser;
                report.substituted += subst;
                report.flipped += flip;
            }
        }
        drop(waves);
        report.split_phases = run.split.load(Ordering::Relaxed);
        report.tasks = run.tasks.load(Ordering::Relaxed);
        let blocks = map_range(n.div_ceil(BLOCK), |b| {
            run.block_edits((b * BLOCK) as u32, ((b + 1) * BLOCK).min(n) as u32)
        });
        let mut batch = Batch::default();
        let mut held = Vec::new();
        for b in blocks {
            batch.replace.extend(b.replace);
            batch.set_ops.extend(b.set_ops);
            batch.self_flips.extend(b.flips);
            held.extend(b.held);
        }
        (batch, held)
    };
    report.applied = body.apply_with(par, &batch, faults.apply)?;
    Ok((report, held))
}

/// The passes alone, for the tests: `strash_pass1_held` then `strash_pass2_with` with the list it
/// gave is [`strash_module_with`]; any other composition (no held gates) is not the pass.
#[cfg(feature = "testing")]
#[doc(hidden)]
pub mod hooks {
    use craft_api::diag::Diagnostic;
    use craft_bit::{BitBody, BitIr, Counts};

    use super::{KernelPar, Pass1Report, Pass2Report, StrashFaults, StrashOpts};

    /// Pass 1 alone.
    ///
    /// # Errors
    ///
    /// As the pass.
    pub fn strash_pass1_with<B: std::borrow::BorrowMut<BitIr> + Sync>(
        body: &mut BitBody<B, Counts>,
        par: &KernelPar,
        opts: StrashOpts,
        faults: StrashFaults,
    ) -> Result<Pass1Report, Diagnostic> {
        super::strash_pass1_with(body, par, opts, faults)
    }

    /// Pass 1 alone, and the gates it held.
    ///
    /// # Errors
    ///
    /// As the pass.
    pub fn strash_pass1_held<B: std::borrow::BorrowMut<BitIr> + Sync>(
        body: &mut BitBody<B, Counts>,
        par: &KernelPar,
        opts: StrashOpts,
        faults: StrashFaults,
    ) -> Result<(Pass1Report, Vec<u32>), Diagnostic> {
        super::strash_pass1_held(body, par, opts, faults)
    }

    /// Pass 2 alone, over the gates that pass 1 held.
    ///
    /// # Errors
    ///
    /// As the pass.
    pub fn strash_pass2_with<B: std::borrow::BorrowMut<BitIr> + Sync>(
        body: &mut BitBody<B, Counts>,
        par: &KernelPar,
        opts: StrashOpts,
        faults: StrashFaults,
        held: &[u32],
    ) -> Result<Pass2Report, Diagnostic> {
        super::pass2::strash_pass2_with(body, par, opts, faults, held)
    }
}
