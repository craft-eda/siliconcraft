//! Cheap counters of the detailed router: what the searches pop and push, how large their boxes
//! and the window graphs are, how much work the refused windows were, and the bytes of the
//! window tables.
//!
//! Plain integer sums per window, merged in window order, so the values are the same at any
//! thread count (the times and the resident sets excepted). Nothing here reads back into the
//! router: the output of a pass does not change.

use super::NetClass;

/// Sub-buckets per power of two of a [`Hist`]: a percentile is exact below 16 and within 1/8 of
/// its value above.
const SUB: u32 = 8;

/// A histogram of counts with bucket widths that grow with the value (HDR style), small enough to
/// keep per window and merge: exact below 16, then 8 buckets per power of two.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hist {
    /// Per bucket the number of values.
    buckets: Vec<u64>,
    /// The number of values.
    n: u64,
    /// The sum of the values.
    sum: u64,
    /// The largest value.
    max: u64,
}

fn bucket_of(v: u64) -> usize {
    if v < 16 {
        return v as usize;
    }
    let e = v.ilog2();
    let sub = (v >> (e - 3)) & u64::from(SUB - 1);
    16 + ((e - 4) * SUB) as usize + sub as usize
}

fn bucket_low(b: usize) -> u64 {
    if b < 16 {
        return b as u64;
    }
    let k = (b - 16) as u32;
    let e = k / SUB + 4;
    let sub = u64::from(k % SUB);
    (u64::from(SUB) + sub) << (e - 3)
}

impl Hist {
    /// Adds one value.
    pub fn add(&mut self, v: u64) {
        let b = bucket_of(v);
        if self.buckets.len() <= b {
            self.buckets.resize(b + 1, 0);
        }
        self.buckets[b] += 1;
        self.n += 1;
        self.sum += v;
        self.max = self.max.max(v);
    }

    /// Adds the values of `o`.
    pub fn merge(&mut self, o: &Hist) {
        if self.buckets.len() < o.buckets.len() {
            self.buckets.resize(o.buckets.len(), 0);
        }
        for (a, b) in self.buckets.iter_mut().zip(&o.buckets) {
            *a += b;
        }
        self.n += o.n;
        self.sum += o.sum;
        self.max = self.max.max(o.max);
    }

    /// The number of values.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.n
    }

    /// The sum of the values.
    #[must_use]
    pub fn sum(&self) -> u64 {
        self.sum
    }

    /// The largest value.
    #[must_use]
    pub fn max(&self) -> u64 {
        self.max
    }

    /// The value at quantile `num / den` (the low end of its bucket, at most the largest value);
    /// 0 for no values.
    #[must_use]
    pub fn quantile(&self, num: u64, den: u64) -> u64 {
        if self.n == 0 {
            return 0;
        }
        let want = (self.n * num).div_ceil(den).max(1);
        let mut seen = 0;
        for (b, &c) in self.buckets.iter().enumerate() {
            seen += c;
            if seen >= want {
                return bucket_low(b).min(self.max);
            }
        }
        self.max
    }
}

/// A sum and a largest value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    /// The sum over the windows.
    pub sum: u64,
    /// The largest value of one window.
    pub max: u64,
}

impl Stat {
    /// Adds the value of one window.
    pub fn add(&mut self, v: u64) {
        self.sum += v;
        self.max = self.max.max(v);
    }

    fn merge(&mut self, o: &Stat) {
        self.sum += o.sum;
        self.max = self.max.max(o.max);
    }
}

/// The searches of a class of nets and the states they expanded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// The path searches.
    pub searches: u64,
    /// The states taken from the queues and expanded.
    pub pops: u64,
}

impl Work {
    fn merge(&mut self, o: &Work) {
        self.searches += o.searches;
        self.pops += o.pops;
    }
}

/// The clock of the busy-time split: a metric only, never read back into a route.
#[allow(
    clippy::disallowed_methods,
    reason = "the busy time of a part of a window goes to a metric and never to a result"
)]
pub(super) fn lap() -> std::time::Instant {
    std::time::Instant::now()
}

/// The nanoseconds since `t0`.
pub(super) fn ns_since(t0: std::time::Instant) -> u64 {
    u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

/// The counters of the repair, summed over its clips.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    /// The path searches.
    pub searches: u64,
    /// The states taken from the queues and expanded.
    pub pops: u64,
    /// The states put in the queues.
    pub pushes: u64,
    /// Of the searches, those with more than one unfinished terminal, and their pops.
    pub multi_searches: u64,
    pub multi_pops: u64,
    /// The searches and states of the nets of a clock tree (also in `searches` and `pops`).
    pub clock: Work,
    /// The searches and states of the nets with a non-default routing rule (also in `searches`
    /// and `pops`).
    pub ndr: Work,
    /// Per net and clip the routes of the net in the clip (its tries).
    pub tries: Hist,
    /// Per route (one try of a net in a clip) its searches.
    pub searches_per_route: Hist,
    /// The searches that expanded more than half the nodes of their window.
    pub wide_searches: u64,
    /// Per search the states it expanded.
    pub pops_per_search: Hist,
    /// Per search the states of its box (the lines and coordinates it may use, all states).
    pub box_states: Hist,
    /// Per search the share of the states of its window that its box holds, in parts per
    /// thousand.
    pub box_permille: Hist,
    /// The windows (in the repair, those with at least one net to route).
    pub windows: u64,
    /// Per window the nodes of its graph.
    pub nodes: Stat,
    /// Per window the nodes on kept tracks (a line that is a track of its layer).
    pub track_nodes: Stat,
    /// Per window the nodes on the lines made for access points (no track of their layer).
    pub line_nodes: Stat,
    /// Per window the search states of its graph.
    pub states: Stat,
    /// Per window the pin nodes of its graph: the access points of its terminals.
    pub pin_nodes: Stat,
    /// Per window the bytes of the marks of its graph.
    pub marks_bytes: Stat,
    /// Per window the bytes of the copy of the marks kept for the queue.
    pub base_bytes: Stat,
    /// Per window the bytes of the node tables of the searches (targets, prices, pads, tree).
    pub tables_bytes: Stat,
    /// Per window the bytes of the search records its thread holds (pooled at the high-water).
    pub record_bytes: Stat,
    /// The windows that gave their old metal back.
    pub refused: u64,
    /// Of those, the windows that were refused before with the same area, the same metal of all
    /// the nets in their reach and the same metal of their own nets.
    pub refused_same: u64,
    /// The searches of the refused windows.
    pub refused_searches: u64,
    /// The states expanded by the refused windows.
    pub refused_pops: u64,
    /// The clips that needed more nodes than a clip may hold and were not routed.
    pub too_large: u64,
    /// The busy time of all windows, in nanoseconds (not the same at every run).
    pub busy_ns: u64,
    /// Of the busy time, the searches, in nanoseconds.
    pub search_ns: u64,
    /// Of the busy time, the marks of the searches and the edits of the clip engine, in
    /// nanoseconds.
    pub marks_ns: u64,
    /// Of the busy time, the rule checks of the clip, in nanoseconds.
    pub check_ns: u64,
    /// The busy time of the refused windows, in nanoseconds.
    pub refused_busy_ns: u64,
    /// The busy time of the windows refused again with nothing changed, in nanoseconds.
    pub refused_same_busy_ns: u64,
}

impl Counters {
    /// Adds the counters of a window (or of another phase).
    pub fn merge(&mut self, o: &Counters) {
        self.searches += o.searches;
        self.pops += o.pops;
        self.pushes += o.pushes;
        self.multi_searches += o.multi_searches;
        self.multi_pops += o.multi_pops;
        self.clock.merge(&o.clock);
        self.ndr.merge(&o.ndr);
        self.tries.merge(&o.tries);
        self.searches_per_route.merge(&o.searches_per_route);
        self.wide_searches += o.wide_searches;
        self.search_ns += o.search_ns;
        self.marks_ns += o.marks_ns;
        self.check_ns += o.check_ns;
        self.pops_per_search.merge(&o.pops_per_search);
        self.box_states.merge(&o.box_states);
        self.box_permille.merge(&o.box_permille);
        self.windows += o.windows;
        self.nodes.merge(&o.nodes);
        self.track_nodes.merge(&o.track_nodes);
        self.line_nodes.merge(&o.line_nodes);
        self.states.merge(&o.states);
        self.pin_nodes.merge(&o.pin_nodes);
        self.marks_bytes.merge(&o.marks_bytes);
        self.base_bytes.merge(&o.base_bytes);
        self.tables_bytes.merge(&o.tables_bytes);
        self.record_bytes.merge(&o.record_bytes);
        self.refused += o.refused;
        self.refused_same += o.refused_same;
        self.refused_searches += o.refused_searches;
        self.refused_pops += o.refused_pops;
        self.too_large += o.too_large;
        self.busy_ns += o.busy_ns;
        self.refused_busy_ns += o.refused_busy_ns;
        self.refused_same_busy_ns += o.refused_same_busy_ns;
    }

    /// The counters without the times and without `record_bytes`: what two runs at any thread
    /// counts have in common. The records are those a thread holds, so their bytes depend on
    /// the windows it had before.
    #[must_use]
    pub fn without_times(&self) -> Counters {
        Counters {
            busy_ns: 0,
            refused_busy_ns: 0,
            refused_same_busy_ns: 0,
            search_ns: 0,
            marks_ns: 0,
            check_ns: 0,
            record_bytes: Stat::default(),
            ..self.clone()
        }
    }

    /// One search: what it popped and pushed, the box it was allowed and the class of its net.
    pub fn search(
        &mut self,
        pops: u64,
        pushes: u64,
        box_states: u64,
        window_states: u64,
        multi: bool,
        class: NetClass,
    ) {
        self.searches += 1;
        for (on, w) in [(class.clock, &mut self.clock), (class.ndr, &mut self.ndr)] {
            if on {
                w.searches += 1;
                w.pops += pops;
            }
        }
        if pops.saturating_mul(2) > window_states {
            self.wide_searches += 1;
        }
        if multi {
            self.multi_searches += 1;
            self.multi_pops += pops;
        }
        self.pops += pops;
        self.pushes += pushes;
        self.pops_per_search.add(pops);
        self.box_states.add(box_states);
        self.box_permille
            .add((u128::from(box_states) * 1000 / u128::from(window_states.max(1))) as u64);
    }

    /// The graph of a window.
    pub fn graph(&mut self, nodes: u64, track_nodes: u64, line_nodes: u64, states: u64) {
        self.windows += 1;
        self.nodes.add(nodes);
        self.track_nodes.add(track_nodes);
        self.line_nodes.add(line_nodes);
        self.states.add(states);
    }
}

/// The resident set and its peak of this process in KiB (`VmRSS`, `VmHWM`); 0 where unknown.
#[must_use]
pub fn resident_kib() -> (u64, u64) {
    let Ok(text) = std::fs::read_to_string("/proc/self/status") else {
        return (0, 0);
    };
    let get = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    };
    (get("VmRSS:"), get("VmHWM:"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_counts_its_class_and_whether_it_popped_over_half_its_window() {
        let mut c = Counters::default();
        let clock = NetClass {
            clock: true,
            ndr: false,
        };
        let both = NetClass {
            clock: true,
            ndr: true,
        };
        c.search(8, 9, 20, 16, false, clock);
        c.search(7, 9, 20, 16, false, both);
        c.search(3, 4, 20, 16, true, NetClass::default());
        assert_eq!((c.searches, c.pops), (3, 18));
        assert_eq!((c.clock.searches, c.clock.pops), (2, 15));
        assert_eq!((c.ndr.searches, c.ndr.pops), (1, 7));
        // 8 pops are half of 16 (not over), 7 is under, so none is wide; 9 of 16 is.
        assert_eq!(c.wide_searches, 0);
        c.search(9, 9, 20, 16, false, NetClass::default());
        assert_eq!(c.wide_searches, 1);
    }

    #[test]
    fn buckets_are_exact_below_16_and_within_an_eighth_above() {
        for v in 0..16u64 {
            assert_eq!(bucket_low(bucket_of(v)), v);
        }
        for v in [
            16u64,
            17,
            31,
            32,
            100,
            1000,
            25_000,
            5_300_000,
            u64::from(u32::MAX),
        ] {
            let low = bucket_low(bucket_of(v));
            assert!(low <= v && v - low <= v / 8, "{v} {low}");
        }
        let mut last = 0;
        for v in 0..5000u64 {
            let b = bucket_of(v);
            assert!(b >= last);
            last = b;
        }
    }

    #[test]
    fn quantiles_of_a_known_set() {
        let mut h = Hist::default();
        for v in 1..=10u64 {
            h.add(v);
        }
        assert_eq!((h.count(), h.sum(), h.max()), (10, 55, 10));
        assert_eq!(h.quantile(1, 2), 5);
        assert_eq!(h.quantile(9, 10), 9);
        assert_eq!(h.quantile(99, 100), 10);
        let mut g = Hist::default();
        g.add(100);
        h.merge(&g);
        assert_eq!((h.count(), h.max()), (11, 100));
        assert_eq!(Hist::default().quantile(1, 2), 0);
    }
}
