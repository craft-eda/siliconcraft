//! The routing rules in `LEF58_*` layer properties.
//!
//! A property value is a string that holds one or more rule statements, each closed by `;`.
//! The reader splits the string into words with file offsets and reads each statement by the
//! grammar of its property. The LEF/DEF 5.8 reference gives the grammar of `LEF58_TYPE`,
//! `LEF58_WIDTHTABLE` and `LEF58_RECTONLY` (p312, p374, p373); it does not define the other
//! properties, and their grammar is that of the parsers of the reference router's database
//! (`OpenROAD` `src/odb/src/lefin`, the commit pinned in `nix/openroad-rev.nix`), one file per
//! property. Each clause has a row in the construct table under the property name: a clause
//! the library does not model drops its statement with a "rule lost" note (`LEF0003`), an
//! unknown word drops it with `LEF0004`, and a bad value is `LEF0005`.

use sc_db::library::{
    ConvexOnly, CornerKind, CornerSpacing, CornerSpacingRow, CutClass, CutClassRef, CutEdge,
    CutEnclosure, CutEnclosureKind, CutEnclosureWidth, CutSameKind, CutSpacingTable, CutTableEntry,
    CutTableLayer, CutTablePrl, EnclosureSide, EolEncloseCut, EolEndToEnd, EolKeepOut, EolLength,
    EolParallelEdge, EolSpacing, ExceptEol, ExceptSame, Pitch, RectOnly, RightWayOnGridOnly,
    SpacingTable, WidthTable,
};

use super::super::{Bad, Frame, Reader, bad, clip};
use super::{Cur, Fail, Rules};
use crate::coverage::Support;
use crate::lef::constructs;
use crate::lef::scan::{Kind, Tok};
use crate::{Span, num};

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

/// The kind of layer a property is on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum On {
    Routing,
    Cut,
    Other,
}

impl Reader<'_> {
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
            let res = self.lef58_stmt(name, on, stmt, span);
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
        let res = self.lef58_stmt(name, on, &toks[start..], span);
        self.settle(res)
    }

    fn lef58_stmt(
        &mut self,
        name: &'static str,
        on: On,
        stmt: &[Tok],
        span: Span,
    ) -> Result<(), Fail> {
        let base = name
            .strip_prefix("LEF58_")
            .or_else(|| name.strip_prefix("LEF_CDN_"))
            .unwrap_or(name);
        let need = |want: On, what: &str| -> Result<(), Fail> {
            if on == want {
                Ok(())
            } else {
                Err(bad(format!("`{name}` is only valid on a `{what}` layer"), span).into())
            }
        };
        // Forms of a property name that belong to the other layer kind are lost as a whole.
        let lost_form = match (base, on) {
            ("SPACING", On::Cut) => Some(("LEF58_SPACING CUT", "SPACING")),
            ("SPACINGTABLE", On::Routing) => Some(("LEF58_SPACINGTABLE ROUTING", "SPACINGTABLE")),
            _ => None,
        };
        if let Some((ctx, kw)) = lost_form
            && let Some(row) = constructs::find(ctx, kw)
        {
            return Err(Fail::Lost(ctx, row, span));
        }
        match base {
            "TYPE" => {}
            "SPACING" | "EOLKEEPOUT" | "CORNERSPACING" | "WIDTHTABLE" | "PITCH"
            | "RIGHTWAYONGRIDONLY" | "RECTONLY" => need(On::Routing, "ROUTING")?,
            _ => need(On::Cut, "CUT")?,
        }
        let mut rules = match self.stack.last_mut() {
            Some(Frame::Layer(l)) => std::mem::take(&mut l.rules),
            _ => return Ok(()),
        };
        let c = &mut Cur::new(stmt, span);
        let res = match base {
            "TYPE" => self.p_type(c, &mut rules),
            "SPACING" => self.p_eol(c, &mut rules),
            "EOLKEEPOUT" => self.p_keepout(c, &mut rules),
            "CORNERSPACING" => self.p_corner(c, &mut rules),
            "WIDTHTABLE" => self.p_width_table(c, &mut rules),
            "PITCH" => self.p_pitch(c, &mut rules),
            "RIGHTWAYONGRIDONLY" => self.p_right_way(c, &mut rules),
            "RECTONLY" => self.p_rect_only(c, &mut rules),
            "CUTCLASS" => self.p_cut_class(c, &mut rules),
            "SPACINGTABLE" => self.p_cut_table(c, &mut rules),
            _ => self.p_enclosure(c, &mut rules),
        };
        if let Some(Frame::Layer(l)) = self.stack.last_mut() {
            l.rules = rules;
        }
        res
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

    /// `EOLKEEPOUT eolWidth EXTENSION backwardExt sideExt forwardExt [EXCEPTWITHIN low high]
    /// [CORNERONLY] ;` (`lefTechLayerEolKeepOutRuleParser.cpp`).
    fn p_keepout(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
        const CTX: &str = "LEF58_EOLKEEPOUT";
        self.first58(c, CTX, "EOLKEEPOUT")?;
        let eol_width = self.c_num(c)?;
        self.c_want(c, "EXTENSION")?;
        let (backward, side, forward) = (self.c_num(c)?, self.c_num(c)?, self.c_num(c)?);
        let except_within = if self.c_eat(c, "EXCEPTWITHIN") {
            Some((self.c_num(c)?, self.c_num(c)?))
        } else {
            None
        };
        let corner_only = self.c_eat(c, "CORNERONLY");
        self.end58(c, CTX)?;
        r.eol_keepout.push(EolKeepOut {
            eol_width,
            backward,
            side,
            forward,
            except_within,
            corner_only,
        });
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
        r.cut_classes
            .iter()
            .position(|k| k.name == name)
            .and_then(|i| u32::try_from(i).ok())
            .ok_or_else(|| bad(format!("unknown cut class `{}`", clip(&name)), at).into())
    }

    /// A cut class with an optional `SIDE` or `END`.
    fn class_ref(&self, c: &mut Cur<'_>, r: &Rules) -> Result<CutClassRef, Fail> {
        let class = self.class_index(c, r)?;
        let edge = if self.c_eat(c, "SIDE") {
            Some(CutEdge::Side)
        } else if self.c_eat(c, "END") {
            Some(CutEdge::End)
        } else {
            None
        };
        Ok(CutClassRef { class, edge })
    }

    /// `{class1 TO class2}...`: at least one pair.
    fn class_pairs(
        &self,
        c: &mut Cur<'_>,
        r: &Rules,
    ) -> Result<Vec<(CutClassRef, CutClassRef)>, Fail> {
        let mut out = Vec::new();
        loop {
            let a = self.class_ref(c, r)?;
            self.c_want(c, "TO")?;
            out.push((a, self.class_ref(c, r)?));
            if self
                .c_peek(c)
                .is_none_or(|w| r.cut_classes.iter().all(|k| k.name != w))
            {
                return Ok(out);
            }
        }
    }

    /// `SPACINGTABLE ORTHOGONAL {WITHIN cutWithin SPACING orthoSpacing}... ;` or `SPACINGTABLE
    /// [DEFAULT defaultCutSpacing] [SAMENET | SAMEMETAL | SAMEVIA] [LAYER secondLayerName
    /// [NOSTACK] [NONZEROENCLOSURE]] [CENTERTOCENTER {class1 TO class2}...] [CENTERANDEDGE
    /// [NOPRL] {class1 TO class2}...] [PRL prl [HORIZONTAL | VERTICAL] [MAXXY] {class1 TO
    /// class2 prl}...] CUTCLASS {class [SIDE | END]}... {class [SIDE | END] {- | spacing}
    /// {- | spacing}...}... ;` (`lefTechLayerCutSpacingTableParser.cpp`).
    #[allow(
        clippy::too_many_lines,
        reason = "one clause after another of one grammar"
    )]
    fn p_cut_table(&self, c: &mut Cur<'_>, r: &mut Rules) -> Result<(), Fail> {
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
            Some(CutTableLayer {
                layer,
                no_stack: self.c_eat(c, "NOSTACK"),
                non_zero_enclosure: self.c_eat(c, "NONZEROENCLOSURE"),
            })
        } else {
            None
        };
        let center_to_center = if self.c_eat(c, "CENTERTOCENTER") {
            self.class_pairs(c, r)?
        } else {
            Vec::new()
        };
        let center_and_edge = if self.c_eat(c, "CENTERANDEDGE") {
            let no_prl = self.c_eat(c, "NOPRL");
            Some((no_prl, self.class_pairs(c, r)?))
        } else {
            None
        };
        let prl = if self.c_eat(c, "PRL") {
            let prl = self.c_num(c)?;
            let horizontal = if self.c_eat(c, "HORIZONTAL") {
                Some(true)
            } else if self.c_eat(c, "VERTICAL") {
                Some(false)
            } else {
                None
            };
            let max_xy = self.c_eat(c, "MAXXY");
            let mut pairs = Vec::new();
            while self
                .c_peek(c)
                .is_some_and(|w| r.cut_classes.iter().any(|k| k.name == w))
            {
                let a = self.class_ref(c, r)?;
                self.c_want(c, "TO")?;
                let b = self.class_ref(c, r)?;
                pairs.push((a, b, self.c_num(c)?));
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
            heads.push(self.class_ref(c, r)?);
        }
        let Some(first_row) = heads.pop() else {
            return Err(bad("`CUTCLASS` needs the column classes", c.here()).into());
        };
        if heads.is_empty() {
            return Err(bad("`CUTCLASS` needs a column class and a row", c.here()).into());
        }
        let cols = heads;
        let mut rows = vec![first_row];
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
            rows.push(self.class_ref(c, r)?);
        }
        r.cut_spacing_tables.push(CutSpacingTable {
            default,
            same,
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
