//! Loops of procedural code, unrolled, and the increment and decrement statements.
//!
//! The rules follow IEEE 1800-2023 \[@ieee1800-2023\]:
//!
//! - `for` (12.7.1, p. 330) runs its initial assignments, then tests the condition, runs the
//!   body and the step, and tests again. A condition that is x or z counts as false. `while`
//!   (12.7.4, p. 333) tests first and `do ... while` (12.7.5, p. 333) after the body. `repeat`
//!   (12.7.2, p. 331) evaluates its count once; a count that is negative, x or z runs nothing.
//! - `foreach` over a packed array (12.7.3, pp. 331 and 332) is one loop for each loop variable
//!   that is named, the first variable outermost, each from the left bound of its dimension to
//!   the right bound (`[5:1]` counts 5 down to 1). A variable that is left out is not iterated.
//!   `foreach` over a fixed-size unpacked array is the same loop (the dimensions are its ranges).
//! - `break` leaves the whole loop, also a `foreach` of several dimensions, and `continue` goes
//!   to the step (12.8, p. 334).
//! - `i++`, `--i`, `i--` and `++i` as a statement are the blocking assignments `i = i + 1` and
//!   `i = i - 1` in the width of the operand (11.4.2, p. 275). Compound assignments (`+=`) are
//!   the assignment rules of `proc_comb`.
//!
//! A loop is unrolled: its statements are lowered once for each iteration, in program order,
//! through the same current-value view as the statements around it. The iteration count must be
//! a constant. The control variables (the variables the condition, the steps and the body read)
//! that are constants when the loop starts are *known*: [`crate::map::expr::ExprCtx::consts`]
//! holds their value, so an index or a bound that depends on them is a constant and `y[i]` of an
//! unrolled loop is a static select. A known variable stays known while every write to it is in
//! straight-line code of the loop and its new value folds to a constant (the cone of the new
//! value is bit-blasted and evaluated, `constant::fold`); a write under a condition that is not
//! a constant makes it unknown, and a bound that reads an unknown variable is `EQV0123`. A
//! condition, an `if` and a `repeat` count that fold to a constant take their path, so a `break`
//! or `continue` guarded by one is a jump known at mapping time; one under a condition that is
//! not a constant (also a `case`) is `EQV0123`.
//!
//! A `for (int i = 0; ...)` loop variable is a block-local variable that the loop initialises:
//! it is written like `i = 0` right before the loop.
//!
//! The cap: a block unrolls at most [`UNROLL_CAP`] iterations in total, nested loops included
//! (`MapOptions::unroll_cap`); one more is `EQV0127` with the count. The default is 65536, the
//! value of `frontend.unroll_limit` for the same quantity: the corpus peak is 61 iterations
//! (Ibex), so the cap is above any real design by three orders of magnitude and only stops a
//! loop that does not end (`while (1)`) or a count that would not fit memory.
//!
//! Costs, for `n` iterations of a body that writes variables of `W` bits:
//!
//! - An iteration costs its body plus one fold of each known variable it writes: `O(w)` AIG
//!   nodes for an increment of `w` bits, `O(w^2)` for a multiplier. The lowering replaces a
//!   known value by a constant after each write, so the cone of a fold is one operator deep.
//! - A partial write (`y[i] = ...`) to a `W`-bit variable costs `O(W)` (one concatenation of
//!   the old slices), so a loop that writes one bit per iteration costs `O(n * W)`, as the
//!   statement rules of `proc_comb` say for any write; with `n` close to `W` that is `O(W^2)`
//!   nodes for the variable.
//! - When a loop starts, the mapping tries to fold every variable the loop reads
//!   that the block has assigned, data variables included. A fold stops at the first leaf that
//!   is not a constant, or after `constant::FOLD_BUDGET` (16384) nodes. The attempt repeats at
//!   each entry of an inner loop, so an inner loop in `m` outer iterations costs up to `m`
//!   attempts of that size for each such variable.
//! - A `const_of` on an expression of known variables maps it and folds the cone. When the fold
//!   fails the mapped nodes stay in the module, unread, as dead nodes: at most one copy of the
//!   expression for each such call.
//! - A block of `n` iterations costs `O(n * (body + fold))` plus the terms above. The recursion
//!   depth does not grow with `n`.

use std::collections::BTreeSet;

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Bits4, Op};

use crate::ast::{Node, NodeId, Value};
use crate::codes::{EQV0123, EQV0127, EQV0153};
use crate::map::constant::{to_i64, truth};
use crate::map::expr::list_of;
use crate::map::proc_comb::{
    Assign, Jump, Lower, child, index_nodes, invariant, lvalue, malformed, one, text, unsupported,
};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("StatementKind", "for, 12.7.1: unrolled"; "ForLoop");
    Supported("StatementKind", "while, 12.7.4: unrolled"; "WhileLoop");
    Supported("StatementKind", "do ... while, 12.7.5: unrolled"; "DoWhileLoop");
    Supported("StatementKind", "repeat, 12.7.2: unrolled"; "RepeatLoop");
    Supported("StatementKind", "foreach over a packed array, 12.7.3: unrolled"; "ForeachLoop");
    Supported("StatementKind", "break with a constant condition, 12.8"; "Break");
    Supported("StatementKind", "continue with a constant condition, 12.8"; "Continue");
    Supported("SymbolKind", "the loop variable of a foreach: a constant in each iteration"; "Iterator");
    Supported("UnaryOperator", "++x as a statement, 11.4.2"; "Preincrement");
    Supported("UnaryOperator", "x++ as a statement, 11.4.2"; "Postincrement");
    Supported("UnaryOperator", "--x as a statement, 11.4.2"; "Predecrement");
    Supported("UnaryOperator", "x-- as a statement, 11.4.2"; "Postdecrement");
};

/// The most loop iterations one procedural block unrolls, the iterations of nested loops
/// included, by default (see the module documentation).
pub const UNROLL_CAP: u32 = 65_536;

type R<T> = Result<T, Vec<Diagnostic>>;

/// Whether the unary operator expression `e` is `++` or `--`.
#[must_use]
pub fn is_incdec(e: &Node) -> bool {
    matches!(
        e.get("op"),
        Some(Value::Str(s)) if matches!(
            s.as_str(),
            "Preincrement" | "Postincrement" | "Predecrement" | "Postdecrement"
        )
    )
}

fn line(n: &Node) -> u32 {
    n.span.map_or(0, |s| s.line)
}

/// Whether the position `inner` lies within `outer`.
fn within(inner: Option<crate::ast::Span>, outer: Option<crate::ast::Span>) -> bool {
    let (Some(i), Some(o)) = (inner, outer) else {
        return false;
    };
    (i.line, i.column) >= (o.line, o.column) && (i.line, i.column) <= (o.end_line, o.end_column)
}

/// One dimension of a `foreach`: the loop variable if it is named, and the bounds.
type Dim = (Option<NodeId>, i64, i64);

impl Lower<'_, '_> {
    // ---- the loop statements ----

    /// Lowers the loop statement `n`.
    pub(super) fn loop_stmt(&mut self, n: &Node) -> R<()> {
        let outer = self.loop_frames.replace(self.cdepth());
        let r = match n.kind.as_str() {
            "ForLoop" => self.for_loop(n),
            "WhileLoop" => self.while_loop(n, false),
            "DoWhileLoop" => self.while_loop(n, true),
            "RepeatLoop" => self.repeat_loop(n),
            _ => self.foreach_loop(n),
        };
        self.loop_frames = outer;
        self.jump = None;
        r
    }

    fn for_loop(&mut self, n: &Node) -> R<()> {
        let ast = self.ctx.ast;
        for e in list_of(ast, n, "initializers")? {
            self.expr_stmt(e)?;
        }
        let stop = ast.child(n, "stopExpr").map_err(one)?;
        let steps = list_of(ast, n, "steps")?;
        let body = child(ast, n, "body")?;
        let mut roots: Vec<&Node> = vec![body];
        roots.extend(stop);
        roots.extend(steps.iter().copied());
        let added = self.make_knowns(&roots);
        let r = self.for_iter(n, stop, &steps, body);
        self.release(&added);
        r
    }

    fn for_iter(&mut self, n: &Node, stop: Option<&Node>, steps: &[&Node], body: &Node) -> R<()> {
        loop {
            if let Some(c) = stop
                && !self.loop_cond(c)?
            {
                return Ok(());
            }
            self.tick(n)?;
            self.stmt(body)?;
            if self.jump.take() == Some(Jump::Break) || self.returned() {
                return Ok(());
            }
            for s in steps {
                self.expr_stmt(s)?;
            }
        }
    }

    fn while_loop(&mut self, n: &Node, do_while: bool) -> R<()> {
        let ast = self.ctx.ast;
        let cond = child(ast, n, "cond")?;
        let body = child(ast, n, "body")?;
        let added = self.make_knowns(&[cond, body]);
        let r = self.while_iter(n, cond, body, do_while);
        self.release(&added);
        r
    }

    fn while_iter(&mut self, n: &Node, cond: &Node, body: &Node, do_while: bool) -> R<()> {
        let mut first = true;
        loop {
            if (!do_while || !first) && !self.loop_cond(cond)? {
                return Ok(());
            }
            first = false;
            self.tick(n)?;
            self.stmt(body)?;
            if self.jump.take() == Some(Jump::Break) || self.returned() {
                return Ok(());
            }
            if do_while && !self.loop_cond(cond)? {
                return Ok(());
            }
        }
    }

    fn repeat_loop(&mut self, n: &Node) -> R<()> {
        let ast = self.ctx.ast;
        let count_node = child(ast, n, "count")?;
        let body = child(ast, n, "body")?;
        let Some(bits) = self.ctx.const_of(count_node)? else {
            return Err(not_constant(count_node, "the count of the repeat"));
        };
        let signed = self.ctx.type_of(count_node)?.signed;
        let count: u64 = if bits.is_two_valued() {
            match to_i64(&bits, signed) {
                Some(c) => u64::try_from(c).unwrap_or(0),
                // A two-valued count that is not an `i64`: a huge unsigned number.
                None => u64::MAX,
            }
        } else {
            0
        };
        let room = u64::from(self.ctx.unroll_cap.saturating_sub(self.iters));
        if count > room {
            return Err(over_cap(
                n,
                &format!("the repeat count is {count}"),
                self.iters,
                self.ctx.unroll_cap,
            ));
        }
        let added = self.make_knowns(&[body]);
        let r = self.repeat_iter(n, count, body);
        self.release(&added);
        r
    }

    fn repeat_iter(&mut self, n: &Node, count: u64, body: &Node) -> R<()> {
        for _ in 0..count {
            self.tick(n)?;
            self.stmt(body)?;
            if self.jump.take() == Some(Jump::Break) || self.returned() {
                break;
            }
        }
        Ok(())
    }

    fn foreach_loop(&mut self, n: &Node) -> R<()> {
        let ast = self.ctx.ast;
        let array = child(ast, n, "arrayRef")?;
        let ty = match array.get("type") {
            Some(Value::Node(id)) => ast.node(*id).map_err(one)?,
            Some(Value::Link(l)) => ast.node(ast.target(l).map_err(one)?).map_err(one)?,
            _ => return Err(malformed(array, "type")),
        };
        if !matches!(
            ty.kind.as_str(),
            "PackedArrayType" | "PredefinedIntegerType" | "FixedSizeUnpackedArrayType"
        ) {
            return Err(unsupported(
                n,
                &format!(
                    "a foreach over an array of type `{}`: only a packed or fixed-size unpacked array is unrolled",
                    ty.kind
                ),
            ));
        }
        let Some(Value::List(items)) = n.get("loopDims") else {
            return Err(malformed(n, "loopDims"));
        };
        let mut dims: Vec<Dim> = Vec::new();
        for it in items {
            let Value::Obj(fields) = it else {
                return Err(malformed(n, "loopDims"));
            };
            let field = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v);
            let var = match field("var") {
                Some(Value::Node(id)) => Some(*id),
                None | Some(Value::Null) => None,
                _ => return Err(malformed(n, "loopDims")),
            };
            let range = match field("range") {
                Some(Value::Str(s)) => parse_range(s),
                _ => None,
            };
            let Some((l, r)) = range else {
                return Err(malformed(n, "loopDims"));
            };
            dims.push((var, l, r));
        }
        let body = child(ast, n, "body")?;
        let added = self.make_knowns(&[body]);
        let r = self.foreach_dims(n, &dims, body).map(|_| ());
        self.release(&added);
        r
    }

    /// Runs the dimensions `dims` outermost first. True when a `break` left the loop.
    fn foreach_dims(&mut self, n: &Node, dims: &[Dim], body: &Node) -> R<bool> {
        let Some((&(var, left, right), rest)) = dims.split_first() else {
            self.tick(n)?;
            self.stmt(body)?;
            return Ok(self.jump.take() == Some(Jump::Break) || self.returned());
        };
        let Some(var) = var else {
            return self.foreach_dims(n, rest, body);
        };
        let ast = self.ctx.ast;
        let node = ast.node(var).map_err(one)?;
        let ty = self.ctx.type_of(node)?;
        let step: i64 = if left <= right { 1 } else { -1 };
        let mut k = left;
        let mut broke = false;
        loop {
            // The two's complement of `k` in the width of the loop variable.
            let bits = Bits4::from_u64(ty.width, k.cast_unsigned());
            self.ctx.consts.insert(var, bits);
            self.known_depth.insert(var, self.cdepth());
            let r = self.foreach_dims(n, rest, body);
            match r {
                Ok(true) => {
                    broke = true;
                    break;
                }
                Ok(false) => {}
                Err(e) => {
                    self.release(&[var]);
                    return Err(e);
                }
            }
            if k == right {
                break;
            }
            k += step;
        }
        self.release(&[var]);
        Ok(broke)
    }

    // ---- jumps ----

    /// A `break` or `continue`. Only straight-line code of a loop can jump: under a condition
    /// that is not a constant the trip count is not a constant.
    pub(super) fn jump_stmt(&mut self, n: &Node) -> R<()> {
        let Some(base) = self.loop_frames else {
            return Err(unsupported(n, "a jump outside a loop"));
        };
        if self.cdepth() > base {
            return Err(one(Diagnostic::new(
                EQV0153,
                format!(
                    "the {} at line {} is under a condition that is not a constant",
                    if n.kind == "Break" {
                        "break"
                    } else {
                        "continue"
                    },
                    line(n)
                ),
            )));
        }
        self.jump = Some(if n.kind == "Break" {
            Jump::Break
        } else {
            Jump::Continue
        });
        Ok(())
    }

    // ---- increments ----

    /// `x++`, `++x`, `x--` and `--x` as the assignment `x = x + 1` or `x = x - 1` (11.4.2).
    pub(super) fn incdec(&mut self, e: &Node) -> R<()> {
        if self.mode == Assign::NonBlocking {
            return Err(unsupported(
                e,
                "an increment or decrement, a blocking assignment, in a block of nonblocking assignments",
            ));
        }
        let ast = self.ctx.ast;
        let operand = child(ast, e, "operand")?;
        let roots = index_nodes(ast, operand);
        let saved = self.bind(&roots)?;
        let target = lvalue(self.ctx, operand);
        self.unbind(saved);
        let target = target?;
        let cur = self.read(operand)?;
        let width = self.ctx.width(cur);
        let one_bit = self.ctx.constant(Bits4::from_u64(width, 1))?;
        let op = match text(e, "op")? {
            "Preincrement" | "Postincrement" => Op::Add,
            _ => Op::Sub,
        };
        let value = self.ctx.emit(op, &[cur, one_bit], width)?;
        self.store(e, target, value)
    }

    // ---- loop variables ----

    /// Writes the initial value of the loop variable that the declaration `decl` stands for,
    /// when `decl` is declared in the head of the `for` that is the next statement of `rest`:
    /// `for (int i = 0; ...)` is `i = 0` right before the loop. False for any other
    /// declaration (the caller handles it).
    pub(super) fn loop_var_init(&mut self, decl: &Node, rest: &[&Node]) -> R<bool> {
        let ast = self.ctx.ast;
        let Some(Value::Link(l)) = decl.get("symbol") else {
            return Ok(false);
        };
        let id = ast.target(l).map_err(one)?;
        let var = ast.node(id).map_err(one)?;
        if var
            .get("initializer")
            .is_none_or(|v| matches!(v, Value::Null))
        {
            return Ok(false);
        }
        let Some(next) = rest.iter().find(|s| s.kind != "VariableDeclaration") else {
            return Ok(false);
        };
        if next.kind != "ForLoop" || !within(var.span, next.span) {
            return Ok(false);
        }
        if self.mode == Assign::NonBlocking {
            return Err(unsupported(
                var,
                "a loop variable, a blocking assignment, in a block of nonblocking assignments",
            ));
        }
        let init = child(ast, var, "initializer")?;
        let value = self.read(init)?;
        let Some(&sig) = self.ctx.symbols.get(&id) else {
            return Err(unsupported(
                var,
                &format!(
                    "the loop variable `{}` has no signal in this body",
                    var.name
                ),
            ));
        };
        if self.ctx.width(value) != self.ctx.width(sig) {
            return Err(invariant(
                var,
                &format!(
                    "the initial value has {} bits, the loop variable has {}",
                    self.ctx.width(value),
                    self.ctx.width(sig)
                ),
            ));
        }
        self.write_bits(id, 0, value)?;
        Ok(true)
    }

    // ---- known values ----

    /// Makes known the variables the expressions and statements `roots` read that are constants
    /// now. Returns the variables it added; [`Lower::release`] takes them out again.
    fn make_knowns(&mut self, roots: &[&Node]) -> Vec<NodeId> {
        // In a block of nonblocking assignments `env` holds the next-state values, which no
        // read sees: nothing in it is a known value.
        if self.mode == Assign::NonBlocking {
            return Vec::new();
        }
        let mut reads = Vec::new();
        for r in roots {
            self.scan_reads(r, &mut reads);
        }
        let syms: BTreeSet<NodeId> = reads.iter().map(|(s, _, _)| *s).collect();
        let mut added = Vec::new();
        for sym in syms {
            if self.ctx.consts.contains_key(&sym) {
                continue;
            }
            // A variable a nonblocking assignment wrote holds its next-state value in `env`,
            // which no read sees.
            if self.mode == Assign::Mixed && self.nonblocking.contains(&sym) {
                continue;
            }
            let Some(st) = self.env.get(&sym) else {
                continue;
            };
            // Bits no path has assigned read the signal of the variable, which another driver
            // may own: such a variable is not a constant.
            if !st.assigned.iter().all(|a| *a) {
                continue;
            }
            if let Some(v) = self.ctx.fold(st.cur) {
                self.ctx.consts.insert(sym, v);
                self.known_depth.insert(sym, self.cdepth());
                added.push(sym);
            }
        }
        added
    }

    fn release(&mut self, vars: &[NodeId]) {
        for v in vars {
            self.ctx.consts.remove(v);
            self.known_depth.remove(v);
        }
    }

    /// After a write to the known variable `sym`: it stays known, with the new value, when the
    /// write is in straight-line code of the loop and the new value folds to a constant; the
    /// current value is then replaced by that constant, so the cone stays one operator deep.
    pub(super) fn refresh_known(&mut self, sym: NodeId) {
        let depth = self.known_depth.get(&sym).copied().unwrap_or(0);
        let folded = if self.cdepth() <= depth
            && !(self.mode == Assign::Mixed && self.nonblocking.contains(&sym))
        {
            self.env
                .get(&sym)
                .filter(|s| s.assigned.iter().all(|a| *a))
                .and_then(|s| self.ctx.fold(s.cur))
        } else {
            None
        };
        let Some(v) = folded else {
            self.release(&[sym]);
            return;
        };
        if let Ok(c) = self.ctx.constant(v.clone())
            && let Some(st) = self.env.get_mut(&sym)
        {
            st.cur = c;
            if v.is_two_valued() {
                st.def.iter_mut().for_each(|d| *d = true);
            }
        }
        self.ctx.consts.insert(sym, v);
    }

    // ---- bounds and the cap ----

    /// The truth of a loop condition, which must be a constant. x and z count as false.
    fn loop_cond(&mut self, cond: &Node) -> R<bool> {
        match self.ctx.const_of(cond)? {
            Some(bits) => Ok(truth(&bits).unwrap_or(false)),
            None => Err(not_constant(cond, "the condition of the loop")),
        }
    }

    /// Counts one iteration against the cap.
    fn tick(&mut self, at: &Node) -> R<()> {
        self.iters = self.iters.saturating_add(1);
        if self.iters > self.ctx.unroll_cap {
            return Err(over_cap(
                at,
                &format!("the block runs iteration {}", self.iters),
                self.iters,
                self.ctx.unroll_cap,
            ));
        }
        Ok(())
    }
}

fn not_constant(at: &Node, what: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0123,
        format!(
            "{what} at line {} is not a constant after elaboration: it reads a signal or a \
             variable that is not a constant of the loop",
            line(at)
        ),
    )
    .with_payload(crate::ast::at_payload(at)))
}

fn over_cap(at: &Node, what: &str, iters: u32, cap: u32) -> Vec<Diagnostic> {
    let _ = iters;
    one(Diagnostic::new(
        EQV0127,
        format!(
            "the loop at line {} unrolls past the cap of {cap} iterations for one block ({what})",
            line(at)
        ),
    ))
}

/// `[left:right]` as two integers.
fn parse_range(s: &str) -> Option<(i64, i64)> {
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    let (l, r) = inner.split_once(':')?;
    Some((l.trim().parse().ok()?, r.trim().parse().ok()?))
}
