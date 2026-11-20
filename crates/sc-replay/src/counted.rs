//! The counts of the cells a replay made: for each instance with a counted part, the cycles each
//! leakage state held and the events each internal power group applied to (see
//! [`sc_power::counted`] for what each count means).
//!
//! The counts are the ones of the rows of the graph (`sc_sim::Counts`), so they are integers and
//! equal at any thread count and for any `W`. Work: one pass over the counted parts in parallel
//! by instance, then the copy into one table; nothing grows with the number of cycles.

use sc_kernel::{GRAIN, csr_by_rows, map_range};
use sc_power::annotation::CellRows;
use sc_power::counted::{CellCounts, Item};

use crate::netlist::Netlist;
use crate::run::Replay;

/// The counted parts of a replay summed over the design, for the report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CountedReport {
    /// The instances with at least one counted part.
    pub instances: u64,
    /// The counted leakage parts.
    pub leakage_parts: u64,
    /// The counted internal power parts (one per pin).
    pub pin_parts: u64,
    /// The output changes for which more than one related pin changed in the cycle, so the rule of
    /// the cause chose ([`Item::Multi`]).
    pub multi: u64,
    /// The first instances of `multi`, as positions in [`Netlist::insts`].
    pub multi_first: Vec<u32>,
    /// The output changes no group applied to ([`Item::Unmatched`]).
    pub unmatched: u64,
    /// The first instances of `unmatched`.
    pub unmatched_first: Vec<u32>,
}

/// The words of the counts by instance: the instance, the end of its words, and the words.
pub struct CellWords {
    /// The instances as positions in [`Netlist::insts`], ascending.
    pub inst: Vec<u32>,
    /// The end of the words of each instance.
    pub ends: Vec<u64>,
    /// The words: for each counted part, the part, the number of counts and the counts.
    pub words: Vec<u64>,
}

impl Replay {
    /// The ones counted at each output of the counted part `j`.
    fn part_values(&self, j: usize) -> impl Iterator<Item = u64> + '_ {
        let p = &self.plan.parts;
        p.slots[p.off[j] as usize..p.off[j + 1] as usize]
            .iter()
            .map(|&s| self.counts.row(s as usize).ones)
    }

    /// The counts of the cells by instance, as the words the annotation stores.
    #[must_use]
    pub fn cell_words(&self) -> CellWords {
        let p = &self.plan.parts;
        let n = p.inst.len();
        // The first counted part of each instance (the parts are in instance order).
        let starts = sc_kernel::compact(n, |j| j == 0 || p.inst[j] != p.inst[j - 1]);
        let part_end = |r: usize| starts.get(r + 1).map_or(n, |&s| s as usize);
        let csr = csr_by_rows(
            starts.len(),
            0u64,
            |r| {
                let lo = starts[r] as usize;
                let len: usize = (lo..part_end(r))
                    .map(|j| 2 + (p.off[j + 1] - p.off[j]) as usize)
                    .sum();
                u32::try_from(len).unwrap_or(u32::MAX)
            },
            |r, row| {
                let mut at = 0;
                for j in starts[r] as usize..part_end(r) {
                    let len = (p.off[j + 1] - p.off[j]) as usize;
                    row[at] = u64::from(p.part[j]);
                    row[at + 1] = len as u64;
                    for (d, v) in row[at + 2..at + 2 + len]
                        .iter_mut()
                        .zip(self.part_values(j))
                    {
                        *d = v;
                    }
                    at += 2 + len;
                }
            },
        )
        .unwrap_or_default();
        CellWords {
            inst: starts.iter().map(|&s| p.inst[s as usize]).collect(),
            ends: csr.offsets.iter().skip(1).map(|&o| u64::from(o)).collect(),
            words: csr.items,
        }
    }

    /// The counts of the cells by design instance row, as `power.report` reads them.
    #[must_use]
    pub fn cell_counts(&self, nl: &Netlist<'_>) -> CellCounts {
        let w = self.cell_words();
        #[allow(
            clippy::cast_precision_loss,
            reason = "ticks and cycles are far below 2^52"
        )]
        let ns = self.duration_ticks() * self.tick_fs as f64 / 1e6;
        CellCounts::new(
            self.cycles,
            ns,
            w.inst.iter().map(|&k| nl.insts[k as usize].row).collect(),
            w.ends,
            w.words,
        )
    }

    /// The counts of the cells by instance name, for the annotation.
    #[must_use]
    pub fn cell_rows(&self, nl: &Netlist<'_>) -> CellRows {
        let w = self.cell_words();
        CellRows {
            cycles: self.cycles,
            names: map_range(w.inst.len(), |i| nl.inst_name(w.inst[i] as usize)),
            ends: w.ends,
            words: w.words,
        }
    }

    /// The counted parts summed over the design.
    #[must_use]
    pub fn counted_report(&self, nl: &Netlist<'_>) -> CountedReport {
        let p = &self.plan.parts;
        let n = p.inst.len();
        let parts: Vec<CountedReport> = map_range(n.div_ceil(GRAIN), |c| {
            let mut r = CountedReport::default();
            for j in c * GRAIN..((c + 1) * GRAIN).min(n) {
                let k = p.inst[j];
                let lc = nl.insts[k as usize].lc.index();
                let Some(part) = self.plan.cells[lc].parts.get(usize::from(p.part[j])) else {
                    continue;
                };
                if j == 0 || p.inst[j - 1] != k {
                    r.instances += 1;
                }
                match part.kind {
                    sc_power::counted::PartKind::Leakage => r.leakage_parts += 1,
                    sc_power::counted::PartKind::Pin(_) => r.pin_parts += 1,
                }
                for (item, v) in part.items.iter().zip(self.part_values(j)) {
                    let (total, first) = match item {
                        Item::Multi => (&mut r.multi, &mut r.multi_first),
                        Item::Unmatched => (&mut r.unmatched, &mut r.unmatched_first),
                        _ => continue,
                    };
                    *total += v;
                    if v > 0 && first.len() < crate::mapping::FIRST {
                        first.push(k);
                    }
                }
            }
            r
        });
        let mut out = CountedReport::default();
        for r in parts {
            out.instances += r.instances;
            out.leakage_parts += r.leakage_parts;
            out.pin_parts += r.pin_parts;
            out.multi += r.multi;
            out.unmatched += r.unmatched;
            for (dst, src) in [
                (&mut out.multi_first, r.multi_first),
                (&mut out.unmatched_first, r.unmatched_first),
            ] {
                let room = crate::mapping::FIRST.saturating_sub(dst.len());
                dst.extend(src.into_iter().take(room));
            }
        }
        out
    }
}
