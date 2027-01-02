//! `retype_array_reg`: a flat register that is read and written by whole elements of one grid,
//! made a register of array type.
//!
//! The pass runs in the stage `lower`, after `memory_map` and before `sroa`. A register that a
//! design writes as a packed array (`logic [DEPTH-1:0][W-1:0] mem_q`) is one flat register of
//! `DEPTH * W` bits in the Word IR, and its accesses are `extract` of one element and `bitcast`
//! to the array type. `sroa` splits only registers of array type, so the elements of the flat
//! register do not get an enable each. This is a choice between equal forms (the same bits in
//! another type), so it is a pass and not part of the frontend (`lower` is mechanical).
//!
//! A register is retyped when its type is an integer of `T` bits and a grid of element width
//! `W` (`T = N * W`, `N >= 2`) describes every access, with no threshold and no heuristic:
//!
//! - Readers. Each op that reads the output is an `extract` of one whole element (width `W`,
//!   low bit a multiple of `W`) or a `bitcast` to `!array<N x iW>`. Whatever reads the cast
//!   (`array_get`, `array_inject`, ...) is not looked at. A reader of the whole flat value that
//!   is none of these (an output, an operator, a `concat`) keeps the register flat, and so does
//!   an `extract` of a part of an element, of two elements, or of another width, and a `bitcast`
//!   to another array type.
//! - Writes. The data of the register, read through the ops that build it, is one of the forms
//!   below; the register with a reset also has a constant reset value. The data is rebuilt as
//!   an array:
//!   1. a `bitcast` of a value of the array type `!array<N x iW>` (the result of an
//!      `array_inject`, an `array_create`, a `mux` of arrays): that value;
//!   2. a `mux` of two data in these forms: a `mux` of the arrays of its arms (a write of one
//!      element under its own select, with the other elements held, is this form);
//!   3. a `concat` of exactly `N` operands of `W` bits (the elements, most significant first): the
//!      `array_create` of them, element 0 first (an element that holds is the `extract` of the
//!      register, which reads the array);
//!   4. a constant: the constant array.
//!
//!   Every `mux` and `concat` of the data has no reader but the data itself, so the old ops go and
//!   no operand (a free value) gets a second reader. A data in another form keeps the register
//!   flat.
//! - The result. The new register has the name, clock, enable, reset signal, keep flag, anchor
//!   and region tag of the old one; its reset value is the constant of the old one as an array.
//!   An `extract` of element `k` becomes `array_get(q, k)` with a constant index (which `sroa`
//!   takes as the row register itself), and a `bitcast` to the array type becomes the register.
//!   `sroa` then splits the rows and the second `ff_extract` of the stage gives each row its
//!   write enable from the hold of its element: neither pass changes for this one.
//!
//! The pass never changes what a register holds: the same bits in another type, so the result
//! is [`WordRefinement`](crate::WordRefinement) of the input. A register that does not fit
//! stays flat (a missed retype, never a wrong result).
//!
//! Cost and parallelism. One scan of each module (in parallel across modules, costed by its ops)
//! finds the flat registers and the readers of each; each register is then judged on its own, in
//! parallel, in time linear in its readers and the ops of its data (the counts of the readers
//! of a value come from the one table of the module, [`Uses`]; no scan of the module per
//! register). The serial part adds the ops of the plans in module and register order and makes
//! one `replace_uses_map`, `kill_unread_among` and reorder of each module that has a plan:
//! edit-sized, linear in the ops added. The result does not depend on the thread count. Peak
//! memory is the readers and plans of the registers in flight.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::id::DpRegionId;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{
    Anchor, Bits, OpId, OpKind, OpSpec, Reset, ResetKind, SrcSpan, StrId, Ty, ValueId, WModuleId,
    WordIr, array_name_of_flat,
};

use crate::row_check::{ArrayCheck, ArrayEvidence, ArrayReg, Regroup, ReplacedValue};
use crate::sroa::Uses;
use crate::word::{Renames, WordSubject, refine};

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetypeFault {
    /// The grid of the readers is not checked: an `extract` that is no whole element is read as
    /// the element that holds its low bit.
    SkipGridCheck,
    /// The element width of the new register is half the width found (when it is even).
    WrongElementWidth,
    /// The readers of the old register are not rewritten: they keep reading the flat register.
    KeepFlatReader,
    /// The `concat` of the elements is read most significant element first as element 0.
    ConcatOrder,
    /// The two arms of a `mux` of the data are swapped.
    MuxArmOrder,
    /// The reset value of the new register is zero.
    ResetValue,
    /// A `mux` or `concat` of the data that another op reads is rebuilt (its operands get a
    /// second reader, which a free value must not have).
    SkipSingleReader,
    /// The new register is named with the elements in the other order.
    WrongName,
}

impl RetypeFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [RetypeFault] = &[
        RetypeFault::SkipGridCheck,
        RetypeFault::WrongElementWidth,
        RetypeFault::KeepFlatReader,
        RetypeFault::ConcatOrder,
        RetypeFault::MuxArmOrder,
        RetypeFault::ResetValue,
        RetypeFault::SkipSingleReader,
        RetypeFault::WrongName,
    ];

    /// The name after `retype_array_reg.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            RetypeFault::SkipGridCheck => "skip_grid_check",
            RetypeFault::WrongElementWidth => "wrong_element_width",
            RetypeFault::KeepFlatReader => "keep_flat_reader",
            RetypeFault::ConcatOrder => "concat_order",
            RetypeFault::MuxArmOrder => "mux_arm_order",
            RetypeFault::ResetValue => "reset_value",
            RetypeFault::SkipSingleReader => "skip_single_reader",
            RetypeFault::WrongName => "wrong_name",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<RetypeFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RetypeCounts {
    /// The flat registers that were retyped.
    pub regs: u32,
    /// The elements of those registers.
    pub elements: u32,
}

/// What a value of the new data is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ref {
    /// A value of the module before the pass, of the array type.
    Old(ValueId),
    /// The result of the node of the plan with this number.
    New(u32),
}

/// One op that the plan adds for the data.
#[derive(Clone, Debug)]
enum Node {
    /// `mux(sel, t, f)` of two arrays.
    Mux {
        like: OpId,
        sel: ValueId,
        t: Ref,
        f: Ref,
    },
    /// The array of the elements, element 0 first.
    Create { like: OpId, elems: Vec<ValueId> },
    /// A constant array.
    Const { like: OpId, bits: Bits },
}

/// A flat register and the ops that read it.
#[derive(Clone, Debug)]
struct Cand {
    module: WModuleId,
    reg: OpId,
    /// The ops that read the output, in the order of the module (an op once for each operand).
    readers: Vec<OpId>,
    /// The counts of the readers of the values of the module.
    uses: Arc<Uses>,
}

/// The rewrite of one register.
#[derive(Clone, Debug)]
struct Plan {
    module: WModuleId,
    reg: OpId,
    /// The number of elements and their width.
    len: u32,
    elem: u32,
    /// Whether the register has an enable.
    enable: bool,
    name: String,
    /// The name of the new register: the names of the elements of the old one, element 0 first
    /// (the name of the element `k` of an array register is the run `N - 1 - k` from its low end).
    new_name: String,
    /// The `extract` readers: the op, and the element it reads.
    extracts: Vec<(OpId, u32)>,
    /// The `bitcast` readers.
    casts: Vec<OpId>,
    nodes: Vec<Node>,
    data: Ref,
    /// The constant reset value as an array.
    reset: Option<(ResetKind, Bits)>,
    /// The ops of the old data that the plan replaces.
    old_data: Vec<OpId>,
    elements: u32,
}

/// What the readers of a register say about its grid.
#[derive(Clone)]
struct Grid {
    w: u32,
    extracts: Vec<(OpId, u32)>,
    casts: Vec<OpId>,
    /// The readers that are neither, in order.
    others: Vec<OpId>,
}

/// The grid of the readers of the register `reg` of `t` bits, or `None` when the readers do not
/// share one. `skip` is the fault [`RetypeFault::SkipGridCheck`].
fn grid_of(ir: &WordIr, c: &Cand, t: u32, skip: bool) -> Option<Grid> {
    let mut w: Option<u32> = None;
    let mut extracts = Vec::new();
    let mut casts = Vec::new();
    let mut others = Vec::new();
    for op in &c.readers {
        let res = ValueId::new(ir.op_results(*op).start);
        match ir.op_kind(*op) {
            OpKind::Extract => {
                let width = ir.value_width(res);
                if w.is_some_and(|x| x != width) && !skip {
                    return None;
                }
                w = w.or(Some(width));
                extracts.push((*op, ir.op_attr(*op)[0]));
            }
            OpKind::Bitcast => {
                let Ty::Array { elem, .. } = ir.value_ty(res) else {
                    others.push(*op);
                    continue;
                };
                if w.is_some_and(|x| x != elem) {
                    return None;
                }
                w = w.or(Some(elem));
                casts.push(*op);
            }
            _ => others.push(*op),
        }
    }
    let w = w?;
    if w == 0 || !t.is_multiple_of(w) || t / w < 2 {
        return None;
    }
    // The element of each `extract`: its low bit is on the grid, and its width is the element
    // width (a bitcast has the type, checked with the new type).
    let mut elems = Vec::with_capacity(extracts.len());
    for (op, low) in &extracts {
        let width = ir.value_width(ValueId::new(ir.op_results(*op).start));
        if !skip && (low % w != 0 || width != w) {
            return None;
        }
        elems.push((*op, low / w));
    }
    Some(Grid {
        w,
        extracts: elems,
        casts,
        others,
    })
}

/// The data of a register in the forms of the module documentation.
struct Data {
    nodes: Vec<Node>,
    root: Ref,
    /// The `mux`, `concat` and `bitcast` ops that the data replaces.
    old: Vec<OpId>,
}

/// Reads the data `root` of a register as an array of type `ty`. `None` when it is in no form.
fn data_of(
    ir: &WordIr,
    c: &Cand,
    root: ValueId,
    ty: Ty,
    fault: Option<RetypeFault>,
) -> Option<Data> {
    let Ty::Array {
        len: count,
        elem: width,
    } = ty
    else {
        return None;
    };
    let mut memo: BTreeMap<ValueId, Ref> = BTreeMap::new();
    let mut nodes: Vec<Node> = Vec::new();
    let mut old: Vec<OpId> = Vec::new();
    // The `mux` and `concat` ops of the data go with the register, so each is read once, by
    // its parent in the data (the root by the register). The count is checked when the op is
    // first reached: a tree that many registers read is refused at its top, not walked.
    let single = fault == Some(RetypeFault::SkipSingleReader);
    let reg_slots = u32::try_from(ir.op_args(c.reg).iter().filter(|a| **a == root).count()).ok()?;
    let private =
        |v: ValueId| single || c.uses.of_value(v) == if v == root { reg_slots } else { 1 };
    // Post-order with an explicit stack: a chain of selects can be long.
    let mut stack: Vec<(ValueId, bool)> = vec![(root, false)];
    while let Some((v, expanded)) = stack.pop() {
        if memo.contains_key(&v) {
            continue;
        }
        let op = ir.value_op(v);
        let args = ir.op_args(op);
        match ir.op_kind(op) {
            OpKind::Bitcast if ir.value_ty(args[0]) == ty => {
                memo.insert(v, Ref::Old(args[0]));
                old.push(op);
            }
            OpKind::Const => {
                let id = u32::try_from(nodes.len()).ok()?;
                nodes.push(Node::Const {
                    like: op,
                    bits: ir.const_bits(op),
                });
                memo.insert(v, Ref::New(id));
                old.push(op);
            }
            OpKind::Mux => {
                if !expanded {
                    if !private(v) {
                        return None;
                    }
                    stack.push((v, true));
                    for a in &args[1..] {
                        stack.push((*a, false));
                    }
                    continue;
                }
                let (mut on, mut off) = (*memo.get(&args[1])?, *memo.get(&args[2])?);
                if fault == Some(RetypeFault::MuxArmOrder) {
                    std::mem::swap(&mut on, &mut off);
                }
                let id = u32::try_from(nodes.len()).ok()?;
                nodes.push(Node::Mux {
                    like: op,
                    sel: args[0],
                    t: on,
                    f: off,
                });
                memo.insert(v, Ref::New(id));
                old.push(op);
            }
            OpKind::Concat => {
                if !private(v)
                    || args.len() != count as usize
                    || args.iter().any(|a| ir.value_width(*a) != width)
                {
                    return None;
                }
                let id = u32::try_from(nodes.len()).ok()?;
                nodes.push(Node::Create {
                    like: op,
                    elems: if fault == Some(RetypeFault::ConcatOrder) {
                        args.clone()
                    } else {
                        args.iter().rev().copied().collect()
                    },
                });
                memo.insert(v, Ref::New(id));
                old.push(op);
            }
            _ => return None,
        }
    }
    Some(Data {
        nodes,
        root: *memo.get(&root)?,
        old,
    })
}

/// The first judgement of a register: its readers are on one grid and nothing else reads it.
fn grid_stage(ir: &WordIr, c: &Cand, fault: Option<RetypeFault>) -> Option<Grid> {
    let t = ir.value_width(ValueId::new(ir.op_results(c.reg).start));
    let grid = grid_of(ir, c, t, fault == Some(RetypeFault::SkipGridCheck))?;
    grid.others.is_empty().then_some(grid)
}

/// Judges one register that passed [`grid_stage`]: the rewrite, or `None` when it stays flat.
fn plan_reg(ir: &WordIr, c: &Cand, grid: Grid, fault: Option<RetypeFault>) -> Option<Plan> {
    let q = ValueId::new(ir.op_results(c.reg).start);
    let t = ir.value_width(q);
    let w = match fault {
        Some(RetypeFault::WrongElementWidth) if grid.w.is_multiple_of(2) => grid.w / 2,
        _ => grid.w,
    };
    let ty = Ty::array(t / w, w)?;
    // The casts must have the type of the register.
    if grid
        .casts
        .iter()
        .any(|op| ir.value_ty(ValueId::new(ir.op_results(*op).start)) != ty)
    {
        return None;
    }
    let shape = ir.reg_shape(c.reg)?;
    let args = ir.op_args(c.reg);
    let reset = match shape.reset {
        None => None,
        Some(kind) => {
            let value = args[2 + usize::from(shape.enable) + 1];
            let vop = ir.value_op(value);
            if ir.op_kind(vop) != OpKind::Const {
                return None;
            }
            let bits = if fault == Some(RetypeFault::ResetValue) {
                Bits::zero(t)
            } else {
                ir.const_bits(vop)
            };
            Some((kind, bits))
        }
    };
    let data = data_of(ir, c, args[1], ty, fault)?;
    let name = ir.str(StrId::new(ir.op_attr(c.reg)[1])).to_owned();
    let (len, elem) = (t / w, w);
    let mut new_name = array_name_of_flat(&name, elem)?;
    if fault == Some(RetypeFault::WrongName) {
        let mut parts: Vec<String> = new_name.split(',').map(str::to_owned).collect();
        parts.reverse();
        new_name = parts.join(",");
    }
    Some(Plan {
        module: c.module,
        reg: c.reg,
        len,
        elem,
        enable: shape.enable,
        name,
        new_name,
        extracts: grid.extracts,
        casts: grid.casts,
        nodes: data.nodes,
        data: data.root,
        reset,
        old_data: data.old,
        elements: t / w,
    })
}

/// The flat registers of a module with the ops that read them.
fn scan_module(ir: &WordIr, m: WModuleId) -> Vec<Cand> {
    let ops = ir.ops_of(m);
    let regs: Vec<OpId> = ops
        .iter()
        .copied()
        .filter(|op| {
            ir.op_kind(*op) == OpKind::Reg
                && ir.reg_shape(*op).is_some()
                && matches!(ir.value_ty(ValueId::new(ir.op_results(*op).start)), Ty::Int(w) if w >= 2)
        })
        .collect();
    if regs.is_empty() {
        return Vec::new();
    }
    let uses = Arc::new(Uses::of(ir, &ops));
    // The candidate of each value, by its dense index.
    let mut which: Vec<u32> = vec![u32::MAX; uses.len()];
    for (i, r) in regs.iter().enumerate() {
        if let Some(at) = uses.index(ValueId::new(ir.op_results(*r).start)) {
            which[at] = u32::try_from(i).unwrap_or(u32::MAX);
        }
    }
    let mut readers: Vec<Vec<OpId>> = vec![Vec::new(); regs.len()];
    for op in &ops {
        for a in ir.op_args(*op) {
            if let Some(at) = uses.index(a)
                && which[at] != u32::MAX
            {
                readers[which[at] as usize].push(*op);
            }
        }
    }
    regs.into_iter()
        .zip(readers)
        .filter(|(_, r)| !r.is_empty())
        .map(|(reg, readers)| Cand {
            module: m,
            reg,
            readers,
            uses: Arc::clone(&uses),
        })
        .collect()
}

/// The number of ops of the data `root` of a register that [`data_of`] can walk (`mux`, `concat`
/// and `bitcast`, each once), the work that judging the register does on its data.
fn cone_size(ir: &WordIr, root: ValueId) -> u64 {
    let mut seen: BTreeSet<ValueId> = BTreeSet::new();
    let mut stack = vec![root];
    while let Some(v) = stack.pop() {
        if !seen.insert(v) {
            continue;
        }
        let op = ir.value_op(v);
        match ir.op_kind(op) {
            OpKind::Mux => stack.extend(ir.op_args(op).into_iter().skip(1)),
            OpKind::Concat => stack.extend(ir.op_args(op)),
            _ => {}
        }
    }
    seen.len() as u64
}

/// A new op like `like`: its region tag and source place.
pub(crate) fn add_like(
    ir: &mut WordIr,
    m: WModuleId,
    like: OpId,
    spec: OpSpec<'_>,
) -> Result<OpId, Diagnostic> {
    let region: Option<DpRegionId> = ir.op_dp_region(like);
    let span = ir
        .op_span(like)
        .map(|s| (s.file.to_owned(), s.start, s.end));
    let sp = span.as_ref().map(|(f, s, e)| SrcSpan {
        file: f,
        start: *s,
        end: *e,
    });
    ir.add_op(m, spec, region, sp)
}

/// The value of the first result of `op`.
pub(crate) fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// Makes the readers of the old register read the new one: an `extract` of element `k` is
/// `array_get(q, k)` with a constant index (one constant for each index of the module), a cast
/// is the register.
fn rewrite_readers(
    ir: &mut WordIr,
    plan: &Plan,
    qa: ValueId,
    indices: &mut BTreeMap<(u32, u32), ValueId>,
    map: &mut BTreeMap<ValueId, ValueId>,
) -> Result<(), Diagnostic> {
    let width = (plan.len - 1).max(1).ilog2() + 1;
    for (op, k) in &plan.extracts {
        let at = if let Some(v) = indices.get(&(width, *k)) {
            *v
        } else {
            let bits = Bits::from_u64(width, u64::from(*k))?;
            let c = add_like(ir, plan.module, *op, OpSpec::Const(&bits))?;
            indices.insert((width, *k), result(ir, c));
            result(ir, c)
        };
        let get = add_like(ir, plan.module, *op, OpSpec::ArrayGet { a: qa, i: at })?;
        map.insert(result(ir, *op), result(ir, get));
    }
    for op in &plan.casts {
        map.insert(result(ir, *op), qa);
    }
    Ok(())
}

/// Adds the ops of the plans of one module. Returns the replacements of values and the ops that
/// may go.
fn apply_module(
    ir: &mut WordIr,
    plans: &[&Plan],
    fault: Option<RetypeFault>,
) -> Result<Applied, Diagnostic> {
    let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut cands: Vec<OpId> = Vec::new();
    let mut regs: Vec<OpId> = Vec::new();
    let mut indices: BTreeMap<(u32, u32), ValueId> = BTreeMap::new();
    for plan in plans {
        let m = plan.module;
        let (len, elem) = (plan.len, plan.elem);
        let args = ir.op_args(plan.reg);
        let zero = Bits::zero(len * elem);
        let placeholder = add_like(ir, m, plan.reg, OpSpec::ConstArray { bits: &zero, elem })?;
        let reset_value = match &plan.reset {
            Some((_, bits)) => Some(add_like(
                ir,
                m,
                plan.reg,
                OpSpec::ConstArray { bits, elem },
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
            Ref::New(i) => made[i as usize],
        };
        for node in &plan.nodes {
            let op = match node {
                Node::Mux { like, sel, t, f } => add_like(
                    ir,
                    m,
                    *like,
                    OpSpec::Mux {
                        sel: *sel,
                        t: value(*t, &made),
                        f: value(*f, &made),
                    },
                )?,
                Node::Create { like, elems } => {
                    add_like(ir, m, *like, OpSpec::ArrayCreate { args: elems })?
                }
                Node::Const { like, bits } => {
                    add_like(ir, m, *like, OpSpec::ConstArray { bits, elem })?
                }
            };
            made.push(result(ir, op));
        }
        ir.set_arg(reg, 1, value(plan.data, &made))?;
        if fault != Some(RetypeFault::KeepFlatReader) {
            rewrite_readers(ir, plan, qa, &mut indices, &mut map)?;
        }
        if plan.reset.is_some() {
            cands.push(ir.value_op(args[2 + usize::from(plan.enable) + 1]));
        }
        cands.push(plan.reg);
        cands.push(placeholder);
        cands.extend(plan.old_data.iter().copied());
        cands.extend(plan.extracts.iter().map(|(op, _)| *op));
        cands.extend(plan.casts.iter().copied());
    }
    Ok(Applied { map, cands, regs })
}

/// What the ops of a module added: the replaced values, the ops that may go and the new registers.
struct Applied {
    map: BTreeMap<ValueId, ValueId>,
    cands: Vec<OpId>,
    regs: Vec<OpId>,
}

/// What `retype_array_reg` says about its result: the new names and what the exact check reads.
#[derive(Clone, Debug, Default)]
pub struct RetypeEvidence {
    /// The renames of the registers, by module name.
    pub renames: Renames,
    /// The registers that the pass made, the values it replaced and where the values went.
    pub checked: ArrayEvidence,
}

/// The pass `retype_array_reg`.
#[derive(Debug, Default)]
pub struct RetypeArrayReg {
    /// A fault for the tests; `None` in every flow.
    pub fault: Option<RetypeFault>,
    /// What the last run did.
    pub counts: RetypeCounts,
}

impl RetypeArrayReg {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "retype_array_reg",
        "Give a flat register the array type when every access is a whole element of one grid",
        IrKind::Word,
    )
    .with_parts(
        &[craft_api::fact::Fact::Word],
        &[craft_api::fact::Fact::Word],
    )
    .with_knobs(&["synth", "run.self_check"])
    .with_phases(&["retype_array_reg"])
    .with_facts(&[craft_api::fact::Fact::Word], &[], &[])
    .with_after(&["memory_map"])
    .with_gate("synth.word.retype_array_reg")
    .with_input_kinds(&["reg"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for RetypeArrayReg {
    type Evidence = RetypeEvidence;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut WordSubject,
        _env: &mut Env,
    ) -> Result<RetypeEvidence, Diagnostic> {
        self.counts = RetypeCounts::default();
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
        let gridded = try_map_costed(
            &cands,
            |c| c.readers.len() as u64 + 1,
            |_, c| Ok(grid_stage(ir, c, fault)),
        )?;
        // The work of the second judgement is the walk of the data, known only now.
        let pending: Vec<(&Cand, Grid, u64)> = cands
            .iter()
            .zip(gridded)
            .filter_map(|(c, g)| {
                g.map(|g| {
                    (
                        c,
                        g,
                        c.readers.len() as u64 + cone_size(ir, ir.op_args(c.reg)[1]),
                    )
                })
            })
            .collect();
        let judged = try_map_costed(
            &pending,
            |p| p.2,
            |_, p| Ok(plan_reg(ir, p.0, p.1.clone(), fault)),
        )?;
        let plans: Vec<Plan> = judged.into_iter().flatten().collect();
        if plans.is_empty() {
            return Ok(RetypeEvidence::default());
        }
        let mut evidence = RetypeEvidence::default();
        let mut out = subject.ir.clone();
        let mut counts = RetypeCounts::default();
        // The plans are in module order (the candidates come module by module).
        for of_m in plans.chunk_by(|a, b| a.module == b.module) {
            let m = of_m[0].module;
            let of_m: Vec<&Plan> = of_m.iter().collect();
            let applied = apply_module(&mut out, &of_m, fault)?;
            out.replace_uses_map(&applied.map)?;
            let mut cands = applied.cands;
            cands.sort_unstable();
            cands.dedup();
            out.kill_unread_among(m, cands)?;
            let order = out.topological_order(m);
            let remap = out.reorder_module(m, &order)?;
            let module_name = out.module_name(m).to_owned();
            for (old, new) in &applied.map {
                evidence.checked.pairs.push(ReplacedValue {
                    module: m,
                    old: *old,
                    new: remap.after(*new),
                });
            }
            for (p, new) in of_m.iter().zip(&applied.regs) {
                evidence.checked.regs.push(ArrayReg {
                    module: m,
                    module_name: module_name.clone(),
                    old: p.reg,
                    new: remap.after_op(*new),
                    name: p.name.clone(),
                    n: p.len,
                    w: p.elem,
                    how: Regroup::Flat,
                });
            }
            evidence.checked.remaps.insert(m.raw(), remap);
            for p in of_m {
                evidence
                    .renames
                    .entry(out.module_name(m).to_owned())
                    .or_default()
                    .insert(p.name.clone(), p.new_name.clone());
                counts.regs += 1;
                counts.elements += p.elements;
            }
        }
        subject.ir = out;
        self.counts = counts;
        Ok(evidence)
    }
}

/// The self-check of the pass: [`crate::WordRefinement`] with the registers paired under their
/// new names.
#[derive(Debug, Default)]
pub struct RetypeRefinement {
    check: ArrayCheck,
}

impl RetypeRefinement {
    /// The warnings of the last run (`SYN1702`).
    pub fn take_rest(&self) -> Vec<Diagnostic> {
        self.check.take_rest()
    }

    /// The units of the last run that the budget left open.
    pub fn take_undecided(&self) -> u32 {
        self.check.take_undecided()
    }
}

impl craft_pass::Check<WordSubject> for RetypeRefinement {
    type Evidence = RetypeEvidence;

    fn check(
        &self,
        before: &WordSubject,
        after: &WordSubject,
        evidence: &RetypeEvidence,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<craft_pass::Mismatch>, Diagnostic> {
        // A free value has one reader: a rebuilt `mux` or `concat` that another op still read
        // would give its operands a second one (`WRD0141`). Only a violation that the input
        // does not have counts.
        let had = undef_violations(&before.ir);
        for (key, n) in undef_violations(&after.ir) {
            if n > had.get(&key).copied().unwrap_or(0) {
                return Err(Diagnostic::new(
                    craft_word::codes::WRD0141,
                    format!(
                        "module {}: a word.undef with anchor {:?} has more than one reader after the pass",
                        key.0, key.1
                    ),
                ));
            }
        }
        let renames = &evidence.renames;
        let mut found = names_wrong(before, after, renames);
        found.extend(refine(
            before,
            after,
            renames,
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

/// The renames that the pass reports, held to the rule of the names: the register that
/// `array_name_of_flat` gives the new name is in the module after, of array type, with the bits
/// and the elements of the flat register before, and no two registers have one new name.
fn names_wrong(
    before: &WordSubject,
    after: &WordSubject,
    renames: &Renames,
) -> Vec<craft_pass::Mismatch> {
    let (b, a) = (&before.ir, &after.ir);
    let mut found = Vec::new();
    let mut bad = |unit: &str, what: String| {
        found.push(craft_pass::Mismatch {
            unit: unit.to_owned(),
            what,
            pattern: 0,
            before: String::new(),
            after: String::new(),
        });
    };
    for (module, pairs) in renames {
        let regs_of = |ir: &WordIr| -> BTreeMap<String, Ty> {
            ir.modules()
                .into_iter()
                .filter(|m| ir.module_name(*m) == module)
                .flat_map(|m| ir.ops_of(m))
                .filter(|o| ir.op_kind(*o) == OpKind::Reg)
                .map(|o| {
                    (
                        ir.str(StrId::new(ir.op_attr(o)[1])).to_owned(),
                        ir.value_ty(ValueId::new(ir.op_results(o).start)),
                    )
                })
                .collect()
        };
        let (regs_b, regs_a) = (regs_of(b), regs_of(a));
        let mut taken: BTreeSet<&str> = BTreeSet::new();
        for (old, new) in pairs {
            if !taken.insert(new) {
                bad(module, format!("two registers are named {new:?}"));
            }
            let want = match (regs_b.get(old), regs_a.get(new)) {
                (Some(Ty::Int(w)), Some(Ty::Array { len, elem })) if len * elem == *w => {
                    array_name_of_flat(old, *elem)
                }
                _ => None,
            };
            if want.as_deref() != Some(new.as_str()) {
                bad(
                    module,
                    format!("register {old:?} is now {new:?}, not {want:?}"),
                );
            }
        }
    }
    found
}

/// The `undef` ops that are not read by exactly one operand slot, counted by module name and
/// anchor (the op ids change when a pass reorders a module, the anchor does not).
fn undef_violations(ir: &WordIr) -> BTreeMap<(String, Option<Anchor>), u32> {
    let mut out: BTreeMap<(String, Option<Anchor>), u32> = BTreeMap::new();
    for m in ir.modules().into_iter().filter(|m| !ir.is_library(*m)) {
        let ops = ir.ops_of(m);
        let uses = Uses::of(ir, &ops);
        for op in ops.iter().filter(|o| ir.op_kind(**o) == OpKind::Undef) {
            if uses.of_value(ValueId::new(ir.op_results(*op).start)) != 1 {
                *out.entry((ir.module_name(m).to_owned(), ir.op_anchor(*op)))
                    .or_default() += 1;
            }
        }
    }
    out
}
