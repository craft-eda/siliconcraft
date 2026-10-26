//! The evaluator: SDC text to commands with evaluated words.
//!
//! The subset is: words in braces, quotes and bare; `set name value` with `$name`
//! substitution; brackets that hold one object query or one numeric `expr`. Anything else
//! is an error with a span, and evaluation goes on at the next command.

use super::scan::{Kind, RawCommand, RawWord, Scanner, bracket_end};
use crate::codes::{SDC0001, SDC0006, SDC0007, SDC0008, SDC0009, SDC0012, SDC0013};
use crate::{MAX_DEPTH, Span, Spanned, check_len};
use sc_api::diag::{Code, Diagnostic};
use sc_db::constraints::{ObjSpec, Query, QueryKind, RegisterResult, SrcSpan};
use std::collections::HashMap;

/// The most elements one list may have.
const MAX_LIST: usize = 1 << 20;

/// The most bytes variable substitution may produce in one file. Substitution can copy a
/// value many times, so this bounds the memory a small file can use.
const MAX_EXPANDED: usize = 1 << 26;

/// The object queries allowed in brackets.
const QUERIES: [(&str, QueryKind); 8] = [
    ("get_ports", QueryKind::Ports),
    ("get_pins", QueryKind::Pins),
    ("get_cells", QueryKind::Cells),
    ("get_nets", QueryKind::Nets),
    ("get_clocks", QueryKind::Clocks),
    ("all_inputs", QueryKind::AllInputs),
    ("all_outputs", QueryKind::AllOutputs),
    ("all_registers", QueryKind::AllRegisters),
];

/// An evaluated word.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A string. A numeric word is a string too; command parsers convert.
    Str(Spanned<String>),
    /// A list of values, as [`split_list`] builds it.
    List(Spanned<Vec<Value>>),
    /// The result of an object query: one [`Query`], not the objects it names.
    Objects(Spanned<Vec<ObjSpec>>),
}

impl Value {
    /// Where the value was written.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Value::Str(s) => s.span,
            Value::List(l) => l.span,
            Value::Objects(o) => o.span,
        }
    }

    /// The same value, marked as written at `span`.
    fn respan(self, span: Span) -> Value {
        match self {
            Value::Str(s) => Value::Str(Spanned {
                value: s.value,
                span,
            }),
            Value::List(l) => Value::List(Spanned {
                value: l.value,
                span,
            }),
            Value::Objects(o) => Value::Objects(Spanned {
                value: o.value,
                span,
            }),
        }
    }

    /// What substituting the value costs: its bytes, with a fixed price per query.
    fn weight(&self) -> usize {
        match self {
            Value::Str(s) => s.value.len(),
            Value::List(l) => l.value.iter().map(Value::weight).sum(),
            Value::Objects(o) => o
                .value
                .iter()
                .map(|o| match o {
                    ObjSpec::Query(q) => {
                        64 + q
                            .patterns
                            .iter()
                            .chain(&q.reg_clocks)
                            .map(String::len)
                            .sum::<usize>()
                    }
                    ObjSpec::Name { text, .. } => 16 + text.len(),
                })
                .sum(),
        }
    }
}

/// One command with evaluated arguments.
#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    /// The command name.
    pub name: Spanned<String>,
    /// The arguments.
    pub args: Vec<Value>,
    /// The whole command.
    pub at: Span,
}

/// Splits a Tcl list into its elements (strings with the span of the whole word).
///
/// # Errors
///
/// `SDC0009` for more than 1048576 elements or nesting past the limit; `SDC0001` for an
/// unclosed brace or quote.
pub fn split_list(word: &Spanned<String>, file: &str) -> Result<Spanned<Vec<Value>>, Diagnostic> {
    let at = |code: Code, msg: &str| Diagnostic::error(code, msg).at(word.span.loc(file));
    let b = word.value.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if out.len() >= MAX_LIST {
            return Err(at(SDC0009, "a list has more than 1048576 elements"));
        }
        let (from, to, next) = match b[i] {
            b'{' => {
                let end = super::scan::braced_end(b, file, i, b.len(), 0).map_err(|d| {
                    let code = d.code.clone();
                    at(code, &d.message)
                })?;
                (i + 1, end - 1, end)
            }
            b'"' => {
                let mut j = i + 1;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                if j >= b.len() {
                    return Err(at(SDC0001, "unclosed quote in a list"));
                }
                (i + 1, j, j + 1)
            }
            _ => {
                let mut j = i;
                while j < b.len() && !b[j].is_ascii_whitespace() {
                    j += 1;
                }
                (i, j, j)
            }
        };
        if next < b.len() && !b[next].is_ascii_whitespace() {
            return Err(at(SDC0001, "text after a closing brace or quote in a list"));
        }
        out.push(Value::Str(Spanned {
            value: word.value[from..to].to_owned(),
            span: word.span,
        }));
        i = next;
    }
    Ok(Spanned {
        value: out,
        span: word.span,
    })
}

/// Why evaluation of the current command stopped.
enum Fail {
    /// The command has an error, already reported; go on with the next.
    Skip,
    /// A limit that makes going on unsafe; stop the file.
    Abort,
}

type Res<T> = Result<T, Fail>;

fn sp(s: usize, e: usize) -> Span {
    Span::from_range(s, e)
}

fn src_span(s: usize, e: usize) -> SrcSpan {
    let s = sp(s, e);
    SrcSpan {
        start: s.start,
        end: s.end,
    }
}

struct Eval<'a> {
    src: &'a [u8],
    file: &'a str,
    vars: HashMap<String, Value>,
    diags: Vec<Diagnostic>,
    spent: usize,
}

/// Evaluates `src`; `file` names it in diagnostics.
///
/// Keeps going after an error at the next command, so one run reports every problem. The
/// caller treats any error as failure.
#[must_use]
pub fn eval(src: &[u8], file: &str) -> (Vec<Command>, Vec<Diagnostic>) {
    if let Err(d) = check_len(src, file) {
        return (Vec::new(), vec![d]);
    }
    if let Err(e) = std::str::from_utf8(src) {
        let at = e.valid_up_to();
        let d =
            Diagnostic::error(SDC0001, "the input is not valid UTF-8").at(sp(at, at + 1).loc(file));
        return (Vec::new(), vec![d]);
    }
    let mut ev = Eval {
        src,
        file,
        vars: HashMap::new(),
        diags: Vec::new(),
        spent: 0,
    };
    let mut cmds = Vec::new();
    let mut scan = Scanner::new(src, file, 0, src.len());
    loop {
        let raw = match scan.next_command(0) {
            Ok(Some(raw)) => raw,
            Ok(None) => break,
            Err(d) => {
                ev.diags.push(d);
                break;
            }
        };
        match ev.command(&raw) {
            Ok(Some(c)) => cmds.push(c),
            Ok(None) | Err(Fail::Skip) => {}
            Err(Fail::Abort) => break,
        }
    }
    (cmds, ev.diags)
}

impl Eval<'_> {
    fn text(&self, s: usize, e: usize) -> &str {
        // The whole input was checked to be UTF-8 and ranges end at ASCII delimiters.
        std::str::from_utf8(&self.src[s..e]).unwrap_or_default()
    }

    fn err(&mut self, code: Code, msg: impl Into<String>, s: usize, e: usize) -> Fail {
        self.diags
            .push(Diagnostic::error(code, msg).at(sp(s, e).loc(self.file)));
        Fail::Skip
    }

    fn charge(&mut self, n: usize, s: usize, e: usize) -> Res<()> {
        self.spent = self.spent.saturating_add(n);
        if self.spent > MAX_EXPANDED {
            self.err(
                SDC0009,
                "variable substitution produced more text than the reader allows",
                s,
                e,
            );
            return Err(Fail::Abort);
        }
        Ok(())
    }

    fn diag_err(&mut self, d: Diagnostic) -> Fail {
        self.diags.push(d);
        Fail::Skip
    }

    fn command(&mut self, raw: &RawCommand) -> Res<Option<Command>> {
        let mut vals = Vec::with_capacity(raw.words.len());
        let mut failed = false;
        for w in &raw.words {
            match self.word(*w, 0) {
                Ok(v) => vals.push(v),
                Err(Fail::Skip) => failed = true,
                Err(Fail::Abort) => return Err(Fail::Abort),
            }
        }
        if failed {
            return Err(Fail::Skip);
        }
        let mut it = vals.into_iter();
        let Some(Value::Str(name)) = it.next() else {
            return Err(self.err(SDC0001, "a command name must be text", raw.start, raw.end));
        };
        let args: Vec<Value> = it.collect();
        if name.value == "set" {
            self.set(&args, raw)?;
            return Ok(None);
        }
        Ok(Some(Command {
            name,
            args,
            at: sp(raw.start, raw.end),
        }))
    }

    fn set(&mut self, args: &[Value], raw: &RawCommand) -> Res<()> {
        let [Value::Str(name), value] = args else {
            return Err(self.err(
                SDC0001,
                "`set` takes a variable name and a value",
                raw.start,
                raw.end,
            ));
        };
        if name.value == "sdc_version"
            && let Value::Str(v) = value
            && !known_version(&v.value)
        {
            {
                {
                    self.diags.push(
                        Diagnostic::warning(
                            SDC0012,
                            format!(
                                "unknown sdc_version `{}`; known versions are 1.1 to 2.1",
                                v.value
                            ),
                        )
                        .at(v.span.loc(self.file)),
                    );
                }
            }
        }
        self.vars.insert(name.value.clone(), value.clone());
        Ok(())
    }

    /// Evaluates one word. `depth` is the number of open brackets around it.
    fn word(&mut self, w: RawWord, depth: usize) -> Res<Value> {
        let (from, to) = w.body();
        let span = sp(w.start, w.end);
        if w.kind == Kind::Braced {
            let mut out = Vec::with_capacity(to - from);
            let mut i = from;
            while i < to {
                if self.src[i] == b'\\'
                    && let Some(n) = continuation_end(self.src, i, to)
                {
                    out.push(b' ');
                    i = n;
                    continue;
                }
                out.push(self.src[i]);
                i += 1;
            }
            let value = String::from_utf8(out).unwrap_or_default();
            return Ok(Value::Str(Spanned { value, span }));
        }
        self.subst(from, to, span, depth)
    }
}

impl Eval<'_> {
    /// The variable at `src[at..to]` (at `$`) and the offset after its name; `None` when the
    /// `$` is a plain character.
    fn variable(&mut self, at: usize, to: usize) -> Res<Option<(Value, usize)>> {
        let (name, end) = if self.src.get(at + 1) == Some(&b'{') && at + 1 < to {
            let Some(close) = (at + 2..to).find(|&j| self.src[j] == b'}') else {
                return Err(self.err(SDC0001, "unclosed `${`", at, to));
            };
            (self.text(at + 2, close).to_owned(), close + 1)
        } else {
            let mut j = at + 1;
            while j < to && (self.src[j].is_ascii_alphanumeric() || self.src[j] == b'_') {
                j += 1;
            }
            (self.text(at + 1, j).to_owned(), j)
        };
        if name.is_empty() && end == at + 1 {
            return Ok(None);
        }
        let Some(val) = self.vars.get(&name).cloned() else {
            return Err(self.err(
                SDC0007,
                format!("variable `{name}` is not defined"),
                at,
                end,
            ));
        };
        self.charge(val.weight(), at, end)?;
        Ok(Some((val, end)))
    }

    /// Substitutes `src[from..to]`, the body of a quoted or bare word.
    fn subst(&mut self, from: usize, to: usize, span: Span, depth: usize) -> Res<Value> {
        enum Part {
            Text(Vec<u8>),
            Val(Value, usize, usize),
        }
        let mut parts: Vec<Part> = Vec::new();
        let mut text: Vec<u8> = Vec::new();
        let mut i = from;
        while i < to {
            let b = self.src[i];
            match b {
                b'\\' if i + 1 < to => {
                    if let Some(n) = continuation_end(self.src, i, to) {
                        text.push(b' ');
                        i = n;
                        continue;
                    }
                    text.push(match self.src[i + 1] {
                        b'n' => b'\n',
                        b't' => b'\t',
                        b'r' => b'\r',
                        c => c,
                    });
                    i += 2;
                }
                b'$' => {
                    let Some((val, end)) = self.variable(i, to)? else {
                        text.push(b'$');
                        i += 1;
                        continue;
                    };
                    parts.push(Part::Text(std::mem::take(&mut text)));
                    parts.push(Part::Val(val, i, end));
                    i = end;
                }
                b'[' => {
                    let end = match bracket_end(self.src, self.file, i, to, depth) {
                        Ok(e) => e,
                        Err(d) => return Err(self.diag_err(d)),
                    };
                    let v = self.bracket(i, end, depth + 1)?;
                    parts.push(Part::Text(std::mem::take(&mut text)));
                    parts.push(Part::Val(v, i, end));
                    i = end;
                }
                _ => {
                    text.push(b);
                    i += 1;
                }
            }
            if text.len() + parts.len() > MAX_EXPANDED {
                self.charge(MAX_EXPANDED + 1, from, to)?;
            }
        }
        parts.push(Part::Text(text));
        let vals = parts.iter().filter(|p| matches!(p, Part::Val(..))).count();
        let texts_empty = parts
            .iter()
            .all(|p| matches!(p, Part::Val(..)) || matches!(p, Part::Text(t) if t.is_empty()));
        if vals == 1 && texts_empty {
            let v = parts.into_iter().find_map(|p| match p {
                Part::Val(v, _, _) => Some(v),
                Part::Text(_) => None,
            });
            if let Some(v) = v {
                return Ok(v.respan(span));
            }
            return Ok(Value::Str(Spanned {
                value: String::new(),
                span,
            }));
        }
        let mut out = String::new();
        for p in parts {
            match p {
                Part::Text(t) => out.push_str(&String::from_utf8_lossy(&t)),
                Part::Val(Value::Str(s), _, _) => out.push_str(&s.value),
                Part::Val(_, s, e) => {
                    return Err(self.err(
                        SDC0013,
                        "an object query or list cannot be part of a larger word",
                        s,
                        e,
                    ));
                }
            }
        }
        self.charge(out.len(), from, to)?;
        Ok(Value::Str(Spanned { value: out, span }))
    }

    /// Evaluates the bracket `src[open..end]` (`end` is after the `]`).
    fn bracket(&mut self, open: usize, end: usize, depth: usize) -> Res<Value> {
        let inner_end = end - 1;
        let mut scan = Scanner::new(self.src, self.file, open + 1, inner_end);
        let cmd = match scan.next_command(depth) {
            Ok(Some(c)) => c,
            Ok(None) => return Err(self.err(SDC0013, "empty bracket", open, end)),
            Err(d) => return Err(self.diag_err(d)),
        };
        match scan.next_command(depth) {
            Ok(None) => {}
            Ok(Some(_)) => {
                return Err(self.err(
                    SDC0013,
                    "a bracket holds one object query or `expr`",
                    open,
                    end,
                ));
            }
            Err(d) => return Err(self.diag_err(d)),
        }
        let first = cmd.words[0];
        let name = self.text(first.start, first.end).to_owned();
        let literal = first.kind == Kind::Bare && !name.contains(['$', '[', '\\']);
        let query = QUERIES.iter().find(|(n, _)| *n == name).map(|q| q.1);
        if !literal || (name != "expr" && query.is_none()) {
            return Err(self.err(
                SDC0013,
                format!("`{name}` is not allowed in brackets; only object queries and `expr` are"),
                open,
                end,
            ));
        }
        let mut args = Vec::new();
        let mut failed = false;
        for w in &cmd.words[1..] {
            match self.word(*w, depth) {
                Ok(v) => args.push(v),
                Err(Fail::Skip) => failed = true,
                Err(Fail::Abort) => return Err(Fail::Abort),
            }
        }
        if failed {
            return Err(Fail::Skip);
        }
        let whole = sp(open, end);
        match query {
            None => self
                .expr(&args, open, end)
                .map(|value| Value::Str(Spanned { value, span: whole })),
            Some(kind) => {
                let q = self.query(kind, &name, &args, open, end)?;
                Ok(Value::Objects(Spanned {
                    value: vec![ObjSpec::Query(q)],
                    span: whole,
                }))
            }
        }
    }

    /// Adds the patterns of the positional argument `arg` of a query.
    fn pattern(&mut self, arg: &Value, name: &str, is_get: bool, out: &mut Vec<String>) -> bool {
        let at = arg.span();
        let (from, to) = (at.start as usize, at.end as usize);
        if !is_get {
            self.err(SDC0001, format!("`{name}` takes no patterns"), from, to);
            return false;
        }
        let Value::Str(word) = arg else {
            self.err(SDC0013, "an object query cannot be a pattern", from, to);
            return false;
        };
        match split_list(word, self.file) {
            Ok(list) => {
                for item in list.value {
                    if let Value::Str(pat) = item {
                        out.push(pat.value);
                    }
                }
                true
            }
            Err(d) => {
                self.diags.push(d);
                false
            }
        }
    }

    fn query(
        &mut self,
        kind: QueryKind,
        name: &str,
        args: &[Value],
        open: usize,
        end: usize,
    ) -> Res<Query> {
        let mut out = Query {
            kind,
            patterns: Vec::new(),
            regexp: false,
            nocase: false,
            hierarchical: false,
            reg_clocks: Vec::new(),
            reg_result: None,
            at: src_span(open, end),
        };
        let is_get = matches!(
            kind,
            QueryKind::Ports
                | QueryKind::Pins
                | QueryKind::Cells
                | QueryKind::Nets
                | QueryKind::Clocks
        );
        let reg = kind == QueryKind::AllRegisters;
        let mut ok = true;
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let opt = match a {
                Value::Str(s) if s.value.len() > 1 && s.value.starts_with('-') => Some(s),
                _ => None,
            };
            let Some(opt_word) = opt else {
                ok &= self.pattern(a, name, is_get, &mut out.patterns);
                continue;
            };
            let (from, to) = (opt_word.span.start as usize, opt_word.span.end as usize);
            match opt_word.value.as_str() {
                "-regexp" if is_get => out.regexp = true,
                "-nocase" if is_get => out.nocase = true,
                "-hierarchical" if is_get => out.hierarchical = true,
                // Queries never print, so `-quiet` changes nothing.
                "-quiet" if is_get => {}
                "-cells" if reg => out.reg_result = Some(RegisterResult::Cells),
                "-data_pins" if reg => out.reg_result = Some(RegisterResult::DataPins),
                "-clock_pins" if reg => out.reg_result = Some(RegisterResult::ClockPins),
                "-output_pins" if reg => out.reg_result = Some(RegisterResult::OutputPins),
                "-clock" if reg => match it.next() {
                    None => {
                        self.err(SDC0001, "`-clock` needs a list of clocks", from, to);
                        ok = false;
                    }
                    Some(v) => match self.clock_names(v) {
                        Ok(n) => out.reg_clocks.extend(n),
                        Err(f) => {
                            if matches!(f, Fail::Abort) {
                                return Err(f);
                            }
                            ok = false;
                        }
                    },
                },
                other => {
                    self.err(
                        SDC0006,
                        format!("`{name}` has no option `{other}`"),
                        from,
                        to,
                    );
                    ok = false;
                }
            }
        }
        if is_get && out.patterns.is_empty() && ok {
            self.err(SDC0001, format!("`{name}` needs a pattern"), open, end);
            ok = false;
        }
        if ok { Ok(out) } else { Err(Fail::Skip) }
    }

    /// The clock names of `-clock`: a list of names, or `get_clocks` queries.
    fn clock_names(&mut self, val: &Value) -> Res<Vec<String>> {
        let at = val.span();
        let (from, to) = (at.start as usize, at.end as usize);
        match val {
            Value::Str(word) => match split_list(word, self.file) {
                Ok(list) => Ok(list
                    .value
                    .into_iter()
                    .filter_map(|val| match val {
                        Value::Str(item) => Some(item.value),
                        _ => None,
                    })
                    .collect()),
                Err(d) => Err(self.diag_err(d)),
            },
            Value::Objects(objs) => {
                let mut out = Vec::new();
                for x in &objs.value {
                    match x {
                        ObjSpec::Query(qry) if qry.kind == QueryKind::Clocks => {
                            out.extend(qry.patterns.iter().cloned());
                        }
                        ObjSpec::Name { text, .. } => out.push(text.clone()),
                        ObjSpec::Query(_) => {
                            return Err(self.err(
                                SDC0013,
                                "`-clock` takes clock names or `get_clocks`",
                                from,
                                to,
                            ));
                        }
                    }
                }
                Ok(out)
            }
            Value::List(_) => Err(self.err(
                SDC0013,
                "`-clock` takes clock names or `get_clocks`",
                from,
                to,
            )),
        }
    }

    fn expr(&mut self, args: &[Value], open: usize, end: usize) -> Res<String> {
        let mut text = String::new();
        for a in args {
            match a {
                Value::Str(s) => {
                    if !text.is_empty() {
                        text.push(' ');
                    }
                    text.push_str(&s.value);
                }
                _ => {
                    return Err(self.err(SDC0008, "`expr` takes numbers, not objects", open, end));
                }
            }
        }
        let mut p = ExprParser {
            s: text.as_bytes(),
            i: 0,
            vars: &self.vars,
        };
        match p.run() {
            Ok(v) => Ok(format!("{v}")),
            Err(ExprError::Limit) => {
                Err(self.err(SDC0009, "expression nested too deep", open, end))
            }
            Err(ExprError::Bad(m)) => Err(self.err(SDC0008, m, open, end)),
        }
    }
}

/// The end of the backslash-newline at `i`, if there is one.
fn continuation_end(src: &[u8], i: usize, end: usize) -> Option<usize> {
    let mut j = match (src.get(i + 1), src.get(i + 2)) {
        (Some(b'\n'), _) if i + 1 < end => i + 2,
        (Some(b'\r'), Some(b'\n')) if i + 2 < end => i + 3,
        _ => return None,
    };
    while j < end && matches!(src[j], b' ' | b'\t') {
        j += 1;
    }
    Some(j)
}

/// Versions 1.1 to 2.1: `1.<minor>` with minor at least 1, `2.0` and `2.1`.
fn known_version(v: &str) -> bool {
    let Some((maj, min)) = v.split_once('.') else {
        return false;
    };
    let (Ok(maj), Ok(min)) = (maj.parse::<u32>(), min.parse::<u32>()) else {
        return false;
    };
    match maj {
        1 => min >= 1,
        2 => min <= 1,
        _ => false,
    }
}

enum ExprError {
    Bad(String),
    Limit,
}

fn bad<T>(m: impl Into<String>) -> Result<T, ExprError> {
    Err(ExprError::Bad(m.into()))
}

struct ExprParser<'a> {
    s: &'a [u8],
    i: usize,
    vars: &'a HashMap<String, Value>,
}

impl ExprParser<'_> {
    fn run(&mut self) -> Result<f64, ExprError> {
        self.ws();
        if self.i >= self.s.len() {
            return bad("empty expression");
        }
        let v = self.sum(0)?;
        self.ws();
        if self.i < self.s.len() {
            return bad(format!(
                "`{}` is not part of a numeric expression",
                String::from_utf8_lossy(&self.s[self.i..])
            ));
        }
        Ok(v)
    }

    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }

    fn finite(v: f64) -> Result<f64, ExprError> {
        if v.is_finite() {
            // `-0` is `0`.
            Ok(if v == 0.0 { 0.0 } else { v })
        } else {
            bad("the result is not finite")
        }
    }

    fn sum(&mut self, depth: usize) -> Result<f64, ExprError> {
        let mut v = self.product(depth)?;
        while let Some(op @ (b'+' | b'-')) = self.peek() {
            self.i += 1;
            let r = self.product(depth)?;
            v = Self::finite(if op == b'+' { v + r } else { v - r })?;
        }
        Ok(v)
    }

    fn product(&mut self, depth: usize) -> Result<f64, ExprError> {
        let mut v = self.unary(depth)?;
        while let Some(op @ (b'*' | b'/')) = self.peek() {
            self.i += 1;
            let r = self.unary(depth)?;
            if op == b'/' && r == 0.0 {
                return bad("division by zero");
            }
            v = Self::finite(if op == b'*' { v * r } else { v / r })?;
        }
        Ok(v)
    }

    fn unary(&mut self, depth: usize) -> Result<f64, ExprError> {
        if depth >= MAX_DEPTH {
            return Err(ExprError::Limit);
        }
        match self.peek() {
            Some(b'-') => {
                self.i += 1;
                Self::finite(-self.unary(depth + 1)?)
            }
            Some(b'+') => {
                self.i += 1;
                self.unary(depth + 1)
            }
            Some(b'(') => {
                self.i += 1;
                let v = self.sum(depth + 1)?;
                if self.peek() != Some(b')') {
                    return bad("missing `)`");
                }
                self.i += 1;
                Ok(v)
            }
            Some(b'$') => self.var(),
            Some(c) if c.is_ascii_digit() || c == b'.' => self.number(),
            Some(_) => bad(format!(
                "`{}` is not a number",
                String::from_utf8_lossy(&self.s[self.i..])
            )),
            None => bad("the expression ends early"),
        }
    }

    fn number(&mut self) -> Result<f64, ExprError> {
        let start = self.i;
        let mut i = start;
        while i < self.s.len() && (self.s[i].is_ascii_digit() || self.s[i] == b'.') {
            i += 1;
        }
        if matches!(self.s.get(i), Some(b'e' | b'E')) {
            let mut j = i + 1;
            if matches!(self.s.get(j), Some(b'+' | b'-')) {
                j += 1;
            }
            if self.s.get(j).is_some_and(u8::is_ascii_digit) {
                while j < self.s.len() && self.s[j].is_ascii_digit() {
                    j += 1;
                }
                i = j;
            }
        }
        self.i = i;
        parse_number(&String::from_utf8_lossy(&self.s[start..i]))
    }

    fn var(&mut self) -> Result<f64, ExprError> {
        let rest = &self.s[self.i + 1..];
        let (name, used) = if rest.first() == Some(&b'{') {
            match rest.iter().position(|&b| b == b'}') {
                Some(c) => (String::from_utf8_lossy(&rest[1..c]).into_owned(), c + 2),
                None => return bad("unclosed `${`"),
            }
        } else {
            let n = rest
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                .count();
            (String::from_utf8_lossy(&rest[..n]).into_owned(), n + 1)
        };
        self.i += used;
        match self.vars.get(&name) {
            None => bad(format!("variable `{name}` is not defined")),
            Some(Value::Str(s)) => {
                let t = s.value.trim();
                let (neg, digits) = match t.as_bytes().first() {
                    Some(b'-') => (true, &t[1..]),
                    Some(b'+') => (false, &t[1..]),
                    _ => (false, t),
                };
                let v = parse_number(digits)
                    .or_else(|_| bad(format!("variable `{name}` is not a number")))?;
                Self::finite(if neg { -v } else { v })
            }
            Some(_) => bad(format!("variable `{name}` is not a number")),
        }
    }
}

/// A decimal number as `123`, `1.5`, `.5`, `5.` or with an exponent; never `inf` or `nan`.
fn parse_number(t: &str) -> Result<f64, ExprError> {
    let (mant, _) = t.split_once(['e', 'E']).unwrap_or((t, ""));
    let digits = mant.bytes().filter(u8::is_ascii_digit).count();
    let dots = mant.bytes().filter(|&b| b == b'.').count();
    if digits == 0
        || dots > 1
        || !t
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        return bad(format!("`{t}` is not a number"));
    }
    match t.parse::<f64>() {
        Ok(v) if v.is_finite() => Ok(v),
        Ok(_) => bad(format!("`{t}` is not finite")),
        Err(_) => bad(format!("`{t}` is not a number")),
    }
}

#[cfg(test)]
#[allow(clippy::many_single_char_names)]
mod tests {
    use super::*;
    use crate::codes::{SDC0001, SDC0007, SDC0008, SDC0009, SDC0012, SDC0013};
    use sc_db::constraints::{Query, QueryKind, RegisterResult};

    fn run(s: &str) -> (Vec<Command>, Vec<Diagnostic>) {
        let (c, d) = eval(s.as_bytes(), "t.sdc");
        for d in &d {
            assert!(!d.locations.is_empty(), "{d:?}");
            for loc in &d.locations {
                crate::span::assert_location_in_bounds(loc, "t.sdc", s.len());
            }
        }
        (c, d)
    }
    fn codes(d: &[Diagnostic]) -> Vec<&str> {
        d.iter().map(|d| d.code.as_str()).collect()
    }
    fn s(v: &Value) -> &str {
        match v {
            Value::Str(x) => &x.value,
            other => panic!("not a string: {other:?}"),
        }
    }
    fn q(v: &Value) -> &Query {
        match v {
            Value::Objects(o) => match o.value.as_slice() {
                [ObjSpec::Query(q)] => q,
                other => panic!("not one query: {other:?}"),
            },
            other => panic!("not objects: {other:?}"),
        }
    }

    #[test]
    fn words_braces_quotes() {
        let src = "cmd a {b c} \"d $x\" [get_ports {p1 p2}]";
        let (c, d) = run(&format!("set x 7\n{src}"));
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(c.len(), 1);
        let c = &c[0];
        assert_eq!(c.name.value, "cmd");
        assert_eq!(c.args.len(), 4);
        assert_eq!(s(&c.args[0]), "a");
        assert_eq!(s(&c.args[1]), "b c");
        assert_eq!(s(&c.args[2]), "d 7");
        let q = q(&c.args[3]);
        assert_eq!(q.kind, QueryKind::Ports);
        assert_eq!(q.patterns, vec!["p1".to_owned(), "p2".to_owned()]);
        let base = "set x 7\n".len();
        let Value::Str(b) = &c.args[1] else { panic!() };
        assert_eq!(
            (b.span.start as usize, b.span.end as usize),
            (base + 6, base + 11)
        );
        let Value::Objects(o) = &c.args[3] else {
            panic!()
        };
        let at = src.find('[').unwrap() + base;
        assert_eq!(o.span.start as usize, at);
        assert_eq!(o.span.end as usize, base + src.len());
        assert_eq!(q.at.start as usize, at);
        assert_eq!(c.at.start as usize, base);
        assert_eq!(c.at.end as usize, base + src.len());
    }

    #[test]
    fn continuation_and_comments() {
        let (c, d) = run("# top\ncmd a \\\n   b ; cmd2 c # not a comment\n  # indented\ncmd3");
        assert!(d.is_empty(), "{d:?}");
        let names: Vec<_> = c.iter().map(|c| c.name.value.as_str()).collect();
        assert_eq!(names, ["cmd", "cmd2", "cmd3"]);
        assert_eq!(c[0].args.len(), 2);
        assert_eq!(s(&c[0].args[1]), "b");
        assert_eq!(c[1].args.len(), 5);
        assert_eq!(s(&c[1].args[1]), "#");
    }

    #[test]
    fn set_and_substitute() {
        let (c, d) = run("set p 2.5; set_load $p [get_ports o]\nset_load ${p}x y");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(c.len(), 2);
        assert_eq!(s(&c[0].args[0]), "2.5");
        assert_eq!(s(&c[1].args[0]), "2.5x");
    }

    #[test]
    fn variables_hold_objects() {
        let (c, d) = run(
            "set ins [all_inputs]\nset_input_delay 1 $ins\nset r [all_registers -clock {a} -data_pins]\nx $r",
        );
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(c.len(), 2);
        assert_eq!(q(&c[0].args[1]).kind, QueryKind::AllInputs);
        let r = q(&c[1].args[0]);
        assert_eq!(r.kind, QueryKind::AllRegisters);
        assert_eq!(r.reg_clocks, vec!["a".to_owned()]);
        assert_eq!(r.reg_result, Some(RegisterResult::DataPins));
        // The query keeps the span of the bracket where it was written.
        assert_eq!(q(&c[0].args[1]).at.start, 8);
    }

    #[test]
    fn query_options() {
        let (c, d) = run(
            "x [get_pins -regexp -nocase -hierarchical -quiet {a/* b}] [get_clocks c]\ny [get_cells -bogus a]\nz [get_nets]\nw [all_registers -clock [get_clocks {c1}] -cells]",
        );
        assert_eq!(codes(&d), ["SDC0006", "SDC0001"]);
        assert_eq!(c.len(), 2);
        let p = q(&c[0].args[0]);
        assert!(p.regexp && p.nocase && p.hierarchical);
        assert_eq!(p.patterns, vec!["a/*".to_owned(), "b".to_owned()]);
        let r = q(&c[1].args[0]);
        assert_eq!(r.reg_clocks, vec!["c1".to_owned()]);
        assert_eq!(r.reg_result, Some(RegisterResult::Cells));
    }

    #[test]
    fn expr_arithmetic() {
        let (c, d) = run(
            "set p 2.5\nx [expr {2 * $p + 1}] [expr {(1 + 2) * -3}] [expr 7 / 2] [expr {-0.0}] [expr {1e3}] [expr {0.1 + 0.2}]",
        );
        assert!(d.is_empty(), "{d:?}");
        let v: Vec<_> = c[0].args.iter().map(s).collect();
        assert_eq!(v, ["6", "-9", "3.5", "0", "1000", "0.30000000000000004"]);
    }

    #[test]
    fn expr_rejects_non_finite() {
        let src = "a [expr {1 / 0}]\nb [expr {1e999}]\nc [expr {-abc}]\nd [expr {1e308 * 10}]\ne [expr {}]\nf [expr {0 / 0}]\ng ok";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0008"; 6]);
        for d in &d {
            assert_eq!(d.code, SDC0008);
            assert!(!d.locations.is_empty(), "{d:?}");
        }
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].name.value, "g");
    }

    #[test]
    fn forbidden_tcl_has_spans() {
        let src = "set l 1\na [lindex $l 0]\nb \"[foreach x {1 2} {y}]\"\nc [proc x {} {}]\ncreate_clock -period 1 clk\n";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0013"; 3]);
        assert_eq!(d[0].code, SDC0013);
        match &d[0].locations[..] {
            [sc_api::diag::Location::Span { start, end, .. }] => {
                assert_eq!(&src[*start as usize..*end as usize], "[lindex $l 0]");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].name.value, "create_clock");
    }

    #[test]
    fn undefined_variable() {
        let (c, d) = run("a $nope\nb ${nope2}\nc ok");
        assert_eq!(codes(&d), ["SDC0007", "SDC0007"]);
        assert_eq!(d[0].code, SDC0007);
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn nesting_limit() {
        let deep = |n: usize| format!("x {}1{}", "[expr ".repeat(n), "]".repeat(n));
        let (c, d) = run(&deep(64));
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(s(&c[0].args[0]), "1");
        let (c, d) = run(&format!("{}\nok", deep(65)));
        assert_eq!(codes(&d), ["SDC0009"]);
        assert_eq!(d[0].code, SDC0009);
        assert!(c.iter().all(|c| c.name.value != "x"));
        let (_, d) = run(&format!("x {}{}", "{".repeat(65), "}".repeat(65)));
        assert_eq!(codes(&d), ["SDC0009"]);
        let (_, d) = run(&format!("x [expr {}1{}]", "(".repeat(65), ")".repeat(65)));
        assert_eq!(codes(&d), ["SDC0009"]);
    }

    #[test]
    fn unclosed_delimiters() {
        for src in ["x {a", "x \"a", "x [expr 1", "x a\ny {b\nc"] {
            let (_, d) = run(src);
            assert_eq!(codes(&d), ["SDC0001"], "{src}");
            assert_eq!(d[0].code, SDC0001);
        }
        let (_, d) = run("x {a}b");
        assert_eq!(codes(&d), ["SDC0001"]);
    }

    #[test]
    fn sdc_version() {
        for v in ["1.1", "1.2", "2.0", "2.1"] {
            let (c, d) = run(&format!("set sdc_version {v}"));
            assert!(c.is_empty() && d.is_empty(), "{v}: {c:?} {d:?}");
        }
        for v in ["1.0", "2.2", "3.0", "x"] {
            let (c, d) = run(&format!("set sdc_version {v}"));
            assert!(c.is_empty(), "{c:?}");
            assert_eq!(codes(&d), ["SDC0012"], "{v}");
            assert_eq!(d[0].code, SDC0012);
        }
    }

    #[test]
    fn list_limit() {
        let ok = "a ".repeat(1 << 20);
        let (_, d) = run(&format!("x [get_ports {{{ok}}}]"));
        assert!(d.is_empty(), "{d:?}");
        let (_, d) = run(&format!("x [get_ports {{{ok}a}}]"));
        assert_eq!(codes(&d), ["SDC0009"]);
    }

    #[test]
    fn expansion_is_bounded() {
        // Doubling a string 40 times must stop, not allocate terabytes.
        let mut src = String::from("set a xxxxxxxxxxxxxxxx\n");
        for _ in 0..40 {
            src.push_str("set a \"$a$a\"\n");
        }
        src.push_str("after 1\n");
        let (c, d) = run(&src);
        assert_eq!(codes(&d), ["SDC0009"]);
        assert!(c.is_empty(), "{c:?}");
    }

    #[test]
    fn non_utf8_is_an_error() {
        let (c, d) = eval(b"x \xff", "t.sdc");
        assert!(c.is_empty(), "{c:?}");
        assert_eq!(codes(&d), ["SDC0001"]);
    }
}
