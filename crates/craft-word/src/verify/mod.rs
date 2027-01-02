//! The Word IR verifier.
//!
//! [`verify`] checks the invariants of a [`WordIr`] and reports every violation as a
//! diagnostic. It never panics on a broken value: it reads each reference through a range
//! check. The diagnostics are sorted by code, object kind and ID, so a report is the same on
//! every run.

use std::collections::BTreeMap;

use craft_api::diag::{Diagnostic, Location, Severity};
use craft_db::tables::DpRegionTable;

use crate::codes::{
    WRD0101, WRD0102, WRD0103, WRD0105, WRD0106, WRD0107, WRD0108, WRD0109, WRD0112, WRD0113,
    WRD0116, WRD0117, WRD0118, WRD0119, WRD0120, WRD0121, WRD0131, WRD0142, WRD0143, WRD0150,
    WRD0151, WRD0152, WRD0153, WRD0154, WRD0155, WRD0156, WRD0157, WRD0158, WRD0165,
};
use crate::ids::{MAX_WIDTH, OpId, StrId};
use crate::ir::{PORT_VECTOR, REG_KEEP, Role, WordIr, check_reg_flags};
use crate::op::{OpKind, Pred};

mod bitcycle;
mod cycle;
mod onehot;
mod stage;
mod wires;

pub use cycle::{PortReads, RegReads, port_reads};
pub use onehot::{OneHot, OneHotProver, SelectDecode, StructuralProver, select_decode_under};
pub use stage::{Stage, check_stage, check_undef_single_use};

/// What the verifier uses.
pub struct VerifyOptions<'a> {
    /// The conflict budget of one one-hot proof.
    pub onehot_conflicts: u64,
    /// The one-hot prover.
    pub prover: &'a dyn OneHotProver,
}

impl VerifyOptions<'static> {
    /// Options with the [`StructuralProver`].
    #[must_use]
    pub fn structural(onehot_conflicts: u64) -> Self {
        VerifyOptions {
            onehot_conflicts,
            prover: &StructuralProver,
        }
    }
}

/// The result of [`verify`].
#[derive(Debug, Default)]
pub struct Report {
    /// The diagnostics, sorted by code, object kind and ID.
    pub diags: Vec<Diagnostic>,
    /// The `onehot_mux` ops whose select is assumed one-hot, in ID order.
    pub assumed: Vec<OpId>,
}

impl Report {
    /// Whether no diagnostic is an error.
    #[must_use]
    pub fn is_ok(&self) -> bool {
        self.diags.iter().all(|d| d.severity() != Severity::Error)
    }
}

/// The kind of object a diagnostic is about, for sorting.
#[derive(Copy, Clone)]
pub(crate) enum Obj {
    Module = 0,
    Op = 1,
    Value = 2,
}

/// Collects diagnostics.
#[derive(Default)]
pub(crate) struct Sink {
    items: Vec<(u8, u32, Diagnostic)>,
}

impl Sink {
    fn push(&mut self, kind: Obj, id: u32, d: Diagnostic) {
        self.items.push((kind as u8, id, d));
    }

    /// Sorted by code, then object kind, then ID. The sort is stable.
    fn finish(mut self) -> Vec<Diagnostic> {
        self.items.sort_by(|a, b| {
            a.2.code()
                .as_str()
                .cmp(b.2.code().as_str())
                .then(a.0.cmp(&b.0))
                .then(a.1.cmp(&b.1))
        });
        self.items.into_iter().map(|i| i.2).collect()
    }
}

/// Read-only views shared by the passes.
pub(crate) struct Ctx<'a> {
    pub(crate) ir: &'a WordIr,
    pub(crate) mods: u32,
    pub(crate) ops: u32,
    pub(crate) values: u32,
    /// The live ops of each module in ID order.
    pub(crate) ops_by_module: Vec<Vec<u32>>,
    /// The live input ops of each module in port order.
    pub(crate) inputs: Vec<Vec<u32>>,
    /// The live output ops of each module in port order.
    pub(crate) outputs: Vec<Vec<u32>>,
}

impl<'a> Ctx<'a> {
    fn new(ir: &'a WordIr) -> Self {
        let mods = ir.modules_alive.len();
        let ops = ir.ops_alive.len();
        let n = mods as usize;
        let mut ctx = Ctx {
            ir,
            mods,
            ops,
            values: ir.values_op.len(),
            ops_by_module: vec![Vec::new(); n],
            inputs: vec![Vec::new(); n],
            outputs: vec![Vec::new(); n],
        };
        for o in 0..ops {
            let m = *ir.ops_module.get(o);
            if !*ir.ops_alive.get(o) || !ctx.module_alive(m) {
                continue;
            }
            ctx.ops_by_module[m as usize].push(o);
            match *ir.ops_kind.get(o) {
                OpKind::Input => ctx.inputs[m as usize].push(o),
                OpKind::Output => ctx.outputs[m as usize].push(o),
                _ => {}
            }
        }
        ctx
    }

    /// A context that holds the ops of the modules in `mods` only, read through the module
    /// index; the other modules look empty. For a consumer of a verified IR.
    pub(crate) fn for_modules(ir: &'a WordIr, mods: &[u32]) -> Self {
        let n = ir.modules_alive.len() as usize;
        let mut ctx = Ctx {
            ir,
            mods: ir.modules_alive.len(),
            ops: ir.ops_alive.len(),
            values: ir.values_op.len(),
            ops_by_module: vec![Vec::new(); n],
            inputs: vec![Vec::new(); n],
            outputs: vec![Vec::new(); n],
        };
        for &m in mods {
            for o in ir.ops_of(crate::ids::WModuleId::new(m)) {
                let o = o.raw();
                ctx.ops_by_module[m as usize].push(o);
                match *ir.ops_kind.get(o) {
                    OpKind::Input => ctx.inputs[m as usize].push(o),
                    OpKind::Output => ctx.outputs[m as usize].push(o),
                    _ => {}
                }
            }
        }
        ctx
    }

    pub(crate) fn module_alive(&self, m: u32) -> bool {
        m < self.mods && *self.ir.modules_alive.get(m)
    }

    /// Whether `m` is a library module.
    pub(crate) fn is_library(&self, m: u32) -> bool {
        m < self.mods && *self.ir.modules_library.get(m)
    }

    /// The name of a module, or `None` when `m` or its name is out of range.
    fn valid_module_name(&self, m: u32) -> Option<&'a str> {
        if m >= self.mods {
            return None;
        }
        let s = *self.ir.modules_name.get(m);
        (s < self.ir.strings.len()).then(|| self.ir.str(StrId::new(s)))
    }

    /// The name of a module for a message: its ID when it has no valid name (`check_modules`
    /// reports that).
    pub(crate) fn module_name(&self, m: u32) -> String {
        self.valid_module_name(m)
            .map_or_else(|| format!("wmod#{m}"), str::to_owned)
    }

    /// The operands of an op, or `None` when its range leaves the pool.
    pub(crate) fn args_of(&self, o: u32) -> Option<Vec<u32>> {
        let [start, count] = *self.ir.ops_args.get(o);
        let end = u64::from(start) + u64::from(count);
        if end > u64::from(self.ir.args_value.len()) {
            return None;
        }
        Some(
            (start..start + count)
                .map(|i| *self.ir.args_value.get(i))
                .collect(),
        )
    }

    /// The result range of an op, cut to the value table.
    pub(crate) fn results_of(&self, o: u32) -> std::ops::Range<u32> {
        let [first, count] = *self.ir.ops_results.get(o);
        let end = first.saturating_add(count).min(self.values);
        first.min(end)..end
    }

    /// The width of value `v` when it is a live value of module `module`.
    fn operand(&self, module: u32, v: u32) -> Result<u32, String> {
        if v >= self.values {
            return Err(format!("wval#{v} does not exist"));
        }
        let op = *self.ir.values_op.get(v);
        if op >= self.ops || !*self.ir.ops_alive.get(op) {
            return Err(format!("wval#{v} belongs to a missing or killed op"));
        }
        let vm = *self.ir.ops_module.get(op);
        if vm != module {
            return Err(format!(
                "wval#{v} belongs to wmod#{vm}, not to wmod#{module}"
            ));
        }
        Ok(*self.ir.values_width.get(v))
    }

    /// Whether value `v` is the result of a `memory` op; `v` is in range.
    pub(crate) fn is_memory_value(&self, v: u32) -> bool {
        let op = *self.ir.values_op.get(v);
        op < self.ops && *self.ir.ops_kind.get(op) == OpKind::Memory
    }

    /// The element width of value `v` (0 for an integer); `v` is in range.
    pub(crate) fn elem(&self, v: u32) -> u32 {
        *self.ir.values_elem.get(v)
    }

    /// Adds module and op to a diagnostic: the payload, and the span as the location.
    pub(crate) fn about_op(&self, d: Diagnostic, o: u32) -> Diagnostic {
        let ir = self.ir;
        let op = OpId::new(o);
        let m = *ir.ops_module.get(o);
        let mut d = d.with_payload(serde_json::json!({
            "module": self.module_name(m),
            "op": o,
        }));
        if let Some(s) = span_of(ir, op) {
            d = d.at(s);
        }
        d
    }

    fn fault(&self, sink: &mut Sink, o: u32, code: craft_api::diag::Code, msg: String) {
        sink.push(Obj::Op, o, self.about_op(Diagnostic::new(code, msg), o));
    }
}

/// The span of an op as a location, when it has one that names a string.
fn span_of(ir: &WordIr, op: OpId) -> Option<Location> {
    let file = *ir.ops_span_file.get(op.raw());
    if file >= ir.strings.len() {
        return None;
    }
    let [start, end] = *ir.ops_span.get(op.raw());
    Some(Location::Span {
        file: ir.str(StrId::new(file)).to_owned(),
        start: start.into(),
        end: end.into(),
    })
}

/// Checks the invariants of a Word IR.
///
/// `dp_regions` is the region table of the design. For a golden value a region tag only has
/// to be in range, because a frozen copy may name a region that was dissolved later.
#[must_use]
pub fn verify(ir: &WordIr, dp_regions: &DpRegionTable, opts: &VerifyOptions<'_>) -> Report {
    let ctx = Ctx::new(ir);
    let mut sink = Sink::default();
    check_modules(&ctx, &mut sink);
    check_drivers(&ctx, &mut sink);
    check_order(&ctx, &mut sink);
    for o in 0..ctx.ops {
        if *ir.ops_alive.get(o) {
            check_op(&ctx, &mut sink, o);
        }
    }
    check_ports(&ctx, &mut sink);
    check_seq_names(&ctx, &mut sink);
    check_memories(&ctx, &mut sink);
    check_memory_names(&ctx, &mut sink);
    check_library(&ctx, &mut sink);
    check_regions(&ctx, dp_regions, &mut sink);
    check_anchors(&ctx, &mut sink);
    wires::check(&ctx, &mut sink);
    cycle::check(&ctx, &mut sink);
    let assumed = onehot::check(&ctx, opts, &mut sink);
    Report {
        diags: sink.finish(),
        assumed,
    }
}

/// The `StrId` a module holds as its name.
fn ir_name_id(ctx: &Ctx<'_>, m: u32) -> u32 {
    *ctx.ir.modules_name.get(m)
}

/// Live module names are valid strings and unique.
fn check_modules(ctx: &Ctx<'_>, sink: &mut Sink) {
    let mut seen: BTreeMap<String, u32> = BTreeMap::new();
    for m in 0..ctx.mods {
        if !ctx.module_alive(m) {
            continue;
        }
        let Some(name) = ctx.valid_module_name(m) else {
            sink.push(
                Obj::Module,
                m,
                Diagnostic::new(
                    WRD0117,
                    format!(
                        "the name of wmod#{m} is wstr#{}, outside the {} strings",
                        ir_name_id(ctx, m),
                        ctx.ir.strings.len()
                    ),
                )
                .with_payload(serde_json::json!({"module": m})),
            );
            continue;
        };
        let name = name.to_owned();
        if let Some(first) = seen.get(&name) {
            sink.push(
                Obj::Module,
                m,
                Diagnostic::new(
                    WRD0112,
                    format!("wmod#{m} has the name {name:?} of wmod#{first}"),
                )
                .with_payload(serde_json::json!({"module": name})),
            );
        } else {
            seen.insert(name, m);
        }
    }
}

/// Every value has one driver: the op in `values.op` lists it in its results, and no other
/// live op does.
fn check_drivers(ctx: &Ctx<'_>, sink: &mut Sink) {
    let ir = ctx.ir;
    let mut covered = vec![0u8; ctx.values as usize];
    for o in 0..ctx.ops {
        if !*ir.ops_alive.get(o) {
            continue;
        }
        let [first, count] = *ir.ops_results.get(o);
        if u64::from(first) + u64::from(count) > u64::from(ctx.values) {
            ctx.fault(
                sink,
                o,
                WRD0113,
                format!(
                    "wop#{o} has results {first}+{count} outside the {} values",
                    ctx.values
                ),
            );
        }
        for r in ctx.results_of(o) {
            let c = &mut covered[r as usize];
            *c = c.saturating_add(1);
            if *ir.values_op.get(r) != o {
                ctx.fault(
                    sink,
                    o,
                    WRD0113,
                    format!(
                        "wval#{r} is a result of wop#{o}, but its op is wop#{}",
                        ir.values_op.get(r)
                    ),
                );
            }
        }
    }
    for v in 0..ctx.values {
        let op = *ir.values_op.get(v);
        if op >= ctx.ops {
            sink.push(
                Obj::Value,
                v,
                Diagnostic::new(WRD0113, format!("wval#{v} names the missing op wop#{op}")),
            );
        } else if *ir.ops_alive.get(op) && covered[v as usize] != 1 {
            let n = covered[v as usize];
            sink.push(
                Obj::Value,
                v,
                ctx.about_op(
                    Diagnostic::new(
                        WRD0113,
                        format!("wval#{v} is in the results of {n} live ops, not one"),
                    ),
                    op,
                ),
            );
        }
    }
}

/// The result ranges follow the op order without gaps, and port indices count from 0 per
/// direction in op order.
fn check_order(ctx: &Ctx<'_>, sink: &mut Sink) {
    let ir = ctx.ir;
    let mut cursor: u64 = 0;
    for o in 0..ctx.ops {
        let [first, count] = *ir.ops_results.get(o);
        if u64::from(first) != cursor {
            ctx.fault(
                sink,
                o,
                WRD0108,
                format!(
                    "results of wop#{o} start at wval#{first}, the next free value is wval#{cursor}"
                ),
            );
        }
        cursor = u64::from(first) + u64::from(count);
    }
    if cursor != u64::from(ctx.values) {
        sink.push(
            Obj::Value,
            ctx.values,
            Diagnostic::new(
                WRD0108,
                format!(
                    "the results of the ops end at wval#{cursor}, there are {} values",
                    ctx.values
                ),
            ),
        );
    }
    let mut next = vec![[0u32; 2]; ctx.mods as usize];
    for o in 0..ctx.ops {
        let dir = match *ir.ops_kind.get(o) {
            OpKind::Input => 0,
            OpKind::Output => 1,
            _ => continue,
        };
        let m = *ir.ops_module.get(o);
        if m >= ctx.mods {
            continue;
        }
        if !*ir.ops_alive.get(o) {
            ctx.fault(
                sink,
                o,
                WRD0120,
                format!("port wop#{o} is killed, input i must stay operand i of an instance"),
            );
        }
        let want = next[m as usize][dir];
        next[m as usize][dir] += 1;
        let flagged = ir.ops_attr.get(o)[1];
        let got = flagged & !PORT_VECTOR;
        if flagged & PORT_VECTOR != 0 && port_bits(ir, o) != 1 {
            ctx.fault(
                sink,
                o,
                WRD0109,
                format!("wop#{o} has the vector mark of a one-bit port and is not one bit wide"),
            );
        }
        if got != want {
            ctx.fault(
                sink,
                o,
                WRD0108,
                format!("wop#{o} has port index {got}, its place in the order of its direction is {want}"),
            );
        }
    }
}

/// The width of the port op `o` in bits: its result, or the width of its driver.
fn port_bits(ir: &WordIr, o: u32) -> u32 {
    let op = OpId::new(o);
    let results = ir.op_results(op);
    if let Some(r) = results.clone().next() {
        return ir.value_width(crate::ids::ValueId::new(r));
    }
    ir.op_args(op).first().map_or(0, |v| ir.value_width(*v))
}

/// Port names of one module are unique among its live ports.
fn check_ports(ctx: &Ctx<'_>, sink: &mut Sink) {
    let ir = ctx.ir;
    for m in 0..ctx.mods {
        let mut seen: BTreeMap<&str, u32> = BTreeMap::new();
        let ports = ctx.inputs[m as usize]
            .iter()
            .chain(&ctx.outputs[m as usize])
            .copied()
            .collect::<std::collections::BTreeSet<u32>>();
        for o in ports {
            let s = ir.ops_attr.get(o)[0];
            if s >= ir.strings.len() {
                // check_op reports the string.
                continue;
            }
            let name = ir.str(StrId::new(s));
            if let Some(first) = seen.get(name) {
                ctx.fault(
                    sink,
                    o,
                    WRD0105,
                    format!("port name {name:?} of wop#{o} is already the name of wop#{first}"),
                );
            } else {
                seen.insert(name, o);
            }
        }
    }
}

/// The registers, latches and clock gates of one module have names that name exactly their
/// bits, and no two of them name the same bit.
fn check_seq_names(ctx: &Ctx<'_>, sink: &mut Sink) {
    let ir = ctx.ir;
    for m in 0..ctx.mods {
        let mut seen = crate::seqname::Overlaps::new();
        for &o in &ctx.ops_by_module[m as usize] {
            if !matches!(
                *ir.ops_kind.get(o),
                OpKind::Reg | OpKind::Latch | OpKind::ClockGate
            ) {
                continue;
            }
            let s = ir.ops_attr.get(o)[1];
            if s >= ir.strings.len() {
                ctx.fault(
                    sink,
                    o,
                    WRD0121,
                    format!("the name of wop#{o} is not a string of the pool"),
                );
                continue;
            }
            let name = ir.str(StrId::new(s));
            let [first, _] = *ir.ops_results.get(o);
            let width = if first < ir.values_width.len() {
                *ir.values_width.get(first)
            } else {
                0
            };
            if name.is_empty() {
                ctx.fault(sink, o, WRD0121, format!("wop#{o} has no name"));
            } else if width != 0 && crate::seqname::bit_count(name) != Some(u64::from(width)) {
                ctx.fault(
                    sink,
                    o,
                    WRD0121,
                    format!("the name {name:?} of wop#{o} does not name its {width} bits"),
                );
            } else if let Some(first) = seen.add(name, o) {
                ctx.fault(
                    sink,
                    o,
                    WRD0121,
                    format!(
                        "the name {name:?} of wop#{o} names a bit that the name of wop#{first} names too"
                    ),
                );
            }
        }
    }
}

/// What the check of the write ports of one memory has seen: the first port, its clock, and the
/// last port with its priority.
type PortSeen = (u32, u32, Option<(u32, u32)>);

/// The name of a memory names exactly its `N * W` bits and shares no bit with the name of another
/// memory (other than the same name, which `WRD0153` reports), register, latch or clock gate of
/// its module. One diagnostic for each fault: an empty name is `WRD0153` only, and two registers
/// that share a bit are `WRD0121` only.
fn check_memory_names(ctx: &Ctx<'_>, sink: &mut Sink) {
    let ir = ctx.ir;
    for m in 0..ctx.mods {
        let mut seen = crate::seqname::Overlaps::new();
        let mut memories: BTreeMap<&str, u32> = BTreeMap::new();
        for &o in &ctx.ops_by_module[m as usize] {
            let kind = *ir.ops_kind.get(o);
            if !matches!(
                kind,
                OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Memory
            ) {
                continue;
            }
            let s = ir.ops_attr.get(o)[1];
            if s >= ir.strings.len() {
                continue;
            }
            let name = ir.str(StrId::new(s));
            let [first, _] = *ir.ops_results.get(o);
            let width = if first < ir.values_width.len() {
                *ir.values_width.get(first)
            } else {
                0
            };
            let is_memory = kind == OpKind::Memory;
            if name.is_empty() || width == 0 {
                continue;
            }
            if crate::seqname::bit_count(name) != Some(u64::from(width)) {
                if is_memory {
                    ctx.fault(
                        sink,
                        o,
                        WRD0158,
                        format!("the name {name:?} of wop#{o} does not name its {width} bits"),
                    );
                }
                continue;
            }
            // The same name on two memories is `WRD0153`.
            if is_memory && memories.insert(name, o).is_some() {
                continue;
            }
            if let Some(other) = seen.add(name, o)
                && (is_memory || *ir.ops_kind.get(other) == OpKind::Memory)
            {
                ctx.fault(
                    sink,
                    o,
                    WRD0158,
                    format!(
                        "the name {name:?} of wop#{o} names a bit that the name of wop#{other} names too"
                    ),
                );
            }
        }
    }
}

/// The memories of one module have names that are not empty and not shared, and the write ports
/// of one memory have one clock.
fn check_memories(ctx: &Ctx<'_>, sink: &mut Sink) {
    let ir = ctx.ir;
    for m in 0..ctx.mods {
        let mut names: BTreeMap<&str, u32> = BTreeMap::new();
        // Per memory value: the first write port, its clock, and the last port with its priority.
        let mut clocks: BTreeMap<u32, PortSeen> = BTreeMap::new();
        for &o in &ctx.ops_by_module[m as usize] {
            match *ir.ops_kind.get(o) {
                OpKind::Memory => {
                    let s = ir.ops_attr.get(o)[1];
                    let name = ir.str(StrId::new(s));
                    if name.is_empty() {
                        ctx.fault(sink, o, WRD0153, format!("wop#{o} has no name"));
                    } else if let Some(first) = names.insert(name, o) {
                        ctx.fault(
                            sink,
                            o,
                            WRD0153,
                            format!("the name {name:?} of wop#{o} is the name of wop#{first}"),
                        );
                    }
                }
                OpKind::WritePort => {
                    let Some(args) = ctx.args_of(o) else { continue };
                    let ok = |i: usize| args.get(i).is_some_and(|v| *v < ctx.values);
                    if !ok(0) || !ok(1) || !ctx.is_memory_value(args[0]) {
                        continue;
                    }
                    let prio = ir.ops_attr.get(o)[0];
                    let seen = clocks.entry(args[0]).or_insert((o, args[1], None));
                    let first = (seen.0, seen.1);
                    if let Some((last_op, last_prio)) = seen.2
                        && prio <= last_prio
                    {
                        ctx.fault(
                            sink,
                            o,
                            WRD0155,
                            format!(
                                "wop#{o} writes wval#{} with the priority {prio}, and wop#{last_op}, before it, has {last_prio}",
                                args[0]
                            ),
                        );
                    }
                    seen.2 = Some((o, prio));
                    if first.1 != args[1] {
                        ctx.fault(
                            sink,
                            o,
                            WRD0152,
                            format!(
                                "wop#{o} writes wval#{} at the clock wval#{}, and wop#{} writes it at wval#{}",
                                args[0], args[1], first.0, first.1
                            ),
                        );
                    }
                }
                _ => {}
            }
        }
    }
}

/// A library module holds ports only.
fn check_library(ctx: &Ctx<'_>, sink: &mut Sink) {
    for m in 0..ctx.mods {
        if !ctx.is_library(m) {
            continue;
        }
        for &o in &ctx.ops_by_module[m as usize] {
            let kind = *ctx.ir.ops_kind.get(o);
            if kind == OpKind::Output
                && let Some(args) = ctx.args_of(o)
            {
                // The operands are inputs of the module, each once and in input order.
                let mut last: Option<u32> = None;
                for a in args {
                    let producer = (a < ctx.values).then(|| *ctx.ir.values_op.get(a));
                    let input = producer.is_some_and(|p| {
                        p < ctx.ops
                            && *ctx.ir.ops_kind.get(p) == OpKind::Input
                            && *ctx.ir.ops_module.get(p) == m
                    });
                    if !input || last.is_some_and(|l| l >= a) {
                        ctx.fault(
                            sink,
                            o,
                            WRD0119,
                            format!(
                                "the output wop#{o} of library module {} depends on wval#{a}, which is not an input after the previous one",
                                ctx.module_name(m)
                            ),
                        );
                    }
                    last = Some(a);
                }
            }
            if !matches!(kind, OpKind::Input | OpKind::Output) {
                ctx.fault(
                    sink,
                    o,
                    WRD0118,
                    format!(
                        "library module body: {} in the library module {}",
                        kind.name(),
                        ctx.module_name(m)
                    ),
                );
            }
        }
    }
}

/// Region tags: in range on every row, live (for a working value) and in one module on live
/// rows.
fn check_regions(ctx: &Ctx<'_>, table: &DpRegionTable, sink: &mut Sink) {
    let ir = ctx.ir;
    let mut home: BTreeMap<u32, u32> = BTreeMap::new();
    for o in 0..ctx.ops {
        let Some(r) = *ir.ops_dp_region.get(o) else {
            continue;
        };
        if r.raw() >= table.len() {
            ctx.fault(
                sink,
                o,
                WRD0107,
                format!(
                    "{r} of wop#{o} is outside the region table of {} rows",
                    table.len()
                ),
            );
            continue;
        }
        if !*ir.ops_alive.get(o) {
            continue;
        }
        if ir.role() == Role::Working && !table.is_alive(r) {
            ctx.fault(sink, o, WRD0107, format!("{r} of wop#{o} is dissolved"));
        }
        if ir.role() == Role::Golden {
            continue;
        }
        let m = *ir.ops_module.get(o);
        match home.get(&r.raw()) {
            Some(first) if *first != m => ctx.fault(
                sink,
                o,
                WRD0107,
                format!("{r} has ops in wmod#{first} and in wmod#{m}"),
            ),
            Some(_) => {}
            None => {
                home.insert(r.raw(), m);
            }
        }
    }
}

/// Anchors: only an op that is a source of undefined bits has one, and the key of an anchor is
/// unique among the live ops of a module.
fn check_anchors(ctx: &Ctx<'_>, sink: &mut Sink) {
    let ir = ctx.ir;
    let mut seen: BTreeMap<(u32, (u32, u32)), u32> = BTreeMap::new();
    for o in 0..ctx.ops {
        if !*ir.ops_alive.get(o) {
            continue;
        }
        let Some(a) = ir.op_anchor(OpId::new(o)) else {
            continue;
        };
        let kind = *ir.ops_kind.get(o);
        if !matches!(
            kind,
            OpKind::Undef | OpKind::ArrayGet | OpKind::ReadPort | OpKind::Shiftx
        ) {
            ctx.fault(
                sink,
                o,
                WRD0156,
                format!("wop#{o} is a {} and has the anchor {a}", kind.name()),
            );
            continue;
        }
        let m = *ir.ops_module.get(o);
        let w = a.words();
        if let Some(first) = seen.insert((m, (w[0], w[1])), o) {
            ctx.fault(
                sink,
                o,
                WRD0157,
                format!("wop#{o} and wop#{first} of wmod#{m} have the anchor {a}"),
            );
        }
    }
}

/// The number of operands of a kind: `(min, max)`. `None` for `reg` and `inst`.
fn arity(kind: OpKind) -> Option<(usize, usize)> {
    Some(match kind {
        OpKind::Input | OpKind::Const | OpKind::Undef | OpKind::Memory => (0, 0),
        OpKind::WritePort => (6, 6),
        OpKind::ArrayCreate => (1, usize::MAX),
        OpKind::Output
        | OpKind::Neg
        | OpKind::Not
        | OpKind::AndR
        | OpKind::OrR
        | OpKind::XorR
        | OpKind::Extract
        | OpKind::Replicate
        | OpKind::Zext
        | OpKind::Freeze
        | OpKind::Bitcast
        | OpKind::Sext => (1, 1),
        OpKind::Add | OpKind::And | OpKind::Or | OpKind::Xor | OpKind::Concat => (2, usize::MAX),
        OpKind::Sub
        | OpKind::Mul
        | OpKind::DivU
        | OpKind::DivS
        | OpKind::ModU
        | OpKind::ModS
        | OpKind::Shl
        | OpKind::ShrU
        | OpKind::ShrS
        | OpKind::Icmp
        | OpKind::Tristate
        | OpKind::ArrayGet
        | OpKind::Shiftx
        | OpKind::ReadPort
        | OpKind::Latch => (2, 2),
        OpKind::Mux | OpKind::ClockGate | OpKind::ArrayInject => (3, 3),
        OpKind::OnehotMux => (3, usize::MAX),
        OpKind::Reg | OpKind::Inst | OpKind::Macc => return None,
    })
}

/// The local rules of one live op: operand count, operands, widths and attribute.
#[allow(clippy::too_many_lines, reason = "one arm per op form")]
fn check_op(ctx: &Ctx<'_>, sink: &mut Sink, o: u32) {
    let ir = ctx.ir;
    let kind = *ir.ops_kind.get(o);
    let module = *ir.ops_module.get(o);
    if !ctx.module_alive(module) {
        ctx.fault(
            sink,
            o,
            WRD0103,
            format!("wop#{o} belongs to the missing or dead wmod#{module}"),
        );
        return;
    }
    let Some(args) = ctx.args_of(o) else {
        ctx.fault(
            sink,
            o,
            WRD0103,
            format!("the operands of wop#{o} are outside the operand pool"),
        );
        return;
    };
    let attr = *ir.ops_attr.get(o);

    // The operand count.
    let mut flags_ok = true;
    if kind == OpKind::Reg
        && let Err(d) = check_reg_flags(attr[0])
    {
        sink.push(Obj::Op, o, ctx.about_op(d, o));
        flags_ok = false;
    }
    if kind == OpKind::Latch && attr[0] & !REG_KEEP != 0 {
        ctx.fault(
            sink,
            o,
            WRD0109,
            format!("latch flags {:#b} set a bit other than keep", attr[0]),
        );
    }
    let library = ctx.is_library(module);
    let count_rule = match kind {
        OpKind::Output if library => None,
        OpKind::Reg if flags_ok => {
            let n = 2 + (attr[0] & 1) as usize + 2 * ((attr[0] >> 1) & 1) as usize;
            Some((n, n))
        }
        OpKind::Reg | OpKind::Inst => None,
        _ => arity(kind),
    };
    if let Some((min, max)) = count_rule
        && (args.len() < min || args.len() > max)
    {
        let want = if min == max {
            format!("exactly {min}")
        } else {
            format!("at least {min}")
        };
        ctx.fault(
            sink,
            o,
            WRD0102,
            format!(
                "{} takes {want} operands, wop#{o} has {}",
                kind.name(),
                args.len()
            ),
        );
        return;
    }

    // The terms of a macc and their operands.
    let macc_terms = if kind == OpKind::Macc {
        let Some(raw) = ir.macc_raw(OpId::new(o)) else {
            ctx.fault(
                sink,
                o,
                WRD0109,
                format!(
                    "word.macc: the attribute words {} and {} are not a range of valid terms of the constant pool",
                    attr[0], attr[1]
                ),
            );
            return;
        };
        let want: usize = raw.iter().map(|t| t.operands()).sum();
        if want != args.len() {
            ctx.fault(
                sink,
                o,
                WRD0102,
                format!(
                    "word.macc with {} terms takes {want} operands, wop#{o} has {}",
                    raw.len(),
                    args.len()
                ),
            );
            return;
        }
        if ir.role() == Role::Golden {
            ctx.fault(
                sink,
                o,
                WRD0165,
                format!("word.macc wop#{o} is in a frozen copy"),
            );
        }
        raw
    } else {
        Vec::new()
    };

    // The operands.
    let widths: Vec<Option<u32>> = args
        .iter()
        .map(|a| match ctx.operand(module, *a) {
            Ok(w) => Some(w),
            Err(msg) => {
                ctx.fault(sink, o, WRD0103, format!("operand of wop#{o}: {msg}"));
                None
            }
        })
        .collect();
    let all_widths: Option<Vec<u32>> = widths.iter().copied().collect();

    // The results.
    let res = ctx.results_of(o);
    let [_, declared] = *ir.ops_results.get(o);
    let result_count = declared as usize;
    let want_results = match kind {
        OpKind::Output if library => Some(1),
        OpKind::Output | OpKind::WritePort => Some(0),
        OpKind::Inst => None,
        _ => Some(1),
    };
    let mut rw = None;
    if kind == OpKind::Output && result_count != want_results.unwrap_or(result_count) {
        ctx.fault(
            sink,
            o,
            WRD0119,
            format!(
                "an output of {} module {} has {result_count} results, not {}",
                if library {
                    "the library"
                } else {
                    "the ordinary"
                },
                ctx.module_name(module),
                want_results.unwrap_or(0)
            ),
        );
    } else if let Some(want) = want_results {
        if result_count != want {
            ctx.fault(
                sink,
                o,
                WRD0116,
                format!("{} has {result_count} results, not {want}", kind.name()),
            );
        } else if want == 1 && !res.is_empty() {
            rw = Some(*ir.values_width.get(res.start));
        }
    }
    for r in res.clone() {
        let w = *ir.values_width.get(r);
        if !(1..=MAX_WIDTH).contains(&w) {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!(
                    "{}: width {w} of wval#{r} is not between 1 and {MAX_WIDTH}",
                    kind.name()
                ),
            );
            rw = None;
        }
    }

    // Attributes that need no operand.
    match kind {
        OpKind::Input | OpKind::Output if attr[0] >= ir.strings.len() => {
            ctx.fault(
                sink,
                o,
                WRD0117,
                format!(
                    "the port name of wop#{o} is wstr#{}, outside the {} strings",
                    attr[0],
                    ir.strings.len()
                ),
            );
        }
        OpKind::Const => check_const(ctx, sink, o, rw),
        OpKind::Inst => check_inst(ctx, sink, o, &args, &widths),
        OpKind::OnehotMux if attr[0] > 1 || attr[1] != 0 => {
            ctx.fault(
                sink,
                o,
                WRD0131,
                format!(
                    "word.onehot_mux: the attribute words are {} and {}, not 0 or 1 and 0",
                    attr[0], attr[1]
                ),
            );
        }
        _ => {}
    }

    // The width rules.
    let Some(w) = all_widths else {
        return;
    };
    for (i, a) in args.iter().enumerate() {
        if ctx.is_memory_value(*a) && !(crate::ir::takes_memory(kind) && i == 0) {
            ctx.fault(
                sink,
                o,
                WRD0150,
                format!(
                    "{}: operand {i} wval#{a} is the value of a memory, which only a port op reads, as its first operand",
                    kind.name()
                ),
            );
        }
    }
    check_types(ctx, sink, o, &args, &w, rw);
    check_memory_ops(ctx, sink, o, &args, &w, rw);
    let name = kind.name();
    let r = rw.unwrap_or(0);
    let has_result = rw.is_some();
    match kind {
        OpKind::Add
        | OpKind::And
        | OpKind::Or
        | OpKind::Xor
        | OpKind::Sub
        | OpKind::Mul
        | OpKind::DivU
        | OpKind::DivS
        | OpKind::ModU
        | OpKind::ModS
        | OpKind::Shl
        | OpKind::ShrU
        | OpKind::ShrS
        | OpKind::Neg
        | OpKind::Not
            if has_result && (w.iter().any(|x| *x != w[0]) || w[0] != r) =>
        {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!("{name}: operand widths {w:?}, result width {r}"),
            );
        }
        OpKind::Concat
            if has_result && w.iter().map(|x| u64::from(*x)).sum::<u64>() != u64::from(r) =>
        {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!("{name}: operand widths {w:?}, result width {r}"),
            );
        }
        OpKind::AndR | OpKind::OrR | OpKind::XorR if has_result && r != 1 => {
            ctx.fault(sink, o, WRD0101, format!("{name}: result width {r}, not 1"));
        }
        OpKind::Icmp => {
            if has_result && (w[0] != w[1] || r != 1) {
                ctx.fault(
                    sink,
                    o,
                    WRD0101,
                    format!("{name}: operand widths {w:?}, result width {r}"),
                );
            }
            if Pred::from_code(attr[0]).is_none() {
                ctx.fault(
                    sink,
                    o,
                    WRD0109,
                    format!("{name}: predicate {} is unknown", attr[0]),
                );
            }
        }
        OpKind::Shiftx if has_result && r == 0 => {
            ctx.fault(sink, o, WRD0101, format!("{name}: the result has no bits"));
        }
        OpKind::Extract if has_result && u64::from(attr[0]) + u64::from(r) > u64::from(w[0]) => {
            ctx.fault(
                sink,
                o,
                WRD0109,
                format!(
                    "{name}: bits {}+{r} are outside the {}-bit operand",
                    attr[0], w[0]
                ),
            );
        }
        OpKind::Replicate => {
            if attr[0] == 0 {
                ctx.fault(
                    sink,
                    o,
                    WRD0109,
                    format!("{name}: the count must be at least 1"),
                );
            } else if has_result && u64::from(w[0]) * u64::from(attr[0]) != u64::from(r) {
                ctx.fault(
                    sink,
                    o,
                    WRD0101,
                    format!(
                        "{name}: operand width {} times {} is not the result width {r}",
                        w[0], attr[0]
                    ),
                );
            }
        }
        OpKind::Zext | OpKind::Sext if has_result && r <= w[0] => {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!(
                    "{name}: result width {r} must exceed the operand width {}",
                    w[0]
                ),
            );
        }
        OpKind::Mux
            if has_result
                && (w[0] != 1
                    || w[1] != w[2]
                    || w[1] != r
                    || ctx.elem(args[1]) != ctx.elem(args[2])
                    || res
                        .clone()
                        .next()
                        .is_some_and(|x| ctx.elem(x) != ctx.elem(args[1]))) =>
        {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!("{name}: operand widths {w:?}, result width {r}"),
            );
        }
        OpKind::OnehotMux
            if has_result
                && (w[0] as usize != w.len() - 1
                    || w[1..].iter().any(|x| *x != w[1])
                    || w[1] != r) =>
        {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!("{name}: operand widths {w:?}, result width {r}"),
            );
        }
        OpKind::Tristate | OpKind::Latch if has_result && (w[0] != 1 || w[1] != r) => {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!("{name}: operand widths {w:?}, result width {r}"),
            );
        }
        OpKind::ClockGate if has_result && (w.iter().any(|x| *x != 1) || r != 1) => {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!("{name}: operand widths {w:?}, result width {r}"),
            );
        }
        OpKind::Macc if has_result => {
            let mut at = 0;
            let shapes: Vec<crate::macc::TermShape> = macc_terms
                .iter()
                .map(|t| {
                    let shape = crate::macc::TermShape {
                        ext: t.ext,
                        shift: t.shift,
                        wa: w[at],
                        wb: t.product.then(|| w[at + 1]),
                    };
                    at += t.operands();
                    shape
                })
                .collect();
            for (code, msg) in crate::macc::faults(r, &shapes) {
                ctx.fault(sink, o, code, msg);
            }
        }
        OpKind::Reg if flags_ok => check_reg(ctx, sink, o, &args, &w, rw, attr[0]),
        _ => {}
    }
}

/// The type rules: arrays only where an op takes them, the element width of every array
/// divides its width, and the rules of the array ops.
fn check_types(ctx: &Ctx<'_>, sink: &mut Sink, o: u32, args: &[u32], w: &[u32], rw: Option<u32>) {
    let ir = ctx.ir;
    let kind = *ir.ops_kind.get(o);
    let name = kind.name();
    let res = ctx.results_of(o);
    let res_elem = res.clone().next().map_or(0, |r| ctx.elem(r));
    let el: Vec<u32> = args.iter().map(|a| ctx.elem(*a)).collect();
    for r in res.clone() {
        let (width, e) = (*ir.values_width.get(r), ctx.elem(r));
        if e != 0 && !width.is_multiple_of(e) {
            ctx.fault(
                sink,
                o,
                WRD0143,
                format!(
                    "{name}: the element width {e} of wval#{r} does not divide its width {width}"
                ),
            );
            return;
        }
    }
    for (a, e) in args.iter().zip(&el) {
        let width = *ir.values_width.get(*a);
        if *e != 0 && !width.is_multiple_of(*e) {
            ctx.fault(
                sink,
                o,
                WRD0143,
                format!(
                    "{name}: the element width {e} of wval#{a} does not divide its width {width}"
                ),
            );
            return;
        }
    }
    let array_result = matches!(
        kind,
        OpKind::Const
            | OpKind::Memory
            | OpKind::ArrayCreate
            | OpKind::ArrayInject
            | OpKind::Bitcast
            | OpKind::Freeze
            | OpKind::Mux
            | OpKind::Reg
    );
    if !crate::ir::takes_arrays(kind) && el.iter().any(|e| *e != 0) {
        ctx.fault(
            sink,
            o,
            WRD0142,
            format!("{name}: an operand is an array, and this op reads integers only"),
        );
        return;
    }
    if !array_result && res_elem != 0 {
        ctx.fault(
            sink,
            o,
            WRD0142,
            format!("{name}: the result is an array, and this op makes integers only"),
        );
        return;
    }
    if kind == OpKind::Mux && el[0] != 0 {
        ctx.fault(sink, o, WRD0142, format!("{name}: the select is an array"));
        return;
    }
    if let Some(r) = rw {
        check_array_ops(ctx, sink, o, &el, res_elem, w, r);
    }
}

/// The rules of `memory`, `read_port` and `write_port`: the result type of a memory, and for a
/// port op the memory operand, the integer operands and the widths against the row width.
fn check_memory_ops(
    ctx: &Ctx<'_>,
    sink: &mut Sink,
    o: u32,
    args: &[u32],
    w: &[u32],
    rw: Option<u32>,
) {
    let kind = *ctx.ir.ops_kind.get(o);
    let name = kind.name();
    if kind == OpKind::Memory {
        if let Some(r) = ctx.results_of(o).next()
            && ctx.elem(r) == 0
        {
            ctx.fault(
                sink,
                o,
                WRD0154,
                format!(
                    "{name}: the result wval#{r} is an integer of {} bits, not an array of rows",
                    ctx.ir.values_width.get(r)
                ),
            );
        }
        return;
    }
    if !crate::ir::takes_memory(kind) {
        return;
    }
    if !ctx.is_memory_value(args[0]) {
        ctx.fault(
            sink,
            o,
            WRD0151,
            format!(
                "{name}: operand 0 wval#{} is not the value of a memory",
                args[0]
            ),
        );
        return;
    }
    let row = ctx.elem(args[0]);
    if args[1..]
        .iter()
        .any(|a| ctx.elem(*a) != 0 && !ctx.is_memory_value(*a))
    {
        ctx.fault(
            sink,
            o,
            WRD0142,
            format!("{name}: an address, clock, enable, data or mask is an array"),
        );
        return;
    }
    let bad = match kind {
        OpKind::ReadPort => rw.is_some_and(|r| r != row),
        _ => w[1] != 1 || w[3] != 1 || w[4] != row || w[5] != row,
    };
    if bad {
        ctx.fault(
            sink,
            o,
            WRD0101,
            format!(
                "{name}: operand widths {w:?} and result width {rw:?} against rows of {row} bits (a clock and an enable have 1 bit, data, mask and the result the row width)"
            ),
        );
    }
}

/// The rules of the array ops, `freeze` and `bitcast` on operand element widths `el`, operand
/// widths `w`, and a result of `r` bits with element width `res_elem`.
fn check_array_ops(
    ctx: &Ctx<'_>,
    sink: &mut Sink,
    o: u32,
    el: &[u32],
    res_elem: u32,
    w: &[u32],
    r: u32,
) {
    let kind = *ctx.ir.ops_kind.get(o);
    let name = kind.name();
    match kind {
        OpKind::Freeze | OpKind::Bitcast if w[0] != r => {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!("{name}: the operand has {} bits, the result {r}", w[0]),
            );
        }
        OpKind::Freeze if el[0] != res_elem => {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!("{name}: the operand and the result have different types"),
            );
        }
        OpKind::ArrayCreate => {
            if w.iter().any(|x| *x != w[0])
                || res_elem != w[0]
                || u64::from(r) != u64::from(w[0]) * w.len() as u64
            {
                ctx.fault(
                    sink,
                    o,
                    WRD0101,
                    format!("{name}: element widths {w:?}, result of {r} bits with elements of {res_elem}"),
                );
            }
        }
        OpKind::ArrayGet if el[0] == 0 || el[1] != 0 || r != el[0] || res_elem != 0 => {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!(
                    "{name}: the operands are an array and an integer index, the result is the element ({} and {} bit elements, result {r})",
                    el[0], el[1]
                ),
            );
        }
        OpKind::ArrayInject
            if el[0] == 0
                || el[1] != 0
                || el[2] != 0
                || w[2] != el[0]
                || w[0] != r
                || res_elem != el[0] =>
        {
            ctx.fault(
                sink,
                o,
                WRD0101,
                format!("{name}: the operands are an array, an integer index and an element of its element width; the result has the type of the array"),
            );
        }
        _ => {}
    }
}

/// The width rules and the reset rule of a register with valid flags.
fn check_reg(
    ctx: &Ctx<'_>,
    sink: &mut Sink,
    o: u32,
    args: &[u32],
    w: &[u32],
    rw: Option<u32>,
    flags: u32,
) {
    let controls: Vec<usize> = std::iter::once(0)
        .chain((flags & 1 != 0).then_some(2))
        .chain((flags & 2 != 0).then_some(2 + usize::from(flags & 1 != 0)))
        .collect();
    if controls.iter().any(|i| ctx.elem(args[*i]) != 0) {
        ctx.fault(
            sink,
            o,
            WRD0142,
            "word.reg: the clock, the enable or the reset signal is an array".to_owned(),
        );
        return;
    }
    let one = |i: usize| w[i] == 1;
    let res_elem = ctx.results_of(o).next().map_or(0, |r| ctx.elem(r));
    let mut ok = one(0) && rw.is_none_or(|r| w[1] == r) && ctx.elem(args[1]) == res_elem;
    let mut i = 2;
    if flags & 1 != 0 {
        ok &= one(i);
        i += 1;
    }
    if flags & 2 != 0 {
        ok &= one(i) && w[i + 1] == w[1] && ctx.elem(args[i + 1]) == res_elem;
        if flags & 4 != 0 {
            let v = args[i + 1];
            let producer = *ctx.ir.values_op.get(v);
            if *ctx.ir.ops_kind.get(producer) != OpKind::Const {
                ctx.fault(
                    sink,
                    o,
                    WRD0109,
                    format!(
                        "word.reg: the asynchronous reset value wval#{v} of wop#{o} is not the result of a word.const op"
                    ),
                );
            }
        }
    }
    if !ok {
        ctx.fault(
            sink,
            o,
            WRD0101,
            format!("word.reg: operand widths {w:?}, result width {rw:?}"),
        );
    }
}

/// The constant pool range and the zero high bits of a constant.
fn check_const(ctx: &Ctx<'_>, sink: &mut Sink, o: u32, width: Option<u32>) {
    let ir = ctx.ir;
    let [start, count] = *ir.ops_attr.get(o);
    if u64::from(start) + u64::from(count) > u64::from(ir.consts_words.len()) {
        ctx.fault(
            sink,
            o,
            WRD0109,
            format!("constant words {start}+{count} of wop#{o} are outside the pool"),
        );
        return;
    }
    let Some(w) = width else {
        return;
    };
    let need = w.div_ceil(32);
    if count != need {
        ctx.fault(
            sink,
            o,
            WRD0109,
            format!("a {w}-bit constant has {need} words, wop#{o} has {count}"),
        );
        return;
    }
    if w % 32 != 0 && count > 0 && *ir.consts_words.get(start + count - 1) >> (w % 32) != 0 {
        ctx.fault(
            sink,
            o,
            WRD0109,
            format!("the constant of wop#{o} has a bit set above its width of {w}"),
        );
    }
}

/// An instance matches its callee.
fn check_inst(ctx: &Ctx<'_>, sink: &mut Sink, o: u32, args: &[u32], widths: &[Option<u32>]) {
    let ir = ctx.ir;
    let callee = ir.ops_attr.get(o)[0];
    if !ctx.module_alive(callee) {
        ctx.fault(
            sink,
            o,
            WRD0106,
            format!("the callee wmod#{callee} of wop#{o} is not live"),
        );
        return;
    }
    let inputs = &ctx.inputs[callee as usize];
    let outputs = &ctx.outputs[callee as usize];
    let cname = ctx.module_name(callee);
    if args.len() == inputs.len() {
        for (i, (inp, w)) in inputs.iter().zip(widths).enumerate() {
            let r = ctx.results_of(*inp);
            let want = (!r.is_empty()).then(|| *ir.values_width.get(r.start));
            if let (Some(w), Some(want)) = (w, want)
                && *w != want
            {
                ctx.fault(
                    sink,
                    o,
                    WRD0106,
                    format!(
                        "wop#{o}: argument {i} has width {w}, the input of {cname} has width {want}"
                    ),
                );
            }
        }
    } else {
        ctx.fault(
            sink,
            o,
            WRD0106,
            format!(
                "wop#{o} has {} arguments, {cname} has {} inputs",
                args.len(),
                inputs.len()
            ),
        );
    }
    let [_, count] = *ir.ops_results.get(o);
    if count as usize != outputs.len() {
        ctx.fault(
            sink,
            o,
            WRD0106,
            format!(
                "wop#{o} has {count} results, {cname} has {} outputs",
                outputs.len()
            ),
        );
        return;
    }
    for (j, (r, out)) in ctx.results_of(o).zip(outputs).enumerate() {
        // The width of an output: its driver, or its own result in a library module.
        let src = if ctx.is_library(callee) {
            let r = ctx.results_of(*out);
            (!r.is_empty()).then_some(r.start)
        } else {
            ctx.args_of(*out).and_then(|a| a.first().copied())
        };
        let Some(src) = src else {
            continue;
        };
        if src < ctx.values {
            let want = *ir.values_width.get(src);
            let got = *ir.values_width.get(r);
            if got != want {
                ctx.fault(
                    sink,
                    o,
                    WRD0106,
                    format!("wop#{o}: result {j} has width {got}, the output of {cname} has width {want}"),
                );
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
