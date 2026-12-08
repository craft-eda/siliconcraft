//! `memory_map`: each `memory` of the Word IR becomes a register of array type.
//!
//! The pass runs first in the stage `lower`, before `sroa`, and leaves the form that stage reads
//! (`Stage::MemoryMap`): no `memory`, `read_port` or `write_port`. Nothing in it is a choice: it
//! is one mechanical form and it refines no free value (an address past the last row keeps the
//! meaning of the format page; a free address, enable or mask that the output reads more than
//! once is one choice, see below), so it writes no record.
//!
//! A memory of `N` rows of `W` bits is one `reg` of type `!array<N x iW>`:
//!
//! - the name is the name of the memory, which names all `N * W` bits (`mem[0:15][7:0]`, the
//!   rule of the verifier), the keep flag and the region tag are those of the memory, and
//!   the clock is the clock of the write ports (they share one), or a constant 0 for a memory
//!   with no write port; the register has no enable and no reset;
//! - the write ports act in the order of their priority, the lowest first, each on the array that
//!   the ports before it made: `A_p = mux(en_p, array_inject(A_{p-1}, addr_p, merge_p), A_{p-1})`
//!   with `A_0` the output of the register and the last `A_p` its data (with no port, the output
//!   itself, so the register holds its value). `merge_p` is the row that the port writes:
//!   `data_p` for a mask of all ones; for a constant mask the `concat` of the runs of equal mask
//!   bits, each a bit move (`extract`) of `data_p` (mask 1) or of `get_p` (mask 0); for any other
//!   mask `or(and(data_p, mask_p), and(get_p, not(mask_p)))`. `get_p = array_get(A_{p-1}, addr_p)`
//!   is the row before the port, so a bit that the mask does not select keeps its value (a read at
//!   the index of the inject, which `sroa` reads as the element of each row);
//! - each `read_port(m, a)` is `array_get(Q, a)` with the anchor and the region tag of the read
//!   port, `Q` the output of the register: a read sees the contents of the present step.
//!
//! A free value (`undef`) that the output reads more than once (the address of a port with a mask
//! that is not all ones, the data of a port with runs, the computed mask) is read through one
//! `freeze`, so the ports see one choice as the memory made; one that the output reads once is
//! read as it was. Every op made for a port carries its region tag, the `freeze` of a free value
//! the tag of that value (the rule of `sroa`), and the register the tag and the keep flag of the
//! memory. `get_p` carries no anchor: the write port has none to give, and `sroa` always reads it
//! as the element of its row, so no expansion reaches it. The pass expands nothing and writes no
//! record, so it needs no anchor: a read port keeps its own, or none.
//!
//! The pass costs time and memory in proportion to the ports and reads it rewrites, not to the
//! rows: one memory is one plan of `2 + 5 * ports + reads` steps at most (a constant mask of
//! `r` runs adds `r + 1`). The memories are read from each module in parallel, planned in
//! parallel (one task for each memory, costed by rows times width times ports, which is the cost
//! of what the self-check and `sroa` do for it) and the plans are applied in module and memory
//! order by the serial part, which only adds the ops of the plans (linear in the ops added). The
//! serial part also does one `replace_uses_map`, `kill_unread_among` and reorder of each module,
//! and those grow with the module (a flat design is one module), as in `sroa`. Peak memory is the
//! plans of a run, the ops of the output, and the copy of the Word IR.
//!
//! The self-check (`MemoryMapRefinement`, `row_check/memory.rs`) is the row check: it carries the
//! register, its clock, keep flag, region tag and name, each read and each reader of a read by
//! structure (`SYN1705`), and proves the next contents of each range of rows against the format
//! page with the equivalence checker (`SYN1701`, `SYN1703`, `SYN1702`). The output is checked
//! against the stage with `check_stage`.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_core::id::DpRegionId;
use sc_kernel::{Env, try_map_costed};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::{
    Anchor, Bits, OpId, OpKind, OpSpec, Stage, StrId, ValueId, WModuleId, WordIr, check_stage,
};

use crate::rewrite::resolve_chains;
use crate::sroa::Remap;
use crate::word::WordSubject;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryMapFault {
    /// The register does not carry the keep flag of the memory.
    DropKeep,
    /// The ops and the register made for a memory or port do not carry its region tag.
    DropTag,
    /// A read that the pass makes does not carry the anchor of the read port.
    DropAnchor,
    /// The write ports act from the highest priority to the lowest.
    SwapPriority,
    /// A write goes to row `N - 1 - a`, not row `a`.
    SwapRows,
    /// A write takes the bits that its mask does not select.
    MaskInvert,
    /// The read that merges a write with its row reads the row next to it (the address with its
    /// lowest bit flipped).
    MergeOtherRow,
    /// The values that replace the first two read ports are swapped, so a reader reads the
    /// value of another read.
    MisrouteRead,
    /// The first read port of the second memory of a module is listed and replaced under the
    /// first memory, a read of the register of another memory.
    ReadOtherMemory,
}

impl MemoryMapFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [MemoryMapFault] = &[
        MemoryMapFault::DropKeep,
        MemoryMapFault::DropTag,
        MemoryMapFault::DropAnchor,
        MemoryMapFault::SwapPriority,
        MemoryMapFault::SwapRows,
        MemoryMapFault::MaskInvert,
        MemoryMapFault::MergeOtherRow,
        MemoryMapFault::MisrouteRead,
        MemoryMapFault::ReadOtherMemory,
    ];

    /// The name after `memory_map.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            MemoryMapFault::DropKeep => "drop_keep",
            MemoryMapFault::DropTag => "drop_tag",
            MemoryMapFault::DropAnchor => "drop_anchor",
            MemoryMapFault::SwapPriority => "swap_priority",
            MemoryMapFault::SwapRows => "swap_rows",
            MemoryMapFault::MaskInvert => "mask_invert",
            MemoryMapFault::MergeOtherRow => "merge_other_row",
            MemoryMapFault::MisrouteRead => "misroute_read",
            MemoryMapFault::ReadOtherMemory => "read_other_memory",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<MemoryMapFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the pass does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryMapCfg {
    /// A fault for the tests.
    pub fault: Option<MemoryMapFault>,
    /// Keep what the row check needs.
    pub evidence: bool,
}

/// A value in a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ref {
    /// A value of the module that exists.
    Old(ValueId),
    /// The result of step `i` of the plan.
    New(u32),
    /// The output of the register that the plan makes.
    Q,
}

/// What a step makes.
#[derive(Clone, Debug)]
pub enum Make {
    /// A constant.
    Const(Bits),
    /// `width` bits from bit `low`.
    Extract(Ref, u32, u32),
    /// An op of a plain operand list.
    Nary(OpKind, Vec<Ref>),
    /// `sel ? t : f`.
    Mux(Ref, Ref, Ref),
    /// A `freeze`.
    Freeze(Ref),
    /// An element of an array.
    ArrayGet(Ref, Ref),
    /// The array with one element replaced.
    ArrayInject(Ref, Ref, Ref),
}

/// One op that a plan adds.
#[derive(Clone, Debug)]
pub struct Step {
    /// What it makes.
    pub make: Make,
    /// Its region tag.
    pub tag: Option<DpRegionId>,
    /// Its anchor.
    pub anchor: Option<Anchor>,
    /// The op of the memory (the memory, a write port or a read port) it is made for.
    pub owner: OpId,
}

/// What the pass counted in one run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryMapCounts {
    /// The memories that became registers.
    pub memories: u32,
    /// The rows of those memories.
    pub rows: u32,
    /// The write ports.
    pub write_ports: u32,
    /// The read ports.
    pub read_ports: u32,
}

/// One memory with its ports, read from a module.
#[derive(Clone, Debug)]
pub struct MemSeed {
    /// The module.
    pub module: WModuleId,
    /// The module name.
    pub module_name: String,
    /// The memory.
    pub mem: OpId,
    /// Its write ports, the lowest priority first.
    pub ports: Vec<OpId>,
    /// Its read ports, in module order.
    pub reads: Vec<OpId>,
    /// The cost of the plan: rows times width times ports.
    pub cost: u64,
}

/// The plan of one memory.
#[derive(Clone, Debug)]
pub struct MemPlan {
    /// The module.
    pub module: WModuleId,
    /// The memory.
    pub mem: OpId,
    /// The name of the memory and of its register.
    pub name: String,
    /// The rows.
    pub n: u32,
    /// The width of a row.
    pub w: u32,
    /// The clock: a value of the module, or `None` for the constant 0 of a memory with no port.
    pub clk: Option<ValueId>,
    /// The keep flag.
    pub keep: bool,
    /// The region tag of the register.
    pub tag: Option<DpRegionId>,
    /// The ops that the plan adds, in order.
    pub steps: Vec<Step>,
    /// The data of the register.
    pub d: Ref,
    /// The read ports, each with its value and the step that replaces it.
    pub reads: Vec<(OpId, ValueId, u32)>,
    /// The ops of the memory that go: the ports and the memory.
    pub kill: Vec<OpId>,
    /// The write ports in the order the plan applied them.
    pub ports: Vec<OpId>,
}

/// The memories of module `m`, in the order of their ops. One scan.
#[must_use]
pub fn scan_module(ir: &WordIr, m: WModuleId) -> Vec<MemSeed> {
    let ops = ir.ops_of(m);
    let mut at: BTreeMap<ValueId, usize> = BTreeMap::new();
    let mut seeds: Vec<MemSeed> = Vec::new();
    for op in &ops {
        if ir.op_kind(*op) == OpKind::Memory {
            at.insert(ValueId::new(ir.op_results(*op).start), seeds.len());
            seeds.push(MemSeed {
                module: m,
                module_name: ir.module_name(m).to_owned(),
                mem: *op,
                ports: Vec::new(),
                reads: Vec::new(),
                cost: 1,
            });
        }
    }
    if seeds.is_empty() {
        return seeds;
    }
    for op in &ops {
        match ir.op_kind(*op) {
            OpKind::WritePort => {
                if let Some(i) = ir.op_args(*op).first().and_then(|v| at.get(v)) {
                    seeds[*i].ports.push(*op);
                }
            }
            OpKind::ReadPort => {
                if let Some(i) = ir.op_args(*op).first().and_then(|v| at.get(v)) {
                    seeds[*i].reads.push(*op);
                }
            }
            _ => {}
        }
    }
    for s in &mut seeds {
        s.ports.sort_by_key(|p| (ir.op_attr(*p)[0], p.raw()));
        let (n, w) = ir.memory_shape(s.mem).unwrap_or((1, 1));
        s.cost = (u64::from(n) * u64::from(w))
            .saturating_mul(s.ports.len() as u64 + 1)
            .max(1);
    }
    seeds
}

/// The value of the constant `v` when it is one.
fn const_of(ir: &WordIr, v: ValueId) -> Option<Bits> {
    let op = ir.value_op(v);
    (ir.op_kind(op) == OpKind::Const).then(|| ir.const_bits(op))
}

/// The planner of one memory.
struct Planner<'a> {
    ir: &'a WordIr,
    cfg: MemoryMapCfg,
    steps: Vec<Step>,
    frozen: BTreeMap<u32, Ref>,
}

impl Planner<'_> {
    fn tag(&self, op: OpId) -> Option<DpRegionId> {
        if self.cfg.fault == Some(MemoryMapFault::DropTag) {
            None
        } else {
            self.ir.op_dp_region(op)
        }
    }

    fn push(&mut self, make: Make, owner: OpId) -> Ref {
        let at = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
        let tag = self.tag(owner);
        self.steps.push(Step {
            make,
            tag,
            anchor: None,
            owner,
        });
        Ref::New(at)
    }

    /// `v` as an operand that the output reads `uses` times: one `freeze` of it when it is an
    /// `undef` read more than once, else `v` itself.
    fn operand(&mut self, v: ValueId, uses: u32) -> Ref {
        let src = self.ir.value_op(v);
        if uses <= 1 || self.ir.op_kind(src) != OpKind::Undef {
            return Ref::Old(v);
        }
        if let Some(r) = self.frozen.get(&v.raw()) {
            return *r;
        }
        // As the shared `freeze` of `sroa`: the tag of the free value, which owns the op.
        let tag = self.tag(src);
        let at = u32::try_from(self.steps.len()).unwrap_or(u32::MAX);
        self.steps.push(Step {
            make: Make::Freeze(Ref::Old(v)),
            tag,
            anchor: None,
            owner: src,
        });
        self.frozen.insert(v.raw(), Ref::New(at));
        Ref::New(at)
    }
}

impl Planner<'_> {
    /// The write port `port` on the array `a` of `(n, w)`: its merged row, the inject and the
    /// multiplexer of its enable. Gives the array after the port.
    #[allow(
        clippy::many_single_char_names,
        reason = "n rows of w bits, a the array, d the data, k the mask"
    )]
    fn port(&mut self, port: OpId, a: Ref, (n, w): (u32, u32)) -> Result<Ref, Diagnostic> {
        let (ir, fault) = (self.ir, self.cfg.fault);
        let args = ir.op_args(port);
        let (addr, en, data, mask) = (args[2], args[3], args[4], args[5]);
        let invert = fault == Some(MemoryMapFault::MaskInvert);
        // The mask: a constant (after the fault), or a value.
        let konst = const_of(ir, mask)
            .map(|b| if invert { flipped(&b, w) } else { Ok(b) })
            .transpose()?;
        let spans = konst.as_ref().map(|b| runs(b, w));
        let full = spans.as_ref().is_some_and(|s| s.len() == 1 && s[0].2);
        let ones = spans
            .as_ref()
            .map_or(0, |s| s.iter().filter(|r| r.2).count());
        let addr_r = self.operand(addr, 1 + u32::from(!full));
        let en_r = self.operand(en, 1);
        let merge = match &spans {
            Some(_) if full => self.operand(data, 1),
            Some(spans) => {
                let d = self.operand(data, u32::try_from(ones).unwrap_or(u32::MAX));
                let row = spans
                    .iter()
                    .any(|r| !r.2)
                    .then(|| self.get(a, addr_r, ir.value_width(addr), port));
                let mut pieces: Vec<Ref> = Vec::with_capacity(spans.len());
                for (lo, len, bit) in spans {
                    let src = if *bit { d } else { row.unwrap_or(d) };
                    pieces.push(if *len == w {
                        src
                    } else {
                        self.push(Make::Extract(src, *lo, *len), port)
                    });
                }
                if pieces.len() == 1 {
                    pieces[0]
                } else {
                    self.push(Make::Nary(OpKind::Concat, pieces), port)
                }
            }
            None => {
                let d = self.operand(data, 1);
                let k = self.operand(mask, 2);
                let k = if invert {
                    self.push(Make::Nary(OpKind::Not, vec![k]), port)
                } else {
                    k
                };
                let row = self.get(a, addr_r, ir.value_width(addr), port);
                let kept = self.push(Make::Nary(OpKind::And, vec![d, k]), port);
                let nk = self.push(Make::Nary(OpKind::Not, vec![k]), port);
                let old = self.push(Make::Nary(OpKind::And, vec![row, nk]), port);
                self.push(Make::Nary(OpKind::Or, vec![kept, old]), port)
            }
        };
        let idx = if fault == Some(MemoryMapFault::SwapRows) {
            let iw = ir.value_width(addr);
            let top = u64::from(n - 1) & if iw >= 64 { u64::MAX } else { (1u64 << iw) - 1 };
            let c = self.push(Make::Const(Bits::from_u64(iw, top)?), port);
            self.push(Make::Nary(OpKind::Sub, vec![c, addr_r]), port)
        } else {
            addr_r
        };
        let inj = self.push(Make::ArrayInject(a, idx, merge), port);
        Ok(self.push(Make::Mux(en_r, inj, a), port))
    }

    /// The read of the row before a port, `array_get(a, addr)`, which `sroa` reads as the
    /// element of each row.
    fn get(&mut self, a: Ref, addr_r: Ref, iw: u32, port: OpId) -> Ref {
        let at = if self.cfg.fault == Some(MemoryMapFault::MergeOtherRow) {
            let one = Bits::from_u64(iw, 1).unwrap_or_else(|_| Bits::zero(iw));
            let one = self.push(Make::Const(one), port);
            self.push(Make::Nary(OpKind::Xor, vec![addr_r, one]), port)
        } else {
            addr_r
        };
        self.push(Make::ArrayGet(a, at), port)
    }
}

/// The bits `lo .. lo + len` of the mask are all 1 (`true`) or all 0 (`false`) for each run of
/// equal bits, from the most significant bit down.
fn runs(mask: &Bits, w: u32) -> Vec<(u32, u32, bool)> {
    let mut out: Vec<(u32, u32, bool)> = Vec::new();
    let mut i = w;
    while i > 0 {
        let bit = mask.bit(i - 1);
        let mut lo = i - 1;
        while lo > 0 && mask.bit(lo - 1) == bit {
            lo -= 1;
        }
        out.push((lo, i - lo, bit));
        i = lo;
    }
    out
}

/// `bits` with every bit flipped.
fn flipped(bits: &Bits, w: u32) -> Result<Bits, Diagnostic> {
    let mut words = vec![0u32; (w as usize).div_ceil(32)];
    for i in 0..w {
        if !bits.bit(i) {
            words[(i / 32) as usize] |= 1 << (i % 32);
        }
    }
    Bits::from_words(w, &words)
}

/// Plans one memory.
///
/// # Errors
/// The errors of the constructors of the ops (a constant that does not fit), which only a fault
/// of the pass causes.
pub fn plan_memory(ir: &WordIr, seed: &MemSeed, cfg: MemoryMapCfg) -> Result<MemPlan, Diagnostic> {
    let mem = seed.mem;
    let (n, w) = ir.memory_shape(mem).unwrap_or((1, 1));
    let name = ir.str(StrId::new(ir.op_attr(mem)[1])).to_owned();
    let mut p = Planner {
        ir,
        cfg,
        steps: Vec::new(),
        frozen: BTreeMap::new(),
    };
    let mut ports = seed.ports.clone();
    if cfg.fault == Some(MemoryMapFault::SwapPriority) {
        ports.reverse();
    }
    let mut a = Ref::Q;
    for port in &ports {
        a = p.port(*port, a, (n, w))?;
    }
    let mut reads: Vec<(OpId, ValueId, u32)> = Vec::with_capacity(seed.reads.len());
    for r in &seed.reads {
        let anchor = ir.op_anchor(*r);
        let args = ir.op_args(*r);
        let idx = Ref::Old(args[1]);
        let at = p.push(Make::ArrayGet(Ref::Q, idx), *r);
        if let Ref::New(i) = at {
            if cfg.fault != Some(MemoryMapFault::DropAnchor) {
                p.steps[i as usize].anchor = anchor;
            }
            reads.push((*r, ValueId::new(ir.op_results(*r).start), i));
        }
    }
    let clk = ports.first().map(|p0| ir.op_args(*p0)[1]);
    let mut kill: Vec<OpId> = seed.reads.clone();
    kill.extend(seed.ports.iter().copied());
    kill.push(mem);
    Ok(MemPlan {
        module: seed.module,
        mem,
        name,
        n,
        w,
        clk,
        keep: ir.op_keep(mem) && cfg.fault != Some(MemoryMapFault::DropKeep),
        tag: p.tag(mem),
        steps: p.steps,
        d: a,
        reads,
        kill,
        ports: seed.ports.clone(),
    })
}

/// What the row check needs of one memory. It reads the memory, its ports, its shape and its name
/// from the input itself.
#[derive(Clone, Debug)]
pub struct MemEvidence {
    /// The module.
    pub module: WModuleId,
    /// The module name.
    pub module_name: String,
    /// The memory before the pass.
    pub mem: OpId,
    /// The register after the pass.
    pub reg: OpId,
    /// The read ports, each with its value before the pass and the value that replaced it.
    pub reads: Vec<(OpId, ValueId, ValueId)>,
    /// The ops that the pass made and the op of the memory each is made for (before the pass).
    pub made: Vec<(OpId, OpId)>,
}

/// What the pass hands to its check.
#[derive(Clone, Debug, Default)]
pub struct MemoryMapEvidence {
    /// The memories, in module and memory order.
    pub mems: Vec<MemEvidence>,
    /// Where the values of each module went, by module.
    pub remaps: BTreeMap<u32, Remap>,
}

/// The pass `memory_map`.
#[derive(Debug)]
pub struct MemoryMap {
    /// What the pass does.
    pub cfg: MemoryMapCfg,
    /// What the last run did.
    pub counts: MemoryMapCounts,
}

impl MemoryMap {
    /// The pass with `cfg`.
    #[must_use]
    pub fn with(cfg: MemoryMapCfg) -> MemoryMap {
        MemoryMap {
            cfg,
            counts: MemoryMapCounts::default(),
        }
    }

    /// The pass with the settings of the knobs: the self-check knob.
    ///
    /// # Errors
    /// `API0003` for a knob that is missing or has a bad value.
    pub fn from_knobs(knobs: &sc_api::knob::KnobValues) -> Result<MemoryMap, Diagnostic> {
        Ok(MemoryMap::with(MemoryMapCfg {
            fault: None,
            evidence: crate::knobs::self_check_on(knobs)?,
        }))
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "memory_map",
        "Make each memory a register of array type",
        IrKind::Word,
    )
    .with_parts(&[sc_api::fact::Fact::Word], &[sc_api::fact::Fact::Word])
    .with_knobs(&["synth", "run.self_check", "sat"])
    .with_codes(&[
        "SYN1701", "SYN1702", "SYN1703", "SYN1705", "SYN1712", "WRD0140",
    ])
    .with_phases(&[
        "memory_map",
        "structure",
        "specs",
        "build_web",
        "sweep",
        "units",
    ])
    .with_facts(&[sc_api::fact::Fact::Word], &[], &[])
    .with_input_kinds(&["memory"])
    .with_check(CheckKind::Output {
        by: OutputBy::Prove {
            conflicts: "sat.inproc_conflicts",
        },
    });
}

/// The value that `r` stands for once the ops of the plan exist.
fn value_of(r: Ref, made: &[ValueId], q: ValueId) -> ValueId {
    match r {
        Ref::Old(v) => v,
        Ref::New(i) => made[i as usize],
        Ref::Q => q,
    }
}

/// What applying one plan made.
struct Applied {
    /// The new ops that nothing may read in the end.
    cands: Vec<OpId>,
    /// The replaced values.
    replace: Vec<(ValueId, ValueId)>,
    /// The evidence of the memory.
    evidence: MemEvidence,
}

/// Adds the op of step `s`; `get` gives the value of a reference.
#[allow(
    clippy::many_single_char_names,
    reason = "m the module, s the step, a, i and v the operands"
)]
fn add_step(
    ir: &mut WordIr,
    m: WModuleId,
    s: &Step,
    get: &dyn Fn(Ref) -> ValueId,
) -> Result<OpId, Diagnostic> {
    Ok(match &s.make {
        Make::Const(b) => ir.add_op(m, OpSpec::Const(b), s.tag, None)?,
        Make::Extract(a, low, width) => ir.add_op(
            m,
            OpSpec::Extract {
                a: get(*a),
                low: *low,
                width: *width,
            },
            s.tag,
            None,
        )?,
        Make::Nary(kind, args) => {
            let vs: Vec<ValueId> = args.iter().map(|a| get(*a)).collect();
            ir.add_op(
                m,
                OpSpec::Nary {
                    kind: *kind,
                    args: &vs,
                },
                s.tag,
                None,
            )?
        }
        Make::Mux(sel, t, f) => ir.add_op(
            m,
            OpSpec::Mux {
                sel: get(*sel),
                t: get(*t),
                f: get(*f),
            },
            s.tag,
            None,
        )?,
        Make::Freeze(a) => ir.add_op(m, OpSpec::Freeze { a: get(*a) }, s.tag, None)?,
        Make::ArrayGet(a, i) => ir.add_op(
            m,
            OpSpec::ArrayGet {
                a: get(*a),
                i: get(*i),
            },
            s.tag,
            None,
        )?,
        Make::ArrayInject(a, i, v) => ir.add_op(
            m,
            OpSpec::ArrayInject {
                a: get(*a),
                i: get(*i),
                v: get(*v),
            },
            s.tag,
            None,
        )?,
    })
}

/// Adds the ops of `plan` to `ir`.
fn apply_plan(
    ir: &mut WordIr,
    plan: &MemPlan,
    module_name: &str,
    (with_evidence, fault): (bool, Option<MemoryMapFault>),
) -> Result<Applied, Diagnostic> {
    let m = plan.module;
    let mut cands: Vec<OpId> = Vec::new();
    let zero = Bits::zero(plan.n * plan.w);
    let holder = ir.add_op(
        m,
        OpSpec::ConstArray {
            bits: &zero,
            elem: plan.w,
        },
        None,
        None,
    )?;
    cands.push(holder);
    let data = ValueId::new(ir.op_results(holder).start);
    let off = Bits::zero(1);
    let clk0 = ir.add_op(m, OpSpec::Const(&off), plan.tag, None)?;
    let clk = plan
        .clk
        .unwrap_or_else(|| ValueId::new(ir.op_results(clk0).start));
    if plan.clk.is_some() {
        cands.push(clk0);
    }
    let reg = ir.add_op(
        m,
        OpSpec::Reg {
            name: &plan.name,
            clk,
            d: data,
            en: None,
            reset: None,
        },
        plan.tag,
        None,
    )?;
    if plan.keep {
        ir.set_op_keep(reg, true)?;
    }
    let q = ValueId::new(ir.op_results(reg).start);
    let mut made: Vec<ValueId> = Vec::with_capacity(plan.steps.len());
    let mut ops: Vec<(OpId, OpId)> = Vec::with_capacity(plan.steps.len());
    for s in &plan.steps {
        let op = add_step(ir, m, s, &|r| value_of(r, &made, q))?;
        if s.anchor.is_some() {
            ir.set_op_anchor(op, s.anchor)?;
        }
        cands.push(op);
        made.push(ValueId::new(ir.op_results(op).start));
        ops.push((s.owner, op));
    }
    ir.set_arg(reg, 1, value_of(plan.d, &made, q))?;
    let mut replace: Vec<(ValueId, ValueId)> = plan
        .reads
        .iter()
        .map(|(_, old, at)| (*old, made[*at as usize]))
        .collect();
    if fault == Some(MemoryMapFault::MisrouteRead) && replace.len() >= 2 {
        let (first, second) = (replace[0].1, replace[1].1);
        replace[0].1 = second;
        replace[1].1 = first;
    }
    let mut evidence = MemEvidence {
        module: m,
        module_name: module_name.to_owned(),
        mem: plan.mem,
        reg,
        reads: Vec::new(),
        made: Vec::new(),
    };
    if with_evidence {
        evidence.reads = plan
            .reads
            .iter()
            .map(|(op, old, at)| (*op, *old, made[*at as usize]))
            .collect();
        evidence.made = ops;
    }
    Ok(Applied {
        cands,
        replace,
        evidence,
    })
}

impl Pass<WordSubject> for MemoryMap {
    type Evidence = MemoryMapEvidence;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut WordSubject,
        _env: &mut Env,
    ) -> Result<MemoryMapEvidence, Diagnostic> {
        self.counts = MemoryMapCounts::default();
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
        let mut seeds: Vec<MemSeed> = found.into_iter().flatten().collect();
        if self.cfg.fault == Some(MemoryMapFault::ReadOtherMemory)
            && seeds.len() >= 2
            && seeds[0].module == seeds[1].module
            && !seeds[1].reads.is_empty()
        {
            let stolen = seeds[1].reads.remove(0);
            seeds[0].reads.push(stolen);
        }
        if seeds.is_empty() {
            return Ok(MemoryMapEvidence::default());
        }
        let cfg = self.cfg;
        let plans = try_map_costed(&seeds, |s| s.cost, |_, s| plan_memory(ir, s, cfg))?;
        let mut out = subject.ir.clone();
        let mut evidence = MemoryMapEvidence::default();
        let mut counts = MemoryMapCounts::default();
        let mut at = 0;
        while at < seeds.len() {
            let m = seeds[at].module;
            let first = evidence.mems.len();
            let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
            let mut cands: Vec<OpId> = Vec::new();
            while at < seeds.len() && seeds[at].module == m {
                let plan = &plans[at];
                let applied = apply_plan(
                    &mut out,
                    plan,
                    &seeds[at].module_name,
                    (cfg.evidence, cfg.fault),
                )?;
                map.extend(applied.replace);
                cands.extend(applied.cands);
                cands.extend(plan.kill.iter().copied());
                evidence.mems.push(applied.evidence);
                counts.memories += 1;
                counts.rows += plan.n;
                counts.write_ports += u32::try_from(plan.ports.len()).unwrap_or(u32::MAX);
                counts.read_ports += u32::try_from(plan.reads.len()).unwrap_or(u32::MAX);
                at += 1;
            }
            out.replace_uses_map(&resolve_chains(&map))?;
            cands.sort_unstable();
            cands.dedup();
            out.kill_unread_among(m, cands)?;
            let order = out.topological_order(m);
            let remap = out.reorder_module(m, &order)?;
            // The evidence names the ops after the reorder, which gives them new ids; the ids of
            // the memory, its ports and the replaced values are those of the input.
            for e in &mut evidence.mems[first..] {
                e.reg = remap.after_op(e.reg);
                for (_, _, new) in &mut e.reads {
                    *new = remap.after(*new);
                }
                for (_, op) in &mut e.made {
                    *op = remap.after_op(*op);
                }
            }
            if cfg.evidence {
                evidence.remaps.insert(m.raw(), remap);
            }
        }
        if let Some(d) = check_stage(&out, Stage::MemoryMap).into_iter().next() {
            return Err(d);
        }
        subject.ir = out;
        self.counts = counts;
        Ok(evidence)
    }
}
