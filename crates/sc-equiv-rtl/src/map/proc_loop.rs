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
//! The index of a blocking write outside a loop uses the same rule (`Lower::index_knowns`): a
//! variable it reads whose current value folds to one constant with no x or z bit is known
//! while the target is placed, so `i = 0; y[i] = a; i++; if (P) y[i] = b;` writes one element
//! each time. The current value joins every path into the write, so the constant is the value
//! of every such path.
//!
//! A loop is unrolled: its statements are lowered once for each iteration, in program order,
//! through the same current-value view as the statements around it. The most iterations it can run
//! must be a constant. The control variables (the variables the condition, the steps and the body read)
//! that are constants when the loop starts are *known*: [`crate::map::expr::ExprCtx::consts`]
//! holds their value, so an index or a bound that depends on them is a constant and `y[i]` of an
//! unrolled loop is a static select. A known variable stays known while every write to it is in
//! straight-line code of the loop and its new value folds to a constant (the cone of the new
//! value is bit-blasted and evaluated, `constant::fold`); a write under a condition that is not
//! a constant makes it unknown, and a condition that is no constant and reads no known variable is
//! `EQV0123`. A condition that reads known variables and signals (`i <= n`, `i >= 0 && !done`) is an
//! `if (!condition) break;` in front of the iteration, until it is true for no value of the signals
//! (`Lower::loop_cond`). A
//! condition, an `if` and a `repeat` count that fold to a constant take their path, so a `break`
//! or `continue` guarded by one is a jump known at mapping time.
//!
//! A jump under a condition that is not a constant (an `if` or `case` arm) is a guarded unroll
//! within the same static bound, the count of the path on which no such jump ran. Each loop has
//! two one-bit four-state flags that are state of the unrolled body, kept in `env` under keys
//! that are no AST node (`LoopGuard`): `stop` (a jump ran in this iteration) and `brk` (a
//! break ran in this loop). A jump sets them to 1 on its path; the joins of `if` and `case` join
//! them like any variable. While `stop` is not the constant 0, the rest of a statement list, the
//! body of a later iteration and the steps run as `if (!stop) ...` (`Lower::loop_guard`):
//! every variable they change joins with its value before by the `if` rule (a two-state one
//! keeps the x when the guard may be x), and the flags join by `or`. At the end of the
//! body `stop = brk`: a continue goes on at the loop control (12.8). The loop ends at the bound,
//! or when every path broke (a break with no condition that is not a constant between it and
//! the body while no path stopped without a break, a continue or a `unique` or `priority`
//! construct without a match; or `brk` 1 on every arm of its joins, `ExprCtx::merges_only`). A break under an x condition
//! makes the guard x, and the later statements merge like an `if` on x.
//!
//! The guard frame is a continuation: it adds no condition for the known variables, which keep
//! the value of the paths that have not jumped (the unroll follows them), while `env` holds the
//! merge of all paths, which reads see after the loop. A write to a known variable inside a
//! guard makes it unknown when a stopped path comes back to read it: a guard after a continue
//! of the loop that made it known, a guard of a loop nested in that one, or any guard when no
//! loop made it known.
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
//! - A jump under a condition that is not a constant costs one `LogNot` per guard (one per
//!   flag signal) and one `Mux` per variable a guarded unit changes, as an `if` does; the
//!   guards nest by the jumps of one statement list (counted against the nesting limit,
//!   `EQV0152`), not by the iterations. A loop without such a jump pays one compare of the
//!   flag per statement.
//! - A block of `n` iterations costs `O(n * (body + fold))` plus the terms above. The recursion
//!   depth does not grow with `n`.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Bit4, Bits4, Op, SelectForm, SigId};
use sc_equiv_model::rules::Rules;

use crate::ast::{Node, NodeId, Value};
use crate::codes::{EQV0123, EQV0127, EQV0152};
use crate::map::constant::{to_i64, truth};
use crate::map::expr::list_of;
use crate::map::proc_comb::{
    Assign, Jump, Lower, MAX_STMT_DEPTH, SymState, child, index_nodes, invariant, lvalue,
    malformed, one, text, unsupported,
};

/// The flags of one open loop (see the module documentation).
pub(super) struct LoopGuard {
    /// The key in `env` of `stop`: a jump has run in this iteration on the path.
    pub(super) stop: NodeId,
    /// The key in `env` of `brk`: a break has run in this loop on the path.
    pub(super) brk: NodeId,
    /// The constants 0 and 1 of one bit.
    pub(super) zero: SigId,
    pub(super) one: SigId,
    /// The guards of this loop that are open.
    pub(super) guards: usize,
    /// The open guards that were opened after a `continue` under a condition that is not a
    /// constant in this iteration.
    pub(super) cont_guards: usize,
    /// A `continue` under a condition that is not a constant has run in this iteration, or a
    /// `unique` or `priority` construct without a match wrote the flags: `stop` may be 1 where
    /// `brk` is 0.
    pub(super) may_continue: bool,
    /// Every path that runs has jumped in this iteration (a jump with no condition that is not
    /// a constant between it and the body), and whether one of them was a break.
    pub(super) live_stop: bool,
    pub(super) live_brk: bool,
    /// The iterations that began while the condition of the loop was a signal.
    pub(super) runtime: u32,
    /// The last `stop` signal and its `LogNot`.
    pub(super) not_memo: Option<(SigId, SigId)>,
    /// The number of open frames and of pending `return` joins when the loop opened.
    pub(super) frames_at: usize,
    pub(super) pend_at: usize,
}

/// The lowest key of a flag (`u32::MAX - 2 * MAX_STMT_DEPTH + 1`); keys of other signals stay
/// below it.
pub(crate) const FLAG_KEY_FLOOR: u32 = u32::MAX - 2 * MAX_STMT_DEPTH + 1;

/// How many joins deep a flag is followed to see that every path holds 1.
const MERGE_DEPTH: u32 = 4;

/// Whether the path of the innermost loop runs: see [`Lower::loop_state`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum PathState {
    /// No jump has run.
    Live,
    /// Every path has jumped.
    Stopped,
    /// A jump has run on some of the paths.
    Maybe,
}

/// A one-bit flag whose value is `cur`, assigned on every path.
fn flag_state(cur: SigId) -> SymState {
    SymState {
        cur,
        written: vec![true],
        assigned: vec![true],
        def: vec![true],
    }
}

// ---- seeded fault ----

#[cfg(feature = "mutation-controls")]
fn jump_on_x_not_taken(rules: Rules) -> bool {
    rules.mutation() == Some(sc_equiv_model::rules::Mutation::JumpOnXNotTaken)
}

#[cfg(not(feature = "mutation-controls"))]
fn jump_on_x_not_taken(_rules: Rules) -> bool {
    false
}

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("StatementKind", "for, 12.7.1: unrolled"; "ForLoop");
    Supported("StatementKind", "while, 12.7.4: unrolled"; "WhileLoop");
    Supported("StatementKind", "do ... while, 12.7.5: unrolled"; "DoWhileLoop");
    Supported("StatementKind", "repeat, 12.7.2: unrolled"; "RepeatLoop");
    Supported("StatementKind", "foreach over a packed array, 12.7.3: unrolled"; "ForeachLoop");
    Supported("StatementKind", "break, 12.8: known at mapping time or a guarded unroll"; "Break");
    Supported("StatementKind", "continue, 12.8: known at mapping time or a guarded unroll"; "Continue");
    Supported("SymbolKind", "the loop variable of a foreach: a constant in each iteration"; "Iterator");
    Supported("UnaryOperator", "++x as a statement, 11.4.2"; "Preincrement");
    Supported("UnaryOperator", "x++ as a statement, 11.4.2"; "Postincrement");
    Supported("UnaryOperator", "--x as a statement, 11.4.2"; "Predecrement");
    Supported("UnaryOperator", "x-- as a statement, 11.4.2"; "Postdecrement");
};

/// The most loop iterations one procedural block unrolls, the iterations of nested loops
/// included, by default (see the module documentation).
pub const UNROLL_CAP: u32 = 65_536;

/// The most iterations of one loop that begin while its condition is a signal. Such a loop runs
/// under a guard, one multiplexer for each variable and iteration, and a counter compared with a
/// 32-bit signal shows its bound only after 2^31 iterations. 4096 is above the length of any
/// vector or table a loop with a run-time bound walks in the corpus (at most 64).
const RUNTIME_CAP: u32 = 4096;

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
        self.open_loop()?;
        let r = match n.kind.as_str() {
            "ForLoop" => self.for_loop(n),
            "WhileLoop" => self.while_loop(n, false),
            "DoWhileLoop" => self.while_loop(n, true),
            "RepeatLoop" => self.repeat_loop(n),
            _ => self.foreach_loop(n),
        };
        self.close_loop();
        self.loop_frames = outer;
        self.jump = None;
        r
    }

    // ---- the flags of jumps under conditions that are not constants ----

    /// Pushes the flags of a new loop, both the constant 0, into `env` (logged in the open
    /// frame, so a branch around the loop sees no change).
    fn open_loop(&mut self) -> R<()> {
        // Loops nest at most as deep as statements, so the keys stay at or above
        // `FLAG_KEY_FLOOR`, which no other key reaches.
        let k = u32::try_from(self.loops.len())
            .ok()
            .filter(|k| *k < MAX_STMT_DEPTH)
            .ok_or_else(|| {
                one(Diagnostic::new(
                    EQV0152,
                    "the statements nest too deeply for the mapping",
                ))
            })?;
        let stop = NodeId(u32::MAX - 2 * k);
        let brk = NodeId(u32::MAX - 2 * k - 1);
        let zero = self.ctx.constant(Bits4::repeat(Bit4::Zero, 1))?;
        let one_sig = self.ctx.constant(Bits4::repeat(Bit4::One, 1))?;
        self.four.insert(stop, true);
        self.four.insert(brk, true);
        self.loops.push(LoopGuard {
            stop,
            brk,
            zero,
            one: one_sig,
            guards: 0,
            cont_guards: 0,
            may_continue: false,
            live_stop: false,
            live_brk: false,
            runtime: 0,
            not_memo: None,
            frames_at: self.frames.len(),
            pend_at: self.pend.len(),
        });
        let z = flag_state(zero);
        self.put(stop, z.clone());
        self.put(brk, z);
        Ok(())
    }

    /// Takes the flags of the innermost loop out of `env`, of the frame logs and of the
    /// pending `return` joins made since the loop opened (a continuation frame opened inside
    /// the loop outlives it), so nothing after the loop sees them. Older frames and joins cannot
    /// hold them: a write logs in the innermost frame only.
    fn close_loop(&mut self) {
        let Some(lp) = self.loops.pop() else { return };
        let from = lp.frames_at.saturating_sub(1);
        for key in [lp.stop, lp.brk] {
            self.env.remove(&key);
            for f in self.frames.iter_mut().skip(from) {
                f.remove(&key);
            }
            for p in self.pend.iter_mut().skip(lp.pend_at) {
                for (_, b) in &mut p.arms {
                    b.remove(&key);
                }
                if let Some(t) = &mut p.tail {
                    t.remove(&key);
                }
            }
        }
    }

    /// Whether the current path of the innermost loop runs, has jumped, or has jumped on some
    /// of the paths it stands for.
    pub(super) fn loop_state(&self) -> PathState {
        let Some(lp) = self.loops.last() else {
            return PathState::Live;
        };
        if lp.live_stop {
            return PathState::Stopped;
        }
        match self.env.get(&lp.stop).map(|s| s.cur) {
            Some(c) if c == lp.zero => PathState::Live,
            Some(c) if self.ctx.merges_only(c, lp.one, MERGE_DEPTH) => PathState::Stopped,
            Some(_) => PathState::Maybe,
            None => PathState::Live,
        }
    }

    /// `n` lowered like [`Lower::stmt_inner`], under the guard of the innermost loop when a
    /// jump under a condition that is not a constant may have run.
    pub(super) fn stmt_loop(&mut self, n: &Node) -> R<()> {
        match self.loop_state() {
            PathState::Live => self.stmt_inner(n),
            PathState::Stopped => Ok(()),
            PathState::Maybe => self.loop_guard(|l| l.stmt_inner(n)),
        }
    }

    /// Runs `run` (which lowers the statements `nodes`) as `if (!stop) ...`: inside, both flags
    /// of the innermost loop are 0; afterwards every variable it changed joins with its value
    /// before by the `if` rule, and the flags join by `or` (on the path that did not run, `stop`
    /// is 1 and `brk` keeps its value). The frame is a continuation: it is no condition for the
    /// known values, which keep the value of the paths that have not jumped.
    pub(super) fn loop_guard(&mut self, run: impl FnOnce(&mut Self) -> R<()>) -> R<()> {
        if self.depth >= MAX_STMT_DEPTH {
            return Err(one(Diagnostic::new(
                EQV0152,
                "the statements nest too deeply for the mapping",
            )));
        }
        let idx = self.loops.len() - 1;
        let (stop, brk, zero) = {
            let lp = &self.loops[idx];
            (lp.stop, lp.brk, lp.zero)
        };
        let s0 = self.base_state(stop)?;
        let b0 = self.base_state(brk)?;
        let sel = match self.loops[idx].not_memo {
            Some((s, n)) if s == s0.cur => n,
            _ => {
                let n = self.ctx.emit(Op::LogNot, &[s0.cur], 1)?;
                self.loops[idx].not_memo = Some((s0.cur, n));
                n
            }
        };
        let cont = self.loops[idx].may_continue;
        self.depth += 1;
        let depth = self.frames.len();
        self.frames.push(BTreeMap::new());
        self.open_conts += 1;
        self.loops[idx].guards += 1;
        if cont {
            self.loops[idx].cont_guards += 1;
        }
        self.put(stop, flag_state(zero));
        self.put(brk, flag_state(zero));
        let mut r = run(self);
        if r.is_ok() {
            r = self.resolve_pending(depth + 1);
        }
        self.loops[idx].guards -= 1;
        if cont {
            self.loops[idx].cont_guards -= 1;
        }
        self.open_conts -= 1;
        self.depth -= 1;
        let branch = self.pop_frame();
        r?;
        let may_x = !self.ctx.is_defined(sel);
        let not_taken = may_x && jump_on_x_not_taken(self.ctx.rules);
        for (sym, st) in branch {
            let j = if sym == stop {
                // On the paths that did not run, `stop` is 1.
                self.or_state(&s0, &st)?
            } else if sym == brk {
                // On the paths that did not run `brk` keeps its value. On the paths that ran it
                // is 0, unless a continue or a `unique` or `priority` construct without a match
                // stopped some of them (`may_continue`): only then is the `and` with the guard
                // needed.
                let inner = if cont && st.cur != zero {
                    let c = self.ctx.emit(Op::And, &[sel, st.cur], 1)?;
                    let mut s = flag_state(c);
                    s.def = vec![st.def[0] && self.ctx.is_defined(sel)];
                    if s.def[0] {
                        self.ctx.mark_defined(c);
                    }
                    s
                } else {
                    st
                };
                self.or_state(&b0, &inner)?
            } else if not_taken {
                st
            } else {
                let base = self.base_state(sym)?;
                self.mux_state(SelectForm::If, sel, &st, &base)?
            };
            // No `refresh_known`: a known variable keeps the value of the paths that run.
            self.log(sym);
            self.env.insert(sym, j);
        }
        Ok(())
    }

    /// The `or` of two flag states, with the constants folded.
    fn or_state(&mut self, a: &SymState, b: &SymState) -> R<SymState> {
        let lp = self.loops.last().map(|l| (l.zero, l.one));
        let (zero, one_sig) = lp.unwrap_or((a.cur, b.cur));
        let cur = if a.cur == one_sig || b.cur == one_sig {
            one_sig
        } else if a.cur == zero || a.cur == b.cur {
            b.cur
        } else if b.cur == zero {
            a.cur
        } else {
            self.ctx.emit(Op::Or, &[a.cur, b.cur], 1)?
        };
        let def = a.def[0] && b.def[0] || cur == one_sig || cur == zero;
        if def {
            self.ctx.mark_defined(cur);
        }
        let mut st = flag_state(cur);
        st.def = vec![def];
        Ok(st)
    }

    /// The end of the body of an iteration: a `continue` path goes on at the loop control
    /// (`stop = brk`, 12.8). True when every path has left the loop.
    fn after_body(&mut self) -> bool {
        let Some(lp) = self.loops.last() else {
            return false;
        };
        let (stop, brk, one_sig) = (lp.stop, lp.brk, lp.one);
        let (s, b) = match (self.env.get(&stop), self.env.get(&brk)) {
            (Some(s), Some(b)) => (s.cur, b.cur),
            _ => return false,
        };
        // Every path broke: the paths that had not jumped broke with no condition between
        // the break and the body, and no other path stopped without a break; or `brk` is 1 on
        // every path.
        if (lp.live_brk && !lp.may_continue) || self.ctx.merges_only(b, one_sig, MERGE_DEPTH) {
            return true;
        }
        if let Some(lp) = self.loops.last_mut() {
            lp.live_stop = false;
            lp.live_brk = false;
            lp.may_continue = false;
        }
        if s != b
            && let Some(bs) = self.env.get(&brk).cloned()
        {
            self.put(stop, bs);
        }
        false
    }

    /// Notes that a `unique` or `priority` construct without a match writes `sym` as x: when it
    /// is a flag of an open loop, `stop` and `brk` may differ on a path from then on.
    pub(super) fn note_flag_violation(&mut self, sym: NodeId) {
        if let Some(lp) = self
            .loops
            .iter_mut()
            .find(|lp| lp.stop == sym || lp.brk == sym)
        {
            lp.may_continue = true;
        }
    }

    /// The steps of a `for`, under the guard when a jump may have run.
    fn run_steps(&mut self, steps: &[&Node]) -> R<()> {
        match self.loop_state() {
            PathState::Stopped => Ok(()),
            PathState::Live => {
                for s in steps {
                    self.expr_stmt(s)?;
                }
                Ok(())
            }
            PathState::Maybe => self.loop_guard(|l| {
                for s in steps {
                    l.expr_stmt(s)?;
                }
                Ok(())
            }),
        }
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
                && !self.loop_cond(n, c)?
            {
                return Ok(());
            }
            self.tick(n)?;
            self.stmt(body)?;
            if self.jump.take() == Some(Jump::Break) || self.returned() || self.after_body() {
                return Ok(());
            }
            // A path that returned from the subroutine runs no step.
            match self.path_state() {
                Some(true) => return Ok(()),
                Some(false) => self.run_steps(steps)?,
                None => self.return_guard(n, true, |l| l.run_steps(steps))?,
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
            if (!do_while || !first) && !self.loop_cond(n, cond)? {
                return Ok(());
            }
            first = false;
            self.tick(n)?;
            self.stmt(body)?;
            if self.jump.take() == Some(Jump::Break) || self.returned() || self.after_body() {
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
            if self.jump.take() == Some(Jump::Break) || self.returned() || self.after_body() {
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
            return Ok(self.jump.take() == Some(Jump::Break)
                || self.returned()
                || self.after_body());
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
            self.known_loop
                .insert(var, self.loops.len().saturating_sub(1));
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

    /// A `break` or `continue`. In straight-line code of the loop body, with no guard open, it
    /// is a jump known at mapping time (`self.jump`). Otherwise it writes the flags of the loop:
    /// `stop` (and `brk` for a break) become 1 on this path, and when no condition that is not
    /// a constant lies between the jump and the loop body, every path that runs has jumped.
    pub(super) fn jump_stmt(&mut self, n: &Node) -> R<()> {
        let Some(base) = self.loop_frames else {
            return Err(unsupported(n, "a jump outside a loop"));
        };
        let is_break = n.kind == "Break";
        let Some(lp) = self.loops.last_mut() else {
            return Err(invariant(n, "a loop without its flags"));
        };
        let live = self.frames.len() - self.open_conts <= base;
        if live && lp.guards == 0 {
            self.jump = Some(if is_break {
                Jump::Break
            } else {
                Jump::Continue
            });
            return Ok(());
        }
        if live {
            lp.live_stop = true;
            lp.live_brk |= is_break;
        }
        if !is_break {
            lp.may_continue = true;
        }
        let (stop, brk, one_sig) = (lp.stop, lp.brk, lp.one);
        self.ctx.mark_defined(one_sig);
        self.put(stop, flag_state(one_sig));
        if is_break {
            self.put(brk, flag_state(one_sig));
        }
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
        self.note_writes(e, &target, false)?;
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
        // In a mixed block a read of the variable sees its current value (10.4.1).
        if self.mode == Assign::Mixed {
            self.blocking.insert(id);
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
            // A signal is never changed once made, so a cone that did not fold never does: each
            // value of a variable costs at most one fold.
            let cur = st.cur;
            if self.no_fold.contains(&cur) {
                continue;
            }
            let Some(v) = self.ctx.fold(cur) else {
                self.no_fold.insert(cur);
                continue;
            };
            self.ctx.consts.insert(sym, v);
            self.known_depth.insert(sym, self.cdepth());
            self.known_loop
                .insert(sym, self.loops.len().saturating_sub(1));
            added.push(sym);
        }
        added
    }

    /// Makes known, for the target of one blocking assignment, the variables its index
    /// expressions `roots` read whose current value is one defined constant: the value every
    /// path that reaches the assignment gives them (the current value is the join of those
    /// paths). An index of such variables is then a constant, and the write is to one element.
    /// A value with an x or z bit stays unknown, so an x index keeps the rule of a computed
    /// index. Returns the variables to [`Lower::release`] after the target is placed.
    pub(super) fn index_knowns(&mut self, roots: &[&Node]) -> Vec<NodeId> {
        let added = self.make_knowns(roots);
        let (keep, drop): (Vec<NodeId>, Vec<NodeId>) = added.into_iter().partition(|s| {
            self.ctx
                .consts
                .get(s)
                .is_some_and(sc_equiv_model::ir::Bits4::is_two_valued)
        });
        self.release(&drop);
        keep
    }

    pub(super) fn release(&mut self, vars: &[NodeId]) {
        for v in vars {
            self.ctx.consts.remove(v);
            self.known_depth.remove(v);
            self.known_loop.remove(v);
        }
    }

    /// Whether a write to the known variable `sym` now is inside a guard whose stopped paths
    /// come back and read `sym`: a guard of a loop inside the one that made `sym` known (its
    /// paths meet again at that loop's exit), a guard after a `continue` of the loop that made
    /// it known (that path goes on at the step), or any guard when no loop made it known.
    fn stopped_paths_return(&self, sym: NodeId) -> bool {
        let owner = self.known_loop.get(&sym).copied();
        self.loops.iter().enumerate().any(|(k, lp)| {
            lp.guards > 0
                && match owner {
                    Some(o) if k < o => false,
                    Some(o) if k == o => lp.cont_guards > 0,
                    _ => true,
                }
        })
    }

    /// After a write to the known variable `sym`: it stays known, with the new value, when the
    /// write is in straight-line code of the loop and the new value folds to a constant; the
    /// current value is then replaced by that constant, so the cone stays one operator deep.
    pub(super) fn refresh_known(&mut self, sym: NodeId) {
        let depth = self.known_depth.get(&sym).copied().unwrap_or(0);
        let folded = if self.cdepth() <= depth
            && !self.stopped_paths_return(sym)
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

    /// Whether the loop `n` runs one more iteration on its condition `cond`.
    ///
    /// A constant decides it; x and z count as false. A condition that is a signal ends the
    /// loop on the paths where it is false: it is `if (!cond) break;` in front of the iteration
    /// (12.7.1, p. 330: "if the condition is false, the loop shall exit"), so an x condition merges
    /// the paths as the `if` rule says. The loop has a bound when the condition is true for no
    /// value of the signals it reads ([`crate::map::constant::never_true`]), which needs a known
    /// variable in it: `i <= n` with an `n` of 3 bits ends at `i = 8`. Without a known variable
    /// each iteration would ask the same question, so the condition is `EQV0123`.
    fn loop_cond(&mut self, n: &Node, cond: &Node) -> R<bool> {
        if let Some(bits) = self.ctx.const_of(cond)? {
            return Ok(truth(&bits).unwrap_or(false));
        }
        let mut reads = Vec::new();
        self.scan_reads(cond, &mut reads);
        if !reads
            .iter()
            .any(|(s, _, _)| self.ctx.consts.contains_key(s))
        {
            return Err(not_constant(cond, "the condition of the loop"));
        }
        let first = self.ctx.module.nodes.len();
        let c = self.read(cond)?;
        if self.ctx.never_true(c, first) {
            return Ok(false);
        }
        let Some(lp) = self.loops.last_mut() else {
            return Err(invariant(n, "a loop without its flags"));
        };
        lp.runtime += 1;
        if lp.runtime > RUNTIME_CAP {
            return Err(over_cap(
                n,
                "its condition reads a signal and no bound shows",
                RUNTIME_CAP,
            ));
        }
        let ends = self.ctx.emit(Op::LogNot, &[c], 1)?;
        match self.loop_state() {
            PathState::Stopped => return Ok(false),
            PathState::Live => self.leave_on(ends),
            PathState::Maybe => self.loop_guard(|l| {
                l.leave_on(ends);
                Ok(())
            })?,
        }
        Ok(true)
    }

    /// `if (ends) break;` on a path where no jump has run: both flags of the loop become `ends`.
    fn leave_on(&mut self, ends: SigId) {
        let mut st = flag_state(ends);
        st.def = vec![self.ctx.is_defined(ends)];
        if let Some(lp) = self.loops.last() {
            let (stop, brk) = (lp.stop, lp.brk);
            self.put(stop, st.clone());
            self.put(brk, st);
        }
    }

    /// Counts one iteration against the cap.
    fn tick(&mut self, at: &Node) -> R<()> {
        self.iters = self.iters.saturating_add(1);
        if self.iters > self.ctx.unroll_cap {
            return Err(over_cap(
                at,
                &format!("the block runs iteration {}", self.iters),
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
            "{what} is not a constant after elaboration: it reads a signal or a variable that \
             is not a constant of the loop"
        ),
    )
    .with_payload(crate::ast::at_payload(at)))
}

fn over_cap(at: &Node, what: &str, cap: u32) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0127,
        format!(
            "the loop at line {} unrolls past the cap of {cap} iterations for one block ({what})",
            line(at)
        ),
    )
    .with_payload(crate::ast::at_payload(at)))
}

/// `[left:right]` as two integers.
fn parse_range(s: &str) -> Option<(i64, i64)> {
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    let (l, r) = inner.split_once(':')?;
    Some((l.trim().parse().ok()?, r.trim().parse().ok()?))
}
