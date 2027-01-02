//! The reader of `OpenRCX` rules files.
//!
//! The format has no published reference; the reader accepts what `extRCModel::readRules_v1` and
//! the section readers of `OpenRCX` read (`extRCmodel.cpp`, see `data/rcx-inventory.tsv`). The
//! file is text; a line is words separated by white space. A file is a few top lines, then for
//! each density model, per metal, the sections `RESOVER`, `OVER`, `UNDER`, `DIAGUNDER` and
//! `OVERUNDER`:
//!
//! ```text
//! Metal 1 OVER
//! WIDTH Table 1 entries:  0.17
//!
//! Metal 1 OVER 0
//! DIST count 12 width 0.17
//! 0.17 8.61372e-05 9.44952e-06 0.0340853
//! END DIST
//! ```
//!
//! Lengths are um. The values per length are per nm in the file and are converted (see
//! [`Row`]). A row count or an entry count is a hint: the reader takes the rows and widths it
//! finds and allocates by what it has read, never by a count of the file.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::coverage::{Support, times};
use craft_api::diag::{Code, Diagnostic, Location};

use crate::codes::{
    RCX0101, RCX0102, RCX0103, RCX0104, RCX0105, RCX0106, RCX0107, RCX0108, RCX0109, RCX0110,
    RCX0120, RCX0121, RCX0122, RCX0123,
};
use crate::constructs::find;
use crate::model::{Context, Row, Rules, SectionCounts, Table};

/// The most errors the reader collects.
pub const MAX_ERRORS: usize = 100;

/// Cap and resistance values of the file are per nm; the model is per um.
const PER_UM: f64 = 1000.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    ResOver,
    Over,
    Under,
    DiagUnder,
    OverUnder,
}

impl Kind {
    fn word(self) -> &'static str {
        match self {
            Kind::ResOver => "RESOVER",
            Kind::Over => "OVER",
            Kind::Under => "UNDER",
            Kind::DiagUnder => "DIAGUNDER",
            Kind::OverUnder => "OVERUNDER",
        }
    }
}

struct Section {
    metal: u8,
    kind: Kind,
}

struct Block {
    /// `None` when the header had an error: the rows are read and dropped.
    target: Option<(u8, Context)>,
    start: u32,
    width: f64,
    rows: Vec<Row>,
    flagged_order: bool,
}

struct Reader<'a> {
    file: &'a str,
    errors: Vec<Diagnostic>,
    notes: Vec<(u32, Diagnostic)>,
    ignored: BTreeMap<(&'static str, &'static str), (u32, u64, &'static str)>,
    layer_count: Option<u8>,
    diag_model: bool,
    model: Option<u64>,
    skip: bool,
    sections: SectionCounts,
    tables: Vec<Table>,
    section: Option<Section>,
    sub: Option<(u8, Context)>,
    block: Option<Block>,
    seen: BTreeSet<(u8, Context, u64)>,
}

/// One line: its number and byte span.
#[derive(Clone, Copy)]
struct Line {
    no: u32,
    start: usize,
    end: usize,
}

fn sat(x: usize) -> u32 {
    u32::try_from(x).unwrap_or(u32::MAX)
}

fn number(tok: &str) -> Option<f64> {
    tok.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The name of a context for messages: `OVER 0`, `UNDER 4`, `OVER 1 UNDER 3`.
fn context_name(ctx: Context) -> String {
    match ctx {
        Context::ResOver => "RESOVER".to_owned(),
        Context::Over { below } => format!("OVER {below}"),
        Context::Under { above } => format!("UNDER {above}"),
        Context::DiagUnder { above } => format!("DIAGUNDER {above}"),
        Context::OverUnder { below, above } => format!("OVER {below} UNDER {above}"),
    }
}

impl Reader<'_> {
    fn diag(&self, code: Code, l: Line, msg: &str) -> Diagnostic {
        Diagnostic::new(code, format!("line {}: {msg}", l.no)).at(Location::Span {
            file: self.file.to_owned(),
            start: l.start as u64,
            end: l.end as u64,
        })
    }

    fn err(&mut self, code: Code, l: Line, msg: &str) {
        let d = self.diag(code, l, msg);
        self.errors.push(d);
    }

    fn note(&mut self, code: Code, l: Line, msg: &str) {
        let d = self.diag(code, l, msg);
        self.notes.push((l.no, d));
    }

    /// Skips a construct the table marks as ignored, counting it for one note per construct.
    fn skip(&mut self, c: &'static craft_api::coverage::Construct, l: Line) {
        let e = self
            .ignored
            .entry((c.context, c.name))
            .or_insert((l.no, 0, c.note));
        e.1 += 1;
    }

    /// A keyword that no explicit branch handles: the table decides.
    fn other(&mut self, context: &str, kw: &str, l: Line) {
        match find(context, kw) {
            Some(c) if c.support == Support::Ignored => self.skip(c, l),
            Some(c) => self.err(RCX0105, l, &format!("{}: {}", c.name, c.note)),
            None => self.err(RCX0102, l, &format!("unknown keyword `{kw}`")),
        }
    }

    fn close_block(&mut self, l: Line, closed: bool) {
        let Some(b) = self.block.take() else { return };
        if !closed {
            self.err(
                RCX0107,
                Line { no: b.start, ..l },
                "a DIST block has no END DIST",
            );
            return;
        }
        let Some((metal, ctx)) = b.target else { return };
        if b.rows.is_empty() {
            self.note(
                RCX0121,
                l,
                &format!(
                    "the table of metal {metal} {} has no rows",
                    context_name(ctx)
                ),
            );
        }
        if !self.skip && !self.seen.insert((metal, ctx, (b.width + 0.0).to_bits())) {
            self.note(
                RCX0123,
                l,
                &format!(
                    "the table of metal {metal} {} of width {} repeats an earlier one; the lookup uses the first",
                    context_name(ctx),
                    b.width
                ),
            );
        }
        if !self.skip {
            self.tables.push(Table {
                metal,
                context: ctx,
                width_um: b.width,
                rows: b.rows,
            });
        }
    }

    /// A metal or layer number: `min` to 255.
    fn layer(&mut self, tok: &str, min: u8, l: Line, what: &str) -> Option<u8> {
        let Ok(v) = tok.parse::<u64>() else {
            self.err(RCX0103, l, &format!("{what} `{tok}` is not an integer"));
            return None;
        };
        match u8::try_from(v) {
            Ok(v) if v >= min => Some(v),
            _ => {
                self.err(RCX0106, l, &format!("{what} {v} is not from {min} to 255"));
                None
            }
        }
    }

    fn metal_header(&mut self, t: &[&str], l: Line) {
        if t.len() < 3 {
            self.err(
                RCX0103,
                l,
                "a Metal header needs a number and a section name",
            );
            return;
        }
        let kind = match t[2] {
            "RESOVER" => Kind::ResOver,
            "OVER" => Kind::Over,
            "UNDER" => Kind::Under,
            "DIAGUNDER" => Kind::DiagUnder,
            "OVERUNDER" => Kind::OverUnder,
            other => {
                self.err(
                    RCX0102,
                    l,
                    &format!("unknown section `Metal {} {other}`", t[1]),
                );
                return;
            }
        };
        let metal = self.layer(t[1], 1, l, "metal");
        if !self.skip {
            match kind {
                Kind::ResOver => self.sections.res_over += 1,
                Kind::Over => self.sections.over += 1,
                Kind::Under => self.sections.under += 1,
                Kind::DiagUnder => self.sections.diag_under += 1,
                Kind::OverUnder => self.sections.over_under += 1,
            }
        }
        let Some(metal) = metal else {
            self.section = None;
            self.sub = None;
            return;
        };
        if self.model.is_none() {
            self.err(RCX0104, l, "a section outside a `DensityModel`");
            return;
        }
        if t.len() == 3 {
            self.section = Some(Section { metal, kind });
            self.sub = None;
            return;
        }
        // A sub-table header: the section header of its kind comes first.
        let ctx = self.sub_context(kind, t, l);
        let open = self
            .section
            .as_ref()
            .is_some_and(|s| s.metal == metal && s.kind == sub_section(kind, t));
        if ctx.is_some() && !open {
            self.err(
                RCX0104,
                l,
                &format!(
                    "`{}` has no `Metal {metal} {}` header before it",
                    t.join(" "),
                    sub_section(kind, t).word()
                ),
            );
        }
        self.sub = ctx.filter(|_| open).map(|c| (metal, c));
    }

    fn sub_context(&mut self, kind: Kind, t: &[&str], l: Line) -> Option<Context> {
        match (kind, t.len()) {
            (Kind::OverUnder, _) => {
                self.err(
                    RCX0103,
                    l,
                    "`OVERUNDER` has no layer number; use `OVER a UNDER b`",
                );
                None
            }
            (Kind::Over, 6) if t[4] == "UNDER" => {
                let below = self.layer(t[3], 0, l, "layer below")?;
                let above = self.layer(t[5], 1, l, "layer above")?;
                Some(Context::OverUnder { below, above })
            }
            (_, 4) => match kind {
                Kind::ResOver => {
                    self.layer(t[3], 0, l, "layer")?;
                    Some(Context::ResOver)
                }
                Kind::Over => Some(Context::Over {
                    below: self.layer(t[3], 0, l, "layer below")?,
                }),
                Kind::Under => Some(Context::Under {
                    above: self.layer(t[3], 1, l, "layer above")?,
                }),
                Kind::DiagUnder => Some(Context::DiagUnder {
                    above: self.layer(t[3], 1, l, "layer above")?,
                }),
                Kind::OverUnder => None,
            },
            _ => {
                self.err(
                    RCX0103,
                    l,
                    "a sub-table header is `Metal m <kind> k` or `Metal m OVER a UNDER b`",
                );
                None
            }
        }
    }

    fn width_line(&mut self, t: &[&str], l: Line) {
        let Some(s) = self.section.as_ref().map(|s| (s.metal, s.kind)) else {
            self.err(RCX0104, l, "a WIDTH line without a Metal section header");
            return;
        };
        if t.len() < 4 || t[1] != "Table" || t[3] != "entries:" || t[2].parse::<u64>().is_err() {
            self.err(RCX0103, l, "expected `WIDTH Table <n> entries: <widths>`");
            return;
        }
        let mut n = 0usize;
        for w in &t[4..] {
            if number(w).is_none() {
                self.err(RCX0103, l, &format!("width `{w}` is not a finite number"));
                return;
            }
            n += 1;
        }
        if n == 0 {
            self.note(
                RCX0121,
                l,
                &format!("the section of metal {} {} has no widths", s.0, s.1.word()),
            );
        }
    }

    fn dist_header(&mut self, t: &[&str], l: Line) {
        let target = self.sub;
        if target.is_none() {
            self.err(RCX0104, l, "a DIST block without a table header before it");
        }
        let mut ok = target.is_some();
        let mut width = 0.0;
        if t.len() < 5 || t[1] != "count" || t[3] != "width" {
            self.err(RCX0103, l, "expected `DIST count <n> width <w>`");
            ok = false;
        } else if t[2].parse::<u64>().is_err() {
            self.err(
                RCX0103,
                l,
                &format!("row count `{}` is not an integer", t[2]),
            );
            ok = false;
        } else if let Some(w) = number(t[4]) {
            width = w;
            if t.len() > 5 {
                if t[5] == "diag_width" {
                    self.other("DIST", "DIST diag_width", l);
                } else {
                    self.err(
                        RCX0103,
                        l,
                        &format!("unexpected `{}` after the width", t[5]),
                    );
                }
                ok = false;
            }
        } else {
            self.err(
                RCX0103,
                l,
                &format!("width `{}` is not a finite number", t[4]),
            );
            ok = false;
        }
        self.block = Some(Block {
            target: if ok { target } else { None },
            start: l.no,
            width,
            rows: Vec::new(),
            flagged_order: false,
        });
    }

    fn row(&mut self, t: &[&str], l: Line) {
        let vals: Vec<Option<f64>> = t.iter().map(|x| number(x)).collect();
        let (Some(blk), [Some(c0), Some(c1), Some(c2), Some(c3)]) =
            (self.block.as_ref(), vals.as_slice())
        else {
            self.err(RCX0103, l, "a row is four finite numbers");
            return;
        };
        let res_over = matches!(blk.target, Some((_, Context::ResOver)));
        // `RESOVER` rows are `width1 width2 fringe res`; the others `dist coupling fringe res`.
        let row = if res_over {
            Row {
                dist_um: *c1,
                coupling: *c0,
                fringe: *c2 * PER_UM,
                res: *c3,
            }
        } else {
            Row {
                dist_um: *c0,
                coupling: *c1 * PER_UM,
                fringe: *c2 * PER_UM,
                res: *c3,
            }
        };
        let out_of_order = !res_over
            && !blk.flagged_order
            && blk.rows.last().is_some_and(|p| row.dist_um < p.dist_um);
        if out_of_order {
            self.err(
                RCX0108,
                l,
                "the spacing is smaller than the one of the row before",
            );
        }
        if let Some(blk) = self.block.as_mut() {
            blk.flagged_order |= out_of_order;
            if blk.target.is_some() {
                blk.rows.push(row);
            }
        }
    }

    fn line(&mut self, t: &[&str], l: Line) {
        if self.block.is_some() {
            let first = t[0].as_bytes().first().copied().unwrap_or(b' ');
            if first.is_ascii_digit() || matches!(first, b'-' | b'+' | b'.') {
                self.row(t, l);
                return;
            }
            if t[0] == "END" && t.get(1) == Some(&"DIST") {
                self.close_block(l, true);
                return;
            }
            self.close_block(l, false);
        }
        match t[0] {
            "DIAGMODEL" => match t.get(1) {
                Some(&"ON") => self.diag_model = true,
                Some(&"TRUE") => self.other("top", "DIAGMODEL TRUE", l),
                _ => self.err(RCX0103, l, "DIAGMODEL is followed by ON or TRUE"),
            },
            "LayerCount" => match t.get(1) {
                _ if self.layer_count.is_some() => {
                    self.err(RCX0110, l, "LayerCount is given twice");
                }
                Some(v) => self.layer_count = self.layer(v, 1, l, "layer count"),
                None => self.err(RCX0103, l, "LayerCount needs a number"),
            },
            "DensityModel" => match t.get(1).and_then(|v| v.parse::<u64>().ok()) {
                Some(m) => {
                    self.model = Some(m);
                    self.skip = m != 0;
                    self.section = None;
                    self.sub = None;
                    if self.skip {
                        self.note(
                            RCX0122,
                            l,
                            &format!("the tables of density model {m} are skipped"),
                        );
                    }
                }
                None => self.err(RCX0103, l, "DensityModel needs an integer"),
            },
            "END" => match t.get(1) {
                Some(&"DensityModel") if self.model.is_some() => {
                    self.model = None;
                    self.skip = false;
                    self.section = None;
                    self.sub = None;
                }
                Some(&"DensityModel") => self.err(RCX0104, l, "END DensityModel closes no model"),
                Some(&"DIST") => self.err(RCX0104, l, "END DIST closes no DIST block"),
                _ => self.err(RCX0103, l, "END is followed by DIST or DensityModel"),
            },
            "Metal" => self.metal_header(t, l),
            "WIDTH" => self.width_line(t, l),
            "DIST" => self.dist_header(t, l),
            "DIAG_WIDTH" | "DIAG_DIST" => self.other("Metal", t[0], l),
            kw => self.other("top", kw, l),
        }
    }
}

/// The section kind a sub-table header belongs to.
fn sub_section(kind: Kind, t: &[&str]) -> Kind {
    if kind == Kind::Over && t.len() == 6 {
        Kind::OverUnder
    } else {
        kind
    }
}

/// Reads an `OpenRCX` rules file into [`Rules`] in um, fF and kOhm.
///
/// The notes (`RCX0120` to `RCX0122`) are returned with the result, in the order of their line.
/// Only the tables of density model 0 are kept.
///
/// # Errors
///
/// The diagnostics of the file, in the order of their line, when it has any error. Reading
/// stops after [`MAX_ERRORS`] errors.
pub fn read(data: &[u8], file: &str) -> Result<(Rules, Vec<Diagnostic>), Vec<Diagnostic>> {
    craft_format::check_len(data, file).map_err(|d| vec![d])?;
    let text = match std::str::from_utf8(data) {
        Ok(t) => t,
        Err(e) => {
            let at = e.valid_up_to();
            let no = sat(data[..at].split(|&b| b == b'\n').count());
            let d = Diagnostic::new(RCX0101, format!("line {no}: the text is not valid UTF-8")).at(
                Location::Span {
                    file: file.to_owned(),
                    start: at as u64,
                    end: at as u64 + 1,
                },
            );
            return Err(vec![d]);
        }
    };
    let mut r = Reader {
        file,
        errors: Vec::new(),
        notes: Vec::new(),
        ignored: BTreeMap::new(),
        layer_count: None,
        diag_model: false,
        model: None,
        skip: false,
        sections: SectionCounts::default(),
        tables: Vec::new(),
        section: None,
        sub: None,
        block: None,
        seen: BTreeSet::new(),
    };
    let mut offset = 0usize;
    let mut last = Line {
        no: 1,
        start: 0,
        end: 0,
    };
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let start = offset;
        offset += raw.len();
        let body = raw.trim_end_matches(['\n', '\r']);
        let l = Line {
            no: sat(i + 1),
            start,
            end: start + body.len(),
        };
        last = l;
        if r.errors.len() >= MAX_ERRORS {
            r.err(RCX0109, l, &format!("stopped after {MAX_ERRORS} errors"));
            return Err(r.errors);
        }
        let t: Vec<&str> = body.split_whitespace().collect();
        if t.is_empty() {
            continue;
        }
        r.line(&t, l);
    }
    r.close_block(last, false);
    if r.layer_count.is_none() && !r.errors.iter().any(|d| d.code() == RCX0110) {
        let d = r.diag(
            RCX0110,
            Line {
                no: 1,
                start: 0,
                end: 0,
            },
            "the file has no LayerCount",
        );
        r.errors.insert(0, d);
    }
    if !r.errors.is_empty() {
        return Err(r.errors);
    }
    let skipped: Vec<(u32, String)> = r
        .ignored
        .iter()
        .map(|(&(_, name), &(first, n, why))| {
            (first, format!("`{name}` skipped, {}: {why}", times(n)))
        })
        .collect();
    let mut notes = std::mem::take(&mut r.notes);
    for (first, msg) in skipped {
        let l = Line {
            no: first,
            start: 0,
            end: 0,
        };
        let d = r.diag(RCX0120, l, &msg);
        notes.push((first, d));
    }
    notes.sort_by_key(|(line, _)| *line);
    let rules = Rules::from_tables(
        r.layer_count.unwrap_or(0),
        r.diag_model,
        r.sections,
        r.tables,
    );
    Ok((rules, notes.into_iter().map(|(_, d)| d).collect()))
}
