//! The Word IR side of the pass runner.
//!
//! [`WordSubject`] is a Word IR with the datapath region table its verifier needs.
//! [`WordRefinement`] runs each module before and after a pass on the same random patterns
//! with the reference evaluator and compares with [`craft_word::refines`], so a bit that the
//! module before cares about must be cared about and equal after the pass.
//!
//! What is compared, per module, with one pairing key per object:
//!
//! - the value driving each output, keyed by the output name;
//! - each operand of each `latch`, `clock_gate` and `inst`, keyed by the kind, its name (the
//!   position among the instances and the name of its module for an `inst`), and the operand
//!   index;
//! - each `reg` by what it does, not by its operands, so a pass may move logic between the data
//!   and the controls of a register: its clock, its next state (`craft_word::reg_next`) and, for
//!   an asynchronous reset, the reset signal and value, keyed by its name;
//! - each `memory` by what it does: the clock of its write ports and its next contents
//!   (`craft_word::memory_next`, the ports applied by their priority), keyed by its name, so a
//!   pass may move, merge or drop write ports as long as the contents stay.
//!
//! The free values of a pattern are the inputs (keyed by name) and the results of those five
//! kinds of op (keyed by kind, position and result index). They get the same bits on both
//! sides. Modules pair by name; library modules are not compared.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_db::DpRegionTable;
use craft_kernel::{Env, TaskKey, try_map_costed};
use craft_word::{
    Bits, Evaluator, OpId, OpKind, ResetKind, StrId, Val, ValueId, VerifyOptions, WModuleId,
    WordIr, memory_next, refines, reg_next, verify,
};

use crate::codes::{SYN0003, SYN0004};
use craft_api::knob::KnobValues;
use craft_pass::{Check, Mismatch, SelfCheck, Subject, SubjectCodes};

/// The pseudo kind of `PassMeta::input_kinds` that names a type: an op that makes a value of
/// array type. A pass for which no op kind is a sound test (a register of array type that
/// only a `bitcast` or a `mux` reads holds no `array_*` op) declares it.
pub const ARRAY_TYPE: &str = "!array";

/// A Word IR with what its verifier needs.
#[derive(Clone, Debug)]
pub struct WordSubject {
    /// The Word IR.
    pub ir: WordIr,
    /// The datapath regions of the design.
    pub regions: DpRegionTable,
    /// The conflict budget of one one-hot proof of the verifier (`word.onehot_conflicts`).
    pub onehot_conflicts: u64,
}

impl Subject for WordSubject {
    fn verify(&self) -> Vec<Diagnostic> {
        verify(
            &self.ir,
            &self.regions,
            &VerifyOptions::structural(self.onehot_conflicts),
        )
        .diags
    }

    fn metrics(&self) -> Vec<(&'static str, f64)> {
        let mut ops = 0u32;
        let mut state = 0u32;
        let mut modules = 0u32;
        for m in self.ir.modules() {
            if self.ir.is_library(m) {
                continue;
            }
            modules += 1;
            for op in self.ir.ops_of(m) {
                ops += 1;
                if is_state(self.ir.op_kind(op)) {
                    state += 1;
                }
            }
        }
        vec![
            ("modules", f64::from(modules)),
            ("ops", f64::from(ops)),
            ("state_ops", f64::from(state)),
        ]
    }

    fn work(&self) -> u64 {
        let ops = self
            .ir
            .modules()
            .into_iter()
            .filter(|m| !self.ir.is_library(*m))
            .map(|m| self.ir.ops_of(m).len() as u64)
            .sum::<u64>();
        ops.max(1)
    }

    /// The chunks of the Word IR that differ ([`WordIr::changed_units`]); not known when the
    /// region table or the one-hot budget of the verifier differs.
    fn touched(&self, since: &Self) -> Option<Vec<u32>> {
        if self.onehot_conflicts != since.onehot_conflicts
            || self.ir.role() != since.ir.role()
            || self.regions.changed_since(&since.regions)
        {
            return None;
        }
        let units = self.ir.changed_units(&since.ir);
        // The full diff of the plan: no unit means the same rows.
        debug_assert!(
            !units.is_empty() || self.ir.content_eq(&since.ir),
            "a column is missing from changed_units"
        );
        Some(units)
    }

    /// Whether a live op of a module that is no library has one of the kinds, named as the text
    /// form names them. One scan per module, in parallel and costed by the op count; the answer
    /// is the same at any thread count. A name that is no op kind says yes: the pass runs
    /// rather than being skipped for a misspelt name (`sc-app` refuses such a name in a
    /// `PassMeta`, `APP0057`).
    fn holds_kinds(&self, kinds: &[&str]) -> bool {
        let text = |k: OpKind| {
            let n = k.name();
            n.strip_prefix("word.").unwrap_or(n)
        };
        if kinds
            .iter()
            .any(|k| *k != ARRAY_TYPE && !OpKind::ALL.iter().any(|o| text(*o) == *k))
        {
            return true;
        }
        let arrays = kinds.contains(&ARRAY_TYPE);
        let want: Vec<OpKind> = OpKind::ALL
            .iter()
            .copied()
            .filter(|k| kinds.contains(&text(*k)))
            .collect();
        let modules: Vec<WModuleId> = self
            .ir
            .modules()
            .into_iter()
            .filter(|m| !self.ir.is_library(*m))
            .collect();
        let found = try_map_costed(
            &modules,
            |m| self.ir.ops_of(*m).len() as u64,
            |_, m| {
                Ok(self.ir.ops_of(*m).into_iter().any(|op| {
                    want.contains(&self.ir.op_kind(op))
                        || arrays
                            && self
                                .ir
                                .op_results(op)
                                .any(|v| self.ir.value_ty(ValueId::new(v)).is_array())
                }))
            },
        );
        // A scan that fails (a cancelled job) says yes: the runner then runs the pass and
        // reports the cancel itself.
        found.map_or(true, |v| v.into_iter().any(|b| b))
    }

    fn codes() -> SubjectCodes {
        crate::passes::runner_codes()
    }

    fn self_check(knobs: &KnobValues) -> Result<SelfCheck, Diagnostic> {
        crate::passes::self_check(knobs)
    }
}

/// Registers, latches, clock gates, memories and instances: the ops whose results are free
/// values.
fn is_state(k: OpKind) -> bool {
    matches!(
        k,
        OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Memory | OpKind::Inst
    )
}

/// The pairing key of a compared or free object. The order is the order of comparison.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Input(String),
    Result(&'static str, String, u32),
    Output(String),
    Operand(&'static str, String, u32),
    /// A part of a register: its clock, its asynchronous reset signal or value.
    RegPart(String, &'static str),
    /// The next state of a register.
    RegNext(String),
    /// The next contents of a memory.
    MemNext(String),
}

impl Key {
    fn describe(&self) -> String {
        match self {
            Key::Input(n) => format!("input {n}"),
            Key::Result(k, o, i) => format!("result {i} of {k} {o:?}"),
            Key::Output(n) => format!("output {n}"),
            Key::Operand(k, o, i) => format!("operand {i} of {k} {o:?}"),
            Key::RegPart(o, part) => format!("{part} of word.reg {o:?}"),
            Key::RegNext(o) => format!("next state of word.reg {o:?}"),
            Key::MemNext(o) => format!("next contents of word.memory {o:?}"),
        }
    }
}

/// The objects of one module.
struct Side {
    /// The free values: key, value and width.
    free: BTreeMap<Key, (ValueId, u32)>,
    /// The compared values.
    cuts: BTreeMap<Key, ValueId>,
    /// The registers whose next state is compared.
    regs: BTreeMap<Key, OpId>,
    /// The memories whose next contents are compared, with their write ports in priority order.
    mems: BTreeMap<Key, (OpId, Vec<OpId>)>,
}

fn side(ir: &WordIr, m: WModuleId, rename: &BTreeMap<String, String>) -> Side {
    let mut free = BTreeMap::new();
    let mut cuts = BTreeMap::new();
    let mut regs = BTreeMap::new();
    let mut mems = BTreeMap::new();
    let ports = ir.memory_ports(m);
    let mut ordinal: BTreeMap<&'static str, u32> = BTreeMap::new();
    for op in ir.ops_of(m) {
        let kind = ir.op_kind(op);
        let port = || ir.str(StrId::new(ir.op_attr(op)[0])).to_owned();
        match kind {
            OpKind::Input => {
                let v = ValueId::new(ir.op_results(op).start);
                free.insert(Key::Input(port()), (v, ir.value_width(v)));
            }
            OpKind::Output => {
                if let Some(v) = ir.op_args(op).first() {
                    cuts.insert(Key::Output(port()), *v);
                }
            }
            k if is_state(k) => {
                let name = k.name();
                // A register, latch or clock gate is paired by its name, which the verifier
                // keeps unique in the module; an instance, which has no such rule, by its
                // place among the instances and the module it is of.
                let at = if k == OpKind::Inst {
                    let o = ordinal.entry(name).or_insert(0);
                    *o += 1;
                    let callee = WModuleId::new(ir.op_attr(op)[0]);
                    format!("#{} of {}", *o - 1, ir.module_name(callee))
                } else {
                    let n = ir.str(StrId::new(ir.op_attr(op)[1]));
                    rename.get(n).map_or_else(|| n.to_owned(), Clone::clone)
                };
                for (i, r) in (0u32..).zip(ir.op_results(op)) {
                    let v = ValueId::new(r);
                    free.insert(Key::Result(name, at.clone(), i), (v, ir.value_width(v)));
                }
                let args = ir.op_args(op);
                match (k, ir.reg_shape(op)) {
                    (OpKind::Reg, Some(shape)) => {
                        cuts.insert(Key::RegPart(at.clone(), "clock"), args[0]);
                        if shape.reset == Some(ResetKind::Async) {
                            let i = 2 + usize::from(shape.enable);
                            cuts.insert(Key::RegPart(at.clone(), "asynchronous reset"), args[i]);
                            cuts.insert(
                                Key::RegPart(at.clone(), "asynchronous reset value"),
                                args[i + 1],
                            );
                        }
                        regs.insert(Key::RegNext(at.clone()), op);
                    }
                    (OpKind::Memory, _) => {
                        let ports = ports
                            .iter()
                            .find(|(mem, _)| *mem == op)
                            .map(|(_, p)| p.clone())
                            .unwrap_or_default();
                        if let Some(first) = ports.first() {
                            cuts.insert(
                                Key::RegPart(at.clone(), "write clock"),
                                ir.op_args(*first)[1],
                            );
                        }
                        mems.insert(Key::MemNext(at.clone()), (op, ports));
                    }
                    _ => {
                        for (i, a) in (0u32..).zip(args) {
                            cuts.insert(Key::Operand(name, at.clone(), i), a);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    Side {
        free,
        cuts,
        regs,
        mems,
    }
}

/// The refinement check of the Word IR.
#[derive(Debug, Default, Clone, Copy)]
pub struct WordRefinement;

fn unpaired(module: &str, what: &str) -> Diagnostic {
    Diagnostic::new(
        SYN0003,
        format!("module {module}: {what}, so the result cannot be compared with the input"),
    )
    .with_payload(serde_json::json!({ "module": module, "what": what }))
}

fn cannot_evaluate(module: &str, side: &str, e: &Diagnostic) -> Diagnostic {
    Diagnostic::new(
        SYN0004,
        format!(
            "module {module} {side} the pass cannot be evaluated: {}",
            e.message
        ),
    )
    .with_payload(serde_json::json!({ "module": module, "side": side, "code": e.code().as_str() }))
}

/// `bits` as `0x` and lower-case hex, most significant digit first.
fn hex(b: &Bits) -> String {
    let mut s = String::from("0x");
    let digits = b.width().div_ceil(4).max(1);
    for d in (0..digits).rev() {
        let mut n = 0u32;
        for k in 0..4 {
            if b.bit(d * 4 + k) {
                n |= 1 << k;
            }
        }
        s.push(char::from_digit(n, 16).unwrap_or('0'));
    }
    s
}

fn text(v: &Val) -> String {
    if v.is_known() {
        hex(&v.bits)
    } else {
        format!("{} with care {}", hex(&v.bits), hex(&v.care))
    }
}

/// A random value of `width` bits.
fn random_bits(env_rng: &mut craft_kernel::Rng, width: u32) -> Bits {
    let n = (width as usize).div_ceil(32);
    let mut words: Vec<u32> = (0..n).map(|_| env_rng.next_u32()).collect();
    if let (Some(last), rem @ 1..=31) = (words.last_mut(), width % 32) {
        *last &= (1u32 << rem) - 1;
    }
    Bits::from_words(width, &words).unwrap_or_else(|_| Bits::zero(width))
}

/// All ones in `width` bits.
fn ones(width: u32) -> Bits {
    let n = (width as usize).div_ceil(32);
    let mut words = vec![u32::MAX; n];
    if let (Some(last), rem @ 1..=31) = (words.last_mut(), width % 32) {
        *last = (1u32 << rem) - 1;
    }
    Bits::from_words(width, &words).unwrap_or_else(|_| Bits::zero(width))
}

fn lookup(vals: &[(ValueId, Val)], v: ValueId) -> Option<&Val> {
    vals.binary_search_by_key(&v, |(id, _)| *id)
        .ok()
        .map(|i| &vals[i].1)
}

impl Check<WordSubject> for WordRefinement {
    type Evidence = ();

    fn check(
        &self,
        before: &WordSubject,
        after: &WordSubject,
        (): &(),
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        refine(
            before,
            after,
            &BTreeMap::new(),
            &BTreeMap::new(),
            env,
            patterns,
        )
    }
}

/// The renames of registers that a pass made: for each module (by name), the name of a register
/// before the pass and its name after it. The register of the module before is paired under its
/// new name.
pub type Renames = BTreeMap<String, BTreeMap<String, String>>;

/// The registers that a pass split into runs of bits: for each module (by name), the name of a
/// register before the pass and, for each register of its runs after it, the name, the first bit
/// of the run and its width. The register before is paired with its runs: its free value is
/// their values joined, and its next state is theirs joined.
pub type Splits = BTreeMap<String, BTreeMap<String, Vec<(String, u32, u32)>>>;

/// The `w` bits of `v` from bit `lo`.
fn slice_val(v: &Val, lo: u32, w: u32) -> Result<Val, Diagnostic> {
    Ok(Val {
        bits: crate::sroa::slice(&v.bits, lo, w)?,
        care: crate::sroa::slice(&v.care, lo, w)?,
    })
}

/// A value or register of a run with the first bit of the run and its width.
type Run<T> = (T, u32, u32);

/// What the registers of a module that a pass split say about its two sides.
#[derive(Default)]
struct SplitSide {
    /// A free value before and the values of its runs after, with the first bit of each.
    free: Vec<(ValueId, u32, Vec<Run<ValueId>>)>,
    /// A value of a register before and of a run after, with the bits of the run.
    cuts: Vec<(ValueId, ValueId, u32, u32, String)>,
    /// A register before and its runs after.
    regs: Vec<(OpId, Vec<Run<OpId>>, String)>,
}

/// Takes the registers that were split out of the pairing of the two sides and into `SplitSide`.
fn take_splits(
    module: &str,
    sb: &mut Side,
    sa: &mut Side,
    splits: &BTreeMap<String, Vec<(String, u32, u32)>>,
) -> Result<SplitSide, Diagnostic> {
    let mut out = SplitSide::default();
    let reg = OpKind::Reg.name();
    for (old, parts) in splits {
        let missing =
            |what: &str| unpaired(module, &format!("{what} of word.reg {old:?} is missing"));
        let ob = sb
            .regs
            .remove(&Key::RegNext(old.clone()))
            .ok_or_else(|| missing("the next state"))?;
        let (vb, wb) = sb
            .free
            .remove(&Key::Result(reg, old.clone(), 0))
            .ok_or_else(|| missing("the output"))?;
        let mut run_regs = Vec::new();
        let mut run_free = Vec::new();
        for (new, lo, w) in parts {
            let oa = sa
                .regs
                .remove(&Key::RegNext(new.clone()))
                .ok_or_else(|| missing("the run"))?;
            run_regs.push((oa, *lo, *w));
            let (va, _) = sa
                .free
                .remove(&Key::Result(reg, new.clone(), 0))
                .ok_or_else(|| missing("the output of a run"))?;
            run_free.push((va, *lo, *w));
            for part in ["clock", "asynchronous reset"] {
                if let Some(v) = sb.cuts.get(&Key::RegPart(old.clone(), part)).copied() {
                    sb.cuts.insert(Key::RegPart(new.clone(), part), v);
                }
            }
            let value = "asynchronous reset value";
            if let (Some(x), Some(y)) = (
                sb.cuts.get(&Key::RegPart(old.clone(), value)).copied(),
                sa.cuts.remove(&Key::RegPart(new.clone(), value)),
            ) {
                out.cuts
                    .push((x, y, *lo, *w, format!("{value} of word.reg {new:?}")));
            }
        }
        for part in ["clock", "asynchronous reset", "asynchronous reset value"] {
            sb.cuts.remove(&Key::RegPart(old.clone(), part));
        }
        out.free.push((vb, wb, run_free));
        out.regs.push((ob, run_regs, old.clone()));
    }
    Ok(out)
}

/// [`WordRefinement`] for a pass that renames registers (`renames`).
#[allow(
    clippy::too_many_lines,
    reason = "pairing, then values, then the next state of the registers"
)]
pub(crate) fn refine(
    before: &WordSubject,
    after: &WordSubject,
    renames: &Renames,
    splits: &Splits,
    env: &Env,
    patterns: u32,
) -> Result<Vec<Mismatch>, Diagnostic> {
    {
        let none = BTreeMap::new();
        let (b, a) = (&before.ir, &after.ir);
        let live = |ir: &WordIr| -> Vec<WModuleId> {
            ir.modules()
                .into_iter()
                .filter(|m| !ir.is_library(*m))
                .collect()
        };
        let after_modules = live(a);
        let before_names: BTreeSet<&str> = live(b).iter().map(|m| b.module_name(*m)).collect();
        for m in &after_modules {
            if !before_names.contains(a.module_name(*m)) {
                return Err(unpaired(a.module_name(*m), "the module is new"));
            }
        }
        let mut found = Vec::new();
        for (index, mb) in (0u64..).zip(live(b)) {
            let name = b.module_name(mb);
            let Some(ma) = after_modules.iter().find(|m| a.module_name(**m) == name) else {
                return Err(unpaired(name, "the module is missing"));
            };
            let (mut sb, mut sa) = (
                side(b, mb, renames.get(name).unwrap_or(&none)),
                side(a, *ma, &none),
            );
            let split = match splits.get(name) {
                Some(s) => take_splits(name, &mut sb, &mut sa, s)?,
                None => SplitSide::default(),
            };
            for (k, (_, wb)) in &sb.free {
                match sa.free.get(k) {
                    None => return Err(unpaired(name, &format!("{} is missing", k.describe()))),
                    Some((_, wa)) if wa != wb => {
                        return Err(unpaired(
                            name,
                            &format!("{} has {wa} bits instead of {wb}", k.describe()),
                        ));
                    }
                    Some(_) => {}
                }
            }
            if let Some(k) = sa.free.keys().find(|k| !sb.free.contains_key(*k)) {
                return Err(unpaired(name, &format!("{} is new", k.describe())));
            }
            for k in sb.cuts.keys() {
                if !sa.cuts.contains_key(k) {
                    return Err(unpaired(name, &format!("{} is missing", k.describe())));
                }
            }
            if let Some(k) = sa.cuts.keys().find(|k| !sb.cuts.contains_key(*k)) {
                return Err(unpaired(name, &format!("{} is new", k.describe())));
            }
            for k in sb.regs.keys() {
                if !sa.regs.contains_key(k) {
                    return Err(unpaired(name, &format!("{} is missing", k.describe())));
                }
            }
            if let Some(k) = sa.regs.keys().find(|k| !sb.regs.contains_key(*k)) {
                return Err(unpaired(name, &format!("{} is new", k.describe())));
            }
            for k in sb.mems.keys() {
                if !sa.mems.contains_key(k) {
                    return Err(unpaired(name, &format!("{} is missing", k.describe())));
                }
            }
            if let Some(k) = sa.mems.keys().find(|k| !sb.mems.contains_key(*k)) {
                return Err(unpaired(name, &format!("{} is new", k.describe())));
            }
            let eb = Evaluator::new(b, mb).map_err(|e| cannot_evaluate(name, "before", &e))?;
            let ea = Evaluator::new(a, *ma).map_err(|e| cannot_evaluate(name, "after", &e))?;
            let mut rng = env.rng(TaskKey(index));
            let mut bad: BTreeSet<&Key> = BTreeSet::new();
            for p in 0..patterns {
                let mut fb = Vec::with_capacity(sb.free.len());
                let mut fa = Vec::with_capacity(sb.free.len());
                for (k, (vb, w)) in &sb.free {
                    let bits = match p {
                        0 => Bits::zero(*w),
                        1 => ones(*w),
                        _ => random_bits(&mut rng, *w),
                    };
                    fb.push((*vb, bits.clone()));
                    if let Some((va, _)) = sa.free.get(k) {
                        fa.push((*va, bits));
                    }
                }
                for (vb, w, runs) in &split.free {
                    let bits = match p {
                        0 => Bits::zero(*w),
                        1 => ones(*w),
                        _ => random_bits(&mut rng, *w),
                    };
                    fb.push((*vb, bits.clone()));
                    for (va, lo, rw) in runs {
                        fa.push((*va, crate::sroa::slice(&bits, *lo, *rw)?));
                    }
                }
                // The evaluator wants no particular order, but a fixed one is cheap.
                let rb = eb
                    .eval(&fb)
                    .map_err(|e| cannot_evaluate(name, "before", &e))?;
                let ra = ea
                    .eval(&fa)
                    .map_err(|e| cannot_evaluate(name, "after", &e))?;
                for (k, vb) in &sb.cuts {
                    if bad.contains(k) {
                        continue;
                    }
                    let (Some(x), Some(y)) = (
                        lookup(&rb, *vb),
                        sa.cuts.get(k).and_then(|va| lookup(&ra, *va)),
                    ) else {
                        return Err(unpaired(
                            name,
                            &format!("{} has no value in the evaluation", k.describe()),
                        ));
                    };
                    if !refines(x, y) {
                        bad.insert(k);
                        found.push(Mismatch {
                            unit: name.to_owned(),
                            what: k.describe(),
                            pattern: p,
                            before: text(x),
                            after: text(y),
                        });
                    }
                }
                for (x, y, lo, w, what) in &split.cuts {
                    let (Some(vx), Some(vy)) = (lookup(&rb, *x), lookup(&ra, *y)) else {
                        continue;
                    };
                    let vx = slice_val(vx, *lo, *w)?;
                    if !refines(&vx, vy) {
                        found.push(Mismatch {
                            unit: name.to_owned(),
                            what: what.clone(),
                            pattern: p,
                            before: text(&vx),
                            after: text(vy),
                        });
                    }
                }
                for (ob, runs, old) in &split.regs {
                    let x =
                        reg_next(b, *ob, &rb).map_err(|e| cannot_evaluate(name, "before", &e))?;
                    for (oa, lo, w) in runs {
                        let y = reg_next(a, *oa, &ra)
                            .map_err(|e| cannot_evaluate(name, "after", &e))?;
                        let xs = slice_val(&x, *lo, *w)?;
                        if !refines(&xs, &y) {
                            found.push(Mismatch {
                                unit: name.to_owned(),
                                what: format!("next state of word.reg {old:?} from bit {lo}"),
                                pattern: p,
                                before: text(&xs),
                                after: text(&y),
                            });
                        }
                    }
                }
                for (k, (mem_b, ports_b)) in &sb.mems {
                    if bad.contains(k) {
                        continue;
                    }
                    let Some((mem_a, ports_a)) = sa.mems.get(k) else {
                        continue;
                    };
                    let x = memory_next(b, *mem_b, ports_b, &rb)
                        .map_err(|e| cannot_evaluate(name, "before", &e))?;
                    let y = memory_next(a, *mem_a, ports_a, &ra)
                        .map_err(|e| cannot_evaluate(name, "after", &e))?;
                    if !refines(&x, &y) {
                        bad.insert(k);
                        found.push(Mismatch {
                            unit: name.to_owned(),
                            what: k.describe(),
                            pattern: p,
                            before: text(&x),
                            after: text(&y),
                        });
                    }
                }
                for (k, ob) in &sb.regs {
                    if bad.contains(k) {
                        continue;
                    }
                    let Some(oa) = sa.regs.get(k) else { continue };
                    let x =
                        reg_next(b, *ob, &rb).map_err(|e| cannot_evaluate(name, "before", &e))?;
                    let y =
                        reg_next(a, *oa, &ra).map_err(|e| cannot_evaluate(name, "after", &e))?;
                    if !refines(&x, &y) {
                        bad.insert(k);
                        found.push(Mismatch {
                            unit: name.to_owned(),
                            what: k.describe(),
                            pattern: p,
                            before: text(&x),
                            after: text(&y),
                        });
                    }
                }
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod touched_tests {
    use craft_core::id::NameId;
    use craft_pass::Subject;

    use super::*;

    fn subject() -> WordSubject {
        WordSubject {
            ir: WordIr::new(),
            regions: craft_db::DpRegionTable::default(),
            onehot_conflicts: 0,
        }
    }

    #[test]
    fn a_clone_touched_nothing_and_an_edit_names_its_units() {
        let mut s = subject();
        let since = s.clone();
        assert_eq!(s.touched(&since), Some(vec![]));
        s.ir.add_module("top").unwrap();
        let units = s.touched(&since).unwrap();
        assert!(units.len() > 1, "{units:?}");
    }

    #[test]
    fn what_the_verifier_reads_besides_the_ir_makes_the_units_unknown() {
        let since = subject();
        let mut s = since.clone();
        s.onehot_conflicts = 5;
        assert_eq!(s.touched(&since), None, "one-hot budget");
        let mut s = since.clone();
        s.regions.name.push(NameId::new(0));
        assert_eq!(s.touched(&since), None, "regions");
        let mut s = since.clone();
        s.ir = s.ir.golden();
        assert_eq!(s.touched(&since), None, "role");
    }
}
