//! The text reader: tokens to a syntax tree, names to IDs, then the IR.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use sc_api::diag::Diagnostic;
use sc_core::id::{DpRegionId, NameId};
use sc_db::{DpRegionTable, Txn};
use sc_irtext::cursor::{Cursor, Loc, Name, R, RegionDecl};
use sc_irtext::print::hex_words;
use sc_irtext::regions::{self, Regions};
use sc_irtext::{Tok, check_layout, error_at as err, lex};

use super::{
    MAX_CONST_WORDS, MAX_TEXT_BYTES, Span, TextError, dialect, kind_from_text, pred_from_text,
};
use crate::attach::{Member, MemberOf};
use crate::bits::Bits;
use crate::codes::{
    WRD0115, WRD0201, WRD0202, WRD0203, WRD0204, WRD0205, WRD0206, WRD0207, WRD0208,
};
use crate::ids::{MAX_WIDTH, NONE, ValueId, WModuleId};
use crate::ir::{PORT_VECTOR, REG_ASYNC, REG_EN_FIRST, REG_ENABLE, REG_KEEP, REG_RESET, WordIr};
use crate::knobs::WordKnobs;
use crate::macc;
use crate::op::{Ext, OpKind, SrcSpan};
use crate::ty::Ty;
use crate::undef::{Anchor, Leaf, MAX_PAD};
use crate::verify::{VerifyOptions, verify};

// ----- syntax tree -----

enum Extra {
    None,
    /// The name of a port and whether it carries the vector mark.
    Port(String, bool),
    Hex(Span),
    Pred(crate::op::Pred),
    Num(u32),
    /// The words of the terms of a `macc`: the flags and the shift of each.
    Macc(Vec<u32>),
    /// The name and the flags of a register, latch or clock gate.
    Seq(String, u32),
    Inst {
        callee: String,
        callee_span: Span,
        name: String,
    },
}

struct Line<'a> {
    results: Vec<Name<'a>>,
    kind: OpKind,
    args: Vec<Name<'a>>,
    extra: Extra,
    types: Vec<(Ty, Span)>,
    region: Option<(u32, Span)>,
    anchor: Option<Anchor>,
    loc: Option<Loc>,
}

struct ModuleAst<'a> {
    library: bool,
    name: String,
    name_span: Span,
    lines: Vec<Line<'a>>,
    inouts: Vec<InoutAst>,
    attaches: Vec<AttachAst>,
}

struct InoutAst {
    name: String,
    width: u32,
    /// The word `vector` after the name.
    vector: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MemberKind {
    Port,
    Pin,
    Drive,
    Load,
}

struct MemberAst {
    kind: MemberKind,
    /// The port, or the instance.
    first: String,
    /// The pin or the output of the instance; empty for a port.
    second: String,
    lo: u32,
    hi: u32,
    span: Span,
}

struct AttachAst {
    name: String,
    members: Vec<MemberAst>,
}

struct Ast<'a> {
    regions: Vec<RegionDecl>,
    modules: Vec<ModuleAst<'a>>,
}

// ----- syntax -----

/// The cursor of the shared toolkit, with the syntax of the Word IR on top.
struct P<'a> {
    c: Cursor<'a>,
}

impl<'a> P<'a> {
    fn ast(&mut self) -> R<Ast<'a>> {
        self.c.header("sc.word", 1, &WRD0204)?;
        let mut ast = Ast {
            regions: Vec::new(),
            modules: Vec::new(),
        };
        loop {
            let t = self.c.peek().clone();
            if t.tok == Tok::Eof {
                return Ok(ast);
            }
            if t.tok == Tok::Newline {
                return self.c.fail(t.span, "blank lines are not allowed");
            }
            if self.c.is_ident("dp_region") {
                if !ast.modules.is_empty() {
                    return self
                        .c
                        .fail(t.span, "`dp_region` lines come before the modules");
                }
                self.c.pos += 1;
                ast.regions.push(self.c.region_decl()?);
            } else if self.c.is_ident("module") || self.c.is_ident("library") {
                let library = self.c.is_ident("library");
                self.c.pos += 1;
                ast.modules.push(self.module(library)?);
            } else {
                return self
                    .c
                    .fail(t.span, "expected `dp_region`, `module` or `library`");
            }
        }
    }

    fn module(&mut self, library: bool) -> R<ModuleAst<'a>> {
        let (name, name_span) = self.c.string("the module name")?;
        self.c.expect(&Tok::LBrace, "`{`")?;
        self.c.end_of_line()?;
        let mut lines = Vec::new();
        let mut inouts = Vec::new();
        let mut attaches = Vec::new();
        loop {
            let t = self.c.peek().clone();
            match t.tok {
                Tok::Newline => return self.c.fail(t.span, "blank lines are not allowed"),
                Tok::RBrace => {
                    self.c.pos += 1;
                    self.c.end_of_line()?;
                    return Ok(ModuleAst {
                        library,
                        name,
                        name_span,
                        lines,
                        inouts,
                        attaches,
                    });
                }
                Tok::Eof => return self.c.fail(t.span, "the module is not closed by `}`"),
                _ if self.c.is_ident("inout") => {
                    self.c.pos += 1;
                    let (name, _) = self.c.string("the port name")?;
                    let vector = self.vector_mark();
                    self.c.expect(&Tok::Colon, "`:` and the type")?;
                    let (width, _) = self.int_ty()?;
                    self.c.end_of_line()?;
                    inouts.push(InoutAst {
                        name,
                        width,
                        vector,
                    });
                }
                _ if self.c.is_ident("attach") => {
                    self.c.pos += 1;
                    attaches.push(self.attach()?);
                }
                _ => lines.push(self.line(library)?),
            }
        }
    }

    /// `attach "wire" member, member, ...`; the keyword is read.
    fn attach(&mut self) -> R<AttachAst> {
        let (name, _) = self.c.string("the name of the wire")?;
        let mut members = Vec::new();
        loop {
            let t = self.c.bump();
            let kind = match (t.tok == Tok::Ident).then(|| self.c.text(t.span)) {
                Some("port") => MemberKind::Port,
                Some("pin") => MemberKind::Pin,
                Some("drive") => MemberKind::Drive,
                Some("load") => MemberKind::Load,
                _ => {
                    return self
                        .c
                        .fail(t.span, "expected `port`, `pin`, `drive` or `load`");
                }
            };
            let (first, _) = self.c.string("a name")?;
            let second = if kind == MemberKind::Port {
                String::new()
            } else {
                self.c.string("the pin name")?.0
            };
            let (lo, lo_span) = self.c.dec("the lowest bit")?;
            self.c.expect(&Tok::DotDot, "`..`")?;
            let (hi, hi_span) = self.c.dec("one past the highest bit")?;
            members.push(MemberAst {
                kind,
                first,
                second,
                lo,
                hi,
                span: Span {
                    start: t.span.start,
                    end: hi_span.end.max(lo_span.end),
                },
            });
            if self.c.peek().tok != Tok::Comma {
                break;
            }
            self.c.pos += 1;
        }
        self.c.end_of_line()?;
        Ok(AttachAst { name, members })
    }

    fn line(&mut self, library: bool) -> R<Line<'a>> {
        let first = self.c.peek().span;
        let mut results = Vec::new();
        if self.c.peek().tok == Tok::Value {
            results.push(self.c.value()?);
            while self.c.peek().tok == Tok::Comma {
                self.c.pos += 1;
                results.push(self.c.value()?);
            }
            self.c.expect(&Tok::Eq, "`=`")?;
        }
        let t = self.c.bump();
        let kind = if t.tok == Tok::Ident {
            kind_from_text(self.c.text(t.span))
        } else {
            None
        };
        let Some(kind) = kind else {
            return self.c.fail(t.span, "expected an op name");
        };
        let (args, extra) = self.operands(kind, library)?;
        let want = match kind {
            OpKind::Output => Some(usize::from(library)),
            OpKind::WritePort => Some(0),
            OpKind::Inst => None,
            _ => Some(1),
        };
        if let Some(n) = want
            && results.len() != n
        {
            let end = self.c.toks[self.c.pos - 1].span;
            return self.c.fail(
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
            self.c.expect(&Tok::Colon, "`:` and the result types")?;
            loop {
                types.push(self.ty()?);
                if self.c.peek().tok != Tok::Comma {
                    break;
                }
                self.c.pos += 1;
            }
            if types.len() != results.len() {
                let end = self.c.toks[self.c.pos - 1].span;
                return self.c.fail(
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
        let region = self.c.region_tag();
        let anchor = self.anchor()?;
        let loc = self.c.loc()?;
        self.c.end_of_line()?;
        Ok(Line {
            results,
            kind,
            args,
            extra,
            types,
            region,
            anchor,
            loc,
        })
    }

    /// An optional anchor: `anchor <base>`, then `high`, `op` or `pad <d>` for a leaf.
    fn anchor(&mut self) -> R<Option<Anchor>> {
        if !self.c.eat_ident("anchor") {
            return Ok(None);
        }
        let (base, span) = self.c.dec("the base of the anchor")?;
        if base == NONE {
            return self
                .c
                .fail(span, "the base of an anchor is below 4294967295");
        }
        let leaf = if self.c.eat_ident("high") {
            Some(Leaf::High)
        } else if self.c.eat_ident("op") {
            Some(Leaf::Op)
        } else if self.c.eat_ident("pad") {
            let (d, span) = self.c.dec("the number of the padding op")?;
            if d > MAX_PAD {
                return self
                    .c
                    .fail(span, "the number of a padding op is below 2147483648");
            }
            Some(Leaf::Pad(d))
        } else {
            None
        };
        Ok(Some(Anchor { base, leaf }))
    }

    /// A type: an integer such as `i8` or an array such as `!array<4 x i8>`. The sizes are
    /// checked against the width limit before anything is built from them.
    fn ty(&mut self) -> R<(Ty, Span)> {
        if self.c.peek().tok != Tok::Bang {
            let (w, span) = self.int_ty()?;
            return Ok((Ty::Int(w), span));
        }
        let start = self.c.bump().span;
        let word = self.c.bump();
        if word.tok != Tok::Ident || self.c.text(word.span) != "array" {
            return self.c.fail(word.span, "expected `array` after `!`");
        }
        self.c.expect(&Tok::Lt, "`<`")?;
        let (len, len_span) = self.c.dec("the number of elements")?;
        let x = self.c.bump();
        if x.tok != Tok::Ident || self.c.text(x.span) != "x" {
            return self.c.fail(
                x.span,
                "expected `x` between the count and the element type",
            );
        }
        let (elem, _) = self.int_ty()?;
        let end = self.c.expect(&Tok::Gt, "`>`")?;
        let span = Span {
            start: start.start,
            end: end.end,
        };
        match Ty::array(len, elem) {
            Some(ty) => Ok((ty, span)),
            None => Err(TextError {
                code: WRD0208,
                span: Span {
                    start: len_span.start,
                    end: end.end,
                },
                msg: format!("an array has at least 1 element and at most {MAX_WIDTH} bits in all"),
            }),
        }
    }

    fn int_ty(&mut self) -> R<(u32, Span)> {
        let t = self.c.bump();
        if t.tok == Tok::Ident
            && let Some(d) = self.c.text(t.span).strip_prefix('i')
            && !d.is_empty()
            && d.bytes().all(|b| b.is_ascii_digit())
        {
            if d.len() > 1 && d.starts_with('0') {
                return self.c.fail(t.span, "a number has no leading zeros");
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
        self.c.fail(t.span, "expected a type such as `i8`")
    }

    /// The word `vector` after a port name, which marks a one-bit port declared with a range.
    fn vector_mark(&mut self) -> bool {
        let t = self.c.peek();
        if t.tok == Tok::Ident && self.c.text(t.span) == "vector" {
            self.c.pos += 1;
            true
        } else {
            false
        }
    }

    fn operands(&mut self, kind: OpKind, library: bool) -> R<(Vec<Name<'a>>, Extra)> {
        Ok(match kind {
            OpKind::Input => {
                let (s, _) = self.c.string("the port name")?;
                let vector = self.vector_mark();
                (vec![], Extra::Port(s, vector))
            }
            OpKind::Output => {
                let (s, _) = self.c.string("the port name")?;
                let vector = self.vector_mark();
                // An output of a library module has no driver and lists the inputs that it
                // depends on, if any.
                let args = if !library {
                    vec![self.c.value()?]
                } else if self.c.peek().tok == Tok::Value {
                    self.c.values()?
                } else {
                    vec![]
                };
                (args, Extra::Port(s, vector))
            }
            OpKind::Const => {
                let t = self.c.bump();
                if t.tok != Tok::Hex {
                    return self.c.fail(t.span, "expected a constant such as `0x2a`");
                }
                let digits = &self.c.text(t.span)[2..];
                if digits.len() > 1 && digits.starts_with('0') {
                    return self.c.fail(t.span, "a constant has no leading zeros");
                }
                (vec![], Extra::Hex(t.span))
            }
            OpKind::Undef => (vec![], Extra::None),
            OpKind::Icmp => {
                let t = self.c.bump();
                let pred = if t.tok == Tok::Ident {
                    pred_from_text(self.c.text(t.span))
                } else {
                    None
                };
                let Some(pred) = pred else {
                    return self.c.fail(t.span, "expected a predicate such as `ult`");
                };
                (self.c.values_n(2)?, Extra::Pred(pred))
            }
            OpKind::Extract | OpKind::Replicate => {
                let a = self.c.value()?;
                self.c.expect(&Tok::Comma, "`,`")?;
                let (n, _) = self.c.dec("a number")?;
                (vec![a], Extra::Num(n))
            }
            OpKind::Zext | OpKind::Sext => (self.c.values_n(1)?, Extra::None),
            OpKind::Macc => self.macc()?,
            OpKind::Mux => (self.c.values_n(3)?, Extra::None),
            OpKind::Tristate => (self.c.values_n(2)?, Extra::None),
            OpKind::OnehotMux => {
                let array = self.c.is_ident("array");
                if array {
                    self.c.pos += 1;
                }
                (self.c.values()?, Extra::Num(u32::from(array)))
            }
            OpKind::ClockGate | OpKind::Latch | OpKind::Memory => self.named_state(kind)?,
            OpKind::WritePort => {
                let args = self.c.values_n(6)?;
                let t = self.c.bump();
                if t.tok != Tok::Ident || self.c.text(t.span) != "prio" {
                    return self
                        .c
                        .fail(t.span, "expected `prio` and the priority of the port");
                }
                let (n, _) = self.c.dec("the priority")?;
                (args, Extra::Num(n))
            }
            OpKind::Reg => self.reg()?,
            OpKind::Inst => {
                let (callee, callee_span) = self.c.string("the module name")?;
                let (name, _) = self.c.string("the instance name")?;
                self.c.expect(&Tok::LParen, "`(`")?;
                let args = if self.c.peek().tok == Tok::RParen {
                    vec![]
                } else {
                    self.c.values()?
                };
                self.c.expect(&Tok::RParen, "`)`")?;
                (
                    args,
                    Extra::Inst {
                        callee,
                        callee_span,
                        name,
                    },
                )
            }
            _ => (self.c.values()?, Extra::None),
        })
    }

    /// The terms of a `macc`: `add|sub <value> [mul <value>] [zext|sext] [shl <n>]`, separated
    /// by commas. A shift of 0 is not written.
    fn macc(&mut self) -> R<(Vec<Name<'a>>, Extra)> {
        let mut args = Vec::new();
        let mut words = Vec::new();
        loop {
            let t = self.c.bump();
            let sub = match (t.tok == Tok::Ident).then(|| self.c.text(t.span)) {
                Some("add") => false,
                Some("sub") => true,
                _ => return self.c.fail(t.span, "expected `add` or `sub` and a term"),
            };
            args.push(self.c.value()?);
            let mut flags = u32::from(sub) * macc::SUB;
            if self.c.eat_ident("mul") {
                args.push(self.c.value()?);
                flags |= macc::PRODUCT;
            }
            if self.c.eat_ident("zext") {
                flags |= (Ext::Zext as u32) << macc::EXT_SHIFT;
            } else if self.c.eat_ident("sext") {
                flags |= (Ext::Sext as u32) << macc::EXT_SHIFT;
            }
            let mut shift = 0;
            if self.c.eat_ident("shl") {
                let (n, span) = self.c.dec("the shift")?;
                if n == 0 {
                    return self.c.fail(span, "a shift of 0 is not written");
                }
                shift = n;
            }
            words.push(flags);
            words.push(shift);
            if self.c.peek().tok != Tok::Comma {
                break;
            }
            self.c.pos += 1;
        }
        Ok((args, Extra::Macc(words)))
    }

    /// The operands of a clock gate, a latch and a memory: a name, the values and the keep flag.
    fn named_state(&mut self, kind: OpKind) -> R<(Vec<Name<'a>>, Extra)> {
        let what = match kind {
            OpKind::ClockGate => "the clock gate name",
            OpKind::Latch => "the latch name",
            _ => "the memory name",
        };
        let (name, _) = self.c.string(what)?;
        let args = match kind {
            OpKind::ClockGate => self.c.values_n(3)?,
            OpKind::Latch => self.c.values_n(2)?,
            _ => vec![],
        };
        let mut flags = 0;
        if kind != OpKind::ClockGate && self.c.is_ident("keep") {
            self.c.pos += 1;
            flags |= REG_KEEP;
        }
        Ok((args, Extra::Seq(name, flags)))
    }

    fn reg(&mut self) -> R<(Vec<Name<'a>>, Extra)> {
        let (name, _) = self.c.string("the register name")?;
        let mut args = self.c.values_n(2)?;
        let mut flags = 0;
        if self.c.is_ident("en") {
            self.c.pos += 1;
            args.push(self.c.value()?);
            flags |= REG_ENABLE;
        }
        if self.c.is_ident("rst") {
            self.c.pos += 1;
            let t = self.c.bump();
            let kind = if t.tok == Tok::Ident {
                self.c.text(t.span)
            } else {
                ""
            };
            match kind {
                "sync" => {}
                "sync_en" => flags |= REG_EN_FIRST,
                "async" => flags |= REG_ASYNC,
                _ => return self.c.fail(t.span, "expected `sync`, `sync_en` or `async`"),
            }
            args.extend(self.c.values_n(2)?);
            flags |= REG_RESET;
        }
        if self.c.is_ident("keep") {
            self.c.pos += 1;
            flags |= REG_KEEP;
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

/// A member of an attach entry with its names resolved: the index of the `inout` port, or of
/// the line of the instance, and the index of the pin or output.
struct RMember {
    kind: MemberKind,
    first: usize,
    second: u32,
    lo: u32,
    hi: u32,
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
fn resolve(ast: &Ast<'_>, src: &str, file: &str) -> Result<Resolution, Vec<Diagnostic>> {
    let mut diags = Vec::new();
    let mut regions = Regions::declare(&ast.regions, &WRD0203, file, &mut diags);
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
    let mut wires = Vec::new();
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
            let region = l
                .region
                .and_then(|(k, span)| regions.use_key(k, span, &WRD0202, file, &mut diags));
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
            if let (Extra::Hex(span), Some((ty, wspan))) = (&l.extra, l.types.first()) {
                match constant(src, file, *span, (ty.bits(), *wspan), &mut budget) {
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
        wires.push(resolve_wires(ast, m, &lines, &modules, file, &mut diags));
        out.push(lines);
    }
    regions.report_unused(&WRD0207, "op", file, &mut diags);
    if diags.is_empty() {
        Ok(Resolution { lines: out, wires })
    } else {
        Err(diags)
    }
}

/// What the name pass gives the build.
struct Resolution {
    lines: Vec<Vec<Resolved>>,
    /// Per module and attach entry: its members.
    wires: Vec<Vec<Vec<RMember>>>,
}

/// Resolves the members of the attach entries of module `m`: ports, instances by name and the
/// pins and outputs of their callees.
fn resolve_wires(
    ast: &Ast<'_>,
    m: &ModuleAst<'_>,
    lines: &[Resolved],
    modules: &BTreeMap<&str, u32>,
    file: &str,
    diags: &mut Vec<Diagnostic>,
) -> Vec<Vec<RMember>> {
    let _ = modules;
    let mut insts: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, l) in m.lines.iter().enumerate() {
        if let Extra::Inst { name, .. } = &l.extra {
            insts.entry(name.as_str()).or_default().push(i);
        }
    }
    let mut out = Vec::new();
    for a in &m.attaches {
        let mut members = Vec::new();
        for mem in &a.members {
            let bad = |msg: String| err(WRD0202, mem.span, file, msg);
            match mem.kind {
                MemberKind::Port => match m.inouts.iter().position(|p| p.name == mem.first) {
                    Some(i) => members.push(RMember {
                        kind: mem.kind,
                        first: i,
                        second: 0,
                        lo: mem.lo,
                        hi: mem.hi,
                    }),
                    None => diags.push(bad(format!(
                        "module {:?} has no inout port {:?}",
                        m.name, mem.first
                    ))),
                },
                MemberKind::Pin | MemberKind::Drive | MemberKind::Load => {
                    let found = insts.get(mem.first.as_str()).map_or(&[][..], Vec::as_slice);
                    let line = match found {
                        [one] => *one,
                        [] => {
                            diags.push(bad(format!(
                                "module {:?} has no instance {:?}",
                                m.name, mem.first
                            )));
                            continue;
                        }
                        _ => {
                            diags.push(err(
                                WRD0203,
                                mem.span,
                                file,
                                format!(
                                    "the instance name {:?} is used by more than one instance of module {:?}",
                                    mem.first, m.name
                                ),
                            ));
                            continue;
                        }
                    };
                    let Some(callee) = lines[line].callee else {
                        continue;
                    };
                    let callee_ast = &ast.modules[callee.index()];
                    let index = if mem.kind == MemberKind::Pin {
                        callee_ast.inouts.iter().position(|p| p.name == mem.second)
                    } else {
                        let wanted = if mem.kind == MemberKind::Load {
                            OpKind::Input
                        } else {
                            OpKind::Output
                        };
                        callee_ast
                            .lines
                            .iter()
                            .filter(|l| l.kind == wanted)
                            .position(|l| matches!(&l.extra, Extra::Port(n, _) if *n == mem.second))
                    };
                    match index {
                        Some(i) => members.push(RMember {
                            kind: mem.kind,
                            first: line,
                            second: u32::try_from(i).unwrap_or(NONE),
                            lo: mem.lo,
                            hi: mem.hi,
                        }),
                        None => diags.push(bad(format!(
                            "module {:?} has no {} {:?}",
                            callee_ast.name,
                            match mem.kind {
                                MemberKind::Pin => "inout port",
                                MemberKind::Load => "input",
                                _ => "output",
                            },
                            mem.second
                        ))),
                    }
                }
            }
        }
        out.push(members);
    }
    out
}

// ----- build -----

/// Appends `words` to the constant pool and gives the range as the attribute.
fn push_pool(ir: &mut WordIr, words: &[u32]) -> [u32; 2] {
    let start = ir.consts_words.len();
    for w in words {
        ir.consts_words.push(*w);
    }
    [start, ir.consts_words.len() - start]
}

/// Builds the IR. The tree resolved without errors, so every lookup succeeds.
fn build(
    ast: &Ast<'_>,
    resolved: &Resolution,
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
    // The inout ports first: an entry names the pins of a callee that may come later.
    for (m, ast_m) in mods.iter().zip(&ast.modules) {
        for p in &ast_m.inouts {
            let index = ir.add_inout(*m, &p.name, p.width)?;
            if p.vector {
                ir.set_inout_vector(*m, index)?;
            }
        }
    }
    for (((m, ast_m), lines), wires) in mods
        .iter()
        .zip(&ast.modules)
        .zip(&resolved.lines)
        .zip(&resolved.wires)
    {
        let mut ports = [0u32; 2];
        let mut op_ids = Vec::new();
        for (l, r) in ast_m.lines.iter().zip(lines) {
            let attr = match &l.extra {
                Extra::Port(s, vector) => {
                    let slot = usize::from(l.kind == OpKind::Output);
                    let index = ports[slot];
                    ports[slot] += 1;
                    [ir.intern(s), index | if *vector { PORT_VECTOR } else { 0 }]
                }
                Extra::Hex(_) => push_pool(&mut ir, r.bits.as_ref().map_or(&[][..], Bits::words)),
                Extra::Macc(words) => push_pool(&mut ir, words),
                Extra::Pred(p) => [u32::from(p.code()), 0],
                Extra::Num(n) => [*n, 0],
                Extra::Seq(name, f) => [*f, ir.intern(name)],
                Extra::Inst { name, .. } => {
                    [r.callee.map_or(NONE, WModuleId::raw), ir.intern(name)]
                }
                Extra::None => [0, 0],
            };
            let widths: Vec<Ty> = l.types.iter().map(|t| t.0).collect();
            let span = l.loc.as_ref().map(|s| SrcSpan {
                file: &s.file,
                start: s.start,
                end: s.end,
            });
            let new = ir.add_op_unchecked(
                *m,
                l.kind,
                &r.args,
                attr,
                &widths,
                r.region.and_then(|i| region_ids.get(i).copied()),
                span,
            );
            if let Some(a) = l.anchor {
                ir.ops_anchor.set(new.raw(), a.words());
            }
            op_ids.push(new);
        }
        for (a, members) in ast_m.attaches.iter().zip(wires) {
            let list: Vec<Member> = members
                .iter()
                .map(|r| Member {
                    of: match r.kind {
                        MemberKind::Port => MemberOf::Port {
                            port: u32::try_from(r.first).unwrap_or(NONE),
                        },
                        MemberKind::Pin => MemberOf::Pin {
                            inst: op_ids[r.first],
                            pin: r.second,
                        },
                        MemberKind::Drive => MemberOf::Drive {
                            inst: op_ids[r.first],
                            result: r.second,
                        },
                        MemberKind::Load => MemberOf::Load {
                            inst: op_ids[r.first],
                            pin: r.second,
                        },
                    },
                    lo: r.lo,
                    hi: r.hi,
                })
                .collect();
            ir.add_attach(*m, &a.name, &list)?;
        }
    }
    Ok(ir)
}

/// Where the datapath regions of a text go: the regions that exist, and the creation of the
/// ones the text declares. A parse changes the sink only when the verifier finds no error.
pub trait RegionSink {
    /// The region table as it is now. The verifier reads only the length and the liveness of
    /// its rows.
    fn table(&self) -> DpRegionTable;

    /// Creates a region for each name, in order, and returns their ids.
    fn create(&mut self, names: &[&str]) -> Vec<DpRegionId>;
}

impl RegionSink for Txn<'_> {
    fn table(&self) -> DpRegionTable {
        self.design().dp_regions.clone()
    }

    fn create(&mut self, names: &[&str]) -> Vec<DpRegionId> {
        names.iter().map(|n| self.add_dp_region(n)).collect()
    }
}

/// A sink that keeps no database: the regions get the ids 0, 1, ... in order and nothing is
/// stored. For a reader that wants the IR only.
#[derive(Clone, Copy, Debug, Default)]
pub struct Detached {
    next: u32,
}

impl RegionSink for Detached {
    fn table(&self) -> DpRegionTable {
        let mut table = DpRegionTable::default();
        for _ in 0..self.next {
            table.name.push(NameId::new(0));
            table.alive.push(true);
        }
        table
    }

    fn create(&mut self, names: &[&str]) -> Vec<DpRegionId> {
        names
            .iter()
            .map(|_| {
                let id = DpRegionId::new(self.next);
                self.next = self.next.saturating_add(1);
                id
            })
            .collect()
    }
}

/// Reads the first line of `text` as the header, lexing only that line.
fn check_header(text: &str, dialect: &sc_irtext::Dialect) -> Result<(), TextError> {
    let end = text.find('\n').map_or(text.len(), |i| i + 1);
    let toks = lex(&text[..end], dialect)?;
    Cursor::new(text, &toks, WRD0201).header("sc.word", 1, &WRD0204)
}

/// The text must not be longer than `MAX_TEXT_BYTES`.
pub(super) fn check_size(len: usize, file: &str) -> Result<(), Vec<Diagnostic>> {
    if sc_irtext::text_too_long(len) {
        return Err(vec![err(
            WRD0205,
            Span::from_range(0, 0),
            file,
            format!("the text has {len} bytes, the limit is {MAX_TEXT_BYTES}"),
        )]);
    }
    Ok(())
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
/// verifier finds no error, so a failing call leaves `txn` as it was. It is
/// [`parse_with`] with the transaction as the sink. A declared region that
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
    parse_with(text, file, txn)
}

/// [`parse`] with the regions of the text going to `sink` instead of a transaction.
///
/// # Errors
/// The same as [`parse`].
pub fn parse_with(
    text: &str,
    file: &str,
    sink: &mut impl RegionSink,
) -> Result<(WordIr, Vec<Diagnostic>), Vec<Diagnostic>> {
    check_size(text.len(), file)?;
    let one = |e: TextError| vec![e.diag(file)];
    let dialect = dialect();
    // The header is read before the rest is lexed, so a text that is not a Word IR text costs
    // one line, not a token list of its whole size.
    check_header(text, &dialect).map_err(one)?;
    let toks = lex(text, &dialect).map_err(one)?;
    let ast = P {
        c: Cursor::new(text, &toks, WRD0201),
    }
    .ast()
    .map_err(one)?;
    check_layout(&toks, &dialect).map_err(one)?;
    let resolved = resolve(&ast, text, file)?;
    // Verify against a table with the new regions appended; the transaction changes only
    // when the verifier finds no error.
    let (table, planned) = regions::plan_in(&sink.table(), &ast.regions);
    let ir = build(&ast, &resolved, &planned).map_err(|d| vec![d])?;
    let budget = u64::try_from(WordKnobs::default().onehot_conflicts).unwrap_or(0);
    let report = verify(&ir, &table, &VerifyOptions::structural(budget));
    if !report.is_ok() {
        return Err(report.diags);
    }
    // Only the verdict of the first build is needed from here on: free its rows before the
    // second build, so that two IRs never exist together.
    drop(ir);
    let ids = sink.create(
        &ast.regions
            .iter()
            .map(|r| r.name.as_str())
            .collect::<Vec<_>>(),
    );
    // The transaction may skip rows, so the tags come from the IDs it returns.
    let ir = build(&ast, &resolved, &ids).map_err(|d| vec![d])?;
    Ok((ir, report.diags))
}
