//! The `LEF58_SPACINGTABLE` property of a routing layer (LEF/DEF 5.8 of November 2024, pp. 827
//! to 849; 6.0 the same, as `LEF_CDN_SPACINGTABLE`): the `PARALLELRUNLENGTH`, `TWOWIDTHS` and
//! `DIRECTIONALSPANLENGTH` forms. The other forms (`JOGTOJOGSPACING`, `PARALLELSPANLENGTH`,
//! `INFLUENCE`) lose their statement with a note.

use crate::{
    ExactSpanLength, RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthRow,
    SpanLengthTable, SpanRowEol, TwoWidthsRow,
};

use super::super::super::{Reader, bad};
use super::super::{Cur, Event, Fail, Rules};
use super::sorted;
use crate::Span;

/// The context of the clauses of the property on a routing layer.
pub(super) const CTX: &str = "LEF58_SPACINGTABLE ROUTING";

/// The clauses that are dropped while their table is kept. Out of place they are a bad value,
/// because their note says that the table is kept.
const KEPT: &[&str] = &[
    "DIAGONAL",
    "FILLCONCAVECORNER",
    "EXCEPTJOGLENGTH",
    "EDGELENGTH",
    "INCLUDELSHAPE",
];

impl Reader<'_> {
    /// `SPACINGTABLE {PARALLELRUNLENGTH ... | TWOWIDTHS ... | DIRECTIONALSPANLENGTH ...} ;`.
    pub(super) fn p_routing_table(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        self.first58(c, CTX, "SPACINGTABLE")?;
        let table = if self.c_eat(c, "PARALLELRUNLENGTH") {
            self.p_run_length(c)?
        } else if self.c_eat(c, "TWOWIDTHS") {
            self.p_two_widths(c)?
        } else if self.c_eat(c, "DIRECTIONALSPANLENGTH") {
            self.p_span_length(c)?
        } else if c.done() {
            return Err(bad("`SPACINGTABLE` needs a table form", c.span).into());
        } else {
            return Err(self.stray_table(c));
        };
        r.routing_spacing_tables.push(table);
        Ok(())
    }

    fn stray_table(&self, c: &Cur<'_>) -> Fail {
        match self.c_peek(c) {
            Some(w) if KEPT.contains(&w) => {
                Fail::Bad(bad(format!("`{w}` does not fit here in `{CTX}`"), c.here()))
            }
            _ => self.stray58(c, CTX),
        }
    }

    fn end_table(&self, c: &Cur<'_>) -> Result<(), Fail> {
        if c.done() {
            Ok(())
        } else {
            Err(self.stray_table(c))
        }
    }

    /// A number that must not be negative: every value of these tables but a run length.
    fn c_len(&self, c: &mut Cur<'_>) -> Result<f64, Fail> {
        let at = c.here();
        let v = self.c_num(c)?;
        if v < 0.0 {
            return Err(bad("the value must not be negative", at).into());
        }
        Ok(v)
    }

    fn opt_len(&self, c: &mut Cur<'_>, kw: &str) -> Result<Option<f64>, Fail> {
        if self.c_eat(c, kw) {
            Ok(Some(self.c_len(c)?))
        } else {
            Ok(None)
        }
    }

    /// The numbers up to the next word, none negative.
    fn c_lens(&self, c: &mut Cur<'_>) -> Result<Vec<f64>, Fail> {
        let mut out = Vec::new();
        while self.c_at_num(c) {
            out.push(self.c_len(c)?);
        }
        Ok(out)
    }

    /// The run lengths of a column header: ascending, and negative values allowed.
    fn run_lengths(&self, c: &mut Cur<'_>) -> Result<Vec<f64>, Fail> {
        let at = c.here();
        let out = self.c_nums(c)?;
        if out.is_empty() {
            if !matches!(self.c_peek(c), None | Some("WIDTH" | "SPANLENGTH")) {
                return Err(self.stray_table(c));
            }
            return Err(bad("the table needs a run length", at).into());
        }
        if !sorted(out.iter().copied()) {
            return Err(bad("the run lengths must be ascending", at).into());
        }
        Ok(out)
    }

    /// The spacings of one row: one per column, not decreasing.
    fn spacing_row(&self, c: &mut Cur<'_>, columns: usize) -> Result<Vec<f64>, Fail> {
        let at = if c.done() { c.after() } else { c.here() };
        let row = self.c_lens(c)?;
        if row.len() != columns {
            // A word that no row can have is reported as itself.
            if row.len() < columns && !matches!(self.c_peek(c), None | Some("WIDTH" | "SPANLENGTH"))
            {
                return Err(self.stray_table(c));
            }
            return Err(bad(
                format!("a row has {} spacings for {columns} columns", row.len()),
                at,
            )
            .into());
        }
        if !sorted(row.iter().copied()) {
            return Err(bad("the spacings must not decrease along a row", at).into());
        }
        Ok(row)
    }

    /// The next value of an ascending column of row keys (widths or span lengths).
    fn row_key(&self, c: &mut Cur<'_>, prev: Option<f64>, what: &str) -> Result<f64, Fail> {
        let at = c.here();
        let v = self.c_len(c)?;
        if prev.is_some_and(|p| v < p) {
            return Err(bad(format!("the {what} must be ascending"), at).into());
        }
        Ok(v)
    }

    /// `[DIAGONAL] [WRONGDIRECTION] [SAMEMASK] [EXCEPTEOL eolWidth] {length}... {WIDTH width
    /// [EXCEPTWITHIN low high] {spacing}...}...` (p. 846).
    fn p_run_length(&self, c: &mut Cur<'_>) -> Result<RoutingSpacingTable, Fail> {
        // Only for a diagonal wire of a redistribution layer; without the clause the table
        // applies to every wire and is stricter.
        let at = c.here();
        if self.c_eat(c, "DIAGONAL") {
            Self::lose(c, CTX, "DIAGONAL", at)?;
        }
        let wrong_direction = self.c_eat(c, "WRONGDIRECTION");
        let same_mask = self.c_eat(c, "SAMEMASK");
        let except_eol = self.opt_len(c, "EXCEPTEOL")?;
        let lengths = self.run_lengths(c)?;
        let (mut widths, mut spacing, mut except_within) = (Vec::new(), Vec::new(), Vec::new());
        while self.c_eat(c, "WIDTH") {
            widths.push(self.row_key(c, widths.last().copied(), "widths")?);
            except_within.push(if self.c_eat(c, "EXCEPTWITHIN") {
                let at = c.here();
                let range = (self.c_len(c)?, self.c_len(c)?);
                if range.1 < range.0 {
                    return Err(bad("the `EXCEPTWITHIN` range is reversed", at).into());
                }
                Some(range)
            } else {
                None
            });
            // No order down a column: the lookup needs none, and the reference does not
            // clearly ask for one.
            spacing.extend(self.spacing_row(c, lengths.len())?);
        }
        if widths.is_empty() {
            if !c.done() {
                return Err(self.stray_table(c));
            }
            return Err(bad("`PARALLELRUNLENGTH` needs a `WIDTH` row", c.after()).into());
        }
        self.end_table(c)?;
        Ok(RoutingSpacingTable {
            wrong_direction,
            same_mask,
            except_eol,
            kind: RoutingTableKind::ParallelRunLength {
                lengths,
                widths,
                spacing,
                except_within,
            },
        })
    }

    /// `[WRONGDIRECTION] [SAMEMASK | MASK maskNum] [EXCEPTEOL eolWidth] [FILLCONCAVECORNER
    /// fillTriangle] {WIDTH width [PRL runLength] {spacing}...}...` (p. 844).
    fn p_two_widths(&self, c: &mut Cur<'_>) -> Result<RoutingSpacingTable, Fail> {
        let wrong_direction = self.c_eat(c, "WRONGDIRECTION");
        let same_mask = self.c_eat(c, "SAMEMASK");
        let mut mask = None;
        if !same_mask && self.c_eat(c, "MASK") {
            let at = c.here();
            let n = self.c_int(c)?;
            if n == 0 {
                return Err(bad("`MASK` takes a positive integer", at).into());
            }
            mask = Some(n);
        }
        let except_eol = self.opt_len(c, "EXCEPTEOL")?;
        // The reference fills concave corners before the minimum spacing check; without the
        // clause that metal is missing and the table is weaker.
        let at = c.here();
        if self.c_eat(c, "FILLCONCAVECORNER") {
            self.c_len(c)?;
            Self::lose(c, CTX, "FILLCONCAVECORNER", at)?;
        }
        let mut rows: Vec<TwoWidthsRow> = Vec::new();
        let mut run = None;
        let mut unordered = None;
        while self.c_eat(c, "WIDTH") {
            let width = self.row_key(c, rows.last().map(|r| r.width), "widths")?;
            let at = c.here();
            let prl = if self.c_eat(c, "PRL") {
                let v = self.c_num(c)?;
                if run.is_some_and(|p| v < p) {
                    return Err(bad("the run lengths must be ascending", at).into());
                }
                run = Some(v);
                Some(v)
            } else {
                None
            };
            let at = c.here();
            let spacing = self.c_lens(c)?;
            // The reference asks for spacings that do not decrease along a row nor down a
            // column. Its lookup (the last row and column whose width and run length are
            // exceeded) needs no such order, and tables in use break it: they are kept.
            if !sorted(spacing.iter().copied())
                || rows
                    .last()
                    .is_some_and(|a| spacing.iter().zip(&a.spacing).any(|(v, a)| v < a))
            {
                unordered.get_or_insert(at);
            }
            rows.push(TwoWidthsRow {
                width,
                prl,
                spacing,
            });
        }
        self.end_table(c)?;
        if rows.is_empty() {
            return Err(bad("`TWOWIDTHS` needs a `WIDTH` row", c.after()).into());
        }
        if rows.iter().any(|r| r.spacing.len() != rows.len()) {
            return Err(bad("`TWOWIDTHS` needs one spacing per row in every row", c.span).into());
        }
        if let Some(at) = unordered {
            c.events.push(Event::Unordered(CTX, "TWOWIDTHS", at));
        }
        Ok(RoutingSpacingTable {
            wrong_direction,
            same_mask,
            except_eol,
            kind: RoutingTableKind::TwoWidths { mask, rows },
        })
    }

    /// `[WRONGDIRECTION] [SAMEMASK] [EXCEPTJOGLENGTH length [EDGELENGTH] [INCLUDELSHAPE]]
    /// [EXCEPTEOL eolWidth] [EXACTSPANLENGTHSPACING spanLength1 TO spanLength2 [PRL prl]
    /// {exactSpacing}...]... PRL {prl}... {SPANLENGTH spanLength [EXACTSPACING s |
    /// SPACINGTOMINSPAN s] [EXACTSELFSPACING s] [NOEXCEPTEOL | EOLSPACING s]
    /// {spacing}...}...` (p. 835).
    fn p_span_length(&self, c: &mut Cur<'_>) -> Result<RoutingSpacingTable, Fail> {
        let wrong_direction = self.c_eat(c, "WRONGDIRECTION");
        let same_mask = self.c_eat(c, "SAMEMASK");
        // The excepted wrong direction jogs keep only the default spacing; without the clause
        // they need the spacing of the table, which is stricter.
        let at = c.here();
        if self.c_eat(c, "EXCEPTJOGLENGTH") {
            self.c_len(c)?;
            self.c_eat(c, "EDGELENGTH");
            self.c_eat(c, "INCLUDELSHAPE");
            Self::lose(c, CTX, "EXCEPTJOGLENGTH", at)?;
        }
        let except_eol = self.opt_len(c, "EXCEPTEOL")?;
        let mut exact_span_lengths = Vec::new();
        while self.c_eat(c, "EXACTSPANLENGTHSPACING") {
            let from = self.c_len(c)?;
            self.c_want(c, "TO")?;
            let to = self.c_len(c)?;
            // A `PRL` right after the two span lengths is that of this clause when the
            // statement has a later one, the header of the columns.
            let prl = if self.c_peek(c) == Some("PRL") && self.later_prl(c) {
                c.i += 1;
                Some(self.c_num(c)?)
            } else {
                None
            };
            let at = c.here();
            let spacing = self.c_lens(c)?;
            if spacing.is_empty() {
                return Err(bad("`EXACTSPANLENGTHSPACING` needs a spacing", at).into());
            }
            exact_span_lengths.push(ExactSpanLength {
                from,
                to,
                prl,
                spacing,
            });
        }
        if !matches!(self.c_peek(c), None | Some("PRL" | "SPANLENGTH")) {
            return Err(self.stray_table(c));
        }
        self.c_want(c, "PRL")?;
        let prl = self.run_lengths(c)?;
        let mut rows: Vec<SpanLengthRow> = Vec::new();
        while self.c_eat(c, "SPANLENGTH") {
            let span_length =
                self.row_key(c, rows.last().map(|r| r.span_length), "span lengths")?;
            let allowance = if self.c_eat(c, "EXACTSPACING") {
                Some(SpanAllowance::Exact(self.c_len(c)?))
            } else if self.c_eat(c, "SPACINGTOMINSPAN") {
                Some(SpanAllowance::ToMinSpan(self.c_len(c)?))
            } else {
                None
            };
            let exact_self = self.opt_len(c, "EXACTSELFSPACING")?;
            let eol = if self.c_eat(c, "NOEXCEPTEOL") {
                Some(SpanRowEol::NoExceptEol)
            } else {
                self.opt_len(c, "EOLSPACING")?.map(SpanRowEol::Spacing)
            };
            rows.push(SpanLengthRow {
                span_length,
                allowance,
                exact_self,
                eol,
                spacing: self.spacing_row(c, prl.len())?,
            });
        }
        if rows.is_empty() {
            if !c.done() {
                return Err(self.stray_table(c));
            }
            return Err(bad(
                "`DIRECTIONALSPANLENGTH` needs a `SPANLENGTH` row",
                c.after(),
            )
            .into());
        }
        self.end_table(c)?;
        Ok(RoutingSpacingTable {
            wrong_direction,
            same_mask,
            except_eol,
            kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
                exact_span_lengths,
                prl,
                rows,
            }),
        })
    }

    /// True when the statement has another `PRL` after the one at the cursor.
    fn later_prl(&self, c: &Cur<'_>) -> bool {
        c.toks
            .iter()
            .skip(c.i + 1)
            .any(|t| self.sc.bytes(*t) == b"PRL")
    }
}

impl Cur<'_> {
    /// The `;` of the statement, or its last byte: where a missing part is.
    fn after(&self) -> Span {
        let end = self.span.end;
        Span {
            start: end.saturating_sub(1),
            end,
        }
    }
}
