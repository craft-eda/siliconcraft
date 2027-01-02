//! The counts of the cells a replay made: for each instance with a counted part, the cycles each
//! leakage state held and the units of events each internal power group applied to (see
//! [`sc_power::counted`] for what each count means).
//!
//! # Evaluation
//!
//! The counts are not nodes of the graph. After the graph has been evaluated for a block of
//! cycles, the program of each counted instance ([`sc_power::counted::Program`], the parts of
//! its library cell merged) runs over the rows of the block that it reads, in a scratch of
//! `ops x W` words that one task owns, and the ones of each output, times its weight, are added
//! to the counters of the instance. A `prev` reads the row of a net or a state and the last
//! cycle of the block before (`craft_sim::Values::carry`), so the first lane of a block follows the
//! last lane of the one before. Instances are cut into tasks by the cost of their programs
//! (`craft_kernel::cost_ranges_by`); each instance is in one task, and the counters are integer
//! sums, so they are equal at any thread count and for any `W`.
//!
//! Memory: 8 bytes per counter and, in each task, `ops x W x 8` bytes of scratch, so at most
//! threads times the largest program times `W` words. Work: the operations of the programs once
//! per block, in cache; nothing grows with the number of cycles.

#![allow(
    clippy::needless_range_loop,
    reason = "the words of two or three rows are combined by index, as in the kernel"
)]

use craft_kernel::{TASK_COST, cost_ranges_by, csr_by_rows, for_ranges_mut, map_range};
use craft_sim::Values;
use sc_power::annotation::CellRows;
use sc_power::counted::{CellCounts, Item, Node, Op, Program, Ref};

use crate::netlist::Netlist;
use crate::plan::Plan;
use crate::run::Replay;

/// The counters of the counted instances of a plan.
#[derive(Debug, Default)]
pub struct Counters {
    /// The counters of every counted instance, one after the other.
    pub(crate) cnt: Vec<u64>,
    /// The instances of each task, as positions in `Plan::counted.inst`.
    ranges: Vec<std::ops::Range<usize>>,
    /// The first counter of each task, and the number of counters at the end.
    bounds: Vec<usize>,
}

impl Counters {
    /// The counters of every counted instance, one after the other (`CellPlan::cnt_off` gives
    /// where each starts).
    #[must_use]
    pub fn values(&self) -> &[u64] {
        &self.cnt
    }

    /// Zero counters for the counted instances of `plan`, cut into tasks for `words` words per
    /// row.
    ///
    /// # Errors
    /// The allocator's refusal.
    pub fn try_new(
        plan: &Plan,
        words: usize,
    ) -> Result<Counters, std::collections::TryReserveError> {
        let cp = &plan.counted;
        let n = cp.cnt_off.last().copied().unwrap_or(0) as usize;
        let mut cnt: Vec<u64> = Vec::new();
        cnt.try_reserve_exact(n)?;
        cnt.resize(n, 0);
        let task = (TASK_COST / words.max(1) as u64).max(1);
        let ranges = if cp.cost.len() > 1 {
            cost_ranges_by(&cp.cost, task)
        } else {
            Vec::new()
        };
        let mut bounds: Vec<usize> = ranges
            .iter()
            .map(|r| cp.cnt_off[r.start] as usize)
            .collect();
        bounds.push(n);
        Ok(Counters {
            cnt,
            ranges,
            bounds,
        })
    }

    /// Adds the first `valid` lanes of the block in `values` to the counters, in parallel by
    /// task. Call it after the graph is evaluated and before `Values::finish_block`.
    pub fn add_block(&mut self, plan: &Plan, values: &Values, valid: usize) {
        let cp = &plan.counted;
        if self.ranges.is_empty() || valid == 0 {
            return;
        }
        let nw = valid.div_ceil(64);
        let last = valid - (nw - 1) * 64;
        let last_mask = if last == 64 {
            u64::MAX
        } else {
            (1_u64 << last) - 1
        };
        let w = values.words();
        let max_ops = usize::try_from(plan.sizes.max_ops).unwrap_or(usize::MAX);
        let ranges = &self.ranges;
        for_ranges_mut(&mut self.cnt, &self.bounds, |t, slice| {
            let mut scratch = vec![0_u64; max_ops * w];
            let zeros = vec![0_u64; w];
            let base = cp.cnt_off[ranges[t].start] as usize;
            for j in ranges[t].clone() {
                let lc = cp.lc[j] as usize;
                let (from, to) = (
                    cp.cnt_off[j] as usize - base,
                    cp.cnt_off[j + 1] as usize - base,
                );
                let slots = &cp.slots[cp.slot_off[j] as usize..cp.slot_off[j + 1] as usize];
                run(
                    &plan.programs[lc],
                    cp.mask[j],
                    slots,
                    values,
                    (nw, last_mask),
                    (&mut scratch, &zeros),
                    &mut slice[from..to],
                );
            }
        });
    }
}

/// The value of a reference over `nw` words: the row and the mask that complements it.
#[inline]
fn get<'a>(
    r: Ref,
    slots: &[u32],
    values: &'a Values,
    done: &'a [u64],
    zeros: &'a [u64],
    w: usize,
) -> (&'a [u64], u64) {
    let m = if r.inv() { u64::MAX } else { 0 };
    match r.node() {
        Node::Zero => (zeros, m),
        Node::Var(i) => (values.row(slots[i] as usize), m),
        Node::Op(j) => (&done[j * w..(j + 1) * w], m),
    }
}

/// Runs one program over a block and adds its outputs to `out`.
fn run(
    p: &Program,
    mask: u64,
    slots: &[u32],
    values: &Values,
    (nw, last_mask): (usize, u64),
    (scratch, zeros): (&mut [u64], &[u64]),
    out: &mut [u64],
) {
    let w = values.words();
    for (j, op) in p.dag.ops.iter().enumerate() {
        let (done, rest) = scratch.split_at_mut(j * w);
        let dst = &mut rest[..w];
        let done: &[u64] = done;
        match *op {
            Op::And(a, b) => {
                let ((x, mx), (y, my)) = (
                    get(a, slots, values, done, zeros, w),
                    get(b, slots, values, done, zeros, w),
                );
                for t in 0..nw {
                    dst[t] = (x[t] ^ mx) & (y[t] ^ my);
                }
            }
            Op::Xor(a, b) => {
                let ((x, mx), (y, my)) = (
                    get(a, slots, values, done, zeros, w),
                    get(b, slots, values, done, zeros, w),
                );
                for t in 0..nw {
                    dst[t] = (x[t] ^ mx) ^ (y[t] ^ my);
                }
            }
            Op::Mux(s, a, b) => {
                let ((c, mc), (x, mx), (y, my)) = (
                    get(s, slots, values, done, zeros, w),
                    get(a, slots, values, done, zeros, w),
                    get(b, slots, values, done, zeros, w),
                );
                for t in 0..nw {
                    let c = c[t] ^ mc;
                    dst[t] = (c & (x[t] ^ mx)) | (!c & (y[t] ^ my));
                }
            }
            Op::Prev(a) => {
                // A `prev` reads a row (a net, a state or a pulse): the cycle before lane 0 is
                // the last cycle of the block before, or its own lane in the first block.
                let (x, m) = get(a, slots, values, done, zeros, w);
                let carry = match a.node() {
                    Node::Var(i) => values.carry(slots[i] as usize),
                    _ => None,
                };
                let mut before = carry.map_or(x[0] & 1, u64::from);
                for t in 0..nw {
                    dst[t] = ((x[t] << 1) | before) ^ m;
                    before = x[t] >> 63;
                }
            }
        }
    }
    let done: &[u64] = scratch;
    let mut first = 0;
    for (k, range) in p.part_outs.iter().enumerate() {
        let items = p.item_start[k + 1] - p.item_start[k];
        if mask >> k & 1 == 0 {
            continue;
        }
        for o in range.clone() {
            let (x, m) = get(p.dag.outs[o], slots, values, done, zeros, w);
            let mut ones = 0_u64;
            for t in 0..nw {
                let lane = if t + 1 == nw { last_mask } else { u64::MAX };
                ones += u64::from(((x[t] ^ m) & lane).count_ones());
            }
            let term = p.terms[o];
            out[first + usize::from(term.item)] += u64::from(term.weight) * ones;
        }
        first += items;
    }
}

/// The error for counts that do not fit 32 bit offsets.
fn too_many_words(instances: usize) -> craft_api::diag::Diagnostic {
    craft_api::diag::Diagnostic::new(
        crate::codes::RPL0060,
        format!(
            "the counts of {instances} instances need more than {} words, which 32 bit offsets \
             cannot address",
            u32::MAX
        ),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn counts_that_do_not_fit_32_bit_offsets_are_an_error_with_the_number_of_instances() {
        let e = super::too_many_words(5_000_000_000);
        assert_eq!(e.code().as_str(), "RPL0060");
        assert_eq!(
            e.message,
            "the counts of 5000000000 instances need more than 4294967295 words, which 32 bit \
             offsets cannot address"
        );
    }
}

/// The counted parts summed over the design, for the report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CountedReport {
    /// The instances with at least one counted part.
    pub instances: u64,
    /// The counted leakage parts.
    pub leakage_parts: u64,
    /// The counted internal power parts (one per pin).
    pub pin_parts: u64,
    /// The output changes of the counted parts ([`Item::Changes`]).
    pub changes: u64,
    /// The output changes for which more than one pin was decisive, so the energy was split
    /// ([`Item::Multi`]).
    pub multi: u64,
    /// The first instances of `multi`, as positions in [`Netlist::insts`].
    pub multi_first: Vec<u32>,
    /// The output changes no group applied to ([`Item::Unmatched`]).
    pub unmatched: u64,
    /// The first instances of `unmatched`.
    pub unmatched_first: Vec<u32>,
    /// The output changes of a sequential cell with an asynchronous clear or preset holding
    /// ([`Item::Async`]).
    pub asynchronous: u64,
    /// The first instances of `asynchronous`.
    pub asynchronous_first: Vec<u32>,
}

/// The words of the counts by instance: the instance, the end of its words, and the words.
pub struct CellWords {
    /// The instances as positions in [`Netlist::insts`], ascending.
    pub inst: Vec<u32>,
    /// The end of the words of each instance.
    pub ends: Vec<u64>,
    /// The words: for each instance the key of its cell, the mask of its counted parts and their
    /// counts.
    pub words: Vec<u64>,
}

impl Replay {
    /// The counts of the cells by instance, as the words the annotation stores.
    ///
    /// # Errors
    /// `RPL0060` when the words do not fit 32 bit offsets.
    pub fn cell_words(&self, nl: &Netlist<'_>) -> Result<CellWords, craft_api::diag::Diagnostic> {
        let cp = &self.plan.counted;
        let n = cp.inst.len();
        let csr = csr_by_rows(
            n,
            0u64,
            |j| 2 + cp.cnt_off[j + 1] - cp.cnt_off[j],
            |j, row| {
                row[0] = self.plan.keys[nl.insts[cp.inst[j] as usize].lc.index()];
                row[1] = cp.mask[j];
                let (a, b) = (cp.cnt_off[j] as usize, cp.cnt_off[j + 1] as usize);
                row[2..].copy_from_slice(&self.counters.cnt[a..b]);
            },
        )
        .ok_or_else(|| too_many_words(n))?;
        Ok(CellWords {
            inst: cp.inst.clone(),
            ends: csr.offsets.iter().skip(1).map(|&o| u64::from(o)).collect(),
            words: csr.items,
        })
    }

    /// The counts of the cells by design instance row, as `power.report` reads them.
    ///
    /// # Errors
    /// As [`Replay::cell_words`].
    pub fn cell_counts(&self, nl: &Netlist<'_>) -> Result<CellCounts, craft_api::diag::Diagnostic> {
        let w = self.cell_words(nl)?;
        #[allow(
            clippy::cast_precision_loss,
            reason = "ticks and cycles are far below 2^52"
        )]
        let ns = self.duration_ticks() * self.tick_fs as f64 / 1e6;
        Ok(CellCounts::new(
            self.cycles,
            ns,
            w.inst.iter().map(|&k| nl.insts[k as usize].row).collect(),
            w.ends,
            w.words,
        ))
    }

    /// The counts of the cells by instance name, for the annotation.
    ///
    /// # Errors
    /// As [`Replay::cell_words`].
    pub fn cell_rows(&self, nl: &Netlist<'_>) -> Result<CellRows, craft_api::diag::Diagnostic> {
        let w = self.cell_words(nl)?;
        Ok(CellRows {
            cycles: self.cycles,
            names: map_range(w.inst.len(), |i| nl.inst_name(w.inst[i] as usize)),
            ends: w.ends,
            words: w.words,
        })
    }

    /// The counted parts summed over the design.
    #[must_use]
    pub fn counted_report(&self, nl: &Netlist<'_>) -> CountedReport {
        let cp = &self.plan.counted;
        let n = cp.inst.len();
        let parts: Vec<CountedReport> = map_range(n.div_ceil(craft_kernel::GRAIN), |c| {
            let mut r = CountedReport::default();
            for j in c * craft_kernel::GRAIN..((c + 1) * craft_kernel::GRAIN).min(n) {
                let k = cp.inst[j];
                let lc = nl.insts[k as usize].lc.index();
                let parts = &self.plan.cell_parts[lc].parts;
                r.instances += 1;
                let mut at = cp.cnt_off[j] as usize;
                for (i, part) in parts.iter().enumerate() {
                    if cp.mask[j] >> i & 1 == 0 {
                        continue;
                    }
                    match part.kind {
                        sc_power::counted::PartKind::Leakage => r.leakage_parts += 1,
                        _ => r.pin_parts += 1,
                    }
                    for (item, &v) in part.items.iter().zip(&self.counters.cnt[at..]) {
                        let (total, first) = match item {
                            Item::Changes => {
                                r.changes += v;
                                continue;
                            }
                            Item::Multi => (&mut r.multi, &mut r.multi_first),
                            Item::Unmatched => (&mut r.unmatched, &mut r.unmatched_first),
                            Item::Async => (&mut r.asynchronous, &mut r.asynchronous_first),
                            _ => continue,
                        };
                        *total += v;
                        if v > 0 && first.len() < crate::mapping::FIRST && first.last() != Some(&k)
                        {
                            first.push(k);
                        }
                    }
                    at += part.items.len();
                }
            }
            r
        });
        let mut out = CountedReport::default();
        for r in parts {
            out.instances += r.instances;
            out.leakage_parts += r.leakage_parts;
            out.pin_parts += r.pin_parts;
            out.changes += r.changes;
            out.multi += r.multi;
            out.unmatched += r.unmatched;
            out.asynchronous += r.asynchronous;
            for (dst, src) in [
                (&mut out.multi_first, r.multi_first),
                (&mut out.unmatched_first, r.unmatched_first),
                (&mut out.asynchronous_first, r.asynchronous_first),
            ] {
                let room = crate::mapping::FIRST.saturating_sub(dst.len());
                dst.extend(src.into_iter().take(room));
            }
        }
        out
    }
}
