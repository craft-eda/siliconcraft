//! Reads the part of SMT-LIB 2 that a `QF_BV` benchmark with one `check-sat` uses.
//!
//! Anything else is an error that names the construct; nothing is skipped silently except the
//! commands without an effect on the answer (`set-info`, `set-option`, `get-model`, `exit`, ...).

use std::fmt;
use std::rc::Rc;

use hashbrown::{HashMap, HashSet};
use rustc_hash::FxBuildHasher;

use crate::limits::Caps;
use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// The largest width that is read: a width comes from the file, so it needs a bound.
pub const MAX_WIDTH: u32 = 1 << 20;

/// A formula: the assertions are all true.
#[derive(Clone, Default)]
pub struct Script {
    /// The terms as they were read.
    pub arena: Arena,
    /// The assertions, 1 bit wide each.
    pub assertions: Vec<TermId>,
    /// The `:status` of the file: satisfiable or not.
    pub status: Option<bool>,
}

/// Why a file was not read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    /// The byte offset.
    pub at: usize,
    /// What is wrong.
    pub what: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "byte {}: {}", self.at, self.what)
    }
}

impl std::error::Error for ParseError {}

type Res<T> = Result<T, ParseError>;

fn err<T>(at: usize, what: impl Into<String>) -> Res<T> {
    Err(ParseError {
        at,
        what: what.into(),
    })
}

/// An S-expression: an atom (`kids` is `None`) or a list.
#[derive(Clone, Copy)]
struct Sexp {
    at: usize,
    end: usize,
    kids: Option<(u32, u32)>,
}

struct Tree<'a> {
    text: &'a str,
    nodes: Vec<Sexp>,
    kids: Vec<u32>,
    top: Vec<u32>,
}

impl<'a> Tree<'a> {
    fn read(text: &'a str) -> Res<Self> {
        let b = text.as_bytes();
        let mut t = Tree {
            text,
            nodes: Vec::new(),
            kids: Vec::new(),
            top: Vec::new(),
        };
        // The open lists: the offset of the bracket and the children so far.
        let mut open: Vec<(usize, Vec<u32>)> = Vec::new();
        let mut i = 0;
        while i < b.len() {
            let at = i;
            let node = match b[i] {
                c if c.is_ascii_whitespace() => {
                    i += 1;
                    continue;
                }
                b';' => {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                    continue;
                }
                b'(' => {
                    open.push((i, Vec::new()));
                    i += 1;
                    continue;
                }
                b')' => {
                    i += 1;
                    let Some((start, k)) = open.pop() else {
                        return err(at, "`)` without `(`");
                    };
                    let from = t.kids.len() as u32;
                    t.kids.extend(k);
                    Sexp {
                        at: start,
                        end: i,
                        kids: Some((from, t.kids.len() as u32)),
                    }
                }
                q @ (b'|' | b'"') => {
                    i += 1;
                    while i < b.len() && b[i] != q {
                        i += 1;
                    }
                    if i == b.len() {
                        return err(at, "quote is not closed");
                    }
                    i += 1;
                    Sexp {
                        at,
                        end: i,
                        kids: None,
                    }
                }
                _ => {
                    while i < b.len()
                        && !b[i].is_ascii_whitespace()
                        && !matches!(b[i], b'(' | b')' | b';' | b'"' | b'|')
                    {
                        i += 1;
                    }
                    Sexp {
                        at,
                        end: i,
                        kids: None,
                    }
                }
            };
            let id = t.nodes.len() as u32;
            t.nodes.push(node);
            open.last_mut().map_or(&mut t.top, |o| &mut o.1).push(id);
        }
        match open.last() {
            Some(&(at, _)) => err(at, "`(` is not closed"),
            None => Ok(t),
        }
    }

    fn at(&self, s: u32) -> usize {
        self.nodes[s as usize].at
    }

    fn list(&self, s: u32) -> Option<&[u32]> {
        self.nodes[s as usize]
            .kids
            .map(|(a, b)| &self.kids[a as usize..b as usize])
    }

    /// The text of an atom, without the bars of a quoted symbol; empty for a list.
    fn atom(&self, s: u32) -> &'a str {
        let n = self.nodes[s as usize];
        if n.kids.is_some() {
            return "";
        }
        let t = &self.text[n.at..n.end];
        t.strip_prefix('|')
            .and_then(|t| t.strip_suffix('|'))
            .unwrap_or(t)
    }

    /// The name of a symbol; `None` for a list, a literal, a string and a keyword. A quoted
    /// symbol is a name whatever is in it.
    fn symbol(&self, s: u32) -> Option<&'a str> {
        let n = self.nodes[s as usize];
        let t = &self.text[n.at..n.end];
        let other = |c: char| matches!(c, '(' | '#' | '"' | ':') || c.is_ascii_digit();
        (!t.starts_with(other)).then(|| self.atom(s))
    }
}

/// A term with its sort: a truth value or a bit-vector.
#[derive(Clone, Copy)]
struct Val {
    t: TermId,
    bool: bool,
}

/// A `define-fun`: the parameters, their sorts, the body and the sort of the result.
struct Macro<'a> {
    params: Vec<(&'a str, Option<u32>)>,
    body: u32,
    ret: Option<u32>,
}

/// What a name of the script means.
enum Global<'a> {
    Value(Val),
    Macro(Rc<Macro<'a>>),
}

/// The values of bound names, the innermost binding last.
type Locals<'a> = HashMap<&'a str, Vec<Val>, FxBuildHasher>;

/// A call whose body is being read, with what the caller sees.
struct Frame<'a> {
    call: u32,
    ret: Option<u32>,
    key: (u32, Vec<TermId>),
    locals: Locals<'a>,
    visible: u32,
}

enum Task<'a> {
    Eval(u32),
    Apply(u32),
    Bind(u32),
    Unbind(u32),
    Return(Box<Frame<'a>>),
}

struct Reader<'a> {
    tree: Tree<'a>,
    a: Arena,
    /// The names of the script, each with the number of names before it.
    globals: HashMap<&'a str, (u32, Global<'a>), FxBuildHasher>,
    /// The bindings of `let`, and the parameters in the body of a defined function.
    locals: Locals<'a>,
    /// The number of names that can be used: in the body of a defined function only the ones
    /// before it, so a function never calls itself.
    visible: u32,
    /// The results of calls, by the number of the function and the arguments.
    calls: HashMap<(u32, Vec<TermId>), Val, FxBuildHasher>,
}

/// Reads a script with the default limits of the counts.
///
/// # Errors
///
/// [`ParseError`] for text that is not a script of this subset, or that needs more than a limit.
pub fn parse(text: &str) -> Res<Script> {
    parse_with(text, Caps::default())
}

/// Reads a script with the limits `caps`; the terms and the limbs of the script stop at them.
///
/// # Errors
///
/// [`ParseError`] for text that is not a script of this subset, or that needs more than a limit.
pub fn parse_with(text: &str, caps: Caps) -> Res<Script> {
    // Offsets and rows are 32 bits wide, and there is at most one row per byte.
    if u32::try_from(text.len()).is_err() {
        return err(0, "a file of 4 GiB or more is not supported");
    }
    let tree = Tree::read(text)?;
    let top = tree.top.clone();
    let mut a = Arena::default();
    a.set_caps(caps);
    let mut r = Reader {
        tree,
        a,
        globals: HashMap::default(),
        locals: HashMap::default(),
        visible: u32::MAX,
        calls: HashMap::default(),
    };
    let mut out = Script::default();
    for c in top {
        let done = r.command(c, &mut out)?;
        if let Some(e) = r.a.too_large() {
            return err(0, e.to_string());
        }
        if done {
            break;
        }
    }
    out.arena = r.a;
    Ok(out)
}

impl<'a> Reader<'a> {
    /// Runs one command. True at the `check-sat`.
    fn command(&mut self, c: u32, out: &mut Script) -> Res<bool> {
        let at = self.tree.at(c);
        let Some(k) = self.tree.list(c).map(<[u32]>::to_vec) else {
            return err(at, "a command is a list");
        };
        let name = k.first().map_or("", |&h| self.tree.atom(h));
        match (name, &k[usize::from(!k.is_empty())..]) {
            ("set-logic", [l]) => match self.tree.atom(*l) {
                "QF_BV" | "ALL" => {}
                l => return err(at, format!("logic {l} is not supported")),
            },
            ("set-info", [key, v]) if self.tree.atom(*key) == ":status" => {
                out.status = match self.tree.atom(*v) {
                    "sat" => Some(true),
                    "unsat" => Some(false),
                    _ => None,
                };
            }
            ("set-info" | "set-option" | "get-model" | "get-value" | "exit" | "echo", _) => {}
            ("declare-const", [n, s]) => self.declare(*n, *s)?,
            ("declare-fun", [n, p, s]) if self.tree.list(*p).is_some_and(<[u32]>::is_empty) => {
                self.declare(*n, *s)?;
            }
            ("define-fun", [n, p, s, body]) => self.define(*n, *p, *s, *body)?,
            ("define-const", [n, s, body]) => {
                let v = self.term(*body)?;
                self.check_sort(*body, v, self.sort(*s)?)?;
                self.name(*n, Global::Value(v))?;
            }
            ("assert", [t]) => {
                let v = self.term(*t)?;
                self.check_sort(*t, v, None)?;
                out.assertions.push(v.t);
            }
            ("check-sat", []) => return Ok(true),
            _ => return err(at, format!("command `{name}` is not supported")),
        }
        Ok(false)
    }

    /// `None` for `Bool`, the width for a bit-vector.
    fn sort(&self, s: u32) -> Res<Option<u32>> {
        if self.tree.atom(s) == "Bool" {
            return Ok(None);
        }
        if let Some(&[u, n, w]) = self.tree.list(s)
            && self.tree.atom(u) == "_"
            && self.tree.atom(n) == "BitVec"
        {
            let w = self.number(w)?;
            if w > 0 && w <= MAX_WIDTH {
                return Ok(Some(w));
            }
        }
        err(self.tree.at(s), "sort is not supported")
    }

    fn number(&self, s: u32) -> Res<u32> {
        let t = self.tree.atom(s);
        match t.parse() {
            Ok(n) if t.bytes().all(|c| c.is_ascii_digit()) => Ok(n),
            _ => err(self.tree.at(s), "a number is expected"),
        }
    }

    fn check_sort(&self, s: u32, v: Val, want: Option<u32>) -> Res<()> {
        if v.bool == want.is_none() && want.is_none_or(|w| w == self.a.width(v.t)) {
            Ok(())
        } else {
            err(self.tree.at(s), "term has another sort")
        }
    }

    /// The name that is declared at `n`.
    fn new_name(&self, n: u32) -> Res<&'a str> {
        match self.tree.symbol(n) {
            Some(name @ ("true" | "false")) => {
                err(self.tree.at(n), format!("`{name}` cannot be declared"))
            }
            Some(name) => Ok(name),
            None => err(self.tree.at(n), "a symbol is expected"),
        }
    }

    /// Gives a name of the script its meaning.
    fn name(&mut self, n: u32, g: Global<'a>) -> Res<()> {
        let name = self.new_name(n)?;
        let number = self.globals.len() as u32;
        if self.globals.contains_key(name) {
            return err(self.tree.at(n), format!("`{name}` is declared twice"));
        }
        self.globals.insert(name, (number, g));
        Ok(())
    }

    fn global(&self, name: &str) -> Option<(u32, &Global<'a>)> {
        let (number, g) = self.globals.get(name)?;
        (*number < self.visible).then_some((*number, g))
    }

    /// Refuses two bindings of one list with the same name.
    fn distinct_names(&self, names: impl Iterator<Item = (u32, &'a str)>) -> Res<()> {
        let mut seen: HashSet<&str, FxBuildHasher> = HashSet::default();
        for (s, name) in names {
            if !seen.insert(name) {
                return err(self.tree.at(s), format!("`{name}` is bound twice"));
            }
        }
        Ok(())
    }

    fn declare(&mut self, n: u32, s: u32) -> Res<()> {
        let sort = self.sort(s)?;
        let t = self.a.var(self.new_name(n)?, sort.unwrap_or(1));
        let bool = sort.is_none();
        self.name(n, Global::Value(Val { t, bool }))
    }

    fn define(&mut self, n: u32, p: u32, s: u32, body: u32) -> Res<()> {
        let ret = self.sort(s)?;
        let Some(ps) = self.tree.list(p) else {
            return err(self.tree.at(p), "a parameter list is expected");
        };
        if ps.is_empty() {
            let v = self.term(body)?;
            self.check_sort(body, v, ret)?;
            return self.name(n, Global::Value(v));
        }
        let params: Vec<(&str, Option<u32>)> = ps
            .iter()
            .map(|&x| match self.tree.list(x) {
                Some(&[n, s]) => Ok((self.new_name(n)?, self.sort(s)?)),
                _ => err(self.tree.at(x), "a parameter is expected"),
            })
            .collect::<Res<_>>()?;
        self.distinct_names(ps.iter().copied().zip(params.iter().map(|p| p.0)))?;
        self.name(n, Global::Macro(Rc::new(Macro { params, body, ret })))
    }

    /// Reads a term without recursion, also for the body of a defined function: its frame is a
    /// task.
    fn term(&mut self, root: u32) -> Res<Val> {
        let mut tasks = vec![Task::Eval(root)];
        let mut vals: Vec<Val> = Vec::new();
        while let Some(t) = tasks.pop() {
            match t {
                Task::Eval(s) => {
                    let Some(k) = self.tree.list(s) else {
                        vals.push(self.leaf(s)?);
                        continue;
                    };
                    let at = self.tree.at(s);
                    match (k.first().map_or("", |&h| self.tree.atom(h)), k.len()) {
                        ("_", 3) => {
                            let v = self.indexed_constant(s)?;
                            vals.push(v);
                        }
                        ("let", 3) => {
                            let Some(bs) = self.tree.list(k[1]) else {
                                return err(at, "a binding list is expected");
                            };
                            tasks.extend([Task::Unbind(k[1]), Task::Eval(k[2]), Task::Bind(k[1])]);
                            for &b in bs.iter().rev() {
                                match self.tree.list(b) {
                                    Some(&[n, t]) if self.tree.symbol(n).is_some() => {
                                        tasks.push(Task::Eval(t));
                                    }
                                    _ => return err(at, "a binding is expected"),
                                }
                            }
                            let names = (0..bs.len()).map(|i| (bs[i], self.bound(k[1], i)));
                            self.distinct_names(names)?;
                        }
                        ("!", 2..) => tasks.push(Task::Eval(k[1])),
                        (_, 2..) => {
                            tasks.push(Task::Apply(s));
                            tasks.extend(k[1..].iter().rev().map(|&x| Task::Eval(x)));
                        }
                        _ => return err(at, "a term is expected"),
                    }
                }
                Task::Apply(s) => {
                    let n = self.tree.list(s).map_or(0, |k| k.len() - 1);
                    let x = vals.split_off(vals.len() - n);
                    match self.called(s) {
                        Some((number, m)) => match self.enter(s, number, &m, &x)? {
                            Ok(v) => vals.push(v),
                            Err(frame) => {
                                tasks.extend([Task::Return(Box::new(frame)), Task::Eval(m.body)]);
                            }
                        },
                        None => vals.push(self.apply(s, &x)?),
                    }
                }
                Task::Return(f) => {
                    self.locals = f.locals;
                    self.visible = f.visible;
                    if let Some(&v) = vals.last() {
                        self.check_sort(f.call, v, f.ret)?;
                        self.calls.insert(f.key, v);
                    }
                }
                Task::Bind(bs) => {
                    let n = self.tree.list(bs).map_or(0, <[u32]>::len);
                    let x = vals.split_off(vals.len() - n);
                    for (i, v) in x.into_iter().enumerate() {
                        self.locals.entry(self.bound(bs, i)).or_default().push(v);
                    }
                }
                Task::Unbind(bs) => {
                    for i in 0..self.tree.list(bs).map_or(0, <[u32]>::len) {
                        if let Some(v) = self.locals.get_mut(self.bound(bs, i)) {
                            v.pop();
                        }
                    }
                }
            }
        }
        vals.pop()
            .map_or_else(|| err(self.tree.at(root), "a term is expected"), Ok)
    }

    /// The name of binding `i` of a `let`.
    fn bound(&self, bs: u32, i: usize) -> &'a str {
        let b = self.tree.list(bs).and_then(|b| self.tree.list(b[i]));
        b.map_or("", |b| self.tree.atom(b[0]))
    }

    fn leaf(&mut self, s: u32) -> Res<Val> {
        let t = self.tree.atom(s);
        if let Some(t) = self.tree.symbol(s) {
            if let Some(v) = self.locals.get(t).and_then(|v| v.last()) {
                return Ok(*v);
            }
            return match (self.global(t), t) {
                (Some((_, Global::Value(v))), _) => Ok(*v),
                (None, "true" | "false") => Ok(Val {
                    t: self.a.constant(&Bv::bit1(t == "true")),
                    bool: true,
                }),
                _ => err(self.tree.at(s), format!("`{t}` is not declared")),
            };
        }
        let (radix, bits) = if t.starts_with("#x") { (16, 4) } else { (2, 1) };
        let d = if t.starts_with("#x") || t.starts_with("#b") {
            &t[2..]
        } else {
            ""
        };
        let w = d.len() as u64 * bits;
        let ok = w > 0 && w <= u64::from(MAX_WIDTH);
        match ok.then(|| Bv::parse(w as u32, d, radix)).flatten() {
            Some(v) => Ok(Val {
                t: self.a.constant(&v),
                bool: false,
            }),
            None => err(self.tree.at(s), format!("`{t}` is not declared")),
        }
    }

    /// `(_ bvN W)`.
    fn indexed_constant(&mut self, s: u32) -> Res<Val> {
        let k = self.tree.list(s).unwrap_or(&[]).to_vec();
        let w = self.number(k[2])?;
        let v = self.tree.atom(k[1]).strip_prefix("bv");
        match v
            .filter(|_| w > 0 && w <= MAX_WIDTH)
            .and_then(|d| Bv::parse(w, d, 10))
        {
            Some(v) => Ok(Val {
                t: self.a.constant(&v),
                bool: false,
            }),
            None => err(self.tree.at(s), "a constant is expected"),
        }
    }

    fn bin(&mut self, op: Op, a: TermId, b: TermId) -> TermId {
        let w = match op {
            Op::Eq | Op::Ult | Op::Ule | Op::Slt | Op::Sle => 1,
            Op::Concat => self.a.width(a) + self.a.width(b),
            _ => self.a.width(a),
        };
        self.a.intern(op, w, [a.0, b.0, 0])
    }

    fn not(&mut self, a: TermId) -> TermId {
        let w = self.a.width(a);
        self.a.intern(Op::Not, w, [a.0, 0, 0])
    }

    fn extract(&mut self, a: TermId, lo: u32, w: u32) -> TermId {
        self.a.intern(Op::Extract, w, [a.0, lo, 0])
    }

    fn sext(&mut self, a: TermId, w: u32) -> TermId {
        self.a.intern(Op::Sext, w, [a.0, 0, 0])
    }

    fn zext(&mut self, a: TermId, by: u32) -> TermId {
        if by == 0 {
            return a;
        }
        let z = self.a.constant(&Bv::zero(by));
        self.bin(Op::Concat, z, a)
    }

    fn fold(&mut self, op: Op, x: &[Val]) -> TermId {
        x[1..].iter().fold(x[0].t, |a, b| self.bin(op, a, b.t))
    }

    fn apply(&mut self, s: u32, x: &[Val]) -> Res<Val> {
        let at = self.tree.at(s);
        let head = self.tree.list(s).map_or(s, |k| k[0]);
        if let Some(k) = self.tree.list(head).map(<[u32]>::to_vec) {
            return self.apply_indexed(at, &k, x);
        }
        let name = self.tree.atom(head);
        let w0 = self.a.width(x[0].t);
        let same = x
            .iter()
            .all(|v| v.bool == x[0].bool && self.a.width(v.t) == w0);
        let (bools, n) = (x[0].bool, x.len());
        let val = |t, bool| Ok(Val { t, bool });
        // Operators on truth values, and the ones on any sort.
        if same && bools {
            match name {
                "not" if n == 1 => return val(self.not(x[0].t), true),
                "and" => return val(self.fold(Op::And, x), true),
                "or" => return val(self.fold(Op::Or, x), true),
                "xor" => return val(self.fold(Op::Xor, x), true),
                "=>" if n >= 2 => {
                    let mut t = x[n - 1].t;
                    for v in x[..n - 1].iter().rev() {
                        let c = self.not(v.t);
                        t = self.bin(Op::Or, c, t);
                    }
                    return val(t, true);
                }
                _ => {}
            }
        }
        match name {
            "=" if same && n >= 2 => {
                let e: Vec<Val> = x
                    .windows(2)
                    .map(|p| Val {
                        t: self.bin(Op::Eq, p[0].t, p[1].t),
                        bool: true,
                    })
                    .collect();
                return val(self.fold(Op::And, &e), true);
            }
            "distinct" if same && n >= 2 => {
                let mut d = Vec::new();
                for (i, a) in x.iter().enumerate() {
                    for b in &x[i + 1..] {
                        let e = self.bin(Op::Eq, a.t, b.t);
                        d.push(Val {
                            t: self.not(e),
                            bool: true,
                        });
                    }
                }
                return val(self.fold(Op::And, &d), true);
            }
            "ite" if n == 3 && x[0].bool => {
                let w = self.a.width(x[1].t);
                if x[1].bool == x[2].bool && w == self.a.width(x[2].t) {
                    let t = self.a.intern(Op::Ite, w, [x[0].t.0, x[1].t.0, x[2].t.0]);
                    return val(t, x[1].bool);
                }
            }
            "concat" if x.iter().all(|v| !v.bool) => {
                let w: u64 = x.iter().map(|v| u64::from(self.a.width(v.t))).sum();
                if w > u64::from(MAX_WIDTH) {
                    return err(at, format!("width {w} is not supported"));
                }
                return val(self.fold(Op::Concat, x), false);
            }
            _ => {}
        }
        if same
            && !bools
            && let Some((t, bool)) = self.apply_bv(name, x)
        {
            return val(t, bool);
        }
        err(at, format!("`{name}` is not supported with these operands"))
    }

    /// The operators on bit-vectors of one width. The flag tells a truth value.
    fn apply_bv(&mut self, name: &str, x: &[Val]) -> Option<(TermId, bool)> {
        let w = self.a.width(x[0].t);
        let (a, n) = (x[0].t, x.len());
        if n == 1 {
            return Some(match name {
                "bvnot" => (self.not(a), false),
                "bvneg" => (self.a.intern(Op::Neg, w, [a.0, 0, 0]), false),
                "bvredor" => {
                    let z = self.a.constant(&Bv::zero(w));
                    let e = self.bin(Op::Eq, a, z);
                    (self.not(e), false)
                }
                "bvredand" => {
                    let o = self.a.constant(&Bv::ones(w));
                    (self.bin(Op::Eq, a, o), false)
                }
                "bvredxor" => {
                    let b0 = self.extract(a, 0, 1);
                    let t = (1..w).fold(b0, |t, i| {
                        let b = self.extract(a, i, 1);
                        self.bin(Op::Xor, t, b)
                    });
                    (t, false)
                }
                "bvnego" => {
                    let m = self.a.constant(&Bv::one_hot(w, w - 1));
                    (self.bin(Op::Eq, a, m), true)
                }
                _ => return None,
            });
        }
        let nary = match name {
            "bvand" => Some(Op::And),
            "bvor" => Some(Op::Or),
            "bvxor" => Some(Op::Xor),
            "bvadd" => Some(Op::Add),
            "bvmul" => Some(Op::Mul),
            _ => None,
        };
        if let Some(op) = nary {
            return Some((self.fold(op, x), false));
        }
        if n != 2 {
            return None;
        }
        let b = x[1].t;
        let mut go = |op, a, b, bool| Some((self.bin(op, a, b), bool));
        match name {
            "bvsub" => go(Op::Sub, a, b, false),
            "bvudiv" => go(Op::Udiv, a, b, false),
            "bvurem" => go(Op::Urem, a, b, false),
            "bvsdiv" => go(Op::Sdiv, a, b, false),
            "bvsrem" => go(Op::Srem, a, b, false),
            "bvsmod" => go(Op::Smod, a, b, false),
            "bvshl" => go(Op::Shl, a, b, false),
            "bvlshr" => go(Op::Lshr, a, b, false),
            "bvashr" => go(Op::Ashr, a, b, false),
            "bvcomp" => go(Op::Eq, a, b, false),
            "bvult" => go(Op::Ult, a, b, true),
            "bvule" => go(Op::Ule, a, b, true),
            "bvugt" => go(Op::Ult, b, a, true),
            "bvuge" => go(Op::Ule, b, a, true),
            "bvslt" => go(Op::Slt, a, b, true),
            "bvsle" => go(Op::Sle, a, b, true),
            "bvsgt" => go(Op::Slt, b, a, true),
            "bvsge" => go(Op::Sle, b, a, true),
            "bvnand" | "bvnor" | "bvxnor" => {
                let op = match name {
                    "bvnand" => Op::And,
                    "bvnor" => Op::Or,
                    _ => Op::Xor,
                };
                let t = self.bin(op, a, b);
                Some((self.not(t), false))
            }
            _ => self.overflow(name, a, b, w).map(|t| (t, true)),
        }
    }

    /// The overflow predicates: the operation on wider operands leaves the range.
    fn overflow(&mut self, name: &str, a: TermId, b: TermId, w: u32) -> Option<TermId> {
        if name == "bvsdivo" {
            let m = self.a.constant(&Bv::one_hot(w, w - 1));
            let o = self.a.constant(&Bv::ones(w));
            let (p, q) = (self.bin(Op::Eq, a, m), self.bin(Op::Eq, b, o));
            return Some(self.bin(Op::And, p, q));
        }
        if name == "bvusubo" {
            return Some(self.bin(Op::Ult, a, b));
        }
        let (op, signed, by) = match name {
            "bvuaddo" => (Op::Add, false, 1),
            "bvsaddo" => (Op::Add, true, 1),
            "bvssubo" => (Op::Sub, true, 1),
            "bvumulo" => (Op::Mul, false, w),
            "bvsmulo" => (Op::Mul, true, w),
            _ => return None,
        };
        let wide = w + by;
        let ext = |r: &mut Self, t| {
            if signed {
                r.sext(t, wide)
            } else {
                r.zext(t, by)
            }
        };
        let (p, q) = (ext(self, a), ext(self, b));
        let r = self.bin(op, p, q);
        let low = self.extract(r, 0, w);
        let back = ext(self, low);
        let e = self.bin(Op::Eq, r, back);
        Some(self.not(e))
    }

    fn apply_indexed(&mut self, at: usize, k: &[u32], x: &[Val]) -> Res<Val> {
        let name = k.get(1).map_or("", |&n| self.tree.atom(n));
        let bad = || {
            err(
                at,
                format!("`(_ {name} ...)` is not supported with these operands"),
            )
        };
        if k.len() < 3 || self.tree.atom(k[0]) != "_" || x.len() != 1 || x[0].bool {
            return bad();
        }
        let (i, a) = (self.number(k[2])?, x[0].t);
        let w = self.a.width(a);
        let t = match name {
            "extract" if k.len() == 4 => {
                let lo = self.number(k[3])?;
                if i >= w || lo > i {
                    return bad();
                }
                self.extract(a, lo, i - lo + 1)
            }
            _ if k.len() != 3 => return bad(),
            "zero_extend" if i <= MAX_WIDTH - w.min(MAX_WIDTH) => self.zext(a, i),
            "sign_extend" if i <= MAX_WIDTH - w.min(MAX_WIDTH) => self.sext(a, w + i),
            "repeat" if i > 0 && u64::from(i) * u64::from(w) <= u64::from(MAX_WIDTH) => {
                (1..i).fold(a, |t, _| self.bin(Op::Concat, t, a))
            }
            "rotate_left" | "rotate_right" => {
                let r = i % w;
                let r = if name == "rotate_left" {
                    r
                } else {
                    (w - r) % w
                };
                if r == 0 {
                    a
                } else {
                    let (h, l) = (self.extract(a, 0, w - r), self.extract(a, w - r, r));
                    self.bin(Op::Concat, h, l)
                }
            }
            _ => return bad(),
        };
        Ok(Val { t, bool: false })
    }

    /// The defined function that an application calls, with its number.
    fn called(&self, s: u32) -> Option<(u32, Rc<Macro<'a>>)> {
        let name = self.tree.symbol(*self.tree.list(s)?.first()?)?;
        if self.locals.get(name).is_some_and(|v| !v.is_empty()) {
            return None;
        }
        match self.global(name)? {
            (number, Global::Macro(m)) => Some((number, Rc::clone(m))),
            (_, Global::Value(_)) => None,
        }
    }

    /// Starts a call: the value when the same call was read before, or else the frame of the
    /// caller. The body then sees its parameters and the names before the function, and nothing
    /// that the caller has bound.
    fn enter(
        &mut self,
        s: u32,
        number: u32,
        m: &Macro<'a>,
        x: &[Val],
    ) -> Res<Result<Val, Frame<'a>>> {
        if m.params.len() != x.len() {
            return err(self.tree.at(s), "wrong number of arguments");
        }
        for (&(_, sort), &v) in m.params.iter().zip(x) {
            self.check_sort(s, v, sort)?;
        }
        let key = (number, x.iter().map(|v| v.t).collect());
        if let Some(&v) = self.calls.get(&key) {
            return Ok(Ok(v));
        }
        let names = m.params.iter().map(|p| p.0);
        let inner = names.zip(x.iter().map(|&v| vec![v])).collect();
        Ok(Err(Frame {
            call: s,
            ret: m.ret,
            key,
            locals: std::mem::replace(&mut self.locals, inner),
            visible: std::mem::replace(&mut self.visible, number),
        }))
    }
}
