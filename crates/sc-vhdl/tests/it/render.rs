//! An exchange as short text, for tests to compare.
//!
//! Types are written out, so the order of the type table has no effect. A packed type is its
//! width, then `s` when signed and `l` when four-state, and the declared range of a variable.
//! The declared range of an expression is left out, and so is a conversion that changes nothing
//! else: it gives a name to the bits and no reader of an expression uses it. A constant index is
//! its number alone, since an index has a width of its own. The continuous assignments are in
//! alphabetical order, since they all hold at once. A field of a constant record is the constant
//! of the field. The place of an expression is left out.

use sc_frontend::exchange::model::{
    CaseItem, Check, Exchange, Expr, Module, Proc, Span, Stmt, Type,
};
use std::fmt::Write as _;

/// The modules of `ex` in order.
pub(crate) fn render(ex: &Exchange) -> String {
    ex.modules.iter().map(|m| module(ex, m, false)).collect()
}

/// [`render`] with the attribute `keep`, the bounds and the element width of each index and
/// slice, the check of each `if` and `case`, and the file and first byte of each module, variable, assignment, procedure, statement
/// and instance.
pub(crate) fn render_all(ex: &Exchange) -> String {
    ex.modules.iter().map(|m| module(ex, m, true)).collect()
}

fn module(ex: &Exchange, m: &Module, all: bool) -> String {
    let r = Render { ex, m, all };
    let mut out = format!("module {}{}", m.def, r.at(&m.span));
    for p in &m.params {
        let _ = write!(out, " {}={}", p.name, p.value);
    }
    out.push('\n');
    for p in &m.ports {
        let _ = writeln!(out, "  port {} {} {}", word(p.dir), p.name, r.name(p.var));
    }
    for v in &m.vars {
        let _ = write!(out, "  {} {}: {}", word(v.kind), v.name, r.ty(v.ty, true));
        if let Some(init) = v.init {
            let _ = write!(out, " = {}", r.expr(init));
        }
        if all {
            let _ = write!(out, " keep={}{}", v.keep, r.at(&v.span));
        }
        out.push('\n');
    }
    let mut assigns: Vec<String> = m
        .assigns
        .iter()
        .map(|a| {
            let at = r.at(&a.span);
            format!("  assign {} = {}{at}\n", r.expr(a.lhs), r.expr(a.rhs))
        })
        .collect();
    assigns.sort();
    out.extend(assigns);
    for p in &m.procs {
        r.process(p, &mut out);
    }
    for i in &m.insts {
        let callee = match (i.module, &i.library_cell) {
            (Some(c), _) => ex.modules[c as usize].def.clone(),
            (None, Some(cell)) => format!("cell {cell}"),
            (None, None) => "nothing".to_owned(),
        };
        let conns: Vec<String> = i
            .conns
            .iter()
            .enumerate()
            .map(|(k, c)| {
                let name = i
                    .conn_names
                    .get(k)
                    .map_or(String::new(), |n| format!("{n}="));
                format!("{name}{}", c.map_or("open".to_owned(), |c| r.expr(c)))
            })
            .collect();
        let conns = conns.join(", ");
        let _ = writeln!(
            out,
            "  inst {}: {callee} ({conns}){}",
            i.name,
            r.at(&i.span)
        );
    }
    out
}

fn word(value: impl std::fmt::Debug) -> String {
    format!("{value:?}").to_lowercase()
}

struct Render<'a> {
    ex: &'a Exchange,
    m: &'a Module,
    all: bool,
}

impl Render<'_> {
    /// The start of a place.
    fn at(&self, span: &Span) -> String {
        if self.all {
            format!(" @{}:{}", span.file, span.start)
        } else {
            String::new()
        }
    }

    fn check(&self, check: Check) -> String {
        if self.all {
            format!(" {}", word(check))
        } else {
            String::new()
        }
    }

    /// The bounds of the value that is indexed and the bits of its elements.
    fn within(&self, left: i32, right: i32, elem: u32) -> String {
        if self.all {
            format!(" of {left}:{right} by {elem}")
        } else {
            String::new()
        }
    }

    fn name(&self, var: u32) -> &str {
        &self.m.vars[var as usize].name
    }

    fn ty(&self, ty: u32, declared: bool) -> String {
        match &self.ex.types[ty as usize] {
            Type::Bits {
                width,
                signed,
                four_state,
                packed,
            } => {
                let mut text = width.to_string();
                text.push_str(if *signed { "s" } else { "" });
                text.push_str(if *four_state { "l" } else { "" });
                for [l, r] in packed.iter().filter(|_| declared) {
                    let _ = write!(text, "[{l}:{r}]");
                }
                text
            }
            Type::Array { elem, left, right } => {
                format!("array[{left}:{right}] of {}", self.ty(*elem, declared))
            }
            Type::Struct { fields } => {
                let fields: Vec<String> = fields
                    .iter()
                    .map(|f| format!("{}: {}", f.name, self.ty(f.ty, declared)))
                    .collect();
                format!("{{{}}}", fields.join(", "))
            }
        }
    }

    fn type_of(&self, e: u32) -> String {
        let ty = match &self.m.exprs[e as usize] {
            Expr::Const { ty, .. }
            | Expr::Ref { ty, .. }
            | Expr::Unary { ty, .. }
            | Expr::Binary { ty, .. }
            | Expr::Cond { ty, .. }
            | Expr::Concat { ty, .. }
            | Expr::Repl { ty, .. }
            | Expr::Conv { ty, .. }
            | Expr::Index { ty, .. }
            | Expr::Range { ty, .. }
            | Expr::Field { ty, .. }
            | Expr::Pattern { ty, .. }
            | Expr::Assign { ty, .. } => *ty,
            other => panic!("no rendering of {other:?}"),
        };
        self.ty(ty, false)
    }

    fn list(&self, items: &[u32]) -> String {
        let items: Vec<String> = items.iter().map(|&i| self.expr(i)).collect();
        items.join(" ")
    }

    pub(crate) fn expr(&self, e: u32) -> String {
        let ty = self.type_of(e);
        match &self.m.exprs[e as usize] {
            Expr::Const { value, x, z, .. } => {
                let mut text = format!("{ty}'{value}");
                for (name, mask) in [("x", x), ("z", z)] {
                    if mask != "0" {
                        let _ = write!(text, "{name}{mask}");
                    }
                }
                text
            }
            Expr::Ref { var, .. } => self.name(*var).to_owned(),
            Expr::Unary { op, a, .. } => format!("({} {})", word(op), self.expr(*a)),
            Expr::Binary { op, a, b, .. } => {
                let of = self.type_of(*a);
                format!("({}:{of} {} {})", word(op), self.expr(*a), self.expr(*b))
            }
            Expr::Cond { c, a, b, .. } => {
                format!("(if {} {} {})", self.expr(*c), self.expr(*a), self.expr(*b))
            }
            Expr::Concat { items, .. } => format!("{{{}}}", self.list(items)),
            Expr::Repl { count, a, .. } => format!("{{{count} x {}}}", self.expr(*a)),
            Expr::Conv { a, .. } if self.type_of(*a) == ty => self.expr(*a),
            Expr::Conv { kind, a, .. } => format!("({}:{ty} {})", word(kind), self.expr(*a)),
            Expr::Index {
                base,
                index,
                left,
                right,
                elem,
                ..
            } => {
                let index = match &self.m.exprs[*index as usize] {
                    Expr::Const { value, .. } => value.clone(),
                    _ => self.expr(*index),
                };
                let within = self.within(*left, *right, *elem);
                format!("{}[{index}{within}]", self.expr(*base))
            }
            Expr::Range {
                base,
                msb,
                lsb,
                left,
                right,
                elem,
                ..
            } => {
                let within = self.within(*left, *right, *elem);
                format!("{}[{msb}:{lsb}{within}]", self.expr(*base))
            }
            Expr::Field { base, index, .. } => match &self.m.exprs[*base as usize] {
                Expr::Pattern { items, .. } => self.expr(items[*index as usize]),
                _ => format!("{}.{index}", self.expr(*base)),
            },
            Expr::Pattern { items, .. } => format!("'{{{}}}", self.list(items)),
            Expr::Assign { lhs, rhs, .. } => {
                format!("{} = {}", self.expr(*lhs), self.expr(*rhs))
            }
            other => panic!("no rendering of {other:?}"),
        }
    }

    fn process(&self, p: &Proc, out: &mut String) {
        let at = self.at(&p.span);
        let _ = writeln!(out, "  proc {} {:?}{at}", word(p.kind), p.timing);
        self.stmt(p.body, 2, out);
    }

    fn stmt(&self, s: u32, depth: usize, out: &mut String) {
        let pad = "  ".repeat(depth);
        match &self.m.stmts[s as usize] {
            Stmt::Empty { span } => {
                let _ = writeln!(out, "{pad}nothing{}", self.at(span));
            }
            Stmt::Expr { e, span } => {
                let _ = writeln!(out, "{pad}{}{}", self.expr(*e), self.at(span));
            }
            Stmt::If {
                cond,
                then_,
                else_,
                check,
                span,
            } => {
                let at = self.at(span);
                let _ = writeln!(
                    out,
                    "{pad}if{} {}{at}",
                    self.check(*check),
                    self.expr(*cond)
                );
                self.stmt(*then_, depth + 1, out);
                if let Some(e) = else_ {
                    let _ = writeln!(out, "{pad}else");
                    self.stmt(*e, depth + 1, out);
                }
            }
            Stmt::Case {
                kind,
                sel,
                items,
                default,
                check,
                span,
            } => {
                let _ = writeln!(
                    out,
                    "{pad}{}{} {}{}",
                    word(kind),
                    self.check(*check),
                    self.expr(*sel),
                    self.at(span)
                );
                for CaseItem {
                    matches,
                    ranges,
                    body,
                } in items
                {
                    let mut choices: Vec<String> = matches.iter().map(|&m| self.expr(m)).collect();
                    choices.extend(ranges.iter().map(|r| {
                        let bound = |b: Option<u32>| b.map_or("$".to_owned(), |b| self.expr(b));
                        format!("{} to {}", bound(r.lo), bound(r.hi))
                    }));
                    let _ = writeln!(out, "{pad}when {}", choices.join(" | "));
                    self.stmt(*body, depth + 1, out);
                }
                if let Some(d) = default {
                    let _ = writeln!(out, "{pad}others");
                    self.stmt(*d, depth + 1, out);
                }
            }
            other => panic!("no rendering of {other:?}"),
        }
    }
}
