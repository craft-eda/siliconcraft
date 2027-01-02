//! The Word IR oracle of the tests of the Word passes: a builder, the free values as inputs,
//! the exhaustive comparison with the reference evaluator at small widths and the SAT proof on
//! the lowered circuits at wider widths.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b are operands, s a select, w a width"
)]

use craft_bit::name_key;
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};
use craft_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, Pred, ResetKind, StrId, ValueId, WModuleId, WordIr,
    refines,
};
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, pair};
use sc_synth::{LowerOpts, lower};

use super::fixture::{libs, match_lib};

pub fn regions() -> craft_db::DpRegionTable {
    let mut db = craft_db::Db::new();
    let mut t = db.begin();
    t.add_dp_region("r0");
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

// ---- building ---------------------------------------------------------------------------------

pub struct B {
    pub ir: WordIr,
    pub m: WModuleId,
}

pub fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

impl B {
    pub fn new() -> B {
        let mut ir = WordIr::new();
        let m = ir.add_module("top").unwrap();
        B { ir, m }
    }

    pub fn input(&mut self, name: &str, width: u32) -> ValueId {
        let op = self
            .ir
            .add_op(self.m, OpSpec::Input { name, width }, None, None)
            .unwrap();
        value(&self.ir, op)
    }

    pub fn out(&mut self, name: &str, v: ValueId) {
        self.ir
            .add_op(self.m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }

    pub fn op(&mut self, spec: OpSpec<'_>) -> ValueId {
        let op = self.ir.add_op(self.m, spec, None, None).unwrap();
        value(&self.ir, op)
    }

    pub fn nary(&mut self, kind: OpKind, args: &[ValueId]) -> ValueId {
        self.op(OpSpec::Nary { kind, args })
    }

    pub fn n1(&mut self, kind: OpKind, a: ValueId) -> ValueId {
        self.nary(kind, &[a])
    }

    pub fn n2(&mut self, kind: OpKind, a: ValueId, b: ValueId) -> ValueId {
        self.nary(kind, &[a, b])
    }

    pub fn cmp(&mut self, pred: Pred, a: ValueId, b: ValueId) -> ValueId {
        self.op(OpSpec::Icmp { pred, a, b })
    }

    pub fn k(&mut self, width: u32, v: u64) -> ValueId {
        let bits = Bits::from_u64(width, v).unwrap();
        self.op(OpSpec::Const(&bits))
    }

    pub fn ones(&mut self, width: u32) -> ValueId {
        self.k(width, (1u64 << width) - 1)
    }

    pub fn extract(&mut self, a: ValueId, low: u32, width: u32) -> ValueId {
        self.op(OpSpec::Extract { a, low, width })
    }

    pub fn ext(&mut self, kind: OpKind, a: ValueId, width: u32) -> ValueId {
        self.op(OpSpec::Ext { kind, a, width })
    }

    pub fn mux(&mut self, sel: ValueId, t: ValueId, f: ValueId) -> ValueId {
        self.op(OpSpec::Mux { sel, t, f })
    }

    pub fn dc(&mut self, width: u32) -> ValueId {
        self.op(OpSpec::Undef { width })
    }
}

/// The operands of a case: `a` and `b` of the width under test, `s` of one bit, `t` of two.
pub fn outputs(ir: &WordIr) -> Vec<ValueId> {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|op| ir.op_kind(*op) == OpKind::Output)
        .map(|op| ir.op_args(op)[0])
        .collect()
}

/// The kinds of the live ops that are no port, sorted by code.
pub fn kinds(ir: &WordIr) -> Vec<OpKind> {
    let mut v: Vec<OpKind> = ir
        .ops_of(ir.modules()[0])
        .into_iter()
        .map(|o| ir.op_kind(o))
        .filter(|k| !matches!(k, OpKind::Input | OpKind::Output))
        .collect();
    v.sort_by_key(|k| k.code());
    v
}

pub fn sorted(k: &[OpKind]) -> Vec<OpKind> {
    let mut v = k.to_vec();
    v.sort_by_key(|k| k.code());
    v
}

// ---- the two proofs ---------------------------------------------------------------------------

/// Which free values a copy turns into inputs `dc<k>`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Free {
    /// Each `undef`.
    Undef,
    /// Each `undef` and each read of an array or memory past its last element
    /// (`mux(i < n, get, dc)`): the free value is an input that is chosen, not an unknown that
    /// the evaluator spreads over the bits it reaches.
    Reads,
    /// Each `undef`, each division by zero (`mux(b == 0, dc, div)`) and each `onehot_mux`
    /// whose select is not one-hot (`mux(one_hot(sel), onehot_mux, dc)`): every free value of
    /// the format page, one input each, shared by all readers.
    All,
}

/// A copy of the module with each `undef` an input `dc<k>`, and the list of those inputs.
pub fn freed(ir: &WordIr) -> (WordIr, Vec<(ValueId, u32)>) {
    let c = copy(ir, Free::Undef, None);
    (c.ir, c.dcs)
}

/// [`freed`] with each read past the end of an array or memory an input too (`Free::Reads`).
fn freed_reads(ir: &WordIr) -> (WordIr, Vec<(ValueId, u32)>) {
    let c = copy(ir, Free::Reads, None);
    (c.ir, c.dcs)
}

/// A copy of a module (see [`copy`]).
pub struct Copy {
    pub ir: WordIr,
    /// The free inputs and their widths.
    pub dcs: Vec<(ValueId, u32)>,
    /// The value of the copy for each value of the original, by raw ID.
    pub map: std::collections::BTreeMap<u32, ValueId>,
}

std::thread_local! {
    /// The flat registers that the pass under test makes array registers: name and element
    /// width. A listed register is modelled as one input for each element, named as the array
    /// register has them, and joined by a `concat`, so the names are part of the comparison.
    static GRIDS: std::cell::RefCell<std::collections::BTreeMap<String, u32>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// Runs `f` with the flat registers `grids` (name, element width) modelled by element.
#[allow(
    dead_code,
    reason = "used by the case binaries through `shared/case_checks.rs`"
)]
pub fn with_grids<T>(grids: std::collections::BTreeMap<String, u32>, f: impl FnOnce() -> T) -> T {
    GRIDS.with(|g| *g.borrow_mut() = grids);
    let out = f();
    GRIDS.with(|g| g.borrow_mut().clear());
    out
}

/// The element names and width of a flat register that is modelled by element.
fn flat_rows(ir: &WordIr, r: OpId) -> Option<(Vec<String>, u32)> {
    let name = ir.str(StrId::new(ir.op_attr(r)[1])).to_owned();
    let w = GRIDS.with(|g| g.borrow().get(&name).copied())?;
    let total = ir.value_width(value(ir, r));
    if let craft_word::Ty::Array { .. } = ir.value_ty(value(ir, r)) {
        // An array register that a pass regrouped (`flatten_array_reg`): modelled by the
        // elements of the grid, named as the array register of that grid names them.
        let craft_word::Ty::Array { len, elem } = ir.value_ty(value(ir, r)) else {
            return None;
        };
        if elem == w || !elem.is_multiple_of(w) {
            return None;
        }
        // The slots carry the names they had as bits of their row.
        let composite = craft_word::slot_array_name(&name, len, elem / w, w)?;
        let names = (0..total / w)
            .map(|k| {
                craft_word::array_element_name(&composite, total / w, w, k)
                    .map(|n| sanitise(&n))
                    .unwrap_or_default()
            })
            .collect();
        return Some((names, w));
    }
    let names = (0..total / w)
        .map(|k| {
            craft_word::element_name(&name, k * w, w)
                .map(|n| sanitise(&n))
                .unwrap_or_default()
        })
        .collect();
    Some((names, w))
}

/// A name as a word of letters, digits and `_`.
fn sanitise(n: &str) -> String {
    n.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// A register is a free input `reg_<name>` (its output) with the output `next_<name>`, its next
/// state as `craft_word::reg_next` has it: the data, held by the enable, under a synchronous reset
/// (which acts only while the enable is 1 for a reset under the enable). An asynchronous reset
/// is not part of the next state: its signal and value are the outputs `arst_<name>` and
/// `arstv_<name>`. So a case with state is compared as its next-state function and its
/// asynchronous reset. A register of array type is one input for each element, named as the
/// register of that element is by `sroa` (`element_name` from the top), and its output is their
/// `array_create`; its next state, reset value and reset signal are outputs for each element, so
/// the array register and its element registers are compared by name. The inputs are made in
/// the order of their names and the outputs of the registers are emitted in the order of
/// theirs, so two modules with the same registers agree whatever the order of their ops.
/// Gives the registers of `all`.
///
/// # Panics
/// On a register whose flags the verifier would refuse: the oracle models every kind that is
/// legal and refuses the rest.
fn reg_inputs(
    ir: &WordIr,
    b: &mut B,
    map: &mut std::collections::BTreeMap<u32, ValueId>,
    all: &[OpId],
) -> Vec<OpId> {
    let regs: Vec<OpId> = all
        .iter()
        .copied()
        .filter(|o| ir.op_kind(*o) == OpKind::Reg)
        .collect();
    // (the name of the input, its width, the register, the row)
    let mut inputs: Vec<(String, u32, usize, u32)> = Vec::new();
    for (i, r) in regs.iter().enumerate() {
        assert!(
            ir.reg_shape(*r).is_some(),
            "the oracle does not model the flags of register {}: they are not a legal combination",
            reg_name(ir, *r)
        );
        match ir.value_ty(value(ir, *r)) {
            craft_word::Ty::Array { len, elem } => {
                if let Some((names, w)) = flat_rows(ir, *r) {
                    for (k, n) in names.into_iter().enumerate() {
                        inputs.push((format!("reg_{n}"), w, i, k as u32));
                    }
                } else {
                    for (k, n) in row_names(ir, *r, len, elem).into_iter().enumerate() {
                        inputs.push((format!("reg_{n}"), elem, i, k as u32));
                    }
                }
            }
            craft_word::Ty::Int(w) => {
                if let Some((names, elem)) = flat_rows(ir, *r) {
                    for (k, n) in names.into_iter().enumerate() {
                        inputs.push((format!("reg_{n}"), elem, i, k as u32));
                    }
                } else {
                    inputs.push((format!("reg_{}", reg_name(ir, *r)), w, i, 0));
                }
            }
        }
    }
    inputs.sort();
    let mut rows: std::collections::BTreeMap<usize, Vec<(u32, ValueId)>> =
        std::collections::BTreeMap::default();
    for (name, w, i, k) in inputs {
        let q = b.input(&name, w);
        rows.entry(i).or_default().push((k, q));
    }
    for (i, r) in regs.iter().enumerate() {
        let mut v = rows.remove(&i).unwrap();
        if ir.value_ty(value(ir, *r)).is_array() {
            v.sort_by_key(|(k, _)| *k);
            let elems: Vec<ValueId> = v.into_iter().map(|(_, q)| q).collect();
            let mut arr = b.op(OpSpec::ArrayCreate { args: &elems });
            if flat_rows(ir, *r).is_some() {
                arr = b.op(OpSpec::Bitcast {
                    a: arr,
                    to: ir.value_ty(value(ir, *r)),
                });
            }
            map.insert(value(ir, *r).raw(), arr);
        } else if flat_rows(ir, *r).is_some() {
            v.sort_by_key(|(k, _)| *k);
            let elems: Vec<ValueId> = v.into_iter().rev().map(|(_, q)| q).collect();
            let joined = b.op(OpSpec::Nary {
                kind: OpKind::Concat,
                args: &elems,
            });
            map.insert(value(ir, *r).raw(), joined);
        } else {
            map.insert(value(ir, *r).raw(), v[0].1);
        }
    }
    regs
}

/// The sanitised name of each element of the array register `r`, element 0 first: the name that
/// `sroa` gives its register.
fn row_names(ir: &WordIr, r: OpId, len: u32, elem: u32) -> Vec<String> {
    let name = ir.str(StrId::new(ir.op_attr(r)[1])).to_owned();
    (0..len)
        .map(|k| {
            sanitise(
                &craft_word::array_element_name(&name, len, elem, k)
                    .unwrap_or_else(|| panic!("register {name:?} has no name for element {k}")),
            )
        })
        .collect()
}

/// The rows of the memory `op` as the registers of `memory_map` and `sroa` name them (with the
/// names `reg_<row>` and `next_<row>`): its name names all its bits, a rule of the verifier.
fn memory_rows(ir: &WordIr, op: OpId, len: u32, elem: u32) -> Vec<(String, u32, u32)> {
    row_names(ir, op, len, elem)
        .into_iter()
        .enumerate()
        .map(|(k, n)| (n, k as u32 * elem, elem))
        .collect()
}

/// The outputs of the registers `regs` (see [`reg_inputs`]), once their operands are copied.
fn reg_outputs(
    ir: &WordIr,
    b: &mut B,
    map: &std::collections::BTreeMap<u32, ValueId>,
    regs: &[OpId],
) {
    let mut outs: Vec<(String, ValueId)> = Vec::new();
    for r in regs {
        let shape = ir.reg_shape(*r).unwrap();
        let args = ir.op_args(*r);
        let name = reg_name(ir, *r);
        let q = map[&value(ir, *r).raw()];
        let d = map[&args[1].raw()];
        let en = shape.enable.then(|| map[&args[2].raw()]);
        let at = 2 + usize::from(shape.enable);
        let reset = shape
            .reset
            .map(|k| (k, map[&args[at].raw()], map[&args[at + 1].raw()]));
        let hold = |b: &mut B, x: ValueId| en.map_or(x, |e| b.mux(e, x, q));
        let next = match reset {
            None | Some((ResetKind::Async, _, _)) => hold(b, d),
            Some((ResetKind::Sync, r, v)) => {
                let enabled = hold(b, d);
                b.mux(r, v, enabled)
            }
            Some((ResetKind::SyncEn, r, v)) => {
                let loaded = b.mux(r, v, d);
                hold(b, loaded)
            }
        };
        let rows: Vec<String> = match ir.value_ty(value(ir, *r)) {
            craft_word::Ty::Array { len, elem } => {
                flat_rows(ir, *r).map_or_else(|| row_names(ir, *r, len, elem), |(n, _)| n)
            }
            craft_word::Ty::Int(_) => flat_rows(ir, *r).map(|(n, _)| n).unwrap_or_default(),
        };
        let flat_elem = flat_rows(ir, *r).map(|(_, w)| w);
        // One output for the register, or for each element of an array register.
        let row = |b: &mut B, v: ValueId, k: usize| {
            let n = rows.len() as u32;
            let iw = (32 - n.saturating_sub(1).leading_zeros()).max(1);
            if let Some(w) = flat_elem {
                let v = if ir.value_ty(value(ir, *r)).is_array() {
                    b.op(OpSpec::Bitcast {
                        a: v,
                        to: craft_word::Ty::Int(ir.value_width(value(ir, *r))),
                    })
                } else {
                    v
                };
                return b.op(OpSpec::Extract {
                    a: v,
                    low: k as u32 * w,
                    width: w,
                });
            }
            let i = b.k(iw, k as u64);
            b.op(OpSpec::ArrayGet { a: v, i })
        };
        let one = |b: &mut B, outs: &mut Vec<(String, ValueId)>, prefix: &str, v: ValueId| {
            if rows.is_empty() {
                outs.push((format!("{prefix}_{name}"), v));
            } else {
                for (k, n) in rows.iter().enumerate() {
                    let e = row(b, v, k);
                    outs.push((format!("{prefix}_{n}"), e));
                }
            }
        };
        one(b, &mut outs, "next", next);
        if let Some((ResetKind::Async, r, v)) = reset {
            // The signal is one bit: one output for the register, or for each element.
            if rows.is_empty() {
                outs.push((format!("arst_{name}"), r));
            } else {
                for n in &rows {
                    outs.push((format!("arst_{n}"), r));
                }
            }
            one(b, &mut outs, "arstv", v);
        }
    }
    outs.sort_by(|a, b| a.0.cmp(&b.0));
    for (n, v) in outs {
        b.out(&n, v);
    }
}

/// The name of a register, as a word of letters, digits and `_`.
fn reg_name(ir: &WordIr, r: OpId) -> String {
    sanitise(ir.str(StrId::new(ir.op_attr(r)[1])))
}

/// A copy of the module with the free values of `free` as inputs. With `probe = (v, mask)` the
/// value `v` is read as `(v & mask) | (xs & !mask)` where `xs` is a new input: the bits outside
/// the mask are arbitrary. A mask of all ones makes the same function with the input present.
pub fn copy(ir: &WordIr, free: Free, probe: Option<(ValueId, u64)>) -> Copy {
    let m = ir.modules()[0];
    let mut b = B::new();
    let mut map: std::collections::BTreeMap<u32, ValueId> = std::collections::BTreeMap::new();
    let mut dcs = Vec::new();
    let mut probe_input: Option<ValueId> = None;
    // The pass appends the ops it makes, so a reader may come before its operand: copy in an
    // order in which every operand is made first.
    let all = ir.ops_of(m);
    let outs: Vec<OpId> = all
        .iter()
        .copied()
        .filter(|o| ir.op_kind(*o) == OpKind::Output)
        .collect();
    let regs = reg_inputs(ir, &mut b, &mut map, &all);
    let mut todo: Vec<OpId> = all
        .into_iter()
        .filter(|o| !matches!(ir.op_kind(*o), OpKind::Output | OpKind::Reg))
        .collect();
    while !todo.is_empty() {
        let before = todo.len();
        let mut later = Vec::new();
        for op in todo {
            let Some(args) = ready_args(ir, op, &map, free) else {
                if !skips_array_op(ir, op, free) {
                    later.push(op);
                }
                continue;
            };
            let w = ir
                .op_results(op)
                .next()
                .map_or(0, |r| ir.value_width(ValueId::new(r)));
            let attr = ir.op_attr(op);
            let new = match ir.op_kind(op) {
                OpKind::Input => {
                    let name = ir.str(StrId::new(attr[0])).to_owned();
                    Some(b.input(&name, w))
                }
                OpKind::Output => None,
                OpKind::ArrayGet if free == Free::All => {
                    Some(reference_get(&mut b, ir, op, &map, &mut dcs))
                }
                OpKind::ArrayGet if free == Free::Reads => {
                    let get = copy_typed_op(&mut b, ir, op, &args);
                    Some(past_end(&mut b, ir, op, (get, args[1]), &mut dcs))
                }
                OpKind::ReadPort if free == Free::Reads => {
                    let get = copy_memory_op(&mut b, ir, op, &args).unwrap();
                    Some(past_end(&mut b, ir, op, (get, args[1]), &mut dcs))
                }
                OpKind::Const
                | OpKind::ArrayCreate
                | OpKind::ArrayGet
                | OpKind::ArrayInject
                | OpKind::Bitcast
                | OpKind::Freeze => Some(copy_typed_op(&mut b, ir, op, &args)),
                OpKind::Shiftx => Some(copy_shiftx(&mut b, ir, op, &args, free, &mut dcs)),
                OpKind::Macc => Some(copy_macc(&mut b, ir, op, &args, w)),
                OpKind::Undef => Some(free_input(&mut b, w, &mut dcs)),
                OpKind::Memory | OpKind::ReadPort | OpKind::WritePort => {
                    copy_memory_op(&mut b, ir, op, &args)
                }
                OpKind::Icmp => Some(b.cmp(ir.icmp_pred(op).unwrap(), args[0], args[1])),
                OpKind::Extract => Some(b.extract(args[0], attr[0], w)),
                OpKind::Replicate => Some(b.op(OpSpec::Replicate {
                    a: args[0],
                    count: attr[0],
                })),
                k @ (OpKind::Zext | OpKind::Sext) => Some(b.ext(k, args[0], w)),
                OpKind::Mux => Some(b.mux(args[0], args[1], args[2])),
                OpKind::OnehotMux => Some(onehot(&mut b, ir, op, &args, w, free, &mut dcs)),
                k @ (OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS)
                    if free == Free::All =>
                {
                    Some(division(&mut b, k, &args, w, &mut dcs))
                }
                k => Some(b.nary(k, &args)),
            };
            if let Some(mut n) = new {
                if let Some((pv, mask)) = probe
                    && pv == value(ir, op)
                {
                    let xs = *probe_input.get_or_insert_with(|| b.input("xs", w));
                    n = probed(&mut b, n, xs, w, mask);
                }
                map.insert(value(ir, op).raw(), n);
            }
        }
        assert!(later.len() < before, "a cycle of ops");
        todo = later;
    }
    for op in outs {
        let name = ir.str(StrId::new(ir.op_attr(op)[0])).to_owned();
        b.out(&name, map[&ir.op_args(op)[0].raw()]);
    }
    reg_outputs(ir, &mut b, &map, &regs);
    if let Some(x) = probe_input {
        b.out("xs_out", x);
    }
    Copy { ir: b.ir, dcs, map }
}

/// A `macc` with the operands that the copy made, in term order.
fn copy_macc(b: &mut B, ir: &WordIr, op: OpId, args: &[ValueId], w: u32) -> ValueId {
    let mut next = args.iter().copied();
    let terms: Vec<craft_word::MaccTerm> = ir
        .macc_terms(op)
        .into_iter()
        .map(|t| {
            let a = next.next().unwrap();
            let b2 = t.b.map(|_| next.next().unwrap());
            craft_word::MaccTerm { a, b: b2, ..t }
        })
        .collect();
    b.op(OpSpec::Macc {
        terms: &terms,
        width: w,
    })
}

/// The read `get` of `op` at the index `ix`, with an index past the last element a new input.
fn past_end(
    b: &mut B,
    ir: &WordIr,
    op: OpId,
    (get, ix): (ValueId, ValueId),
    dcs: &mut Vec<(ValueId, u32)>,
) -> ValueId {
    let args = ir.op_args(op);
    let craft_word::Ty::Array { len, .. } = ir.value_ty(args[0]) else {
        panic!("the array operand of a read is an array");
    };
    let iw = ir.value_width(args[1]);
    if iw < 32 && u64::from(len) >= 1u64 << iw {
        return get;
    }
    let w = ir.value_width(value(ir, op));
    let dc = b.input(&format!("dc{}", dcs.len()), w);
    dcs.push((dc, w));
    let lim = b.k(iw, u64::from(len));
    let ok = b.cmp(Pred::Ult, ix, lim);
    b.mux(ok, get, dc)
}

/// With every free value an input, an array read is the AND-OR of its elements
/// (`reference_get`), so a value of array type is not made in the copy: the op that makes
/// one is left out.
fn skips_array_op(ir: &WordIr, op: OpId, free: Free) -> bool {
    free == Free::All
        && ir
            .op_results(op)
            .next()
            .is_some_and(|r| ir.value_ty(ValueId::new(r)).is_array())
}

/// The operands of `op` in the copy, or `None` when one is not made yet (or the op is left out).
fn ready_args(
    ir: &WordIr,
    op: OpId,
    map: &std::collections::BTreeMap<u32, ValueId>,
    free: Free,
) -> Option<Vec<ValueId>> {
    if skips_array_op(ir, op, free) {
        return None;
    }
    let skipped = |a: &ValueId| free == Free::All && ir.value_ty(*a).is_array();
    if !ir
        .op_args(op)
        .iter()
        .all(|a| map.contains_key(&a.raw()) || skipped(a))
    {
        return None;
    }
    Some(
        ir.op_args(op)
            .iter()
            .filter_map(|a| map.get(&a.raw()).copied())
            .collect(),
    )
}

/// A new input `dc<k>` of `w` bits for a free value, listed in `dcs`.
fn free_input(b: &mut B, w: u32, dcs: &mut Vec<(ValueId, u32)>) -> ValueId {
    let v = b.input(&format!("dc{}", dcs.len()), w);
    dcs.push((v, w));
    v
}

/// A `shiftx` of the copy. The evaluator leaves the free bits of the op open, as it does for a
/// read past the end of an array; the other copies choose them as inputs.
fn copy_shiftx(
    b: &mut B,
    ir: &WordIr,
    op: OpId,
    args: &[ValueId],
    free: Free,
    dcs: &mut Vec<(ValueId, u32)>,
) -> ValueId {
    if free == Free::Undef {
        let width = ir.value_width(value(ir, op));
        b.op(OpSpec::Shiftx {
            a: args[0],
            start: args[1],
            width,
        })
    } else {
        reference_shiftx(b, ir, op, args, dcs)
    }
}

/// The extract at a computed start as a chain of selects over `eq(start, k)` for each position
/// `k` of the operand, with one fresh input for the free bits (a start past the operand and the bits
/// of a window that cross its top): an oracle form of `shiftx` that is independent of the pass
/// `expand_shiftx`, for the proofs that lower both sides.
fn reference_shiftx(
    b: &mut B,
    ir: &WordIr,
    op: OpId,
    args: &[ValueId],
    dcs: &mut Vec<(ValueId, u32)>,
) -> ValueId {
    let (a, s) = (args[0], args[1]);
    let wa = ir.value_width(ir.op_args(op)[0]);
    let sw = ir.value_width(ir.op_args(op)[1]);
    let n = ir.value_width(value(ir, op));
    let d = b.input(&format!("dc{}", dcs.len()), n);
    dcs.push((d, n));
    let mut res = d;
    let reach = if sw >= 32 { wa } else { wa.min(1u32 << sw) };
    for k in 0..reach {
        let m = n.min(wa - k);
        let got = b.extract(a, k, m);
        let leaf = if m < n {
            let hi = b.extract(d, m, n - m);
            b.nary(OpKind::Concat, &[hi, got])
        } else {
            got
        };
        let kk = b.k(sw, u64::from(k));
        let hit = b.cmp(Pred::Eq, s, kk);
        res = b.mux(hit, leaf, res);
    }
    res
}

/// The read of an array as the AND-OR of its elements over `eq(index, k)`, with a free value
/// (a fresh input) for an index past the last element: an oracle form of `array_get` that is
/// independent of the pass `expand_array_get`, for the proofs that lower both sides.
fn reference_get(
    b: &mut B,
    ir: &WordIr,
    op: OpId,
    map: &std::collections::BTreeMap<u32, ValueId>,
    dcs: &mut Vec<(ValueId, u32)>,
) -> ValueId {
    let args = ir.op_args(op);
    let src = ir.value_op(args[0]);
    let idx = map[&args[1].raw()];
    let w = ir.value_width(value(ir, op));
    let iw = ir.value_width(args[1]);
    let craft_word::Ty::Array { len: n, .. } = ir.value_ty(args[0]) else {
        panic!("the array operand of an array_get is an array");
    };
    let elems: Vec<ValueId> = match ir.op_kind(src) {
        OpKind::ArrayCreate => ir.op_args(src).iter().map(|a| map[&a.raw()]).collect(),
        OpKind::Const => {
            let bits = ir.const_bits(src);
            (0..n)
                .map(|k| {
                    let mut words = vec![0u32; (w as usize).div_ceil(32)];
                    for i in 0..w {
                        if bits.bit(k * w + i) {
                            words[(i / 32) as usize] |= 1 << (i % 32);
                        }
                    }
                    let e = Bits::from_words(w, &words).unwrap();
                    b.op(OpSpec::Const(&e))
                })
                .collect()
        }
        OpKind::Bitcast => {
            let x = map[&ir.op_args(src)[0].raw()];
            (0..n).map(|k| b.extract(x, k * w, w)).collect()
        }
        k => panic!("the oracle does not read an array made by {k:?}"),
    };
    let mut terms = Vec::new();
    let reach = if iw < 32 { n.min(1u32 << iw) } else { n };
    for (k, e) in (0..reach).zip(&elems) {
        let kk = b.k(iw, u64::from(k));
        let hit = b.cmp(Pred::Eq, idx, kk);
        let mask = if w == 1 {
            hit
        } else {
            b.ext(OpKind::Sext, hit, w)
        };
        terms.push(b.nary(OpKind::And, &[mask, *e]));
    }
    let sum = if terms.len() == 1 {
        terms[0]
    } else {
        b.nary(OpKind::Or, &terms)
    };
    if iw < 32 && n >= 1u32 << iw {
        return sum;
    }
    let limit = b.k(iw, u64::from(n));
    let inside = b.cmp(Pred::Ult, idx, limit);
    let d = b.input(&format!("dc{}", dcs.len()), w);
    dcs.push((d, w));
    b.mux(inside, sum, d)
}

/// The copy of a constant or of an op that reads or makes an array, with the type of its result.
fn copy_typed_op(b: &mut B, ir: &WordIr, op: OpId, args: &[ValueId]) -> ValueId {
    let ty = ir.value_ty(ValueId::new(ir.op_results(op).start));
    match ir.op_kind(op) {
        OpKind::Const => {
            let bits = ir.const_bits(op);
            match ty {
                craft_word::Ty::Array { elem, .. } => {
                    b.op(OpSpec::ConstArray { bits: &bits, elem })
                }
                craft_word::Ty::Int(_) => b.op(OpSpec::Const(&bits)),
            }
        }
        OpKind::ArrayCreate => b.op(OpSpec::ArrayCreate { args }),
        OpKind::ArrayGet => b.op(OpSpec::ArrayGet {
            a: args[0],
            i: args[1],
        }),
        OpKind::ArrayInject => b.op(OpSpec::ArrayInject {
            a: args[0],
            i: args[1],
            v: args[2],
        }),
        OpKind::Bitcast => b.op(OpSpec::Bitcast { a: args[0], to: ty }),
        _ => b.op(OpSpec::Freeze { a: args[0] }),
    }
}

/// The copy of a memory op: a memory and a read port give their value, a write port has none.
fn copy_memory_op(b: &mut B, ir: &WordIr, op: OpId, args: &[ValueId]) -> Option<ValueId> {
    let attr = ir.op_attr(op);
    match ir.op_kind(op) {
        OpKind::Memory => {
            let name = ir.str(StrId::new(attr[1])).to_owned();
            let (rows, width) = ir.memory_shape(op).unwrap();
            Some(b.op(OpSpec::Memory {
                name: &name,
                rows,
                width,
            }))
        }
        OpKind::ReadPort => Some(b.op(OpSpec::ReadPort {
            mem: args[0],
            addr: args[1],
        })),
        _ => {
            b.ir.add_op(
                b.m,
                OpSpec::WritePort {
                    mem: args[0],
                    clk: args[1],
                    addr: args[2],
                    en: args[3],
                    data: args[4],
                    mask: args[5],
                    priority: attr[0],
                },
                None,
                None,
            )
            .unwrap();
            None
        }
    }
}

/// A one-hot mux; with `Free::All` a select that is not one-hot gives a fresh input.
fn onehot(
    b: &mut B,
    ir: &WordIr,
    op: OpId,
    args: &[ValueId],
    w: u32,
    free: Free,
    dcs: &mut Vec<(ValueId, u32)>,
) -> ValueId {
    let v = b.op(OpSpec::OnehotMux {
        sel: args[0],
        data: &args[1..],
    });
    if free != Free::All {
        return v;
    }
    // Exactly one bit set: `sel != 0 && sel & (sel - 1) == 0`.
    let sw = ir.value_width(ir.op_args(op)[0]);
    let (z, one) = (b.k(sw, 0), b.k(sw, 1));
    let nz = b.cmp(Pred::Ne, args[0], z);
    let dec = b.n2(OpKind::Sub, args[0], one);
    let low = b.n2(OpKind::And, args[0], dec);
    let single = b.cmp(Pred::Eq, low, z);
    let ok = b.n2(OpKind::And, nz, single);
    let fresh = b.input(&format!("dc{}", dcs.len()), w);
    dcs.push((fresh, w));
    b.mux(ok, v, fresh)
}

/// A division or remainder whose result for a zero divisor is a fresh input.
fn division(
    b: &mut B,
    k: OpKind,
    args: &[ValueId],
    w: u32,
    dcs: &mut Vec<(ValueId, u32)>,
) -> ValueId {
    let v = b.nary(k, args);
    let z = b.k(w, 0);
    let zero = b.cmp(Pred::Eq, args[1], z);
    let fresh = b.input(&format!("dc{}", dcs.len()), w);
    dcs.push((fresh, w));
    b.mux(zero, fresh, v)
}

/// `(n & mask) | (xs & !mask)` at width `w`.
fn probed(b: &mut B, n: ValueId, xs: ValueId, w: u32, mask: u64) -> ValueId {
    let full = if w >= 64 { u64::MAX } else { (1u64 << w) - 1 };
    let keep = b.k(w, mask & full);
    let drop = b.k(w, !mask & full);
    let lo = b.n2(OpKind::And, n, keep);
    let hi = b.n2(OpKind::And, xs, drop);
    b.n2(OpKind::Or, lo, hi)
}

pub fn inputs_of(ir: &WordIr) -> Vec<(String, ValueId, u32)> {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Input)
        .map(|o| {
            (
                ir.str(StrId::new(ir.op_attr(o)[0])).to_owned(),
                value(ir, o),
                ir.value_width(value(ir, o)),
            )
        })
        .collect()
}

/// For every input and every choice of the free values of `after`, some choice of the free
/// values of `before` gives the same outputs.
pub fn exhaustive(before: &WordIr, after: &WordIr) {
    if let Err(e) = try_exhaustive(before, after) {
        panic!("{e}");
    }
}

/// The memories of the module with their contents value, their bits and their write ports in
/// priority order, by memory name. A memory is state: its contents are inputs of an exhaustive
/// run, and its next contents are compared as the outputs are.
pub fn memories(ir: &WordIr) -> Vec<(String, OpId, ValueId, u32, Vec<OpId>)> {
    let m = ir.modules()[0];
    let mut v: Vec<_> = ir
        .memory_ports(m)
        .into_iter()
        .map(|(op, ports)| {
            let val = value(ir, op);
            (
                ir.str(StrId::new(ir.op_attr(op)[1])).to_owned(),
                op,
                val,
                ir.value_width(val),
                ports,
            )
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// One input slot: `w` bits at `lo` of the value `v` of `total` bits. A plain input is one slot; a
/// memory is one slot for each row, named `reg_<row name>` as the register of that row is by
/// `memory_map` (so a memory is paired with the array register that replaces it).
#[derive(Clone)]
pub struct Slot {
    pub name: String,
    pub v: ValueId,
    pub w: u32,
    pub lo: u32,
    pub total: u32,
}

/// The inputs of a module, then the rows of its memories, sorted by name.
fn inputs_with_memories(ir: &WordIr) -> Vec<Slot> {
    let mut v: Vec<Slot> = inputs_of(ir)
        .into_iter()
        .map(|(name, v, w)| Slot {
            name,
            v,
            w,
            lo: 0,
            total: w,
        })
        .collect();
    for (_, op, val, bits, _) in memories(ir) {
        let (n, w) = ir.memory_shape(op).unwrap();
        for (name, lo, width) in memory_rows(ir, op, n, w) {
            v.push(Slot {
                name: format!("reg_{name}"),
                v: val,
                w: width,
                lo,
                total: bits,
            });
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// The values of the slots given the bits of each slot, one value for each input or memory.
fn assemble(list: &[Slot], mut bits_of: impl FnMut(&Slot) -> Bits) -> Vec<(ValueId, Bits)> {
    let mut out: Vec<(ValueId, Vec<u32>)> = Vec::new();
    for s in list {
        let b = bits_of(s);
        let i = if let Some(i) = out.iter().position(|(v, _)| *v == s.v) {
            i
        } else {
            out.push((s.v, vec![0u32; (s.total as usize).div_ceil(32)]));
            out.len() - 1
        };
        for j in 0..s.w {
            if b.bit(j) {
                let at = s.lo + j;
                out[i].1[(at / 32) as usize] |= 1 << (at % 32);
            }
        }
    }
    let total = |v: ValueId| list.iter().find(|s| s.v == v).unwrap().total;
    out.into_iter()
        .map(|(v, words)| (v, Bits::from_words(total(v), &words).unwrap()))
        .collect()
}

/// The values to compare after one evaluation, sorted by name: the outputs (the registers of the
/// copy are outputs `next_<name>`) and the next contents of each row of each memory as
/// `next_<row name>`, as the array register that replaces the memory has them. The names, not
/// the order of the ops, pair the two sides.
fn observed(
    ir: &WordIr,
    _outs: &[ValueId],
    vals: &[(ValueId, craft_word::Val)],
) -> Vec<craft_word::Val> {
    let get = |v: ValueId| vals.iter().find(|(id, _)| *id == v).unwrap().1.clone();
    let mut named: Vec<(String, craft_word::Val)> = ir
        .ops_of(ir.modules()[0])
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Output)
        .map(|o| {
            (
                ir.str(StrId::new(ir.op_attr(o)[0])).to_owned(),
                get(ir.op_args(o)[0]),
            )
        })
        .collect();
    for (_, op, _, _, ports) in memories(ir) {
        let next = craft_word::memory_next(ir, op, &ports, vals).unwrap();
        let (n, w) = ir.memory_shape(op).unwrap();
        for (name, lo, width) in memory_rows(ir, op, n, w) {
            let cut = |b: &Bits| {
                let mut words = vec![0u32; (width as usize).div_ceil(32)];
                for j in 0..width {
                    if b.bit(lo + j) {
                        words[(j / 32) as usize] |= 1 << (j % 32);
                    }
                }
                Bits::from_words(width, &words).unwrap()
            };
            named.push((
                format!("next_{name}"),
                craft_word::Val {
                    bits: cut(&next.bits),
                    care: cut(&next.care),
                },
            ));
        }
    }
    named.sort_by(|a, b| a.0.cmp(&b.0));
    named.into_iter().map(|r| r.1).collect()
}

/// [`exhaustive`] as a result, so a test can show that a mutated rule fails it.
///
/// The evaluator spreads a read past the end over every bit it reaches (an `array_inject` at
/// such an index loses the whole array), so it can be less defined after a pass than before
/// where the two are equal for every choice of the free value. A difference is therefore judged
/// again with each read past the end an input that is chosen (`Free::Reads`), the exact
/// meaning; the refinement must hold there.
pub fn try_exhaustive(before: &WordIr, after: &WordIr) -> Result<(), String> {
    exhaustive_with(before, after, freed).or_else(|first| {
        exhaustive_with(before, after, freed_reads)
            .map_err(|e| format!("{first}; with each read past the end chosen: {e}"))
    })
}

/// A module with its free values as inputs, and those inputs.
type Freed = (WordIr, Vec<(ValueId, u32)>);

fn exhaustive_with(
    before: &WordIr,
    after: &WordIr,
    free: fn(&WordIr) -> Freed,
) -> Result<(), String> {
    let (bf, bdc) = free(before);
    let (af, adc) = free(after);
    let (eb, ea) = (
        Evaluator::new(&bf, bf.modules()[0]).unwrap(),
        Evaluator::new(&af, af.modules()[0]).unwrap(),
    );
    let (ob, oa) = (outputs(&bf), outputs(&af));
    let (ib, ia) = (inputs_with_memories(&bf), inputs_with_memories(&af));
    let names = |l: &[Slot]| {
        l.iter()
            .filter(|x| !x.name.starts_with("dc"))
            .map(|x| (x.name.clone(), x.w))
            .collect::<Vec<_>>()
    };
    if names(&ib) != names(&ia) {
        return Err(format!(
            "the inputs and memories differ: {:?} against {:?}",
            names(&ib),
            names(&ia)
        ));
    }
    let real: Vec<&Slot> = ib.iter().filter(|s| !s.name.starts_with("dc")).collect();
    let bits: u32 = real.iter().map(|s| s.w).sum();
    let (nb, na): (u32, u32) = (
        bdc.iter().map(|(_, w)| *w).sum(),
        adc.iter().map(|(_, w)| *w).sum(),
    );
    assert!(bits + nb + na <= 20, "{bits} {nb} {na}");
    let assign = |list: &[Slot], real_p: u64, dc_p: u64| {
        let mut at = 0;
        let mut dat = 0;
        assemble(list, |s| {
            let (src, pos) = if s.name.starts_with("dc") {
                (dc_p, &mut dat)
            } else {
                (real_p, &mut at)
            };
            let x = (src >> *pos) & ((1u64 << s.w) - 1);
            *pos += s.w;
            Bits::from_u64(s.w, x).unwrap()
        })
    };
    for p in 0..1u64 << bits {
        // The input names of the two sides are the same, in the same order.
        let ra: Vec<Slot> = ia.clone();
        for ca in 0..1u64 << na {
            let va = ea.eval(&assign(&ra, p, ca)).unwrap();
            let target = observed(&af, &oa, &va);
            let ok = (0..1u64 << nb).any(|cb| {
                let vb = eb.eval(&assign(&ib, p, cb)).unwrap();
                observed(&bf, &ob, &vb)
                    .iter()
                    .zip(&target)
                    .all(|(o, t)| refines(o, t))
            });
            if !ok {
                let vb = eb.eval(&assign(&ib, p, 0)).unwrap();
                let want = observed(&bf, &ob, &vb);
                return Err(format!(
                    "pattern {p}, choice {ca}: no original choice matches: before {want:?} after {target:?}"
                ));
            }
        }
    }
    Ok(())
}

/// A deterministic stream of words (`SplitMix64`).
#[allow(
    dead_code,
    reason = "used by the case binaries through `shared/case_checks.rs`"
)]
fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// `width` random bits.
#[allow(
    dead_code,
    reason = "used by the case binaries through `shared/case_checks.rs`"
)]
fn random_bits(state: &mut u64, width: u32) -> Bits {
    let mut words: Vec<u32> = (0..width.div_ceil(32))
        .map(|_| splitmix(state) as u32)
        .collect();
    if !width.is_multiple_of(32)
        && let Some(last) = words.last_mut()
    {
        *last &= (1u32 << (width % 32)) - 1;
    }
    Bits::from_words(width, &words).unwrap()
}

/// The refinement of `before` by `after` on `samples` random patterns of the inputs and of the
/// free values of `after`: the check of a case that reads an array, whose proof by SAT would need
/// the free value of an index past the last element on both sides. `before` has no `undef` (its
/// free values are the reads past the end, which the evaluator leaves open), so the patterns
/// need no choice for it. It is a sample, not a proof: the exhaustive sweeps of the pass are in
/// `tests/it/expand_array_get.rs` and the self-check of the pass.
#[allow(
    dead_code,
    reason = "used by the case binaries through `shared/case_checks.rs`"
)]
pub fn try_sampled(before: &WordIr, after: &WordIr, samples: u64) -> Result<(), String> {
    let (bf, bdc) = freed(before);
    let (af, _) = freed(after);
    if !bdc.is_empty() {
        return Err("the sampled check needs a `before` without undef".to_owned());
    }
    let (eb, ea) = (
        Evaluator::new(&bf, bf.modules()[0]).unwrap(),
        Evaluator::new(&af, af.modules()[0]).unwrap(),
    );
    let (ob, oa) = (outputs(&bf), outputs(&af));
    let (ib, ia) = (inputs_with_memories(&bf), inputs_with_memories(&af));
    let mut state = 0x5EED_0000_0000_0001u64;
    for p in 0..samples {
        let vals: Vec<Bits> = ib.iter().map(|s| random_bits(&mut state, s.w)).collect();
        let mut bv = vals.iter();
        let fb = assemble(&ib, |_| bv.next().unwrap().clone());
        let mut av = vals.iter();
        let fa = assemble(&ia, |s| {
            if s.name.starts_with("dc") {
                random_bits(&mut state, s.w)
            } else {
                av.next().unwrap().clone()
            }
        });
        let vb = eb.eval(&fb).unwrap();
        let va = ea.eval(&fa).unwrap();
        let (want, got) = (observed(&bf, &ob, &vb), observed(&af, &oa, &va));
        if !want.iter().zip(&got).all(|(o, t)| refines(o, t)) {
            return Err(format!(
                "sample {p}: the output does not refine: before {want:?} after {got:?}"
            ));
        }
    }
    Ok(())
}

/// The two modules lowered with the free values as inputs and proved equal output by output.
pub fn proved_equal(before: &WordIr, after: &WordIr) {
    if let Err(e) = try_proved_equal(before, after) {
        panic!("{e}");
    }
}

/// [`proved_equal`] as a result.
pub fn try_proved_equal(before: &WordIr, after: &WordIr) -> Result<(), String> {
    let (bf, _) = freed(before);
    let (af, _) = freed(after);
    let lb = lower(&bf, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let la = lower(&af, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let (mb, ma) = (lb.bit.modules()[0], la.bit.modules()[0]);
    let pairs = pair(
        &comb_cut(&lb.bit, mb),
        &comb_cut(&la.bit, ma),
        &name_key(&lb.bit, mb),
        &name_key(&la.bit, ma),
    )
    .unwrap();
    let opts = CheckOpts {
        sim_words: 8,
        budget: Budget::conflicts(2_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    let mut solver = BatSolver::new();
    let report = check_comb(
        (&lb.bit, mb),
        (&la.bit, ma),
        &pairs,
        &opts,
        &mut solver,
        &Job::default(),
    )
    .unwrap();
    assert_ne!(report.outputs.len(), 0);
    for (point, status) in &report.outputs {
        if status != &OutStatus::Equal {
            return Err(format!("{point:?}: {status:?}"));
        }
    }
    Ok(())
}

pub fn verified(ir: &WordIr) {
    let report = craft_word::verify(ir, &regions(), &craft_word::VerifyOptions::structural(1000));
    assert!(
        !report
            .diags
            .iter()
            .any(|d| d.severity() == craft_api::diag::Severity::Error),
        "{:#?}",
        report.diags
    );
}
