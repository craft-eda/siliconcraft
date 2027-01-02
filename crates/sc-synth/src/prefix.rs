//! Prefix graphs of adders and the one builder of an adder over any of them.
//!
//! A prefix adder over `m` positions computes, for each position `i`, the group generate and
//! propagate of the positions `0..=i` with the prefix operator
//! `(g, p) o (g', p') = (g | p & g', p & p')`, the left operand the more significant group
//! \[@brentkung82\]. The graphs differ in the order the operator is applied: the number of logic
//! levels, the fanout of a node and the wiring tracks between levels are the three costs of the
//! regular networks \[@harris03\]. [`PrefixGraph`] holds one graph as data; the constructors are
//! the published networks:
//!
//! - [`PrefixGraph::ripple`]: the serial graph, `m - 1` levels, fanout 1, one track;
//! - [`PrefixGraph::brent_kung`]: `2 log2 m - 1` levels, fanout 2 \[@brentkung82\];
//! - [`PrefixGraph::sklansky`]: `log2 m` levels, fanout up to `m / 2` \[@sklansky60\];
//! - [`PrefixGraph::kogge_stone`]: `log2 m` levels, fanout 2, `m / 2` tracks (Kogge and Stone,
//!   1973), the corner of the taxonomy with the most wiring \[@harris03\].
//!
//! - [`PrefixGraph::taxonomy`]: the family of Harris \[@harris03\] over `(l, f, t)` with
//!   `l + f + t = log2 m - 1`: `l` more logic levels than `log2 m`, fanout `2^f + 1` and `2^t`
//!   wiring tracks. Its edges and corners are the named networks: Kogge-Stone `(0, 0, L-1)`,
//!   Sklansky `(0, L-1, 0)`, Brent-Kung `(L-1, 0, 0)`, the Knowles family on the edge `l = 0`
//!   (Knowles 2001), Han-Carlson `(1, 0, L-2)` (Han and Carlson 1987) and the Ladner-Fischer
//!   family on the edge `t = 0` (Ladner and Fischer 1980). The construction is Harris's own
//!   decomposition: `l` up-sweep levels of Brent-Kung build groups of `2^l` positions, a Knowles
//!   network of `L - l` levels with fanout `2^f` computes the prefix of the group tops, and `l`
//!   down-sweep levels fill in the positions between them;
//! - [`PrefixGraph::sparse`]: a sparse tree of sparseness `2^s`: the prefix of each group of
//!   `2^s` positions is made locally, a Kogge-Stone network computes the carry of every
//!   `2^s`-th position, and one level combines each position with the carry below its group (a
//!   carry-select of the group). `L + 1` levels \[@harris03, sec. on sparse trees; Han-Carlson is
//!   sparseness 2\].
//!
//! [`Prefix`] builds the gates of a graph through a [`GateSink`], memoised per cell, so only the
//! gates that a sum or a carry-out reads are made. The lowering and a scratch region of a rebuild
//! are both sinks, so an adder is built the same way in both.

use crate::prefix_min::LevelRule;
use craft_bit::Lit;

/// A prefix graph over `m` positions: `combs[k]` is the cell `m + k` and combines the cell `hi`
/// (the more significant group) with the cell `lo`. `top[i]` is the cell that holds the prefix
/// of the positions `0..=i`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefixGraph {
    /// The operator cells after the `m` leaves: `(hi, lo)`.
    pub combs: Vec<(usize, usize)>,
    /// The cell of the prefix `0..=i` for each position `i`.
    pub top: Vec<usize>,
}

/// The adder architectures a region can be built with.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AdderArch {
    /// The serial graph.
    Ripple,
    /// Brent and Kung 1982.
    BrentKung,
    /// Sklansky 1960.
    Sklansky,
    /// Kogge and Stone 1973.
    KoggeStone,
    /// The taxonomy point with `l` levels above the minimum and fanout `2^f + 1`
    /// ([`PrefixGraph::taxonomy`]); the tracks are what is left of `log2 m - 1`.
    Taxonomy {
        /// Levels above `log2 m`.
        l: u8,
        /// The fanout exponent.
        f: u8,
    },
    /// A sparse tree of sparseness `2^s` ([`PrefixGraph::sparse`]).
    Sparse {
        /// The exponent of the sparseness.
        s: u8,
    },
    /// The graph of few nodes at `ceil(log2 m)` levels in which no node is read by more than
    /// `fanout` nodes ([`crate::prefix_min::min_size`]).
    MinSize {
        /// The largest number of nodes that read one node.
        fanout: u8,
        /// The level bound is that of the output position (`ceil(log2 (i + 1))`), not
        /// `ceil(log2 m)` for every output.
        bitwise: bool,
    },
    /// A graph built for the arrival times of the operands of one region
    /// ([`crate::prefix_profile`]), which the stage `datapath` holds beside the architecture: the
    /// width alone does not give it. No catalogue lists it and `datapath.force` cannot name it.
    Profile,
}

/// `ceil(log2 m)`, 0 for `m <= 1`.
fn clog2(m: usize) -> u32 {
    let mut l = 0;
    while (1usize << l) < m {
        l += 1;
    }
    l
}

impl AdderArch {
    /// The four corner networks, in a fixed order (the order of a tie in a choice); the first is
    /// the canonical adder of [`crate::arch`].
    pub const ALL: [AdderArch; 4] = [
        AdderArch::BrentKung,
        AdderArch::Ripple,
        AdderArch::Sklansky,
        AdderArch::KoggeStone,
    ];

    /// The fanout bounds of the minimum-size graphs of the catalogue.
    pub const MIN_SIZE_FANOUTS: [u8; 3] = [4, 8, 16];

    /// Every candidate over `m` positions: the corners, then each taxonomy point, each sparse
    /// tree and each minimum-size graph ([`AdderArch::MIN_SIZE_FANOUTS`], both level rules)
    /// whose graph is not one already in the list, in a fixed order.
    #[must_use]
    pub fn catalogue(m: usize) -> Vec<AdderArch> {
        let mut out: Vec<AdderArch> = AdderArch::ALL.to_vec();
        let mut seen: Vec<Vec<(usize, usize, u32)>> =
            out.iter().map(|a| a.graph(m).signature()).collect();
        let big = clog2(m);
        let mut more: Vec<AdderArch> = Vec::new();
        for l in 0..big.saturating_sub(1) + u32::from(big > 0) {
            for f in 0..big.saturating_sub(l) {
                more.push(AdderArch::Taxonomy {
                    l: u8::try_from(l).unwrap_or(u8::MAX),
                    f: u8::try_from(f).unwrap_or(u8::MAX),
                });
            }
        }
        for s in 1..big {
            more.push(AdderArch::Sparse {
                s: u8::try_from(s).unwrap_or(u8::MAX),
            });
        }
        for bitwise in [false, true] {
            for fanout in AdderArch::MIN_SIZE_FANOUTS {
                more.push(AdderArch::MinSize { fanout, bitwise });
            }
        }
        for a in more {
            let sig = a.graph(m).signature();
            if !seen.contains(&sig) {
                seen.push(sig);
                out.push(a);
            }
        }
        out
    }

    /// The candidates of [`AdderArch::catalogue`] that no other beats on all four costs of its
    /// graph at once (logic levels, fanout, wiring tracks, cells; fewer is better), at most
    /// `max` of them, in catalogue order. Brent-Kung (the adder of the lowering) is always kept,
    /// and when the front is longer than `max` the others are thinned by even steps along the
    /// front ordered by levels then cells, so the fastest and the smallest stay.
    #[must_use]
    pub fn pruned(m: usize, max: usize) -> Vec<AdderArch> {
        let all = AdderArch::catalogue(m);
        let cost = |a: &AdderArch| {
            let g = a.graph(m);
            [
                u64::from(g.depth()),
                g.max_fanout() as u64,
                g.tracks() as u64,
                g.signature().len() as u64,
            ]
        };
        let costs: Vec<[u64; 4]> = all.iter().map(cost).collect();
        let dominated = |i: usize| {
            costs.iter().enumerate().any(|(j, c)| {
                j != i
                    && c.iter().zip(&costs[i]).all(|(x, y)| x <= y)
                    && (c.iter().zip(&costs[i]).any(|(x, y)| x < y) || j < i)
            })
        };
        let mut front: Vec<usize> = (0..all.len()).filter(|&i| !dominated(i)).collect();
        if !front.contains(&0) {
            front.push(0);
        }
        if front.len() > max.max(2) {
            let mut order = front.clone();
            order.retain(|&i| i != 0);
            order.sort_by_key(|&i| (costs[i][0], costs[i][3], i));
            let keep = max.max(2) - 1;
            let n = order.len();
            let mut picked: Vec<usize> = (0..keep)
                .map(|k| {
                    order[if keep == 1 {
                        0
                    } else {
                        k * (n - 1) / (keep - 1)
                    }]
                })
                .collect();
            picked.push(0);
            front = picked;
        }
        front.sort_unstable();
        front.dedup();
        front.into_iter().map(|i| all[i]).collect()
    }

    /// The corners of the taxonomy that the stage `datapath` ranks for every region with
    /// `datapath.corners`, besides Brent-Kung: the two graphs of `log2 m` levels at the ends of
    /// the fanout and track axes \[@harris03\]. Which of the graphs of least depth is fastest
    /// depends on the arrival times of the operands, which the four costs of a graph do not see.
    pub const DATAPATH_CORNERS: [AdderArch; 2] = [AdderArch::Sklansky, AdderArch::KoggeStone];

    /// The prefix candidates the stage `datapath` ranks: [`AdderArch::pruned`] without the ripple
    /// adder (the stage adds the serial adder itself, under its margin, with `datapath.serial`)
    /// and, with `corners` (the knob `datapath.corners`), the corners
    /// [`AdderArch::DATAPATH_CORNERS`] whose graph the list does not hold yet, in catalogue
    /// order. The list is thinned over the whole catalogue first; the ripple entry is dropped
    /// and the corners are added after it, with no refill and no new spacing, so every other
    /// candidate is the one it was and the list has at most `max` and two entries.
    #[must_use]
    pub fn datapath_candidates(m: usize, max: usize, corners: bool) -> Vec<AdderArch> {
        let mut v = AdderArch::pruned(m, max);
        v.retain(|a| *a != AdderArch::Ripple);
        if !corners {
            return v;
        }
        let mut seen: Vec<Vec<(usize, usize, u32)>> =
            v.iter().map(|a| a.graph(m).signature()).collect();
        for a in AdderArch::DATAPATH_CORNERS {
            let sig = a.graph(m).signature();
            if !seen.contains(&sig) {
                seen.push(sig);
                v.push(a);
            }
        }
        // Catalogue order: the corners come before every other entry but Brent-Kung.
        let place = |a: &AdderArch| AdderArch::ALL.iter().position(|x| x == a);
        v.sort_by_key(|a| place(a).unwrap_or(AdderArch::ALL.len()));
        v
    }

    /// The code the architecture is stored as in the record of a datapath region
    /// (`craft_db::ArithRecord::arch`): 0 Brent-Kung, 1 ripple, 2 Sklansky, 3 Kogge-Stone, and for a
    /// taxonomy point `0x10000 + 256 l + f`, for a sparse tree `0x20000 + s` and for a
    /// minimum-size graph `0x30000 + 256 bitwise + fanout`; 4 is a graph built for the arrival
    /// profile of the region ([`AdderArch::Profile`]).
    #[must_use]
    pub const fn code(self) -> u32 {
        match self {
            AdderArch::BrentKung => 0,
            AdderArch::Ripple => 1,
            AdderArch::Sklansky => 2,
            AdderArch::KoggeStone => 3,
            AdderArch::Profile => 4,
            AdderArch::Taxonomy { l, f } => 0x1_0000 + ((l as u32) << 8) + f as u32,
            AdderArch::Sparse { s } => 0x2_0000 + s as u32,
            AdderArch::MinSize { fanout, bitwise } => {
                0x3_0000 + ((bitwise as u32) << 8) + fanout as u32
            }
        }
    }

    /// The architecture of a stored code, `None` for a code that [`AdderArch::code`] never gives.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the guard keeps both fields at most 16, and the sparse field and the fanout of a minimum-size graph are masked to a byte"
    )]
    pub const fn from_code(code: u32) -> Option<AdderArch> {
        match code {
            0 => Some(AdderArch::BrentKung),
            1 => Some(AdderArch::Ripple),
            2 => Some(AdderArch::Sklansky),
            3 => Some(AdderArch::KoggeStone),
            4 => Some(AdderArch::Profile),
            0x1_0000..=0x1_ffff if (code >> 8) & 0xff <= 16 && code & 0xff <= 16 => {
                let (l, f) = ((code >> 8) & 0xff, code & 0xff);
                Some(AdderArch::Taxonomy {
                    l: l as u8,
                    f: f as u8,
                })
            }
            0x2_0000..=0x2_0010 => Some(AdderArch::Sparse {
                s: (code & 0xff) as u8,
            }),
            0x3_0000..=0x3_01ff if code & 0xff >= crate::prefix_min::MIN_FANOUT => {
                Some(AdderArch::MinSize {
                    fanout: (code & 0xff) as u8,
                    bitwise: (code >> 8) & 1 == 1,
                })
            }
            _ => None,
        }
    }

    /// The name in diagnostics and step outputs.
    #[must_use]
    pub fn name(self) -> String {
        match self {
            AdderArch::Ripple => "ripple".to_owned(),
            AdderArch::BrentKung => "brent_kung".to_owned(),
            AdderArch::Sklansky => "sklansky".to_owned(),
            AdderArch::KoggeStone => "kogge_stone".to_owned(),
            AdderArch::Profile => "profile".to_owned(),
            AdderArch::Taxonomy { l, f } => format!("tax_l{l}_f{f}"),
            AdderArch::Sparse { s } => format!("sparse{}", 1u32 << s),
            AdderArch::MinSize { fanout, bitwise } => {
                format!("min_size{}_f{fanout}", if bitwise { "_bw" } else { "" })
            }
        }
    }

    /// The published network that the architecture over `m` positions is, when it is one:
    /// Han-Carlson, Ladner-Fischer or a Knowles network, else the name.
    #[must_use]
    pub fn family(self, m: usize) -> String {
        let big = clog2(m);
        match self {
            AdderArch::Taxonomy { l, f } => {
                let (l, f) = (u32::from(l), u32::from(f));
                let t = (big - 1).saturating_sub(l + f);
                if l == 1 && f == 0 {
                    "han_carlson".to_owned()
                } else if l > 0 && t == 0 {
                    format!("ladner_fischer{l}")
                } else if l == 0 {
                    format!("knowles_f{f}_t{t}")
                } else {
                    self.name()
                }
            }
            _ => self.name(),
        }
    }

    /// The graph of the architecture over `m` positions. A minimum-size point whose bound is
    /// below 2 has no graph and gives the Kogge-Stone graph; the catalogue, the codes and the
    /// names never give such a point. [`AdderArch::Profile`] has no graph by the width: its
    /// holder builds with the graph it keeps ([`crate::adders::build_adder_as`], which refuses
    /// it without one, `SYN1413`), and this function gives the graph of the lowering for it,
    /// which no caller builds.
    #[must_use]
    pub fn graph(self, m: usize) -> PrefixGraph {
        match self {
            AdderArch::Ripple => PrefixGraph::ripple(m),
            AdderArch::BrentKung | AdderArch::Profile => PrefixGraph::brent_kung(m),
            AdderArch::Sklansky => PrefixGraph::sklansky(m),
            AdderArch::KoggeStone => PrefixGraph::kogge_stone(m),
            AdderArch::Taxonomy { l, f } => PrefixGraph::taxonomy(m, u32::from(l), u32::from(f)),
            AdderArch::Sparse { s } => PrefixGraph::sparse(m, u32::from(s)),
            AdderArch::MinSize { fanout, bitwise } => {
                let rule = if bitwise {
                    LevelRule::BitWise
                } else {
                    LevelRule::Fixed
                };
                // A bound below 2 has no graph; no catalogue, code or name gives one.
                crate::prefix_min::min_size(m, u32::from(fanout), rule)
                    .unwrap_or_else(|| PrefixGraph::kogge_stone(m))
            }
        }
    }
}

/// A graph under construction: the current cell of each position and the operator cells.
struct Draft {
    m: usize,
    combs: Vec<(usize, usize)>,
    cur: Vec<usize>,
}

impl Draft {
    fn new(m: usize) -> Draft {
        Draft {
            m,
            combs: Vec::new(),
            cur: (0..m).collect(),
        }
    }

    /// Position `i` becomes its current cell combined with cell `lo`.
    fn join(&mut self, i: usize, lo: usize) {
        self.combs.push((self.cur[i], lo));
        self.cur[i] = self.m + self.combs.len() - 1;
    }

    fn done(self) -> PrefixGraph {
        PrefixGraph {
            combs: self.combs,
            top: self.cur,
        }
    }
}

impl PrefixGraph {
    /// The serial graph: position `i` takes the prefix of position `i - 1`.
    #[must_use]
    pub fn ripple(m: usize) -> PrefixGraph {
        let mut g = Draft::new(m);
        for i in 1..m {
            let lo = g.cur[i - 1];
            g.join(i, lo);
        }
        g.done()
    }

    /// The Brent-Kung graph: an up-sweep to the groups that end at `2^k - 1`, then a down-sweep
    /// that completes the other positions \[@brentkung82\].
    #[must_use]
    pub fn brent_kung(m: usize) -> PrefixGraph {
        let mut g = Draft::new(m);
        let mut d = 1;
        while d < m {
            let mut i = 2 * d - 1;
            while i < m {
                let lo = g.cur[i - d];
                g.join(i, lo);
                i += 2 * d;
            }
            d *= 2;
        }
        let mut d = 1;
        while d * 2 < m {
            d *= 2;
        }
        while d >= 1 {
            let mut i = 3 * d - 1;
            while i < m {
                let lo = g.cur[i - d];
                g.join(i, lo);
                i += 2 * d;
            }
            d /= 2;
        }
        g.done()
    }

    /// The Sklansky graph: at level `k` every position with bit `k` set takes the prefix of the
    /// last position below its block of `2^k` \[@sklansky60\].
    #[must_use]
    pub fn sklansky(m: usize) -> PrefixGraph {
        let mut g = Draft::new(m);
        let mut k = 0u32;
        while (1usize << k) < m {
            for i in 0..m {
                if (i >> k) & 1 == 1 {
                    let lo = g.cur[((i >> k) << k) - 1];
                    g.join(i, lo);
                }
            }
            k += 1;
        }
        g.done()
    }

    /// The Kogge-Stone graph: at the level of distance `d` every position `i >= d` takes the
    /// cell of position `i - d` of the level before (Kogge and Stone, 1973).
    #[must_use]
    pub fn kogge_stone(m: usize) -> PrefixGraph {
        let mut g = Draft::new(m);
        let mut d = 1;
        while d < m {
            // From the top down, so position `i - d` still holds the cell of the level before.
            for i in (d..m).rev() {
                let lo = g.cur[i - d];
                g.join(i, lo);
            }
            d *= 2;
        }
        g.done()
    }

    /// The Knowles-type network of the taxonomy on the draft positions `tops` (core node `q` is
    /// draft position `tops[q]`), `ceil(log2 m)` levels, fanout `2^f + 1`. After level `i` node
    /// `q` holds the group that starts at its target `g_i * ceil((q + 1 - 2^i) / g_i)` (0 when
    /// `q + 1 <= 2^i`), `g_i = 2^min(f, i)`; a node whose group starts later joins the group that
    /// ends just below its own, and nodes with the same start share that partner. `g_i = 1` is
    /// Kogge-Stone, `g_i = 2^i` Sklansky.
    #[allow(
        clippy::many_single_char_names,
        reason = "the names of the taxonomy of Harris"
    )]
    fn core(g: &mut Draft, tops: &[usize], f: u32) {
        let m = tops.len();
        let mut start: Vec<usize> = (0..m).collect();
        let mut i = 1u32;
        while start.iter().any(|&a| a > 0) {
            let gi = 1usize << f.min(i);
            // Past the nominal levels every node goes to the start 0.
            let span = if i > clog2(m) { m } else { 1usize << i };
            let cell: Vec<usize> = tops.iter().map(|&p| g.cur[p]).collect();
            let before = start.clone();
            for q in 0..m {
                if before[q] == 0 {
                    continue;
                }
                let target = if q + 1 > span {
                    gi * (q + 1 - span).div_ceil(gi)
                } else {
                    0
                };
                if before[q] > target {
                    let r = before[q] - 1;
                    g.combs.push((cell[q], cell[r]));
                    g.cur[tops[q]] = g.m + g.combs.len() - 1;
                    start[q] = before[r];
                }
            }
            i += 1;
        }
    }

    /// The taxonomy network of Harris over `m` positions with `l` levels above the minimum and
    /// fanout `2^f + 1`; `t = L - 1 - l - f` with `L = ceil(log2 m)` is what is left (`l` is cut
    /// to `L - 1` and `f` to `L - 1 - l`). The graph of the next power of two with the cells that
    /// no prefix below `m` reads removed.
    #[must_use]
    #[allow(
        clippy::many_single_char_names,
        reason = "the names of the taxonomy of Harris"
    )]
    pub fn taxonomy(m: usize, l: u32, f: u32) -> PrefixGraph {
        let big = clog2(m);
        if big == 0 {
            return Draft::new(m).done();
        }
        let l = l.min(big - 1);
        let f = f.min(big - 1 - l);
        let n = 1usize << big;
        let mut g = Draft::new(n);
        // The up-sweep of Brent-Kung to the groups of 2^l positions.
        let mut d = 1;
        for _ in 0..l {
            let mut i = 2 * d - 1;
            while i < n {
                let lo = g.cur[i - d];
                g.join(i, lo);
                i += 2 * d;
            }
            d *= 2;
        }
        let group = 1usize << l;
        let tops: Vec<usize> = (0..n / group).map(|q| (q + 1) * group - 1).collect();
        Self::core(&mut g, &tops, f);
        // The down-sweep fills the positions between the group tops.
        for k in (0..l).rev() {
            let d = 1usize << k;
            let mut i = 3 * d - 1;
            while i < n {
                let lo = g.cur[i - d];
                g.join(i, lo);
                i += 2 * d;
            }
        }
        g.done().truncate(m)
    }

    /// The sparse tree of sparseness `2^s` over `m` positions: the local prefix of each group of
    /// `2^s` positions, a Kogge-Stone network on the group tops, then one level that combines
    /// each position of a group with the prefix of the top below it. A sparseness of one group
    /// or more is Sklansky.
    #[must_use]
    #[allow(
        clippy::many_single_char_names,
        reason = "the names of the sparse tree"
    )]
    pub fn sparse(m: usize, s: u32) -> PrefixGraph {
        let big = clog2(m);
        let k = 1usize << s;
        if big == 0 || k >= (1usize << big) || s == 0 {
            return if s == 0 {
                PrefixGraph::kogge_stone(m)
            } else {
                PrefixGraph::sklansky(m)
            };
        }
        let n = 1usize << big;
        let mut g = Draft::new(n);
        for b in 0..s {
            for i in 0..n {
                if (i >> b) & 1 == 1 {
                    let lo = g.cur[((i >> b) << b) - 1];
                    g.join(i, lo);
                }
            }
        }
        let tops: Vec<usize> = (0..n / k).map(|q| (q + 1) * k - 1).collect();
        Self::core(&mut g, &tops, 0);
        for i in k..n {
            if i % k != k - 1 {
                let lo = g.cur[(i / k) * k - 1];
                g.join(i, lo);
            }
        }
        g.done().truncate(m)
    }

    /// The graph over the first `m` positions: the cells that a prefix below `m` reads, in order.
    fn truncate(&self, m: usize) -> PrefixGraph {
        let n = self.positions();
        if m >= n {
            return self.clone();
        }
        let mut need = vec![false; n + self.combs.len()];
        for i in 0..m {
            need[self.top[i]] = true;
        }
        for k in (0..self.combs.len()).rev() {
            if need[n + k] {
                let (h, l) = self.combs[k];
                need[h] = true;
                need[l] = true;
            }
        }
        let mut map = vec![usize::MAX; n + self.combs.len()];
        for (i, slot) in map.iter_mut().enumerate().take(m) {
            *slot = i;
        }
        let mut combs = Vec::new();
        for k in 0..self.combs.len() {
            if need[n + k] {
                let (h, l) = self.combs[k];
                combs.push((map[h], map[l]));
                map[n + k] = m + combs.len() - 1;
            }
        }
        let top = (0..m).map(|i| map[self.top[i]]).collect();
        PrefixGraph { combs, top }
    }

    /// The position (most significant bit) of each cell.
    fn cell_positions(&self) -> Vec<usize> {
        let m = self.positions();
        let mut pos: Vec<usize> = (0..m).collect();
        for &(hi, _) in &self.combs {
            pos.push(pos[hi]);
        }
        pos
    }

    /// A signature of the structure that does not depend on the order of the cells: the sorted
    /// (position of the cell, position of its low operand, level).
    #[must_use]
    pub fn signature(&self) -> Vec<(usize, usize, u32)> {
        let m = self.positions();
        let (pos, lv) = (self.cell_positions(), self.cell_levels());
        let mut v: Vec<(usize, usize, u32)> = self
            .combs
            .iter()
            .enumerate()
            .map(|(k, &(_, lo))| (pos[m + k], pos[lo], lv[m + k]))
            .collect();
        v.sort_unstable();
        v
    }

    /// The fanout of the taxonomy: the largest number of cells of one level that read one cell
    /// (a leaf is a cell), `2^f` for a cell that is complete and `2^f + 1` for one that goes on.
    #[must_use]
    pub fn max_fanout(&self) -> usize {
        let m = self.positions();
        let lv = self.cell_levels();
        let mut readers: std::collections::BTreeMap<(usize, u32), usize> =
            std::collections::BTreeMap::new();
        for (k, &(hi, lo)) in self.combs.iter().enumerate() {
            *readers.entry((hi, lv[m + k])).or_insert(0) += 1;
            *readers.entry((lo, lv[m + k])).or_insert(0) += 1;
        }
        readers.into_values().max().unwrap_or(0)
    }

    /// The wiring tracks of the taxonomy: the largest number of distinct low operands whose wire
    /// crosses one cut between two bit positions at one logic level.
    #[must_use]
    pub fn tracks(&self) -> usize {
        let m = self.positions();
        let (pos, lv) = (self.cell_positions(), self.cell_levels());
        // (level, low cell) -> (low position, highest position that reads it)
        let mut wires: std::collections::BTreeMap<(u32, usize), (usize, usize)> =
            std::collections::BTreeMap::new();
        for (k, &(_, lo)) in self.combs.iter().enumerate() {
            let e = wires
                .entry((lv[m + k], lo))
                .or_insert((pos[lo], pos[m + k]));
            e.1 = e.1.max(pos[m + k]);
        }
        // One difference array of the cuts for each level: a wire adds one to the cuts from its
        // low position up to below its highest reader.
        let mut diff: std::collections::BTreeMap<u32, Vec<i64>> = std::collections::BTreeMap::new();
        for ((level, _), &(lo, hi)) in &wires {
            let d = diff.entry(*level).or_insert_with(|| vec![0; m + 1]);
            d[lo] += 1;
            d[hi.max(lo)] -= 1;
        }
        let mut best = 0;
        for d in diff.values() {
            let mut run = 0i64;
            for &x in d.iter().take(m.saturating_sub(1)) {
                run += x;
                best = best.max(usize::try_from(run).unwrap_or(0));
            }
        }
        best
    }

    /// The largest number of operator cells that read one cell (a leaf is a cell), over all
    /// levels: the load of the cell before the sum gates, which [`PrefixGraph::max_fanout`]
    /// counts per level.
    #[must_use]
    pub fn max_readers(&self) -> usize {
        let m = self.positions();
        let mut n = vec![0usize; m + self.combs.len()];
        for &(hi, lo) in &self.combs {
            n[hi] += 1;
            n[lo] += 1;
        }
        n.into_iter().max().unwrap_or(0)
    }

    /// The number of positions.
    #[must_use]
    pub fn positions(&self) -> usize {
        self.top.len()
    }

    /// The operator levels from the leaves to each cell.
    #[must_use]
    pub fn cell_levels(&self) -> Vec<u32> {
        let m = self.positions();
        let mut lv = vec![0u32; m + self.combs.len()];
        for (k, &(hi, lo)) in self.combs.iter().enumerate() {
            lv[m + k] = 1 + lv[hi].max(lv[lo]);
        }
        lv
    }

    /// The sum over the operator cells of the bit distance between the two operands of the
    /// cell (the positions of their most significant bits): the wire length of the graph in
    /// bit distances, before placement.
    #[must_use]
    pub fn span(&self) -> u64 {
        let m = self.positions();
        let pos = |mut c: usize| {
            while c >= m {
                c = self.combs[c - m].0;
            }
            c
        };
        self.combs
            .iter()
            .map(|&(hi, lo)| pos(hi).abs_diff(pos(lo)) as u64)
            .sum()
    }

    /// The largest number of operator levels to a prefix.
    #[must_use]
    pub fn depth(&self) -> u32 {
        let lv = self.cell_levels();
        self.top.iter().map(|&c| lv[c]).max().unwrap_or(0)
    }
}

/// Where the gates of an adder go.
pub trait GateSink {
    /// The error of a gate that cannot be made.
    type Error;
    /// `a & b`.
    ///
    /// # Errors
    /// The sink's.
    fn and(&mut self, a: Lit, b: Lit) -> Result<Lit, Self::Error>;
    /// `a | b`.
    ///
    /// # Errors
    /// The sink's.
    fn or(&mut self, a: Lit, b: Lit) -> Result<Lit, Self::Error>;
    /// `a ^ b`.
    ///
    /// # Errors
    /// The sink's.
    fn xor(&mut self, a: Lit, b: Lit) -> Result<Lit, Self::Error>;
    /// `s ? t : f`, as `(s & t) | (!s & f)`; a constant select or equal arms make no gate.
    ///
    /// # Errors
    /// The sink's.
    fn mux(&mut self, s: Lit, t: Lit, f: Lit) -> Result<Lit, Self::Error> {
        if s == Lit::TRUE || t == f {
            return Ok(t);
        }
        if s == Lit::FALSE {
            return Ok(f);
        }
        let on = self.and(s, t)?;
        let off = self.and(s.not(), f)?;
        self.or(on, off)
    }
}

/// What a position of the prefix adder is made from.
#[derive(Copy, Clone, Debug)]
pub enum Leaf {
    /// Bit `i`: the two operand bits.
    Bit(Lit, Lit),
    /// The carry-in: `g` is the literal and `p` is 0.
    Cin(Lit),
    /// A position given by its generate and propagate directly: the leaf of an AND or OR scan
    /// (increment, decrement, negation), where the pair is not made from two operand bits.
    Gp(Lit, Lit),
}

/// A prefix graph with the gates made so far.
pub struct Prefix {
    leaves: Vec<Leaf>,
    graph: PrefixGraph,
    g: Vec<Option<Lit>>,
    p: Vec<Option<Lit>>,
}

impl Prefix {
    /// The adder of `leaves` over `graph`, which must have as many positions.
    #[must_use]
    pub fn new(leaves: Vec<Leaf>, graph: PrefixGraph) -> Prefix {
        let cells = leaves.len() + graph.combs.len();
        Prefix {
            leaves,
            graph,
            g: vec![None; cells],
            p: vec![None; cells],
        }
    }

    /// The leaves of `a + b + cin` (a carry-in that is not the constant 0 is one more position
    /// below bit 0) and the number of positions below bit 0.
    #[must_use]
    pub fn leaves(a: &[Lit], b: &[Lit], cin: Lit) -> (Vec<Leaf>, usize) {
        let off = usize::from(cin != Lit::FALSE);
        let mut leaves = Vec::with_capacity(a.len() + off);
        if off == 1 {
            leaves.push(Leaf::Cin(cin));
        }
        leaves.extend(a.iter().zip(b).map(|(x, y)| Leaf::Bit(*x, *y)));
        (leaves, off)
    }

    /// The graph.
    #[must_use]
    pub fn graph(&self) -> &PrefixGraph {
        &self.graph
    }

    /// The generate of cell `c`.
    ///
    /// # Errors
    /// The sink's.
    pub fn generate<S: GateSink>(&mut self, s: &mut S, c: usize) -> Result<Lit, S::Error> {
        if let Some(l) = self.g[c] {
            return Ok(l);
        }
        let l = if c < self.leaves.len() {
            match self.leaves[c] {
                Leaf::Bit(a, b) => s.and(a, b)?,
                Leaf::Cin(l) | Leaf::Gp(l, _) => l,
            }
        } else {
            let (hi, lo) = self.graph.combs[c - self.leaves.len()];
            let gh = self.generate(s, hi)?;
            let ph = self.propagate(s, hi)?;
            let gl = self.generate(s, lo)?;
            let t = s.and(ph, gl)?;
            s.or(gh, t)?
        };
        self.g[c] = Some(l);
        Ok(l)
    }

    /// The propagate of cell `c`.
    ///
    /// # Errors
    /// The sink's.
    pub fn propagate<S: GateSink>(&mut self, s: &mut S, c: usize) -> Result<Lit, S::Error> {
        if let Some(l) = self.p[c] {
            return Ok(l);
        }
        let l = if c < self.leaves.len() {
            match self.leaves[c] {
                Leaf::Bit(a, b) => s.xor(a, b)?,
                Leaf::Cin(_) => Lit::FALSE,
                Leaf::Gp(_, p) => p,
            }
        } else {
            let (hi, lo) = self.graph.combs[c - self.leaves.len()];
            let ph = self.propagate(s, hi)?;
            let pl = self.propagate(s, lo)?;
            s.and(ph, pl)?
        };
        self.p[c] = Some(l);
        Ok(l)
    }

    /// The sum bits of the adder of `width` operand bits whose bit 0 is at position `off`.
    ///
    /// # Errors
    /// The sink's.
    pub fn sums<S: GateSink>(
        &mut self,
        s: &mut S,
        width: usize,
        off: usize,
    ) -> Result<Vec<Lit>, S::Error> {
        let mut sum = Vec::with_capacity(width);
        for i in 0..width {
            let p = self.propagate(s, i + off)?;
            let carry = if i + off == 0 {
                Lit::FALSE
            } else {
                let top = self.graph.top[i + off - 1];
                self.generate(s, top)?
            };
            sum.push(s.xor(p, carry)?);
        }
        Ok(sum)
    }

    /// The scan value into each of the `width` positions whose first is at position `off`:
    /// the generate of the prefix below it, `FALSE` into position 0 when `off` is 0. For an
    /// AND scan the leaves are `Gp(FALSE, x_j)` behind a `Cin(TRUE)`, for an OR scan `Gp(x_j,
    /// TRUE)`.
    ///
    /// # Errors
    /// The sink's.
    pub fn scan_into<S: GateSink>(
        &mut self,
        s: &mut S,
        width: usize,
        off: usize,
    ) -> Result<Vec<Lit>, S::Error> {
        let mut out = Vec::with_capacity(width);
        for i in 0..width {
            out.push(if i + off == 0 {
                Lit::FALSE
            } else {
                let top = self.graph.top[i + off - 1];
                self.generate(s, top)?
            });
        }
        Ok(out)
    }

    /// The carry out of the top position.
    ///
    /// # Errors
    /// The sink's.
    pub fn carry_out<S: GateSink>(&mut self, s: &mut S) -> Result<Lit, S::Error> {
        match self.graph.top.last() {
            Some(&top) => self.generate(s, top),
            None => Ok(Lit::FALSE),
        }
    }
}
