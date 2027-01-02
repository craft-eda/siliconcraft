//! The routing rules in `LEF58_*` layer properties.
//!
//! A property value is a string that holds one or more rule statements, each closed by `;`.
//! The reader splits the string into words with file offsets and reads each statement by the
//! grammar of its property. The LEF/DEF 5.8 and 6.0 references of November 2024 give the grammar
//! of `LEF58_TYPE`, `LEF58_WIDTHTABLE`, `LEF58_RECTONLY`, `LEF58_EOLKEEPOUT` and `LEF58_LINEENDGAP`, and the clauses
//! of the cut properties that the construct table cites; the grammar of the other properties is
//! that of the parsers of the reference router's database (`OpenROAD` `src/odb/src/lefin`, the
//! commit pinned in `nix/openroad-rev.nix`), one file per property. Each clause has a row in the
//! construct table under the property name: a clause the library does not model drops its
//! statement with a "rule lost" note (`LEF0003`), or, when the rule stays right without it, is
//! noted and the rule is kept (the note says in which way the rule is then wrong). An unknown
//! word drops the statement with `LEF0004`, and a bad value is `LEF0005`.

use crate::{
    AdjacentCuts, AdjacentEnclosure, AdjacentPrl, AreaEdgeLength, AreaRule, ConvexOnly, CornerKind,
    CornerSpacing, CornerSpacingRow, CutClass, CutClassRef, CutEdge, CutEnclosure,
    CutEnclosureKind, CutEnclosureWidth, CutExceptEnclosure, CutSameKind, CutSpacingTable,
    CutTableEntry, CutTableLayer, CutTablePrl, EnclosureSide, EolEncloseCut, EolEnclosure,
    EolEnclosureNeed, EolEndToEnd, EolKeepOut, EolLength, EolParallelEdge, EolSpacing, ExceptEol,
    ExceptSame, KeepOutClauses, KeepOutCut, KeepOutEdge, KeepOutLineEnd, KeepOutMask,
    KeepOutOtherEol, KeepOutWay, LayerMaskShift, LineEndGap, MinSize, Pitch, RectOnly,
    RightWayOnGridOnly, SpacingTable, WidthTable,
};

use super::super::{Bad, Frame, Reader, bad, clip};
use super::{Cur, Event, Fail, Later, Rules};
use crate::codes::{LEF0003, LEF0015, LEF0017};
use crate::constructs;
use crate::coverage::Support;
use crate::scan::{Kind, Tok};
use crate::{Span, num};

#[path = "lef58_spacing.rs"]
mod spacing;

/// The context of the properties that a layer of another kind does not apply.
const OTHER_KIND: &str = "LAYER PROPERTY OTHER KIND";

/// The context of the properties that the references define for a layer of another kind, with
/// a grammar that the reader does not model.
const OTHER_KIND_DEFINED: &str = "LAYER PROPERTY OTHER KIND DEFINED";

/// The context of the clauses of a cut layer `LEF58_SPACING` with `ADJACENTCUTS`.
const ADJACENT: &str = "LEF58_SPACING CUT";

/// The context of a cut layer `SPACING` rule that names no other form.
const ADJACENT_PLAIN: &str = "LEF58_SPACING CUT PLAIN";

/// The context of two `WITHIN` values.
const ADJACENT_TWO_WITHIN: &str = "LEF58_SPACING CUT TWO WITHIN";

/// The context of `CENTERTOCENTER` with `PRL`.
const ADJACENT_CENTRE_PRL: &str = "LEF58_SPACING CUT CENTERTOCENTER PRL";

/// The context of the run length of a `class1 TO class2 ccPrl` pair of a cut table.
const PRL_PAIR: &str = "LEF58_SPACINGTABLE PRL PAIR";

/// The `LEF58_TYPE` keywords of the LEF/DEF 5.8 reference: masterslice and overlap layers
/// (p312), routing layers (p319) and cut layers (p101); and those that the 6.0 reference adds
/// for masterslice layers (`LEF_CDN_TYPE`, p320).
const TYPES: &[&str] = &[
    "TRIMDIFFUSION",
    "ABUTFILLER",
    "ABUTLOGIC",
    "NWELL",
    "PWELL",
    "ABOVEDIEEDGE",
    "BELOWDIEEDGE",
    "DIFFUSION",
    "TRIMPOLY",
    "TRIMMETAL",
    "REGION",
    "WELLDISTANCE",
    "CPODE",
    "POLYROUTING",
    "MIMCAP",
    "HIGHR",
    "TSVMETAL",
    "PADMETAL",
    "STACKEDMIMCAP",
    "TSV",
    "SPECIALCUT",
];

/// The properties whose last rule may end at the end of the string without `;`: the parsers
/// that split the string at `;` themselves (`processRules` in `parserUtils.h`).
const CLOSED_BY_END: &[&str] = &[
    "LEF58_SPACING",
    "LEF58_EOLKEEPOUT",
    "LEF58_WIDTHTABLE",
    "LEF_CDN_WIDTHTABLE",
    "LEF58_ENCLOSURE",
    "LEF58_MINWIDTH",
];

/// The words and `;` of the text of a string token at `offset` in the file. Every byte of the
/// text is in at most one token, so the count is bounded by the text.
fn tokens(text: &[u8], offset: usize) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let b = text[i];
        if b.is_ascii_whitespace() {
            i += 1;
        } else if b == b';' {
            out.push(Tok {
                kind: Kind::Semi,
                start: offset + i,
                end: offset + i + 1,
            });
            i += 1;
        } else {
            let start = i;
            while i < text.len() && !text[i].is_ascii_whitespace() && text[i] != b';' {
                i += 1;
            }
            out.push(Tok {
                kind: Kind::Word,
                start: offset + start,
                end: offset + i,
            });
        }
    }
    out
}

/// True when the references of November 2024 define the property `base` for the layer type
/// `kind` (`MASTERSLICE`, `OVERLAP`, `IMPLANT`, `ROUTING` or `CUT`), each with its own grammar
/// (LEF/DEF 5.8 of November 2024, the `Layer` chapters; 6.0 the same).
fn defined_on(base: &str, kind: &str) -> bool {
    match base {
        "TYPE" | "SPACING" => true,
        "AREA" => matches!(kind, "ROUTING" | "IMPLANT" | "MASTERSLICE" | "OVERLAP"),
        "ENCLOSURE" => matches!(kind, "CUT" | "MASTERSLICE" | "OVERLAP"),
        "RECTONLY" => matches!(kind, "ROUTING" | "MASTERSLICE" | "OVERLAP"),
        "CORNERSPACING" => matches!(kind, "ROUTING" | "IMPLANT"),
        "SPACINGTABLE" => matches!(kind, "ROUTING" | "CUT"),
        "EOLKEEPOUT" | "LINEENDGAP" | "WIDTHTABLE" | "PITCH" | "RIGHTWAYONGRIDONLY" => {
            kind == "ROUTING"
        }
        "CUTCLASS" => kind == "CUT",
        _ => false,
    }
}

/// The kind of layer a property is on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum On {
    Routing,
    Cut,
    Other,
}

impl Reader<'_> {
    /// The `LAYERMASKSHIFT layer1 [layer2 ...] [MACROCLASS class...] ;` statements of the
    /// string value of the property `name`. `MACROCLASS` is a clause of the library property
    /// only.
    pub(crate) fn mask_shift(
        &self,
        name: &str,
        v: Tok,
        library: bool,
    ) -> Result<Vec<LayerMaskShift>, Bad> {
        if v.kind != Kind::Str {
            return Err(bad(format!("`{name}` needs a string value"), v.span()));
        }
        let toks = tokens(self.sc.bytes(v), v.start + 1);
        let c = &mut Cur::new(&toks, v.span());
        let mut out = Vec::new();
        while !c.done() {
            if !self.c_eat(c, "LAYERMASKSHIFT") {
                return Err(bad(format!("`{name}` expects `LAYERMASKSHIFT`"), c.here()));
            }
            let mut layers = Vec::new();
            while !matches!(self.c_peek(c), None | Some(";" | "MACROCLASS")) {
                layers.push(self.c_word(c)?);
            }
            if layers.is_empty() {
                return Err(bad("`LAYERMASKSHIFT` needs a layer", c.here()));
            }
            let mut macro_classes = Vec::new();
            if library && self.c_eat(c, "MACROCLASS") {
                while matches!(
                    self.c_peek(c),
                    Some("RING" | "BLOCK" | "PAD" | "CORE" | "ENDCAP")
                ) {
                    macro_classes.push(self.c_word(c)?);
                }
                if macro_classes.is_empty() {
                    return Err(bad(
                        "`MACROCLASS` takes `RING`, `BLOCK`, `PAD`, `CORE` or `ENDCAP`",
                        c.here(),
                    ));
                }
            }
            if !self.c_eat(c, ";") {
                return Err(bad("`LAYERMASKSHIFT` is not closed by `;`", c.here()));
            }
            out.push(LayerMaskShift {
                layers,
                macro_classes,
                span: v.span(),
            });
        }
        if out.is_empty() {
            return Err(bad(format!("`{name}` has no `LAYERMASKSHIFT`"), v.span()));
        }
        Ok(out)
    }

    /// A `PROPERTY {name value} ... ;` statement of a layer.
    pub(crate) fn layer_property(&mut self, args: &[Tok], span: Span) -> Result<(), Bad> {
        if args.is_empty() || !args.len().is_multiple_of(2) {
            return Err(bad("expected `name value` pairs", span));
        }
        for pair in args.chunks(2) {
            let name = self.text(pair[0])?.to_owned();
            let Some(row) = constructs::find("LAYER PROPERTY", &name) else {
                self.tally.unknown(
                    crate::codes::LEF0004,
                    "LAYER PROPERTY",
                    &clip(&name),
                    pair[0].span(),
                );
                continue;
            };
            if row.support != Support::Supported {
                self.tally.ignored(
                    crate::codes::LEF0003,
                    "LAYER PROPERTY",
                    &clip(&name),
                    pair[0].span(),
                    row.note,
                );
                continue;
            }
            if let Err(b) = self.lef58(row.name, pair[1]) {
                self.report(b);
            }
        }
        Ok(())
    }

    /// The statements of one supported property.
    fn lef58(&mut self, name: &'static str, v: Tok) -> Result<(), Bad> {
        if v.kind != Kind::Str {
            return Err(bad(format!("`{name}` needs a string value"), v.span()));
        }
        let on = match self.stack.last() {
            Some(Frame::Layer(l)) if l.kind == "ROUTING" => On::Routing,
            Some(Frame::Layer(l)) if l.kind == "CUT" => On::Cut,
            Some(Frame::Layer(l)) if l.kind.is_empty() => {
                return Err(bad(
                    format!("`{name}` needs the layer `TYPE` before it"),
                    v.span(),
                ));
            }
            _ => On::Other,
        };
        let kind = match self.stack.last() {
            Some(Frame::Layer(l)) => l.kind.clone(),
            _ => String::new(),
        };
        let toks = tokens(self.sc.bytes(v), v.start + 1);
        let mut start = 0;
        for (i, t) in toks.iter().enumerate() {
            if t.kind != Kind::Semi {
                continue;
            }
            let stmt = &toks[start..i];
            start = i + 1;
            let Some(first) = stmt.first() else {
                continue;
            };
            let span = Span::from_range(first.start, t.end);
            let res = self.lef58_stmt(name, on, &kind, stmt, span);
            if let Err(b) = self.settle(res) {
                self.report(b);
            }
        }
        let Some(t) = toks.get(start) else {
            return Ok(());
        };
        let span = Span::from_range(t.start, toks.last().map_or(t.end, |l| l.end));
        // The parsers of these properties close the last rule at the end of the string; the
        // others need the `;` (`parserUtils.h`, `processRules`).
        if !CLOSED_BY_END.contains(&name) {
            return Err(bad(format!("`{name}`: a rule is not closed by `;`"), span));
        }
        let res = self.lef58_stmt(name, on, &kind, &toks[start..], span);
        self.settle(res)
    }

    fn lef58_stmt(
        &mut self,
        name: &'static str,
        on: On,
        kind: &str,
        stmt: &[Tok],
        span: Span,
    ) -> Result<(), Fail> {
        let base = name
            .strip_prefix("LEF58_")
            .or_else(|| name.strip_prefix("LEF_CDN_"))
            .unwrap_or(name);
        // A property is read on the layer kinds the grammar here serves. On another kind the
        // references of November 2024 define it with their own grammar (`DEFINED`), or do not
        // define it, and the database reader does not apply it there (`lefinReader::layer`).
        let want = match base {
            "TYPE" => None,
            // The routing and the cut layer each have their own tables.
            "SPACINGTABLE" if on == On::Routing => None,
            // So has `SPACING`.
            "SPACING" if on == On::Cut => None,
            "SPACING" | "EOLKEEPOUT" | "CORNERSPACING" | "WIDTHTABLE" | "PITCH"
            | "RIGHTWAYONGRIDONLY" | "RECTONLY" | "AREA" | "ENCLOSUREWITHEOL" | "LINEENDGAP"
            | "MINWIDTH" => Some(On::Routing),
            _ => Some(On::Cut),
        };
        if want.is_some_and(|w| w != on) {
            let ctx = if defined_on(base, kind) {
                OTHER_KIND_DEFINED
            } else {
                OTHER_KIND
            };
            return Err(Self::lost_fail(ctx, base, span));
        }
        let base = if base == "SPACINGTABLE" && on == On::Routing {
            spacing::CTX
        } else if base == "SPACING" && on == On::Cut {
            ADJACENT
        } else {
            base
        };
        let (own_name, mut rules) = match self.stack.last_mut() {
            Some(Frame::Layer(l)) => (l.name.clone(), std::mem::take(&mut l.rules)),
            _ => return Ok(()),
        };
        let res = self.lef58_rule(base, &own_name, &mut rules, stmt, span);
        if let Some(Frame::Layer(l)) = self.stack.last_mut() {
            l.rules = rules;
        }
        match res {
            Ok(events) => {
                self.emit58(events);
                Ok(())
            }
            // A class or a layer that is not read yet may come later in the file: the rule is
            // read again at the end of the file.
            Err(Fail::Unresolved(..)) => {
                self.later58.push(Later {
                    layer: self.lef.layers.len(),
                    base,
                    stmt: stmt.to_vec(),
                    span,
                });
                Ok(())
            }
            Err(f) => Err(f),
        }
    }

    /// Reports the notes of a rule that was stored.
    fn emit58(&mut self, events: Vec<Event>) {
        for e in events {
            match e {
                Event::Lost(ctx, row, at) => {
                    self.tally.ignored(LEF0003, ctx, row.name, at, row.note);
                }
                Event::Default(ctx, name, at, msg) => {
                    self.folds.add(LEF0015, ctx, name, at, || msg);
                }
                Event::Unordered(ctx, form, at) => {
                    self.folds.add(LEF0017, ctx, form, at, || {
                        format!(
                            "the spacings of a `{form}` table decrease along a row or down a column; the table is kept as written"
                        )
                    });
                }
            }
        }
    }

    /// Reads the rules that waited for a class or a layer defined later in the file. The layers
    /// are all read now, so what is still unknown is an error.
    pub(crate) fn read_later58(&mut self) {
        for l in std::mem::take(&mut self.later58) {
            let Some(layer) = self.lef.layers.get_mut(l.layer) else {
                continue;
            };
            let own_name = layer.name.clone();
            let mut rules = std::mem::take(&mut layer.rules);
            let res = self.lef58_rule(l.base, &own_name, &mut rules, &l.stmt, l.span);
            if let Some(layer) = self.lef.layers.get_mut(l.layer) {
                layer.rules = rules;
            }
            let res = res.map(|events| self.emit58(events));
            if let Err(b) = self.settle(res) {
                self.report(b);
            }
        }
    }

    /// One statement of the property `base` on a layer with the rules `rules`.
    fn lef58_rule(
        &self,
        base: &str,
        own_name: &str,
        rules: &mut Rules,
        stmt: &[Tok],
        span: Span,
    ) -> Result<Vec<Event>, Fail> {
        let c = &mut Cur::new(stmt, span);
        let res = match base {
            "TYPE" => self.p_type(c, rules),
            "SPACING" => self.p_eol(c, rules),
            ADJACENT => self.p_adjacent(c, rules),
            "EOLKEEPOUT" => self.p_keepout(c, rules),
            "LINEENDGAP" => self.p_line_end_gap(c, rules),
            "CORNERSPACING" => self.p_corner(c, rules),
            "WIDTHTABLE" => self.p_width_table(c, rules),
            "PITCH" => self.p_pitch(c, rules),
            "RIGHTWAYONGRIDONLY" => self.p_right_way(c, rules),
            "RECTONLY" => self.p_rect_only(c, rules),
            "AREA" => self.p_area(c, rules),
            "ENCLOSUREWITHEOL" => self.p_eol_enclosure(c, rules, own_name),
            "MINWIDTH" => self.p_min_width(c, rules),
            "CUTCLASS" => self.p_cut_class(c, rules),
            "SPACINGTABLE" => self.p_cut_table(c, rules, own_name),
            spacing::CTX => self.p_routing_table(c, rules),
            _ => self.p_enclosure(c, rules),
        };
        res.map(|()| std::mem::take(&mut c.events))
    }

    /// A word that does not fit: a lost or rejected clause, a bad value or an unknown word.
    fn stray58(&self, c: &Cur<'_>, ctx: &'static str) -> Fail {
        self.c_stray(c, ctx, ctx)
    }

    /// No token is left, or the next one is classified.
    fn end58(&self, c: &Cur<'_>, ctx: &'static str) -> Result<(), Fail> {
        if c.done() {
            Ok(())
        } else {
            Err(self.stray58(c, ctx))
        }
    }

    /// The first keyword of a statement.
    fn first58(&self, c: &mut Cur<'_>, ctx: &'static str, kw: &str) -> Result<(), Fail> {
        if self.c_eat(c, kw) {
            Ok(())
        } else {
            Err(self.stray58(c, ctx))
        }
    }

    fn opt_num(&self, c: &mut Cur<'_>, kw: &str) -> Result<Option<f64>, Bad> {
        if self.c_eat(c, kw) {
            Ok(Some(self.c_num(c)?))
        } else {
            Ok(None)
        }
    }

    fn maybe_num(&self, c: &mut Cur<'_>) -> Result<Option<f64>, Bad> {
        if self.c_at_num(c) {
            Ok(Some(self.c_num(c)?))
        } else {
            Ok(None)
        }
    }

    /// `TYPE type ;` (LEF/DEF 5.8 p312, p319, p101; the 6.0 types of p109 and p320). A type
    /// with a clause (`LAYER`, `VIRTUAL`, `BOUNDARYTAP`, `RCBLOCKAGE metalLayer`) is lost with a
    /// note; a word that is no type of the references is unknown.
    fn p_type(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_TYPE";
        self.first58(c, CTX, "TYPE")?;
        if c.done() {
            return Err(bad("`TYPE` needs a type", c.span).into());
        }
        if !self.c_peek(c).is_some_and(|w| TYPES.contains(&w)) {
            return Err(self.stray58(c, CTX));
        }
        let t = self.c_word(c)?;
        self.end58(c, CTX)?;
        if r.lef58_type.is_some() {
            return Err(bad("`LEF58_TYPE` is given twice", c.span).into());
        }
        r.lef58_type = Some(t);
        Ok(())
    }

    /// `SPACING eolSpace ENDOFLINE eolWidth [EXACTWIDTH] [WRONGDIRSPACING s] [OPPOSITEWIDTH w]
    /// WITHIN eolWithin [wrongDirWithin] [SAMEMASK] [ENDPRLSPACING s PRL p] [ENDTOEND ...]
    /// [MAXLENGTH l | MINLENGTH l [TWOSIDES]] [PARALLELEDGE ...] [ENCLOSECUT ...] ;`
    /// (`lefTechLayerSpacingEolParser.cpp`).
    #[allow(
        clippy::too_many_lines,
        reason = "one clause after another of one grammar"
    )]
    fn p_eol(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_SPACING";
        self.first58(c, CTX, "SPACING")?;
        let space = self.c_num(c)?;
        if !self.c_eat(c, "ENDOFLINE") {
            // The clause is lost, but the layer keeps the fact that it has one.
            if self.c_peek(c) == Some("WRONGDIRECTION") {
                r.wrong_direction_spacing = true;
            }
            return Err(self.stray58(c, CTX));
        }
        let eol_width = self.c_num(c)?;
        let exact_width = self.c_eat(c, "EXACTWIDTH");
        let wrong_dir_space = self.opt_num(c, "WRONGDIRSPACING")?;
        let opposite_width = self.opt_num(c, "OPPOSITEWIDTH")?;
        if !self.c_eat(c, "WITHIN") {
            return Err(self.stray58(c, CTX));
        }
        let within = self.c_num(c)?;
        let wrong_dir_within = self.maybe_num(c)?;
        let same_mask = self.c_eat(c, "SAMEMASK");
        let end_prl = if self.c_eat(c, "ENDPRLSPACING") {
            let s = self.c_num(c)?;
            self.c_want(c, "PRL")?;
            Some((s, self.c_num(c)?))
        } else {
            None
        };
        let end_to_end = if self.c_eat(c, "ENDTOEND") {
            let space = self.c_num(c)?;
            let cut_space = match self.maybe_num(c)? {
                Some(a) => Some((a, self.c_num(c)?)),
                None => None,
            };
            let extension = if self.c_eat(c, "EXTENSION") {
                let e = self.c_num(c)?;
                Some((e, self.maybe_num(c)?))
            } else {
                None
            };
            Some(EolEndToEnd {
                space,
                cut_space,
                extension,
                other_end_width: self.opt_num(c, "OTHERENDWIDTH")?,
            })
        } else {
            None
        };
        let length = if self.c_eat(c, "MAXLENGTH") {
            Some(EolLength::Max(self.c_num(c)?))
        } else if self.c_eat(c, "MINLENGTH") {
            let length = self.c_num(c)?;
            Some(EolLength::Min {
                length,
                two_sides: self.c_eat(c, "TWOSIDES"),
            })
        } else {
            None
        };
        let parallel_edge = if self.c_eat(c, "PARALLELEDGE") {
            let subtract_eol_width = self.c_eat(c, "SUBTRACTEOLWIDTH");
            let space = self.c_num(c)?;
            self.c_want(c, "WITHIN")?;
            let within = self.c_num(c)?;
            Some(EolParallelEdge {
                subtract_eol_width,
                space,
                within,
                prl: self.opt_num(c, "PRL")?,
                min_length: self.opt_num(c, "MINLENGTH")?,
                two_edges: self.c_eat(c, "TWOEDGES"),
                same_metal: self.c_eat(c, "SAMEMETAL"),
                non_eol_corner_only: self.c_eat(c, "NONEOLCORNERONLY"),
                parallel_same_mask: self.c_eat(c, "PARALLELSAMEMASK"),
            })
        } else {
            None
        };
        let enclose_cut = if self.c_eat(c, "ENCLOSECUT") {
            let side = if self.c_eat(c, "ABOVE") {
                Some(EnclosureSide::Above)
            } else if self.c_eat(c, "BELOW") {
                Some(EnclosureSide::Below)
            } else {
                None
            };
            let within = self.c_num(c)?;
            self.c_want(c, "CUTSPACING")?;
            Some(EolEncloseCut {
                side,
                within,
                cut_spacing: self.c_num(c)?,
                all_cuts: self.c_eat(c, "ALLCUTS"),
            })
        } else {
            None
        };
        self.end58(c, CTX)?;
        r.eol_spacing.push(EolSpacing {
            space,
            eol_width,
            exact_width,
            wrong_dir_space,
            opposite_width,
            within,
            wrong_dir_within,
            same_mask,
            end_prl,
            end_to_end,
            length,
            parallel_edge,
            enclose_cut,
        });
        Ok(())
    }

    /// `SPACING cutSpacing [CENTERTOCENTER] ADJACENTCUTS {2 | 3 | 4} WITHIN cutWithin
    /// [EXCEPTSAMEPGNET] [ENCLOSURE [ABOVE | BELOW] enclosure [ANYCUT] [EXCEPTSAMEMETAL]
    /// [METALMASK metalMaskNum] [METALWIDTH maxWidth]] [CUTCLASS className [TO ALL]]
    /// [PRL prl [HORIZONTAL | VERTICAL]] ;` of a cut layer (LEF/DEF 5.8 of November 2024,
    /// Layer (Cut), `LEF58_SPACING`). Every other form of the property, and a rule with another
    /// clause of `ADJACENTCUTS`, is lost with a note that names it.
    fn p_adjacent(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        self.first58(c, ADJACENT, "SPACING")?;
        let spacing = self.adjacent_length(c)?;
        let center_at = c.here();
        let center_to_center = self.c_eat(c, "CENTERTOCENTER");
        if !self.c_eat(c, "ADJACENTCUTS") {
            return Err(if c.done() {
                Self::lost_fail(ADJACENT_PLAIN, "SPACING", c.span)
            } else {
                self.stray58(c, ADJACENT)
            });
        }
        let at = c.here();
        let Ok(cuts @ 2..=4) = u8::try_from(self.c_int(c)?) else {
            return Err(bad("`ADJACENTCUTS` takes 2, 3 or 4", at).into());
        };
        if !self.c_eat(c, "WITHIN") {
            return Err(self.stray58(c, ADJACENT));
        }
        let within = self.adjacent_length(c)?;
        if self.c_at_num(c) {
            return Err(Self::lost_fail(ADJACENT_TWO_WITHIN, "WITHIN", c.here()));
        }
        let except_same_pg = self.c_eat(c, "EXCEPTSAMEPGNET");
        let enclosure = if self.c_eat(c, "ENCLOSURE") {
            Some(self.adjacent_enclosure(c)?)
        } else {
            None
        };
        let mut cut_class = None;
        let mut to_all = false;
        if self.c_eat(c, "CUTCLASS") {
            cut_class = Some(self.class_index(c, r)?);
            if self.c_eat(c, "TO") {
                self.c_want(c, "ALL")?;
                to_all = true;
            }
        }
        let prl = if self.c_eat(c, "PRL") {
            let prl = self.c_num(c)?;
            let horizontal = if self.c_eat(c, "HORIZONTAL") {
                Some(true)
            } else if self.c_eat(c, "VERTICAL") {
                Some(false)
            } else {
                None
            };
            Some(AdjacentPrl { prl, horizontal })
        } else {
            None
        };
        self.end58(c, ADJACENT)?;
        if center_to_center && prl.is_some() {
            return Err(Self::lost_fail(
                ADJACENT_CENTRE_PRL,
                "CENTERTOCENTER",
                center_at,
            ));
        }
        r.adjacent_cuts.push(AdjacentCuts {
            spacing,
            center_to_center,
            cuts,
            within,
            except_same_pg,
            enclosure,
            cut_class,
            to_all,
            prl,
        });
        Ok(())
    }

    /// A length of an adjacent cut rule.
    fn adjacent_length(&self, c: &mut Cur<'_>) -> Result<f64, Fail> {
        let at = c.here();
        let v = self.c_num(c)?;
        if v < 0.0 {
            return Err(bad("a length of `LEF58_SPACING` is not negative", at).into());
        }
        Ok(v)
    }

    /// `[ABOVE | BELOW] enclosure [ANYCUT] [EXCEPTSAMEMETAL] [METALMASK metalMaskNum]
    /// [METALWIDTH maxWidth]`, after `ENCLOSURE` of an adjacent cut rule.
    fn adjacent_enclosure(&self, c: &mut Cur<'_>) -> Result<AdjacentEnclosure, Fail> {
        let side = if self.c_eat(c, "ABOVE") {
            Some(EnclosureSide::Above)
        } else if self.c_eat(c, "BELOW") {
            Some(EnclosureSide::Below)
        } else {
            None
        };
        let enclosure = self.adjacent_length(c)?;
        let any_cut = self.c_eat(c, "ANYCUT");
        let except_same_metal = self.c_eat(c, "EXCEPTSAMEMETAL");
        let mask = if self.c_eat(c, "METALMASK") {
            Some(self.c_int(c)?)
        } else {
            None
        };
        let width = if self.c_eat(c, "METALWIDTH") {
            Some(self.adjacent_length(c)?)
        } else {
            None
        };
        Ok(AdjacentEnclosure {
            side,
            enclosure,
            any_cut,
            except_same_metal,
            mask,
            width,
        })
    }

    /// `EOLKEEPOUT {eolWidth | minEolWidth maxEolWidth} [RIGHTWAYONLY | WRONGWAYONLY] EXTENSION
    /// backwardExt sideExt forwardExt [EXCEPTWITHIN lowSideExt highSideExt] [CLASS className
    /// [OTHERENDEOL]] [CORNERONLY [EXCEPTFROM {BACKEDGE [FORWARDGAP forwardGap] [EXACTALIGNED
    /// exactForwardExt] [EXTRAFORWARDKEEPOUT minForwardExt maxForwardExt] | FRONTEDGE}
    /// [OTHEREOL [minEolWidth maxEolWidth]] [MASK maskNum [TWOSIDES] [SAMEMASK] | DIFFMASK |
    /// SAMEMASK] [EXCEPTSAMESIDEMETAL b s f] [EXCEPTNOOPPSIDEMETAL b s f] [EXCEPTLINEENDSPACING
    /// spacing | EXCEPTLINEENDGAP] [EOLWITHINCUT withinCut [FROMABOVE | FROMBELOW]]
    /// [EXCEPTEOLSPACING eolSpacing]]] [EXCEPTSAMEMETAL] ;` (LEF/DEF 5.8 of November 2024
    /// p647 to p659; 6.0 p650 to p661, without `FORWARDGAP`).
    ///
    /// Every clause is kept but these: `EXTRAFORWARDKEEPOUT` adds a window, so without it the
    /// rule is weaker. `CLASS` makes a violation only when every rule of the class fails, and
    /// `FORWARDGAP` changes the window in a way that is stricter for some layouts and weaker
    /// for others: a rule with one of these is lost.
    fn p_keepout(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_EOLKEEPOUT";
        self.first58(c, CTX, "EOLKEEPOUT")?;
        let mut clauses = KeepOutClauses::default();
        let first = self.c_num(c)?;
        // `eolWidth`, or `minEolWidth maxEolWidth`.
        let eol_width = if self.c_at_num(c) {
            let at = c.here();
            let max = self.c_num(c)?;
            if first >= max {
                return Err(bad("`minEolWidth` must be below `maxEolWidth`", at).into());
            }
            clauses.lower_width = Some(first);
            max
        } else {
            first
        };
        // The first clause that makes the rule wrong to keep; the statement is read to its end.
        let mut dropped: Option<Fail> = None;
        if self.c_eat(c, "RIGHTWAYONLY") {
            clauses.way = Some(KeepOutWay::RightWayOnly);
        } else if self.c_eat(c, "WRONGWAYONLY") {
            clauses.way = Some(KeepOutWay::WrongWayOnly);
        }
        // Another word before `EXTENSION` is a clause the parser does not know.
        if self.c_peek(c).is_some()
            && !matches!(
                self.c_peek(c),
                Some("EXTENSION" | "RIGHTWAYONLY" | "WRONGWAYONLY")
            )
        {
            return Err(self.stray58(c, CTX));
        }
        self.c_want(c, "EXTENSION")?;
        let (backward, side, forward) = (self.c_num(c)?, self.c_num(c)?, self.c_num(c)?);
        let except_within = if self.c_eat(c, "EXCEPTWITHIN") {
            Some((self.c_num(c)?, self.c_num(c)?))
        } else {
            None
        };
        let at = c.here();
        if self.c_eat(c, "CLASS") {
            self.c_word(c)?;
            dropped.get_or_insert(Self::lost_fail(CTX, "CLASS", at));
            let at = c.here();
            if self.c_eat(c, "OTHERENDEOL") {
                dropped.get_or_insert(Self::lost_fail(CTX, "OTHERENDEOL", at));
            }
        }
        let corner_only = self.c_eat(c, "CORNERONLY");
        let mask = if corner_only {
            self.keepout_except_from(c, &mut dropped, &mut clauses)?
        } else {
            None
        };
        clauses.except_same_metal = self.c_eat(c, "EXCEPTSAMEMETAL");
        // A word of the grammar in the wrong place does not fit; any other word is unknown.
        if let Some(w) = self.c_peek(c)
            && constructs::find(CTX, w).is_some()
        {
            return Err(Fail::Bad(bad(
                format!("`{}` does not fit here in `{CTX}`", clip(w)),
                c.here(),
            )));
        }
        self.end58(c, CTX)?;
        if let Some(f) = dropped {
            return Err(f);
        }
        r.eol_keepout.push(EolKeepOut {
            eol_width,
            backward,
            side,
            forward,
            except_within,
            corner_only,
            mask,
            clauses,
        });
        Ok(())
    }

    /// The clauses after `CORNERONLY` of a keep-out rule, from `EXCEPTFROM` on. The words that
    /// follow `EXCEPTFROM {BACKEDGE ... | FRONTEDGE}` may come in any order, each at most once.
    /// Returns the mask clause.
    fn keepout_except_from(
        &self,
        c: &mut Cur<'_>,
        dropped: &mut Option<Fail>,
        out: &mut KeepOutClauses,
    ) -> Result<Option<KeepOutMask>, Fail> {
        if !self.c_eat(c, "EXCEPTFROM") {
            return Ok(None);
        }
        if self.c_eat(c, "FRONTEDGE") {
            out.except_from = Some(KeepOutEdge::Front);
        } else {
            if !self.c_eat(c, "BACKEDGE") {
                return Err(bad("expected `BACKEDGE` or `FRONTEDGE`", c.here()).into());
            }
            out.except_from = Some(KeepOutEdge::Back);
            self.keepout_back_edge(c, dropped, out)?;
        }
        let mut seen = Vec::new();
        let mut mask: Option<KeepOutMask> = None;
        loop {
            let at = c.here();
            let Some(w) = self.c_peek(c).map(str::to_owned) else {
                return Ok(mask);
            };
            // `MASK`, `DIFFMASK` and `SAMEMASK` are alternatives of one clause, and so are
            // the two line end exceptions.
            if mask.is_some() && matches!(w.as_str(), "MASK" | "DIFFMASK" | "SAMEMASK") {
                return Err(Fail::Bad(bad(
                    format!("`{w}` does not fit after another mask clause"),
                    at,
                )));
            }
            if out.line_end.is_some()
                && matches!(w.as_str(), "EXCEPTLINEENDSPACING" | "EXCEPTLINEENDGAP")
            {
                return Err(Fail::Bad(bad(
                    format!("`{w}` does not fit after another line end exception"),
                    at,
                )));
            }
            match w.as_str() {
                "OTHEREOL" => {
                    Self::once(c, &mut seen, &w)?;
                    let widths = if self.c_at_num(c) {
                        let at = c.here();
                        let (min, max) = (self.c_num(c)?, self.c_num(c)?);
                        if min >= max {
                            return Err(bad("`minEolWidth` must be below `maxEolWidth`", at).into());
                        }
                        Some((min, max))
                    } else {
                        None
                    };
                    out.other_eol = Some(KeepOutOtherEol { widths });
                }
                "MASK" => {
                    Self::once(c, &mut seen, &w)?;
                    mask = Some(self.keepout_mask_number(c)?);
                }
                "DIFFMASK" | "SAMEMASK" => {
                    Self::once(c, &mut seen, &w)?;
                    mask = Some(if w == "DIFFMASK" {
                        KeepOutMask::Different
                    } else {
                        KeepOutMask::Same
                    });
                }
                "EXCEPTSAMESIDEMETAL" => {
                    Self::once(c, &mut seen, &w)?;
                    out.except_same_side = Some((self.c_num(c)?, self.c_num(c)?, self.c_num(c)?));
                }
                "EXCEPTNOOPPSIDEMETAL" => {
                    Self::once(c, &mut seen, &w)?;
                    out.except_no_opposite_side =
                        Some((self.c_num(c)?, self.c_num(c)?, self.c_num(c)?));
                }
                "EXCEPTLINEENDSPACING" => {
                    Self::once(c, &mut seen, &w)?;
                    out.line_end = Some(KeepOutLineEnd::Spacing(self.c_num(c)?));
                }
                "EXCEPTLINEENDGAP" => {
                    Self::once(c, &mut seen, &w)?;
                    out.line_end = Some(KeepOutLineEnd::Gap);
                }
                "EXCEPTEOLSPACING" => {
                    Self::once(c, &mut seen, &w)?;
                    out.except_eol_spacing = Some(self.c_num(c)?);
                }
                "EOLWITHINCUT" => {
                    Self::once(c, &mut seen, &w)?;
                    let within = self.c_num(c)?;
                    let side = if self.c_eat(c, "FROMABOVE") {
                        Some(EnclosureSide::Above)
                    } else if self.c_eat(c, "FROMBELOW") {
                        Some(EnclosureSide::Below)
                    } else {
                        None
                    };
                    out.within_cut = Some(KeepOutCut { within, side });
                }
                _ => return Ok(mask),
            }
        }
    }

    /// The clauses after `EXCEPTFROM BACKEDGE` of a keep-out rule, in any order.
    fn keepout_back_edge(
        &self,
        c: &mut Cur<'_>,
        dropped: &mut Option<Fail>,
        out: &mut KeepOutClauses,
    ) -> Result<(), Fail> {
        const CTX: &str = "LEF58_EOLKEEPOUT";
        let mut seen = Vec::new();
        loop {
            let at = c.here();
            let Some(w) = self.c_peek(c).map(str::to_owned) else {
                break;
            };
            match w.as_str() {
                "FORWARDGAP" | "EXACTALIGNED" | "EXTRAFORWARDKEEPOUT" => {}
                _ => break,
            }
            Self::once(c, &mut seen, &w)?;
            if w == "EXTRAFORWARDKEEPOUT" {
                self.c_num(c)?;
                self.c_num(c)?;
                Self::lose(c, CTX, "EXTRAFORWARDKEEPOUT", at)?;
            } else if w == "EXACTALIGNED" {
                out.exact_aligned = Some(self.c_num(c)?);
            } else {
                self.c_num(c)?;
                dropped.get_or_insert(Self::lost_fail(CTX, "FORWARDGAP", at));
            }
        }
        Ok(())
    }

    /// `LINEENDGAP gap WIDTH width [MASK maskNum] ;` (LEF/DEF 5.8 of November 2024, Layer
    /// (Routing), Line End Gap Rule): a condition that other rules name.
    fn p_line_end_gap(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_LINEENDGAP";
        self.first58(c, CTX, "LINEENDGAP")?;
        let gap = self.c_num(c)?;
        self.c_want(c, "WIDTH")?;
        let width = self.c_num(c)?;
        let mask = if self.c_eat(c, "MASK") {
            let at = c.here();
            let n = self.c_int(c)?;
            if n == 0 {
                return Err(bad("the mask number of `MASK` must be positive, got 0", at).into());
            }
            Some(n)
        } else {
            None
        };
        self.end58(c, CTX)?;
        r.line_end_gaps.push(LineEndGap { gap, width, mask });
        Ok(())
    }

    /// The number and the words after `MASK` of a keep-out rule.
    fn keepout_mask_number(&self, c: &mut Cur<'_>) -> Result<KeepOutMask, Fail> {
        let num = c.here();
        // `maskNum` is a positive integer.
        let n = self.c_int(c)?;
        if n == 0 {
            return Err(Fail::Bad(bad(
                "the mask number of `MASK` must be positive, got 0",
                num,
            )));
        }
        let two_sides = self.c_eat(c, "TWOSIDES");
        let same_mask = self.c_eat(c, "SAMEMASK");
        Ok(KeepOutMask::Number {
            mask: n,
            two_sides,
            same_mask,
        })
    }

    /// Notes that the clause `kw` of `ctx` is lost and that the rule is kept.
    fn lose(c: &mut Cur<'_>, ctx: &'static str, kw: &str, at: Span) -> Result<(), Fail> {
        match constructs::find(ctx, kw) {
            Some(row) => {
                c.events.push(Event::Lost(ctx, row, at));
                Ok(())
            }
            None => Err(Fail::Unknown(ctx, clip(kw), at)),
        }
    }

    /// The failure of a rule that is lost as a whole because of the clause `kw` of `ctx`.
    fn lost_fail(ctx: &'static str, kw: &str, at: Span) -> Fail {
        match constructs::find(ctx, kw) {
            Some(row) => Fail::Lost(ctx, row, at),
            None => Fail::Unknown(ctx, clip(kw), at),
        }
    }

    /// Records that the clause `w` is read; a second one in the same group is an error.
    fn once(c: &mut Cur<'_>, seen: &mut Vec<String>, w: &str) -> Result<(), Bad> {
        if seen.iter().any(|s| s == w) {
            return Err(bad(format!("`{w}` is given twice"), c.here()));
        }
        seen.push(w.to_owned());
        c.i += 1;
        Ok(())
    }

    /// `CORNERSPACING {CONVEXCORNER [SAMEMASK] [CORNERONLY within | CORNERTOCORNER] [EXCEPTEOL
    /// eolWidth [EXCEPTJOGLENGTH length [EDGELENGTH edgeLength] [INCLUDELSHAPE]]] |
    /// CONCAVECORNER [MINLENGTH minLength [EXCEPTNOTCH [notchLength]]]} [EXCEPTSAMENET |
    /// EXCEPTSAMEMETAL] {WIDTH width SPACING spacing [spacing2]}... ;`
    /// (`lefTechLayerCornerSpacingParser.cpp`).
    fn p_corner(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_CORNERSPACING";
        self.first58(c, CTX, "CORNERSPACING")?;
        let corner = if self.c_eat(c, "CONVEXCORNER") {
            let same_mask = self.c_eat(c, "SAMEMASK");
            let only = if self.c_eat(c, "CORNERONLY") {
                Some(ConvexOnly::CornerOnly(self.c_num(c)?))
            } else if self.c_eat(c, "CORNERTOCORNER") {
                Some(ConvexOnly::CornerToCorner)
            } else {
                None
            };
            let except_eol = if self.c_eat(c, "EXCEPTEOL") {
                let eol_width = self.c_num(c)?;
                let mut e = ExceptEol {
                    eol_width,
                    jog_length: None,
                    edge_length: None,
                    include_l_shape: false,
                };
                if self.c_eat(c, "EXCEPTJOGLENGTH") {
                    e.jog_length = Some(self.c_num(c)?);
                    e.edge_length = self.opt_num(c, "EDGELENGTH")?;
                    e.include_l_shape = self.c_eat(c, "INCLUDELSHAPE");
                }
                Some(e)
            } else {
                None
            };
            CornerKind::Convex {
                same_mask,
                only,
                except_eol,
            }
        } else if self.c_eat(c, "CONCAVECORNER") {
            let mut min_length = None;
            let mut except_notch = None;
            if self.c_eat(c, "MINLENGTH") {
                min_length = Some(self.c_num(c)?);
                if self.c_eat(c, "EXCEPTNOTCH") {
                    except_notch = Some(self.maybe_num(c)?);
                }
            }
            CornerKind::Concave {
                min_length,
                except_notch,
            }
        } else {
            return Err(self.stray58(c, CTX));
        };
        let except_same = if self.c_eat(c, "EXCEPTSAMENET") {
            Some(ExceptSame::Net)
        } else if self.c_eat(c, "EXCEPTSAMEMETAL") {
            Some(ExceptSame::Metal)
        } else {
            None
        };
        let mut rows = Vec::new();
        while self.c_eat(c, "WIDTH") {
            let width = self.c_num(c)?;
            self.c_want(c, "SPACING")?;
            let spacing = self.c_num(c)?;
            rows.push(CornerSpacingRow {
                width,
                spacing,
                spacing2: self.maybe_num(c)?,
            });
        }
        if rows.is_empty() {
            return Err(self.stray58(c, CTX));
        }
        self.end58(c, CTX)?;
        if !sorted(rows.iter().map(|r| r.width)) {
            return Err(bad("`CORNERSPACING` widths are not ascending", c.span).into());
        }
        r.corner_spacing.push(CornerSpacing {
            corner,
            except_same,
            rows,
        });
        Ok(())
    }

    /// `WIDTHTABLE {width}... [WRONGDIRECTION] [ORTHOGONAL] ;` (LEF/DEF 5.8 p374).
    fn p_width_table(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_WIDTHTABLE";
        self.first58(c, CTX, "WIDTHTABLE")?;
        let at = c.here();
        let widths = self.c_nums(c)?;
        if widths.is_empty() {
            return Err(bad("`WIDTHTABLE` needs a width", at).into());
        }
        let wrong_direction = self.c_eat(c, "WRONGDIRECTION");
        let orthogonal = self.c_eat(c, "ORTHOGONAL");
        self.end58(c, CTX)?;
        if !sorted(widths.iter().copied()) {
            return Err(bad("`WIDTHTABLE` widths are not ascending", at).into());
        }
        r.width_tables.push(WidthTable {
            widths,
            wrong_direction,
            orthogonal,
        });
        Ok(())
    }

    /// `PITCH pitch [pitchY] [FIRSTLASTPITCH firstLastPitch] ;`
    /// (`lefTechLayerPitchRuleParser.cpp`).
    fn p_pitch(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_PITCH";
        self.first58(c, CTX, "PITCH")?;
        let pitch = self.c_num(c)?;
        let pitch_y = self.maybe_num(c)?;
        let first_last = self.opt_num(c, "FIRSTLASTPITCH")?;
        self.end58(c, CTX)?;
        if r.pitch.is_some() {
            return Err(bad("`LEF58_PITCH` is given twice", c.span).into());
        }
        r.pitch = Some(Pitch {
            pitch,
            pitch_y,
            first_last,
        });
        Ok(())
    }

    /// `RIGHTWAYONGRIDONLY [CHECKMASK] ;` (`lefTechLayerRightWayOnGridOnlyParser.cpp`).
    fn p_right_way(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_RIGHTWAYONGRIDONLY";
        self.first58(c, CTX, "RIGHTWAYONGRIDONLY")?;
        let check_mask = self.c_eat(c, "CHECKMASK");
        self.end58(c, CTX)?;
        if r.right_way_on_grid_only.is_some() {
            return Err(bad("`LEF58_RIGHTWAYONGRIDONLY` is given twice", c.span).into());
        }
        r.right_way_on_grid_only = Some(RightWayOnGridOnly { check_mask });
        Ok(())
    }

    /// `MINWIDTH minWidth [WRONGDIRECTION] ;` (`lefTechLayerMinWidthParser.cpp`). Without
    /// `WRONGDIRECTION` the rule is lost. So is one in another form, without a width above 0, and a second one: no published
    /// reference defines the property, so a file with it is no error.
    fn p_min_width(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        let at = c.span;
        let lost = |ctx| Err(Self::lost_fail(ctx, "MINWIDTH", at));
        let width = self.c_eat(c, "MINWIDTH").then(|| self.c_num(c));
        let Some(Ok(width)) = width else {
            return lost("LEF58_MINWIDTH UNREAD");
        };
        if c.done() {
            return lost("LEF58_MINWIDTH RIGHT DIRECTION");
        }
        let read = self.c_eat(c, "WRONGDIRECTION") && c.done();
        if !read || width <= 0.0 || r.wrong_way_min_width.is_some() {
            return lost("LEF58_MINWIDTH UNREAD");
        }
        r.wrong_way_min_width = Some(width);
        Ok(())
    }

    /// One rule of `LEF58_AREA` (LEF/DEF 5.8 of November 2024, p607). The clauses after the mask
    /// are alternatives; the three exceptions of the second one come in the published order.
    /// The trim layer form `LAYER ... OVERLAP` loses the rule.
    fn p_area(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_AREA";
        self.first58(c, CTX, "AREA")?;
        let mut rule = AreaRule {
            area_um2: self.c_num(c)?,
            ..AreaRule::default()
        };
        let at = c.here();
        if self.c_eat(c, "MASK") {
            let n = self.c_int(c)?;
            if n == 0 {
                return Err(bad("the mask number of `MASK` must be positive, got 0", at).into());
            }
            rule.mask = Some(n);
        }
        if self.c_eat(c, "EXCEPTMINWIDTH") {
            rule.except_min_width = Some(self.c_num(c)?);
        } else if self.c_eat(c, "RECTWIDTH") {
            rule.rect_width = Some(self.c_num(c)?);
        } else if self.c_eat(c, "EXCEPTRECTANGLE") {
            rule.except_rectangle = true;
        } else {
            let at = c.here();
            if self.c_eat(c, "EXCEPTEDGELENGTH") {
                let first = self.c_num(c)?;
                let lengths = match self.maybe_num(c)? {
                    Some(max) if max < first => {
                        return Err(
                            bad("the lengths of `EXCEPTEDGELENGTH` are not ascending", at).into(),
                        );
                    }
                    Some(max) => AreaEdgeLength {
                        min: Some(first),
                        max,
                    },
                    None => AreaEdgeLength {
                        min: None,
                        max: first,
                    },
                };
                rule.except_edge_length = Some(lengths);
            }
            let at = c.here();
            if self.c_eat(c, "EXCEPTMINSIZE") {
                let v = self.c_nums(c)?;
                if v.is_empty() || !v.len().is_multiple_of(2) {
                    return Err(bad("`EXCEPTMINSIZE` needs pairs of width and length", at).into());
                }
                rule.except_min_size = v
                    .chunks(2)
                    .map(|p| MinSize {
                        width: p[0],
                        length: p[1],
                    })
                    .collect();
            }
            if self.c_eat(c, "EXCEPTSTEP") {
                rule.except_step = Some((self.c_num(c)?, self.c_num(c)?));
            }
        }
        self.end58(c, CTX)?;
        r.area_rules.push(rule);
        Ok(())
    }

    /// One rule of `LEF58_ENCLOSUREWITHEOL` (LEF/DEF 5.8 of November 2024, p639 to 642). The
    /// clauses come in the published order.
    fn p_eol_enclosure(&self, c: &mut Cur<'_>, r: &mut Rules, own: &str) -> Result<(), Fail> {
        const CTX: &str = "LEF58_ENCLOSUREWITHEOL";
        self.first58(c, CTX, "ENCLOSUREWITHEOL")?;
        let eol_width = self.c_num(c)?;
        let mut mask = None;
        let at = c.here();
        if self.c_eat(c, "MASK") {
            let n = self.c_int(c)?;
            if n == 0 {
                return Err(bad("the mask number of `MASK` must be positive, got 0", at).into());
            }
            mask = Some(n);
        }
        let cut_within = self.opt_num(c, "CUTWITHIN")?;
        let except_no_cut = if self.c_eat(c, "EXCEPTNOCUTINOTHERMETALLENGTH") {
            Some((self.c_num(c)?, self.c_num(c)?))
        } else {
            None
        };
        let cut_class = if self.c_eat(c, "CUTCLASS") {
            let at = c.here();
            Some((self.c_word(c)?, at))
        } else {
            None
        };
        let side = if self.c_eat(c, "FROMABOVE") {
            Some(EnclosureSide::Above)
        } else if self.c_eat(c, "FROMBELOW") {
            Some(EnclosureSide::Below)
        } else {
            None
        };
        let need = if self.c_eat(c, "ENCLOSURE") {
            let enclosure = self.c_num(c)?;
            if !self.c_eat(c, "EXCEPTLINEENDSPACING") {
                return Err(if c.done() {
                    bad("`ENCLOSURE` needs `EXCEPTLINEENDSPACING`", c.span).into()
                } else {
                    self.stray58(c, CTX)
                });
            }
            EolEnclosureNeed::ExceptSpacing {
                enclosure,
                spacing: self.c_num(c)?,
            }
        } else {
            let mut pairs = Vec::new();
            while self.c_eat(c, "ENCLOSURESPACING") {
                pairs.push((self.c_num(c)?, self.c_num(c)?));
            }
            if pairs.is_empty() {
                return Err(if c.done() {
                    bad("the rule needs `ENCLOSURE` or `ENCLOSURESPACING`", c.span).into()
                } else {
                    self.stray58(c, CTX)
                });
            }
            EolEnclosureNeed::Spacings(pairs)
        };
        self.end58(c, CTX)?;
        if let Some((name, at)) = &cut_class {
            self.cut_class_beside(own, side, name, *at)?;
        }
        r.eol_enclosures.push(EolEnclosure {
            eol_width,
            mask,
            cut_within,
            except_no_cut,
            cut_class: cut_class.map(|x| x.0),
            side,
            need,
        });
        Ok(())
    }

    /// A cut layer next to the routing layer `own`, on an allowed side, defines the class
    /// `name`. The layer above may come later in the file (`Fail::Unresolved`).
    fn cut_class_beside(
        &self,
        own: &str,
        side: Option<EnclosureSide>,
        name: &str,
        at: Span,
    ) -> Result<(), Fail> {
        let layers = &self.lef.layers;
        let k = layers
            .iter()
            .position(|l| l.name == own)
            .unwrap_or(layers.len());
        let stack = |l: &&crate::Layer| l.kind == "ROUTING" || l.kind == "CUT";
        let below = layers[..k].iter().rev().find(stack);
        let above = layers.get(k + 1..).and_then(|v| v.iter().find(stack));
        let defines = |l: Option<&crate::Layer>| {
            l.is_some_and(|l| l.kind == "CUT" && l.rules.cut_classes.iter().any(|c| c.name == name))
        };
        if (side != Some(EnclosureSide::Above) && defines(below))
            || (side != Some(EnclosureSide::Below) && defines(above))
        {
            Ok(())
        } else {
            Err(Fail::Unresolved(
                format!(
                    "unknown cut class `{}` of the cut layers beside layer `{}`",
                    clip(name),
                    clip(own)
                ),
                at,
            ))
        }
    }

    /// `RECTONLY [EXCEPTNONCOREPINS] ;` (LEF/DEF 5.8 p373; the clause from
    /// `lefTechLayerRectOnlyParser.cpp`).
    fn p_rect_only(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_RECTONLY";
        self.first58(c, CTX, "RECTONLY")?;
        let except_non_core_pins = self.c_eat(c, "EXCEPTNONCOREPINS");
        self.end58(c, CTX)?;
        if r.rect_only.is_some() {
            return Err(bad("`LEF58_RECTONLY` is given twice", c.span).into());
        }
        r.rect_only = Some(RectOnly {
            except_non_core_pins,
        });
        Ok(())
    }

    /// `CUTCLASS className WIDTH viaWidth [LENGTH viaLength] [CUTS numCut] ;`
    /// (`lefTechLayerCutClassParser.cpp`).
    fn p_cut_class(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_CUTCLASS";
        self.first58(c, CTX, "CUTCLASS")?;
        let at = c.here();
        let name = self.c_word(c)?;
        self.c_want(c, "WIDTH")?;
        let width = self.c_num(c)?;
        let length = self.opt_num(c, "LENGTH")?;
        let cuts = if self.c_eat(c, "CUTS") {
            Some(self.c_int(c)?)
        } else {
            None
        };
        self.end58(c, CTX)?;
        if r.cut_classes.iter().any(|k| k.name == name) {
            return Err(bad(format!("cut class `{}` is defined twice", clip(&name)), at).into());
        }
        r.cut_classes.push(CutClass {
            name,
            width,
            length,
            cuts,
        });
        Ok(())
    }

    /// The index of a cut class of the layer.
    fn class_index(&self, c: &mut Cur<'_>, r: &Rules) -> Result<u32, Fail> {
        let at = c.here();
        let name = self.c_word(c)?;
        find_class(&name, at, &Classes::of(r))
    }

    /// A class name with an optional `SIDE` or `END`, not looked up yet.
    fn raw_class(&self, c: &mut Cur<'_>) -> Result<RawClass, Bad> {
        let at = c.here();
        let name = self.c_word(c)?;
        let edge = if self.c_eat(c, "SIDE") {
            Some(CutEdge::Side)
        } else if self.c_eat(c, "END") {
            Some(CutEdge::End)
        } else {
            None
        };
        Ok(RawClass { name, at, edge })
    }

    /// A cut class with an optional `SIDE` or `END`.
    fn class_ref(&self, c: &mut Cur<'_>, k: &Classes<'_>) -> Result<CutClassRef, Fail> {
        let raw = self.raw_class(c)?;
        raw.find(k)
    }

    /// True when a pair `class [SIDE | END] TO` starts here.
    fn at_pair(&self, c: &Cur<'_>) -> bool {
        let word = |i: usize| {
            c.toks
                .get(c.i + i)
                .and_then(|t| std::str::from_utf8(self.sc.bytes(*t)).ok())
        };
        match word(1) {
            Some("TO") => true,
            Some("SIDE" | "END") => word(2) == Some("TO"),
            _ => false,
        }
    }

    /// `{class1 TO class2}...`: at least one pair. The first class of a pair is of the layer of
    /// the table, the second of the `LAYER` of the table when it has one.
    fn class_pairs(
        &self,
        c: &mut Cur<'_>,
        own: &Classes<'_>,
        second: &Classes<'_>,
    ) -> Result<Vec<(CutClassRef, CutClassRef)>, Fail> {
        let mut out = Vec::new();
        loop {
            let a = self.class_ref(c, own)?;
            self.c_want(c, "TO")?;
            out.push((a, self.class_ref(c, second)?));
            if !self.at_pair(c) {
                return Ok(out);
            }
        }
    }

    /// `SPACINGTABLE ORTHOGONAL {WITHIN cutWithin SPACING orthoSpacing}... ;` or `SPACINGTABLE
    /// [DEFAULT defaultCutSpacing] [SAMENET | SAMEMETAL | SAMEVIA] [LAYER secondLayerName
    /// [NOSTACK] [NONZEROENCLOSURE] [EXCEPTENCLOSURE exceptEnclosure [ABOVE | BELOW]]]
    /// [CENTERTOCENTER {class1 TO class2}...] [CENTERANDEDGE
    /// [NOPRL] {class1 TO class2}...] [PRL prl [HORIZONTAL | VERTICAL] [MAXXY] {class1 TO
    /// class2 prl}...] CUTCLASS {class [SIDE | END]}... {class [SIDE | END] {- | spacing}
    /// {- | spacing}...}... ;` (`lefTechLayerCutSpacingTableParser.cpp`).
    #[allow(
        clippy::too_many_lines,
        reason = "one clause after another of one grammar"
    )]
    fn p_cut_table(&self, c: &mut Cur<'_>, r: &mut Rules, own_name: &str) -> Result<(), Fail> {
        const CTX: &str = "LEF58_SPACINGTABLE";
        self.first58(c, CTX, "SPACINGTABLE")?;
        if self.c_eat(c, "ORTHOGONAL") {
            let mut rows = Vec::new();
            while self.c_eat(c, "WITHIN") {
                let d = self.c_num(c)?;
                self.c_want(c, "SPACING")?;
                rows.push((d, self.c_num(c)?));
            }
            if rows.is_empty() {
                return Err(self.stray58(c, CTX));
            }
            self.end58(c, CTX)?;
            r.spacing_tables.push(SpacingTable::Orthogonal { rows });
            return Ok(());
        }
        let default = self.opt_num(c, "DEFAULT")?;
        let same_mask = self.c_eat(c, "SAMEMASK");
        let same = if self.c_eat(c, "SAMENET") {
            Some(CutSameKind::Net)
        } else if self.c_eat(c, "SAMEMETAL") {
            Some(CutSameKind::Metal)
        } else if self.c_eat(c, "SAMEVIA") {
            Some(CutSameKind::Via)
        } else {
            None
        };
        let layer = if self.c_eat(c, "LAYER") {
            let layer = self.c_word(c)?;
            let no_stack = self.c_eat(c, "NOSTACK");
            let non_zero_enclosure = self.c_eat(c, "NONZEROENCLOSURE");
            let at = c.here();
            let except_enclosure = if self.c_eat(c, "EXCEPTENCLOSURE") {
                let enclosure = self.c_num(c)?;
                if enclosure < 0.0 {
                    return Err(bad("`EXCEPTENCLOSURE` needs a value of 0 or more", at).into());
                }
                let side = if self.c_eat(c, "ABOVE") {
                    Some(EnclosureSide::Above)
                } else if self.c_eat(c, "BELOW") {
                    Some(EnclosureSide::Below)
                } else {
                    None
                };
                Some(CutExceptEnclosure { enclosure, side })
            } else {
                None
            };
            Some(CutTableLayer {
                layer,
                no_stack,
                non_zero_enclosure,
                except_enclosure,
            })
        } else {
            None
        };
        // The columns and the first class of a pair are classes of this layer; the rows and the
        // second class of a pair are classes of the `LAYER` of the table, as the checker of the
        // reference router reads them (`io.cpp`, the first column against the first row).
        let mut own = Classes::of(r);
        own.all = layer.is_some();
        let second_layer = layer.as_ref().map(|l| l.layer.as_str());
        let mut second = match second_layer {
            // A table between a layer and itself reads both sets of classes from this layer.
            Some(name) if name == own_name => Classes::of(r),
            Some(name) => Classes {
                list: self
                    .lef
                    .layers
                    .iter()
                    .find(|l| l.name == name)
                    .map(|l| l.rules.cut_classes.as_slice()),
                layer: Some(name),
                all: false,
            },
            None => Classes::of(r),
        };
        second.all = layer.is_some();
        let center_to_center = if self.c_eat(c, "CENTERTOCENTER") {
            self.class_pairs(c, &own, &second)?
        } else {
            Vec::new()
        };
        let center_and_edge = if self.c_eat(c, "CENTERANDEDGE") {
            let no_prl = self.c_eat(c, "NOPRL");
            Some((no_prl, self.class_pairs(c, &own, &second)?))
        } else {
            None
        };
        let prl = if self.c_eat(c, "PRL") {
            let at = c.here();
            let use_default = self.c_peek(c) == Some("USEDEFAULT");
            let prl = if self.c_eat(c, "USEDEFAULT") {
                // The run length of a table without a `PRL` clause: the second spacing applies
                // when the cuts have a parallel edge overlap greater than 0 (LEF/DEF 5.8 of
                // November 2024, p406 and p403; 6.0 p410).
                c.events.push(Event::Default(
                    CTX,
                    "USEDEFAULT",
                    at,
                    "`PRL USEDEFAULT` takes the default run length 0: the second spacing applies \
                     to the class pairs without a `ccPrl` when the cuts have a parallel edge \
                     overlap greater than 0"
                        .to_owned(),
                ));
                0.0
            } else {
                self.c_num(c)?
            };
            let horizontal = if self.c_eat(c, "HORIZONTAL") {
                Some(true)
            } else if self.c_eat(c, "VERTICAL") {
                Some(false)
            } else {
                None
            };
            let max_xy = self.c_eat(c, "MAXXY");
            let mut pairs = Vec::new();
            while self.at_pair(c) {
                let from = self.class_ref(c, &own)?;
                self.c_want(c, "TO")?;
                let to = self.class_ref(c, &second)?;
                let run = self.c_num(c)?;
                // The direction of one pair: the run length is measured along it only. Without
                // it the pair also counts the other direction, so the table is stricter.
                for w in ["HORIZONTAL", "VERTICAL"] {
                    let at = c.here();
                    if self.c_eat(c, w) {
                        Self::lose(c, PRL_PAIR, w, at)?;
                    }
                }
                pairs.push((from, to, run));
            }
            // `USEDEFAULT` is given only along with the `ccPrl` of a class pair (LEF/DEF 5.8 of
            // November 2024, p406).
            if use_default && pairs.is_empty() {
                return Err(Fail::Bad(bad(
                    "`PRL USEDEFAULT` needs a `class1 TO class2 ccPrl` pair",
                    at,
                )));
            }
            Some(CutTablePrl {
                prl,
                horizontal,
                max_xy,
                pairs,
            })
        } else {
            None
        };
        if !self.c_eat(c, "CUTCLASS") {
            return Err(self.stray58(c, CTX));
        }
        // The column classes and the first row class are all names; the first `-` or number
        // ends them, and its row class is the last name.
        let mut heads = Vec::new();
        while self.c_peek(c).is_some_and(|w| !is_entry(w)) {
            heads.push(self.raw_class(c)?);
        }
        let Some(first_row) = heads.pop() else {
            return Err(bad("`CUTCLASS` needs the column classes", c.here()).into());
        };
        if heads.is_empty() {
            return Err(bad("`CUTCLASS` needs a column class and a row", c.here()).into());
        }
        let cols = heads
            .iter()
            .map(|h| h.find(&own))
            .collect::<Result<Vec<_>, _>>()?;
        let mut rows = vec![first_row.find(&second)?];
        let mut entries = Vec::new();
        loop {
            for _ in 0..cols.len() {
                let spacing1 = self.entry(c)?;
                let spacing2 = self.entry(c)?;
                entries.push(CutTableEntry { spacing1, spacing2 });
            }
            if c.done() {
                break;
            }
            rows.push(self.class_ref(c, &second)?);
        }
        r.cut_spacing_tables.push(CutSpacingTable {
            default,
            same,
            same_mask,
            layer,
            center_to_center,
            center_and_edge,
            prl,
            cols,
            rows,
            entries,
        });
        Ok(())
    }

    /// `-` or a spacing of a cut table row.
    fn entry(&self, c: &mut Cur<'_>) -> Result<Option<f64>, Bad> {
        if self.c_eat(c, "-") {
            return Ok(None);
        }
        if c.done() || !self.c_at_num(c) {
            return Err(bad("a cut table row has too few entries", c.here()));
        }
        Ok(Some(self.c_num(c)?))
    }

    /// `ENCLOSURE [CUTCLASS className] [ABOVE | BELOW] {EOL eolWidth [MINLENGTH minLength]
    /// [EOLONLY] [SHORTEDGEONEOL] overhang1 overhang2 | overhang1 overhang2 | END overhang1
    /// SIDE overhang2} [WIDTH minWidth [EXCEPTEXTRACUT cutWithin [PRL | NOSHAREDEDGE]]] ;`
    /// (`lefTechLayerCutEnclosureParser.cpp`).
    fn p_enclosure(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_ENCLOSURE";
        self.first58(c, CTX, "ENCLOSURE")?;
        let cut_class = if self.c_eat(c, "CUTCLASS") {
            Some(self.class_index(c, r)?)
        } else {
            None
        };
        let side = if self.c_eat(c, "ABOVE") {
            Some(EnclosureSide::Above)
        } else if self.c_eat(c, "BELOW") {
            Some(EnclosureSide::Below)
        } else {
            None
        };
        let kind = if self.c_eat(c, "EOL") {
            let eol_width = self.c_num(c)?;
            let min_length = self.opt_num(c, "MINLENGTH")?;
            let eol_only = self.c_eat(c, "EOLONLY");
            let short_edge_on_eol = self.c_eat(c, "SHORTEDGEONEOL");
            CutEnclosureKind::Eol {
                eol_width,
                min_length,
                eol_only,
                short_edge_on_eol,
                overhang1: self.c_num(c)?,
                overhang2: self.c_num(c)?,
            }
        } else if self.c_eat(c, "END") {
            let end = self.c_num(c)?;
            self.c_want(c, "SIDE")?;
            CutEnclosureKind::EndSide {
                end,
                side: self.c_num(c)?,
            }
        } else if self.c_at_num(c) {
            CutEnclosureKind::Plain {
                overhang1: self.c_num(c)?,
                overhang2: self.c_num(c)?,
            }
        } else {
            return Err(self.stray58(c, CTX));
        };
        // Part of the cut has no enclosure requirement; the model has no such clause, so the
        // whole cut needs the enclosure and the rule is stricter.
        let at = c.here();
        if self.c_peek(c) == Some("HOLLOW") {
            // The grammar has `HOLLOW` after the overhangs, not after `EOL`.
            if matches!(kind, CutEnclosureKind::Eol { .. }) {
                return Err(Fail::Bad(bad(
                    "`HOLLOW` does not fit here in `LEF58_ENCLOSURE`",
                    c.here(),
                )));
            }
            self.c_eat(c, "HOLLOW");
            if !self.c_eat(c, "HORIZONTAL") && !self.c_eat(c, "VERTICAL") {
                return Err(bad("expected `HORIZONTAL` or `VERTICAL`", c.here()).into());
            }
            self.c_num(c)?;
            Self::lose(c, CTX, "HOLLOW", at)?;
        }
        let width = if self.c_eat(c, "WIDTH") {
            let width = self.c_num(c)?;
            let except_extra_cut = self.opt_num(c, "EXCEPTEXTRACUT")?;
            let prl = if except_extra_cut.is_none() {
                None
            } else if self.c_eat(c, "PRL") {
                Some(true)
            } else if self.c_eat(c, "NOSHAREDEDGE") {
                Some(false)
            } else {
                None
            };
            Some(CutEnclosureWidth {
                width,
                except_extra_cut,
                prl,
            })
        } else {
            None
        };
        self.end58(c, CTX)?;
        r.cut_enclosure.push(CutEnclosure {
            cut_class,
            side,
            kind,
            width,
        });
        Ok(())
    }
}

/// A class name read from a table, before it is looked up.
struct RawClass {
    name: String,
    at: Span,
    edge: Option<CutEdge>,
}

impl RawClass {
    fn find(&self, k: &Classes<'_>) -> Result<CutClassRef, Fail> {
        Ok(CutClassRef {
            class: find_table_class(&self.name, self.at, k)?,
            edge: self.edge,
        })
    }
}

/// The cut classes a name is looked up in: those of a layer, or none yet when the layer is not
/// read (`list` is `None`).
struct Classes<'a> {
    list: Option<&'a [CutClass]>,
    /// The name of the layer when it is not the layer of the rule.
    layer: Option<&'a str>,
    /// `ALL` is read: the table has a `LAYER`.
    all: bool,
}

impl<'a> Classes<'a> {
    fn of(r: &'a Rules) -> Self {
        Self {
            list: Some(&r.cut_classes),
            layer: None,
            all: false,
        }
    }
}

/// The index of the class `name`. A class that is not there may be defined later in the file
/// (`Fail::Unresolved`).
fn find_class(name: &str, at: Span, k: &Classes<'_>) -> Result<u32, Fail> {
    let shown = clip(name);
    let msg = |why: &str| match k.layer {
        Some(l) => format!("unknown cut class `{shown}` of layer `{}`{why}", clip(l)),
        None => format!("unknown cut class `{shown}`{why}"),
    };
    let Some(list) = k.list else {
        return Err(Fail::Unresolved(msg(": the layer is not defined"), at));
    };
    list.iter()
        .position(|c| c.name == name)
        .and_then(|i| u32::try_from(i).ok())
        .ok_or_else(|| Fail::Unresolved(msg(""), at))
}

/// The index of a class named in a cut table. `ALL` stands for every class of a layer that has
/// no cut class of its own (LEF/DEF 5.8 of November 2024, p404): [`CutClassRef::ALL`] in a
/// table with a `LAYER`; a table without one that uses it is lost. A class named `ALL` in the
/// file is that class. Whether the layer of an `ALL` has no class is judged by the reader of the
/// rule (`sc-drc`): a class can come later in the file.
fn find_table_class(name: &str, at: Span, k: &Classes<'_>) -> Result<u32, Fail> {
    match find_class(name, at, k) {
        Err(Fail::Unresolved(..)) if name == "ALL" && k.all && k.list.is_some() => {
            Ok(CutClassRef::ALL)
        }
        Err(Fail::Unresolved(..)) if name == "ALL" => constructs::find("LEF58_SPACINGTABLE", "ALL")
            .map_or_else(
                || Err(Fail::Unknown("LEF58_SPACINGTABLE", clip(name), at)),
                |row| Err(Fail::Lost("LEF58_SPACINGTABLE", row, at)),
            ),
        res => res,
    }
}

/// True for `-` or a number: an entry of a cut table row.
fn is_entry(w: &str) -> bool {
    w == "-" || num::parse_f64(w).is_some()
}

/// True when the values are ascending (equal neighbours allowed).
fn sorted(v: impl IntoIterator<Item = f64>) -> bool {
    let mut prev = f64::NEG_INFINITY;
    for x in v {
        if x < prev {
            return false;
        }
        prev = x;
    }
    true
}

#[cfg(test)]
#[path = "lef58_tests.rs"]
mod tests;
