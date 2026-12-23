//! The summary table and the slack histogram.

use std::fmt::Write as _;

use super::ReportOpts;
use super::text::number;
use crate::path::{Check, PathClass, PathGroup, SummaryRow};

/// The counts of endpoint slacks in the bins between ascending `edges`: bin 0 holds the slacks
/// below `edges[0]`, bin `i` the slacks from `edges[i - 1]` up to but not including `edges[i]`
/// and the last bin those from the last edge up. Without edges there is one bin with all.
#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    /// Setup or hold.
    pub check: Check,
    /// The bin edges in ps.
    pub edges: Vec<f64>,
    /// One more count than edges.
    pub counts: Vec<u64>,
}

/// The histogram of `slacks`. `edges` must be ascending; a slack on an edge is in the bin that
/// starts there.
#[must_use]
pub fn histogram(check: Check, slacks: &[f64], edges: &[f64]) -> Histogram {
    let mut counts = vec![0_u64; edges.len() + 1];
    for &s in slacks {
        counts[edges.partition_point(|e| *e <= s)] += 1;
    }
    Histogram {
        check,
        edges: edges.to_vec(),
        counts,
    }
}

/// The most bins of an [`auto_histogram`].
pub const MAX_BINS: usize = 64;

/// A slack histogram whose bin width is chosen from the data. Bin `i` is the slacks from
/// `first + i * width` up to but not including `first + (i + 1) * width`; a slack on an edge is in
/// the bin that starts there.
#[derive(Clone, Debug, PartialEq)]
pub struct AutoHistogram {
    /// The width of a bin in ps.
    pub width: f64,
    /// The lower edge of the first bin in ps.
    pub first: f64,
    /// The count of each bin; empty when there is no slack.
    pub counts: Vec<u64>,
}

/// The histogram of `slacks` with the smallest width of 1, 2 or 5 times a power of ten in ps for
/// which the bins from the one of the worst slack to the one of the best slack are at most
/// [`MAX_BINS`]. `first` is a multiple of the width, so 0 is always an edge and no bin holds both
/// failing and passing endpoints. `-0.0` is written `0.0`.
#[must_use]
pub fn auto_histogram(slacks: &[f64]) -> AutoHistogram {
    weighted_histogram(slacks.iter().map(|&s| (s, 1)))
}

/// [`auto_histogram`] of slacks that each count a weight given with it: the units of a design with
/// blocks, where an endpoint of a block counts once for each instance of the block. The bin
/// width and the first edge come from the least and the greatest slack, whatever the weights.
/// The iterator is read twice.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "bin indices are small non-negative whole numbers"
)]
pub fn weighted_histogram(slacks: impl Iterator<Item = (f64, u64)> + Clone) -> AutoHistogram {
    let (lo, hi) = slacks
        .clone()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), (s, _)| {
            (a.min(s), b.max(s))
        });
    if !lo.is_finite() {
        return AutoHistogram {
            width: 1.0,
            first: 0.0,
            counts: Vec::new(),
        };
    }
    let mut width = 1.0;
    'found: for k in -3..=15 {
        for m in [1.0, 2.0, 5.0] {
            let w = m * 10f64.powi(k);
            let n = ((hi / w).floor() - (lo / w).floor()) + 1.0;
            if n <= MAX_BINS as f64 {
                width = w;
                break 'found;
            }
        }
    }
    let first_ix = (lo / width).floor();
    let bins = ((hi / width).floor() - first_ix) as usize + 1;
    let mut counts = vec![0_u64; bins];
    for (s, w) in slacks {
        let ix = (((s / width).floor() - first_ix) as usize).min(bins - 1);
        counts[ix] += w;
    }
    AutoHistogram {
        width,
        first: first_ix * width + 0.0,
        counts,
    }
}

impl Histogram {
    /// The label of bin `i`: `all`, `< e0`, `[e0, e1)` or `>= en`, with the edges rounded to
    /// `digits` decimals.
    #[must_use]
    pub fn label(&self, i: usize, digits: u32) -> String {
        let n = self.edges.len();
        let e = |k: usize| number(self.edges[k], digits);
        if n == 0 {
            "all".to_owned()
        } else if i == 0 {
            format!("< {}", e(0))
        } else if i == n {
            format!(">= {}", e(n - 1))
        } else {
            format!("[{}, {})", e(i - 1), e(i))
        }
    }
}

/// What the text of a summary shows.
pub struct SummaryView<'a> {
    /// The rows of [`crate::Timer::summary`].
    pub rows: &'a [SummaryRow],
    /// The names of the clocks by ID.
    pub clock_names: &'a [String],
    /// The number of endpoints of the design.
    pub endpoints: usize,
    /// The number of endpoints with a setup slack and with a hold slack. The others are not
    /// timed for that check: no capture clock (`TIM0501`), no launch (`TIM0505`) or only the
    /// other check (`TIM0503`).
    pub timed: [usize; 2],
    /// The histograms.
    pub histograms: &'a [Histogram],
    /// The abstract estimated macro views the design instantiates with their instance counts
    /// (`crate::timer::estimated_instances`). Their timing is a model estimate.
    pub estimated: &'a [(String, usize)],
}

/// The text of the summary: the endpoint counts, then per check a table with a row for each
/// capture clock and class (the row for all classes first), then the histograms.
///
/// Endpoints that are not timed for a check (see [`SummaryView::timed`]) are counted here and
/// in no other figure.
#[must_use]
pub fn summary_text(v: &SummaryView<'_>, o: &ReportOpts) -> String {
    let d = o.digits;
    let mut out = String::new();
    let _ = writeln!(out, "Endpoints: {}", v.endpoints);
    let _ = writeln!(out, "Timed: setup {}, hold {}", v.timed[0], v.timed[1]);
    let _ = writeln!(
        out,
        "Not timed: setup {}, hold {}",
        v.endpoints.saturating_sub(v.timed[0]),
        v.endpoints.saturating_sub(v.timed[1])
    );
    if !v.estimated.is_empty() {
        let list: Vec<String> = v
            .estimated
            .iter()
            .map(|(m, n)| format!("{m} x {n}"))
            .collect();
        let _ = writeln!(
            out,
            "Estimated macro views: {} (timing through them is a model estimate)",
            list.join(", ")
        );
    }
    let _ = writeln!(
        out,
        "WNS: worst slack. TNS: sum of the negative slacks. Violators: endpoints with a negative \
         slack. A class row counts an endpoint with its worst slack among its paths of that \
         class; the row `all` counts each endpoint once. The group `(total)` counts each endpoint once across the capture clocks."
    );
    if v.rows.iter().any(|r| r.group == PathGroup::Unclocked) {
        let _ = writeln!(
            out,
            "The group `(unclocked)` holds the checks with no capture clock: maximum delays at \
             output ports without an output delay. A clock of the constraints with that name is \
             a group of its own."
        );
    }
    for check in [Check::Setup, Check::Hold] {
        let mut rows: Vec<&SummaryRow> = v.rows.iter().filter(|r| r.check == check).collect();
        // The row for all classes leads its group.
        rows.sort_by_key(|r| (r.group, r.class != PathClass::All, r.class));
        let title = match check {
            Check::Setup => "Setup",
            Check::Hold => "Hold",
        };
        let _ = writeln!(out, "\n{title}");
        if rows.is_empty() {
            let _ = writeln!(out, "no timed endpoint");
            continue;
        }
        let name = |r: &SummaryRow| match r.group {
            PathGroup::Clock(c) => v.clock_names[c.0 as usize].as_str(),
            PathGroup::Unclocked => crate::path::UNCLOCKED_NAME,
            PathGroup::Total => "(total)",
        };
        let gw = rows
            .iter()
            .map(|r| name(r).len())
            .chain(["Group".len()])
            .max()
            .unwrap_or(0);
        let _ = writeln!(
            out,
            "{:<gw$}  {:<10}  {:>10}  {:>10}  {:>10}",
            "Group", "Class", "WNS (ps)", "TNS (ps)", "Violators"
        );
        for r in rows {
            let line = format!(
                "{:<gw$}  {:<10}  {:>10}  {:>10}  {:>10}",
                name(r),
                r.class.name(),
                number(r.wns, d),
                number(r.tns, d),
                r.violators
            );
            let _ = writeln!(out, "{}", line.trim_end());
        }
    }
    for h in v.histograms {
        let title = match h.check {
            Check::Setup => "Setup",
            Check::Hold => "Hold",
        };
        let _ = writeln!(out, "\n{title} slack histogram (endpoints, ps)");
        let labels: Vec<String> = (0..h.counts.len()).map(|i| h.label(i, d)).collect();
        let w = labels.iter().map(String::len).max().unwrap_or(0);
        for (l, c) in labels.iter().zip(&h.counts) {
            let _ = writeln!(out, "{l:<w$}  {c:>8}");
        }
    }
    out
}
