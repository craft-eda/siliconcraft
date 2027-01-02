//! The structural Verilog reader.
//!
//! A recursive-descent reader over the tokens of [`crate::scan`]. Recursion is bounded
//! by [`craft_format::MAX_DEPTH`] for concatenations and parentheses, and no declared count is used
//! to preallocate. The first error ends the read.

use std::collections::HashMap;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_api::diag::Diagnostic;

use crate::codes::{VLG0001, VLG0002, VLG0003, VLG0004, VLG0005, VLG0006, VLG0007};
use crate::constructs::CONSTRUCTS;
use crate::model::{
    Assign, Bit, Conns, Decl, DeclKind, Expr, Instance, Module, Name, Netlist, Sel,
};
use crate::scan::{Kind, Scanner, Tok};
use craft_format::coverage::{Support, Tally, lookup};
use craft_format::{MAX_DEPTH, ReadResult, Span, Spanned};

/// The most bits one declaration, one expression or one replication may have.
pub const MAX_BITS: u64 = 1 << 20;

type R<T> = Result<T, Diagnostic>;

/// Operator bytes: an expression that continues with one of them is not a plain connection.
const OPERATORS: &[u8] = b"~!-+*/%&|^<>?@";

/// Reads structural Verilog from `src`. `file` names the input in diagnostics and in
/// [`Module::file`].
///
/// # Errors
///
/// One error: `VLG0001` for a syntax error, `VLG0002` for a construct outside the structural
/// subset, `VLG0004` for a backtick name that is no known directive, `VLG0005` for a number or
/// range that is not valid, `VLG0006` when a limit is exceeded and `VLG0007` for an attribute
/// whose name starts with `UPF_`.
pub fn read<'a>(src: &'a [u8], file: &str) -> ReadResult<Netlist<'a>> {
    read_in(src, file, &|n, f| (0..n).for_each(f))
}

/// Runs `f(i)` for each `i` in `0..n`, in any order and on any threads.
pub type ForEach<'s> = &'s (dyn Fn(usize, &(dyn Fn(usize) + Sync)) + Sync);

/// [`read`], with the modules parsed apart through `for_each` (a caller with a thread pool
/// passes a parallel loop). The text is cut before each `module` keyword into parts that are
/// parsed alone. The result and the diagnostics are those of [`read`]: a file with a
/// directive, an error in a part, or notes or constants that do not add up as one read would
/// count them is read by one parser, as [`read`] does.
///
/// # Errors
///
/// As [`read`].
pub fn read_in<'a>(src: &'a [u8], file: &str, for_each: ForEach<'_>) -> ReadResult<Netlist<'a>> {
    read_with(src, file, Some(for_each))
}

/// [`read_in`], or with `None` the text read by one parser.
fn read_with<'a>(
    src: &'a [u8],
    file: &str,
    for_each: Option<ForEach<'_>>,
) -> ReadResult<Netlist<'a>> {
    let outline = outline(src, file)?;
    if let Some(for_each) = for_each
        && outline.parts() > 0
    {
        let n = outline.parts();
        let done: Vec<std::sync::Mutex<Option<Part<'a>>>> =
            (0..n).map(|_| std::sync::Mutex::new(None)).collect();
        let consts = ConstBits::default();
        for_each(n, &|i| {
            if let Some(part) = read_part(src, file, &outline, i, &consts)
                && let Ok(mut slot) = done[i].lock()
            {
                *slot = Some(part);
            }
        });
        let parts: Option<Vec<Part<'a>>> = done
            .into_iter()
            .map(|slot| slot.into_inner().ok().flatten())
            .collect();
        if let Some(parts) = parts {
            let mut modules = Vec::new();
            let mut notes = Vec::with_capacity(n);
            for (m, t) in parts {
                modules.extend(m);
                notes.push(t);
            }
            if let Some(diags) = finish_parts(src, file, &outline, notes) {
                return Ok((Netlist { modules }, diags));
            }
        }
    }
    let mut p = Parser::new(src, file, 0, src.len());
    p.tally = attribute_tally(&outline.attributes);
    p.refill();
    let netlist = p.netlist();
    // The first pass found no scan error, so the second finds none either.
    if let Some(d) = p.scan_err {
        return Err(vec![d]);
    }
    let netlist = netlist.map_err(|d| vec![d])?;
    Ok((netlist, p.tally.finish(file)))
}

/// Where the modules of a text start, found by the first pass of a read: the pass checks the
/// whole text and finds the attributes, so a scan error anywhere comes before any parse error
/// and the tally sees the attributes first.
#[derive(Clone, Debug)]
pub struct Outline {
    /// The byte of each `module` keyword.
    starts: Vec<usize>,
    /// The text has a directive, which can change how the modules after it read, or no
    /// module: one parser reads it.
    whole: bool,
    attributes: Vec<Span>,
    len: usize,
}

impl Outline {
    /// The parts of the text, one per module; none when one parser must read it.
    #[must_use]
    pub fn parts(&self) -> usize {
        if self.whole { 0 } else { self.starts.len() }
    }

    /// The bytes of part `i`: from its `module` keyword (the start of the text for the first)
    /// to the next.
    #[must_use]
    pub fn range(&self, i: usize) -> std::ops::Range<usize> {
        let from = if i == 0 { 0 } else { self.starts[i] };
        from..self.starts.get(i + 1).copied().unwrap_or(self.len)
    }
}

/// The first pass of a read of `src`: where its modules start.
///
/// # Errors
///
/// The scan error of [`read`], or `VLG0007` for an attribute whose name starts with `UPF_`.
pub fn outline(src: &[u8], file: &str) -> Result<Outline, Vec<Diagnostic>> {
    let mut attributes = Vec::new();
    let mut s = Scanner::new(src, file);
    let mut starts = Vec::new();
    let mut directives = false;
    while let Some(t) = s.next_tok(&mut attributes).map_err(|d| vec![d])? {
        match t.kind {
            Kind::Directive => directives = true,
            Kind::Ident if matches!(&src[t.start()..t.end()], b"module" | b"macromodule") => {
                starts.push(t.start());
            }
            _ => {}
        }
    }
    for &span in &attributes {
        if let Some(d) = upf_attribute(src, file, span) {
            return Err(vec![d]);
        }
    }
    Ok(Outline {
        whole: directives || starts.is_empty(),
        starts,
        attributes,
        len: src.len(),
    })
}

/// The notes and the constant bits of one part, for [`finish_parts`].
#[derive(Default)]
pub struct PartNotes {
    tally: Tally,
    const_bits: u64,
}

/// The modules of one part and its notes.
pub type Part<'a> = (Vec<Module<'a>>, PartNotes);

/// The bits of the constants of the parts of one text that were read so far. The parts that are
/// held at the same time share one, so together they hold no more than one read of the text may.
#[derive(Debug, Default)]
pub struct ConstBits(AtomicU64);

/// Reads part `i` of `outline` (the outline of `src`) alone and adds its constants to `consts`.
/// `None` when the part has an error, or when the constants of `consts` are past the budget of
/// the text: [`read`] then gives the error of the text.
#[must_use]
pub fn read_part<'a>(
    src: &'a [u8],
    file: &str,
    outline: &Outline,
    i: usize,
    consts: &ConstBits,
) -> Option<Part<'a>> {
    let r = outline.range(i);
    let mut p = Parser::new(src, file, r.start, r.end);
    p.shared = Some(consts);
    p.refill();
    let read = p.netlist();
    if p.scan_err.is_some() {
        return None;
    }
    let nl = read.ok()?;
    Some((
        nl.modules,
        PartNotes {
            tally: p.tally,
            const_bits: p.const_bits,
        },
    ))
}

/// The notes of a read of `src` from the notes of all parts of `outline`, in order, as
/// [`read`] gives them. `None` when the parts do not add up as one read would count them (more
/// distinct notes than the tally holds, or constants past the budget of the text): [`read`]
/// then reads the text with one parser.
#[must_use]
pub fn finish_parts(
    src: &[u8],
    file: &str,
    outline: &Outline,
    parts: Vec<PartNotes>,
) -> Option<Vec<Diagnostic>> {
    let mut tally = attribute_tally(&outline.attributes);
    let bits = parts
        .iter()
        .fold(0u64, |a, p| a.saturating_add(p.const_bits));
    if bits > const_budget(src) || !tally.fits(&parts.iter().map(|p| &p.tally).collect::<Vec<_>>())
    {
        return None;
    }
    for p in parts {
        // `fits` holds, so each is taken in whole.
        let _ = tally.absorb(p.tally);
    }
    Some(tally.finish(file))
}

/// A tally with the folded note of the attributes, which the parser skips.
fn attribute_tally(attributes: &[Span]) -> Tally {
    let mut tally = Tally::new();
    let note = lookup(CONSTRUCTS, "syntax", "attribute_instance").map_or("", |c| c.note);
    for &span in attributes {
        tally.ignored(VLG0003, "syntax", "attribute_instance", span, note);
    }
    tally
}

/// The most bits all constants of `src` may hold.
fn const_budget(src: &[u8]) -> u64 {
    (src.len() as u64)
        .saturating_mul(8)
        .saturating_add(MAX_BITS)
}

impl<'a, 'f> Parser<'a, 'f>
where
    'a: 'f,
{
    /// A parser of the text of `src` from byte `from`, where a token starts, to byte `to`.
    fn new(src: &'a [u8], file: &'f str, from: usize, to: usize) -> Self {
        Parser {
            src,
            file,
            scanner: Scanner::at(&src[..to], file, from),
            done: false,
            scan_err: None,
            skipped: Vec::new(),
            toks: Vec::new(),
            pos: 0,
            tally: Tally::new(),
            depth: 0,
            nettype_none: false,
            params: HashMap::new(),
            widths: HashMap::new(),
            const_bits: 0,
            const_budget: const_budget(src),
            shared: None,
        }
    }
}

/// `VLG0007` when the attribute instance at `span` has an attribute whose name starts with
/// `UPF_` (IEEE Std 1801-2018 cl. 5.6: power intent). The message names the first such
/// attribute and the text that follows the instance, which is the object it is on.
fn upf_attribute(src: &[u8], file: &str, span: Span) -> Option<Diagnostic> {
    let (start, end) = (span.range().start, span.range().end);
    let body = src.get(start + 2..end.checked_sub(2)?)?;
    let name = upf_attribute_name(body)?;
    let object = object_after(src, end);
    let on = if object.is_empty() {
        "the next construct".to_owned()
    } else {
        format!("`{object}`")
    };
    Some(
        Diagnostic::new(
            VLG0007,
            format!(
                "attribute `{name}` on {on} is power intent; a netlist cannot carry it, \
                 put it in a UPF file"
            ),
        )
        .at(span.loc(file)),
    )
}

/// The name of the first attribute in `body` (the text between `(*` and `*)`) that starts
/// with `UPF_`. Attributes are separated by commas outside strings and brackets; a value
/// follows `=`.
fn upf_attribute_name(body: &[u8]) -> Option<String> {
    let mut i = 0;
    while i < body.len() {
        // White space, commas and comments.
        loop {
            if i < body.len() && (body[i].is_ascii_whitespace() || body[i] == b',') {
                i += 1;
            } else if body[i..].starts_with(b"//") {
                i += body[i..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .unwrap_or(body.len() - i);
            } else if body[i..].starts_with(b"/*") {
                i += body[i + 2..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .map_or(body.len() - i, |n| n + 4);
            } else {
                break;
            }
        }
        // An escaped identifier is the same name without its backslash (1800-2023 cl. 5.6.1).
        let from = i;
        if body.get(i) == Some(&b'\\') {
            i += 1;
            let name_from = i;
            while i < body.len() && !body[i].is_ascii_whitespace() {
                i += 1;
            }
            if body[name_from..i].starts_with(b"UPF_") {
                return Some(String::from_utf8_lossy(&body[name_from..i]).into_owned());
            }
        } else {
            while i < body.len()
                && (body[i].is_ascii_alphanumeric() || matches!(body[i], b'_' | b'$'))
            {
                i += 1;
            }
            if body[from..i].starts_with(b"UPF_") {
                return Some(String::from_utf8_lossy(&body[from..i]).into_owned());
            }
        }
        // Skip the value, if any, up to the next comma outside strings, brackets and comments.
        let mut depth = 0usize;
        let mut in_str = false;
        while i < body.len() {
            let c = body[i];
            if in_str {
                if c == b'\\' {
                    i += 1;
                } else if c == b'"' {
                    in_str = false;
                }
            } else if body[i..].starts_with(b"//") {
                i += body[i..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .unwrap_or(body.len() - i);
                continue;
            } else if body[i..].starts_with(b"/*") {
                i += body[i + 2..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .map_or(body.len() - i, |n| n + 4);
                continue;
            } else {
                match c {
                    b'"' => in_str = true,
                    b'(' | b'[' | b'{' => depth += 1,
                    b')' | b']' | b'}' => depth = depth.saturating_sub(1),
                    b',' if depth == 0 => break,
                    _ => {}
                }
            }
            i += 1;
        }
    }
    None
}

/// The text after `from` up to the first `(`, `;`, `[`, `,`, `#` or `=`, past comments and
/// further attribute instances, with white space folded and cut to 64 characters.
fn object_after(src: &[u8], from: usize) -> String {
    let mut i = from;
    loop {
        while i < src.len() && src[i].is_ascii_whitespace() {
            i += 1;
        }
        let rest = &src[i..];
        let skip = if rest.starts_with(b"//") {
            rest.iter()
                .position(|&b| b == b'\n')
                .map_or(rest.len(), |n| n + 1)
        } else if rest.starts_with(b"/*") || rest.starts_with(b"(*") {
            rest.windows(2)
                .skip(2)
                .position(|w| w == b"*/" || w == b"*)")
                .map_or(rest.len(), |n| n + 4)
        } else {
            break;
        };
        i += skip;
    }
    let text: Vec<u8> = src[i.min(src.len())..]
        .iter()
        .copied()
        .take_while(|b| !matches!(b, b'(' | b';' | b'[' | b',' | b'#' | b'='))
        .collect();
    let text = String::from_utf8_lossy(&text);
    let folded = text.split_whitespace().collect::<Vec<_>>().join(" ");
    folded.chars().take(64).collect()
}

/// Tokens the parser scans ahead at a time, past the two it may look at.
const BATCH: usize = 4096;

struct Parser<'a, 'f> {
    src: &'a [u8],
    file: &'f str,
    scanner: Scanner<'f>,
    /// The scanner is at the end of the file.
    done: bool,
    scan_err: Option<Diagnostic>,
    /// The attributes of the second pass, dropped.
    skipped: Vec<Span>,
    /// The tokens from the start of the current module or top-level item on: at most the
    /// tokens of the largest module plus [`BATCH`] and two.
    toks: Vec<Tok>,
    pos: usize,
    tally: Tally,
    depth: usize,
    nettype_none: bool,
    params: HashMap<&'a str, i64>,
    widths: HashMap<&'a str, u64>,
    /// The bits of all constants so far and the most the read may hold.
    const_bits: u64,
    const_budget: u64,
    /// The count that the parts of the text share, for a parser of one part.
    shared: Option<&'f ConstBits>,
}

fn row(ctx: &str, name: &str) -> Option<Support> {
    lookup(CONSTRUCTS, ctx, name).map(|c| c.support)
}

/// The row of `name` in the context `keyword`, as [`lookup`] finds it. The reader asks for
/// every identifier and [`lookup`] scans the whole table, so the exact names are indexed once.
fn keyword(name: &str) -> Option<Support> {
    static ROWS: LazyLock<(HashMap<&'static str, Support>, bool)> = LazyLock::new(|| {
        let mut exact = HashMap::new();
        let mut prefix = false;
        for c in CONSTRUCTS.iter().filter(|c| c.context == "keyword") {
            if c.name.ends_with('*') {
                prefix = true;
            } else {
                exact.entry(c.name).or_insert(c.support);
            }
        }
        (exact, prefix)
    });
    match ROWS.0.get(name) {
        Some(s) => Some(*s),
        None if ROWS.1 => row("keyword", name),
        None => None,
    }
}

fn is_reserved(name: &str) -> bool {
    keyword(name).is_some()
}

impl<'a> Parser<'a, '_> {
    // Token access.

    fn peek(&self) -> Option<Tok> {
        self.toks.get(self.pos).copied()
    }

    fn peek_at(&self, n: usize) -> Option<Tok> {
        self.toks.get(self.pos + n).copied()
    }

    /// Scans on until the current token and the one after it are held, or the file ends.
    fn refill(&mut self) {
        if self.done || self.toks.len() >= self.pos + 2 {
            return;
        }
        let want = self.pos + 2 + BATCH;
        while self.toks.len() < want {
            match self.scanner.next_tok(&mut self.skipped) {
                Ok(Some(t)) => self.toks.push(t),
                Ok(None) => {
                    self.done = true;
                    break;
                }
                Err(d) => {
                    self.scan_err = Some(d);
                    self.done = true;
                    break;
                }
            }
        }
        self.skipped.clear();
    }

    /// Moves `n` tokens on.
    fn advance(&mut self, n: usize) {
        self.pos += n;
        self.refill();
    }

    /// Drops the tokens before the current one; only between top-level items, where no
    /// position is saved.
    fn compact(&mut self) {
        self.toks.drain(..self.pos);
        self.pos = 0;
        self.refill();
    }

    /// The first token at or after the current one that `f` accepts, scanning past the held
    /// tokens without keeping them. For error messages only.
    fn find_tok(&self, f: impl Fn(&Tok) -> bool) -> Option<Tok> {
        if let Some(t) = self.toks[self.pos.min(self.toks.len())..]
            .iter()
            .find(|t| f(t))
        {
            return Some(*t);
        }
        if self.done {
            return None;
        }
        let mut s = self.scanner.clone();
        let mut skipped = Vec::new();
        while let Ok(Some(t)) = s.next_tok(&mut skipped) {
            if f(&t) {
                return Some(t);
            }
            skipped.clear();
        }
        None
    }

    fn bump(&mut self) -> Option<Tok> {
        let t = self.peek();
        if t.is_some() {
            self.advance(1);
        }
        t
    }

    fn text(&self, t: Tok) -> &'a [u8] {
        &self.src[t.start()..t.end()]
    }

    fn word(&self, t: Tok) -> &'a str {
        std::str::from_utf8(self.text(t)).unwrap_or("")
    }

    fn is_kw(&self, t: Option<Tok>, kw: &str) -> bool {
        t.is_some_and(|t| t.kind == Kind::Ident && self.text(t) == kw.as_bytes())
    }

    fn is_punct(t: Option<Tok>, c: u8) -> bool {
        t.is_some_and(|t| t.kind == Kind::Punct(c))
    }

    fn eat_punct(&mut self, c: u8) -> bool {
        if Self::is_punct(self.peek(), c) {
            self.advance(1);
            true
        } else {
            false
        }
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        if self.is_kw(self.peek(), kw) {
            self.advance(1);
            true
        } else {
            false
        }
    }

    // Diagnostics.

    fn syntax(&self, span: Span, msg: impl Into<String>) -> Diagnostic {
        Diagnostic::new(VLG0001, msg).at(span.loc(self.file))
    }

    fn here(&self) -> Span {
        self.peek().map_or_else(
            || Span::from_range(self.src.len(), self.src.len()),
            Tok::span,
        )
    }

    fn expected(&self, what: &str) -> Diagnostic {
        let found = self.peek().map_or_else(
            || "the end of the file".to_owned(),
            |t| format!("`{}`", String::from_utf8_lossy(self.text(t))),
        );
        self.syntax(self.here(), format!("expected {what}, found {found}"))
    }

    fn expect_punct(&mut self, c: u8) -> R<Tok> {
        match self.peek() {
            Some(t) if t.kind == Kind::Punct(c) => {
                self.advance(1);
                Ok(t)
            }
            _ => Err(self.expected(&format!("`{}`", c as char))),
        }
    }

    fn unsupported(&self, ctx: &str, name: &str, span: Span) -> Diagnostic {
        let note = lookup(CONSTRUCTS, ctx, name).map_or("", |c| c.note);
        let label = if ctx == "syntax" {
            name.replace('_', " ")
        } else {
            format!("`{name}`")
        };
        Diagnostic::new(VLG0002, format!("{label} is not supported: {note}"))
            .at(span.loc(self.file))
    }

    fn ignore(&mut self, ctx: &str, name: &str, span: Span) {
        let note = lookup(CONSTRUCTS, ctx, name).map_or("", |c| c.note);
        self.tally.ignored(VLG0003, ctx, name, span, note);
    }

    fn limit(&self, span: Span, what: &str) -> Diagnostic {
        Diagnostic::new(VLG0006, what.to_owned()).at(span.loc(self.file))
    }

    fn value_err(&self, span: Span, msg: impl Into<String>) -> Diagnostic {
        Diagnostic::new(VLG0005, msg).at(span.loc(self.file))
    }

    fn enter(&mut self, span: Span) -> R<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.limit(span, &format!("nesting is deeper than {MAX_DEPTH}")));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    // File and module level.

    fn netlist(&mut self) -> R<Netlist<'a>> {
        let mut modules = Vec::new();
        loop {
            self.compact();
            let Some(t) = self.peek() else {
                break;
            };
            match t.kind {
                Kind::Directive => self.directive()?,
                Kind::Ident
                    if self.is_kw(Some(t), "module") || self.is_kw(Some(t), "macromodule") =>
                {
                    modules.push(self.module()?);
                }
                Kind::Ident if keyword(self.word(t)) == Some(Support::Error) => {
                    return Err(self.unsupported("keyword", self.word(t), t.span()));
                }
                _ => return Err(self.expected("`module`")),
            }
        }
        Ok(Netlist { modules })
    }

    /// A directive at the current token: `default_nettype` and the ignored ones are handled,
    /// the others are errors.
    fn directive(&mut self) -> R<()> {
        let Some(t) = self.bump() else {
            return Err(self.expected("a directive"));
        };
        let name = self.directive_name(t);
        let nspan = Span::from_range(t.start(), t.start() + name.len());
        match row("directive", name) {
            Some(Support::Supported) => {
                let arg = self.bump();
                match arg {
                    Some(a) if self.is_kw(Some(a), "wire") => self.nettype_none = false,
                    Some(a) if self.is_kw(Some(a), "none") => self.nettype_none = true,
                    Some(a) => {
                        return Err(Diagnostic::new(
                            VLG0002,
                            "only `wire` and `none` are supported as the default net type",
                        )
                        .at(Span::from_range(t.start(), a.end()).loc(self.file)));
                    }
                    None => return Err(self.expected("a net type")),
                }
                Ok(())
            }
            Some(Support::Ignored | Support::Warned) => {
                if name == "`resetall" {
                    self.nettype_none = false;
                }
                self.ignore("directive", name, nspan);
                Ok(())
            }
            Some(Support::Error) => Err(self.unsupported("directive", name, nspan)),
            None => Err(self.bad_directive(t)),
        }
    }

    /// The backtick and the name of a directive token (a `timescale` token runs to the end of
    /// its line).
    fn directive_name(&self, t: Tok) -> &'a str {
        let text = self.text(t);
        let n = text[1..]
            .iter()
            .take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || **c == b'$')
            .count();
        std::str::from_utf8(&text[..=n]).unwrap_or("`")
    }

    fn bad_directive(&self, t: Tok) -> Diagnostic {
        let name = self.directive_name(t);
        let nspan = Span::from_range(t.start(), t.start() + name.len());
        if row("directive", name).is_some() {
            return self.unsupported("directive", name, nspan);
        }
        Diagnostic::new(
            VLG0004,
            format!(
                "`{}` is an undefined macro or an unknown directive; nothing is preprocessed",
                &name[1..]
            ),
        )
        .at(nspan.loc(self.file))
    }

    /// A simple or escaped identifier that is not a reserved word.
    fn name(&mut self) -> R<Name> {
        let Some(t) = self.peek() else {
            return Err(self.expected("a name"));
        };
        match t.kind {
            Kind::Ident => {
                let w = self.word(t);
                if is_reserved(w) {
                    return Err(if keyword(w) == Some(Support::Error) {
                        self.unsupported("keyword", w, t.span())
                    } else {
                        self.expected("a name")
                    });
                }
            }
            Kind::Escaped => {}
            _ => return Err(self.expected("a name")),
        }
        self.advance(1);
        Ok(Name { span: t.span() })
    }

    fn module(&mut self) -> R<Module<'a>> {
        self.bump();
        let name = self.name()?;
        let nettype_none = self.nettype_none;
        self.params.clear();
        self.widths.clear();
        if let Some(h) = self.peek().filter(|t| t.kind == Kind::Punct(b'#')) {
            return Err(self.unsupported("syntax", "parameter_value_assignment", h.span()));
        }
        let mut m = Module {
            src: self.src,
            name,
            ports: Vec::new(),
            decls: Vec::new(),
            insts: Vec::new(),
            assigns: Vec::new(),
            nettype_none,
            file: self.file.to_owned(),
        };
        if self.eat_punct(b'(') && !self.eat_punct(b')') {
            let first = self.peek();
            if ["input", "output", "inout"]
                .iter()
                .any(|d| self.is_kw(first, d))
            {
                self.ansi_ports(&mut m)?;
            } else {
                loop {
                    m.ports.push(self.name()?);
                    if !self.eat_punct(b',') {
                        break;
                    }
                }
            }
            self.expect_punct(b')')?;
        }
        self.expect_punct(b';')?;
        loop {
            let Some(t) = self.peek() else {
                return Err(self.syntax(
                    m.name.span,
                    format!("module `{}` is not closed by `endmodule`", m.text(m.name)),
                ));
            };
            if self.eat_kw("endmodule") {
                if let Some(colon) = self.peek().filter(|c| c.kind == Kind::Punct(b':')) {
                    let end = self.peek_at(1).map_or(colon.end(), Tok::end);
                    return Err(self.unsupported(
                        "syntax",
                        "end_label",
                        Span::from_range(colon.start(), end),
                    ));
                }
                return Ok(m);
            }
            self.item(&mut m, t)?;
        }
    }

    fn direction(&self, t: Option<Tok>) -> Option<DeclKind> {
        let t = t.filter(|t| t.kind == Kind::Ident)?;
        match self.word(t) {
            "input" => Some(DeclKind::Input),
            "output" => Some(DeclKind::Output),
            "inout" => Some(DeclKind::Inout),
            _ => None,
        }
    }

    /// The `[wire|tri] [signed|unsigned] [range]` after a direction or net keyword.
    fn decl_head(&mut self, skip_net: bool) -> R<Option<(i32, i32)>> {
        if skip_net && !self.eat_kw("wire") {
            self.eat_kw("tri");
        }
        self.sign();
        self.opt_range()
    }

    fn sign(&mut self) {
        for kw in ["signed", "unsigned"] {
            if let Some(t) = self.peek().filter(|t| self.is_kw(Some(*t), kw)) {
                self.advance(1);
                self.ignore("keyword", kw, t.span());
            }
        }
    }

    fn opt_range(&mut self) -> R<Option<(i32, i32)>> {
        let Some(open) = self.peek().filter(|t| t.kind == Kind::Punct(b'[')) else {
            return Ok(None);
        };
        self.advance(1);
        let msb = self.const_i32()?;
        self.expect_punct(b':')?;
        let lsb = self.const_i32()?;
        let close = self.expect_punct(b']')?;
        let width = (i64::from(msb) - i64::from(lsb)).unsigned_abs() + 1;
        if width > MAX_BITS {
            return Err(self.limit(
                Span::from_range(open.start(), close.end()),
                &format!("a range may have at most {MAX_BITS} bits, this has {width}"),
            ));
        }
        Ok(Some((msb, lsb)))
    }

    fn declare(
        &mut self,
        m: &mut Module<'a>,
        kind: DeclKind,
        range: Option<(i32, i32)>,
        names: Vec<Name>,
    ) {
        let width = range.map_or(1, |(a, b)| (i64::from(a) - i64::from(b)).unsigned_abs() + 1);
        for n in &names {
            self.widths.insert(n.text(self.src), width);
        }
        m.decls.push(Decl { kind, range, names });
    }

    fn ansi_ports(&mut self, m: &mut Module<'a>) -> R<()> {
        let mut cur: Option<(DeclKind, Option<(i32, i32)>)> = None;
        let mut names: Vec<Name> = Vec::new();
        loop {
            if let Some(kind) = self.direction(self.peek()) {
                if let Some((k, r)) = cur.take() {
                    self.declare(m, k, r, std::mem::take(&mut names));
                }
                self.advance(1);
                let range = self.decl_head(true)?;
                cur = Some((kind, range));
            } else if cur.is_none() {
                return Err(self.expected("`input`, `output` or `inout`"));
            }
            let n = self.name()?;
            m.ports.push(n);
            names.push(n);
            if !self.eat_punct(b',') {
                break;
            }
        }
        if let Some((k, r)) = cur {
            self.declare(m, k, r, names);
        }
        Ok(())
    }

    fn item(&mut self, m: &mut Module<'a>, t: Tok) -> R<()> {
        match t.kind {
            Kind::Directive => return self.directive(),
            Kind::Punct(b';') => {
                self.advance(1);
                return Ok(());
            }
            Kind::Ident | Kind::Escaped => {}
            _ => return Err(self.expected("a module item")),
        }
        let w = if t.kind == Kind::Ident {
            self.word(t)
        } else {
            ""
        };
        match w {
            "input" | "output" | "inout" => {
                let kind = self.direction(Some(t)).unwrap_or(DeclKind::Input);
                self.advance(1);
                let range = self.decl_head(true)?;
                let names = self.name_list()?;
                self.expect_punct(b';')?;
                self.declare(m, kind, range, names);
            }
            "wire" | "tri" | "supply0" | "supply1" => self.net_decl(m, w)?,
            "parameter" | "localparam" => self.param_decl()?,
            "assign" => self.assign(m)?,
            "specify" => self.specify(t)?,
            _ => {
                if t.kind == Kind::Ident && is_reserved(w) {
                    return Err(if keyword(w) == Some(Support::Error) {
                        self.unsupported("keyword", w, t.span())
                    } else {
                        self.expected("a module item")
                    });
                }
                self.instances(m)?;
            }
        }
        Ok(())
    }

    fn net_decl(&mut self, m: &mut Module<'a>, w: &str) -> R<()> {
        let kind = match w {
            "supply0" => DeclKind::Supply0,
            "supply1" => DeclKind::Supply1,
            _ => DeclKind::Wire,
        };
        self.advance(1);
        self.reject_strength_and_delay(true)?;
        let range = self.decl_head(false)?;
        let mut names = Vec::new();
        let mut assigns = Vec::new();
        loop {
            let n = self.name()?;
            if self.eat_punct(b'=') {
                let (rhs, _) = self.expr()?;
                assigns.push(Assign {
                    lhs: Expr::Ref { name: n, sel: None },
                    rhs,
                });
            }
            names.push(n);
            if !self.eat_punct(b',') {
                break;
            }
        }
        self.expect_punct(b';')?;
        self.declare(m, kind, range, names);
        m.assigns.extend(assigns);
        Ok(())
    }

    fn param_decl(&mut self) -> R<()> {
        self.advance(1);
        self.eat_kw("integer");
        self.sign();
        self.opt_range()?;
        loop {
            let n = self.name()?;
            self.expect_punct(b'=')?;
            let v = self.const_expr()?;
            self.params.insert(n.text(self.src), v);
            if !self.eat_punct(b',') {
                break;
            }
        }
        self.expect_punct(b';')?;
        Ok(())
    }

    fn assign(&mut self, m: &mut Module<'a>) -> R<()> {
        self.advance(1);
        self.reject_strength_and_delay(false)?;
        self.delay()?;
        loop {
            let (lhs, _) = self.expr()?;
            self.expect_punct(b'=')?;
            let (rhs, _) = self.expr()?;
            m.assigns.push(Assign { lhs, rhs });
            if !self.eat_punct(b',') {
                break;
            }
        }
        self.expect_punct(b';')?;
        Ok(())
    }

    fn specify(&mut self, t: Tok) -> R<()> {
        self.advance(1);
        while let Some(x) = self.bump() {
            if self.is_kw(Some(x), "endspecify") {
                self.ignore("keyword", "specify", Span::from_range(t.start(), x.end()));
                return Ok(());
            }
        }
        Err(self.syntax(
            Span::from_range(t.start(), self.src.len()),
            "`specify` is not closed by `endspecify`",
        ))
    }

    /// A drive strength `(strong0, weak1)` after `assign` or a net keyword is an error that
    /// names the strength; so is a delay after a net keyword.
    fn reject_strength_and_delay(&self, net: bool) -> R<()> {
        if Self::is_punct(self.peek(), b'(')
            && let Some(k) = self.peek_at(1).filter(|k| k.kind == Kind::Ident)
            && is_reserved(self.word(k))
        {
            return Err(if keyword(self.word(k)) == Some(Support::Error) {
                self.unsupported("keyword", self.word(k), k.span())
            } else {
                self.unsupported("syntax", "drive_strength", k.span())
            });
        }
        if net && let Some(h) = self.peek().filter(|h| h.kind == Kind::Punct(b'#')) {
            return Err(self.unsupported("syntax", "net_delay", h.span()));
        }
        Ok(())
    }

    fn name_list(&mut self) -> R<Vec<Name>> {
        let mut names = vec![self.name()?];
        while self.eat_punct(b',') {
            names.push(self.name()?);
        }
        Ok(names)
    }

    /// An optional `#delay` after `assign`.
    fn delay(&mut self) -> R<()> {
        let Some(h) = self.peek().filter(|t| t.kind == Kind::Punct(b'#')) else {
            return Ok(());
        };
        self.advance(1);
        let end = match self.bump() {
            Some(t) if matches!(t.kind, Kind::Number | Kind::Real | Kind::Ident) => t.end(),
            Some(t) if t.kind == Kind::Punct(b'(') => {
                let mut open = 1_usize;
                let mut last = t.end();
                while open > 0 {
                    let Some(x) = self.bump() else {
                        return Err(self.syntax(h.span(), "delay is not closed by `)`"));
                    };
                    match x.kind {
                        Kind::Punct(b'(') => open += 1,
                        Kind::Punct(b')') => open -= 1,
                        _ => {}
                    }
                    last = x.end();
                }
                last
            }
            _ => return Err(self.expected("a delay value")),
        };
        self.ignore("syntax", "delay_control", Span::from_range(h.start(), end));
        Ok(())
    }

    // Instances.

    fn instances(&mut self, m: &mut Module<'a>) -> R<()> {
        let master = self.name()?;
        if let Some(h) = self.peek().filter(|t| t.kind == Kind::Punct(b'#')) {
            return Err(self.unsupported("syntax", "parameter_value_assignment", h.span()));
        }
        loop {
            let name = self.name()?;
            if let Some(open) = self.peek().filter(|t| t.kind == Kind::Punct(b'[')) {
                let end = self
                    .find_tok(|t| t.kind == Kind::Punct(b']'))
                    .map_or(open.end(), Tok::end);
                return Err(self.unsupported(
                    "syntax",
                    "instance_array",
                    Span::from_range(open.start(), end),
                ));
            }
            self.expect_punct(b'(')?;
            let conns = self.conns()?;
            self.expect_punct(b')')?;
            m.insts.push(Instance {
                master,
                name,
                conns,
            });
            if !self.eat_punct(b',') {
                break;
            }
        }
        self.expect_punct(b';')?;
        Ok(())
    }

    fn conns(&mut self) -> R<Conns> {
        if Self::is_punct(self.peek(), b')') {
            return Ok(Conns::Named(Vec::new()));
        }
        if Self::is_punct(self.peek(), b'.') {
            let mut out = Vec::new();
            loop {
                let dot = self.expect_punct(b'.')?;
                if let Some(star) = self.peek().filter(|t| t.kind == Kind::Punct(b'*')) {
                    return Err(self.unsupported(
                        "syntax",
                        "wildcard_connection",
                        Span::from_range(dot.start(), star.end()),
                    ));
                }
                let pin = self.name()?;
                if !Self::is_punct(self.peek(), b'(') {
                    return Err(self.unsupported(
                        "syntax",
                        "implicit_named_connection",
                        Span::from_range(dot.start(), pin.span.range().end),
                    ));
                }
                self.advance(1);
                let e = if Self::is_punct(self.peek(), b')') {
                    None
                } else {
                    Some(self.expr()?.0)
                };
                self.expect_punct(b')')?;
                out.push((pin, e));
                if !self.eat_punct(b',') {
                    return Ok(Conns::Named(out));
                }
            }
        }
        let mut out = Vec::new();
        loop {
            if matches!(self.peek(), Some(t) if t.kind == Kind::Punct(b',') || t.kind == Kind::Punct(b')'))
            {
                out.push(None);
            } else {
                out.push(Some(self.expr()?.0));
            }
            if !self.eat_punct(b',') {
                return Ok(Conns::Ordered(out));
            }
        }
    }

    // Expressions.

    /// A net reference, a sized constant, a concatenation or a replication, and its width in
    /// bits (1 for a net whose declaration the reader has not seen).
    fn expr(&mut self) -> R<(Expr, u64)> {
        let Some(t) = self.peek() else {
            return Err(self.expected("an expression"));
        };
        let (e, w) = match t.kind {
            Kind::Ident | Kind::Escaped => self.net_ref()?,
            Kind::Number => {
                let Some(b) = self.peek_at(1).filter(|b| b.kind == Kind::Based) else {
                    return Err(self.unsupported(
                        "syntax",
                        "unsized_literal_in_connection",
                        t.span(),
                    ));
                };
                self.advance(2);
                let c = self.sized(t, b)?;
                let w = c.value.len() as u64;
                (Expr::Const(c), w)
            }
            Kind::Based => {
                return Err(self.unsupported("syntax", "unsized_literal_in_connection", t.span()));
            }
            Kind::Unbased => {
                return Err(self.unsupported("syntax", "unbased_unsized_literal", t.span()));
            }
            Kind::Real => return Err(self.unsupported("syntax", "real_literal", t.span())),
            Kind::Str => return Err(self.unsupported("syntax", "string_literal", t.span())),
            Kind::Directive => return Err(self.bad_directive(t)),
            Kind::Punct(b'{') => self.concat()?,
            Kind::Punct(c) if OPERATORS.contains(&c) || c == b'(' => {
                return Err(self.unsupported("syntax", "operator", t.span()));
            }
            Kind::Punct(_) => return Err(self.expected("an expression")),
        };
        if let Some(op) = self
            .peek()
            .filter(|o| matches!(o.kind, Kind::Punct(c) if OPERATORS.contains(&c)))
        {
            return Err(self.unsupported("syntax", "operator", op.span()));
        }
        Ok((e, w))
    }

    fn net_ref(&mut self) -> R<(Expr, u64)> {
        let name = self.name()?;
        if let Some(dot) = self.peek().filter(|t| t.kind == Kind::Punct(b'.')) {
            let end = self.peek_at(1).map_or(dot.end(), Tok::end);
            return Err(self.unsupported(
                "syntax",
                "hierarchical_reference",
                Span::from_range(dot.start(), end),
            ));
        }
        let mut width = self.widths.get(name.text(self.src)).copied().unwrap_or(1);
        let mut sel = None;
        if self.eat_punct(b'[') {
            let a = self.const_i32()?;
            if self.eat_punct(b':') {
                let b = self.const_i32()?;
                width = (i64::from(a) - i64::from(b)).unsigned_abs() + 1;
                sel = Some(Sel::Part(a, b));
            } else if let (Some(op), Some(colon)) = (self.peek(), self.peek_at(1))
                && matches!(op.kind, Kind::Punct(b'+' | b'-'))
                && colon.kind == Kind::Punct(b':')
            {
                return Err(self.unsupported(
                    "syntax",
                    "indexed_part_select",
                    Span::from_range(op.start(), colon.end()),
                ));
            } else {
                width = 1;
                sel = Some(Sel::Bit(a));
            }
            self.expect_punct(b']')?;
        }
        if width > MAX_BITS {
            return Err(self.limit(
                name.span,
                &format!("a select may have at most {MAX_BITS} bits"),
            ));
        }
        Ok((Expr::Ref { name, sel }, width))
    }

    fn concat(&mut self) -> R<(Expr, u64)> {
        let open = self.expect_punct(b'{')?;
        self.enter(open.span())?;
        let count = self.try_count()?;
        let mut parts = Vec::new();
        let mut width: u64 = 0;
        loop {
            let (e, w) = self.expr()?;
            width = width.saturating_add(w);
            if width > MAX_BITS {
                return Err(self.limit(
                    open.span(),
                    &format!("an expression may have at most {MAX_BITS} bits"),
                ));
            }
            parts.push(e);
            if !self.eat_punct(b',') {
                break;
            }
        }
        self.expect_punct(b'}')?;
        let out = if let Some(n) = count {
            let close = self.expect_punct(b'}')?;
            let total = width.saturating_mul(u64::from(n));
            if total > MAX_BITS {
                return Err(self.limit(
                    Span::from_range(open.start(), close.end()),
                    &format!("a replication may have at most {MAX_BITS} bits, this has {total}"),
                ));
            }
            (Expr::Repl(n, parts), total)
        } else {
            (Expr::Concat(parts), width)
        };
        self.leave();
        Ok(out)
    }

    /// After `{`: a replication count followed by `{` (consumed), or nothing consumed.
    fn try_count(&mut self) -> R<Option<u32>> {
        let Some(t) = self.peek() else {
            return Ok(None);
        };
        let strict = self.peek_at(1).is_some_and(|n| n.kind == Kind::Punct(b'{'))
            && matches!(t.kind, Kind::Number | Kind::Ident);
        let maybe = matches!(
            t.kind,
            Kind::Number | Kind::Ident | Kind::Punct(b'(' | b'-' | b'+')
        );
        if !strict && !maybe {
            return Ok(None);
        }
        let save = self.pos;
        let saved_depth = self.depth;
        let v = match self.const_expr() {
            Ok(v) => v,
            Err(e) if strict => return Err(e),
            Err(_) => {
                self.pos = save;
                self.depth = saved_depth;
                return Ok(None);
            }
        };
        let Some(open) = self.peek().filter(|n| n.kind == Kind::Punct(b'{')) else {
            self.pos = save;
            self.depth = saved_depth;
            return Ok(None);
        };
        let span = Span::from_range(t.start(), open.start());
        if v < 1 {
            return Err(self.value_err(span, "a replication count must be at least 1"));
        }
        let n = u32::try_from(v)
            .ok()
            .filter(|n| u64::from(*n) <= MAX_BITS)
            .ok_or_else(|| {
                self.limit(
                    span,
                    &format!("a replication may have at most {MAX_BITS} bits"),
                )
            })?;
        self.advance(1);
        Ok(Some(n))
    }

    /// `size 'base digits` as bits, most significant first.
    fn sized(&mut self, size_tok: Tok, based: Tok) -> R<Spanned<Vec<Bit>>> {
        let span = Span::from_range(size_tok.start(), based.end());
        let size_text: String = self.word(size_tok).chars().filter(|&c| c != '_').collect();
        let size = size_text
            .parse::<u64>()
            .map_err(|_| self.value_err(size_tok.span(), "the size of a constant is too large"))?;
        if size == 0 {
            return Err(
                self.value_err(size_tok.span(), "the size of a constant must be at least 1")
            );
        }
        if size > MAX_BITS {
            return Err(self.limit(
                size_tok.span(),
                &format!("a constant may have at most {MAX_BITS} bits"),
            ));
        }
        self.const_bits = self.const_bits.saturating_add(size);
        let held = self.shared.map_or(self.const_bits, |c| {
            c.0.fetch_add(size, Ordering::Relaxed).saturating_add(size)
        });
        if held > self.const_budget {
            return Err(self.limit(
                size_tok.span(),
                "the constants of this file are larger than the file can describe",
            ));
        }
        let size = usize::try_from(size).unwrap_or(0);
        let text = self.text(based);
        let mut i = 1;
        if matches!(text.get(i), Some(b's' | b'S')) {
            i += 1;
        }
        let base = text[i].to_ascii_lowercase();
        let digits: Vec<u8> = text[i + 1..]
            .iter()
            .copied()
            .filter(|c| !c.is_ascii_whitespace() && *c != b'_')
            .map(|c| c.to_ascii_lowercase())
            .collect();
        let bits = self.digit_bits(base, &digits, size, span, based.span())?;
        Ok(Spanned { value: bits, span })
    }

    /// The `size` bits, most significant first, of `digits` in `base` (`b`, `o`, `d` or `h`).
    /// Only digits equal to the extension digit may be cut: `x` or `z` if the leftmost digit is
    /// one, else 0. Cutting any other digit is `VLG0005`.
    fn digit_bits(
        &self,
        base: u8,
        digits: &[u8],
        size: usize,
        span: Span,
        tok: Span,
    ) -> R<Vec<Bit>> {
        let bad = |c: u8| {
            self.value_err(
                tok,
                format!("`{}` is not a digit of base {}", c as char, base as char),
            )
        };
        if digits.is_empty() {
            return Err(self.value_err(tok, "a based number needs a digit"));
        }
        let mut bits: Vec<Bit> = Vec::new();
        if base == b'd' {
            if let [c @ (b'x' | b'z' | b'?')] = digits[..] {
                let b = if c == b'x' { Bit::X } else { Bit::Z };
                bits = vec![b; size];
            } else {
                let mut v: u128 = 0;
                for &c in digits {
                    if !c.is_ascii_digit() {
                        return Err(bad(c));
                    }
                    v = v
                        .checked_mul(10)
                        .and_then(|v| v.checked_add(u128::from(c - b'0')))
                        .ok_or_else(|| self.value_err(tok, "the decimal value is too large"))?;
                }
                if size < 128 && v >> size != 0 {
                    return Err(
                        self.value_err(span, format!("the value does not fit in {size} bits"))
                    );
                }
                for k in (0..size).rev() {
                    let one = k < 128 && (v >> k) & 1 == 1;
                    bits.push(if one { Bit::One } else { Bit::Zero });
                }
            }
        } else {
            let per = match base {
                b'b' => 1,
                b'o' => 3,
                _ => 4,
            };
            for &c in digits {
                match c {
                    b'x' => bits.extend(std::iter::repeat_n(Bit::X, per)),
                    b'z' | b'?' => bits.extend(std::iter::repeat_n(Bit::Z, per)),
                    _ => {
                        let v = (c as char).to_digit(16).ok_or_else(|| bad(c))?;
                        if v >> per != 0 {
                            return Err(bad(c));
                        }
                        for k in (0..per).rev() {
                            bits.push(if (v >> k) & 1 == 1 {
                                Bit::One
                            } else {
                                Bit::Zero
                            });
                        }
                    }
                }
            }
            if bits.len() > size {
                let cut = bits.len() - size;
                let pad = match bits.first() {
                    Some(b @ (Bit::X | Bit::Z)) => *b,
                    _ => Bit::Zero,
                };
                if bits[..cut].iter().any(|b| *b != pad) {
                    return Err(
                        self.value_err(span, format!("the value does not fit in {size} bits"))
                    );
                }
                bits.drain(..cut);
            } else if bits.len() < size {
                let pad = match bits.first() {
                    Some(b @ (Bit::X | Bit::Z)) => *b,
                    _ => Bit::Zero,
                };
                let mut v = vec![pad; size - bits.len()];
                v.append(&mut bits);
                bits = v;
            }
        }
        Ok(bits)
    }

    // Constant expressions.

    fn const_i32(&mut self) -> R<i32> {
        let first = self.pos;
        let v = self.const_expr()?;
        let span = match (
            self.toks.get(first),
            self.toks.get(self.pos.wrapping_sub(1)),
        ) {
            (Some(a), Some(b)) => Span::from_range(a.start(), b.end()),
            _ => self.here(),
        };
        let v = i32::try_from(v).map_err(|_| {
            self.value_err(
                span,
                format!("{v} is outside the range of a 32-bit integer"),
            )
        })?;
        if v == i32::MIN {
            return Err(self.value_err(
                span,
                "-2147483648 is reserved by the database for \"no bit\" and cannot be a bound or an index",
            ));
        }
        Ok(v)
    }

    fn const_expr(&mut self) -> R<i64> {
        let mut v = self.term()?;
        while let Some(op) = self
            .peek()
            .filter(|t| matches!(t.kind, Kind::Punct(b'+' | b'-')))
            .filter(|_| !Self::is_punct(self.peek_at(1), b':'))
        {
            self.advance(1);
            let r = self.term()?;
            v = if op.kind == Kind::Punct(b'+') {
                v.checked_add(r)
            } else {
                v.checked_sub(r)
            }
            .ok_or_else(|| self.value_err(op.span(), "the value overflows"))?;
        }
        if let Some(op) = self.peek().filter(|t| {
            matches!(
                t.kind,
                Kind::Punct(b'%' | b'&' | b'|' | b'^' | b'~' | b'!' | b'<' | b'>' | b'?')
            )
        }) {
            return Err(Diagnostic::new(
                VLG0002,
                "only `+ - * /` are supported in a parameter or range expression",
            )
            .at(op.span().loc(self.file)));
        }
        Ok(v)
    }

    fn term(&mut self) -> R<i64> {
        let mut v = self.unary()?;
        while let Some(op) = self
            .peek()
            .filter(|t| matches!(t.kind, Kind::Punct(b'*' | b'/')))
        {
            self.advance(1);
            let r = self.unary()?;
            v = if op.kind == Kind::Punct(b'*') {
                v.checked_mul(r)
            } else if r == 0 {
                return Err(self.value_err(op.span(), "division by zero"));
            } else {
                v.checked_div(r)
            }
            .ok_or_else(|| self.value_err(op.span(), "the value overflows"))?;
        }
        Ok(v)
    }

    fn unary(&mut self) -> R<i64> {
        let Some(t) = self.peek() else {
            return Err(self.expected("a number or a parameter"));
        };
        match t.kind {
            Kind::Punct(b'-') => {
                self.advance(1);
                self.enter(t.span())?;
                let v = self.unary();
                self.leave();
                v?.checked_neg()
                    .ok_or_else(|| self.value_err(t.span(), "the value overflows"))
            }
            Kind::Punct(b'+') => {
                self.advance(1);
                self.enter(t.span())?;
                let v = self.unary();
                self.leave();
                v
            }
            Kind::Punct(b'(') => {
                self.advance(1);
                self.enter(t.span())?;
                let v = self.const_expr();
                self.leave();
                let v = v?;
                self.expect_punct(b')')?;
                Ok(v)
            }
            Kind::Number => {
                self.advance(1);
                if self.peek().is_some_and(|b| b.kind == Kind::Based) {
                    return Err(Diagnostic::new(
                        VLG0002,
                        "only decimal integers are supported in a parameter or range expression",
                    )
                    .at(t.span().loc(self.file)));
                }
                let s: String = self.word(t).chars().filter(|&c| c != '_').collect();
                s.parse::<i64>()
                    .map_err(|_| self.value_err(t.span(), "the number is too large"))
            }
            Kind::Ident | Kind::Escaped => {
                let n = self.name()?;
                self.params.get(n.text(self.src)).copied().ok_or_else(|| {
                    self.value_err(n.span, format!("`{}` is not a parameter defined above", n.text(self.src)))
                })
            }
            Kind::Based | Kind::Unbased | Kind::Real | Kind::Str => Err(Diagnostic::new(
                VLG0002,
                "only decimal integers are supported in a parameter or range expression",
            )
            .at(t.span().loc(self.file))),
            Kind::Directive => Err(self.bad_directive(t)),
            Kind::Punct(b')' | b']' | b'}' | b',' | b';' | b':') => {
                Err(self.expected("a number or a parameter"))
            }
            Kind::Punct(_) => Err(Diagnostic::new(
                VLG0002,
                "only `+ - * /`, numbers and parameters are supported in a parameter or range expression",
            )
            .at(t.span().loc(self.file))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use craft_api::diag::{Code, Diagnostic, Severity};

    use super::*;
    use crate::codes::{VLG0001, VLG0002, VLG0003, VLG0004, VLG0005, VLG0006, VLG0007};
    use crate::model::{Bit, Conns, DeclKind, Expr, Module, Sel};
    use Bit::{One, X, Z, Zero};

    /// [`read`], checked to give what one parser gives, with the parts parsed last first.
    fn read<'a>(src: &'a [u8], file: &str) -> ReadResult<Netlist<'a>> {
        let parts = read_in(src, file, &|n, f| (0..n).rev().for_each(f));
        let whole = read_with(src, file, None);
        assert_eq!(format!("{parts:?}"), format!("{whole:?}"));
        parts
    }

    fn ok(src: &str) -> (Netlist<'_>, Vec<Diagnostic>) {
        read(src.as_bytes(), "t.v").unwrap_or_else(|d| panic!("{d:?}"))
    }

    fn module(src: &str) -> Module<'_> {
        ok(src).0.modules.remove(0)
    }

    fn fail(src: &str) -> Diagnostic {
        let mut d = read(src.as_bytes(), "t.v").expect_err("must fail");
        assert_eq!(d.len(), 1, "{d:?}");
        let d = d.remove(0);
        for loc in &d.locations {
            craft_format::span::assert_location_in_bounds(loc, "t.v", src.len());
        }
        d
    }

    fn fail_code(src: &str) -> Code {
        fail(src).code().clone()
    }

    fn text<'a>(src: &'a str, d: &Diagnostic) -> &'a str {
        match &d.locations[0] {
            craft_api::diag::Location::Span { start, end, .. } => {
                &src[craft_api::diag::text_index(*start)..craft_api::diag::text_index(*end)]
            }
            craft_api::diag::Location::Object { .. } => panic!("object location"),
        }
    }

    /// The `Debug` text of a part of `m` with every name written as its text and every other
    /// span cleared, so two netlists can be compared by content.
    fn show(module: &Module<'_>, part: &(impl std::fmt::Debug + ?Sized)) -> String {
        const HEAD: &str = "Name { span: Span { start: ";
        let s = format!("{part:?}");
        let mut out = String::new();
        let mut rest = s.as_str();
        while let Some(i) = rest.find(HEAD) {
            out.push_str(&rest[..i]);
            rest = &rest[i + HEAD.len()..];
            let (start, r) = rest.split_once(", end: ").unwrap();
            let (end, r) = r.split_once(" } }").unwrap();
            let n = Name {
                span: Span {
                    start: start.parse().unwrap(),
                    end: end.parse().unwrap(),
                },
            };
            write!(out, "{:?}", module.text(n)).unwrap();
            rest = r;
        }
        out.push_str(rest);
        strip(&out)
    }

    /// Clears every span so two netlists can be compared by content.
    fn strip(s: &str) -> String {
        let re = |c: char| c.is_ascii_digit();
        let mut out = String::new();
        let mut rest = s;
        while let Some(i) = rest.find("start: ") {
            out.push_str(&rest[..i]);
            rest = &rest[i + 7..];
            rest = rest.trim_start_matches(re);
            let j = rest.find("end: ").unwrap();
            rest = &rest[j + 5..];
            rest = rest.trim_start_matches(re);
        }
        out.push_str(rest);
        out
    }

    #[test]
    fn reads_non_ansi_and_ansi() {
        let a = "module m (a, b, y);\n input [3:0] a;\n input b;\n output y;\n wire [3:0] n;\n \
                 buf_cell u1 (.A(a[0]), .Y(n[0]));\n assign y = b;\nendmodule\n";
        let b = "module m (input [3:0] a, input b, output y);\n wire [3:0] n;\n \
                 buf_cell u1 (.A(a[0]), .Y(n[0]));\n assign y = b;\nendmodule\n";
        let (ma, mb) = (module(a), module(b));
        assert_eq!(ma.ports.len(), 3);
        assert_eq!(
            ma.ports.iter().map(|p| p.text(ma.src)).collect::<Vec<_>>(),
            ["a", "b", "y"]
        );
        // Non-ANSI splits the ports into three declarations, ANSI gives the same ones.
        assert_eq!(ma.decls.len(), 4);
        assert_eq!(mb.decls.len(), 4);
        assert_eq!(show(&ma, &ma.decls[..3]), show(&mb, &mb.decls[..3]));
        assert_eq!(show(&ma, &ma.insts), show(&mb, &mb.insts));
        assert_eq!(show(&ma, &ma.assigns), show(&mb, &mb.assigns));
        assert_eq!(ma.decls[0].kind, DeclKind::Input);
        assert_eq!(ma.decls[0].range, Some((3, 0)));
        assert_eq!(ma.decls[2].kind, DeclKind::Output);
    }

    #[test]
    fn ansi_direction_carries_over() {
        let m = module("module m (input a, b, output [1:0] y, z); endmodule");
        assert_eq!(m.decls.len(), 2);
        assert_eq!(m.decls[0].names.len(), 2);
        assert_eq!(m.decls[1].kind, DeclKind::Output);
        assert_eq!(m.decls[1].names.len(), 2);
        assert_eq!(m.decls[1].range, Some((1, 0)));
    }

    #[test]
    fn escaped_identifier_is_unescaped() {
        let m = module("module m (\\a[0] , \\cpu3 ); input \\a[0] ; output \\cpu3 ; endmodule");
        assert_eq!(m.text(m.ports[0]), "a[0]");
        assert_eq!(m.text(m.ports[1]), "cpu3");
        let m = module("module m; c u (.A(\\a[0] ), .B(\\cpu3 [2])); endmodule");
        let Conns::Named(c) = &m.insts[0].conns else {
            panic!()
        };
        let Some(Expr::Ref { name, sel }) = &c[0].1 else {
            panic!()
        };
        assert_eq!((m.text(*name), *sel), ("a[0]", None));
        let Some(Expr::Ref { name, sel }) = &c[1].1 else {
            panic!()
        };
        assert_eq!((m.text(*name), *sel), ("cpu3", Some(Sel::Bit(2))));
    }

    #[test]
    fn sized_constants() {
        let m = module(
            "module m; c u (.A(4'b10xz), .B(8'hA_5), .C(2'd3), .D(6'o7), .E(3'bz), .F(4'b1)); \
             endmodule",
        );
        let Conns::Named(c) = &m.insts[0].conns else {
            panic!()
        };
        let bits = |i: usize| match &c[i].1 {
            Some(Expr::Const(b)) => b.value.clone(),
            e => panic!("{e:?}"),
        };
        assert_eq!(bits(0), [One, Zero, X, Z]);
        assert_eq!(bits(1), [One, Zero, One, Zero, Zero, One, Zero, One]);
        assert_eq!(bits(2), [One, One]);
        assert_eq!(bits(3), [Zero, Zero, Zero, One, One, One]);
        assert_eq!(bits(4), [Z, Z, Z]);
        assert_eq!(bits(5), [Zero, Zero, Zero, One]);
        let src = "module m; c u (.A(1'b2)); endmodule";
        let d = fail(src);
        assert_eq!(d.code(), VLG0005);
        assert_eq!(text(src, &d), "'b2");
        assert_eq!(fail_code("module m; c u (.A(0'b1)); endmodule"), VLG0005);
    }

    #[test]
    fn parameter_in_range() {
        let m = module("module m; parameter W = 4; input [W-1:0] a; endmodule");
        assert_eq!(m.decls[0].range, Some((3, 0)));
        let m = module("module m; localparam A = 2 * (3 + 1), B = -A / 2; wire [A:B] x; endmodule");
        assert_eq!(m.decls[0].range, Some((8, -4)));
    }

    #[test]
    fn ignored_constructs_fold() {
        let src = "`timescale 1ns/1ps\n`timescale 1ns/1ns\n(* keep *) module m (a);\n \
                   input a;\n specify (a => a) = 1; endspecify\n wire signed w;\n \
                   assign #1 w = a;\nendmodule";
        let (_, diags) = ok(src);
        assert!(
            diags
                .iter()
                .all(|d| d.code() == VLG0003 && d.severity() == Severity::Note)
        );
        let by = |name: &str| {
            diags
                .iter()
                .find(|d| d.payload["construct"] == name)
                .unwrap_or_else(|| panic!("no note for {name}: {diags:?}"))
        };
        assert_eq!(by("`timescale").payload["count"], 2);
        assert_eq!(by("attribute_instance").payload["count"], 1);
        assert_eq!(by("specify").payload["count"], 1);
        assert_eq!(by("signed").payload["count"], 1);
        assert_eq!(by("delay_control").payload["count"], 1);
    }

    #[test]
    fn a_upf_attribute_in_the_netlist_is_refused() {
        let src = "module m (a);\n input a;\n (* keep, UPF_is_isolation = \"a,b\" *)\n \
                   sky130_x u1 (.A(a));\nendmodule";
        let e = read(src.as_bytes(), "t.v").expect_err("must fail");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].code(), VLG0007);
        assert_eq!(
            e[0].message,
            "attribute `UPF_is_isolation` on `sky130_x u1` is power intent; a netlist \
             cannot carry it, put it in a UPF file"
        );
        let e = read(b"(* UPF_x *) module m; endmodule", "t.v")
            .err()
            .unwrap();
        assert!(e[0].message.contains("on `module m`"), "{}", e[0].message);
        // A UPF-like name that is inside a value or lacks the prefix is not refused.
        assert!(
            read(
                b"(* a = \"UPF_x\", upf_y, XUPF_z *) module m; endmodule",
                "t.v"
            )
            .is_ok()
        );
    }

    #[test]
    fn a_upf_attribute_on_a_directive_line_is_refused() {
        let src = "`timescale 1ns/1ps (* UPF_is_isolation = 1 *)\nmodule m; endmodule";
        let e = read(src.as_bytes(), "t.v").expect_err("must fail");
        assert_eq!(e.len(), 1, "{e:?}");
        assert_eq!(e[0].code(), VLG0007);
        assert!(
            e[0].message.starts_with("attribute `UPF_is_isolation` on "),
            "{}",
            e[0].message
        );
        // In a `//` comment at the end of the line it is not an attribute.
        assert!(
            read(
                b"`timescale 1ns/1ps // (* UPF_x *)\nmodule m; endmodule",
                "t.v"
            )
            .is_ok()
        );
    }

    #[test]
    fn other_attributes_are_still_ignored() {
        let src = "(* keep, full_case = 1 *) module m (a);\n input a;\n \
                   (* src = \"x.v:1\" *) wire w;\nendmodule";
        let (_, diags) = ok(src);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].code(), VLG0003);
        assert_eq!(diags[0].payload["construct"], "attribute_instance");
        assert_eq!(diags[0].payload["count"], 2);
    }

    #[test]
    fn errors_have_spans() {
        for (src, want) in [
            ("module m; always @(a) b = a; endmodule", "always"),
            ("`include \"x.v\"\nmodule m; endmodule", "`include"),
            ("module m; c #(.W(2)) u (); endmodule", "#"),
            ("module m; c u (.*); endmodule", ".*"),
            ("module m; c u (.a); endmodule", ".a"),
            ("module m; reg r; endmodule", "reg"),
            ("module m; and g (y, a, b); endmodule", "and"),
            ("module m; c u (.A(a[1+:2])); endmodule", "+:"),
            ("module m; c u (.A(x.y)); endmodule", ".y"),
            ("module m; c u (.A(5)); endmodule", "5"),
            ("module m; c u (.A('0)); endmodule", "'0"),
            ("module m; c u (.A(1.5)); endmodule", "1.5"),
            ("module m; c u (.A(\"s\")); endmodule", "\"s\""),
            ("module m; c u[1:0] (); endmodule", "[1:0]"),
            ("module m; wand w; endmodule", "wand"),
            ("module m; assign y = ~a; endmodule", "~"),
        ] {
            let d = fail(src);
            assert_eq!(d.code(), VLG0002, "{src}: {d:?}");
            assert_eq!(text(src, &d), want, "{src}");
        }
        let src = "module m; assign y = `FOO; endmodule";
        let d = fail(src);
        assert_eq!(d.code(), VLG0004);
        assert_eq!(text(src, &d), "`FOO");
    }

    #[test]
    fn default_nettype_none_recorded() {
        let n = ok(
            "module a; endmodule\n`default_nettype none\nmodule b; endmodule\n\
                    `default_nettype wire\nmodule c; endmodule\n`default_nettype none\n\
                    `resetall\nmodule d; endmodule",
        )
        .0;
        let flags: Vec<_> = n.modules.iter().map(|m| m.nettype_none).collect();
        assert_eq!(flags, [false, true, false, false]);
        assert_eq!(
            fail_code("`default_nettype tri\nmodule m; endmodule"),
            VLG0002
        );
    }

    #[test]
    fn expressions() {
        let m = module(
            "module m (input [7:0] a); wire [3:0] n; \
             c u (.A({a[3:0], 2'b01, n}), .B({4{1'b0}}), .C(), .D(a[7])); \
             d v (a, , n); \
             assign {n[0], n[1]} = {a[1], a[0]}; endmodule",
        );
        let Conns::Named(c) = &m.insts[0].conns else {
            panic!()
        };
        assert_eq!(c[2].1, None);
        let Some(Expr::Concat(parts)) = &c[0].1 else {
            panic!()
        };
        assert_eq!(parts.len(), 3);
        assert!(matches!(
            &parts[0],
            Expr::Ref {
                sel: Some(Sel::Part(3, 0)),
                ..
            }
        ));
        assert!(matches!(&c[1].1, Some(Expr::Repl(4, p)) if p.len() == 1));
        let Conns::Ordered(o) = &m.insts[1].conns else {
            panic!()
        };
        assert_eq!(o.len(), 3);
        assert!(o[1].is_none());
        assert_eq!(m.assigns.len(), 1);
    }

    #[test]
    fn net_declaration_assignment_is_an_assign() {
        let m = module("module m (input a); wire w = a, x; endmodule");
        assert_eq!(m.decls[1].names.len(), 2);
        assert_eq!(m.assigns.len(), 1);
        assert!(matches!(&m.assigns[0].lhs, Expr::Ref { name, .. } if m.text(*name) == "w"));
    }

    #[test]
    fn syntax_errors() {
        for src in [
            "module m;",
            "module m (a; endmodule",
            "module m; wire ; endmodule",
            "module m; /* endmodule",
            "wire x;",
            "module m; c u (.A(a) endmodule",
        ] {
            assert_eq!(fail_code(src), VLG0001, "{src}");
        }
    }

    #[test]
    fn hostile_reader_inputs() {
        let deep = format!("module m; c u (.A({})); endmodule", "{".repeat(10_000));
        assert_eq!(fail_code(&deep), VLG0006);
        let parens = format!("module m; wire [{}1:0] w; endmodule", "(".repeat(10_000));
        assert_eq!(fail_code(&parens), VLG0006);
        let minus = format!("module m; wire [{}1:0] w; endmodule", "-".repeat(10_000));
        assert_eq!(fail_code(&minus), VLG0006);
        assert_eq!(
            fail_code("module m; c u (.A({1048577{1'b0}})); endmodule"),
            VLG0006
        );
        assert_eq!(
            fail_code("module m; c u (.A({1024{ {1024{ {1024{1'b0}} }} }})); endmodule"),
            VLG0006
        );
        assert_eq!(
            fail_code("module m; input [2147483648:0] a; endmodule"),
            VLG0005
        );
        assert_eq!(
            fail_code("module m; input [2147483647:0] a; endmodule"),
            VLG0006
        );
        assert_eq!(fail_code("module m; input [1/0:0] a; endmodule"), VLG0005);
        assert_eq!(
            fail_code("module m; input [9223372036854775807*2:0] a; endmodule"),
            VLG0005
        );
        assert_eq!(
            fail_code("module m; c u (.A(1048577'b1)); endmodule"),
            VLG0006
        );
        assert_eq!(
            fail_code("module m; c u (.A(8'd340282366920938463463374607431768211456)); endmodule"),
            VLG0005
        );
        assert_eq!(
            fail_code("module m; c u (.A({0{1'b0}})); endmodule"),
            VLG0005
        );
        assert_eq!(
            fail_code("module m; c u (.A(a[2147483648])); endmodule"),
            VLG0005
        );
    }

    #[test]
    fn invalid_utf8_in_an_escaped_identifier() {
        let src = b"module m; wire \\\xff\xfe ; endmodule";
        let mut d = read(src, "t.v").expect_err("must fail");
        let d = d.remove(0);
        assert_eq!(d.code(), VLG0001);
        craft_format::span::assert_location_in_bounds(&d.locations[0], "t.v", src.len());
    }

    #[test]
    fn a_token_is_twenty_four_bytes() {
        assert_eq!(std::mem::size_of::<Tok>(), 24);
    }

    #[test]
    fn a_scan_error_anywhere_comes_before_a_parse_error() {
        // The parse error is in the first module, the scan error in the last.
        let src = "module a (; endmodule\nmodule b; endmodule\nmodule c; \"x";
        let d = fail(src);
        assert_eq!(d.code(), VLG0001);
        assert_eq!(d.message, "string is not closed");
        assert_eq!(text(src, &d), "\"x");
    }

    #[test]
    fn skips_reach_past_endmodule_and_the_held_tokens() {
        // A `specify` block holds `endmodule` and more than a batch of tokens: it is skipped
        // whole, and the module ends at the `endmodule` after `endspecify`.
        let filler = "x ".repeat(3 * BATCH);
        let src = format!(
            "module a; specify {filler} endmodule module b; endspecify wire w; endmodule\n\
             module c; endmodule"
        );
        let (n, _) = ok(&src);
        let names: Vec<&str> = n.modules.iter().map(|m| m.text(m.name)).collect();
        assert_eq!(names, ["a", "c"]);
        assert_eq!(n.modules[0].text(n.modules[0].decls[0].names[0]), "w");
        // So does a delay in parentheses.
        let src = format!("module a; assign #({filler} endmodule (1)) y = b; endmodule");
        let (n, _) = ok(&src);
        assert_eq!(n.modules[0].assigns.len(), 1);
        // The span of an instance array ends at the first `]`, past the held tokens.
        let src = format!("module a; c u [{filler} endmodule module b; ] (); endmodule");
        let d = fail(&src);
        assert_eq!(d.code(), VLG0002);
        let t = text(&src, &d);
        assert!(t.starts_with("[x x ") && t.ends_with("module b; ]"), "{t}");
    }

    #[test]
    fn modules_longer_than_a_batch_read_whole() {
        let mut insts = String::new();
        for i in 0..2 * BATCH {
            writeln!(insts, "c u{i} (.A(n{i}), .Y(n{}));", i + 1).unwrap();
        }
        let src = format!("module a; {insts} endmodule module b; c u (.A(x)); endmodule");
        let (n, _) = ok(&src);
        assert_eq!(n.modules[0].insts.len(), 2 * BATCH);
        let m = &n.modules[0];
        let last = &m.insts[2 * BATCH - 1];
        assert_eq!(m.text(last.name), format!("u{}", 2 * BATCH - 1));
        assert_eq!(n.modules[1].insts.len(), 1);
    }

    #[test]
    fn a_megabyte_of_ports_is_bounded() {
        let list = "a,".repeat(512 * 1024);
        let src = format!("module m ({list}a); endmodule");
        let (n, diags) = ok(&src);
        assert_eq!(n.modules[0].ports.len(), 512 * 1024 + 1);
        assert_eq!(diags.len(), 0);
        let src = format!("module m; c u ({list}a); endmodule");
        let (n, diags) = ok(&src);
        assert!(
            matches!(&n.modules[0].insts[0].conns, Conns::Ordered(c) if c.len() == 512 * 1024 + 1)
        );
        assert_eq!(diags.len(), 0);
        // An unclosed list is one error, not one per token.
        let src = format!("module m; c u ({list}");
        assert_eq!(fail_code(&src), VLG0001);
    }

    #[test]
    fn invalid_utf8_after_a_timescale_is_ignored() {
        let src = b"`timescale 1ns\xff/1ps\nmodule m; endmodule";
        let (n, diags) = read(src, "t.v").expect("reads");
        assert_eq!(n.modules.len(), 1);
        assert_eq!(diags.len(), 1);
    }

    #[test]
    fn modules_read_in_parts_are_those_of_one_read() {
        let one = "(* keep *) module a (x); input x; wire signed w; specify endspecify \
                   endmodule\n";
        let two = "module b; c u (.A(4'd1)); assign #1 n = 1'b0; endmodule\n(* keep *)\n";
        let src = format!("{one}{two}module c; b u (); a v (.x(1'b1)); endmodule\n");
        let (nl, diags) = ok(&src);
        let names: Vec<&str> = nl.modules.iter().map(|m| m.text(m.name)).collect();
        assert_eq!(names, ["a", "b", "c"]);
        let keep = diags
            .iter()
            .find(|d| d.payload["construct"] == "attribute_instance")
            .unwrap();
        assert_eq!(keep.payload["count"], 2);
        let delay = diags
            .iter()
            .find(|d| d.payload["construct"] == "delay_control")
            .unwrap();
        assert_eq!(text(&src, delay), "#1");
        // An error in a later part is the error of one read.
        let bad = format!("{one}module b; c u (.A(4'q1)); endmodule\nmodule c; endmodule");
        fail(&bad);
        // Constants that fit each part but not the whole read.
        let big: Vec<String> = (0..150).map(|i| format!(".P{i}(1048576'd0)")).collect();
        let m = |n: &str| format!("module {n}; c u ({}); endmodule\n", big.join(", "));
        assert_eq!(fail_code(&format!("{}{}", m("a"), m("b"))), VLG0006);
    }

    #[test]
    fn many_large_constants_are_bounded() {
        let one = "module m; c u (.A(1048576'd0)); endmodule";
        ok(one);
        let conns: Vec<String> = (0..300).map(|i| format!(".P{i}(1048576'd0)")).collect();
        let src = format!("module m; c u ({}); endmodule", conns.join(", "));
        assert_eq!(fail_code(&src), VLG0006);
    }

    #[test]
    fn the_parts_of_a_text_share_the_budget_of_its_constants() {
        let src = (0..40)
            .map(|i| format!("module m{i}; c u (.A(1048576'd0)); endmodule\n"))
            .collect::<Vec<_>>()
            .concat();
        let outline = outline(src.as_bytes(), "t.v").unwrap();
        assert_eq!(outline.parts(), 40);
        // The budget is one constant of this size and some bits: the parts after the first are
        // not read, and nothing holds their constants.
        let consts = ConstBits::default();
        let read: Vec<bool> = (0..40)
            .map(|i| read_part(src.as_bytes(), "t.v", &outline, i, &consts).is_some())
            .collect();
        assert_eq!(read.iter().filter(|r| **r).count(), 1);
        assert!(read[0]);
        assert_eq!(fail_code(&src), VLG0006);
    }

    #[test]
    fn truncating_a_non_zero_digit_is_an_error() {
        for src in [
            "module m; c u (.A(4'hFF)); endmodule",
            "module m; c u (.A(8'd256)); endmodule",
            "module m; c u (.A(2'b100)); endmodule",
            "module m; c u (.A(3'o17)); endmodule",
            "module m; c u (.A(2'bx011)); endmodule",
            "module m; c u (.A(2'b0x11)); endmodule",
        ] {
            assert_eq!(fail_code(src), VLG0005, "{src}");
        }
        ok("module m; c u (.A(4'h0F), .B(8'd255), .C(2'b001)); endmodule");
    }

    #[test]
    fn cutting_x_and_z_digits_is_allowed() {
        let m = module("module m; c u (.A(1'hx), .B(2'bx11), .C(1'hz)); endmodule");
        let Conns::Named(c) = &m.insts[0].conns else {
            panic!()
        };
        let bits = |i: usize| match c[i].1.as_ref().unwrap() {
            Expr::Const(b) => b.value.clone(),
            _ => panic!(),
        };
        assert_eq!(bits(0), [Bit::X]);
        assert_eq!(bits(1), [Bit::One, Bit::One]);
        assert_eq!(bits(2), [Bit::Z]);
    }

    #[test]
    fn the_reserved_bit_value_is_an_error() {
        for src in [
            "module m; wire [-2147483648:0] w; endmodule",
            "module m; wire [0:-2147483648] w; endmodule",
            "module m; wire [3:0] w; c u (.A(w[-2147483648])); endmodule",
        ] {
            assert_eq!(fail_code(src), VLG0005, "{src}");
        }
    }

    #[test]
    fn scanner_rules_reach_the_reader() {
        ok("\u{feff}module m; endmodule");
        let src = "`define X \"unterminated\nmodule m; endmodule";
        let d = fail(src);
        assert_eq!(d.code(), VLG0002);
        assert_eq!(text(src, &d), "`define");
        ok("(* a = \"*)\" *) module m; endmodule");
    }

    #[test]
    fn named_unsupported_forms() {
        for (src, want) in [
            ("module m; wire #1 w; endmodule", "#"),
            (
                "module m; assign (strong0, weak1) a = b; endmodule",
                "strong0",
            ),
            (
                "module m; wire (supply0, strong1) w = a; endmodule",
                "supply0",
            ),
            ("module m; endmodule : m", ": m"),
        ] {
            let d = fail(src);
            assert_eq!(d.code(), VLG0002, "{src}");
            assert_eq!(text(src, &d), want, "{src}");
        }
        let m = module(
            "module m; parameter integer W = 4; localparam integer V = W; wire [V:0] a; endmodule",
        );
        assert_eq!(m.decls[0].range, Some((4, 0)));
        assert_eq!(fail_code("module m; integer i; endmodule"), VLG0002);
    }
}
