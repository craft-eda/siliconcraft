//! Boolean expressions of `-logic_expr` and `-supply_expr` (5.4, 6.5.2, 6.5.4), parsed into
//! trees with rooted references.
//!
//! The grammar, lowest precedence first (5.4: logical operators lowest, bit-wise next, relational
//! next, negation highest; inside a class the order of `SystemVerilog`, to which Table 3 maps):
//!
//! ```text
//! or      := and { "||" and }
//! and     := bor { "&&" bor }
//! bor     := bxor { "|" bxor }
//! bxor    := band { "^" band }
//! band    := eq { "&" eq }
//! eq      := rel { ("==" | "!=") (rel | state) }
//! rel     := unary { ("<" | "<=" | ">" | ">=") unary }
//! unary   := ("!" | "~") unary | primary
//! primary := "(" or ")" | name | literal | interval
//! state   := "{" word [ number ] "}"                       (6.5.4 b)
//! interval:= "interval" "(" name [ edge [ edge ] ] ")"     (6.5.2 a to c)
//! ```
//!
//! A name is a path with `/`, an optional handle after a `.` (`PD.primary`, `s.state`) and
//! optional index selects (`x[3]`, `x(3)`). It is rooted against the scope where the command ran
//! (5.4); a leading `./` names the object in the scope and not a function or handle (6.5.2,
//! 6.5.4). `a == b` forms of 6.5.2 d and e and 6.5.4 a and c are the `==` and `!=` operators on
//! two names: which names are objects and which are states is for the resolver, so the tree keeps
//! the name and whether it was written without a path ([`Name::simple`]).
//!
//! The parser keeps no state beyond the text, never allocates by a count in the text (the tree is
//! as big as the text) and nests to [`MAX_NEST`]: parentheses, negations and the length of a
//! chain of relational operators count. A chain of one logical or bit-wise operator is one flat
//! node.

use crate::model::{Real, Ref};
use crate::scope::{NameError, Scope};

/// The deepest nesting of parentheses, negations and relational chains.
pub const MAX_NEST: usize = 64;

/// A relational operator.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Rel {
    /// `<`
    Lt,
    /// `<=`
    Le,
    /// `>`
    Gt,
    /// `>=`
    Ge,
    /// `==`
    Eq,
    /// `!=`
    Ne,
}

impl Rel {
    /// The operator as written.
    #[must_use]
    pub fn symbol(self) -> &'static str {
        match self {
            Rel::Lt => "<",
            Rel::Le => "<=",
            Rel::Gt => ">",
            Rel::Ge => ">=",
            Rel::Eq => "==",
            Rel::Ne => "!=",
        }
    }
}

/// An edge of the interval function (6.5.2).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Edge {
    /// `posedge`
    Posedge,
    /// `negedge`
    Negedge,
}

/// The unit of a time literal.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum TimeUnit {
    /// `fs`
    Fs,
    /// `ps`
    Ps,
    /// `ns`
    Ns,
    /// `us`
    Us,
    /// `ms`
    Ms,
    /// `s`
    S,
}

impl TimeUnit {
    fn parse(text: &str) -> Option<TimeUnit> {
        Some(match text {
            "fs" => TimeUnit::Fs,
            "ps" => TimeUnit::Ps,
            "ns" => TimeUnit::Ns,
            "us" => TimeUnit::Us,
            "ms" => TimeUnit::Ms,
            "s" => TimeUnit::S,
            _ => return None,
        })
    }

    /// The unit as written.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            TimeUnit::Fs => "fs",
            TimeUnit::Ps => "ps",
            TimeUnit::Ns => "ns",
            TimeUnit::Us => "us",
            TimeUnit::Ms => "ms",
            TimeUnit::S => "s",
        }
    }
}

/// A literal (5.4: logic values, voltages, times).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Literal {
    /// A number, such as a voltage: `0.8`, `1`.
    Number(Real),
    /// A time, for `interval`: `5ps`, `100ns`.
    Time {
        /// The value.
        value: Real,
        /// The unit.
        unit: TimeUnit,
    },
    /// A sized or unsized based literal: `1'b1`, `4'hF`.
    Based {
        /// The width, if written.
        size: Option<u32>,
        /// The base, one of `b`, `o`, `d`, `h`.
        base: char,
        /// The digits, lower case.
        digits: String,
    },
    /// A logic value as a character: `'0'`, `'1'`, `'x'`, `'z'` (also `'0` without the closing
    /// quote), lower case.
    Char(char),
}

/// A name in an expression, rooted.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub struct Name {
    /// The object and handle, the path from the top of the design.
    pub target: Ref,
    /// Written without a `/` (so it may be a function of the supply set, a handle of the domain
    /// or a state name, 5.4, 6.5.2, 6.5.4); `./name` and `a/b` are not.
    pub simple: bool,
    /// The index selects after the name, as written: `x[3](1)` is `[3, 1]`.
    pub selects: Vec<u32>,
}

impl Name {
    /// The text of a name that stands for a state name on the right of `==`: the last part of
    /// the path and the handle joined by `.`, for a name written without `/`. `ON.TURBO` is one
    /// (hierarchical) state name (6.5.1).
    #[must_use]
    pub fn state_name(&self) -> Option<String> {
        if !self.simple || !self.selects.is_empty() {
            return None;
        }
        let (_, leaf) = self.target.path.split_leaf()?;
        let mut out = leaf.to_owned();
        for h in &self.target.handle {
            out.push('.');
            out.push_str(h);
        }
        Some(out)
    }
}

thread_local! {
    /// The depth of the expression being decoded.
    static DECODE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Decodes one level of nesting: a stored expression deeper than [`MAX_NEST`] is an error
/// instead of a stack overflow.
fn nested<'de, T, D: serde::Deserializer<'de>>(
    d: D,
    f: impl FnOnce(D) -> Result<T, D::Error>,
) -> Result<T, D::Error> {
    let depth = DECODE_DEPTH.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    let r = if depth > MAX_NEST {
        Err(serde::de::Error::custom("the expression nests too deep"))
    } else {
        f(d)
    };
    DECODE_DEPTH.with(|c| c.set(c.get() - 1));
    r
}

fn nested_box<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Box<Expr>, D::Error> {
    nested(d, <Box<Expr> as serde::Deserialize>::deserialize)
}

fn nested_list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Expr>, D::Error> {
    nested(d, <Vec<Expr> as serde::Deserialize>::deserialize)
}

/// A parsed expression.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Expr {
    /// `!x`, logical negation.
    Not(#[serde(deserialize_with = "nested_box")] Box<Expr>),
    /// `~x`, bit-wise negation.
    BitNot(#[serde(deserialize_with = "nested_box")] Box<Expr>),
    /// `a < b`, `a <= b`, `a > b`, `a >= b`, `a == b`, `a != b`.
    Rel(
        Rel,
        #[serde(deserialize_with = "nested_box")] Box<Expr>,
        #[serde(deserialize_with = "nested_box")] Box<Expr>,
    ),
    /// `a & b & ...`, two or more.
    BitAnd(#[serde(deserialize_with = "nested_list")] Vec<Expr>),
    /// `a ^ b ^ ...`, two or more.
    BitXor(#[serde(deserialize_with = "nested_list")] Vec<Expr>),
    /// `a | b | ...`, two or more.
    BitOr(#[serde(deserialize_with = "nested_list")] Vec<Expr>),
    /// `a && b && ...`, two or more.
    And(#[serde(deserialize_with = "nested_list")] Vec<Expr>),
    /// `a || b || ...`, two or more.
    Or(#[serde(deserialize_with = "nested_list")] Vec<Expr>),
    /// A name.
    Name(Name),
    /// A literal.
    Literal(Literal),
    /// `interval(signal [edge1 [edge2]])` (6.5.2 a to c): the edges as written, none to two. The
    /// published forms: no edge is `posedge posedge`, one edge is that edge twice.
    Interval {
        /// The signal.
        signal: Name,
        /// The edges as written.
        edges: Vec<Edge>,
    },
    /// `{net_state [nom_voltage]}`, the right side of `==` or `!=` (6.5.4 b).
    State {
        /// The state name.
        state: String,
        /// The voltage, if written.
        voltage: Option<Real>,
    },
}

impl Expr {
    /// The edges of an interval with the published defaults (6.5.2 b, c).
    #[must_use]
    #[doc(hidden)]
    pub fn interval_edges(edges: &[Edge]) -> (Edge, Edge) {
        match edges {
            [] => (Edge::Posedge, Edge::Posedge),
            [e] => (*e, *e),
            [a, b, ..] => (*a, *b),
        }
    }

    /// Calls `f` on every name of the expression, with whether it is the right side of `==` or
    /// `!=` (where a simple name may be a state). The names of `interval` are included (not on
    /// the right side). The walk nests as the tree does, to [`MAX_NEST`] levels.
    pub fn names<'a>(&'a self, f: &mut impl FnMut(&'a Name, bool, Option<&'a Expr>)) {
        self.walk(f, false, None);
    }

    fn walk<'a>(
        &'a self,
        f: &mut impl FnMut(&'a Name, bool, Option<&'a Expr>),
        rhs: bool,
        lhs: Option<&'a Expr>,
    ) {
        match self {
            Expr::Not(e) | Expr::BitNot(e) => e.walk(f, false, None),
            Expr::Rel(op, a, b) => {
                a.walk(f, false, None);
                let eq = matches!(op, Rel::Eq | Rel::Ne);
                b.walk(f, eq, if eq { Some(a) } else { None });
            }
            Expr::BitAnd(v) | Expr::BitXor(v) | Expr::BitOr(v) | Expr::And(v) | Expr::Or(v) => {
                for e in v {
                    e.walk(f, false, None);
                }
            }
            Expr::Name(n) => f(n, rhs, lhs),
            Expr::Interval { signal, .. } => f(signal, false, None),
            Expr::Literal(_) | Expr::State { .. } => {}
        }
    }
}

/// Why a text is not an expression.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ExprError {
    /// The place, as a column from 1 in characters.
    pub pos: usize,
    /// What is wrong.
    pub message: String,
    /// The nesting limit [`MAX_NEST`] was hit.
    pub too_deep: bool,
}

type R<T> = Result<T, ExprError>;

/// Parses `text` with the names rooted against `scope`.
///
/// # Errors
/// [`ExprError`] with the place of the first fault.
pub fn parse_in(text: &str, scope: &Scope) -> R<Expr> {
    parse(text, &|t| crate::cmd::supply::ref_in(scope, t))
}

/// Parses `text`; `root` roots a name (a path with an optional handle) against the scope.
///
/// # Errors
/// [`ExprError`] with the place of the first fault.
pub fn parse(text: &str, root: &dyn Fn(&str) -> Result<Ref, NameError>) -> R<Expr> {
    let mut p = Parser {
        src: text,
        i: 0,
        root,
    };
    p.ws();
    if p.i >= p.src.len() {
        return Err(p.fail(0, "the expression is empty"));
    }
    let e = p.or(0)?;
    p.ws();
    if let Some(c) = p.rest().chars().next() {
        return Err(p.fail(
            p.i,
            &format!("`{c}` where an operator or the end of the expression is expected"),
        ));
    }
    Ok(e)
}

struct Parser<'a> {
    src: &'a str,
    i: usize,
    root: &'a dyn Fn(&str) -> Result<Ref, NameError>,
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '/' | '.')
}

impl Parser<'_> {
    fn rest(&self) -> &str {
        &self.src[self.i..]
    }

    fn fail(&self, at: usize, message: &str) -> ExprError {
        ExprError {
            pos: self.src[..at].chars().count() + 1,
            message: message.to_owned(),
            too_deep: false,
        }
    }

    fn ws(&mut self) {
        while let Some(c) = self.rest().chars().next() {
            if c.is_whitespace() {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
    }

    fn at(&self, s: &str) -> bool {
        self.rest().starts_with(s)
    }

    /// Checks one more level of nesting.
    fn nest(&self, d: usize) -> R<usize> {
        if d + 1 > MAX_NEST {
            return Err(ExprError {
                pos: self.src[..self.i].chars().count() + 1,
                message: format!("the expression nests deeper than {MAX_NEST} levels"),
                too_deep: true,
            });
        }
        Ok(d + 1)
    }

    /// The flat node of `v` for one logical or bit-wise operator.
    fn flat(v: Vec<Expr>, make: fn(Vec<Expr>) -> Expr) -> Expr {
        let mut v = v;
        if v.len() == 1 { v.remove(0) } else { make(v) }
    }

    fn or(&mut self, d: usize) -> R<Expr> {
        let mut v = vec![self.and(d)?];
        loop {
            self.ws();
            if self.at("||") {
                self.i += 2;
                v.push(self.and(d)?);
            } else {
                return Ok(Self::flat(v, Expr::Or));
            }
        }
    }

    fn and(&mut self, d: usize) -> R<Expr> {
        let mut v = vec![self.bor(d)?];
        loop {
            self.ws();
            if self.at("&&") {
                self.i += 2;
                v.push(self.bor(d)?);
            } else {
                return Ok(Self::flat(v, Expr::And));
            }
        }
    }

    fn bor(&mut self, d: usize) -> R<Expr> {
        let mut v = vec![self.bxor(d)?];
        loop {
            self.ws();
            if self.at("|") && !self.at("||") {
                self.i += 1;
                v.push(self.bxor(d)?);
            } else {
                return Ok(Self::flat(v, Expr::BitOr));
            }
        }
    }

    fn bxor(&mut self, d: usize) -> R<Expr> {
        let mut v = vec![self.band(d)?];
        loop {
            self.ws();
            if self.at("^") {
                self.i += 1;
                v.push(self.band(d)?);
            } else {
                return Ok(Self::flat(v, Expr::BitXor));
            }
        }
    }

    fn band(&mut self, d: usize) -> R<Expr> {
        let mut v = vec![self.eq(d)?];
        loop {
            self.ws();
            if self.at("&") && !self.at("&&") {
                self.i += 1;
                v.push(self.eq(d)?);
            } else {
                return Ok(Self::flat(v, Expr::BitAnd));
            }
        }
    }

    fn eq(&mut self, d: usize) -> R<Expr> {
        let mut left = self.rel(d)?;
        let mut chain = 0;
        loop {
            self.ws();
            let op = if self.at("==") {
                Rel::Eq
            } else if self.at("!=") {
                Rel::Ne
            } else {
                return Ok(left);
            };
            self.i += 2;
            chain += 1;
            self.nest(d + chain - 1)?;
            self.ws();
            let right = if self.at("{") {
                self.state()?
            } else {
                self.rel(d + chain)?
            };
            left = Expr::Rel(op, Box::new(left), Box::new(right));
        }
    }

    fn rel(&mut self, d: usize) -> R<Expr> {
        let mut left = self.unary(d)?;
        let mut chain = 0;
        loop {
            self.ws();
            let (op, n) = if self.at("<=") {
                (Rel::Le, 2)
            } else if self.at(">=") {
                (Rel::Ge, 2)
            } else if self.at("<") {
                (Rel::Lt, 1)
            } else if self.at(">") {
                (Rel::Gt, 1)
            } else {
                return Ok(left);
            };
            self.i += n;
            chain += 1;
            self.nest(d + chain - 1)?;
            let right = self.unary(d + chain)?;
            left = Expr::Rel(op, Box::new(left), Box::new(right));
        }
    }

    fn unary(&mut self, d: usize) -> R<Expr> {
        self.ws();
        if self.at("!") {
            self.i += 1;
            let d = self.nest(d)?;
            return Ok(Expr::Not(Box::new(self.unary(d)?)));
        }
        if self.at("~") {
            self.i += 1;
            let d = self.nest(d)?;
            return Ok(Expr::BitNot(Box::new(self.unary(d)?)));
        }
        self.primary(d)
    }

    fn primary(&mut self, d: usize) -> R<Expr> {
        self.ws();
        let start = self.i;
        let Some(c) = self.rest().chars().next() else {
            return Err(self.fail(start, "the expression ends where an operand is expected"));
        };
        match c {
            '(' => {
                self.i += 1;
                let d = self.nest(d)?;
                let e = self.or(d)?;
                self.ws();
                if !self.at(")") {
                    return Err(self.fail(self.i, "`(` is not closed by `)`"));
                }
                self.i += 1;
                Ok(e)
            }
            '{' => Err(self.fail(
                start,
                "a braced state is only valid on the right of `==` or `!=` (6.5.4 b)",
            )),
            '\'' => self.tick(),
            c if c.is_ascii_digit() => self.number(),
            c if is_name_char(c) || c == '\\' => self.name_or_interval(d),
            c => Err(self.fail(
                start,
                &format!("`{c}` is not an operand or an operator of Table 3 (5.4)"),
            )),
        }
    }

    /// `'0'`, `'1'`, `'x'`, `'z'` and the same without the closing quote.
    fn tick(&mut self) -> R<Expr> {
        let start = self.i;
        let mut it = self.rest().chars();
        it.next();
        let Some(c) = it
            .next()
            .filter(|c| matches!(c, '0' | '1' | 'x' | 'X' | 'z' | 'Z'))
        else {
            return Err(self.fail(
                start,
                "`'` is not followed by a logic value `0`, `1`, `x` or `z`",
            ));
        };
        self.i += 1 + c.len_utf8();
        if self.at("'") {
            self.i += 1;
        }
        Ok(Expr::Literal(Literal::Char(c.to_ascii_lowercase())))
    }

    fn digits(&mut self, pred: impl Fn(char) -> bool) -> &str {
        let s = self.i;
        while let Some(c) = self.rest().chars().next() {
            if pred(c) {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
        &self.src[s..self.i]
    }

    fn number(&mut self) -> R<Expr> {
        let start = self.i;
        let int = self.digits(|c| c.is_ascii_digit() || c == '_').to_owned();
        if self.at("'") {
            // Sized literal `8'hFF`.
            let size = int
                .replace('_', "")
                .parse::<u32>()
                .map_err(|_| self.fail(start, "the width of the literal is not a number"))?;
            self.i += 1;
            if self.at("s") || self.at("S") {
                self.i += 1;
            }
            let Some(base) = self
                .rest()
                .chars()
                .next()
                .map(|c| c.to_ascii_lowercase())
                .filter(|c| matches!(c, 'b' | 'o' | 'd' | 'h'))
            else {
                return Err(self.fail(
                    self.i,
                    "the base of the literal is not `b`, `o`, `d` or `h`",
                ));
            };
            self.i += 1;
            let digits = self
                .digits(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '?'))
                .to_ascii_lowercase();
            if digits.is_empty() {
                return Err(self.fail(self.i, "the literal has no digits"));
            }
            return Ok(Expr::Literal(Literal::Based {
                size: Some(size),
                base,
                digits,
            }));
        }
        let mut text = int.replace('_', "");
        if self.at(".") && self.rest()[1..].starts_with(|c: char| c.is_ascii_digit()) {
            self.i += 1;
            text.push('.');
            text.push_str(self.digits(|c| c.is_ascii_digit()));
        }
        if (self.at("e") || self.at("E")) && {
            let r = &self.rest()[1..];
            let r = r.strip_prefix(['+', '-']).unwrap_or(r);
            r.starts_with(|c: char| c.is_ascii_digit())
        } {
            text.push('e');
            self.i += 1;
            if self.at("+") || self.at("-") {
                text.push_str(&self.rest()[..1]);
                self.i += 1;
            }
            text.push_str(self.digits(|c| c.is_ascii_digit()));
        }
        let value = text
            .parse::<f64>()
            .ok()
            .and_then(Real::new)
            .ok_or_else(|| self.fail(start, "the number is not a finite number"))?;
        let unit_at = self.i;
        let unit = self.digits(|c| c.is_ascii_alphabetic()).to_owned();
        if unit.is_empty() {
            return Ok(Expr::Literal(Literal::Number(value)));
        }
        match TimeUnit::parse(&unit) {
            Some(unit) => Ok(Expr::Literal(Literal::Time { value, unit })),
            None => Err(self.fail(
                unit_at,
                &format!("`{unit}` is not a time unit (fs, ps, ns, us, ms, s)"),
            )),
        }
    }

    /// The raw text of a name: path parts, dots and escaped characters.
    fn name_text(&mut self) -> String {
        let s = self.i;
        while let Some(c) = self.rest().chars().next() {
            if c == '\\' {
                self.i += 1;
                if let Some(n) = self.rest().chars().next() {
                    self.i += n.len_utf8();
                }
            } else if is_name_char(c) {
                self.i += c.len_utf8();
            } else {
                break;
            }
        }
        self.src[s..self.i].to_owned()
    }

    fn name(&mut self, text: &str, start: usize) -> R<Name> {
        let (body, dot_slash) = match text.strip_prefix("./") {
            Some(b) => (b, true),
            None => (text, false),
        };
        if !body
            .chars()
            .any(|c| c.is_ascii_alphanumeric() || c == '_' || c == '\\')
            || body.starts_with('.')
        {
            return Err(self.fail(start, &format!("`{text}` is not a name")));
        }
        let target = (self.root)(body).map_err(|e| {
            self.fail(
                start,
                &format!(
                    "`{text}` is not a hierarchical name: {}",
                    match e {
                        NameError::EmptyPart => "it has an empty part",
                        NameError::EscapedDivider => "it has an escaped divider inside a part",
                    }
                ),
            )
        })?;
        Ok(Name {
            target,
            simple: !dot_slash && !craft_core::hier_name::has_sep(body),
            selects: Vec::new(),
        })
    }

    /// An index select `[3]` or `(3)` right after a name.
    fn selects(&mut self) -> R<Vec<u32>> {
        let mut out = Vec::new();
        loop {
            let (open, close) = if self.at("[") {
                ('[', ']')
            } else if self.at("(") {
                ('(', ')')
            } else {
                return Ok(out);
            };
            let r = &self.rest()[1..];
            let n = r.chars().take_while(char::is_ascii_digit).count();
            if n == 0 || !r[n..].starts_with(close) {
                if open == '[' {
                    return Err(self.fail(self.i, "`[` is not followed by a number and `]`"));
                }
                // `(` that is no select belongs to the expression.
                return Ok(out);
            }
            let v = r[..n]
                .parse::<u32>()
                .map_err(|_| self.fail(self.i, "the index is too large"))?;
            out.push(v);
            self.i += 1 + n + 1;
        }
    }

    fn name_or_interval(&mut self, d: usize) -> R<Expr> {
        let start = self.i;
        let text = self.name_text();
        if text == "interval" && self.at("(") {
            self.i += 1;
            self.nest(d)?;
            self.ws();
            let at = self.i;
            let t = self.name_text();
            let mut signal = self.name(&t, at)?;
            signal.selects = self.selects()?;
            let mut edges = Vec::new();
            loop {
                self.ws();
                let at = self.i;
                let w = self.digits(|c| c.is_ascii_alphabetic()).to_owned();
                match w.as_str() {
                    "" => break,
                    "posedge" | "negedge" if edges.len() < 2 => edges.push(if w == "posedge" {
                        Edge::Posedge
                    } else {
                        Edge::Negedge
                    }),
                    _ => {
                        return Err(self.fail(
                            at,
                            &format!("`{w}` is not `posedge` or `negedge`, or there are more than two edges (6.5.2)"),
                        ));
                    }
                }
            }
            if !self.at(")") {
                return Err(self.fail(self.i, "`interval(` is not closed by `)`"));
            }
            self.i += 1;
            return Ok(Expr::Interval { signal, edges });
        }
        let mut name = self.name(&text, start)?;
        name.selects = self.selects()?;
        Ok(Expr::Name(name))
    }

    /// `{state}` or `{state voltage}` (6.5.4 b).
    fn state(&mut self) -> R<Expr> {
        let start = self.i;
        let Some(end) = self.rest().find('}') else {
            return Err(self.fail(start, "`{` is not closed by `}`"));
        };
        let inner = &self.rest()[1..end];
        let words: Vec<&str> = inner.split_whitespace().collect();
        let state_ok = |w: &str| {
            !w.is_empty()
                && w.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '$' | '.'))
        };
        let (state, voltage) = match words.as_slice() {
            [s] if state_ok(s) => ((*s).to_owned(), None),
            [s, v] if state_ok(s) => {
                let volt = v.parse::<f64>().ok().and_then(Real::new).ok_or_else(|| {
                    self.fail(start, &format!("`{v}` is not a voltage (a finite number)"))
                })?;
                ((*s).to_owned(), Some(volt))
            }
            _ => {
                return Err(self.fail(
                    start,
                    "a braced state is `{net_state}` or `{net_state nom_voltage}` (6.5.4 b)",
                ));
            }
        };
        self.i += end + 1;
        Ok(Expr::State { state, voltage })
    }
}
