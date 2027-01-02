//! The typed LEF reader.
//!
//! The reader is a loop over tokens with an explicit stack. LEF nesting is bounded by the
//! grammar (`MACRO > PIN > PORT`), so the stack never holds more than three entries: a block
//! opener in the wrong context is a syntax error.

use std::collections::BTreeMap;

use craft_api::diag::{Code, Diagnostic};

use crate::codes::{
    LEF0001, LEF0002, LEF0003, LEF0004, LEF0005, LEF0006, LEF0007, LEF0008, LEF0009, LEF0010,
    LEF0014, LEF0016,
};
use crate::constructs;
use crate::coverage::{Support, Tally};
use crate::folds::Folds;
use crate::lefdef::Version;
use crate::model::{
    Layer, LayerMaskShift, Lef, Macro, NonDefault, Pin, PolygonShape, PortEnd, Shape, Site, Stmts,
    Via, ViaRule,
};
use crate::scan::{Kind, Scanner, Tok};
use crate::{LayerRules, NdrLayer, NonDefaultRule, PinAntenna};
use crate::{ReadResult, Span, Spanned, check_len, num};

#[path = "rules.rs"]
mod rules;

/// The longest construct name kept in a folded warning.
const MAX_NAME: usize = 64;

/// The names of the layer mask shift property (6.0 renamed it).
const MASK_SHIFT: [&str; 2] = ["LEF58_LAYERMASKSHIFT", "LEF_CDN_LAYERMASKSHIFT"];

/// The pin property of the Must Join All Ports Rule, by its 5.8 and its 6.0 name.
const MUST_JOIN: [&str; 2] = ["LEF58_MUSTJOINALLPORTS", "LEF_CDN_MUSTJOINALLPORTS"];

/// The pin property of the Via In Pin Only Rule, by its 5.8 and its 6.0 name.
const VIA_IN_PIN: [&str; 2] = ["LEF58_VIAINPINONLY", "LEF_CDN_VIAINPINONLY"];

/// Block openers of every context.
const OPENERS: &[&str] = &[
    "UNITS",
    "PROPERTYDEFINITIONS",
    "SITE",
    "LAYER",
    "VIA",
    "VIARULE",
    "NONDEFAULTRULE",
    "SPACING",
    "MACRO",
    "BEGINEXT",
    "ARRAY",
    "IRDROP",
    "NOISETABLE",
    "CORRECTIONTABLE",
    "DENSITY",
    "TIMING",
    "PIN",
    "OBS",
    "PORT",
];

/// True when `kw` (upper case) is a keyword that can start an item in `ctx`.
fn is_keyword(ctx: &str, kw: &str) -> bool {
    kw == "END"
        || opens(ctx, kw)
        || OPENERS.contains(&kw)
        || constructs::find(ctx, kw).is_some()
        || (ctx == "VIARULE" && constructs::find("VIARULE LAYER", kw).is_some())
}

/// True when `kw` opens a block inside `ctx`.
fn opens(ctx: &str, kw: &str) -> bool {
    match ctx {
        "top" => matches!(
            kw,
            "UNITS"
                | "PROPERTYDEFINITIONS"
                | "SITE"
                | "LAYER"
                | "VIA"
                | "VIARULE"
                | "NONDEFAULTRULE"
                | "SPACING"
                | "MACRO"
                | "BEGINEXT"
                | "ARRAY"
                | "IRDROP"
                | "NOISETABLE"
                | "CORRECTIONTABLE"
        ),
        "MACRO" => matches!(kw, "PIN" | "OBS" | "DENSITY" | "TIMING"),
        "PIN" => kw == "PORT",
        "NONDEFAULTRULE" => matches!(kw, "LAYER" | "VIA"),
        _ => false,
    }
}

/// A block under construction.
enum Frame {
    Units(usize),
    Site {
        site: Site,
        has_size: bool,
    },
    Layer(Box<Layer>),
    Macro(Macro),
    Pin(Pin),
    Port {
        layer: Option<String>,
        start: usize,
    },
    Obs {
        layer: Option<String>,
        /// The value of the `SPACING` clause of the current `LAYER`.
        spacing: Option<f64>,
        start: usize,
    },
    Via(Via),
    ViaRule(ViaRule),
    Ndr(Box<NonDefault>),
    NdrLayer {
        name: String,
        width: Option<f64>,
        spacing: Option<f64>,
        wire_extension: Option<f64>,
        span: Span,
    },
}

impl Frame {
    /// The context name used in the construct table.
    fn context(&self) -> &'static str {
        match self {
            Frame::Units(_) => "UNITS",
            Frame::Site { .. } => "SITE",
            Frame::Layer(_) => "LAYER",
            Frame::Macro(_) => "MACRO",
            Frame::Pin(_) => "PIN",
            Frame::Port { .. } => "PORT",
            Frame::Obs { .. } => "OBS",
            Frame::Via(_) => "VIA",
            Frame::ViaRule(r) if r.generate => "VIARULE GENERATE",
            Frame::ViaRule(_) => "VIARULE",
            Frame::Ndr(_) => "NONDEFAULTRULE",
            Frame::NdrLayer { .. } => "NONDEFAULTRULE LAYER",
        }
    }

    fn start(&self) -> usize {
        match self {
            Frame::Units(s) | Frame::Port { start: s, .. } | Frame::Obs { start: s, .. } => *s,
            Frame::Site { site, .. } => site.span.range().start,
            Frame::Layer(l) => l.span.range().start,
            Frame::Macro(m) => m.span.range().start,
            Frame::Pin(p) => p.span.range().start,
            Frame::Via(v) => v.span.range().start,
            Frame::ViaRule(r) => r.span.range().start,
            Frame::Ndr(n) => n.span.range().start,
            Frame::NdrLayer { span, .. } => span.range().start,
        }
    }
}

/// The `VERSION` a file declares, as far as the version checks are concerned.
enum Declared {
    /// No `VERSION` statement (yet).
    Nothing,
    /// A version the checks know.
    Checked(Version),
    /// Another version: the text and the span of the statement.
    Other(String, Span),
}

/// The reader stopped at a syntax error (already reported).
struct Halt;

type Flow = Result<(), Halt>;

/// A problem with one statement.
struct Bad {
    code: Code,
    why: String,
    span: Span,
}

fn bad(why: impl Into<String>, span: Span) -> Bad {
    Bad {
        code: LEF0005,
        why: why.into(),
        span,
    }
}

fn short(b: &[u8]) -> String {
    String::from_utf8_lossy(b).chars().take(MAX_NAME).collect()
}

struct Reader<'a> {
    sc: Scanner<'a>,
    file: &'a str,
    lef: Lef,
    stack: Vec<Frame>,
    diags: Vec<Diagnostic>,
    tally: Tally,
    args: Vec<Tok>,
    /// Set by `skip_stmt` when the skipped statement has an `ITERATE` word.
    saw_iterate: bool,
    done: bool,
    declared: Declared,
    /// Version warnings (`LEF0007`) and pin rules that 6.0 ignores (`LEF0010`).
    folds: Folds,
    /// Constructs with a version range met while no version is checked, by (context, name):
    /// the count and the first span. A later `VERSION` checks them. The keys come from the
    /// version table, so the map stays small.
    pending: BTreeMap<(String, String), (u64, Span)>,
    /// The tokens of the statement `skip_stmt` skipped last.
    skipped: Vec<Tok>,
    /// The `LEF58_*` rules that wait for a class or a layer defined later in the file.
    later58: Vec<rules::Later>,
}

impl<'a> Reader<'a> {
    fn new(src: &'a [u8], file: &'a str) -> Self {
        Self {
            sc: Scanner::new(src, file),
            file,
            lef: Lef::default(),
            stack: Vec::new(),
            diags: Vec::new(),
            tally: Tally::new(),
            args: Vec::new(),
            saw_iterate: false,
            done: false,
            declared: Declared::Nothing,
            folds: Folds::default(),
            pending: BTreeMap::new(),
            skipped: Vec::new(),
            later58: Vec::new(),
        }
    }

    /// Warns about a construct that the declared version does not define. Without a checked
    /// version, counts the construct for one note at the end.
    fn version_check(&mut self, ctx: &str, name: &str, span: Span) {
        let Some((first, removed)) = constructs::introduced(ctx, name) else {
            return;
        };
        let Declared::Checked(declared) = self.declared else {
            self.pending
                .entry((ctx.to_owned(), name.to_owned()))
                .or_insert((0, span))
                .0 += 1;
            return;
        };
        self.warn_outside(declared, (first, removed), ctx, name, span);
    }

    /// Warns (`LEF0007`) when `declared` is outside `range`.
    fn warn_outside(
        &mut self,
        declared: Version,
        range: (Version, Option<Version>),
        ctx: &str,
        name: &str,
        span: Span,
    ) {
        if let Some((why, limit)) = crate::lefdef::outside(declared, range.0, range.1) {
            self.folds.add(LEF0007, ctx, name, span, || {
                format!(
                    "`{name}` in `{ctx}` is {why} LEF {} but the file declares VERSION {}",
                    limit.as_str(),
                    declared.as_str()
                )
            });
        }
    }

    /// One note when constructs with a version range were not checked: the file declares no
    /// version (`LEF0008`) or one the checks do not know (`LEF0009`).
    fn unchecked_note(&self) -> Option<Diagnostic> {
        let count: u64 = self.pending.values().map(|(n, _)| n).sum();
        let first = self
            .pending
            .values()
            .map(|(_, s)| *s)
            .min_by_key(|s| s.start)?;
        let times = crate::coverage::times(count);
        let d = match &self.declared {
            Declared::Checked(_) => return None,
            Declared::Nothing => Diagnostic::new(
                LEF0008,
                format!(
                    "the file has no VERSION; constructs that only some versions define are not checked ({times})"
                ),
            )
            .at(first.loc(self.file)),
            Declared::Other(text, span) => Diagnostic::new(
                LEF0009,
                format!(
                    "VERSION {} is not one of the checked versions (5.7, 5.8, 6.0); constructs that only some versions define are not checked ({times})",
                    clip(text)
                ),
            )
            .at(span.loc(self.file)),
        };
        Some(d.with_payload(serde_json::json!({ "count": count })))
    }

    /// Checks the clauses of a skipped `VIA [PROPERTY {name value} ...] [MASK n] ...` in a
    /// port or obstruction against the declared version.
    fn via_versions(&mut self, ctx: &str) {
        let vctx = if ctx == "PORT" { "PORT VIA" } else { "OBS VIA" };
        let toks = std::mem::take(&mut self.skipped);
        let is = |sc: &Scanner<'_>, t: Option<&Tok>, w: &[u8]| {
            t.is_some_and(|t| t.kind == Kind::Word && sc.bytes(*t) == w)
        };
        let mut i = 0;
        if is(&self.sc, toks.first(), b"PROPERTY") {
            self.version_check(vctx, "PROPERTY", toks[0].span());
            // Pairs of a name and a value; a pair starts with a name, not a number or a clause.
            i = 1;
            while i + 1 < toks.len() {
                i += 2;
                let Some(t) = toks.get(i) else { break };
                let b = self.sc.bytes(*t);
                let name = t.kind == Kind::Word
                    && b != b"MASK"
                    && b != b"ITERATE"
                    && std::str::from_utf8(b).is_ok_and(|w| num::parse_f64(w).is_none());
                if !name {
                    break;
                }
            }
        }
        if is(&self.sc, toks.get(i), b"MASK") {
            self.version_check(vctx, "MASK", toks[i].span());
        }
        self.skipped = toks;
    }

    fn ctx(&self) -> &'static str {
        self.stack.last().map_or("top", Frame::context)
    }

    fn report(&mut self, b: Bad) {
        self.diags
            .push(Diagnostic::new(b.code, b.why).at(b.span.loc(self.file)));
    }

    fn syntax(&mut self, why: impl Into<String>, span: Span) -> Halt {
        self.diags
            .push(Diagnostic::new(LEF0001, why).at(span.loc(self.file)));
        Halt
    }

    fn next(&mut self) -> Result<Option<Tok>, Halt> {
        self.sc.next_tok().map_err(|d| {
            self.diags.push(d);
            Halt
        })
    }

    fn peek(&mut self) -> Result<Option<Tok>, Halt> {
        self.sc.peek().map_err(|d| {
            self.diags.push(d);
            Halt
        })
    }

    fn run(&mut self) -> Flow {
        while !self.done {
            let Some(k) = self.next()? else {
                return self.eof();
            };
            self.item(k)?;
        }
        Ok(())
    }

    fn eof(&mut self) -> Flow {
        let Some(f) = self.stack.last() else {
            return Ok(());
        };
        let (name, start) = (f.context(), f.start());
        Err(self.syntax(
            format!("missing END for `{name}`"),
            Span::from_range(start, self.sc.len()),
        ))
    }

    /// One statement or block that starts with `k`.
    fn item(&mut self, k: Tok) -> Flow {
        if k.kind == Kind::Semi {
            return Err(self.syntax("unexpected `;`", k.span()));
        }
        let ctx = self.ctx();
        let raw = self.sc.bytes(k);
        let kw = if k.kind == Kind::Word {
            std::str::from_utf8(raw).ok()
        } else {
            None
        };
        let Some(kw) = kw else {
            self.tally.unknown(LEF0004, ctx, &short(raw), k.span());
            return self.skip_stmt(k, ctx).map(|_| ());
        };
        // Keywords are case insensitive (LEF/DEF 6.0 reference p7, "Typographic and Syntax
        // Conventions"): a statement keyword in another case is read as its upper-case form.
        let upper;
        let kw = if kw.bytes().any(|b| b.is_ascii_lowercase()) {
            upper = kw.to_ascii_uppercase();
            if is_keyword(ctx, &upper) {
                upper.as_str()
            } else {
                kw
            }
        } else {
            kw
        };
        if kw == "END" {
            return self.end(k);
        }
        self.version_check(ctx, kw, k.span());
        if kw == "PROPERTY"
            && let Some(t) = self.peek()?
            && t.kind == Kind::Word
            && let Ok(prop) = std::str::from_utf8(self.sc.bytes(t))
        {
            self.version_check("PROPERTY", prop, t.span());
        }
        if opens(ctx, kw) {
            return self.open(ctx, kw, k);
        }
        // The wire clauses of a via rule without `GENERATE` belong to its last `LAYER`.
        let ctx = if ctx == "VIARULE" && matches!(kw, "DIRECTION" | "WIDTH") {
            "VIARULE LAYER"
        } else {
            ctx
        };
        // `TOPOFSTACKONLY` is a lone keyword without `;` (Si2 lef.y, rule via_other_option).
        if ctx == "VIA"
            && kw == "TOPOFSTACKONLY"
            && let Some(row) = constructs::find(ctx, kw)
        {
            self.tally.ignored(LEF0003, ctx, kw, k.span(), row.note);
            return Ok(());
        }
        match constructs::find(ctx, kw) {
            Some(row) => match row.support {
                Support::Supported => {
                    let semi = self.collect(k, ctx, !rules::rule_stmt(ctx, kw))?;
                    self.stmt(ctx, kw, Span::from_range(k.start, semi.end));
                    Ok(())
                }
                Support::Ignored | Support::Warned => {
                    let semi = self.skip_stmt(k, ctx)?;
                    if kw == "VIA" && matches!(ctx, "PORT" | "OBS") {
                        self.via_versions(ctx);
                    }
                    if let Some(name) = self.iterated(ctx, kw) {
                        self.not_supported(ctx, name, Span::from_range(k.start, semi.end));
                    } else {
                        self.tally.ignored(LEF0003, ctx, kw, k.span(), row.note);
                    }
                    Ok(())
                }
                Support::Error => {
                    let semi = self.skip_stmt(k, ctx)?;
                    let name = self.iterated(ctx, kw).unwrap_or(kw);
                    self.not_supported(ctx, name, Span::from_range(k.start, semi.end));
                    Ok(())
                }
            },
            None if OPENERS.contains(&kw) => Err(self.syntax(
                format!("`{kw}` cannot start a block inside `{ctx}`"),
                k.span(),
            )),
            None => {
                self.tally
                    .unknown(LEF0004, ctx, &short(kw.as_bytes()), k.span());
                self.skip_stmt(k, ctx).map(|_| ())
            }
        }
    }

    /// The name of the iterated form (`PATH ITERATE`) of the shape statement `kw` that
    /// `skip_stmt` just skipped, when it has one in the table.
    fn iterated(&self, ctx: &str, kw: &str) -> Option<&'static str> {
        if !self.saw_iterate {
            return None;
        }
        let row = match (kw, ctx) {
            ("PATH", "PORT" | "OBS") => constructs::find(ctx, "PATH ITERATE"),
            ("POLYGON", "PORT" | "OBS") => constructs::find(ctx, "POLYGON ITERATE"),
            ("VIA", "PORT" | "OBS") => constructs::find(ctx, "VIA ITERATE"),
            _ => None,
        };
        row.filter(|r| r.support == Support::Error).map(|r| r.name)
    }

    fn not_supported(&mut self, ctx: &str, name: &str, span: Span) {
        let note = constructs::find(ctx, name).map_or("", |c| c.note);
        self.diags.push(
            Diagnostic::new(LEF0002, format!("`{name}` in `{ctx}`: {note}"))
                .at(span.loc(self.file)),
        );
    }

    /// True when `t` starts a statement or block in `ctx`, so the statement before it is
    /// missing its `;`. `strict` is set for a statement with known grammar; the grammar of an
    /// ignored or unknown statement may contain table words, so only `END` and block openers
    /// break it.
    fn starts_item(&self, ctx: &str, strict: bool, t: Tok) -> bool {
        if t.kind != Kind::Word {
            return false;
        }
        let b = self.sc.bytes(t);
        if !b.first().is_some_and(u8::is_ascii_uppercase) {
            return false;
        }
        let Ok(w) = std::str::from_utf8(b) else {
            return false;
        };
        if w == "END" {
            return true;
        }
        opens(ctx, w) || (strict && constructs::find(ctx, w).is_some())
    }

    fn missing_semi(&mut self, k: Tok, t: Tok) -> Halt {
        let w = short(self.sc.bytes(k));
        self.syntax(
            format!("`{w}` is missing its `;` before this token"),
            t.span(),
        )
    }

    /// Reads the tokens of a statement up to `;` into `self.args`; returns the `;`. `strict` is
    /// false for a statement whose clauses may be table words.
    fn collect(&mut self, k: Tok, ctx: &str, strict: bool) -> Result<Tok, Halt> {
        self.args.clear();
        loop {
            match self.next()? {
                Some(t) if t.kind == Kind::Semi => return Ok(t),
                Some(t) if self.starts_item(ctx, strict, t) => return Err(self.missing_semi(k, t)),
                Some(t) => self.args.push(t),
                None => return Err(self.unclosed(k)),
            }
        }
    }

    /// Skips the tokens of a statement up to `;`; returns the `;`.
    fn skip_stmt(&mut self, k: Tok, ctx: &str) -> Result<Tok, Halt> {
        self.saw_iterate = false;
        self.skipped.clear();
        loop {
            match self.next()? {
                Some(t) if t.kind == Kind::Semi => return Ok(t),
                Some(t) if self.starts_item(ctx, false, t) => return Err(self.missing_semi(k, t)),
                Some(t) => {
                    self.skipped.push(t);
                    if t.kind == Kind::Word && self.sc.bytes(t) == b"ITERATE" {
                        self.saw_iterate = true;
                    }
                }
                None => return Err(self.unclosed(k)),
            }
        }
    }

    fn unclosed(&mut self, k: Tok) -> Halt {
        self.syntax(
            "statement is not closed by `;`",
            Span::from_range(k.start, self.sc.len()),
        )
    }

    /// A name token, as text. Invalid UTF-8 is reported and replaced.
    fn name_of(&mut self, t: Tok) -> String {
        let b = self.sc.bytes(t);
        if let Ok(s) = std::str::from_utf8(b) {
            return s.to_owned();
        }
        self.report(bad("name is not valid UTF-8", t.span()));
        String::from_utf8_lossy(b).into_owned()
    }

    /// Consumes the next token when it is the word `w`; true when it did.
    fn eat_word(&mut self, w: &[u8]) -> Result<bool, Halt> {
        let hit = self
            .peek()?
            .is_some_and(|t| t.kind == Kind::Word && self.sc.bytes(t).eq_ignore_ascii_case(w));
        if hit {
            self.next()?;
        }
        Ok(hit)
    }

    /// The name token after a block keyword.
    fn header_name(&mut self, k: Tok) -> Result<Tok, Halt> {
        match self.next()? {
            Some(t) if t.kind != Kind::Semi => Ok(t),
            other => {
                let end = other.map_or(self.sc.len(), |t| t.end);
                Err(self.syntax("expected a name", Span::from_range(k.start, end)))
            }
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per block kind")]
    fn open(&mut self, ctx: &'static str, kw: &str, k: Tok) -> Flow {
        if let Some(row) = constructs::find(ctx, kw).filter(|c| c.support == Support::Ignored) {
            self.tally.ignored(LEF0003, ctx, kw, k.span(), row.note);
            return self.skip_block(kw, k);
        }
        let start = k.start;
        let span = Span::from_range(start, k.end);
        let frame = match kw {
            "UNITS" => Frame::Units(start),
            "NONDEFAULTRULE" => {
                let t = self.header_name(k)?;
                let name = self.name_of(t);
                Frame::Ndr(Box::new(NonDefault {
                    rule: NonDefaultRule {
                        name,
                        hard_spacing: false,
                        layers: Vec::new(),
                        use_vias: Vec::new(),
                        use_via_rules: Vec::new(),
                        min_cuts: Vec::new(),
                    },
                    span,
                }))
            }
            "LAYER" if ctx == "NONDEFAULTRULE" => {
                let t = self.header_name(k)?;
                let name = self.name_of(t);
                Frame::NdrLayer {
                    name,
                    width: None,
                    spacing: None,
                    wire_extension: None,
                    span,
                }
            }
            "SITE" => {
                let t = self.header_name(k)?;
                let name = self.name_of(t);
                Frame::Site {
                    site: Site {
                        name,
                        class: None,
                        symmetry: Vec::new(),
                        size: (0.0, 0.0),
                        span,
                        stmts: Stmts::default(),
                    },
                    has_size: false,
                }
            }
            "LAYER" => {
                let t = self.header_name(k)?;
                let name = self.name_of(t);
                Frame::Layer(Box::new(Layer {
                    name,
                    kind: String::new(),
                    direction: None,
                    pitch: None,
                    offset: None,
                    width: None,
                    rpersq: None,
                    cpersqdist: None,
                    edge_capacitance: None,
                    cut_resistance: None,
                    masks: None,
                    rules: LayerRules::default(),
                    antenna_model: None,
                    span,
                    stmts: Stmts::default(),
                }))
            }
            "MACRO" => {
                let t = self.header_name(k)?;
                let name = self.name_of(t);
                Frame::Macro(Macro {
                    name,
                    class: None,
                    origin: (0.0, 0.0),
                    foreign: Vec::new(),
                    size: None,
                    symmetry: Vec::new(),
                    site: None,
                    pins: Vec::new(),
                    obs: Vec::new(),
                    obs_polygons: Vec::new(),
                    fixed_mask: false,
                    mask_shift: Vec::new(),
                    properties: Vec::new(),
                    span,
                    stmts: Stmts::default(),
                })
            }
            "PIN" => {
                let t = self.header_name(k)?;
                let name = self.name_of(t);
                Frame::Pin(Pin {
                    name,
                    direction: None,
                    use_: None,
                    shapes: Vec::new(),
                    polygons: Vec::new(),
                    ports: Vec::new(),
                    must_join: false,
                    via_in_pin_only: false,
                    antenna: PinAntenna::default(),
                    antenna_model: None,
                    span,
                    stmts: Stmts::default(),
                })
            }
            "PORT" => Frame::Port { layer: None, start },
            "VIA" => {
                let t = self.header_name(k)?;
                let name = self.name_of(t);
                let default = self.eat_word(b"DEFAULT")?;
                Frame::Via(Via {
                    name,
                    default,
                    resistance: None,
                    layers: Vec::new(),
                    generated: None,
                    span,
                    stmts: Stmts::default(),
                })
            }
            "VIARULE" => {
                let t = self.header_name(k)?;
                let name = self.name_of(t);
                let generate = self.eat_word(b"GENERATE")?;
                let default = generate && self.eat_word(b"DEFAULT")?;
                Frame::ViaRule(ViaRule {
                    name,
                    generate,
                    default,
                    layers: Vec::new(),
                    vias: Vec::new(),
                    span,
                    stmts: Stmts::default(),
                })
            }
            _ => Frame::Obs {
                layer: None,
                spacing: None,
                start,
            },
        };
        self.stack.push(frame);
        Ok(())
    }

    /// Skips an ignored block to its matching end.
    fn skip_block(&mut self, kw: &str, k: Tok) -> Flow {
        /// How the block ends.
        enum End<'b> {
            /// `ENDEXT`.
            Ext,
            /// A bare `END`.
            Plain,
            /// `END <name>`.
            Named(&'b [u8]),
        }
        let end = match kw {
            "BEGINEXT" => End::Ext,
            "DENSITY" => End::Plain,
            "PROPERTYDEFINITIONS"
            | "SPACING"
            | "IRDROP"
            | "NOISETABLE"
            | "CORRECTIONTABLE"
            | "TIMING" => End::Named(kw.as_bytes()),
            _ => {
                let t = self.header_name(k)?;
                End::Named(self.sc.bytes(t))
            }
        };
        let types = kw == "PROPERTYDEFINITIONS";
        let mut at_start = true;
        let mut cur = self.next()?;
        loop {
            let Some(t) = cur else {
                return Err(self.syntax(
                    format!("missing END for `{kw}`"),
                    Span::from_range(k.start, self.sc.len()),
                ));
            };
            let word = t.kind == Kind::Word;
            let b = self.sc.bytes(t);
            if types && at_start && word && b != b"END" {
                // The object type of a property definition.
                if let Ok(w) = std::str::from_utf8(b) {
                    self.version_check("PROPERTYDEFINITIONS", w, t.span());
                }
                if b == b"LIBRARY" {
                    // The value of a library property is in its definition.
                    self.library_property(t)?;
                    cur = self.next()?;
                    continue;
                }
            }
            at_start = t.kind == Kind::Semi;
            match end {
                End::Ext => {
                    if word && b == b"ENDEXT" {
                        return Ok(());
                    }
                    cur = self.next()?;
                }
                End::Plain => {
                    if word && b == b"END" {
                        return Ok(());
                    }
                    cur = self.next()?;
                }
                End::Named(name) => {
                    if word && b == b"END" {
                        let nx = self.next()?;
                        match nx {
                            Some(x) if x.kind != Kind::Semi && self.sc.bytes(x) == name => {
                                return Ok(());
                            }
                            other => cur = other,
                        }
                    } else {
                        cur = self.next()?;
                    }
                }
            }
        }
    }

    /// `LIBRARY propName propType [value] ;` of `PROPERTYDEFINITIONS`, from after `LIBRARY`.
    /// The layer mask shift property is read; the others are custom properties.
    fn library_property(&mut self, k: Tok) -> Flow {
        let semi = self.skip_stmt(k, "PROPERTYDEFINITIONS")?;
        let toks = std::mem::take(&mut self.skipped);
        let name = toks
            .first()
            .and_then(|t| std::str::from_utf8(self.sc.bytes(*t)).ok())
            .filter(|n| MASK_SHIFT.contains(n));
        let value = toks.iter().find(|t| t.kind == Kind::Str);
        if let (Some(name), Some(&value)) = (name, value) {
            match self.mask_shift(name, value, true) {
                Ok(shifts) => {
                    let span = Span::from_range(k.start, semi.end);
                    self.lef
                        .mask_shift
                        .extend(shifts.into_iter().map(|s| LayerMaskShift { span, ..s }));
                }
                Err(b) => self.report(b),
            }
        }
        self.skipped = toks;
        Ok(())
    }

    fn end(&mut self, k: Tok) -> Flow {
        let units = matches!(self.stack.last(), Some(Frame::Units(_)));
        let expected: Vec<u8> = match self.stack.last() {
            None => {
                let nx = self.peek()?;
                if let Some(t) = nx
                    && t.kind == Kind::Word
                    && self.sc.bytes(t).eq_ignore_ascii_case(b"LIBRARY")
                {
                    self.next()?;
                    self.done = true;
                    return Ok(());
                }
                return Err(self.syntax("unexpected `END`", k.span()));
            }
            Some(Frame::Port { .. } | Frame::Obs { .. }) => {
                self.pop(k.end);
                return Ok(());
            }
            Some(Frame::Units(_)) => b"UNITS".to_vec(),
            Some(Frame::Site { site, .. }) => site.name.as_bytes().to_vec(),
            Some(Frame::Layer(l)) => l.name.as_bytes().to_vec(),
            Some(Frame::Macro(m)) => m.name.as_bytes().to_vec(),
            Some(Frame::Pin(p)) => p.name.as_bytes().to_vec(),
            Some(Frame::Via(v)) => v.name.as_bytes().to_vec(),
            Some(Frame::ViaRule(r)) => r.name.as_bytes().to_vec(),
            Some(Frame::Ndr(n)) => n.rule.name.as_bytes().to_vec(),
            Some(Frame::NdrLayer { name, .. }) => name.as_bytes().to_vec(),
        };
        match self.next()? {
            Some(t)
                if t.kind != Kind::Semi
                    && (self.sc.bytes(t) == expected.as_slice()
                        || (units && self.sc.bytes(t).eq_ignore_ascii_case(b"UNITS"))) =>
            {
                self.pop(t.end);
                Ok(())
            }
            other => {
                let end = other.map_or(k.end, |t| t.end);
                Err(self.syntax(
                    format!(
                        "expected `END {}`",
                        String::from_utf8_lossy(&expected[..expected.len().min(MAX_NAME)])
                    ),
                    Span::from_range(k.start, end),
                ))
            }
        }
    }

    /// Closes the innermost block; `end` is the end of its `END` statement.
    fn pop(&mut self, end: usize) {
        let end = end as u64;
        let Some(f) = self.stack.pop() else {
            return;
        };
        match f {
            Frame::Units(_) | Frame::Obs { .. } => {}
            Frame::Port { .. } => {
                if let Some(Frame::Pin(p)) = self.stack.last_mut() {
                    p.ports.push(PortEnd {
                        shapes: p.shapes.len(),
                        polygons: p.polygons.len(),
                    });
                }
            }
            Frame::Site { mut site, has_size } => {
                site.span.end = end;
                if !has_size {
                    self.report(bad("`SITE` has no `SIZE`", site.span));
                }
                self.lef.sites.push(site);
            }
            Frame::Layer(mut layer) => {
                layer.span.end = end;
                if layer.kind.is_empty() {
                    self.report(bad("`LAYER` has no `TYPE`", layer.span));
                }
                self.lef.layers.push(*layer);
            }
            Frame::Macro(mut m) => {
                m.span.end = end;
                self.lef.macros.push(m);
            }
            Frame::Pin(mut p) => {
                p.span.end = end;
                if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                    m.pins.push(p);
                }
            }
            Frame::Via(mut v) => {
                v.span.end = end;
                self.close_via(&v);
                self.lef.vias.push(v);
            }
            Frame::ViaRule(mut r) => {
                r.span.end = end;
                self.close_via_rule(&r);
                self.lef.via_rules.push(r);
            }
            Frame::Ndr(mut n) => {
                n.span.end = end;
                if n.rule.layers.is_empty() {
                    self.report(bad("`NONDEFAULTRULE` has no `LAYER`", n.span));
                }
                self.lef.non_default_rules.push(*n);
            }
            Frame::NdrLayer {
                name,
                width,
                spacing,
                wire_extension,
                mut span,
            } => {
                span.end = end;
                // Every layer of a non-default rule has a `WIDTH` (LEF/DEF 6.0 p76).
                let Some(width) = width else {
                    self.report(bad("a `NONDEFAULTRULE` `LAYER` has no `WIDTH`", span));
                    return;
                };
                if let Some(Frame::Ndr(n)) = self.stack.last_mut() {
                    n.rule.layers.push(NdrLayer {
                        layer: name,
                        width,
                        spacing,
                        wire_extension,
                    });
                }
            }
        }
    }

    /// Applies a supported statement whose tokens are in `self.args`.
    fn stmt(&mut self, ctx: &'static str, kw: &str, span: Span) {
        let args = std::mem::take(&mut self.args);
        if let Err(b) = self.apply(ctx, kw, &args, span) {
            self.report(b);
        }
        self.args = args;
    }

    fn text(&self, t: Tok) -> Result<&'a str, Bad> {
        std::str::from_utf8(self.sc.bytes(t)).map_err(|_| bad("text is not valid UTF-8", t.span()))
    }

    fn float(&self, t: Tok) -> Result<f64, Bad> {
        let s = self.text(t)?;
        num::parse_f64(s)
            .ok_or_else(|| bad(format!("`{}` is not a finite number", clip(s)), t.span()))
    }

    fn words(&self, args: &[Tok], span: Span) -> Result<Vec<String>, Bad> {
        if args.is_empty() {
            return Err(bad("expected a value", span));
        }
        args.iter()
            .map(|t| self.text(*t).map(str::to_owned))
            .collect()
    }

    fn one(args: &[Tok], span: Span) -> Result<&Tok, Bad> {
        match args {
            [t] => Ok(t),
            _ => Err(bad("expected one value", span)),
        }
    }

    fn none(args: &[Tok], kw: &str, span: Span) -> Result<(), Bad> {
        if args.is_empty() {
            Ok(())
        } else {
            Err(bad(format!("`{kw}` takes no value"), span))
        }
    }

    fn pair(&self, args: &[Tok], span: Span) -> Result<(f64, f64), Bad> {
        match args {
            [a, b] => Ok((self.float(*a)?, self.float(*b)?)),
            _ => Err(bad("expected two numbers", span)),
        }
    }

    /// `foreignCellName [x y [orient]]`.
    fn foreign(&self, args: &[Tok], span: Span) -> Result<super::model::Foreign, Bad> {
        let name = match args.first() {
            Some(t) => self.text(*t)?.to_owned(),
            None => return Err(bad("expected a structure name", span)),
        };
        let (offset, orient) = match &args[1..] {
            [] => ((0.0, 0.0), None),
            [x, y] => ((self.float(*x)?, self.float(*y)?), None),
            [x, y, o] => (
                (self.float(*x)?, self.float(*y)?),
                Some(self.text(*o)?.to_owned()),
            ),
            _ => return Err(bad("expected `<name> [<x> <y> [<orient>]]`", span)),
        };
        Ok(super::model::Foreign {
            name,
            offset,
            orient,
            span,
        })
    }

    /// `a BY b`.
    fn by(&self, args: &[Tok], span: Span) -> Result<(f64, f64), Bad> {
        match args {
            [a, by, b] if self.sc.bytes(*by) == b"BY" => Ok((self.float(*a)?, self.float(*b)?)),
            _ => Err(bad("expected `<width> BY <height>`", span)),
        }
    }

    /// One or two numbers; one value is stored as `(v, v)`.
    fn one_or_two(&self, args: &[Tok], span: Span) -> Result<(f64, f64), Bad> {
        match args {
            [a] => {
                let v = self.float(*a)?;
                Ok((v, v))
            }
            [a, b] => Ok((self.float(*a)?, self.float(*b)?)),
            _ => Err(bad("expected one or two numbers", span)),
        }
    }

    /// `<WORD> <number>` with a fixed keyword.
    fn keyed(&self, args: &[Tok], word: &str, span: Span) -> Result<f64, Bad> {
        match args {
            [w, v] if self.sc.bytes(*w) == word.as_bytes() => self.float(*v),
            _ => Err(bad(format!("expected `{word} <number>`"), span)),
        }
    }

    /// `<UNIT> <convertFactor>`. The references fix every unit but the database unit and the
    /// capacitance and say that other factors are ignored (`LEF0014` for `TIME` and
    /// `RESISTANCE`). They give no scale for a capacitance factor: it is not applied and is a
    /// warning of its own (`LEF0016`).
    fn unit_factor(&mut self, args: &[Tok], unit: &str, span: Span) -> Result<(), Bad> {
        let v = self.keyed(args, unit, span)?;
        if !(v.is_finite() && v > 0.0) {
            return Err(Bad {
                code: LEF0006,
                why: format!("{unit} factor must be a positive number, got {v}"),
                span,
            });
        }
        if v.to_bits() != 1.0f64.to_bits() {
            if unit == "PICOFARADS" {
                self.folds.add(LEF0016, "UNITS", unit, span, || {
                    format!(
                        "{unit} factor {v} is not applied: the capacitances of the file are \
                         read as picofarads"
                    )
                });
            } else {
                self.folds.add(LEF0014, "UNITS", unit, span, || {
                    format!(
                        "{unit} factor {v} is ignored, as the reference says: values are read \
                         as {unit} (one unit per value)"
                    )
                });
            }
        }
        Ok(())
    }

    fn apply(&mut self, ctx: &'static str, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        match (ctx, kw) {
            ("top", "VERSION") => {
                let t = *Self::one(args, span)?;
                let text = self.text(t)?.to_owned();
                self.declared = match Version::parse(&text) {
                    Some(v) => Declared::Checked(v),
                    None => Declared::Other(text.clone(), span),
                };
                self.lef.version = Some(text);
                if let Declared::Checked(declared) = self.declared {
                    // Constructs before the statement are checked now.
                    for ((ctx, name), (count, first)) in std::mem::take(&mut self.pending) {
                        if let Some(range) = constructs::introduced(&ctx, &name) {
                            for _ in 0..count {
                                self.warn_outside(declared, range, &ctx, &name, first);
                            }
                        }
                    }
                }
            }
            ("top", "BUSBITCHARS" | "DIVIDERCHAR") => {
                let t = *Self::one(args, span)?;
                let value = self.text(t)?.to_owned();
                let (want, field) = if kw == "BUSBITCHARS" {
                    (2, &mut self.lef.busbitchars)
                } else {
                    (1, &mut self.lef.dividerchar)
                };
                if value.chars().count() != want {
                    return Err(bad(
                        format!(
                            "`{kw}` needs exactly {want} character(s), got `{}`",
                            clip(&value)
                        ),
                        t.span(),
                    ));
                }
                *field = Some(Spanned {
                    value,
                    span: t.span(),
                });
            }
            ("top", "FIXEDMASK") => {
                Self::none(args, "FIXEDMASK", span)?;
                self.lef.fixed_mask = true;
            }
            ("top", "MANUFACTURINGGRID") => {
                let t = *Self::one(args, span)?;
                let value = self.float(t)?;
                self.lef.manufacturing_grid = Some(Spanned {
                    value,
                    span: t.span(),
                });
            }
            ("UNITS", "DATABASE") => {
                let [w, n] = args else {
                    return Err(bad("expected `DATABASE MICRONS <integer>`", span));
                };
                if self.sc.bytes(*w) != b"MICRONS" {
                    return Err(bad("expected `DATABASE MICRONS <integer>`", span));
                }
                let s = self.text(*n)?;
                match s.parse::<u32>() {
                    Ok(v) if v > 0 && s.bytes().all(|b| b.is_ascii_digit()) => {
                        self.lef.dbu_per_micron = Some(Spanned {
                            value: v,
                            span: n.span(),
                        });
                    }
                    _ => {
                        return Err(bad(
                            format!("`{}` is not a positive integer", clip(s)),
                            n.span(),
                        ));
                    }
                }
            }
            ("UNITS", "TIME") => self.unit_factor(args, "NANOSECONDS", span)?,
            ("UNITS", "CAPACITANCE") => self.unit_factor(args, "PICOFARADS", span)?,
            ("UNITS", "RESISTANCE") => self.unit_factor(args, "OHMS", span)?,
            ("SITE", _) => self.site_stmt(kw, args, span)?,
            ("LAYER", _) => self.layer_stmt(kw, args, span)?,
            ("MACRO", _) => self.macro_stmt(kw, args, span)?,
            ("PIN", _) => self.pin_stmt(kw, args, span)?,
            ("PORT" | "OBS", _) => self.shape_stmt(ctx, kw, args, span)?,
            ("VIA", _) => self.via_stmt(kw, args, span)?,
            ("VIARULE" | "VIARULE GENERATE" | "VIARULE LAYER", _) => {
                self.via_rule_stmt(kw, args, span)?;
            }
            ("NONDEFAULTRULE", _) => self.ndr_stmt(kw, args, span)?,
            ("NONDEFAULTRULE LAYER", _) => self.ndr_layer_stmt(kw, args, span)?,
            _ => {}
        }
        Ok(())
    }

    fn site_stmt(&mut self, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        if let Some(Frame::Site { site, .. }) = self.stack.last_mut() {
            site.stmts.record(kw, span);
        }
        match kw {
            "CLASS" => {
                let v = self.words(args, span)?.join(" ");
                if let Some(Frame::Site { site, .. }) = self.stack.last_mut() {
                    site.class = Some(v);
                }
            }
            "SYMMETRY" => {
                let v = self.words(args, span)?;
                if let Some(Frame::Site { site, .. }) = self.stack.last_mut() {
                    site.symmetry = v;
                }
            }
            _ => {
                let v = self.by(args, span)?;
                if let Some(Frame::Site { site, has_size }) = self.stack.last_mut() {
                    site.size = v;
                    *has_size = true;
                }
            }
        }
        Ok(())
    }

    fn layer_stmt(&mut self, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        enum Set {
            Kind(String),
            Direction(String),
            Pitch((f64, f64)),
            Offset((f64, f64)),
            Width(f64),
            Rpersq(f64),
            Cpersqdist(f64),
            Edge(f64),
            Cut(f64),
            Masks(u32),
        }
        if let Some(Frame::Layer(l)) = self.stack.last_mut() {
            l.stmts.record(kw, span);
        }
        let is_cut = matches!(self.stack.last(), Some(Frame::Layer(l)) if l.kind == "CUT");
        if rules::RULES.contains(&kw) {
            return self.layer_rule(kw, is_cut, args, span);
        }
        if kw == "PROPERTY" {
            return self.layer_property(args, span);
        }
        if kw.starts_with("ANTENNA") {
            return self.antenna_stmt(kw, args, span);
        }
        let set = match kw {
            "TYPE" => Set::Kind(self.text(*Self::one(args, span)?)?.to_owned()),
            "DIRECTION" => Set::Direction(self.text(*Self::one(args, span)?)?.to_owned()),
            "PITCH" => Set::Pitch(self.one_or_two(args, span)?),
            "OFFSET" => Set::Offset(self.one_or_two(args, span)?),
            "WIDTH" => Set::Width(self.float(*Self::one(args, span)?)?),
            "EDGECAPACITANCE" => Set::Edge(self.float(*Self::one(args, span)?)?),
            "CAPACITANCE" => Set::Cpersqdist(self.keyed(args, "CPERSQDIST", span)?),
            "MASK" => {
                let t = *Self::one(args, span)?;
                let text = self.text(t)?;
                // `maskNum` is an integer of at least 2 (LEF/DEF 6.0 p108).
                match text.parse::<u32>() {
                    Ok(v) if v >= 2 && text.bytes().all(|b| b.is_ascii_digit()) => Set::Masks(v),
                    _ => {
                        return Err(bad(
                            format!(
                                "`MASK` of a layer takes an integer of at least 2, got `{}`",
                                clip(text)
                            ),
                            t.span(),
                        ));
                    }
                }
            }
            _ => match args {
                [_] if is_cut => Set::Cut(self.float(args[0])?),
                [_] => {
                    return Err(bad(
                        "plain `RESISTANCE` is only valid on a `CUT` layer",
                        span,
                    ));
                }
                _ => Set::Rpersq(self.keyed(args, "RPERSQ", span)?),
            },
        };
        if let Some(Frame::Layer(l)) = self.stack.last_mut() {
            match set {
                Set::Kind(v) => l.kind = v,
                Set::Direction(v) => l.direction = Some(v),
                Set::Pitch(v) => l.pitch = Some(v),
                Set::Offset(v) => l.offset = Some(v),
                Set::Width(v) => l.width = Some(v),
                Set::Rpersq(v) => l.rpersq = Some(v),
                Set::Cpersqdist(v) => l.cpersqdist = Some(v),
                Set::Edge(v) => l.edge_capacitance = Some(v),
                Set::Cut(v) => l.cut_resistance = Some(v),
                Set::Masks(v) => l.masks = Some(v),
            }
        }
        Ok(())
    }

    /// A statement of a `NONDEFAULTRULE` block (LEF/DEF 6.0 p76).
    fn ndr_stmt(&mut self, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        match kw {
            "HARDSPACING" => {
                if !args.is_empty() {
                    return Err(bad("`HARDSPACING` takes no value", span));
                }
                if let Some(Frame::Ndr(n)) = self.stack.last_mut() {
                    n.rule.hard_spacing = true;
                }
            }
            "USEVIA" | "USEVIARULE" => {
                let name = self.text(*Self::one(args, span)?)?.to_owned();
                if let Some(Frame::Ndr(n)) = self.stack.last_mut() {
                    if kw == "USEVIA" {
                        n.rule.use_vias.push(name);
                    } else {
                        n.rule.use_via_rules.push(name);
                    }
                }
            }
            _ => {
                let [layer, cuts] = args else {
                    return Err(bad("expected `MINCUTS cutLayerName numCuts`", span));
                };
                let layer = self.text(*layer)?.to_owned();
                let s = self.text(*cuts)?;
                let cuts = match s.parse::<u32>() {
                    Ok(v) if v > 0 && s.bytes().all(|b| b.is_ascii_digit()) => v,
                    _ => {
                        return Err(bad(
                            format!("`{}` is not a positive integer", clip(s)),
                            span,
                        ));
                    }
                };
                if let Some(Frame::Ndr(n)) = self.stack.last_mut() {
                    n.rule.min_cuts.push((layer, cuts));
                }
            }
        }
        Ok(())
    }

    /// A statement of a `LAYER` block of a non-default rule (LEF/DEF 6.0 p76).
    fn ndr_layer_stmt(&mut self, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        let v = self.float(*Self::one(args, span)?)?;
        if let Some(Frame::NdrLayer {
            width,
            spacing,
            wire_extension,
            ..
        }) = self.stack.last_mut()
        {
            let slot = match kw {
                "WIDTH" => width,
                "SPACING" => spacing,
                _ => wire_extension,
            };
            *slot = Some(v);
        }
        Ok(())
    }

    fn macro_stmt(&mut self, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        if let Some(Frame::Macro(m)) = self.stack.last_mut() {
            m.stmts.record(kw, span);
        }
        match kw {
            "FIXEDMASK" => {
                Self::none(args, "FIXEDMASK", span)?;
                if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                    m.fixed_mask = true;
                }
            }
            "CLASS" => {
                let v = self.words(args, span)?.join(" ");
                if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                    m.class = Some(v);
                }
            }
            "ORIGIN" => {
                let v = self.pair(args, span)?;
                if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                    m.origin = v;
                }
            }
            "FOREIGN" => {
                let f = self.foreign(args, span)?;
                if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                    m.foreign.push(f);
                }
            }
            "SIZE" => {
                let v = self.by(args, span)?;
                if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                    m.size = Some(v);
                }
            }
            "SYMMETRY" => {
                let v = self.words(args, span)?;
                if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                    m.symmetry = v;
                }
            }
            "PROPERTY" => {
                // `PROPERTY name value ;`, or several name and value pairs.
                if args.is_empty() || !args.len().is_multiple_of(2) {
                    return Err(bad("expected `name value` pairs", span));
                }
                let mut pairs = Vec::with_capacity(args.len() / 2);
                for pair in args.chunks(2) {
                    let name = self.text(pair[0])?.to_owned();
                    if MASK_SHIFT.contains(&name.as_str()) {
                        let shifts = self.mask_shift(&name, pair[1], false)?;
                        if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                            for l in shifts.into_iter().flat_map(|s| s.layers) {
                                m.mask_shift.push(Spanned { value: l, span });
                            }
                        }
                        continue;
                    }
                    // A layout rule in a property (`LEF58_*`, `LEF_CDN_*`) is not modelled.
                    if let Some(row) = constructs::find("PROPERTY", &name)
                        .filter(|r| r.support == Support::Ignored)
                    {
                        self.tally
                            .ignored(LEF0003, "PROPERTY", &name, span, row.note);
                        continue;
                    }
                    pairs.push((name, self.text(pair[1])?.to_owned()));
                }
                if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                    m.properties.extend(pairs);
                }
            }
            _ => {
                let first = *args
                    .first()
                    .ok_or_else(|| bad("expected a site name", span))?;
                let v = self.text(first)?.to_owned();
                if let Some(Frame::Macro(m)) = self.stack.last_mut() {
                    m.site = Some(v);
                }
                if args.len() > 1 {
                    let note = constructs::find("MACRO", "SITE pattern").map_or("", |c| c.note);
                    self.tally
                        .ignored(LEF0003, "MACRO", "SITE pattern", span, note);
                }
            }
        }
        Ok(())
    }

    fn pin_stmt(&mut self, kw: &str, args: &[Tok], span: Span) -> Result<(), Bad> {
        if let Some(Frame::Pin(p)) = self.stack.last_mut() {
            p.stmts.record(kw, span);
        }
        if kw.starts_with("ANTENNA") {
            return self.pin_antenna_stmt(kw, args, span);
        }
        if kw == "PROPERTY" {
            return self.pin_property(args, span);
        }
        if kw == "DIRECTION" {
            let v = self.words(args, span)?.join(" ");
            if let Some(Frame::Pin(p)) = self.stack.last_mut() {
                p.direction = Some(v);
            }
        } else {
            let v = self.text(*Self::one(args, span)?)?.to_owned();
            if let Some(Frame::Pin(p)) = self.stack.last_mut() {
                p.use_ = Some(v);
            }
        }
        Ok(())
    }

    /// `PROPERTY name value ;` of a pin, or several name and value pairs. The rules of
    /// `MUSTJOINALLPORTS` and `VIAINPINONLY` are kept; every other property is noted as lost.
    fn pin_property(&mut self, args: &[Tok], span: Span) -> Result<(), Bad> {
        if args.is_empty() || !args.len().is_multiple_of(2) {
            return Err(bad("expected `name value` pairs", span));
        }
        for pair in args.chunks(2) {
            let name = self.text(pair[0])?;
            let rule = if MUST_JOIN.contains(&name) {
                "MUSTJOINALLPORTS"
            } else if VIA_IN_PIN.contains(&name) {
                "VIAINPINONLY"
            } else {
                let note = constructs::find("PIN PROPERTY", "*").map_or("", |c| c.note);
                self.tally.ignored(LEF0003, "PIN", "PROPERTY", span, note);
                continue;
            };
            let value = self.text(pair[1])?;
            let words = value.split_ascii_whitespace();
            if !words.eq([rule, ";"]) {
                return Err(bad(
                    format!("`{name}` takes `\"{rule} ;\"`, got `{}`", clip(value)),
                    pair[1].span(),
                ));
            }
            if let Some(Frame::Pin(p)) = self.stack.last_mut() {
                if rule == "MUSTJOINALLPORTS" {
                    p.must_join = true;
                } else {
                    p.via_in_pin_only = true;
                }
            }
        }
        Ok(())
    }

    /// The `[MASK maskNum]` clause that starts the arguments of a `RECT` or `POLYGON` of a
    /// port or an obstruction (LEF/DEF 6.0 p49). Returns the mask and the arguments after it.
    /// An iterated shape is an error (`LEF0002`) and gives `None`, as does no shape to read.
    fn mask_prefix<'t>(
        &mut self,
        ctx: &'static str,
        kind: &str,
        args: &'t [Tok],
        span: Span,
    ) -> Result<Option<Masked<'t>>, Bad> {
        let Some(first) = args.first() else {
            return Ok(Some((None, args)));
        };
        let word = self.sc.bytes(*first);
        let masked = word == b"MASK";
        let name = if kind == "RECT" {
            "RECT MASK"
        } else {
            "POLYGON MASK"
        };
        let iterate = if kind == "RECT" {
            "RECT ITERATE"
        } else {
            "POLYGON ITERATE"
        };
        let iterated = word == b"ITERATE"
            || (masked && args.get(2).is_some_and(|t| self.sc.bytes(*t) == b"ITERATE"));
        if masked {
            self.version_check(ctx, name, span);
        }
        if iterated {
            self.not_supported(ctx, iterate, span);
            return Ok(None);
        }
        if !masked {
            return Ok(Some((None, args)));
        }
        let num = args
            .get(1)
            .ok_or_else(|| bad(format!("`{name}` needs a mask number"), span))?;
        let text = self.text(*num)?;
        let mask = text
            .parse::<u32>()
            .map_err(|_| bad(format!("`{}` is not a mask number", clip(text)), num.span()))?;
        // `maskNum` is a positive integer (LEF/DEF 6.0 p49).
        if mask == 0 {
            return Err(bad(
                format!("the mask number of `{name}` must be positive, got 0"),
                num.span(),
            ));
        }
        Ok(Some((Some(mask), &args[2..])))
    }

    /// `POLYGON x1 y1 x2 y2 x3 y3 ... ;` of a port or an obstruction.
    fn polygon_stmt(&mut self, ctx: &'static str, args: &[Tok], span: Span) -> Result<(), Bad> {
        let Some((mask, args)) = self.mask_prefix(ctx, "POLYGON", args, span)? else {
            return Ok(());
        };
        if args.len() < 6 || !args.len().is_multiple_of(2) {
            return Err(bad("expected three or more points", span));
        }
        let mut points = Vec::with_capacity(args.len() / 2);
        for c in args.chunks(2) {
            points.push((self.float(c[0])?, self.float(c[1])?));
        }
        let layer = match self.stack.last() {
            Some(Frame::Port { layer, .. } | Frame::Obs { layer, .. }) => layer.clone(),
            _ => None,
        };
        let Some(layer) = layer else {
            return Err(bad("`POLYGON` before any `LAYER`", span));
        };
        let shape = PolygonShape {
            layer,
            points,
            mask,
            spacing: self.obs_spacing(),
            span,
        };
        let depth = self.stack.len();
        if depth >= 2 {
            match &mut self.stack[depth - 2] {
                Frame::Pin(p) => p.polygons.push(shape),
                Frame::Macro(m) => m.obs_polygons.push(shape),
                _ => {}
            }
        }
        Ok(())
    }

    fn shape_stmt(
        &mut self,
        ctx: &'static str,
        kw: &str,
        args: &[Tok],
        span: Span,
    ) -> Result<(), Bad> {
        if kw == "LAYER" {
            return self.layer_shape(ctx, args, span);
        }
        if kw == "POLYGON" {
            return self.polygon_stmt(ctx, args, span);
        }
        // `RECT`.
        let Some((mask, args)) = self.mask_prefix(ctx, "RECT", args, span)? else {
            return Ok(());
        };
        let [x1, y1, x2, y2] = args else {
            return Err(bad("expected four numbers", span));
        };
        let rect = [
            self.float(*x1)?,
            self.float(*y1)?,
            self.float(*x2)?,
            self.float(*y2)?,
        ];
        let layer = match self.stack.last() {
            Some(Frame::Port { layer, .. } | Frame::Obs { layer, .. }) => layer.clone(),
            _ => None,
        };
        let Some(layer) = layer else {
            return Err(bad("`RECT` before any `LAYER`", span));
        };
        let shape = Shape {
            layer,
            rect,
            mask,
            spacing: self.obs_spacing(),
            span,
        };
        let depth = self.stack.len();
        if depth >= 2 {
            match &mut self.stack[depth - 2] {
                Frame::Pin(p) => p.shapes.push(shape),
                Frame::Macro(m) => m.obs.push(shape),
                _ => {}
            }
        }
        Ok(())
    }
}

impl Reader<'_> {
    fn obs_spacing(&self) -> Option<f64> {
        match self.stack.last() {
            Some(Frame::Obs { spacing, .. }) => *spacing,
            _ => None,
        }
    }

    /// `LAYER name [clauses] ;` inside `PORT` or `OBS`. A clause that changes the geometry is
    /// an error, the others are ignored with a note, and anything else is a bad value.
    fn layer_shape(&mut self, ctx: &'static str, args: &[Tok], span: Span) -> Result<(), Bad> {
        let first = *args
            .first()
            .ok_or_else(|| bad("expected a layer name", span))?;
        let v = self.text(first)?.to_owned();
        if let Some(Frame::Port { layer, .. } | Frame::Obs { layer, .. }) = self.stack.last_mut() {
            *layer = Some(v);
        }
        if let Some(Frame::Obs { spacing, .. }) = self.stack.last_mut() {
            *spacing = None;
        }
        let clause_ctx = if ctx == "PORT" {
            "PORT LAYER"
        } else {
            "OBS LAYER"
        };
        let mut rest = args[1..].iter().peekable();
        while let Some(&t) = rest.next() {
            let word = self.text(t)?;
            let Some(row) = constructs::find(clause_ctx, word) else {
                return Err(bad(
                    format!("unexpected `{}` in `LAYER`", clip(word)),
                    t.span(),
                ));
            };
            self.version_check(clause_ctx, row.name, t.span());
            if ctx == "PORT"
                && matches!(row.name, "SPACING" | "DESIGNRULEWIDTH")
                && matches!(self.declared, Declared::Checked(Version::V6_0))
            {
                // LEF 6.0 ignores these rules on pin shapes; the value follows.
                let name = row.name;
                let value = rest
                    .next()
                    .ok_or_else(|| bad(format!("`{name}` needs a value"), t.span()))?;
                self.float(*value)?;
                self.folds.add(LEF0010, clause_ctx, name, t.span(), || {
                    format!("`{name}` on a pin port layer is ignored in LEF 6.0")
                });
                continue;
            }
            if row.support == Support::Error {
                self.not_supported(clause_ctx, row.name, span);
                return Ok(());
            }
            if ctx == "OBS" && matches!(row.name, "SPACING" | "DESIGNRULEWIDTH") {
                // The value follows. The library keeps whether a spacing is 0, no other value.
                let name = row.name;
                let value = rest
                    .next()
                    .ok_or_else(|| bad(format!("`{name}` needs a value"), t.span()))?;
                let value = self.float(*value)?;
                if let Some(Frame::Obs { spacing, .. }) = self.stack.last_mut()
                    && name == "SPACING"
                {
                    *spacing = Some(value);
                }
            }
            self.tally
                .ignored(LEF0003, clause_ctx, row.name, t.span(), row.note);
            if word == "PROPERTY" {
                // `PROPERTY {name value} ...`: pairs of a name and a value. A later pair
                // starts with an unquoted word that is not a clause keyword.
                let mut first = true;
                loop {
                    if !first {
                        let more = rest.peek().is_some_and(|n| {
                            n.kind == Kind::Word
                                && self
                                    .text(**n)
                                    .is_ok_and(|w| constructs::find(clause_ctx, w).is_none())
                        });
                        if !more {
                            break;
                        }
                    }
                    first = false;
                    let missing = || bad("`PROPERTY` needs a name and a value", t.span());
                    rest.next().ok_or_else(missing)?;
                    rest.next().ok_or_else(missing)?;
                }
            }
        }
        Ok(())
    }
}

/// The mask of a shape statement and its arguments after the `MASK` clause.
type Masked<'t> = (Option<u32>, &'t [Tok]);

fn clip(s: &str) -> String {
    s.chars().take(MAX_NAME).collect()
}

/// Reads a LEF file.
///
/// # Errors
///
/// Returns the diagnostics when the input has at least one error.
pub fn read(src: &[u8], file: &str) -> ReadResult<Lef> {
    if let Err(d) = check_len(src, file) {
        return Err(vec![d]);
    }
    let mut r = Reader::new(src, file);
    // A syntax error is already in `r.diags`.
    let _ = r.run();
    r.read_later58();
    let note = r.unchecked_note();
    let mut diags = r.diags;
    diags.extend(r.folds.finish(file));
    diags.extend(note);
    diags.extend(r.tally.finish(file));
    if diags
        .iter()
        .any(|d| d.severity() == craft_api::diag::Severity::Error)
    {
        Err(diags)
    } else {
        let mut lef = r.lef;
        lef.bytes = src.len() as u64;
        Ok((lef, diags))
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::{Location, Severity};

    use super::*;
    use crate::codes::LEF0001;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-12
    }

    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    fn span_of(d: &Diagnostic) -> (u64, u64) {
        match &d.locations[0] {
            Location::Span { start, end, .. } => (*start, *end),
            Location::Object { .. } => panic!("not a span"),
        }
    }

    const TECH_AND_MACRO: &str = r#"
VERSION 5.7 ;
BUSBITCHARS "[]";
DIVIDERCHAR "/" ;
UNITS
  TIME NANOSECONDS 1 ;
  CAPACITANCE PICOFARADS 1 ;
  RESISTANCE OHMS 1 ;
  DATABASE MICRONS 1000 ;
END UNITS
MANUFACTURINGGRID 0.005 ;
SITE unit
  CLASS CORE ;
  SYMMETRY Y ;
  SIZE 0.46 BY 2.72 ;
END unit
LAYER met1
  TYPE ROUTING ;
  DIRECTION HORIZONTAL ;
  PITCH 0.46 0.34 ;
  OFFSET 0.17 ;
  WIDTH 0.14 ;
  RESISTANCE RPERSQ 0.125 ;
  CAPACITANCE CPERSQDIST 25.7784E-6 ;
  EDGECAPACITANCE 40.567E-6 ;
END met1
LAYER via
  TYPE CUT ;
  RESISTANCE 4.5 ;
END via
MACRO buf
  CLASS CORE ;
  ORIGIN 0.1 -0.2 ;
  SIZE 1.38 BY 2.72 ;
  SYMMETRY X Y R90 ;
  SITE unit ;
  PIN A
    DIRECTION INPUT ;
    USE SIGNAL ;
    PORT
      LAYER met1 ;
        RECT 0.32 1.075 0.65 1.315 ;
    END
  END A
  PIN Y
    DIRECTION OUTPUT TRISTATE ;
    USE SIGNAL ;
    PORT
      LAYER met1 ;
        RECT 0.72 0.255 1.05 0.885 ;
    END
    PORT
      LAYER met1 ;
        RECT 0 0 1 1 ;
    END
  END Y
  OBS
    LAYER met1 ;
      RECT 0 0 0.1 0.1 ;
  END
END buf
END LIBRARY
"#;

    #[test]
    fn reads_tech_and_macro() {
        let (lef, diags) = read(TECH_AND_MACRO.as_bytes(), "t.lef").unwrap();
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(lef.version.as_deref(), Some("5.7"));
        assert_eq!(lef.dbu_per_micron.as_ref().unwrap().value, 1000);
        assert!(close(lef.manufacturing_grid.as_ref().unwrap().value, 0.005));
        assert_eq!(lef.sites.len(), 1);
        let s = &lef.sites[0];
        assert_eq!(s.name, "unit");
        assert_eq!(s.class.as_deref(), Some("CORE"));
        assert_eq!(s.symmetry, vec!["Y"]);
        assert_eq!(s.size, (0.46, 2.72));

        assert_eq!(lef.layers.len(), 2);
        let l = &lef.layers[0];
        assert_eq!(l.name, "met1");
        assert_eq!(l.kind, "ROUTING");
        assert_eq!(l.direction.as_deref(), Some("HORIZONTAL"));
        assert_eq!(l.pitch, Some((0.46, 0.34)));
        assert_eq!(l.offset, Some((0.17, 0.17)));
        assert_eq!(l.width, Some(0.14));
        assert_eq!(l.rpersq, Some(0.125));
        assert_eq!(l.cpersqdist, Some(25.7784e-6));
        assert_eq!(l.edge_capacitance, Some(40.567e-6));
        assert_eq!(l.cut_resistance, None);
        let c = &lef.layers[1];
        assert_eq!(c.kind, "CUT");
        assert_eq!(c.cut_resistance, Some(4.5));
        assert_eq!(c.rpersq, None);

        assert_eq!(lef.macros.len(), 1);
        let m = &lef.macros[0];
        assert_eq!(m.name, "buf");
        assert_eq!(m.class.as_deref(), Some("CORE"));
        assert_eq!(m.origin, (0.1, -0.2));
        assert_eq!(m.size, Some((1.38, 2.72)));
        assert_eq!(m.symmetry, vec!["X", "Y", "R90"]);
        assert_eq!(m.site.as_deref(), Some("unit"));
        assert_eq!(m.pins.len(), 2);
        assert_eq!(m.pins[0].name, "A");
        assert_eq!(m.pins[0].direction.as_deref(), Some("INPUT"));
        assert_eq!(m.pins[0].use_.as_deref(), Some("SIGNAL"));
        assert_eq!(m.pins[0].shapes.len(), 1);
        assert_eq!(m.pins[0].shapes[0].layer, "met1");
        assert_eq!(m.pins[0].shapes[0].rect, [0.32, 1.075, 0.65, 1.315]);
        assert_eq!(m.pins[1].direction.as_deref(), Some("OUTPUT TRISTATE"));
        assert_eq!(m.pins[1].shapes.len(), 2);
        assert_eq!(m.obs.len(), 1);
        assert_eq!(m.obs[0].rect, [0.0, 0.0, 0.1, 0.1]);
        let src = TECH_AND_MACRO;
        let at = src.find("MACRO buf").unwrap();
        assert_eq!(m.span.range().start, at);
        assert_eq!(
            m.span.range().end,
            src.find("END buf").unwrap() + "END buf".len()
        );
    }

    #[test]
    fn units_factor_other_than_one_is_noted_and_a_capacitance_factor_is_a_warning() {
        let src = "UNITS\n TIME NANOSECONDS 2 ;\n CAPACITANCE PICOFARADS 4 ;\n RESISTANCE OHMS 1000 ;\nEND UNITS\n";
        let (_, d) = read(src.as_bytes(), "t.lef").unwrap();
        let notes: Vec<_> = d.iter().filter(|d| d.code() == LEF0014).collect();
        assert_eq!(notes.len(), 2, "{d:?}");
        assert_eq!(notes[0].severity(), Severity::Note);
        assert!(
            notes[0].message.contains("NANOSECONDS factor 2 is ignored"),
            "{}",
            notes[0].message
        );
        assert!(
            notes[1].message.contains("OHMS factor 1000 is ignored"),
            "{}",
            notes[1].message
        );
        let warnings: Vec<_> = d.iter().filter(|d| d.code() == LEF0016).collect();
        assert_eq!(warnings.len(), 1, "{d:?}");
        assert_eq!(warnings[0].severity(), Severity::Warning);
        assert!(
            warnings[0]
                .message
                .contains("PICOFARADS factor 4 is not applied"),
            "{}",
            warnings[0].message
        );
        assert!(!d.iter().any(|d| d.severity() == Severity::Error), "{d:?}");
    }

    #[test]
    fn units_factor_one_gives_no_note() {
        let src = "UNITS\n CAPACITANCE PICOFARADS 1 ;\nEND UNITS\n";
        let (_, d) = read(src.as_bytes(), "t.lef").unwrap();
        assert!(
            d.iter().all(|d| d.code() != LEF0014 && d.code() != LEF0016),
            "{d:?}"
        );
    }

    #[test]
    fn units_factor_must_be_positive() {
        for bad in ["0", "-2"] {
            let src = format!("UNITS\n RESISTANCE OHMS {bad} ;\nEND UNITS\n");
            let err = read(src.as_bytes(), "t.lef").unwrap_err();
            assert_eq!(codes(&err), vec!["LEF0006"]);
            assert!(
                err[0].message.contains("must be a positive number"),
                "{}",
                err[0].message
            );
        }
    }

    #[test]
    fn polygons_of_pins_and_obstructions_are_read() {
        let src = "MACRO m\n PIN a\n PORT\n LAYER l ;\n RECT 0 0 1 1 ;\n POLYGON 0 0 2 0 2 1 1 1 1 2 0 2 ;\n END\n END a\n OBS\n LAYER o ;\n POLYGON 5 5 6 5 6 7 ;\n END\nEND m\n";
        let (lef, diags) = read(src.as_bytes(), "t.lef").unwrap();
        assert!(diags.is_empty(), "{diags:?}");
        let m = &lef.macros[0];
        assert_eq!(m.pins[0].shapes.len(), 1);
        assert_eq!(m.pins[0].polygons.len(), 1);
        assert_eq!(m.pins[0].polygons[0].layer, "l");
        assert_eq!(
            m.pins[0].polygons[0].points,
            vec![
                (0.0, 0.0),
                (2.0, 0.0),
                (2.0, 1.0),
                (1.0, 1.0),
                (1.0, 2.0),
                (0.0, 2.0)
            ]
        );
        assert_eq!(m.obs_polygons.len(), 1);
        assert_eq!(m.obs_polygons[0].layer, "o");
        assert_eq!(
            m.obs_polygons[0].points,
            vec![(5.0, 5.0), (6.0, 5.0), (6.0, 7.0)]
        );
        assert_eq!(m.obs, Vec::new());
    }

    #[test]
    fn malformed_polygons_are_errors() {
        for inner in [
            "POLYGON 0 0 1 0 ;",
            "POLYGON 0 0 1 0 1 ;",
            "POLYGON 0 0 1 0 1 1 x y ;",
        ] {
            for src in geometry(inner) {
                let err = one_error(&src);
                assert_eq!(codes(&err), vec!["LEF0005"], "{src}: {err:?}");
            }
        }
        let src = "MACRO m\n OBS\n POLYGON 0 0 1 0 1 1 ;\n END\nEND m\n";
        let err = read(src.as_bytes(), "t.lef").unwrap_err();
        assert!(err[0].message.contains("before any `LAYER`"), "{err:?}");
        let src = "VERSION 5.8 ;\nMACRO m\n PIN a\n PORT\n LAYER l ;\n RECT MASK 1 0 0 1 ;\n END\n END a\nEND m\n";
        let err = read(src.as_bytes(), "t.lef").unwrap_err();
        assert_eq!(codes(&err), vec!["LEF0005"]);
        for bad in [
            "RECT MASK x 0 0 1 1 ;",
            "RECT MASK 1.5 0 0 1 1 ;",
            "RECT MASK -1 0 0 1 1 ;",
            "RECT MASK ;",
            "POLYGON MASK 1 0 0 1 0 ;",
        ] {
            let err = one_error(&geometry(bad)[0]);
            assert_eq!(codes(&err), vec!["LEF0005"], "{bad}: {err:?}");
        }
        for (zero, name) in [
            ("RECT MASK 0 0 0 1 1 ;", "RECT MASK"),
            ("POLYGON MASK 0 0 0 1 0 1 1 ;", "POLYGON MASK"),
        ] {
            let err = one_error(&geometry(zero)[0]);
            assert_eq!(codes(&err), vec!["LEF0005"], "{zero}: {err:?}");
            assert!(
                err[0]
                    .message
                    .contains(&format!("the mask number of `{name}` must be positive")),
                "{}",
                err[0].message
            );
        }
    }

    #[test]
    fn missing_semicolon_is_syntax_error() {
        for (src, at) in [
            ("MACRO m\n CLASS CORE\n ORIGIN 0 0 ;\nEND m\n", "ORIGIN"),
            (
                "MACRO m\n PIN a\n DIRECTION INPUT\n USE SIGNAL ;\n END a\nEND m\n",
                "USE",
            ),
            ("MACRO m\n SITE unithd\n SIZE 1 BY 2 ;\nEND m\n", "SIZE"),
            ("MACRO m\n FOREIGN x\n PIN a\n END a\nEND m\n", "PIN"),
            ("MACRO m\n FOO x\n PIN a\n END a\nEND m\n", "PIN"),
            ("MACRO m\n FOREIGN x\nEND m\n", "END"),
            ("MACRO m\n CLASS CORE\nEND m\n", "END"),
        ] {
            let err = read(src.as_bytes(), "t.lef").unwrap_err();
            let syn: Vec<_> = err.iter().filter(|d| d.code() == LEF0001).collect();
            assert_eq!(syn.len(), 1, "{src}");
            let (s, e) = span_of(syn[0]);
            assert_eq!(
                &src[craft_api::diag::text_index(s)..craft_api::diag::text_index(e)],
                at,
                "{src}"
            );
        }
    }

    #[test]
    fn ignored_statements_may_contain_table_words() {
        let src = "\
LAYER met1
  TYPE ROUTING ;
  ACCURRENTDENSITY RMS
    FREQUENCY 1 2
    WIDTH 0.1 0.2
    TABLEENTRIES 1 2 3 4 ;
  DCCURRENTDENSITY AVERAGE TABLEENTRIES 1 2 ;
  SPACINGTABLE
    PARALLELRUNLENGTH 0
    WIDTH 0 0.14
    WIDTH 3 0.28 ;
END met1
";
        let (lef, diags) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(lef.layers.len(), 1);
        assert_eq!(lef.layers[0].rules.spacing_tables.len(), 1);
        assert!(diags.iter().all(|d| d.code() == LEF0003), "{diags:?}");
    }

    #[test]
    fn long_unknown_keyword_is_clipped() {
        let src = format!("{} 1 ;\n", "X".repeat(5000));
        let (_, diags) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code(), LEF0004);
        assert!(diags[0].message.len() < 200, "{}", diags[0].message.len());
    }

    #[test]
    fn ignored_note_names_what_is_lost() {
        let (_, diags) = read(b"MACRO m\n SOURCE USER ;\nEND m\n", "t.lef").unwrap();
        assert!(
            diags[0].message.contains("macro data lost"),
            "{}",
            diags[0].message
        );
    }

    #[test]
    fn via_top_of_stack_only_has_no_semicolon_and_is_noted() {
        // The keyword stands alone (Si2 lef.y rule via_other_option): the layer that follows is
        // not swallowed by it, on the header line or on its own.
        for head in ["VIA v DEFAULT TOPOFSTACKONLY", "VIA v\n TOPOFSTACKONLY\n"] {
            let src = format!(
                "{head}\n LAYER m1 ;\n RECT 0 0 1 1 ;\n LAYER v1 ;\n RECT 0 0 1 1 ;\nEND v\n"
            );
            let (lef, diags) = read(src.as_bytes(), "t.lef").unwrap();
            assert_eq!(lef.vias[0].layers.len(), 2, "{head}");
            assert_eq!(diags.len(), 1, "{diags:?}");
            assert_eq!(diags[0].code(), LEF0003);
            assert_eq!(diags[0].payload["construct"], "TOPOFSTACKONLY");
            assert_eq!(diags[0].payload["context"], "VIA");
            assert!(
                diags[0].message.contains("obsolete"),
                "{}",
                diags[0].message
            );
        }
    }

    #[test]
    fn missing_end_is_error() {
        let src = "MACRO m\n PIN a\n DIRECTION INPUT ;\n";
        let err = read(src.as_bytes(), "t.lef").unwrap_err();
        assert_eq!(codes(&err), vec!["LEF0001"]);
        assert_eq!(span_of(&err[0]).1, src.len() as u64);
        // An unfinished statement too.
        let src = "MACRO m\n CLASS CORE";
        let err = read(src.as_bytes(), "t.lef").unwrap_err();
        assert_eq!(codes(&err), vec!["LEF0001"]);
        assert_eq!(span_of(&err[0]).1, src.len() as u64);
    }

    #[test]
    fn deep_nesting_is_error() {
        let mut src = String::from("MACRO m\nPIN a\n");
        for _ in 0..100_000 {
            src.push_str("PORT\n");
        }
        let err = read(src.as_bytes(), "t.lef").unwrap_err();
        assert_eq!(codes(&err), vec!["LEF0001"]);
        let second = "MACRO m\nPIN a\nPORT\n".len();
        let (s, e) = span_of(&err[0]);
        assert_eq!(craft_api::diag::text_index(s), second);
        assert_eq!(craft_api::diag::text_index(e), second + 4);
    }

    #[test]
    fn wrong_context_opener_is_syntax_error() {
        for src in [
            "MACRO a\nMACRO b\nEND b\nEND a\n",
            "MACRO a\nOBS\nOBS\nEND\nEND a\n",
            "PIN a\nEND a\n",
            "LAYER l\nTYPE CUT ;\nLAYER m ;\nEND l\n",
        ] {
            let err = read(src.as_bytes(), "t.lef").unwrap_err();
            assert_eq!(codes(&err), vec!["LEF0001"], "{src}");
        }
    }

    #[test]
    fn context_decides_blocks() {
        let src = "\
PROPERTYDEFINITIONS
  LAYER LEF58_TYPE STRING ;
END PROPERTYDEFINITIONS
SPACING
  SAMENET a b 0.1 ;
END SPACING
LAYER met1
  TYPE ROUTING ;
  SPACING 0.14 ;
END met1
MACRO m
  PIN a
    PORT
      LAYER met1 ;
        RECT 0 0 1 1 ;
    END
  END a
END m
";
        let (lef, diags) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(lef.layers.len(), 1);
        assert_eq!(lef.macros[0].pins[0].shapes[0].layer, "met1");
        let mut got: Vec<_> = diags
            .iter()
            .map(|d| (d.code().as_str(), d.message.clone()))
            .collect();
        got.sort();
        // The layer `SPACING` is a rule now; the top-level `SPACING` block is still noted.
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(lef.layers[0].rules.spacing[0].min, 0.14);
        assert!(got.iter().all(|(c, _)| *c == "LEF0003"));
        assert!(diags.iter().all(|d| d.severity() == Severity::Note));
    }

    #[test]
    fn ignored_block_skips_to_matching_end() {
        let src = "\
ARRAY arr
  FLOORPLAN fp
  END fp
END arr
VIA v DEFAULT
  LAYER mcon ;
  RECT 0 0 1 1 ;
END v
BEGINEXT \"tag\"
  anything ; END
ENDEXT
SITE s
  SIZE 1 BY 2 ;
END s
";
        let (lef, diags) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(lef.sites.len(), 1);
        // The via is read; the array and the extension are noted.
        assert_eq!(lef.vias.len(), 1);
        assert_eq!(diags.len(), 2, "{diags:?}");
    }

    #[test]
    fn keywords_are_case_insensitive() {
        // The via form of the ASAP7 tech LEF: `Default` after the name; statement keywords in
        // other cases too. Names stay case sensitive.
        let src = "\
VIA VIA12 Default
  Layer M1 ;
 rect -0.02 -0.02 0.02 0.02 ;
  LAYER m2 ;
 RECT -0.02 -0.02 0.02 0.02 ;
End VIA12
end library
";
        let (lef, diags) = read(src.as_bytes(), "t.lef").unwrap();
        assert!(diags.is_empty(), "{diags:?}");
        assert_eq!(lef.vias.len(), 1);
        assert!(lef.vias[0].default);
        let layers: Vec<&str> = lef.vias[0].layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(layers, ["M1", "m2"]);
        // The name after `END` is still compared exactly.
        let err = read(b"VIA v DEFAULT\n  LAYER M1 ;\nEND V\n", "t.lef").unwrap_err();
        assert_eq!(codes(&err), vec!["LEF0001"]);
        assert!(err[0].message.contains("expected `END v`"), "{err:?}");
    }

    #[test]
    fn ignored_and_unknown_fold() {
        let src = "\
FOO a ;
FOO b ;
MACRO m
  SOURCE x ;
  SOURCE y ;
  BAR ;
END m
";
        let (_, diags) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(codes(&diags), vec!["LEF0004", "LEF0003", "LEF0004"]);
        assert_eq!(diags[0].payload["count"], 2);
        assert_eq!(diags[1].payload["count"], 2);
        assert_eq!(diags[2].payload["count"], 1);
    }

    #[test]
    fn bad_values_are_errors() {
        for src in [
            "MANUFACTURINGGRID abc ;",
            "MANUFACTURINGGRID 1e999 ;",
            "UNITS DATABASE MICRONS -5 ; END UNITS",
            "SITE s SIZE 1 2 ; END s",
            "SITE s CLASS CORE ; END s",
            "LAYER l PITCH 1 2 3 ; END l",
            "LAYER l END l",
            "LAYER l TYPE ROUTING ; RESISTANCE 3 ; END l",
            "MACRO m PIN p PORT RECT 0 0 1 1 ; END END p END m",
            "MACRO m OBS LAYER l ; RECT 0 0 1 ; END END m",
        ] {
            let err = read(src.as_bytes(), "t.lef").unwrap_err();
            assert!(
                codes(&err).iter().all(|c| *c == "LEF0005"),
                "{src}: {err:?}"
            );
            assert!(!err.is_empty(), "{src}");
        }
    }

    #[test]
    fn hostile_input_stays_in_bounds() {
        let big = format!("MACRO {}", "x".repeat(1 << 20));
        // (input, whether the read must fail)
        let cases: Vec<(Vec<u8>, bool)> = vec![
            (b"".to_vec(), false),
            (b"\"abc".to_vec(), true),
            (b"# comment".to_vec(), false),
            (b";".to_vec(), true),
            (b"END".to_vec(), true),
            (b"END LIBRARY junk \"".to_vec(), false),
            (b"MACRO \xff\xfe\nEND \xff\xfe\n".to_vec(), true),
            (b"UNITS\nDATABASE MICRONS 1000".to_vec(), true),
            (
                b"MACRO m\nPIN a\nPORT\nLAYER l ;\nRECT 0 0 1".to_vec(),
                true,
            ),
            (b"LAYER l\nTYPE ROUTING ;\nPITCH".to_vec(), true),
            (b"SITE s\nSIZE 1 BY".to_vec(), true),
            (b"ARRAY a\nCANPLACE x ;".to_vec(), true),
            (b"MACRO m\nDENSITY\nLAYER l ;".to_vec(), true),
            (b"PROPERTYDEFINITIONS\nLAYER x STRING ;".to_vec(), true),
            (big.into_bytes(), true),
        ];
        for (src, must_fail) in cases {
            let res = read(&src, "t.lef");
            assert_eq!(
                res.is_err(),
                must_fail,
                "{:?}",
                String::from_utf8_lossy(&src[..src.len().min(80)])
            );
            let diags = match res {
                Ok((_, d)) | Err(d) => d,
            };
            for d in diags {
                for l in &d.locations {
                    crate::span::assert_location_in_bounds(l, "t.lef", src.len());
                }
            }
        }
    }

    fn one_error(src: &str) -> Vec<Diagnostic> {
        read(src.as_bytes(), "t.lef").unwrap_err()
    }

    fn geometry(inner: &str) -> [String; 2] {
        [
            format!(
                "VERSION 5.8 ;\nMACRO m\n PIN a\n  PORT\n   LAYER met1 ;\n   {inner}\n  END\n END a\nEND m\n"
            ),
            format!("VERSION 5.8 ;\nMACRO m\n OBS\n   LAYER met1 ;\n   {inner}\n END\nEND m\n"),
        ]
    }

    #[test]
    fn unsupported_geometry_is_an_error() {
        for inner in [
            "PATH 0 0 1 1 ;",
            "PATH MASK 1 0 0 1 1 ;",
            "PATH ITERATE 0 0 1 1 DO 2 BY 2 STEP 1 1 ;",
            "RECT ITERATE 0 0 1 1 DO 2 BY 2 STEP 1 1 ;",
            "RECT MASK 1 ITERATE 0 0 1 1 DO 2 BY 2 STEP 1 1 ;",
            "POLYGON MASK 1 ITERATE 0 0 1 0 1 1 DO 2 BY 2 STEP 1 1 ;",
            "POLYGON ITERATE 0 0 1 0 1 1 DO 2 BY 2 STEP 1 1 ;",
            "VIA ITERATE 0 0 v1 DO 2 BY 2 STEP 1 1 ;",
            "VIA MASK 1 ITERATE 0 0 v1 DO 2 BY 2 STEP 1 1 ;",
        ] {
            for src in geometry(inner) {
                let err = one_error(&src);
                assert_eq!(codes(&err), vec!["LEF0002"], "{src}: {err:?}");
            }
        }
    }

    #[test]
    fn iterated_shape_error_names_the_iterated_form() {
        let src = &geometry("PATH ITERATE 0 0 1 1 DO 2 BY 2 STEP 1 1 ;")[0];
        let err = one_error(src);
        assert!(
            err[0].message.contains("PATH ITERATE"),
            "{}",
            err[0].message
        );
        let src = &geometry("RECT ITERATE 0 0 1 1 DO 2 BY 2 STEP 1 1 ;")[1];
        let err = one_error(src);
        assert!(
            err[0].message.contains("RECT ITERATE"),
            "{}",
            err[0].message
        );
    }

    #[test]
    fn plain_via_stays_an_ignored_note() {
        for src in geometry("VIA 0 0 v1 ;") {
            let (_, d) = read(src.as_bytes(), "t.lef").unwrap();
            assert_eq!(codes(&d), vec!["LEF0003"]);
            assert_eq!(d[0].severity(), Severity::Note);
        }
    }

    #[test]
    fn layer_clauses_change_geometry_or_are_ignored() {
        let layer = |clause: &str| {
            format!(
                "VERSION 6.0 ;\nMACRO m\n OBS\n  LAYER met1 {clause} ;\n  RECT 0 0 1 1 ;\n END\nEND m\n"
            )
        };
        let err = one_error(&layer("MASK 1"));
        let errors: Vec<_> = err
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .collect();
        assert!(
            errors.len() == 1 && errors[0].code() == LEF0002,
            "MASK 1: {err:?}"
        );
        for clause in [
            "SPACING 0.2",
            "DESIGNRULEWIDTH 0.3",
            "EXCEPTPGNET SPACING 0.2",
            "EXCEPTPGNET",
            "PROPERTY p 1 q 2",
            "REAL",
            "ABSTRACT",
            "NOROUTE",
            "PROPERTY p 1 EXCEPTPGNET ABSTRACT",
        ] {
            let (lef, d) = read(layer(clause).as_bytes(), "t.lef").unwrap();
            assert_eq!(lef.macros[0].obs.len(), 1, "{clause}");
            assert!(
                d.iter()
                    .all(|d| d.code() == LEF0003 && d.severity() == Severity::Note)
            );
            assert!(!d.is_empty(), "{clause}");
        }
        let err = one_error(&layer("BOGUS"));
        assert_eq!(codes(&err), vec!["LEF0005"]);
    }

    #[test]
    fn masked_shapes_keep_geometry_and_mask() {
        let src = "VERSION 5.8 ;\nMACRO m\n PIN a\n  PORT\n   LAYER m1 ;\n   RECT MASK 2 0 0.5 1 1.5 ;\n   RECT 1 1 2 2 ;\n   POLYGON MASK 3 0 0 1 0 1 1 ;\n   POLYGON 0 0 2 0 2 2 ;\n  END\n END a\n OBS\n  LAYER m2 ;\n  RECT MASK 1 3 4 5 6 ;\n  POLYGON MASK 2 0 0 1 0 1 1 ;\n END\nEND m\n";
        let (lef, d) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(d, vec![]);
        let m = &lef.macros[0];
        let masks: Vec<_> = m.pins[0].shapes.iter().map(|s| s.mask).collect();
        assert_eq!(masks, vec![Some(2), None]);
        assert_eq!(m.pins[0].shapes[0].rect, [0.0, 0.5, 1.0, 1.5]);
        assert_eq!(m.pins[0].shapes[0].layer, "m1");
        let masks: Vec<_> = m.pins[0].polygons.iter().map(|s| s.mask).collect();
        assert_eq!(masks, vec![Some(3), None]);
        assert_eq!(m.pins[0].polygons[0].points.len(), 3);
        assert_eq!(m.obs[0].mask, Some(1));
        assert_eq!(m.obs[0].rect, [3.0, 4.0, 5.0, 6.0]);
        assert_eq!(m.obs[0].layer, "m2");
        assert_eq!(m.obs_polygons[0].mask, Some(2));
    }

    #[test]
    fn obstruction_spacing_is_ignored_with_a_note_and_keeps_the_shapes() {
        let src = |clause: &str| {
            format!(
                "VERSION 5.8 ;\nMACRO m\n OBS\n  LAYER m1 {clause} ;\n  RECT 0 0 1 1 ;\n  RECT MASK 1 2 2 3 3 ;\n END\nEND m\n"
            )
        };
        for (clause, name) in [
            ("SPACING 0.05", "SPACING"),
            ("DESIGNRULEWIDTH 0.1", "DESIGNRULEWIDTH"),
            ("EXCEPTPGNET SPACING 0.05", "SPACING"),
        ] {
            let (lef, d) = read(src(clause).as_bytes(), "t.lef").unwrap();
            assert_eq!(lef.macros[0].obs.len(), 2, "{clause}");
            let notes: Vec<_> = d
                .iter()
                .filter(|d| d.payload["construct"] == name)
                .collect();
            assert_eq!(notes.len(), 1, "{clause}: {d:?}");
            assert_eq!(notes[0].code(), LEF0003);
            assert_eq!(notes[0].severity(), Severity::Note);
            assert_eq!(notes[0].payload["context"], "OBS LAYER");
            assert!(
                notes[0].message.contains("spacing that other shapes keep"),
                "{}",
                notes[0].message
            );
        }
        for clause in ["SPACING", "SPACING x", "DESIGNRULEWIDTH"] {
            let err = one_error(&src(clause));
            assert_eq!(codes(&err), vec!["LEF0005"], "{clause}: {err:?}");
        }
    }

    #[test]
    fn busbitchars_and_dividerchar_are_stored_with_defaults() {
        let (lef, d) = read(b"BUSBITCHARS \"<>\" ;\nDIVIDERCHAR \".\" ;\n", "t.lef").unwrap();
        assert_eq!(d, vec![]);
        assert_eq!(lef.bus_bit_chars(), "<>");
        assert_eq!(lef.divider_char(), ".");
        let (lef, _) = read(b"VERSION 5.7 ;", "t.lef").unwrap();
        assert!(lef.busbitchars.is_none() && lef.dividerchar.is_none());
        assert_eq!(lef.bus_bit_chars(), "[]");
        assert_eq!(lef.divider_char(), "/");
        for src in [
            "BUSBITCHARS \"[\" ;",
            "BUSBITCHARS \"[]x\" ;",
            "DIVIDERCHAR \"//\" ;",
            "DIVIDERCHAR \"\" ;",
            "BUSBITCHARS ;",
        ] {
            assert_eq!(codes(&one_error(src)), vec!["LEF0005"], "{src}");
        }
    }

    #[test]
    fn obsolete_blocks_are_skipped_with_notes() {
        let src = "\
ARRAY core
  SITE unit 0 0 N DO 2 BY 2 STEP 1 1 ;
  CANPLACE unit 0 0 N ;
  FLOORPLAN fp
    CANPLACE unit 0 0 N ;
  END fp
END core
IRDROP
  TABLE t 1 1 ;
END IRDROP
NOISETABLE 1 ;
  EDGERATE 1 ;
END NOISETABLE
CORRECTIONTABLE 1 ;
  EDGERATE 1 ;
END CORRECTIONTABLE
MACRO m
  DENSITY
    LAYER met1 ;
      RECT 0 0 1 1 50 ;
  END
  TIMING
    FROMPIN a ;
  END TIMING
  CLASS CORE ;
  SIZE 1 BY 2 ;
END m
";
        let (lef, d) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(lef.macros.len(), 1);
        assert_eq!(lef.macros[0].class.as_deref(), Some("CORE"));
        assert_eq!(codes(&d), vec!["LEF0003"; 6]);
        assert!(d.iter().all(|d| d.severity() == Severity::Note));
    }

    #[test]
    fn site_pattern_in_a_macro_is_noted() {
        let src = "MACRO m\n SITE unit 0 0 N DO 2 BY 1 STEP 1 1 ;\nEND m\n";
        let (lef, d) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(lef.macros[0].site.as_deref(), Some("unit"));
        assert_eq!(codes(&d), vec!["LEF0003"]);
        assert!(d[0].message.contains("SITE pattern"));
    }

    #[test]
    fn macro_properties_are_kept_in_file_order() {
        let src =
            "MACRO m\n PROPERTY sc_abstract \"fit v1 area=25%\" ;\n PROPERTY a 1 b two ;\nEND m\n";
        let (lef, d) = read(src.as_bytes(), "t.lef").unwrap();
        assert!(d.is_empty(), "{d:?}");
        let m = &lef.macros[0];
        assert_eq!(
            m.properties,
            [
                ("sc_abstract".to_owned(), "fit v1 area=25%".to_owned()),
                ("a".to_owned(), "1".to_owned()),
                ("b".to_owned(), "two".to_owned()),
            ]
        );
        assert!(m.is_abstract());
        assert_eq!(m.property("b"), Some("two"));
    }

    #[test]
    fn layout_rule_properties_of_a_macro_are_noted_and_not_kept() {
        let src = "MACRO m\n PROPERTY LEF58_CLASS \"x\" ;\n PROPERTY LEF_CDN_Y 1 ;\n PROPERTY keep 2 ;\nEND m\n";
        let (lef, d) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(
            lef.macros[0].properties,
            [("keep".to_owned(), "2".to_owned())]
        );
        assert_eq!(codes(&d), vec!["LEF0003", "LEF0003"]);
        assert!(d.iter().any(|d| d.message.contains("LEF58_CLASS")), "{d:?}");
        assert!(d.iter().any(|d| d.message.contains("LEF_CDN_Y")), "{d:?}");
    }

    #[test]
    fn a_macro_without_the_property_is_not_abstract() {
        let (lef, _) = read(b"MACRO m\n PROPERTY other 1 ;\nEND m\n", "t.lef").unwrap();
        assert!(!lef.macros[0].is_abstract());
    }

    #[test]
    fn a_macro_property_needs_name_value_pairs() {
        let d = read(b"MACRO m\n PROPERTY lonely ;\nEND m\n", "t.lef")
            .err()
            .unwrap();
        assert_eq!(codes(&d), vec!["LEF0005"]);
        assert!(d[0].message.contains("name value"), "{}", d[0].message);
    }

    #[test]
    fn the_ports_of_a_pin_and_must_join_all_ports_are_read() {
        for name in ["LEF58_MUSTJOINALLPORTS", "LEF_CDN_MUSTJOINALLPORTS"] {
            let src = format!(
                "MACRO m\n PIN y\n  PROPERTY other 1 {name} \"MUSTJOINALLPORTS ;\" ;\n  PORT\n   LAYER m1 ;\n   RECT 0 0 1 1 ;\n   POLYGON 0 0 1 0 1 1 ;\n  END\n  PORT\n   LAYER m1 ;\n   RECT 2 0 3 1 ;\n   RECT 2 2 3 3 ;\n  END\n END y\n PIN a\n  PORT\n   LAYER m1 ;\n   RECT 4 0 5 1 ;\n  END\n END a\nEND m\n"
            );
            let (lef, d) = read(src.as_bytes(), "t.lef").unwrap();
            let [y, a] = lef.macros[0].pins.as_slice() else {
                panic!("two pins: {:?}", lef.macros[0].pins);
            };
            assert!(y.must_join);
            assert!(!a.must_join);
            assert_eq!(
                y.ports,
                [
                    PortEnd {
                        shapes: 1,
                        polygons: 1
                    },
                    PortEnd {
                        shapes: 3,
                        polygons: 1
                    }
                ]
            );
            assert_eq!(
                a.ports,
                [PortEnd {
                    shapes: 1,
                    polygons: 0
                }]
            );
            // The other pair of the statement is still noted as lost.
            assert_eq!(codes(&d), vec!["LEF0003"], "{d:?}");
            assert!(d[0].message.contains("pin data lost"), "{}", d[0].message);
        }
    }

    #[test]
    fn a_value_of_must_join_all_ports_other_than_the_published_one_is_an_error() {
        let src =
            "MACRO m\n PIN y\n  PROPERTY LEF58_MUSTJOINALLPORTS \"MUSTJOIN ;\" ;\n END y\nEND m\n";
        let d = read(src.as_bytes(), "t.lef").err().unwrap();
        assert_eq!(codes(&d), vec!["LEF0005"]);
        assert!(
            d[0].message.contains("MUSTJOINALLPORTS ;"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn via_in_pin_only_is_read_by_both_names() {
        for name in ["LEF58_VIAINPINONLY", "LEF_CDN_VIAINPINONLY"] {
            let src = format!(
                "MACRO m\n PIN y\n  PROPERTY {name} \"VIAINPINONLY ;\" ;\n END y\n PIN a\n END a\nEND m\n"
            );
            let (lef, d) = read(src.as_bytes(), "t.lef").unwrap();
            let [y, a] = lef.macros[0].pins.as_slice() else {
                panic!("two pins: {:?}", lef.macros[0].pins);
            };
            assert!(y.via_in_pin_only && !y.must_join);
            assert!(!a.via_in_pin_only);
            assert!(codes(&d).is_empty(), "{d:?}");
        }
    }

    #[test]
    fn a_value_of_via_in_pin_only_other_than_the_published_one_is_an_error() {
        let src =
            "MACRO m\n PIN y\n  PROPERTY LEF58_VIAINPINONLY \"VIAINPIN ;\" ;\n END y\nEND m\n";
        let d = read(src.as_bytes(), "t.lef").err().unwrap();
        assert_eq!(codes(&d), vec!["LEF0005"]);
        assert!(d[0].message.contains("VIAINPINONLY ;"), "{}", d[0].message);
    }

    #[test]
    fn aliases_are_an_error() {
        assert_eq!(
            codes(&one_error("VERSION 5.8 ;\n&ALIAS &&x = 1 ;")),
            vec!["LEF0002"]
        );
    }

    #[test]
    fn lef58_and_cdn_properties_match_by_prefix() {
        let src = "LAYER l\n TYPE ROUTING ;\n PROPERTY LEF58_NOSUCHRULE \"x\" ;\n PROPERTY LEF_CDN_X \"y\" ;\nEND l\n";
        let (_, d) = read(src.as_bytes(), "t.lef").unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0003),
            pairs(&[
                ("LAYER PROPERTY", "LEF58_NOSUCHRULE"),
                ("LAYER PROPERTY", "LEF_CDN_X")
            ])
        );
    }

    /// The `(context, construct)` of every diagnostic with `code`, from the payload.
    fn constructs_of(d: &[Diagnostic], code: &Code) -> Vec<(String, String)> {
        d.iter()
            .filter(|d| d.code() == *code)
            .map(|d| {
                (
                    d.payload["context"].as_str().unwrap_or_default().to_owned(),
                    d.payload["construct"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                )
            })
            .collect()
    }

    fn pairs(want: &[(&str, &str)]) -> Vec<(String, String)> {
        want.iter()
            .map(|(c, n)| ((*c).to_owned(), (*n).to_owned()))
            .collect()
    }

    /// One construct of each kind that LEF 6.0 adds, in a file that declares `version`.
    fn six_zero_constructs(version: &str) -> String {
        format!(
            "VERSION {version} ;
SITE s
  CLASS CORE ;
  PROPERTY k \"v\" ;
  SIZE 1 BY 2 ;
END s
LAYER m1
  TYPE ROUTING ;
  MANUFACTURINGGRID 0.005 ;
END m1
MACRO m
  PIN a
    PORT
      LAYER m1 PROPERTY k \"v\" ;
        RECT 0 0 1 1 ;
    END
  END a
  OBS
    LAYER m1 REAL ;
      RECT 0 0 1 1 ;
  END
  OBSSPACING MIN ;
END m
"
        )
    }

    #[test]
    fn six_zero_additions_warn_in_an_older_file() {
        let (_, d) = read(six_zero_constructs("6.0").as_bytes(), "t.lef").unwrap();
        assert_eq!(constructs_of(&d, &LEF0007), vec![]);
        for older in ["5.8", "5.7"] {
            let (lef, d) = read(six_zero_constructs(older).as_bytes(), "t.lef").unwrap();
            assert_eq!(lef.macros[0].obs.len(), 1);
            assert_eq!(
                constructs_of(&d, &LEF0007),
                pairs(&[
                    ("SITE", "PROPERTY"),
                    ("LAYER", "MANUFACTURINGGRID"),
                    ("PORT LAYER", "PROPERTY"),
                    ("OBS LAYER", "REAL"),
                    ("MACRO", "OBSSPACING"),
                ]),
                "{older}"
            );
            let w: Vec<_> = d.iter().filter(|d| d.code() == LEF0007).collect();
            assert!(w.iter().all(|w| w.severity() == Severity::Warning));
            assert!(
                w.iter()
                    .all(|w| w.message.contains("is defined from LEF 6.0")
                        && w.message.contains(&format!("VERSION {older}"))),
                "{w:?}"
            );
        }
    }

    #[test]
    fn five_eight_additions_warn_in_a_5_7_file() {
        let src = |v: &str| {
            format!(
                "VERSION {v} ;\nFIXEDMASK ;\nLAYER m1\n TYPE ROUTING ;\n MASK 2 ;\nEND m1\nMACRO m\n FIXEDMASK ;\nEND m\n"
            )
        };
        let (_, d) = read(src("5.7").as_bytes(), "t.lef").unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0007),
            pairs(&[
                ("top", "FIXEDMASK"),
                ("LAYER", "MASK"),
                ("MACRO", "FIXEDMASK")
            ])
        );
        assert!(d[0].message.contains("is defined from LEF 5.8"), "{d:?}");
        for v in ["5.8", "6.0"] {
            let (_, d) = read(src(v).as_bytes(), "t.lef").unwrap();
            assert_eq!(constructs_of(&d, &LEF0007), vec![], "{v}");
        }
        // A masked shape is read in every version, and a 5.7 file is also warned.
        let shape =
            "VERSION 5.7 ;\nMACRO m\n OBS\n  LAYER m1 ;\n  RECT MASK 1 0 0 1 1 ;\n END\nEND m\n";
        let (lef, d) = read(shape.as_bytes(), "t.lef").unwrap();
        assert_eq!(constructs_of(&d, &LEF0007), pairs(&[("OBS", "RECT MASK")]));
        assert_eq!(lef.macros[0].obs[0].mask, Some(1));
        let poly = "VERSION 5.7 ;\nMACRO m\n PIN a\n  PORT\n  LAYER m1 ;\n  POLYGON MASK 1 0 0 1 0 1 1 ;\n  END\n END a\nEND m\n";
        let (lef, d) = read(poly.as_bytes(), "t.lef").unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0007),
            pairs(&[("PORT", "POLYGON MASK")])
        );
        assert_eq!(lef.macros[0].pins[0].polygons[0].mask, Some(1));
    }

    #[test]
    fn removed_constructs_warn_in_a_6_0_file() {
        let src = |v: &str| {
            format!(
                "VERSION {v} ;\nMACRO m\n PROPERTY LEF58_OBSSPACING \"OBSSPACING MIN ;\" ;\n PIN a\n  NETEXPR \"p VDD\" ;\n  NETEXPR \"q VDD\" ;\n END a\nEND m\nLAYER m1\n TYPE ROUTING ;\n PROPERTY LEF58_MANUFACTURINGGRID \"MANUFACTURINGGRID 0.005 ;\" ;\nEND m1\n"
            )
        };
        let (_, d) = read(src("6.0").as_bytes(), "t.lef").unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0007),
            pairs(&[
                ("PROPERTY", "LEF58_OBSSPACING"),
                ("PIN", "NETEXPR"),
                ("PROPERTY", "LEF58_MANUFACTURINGGRID"),
            ])
        );
        let netexpr = d
            .iter()
            .find(|d| d.code() == LEF0007 && d.payload["construct"] == "NETEXPR")
            .unwrap();
        assert_eq!(netexpr.payload["count"], 2);
        assert!(
            netexpr.message.contains("is removed in LEF 6.0"),
            "{}",
            netexpr.message
        );
        for v in ["5.7", "5.8"] {
            let (_, d) = read(src(v).as_bytes(), "t.lef").unwrap();
            assert_eq!(constructs_of(&d, &LEF0007), vec![], "{v}");
        }
        // An alias is an error in every version; 6.0 removes it.
        let err = one_error("VERSION 6.0 ;\n&ALIAS &&x = 1 ;\n");
        assert_eq!(constructs_of(&err, &LEF0007), pairs(&[("top", "&ALIAS")]));
        assert!(err.iter().any(|d| d.code() == LEF0002));
    }

    #[test]
    fn unchecked_versions_give_one_note() {
        let body = "LAYER m1\n TYPE ROUTING ;\n MASK 2 ;\n MANUFACTURINGGRID 0.005 ;\nEND m1\n";
        let (_, d) = read(body.as_bytes(), "t.lef").unwrap();
        let n: Vec<_> = d.iter().filter(|d| d.code() == LEF0008).collect();
        assert_eq!(n.len(), 1, "{d:?}");
        assert_eq!(n[0].severity(), Severity::Note);
        assert_eq!(n[0].payload["count"], 2);
        assert!(d.iter().all(|d| d.code() != LEF0007 && d.code() != LEF0009));
        let (_, d) = read(format!("VERSION 5.5 ;\n{body}").as_bytes(), "t.lef").unwrap();
        let n: Vec<_> = d.iter().filter(|d| d.code() == LEF0009).collect();
        assert_eq!(n.len(), 1, "{d:?}");
        assert!(n[0].message.contains("VERSION 5.5"), "{}", n[0].message);
        assert_eq!(n[0].payload["count"], 2);
        assert!(d.iter().all(|d| d.code() != LEF0007 && d.code() != LEF0008));
        // Nothing to check, nothing to say.
        let (_, d) = read(
            b"VERSION 5.5 ;\nLAYER m1\n TYPE ROUTING ;\nEND m1\n",
            "t.lef",
        )
        .unwrap();
        assert_eq!(d, vec![]);
        let (_, d) = read(b"LAYER m1\n TYPE ROUTING ;\nEND m1\n", "t.lef").unwrap();
        assert_eq!(d, vec![]);
    }

    #[test]
    fn pin_port_rules_are_ignored_in_6_0_only() {
        let src = |v: &str, clause: &str| {
            format!(
                "VERSION {v} ;\nMACRO m\n PIN a\n  PORT\n   LAYER m1 {clause} ;\n   RECT 0 0 1 1 ;\n  END\n END a\nEND m\n"
            )
        };
        for clause in [
            "SPACING 0.2",
            "DESIGNRULEWIDTH 0.3",
            "EXCEPTPGNET SPACING 0.2",
        ] {
            let (lef, d) = read(src("6.0", clause).as_bytes(), "t.lef").unwrap();
            assert_eq!(lef.macros[0].pins[0].shapes.len(), 1, "{clause}");
            let name = if clause.contains("DESIGNRULEWIDTH") {
                "DESIGNRULEWIDTH"
            } else {
                "SPACING"
            };
            assert_eq!(
                constructs_of(&d, &LEF0010),
                pairs(&[("PORT LAYER", name)]),
                "{clause}"
            );
            for v in ["5.7", "5.8", "5.5"] {
                let err = one_error(&src(v, clause));
                let errors: Vec<_> = err
                    .iter()
                    .filter(|d| d.severity() == Severity::Error)
                    .map(Diagnostic::code)
                    .collect();
                assert_eq!(errors, vec![LEF0002], "{v} {clause}");
            }
        }
        // Without a version, the rule is an error.
        let none = src("6.0", "SPACING 0.2").replacen("VERSION 6.0 ;\n", "", 1);
        let err = one_error(&none);
        let errors: Vec<_> = err
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(Diagnostic::code)
            .collect();
        assert_eq!(errors, vec![LEF0002]);
        assert_eq!(constructs_of(&err, &LEF0010), vec![]);
        // A missing or bad value is still an error.
        for clause in ["SPACING", "SPACING x"] {
            let err = one_error(&src("6.0", clause));
            assert_eq!(codes(&err), vec!["LEF0005"], "{clause}: {err:?}");
        }
        // An obstruction skips the rule with a note and keeps its shapes.
        let obs = "VERSION 6.0 ;\nMACRO m\n OBS\n  LAYER m1 SPACING 0.2 ;\n  RECT 0 0 1 1 ;\n END\nEND m\n";
        let (lef, d) = read(obs.as_bytes(), "t.lef").unwrap();
        assert_eq!(lef.macros[0].obs.len(), 1);
        assert_eq!(
            constructs_of(&d, &LEF0003),
            pairs(&[("OBS LAYER", "SPACING")])
        );
        // The obstruction kinds do not apply to a pin shape: noted, not an error.
        let (_, d) = read(src("6.0", "REAL").as_bytes(), "t.lef").unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0003),
            pairs(&[("PORT LAYER", "REAL")])
        );
    }

    #[test]
    fn hand_written_6_0_library_reads() {
        let (lef, d) = read(craft_testdata::LEF60.as_bytes(), "lef60.lef").unwrap();
        assert_eq!(lef.version.as_deref(), Some("6.0"));
        assert!(
            d.iter()
                .all(|d| d.severity() == Severity::Note && d.code() == LEF0003),
            "{d:#?}"
        );
        assert_eq!(lef.sites[0].size, (0.46, 2.72));
        let names: Vec<_> = lef.layers.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, ["li1", "mcon", "met1"]);
        let m = &lef.macros[0];
        assert_eq!(m.name, "inv_1");
        assert_eq!(m.pins.len(), 2);
        assert_eq!(m.pins[0].shapes.len(), 1);
        assert_eq!(m.pins[1].shapes.len(), 1);
        assert_eq!(m.obs.len(), 3);
        let ignored = constructs_of(&d, &LEF0003);
        for want in [
            ("top", "PROPERTYDEFINITIONS"),
            ("SITE", "PROPERTY"),
            ("PORT LAYER", "PROPERTY"),
            ("PORT", "VIA"),
            ("PIN", "PROPERTY"),
            ("PORT LAYER", "REAL"),
            ("OBS LAYER", "PROPERTY"),
            ("OBS LAYER", "REAL"),
            ("OBS LAYER", "ABSTRACT"),
            ("OBS LAYER", "EXCEPTPGNET"),
            ("OBS LAYER", "NOROUTE"),
            ("MACRO", "OBSSPACING"),
            ("PROPERTY", "LEF_CDN_CLASS"),
        ] {
            assert!(
                ignored.contains(&(want.0.to_owned(), want.1.to_owned())),
                "{want:?} not noted: {ignored:?}"
            );
        }
        // The same file declared as 5.8: every 6.0 construct is warned.
        let older = craft_testdata::LEF60.replacen("VERSION 6.0", "VERSION 5.8", 1);
        let (_, d) = read(older.as_bytes(), "lef58.lef").unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0007),
            pairs(&[
                ("PROPERTYDEFINITIONS", "PORTOBS"),
                ("PROPERTYDEFINITIONS", "SITE"),
                ("SITE", "PROPERTY"),
                ("LAYER", "MANUFACTURINGGRID"),
                ("PORT LAYER", "PROPERTY"),
                ("PORT VIA", "PROPERTY"),
                ("PORT LAYER", "REAL"),
                ("OBS LAYER", "PROPERTY"),
                ("OBS LAYER", "REAL"),
                ("OBS LAYER", "ABSTRACT"),
                ("OBS LAYER", "NOROUTE"),
                ("MACRO", "OBSSPACING"),
            ])
        );
    }

    #[test]
    fn property_values_do_not_end_the_property() {
        let obs = |clause: &str| {
            format!(
                "VERSION 6.0 ;\nMACRO m\n OBS\n  LAYER m1 {clause} ;\n  RECT 0 0 1 1 ;\n END\nEND m\n"
            )
        };
        for value in [
            "\"SPACING\"",
            "\"MASK\"",
            "\"REAL\"",
            "SPACING",
            "MASK",
            "REAL",
            "3",
        ] {
            let src = obs(&format!("PROPERTY k {value} ABSTRACT"));
            let (lef, d) =
                read(src.as_bytes(), "t.lef").unwrap_or_else(|e| panic!("{value}: {e:#?}"));
            assert_eq!(lef.macros[0].obs.len(), 1, "{value}");
            assert_eq!(
                constructs_of(&d, &LEF0003),
                pairs(&[("OBS LAYER", "PROPERTY"), ("OBS LAYER", "ABSTRACT")]),
                "{value}"
            );
        }
        // A keyword can name a property; several pairs follow one PROPERTY.
        let src = obs("PROPERTY REAL 1 q \"MASK\" NOROUTE");
        let (_, d) = read(src.as_bytes(), "t.lef").unwrap_or_else(|e| panic!("{e:#?}"));
        assert_eq!(
            constructs_of(&d, &LEF0003),
            pairs(&[("OBS LAYER", "PROPERTY"), ("OBS LAYER", "NOROUTE")])
        );
        // The same in a pin port: a quoted SPACING is a value, not the rule.
        let port = "VERSION 5.8 ;\nMACRO m\n PIN a\n  PORT\n   LAYER m1 PROPERTY k \"SPACING\" ;\n   RECT 0 0 1 1 ;\n  END\n END a\nEND m\n";
        let (_, d) = read(port.as_bytes(), "t.lef").unwrap_or_else(|e| panic!("{e:#?}"));
        assert!(d.iter().all(|d| d.code() != LEF0002), "{d:#?}");
        // A property needs a name and a value.
        for clause in ["PROPERTY", "PROPERTY k"] {
            let err = one_error(&obs(clause));
            let errors: Vec<_> = err
                .iter()
                .filter(|d| d.severity() == Severity::Error)
                .map(Diagnostic::code)
                .collect();
            assert_eq!(errors, vec![LEF0005], "{clause}");
        }
    }

    #[test]
    fn skipped_vias_and_property_types_are_checked() {
        let port = |v: &str, via: &str| {
            format!(
                "VERSION {v} ;\nMACRO m\n PIN a\n  PORT\n   LAYER m1 ;\n   {via}\n  END\n END a\n OBS\n  {via}\n END\nEND m\n"
            )
        };
        let (_, d) = read(
            port("5.8", "VIA PROPERTY k \"v\" MASK 1 0 0 v1 ;").as_bytes(),
            "t.lef",
        )
        .unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0007),
            pairs(&[("PORT VIA", "PROPERTY"), ("OBS VIA", "PROPERTY")])
        );
        let (_, d) = read(
            port("5.7", "VIA PROPERTY k 2 l 3 MASK 1 0 0 v1 ;").as_bytes(),
            "t.lef",
        )
        .unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0007),
            pairs(&[
                ("PORT VIA", "PROPERTY"),
                ("PORT VIA", "MASK"),
                ("OBS VIA", "PROPERTY"),
                ("OBS VIA", "MASK"),
            ])
        );
        // A via named MASK is no mask clause; 6.0 defines both clauses.
        let (_, d) = read(port("5.7", "VIA 0 0 MASK ;").as_bytes(), "t.lef").unwrap();
        assert_eq!(constructs_of(&d, &LEF0007), vec![]);
        let (_, d) = read(
            port("6.0", "VIA PROPERTY k 2 MASK 1 0 0 v1 ;").as_bytes(),
            "t.lef",
        )
        .unwrap();
        assert_eq!(constructs_of(&d, &LEF0007), vec![]);
        let defs = |v: &str| {
            format!(
                "VERSION {v} ;\nPROPERTYDEFINITIONS\n  LAYER SITE STRING ;\n  PORTOBS a STRING \"PORTOBS ; SITE\" ;\n  SITE b INTEGER RANGE 1 2 ;\nEND PROPERTYDEFINITIONS\n"
            )
        };
        let (_, d) = read(defs("5.8").as_bytes(), "t.lef").unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0007),
            pairs(&[
                ("PROPERTYDEFINITIONS", "PORTOBS"),
                ("PROPERTYDEFINITIONS", "SITE")
            ])
        );
        let w = d.iter().find(|d| d.code() == LEF0007).unwrap();
        assert_eq!(w.payload["count"], 1);
        let (_, d) = read(defs("6.0").as_bytes(), "t.lef").unwrap();
        assert_eq!(constructs_of(&d, &LEF0007), vec![]);
    }

    #[test]
    fn a_mask_on_a_port_layer_warns_in_5_7() {
        let src = "VERSION 5.7 ;\nMACRO m\n PIN a\n  PORT\n   LAYER m1 MASK 1 ;\n   RECT 0 0 1 1 ;\n  END\n END a\nEND m\n";
        let err = one_error(src);
        assert_eq!(
            constructs_of(&err, &LEF0007),
            pairs(&[("PORT LAYER", "MASK")])
        );
        assert_eq!(err.iter().filter(|d| d.code() == LEF0002).count(), 1);
        let err = one_error(&src.replace("5.7", "5.8"));
        assert_eq!(constructs_of(&err, &LEF0007), vec![]);
    }

    #[test]
    fn constructs_before_a_late_version_are_checked() {
        let body = "LAYER m1\n TYPE ROUTING ;\n MANUFACTURINGGRID 0.005 ;\nEND m1\n";
        let (_, d) = read(format!("{body}VERSION 5.8 ;\n").as_bytes(), "t.lef").unwrap();
        assert_eq!(
            constructs_of(&d, &LEF0007),
            pairs(&[("LAYER", "MANUFACTURINGGRID")])
        );
        assert!(d.iter().all(|d| d.code() != LEF0008), "{d:#?}");
        let (_, d) = read(format!("{body}VERSION 6.0 ;\n").as_bytes(), "t.lef").unwrap();
        assert_eq!(codes(&d), Vec::<&str>::new());
        let (_, d) = read(format!("{body}VERSION 5.5 ;\n").as_bytes(), "t.lef").unwrap();
        assert_eq!(codes(&d), vec!["LEF0009"]);
        assert_eq!(d[0].payload["count"], 1);
    }

    #[test]
    fn end_library_stops_reading() {
        let (lef, _) = read(b"END LIBRARY\nGARBAGE \"", "t.lef").unwrap();
        assert_eq!(lef.macros.len(), 0);
    }

    #[test]
    fn syntax_error_code_is_lef0001() {
        assert_eq!(LEF0001.as_str(), "LEF0001");
    }

    #[test]
    fn sky130_tech_lef() {
        let path = craft_testdata::sky130_hd().join("sky130_fd_sc_hd__nom.tlef");
        let src = std::fs::read(path).unwrap();
        let (lef, diags) = read(&src, "tech.tlef").unwrap();
        assert!(
            !diags.iter().any(|d| d.code() == LEF0004),
            "unknown constructs: {diags:?}"
        );
        assert_eq!(lef.dbu_per_micron.as_ref().unwrap().value, 1000);
        assert!(close(lef.manufacturing_grid.as_ref().unwrap().value, 0.005));
        let names: Vec<_> = lef.sites.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["unithd", "unithddbl"]);
        assert_eq!(lef.sites[0].size, (0.46, 2.72));
        assert_eq!(lef.sites[1].size, (0.46, 5.44));
        let li1 = lef.layers.iter().find(|l| l.name == "li1").unwrap();
        assert_eq!(li1.rpersq, Some(12.8));
        assert_eq!(li1.cpersqdist, Some(36.9866e-6));
        assert_eq!(li1.edge_capacitance, Some(40.697e-6));
        assert_eq!(li1.pitch, Some((0.46, 0.34)));
        assert_eq!(lef.macros.len(), 0);
        // The routing data: 25 fixed vias and 25 generate rules, each with three layers.
        assert_eq!(lef.vias.len(), 25);
        assert_eq!(lef.via_rules.len(), 25);
        assert!(lef.vias.iter().all(|v| v.default && v.layers.len() == 3));
        assert!(
            lef.via_rules
                .iter()
                .all(|r| r.generate && r.layers.len() == 3)
        );
        let v = &lef.vias[0];
        assert_eq!(v.name, "L1M1_PR");
        assert_eq!(v.layers[2].name, "met1");
        let rects: Vec<_> = v.layers[2].rects.iter().map(|r| r.rect).collect();
        assert_eq!(rects, [[-0.145, -0.115, 0.145, 0.115]]);
        let r = &lef.via_rules[0];
        assert_eq!(r.layers[1].enclosure, Some((0.06, 0.03)));
        assert_eq!(r.layers[2].spacing, Some((0.36, 0.36)));
        let met1 = &lef.layers.iter().find(|l| l.name == "met1").unwrap().rules;
        assert_eq!(met1.area_um2, Some(0.083));
        assert_eq!(met1.min_enclosed_area[0].area_um2, 0.14);
        assert_eq!(met1.max_density_pct, Some(70.0));
        assert_eq!(met1.density_window, Some((700.0, 700.0)));
        assert_eq!(met1.density_step, Some(70.0));
        assert_eq!(
            met1.spacing_tables,
            vec![crate::SpacingTable::ParallelRunLength {
                lengths: vec![0.0],
                widths: vec![0.0, 3.0],
                spacing: vec![0.14, 0.28],
            }]
        );
        let mcon = &lef.layers.iter().find(|l| l.name == "mcon").unwrap().rules;
        assert_eq!(mcon.spacing[0].min, 0.19);
        assert_eq!(mcon.enclosure.len(), 2);
        assert_eq!(mcon.enclosure[1].overhang2, 0.06);
        // Nothing of the routing data is dropped: the notes left are antenna, current
        // density, thickness, property and the top-level settings.
        let ignored = constructs_of(&diags, &LEF0003);
        for (ctx, name) in &ignored {
            assert!(
                !matches!(
                    ctx.as_str(),
                    "VIA" | "VIARULE" | "VIARULE GENERATE" | "LAYER SPACING"
                ) && !matches!(
                    name.as_str(),
                    "SPACING"
                        | "SPACINGTABLE"
                        | "AREA"
                        | "ENCLOSURE"
                        | "MINENCLOSEDAREA"
                        | "MAXIMUMDENSITY"
                        | "DENSITYCHECKWINDOW"
                        | "DENSITYCHECKSTEP"
                ),
                "{ctx} {name}"
            );
        }
    }

    #[test]
    fn sky130_cell_lef() {
        let dir = craft_testdata::sky130_hd().join("cells");
        let mut n = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|e| e != "lef") {
                continue;
            }
            let src = std::fs::read(&path).unwrap();
            let (lef, diags) =
                read(&src, "cell.lef").unwrap_or_else(|d| panic!("{}: {d:?}", path.display()));
            assert!(
                !diags.iter().any(|d| d.code() == LEF0004),
                "{}: {diags:?}",
                path.display()
            );
            assert_eq!(lef.macros.len(), 1, "{}", path.display());
            if lef.macros[0].name == "sky130_fd_sc_hd__inv_1" {
                let m = &lef.macros[0];
                assert_eq!(m.size, Some((1.38, 2.72)));
                assert_eq!(m.site.as_deref(), Some("unithd"));
                let mut pins: Vec<_> = m.pins.iter().map(|p| p.name.as_str()).collect();
                pins.sort_unstable();
                assert_eq!(pins, vec!["A", "VGND", "VNB", "VPB", "VPWR", "Y"]);
            }
            n += 1;
        }
        assert_eq!(n, 437);
    }
}
