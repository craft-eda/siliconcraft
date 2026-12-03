//! [`BitBody::apply`]: the one bulk edit path of a session.
//!
//! A [`Batch`] is a set of edits decided on one state of the session (by a levelised pass that
//! reads the session and writes nothing until it is done): gates made, nodes replaced by a
//! literal, rows that get new operands, XORs whose value is complemented, nodes killed. `apply`
//! writes them in one pass over the id blocks, through [`Par::parts_mut`]:
//!
//! 1. the batch is checked (sorted lists, nodes in range, no node in two lists, no kill of a node
//!    that holds a role, made gates read lower ids, no made or given operand names a replaced or
//!    killed node) and every block of ids and every slot is scanned read-only for its changes
//!    (no live gate or slot reads a killed node, no gate reads itself after the translation) and
//!    the body as the batch leaves it is checked for a loop by a parallel Kahn pass
//!    ([`acyclic`]): a replacement, a made gate or a row with new operands can
//!    close a loop through gates the batch does not name; an error here leaves the session as it
//!    was;
//! 2. the gates made are appended (the tail of `ops`, tags, identities and the counters or lists
//!    of the mode are written in blocks); a slot of `Batch::dead_made` is appended as a dead row
//!    (no operands, key or reader entries, never checked), so the ids of the other gates made
//!    stay as the caller numbered them;
//! 3. every block writes its changes: replaced and killed gates become dead, `set_ops` rows get
//!    their operands, the other gates get their operands translated through the replacements
//!    (and complemented for a flipped XOR), slot drivers are translated, the journal of the
//!    replacements is made in block order and the role references move to the node that takes
//!    over;
//! 4. the references are counted again in parallel (gate operands, slots, role references) and
//!    the nodes whose count is 0 are swept in frontiers: a swept gate gives one back to each
//!    operand with `fetch_sub`, and the call that takes a count from 1 to 0 owns the operand, so
//!    the dead set is unique on a DAG. This is `take_out_node` of mockturtle
//!    (`include/mockturtle/networks/xag.hpp`, `a3f817de`: a node with no fanout is removed and the
//!    cone it alone reads goes with it) and `Abc_AigDeleteNode` of ABC (`src/aig/aig/aigMan.c`
//!    style, `src/base/abc/abcAig.c`: the same recursion on the fanin counts). A role reference
//!    is a reference: a node a role names is never swept;
//! 5. the table of the gates: the keys of the gates that died or changed are removed (only when
//!    the node holds the key), then the keys of the gates made or changed and of the live
//!    duplicates (gates a lower gate held the key of) are offered with the lowest-node rule; both
//!    are idempotent, so a key that the pass inserted already stays, and a key whose holder died
//!    goes to the duplicate that stays; the gates that lose an offer are the new duplicates;
//! 6. in `Readers` mode the reader lists are brought up to date per range of targets from the
//!    events of the changes (a list that got an entry is sorted into the canonical order, gates
//!    by number then slots by number, which is the order of a rebuild), or built again when the
//!    events are more than n/8. The lists are canonical at open and after a rebuild; an edit
//!    outside `apply` (`reader_push`) can leave one in another order, and `apply` puts in order
//!    only the lists it changes.
//!
//! Serial, each edit-sized or O(blocks): the checks of the sortedness of the lists run in blocks
//! (a comparison for each entry), the lists of tasks, the concatenation of the per-block lists
//! of the scan (journal, touched, died, events, keys: copies of what the blocks found, a store
//! each), the move of the role references (one lookup for each pinned node), the pass over the
//! duplicates (run in blocks, in parallel, like the offers) and the zero fill of the output of a merge or
//! a join and of the gates made (a store of 4 to 8 bytes for each). The joins and sorts of the
//! sweep (frontiers, dead gates, events, keys) are parallel ([`sort_par`], [`join`]). Memory: the
//! per-block lists are twice the changes (an entry is 8 to 20 bytes) and the sweep keeps one
//! frontier; the counters are 4 bytes for each node (the session's in `Counts` mode, a temporary
//! array in `Readers` mode). The result is the same at any thread count: every list is joined in
//! block order and the table and the counters do not depend on the order of their updates.
//!
//! Memory bound per local node, for n ids and c changes: the session holds 8 bytes of `ops`, 4
//! bytes of the counter in `Counts` mode or 40 bytes of the reader list (and its heap vector when
//! it is long) in `Readers` mode, and 19 to 39 bytes of the table for a gate (a 16 byte entry and
//! a control byte at a load of at most 7/8, up to 2^8 shards, reserved once). `apply` adds, for
//! the call only: 4 bytes for each node (the temporary counter array of `Readers` mode, none in
//! `Counts` mode), about 50 bytes for each change (the writes, the journal, the events and the
//! keys, each list twice while it is joined) and 4 bytes for each gate of the largest frontier
//! of the sweep. Per running thread, the scratch is one block of 16,384 ids and its lists.
//!
//! # Preconditions
//!
//! A replacement names a literal whose node is not itself replaced or killed (no chain); the literal
//! names the row as the batch leaves it, so for a node that the batch flips the replaced readers
//! read the row itself and only the other readers of the node are complemented (the roles of
//! the replaced node resolve through the flip: the journal holds the flips first);
//! a gate that is in `set_ops` holds the final operands of its row (they are not translated); an
//! XOR whose operand is replaced by a complemented literal must be given its new operands and
//! be flipped by the caller (an odd parity cannot be kept inside an XOR row). The apply refuses
//! such a batch with `BIT0101` before it writes anything.

use std::sync::atomic::Ordering;

use super::fanmode::count_into;
use super::*;

/// A gate to make: the kind, the operands as local literals (an XOR over uncomplemented
/// operands), the region tag and the origin.
#[derive(Copy, Clone, Debug)]
pub struct NewGate {
    /// Whether the gate is an XOR.
    pub xor: bool,
    /// The operands, any order, distinct, nodes below the gate's own local id.
    pub ops: [u32; 2],
    /// The region tag (0 for none).
    pub tag: u32,
    /// The origin (0 for none).
    pub origin: u32,
}

/// The edits of one [`BitBody::apply`]. Every list of ids is ascending with no repeats and no id
/// is in two lists. The gate `made[k]` gets the local id `id_bound() + k`.
#[derive(Clone, Debug, Default)]
pub struct Batch {
    /// Gates to make, in order.
    pub made: Vec<NewGate>,
    /// (old node, new literal): every operand and slot driver that names the node reads the
    /// literal instead (complemented as the use was), and the node dies.
    pub replace: Vec<(u32, u32)>,
    /// (gate, operands): the final operands of the row, any order.
    pub set_ops: Vec<(u32, [u32; 2])>,
    /// XOR gates whose value is complemented: every operand and slot driver that names one is
    /// complemented (the rows of an XOR reader are the caller's, through `set_ops`).
    pub self_flips: Vec<u32>,
    /// Gates that die (their readers must be replaced or die with them).
    pub kill: Vec<u32>,
    /// Indices into `made` of the slots that are not gates: the slot keeps its local id and is
    /// a dead row (no operands, no key, no reader entries); its `NewGate` is not read. A pass
    /// that numbered its gates before it knew which stay uses it for the ones that did not.
    pub dead_made: Vec<u32>,
}

/// What an [`BitBody::apply`] did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// The local id of the first gate made (`id_bound()` before the call).
    pub first_made: u32,
    /// Gates made.
    pub made: u32,
    /// Nodes replaced.
    pub replaced: u32,
    /// Rows that got operands.
    pub set_ops: u32,
    /// XORs complemented.
    pub flipped: u32,
    /// Gates killed by the batch.
    pub killed: u32,
    /// Gates that the sweep removed because nothing read them any more.
    pub swept: u32,
    /// The gates made would pass the node limit: nothing was applied and the commit gives
    /// `BIT0002`.
    pub full: bool,
}

/// Faults of `apply` for the tests: each turns off one rule.
#[doc(hidden)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of a test hook, each turns one rule off"
)]
#[derive(Copy, Clone, Debug, Default)]
pub struct ApplyFaults {
    /// The sweep does not count the role references, so it removes a node that a role holds.
    pub sweep_ignores_roles: bool,
    /// The keys of the gates that died or changed stay in the table.
    pub stale_key_kept: bool,
    /// There is no sweep: the gates that nothing reads stay.
    pub no_sweep: bool,
    /// The slot drivers are not translated through the replacements.
    pub slots_untranslated: bool,
    /// The result is not checked for a loop.
    pub no_loop_check: bool,
    /// The role references stay on the replaced nodes instead of moving to the replacements.
    pub roles_not_moved: bool,
}

/// Gates of the frontier that one task of the sweep takes.
const SWEEP_TASK: usize = 1024;

/// The replacements and flips as one translation of a literal.
struct Maps<'a> {
    replace: &'a [(u32, u32)],
    flips: &'a [u32],
    kill: &'a [u32],
}

impl Maps<'_> {
    /// Nothing to translate.
    fn is_empty(&self) -> bool {
        self.replace.is_empty() && self.flips.is_empty()
    }

    /// Whether `x` names a killed node.
    #[inline]
    fn killed(&self, x: u32) -> bool {
        !self.kill.is_empty() && self.kill.binary_search(&(x >> 1)).is_ok()
    }

    /// The literal `x` after the batch.
    #[inline]
    fn lit(&self, x: u32) -> u32 {
        let n = x >> 1;
        if let Ok(i) = self.replace.binary_search_by_key(&n, |e| e.0) {
            self.replace[i].1 ^ (x & 1)
        } else if self.flips.binary_search(&n).is_ok() {
            x ^ 1
        } else {
            x
        }
    }
}

/// What the scan of one block of ids found.
#[derive(Default)]
struct BlockOut {
    writes: Vec<(u32, [u32; 2])>,
    touched: Vec<u32>,
    died: Vec<u32>,
    journal: Vec<Repl>,
    flip_journal: Vec<Repl>,
    events: Vec<Event>,
    stale: Vec<(Key, u32)>,
    fresh: Vec<(Key, u32)>,
}

/// The keys of gates, with the node.
type KeyList = Vec<(Key, u32)>;

/// What the sweep removed.
#[derive(Default)]
struct Swept {
    gates: Vec<u32>,
    events: Vec<Event>,
    keys: Vec<(Key, u32)>,
}

/// The entry of `ops` of a gate to make.
fn encode_new(g: &NewGate) -> [u32; 2] {
    let (a, b) = (g.ops[0].min(g.ops[1]), g.ops[0].max(g.ops[1]));
    if g.xor { [b, a] } else { [a, b] }
}

/// The row of the gate made `k` of the batch: a dead slot is a dead row.
fn made_row(b: &Batch, k: usize) -> [u32; 2] {
    if b.dead_made.binary_search(&(k as u32)).is_ok() {
        [NOGATE, DEAD]
    } else {
        encode_new(&b.made[k])
    }
}

/// The first message that `f` gives for an index below `n`, tried in blocks (the lowest block
/// with a message, the lowest index in it).
fn first_bad<P: Par>(
    par: &P,
    n: usize,
    f: impl Fn(usize) -> Option<String> + Sync,
) -> Option<String> {
    par.map(n.div_ceil(BLOCK), |b| {
        (b * BLOCK..((b + 1) * BLOCK).min(n)).find_map(&f)
    })
    .into_iter()
    .flatten()
    .next()
}

/// Whether the `n` keys are not strictly ascending, checked in blocks.
fn unsorted<P: Par>(par: &P, n: usize, key: impl Fn(usize) -> u32 + Sync) -> bool {
    first_bad(par, n, |i| {
        (i > 0 && key(i - 1) >= key(i)).then(String::new)
    })
    .is_some()
}

impl<B: BorrowMut<BitIr> + Sync, F: FanMode> BitBody<B, F> {
    /// Applies a batch of edits in one pass (see the module doc).
    ///
    /// # Errors
    /// `BIT0101` for a batch that breaks a precondition: a list that is not ascending, a node
    /// in two lists or out of range, a replacement of something that is not a gate, a
    /// replacement by a node that is itself edited, a kill of a node that holds a role or that a
    /// gate or slot that stays still reads, a made or given operand that names a replaced or
    /// killed node, a gate that reads a later id or itself, equal operands (made, given or
    /// caused by a replacement) or an XOR left with an odd parity. Nothing is
    /// written then. A batch whose gates do not fit the node limit sets the flag
    /// [`BitBody::is_full`] and writes nothing, like [`BitBody::push_gate`].
    pub fn apply<P: Par>(&mut self, par: &P, b: &Batch) -> Result<Applied, Diagnostic> {
        self.apply_with(par, b, ApplyFaults::default())
    }

    /// [`BitBody::apply`] with the faults of the tests.
    ///
    /// # Errors
    /// As [`BitBody::apply`].
    #[doc(hidden)]
    pub fn apply_with<P: Par>(
        &mut self,
        par: &P,
        b: &Batch,
        faults: ApplyFaults,
    ) -> Result<Applied, Diagnostic> {
        if self.scratch {
            return Err(Diagnostic::new(
                BIT0008,
                "a scratch session takes no batch: its edits are not logged",
            ));
        }
        self.check_batch(par, b)?;
        let first_made = u32::try_from(self.ops.len()).unwrap_or(u32::MAX);
        let mut done = Applied {
            first_made,
            ..Applied::default()
        };
        if self.full || self.ops.len() + b.made.len() > self.limit as usize {
            self.full = true;
            done.full = true;
            return Ok(done);
        }
        let maps = Maps {
            replace: &b.replace,
            flips: &b.self_flips,
            kill: &b.kill,
        };
        let outs = self.scan_blocks(par, b, &maps)?;
        self.check_slots(par, &maps)?;
        if !faults.no_loop_check {
            self.check_acyclic(par, b, &outs)?;
        }
        // nothing below can fail: the session is written
        let (mut events, mut fresh) = self.append_made(par, b);
        self.write_blocks(par, &outs);
        let (slot_dirty, slot_events) = self.translate_slots(par, &maps, faults);
        let mut stale: Vec<(Key, u32)> = Vec::new();
        // the self-flips come first: a replacement by a flipped node names the row as the
        // batch leaves it, so the roles resolve the replacement before the flip
        for o in &outs {
            self.replaced.extend_from_slice(&o.flip_journal);
        }
        for o in &outs {
            self.touched.extend_from_slice(&o.touched);
            self.died.extend_from_slice(&o.died);
            self.replaced.extend_from_slice(&o.journal);
            stale.extend_from_slice(&o.stale);
            fresh.extend_from_slice(&o.fresh);
        }
        let mut ev: Vec<Event> = outs.iter().flat_map(|o| o.events.iter().copied()).collect();
        ev.extend(slot_events);
        ev.append(&mut events);
        self.slot_dirty.extend(slot_dirty);
        if !faults.roles_not_moved {
            self.move_role_references(&b.replace);
        }
        self.edits += b.replace.len() as u64;
        let swept = if faults.no_sweep {
            Swept::default()
        } else {
            self.sweep(par, faults)
        };
        self.write_swept(par, &swept.gates);
        self.died.extend_from_slice(&swept.gates);
        ev.extend_from_slice(&swept.events);
        stale.extend_from_slice(&swept.keys);
        fresh.retain(|e| swept.gates.binary_search(&e.1).is_err());
        if faults.stale_key_kept {
            stale.clear();
        }
        self.update_table(par, &stale, &fresh);
        F::update(&mut self.fan, par, &ev, &self.ops, &self.drv);
        done.made = b.made.len() as u32;
        done.replaced = b.replace.len() as u32;
        done.set_ops = b.set_ops.len() as u32;
        done.flipped = b.self_flips.len() as u32;
        done.killed = b.kill.len() as u32;
        done.swept = swept.gates.len() as u32;
        Ok(done)
    }

    /// The body as the batch leaves it, read-only: the session's rows with the writes of the
    /// scan and the gates made, one entry for each local id, laid out in blocks.
    fn final_ops<P: Par>(&self, par: &P, b: &Batch, outs: &[BlockOut]) -> Vec<[u32; 2]> {
        let n_old = self.ops.len();
        let total = n_old + b.made.len();
        let mut fin = vec![[0u32; 2]; total];
        par.parts_mut(&mut fin, &block_bounds(total, BLOCK), |bi, chunk| {
            let lo = bi * BLOCK;
            for (i, d) in chunk.iter_mut().enumerate() {
                let l = lo + i;
                *d = if l < n_old {
                    self.ops[l]
                } else {
                    made_row(b, l - n_old)
                };
            }
            if let Some(o) = outs.get(bi) {
                for &(l, e) in &o.writes {
                    chunk[l as usize - lo] = e;
                }
            }
        });
        fin
    }

    /// Refuses a batch whose result has a loop (see [`acyclic`]). A batch of
    /// kills and flips only cannot close one and skips the pass.
    fn check_acyclic<P: Par>(
        &self,
        par: &P,
        b: &Batch,
        outs: &[BlockOut],
    ) -> Result<(), Diagnostic> {
        if b.replace.is_empty() && b.set_ops.is_empty() && b.made.is_empty() {
            return Ok(());
        }
        let fin = self.final_ops(par, b, outs);
        match super::acyclic::find_loop(par, &fin) {
            None => Ok(()),
            Some(l) => Err(bit0101(format!(
                "apply: the batch closes a loop: the gate {l} is on a loop or reads one"
            ))),
        }
    }

    /// Whether `l` is a gate of the session now.
    #[inline]
    fn is_gate_now(&self, l: u32) -> bool {
        self.ops.get(l as usize).is_some_and(|e| e[0] < NOGATE)
    }

    /// The identity of local id `l`, also for an id that `apply` is about to make.
    fn ident_ahead(&self, l: u32) -> u32 {
        if (l as usize) < self.ops.len() {
            self.ident.get(l)
        } else {
            MADE | (self.n_made + (l - self.ops.len() as u32))
        }
    }

    /// Whether row `l` (a gate) is an XOR now.
    #[inline]
    fn gate_is_xor(&self, l: u32) -> bool {
        let [a, b] = self.ops[l as usize];
        a > b || (a == b && self.tie_is_xor(l))
    }

    /// Checks the batch against the session without changing anything.
    fn check_batch<P: Par>(&self, par: &P, b: &Batch) -> Result<(), Diagnostic> {
        let bound = self.ops.len() as u32;
        let total = u64::from(bound) + b.made.len() as u64;
        let bad = |what: String| bit0101(format!("apply: {what}"));
        if unsorted(par, b.replace.len(), |i| b.replace[i].0)
            || unsorted(par, b.set_ops.len(), |i| b.set_ops[i].0)
            || unsorted(par, b.self_flips.len(), |i| b.self_flips[i])
            || unsorted(par, b.kill.len(), |i| b.kill[i])
            || unsorted(par, b.dead_made.len(), |i| b.dead_made[i])
        {
            return Err(bad("the lists of ids are not ascending".into()));
        }
        if b.dead_made
            .last()
            .is_some_and(|&k| k as usize >= b.made.len())
        {
            return Err(bad("a dead slot of the gates made is past the list".into()));
        }
        let in_rep = |n: u32| b.replace.binary_search_by_key(&n, |e| e.0).is_ok();
        let in_set = |n: u32| b.set_ops.binary_search_by_key(&n, |e| e.0).is_ok();
        let in_flip = |n: u32| b.self_flips.binary_search(&n).is_ok();
        let in_kill = |n: u32| b.kill.binary_search(&n).is_ok();
        let msg = first_bad(par, b.replace.len(), |i| {
            let (old, new) = b.replace[i];
            let n = new >> 1;
            if !self.is_gate_now(old) {
                Some(format!("replace {old}: not a gate"))
            } else if u64::from(n) >= total || in_rep(n) || in_kill(n) {
                Some(format!(
                    "replace {old}: the node of {new} is out of range or edited"
                ))
            } else if in_set(old) || in_kill(old) || in_flip(old) {
                Some(format!("replace {old}: the node is in two lists"))
            } else {
                None
            }
        })
        .or_else(|| {
            first_bad(par, b.kill.len(), |i| {
                let g = b.kill[i];
                if !self.is_gate_now(g) {
                    Some(format!("kill {g}: not a gate"))
                } else if self.pins.contains_key(&g) {
                    Some(format!("kill {g}: the node holds a role reference"))
                } else if in_set(g) || in_flip(g) {
                    Some(format!("kill {g}: the node is in two lists"))
                } else {
                    None
                }
            })
        })
        .or_else(|| {
            first_bad(par, b.set_ops.len(), |i| {
                let (g, f) = b.set_ops[i];
                if !self.is_gate_now(g) {
                    Some(format!("set_ops {g}: not a gate"))
                } else if f[0] == f[1] {
                    Some(format!("set_ops {g}: equal operands"))
                } else if u64::from(f[0] >> 1) >= total || u64::from(f[1] >> 1) >= total {
                    Some(format!("set_ops {g}: an operand is out of range"))
                } else if f.iter().any(|&x| x >> 1 == g) {
                    Some(format!("set_ops {g}: the gate reads itself"))
                } else if f.iter().any(|&x| in_rep(x >> 1) || in_kill(x >> 1)) {
                    Some(format!(
                        "set_ops {g}: an operand is a replaced or killed node"
                    ))
                } else if self.gate_is_xor(g) && (f[0] | f[1]) & 1 != 0 {
                    Some(format!("set_ops {g}: an XOR takes uncomplemented operands"))
                } else {
                    None
                }
            })
        })
        .or_else(|| {
            first_bad(par, b.self_flips.len(), |i| {
                let g = b.self_flips[i];
                if !self.is_gate_now(g) || !self.gate_is_xor(g) {
                    Some(format!("flip {g}: not an XOR gate"))
                } else {
                    None
                }
            })
        })
        .or_else(|| self.bad_made(par, b));
        msg.map_or(Ok(()), |m| Err(bad(m)))
    }

    /// The first message for the gates made: operands not below the gate, equal, complemented
    /// for an XOR, naming a replaced or killed node, or a region tag past 31 bits.
    fn bad_made<P: Par>(&self, par: &P, b: &Batch) -> Option<String> {
        let bound = self.ops.len() as u32;
        let in_rep = |n: u32| b.replace.binary_search_by_key(&n, |e| e.0).is_ok();
        let in_kill = |n: u32| b.kill.binary_search(&n).is_ok();
        first_bad(par, b.made.len(), |k| {
            let g = &b.made[k];
            if b.dead_made.binary_search(&(k as u32)).is_ok() {
                return None;
            }
            let own = u64::from(bound) + k as u64;
            if g.ops[0] == g.ops[1] {
                Some(format!("made gate {k}: equal operands"))
            } else if g.ops.iter().any(|&x| u64::from(x >> 1) >= own) {
                Some(format!("made gate {k}: an operand is not below the gate"))
            } else if g.ops.iter().any(|&x| in_rep(x >> 1) || in_kill(x >> 1)) {
                Some(format!(
                    "made gate {k}: an operand is a replaced or killed node"
                ))
            } else if g.xor && (g.ops[0] | g.ops[1]) & 1 != 0 {
                Some(format!(
                    "made gate {k}: an XOR takes uncomplemented operands"
                ))
            } else if g.tag > crate::hash::MAX_TAG {
                Some(format!(
                    "made gate {k}: the region tag needs more than 31 bits"
                ))
            } else {
                None
            }
        })
    }

    /// The scan of every block of ids, read-only: the first error in block order, else the
    /// changes of each block.
    fn scan_blocks<P: Par>(
        &self,
        par: &P,
        b: &Batch,
        maps: &Maps<'_>,
    ) -> Result<Vec<BlockOut>, Diagnostic> {
        let outs = par.map(self.ops.len().div_ceil(BLOCK), |bi| {
            self.scan_block(bi, b, maps)
        });
        outs.into_iter().collect()
    }

    /// The slots, read-only: none reads a killed node after the translation.
    fn check_slots<P: Par>(&self, par: &P, maps: &Maps<'_>) -> Result<(), Diagnostic> {
        if maps.kill.is_empty() {
            return Ok(());
        }
        let bad = first_bad(par, self.drv.len(), |s| {
            let x = maps.lit(self.drv[s]);
            maps.killed(x)
                .then(|| format!("slot {s} reads the killed node {}", x >> 1))
        });
        bad.map_or(Ok(()), |m| Err(bit0101(format!("apply: {m}"))))
    }

    /// The changes of the ids of block `bi`.
    fn scan_block(&self, bi: usize, b: &Batch, maps: &Maps<'_>) -> Result<BlockOut, Diagnostic> {
        let lo = (bi * BLOCK) as u32;
        let hi = (((bi + 1) * BLOCK).min(self.ops.len())) as u32;
        let range = |v: &[u32]| v.partition_point(|&x| x < lo)..v.partition_point(|&x| x < hi);
        let mut out = BlockOut::default();
        let arith = !self.ir().arith.is_empty();
        let reps = b.replace.partition_point(|e| e.0 < lo)..b.replace.partition_point(|e| e.0 < hi);
        let sets = b.set_ops.partition_point(|e| e.0 < lo)..b.set_ops.partition_point(|e| e.0 < hi);
        let mut special: Vec<u32> = b.kill[range(&b.kill)].to_vec();
        for &(old, new) in &b.replace[reps] {
            self.note_dead(&mut out, old);
            if arith {
                out.journal.push(Repl {
                    old: self.ident.get(old),
                    new: self.ident_ahead(new >> 1),
                    compl: new & 1 == 1,
                });
            }
            special.push(old);
        }
        for &g in &b.kill[range(&b.kill)] {
            self.note_dead(&mut out, g);
        }
        for &(g, f) in &b.set_ops[sets] {
            let new = if self.gate_is_xor(g) {
                [f[0].max(f[1]), f[0].min(f[1])]
            } else {
                [f[0].min(f[1]), f[0].max(f[1])]
            };
            self.note_change(&mut out, g, new);
            special.push(g);
        }
        if arith {
            for &g in &b.self_flips[range(&b.self_flips)] {
                if self.pins.contains_key(&g) {
                    let id = self.ident.get(g);
                    out.flip_journal.push(Repl {
                        old: id,
                        new: id,
                        compl: true,
                    });
                }
            }
        }
        special.sort_unstable();
        if !maps.is_empty() || !maps.kill.is_empty() {
            self.scan_translate(&mut out, lo, hi, maps, &special)?;
        }
        out.writes.sort_unstable_by_key(|w| w.0);
        Ok(out)
    }

    /// The gates of `lo..hi` that are not in `special`, with their operands translated.
    fn scan_translate(
        &self,
        out: &mut BlockOut,
        lo: u32,
        hi: u32,
        maps: &Maps<'_>,
        special: &[u32],
    ) -> Result<(), Diagnostic> {
        for l in lo.max(1)..hi {
            let e = self.ops[l as usize];
            if e[0] >= NOGATE || (!special.is_empty() && special.binary_search(&l).is_ok()) {
                continue;
            }
            let (p, q) = (maps.lit(e[0]), maps.lit(e[1]));
            if let Some(x) = [p, q].into_iter().find(|&x| maps.killed(x)) {
                return Err(bit0101(format!(
                    "apply: the gate {l} reads the killed node {}",
                    x >> 1
                )));
            }
            if (p, q) == (e[0], e[1]) {
                continue;
            }
            if p >> 1 == l || q >> 1 == l {
                return Err(bit0101(format!(
                    "apply: the gate {l} would read itself (the node that replaces one of its \
                     operands reads the replaced node)"
                )));
            }
            let xor = self.gate_is_xor(l);
            let new = if xor {
                if (p ^ q) & 1 != 0 {
                    return Err(bit0101(format!(
                        "apply: the XOR {l} would get an odd parity; give it its operands and flip it"
                    )));
                }
                [(p & !1).max(q & !1), (p & !1).min(q & !1)]
            } else {
                [p.min(q), p.max(q)]
            };
            if new[0] == new[1] && e[0] != e[1] {
                return Err(bit0101(format!(
                    "apply: the gate {l} would get equal operands; fold it first"
                )));
            }
            if new != e {
                self.note_change(out, l, new);
            }
        }
        Ok(())
    }

    /// Records that gate `l` dies: its row is dead, its key and its reader entries go.
    fn note_dead(&self, out: &mut BlockOut, l: u32) {
        let e = self.ops[l as usize];
        if let Some(k) = gate_key(e, self.tags.get(l)) {
            out.stale.push((k, l));
        }
        if F::LISTS {
            for x in e {
                out.events.push(Event {
                    target: x >> 1,
                    packed: pack_gate(l),
                    add: false,
                });
            }
        }
        out.writes.push((l, [NOGATE, DEAD]));
        out.died.push(l);
    }

    /// Records that gate `l` gets the operands `new` (in the encoding of `ops`).
    fn note_change(&self, out: &mut BlockOut, l: u32, new: [u32; 2]) {
        let old = self.ops[l as usize];
        let tag = self.tags.get(l);
        if let Some(k) = gate_key(old, tag) {
            out.stale.push((k, l));
        }
        if let Some(k) = gate_key(new, tag) {
            out.fresh.push((k, l));
        }
        if F::LISTS {
            for x in old {
                out.events.push(Event {
                    target: x >> 1,
                    packed: pack_gate(l),
                    add: false,
                });
            }
            for x in [new[0].min(new[1]), new[0].max(new[1])] {
                out.events.push(Event {
                    target: x >> 1,
                    packed: pack_gate(l),
                    add: true,
                });
            }
        }
        out.writes.push((l, new));
        out.touched.push(l);
    }

    /// Appends the gates made; the events of their reader entries and their keys. The tail of
    /// every array is written in blocks.
    fn append_made<P: Par>(&mut self, par: &P, b: &Batch) -> (Vec<Event>, Vec<(Key, u32)>) {
        let made = &b.made[..];
        let m = made.len();
        if m == 0 {
            return (Vec::new(), Vec::new());
        }
        let base = self.ops.len();
        let bounds = block_bounds(m, BLOCK);
        self.ops.resize(base + m, [0, 0]);
        par.parts_mut(&mut self.ops[base..], &bounds, |bi, dst| {
            for (i, d) in dst.iter_mut().enumerate() {
                *d = made_row(b, bi * BLOCK + i);
            }
        });
        let any_tag = made.iter().any(|g| g.tag != 0);
        if any_tag || matches!(self.tags, Tags::Dense(_)) {
            if matches!(self.tags, Tags::Flag) {
                self.tags = Tags::Dense(vec![0; base]);
            }
            if let Tags::Dense(v) = &mut self.tags {
                v.resize(base + m, 0);
                par.parts_mut(&mut v[base..], &bounds, |bi, dst| {
                    for (i, d) in dst.iter_mut().enumerate() {
                        *d = made[bi * BLOCK + i].tag;
                    }
                });
            }
        }
        let k0 = self.n_made;
        if let Ident::Dense(v) = &mut self.ident {
            v.resize(base + m, 0);
            par.parts_mut(&mut v[base..], &bounds, |bi, dst| {
                for (i, d) in dst.iter_mut().enumerate() {
                    *d = MADE | (k0 + (bi * BLOCK + i) as u32);
                }
            });
            self.made_at.extend((0..m as u32).map(|i| base as u32 + i));
        }
        let with_origin: Vec<Vec<(u32, u32)>> = par.map(bounds.len() - 1, |bi| {
            (bi * BLOCK..((bi + 1) * BLOCK).min(m))
                .filter(|&i| made[i].origin != 0)
                .map(|i| (k0 + i as u32, made[i].origin))
                .collect()
        });
        self.origins.extend(with_origin.into_iter().flatten());
        self.n_made += m as u32;
        F::grow(&mut self.fan, m);
        let tags = &self.tags;
        let ops = &self.ops;
        let per: Vec<(Vec<Event>, KeyList)> = par.map(bounds.len() - 1, |bi| {
            let (mut ev, mut keys) = (Vec::new(), Vec::new());
            for i in bi * BLOCK..((bi + 1) * BLOCK).min(m) {
                let l = (base + i) as u32;
                let e = ops[base + i];
                if F::LISTS && e[0] != NOGATE {
                    for x in [e[0].min(e[1]), e[0].max(e[1])] {
                        ev.push(Event {
                            target: x >> 1,
                            packed: pack_gate(l),
                            add: true,
                        });
                    }
                }
                if let Some(k) = gate_key(e, tags.get(l)) {
                    keys.push((k, l));
                }
            }
            (ev, keys)
        });
        let mut ev = Vec::new();
        let mut keys = Vec::new();
        for (e, k) in per {
            ev.extend(e);
            keys.extend(k);
        }
        (ev, keys)
    }

    /// Writes the changes of every block into `ops`, one task for each block.
    fn write_blocks<P: Par>(&mut self, par: &P, outs: &[BlockOut]) {
        let n_old = outs.len() * BLOCK;
        let n_old = n_old.min(self.ops.len());
        par.parts_mut(
            &mut self.ops[..n_old],
            &block_bounds(n_old, BLOCK),
            |bi, chunk| {
                for &(l, e) in &outs[bi].writes {
                    chunk[l as usize - bi * BLOCK] = e;
                }
            },
        );
    }

    /// Translates the slot drivers through the replacements and flips; the slots of the IR that
    /// changed and the events of their reader entries.
    fn translate_slots<P: Par>(
        &mut self,
        par: &P,
        maps: &Maps<'_>,
        faults: ApplyFaults,
    ) -> (Vec<u32>, Vec<Event>) {
        if maps.is_empty() || faults.slots_untranslated {
            return (Vec::new(), Vec::new());
        }
        let n_ir = self.slot_ir.len();
        let bounds = block_bounds(self.drv.len(), BLOCK);
        let parts: Vec<(Vec<u32>, Vec<Event>)> =
            par.parts_mut(&mut self.drv, &bounds, |bi, chunk| {
                let (mut dirty, mut ev) = (Vec::new(), Vec::new());
                for (i, d) in chunk.iter_mut().enumerate() {
                    let nd = maps.lit(*d);
                    if nd == *d {
                        continue;
                    }
                    let s = (bi * BLOCK + i) as u32;
                    if F::LISTS {
                        ev.push(Event {
                            target: *d >> 1,
                            packed: pack_slot(s),
                            add: false,
                        });
                        ev.push(Event {
                            target: nd >> 1,
                            packed: pack_slot(s),
                            add: true,
                        });
                    }
                    if (s as usize) < n_ir {
                        dirty.push(s);
                    }
                    *d = nd;
                }
                (dirty, ev)
            });
        let mut dirty = Vec::new();
        let mut ev = Vec::new();
        for (d, e) in parts {
            dirty.extend(d);
            ev.extend(e);
        }
        (dirty, ev)
    }

    /// Moves the role references of every replaced node to the node of its replacement. Serial:
    /// one lookup in the list of replacements for each pinned node.
    fn move_role_references(&mut self, replace: &[(u32, u32)]) {
        if replace.is_empty() || self.pins.is_empty() {
            return;
        }
        let held: Vec<u32> = self.pins.keys().copied().collect();
        for l in held {
            if let Ok(i) = replace.binary_search_by_key(&l, |e| e.0) {
                self.move_pins(l, replace[i].1 >> 1);
            }
        }
    }

    /// The sweep (see the module doc): counts the references again and removes the gates that
    /// nothing reads, and the gates that only they read, in frontiers.
    fn sweep<P: Par>(&self, par: &P, faults: ApplyFaults) -> Swept {
        let n = self.ops.len();
        let rc = F::counts(&self.fan, par, n);
        let pins = (!faults.sweep_ignores_roles).then_some(&self.pins);
        count_into(par, &rc, &self.ops, &self.drv, pins);
        let first: Vec<Vec<u32>> = par.map(n.div_ceil(BLOCK), |b| {
            (b * BLOCK.max(1)..((b + 1) * BLOCK).min(n))
                .filter(|&l| l != 0 && self.ops[l][0] < NOGATE && rc.get(l as u32) == 0)
                .map(|l| l as u32)
                .collect()
        });
        let mut frontier = join(par, &first);
        let mut dead: Vec<Vec<u32>> = Vec::new();
        let mut ev_parts: Vec<Vec<Event>> = Vec::new();
        let mut key_parts: Vec<KeyList> = Vec::new();
        while !frontier.is_empty() {
            let cur = &frontier;
            let rc = &rc;
            let parts: Vec<(Vec<u32>, Vec<Event>, KeyList)> =
                par.map(cur.len().div_ceil(SWEEP_TASK), |c| {
                    let (mut next, mut ev, mut keys) = (Vec::new(), Vec::new(), Vec::new());
                    for &g in &cur[c * SWEEP_TASK..((c + 1) * SWEEP_TASK).min(cur.len())] {
                        let e = self.ops[g as usize];
                        if let Some(k) = gate_key(e, self.tags.get(g)) {
                            keys.push((k, g));
                        }
                        for x in e {
                            let t = x >> 1;
                            if F::LISTS {
                                ev.push(Event {
                                    target: t,
                                    packed: pack_gate(g),
                                    add: false,
                                });
                            }
                            // the call that takes the count from 1 to 0 owns the operand
                            let prev = rc.at(t).fetch_sub(1, Ordering::AcqRel);
                            if prev == 1 && self.ops[t as usize][0] < NOGATE {
                                next.push(t);
                            }
                        }
                    }
                    (next, ev, keys)
                });
            let mut nexts = Vec::with_capacity(parts.len());
            for (nx, ev, keys) in parts {
                nexts.push(nx);
                ev_parts.push(ev);
                key_parts.push(keys);
            }
            dead.push(std::mem::take(&mut frontier));
            // the claims are in the order of the timing; the sorted frontier is the same set
            frontier = sort_par(par, join(par, &nexts));
        }
        let fill_event = Event {
            target: 0,
            packed: 0,
            add: false,
        };
        Swept {
            gates: sort_par(par, join(par, &dead)),
            events: join_with(par, &ev_parts, fill_event),
            keys: join_with(par, &key_parts, (Key::and(0, 0, 0), 0)),
        }
    }

    /// Makes the swept gates dead, one task for each block of ids that holds one.
    fn write_swept<P: Par>(&mut self, par: &P, gates: &[u32]) {
        if gates.is_empty() {
            return;
        }
        let n = self.ops.len();
        par.parts_mut(&mut self.ops, &block_bounds(n, BLOCK), |bi, chunk| {
            let (lo, hi) = ((bi * BLOCK) as u32, ((bi + 1) * BLOCK).min(n) as u32);
            let a = gates.partition_point(|&g| g < lo);
            let z = gates.partition_point(|&g| g < hi);
            for &g in &gates[a..z] {
                chunk[g as usize - bi * BLOCK] = [NOGATE, DEAD];
            }
        });
    }

    /// The keys of the gates that died or changed leave the table (when the node holds them),
    /// then the keys of the gates made or changed and of the live duplicates are offered to it
    /// (the lowest node of a key stays). A barrier between the two, so a key that a dead gate
    /// freed goes to a gate that stays, a duplicate the open found included. The gates that lose
    /// an offer, and the holders they displace, are the duplicates now. The pass over the
    /// duplicates (the gates a lower gate held the key of) runs in blocks like the offers.
    fn update_table<P: Par>(&mut self, par: &P, stale: &[(Key, u32)], fresh: &[(Key, u32)]) {
        let ndup = self.dups.len();
        let again_parts: Vec<KeyList> = par.map(ndup.div_ceil(BLOCK), |c| {
            self.dups[c * BLOCK..((c + 1) * BLOCK).min(ndup)]
                .iter()
                .filter(|&&d| self.is_gate_now(d))
                .filter_map(|&d| gate_key(self.ops[d as usize], self.tags.get(d)).map(|k| (k, d)))
                .collect()
        });
        let n_fresh = fresh.len().div_ceil(BLOCK);
        let n_offers = fresh.len() + again_parts.iter().map(Vec::len).sum::<usize>();
        self.table.reserve_par(par, n_offers);
        let t = self.table.striped();
        par.map(stale.len().div_ceil(BLOCK), |c| {
            for (k, id) in &stale[c * BLOCK..((c + 1) * BLOCK).min(stale.len())] {
                t.remove_if(k, *id);
            }
        });
        let lost: Vec<Vec<u32>> = par.map(n_fresh + again_parts.len(), |c| {
            let offers: &[(Key, u32)] = if c < n_fresh {
                &fresh[c * BLOCK..((c + 1) * BLOCK).min(fresh.len())]
            } else {
                &again_parts[c - n_fresh]
            };
            let mut lost = Vec::new();
            for &(k, id) in offers {
                let (holder, displaced) = t.offer_min(k, id);
                if holder != id {
                    lost.push(id);
                }
                lost.extend(displaced);
            }
            lost
        });
        drop(t);
        self.dups = sort_dedup_par(par, join(par, &lost));
    }
}

/// What an `apply` leaves in the session, for the tests that compare runs.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ApplyState {
    pub(crate) ops: Vec<[u32; 2]>,
    pub(crate) drv: Vec<u32>,
    pub(crate) died: Vec<u32>,
    pub(crate) touched: Vec<u32>,
    pub(crate) slot_dirty: Vec<u32>,
    pub(crate) journal: Vec<(u32, u32, bool)>,
    pub(crate) pins: Vec<(u32, u32)>,
    pub(crate) table: Vec<(Key, u32)>,
    pub(crate) n_made: u32,
    pub(crate) edits: u64,
}

#[cfg(test)]
impl<B: BorrowMut<BitIr>, F: FanMode> BitBody<B, F> {
    pub(crate) fn apply_state(&self) -> ApplyState {
        let sorted = |v: &Vec<u32>| {
            let mut v = v.clone();
            v.sort_unstable();
            v.dedup();
            v
        };
        ApplyState {
            ops: self.ops.clone(),
            drv: self.drv.clone(),
            died: sorted(&self.died),
            touched: sorted(&self.touched),
            slot_dirty: sorted(&self.slot_dirty),
            journal: self.journal(),
            pins: self.pin_list(),
            table: self.table.entries(),
            n_made: self.n_made,
            edits: self.edits,
        }
    }

    /// What the pass that uses `Counts` mode does first: offers every gate to the table.
    pub(crate) fn fill_table_for_test<P: Par>(&mut self, par: &P) {
        let gates: Vec<(Key, u32)> = (1..self.ops.len() as u32)
            .filter_map(|l| gate_key(self.ops[l as usize], self.tags.get(l)).map(|k| (k, l)))
            .collect();
        let t = self.table.striped();
        par.map(gates.len(), |i| {
            t.find_or_insert_min(gates[i].0, gates[i].1);
        });
    }

    /// Every claim of the table against the gates, for the tests: each entry names a live gate
    /// with that key, and every live gate with a key is held by a gate with that key.
    pub(crate) fn table_invariant(&self) -> Result<(), String> {
        for (k, id) in self.table.entries() {
            let e = self.ops[id as usize];
            if gate_key(e, self.tags.get(id)) != Some(k) {
                return Err(format!("the entry of node {id} is stale"));
            }
        }
        for l in 1..self.ops.len() as u32 {
            if let Some(k) = gate_key(self.ops[l as usize], self.tags.get(l)) {
                let Some(h) = self.table.get(&k) else {
                    return Err(format!("the key of node {l} is missing"));
                };
                if h > l {
                    return Err(format!("node {l} has the key but {h} holds it"));
                }
            }
        }
        Ok(())
    }

    /// The counters of `Counts` mode against a recount from the gates, slots and roles.
    pub(crate) fn recount_all(&self) -> Vec<u32> {
        let mut v = vec![0u32; self.ops.len()];
        for &[a, c] in &self.ops[1..] {
            if a < NOGATE {
                v[(a >> 1) as usize] += 1;
                v[(c >> 1) as usize] += 1;
            }
        }
        for &d in &self.drv {
            v[(d >> 1) as usize] += 1;
        }
        for (&l, &c) in &self.pins {
            v[l as usize] += c;
        }
        v
    }
}
