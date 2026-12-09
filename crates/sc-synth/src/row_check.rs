//! The row check of `sroa`: the self-check that compares a split register with the array
//! register it came from.
//!
//! What is compared, for each web of array values that the pass split:
//!
//! - by structure (exact, no search): each element register is a register with the clock, the
//!   enable, the reset kind and signal, the keep flag and the region tag of the array register
//!   and the name `array_element_name(name, N, W, k)` (`SYN1705`); each read that the
//!   pass rebuilt as a read carries the anchor and the region tag of the read it replaces;
//! - by the equivalence checker, one unit for each next state (the data and the reset value of
//!   each row), each value that the pass replaced (a read, a `bitcast` of an array) and each
//!   enable or reset signal that is not the same value: two small combinational Word IR
//!   modules, the cone before the pass and the cone after it, over the same free inputs (the
//!   current rows, paired by index, every other source value by its id, and one shared input for
//!   each free-producing combinational op: `undef`, `array_get`/`read_port` past the end,
//!   `onehot_mux` off one-hot, `shiftx` past the operand, and division or remainder by zero). Both are mapped
//!   by `sc_equiv_word::to_model`, mitered by `sc_equiv_word::model::miter` (the value before
//!   the pass is the reference, with its free values; the value after it must refine it), and
//!   each bit of a unit (each bad of the miter) is one SAT call under the assumption of its bad
//!   on the one solver that holds the cone of the unit (`solve_groups`, shared with the golden
//!   side and the check of `memory_map`), under the budget `sat.inproc_conflicts` (conflicts,
//!   never time); a unit is decided when all its bits are, and one call for all bits of a read
//!   of a whole array would ask the budget of one bit for thousands.
//!
//! The miter of a web (both sides, every bit of every unit) is swept once before the calls
//! (`sweep_proved`, the serial SAT sweeping of `sc_logic`): the values that the two sides compute
//! alike merge from the inputs up, so a bit behind a long chain of writes is proved by the merges
//! below it, and a bit whose bad merged with the constant 0 needs no call. Each merge is a proof
//! (a structural match of the hashed network or a SAT call that answered unsatisfiable; a call
//! that the budget leaves open merges nothing). What is trusted now: `open_job` (the order and
//! the hashing of the job), `fraig_in` (the sweep) and `aig_of` (the readback), and that the
//! outputs come back in the order of the bads; a bit counts as proved only when its bad came
//! back as the constant 0. Only the bits that stay get a call of their own, with the same
//! budget (`take_solves` counts them). The sweep of one web is serial, so that the answer does
//! not depend on the thread count (the parallel sweep is the same only when no call stays
//! open); the webs of a wave sweep in parallel (phase `sweep`), so the work is one sweep for
//! each web plus the bits that stay. The sweep of a web that cannot be taken (`SYN1724`)
//! proves nothing and leaves every bit to its own call. Fault `RowHooks::no_sweep`.
//!
//! The verdicts: unsatisfiable is proved; a model is replayed on the reference evaluator of the
//! Word IR (`sc_word::refines` on the output of the unit), and a difference it confirms is
//! `SYN1701` (the pass fails and the subject is restored), one it does not is `SYN1703`; a call
//! that the budget stops is `SYN1702` (a warning with the count and the first unit, never a
//! rejection: the budget is not raised to avoid it).
//!
//! The webs are taken in waves, in web order, each wave at most `WAVE_COST` ops of copies (the
//! values of the cones of the units of the web on both sides, the ops of each unit beside them
//! and the bits of its registers) or one web; `web_cost` counts them before the copy, and the
//! copies of one wave never hold more (`peak_copy` measures it). A cone that several webs read
//! (a shared datapath that many small arrays write) is copied once for each web, so it counts for
//! each web: a wave holds the webs times the cone, never more than its limit. In a wave, the cones
//! of all units of a web are copied once into one pair of scratch modules and mitered once (one
//! parallel task for each web, `try_map_costed` costed by that count), so a node of the cone of
//! an array (an `array_inject` read by every row) is copied once, not once per unit; then every
//! unit of the wave is one parallel task on the miter of its web, which walks the cone of each
//! of its bads in turn (the bits of one row, or of one read of the whole array). The work is linear in the
//! cones: the copies and the miters in the ops of the cones, the SAT calls in the cones of the
//! units. The peak memory is the miters of one wave, at most `WAVE_COST` ops of copies or the
//! largest web (a fixed bound, not one that grows with the threads), plus one solver for the cone
//! of one unit per thread. The verdicts are merged in web and unit order, and the waves do not
//! depend on the thread count, so the diagnostics and the counts are the same at any thread
//! count.
//!
//! Before the proof, the copies of a free value that the pass made for rows are read by structure
//! (`SYN1713`): the source is gone, and each copy is reached only through the then-arm of the
//! multiplexer of its row, `eq(i, k)` with one index `i` for all copies of the source. The proof
//! gives the copies the free value of their source on that ground.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_equiv_word::model::aig::aig::Node as ANode;
use sc_equiv_word::model::aig::{Aig, Lit as ALit};
use sc_equiv_word::model::miter::{MiterSpec, build};
use sc_equiv_word::model::rules::Rules;
use sc_equiv_word::model::seq::ClockSpec;
use sc_kernel::{Env, Job, try_map_costed};
use sc_pass::{Check, Mismatch};
use sc_sat::gates::add_and;
use sc_sat::{BatSolver, Budget, Lit, SatKnobs, SatResult, SatSolver, Var};
use sc_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, StrId, Ty, ValueId, WModuleId, WordIr, refines,
};

use crate::codes::{SYN1701, SYN1702, SYN1703, SYN1705, SYN1712, SYN1713, SYN1724};
use crate::sroa::{Remap, SroaEvidence, WebEvidence};
use crate::word::WordSubject;

mod memory;
pub use memory::MemoryMapRefinement;

/// A hook of the tests of the check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RowHooks {
    /// The conflict budget of every call, in place of `sat.inproc_conflicts`.
    pub conflicts: Option<u64>,
    /// The replay of a model gives every input the value 0, so it confirms nothing.
    pub blind_replay: bool,
    /// The cost of a wave, in place of the default of 2^20 ops of copies.
    pub wave_cost: Option<u64>,
    /// The clauses of a call are not hashed (every gate of the model is a variable), so a unit
    /// that the hash decides by itself needs the search again.
    pub no_hash: bool,
    /// The sweep of the miter of a web is skipped, so every bit goes to its own call.
    pub no_sweep: bool,
}

/// The self-check of [`crate::Sroa`].
#[derive(Debug, Default)]
pub struct SroaRefinement {
    rest: Mutex<Vec<Diagnostic>>,
    undecided: AtomicU32,
    units: AtomicU32,
    solves: AtomicU32,
    peak_copy: AtomicU64,
    hooks: RowHooks,
}

impl SroaRefinement {
    /// A check with the hooks `hooks` (tests only).
    #[must_use]
    pub fn with_hooks(hooks: RowHooks) -> SroaRefinement {
        SroaRefinement {
            hooks,
            ..SroaRefinement::default()
        }
    }

    /// The note that the sweep of the miter of a web proved nothing (`SYN1724`).
    fn note_sweep(&self, module: &str, why: &str) {
        self.rest
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Diagnostic::new(
                SYN1724,
                format!("module {module}: the sweep of the miter proved nothing, every bit has a call of its own: {why}"),
            ));
    }

    /// The warnings of the last run (`SYN1702`).
    pub fn take_rest(&self) -> Vec<Diagnostic> {
        std::mem::take(
            &mut *self
                .rest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    /// The units of the last run that the budget did not decide (the metric
    /// `synth.sroa.row_check.undecided`).
    pub fn take_undecided(&self) -> u32 {
        self.undecided.swap(0, Ordering::SeqCst)
    }

    /// The bits of the last run that went to a call of their own: the sweep of the miter of
    /// their web did not prove them.
    pub fn take_solves(&self) -> u32 {
        self.solves.swap(0, Ordering::SeqCst)
    }

    /// The units of the last run that the solver was asked about.
    pub fn take_units(&self) -> u32 {
        self.units.swap(0, Ordering::SeqCst)
    }

    /// The most ops that the scratch modules of one wave held at once in the last run, the
    /// copies of the cones on both sides (the metric `synth.sroa.row_check.peak_copy`).
    pub fn take_peak_copy(&self) -> u64 {
        self.peak_copy.swap(0, Ordering::SeqCst)
    }
}

/// What replaced each value of a module that the pass replaced, over all its webs: a read of one
/// web may be the index or the enable of another.
struct Replaced<'a> {
    /// Before-id of a replaced value to its replacement (an id after the module was put in order).
    map: BTreeMap<u32, ValueId>,
    remap: &'a Remap,
}

impl<'a> Replaced<'a> {
    fn of(webs: &[&WebEvidence], remap: &'a Remap) -> Replaced<'a> {
        let map = webs
            .iter()
            .flat_map(|w| w.pairs.iter().map(|(o, n)| (o.raw(), *n)))
            .collect();
        Replaced { map, remap }
    }

    /// The value after the pass of the value `old` before it: its replacement with every chain
    /// followed (a replacement that was replaced itself), else the value in its new id.
    fn fin(&self, old: ValueId) -> ValueId {
        let mut v = self
            .map
            .get(&old.raw())
            .copied()
            .unwrap_or_else(|| self.remap.after(old));
        for _ in 0..=self.map.len() {
            match self.map.get(&self.remap.before(v).raw()) {
                Some(n) => v = *n,
                None => break,
            }
        }
        v
    }
}

/// The rows of the array registers of a module, by value.
#[derive(Default)]
struct Rows {
    /// Old output `Q` (raw value) to the raw id of its register, its rows and their width.
    old: BTreeMap<u32, (u32, u32, u32)>,
    /// New output `Q` (raw value) to the raw id of the old register, the row and the width.
    new: BTreeMap<u32, (u32, u32, u32)>,
    /// A read before the pass (raw value) to the number of the pair it is in, and the same for
    /// the value that replaced it: the two share one free value for an index past the end.
    gets_old: BTreeMap<u32, u32>,
    gets_new: BTreeMap<u32, u32>,
    /// The copy of an `undef` for one row (raw value after) to the `undef` (raw value before).
    copies: BTreeMap<u32, u32>,
    /// The output of the array register that `memory_map` made for a memory (raw value after) to
    /// the raw id of the memory, its rows and their width: the rows of the memory before.
    arr_after: BTreeMap<u32, (u32, u32, u32)>,
    /// The check of `memory_map`: the reads that the pass made to merge a write with its row
    /// (raw value after). Each is one free input `g<value>` and the array it reads is never
    /// made; every other read is copied like any other op.
    merge_gets: BTreeSet<u32>,
    /// The check of `memory_map`: the operands of the write ports (the address, enable, data
    /// and mask that are no constants) by their value before the pass. Each is one free input
    /// `x<value>` on the side before, whatever its cone.
    cut_before: BTreeSet<u32>,
    /// The same on the side after: the value that reads the operand (its id after the pass, or
    /// the one `freeze` of a free operand) to the value before the pass of the operand.
    cut_after: BTreeMap<u32, u32>,
}

impl Rows {
    fn of(before: &WordIr, after: &WordIr, ev: &SroaEvidence) -> Rows {
        let mut t = Rows::default();
        let mut pair = 0u32;
        for w in &ev.webs {
            for (old, new) in &w.pairs {
                if before.op_kind(before.value_op(*old)) == OpKind::ArrayGet {
                    t.gets_old.insert(old.raw(), pair);
                    t.gets_new.insert(new.raw(), pair);
                }
                pair += 1;
            }
            for (old, new) in &w.copies {
                t.copies.insert(new.raw(), old.raw());
            }
            for r in &w.regs {
                let q = before.op_results(r.old).start;
                let Ty::Array { len, elem } = before.value_ty(ValueId::new(q)) else {
                    continue;
                };
                t.old.insert(q, (r.old.raw(), len, elem));
                for (k, row) in r.rows.iter().enumerate() {
                    let q = after.op_results(*row).start;
                    t.new
                        .insert(q, (r.old.raw(), u32::try_from(k).unwrap_or(u32::MAX), elem));
                }
            }
        }
        t
    }
}

/// One side of a unit: the cone copied into a scratch module.
struct Side<'a> {
    src: &'a WordIr,
    rows: &'a Rows,
    after: bool,
    ir: WordIr,
    m: WModuleId,
    memo: BTreeMap<u32, ValueId>,
    inputs: BTreeMap<String, (ValueId, u32)>,
    outs: Vec<(String, ValueId)>,
    casts: BTreeMap<u32, ValueId>,
    module: &'a str,
    /// Where the ids of the module went (after side only).
    remap: &'a Remap,
    /// The number of values of the module before the pass.
    limit: u32,
    /// The reads that merge a write with its row (after side only), as scratch values.
    merges: Vec<Merge>,
    /// The row of an array value of the after side, as a scratch value, by (array, row).
    row_memo: BTreeMap<(u32, u32), ValueId>,
}

/// A read that merges a write with its row, as the after side copies it: one free input stands
/// for the value, `array` is the array operand of the read in the IR itself (no scratch copy of
/// an array is made) and `index` the scratch value of its index.
#[derive(Clone, Copy)]
struct Merge {
    free: ValueId,
    array: ValueId,
    index: ValueId,
}

impl<'a> Side<'a> {
    fn new(
        src: &'a WordIr,
        rows: &'a Rows,
        after: bool,
        module: &'a str,
        remap: &'a Remap,
        limit: u32,
    ) -> Result<Side<'a>, Diagnostic> {
        let mut ir = WordIr::new();
        let m = ir.add_module("t")?;
        Ok(Side {
            src,
            rows,
            after,
            ir,
            m,
            memo: BTreeMap::new(),
            inputs: BTreeMap::new(),
            outs: Vec::new(),
            casts: BTreeMap::new(),
            module,
            remap,
            limit,
            merges: Vec::new(),
            row_memo: BTreeMap::new(),
        })
    }

    fn refuse(&self, why: &str) -> Diagnostic {
        Diagnostic::new(SYN1712, format!("module {}: {why}", self.module))
    }

    fn add(&mut self, spec: OpSpec<'_>) -> Result<ValueId, Diagnostic> {
        let op = self.ir.add_op(self.m, spec, None, None)?;
        Ok(ValueId::new(self.ir.op_results(op).start))
    }

    fn input(&mut self, name: &str, width: u32) -> Result<ValueId, Diagnostic> {
        if let Some((v, _)) = self.inputs.get(name) {
            return Ok(*v);
        }
        let v = self.add(OpSpec::Input { name, width })?;
        self.inputs.insert(name.to_owned(), (v, width));
        Ok(v)
    }

    fn row_input(&mut self, reg: u32, k: u32, w: u32) -> Result<ValueId, Diagnostic> {
        self.input(&format!("r{reg}_{k}"), w)
    }

    /// The name of the free value of the source op that makes `v`: the id before the pass. The
    /// copy of an `undef` for one row is the `undef`: the rows read the write data of an inject
    /// under disjoint conditions (the row of the index), so one free value stands for all copies.
    fn source_key(&self, v: ValueId) -> String {
        let named = if !self.after {
            v.raw()
        } else if let Some(old) = self.rows.copies.get(&v.raw()) {
            *old
        } else {
            self.remap.before(v).raw()
        };
        format!("p{named}")
    }

    /// The name of the free value of the read that makes `v`: the number of its pair of reads.
    fn free_key(&self, v: ValueId) -> String {
        let pair = if self.after {
            self.rows.gets_new.get(&v.raw())
        } else {
            self.rows.gets_old.get(&v.raw())
        };
        match pair {
            Some(k) => format!("u{k}"),
            None => self.source_key(v),
        }
    }

    /// The scratch value of a source value that is not logic.
    fn leaf(&mut self, v: ValueId, op: OpId) -> Result<ValueId, Diagnostic> {
        let raw = v.raw();
        if self.after {
            if let Some((reg, k, w)) = self.rows.new.get(&raw).copied() {
                return self.row_input(reg, k, w);
            }
            if let Some((reg, n, w)) = self.rows.arr_after.get(&raw).copied() {
                let mut elems = Vec::with_capacity(n as usize);
                for k in 0..n {
                    elems.push(self.row_input(reg, k, w)?);
                }
                return self.add(OpSpec::ArrayCreate { args: &elems });
            }
        } else if let Some((reg, n, w)) = self.rows.old.get(&raw).copied() {
            let mut elems = Vec::with_capacity(n as usize);
            for k in 0..n {
                elems.push(self.row_input(reg, k, w)?);
            }
            return self.add(OpSpec::ArrayCreate { args: &elems });
        }
        if self.src.value_ty(v).is_array() {
            return Err(self.refuse(&format!(
                "{op} ({}) makes an array that is no register of the web",
                self.src.op_kind(op).name()
            )));
        }
        let w = self.src.value_width(v);
        // A source is named by its id before the pass, on both sides.
        let named = if self.after { self.remap.before(v) } else { v };
        if named.raw() >= self.limit {
            return Err(self.refuse(&format!(
                "{op} ({}) is a source that the pass made",
                self.src.op_kind(op).name()
            )));
        }
        self.input(&format!("v{}", named.raw()), w)
    }

    /// The scratch copy of the combinational op `op` with its operands copied.
    fn make(&mut self, op: OpId, a: &[ValueId]) -> Result<ValueId, Diagnostic> {
        let src = self.src;
        let res = ValueId::new(src.op_results(op).start);
        let kind = src.op_kind(op);
        let w = src.value_width(res);
        match kind {
            OpKind::Const => {
                let bits = src.const_bits(op);
                match src.value_ty(res) {
                    Ty::Array { elem, .. } => self.add(OpSpec::ConstArray { bits: &bits, elem }),
                    Ty::Int(_) => self.add(OpSpec::Const(&bits)),
                }
            }
            // A free value is one input that both sides read: the pass refines none.
            OpKind::Undef => {
                let key = self.source_key(res);
                self.input(&key, w)
            }
            OpKind::Freeze => self.add(OpSpec::Freeze { a: a[0] }),
            OpKind::Icmp => {
                let pred = src
                    .icmp_pred(op)
                    .ok_or_else(|| self.refuse(&format!("{op} has no predicate")))?;
                self.add(OpSpec::Icmp {
                    pred,
                    a: a[0],
                    b: a[1],
                })
            }
            OpKind::Extract => self.add(OpSpec::Extract {
                a: a[0],
                low: src.op_attr(op)[0],
                width: w,
            }),
            OpKind::Replicate => self.add(OpSpec::Replicate {
                a: a[0],
                count: src.op_attr(op)[0],
            }),
            OpKind::Zext | OpKind::Sext => self.add(OpSpec::Ext {
                kind,
                a: a[0],
                width: w,
            }),
            OpKind::Mux => self.add(OpSpec::Mux {
                sel: a[0],
                t: a[1],
                f: a[2],
            }),
            OpKind::OnehotMux => self.onehot(res, a[0], &a[1..], w),
            OpKind::Shiftx => self.shiftx(op, res, a[0], a[1], w),
            OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS => {
                self.division(kind, res, a, w)
            }
            OpKind::ArrayCreate => self.add(OpSpec::ArrayCreate { args: a }),
            OpKind::ArrayGet | OpKind::ReadPort => {
                if let Some(free) = self.merged_read(res, a)? {
                    return Ok(free);
                }
                let Ty::Array { len, .. } = src.value_ty(src.op_args(op)[0]) else {
                    return Err(self.refuse(&format!("{op} reads no array")));
                };
                let iw = src.value_width(src.op_args(op)[1]);
                let get = self.add(OpSpec::ArrayGet { a: a[0], i: a[1] })?;
                // An index of `iw` bits reaches `len` unless `len` is at least `2^iw`; a wider index
                // always can (the count has at most 32 bits), so it is wrapped as well: the model
                // gives each read a free value of its own past the end, and the two reads of the
                // pair must share one.
                if iw < 32 && u64::from(len) >= 1u64 << iw {
                    return Ok(get);
                }
                // An index past the end is a free value, the one input of the pair of reads.
                let key = self.free_key(res);
                let free = self.input(&key, w)?;
                let lim = Bits::from_u64(iw, u64::from(len))?;
                let lim = self.add(OpSpec::Const(&lim))?;
                let ok = self.add(OpSpec::Icmp {
                    pred: sc_word::Pred::Ult,
                    a: a[1],
                    b: lim,
                })?;
                self.add(OpSpec::Mux {
                    sel: ok,
                    t: get,
                    f: free,
                })
            }
            OpKind::ArrayInject => self.add(OpSpec::ArrayInject {
                a: a[0],
                i: a[1],
                v: a[2],
            }),
            OpKind::Bitcast => self.add(OpSpec::Bitcast {
                a: a[0],
                to: src.value_ty(res),
            }),
            kind => self.add(OpSpec::Nary { kind, args: a }),
        }
    }

    /// Whether `kind` is copied with its operands (else the value is a source).
    fn is_logic(kind: OpKind) -> bool {
        matches!(
            kind,
            OpKind::Const
                | OpKind::Undef
                | OpKind::Freeze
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
                | OpKind::Concat
                | OpKind::Replicate
                | OpKind::Zext
                | OpKind::Sext
                | OpKind::Shiftx
                | OpKind::Mux
                | OpKind::OnehotMux
                | OpKind::ArrayCreate
                | OpKind::ArrayGet
                | OpKind::ReadPort
                | OpKind::ArrayInject
                | OpKind::Bitcast
        )
    }

    /// `divu`/`divs`/`modu`/`mods` with a zero divisor taking one shared free input so both
    /// sides read the same value and the evaluator sees defined bits.
    fn division(
        &mut self,
        kind: OpKind,
        res: ValueId,
        a: &[ValueId],
        w: u32,
    ) -> Result<ValueId, Diagnostic> {
        let q = self.add(OpSpec::Nary { kind, args: a })?;
        let zero = Bits::zero(w);
        let zero = self.add(OpSpec::Const(&zero))?;
        let nz = self.add(OpSpec::Icmp {
            pred: sc_word::Pred::Ne,
            a: a[1],
            b: zero,
        })?;
        let key = self.source_key(res);
        let free = self.input(&key, w)?;
        self.add(OpSpec::Mux {
            sel: nz,
            t: q,
            f: free,
        })
    }

    /// `onehot_mux` as exclusive one-hot hits over one shared free input when `sel` is not
    /// one-hot, avoiding `Op::Free` on the dual-rail side and hashing identically on both sides.
    fn onehot(
        &mut self,
        res: ValueId,
        sel: ValueId,
        data: &[ValueId],
        width: u32,
    ) -> Result<ValueId, Diagnostic> {
        let count = data.len();
        let bit: Vec<ValueId> = (0..count)
            .map(|i| {
                self.add(OpSpec::Extract {
                    a: sel,
                    low: u32::try_from(i).unwrap_or(u32::MAX),
                    width: 1,
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let mut prefix = Vec::with_capacity(count);
        prefix.push(bit[0]);
        for i in 1..count {
            prefix.push(self.add(OpSpec::Nary {
                kind: OpKind::Or,
                args: &[prefix[i - 1], bit[i]],
            })?);
        }
        let mut suffix = vec![bit[count - 1]; count];
        for i in (0..count - 1).rev() {
            suffix[i] = self.add(OpSpec::Nary {
                kind: OpKind::Or,
                args: &[bit[i], suffix[i + 1]],
            })?;
        }
        let key = self.source_key(res);
        let mut acc = self.input(&key, width)?;
        for i in (0..count).rev() {
            let others = match (i.checked_sub(1), (i + 1 < count).then_some(i + 1)) {
                (Some(left), Some(right)) => Some(self.add(OpSpec::Nary {
                    kind: OpKind::Or,
                    args: &[prefix[left], suffix[right]],
                })?),
                (Some(left), None) => Some(prefix[left]),
                (None, Some(right)) => Some(suffix[right]),
                (None, None) => None,
            };
            let hit = match others {
                Some(other) => {
                    let none_else = self.add(OpSpec::Nary {
                        kind: OpKind::Not,
                        args: &[other],
                    })?;
                    self.add(OpSpec::Nary {
                        kind: OpKind::And,
                        args: &[bit[i], none_else],
                    })?
                }
                None => bit[i],
            };
            acc = self.add(OpSpec::Mux {
                sel: hit,
                t: data[i],
                f: acc,
            })?;
        }
        Ok(acc)
    }

    /// `shiftx` as a padded right shift with shared free inputs for the bits past `val` and for a
    /// start at or above its width.
    fn shiftx(
        &mut self,
        op: OpId,
        res: ValueId,
        val: ValueId,
        start: ValueId,
        n: u32,
    ) -> Result<ValueId, Diagnostic> {
        let src = self.src;
        let wa = src.value_width(src.op_args(op)[0]);
        let ws = src.value_width(src.op_args(op)[1]);
        let Some(pw) = wa.checked_add(n).filter(|&p| p <= sc_word::MAX_WIDTH) else {
            return Err(self.refuse(&format!("{op} (shiftx) is wider than MAX_WIDTH")));
        };
        let key = self.source_key(res);
        let pad = self.input(&format!("{key}_pad"), n)?;
        let padded = self.add(OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[pad, val],
        })?;
        let aw = (32 - wa.saturating_sub(1).leading_zeros()).max(1);
        let low_idx = if ws > aw {
            self.add(OpSpec::Extract {
                a: start,
                low: 0,
                width: aw,
            })?
        } else {
            start
        };
        let amt = self.add(OpSpec::Ext {
            kind: OpKind::Zext,
            a: low_idx,
            width: pw,
        })?;
        let shifted = self.add(OpSpec::Nary {
            kind: OpKind::ShrU,
            args: &[padded, amt],
        })?;
        let picked = self.add(OpSpec::Extract {
            a: shifted,
            low: 0,
            width: n,
        })?;
        if ws >= 32 || (1u64 << ws) > u64::from(wa) {
            let free = self.input(&key, n)?;
            let lim = Bits::from_u64(ws, u64::from(wa))?;
            let lim = self.add(OpSpec::Const(&lim))?;
            let past = self.add(OpSpec::Icmp {
                pred: sc_word::Pred::Uge,
                a: start,
                b: lim,
            })?;
            self.add(OpSpec::Mux {
                sel: past,
                t: free,
                f: picked,
            })
        } else {
            Ok(picked)
        }
    }

    /// The first operand of the op that makes `v` that is copied: 1 for a read that merges a
    /// write with its row (the array of the read is never copied), else 0.
    fn copied_from(&self, v: ValueId) -> usize {
        usize::from(self.after && self.rows.merge_gets.contains(&v.raw()))
    }

    /// The free input that stands for a read that merges a write with its row (`g<value>`,
    /// noted in `merges`); `None` for every other op. Reads of the side before are never merged.
    fn merged_read(&mut self, res: ValueId, a: &[ValueId]) -> Result<Option<ValueId>, Diagnostic> {
        if !self.after || !self.rows.merge_gets.contains(&res.raw()) {
            return Ok(None);
        }
        let w = self.src.value_width(res);
        let free = self.input(&format!("g{}", res.raw()), w)?;
        self.merges.push(Merge {
            free,
            array: a[0],
            index: a[1],
        });
        Ok(Some(free))
    }

    /// The name of the free input that stands for the operand of a write port that `v` is
    /// (`memory_map` check), the value of the operand before the pass.
    fn cut_of(&self, v: ValueId) -> Option<u32> {
        if self.after {
            self.rows.cut_after.get(&v.raw()).copied()
        } else {
            self.rows.cut_before.contains(&v.raw()).then(|| v.raw())
        }
    }

    /// The scratch value of `root`, the cone copied down to the sources.
    fn value(&mut self, root: ValueId) -> Result<ValueId, Diagnostic> {
        let mut stack = vec![root];
        while let Some(v) = stack.last().copied() {
            if self.memo.contains_key(&v.raw()) {
                stack.pop();
                continue;
            }
            if let Some(named) = self.cut_of(v) {
                let w = self.src.value_width(v);
                let free = self.input(&format!("x{named}"), w)?;
                self.memo.insert(v.raw(), free);
                stack.pop();
                continue;
            }
            let op = self.src.value_op(v);
            if !Self::is_logic(self.src.op_kind(op)) {
                let l = self.leaf(v, op)?;
                self.memo.insert(v.raw(), l);
                stack.pop();
                continue;
            }
            let args = self.src.op_args(op);
            // The operands that are copied: all, but the array of a read that merges a write with
            // its row (the check of `memory_map`: the array of the memory is never copied).
            let from = self.copied_from(v);
            let missing: Vec<ValueId> = args[from..]
                .iter()
                .copied()
                .filter(|a| !self.memo.contains_key(&a.raw()))
                .collect();
            if !missing.is_empty() {
                stack.extend(missing);
                continue;
            }
            let mapped: Vec<ValueId> = args
                .iter()
                .enumerate()
                .map(|(i, a)| if i < from { *a } else { self.memo[&a.raw()] })
                .collect();
            let made = self.make(op, &mapped)?;
            self.memo.insert(v.raw(), made);
            stack.pop();
        }
        Ok(self.memo[&root.raw()])
    }

    /// Element `k` of the array value `arr` of `n` elements of `w` bits, as a scratch value: its
    /// bits cut from the array read as an integer, so a row costs no read tree.
    fn row(&mut self, arr: ValueId, n: u32, w: u32, k: u32) -> Result<ValueId, Diagnostic> {
        let whole = if let Some(v) = self.casts.get(&arr.raw()) {
            *v
        } else {
            let ty = Ty::Int(n * w);
            let v = self.add(OpSpec::Bitcast { a: arr, to: ty })?;
            self.casts.insert(arr.raw(), v);
            v
        };
        self.add(OpSpec::Extract {
            a: whole,
            low: k * w,
            width: w,
        })
    }

    fn output(&mut self, name: &str, v: ValueId) -> Result<(), Diagnostic> {
        self.ir
            .add_op(self.m, OpSpec::Output { name, value: v }, None, None)?;
        self.outs.push((name.to_owned(), v));
        Ok(())
    }
}

/// One compared value: what it is, and its value on each side.
struct Unit {
    what: String,
    before: ValueId,
    after: ValueId,
}

/// What one web gave.
#[derive(Clone, Debug, Default)]
struct Verdict {
    units: u32,
    /// The bits that went to a call of their own (the sweep did not prove them).
    solves: u32,
    undecided: u32,
    first: Option<String>,
}

fn r5(web: &WebEvidence, what: &str) -> Diagnostic {
    Diagnostic::new(SYN1705, format!("module {}: {what}", web.name))
}

/// The element registers of a web: the shape, the name, the keep flag, the tag, the controls.
fn structure_regs(
    before: &WordIr,
    after: &WordIr,
    web: &WebEvidence,
    repl: &Replaced<'_>,
) -> Result<(), Diagnostic> {
    // The same value, or the one `freeze` of a free value that the element registers read
    // together.
    let same = |old: ValueId, new: ValueId| {
        let at = repl.fin(old);
        at == new
            || (before.op_kind(before.value_op(old)) == OpKind::Undef
                && after.op_kind(after.value_op(new)) == OpKind::Freeze
                && after.op_args(after.value_op(new)).first() == Some(&at))
    };
    for r in &web.regs {
        let old_args = before.op_args(r.old);
        let Some(shape) = before.reg_shape(r.old) else {
            return Err(r5(web, &format!("{} has no register shape", r.old)));
        };
        // The shape and the name come from the register before the pass, not from the pass.
        let Ty::Array { len: n, elem: w } =
            before.value_ty(ValueId::new(before.op_results(r.old).start))
        else {
            return Err(r5(web, &format!("{} is no register of array type", r.old)));
        };
        let old_name = before.str(StrId::new(before.op_attr(r.old)[1])).to_owned();
        if r.n != n || r.w != w || r.rows.len() != n as usize || r.name != old_name {
            return Err(r5(
                web,
                &format!(
                    "register {old_name:?} of {n} elements of {w} bits was split into {} registers",
                    r.rows.len()
                ),
            ));
        }
        for (k, row) in r.rows.iter().enumerate() {
            let want = sc_word::array_element_name(&old_name, n, w, u32::try_from(k).unwrap_or(n));
            let at = format!("element {k} of register {:?}", r.name);
            if !after.is_alive(*row) || after.op_kind(*row) != OpKind::Reg {
                return Err(r5(web, &format!("{at} is not a live register")));
            }
            let name = after.str(StrId::new(after.op_attr(*row)[1]));
            if Some(name) != want.as_deref() {
                return Err(r5(
                    web,
                    &format!("{at} is named {name:?}, the rule gives {want:?}"),
                ));
            }
            if after.op_keep(*row) != before.op_keep(r.old) {
                return Err(r5(
                    web,
                    &format!("{at} has another keep flag than the register"),
                ));
            }
            if after.op_dp_region(*row) != before.op_dp_region(r.old) {
                return Err(r5(
                    web,
                    &format!("{at} has another region tag than the register"),
                ));
            }
            if after.reg_shape(*row) != Some(shape) {
                return Err(r5(
                    web,
                    &format!("{at} has another enable or reset than the register"),
                ));
            }
            let args = after.op_args(*row);
            if !same(old_args[0], args[0]) {
                return Err(r5(
                    web,
                    &format!("{at} has another clock than the register"),
                ));
            }
            if shape.enable && !same(old_args[2], args[2]) {
                return Err(r5(
                    web,
                    &format!("{at} has another enable than the register"),
                ));
            }
            if shape.reset.is_some() {
                let i = 2 + usize::from(shape.enable);
                if !same(old_args[i], args[i]) {
                    return Err(r5(
                        web,
                        &format!("{at} has another reset signal than the register"),
                    ));
                }
            }
        }
    }
    Ok(())
}

/// The operand slots that read each value of a module after the pass: one pass over the ops of
/// the module, made once for each module that has copies of a free value.
struct Readers(BTreeMap<u32, Vec<(OpId, u32)>>);

impl Readers {
    fn of(ir: &WordIr, m: WModuleId) -> Readers {
        let mut map: BTreeMap<u32, Vec<(OpId, u32)>> = BTreeMap::new();
        for op in ir.ops_of(m) {
            for (slot, a) in ir.op_args(op).iter().enumerate() {
                map.entry(a.raw())
                    .or_default()
                    .push((op, u32::try_from(slot).unwrap_or(u32::MAX)));
            }
        }
        Readers(map)
    }
}

/// The row of the then-arm that the copy `copy` is read through: `(i, k)` of the select
/// `eq(i, k)` of the one multiplexer that it reaches, through bit moves and masked bitwise ops
/// only. `Err` names what else reads it.
fn row_of_copy(
    after: &WordIr,
    readers: &Readers,
    rows: &Rows,
    copy: ValueId,
) -> Result<(ValueId, u64), String> {
    let mut found: Vec<(ValueId, u64)> = Vec::new();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut stack = vec![copy];
    while let Some(x) = stack.pop() {
        if !seen.insert(x.raw()) {
            continue;
        }
        for (r, slot) in readers.0.get(&x.raw()).map_or(&[][..], Vec::as_slice) {
            match after.op_kind(*r) {
                OpKind::Mux if *slot == 1 => {
                    let args = after.op_args(*r);
                    if args[2] == x {
                        return Err(format!("it is both arms of the multiplexer {r}"));
                    }
                    let sel = after.value_op(args[0]);
                    let pair = (after.op_kind(sel) == OpKind::Icmp
                        && after.icmp_pred(sel) == Some(sc_word::Pred::Eq))
                    .then(|| after.op_args(sel))
                    .and_then(|a| {
                        let c = after.value_op(a[1]);
                        (after.op_kind(c) == OpKind::Const)
                            .then(|| sc_word::guards::const_u64(&after.const_bits(c)))
                            .flatten()
                            .map(|k| (a[0], k))
                    });
                    let Some(pair) = pair else {
                        return Err(format!(
                            "the select of the multiplexer {r} that it is the then-arm of is not `eq` of an index and a constant"
                        ));
                    };
                    if rows.copies.contains_key(&pair.0.raw()) {
                        return Err(format!("the index of the row of {r} is a copy itself"));
                    }
                    found.push(pair);
                }
                OpKind::Extract
                | OpKind::Concat
                | OpKind::And
                | OpKind::Or
                | OpKind::Xor
                | OpKind::Not => stack.extend(after.op_results(*r).map(ValueId::new)),
                kind => {
                    return Err(format!(
                        "it is read by {r} ({}), not only through the then-arm of the multiplexer of its row",
                        kind.name()
                    ));
                }
            }
        }
    }
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err("no multiplexer of a row reads it".to_owned()),
        _ => Err("it reaches the then-arms of several multiplexers".to_owned()),
    }
}

/// The copies of a free value that the pass made for rows are one choice only when the source
/// and every op that read it are gone and each copy is reached through the then-arm of the
/// multiplexer of its own row, whose select is `eq(i, k)` of one index `i` for all copies of a
/// source (disjoint conditions: one row is written). Exact, no search: the checker maps the
/// copies to the free value of their source on this ground (`SYN1713`).
fn structure_copies(
    before: &WordIr,
    after: &WordIr,
    web: &WebEvidence,
    repl: &Replaced<'_>,
    rows: &Rows,
    readers: &Readers,
) -> Result<(), Diagnostic> {
    let mut by_source: BTreeMap<u32, Vec<(ValueId, u64)>> = BTreeMap::new();
    for (old, new) in &web.copies {
        let bad = |why: &str| {
            Diagnostic::new(
                SYN1713,
                format!(
                    "module {}: the copy {new} of the free value {old} (made for a row): {why}",
                    web.name
                ),
            )
        };
        let source = before.value_op(*old);
        if after.is_alive(repl.remap.after_op(source)) {
            return Err(bad("its source is still live after the pass"));
        }
        if !after.is_alive(after.value_op(*new)) {
            continue;
        }
        let at = row_of_copy(after, readers, rows, *new).map_err(|why| bad(&why))?;
        let list = by_source.entry(old.raw()).or_default();
        if let Some((index, _)) = list.first()
            && *index != at.0
        {
            return Err(bad("another copy of the source is a row of another index"));
        }
        if list.iter().any(|(_, k)| *k == at.1) {
            return Err(bad("another copy of the source is for the same row"));
        }
        list.push(at);
    }
    Ok(())
}

/// The structure of the web: the parts that the pass carries. Gives, for each replaced value, whether
/// the structure shows it equal already (a read of an array register is a read over the element
/// registers in index order, at the same index; or the element itself for a constant index).
fn structure(
    before: &WordIr,
    after: &WordIr,
    web: &WebEvidence,
    repl: &Replaced<'_>,
    rows: &Rows,
    readers: Option<&Readers>,
) -> Result<Vec<bool>, Diagnostic> {
    structure_regs(before, after, web, repl)?;
    if let Some(readers) = readers {
        structure_copies(before, after, web, repl, rows, readers)?;
    }
    let mut proved = Vec::with_capacity(web.pairs.len());
    for (old, _) in &web.pairs {
        let new = &repl.fin(*old);
        let (oo, no) = (before.value_op(*old), after.value_op(*new));
        // A replacement that nothing reads was killed, and a killed op keeps the ids of its
        // operands from before the module was put in order: it owes nothing.
        if !after.is_alive(no) {
            proved.push(true);
            continue;
        }
        if before.op_kind(oo) == OpKind::ArrayGet && after.op_kind(no) == OpKind::ArrayGet {
            if before.op_anchor(oo) != after.op_anchor(no) {
                return Err(r5(
                    web,
                    &format!("the read {oo} was rebuilt as {no} with another anchor"),
                ));
            }
            if before.op_dp_region(oo) != after.op_dp_region(no) {
                return Err(r5(
                    web,
                    &format!("the read {oo} was rebuilt as {no} with another region tag"),
                ));
            }
        }
        proved.push(read_by_structure(
            before,
            after,
            web,
            repl,
            rows,
            (*old, *new),
        )?);
    }
    Ok(proved)
}

/// A read of the output of an array register is, after the pass, a read over the outputs of its
/// element registers in index order at the same index, or the output of the element register
/// for a constant index below the count. `Ok(true)` when it is, `Ok(false)` when the read is of
/// another array (the row check proves it), `SYN1705` when it is of a register and is not.
#[allow(
    clippy::many_single_char_names,
    reason = "n elements, k an index, q the outputs, r a register"
)]
fn read_by_structure(
    before: &WordIr,
    after: &WordIr,
    web: &WebEvidence,
    repl: &Replaced<'_>,
    rows: &Rows,
    (old, new): (ValueId, ValueId),
) -> Result<bool, Diagnostic> {
    let oo = before.value_op(old);
    if before.op_kind(oo) != OpKind::ArrayGet {
        return Ok(false);
    }
    let args = before.op_args(oo);
    let Some((reg, n, _)) = rows.old.get(&args[0].raw()).copied() else {
        return Ok(false);
    };
    let Some(r) = web.regs.iter().find(|r| r.old.raw() == reg) else {
        return Ok(false);
    };
    let q: Vec<ValueId> = r
        .rows
        .iter()
        .map(|row| ValueId::new(after.op_results(*row).start))
        .collect();
    let bad = |what: &str| {
        r5(
            web,
            &format!("the read {oo} of register {:?} {what}", r.name),
        )
    };
    let index = before.value_op(args[1]);
    if before.op_kind(index) == OpKind::Const {
        let c = before.const_bits(index);
        let w = c.words();
        let k = u64::from(w.first().copied().unwrap_or(0))
            | u64::from(w.get(1).copied().unwrap_or(0)) << 32;
        if w.iter().skip(2).all(|x| *x == 0) && k < u64::from(n) {
            return if usize::try_from(k).is_ok_and(|k| q[k] == new) {
                Ok(true)
            } else {
                Err(bad(&format!(
                    "at the constant index {k} is not the output of element {k}"
                )))
            };
        }
    }
    let no = after.value_op(new);
    let nargs = after.op_args(no);
    let create = (after.op_kind(no) == OpKind::ArrayGet)
        .then(|| after.value_op(nargs[0]))
        .filter(|c| after.op_kind(*c) == OpKind::ArrayCreate);
    let same_index = repl.fin(args[1]) == nargs.get(1).copied().unwrap_or(args[1]);
    match create {
        Some(c) if after.op_args(c) == q && same_index => Ok(true),
        _ => Err(bad(
            "was not rebuilt as a read over the outputs of its element registers in index order at the same index",
        )),
    }
}

/// The assignment of a model to the inputs of the units, by the names of the miter.
pub(crate) type Assign = BTreeMap<String, bool>;

/// The result of one SAT call.
pub(crate) enum Answer {
    Proved,
    Differs(Assign),
    Open,
}

/// The variables of the cone of the literals `roots` in `aig`, ascending (the variables of the
/// graph are numbered children first, so a gate comes after its fanins). The one walk of the
/// cones of the checks of `sroa`, `memory_map` and the golden side. `seen` is a dense array over
/// the variables of the graph (the miter of one web or one op), made and dropped here.
pub(crate) fn cone_of(aig: &Aig, roots: impl IntoIterator<Item = ALit>) -> Vec<u32> {
    cone_with(aig, roots, &mut vec![false; aig.num_vars() as usize + 1])
}

/// [`cone_of`] with the dense array `seen` of the caller (all false on entry and on exit), for
/// the many small cones of one graph.
fn cone_with(aig: &Aig, roots: impl IntoIterator<Item = ALit>, seen: &mut [bool]) -> Vec<u32> {
    let mut need: Vec<u32> = roots.into_iter().map(ALit::var).collect();
    let mut cone: Vec<u32> = Vec::new();
    while let Some(v) = need.pop() {
        if v == 0 || std::mem::replace(&mut seen[v as usize], true) {
            continue;
        }
        cone.push(v);
        if let Some(ANode::And(x, y)) = aig.node(v) {
            need.push(x.var());
            need.push(y.var());
        }
    }
    for v in &cone {
        seen[*v as usize] = false;
    }
    cone.sort_unstable();
    cone
}

/// The bads of one unit and the constraints it assumes (a constraint holds when its bad is 0).
pub(crate) struct Group<'a> {
    pub bads: &'a [ALit],
    pub assume: &'a [ALit],
}

/// Decides the groups with one solver: the cone of all their bads and constraints is encoded
/// once (the clauses hash the gates), and each bad is one call under the assumption of the bad
/// and of the constraints of its group, with its own conflict budget. The budget is for the
/// proof of one bit: one call for the OR of all bits (a read of a whole array has thousands)
/// would need the work of all of them. The answer of each group is `None` for a group with no
/// bad; a model of one bit is the answer of the group.
pub(crate) fn solve_groups(
    aig: &Aig,
    names: &BTreeMap<u32, String>,
    groups: &[Group<'_>],
    budget: Budget,
    job: &Job,
    hash: bool,
) -> Result<Vec<Option<Answer>>, Diagnostic> {
    let cone = cone_of(
        aig,
        groups
            .iter()
            .flat_map(|g| g.bads.iter().chain(g.assume).copied()),
    );
    let mut s = BatSolver::new();
    let truth = Lit::pos(s.new_var());
    s.add_clause(&[truth]);
    // The literal of the gate at the position `k` of the cone, found by position.
    let mut lits: Vec<Lit> = Vec::with_capacity(cone.len());
    let lit_of = |lits: &[Lit], l: ALit| -> Lit {
        let base = if l.var() == 0 {
            !truth
        } else {
            lits[cone.binary_search(&l.var()).unwrap_or(0)]
        };
        if l.is_negated() { !base } else { base }
    };
    // The graph of the model holds every gate that was asked for (no hashing, no folding), so the
    // two sides of a miter hold two copies of every shared tree. The clauses hash the gates: a
    // gate on the same two literals is one variable, so equal trees over equal inputs are one
    // and the solver proves only what differs.
    let mut gates: BTreeMap<(Lit, Lit), Lit> = BTreeMap::new();
    for v in &cone {
        let Some(ANode::And(a, b)) = aig.node(*v) else {
            lits.push(Lit::pos(s.new_var()));
            continue;
        };
        let (la, lb) = (lit_of(&lits, a), lit_of(&lits, b));
        let (lo, hi) = if la <= lb { (la, lb) } else { (lb, la) };
        let folded = if !hash {
            None
        } else if lo == hi {
            Some(lo)
        } else if lo == !hi || lo == !truth || hi == !truth {
            Some(!truth)
        } else if lo == truth {
            Some(hi)
        } else if hi == truth {
            Some(lo)
        } else {
            gates.get(&(lo, hi)).copied()
        };
        let x = if let Some(x) = folded {
            x
        } else {
            let x = Lit::pos(s.new_var());
            add_and(&mut s, x, la, lb);
            if hash {
                gates.insert((lo, hi), x);
            }
            x
        };
        lits.push(x);
    }
    drop(gates);
    // The search of a bit decides only on the variables of its own cone (the cones of a query,
    // Mishchenko et al., ICCAD 2006): the rest of the clauses constrain it and are propagated,
    // and without the restriction the calls of the later bits get harder with every proof.
    let mut seen = vec![false; aig.num_vars() as usize + 1];
    let mut out = Vec::with_capacity(groups.len());
    for g in groups {
        if g.bads.is_empty() {
            out.push(None);
            continue;
        }
        let held: Vec<Lit> = g.assume.iter().map(|l| !lit_of(&lits, *l)).collect();
        let mut answer = Answer::Proved;
        for bad_lit in g.bads {
            let bad = lit_of(&lits, *bad_lit);
            if bad == !truth {
                continue;
            }
            let mut assumptions = vec![bad];
            assumptions.extend(held.iter().copied());
            let roots = [*bad_lit].into_iter().chain(g.assume.iter().copied());
            let mut vars: Vec<Var> = vec![truth.var()];
            vars.extend(
                cone_with(aig, roots, &mut seen)
                    .iter()
                    .filter_map(|v| cone.binary_search(v).ok())
                    .map(|k| lits[k].var()),
            );
            s.restrict_decisions(&vars);
            match s.solve(&assumptions, budget, job)? {
                SatResult::Unsat(_) => {}
                SatResult::Exhausted => answer = Answer::Open,
                SatResult::Sat(model) => {
                    let mut a = Assign::new();
                    for (v, l) in cone.iter().zip(&lits) {
                        if let Some(n) = names.get(v) {
                            a.insert(n.clone(), model.lit_value(*l));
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

/// Each of `bads` asked whether it can be 1 (the group of one unit, no constraint): see
/// [`solve_groups`].
pub(crate) fn solve_bad(
    aig: &Aig,
    names: &BTreeMap<u32, String>,
    bads: &[ALit],
    budget: Budget,
    job: &Job,
    hash: bool,
) -> Result<Answer, Diagnostic> {
    let group = Group { bads, assume: &[] };
    let answer = solve_groups(aig, names, &[group], budget, job, hash)?;
    Ok(answer
        .into_iter()
        .next()
        .flatten()
        .unwrap_or(Answer::Proved))
}

/// The bits of input `name` of `width` bits under `assign`.
fn input_bits(name: &str, width: u32, assign: &Assign, blind: bool) -> Result<Bits, Diagnostic> {
    let mut words = vec![0u32; (width as usize).div_ceil(32)];
    if !blind {
        for i in 0..width {
            let key = if width == 1 {
                name.to_owned()
            } else {
                format!("{name}[{i}]")
            };
            if assign.get(&key).copied().unwrap_or(false) {
                words[(i / 32) as usize] |= 1 << (i % 32);
            }
        }
    }
    Bits::from_words(width, &words)
}

/// Whether the unit `out` of the two scratch modules differs on `assign`, by the evaluator.
fn confirmed(
    b: &Side<'_>,
    a: &Side<'_>,
    out: &str,
    assign: &Assign,
    blind: bool,
) -> Result<bool, Diagnostic> {
    let free = |s: &Side<'_>| -> Result<Vec<(ValueId, Bits)>, Diagnostic> {
        let mut v = Vec::new();
        for (name, (id, w)) in &s.inputs {
            v.push((*id, input_bits(name, *w, assign, blind)?));
        }
        Ok(v)
    };
    let value_of = |s: &Side<'_>| -> Result<sc_word::Val, Diagnostic> {
        let ev = Evaluator::new(&s.ir, s.m)?;
        let vals = ev.eval(&free(s)?)?;
        let driver = s
            .outs
            .iter()
            .find(|(n, _)| n == out)
            .map(|(_, v)| *v)
            .ok_or_else(|| s.refuse(&format!("no output {out}")))?;
        vals.into_iter()
            .find(|(v, _)| *v == driver)
            .map(|(_, v)| v)
            .ok_or_else(|| s.refuse(&format!("no value for output {out}")))
    };
    let (vb, va) = (value_of(b)?, value_of(a)?);
    Ok(!refines(&vb, &va))
}

/// The inputs of a counterexample, for a message.
pub(crate) fn show(assign: &Assign) -> String {
    let mut parts: Vec<String> = assign
        .iter()
        .take(8)
        .map(|(k, v)| format!("{k}={}", u8::from(*v)))
        .collect();
    if assign.len() > 8 {
        parts.push(format!("... {} more", assign.len() - 8));
    }
    parts.join(" ")
}

/// What one unit compares.
#[derive(Clone, Copy, Debug)]
enum Spec {
    /// The data (`at` 1) or the reset value of row `k` of register `reg` of the web.
    Part { reg: usize, at: usize, k: u32 },
    /// The replaced value of pair `i`.
    Pair(usize),
}

/// The units of a web, in a fixed order: the rows of each register (data, then reset value), then the
/// replaced values that the structure did not show equal and that something reads.
fn unit_specs(
    before: &WordIr,
    after: &WordIr,
    web: &WebEvidence,
    proved: &[bool],
    repl: &Replaced<'_>,
) -> Vec<Spec> {
    let mut specs = Vec::new();
    for (ri, r) in web.regs.iter().enumerate() {
        let mut parts: Vec<usize> = vec![1];
        if before.reg_shape(r.old).is_some_and(|s| s.reset.is_some()) {
            let en = before.reg_shape(r.old).is_some_and(|s| s.enable);
            parts.push(2 + usize::from(en) + 1);
        }
        for at in parts {
            for k in 0..r.n {
                specs.push(Spec::Part { reg: ri, at, k });
            }
        }
    }
    for (i, (old, _)) in web.pairs.iter().enumerate() {
        // A replacement that nothing reads (the read was only inside rows) owes nothing.
        if !proved[i] && after.is_alive(after.value_op(repl.fin(*old))) {
            specs.push(Spec::Pair(i));
        }
    }
    specs
}

/// The values of the cone of `roots` in `ir`, down to the sources: what the copy of the cone
/// into a scratch module holds (a source is one input).
fn cone_values(ir: &WordIr, roots: &[ValueId]) -> u64 {
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut stack: Vec<ValueId> = roots.to_vec();
    while let Some(v) = stack.pop() {
        if !seen.insert(v.raw()) {
            continue;
        }
        let op = ir.value_op(v);
        if Side::is_logic(ir.op_kind(op)) {
            stack.extend(ir.op_args(op));
        }
    }
    seen.len() as u64
}

/// The most scratch ops that a unit adds beside the copy of its cone: the row cut, the output
/// and the free value of a read past the end, on both sides.
const UNIT_OPS: u64 = 8;

/// The cost of a web for the waves, the ops that the copy of its cones holds in the two scratch
/// modules: the values of the cones of all its units on both sides (a node that several units
/// read counts once, as it is copied once, but a cone that another web reads counts for each web
/// that copies it), the ops of each unit beside them, and the bits of the registers (the free
/// rows of an array register). It is an upper bound of the ops that `build_web` makes, so a wave
/// holds at most its limit of them, or is one web.
fn web_cost(
    before: &WordIr,
    after: &WordIr,
    web: &WebEvidence,
    specs: &[Spec],
    repl: &Replaced<'_>,
) -> u64 {
    let (mut on_before, mut on_after): (Vec<ValueId>, Vec<ValueId>) = (Vec::new(), Vec::new());
    for spec in specs {
        match *spec {
            Spec::Part { reg, at, k } => {
                let r = &web.regs[reg];
                on_before.push(before.op_args(r.old)[at]);
                on_after.push(after.op_args(r.rows[k as usize])[at]);
            }
            Spec::Pair(i) => {
                let old = web.pairs[i].0;
                on_before.push(old);
                on_after.push(repl.fin(old));
            }
        }
    }
    let bits: u64 = web
        .regs
        .iter()
        .map(|r| u64::from(r.n) * u64::from(r.w))
        .sum();
    cone_values(before, &on_before)
        + cone_values(after, &on_after)
        + UNIT_OPS * specs.len() as u64
        + bits
        + 1
}

/// The cost of the webs that one wave holds at once: the miters of a wave are alive together, so
/// the peak memory of the check is that of one wave (a web larger than this is a wave of its
/// own). A fixed number, so that the waves, and with them the first error, do not depend on the
/// thread count.
const WAVE_COST: u64 = 1 << 20;

/// The webs cut into waves in web order, each at most `limit` or one web.
fn waves(costs: &[u64], limit: u64) -> Vec<std::ops::Range<usize>> {
    let mut out = Vec::new();
    let (mut start, mut cost) = (0usize, 0u64);
    for (i, c) in costs.iter().copied().enumerate() {
        if i > start && cost + c > limit {
            out.push(start..i);
            (start, cost) = (i, 0);
        }
        cost += c;
    }
    if start < costs.len() {
        out.push(start..costs.len());
    }
    out
}

/// The cones of all units of one web, copied once into the two scratch modules, and their miter.
struct Built<'a> {
    b: Side<'a>,
    a: Side<'a>,
    units: Vec<Unit>,
    aig: Aig,
    names: BTreeMap<u32, String>,
    /// The bads of each unit, by unit.
    bads: Vec<Vec<ALit>>,
    /// The cost of each unit: the bits of its cone (a row, or a read of the whole array).
    cost: Vec<u64>,
    /// The bits of each unit that the sweep of the miter proved (a bad that merged with the
    /// constant 0); the same shape as `bads`.
    proved: Vec<Vec<bool>>,
}

/// What the sweep of the miter of a web gave.
struct Swept {
    /// The bits of each unit that merged with the constant 0.
    proved: Vec<Vec<bool>>,
    /// Why the sweep proved nothing (`SYN1724`), when it did not run to the end.
    failed: Option<String>,
}

/// Copies the cones of `specs` into two scratch modules, one pair for the whole web, so each node
/// of a cone is copied once however many units read it, and builds their miter.
fn build_web<'a>(
    before: &'a WordIr,
    after: &'a WordIr,
    rows: &'a Rows,
    web: &'a WebEvidence,
    specs: &[Spec],
    repl: &'a Replaced<'a>,
) -> Result<Option<Built<'a>>, Diagnostic> {
    if specs.is_empty() {
        return Ok(None);
    }
    let remap = repl.remap;
    let limit = before.value_count();
    let mut b = Side::new(before, rows, false, &web.name, remap, limit)?;
    let mut a = Side::new(after, rows, true, &web.name, remap, limit)?;
    let mut units: Vec<Unit> = Vec::with_capacity(specs.len());
    let mut cost: Vec<u64> = Vec::with_capacity(specs.len());
    let bits: u64 = web
        .regs
        .iter()
        .map(|r| u64::from(r.n) * u64::from(r.w))
        .sum();
    for spec in specs {
        match *spec {
            Spec::Part { reg, at, k } => {
                let r = &web.regs[reg];
                let what = if at == 1 { "data" } else { "reset value" };
                let arr = b.value(before.op_args(r.old)[at])?;
                let bv = b.row(arr, r.n, r.w, k)?;
                let row = r.rows[k as usize];
                let av = a.value(after.op_args(row)[at])?;
                cost.push(u64::from(r.w) + 1);
                units.push(Unit {
                    what: format!("{what} of element {k} of register {:?}", r.name),
                    before: bv,
                    after: av,
                });
            }
            Spec::Pair(i) => {
                let old = web.pairs[i].0;
                let new = repl.fin(old);
                let bv = b.value(old)?;
                let av = a.value(new)?;
                cost.push(bits + 1);
                units.push(Unit {
                    what: format!("the replaced value {old}"),
                    before: bv,
                    after: av,
                });
            }
        }
    }
    miter_units(b, a, units, cost).map(Some)
}

/// SAT-sweeps `bads` in `aig` and returns for each group a vector telling which bads proved equal
/// to constant `0`, plus an optional non-fatal failure reason if sweeping could not run.
pub(crate) fn sweep_bads(
    aig: &Aig,
    bads: &[&[ALit]],
    conflicts: u64,
    job: &Job,
) -> Result<(Vec<Vec<bool>>, Option<String>), Diagnostic> {
    let none =
        |failed: Option<String>| (bads.iter().map(|u| vec![false; u.len()]).collect(), failed);
    let flat: Vec<ALit> = bads.iter().flat_map(|u| u.iter().copied()).collect();
    if flat.is_empty() {
        return Ok(none(None));
    }
    let cone = cone_of(aig, flat.iter().copied());
    let is_and = |v: u32| matches!(aig.node(v), Some(ANode::And(..)));
    let Ok(n_inputs) = u32::try_from(cone.iter().filter(|v| !is_and(**v)).count()) else {
        return Ok(none(Some("too many inputs".to_owned())));
    };
    // The new variable of the gate at each position of the cone: inputs first, then the gates.
    let (mut next_in, mut next_and) = (1u32, n_inputs.saturating_add(1));
    let var_at: Vec<u32> = cone
        .iter()
        .map(|v| {
            let slot = if is_and(*v) {
                &mut next_and
            } else {
                &mut next_in
            };
            *slot += 1;
            *slot - 1
        })
        .collect();
    let lit = |l: ALit| -> u32 {
        if l.var() == 0 {
            l.raw() & 1
        } else {
            let at = cone.binary_search(&l.var()).unwrap_or(0);
            2 * var_at[at] + u32::from(l.is_negated())
        }
    };
    let ands: Vec<(u32, u32)> = cone
        .iter()
        .filter_map(|v| match aig.node(*v) {
            Some(ANode::And(x, y)) => Some((lit(x), lit(y))),
            _ => None,
        })
        .collect();
    let outputs: Vec<u32> = flat.iter().map(|l| lit(*l)).collect();
    drop((var_at, cone));
    let zero = match sc_logic::recipe::sweep_zero_outputs(n_inputs, &ands, &outputs, conflicts, job)
    {
        Ok(z) if z.len() == flat.len() => z,
        Ok(_) => return Ok(none(Some("the sweep lost an output".to_owned()))),
        Err(sc_logic::recipe::ZeroError::Job(d)) => return Err(d),
        Err(sc_logic::recipe::ZeroError::Failed(m)) => return Ok(none(Some(m))),
    };
    let mut at = 0;
    let proved = bads
        .iter()
        .map(|u| {
            let r = zero[at..at + u.len()].to_vec();
            at += u.len();
            r
        })
        .collect();
    Ok((proved, None))
}

/// The sweep of the miter of a web: the bits of its units that a SAT sweep of the whole miter
/// proves equal (their bad merged with the constant 0), in the shape of `bads`. One sweep for
/// the web: the values that the two sides compute alike merge from the inputs up, so a bit
/// behind a long chain of writes is proved by the merges below it, and only the bits that stay
/// get a call of their own. What is trusted: the hashing of the job (`abc_read_order`,
/// `open_job`), the sweep (`fraig_in`: a merge is a structural match of the new network or a SAT
/// call that answered unsatisfiable, a call the budget leaves open merges nothing) and the
/// readback of the answer (`aig_of`); a bit is proved only when its bad came back as the constant
/// 0, and the order of the outputs is the order of `bads`.
///
/// Serial inside one web, by design: the sweep has one solver and one generator, so the answer
/// does not depend on the thread count (the parallel sweep is the same only when no call stays
/// open). The webs of a wave sweep in parallel. The budget of a call is `conflicts`; the sweep
/// takes at least 1, since its parameter is the `nBTLimit` of ABC, where 0 is no limit, and the
/// merges that the hashing makes need no conflict.
///
/// Memory: the miter graph and the cone of the bads (dense arrays over the cone, dropped before
/// the sweep), the gate list handed to the sweep (8 bytes a gate) and the session of the sweep
/// (its network, the rows of the simulation and the solver, a few hundred bytes a gate). At most
/// min(threads, webs of the wave) sweeps are alive at once, each of the size of the cone of the
/// largest miter of the wave, on top of the copies of the wave (`WAVE_COST` ops, `peak_copy`).
///
/// A failure that is not the job (a network that does not fit, a simulation graph that is too
/// large) proves nothing: every bit goes to its own call and `failed` says why.
fn sweep_web(built: &Built<'_>, conflicts: u64, job: &Job) -> Result<Swept, Diagnostic> {
    let groups: Vec<&[ALit]> = built.bads.iter().map(Vec::as_slice).collect();
    let (proved, failed) = sweep_bads(&built.aig, &groups, conflicts, job)?;
    Ok(Swept { proved, failed })
}

/// Gives both scratch modules their outputs and one set of inputs, maps them and builds the miter
/// of the units.
fn miter_units<'a>(
    mut b: Side<'a>,
    mut a: Side<'a>,
    units: Vec<Unit>,
    cost: Vec<u64>,
) -> Result<Built<'a>, Diagnostic> {
    for (i, u) in units.iter().enumerate() {
        b.output(&format!("o{i}"), u.before)?;
        a.output(&format!("o{i}"), u.after)?;
    }
    // One set of inputs on both sides, whichever side reads each.
    for (name, (_, w)) in b.inputs.clone() {
        a.input(&name, w)?;
    }
    for (name, (_, w)) in a.inputs.clone() {
        b.input(&name, w)?;
    }
    let map = |s: &Side<'_>| {
        sc_equiv_word::to_model(&s.ir, "t").map_err(|ds| {
            s.refuse(&format!(
                "the model of a cone is refused: {}",
                ds[0].message
            ))
        })
    };
    let (gold, imp) = (map(&b)?, map(&a)?);
    let spec = MiterSpec {
        clock: ClockSpec::None,
        resets: Vec::new(),
        reset_steps: 0,
        start_pairs: Vec::new(),
        constants: Vec::new(),
        ignored_outputs: Vec::new(),
    };
    let miter = build(gold.model(), imp.model(), &spec, &Rules::exact()).map_err(|ds| {
        b.refuse(&format!(
            "the miter of the cones is refused: {}",
            ds[0].message
        ))
    })?;
    let aig = miter.model;
    let names: BTreeMap<u32, String> = aig.inputs().map(|(n, v)| (v, n.to_owned())).collect();
    let mut per_port: BTreeMap<&str, Vec<ALit>> = BTreeMap::new();
    for (o, (_, lit)) in miter.outputs.iter().zip(aig.bads()) {
        per_port.entry(o.port.as_str()).or_default().push(*lit);
    }
    let bads: Vec<Vec<ALit>> = (0..units.len())
        .map(|i| {
            per_port
                .get(format!("o{i}").as_str())
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    let proved = bads.iter().map(|u| vec![false; u.len()]).collect();
    Ok(Built {
        b,
        a,
        units,
        aig,
        names,
        bads,
        cost,
        proved,
    })
}

/// Decides unit `i` of a built web: the bits that the sweep did not prove are the calls of one
/// solver over their cone (`solve_groups`).
fn check_unit(
    built: &Built<'_>,
    web_name: &str,
    i: usize,
    ctx: (Budget, &Job, RowHooks),
) -> Result<Verdict, Diagnostic> {
    let (budget, job, hooks) = ctx;
    let bads = &built.bads[i];
    if bads.is_empty() {
        return Ok(Verdict::default());
    }
    // The bits that the sweep proved need no call; the others have one each.
    let rest: Vec<ALit> = bads
        .iter()
        .zip(&built.proved[i])
        .filter(|(_, p)| !**p)
        .map(|(l, _)| *l)
        .collect();
    let answer = solve_bad(&built.aig, &built.names, &rest, budget, job, !hooks.no_hash)?;
    let mut verdict = unit_verdict(built, web_name, i, answer, hooks)?;
    verdict.solves = u32::try_from(rest.len()).unwrap_or(u32::MAX);
    Ok(verdict)
}

/// The verdict of unit `i` of a built web on the answer of its SAT call.
fn unit_verdict(
    built: &Built<'_>,
    web_name: &str,
    i: usize,
    answer: Answer,
    hooks: RowHooks,
) -> Result<Verdict, Diagnostic> {
    let u = &built.units[i];
    let mut verdict = Verdict {
        units: 1,
        ..Verdict::default()
    };
    match answer {
        Answer::Proved => {}
        Answer::Open => {
            verdict.undecided = 1;
            verdict.first = Some(format!("{} {}", web_name, u.what));
        }
        Answer::Differs(assign) => {
            let port = format!("o{i}");
            let evaluator_agrees =
                confirmed(&built.b, &built.a, &port, &assign, hooks.blind_replay)?;
            let (code, text) = if evaluator_agrees {
                (
                    SYN1701,
                    "differs from its value before the pass (the evaluator confirms it)",
                )
            } else {
                (
                    SYN1703,
                    "differs by the equivalence checker but not by the evaluator",
                )
            };
            return Err(Diagnostic::new(
                code,
                format!(
                    "module {}: {} {text} for the inputs {}",
                    web_name,
                    u.what,
                    show(&assign)
                ),
            ));
        }
    }
    Ok(verdict)
}

/// The readers of the modules that have copies of a free value, one pass over each.
fn copy_readers(
    after: &WordIr,
    by_module: &BTreeMap<u32, Vec<&WebEvidence>>,
) -> Result<BTreeMap<u32, Readers>, Diagnostic> {
    let with_copies: Vec<WModuleId> = by_module
        .iter()
        .filter(|(_, ws)| ws.iter().any(|w| !w.copies.is_empty()))
        .map(|(m, _)| WModuleId::new(*m))
        .collect();
    let made = try_map_costed(
        &with_copies,
        |m| after.ops_of(*m).len() as u64,
        |_, m| Ok(Readers::of(after, *m)),
    )?;
    Ok(with_copies.iter().map(|m| m.raw()).zip(made).collect())
}

impl SroaRefinement {
    /// Counts the units and keeps the warning for the ones that the budget did not decide.
    fn report(&self, verdicts: Vec<Verdict>) {
        let (mut open, mut units, mut solves) = (0u32, 0u32, 0u32);
        let mut first: Option<String> = None;
        for v in verdicts {
            units += v.units;
            solves += v.solves;
            open += v.undecided;
            if first.is_none() {
                first = v.first;
            }
        }
        self.units.fetch_add(units, Ordering::SeqCst);
        self.solves.fetch_add(solves, Ordering::SeqCst);
        if open > 0 {
            self.undecided.fetch_add(open, Ordering::SeqCst);
            self.rest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(Diagnostic::new(
                    SYN1702,
                    format!(
                        "{open} units of the row check were not decided within `sat.inproc_conflicts`, the first {}",
                        first.unwrap_or_default()
                    ),
                ));
        }
    }
}

/// What the waves of the check of `sroa` read.
struct Run<'a> {
    before: &'a WordIr,
    after: &'a WordIr,
    rows: &'a Rows,
    webs: &'a [WebEvidence],
    specs: &'a [Vec<Spec>],
    costs: &'a [u64],
    repls: &'a BTreeMap<u32, Replaced<'a>>,
    budget: Budget,
    hooks: RowHooks,
    env: &'a Env,
}

impl Run<'_> {
    /// The verdicts of the units of the webs `wave`: the cones of each web are copied, mitered
    /// and swept once (in parallel across the webs of the wave), then every unit of the wave is
    /// one task on the miter of its web.
    fn wave(
        &self,
        wave: std::ops::Range<usize>,
        owner: &SroaRefinement,
    ) -> Result<Vec<Verdict>, Diagnostic> {
        let ids: Vec<usize> = wave.clone().collect();
        let repl_of = |w: &WebEvidence| &self.repls[&w.module.raw()];
        let ph = self.env.live.phase("build_web");
        let built = try_map_costed(
            &ids,
            |wi| self.costs[*wi],
            |_, wi| {
                let w = &self.webs[*wi];
                build_web(
                    self.before,
                    self.after,
                    self.rows,
                    w,
                    &self.specs[*wi],
                    repl_of(w),
                )
            },
        )?;
        let copied: u64 = built
            .iter()
            .flatten()
            .map(|b| u64::from(b.b.ir.op_count()) + u64::from(b.a.ir.op_count()))
            .sum();
        owner.peak_copy.fetch_max(copied, Ordering::SeqCst);
        drop(ph);
        let mut built = built;
        if !self.hooks.no_sweep {
            let _ph = self.env.live.phase("sweep");
            let conflicts = self.budget.conflicts.unwrap_or(u64::MAX);
            let swept = try_map_costed(
                &ids,
                |wi| self.costs[*wi],
                |j, _| {
                    built[j]
                        .as_ref()
                        .map(|b| sweep_web(b, conflicts, &self.env.job))
                        .transpose()
                },
            )?;
            for (b, sw) in built.iter_mut().zip(swept) {
                if let (Some(b), Some(sw)) = (b, sw) {
                    b.proved = sw.proved;
                    if let Some(why) = sw.failed {
                        owner.note_sweep(b.b.module, &why);
                    }
                }
            }
        }
        let tasks: Vec<(usize, usize)> = built
            .iter()
            .enumerate()
            .flat_map(|(j, b)| (0..b.as_ref().map_or(0, |b| b.units.len())).map(move |i| (j, i)))
            .collect();
        let _ph = self.env.live.phase("units");
        try_map_costed(
            &tasks,
            |(j, i)| built[*j].as_ref().map_or(1, |b| b.cost[*i]),
            |_, (j, i)| {
                let Some(b) = &built[*j] else {
                    return Ok(Verdict::default());
                };
                let name = &self.webs[wave.start + *j].name;
                let ctx = (self.budget, &self.env.job, self.hooks);
                check_unit(b, name, *i, ctx)
            },
        )
    }
}

impl Check<WordSubject> for SroaRefinement {
    type Evidence = SroaEvidence;

    fn check(
        &self,
        before: &WordSubject,
        after: &WordSubject,
        evidence: &SroaEvidence,
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let sat = SatKnobs::from_values(&env.knobs)?;
        let budget = Budget::conflicts(
            self.hooks
                .conflicts
                .unwrap_or_else(|| u64::try_from(sat.inproc_conflicts).unwrap_or(1)),
        );
        let rows = Rows::of(&before.ir, &after.ir, evidence);
        let hooks = self.hooks;
        let none = Remap::default();
        let webs = &evidence.webs;
        let mut by_module: BTreeMap<u32, Vec<&WebEvidence>> = BTreeMap::new();
        for w in webs {
            by_module.entry(w.module.raw()).or_default().push(w);
        }
        let repls: BTreeMap<u32, Replaced<'_>> = by_module
            .iter()
            .map(|(m, ws)| {
                (
                    *m,
                    Replaced::of(ws, evidence.remaps.get(m).unwrap_or(&none)),
                )
            })
            .collect();
        let repl_of = |w: &WebEvidence| &repls[&w.module.raw()];
        let ph = env.live.phase("structure");
        let readers = copy_readers(&after.ir, &by_module)?;
        // The structure of each web, in parallel; it says which replaced values are shown equal.
        let proofs = try_map_costed(
            webs,
            |w| w.regs.iter().map(|r| u64::from(r.n)).sum::<u64>() + w.pairs.len() as u64 + 1,
            |_, w| {
                structure(
                    &before.ir,
                    &after.ir,
                    w,
                    repl_of(w),
                    &rows,
                    readers.get(&w.module.raw()),
                )
            },
        )?;
        drop(ph);
        let ph = env.live.phase("specs");
        let specs: Vec<Vec<Spec>> = webs
            .iter()
            .enumerate()
            .map(|(wi, w)| unit_specs(&before.ir, &after.ir, w, &proofs[wi], repl_of(w)))
            .collect();
        // Wave by wave: the cones of each web are copied and mitered once (in parallel across
        // the webs of the wave), then every unit of the wave is one task on the miter of its web.
        let mut verdicts: Vec<Verdict> = Vec::new();
        let ids_all: Vec<usize> = (0..webs.len()).collect();
        let costs: Vec<u64> = try_map_costed(
            &ids_all,
            |wi| specs[*wi].len() as u64 + 1,
            |_, wi| {
                let w = &webs[*wi];
                Ok(web_cost(&before.ir, &after.ir, w, &specs[*wi], repl_of(w)))
            },
        )?;
        drop(ph);
        let limit = hooks.wave_cost.unwrap_or(WAVE_COST);
        let run = Run {
            before: &before.ir,
            after: &after.ir,
            rows: &rows,
            webs,
            specs: &specs,
            costs: &costs,
            repls: &repls,
            budget,
            hooks,
            env,
        };
        for wave in waves(&costs, limit) {
            verdicts.extend(run.wave(wave, self)?);
        }
        self.report(verdicts);
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_equiv_word::model::aig::aig::AigBuilder;

    /// A miter of `n` independent pairs of equal majority functions (sum of products against
    /// product of sums): each bad is proved by a few conflicts, all of them together need as many
    /// conflicts as there are bads.
    #[allow(
        clippy::many_single_char_names,
        reason = "the three inputs and the gates of a majority function"
    )]
    fn majorities(n: usize) -> (Aig, Vec<ALit>) {
        let mut b = AigBuilder::new();
        let mut bads = Vec::new();
        for i in 0..n {
            let x = b.input(format!("a{i}"));
            let y = b.input(format!("b{i}"));
            let z = b.input(format!("c{i}"));
            let or = |b: &mut AigBuilder, p: ALit, q: ALit| !b.and(!p, !q);
            let (xy, yz, zx) = (b.and(x, y), b.and(y, z), b.and(z, x));
            let t = or(&mut b, xy, yz);
            let sop = or(&mut b, t, zx);
            let (o1, o2, o3) = (or(&mut b, x, y), or(&mut b, y, z), or(&mut b, z, x));
            let t = b.and(o1, o2);
            let pos = b.and(t, o3);
            let (p, q) = (b.and(sop, !pos), b.and(!sop, pos));
            let bad = or(&mut b, p, q);
            b.bad(format!("o{i}"), bad);
            bads.push(bad);
        }
        (b.finish().unwrap(), bads)
    }

    #[test]
    fn many_bads_of_one_unit_are_decided_one_by_one() {
        let (aig, bads) = majorities(1500);
        let names = BTreeMap::new();
        let answer = solve_bad(
            &aig,
            &names,
            &bads,
            Budget::conflicts(1000),
            &Job::default(),
            true,
        )
        .unwrap();
        assert!(
            matches!(answer, Answer::Proved),
            "each bad needs a few conflicts and the budget is for one bad: {}",
            match answer {
                Answer::Proved => "proved",
                Answer::Open => "open",
                Answer::Differs(_) => "differs",
            }
        );
    }

    #[test]
    fn a_differing_bad_among_many_is_found() {
        let (aig, mut bads) = majorities(20);
        // A bad that is a free input differs.
        bads.push(ALit::new(aig.inputs().next().unwrap().1, false));
        let names: BTreeMap<u32, String> = aig.inputs().map(|(n, v)| (v, n.to_owned())).collect();
        let answer = solve_bad(
            &aig,
            &names,
            &bads,
            Budget::conflicts(10),
            &Job::default(),
            true,
        )
        .unwrap();
        assert!(matches!(answer, Answer::Differs(a) if a["a0"]));
    }
}
