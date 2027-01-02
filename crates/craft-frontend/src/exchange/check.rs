//! The structural rules of an exchange, checked after it is parsed.
//!
//! The passes run in this order and the first failure is returned:
//!
//! 1. the header (`RTL0102`);
//! 2. index ranges (`RTL0104`);
//! 3. index order: operands, children, callees and element types point backwards (`RTL0105`);
//! 4. tree shape: every expression and statement has at most one parent (`RTL0111`);
//! 5. spans, then types and per-node rules in table order: span order (`RTL0119`), type
//!    widths (`RTL0112`), then per module its expressions (`RTL0106` and `RTL0114` to
//!    `RTL0118`, including the constant masks) and its instances (`RTL0113`, `RTL0123`,
//!    `RTL0125` to `RTL0127`);
//! 6. the rules of statements: jumps, `case inside` items and declared locals (`RTL0128` to
//!    `RTL0130`, `RTL0133`);
//! 7. reachability from the top modules (`RTL0109`).
//!
//! Tables are flat, so every pass is a loop. No pass recurses on the depth of an expression,
//! and no pass costs more than linear time in the size of the exchange.

use craft_api::diag::{Code, Diagnostic};
use craft_word::MAX_WIDTH;
use serde_json::{Value, json};

use super::model::{
    BinOp, ConvKind, Exchange, Expr, FORMAT, Field, Module, Span, Stmt, Type, UnaryOp, VERSION,
    VarKind,
};
use crate::codes::{
    CALL_ARGS, CASE_INSIDE_ITEM, CASE_RANGE_KIND, CONCAT_WIDTH, DUP_VAR_NAME, EMPTY_AGGREGATE,
    EXCHANGE_VERSION, FIELD_INIT, FIELD_SELECT, INDEX_FORWARD, INDEX_RANGE, INDEX_SELECT,
    INST_CALLEE, INST_CONN_NAMES, INST_CONNS, JUMP_OUTSIDE, LIB_CELL_DEFINED, LOCAL_INIT,
    LOCAL_UNDECLARED, MEMBER_SELECT, MODULE_UNREACHABLE, POSITIONAL_CONN, RANGE_SELECT,
    REORDER_BLOCK, SHARED_NODE, SLICE_SELECT, SPAN_ORDER, SYS_NAME, TYPE_WIDTH, WIDTH_RULE,
};
use crate::lower::Layouts;

/// Checks the rules of version 1 on a parsed exchange.
///
/// # Errors
///
/// The first rule that fails, with the code of that rule.
pub fn check(ex: &Exchange) -> Result<(), Diagnostic> {
    if ex.format != FORMAT || ex.version != VERSION {
        return Err(version_error(
            &Value::from(ex.format.as_str()),
            &Value::from(ex.version),
        ));
    }
    walk(ex, &mut |site, r| in_range(ex, site, r))?;
    walk(ex, &mut |site, r| backwards(site, r))?;
    tree(ex)?;
    spans(ex)?;
    widths(ex)?;
    statement_rules(ex)?;
    reachable(ex)
}

/// The error for a header that is not `sc-slang-exchange` version 1.
pub(crate) fn version_error(format: &Value, version: &Value) -> Diagnostic {
    let short = |v: &Value| {
        let t = v.to_string();
        if t.len() > 64 {
            format!("{}...", t.chars().take(61).collect::<String>())
        } else {
            t
        }
    };
    Diagnostic::new(
        EXCHANGE_VERSION,
        format!(
            "exchange format {} version {} is not supported; this program reads `{FORMAT}` version {VERSION}",
            short(format),
            short(version)
        ),
    )
    .with_payload(json!({"format": short(format), "version": short(version)}))
}

/// The tables an index can point into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Type,
    Module,
    Var,
    Expr,
    Stmt,
    Sub,
    Construct,
    File,
}

impl Tab {
    fn name(self) -> &'static str {
        match self {
            Self::Type => "type",
            Self::Module => "module",
            Self::Var => "var",
            Self::Expr => "expr",
            Self::Stmt => "stmt",
            Self::Sub => "sub",
            Self::Construct => "construct",
            Self::File => "file",
        }
    }
}

/// An index of the exchange: the table, the field it is read from and its value. `bound` is
/// set when the index must be below it.
#[derive(Clone, Copy)]
struct Ref {
    tab: Tab,
    field: &'static str,
    idx: u32,
    bound: Option<u32>,
    /// For a file reference of a span: the start and end offsets.
    offsets: Option<(u32, u32)>,
}

/// Where a reference is found: the kind of node, its module (`NO_MODULE` outside modules) and
/// its index in its table.
#[derive(Clone, Copy)]
struct Site {
    kind: &'static str,
    module: u32,
    index: u32,
}

const NO_MODULE: u32 = u32::MAX;

impl Site {
    fn describe(&self) -> String {
        if self.module == NO_MODULE {
            format!("{} {}", self.kind, self.index)
        } else {
            format!("{} {} of module {}", self.kind, self.index, self.module)
        }
    }
}

fn r(tab: Tab, field: &'static str, idx: u32) -> Ref {
    Ref {
        tab,
        field,
        idx,
        bound: None,
        offsets: None,
    }
}

fn below(tab: Tab, field: &'static str, idx: u32, own: u32) -> Ref {
    Ref {
        tab,
        field,
        idx,
        bound: Some(own),
        offsets: None,
    }
}

type Visit<'a, E> = &'a mut dyn FnMut(&Site, Ref) -> Result<(), E>;

fn span_ref<E>(site: &Site, span: &Span, f: Visit<'_, E>) -> Result<(), E> {
    f(
        site,
        Ref {
            offsets: Some((span.start, span.end)),
            ..r(Tab::File, "span.file", span.file)
        },
    )
}

/// Visits every index of the exchange in table order.
fn walk<E>(ex: &Exchange, f: Visit<'_, E>) -> Result<(), E> {
    for (i, d) in (0u32..).zip(&ex.diags) {
        if let Some(s) = &d.span {
            span_ref(
                &Site {
                    kind: "diag",
                    module: NO_MODULE,
                    index: i,
                },
                s,
                f,
            )?;
        }
    }
    for (i, c) in (0u32..).zip(&ex.constructs) {
        span_ref(
            &Site {
                kind: "construct",
                module: NO_MODULE,
                index: i,
            },
            &c.span,
            f,
        )?;
    }
    for (i, t) in (0u32..).zip(&ex.types) {
        let site = Site {
            kind: "type",
            module: NO_MODULE,
            index: i,
        };
        match t {
            Type::Bits { .. } => {}
            Type::Array { elem, .. } => f(&site, below(Tab::Type, "elem", *elem, i))?,
            Type::Struct { fields } => {
                for fl in fields {
                    f(&site, below(Tab::Type, "field.ty", fl.ty, i))?;
                }
            }
        }
    }
    for (m, module) in (0u32..).zip(&ex.modules) {
        walk_module(m, module, f)?;
    }
    let site = Site {
        kind: "top",
        module: NO_MODULE,
        index: 0,
    };
    for t in &ex.top {
        f(&site, r(Tab::Module, "top", *t))?;
    }
    Ok(())
}

fn walk_module<E>(m: u32, module: &Module, f: Visit<'_, E>) -> Result<(), E> {
    let at = |kind, index| Site {
        kind,
        module: m,
        index,
    };
    span_ref(&at("module", m), &module.span, f)?;
    for (i, p) in (0u32..).zip(&module.ports) {
        f(&at("port", i), r(Tab::Var, "var", p.var))?;
    }
    for (i, v) in (0u32..).zip(&module.vars) {
        let s = at("var", i);
        f(&s, r(Tab::Type, "ty", v.ty))?;
        if let Some(e) = v.init {
            f(&s, r(Tab::Expr, "init", e))?;
        }
        span_ref(&s, &v.span, f)?;
    }
    for (i, e) in (0u32..).zip(&module.exprs) {
        walk_expr(&at("expr", i), i, e, f)?;
    }
    for (i, s) in (0u32..).zip(&module.stmts) {
        walk_stmt(&at("stmt", i), i, s, f)?;
    }
    for (i, a) in (0u32..).zip(&module.assigns) {
        let s = at("assign", i);
        f(&s, r(Tab::Expr, "lhs", a.lhs))?;
        f(&s, r(Tab::Expr, "rhs", a.rhs))?;
        span_ref(&s, &a.span, f)?;
    }
    for (i, p) in (0u32..).zip(&module.procs) {
        let s = at("proc", i);
        if let super::model::Timing::Events { events } = &p.timing {
            for ev in events {
                f(&s, r(Tab::Expr, "event.expr", ev.expr))?;
            }
        }
        f(&s, r(Tab::Stmt, "body", p.body))?;
        span_ref(&s, &p.span, f)?;
    }
    for (i, n) in (0u32..).zip(&module.insts) {
        let s = at("inst", i);
        if let Some(callee) = n.module {
            f(&s, below(Tab::Module, "module", callee, m))?;
        }
        for c in n.conns.iter().flatten() {
            f(&s, r(Tab::Expr, "conns", *c))?;
        }
        span_ref(&s, &n.span, f)?;
    }
    for (i, sub) in (0u32..).zip(&module.subs) {
        let s = at("sub", i);
        if let Some(v) = sub.ret {
            f(&s, r(Tab::Var, "ret", v))?;
        }
        for a in &sub.args {
            f(&s, r(Tab::Var, "args.var", a.var))?;
        }
        f(&s, r(Tab::Stmt, "body", sub.body))?;
        for v in &sub.statics {
            f(&s, r(Tab::Var, "statics", *v))?;
        }
        span_ref(&s, &sub.span, f)?;
    }
    Ok(())
}

#[allow(clippy::too_many_lines)]
fn walk_expr<E>(site: &Site, own: u32, e: &Expr, f: Visit<'_, E>) -> Result<(), E> {
    let op = |field, idx| below(Tab::Expr, field, idx, own);
    match e {
        Expr::Const { ty, span, .. } => {
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Ref { var, ty, span } => {
            f(site, r(Tab::Var, "var", *var))?;
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Unary { a, ty, span, .. }
        | Expr::Conv { a, ty, span, .. }
        | Expr::Reorder { a, ty, span, .. }
        | Expr::Repl { a, ty, span, .. } => {
            f(site, op("a", *a))?;
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Binary { a, b, ty, span, .. } => {
            f(site, op("a", *a))?;
            f(site, op("b", *b))?;
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Cond { c, a, b, ty, span } => {
            f(site, op("c", *c))?;
            f(site, op("a", *a))?;
            f(site, op("b", *b))?;
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Inside { a, items, ty, span } => {
            f(site, op("a", *a))?;
            for it in items {
                if let Some(lo) = it.lo {
                    f(site, op("items.lo", lo))?;
                }
                if let Some(hi) = it.hi {
                    f(site, op("items.hi", hi))?;
                }
            }
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Concat { items, ty, span } | Expr::Pattern { items, ty, span } => {
            for it in items {
                f(site, op("items", *it))?;
            }
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Index {
            base,
            index,
            ty,
            span,
            ..
        } => {
            f(site, op("base", *base))?;
            f(site, op("index", *index))?;
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Part {
            base,
            start,
            ty,
            span,
            ..
        } => {
            f(site, op("base", *base))?;
            f(site, op("start", *start))?;
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Range { base, ty, span, .. }
        | Expr::Member { base, ty, span, .. }
        | Expr::Field { base, ty, span, .. } => {
            f(site, op("base", *base))?;
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Call {
            sub,
            args,
            ty,
            span,
        } => {
            f(site, r(Tab::Sub, "sub", *sub))?;
            for a in args {
                f(site, op("args", *a))?;
            }
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Sys { args, ty, span, .. } => {
            for a in args {
                f(site, op("args", *a))?;
            }
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Assign {
            lhs, rhs, ty, span, ..
        } => {
            f(site, op("lhs", *lhs))?;
            f(site, op("rhs", *rhs))?;
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
        Expr::Unsupported { use_, ty, span } => {
            f(site, r(Tab::Construct, "use_", *use_))?;
            f(site, r(Tab::Type, "ty", *ty))?;
            span_ref(site, span, f)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn walk_stmt<E>(site: &Site, own: u32, s: &Stmt, f: Visit<'_, E>) -> Result<(), E> {
    let child = |field, idx| below(Tab::Stmt, field, idx, own);
    let ex = |field, idx| r(Tab::Expr, field, idx);
    match s {
        Stmt::Empty { span } | Stmt::Break { span } | Stmt::Continue { span } => {
            span_ref(site, span, f)
        }
        Stmt::Block { items, span } => {
            for it in items {
                f(site, child("items", *it))?;
            }
            span_ref(site, span, f)
        }
        Stmt::Expr { e, span } => {
            f(site, ex("e", *e))?;
            span_ref(site, span, f)
        }
        Stmt::Local { var, init, span } => {
            f(site, r(Tab::Var, "var", *var))?;
            if let Some(i) = init {
                f(site, ex("init", *i))?;
            }
            span_ref(site, span, f)
        }
        Stmt::If {
            cond,
            then_,
            else_,
            span,
            ..
        } => {
            f(site, ex("cond", *cond))?;
            f(site, child("then_", *then_))?;
            if let Some(e) = else_ {
                f(site, child("else_", *e))?;
            }
            span_ref(site, span, f)
        }
        Stmt::Case {
            sel,
            items,
            default,
            span,
            ..
        } => {
            f(site, ex("sel", *sel))?;
            for it in items {
                for m in &it.matches {
                    f(site, ex("items.matches", *m))?;
                }
                for rg in &it.ranges {
                    if let Some(lo) = rg.lo {
                        f(site, ex("items.ranges.lo", lo))?;
                    }
                    if let Some(hi) = rg.hi {
                        f(site, ex("items.ranges.hi", hi))?;
                    }
                }
                f(site, child("items.body", it.body))?;
            }
            if let Some(d) = default {
                f(site, child("default", *d))?;
            }
            span_ref(site, span, f)
        }
        Stmt::For {
            init,
            cond,
            step,
            body,
            span,
        } => {
            for i in init {
                f(site, child("init", *i))?;
            }
            if let Some(c) = cond {
                f(site, ex("cond", *c))?;
            }
            for st in step {
                f(site, ex("step", *st))?;
            }
            f(site, child("body", *body))?;
            span_ref(site, span, f)
        }
        Stmt::Repeat { count, body, span } => {
            f(site, ex("count", *count))?;
            f(site, child("body", *body))?;
            span_ref(site, span, f)
        }
        Stmt::While { cond, body, span } | Stmt::DoWhile { body, cond, span } => {
            f(site, ex("cond", *cond))?;
            f(site, child("body", *body))?;
            span_ref(site, span, f)
        }
        Stmt::Foreach {
            array,
            vars,
            body,
            span,
        } => {
            f(site, ex("array", *array))?;
            for v in vars.iter().flatten() {
                f(site, r(Tab::Var, "vars", *v))?;
            }
            f(site, child("body", *body))?;
            span_ref(site, span, f)
        }
        Stmt::Return { e, span } => {
            if let Some(e) = e {
                f(site, ex("e", *e))?;
            }
            span_ref(site, span, f)
        }
        Stmt::Unsupported { use_, span } => {
            f(site, r(Tab::Construct, "use_", *use_))?;
            span_ref(site, span, f)
        }
    }
}

fn table_len(ex: &Exchange, module: u32, tab: Tab) -> usize {
    let m = usize::try_from(module).ok().and_then(|m| ex.modules.get(m));
    match tab {
        Tab::Type => ex.types.len(),
        Tab::Module => ex.modules.len(),
        Tab::Construct => ex.constructs.len(),
        Tab::File => ex.files.len(),
        Tab::Var => m.map_or(0, |m| m.vars.len()),
        Tab::Expr => m.map_or(0, |m| m.exprs.len()),
        Tab::Stmt => m.map_or(0, |m| m.stmts.len()),
        Tab::Sub => m.map_or(0, |m| m.subs.len()),
    }
}

fn in_range(ex: &Exchange, site: &Site, rf: Ref) -> Result<(), Diagnostic> {
    let len = table_len(ex, site.module, rf.tab);
    if usize::try_from(rf.idx).is_ok_and(|i| i < len) {
        return Ok(());
    }
    Err(Diagnostic::new(
        INDEX_RANGE,
        format!(
            "{}: `{}` is {} {}, but the table has {} entries",
            site.describe(),
            rf.field,
            rf.tab.name(),
            rf.idx,
            len
        ),
    )
    .with_payload(json!({
        "table": rf.tab.name(), "index": rf.idx, "len": len, "field": rf.field,
        "site": site.kind, "site_index": site.index,
    })))
}

fn backwards(site: &Site, rf: Ref) -> Result<(), Diagnostic> {
    match rf.bound {
        Some(own) if rf.idx >= own => Err(Diagnostic::new(
            INDEX_FORWARD,
            format!(
                "{}: `{}` is {} {}, which is not below {}",
                site.describe(),
                rf.field,
                rf.tab.name(),
                rf.idx,
                own
            ),
        )
        .with_payload(json!({
            "table": rf.tab.name(), "index": rf.idx, "bound": own, "field": rf.field,
            "site": site.kind, "site_index": site.index,
        }))),
        _ => Ok(()),
    }
}

/// Pass 4: every expression and statement has at most one parent. A reference from a
/// procedure body, a subroutine body, a variable, an assignment, an event or an instance
/// counts as a parent. Without this rule a flat table could expand to a tree of exponential
/// size, such as a block whose two items are the previous block.
fn tree(ex: &Exchange) -> Result<(), Diagnostic> {
    let mut seen: Vec<(Vec<bool>, Vec<bool>)> = ex
        .modules
        .iter()
        .map(|m| (vec![false; m.exprs.len()], vec![false; m.stmts.len()]))
        .collect();
    walk(ex, &mut |site, rf| {
        let Some((exprs, stmts)) = usize::try_from(site.module)
            .ok()
            .and_then(|m| seen.get_mut(m))
        else {
            return Ok(());
        };
        let table = match rf.tab {
            Tab::Expr => exprs,
            Tab::Stmt => stmts,
            _ => return Ok(()),
        };
        let slot = usize::try_from(rf.idx).ok().and_then(|i| table.get_mut(i));
        match slot {
            Some(s) if *s => Err(Diagnostic::new(
                SHARED_NODE,
                format!(
                    "{}: `{}` is {} {}, which already has a parent",
                    site.describe(),
                    rf.field,
                    rf.tab.name(),
                    rf.idx
                ),
            )
            .with_payload(json!({
                "table": rf.tab.name(), "index": rf.idx, "field": rf.field,
                "site": site.kind, "site_index": site.index,
            }))),
            Some(s) => {
                *s = true;
                Ok(())
            }
            None => Ok(()),
        }
    })
}

/// Every span ends at or after its start.
fn spans(ex: &Exchange) -> Result<(), Diagnostic> {
    walk(ex, &mut |site, rf| match rf.offsets {
        Some((start, end)) if start > end => Err(Diagnostic::new(
            SPAN_ORDER,
            format!(
                "{}: span start {start} is after its end {end}",
                site.describe()
            ),
        )
        .with_payload(json!({
            "start": start, "end": end, "site": site.kind, "site_index": site.index,
        }))),
        _ => Ok(()),
    })
}

/// The system functions that a `sys` node may name.
pub(crate) const SYS_NAMES: [&str; 5] =
    ["$signed", "$unsigned", "$countones", "$onehot", "$onehot0"];

fn rule_err(code: Code, site: &Site, msg: &str) -> Diagnostic {
    Diagnostic::new(code, format!("{}: {msg}", site.describe()))
        .with_payload(json!({"site": site.kind, "site_index": site.index}))
}

fn width_err(site: &Site, msg: &str) -> Diagnostic {
    rule_err(WIDTH_RULE, site, msg)
}

/// The width of a `Bits` type; every index is in range when this runs.
fn bits_width(ex: &Exchange, ty: u32) -> Option<u32> {
    match ex.types.get(usize::try_from(ty).ok()?)? {
        Type::Bits { width, .. } => Some(*width),
        _ => None,
    }
}

/// The initial values of the fields of struct type `ty` (IEEE 1800-2023 7.2.2): well formed
/// masks that fit the storage of the field type.
fn field_inits(layouts: &Layouts, ty: u32, fields: &[Field]) -> Result<(), Diagnostic> {
    let site = Site {
        kind: "type",
        module: NO_MODULE,
        index: ty,
    };
    for f in fields {
        let Some(init) = &f.init else { continue };
        // The storage is saturated in 64 bits, and no hex string is longer than 32 bits of
        // length, so a saturated width is no limit.
        let width = layouts
            .storage(f.ty)
            .map_or(u32::MAX, |b| u32::try_from(b).unwrap_or(u32::MAX));
        constant_text(width, &init.value, &init.x, &init.z).map_err(|m| {
            rule_err(
                FIELD_INIT,
                &site,
                &format!("the initial value of field `{}`: {m}", f.name),
            )
        })?;
    }
    Ok(())
}

fn widths(ex: &Exchange) -> Result<(), Diagnostic> {
    let layouts = Layouts::new(ex);
    for (i, t) in (0u32..).zip(&ex.types) {
        if let Type::Struct { fields } = t {
            field_inits(&layouts, i, fields)?;
        }
        if let Type::Struct { fields } = t
            && fields.is_empty()
        {
            let site = Site {
                kind: "type",
                module: NO_MODULE,
                index: i,
            };
            return Err(rule_err(
                EMPTY_AGGREGATE,
                &site,
                "an unpacked struct without fields has no storage",
            ));
        }
        if let Type::Bits { width, .. } = t
            && !(1..=MAX_WIDTH).contains(width)
        {
            let site = Site {
                kind: "type",
                module: NO_MODULE,
                index: i,
            };
            return Err(rule_err(
                TYPE_WIDTH,
                &site,
                &format!("width {width} is outside 1 to {MAX_WIDTH}"),
            ));
        }
    }
    let defined: std::collections::BTreeSet<&str> =
        ex.modules.iter().map(|m| m.def.as_str()).collect();
    for (m, module) in (0u32..).zip(&ex.modules) {
        for (i, e) in (0u32..).zip(&module.exprs) {
            let site = Site {
                kind: "expr",
                module: m,
                index: i,
            };
            expr_rules(ex, module, &site, e)?;
        }
        let mut names = std::collections::BTreeSet::new();
        for (i, v) in (0u32..).zip(&module.vars) {
            if v.kind != VarKind::Local && !names.insert(v.name.as_str()) {
                let site = Site {
                    kind: "var",
                    module: m,
                    index: i,
                };
                return Err(rule_err(
                    DUP_VAR_NAME,
                    &site,
                    &format!(
                        "var {i} has the name `{}`, which another variable has",
                        v.name
                    ),
                ));
            }
            if v.kind == VarKind::Local && v.init.is_some() {
                let site = Site {
                    kind: "var",
                    module: m,
                    index: i,
                };
                return Err(rule_err(
                    LOCAL_INIT,
                    &site,
                    &format!(
                        "var {i} is a local variable with an initialiser; it belongs in the `local` statement"
                    ),
                ));
            }
        }
        for (i, inst) in (0u32..).zip(&module.insts) {
            let site = Site {
                kind: "inst",
                module: m,
                index: i,
            };
            instance_rules(ex, &defined, inst, &site)?;
        }
    }
    Ok(())
}

/// The rules of one instance: exactly one callee, the connection names of a library cell, and
/// the number of connections of a module.
fn instance_rules(
    ex: &Exchange,
    defined: &std::collections::BTreeSet<&str>,
    inst: &super::model::Inst,
    site: &Site,
) -> Result<(), Diagnostic> {
    match (&inst.module, &inst.library_cell) {
        (Some(_), None) if !inst.conn_names.is_empty() => {
            return Err(rule_err(
                INST_CONN_NAMES,
                site,
                "an instance of a module has connection names; its connections follow the ports",
            ));
        }
        (None, Some(cell)) => {
            if inst.conn_names.len() != inst.conns.len() {
                return Err(rule_err(
                    INST_CONN_NAMES,
                    site,
                    &format!(
                        "{} connection names for {} connections of a library cell",
                        inst.conn_names.len(),
                        inst.conns.len()
                    ),
                ));
            }
            if defined.contains(cell.as_str()) {
                return Err(rule_err(
                    LIB_CELL_DEFINED,
                    site,
                    &format!(
                        "library cell `{}` is the name of a module of the exchange",
                        cell.escape_debug()
                    ),
                ));
            }
            if let Some(k) = inst.conn_names.iter().position(String::is_empty) {
                return Err(rule_err(
                    POSITIONAL_CONN,
                    site,
                    &format!(
                        "connection {k} of library cell `{}` has no pin name",
                        cell.escape_debug()
                    ),
                ));
            }
        }
        (Some(_), None) => {}
        (module, cell) => {
            let what = if module.is_some() && cell.is_some() {
                "both a module and"
            } else {
                "neither a module nor"
            };
            return Err(rule_err(
                INST_CALLEE,
                site,
                &format!("an instance names {what} a library cell; exactly one is required"),
            ));
        }
    }
    let callee = inst
        .module
        .and_then(|c| usize::try_from(c).ok())
        .and_then(|c| ex.modules.get(c));
    if let (Some(c), Some(index)) = (callee, inst.module)
        && c.ports.len() != inst.conns.len()
    {
        return Err(rule_err(
            INST_CONNS,
            site,
            &format!(
                "{} connections for module {} (`{}`), which has {} ports",
                inst.conns.len(),
                index,
                c.def.escape_debug(),
                c.ports.len()
            ),
        ));
    }
    Ok(())
}

fn expr_of(module: &Module, i: u32) -> Option<&Expr> {
    module.exprs.get(usize::try_from(i).ok()?)
}

/// Whether types `x` and `y` are the same type: equal packed types, or unpacked arrays with the
/// same bounds and the same element type, or structs with the same fields in the same order.
fn same_type(ex: &Exchange, x: u32, y: u32, depth: u32) -> bool {
    if x == y {
        return true;
    }
    if depth > 64 {
        return false;
    }
    let get = |t: u32| usize::try_from(t).ok().and_then(|i| ex.types.get(i));
    match (get(x), get(y)) {
        (Some(Type::Bits { .. } | Type::Array { .. } | Type::Struct { .. }), Some(_))
            if get(x) == get(y)
                && !matches!(get(x), Some(Type::Array { .. } | Type::Struct { .. })) =>
        {
            true
        }
        (
            Some(Type::Array {
                elem: e1,
                left: l1,
                right: r1,
            }),
            Some(Type::Array {
                elem: e2,
                left: l2,
                right: r2,
            }),
        ) => l1 == l2 && r1 == r2 && same_type(ex, *e1, *e2, depth + 1),
        (Some(Type::Struct { fields: f1 }), Some(Type::Struct { fields: f2 })) => {
            f1.len() == f2.len()
                && f1
                    .iter()
                    .zip(f2)
                    .all(|(p, q)| p.name == q.name && same_type(ex, p.ty, q.ty, depth + 1))
        }
        _ => false,
    }
}

/// The width of the `Bits` type of expression `i`, or an error with `code` naming the operand.
fn operand_width(
    ex: &Exchange,
    module: &Module,
    site: &Site,
    code: &Code,
    what: &str,
    i: u32,
) -> Result<u32, Diagnostic> {
    expr_of(module, i)
        .and_then(|e| bits_width(ex, expr_ty(e)))
        .ok_or_else(|| {
            rule_err(
                code.clone(),
                site,
                &format!("operand `{what}` is not a packed type"),
            )
        })
}

pub(crate) fn expr_ty(e: &Expr) -> u32 {
    match e {
        Expr::Const { ty, .. }
        | Expr::Ref { ty, .. }
        | Expr::Unary { ty, .. }
        | Expr::Binary { ty, .. }
        | Expr::Cond { ty, .. }
        | Expr::Inside { ty, .. }
        | Expr::Concat { ty, .. }
        | Expr::Repl { ty, .. }
        | Expr::Conv { ty, .. }
        | Expr::Reorder { ty, .. }
        | Expr::Index { ty, .. }
        | Expr::Range { ty, .. }
        | Expr::Part { ty, .. }
        | Expr::Member { ty, .. }
        | Expr::Field { ty, .. }
        | Expr::Call { ty, .. }
        | Expr::Sys { ty, .. }
        | Expr::Pattern { ty, .. }
        | Expr::Assign { ty, .. }
        | Expr::Unsupported { ty, .. } => *ty,
    }
}

/// The result width of `e` as a packed type, or an error with `code`.
fn result_width(ex: &Exchange, site: &Site, code: &Code, ty: u32) -> Result<u32, Diagnostic> {
    bits_width(ex, ty)
        .ok_or_else(|| rule_err(code.clone(), site, "the result is not a packed type"))
}

#[allow(clippy::too_many_lines)]
fn expr_rules(ex: &Exchange, module: &Module, site: &Site, e: &Expr) -> Result<(), Diagnostic> {
    let w = WIDTH_RULE;
    match e {
        Expr::Const {
            value, x, z, ty, ..
        } => {
            let width = bits_width(ex, *ty)
                .ok_or_else(|| width_err(site, "a constant must have a packed type"))?;
            constant(site, width, value, x, z)
        }
        Expr::Unary { op, a, ty, .. } => {
            let wa = operand_width(ex, module, site, &w, "a", *a)?;
            let wr = result_width(ex, site, &w, *ty)?;
            match op {
                UnaryOp::Plus | UnaryOp::Neg | UnaryOp::Not => {
                    if wa != wr {
                        return Err(width_err(
                            site,
                            &format!("result width {wr} differs from operand width {wa}"),
                        ));
                    }
                }
                UnaryOp::AndR
                | UnaryOp::OrR
                | UnaryOp::XorR
                | UnaryOp::NandR
                | UnaryOp::NorR
                | UnaryOp::XnorR
                | UnaryOp::Lnot => {
                    if wr != 1 {
                        return Err(width_err(
                            site,
                            &format!("a reduction or logical not has result width {wr}, not 1"),
                        ));
                    }
                }
            }
            Ok(())
        }
        Expr::Binary { op, a, b, ty, .. } => binary_rules(ex, module, site, *op, (*a, *b), *ty),
        Expr::Cond { a, b, ty, .. } => {
            // Operands that are unpacked arrays or structs of one type (IEEE 1800-2023
            // 11.4.11): the result has that type, and the lowering selects the storage of the
            // leaves, element by element.
            if bits_width(ex, *ty).is_none() {
                for (what, i) in [("a", *a), ("b", *b)] {
                    let t = expr_of(module, i).map(expr_ty);
                    if !t.is_some_and(|t| same_type(ex, t, *ty, 0)) {
                        return Err(width_err(
                            site,
                            &format!(
                                "operand `{what}` does not have the unpacked type of the result"
                            ),
                        ));
                    }
                }
                return Ok(());
            }
            let wa = operand_width(ex, module, site, &w, "a", *a)?;
            let wb = operand_width(ex, module, site, &w, "b", *b)?;
            let wr = result_width(ex, site, &w, *ty)?;
            if wa != wr || wb != wr {
                return Err(width_err(
                    site,
                    &format!("arm widths {wa} and {wb} differ from result width {wr}"),
                ));
            }
            Ok(())
        }
        Expr::Conv { kind, a, ty, .. } => {
            let wa = operand_width(ex, module, site, &w, "a", *a)?;
            let wr = result_width(ex, site, &w, *ty)?;
            if *kind == ConvKind::Resize && wa == wr {
                return Err(width_err(
                    site,
                    &format!(
                        "a size conversion has operand width {wa} and result width {wr}; a conversion that keeps the width is written as `keep`"
                    ),
                ));
            }
            if *kind == ConvKind::Keep && wa != wr {
                return Err(width_err(
                    site,
                    &format!(
                        "a width-preserving conversion has operand width {wa} and result width {wr}"
                    ),
                ));
            }
            Ok(())
        }
        Expr::Reorder { a, block, ty, .. } => {
            let wa = operand_width(ex, module, site, &w, "a", *a)?;
            let wr = result_width(ex, site, &w, *ty)?;
            if wa != wr {
                return Err(width_err(
                    site,
                    &format!("a reorder has operand width {wa} and result width {wr}"),
                ));
            }
            if *block == 0 {
                return Err(rule_err(
                    REORDER_BLOCK,
                    site,
                    "a reorder has a block of 0 bits",
                ));
            }
            Ok(())
        }
        Expr::Index { base, elem, ty, .. } => {
            let c = INDEX_SELECT;
            let base_ty = expr_of(module, *base).map(expr_ty);
            let base_type = base_ty.and_then(|t| ex.types.get(usize::try_from(t).ok()?));
            let result = ex.types.get(usize::try_from(*ty).unwrap_or(usize::MAX));
            match (base_type, result) {
                (Some(Type::Bits { .. }), Some(Type::Bits { width, .. })) => {
                    if width != elem {
                        return Err(rule_err(
                            c,
                            site,
                            &format!("a select of element width {elem} has result width {width}"),
                        ));
                    }
                }
                (Some(Type::Array { elem: et, .. }), Some(res)) => {
                    let declared = ex.types.get(usize::try_from(*et).unwrap_or(usize::MAX));
                    if declared != Some(res) {
                        return Err(rule_err(
                            c,
                            site,
                            &format!(
                                "the result type {ty} is not the element type {et} of the base array"
                            ),
                        ));
                    }
                }
                _ => {
                    return Err(rule_err(
                        c,
                        site,
                        "the base is not a packed vector or an unpacked array, or the result does not fit it",
                    ));
                }
            }
            Ok(())
        }
        Expr::Inside { a, ty, .. } => {
            operand_width(ex, module, site, &w, "a", *a)?;
            let wr = result_width(ex, site, &w, *ty)?;
            if wr != 1 {
                return Err(width_err(
                    site,
                    &format!("`inside` has result width {wr}, not 1"),
                ));
            }
            Ok(())
        }
        Expr::Concat { items, ty, .. } => {
            let c = CONCAT_WIDTH;
            let wr = result_width(ex, site, &c, *ty)?;
            let mut sum = 0u64;
            for it in items {
                sum += u64::from(operand_width(ex, module, site, &c, "items", *it)?);
            }
            if sum != u64::from(wr) {
                return Err(rule_err(
                    c,
                    site,
                    &format!("the items do not add up to the result width {wr}"),
                ));
            }
            Ok(())
        }
        Expr::Repl { count, a, ty, .. } => {
            let c = CONCAT_WIDTH;
            let wa = operand_width(ex, module, site, &c, "a", *a)?;
            let wr = result_width(ex, site, &c, *ty)?;
            if u64::from(*count) * u64::from(wa) != u64::from(wr) {
                return Err(rule_err(
                    c,
                    site,
                    &format!("count {count} of width {wa} does not give the result width {wr}"),
                ));
            }
            Ok(())
        }
        Expr::Range {
            base,
            msb,
            lsb,
            elem,
            ty,
            ..
        } => {
            let base_type = expr_of(module, *base)
                .map(expr_ty)
                .and_then(|t| ex.types.get(usize::try_from(t).ok()?));
            if let Some(Type::Array {
                elem: be,
                left: bl,
                right: br,
            }) = base_type
            {
                // The slice has the bounds `msb` and `lsb` and the element type of the base,
                // and goes the way the base dimension goes (a slice against it is empty or
                // reversed, and the lowering takes the leaves in the order of the base).
                let same_way = msb == lsb || (*msb < *lsb) == (bl < br);
                let why = match ex.types.get(usize::try_from(*ty).unwrap_or(usize::MAX)) {
                    Some(Type::Array {
                        elem: re,
                        left,
                        right,
                    }) => {
                        if re != be {
                            Some(format!(
                                "the result has element type {re}, the base has element type {be}"
                            ))
                        } else if i64::from(*left) != *msb || i64::from(*right) != *lsb {
                            Some(format!(
                                "the result has bounds [{left}:{right}], the slice is [{msb}:{lsb}]"
                            ))
                        } else if !same_way {
                            Some(format!(
                                "the slice [{msb}:{lsb}] goes against the base dimension [{bl}:{br}]"
                            ))
                        } else {
                            None
                        }
                    }
                    _ => Some("the result type is not an unpacked array".to_owned()),
                };
                return match why {
                    None => Ok(()),
                    Some(why) => Err(rule_err(
                        SLICE_SELECT,
                        site,
                        &format!("slice of an unpacked array: {why}"),
                    )),
                };
            }
            let c = RANGE_SELECT;
            operand_width(ex, module, site, &c, "base", *base)?;
            let wr = result_width(ex, site, &c, *ty)?;
            if msb
                .abs_diff(*lsb)
                .saturating_add(1)
                .saturating_mul(u64::from(*elem))
                != u64::from(wr)
            {
                return Err(rule_err(
                    c,
                    site,
                    &format!(
                        "range [{msb}:{lsb}] of element width {elem} does not match the result width {wr}"
                    ),
                ));
            }
            Ok(())
        }
        Expr::Part {
            base,
            width,
            elem,
            ty,
            ..
        } => {
            let c = RANGE_SELECT;
            operand_width(ex, module, site, &c, "base", *base)?;
            let wr = result_width(ex, site, &c, *ty)?;
            if *width == 0 {
                return Err(rule_err(c, site, "the width of a part-select is 0"));
            }
            if u64::from(*width) * u64::from(*elem) != u64::from(wr) {
                return Err(rule_err(
                    c,
                    site,
                    &format!(
                        "part-select of width {width} and element width {elem} does not match the result width {wr}"
                    ),
                ));
            }
            Ok(())
        }
        Expr::Member {
            base,
            lo,
            width,
            ty,
            ..
        } => {
            let c = MEMBER_SELECT;
            let wb = operand_width(ex, module, site, &c, "base", *base)?;
            let wr = result_width(ex, site, &c, *ty)?;
            let Some(end) = lo.checked_add(*width) else {
                return Err(rule_err(
                    c,
                    site,
                    &format!("member bits {lo} plus {width} overflow"),
                ));
            };
            if *width == 0 || end > wb || *width != wr {
                return Err(rule_err(
                    c,
                    site,
                    &format!(
                        "member of {width} bits at {lo} does not fit a base of width {wb} and a result of width {wr}"
                    ),
                ));
            }
            Ok(())
        }
        Expr::Field {
            base, index, ty, ..
        } => {
            let c = FIELD_SELECT;
            let base_ty = expr_of(module, *base).map(expr_ty);
            let fields = base_ty
                .and_then(|t| ex.types.get(usize::try_from(t).ok()?))
                .and_then(|t| match t {
                    Type::Struct { fields } => Some(fields),
                    _ => None,
                });
            let Some(fields) = fields else {
                return Err(rule_err(c, site, "the base is not an unpacked struct"));
            };
            let n = fields.len();
            let Some(field) = usize::try_from(*index).ok().and_then(|i| fields.get(i)) else {
                return Err(rule_err(
                    c,
                    site,
                    &format!("field {index} is out of range for a struct of {n} fields"),
                ));
            };
            let declared = ex
                .types
                .get(usize::try_from(field.ty).unwrap_or(usize::MAX));
            let result = ex.types.get(usize::try_from(*ty).unwrap_or(usize::MAX));
            if declared != result {
                return Err(rule_err(
                    c,
                    site,
                    &format!(
                        "the result type {ty} is not the type {} of field {index}",
                        field.ty
                    ),
                ));
            }
            Ok(())
        }
        Expr::Sys { name, args, .. } => {
            if !SYS_NAMES.contains(&name.as_str()) {
                return Err(rule_err(
                    SYS_NAME,
                    site,
                    &format!(
                        "`{}` is not a system function of the exchange",
                        name.escape_debug()
                    ),
                ));
            }
            if args.len() != 1 {
                return Err(rule_err(
                    CALL_ARGS,
                    site,
                    &format!("`{name}` takes 1 argument, not {}", args.len()),
                ));
            }
            Ok(())
        }
        Expr::Call { sub, args, .. } => {
            let c = CALL_ARGS;
            let callee = usize::try_from(*sub).ok().and_then(|s| module.subs.get(s));
            let Some(s) = callee else { return Ok(()) };
            if s.args.len() != args.len() {
                return Err(rule_err(
                    c,
                    site,
                    &format!(
                        "{} arguments for subroutine {sub} (`{}`), which has {}",
                        args.len(),
                        s.name.escape_debug(),
                        s.args.len()
                    ),
                ));
            }
            for (i, (arg, formal)) in args.iter().zip(&s.args).enumerate() {
                let have = expr_of(module, *arg).and_then(|e| bits_width(ex, expr_ty(e)));
                let want = usize::try_from(formal.var)
                    .ok()
                    .and_then(|v| module.vars.get(v))
                    .and_then(|v| bits_width(ex, v.ty));
                if let (Some(h), Some(w)) = (have, want)
                    && h != w
                {
                    return Err(rule_err(
                        c,
                        site,
                        &format!("argument {i} has width {h}, but the formal has width {w}"),
                    ));
                }
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

fn binary_rules(
    ex: &Exchange,
    module: &Module,
    site: &Site,
    op: BinOp,
    (a, b): (u32, u32),
    ty: u32,
) -> Result<(), Diagnostic> {
    let w = WIDTH_RULE;
    let wa = operand_width(ex, module, site, &w, "a", a)?;
    let wr = result_width(ex, site, &w, ty)?;
    match op {
        BinOp::Add
        | BinOp::Sub
        | BinOp::Mul
        | BinOp::Div
        | BinOp::Mod
        | BinOp::And
        | BinOp::Or
        | BinOp::Xor
        | BinOp::Xnor => {
            let wb = operand_width(ex, module, site, &w, "b", b)?;
            if wa != wb || wa != wr {
                return Err(width_err(
                    site,
                    &format!("operand widths {wa} and {wb} and result width {wr} differ"),
                ));
            }
        }
        BinOp::Pow | BinOp::Shl | BinOp::Shr | BinOp::Ashl | BinOp::Ashr => {
            if wa != wr {
                return Err(width_err(
                    site,
                    &format!("result width {wr} differs from operand width {wa}"),
                ));
            }
        }
        BinOp::Eq
        | BinOp::Ne
        | BinOp::Ceq
        | BinOp::Cne
        | BinOp::Weq
        | BinOp::Wne
        | BinOp::Lt
        | BinOp::Le
        | BinOp::Gt
        | BinOp::Ge => {
            let wb = operand_width(ex, module, site, &w, "b", b)?;
            if wa != wb {
                return Err(width_err(
                    site,
                    &format!("compared operand widths {wa} and {wb} differ"),
                ));
            }
            if wr != 1 {
                return Err(width_err(
                    site,
                    &format!("a compare has result width {wr}, not 1"),
                ));
            }
        }
        BinOp::Land | BinOp::Lor | BinOp::Limp | BinOp::Leqv => {
            operand_width(ex, module, site, &w, "b", b)?;
            if wr != 1 {
                return Err(width_err(
                    site,
                    &format!("a logical operator has result width {wr}, not 1"),
                ));
            }
        }
    }
    Ok(())
}

/// The number of bits up to the highest set bit of lower-case hex digits, or `None` when the
/// text is not canonical hex (empty, a non-hex digit, or a leading zero before other digits).
fn hex_bits(s: &str) -> Option<u32> {
    let b = s.as_bytes();
    if b.is_empty() || b.iter().any(|c| !matches!(c, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    if b[0] == b'0' {
        return (b.len() == 1).then_some(0);
    }
    let first = hex_digit(b[0]);
    let top = 32 - first.leading_zeros();
    let rest = u32::try_from(b.len() - 1).ok()?.checked_mul(4)?;
    rest.checked_add(top)
}

fn hex_digit(c: u8) -> u32 {
    u32::from(if c <= b'9' { c - b'0' } else { c - b'a' + 10 })
}

/// The hex digit `i` places from the right, 0 past the end.
fn nibble(s: &str, i: usize) -> u32 {
    let b = s.as_bytes();
    b.len().checked_sub(i + 1).map_or(0, |p| hex_digit(b[p]))
}

fn constant(site: &Site, width: u32, value: &str, x: &str, z: &str) -> Result<(), Diagnostic> {
    constant_text(width, value, x, z).map_err(|m| width_err(site, &m))
}

/// The rules of the `value`, `x` and `z` of a constant of `width` bits; the error is the
/// message.
fn constant_text(width: u32, value: &str, x: &str, z: &str) -> Result<(), String> {
    for (name, text) in [("value", value), ("x", x), ("z", z)] {
        let bits = hex_bits(text).ok_or_else(|| {
            format!("constant `{name}` is not lower-case hex without leading zeros")
        })?;
        if bits > width {
            return Err(format!(
                "constant `{name}` needs {bits} bits but the type has width {width}"
            ));
        }
    }
    let digits = value.len().max(x.len()).max(z.len());
    for i in 0..digits {
        let (v, xn, zn) = (nibble(value, i), nibble(x, i), nibble(z, i));
        if xn & zn != 0 {
            return Err("constant masks `x` and `z` overlap".to_owned());
        }
        if v & (xn | zn) != 0 {
            return Err("constant has value bits set under the `x` or `z` mask".to_owned());
        }
    }
    Ok(())
}

fn reachable(ex: &Exchange) -> Result<(), Diagnostic> {
    let mut seen = vec![false; ex.modules.len()];
    for t in &ex.top {
        // Range-checked above.
        if let Some(s) = usize::try_from(*t).ok().and_then(|t| seen.get_mut(t)) {
            *s = true;
        }
    }
    // Callees have lower indices, so one pass from the highest index down visits every
    // instance of a reached module before the callee is looked at.
    for m in (0..ex.modules.len()).rev() {
        if seen[m] {
            for inst in &ex.modules[m].insts {
                if let Some(s) = inst
                    .module
                    .and_then(|c| usize::try_from(c).ok())
                    .and_then(|c| seen.get_mut(c))
                {
                    *s = true;
                }
            }
        }
    }
    match seen.iter().position(|s| !s) {
        None => Ok(()),
        Some(m) => Err(Diagnostic::new(
            MODULE_UNREACHABLE,
            format!(
                "module {m} (`{}`) is not reachable from a top module",
                ex.modules[m].def.escape_debug()
            ),
        )
        .with_payload(json!({"module": m}))),
    }
}

/// What the walk of a body does next.
enum Work {
    /// A statement, with the number of loops around it.
    Stmt(u32, u32),
    /// Expressions that are read.
    Reads(Vec<u32>),
    /// A variable that a `local` statement declares.
    Declare(u32),
    /// The end of a scope: forget the declarations after this many.
    Pop(usize),
}

/// The operands of expression `i` of module `module`.
fn operands(m: u32, module: &Module, i: u32) -> Vec<u32> {
    let mut out = Vec::new();
    if let Some(e) = usize::try_from(i).ok().and_then(|k| module.exprs.get(k)) {
        let site = Site {
            kind: "expr",
            module: m,
            index: i,
        };
        let _: Result<(), ()> = walk_expr(&site, i, e, &mut |_, rf| {
            if rf.tab == Tab::Expr {
                out.push(rf.idx);
            }
            Ok(())
        });
    }
    out
}

/// The rules of the statements of every procedure and subroutine: a `break` or `continue` is in
/// a loop of its own body (`RTL0128`), a `return` is in a subroutine (`RTL0128`), an item of a
/// `case inside` is no `inside` expression (`RTL0129`), and a variable of kind `local` that an
/// expression uses is declared by a `local` statement of an enclosing scope, or is an argument,
/// the result or a `foreach` variable of the subroutine (`RTL0130`). The walk uses an explicit
/// stack and costs linear time.
fn statement_rules(ex: &Exchange) -> Result<(), Diagnostic> {
    for (mi, module) in (0u32..).zip(&ex.modules) {
        for p in &module.procs {
            body_rules(ex, mi, module, p.body, None)?;
        }
        for sub in &module.subs {
            body_rules(ex, mi, module, sub.body, Some(sub))?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_lines, reason = "one arm per statement")]
fn body_rules(
    ex: &Exchange,
    mi: u32,
    module: &Module,
    body: u32,
    sub: Option<&super::model::Sub>,
) -> Result<(), Diagnostic> {
    use std::collections::BTreeMap;
    let mut declared: BTreeMap<u32, u32> = BTreeMap::new();
    let mut log: Vec<u32> = Vec::new();
    let declare = |declared: &mut BTreeMap<u32, u32>, log: &mut Vec<u32>, v: u32| {
        *declared.entry(v).or_insert(0) += 1;
        log.push(v);
    };
    if let Some(s) = sub {
        for v in s.args.iter().map(|a| a.var).chain(s.ret) {
            declare(&mut declared, &mut log, v);
        }
    }
    let loc = |span: &Span| craft_api::diag::Location::Span {
        file: usize::try_from(span.file)
            .ok()
            .and_then(|i| ex.files.get(i))
            .map_or_else(String::new, |f| f.path.clone()),
        start: span.start.into(),
        end: span.end.into(),
    };
    let mut stack = vec![Work::Stmt(body, 0)];
    while let Some(w) = stack.pop() {
        match w {
            Work::Declare(v) => declare(&mut declared, &mut log, v),
            Work::Pop(n) => {
                while log.len() > n {
                    if let Some(v) = log.pop()
                        && let Some(c) = declared.get_mut(&v)
                    {
                        *c -= 1;
                        if *c == 0 {
                            declared.remove(&v);
                        }
                    }
                }
            }
            Work::Reads(roots) => {
                let mut es = roots;
                while let Some(i) = es.pop() {
                    let Some(e) = usize::try_from(i).ok().and_then(|k| module.exprs.get(k)) else {
                        continue;
                    };
                    if let Expr::Ref { var, span, .. } = e
                        && let Some(v) = usize::try_from(*var).ok().and_then(|k| module.vars.get(k))
                        && v.kind == VarKind::Local
                        && !declared.contains_key(var)
                    {
                        return Err(Diagnostic::new(
                            LOCAL_UNDECLARED,
                            format!(
                                "module {mi}: the local variable `{}` is used with no `local` statement in scope",
                                v.name
                            ),
                        )
                        .at(loc(span))
                        .with_payload(json!({"module": mi, "variable": v.name})));
                    }
                    es.extend(operands(mi, module, i));
                }
            }
            Work::Stmt(i, loops) => {
                let Some(st) = usize::try_from(i).ok().and_then(|k| module.stmts.get(k)) else {
                    continue;
                };
                let mark = log.len();
                match st {
                    Stmt::Empty { .. } | Stmt::Unsupported { .. } => {}
                    Stmt::Break { span } | Stmt::Continue { span } => {
                        if loops == 0 {
                            let what = if matches!(st, Stmt::Break { .. }) {
                                "break"
                            } else {
                                "continue"
                            };
                            return Err(Diagnostic::new(
                                JUMP_OUTSIDE,
                                format!("module {mi}: `{what}` is not inside a loop of its body"),
                            )
                            .at(loc(span)));
                        }
                    }
                    Stmt::Return { e, span } => {
                        if sub.is_none() {
                            return Err(Diagnostic::new(
                                JUMP_OUTSIDE,
                                format!("module {mi}: `return` is not inside a subroutine"),
                            )
                            .at(loc(span)));
                        }
                        stack.push(Work::Reads(e.iter().copied().collect()));
                    }
                    Stmt::Expr { e, .. } => stack.push(Work::Reads(vec![*e])),
                    Stmt::Local { var, init, .. } => {
                        // The initial value is read before the declaration takes effect.
                        stack.push(Work::Declare(*var));
                        stack.push(Work::Reads(init.iter().copied().collect()));
                    }
                    Stmt::Block { items, .. } => {
                        stack.push(Work::Pop(mark));
                        stack.extend(items.iter().rev().map(|c| Work::Stmt(*c, loops)));
                    }
                    Stmt::If {
                        cond, then_, else_, ..
                    } => {
                        stack.push(Work::Pop(mark));
                        stack.extend(else_.iter().map(|c| Work::Stmt(*c, loops)));
                        stack.push(Work::Stmt(*then_, loops));
                        stack.push(Work::Reads(vec![*cond]));
                    }
                    Stmt::Case {
                        kind,
                        sel,
                        items,
                        default,
                        span,
                        ..
                    } => {
                        let mut reads = vec![*sel];
                        for it in items {
                            if *kind != super::model::CaseKind::Inside && !it.ranges.is_empty() {
                                return Err(Diagnostic::new(
                                    CASE_RANGE_KIND,
                                    format!(
                                        "module {mi}: a `case` item has value ranges and the case is not `inside`"
                                    ),
                                )
                                .at(loc(span)));
                            }
                            for rg in &it.ranges {
                                reads.extend(rg.lo);
                                reads.extend(rg.hi);
                            }
                            for m in &it.matches {
                                if *kind == super::model::CaseKind::Inside
                                    && matches!(
                                        usize::try_from(*m).ok().and_then(|k| module.exprs.get(k)),
                                        Some(Expr::Inside { .. })
                                    )
                                {
                                    return Err(Diagnostic::new(
                                        CASE_INSIDE_ITEM,
                                        format!(
                                            "module {mi}: an item of a `case inside` is an `inside` expression; a range item is a construct record"
                                        ),
                                    )
                                    .at(loc(span)));
                                }
                                reads.push(*m);
                            }
                        }
                        stack.push(Work::Pop(mark));
                        stack.extend(default.iter().map(|c| Work::Stmt(*c, loops)));
                        stack.extend(items.iter().rev().map(|it| Work::Stmt(it.body, loops)));
                        stack.push(Work::Reads(reads));
                    }
                    Stmt::For {
                        init,
                        cond,
                        step,
                        body,
                        ..
                    } => {
                        stack.push(Work::Pop(mark));
                        stack.push(Work::Stmt(*body, loops + 1));
                        let mut reads: Vec<u32> = cond.iter().copied().collect();
                        reads.extend(step.iter().copied());
                        stack.push(Work::Reads(reads));
                        stack.extend(init.iter().rev().map(|c| Work::Stmt(*c, loops)));
                    }
                    Stmt::Repeat { count, body, .. } => {
                        stack.push(Work::Stmt(*body, loops + 1));
                        stack.push(Work::Reads(vec![*count]));
                    }
                    Stmt::While { cond, body, .. } | Stmt::DoWhile { cond, body, .. } => {
                        stack.push(Work::Stmt(*body, loops + 1));
                        stack.push(Work::Reads(vec![*cond]));
                    }
                    Stmt::Foreach {
                        array, vars, body, ..
                    } => {
                        stack.push(Work::Pop(mark));
                        stack.push(Work::Stmt(*body, loops + 1));
                        for v in vars.iter().flatten() {
                            declare(&mut declared, &mut log, *v);
                        }
                        stack.push(Work::Reads(vec![*array]));
                    }
                }
            }
        }
    }
    Ok(())
}
