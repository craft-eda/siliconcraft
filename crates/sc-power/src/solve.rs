//! The order of the evaluation and the solution of the cyclic parts.
//!
//! The graph of the nets has an arc from every net a net reads to the net. The reads of the
//! same cycle (the inputs of a combinational cell, the clock of a clock gate, the clock net of a
//! register and the input pins of its output function) are forward arcs; the reads of the data
//! and next-state nets of a register, and the enable and test enable of a clock gate, are back
//! arcs. Strongly connected components of the whole graph (`craft_kernel::cyclic_components`) hold
//! the feedback through registers; the condensation is acyclic and its levels give the order of
//! evaluation:
//!
//! - A net on no cycle is evaluated once, after every net it reads.
//! - A component is solved by sweeps over its nets in the order of their forward levels (its
//!   waves), so a same-cycle read sees the value of the current sweep (Gauss-Seidel along the
//!   forward arcs), and a back read always sees the value of the previous sweep (Jacobi): never
//!   a value written in the same sweep.
//! - The sweeps are event-driven. A net signals its readers when its value is more than
//!   [`EVENT_TOLERANCE`] from the value it last signalled (not from the value of its last
//!   evaluation, so small changes add up until they signal). A forward reader is evaluated in
//!   the same sweep, a back reader in the next one, and the first sweep evaluates every net.
//!   The nets to evaluate in a wave are the set bits of a bit map of the component, which the
//!   signals of the sweep fill: the evaluations follow the changes, and a sweep reads one word of
//!   the map for 64 members, not every member.
//! - A register that reads the component through its next-state function takes the value of
//!   its rule (substitution, Jacobi) until it is seen to oscillate (the sign of its step flips
//!   between two evaluations); from then on it takes the mean of the old and the new value, which
//!   has the same fixed points and removes a swing between two values (averaged iteration, Mann
//!   1953, with the step halved only where substitution swings). A damped register is evaluated
//!   again while its own step is large, because its new value depends on its old one.
//! - The sweeps stop when no net is left to evaluate, or when the estimate of the distance to
//!   the fixed point is at most [`TOLERANCE`] for every net. The estimate is made for each net from its own
//!   last three changes: `r` is the larger of the two ratios of consecutive changes (a
//!   geometric tail of ratio `r` after a change `c` adds up to `c r / (1 - r)`, Picard
//!   iteration; the larger of two ratios, because the decay of a fast mode leaves a slow one
//!   behind) and the component takes the largest estimate. A net whose ratio is not known or
//!   not below 1 and that changed by more than [`EVENT_TOLERANCE`] keeps the component going. The change of a damped register counts twice its step (its residual). A
//!   component that is not settled after `power.max_passes` sweeps is `PWR0004` with its size
//!   and the estimate.
//!
//! The condensation runs with `craft_kernel::run_waves`: the items of a level are the nets on no
//! cycle and the components, cut by cost into chunks that run in parallel. Inside a component
//! each wave is cut by the cost of its nets to evaluate into chunks of [`WAVE_CHUNK_COST`] that
//! run in parallel, each writing its own range of the slots of the wave in place, so there is no
//! serial copy per sweep. The result does not depend on the thread count or the cut: a read is
//! of a value fixed before its level, a wave or a sweep, the signals set bits (a set does not
//! depend on the order) and the estimate is a maximum.
//!
//! Serial: the search for the components outside the forward-backward steps, and the copy of
//! the values of a component into the table of the design once, when it is done. Each sweep
//! has two serial parts that grow with the changes and not with the component: the cut of the
//! chunks of a wave that has fewer than [`INLINE_NETS`] nets to evaluate, which is evaluated on the
//! calling thread, and a copy of the evaluated nets into the values of the last sweep, which is
//! in parallel above a block. Memory: per member a slot (72 bytes), the values of the last sweep
//! (24 bytes), three bit maps and the readers (two `u32` arrays by arc), at most the members
//! evaluated in a sweep as a list; a chunk of the condensation holds its output until its batch
//! is appended.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use craft_db::Csr;
use craft_kernel::{
    Job, WaveStats, Waves, cost_ranges_by, csr_from_pairs, fill_rows, for_ranges_mut, map_range,
    row_offsets, run_waves,
};

use crate::activity::{Activity, SolveStats, TOLERANCE};
use crate::rules::{HIST_DAMPED, HIST_RATIO, Local, Model, NONE, Rd, Slot, change};

/// A net whose value is further than this from the value it last signalled signals its readers:
/// a sixteenth of the tolerance of the stop test (a data constant: the changes left out of the
/// sweeps stay under it for each net, however many sweeps there are).
pub(crate) const EVENT_TOLERANCE: f64 = TOLERANCE / 16.0;

/// The sweeps a component is expected to need, for the cost of its chunk.
pub(crate) const SWEEPS_GUESS: u32 = 4;

/// The cost of a chunk of one wave of a component (a data constant, a few dozen nets: the
/// chunk cut never changes a result, only the balance).
pub(crate) const WAVE_CHUNK_COST: u64 = 512;

/// A wave with fewer nets to evaluate is cut and evaluated on the calling thread.
const INLINE_NETS: usize = 64;

/// Positions that one task of a pass over the map or the list of a wave takes.
const BLOCK: usize = 4096;

/// The components of the whole graph.
pub(crate) struct Comps {
    /// The component of each net, `NONE` for a net on no cycle.
    pub comp: Vec<u32>,
    /// The nets of all components, component by component, each by forward level, then by index.
    pub flat: Vec<u32>,
    /// The start of each component in `flat`, and the end of the last.
    pub start: Vec<u32>,
    /// The position of a net in its component.
    pub pos: Vec<u32>,
    /// The cost of a component: its nets for the expected sweeps.
    pub cost: Vec<u32>,
    /// The forward level of each net.
    pub fwd: Vec<u32>,
}

impl Comps {
    /// The nets of component `c`.
    pub(crate) fn members(&self, c: usize) -> &[u32] {
        &self.flat[self.start[c] as usize..self.start[c + 1] as usize]
    }
}

pub(crate) struct Params {
    pub max_sweeps: usize,
    pub dscale: f64,
    pub chunk_cost: u64,
}

/// What one component did.
#[derive(Clone, Copy)]
struct CompStat {
    size: u32,
    sweeps: u32,
    evals: u64,
    residual: f64,
    settled: bool,
    /// The most chunks of one wave of a sweep.
    chunks: u32,
}

/// The chunk output: the activities of the nets of the chunk in the order of its items (a net
/// on no cycle, or the members of a component), and what the components did.
struct Out {
    acts: Vec<Activity>,
    comps: Vec<CompStat>,
    nets: u64,
}

/// The state of the evaluation.
struct Run {
    acts: Vec<Activity>,
    stats: SolveStats,
    worst: Option<(f64, u32, u32)>,
}

/// The result: the activities, what was done, and the worst unsettled component (its
/// residual, size and sweeps).
pub(crate) struct Solved {
    pub acts: Vec<Activity>,
    pub stats: SolveStats,
    pub worst: Option<(f64, u32, u32)>,
}

struct Cx<'a> {
    model: &'a Model,
    comps: &'a Comps,
    p: &'a Params,
    job: &'a Job,
}

/// A set of positions that threads fill at once: setting a bit does not depend on the order.
struct Bits(Vec<AtomicU64>);

impl Bits {
    fn new(n: usize) -> Bits {
        Bits(map_range(n.div_ceil(64), |_| AtomicU64::new(0)))
    }

    fn all(n: usize) -> Bits {
        let b = Bits::new(n);
        for (w, a) in b.0.iter().enumerate() {
            let rest = n - w * 64;
            a.store(
                if rest >= 64 {
                    u64::MAX
                } else {
                    (1_u64 << rest) - 1
                },
                Ordering::Relaxed,
            );
        }
        b
    }

    fn set(&self, i: u32) {
        self.0[i as usize / 64].fetch_or(1 << (i % 64), Ordering::Relaxed);
    }

    /// The bits of word `w` that lie in positions `lo..hi`.
    fn mask(w: usize, lo: usize, hi: usize) -> u64 {
        let from = lo.saturating_sub(w * 64);
        let to = (hi - w * 64).min(64);
        let high = if to == 64 {
            u64::MAX
        } else {
            (1_u64 << to) - 1
        };
        (u64::MAX << from) & high
    }

    /// Removes the set positions in `lo..hi` and returns them, ascending. A pass over one word
    /// for 64 positions; in parallel above [`BLOCK`] positions.
    fn take(&self, lo: usize, hi: usize) -> Vec<u32> {
        if lo >= hi {
            return Vec::new();
        }
        let (w0, w1) = (lo / 64, (hi - 1) / 64);
        let drain = |w: usize, out: &mut dyn FnMut(u32)| {
            let m = Bits::mask(w, lo, hi);
            let mut v = self.0[w].fetch_and(!m, Ordering::Relaxed) & m;
            while v != 0 {
                let b = v.trailing_zeros() as usize;
                out(u32::try_from(w * 64 + b).unwrap_or(NONE));
                v &= v - 1;
            }
        };
        let blocks = (w1 - w0 + 1).div_ceil(BLOCK / 64);
        let offsets = (blocks > 1)
            .then(|| {
                row_offsets(blocks, |b| {
                    let mut k = 0_u32;
                    for w in word_block(w0, w1, b) {
                        k += (self.0[w].load(Ordering::Relaxed) & Bits::mask(w, lo, hi))
                            .count_ones();
                    }
                    k
                })
            })
            .flatten();
        let Some(offsets) = offsets else {
            let mut out = Vec::new();
            for w in w0..=w1 {
                drain(w, &mut |p| out.push(p));
            }
            return out;
        };
        fill_rows(&offsets, 0_u32, |b, row| {
            let mut k = 0;
            for w in word_block(w0, w1, b) {
                drain(w, &mut |p| {
                    row[k] = p;
                    k += 1;
                });
            }
        })
    }
}

/// The words of block `b` of the words `w0..=w1`.
fn word_block(w0: usize, w1: usize, b: usize) -> std::ops::Range<usize> {
    let per = BLOCK / 64;
    w0 + b * per..(w0 + (b + 1) * per).min(w1 + 1)
}

/// The fixed part of a component: its waves and who reads whom.
struct Shape {
    /// The start of each wave in the positions, and the number of members.
    waves: Vec<usize>,
    /// The members that read a member in the same cycle, by position of the read member.
    fwd: Csr<u32>,
    /// The members that read a member a cycle later.
    back: Csr<u32>,
}

/// The values the sweeps of one component share: the signals and the estimate.
struct Sweep {
    /// The members to evaluate in this sweep.
    pend: Bits,
    /// The members to evaluate in the next sweep.
    next: Bits,
    /// Whether a member was put in `next`.
    any_next: AtomicBool,
    /// The nets of this sweep that are open: the estimate of their evaluation is above the
    /// tolerance, or they changed by more than the event tolerance and have no estimate.
    open: AtomicU64,
    /// The largest estimate of an open net of this sweep, as the bits of a non-negative number
    /// (which order as numbers do).
    est: AtomicU64,
}

/// What the evaluations of one sweep of a component read.
struct Env<'a> {
    acts: &'a [Activity],
    prev: &'a [Activity],
    sh: &'a Shape,
    sw: &'a Sweep,
    c: usize,
    sweep: u32,
}

impl Cx<'_> {
    /// The readers of the members of component `c`, in two tables by the position of the member
    /// that is read. `None` when a table does not fit the `u32` offsets.
    fn shape(&self, c: usize) -> Option<Shape> {
        let members = self.comps.members(c);
        let m = members.len();
        let cid = u32::try_from(c).unwrap_or(NONE);
        let comps = self.comps;
        let reads = |i: usize, f: &mut dyn FnMut(u32, u32, bool)| {
            self.model.event_reads(members[i], |net, back| {
                if comps.comp[net as usize] == cid {
                    f(
                        comps.pos[net as usize],
                        u32::try_from(i).unwrap_or(NONE),
                        back,
                    );
                }
            });
        };
        let mut fwd: Vec<(u32, u32)> = Vec::new();
        let mut back: Vec<(u32, u32)> = Vec::new();
        if m < BLOCK {
            for i in 0..m {
                reads(i, &mut |src, dst, b| {
                    if b {
                        back.push((src, dst));
                    } else {
                        fwd.push((src, dst));
                    }
                });
            }
        } else {
            for (want, out) in [(false, &mut fwd), (true, &mut back)] {
                let offsets = row_offsets(m, |i| {
                    let mut k = 0_u32;
                    reads(i, &mut |_, _, b| k += u32::from(b == want));
                    k
                })?;
                *out = fill_rows(&offsets, (0_u32, 0_u32), |i, row| {
                    let mut k = 0;
                    reads(i, &mut |src, dst, b| {
                        if b == want {
                            row[k] = (src, dst);
                            k += 1;
                        }
                    });
                });
            }
        }
        let table = |pairs: &[(u32, u32)]| -> Option<Csr<u32>> {
            if pairs.len() < BLOCK {
                // A counting sort on the calling thread.
                let mut offsets = vec![0_u32; m + 1];
                for &(s, _) in pairs {
                    offsets[s as usize + 1] += 1;
                }
                for i in 0..m {
                    offsets[i + 1] += offsets[i];
                }
                let mut at: Vec<u32> = offsets[..m].to_vec();
                let mut items = vec![0_u32; pairs.len()];
                for &(s, d) in pairs {
                    items[at[s as usize] as usize] = d;
                    at[s as usize] += 1;
                }
                Some(Csr { offsets, items })
            } else {
                csr_from_pairs(m, pairs).ok()
            }
        };
        let fwd = table(&fwd)?;
        let back = table(&back)?;
        // The waves: runs of equal forward level.
        let level = |i: usize| comps.fwd[members[i] as usize];
        let mut waves = vec![0_usize];
        for i in 1..m {
            if level(i) != level(i - 1) {
                waves.push(i);
            }
        }
        waves.push(m);
        Some(Shape { waves, fwd, back })
    }

    /// Net `i` of component `c` in sweep `sweep`: takes the value of its rule (a step of the
    /// iteration for a register), signals the readers when it moved enough, and adds to the
    /// estimate.
    fn eval(&self, e: &Env<'_>, before: &[Slot], i: usize, slot: &mut Slot) {
        let Env {
            acts,
            prev,
            sh,
            sw,
            c,
            sweep,
        } = *e;
        let net = self.comps.members(c)[i];
        let cid = u32::try_from(c).unwrap_or(NONE);
        let comps = self.comps;
        let rd = Rd {
            acts,
            local: Some(Local {
                comp: cid,
                comp_of: &comps.comp,
                pos: &comps.pos,
                cur: before,
                prev,
            }),
        };
        let g = self.model.eval(&rd, net);
        let dscale = self.p.dscale;
        let old = slot.act;
        let damped = slot.hist & HIST_DAMPED != 0;
        let new = if damped {
            Activity {
                density: f64::midpoint(old.density, g.density),
                prob: f64::midpoint(old.prob, g.prob),
                source: g.source,
            }
        } else {
            g
        };
        // A damped step is half the residual.
        let ch = change(&old, &new, dscale) * if damped { 2.0 } else { 1.0 };
        let mut flipped = false;
        if !damped && self.model.iterative(net, |l| comps.comp[l as usize] == cid) {
            let (sp, sd) = (
                sign(new.prob - old.prob),
                sign((new.density - old.density) / (old.density + new.density + dscale)),
            );
            let (op, od) = (slot.hist & 3, (slot.hist >> 2) & 3);
            if (sp != 0 && op != 0 && sp != op) || (sd != 0 && od != 0 && sd != od) {
                slot.hist |= HIST_DAMPED;
                flipped = true;
            }
            if sp != 0 {
                slot.hist = (slot.hist & !3) | sp;
            }
            if sd != 0 {
                slot.hist = (slot.hist & !0b1100) | (sd << 2);
            }
        }
        slot.act = new;
        // The estimate of the distance to the fixed point, from the last two changes of the net.
        // The ratio of the last two changes, and the largest of it and the ratio before: one
        // ratio alone can be the decay of a fast mode that leaves a slow one behind.
        let known = slot.last_sweep != 0 && sweep - slot.last_sweep <= 2 && slot.last > 0.0;
        let now = known.then(|| ch / slot.last);
        let ratio = now
            .filter(|_| slot.hist & HIST_RATIO != 0)
            .map(|r| r.max(slot.ratio))
            .filter(|&r| r < 1.0);
        let est = ratio.map_or(ch, |r| ch * r / (1.0 - r));
        // The sweeps do not stop while a net evaluated in them is open.
        let open = est > TOLERANCE || (ratio.is_none() && ch > EVENT_TOLERANCE);
        if open {
            sw.open.fetch_add(1, Ordering::Relaxed);
            sw.est.fetch_max(est.to_bits(), Ordering::Relaxed);
        }
        // A damped register that is open, and a net whose estimate is above the tolerance, are
        // evaluated again, whether an input moved or not: a slow mode moves them by less than the
        // event tolerance in each sweep (in steps that the signals make uneven), and the new
        // value of a damped register depends on its old one.
        let again = flipped || (damped && open) || (ratio.is_some() && est > TOLERANCE);
        // The steps of a register that has just been damped are half the steps before: a ratio
        // with them says nothing about the convergence, so the estimate starts again.
        slot.last = if flipped { 0.0 } else { ch };
        slot.last_sweep = sweep;
        slot.ratio = if flipped { 0.0 } else { now.unwrap_or(0.0) };
        if now.is_some() && !flipped {
            slot.hist |= HIST_RATIO;
        } else {
            slot.hist &= !HIST_RATIO;
        }
        let me = u32::try_from(i).unwrap_or(NONE);
        if change(&slot.seen, &new, dscale) > EVENT_TOLERANCE {
            slot.seen = new;
            for &r in sh.fwd.row(i) {
                sw.pend.set(r);
            }
            for &r in sh.back.row(i) {
                sw.next.set(r);
            }
            if !sh.back.row(i).is_empty() {
                sw.any_next.store(true, Ordering::Relaxed);
            }
        }
        if again {
            sw.next.set(me);
            sw.any_next.store(true, Ordering::Relaxed);
        }
    }

    /// Evaluates the members `list` (ascending positions) of the wave `lo..hi`.
    fn wave(
        &self,
        e: &Env<'_>,
        slots: &mut [Slot],
        (lo, hi): (usize, usize),
        list: &[u32],
    ) -> usize {
        let members = self.comps.members(e.c);
        let (before, rest) = slots.split_at_mut(lo);
        let before: &[Slot] = before;
        let mine = &mut rest[..hi - lo];
        let cost = |k: usize| self.model.cost(members[list[k] as usize]);
        let prefix = if list.len() < INLINE_NETS {
            let mut p = Vec::with_capacity(list.len() + 1);
            let mut sum = 0_u32;
            p.push(0);
            for k in 0..list.len() {
                sum = sum.saturating_add(cost(k));
                p.push(sum);
            }
            p
        } else {
            row_offsets(list.len(), cost).unwrap_or_else(|| vec![0; list.len() + 1])
        };
        let ranges = cost_ranges_by(&prefix, WAVE_CHUNK_COST);
        if ranges.len() <= 1 {
            for &p in list {
                let i = p as usize;
                self.eval(e, before, i, &mut mine[i - lo]);
            }
            return 1;
        }
        // Chunk `k` writes the slots from its first net to the first net of the next chunk.
        let mut bounds: Vec<usize> = Vec::with_capacity(ranges.len() + 1);
        bounds.push(0);
        bounds.extend(ranges.iter().skip(1).map(|r| list[r.start] as usize - lo));
        bounds.push(hi - lo);
        for_ranges_mut(mine, &bounds, |k, slice| {
            for &p in &list[ranges[k].clone()] {
                let i = p as usize;
                self.eval(e, before, i, &mut slice[i - lo - bounds[k]]);
            }
        });
        ranges.len()
    }

    fn solve_comp(&self, acts: &[Activity], c: usize) -> (Vec<Activity>, CompStat) {
        let members = self.comps.members(c);
        let m = members.len();
        let mut stat = CompStat {
            size: u32::try_from(m).unwrap_or(u32::MAX),
            sweeps: 0,
            evals: 0,
            residual: 0.0,
            settled: false,
            chunks: 0,
        };
        let Some(sh) = self.shape(c) else {
            return (members.iter().map(|&n| acts[n as usize]).collect(), stat);
        };
        let slot_of = |i: usize| {
            let a = acts[members[i] as usize];
            Slot {
                act: a,
                seen: a,
                last: 0.0,
                ratio: 0.0,
                last_sweep: 0,
                hist: 0,
            }
        };
        let mut slots: Vec<Slot> = if m < BLOCK {
            (0..m).map(slot_of).collect()
        } else {
            map_range(m, slot_of)
        };
        let mut prev: Vec<Activity> = slots.iter().map(|s| s.act).collect();
        let mut sw = Sweep {
            pend: Bits::all(m),
            next: Bits::new(m),
            any_next: AtomicBool::new(false),
            open: AtomicU64::new(0),
            est: AtomicU64::new(0),
        };
        // The open nets and the estimate of the last sweep.
        let (mut last_open, mut last_est) = (0_u64, 0.0_f64);
        let mut done: Vec<u32> = Vec::new();
        for sweep in 1..=u32::try_from(self.p.max_sweeps).unwrap_or(u32::MAX) {
            if sweep > 1 && !sw.any_next.swap(false, Ordering::Relaxed) {
                stat.settled = true;
                break;
            }
            done.clear();
            {
                let e = Env {
                    acts,
                    prev: &prev,
                    sh: &sh,
                    sw: &sw,
                    c,
                    sweep,
                };
                for w in 0..sh.waves.len() - 1 {
                    let (lo, hi) = (sh.waves[w], sh.waves[w + 1]);
                    let list = sw.pend.take(lo, hi);
                    if list.is_empty() {
                        continue;
                    }
                    let k = self.wave(&e, &mut slots, (lo, hi), &list);
                    stat.chunks = stat.chunks.max(u32::try_from(k).unwrap_or(u32::MAX));
                    done.extend_from_slice(&list);
                }
            }
            stat.evals += done.len() as u64;
            // The values of the last sweep, for the reads of the next one.
            refresh(&mut prev, &slots, &done);
            std::mem::swap(&mut sw.pend, &mut sw.next);
            stat.sweeps = sweep;
            // The nets of a sweep are those a signal or a step brought: the sweeps stop when two
            // in a row have no open net (the signals can bring a net every other sweep).
            let (open, est) = (
                sw.open.swap(0, Ordering::Relaxed),
                f64::from_bits(sw.est.swap(0, Ordering::Relaxed)),
            );
            stat.residual = est.max(last_est);
            if open == 0 && last_open == 0 {
                stat.settled = true;
                break;
            }
            (last_open, last_est) = (open, est);
            if self.job.check().is_err() {
                break;
            }
        }
        let out = if m < BLOCK {
            slots.iter().map(|s| s.act).collect()
        } else {
            map_range(m, |i| slots[i].act)
        };
        (out, stat)
    }
}

/// The sign of a step, 1 up and 2 down, 0 for a step under the event tolerance.
fn sign(x: f64) -> u8 {
    if x > EVENT_TOLERANCE {
        1
    } else if x < -EVENT_TOLERANCE {
        2
    } else {
        0
    }
}

/// `prev[p] = slots[p].act` for the positions `done` (ascending), each block of them in a task
/// that owns the range of `prev` between its first position and the first of the next block.
fn refresh(prev: &mut [Activity], slots: &[Slot], done: &[u32]) {
    if done.len() <= BLOCK {
        for &p in done {
            prev[p as usize] = slots[p as usize].act;
        }
        return;
    }
    let blocks = done.len().div_ceil(BLOCK);
    let mut bounds: Vec<usize> = Vec::with_capacity(blocks + 1);
    bounds.push(0);
    bounds.extend((1..blocks).map(|b| done[b * BLOCK] as usize));
    bounds.push(prev.len());
    for_ranges_mut(prev, &bounds, |b, slice| {
        for &p in &done[b * BLOCK..((b + 1) * BLOCK).min(done.len())] {
            slice[p as usize - bounds[b]] = slots[p as usize].act;
        }
    });
}

/// Evaluates the items of `waves` (the nets on no cycle and the first member of each
/// component) in order, from the activities `acts` of the nets that are fixed.
pub(crate) fn solve(
    model: &Model,
    comps: &Comps,
    waves: &Waves,
    acts: Vec<Activity>,
    p: &Params,
    job: &Job,
) -> Solved {
    let cx = Cx {
        model,
        comps,
        p,
        job,
    };
    let mut run = Run {
        acts,
        stats: SolveStats::default(),
        worst: None,
    };
    let tally: WaveStats = run_waves(
        waves,
        &mut run,
        p.chunk_cost,
        |_, v| {
            let c = comps.comp[v as usize];
            if c == NONE {
                model.cost(v)
            } else {
                comps.cost[c as usize]
            }
        },
        |r, chunk| {
            let mut out = Out {
                acts: Vec::new(),
                comps: Vec::new(),
                nets: 0,
            };
            for &v in chunk {
                let c = comps.comp[v as usize];
                if c == NONE {
                    let rd = Rd {
                        acts: &r.acts,
                        local: None,
                    };
                    out.acts.push(model.eval(&rd, v));
                    out.nets += 1;
                } else {
                    let (a, s) = cx.solve_comp(&r.acts, c as usize);
                    out.acts.extend(a);
                    out.comps.push(s);
                }
            }
            out
        },
        |r, chunk, out| {
            let mut next = out.acts.into_iter();
            for &v in chunk {
                let c = comps.comp[v as usize];
                if c == NONE {
                    if let Some(a) = next.next() {
                        r.acts[v as usize] = a;
                    }
                } else {
                    for &m in comps.members(c as usize) {
                        if let Some(a) = next.next() {
                            r.acts[m as usize] = a;
                        }
                    }
                }
            }
            r.stats.evaluations += out.nets;
            for s in out.comps {
                let st = &mut r.stats;
                st.components += 1;
                st.largest = st.largest.max(s.size);
                st.sweeps = st.sweeps.max(s.sweeps);
                st.evaluations += s.evals;
                st.widest_comp_chunks = st.widest_comp_chunks.max(u64::from(s.chunks));
                if !s.settled {
                    st.unsettled += 1;
                    if r.worst.is_none_or(|(res, _, _)| s.residual > res) {
                        r.worst = Some((s.residual, s.size, s.sweeps));
                    }
                }
            }
        },
    );
    let mut stats = run.stats;
    stats.waves = tally.waves;
    stats.widest_wave_chunks = tally.widest;
    Solved {
        acts: run.acts,
        stats,
        worst: run.worst,
    }
}
