//! `flatten_array_reg`: a register of array type whose elements are themselves written as arrays
//! (a table of rows with slots), made one array register of the slots.
//!
//! The pass runs in the stage `lower`, after `retype_array_reg` and before `sroa`. A memory
//! written as `mem[row][slot].field = x` is one array register of rows, and the frontend writes
//! a slot as "read the row, change the slot of the copy, write the row back":
//!
//! ```text
//! array_inject(A, i, bitcast(array_inject(bitcast(array_get(A, i)), s, w)))
//! ```
//!
//! `sroa` splits a register by its rows, so each row register reads every other row through the
//! one shared `array_get(A, i)` and holds only by a proof, not in its multiplexers, and the slots
//! of a row cannot be told apart. The pass takes the read out of the write:
//!
//! - the register of `N` rows of `S * W` bits becomes the register of `N * S` elements of `W`
//!   bits (the data and the reset value are the same bits in the new type). Its name is
//!   `craft_word::slot_array_name`: element `r * S + s` has the name that slot `s` of row `r` had as
//!   part of the name of its row, so a flop keeps the name of the RTL index that writes it. The
//!   names of a row list its slots in the order of the RTL and its bits from the most significant,
//!   so the name of the old register cannot be used for the new one;
//! - the nested write is `array_inject(A', {i, s}, w)` on the new array, the flat index being the
//!   concatenation of the row index and the slot index (`N` and `S` are powers of two);
//! - a write of a whole row (no read of the row inside it) is one `array_create` of the `N * S`
//!   elements: element `r * S + s` is the slot `s` of the row value where `i == r` and the old
//!   element elsewhere, `N` compares and `N * S` multiplexers. `S` writes at `{i, s'}` would each
//!   be expanded by `sroa` over every element, `N * S * S` multiplexers. A row value that is a
//!   bare free value is not written this way (its `S` slot reads would be `S` readers of it);
//! - the read of a slot of a row, `array_get(bitcast(array_get(A, i)), s)`, is the element
//!   `array_get(A', {i, s})`, which is the written value itself when `A'` is `array_inject(B,
//!   {i, s}, x)` (the second field of a struct reads the first);
//! - every other read of the register is the read of the same array seen as rows (a `bitcast`
//!   of the new array to the old type), so a read by the row index alone is unchanged.
//!
//! The pass is exact. It applies only where every index is proved to be in range by its width
//! (a zero extension of a value narrower than the number of rows or slots, or a constant): no
//! index reads or writes past the end, so no free value is involved, and the flat index never
//! reaches the next row. Every index is also proved to have no free bit (`free_values`): a write
//! at a free slot of a known row changes that row only, while a flat index with a free bit may be
//! any element of the table. A table that no nested write touches, or whose indices are not
//! proved, stays as it is, and so does a web with an op the pass does not read.
//!
//! Cost and parallelism. One scan of each module (in parallel across modules, costed by its
//! ops) builds the table of the readers of each value and the set of the values that may be free
//! and finds the array registers; each
//! register is then judged on its own in parallel, in time linear in the ops of its web. The
//! serial part adds the ops of the plans in module and register order and makes one
//! `replace_uses_map`, `kill_unread_among` and reorder of each module that has a plan: edit-sized,
//! linear in the ops added; a write of a whole row adds `N * S` ops, and the elements are made
//! by `sroa`. The result does not depend on the thread count. Peak memory is the readers table
//! of the modules in flight and the plans.
//!
//! The check is `FlattenRefinement`: the names by structure, `WordRefinement`, and the exact row
//! check of `row_check/arrays.rs` (the next state of every row against the slots of the new
//! register, and every value the pass replaced, by SAT under `sat.inproc_conflicts`); the golden
//! side of `synth.check` runs the same pass and the same check.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{
    Bits, OpId, OpKind, OpSpec, Reset, ResetKind, Ty, ValueId, WModuleId, WordIr,
    array_element_name, element_name, slot_array_name,
};

use crate::retype_array_reg::{add_like, result};
use crate::row_check::{ArrayCheck, ArrayEvidence, ArrayReg, Regroup, ReplacedValue, RowHooks};
use crate::word::{Renames, WordSubject, refine};

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlattenFault {
    /// The range of the indices is not checked.
    SkipRangeCheck,
    /// An index that may be free is taken as a known one.
    SkipFreeCheck,
    /// The flat index is `{slot, row}`, not `{row, slot}`.
    SlotMajor,
    /// A read of an element forwards the value of an inject whatever its index.
    ForwardAnyIndex,
    /// A write of a whole row writes only its first slot.
    FirstSlotOnly,
    /// The reset value of the new register is zero.
    ResetValue,
    /// A slot written with the value `0xA5A5A5A5` (cut to its width) is written as 0. Random
    /// patterns do not reach it in a 32-bit slot; only the proof does.
    RareValue,
}

impl FlattenFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [FlattenFault] = &[
        FlattenFault::SkipRangeCheck,
        FlattenFault::SkipFreeCheck,
        FlattenFault::SlotMajor,
        FlattenFault::ForwardAnyIndex,
        FlattenFault::FirstSlotOnly,
        FlattenFault::ResetValue,
        FlattenFault::RareValue,
    ];

    /// The name after `flatten_array_reg.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            FlattenFault::SkipRangeCheck => "skip_range_check",
            FlattenFault::SkipFreeCheck => "skip_free_check",
            FlattenFault::SlotMajor => "slot_major",
            FlattenFault::ForwardAnyIndex => "forward_any_index",
            FlattenFault::FirstSlotOnly => "first_slot_only",
            FlattenFault::ResetValue => "reset_value",
            FlattenFault::RareValue => "rare_value",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<FlattenFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FlattenCounts {
    /// The registers that were flattened.
    pub regs: u32,
    /// The elements of the new registers.
    pub elements: u32,
    /// The nested writes that became one write of an element.
    pub nested_writes: u32,
}

/// A value of a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ref {
    /// A value of the module before the pass.
    Old(ValueId),
    /// The output of the new register.
    Q,
    /// The result of the node of the plan with this number.
    New(u32),
}

/// One op that a plan adds. `like` is the op whose region tag and place the new op takes.
#[derive(Clone, Debug)]
enum Node {
    Mux {
        like: OpId,
        sel: Ref,
        t: Ref,
        f: Ref,
    },
    Freeze {
        like: OpId,
        a: Ref,
    },
    Cast {
        like: OpId,
        a: Ref,
        to: Ty,
    },
    ConstArray {
        like: OpId,
        bits: Bits,
    },
    Inject {
        like: OpId,
        a: Ref,
        i: Ref,
        v: Ref,
    },
    Get {
        like: OpId,
        a: Ref,
        i: Ref,
    },
    Konst {
        like: OpId,
        width: u32,
        value: u64,
    },
    Extract {
        like: OpId,
        a: Ref,
        low: u32,
        width: u32,
    },
    Zext {
        like: OpId,
        a: Ref,
        width: u32,
    },
    Concat {
        like: OpId,
        args: Vec<Ref>,
    },
    /// `a == b`.
    Eq {
        like: OpId,
        a: Ref,
        b: Ref,
    },
    ArrayCreate {
        like: OpId,
        elems: Vec<Ref>,
    },
}

/// The ops that read each value: the op and the position of the operand.
type Readers = BTreeMap<ValueId, Vec<(OpId, usize)>>;

/// An array register and the table of its module.
struct Cand {
    module: WModuleId,
    reg: OpId,
    readers: Arc<Readers>,
    free: Arc<BTreeSet<ValueId>>,
}

/// The rewrite of one register.
struct Plan {
    module: WModuleId,
    reg: OpId,
    name: String,
    /// The name of the new register: the names of the slots, row after row.
    new_name: String,
    rows: u32,
    slots: u32,
    len: u32,
    elem: u32,
    enable: bool,
    reset: Option<(ResetKind, Bits)>,
    nodes: Vec<Node>,
    data: Ref,
    /// `(op, operand, value)`: the operand of an op that reads the old array reads this.
    rewires: Vec<(OpId, u32, Ref)>,
    /// Old values that stand for a new one.
    replaces: Vec<(ValueId, Ref)>,
    /// The ops that may be unread when the plan is applied.
    dead: Vec<OpId>,
    nested: u32,
}

/// The nested write `array_inject(A, i, bitcast(array_inject(bitcast(array_get(A, i)), s, w)))`.
struct Nested {
    i: ValueId,
    s: ValueId,
    w: ValueId,
    slots: u32,
    elem: u32,
    ops: Vec<OpId>,
}

fn op_of(ir: &WordIr, v: ValueId) -> OpId {
    ir.value_op(v)
}

/// The slots and the slot width of an array type.
fn array_shape(ir: &WordIr, v: ValueId) -> Option<(u32, u32)> {
    match ir.value_ty(v) {
        Ty::Array { len, elem } => Some((len, elem)),
        Ty::Int(_) => None,
    }
}

/// The nested write of the inject `op`, if it is one.
fn nested_of(ir: &WordIr, op: OpId) -> Option<Nested> {
    if ir.op_kind(op) != OpKind::ArrayInject {
        return None;
    }
    let args = ir.op_args(op);
    let (a, i, v) = (args[0], args[1], args[2]);
    let cast_out = op_of(ir, v);
    if ir.op_kind(cast_out) != OpKind::Bitcast {
        return None;
    }
    let inner_v = ir.op_args(cast_out)[0];
    let (slots, elem) = array_shape(ir, inner_v)?;
    let inner = op_of(ir, inner_v);
    if ir.op_kind(inner) != OpKind::ArrayInject || ir.value_width(v) != slots * elem {
        return None;
    }
    let ia = ir.op_args(inner);
    let cast_in = op_of(ir, ia[0]);
    if ir.op_kind(cast_in) != OpKind::Bitcast {
        return None;
    }
    let get_v = ir.op_args(cast_in)[0];
    let get = op_of(ir, get_v);
    if ir.op_kind(get) != OpKind::ArrayGet {
        return None;
    }
    let ga = ir.op_args(get);
    (ga[0] == a && ga[1] == i).then(|| Nested {
        i,
        s: ia[1],
        w: ia[2],
        slots,
        elem,
        ops: vec![cast_out, inner, cast_in, get],
    })
}

/// An upper bound of the value of `v`, by its width, constants and zero extensions.
fn bound(ir: &WordIr, v: ValueId) -> u128 {
    let mut v = v;
    loop {
        let op = op_of(ir, v);
        match ir.op_kind(op) {
            OpKind::Const => {
                let w = ir.const_bits(op);
                let words = w.words();
                if words.iter().skip(4).any(|x| *x != 0) {
                    return u128::MAX;
                }
                return words
                    .iter()
                    .take(4)
                    .enumerate()
                    .fold(0u128, |acc, (k, x)| acc | u128::from(*x) << (32 * k));
            }
            OpKind::Zext => v = ir.op_args(op)[0],
            _ => {
                let w = ir.value_width(v);
                return if w >= 128 {
                    u128::MAX
                } else {
                    (1u128 << w) - 1
                };
            }
        }
    }
}

/// The values of the module that may have a free bit (`undef`), judged by the kinds of the ops:
/// a value is free when an operand is, when a read may pass the end, or when the op is none of
/// those that give a known value for known operands.
fn free_values(ir: &WordIr, m: WModuleId) -> BTreeSet<ValueId> {
    let mut free = BTreeSet::new();
    for op in ir.topological_order(m) {
        let args = ir.op_args(op);
        let any = || args.iter().any(|a| free.contains(a));
        let is_free = match ir.op_kind(op) {
            OpKind::Input
            | OpKind::Const
            | OpKind::Reg
            | OpKind::Latch
            | OpKind::ClockGate
            | OpKind::Inst
            | OpKind::Memory => false,
            OpKind::Add
            | OpKind::Sub
            | OpKind::Mul
            | OpKind::Neg
            | OpKind::Macc
            | OpKind::And
            | OpKind::Or
            | OpKind::Xor
            | OpKind::Not
            | OpKind::AndR
            | OpKind::OrR
            | OpKind::XorR
            | OpKind::Icmp
            | OpKind::Shl
            | OpKind::ShrU
            | OpKind::ShrS
            | OpKind::Extract
            | OpKind::Concat
            | OpKind::Replicate
            | OpKind::Zext
            | OpKind::Sext
            | OpKind::Mux
            | OpKind::ArrayCreate
            | OpKind::ArrayInject
            | OpKind::Bitcast => any(),
            OpKind::ArrayGet => {
                any()
                    || array_shape(ir, args[0])
                        .is_none_or(|(len, _)| bound(ir, args[1]) >= u128::from(len))
            }
            OpKind::Shiftx => {
                let spare = ir
                    .value_width(args[0])
                    .checked_sub(ir.value_width(result(ir, op)));
                any() || spare.is_none_or(|s| bound(ir, args[1]) > u128::from(s))
            }
            _ => true,
        };
        if is_free {
            free.extend(ir.op_results(op).map(ValueId::new));
        }
    }
    free
}

fn log2_exact(n: u32) -> Option<u32> {
    (n >= 2 && n.is_power_of_two()).then(|| n.trailing_zeros())
}

/// The judgement of one register.
struct Judge<'a> {
    ir: &'a WordIr,
    free: &'a BTreeSet<ValueId>,
    reg: OpId,
    fault: Option<FlattenFault>,
    rows: u32,
    slots: u32,
    elem: u32,
    row_bits: u32,
    slot_bits: u32,
    flat: Ty,
    rows_ty: Ty,
    nodes: Vec<Node>,
    memo: BTreeMap<ValueId, Ref>,
    index: BTreeMap<(ValueId, Option<ValueId>, u32), Ref>,
    views: BTreeMap<ValueId, Ref>,
    nested: u32,
}

impl Judge<'_> {
    fn push(&mut self, n: Node) -> Ref {
        let id = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        self.nodes.push(n);
        Ref::New(id)
    }

    /// Whether the index `v` is proved to be a known number below `count`.
    fn in_range(&self, v: ValueId, count: u32) -> bool {
        (self.fault == Some(FlattenFault::SkipFreeCheck) || !self.free.contains(&v))
            && (self.fault == Some(FlattenFault::SkipRangeCheck)
                || bound(self.ir, v) < u128::from(count))
    }

    /// `v` as `bits` bits.
    fn fit(&mut self, like: OpId, v: ValueId, bits: u32) -> Ref {
        let w = self.ir.value_width(v);
        match w.cmp(&bits) {
            std::cmp::Ordering::Equal => Ref::Old(v),
            std::cmp::Ordering::Greater => self.push(Node::Extract {
                like,
                a: Ref::Old(v),
                low: 0,
                width: bits,
            }),
            std::cmp::Ordering::Less => self.push(Node::Zext {
                like,
                a: Ref::Old(v),
                width: bits,
            }),
        }
    }

    /// The flat index of row `i` and the slot `s` (a value) or `fixed` (a number).
    fn flat_index(&mut self, like: OpId, i: ValueId, s: Option<ValueId>, fixed: u32) -> Ref {
        let key = (i, s, fixed);
        if let Some(r) = self.index.get(&key) {
            return *r;
        }
        let row = self.fit(like, i, self.row_bits);
        let slot = match s {
            Some(s) => self.fit(like, s, self.slot_bits),
            None => self.push(Node::Konst {
                like,
                width: self.slot_bits,
                value: u64::from(fixed),
            }),
        };
        let args = if self.fault == Some(FlattenFault::SlotMajor) {
            vec![slot, row]
        } else {
            vec![row, slot]
        };
        let r = self.push(Node::Concat { like, args });
        self.index.insert(key, r);
        r
    }

    /// The new array that stands for the old array value `v`, or `None` for a value the pass
    /// does not read. Iterative: a chain of writes can be long.
    fn flat(&mut self, v: ValueId) -> Option<Ref> {
        let mut stack = vec![v];
        while let Some(&top) = stack.last() {
            if self.memo.contains_key(&top) {
                stack.pop();
                continue;
            }
            let op = op_of(self.ir, top);
            let args = self.ir.op_args(op);
            let deps: Vec<ValueId> = match self.ir.op_kind(op) {
                OpKind::Mux => vec![args[1], args[2]],
                OpKind::Freeze | OpKind::ArrayInject => vec![args[0]],
                _ => Vec::new(),
            };
            let missing: Vec<ValueId> = deps
                .iter()
                .copied()
                .filter(|d| !self.memo.contains_key(d))
                .collect();
            if !missing.is_empty() {
                stack.extend(missing);
                continue;
            }
            let r = self.make(top, op)?;
            self.memo.insert(top, r);
            stack.pop();
        }
        self.memo.get(&v).copied()
    }

    fn make(&mut self, v: ValueId, op: OpId) -> Option<Ref> {
        let ir = self.ir;
        let args = ir.op_args(op);
        match ir.op_kind(op) {
            OpKind::Reg if result(ir, op) == v => (op == self.reg).then_some(Ref::Q),
            OpKind::Mux => {
                let (t, f) = (self.memo[&args[1]], self.memo[&args[2]]);
                Some(self.push(Node::Mux {
                    like: op,
                    sel: Ref::Old(args[0]),
                    t,
                    f,
                }))
            }
            OpKind::Freeze => {
                let a = self.memo[&args[0]];
                Some(self.push(Node::Freeze { like: op, a }))
            }
            OpKind::Const => Some(self.push(Node::ConstArray {
                like: op,
                bits: ir.const_bits(op),
            })),
            OpKind::Bitcast if array_shape(ir, args[0]).is_none() => {
                let to = self.flat;
                Some(self.push(Node::Cast {
                    like: op,
                    a: Ref::Old(args[0]),
                    to,
                }))
            }
            OpKind::ArrayInject => self.make_inject(op, &args),
            _ => None,
        }
    }

    fn make_inject(&mut self, op: OpId, args: &[ValueId]) -> Option<Ref> {
        let base = self.memo[&args[0]];
        if let Some(n) = nested_of(self.ir, op) {
            if n.slots != self.slots
                || n.elem != self.elem
                || !self.in_range(n.i, self.rows)
                || !self.in_range(n.s, self.slots)
            {
                return None;
            }
            let i = self.flat_index(op, n.i, Some(n.s), 0);
            self.nested += 1;
            let mut v = Ref::Old(n.w);
            if self.fault == Some(FlattenFault::RareValue) {
                let width = self.elem;
                let tag = self.push(Node::Konst {
                    like: op,
                    width,
                    value: 0xA5A5_A5A5u64 & (u64::MAX >> (64 - width.min(32))),
                });
                let zero = self.push(Node::Konst {
                    like: op,
                    width,
                    value: 0,
                });
                let hit = self.push(Node::Eq {
                    like: op,
                    a: v,
                    b: tag,
                });
                v = self.push(Node::Mux {
                    like: op,
                    sel: hit,
                    t: zero,
                    f: v,
                });
            }
            return Some(self.push(Node::Inject {
                like: op,
                a: base,
                i,
                v,
            }));
        }
        // A write of a whole row: the new array, each element the slot of the row value where
        // its row is the index and the old element elsewhere. `rows * slots` multiplexers and
        // `rows` compares, whatever the number of slots.
        if !self.in_range(args[1], self.rows) || self.is_free_op(args[2]) {
            return None;
        }
        let row = self.fit(op, args[1], self.row_bits);
        let total = self.rows * self.slots;
        let mut elems = Vec::with_capacity(total as usize);
        let slot_values: Vec<Ref> = (0..self.slots)
            .map(|s| {
                self.push(Node::Extract {
                    like: op,
                    a: Ref::Old(args[2]),
                    low: s * self.elem,
                    width: self.elem,
                })
            })
            .collect();
        for r in 0..self.rows {
            let at = self.push(Node::Konst {
                like: op,
                width: self.row_bits,
                value: u64::from(r),
            });
            let hit = self.push(Node::Eq {
                like: op,
                a: row,
                b: at,
            });
            for s in 0..self.slots {
                let k = r * self.slots + s;
                let old = self.push(Node::Konst {
                    like: op,
                    width: self.row_bits + self.slot_bits,
                    value: u64::from(k),
                });
                let old = self.push(Node::Get {
                    like: op,
                    a: base,
                    i: old,
                });
                let new = slot_values[s as usize];
                let first_only = self.fault == Some(FlattenFault::FirstSlotOnly) && s > 0;
                elems.push(if first_only {
                    old
                } else {
                    self.push(Node::Mux {
                        like: op,
                        sel: hit,
                        t: new,
                        f: old,
                    })
                });
            }
        }
        Some(self.push(Node::ArrayCreate { like: op, elems }))
    }

    /// Whether `v` is a bare free value, which two readers would share.
    fn is_free_op(&self, v: ValueId) -> bool {
        self.ir.op_kind(op_of(self.ir, v)) == OpKind::Undef
    }

    /// The array `v` seen as rows again.
    fn view(&mut self, like: OpId, v: ValueId) -> Option<Ref> {
        if let Some(r) = self.views.get(&v) {
            return Some(*r);
        }
        let a = self.flat(v)?;
        let to = self.rows_ty;
        let r = self.push(Node::Cast { like, a, to });
        self.views.insert(v, r);
        Some(r)
    }
}

/// The web of the register: the array values that its output reaches through `mux`, `freeze`
/// and `array_inject`, and the leaf reads. `None` when an op reads one that the pass does not.
struct Web {
    members: BTreeSet<ValueId>,
    gets: Vec<(OpId, ValueId)>,
    casts: Vec<(OpId, ValueId)>,
    producers: Vec<OpId>,
}

fn web_of(ir: &WordIr, reg: OpId, readers: &Readers) -> Option<Web> {
    let q = result(ir, reg);
    let mut web = Web {
        members: BTreeSet::from([q]),
        gets: Vec::new(),
        casts: Vec::new(),
        producers: Vec::new(),
    };
    let mut stack = vec![q];
    while let Some(v) = stack.pop() {
        for (op, pos) in readers.get(&v).map_or(&[][..], Vec::as_slice) {
            let r = result(ir, *op);
            match ir.op_kind(*op) {
                OpKind::Mux if *pos >= 1 => {}
                OpKind::Freeze => {}
                OpKind::ArrayInject if *pos == 0 => {}
                OpKind::Reg if *op == reg && *pos == 1 => continue,
                OpKind::ArrayGet if *pos == 0 => {
                    web.gets.push((*op, v));
                    continue;
                }
                OpKind::Bitcast if array_shape(ir, r).is_none() => {
                    web.casts.push((*op, v));
                    continue;
                }
                _ => return None,
            }
            if web.members.insert(r) {
                web.producers.push(*op);
                stack.push(r);
            }
        }
    }
    Some(web)
}

impl Judge<'_> {
    /// The slot reads of the web: `array_get(bitcast(array_get(A, i)), s)` is the element at
    /// `{i, s}`, or the value written there when `A` is the write at that index.
    fn slot_reads(
        &mut self,
        readers: &Readers,
        web: &Web,
        replaces: &mut Vec<(ValueId, Ref)>,
        dead: &mut Vec<OpId>,
    ) {
        let ir = self.ir;
        let (rows, slots, elem) = (self.rows, self.slots, self.elem);
        for (g, a) in &web.gets {
            let gv = result(ir, *g);
            let gi = ir.op_args(*g)[1];
            for (cast, _) in readers_of(readers, gv) {
                if ir.op_kind(cast) != OpKind::Bitcast
                    || array_shape(ir, result(ir, cast)) != Some((slots, elem))
                {
                    continue;
                }
                for (g2, pos) in readers_of(readers, result(ir, cast)) {
                    if ir.op_kind(g2) != OpKind::ArrayGet || pos != 0 {
                        continue;
                    }
                    let s = ir.op_args(g2)[1];
                    if !self.in_range(gi, rows) || !self.in_range(s, slots) {
                        continue;
                    }
                    let Some(base) = self.flat(*a) else { continue };
                    let i = self.flat_index(g2, gi, Some(s), 0);
                    let r = self.forwarded(base, i).unwrap_or_else(|| {
                        self.push(Node::Get {
                            like: g2,
                            a: base,
                            i,
                        })
                    });
                    replaces.push((result(ir, g2), r));
                    dead.extend([g2, cast]);
                }
            }
            dead.push(*g);
        }
    }

    /// The value written at `i` when `base` is the write at `i`.
    fn forwarded(&self, base: Ref, i: Ref) -> Option<Ref> {
        let Ref::New(k) = base else { return None };
        match &self.nodes[k as usize] {
            Node::Inject { i: wi, v, .. }
                if (*wi == i || self.fault == Some(FlattenFault::ForwardAnyIndex))
                    && !matches!(*v, Ref::Old(u) if self.is_free_op(u)) =>
            {
                // A bare free value keeps one reader: the write stays and the read reads it.
                Some(*v)
            }
            _ => None,
        }
    }
}

/// The reset of a register: none, or its kind and its constant value.
struct ResetPlan(Option<(ResetKind, Bits)>);

/// The reset of the register `reg`, or `None` when its value is no constant.
fn reset_of(ir: &WordIr, reg: OpId, bits: u32, fault: Option<FlattenFault>) -> Option<ResetPlan> {
    let shape = ir.reg_shape(reg)?;
    let Some(kind) = shape.reset else {
        return Some(ResetPlan(None));
    };
    let value = ir.op_args(reg)[2 + usize::from(shape.enable) + 1];
    let vop = op_of(ir, value);
    if ir.op_kind(vop) != OpKind::Const {
        return None;
    }
    let bits = if fault == Some(FlattenFault::ResetValue) {
        Bits::zero(bits)
    } else {
        ir.const_bits(vop)
    };
    Some(ResetPlan(Some((kind, bits))))
}

/// Judges one register: the plan, or `None` when it stays as it is.
fn plan_reg(ir: &WordIr, c: &Cand, fault: Option<FlattenFault>) -> Option<Plan> {
    let q = result(ir, c.reg);
    let (rows, row_elem) = array_shape(ir, q)?;
    let web = web_of(ir, c.reg, &c.readers)?;
    // The slot grid: the first nested write says it, the others must agree.
    let nested_ops: Vec<OpId> = web
        .producers
        .iter()
        .copied()
        .filter(|o| ir.op_kind(*o) == OpKind::ArrayInject)
        .collect();
    let first = nested_ops.iter().find_map(|o| nested_of(ir, *o))?;
    let (slots, elem) = (first.slots, first.elem);
    if slots * elem != row_elem {
        return None;
    }
    let (row_bits, slot_bits) = (log2_exact(rows)?, log2_exact(slots)?);
    let len = rows.checked_mul(slots)?;
    let flat = Ty::array(len, elem)?;
    let rows_ty = ir.value_ty(q);
    let mut j = Judge {
        ir,
        free: &c.free,
        reg: c.reg,
        fault,
        rows,
        slots,
        elem,
        row_bits,
        slot_bits,
        flat,
        rows_ty,
        nodes: Vec::new(),
        memo: BTreeMap::new(),
        index: BTreeMap::new(),
        views: BTreeMap::new(),
        nested: 0,
    };
    j.memo.insert(q, Ref::Q);
    let shape = ir.reg_shape(c.reg)?;
    let rargs = ir.op_args(c.reg);
    let ResetPlan(reset) = reset_of(ir, c.reg, len * elem, fault)?;
    let data = j.flat(rargs[1])?;
    let mut rewires: Vec<(OpId, u32, Ref)> = Vec::new();
    let mut dead: Vec<OpId> = web.producers.clone();
    let mut replaces: Vec<(ValueId, Ref)> = Vec::new();
    j.slot_reads(&c.readers, &web, &mut replaces, &mut dead);
    for (g, v) in &web.gets {
        let view = j.view(*g, *v)?;
        rewires.push((*g, 0, view));
    }
    for (cast, v) in &web.casts {
        let a = j.flat(*v)?;
        let to = ir.value_ty(result(ir, *cast));
        let made = j.push(Node::Cast { like: *cast, a, to });
        replaces.push((result(ir, *cast), made));
        dead.push(*cast);
    }
    for o in &nested_ops {
        if let Some(n) = nested_of(ir, *o) {
            dead.extend(n.ops);
        }
    }
    dead.push(c.reg);
    dead.push(op_of(ir, rargs[1]));
    if shape.reset.is_some() {
        dead.push(op_of(ir, rargs[2 + usize::from(shape.enable) + 1]));
    }
    let name = ir
        .str(craft_word::StrId::new(ir.op_attr(c.reg)[1]))
        .to_owned();
    let new_name = slot_array_name(&name, rows, slots, elem)?;
    Some(Plan {
        module: c.module,
        reg: c.reg,
        name,
        new_name,
        rows,
        slots,
        len,
        elem,
        enable: shape.enable,
        reset,
        nodes: j.nodes,
        data,
        rewires,
        replaces,
        dead,
        nested: j.nested,
    })
}

fn readers_of(readers: &Readers, v: ValueId) -> Vec<(OpId, usize)> {
    readers.get(&v).cloned().unwrap_or_default()
}

/// The readers of the values of a module and its array registers.
fn scan_module(ir: &WordIr, m: WModuleId) -> Vec<Cand> {
    let ops = ir.ops_of(m);
    let regs: Vec<OpId> = ops
        .iter()
        .copied()
        .filter(|op| {
            ir.op_kind(*op) == OpKind::Reg
                && ir.reg_shape(*op).is_some()
                && matches!(ir.value_ty(result(ir, *op)), Ty::Array { .. })
        })
        .collect();
    if regs.is_empty() {
        return Vec::new();
    }
    let mut readers: Readers = BTreeMap::new();
    for op in &ops {
        for (pos, a) in ir.op_args(*op).into_iter().enumerate() {
            readers.entry(a).or_default().push((*op, pos));
        }
    }
    let readers = Arc::new(readers);
    let free = Arc::new(free_values(ir, m));
    regs.into_iter()
        .map(|reg| Cand {
            module: m,
            reg,
            readers: Arc::clone(&readers),
            free: Arc::clone(&free),
        })
        .collect()
}

/// Adds the op of `node`; `value` gives the value of a reference.
fn add_node(
    ir: &mut WordIr,
    m: WModuleId,
    node: &Node,
    elem: u32,
    value: &dyn Fn(Ref) -> ValueId,
) -> Result<OpId, Diagnostic> {
    Ok(match node {
        Node::Mux { like, sel, t, f } => add_like(
            ir,
            m,
            *like,
            OpSpec::Mux {
                sel: value(*sel),
                t: value(*t),
                f: value(*f),
            },
        )?,
        Node::Freeze { like, a } => add_like(ir, m, *like, OpSpec::Freeze { a: value(*a) })?,
        Node::Cast { like, a, to } => add_like(
            ir,
            m,
            *like,
            OpSpec::Bitcast {
                a: value(*a),
                to: *to,
            },
        )?,
        Node::ConstArray { like, bits } => {
            add_like(ir, m, *like, OpSpec::ConstArray { bits, elem })?
        }
        Node::Inject { like, a, i, v } => add_like(
            ir,
            m,
            *like,
            OpSpec::ArrayInject {
                a: value(*a),
                i: value(*i),
                v: value(*v),
            },
        )?,
        Node::Get { like, a, i } => {
            let get = add_like(
                ir,
                m,
                *like,
                OpSpec::ArrayGet {
                    a: value(*a),
                    i: value(*i),
                },
            )?;
            // The read stands for the one it replaces and takes its anchor.
            if let Some(anchor) = ir.op_anchor(*like) {
                ir.set_op_anchor(*like, None)?;
                ir.set_op_anchor(get, Some(anchor))?;
            }
            get
        }
        Node::Konst { like, width, value } => {
            let bits = Bits::from_u64(*width, *value)?;
            add_like(ir, m, *like, OpSpec::Const(&bits))?
        }
        _ => return add_bit_node(ir, m, node, value),
    })
}

/// Adds the ops of the plans of one module.
fn apply_module(ir: &mut WordIr, plans: &[&Plan]) -> Result<Applied, Diagnostic> {
    let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut cands: Vec<OpId> = Vec::new();
    let mut regs: Vec<OpId> = Vec::new();
    for plan in plans {
        let m = plan.module;
        let args = ir.op_args(plan.reg);
        let zero = Bits::zero(plan.len * plan.elem);
        let placeholder = add_like(
            ir,
            m,
            plan.reg,
            OpSpec::ConstArray {
                bits: &zero,
                elem: plan.elem,
            },
        )?;
        let reset_value = match &plan.reset {
            Some((_, bits)) => Some(add_like(
                ir,
                m,
                plan.reg,
                OpSpec::ConstArray {
                    bits,
                    elem: plan.elem,
                },
            )?),
            None => None,
        };
        let reset = plan
            .reset
            .as_ref()
            .zip(reset_value)
            .map(|((kind, _), v)| Reset {
                kind: *kind,
                signal: args[2 + usize::from(plan.enable)],
                value: result(ir, v),
            });
        let reg = add_like(
            ir,
            m,
            plan.reg,
            OpSpec::Reg {
                name: &plan.new_name,
                clk: args[0],
                d: result(ir, placeholder),
                en: plan.enable.then(|| args[2]),
                reset,
            },
        )?;
        if ir.op_keep(plan.reg) {
            ir.set_op_keep(reg, true)?;
        }
        if let Some(anchor) = ir.op_anchor(plan.reg) {
            ir.set_op_anchor(reg, Some(anchor))?;
        }
        regs.push(reg);
        let qa = result(ir, reg);
        let mut made: Vec<ValueId> = Vec::with_capacity(plan.nodes.len());
        let value = |r: Ref, made: &[ValueId]| match r {
            Ref::Old(v) => v,
            Ref::Q => qa,
            Ref::New(i) => made[i as usize],
        };
        for node in &plan.nodes {
            let op = add_node(ir, m, node, plan.elem, &|r| value(r, &made))?;
            made.push(result(ir, op));
        }
        ir.set_arg(reg, 1, value(plan.data, &made))?;
        for (op, pos, r) in &plan.rewires {
            ir.set_arg(*op, *pos, value(*r, &made))?;
        }
        for (old, r) in &plan.replaces {
            map.insert(*old, value(*r, &made));
        }
        cands.extend(plan.dead.iter().copied());
        cands.push(placeholder);
        cands.extend(made.iter().map(|v| ir.value_op(*v)));
    }
    // The value written to a slot may itself be a slot read that goes, of this register or of
    // another one of the module: each old value stands for the end of its chain. A link goes to
    // an op that the old one reads, so a chain ends.
    let ends: BTreeMap<ValueId, ValueId> = map
        .iter()
        .map(|(old, new)| {
            let mut end = *new;
            while let Some(next) = map.get(&end) {
                end = *next;
            }
            (*old, end)
        })
        .collect();
    Ok(Applied {
        replaced: ends,
        dead: cands,
        regs,
    })
}

/// What the ops of a module added: the replaced values, the ops that may go and the new registers,
/// in the order of the plans.
struct Applied {
    replaced: BTreeMap<ValueId, ValueId>,
    dead: Vec<OpId>,
    regs: Vec<OpId>,
}

/// A register that the pass made, as the check reads it.
#[derive(Clone, Debug)]
pub struct FlatReg {
    /// The module, in the input and in the result (the same number).
    pub module: WModuleId,
    /// The name of the module.
    pub module_name: String,
    /// The register before.
    pub old: OpId,
    /// The register after (its number after the reorder of the module).
    pub new: OpId,
    /// The name of the register before and after.
    pub old_name: String,
    /// The name of the register after.
    pub new_name: String,
    /// The rows before, the slots of a row and the width of a slot.
    pub rows: u32,
    /// The slots of a row.
    pub slots: u32,
    /// The width of a slot.
    pub w: u32,
}

/// What `flatten_array_reg` says about its result: the registers that it made, where the values of
/// each module went and the new names.
#[derive(Clone, Debug, Default)]
pub struct FlattenEvidence {
    /// The renames of the registers, by module name.
    pub renames: Renames,
    /// The registers that the pass made, in module and register order.
    pub regs: Vec<FlatReg>,
    /// What the exact check reads: the registers and the replaced values.
    pub checked: ArrayEvidence,
}

/// The pass `flatten_array_reg`.
#[derive(Debug, Default)]
pub struct FlattenArrayReg {
    /// A fault for the tests; `None` in every flow.
    pub fault: Option<FlattenFault>,
    /// What the last run did.
    pub counts: FlattenCounts,
}

impl FlattenArrayReg {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "flatten_array_reg",
        "Make a register of rows of slots one register of slots, so a write takes no read of its row",
        IrKind::Word,
    )
    .with_parts(&[craft_api::fact::Fact::Word], &[craft_api::fact::Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_phases(&["flatten_array_reg"])
    .with_facts(&[craft_api::fact::Fact::Word], &[], &[])
    .with_after(&["retype_array_reg"])
    .with_input_kinds(&["reg"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for FlattenArrayReg {
    type Evidence = FlattenEvidence;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut WordSubject,
        _env: &mut Env,
    ) -> Result<FlattenEvidence, Diagnostic> {
        self.counts = FlattenCounts::default();
        let fault = self.fault;
        let ir = &subject.ir;
        let modules: Vec<WModuleId> = ir
            .modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .collect();
        let found = try_map_costed(
            &modules,
            |m| ir.ops_of(*m).len() as u64,
            |_, m| Ok(scan_module(ir, *m)),
        )?;
        let cands: Vec<Cand> = found.into_iter().flatten().collect();
        let judged = try_map_costed(
            &cands,
            |c| c.readers.len() as u64 + 1,
            |_, c| Ok(plan_reg(ir, c, fault)),
        )?;
        let plans: Vec<Plan> = judged.into_iter().flatten().collect();
        let mut evidence = FlattenEvidence::default();
        if plans.is_empty() {
            return Ok(evidence);
        }
        let mut out = subject.ir.clone();
        let mut counts = FlattenCounts::default();
        for of_m in plans.chunk_by(|a, b| a.module == b.module) {
            let m = of_m[0].module;
            let refs: Vec<&Plan> = of_m.iter().collect();
            let applied = apply_module(&mut out, &refs)?;
            out.replace_uses_map(&applied.replaced)?;
            let mut cands = applied.dead;
            cands.sort_unstable();
            cands.dedup();
            out.kill_unread_among(m, cands)?;
            let order = out.topological_order(m);
            let remap = out.reorder_module(m, &order)?;
            let module_name = out.module_name(m).to_owned();
            for (old, new) in &applied.replaced {
                evidence.checked.pairs.push(ReplacedValue {
                    module: m,
                    old: *old,
                    new: remap.after(*new),
                });
            }
            for (p, new) in of_m.iter().zip(&applied.regs) {
                counts.regs += 1;
                counts.elements += p.len;
                counts.nested_writes += p.nested;
                evidence
                    .renames
                    .entry(module_name.clone())
                    .or_default()
                    .insert(p.name.clone(), p.new_name.clone());
                evidence.checked.regs.push(ArrayReg {
                    module: m,
                    module_name: module_name.clone(),
                    old: p.reg,
                    new: remap.after_op(*new),
                    name: p.name.clone(),
                    n: p.rows * p.slots,
                    w: p.elem,
                    how: Regroup::Slots(p.slots),
                });
                evidence.regs.push(FlatReg {
                    module: m,
                    module_name: module_name.clone(),
                    old: p.reg,
                    new: remap.after_op(*new),
                    old_name: p.name.clone(),
                    new_name: p.new_name.clone(),
                    rows: p.rows,
                    slots: p.slots,
                    w: p.elem,
                });
            }
            evidence.checked.remaps.insert(m.raw(), remap);
        }
        subject.ir = out;
        self.counts = counts;
        Ok(evidence)
    }
}

/// The self-check of the pass. By structure, the names: the register after is named by the names
/// of the slots of the register before, and element `r * S + s` of it has the name that slot `s`
/// of row `r` had. Then [`crate::WordRefinement`] with the register paired under its new name.
#[derive(Debug, Default)]
pub struct FlattenRefinement {
    check: ArrayCheck,
}

impl FlattenRefinement {
    /// A check with the hooks of the row check (tests only).
    #[must_use]
    pub fn with_hooks(hooks: RowHooks) -> FlattenRefinement {
        FlattenRefinement {
            check: ArrayCheck::with_hooks(hooks),
        }
    }

    /// The warnings of the last run (`SYN1702`).
    pub fn take_rest(&self) -> Vec<Diagnostic> {
        self.check.take_rest()
    }

    /// The units of the last run that the budget left open.
    pub fn take_undecided(&self) -> u32 {
        self.check.take_undecided()
    }

    fn names_wrong(after: &WordSubject, reg: &FlatReg) -> Option<String> {
        let a = &after.ir;
        let ty = a
            .ops_of(reg.module)
            .into_iter()
            .filter(|o| a.op_kind(*o) == OpKind::Reg)
            .find(|o| a.str(craft_word::StrId::new(a.op_attr(*o)[1])) == reg.new_name)
            .map(|o| a.value_ty(result(a, o)));
        let want = Ty::array(reg.rows.checked_mul(reg.slots)?, reg.w);
        if ty != want {
            return Some(format!(
                "module {}: register {:?} is not an array of {} elements of {} bits",
                reg.module_name,
                reg.new_name,
                u64::from(reg.rows) * u64::from(reg.slots),
                reg.w
            ));
        }
        let (n, slots) = (reg.rows * reg.slots, reg.slots);
        for k in 0..n {
            let row = array_element_name(&reg.old_name, reg.rows, slots * reg.w, k / slots);
            let slot = row.and_then(|r| element_name(&r, (k % slots) * reg.w, reg.w));
            let got = array_element_name(&reg.new_name, n, reg.w, k);
            if slot.is_none() || slot != got {
                return Some(format!(
                    "module {}: element {k} of register {:?} is named {got:?}, and slot {} of row {} of {:?} is {slot:?}",
                    reg.module_name,
                    reg.new_name,
                    k % slots,
                    k / slots,
                    reg.old_name
                ));
            }
        }
        None
    }
}

impl craft_pass::Check<WordSubject> for FlattenRefinement {
    type Evidence = FlattenEvidence;

    fn check(
        &self,
        before: &WordSubject,
        after: &WordSubject,
        evidence: &FlattenEvidence,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<craft_pass::Mismatch>, Diagnostic> {
        let mut found: Vec<craft_pass::Mismatch> = evidence
            .regs
            .iter()
            .filter_map(|r| Self::names_wrong(after, r).map(|what| (r, what)))
            .map(|(r, what)| craft_pass::Mismatch {
                unit: r.module_name.clone(),
                what,
                pattern: 0,
                before: String::new(),
                after: String::new(),
            })
            .collect();
        found.extend(refine(
            before,
            after,
            &evidence.renames,
            &BTreeMap::new(),
            env,
            patterns,
        )?);
        if found.is_empty() {
            self.check
                .run((&before.ir, &after.ir), &evidence.checked, env)?;
        }
        Ok(found)
    }
}

/// [`add_node`] for the ops on bits and arrays of elements: extract, extension, `concat`,
/// compare and `array_create`.
fn add_bit_node(
    ir: &mut WordIr,
    m: WModuleId,
    node: &Node,
    value: &dyn Fn(Ref) -> ValueId,
) -> Result<OpId, Diagnostic> {
    Ok(match node {
        Node::Extract {
            like,
            a,
            low,
            width,
        } => add_like(
            ir,
            m,
            *like,
            OpSpec::Extract {
                a: value(*a),
                low: *low,
                width: *width,
            },
        )?,
        Node::Zext { like, a, width } => add_like(
            ir,
            m,
            *like,
            OpSpec::Ext {
                kind: OpKind::Zext,
                a: value(*a),
                width: *width,
            },
        )?,
        Node::Eq { like, a, b } => add_like(
            ir,
            m,
            *like,
            OpSpec::Icmp {
                pred: craft_word::Pred::Eq,
                a: value(*a),
                b: value(*b),
            },
        )?,
        Node::ArrayCreate { like, elems } => {
            let vs: Vec<ValueId> = elems.iter().map(|a| value(*a)).collect();
            add_like(ir, m, *like, OpSpec::ArrayCreate { args: &vs })?
        }
        Node::Concat { like, args } => {
            let vs: Vec<ValueId> = args.iter().map(|a| value(*a)).collect();
            add_like(
                ir,
                m,
                *like,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &vs,
                },
            )?
        }
        _ => unreachable!("the other nodes are made by `add_node`"),
    })
}
