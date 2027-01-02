//! The pipeline text of a flow step: the grammar, the tree and the canonical form.
//!
//! ```text
//! pipeline := segment ("," segment)*
//! segment  := anchor "(" list ")"            anchor: word | bit | netlist | placed
//! list     := item ("," item)*
//! item     := pass | nest
//! pass     := name options?                  name: [a-z][a-z0-9_]*
//! options  := "{" opt ("," opt)* "}"
//! opt      := key "=" value                  value: bool, integer, float, string, array of strings
//! nest     := unit "(" list ")"              unit: a unit kind of the anchor IR
//! ```
//!
//! A pipeline that changes the IR is a list of segments, one for each IR it runs on: the pass that
//! changes the IR (`lower`, `techmap`) ends its segment, and the next segment is anchored on the IR
//! it hands over, as in `word(lower),bit(dce,techmap),netlist(insert_ties)`.
//!
//! The parser knows no pass and no knob. Whether a name is a pass, whether an option fits its
//! knob and whether a pass fits its command is checked where the registry is known.

use std::fmt::Write as _;

use craft_api::knob::KnobValue;

use crate::meta::IrKind;

/// A pipeline as written: the anchor and the items of its first segment, and the segments that
/// follow it.
#[derive(Debug, Clone, PartialEq)]
pub struct Pipeline {
    /// The IR the pipeline starts on, the anchor of the first segment.
    pub anchor: IrKind,
    /// The passes and the nests of the first segment, in order.
    pub items: Vec<Item>,
    /// The segments after the first, each on the IR that the one before hands over.
    pub next: Vec<Segment>,
}

/// One anchored list of a pipeline, after the first.
#[derive(Debug, Clone, PartialEq)]
pub struct Segment {
    /// The IR of the segment.
    pub anchor: IrKind,
    /// The passes and the nests, in order.
    pub items: Vec<Item>,
    /// The column of the anchor in the text, counted from 1.
    pub column: usize,
}

/// An item of a list.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A pass with its options.
    Pass(PassSpec),
    /// Passes that run per unit.
    Nest(Nest),
}

/// A pass named in a pipeline.
#[derive(Debug, Clone, PartialEq)]
pub struct PassSpec {
    /// The pass id.
    pub name: String,
    /// The options in the order written: the option name and its value.
    pub options: Vec<(String, KnobValue)>,
    /// The column of the name in the text, counted from 1.
    pub column: usize,
}

/// A nest: the passes of its list run per unit of the named kind.
#[derive(Debug, Clone, PartialEq)]
pub struct Nest {
    /// The unit kind.
    pub unit: String,
    /// The items of the list.
    pub items: Vec<Item>,
    /// The column of the unit kind in the text, counted from 1.
    pub column: usize,
}

/// A pipeline text that does not follow the grammar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// The column of the problem, counted from 1.
    pub column: usize,
    /// What is wrong.
    pub message: String,
}

impl IrKind {
    /// The anchor name of the IR in a pipeline text.
    #[must_use]
    pub const fn anchor(self) -> &'static str {
        match self {
            IrKind::Word => "word",
            IrKind::Bit => "bit",
            IrKind::Netlist => "netlist",
            IrKind::Placed => "placed",
        }
    }

    /// The IR that a pipeline anchor names.
    #[must_use]
    pub fn from_anchor(name: &str) -> Option<IrKind> {
        [IrKind::Word, IrKind::Bit, IrKind::Netlist, IrKind::Placed]
            .into_iter()
            .find(|ir| ir.anchor() == name)
    }

    /// The unit kinds that a nest of this IR can name.
    #[must_use]
    pub const fn unit_kinds(self) -> &'static [&'static str] {
        match self {
            IrKind::Word => &["modules"],
            IrKind::Bit => &["scopes", "regions", "cones"],
            IrKind::Netlist => &["regions", "nets"],
            IrKind::Placed => &["windows"],
        }
    }
}

/// The deepest nest the parser takes. No IR has more than one level of units, so a deeper text
/// is refused before it can exhaust the stack.
const MAX_DEPTH: usize = 8;

struct Parser<'a> {
    text: &'a str,
    /// The byte position.
    at: usize,
    /// The nests open at this point.
    depth: usize,
}

type Res<T> = Result<T, ParseError>;

impl Parser<'_> {
    fn err<T>(&self, message: impl Into<String>) -> Res<T> {
        self.err_at(self.at, message)
    }

    fn err_at<T>(&self, at: usize, message: impl Into<String>) -> Res<T> {
        Err(ParseError {
            column: self.text[..at.min(self.text.len())].chars().count() + 1,
            message: message.into(),
        })
    }

    fn column(&self) -> usize {
        self.text[..self.at].chars().count() + 1
    }

    fn rest(&self) -> &str {
        &self.text[self.at..]
    }

    fn skip(&mut self) {
        let t = self.rest().trim_start();
        self.at = self.text.len() - t.len();
    }

    fn peek(&mut self) -> Option<char> {
        self.skip();
        self.rest().chars().next()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.at += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: char, what: &str) -> Res<()> {
        if self.eat(c) {
            Ok(())
        } else {
            self.err(format!("expected `{c}` {what}"))
        }
    }

    /// `[a-z][a-z0-9_]*`.
    fn name(&mut self, what: &str) -> Res<String> {
        self.skip();
        let t = self.rest();
        let n = t
            .find(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
            .unwrap_or(t.len());
        if n == 0 || !t.starts_with(|c: char| c.is_ascii_lowercase()) {
            return self.err(format!("expected {what}"));
        }
        let s = t[..n].to_owned();
        self.at += n;
        Ok(s)
    }

    /// `anchor "(" list ")"`: the IR, the items and the column of the anchor.
    fn segment(&mut self) -> Res<(IrKind, Vec<Item>, usize)> {
        self.skip();
        let column = self.column();
        let name = self.name("an anchor (word, bit, netlist or placed)")?;
        let Some(anchor) = IrKind::from_anchor(&name) else {
            return self.err_at(
                self.at - name.len(),
                format!("`{name}` is not an anchor: word, bit, netlist or placed"),
            );
        };
        self.expect('(', "after the anchor")?;
        let items = self.list()?;
        self.expect(')', "to close the pipeline")?;
        Ok((anchor, items, column))
    }

    fn list(&mut self) -> Res<Vec<Item>> {
        let mut items = vec![self.item()?];
        while self.eat(',') {
            items.push(self.item()?);
        }
        Ok(items)
    }

    fn item(&mut self) -> Res<Item> {
        self.skip();
        let column = self.column();
        let name = self.name("a pass or a unit kind")?;
        if self.eat('(') {
            self.depth += 1;
            if self.depth > MAX_DEPTH {
                return self.err(format!("nests are more than {MAX_DEPTH} levels deep"));
            }
            let items = self.list()?;
            self.depth -= 1;
            self.expect(')', "to close the nest")?;
            return Ok(Item::Nest(Nest {
                unit: name,
                items,
                column,
            }));
        }
        let mut options: Vec<(String, KnobValue)> = Vec::new();
        if self.eat('{') {
            loop {
                self.skip();
                let key_at = self.at;
                let key = self.name("an option name")?;
                if options.iter().any(|(k, _)| *k == key) {
                    return self.err_at(key_at, format!("option `{key}` is given twice"));
                }
                self.expect('=', "after the option name")?;
                let value = self.value()?;
                options.push((key, value));
                if self.eat(',') {
                    continue;
                }
                self.expect('}', "to close the options")?;
                break;
            }
        }
        Ok(Item::Pass(PassSpec {
            name,
            options,
            column,
        }))
    }

    fn value(&mut self) -> Res<KnobValue> {
        self.skip();
        let Some(c) = self.rest().chars().next() else {
            return self.err("expected a value");
        };
        match c {
            '"' => Ok(KnobValue::Str(self.string()?)),
            '[' => {
                self.at += 1;
                let mut list = Vec::new();
                if self.eat(']') {
                    return Ok(KnobValue::List(list));
                }
                loop {
                    if self.peek() != Some('"') {
                        return self.err("an array holds strings");
                    }
                    list.push(self.string()?);
                    if self.eat(',') {
                        continue;
                    }
                    self.expect(']', "to close the array")?;
                    return Ok(KnobValue::List(list));
                }
            }
            _ => self.scalar(),
        }
    }

    fn string(&mut self) -> Res<String> {
        let start = self.at;
        self.at += 1;
        let mut out = String::new();
        loop {
            let Some(c) = self.rest().chars().next() else {
                return self.err_at(start, "a string is not closed");
            };
            self.at += c.len_utf8();
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(e) = self.rest().chars().next() else {
                        return self.err_at(start, "a string is not closed");
                    };
                    self.at += e.len_utf8();
                    out.push(match e {
                        '"' => '"',
                        '\\' => '\\',
                        'n' => '\n',
                        't' => '\t',
                        other => {
                            return self.err(format!("`\\{other}` is not an escape of a string"));
                        }
                    });
                }
                c => out.push(c),
            }
        }
    }

    /// A bool, an integer or a float.
    fn scalar(&mut self) -> Res<KnobValue> {
        let t = self.rest();
        let n = t
            .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.' | '_')))
            .unwrap_or(t.len());
        let tok = t[..n].to_owned();
        let tok = tok.as_str();
        let at = self.at;
        self.at += n;
        match tok {
            "true" => return Ok(KnobValue::Bool(true)),
            "false" => return Ok(KnobValue::Bool(false)),
            _ => {}
        }
        let digits = tok.trim_start_matches(['+', '-']);
        if !digits.starts_with(|c: char| c.is_ascii_digit()) {
            return self.err_at(at, format!("`{tok}` is not a value"));
        }
        if tok.contains(['.', 'e', 'E']) {
            return match tok.parse::<f64>() {
                Ok(f) if f.is_finite() => Ok(KnobValue::Float(f)),
                _ => self.err_at(at, format!("`{tok}` is not a finite float")),
            };
        }
        match tok.parse::<i64>() {
            Ok(i) => Ok(KnobValue::Int(i)),
            Err(_) => self.err_at(at, format!("`{tok}` is not an integer")),
        }
    }
}

impl Pipeline {
    /// Reads a pipeline text.
    ///
    /// # Errors
    /// The column and the cause of the first problem.
    pub fn parse(text: &str) -> Result<Pipeline, ParseError> {
        let mut p = Parser {
            text,
            at: 0,
            depth: 0,
        };
        let (anchor, items, _) = p.segment()?;
        let mut next = Vec::new();
        while p.eat(',') {
            let (anchor, items, column) = p.segment()?;
            next.push(Segment {
                anchor,
                items,
                column,
            });
        }
        p.skip();
        if !p.rest().is_empty() {
            return p.err("text after the end of the pipeline");
        }
        Ok(Pipeline {
            anchor,
            items,
            next,
        })
    }

    /// The segments in order: the first as `(anchor, items)`, then the others.
    #[must_use]
    pub fn segments(&self) -> Vec<(IrKind, &[Item])> {
        let mut out: Vec<(IrKind, &[Item])> = vec![(self.anchor, &self.items)];
        out.extend(self.next.iter().map(|s| (s.anchor, s.items.as_slice())));
        out
    }

    /// The passes in the order they run, nests flattened.
    #[must_use]
    pub fn passes(&self) -> Vec<&PassSpec> {
        fn walk<'a>(items: &'a [Item], out: &mut Vec<&'a PassSpec>) {
            for i in items {
                match i {
                    Item::Pass(p) => out.push(p),
                    Item::Nest(n) => walk(&n.items, out),
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.items, &mut out);
        for s in &self.next {
            walk(&s.items, &mut out);
        }
        out
    }

    /// The canonical text: no spaces, the options of a pass sorted by name, a float printed
    /// exactly (`-0.0` as `0.0`), the order of the items and of the arrays kept. The values
    /// are those the caller has checked against the knobs, so two spellings of one pipeline
    /// print one text.
    #[must_use]
    pub fn canonical(&self) -> String {
        let mut out = String::new();
        for (i, (anchor, items)) in self.segments().into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(anchor.anchor());
            out.push('(');
            list(items, &mut out);
            out.push(')');
        }
        out
    }
}

fn list(items: &[Item], out: &mut String) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match item {
            Item::Pass(p) => {
                out.push_str(&p.name);
                if !p.options.is_empty() {
                    let mut opts: Vec<&(String, KnobValue)> = p.options.iter().collect();
                    opts.sort_by(|a, b| a.0.cmp(&b.0));
                    out.push('{');
                    for (j, (k, v)) in opts.into_iter().enumerate() {
                        if j > 0 {
                            out.push(',');
                        }
                        out.push_str(k);
                        out.push('=');
                        value(v, out);
                    }
                    out.push('}');
                }
            }
            Item::Nest(n) => {
                out.push_str(&n.unit);
                out.push('(');
                list(&n.items, out);
                out.push(')');
            }
        }
    }
}

fn quote(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn value(v: &KnobValue, out: &mut String) {
    match v {
        KnobValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        KnobValue::Int(i) => {
            let _ = write!(out, "{i}");
        }
        KnobValue::Float(f) => {
            let f = if *f == 0.0 { 0.0 } else { *f };
            let _ = write!(out, "{f:?}");
        }
        KnobValue::Str(s) => quote(s, out),
        KnobValue::List(l) => {
            out.push('[');
            for (i, s) in l.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                quote(s, out);
            }
            out.push(']');
        }
        // The parser makes none of these; a knob check turns them into an error first.
        KnobValue::Map(_) | KnobValue::Unset => out.push_str("\"\""),
    }
}
