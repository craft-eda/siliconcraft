//! The evaluator: SDC text to commands with evaluated words.
//!
//! The subset is: words in braces, quotes and bare; `set name value` with `$name`
//! substitution; brackets that hold one object query, one `list` or one numeric `expr`.
//! Anything else is an error with a span, and evaluation goes on at the next command.

use super::constructs::{Expanded, expand_option, find};
use super::ports::PortNames;
use super::scan::{Kind, RawCommand, RawWord, Scanner, braced_end, bracket_end, continuation};
use super::scope::{DEFAULT_SEP, SEPARATORS, Scope, flat_name, model_name};
use crate::codes::{
    SDC0001, SDC0002, SDC0003, SDC0005, SDC0006, SDC0007, SDC0008, SDC0009, SDC0010, SDC0011,
    SDC0012, SDC0013, SDC0014, SDC0016, SDC0017, SDC0018, SDC0022, SDC0024, SDC0025, SDC0026,
};
use crate::coverage::Support;
use crate::{MAX_DEPTH, Span, Spanned, check_len};
use sc_api::diag::{Code, Diagnostic};
use sc_core::hier_name::{self, Form, HierPath};
use sc_db::constraints::{ObjSpec, Query, QueryKind, RegisterResult, SrcSpan};
use std::collections::HashMap;
use std::rc::Rc;

/// The most elements one list may have.
const MAX_LIST: usize = 1 << 20;

/// The most bytes one file may copy out of variables. A small file can use a variable many
/// times, so this bounds the memory it can make. Literal text is not counted: it is
/// bounded by the file size.
const MAX_EXPANDED: usize = 1 << 26;

/// The message for a collection that touches other text in one word.
const JOINED: &str = "a collection in a word must be separated from the other text by white space";

/// What one level of an instance path costs besides its text: its `String` header.
const LEVEL_COST: usize = 32;

/// The message for a variable name that has a namespace.
const NAMESPACED: &str = "namespaced variables are not supported";

/// The longest text an `expr` reads as a variable's number.
const MAX_NUMBER_LEN: usize = 64;

/// The object queries allowed in brackets.
const QUERIES: [(&str, QueryKind); 11] = [
    ("get_ports", QueryKind::Ports),
    ("get_pins", QueryKind::Pins),
    ("get_cells", QueryKind::Cells),
    ("get_nets", QueryKind::Nets),
    ("get_clocks", QueryKind::Clocks),
    ("all_inputs", QueryKind::AllInputs),
    ("all_outputs", QueryKind::AllOutputs),
    ("all_registers", QueryKind::AllRegisters),
    ("current_design", QueryKind::Design),
    ("get_clock", QueryKind::Clocks),
    ("load_of", QueryKind::LibPin),
];

/// What the options of one query have set so far.
#[derive(Default)]
struct Seen {
    /// The result option of `all_registers`, which excludes the others.
    result: Option<String>,
    /// The separator of this query alone (`-hsc`).
    hsc: Option<char>,
    /// `-of_objects` was given.
    of_objects: bool,
}

/// A piece of a word that has substitutions: text, or the value of a variable or bracket.
enum Part {
    Text(Vec<u8>),
    Val(Value),
}

/// An evaluated word.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// A string. A numeric word is a string too; command parsers convert.
    Str(Spanned<String>),
    /// The result of an object query: one [`Query`], not the objects it names.
    Objects(Spanned<Vec<ObjSpec>>),
}

impl Value {
    /// Where the value was written.
    #[must_use]
    pub fn span(&self) -> Span {
        match self {
            Value::Str(s) => s.span,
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
            Value::Objects(o) => Value::Objects(Spanned {
                value: o.value,
                span,
            }),
        }
    }

    /// What copying the value costs: its bytes, with a fixed price per query.
    fn weight(&self) -> usize {
        match self {
            Value::Str(s) => s.value.len(),
            Value::Objects(o) => o.value.iter().map(object_weight).sum(),
        }
    }
}

/// What copying one object costs: its bytes, with a fixed price per query and per name.
fn object_weight(o: &ObjSpec) -> usize {
    match o {
        ObjSpec::Query(q) => {
            64 + q
                .patterns
                .iter()
                .chain(&q.reg_clocks)
                .chain(&q.reg_rise_clocks)
                .chain(&q.reg_fall_clocks)
                .map(String::len)
                .sum::<usize>()
                + q.filter.as_ref().map_or(0, String::len)
                + q.of_objects
                    .iter()
                    .chain(&q.objects)
                    .map(object_weight)
                    .sum::<usize>()
        }
        ObjSpec::Name { text, .. } => 16 + text.len(),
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
    /// The current instance and hierarchy separator in force at the command.
    pub scope: Rc<Scope>,
}

/// Text that the scanner already checked is UTF-8: every range ends at an ASCII delimiter.
fn utf8(bytes: &[u8]) -> &str {
    match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => unreachable!("a range of checked UTF-8 split a character: {e}"),
    }
}

/// Splits a Tcl list into its elements, each with its span. `src` is the text `word` was read
/// from.
///
/// An element of a braced word written in `src` has its exact span; text that came from a
/// variable or a substitution keeps the span of the whole word.
/// # Errors
///
/// `SDC0009` for more than 1048576 elements; `SDC0001` for an unclosed brace or quote.
pub fn split_list(
    src: &[u8],
    word: &Spanned<String>,
    file: &str,
) -> Result<Vec<Spanned<String>>, Diagnostic> {
    let at = |code: Code, msg: &str| Diagnostic::new(code, msg).at(word.span.loc(file));
    // A word that starts with `{` is braced; if the text is the body unchanged, offsets map.
    let base = (src.get(word.span.start as usize) == Some(&b'{')
        && (word.span.end - word.span.start) as usize == word.value.len() + 2)
        .then_some(word.span.start as usize + 1);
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
                let end = braced_end(b, file, i, b.len(), 0)
                    .map_err(|d| at(d.code().clone(), &d.message))?;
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
        let span = base.map_or(word.span, |base| Span::from_range(base + from, base + to));
        out.push(Spanned {
            value: word.value[from..to].to_owned(),
            span,
        });
        i = next;
    }
    Ok(out)
}

/// Why evaluation of the current command stopped.
enum Fail {
    /// The command has an error, already reported; go on with the next.
    Skip,
    /// A limit that makes going on unsafe; stop the file.
    Abort,
}

type Res<T> = Result<T, Fail>;

fn sp(start: usize, end: usize) -> Span {
    Span::from_range(start, end)
}

fn src_span(start: usize, end: usize) -> SrcSpan {
    let s = sp(start, end);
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
    /// The current instance and the hierarchy separator.
    scope: Rc<Scope>,
    /// The ports of the top module, when the caller has them.
    ports: Option<&'a PortNames>,
    /// What is left of the matching budget for the size of collections.
    steps: u64,
    /// The commands the flow leaves out, and which of them were found.
    skips: &'a [Skip],
    skipped: Vec<bool>,
    /// A byte offset and the line it is on, to count lines from.
    line_at: (usize, usize),
}

/// The pattern matching steps one file may spend on the size of collections.
const MAX_STEPS: u64 = 1 << 26;

/// Evaluates `src`; `file` names it in diagnostics.
///
/// Keeps going after an error at the next command, so one run reports every problem. The
/// caller treats any error as failure.
#[must_use]
pub fn eval(src: &[u8], file: &str) -> (Vec<Command>, Vec<Diagnostic>) {
    eval_with(src, file, None)
}

/// [`eval`] with the ports of the top module, which `sizeof_collection` counts.
#[must_use]
pub fn eval_with(
    src: &[u8],
    file: &str,
    ports: Option<&PortNames>,
) -> (Vec<Command>, Vec<Diagnostic>) {
    eval_in(src, file, ports, &mut Vars::new())
}

/// The variables of a script that are text: the name and the value. The flow gives the ones the
/// files read and do not set (the tool name, for example), and the variables that a file sets
/// are the ones the next file starts with.
pub type Vars = std::collections::BTreeMap<String, String>;

/// [`eval_with`] with variables that are set before the first command. At the end `vars` holds
/// the variables of the script that are text, so a second script starts with them.
#[must_use]
pub fn eval_in(
    src: &[u8],
    file: &str,
    ports: Option<&PortNames>,
    vars: &mut Vars,
) -> (Vec<Command>, Vec<Diagnostic>) {
    eval_skipping(src, file, ports, vars, &[])
}

/// A command of a file that the flow leaves out: the line it starts on and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skip {
    /// The line the command starts on, from 1.
    pub line: u32,
    /// Why the flow leaves it out.
    pub reason: String,
}

/// [`eval_in`] that leaves out the commands of `skips`. A skipped command is not read and gives
/// the warning `SDC0024` with its line and reason; a skip whose line is not the start of a
/// command of the script is `SDC0025`.
#[must_use]
pub fn eval_skipping(
    src: &[u8],
    file: &str,
    ports: Option<&PortNames>,
    vars: &mut Vars,
    skips: &[Skip],
) -> (Vec<Command>, Vec<Diagnostic>) {
    if let Err(d) = check_len(src, file) {
        return (Vec::new(), vec![d]);
    }
    if let Err(e) = std::str::from_utf8(src) {
        let at = e.valid_up_to();
        let d = Diagnostic::new(SDC0001, "the input is not valid UTF-8").at(sp(
            at,
            at + e.error_len().unwrap_or(1),
        )
        .loc(file));
        return (Vec::new(), vec![d]);
    }
    let mut ev = Eval {
        src,
        file,
        vars: vars
            .iter()
            .map(|(k, v)| {
                (
                    k.clone(),
                    Value::Str(Spanned {
                        value: v.clone(),
                        span: Span::from_range(0, 0),
                    }),
                )
            })
            .collect(),
        diags: Vec::new(),
        spent: 0,
        scope: Rc::new(Scope::default()),
        ports,
        steps: MAX_STEPS,
        skips,
        skipped: vec![false; skips.len()],
        line_at: (0, 1),
    };
    let mut cmds = Vec::new();
    // An abort has reported itself and stops the file.
    let _ = ev.script(0, src.len(), &mut cmds);
    for (s, done) in skips.iter().zip(&ev.skipped) {
        if !done {
            let msg = format!(
                "the line {} is not the start of a command, so the skip `{}` has nothing to skip",
                s.line, s.reason
            );
            ev.diags
                .push(Diagnostic::new(SDC0025, msg).at(sp(0, 0).loc(file)));
        }
    }
    vars.clear();
    for (k, v) in &ev.vars {
        if let Value::Str(s) = v {
            vars.insert(k.clone(), s.value.clone());
        }
    }
    (cmds, ev.diags)
}

impl<'a> Eval<'a> {
    fn text(&self, start: usize, end: usize) -> &str {
        utf8(&self.src[start..end])
    }

    fn err(&mut self, code: Code, msg: impl Into<String>, start: usize, end: usize) -> Fail {
        self.diags
            .push(Diagnostic::new(code, msg).at(sp(start, end).loc(self.file)));
        Fail::Skip
    }

    fn err_at(&mut self, code: Code, msg: impl Into<String>, at: Span) -> Fail {
        self.err(code, msg, at.start as usize, at.end as usize)
    }

    fn charge(&mut self, n: usize, start: usize, end: usize) -> Res<()> {
        self.spent = self.spent.saturating_add(n);
        if self.spent > MAX_EXPANDED {
            self.err(
                SDC0009,
                "variables and instance paths were copied more often than the reader allows",
                start,
                end,
            );
            return Err(Fail::Abort);
        }
        Ok(())
    }

    fn diag_err(&mut self, d: Diagnostic) -> Fail {
        self.diags.push(d);
        Fail::Skip
    }

    fn split(&self, word: &Spanned<String>) -> Result<Vec<Spanned<String>>, Diagnostic> {
        split_list(self.src, word, self.file)
    }

    /// Runs the commands in `src[from..to]`.
    fn script(&mut self, from: usize, to: usize, out: &mut Vec<Command>) -> Res<()> {
        let mut scan = Scanner::new(self.src, self.file, from, to);
        loop {
            match scan.next_command(0) {
                Ok(Some(raw)) => {
                    if self.skip(&raw) {
                        continue;
                    }
                    let first = raw.words[0];
                    let is_if = match self.word_text(first) {
                        Ok(t) => t.as_deref() == Some("if"),
                        Err(Fail::Abort) => return Err(Fail::Abort),
                        // The word reported its error; the command is dropped.
                        Err(Fail::Skip) => continue,
                    };
                    let r = if is_if {
                        self.if_command(&raw, out).map(|()| None)
                    } else {
                        self.command(&raw)
                    };
                    match r {
                        Ok(Some(c)) => out.push(c),
                        Ok(None) | Err(Fail::Skip) => {}
                        Err(Fail::Abort) => return Err(Fail::Abort),
                    }
                }
                Ok(None) => return Ok(()),
                Err(d) => self.diags.push(d),
            }
        }
    }

    /// Whether the flow leaves `raw` out; the warning is given here.
    fn skip(&mut self, raw: &RawCommand) -> bool {
        if self.skips.is_empty() {
            return false;
        }
        // The line of the command, counted from the last one that was asked for.
        let (mut at, mut line) = self.line_at;
        if raw.start < at {
            (at, line) = (0, 1);
        }
        line += self.src[at..raw.start].split(|b| *b == b'\n').count() - 1;
        self.line_at = (raw.start, line);
        let Some(i) = self.skips.iter().position(|s| s.line as usize == line) else {
            return false;
        };
        self.skipped[i] = true;
        let msg = format!(
            "the command on line {line} is left out by the flow: {}",
            self.skips[i].reason
        );
        let payload = serde_json::json!({"line": line, "reason": self.skips[i].reason});
        self.diags.push(
            Diagnostic::new(SDC0024, msg)
                .at(sp(raw.start, raw.end).loc(self.file))
                .with_payload(payload),
        );
        true
    }

    /// The text of a word that is a string once substituted (`if`, `"if"`, `{if}`, `\if` and
    /// `$c` with `c` set to `if` are the same word); `None` for an object. The text of a word
    /// with nothing to substitute is not copied.
    fn word_text(&mut self, w: RawWord) -> Res<Option<String>> {
        let (from, to) = w.body();
        let plain = w.kind == Kind::Braced
            || !self.src[from..to]
                .iter()
                .any(|b| matches!(b, b'$' | b'[' | b'\\'));
        if plain {
            return Ok(Some(self.text(from, to).to_owned()));
        }
        Ok(match self.word(w, 0)? {
            Value::Str(s) => Some(s.value),
            Value::Objects(_) => None,
        })
    }

    /// `if cond ?then? body ?elseif cond ?then? body ...? ?else? ?body?`. Conditions and
    /// bodies are in braces. Only the first branch whose condition holds is run, and the
    /// conditions after it are not evaluated.
    fn if_command(&mut self, raw: &RawCommand, out: &mut Vec<Command>) -> Res<()> {
        let w = &raw.words;
        let mut chosen: Option<(usize, usize)> = None;
        let mut i = 1;
        let keyword = |me: &mut Self, i: usize, kw: &str| -> bool {
            match w.get(i) {
                Some(x) => matches!(me.word_text(*x), Ok(Some(t)) if t == kw),
                None => false,
            }
        };
        loop {
            let Some(cond) = w.get(i).copied() else {
                return Err(self.err(SDC0010, "`if` needs a condition", raw.start, raw.end));
            };
            if cond.kind != Kind::Braced {
                let msg = "the condition of `if` must be in braces";
                return Err(self.err(SDC0005, msg, cond.start, cond.end));
            }
            let holds = if chosen.is_none() {
                self.condition(cond)?
            } else {
                false
            };
            i += 1;
            if keyword(self, i, "then") {
                i += 1;
            }
            let Some(body) = w.get(i).copied() else {
                let msg = "`if` needs a body after the condition";
                return Err(self.err(SDC0010, msg, raw.start, raw.end));
            };
            if body.kind != Kind::Braced {
                let msg = "the body of `if` must be in braces";
                return Err(self.err(SDC0005, msg, body.start, body.end));
            }
            if holds {
                chosen = Some(body.body());
            }
            i += 1;
            if keyword(self, i, "elseif") {
                i += 1;
                continue;
            }
            break;
        }
        if let Some(first) = w.get(i).copied() {
            let body = if keyword(self, i, "else") {
                i += 1;
                w.get(i).copied()
            } else {
                Some(first)
            };
            let Some(body) = body else {
                return Err(self.err(SDC0010, "`else` needs a body", first.start, first.end));
            };
            if body.kind != Kind::Braced {
                let msg = "the body of `if` must be in braces";
                return Err(self.err(SDC0005, msg, body.start, body.end));
            }
            if chosen.is_none() {
                chosen = Some(body.body());
            }
            i += 1;
            if let Some(extra) = w.get(i) {
                let msg = "`if` takes nothing after the else body";
                return Err(self.err(SDC0014, msg, extra.start, extra.end));
            }
        }
        match chosen {
            Some((from, to)) => self.script(from, to, out),
            None => Ok(()),
        }
    }

    /// The truth of the braced condition `cond`, read as Tcl reads an `expr` in braces:
    /// `$name` and `[command]` are operands, one value each, that are read when they are
    /// reached (the side of `&&` or `||` that is not needed is only parsed).
    fn condition(&mut self, cond: RawWord) -> Res<bool> {
        let (from, to) = cond.body();
        let src: &'a [u8] = self.src;
        let v = self.eval_expr(&src[from..to], Some(from), cond.start, cond.end)?;
        v.to_bool()
            .map_err(|e| self.expr_fail(e, cond.start, cond.end))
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
        let Some(Value::Str(mut name)) = it.next() else {
            return Err(self.err(SDC0005, "a command name must be text", raw.start, raw.end));
        };
        let args: Vec<Value> = it.collect();
        // `set_clock_sense` is a spelling of `set_sense`.
        if name.value == "set_clock_sense" {
            "set_sense".clone_into(&mut name.value);
        }
        if name.value != "current_design" && QUERIES.iter().any(|(q, _)| *q == name.value) {
            let msg = format!(
                "`{}` is an object query and only works inside brackets",
                name.value
            );
            return Err(self.err_at(SDC0002, msg, name.span));
        }
        if ["expr", "list", "sizeof_collection", "add_to_collection"].contains(&name.value.as_str())
        {
            let msg = format!("`{}` is only allowed inside brackets", name.value);
            return Err(self.err_at(SDC0002, msg, name.span));
        }
        if name.value == "set" {
            self.set(&args, raw)?;
            return Ok(None);
        }
        if name.value == "append_to_collection" {
            self.append_to_collection(&args, raw)?;
            return Ok(None);
        }
        if name.value == "current_instance" {
            self.current_instance(&args, raw)?;
            return Ok(None);
        }
        if name.value == "set_hierarchy_separator" {
            self.hierarchy_separator(&args, raw)?;
            return Ok(None);
        }
        Ok(Some(Command {
            name,
            args,
            at: sp(raw.start, raw.end),
            scope: Rc::clone(&self.scope),
        }))
    }

    fn set(&mut self, args: &[Value], raw: &RawCommand) -> Res<()> {
        let (name, value) = match args {
            [] | [_] => {
                return Err(self.err(
                    SDC0010,
                    "`set` takes a variable name and a value",
                    raw.start,
                    raw.end,
                ));
            }
            [name, value] => (name, value),
            [_, _, extra, ..] => {
                return Err(self.err_at(
                    SDC0014,
                    "`set` takes only a name and a value",
                    extra.span(),
                ));
            }
        };
        let Value::Str(name) = name else {
            return Err(self.err_at(SDC0005, "a variable name must be text", name.span()));
        };
        if name.value == "sdc_version" {
            self.check_version(value);
        }
        self.vars.insert(name.value.clone(), value.clone());
        Ok(())
    }

    /// `current_instance [instance]`: a name is relative to the current instance, a `get_cells`
    /// query is already so, and no argument returns to the top (SDC 2.2, p12 and p15).
    fn current_instance(&mut self, args: &[Value], raw: &RawCommand) -> Res<()> {
        let levels = match args {
            [] => HierPath::root(),
            [one] => self.instance_levels(one)?,
            [_, extra, ..] => {
                let msg = "`current_instance` takes one instance";
                return Err(self.err_at(SDC0014, msg, extra.span()));
            }
        };
        let bytes: usize = levels.segments().map(|l| l.len() + LEVEL_COST).sum();
        self.charge(bytes, raw.start, raw.end)?;
        self.scope = Rc::new(Scope {
            instance: levels,
            sep: self.scope.sep,
        });
        Ok(())
    }

    /// The levels of the instance that `current_instance` names, from the top.
    fn instance_levels(&mut self, arg: &Value) -> Res<HierPath> {
        let (path, span, relative) = match arg {
            Value::Str(w) => {
                // Charge before any split: a long path must stop at the budget, not after it.
                self.charge(w.value.len(), w.span.start as usize, w.span.end as usize)?;
                let items = match self.split(w) {
                    Ok(items) => items,
                    Err(d) => return Err(self.diag_err(d)),
                };
                let text = match items.as_slice() {
                    [one] => one.value.clone(),
                    [] => String::new(),
                    [_, _, ..] => {
                        let msg = format!(
                            "`current_instance` takes one instance, not a list of {}",
                            items.len()
                        );
                        return Err(self.err_at(SDC0014, msg, w.span));
                    }
                };
                match model_name(&text, self.scope.sep) {
                    Ok(p) => (p, w.span, true),
                    Err(msg) => return Err(self.err_at(SDC0017, msg, w.span)),
                }
            }
            Value::Objects(o) => match o.value.as_slice() {
                [ObjSpec::Query(q)]
                    if q.kind == QueryKind::Cells
                        && q.patterns.len() == 1
                        && !(q.regexp || q.nocase || q.hierarchical) =>
                {
                    (q.patterns[0].clone(), o.span, false)
                }
                _ => {
                    let msg = "`current_instance` takes an instance name or one `get_cells` \
                               query with one name and no flags";
                    return Err(self.err_at(SDC0005, msg, o.span));
                }
            },
        };
        // The cost of the levels, known before any is built.
        let count = hier_name::split(&path).count().max(1);
        let kept = if relative {
            self.scope.instance.segments().count()
        } else {
            0
        };
        let cost = path.len() + (count + kept) * LEVEL_COST;
        self.charge(cost, span.start as usize, span.end as usize)?;
        // The empty text is one empty level, which is refused below.
        let pieces: Vec<&str> = if path.is_empty() {
            vec![""]
        } else {
            hier_name::split(&path).collect()
        };
        for level in pieces {
            let why = if level.is_empty() {
                "an empty hierarchy level"
            } else if level.contains(['*', '?']) {
                "a wildcard"
            } else if level == "." || level == ".." {
                "`.` and `..`, which are not instance names"
            } else {
                continue;
            };
            let shown: String = path.chars().take(60).collect();
            let msg =
                format!("`current_instance` needs a plain instance name, not {why} in `{shown}`");
            return Err(self.err_at(SDC0005, msg, span));
        }
        let prefix = if relative {
            self.scope.instance.as_flat()
        } else {
            ""
        };
        match HierPath::parse(Form::Flat, &hier_name::join_flat(prefix, &path)) {
            Ok(levels) => Ok(levels),
            Err(e) => Err(self.err_at(SDC0005, format!("`current_instance`: {e}"), span)),
        }
    }

    /// `set_hierarchy_separator separator`: one of the six characters of SDC 2.2 (p12).
    fn hierarchy_separator(&mut self, args: &[Value], raw: &RawCommand) -> Res<()> {
        let sep = match args {
            [] => {
                let msg = "`set_hierarchy_separator` needs a separator";
                return Err(self.err(SDC0010, msg, raw.start, raw.end));
            }
            [one] => self.separator_char(one)?,
            [_, extra, ..] => {
                let msg = "`set_hierarchy_separator` takes one separator";
                return Err(self.err_at(SDC0014, msg, extra.span()));
            }
        };
        let bytes = self
            .scope
            .instance
            .segments()
            .map(|l| l.len() + LEVEL_COST)
            .sum();
        self.charge(bytes, raw.start, raw.end)?;
        self.scope = Rc::new(Scope {
            instance: self.scope.instance.clone(),
            sep,
        });
        Ok(())
    }

    /// The separator character in `v`. `SDC0005` if it is not one SDC lists.
    fn separator_char(&mut self, v: &Value) -> Res<char> {
        let list = SEPARATORS.map(String::from).join(" ");
        let Value::Str(w) = v else {
            let msg = format!("a hierarchy separator is text, one of {list}");
            return Err(self.err_at(SDC0005, msg, v.span()));
        };
        let mut chars = w.value.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if SEPARATORS.contains(&c) => Ok(c),
            _ => {
                let msg = format!(
                    "`{}` is not a hierarchy separator; SDC lists {list}",
                    w.value
                );
                Err(self.err_at(SDC0005, msg, w.span))
            }
        }
    }

    /// Puts the names of `q` in the model's form: levels joined by `/` and below the top.
    /// `hsc` is the separator of this query alone. Whatever cannot be rewritten is an error.
    fn scope_query(
        &mut self,
        q: &mut Query,
        name: &str,
        hsc: Option<char>,
        open: usize,
        end: usize,
    ) -> Res<()> {
        let sep = hsc.unwrap_or(self.scope.sep);
        let scope = Rc::clone(&self.scope);
        let top = scope.instance.is_root();
        let inst = if top { String::new() } else { scope.path() };
        self.charge(inst.len(), open, end)?;
        let shown = scope.short();
        let hierarchical = matches!(q.kind, QueryKind::Pins | QueryKind::Cells | QueryKind::Nets);
        if !hierarchical {
            if !top {
                let msg = format!(
                    "`{name}` cannot be resolved relative to the current instance `{shown}`: \
                     the model holds no current instance and this query has no cell, pin or \
                     net names to rewrite"
                );
                return Err(self.err(SDC0016, msg, open, end));
            }
            for text in q
                .patterns
                .iter()
                .chain(&q.reg_clocks)
                .chain(&q.reg_rise_clocks)
                .chain(&q.reg_fall_clocks)
            {
                if let Err(msg) = flat_name(text, sep) {
                    return Err(self.err(SDC0017, msg, open, end));
                }
            }
            return Ok(());
        }
        if q.regexp && sep != DEFAULT_SEP {
            let msg = format!(
                "a `-regexp` pattern of `{name}` cannot be rewritten for the separator `{sep}`"
            );
            return Err(self.err(SDC0017, msg, open, end));
        }
        if !top {
            for (on, flag) in [
                (q.regexp, "-regexp"),
                (q.nocase, "-nocase"),
                (q.hierarchical, "-hierarchical"),
            ] {
                if on {
                    let msg = format!(
                        "`{flag}` of `{name}` cannot be resolved relative to the current \
                         instance `{shown}`: a prefix would change what it matches"
                    );
                    return Err(self.err(SDC0016, msg, open, end));
                }
            }
        }
        let mut added = 0;
        for text in &mut q.patterns {
            let mut model = match model_name(text, sep) {
                Ok(m) => m,
                Err(msg) => return Err(self.err(SDC0017, msg, open, end)),
            };
            if !top {
                if model.starts_with(DEFAULT_SEP) {
                    let msg = format!(
                        "the pattern `{text}` of `{name}` begins with the hierarchy separator, \
                         so it is not clear whether it is relative to the current instance \
                         `{shown}`"
                    );
                    return Err(self.err(SDC0016, msg, open, end));
                }
                model = hier_name::join_flat(&inst, &model);
                added += inst.len() + 1;
            }
            *text = model;
        }
        self.charge(added, open, end)
    }

    fn check_version(&mut self, value: &Value) {
        if let Value::Str(v) = value
            && !known_version(&v.value)
        {
            let msg = format!(
                "unknown sdc_version `{}`; known versions are 1.1 to 2.2",
                v.value
            );
            self.diags
                .push(Diagnostic::new(SDC0012, msg).at(v.span.loc(self.file)));
        }
    }

    /// Evaluates one word. `depth` is the number of open brackets around it.
    fn word(&mut self, w: RawWord, depth: usize) -> Res<Value> {
        let (from, to) = w.body();
        let span = sp(w.start, w.end);
        if w.kind != Kind::Braced {
            return self.subst(from, to, span, depth);
        }
        let mut out = Vec::with_capacity(to - from);
        let mut i = from;
        while i < to {
            if self.src[i] == b'\\'
                && let Some(next) = continuation(self.src, i, to)
            {
                out.push(b' ');
                i = next;
                continue;
            }
            out.push(self.src[i]);
            i += 1;
        }
        let value = utf8(&out).to_owned();
        Ok(Value::Str(Spanned { value, span }))
    }

    /// The variable at `src[at..to]` (at `$`) and the offset after its name; `None` when the
    /// `$` is a plain character.
    fn variable(&mut self, at: usize, to: usize) -> Res<Option<(Value, usize)>> {
        let (name, end) = if self.src.get(at + 1) == Some(&b'{') && at + 1 < to {
            let Some(close) = (at + 2..to).find(|&j| self.src[j] == b'}') else {
                return Err(self.err(SDC0001, "unclosed `${`", at, at + 2));
            };
            (self.text(at + 2, close).to_owned(), close + 1)
        } else {
            let mut j = at + 1;
            while j < to && (self.src[j].is_ascii_alphanumeric() || self.src[j] == b'_') {
                j += 1;
            }
            if self.src[j..to].starts_with(b"::") {
                // `$::x` or `$ns::x`: the name runs on through the namespace separators.
                let mut k = j;
                while k < to
                    && (self.src[k].is_ascii_alphanumeric()
                        || self.src[k] == b'_'
                        || self.src[k] == b':')
                {
                    k += 1;
                }
                return Err(self.err(SDC0002, NAMESPACED, at, k));
            }
            (self.text(at + 1, j).to_owned(), j)
        };
        if name.contains("::") {
            return Err(self.err(SDC0002, NAMESPACED, at, end));
        }
        if name.is_empty() && end == at + 1 {
            return Ok(None);
        }
        let Some(val) = self.vars.get(&name).cloned() else {
            let msg = format!("variable `{name}` is not defined");
            return Err(self.err(SDC0007, msg, at, end));
        };
        self.charge(val.weight(), at, end)?;
        Ok(Some((val, end)))
    }

    /// Substitutes `src[from..to]`, the body of a quoted or bare word.
    fn subst(&mut self, from: usize, to: usize, span: Span, depth: usize) -> Res<Value> {
        let mut parts: Vec<Part> = Vec::new();
        let mut text: Vec<u8> = Vec::new();
        let mut i = from;
        while i < to {
            let b = self.src[i];
            match b {
                b'\\' if i + 1 < to => {
                    if let Some(next) = continuation(self.src, i, to) {
                        text.push(b' ');
                        i = next;
                        continue;
                    }
                    if matches!(
                        self.src[i + 1],
                        b'a' | b'b' | b'f' | b'v' | b'x' | b'u' | b'U' | b'0'..=b'7'
                    ) {
                        let msg = format!(
                            "the escape `\\{}` is not supported; write the character itself",
                            self.src[i + 1] as char
                        );
                        return Err(self.err(SDC0001, msg, i, i + 2));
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
                    parts.push(Part::Val(val));
                    i = end;
                }
                b'[' => {
                    if let Some(close) = index_end(self.src, i, to) {
                        // `[12]` is the index of a bus bit, not a command.
                        text.extend_from_slice(&self.src[i..close]);
                        i = close;
                        continue;
                    }
                    let end = match bracket_end(self.src, self.file, i, to, depth) {
                        Ok(e) => e,
                        Err(d) => return Err(self.diag_err(d)),
                    };
                    let val = self.bracket(i, end, depth + 1)?;
                    parts.push(Part::Text(std::mem::take(&mut text)));
                    parts.push(Part::Val(val));
                    i = end;
                }
                _ => {
                    text.push(b);
                    i += 1;
                }
            }
        }
        parts.push(Part::Text(text));
        parts.retain(|p| !matches!(p, Part::Text(t) if t.is_empty()));
        if let [Part::Val(..)] = parts.as_slice()
            && let Some(Part::Val(val)) = parts.pop()
        {
            return Ok(val.respan(span));
        }
        if parts
            .iter()
            .any(|p| matches!(p, Part::Val(Value::Objects(_))))
        {
            return self.collection_word(parts, span);
        }
        let mut out = String::new();
        for p in parts {
            match p {
                Part::Text(t) => out.push_str(utf8(&t)),
                Part::Val(Value::Str(s)) => out.push_str(&s.value),
                Part::Val(Value::Objects(_)) => {}
            }
        }
        Ok(Value::Str(Spanned { value: out, span }))
    }

    /// A word of text and collections: the words are names, the collections stay queries.
    fn collection_word(&mut self, parts: Vec<Part>, span: Span) -> Res<Value> {
        // Text words and collections in one word make one list of objects: the words are
        // names, the collections stay queries.
        let at = src_span(span.start as usize, span.end as usize);
        let mut specs: Vec<ObjSpec> = Vec::new();
        let mut cur = String::new();
        let mut after_collection = false;
        for p in parts {
            match p {
                Part::Text(t) => {
                    let t = utf8(&t);
                    if after_collection && !t.starts_with(char::is_whitespace) {
                        return Err(self.err_at(SDC0005, JOINED, span));
                    }
                    after_collection = false;
                    cur.push_str(t);
                }
                Part::Val(Value::Str(s)) => {
                    if after_collection && !s.value.starts_with(char::is_whitespace) {
                        return Err(self.err_at(SDC0005, JOINED, span));
                    }
                    after_collection = false;
                    cur.push_str(&s.value);
                }
                Part::Val(Value::Objects(o)) => {
                    if !cur.is_empty() && !cur.ends_with(char::is_whitespace) {
                        return Err(self.err_at(SDC0005, JOINED, span));
                    }
                    for w in cur.split_ascii_whitespace() {
                        specs.push(ObjSpec::Name {
                            text: w.to_owned(),
                            at,
                        });
                    }
                    cur.clear();
                    specs.extend(o.value);
                    after_collection = true;
                }
            }
        }
        for w in cur.split_ascii_whitespace() {
            specs.push(ObjSpec::Name {
                text: w.to_owned(),
                at,
            });
        }
        let value = Value::Objects(Spanned { value: specs, span });
        self.charge(value.weight(), span.start as usize, span.end as usize)?;
        Ok(value)
    }

    /// Evaluates the bracket `src[open..end]` (`end` is after the `]`).
    fn bracket(&mut self, open: usize, end: usize, depth: usize) -> Res<Value> {
        let mut scan = Scanner::new(self.src, self.file, open + 1, end - 1);
        let cmd = match scan.next_command(depth) {
            Ok(Some(c)) => c,
            Ok(None) => return Err(self.err(SDC0013, "empty bracket", open, end)),
            Err(d) => return Err(self.diag_err(d)),
        };
        match scan.next_command(depth) {
            Ok(None) => {}
            Ok(Some(_)) => {
                let msg = "a bracket holds one object query or `expr`";
                return Err(self.err(SDC0013, msg, open, end));
            }
            Err(d) => return Err(self.diag_err(d)),
        }
        let first = cmd.words[0];
        let name = self.text(first.start, first.end).to_owned();
        let literal = first.kind == Kind::Bare && !name.contains(['$', '[', '\\']);
        let query = QUERIES.iter().find(|(n, _)| *n == name).map(|q| q.1);
        if literal
            && (name.starts_with("get_") || name.starts_with("all_"))
            && let Some(row) = find("top", &name)
            && row.support == Support::Error
        {
            let msg = format!("`{name}` is not supported: {}", row.note);
            return Err(self.err(SDC0002, msg, open, end));
        }
        let collection_cmd = name == "sizeof_collection" || name == "add_to_collection";
        if !literal || (name != "expr" && name != "list" && !collection_cmd && query.is_none()) {
            let msg = format!(
                "`{name}` is not allowed in brackets; only object queries, `list`, `expr`, \
                 `sizeof_collection` and `add_to_collection` are"
            );
            return Err(self.err(SDC0013, msg, open, end));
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
            None if name == "list" => self.list(args, open, end),
            None if name == "sizeof_collection" => {
                let value = self.sizeof(&args, open, end)?;
                Ok(Value::Str(Spanned { value, span: whole }))
            }
            None if name == "add_to_collection" => self.add_to_collection(args, open, end),
            None => {
                let value = self.expr(&args, open, end)?;
                Ok(Value::Str(Spanned { value, span: whole }))
            }
            Some(kind) => {
                // `get_clock` is a spelling of `get_clocks`.
                let canon = if name == "get_clock" {
                    "get_clocks"
                } else {
                    name.as_str()
                };
                let q = self.query(kind, canon, &args, open, end)?;
                Ok(Value::Objects(Spanned {
                    value: vec![ObjSpec::Query(q)],
                    span: whole,
                }))
            }
        }
    }

    /// Adds the patterns, or the collection, of the positional argument `arg` of a query.
    /// A name in a collection joined with names is a pattern; a query in it is an object.
    fn pattern(&mut self, arg: &Value, name: &str, is_get: bool, out: &mut Query) -> bool {
        if !is_get {
            let msg = format!("`{name}` takes no patterns");
            self.err_at(SDC0014, msg, arg.span());
            return false;
        }
        let word = match arg {
            Value::Str(word) => word,
            Value::Objects(objs) => {
                for o in &objs.value {
                    match o {
                        ObjSpec::Name { text, .. } => out.patterns.push(text.clone()),
                        ObjSpec::Query(_) => out.objects.push(o.clone()),
                    }
                }
                return true;
            }
        };
        match self.split(word) {
            Ok(list) => {
                out.patterns.extend(list.into_iter().map(|item| item.value));
                true
            }
            Err(d) => {
                self.diags.push(d);
                false
            }
        }
    }

    /// The objects of the value of `-of_objects`: the queries
    /// as they are and the names of a text, as bare names. `None` after an error.
    fn object_list(&mut self, val: &Value) -> Option<Vec<ObjSpec>> {
        match val {
            Value::Objects(o) => Some(o.value.clone()),
            Value::Str(word) => match self.split(word) {
                Ok(list) => Some(
                    list.into_iter()
                        .map(|item| ObjSpec::Name {
                            text: item.value,
                            at: SrcSpan {
                                start: item.span.start,
                                end: item.span.end,
                            },
                        })
                        .collect(),
                ),
                Err(d) => {
                    self.diags.push(d);
                    None
                }
            },
        }
    }

    /// `load_of library/cell/pin`: the library pin as a query of its own kind.
    fn lib_pin(&mut self, mut out: Query, args: &[Value], open: usize, end: usize) -> Res<Query> {
        let [arg] = args else {
            let (code, msg) = if args.is_empty() {
                (SDC0010, "`load_of` needs a library pin")
            } else {
                (SDC0014, "`load_of` takes one library pin")
            };
            return Err(self.err(code, msg, open, end));
        };
        let Value::Str(word) = arg else {
            let msg = "`load_of` takes a library pin written `library/cell/pin`";
            return Err(self.err_at(SDC0005, msg, arg.span()));
        };
        let parts: Vec<&str> = hier_name::split(&word.value).collect();
        if parts.len() != 3
            || parts
                .iter()
                .any(|p| p.is_empty() || p.contains(char::is_whitespace))
        {
            let msg = format!(
                "`load_of` takes a library pin written `library/cell/pin`, not `{}`",
                word.value
            );
            return Err(self.err_at(SDC0005, msg, word.span));
        }
        out.patterns.push(word.value.clone());
        Ok(out)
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
            reg_rise_clocks: Vec::new(),
            reg_fall_clocks: Vec::new(),
            reg_result: None,
            filter: None,
            leaf: false,
            segments: false,
            of_objects: Vec::new(),
            objects: Vec::new(),
            at: src_span(open, end),
        };
        if kind == QueryKind::LibPin {
            return self.lib_pin(out, args, open, end);
        }
        let is_get = !matches!(
            kind,
            QueryKind::AllInputs
                | QueryKind::AllOutputs
                | QueryKind::AllRegisters
                | QueryKind::Design
        );
        let mut ok = true;
        let mut seen = Seen::default();
        let mut it = args.iter();
        while let Some(arg) = it.next() {
            ok &= match arg {
                Value::Str(w) if super::cmds::is_option_text(&w.value) => {
                    self.option(&mut out, name, w, &mut it, &mut seen)
                }
                _ => self.pattern(arg, name, is_get, &mut out),
            };
        }
        let needs_pattern = out.patterns.is_empty()
            && out.objects.is_empty()
            && out.filter.is_none()
            && !seen.of_objects;
        if is_get && needs_pattern && ok {
            let msg = format!("`{name}` needs a pattern");
            return Err(self.err(SDC0010, msg, open, end));
        }
        if !ok {
            return Err(Fail::Skip);
        }
        self.scope_query(&mut out, name, seen.hsc, open, end)?;
        Ok(out)
    }

    /// Applies one option of a query. Returns false after reporting an error.
    #[allow(clippy::too_many_lines, reason = "one arm per option")]
    fn option(
        &mut self,
        out: &mut Query,
        name: &str,
        opt: &Spanned<String>,
        it: &mut std::slice::Iter<'_, Value>,
        seen: &mut Seen,
    ) -> bool {
        let get = !matches!(
            out.kind,
            QueryKind::AllInputs
                | QueryKind::AllOutputs
                | QueryKind::AllRegisters
                | QueryKind::Design
        );
        let reg = out.kind == QueryKind::AllRegisters;
        let full = match expand_option(name, &opt.value) {
            Expanded::Exact | Expanded::Unknown => opt.value.as_str(),
            Expanded::Short(full) => {
                self.short_option(name, &opt.value, full, opt.span);
                full
            }
            Expanded::Ambiguous(names) => {
                let msg = format!(
                    "option `{}` of `{name}` is not clear: it starts `{}`",
                    opt.value,
                    names.join("`, `")
                );
                self.err_at(SDC0026, msg, opt.span);
                return false;
            }
        };
        match full {
            "-regexp" if get => out.regexp = true,
            "-nocase" if get => out.nocase = true,
            "-hierarchical" if get => out.hierarchical = true,
            "-leaf" if out.kind == QueryKind::Pins => out.leaf = true,
            "-segments" if out.kind == QueryKind::Nets => out.segments = true,
            "-filter" if matches!(out.kind, QueryKind::Pins | QueryKind::Cells) => {
                let Some(val) = it.next() else {
                    self.err_at(SDC0010, "`-filter` needs an expression", opt.span);
                    return false;
                };
                let Value::Str(text) = val else {
                    self.err_at(SDC0005, "`-filter` takes text", val.span());
                    return false;
                };
                if out.filter.is_some() {
                    self.err_at(
                        SDC0014,
                        "option `-filter` is given more than once",
                        opt.span,
                    );
                    return false;
                }
                out.filter = Some(text.value.clone());
            }
            "-of_objects"
                if matches!(
                    out.kind,
                    QueryKind::Pins | QueryKind::Cells | QueryKind::Nets
                ) =>
            {
                let Some(val) = it.next() else {
                    self.err_at(SDC0010, "`-of_objects` needs objects", opt.span);
                    return false;
                };
                if seen.of_objects {
                    let msg = "option `-of_objects` is given more than once";
                    self.err_at(SDC0014, msg, opt.span);
                    return false;
                }
                seen.of_objects = true;
                let Some(list) = self.object_list(val) else {
                    return false;
                };
                if list.is_empty() {
                    self.err_at(
                        SDC0010,
                        "`-of_objects` needs at least one object",
                        val.span(),
                    );
                    return false;
                }
                out.of_objects = list;
            }
            "-quiet" if get => {
                // Queries never print, so `-quiet` changes nothing.
                let msg = format!("option `-quiet` of `{name}` is ignored: queries never print");
                let payload = serde_json::json!({"context": name, "construct": "-quiet"});
                self.diags.push(
                    Diagnostic::new(SDC0003, msg)
                        .at(opt.span.loc(self.file))
                        .with_payload(payload),
                );
            }
            "-cells" | "-data_pins" | "-clock_pins" | "-output_pins" if reg => {
                return self.result_option(out, opt, &mut seen.result);
            }
            "-clock" | "-rise_clock" | "-fall_clock" if reg => {
                return self.clock_option(out, opt, it);
            }
            "-hsc" if reg || matches!(out.kind, QueryKind::Pins | QueryKind::Nets) => {
                let Some(val) = it.next() else {
                    self.err_at(SDC0010, "`-hsc` needs a separator", opt.span);
                    return false;
                };
                let Ok(sep) = self.separator_char(val) else {
                    return false;
                };
                if seen.hsc.is_some() {
                    self.err_at(SDC0014, "option `-hsc` is given more than once", opt.span);
                    return false;
                }
                seen.hsc = Some(sep);
            }
            other => {
                if let Some(row) = find(name, other)
                    && row.support == Support::Error
                {
                    let msg = format!(
                        "option `{other}` of `{name}` is not supported: {}",
                        row.note
                    );
                    self.err_at(SDC0002, msg, opt.span);
                    return false;
                }
                let msg = format!("`{name}` has no option `{other}`");
                self.err_at(SDC0006, msg, opt.span);
                return false;
            }
        }
        true
    }

    /// The note for an option written as the start of its name.
    fn short_option(&mut self, context: &str, written: &str, full: &str, at: Span) {
        let msg = format!("option `{written}` of `{context}` is read as `{full}`");
        let payload = serde_json::json!({"context": context, "written": written, "option": full});
        self.diags.push(
            Diagnostic::new(SDC0022, msg)
                .at(at.loc(self.file))
                .with_payload(payload),
        );
    }

    fn result_option(
        &mut self,
        out: &mut Query,
        opt: &Spanned<String>,
        first: &mut Option<String>,
    ) -> bool {
        if let Some(prev) = first.as_deref()
            && prev != opt.value
        {
            let msg = format!(
                "`all_registers` takes one of `{prev}` and `{}`, not both",
                opt.value
            );
            self.err_at(SDC0011, msg, opt.span);
            return false;
        }
        out.reg_result = Some(match opt.value.as_str() {
            "-cells" => RegisterResult::Cells,
            "-data_pins" => RegisterResult::DataPins,
            "-clock_pins" => RegisterResult::ClockPins,
            _ => RegisterResult::OutputPins,
        });
        *first = Some(opt.value.clone());
        true
    }

    fn clock_option(
        &mut self,
        out: &mut Query,
        opt: &Spanned<String>,
        it: &mut std::slice::Iter<'_, Value>,
    ) -> bool {
        let Some(val) = it.next() else {
            let msg = format!("`{}` needs a list of clocks", opt.value);
            self.err_at(SDC0010, msg, opt.span);
            return false;
        };
        let Some(names) = self.clock_names(val, &opt.value) else {
            return false;
        };
        if names.is_empty() {
            let msg = format!("`{}` needs at least one clock", opt.value);
            self.err_at(SDC0010, msg, val.span());
            return false;
        }
        match opt.value.as_str() {
            "-rise_clock" => out.reg_rise_clocks.extend(names),
            "-fall_clock" => out.reg_fall_clocks.extend(names),
            _ => out.reg_clocks.extend(names),
        }
        true
    }

    /// The clock names of the option `opt` (`-clock`, `-rise_clock` or `-fall_clock`): a list of
    /// names, or plain `get_clocks` queries. `None` after an error.
    fn clock_names(&mut self, val: &Value, opt: &str) -> Option<Vec<String>> {
        match val {
            Value::Str(word) => match self.split(word) {
                Ok(list) => Some(list.into_iter().map(|item| item.value).collect()),
                Err(d) => {
                    self.diags.push(d);
                    None
                }
            },
            Value::Objects(objs) => {
                let mut out = Vec::new();
                for obj in &objs.value {
                    match obj {
                        ObjSpec::Query(q) if q.kind == QueryKind::Clocks => {
                            let flags: Vec<&str> = [
                                (q.regexp, "-regexp"),
                                (q.nocase, "-nocase"),
                                (q.hierarchical, "-hierarchical"),
                            ]
                            .iter()
                            .filter_map(|(on, f)| on.then_some(*f))
                            .collect();
                            if !flags.is_empty() {
                                let msg = format!(
                                    "`{opt}` takes plain clock names; `get_clocks {}` would lose its flags",
                                    flags.join(" ")
                                );
                                self.err_at(SDC0005, msg, val.span());
                                return None;
                            }
                            out.extend(q.patterns.iter().cloned());
                        }
                        ObjSpec::Name { text, .. } => out.push(text.clone()),
                        ObjSpec::Query(_) => {
                            let msg = format!("`{opt}` takes clock names or `get_clocks`");
                            self.err_at(SDC0005, msg, val.span());
                            return None;
                        }
                    }
                }
                Some(out)
            }
        }
    }

    /// `list arg ...`: the arguments as one Tcl list, the same value as a braced list with those
    /// elements. Queries stay queries, in order; text and queries cannot be mixed.
    fn list(&mut self, args: Vec<Value>, open: usize, end: usize) -> Res<Value> {
        let whole = sp(open, end);
        if args.len() > MAX_LIST {
            return Err(self.err(SDC0009, "a list has more than 1048576 elements", open, end));
        }
        let texts = args.iter().all(|a| matches!(a, Value::Str(_)));
        let objects = args.iter().all(|a| matches!(a, Value::Objects(_)));
        if !texts && !objects {
            let msg = "`list` cannot mix text and object queries";
            return Err(self.err(SDC0005, msg, open, end));
        }
        if objects && !args.is_empty() {
            let mut out = Vec::new();
            for a in args {
                if let Value::Objects(o) = a {
                    out.extend(o.value);
                }
            }
            return Ok(Value::Objects(Spanned {
                value: out,
                span: whole,
            }));
        }
        let mut text = String::new();
        for a in &args {
            let Value::Str(w) = a else { continue };
            if !text.is_empty() {
                text.push(' ');
            }
            if let Some(e) = list_element(&w.value) {
                text.push_str(&e);
            } else {
                let msg = format!(
                    "the list element `{}` has an unbalanced brace or a backslash; Tcl escapes it, \
                     and this reader reads no escapes in lists",
                    w.value
                );
                return Err(self.err_at(SDC0002, msg, w.span));
            }
        }
        self.charge(text.len(), open, end)?;
        Ok(Value::Str(Spanned {
            value: text,
            span: whole,
        }))
    }

    fn expr(&mut self, args: &[Value], open: usize, end: usize) -> Res<String> {
        let mut text = String::new();
        for arg in args {
            let Value::Str(word) = arg else {
                return Err(self.err(SDC0008, "`expr` takes numbers, not objects", open, end));
            };
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&word.value);
        }
        let v = self.eval_expr(text.as_bytes(), None, open, end)?;
        let n = v.into_num().map_err(|e| self.expr_fail(e, open, end))?;
        Ok(number_text(n.v))
    }

    /// Evaluates the expression `text`. `base` is where `text` starts in the source, when it
    /// is a range of it (a condition), which is the only place brackets are read.
    fn eval_expr(&mut self, text: &[u8], base: Option<usize>, open: usize, end: usize) -> Res<Val> {
        let r = ExprParser {
            s: text,
            i: 0,
            ev: self,
            base,
            live: true,
        }
        .run();
        r.map_err(|e| self.expr_fail(e, open, end))
    }

    /// Reports the failure of an expression and returns how to go on.
    fn expr_fail(&mut self, e: ExprError, open: usize, end: usize) -> Fail {
        match e {
            ExprError::Fail(f) => f,
            ExprError::Limit => self.err(SDC0009, "expression nested too deep", open, end),
            ExprError::Budget => {
                self.err(
                    SDC0009,
                    "variables were copied more often than the reader allows",
                    open,
                    end,
                );
                Fail::Abort
            }
            ExprError::Undefined(name) => {
                let msg = format!("variable `{name}` is not defined");
                self.err(SDC0007, msg, open, end)
            }
            ExprError::Namespaced => self.err(SDC0002, NAMESPACED, open, end),
            ExprError::Bad(msg) => self.err(SDC0008, msg, open, end),
        }
    }

    /// `sizeof_collection collection`: the number of objects, as text. Only the ports of the
    /// top module can be counted, and only when the caller gave them.
    fn sizeof(&mut self, args: &[Value], open: usize, end: usize) -> Res<String> {
        let [arg] = args else {
            let (code, msg) = if args.is_empty() {
                (SDC0010, "`sizeof_collection` needs a collection")
            } else {
                (SDC0014, "`sizeof_collection` takes one collection")
            };
            return Err(self.err(code, msg, open, end));
        };
        let Value::Objects(objs) = arg else {
            let msg = "`sizeof_collection` takes a collection (an object query), not text";
            return Err(self.err_at(SDC0005, msg, arg.span()));
        };
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        let mut total = 0usize;
        let mut overlap = false;
        for o in &objs.value {
            let ObjSpec::Query(q) = o else {
                let msg =
                    "the size of a collection of bare names is not known when the file is read";
                return Err(self.err(SDC0018, msg, open, end));
            };
            let bits = self.query_bits(q, open, end)?;
            total += bits.len();
            for b in bits {
                overlap |= !seen.insert(b);
            }
        }
        if overlap {
            let msg = "two parts of the collection name the same port, so its size depends on \
                       how duplicates are counted";
            return Err(self.err(SDC0018, msg, open, end));
        }
        Ok(total.to_string())
    }

    /// The port bits that `q` names.
    fn query_bits(
        &mut self,
        q: &Query,
        open: usize,
        end: usize,
    ) -> Res<std::collections::BTreeSet<String>> {
        let what = match q.kind {
            QueryKind::Ports => "get_ports",
            QueryKind::AllInputs => "all_inputs",
            QueryKind::AllOutputs => "all_outputs",
            _ => {
                let msg = "the size of a collection of cells, pins, nets, clocks or registers \
                           is not known when the file is read";
                return Err(self.err(SDC0018, msg, open, end));
            }
        };
        let Some(ports) = self.ports else {
            let msg = format!(
                "the size of a `{what}` collection depends on the design, and the reader has \
                 no port list"
            );
            return Err(self.err(SDC0018, msg, open, end));
        };
        if q.regexp || q.nocase || q.hierarchical {
            let msg = format!(
                "the size of a `{what}` collection with `-regexp`, `-nocase` or `-hierarchical` \
                 is not known when the file is read"
            );
            return Err(self.err(SDC0018, msg, open, end));
        }
        match q.kind {
            QueryKind::Ports => {
                if let Ok(b) = ports.select(&q.patterns, &mut self.steps) {
                    Ok(b)
                } else {
                    let msg = "port names were matched more often than the reader allows";
                    self.err(SDC0009, msg, open, end);
                    Err(Fail::Abort)
                }
            }
            kind => {
                let list = if kind == QueryKind::AllInputs {
                    &ports.inputs
                } else {
                    &ports.outputs
                };
                // One step for every port bit that is copied.
                let Some(left) = self.steps.checked_sub(list.len() as u64) else {
                    let msg = "port names were matched more often than the reader allows";
                    self.err(SDC0009, msg, open, end);
                    return Err(Fail::Abort);
                };
                self.steps = left;
                Ok(list.iter().map(|n| n.bit.clone()).collect())
            }
        }
    }

    /// `append_to_collection [-unique] variable collection`: the objects of `collection` are
    /// added to the collection in `variable`, which is made when it is not there.
    fn append_to_collection(&mut self, args: &[Value], raw: &RawCommand) -> Res<()> {
        let mut unique = None;
        let mut rest: Vec<&Value> = Vec::new();
        for a in args {
            match a {
                Value::Str(w) if super::cmds::is_option_text(&w.value) => {
                    if w.value != "-unique" {
                        let msg = format!("unknown option `{}` of `append_to_collection`", w.value);
                        return Err(self.err_at(SDC0006, msg, w.span));
                    }
                    if unique.is_some() {
                        return Err(self.err_at(SDC0014, "`-unique` is given twice", w.span));
                    }
                    unique = Some(w.clone());
                }
                _ => rest.push(a),
            }
        }
        let (var, coll) = match rest.as_slice() {
            [Value::Str(var), coll @ Value::Objects(_)] => (var, (*coll).clone()),
            [Value::Str(_), other] => {
                let msg = "`append_to_collection` adds a collection (an object query), not text";
                return Err(self.err_at(SDC0005, msg, other.span()));
            }
            [other, _] => {
                return Err(self.err_at(SDC0005, "a variable name must be text", other.span()));
            }
            [] | [_] => {
                let msg = "`append_to_collection` needs a variable and a collection";
                return Err(self.err(SDC0010, msg, raw.start, raw.end));
            }
            [_, _, extra, ..] => {
                let msg = "`append_to_collection` takes a variable and a collection";
                return Err(self.err_at(SDC0014, msg, extra.span()));
            }
        };
        let joined = match self.vars.get(&var.value).cloned() {
            None => coll,
            Some(cur @ Value::Objects(_)) => {
                let mut both: Vec<Value> = unique.into_iter().map(Value::Str).collect();
                both.push(cur);
                both.push(coll);
                self.add_to_collection(both, raw.start, raw.end)?
            }
            Some(Value::Str(_)) => {
                let msg = format!("the variable `{}` holds text, not a collection", var.value);
                return Err(self.err_at(SDC0005, msg, var.span));
            }
        };
        self.vars.insert(var.value.clone(), joined);
        Ok(())
    }

    /// `add_to_collection [-unique] collection1 collection2`: the objects of both, in order.
    /// With `-unique`, an object that is already in the result is not added again.
    fn add_to_collection(&mut self, args: Vec<Value>, open: usize, end: usize) -> Res<Value> {
        let mut unique = false;
        let mut colls = Vec::new();
        for a in args {
            match &a {
                Value::Str(w) if super::cmds::is_option_text(&w.value) => {
                    if w.value != "-unique" {
                        let msg = format!("unknown option `{}` of `add_to_collection`", w.value);
                        return Err(self.err_at(SDC0006, msg, w.span));
                    }
                    if unique {
                        return Err(self.err_at(SDC0014, "`-unique` is given twice", w.span));
                    }
                    unique = true;
                }
                _ => colls.push(a),
            }
        }
        if colls.len() < 2 {
            let msg = "`add_to_collection` needs two collections";
            return Err(self.err(SDC0010, msg, open, end));
        }
        if colls.len() > 2 {
            let msg = "`add_to_collection` takes two collections";
            return Err(self.err_at(SDC0014, msg, colls[2].span()));
        }
        let mut out: Vec<ObjSpec> = Vec::new();
        for c in colls {
            let Value::Objects(o) = c else {
                let msg = "`add_to_collection` takes collections (object queries), not text";
                return Err(self.err_at(SDC0005, msg, c.span()));
            };
            for obj in o.value {
                if unique && out.iter().any(|x| same_object(x, &obj)) {
                    continue;
                }
                out.push(obj);
            }
        }
        let result = Value::Objects(Spanned {
            value: out,
            span: sp(open, end),
        });
        self.charge(result.weight(), open, end)?;
        Ok(result)
    }
}

/// Whether two objects are the same query or the same name, wherever they were written.
fn same_object(a: &ObjSpec, b: &ObjSpec) -> bool {
    match (a, b) {
        (ObjSpec::Query(x), ObjSpec::Query(y)) => {
            let zero = SrcSpan { start: 0, end: 0 };
            Query {
                at: zero,
                ..x.clone()
            } == Query {
                at: zero,
                ..y.clone()
            }
        }
        _ => false,
    }
}

/// The offset after `[12]` when `src[at..to]` starts with a bracket that holds only digits.
fn index_end(src: &[u8], at: usize, to: usize) -> Option<usize> {
    let digits = src[at + 1..to]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count();
    (digits > 0 && at + 1 + digits < to && src[at + 1 + digits] == b']').then_some(at + digits + 2)
}

/// One element of a Tcl list as text: bare when that reads back as one element, in braces when
/// it is empty, has white space or starts with a brace or quote. `None` when braces cannot hold
/// it: an unbalanced brace or a backslash.
fn list_element(e: &str) -> Option<String> {
    let plain = !e.is_empty()
        && !e.starts_with(['{', '"'])
        && !e.contains(|c: char| c.is_ascii_whitespace());
    if plain && !e.contains('\\') {
        return Some(e.to_owned());
    }
    let mut depth = 0usize;
    for c in e.chars() {
        match c {
            '\\' => return None,
            '{' => depth += 1,
            '}' => depth = depth.checked_sub(1)?,
            _ => {}
        }
    }
    (depth == 0).then(|| format!("{{{e}}}"))
}

/// The shortest decimal text that reads back as `v`: plain, or with an exponent when that
/// is shorter.
fn number_text(v: f64) -> String {
    let plain = format!("{v}");
    let exp = format!("{v:e}");
    if exp.len() < plain.len() { exp } else { plain }
}

/// Versions 1.1 to 2.2 as `m.n` with one minor digit.
fn known_version(v: &str) -> bool {
    matches!(
        v.as_bytes(),
        [b'1', b'.', b'1'..=b'9'] | [b'2', b'.', b'0' | b'1' | b'2']
    )
}

enum ExprError {
    Bad(String),
    Undefined(String),
    Namespaced,
    Limit,
    Budget,
    /// A bracket in the expression failed and reported itself.
    Fail(Fail),
}

fn bad<T>(m: impl Into<String>) -> Result<T, ExprError> {
    Err(ExprError::Bad(m.into()))
}

/// A number in an expression. `int` is true for integer text (no `.` and no exponent) and
/// for results of integer operands, because Tcl does integer arithmetic on those.
#[derive(Clone, Copy)]
struct Num {
    v: f64,
    int: bool,
}

/// An operand: a number, or text. A value from a variable or a bracket that is a plain
/// decimal number (see [`text_number`]) is a number; any other text is a string, which only the
/// string operators read (`eq`, `ne`, and `==`, `!=`, `<`, `<=`, `>`, `>=` between two strings).
/// A string is never read as a number and a number is never compared with a string by the
/// signs, so the forms Tcl reads as numbers but this reader does not (`0x10`, `Inf`) cannot take
/// a wrong branch: they are errors.
#[derive(Clone)]
enum Val {
    Num(Num),
    /// The text and, for a variable, its name.
    Str(String, Option<String>),
}

impl Val {
    fn number(n: Num) -> Val {
        Val::Num(n)
    }

    fn boolean(b: bool) -> Val {
        Val::number(Num {
            v: f64::from(u8::from(b)),
            int: true,
        })
    }

    /// The value that the text of a variable (`origin` is its name) or a bracket is: a number
    /// when it is a plain decimal number, else a string. The forms that Tcl reads as numbers
    /// and this reader does not are errors.
    fn from_text(text: &str, origin: Option<&str>) -> Result<Val, ExprError> {
        match text_number(text)? {
            Some(n) => Ok(Val::number(n)),
            None if tcl_number_form(text) => match origin {
                Some(name) => bad(format!("variable `{name}` is not a plain decimal number")),
                None => bad(format!("`{text}` is not a plain decimal number")),
            },
            None => Ok(Val::Str(text.to_owned(), origin.map(str::to_owned))),
        }
    }

    /// The error of a string where a number is read.
    fn not_a_number<T>(&self) -> Result<T, ExprError> {
        match self {
            Val::Str(_, Some(name)) => {
                bad(format!("variable `{name}` is not a plain decimal number"))
            }
            Val::Str(text, None) => bad(format!("`{text}` is not a number")),
            Val::Num(_) => bad("not a number"),
        }
    }

    fn into_num(self) -> Result<Num, ExprError> {
        match self {
            Val::Num(n) => Ok(n),
            s @ Val::Str(..) => s.not_a_number(),
        }
    }

    /// The truth value: a number is true when it is not zero. The words of Tcl's boolean type
    /// are not read.
    fn to_bool(&self) -> Result<bool, ExprError> {
        match self {
            Val::Num(n) => Ok(n.v != 0.0),
            s @ Val::Str(..) => s.not_a_number(),
        }
    }

    /// The text of the value, as `eq` and `ne` compare it.
    fn text(&self) -> String {
        match self {
            Val::Num(n) => number_text(n.v),
            Val::Str(t, _) => t.clone(),
        }
    }
}

struct ExprParser<'s, 'e, 'a> {
    s: &'s [u8],
    i: usize,
    ev: &'e mut Eval<'a>,
    /// Where `s` starts in the source, when it is a range of it: only then are brackets read.
    base: Option<usize>,
    /// False while the side of `&&` or `||` that is not needed is parsed: variables and
    /// brackets there are skipped and nothing is checked but the syntax.
    live: bool,
}

impl ExprParser<'_, '_, '_> {
    fn run(&mut self) -> Result<Val, ExprError> {
        self.ws();
        if self.i >= self.s.len() {
            return bad("empty expression");
        }
        let v = self.or(0)?;
        self.ws();
        if self.i < self.s.len() {
            return bad(format!(
                "`{}` is not part of a numeric expression",
                String::from_utf8_lossy(&self.s[self.i..])
            ));
        }
        Ok(v)
    }

    /// White space, and a backslash-newline, which Tcl reads as white space.
    fn ws(&mut self) {
        loop {
            while self.i < self.s.len() && self.s[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.s.get(self.i) == Some(&b'\\')
                && let Some(next) = continuation(self.s, self.i, self.s.len())
            {
                self.i = next;
            } else {
                return;
            }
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

    /// Consumes `op` if it comes next (after white space).
    fn eat(&mut self, op: &[u8]) -> bool {
        self.ws();
        if self.s[self.i..].starts_with(op) {
            self.i += op.len();
            true
        } else {
            false
        }
    }

    /// The truth of `v`; nothing is checked while the operand is not needed.
    fn truth(&self, v: &Val) -> Result<bool, ExprError> {
        if self.live { v.to_bool() } else { Ok(false) }
    }

    /// `a || b`. The right side is parsed but not read when the left side is true.
    fn or(&mut self, depth: usize) -> Result<Val, ExprError> {
        let mut v = self.and(depth)?;
        while self.eat(b"||") {
            let left = self.truth(&v)?;
            let saved = self.live;
            if left {
                self.live = false;
            }
            let r = self.and(depth)?;
            let right = self.truth(&r)?;
            self.live = saved;
            v = Val::boolean(left || right);
        }
        Ok(v)
    }

    /// `a && b`. The right side is parsed but not read when the left side is false.
    fn and(&mut self, depth: usize) -> Result<Val, ExprError> {
        let mut v = self.equality(depth)?;
        while self.eat(b"&&") {
            let left = self.truth(&v)?;
            let saved = self.live;
            if !left {
                self.live = false;
            }
            let r = self.equality(depth)?;
            let right = self.truth(&r)?;
            self.live = saved;
            v = Val::boolean(left && right);
        }
        Ok(v)
    }

    /// `==`, `!=`, `eq` and `ne`. Two numbers compare as numbers and two strings as strings
    /// with the signs; a number and a string are an error there (Tcl would compare the text).
    /// `eq` and `ne` compare the text of any two operands.
    fn equality(&mut self, depth: usize) -> Result<Val, ExprError> {
        let mut v = self.relation(depth)?;
        loop {
            // (the operator is the text of a word: `eq` then `ne`; the signs are not)
            let (eq, text) = if self.eat(b"==") {
                (true, false)
            } else if self.eat(b"!=") {
                (false, false)
            } else if self.eat_word(b"eq") {
                (true, true)
            } else if self.eat_word(b"ne") {
                (false, true)
            } else {
                return Ok(v);
            };
            let r = self.relation(depth)?;
            if self.live {
                let same = if text {
                    v.text() == r.text()
                } else {
                    Self::order(&v, &r)? == std::cmp::Ordering::Equal
                };
                v = Val::boolean(same == eq);
            }
        }
    }

    /// The order of two numbers, or of two strings. A number and a string have none.
    fn order(a: &Val, b: &Val) -> Result<std::cmp::Ordering, ExprError> {
        match (a, b) {
            (Val::Num(x), Val::Num(y)) => {
                Ok(x.v.partial_cmp(&y.v).unwrap_or(std::cmp::Ordering::Equal))
            }
            (Val::Str(x, _), Val::Str(y, _)) => Ok(x.cmp(y)),
            (Val::Str(..), _) => a.not_a_number(),
            _ => b.not_a_number(),
        }
    }

    /// Consumes the word `w` if it comes next and no letter, digit or `_` follows it.
    fn eat_word(&mut self, w: &[u8]) -> bool {
        self.ws();
        let rest = &self.s[self.i..];
        if rest.starts_with(w)
            && !rest
                .get(w.len())
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
        {
            self.i += w.len();
            true
        } else {
            false
        }
    }

    fn relation(&mut self, depth: usize) -> Result<Val, ExprError> {
        use std::cmp::Ordering::{Greater, Less};
        let mut v = self.sum(depth)?;
        loop {
            // The two-character operators first.
            let op = if self.eat(b"<=") {
                0
            } else if self.eat(b">=") {
                1
            } else if self.eat(b"<") {
                2
            } else if self.eat(b">") {
                3
            } else {
                return Ok(v);
            };
            let r = self.sum(depth)?;
            if self.live {
                let o = Self::order(&v, &r)?;
                v = Val::boolean(match op {
                    0 => o != Greater,
                    1 => o != Less,
                    2 => o == Less,
                    _ => o == Greater,
                });
            }
        }
    }

    fn sum(&mut self, depth: usize) -> Result<Val, ExprError> {
        let mut v = self.product(depth)?;
        while let Some(op @ (b'+' | b'-')) = self.peek() {
            self.i += 1;
            let r = self.product(depth)?.into_num()?;
            let l = v.into_num()?;
            v = Val::number(Num {
                v: Self::finite(if op == b'+' { l.v + r.v } else { l.v - r.v })?,
                int: l.int && r.int,
            });
        }
        Ok(v)
    }

    fn product(&mut self, depth: usize) -> Result<Val, ExprError> {
        let mut v = self.unary(depth)?;
        while let Some(op @ (b'*' | b'/')) = self.peek() {
            self.i += 1;
            let r = self.unary(depth)?.into_num()?;
            let l = v.into_num()?;
            if op == b'/' && r.v == 0.0 {
                if self.live {
                    return bad("division by zero");
                }
                v = Val::number(Num { v: 0.0, int: true });
                continue;
            }
            let int = l.int && r.int;
            let value = if op == b'*' { l.v * r.v } else { l.v / r.v };
            if op == b'/' && int && value.fract() != 0.0 {
                return bad("integer division in Tcl gives a different value; write 10.0/4");
            }
            v = Val::number(Num {
                v: Self::finite(value)?,
                int,
            });
        }
        Ok(v)
    }

    fn unary(&mut self, depth: usize) -> Result<Val, ExprError> {
        if depth >= MAX_DEPTH {
            return Err(ExprError::Limit);
        }
        match self.peek() {
            Some(b'-') => {
                self.i += 1;
                let n = self.unary(depth + 1)?.into_num()?;
                Ok(Val::number(Num {
                    v: Self::finite(-n.v)?,
                    int: n.int,
                }))
            }
            Some(b'+') => {
                self.i += 1;
                let n = self.unary(depth + 1)?.into_num()?;
                Ok(Val::number(n))
            }
            Some(b'!') if self.s.get(self.i + 1) != Some(&b'=') => {
                self.i += 1;
                let v = self.unary(depth + 1)?;
                Ok(Val::boolean(!self.truth(&v)?))
            }
            Some(b'(') => {
                self.i += 1;
                let v = self.or(depth + 1)?;
                if self.peek() != Some(b')') {
                    return bad("missing `)`");
                }
                self.i += 1;
                Ok(v)
            }
            Some(b'$') => self.var(),
            Some(b'[') => self.bracket(),
            Some(b'"') => self.quoted(),
            Some(b'{') => self.braced(),
            Some(c) if c.is_ascii_digit() || c == b'.' => self.number(),
            Some(_) => bad(format!(
                "`{}` is not a number",
                String::from_utf8_lossy(&self.s[self.i..])
            )),
            None => bad("the expression ends early"),
        }
    }

    fn number(&mut self) -> Result<Val, ExprError> {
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
        let text = String::from_utf8_lossy(&self.s[start..i]);
        check_leading_zero(&text)?;
        Ok(Val::number(Num {
            v: parse_number(&text)?,
            int: is_integer_text(&text),
        }))
    }

    /// A quoted word: its text, which holds nothing to substitute.
    fn quoted(&mut self) -> Result<Val, ExprError> {
        let start = self.i + 1;
        let Some(len) = self.s[start..].iter().position(|b| *b == b'"') else {
            return bad("a quoted word is not closed");
        };
        let body = &self.s[start..start + len];
        if body.iter().any(|b| matches!(b, b'$' | b'[' | b'\\')) {
            return bad("a quoted word in an expression holds no `$`, `[` or backslash");
        }
        self.i = start + len + 1;
        Ok(Val::Str(utf8(body).to_owned(), None))
    }

    /// A braced word: its text, as it is written.
    fn braced(&mut self) -> Result<Val, ExprError> {
        let start = self.i + 1;
        let Some(len) = self.s[start..].iter().position(|b| *b == b'}') else {
            return bad("a braced word is not closed");
        };
        let body = &self.s[start..start + len];
        if body.contains(&b'{') {
            return bad("a braced word in an expression holds no brace");
        }
        self.i = start + len + 1;
        Ok(Val::Str(utf8(body).to_owned(), None))
    }

    /// `[command]`: read by the evaluator when the expression is a range of the source.
    fn bracket(&mut self) -> Result<Val, ExprError> {
        let Some(base) = self.base else {
            return bad("a bracket is only read in the braced condition of `if`");
        };
        let open = base + self.i;
        let to = base + self.s.len();
        let end = match bracket_end(self.ev.src, self.ev.file, open, to, 0) {
            Ok(e) => e,
            Err(d) => return Err(ExprError::Fail(self.ev.diag_err(d))),
        };
        self.i = end - base;
        if !self.live {
            return Ok(Val::number(Num { v: 0.0, int: true }));
        }
        match self.ev.bracket(open, end, 1) {
            Ok(Value::Str(s)) => Val::from_text(&s.value, None),
            Ok(Value::Objects(_)) => bad("a condition takes numbers, not objects"),
            Err(f) => Err(ExprError::Fail(f)),
        }
    }

    fn var(&mut self) -> Result<Val, ExprError> {
        let src = self.s;
        let rest = &src[self.i + 1..];
        let (name, used) = if rest.first() == Some(&b'{') {
            match rest.iter().position(|&b| b == b'}') {
                Some(c) => (utf8(&rest[1..c]), c + 2),
                None => return bad("unclosed `${`"),
            }
        } else {
            let n = rest
                .iter()
                .take_while(|b| b.is_ascii_alphanumeric() || **b == b'_')
                .count();
            if rest[n..].starts_with(b"::") {
                return Err(ExprError::Namespaced);
            }
            (utf8(&rest[..n]), n + 1)
        };
        if name.contains("::") {
            return Err(ExprError::Namespaced);
        }
        self.i += used;
        if !self.live {
            return Ok(Val::number(Num { v: 0.0, int: true }));
        }
        let text = match self.ev.vars.get(name) {
            None => return Err(ExprError::Undefined(name.to_owned())),
            Some(Value::Str(v)) => v.value.clone(),
            Some(Value::Objects(_)) => {
                return bad(format!("variable `{name}` is not a plain decimal number"));
            }
        };
        // Each use copies the text, so each use is charged, however long it is.
        self.ev.spent = self.ev.spent.saturating_add(text.len());
        if self.ev.spent > MAX_EXPANDED {
            return Err(ExprError::Budget);
        }
        Val::from_text(&text, Some(name))
    }
}

/// Whether `t` is a form that Tcl 8.6 reads as a number and [`text_number`] does not: a hex, octal
/// or binary number (`0x10`), `Inf` and `NaN`, or a number with `_` between digits.
fn tcl_number_form(t: &str) -> bool {
    let t = t.trim_matches(|c: char| c.is_ascii_whitespace());
    let t = t.strip_prefix(['+', '-']).unwrap_or(t).to_ascii_lowercase();
    matches!(t.as_str(), "inf" | "infinity" | "nan")
        || (t.len() > 2
            && matches!(&t[..2], "0x" | "0o" | "0b")
            && t[2..].bytes().all(|b| b.is_ascii_hexdigit() || b == b'_'))
        || (t.bytes().next().is_some_and(|b| b.is_ascii_digit())
            && t.contains('_')
            && t.bytes()
                .all(|b| b.is_ascii_digit() || b == b'_' || b == b'.'))
}

/// The number that `t` is, when it is a plain decimal number: optional ASCII white space, an
/// optional sign, digits with at most one `.` and an optional exponent (`5`, `-5`, `5.`, `.5`,
/// `1.5e-3`), at most 64 bytes. `None` for anything else, including every form that Tcl 8.6
/// also reads as a number (`0x10`, `0o7`, `0b1`, `Inf`, `NaN`, a number with `_`), which the
/// caller refuses. A decimal that cannot be a number (a leading zero, a value that is not
/// finite) is an error.
fn text_number(t: &str) -> Result<Option<Num>, ExprError> {
    let t = t.trim_matches(|c: char| c.is_ascii_whitespace());
    if t.is_empty() || t.len() > MAX_NUMBER_LEN {
        return Ok(None);
    }
    let (neg, digits) = match t.as_bytes()[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let numeric = digits
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'));
    if !numeric
        || !digits
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_digit() || b == b'.')
    {
        return Ok(None);
    }
    check_leading_zero(digits)?;
    match parse_number(digits) {
        Ok(v) => Ok(Some(Num {
            v: ExprParser::finite(if neg { -v } else { v })?,
            int: is_integer_text(digits),
        })),
        Err(ExprError::Bad(m)) if m.ends_with("is not finite") => bad(m),
        Err(_) => Ok(None),
    }
}

/// Tcl 8.6 reads an integer with a leading zero as octal (`010` is 8); the reader refuses it
/// instead of reading it as 10.
fn check_leading_zero(t: &str) -> Result<(), ExprError> {
    if is_integer_text(t) && t.len() > 1 && t.starts_with('0') {
        return bad(format!(
            "`{t}` has a leading zero, which Tcl reads as octal; write the number without it"
        ));
    }
    Ok(())
}

/// True for text of digits only: no `.` and no exponent.
fn is_integer_text(t: &str) -> bool {
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())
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
        d.iter().map(|d| d.code().as_str()).collect()
    }
    /// The source text each diagnostic points at.
    fn at<'a>(src: &'a str, d: &Diagnostic) -> &'a str {
        match &d.locations[..] {
            [sc_api::diag::Location::Span { start, end, .. }] => {
                &src[*start as usize..*end as usize]
            }
            other => panic!("{other:?}"),
        }
    }
    fn s(v: &Value) -> &str {
        match v {
            Value::Str(x) => &x.value,
            other @ Value::Objects(_) => panic!("not a string: {other:?}"),
        }
    }
    fn q(v: &Value) -> &Query {
        match v {
            Value::Objects(o) => match o.value.as_slice() {
                [ObjSpec::Query(q)] => q,
                other => panic!("not one query: {other:?}"),
            },
            other @ Value::Str(_) => panic!("not objects: {other:?}"),
        }
    }
    fn names(c: &[Command]) -> Vec<&str> {
        c.iter().map(|c| c.name.value.as_str()).collect()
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
        assert_eq!(names(&c), ["cmd", "cmd2", "cmd3"]);
        assert_eq!(c[0].args.len(), 2);
        assert_eq!(s(&c[0].args[1]), "b");
        assert_eq!(c[1].args.len(), 5);
        assert_eq!(s(&c[1].args[1]), "#");
    }

    #[test]
    fn crlf_and_semicolon_comments() {
        let (c, d) = run("x 1;# c\ny 2\r\n# one \\\r\ntwo\r\nz \\\r\n 3\r\nw;#\nv");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(names(&c), ["x", "y", "z", "w", "v"]);
        assert_eq!(s(&c[2].args[0]), "3");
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
    fn top_level_query_rejected() {
        let src = "get_ports x\nall_inputs\nok [get_ports y]";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0002", "SDC0002"]);
        assert_eq!(at(src, &d[0]), "get_ports");
        assert_eq!(names(&c), ["ok"]);
    }

    #[test]
    fn top_level_expr_rejected() {
        let src = "expr 1+2\nok [expr 1+2]";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0002"]);
        assert_eq!(at(src, &d[0]), "expr");
        assert_eq!(names(&c), ["ok"]);
    }

    #[test]
    fn queries_match_the_table() {
        let mut a: Vec<&str> = QUERIES
            .iter()
            .map(|q| q.0)
            .filter(|n| *n != "current_design" && !crate::sdc::constructs::GENERAL.contains(n))
            .collect();
        let mut b: Vec<&str> = crate::sdc::EVALUATED
            .iter()
            .copied()
            .filter(|n| !crate::sdc::constructs::GENERAL.contains(n))
            .collect();
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b);
    }

    #[test]
    fn set_errors() {
        let (c, d) = run("set a\nset a b c\nset [get_ports x] 1\nok");
        assert_eq!(codes(&d), ["SDC0010", "SDC0014", "SDC0005"]);
        assert_eq!(names(&c), ["ok"]);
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
        let src = "x [get_pins -regexp -nocase -hierarchical -quiet {a/* b}] [get_clocks c]\ny [get_cells -bogus a]\nz [get_nets]\nw [all_registers -clock [get_clocks {c1}] -cells]\nv [all_inputs a]";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0003", "SDC0006", "SDC0010", "SDC0014"]);
        assert_eq!(at(src, &d[0]), "-quiet");
        assert_eq!(at(src, &d[1]), "-bogus");
        assert_eq!(at(src, &d[2]), "[get_nets]");
        assert_eq!(at(src, &d[3]), "a");
        assert_eq!(c.len(), 2);
        let p = q(&c[0].args[0]);
        assert!(p.regexp && p.nocase && p.hierarchical);
        assert_eq!(p.patterns, vec!["a/*".to_owned(), "b".to_owned()]);
        let r = q(&c[1].args[0]);
        assert_eq!(r.reg_clocks, vec!["c1".to_owned()]);
        assert_eq!(r.reg_result, Some(RegisterResult::Cells));
    }

    #[test]
    fn pattern_spans_are_exact_in_braces() {
        let src = "x [get_ports {ab {c d} e}] [get_ports $v]";
        let (c, d) = run(&format!("set v {{p q}}\n{src}"));
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(
            q(&c[0].args[0]).patterns,
            ["ab", "c d", "e"].map(str::to_owned)
        );
        // `split_list` gives each element of a braced literal its exact span.
        let text = "x {ab {c d} e}";
        let word = Spanned {
            value: "ab {c d} e".to_owned(),
            span: Span { start: 2, end: 14 },
        };
        let l = split_list(text.as_bytes(), &word, "t").unwrap();
        let got: Vec<_> = l
            .iter()
            .map(|v| &text[v.span.start as usize..v.span.end as usize])
            .collect();
        assert_eq!(got, ["ab", "c d", "e"]);
        // Text that is not the braced body keeps the span of the word.
        let word = Spanned {
            value: "p q".to_owned(),
            span: Span { start: 0, end: 2 },
        };
        let l = split_list(b"$v", &word, "t").unwrap();
        assert!(l.iter().all(|v| v.span == word.span));
    }

    #[test]
    fn register_result_options_exclude_each_other() {
        let src = "x [all_registers -cells -data_pins]\ny [all_registers -cells -cells]\nz";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0011"]);
        assert!(d[0].message.contains("-cells") && d[0].message.contains("-data_pins"));
        assert_eq!(at(src, &d[0]), "-data_pins");
        assert_eq!(names(&c), ["y", "z"]);
    }

    #[test]
    fn clock_option_values() {
        let src = "a [all_registers -clock [get_clocks -regexp c.*]]\nb [all_registers -clock [get_ports p]]\nc [all_registers -clock {}]\nd [all_registers -clock]\ne [all_registers -clock [get_clocks {c1 c2}]]\nf [all_registers -clock [all_inputs]]";
        let (c, d) = run(src);
        assert_eq!(
            codes(&d),
            ["SDC0005", "SDC0005", "SDC0010", "SDC0010", "SDC0005"]
        );
        assert!(d[0].message.contains("-regexp"));
        assert_eq!(names(&c), ["e"]);
        assert_eq!(q(&c[0].args[0]).reg_clocks, ["c1", "c2"].map(str::to_owned));
    }

    #[test]
    fn rise_and_fall_clock_options_are_kept_apart() {
        let src = "a [all_registers -clock c0 -rise_clock {c1 c2} -fall_clock [get_clocks c3] -clock_pins]\n\
                   b [all_registers -rise_clock]\n\
                   c [all_registers -fall_clock {}]\n\
                   d [all_registers -rise_clock [get_clocks -nocase c1]]\n\
                   e [all_registers -fall_clock [get_ports p]]";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0010", "SDC0010", "SDC0005", "SDC0005"]);
        assert!(d[0].message.contains("`-rise_clock`"), "{}", d[0].message);
        assert!(d[1].message.contains("`-fall_clock`"), "{}", d[1].message);
        assert!(d[2].message.contains("`-rise_clock`"), "{}", d[2].message);
        assert!(d[3].message.contains("`-fall_clock`"), "{}", d[3].message);
        assert_eq!(names(&c), ["a"]);
        let r = q(&c[0].args[0]);
        assert_eq!(r.reg_clocks, ["c0"].map(str::to_owned));
        assert_eq!(r.reg_rise_clocks, ["c1", "c2"].map(str::to_owned));
        assert_eq!(r.reg_fall_clocks, ["c3"].map(str::to_owned));
        assert_eq!(r.reg_result, Some(RegisterResult::ClockPins));
    }

    #[test]
    fn query_in_a_larger_word_is_a_wrong_type() {
        let src = "a x[get_ports p]\nb [get_ports p]y\nc ok";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0005", "SDC0005"]);
        assert_eq!(at(src, &d[0]), "x[get_ports p]");
        assert!(d[0].message.contains("white space"), "{}", d[0].message);
        assert_eq!(at(src, &d[1]), "[get_ports p]y");
        assert_eq!(names(&c), ["c"]);
    }

    #[test]
    fn expr_arithmetic() {
        let (c, d) = run(
            "set p 2.5\nx [expr {2 * $p + 1}] [expr {(1 + 2) * -3}] [expr 7.0 / 2] [expr {-0.0}] [expr {1e3}] [expr {0.1 + 0.2}] [expr {100}]",
        );
        assert!(d.is_empty(), "{d:?}");
        let v: Vec<_> = c[0].args.iter().map(s).collect();
        assert_eq!(
            v,
            ["6", "-9", "3.5", "0", "1e3", "0.30000000000000004", "100"]
        );
    }

    #[test]
    fn integer_division_must_be_whole() {
        let src = "a [expr 7/2]\nb [expr 7.0/2]\nc [expr 8/2]\nd [expr {1 + 7/2}]\nset n 7\ne [expr {$n/2}]\nf [expr {-7/2}]\ng [expr 7/2.0]\nh [expr 7e0/2]";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0008"; 4]);
        let want = [
            "[expr 7/2]",
            "[expr {1 + 7/2}]",
            "[expr {$n/2}]",
            "[expr {-7/2}]",
        ];
        for (d, w) in d.iter().zip(want) {
            assert_eq!(at(src, d), w);
            assert!(d.message.contains("write 10.0/4"), "{}", d.message);
        }
        let v: Vec<_> = c.iter().map(|c| s(&c.args[0])).collect();
        assert_eq!(v, ["3.5", "4", "3.5", "3.5"]);
        assert_eq!(names(&c), ["b", "c", "g", "h"]);
    }

    #[test]
    fn namespaced_variables_are_not_supported() {
        let src = "set x 1\na $::x\nb $ns::x\nc [expr {$::x + 1}]\nd ${::x}\ne $x::y";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0002"; 5]);
        for d in &d {
            assert!(!d.message.contains('#'), "{}", d.message);
            assert!(
                d.message.contains("namespaced variables are not supported"),
                "{}",
                d.message
            );
        }
        let want = ["$::x", "$ns::x", "[expr {$::x + 1}]", "${::x}", "$x::y"];
        for (d, w) in d.iter().zip(want) {
            assert_eq!(at(src, d), w);
        }
        assert!(c.is_empty(), "{c:?}");
    }

    #[test]
    fn numeric_and_unicode_escapes_are_syntax_errors() {
        let src = "a \"\\x41\"\nb \"\\u00e9\"\nc \"\\U0001F600\"\nd \"\\101\"\ne \"\\0\"\nf \"\\n\\t\"\ng \\x41";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0001"; 6]);
        let want = ["\\x", "\\u", "\\U", "\\1", "\\0", "\\x"];
        for (d, w) in d.iter().zip(want) {
            assert_eq!(at(src, d), w);
        }
        assert_eq!(names(&c), ["f"]);
    }

    #[test]
    fn control_character_escapes_are_syntax_errors() {
        let src = "a \"\\a\"\nb \"\\b\"\nc \"\\f\"\nd \"\\v\"\ne \"\\q\"";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0001"; 4]);
        for (d, w) in d.iter().zip(["\\a", "\\b", "\\f", "\\v"]) {
            assert_eq!(at(src, d), w);
        }
        assert_eq!(names(&c), ["e"]);
    }

    #[test]
    fn expr_text_is_shortest_round_trip() {
        let (c, d) = run(
            "x [expr {1e300}] [expr {1e-300}] [expr {1.5e-7}] [expr {123456789}] [expr {0.001}]",
        );
        assert!(d.is_empty(), "{d:?}");
        let v: Vec<_> = c[0].args.iter().map(s).collect();
        assert_eq!(v, ["1e300", "1e-300", "1.5e-7", "123456789", "1e-3"]);
        for t in &v {
            assert!(t.parse::<f64>().is_ok());
        }
    }

    #[test]
    fn expr_rejects_non_finite() {
        let src = "a [expr {1 / 0}]\nb [expr {1e999}]\nc [expr {-abc}]\nd [expr {1e308 * 10}]\ne [expr {}]\nf [expr {0 / 0}]\ng ok";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0008"; 6]);
        let want = [
            "[expr {1 / 0}]",
            "[expr {1e999}]",
            "[expr {-abc}]",
            "[expr {1e308 * 10}]",
            "[expr {}]",
            "[expr {0 / 0}]",
        ];
        for (d, w) in d.iter().zip(want) {
            assert_eq!(at(src, d), w);
        }
        assert_eq!(names(&c), ["g"]);
    }

    #[test]
    fn expr_variables_are_checked_and_charged() {
        let (_, d) = run("set big 1e1\nset bad abc\nx [expr {$bad + 1}]\ny [expr {$big * $big}]");
        assert_eq!(codes(&d), ["SDC0008"]);
        // A long numeric string is refused before parsing.
        let long = "1".repeat(100);
        let (_, d) = run(&format!("set n {long}\nx [expr {{$n}}]"));
        assert_eq!(codes(&d), ["SDC0008"]);
        // A big variable used again and again in a braced expr runs out of budget.
        let big = "9".repeat(1 << 20);
        let mut src = format!("set big {big}\n");
        for _ in 0..80 {
            src.push_str("x [expr {$big}]\n");
        }
        let (c, d) = run(&src);
        assert!(c.is_empty(), "{c:?}");
        assert_eq!(d.last().map(|d| d.code().as_str()), Some("SDC0009"));
        assert!(d.len() < 80, "stopped early");
    }

    #[test]
    fn forbidden_tcl_has_spans() {
        let src = "set l 1\na [lindex $l 0]\nb \"[foreach x {1 2} {y}]\"\nc [proc x {} {}]\ncreate_clock -period 1 clk\n";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0013"; 3]);
        assert_eq!(at(src, &d[0]), "[lindex $l 0]");
        assert_eq!(at(src, &d[1]), "[foreach x {1 2} {y}]");
        assert_eq!(at(src, &d[2]), "[proc x {} {}]");
        assert_eq!(names(&c), ["create_clock"]);
    }

    #[test]
    fn undefined_variable() {
        let src = "a $nope\nb ${nope2}\nc ok\nd [expr {$nope3 + 1}]\ne \"x$nope4\"";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0007"; 4]);
        assert_eq!(at(src, &d[0]), "$nope");
        assert_eq!(at(src, &d[1]), "${nope2}");
        assert_eq!(at(src, &d[2]), "[expr {$nope3 + 1}]");
        assert_eq!(at(src, &d[3]), "$nope4");
        assert_eq!(names(&c), ["c"]);
    }

    #[test]
    fn nesting_limit() {
        let deep = |n: usize| format!("x {}1{}", "[expr ".repeat(n), "]".repeat(n));
        let (c, d) = run(&deep(64));
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(s(&c[0].args[0]), "1");
        let (c, d) = run(&format!("{}\nok", deep(65)));
        assert_eq!(codes(&d), ["SDC0009"]);
        assert_eq!(names(&c), ["ok"]);
        let (c, d) = run(&format!("x {}{}\nok", "{".repeat(65), "}".repeat(65)));
        assert_eq!(codes(&d), ["SDC0009"]);
        assert_eq!(names(&c), ["ok"]);
        let (c, d) = run(&format!(
            "x [expr {}1{}]\nok",
            "(".repeat(65),
            ")".repeat(65)
        ));
        assert_eq!(codes(&d), ["SDC0009"]);
        assert_eq!(names(&c), ["ok"]);
    }

    #[test]
    fn unclosed_delimiters() {
        for (src, bad) in [
            ("x {a\ny 1", "{"),
            ("x \"a\ny 1", "\""),
            ("x [expr 1\ny 1", "["),
            ("x {a}b\ny 1", "{a}b"),
        ] {
            let (c, d) = run(src);
            assert_eq!(codes(&d), ["SDC0001"], "{src}");
            if bad.len() == 1 {
                assert_eq!(at(src, &d[0]), bad, "{src}");
            }
            assert_eq!(names(&c), ["y"], "{src}");
        }
        let (_, d) = run("x a\ny {b\nc");
        assert_eq!(codes(&d), ["SDC0001"]);
        let src = "x \"a ${b\"";
        let (_, d) = run(src);
        assert_eq!(codes(&d), ["SDC0001"]);
        assert_eq!(at(src, &d[0]), "${");
    }

    #[test]
    fn continuation_in_a_bracket_starts_a_word() {
        let (c, d) = run("x [get_ports \\\n{a]}]\ny");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(q(&c[0].args[0]).patterns, vec!["a]".to_owned()]);
    }

    #[test]
    fn spans_never_split_a_character() {
        for (src, bad) in [
            ("x \"a\"\u{e9}\ny", "\"a\""),
            ("x {a}\u{e9}\u{e9}\ny", "{a}"),
        ] {
            let (c, d) = run(src);
            assert_eq!(codes(&d), ["SDC0001"], "{src}");
            assert_eq!(at(src, &d[0]), bad, "{src}");
            assert_eq!(names(&c), ["y"], "{src}");
        }
    }

    #[test]
    fn resume_skips_the_bad_token() {
        // The text after `}` is the error; the `b}c` inside the braces is not a command.
        let src = "x {a\nb}c\ny";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0001"]);
        assert_eq!(at(src, &d[0]), "{a\nb}");
        assert_eq!(names(&c), ["y"]);
    }

    #[test]
    fn sdc_version() {
        for v in ["1.1", "1.2", "1.9", "2.0", "2.1", "2.2"] {
            let (c, d) = run(&format!("set sdc_version {v}"));
            assert!(c.is_empty() && d.is_empty(), "{v}: {c:?} {d:?}");
        }
        for v in [
            "1.0", "2.3", "3.0", "x", "1.10", "01.1", "1.", "2.1.0", "-1.1", " 1.1",
        ] {
            let src = format!("set sdc_version {{{v}}}");
            let (c, d) = run(&src);
            assert!(c.is_empty(), "{c:?}");
            assert_eq!(codes(&d), ["SDC0012"], "{v}");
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
    fn plain_text_is_not_charged() {
        // 70 MiB of literal words and no variable: the budget is for variables only.
        let word = "x".repeat(4096);
        let line = format!("cmd \"{word}\" {{{word}}}\n");
        let n = (70 << 20) / (2 * word.len());
        let (c, d) = run(&line.repeat(n));
        assert!(d.is_empty(), "{:?}", d.first());
        assert_eq!(c.len(), n);
    }

    #[test]
    fn negative_numbers_in_queries_are_values() {
        let (c, d) = run("a [get_ports -1 -.5 -1e3]\nb [get_ports -bogus x]");
        assert_eq!(codes(&d), ["SDC0006"]);
        assert_eq!(q(&c[0].args[0]).patterns, ["-1", "-.5", "-1e3"]);
    }

    #[test]
    fn non_utf8_is_an_error() {
        let (c, d) = eval(b"x \xff", "t.sdc");
        assert!(c.is_empty(), "{c:?}");
        assert_eq!(codes(&d), ["SDC0001"]);
        assert!(matches!(
            &d[0].locations[..],
            [sc_api::diag::Location::Span {
                start: 2,
                end: 3,
                ..
            }]
        ));
    }

    #[test]
    fn list_is_a_brace_list_in_brackets() {
        // `[list a {b c} d]` has the same elements as the braced list `{a {b c} d}`.
        let (c, d) = run("x [list a {b c} d]\ny {a {b c} d}");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(s(&c[0].args[0]), "a {b c} d");
        let list = |v: &Value| match v {
            Value::Str(w) => split_list(b"", w, "t.sdc")
                .unwrap()
                .into_iter()
                .map(|e| e.value)
                .collect::<Vec<_>>(),
            Value::Objects(_) => panic!("{v:?}"),
        };
        assert_eq!(list(&c[0].args[0]), ["a", "b c", "d"]);
        assert_eq!(list(&c[0].args[0]), list(&c[1].args[0]));
    }

    #[test]
    fn list_works_as_a_value_and_in_a_variable() {
        let (c, d) = run("set l [list p1 {p 2}]\nx [get_ports $l]\ny [get_ports [list a b]]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(q(&c[0].args[0]).patterns, ["p1", "p 2"]);
        assert_eq!(q(&c[1].args[0]).patterns, ["a", "b"]);
    }

    #[test]
    fn list_quotes_elements_that_need_it() {
        let (c, d) = run("x [list] [list {}] [list {a b}] [list {{x}}] [list a\\ b]");
        assert!(d.is_empty(), "{d:?}");
        let got: Vec<&str> = c[0].args.iter().map(s).collect();
        assert_eq!(got, ["", "{}", "{a b}", "{{x}}", "{a b}"]);
    }

    #[test]
    fn list_of_queries_is_the_queries_in_order() {
        let (c, d) = run("x [list [get_ports a] [get_pins b]]");
        assert!(d.is_empty(), "{d:?}");
        let Value::Objects(o) = &c[0].args[0] else {
            panic!("{:?}", c[0].args[0]);
        };
        let kinds: Vec<QueryKind> = o
            .value
            .iter()
            .map(|o| match o {
                ObjSpec::Query(q) => q.kind,
                ObjSpec::Name { .. } => panic!("{o:?}"),
            })
            .collect();
        assert_eq!(kinds, [QueryKind::Ports, QueryKind::Pins]);
    }

    #[test]
    fn list_cannot_mix_text_and_queries() {
        let src = "x [list a [get_ports b]]";
        let (c, d) = run(src);
        assert!(c.is_empty(), "{c:?}");
        assert_eq!(codes(&d), ["SDC0005"]);
        assert_eq!(at(src, &d[0]), "[list a [get_ports b]]");
        assert!(d[0].message.contains("mix"), "{}", d[0].message);
    }

    #[test]
    fn list_element_with_unbalanced_braces_is_refused() {
        // Tcl would escape the brace; the list splitter has no escapes, so it is refused.
        let src = "x [list {a b\\{}]";
        let (_, d) = run(src);
        assert_eq!(codes(&d), ["SDC0002"]);
        assert_eq!(at(src, &d[0]), "{a b\\{}");
        assert!(
            d[0].message.contains("unbalanced brace"),
            "{}",
            d[0].message
        );
    }

    #[test]
    fn top_level_list_rejected() {
        let src = "list a b\nok [list a b]";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0002"]);
        assert_eq!(at(src, &d[0]), "list");
        assert_eq!(names(&c), ["ok"]);
    }

    #[test]
    fn list_size_is_limited_and_charged() {
        let many = "a ".repeat((1 << 20) + 1);
        let (_, d) = run(&format!("x [list {many}]"));
        assert_eq!(codes(&d), ["SDC0009"]);
        let mut src = String::from("set a [list xxxxxxxxxxxxxxxx]\n");
        for _ in 0..40 {
            src.push_str("set a [list $a $a]\n");
        }
        let (_, d) = run(&src);
        assert!(codes(&d).contains(&"SDC0009"), "{:?}", codes(&d));
    }

    fn first_query(c: &[Command]) -> &Query {
        q(&c.last().unwrap().args[0])
    }

    #[test]
    fn separator_splits_levels_into_model_form() {
        let (c, d) = run("set_hierarchy_separator .\nx [get_cells {u1.u2.r*}]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(names(&c), ["x"]);
        assert_eq!(first_query(&c).patterns, ["u1/u2/r*"]);
        for (sep, text) in [('@', "u1@r"), ('^', "u1^r"), ('#', "u1#r"), ('|', "u1|r")] {
            let (c, d) = run(&format!(
                "set_hierarchy_separator {{{sep}}}\nx [get_pins {{{text}}}]"
            ));
            assert!(d.is_empty(), "{sep}: {d:?}");
            assert_eq!(first_query(&c).patterns, ["u1/r"], "{sep}");
        }
    }

    #[test]
    fn dotted_generate_name_splits_at_every_separator() {
        // Pinned: under `.` a generate name `gen[0].u.x` is three levels, as today.
        let (c, d) = run("set_hierarchy_separator .\nx [get_cells {gen[0].u.x}]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(first_query(&c).patterns, ["gen[0]/u/x"]);
    }

    #[test]
    fn slash_name_under_the_default_separator_is_kept() {
        let (c, d) = run("set_hierarchy_separator /\nx [get_cells {gen[0].u/x}]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(first_query(&c).patterns, ["gen[0].u/x"]);
    }

    #[test]
    fn current_instance_joins_below_the_current_instance() {
        let (c, d) = run("current_instance a/b\nset_hierarchy_separator .\nx [get_cells {c.d}]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(first_query(&c).patterns, ["a/b/c/d"]);
    }

    #[test]
    fn separator_can_return_to_the_default() {
        let (c, d) =
            run("set_hierarchy_separator .\nset_hierarchy_separator /\nx [get_cells a/b.c]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(first_query(&c).patterns, ["a/b.c"]);
    }

    #[test]
    fn default_separator_keeps_names() {
        let (c, d) = run("x [get_cells {a/b.c|d}]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(first_query(&c).patterns, ["a/b.c|d"]);
    }

    #[test]
    fn separator_must_be_one_of_the_six() {
        for bad in ["ab", "x", "\"\"", "{ }", "-", "\\\\"] {
            let src = format!("set_hierarchy_separator {bad}");
            let (c, d) = run(&src);
            assert_eq!(names(&c), Vec::<&str>::new(), "{bad}");
            assert_eq!(codes(&d), ["SDC0005"], "{bad}");
            assert!(d[0].message.contains("/ @ ^ # . |"), "{}", d[0].message);
        }
        let (_, d) = run("set_hierarchy_separator");
        assert_eq!(codes(&d), ["SDC0010"]);
        let src = "set_hierarchy_separator . /";
        let (_, d) = run(src);
        assert_eq!(codes(&d), ["SDC0014"]);
        assert_eq!(at(src, &d[0]), "/");
        let (_, d) = run("set_hierarchy_separator [get_ports a]");
        assert_eq!(codes(&d), ["SDC0005"]);
    }

    #[test]
    fn name_with_both_separators_is_not_representable() {
        let src = "set_hierarchy_separator .\nx [get_cells {a/b.c}]";
        let (c, d) = run(src);
        assert!(c.is_empty(), "{c:?}");
        assert_eq!(codes(&d), ["SDC0017"]);
        assert_eq!(at(src, &d[0]), "[get_cells {a/b.c}]");
        assert!(d[0].message.contains("a/b.c"), "{}", d[0].message);
        assert!(d[0].message.contains("`.`"), "{}", d[0].message);
    }

    #[test]
    fn regexp_under_another_separator_is_not_representable() {
        let (c, d) = run("set_hierarchy_separator .\nx [get_cells -regexp {a.b}]");
        assert_eq!(names(&c), Vec::<&str>::new());
        assert_eq!(codes(&d), ["SDC0017"]);
        assert!(d[0].message.contains("-regexp"), "{}", d[0].message);
        let (c, d) = run("x [get_cells -regexp {a.b}]");
        assert!(d.is_empty(), "{d:?}");
        assert!(first_query(&c).regexp);
    }

    #[test]
    fn flat_objects_refuse_either_separator_under_another() {
        for q in [
            "get_ports {a.b}",
            "get_ports {a/b}",
            "get_clocks {a.b}",
            "get_clocks {a/b}",
        ] {
            let (c, d) = run(&format!("set_hierarchy_separator .\nx [{q}]"));
            assert!(c.is_empty(), "{q}");
            assert_eq!(codes(&d), ["SDC0017"], "{q}");
        }
        let (c, d) = run("set_hierarchy_separator .\nx [get_ports {a_b}] [get_clocks clk]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn hsc_sets_the_separator_of_one_query() {
        let (c, d) = run("x [get_pins -hsc . {u1.u2.D}] [get_nets -hsc | {a|b}] [get_pins u1/D]");
        assert!(d.is_empty(), "{d:?}");
        let qs: Vec<&Query> = c[0].args.iter().map(q).collect();
        assert_eq!(qs[0].patterns, ["u1/u2/D"]);
        assert_eq!(qs[1].patterns, ["a/b"]);
        assert_eq!(qs[2].patterns, ["u1/D"]);
        let (_, d) = run("x [get_pins -hsc ab u1]");
        assert_eq!(codes(&d), ["SDC0005"]);
        let (_, d) = run("x [get_pins -hsc]");
        assert_eq!(codes(&d), ["SDC0010"]);
        let (_, d) = run("x [get_cells -hsc . u1]");
        assert_eq!(codes(&d), ["SDC0006"]);
    }

    #[test]
    fn current_instance_prefixes_names_of_hierarchical_queries() {
        let src = "current_instance u1\na [get_cells r*]\ncurrent_instance u2\nb [get_pins {r/D}]\nc [get_nets n]\ncurrent_instance\nd [get_cells r*]";
        let (c, d) = run(src);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(names(&c), ["a", "b", "c", "d"]);
        assert_eq!(q(&c[0].args[0]).patterns, ["u1/r*"]);
        assert_eq!(q(&c[1].args[0]).patterns, ["u1/u2/r/D"]);
        assert_eq!(q(&c[2].args[0]).patterns, ["u1/u2/n"]);
        assert_eq!(q(&c[3].args[0]).patterns, ["r*"]);
    }

    #[test]
    fn current_instance_prefixes_every_pattern() {
        let (c, d) = run("current_instance u1\nx [get_cells {a b}]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(first_query(&c).patterns, ["u1/a", "u1/b"]);
    }

    #[test]
    fn current_instance_uses_the_separator_in_force() {
        let src = "set_hierarchy_separator .\ncurrent_instance a.b\nx [get_pins c.D]\nset_hierarchy_separator /\ny [get_pins e/F]";
        let (c, d) = run(src);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(q(&c[0].args[0]).patterns, ["a/b/c/D"]);
        assert_eq!(q(&c[1].args[0]).patterns, ["a/b/e/F"]);
    }

    #[test]
    fn current_instance_takes_a_cell_query() {
        let (c, d) = run("current_instance u1\ncurrent_instance [get_cells u2]\nx [get_cells r]");
        assert!(d.is_empty(), "{d:?}");
        // The query is relative to `u1`, so the new instance is `u1/u2`.
        assert_eq!(first_query(&c).patterns, ["u1/u2/r"]);
    }

    #[test]
    fn a_query_in_a_variable_keeps_the_instance_it_was_made_in() {
        let (c, d) = run("set q [get_cells a]\ncurrent_instance u1\nx $q [get_cells a]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(q(&c[0].args[0]).patterns, ["a"]);
        assert_eq!(q(&c[0].args[1]).patterns, ["u1/a"]);
    }

    #[test]
    fn current_instance_argument_is_a_plain_instance_name() {
        for (arg, what) in [
            ("{u1/*}", "wildcard"),
            ("{u?}", "wildcard"),
            ("{a//b}", "empty"),
            ("{/a}", "empty"),
            ("{a/}", "empty"),
            ("\"\"", "empty"),
            ("{a/..}", ".."),
            ("{.}", "."),
        ] {
            let src = format!("current_instance {arg}");
            let (c, d) = run(&src);
            assert_eq!(names(&c), Vec::<&str>::new());
            assert_eq!(codes(&d), ["SDC0005"], "{arg}");
            assert!(d[0].message.contains(what), "{arg}: {}", d[0].message);
        }
        let (_, d) = run("current_instance [get_cells -regexp u1]");
        assert_eq!(codes(&d), ["SDC0005"]);
        let (_, d) = run("current_instance [get_cells {a b}]");
        assert_eq!(codes(&d), ["SDC0005"]);
        let (_, d) = run("current_instance [get_ports p]");
        assert_eq!(codes(&d), ["SDC0005"]);
        let src = "current_instance u1 u2";
        let (_, d) = run(src);
        assert_eq!(codes(&d), ["SDC0014"]);
        assert_eq!(at(src, &d[0]), "u2");
    }

    #[test]
    fn queries_that_cannot_be_relative_are_errors() {
        for (q, what) in [
            ("get_ports p", "get_ports"),
            ("get_clocks c", "get_clocks"),
            ("all_inputs", "all_inputs"),
            ("all_outputs", "all_outputs"),
            ("all_registers", "all_registers"),
            ("get_cells -regexp a", "-regexp"),
            ("get_cells -nocase a", "-nocase"),
            ("get_cells -hierarchical a", "-hierarchical"),
            ("get_pins {/a}", "begins with"),
        ] {
            let src = format!("current_instance u1\nx [{q}]");
            let (c, d) = run(&src);
            assert!(c.is_empty(), "{q}");
            assert_eq!(codes(&d), ["SDC0016"], "{q}");
            assert!(d[0].message.contains(what), "{q}: {}", d[0].message);
            assert!(d[0].message.contains("u1"), "{q}: {}", d[0].message);
        }
        // At the top they are fine again.
        let (_, d) = run("current_instance u1\ncurrent_instance\nx [get_ports p] [all_inputs]");
        assert!(d.is_empty(), "{d:?}");
    }

    #[test]
    fn instance_path_is_charged_to_the_budget() {
        let long = "a".repeat(1 << 16);
        let mut src = format!("current_instance {long}\n");
        for _ in 0..2000 {
            src.push_str("x [get_cells p]\n");
        }
        let (_, d) = run(&src);
        assert!(codes(&d).contains(&"SDC0009"), "{:?}", codes(&d).len());
    }

    #[test]
    fn hsc_twice_is_an_error() {
        let src = "x [get_pins -hsc . -hsc | {a.b}]";
        let (_, d) = run(src);
        assert_eq!(codes(&d), ["SDC0014"]);
        assert_eq!(at(src, &d[0]), "-hsc");
    }

    #[test]
    fn messages_do_not_copy_a_long_instance_path() {
        let long = "a".repeat(1 << 16);
        let src = format!("current_instance {long}\nx [all_inputs]");
        let (_, d) = run(&src);
        assert_eq!(codes(&d), ["SDC0016"]);
        assert!(d[0].message.len() < 400, "{}", d[0].message.len());
        assert!(d[0].message.contains("aaa..."), "{}", d[0].message);
    }

    #[test]
    fn many_levels_are_charged_with_their_overhead() {
        // One-letter levels: the text alone would stay far below the budget.
        let path = "a/".repeat(1 << 21);
        let mut src = String::new();
        for _ in 0..12 {
            src.push_str(&["current_instance ", &path, "a\n"].concat());
        }
        let (_, d) = run(&src);
        assert!(codes(&d).contains(&"SDC0009"), "{:?}", codes(&d));
    }

    #[test]
    fn current_instance_list_is_not_one_level() {
        let src = "current_instance {u1 u2}";
        let (c, d) = run(src);
        assert_eq!(names(&c), Vec::<&str>::new());
        assert_eq!(codes(&d), ["SDC0014"]);
        assert_eq!(at(src, &d[0]), "{u1 u2}");
        assert!(d[0].message.contains("list of 2"), "{}", d[0].message);
        // A one element list is that element.
        let (c, d) = run("current_instance {u1}\nx [get_cells r]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(first_query(&c).patterns, ["u1/r"]);
    }

    #[test]
    fn backslash_under_another_separator_is_not_representable() {
        for src in [
            "set_hierarchy_separator .\nx [get_cells {a\\.b}]",
            "set_hierarchy_separator .\nx [get_ports {a\\.b}]",
            "set_hierarchy_separator .\ncurrent_instance {a\\.b}",
        ] {
            let (_, d) = run(src);
            assert_eq!(codes(&d), ["SDC0017"], "{src}");
            assert!(d[0].message.contains("backslash"), "{}", d[0].message);
        }
        // With the default separator a backslash is an ordinary character.
        let (c, d) = run("x [get_cells {a\\.b}]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(first_query(&c).patterns, ["a\\.b"]);
    }

    #[test]
    fn huge_instance_path_stops_at_the_budget() {
        let path = "a/".repeat(1 << 21);
        let src = format!("current_instance {path}a\nx [get_cells r]");
        let (c, d) = run(&src);
        assert_eq!(codes(&d), ["SDC0009"]);
        assert_eq!(names(&c), Vec::<&str>::new());
    }

    fn obj_query(o: &ObjSpec) -> &Query {
        match o {
            ObjSpec::Query(q) => q,
            ObjSpec::Name { .. } => panic!("a name: {o:?}"),
        }
    }

    #[test]
    fn query_options_of_objects_filter_leaf_and_segments() {
        let src = "x [get_pins -leaf -filter {@pin_direction == in} -of_objects [get_nets -segments -of_objects [get_pins u5/Y]]]";
        let (c, d) = run(src);
        assert!(d.is_empty(), "{d:?}");
        let pins = first_query(&c);
        assert_eq!(pins.kind, QueryKind::Pins);
        assert!(pins.leaf && !pins.segments);
        assert_eq!(pins.filter.as_deref(), Some("@pin_direction == in"));
        assert_eq!(pins.patterns, Vec::<String>::new());
        let [net] = pins.of_objects.as_slice() else {
            panic!("{pins:?}");
        };
        let net = obj_query(net);
        assert_eq!(net.kind, QueryKind::Nets);
        assert!(net.segments && !net.leaf);
        assert_eq!(obj_query(&net.of_objects[0]).patterns, ["u5/Y"]);
        // A bare name is a name.
        let (c, d) = run("x [get_cells -of_objects {u1/Y u2/Y}]");
        assert!(d.is_empty(), "{d:?}");
        let cells = first_query(&c);
        assert!(
            matches!(&cells.of_objects[..], [ObjSpec::Name { text, .. }, ObjSpec::Name { .. }] if text == "u1/Y")
        );
    }

    #[test]
    fn filter_alone_is_a_query_and_the_options_are_checked() {
        let (c, d) = run("x [get_cells -hierarchical -filter {full_name =~ *u1*}]");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(first_query(&c).filter.as_deref(), Some("full_name =~ *u1*"));
        let src = "a [get_cells -filter]\nb [get_cells -filter x -filter y a]\nc [get_cells -leaf a]\nd [get_ports -filter x a]\ne [get_pins -segments a]\nf [get_nets -leaf a]\ng [get_pins -of_objects]\nh [get_pins -of_objects a -of_objects b]";
        let (_, d) = run(src);
        assert_eq!(
            codes(&d),
            [
                "SDC0010", "SDC0014", "SDC0006", "SDC0006", "SDC0006", "SDC0006", "SDC0010",
                "SDC0014"
            ]
        );
        assert!(d[0].message.contains("`-filter` needs"), "{}", d[0].message);
        assert!(d[1].message.contains("more than once"), "{}", d[1].message);
        assert!(
            d[2].message.contains("`get_cells` has no option `-leaf`"),
            "{}",
            d[2].message
        );
        assert!(
            d[3].message.contains("`get_ports` has no option `-filter`"),
            "{}",
            d[3].message
        );
    }

    #[test]
    fn a_short_option_is_read_as_the_option_with_a_note() {
        let src = "x [get_cells -h a]";
        let (c, d) = run(src);
        assert_eq!(codes(&d), ["SDC0022"]);
        assert_eq!(at(src, &d[0]), "-h");
        assert!(
            d[0].message
                .contains("`-h` of `get_cells` is read as `-hierarchical`"),
            "{}",
            d[0].message
        );
        assert!(first_query(&c).hierarchical);
        let (c, d) = run("x [get_pins -hier a]\ny [get_nets -of u1/n]");
        assert_eq!(codes(&d), ["SDC0022", "SDC0022"]);
        assert!(q(&c[0].args[0]).hierarchical);
        assert_eq!(q(&c[1].args[0]).of_objects.len(), 1);
        // An option that two options start with is not read.
        let src = "x [get_pins -h a]";
        let (_, d) = run(src);
        assert_eq!(codes(&d), ["SDC0026"]);
        assert!(
            d[0].message
                .contains("not clear: it starts `-hierarchical`, `-hsc`"),
            "{}",
            d[0].message
        );
        // The whole name of one option wins over the start of another.
        let (_, d) = run("x [get_pins -hsc / a]");
        assert!(d.is_empty(), "{d:?}");
        // An error row is still an error when written short.
        let (_, d) = run("x [all_registers -no_h]");
        assert_eq!(codes(&d), ["SDC0022", "SDC0002"]);
    }

    #[test]
    fn a_digit_bracket_is_the_index_of_a_bus_bit() {
        let src =
            "x [get_pins u1/in_o[38]]\ny [get_ports {a[0]}]\nz a[12]b\nw [get_pins u/q[1][2]]";
        let (c, d) = run(src);
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(q(&c[0].args[0]).patterns, ["u1/in_o[38]"]);
        let Value::Str(z) = &c[2].args[0] else {
            panic!("{:?}", c[2]);
        };
        assert_eq!(z.value, "a[12]b");
        let Value::Objects(w) = &c[3].args[0] else {
            panic!("{:?}", c[3]);
        };
        assert_eq!(obj_query(&w.value[0]).patterns, ["u/q[1][2]"]);
        // A bracket that holds anything else is still a command.
        let src = "x a[b]\ny a[1a]\nz a[]";
        let (_, d) = run(src);
        assert_eq!(codes(&d), ["SDC0013", "SDC0013", "SDC0013"]);
        assert_eq!(at(src, &d[0]), "[b]");
    }

    #[test]
    fn get_clock_is_get_clocks_and_load_of_is_a_form() {
        let (c, d) = run("x [get_clock -regexp {c.*}]\ny [load_of lib/cell/A]");
        assert!(d.is_empty(), "{d:?}");
        let clocks = q(&c[0].args[0]);
        assert_eq!(clocks.kind, QueryKind::Clocks);
        assert!(clocks.regexp);
        let lib = q(&c[1].args[0]);
        assert_eq!(lib.kind, QueryKind::LibPin);
        assert_eq!(lib.patterns, ["lib/cell/A"]);
        let src = "a [load_of]\nb [load_of x y]\nc [load_of a/b]\nd [load_of a//c]\ne [get_clock]\nf [gpo u6/Y]\nload_of a/b/c";
        let (_, d) = run(src);
        assert_eq!(
            codes(&d),
            [
                "SDC0010", "SDC0014", "SDC0005", "SDC0005", "SDC0010", "SDC0013", "SDC0002"
            ]
        );
        // `gpo` is not a command of SDC 2.2: it is refused at its place.
        assert_eq!(at(src, &d[5]), "[gpo u6/Y]");
        assert!(
            d[5].message.contains("`gpo` is not allowed"),
            "{}",
            d[5].message
        );
        assert!(
            d[2].message.contains("library/cell/pin"),
            "{}",
            d[2].message
        );
        assert!(
            d[6].message.contains("only works inside brackets"),
            "{}",
            d[6].message
        );
    }

    #[test]
    fn a_collection_in_a_word_makes_names_and_objects() {
        let src = "set c [get_ports a*]\nx [get_ports \"b ${c} d*\"]";
        let (c, d) = run(src);
        assert!(d.is_empty(), "{d:?}");
        let ports = first_query(&c);
        assert_eq!(ports.patterns, ["b", "d*"]);
        let [only] = ports.objects.as_slice() else {
            panic!("{ports:?}");
        };
        assert_eq!(obj_query(only).patterns, ["a*"]);
        // A word of names and a collection is a list of both for any command.
        let (c, d) = run("set c [get_ports a*]\nx \"n1 $c\"");
        assert!(d.is_empty(), "{d:?}");
        let Value::Objects(o) = &c[0].args[0] else {
            panic!("{:?}", c[0]);
        };
        assert!(
            matches!(&o.value[..], [ObjSpec::Name { text, .. }, ObjSpec::Query(_)] if text == "n1")
        );
        // The collection has to stand apart.
        let (_, d) = run("set c [get_ports a*]\nx \"n1$c\"\ny \"${c}n2\"");
        assert_eq!(codes(&d), ["SDC0005", "SDC0005"]);
        assert!(d[0].message.contains("separated"), "{}", d[0].message);
    }

    #[test]
    fn append_to_collection_grows_the_variable() {
        let src = "set b [get_ports IOA*]\nappend_to_collection b [get_ports IOB*]\nappend_to_collection -unique b [get_ports IOB*]\nappend_to_collection fresh [get_ports c]\nx $b $fresh";
        let (c, d) = run(src);
        assert!(d.is_empty(), "{d:?}");
        let Value::Objects(b) = &c[0].args[0] else {
            panic!("{:?}", c[0]);
        };
        let pats: Vec<&Vec<String>> = b.value.iter().map(|o| &obj_query(o).patterns).collect();
        assert_eq!(pats, [&vec!["IOA*".to_owned()], &vec!["IOB*".to_owned()]]);
        let Value::Objects(f) = &c[0].args[1] else {
            panic!("{:?}", c[0]);
        };
        assert_eq!(f.value.len(), 1);
        let src = "append_to_collection\nappend_to_collection v\nappend_to_collection v [get_ports a] extra\nappend_to_collection v text\nappend_to_collection -x v [get_ports a]\nappend_to_collection -unique -unique v [get_ports a]\nset t 1\nappend_to_collection t [get_ports a]\nappend_to_collection [get_ports a] [get_ports b]";
        let (_, d) = run(src);
        assert_eq!(
            codes(&d),
            [
                "SDC0010", "SDC0010", "SDC0014", "SDC0005", "SDC0006", "SDC0014", "SDC0005",
                "SDC0005"
            ]
        );
        assert!(d[3].message.contains("not text"), "{}", d[3].message);
        assert!(d[6].message.contains("holds text"), "{}", d[6].message);
    }

    #[test]
    fn set_clock_sense_is_set_sense() {
        let (c, d) = run("set_clock_sense -negative p");
        assert!(d.is_empty(), "{d:?}");
        assert_eq!(names(&c), ["set_sense"]);
    }

    #[test]
    fn a_skip_leaves_out_the_command_on_its_line_with_a_warning() {
        let src = b"a 1\nb [get_ports x]\nc \\\n  3\nd 4\n";
        let skip = |line| Skip {
            line,
            reason: "the flow says so".to_owned(),
        };
        let (c, d) = eval_skipping(src, "t.sdc", None, &mut Vars::new(), &[skip(2)]);
        assert_eq!(names(&c), ["a", "c", "d"]);
        assert_eq!(codes(&d), ["SDC0024"]);
        assert_eq!(d[0].severity(), sc_api::diag::Severity::Warning);
        assert_eq!(at("a 1\nb [get_ports x]", &d[0]), "b [get_ports x]");
        assert!(d[0].message.contains("line 2"), "{}", d[0].message);
        assert!(
            d[0].message.contains("the flow says so"),
            "{}",
            d[0].message
        );
        // The command that continues on the next line is found by the line it starts on.
        let (c, d) = eval_skipping(src, "t.sdc", None, &mut Vars::new(), &[skip(3), skip(5)]);
        assert_eq!(names(&c), ["a", "b"]);
        assert_eq!(codes(&d), ["SDC0024", "SDC0024"]);
    }

    #[test]
    fn a_skip_that_starts_no_command_is_sdc0025() {
        let src = b"a 1\nb \\\n  2\n# note\nc 3\n";
        for line in [3, 4, 9] {
            let skip = Skip {
                line,
                reason: "r".to_owned(),
            };
            let (c, d) = eval_skipping(src, "t.sdc", None, &mut Vars::new(), &[skip]);
            assert_eq!(names(&c), ["a", "b", "c"], "{line}");
            assert_eq!(codes(&d), ["SDC0025"], "{line}");
            assert_eq!(d[0].severity(), sc_api::diag::Severity::Error);
            assert!(
                d[0].message.contains(&format!("line {line}")),
                "{}",
                d[0].message
            );
        }
    }
}
