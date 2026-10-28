//! The text reader: tokens to a syntax tree, names to IDs, then the IR.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use sc_api::diag::Diagnostic;
use sc_core::id::{DpRegionId, NameId};
use sc_db::Txn;

use super::lex::{Tok, Token, check_layout, lex};
use super::{MAX_CONST_WORDS, MAX_TEXT_BYTES, Span, TextError, kind_from_text, pred_from_text};
use crate::bits::Bits;
use crate::codes::{WRD0115, WRD0201, WRD0202, WRD0203, WRD0204, WRD0205, WRD0206, WRD0207};
use crate::ids::{MAX_WIDTH, NONE, ValueId, WModuleId};
use crate::ir::{REG_ASYNC, REG_ENABLE, REG_RESET, WordIr};
use crate::knobs::WordKnobs;
use crate::op::{OpKind, SrcSpan};
use crate::verify::{VerifyOptions, verify};

// ----- syntax tree -----

struct Name<'a> {
    name: &'a str,
    span: Span,
}

enum Extra {
    None,
    Name(String),
    Hex(Span),
    Pred(crate::op::Pred),
    Num(u32),
    /// The name and the flags of a register, latch or clock gate.
    Seq(String, u32),
    Inst {
        callee: String,
        callee_span: Span,
        name: String,
    },
}

struct Loc {
    file: String,
    start: u32,
    end: u32,
}

struct Line<'a> {
    results: Vec<Name<'a>>,
    kind: OpKind,
    args: Vec<Name<'a>>,
    extra: Extra,
    types: Vec<(u32, Span)>,
    region: Option<(u32, Span)>,
    loc: Option<Loc>,
}

struct ModuleAst<'a> {
    library: bool,
    name: String,
    name_span: Span,
    lines: Vec<Line<'a>>,
}

struct RegionAst {
    key: u32,
    span: Span,
    name: String,
}

struct Ast<'a> {
    regions: Vec<RegionAst>,
    modules: Vec<ModuleAst<'a>>,
}

// ----- syntax -----

struct P<'a> {
    src: &'a str,
    toks: &'a [Token],
    pos: usize,
}

type R<T> = Result<T, TextError>;

fn fail<T>(span: Span, msg: impl Into<String>) -> R<T> {
    Err(TextError {
        code: WRD0201,
        span,
        msg: msg.into(),
    })
}

impl<'a> P<'a> {
    fn peek(&self) -> &Token {
        // The list ends with `Eof` and `next` never moves past it.
        &self.toks[self.pos.min(self.toks.len() - 1)]
    }

    fn bump(&mut self) -> Token {
        let t = self.peek().clone();
        if t.tok != Tok::Eof {
            self.pos += 1;
        }
        t
    }

    fn text(&self, span: Span) -> &'a str {
        &self.src[span.range()]
    }

    fn expect(&mut self, tok: &Tok, what: &str) -> R<Span> {
        let t = self.bump();
        if &t.tok == tok {
            Ok(t.span)
        } else {
            fail(t.span, format!("expected {what}"))
        }
    }

    fn string(&mut self, what: &str) -> R<(String, Span)> {
        let t = self.bump();
        match t.tok {
            Tok::Str(s) => Ok((s, t.span)),
            _ => fail(t.span, format!("expected {what}")),
        }
    }

    fn dec(&mut self, what: &str) -> R<(u32, Span)> {
        let t = self.bump();
        match t.tok {
            Tok::Dec(n) => Ok((n, t.span)),
            _ => fail(t.span, format!("expected {what}")),
        }
    }

    fn value(&mut self) -> R<Name<'a>> {
        let t = self.bump();
        if t.tok == Tok::Value {
            Ok(Name {
                name: &self.text(t.span)[1..],
                span: t.span,
            })
        } else {
            fail(t.span, "expected a value such as `%0`")
        }
    }

    fn is_ident(&self, word: &str) -> bool {
        let t = self.peek();
        t.tok == Tok::Ident && self.text(t.span) == word
    }

    fn end_of_line(&mut self) -> R<()> {
        let t = self.bump();
        match t.tok {
            Tok::Newline => Ok(()),
            Tok::Eof => fail(t.span, "the text must end with a newline"),
            _ => fail(t.span, "expected the end of the line"),
        }
    }

    /// One or more values separated by commas.
    fn values(&mut self) -> R<Vec<Name<'a>>> {
        let mut v = vec![self.value()?];
        while self.peek().tok == Tok::Comma {
            self.pos += 1;
            v.push(self.value()?);
        }
        Ok(v)
    }

    /// Exactly `n` values separated by commas.
    fn values_n(&mut self, n: usize) -> R<Vec<Name<'a>>> {
        let mut v = vec![self.value()?];
        while v.len() < n {
            self.expect(&Tok::Comma, "`,`")?;
            v.push(self.value()?);
        }
        Ok(v)
    }

    fn header(&mut self) -> R<()> {
        let t = self.bump();
        let bad = |span, msg: &str| {
            Err(TextError {
                code: WRD0204,
                span,
                msg: msg.to_owned(),
            })
        };
        if t.tok != Tok::Ident || self.text(t.span) != "sc.word" {
            return bad(t.span, "the text must start with `sc.word 1`");
        }
        let v = self.bump();
        match v.tok {
            Tok::Dec(1) => {}
            Tok::Dec(n) => {
                return bad(v.span, &format!("the version {n} is not supported, only 1"));
            }
            _ => return bad(v.span, "the version is missing after `sc.word`"),
        }
        self.end_of_line()
    }

    fn ast(&mut self) -> R<Ast<'a>> {
        self.header()?;
        let mut ast = Ast {
            regions: Vec::new(),
            modules: Vec::new(),
        };
        loop {
            let t = self.peek().clone();
            if t.tok == Tok::Eof {
                return Ok(ast);
            }
            if t.tok == Tok::Newline {
                return fail(t.span, "blank lines are not allowed");
            }
            if self.is_ident("dp_region") {
                if !ast.modules.is_empty() {
                    return fail(t.span, "`dp_region` lines come before the modules");
                }
                self.pos += 1;
                let k = self.bump();
                let Tok::Region(key) = k.tok else {
                    return fail(k.span, "expected a region such as `#0`");
                };
                let (name, _) = self.string("the region name")?;
                self.end_of_line()?;
                ast.regions.push(RegionAst {
                    key,
                    span: k.span,
                    name,
                });
            } else if self.is_ident("module") || self.is_ident("library") {
                let library = self.is_ident("library");
                self.pos += 1;
                ast.modules.push(self.module(library)?);
            } else {
                return fail(t.span, "expected `dp_region`, `module` or `library`");
            }
        }
    }

    fn module(&mut self, library: bool) -> R<ModuleAst<'a>> {
        let (name, name_span) = self.string("the module name")?;
        self.expect(&Tok::LBrace, "`{`")?;
        self.end_of_line()?;
        let mut lines = Vec::new();
        loop {
            let t = self.peek().clone();
            match t.tok {
                Tok::Newline => return fail(t.span, "blank lines are not allowed"),
                Tok::RBrace => {
                    self.pos += 1;
                    self.end_of_line()?;
                    return Ok(ModuleAst {
                        library,
                        name,
                        name_span,
                        lines,
                    });
                }
                Tok::Eof => return fail(t.span, "the module is not closed by `}`"),
                _ => lines.push(self.line(library)?),
            }
        }
    }

    fn line(&mut self, library: bool) -> R<Line<'a>> {
        let first = self.peek().span;
        let mut results = Vec::new();
        if self.peek().tok == Tok::Value {
            results.push(self.value()?);
            while self.peek().tok == Tok::Comma {
                self.pos += 1;
                results.push(self.value()?);
            }
            self.expect(&Tok::Eq, "`=`")?;
        }
        let t = self.bump();
        let kind = if t.tok == Tok::Ident {
            kind_from_text(self.text(t.span))
        } else {
            None
        };
        let Some(kind) = kind else {
            return fail(t.span, "expected an op name");
        };
        let (args, extra) = self.operands(kind, library)?;
        let want = match kind {
            OpKind::Output => Some(usize::from(library)),
            OpKind::Inst => None,
            _ => Some(1),
        };
        if let Some(n) = want
            && results.len() != n
        {
            let end = self.toks[self.pos - 1].span;
            return fail(
                Span {
                    start: first.start,
                    end: end.end,
                },
                format!(
                    "this op makes {n} result{}, the line names {}",
                    if n == 1 { "" } else { "s" },
                    results.len()
                ),
            );
        }
        let mut types = Vec::new();
        if !results.is_empty() {
            self.expect(&Tok::Colon, "`:` and the result types")?;
            loop {
                types.push(self.ty()?);
                if self.peek().tok != Tok::Comma {
                    break;
                }
                self.pos += 1;
            }
            if types.len() != results.len() {
                let end = self.toks[self.pos - 1].span;
                return fail(
                    Span {
                        start: first.start,
                        end: end.end,
                    },
                    format!(
                        "the line names {} results and {} types",
                        results.len(),
                        types.len()
                    ),
                );
            }
        }
        let mut region = None;
        if let Tok::Region(k) = self.peek().tok {
            region = Some((k, self.bump().span));
        }
        let mut loc = None;
        if self.is_ident("loc") {
            self.pos += 1;
            let (file, _) = self.string("the file name")?;
            let (start, _) = self.dec("the first byte")?;
            self.expect(&Tok::DotDot, "`..`")?;
            let (end, _) = self.dec("the last byte")?;
            loc = Some(Loc { file, start, end });
        }
        self.end_of_line()?;
        Ok(Line {
            results,
            kind,
            args,
            extra,
            types,
            region,
            loc,
        })
    }

    fn ty(&mut self) -> R<(u32, Span)> {
        let t = self.bump();
        if t.tok == Tok::Ident
            && let Some(d) = self.text(t.span).strip_prefix('i')
            && !d.is_empty()
            && d.bytes().all(|b| b.is_ascii_digit())
        {
            if d.len() > 1 && d.starts_with('0') {
                return fail(t.span, "a number has no leading zeros");
            }
            return match d.parse::<u32>() {
                Ok(w) if (1..=MAX_WIDTH).contains(&w) => Ok((w, t.span)),
                _ => Err(TextError {
                    code: WRD0206,
                    span: t.span,
                    msg: format!("the width must be between 1 and {MAX_WIDTH}"),
                }),
            };
        }
        fail(t.span, "expected a type such as `i8`")
    }

    fn operands(&mut self, kind: OpKind, library: bool) -> R<(Vec<Name<'a>>, Extra)> {
        Ok(match kind {
            OpKind::Input => {
                let (s, _) = self.string("the port name")?;
                (vec![], Extra::Name(s))
            }
            OpKind::Output => {
                let (s, _) = self.string("the port name")?;
                // An output of a library module has no driver and lists the inputs that it
                // depends on, if any.
                let args = if !library {
                    vec![self.value()?]
                } else if self.peek().tok == Tok::Value {
                    self.values()?
                } else {
                    vec![]
                };
                (args, Extra::Name(s))
            }
            OpKind::Const => {
                let t = self.bump();
                if t.tok != Tok::Hex {
                    return fail(t.span, "expected a constant such as `0x2a`");
                }
                let digits = &self.text(t.span)[2..];
                if digits.len() > 1 && digits.starts_with('0') {
                    return fail(t.span, "a constant has no leading zeros");
                }
                (vec![], Extra::Hex(t.span))
            }
            OpKind::DontCare => (vec![], Extra::None),
            OpKind::Icmp => {
                let t = self.bump();
                let pred = if t.tok == Tok::Ident {
                    pred_from_text(self.text(t.span))
                } else {
                    None
                };
                let Some(pred) = pred else {
                    return fail(t.span, "expected a predicate such as `ult`");
                };
                (self.values_n(2)?, Extra::Pred(pred))
            }
            OpKind::Slice | OpKind::Replicate => {
                let a = self.value()?;
                self.expect(&Tok::Comma, "`,`")?;
                let (n, _) = self.dec("a number")?;
                (vec![a], Extra::Num(n))
            }
            OpKind::Zext | OpKind::Sext => (self.values_n(1)?, Extra::None),
            OpKind::Mux => (self.values_n(3)?, Extra::None),
            OpKind::ClockGate => {
                let (name, _) = self.string("the clock gate name")?;
                (self.values_n(3)?, Extra::Seq(name, 0))
            }
            OpKind::Tristate => (self.values_n(2)?, Extra::None),
            OpKind::Latch => {
                let (name, _) = self.string("the latch name")?;
                (self.values_n(2)?, Extra::Seq(name, 0))
            }
            OpKind::Reg => self.reg()?,
            OpKind::Inst => {
                let (callee, callee_span) = self.string("the module name")?;
                let (name, _) = self.string("the instance name")?;
                self.expect(&Tok::LParen, "`(`")?;
                let args = if self.peek().tok == Tok::RParen {
                    vec![]
                } else {
                    self.values()?
                };
                self.expect(&Tok::RParen, "`)`")?;
                (
                    args,
                    Extra::Inst {
                        callee,
                        callee_span,
                        name,
                    },
                )
            }
            _ => (self.values()?, Extra::None),
        })
    }

    fn reg(&mut self) -> R<(Vec<Name<'a>>, Extra)> {
        let (name, _) = self.string("the register name")?;
        let mut args = self.values_n(2)?;
        let mut flags = 0;
        if self.is_ident("en") {
            self.pos += 1;
            args.push(self.value()?);
            flags |= REG_ENABLE;
        }
        if self.is_ident("rst") {
            self.pos += 1;
            let t = self.bump();
            let kind = if t.tok == Tok::Ident {
                self.text(t.span)
            } else {
                ""
            };
            match kind {
                "sync" => {}
                "async" => flags |= REG_ASYNC,
                _ => return fail(t.span, "expected `sync` or `async`"),
            }
            args.extend(self.values_n(2)?);
            flags |= REG_RESET;
        }
        Ok((args, Extra::Seq(name, flags)))
    }
}

// ----- names -----

/// What a line needs from the name pass.
struct Resolved {
    args: Vec<ValueId>,
    region: Option<usize>,
    callee: Option<WModuleId>,
    bits: Option<Bits>,
}

fn err(code: sc_api::diag::Code, span: Span, file: &str, msg: String) -> Diagnostic {
    Diagnostic::new(code, msg).at(span.loc(file))
}

/// The little-endian words of the hex digits `hex` (no `0x`).
fn hex_words(hex: &str) -> Vec<u32> {
    let b = hex.as_bytes();
    let mut words = Vec::with_capacity(b.len().div_ceil(8));
    let mut end = b.len();
    while end > 0 {
        let start = end.saturating_sub(8);
        let w = hex
            .get(start..end)
            .and_then(|s| u32::from_str_radix(s, 16).ok())
            .unwrap_or(0);
        words.push(w);
        end = start;
    }
    words
}

/// The constant of a line, or the diagnostic that says why not.
fn constant(
    src: &str,
    file: &str,
    span: Span,
    width: (u32, Span),
    budget: &mut usize,
) -> Result<Bits, Diagnostic> {
    let (w, wspan) = width;
    let need = (w as usize).div_ceil(32);
    if need > MAX_CONST_WORDS - *budget {
        return Err(err(
            WRD0205,
            wspan,
            file,
            format!("the constants of the text may hold at most {MAX_CONST_WORDS} words together"),
        ));
    }
    *budget += need;
    let digits = &src[span.range()][2..];
    Bits::from_words(w, &hex_words(digits)).map_err(|_| {
        err(
            WRD0115,
            span,
            file,
            format!("constant 0x{digits} does not fit its width of {w} bits"),
        )
    })
}

#[allow(
    clippy::too_many_lines,
    reason = "one pass over modules, lines and names"
)]
/// Resolves the names of the tree: values, regions and callees. Returns per module and line
/// what the build needs, or every diagnostic.
fn resolve(ast: &Ast<'_>, src: &str, file: &str) -> Result<Vec<Vec<Resolved>>, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let mut regions: BTreeMap<u32, usize> = BTreeMap::new();
    for (i, r) in ast.regions.iter().enumerate() {
        match regions.entry(r.key) {
            Entry::Occupied(_) => diags.push(err(
                WRD0203,
                r.span,
                file,
                format!("region #{} is declared twice", r.key),
            )),
            Entry::Vacant(v) => {
                v.insert(i);
            }
        }
    }
    let mut used = vec![false; ast.regions.len()];
    let mut modules: BTreeMap<&str, u32> = BTreeMap::new();
    for (i, m) in ast.modules.iter().enumerate() {
        match modules.entry(m.name.as_str()) {
            Entry::Occupied(_) => diags.push(err(
                WRD0203,
                m.name_span,
                file,
                format!("module {:?} is defined twice", m.name),
            )),
            Entry::Vacant(v) => {
                v.insert(u32::try_from(i).unwrap_or(NONE));
            }
        }
    }
    let mut next = 0u32;
    let mut budget = 0usize;
    let mut out = Vec::new();
    for m in &ast.modules {
        let mut names: BTreeMap<&str, u32> = BTreeMap::new();
        for l in &m.lines {
            for (j, r) in l.results.iter().enumerate() {
                let id = next.saturating_add(u32::try_from(j).unwrap_or(0));
                if names.insert(r.name, id).is_some() {
                    diags.push(err(
                        WRD0203,
                        r.span,
                        file,
                        format!("`%{}` is defined twice in module {:?}", r.name, m.name),
                    ));
                }
            }
            next = next.saturating_add(u32::try_from(l.results.len()).unwrap_or(0));
        }
        let mut lines = Vec::new();
        for l in &m.lines {
            let mut args = Vec::new();
            for a in &l.args {
                if let Some(v) = names.get(a.name) {
                    args.push(ValueId::new(*v));
                } else {
                    diags.push(err(
                        WRD0202,
                        a.span,
                        file,
                        format!("`%{}` is not defined in module {:?}", a.name, m.name),
                    ));
                }
            }
            let mut region = None;
            if let Some((k, span)) = l.region {
                match regions.get(&k) {
                    Some(i) => {
                        used[*i] = true;
                        region = Some(*i);
                    }
                    None => diags.push(err(
                        WRD0202,
                        span,
                        file,
                        format!("region #{k} is not declared"),
                    )),
                }
            }
            let mut callee = None;
            if let Extra::Inst {
                callee: name,
                callee_span,
                ..
            } = &l.extra
            {
                match modules.get(name.as_str()) {
                    Some(i) => callee = Some(WModuleId::new(*i)),
                    None => diags.push(err(
                        WRD0202,
                        *callee_span,
                        file,
                        format!("there is no module {name:?}"),
                    )),
                }
            }
            let mut bits = None;
            if let (Extra::Hex(span), Some(w)) = (&l.extra, l.types.first()) {
                match constant(src, file, *span, *w, &mut budget) {
                    Ok(b) => bits = Some(b),
                    Err(d) => diags.push(d),
                }
            }
            lines.push(Resolved {
                args,
                region,
                callee,
                bits,
            });
        }
        out.push(lines);
    }
    for (i, r) in ast.regions.iter().enumerate() {
        if !used[i] && regions.get(&r.key) == Some(&i) {
            diags.push(err(
                WRD0207,
                r.span,
                file,
                format!("region #{} is declared and no op uses it", r.key),
            ));
        }
    }
    if diags.is_empty() {
        Ok(out)
    } else {
        Err(diags)
    }
}

// ----- build -----

/// Builds the IR. The tree resolved without errors, so every lookup succeeds.
fn build(
    ast: &Ast<'_>,
    resolved: &[Vec<Resolved>],
    region_ids: &[DpRegionId],
) -> Result<WordIr, Diagnostic> {
    let mut ir = WordIr::new();
    let mut mods = Vec::new();
    for m in &ast.modules {
        mods.push(if m.library {
            ir.add_library_module(&m.name)?
        } else {
            ir.add_module(&m.name)?
        });
    }
    for ((m, ast_m), lines) in mods.iter().zip(&ast.modules).zip(resolved) {
        let mut ports = [0u32; 2];
        for (l, r) in ast_m.lines.iter().zip(lines) {
            let attr = match &l.extra {
                Extra::Name(s) => {
                    let slot = usize::from(l.kind == OpKind::Output);
                    let index = ports[slot];
                    ports[slot] += 1;
                    [ir.intern(s), index]
                }
                Extra::Hex(_) => {
                    let words = r.bits.as_ref().map_or(&[][..], Bits::words);
                    let start = ir.consts_words.len();
                    for w in words {
                        ir.consts_words.push(*w);
                    }
                    [start, ir.consts_words.len() - start]
                }
                Extra::Pred(p) => [u32::from(p.code()), 0],
                Extra::Num(n) => [*n, 0],
                Extra::Seq(name, f) => [*f, ir.intern(name)],
                Extra::Inst { name, .. } => {
                    [r.callee.map_or(NONE, WModuleId::raw), ir.intern(name)]
                }
                Extra::None => [0, 0],
            };
            let widths: Vec<u32> = l.types.iter().map(|t| t.0).collect();
            let span = l.loc.as_ref().map(|s| SrcSpan {
                file: &s.file,
                start: s.start,
                end: s.end,
            });
            ir.add_op_unchecked(
                *m,
                l.kind,
                &r.args,
                attr,
                &widths,
                r.region.and_then(|i| region_ids.get(i).copied()),
                span,
            );
        }
    }
    Ok(ir)
}

/// Reads a Word IR from its text form.
///
/// The text must be in the canonical form of [`print()`](super::print()): single spaces, two
/// spaces of indent in a module, `\n` line ends (the last line too), lower-case hex without
/// leading zeros, and the `dp_region` lines before the modules. Names of values and regions
/// are free. `file` names the text in the locations of diagnostics.
///
/// The verifier runs on the result. On success the call returns the IR and the notes and
/// warnings of the verifier. A region the text declares is created in `txn` only when the
/// verifier finds no error, so a failing call leaves `txn` as it was. A declared region that
/// no op uses is an error (`WRD0207`).
///
/// # Errors
/// `WRD0201` syntax (including every deviation from the canonical form), `WRD0202` unknown
/// name, `WRD0203` name defined twice, `WRD0204` missing or unsupported header, `WRD0205` a
/// budget is exceeded, `WRD0206` a type width is out of range, `WRD0207` an unused region,
/// `WRD0115` a constant does not fit its type: each with a span of the text. Then every
/// diagnostic of the verifier, notes and warnings included.
pub fn parse(
    text: &str,
    file: &str,
    txn: &mut Txn<'_>,
) -> Result<(WordIr, Vec<Diagnostic>), Vec<Diagnostic>> {
    if text.len() > MAX_TEXT_BYTES {
        return Err(vec![err(
            WRD0205,
            Span::from_range(0, 0),
            file,
            format!(
                "the text has {} bytes, the limit is {MAX_TEXT_BYTES}",
                text.len()
            ),
        )]);
    }
    let one = |e: TextError| vec![e.diag(file)];
    let toks = lex(text).map_err(one)?;
    let ast = P {
        src: text,
        toks: &toks,
        pos: 0,
    }
    .ast()
    .map_err(one)?;
    check_layout(&toks).map_err(one)?;
    let resolved = resolve(&ast, text, file)?;
    // Verify against a table with the new regions appended; the transaction changes only
    // when the verifier finds no error.
    let mut table = txn.design().dp_regions.clone();
    let first = table.len();
    for _ in &ast.regions {
        // The verifier reads only the length and the liveness of a row.
        table.name.push(NameId::new(0));
        table.alive.push(true);
    }
    let planned: Vec<DpRegionId> = (0..ast.regions.len())
        .map(|i| DpRegionId::new(first.saturating_add(u32::try_from(i).unwrap_or(0))))
        .collect();
    let ir = build(&ast, &resolved, &planned).map_err(|d| vec![d])?;
    let budget = u64::try_from(WordKnobs::default().onehot_conflicts).unwrap_or(0);
    let report = verify(&ir, &table, &VerifyOptions::structural(budget));
    if !report.is_ok() {
        return Err(report.diags);
    }
    let ids: Vec<DpRegionId> = ast
        .regions
        .iter()
        .map(|r| txn.add_dp_region(&r.name))
        .collect();
    // The transaction may skip rows, so the tags come from the IDs it returns.
    let ir = build(&ast, &resolved, &ids).map_err(|d| vec![d])?;
    Ok((ir, report.diags))
}
