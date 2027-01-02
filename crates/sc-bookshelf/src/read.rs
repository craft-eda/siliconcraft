//! The Bookshelf readers: one function per file kind, and [`read`] for a whole design.
//!
//! Every reader works on a line scanner. A line is a list of words and colons. Errors of a line
//! are reported and the read goes on with the next line, up to 100 errors. Counts such as
//! `NumNodes` are only compared with what the file lists; they never size an allocation.

use craft_api::diag::{Code, Diagnostic};

use crate::codes::{BKS0001, BKS0002, BKS0003, BKS0004, BKS0005, BKS0006, BKS0007, BKS0118};
use crate::constructs;
use crate::model::{
    Aux, Bookshelf, BsOrient, FileKind, Fixed, Net, NetPin, Node, NodeKind, PinDir, Place, SclRow,
};
use crate::scan::{Kind, Scanner, Tok};
use craft_format::coverage::{Tally, lookup};
use craft_format::{ReadResult, Span, Spanned, check_len};
use craft_text::num;

/// The most errors a reader collects before it stops.
const MAX_ERRORS: usize = 100;
/// The most tokens on one line.
const MAX_LINE_TOKENS: usize = 4096;
/// The most characters of an input name that a message repeats.
const MAX_NAME: usize = 64;

/// The inputs of [`read`]: each file with the name that diagnostics use.
#[derive(Clone, Copy, Debug)]
pub struct Files<'a> {
    /// The `.nodes` file.
    pub nodes: (&'a [u8], &'a str),
    /// The `.nets` file.
    pub nets: (&'a [u8], &'a str),
    /// The `.pl` file.
    pub pl: (&'a [u8], &'a str),
    /// The `.scl` file.
    pub scl: (&'a [u8], &'a str),
    /// The `.wts` file, if the design has one.
    pub wts: Option<(&'a [u8], &'a str)>,
}

fn clip(s: &str) -> String {
    s.chars().take(MAX_NAME).collect()
}

/// The state of one read.
struct Rd<'a> {
    file: &'a str,
    scan: Scanner<'a>,
    toks: Vec<Tok>,
    diags: Vec<Diagnostic>,
    errors: usize,
    tally: Tally,
    /// The file kind, which is the context of the construct table.
    ctx: &'static str,
}

type Step<T> = Result<T, Diagnostic>;

impl<'a> Rd<'a> {
    fn new(src: &'a [u8], file: &'a str, ctx: &'static str) -> Self {
        Self {
            file,
            scan: Scanner::new(src, file),
            toks: Vec::new(),
            diags: Vec::new(),
            errors: 0,
            tally: Tally::new(),
            ctx,
        }
    }

    fn fail(&self, code: Code, why: impl Into<String>, span: Span) -> Diagnostic {
        Diagnostic::new(code, why).at(span.loc(self.file))
    }

    fn warn(&mut self, code: Code, why: impl Into<String>, span: Span) {
        self.diags
            .push(Diagnostic::new(code, why).at(span.loc(self.file)));
    }

    /// Records an error of one line. Fails when there are too many.
    fn report(&mut self, d: Diagnostic) -> Step<()> {
        self.diags.push(d);
        self.errors += 1;
        if self.errors < MAX_ERRORS {
            return Ok(());
        }
        Err(Diagnostic::new(
            BKS0118,
            format!(
                "`{}` has more than {MAX_ERRORS} errors, giving up",
                self.file
            ),
        ))
    }

    /// Reads the tokens of the next non-empty line into `self.toks`. False at the end.
    fn line(&mut self) -> Step<bool> {
        self.toks.clear();
        loop {
            let Some(t) = self.scan.next_tok()? else {
                return Ok(!self.toks.is_empty());
            };
            if t.kind == Kind::Eol {
                if self.toks.is_empty() {
                    continue;
                }
                return Ok(true);
            }
            if self.toks.len() == MAX_LINE_TOKENS {
                return Err(self.fail(
                    BKS0001,
                    format!("more than {MAX_LINE_TOKENS} fields on a line"),
                    t.span(),
                ));
            }
            self.toks.push(t);
        }
    }

    /// Runs `f` on every line. A line error is reported; a fatal error stops the read.
    fn each_line(&mut self, mut f: impl FnMut(&mut Self, &[Tok]) -> Step<()>) -> Step<()> {
        while self.line()? {
            let toks = std::mem::take(&mut self.toks);
            let r = f(self, &toks);
            self.toks = toks;
            if let Err(d) = r {
                self.report(d)?;
            }
        }
        Ok(())
    }

    fn text(&self, t: Tok) -> Step<&'a str> {
        std::str::from_utf8(self.scan.bytes(t))
            .map_err(|_| self.fail(BKS0001, "the text is not valid UTF-8", t.span()))
    }

    fn is(&self, t: Tok, word: &str) -> bool {
        t.kind == Kind::Word && self.scan.bytes(t).eq_ignore_ascii_case(word.as_bytes())
    }

    fn name(&self, t: Tok) -> Step<Spanned<String>> {
        if t.kind != Kind::Word {
            return Err(self.fail(BKS0001, "a name is missing", t.span()));
        }
        Ok(Spanned {
            value: self.text(t)?.to_owned(),
            span: t.span(),
        })
    }

    fn colon(&self, t: Option<&Tok>, after: Span) -> Step<()> {
        match t {
            Some(t) if t.kind == Kind::Colon => Ok(()),
            Some(t) => Err(self.fail(BKS0001, "a `:` is missing", t.span())),
            None => Err(self.fail(BKS0001, "a `:` is missing at the end of the line", after)),
        }
    }

    /// A finite number.
    fn num(&self, t: Tok, what: &str) -> Step<f64> {
        let bad = || self.fail(BKS0005, format!("{what} is not a finite number"), t.span());
        if t.kind != Kind::Word {
            return Err(bad());
        }
        num::parse_f64(self.text(t)?).ok_or_else(bad)
    }

    /// A finite number that is not negative.
    fn size(&self, t: Tok, what: &str) -> Step<f64> {
        let v = self.num(t, what)?;
        if v < 0.0 {
            return Err(self.fail(BKS0005, format!("{what} is negative"), t.span()));
        }
        Ok(v)
    }

    /// A finite number above zero.
    fn positive(&self, t: Tok, what: &str) -> Step<f64> {
        let v = self.num(t, what)?;
        if v <= 0.0 {
            return Err(self.fail(BKS0005, format!("{what} is not above zero"), t.span()));
        }
        Ok(v)
    }

    /// A count: a non-negative integer.
    fn count(&self, t: Tok, what: &str) -> Step<u64> {
        let bad = || {
            self.fail(
                BKS0005,
                format!("{what} is not a non-negative integer"),
                t.span(),
            )
        };
        if t.kind != Kind::Word {
            return Err(bad());
        }
        let s = self.text(t)?;
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        s.parse().map_err(|_| bad())
    }

    /// Checks the header line: `UCLA <kind> <version>` or `<kind> <version>`.
    fn header(&mut self, kind: &str) -> Step<()> {
        if !self.line()? {
            return Err(self.fail(
                BKS0001,
                format!("the `{kind}` header is missing"),
                Span::from_range(0, 0),
            ));
        }
        let t = &self.toks;
        let rest = if self.is(t[0], "UCLA") {
            &t[1..]
        } else {
            &t[..]
        };
        let span = Span {
            start: t[0].span().start,
            end: t[t.len() - 1].span().end,
        };
        let ok = rest.len() == 2
            && self.is(rest[0], kind)
            && rest[1].kind == Kind::Word
            && self
                .text(rest[1])
                .is_ok_and(|v| num::is_lexeme(v.as_bytes()));
        if ok {
            return Ok(());
        }
        Err(self.fail(
            BKS0001,
            format!("expected the header `UCLA {kind} 1.0`"),
            span,
        ))
    }

    /// Reads `key : value` groups of a line. A key in `known` yields `(index, value, span)`;
    /// any other key is an unknown keyword and its value is skipped.
    fn groups(&mut self, toks: &[Tok], known: &[&str]) -> Step<Vec<(usize, u64, Span)>> {
        let mut out = Vec::new();
        for g in toks.chunks(3) {
            self.colon(g.get(1), g[0].span())?;
            let Some(&v) = g.get(2) else {
                return Err(self.fail(BKS0001, "a value is missing", g[1].span()));
            };
            let key = self.text(g[0])?;
            if let Some(i) = known.iter().position(|k| key.eq_ignore_ascii_case(k)) {
                out.push((i, self.count(v, known[i])?, v.span()));
            } else {
                self.unknown(key, g[0].span());
            }
        }
        Ok(out)
    }

    fn unknown(&mut self, key: &str, span: Span) {
        let key = clip(key);
        self.tally.unknown(BKS0004, self.ctx, &key, span);
    }

    fn ignored(&mut self, name: &str, span: Span) {
        let note = lookup(constructs::CONSTRUCTS, self.ctx, name).map_or("", |c| c.note);
        self.tally.ignored(BKS0003, self.ctx, name, span, note);
    }

    /// Warns when a declared count differs from what the file lists.
    fn compare(&mut self, what: &str, declared: Option<(u64, Span)>, listed: u64) {
        if let Some((n, span)) = declared
            && n != listed
        {
            self.warn(
                BKS0006,
                format!("{what} declares {n} but the file lists {listed}"),
                span,
            );
        }
    }
}

/// The span from the first to the last token of a line.
fn line_span(t: &[Tok]) -> Span {
    Span {
        start: t[0].span().start,
        end: t[t.len() - 1].span().end,
    }
}

/// Runs `body` on a fresh read of `src`. The diagnostics are the errors, warnings and folded
/// notes; the read failed if any is an error.
fn run(
    src: &[u8],
    file: &str,
    ctx: &'static str,
    body: impl FnOnce(&mut Rd<'_>) -> Step<()>,
) -> Result<Vec<Diagnostic>, Vec<Diagnostic>> {
    check_len(src, file).map_err(|d| vec![d])?;
    let mut rd = Rd::new(src, file, ctx);
    if let Err(d) = body(&mut rd) {
        rd.diags.push(d);
        rd.errors += 1;
    }
    let mut diags = rd.diags;
    diags.extend(rd.tally.finish(file));
    if rd.errors > 0 { Err(diags) } else { Ok(diags) }
}

/// Reads an `.aux` file.
///
/// # Errors
///
/// Returns the diagnostics when the input has at least one error.
pub fn read_aux(src: &[u8], file: &str) -> ReadResult<Aux> {
    let mut files: Vec<(FileKind, Spanned<String>)> = Vec::new();
    let mut entries = 0_u32;
    let diags = run(src, file, "aux", |rd| {
        rd.each_line(|rd, t| {
            entries += 1;
            if entries > 1 {
                return Err(rd.fail(BKS0001, "the .aux file has one entry", line_span(t)));
            }
            if t.len() < 3 || t[1].kind != Kind::Colon {
                return Err(rd.fail(BKS0001, "expected `<design> : <file> ...`", line_span(t)));
            }
            let key = rd.text(t[0])?;
            if !key.eq_ignore_ascii_case("RowBasedPlacement") {
                rd.ignored("aux_key", t[0].span());
            }
            for &f in &t[2..] {
                let name = rd.name(f)?;
                let ext = name.value.rsplit_once('.').map_or("", |(_, e)| e);
                let kind = match ext.to_ascii_lowercase().as_str() {
                    "nodes" => FileKind::Nodes,
                    "nets" => FileKind::Nets,
                    "wts" => FileKind::Wts,
                    "pl" => FileKind::Pl,
                    "scl" => FileKind::Scl,
                    "shapes" => FileKind::Shapes,
                    "route" => FileKind::Route,
                    "aux" => {
                        rd.ignored("aux", f.span());
                        continue;
                    }
                    _ => {
                        rd.unknown(&name.value, f.span());
                        continue;
                    }
                };
                if kind == FileKind::Shapes {
                    let d = rd.fail(
                        BKS0002,
                        "`.shapes` is not supported: non-rectangular nodes need obstruction \
                         shapes that the synthetic library does not make",
                        f.span(),
                    );
                    rd.report(d)?;
                    continue;
                }
                if files.iter().any(|(k, _)| *k == kind) {
                    let d = rd.fail(
                        BKS0007,
                        format!("the .aux file lists a `.{ext}` file twice"),
                        f.span(),
                    );
                    rd.report(d)?;
                    continue;
                }
                if kind == FileKind::Route {
                    rd.ignored(".route", f.span());
                }
                files.push((kind, name));
            }
            Ok(())
        })
    })?;
    Ok((Aux { files }, diags))
}

/// Reads a `.nodes` file.
///
/// # Errors
///
/// Returns the diagnostics when the input has at least one error.
pub fn read_nodes(src: &[u8], file: &str) -> ReadResult<Vec<Node>> {
    let mut nodes = Vec::new();
    let diags = run(src, file, "nodes", |rd| {
        rd.header("nodes")?;
        let (mut declared_nodes, mut declared_terms) = (None, None);
        let (mut lines, mut terms) = (0_u64, 0_u64);
        rd.each_line(|rd, t| {
            if t.len() > 1 && t[1].kind == Kind::Colon {
                for (i, v, span) in rd.groups(t, &["NumNodes", "NumTerminals"])? {
                    if i == 0 {
                        declared_nodes = Some((v, span));
                    } else {
                        declared_terms = Some((v, span));
                    }
                }
                return Ok(());
            }
            lines += 1;
            terms += u64::from(
                t.get(3)
                    .is_some_and(|&k| rd.is(k, "terminal") || rd.is(k, "terminal_NI")),
            );
            nodes.push(node_line(rd, t)?);
            Ok(())
        })?;
        rd.compare("NumNodes", declared_nodes, lines);
        rd.compare("NumTerminals", declared_terms, terms);
        Ok(())
    })?;
    Ok((nodes, diags))
}

fn node_line(rd: &mut Rd<'_>, t: &[Tok]) -> Step<Node> {
    if !(3..=4).contains(&t.len()) {
        return Err(rd.fail(
            BKS0001,
            "expected `<name> <width> <height> [terminal]`",
            line_span(t),
        ));
    }
    let name = rd.name(t[0])?;
    let size = (rd.size(t[1], "the width")?, rd.size(t[2], "the height")?);
    let mut kind = NodeKind::Movable;
    if let Some(&k) = t.get(3) {
        if rd.is(k, "terminal") {
            kind = NodeKind::Terminal;
        } else if rd.is(k, "terminal_NI") {
            kind = NodeKind::TerminalNi;
        } else {
            let word = rd.text(k)?;
            rd.unknown(word, k.span());
        }
    }
    Ok(Node { name, size, kind })
}

/// A net being read: the net, its declared degree and the pin lines seen.
struct OpenNet {
    net: Net,
    degree: (u64, Span),
    seen: u64,
}

/// Moves the open net to `nets` and compares its degree with its pins.
fn close_net(rd: &mut Rd<'_>, open: &mut Option<OpenNet>, nets: &mut Vec<Net>) {
    if let Some(o) = open.take() {
        rd.compare(
            &format!("NetDegree of `{}`", clip(&o.net.name.value)),
            Some(o.degree),
            o.seen,
        );
        nets.push(o.net);
    }
}

/// Reads a `.nets` file.
///
/// # Errors
///
/// Returns the diagnostics when the input has at least one error.
pub fn read_nets(src: &[u8], file: &str) -> ReadResult<Vec<Net>> {
    let mut nets = Vec::new();
    let diags = run(src, file, "nets", |rd| {
        rd.header("nets")?;
        let (mut declared_nets, mut declared_pins) = (None, None);
        let (mut net_lines, mut pin_lines) = (0_u64, 0_u64);
        let mut open: Option<OpenNet> = None;
        // After a bad `NetDegree` line the pins of that net are skipped.
        let mut skip = false;
        rd.each_line(|rd, t| {
            if t.len() > 1 && t[1].kind == Kind::Colon {
                if !rd.is(t[0], "NetDegree") {
                    for (i, v, span) in rd.groups(t, &["NumNets", "NumPins"])? {
                        if i == 0 {
                            declared_nets = Some((v, span));
                        } else {
                            declared_pins = Some((v, span));
                        }
                    }
                    return Ok(());
                }
                close_net(rd, &mut open, &mut nets);
                net_lines += 1;
                skip = true;
                if t.len() < 3 {
                    return Err(rd.fail(BKS0001, "the degree is missing", line_span(t)));
                }
                let degree = rd.count(t[2], "the degree")?;
                if t.len() == 3 {
                    return Err(rd.fail(
                        BKS0002,
                        "`NetDegree` without a net name is not supported",
                        line_span(t),
                    ));
                }
                if t.len() > 4 {
                    return Err(rd.fail(
                        BKS0001,
                        "expected `NetDegree : <degree> <name>`",
                        line_span(t),
                    ));
                }
                let name = rd.name(t[3])?;
                skip = false;
                open = Some(OpenNet {
                    net: Net {
                        name,
                        pins: Vec::new(),
                    },
                    degree: (degree, t[2].span()),
                    seen: 0,
                });
                return Ok(());
            }
            pin_lines += 1;
            if skip {
                return Ok(());
            }
            let Some(o) = open.as_mut() else {
                return Err(rd.fail(
                    BKS0001,
                    "a pin line comes before any `NetDegree`",
                    line_span(t),
                ));
            };
            o.seen += 1;
            let pin = pin_line(rd, t)?;
            o.net.pins.push(pin);
            Ok(())
        })?;
        close_net(rd, &mut open, &mut nets);
        rd.compare("NumNets", declared_nets, net_lines);
        rd.compare("NumPins", declared_pins, pin_lines);
        Ok(())
    })?;
    Ok((nets, diags))
}

/// `<node> <I|O|B> [: <dx> <dy> [: <width> <height> [<pin name>]]]`
fn pin_line(rd: &mut Rd<'_>, t: &[Tok]) -> Step<NetPin> {
    let syntax = |rd: &Rd<'_>| {
        rd.fail(
            BKS0001,
            "expected `<node> <I|O|B> [: <dx> <dy>]`",
            line_span(t),
        )
    };
    if t.len() < 2 {
        return Err(syntax(rd));
    }
    let node = rd.name(t[0])?;
    let dir = if rd.is(t[1], "I") {
        PinDir::In
    } else if rd.is(t[1], "O") {
        PinDir::Out
    } else if rd.is(t[1], "B") {
        PinDir::Both
    } else {
        return Err(rd.fail(BKS0005, "the pin direction is not I, O or B", t[1].span()));
    };
    if t.len() == 2 {
        return Ok(NetPin {
            node,
            dir,
            offset: None,
        });
    }
    if t.len() < 5 {
        return Err(syntax(rd));
    }
    rd.colon(t.get(2), t[1].span())?;
    let offset = (rd.num(t[3], "the x offset")?, rd.num(t[4], "the y offset")?);
    if t.len() > 5 {
        rd.colon(t.get(5), t[4].span())?;
        if !(8..=9).contains(&t.len()) {
            return Err(syntax(rd));
        }
        let size = Span {
            start: t[5].span().start,
            end: t[t.len() - 1].span().end,
        };
        rd.num(t[6], "the pin width")?;
        rd.num(t[7], "the pin height")?;
        if let Some(&n) = t.get(8) {
            rd.name(n)?;
        }
        rd.ignored("pin_size", size);
    }
    Ok(NetPin {
        node,
        dir,
        offset: Some(offset),
    })
}

/// Reads a `.pl` file.
///
/// # Errors
///
/// Returns the diagnostics when the input has at least one error.
pub fn read_pl(src: &[u8], file: &str) -> ReadResult<Vec<Place>> {
    let mut places = Vec::new();
    let diags = run(src, file, "pl", |rd| {
        rd.header("pl")?;
        rd.each_line(|rd, t| {
            if t.len() > 1 && t[1].kind == Kind::Colon {
                rd.groups(t, &[])?;
                return Ok(());
            }
            places.push(position_line(rd, t)?);
            Ok(())
        })
    })?;
    Ok((places, diags))
}

/// `<node> <x> <y> : <orient> [<status>]`
fn position_line(rd: &mut Rd<'_>, t: &[Tok]) -> Step<Place> {
    if !(5..=6).contains(&t.len()) {
        return Err(rd.fail(
            BKS0001,
            "expected `<node> <x> <y> : <orientation> [<status>]`",
            line_span(t),
        ));
    }
    let node = rd.name(t[0])?;
    let at = (
        rd.num(t[1], "the x position")?,
        rd.num(t[2], "the y position")?,
    );
    rd.colon(t.get(3), t[2].span())?;
    let orient = match rd.text(t[4])?.to_ascii_uppercase().as_str() {
        "N" => BsOrient::N,
        "S" => BsOrient::S,
        "E" => BsOrient::E,
        "W" => BsOrient::W,
        "FN" => BsOrient::FN,
        "FS" => BsOrient::FS,
        "FE" => BsOrient::FE,
        "FW" => BsOrient::FW,
        _ => {
            return Err(rd.fail(
                BKS0005,
                "the orientation is not N, S, E, W, FN, FS, FE or FW",
                t[4].span(),
            ));
        }
    };
    let mut fixed = Fixed::No;
    if let Some(&s) = t.get(5) {
        let word = rd.text(s)?;
        match word
            .strip_prefix('/')
            .unwrap_or(word)
            .to_ascii_uppercase()
            .as_str()
        {
            "FIXED" => fixed = Fixed::Fixed,
            "FIXED_NI" => fixed = Fixed::FixedNi,
            "PLACED" => {}
            "UNPLACED" => rd.ignored("/UNPLACED", s.span()),
            _ => rd.unknown(word, s.span()),
        }
    }
    Ok(Place {
        node,
        at,
        orient,
        fixed,
    })
}

/// A `CoreRow` being read.
struct OpenRow {
    start: usize,
    /// The row is skipped: it was rejected, or a value in it was bad.
    skip: bool,
    y: Option<f64>,
    height: Option<f64>,
    site_width: Option<f64>,
    site_spacing: Option<f64>,
    x: Option<f64>,
    sites: Option<u32>,
}

/// Reads a `.scl` file.
///
/// # Errors
///
/// Returns the diagnostics when the input has at least one error.
pub fn read_scl(src: &[u8], file: &str) -> ReadResult<Vec<SclRow>> {
    let mut rows = Vec::new();
    let diags = run(src, file, "scl", |rd| {
        rd.header("scl")?;
        let mut declared = None;
        let mut seen = 0_u64;
        let mut open: Option<OpenRow> = None;
        rd.each_line(|rd, t| {
            if rd.is(t[0], "NumRows") {
                if let Some((_, v, span)) = rd.groups(t, &["NumRows"])?.pop() {
                    declared = Some((v, span));
                }
                return Ok(());
            }
            if rd.is(t[0], "CoreRow") {
                seen += 1;
                if open.is_some() {
                    open = None;
                    return Err(rd.fail(BKS0001, "a CoreRow inside a CoreRow", t[0].span()));
                }
                open = Some(OpenRow {
                    start: t[0].span().range().start,
                    skip: true,
                    y: None,
                    height: None,
                    site_width: None,
                    site_spacing: None,
                    x: None,
                    sites: None,
                });
                if t.len() != 2 {
                    return Err(rd.fail(BKS0001, "expected `CoreRow Horizontal`", line_span(t)));
                }
                if rd.is(t[1], "Vertical") {
                    return Err(rd.fail(
                        BKS0002,
                        "`Vertical` rows are not supported: the synthetic library has one \
                         horizontal site",
                        t[1].span(),
                    ));
                }
                if !rd.is(t[1], "Horizontal") {
                    return Err(rd.fail(
                        BKS0001,
                        "expected `Horizontal` after `CoreRow`",
                        t[1].span(),
                    ));
                }
                if let Some(r) = open.as_mut() {
                    r.skip = false;
                }
                return Ok(());
            }
            if rd.is(t[0], "End") {
                let Some(r) = open.take() else {
                    return Err(rd.fail(BKS0001, "`End` outside a CoreRow", t[0].span()));
                };
                if t.len() != 1 {
                    return Err(rd.fail(BKS0001, "`End` takes no value", line_span(t)));
                }
                if r.skip {
                    return Ok(());
                }
                rows.push(finish_row(rd, &r, t[0].span().end)?);
                return Ok(());
            }
            let Some(r) = open.as_mut() else {
                let word = rd.text(t[0])?;
                rd.unknown(word, t[0].span());
                return Ok(());
            };
            if r.skip {
                return Ok(());
            }
            let res = row_properties(rd, t, r);
            if res.is_err() {
                r.skip = true;
            }
            res
        })?;
        if let Some(r) = open {
            return Err(rd.fail(
                BKS0001,
                "the CoreRow is not closed by `End`",
                Span::from_range(r.start, r.start + "CoreRow".len()),
            ));
        }
        rd.compare("NumRows", declared, seen);
        Ok(())
    })?;
    Ok((rows, diags))
}

/// Builds a row from the properties read, at its `End` (`end` is the end offset).
fn finish_row(rd: &Rd<'_>, r: &OpenRow, end: u64) -> Step<SclRow> {
    let span = Span {
        start: r.start as u64,
        end,
    };
    let missing = |what: &str| rd.fail(BKS0001, format!("the CoreRow has no `{what}`"), span);
    Ok(SclRow {
        y: r.y.ok_or_else(|| missing("Coordinate"))?,
        height: r.height.ok_or_else(|| missing("Height"))?,
        site_width: r.site_width.ok_or_else(|| missing("Sitewidth"))?,
        site_spacing: r.site_spacing.ok_or_else(|| missing("Sitespacing"))?,
        x: r.x.ok_or_else(|| missing("SubrowOrigin"))?,
        sites: r.sites.ok_or_else(|| missing("NumSites"))?,
        span,
    })
}

/// The `key : value` groups of a line inside a `CoreRow`.
fn row_properties(rd: &mut Rd<'_>, t: &[Tok], r: &mut OpenRow) -> Step<()> {
    for g in t.chunks(3) {
        rd.colon(g.get(1), g[0].span())?;
        let Some(&v) = g.get(2) else {
            return Err(rd.fail(BKS0001, "a value is missing", g[1].span()));
        };
        let key = rd.text(g[0])?;
        let dup = |rd: &Rd<'_>| {
            rd.fail(
                BKS0001,
                format!("`{}` twice in a CoreRow", clip(key)),
                g[0].span(),
            )
        };
        match key.to_ascii_lowercase().as_str() {
            "coordinate" => set(&mut r.y, rd.num(v, "Coordinate")?).ok_or_else(|| dup(rd))?,
            "height" => set(&mut r.height, rd.positive(v, "Height")?).ok_or_else(|| dup(rd))?,
            "sitewidth" => {
                set(&mut r.site_width, rd.positive(v, "Sitewidth")?).ok_or_else(|| dup(rd))?;
            }
            "sitespacing" => {
                set(&mut r.site_spacing, rd.positive(v, "Sitespacing")?).ok_or_else(|| dup(rd))?;
            }
            "subroworigin" => set(&mut r.x, rd.num(v, "SubrowOrigin")?).ok_or_else(|| dup(rd))?,
            "numsites" => {
                let n = rd.count(v, "NumSites")?;
                let n = u32::try_from(n)
                    .map_err(|_| rd.fail(BKS0005, "NumSites is above 4294967295", v.span()))?;
                set(&mut r.sites, n).ok_or_else(|| dup(rd))?;
            }
            "siteorient" => rd.ignored("Siteorient", g[0].span()),
            "sitesymmetry" => rd.ignored("Sitesymmetry", g[0].span()),
            _ => rd.unknown(key, g[0].span()),
        }
    }
    Ok(())
}

/// Stores `v` in an empty slot; `None` if the slot was filled.
fn set<T>(slot: &mut Option<T>, v: T) -> Option<()> {
    if slot.is_some() {
        return None;
    }
    *slot = Some(v);
    Some(())
}

/// Reads a `.wts` file. Net weights are not stored, so the result is one folded note.
///
/// # Errors
///
/// Returns the diagnostics when the input has at least one error.
pub fn read_wts(src: &[u8], file: &str) -> ReadResult<()> {
    let diags = run(src, file, "wts", |rd| {
        rd.header("wts")?;
        rd.each_line(|rd, t| {
            if t.len() > 1 && t[1].kind == Kind::Colon {
                rd.groups(t, &[])?;
                return Ok(());
            }
            if t.len() != 2 {
                return Err(rd.fail(BKS0001, "expected `<net> <weight>`", line_span(t)));
            }
            rd.name(t[0])?;
            rd.num(t[1], "the weight")?;
            rd.ignored("weight_line", line_span(t));
            Ok(())
        })
    })?;
    Ok(((), diags))
}

/// Adds the diagnostics of one file to `diags` and returns its value if it was read.
fn take<T>(diags: &mut Vec<Diagnostic>, failed: &mut bool, r: ReadResult<T>) -> Option<T> {
    match r {
        Ok((v, d)) => {
            diags.extend(d);
            Some(v)
        }
        Err(d) => {
            diags.extend(d);
            *failed = true;
            None
        }
    }
}

/// Reads a whole design from its files. The files are read on their own: a node that `.nets`
/// or `.pl` names and `.nodes` does not list is for the loader to find.
///
/// # Errors
///
/// Returns the diagnostics of all files when any has an error.
pub fn read(files: Files<'_>) -> ReadResult<Bookshelf> {
    let mut diags = Vec::new();
    let mut failed = false;
    let nodes = take(
        &mut diags,
        &mut failed,
        read_nodes(files.nodes.0, files.nodes.1),
    );
    let nets = take(
        &mut diags,
        &mut failed,
        read_nets(files.nets.0, files.nets.1),
    );
    let places = take(&mut diags, &mut failed, read_pl(files.pl.0, files.pl.1));
    let rows = take(&mut diags, &mut failed, read_scl(files.scl.0, files.scl.1));
    if let Some((src, name)) = files.wts {
        take(&mut diags, &mut failed, read_wts(src, name));
    }
    match (nodes, nets, places, rows) {
        (Some(nodes), Some(nets), Some(places), Some(rows)) if !failed => Ok((
            Bookshelf {
                nodes,
                nets,
                places,
                rows,
            },
            diags,
        )),
        _ => Err(diags),
    }
}

#[cfg(test)]
mod tests {
    use craft_api::diag::Severity;

    use super::*;
    use crate::codes::{BKS0004, BKS0006};
    use craft_format::span::assert_location_in_bounds;

    const NODES: &str = "UCLA nodes 1.0\n# Created by a test\n\nNumNodes : 4\nNumTerminals : 2\n\
        \ta0\t12\t16\n\ta1\t8\t16\n\tp0\t1\t1\tterminal\n\tp1\t2\t2\tterminal\n";
    const NETS: &str = "UCLA nets 1.0\n\nNumNets : 2\nNumPins : 5\n\n\
        NetDegree : 3 n0\n\ta0 O : 0.5 -1\n\ta1 I : -0.5 1.5\n\tp0 B : 0 0\n\
        NetDegree : 2 n1\n\ta1 O\n\tp1 I : 0 0\n";
    const PL: &str =
        "UCLA pl 1.0\n\na0 0 0 : N\na1 12 0 : FS\np0 100 5 : N /FIXED\np1 0 7.5 : E /FIXED\n";
    const SCL: &str = "UCLA scl 1.0\n\nNumRows : 2\n\n\
        CoreRow Horizontal\n  Coordinate    :   0\n  Height        :   16\n  Sitewidth     :    1\n\
        \x20 Sitespacing   :    1\n  Siteorient    :    1\n  Sitesymmetry  :    1\n\
        \x20 SubrowOrigin  :    0\tNumSites  :  100\nEnd\n\
        CoreRow Horizontal\n  Coordinate    :   16\n  Height        :   16\n  Sitewidth     :    1\n\
        \x20 Sitespacing   :    1\n  SubrowOrigin  :    0\tNumSites  :  100\nEnd\n";

    fn codes(d: &[craft_api::diag::Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code().as_str()).collect()
    }

    fn err_codes<T: std::fmt::Debug>(r: ReadResult<T>) -> Vec<String> {
        r.unwrap_err()
            .iter()
            .filter(|d| d.severity() == Severity::Error)
            .map(|d| d.code().as_str().to_owned())
            .collect()
    }

    #[test]
    fn reads_typical_files() {
        let (nodes, d) = read_nodes(NODES.as_bytes(), "a.nodes").unwrap();
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(nodes.len(), 4);
        assert_eq!(nodes[0].name.value, "a0");
        assert_eq!(nodes[0].size, (12.0, 16.0));
        assert_eq!(nodes[0].kind, NodeKind::Movable);
        assert_eq!(nodes[2].kind, NodeKind::Terminal);

        let (nets, d) = read_nets(NETS.as_bytes(), "a.nets").unwrap();
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(nets.len(), 2);
        assert_eq!(nets[0].name.value, "n0");
        assert_eq!(nets[0].pins.len(), 3);
        assert_eq!(nets[0].pins[0].dir, PinDir::Out);
        assert_eq!(nets[0].pins[0].offset, Some((0.5, -1.0)));
        assert_eq!(nets[0].pins[2].dir, PinDir::Both);

        let (places, d) = read_pl(PL.as_bytes(), "a.pl").unwrap();
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(places[1].orient, BsOrient::FS);
        assert_eq!(places[1].fixed, Fixed::No);
        assert_eq!(places[2].fixed, Fixed::Fixed);
        assert_eq!(places[3].at, (0.0, 7.5));
        assert_eq!(places[3].orient, BsOrient::E);

        let (rows, d) = read_scl(SCL.as_bytes(), "a.scl").unwrap();
        // Siteorient and Sitesymmetry are noted once each.
        assert_eq!(codes(&d), ["BKS0003", "BKS0003"]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].y, 16.0);
        assert_eq!(rows[0].height, 16.0);
        assert_eq!(rows[0].site_width, 1.0);
        assert_eq!(rows[0].site_spacing, 1.0);
        assert_eq!(rows[0].x, 0.0);
        assert_eq!(rows[0].sites, 100);
        assert!(rows[0].span.start < rows[0].span.end);

        let (b, d) = read(Files {
            nodes: (NODES.as_bytes(), "a.nodes"),
            nets: (NETS.as_bytes(), "a.nets"),
            pl: (PL.as_bytes(), "a.pl"),
            scl: (SCL.as_bytes(), "a.scl"),
            wts: None,
        })
        .unwrap();
        assert_eq!(d.len(), 2);
        assert_eq!(
            (b.nodes.len(), b.nets.len(), b.places.len(), b.rows.len()),
            (4, 2, 4, 2)
        );
    }

    #[test]
    fn keywords_ignore_case_and_header_may_omit_ucla() {
        let src = "nodes 1.0\nnumnodes : 1\nA 1 2 TERMINAL_ni\n";
        let (n, d) = read_nodes(src.as_bytes(), "a.nodes").unwrap();
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(n[0].kind, NodeKind::TerminalNi);
    }

    #[test]
    fn num_terminals_counts_terminal_ni() {
        // Limbo forwards NumTerminals to the user database and checks nothing. The reader
        // counts `terminal` and `terminal_NI` alike, so a count that leaves out the
        // terminal_NI nodes is reported.
        let src = "UCLA nodes 1.0\nNumNodes : 3\nNumTerminals : 1\na 4 4\nt 1 1 terminal\nio 1 1 terminal_NI\n";
        let (_, d) = read_nodes(src.as_bytes(), "a.nodes").unwrap();
        assert_eq!(d.len(), 1, "{d:?}");
        assert_eq!(d[0].code().as_str(), "BKS0006");
        // A count of both kinds is silent.
        let src = src.replace("NumTerminals : 1", "NumTerminals : 2");
        let (_, d) = read_nodes(src.as_bytes(), "a.nodes").unwrap();
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn reads_terminal_ni_forms() {
        let src = "UCLA nodes 1.0\nNumNodes : 2\nNumTerminals : 1\na 4 4\nio 1 1 terminal_NI\n";
        let (n, d) = read_nodes(src.as_bytes(), "a.nodes").unwrap();
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(n[1].kind, NodeKind::TerminalNi);
        let pl = "UCLA pl 1.0\na 0 0 : N\nio 5 5 : N /FIXED_NI\n";
        let (p, d) = read_pl(pl.as_bytes(), "a.pl").unwrap();
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(p[1].fixed, Fixed::FixedNi);
    }

    #[test]
    fn missing_offset_is_none() {
        let src = "UCLA nets 1.0\nNetDegree : 2 n\n a I\n b O : 1 2\n";
        let (n, d) = read_nets(src.as_bytes(), "a.nets").unwrap();
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(n[0].pins[0].offset, None);
        assert_eq!(n[0].pins[1].offset, Some((1.0, 2.0)));
    }

    #[test]
    fn pin_size_is_noted() {
        let src = "UCLA nets 1.0\nNetDegree : 1 n\n a I : 1 2 : 3 4 pin0\n";
        let (n, d) = read_nets(src.as_bytes(), "a.nets").unwrap();
        assert_eq!(n[0].pins[0].offset, Some((1.0, 2.0)));
        assert_eq!(codes(&d), ["BKS0003"]);
    }

    #[test]
    fn count_mismatch_warns() {
        let src = NODES.replace("NumNodes : 4", "NumNodes : 5");
        let (n, d) = read_nodes(src.as_bytes(), "a.nodes").unwrap();
        assert_eq!(n.len(), 4);
        assert_eq!(codes(&d), ["BKS0006"]);
        assert_eq!(d[0].severity(), Severity::Warning);
        let src = NETS.replace("NetDegree : 2 n1", "NetDegree : 5 n1");
        let (_, d) = read_nets(src.as_bytes(), "a.nets").unwrap();
        assert_eq!(codes(&d), ["BKS0006"]);
        let src = SCL.replace("NumRows : 2", "NumRows : 3");
        let (_, d) = read_scl(src.as_bytes(), "a.scl").unwrap();
        assert!(codes(&d).contains(&"BKS0006"));
    }

    #[test]
    fn wts_is_noted() {
        let src = "UCLA wts 1.0\n\nn0 1\nn1 2.5\nn2 1\n";
        let ((), d) = read_wts(src.as_bytes(), "a.wts").unwrap();
        assert_eq!(codes(&d), ["BKS0003"]);
        assert_eq!(d[0].severity(), Severity::Note);
        assert_eq!(d[0].payload["count"], 3);
    }

    #[test]
    fn aux_lists_files() {
        let src = "RowBasedPlacement : a.nodes a.nets a.wts a.pl a.scl\n";
        let (a, d) = read_aux(src.as_bytes(), "a.aux").unwrap();
        assert!(d.is_empty(), "{d:?}");
        let kinds: Vec<_> = a.files.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            kinds,
            [
                FileKind::Nodes,
                FileKind::Nets,
                FileKind::Wts,
                FileKind::Pl,
                FileKind::Scl
            ]
        );
        assert_eq!(a.files[0].1.value, "a.nodes");
    }

    #[test]
    fn route_in_aux_is_noted() {
        let src = "RowBasedPlacement : a.nodes a.route\n";
        let (a, d) = read_aux(src.as_bytes(), "a.aux").unwrap();
        assert_eq!(codes(&d), ["BKS0003"]);
        assert_eq!(a.files[1].0, FileKind::Route);
    }

    #[test]
    fn shapes_in_aux_rejected() {
        let src = "RowBasedPlacement : a.nodes a.shapes\n";
        let diags = read_aux(src.as_bytes(), "a.aux").unwrap_err();
        assert_eq!(codes(&diags), ["BKS0002"]);
        assert_eq!(
            diags[0].locations,
            vec![craft_format::Span { start: 28, end: 36 }.loc("a.aux")]
        );
    }

    #[test]
    fn aux_kind_twice_rejected() {
        let src = "X : a.nodes b.nodes\n";
        assert_eq!(err_codes(read_aux(src.as_bytes(), "a.aux")), ["BKS0007"]);
    }

    #[test]
    fn aux_other_key_is_noted() {
        let (a, d) = read_aux(b"Design : a.nodes b.aux\n", "a.aux").unwrap();
        assert_eq!(codes(&d), ["BKS0003", "BKS0003"]);
        assert_eq!(d[0].payload["construct"], "aux_key");
        assert_eq!(a.files.len(), 1);
    }

    #[test]
    fn aux_unknown_extension_warns() {
        let src = "RowBasedPlacement : a.nodes a.xyz\n";
        let (_, d) = read_aux(src.as_bytes(), "a.aux").unwrap();
        assert_eq!(codes(&d), ["BKS0004"]);
    }

    #[test]
    fn vertical_row_rejected() {
        let src = SCL.replacen("CoreRow Horizontal", "CoreRow Vertical", 1);
        assert_eq!(err_codes(read_scl(src.as_bytes(), "a.scl")), ["BKS0002"]);
    }

    #[test]
    fn unnamed_net_rejected() {
        let src = "UCLA nets 1.0\nNetDegree : 1\n a I : 0 0\n";
        assert_eq!(err_codes(read_nets(src.as_bytes(), "a.nets")), ["BKS0002"]);
    }

    #[test]
    fn syntax_errors() {
        // A node line with a missing height.
        let src = "UCLA nodes 1.0\na 4\n";
        assert_eq!(err_codes(read_nodes(src.as_bytes(), "a")), ["BKS0001"]);
        // No header.
        assert_eq!(err_codes(read_nodes(b"a 4 4\n", "a")), ["BKS0001"]);
        // A header of another kind.
        assert_eq!(err_codes(read_nodes(b"UCLA nets 1.0\n", "a")), ["BKS0001"]);
        // A pin line before any net.
        let src = "UCLA nets 1.0\n a I : 0 0\n";
        assert_eq!(err_codes(read_nets(src.as_bytes(), "a")), ["BKS0001"]);
        // A pl line without the orientation.
        let src = "UCLA pl 1.0\na 1 2\n";
        assert_eq!(err_codes(read_pl(src.as_bytes(), "a")), ["BKS0001"]);
        // A row that is not closed.
        let src = "UCLA scl 1.0\nCoreRow Horizontal\n Height : 3\n";
        assert_eq!(err_codes(read_scl(src.as_bytes(), "a")), ["BKS0001"]);
        // A row without a Height.
        let src = SCL.replacen("  Height        :   16\n", "", 1);
        assert_eq!(err_codes(read_scl(src.as_bytes(), "a")), ["BKS0001"]);
        // Two entries in the aux file.
        assert_eq!(
            err_codes(read_aux(b"A : a.nodes\nB : a.nets\n", "a")),
            ["BKS0001"]
        );
    }

    #[test]
    fn wrong_values() {
        for src in [
            "UCLA nodes 1.0\na x 4\n",
            "UCLA nodes 1.0\na -1 4\n",
            "UCLA nodes 1.0\nNumNodes : -3\n",
            "UCLA nodes 1.0\nNumNodes : 1.5\n",
        ] {
            assert_eq!(
                err_codes(read_nodes(src.as_bytes(), "a")),
                ["BKS0005"],
                "{src}"
            );
        }
        let src = "UCLA nets 1.0\nNetDegree : 1 n\n a Q : 0 0\n";
        assert_eq!(err_codes(read_nets(src.as_bytes(), "a")), ["BKS0005"]);
        let src = "UCLA pl 1.0\na 1 2 : Q\n";
        assert_eq!(err_codes(read_pl(src.as_bytes(), "a")), ["BKS0005"]);
        let src = SCL.replacen("Height        :   16", "Height        :   0", 1);
        assert_eq!(err_codes(read_scl(src.as_bytes(), "a")), ["BKS0005"]);
        let src = SCL.replacen("NumSites  :  100", "NumSites  :  5000000000", 1);
        assert_eq!(err_codes(read_scl(src.as_bytes(), "a")), ["BKS0005"]);
    }

    #[test]
    fn a_bad_line_adds_no_count_warning() {
        let src = "UCLA nodes 1.0\nNumNodes : 1\nNumTerminals : 1\na x 4 terminal\n";
        let all: Vec<_> = read_nodes(src.as_bytes(), "a")
            .unwrap_err()
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect();
        assert_eq!(all, ["BKS0005"]);
        let src = "UCLA nets 1.0\nNumNets : 1\nNumPins : 2\nNetDegree : 2 n\n a Q : 0 0\n b I\n";
        let all: Vec<_> = read_nets(src.as_bytes(), "a")
            .unwrap_err()
            .iter()
            .map(|d| d.code().as_str().to_owned())
            .collect();
        assert_eq!(all, ["BKS0005"]);
    }

    #[test]
    fn a_malformed_row_adds_no_row_count_warning() {
        let src =
            "UCLA scl 1.0\nNumRows : 2\nCoreRow Horizontal\n Height : 3\nCoreRow Horizontal\n";
        let diags = read_scl(src.as_bytes(), "a").unwrap_err();
        assert_eq!(codes(&diags), ["BKS0001"]);
    }

    #[test]
    fn pins_of_a_rejected_net_still_count() {
        let src = "UCLA nets 1.0\nNumNets : 1\nNumPins : 2\nNetDegree : x n\n a I\n b I\n";
        let diags = read_nets(src.as_bytes(), "a").unwrap_err();
        assert_eq!(codes(&diags), ["BKS0005"]);
    }

    #[test]
    fn unknown_keywords_warn_once() {
        let src = "UCLA nodes 1.0\nNumFoo : 3\nNumFoo : 4\na 1 1 weird\n";
        let (_, d) = read_nodes(src.as_bytes(), "a.nodes").unwrap();
        // A fourth word other than terminal and terminal_NI is an unknown keyword.
        assert_eq!(codes(&d), ["BKS0004", "BKS0004"]);
        assert_eq!(d[0].payload["count"], 2);
        let src = "UCLA scl 1.0\nNumRows : 0\nFoo : 3\n";
        let (_, d) = read_scl(src.as_bytes(), "a.scl").unwrap();
        assert_eq!(codes(&d), ["BKS0004"]);
    }

    #[test]
    fn node_type_word_row_matches_the_warning() {
        // The row is Ignored (the word is not stored) and its note names the diagnostic the
        // reader gives: the BKS0004 warning for a word that is not `terminal`, no BKS0003.
        let row = constructs::CONSTRUCTS
            .iter()
            .find(|c| c.context == "nodes" && c.name == "node_type_word")
            .unwrap();
        assert!(row.note.contains("BKS0004"), "{}", row.note);
        let (_, d) = read_nodes(b"UCLA nodes 1.0\na 1 1 weird\n", "a.nodes").unwrap();
        assert_eq!(codes(&d), ["BKS0004"]);
        assert_eq!(d[0].severity(), craft_api::diag::Severity::Warning);
    }

    #[test]
    fn unplaced_is_noted() {
        let src = "UCLA pl 1.0\na 1 2 : N /UNPLACED\nb 1 2 : N /PLACED\n";
        let (p, d) = read_pl(src.as_bytes(), "a.pl").unwrap();
        assert_eq!(codes(&d), ["BKS0003"]);
        assert_eq!(p[0].fixed, Fixed::No);
        assert_eq!(p[1].fixed, Fixed::No);
    }

    #[test]
    fn hostile_bookshelf_inputs() {
        // A huge declared count with one node: a warning, no preallocation.
        let src = "UCLA nodes 1.0\nNumNodes : 4000000000\nNumTerminals : 0\na 1 1\n";
        let (n, d) = read_nodes(src.as_bytes(), "a.nodes").unwrap();
        assert_eq!(n.len(), 1);
        assert_eq!(codes(&d), ["BKS0006"]);
        let src = "UCLA nets 1.0\nNumNets : 4000000000\nNumPins : 4000000000\nNetDegree : 4000000000 n\n a I\n";
        let (_, d) = read_nets(src.as_bytes(), "a.nets").unwrap();
        assert_eq!(codes(&d), ["BKS0006", "BKS0006", "BKS0006"]);
        // A number that is not finite.
        let src = "UCLA nodes 1.0\na 1e400 4\n";
        assert_eq!(err_codes(read_nodes(src.as_bytes(), "a")), ["BKS0005"]);
        // A NUL byte.
        let src = b"UCLA nodes 1.0\na 1\0 4\n";
        let diags = read_nodes(src, "a").unwrap_err();
        assert_eq!(codes(&diags), ["BKS0001"]);
        assert_location_in_bounds(&diags[0].locations[0], "a", src.len());
        // A 1 MiB comment line.
        let mut src = b"UCLA nodes 1.0\n# ".to_vec();
        src.extend(std::iter::repeat_n(b'x', 1 << 20));
        src.extend_from_slice(b"\na 1 1\n");
        let (n, _) = read_nodes(&src, "a").unwrap();
        assert_eq!(n.len(), 1);
        // A line with too many fields stops the read with an error.
        let mut src = b"UCLA nodes 1.0\na".to_vec();
        for _ in 0..10_000 {
            src.extend_from_slice(b" 1");
        }
        assert_eq!(err_codes(read_nodes(&src, "a")), ["BKS0001"]);
        // Many bad lines stop at an error limit.
        let mut src = b"UCLA nodes 1.0\n".to_vec();
        for _ in 0..10_000 {
            src.extend_from_slice(b"a\n");
        }
        let diags = read_nodes(&src, "a").unwrap_err();
        assert!(diags.len() <= 101, "{}", diags.len());
        let last = diags.last().unwrap();
        assert_eq!(last.code().as_str(), "BKS0118");
        assert_eq!(last.locations, vec![]);
        assert!(
            last.message.contains("more than 100 errors"),
            "{}",
            last.message
        );
        assert!(
            diags[..diags.len() - 1]
                .iter()
                .all(|d| d.code().as_str() == "BKS0001")
        );
    }

    #[test]
    fn diagnostics_point_into_the_source() {
        let src = "UCLA nodes 1.0\na x 4\n";
        let diags = read_nodes(src.as_bytes(), "a.nodes").unwrap_err();
        assert_eq!(
            diags[0].locations,
            vec![craft_format::Span { start: 17, end: 18 }.loc("a.nodes")]
        );
    }

    #[test]
    fn seeds_parse_clean() {
        for (kind, text) in crate::fuzz::SEEDS_BOOKSHELF {
            let b = text.as_bytes();
            let diags = match *kind {
                "aux" => read_aux(b, "s").map(|r| r.1),
                "nodes" => read_nodes(b, "s").map(|r| r.1),
                "nets" => read_nets(b, "s").map(|r| r.1),
                "wts" => read_wts(b, "s").map(|r| r.1),
                "pl" => read_pl(b, "s").map(|r| r.1),
                "scl" => read_scl(b, "s").map(|r| r.1),
                other => panic!("unknown seed kind {other}"),
            }
            .unwrap();
            assert!(
                diags
                    .iter()
                    .all(|d| d.code() != BKS0004 && d.code() != BKS0006),
                "{kind}: {diags:?}"
            );
        }
    }

    #[test]
    fn seeds_cover_supported_constructs() {
        use craft_format::coverage::Support;
        for c in constructs::CONSTRUCTS
            .iter()
            .filter(|c| c.support == Support::Supported)
        {
            // A line form has no keyword; the seed parse tests show it is read.
            if c.name.ends_with("_line") {
                continue;
            }
            // Whole tokens: words split at blanks and colons. A file kind is the end of a
            // file name.
            let want: Vec<&str> = c.name.split_whitespace().collect();
            let hit = crate::fuzz::SEEDS_BOOKSHELF
                .iter()
                .filter(|(kind, _)| *kind == c.context)
                .any(|(_, text)| {
                    let words: Vec<&str> = text
                        .split(|ch: char| ch.is_whitespace() || ch == ':')
                        .filter(|w| !w.is_empty())
                        .collect();
                    if c.context == "aux" && c.name.starts_with('.') {
                        return words.iter().any(|w| w.ends_with(c.name));
                    }
                    words.windows(want.len()).any(|w| w == want.as_slice())
                });
            assert!(hit, "no seed uses {} {}", c.context, c.name);
        }
    }
}
