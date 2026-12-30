//! Combinational procedural blocks: `always_comb` and `always @*` or `always @(a or b)`, and the statement lowering
//! that the clocked, latch and loop rules reuse ([`lower_stmts`], [`lvalue`]).
//!
//! The rules follow IEEE 1800-2023 \[@ieee1800-2023\]:
//!
//! - Blocking assignments run in program order (9.2.2.2, 10.4.1): a read sees the value the
//!   variable has at that point of the block. The lowering keeps the current value of every
//!   variable the block writes ([`SymState`]) and binds it as the signal of the variable while it
//!   maps an expression.
//! - A partial write (a bit or part select, a member of a packed struct) replaces those bits of
//!   the current value (11.5.1). A write whose index is not a constant places the value at every
//!   position the index can select: the element at position `k` becomes `index == k ? value :
//!   old`. An index with an x bit has an x condition for every position it can select, so the old
//!   and the new value merge there (Table 11-20); an index outside the vector selects nothing and
//!   writes nothing.
//! - `if` is a `Mux{form: If}`; a condition wider than one bit is true if any bit is 1 (12.4).
//!   An x condition merges both branches (the merge rule of the model).
//! - `case`, `casez`, `casex` and `case inside` are one `Op::Select` per assigned variable (12.5,
//!   12.5.1, 1364.1-2002 B.8 and B.9): the first item whose label matches wins; an x selector bit
//!   merges every item it can match and the default. `casez` takes a z bit of a constant label as
//!   a wildcard, `casex` and `inside` an x or z bit; the wildcards are constant per-label masks
//!   and the selector side is never a wildcard. A constant range of `inside` is the cubes that
//!   cover it (at most `2 * width`).
//! - `unique`, `unique0` and `priority` without `default` or `else` make the construct a full
//!   case: when no item matches, every variable the construct assigns is x on the assigned
//!   bits. For `unique` and `unique0`, with or without `default` or `else`, two or more matching
//!   items give the same x; the `default` or `else` covers only the case of no match, and
//!   `priority` takes the first match. These are named rules (see the semantics page), a
//!   deviation from 12.4.2 and 12.5.3, which report a violation and let the simulation go on.
//!   The x is the same for a two-state variable (the don't care of the semantics page), and so
//!   is the merge of an `if` or `case` whose selector may be x: a bit the branches differ in is
//!   x and the bits they agree on keep their value. A write through an index that may be x
//!   merges the elements it can name, and the statements after a `return` in an `if` that may
//!   be x merge the values of the paths.
//! - In a subroutine, a `case` whose selector or label may be x takes the statements that follow
//!   it in its list into each arm that can go on (`Lower::case_with`), and a block that holds a
//!   `return` is opened in place for that: `return` in the items of nested cases keeps the value
//!   of every path (13.4.1, 12.5), also with a two-state result.
//! - A `case` without `default` whose constant items cover every two-state value of the selector
//!   is a full case: it infers no latch. The cover is decided by splitting the selector bits
//!   with a budget of 65536 steps; past it the case counts as not covered.
//! - A plain `case` on a constant selector with constant labels runs the matching item only.
//! - A constant `if` condition folds before the branches are lowered, so a dead branch is never
//!   read and cannot make a loop or a latch.
//! - A bit that is written on some path of a combinational block and assigned on every path
//!   infers no latch; the others are `EQV0122` if anything reads the variable and are dropped
//!   with the note `EQV0192` if nothing does (`BodyMap::settle_latches`). A bit read before the
//!   block has assigned it, and assigned later, makes its value depend on its own previous value: `EQV0147`. An automatic variable starts
//!   fresh (`Lower::declaration`), and in a clocked block the bit reads the register.
//! - Definedness (see `ExprCtx::mark_defined`): a bit of a variable is defined only if every
//!   path assigns a defined value and every selector on the way is defined. The lowering keeps a
//!   mask for it and marks the signal of the variable only when the mask is full.
//!
//! Costs, for a block of `n` statements writing variables of `w` bits: a statement costs its
//! expressions; a write costs `O(w)` (one concatenation); each `if` or `case` costs, for each
//! variable one of its branches changes, `O(w + labels)` (the masks are vectors of `w` bits);
//! the branches are rolled back from a log of the variables they changed, so an `if` costs
//! nothing for the variables it leaves alone. A write through an index costs one `==` and one
//! mux per position, `O(vector bits)`, and the overlapping positions of an indexed part select
//! rebuild the vector once each: `O(positions * w)`. The overlap test of the constant items of a
//! `unique case` hashes the plain labels and compares each wildcard label with the earlier ones:
//! `O(items log items + wildcard items * items)`. The recursion depth is the nesting of the
//! statements, at most 256 levels (`EQV0152` beyond).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{Bit4, Bits4, Op, SelectForm, SigId};
use sc_equiv_model::rules::Rules;

use crate::ast::{Ast, Node, NodeId, Value};
use crate::codes::{
    EQV0101, EQV0104, EQV0122, EQV0124, EQV0139, EQV0147, EQV0152, EQV0156, EQV0164, EQV0182,
};
use crate::map::constant::truth;
use crate::map::expr::{DynLv, ExprCtx, LvPart, WiredBit, constant_pattern, list_of, map_expr};
use crate::map::hier::BodyMap;
use crate::map::{init, proc_ff, stream};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("SymbolKind", "a procedural block: always_comb and always @* are mapped here"; "ProceduralBlock");
    Supported("SymbolKind", "the scope of a block of a procedural block: its variables are signals of the body"; "StatementBlock");
    Supported("StatementKind", "no statement"; "Empty");
    Supported("StatementKind", "a list of statements"; "List");
    Supported("StatementKind", "a sequential begin-end block"; "Block");
    Supported("StatementKind", "an assignment, blocking in a combinational block"; "ExpressionStatement");
    Supported("StatementKind", "a declaration inside a block; the variable is a signal of the body"; "VariableDeclaration");
    Supported("StatementKind", "if, else if, else, with unique, unique0 and priority, 12.4"; "Conditional");
    Supported("StatementKind", "case, casez, casex and case inside, 12.5"; "Case");
    Supported("StatementKind", "the implicit event control of an always block, `@*`, 9.4.2.2, or a list of signals without an edge"; "Timed");
    Supported("TimingControlKind", "`@*`: the block is combinational"; "ImplicitEvent");
    Supported("StatementBlockKind", "a sequential block"; "Sequential");
    Supported("CaseStatementCondition", "case: x and z in a constant label are not wildcards"; "Normal");
    Supported("CaseStatementCondition", "casex: x and z in a constant label are wildcards"; "WildcardXOrZ");
    Supported("CaseStatementCondition", "casez: z in a constant label is a wildcard"; "WildcardJustZ");
    Supported("CaseStatementCondition", "case inside: x and z in a constant item are wildcards, ranges are cubes"; "Inside");
    Supported("UniquePriorityCheck", "no keyword"; "None");
    Supported("UniquePriorityCheck", "unique: two matches give x, no match gives x without default"; "Unique");
    Supported("UniquePriorityCheck", "unique0: two matches give x, no match gives x without default"; "Unique0");
    Supported("UniquePriorityCheck", "priority: no match gives x without default"; "Priority");
    Supported("ExpressionKind", "a range of a case inside item with constant bounds"; "ValueRange");
    Supported("ValueRangeKind", "[low:high]"; "Simple");
};

type R<T> = Result<T, Vec<Diagnostic>>;

/// The statements the `case` constructs of one body may lower again, once more in each arm that
/// goes on (see [`Lower::case_with`]).
const DUP_BUDGET: usize = 1 << 12;

/// The deepest nesting of statements the lowering follows.
pub const MAX_STMT_DEPTH: u32 = 256;

/// The steps the cover test of a `case` without `default` takes before it gives up.
const COVER_BUDGET: usize = 1 << 16;

/// Whether the seeded fault of [`covers`] is on.
#[cfg(feature = "mutation-controls")]
fn cover_ignores_extension(rules: Rules) -> bool {
    rules.mutation() == Some(sc_equiv_model::rules::Mutation::CoverIgnoresExtension)
}

#[cfg(not(feature = "mutation-controls"))]
fn cover_ignores_extension(_rules: Rules) -> bool {
    false
}

/// Whether the arguments of the call `n` are no reads: a function of the type of its argument.
#[cfg(feature = "mutation-controls")]
fn is_unread(rules: Rules, n: &Node) -> bool {
    rules.mutation() != Some(sc_equiv_model::rules::Mutation::TypeQueryReadsValue)
        && crate::map::expr::is_type_query(n)
}

#[cfg(not(feature = "mutation-controls"))]
fn is_unread(_rules: Rules, n: &Node) -> bool {
    crate::map::expr::is_type_query(n)
}

/// Whether the seeded fault of [`Lower::call_stmt`] is on.
#[cfg(feature = "mutation-controls")]
fn call_drops_writes(rules: Rules) -> bool {
    rules.mutation() == Some(sc_equiv_model::rules::Mutation::CallDropsWrites)
}

#[cfg(not(feature = "mutation-controls"))]
fn call_drops_writes(_rules: Rules) -> bool {
    false
}

/// Whether the constant labels cover every value of the selector `sel`. The selector is extended to the
/// size of the longest item (12.5, 11.6.1), so its upper bits are 0 or copies of its sign: a bit
/// that is wired to a constant has one value, and bits that are wired to one bit have the same.
fn covers(ctx: &ExprCtx<'_>, sel: SigId, labels: &[(Label, usize)]) -> bool {
    let bits = ctx.wired_bits(sel);
    // The bits the selector really has, by their place among them.
    let mut free: BTreeMap<WiredBit, usize> = BTreeMap::new();
    for b in bits.iter().filter(|b| matches!(b, WiredBit::Of(..))) {
        let next = free.len();
        free.entry(*b).or_insert(next);
    }
    // For each label the values it tests; a label that no value of the selector matches is left out.
    let cube = |l: &Label| -> Option<Vec<Option<bool>>> {
        let mut out = vec![None; free.len()];
        for (i, k) in l.konst.as_ref()?.iter().enumerate() {
            if l.wild.get(i) == Some(&true) {
                continue;
            }
            // An x or z bit that is no wildcard matches nothing definite.
            let want = match k {
                Bit4::Zero => false,
                Bit4::One => true,
                Bit4::X | Bit4::Z => return None,
            };
            match bits.get(i)? {
                WiredBit::Const(b) => {
                    if b != k && !cover_ignores_extension(ctx.rules) {
                        return None;
                    }
                }
                of @ WiredBit::Of(..) => {
                    let slot = out.get_mut(*free.get(of)?)?;
                    if slot.is_some_and(|v| v != want) {
                        return None;
                    }
                    *slot = Some(want);
                }
            }
        }
        Some(out)
    };
    let cubes: Vec<Vec<Option<bool>>> = labels.iter().filter_map(|(l, _)| cube(l)).collect();
    // Labels that together match fewer values than the selector has are told apart first, in one
    // pass: 2^-(the bits a label tests) is its share of the values.
    let share: f64 = cubes
        .iter()
        .map(|c| 0.5f64.powi(i32::try_from(c.iter().flatten().count()).unwrap_or(i32::MAX)))
        .sum();
    if share < 1.0 - 1e-9 {
        return false;
    }
    let mut budget = COVER_BUDGET;
    let mut stack = vec![((0..cubes.len()).collect::<Vec<usize>>(), 0usize)];
    while let Some((idx, bit)) = stack.pop() {
        if budget == 0 || idx.is_empty() {
            return false;
        }
        budget -= 1;
        let Some(b) = (bit..free.len()).find(|b| idx.iter().any(|&i| cubes[i][*b].is_some()))
        else {
            continue;
        };
        for v in [false, true] {
            let may = |i: &usize| cubes[*i][b].is_none_or(|c| c == v);
            stack.push((idx.iter().copied().filter(may).collect(), b + 1));
        }
    }
    true
}

/// The widest selector the cubes of a constant range of `case inside` are built for.
const MAX_RANGE_WIDTH: u32 = 120;

pub(super) fn one(d: Diagnostic) -> Vec<Diagnostic> {
    vec![d]
}

pub(super) fn unsupported(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0101,
        format!(
            "slang construct `{}::{}` is not supported by the equivalence RTL mapping: {why}",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

pub(super) fn malformed(n: &Node, key: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0104,
        format!(
            "node `{}::{}` lacks the member `{key}` in the form the serializer writes",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

pub(super) fn invariant(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0139,
        format!("node `{}::{}`: {why}", n.context, n.kind),
    ))
}

pub(super) fn child<'a>(ast: &'a Ast, n: &Node, key: &str) -> R<&'a Node> {
    ast.child(n, key)
        .map_err(one)?
        .ok_or_else(|| malformed(n, key))
}

pub(super) fn text<'n>(n: &'n Node, key: &str) -> R<&'n str> {
    match n.get(key) {
        Some(Value::Str(s)) => Ok(s),
        _ => Err(malformed(n, key)),
    }
}

// ---- the public surface -------------------------------------------------------------------

/// Which assignment operator a lowering accepts, and so when a read sees a new value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assign {
    /// Blocking assignments (`=`): a later read in the block sees the new value (10.4.1).
    Blocking,
    /// Nonblocking assignments (`<=`): every read sees the value before the block (10.4.2).
    NonBlocking,
    /// Both kinds in one block (temporaries and loop variables beside nonblocking assignments, in
    /// a clocked or a combinational block): a variable written by a blocking assignment is read at its current value
    /// (10.4.1), every other read sees the value before the block (10.4.2).
    Mixed,
}

/// What an assignment writes.
#[derive(Clone, Debug)]
pub enum Target {
    /// Constant parts of variables, most significant first.
    Static(Vec<LvPart>),
    /// An element or indexed part chosen by a run-time index.
    Dynamic(DynLv),
    /// The operands of a concatenation of which a run-time index places at least one, most
    /// significant first: each is a `Static` or a `Dynamic` target and takes its bits of the value.
    Concat(Vec<Target>),
    /// A target whose value goes through the wiring first (`Target::wired`): a streaming
    /// concatenation, or a concatenation with a two-state part.
    Wired(Box<Target>, stream::Wiring),
}

impl Target {
    /// The target and the value to store in it, for the value `value` of the right side `right`:
    /// a streaming concatenation becomes its parts and the rewired value.
    ///
    /// # Errors
    ///
    /// The errors of [`stream::Wiring::apply`].
    fn wired(self, ctx: &mut ExprCtx<'_>, right: &Node, value: SigId) -> R<(Target, SigId)> {
        match self {
            Target::Wired(target, w) => Ok((*target, w.apply(ctx, right, value)?)),
            other => Ok((other, value)),
        }
    }

    /// The variables the target writes.
    fn symbols(&self) -> Vec<NodeId> {
        match self {
            Target::Static(parts) => parts.iter().map(|p| p.symbol).collect(),
            Target::Dynamic(d) => vec![d.symbol],
            Target::Concat(targets) => targets.iter().flat_map(Target::symbols).collect(),
            Target::Wired(target, _) => target.symbols(),
        }
    }

    /// The bits of the value it takes.
    fn width(&self) -> u64 {
        match self {
            Target::Static(parts) => parts.iter().map(|p| u64::from(p.width)).sum(),
            Target::Dynamic(d) => u64::from(d.width),
            Target::Concat(targets) => targets.iter().map(Target::width).sum(),
            Target::Wired(target, _) => target.width(),
        }
    }

    /// The bit ranges it can write, each with its variable.
    fn ranges(&self) -> Vec<(NodeId, u32, u32)> {
        match self {
            Target::Static(parts) => parts
                .iter()
                .map(|p| (p.symbol, p.lo, p.lo + p.width))
                .collect(),
            Target::Dynamic(d) => d
                .placements
                .iter()
                .map(|p| (d.symbol, p.dest, p.dest + p.width))
                .collect(),
            Target::Concat(targets) => targets.iter().flat_map(Target::ranges).collect(),
            Target::Wired(target, _) => target.ranges(),
        }
    }
}

/// Whether two of `targets` can write the same bit. Cost: `O(n log n)` for `n` ranges.
fn can_meet(targets: &[Target]) -> bool {
    let mut all: Vec<(NodeId, u32, u32, usize)> = targets
        .iter()
        .enumerate()
        .flat_map(|(i, t)| {
            t.ranges()
                .into_iter()
                .map(move |(s, lo, hi)| (s, lo, hi, i))
        })
        .collect();
    all.sort_unstable();
    // The furthest end so far, and the furthest one of any other target than its own.
    let mut top: Option<(NodeId, u32, usize)> = None;
    let mut second = 0;
    for (sym, lo, hi, i) in all {
        let Some((s, end, of)) = top.filter(|t| t.0 == sym) else {
            top = Some((sym, hi, i));
            second = 0;
            continue;
        };
        let other = if of == i { second } else { end };
        if lo < other {
            return true;
        }
        if of == i {
            top = Some((s, end.max(hi), i));
        } else if hi > end {
            (top, second) = (Some((s, hi, i)), end);
        } else {
            second = second.max(hi);
        }
    }
    false
}

/// The operands of the concatenation `e` as targets, most significant first, nested
/// concatenations flattened.
fn concat_targets(ctx: &mut ExprCtx<'_>, e: &Node, out: &mut Vec<Target>) -> R<()> {
    for op in list_of(ctx.ast, e, "operands")? {
        if op.kind == "Concatenation" {
            concat_targets(ctx, op, out)?;
        } else if let Some(d) = ctx.dynamic_lvalue(op)? {
            out.push(Target::Dynamic(d));
        } else {
            out.push(Target::Static(ctx.lvalue_parts(op)?));
        }
    }
    Ok(())
}

/// The target of the lvalue `e`: constant parts, an element or indexed part with a run-time
/// index, a concatenation of those, or a streaming concatenation (`stream::assigned_parts`).
///
/// # Errors
///
/// `EQV0101` for any other form and for a concatenation of which a computed operand can name the
/// same bits as another one, `EQV0113` for a name outside the body.
pub fn lvalue(ctx: &mut ExprCtx<'_>, e: &Node) -> R<Target> {
    if e.kind == "Streaming"
        && let (parts, Some(wiring)) = stream::assigned_parts(ctx, e)?
    {
        return Ok(Target::Wired(Box::new(Target::Static(parts)), wiring));
    }
    if e.kind == "Concatenation" {
        let mut targets = Vec::new();
        concat_targets(ctx, e, &mut targets)?;
        let target = if targets.iter().any(|t| matches!(t, Target::Dynamic(_))) {
            if can_meet(&targets) {
                return Err(unsupported(
                    e,
                    "a concatenation of which two operands can name the same bits, so the order \
                     of the writes decides",
                ));
            }
            Target::Concat(targets)
        } else {
            Target::Static(ctx.lvalue_parts(e)?)
        };
        return Ok(match stream::two_state_wiring(ctx, e)? {
            Some(wiring) => Target::Wired(Box::new(target), wiring),
            None => target,
        });
    }
    if let Some(d) = ctx.dynamic_lvalue(e)? {
        return Ok(Target::Dynamic(d));
    }
    Ok(Target::Static(ctx.lvalue_parts(e)?))
}

/// The state of one variable after some statements: its current value, and for each bit
/// whether a path writes it, every path assigns it, and the assigned value is provably defined.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymState {
    /// The current value, as wide as the variable. Bits no path has assigned are x.
    pub cur: SigId,
    /// Bits some path writes.
    pub written: Vec<bool>,
    /// Bits every path assigns.
    pub assigned: Vec<bool>,
    /// Bits every path assigns with a value that is provably free of x.
    pub def: Vec<bool>,
}

impl SymState {
    /// The first bit that is written on some path and assigned on none or not on all: the bit
    /// of an inferred latch.
    #[must_use]
    pub fn first_latch_bit(&self) -> Option<usize> {
        (0..self.written.len()).find(|b| self.written[*b] && !self.assigned[*b])
    }
}

/// The result of lowering statements: the final state of every variable they write, by the
/// node of the variable.
#[derive(Clone, Debug, Default)]
pub struct Lowered {
    /// The states.
    pub syms: BTreeMap<NodeId, SymState>,
    /// The signals that carry the value of a `unique` or `priority` construct on the path that
    /// matches no item (the violation of 12.4.2 and 12.5.3), with the bits that value takes. A
    /// reader that wants the constant a construct leaves in a variable treats those bits as
    /// don't-care.
    pub violation: BTreeMap<SigId, Vec<bool>>,
    /// The reads of bits that no path had assigned yet: variable, lowest bit, bits (0: all). For the
    /// body of a subroutine, those of its static variables and of the variables of the caller.
    pub early: Vec<(NodeId, u32, u32)>,
    /// The variables that a blocking assignment writes.
    pub blocking: BTreeSet<NodeId>,
}

/// Lowers the statements `stmts` in order: blocking (`mode` [`Assign::Blocking`]) or nonblocking
/// assignments, `if`, `case` and blocks, with the rules of the module documentation. The result
/// is the state of each variable written; the caller drives the written bits and decides what a
/// bit written on some paths only means (a latch for a combinational block).
///
/// The reads of an expression see the current value of a variable for blocking assignments, and
/// the value of the symbol (`ctx.symbols`) for nonblocking ones. `ctx.symbols` is as it was on
/// entry when the call returns.
///
/// # Errors
///
/// `EQV0101` for a statement or an lvalue the rules do not read, `EQV0147` for a read before
/// the assignment, `EQV0152` for statements nested deeper than 256 levels, and the errors of
/// the expression rules.
pub fn lower_stmts(ctx: &mut ExprCtx<'_>, stmts: &[&Node], mode: Assign) -> R<Lowered> {
    lower_with(ctx, stmts, mode, false)
}

/// As [`lower_stmts`] for the statements of a combinational block with nonblocking assignments,
/// alone or among blocking ones. A nonblocking assignment takes effect after the block (10.4.2),
/// so a read of a variable it writes sees the value of the evaluation before, as does a read in
/// front of the blocking assignments of a variable: both are `EQV0147`. In any other block the
/// variables settle at the values the block computes, as with blocking assignments.
fn lower_stmts_mixed(ctx: &mut ExprCtx<'_>, stmts: &[&Node]) -> R<Lowered> {
    let mut l = lower_state(ctx, Assign::Mixed, false);
    l.settles = true;
    for s in stmts {
        l.stmt(s)?;
    }
    l.finish()
}

/// As [`lower_stmts`], but a variable no path assigns keeps the value of its own signal instead
/// of x: the lowering of a clocked block, where a register holds. The state still records the
/// bits a path assigns, so `assigned` is false for the held bits.
///
/// # Errors
///
/// As [`lower_stmts`].
pub fn lower_stmts_held(ctx: &mut ExprCtx<'_>, stmts: &[&Node], mode: Assign) -> R<Lowered> {
    lower_with(ctx, stmts, mode, true)
}

/// As [`lower_stmts_held`], but the bits of `sym` that no path assigns keep the value `base`, as if
/// the statements ran after others that left `base` in it. A read of `sym` in the statements still
/// sees the value before the block, so all writes of `sym` have to be nonblocking (10.4.2).
///
/// # Errors
///
/// As [`lower_stmts`], and `EQV0139` when a blocking assignment writes `sym`.
pub(super) fn lower_stmts_after(
    ctx: &mut ExprCtx<'_>,
    stmts: &[&Node],
    mode: Assign,
    sym: NodeId,
    base: SigId,
) -> R<Lowered> {
    let mut l = lower_state(ctx, mode, true);
    l.base = Some((sym, base));
    for s in stmts {
        l.stmt(s)?;
    }
    let lowered = l.finish()?;
    if lowered.blocking.contains(&sym) {
        return Err(one(Diagnostic::new(
            EQV0139,
            "a blocking assignment writes a variable that the block takes over",
        )));
    }
    Ok(lowered)
}

fn lower_with(ctx: &mut ExprCtx<'_>, stmts: &[&Node], mode: Assign, hold: bool) -> R<Lowered> {
    let mut l = lower_state(ctx, mode, hold);
    for s in stmts {
        l.stmt(s)?;
    }
    l.finish()
}

/// The state of a lowering before its first statement.
fn lower_state<'c, 'a>(ctx: &'c mut ExprCtx<'a>, mode: Assign, hold: bool) -> Lower<'c, 'a> {
    Lower {
        ctx,
        mode,
        hold,
        base: None,
        blocking: BTreeSet::new(),
        nonblocking: BTreeSet::new(),
        env: BTreeMap::new(),
        frames: Vec::new(),
        early: Vec::new(),
        depth: 0,
        four: BTreeMap::new(),
        jump: None,
        iters: 0,
        loop_frames: None,
        known_depth: BTreeMap::new(),
        loops: Vec::new(),
        known_loop: BTreeMap::new(),
        violation: BTreeMap::new(),
        sub: None,
        pend: Vec::new(),
        open_conts: 0,
        last_returned: false,
        no_fold: BTreeSet::new(),
        dup_left: DUP_BUDGET,
        settles: false,
    }
}

/// Lowers the body of a subroutine for one call (see [`crate::map::subprog`]): blocking
/// statements on state of its own. `key` is the node of the subroutine; it names the state of
/// the flag that says a `return` has run on the path. `ret_var` is the result variable of a
/// function with a value. `inputs` are the arguments that start with a value: variable, value,
/// and the value when it is a constant. `outer` are the variables of the caller that the body may
/// write, with their state at the call. The variables of the subroutine must have signals in
/// `ctx.symbols`.
///
/// # Errors
///
/// As [`lower_stmts`], and `EQV0124` for a statement that waits for time or an event.
pub(super) fn lower_body(
    ctx: &mut ExprCtx<'_>,
    body: &Node,
    key: NodeId,
    ret_var: Option<NodeId>,
    inputs: &[(NodeId, SigId, Option<Bits4>)],
    statics: &BTreeSet<NodeId>,
    outer: &BTreeMap<NodeId, SymState>,
) -> R<Lowered> {
    let zero = ctx.constant(Bits4::repeat(Bit4::Zero, 1))?;
    let one_sig = ctx.constant(Bits4::repeat(Bit4::One, 1))?;
    let mut l = Lower {
        ctx,
        mode: Assign::Blocking,
        hold: false,
        base: None,
        blocking: BTreeSet::new(),
        nonblocking: BTreeSet::new(),
        env: BTreeMap::new(),
        frames: Vec::new(),
        early: Vec::new(),
        depth: 0,
        four: BTreeMap::new(),
        jump: None,
        iters: 0,
        loop_frames: None,
        known_depth: BTreeMap::new(),
        loops: Vec::new(),
        known_loop: BTreeMap::new(),
        violation: BTreeMap::new(),
        pend: Vec::new(),
        open_conts: 0,
        last_returned: false,
        no_fold: BTreeSet::new(),
        dup_left: DUP_BUDGET,
        settles: false,
        sub: Some(SubState {
            key,
            ret_var,
            zero,
            one: one_sig,
            memo: None,
            ret_defined: true,
        }),
    };
    // The flag "a return has run": a one-bit state that may be x when a condition is.
    l.four.insert(key, true);
    l.env.insert(
        key,
        SymState {
            cur: zero,
            written: vec![true],
            assigned: vec![true],
            def: vec![true],
        },
    );
    l.env.extend(outer.iter().map(|(id, st)| (*id, st.clone())));
    for (id, sig, konst) in inputs {
        l.write_bits(*id, 0, *sig)?;
        if let Some(k) = konst {
            l.ctx.consts.insert(*id, k.clone());
            l.known_depth.insert(*id, 0);
        }
    }
    l.stmt(body)?;
    l.resolve_pending(0)?;
    // A read of a static variable before its write is state, not a read before the write of
    // this call, and a variable of the caller can be written after the call: the caller reports
    // both.
    let (reported, rest): (Vec<_>, Vec<_>) =
        { l.early.drain(..) }.partition(|(s, _, _)| statics.contains(s) || outer.contains_key(s));
    l.early = rest;
    let mut lowered = l.finish()?;
    lowered.early = reported;
    Ok(lowered)
}

/// Whether the `always` block `block` is combinational by its event control: `@*`, or a list
/// of signals with no edge (`@(a or b)`, `@(a, b)`). "The event list does not affect the
/// synthesized netlist" (IEEE 1364.1-2002 clause 5.1, p. 6), so such a block is combinational
/// logic of the values it reads; the warning `EQV0164` names a signal the body reads and the list
/// leaves out.
#[must_use]
pub fn is_star_block(ast: &Ast, block: &Node) -> bool {
    if !matches!(block.get("procedureKind"), Some(Value::Str(k)) if k == "Always") {
        return false;
    }
    let Ok(Some(body)) = ast.child(block, "body") else {
        return false;
    };
    if body.kind != "Timed" {
        return false;
    }
    let Ok(Some(timing)) = ast.child(body, "timing") else {
        return false;
    };
    match timing.kind.as_str() {
        "ImplicitEvent" => true,
        "SignalEvent" => is_level_event(timing),
        "EventList" => {
            let Some(Value::List(items)) = timing.get("events") else {
                return false;
            };
            !items.is_empty()
                && items.iter().all(|it| {
                    matches!(it, Value::Node(id)
                        if matches!(ast.node(*id), Ok(e) if e.kind == "SignalEvent" && is_level_event(e)))
                })
        }
        _ => false,
    }
}

/// A signal event without an edge and without an `iff` guard. (A named `event` variable is
/// refused at its declaration, `EQV0101`, so no block waits for one.)
fn is_level_event(e: &Node) -> bool {
    matches!(e.get("edge"), Some(Value::Str(k)) if k == "None")
        && matches!(e.get("iffCondition"), None | Some(Value::Null))
}

/// What the subtree of a block names: the signals (variables and nets, also through a
/// hierarchical name) it reads, those it assigns, and the symbols it declares itself (locals and
/// loop variables). A target is not a read, its indices are. The body of a called function is
/// walked once, as a part of the block; a type query (`$bits(b)`) reads no value. Cost: one
/// pass over the subtree and the called bodies.
#[derive(Default)]
struct Names {
    reads: BTreeSet<NodeId>,
    assigned: BTreeSet<NodeId>,
    declared: BTreeSet<NodeId>,
}

fn named_signals<'a>(ast: &'a Ast, root: &'a Node) -> Names {
    fn push<'a>(ast: &'a Ast, stack: &mut Vec<(&'a Node, bool)>, v: &Value, target: bool) {
        if let Value::Node(id) = v
            && let Ok(c) = ast.node(*id)
        {
            stack.push((c, target));
        }
    }
    let mut names = Names::default();
    let mut bodies: BTreeSet<NodeId> = BTreeSet::new();
    // A node, and whether it is the target of an assignment (only its indices are reads).
    let mut stack: Vec<(&Node, bool)> = vec![(root, false)];
    while let Some((n, target)) = stack.pop() {
        match n.kind.as_str() {
            "NamedValue" | "HierarchicalValue" => {
                if let Some(Value::Link(l)) = n.get("symbol")
                    && let Ok(t) = ast.target(l)
                    && ast
                        .node(t)
                        .is_ok_and(|s| matches!(s.kind.as_str(), "Variable" | "Net"))
                {
                    if target {
                        names.assigned.insert(t);
                    } else {
                        names.reads.insert(t);
                    }
                }
                continue;
            }
            "VariableDeclaration" => {
                if let Some(Value::Link(l)) = n.get("symbol")
                    && let Ok(t) = ast.target(l)
                {
                    names.declared.insert(t);
                }
            }
            "Assignment" => {
                // A compound assignment (`+=`) reads its target as well.
                let compound = matches!(n.get("op"), Some(Value::Str(_)));
                if let Some(v) = n.get("left") {
                    push(ast, &mut stack, v, !compound);
                }
                if let Some(v) = n.get("right") {
                    push(ast, &mut stack, v, false);
                }
                continue;
            }
            "ElementSelect" | "RangeSelect" | "MemberAccess" if target => {
                for (k, v) in &n.fields {
                    push(ast, &mut stack, v, k == "value");
                }
                continue;
            }
            "Concatenation" | "Streaming" if target => {
                for v in stream::target_operands(n) {
                    push(ast, &mut stack, v, true);
                }
                continue;
            }
            "Call" if crate::map::expr::is_type_query(n) => continue,
            "Call" => match n.get("subroutine") {
                Some(Value::Str(name)) if name == "$clog2" => continue,
                Some(Value::Link(l)) => {
                    if let Ok(id) = ast.target(l)
                        && bodies.insert(id)
                        && let Ok(sub) = ast.node(id)
                        && let Ok(Some(body)) = ast.child(sub, "body")
                    {
                        stack.push((body, false));
                    }
                }
                _ => {}
            },
            _ => {}
        }
        let mut values: Vec<&Value> = n
            .fields
            .iter()
            .filter(|(k, _)| k != "type")
            .map(|(_, v)| v)
            .collect();
        while let Some(v) = values.pop() {
            match v {
                Value::Node(_) => push(ast, &mut stack, v, false),
                Value::List(items) => values.extend(items.iter()),
                Value::Obj(items) => values.extend(items.iter().map(|(_, i)| i)),
                _ => {}
            }
        }
    }
    names
}

/// The warning `EQV0164` for a level-sensitive event list that leaves out a signal the body reads
/// (IEEE 1364.1-2002 5.1, p. 6; annex B.4, p. 95). A signal the block assigns, or declares, does
/// not have to be named (5.1): a combinational block assigns it before it reads it (`EQV0147`).
/// The block is combinational logic of what it reads either way. Cost: two passes over the
/// block.
fn note_incomplete_list(bm: &mut BodyMap<'_>, block: &Node) -> R<()> {
    let ast = bm.ctx.ast;
    let body = child(ast, block, "body")?;
    let timing = child(ast, body, "timing")?;
    if timing.kind == "ImplicitEvent" {
        return Ok(());
    }
    let stmt = child(ast, body, "stmt")?;
    let listed = named_signals(ast, timing).reads;
    let names = named_signals(ast, stmt);
    let mut missing: Vec<String> = Vec::new();
    for id in &names.reads {
        if listed.contains(id) || names.declared.contains(id) || names.assigned.contains(id) {
            continue;
        }
        missing.push(ast.node(*id).map_err(one)?.name.clone());
    }
    missing.sort();
    missing.dedup();
    if missing.is_empty() {
        return Ok(());
    }
    let names: Vec<String> = missing.iter().map(|m| format!("`{m}`")).collect();
    bm.ctx.notes.push(Diagnostic::new(
        EQV0164,
        format!(
            "the event list of the combinational block at {} does not name {}, which the body \
             reads; the block is mapped as logic of the values it reads",
            crate::ast::place(&ast.files, block),
            names.join(", ")
        ),
    ));
    Ok(())
}

/// Maps an `always_comb` block, or an `always @*` block, into `bm`: every bit the block writes
/// is driven by the value the block leaves in it.
///
/// # Errors
///
/// `EQV0112` for a bit with another driver, and the errors of [`lower_stmts`]. A bit that some
/// path leaves unassigned is decided after the body is mapped: `EQV0122` if read, else dropped
/// (`EQV0192`). An `always_latch` block, and an `always @*` block of the clock gate latch form, are mapped by [`proc_ff::map_latch`].
pub fn map_block(bm: &mut BodyMap<'_>, block: &Node) -> R<()> {
    let ast = bm.ctx.ast;
    if is_star_block(ast, block) {
        note_incomplete_list(bm, block)?;
    }
    if matches!(block.get("procedureKind"), Some(Value::Str(k)) if k == "AlwaysLatch")
        || (is_star_block(ast, block) && proc_ff::is_gate_latch(ast, block))
    {
        return proc_ff::map_latch(bm, block);
    }
    let mut body = child(ast, block, "body")?;
    if body.kind == "Timed" {
        if !is_star_block(ast, block) {
            return Err(unsupported(body, "an event control with an edge"));
        }
        body = child(ast, body, "stmt")?;
    }
    let lowered = if proc_ff::assign_mode(ast, body) == Assign::Blocking
        || !proc_ff::has_nonblocking(ast, body)
    {
        lower_stmts(&mut bm.ctx, &[body], Assign::Blocking)
    } else {
        lower_stmts_mixed(&mut bm.ctx, &[body])
    }
    .map_err(|d| crate::ast::place_unplaced(block, d))?;
    // A variable some path leaves unassigned is a latch if anything reads it. Whether anything
    // does is known once the whole body is mapped, so the decision waits ([`BodyMap::settle_latches`])
    // and the variable is not driven.
    let mut latches = BTreeSet::new();
    for (sym, st) in &lowered.syms {
        if let Some(bit) = st.first_latch_bit() {
            let node = ast.node(*sym).map_err(one)?;
            let name = node.name.clone();
            bm.defer_latch(
                *sym,
                Diagnostic::new(
                    EQV0122,
                    format!(
                        "the combinational block assigns bit {bit} of `{name}` on some paths \
                         only, which infers a latch"
                    ),
                )
                .with_payload(crate::ast::at_payload(block)),
                crate::ast::place(&ast.files, node),
                crate::ast::place(&ast.files, block),
            );
            latches.insert(*sym);
        }
    }
    for (sym, st) in &lowered.syms {
        if latches.contains(sym) {
            continue;
        }
        for (lo, len) in runs(&st.written) {
            let width = len;
            let full = u32::try_from(st.written.len()).unwrap_or(u32::MAX);
            let piece = if lo == 0 && width == full {
                st.cur
            } else {
                bm.ctx.emit(Op::Slice { lo, width }, &[st.cur], width)?
            };
            let (a, b) = (lo as usize, (lo + len) as usize);
            if st.def[a..b].iter().all(|d| *d) {
                bm.ctx.mark_defined(piece);
            }
            bm.drive(*sym, lo, width, piece)?;
        }
    }
    Ok(())
}

// ---- masks --------------------------------------------------------------------------------

/// The runs of true bits of `mask` as `(lowest bit, length)`.
fn runs(mask: &[bool]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, b) in mask.iter().enumerate() {
        match (b, start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                out.push((as_u32(s), as_u32(i - s)));
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((as_u32(s), as_u32(mask.len() - s)));
    }
    out
}

fn as_u32(x: usize) -> u32 {
    u32::try_from(x).unwrap_or(u32::MAX)
}

pub(super) fn all_set(m: &[bool]) -> bool {
    m.iter().all(|b| *b)
}

fn zip_with(a: &[bool], b: &[bool], f: impl Fn(bool, bool) -> bool) -> Vec<bool> {
    a.iter().zip(b).map(|(x, y)| f(*x, *y)).collect()
}

// ---- seeded fault -------------------------------------------------------------------------

#[cfg(feature = "mutation-controls")]
fn violation_keeps_old(rules: Rules) -> bool {
    rules.mutation() == Some(sc_equiv_model::rules::Mutation::UniqueViolationKeepsOld)
}

#[cfg(feature = "mutation-controls")]
fn defined_by_type(rules: Rules, two_state: bool) -> bool {
    two_state && rules.mutation() == Some(sc_equiv_model::rules::Mutation::TwoStateDefinedByType)
}

#[cfg(not(feature = "mutation-controls"))]
fn defined_by_type(_rules: Rules, _two_state: bool) -> bool {
    false
}

/// The seeded fault `CarryReadsType`: a selector of a two-state type never counts as maybe x.
#[cfg(feature = "mutation-controls")]
fn carry_reads_type(rules: Rules, four_state: bool) -> bool {
    !four_state && rules.mutation() == Some(sc_equiv_model::rules::Mutation::CarryReadsType)
}

#[cfg(not(feature = "mutation-controls"))]
fn carry_reads_type(_rules: Rules, _four_state: bool) -> bool {
    false
}

#[cfg(feature = "mutation-controls")]
fn violation_reads_zero(rules: Rules) -> bool {
    rules.mutation() == Some(sc_equiv_model::rules::Mutation::ViolationReadsZero)
}

#[cfg(not(feature = "mutation-controls"))]
fn violation_reads_zero(_rules: Rules) -> bool {
    false
}

#[cfg(not(feature = "mutation-controls"))]
fn violation_keeps_old(_rules: Rules) -> bool {
    false
}

// ---- the lowering -------------------------------------------------------------------------

/// What a `case` or `if` keyword asks of a construct without `default` or `else`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Check {
    None,
    Unique,
    Unique0,
    Priority,
}

impl Check {
    fn of(n: &Node) -> R<Check> {
        match text(n, "check")? {
            "None" => Ok(Check::None),
            "Unique" => Ok(Check::Unique),
            "Unique0" => Ok(Check::Unique0),
            "Priority" => Ok(Check::Priority),
            _ => Err(malformed(n, "check")),
        }
    }

    fn form(self, plain: SelectForm) -> SelectForm {
        match self {
            Check::None => plain,
            Check::Unique | Check::Unique0 => SelectForm::Unique,
            Check::Priority => SelectForm::Priority,
        }
    }
}

type Branch = BTreeMap<NodeId, SymState>;

/// A `break` or `continue` that has run and not yet been taken by its loop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Jump {
    Break,
    Continue,
}

pub(super) struct Lower<'c, 'a> {
    pub(super) ctx: &'c mut ExprCtx<'a>,
    pub(super) mode: Assign,
    /// Whether an unassigned variable holds the value of its signal (a clocked block).
    pub(super) hold: bool,
    /// A variable that holds another value than that of its signal ([`lower_stmts_after`]).
    base: Option<(NodeId, SigId)>,
    /// The variables a blocking assignment has written (for [`Assign::Mixed`]).
    pub(super) blocking: BTreeSet<NodeId>,
    /// The variables a nonblocking assignment has written (for [`Assign::Mixed`]).
    pub(super) nonblocking: BTreeSet<NodeId>,
    /// The violation signals, see [`Lowered::violation`].
    pub(super) violation: BTreeMap<SigId, Vec<bool>>,
    /// The variables written so far on the current path.
    pub(super) env: BTreeMap<NodeId, SymState>,
    /// One log for each open branch: the state a variable had before the branch changed it.
    pub(super) frames: Vec<BTreeMap<NodeId, Option<SymState>>>,
    /// Reads of bits that no path had assigned yet: variable, lowest bit, bits (0: all).
    pub(super) early: Vec<(NodeId, u32, u32)>,
    pub(super) depth: u32,
    pub(super) four: BTreeMap<NodeId, bool>,
    /// The jump that is running up to its loop; the statement lists stop while it is set.
    pub(super) jump: Option<Jump>,
    /// The loop iterations unrolled so far (see [`crate::map::proc_loop`]).
    pub(super) iters: u32,
    /// The number of open branches when the innermost loop started: a jump deeper than that is
    /// under a condition that is not a constant.
    pub(super) loop_frames: Option<usize>,
    /// For each variable of `ctx.consts`, the number of open branches when it became known: a
    /// write deeper than that makes it unknown.
    pub(super) known_depth: BTreeMap<NodeId, usize>,
    /// The open loops, innermost last: the flags of their jumps under conditions that are not
    /// constants (see [`crate::map::proc_loop`]).
    pub(super) loops: Vec<crate::map::proc_loop::LoopGuard>,
    /// For each variable of `ctx.consts` that a loop made known, the index of that loop in
    /// `loops`.
    pub(super) known_loop: BTreeMap<NodeId, usize>,
    /// Set when the statements are the body of a subroutine.
    pub(super) sub: Option<SubState>,
    /// Constructs with an arm that returned, whose other arm goes on in an open frame.
    pub(super) pend: Vec<Pending>,
    /// The number of open frames that are continuations (not conditions).
    pub(super) open_conts: usize,
    /// Whether the last branch lowered ended with a `return` on its whole path.
    last_returned: bool,
    /// The signals whose cone [`ExprCtx::fold`] found not constant (see
    /// [`crate::map::proc_loop`]).
    pub(super) no_fold: BTreeSet<SigId>,
    /// The statements that `case` constructs may still lower again in their arms (see
    /// [`Lower::case_with`]).
    dup_left: usize,
    /// Whether the block is combinational with nonblocking assignments ([`lower_stmts_mixed`]).
    settles: bool,
}

/// Which slot of a construct falls through to the statements after it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fall {
    Arm(usize),
    Tail,
}

/// An `if` chain with arms that return and one that does not: the statements after it are
/// lowered in a frame that continues the arm that falls through; when the enclosing scope ends,
/// the frame joins with the arms that returned (the rest of the body is lowered inside the arm,
/// so the join is the one the standard describes, also for an x condition).
pub(super) struct Pending {
    pub(super) arms: Vec<(SigId, Branch)>,
    pub(super) tail: Option<Branch>,
    fall: Fall,
    form: SelectForm,
    /// The index in `frames` of the continuation frame.
    frame: usize,
}

/// The state of the lowering of a subroutine body.
pub(super) struct SubState {
    /// The node of the subroutine: its `env` entry is the flag "a return has run".
    pub(super) key: NodeId,
    /// The result variable.
    pub(super) ret_var: Option<NodeId>,
    /// The constants 0 and 1 of the flag.
    pub(super) zero: SigId,
    pub(super) one: SigId,
    /// The last flag signal looked at and whether it is a constant (`Some(true)`: returned).
    memo: Option<(SigId, Option<bool>)>,
    /// Whether every value returned so far is provably free of x.
    ret_defined: bool,
}

/// A case label: its signal and the wildcard mask (empty: none), and for a constant its bits.
struct Label {
    sig: SigId,
    wild: Vec<bool>,
    konst: Option<Vec<Bit4>>,
    /// A non-constant label that may be x.
    may_x: bool,
}

impl Lower<'_, '_> {
    fn finish(self) -> R<Lowered> {
        let ast = self.ctx.ast;
        for (sym, lo, w) in &self.early {
            let Some(st) = self.env.get(sym) else {
                continue;
            };
            let total = st.written.len();
            let (a, b) = if *w == 0 {
                (0, total)
            } else {
                (*lo as usize, (*lo + *w) as usize)
            };
            if let Some(bit) = (a..b.min(total)).find(|i| st.written[*i]) {
                let name = ast.node(*sym).map_err(one)?.name.clone();
                return Err(one(Diagnostic::new(
                    EQV0147,
                    format!(
                        "the block reads bit {bit} of `{name}` before it assigns it, so the value \
                         depends on the variable's previous value"
                    ),
                )));
            }
        }
        let blocking = match self.mode {
            Assign::Blocking => self.env.keys().copied().collect(),
            Assign::NonBlocking => BTreeSet::new(),
            Assign::Mixed => self.blocking,
        };
        Ok(Lowered {
            syms: self.env,
            violation: self.violation,
            early: self.early,
            blocking,
        })
    }

    // ---- statements ----

    pub(super) fn stmt(&mut self, n: &Node) -> R<()> {
        if self.depth >= MAX_STMT_DEPTH {
            return Err(one(Diagnostic::new(
                EQV0152,
                "the statements nest too deeply for the mapping",
            )));
        }
        self.depth += 1;
        let r = match self.path_state() {
            Some(true) => Ok(()),
            Some(false) => self.stmt_loop(n),
            None => self.guard(n),
        };
        self.depth -= 1;
        r.map_err(|d| crate::ast::place_unplaced(n, d))
    }

    /// Whether a `return` has run on the current path: `Some(true)` for sure, `Some(false)` not
    /// at all, `None` on some paths only. Always `Some(false)` outside a subroutine.
    pub(super) fn path_state(&mut self) -> Option<bool> {
        let Some(sub) = &self.sub else {
            return Some(false);
        };
        let cur = self.env.get(&sub.key)?.cur;
        if let Some((s, r)) = sub.memo
            && s == cur
        {
            return r;
        }
        let r = self
            .ctx
            .fold(cur)
            .map(|b| b.bits().first() == Some(&Bit4::One));
        if let Some(sub) = self.sub.as_mut() {
            sub.memo = Some((cur, r));
        }
        r
    }

    /// Lowers `n` under the condition that no `return` has run.
    fn guard(&mut self, n: &Node) -> R<()> {
        self.return_guard(n, false, |l| l.stmt_loop(n))
    }

    /// Runs `run` (which lowers `n`) under the condition that no `return` has run: inside, the
    /// flag is 0; the variables it changes join with their value before. With `known` the frame is
    /// a continuation, as in [`Lower::loop_guard`]: a known variable keeps the value of the paths
    /// that have not returned, which are the only ones that read it again, and its current
    /// value holds the merge.
    pub(super) fn return_guard(
        &mut self,
        n: &Node,
        known: bool,
        run: impl FnOnce(&mut Self) -> R<()>,
    ) -> R<()> {
        let Some(sub) = &self.sub else {
            return run(self);
        };
        let (key, ret_var, zero) = (sub.key, sub.ret_var, sub.zero);
        let ret_defined = sub.ret_defined;
        let done = self.env[&key].cur;
        let sel = self.ctx.emit(Op::LogNot, &[done], 1)?;
        if !self.ctx.is_defined(sel) {
            return Err(one(Diagnostic::new(
                EQV0182,
                "the statement follows a return under a condition that may be x in a form the \
                 mapping cannot lower exactly",
            )
            .with_payload(crate::ast::at_payload(n))));
        }
        let depth = self.frames.len();
        self.frames.push(BTreeMap::new());
        self.put(
            key,
            SymState {
                cur: zero,
                written: vec![true],
                assigned: vec![true],
                def: vec![true],
            },
        );
        if known {
            self.open_conts += 1;
        }
        let mut r = run(self);
        if r.is_ok() {
            r = self.resolve_pending(depth + 1);
        }
        if known {
            self.open_conts -= 1;
        }
        let branch = self.pop_frame();
        r?;
        for (sym, st) in branch {
            if sym == key && st.cur == zero {
                continue;
            }
            let base = self.base_state(sym)?;
            let mut j = self.mux_state(SelectForm::If, sel, &st, &base)?;
            if Some(sym) == ret_var {
                // Every path that is not in the branch returned, and a return writes the whole
                // result: the bits are assigned where the branch assigns them.
                j.assigned.clone_from(&st.assigned);
                let sel_def = self.ctx.is_defined(sel);
                for (d, s) in j.def.iter_mut().zip(&st.def) {
                    *d = *s && ret_defined && sel_def;
                }
                if all_set(&j.def) {
                    self.ctx.mark_defined(j.cur);
                }
            }
            if known {
                // No `refresh_known`: the merge is no value of the paths that go on.
                self.log(sym);
                self.env.insert(sym, j);
            } else {
                self.put(sym, j);
            }
        }
        Ok(())
    }

    /// `return`, with a value in a function (13.4.1): writes the result and sets the flag.
    fn return_stmt(&mut self, n: &Node) -> R<()> {
        let ast = self.ctx.ast;
        let Some(sub) = &self.sub else {
            return Err(unsupported(n, "a return outside a subroutine"));
        };
        let (key, ret_var, one_sig) = (sub.key, sub.ret_var, sub.one);
        if let Some(e) = ast.child(n, "expr").map_err(one)? {
            let Some(rv) = ret_var else {
                return Err(unsupported(
                    n,
                    "a return with a value in a subroutine without one",
                ));
            };
            let value = self.read(e)?;
            let want = self.ctx.symbols.get(&rv).map(|s| self.ctx.width(*s));
            if want != Some(self.ctx.width(value)) {
                return Err(invariant(
                    n,
                    "the returned value and the result differ in size",
                ));
            }
            let defined = self.ctx.is_defined(value);
            self.write_bits(rv, 0, value)?;
            if let Some(sub) = self.sub.as_mut() {
                sub.ret_defined &= defined;
            }
        }
        self.write_bits(key, 0, one_sig)
    }

    /// Whether a `return` has certainly run on the current path (a loop ends there).
    pub(super) fn returned(&mut self) -> bool {
        self.path_state() == Some(true)
    }

    /// A call of a task or function as a statement. The variables of the block that the body writes
    /// take their values in order, as if its statements were at the call (13.3, 13.4.1): the body
    /// starts from their state here and gives the state after it. Then the arguments are copied out
    /// to their actuals.
    fn call_stmt(&mut self, e: &Node) -> R<()> {
        let ast = self.ctx.ast;
        let Some(c) = crate::map::subprog::callee(ast, e)? else {
            return Err(unsupported(
                e,
                "a call of a system subroutine as a statement",
            ));
        };
        let mut outer = BTreeMap::new();
        for sym in crate::map::subprog::outer_writes(ast, &c) {
            // The call refuses the write of any other variable (`EQV0124`): one of another scope has no
            // signal here, and in a block with nonblocking assignments the kind of the write is
            // not followed through a call.
            if self.mode == Assign::Blocking && self.ctx.symbols.contains_key(&sym) {
                outer.insert(sym, self.base_state(sym)?);
            }
        }
        if !outer.is_empty() {
            // The body says itself which of its reads of these variables are early, so only the
            // actuals count here.
            let actuals = crate::map::subprog::read_roots(ast, e, &c);
            let saved = self.bind(&actuals)?;
            self.unbind(saved);
            let known: Vec<NodeId> = outer.keys().copied().collect();
            self.release(&known);
        }
        let before = self.early.len();
        let saved = self.bind(&[e])?;
        let kept = self.early.split_off(before);
        let of_block = kept.into_iter().filter(|(s, _, _)| !outer.contains_key(s));
        self.early.extend(of_block);
        let r = crate::map::subprog::inline_call(self.ctx, e, &outer);
        self.unbind(saved);
        let inl = r?;
        // In a block that holds state a read in front of an assignment sees the register.
        if !self.hold {
            self.early.extend(inl.early);
        }
        self.violation.extend(inl.violation);
        if !call_drops_writes(self.ctx.rules) {
            for (sym, st) in inl.outer {
                self.put(sym, st);
            }
        }
        if inl.outs.is_empty() {
            return Ok(());
        }
        let actuals = crate::map::expr::call_args(ast, e)?;
        for (i, value) in inl.outs {
            let a = actuals[i];
            let left = child(ast, a, "left")?;
            let roots = index_nodes(ast, left);
            let mut indices = BTreeSet::new();
            for r in &roots {
                crate::map::hier::reads_of(ast, r, &mut indices);
            }
            if indices.iter().any(|s| outer.contains_key(s)) {
                return Err(unsupported(
                    left,
                    "an output argument placed by a variable that the call writes (13.5 does not \
                     say which value the index has)",
                ));
            }
            let saved = self.bind(&roots)?;
            let target = lvalue(self.ctx, left);
            self.unbind(saved);
            let target = target?;
            self.note_writes(a, &target, false)?;
            self.refuse_own_index(left, &target)?;
            let (target, value) = if left.kind == "Concatenation" {
                target.wired(self.ctx, left, value)?
            } else {
                (target, value)
            };
            self.store(a, target, value)?;
        }
        Ok(())
    }

    /// Lowers a list of statements in order. In a subroutine, a statement that holds a `return`
    /// and is followed by more statements takes them along ([`Lower::push_rest`]).
    fn seq(&mut self, nodes: &[&Node]) -> R<()> {
        for (k, node) in nodes.iter().enumerate() {
            if self.jump.is_some() {
                break;
            }
            // After a jump under a condition that is not a constant the rest of the list runs
            // under the loop's guard, as one unit.
            match self.loop_state() {
                crate::map::proc_loop::PathState::Stopped => break,
                crate::map::proc_loop::PathState::Maybe => {
                    let tail = &nodes[k..];
                    return self.loop_guard(|l| l.seq(tail));
                }
                crate::map::proc_loop::PathState::Live => {}
            }
            let rest = &nodes[k + 1..];
            if node.kind == "VariableDeclaration" && self.loop_var_init(node, rest)? {
                continue;
            }
            if !rest.is_empty()
                && self.sub.is_some()
                && self.depth < MAX_STMT_DEPTH
                && self.path_state() == Some(false)
            {
                match self.push_rest(node, rest)? {
                    // The node and `rest` are lowered.
                    Some(true) => return Ok(()),
                    // The node is lowered, `rest` is not.
                    Some(false) => continue,
                    None => {}
                }
            }
            self.stmt(node)?;
        }
        Ok(())
    }

    /// Lowers `node` followed by `rest` as one list when that makes the lowering exact: a block
    /// that holds a `return` is opened in place, and a `case` on a selector that may be x takes
    /// the statements after it into each of its arms. `None`: nothing was lowered; `Some(true)`:
    /// the node and `rest` were; `Some(false)`: the node was, and `rest` was not.
    fn push_rest<'n>(&mut self, node: &'n Node, rest: &[&'n Node]) -> R<Option<bool>> {
        if !matches!(node.kind.as_str(), "Block" | "List" | "Case") || !self.holds_return(node) {
            return Ok(None);
        }
        let ast = self.ctx.ast;
        if node.kind == "Block" && text(node, "blockKind")? != "Sequential" {
            return Ok(None);
        }
        self.depth += 1;
        let r = if node.kind == "Case" {
            self.case_with(node, rest).map(Some)
        } else {
            let mut all: Vec<&Node> = Vec::new();
            if node.kind == "Block" {
                match ast.child(node, "body").map_err(one)? {
                    Some(b) if b.kind == "List" => all.extend(self.list_nodes(b)?),
                    Some(b) => all.push(b),
                    None => {}
                }
            } else {
                all.extend(self.list_nodes(node)?);
            }
            all.extend_from_slice(rest);
            self.seq(&all).map(|()| Some(true))
        };
        self.depth -= 1;
        r
    }

    /// The statements of a `List` node.
    fn list_nodes<'n>(&self, n: &Node) -> R<Vec<&'n Node>>
    where
        Self: 'n,
    {
        let ast: &'n Ast = self.ctx.ast;
        let Some(Value::List(items)) = n.get("list") else {
            return Err(malformed(n, "list"));
        };
        let mut nodes = Vec::with_capacity(items.len());
        for it in items {
            let Value::Node(id) = it else {
                return Err(malformed(n, "list"));
            };
            nodes.push(ast.node(*id).map_err(one)?);
        }
        Ok(nodes)
    }

    /// Whether a `return` statement is somewhere below `root`.
    fn holds_return(&self, root: &Node) -> bool {
        let ast = self.ctx.ast;
        let mut nodes = vec![root];
        while let Some(n) = nodes.pop() {
            if n.kind == "Return" {
                return true;
            }
            let mut values: Vec<&Value> = n
                .fields
                .iter()
                .filter(|(k, _)| k != "type")
                .map(|(_, v)| v)
                .collect();
            while let Some(v) = values.pop() {
                match v {
                    Value::Node(id) => {
                        if let Ok(c) = ast.node(*id) {
                            nodes.push(c);
                        }
                    }
                    Value::List(items) => values.extend(items.iter()),
                    Value::Obj(items) => values.extend(items.iter().map(|(_, i)| i)),
                    _ => {}
                }
            }
        }
        false
    }

    /// A variable declaration among the statements. An automatic variable is initialised on each
    /// entry to its block or call (6.21, p. 133): it starts at the default of its type (Table 6-7:
    /// x, or 0 for a two-state type), so a loop body starts it afresh in each iteration, no read
    /// of it sees an earlier pass, and a bit the block has not written reads the default. Its
    /// initial value (or, for an unpacked struct, the member defaults of 7.2.2) is a blocking
    /// write at the place of the declaration, read after the variable is fresh. A
    /// static variable with an initial value is initialised once, not on each entry: `EQV0124` in
    /// a subroutine, `EQV0101` in a block.
    fn declaration(&mut self, n: &Node) -> R<()> {
        let ast = self.ctx.ast;
        let Some(Value::Link(l)) = n.get("symbol") else {
            return Ok(());
        };
        let id = ast.target(l).map_err(one)?;
        let var = ast.node(id).map_err(one)?;
        let automatic = matches!(var.get("lifetime"), Some(Value::Str(k)) if k == "Automatic");
        let has_init = var
            .get("initializer")
            .is_some_and(|v| !matches!(v, Value::Null));
        if !automatic {
            if !has_init {
                return Ok(());
            }
            if self.sub.is_some() {
                return Err(one(Diagnostic::new(
                    EQV0124,
                    format!(
                        "the static variable `{}` has an initial value, which it keeps between \
                         calls",
                        var.name
                    ),
                )));
            }
            return Err(unsupported(
                n,
                "a static block-local variable with an initial value (it is initialised once, \
                 not on each entry to the block)",
            ));
        }
        self.reset_variable(id);
        if self.sub.is_none() {
            // A block of nonblocking assignments alone reads no blocking write
            // (`proc_ff::assign_mode` makes a block with an initial value mixed).
            if self.mode == Assign::NonBlocking {
                if has_init {
                    return Err(unsupported(
                        n,
                        "an automatic block-local variable with an initial value in a block of \
                         nonblocking assignments",
                    ));
                }
                // The variable is only read here; its signal reads the default of an undriven
                // variable (x for four-state, 0 for two-state), which is right only when the
                // member defaults are that value.
                if let Some(bits) = init::member_defaults(self.ctx, var)? {
                    let fill = if self.ctx.type_of(var)?.four_state {
                        Bit4::X
                    } else {
                        Bit4::Zero
                    };
                    if bits.bits().iter().any(|b| *b != fill) {
                        return Err(unsupported(
                            n,
                            "an automatic block-local variable whose struct members have initial \
                             values in a block of nonblocking assignments",
                        ));
                    }
                }
                return Ok(());
            }
            // In a mixed block the variable is a blocking one from its declaration on (a
            // nonblocking write of an automatic variable is illegal, 6.21), so a read
            // before its first write sees the default of its type, not a signal.
            if self.mode == Assign::Mixed {
                if self.nonblocking.contains(&id) {
                    return Err(one(Diagnostic::new(
                        EQV0156,
                        format!(
                            "the block writes `{}` with both blocking and nonblocking \
                             assignments",
                            var.name,
                        ),
                    )
                    .with_payload(crate::ast::at_payload(n))));
                }
                self.blocking.insert(id);
            }
        }
        self.start_fresh(id)?;
        let value = if has_init {
            Some(self.read(child(ast, var, "initializer")?)?)
        } else if let Some(bits) = init::member_defaults(self.ctx, var)? {
            Some(self.ctx.constant(bits)?)
        } else {
            None
        };
        let Some(value) = value else {
            return Ok(());
        };
        let want = self.ctx.symbols.get(&id).map(|s| self.ctx.width(*s));
        if want != Some(self.ctx.width(value)) {
            return Err(invariant(
                var,
                "the initial value and the variable differ in size",
            ));
        }
        self.write_bits(id, 0, value)
    }

    #[allow(clippy::too_many_lines, reason = "one arm for each statement kind")]
    pub(super) fn stmt_inner(&mut self, n: &Node) -> R<()> {
        let ast = self.ctx.ast;
        match n.kind.as_str() {
            "Empty" => Ok(()),
            "VariableDeclaration" => self.declaration(n),
            "List" => {
                let Some(Value::List(items)) = n.get("list") else {
                    return Err(malformed(n, "list"));
                };
                let mut nodes = Vec::with_capacity(items.len());
                for it in items {
                    let Value::Node(id) = it else {
                        return Err(malformed(n, "list"));
                    };
                    nodes.push(ast.node(*id).map_err(one)?);
                }
                self.seq(&nodes)
            }
            "Block" => {
                if text(n, "blockKind")? != "Sequential" {
                    return Err(unsupported(n, "a block that is not sequential"));
                }
                match ast.child(n, "body").map_err(one)? {
                    Some(b) => self.stmt(b),
                    None => Ok(()),
                }
            }
            "ExpressionStatement" => {
                let e = child(ast, n, "expr")?;
                if init::is_system_task_call(e) {
                    return init::note_system_task(self.ctx, e);
                }
                self.expr_stmt(e)
            }
            "ImmediateAssertion" | "ConcurrentAssertion" => init::note_assertion(self.ctx, n),
            "Timed" if matches!(ast.child(n, "timing").map_err(one)?, Some(t) if t.kind == "Delay") =>
            {
                init::note_delay_at(self.ctx, n);
                self.stmt(child(ast, n, "stmt")?)
            }
            "Conditional" => self.conditional(n),
            "Case" => self.case_with(n, &[]).map(|_| ()),
            "ForLoop" | "WhileLoop" | "DoWhileLoop" | "RepeatLoop" | "ForeachLoop" => {
                self.loop_stmt(n)
            }
            "Break" | "Continue" => self.jump_stmt(n),
            "Return" => self.return_stmt(n),
            "Timed" if self.sub.is_some() => Err(one(Diagnostic::new(
                EQV0124,
                format!(
                    "the subroutine waits for an event or time at line {}",
                    n.span.map_or(0, |s| s.line)
                ),
            ))),
            _ => Err(unsupported(n, "a statement the mapping does not read")),
        }
    }

    // ---- reads ----

    /// Maps the expression `e`. For blocking assignments each variable the block has written is
    /// bound to its current value while `e` is mapped; the bits of such a variable that no path
    /// has assigned read the signal of the variable (another driver owns them, or the read is
    /// early and is reported when the block ends). In a block that holds state (a clocked one)
    /// they read the register. A variable of an index whose current value is one constant is that
    /// constant ([`Lower::index_knowns`]), so `s[4*i + j - 1]` after a loop over `j` reads one bit,
    /// and not every bit of `s` that the block assigns later.
    pub(super) fn read(&mut self, e: &Node) -> R<SigId> {
        if self.mode == Assign::NonBlocking {
            return map_expr(self.ctx, e);
        }
        let knowns = self.index_knowns(&select_indices(self.ctx.ast, e));
        let r = self.bind(&[e]).and_then(|saved| {
            let r = map_expr(self.ctx, e);
            self.unbind(saved);
            r
        });
        self.release(&knowns);
        r
    }

    pub(super) fn unbind(&mut self, saved: Vec<(NodeId, SigId)>) {
        for (sym, orig) in saved {
            self.ctx.symbols.insert(sym, orig);
        }
    }

    /// Binds the variables the expressions `roots` read to their current values (see
    /// [`Lower::read`]) and records the early reads. Returns what [`Lower::unbind`] restores.
    pub(super) fn bind(&mut self, roots: &[&Node]) -> R<Vec<(NodeId, SigId)>> {
        let mut reads = Vec::new();
        for r in roots {
            self.scan_reads(r, &mut reads);
        }
        if self.mode == Assign::Mixed {
            if self.settles {
                let stale = reads.iter().filter(|(s, _, _)| !self.blocking.contains(s));
                self.early.extend(stale.copied());
            }
            reads.retain(|(sym, _, _)| self.blocking.contains(sym));
        }
        // The bits to read from the signal of the variable, for each variable in the env.
        let mut need: BTreeMap<NodeId, Vec<bool>> = BTreeMap::new();
        for (sym, lo, w) in &reads {
            // A block that holds state starts each variable at its register, so a bit that no
            // path has assigned is already the value of the register (10.4.1).
            if self.hold {
                break;
            }
            let Some(st) = self.env.get(sym) else {
                self.early.push((*sym, *lo, *w));
                continue;
            };
            let total = st.assigned.len();
            let (a, b) = if *w == 0 {
                (0, total)
            } else {
                ((*lo as usize).min(total), ((*lo + *w) as usize).min(total))
            };
            for i in a..b {
                if !st.assigned[i] {
                    need.entry(*sym).or_insert_with(|| vec![false; total])[i] = true;
                }
            }
            if a < b && (a..b).any(|i| !st.assigned[i]) {
                self.early.push((*sym, *lo, *w));
            }
        }
        let syms: BTreeSet<NodeId> = reads
            .iter()
            .map(|(s, _, _)| *s)
            .filter(|s| self.env.contains_key(s))
            .collect();
        let mut saved = Vec::new();
        for sym in syms {
            let Some(orig) = self.ctx.symbols.get(&sym).copied() else {
                continue;
            };
            let cur = self.env[&sym].cur;
            let view = match need.get(&sym) {
                Some(m) => match self.mix(cur, orig, m) {
                    Ok(v) => v,
                    Err(e) => {
                        self.unbind(saved);
                        return Err(e);
                    }
                },
                None => cur,
            };
            self.ctx.symbols.insert(sym, view);
            saved.push((sym, orig));
        }
        Ok(saved)
    }

    /// The variables an expression reads, each with the bits `[lo, lo + w)` (`w` is 0 for all).
    pub(super) fn scan_reads(&mut self, root: &Node, out: &mut Vec<(NodeId, u32, u32)>) {
        let ast = self.ctx.ast;
        // Each entry says whether the node is in the body of a called subroutine: the
        // variables of such a body are not the caller's.
        let mut stack = vec![(root, false)];
        let mut visited: Vec<NodeId> = Vec::new();
        let mut inner: Vec<(NodeId, u32, u32)> = Vec::new();
        let mut inner_locals: BTreeSet<NodeId> = BTreeSet::new();
        while let Some((n, in_callee)) = stack.pop() {
            let sink = if in_callee { &mut inner } else { &mut *out };
            match n.kind.as_str() {
                "NamedValue" | "HierarchicalValue" => {
                    if let Some(Value::Link(l)) = n.get("symbol")
                        && let Ok(t) = ast.target(l)
                    {
                        sink.push((t, 0, 0));
                    }
                    continue;
                }
                "ElementSelect" | "RangeSelect" | "MemberAccess" => {
                    if let Ok(parts) = self.ctx.lvalue_parts(n)
                        && let [p] = parts.as_slice()
                    {
                        sink.push((p.symbol, p.lo, p.width));
                        continue;
                    }
                }
                "Call" if is_unread(self.ctx.rules, n) => continue,
                "Call" => {
                    if let Ok(Some(c)) = crate::map::subprog::callee(ast, n) {
                        for r in crate::map::subprog::read_roots(ast, n, &c) {
                            stack.push((r, in_callee));
                        }
                        if !visited.contains(&c.id) {
                            visited.push(c.id);
                            inner_locals.extend(c.locals.iter().map(|(id, _)| *id));
                            stack.push((c.body, true));
                        }
                        continue;
                    }
                }
                _ => {}
            }
            let mut values: Vec<&Value> = n
                .fields
                .iter()
                .filter(|(k, _)| k != "type")
                .map(|(_, v)| v)
                .collect();
            while let Some(v) = values.pop() {
                match v {
                    Value::Node(id) => {
                        if let Ok(c) = ast.node(*id) {
                            stack.push((c, in_callee));
                        }
                    }
                    Value::List(items) => values.extend(items.iter()),
                    Value::Obj(items) => values.extend(items.iter().map(|(_, i)| i)),
                    _ => {}
                }
            }
        }
        out.extend(
            inner
                .into_iter()
                .filter(|(s, _, _)| !inner_locals.contains(s)),
        );
    }

    // ---- building signals ----

    pub(super) fn slice(&mut self, s: SigId, lo: u32, width: u32) -> R<SigId> {
        if lo == 0 && self.ctx.width(s) == width {
            return Ok(s);
        }
        self.ctx.emit(Op::Slice { lo, width }, &[s], width)
    }

    fn concat(&mut self, parts_msb_first: &[SigId]) -> R<SigId> {
        if let [one_part] = parts_msb_first {
            return Ok(*one_part);
        }
        let width = parts_msb_first.iter().map(|p| self.ctx.width(*p)).sum();
        self.ctx.emit(Op::Concat, parts_msb_first, width)
    }

    /// `cur` with the bits `[lo, lo + width(piece))` replaced by `piece`.
    fn splice(&mut self, cur: SigId, lo: u32, piece: SigId) -> R<SigId> {
        let (w, pw) = (self.ctx.width(cur), self.ctx.width(piece));
        if pw == w {
            return Ok(piece);
        }
        let mut parts = Vec::new();
        if lo + pw < w {
            parts.push(self.slice(cur, lo + pw, w - lo - pw)?);
        }
        parts.push(piece);
        if lo > 0 {
            parts.push(self.slice(cur, 0, lo)?);
        }
        self.concat(&parts)
    }

    /// The bits of `b` where `take_b` is set and of `a` elsewhere.
    fn mix(&mut self, a: SigId, b: SigId, take_b: &[bool]) -> R<SigId> {
        let total = as_u32(take_b.len());
        let mut parts = Vec::new();
        let mut pos = total;
        let mut set_runs = runs(take_b);
        set_runs.reverse();
        for (lo, len) in set_runs {
            let end = lo + len;
            if end < pos {
                parts.push(self.slice(a, end, pos - end)?);
            }
            parts.push(self.slice(b, lo, len)?);
            pos = lo;
        }
        if pos > 0 {
            parts.push(self.slice(a, 0, pos)?);
        }
        self.concat(&parts)
    }

    pub(super) fn four_state(&mut self, sym: NodeId) -> R<bool> {
        if let Some(f) = self.four.get(&sym) {
            return Ok(*f);
        }
        let node = self.ctx.ast.node(sym).map_err(one)?;
        let f = self.ctx.type_of(node)?.four_state;
        self.four.insert(sym, f);
        Ok(f)
    }

    /// A constant of `width` bits: x for a four-state variable, 0 for a two-state one (the
    /// value read before any write, Table 6-7). The violation of a `unique` or `priority`
    /// construct does not use it: it is x for both ([`Self::violation`]).
    fn fill(&mut self, sym: NodeId, width: u32) -> R<SigId> {
        let four = self.four_state(sym)?;
        let bit =
            crate::map::expr::start_bit(self.ctx.rules, four, crate::map::expr::ZeroSite::Fresh);
        self.ctx.constant(Bits4::repeat(bit, width))
    }

    // ---- states ----

    /// The state of `sym` before anything is assigned: nothing written.
    fn fresh(&mut self, sym: NodeId) -> R<SymState> {
        let Some(&orig) = self.ctx.symbols.get(&sym) else {
            let node = self.ctx.ast.node(sym).map_err(one)?;
            return Err(unsupported(
                node,
                &format!("the variable `{}` has no signal in this body", node.name),
            ));
        };
        let w = self.ctx.width(orig);
        let cur = match self.base {
            Some((of, base)) if of == sym => base,
            _ if self.hold => orig,
            _ => self.fill(sym, w)?,
        };
        let n = w as usize;
        Ok(SymState {
            cur,
            written: vec![false; n],
            assigned: vec![false; n],
            def: vec![false; n],
        })
    }

    pub(super) fn base_state(&mut self, sym: NodeId) -> R<SymState> {
        match self.env.get(&sym) {
            Some(s) => Ok(s.clone()),
            None => self.fresh(sym),
        }
    }

    /// Logs the state `sym` has now in the open branch, once.
    pub(super) fn log(&mut self, sym: NodeId) {
        let now = self.env.get(&sym).cloned();
        if let Some(f) = self.frames.last_mut() {
            f.entry(sym).or_insert(now);
        }
    }

    /// Forgets the value of `sym`: its state is the fresh state again, and a loop no longer
    /// knows it.
    fn reset_variable(&mut self, sym: NodeId) {
        self.log(sym);
        self.env.remove(&sym);
        self.ctx.consts.remove(&sym);
        self.known_depth.remove(&sym);
        self.known_loop.remove(&sym);
    }

    /// Gives the automatic variable `sym` the default of its type: every bit has a value on every
    /// path, and none is written yet.
    fn start_fresh(&mut self, sym: NodeId) -> R<()> {
        let Some(&sig) = self.ctx.symbols.get(&sym) else {
            return Ok(());
        };
        let width = self.ctx.width(sig);
        let cur = self.fill(sym, width)?;
        let n = width as usize;
        let def = self.ctx.is_defined(cur);
        self.put(
            sym,
            SymState {
                cur,
                written: vec![false; n],
                assigned: vec![true; n],
                def: vec![def; n],
            },
        );
        Ok(())
    }

    pub(super) fn put(&mut self, sym: NodeId, st: SymState) {
        self.log(sym);
        self.env.insert(sym, st);
        if self.ctx.consts.contains_key(&sym) {
            self.refresh_known(sym);
        }
    }

    pub(super) fn pop_frame(&mut self) -> Branch {
        let frame = self.frames.pop().unwrap_or_default();
        let mut branch = Branch::new();
        for (sym, saved) in frame {
            if let Some(st) = self.env.remove(&sym) {
                branch.insert(sym, st);
            }
            if let Some(old) = saved {
                self.env.insert(sym, old);
            }
        }
        branch
    }

    /// Lowers `stmt` as a branch: what it changes, and the state before it restored.
    pub(super) fn branch(&mut self, stmt: Option<&Node>) -> R<Branch> {
        let depth = self.frames.len();
        self.frames.push(BTreeMap::new());
        let mut r = match stmt {
            Some(s) => self.stmt(s),
            None => Ok(()),
        };
        if r.is_ok() {
            r = self.resolve_pending(depth + 1);
        }
        self.last_returned = r.is_ok() && self.returned();
        let b = self.pop_frame();
        r?;
        Ok(b)
    }

    /// Lowers `stmts` as a branch, like [`Lower::branch`].
    fn branch_seq(&mut self, stmts: &[&Node]) -> R<Branch> {
        let depth = self.frames.len();
        self.frames.push(BTreeMap::new());
        let mut r = self.seq(stmts);
        if r.is_ok() {
            r = self.resolve_pending(depth + 1);
        }
        self.last_returned = r.is_ok() && self.returned();
        let b = self.pop_frame();
        r?;
        Ok(b)
    }

    /// The number of open conditions: frames that are not continuations.
    pub(super) fn cdepth(&self) -> usize {
        self.frames.len() - self.open_conts
    }

    /// Joins the continuation frames at `min_frame` and above, innermost first.
    pub(super) fn resolve_pending(&mut self, min_frame: usize) -> R<()> {
        while self.pend.last().is_some_and(|p| p.frame >= min_frame) {
            let Some(p) = self.pend.pop() else { break };
            self.open_conts -= 1;
            if self.frames.len() != p.frame + 1 {
                return Err(one(Diagnostic::new(
                    EQV0139,
                    "a continuation frame is not the innermost frame",
                )));
            }
            let cont = self.pop_frame();
            let mut syms: BTreeSet<NodeId> = cont.keys().copied().collect();
            for (_, b) in &p.arms {
                syms.extend(b.keys().copied());
            }
            if let Some(t) = &p.tail {
                syms.extend(t.keys().copied());
            }
            // A select that may be x merges the paths (13.4.1, 12.4); a two-state result
            // keeps the x of the merge like a four-state one.
            for sym in syms {
                let base = self.base_state(sym)?;
                let pick = |b: &Branch| b.get(&sym).cloned().unwrap_or_else(|| base.clone());
                let fall_state = pick(&cont);
                let mut acc = match (&p.tail, p.fall) {
                    (_, Fall::Tail) => fall_state.clone(),
                    (Some(t), _) => pick(t),
                    (None, _) => base.clone(),
                };
                for (k, (sel, b)) in p.arms.iter().enumerate().rev() {
                    let s = if p.fall == Fall::Arm(k) {
                        fall_state.clone()
                    } else {
                        pick(b)
                    };
                    acc = self.mux_state(p.form, *sel, &s, &acc)?;
                }
                self.put(sym, acc);
            }
        }
        Ok(())
    }

    // ---- assignments ----

    /// The expression of an expression statement or the step of a `for`: an assignment, or an
    /// increment or decrement as the assignment it stands for (11.4.2, p. 275).
    pub(super) fn expr_stmt(&mut self, e: &Node) -> R<()> {
        match e.kind.as_str() {
            "Assignment" => self.assign(e),
            "UnaryOp" if crate::map::proc_loop::is_incdec(e) => self.incdec(e),
            "Call" if matches!(e.get("subroutine"), Some(Value::Link(_))) => self.call_stmt(e),
            _ => Err(unsupported(
                e,
                "an expression statement that is not an assignment, an increment or a decrement",
            )),
        }
    }

    pub(super) fn assign(&mut self, a: &Node) -> R<()> {
        let ast = self.ctx.ast;
        let nonblocking = matches!(a.get("isNonBlocking"), Some(Value::Bool(true)));
        if self.mode != Assign::Mixed && nonblocking != (self.mode == Assign::NonBlocking) {
            return Err(unsupported(
                a,
                if nonblocking {
                    "a nonblocking assignment in a block of blocking assignments"
                } else {
                    "a blocking assignment in a block of nonblocking assignments"
                },
            ));
        }
        init::intra_assignment_timing(self.ctx, a)?;
        let left = child(ast, a, "left")?;
        let right = child(ast, a, "right")?;
        // The index of the target is read like any expression: it sees the values of the
        // variables at this point of the block (10.4.1).
        let target = if self.mode == Assign::NonBlocking {
            lvalue(self.ctx, left)?
        } else {
            let roots = index_nodes(ast, left);
            // A variable of the index that every path into this point leaves at one defined
            // constant is that constant here, so the index is a constant.
            let knowns = self.index_knowns(&roots);
            let place = |l: &mut Self| {
                let saved = l.bind(&roots)?;
                let r = lvalue(l.ctx, left);
                l.unbind(saved);
                r
            };
            let r = place(self);
            self.release(&knowns);
            match r {
                Ok(t) => t,
                // The constant path refuses an index outside the variable, which the computed
                // path places as a write of nothing (7.4.5, 11.5.1): place it so.
                Err(_) if !knowns.is_empty() => place(self)?,
                Err(e) => match self.ctx.write_of_nothing(left)? {
                    Some(d) => Target::Dynamic(d),
                    None => self.place_computed(&roots, place).ok_or(e)?,
                },
            }
        };
        self.note_writes(a, &target, nonblocking)?;
        if !nonblocking {
            self.refuse_own_index(left, &target)?;
        }
        let value = if a.get("op").is_some() {
            if left.kind == "Streaming" {
                return Err(stream::refuse(a, "a compound assignment to it"));
            }
            // `a op= b` is `a = a op b` (11.4.1); the right side holds the reference.
            let cur = self.read(left)?;
            let saved = self.ctx.lvalue_ref.replace(cur);
            let r = self.read(right);
            self.ctx.lvalue_ref = saved;
            r?
        } else {
            self.read(right)?
        };
        let (target, value) = target.wired(self.ctx, right, value)?;
        self.store(a, target, value)
    }

    /// Refuses a blocking assignment to a concatenation of which an index reads a variable that
    /// another operand writes (`{i, y[i]} = v`): no clause says whether the index sees the value
    /// before or after that write, and a nonblocking assignment has no such write in between. A
    /// constant value in front of the assignment decides nothing: slang's constant evaluation takes
    /// it and Verilator the new one.
    fn refuse_own_index(&mut self, left: &Node, target: &Target) -> R<()> {
        if !matches!(left.kind.as_str(), "Concatenation" | "Streaming") {
            return Ok(());
        }
        let ast = self.ctx.ast;
        let mut reads = Vec::new();
        for r in index_nodes(ast, left) {
            self.scan_reads(r, &mut reads);
        }
        let written = target.ranges();
        for (sym, lo, w) in reads {
            let meets =
                |(s, a, b): &(NodeId, u32, u32)| *s == sym && (w == 0 || (*a < lo + w && lo < *b));
            if written.iter().any(meets) {
                let name = &ast.node(sym).map_err(one)?.name;
                return Err(unsupported(
                    left,
                    &format!("an index reads `{name}`, which the same concatenation writes"),
                ));
            }
        }
        Ok(())
    }

    /// The target of an assignment that the constant path refuses, placed with the known loop
    /// variables of its index expressions `roots` as signals that hold their constants: an index
    /// outside the variable is then a write of nothing (7.4.5, 11.5.1), as in the iterations of a
    /// loop past the end of a vector that its run-time condition does not reach. The current value
    /// of the variable would not do: it is the merge with the paths that left the loop. `None`
    /// when no such variable is read or the computed path refuses it too.
    fn place_computed(
        &mut self,
        roots: &[&Node],
        place: impl Fn(&mut Self) -> R<Target>,
    ) -> Option<Target> {
        let mut reads = Vec::new();
        for r in roots {
            self.scan_reads(r, &mut reads);
        }
        let hidden: BTreeMap<NodeId, Bits4> = reads
            .iter()
            .filter(|(s, _, _)| self.env.contains_key(s))
            .filter_map(|(s, _, _)| Some((*s, self.ctx.consts.remove(s)?)))
            .collect();
        if hidden.is_empty() {
            return None;
        }
        let mut states = Vec::new();
        for (sym, v) in &hidden {
            if let (Ok(c), Some(st)) = (self.ctx.constant(v.clone()), self.env.get_mut(sym)) {
                states.push((*sym, st.clone()));
                st.cur = c;
            }
        }
        let r = place(self);
        self.env.extend(states);
        self.ctx.consts.extend(hidden);
        r.ok()
    }

    /// Records the variables an assignment writes by kind (for [`Assign::Mixed`]).
    pub(super) fn note_writes(&mut self, a: &Node, target: &Target, nonblocking: bool) -> R<()> {
        if self.mode != Assign::Mixed {
            return Ok(());
        }
        let ast = self.ctx.ast;
        for sym in target.symbols() {
            let (own, other) = if nonblocking {
                (&mut self.nonblocking, &self.blocking)
            } else {
                (&mut self.blocking, &self.nonblocking)
            };
            if other.contains(&sym) {
                let name = ast.node(sym).map_err(one)?.name.clone();
                return Err(one(Diagnostic::new(
                    EQV0156,
                    format!(
                        "the block writes `{name}` with both blocking and nonblocking \
                         assignments"
                    ),
                )
                .with_payload(crate::ast::at_payload(a))));
            }
            own.insert(sym);
        }
        Ok(())
    }

    /// Writes `value` to `target`, the lvalue of the assignment (or increment) `a`.
    pub(super) fn store(&mut self, a: &Node, target: Target, value: SigId) -> R<()> {
        match target {
            Target::Static(parts) => {
                let total: u64 = parts.iter().map(|p| u64::from(p.width)).sum();
                if u64::from(self.ctx.width(value)) != total {
                    return Err(invariant(
                        a,
                        &format!(
                            "the value has {} bits, the assigned lvalue has {total}",
                            self.ctx.width(value)
                        ),
                    ));
                }
                let mut hi = as_u32(usize::try_from(total).unwrap_or(usize::MAX));
                for p in &parts {
                    hi -= p.width;
                    let piece = self.slice(value, hi, p.width)?;
                    self.write_bits(p.symbol, p.lo, piece)?;
                }
                Ok(())
            }
            Target::Dynamic(d) => {
                if self.ctx.width(value) != d.width {
                    return Err(invariant(
                        a,
                        &format!(
                            "the value has {} bits, the assigned part has {}",
                            self.ctx.width(value),
                            d.width
                        ),
                    ));
                }
                self.write_dynamic(&d, value)
            }
            Target::Concat(targets) => {
                let total: u64 = targets.iter().map(Target::width).sum();
                if u64::from(self.ctx.width(value)) != total {
                    return Err(invariant(
                        a,
                        &format!(
                            "the value has {} bits, the assigned concatenation has {total}",
                            self.ctx.width(value)
                        ),
                    ));
                }
                let mut hi = self.ctx.width(value);
                for target in targets {
                    // Each width is at most the total, the width of a signal.
                    let width = u32::try_from(target.width()).unwrap_or(hi);
                    hi -= width;
                    let piece = self.slice(value, hi, width)?;
                    self.store(a, target, piece)?;
                }
                Ok(())
            }
            Target::Wired(..) => Err(stream::refuse(
                a,
                "a target in a place that is no assignment",
            )),
        }
    }

    /// Sets the bits `[lo, lo + width(piece))` of `sym` to `piece`.
    pub(super) fn write_bits(&mut self, sym: NodeId, lo: u32, piece: SigId) -> R<()> {
        let mut st = self.base_state(sym)?;
        let pw = self.ctx.width(piece);
        st.cur = self.splice(st.cur, lo, piece)?;
        let defined = self.ctx.is_defined(piece);
        for b in lo as usize..(lo + pw) as usize {
            st.written[b] = true;
            st.assigned[b] = true;
            st.def[b] = defined;
        }
        if all_set(&st.def) {
            self.ctx.mark_defined(st.cur);
        }
        self.put(sym, st);
        Ok(())
    }

    /// A write through an index (see the module documentation). It assigns no bit for sure: an
    /// index outside the vector writes nothing.
    fn write_dynamic(&mut self, d: &DynLv, value: SigId) -> R<()> {
        if d.placements.is_empty() {
            return Ok(());
        }
        let mut st = self.base_state(d.symbol)?;
        let mut order: Vec<usize> = (0..d.placements.len()).collect();
        order.sort_by_key(|i| d.placements[*i].dest);
        let disjoint = order.windows(2).all(|w| {
            let (a, b) = (&d.placements[w[0]], &d.placements[w[1]]);
            a.dest + a.width <= b.dest
        });
        // The furthest end of the placements up to each one, in the order of their places.
        let reach: Vec<u32> = order
            .iter()
            .scan(0, |end, i| {
                let p = &d.placements[*i];
                *end = (p.dest + p.width).max(*end);
                Some(*end)
            })
            .collect();
        let conds_defined = d.placements.iter().all(|p| self.ctx.is_defined(p.cond));
        let value_defined = self.ctx.is_defined(value);
        let placements = &d.placements;
        let total = as_u32(st.written.len());
        let mut cur = st.cur;
        if disjoint {
            let mut parts = Vec::new();
            let mut pos = total;
            for &i in order.iter().rev() {
                let p = placements[i];
                let end = p.dest + p.width;
                if end < pos {
                    parts.push(self.slice(cur, end, pos - end)?);
                }
                let old = self.slice(st.cur, p.dest, p.width)?;
                let new = self.slice(value, p.src, p.width)?;
                parts.push(self.ctx.emit(
                    Op::Mux {
                        form: SelectForm::If,
                    },
                    &[p.cond, new, old],
                    p.width,
                )?);
                pos = p.dest;
            }
            if pos > 0 {
                parts.push(self.slice(cur, 0, pos)?);
            }
            cur = self.concat(&parts)?;
        } else {
            // The placements that overlap, directly or through others, are one window of the
            // variable: its value is built on its own and put in place once.
            let mut parts = Vec::new();
            let (mut pos, mut last) = (total, order.len());
            while last > 0 {
                let mut first = last - 1;
                while first > 0 && reach[first - 1] > placements[order[first]].dest {
                    first -= 1;
                }
                let (lo, hi) = (placements[order[first]].dest, reach[last - 1]);
                if hi < pos {
                    parts.push(self.slice(cur, hi, pos - hi)?);
                }
                let mut window = self.slice(cur, lo, hi - lo)?;
                // In the order of the index values, as they are listed.
                let mut members = order[first..last].to_vec();
                members.sort_unstable();
                for k in members {
                    let p = placements[k];
                    let old = self.slice(window, p.dest - lo, p.width)?;
                    let new = self.slice(value, p.src, p.width)?;
                    let m = self.ctx.emit(
                        Op::Mux {
                            form: SelectForm::If,
                        },
                        &[p.cond, new, old],
                        p.width,
                    )?;
                    window = self.splice(window, p.dest - lo, m)?;
                }
                parts.push(window);
                (pos, last) = (lo, first);
            }
            if pos > 0 {
                parts.push(self.slice(cur, 0, pos)?);
            }
            cur = self.concat(&parts)?;
        }
        st.cur = cur;
        for p in placements {
            for b in p.dest as usize..(p.dest + p.width) as usize {
                st.written[b] = true;
                st.def[b] = st.def[b] && conds_defined && value_defined;
            }
        }
        if all_set(&st.def) {
            self.ctx.mark_defined(st.cur);
        }
        self.put(d.symbol, st);
        Ok(())
    }

    // ---- merging ----

    /// The state `base` with the bits `written_any` replaced by x, also for a two-state
    /// variable (the don't care of the semantics page): the value of a variable when a `unique`
    /// or `priority` construct without `default` or `else` is violated. This is not the fill of
    /// [`Self::fresh`], which keeps 0 for a two-state variable (Table 6-7).
    fn violation(&mut self, sym: NodeId, base: &SymState, written_any: &[bool]) -> R<SymState> {
        self.note_flag_violation(sym);
        if violation_keeps_old(self.ctx.rules) {
            return Ok(base.clone());
        }
        let w = as_u32(written_any.len());
        let two_state = !self.four_state(sym)?;
        let bit = if two_state && violation_reads_zero(self.ctx.rules) {
            Bit4::Zero
        } else {
            Bit4::X
        };
        let fill = self.ctx.constant(Bits4::repeat(bit, w))?;
        let mut st = base.clone();
        st.cur = self.mix(base.cur, fill, written_any)?;
        self.violation.insert(st.cur, written_any.to_vec());
        for (b, w) in written_any.iter().enumerate() {
            if *w {
                st.written[b] = true;
                st.assigned[b] = true;
                st.def[b] = bit == Bit4::Zero || defined_by_type(self.ctx.rules, two_state);
            }
        }
        if all_set(&st.def) {
            self.ctx.mark_defined(st.cur);
        }
        Ok(st)
    }

    /// The state when no branch is taken: the state before for a plain construct, else the
    /// violation.
    fn fallthrough(
        &mut self,
        sym: NodeId,
        check: Check,
        base: &SymState,
        written_any: &[bool],
    ) -> R<SymState> {
        if check == Check::None {
            Ok(base.clone())
        } else {
            self.violation(sym, base, written_any)
        }
    }

    /// Joins `a` (taken when `sel` is true) and `b` as a `Mux`.
    pub(super) fn mux_state(
        &mut self,
        form: SelectForm,
        sel: SigId,
        a: &SymState,
        b: &SymState,
    ) -> R<SymState> {
        let w = self.ctx.width(a.cur);
        let sel_defined = self.ctx.is_defined(sel);
        let cur = if a.cur == b.cur {
            a.cur
        } else {
            self.ctx.emit(Op::Mux { form }, &[sel, a.cur, b.cur], w)?
        };
        let same = a.cur == b.cur;
        let def = zip_with(&a.def, &b.def, |x, y| x && y && (sel_defined || same));
        let st = SymState {
            cur,
            written: zip_with(&a.written, &b.written, |x, y| x || y),
            assigned: zip_with(&a.assigned, &b.assigned, |x, y| x && y),
            def,
        };
        if all_set(&st.def) {
            self.ctx.mark_defined(st.cur);
        }
        Ok(st)
    }

    // ---- if ----

    #[allow(clippy::too_many_lines, reason = "one pass: arms, continuation, join")]
    fn conditional(&mut self, n: &Node) -> R<()> {
        let ast = self.ctx.ast;
        let check = Check::of(n)?;
        // The chain: `if`, `else if` ..., and the final `else` if there is one.
        let mut arms: Vec<(&Node, &Node)> = Vec::new();
        let mut tail: Option<&Node> = None;
        let mut cur = n;
        loop {
            let cond = condition(ast, cur)?;
            arms.push((cond, child(ast, cur, "ifTrue")?));
            match ast.child(cur, "ifFalse").map_err(one)? {
                Some(f) if f.kind == "Conditional" && Check::of(f)? == Check::None => cur = f,
                Some(f) => {
                    tail = Some(f);
                    break;
                }
                None => break,
            }
        }
        // Fold the constant conditions: a false arm is dropped; a true arm ends the chain.
        let mut live: Vec<(SigId, &Node)> = Vec::new();
        for (cond, body) in arms {
            if let Some(bits) = self.ctx.const_of(cond)? {
                match truth(&bits) {
                    Some(true) => {
                        tail = Some(body);
                        break;
                    }
                    Some(false) => continue,
                    None => {}
                }
            }
            let c = self.read(cond)?;
            let sel = if self.ctx.width(c) > 1 {
                self.ctx.emit(Op::RedOr, &[c], 1)?
            } else {
                c
            };
            live.push((sel, body));
        }
        if live.is_empty() {
            return match tail {
                Some(t) => self.stmt(t),
                None => Ok(()),
            };
        }
        let mut branches = Vec::new();
        let mut rets = Vec::new();
        for (_, body) in &live {
            branches.push(self.branch(Some(body))?);
            rets.push(self.last_returned);
        }
        let tail_branch = match tail {
            Some(t) => Some(self.branch(Some(t))?),
            None => None,
        };
        let tail_ret = tail.map(|_| self.last_returned);
        let form = check.form(SelectForm::If);
        let syms: BTreeSet<NodeId> = branches
            .iter()
            .chain(tail_branch.iter())
            .flat_map(|b| b.keys().copied())
            .collect();
        // A subroutine: when some arms return and exactly one goes on, the statements after
        // the construct belong to that arm.
        if self.sub.is_some() && check == Check::None {
            let tail_falls = tail_branch.is_none() || tail_ret == Some(false);
            let fall_arms: Vec<usize> = (0..live.len()).filter(|k| !rets[*k]).collect();
            let any_ret = rets.iter().any(|r| *r) || tail_ret == Some(true);
            if any_ret && fall_arms.len() + usize::from(tail_falls) == 1 {
                let fall = if tail_falls {
                    Fall::Tail
                } else {
                    Fall::Arm(fall_arms[0])
                };
                let fall_branch: Branch = match fall {
                    Fall::Tail => tail_branch.clone().unwrap_or_default(),
                    Fall::Arm(k) => branches[k].clone(),
                };
                let arms: Vec<(SigId, Branch)> =
                    live.iter().map(|(s, _)| *s).zip(branches).collect();
                self.frames.push(BTreeMap::new());
                for (sym, st) in fall_branch {
                    self.put(sym, st);
                }
                self.open_conts += 1;
                self.pend.push(Pending {
                    arms,
                    tail: tail_branch,
                    fall,
                    form: SelectForm::If,
                    frame: self.frames.len() - 1,
                });
                return Ok(());
            }
        }
        // Several conditions true is a violation of `unique` and `unique0`, with or without
        // `else` (owner ruling of the semantics page).
        let multi = if matches!(check, Check::Unique | Check::Unique0) && live.len() > 1 {
            let conds: Vec<SigId> = live.iter().map(|(s, _)| *s).collect();
            Some(self.more_than_one(&conds)?)
        } else {
            None
        };
        for sym in syms {
            let base = self.base_state(sym)?;
            let width = base.written.len();
            let mut written_any = vec![false; width];
            for b in &branches {
                if let Some(s) = b.get(&sym) {
                    written_any = zip_with(&written_any, &s.written, |x, y| x || y);
                }
            }
            let mut acc = match &tail_branch {
                Some(t) => t.get(&sym).cloned().unwrap_or_else(|| base.clone()),
                None => self.fallthrough(sym, check, &base, &written_any)?,
            };
            for (k, (sel, _)) in live.iter().enumerate().rev() {
                let s = branches[k]
                    .get(&sym)
                    .cloned()
                    .unwrap_or_else(|| base.clone());
                acc = self.mux_state(form, *sel, &s, &acc)?;
            }
            if let Some(m) = multi {
                let v = self.violation(sym, &base, &written_any)?;
                acc = self.mux_state(SelectForm::Unique, m, &v, &acc)?;
            }
            self.put(sym, acc);
        }
        Ok(())
    }

    /// A 1-bit signal that is true when two or more of the 1-bit signals `sels` are true.
    fn more_than_one(&mut self, conds: &[SigId]) -> R<SigId> {
        // later[k]: some signal after k is true.
        let mut later: Option<SigId> = None;
        let mut out: Option<SigId> = None;
        for s in conds.iter().rev() {
            if let Some(l) = later {
                let both = self.ctx.emit(Op::And, &[*s, l], 1)?;
                out = Some(match out {
                    Some(o) => self.ctx.emit(Op::Or, &[o, both], 1)?,
                    None => both,
                });
                later = Some(self.ctx.emit(Op::Or, &[*s, l], 1)?);
            } else {
                later = Some(*s);
            }
        }
        match out {
            Some(o) => Ok(o),
            // Fewer than two conditions cannot both be true.
            None => self.ctx.constant(Bits4::repeat(Bit4::Zero, 1)),
        }
    }

    // ---- case ----

    /// Lowers a `case`. `rest` are the statements that follow it in its list, when the caller
    /// offers them: if the selector or a label may be x, each arm that can go on (every item,
    /// the `default`, and the case that no item matches when there is no `default` and no check
    /// keyword) is lowered followed by `rest`, so the statements after the construct run on the
    /// state of that arm only, as in the standard (IEEE 1800-2023 12.5, 13.4.1), and the arms
    /// join by the rules of the selector. The answer says whether `rest` was lowered; the case itself always is. Each
    /// lowering of `rest` is paid from a budget of [`DUP_BUDGET`] statements for the body; past
    /// it the statements are left to the caller (`EQV0182` when they cannot be lowered
    /// exactly).
    #[allow(clippy::too_many_lines, reason = "one pass: labels, branches, join")]
    fn case_with(&mut self, n: &Node, rest: &[&Node]) -> R<bool> {
        let ast = self.ctx.ast;
        let check = Check::of(n)?;
        let kind = text(n, "condition")?.to_owned();
        if !matches!(
            kind.as_str(),
            "Normal" | "WildcardXOrZ" | "WildcardJustZ" | "Inside"
        ) {
            return Err(malformed(n, "condition"));
        }
        let selector = child(ast, n, "expr")?;
        let sel = self.read(selector)?;
        let sel_w = self.ctx.width(sel);
        let sel_may_x = !self.ctx.is_defined(sel)
            && !carry_reads_type(self.ctx.rules, self.ctx.type_of(selector)?.four_state);
        let Some(Value::List(items)) = n.get("items") else {
            return Err(malformed(n, "items"));
        };
        // Labels, and the body of each item.
        let mut labels: Vec<(Label, usize)> = Vec::new();
        let mut bodies: Vec<&Node> = Vec::new();
        for it in items {
            let Value::Obj(fields) = it else {
                return Err(malformed(n, "items"));
            };
            let field = |k: &str| fields.iter().find(|(f, _)| f == k).map(|(_, v)| v);
            let Some(Value::List(exprs)) = field("expressions") else {
                return Err(malformed(n, "items"));
            };
            let Some(Value::Node(stmt)) = field("stmt") else {
                return Err(malformed(n, "items"));
            };
            let idx = bodies.len();
            bodies.push(ast.node(*stmt).map_err(one)?);
            for e in exprs {
                let Value::Node(id) = e else {
                    return Err(malformed(n, "items"));
                };
                let ex = ast.node(*id).map_err(one)?;
                for l in self.labels(ex, &kind, sel_w)? {
                    labels.push((l, idx));
                }
            }
        }
        let default_stmt = ast.child(n, "defaultCase").map_err(one)?;
        // The facts for the search: only a case at the top level of its block, which runs in
        // every step (`crate::map::facts`).
        if check != Check::None && self.frames.is_empty() && self.sub.is_none() {
            // A fact never changes the model or refuses the design: the selector is read by
            // the fold of its signal, which emits nothing.
            let sel_const = self.ctx.fold(sel);
            let wild = |l: &Label, i: usize| l.wild.get(i).copied().unwrap_or(false);
            // A constant label with an x or z bit no wildcard covers never matches a
            // two-valued selector: it adds no value to the fact.
            let cases: Vec<crate::map::facts::CaseLabel> = labels
                .iter()
                .filter(|(l, _)| {
                    l.konst.as_ref().is_none_or(|k| {
                        k.iter()
                            .enumerate()
                            .all(|(i, b)| wild(l, i) || matches!(b, Bit4::Zero | Bit4::One))
                    })
                })
                .map(|(l, _)| crate::map::facts::CaseLabel {
                    sig: l.sig,
                    cube: l.konst.as_ref().map(|k| {
                        Bits4::new(
                            k.iter()
                                .enumerate()
                                .map(|(i, b)| if wild(l, i) { Bit4::X } else { *b })
                                .collect(),
                        )
                    }),
                })
                .collect();
            let module = self.ctx.module.name.clone();
            let at = crate::ast::place(&ast.files, n);
            let word = match check {
                Check::Unique => crate::map::facts::Check::Unique,
                Check::Unique0 => crate::map::facts::Check::Unique0,
                Check::Priority | Check::None => crate::map::facts::Check::Priority,
            };
            let facts = crate::map::facts::case_facts(
                &module,
                &at,
                word,
                default_stmt.is_some(),
                (sel, sel_w),
                sel_const.as_ref(),
                &cases,
            );
            self.ctx.facts.extend(facts);
        }
        // Cover and overlap need every label to be a constant.
        let all_const = labels.iter().all(|(l, _)| l.konst.is_some());
        // A case on a constant selector runs the first item whose label matches, or the default,
        // and no other (IEEE 1800-2023 12.5): the others are dead, as the branches of an `if` with a
        // constant condition, so a variable they leave unassigned is no latch. A checked case that
        // the constant violates (no item and no default, or two items of a `unique` one) stays
        // for the rule below.
        if all_const
            && let Some(sbits) = self.ctx.const_of(selector)?
            && sbits.is_two_valued()
        {
            let mut hits: Vec<usize> = labels
                .iter()
                .filter(|(l, _)| {
                    l.konst.as_ref().is_some_and(|k| {
                        sbits.bits().iter().enumerate().all(|(i, sb)| {
                            l.wild.get(i).copied().unwrap_or(false) || k.get(i) == Some(sb)
                        })
                    })
                })
                .map(|(_, idx)| *idx)
                .collect();
            hits.dedup();
            let live = match hits.first() {
                Some(idx) => Some(bodies[*idx]),
                None => default_stmt,
            };
            let violated = match check {
                Check::None => false,
                Check::Priority => live.is_none(),
                Check::Unique | Check::Unique0 => live.is_none() || hits.len() > 1,
            };
            if !violated {
                return match live {
                    Some(body) => self.stmt(body).map(|()| false),
                    None => Ok(false),
                };
            }
        }
        // Items that cover every value of the selector leave no value for the default (12.5): it
        // is dead, so a variable it leaves unassigned is no latch.
        let full = all_const && covers(self.ctx, sel, &labels);
        // A checked case without `default` has a violation state for no match, and the
        // statements after it would widen that x; they stay with the caller.
        let checked_open = default_stmt.is_none() && check != Check::None;
        let (default_stmt, dead_default) = if full {
            (None, default_stmt)
        } else {
            (default_stmt, None)
        };
        let may_x = sel_may_x || labels.iter().any(|(l, _)| l.may_x);
        let implicit_arm = default_stmt.is_none() && check == Check::None && !full;
        let has_default = default_stmt.is_some() || dead_default.is_some();
        let arms_n = bodies.len() + usize::from(has_default || implicit_arm);
        let carry = !rest.is_empty()
            && !checked_open
            && may_x
            && self.sub.is_some()
            && arms_n.saturating_mul(rest.len()) <= self.dup_left;
        if carry {
            self.dup_left -= arms_n * rest.len();
        }
        let mut branches = Vec::new();
        for b in &bodies {
            branches.push(if carry {
                self.branch_seq(&Self::with_rest(b, rest))?
            } else {
                self.branch(Some(b))?
            });
        }
        let default_branch = match default_stmt {
            Some(d) if carry => Some(self.branch_seq(&Self::with_rest(d, rest))?),
            Some(d) => Some(self.branch(Some(d))?),
            None if carry && implicit_arm => Some(self.branch_seq(rest)?),
            None => None,
        };
        // What a dead default gives, for the operand of the select that no value takes.
        let dead_branch = match dead_default {
            Some(d) if carry => Some(self.branch_seq(&Self::with_rest(d, rest))?),
            Some(d) => Some(self.branch(Some(d))?),
            None => None,
        };
        let form = check.form(SelectForm::Case);
        let syms: BTreeSet<NodeId> = branches
            .iter()
            .chain(default_branch.iter())
            .flat_map(|b| b.keys().copied())
            .collect();
        // `unique` and `unique0`, with or without `default`: two matching items violate the
        // construct (owner ruling of the semantics page); the default covers no match only.
        let one_match = matches!(check, Check::Unique | Check::Unique0);
        let multi_static = if one_match && all_const {
            overlaps(&labels, sel_w as usize)
        } else {
            Vec::new()
        };
        let multi_dynamic = if one_match && !all_const {
            Some(self.multi_match(sel, &labels, bodies.len())?)
        } else {
            None
        };
        for sym in syms {
            let base = self.base_state(sym)?;
            let width = base.written.len();
            let mut written_any = vec![false; width];
            for b in branches.iter().chain(default_branch.iter()) {
                if let Some(s) = b.get(&sym) {
                    written_any = zip_with(&written_any, &s.written, |x, y| x || y);
                }
            }
            let item_states: Vec<SymState> = branches
                .iter()
                .map(|b| b.get(&sym).cloned().unwrap_or_else(|| base.clone()))
                .collect();
            // The default operand, and the state that joins the masks.
            let (default_state, count_default) = match &default_branch {
                Some(d) => (d.get(&sym).cloned().unwrap_or_else(|| base.clone()), true),
                None if full => {
                    // No value takes this operand, so what it holds changes neither rail. The text
                    // says what the design has there (the dead default, or the value from before the
                    // case), and synthesis reads the same text: with another value gold gets a term
                    // that the netlist has not. A bit without a value there is no latch.
                    let dead = dead_branch.as_ref().map(|b| b.get(&sym).unwrap_or(&base));
                    let whole = |s: &&SymState| {
                        let bits = s.assigned.iter().zip(&written_any);
                        bits.into_iter().all(|(a, w)| *a || !*w)
                    };
                    let last = || item_states.last().cloned().unwrap_or_else(|| base.clone());
                    (dead.filter(whole).cloned().unwrap_or_else(last), false)
                }
                None => (self.fallthrough(sym, check, &base, &written_any)?, true),
            };
            let viol = if multi_static.is_empty() && multi_dynamic.is_none() {
                None
            } else {
                Some(self.violation(sym, &base, &written_any)?)
            };
            let mut st = self.select_state(
                form,
                sel,
                &labels,
                &item_states,
                &default_state,
                count_default,
                &multi_static,
                viol.as_ref(),
            )?;
            if let (Some(m), Some(v)) = (multi_dynamic, viol.as_ref()) {
                st = self.mux_state(SelectForm::Unique, m, v, &st)?;
            }
            self.put(sym, st);
        }
        Ok(carry)
    }

    /// The statements `b` followed by `rest`.
    fn with_rest<'n>(b: &'n Node, rest: &[&'n Node]) -> Vec<&'n Node> {
        let mut v = vec![b];
        v.extend_from_slice(rest);
        v
    }

    /// The labels of one item expression.
    #[allow(clippy::single_match_else, reason = "a constant label or a signal")]
    fn labels(&mut self, ex: &Node, kind: &str, sel_w: u32) -> R<Vec<Label>> {
        if ex.kind == "ValueRange" {
            return self.range_labels(ex, sel_w);
        }
        // slang writes no value for a label like `{2'b1?, 2'd3}`.
        let konst = constant_pattern(self.ctx, ex)?;
        let mut label = match konst {
            Some(bits) => {
                let mut v: Vec<Bit4> = bits.bits().to_vec();
                let wild: Vec<bool> = v
                    .iter()
                    .map(|b| match kind {
                        "WildcardJustZ" => *b == Bit4::Z,
                        "WildcardXOrZ" | "Inside" => matches!(b, Bit4::X | Bit4::Z),
                        _ => false,
                    })
                    .collect();
                for (b, w) in v.iter_mut().zip(&wild) {
                    if *w {
                        *b = Bit4::Zero;
                    }
                }
                let wild = if wild.iter().any(|w| *w) {
                    wild
                } else {
                    Vec::new()
                };
                let sig = self.ctx.constant(Bits4::new(v.clone()))?;
                Label {
                    sig,
                    wild,
                    konst: Some(v),
                    may_x: false,
                }
            }
            None => {
                let sig = self.read(ex)?;
                let may_x = !self.ctx.is_defined(sig);
                Label {
                    sig,
                    wild: Vec::new(),
                    konst: None,
                    may_x,
                }
            }
        };
        if self.ctx.width(label.sig) != sel_w {
            return Err(invariant(
                ex,
                &format!(
                    "the item has {} bits, the selector {sel_w}",
                    self.ctx.width(label.sig)
                ),
            ));
        }
        if label.wild.is_empty() {
            label.wild = Vec::new();
        }
        Ok(vec![label])
    }

    /// The cubes of a constant range `[low:high]` of `case inside`.
    fn range_labels(&mut self, ex: &Node, sel_w: u32) -> R<Vec<Label>> {
        let ast = self.ctx.ast;
        if text(ex, "rangeKind")? != "Simple" {
            return Err(unsupported(ex, "a range with a tolerance"));
        }
        if sel_w > MAX_RANGE_WIDTH {
            return Err(unsupported(
                ex,
                "a range over a selector of more than 120 bits",
            ));
        }
        let bound = |me: &mut Self, key: &str| -> R<u128> {
            let b = child(ast, ex, key)?;
            let Some(bits) = me.ctx.const_of(b)? else {
                return Err(unsupported(
                    ex,
                    "a range with a bound that is not a constant",
                ));
            };
            let mut v = 0u128;
            for (i, bit) in bits.bits().iter().enumerate() {
                match bit {
                    Bit4::One => v |= 1u128 << i,
                    Bit4::Zero => {}
                    _ => return Err(unsupported(ex, "a range with an x or z bound")),
                }
            }
            if me.ctx.type_of(b)?.signed && bits.bits().last() == Some(&Bit4::One) {
                return Err(unsupported(ex, "a range with a negative bound"));
            }
            Ok(v)
        };
        let (mut lo, hi) = (bound(self, "left")?, bound(self, "right")?);
        let mut out = Vec::new();
        while lo <= hi {
            // The largest aligned block that starts at lo and ends by hi.
            let mut k = 0u32;
            while k < sel_w && lo.trailing_zeros() > k && lo + (1u128 << (k + 1)) - 1 <= hi {
                k += 1;
            }
            let wild: Vec<bool> = (0..sel_w).map(|i| i < k).collect();
            let bits: Vec<Bit4> = (0..sel_w)
                .map(|i| {
                    if i >= k && lo >> i & 1 == 1 {
                        Bit4::One
                    } else {
                        Bit4::Zero
                    }
                })
                .collect();
            let sig = self.ctx.constant(Bits4::new(bits.clone()))?;
            out.push(Label {
                sig,
                wild: if k > 0 { wild } else { Vec::new() },
                konst: Some(bits),
                may_x: false,
            });
            lo += 1u128 << k;
        }
        Ok(out)
    }

    /// A 1-bit signal that is true when two or more items match the selector: for labels that
    /// are not all constants, from the `==` of each label (the match is x when the selector or
    /// a label has an x bit).
    fn multi_match(&mut self, sel: SigId, labels: &[(Label, usize)], items: usize) -> R<SigId> {
        let mut m: Vec<Option<SigId>> = vec![None; items];
        for (l, item) in labels {
            let eq = match &l.konst {
                Some(k) if !l.wild.is_empty() => self.ctx.emit(
                    Op::WildEq {
                        pattern: Bits4::new(
                            k.iter()
                                .zip(&l.wild)
                                .map(|(b, w)| if *w { Bit4::X } else { *b })
                                .collect(),
                        ),
                    },
                    &[sel],
                    1,
                )?,
                _ => self.ctx.emit(Op::Eq, &[sel, l.sig], 1)?,
            };
            m[*item] = Some(match m[*item] {
                Some(o) => self.ctx.emit(Op::Or, &[o, eq], 1)?,
                None => eq,
            });
        }
        let present: Vec<SigId> = m.into_iter().flatten().collect();
        self.more_than_one(&present)
    }

    /// The joined state of one variable over the items of a case.
    #[allow(clippy::too_many_arguments, reason = "the pieces of one join")]
    fn select_state(
        &mut self,
        form: SelectForm,
        sel: SigId,
        labels: &[(Label, usize)],
        items: &[SymState],
        default: &SymState,
        count_default: bool,
        overlaps: &[(Vec<Bit4>, Vec<bool>)],
        viol: Option<&SymState>,
    ) -> R<SymState> {
        let w = self.ctx.width(default.cur);
        let sel_w = self.ctx.width(sel) as usize;
        let mut args = vec![sel];
        let mut wild: Vec<Vec<bool>> = Vec::new();
        let mut any_wild = false;
        let mut labels_defined = true;
        // The overlap cubes first: where two items match, the value is the violation.
        if let Some(v) = viol {
            for (bits, mask) in overlaps {
                let label = self.ctx.constant(Bits4::new(bits.clone()))?;
                args.push(label);
                args.push(v.cur);
                any_wild |= mask.iter().any(|b| *b);
                wild.push(mask.clone());
            }
        }
        for (l, item) in labels {
            args.push(l.sig);
            args.push(items[*item].cur);
            labels_defined &= self.ctx.is_defined(l.sig);
            any_wild |= !l.wild.is_empty();
            wild.push(if l.wild.is_empty() {
                vec![false; sel_w]
            } else {
                l.wild.clone()
            });
        }
        if wild.is_empty() {
            // No label at all: the default is the only value.
            return Ok(default.clone());
        }
        args.push(default.cur);
        let cur = self.ctx.emit(
            Op::Select {
                form,
                wild: if any_wild { wild } else { Vec::new() },
            },
            &args,
            w,
        )?;
        let sel_defined = self.ctx.is_defined(sel) && labels_defined;
        let mut states: Vec<&SymState> = items.iter().collect();
        if count_default {
            states.push(default);
        }
        if let Some(v) = viol
            && !overlaps.is_empty()
        {
            states.push(v);
        }
        let n = default.written.len();
        let mut written = vec![false; n];
        let mut assigned = vec![true; n];
        let mut def = vec![sel_defined; n];
        for s in &states {
            written = zip_with(&written, &s.written, |x, y| x || y);
            assigned = zip_with(&assigned, &s.assigned, |x, y| x && y);
            def = zip_with(&def, &s.def, |x, y| x && y);
        }
        if !count_default {
            for (w, d) in written.iter_mut().zip(&default.written) {
                *w |= *d;
            }
        }
        let st = SymState {
            cur,
            written,
            assigned,
            def,
        };
        if all_set(&st.def) {
            self.ctx.mark_defined(st.cur);
        }
        Ok(st)
    }
}

/// The index expressions of every select in the expression `e`, not those of a called body.
fn select_indices<'a>(ast: &'a Ast, e: &'a Node) -> Vec<&'a Node> {
    let mut out = Vec::new();
    let mut stack = vec![e];
    while let Some(n) = stack.pop() {
        let keys: &[&str] = match n.kind.as_str() {
            "ElementSelect" => &["selector"],
            "RangeSelect" => &["left", "right"],
            _ => &[],
        };
        for k in keys {
            if let Ok(Some(c)) = ast.child(n, k) {
                out.push(c);
            }
        }
        let mut values: Vec<&Value> = n
            .fields
            .iter()
            .filter(|(k, _)| k != "type")
            .map(|(_, v)| v)
            .collect();
        while let Some(v) = values.pop() {
            match v {
                Value::Node(id) => stack.extend(ast.node(*id)),
                Value::List(items) => values.extend(items),
                Value::Obj(items) => values.extend(items.iter().map(|(_, i)| i)),
                _ => {}
            }
        }
    }
    out
}

/// The index and bound expressions of an lvalue, outermost select first.
pub(super) fn index_nodes<'a>(ast: &'a Ast, left: &'a Node) -> Vec<&'a Node> {
    let mut out = Vec::new();
    let mut stack = vec![left];
    while let Some(n) = stack.pop() {
        let keys: &[&str] = match n.kind.as_str() {
            "ElementSelect" => &["selector", "value"],
            "RangeSelect" => &["left", "right", "value"],
            "MemberAccess" => &["value"],
            _ => &[],
        };
        for k in keys {
            if let Ok(Some(c)) = ast.child(n, k) {
                if *k == "value" {
                    stack.push(c);
                } else {
                    out.push(c);
                }
            }
        }
        for v in stream::target_operands(n) {
            if let Value::Node(id) = v
                && let Ok(c) = ast.node(*id)
            {
                stack.push(c);
            }
        }
    }
    out
}

/// The `if` condition of a conditional statement: one expression, no pattern, no `&&&`.
fn condition<'a>(ast: &'a Ast, n: &Node) -> R<&'a Node> {
    match n.get("conditions") {
        Some(Value::List(items)) if items.len() == 1 => match items.first() {
            Some(Value::Obj(members)) => {
                if members.iter().any(|(k, _)| k == "pattern") {
                    return Err(unsupported(n, "a condition with a pattern"));
                }
                match members.iter().find(|(k, _)| k == "expr") {
                    Some((_, Value::Node(id))) => ast.node(*id).map_err(one),
                    _ => Err(malformed(n, "conditions")),
                }
            }
            _ => Err(malformed(n, "conditions")),
        },
        Some(Value::List(_)) => Err(unsupported(n, "a condition with `&&&`")),
        _ => Err(malformed(n, "conditions")),
    }
}

/// The cubes (bits and wildcard mask) where the constant labels of two different items both
/// match. A plain label is looked up in a hash; a wildcard label is compared with the earlier
/// labels.
fn overlaps(labels: &[(Label, usize)], width: usize) -> Vec<(Vec<Bit4>, Vec<bool>)> {
    let mut plain: HashMap<Vec<Bit4>, usize> = HashMap::new();
    let mut plain_order: Vec<(&[Bit4], usize)> = Vec::new();
    let mut wild: Vec<(&[Bit4], &[bool], usize)> = Vec::new();
    let mut seen: BTreeSet<(Vec<Bit4>, Vec<bool>)> = BTreeSet::new();
    let mut out = Vec::new();
    let mut add = |bits: Vec<Bit4>, mask: Vec<bool>, out: &mut Vec<(Vec<Bit4>, Vec<bool>)>| {
        if seen.insert((bits.clone(), mask.clone())) {
            out.push((bits, mask));
        }
    };
    let matches_cube =
        |v: &[Bit4], bits: &[Bit4], mask: &[bool]| (0..width).all(|i| mask[i] || v[i] == bits[i]);
    for (l, item) in labels {
        let Some(k) = &l.konst else { continue };
        if l.wild.is_empty() {
            if plain.get(k).is_some_and(|i| i != item)
                || wild
                    .iter()
                    .any(|(b, m, i)| i != item && matches_cube(k, b, m))
            {
                add(k.clone(), vec![false; width], &mut out);
            }
            plain.entry(k.clone()).or_insert(*item);
            plain_order.push((k, *item));
        } else {
            for (v, i) in &plain_order {
                if i != item && matches_cube(v, k, &l.wild) {
                    add(v.to_vec(), vec![false; width], &mut out);
                }
            }
            for (b, m, i) in &wild {
                if i == item {
                    continue;
                }
                let both = (0..width).all(|j| m[j] || l.wild[j] || b[j] == k[j]);
                if both {
                    let mask: Vec<bool> = (0..width).map(|j| m[j] && l.wild[j]).collect();
                    let bits: Vec<Bit4> = (0..width)
                        .map(|j| {
                            if mask[j] {
                                Bit4::Zero
                            } else if m[j] {
                                k[j]
                            } else {
                                b[j]
                            }
                        })
                        .collect();
                    add(bits, mask, &mut out);
                }
            }
            wild.push((k, &l.wild, *item));
        }
    }
    out
}
