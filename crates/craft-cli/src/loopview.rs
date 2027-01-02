//! The view model of a running loop: rows, chart buckets, deltas, tones and the cadence of the
//! final table. No terminal code; the terminal view draws it.
//!
//! A loop is the rows of one [`Kind`] between its first row and its stop. [`Loops`] holds the
//! loops of the running step in the order they opened. An open loop is a loop that has sent a
//! row and no stop since; the innermost open loop (the one opened last that is still open) owns
//! the frame ([`Loops::frame`]). When it stops, the frame goes back to the outer loop.
//!
//! Bounds: a loop keeps its first row and the newest [`MAX_ROWS`] rows, one [`Buckets`] per
//! field of at most [`CHART_BUCKETS`] buckets, and the newest detail. [`Loops`] holds at most
//! [`MAX_LOOPS`] loops; a new loop first replaces the oldest stopped one, and is dropped when
//! all are open. Every row also goes to the record, so [`final_rows`] picks from the rows it is
//! given (the first and the newest window), not from the whole loop.

use std::collections::VecDeque;

use craft_api::progress::{Field, Good, Kind, MAX_FIELDS, Stop};

use crate::plain::{fmt_fixed, fmt_sci};

/// The most buckets of a chart series. Buckets merge in pairs when full.
pub const CHART_BUCKETS: usize = 256;
/// The most newest rows a loop keeps, besides its first row.
pub const MAX_ROWS: usize = 64;
/// The most rows of the final table.
pub const FINAL_ROWS: usize = 10;
/// The most loops held for one step.
pub const MAX_LOOPS: usize = 16;
/// The longest detail label or unknown stop code kept, in characters.
pub const MAX_LABEL: usize = 32;

/// One row of a loop: the iteration and one value per field of the kind.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    /// The iteration.
    pub iter: u32,
    /// One value per field of the kind.
    pub values: Vec<f64>,
}

/// How a value or a change reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Better, or inside its bounds.
    Good,
    /// Worse, or outside its bounds.
    Bad,
    /// No direction.
    Neutral,
}

/// Why a loop stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopReason {
    /// A stop of its kind.
    Known(&'static Stop),
    /// A code the kind does not list, cut to [`MAX_LABEL`] characters.
    Unknown(String),
}

impl StopReason {
    /// An unknown stop code, cut to [`MAX_LABEL`] characters.
    #[must_use]
    pub fn unknown(code: &str) -> StopReason {
        StopReason::Unknown(code.chars().take(MAX_LABEL).collect())
    }
}

/// The newest detail of a loop: bars or bins at one iteration.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopDetail {
    /// The iteration.
    pub iter: u32,
    /// The labels, at most [`MAX_FIELDS`], each at most [`MAX_LABEL`] characters; empty when
    /// the kind has its own.
    pub labels: Vec<String>,
    /// The values, at most [`MAX_FIELDS`].
    pub values: Vec<f64>,
}

/// A bucket: the iterations and the range of the values it covers.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Bucket {
    first: u32,
    last: u32,
    min: f64,
    max: f64,
    n: u64,
}

/// A chart series of at most [`CHART_BUCKETS`] buckets. Each bucket covers the same number of
/// values; when the series is full, buckets merge in pairs and the width doubles. A bucket keeps
/// the minimum and the maximum of its values, so a spike stays. Memory is fixed by the bound.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Buckets {
    buckets: Vec<Bucket>,
    /// Values per bucket; 0 until the first value.
    width: u64,
}

impl Buckets {
    /// Adds the value of iteration `iter`. A value that is not finite is ignored.
    pub fn push(&mut self, iter: u32, v: f64) {
        if !v.is_finite() {
            return;
        }
        if self.width == 0 {
            self.width = 1;
        }
        if let Some(b) = self.buckets.last_mut()
            && b.n < self.width
        {
            b.last = iter;
            b.min = b.min.min(v);
            b.max = b.max.max(v);
            b.n += 1;
            return;
        }
        if self.buckets.len() == CHART_BUCKETS {
            self.merge();
        }
        self.buckets.push(Bucket {
            first: iter,
            last: iter,
            min: v,
            max: v,
            n: 1,
        });
    }

    /// Merges neighbours in pairs; the width doubles.
    fn merge(&mut self) {
        let merged = self
            .buckets
            .chunks(2)
            .map(|c| {
                let mut b = c[0];
                if let Some(d) = c.get(1) {
                    b.last = d.last;
                    b.min = b.min.min(d.min);
                    b.max = b.max.max(d.max);
                    b.n += d.n;
                }
                b
            })
            .collect();
        self.buckets = merged;
        self.width *= 2;
    }

    /// The buckets as (x, min, max), x being the middle iteration of the bucket.
    #[must_use]
    pub fn points(&self) -> Vec<(f64, f64, f64)> {
        self.buckets
            .iter()
            .map(|b| {
                (
                    f64::from(b.first) / 2.0 + f64::from(b.last) / 2.0,
                    b.min,
                    b.max,
                )
            })
            .collect()
    }
}

/// The view of one loop.
#[derive(Debug, Clone, PartialEq)]
pub struct LoopView {
    /// The kind of the rows.
    pub kind: &'static Kind,
    /// The first row.
    pub first: Option<Row>,
    /// The newest [`MAX_ROWS`] rows.
    pub newest: VecDeque<Row>,
    /// One series per field.
    pub series: Vec<Buckets>,
    /// The most iterations, as the newest row says.
    pub limit: Option<u32>,
    /// The value of the target of this run, as the newest row says; the value of the kind
    /// holds when no row carried one.
    pub run_target: Option<f64>,
    /// How the loop stopped, `None` while it is open.
    pub stop: Option<StopReason>,
    /// The newest detail.
    pub detail: Option<LoopDetail>,
}

impl LoopView {
    /// An empty loop of this kind.
    #[must_use]
    pub fn new(kind: &'static Kind) -> LoopView {
        LoopView {
            kind,
            first: None,
            newest: VecDeque::new(),
            series: vec![Buckets::default(); kind.fields.len()],
            limit: None,
            run_target: None,
            stop: None,
            detail: None,
        }
    }

    /// The target of the loop: its name and the value of this run, else the value of the kind.
    #[must_use]
    pub fn target(&self) -> Option<(&'static str, f64)> {
        self.kind
            .target
            .map(|(name, value)| (name, self.run_target.unwrap_or(value)))
    }

    /// Adds a row with no target of its own. The caller checks that it has one value per
    /// field.
    pub fn push(&mut self, row: Row, limit: Option<u32>) {
        self.push_target(row, limit, None);
    }

    /// Adds a row that carries the `target` of its run. The caller checks that it has one
    /// value per field.
    pub fn push_target(&mut self, row: Row, limit: Option<u32>, target: Option<f64>) {
        for (s, v) in self.series.iter_mut().zip(&row.values) {
            s.push(row.iter, *v);
        }
        if self.first.is_none() {
            self.first = Some(row.clone());
        }
        if self.newest.len() == MAX_ROWS {
            self.newest.pop_front();
        }
        self.newest.push_back(row);
        self.limit = limit;
        self.run_target = target;
    }

    /// Keeps this detail in place of the older one.
    pub fn set_detail(&mut self, iter: u32, labels: Vec<String>, values: Vec<f64>) {
        let labels = labels
            .into_iter()
            .take(MAX_FIELDS)
            .map(|l| l.chars().take(MAX_LABEL).collect())
            .collect();
        let values = values.into_iter().take(MAX_FIELDS).collect();
        self.detail = Some(LoopDetail {
            iter,
            labels,
            values,
        });
    }
}

/// The loops of the running step, in the order they opened.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Loops {
    loops: Vec<LoopView>,
}

impl Loops {
    /// Every held loop, oldest first.
    #[must_use]
    pub fn all(&self) -> &[LoopView] {
        &self.loops
    }

    /// The innermost open loop: the one opened last that has no stop.
    #[must_use]
    pub fn frame(&self) -> Option<&LoopView> {
        self.loops.iter().rev().find(|l| l.stop.is_none())
    }

    /// The open loop of this kind, if any.
    fn open_mut(&mut self, kind: &Kind) -> Option<&mut LoopView> {
        self.loops
            .iter_mut()
            .rev()
            .find(|l| l.stop.is_none() && l.kind.name == kind.name)
    }

    /// Opens a loop of this kind, replacing the oldest stopped loop when full.
    fn open(&mut self, kind: &'static Kind) -> Option<&mut LoopView> {
        if self.loops.len() == MAX_LOOPS {
            let i = self.loops.iter().position(|l| l.stop.is_some())?;
            self.loops.remove(i);
        }
        self.loops.push(LoopView::new(kind));
        self.loops.last_mut()
    }

    /// A row of `kind`. It starts a loop when none of the kind is open. A row without one value
    /// per field is ignored.
    pub fn row(&mut self, kind: &'static Kind, row: Row, limit: Option<u32>) {
        self.row_target(kind, row, limit, None);
    }

    /// Like [`Loops::row`], for a row that carries the `target` of its run.
    pub fn row_target(
        &mut self,
        kind: &'static Kind,
        row: Row,
        limit: Option<u32>,
        target: Option<f64>,
    ) {
        if row.values.len() != kind.fields.len() {
            return;
        }
        if self.open_mut(kind).is_none() && self.open(kind).is_none() {
            return;
        }
        if let Some(l) = self.open_mut(kind) {
            l.push_target(row, limit, target);
        }
    }

    /// The stop of the open loop of `kind`, whatever its code. A stop with no open loop of its
    /// kind is ignored.
    pub fn stop(&mut self, kind: &Kind, reason: StopReason) {
        if let Some(l) = self.open_mut(kind) {
            l.stop = Some(reason);
        }
    }

    /// The detail of the open loop of `kind`; with no open loop it is dropped.
    pub fn detail(&mut self, kind: &Kind, iter: u32, labels: Vec<String>, values: Vec<f64>) {
        if let Some(l) = self.open_mut(kind) {
            l.set_detail(iter, labels, values);
        }
    }
}

/// The arrow and the tone of a change of `field` from `prev` to `now`: `▲` or `▼`, or a space
/// when the shown values (rounded to the decimals of the field) are equal. The tone follows the direction in which the field improves.
#[must_use]
pub fn delta(field: &Field, prev: f64, now: f64) -> (char, Tone) {
    // Values that read the same in the shown unit have no change to show.
    if shown(field, prev) == shown(field, now) {
        return (' ', Tone::Neutral);
    }
    let up = if now > prev {
        true
    } else if now < prev {
        false
    } else {
        return (' ', Tone::Neutral);
    };
    let arrow = if up { '▲' } else { '▼' };
    let tone = match (field.good, up) {
        (Good::Up, true) | (Good::Down, false) => Tone::Good,
        (Good::Up, false) | (Good::Down, true) => Tone::Bad,
        (Good::Neutral, _) => Tone::Neutral,
    };
    (arrow, tone)
}

/// The tone of `v` of `field` against the target of the loop (the name of its field and the
/// value of this run): bad on the wrong side of it (above it when smaller is better, below
/// it when larger is), else good. `None` when `field` is not the field of the target, has no
/// direction or `v` is not finite; the caller then reads the bounds of the field.
#[must_use]
pub fn target_tone(field: &Field, target: Option<(&str, f64)>, v: f64) -> Option<Tone> {
    let (name, goal) = target?;
    if name != field.name || !v.is_finite() {
        return None;
    }
    match field.good {
        Good::Down => Some(if v > goal { Tone::Bad } else { Tone::Good }),
        Good::Up => Some(if v < goal { Tone::Bad } else { Tone::Good }),
        Good::Neutral => None,
    }
}

/// The tone of a value: bad past a bound of the field, good inside the bounds of a field that
/// has one, else neutral.
#[must_use]
pub fn value_tone(field: &Field, v: f64) -> Tone {
    let bad =
        field.bad_if_below.is_some_and(|b| v < b) || field.bad_if_above.is_some_and(|b| v > b);
    if bad {
        Tone::Bad
    } else if field.bad_if_below.is_some() || field.bad_if_above.is_some() {
        Tone::Good
    } else {
        Tone::Neutral
    }
}

/// True when `r` is a row of the final table by its own merits: on the cadence of the kind, or a
/// headline field moved by `headline_change` since `last`, the last row chosen before it. The
/// first and the last row of a loop are chosen besides; the caller knows them.
#[must_use]
pub fn picked(kind: &Kind, r: &Row, last: Option<&Row>) -> bool {
    let every = kind.cadence.every;
    if every > 0 && r.iter.is_multiple_of(every) {
        return true;
    }
    match (kind.cadence.headline_change, last) {
        (Some(c), Some(last)) => kind
            .headline
            .iter()
            .filter_map(|h| kind.fields.iter().position(|f| f.name == *h))
            .any(|h| {
                matches!((r.values.get(h), last.values.get(h)), (Some(a), Some(b)) if (a - b).abs() >= c)
            }),
        _ => false,
    }
}

/// The rows of the final table, picked from `all`: the first, the last, and the rows that
/// [`picked`] names. The live view holds only the first row and the newest window; the
/// scrollback and the plain output pass the full row list of the record (see `endview.rs`).
/// More than [`FINAL_ROWS`] are thinned evenly, keeping the first and the last. Of rows with the
/// same iteration only the last is taken (the final figures after the last round).
#[must_use]
pub fn final_rows<'a>(kind: &Kind, all: &'a [Row]) -> Vec<&'a Row> {
    // A row with the iteration of the next one is replaced by it.
    let all: Vec<&Row> = all
        .iter()
        .enumerate()
        .filter(|(i, r)| all.get(i + 1).is_none_or(|n| n.iter != r.iter))
        .map(|(_, r)| r)
        .collect();
    let mut chosen: Vec<&Row> = Vec::new();
    for (i, r) in all.iter().copied().enumerate() {
        if i == 0 || i + 1 == all.len() || picked(kind, r, chosen.last().copied()) {
            chosen.push(r);
        }
    }
    let n = chosen.len();
    if n <= FINAL_ROWS {
        return chosen;
    }
    (0..FINAL_ROWS)
        .map(|j| chosen[j * (n - 1) / (FINAL_ROWS - 1)])
        .collect()
}

/// `v`, already in the shown unit of `field`, as the field writes it: fixed with its decimals,
/// or scientific (`3.4e\u{2212}4`) when the field is.
#[must_use]
pub fn fmt_field(field: &Field, v: f64) -> String {
    if field.sci {
        fmt_sci(v, usize::from(field.decimals))
    } else {
        fmt_fixed(v, usize::from(field.decimals))
    }
}

/// `v` in the shown unit of `field`; `\u{2014}` for a value that is not finite.
#[must_use]
pub fn shown(field: &Field, v: f64) -> String {
    if v.is_finite() {
        fmt_field(field, v * field.scale)
    } else {
        "\u{2014}".to_owned()
    }
}

/// The column name of `field`: the label and its unit.
#[must_use]
pub fn head_of(field: &Field) -> String {
    if field.shown_unit.is_empty() {
        field.label.to_owned()
    } else {
        format!("{} {}", field.label, field.shown_unit)
    }
}

/// A column of a table: one field, or the fields of a group as one text cell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Col {
    /// A field with its own number column.
    Field(usize),
    /// Neighbouring fields of one group, headed by its name.
    Group {
        /// The name of the group.
        name: &'static str,
        /// The indices of its fields, in order.
        fields: Vec<usize>,
    },
}

/// The columns of the tables of `kind`, in the order of its fields. With `final_only` the
/// fields that are not in the final table are left out. Neighbouring fields with the same group
/// make one [`Col::Group`].
#[must_use]
pub fn columns(kind: &Kind, final_only: bool) -> Vec<Col> {
    let mut out: Vec<Col> = Vec::new();
    for (i, f) in kind.fields.iter().enumerate() {
        if final_only && !f.final_table {
            continue;
        }
        match (f.group, out.last_mut()) {
            (Some(g), Some(Col::Group { name, fields })) if *name == g => fields.push(i),
            (Some(g), _) => out.push(Col::Group {
                name: g,
                fields: vec![i],
            }),
            (None, _) => out.push(Col::Field(i)),
        }
    }
    out
}

/// The text of a group cell: `resize 301 · buffer 104`, each field as its name and its shown
/// value, a field whose value is zero left out. Empty when all are zero.
#[must_use]
pub fn group_text(kind: &Kind, fields: &[usize], values: &[f64]) -> String {
    fields
        .iter()
        .filter_map(|&i| {
            let f = kind.fields.get(i)?;
            let v = values.get(i).copied().unwrap_or(f64::NAN);
            (v != 0.0).then(|| format!("{} {}", f.name, shown(f, v)))
        })
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// The fields of the headline: those the kind names, else the first field.
#[must_use]
pub fn headline_fields(kind: &Kind) -> Vec<usize> {
    let mut out: Vec<usize> = kind
        .headline
        .iter()
        .filter_map(|h| kind.fields.iter().position(|f| f.name == *h))
        .collect();
    if out.is_empty() && !kind.fields.is_empty() {
        out.push(0);
    }
    out
}

/// The height of the live frame: the content height, at most a third of the screen, at most 24
/// and at least 8 rows (8 wins on a small screen). On a screen under 8 rows the caller folds
/// or skips the frame (the terminal view does).
#[must_use]
pub fn frame_height(content: u16, screen_rows: u16) -> u16 {
    content.min(screen_rows / 3).clamp(8, 24)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::progress::{Cadence, Change, Detail, MAX_FIELDS, StopClass};

    const fn field(name: &'static str, good: Good, below: Option<f64>) -> Field {
        Field {
            name,
            label: name,
            unit: "ps",
            shown_unit: "ps",
            scale: 1.0,
            good,
            bad_if_below: below,
            bad_if_above: None,
            decimals: 1,
            change: Change::Absolute,
            group: None,
            final_table: true,
            sci: false,
        }
    }

    static FIELDS: [Field; 3] = [
        field("wns", Good::Up, Some(0.0)),
        field("area", Good::Neutral, None),
        field("violators", Good::Down, None),
    ];
    static STOPS: [Stop; 1] = [Stop {
        code: "met",
        text: "met",
        class: StopClass::Reached,
    }];
    static TIMING: Kind = Kind {
        name: "test.timing",
        fields: &FIELDS,
        headline: &["wns"],
        cadence: Cadence {
            every: 5,
            headline_change: Some(10.0),
        },
        stops: &STOPS,
        detail: Detail::None,
        target: None,
    };
    static OUTER: Kind = Kind {
        name: "test.outer",
        fields: &FIELDS,
        headline: &["wns"],
        cadence: Cadence {
            every: 5,
            headline_change: None,
        },
        stops: &STOPS,
        detail: Detail::None,
        target: None,
    };

    fn row(iter: u32) -> Row {
        Row {
            iter,
            values: vec![f64::from(iter), 100.0, 3.0],
        }
    }

    #[test]
    fn one_iteration_is_first_and_newest() {
        let mut l = LoopView::new(&TIMING);
        l.push(row(0), Some(10));
        assert_eq!(l.first, Some(row(0)));
        assert_eq!(l.newest.iter().cloned().collect::<Vec<_>>(), vec![row(0)]);
        assert_eq!(l.limit, Some(10));
        assert_eq!(l.series.len(), 3);
        assert_eq!(l.series[0].points(), vec![(0.0, 0.0, 0.0)]);
    }

    #[test]
    fn thousands_of_rows_keep_first_and_newest_window() {
        let mut l = LoopView::new(&TIMING);
        for i in 0..5000 {
            l.push(row(i), None);
        }
        assert_eq!(l.first, Some(row(0)));
        assert_eq!(l.newest.len(), MAX_ROWS);
        assert_eq!(l.newest.front().unwrap().iter, 5000 - 64);
        assert_eq!(l.newest.back().unwrap().iter, 4999);
        assert!(l.series.iter().all(|s| s.points().len() <= CHART_BUCKETS));
    }

    #[test]
    fn buckets_keep_a_spike() {
        let mut b = Buckets::default();
        for i in 0..10_000u32 {
            b.push(i, if i == 4321 { 1.0e6 } else { 1.0 });
        }
        let p = b.points();
        let spike: Vec<_> = p
            .iter()
            .filter(|(_, _, max)| (*max - 1.0e6).abs() < 1.0)
            .collect();
        assert_eq!(spike.len(), 1);
        assert!(
            (spike[0].1 - 1.0).abs() < 1e-9,
            "the min of the bucket is kept too"
        );
        assert!(p.iter().all(|(_, min, _)| (*min - 1.0).abs() < 1e-9));
    }

    #[test]
    fn buckets_never_exceed_the_bound() {
        let mut b = Buckets::default();
        for i in 0..100_000u32 {
            b.push(i, f64::from(i % 7));
            if i % 1000 == 0 {
                assert!(b.points().len() <= CHART_BUCKETS);
            }
        }
        let p = b.points();
        assert!(
            p.len() <= CHART_BUCKETS && p.len() > CHART_BUCKETS / 2,
            "{}",
            p.len()
        );
        assert!(p.windows(2).all(|w| w[0].0 < w[1].0), "x increases");
        let mut small = Buckets::default();
        for i in 0..3 {
            small.push(i, 1.0);
        }
        assert_eq!(
            small.points().len(),
            3,
            "below the bound each value is a bucket"
        );
    }

    #[test]
    fn wns_up_is_good_area_up_is_neutral() {
        assert_eq!(delta(&FIELDS[0], -5.0, -2.0), ('▲', Tone::Good));
        assert_eq!(delta(&FIELDS[0], -2.0, -5.0), ('▼', Tone::Bad));
        assert_eq!(delta(&FIELDS[1], 100.0, 120.0), ('▲', Tone::Neutral));
        assert_eq!(delta(&FIELDS[1], 100.0, 90.0), ('▼', Tone::Neutral));
        assert_eq!(delta(&FIELDS[0], 1.0, 1.0), (' ', Tone::Neutral));
    }

    #[test]
    fn no_arrow_when_the_shown_values_are_equal() {
        // One decimal: 1.00 and 1.04 both show 1.0.
        assert_eq!(delta(&FIELDS[0], 1.00, 1.04), (' ', Tone::Neutral));
        assert_eq!(delta(&FIELDS[0], 1.04, 1.00), (' ', Tone::Neutral));
        assert_eq!(delta(&FIELDS[0], 1.00, 1.06), ('\u{25b2}', Tone::Good));
    }

    fn grouped(name: &'static str, group: Option<&'static str>, final_table: bool) -> Field {
        Field {
            group,
            final_table,
            decimals: 0,
            ..field(name, Good::Neutral, None)
        }
    }

    #[test]
    fn a_loop_reads_the_target_of_its_newest_row_else_the_kind() {
        static GOAL: Kind = Kind {
            name: "test.goal",
            fields: &FIELDS,
            headline: &["wns"],
            cadence: Cadence {
                every: 5,
                headline_change: None,
            },
            stops: &STOPS,
            detail: Detail::None,
            target: Some(("wns", 0.0)),
        };
        let mut l = LoopView::new(&GOAL);
        assert_eq!(l.target(), GOAL.target);
        l.push_target(row(0), Some(10), Some(0.25));
        assert_eq!(l.target(), Some(("wns", 0.25)));
        l.push(row(1), Some(10));
        assert_eq!(
            l.target(),
            GOAL.target,
            "a row with none goes back to the kind's"
        );
        let mut none = LoopView::new(&TIMING);
        none.push_target(row(0), None, Some(0.25));
        assert_eq!(none.target(), None, "a kind with no target has none");
    }

    #[test]
    fn global_placement_values_read_as_the_mockup_table() {
        let k = craft_api::progress::place_global_iter();
        let by = |n: &str| k.fields.iter().find(|f| f.name == n).unwrap();
        assert_eq!(shown(by("overflow"), 0.1844), "0.184");
        // The wirelength is stored in um and shown in mm with two decimals.
        assert_eq!(shown(by("hpwl"), 1_234_567.0), "1 234.57");
        assert_eq!(head_of(by("hpwl")), "HPWL mm");
        assert_eq!(shown(by("density_penalty"), 3.4e-4), "3.4e\u{2212}4");
        assert_eq!(shown(by("density_penalty"), 2.5e3), "2.5e3");
        assert_eq!(shown(by("step"), 0.0123), "0.012");
        assert_eq!(head_of(by("density_penalty")), "density pen.");
    }

    #[test]
    fn neighbours_of_a_group_make_one_column_and_a_live_only_field_leaves_the_final_table() {
        let fields: &'static [Field] = Box::leak(Box::new([
            grouped("a", None, true),
            grouped("resize", Some("moves"), true),
            grouped("buffer", Some("moves"), true),
            grouped("swap", Some("moves"), true),
            grouped("step", None, false),
            grouped("x", Some("other"), true),
            grouped("y", Some("moves"), true),
        ]));
        let kind = Kind { fields, ..TIMING };
        let group = |name, fields: &[usize]| Col::Group {
            name,
            fields: fields.to_vec(),
        };
        assert_eq!(
            columns(&kind, false),
            [
                Col::Field(0),
                group("moves", &[1, 2, 3]),
                Col::Field(4),
                group("other", &[5]),
                group("moves", &[6]),
            ]
        );
        assert_eq!(
            columns(&kind, true),
            [
                Col::Field(0),
                group("moves", &[1, 2, 3]),
                group("other", &[5]),
                group("moves", &[6]),
            ]
        );
    }

    #[test]
    fn a_group_cell_names_its_fields_and_leaves_zeros_out() {
        let fields: &'static [Field] = Box::leak(Box::new([
            grouped("resize", Some("moves"), true),
            grouped("buffer", Some("moves"), true),
            grouped("swap", Some("moves"), true),
        ]));
        let kind = Kind { fields, ..TIMING };
        let idx = [0, 1, 2];
        assert_eq!(
            group_text(&kind, &idx, &[301.0, 104.0, 7.0]),
            "resize 301 \u{b7} buffer 104 \u{b7} swap 7"
        );
        assert_eq!(
            group_text(&kind, &idx, &[52.0, 19.0, 0.0]),
            "resize 52 \u{b7} buffer 19"
        );
        assert_eq!(group_text(&kind, &idx, &[0.0, 0.0, -0.0]), "");
        assert_eq!(
            group_text(&kind, &idx, &[0.0, f64::NAN, 1500.0]),
            "buffer \u{2014} \u{b7} swap 1 500"
        );
    }

    #[test]
    fn violators_down_is_good() {
        assert_eq!(delta(&FIELDS[2], 9.0, 3.0), ('▼', Tone::Good));
        assert_eq!(delta(&FIELDS[2], 3.0, 9.0), ('▲', Tone::Bad));
    }

    #[test]
    fn slack_below_zero_is_bad() {
        assert_eq!(value_tone(&FIELDS[0], -0.1), Tone::Bad);
        assert_eq!(value_tone(&FIELDS[0], 0.0), Tone::Good);
        assert_eq!(value_tone(&FIELDS[1], -1.0e9), Tone::Neutral);
        let mut above = FIELDS[2];
        above.bad_if_above = Some(0.0);
        assert_eq!(value_tone(&above, 1.0), Tone::Bad);
        assert_eq!(value_tone(&above, 0.0), Tone::Good);
    }

    #[test]
    fn final_rows_have_first_and_last_and_at_most_ten() {
        let all: Vec<Row> = (0..100).map(row).collect();
        let kind = Kind {
            cadence: Cadence {
                every: 5,
                headline_change: None,
            },
            ..TIMING
        };
        let picked: Vec<u32> = final_rows(&kind, &all).iter().map(|r| r.iter).collect();
        assert_eq!(picked.len(), FINAL_ROWS);
        assert_eq!(picked[0], 0);
        assert_eq!(*picked.last().unwrap(), 99);
        assert!(picked.windows(2).all(|w| w[0] < w[1]));
        let few: Vec<Row> = (0..7).map(row).collect();
        let picked: Vec<u32> = final_rows(&kind, &few).iter().map(|r| r.iter).collect();
        assert_eq!(picked, [0, 5, 6], "first, every 5th, last");
        assert_eq!(final_rows(&kind, &[]).len(), 0);
    }

    #[test]
    fn final_rows_take_the_last_row_of_an_iteration() {
        let mut all: Vec<Row> = (0..4).map(row).collect();
        let mut last = row(3);
        last.values[0] = 99.0;
        all.push(last.clone());
        let picked = final_rows(&TIMING, &all);
        let iters: Vec<u32> = picked.iter().map(|r| r.iter).collect();
        assert_eq!(
            iters,
            [0, 3],
            "the first row and the last row of iteration 3, once"
        );
        assert_eq!(picked.last().copied(), Some(&last));
    }

    #[test]
    fn final_rows_take_a_headline_move() {
        // wns is the headline; iter 0..8 climbs by 1, then jumps by 20 at iter 3.
        let all: Vec<Row> = [0.0, 1.0, 2.0, 22.0, 23.0, 24.0, 25.0, 26.0]
            .iter()
            .zip(0u32..)
            .map(|(w, i)| Row {
                iter: i + 1,
                values: vec![*w, 0.0, 0.0],
            })
            .collect();
        let picked: Vec<u32> = final_rows(&TIMING, &all).iter().map(|r| r.iter).collect();
        assert_eq!(picked, [1, 4, 5, 8], "first, the jump, every 5th, last");
    }

    #[test]
    fn frame_height_is_a_third_between_8_and_24() {
        assert_eq!(frame_height(3, 60), 8, "at least 8");
        assert_eq!(frame_height(30, 90), 24, "at most 24");
        assert_eq!(frame_height(30, 45), 15, "at most a third of the screen");
        assert_eq!(frame_height(12, 60), 12, "the content when it fits");
        assert_eq!(frame_height(12, 10), 8, "8 wins on a small screen");
        assert_eq!(frame_height(0, 0), 8);
    }

    #[test]
    fn a_loop_keeps_only_the_newest_detail() {
        let mut l = LoopView::new(&TIMING);
        l.set_detail(1, vec!["x".into()], vec![1.0]);
        let labels = vec!["b".to_owned(), "a".to_owned()];
        l.set_detail(2, labels.clone(), vec![2.0, 3.0]);
        assert_eq!(
            l.detail,
            Some(LoopDetail {
                iter: 2,
                labels,
                values: vec![2.0, 3.0]
            })
        );
    }

    #[test]
    fn detail_labels_are_capped() {
        let mut l = LoopView::new(&TIMING);
        let many: Vec<String> = (0..40).map(|i| format!("{i}{}", "x".repeat(40))).collect();
        l.set_detail(0, many, Vec::new());
        let d = l.detail.unwrap();
        assert_eq!(d.labels.len(), MAX_FIELDS);
        assert!(d.labels.iter().all(|s| s.chars().count() == 32));
        assert_eq!(d.labels[1], format!("1{}", "x".repeat(31)));
        let mut l = LoopView::new(&TIMING);
        l.set_detail(0, Vec::new(), vec![1.0; 40]);
        assert_eq!(l.detail.unwrap().values.len(), MAX_FIELDS, "values too");
    }

    #[test]
    fn a_stop_reason_caps_an_unknown_code() {
        let r = StopReason::unknown(&"c".repeat(50));
        assert_eq!(r, StopReason::Unknown("c".repeat(32)));
    }

    #[test]
    fn a_stop_without_an_open_loop_is_ignored() {
        let mut loops = Loops::default();
        loops.stop(&TIMING, StopReason::Known(&STOPS[0]));
        assert_eq!(loops.all().len(), 0);
        loops.row(&TIMING, row(0), None);
        loops.stop(&TIMING, StopReason::Known(&STOPS[0]));
        loops.stop(&TIMING, StopReason::Known(&STOPS[0]));
        assert_eq!(loops.all().len(), 1, "the second stop has no open loop");
    }

    #[test]
    fn a_ramp_keeps_every_range() {
        let mut b = Buckets::default();
        for i in 0..1000u32 {
            b.push(i + 10, f64::from(i) * 2.0);
        }
        let p = b.points();
        assert!(p.len() <= CHART_BUCKETS && p.len() > 1);
        assert!(
            p.windows(2).all(|w| w[0].0 < w[1].0),
            "x strictly increases"
        );
        // The buckets are equal runs of `width` values, so bucket k holds the values
        // k*w .. (k+1)*w - 1 (the last may be shorter).
        let w = 1000u32.div_ceil(u32::try_from(p.len()).unwrap());
        for ((x, min, max), k) in p.iter().zip(0u32..) {
            let lo = k * w;
            let hi = ((k + 1) * w - 1).min(999);
            assert!(
                (min - f64::from(lo) * 2.0).abs() < 1e-9,
                "min of bucket {k}"
            );
            assert!(
                (max - f64::from(hi) * 2.0).abs() < 1e-9,
                "max of bucket {k}"
            );
            let mid = f64::from(lo + hi) / 2.0 + 10.0;
            assert!((x - mid).abs() < 1e-9, "x of {k}");
        }
    }

    #[test]
    fn inner_loop_owns_the_frame() {
        let mut loops = Loops::default();
        assert!(loops.frame().is_none());
        loops.row(&OUTER, row(0), None);
        loops.row(&TIMING, row(0), Some(4));
        loops.row(&TIMING, row(1), Some(4));
        assert_eq!(loops.frame().unwrap().kind.name, "test.timing");
        assert_eq!(loops.frame().unwrap().newest.len(), 2);
        loops.stop(&TIMING, StopReason::Known(&STOPS[0]));
        assert_eq!(
            loops.frame().unwrap().kind.name,
            "test.outer",
            "back to the outer"
        );
        loops.row(&TIMING, row(0), None);
        assert_eq!(loops.frame().unwrap().kind.name, "test.timing");
        assert_eq!(
            loops.frame().unwrap().newest.len(),
            1,
            "a new loop of the kind"
        );
        loops.stop(&TIMING, StopReason::Known(&STOPS[0]));
        loops.stop(&OUTER, StopReason::Known(&STOPS[0]));
        assert!(loops.frame().is_none());
        assert_eq!(loops.all().len(), 3);
        assert_eq!(loops.all()[0].stop, Some(StopReason::Known(&STOPS[0])));
    }

    #[test]
    fn a_bad_row_is_ignored_and_loops_are_bounded() {
        let mut loops = Loops::default();
        loops.row(
            &TIMING,
            Row {
                iter: 0,
                values: vec![1.0],
            },
            None,
        );
        assert_eq!(loops.all().len(), 0, "a row of the wrong length");
        let n = u32::try_from(MAX_LOOPS).unwrap() * 2;
        for i in 0..n {
            loops.row(&TIMING, row(i), None);
            loops.stop(&TIMING, StopReason::Known(&STOPS[0]));
        }
        assert_eq!(loops.all().len(), MAX_LOOPS);
        assert_eq!(
            loops.all().last().unwrap().first.as_ref().unwrap().iter,
            n - 1
        );
    }
}
