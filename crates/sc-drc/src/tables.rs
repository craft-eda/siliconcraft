//! The routing layer spacing tables of `LEF58_SPACINGTABLE` in the form the query reads
//! (LEF/DEF 5.8 of November 2024, pp. 835 to 849): `PARALLELRUNLENGTH`, `TWOWIDTHS` and
//! `DIRECTIONALSPANLENGTH`. [`Tables::new`] compiles the stored tables of one layer into flat
//! arrays and [`Tables::apply`] adds their requirement to the one of a pair of shapes. The
//! design page of the rule checker states the choices made where the reference is silent.
//!
//! Every input that the caller does not know is taken as each of its possible values, and the
//! largest result counts: the rows of a span length table and the spacings of a `TWOWIDTHS` table
//! have no order, so the last row is not the worst.

use craft_core::geom::Dbu;
use craft_core::mask::Mask;
use craft_db::library::{
    RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthTable, SpanRowEol,
};

use crate::rules::{Axis, FacingEdge, Required, SpacingPair};

/// The tables of one routing layer that the checks read.
#[derive(Clone, Debug, PartialEq)]
pub struct Tables {
    list: Vec<Table>,
    /// The largest spacing any of them can ask for.
    pub(crate) largest: Dbu,
    /// The largest magnitude of a negative run length of any of them.
    pub(crate) maxxy_reach: Dbu,
    /// The negative run lengths at which what they ask can change, ascending, each once.
    pub(crate) runs: Vec<Dbu>,
    /// True when one of them has `EXCEPTEOL`.
    pub(crate) except_eol: bool,
    /// True when one of them has `SAMEMASK` or `MASK`.
    pub(crate) masked: bool,
}

/// The pairs of masks a table is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ForMasks {
    /// Every pair, masks known or not.
    All,
    /// `SAMEMASK`: two shapes of one mask.
    Same,
    /// `MASK n`: two shapes of mask `n`.
    Number(u32),
}

impl ForMasks {
    fn holds(self, [a, b]: [Mask; 2]) -> bool {
        match self {
            ForMasks::All => true,
            ForMasks::Same => a.is_some() && a == b,
            ForMasks::Number(n) => [a, b]
                .iter()
                .all(|m| m.is_some_and(|m| u32::from(m.get()) == n)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct Table {
    /// Whether the table is for gaps along x and along y.
    axes: [bool; 2],
    except_eol: Option<i64>,
    masks: ForMasks,
    form: Form,
}

#[derive(Clone, Debug, PartialEq)]
enum Form {
    /// `PARALLELRUNLENGTH`.
    Widths {
        widths: Vec<i64>,
        lengths: Vec<i64>,
        /// Row by row.
        spacing: Vec<i64>,
        except_within: Vec<Option<(i64, i64)>>,
    },
    /// `TWOWIDTHS`.
    TwoWidths {
        widths: Vec<i64>,
        prl: Vec<Option<i64>>,
        /// Row by row.
        spacing: Vec<i64>,
    },
    /// `DIRECTIONALSPANLENGTH`.
    Span(Span),
}

#[derive(Clone, Debug, PartialEq)]
struct Span {
    prl: Vec<i64>,
    lengths: Vec<i64>,
    /// Row by row.
    spacing: Vec<i64>,
    allowance: Vec<Option<SpanAllowance<i64>>>,
    exact_self: Vec<Option<i64>>,
    eol: Vec<Option<SpanRowEol<i64>>>,
    exact: Vec<ExactLength>,
    /// What [`Span::value`] gives at its largest when a span length and the gap are unknown,
    /// so that a query does not go over the rows: by `EXCEPTEOL` (0 not holding, 1 holding),
    /// column and the row of the other shape (the last index for a shape that takes no row),
    /// the largest over the rows of the unknown shape.
    one_unknown: Vec<i64>,
    /// The same with both span lengths unknown, by `EXCEPTEOL` and column.
    both_unknown: Vec<i64>,
}

/// `EXACTSPANLENGTHSPACING`.
#[derive(Clone, Debug, PartialEq)]
struct ExactLength {
    from: i64,
    to: i64,
    prl: i64,
    spacing: Vec<i64>,
}

/// Adds the spacing `s` of a table entry to `out`.
fn add(out: &mut Required, s: i64, maxxy: bool) {
    if maxxy {
        out.maxxy = out.maxxy.max(s);
    } else {
        out.euclid = out.euclid.max(s);
    }
}

/// The square of the distance the checker measures: along the axis in the `MAXXY` style, else
/// between the shapes. `None` when the caller does not give the gap.
fn distance2(q: &SpacingPair, maxxy: bool) -> Option<i64> {
    let along = q.gap?;
    let across = if maxxy { 0 } else { (-q.run?).max(0) };
    Some(along.saturating_mul(along) + across.saturating_mul(across))
}

/// True when `d2` is the square of `v`.
fn is(d2: Option<i64>, v: i64) -> bool {
    d2 == Some(v.saturating_mul(v))
}

/// The last index whose threshold is below `v`.
fn below(thresholds: &[i64], v: i64) -> Option<usize> {
    thresholds.iter().rposition(|&t| t < v)
}

/// True when `EXCEPTEOL width` is known to hold for the pair.
fn excepted(q: &SpacingPair, width: i64) -> bool {
    q.edge
        .iter()
        .any(|e| matches!(e, FacingEdge::LineEnd(l) if *l < width))
}

/// A stored table as its form, every spacing it can ask for and its run lengths.
fn compile(kind: &RoutingTableKind) -> (Form, Vec<Dbu>, Vec<Dbu>) {
    let v = |d: Dbu| i64::from(d);
    match kind {
        RoutingTableKind::ParallelRunLength {
            lengths,
            widths,
            spacing,
            except_within,
        } => (
            Form::Widths {
                widths: widths.iter().map(|&x| v(x)).collect(),
                lengths: lengths.iter().map(|&x| v(x)).collect(),
                spacing: spacing.iter().map(|&x| v(x)).collect(),
                except_within: except_within
                    .iter()
                    .map(|e| e.map(|(lo, hi)| (v(lo), v(hi))))
                    .collect(),
            },
            spacing.clone(),
            lengths.clone(),
        ),
        RoutingTableKind::TwoWidths { rows, .. } => (
            Form::TwoWidths {
                widths: rows.iter().map(|r| v(r.width)).collect(),
                prl: rows.iter().map(|r| r.prl.map(v)).collect(),
                spacing: rows
                    .iter()
                    .flat_map(|r| r.spacing.iter().map(|&x| v(x)))
                    .collect(),
            },
            rows.iter().flat_map(|r| r.spacing.clone()).collect(),
            rows.iter().filter_map(|r| r.prl).collect(),
        ),
        RoutingTableKind::DirectionalSpanLength(s) => span(s),
    }
}

/// [`compile`] for `DIRECTIONALSPANLENGTH`.
fn span(s: &SpanLengthTable) -> (Form, Vec<Dbu>, Vec<Dbu>) {
    let v = |d: Dbu| i64::from(d);
    let span = Span {
        prl: s.prl.iter().map(|&x| v(x)).collect(),
        lengths: s.rows.iter().map(|r| v(r.span_length)).collect(),
        spacing: s
            .rows
            .iter()
            .flat_map(|r| r.spacing.iter().map(|&x| v(x)))
            .collect(),
        allowance: s
            .rows
            .iter()
            .map(|r| {
                r.allowance.map(|a| match a {
                    SpanAllowance::Exact(x) => SpanAllowance::Exact(v(x)),
                    SpanAllowance::ToMinSpan(x) => SpanAllowance::ToMinSpan(v(x)),
                })
            })
            .collect(),
        exact_self: s.rows.iter().map(|r| r.exact_self.map(v)).collect(),
        eol: s
            .rows
            .iter()
            .map(|r| {
                r.eol.map(|e| match e {
                    SpanRowEol::NoExceptEol => SpanRowEol::NoExceptEol,
                    SpanRowEol::Spacing(x) => SpanRowEol::Spacing(v(x)),
                })
            })
            .collect(),
        exact: s
            .exact_span_lengths
            .iter()
            .map(|e| ExactLength {
                from: v(e.from),
                to: v(e.to),
                prl: e.prl.map_or(0, v),
                spacing: e.spacing.iter().map(|&x| v(x)).collect(),
            })
            .collect(),
        one_unknown: Vec::new(),
        both_unknown: Vec::new(),
    };
    let span = span.with_worst();
    let spacings = s
        .rows
        .iter()
        .flat_map(|r| {
            let eol = match r.eol {
                Some(SpanRowEol::Spacing(x)) => Some(x),
                _ => None,
            };
            r.spacing.iter().copied().chain(eol)
        })
        .collect();
    (Form::Span(span), spacings, s.prl.clone())
}

impl Tables {
    /// Compiles `tables`, which have no fault, for a layer whose preferred
    /// direction is the x axis (`Some(Axis::X)`), the y axis or unknown. `None` for no table.
    pub(crate) fn new(tables: &[&RoutingSpacingTable], direction: Option<Axis>) -> Option<Tables> {
        if tables.is_empty() {
            return None;
        }
        let v = |d: Dbu| i64::from(d);
        let mut largest = 0;
        let mut runs: Vec<Dbu> = Vec::new();
        let mut list = Vec::with_capacity(tables.len());
        for t in tables {
            let (form, spacings, lengths) = compile(&t.kind);
            largest = spacings.iter().copied().fold(largest, Dbu::max);
            runs.extend(lengths.iter().filter(|&&x| x < 0));
            // A `WRONGDIRECTION` table is for gaps along the preferred direction. A span length
            // table without it is for the other axis; a table by widths without it is for both.
            // A layer without a direction takes every table on both axes.
            let axes = match direction {
                None => [true, true],
                Some(along) => [Axis::X, Axis::Y].map(|a| {
                    if t.wrong_direction {
                        a == along
                    } else {
                        a != along || !matches!(form, Form::Span(_))
                    }
                }),
            };
            let masks = match &t.kind {
                RoutingTableKind::TwoWidths { mask: Some(n), .. } => ForMasks::Number(*n),
                _ if t.same_mask => ForMasks::Same,
                _ => ForMasks::All,
            };
            list.push(Table {
                axes,
                except_eol: t.except_eol.map(v),
                masks,
                form,
            });
        }
        // An exact spacing asks for nothing: its run length changes the answer, not the reach.
        let reach = runs.iter().map(|&x| x.saturating_neg()).fold(0, Dbu::max);
        for t in &list {
            if let Form::Span(s) = &t.form {
                runs.extend(s.exact.iter().filter_map(|e| Dbu::try_from(e.prl).ok()));
            }
        }
        runs.retain(|&x| x < 0);
        runs.sort_unstable();
        runs.dedup();
        Some(Tables {
            except_eol: list.iter().any(|t| t.except_eol.is_some()),
            masked: list.iter().any(|t| t.masks != ForMasks::All),
            list,
            largest,
            maxxy_reach: reach,
            runs,
        })
    }

    /// Adds what the tables ask of the pair `q` to `out`. With a gap in `q`, a table whose
    /// allowance holds at that gap adds nothing.
    pub(crate) fn apply(&self, q: &SpacingPair, out: &mut Required) {
        for t in &self.list {
            if !t.axes[q.axis as usize] || !t.masks.holds(q.mask) {
                continue;
            }
            match &t.form {
                Form::Widths {
                    widths,
                    lengths,
                    spacing,
                    except_within,
                } => {
                    if t.except_eol.is_some_and(|w| excepted(q, w)) {
                        continue;
                    }
                    let wide = q.width[0].max(q.width[1]);
                    let row = below(widths, wide).unwrap_or(0);
                    let n = lengths.len();
                    let (first, last) = match q.run {
                        Some(run) => {
                            let c = below(lengths, run).unwrap_or(0);
                            (c, c)
                        }
                        None => (0, n - 1),
                    };
                    for c in first..=last {
                        let s = spacing[row * n + c];
                        let negative = lengths[c] < 0;
                        let maxxy = negative && q.run.is_none_or(|x| x <= 0 && x > lengths[c]);
                        if let Some((lo, hi)) = except_within[row]
                            && let Some(d2) = distance2(q, maxxy)
                            && lo < s
                            && hi < s
                            && lo * lo <= d2
                            && d2 < hi * hi
                        {
                            continue;
                        }
                        add(out, s, maxxy);
                        // With no run length, the column may also apply beside an overlap.
                        if q.run.is_none() {
                            add(out, s, false);
                        }
                    }
                }
                Form::TwoWidths {
                    widths,
                    prl,
                    spacing,
                } => {
                    if t.except_eol.is_some_and(|w| excepted(q, w)) {
                        continue;
                    }
                    let n = widths.len();
                    let select = |width: i64, run: i64| {
                        (1..n)
                            .rev()
                            .find(|&k| widths[k] < width && prl[k].is_none_or(|p| run > p))
                            .unwrap_or(0)
                    };
                    let at = |run: i64| {
                        let [a, b] = q.width;
                        let (i, j) = (select(a, run), select(b, run));
                        let (k, l) = (select(b, run), select(a, run));
                        (spacing[i * n + j].max(spacing[k * n + l]), [i, j])
                    };
                    if let Some(run) = q.run {
                        let (s, picked) = at(run);
                        let maxxy = run <= 0
                            && picked
                                .iter()
                                .any(|&k| prl[k].is_some_and(|p| p < 0 && run > p));
                        add(out, s, maxxy);
                    } else {
                        // The selection changes only where a run length is exceeded, and the
                        // spacings have no order, so each of those places is tried.
                        let exceeded = prl.iter().flatten().map(|p| p.saturating_add(1));
                        let negative = prl.iter().flatten().any(|&p| p < 0);
                        for run in exceeded.chain([i64::MIN]) {
                            let s = at(run).0;
                            add(out, s, false);
                            if negative && run <= 0 {
                                add(out, s, true);
                            }
                        }
                    }
                }
                Form::Span(s) => s.apply(t.except_eol, q, out),
            }
        }
    }
}

impl Span {
    /// The rows a shape of span length `span` may take: the last one it exceeds or none. With
    /// no span length, each row, and none when a shape can exceed no row (a span is above 0).
    fn rows(&self, span: Option<i64>) -> impl Iterator<Item = Option<usize>> + Clone {
        let (known, any) = match span {
            Some(v) => (Some(below(&self.lengths, v)), 0),
            None => (
                (self.lengths.first().copied().unwrap_or(0) > 0).then_some(None),
                self.lengths.len(),
            ),
        };
        known.into_iter().chain((0..any).map(Some))
    }

    /// The entry of row `row` at column `column` for one shape; `None` when the table asks for
    /// nothing from it. `excepted` is true where `EXCEPTEOL` holds.
    fn entry(&self, row: Option<usize>, column: usize, excepted: bool) -> Option<i64> {
        let row = row?;
        let v = self.spacing[row * self.prl.len() + column];
        if !excepted {
            return Some(v);
        }
        match self.eol[row]? {
            SpanRowEol::NoExceptEol => Some(v),
            SpanRowEol::Spacing(e) => Some(if v == 0 { 0 } else { e }),
        }
    }

    fn apply(&self, except_eol: Option<i64>, q: &SpacingPair, out: &mut Required) {
        let (first, end) = match q.run {
            Some(run) => match below(&self.prl, run) {
                Some(c) => (c, c + 1),
                None => return,
            },
            None => (0, self.prl.len()),
        };
        // Whether `EXCEPTEOL` holds: no, yes, or either when an edge is unknown.
        let (kept, dropped) = match except_eol {
            None => (true, false),
            Some(w) if excepted(q, w) => (false, true),
            Some(_) if q.edge.iter().all(|e| *e != FacingEdge::Unknown) => (true, false),
            Some(_) => (true, true),
        };
        for column in first..end {
            let maxxy = q.run.map_or(self.prl[column] < 0, |x| x <= 0);
            for excepted in [false, true] {
                if (excepted && !dropped) || (!excepted && !kept) {
                    continue;
                }
                let s = self.largest(q, column, excepted, maxxy);
                add(out, s, maxxy);
                if q.run.is_none() {
                    add(out, s, false);
                }
            }
        }
    }

    /// The largest [`Span::value`] over the rows the two shapes of `q` may take: read from
    /// the worst cases when a span length and the gap are unknown, else row by row.
    fn largest(&self, q: &SpacingPair, column: usize, excepted: bool, maxxy: bool) -> i64 {
        let at = usize::from(excepted) * self.prl.len() + column;
        if q.gap.is_none() {
            match q.span {
                [None, None] => return self.both_unknown[at],
                [Some(known), None] | [None, Some(known)] => {
                    let row = below(&self.lengths, known).unwrap_or(self.lengths.len());
                    return self.one_unknown[at * (self.lengths.len() + 1) + row];
                }
                [Some(_), Some(_)] => {}
            }
        }
        let mut most = 0;
        for a in self.rows(q.span[0]) {
            for b in self.rows(q.span[1]) {
                most = most.max(self.value(q, [a, b], column, excepted, maxxy));
            }
        }
        most
    }

    /// What the table asks of two shapes that take `rows` at `column`; 0 for nothing.
    fn value(
        &self,
        q: &SpacingPair,
        [a, b]: [Option<usize>; 2],
        column: usize,
        excepted: bool,
        maxxy: bool,
    ) -> i64 {
        let (ea, eb) = (
            self.entry(a, column, excepted),
            self.entry(b, column, excepted),
        );
        // An entry of 0 takes the requirement of the table from the pair.
        if ea == Some(0) || eb == Some(0) {
            return 0;
        }
        let Some(mut s) = ea.max(eb) else { return 0 };
        if self.allowed(q, a, b, maxxy, &mut s) {
            return 0;
        }
        s
    }

    /// Fills the worst cases of [`Span::largest`]. With no gap no exact spacing applies, so
    /// they depend on the rows, the column and `EXCEPTEOL` alone.
    fn with_worst(mut self) -> Self {
        let no_gap = SpacingPair::unknown(Axis::X, 0, 0);
        let rows: Vec<Option<usize>> = (0..self.lengths.len()).map(Some).chain([None]).collect();
        let (mut one, mut both) = (Vec::new(), Vec::new());
        for excepted in [false, true] {
            for column in 0..self.prl.len() {
                let mut most = 0;
                for &row in &rows {
                    let worst = self.rows(None).fold(0, |m, other| {
                        m.max(self.value(&no_gap, [row, other], column, excepted, false))
                    });
                    one.push(worst);
                    if row.is_some() || self.rows(None).any(|r| r.is_none()) {
                        most = most.max(worst);
                    }
                }
                both.push(most);
            }
        }
        self.one_unknown = one;
        self.both_unknown = both;
        self
    }

    /// Applies the allowances of the rows `a` and `b`: lowers `s` for `SPACINGTOMINSPAN` and
    /// returns true when the gap of `q` is one of the exact spacings.
    fn allowed(
        &self,
        q: &SpacingPair,
        a: Option<usize>,
        b: Option<usize>,
        maxxy: bool,
        s: &mut i64,
    ) -> bool {
        let d2 = distance2(q, maxxy);
        let mut exact = false;
        // The allowance of a row is against a neighbour of the first row.
        for (row, other) in [(a, b), (b, a)] {
            if other != Some(0) {
                continue;
            }
            match row.and_then(|r| self.allowance[r]) {
                Some(SpanAllowance::ToMinSpan(v)) => *s = (*s).min(v),
                Some(SpanAllowance::Exact(v)) => exact |= is(d2, v),
                None => {}
            }
        }
        if a == b
            && let Some(v) = a.and_then(|r| self.exact_self[r])
        {
            exact |= is(d2, v);
        }
        if let ([Some(x), Some(y)], Some(run)) = (q.span, q.run) {
            exact |= self.exact.iter().any(|e| {
                ((x, y) == (e.from, e.to) || (y, x) == (e.from, e.to))
                    && run > e.prl
                    && e.spacing.iter().any(|&v| is(d2, v))
            });
        }
        exact
    }
}
