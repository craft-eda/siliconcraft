//! The routing rules of a layer, vias and via rules: the statements of the LEF reader that
//! hold routing data (LEF/DEF 6.0 p88, Via; p99, Via Rule; p101, Via Rule Generate; p108,
//! Layer (Cut); p332, Layer (Routing); LEF/DEF 5.8 p318, Layer (Routing)).

use crate::{
    CutSpacing, Enclosure, EnclosureSide, LayerRules, MinEnclosedArea, MinSize, MinStep,
    MinStepKind, MinimumCut, ParallelEdge, RangeThen, Spacing, SpacingRule, SpacingTable,
    TwoWidthsRow,
};

use super::{Bad, Frame, Reader, bad, clip};
use crate::codes::{LEF0003, LEF0004};
use crate::constructs;
use crate::model::{Via, ViaGen, ViaLayer, ViaPolygon, ViaRect, ViaRule, ViaRuleLayer};
use crate::scan::Tok;
use crate::{Span, num};

/// The layer statements that hold a routing rule. Their clauses may be table words (`WIDTH`,
/// `AREA`, ...), so their tokens are collected up to `;` without the missing `;` check.
pub(super) const RULES: &[&str] = &[
    "SPACING",
    "SPACINGTABLE",
    "AREA",
    "MINWIDTH",
    "MAXWIDTH",
    "MINSTEP",
    "MINENCLOSEDAREA",
    "ENCLOSURE",
    "MANUFACTURINGGRID",
    "MAXIMUMDENSITY",
    "MINIMUMDENSITY",
    "DENSITYCHECKWINDOW",
    "DENSITYCHECKSTEP",
    "MINSIZE",
    "MINIMUMCUT",
    "THICKNESS",
];

/// True when the statement `kw` of `ctx` is a layer rule.
pub(super) fn rule_stmt(ctx: &str, kw: &str) -> bool {
    ctx == "LAYER" && RULES.contains(&kw)
}

/// Why a rule statement was not stored.
enum Fail {
    /// A bad value (`LEF0005`).
    Bad(Bad),
    /// A clause the construct table does not know: context, name and span (`LEF0004`).
    Unknown(&'static str, String, Span),
    /// A clause the construct table ignores, so the rule is lost: context, the row and the
    /// span (`LEF0003`).
    Lost(&'static str, &'static crate::coverage::Construct, Span),
    /// A clause the construct table rejects: context, name and span (`LEF0002`).
    Rejected(&'static str, &'static str, Span),
    /// A cut class or a layer that is not defined yet; the message says which. The rule is read
    /// again at the end of the file, and the message is the error then.
    Unresolved(String, Span),
}

/// A `LEF58_*` rule that waited for a class or a layer defined later in the file.
pub(super) struct Later {
    /// The index of its layer in `Lef::layers`.
    layer: usize,
    /// The property name without its prefix.
    base: &'static str,
    stmt: Vec<Tok>,
    span: Span,
}

impl From<Bad> for Fail {
    fn from(b: Bad) -> Self {
        Fail::Bad(b)
    }
}

/// A note that a rule gives and keeps its place in the library: a clause that is lost while the
/// rule is kept, or a value that the reference defines as a default.
enum Event {
    /// A clause that the library does not store: context, the row of the construct table and
    /// the span (`LEF0003`).
    Lost(&'static str, &'static crate::coverage::Construct, Span),
    /// A clause that takes the default of the reference: context, name, span and the message
    /// (`LEF0015`).
    Default(&'static str, &'static str, Span, String),
    /// A table kept as written although its spacings decrease: context, form and span
    /// (`LEF0017`).
    Unordered(&'static str, &'static str, Span),
}

/// A cursor over the tokens of one statement.
struct Cur<'t> {
    toks: &'t [Tok],
    i: usize,
    span: Span,
    /// The notes of the statement, reported when the rule is stored.
    events: Vec<Event>,
}

impl<'t> Cur<'t> {
    fn new(toks: &'t [Tok], span: Span) -> Self {
        Self {
            toks,
            i: 0,
            span,
            events: Vec::new(),
        }
    }

    fn done(&self) -> bool {
        self.i >= self.toks.len()
    }

    fn here(&self) -> Span {
        self.toks.get(self.i).map_or(self.span, |t| t.span())
    }
}

type Rules = LayerRules;

/// Sets one value of a generated via.
type SetGen = Box<dyn FnOnce(&mut ViaGen)>;

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;

#[path = "lef58.rs"]
mod lef58;

#[path = "antenna.rs"]
mod antenna;

impl Reader<'_> {
    /// The next token as text, without moving.
    fn c_peek(&self, c: &Cur<'_>) -> Option<&str> {
        c.toks
            .get(c.i)
            .and_then(|t| std::str::from_utf8(self.sc.bytes(*t)).ok())
    }

    /// Moves past the word `w` when it is next.
    fn c_eat(&self, c: &mut Cur<'_>, w: &str) -> bool {
        let hit = self.c_peek(c) == Some(w);
        if hit {
            c.i += 1;
        }
        hit
    }

    /// The word `w`, which must come next.
    fn c_want(&self, c: &mut Cur<'_>, w: &str) -> Result<(), Bad> {
        if self.c_eat(c, w) {
            Ok(())
        } else {
            Err(bad(format!("expected `{w}`"), c.here()))
        }
    }

    /// True when the next token is a number.
    fn c_at_num(&self, c: &Cur<'_>) -> bool {
        self.c_peek(c).is_some_and(|w| num::parse_f64(w).is_some())
    }

    fn c_num(&self, c: &mut Cur<'_>) -> Result<f64, Bad> {
        let t = *c
            .toks
            .get(c.i)
            .ok_or_else(|| bad("expected a number", c.span))?;
        c.i += 1;
        self.float(t)
    }

    fn c_int(&self, c: &mut Cur<'_>) -> Result<u32, Bad> {
        let t = *c
            .toks
            .get(c.i)
            .ok_or_else(|| bad("expected an integer", c.span))?;
        c.i += 1;
        let s = self.text(t)?;
        match s.parse::<u32>() {
            Ok(v) if s.bytes().all(|b| b.is_ascii_digit()) => Ok(v),
            _ => Err(bad(
                format!("`{}` is not a non-negative integer", clip(s)),
                t.span(),
            )),
        }
    }

    fn c_word(&self, c: &mut Cur<'_>) -> Result<String, Bad> {
        let t = *c
            .toks
            .get(c.i)
            .ok_or_else(|| bad("expected a name", c.span))?;
        c.i += 1;
        Ok(self.text(t)?.to_owned())
    }

    /// Numbers up to the next token that is not one.
    fn c_nums(&self, c: &mut Cur<'_>) -> Result<Vec<f64>, Bad> {
        let mut out = Vec::new();
        while self.c_at_num(c) {
            out.push(self.c_num(c)?);
        }
        Ok(out)
    }

    /// No token is left.
    fn c_end(&self, c: &Cur<'_>, kw: &str) -> Result<(), Bad> {
        if c.done() {
            return Ok(());
        }
        let w = self.c_peek(c).unwrap_or("?");
        Err(bad(format!("unexpected `{}` in `{kw}`", clip(w)), c.here()))
    }

    /// A clause word that does not fit: a bad value when the table knows it in `ctx` or it
    /// is a number, else an unknown construct.
    fn c_stray(&self, c: &Cur<'_>, ctx: &'static str, kw: &str) -> Fail {
        let w = self.c_peek(c).unwrap_or("?").to_owned();
        match constructs::find(ctx, &w) {
            Some(row) if row.support == crate::coverage::Support::Ignored => {
                return Fail::Lost(ctx, row, c.here());
            }
            Some(row) if row.support == crate::coverage::Support::Error => {
                return Fail::Rejected(ctx, row.name, c.here());
            }
            _ => {}
        }
        if constructs::find(ctx, &w).is_some() || num::parse_f64(&w).is_some() {
            Fail::Bad(bad(
                format!("`{}` does not fit here in `{kw}`", clip(&w)),
                c.here(),
            ))
        } else {
            Fail::Unknown(ctx, clip(&w), c.here())
        }
    }

    /// A layer rule statement. An unknown clause gives `LEF0004` and drops the statement.
    pub(super) fn layer_rule(
        &mut self,
        kw: &str,
        is_cut: bool,
        args: &[Tok],
        span: Span,
    ) -> Result<(), Bad> {
        let mut rules = match self.stack.last_mut() {
            Some(Frame::Layer(l)) => std::mem::take(&mut l.rules),
            _ => return Ok(()),
        };
        let res = self.parse_rule(&mut rules, kw, is_cut, args, span);
        if let Some(Frame::Layer(l)) = self.stack.last_mut() {
            l.rules = rules;
        }
        self.settle(res)
    }

    /// Reports a failed rule statement: a bad value is returned, the other failures are
    /// recorded here.
    fn settle(&mut self, res: Result<(), Fail>) -> Result<(), Bad> {
        match res {
            Ok(()) => Ok(()),
            Err(Fail::Bad(b)) => Err(b),
            Err(Fail::Unknown(ctx, name, at)) => {
                self.tally.unknown(LEF0004, ctx, &name, at);
                Ok(())
            }
            Err(Fail::Lost(ctx, row, at)) => {
                self.tally.ignored(LEF0003, ctx, row.name, at, row.note);
                Ok(())
            }
            Err(Fail::Rejected(ctx, name, at)) => {
                self.not_supported(ctx, name, at);
                Ok(())
            }
            Err(Fail::Unresolved(msg, at)) => Err(bad(msg, at)),
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per layer rule statement")]
    fn parse_rule(
        &self,
        r: &mut Rules,
        kw: &str,
        is_cut: bool,
        args: &[Tok],
        span: Span,
    ) -> Result<(), Fail> {
        let c = &mut Cur::new(args, span);
        let one = |this: &Self, c: &mut Cur<'_>| -> Result<f64, Bad> {
            let v = this.c_num(c)?;
            this.c_end(c, kw)?;
            Ok(v)
        };
        match kw {
            "AREA" => r.area_um2 = Some(one(self, c)?),
            "THICKNESS" => {
                let v = self.c_area(c)?;
                self.c_end(c, kw)?;
                r.thickness_um = Some(v);
            }
            "MINWIDTH" => r.min_width = Some(one(self, c)?),
            "MAXWIDTH" => r.max_width = Some(one(self, c)?),
            "MANUFACTURINGGRID" => r.grid = Some(one(self, c)?),
            "MAXIMUMDENSITY" => r.max_density_pct = Some(one(self, c)?),
            "MINIMUMDENSITY" => r.min_density_pct = Some(one(self, c)?),
            "DENSITYCHECKSTEP" => r.density_step = Some(one(self, c)?),
            "MINSIZE" => {
                let at = c.here();
                let v = self.c_nums(c)?;
                self.c_end(c, kw)?;
                if v.is_empty() || v.len() % 2 != 0 {
                    return Err(bad("`MINSIZE` needs pairs of a width and a length", at).into());
                }
                r.min_size.extend(v.chunks(2).map(|p| MinSize {
                    width: p[0],
                    length: p[1],
                }));
            }
            "MINIMUMCUT" => {
                let at = c.here();
                let cuts = self.c_int(c)?;
                if cuts == 0 {
                    return Err(bad("`MINIMUMCUT` needs a positive number of cuts", at).into());
                }
                self.c_want(c, "WIDTH")?;
                let width = self.c_num(c)?;
                let within = if self.c_eat(c, "WITHIN") {
                    Some(self.c_num(c)?)
                } else {
                    None
                };
                let from = if self.c_eat(c, "FROMABOVE") {
                    Some(EnclosureSide::Above)
                } else if self.c_eat(c, "FROMBELOW") {
                    Some(EnclosureSide::Below)
                } else {
                    None
                };
                let length = if self.c_eat(c, "LENGTH") {
                    let l = self.c_num(c)?;
                    self.c_want(c, "WITHIN")?;
                    Some((l, self.c_num(c)?))
                } else {
                    None
                };
                if !c.done() {
                    return Err(self.c_stray(c, "LAYER MINIMUMCUT", kw));
                }
                r.minimum_cut.push(MinimumCut {
                    cuts,
                    width,
                    within,
                    from,
                    length,
                });
            }
            "DENSITYCHECKWINDOW" => {
                let a = self.c_num(c)?;
                let b = self.c_num(c)?;
                self.c_end(c, kw)?;
                r.density_window = Some((a, b));
            }
            "MINENCLOSEDAREA" => {
                let area_um2 = self.c_num(c)?;
                let width = if self.c_eat(c, "WIDTH") {
                    Some(self.c_num(c)?)
                } else {
                    None
                };
                self.c_end(c, kw)?;
                r.min_enclosed_area
                    .push(MinEnclosedArea { area_um2, width });
            }
            "MINSTEP" => {
                let mut m = MinStep {
                    length: self.c_num(c)?,
                    kind: None,
                    length_sum: None,
                    max_edges: None,
                };
                if self.c_eat(c, "MAXEDGES") {
                    m.max_edges = Some(self.c_int(c)?);
                } else {
                    m.kind = match self.c_peek(c) {
                        Some("INSIDECORNER") => Some(MinStepKind::InsideCorner),
                        Some("OUTSIDECORNER") => Some(MinStepKind::OutsideCorner),
                        Some("STEP") => Some(MinStepKind::Step),
                        _ => None,
                    };
                    if m.kind.is_some() {
                        c.i += 1;
                    }
                    if self.c_eat(c, "LENGTHSUM") {
                        m.length_sum = Some(self.c_num(c)?);
                    }
                }
                self.c_end(c, kw)?;
                r.min_step.push(m);
            }
            "ENCLOSURE" => {
                if !is_cut {
                    return Err(bad("`ENCLOSURE` is only valid on a `CUT` layer", span).into());
                }
                let side = if self.c_eat(c, "ABOVE") {
                    Some(EnclosureSide::Above)
                } else if self.c_eat(c, "BELOW") {
                    Some(EnclosureSide::Below)
                } else {
                    None
                };
                let overhang1 = self.c_num(c)?;
                let overhang2 = self.c_num(c)?;
                let mut e = Enclosure {
                    side,
                    overhang1,
                    overhang2,
                    width: None,
                    except_extra_cut: None,
                    length: None,
                };
                if self.c_eat(c, "WIDTH") {
                    e.width = Some(self.c_num(c)?);
                    if self.c_eat(c, "EXCEPTEXTRACUT") {
                        e.except_extra_cut = Some(self.c_num(c)?);
                    }
                } else if self.c_eat(c, "LENGTH") {
                    e.length = Some(self.c_num(c)?);
                }
                self.c_end(c, kw)?;
                r.enclosure.push(e);
            }
            "SPACING" => {
                let min = self.c_num(c)?;
                let rule = if is_cut {
                    self.cut_spacing(c)?
                } else {
                    self.routing_spacing(c)?
                };
                if !c.done() {
                    return Err(self.c_stray(c, "LAYER SPACING", kw));
                }
                r.spacing.push(Spacing { min, rule });
            }
            _ => {
                let t = self.spacing_table(c)?;
                if matches!(t, SpacingTable::Orthogonal { .. }) && !is_cut {
                    return Err(bad(
                        "`SPACINGTABLE ORTHOGONAL` is only valid on a `CUT` layer",
                        span,
                    )
                    .into());
                }
                r.spacing_tables.push(t);
            }
        }
        Ok(())
    }

    fn routing_spacing(&self, c: &mut Cur<'_>) -> Result<SpacingRule, Fail> {
        let range = |this: &Self, c: &mut Cur<'_>| -> Result<(f64, f64), Bad> {
            Ok((this.c_num(c)?, this.c_num(c)?))
        };
        let Some(w) = self.c_peek(c) else {
            return Ok(SpacingRule::Plain);
        };
        let rule = match w {
            "RANGE" => {
                c.i += 1;
                let (lo, hi) = range(self, c)?;
                let then = if self.c_eat(c, "USELENGTHTHRESHOLD") {
                    RangeThen::UseLengthThreshold
                } else if self.c_eat(c, "INFLUENCE") {
                    let value = self.c_num(c)?;
                    let stub = if self.c_eat(c, "RANGE") {
                        Some(range(self, c)?)
                    } else {
                        None
                    };
                    RangeThen::Influence { value, stub }
                } else if self.c_eat(c, "RANGE") {
                    let (a, b) = range(self, c)?;
                    RangeThen::Range(a, b)
                } else {
                    RangeThen::None
                };
                SpacingRule::Range { lo, hi, then }
            }
            "LENGTHTHRESHOLD" => {
                c.i += 1;
                let max_length = self.c_num(c)?;
                let range = if self.c_eat(c, "RANGE") {
                    Some(range(self, c)?)
                } else {
                    None
                };
                SpacingRule::LengthThreshold { max_length, range }
            }
            "ENDOFLINE" => {
                c.i += 1;
                let width = self.c_num(c)?;
                self.c_want(c, "WITHIN")?;
                let within = self.c_num(c)?;
                let parallel = if self.c_eat(c, "PARALLELEDGE") {
                    let space = self.c_num(c)?;
                    self.c_want(c, "WITHIN")?;
                    let within = self.c_num(c)?;
                    let two_edges = self.c_eat(c, "TWOEDGES");
                    Some(ParallelEdge {
                        space,
                        within,
                        two_edges,
                    })
                } else {
                    None
                };
                SpacingRule::EndOfLine {
                    width,
                    within,
                    parallel,
                }
            }
            "SAMENET" => {
                c.i += 1;
                SpacingRule::SameNet {
                    pg_only: self.c_eat(c, "PGONLY"),
                }
            }
            "NOTCHLENGTH" => {
                c.i += 1;
                SpacingRule::NotchLength(self.c_num(c)?)
            }
            "ENDOFNOTCHWIDTH" => {
                c.i += 1;
                let width = self.c_num(c)?;
                self.c_want(c, "NOTCHSPACING")?;
                let spacing = self.c_num(c)?;
                self.c_want(c, "NOTCHLENGTH")?;
                let length = self.c_num(c)?;
                SpacingRule::EndOfNotch {
                    width,
                    spacing,
                    length,
                }
            }
            _ => return Err(self.c_stray(c, "LAYER SPACING", "SPACING")),
        };
        Ok(rule)
    }

    fn cut_spacing(&self, c: &mut Cur<'_>) -> Result<SpacingRule, Fail> {
        let center_to_center = self.c_eat(c, "CENTERTOCENTER");
        let same_net = self.c_eat(c, "SAMENET");
        let kind = match self.c_peek(c) {
            None => CutSpacing::Plain,
            Some("LAYER") => {
                c.i += 1;
                let layer = self.c_word(c)?;
                CutSpacing::Layer {
                    layer,
                    stack: self.c_eat(c, "STACK"),
                }
            }
            Some("ADJACENTCUTS") => {
                c.i += 1;
                let at = c.here();
                let cuts = self.c_int(c)?;
                let Ok(cuts @ 2..=4) = u8::try_from(cuts) else {
                    return Err(bad("`ADJACENTCUTS` takes 2, 3 or 4", at).into());
                };
                self.c_want(c, "WITHIN")?;
                let within = self.c_num(c)?;
                CutSpacing::AdjacentCuts {
                    cuts,
                    within,
                    except_same_pg: self.c_eat(c, "EXCEPTSAMEPGNET"),
                }
            }
            Some("PARALLELOVERLAP") => {
                c.i += 1;
                CutSpacing::ParallelOverlap
            }
            Some("AREA") => {
                c.i += 1;
                CutSpacing::Area(self.c_num(c)?)
            }
            Some(_) => return Err(self.c_stray(c, "LAYER SPACING", "SPACING")),
        };
        Ok(SpacingRule::Cut {
            center_to_center,
            same_net,
            kind,
        })
    }

    fn spacing_table(&self, c: &mut Cur<'_>) -> Result<SpacingTable, Fail> {
        const KW: &str = "SPACINGTABLE";
        let table = match self.c_peek(c) {
            Some("PARALLELRUNLENGTH") => {
                c.i += 1;
                let lengths = self.c_nums(c)?;
                if lengths.is_empty() {
                    return Err(bad("`PARALLELRUNLENGTH` needs a length", c.here()).into());
                }
                let (mut widths, mut spacing) = (Vec::new(), Vec::new());
                while self.c_eat(c, "WIDTH") {
                    widths.push(self.c_num(c)?);
                    let at = c.here();
                    let row = self.c_nums(c)?;
                    if row.len() != lengths.len() {
                        return Err(bad(
                            format!(
                                "a `WIDTH` row has {} spacings for {} lengths",
                                row.len(),
                                lengths.len()
                            ),
                            at,
                        )
                        .into());
                    }
                    spacing.extend(row);
                }
                if widths.is_empty() {
                    return Err(bad("`PARALLELRUNLENGTH` needs a `WIDTH` row", c.here()).into());
                }
                SpacingTable::ParallelRunLength {
                    lengths,
                    widths,
                    spacing,
                }
            }
            Some("TWOWIDTHS") => {
                c.i += 1;
                let mut rows = Vec::new();
                while self.c_eat(c, "WIDTH") {
                    let width = self.c_num(c)?;
                    let prl = if self.c_eat(c, "PRL") {
                        Some(self.c_num(c)?)
                    } else {
                        None
                    };
                    rows.push(TwoWidthsRow {
                        width,
                        prl,
                        spacing: self.c_nums(c)?,
                    });
                }
                if rows.is_empty() || rows.iter().any(|r| r.spacing.len() != rows.len()) {
                    return Err(
                        bad("`TWOWIDTHS` needs one spacing per row in every row", c.span).into(),
                    );
                }
                SpacingTable::TwoWidths { rows }
            }
            Some("INFLUENCE") => {
                c.i += 1;
                let mut rows = Vec::new();
                while self.c_eat(c, "WIDTH") {
                    let w = self.c_num(c)?;
                    self.c_want(c, "WITHIN")?;
                    let d = self.c_num(c)?;
                    self.c_want(c, "SPACING")?;
                    rows.push((w, d, self.c_num(c)?));
                }
                if rows.is_empty() {
                    return Err(bad("`INFLUENCE` needs a `WIDTH` row", c.here()).into());
                }
                SpacingTable::Influence { rows }
            }
            Some("ORTHOGONAL") => {
                c.i += 1;
                let mut rows = Vec::new();
                while self.c_eat(c, "WITHIN") {
                    let d = self.c_num(c)?;
                    self.c_want(c, "SPACING")?;
                    rows.push((d, self.c_num(c)?));
                }
                if rows.is_empty() {
                    return Err(bad("`ORTHOGONAL` needs a `WITHIN` row", c.here()).into());
                }
                SpacingTable::Orthogonal { rows }
            }
            _ => return Err(self.c_stray(c, "LAYER SPACINGTABLE", KW)),
        };
        if !c.done() {
            return Err(self.c_stray(c, "LAYER SPACINGTABLE", KW));
        }
        Ok(table)
    }

    /// A statement of a `VIA` block.
    #[allow(clippy::too_many_lines, reason = "one arm per via statement")]
    pub(super) fn via_stmt(&mut self, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        let Some(Frame::Via(v)) = self.stack.last_mut() else {
            return Ok(());
        };
        v.stmts.record(kw, span);
        let generated = v.generated.is_some();
        let has_layers = !v.layers.is_empty();
        let c = &mut Cur::new(args, span);
        let fixed_kw = matches!(kw, "LAYER" | "RECT" | "POLYGON");
        if generated && fixed_kw {
            return Err(bad(
                format!("`{kw}` cannot follow `VIARULE` in a generated via"),
                span,
            ));
        }
        let gen_kw = !fixed_kw && !matches!(kw, "RESISTANCE" | "DEFAULT" | "VIARULE");
        if gen_kw && !generated {
            return Err(bad(
                format!("`{kw}` needs a `VIARULE` statement before it"),
                span,
            ));
        }
        match kw {
            "DEFAULT" => {
                self.c_end(c, kw)?;
                if let Some(Frame::Via(v)) = self.stack.last_mut() {
                    v.default = true;
                }
            }
            "RESISTANCE" => {
                let r = self.c_num(c)?;
                self.c_end(c, kw)?;
                if let Some(Frame::Via(v)) = self.stack.last_mut() {
                    v.resistance = Some(r);
                }
            }
            "VIARULE" => {
                if has_layers || generated {
                    return Err(bad(
                        "`VIARULE` must come before the other parameters of a via",
                        span,
                    ));
                }
                let rule = self.c_word(c)?;
                self.c_end(c, kw)?;
                if let Some(Frame::Via(v)) = self.stack.last_mut() {
                    v.generated = Some(ViaGen {
                        rule,
                        ..ViaGen::default()
                    });
                }
            }
            "LAYER" => {
                let name = self.c_word(c)?;
                self.c_end(c, kw)?;
                if let Some(Frame::Via(v)) = self.stack.last_mut() {
                    v.layers.push(ViaLayer {
                        name,
                        rects: Vec::new(),
                        polygons: Vec::new(),
                        span,
                    });
                }
            }
            "RECT" | "POLYGON" => {
                let mask = if self.c_eat(c, "MASK") {
                    let name = if kw == "RECT" {
                        "RECT MASK"
                    } else {
                        "POLYGON MASK"
                    };
                    self.version_check("VIA", name, span);
                    let at = c.here();
                    // `maskNum` is a positive integer (LEF/DEF 6.0 p49).
                    match self.c_int(c)? {
                        0 => {
                            return Err(bad(
                                format!("the mask number of `{name}` must be positive, got 0"),
                                at,
                            ));
                        }
                        m => Some(m),
                    }
                } else {
                    None
                };
                let nums = self.c_nums(c)?;
                self.c_end(c, kw)?;
                if !has_layers {
                    return Err(bad(format!("`{kw}` before any `LAYER`"), span));
                }
                let rect = kw == "RECT";
                if rect && nums.len() != 4 {
                    return Err(bad("expected four numbers", span));
                }
                if !rect && (nums.len() < 6 || nums.len() % 2 != 0) {
                    return Err(bad("expected three or more points", span));
                }
                if let Some(Frame::Via(v)) = self.stack.last_mut()
                    && let Some(l) = v.layers.last_mut()
                {
                    if rect {
                        l.rects.push(ViaRect {
                            rect: [nums[0], nums[1], nums[2], nums[3]],
                            mask,
                        });
                    } else {
                        l.polygons.push(ViaPolygon {
                            points: nums.chunks(2).map(|p| (p[0], p[1])).collect(),
                            mask,
                        });
                    }
                }
            }
            _ => {
                let set = self.via_gen_values(kw, c)?;
                if let Some(Frame::Via(v)) = self.stack.last_mut()
                    && let Some(g) = v.generated.as_mut()
                {
                    set(g);
                }
            }
        }
        Ok(())
    }

    /// The values of a generated via statement, as a setter.
    fn via_gen_values(&self, kw: &str, c: &mut Cur<'_>) -> Result<SetGen, Bad> {
        let set: SetGen = match kw {
            "CUTSIZE" | "CUTSPACING" | "ORIGIN" => {
                let v = (self.c_num(c)?, self.c_num(c)?);
                match kw {
                    "CUTSIZE" => Box::new(move |g| g.cut_size = Some(v)),
                    "CUTSPACING" => Box::new(move |g| g.cut_spacing = Some(v)),
                    _ => Box::new(move |g| g.origin = Some(v)),
                }
            }
            "ENCLOSURE" | "OFFSET" => {
                let v = [
                    self.c_num(c)?,
                    self.c_num(c)?,
                    self.c_num(c)?,
                    self.c_num(c)?,
                ];
                if kw == "ENCLOSURE" {
                    Box::new(move |g| g.enclosure = Some(v))
                } else {
                    Box::new(move |g| g.offset = Some(v))
                }
            }
            "LAYERS" => {
                let v = [self.c_word(c)?, self.c_word(c)?, self.c_word(c)?];
                Box::new(move |g| g.layers = Some(v))
            }
            "ROWCOL" => {
                let at = c.here();
                let v = (self.c_int(c)?, self.c_int(c)?);
                if v.0 == 0 || v.1 == 0 {
                    return Err(bad("`ROWCOL` needs positive integers", at));
                }
                Box::new(move |g| g.rowcol = Some(v))
            }
            _ => {
                let v = self.c_word(c)?;
                Box::new(move |g| g.pattern = Some(v))
            }
        };
        self.c_end(c, kw)?;
        Ok(set)
    }

    /// Checks a finished via: a fixed via has shapes, a generated one its required values.
    pub(super) fn close_via(&mut self, v: &Via) {
        if let Some(g) = &v.generated {
            let missing: Vec<&str> = [
                ("CUTSIZE", g.cut_size.is_none()),
                ("LAYERS", g.layers.is_none()),
                ("CUTSPACING", g.cut_spacing.is_none()),
                ("ENCLOSURE", g.enclosure.is_none()),
            ]
            .into_iter()
            .filter_map(|(k, m)| m.then_some(k))
            .collect();
            if !missing.is_empty() {
                self.report(bad(
                    format!(
                        "generated via `{}` has no {}",
                        clip(&v.name),
                        missing.join(", ")
                    ),
                    v.span,
                ));
            }
        } else if v.layers.is_empty() {
            self.report(bad(
                format!("via `{}` has no shapes", clip(&v.name)),
                v.span,
            ));
        }
    }

    /// A statement of a `VIARULE` block.
    pub(super) fn via_rule_stmt(&mut self, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        type Set = Box<dyn FnOnce(&mut ViaRule)>;
        let Some(Frame::ViaRule(r)) = self.stack.last_mut() else {
            return Ok(());
        };
        r.stmts.record(kw, span);
        let no_layer = r.layers.is_empty();
        let c = &mut Cur::new(args, span);
        if no_layer && !matches!(kw, "LAYER" | "VIA") {
            return Err(bad(format!("`{kw}` before any `LAYER`"), span));
        }
        // The construct table keeps the statements of the two forms apart: `VIA` and
        // `DIRECTION` have no row in `VIARULE GENERATE`, `RECT` and the rest none in `VIARULE`.
        let last = |f: Box<dyn FnOnce(&mut ViaRuleLayer)>| -> Set {
            Box::new(move |r| {
                if let Some(l) = r.layers.last_mut() {
                    f(l);
                }
            })
        };
        let set: Set = match kw {
            "DEFAULT" => {
                return Err(bad(
                    "`DEFAULT` belongs on the `VIARULE ... GENERATE` line",
                    span,
                ));
            }
            "LAYER" => {
                let name = self.c_word(c)?;
                Box::new(move |r| {
                    r.layers.push(ViaRuleLayer {
                        name,
                        direction: None,
                        width: None,
                        enclosure: None,
                        rect: None,
                        spacing: None,
                        resistance: None,
                        span,
                    });
                })
            }
            "VIA" => {
                let name = self.c_word(c)?;
                Box::new(move |r| r.vias.push((name, span)))
            }
            "DIRECTION" => {
                let d = self.c_word(c)?;
                last(Box::new(move |l| l.direction = Some(d)))
            }
            "WIDTH" => {
                let a = self.c_num(c)?;
                self.c_want(c, "TO")?;
                let b = self.c_num(c)?;
                last(Box::new(move |l| l.width = Some((a, b))))
            }
            "ENCLOSURE" => {
                let v = (self.c_num(c)?, self.c_num(c)?);
                last(Box::new(move |l| l.enclosure = Some(v)))
            }
            "RECT" => {
                let v = [
                    self.c_num(c)?,
                    self.c_num(c)?,
                    self.c_num(c)?,
                    self.c_num(c)?,
                ];
                last(Box::new(move |l| l.rect = Some(v)))
            }
            "SPACING" => {
                let a = self.c_num(c)?;
                self.c_want(c, "BY")?;
                let b = self.c_num(c)?;
                last(Box::new(move |l| l.spacing = Some((a, b))))
            }
            _ => {
                let v = self.c_num(c)?;
                last(Box::new(move |l| l.resistance = Some(v)))
            }
        };
        self.c_end(c, kw)?;
        if let Some(Frame::ViaRule(r)) = self.stack.last_mut() {
            set(r);
        }
        Ok(())
    }

    /// Checks a finished via rule: a generate rule has two layers with `ENCLOSURE` and a cut
    /// layer with `RECT` and `SPACING`; a rule without `GENERATE` has two layers.
    pub(super) fn close_via_rule(&mut self, r: &ViaRule) {
        let name = clip(&r.name);
        if r.generate {
            let metal = r
                .layers
                .iter()
                .filter(|l| l.enclosure.is_some() && l.rect.is_none() && l.spacing.is_none())
                .count();
            let cut = r
                .layers
                .iter()
                .filter(|l| l.rect.is_some() && l.spacing.is_some() && l.enclosure.is_none())
                .count();
            if r.layers.len() != 3 || metal != 2 || cut != 1 {
                self.report(bad(
                    format!(
                        "via rule `{name}` needs two layers with `ENCLOSURE` and one cut layer with `RECT` and `SPACING`"
                    ),
                    r.span,
                ));
            }
        } else if r.layers.len() != 2 {
            self.report(bad(
                format!("via rule `{name}` needs exactly two layers"),
                r.span,
            ));
        }
    }
}
