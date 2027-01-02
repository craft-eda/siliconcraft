//! Hold arms inside a `onehot_mux`.
//!
//! The merge of the paths of a `case` is one `onehot_mux` over the hits, and a path that keeps
//! the register is an entry that is the register output `q`. The control pass sees a hold only as
//! a `mux` with `q` as an arm, so such an entry hides it. [`normalise_module`] splits the entry
//! off: for a `onehot_mux` of the data of a register (reached through the holds and constant
//! branches as `ff_extract` peels them) whose select is proved exclusive by its decode
//! (`craft_word::select_decode_under`) and whose entry `k` is `q`,
//!
//! ```text
//! onehot_mux(sel, d0, .., q, .., dn)  =  mux(sel[k], q, onehot_mux(sel without bit k, d without k))
//! ```
//!
//! With the bit `k` set the select is not set elsewhere (exclusive), so both sides are `q`; with
//! it clear the select of the rest is the select of the original, and both are `undef` together
//! where it has no bit or the value of the one set bit. With one entry left the value is that
//! entry, which is exact only where the select is also total (some bit always set). The
//! controls then take `mux(sel[k], q, rest)` as a hold. When several entries are `q`, all of them
//! go at once and `sel[k]` is the flat `or` of their select bits (the select is exclusive, so
//! the register holds when any is set). One split for each entry would join each removed bit
//! into the residual select, and the bit of the next entry would be that nested chain: the
//! enable would read a chain as deep as the number of entries. The rewrite is checked by the runner of
//! the pass against the input, like the rest of the pass.
//!
//! Narrow registers. No split is made in a register of fewer than [`HOLD_MIN_BITS`] bits, unless
//! the walk goes through the `extract` of an array row or went through it in an earlier round
//! (a split removes the `extract`): the enable of such a register may get no
//! clock gate, and is then logic in front of the data pin that reads the whole hold condition.
//! The hold stays an entry of the data, where the mapper weighs it with the rest of the cone.
//!
//! Totality under the path. The data of the register only matters where the register takes it:
//! the enable of the register is set, and each multiplexer of the peeled chain (an earlier
//! split `mux(sel[j], q, rest)` or a hold) picks the arm on the path to the `onehot_mux`. Those
//! conditions hold wherever the value of the `onehot_mux` is read, so the select needs to be
//! total only there (`craft_word::select_decode_under` with the conditions as assumptions). The
//! argument for the entry that is left alone: at a point where the conditions hold and a bit
//! of the select is set, the exclusive select has one bit, so `mux(sel[k], q, e)` is `q` when
//! that bit is `k` and `e` when it is the other; at a point where the conditions do not hold
//! the value of the `onehot_mux` is not read, because the multiplexers above it or the enable
//! take another arm, so both sides of the register agree there. The two forms of the next state
//! of the register are equal at every point, with no refinement of `undef`: a select that is
//! not total even under the conditions stays, and `undef` stays for the pass `refine_undef`.
//! Each condition that is no decode of constants is dropped, which keeps the answer sound.
//!
//! Shared multiplexers. The split of the last two entries is exact only under the conditions of
//! the path, so a multiplexer of the path that another op reads would show that reader a value
//! where it had `undef`. When any multiplexer from the register down to the entry has another
//! reader, the split builds a private copy of the path for the register and leaves the shared
//! ops as they are. A split that leaves two or more entries is an equality everywhere (the
//! residual select keeps its decode: the dropped bit is joined to another positive bit of it, so
//! it stays total whenever the select was), and edits the parent in place.
//!
//! Conditional hold entries. A register file written from a `case` is one array register, and
//! after `sroa` each row reads the one wide `onehot_mux` of the paths through an `extract`; the
//! entry of path `k` is a `concat` of the rows, and the part of the row is `mux(c, x, q)`: the
//! path writes the row when `c` and keeps it otherwise. The walk goes through the `extract` and
//! reads the part of the row of each entry (a part of a `concat` that the window of the `extract`
//! covers exactly). An entry that is `mux(c, x, q)` (or with the arms swapped) holds when its
//! select bit is set and `c` takes the arm `q`; with an exclusive select that makes it the same
//! split as an entry that is `q`: the hold bit gets `and(sel[k], hold condition)`, and the entry
//! stays in the rest with the value `x`, which is the value of the entry wherever the bit is
//! clear and `sel[k]` is set. The same argument as above gives the equality, `undef` included.
//! The bit of the row is then the flat `or` of its paths, so each row has the enable of its write.
//!
//! Two arms of a `mux`. After `canonicalize` has joined the equal entries, the two paths of a
//! `case` are `mux(c, a, b)`, not a `onehot_mux`. The rule is general, not tied to a `case`: it
//! takes every `mux` on the data of a register of at least [`HOLD_MIN_BITS`] bits (or of a row,
//! through an `extract`) that is no step of the register (no arm is `q` or a constant) and has an
//! arm that holds, for example the data
//! of `if (a) r <= x; else if (b) r <= y;`. The `mux` is the same split with the select `(c, !c)`,
//! which is exclusive and total: the hold bit is the `or` of `c` (or `!c`) and the condition of
//! each arm that holds, and the rest is `mux(c, x_a, x_b)`. It is an equality everywhere, so a
//! shared multiplexer needs no copy. An `extract` is taken only when its operand is a
//! `onehot_mux` or such a `mux`; a wide reset or hold under it is a step, which the walk would
//! have to put on the chain below the window.
//!
//! Holds below an entry. A register written under nested conditions (an `if` inside a branch of
//! a `case` inside another `case`) holds in an entry of an entry: the first node that is no step
//! has no entry that is `q` or `mux(c, x, q)`, and the hold is deeper. As the generic register
//! passes collect every pattern of selects under which the data is the register \[@yosys-dff\],
//! the walk then goes down the entries of that node, depth first in entry order, to the first
//! node that has a hold entry and splits as an equality with no condition of the path (a `mux`,
//! or a `onehot_mux` with a select proved exclusive and, when one entry is left, total). That
//! split makes the entry of its parent `mux(bit, q, rest)`, a conditional hold entry, and the
//! parent splits in the next round, up to the first node. In the end the data is
//! `mux(h, q, d')`, with `h` the condition under which the data is `q` and `d'` the tree without
//! the arms that hold, and the controls take `!h` as the enable. Each split is an equality, so
//! every op of the path keeps its value. The walk goes only into an entry that nothing else
//! reads: a shared node stays for its other readers and the register keeps it as data. It goes
//! down only where the controls would take the hold (not below a reset that acts under the
//! enable, nor past a step that ends the peeling: the rule of `plan`, `peel`), and it looks at
//! most at [`NEST_WORK`] entries of one register in one round, counted before a node is read;
//! it goes only into a register of at least [`HOLD_MIN_BITS`] bits (a narrower register may get
//! no clock gate of its own, its enable then becomes logic in front of the data pin where no
//! library flop carries it, and the nested condition, often the stall and branch logic,
//! lengthens that path);
//! past that the register keeps what the earlier rounds made. A round of one register costs at
//! most `MAX_DEPTH + NEST_WORK` steps, and each round makes one split, so the work of a register
//! is bounded by the nodes of its data tree times that bound.
//!
//! The run-time check (`verify_splits` of `split_check.rs`) compares the module before and after
//! exactly, two-valued under one completion of every free value: the outputs, the operands of
//! the other sinks and the next state of each register, on the same patterns.
//!
//! Cost. Take a register file of `R` rows written from `K` paths: `R` registers read one wide
//! `onehot_mux` of `K` entries, each a `concat` of `R` parts. The walk of at most [`MAX_DEPTH`]
//! multiplexers of each register is one task (`craft_kernel::try_map`, read-only); the part of the
//! row of each entry is found by `part_at` on the index of the large `concat` ops of the module
//! (`Concats`, made once for the module, `R log R` to look up the rows of one entry), so one
//! register costs `K log R`. The decode of a select is made once for each select (`Decodes`,
//! one `OnceLock` for each, shared by the tasks), not once for each row; the decode under the
//! conditions of the path is made only where one entry is left, where totality decides. The
//! edits are applied in register order in rounds: a register whose walk a shared op made stale
//! is walked again in the next round, and a round applies at least the first edit, so the rounds
//! are at most the nodes split on the data of one register plus one. Each edit builds `O(K)`
//! ops (the hold bits, the rest of the entries, one `not` for each value, shared by the rows);
//! the entries of a wide op that the rows share are listed for removal once, `O(K R)` in all,
//! and `kill_unread_among` keeps what a row still reads. A plain `mux` costs the walk and a few
//! ops. In all `O(K R log R)` time and `O(K R)` memory for the file, which is the size of the
//! rows' own data. The reader counts of a module are one sorted list of its operands, made only
//! when a split or a walk below an entry needs them, once in a round (one task makes them, the
//! others wait). After a round with edits the ops it left unread are removed (one scan of the
//! module) and the counts are made again in the next round that needs them, so the serial part
//! of a round is the module once; the rounds are few (the depth of the nesting of one register).
//! The check runs only on modules that were split: the patterns times twice the ops of the
//! module, with one task for each module.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use craft_api::diag::Diagnostic;
use craft_word::{
    OpId, OpKind, OpSpec, ResetKind, SelectDecode, ValueId, WModuleId, WordIr, select_decode_under,
};

use super::holds::{Concats, part_at};
use super::{ControlFault, Peel, Step, peel, step};

/// The most multiplexers of the data of one register that the walk goes through.
const MAX_DEPTH: usize = 256;

/// The most entries that the walk below a node without a hold entry looks at, for one register
/// in one round: each entry it passes and each entry of a node it reads for holds counts one.
const NEST_WORK: usize = 128;

/// The narrowest register a hold entry is split off, and the narrowest the walk below a node
/// without a hold entry goes into: the default of `synth.clock_gating.min_width`. A narrower
/// register may get no gate of its own, and its enable is then built as logic in front of the
/// data pin where no library flop carries it; the condition of the hold (often the stall and
/// branch logic) then lengthens the data path it was meant to leave. A row of an array
/// register, read through an `extract` in this round or an earlier one, is split at any width:
/// the rows of one file share the form of their enable and the file is what the split is for. The pass runs in `elaborate`,
/// before the library and the gating knobs are known, so the bound is fixed.
pub(crate) const HOLD_MIN_BITS: u32 = 4;

/// An entry of a `onehot_mux` that keeps the register.
#[derive(Clone)]
struct Held {
    /// The index of the entry.
    k: usize,
    /// `None` when the entry is `q`; else the entry is `mux(c, ..)` with the arm `q` taken when
    /// `c` is this value.
    cond: Option<(ValueId, bool)>,
    /// The value of the entry where it does not hold (`cond` is set).
    other: Option<ValueId>,
}

/// A `onehot_mux` that holds `q` as the entries `held`, reached from the data of a register
/// through the multiplexers of `chain` and, when set, the `extract` of `window`.
struct Hold {
    /// The value the register reads as its data when the walk is made.
    top: ValueId,
    /// The multiplexers from the register down: each with the operand that leads on.
    chain: Vec<(OpId, u32)>,
    onehot: OpId,
    /// The `extract` between the last multiplexer and the `onehot_mux`: the op, its lowest bit
    /// and its width.
    window: Option<(OpId, u32, u32)>,
    /// Every entry of the `onehot_mux` that keeps the register, ascending.
    held: Vec<Held>,
    /// The split is an equality without the conditions of the path (a node found below an entry,
    /// see [`nested`]): a multiplexer of the path that another op reads needs no copy.
    exact: bool,
}

/// The part of `v` at bits `low..low + width` when it is `v` itself or one part of a `concat`
/// that the window covers exactly (the part is found by [`part_at`]: a binary search in a large
/// `concat`, so the rows of a register file do not scan the `concat` of all rows each).
fn part(ir: &WordIr, idx: &Concats, v: ValueId, low: u32, width: u32) -> Option<ValueId> {
    if low == 0 && ir.value_width(v) == width {
        return Some(v);
    }
    let op = ir.value_op(v);
    if ir.op_kind(op) != OpKind::Concat {
        return None;
    }
    let (start, p, w) = part_at(ir, idx, op, low)?;
    (start == low && w == width).then_some(p)
}

/// The decode of each select without assumptions, made once for each select: the rows of a
/// register file share one wide `onehot_mux`, so every row asks for the same decode.
#[derive(Default)]
struct Decodes(Mutex<BTreeMap<u32, Arc<OnceLock<SelectDecode>>>>);

impl Decodes {
    fn whole(&self, ir: &WordIr, sel: ValueId) -> SelectDecode {
        let cell = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(sel.raw())
            .or_default()
            .clone();
        *cell.get_or_init(|| select_decode_under(ir, sel, &[]))
    }
}

/// The entries of a `onehot_mux` of `n` entries that stay in the rest of a split.
fn rest_count(n: usize, held: &[Held], fault: ControlFault) -> usize {
    if fault == ControlFault::OnehotRestHeld {
        n - held.len()
    } else {
        n - held.iter().filter(|h| h.cond.is_none()).count()
    }
}

/// Every one of the `n` entries is `q` itself.
fn all_q(held: &[Held], n: usize) -> bool {
    held.len() == n && held.iter().all(|h| h.cond.is_none())
}

/// The entries of `onehot` (operands after the select) that keep `q` in the window.
fn held_entries(
    ir: &WordIr,
    idx: &Concats,
    args: &[ValueId],
    q: ValueId,
    window: Option<(OpId, u32, u32)>,
    fault: ControlFault,
) -> Vec<Held> {
    let mut held = Vec::new();
    for (k, a) in args[1..].iter().enumerate() {
        let entry = match window {
            None => Some(*a),
            Some((_, low, width)) => part(ir, idx, *a, low, width),
        };
        let Some(entry) = entry else { continue };
        if entry == q {
            held.push(Held {
                k,
                cond: None,
                other: None,
            });
            continue;
        }
        let op = ir.value_op(entry);
        if fault == ControlFault::OnehotNoCondEntry || ir.op_kind(op) != OpKind::Mux {
            continue;
        }
        let arms = ir.op_args(op);
        let (cond, on_true, on_false) = (arms[0], arms[1], arms[2]);
        if on_true == on_false {
            continue;
        }
        let (when, other) = if on_false == q {
            (false, on_true)
        } else if on_true == q {
            (true, on_false)
        } else {
            continue;
        };
        held.push(Held {
            k,
            cond: Some((cond, when != (fault == ControlFault::OnehotCondFlip))),
            other: Some(other),
        });
    }
    held
}

/// Whether the operand of an `extract` is a wide value that the walk reads the row of: a
/// `onehot_mux`, or a `mux` that is no step of the register (a wide reset or hold is a step, and
/// the walk would put it on the chain below the window).
fn window_operand(ir: &WordIr, v: ValueId, q: ValueId) -> bool {
    match ir.op_kind(ir.value_op(v)) {
        OpKind::OnehotMux => true,
        OpKind::Mux => step(ir, v, q).is_none(),
        _ => false,
    }
}

/// What the walk of one register reads besides the module: the index of the `concat` ops, the
/// decodes of the selects, the reads of each value (made on first use) and the fault.
struct Walk<'a> {
    ir: &'a WordIr,
    idx: &'a Concats,
    decodes: &'a Decodes,
    reads: &'a OnceLock<Reads>,
    m: WModuleId,
    q: ValueId,
    /// The register is a row of an array register: an earlier round split it through the
    /// `extract` of its row, so it is split at any width.
    row: bool,
    fault: ControlFault,
}

impl Walk<'_> {
    fn reads_of(&self, v: ValueId) -> usize {
        self.reads
            .get_or_init(|| Reads::of(self.ir, self.m))
            .count(v)
    }
}

/// Where the walk of [`find`] stands at the first node that is no step of the register.
struct At<'a> {
    /// The value the register reads as its data.
    top: ValueId,
    /// The multiplexers from the register down.
    chain: Vec<(OpId, u32)>,
    /// The `extract` of the row the walk went through.
    window: Option<(OpId, u32, u32)>,
    /// What holds wherever the value of the data is read.
    path: &'a [(ValueId, bool)],
    /// The controls would take a hold at the end of the chain.
    takes: bool,
}

impl At<'_> {
    /// A split in a register below the bound is made only for a row of an array register: the
    /// walk went through the `extract` of the row, now or in an earlier round
    /// ([`HOLD_MIN_BITS`]).
    fn split_ok(&self, walk: &Walk<'_>) -> bool {
        self.window.is_some()
            || walk.row
            || !narrow(walk)
            || walk.fault == ControlFault::OnehotNarrow
    }

    fn hold(self, onehot: OpId, held: Vec<Held>) -> Hold {
        Hold {
            top: self.top,
            chain: self.chain,
            onehot,
            window: self.window,
            held,
            exact: false,
        }
    }

    /// The node below an entry of `node`, which has no hold entry itself ([`nested`]).
    fn below(self, walk: &Walk<'_>, node: OpId, takes: bool) -> Option<Hold> {
        if !takes || walk.fault == ControlFault::NestedNoDescend {
            return None;
        }
        if narrow(walk) && walk.fault != ControlFault::NestedNarrow {
            return None;
        }
        let mut chain = self.chain;
        let mut work = 0;
        let (onehot, held) = nested(walk, node, &mut chain, &mut work)?;
        Some(Hold {
            top: self.top,
            chain,
            onehot,
            window: None,
            held,
            exact: true,
        })
    }

    /// The split of the `onehot_mux` `o`, the first node that is no step.
    fn onehot(self, walk: &Walk<'_>, o: OpId) -> Option<Hold> {
        let (ir, fault) = (walk.ir, walk.fault);
        let args = ir.op_args(o);
        let mut held = held_entries(ir, walk.idx, &args, walk.q, self.window, fault);
        // `exclusive` does not read the assumptions: it is made once for the select.
        let proved =
            walk.decodes.whole(ir, args[0]).exclusive || fault == ControlFault::OnehotUnproved;
        if held.is_empty() {
            let takes = self.window.is_none() && proved && self.takes;
            return self.below(walk, o, takes);
        }
        // Every entry is `q`: the last stays as the one residual entry, which is exact where
        // the select is total.
        if all_q(&held, args.len() - 1) {
            held.pop();
        }
        let rest = rest_count(args.len() - 1, &held, fault);
        // Totality is read only when it decides: one entry is left.
        let total = rest > 1 || {
            let assumed: &[(ValueId, bool)] = if fault == ControlFault::OnehotNoAssumptions {
                &[]
            } else {
                self.path
            };
            select_decode_under(ir, args[0], assumed).total || fault == ControlFault::OnehotTotal
        };
        let ok = !held.is_empty() && proved && total && self.split_ok(walk);
        ok.then(|| self.hold(o, held))
    }

    /// The split of the `mux` `o` that is no step: no arm is `q` (or only a part of the row
    /// is), and two arms that may each hold are the two entries of a select `(c, !c)`,
    /// exclusive and total.
    fn mux(self, walk: &Walk<'_>, o: OpId) -> Option<Hold> {
        let args = walk.ir.op_args(o);
        if self.window.is_none() && args[1] == args[2] {
            return None;
        }
        let mut held = held_entries(walk.ir, walk.idx, &args, walk.q, self.window, walk.fault);
        if held.is_empty() {
            let takes = self.window.is_none() && self.takes;
            return self.below(walk, o, takes);
        }
        if held.len() == 2 && held.iter().all(|h| h.cond.is_none()) {
            held.pop();
        }
        self.split_ok(walk).then(|| self.hold(o, held))
    }
}

/// The register of the walk is narrower than the bound of the splits.
fn narrow(walk: &Walk<'_>) -> bool {
    walk.ir.value_width(walk.q) < HOLD_MIN_BITS
}

/// The first `onehot_mux` on the peeled data of register `op` that holds its output, if the
/// select proves exclusive (and total, under the conditions of the path, when the rest is one
/// entry). When the first node that is no step has no hold entry, the node below one of its
/// entries that has one (see [`nested`]).
fn find(walk: &Walk<'_>, op: OpId) -> Option<Hold> {
    let (ir, q, fault) = (walk.ir, walk.q, walk.fault);
    let top = ir.op_args(op)[1];
    let mut d = top;
    let mut chain = Vec::new();
    let mut window = None;
    // What holds wherever the value of the data is read: the enable of the register, and the
    // select of each multiplexer on the path with the value that takes the arm on the path.
    let mut path: Vec<(ValueId, bool)> = Vec::new();
    let shape = ir.reg_shape(op);
    if shape.is_some_and(|s| s.enable) {
        path.push((ir.op_args(op)[2], true));
    }
    // Whether the controls, which peel the chain by the rule of `plan` ([`peel`]), would take
    // a hold at the end of the chain walked so far.
    let mut taken_reset = shape.and_then(|s| s.reset);
    let mut gated = shape.is_some_and(|s| s.enable);
    let mut peeled = true;
    let takes_hold = |kind: Option<ResetKind>, peeled: bool| {
        fault == ControlFault::NestedUnderEnableReset
            || (peeled && matches!(peel(true, kind, false, fault), Peel::Take(_)))
    };
    for _ in 0..MAX_DEPTH {
        let o = ir.value_op(d);
        let kind = ir.op_kind(o);
        let first = kind == OpKind::OnehotMux || (kind == OpKind::Mux && step(ir, d, q).is_none());
        if first {
            let at = At {
                top,
                chain,
                window,
                path: &path,
                takes: takes_hold(taken_reset, peeled),
            };
            return if kind == OpKind::OnehotMux {
                at.onehot(walk, o)
            } else {
                at.mux(walk, o)
            };
        }
        match kind {
            OpKind::Extract
                if window.is_none()
                    && fault != ControlFault::OnehotNoWindow
                    && window_operand(ir, ir.op_args(o)[0], q) =>
            {
                window = Some((o, ir.op_attr(o)[0], ir.value_width(d)));
                d = ir.op_args(o)[0];
            }
            OpKind::Mux => {
                let args = ir.op_args(o);
                let st = step(ir, d, q)?;
                let hold = matches!(st, Step::Hold(..));
                if peeled {
                    match peel(hold, taken_reset, gated, fault) {
                        Peel::Take(after) => {
                            taken_reset = after;
                            gated |= hold;
                        }
                        Peel::Stop => peeled = false,
                    }
                }
                let next = match st {
                    Step::Hold(sel, take, x) => {
                        path.push((sel, take != (fault == ControlFault::OnehotFlipHold)));
                        x
                    }
                    Step::Reset(sel, active, _, x) => {
                        path.push((sel, active == (fault == ControlFault::OnehotFlipReset)));
                        x
                    }
                };
                let at = if args[1] == next { 1 } else { 2 };
                chain.push((o, at));
                d = next;
            }
            _ => return None,
        }
    }
    None
}

/// Below `node`, which has no entry that holds: the first node, in the order of the entries and
/// depth first, that has a hold entry and splits as an equality without the conditions of the
/// path, with the path to it pushed on `chain` (each node and the operand that leads on). The
/// split gives the entry of its parent the form `mux(bit, q, rest)`, a conditional hold entry,
/// so the parent splits in the next round, and so on up to the first node, whose split the
/// controls take as a hold: the enable is the negation of the condition under which the data
/// is `q`, and the data is the tree without the arms that hold.
///
/// The walk goes only into an entry that is a `mux` (no arm `q`) or a `onehot_mux` whose select
/// is proved exclusive, that nothing but its node reads (a shared node stays as it is for its
/// other readers, as the multiplexer trees of the generic register passes do \[@yosys-dff\]), and
/// it stops after [`NEST_WORK`] entries: the register keeps what the earlier rounds made.
fn nested(
    walk: &Walk<'_>,
    node: OpId,
    chain: &mut Vec<(OpId, u32)>,
    work: &mut usize,
) -> Option<(OpId, Vec<Held>)> {
    let (ir, q, fault) = (walk.ir, walk.q, walk.fault);
    let args = ir.op_args(node);
    for (at, e) in args.iter().enumerate().skip(1) {
        *work += 1;
        if *work > NEST_WORK && fault != ControlFault::NestedNoBudget {
            return None;
        }
        if *e == q {
            continue;
        }
        let o = ir.value_op(*e);
        let a = ir.op_args(o);
        let onehot = match ir.op_kind(o) {
            OpKind::Mux if a[1] != a[2] && a[1] != q && a[2] != q => false,
            OpKind::OnehotMux => true,
            _ => continue,
        };
        if fault != ControlFault::NestedShared && walk.reads_of(*e) > 1 {
            continue;
        }
        let whole = onehot.then(|| walk.decodes.whole(ir, a[0]));
        if whole.is_some_and(|d| !d.exclusive) && fault != ControlFault::OnehotUnproved {
            continue;
        }
        *work += a.len() - 1;
        if *work > NEST_WORK && fault != ControlFault::NestedNoBudget {
            return None;
        }
        chain.push((node, u32::try_from(at).unwrap_or(u32::MAX)));
        let held = held_entries(ir, walk.idx, &a, q, None, fault);
        if !held.is_empty() {
            // A split that leaves one entry is an equality only where the select is total; a
            // node whose every entry is `q` is left alone.
            let n = a.len() - 1;
            let rest = rest_count(n, &held, fault);
            let exact = !onehot
                || rest > 1
                || whole.is_some_and(|d| d.total)
                || fault == ControlFault::OnehotTotal;
            if !all_q(&held, n) && exact {
                return Some((o, held));
            }
        } else if let Some(found) = nested(walk, o, chain, work) {
            return Some(found);
        }
        if *work > NEST_WORK && fault != ControlFault::NestedNoBudget {
            return None;
        }
        chain.pop();
    }
    None
}

/// The number of reads of each value of a module: the operands of its ops, sorted, and the
/// reads of the ops made since.
struct Reads {
    base: Vec<u32>,
    extra: BTreeMap<u32, u32>,
}

impl Reads {
    fn of(ir: &WordIr, m: WModuleId) -> Reads {
        let mut base: Vec<u32> = ir
            .ops_of(m)
            .into_iter()
            .flat_map(|o| ir.op_args(o).iter().map(|a| a.raw()).collect::<Vec<_>>())
            .collect();
        base.sort_unstable();
        Reads {
            base,
            extra: BTreeMap::new(),
        }
    }

    /// The reads of `v`; a read that an edit took away still counts, which only makes a copy
    /// more likely.
    fn count(&self, v: ValueId) -> usize {
        let r = v.raw();
        let lo = self.base.partition_point(|x| *x < r);
        let hi = self.base.partition_point(|x| *x <= r);
        hi - lo + self.extra.get(&r).map_or(0, |n| *n as usize)
    }

    fn note(&mut self, args: &[ValueId]) {
        for a in args {
            *self.extra.entry(a.raw()).or_insert(0) += 1;
        }
    }
}

/// Adds an op, counts its reads and returns its first result.
fn add(
    ir: &mut WordIr,
    reads: &mut Option<Reads>,
    m: WModuleId,
    spec: OpSpec<'_>,
    region: Option<craft_core::id::DpRegionId>,
) -> Result<ValueId, Diagnostic> {
    let op = ir.add_op(m, spec, region, None)?;
    if let Some(r) = reads {
        r.note(&ir.op_args(op));
    }
    Ok(ValueId::new(ir.op_results(op).start))
}

/// The module that the split builds ops in, and the `not` of each value made so far (one for a
/// value, however many rows ask for it).
struct Cx<'a> {
    ir: &'a mut WordIr,
    reads: &'a mut Option<Reads>,
    nots: &'a mut BTreeMap<u32, ValueId>,
    m: WModuleId,
    region: Option<craft_core::id::DpRegionId>,
}

impl Cx<'_> {
    fn add(&mut self, spec: OpSpec<'_>) -> Result<ValueId, Diagnostic> {
        add(self.ir, self.reads, self.m, spec, self.region)
    }

    fn nary(&mut self, kind: OpKind, args: &[ValueId]) -> Result<ValueId, Diagnostic> {
        self.add(OpSpec::Nary { kind, args })
    }

    fn not(&mut self, v: ValueId) -> Result<ValueId, Diagnostic> {
        if let Some(n) = self.nots.get(&v.raw()) {
            return Ok(*n);
        }
        let n = self.nary(OpKind::Not, &[v])?;
        self.nots.insert(v.raw(), n);
        Ok(n)
    }
}

/// What the split reads besides the module.
struct Tables<'a> {
    idx: &'a Concats,
    decodes: &'a Decodes,
}

/// Splits the `q` entries off the `onehot_mux` of `hold` and returns the value that takes the
/// place of the `onehot_mux`: `mux(bit, q, rest)`.
fn split(
    mut cx: Cx<'_>,
    tables: &Tables<'_>,
    hold: &Hold,
    q: ValueId,
    fault: ControlFault,
) -> Result<ValueId, Diagnostic> {
    let args = cx.ir.op_args(hold.onehot);
    let n = args.len() - 1;
    let is_mux = cx.ir.op_kind(hold.onehot) == OpKind::Mux;
    let mut by_k: Vec<Option<&Held>> = vec![None; n];
    for h in &hold.held {
        by_k[h.k] = Some(h);
    }
    // The select bits of the entries, as the operands of the `concat` of a `onehot_mux`
    // (entry `k` is operand `n - 1 - k`); a `mux` has the select `(!c, c)` for `(f, t)`.
    let parts = if is_mux {
        let not_c = if by_k[1].is_some() {
            cx.not(args[0])?
        } else {
            args[0]
        };
        vec![not_c, args[0]]
    } else {
        cx.ir.op_args(cx.ir.value_op(args[0]))
    };
    // The bit of entry `k` is operand `n - 1 - k` of the `concat`. A hold bit is the select bit
    // of an entry that is `q`, or the select bit and the condition that the entry takes `q`
    // (see the module doc); the bits are one flat `or`.
    let mut bits: Vec<ValueId> = Vec::new();
    let mut pure_bits: Vec<ValueId> = Vec::new();
    let mut pure_at = vec![false; n];
    for h in hold.held.iter().rev() {
        let at = n - 1 - h.k;
        match h.cond {
            None => {
                pure_at[at] = true;
                pure_bits.push(parts[at]);
                bits.push(parts[at]);
            }
            Some((c, when)) => {
                let c = if when { c } else { cx.not(c)? };
                bits.push(cx.nary(OpKind::And, &[parts[at], c])?);
            }
        }
    }
    if fault == ControlFault::OnehotDropHoldBit && bits.len() > 1 {
        bits.pop();
    }
    let bit = or_of(&mut cx, &bits)?;
    // The bit of the `q` entries alone: it is what the residual select joins.
    let pure_bit = if bits.len() == pure_bits.len() {
        (!bits.is_empty()).then_some(bit)
    } else if pure_bits.is_empty() {
        None
    } else {
        Some(or_of(&mut cx, &pure_bits)?)
    };
    let mut rest_sel: Vec<ValueId> = parts
        .iter()
        .enumerate()
        .filter(|(i, _)| !pure_at[*i])
        .map(|(_, p)| *p)
        .collect();
    let mut rest_data: Vec<ValueId> = Vec::new();
    for (k, d) in args[1..].iter().enumerate() {
        let d = match by_k[k] {
            Some(Held { cond: None, .. }) => continue,
            Some(Held { other: Some(o), .. }) => *o,
            _ => match hold.window {
                Some((_, low, width)) => match part(cx.ir, tables.idx, *d, low, width) {
                    Some(p) => p,
                    None => cx.add(OpSpec::Extract { a: *d, low, width })?,
                },
                None => *d,
            },
        };
        rest_data.push(d);
    }
    let rest = if let [one] = rest_data[..] {
        one
    } else if is_mux {
        cx.add(OpSpec::Mux {
            sel: args[0],
            t: rest_data[0],
            f: rest_data[1],
        })?
    } else {
        let joined = if fault == ControlFault::OnehotJoinCond {
            Some(bit)
        } else {
            pure_bit
        };
        rest_onehot(&mut cx, tables, hold, joined, &mut rest_sel, &rest_data)?
    };
    cx.add(OpSpec::Mux {
        sel: bit,
        t: q,
        f: rest,
    })
}

/// The `or` of `bits`, or the one bit.
fn or_of(cx: &mut Cx<'_>, bits: &[ValueId]) -> Result<ValueId, Diagnostic> {
    if let [one] = bits {
        Ok(*one)
    } else {
        cx.nary(OpKind::Or, bits)
    }
}

/// The `onehot_mux` of the entries that stay, on the select without the bits of the `q` entries.
fn rest_onehot(
    cx: &mut Cx<'_>,
    tables: &Tables<'_>,
    hold: &Hold,
    pure_bit: Option<ValueId>,
    rest_sel: &mut [ValueId],
    rest_data: &[ValueId],
) -> Result<ValueId, Diagnostic> {
    let whole_sel = cx.ir.op_args(hold.onehot)[0];
    // The residual select: where the bit of the `q` entries is clear it is the select without
    // it. Where it is set the value is not read (the outer multiplexer takes `q`), so the bit is
    // joined to another positive part, which gives the decode back the cubes of the entries and
    // keeps the select total when the whole one was. Only the bit of the `q` entries is joined:
    // the bit of a conditional entry is `and(sel[k], c)` while `sel[k]` stays, so joining it
    // would make two bits of the select set together.
    let positive = |ir: &WordIr, v: ValueId| ir.op_kind(ir.value_op(v)) != OpKind::Not;
    let whole = tables.decodes.whole(cx.ir, whole_sel);
    if whole.exclusive
        && whole.total
        && let Some(bit) = pure_bit
        && positive(cx.ir, bit)
        && let Some(j) = rest_sel.iter().position(|p| positive(cx.ir, *p))
    {
        rest_sel[j] = cx.nary(OpKind::Or, &[rest_sel[j], bit])?;
    }
    let sel = cx.nary(OpKind::Concat, rest_sel)?;
    let rest = cx.add(OpSpec::OnehotMux {
        sel,
        data: rest_data,
    })?;
    // The residual select is still the read of the array that the whole one was.
    if cx.ir.is_array_read(hold.onehot) {
        let op = cx.ir.value_op(rest);
        cx.ir.set_array_read(op)?;
    }
    Ok(rest)
}

/// What the edits of a module share between its registers.
struct Edits {
    reads: Option<Reads>,
    nots: BTreeMap<u32, ValueId>,
    /// The ops that may be dead after the edits.
    dead: Vec<OpId>,
    /// The wide ops whose entries are in `dead` already (the rows of a register file share one).
    seen: BTreeSet<OpId>,
}

#[allow(
    clippy::many_single_char_names,
    reason = "the module, the register output, the arms of a multiplexer"
)]
/// Applies the split of `hold` to register `reg`. False when an earlier edit of the round
/// changed what the walk read: the register is walked again.
fn apply(
    ir: &mut WordIr,
    m: WModuleId,
    reg: OpId,
    hold: &Hold,
    tables: &Tables<'_>,
    edits: &mut Edits,
    fault: ControlFault,
) -> Result<bool, Diagnostic> {
    let q = ValueId::new(ir.op_results(reg).start);
    let mut want = hold.top;
    if ir.op_args(reg)[1] != hold.top {
        return Ok(false);
    }
    for (o, at) in &hold.chain {
        if ir.value_op(want) != *o {
            return Ok(false);
        }
        want = ir.op_args(*o)[*at as usize];
    }
    if let Some((ext, _, _)) = hold.window {
        if ir.value_op(want) != ext {
            return Ok(false);
        }
        want = ir.op_args(ext)[0];
    }
    if ir.value_op(want) != hold.onehot {
        return Ok(false);
    }
    let n = ir.op_args(hold.onehot).len() - 1;
    let single =
        ir.op_kind(hold.onehot) == OpKind::OnehotMux && rest_count(n, &hold.held, fault) == 1;
    let sel = ir.value_op(ir.op_args(hold.onehot)[0]);
    if single && edits.reads.is_none() {
        edits.reads = Some(Reads::of(ir, m));
    }
    let region = ir.op_dp_region(hold.onehot);
    let value = split(
        Cx {
            ir,
            reads: &mut edits.reads,
            nots: &mut edits.nots,
            m,
            region,
        },
        tables,
        hold,
        q,
        fault,
    )?;
    edits.dead.extend(hold.window.map(|w| w.0));
    // The entries and the multiplexers of their rows are read by no one once every row has its
    // own copy; `kill_unread_among` keeps what another row still reads. The rows of a register
    // file share one wide op, so its entries are listed once, not once for each row.
    if edits.seen.insert(hold.onehot) {
        let combinational =
            |ir: &WordIr, o: OpId| matches!(ir.op_kind(o), OpKind::Mux | OpKind::Concat);
        for a in &ir.op_args(hold.onehot)[1..] {
            let entry = ir.value_op(*a);
            if combinational(ir, entry) {
                edits.dead.push(entry);
            }
            if ir.op_kind(entry) == OpKind::Concat {
                edits.dead.extend(
                    ir.op_args(entry)
                        .iter()
                        .map(|p| ir.value_op(*p))
                        .filter(|o| combinational(ir, *o)),
                );
            }
        }
        edits.dead.push(hold.onehot);
        // The select of a `onehot_mux` is its `concat`; that of a `mux` is a value of the module.
        if ir.op_kind(hold.onehot) == OpKind::OnehotMux {
            edits.dead.push(sel);
        }
    }
    // The split of the last two entries holds under the conditions of the path only: a
    // multiplexer of the path that something else reads stays as it is.
    let shared = single
        && !hold.exact
        && fault != ControlFault::OnehotInPlace
        && edits.reads.as_ref().is_some_and(|r| {
            hold.chain
                .iter()
                .any(|(o, _)| r.count(ValueId::new(ir.op_results(*o).start)) > 1)
        });
    if shared {
        let mut cur = value;
        for (o, at) in hold.chain.iter().rev() {
            let arms = ir.op_args(*o);
            let (t, f) = if *at == 1 {
                (cur, arms[2])
            } else {
                (arms[1], cur)
            };
            let region = ir.op_dp_region(*o);
            cur = add(
                ir,
                &mut edits.reads,
                m,
                OpSpec::Mux { sel: arms[0], t, f },
                region,
            )?;
            edits.dead.push(*o);
        }
        ir.set_arg(reg, 1, cur)?;
    } else {
        let (parent, at) = hold.chain.last().map_or((reg, 1), |(o, at)| (*o, *at));
        ir.set_arg(parent, at, value)?;
    }
    Ok(true)
}

/// Splits the hold entries off the `onehot_mux` of the data of every register of module `m`.
/// Returns the number of entries split and, of those, the splits of a node found below an entry
/// ([`nested`]).
///
/// # Errors
/// A diagnostic of the Word IR builder, which would be a fault of this pass: an input that the
/// verifier accepts gives none.
pub(super) fn normalise_module(
    ir: &mut WordIr,
    m: WModuleId,
    fault: ControlFault,
) -> Result<(u32, u32), Diagnostic> {
    let mut active: Vec<OpId> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Reg && ir.reg_shape(*o).is_some())
        .collect();
    let (mut done, mut nested_done) = (0, 0);
    let idx = Concats::of_module(ir, m);
    let decodes = Decodes::default();
    // The registers a round split through the `extract` of a row: the split removes the
    // `extract`, and the later rounds still know the register as a row.
    let mut rows: BTreeSet<OpId> = BTreeSet::new();
    let mut edits = Edits {
        reads: None,
        nots: BTreeMap::new(),
        dead: Vec::new(),
        seen: BTreeSet::new(),
    };
    while !active.is_empty() {
        // A split takes every `q` entry of its `onehot_mux`; a register whose walk a split
        // made stale is walked again in the next round. The reads of the values are made when a
        // walk first needs them in the round; the edits of the round add theirs.
        let reads = OnceLock::new();
        if let Some(r) = edits.reads.take() {
            let _ = reads.set(r);
        }
        let found = {
            let r: &WordIr = ir;
            craft_kernel::try_map(&active, |_, op| {
                let walk = Walk {
                    ir: r,
                    idx: &idx,
                    decodes: &decodes,
                    reads: &reads,
                    m,
                    q: ValueId::new(r.op_results(*op).start),
                    row: rows.contains(op),
                    fault,
                };
                Ok(find(&walk, *op))
            })?
        };
        edits.reads = reads.into_inner();
        let tables = Tables {
            idx: &idx,
            decodes: &decodes,
        };
        let mut next = Vec::new();
        let before = done;
        for (op, hold) in active.iter().zip(found) {
            let Some(hold) = hold else { continue };
            next.push(*op);
            if hold.window.is_some() && fault != ControlFault::OnehotRowForgotten {
                rows.insert(*op);
            }
            if apply(ir, m, *op, &hold, &tables, &mut edits, fault)? {
                done += 1;
                nested_done += u32::from(hold.exact);
            }
        }
        if done == before {
            break;
        }
        // The ops that the splits of the round left unread go now, so the reads that the next
        // round counts are those of live ops: a node that only a replaced op read is no shared
        // node. The counts are made again when a walk or a split needs them.
        let dead = std::mem::take(&mut edits.dead);
        ir.kill_unread_among(m, dead.clone())?;
        edits.dead = dead.into_iter().filter(|o| ir.is_alive(*o)).collect();
        edits.reads = None;
        active = next;
    }
    if !edits.dead.is_empty() {
        ir.kill_unread_among(m, edits.dead)?;
    }
    Ok((done, nested_done))
}
