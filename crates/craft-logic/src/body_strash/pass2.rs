//! Structural hashing of a module of the Bit IR, pass 2: XOR recovery to a fixed point, in rounds
//! sized by the edits, over the session that pass 1 left (see `body_strash.rs`), written back by
//! one [`craft_bit::BitBody::apply`].
//!
//! # Method
//!
//! A three-AND XOR shape is a top AND `!p & !q` over two ANDs `p = x & y` and
//! `q = !x & !y` (`xor_shape`, ABC `Aig_ObjIsExorType`); it is `x ^ y`. The reader lists of the
//! hashed body are built once with atomics (`reader_csr`). Round 0 finds the candidate tops with
//! a parallel scan over the ids, the only O(n) step of the pass. Then, until a round recovers
//! nothing:
//!
//! 1. Recovery. Every candidate top is decided on the state of the end of the last round, so the
//!    decisions are independent. A shape is refused when an inner AND holds a role (a current
//!    holder: a role moves with the replacements of the pass). An inner AND is private when
//!    nothing but the top reads it (its count is 1, role references included) and it has the tag
//!    of the top. The shape is recovered when `and2 * (1 + private) - xor2` is positive under
//!    `StrashOpts::prices`.
//! 2. Offer. A recovered top offers the key of its XOR to the striped table of the session as a
//!    pending entry (bit 31, above every entry that stays), with the lowest-id rule. The top that
//!    holds the key makes the XOR (ids from the order of the makers, one id for each, so a count
//!    and a scan; the XOR takes the tag of its top and the origin of the first top); the other
//!    tops, and the tops whose key an XOR already holds, are replaced by the holder. A gate made
//!    that is decided again stays when its operands are unchanged or changed to nodes below its
//!    own id with an even parity; else it is made again (a made gate reads lower ids only).
//! 3. Steps, until nothing is left to replace. A step takes the replacements of the last offer:
//!    - the readers of the replaced nodes (reader lists plus the readers added by earlier
//!      replacements, sorted and deduplicated) lose the table key they hold;
//!    - a replaced gate gives -1 to each of its operands, its count (readers, slots and roles)
//!      goes to its replacement, and the role references move;
//!    - a gate that nothing reads any more is removed in frontiers, claimed by the call of
//!      `fetch_sub` that takes the count to 0; its key leaves the table and it gives -1 to each
//!      operand (mockturtle `take_out_node`, ABC `Abc_AigDeleteNode`);
//!    - the readers are decided again with the folds of pass 1 on their new operands (in the
//!      step after the last round, also the gates that pass 1 kept from the two-level
//!      identities as inner ANDs of shapes) and offered to the table in the same way: a gate
//!      that folds or loses its key is replaced by the literal or the holder, and an XOR whose
//!      operands now carry an odd number of complements makes a fresh XOR (the row of a made
//!      gate is never complemented, so no gate is flipped by this pass).
//!
//!    The replacements that the offer finds are the input of the next step, so a merge that a
//!    recovery causes cascades through its readers one level a step. The candidates of the next
//!    round are the gates that were decided again, their readers, and the readers of an AND whose
//!    count fell to 1.
//!
//! The pass keeps the references (`refs`, atomic deltas: new operands +1, old operands -1, a
//! replaced node passes its count to its replacement) and the table itself. At the end one
//! `apply` carries the replacements (resolved to their final literals), the rows of the XOR gates
//! whose operands changed, the made gates and the killed gates to the session; it recounts the
//! references and sweeps, and debug builds assert that the counts kept by the pass equal the
//! recount of the session.
//!
//! # Serial parts and bounds
//!
//! Serial: the fork and join of each phase (O(1)); the concatenation of the per-task lists (a
//! copy of 4 bytes an item, also of the first candidate list, which is design-sized) and the
//! extension of the arrays by the nodes made, the moves of the role map and the side map of the
//! substitutions (all edit-sized: the nodes made, the roles of the module, the substituted
//! gates). The sorts and the deduplication are parallel (`craft_kernel::sort_by_key`, units of
//! `UNIT` items); the readers that replacements and
//! made gates add go to a map in shards by node that tasks fill in parallel (the order inside a
//! node depends on the timing, and every reader of the map sorts). The levels of the cascade (a
//! merge whose readers merge) are inherently ordered. Everything else is per task of `UNIT`
//! items or per block of ids. Output is identical at any thread count: every claim set is
//! sorted, every winner is the lowest id, and the made ids follow the order of the makers.
//!
//! Memory for `n` local ids, in bytes a node: the reader lists 12 (offsets 4, items 8 for two
//! operands, 4 more while they are built), a copy of the references 4 (`refs`, read from the
//! session once and kept by atomic deltas), the replacements 4, the dead bits 1/8 and the table of
//! the session (as in pass 1). These four arrays are made once, with the size of the session, and
//! never grow: the replacements, references and removed flags of the gates made are in arrays of
//! their own (`mlg`, `mrefs`, `mdead`, 12 bytes for each gate made), so no array of the size of
//! the session is ever copied. Edit-sized: the claim sets, the made rows (20 bytes each), the
//! added readers and the lists of the final batch. Debug builds also build `kept` (8 bytes for
//! each node, for the check of the counts). Per running thread: one unit of `UNIT` items and
//! their lists.

#![allow(
    clippy::cast_possible_truncation,
    reason = "local ids and edge counts are below MAX_NODES, which is below 2^31"
)]

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use craft_api::diag::Diagnostic;
use craft_bit::hash::{Key, Striped};
use craft_bit::{Applied, Batch, BitBody, BitIr, Counts, NewGate, PassView, View};
use craft_kernel::{Csr, map_range, sort_by_key};

use super::{
    BLOCK, KernelPar, PENDING, Pass1Report, StrashFaults, StrashOpts, reader_csr, recovery_pays,
    strash_pass1_held,
};
use crate::network::LocalLit;
use crate::strash::{Fold, StrashKey, XorShape, fold_and, fold_and_two_level, fold_xor, xor_shape};

/// Items of one task of a round (the sets of a round are sized by the edits).
const UNIT: usize = 256;

/// Shards of the map of the added readers, by node: tasks add readers in parallel, each under the
/// lock of its shard.
const ADDED_SHARDS: usize = 256;

/// Sorts and deduplicates `v`, both in parallel: the sort is `craft_kernel::sort_by_key`, and the
/// deduplication keeps in every unit of `UNIT` items the items that differ from the one before
/// them (the unit reads one item of the unit before), then joins the units in order. A list of
/// at most two units is done on the calling thread.
fn sort_dedup(v: &mut Vec<u32>) {
    sort_by_key(v, |&x| x);
    if v.len() <= 2 * UNIT {
        v.dedup();
        return;
    }
    let src = &v[..];
    let parts = chunks(src.len(), |r| {
        r.filter(|&i| i == 0 || src[i] != src[i - 1])
            .map(|i| src[i])
            .collect::<Vec<u32>>()
    });
    let mut out = Vec::with_capacity(parts.iter().map(Vec::len).sum());
    for p in parts {
        out.extend(p);
    }
    *v = out;
}

/// What pass 2 did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Pass2Report {
    /// Rounds that recovered a shape.
    pub rounds: u32,
    /// Steps (a batch of replacements with the rehash of the readers).
    pub steps: u32,
    /// Tops replaced by an XOR (made, or already there).
    pub recovered: u32,
    /// Gates that lost their key to another gate after a change of their operands.
    pub merged: u32,
    /// Gates that folded to a literal after a change of their operands.
    pub folded: u32,
    /// XOR gates made (by a recovery, or for an XOR that an operand polarity changed).
    pub made: u32,
    /// AND gates that read other operands after a fold (the substitution rule).
    pub substituted: u32,
    /// Gates removed because nothing reads them any more.
    pub swept: u32,
    /// The write-back.
    pub applied: Applied,
}

/// What both passes did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StrashRun {
    /// Pass 1.
    pub pass1: Pass1Report,
    /// Pass 2.
    pub pass2: Pass2Report,
}

/// A gate that reads other operands than it did: the gate, the operands it read, the operands it
/// reads (both as literals in order).
type Subst = (u32, [u32; 2], [u32; 2]);

/// What an offer found about its items: indices of the gates that make an XOR, of those that
/// lose their key, and the gates that stay but read other operands.
#[derive(Default)]
struct Classes {
    makers: Vec<usize>,
    losers: Vec<usize>,
    substs: Vec<Subst>,
}

/// A gate made by the pass: an XOR over uncomplemented operands, lower literal first.
#[derive(Copy, Clone, Debug)]
struct MadeRow {
    ops: [u32; 2],
    tag: u32,
    /// The gate of the session whose origin it takes.
    src: u32,
}

/// Runs `f` over the ranges of `n` items in units of [`UNIT`]; the results are in range order.
fn chunks<R: Send>(n: usize, f: impl Fn(Range<usize>) -> R + Sync) -> Vec<R> {
    map_range(n.div_ceil(UNIT), |c| f(c * UNIT..((c + 1) * UNIT).min(n)))
}

/// The state of the pass.
struct P2<'a> {
    view: PassView<'a>,
    table: Striped<'a>,
    /// The local ids of the session when the pass opened; the gates made have ids from here.
    n0: u32,
    /// The gate readers of the rows of the session.
    csr: Csr<u32>,
    /// For each node of the session, the literal it is read as now (itself when nothing replaced
    /// it). Sized once by the nodes of the session; the gates made have `mlg`.
    lg: Vec<AtomicU32>,
    /// The gates of the session that were removed because nothing reads them (bits).
    dead: Vec<AtomicU64>,
    /// The references on each node of the session (a copy of the counters, kept by the pass).
    refs: Vec<AtomicU32>,
    /// The same three for the gates made, one entry for each (edit-sized, so no array of the
    /// size of the session ever grows): replacement, removed (0 or 1), references.
    mlg: Vec<AtomicU32>,
    mdead: Vec<AtomicU32>,
    mrefs: Vec<AtomicU32>,
    made: Vec<MadeRow>,
    /// Readers that a replacement added: node, readers (edit-sized), in shards by node. The
    /// order of the readers of a node depends on the timing; every reader of the map sorts.
    added: Vec<Mutex<BTreeMap<u32, Vec<u32>>>>,
    /// The AND gates whose operands a fold changed (the substitution rule of `Aig_And`): the
    /// operands, in literal order (edit-sized).
    side: BTreeMap<u32, [u32; 2]>,
    /// The gates that took other operands since the list was last taken (edit-sized).
    substituted: Vec<u32>,
    /// The role references: node, count.
    pins: BTreeMap<u32, u32>,
    opts: StrashOpts,
    faults: StrashFaults,
    rep: Pass2Report,
}

impl P2<'_> {
    #[inline]
    fn bound(&self) -> u32 {
        self.n0 + self.mlg.len() as u32
    }

    /// The cell of the replacement of node `n`.
    #[inline]
    fn lg_of(&self, n: u32) -> &AtomicU32 {
        if n < self.n0 {
            &self.lg[n as usize]
        } else {
            &self.mlg[(n - self.n0) as usize]
        }
    }

    /// The cell of the references of node `n`.
    #[inline]
    fn refs_of(&self, n: u32) -> &AtomicU32 {
        if n < self.n0 {
            &self.refs[n as usize]
        } else {
            &self.mrefs[(n - self.n0) as usize]
        }
    }

    #[inline]
    fn is_dead(&self, n: u32) -> bool {
        if n >= self.n0 {
            return self.mdead[(n - self.n0) as usize].load(Ordering::Relaxed) == 1;
        }
        self.dead[(n / 64) as usize].load(Ordering::Relaxed) >> (n % 64) & 1 == 1
    }

    /// Marks `n` dead; true for the call that did.
    #[inline]
    fn kill(&self, n: u32) -> bool {
        if n >= self.n0 {
            return self.mdead[(n - self.n0) as usize].swap(1, Ordering::AcqRel) == 0;
        }
        self.dead[(n / 64) as usize].fetch_or(1 << (n % 64), Ordering::AcqRel) >> (n % 64) & 1 == 0
    }

    /// The literal `l` is read as now: the chain of replacements to its end.
    #[inline]
    fn t(&self, l: u32) -> u32 {
        let mut x = l;
        loop {
            let r = self.lg_of(x >> 1).load(Ordering::Relaxed);
            if r == (x >> 1) << 1 {
                return x;
            }
            x = r ^ (x & 1);
        }
    }

    /// What node `n` is, from the rows of the session or the gates made.
    #[inline]
    fn gate(&self, n: u32) -> View {
        if n < self.n0 {
            self.view.view(n)
        } else {
            View::Xor(self.made[(n - self.n0) as usize].ops)
        }
    }

    #[inline]
    fn tag(&self, n: u32) -> u32 {
        if n < self.n0 {
            self.view.tag(n)
        } else {
            self.made[(n - self.n0) as usize].tag
        }
    }

    /// Whether the node is a gate (not the constant): its kind (true for an XOR) and its row
    /// operands.
    #[inline]
    fn row(&self, n: u32) -> Option<(bool, [u32; 2])> {
        if n == 0 {
            return None;
        }
        match self.gate(n) {
            View::And(o) => Some((false, o)),
            View::Xor(o) => Some((true, o)),
            _ => None,
        }
    }

    /// Whether `n` is a gate that nothing replaced or removed.
    #[inline]
    fn live(&self, n: u32) -> bool {
        n < self.bound()
            && self.row(n).is_some()
            && self.lg_of(n).load(Ordering::Relaxed) == n << 1
            && !self.is_dead(n)
    }

    /// The kind and the operands of a gate as they read now, the lower literal first.
    #[inline]
    fn cur(&self, n: u32) -> Option<(bool, [u32; 2])> {
        let (x, o) = self.row(n)?;
        let o = if x || self.side.is_empty() {
            o
        } else {
            self.side.get(&n).copied().unwrap_or(o)
        };
        let (a, b) = (self.t(o[0]), self.t(o[1]));
        Some((x, [a.min(b), a.max(b)]))
    }

    /// The key the table holds for the gate: its current operands.
    fn key_now(&self, n: u32) -> Option<Key> {
        let (x, [a, b]) = self.cur(n)?;
        let (a, b) = (LocalLit::from_raw(a), LocalLit::from_raw(b));
        let tag = self.tag(n);
        Some(if x {
            StrashKey::xor(a, b, tag).0.raw()
        } else {
            StrashKey::and(a, b, tag).raw()
        })
    }

    /// The shard of the added readers of node `n`.
    fn added_of(&self, n: u32) -> std::sync::MutexGuard<'_, BTreeMap<u32, Vec<u32>>> {
        self.added[n as usize % ADDED_SHARDS]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Adds `readers` to the readers of node `n`.
    fn add_readers(&self, n: u32, readers: &[u32]) {
        if !readers.is_empty() {
            self.added_of(n)
                .entry(n)
                .or_default()
                .extend_from_slice(readers);
        }
    }

    /// The readers of `n`: the rows of the session and the readers that replacements added.
    fn readers_of(&self, n: u32, out: &mut Vec<u32>) {
        if n < self.n0 {
            out.extend_from_slice(self.csr.row(n as usize));
        }
        if let Some(v) = self.added_of(n).get(&n) {
            out.extend_from_slice(v);
        }
    }

    /// One reference on `o` goes: a node whose count falls to 0 goes to `zero`, an AND whose
    /// count falls to 1 to `two`.
    fn dec(&self, o: u32, zero: &mut Vec<u32>, two: &mut Vec<u32>) {
        let prev = self.refs_of(o).fetch_sub(1, Ordering::AcqRel);
        debug_assert!(prev >= 1, "the count of node {o} went below 0");
        if prev == 1 {
            if self.row(o).is_some() {
                zero.push(o);
            }
        } else if prev == 2 && matches!(self.row(o), Some((false, _))) {
            two.push(o);
        }
    }

    /// The XOR of two literals, with the fault that drops the polarity.
    fn xor_fold(&self, x: LocalLit, y: LocalLit, tag: u32) -> Fold {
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

    /// The operands of the AND `m` for the two-level folds and the shapes: `None` for a node
    /// that is no live AND or has another region tag than `tag`.
    fn and_fanins(&self, m: u32, tag: u32) -> Option<[LocalLit; 2]> {
        if !self.live(m) {
            return None;
        }
        let (x, o) = self.cur(m)?;
        let same = self.faults.fold_across_tags || self.tag(m) == tag;
        (!x && same).then(|| [LocalLit::from_raw(o[0]), LocalLit::from_raw(o[1])])
    }

    /// What the gate `g` is on its current operands: the folds of pass 1 (`fold_and_two_level` or
    /// `fold_and`, `fold_xor`).
    fn decide(&self, g: u32) -> Option<Fold> {
        let tag = self.tag(g);
        if self.faults.skip_regions && tag != 0 {
            return None;
        }
        let (xor, [a, b]) = self.cur(g)?;
        let (x, y) = (LocalLit::from_raw(a), LocalLit::from_raw(b));
        Some(if xor {
            self.xor_fold(x, y, tag)
        } else if self.opts.two_level && !self.faults.two_level_off {
            fold_and_two_level(x, y, tag, &|m| self.and_fanins(m, tag))
        } else {
            fold_and(x, y, tag)
        })
    }

    /// The XOR shape of the AND `t` on its current operands, inside its region.
    fn shape(&self, t: u32) -> Option<XorShape> {
        let (false, [a, b]) = self.cur(t)? else {
            return None;
        };
        let tag = self.tag(t);
        if self.faults.skip_regions && tag != 0 {
            return None;
        }
        let fan = |m: u32| self.and_fanins(m, tag);
        xor_shape([LocalLit::from_raw(a), LocalLit::from_raw(b)], &fan)
    }

    /// Round 0: the live ANDs that are the top of a shape, ascending. Parallel over blocks of
    /// ids.
    fn scan(&self) -> Vec<u32> {
        let blocks = map_range((self.n0 as usize).div_ceil(BLOCK), |b| {
            ((b * BLOCK).max(1) as u32..(((b + 1) * BLOCK) as u32).min(self.n0))
                .filter(|&g| self.live(g) && self.shape(g).is_some())
                .collect::<Vec<u32>>()
        });
        blocks.into_iter().flatten().collect()
    }

    /// The decisions for the candidates `cand` (ascending): the tops to replace with what their
    /// XOR is, ascending by node, and the number of tops.
    fn recoveries(&self, cand: &[u32]) -> (Vec<(u32, Fold)>, u32) {
        let parts = chunks(cand.len(), |r| {
            let mut out: Vec<(u32, Fold)> = Vec::new();
            for &t in &cand[r] {
                if !self.live(t) {
                    continue;
                }
                let Some(s) = self.shape(t) else { continue };
                let tag = self.tag(t);
                let inner = s.inner;
                let held = inner.iter().any(|i| self.pins.contains_key(i));
                if held && !self.faults.recover_with_roles {
                    continue;
                }
                let private = |i: u32| self.refs_of(i).load(Ordering::Relaxed) == 1;
                let n_private = if self.faults.price_ignores_sharing {
                    2
                } else {
                    inner.iter().filter(|&&i| private(i)).count()
                };
                if !recovery_pays(self.opts.prices, n_private) {
                    continue;
                }
                let f = self.xor_fold(s.x, s.y, tag);
                out.push((t, f));
                if self.faults.recover_shared {
                    let plain = match f {
                        Fold::Gate { key, .. } => Fold::Gate { key, flip: false },
                        lit @ Fold::Lit(_) => lit,
                    };
                    out.extend(inner.iter().filter(|&&i| !private(i)).map(|&i| (i, plain)));
                }
            }
            out
        });
        let mut items: Vec<(u32, Fold)> = parts.into_iter().flatten().collect();
        let tops = items.len() as u32;
        // a node twice (a top that is also the inner AND of another): the first
        items.sort_by_key(|e| e.0);
        items.dedup_by_key(|e| e.0);
        (items, tops)
    }

    /// `k` more nodes: replacements at the identity, no references, not dead.
    fn grow(&mut self, k: usize) {
        let b = self.mlg.len();
        let n0 = self.n0 as usize;
        self.mlg
            .extend((b..b + k).map(|i| AtomicU32::new(((n0 + i) as u32) << 1)));
        self.mdead.extend((0..k).map(|_| AtomicU32::new(0)));
        self.mrefs.extend((0..k).map(|_| AtomicU32::new(0)));
    }

    /// Phases A and B of an offer: a literal is an answer, a key is offered as pending, and the
    /// holder of a pending key that can stay clears the bit. Returns the literal answers, the
    /// makers and the losers (as indices of `items`) and the stayers that read other operands.
    fn offer_keys(&self, items: &[(u32, Fold)]) -> (Vec<(u32, u32)>, Classes) {
        let n0 = self.n0;
        let lits: Vec<Vec<(u32, u32)>> = chunks(items.len(), |r| {
            let mut v = Vec::new();
            for &(g, f) in &items[r] {
                match f {
                    Fold::Lit(l) => v.push((g, l.raw())),
                    Fold::Gate { key, .. } => {
                        self.table.find_or_insert_min(key.raw(), g | PENDING);
                    }
                }
            }
            v
        });
        let cls: Vec<Classes> = chunks(items.len(), |r| {
            let mut c = Classes::default();
            for i in r {
                let (g, Fold::Gate { key, flip }) = items[i] else {
                    continue;
                };
                if self.table.get(&key.raw()) != Some(g | PENDING) {
                    c.losers.push(i);
                    continue;
                }
                // a gate of the session stays when its kind is the key's and no complement is
                // odd; a gate made also needs every operand below its own id (`apply` makes a
                // gate from lower ids only), else it is made again
                let [kx, ky] = key.fanins();
                let below =
                    g < n0 || (!self.faults.made_always_remade && kx.node() < g && ky.node() < g);
                let stays = below && !flip && self.row(g).is_some_and(|(x, _)| x == key.is_xor());
                if !stays {
                    c.makers.push(i);
                    continue;
                }
                self.table.offer_min(key.raw(), g);
                // the gate holds the key of other operands than it reads (the substitution
                // rule): it reads them from now on
                let want = [kx.raw(), ky.raw()];
                if !key.is_xor()
                    && let Some((_, now)) = self.cur(g)
                    && now != want
                {
                    c.substs.push((g, now, want));
                }
            }
            c
        });
        let mut all = Classes::default();
        for c in cls {
            all.makers.extend(c.makers);
            all.losers.extend(c.losers);
            all.substs.extend(c.substs);
        }
        (lits.into_iter().flatten().collect(), all)
    }

    /// Phase C of an offer: the gates the makers make, one for each, with the ids in the order of
    /// the makers; the made gate takes the key from the pending maker. Returns what each maker is
    /// replaced by.
    fn make_gates(&mut self, items: &[(u32, Fold)], makers: &[usize]) -> Vec<(u32, u32)> {
        let n0 = self.n0;
        let base = self.bound();
        self.grow(makers.len());
        // one row for each maker, in the order of the makers (every maker holds a gate key)
        let parts = {
            let me = &*self;
            chunks(makers.len(), |r| {
                let mut v = Vec::with_capacity(r.len());
                for k in r {
                    let (g, Fold::Gate { key, flip }) = items[makers[k]] else {
                        continue;
                    };
                    let id = base + k as u32;
                    let [x, y] = key.fanins();
                    let src = if g < n0 {
                        g
                    } else {
                        me.made[(g - n0) as usize].src
                    };
                    for o in [x, y] {
                        me.refs_of(o.node()).fetch_add(1, Ordering::Relaxed);
                        me.add_readers(o.node(), &[id]);
                    }
                    let row = MadeRow {
                        ops: [x.raw().min(y.raw()), x.raw().max(y.raw())],
                        tag: key.tag(),
                        src,
                    };
                    v.push((row, (g, id << 1 | u32::from(flip))));
                }
                v
            })
        };
        let mut out = Vec::with_capacity(makers.len());
        for (row, e) in parts.into_iter().flatten() {
            self.made.push(row);
            out.push(e);
        }
        let _ = chunks(makers.len(), |r| {
            for k in r {
                if let (_, Fold::Gate { key, .. }) = items[makers[k]] {
                    self.table.offer_min(key.raw(), base + k as u32);
                }
            }
        });
        out
    }

    /// Phase D of an offer: the losers read the final holder of their key.
    fn read_holders(&self, items: &[(u32, Fold)], losers: &[usize]) -> Vec<(u32, u32)> {
        let lost: Vec<Vec<(u32, u32)>> = chunks(losers.len(), |r| {
            let mut v = Vec::new();
            for k in r {
                let (g, Fold::Gate { key, flip }) = items[losers[k]] else {
                    continue;
                };
                if let Some(h) = self.table.get(&key.raw()) {
                    debug_assert_eq!(h & PENDING, 0, "a pending entry after the offer");
                    v.push((g, h << 1 | u32::from(flip)));
                }
            }
            v
        });
        lost.into_iter().flatten().collect()
    }

    /// Offers the keys of the gates in `items` (ascending by node) to the table and says what
    /// each becomes, as (node, literal it is replaced by), ascending by node. A gate that holds
    /// its key and is a gate of the session of the kind of the key stays and is not listed; a
    /// gate that holds the key of an XOR it is not (a top, or an XOR that needs a polarity) makes
    /// the XOR; the others are replaced by the holder.
    fn offer(&mut self, items: &[(u32, Fold)], rehash: bool) -> (Vec<(u32, u32)>, Vec<Subst>) {
        let (mut out, cls) = self.offer_keys(items);
        let n_lits = out.len() as u32;
        out.extend(self.make_gates(items, &cls.makers));
        let lost = self.read_holders(items, &cls.losers);
        if rehash {
            self.rep.folded += n_lits;
            self.rep.merged += lost.len() as u32;
        }
        self.rep.made += cls.makers.len() as u32;
        self.rep.substituted += cls.substs.len() as u32;
        out.extend(lost);
        sort_by_key(&mut out, |e| e.0);
        // a fold can name an operand that is replaced in the same batch: follow it, so that no
        // replacement names a node of the batch
        let first = &out;
        let out: Vec<(u32, u32)> = chunks(first.len(), |r| {
            first[r]
                .iter()
                .map(|&(n, mut l)| {
                    while let Ok(i) = first.binary_search_by_key(&(l >> 1), |x| x.0) {
                        l = first[i].1 ^ (l & 1);
                    }
                    (n, l)
                })
                .collect::<Vec<_>>()
        })
        .into_iter()
        .flatten()
        .collect();
        (out, cls.substs)
    }

    /// The live readers of `nodes` that are not in `nodes`, ascending, and with the two-level
    /// folds the readers of those: a fold reads the operands of an operand, so a gate whose
    /// operand got new operands is decided again.
    fn claim(&self, nodes: &[u32]) -> Vec<u32> {
        let ring = |from: &[u32]| -> Vec<u32> {
            let parts = chunks(from.len(), |r| {
                let mut v = Vec::new();
                for &n in &from[r] {
                    self.readers_of(n, &mut v);
                }
                v
            });
            let mut all: Vec<u32> = parts.into_iter().flatten().collect();
            sort_dedup(&mut all);
            let all = &all;
            chunks(all.len(), |r| {
                all[r]
                    .iter()
                    .copied()
                    .filter(|g| nodes.binary_search(g).is_err() && self.live(*g))
                    .collect::<Vec<u32>>()
            })
            .into_iter()
            .flatten()
            .collect::<Vec<u32>>()
        };
        let mut first = ring(nodes);
        if self.opts.two_level && !self.faults.two_level_off {
            let mut second = ring(&first);
            first.append(&mut second);
            sort_dedup(&mut first);
        }
        first
    }

    /// Removes the gates that nothing reads, from `zero` (nodes whose count fell to 0) and, in
    /// frontiers, the gates that only they read. A node in `keep` (ascending) is left alone: it
    /// is about to be replaced. `two` gets the ANDs whose count fell to 1.
    fn sweep(&mut self, zero: Vec<u32>, keep: &[u32], two: &mut Vec<u32>) {
        if self.faults.apply.no_sweep {
            return;
        }
        let mut frontier = zero;
        frontier.sort_unstable();
        frontier.dedup();
        let unread = |me: &Self, g: u32| {
            me.live(g)
                && me.refs_of(g).load(Ordering::Relaxed) == 0
                && keep.binary_search(&g).is_err()
        };
        frontier.retain(|&g| unread(self, g));
        while !frontier.is_empty() {
            let me = &*self;
            let parts = chunks(frontier.len(), |r| {
                let (mut next, mut t2) = (Vec::new(), Vec::new());
                for &g in &frontier[r] {
                    if !me.kill(g) {
                        continue;
                    }
                    if let Some(k) = me.key_now(g) {
                        me.table.remove_if(&k, g);
                    }
                    if let Some((_, ops)) = me.cur(g) {
                        for o in ops {
                            me.dec(o >> 1, &mut next, &mut t2);
                        }
                    }
                }
                (next, t2)
            });
            self.rep.swept += frontier.len() as u32;
            let mut next = Vec::new();
            for (n, t2) in parts {
                next.extend(n);
                two.extend(t2);
            }
            next.sort_unstable();
            next.dedup();
            next.retain(|&g| unread(self, g));
            frontier = next;
        }
    }

    /// Gives the gates of `substs` their new operands: one reference more on each new operand,
    /// one less on each old one (what falls to 0 goes in the sweep), and the new readers.
    fn substitute(&mut self, substs: &[Subst], keep: &[u32], two: &mut Vec<u32>) {
        if substs.is_empty() {
            return;
        }
        let _ = chunks(substs.len(), |r| {
            for &(_, _, new) in &substs[r] {
                for o in new {
                    self.refs_of(o >> 1).fetch_add(1, Ordering::AcqRel);
                }
            }
        });
        for &(g, _, new) in substs {
            self.side.insert(g, new);
            for o in new {
                self.add_readers(o >> 1, &[g]);
            }
        }
        let lists = chunks(substs.len(), |r| {
            let (mut zero, mut t2) = (Vec::new(), Vec::new());
            for &(_, old, _) in &substs[r] {
                for o in old {
                    self.dec(o >> 1, &mut zero, &mut t2);
                }
            }
            (zero, t2)
        });
        let mut zero = Vec::new();
        for (z, t2) in lists {
            zero.extend(z);
            two.extend(t2);
        }
        self.sweep(zero, keep, two);
    }

    /// One step: carries out the replacements `pend` (ascending by node; the replacement of
    /// each is a live node that is not in the list) and rehashes the readers and the gates of
    /// `also` (ascending). Returns the replacements that the rehash found. `cand` gets the
    /// candidates of the next round.
    fn step(&mut self, pend: &[(u32, u32)], also: &[u32], cand: &mut Vec<u32>) -> Vec<(u32, u32)> {
        self.rep.steps += 1;
        let nodes: Vec<u32> = pend.iter().map(|p| p.0).collect();
        let claim = if self.faults.no_rehash {
            Vec::new()
        } else {
            let mut c = self.claim(&nodes);
            if !also.is_empty() {
                c.extend(
                    also.iter()
                        .copied()
                        .filter(|g| nodes.binary_search(g).is_err() && self.live(*g)),
                );
                sort_dedup(&mut c);
            }
            c
        };
        let (zero, mut two, empty) = {
            let me = &*self;
            // the stale keys: the readers hold the key of their old operands, the replaced gates
            // hold theirs
            let _ = chunks(claim.len() + nodes.len(), |r| {
                for i in r {
                    let g = if i < claim.len() {
                        claim[i]
                    } else {
                        nodes[i - claim.len()]
                    };
                    if let Some(k) = me.key_now(g) {
                        me.table.remove_if(&k, g);
                    }
                }
            });
            // the replaced gates give a reference back to each operand (the replacement of an
            // operand is not made yet)
            let lists = chunks(nodes.len(), |r| {
                let (mut zero, mut two) = (Vec::new(), Vec::new());
                for &n in &nodes[r] {
                    if let Some((_, ops)) = me.cur(n) {
                        for o in ops {
                            me.dec(o >> 1, &mut zero, &mut two);
                        }
                    }
                }
                (zero, two)
            });
            let mut zero = Vec::new();
            let mut two = Vec::new();
            for (z, t) in lists {
                zero.extend(z);
                two.extend(t);
            }
            // the replacements: the count goes to the replacement
            let moved = chunks(pend.len(), |r| {
                let mut empty = Vec::new();
                for &(n, l) in &pend[r] {
                    me.lg_of(n).store(l, Ordering::Release);
                    let c = me.refs_of(n).swap(0, Ordering::AcqRel);
                    me.refs_of(l >> 1).fetch_add(c, Ordering::AcqRel);
                    if c == 0 {
                        empty.push(l >> 1);
                    }
                }
                empty
            });
            // a replacement that nothing reads after the transfer (its count is 0 and no reader
            // moved to it) is swept below, once it is known that no later replacement names it
            let empty: Vec<u32> = moved
                .into_iter()
                .flatten()
                .filter(|&l| me.refs_of(l).load(Ordering::Relaxed) == 0)
                .collect();
            (zero, two, empty)
        };
        self.move_readers_and_roles(pend);
        self.sweep(zero, &[], &mut two);
        // the rehash of the readers
        let survivors: Vec<u32> = claim.into_iter().filter(|&g| self.live(g)).collect();
        let items: Vec<(u32, Fold)> = chunks(survivors.len(), |r| {
            survivors[r]
                .iter()
                .filter_map(|&g| self.decide(g).map(|f| (g, f)))
                .collect::<Vec<_>>()
        })
        .into_iter()
        .flatten()
        .collect();
        let (next, substs) = self.offer(&items, true);
        // the nodes that are about to be replaced, and the nodes they are replaced by (which
        // get their references at the next step), stay out of the sweep
        let mut pending: Vec<u32> = next.iter().flat_map(|e| [e.0, e.1 >> 1]).collect();
        pending.sort_unstable();
        pending.dedup();
        self.substitute(&substs, &pending, &mut two);
        self.substituted.extend(substs.iter().map(|s| s.0));
        self.sweep(empty, &pending, &mut two);
        self.candidates(&survivors, &two, cand);
        next
    }

    /// The readers and the roles of the replaced nodes of `pend` go to their replacements. A
    /// replacement is never a node of `pend`, so the tasks read and write disjoint nodes of the
    /// map of the added readers.
    fn move_readers_and_roles(&mut self, pend: &[(u32, u32)]) {
        let held: Vec<(u32, u32)> = {
            let me = &*self;
            chunks(pend.len(), |r| {
                let mut held = Vec::new();
                let mut rd = Vec::new();
                for &(n, l) in &pend[r] {
                    if me.pins.contains_key(&n) {
                        held.push((n, l));
                    }
                    rd.clear();
                    me.readers_of(n, &mut rd);
                    me.add_readers(l >> 1, &rd);
                }
                held
            })
            .into_iter()
            .flatten()
            .collect()
        };
        if !self.faults.pins_not_moved {
            for (n, l) in held {
                if let Some(c) = self.pins.remove(&n) {
                    *self.pins.entry(l >> 1).or_insert(0) += c;
                }
            }
        }
    }

    /// The candidates of the next round: the gates decided again (`survivors`), their readers,
    /// and the readers of the ANDs left with one reference (`two`). Parallel over both lists.
    fn candidates(&self, survivors: &[u32], two: &[u32], cand: &mut Vec<u32>) {
        let more = chunks(survivors.len() + two.len(), |r| {
            let mut v = Vec::new();
            for i in r {
                if i < survivors.len() {
                    v.push(survivors[i]);
                    self.readers_of(survivors[i], &mut v);
                } else {
                    self.readers_of(two[i - survivors.len()], &mut v);
                }
            }
            v
        });
        for v in more {
            cand.extend(v);
        }
    }

    /// Decides again the readers of the gates that took other operands since the last call (a
    /// fold reads the operands of an operand), and the readers of those that change in turn,
    /// until no gate changes. It ends because a substitution gives a gate operands of a lower
    /// level, so the chain is at most as long as the depth of the body.
    fn settle_substituted(&mut self, cand: &mut Vec<u32>) {
        loop {
            let mut subs = std::mem::take(&mut self.substituted);
            sort_dedup(&mut subs);
            let also = self.claim(&subs);
            if also.is_empty() || self.faults.readers_of_substituted_not_decided {
                return;
            }
            let mut pend = self.step(&[], &also, cand);
            while !pend.is_empty() {
                pend = self.step(&pend, &[], cand);
            }
        }
    }

    /// The rounds.
    fn run(&mut self, mut held: Vec<u32>) {
        let mut cand = self.scan();
        loop {
            sort_dedup(&mut cand);
            let (items, tops) = self.recoveries(&cand);
            cand.clear();
            if items.is_empty() {
                // no shape is left to recover: the gates that pass 1 kept from the two-level
                // identities as inner ANDs of shapes are decided again, once; the rounds go on
                // when that changed something
                if held.is_empty() {
                    break;
                }
                let also = std::mem::take(&mut held);
                let r = self.rep;
                let before = (r.merged, r.folded, r.made, r.substituted, r.swept);
                let mut pend = self.step(&[], &also, &mut cand);
                while !pend.is_empty() {
                    pend = self.step(&pend, &[], &mut cand);
                }
                self.settle_substituted(&mut cand);
                let r = self.rep;
                if (r.merged, r.folded, r.made, r.substituted, r.swept) == before
                    || self.faults.single_recovery_round
                {
                    break;
                }
                continue;
            }
            self.rep.rounds += 1;
            self.rep.recovered += tops;
            let (mut pend, _) = self.offer(&items, false);
            while !pend.is_empty() {
                pend = self.step(&pend, &[], &mut cand);
            }
            self.settle_substituted(&mut cand);
            if self.faults.single_recovery_round {
                break;
            }
        }
    }

    /// The batch for `apply`: the replacements resolved to their final literals, the killed
    /// gates, the rows of the XOR gates whose operands changed and the gates made. A gate made
    /// that was replaced or removed is a dead slot of the batch (`Batch::dead_made`), so the ids
    /// of the others stay as the pass numbered them. Parallel over blocks of ids. Also the gate
    /// of the session that each gate made takes its origin from.
    fn finish(&self) -> (Batch, Vec<u32>) {
        struct Out {
            replace: Vec<(u32, u32)>,
            kill: Vec<u32>,
            set_ops: Vec<(u32, [u32; 2])>,
        }
        let blocks = map_range((self.n0 as usize).div_ceil(BLOCK), |b| {
            let mut o = Out {
                replace: Vec::new(),
                kill: Vec::new(),
                set_ops: Vec::new(),
            };
            for g in (b * BLOCK).max(1) as u32..(((b + 1) * BLOCK) as u32).min(self.n0) {
                let Some((xor, row)) = self.row(g) else {
                    continue;
                };
                if self.lg_of(g).load(Ordering::Relaxed) != g << 1 {
                    // a node that nothing reads is gone: so is what it was replaced by, when
                    // the readers it handed over were removed afterwards
                    let to = self.t(g << 1);
                    if self.is_dead(to >> 1) {
                        o.kill.push(g);
                    } else {
                        o.replace.push((g, to));
                    }
                } else if self.is_dead(g) {
                    o.kill.push(g);
                } else if !xor {
                    // an AND that reads other operands than its row (a fold)
                    if self.side.contains_key(&g)
                        && let Some((_, ops)) = self.cur(g)
                    {
                        o.set_ops.push((g, ops));
                    }
                } else {
                    let (a, b2) = (self.t(row[0]), self.t(row[1]));
                    debug_assert!(
                        (a ^ b2) & 1 == 0,
                        "xor {g}: row {row:?} reads ({a}, {b2}); replaced as {:?} {:?}; dead {} {}",
                        self.lg_of(row[0] >> 1).load(Ordering::Relaxed),
                        self.lg_of(row[1] >> 1).load(Ordering::Relaxed),
                        self.is_dead(row[0] >> 1),
                        self.is_dead(row[1] >> 1)
                    );
                    // an odd parity is left as it is: `apply` refuses it
                    let (a, b2) = if (a ^ b2) & 1 == 0 {
                        (a & !1, b2 & !1)
                    } else {
                        (a, b2)
                    };
                    if (a.min(b2), a.max(b2)) != (row[0], row[1]) {
                        o.set_ops.push((g, [a, b2]));
                    }
                }
            }
            o
        });
        let mut batch = Batch::default();
        for o in blocks {
            batch.replace.extend(o.replace);
            batch.kill.extend(o.kill);
            batch.set_ops.extend(o.set_ops);
        }
        let n0 = self.n0;
        batch.made = map_range(self.made.len(), |k| {
            let id = n0 + k as u32;
            let m = &self.made[k];
            if !self.made_alive(id) {
                // not read by `apply`: the slot is in `dead_made`
                return NewGate {
                    xor: true,
                    ops: [0, 2],
                    tag: 0,
                    origin: 0,
                };
            }
            let (a, b) = (self.t(m.ops[0]), self.t(m.ops[1]));
            let ops = if (a ^ b) & 1 == 0 {
                [a & !1, b & !1]
            } else {
                [a, b]
            };
            NewGate {
                xor: true,
                ops,
                tag: m.tag,
                origin: 0,
            }
        });
        batch.dead_made = (0..self.made.len() as u32)
            .filter(|&k| !self.made_alive(n0 + k))
            .collect();
        let srcs = self.made.iter().map(|m| m.src).collect();
        (batch, srcs)
    }

    /// Whether the gate made `id` (a node past the session) is still a gate of the result.
    fn made_alive(&self, id: u32) -> bool {
        self.lg_of(id).load(Ordering::Relaxed) == id << 1 && !self.is_dead(id)
    }

    /// The references that the pass kept, for the nodes it still has (`None` for a replaced or
    /// removed one). Only the debug check reads it.
    fn kept(&self) -> Vec<Option<u32>> {
        map_range(self.bound() as usize, |l| {
            let alive = self.lg_of(l as u32).load(Ordering::Relaxed) == (l as u32) << 1
                && !self.is_dead(l as u32);
            alive.then(|| self.refs_of(l as u32).load(Ordering::Relaxed))
        })
    }
}

/// The counts that the pass kept against the recount of the session after the write-back.
fn counts_agree<B: std::borrow::BorrowMut<BitIr> + Sync>(
    body: &BitBody<B, Counts>,
    kept: &[Option<u32>],
) -> Result<(), String> {
    for (l, k) in kept.iter().enumerate() {
        let Some(k) = k else { continue };
        let l = l as u32;
        if l >= body.id_bound() {
            return Err(format!("node {l} is past the session"));
        }
        if matches!(body.view(l), View::State(_)) {
            continue;
        }
        if body.refs(l) != *k {
            let rd: Vec<String> = (1..body.id_bound())
                .filter(|&g| match body.view(g) {
                    View::And(o) | View::Xor(o) => o.iter().any(|x| x >> 1 == l),
                    _ => false,
                })
                .map(|g| format!("{g}:{:?} kept {:?}", body.view(g), kept.get(g as usize)))
                .collect();
            return Err(format!(
                "node {l}: the pass kept {k} references, the recount gives {}; the gates that read it: {rd:?}",
                body.refs(l)
            ));
        }
    }
    Ok(())
}

/// Pass 2 of the structural hashing of the session `body` (see the module doc), on the session
/// that pass 1 left, with the gates that pass 1 held ([`strash_pass1_held`]): they are decided
/// again with the two-level folds once no shape is left to recover. The table of the session
/// holds the key of every gate that stays. It runs only after pass 1, through
/// [`strash_module_with`]; the faults are those of the tests.
///
/// # Errors
///
/// `BIT0101` for a batch that `apply` refuses (nothing is written then).
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the one `Par`, as in every pass of the crate"
)]
pub(crate) fn strash_pass2_with<B: std::borrow::BorrowMut<BitIr> + Sync>(
    body: &mut BitBody<B, Counts>,
    par: &KernelPar,
    opts: StrashOpts,
    faults: StrashFaults,
    held: &[u32],
) -> Result<Pass2Report, Diagnostic> {
    let n = body.id_bound() as usize;
    let pins: BTreeMap<u32, u32> = body.role_holders().into_iter().collect();
    let refs: Vec<AtomicU32> = {
        let b = &*body;
        map_range(n, |l| AtomicU32::new(b.refs(l as u32)))
    };
    let (mut batch, srcs, kept, mut rep) = {
        let (view, table) = body.pass_view();
        let csr = reader_csr(view);
        let mut p = P2 {
            view,
            table,
            n0: n as u32,
            csr,
            lg: map_range(n, |l| AtomicU32::new((l as u32) << 1)),
            mlg: Vec::new(),
            mdead: Vec::new(),
            mrefs: Vec::new(),
            dead: map_range(n.div_ceil(64), |_| AtomicU64::new(0)),
            refs,
            made: Vec::new(),
            added: (0..ADDED_SHARDS)
                .map(|_| Mutex::new(BTreeMap::new()))
                .collect(),
            side: BTreeMap::new(),
            substituted: Vec::new(),
            pins,
            opts,
            faults,
            rep: Pass2Report::default(),
        };
        p.run(if faults.held_not_decided_again {
            Vec::new()
        } else {
            held.to_vec()
        });
        let (batch, srcs) = p.finish();
        let kept = if cfg!(debug_assertions) {
            p.kept()
        } else {
            Vec::new()
        };
        (batch, srcs, kept, p.rep)
    };
    for (g, src) in batch.made.iter_mut().zip(srcs) {
        g.origin = body.origin(src);
    }
    rep.applied = body.apply_with(par, &batch, faults.apply)?;
    let a = faults.apply;
    let faulted = a.sweep_ignores_roles
        || a.stale_key_kept
        || a.no_sweep
        || a.slots_untranslated
        || a.no_loop_check
        || a.roles_not_moved;
    if cfg!(debug_assertions) && !faulted && !rep.applied.full {
        let agree = counts_agree(body, &kept);
        debug_assert!(agree.is_ok(), "{agree:?}");
    }
    Ok(rep)
}

/// Both passes of the structural hashing of the session `body`: pass 1 (merges and folds), then
/// pass 2 (XOR recovery and the rehash of what it changed). `body` is a fresh `open_counts`
/// session.
///
/// # Errors
///
/// `BIT0007` for a session whose table is not empty, `BIT0103` for a loop, `BIT0101` for a batch
/// that `apply` refuses (nothing is written then).
pub fn strash_module<B: std::borrow::BorrowMut<BitIr> + Sync>(
    body: &mut BitBody<B, Counts>,
    par: &KernelPar,
    opts: StrashOpts,
) -> Result<StrashRun, Diagnostic> {
    strash_module_with(body, par, opts, StrashFaults::default())
}

/// [`strash_module`] with the faults of the tests.
///
/// # Errors
///
/// As [`strash_module`].
#[doc(hidden)]
pub fn strash_module_with<B: std::borrow::BorrowMut<BitIr> + Sync>(
    body: &mut BitBody<B, Counts>,
    par: &KernelPar,
    opts: StrashOpts,
    faults: StrashFaults,
) -> Result<StrashRun, Diagnostic> {
    let (pass1, held) = strash_pass1_held(body, par, opts, faults)?;
    let pass2 = strash_pass2_with(body, par, opts, faults, &held)?;
    Ok(StrashRun { pass1, pass2 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_dedup_is_the_sorted_set_at_any_size_and_thread_count() {
        // runs of equal items across the unit borders, and every size around them
        for len in [
            0,
            1,
            2,
            UNIT,
            2 * UNIT,
            2 * UNIT + 1,
            3 * UNIT - 1,
            10 * UNIT + 7,
        ] {
            let v: Vec<u32> = (0..len as u32).map(|i| (i * 7919 + 13) % 300 / 3).collect();
            let mut want = v.clone();
            want.sort_unstable();
            want.dedup();
            for threads in [1, 8] {
                let mut got = v.clone();
                craft_kernel::run_at(threads, || sort_dedup(&mut got)).unwrap();
                assert_eq!(got, want, "len {len}, {threads} threads");
            }
        }
        // a list that is one long run of one value
        let mut v = vec![5_u32; 5 * UNIT];
        sort_dedup(&mut v);
        assert_eq!(v, [5]);
    }
}
