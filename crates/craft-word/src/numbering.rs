//! Value numbering of the Word IR: the keys of equal values and the numbering of one module.
//!
//! Two combinational ops are the same value when they have the same kind, attributes, result
//! width, datapath region tag and operands. This is hash-based value numbering of a DAG
//! (Cocke 1970; Click 1995) and structural hashing in the circuit setting (Kuehlmann et al.
//! 2002): a table maps
//! the key of an op to the first value that had it, and the operands of a key are the numbers
//! of the values, so a duplicate whose operands are duplicates is found in the same pass.
//!
//! - The operands of `and`, `or`, `xor`, `add`, `mul` and of `icmp eq`/`ne` are sorted, so
//!   commuted operands are one key. An `icmp` is keyed by the predicate with the smaller code
//!   of its mirror pair (`ugt(a, b)` is `ult(b, a)`; the same for `uge`, `sgt` and `sge`).
//! - A constant is keyed by its bits, not by its place in the constant pool.
//! - The datapath region tag and the array flag of a `onehot_mux` (an attribute) are part of the
//!   key, so two ops merge only with equal marks and no mark is lost.
//! - `input`, `output`, `reg`, `latch`, `clock_gate`, `inst`, `tristate` and `undef` have no
//!   key: a port, a state element and an instance is one object, and each `undef` is its own
//!   free choice.
//! - `freeze` has no key: each `freeze` is one fixed value of its own, so two of them are two
//!   values even for equal operands.
//! - `array_create`, `array_get`, `array_inject`, `bitcast` and `read_port` have a key. The type
//!   of the result is part of it (the element width of an array), so a `bitcast` of one value to
//!   two array types is two values. A `read_port` is keyed by its memory and its address: two
//!   reads of one memory at one address in one step are one value.
//! - `memory` and `write_port` have no key: a memory is state, and the write ports of one memory
//!   apply in the order of their ops, so two equal ports are not one.
//!
//! [`number_module`] numbers one module without changing it and returns what to replace. The
//! values on a word cycle, and the values that read them, get no number (the ops of a cycle have
//! no order to number them in). The representative of a class is its lowest value, so the result
//! does not depend on the order in which the module was walked.

use std::collections::VecDeque;

use craft_core::sorted::SortedMap;

use craft_core::id::DpRegionId;

use crate::bits::Bits;
use crate::ids::{OpId, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::op::{OpKind, Pred};
use crate::rank::ValueRank;

/// A fault of the numbering for the tests of the pass `gvn` (the `gvn.<name>` mutations of the
/// pass tests). No flow sets one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumberFault {
    /// Two write ports with equal operands are one: the later one is removed, whatever the ports
    /// between them write.
    MergeWritePorts,
    /// A `read_port` is keyed by its memory only.
    ReadPortAnyAddress,
    /// The element width of an array result is not part of the key.
    DropElemWidth,
    /// Two `freeze` ops of one operand are one.
    MergeFreeze,
    /// Two `undef` ops of one width are one.
    MergeUndef,
    /// The region tag is not part of the key.
    DropRegion,
    /// The operands of a commutative op are not sorted.
    UnsortedOperands,
    /// An `icmp` is not keyed by the predicate of its mirror pair that is kept.
    NoMirror,
    /// The attributes of an op (an extract offset) are not part of the key.
    DropAttr,
    /// The result width is not part of the key.
    DropWidth,
    /// The highest value of a class stays, not the lowest.
    HighestWins,
    /// A merge of two anchored ops writes no alias for the anchor that goes.
    DropAlias,
}

impl NumberFault {
    /// Every fault, in a fixed order.
    pub const ALL: [NumberFault; 12] = [
        NumberFault::MergeWritePorts,
        NumberFault::ReadPortAnyAddress,
        NumberFault::DropElemWidth,
        NumberFault::MergeFreeze,
        NumberFault::MergeUndef,
        NumberFault::DropRegion,
        NumberFault::UnsortedOperands,
        NumberFault::NoMirror,
        NumberFault::DropAttr,
        NumberFault::DropWidth,
        NumberFault::HighestWins,
        NumberFault::DropAlias,
    ];

    /// The name as the `MUTATE:` line of a case writes it after `gvn.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            NumberFault::MergeWritePorts => "merge_write_ports",
            NumberFault::ReadPortAnyAddress => "read_port_any_address",
            NumberFault::DropElemWidth => "drop_elem_width",
            NumberFault::MergeFreeze => "merge_freeze",
            NumberFault::MergeUndef => "merge_undef",
            NumberFault::DropRegion => "drop_region",
            NumberFault::UnsortedOperands => "unsorted_operands",
            NumberFault::NoMirror => "no_mirror",
            NumberFault::DropAttr => "drop_attr",
            NumberFault::DropWidth => "drop_width",
            NumberFault::HighestWins => "highest_wins",
            NumberFault::DropAlias => "drop_alias",
        }
    }
}

/// Whether ops of kind `k` get a key, with the fault of a test.
fn keyed_kind(k: OpKind, fault: Option<NumberFault>) -> bool {
    is_numbered(k)
        || (k == OpKind::Freeze && fault == Some(NumberFault::MergeFreeze))
        || (k == OpKind::Undef && fault == Some(NumberFault::MergeUndef))
}

/// The key of a value: what makes two ops one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ValueKey {
    kind: u8,
    attr: [u32; 2],
    width: u32,
    /// The datapath region tag, or `NONE`.
    region: u32,
    /// The numbers of the operands (the values themselves, for a leaf).
    args: Vec<u32>,
    /// The bits of a constant.
    bits: Vec<u32>,
    /// The element width of an array result, 0 for an integer.
    elem: u32,
}

/// Whether ops of this kind have a key. Every kind is listed, so a new kind is a compile error.
#[must_use]
pub fn is_numbered(k: OpKind) -> bool {
    match k {
        OpKind::Const
        | OpKind::Add
        | OpKind::Sub
        | OpKind::Mul
        | OpKind::DivU
        | OpKind::DivS
        | OpKind::ModU
        | OpKind::ModS
        | OpKind::Neg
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
        | OpKind::Shiftx
        | OpKind::Concat
        | OpKind::Replicate
        | OpKind::Zext
        | OpKind::Sext
        | OpKind::Mux
        | OpKind::OnehotMux
        | OpKind::ArrayCreate
        | OpKind::ArrayGet
        | OpKind::ArrayInject
        | OpKind::Bitcast
        | OpKind::ReadPort
        | OpKind::Macc => true,
        OpKind::Input
        | OpKind::Output
        | OpKind::Undef
        | OpKind::Freeze
        | OpKind::Memory
        | OpKind::WritePort
        | OpKind::Tristate
        | OpKind::Reg
        | OpKind::Latch
        | OpKind::ClockGate
        | OpKind::Inst => false,
    }
}

/// Whether the operands of the op are interchangeable.
fn commutes(k: OpKind, attr0: u32) -> bool {
    match k {
        OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Add | OpKind::Mul => true,
        OpKind::Icmp => matches!(Pred::from_code(attr0), Some(Pred::Eq | Pred::Ne)),
        _ => false,
    }
}

/// The predicate of the mirror pair that is kept, and whether the operands swap.
fn canonical_pred(p: Pred) -> (Pred, bool) {
    match p {
        Pred::Ugt => (Pred::Ult, true),
        Pred::Uge => (Pred::Ule, true),
        Pred::Sgt => (Pred::Slt, true),
        Pred::Sge => (Pred::Sle, true),
        p => (p, false),
    }
}

impl ValueKey {
    /// The key of `op`, with the operand `a` taken as the number `number(a)`. `None` for an op
    /// that has no key ([`is_numbered`]) or more than one result.
    #[must_use]
    pub fn of(ir: &WordIr, op: OpId, number: &dyn Fn(ValueId) -> u32) -> Option<ValueKey> {
        ValueKey::of_faulty(ir, op, number, None)
    }

    /// [`ValueKey::of`] with the fault of a test.
    fn of_faulty(
        ir: &WordIr,
        op: OpId,
        number: &dyn Fn(ValueId) -> u32,
        fault: Option<NumberFault>,
    ) -> Option<ValueKey> {
        let kind = ir.op_kind(op);
        let results = ir.op_results(op);
        if !keyed_kind(kind, fault) || results.len() != 1 {
            return None;
        }
        let width = ir.value_width(ValueId::new(results.start));
        let region = ir
            .op_dp_region(op)
            .map_or(crate::ids::NONE, DpRegionId::raw);
        let mut attr = ir.op_attr(op);
        let mut bits = Vec::new();
        if kind == OpKind::Const {
            attr = [0, 0];
            bits = ir.const_bits(op).words().to_vec();
        }
        // A `macc` is keyed by its terms in order (the sign, product mark, extension and shift
        // of each, as stored) and its operands in order: no term and no factor is reordered.
        // The attribute range is a place in the constant pool and is not part of the key.
        if kind == OpKind::Macc {
            attr = [0, 0];
            bits = ir.pool_words(op);
        }
        let args: Vec<u32> = ir.op_args(op).into_iter().map(number).collect();
        let mut key = ValueKey::of_parts_faulty(kind, attr, width, region, args, bits, fault);
        if let crate::ty::Ty::Array { elem, .. } = ir.value_ty(ValueId::new(results.start))
            && fault != Some(NumberFault::DropElemWidth)
        {
            key.elem = elem;
        }
        if kind == OpKind::ReadPort && fault == Some(NumberFault::ReadPortAnyAddress) {
            key.args.truncate(1);
        }
        Some(key)
    }

    /// The key of an op made of these parts, with the same normal form as [`ValueKey::of`]: an
    /// `icmp` is keyed by the predicate with the smaller code of its mirror pair (the operands
    /// swap with it), and the operands of a commutative op are sorted. `region` is the raw
    /// region tag, or [`crate::NONE`]; `bits` the words of a constant, empty for any other op.
    #[must_use]
    pub fn of_parts(
        kind: OpKind,
        attr: [u32; 2],
        width: u32,
        region: u32,
        args: Vec<u32>,
        bits: Vec<u32>,
    ) -> ValueKey {
        ValueKey::of_parts_faulty(kind, attr, width, region, args, bits, None)
    }

    /// [`ValueKey::of_parts`] with the fault of a test.
    fn of_parts_faulty(
        kind: OpKind,
        mut attr: [u32; 2],
        mut width: u32,
        mut region: u32,
        mut args: Vec<u32>,
        bits: Vec<u32>,
        fault: Option<NumberFault>,
    ) -> ValueKey {
        if fault == Some(NumberFault::DropRegion) {
            region = crate::ids::NONE;
        }
        if fault == Some(NumberFault::DropWidth) {
            width = 0;
        }
        if kind == OpKind::Icmp
            && fault != Some(NumberFault::NoMirror)
            && let Some(p) = Pred::from_code(attr[0])
        {
            let (c, swap) = canonical_pred(p);
            attr[0] = u32::from(c.code());
            if swap {
                args.reverse();
            }
        }
        if commutes(kind, attr[0]) && fault != Some(NumberFault::UnsortedOperands) {
            args.sort_unstable();
        }
        if fault == Some(NumberFault::DropAttr) && kind != OpKind::Icmp {
            attr = [0, 0];
        }
        ValueKey {
            kind: kind.code(),
            attr,
            width,
            region,
            args,
            bits,
            elem: 0,
        }
    }

    /// The key of an op of this shape, as given: no region tag, no sorting of operands. For a
    /// pass that makes ops of its own and wants them interned beside the ops it found.
    #[must_use]
    pub fn plain(kind: OpKind, attr: [u32; 2], args: &[u32], width: u32) -> ValueKey {
        ValueKey {
            kind: kind.code(),
            attr,
            width,
            region: crate::ids::NONE,
            args: args.to_vec(),
            bits: Vec::new(),
            elem: 0,
        }
    }

    /// The key of a constant of `bits`, without a region tag.
    #[must_use]
    pub fn of_const(bits: &Bits) -> ValueKey {
        ValueKey {
            kind: OpKind::Const.code(),
            attr: [0, 0],
            width: bits.width(),
            region: crate::ids::NONE,
            args: Vec::new(),
            bits: bits.words().to_vec(),
            elem: 0,
        }
    }
}

/// A table from keys to the first value that had them.
#[derive(Clone, Debug, Default)]
pub struct ValueTable {
    map: SortedMap<ValueKey, ValueId>,
}

impl ValueTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> ValueTable {
        ValueTable::default()
    }

    /// The value of `key`, if there is one.
    #[must_use]
    pub fn get(&self, key: &ValueKey) -> Option<ValueId> {
        self.map.get(key).copied()
    }

    /// Records `v` as the value of `key` when the key has none, and returns the value of the key.
    pub fn intern(&mut self, key: ValueKey, v: ValueId) -> ValueId {
        *self.map.get_or_insert_with(key, || v)
    }

    /// Makes `v` the value of `key`, whatever the key had.
    pub fn replace(&mut self, key: ValueKey, v: ValueId) {
        self.map.insert(key, v);
    }

    /// Forgets `key`.
    pub fn remove(&mut self, key: &ValueKey) {
        self.map.remove(key);
    }

    /// The number of keys.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Whether the table has no key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

/// What [`number_module`] found in one module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Numbering {
    /// `(duplicate, representative)`, in increasing order of the duplicate. A representative is
    /// never itself a duplicate.
    pub merges: Vec<(ValueId, ValueId)>,
    /// The ops of the duplicates, in the same order, then (only under the test fault
    /// `MergeWritePorts`) write ports that have no result and so no pair in `merges`.
    pub dead: Vec<OpId>,
    /// Ops that have a key and got no number: on a word cycle or reading one.
    pub cyclic: u32,
    /// Duplicate `add` ops that an `add` reads: the addend tree of that reader ends at the
    /// merged value, which now has more than one reader.
    pub tree_cuts: u32,
    /// Ops with a key.
    pub numbered: u32,
}

/// Numbers the values of module `m` and lists the duplicates. The module is not changed.
#[must_use]
pub fn number_module(ir: &WordIr, m: WModuleId) -> Numbering {
    number_module_with(ir, m, None)
}

/// [`number_module`] with the fault of a test. `MergeWritePorts` lists the later of two write
/// ports with equal operands in `dead` and in no pair of `merges` (a port has no result).
#[must_use]
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one walk in four steps (edges, order, classes, merges) over shared tables; i is an op position, n their count, r and c ranks, v a value, m the module"
)]
pub fn number_module_with(ir: &WordIr, m: WModuleId, fault: Option<NumberFault>) -> Numbering {
    let ops = ir.ops_of(m);
    let rank = ValueRank::of_results(ir, &ops);
    let n = ops.len();
    // The position of the op that makes the value of each rank.
    let mut pos_of = vec![u32::MAX; rank.len()];
    for (i, op) in ops.iter().enumerate() {
        for r in ir.op_results(*op) {
            if let Some(k) = rank.rank(r) {
                pos_of[k as usize] = u32::try_from(i).unwrap_or(u32::MAX);
            }
        }
    }
    let keyed: Vec<bool> = ops
        .iter()
        .map(|op| keyed_kind(ir.op_kind(*op), fault) && ir.op_results(*op).len() == 1)
        .collect();
    // The edges from the op that makes a keyed operand to the keyed op that reads it.
    let args: Vec<Vec<ValueId>> = ops
        .iter()
        .zip(&keyed)
        .map(|(op, k)| if *k { ir.op_args(*op) } else { Vec::new() })
        .collect();
    let mut pending = vec![0u32; n];
    let mut fanout = vec![0u32; n + 1];
    for (i, a) in args.iter().enumerate() {
        for v in a {
            if let Some(p) = producer(&rank, &pos_of, *v)
                && keyed[p]
            {
                pending[i] += 1;
                fanout[p] += 1;
            }
        }
    }
    // Compressed rows: the readers of each keyed op, in op order.
    let mut start = vec![0usize; n + 1];
    for i in 0..n {
        start[i + 1] = start[i] + fanout[i] as usize;
    }
    let mut fill = start.clone();
    let mut readers = vec![0u32; start[n]];
    for (i, a) in args.iter().enumerate() {
        for v in a {
            if let Some(p) = producer(&rank, &pos_of, *v)
                && keyed[p]
            {
                readers[fill[p]] = u32::try_from(i).unwrap_or(u32::MAX);
                fill[p] += 1;
            }
        }
    }
    // The number of each value: itself, or the first value that had its key.
    let mut number: Vec<u32> = rank.values().to_vec();
    let mut queue: VecDeque<usize> = (0..n).filter(|i| keyed[*i] && pending[*i] == 0).collect();
    let mut table = ValueTable::new();
    let mut seen: Vec<usize> = Vec::new();
    let mut out = Numbering::default();
    while let Some(i) = queue.pop_front() {
        let op = ops[i];
        let res = ValueId::new(ir.op_results(op).start);
        let Some(r) = rank.rank(res.raw()) else {
            continue;
        };
        let key = ValueKey::of_faulty(
            ir,
            op,
            &|a| rank.rank(a.raw()).map_or(a.raw(), |k| number[k as usize]),
            fault,
        );
        if let Some(key) = key {
            let first = table.intern(key, res);
            number[r as usize] = first.raw();
            seen.push(i);
        }
        let end = start[i + 1];
        for s in &readers[start[i]..end] {
            let s = *s as usize;
            pending[s] -= 1;
            if pending[s] == 0 {
                queue.push_back(s);
            }
        }
    }
    out.numbered = u32::try_from(keyed.iter().filter(|k| **k).count()).unwrap_or(u32::MAX);
    out.cyclic = out
        .numbered
        .saturating_sub(u32::try_from(seen.len()).unwrap_or(u32::MAX));
    // The lowest value of each class.
    let mut lowest: Vec<u32> = number.clone();
    for i in &seen {
        let v = ir.op_results(ops[*i]).start;
        if let Some(r) = rank.rank(v)
            && let Some(c) = rank.rank(number[r as usize])
        {
            let c = c as usize;
            lowest[c] = if fault == Some(NumberFault::HighestWins) {
                lowest[c].max(v)
            } else {
                lowest[c].min(v)
            };
        }
    }
    let mut dups: Vec<(u32, u32, usize)> = Vec::new();
    for i in &seen {
        let v = ir.op_results(ops[*i]).start;
        let Some(r) = rank.rank(v) else { continue };
        let Some(c) = rank.rank(number[r as usize]) else {
            continue;
        };
        let rep = lowest[c as usize];
        if rep != v {
            dups.push((v, rep, *i));
        }
    }
    dups.sort_unstable();
    for (v, rep, i) in dups {
        if ir.op_kind(ops[i]) == OpKind::Add {
            let r = rank.rank(v).map(|r| pos_of[r as usize] as usize);
            if let Some(p) = r {
                let reads_add = readers[start[p]..start[p + 1]]
                    .iter()
                    .any(|s| ir.op_kind(ops[*s as usize]) == OpKind::Add);
                out.tree_cuts += u32::from(reads_add);
            }
        }
        out.merges.push((ValueId::new(v), ValueId::new(rep)));
        out.dead.push(ops[i]);
    }
    if fault == Some(NumberFault::MergeWritePorts) {
        // Equal after the merges above: the operands are taken through them.
        let rep: std::collections::BTreeMap<u32, u32> =
            out.merges.iter().map(|(d, r)| (d.raw(), r.raw())).collect();
        let mut first: std::collections::BTreeMap<Vec<u32>, OpId> =
            std::collections::BTreeMap::new();
        for op in &ops {
            if ir.op_kind(*op) == OpKind::WritePort {
                let args: Vec<u32> = ir
                    .op_args(*op)
                    .iter()
                    .map(|a| rep.get(&a.raw()).copied().unwrap_or(a.raw()))
                    .collect();
                if first.insert(args, *op).is_some() {
                    out.dead.push(*op);
                }
            }
        }
    }
    out
}

/// The position of the op that makes `v`.
fn producer(rank: &ValueRank, pos_of: &[u32], v: ValueId) -> Option<usize> {
    let r = rank.rank(v.raw())?;
    let p = pos_of[r as usize];
    (p != u32::MAX).then_some(p as usize)
}
