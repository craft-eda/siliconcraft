//! The row check of `memory_map`.
//!
//! By structure (exact, no search, `SYN1705`): the register has the name, the keep flag and the
//! region tag of the memory, the clock of its write ports (a constant 0 with none), no enable and
//! no reset, and it holds its value when the memory has no write port; each read port is an
//! `array_get` of the register output at the address of the port, with its anchor and region
//! tag; every op of the input that reads a read port reads the value that replaced it (a reader
//! that stayed and reads another value is `SYN1705`); each op that the pass made for the memory
//! or a port carries the region tag of the op it was made for. The memory, its write ports in
//! priority order (`WordIr::memory_ports`) and its readers are read from the input itself, not
//! from the bookkeeping of the pass.
//!
//! By the equivalence checker: the next contents of each row. The side before builds them from
//! the format page, row by row, over the write ports in the order of their priority:
//! `row = (row & ~m) | (data & m)` with `m` the mask when `en` is 1 and the address is the row,
//! else 0 (an address past the last row is no row). The side after builds the same row from the
//! ops of the register's data, one row at a time and with no model of the whole array:
//! `row_k(mux(en, array_inject(A, i, v), A)) = mux(en, mux(i == k, v, row_k(A)), row_k(A))`, down
//! to the output of the register, which is the row input `k`. The read that merges a write with
//! its row, `array_get(A, a)`, is one free input `G` (`g<value>`), and a row is decided under the
//! constraint `a == k -> G == row_k(A)`, which is the definition of `array_get` on the format
//! page. The constraint names the array and the index of the read itself, not those of the
//! write, so a read of another array or row leaves `G` free where the write needs it and the row
//! is `SYN1701`. Only the reads that the pass made for a write port are merged reads; every
//! other `array_get` is copied. Each operand of a write port (address, enable, data and mask,
//! but a constant) is one free input `x<value>`, named by its value before the pass, on both
//! sides: the side after reads the same value through the renumbering, or the one `freeze` of a
//! free operand, so an operand that the pass reads another way is copied down to its sources and
//! its difference is found. Each side copies the ops of the ports once for each range of rows,
//! maps them with `sc_equiv_word::to_model`, and the
//! miter of the range is decided by SAT under `sat.inproc_conflicts`, one solver for each row and
//! one call for each bit of it, with the verdicts of the row check of `sroa` (`SYN1701`,
//! `SYN1703`, `SYN1702`).
//!
//! Cost and memory: the rows are cut into ranges by cost, rows times width times (ports + 1)
//! at most `RANGE_COST` (at least one row), a fixed function of the memory, so the answers do not
//! depend on the threads. Each range is one parallel task; the verdicts are merged in memory and
//! row order. The peak memory is at most the threads times the largest range: the scratch
//! modules and their model of one range (the cones of the operands of the ports, one cone of
//! `ports` ops for each row of the range) and one solver for the cone of one row. Nothing is
//! built whole for a memory, and the serial part is the structure check of each memory (one
//! scan of the module for its ports and readers, a few lookups for each read) and the merge of
//! the verdicts.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::sync::atomic::Ordering;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_equiv_word::model::aig::Lit as ALit;
use sc_equiv_word::model::aig::aig::Node as ANode;
use sc_kernel::{Env, Job, try_map_costed};
use sc_pass::{Check, Mismatch};
use sc_sat::gates::add_and;
use sc_sat::{BatSolver, Budget, Lit, SatKnobs, SatResult, SatSolver};
use sc_word::{Bits, OpId, OpKind, OpSpec, RegShape, StrId, Ty, ValueId, WModuleId, WordIr};

use super::{
    Answer, Assign, Built, Remap, RowHooks, Rows, Side, SroaRefinement, Unit, Verdict, miter_units,
    unit_verdict,
};
use crate::codes::{SYN1705, SYN1712};
use crate::memory_map::{MemEvidence, MemoryMapEvidence};
use crate::word::WordSubject;

/// The self-check of [`crate::MemoryMap`].
#[derive(Debug, Default)]
pub struct MemoryMapRefinement(SroaRefinement);

impl MemoryMapRefinement {
    /// A check with the hooks `hooks` (tests only).
    #[must_use]
    pub fn with_hooks(hooks: RowHooks) -> MemoryMapRefinement {
        MemoryMapRefinement(SroaRefinement::with_hooks(hooks))
    }

    /// The warnings of the last run (`SYN1702`).
    pub fn take_rest(&self) -> Vec<Diagnostic> {
        self.0.take_rest()
    }

    /// The rows of the last run that the budget did not decide (the metric
    /// `synth.memory_map.row_check.undecided`).
    pub fn take_undecided(&self) -> u32 {
        self.0.take_undecided()
    }

    /// The rows of the last run that the solver was asked about.
    pub fn take_units(&self) -> u32 {
        self.0.take_units()
    }

    /// The most ops that the scratch modules of one wave held at once in the last run.
    pub fn take_peak_copy(&self) -> u64 {
        self.0.take_peak_copy()
    }
}

impl Rows {
    /// The tables of the check of a run: the array registers, the reads that merge a write with
    /// its row, and the operands of the write ports that are one free input on each side.
    fn of_memories(
        (before, after): (&WordIr, &WordIr),
        ev: &MemoryMapEvidence,
        shapes: &[(u32, u32)],
        facts: &BTreeMap<u32, ModuleFacts>,
        replaced: &BTreeMap<u32, BTreeMap<u32, ValueId>>,
    ) -> Rows {
        let mut t = Rows::default();
        let none = Remap::default();
        for (m, (n, w)) in ev.mems.iter().zip(shapes) {
            t.arr_after
                .insert(after.op_results(m.reg).start, (m.mem.raw(), *n, *w));
            let remap = ev.remaps.get(&m.module.raw()).unwrap_or(&none);
            let moved = &replaced[&m.module.raw()];
            // Only a read that the pass made for a write port merges it with its row.
            for (owner, op) in &m.made {
                if after.is_alive(*op)
                    && after.op_kind(*op) == OpKind::ArrayGet
                    && before.op_kind(*owner) == OpKind::WritePort
                {
                    t.merge_gets.insert(after.op_results(*op).start);
                }
            }
            // Each operand of a port is one free input, named by its value before the pass: a
            // constant stays what it is.
            let ports = facts[&m.module.raw()].ports.get(&m.mem);
            for p in ports.map_or(&[][..], Vec::as_slice) {
                for b in &before.op_args(*p)[2..6] {
                    if before.op_kind(before.value_op(*b)) == OpKind::Const {
                        continue;
                    }
                    t.cut_before.insert(b.raw());
                    t.cut_after.insert(fin(moved, remap, *b).raw(), b.raw());
                }
            }
            // The one `freeze` that the pass made of a free operand reads that operand.
            for (owner, op) in &m.made {
                if !after.is_alive(*op)
                    || after.op_kind(*op) != OpKind::Freeze
                    || before.op_kind(*owner) != OpKind::Undef
                {
                    continue;
                }
                let u = ValueId::new(before.op_results(*owner).start);
                if t.cut_before.contains(&u.raw()) && after.op_args(*op)[0] == fin(moved, remap, u)
                {
                    t.cut_after.insert(after.op_results(*op).start, u.raw());
                }
            }
        }
        t
    }
}

fn r5(m: &MemEvidence, name: &str, what: &str) -> Diagnostic {
    Diagnostic::new(
        SYN1705,
        format!("module {}: memory {name:?}: {what}", m.module_name),
    )
}

/// What the check reads of the input for the memories of one module: the memories, the write
/// ports of each memory (`WordIr::memory_ports`, in priority order), its read ports and the
/// operand slots that read each read port.
struct ModuleFacts {
    memories: Vec<OpId>,
    ports: BTreeMap<OpId, Vec<OpId>>,
    reads: BTreeMap<OpId, Vec<OpId>>,
    readers: BTreeMap<u32, Vec<(OpId, u32)>>,
}

impl ModuleFacts {
    fn of(before: &WordIr, m: WModuleId) -> ModuleFacts {
        let ops = before.ops_of(m);
        let memories: Vec<OpId> = ops
            .iter()
            .copied()
            .filter(|o| before.op_kind(*o) == OpKind::Memory)
            .collect();
        if memories.is_empty() {
            return ModuleFacts {
                memories,
                ports: BTreeMap::new(),
                reads: BTreeMap::new(),
                readers: BTreeMap::new(),
            };
        }
        let mut reads: BTreeMap<OpId, Vec<OpId>> = BTreeMap::new();
        let mut values: BTreeSet<u32> = BTreeSet::new();
        for o in &ops {
            if before.op_kind(*o) != OpKind::ReadPort {
                continue;
            }
            values.extend(before.op_results(*o));
            let mem = before.value_op(before.op_args(*o)[0]);
            if before.op_kind(mem) == OpKind::Memory {
                reads.entry(mem).or_default().push(*o);
            }
        }
        let mut readers: BTreeMap<u32, Vec<(OpId, u32)>> = BTreeMap::new();
        for op in &ops {
            for (slot, a) in before.op_args(*op).iter().enumerate() {
                if values.contains(&a.raw()) {
                    readers
                        .entry(a.raw())
                        .or_default()
                        .push((*op, u32::try_from(slot).unwrap_or(u32::MAX)));
                }
            }
        }
        ModuleFacts {
            memories,
            ports: before.memory_ports(m).into_iter().collect(),
            reads,
            readers,
        }
    }
}

/// The value after the pass of the value `v` before it: the value that replaced a read port, else
/// the value in its new id.
fn fin(replaced: &BTreeMap<u32, ValueId>, remap: &Remap, v: ValueId) -> ValueId {
    replaced
        .get(&v.raw())
        .copied()
        .unwrap_or_else(|| remap.after(v))
}

/// The register, its controls and each read, reader and made op of one memory, by structure.
#[allow(
    clippy::many_single_char_names,
    reason = "m the memory, n rows of w bits, q the output of the register, a the operands"
)]
fn structure(
    (before, after): (&WordIr, &WordIr),
    m: &MemEvidence,
    (n, w): (u32, u32),
    facts: &ModuleFacts,
    replaced: &BTreeMap<u32, ValueId>,
    remap: &Remap,
) -> Result<(), Diagnostic> {
    let name = before.str(StrId::new(before.op_attr(m.mem)[1])).to_owned();
    let bad = |what: &str| r5(m, &name, what);
    let ports: &[OpId] = facts.ports.get(&m.mem).map_or(&[], Vec::as_slice);
    let reg = m.reg;
    // The read ports are the ones of the input, each listed with its own value.
    let mut listed: Vec<OpId> = m.reads.iter().map(|r| r.0).collect();
    listed.sort_unstable();
    let mut have: Vec<OpId> = facts.reads.get(&m.mem).cloned().unwrap_or_default();
    have.sort_unstable();
    if listed != have {
        return Err(bad(
            "the reads that the pass replaced are not the read ports of the memory",
        ));
    }
    for (rop, old, _) in &m.reads {
        if *old != ValueId::new(before.op_results(*rop).start) {
            return Err(bad(&format!("the read {rop} is listed with another value")));
        }
    }
    if !after.is_alive(reg) || after.op_kind(reg) != OpKind::Reg {
        return Err(bad("the register is not a live register"));
    }
    let q = ValueId::new(after.op_results(reg).start);
    if after.value_ty(q) != (Ty::Array { len: n, elem: w }) {
        return Err(bad("the register has another shape than the memory"));
    }
    if after.str(StrId::new(after.op_attr(reg)[1])) != name {
        return Err(bad("the register has another name than the memory"));
    }
    if after.op_keep(reg) != before.op_keep(m.mem) {
        return Err(bad("the register has another keep flag than the memory"));
    }
    if after.op_dp_region(reg) != before.op_dp_region(m.mem) {
        return Err(bad("the register has another region tag than the memory"));
    }
    if after.reg_shape(reg)
        != Some(RegShape {
            enable: false,
            reset: None,
        })
    {
        return Err(bad("the register has an enable or a reset"));
    }
    let args = after.op_args(reg);
    if let Some(p) = ports.first() {
        if args[0] != fin(replaced, remap, before.op_args(*p)[1]) {
            return Err(bad("the register has another clock than the write ports"));
        }
    } else {
        let c = after.value_op(args[0]);
        let zero = after.op_kind(c) == OpKind::Const
            && after.value_width(args[0]) == 1
            && !after.const_bits(c).bit(0);
        if !zero {
            return Err(bad("a memory with no write port has no constant 0 clock"));
        }
        if args[1] != q {
            return Err(bad("a memory with no write port does not hold its value"));
        }
    }
    for (rop, old, new) in &m.reads {
        let at = format!("the read {rop}");
        let no = after.value_op(*new);
        if after.is_alive(no) {
            let a = after.op_args(no);
            if after.op_kind(no) != OpKind::ArrayGet
                || a[0] != q
                || a[1] != fin(replaced, remap, before.op_args(*rop)[1])
            {
                return Err(bad(&format!(
                    "{at} is not a read of the register at its address"
                )));
            }
            if after.op_anchor(no) != before.op_anchor(*rop) {
                return Err(bad(&format!("{at} was rebuilt with another anchor")));
            }
            if after.op_dp_region(no) != before.op_dp_region(*rop) {
                return Err(bad(&format!("{at} was rebuilt with another region tag")));
            }
        }
        // Every reader that stayed reads the new value.
        for (reader, slot) in facts.readers.get(&old.raw()).map_or(&[][..], Vec::as_slice) {
            let at_after = remap.after_op(*reader);
            if after.is_alive(at_after) && after.op_args(at_after)[*slot as usize] != *new {
                return Err(bad(&format!(
                    "{reader} reads another value than the one that replaced {at}"
                )));
            }
        }
    }
    for (owner, op) in &m.made {
        if after.is_alive(*op) && after.op_dp_region(*op) != before.op_dp_region(*owner) {
            return Err(bad(&format!(
                "{op} was made for {owner} with another region tag"
            )));
        }
    }
    Ok(())
}

impl Side<'_> {
    /// The next contents of row `k` of the memory `mem` of rows of `w` bits by the format page:
    /// the write ports in order, each changing the bits of the row that its mask selects when
    /// its enable is 1 and its address is `k`.
    fn next_row(
        &mut self,
        mem: u32,
        ports: &[sc_word::OpId],
        k: u32,
        w: u32,
    ) -> Result<ValueId, Diagnostic> {
        let src = self.src;
        let mut cur = self.row_input(mem, k, w)?;
        for p in ports {
            let args = src.op_args(*p);
            let iw = src.value_width(args[2]);
            if iw < 64 && u64::from(k) >= 1u64 << iw {
                continue;
            }
            let (addr, en) = (self.value(args[2])?, self.value(args[3])?);
            let (data, mask) = (self.value(args[4])?, self.value(args[5])?);
            let at = Bits::from_u64(iw, u64::from(k))?;
            let at = self.add(OpSpec::Const(&at))?;
            let hit = self.add(OpSpec::Icmp {
                pred: sc_word::Pred::Eq,
                a: addr,
                b: at,
            })?;
            let on = self.add(OpSpec::Nary {
                kind: OpKind::And,
                args: &[hit, en],
            })?;
            let wide = if w > 1 {
                self.add(OpSpec::Replicate { a: on, count: w })?
            } else {
                on
            };
            let wm = self.add(OpSpec::Nary {
                kind: OpKind::And,
                args: &[wide, mask],
            })?;
            let keep = self.add(OpSpec::Nary {
                kind: OpKind::Not,
                args: &[wm],
            })?;
            let old = self.add(OpSpec::Nary {
                kind: OpKind::And,
                args: &[cur, keep],
            })?;
            let new = self.add(OpSpec::Nary {
                kind: OpKind::And,
                args: &[data, wm],
            })?;
            cur = self.add(OpSpec::Nary {
                kind: OpKind::Or,
                args: &[old, new],
            })?;
        }
        Ok(cur)
    }
}

impl Side<'_> {
    /// Row `k` of the array value `arr` of the side after (the output of the register, or a
    /// `mux` or `array_inject` over such values), as a scratch value, made row by row with no
    /// model of the array. `w` is the width of a row.
    fn row_of(&mut self, arr: ValueId, k: u32, w: u32) -> Result<ValueId, Diagnostic> {
        if let Some(v) = self.row_memo.get(&(arr.raw(), k)) {
            return Ok(*v);
        }
        let src = self.src;
        let op = src.value_op(arr);
        let args = src.op_args(op);
        let v = match src.op_kind(op) {
            OpKind::Reg => {
                let Some((mem, _, _)) = self.rows.arr_after.get(&arr.raw()).copied() else {
                    return Err(self.refuse(&format!("{op} is a register that no memory made")));
                };
                self.row_input(mem, k, w)?
            }
            OpKind::Mux => {
                let sel = self.value(args[0])?;
                let (t, f) = (self.row_of(args[1], k, w)?, self.row_of(args[2], k, w)?);
                self.add(OpSpec::Mux { sel, t, f })?
            }
            OpKind::ArrayInject => {
                let iw = src.value_width(args[1]);
                let old = self.row_of(args[0], k, w)?;
                if iw < 64 && u64::from(k) >= 1u64 << iw {
                    old
                } else {
                    let idx = self.value(args[1])?;
                    let kc = Bits::from_u64(iw, u64::from(k))?;
                    let kc = self.add(OpSpec::Const(&kc))?;
                    let hit = self.add(OpSpec::Icmp {
                        pred: sc_word::Pred::Eq,
                        a: idx,
                        b: kc,
                    })?;
                    let new = self.value(args[2])?;
                    self.add(OpSpec::Mux {
                        sel: hit,
                        t: new,
                        f: old,
                    })?
                }
            }
            kind => {
                return Err(Diagnostic::new(
                    SYN1712,
                    format!(
                        "module {}: {op} ({}) makes an array that is neither a register of a memory, a multiplexer nor an inject",
                        self.module,
                        kind.name()
                    ),
                ));
            }
        };
        self.row_memo.insert((arr.raw(), k), v);
        Ok(v)
    }
}

/// The most `rows * width * (ports + 1)` of one range of rows (at least one row).
const RANGE_COST: u64 = 1 << 12;

/// One memory built for the check of a range of rows.
struct MemBuilt<'a> {
    built: Built<'a>,
    /// The units that are rows, in row order.
    rows: Vec<usize>,
    /// For each row unit, the constraint units that hold for it.
    assume: BTreeMap<usize, Vec<usize>>,
}

/// The ranges of rows of a memory of `n` rows of `w` bits with `ports` write ports: at most
/// `RANGE_COST` bit-ports each, one row at least.
fn ranges(n: u32, w: u32, ports: usize) -> Vec<Range<u32>> {
    let per_row = (u64::from(w) * (ports as u64 + 1)).max(1);
    let size = u32::try_from((RANGE_COST / per_row).max(1)).unwrap_or(u32::MAX);
    (0..n.div_ceil(size))
        .map(|c| c * size..((c + 1) * size).min(n))
        .collect()
}

/// The two scratch modules and the miter of the rows `range` of one memory, built from the
/// ports of the input and the ops of the register's data, with the merged reads as free inputs.
#[allow(
    clippy::many_single_char_names,
    reason = "b and a the two sides, m the memory, g a merged read, k a row, n the rows"
)]
fn build_range<'a>(
    (before, after): (&'a WordIr, &'a WordIr),
    rows: &'a Rows,
    m: &'a MemEvidence,
    (ports, remap): (&[OpId], &'a Remap),
    (w, range): (u32, Range<u32>),
) -> Result<MemBuilt<'a>, Diagnostic> {
    let limit = before.value_count();
    let mut b = Side::new(before, rows, false, &m.module_name, remap, limit)?;
    let mut a = Side::new(after, rows, true, &m.module_name, remap, limit)?;
    let d = after.op_args(m.reg)[1];
    let name = before.str(StrId::new(before.op_attr(m.mem)[1])).to_owned();
    let mut units: Vec<Unit> = Vec::new();
    let mut cost: Vec<u64> = Vec::new();
    let mut row_units: Vec<usize> = Vec::new();
    let mut assume: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    let per_row = u64::from(w) * (ports.len() as u64 + 1);
    let one = Bits::from_u64(1, 1)?;
    let mut one_b: Option<ValueId> = None;
    for k in range {
        let bv = b.next_row(m.mem.raw(), ports, k, w)?;
        let av = a.row_of(d, k, w)?;
        row_units.push(units.len());
        let row_unit = units.len();
        units.push(Unit {
            what: format!("next contents of row {k} of memory {name:?}"),
            before: bv,
            after: av,
        });
        cost.push(per_row);
        // The constraints of the merged reads known so far, for this row: a read that the cone
        // of the row reaches is known by now, and the others are true statements too.
        let merges = a.merges.clone();
        for (mi, g) in merges.iter().enumerate() {
            let iw = a.ir.value_width(g.index);
            if iw < 64 && u64::from(k) >= 1u64 << iw {
                continue;
            }
            let one_b = *match &mut one_b {
                Some(v) => v,
                v @ None => v.insert(b.add(OpSpec::Const(&one))?),
            };
            let kc = Bits::from_u64(iw, u64::from(k))?;
            let kc = a.add(OpSpec::Const(&kc))?;
            let hit = a.add(OpSpec::Icmp {
                pred: sc_word::Pred::Eq,
                a: g.index,
                b: kc,
            })?;
            let miss = a.add(OpSpec::Nary {
                kind: OpKind::Not,
                args: &[hit],
            })?;
            let rk = a.row_of(g.array, k, w)?;
            let eq_free = a.add(OpSpec::Icmp {
                pred: sc_word::Pred::Eq,
                a: g.free,
                b: rk,
            })?;
            let c = a.add(OpSpec::Nary {
                kind: OpKind::Or,
                args: &[miss, eq_free],
            })?;
            assume.entry(row_unit).or_default().push(units.len());
            units.push(Unit {
                what: format!("the constraint of the merged read {mi} at row {k}"),
                before: one_b,
                after: c,
            });
            cost.push(1);
        }
    }
    let built = miter_units(b, a, units, cost)?;
    Ok(MemBuilt {
        built,
        rows: row_units,
        assume,
    })
}

/// The memories that the pass handled are the memories of the input, no more and no fewer, and
/// each is a memory: their shapes in the order of the evidence.
fn listed_shapes(
    bir: &WordIr,
    mems: &[MemEvidence],
    modules: &[WModuleId],
    facts: &BTreeMap<u32, ModuleFacts>,
) -> Result<Vec<(u32, u32)>, Diagnostic> {
    // The pass handled the memories of the input and no others.
    let mut listed: BTreeMap<u32, Vec<OpId>> = BTreeMap::new();
    for e in mems {
        listed.entry(e.module.raw()).or_default().push(e.mem);
    }
    for m in modules {
        let mut have = listed.remove(&m.raw()).unwrap_or_default();
        have.sort_unstable();
        let mut want = facts[&m.raw()].memories.clone();
        want.sort_unstable();
        if have != want {
            return Err(Diagnostic::new(
                SYN1705,
                format!(
                    "module {}: the memories that the pass handled are not the memories of the module",
                    bir.module_name(*m)
                ),
            ));
        }
    }
    if let Some(e) = mems.iter().find(|e| !facts.contains_key(&e.module.raw())) {
        return Err(Diagnostic::new(
            SYN1705,
            format!("module {}: not a module of the input", e.module_name),
        ));
    }
    let mut shapes: Vec<(u32, u32)> = Vec::with_capacity(mems.len());
    for e in mems {
        shapes.push(bir.memory_shape(e.mem).ok_or_else(|| {
            Diagnostic::new(
                SYN1705,
                format!("module {}: {} is not a memory", e.module_name, e.mem),
            )
        })?);
    }
    Ok(shapes)
}

impl Check<WordSubject> for MemoryMapRefinement {
    type Evidence = MemoryMapEvidence;

    fn check(
        &self,
        before: &WordSubject,
        after: &WordSubject,
        evidence: &MemoryMapEvidence,
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let sat = SatKnobs::from_values(&env.knobs)?;
        let hooks = self.0.hooks;
        let budget = Budget::conflicts(
            hooks
                .conflicts
                .unwrap_or_else(|| u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
        );
        let (bir, air) = (&before.ir, &after.ir);
        let none = Remap::default();
        let mems = &evidence.mems;
        // The memories, their ports and reads and the readers of each module, read from the
        // input (one scan of each module).
        let modules: Vec<WModuleId> = bir
            .modules()
            .into_iter()
            .filter(|m| !bir.is_library(*m))
            .collect();
        let facts: BTreeMap<u32, ModuleFacts> = modules
            .iter()
            .map(|m| m.raw())
            .zip(try_map_costed(
                &modules,
                |m| bir.ops_of(*m).len() as u64,
                |_, m| Ok(ModuleFacts::of(bir, *m)),
            )?)
            .collect();
        let shapes = listed_shapes(bir, mems, &modules, &facts)?;
        // What replaced each read port of a module.
        let mut replaced: BTreeMap<u32, BTreeMap<u32, ValueId>> = BTreeMap::new();
        for m in mems {
            let e = replaced.entry(m.module.raw()).or_default();
            for (_, old, new) in &m.reads {
                e.insert(old.raw(), *new);
            }
        }
        let rows = Rows::of_memories((bir, air), evidence, &shapes, &facts, &replaced);
        let remap_of = |m: &MemEvidence| evidence.remaps.get(&m.module.raw()).unwrap_or(&none);
        try_map_costed(
            mems,
            |m| m.reads.len() as u64 + m.made.len() as u64 + 1,
            |j, m| {
                structure(
                    (bir, air),
                    m,
                    shapes[j],
                    &facts[&m.module.raw()],
                    &replaced[&m.module.raw()],
                    remap_of(m),
                )
            },
        )?;
        // The tasks: the ranges of rows of every memory that has a write port, in order.
        let mut tasks: Vec<(usize, Range<u32>)> = Vec::new();
        for (j, m) in mems.iter().enumerate() {
            let ports = facts[&m.module.raw()].ports.get(&m.mem).map_or(0, Vec::len);
            if ports == 0 {
                continue;
            }
            let (n, w) = shapes[j];
            tasks.extend(ranges(n, w, ports).into_iter().map(|r| (j, r)));
        }
        let verdicts = try_map_costed(
            &tasks,
            |(j, r)| {
                let (_, w) = shapes[*j];
                let ports = facts[&mems[*j].module.raw()]
                    .ports
                    .get(&mems[*j].mem)
                    .map_or(0, Vec::len);
                u64::from(r.end - r.start) * u64::from(w) * (ports as u64 + 1) + 1
            },
            |_, (j, r)| {
                let m = &mems[*j];
                let ports: &[OpId] = &facts[&m.module.raw()].ports[&m.mem];
                let (_, w) = shapes[*j];
                let mb = build_range((bir, air), &rows, m, (ports, remap_of(m)), (w, r.clone()))?;
                let copied =
                    u64::from(mb.built.b.ir.op_count()) + u64::from(mb.built.a.ir.op_count());
                self.0.peak_copy.fetch_max(copied, Ordering::SeqCst);
                let mut out = Vec::with_capacity(mb.rows.len());
                for i in &mb.rows {
                    let answers = solve_units(&mb, &[*i], budget, &env.job)?;
                    out.push(match answers.into_iter().next().flatten() {
                        Some(a) => unit_verdict(&mb.built, &m.module_name, *i, a, hooks)?,
                        None => Verdict::default(),
                    });
                }
                Ok(out)
            },
        )?;
        self.0.report(verdicts.into_iter().flatten().collect());
        Ok(Vec::new())
    }
}

/// Decides the units `units` of a built memory with one solver: the cone of all their bads and
/// of the constraints they assume is encoded once, and each unit is one call under the
/// assumption of its own bad (and the constraints of its row), with its own conflict budget. The
/// answer of each unit, `None` for a unit with no bad.
fn solve_units(
    b: &MemBuilt<'_>,
    units: &[usize],
    budget: Budget,
    job: &Job,
) -> Result<Vec<Option<Answer>>, Diagnostic> {
    let built = &b.built;
    let aig = &built.aig;
    let mut s = BatSolver::new();
    let truth = Lit::pos(s.new_var());
    s.add_clause(&[truth]);
    let assumed = |i: usize| -> Vec<ALit> {
        b.assume
            .get(&i)
            .into_iter()
            .flatten()
            .flat_map(|c| built.bads[*c].iter().copied())
            .collect()
    };
    let mut need: Vec<u32> = units
        .iter()
        .flat_map(|i| {
            built.bads[*i]
                .iter()
                .copied()
                .chain(assumed(*i))
                .map(ALit::var)
                .collect::<Vec<_>>()
        })
        .collect();
    let mut cone: Vec<u32> = Vec::new();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    while let Some(v) = need.pop() {
        if v == 0 || !seen.insert(v) {
            continue;
        }
        cone.push(v);
        if let Some(ANode::And(x, y)) = aig.node(v) {
            need.push(x.var());
            need.push(y.var());
        }
    }
    // Variables of the graph are numbered children first.
    cone.sort_unstable();
    let mut sat: BTreeMap<u32, Lit> = BTreeMap::new();
    let lit_of = |sat: &BTreeMap<u32, Lit>, l: ALit| -> Lit {
        let base = if l.var() == 0 { !truth } else { sat[&l.var()] };
        if l.is_negated() { !base } else { base }
    };
    for v in &cone {
        let x = Lit::pos(s.new_var());
        sat.insert(*v, x);
        if let Some(ANode::And(p, q)) = aig.node(*v) {
            let (lp, lq) = (lit_of(&sat, p), lit_of(&sat, q));
            add_and(&mut s, x, lp, lq);
        }
    }
    let mut out = Vec::with_capacity(units.len());
    for i in units {
        let bads = &built.bads[*i];
        if bads.is_empty() {
            out.push(None);
            continue;
        }
        // Each bad (one bit of the unit) is one call: a call over the cone of one bit decides
        // within a few conflicts where the OR of all the bits of a row would not.
        let held: Vec<Lit> = assumed(*i).iter().map(|l| !lit_of(&sat, *l)).collect();
        let mut answer = Answer::Proved;
        for bad in bads {
            let mut assumptions = vec![lit_of(&sat, *bad)];
            // A constraint holds when its bad (it fails) is 0.
            assumptions.extend(held.iter().copied());
            match s.solve(&assumptions, budget, job)? {
                SatResult::Unsat(_) => {}
                SatResult::Exhausted => answer = Answer::Open,
                SatResult::Sat(model) => {
                    let mut a = Assign::new();
                    for v in &cone {
                        if let Some(n) = built.names.get(v) {
                            a.insert(n.clone(), model.lit_value(sat[v]));
                        }
                    }
                    answer = Answer::Differs(a);
                    break;
                }
            }
        }
        out.push(Some(answer));
    }
    Ok(out)
}
