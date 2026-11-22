//! A parser of the subset of SDF that [`crate::write()`] writes, for tests.
//!
//! It is behind the feature `testing`: no flow reads SDF. It reads any layout of white space between the tokens and
//! the constructs and field order the writer produces, gives times back in picoseconds (it
//! reverses the move of the decimal point of the header `TIMESCALE`), and refuses everything
//! else with a message that names the token. A model it returns passes [`crate::check`].
//! Conditions and names come back as the text of the file.

use crate::model::{
    Cell, CheckKind, Divider, Edge, Entry, Header, Instance, PortSpec, PortTchk, RValue,
    ScaleNumber, ScaleUnit, Sdf, TimeScale, TimingCheck,
};
use crate::num::shift_decimal;

/// A node of the text: an atom or a parenthesised list, with byte offsets.
#[derive(Debug)]
enum Node {
    Atom {
        text: String,
        quoted: bool,
        start: usize,
        end: usize,
    },
    List {
        items: Vec<Node>,
        start: usize,
        end: usize,
    },
}

impl Node {
    fn start(&self) -> usize {
        match self {
            Self::Atom { start, .. } | Self::List { start, .. } => *start,
        }
    }

    fn end(&self) -> usize {
        match self {
            Self::Atom { end, .. } | Self::List { end, .. } => *end,
        }
    }

    /// The text of an unquoted atom.
    fn word(&self) -> Option<&str> {
        match self {
            Self::Atom {
                text,
                quoted: false,
                ..
            } => Some(text),
            _ => None,
        }
    }

    fn items(&self) -> Option<&[Node]> {
        match self {
            Self::List { items, .. } => Some(items),
            Self::Atom { .. } => None,
        }
    }

    /// The keyword of a list: its first atom.
    fn keyword(&self) -> Option<&str> {
        self.items()?.first()?.word()
    }
}

struct Lexer<'a> {
    s: &'a str,
    i: usize,
}

impl Lexer<'_> {
    fn skip_ws(&mut self) {
        while self.i < self.s.len() && self.s.as_bytes()[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn node(&mut self) -> Result<Node, String> {
        self.skip_ws();
        let b = self.s.as_bytes();
        let start = self.i;
        match b.get(self.i) {
            None => Err("unexpected end of text".into()),
            Some(b')') => Err(format!("unexpected `)` at byte {start}")),
            Some(b'(') => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    match self.s.as_bytes().get(self.i) {
                        None => return Err(format!("`(` at byte {start} is not closed")),
                        Some(b')') => {
                            self.i += 1;
                            return Ok(Node::List {
                                items,
                                start,
                                end: self.i,
                            });
                        }
                        Some(_) => items.push(self.node()?),
                    }
                }
            }
            Some(b'"') => {
                self.i += 1;
                let mut text = String::new();
                loop {
                    let rest = &self.s[self.i..];
                    let Some(c) = rest.chars().next() else {
                        return Err(format!("quote at byte {start} is not closed"));
                    };
                    self.i += c.len_utf8();
                    match c {
                        '"' => break,
                        '\\' if self.s[self.i..].starts_with('"') => {
                            self.i += 1;
                            text.push('"');
                        }
                        c => text.push(c),
                    }
                }
                Ok(Node::Atom {
                    text,
                    quoted: true,
                    start,
                    end: self.i,
                })
            }
            Some(_) => {
                while let Some(&c) = b.get(self.i) {
                    if c.is_ascii_whitespace() || c == b'(' || c == b')' {
                        break;
                    }
                    if c == b'\\' {
                        self.i += 1;
                        // Skip the escaped character, which may be several bytes.
                        let n = self.s[self.i..]
                            .chars()
                            .next()
                            .ok_or_else(|| "text ends after a backslash".to_string())?;
                        self.i += n.len_utf8();
                    } else {
                        self.i += 1;
                    }
                }
                Ok(Node::Atom {
                    text: self.s[start..self.i].to_string(),
                    quoted: false,
                    start,
                    end: self.i,
                })
            }
        }
    }
}

/// A plain decimal: optional `-`, digits, optional `.` and digits. No `+`, no exponent.
fn plain_number(t: &str) -> bool {
    let body = t.strip_prefix('-').unwrap_or(t);
    let (i, f) = body.split_once('.').unwrap_or((body, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    !i.is_empty() && digits(i) && digits(f) && (f.is_empty() != body.contains('.'))
}

/// A number of the file, read as a value in picoseconds when `exp` is the exponent of the
/// unit of the file in picoseconds (0 for a value that is not a time).
fn number(t: &str, exp: i32) -> Result<f64, String> {
    if !plain_number(t) {
        return Err(format!("`{t}` is not a plain decimal number"));
    }
    shift_decimal(t, exp)
        .parse::<f64>()
        .map_err(|_| format!("`{t}` is not a number"))
}

fn rvalue_text(t: &str, exp: i32) -> Result<RValue, String> {
    if t.contains(':') {
        let parts: Vec<&str> = t.split(':').collect();
        if parts.len() != 3 {
            return Err(format!("`{t}` is not a triple"));
        }
        let p = |s: &str| {
            if s.is_empty() {
                Ok(None)
            } else {
                number(s, exp).map(Some)
            }
        };
        Ok(RValue::Triple {
            min: p(parts[0])?,
            typ: p(parts[1])?,
            max: p(parts[2])?,
        })
    } else {
        number(t, exp).map(RValue::Single)
    }
}

/// A value construct `()`, `(v)` or `(a:b:c)`.
fn value(n: &Node, exp: i32) -> Result<RValue, String> {
    let items = n
        .items()
        .ok_or_else(|| "a value must be in parentheses".to_string())?;
    match items {
        [] => Ok(RValue::Empty),
        [one] => rvalue_text(
            one.word()
                .ok_or_else(|| "a value is a number".to_string())?,
            exp,
        ),
        _ => Err("a value holds one number or one triple".into()),
    }
}

struct Ctx<'a> {
    src: &'a str,
    /// Exponent of the unit of the file in picoseconds.
    exp: i32,
}

impl Ctx<'_> {
    /// The text between the end of the keyword `kw` of a list and `to`, trimmed.
    fn between(&self, kw: &Node, to: usize) -> String {
        self.src[kw.end()..to].trim().to_string()
    }

    fn spec(&self, n: &Node) -> Result<PortSpec, String> {
        match n {
            Node::Atom {
                text,
                quoted: false,
                ..
            } => Ok(PortSpec {
                edge: None,
                port: text.clone(),
            }),
            Node::List { items, .. } => match items.as_slice() {
                [e, p] => {
                    let edge = e.word().and_then(Edge::from_keyword);
                    match (edge, p.word()) {
                        (Some(edge), Some(port)) => Ok(PortSpec {
                            edge: Some(edge),
                            port: port.to_string(),
                        }),
                        _ => Err(format!(
                            "`{}` is not a port with an edge",
                            &self.src[n.start()..n.end()]
                        )),
                    }
                }
                _ => Err(format!(
                    "`{}` is not a port with an edge",
                    &self.src[n.start()..n.end()]
                )),
            },
            Node::Atom { .. } => Err("a quoted text is not a port".into()),
        }
    }

    fn tchk_port(&self, n: &Node) -> Result<PortTchk, String> {
        if n.keyword() == Some("COND") {
            let items = n.items().unwrap_or(&[]);
            let last = items
                .last()
                .filter(|_| items.len() >= 3)
                .ok_or_else(|| "a COND on a port needs a condition and a port".to_string())?;
            Ok(PortTchk {
                spec: self.spec(last)?,
                cond: Some(self.between(&items[0], last.start())),
            })
        } else {
            Ok(PortTchk {
                spec: self.spec(n)?,
                cond: None,
            })
        }
    }

    fn values(&self, ns: &[Node]) -> Result<Vec<RValue>, String> {
        ns.iter().map(|n| value(n, self.exp)).collect()
    }

    fn del_def(&self, n: &Node) -> Result<Entry, String> {
        let items = n.items().ok_or("a delay definition is a list")?;
        match n.keyword() {
            Some("IOPATH") => self.iopath(n, None),
            Some("COND") => {
                let last = items
                    .last()
                    .filter(|l| l.keyword() == Some("IOPATH") && items.len() >= 3)
                    .ok_or_else(|| {
                        "a COND of a delay holds a condition and an IOPATH".to_string()
                    })?;
                let cond = self.between(&items[0], last.start());
                self.iopath(last, Some(cond))
            }
            Some("INTERCONNECT") => match items {
                [_, from, to, vs @ ..] => Ok(Entry::Interconnect {
                    from: from
                        .word()
                        .ok_or("INTERCONNECT needs a driver")?
                        .to_string(),
                    to: to.word().ok_or("INTERCONNECT needs a load")?.to_string(),
                    values: self.values(vs)?,
                }),
                _ => Err("INTERCONNECT needs two ports".into()),
            },
            other => Err(format!("unsupported delay definition {other:?}")),
        }
    }

    fn iopath(&self, n: &Node, cond: Option<String>) -> Result<Entry, String> {
        match n.items().unwrap_or(&[]) {
            [_, input, output, vs @ ..] => Ok(Entry::IoPath {
                cond,
                input: self.spec(input)?,
                output: output
                    .word()
                    .ok_or("IOPATH needs an output port")?
                    .to_string(),
                values: self.values(vs)?,
            }),
            _ => Err("IOPATH needs two ports".into()),
        }
    }

    fn check(&self, n: &Node) -> Result<Entry, String> {
        let kw = n.keyword().ok_or("a timing check is a list")?;
        let kind =
            CheckKind::from_keyword(kw).ok_or_else(|| format!("unsupported timing check {kw}"))?;
        let items = n.items().unwrap_or(&[]);
        let nports = if kind.single_port() { 1 } else { 2 };
        if items.len() < 1 + nports {
            return Err(format!("{kw} needs {nports} port(s)"));
        }
        let (data, reference) = if kind.single_port() {
            (None, self.tchk_port(&items[1])?)
        } else {
            (Some(self.tchk_port(&items[1])?), self.tchk_port(&items[2])?)
        };
        let mut limits = Vec::new();
        let (mut scond, mut ccond) = (None, None);
        for x in &items[1 + nports..] {
            match x.keyword() {
                Some(k @ ("SCOND" | "CCOND")) => {
                    let text = self.between(&x.items().unwrap_or(&[])[0], x.end() - 1);
                    if k == "SCOND" {
                        scond = Some(text);
                    } else {
                        ccond = Some(text);
                    }
                }
                _ => limits.push(value(x, self.exp)?),
            }
        }
        Ok(Entry::Check(TimingCheck {
            kind,
            data,
            reference,
            scond,
            ccond,
            values: limits,
        }))
    }

    fn cell(&self, n: &Node) -> Result<Cell, String> {
        let items = n.items().ok_or("a cell is a list")?;
        let [_, ty, inst, specs @ ..] = items else {
            return Err("a CELL needs a CELLTYPE and an INSTANCE".into());
        };
        let celltype = match ty.items() {
            Some(
                [
                    k,
                    Node::Atom {
                        text, quoted: true, ..
                    },
                ],
            ) if k.word() == Some("CELLTYPE") => text.clone(),
            _ => return Err("expected (CELLTYPE \"name\")".into()),
        };
        let instance = match inst.items() {
            Some([k]) if k.word() == Some("INSTANCE") => Instance::Top,
            Some([k, p]) if k.word() == Some("INSTANCE") => match p.word() {
                Some("*") => Instance::All,
                Some(path) => Instance::Path(path.to_string()),
                None => return Err("INSTANCE takes a path".into()),
            },
            _ => return Err("expected (INSTANCE ...)".into()),
        };
        let mut entries = Vec::new();
        for s in specs {
            match s.keyword() {
                Some("DELAY") => {
                    for d in &s.items().unwrap_or(&[])[1..] {
                        if d.keyword() != Some("ABSOLUTE") {
                            return Err(format!("unsupported delay type {:?}", d.keyword()));
                        }
                        for def in &d.items().unwrap_or(&[])[1..] {
                            entries.push(self.del_def(def)?);
                        }
                    }
                }
                Some("TIMINGCHECK") => {
                    for c in &s.items().unwrap_or(&[])[1..] {
                        entries.push(self.check(c)?);
                    }
                }
                other => return Err(format!("unsupported timing specification {other:?}")),
            }
        }
        Ok(Cell {
            celltype,
            instance,
            entries,
        })
    }
}

fn quoted_arg(n: &Node, what: &str) -> Result<String, String> {
    match n.items() {
        Some(
            [
                _,
                Node::Atom {
                    text, quoted: true, ..
                },
            ],
        ) => Ok(text.clone()),
        _ => Err(format!("{what} takes one quoted text")),
    }
}

fn word_arg<'a>(n: &'a Node, what: &str) -> Result<&'a str, String> {
    match n.items() {
        Some([_, a]) => a.word().ok_or_else(|| format!("{what} takes one word")),
        _ => Err(format!("{what} takes one word")),
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "a long match on the header keywords"
)]
fn header(items: &[Node]) -> Result<(Header, usize), String> {
    const ORDER: [&str; 11] = [
        "SDFVERSION",
        "DESIGN",
        "DATE",
        "VENDOR",
        "PROGRAM",
        "VERSION",
        "DIVIDER",
        "VOLTAGE",
        "PROCESS",
        "TEMPERATURE",
        "TIMESCALE",
    ];
    let mut h = Header {
        design: None,
        vendor: None,
        program: None,
        program_version: None,
        divider: Divider::Period,
        voltage: None,
        process: None,
        temperature: None,
        timescale: TimeScale::NS,
    };
    let mut rank = 0usize;
    let mut version = false;
    let mut n = 0;
    for it in items {
        let Some(k) = it.keyword() else {
            return Err("expected a header entry or CELL".into());
        };
        if k == "CELL" {
            break;
        }
        let r = ORDER
            .iter()
            .position(|o| *o == k)
            .ok_or_else(|| format!("unsupported header entry {k}"))?;
        if r < rank || (n > 0 && r == rank) {
            return Err(format!("header entry {k} is out of order"));
        }
        rank = r;
        n += 1;
        match k {
            "SDFVERSION" => {
                if quoted_arg(it, k)? != "3.0" {
                    return Err("only SDFVERSION \"3.0\" is supported".into());
                }
                version = true;
            }
            "DESIGN" => h.design = Some(quoted_arg(it, k)?),
            "DATE" => return Err("DATE is not in the written subset".into()),
            "VENDOR" => h.vendor = Some(quoted_arg(it, k)?),
            "PROGRAM" => h.program = Some(quoted_arg(it, k)?),
            "VERSION" => h.program_version = Some(quoted_arg(it, k)?),
            "DIVIDER" => {
                h.divider = match word_arg(it, k)? {
                    "/" => Divider::Slash,
                    "." => Divider::Period,
                    o => return Err(format!("DIVIDER `{o}` is not `/` or `.`")),
                };
            }
            "VOLTAGE" => h.voltage = Some(rvalue_text(word_arg(it, k)?, 0)?),
            "PROCESS" => h.process = Some(quoted_arg(it, k)?),
            "TEMPERATURE" => h.temperature = Some(rvalue_text(word_arg(it, k)?, 0)?),
            _ => {
                let Some([_, num, unit]) = it.items() else {
                    return Err("TIMESCALE takes a number and a unit".into());
                };
                let number = match num.word() {
                    Some("1") => ScaleNumber::One,
                    Some("10") => ScaleNumber::Ten,
                    Some("100") => ScaleNumber::Hundred,
                    o => return Err(format!("TIMESCALE number {o:?} is not 1, 10 or 100")),
                };
                let unit = match unit.word() {
                    Some("s") => ScaleUnit::S,
                    Some("ms") => ScaleUnit::Ms,
                    Some("us") => ScaleUnit::Us,
                    Some("ns") => ScaleUnit::Ns,
                    Some("ps") => ScaleUnit::Ps,
                    Some("fs") => ScaleUnit::Fs,
                    o => {
                        return Err(format!(
                            "TIMESCALE unit {o:?} is not s, ms, us, ns, ps or fs"
                        ));
                    }
                };
                h.timescale = TimeScale { number, unit };
            }
        }
    }
    if !version {
        return Err("a file starts with SDFVERSION".into());
    }
    Ok((h, n))
}

/// Parses a file of the written subset.
///
/// # Errors
///
/// A message naming the construct that is outside the subset, or the inconsistency
/// [`crate::check`] finds in what was read.
pub fn parse(text: &str) -> Result<Sdf, String> {
    let mut lx = Lexer { s: text, i: 0 };
    let root = lx.node()?;
    lx.skip_ws();
    if lx.i != text.len() {
        return Err(format!("text after the file at byte {}", lx.i));
    }
    let items = root.items().ok_or("a file is a DELAYFILE list")?;
    if root.keyword() != Some("DELAYFILE") {
        return Err("a file starts with (DELAYFILE".into());
    }
    let body = &items[1..];
    let (h, used) = header(body)?;
    let ctx = Ctx {
        src: text,
        exp: h.timescale.exp10_ps(),
    };
    let mut cells = Vec::new();
    for c in &body[used..] {
        if c.keyword() != Some("CELL") {
            return Err(format!("expected CELL, found {:?}", c.keyword()));
        }
        cells.push(ctx.cell(c)?);
    }
    let sdf = Sdf { header: h, cells };
    crate::check(&sdf).map_err(|e| e.to_string())?;
    Ok(sdf)
}
