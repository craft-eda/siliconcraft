//! The Word IR as a target of the generic rewrite driver (`craft_pass::rewrite`), for the expand
//! passes.
//!
//! [`ExpandTarget`] expands the ops of one kind (`array_get` or `shiftx`) into terms over the values they
//! read. A site is a chunk of ops of one module, cut by cost (entries times width, [`crate::expand_array_get::CHUNK`]), so
//! the chunks are of equal weight and the cut does not depend on the thread count; a window is
//! the chunk read into [`Item`]s; a replacement is the terms built for each of its ops. The layout is
//! `Disjoint`: a window reads only the ops it replaces and the values they read.
//!
//! Serial: the seeds (one scan of each module, in parallel across modules, merged in module
//! order), the splice (in seed order: each op adds the ops of its terms
//! to its module, interned against the module and against the earlier splices) and the end of the
//! round (one `replace_uses_map`, one `kill_unread_among` and one reorder of each module that got
//! an op). Parallel: the reading of the ops of a window and the building of their terms
//! (`Generator::rewrite`).
//!
//! The ops of a module are added at the end of it and the module is put in topological order
//! again, as `canonicalize` does, so the splice order is the only order the output depends on.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_kernel::try_map_costed;
use craft_pass::rewrite::{Fail, Gain, Generator, Layout, Phases, Priority, Seeding, Target};
use craft_word::{
    Leaf, ModuleTable, OpId, OpKind, Ty, UndefRecord, UndefValue, ValueId, ValueRank, WModuleId,
    WordIr, is_numbered,
};

use crate::codes::{SYN1707, SYN1708, SYN1709};
use crate::expand_array_get::{CheckItem, Done, ExpandCfg, ExpandCounts, Item, Src, expand_item};

/// An ordered code of the leaf of an anchor (`Leaf` is hashed but not ordered).
fn leaf_code(leaf: Option<Leaf>) -> u64 {
    match leaf {
        None => 0,
        Some(Leaf::High) => 1,
        Some(Leaf::Op) => 2,
        Some(Leaf::Pad(d)) => 3 + u64::from(d),
    }
}

/// A record value for a message.
fn show(v: &UndefValue) -> String {
    match v {
        UndefValue::Const(b) => format!("const {b:?}"),
        UndefValue::OtherArm => "the other arm".to_owned(),
        UndefValue::Alias(a) => format!("alias {a:?}"),
    }
}

/// The cost of one op, in the unit of the chunks: the terms its expansion builds.
#[derive(Clone)]
pub struct ExpandCost(Arc<CostFn>);

/// The function of an [`ExpandCost`].
type CostFn = dyn Fn(&WordIr, OpId) -> u64 + Send + Sync;

impl ExpandCost {
    /// A cost function.
    pub fn new(f: impl Fn(&WordIr, OpId) -> u64 + Send + Sync + 'static) -> ExpandCost {
        ExpandCost(Arc::new(f))
    }
}

impl std::fmt::Debug for ExpandCost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExpandCost")
    }
}

/// A chunk of the ops of one module.
#[derive(Clone, Debug)]
struct Chunk {
    module: WModuleId,
    ops: Vec<OpId>,
}

/// A chunk: the ops, and the Word IR as it was when the round began (a clone shares its columns),
/// from which the generator reads each op in parallel.
#[derive(Debug)]
pub struct ExpandWindow {
    module: WModuleId,
    name: String,
    ops: Vec<OpId>,
    snap: Arc<WordIr>,
}

/// What the round made.
#[derive(Debug, Default)]
pub struct ExpandOut {
    /// The counts.
    pub counts: ExpandCounts,
    /// The records, as rows of run 0.
    pub records: Vec<UndefRecord>,
    /// The material of the check, in the order of the splice.
    pub items: Vec<CheckItem>,
}

/// The Word IR as a target of the expand passes.
#[derive(Debug)]
pub struct ExpandTarget {
    ir: WordIr,
    kind: OpKind,
    cost: ExpandCost,
    chunk: u64,
    chunks: Vec<Chunk>,
    snap: Arc<WordIr>,
    keys: BTreeMap<(String, u32, u64), usize>,
    tables: BTreeMap<u32, ModuleTable>,
    replace: BTreeMap<u32, (WModuleId, BTreeMap<ValueId, ValueId>)>,
    kill: BTreeMap<u32, Vec<OpId>>,
    /// The ops of each module that the splice has offered to `kill_unread_among` in this round
    /// (sized by the ops visited).
    offered: BTreeMap<u32, BTreeSet<OpId>>,
    /// A test-only fault: the walk below an expanded op stops after this many visits and no
    /// op is remembered as offered.
    walk_cap: Option<usize>,
    /// A test-only fault: pre-existing unread array ops are not offered to `kill_unread_among`.
    keep_unread_arrays: bool,
    out: ExpandOut,
}

/// Walks `is_numbered` and `undef` ops reachable from `stack` into `kill`, stopping after
/// `cap` visits when set or deduplicating through `visited` when unbounded.
fn push_unread_deps(
    ir: &WordIr,
    mut stack: Vec<ValueId>,
    visited: &mut BTreeSet<OpId>,
    cap: Option<usize>,
    kill: &mut Vec<OpId>,
) {
    let mut seen = 0usize;
    while let Some(v) = stack.pop() {
        let op = ir.value_op(v);
        let kind = ir.op_kind(op);
        if cap.is_some_and(|c| seen >= c)
            || !(is_numbered(kind) || kind == OpKind::Undef)
            || (cap.is_none() && !visited.insert(op))
        {
            continue;
        }
        seen += 1;
        kill.push(op);
        stack.extend(ir.op_args(op));
    }
}

/// Returns pre-existing unread array-producing ops of one module together with the numbered
/// and `undef` ops reachable beneath them.
fn unread_array_ops(ir: &WordIr, ops: &[OpId], array_ops: &[OpId]) -> Vec<OpId> {
    let rank = ValueRank::of_results(ir, array_ops);
    let mut read = vec![false; rank.len()];
    for &op in ops {
        for a in ir.op_args(op) {
            if ir.value_ty(a).is_array()
                && let Some(r) = rank.rank(a.raw())
            {
                read[r as usize] = true;
            }
        }
    }
    let mut visited: BTreeSet<OpId> = BTreeSet::new();
    let mut dead: Vec<OpId> = Vec::new();
    for &op in array_ops {
        if ir
            .op_results(op)
            .any(|r| rank.rank(r).is_some_and(|i| read[i as usize]))
        {
            continue;
        }
        if !visited.insert(op) {
            continue;
        }
        dead.push(op);
        push_unread_deps(ir, ir.op_args(op), &mut visited, None, &mut dead);
    }
    dead
}

impl ExpandTarget {
    /// A target over `ir` that expands the ops of `kind`, with chunks of `chunk` cost units, an
    /// op costing `cost` (the entry bits of an `array_get`, the terms of a `shiftx`).
    #[must_use]
    pub fn new(ir: WordIr, chunk: u64, kind: OpKind, cost: ExpandCost) -> ExpandTarget {
        ExpandTarget {
            kind,
            cost,
            chunk,
            ir,
            chunks: Vec::new(),
            snap: Arc::new(WordIr::new()),
            keys: BTreeMap::new(),
            tables: BTreeMap::new(),
            replace: BTreeMap::new(),
            kill: BTreeMap::new(),
            offered: BTreeMap::new(),
            walk_cap: None,
            keep_unread_arrays: false,
            out: ExpandOut::default(),
        }
    }

    /// Restore a cap on the walk below an expanded op (the fault `kill_walk_capped`).
    pub fn cap_kill_walk(&mut self, cap: usize) {
        self.walk_cap = Some(cap);
    }

    /// Leave pre-existing unread array ops alive (the fault `keep_unread_arrays`).
    pub fn keep_unread_arrays(&mut self) {
        self.keep_unread_arrays = true;
    }

    /// The ops to expand, cut into chunks by cost. One scan of each module, in parallel across
    /// the modules; the chunks are in module and op order.
    ///
    /// # Errors
    /// A cancelled job.
    fn seed(&mut self) -> Result<Vec<u32>, Diagnostic> {
        let ir = &self.ir;
        let kind = self.kind;
        let cost = &self.cost;
        let sweep_unread_arrays = kind == OpKind::ArrayGet && !self.keep_unread_arrays;
        let modules: Vec<WModuleId> = ir
            .modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .collect();
        let found = try_map_costed(
            &modules,
            |m| ir.ops_of(*m).len() as u64,
            |_, m| {
                let ops = ir.ops_of(*m);
                let mut gets: Vec<(OpId, u64)> = Vec::new();
                let mut array_ops: Vec<OpId> = Vec::new();
                for &op in &ops {
                    let op_kind = ir.op_kind(op);
                    if op_kind == kind {
                        gets.push((op, (cost.0)(ir, op).max(1)));
                    }
                    if sweep_unread_arrays
                        && is_numbered(op_kind)
                        && ir
                            .op_results(op)
                            .any(|r| ir.value_ty(ValueId::new(r)).is_array())
                    {
                        array_ops.push(op);
                    }
                }
                let dead = if array_ops.is_empty() {
                    Vec::new()
                } else {
                    unread_array_ops(ir, &ops, &array_ops)
                };
                Ok((gets, dead))
            },
        )?;
        self.chunks.clear();
        self.snap = Arc::new(self.ir.clone());
        for (m, (gets, dead)) in modules.iter().zip(found) {
            if !dead.is_empty() {
                if self.walk_cap.is_none() {
                    self.offered
                        .entry(m.raw())
                        .or_default()
                        .extend(dead.iter().copied());
                }
                self.kill.entry(m.raw()).or_default().extend(dead);
            }
            let mut cur: Vec<OpId> = Vec::new();
            let mut cost = 0u64;
            for (op, c) in gets {
                cur.push(op);
                cost += c;
                if cost >= self.chunk {
                    self.chunks.push(Chunk {
                        module: *m,
                        ops: std::mem::take(&mut cur),
                    });
                    cost = 0;
                }
            }
            if !cur.is_empty() {
                self.chunks.push(Chunk {
                    module: *m,
                    ops: cur,
                });
            }
        }
        let n = u32::try_from(self.chunks.len()).unwrap_or(u32::MAX);
        self.out.counts.chunks = n;
        Ok((0..n).collect())
    }

    /// Ends the rounds: the Word IR and what the round made.
    ///
    /// # Errors
    /// The diagnostics of the edits, which only a fault of the pass causes.
    pub fn finish(self) -> Result<(WordIr, ExpandOut), Diagnostic> {
        Ok((self.ir, self.out))
    }
}

/// One `array_get`, read from `ir`.
///
/// # Errors
/// `SYN1707` for an op without an anchor, `SYN1708` for a source the expansion cannot read.
pub fn read_item(ir: &WordIr, module: WModuleId, op: OpId) -> Result<Item, Diagnostic> {
    let name = ir.module_name(module);
    let args = ir.op_args(op);
    let (a, idx) = (args[0], args[1]);
    let result = ValueId::new(ir.op_results(op).start);
    let Some(anchor) = ir.op_anchor(op) else {
        return Err(Diagnostic::new(
            SYN1707,
            format!(
                "module {name}: {op} (array_get) has no anchor, so its padding cannot be named"
            ),
        ));
    };
    let Ty::Array { len, .. } = ir.value_ty(a) else {
        return Err(Diagnostic::new(
            SYN1708,
            format!("module {name}: the array operand of {op} is not an array"),
        ));
    };
    let src_op = ir.value_op(a);
    let is_const = |v: ValueId| ir.op_kind(ir.value_op(v)) == OpKind::Const;
    let (src, all_const) = match ir.op_kind(src_op) {
        OpKind::ArrayCreate => {
            let vs = ir.op_args(src_op);
            let all = vs.iter().all(|v| is_const(*v));
            (Src::Elements(vs), all)
        }
        OpKind::Const => (Src::Const(ir.const_bits(src_op)), true),
        OpKind::Bitcast => {
            let x = ir.op_args(src_op)[0];
            if ir.value_ty(x).is_array() {
                return Err(Diagnostic::new(
                    SYN1708,
                    format!(
                        "module {name}: the array of {op} is a bitcast of an array, which the expansion does not read"
                    ),
                ));
            }
            let xo = ir.value_op(x);
            let all = ir.op_kind(xo) == OpKind::Const
                || ir.op_kind(xo) == OpKind::Concat && ir.op_args(xo).iter().all(|v| is_const(*v));
            (Src::Int(x, ir.value_width(x)), all)
        }
        other => {
            return Err(Diagnostic::new(
                SYN1708,
                format!(
                    "module {name}: the array of {op} is made by {}, which the expansion does not read",
                    other.name()
                ),
            ));
        }
    };
    // Bits of an element that `lower` marks as don't-care: the decoded form reads them as 0, the
    // tree of the golden side lets a select take the other arm (`lower::dc`).
    let free = match &src {
        Src::Elements(vs) => {
            let each = crate::expand_shiftx::FREE_BUDGET / u64::from(len).max(1);
            vs.iter().any(|v| {
                crate::lower::dc::free_runs(ir, *v, each).is_none_or(|runs| !runs.is_empty())
            })
        }
        Src::Const(_) => false,
        Src::Int(x, _) => crate::lower::dc::free_runs(ir, *x, crate::expand_shiftx::FREE_BUDGET)
            .is_none_or(|runs| !runs.is_empty()),
    };
    let iw = ir.value_width(idx);
    let const_index = (ir.op_kind(ir.value_op(idx)) == OpKind::Const)
        .then(|| ir.const_bits(ir.value_op(idx)))
        .and_then(|b| {
            let w = b.words();
            (w.iter().skip(2).all(|x| *x == 0)).then(|| {
                u64::from(w.first().copied().unwrap_or(0))
                    | u64::from(w.get(1).copied().unwrap_or(0)) << 32
            })
        });
    Ok(Item {
        module,
        op,
        result,
        w: ir.value_width(result),
        n: len,
        idx,
        iw,
        src,
        tag: ir.op_dp_region(op),
        anchor,
        const_index,
        all_const,
        free,
    })
}

impl Target for ExpandTarget {
    type Site = u32;
    type Window = ExpandWindow;
    type Replacement = Vec<Done>;
    type Spliced = ();

    fn prepare(&mut self, _first: usize, sites: &[u32]) -> Result<Vec<Option<ExpandWindow>>, Fail> {
        Ok(sites
            .iter()
            .map(|s| {
                let chunk = &self.chunks[*s as usize];
                Some(ExpandWindow {
                    module: chunk.module,
                    name: self.ir.module_name(chunk.module).to_owned(),
                    ops: chunk.ops.clone(),
                    snap: Arc::clone(&self.snap),
                })
            })
            .collect())
    }

    fn splice(&mut self, w: &ExpandWindow, r: Vec<Done>) -> Result<Option<()>, Fail> {
        let fail = |d: Diagnostic| vec![d];
        for d in r {
            let raw = w.module.raw();
            if !self.tables.contains_key(&raw) {
                self.tables.insert(raw, ModuleTable::of(&self.ir, w.module));
            }
            let leaves: Vec<ValueId> = d.built.leaves().iter().map(|(v, _)| *v).collect();
            let table = self.tables.get_mut(&raw);
            let roots = d
                .built
                .splice(&mut self.ir, w.module, table, &leaves, d.tag)
                .map_err(fail)?;
            self.replace
                .entry(raw)
                .or_insert_with(|| (w.module, BTreeMap::new()))
                .1
                .insert(d.result, roots[0]);
            let kill = self.kill.entry(raw).or_default();
            kill.push(d.op);
            // The ops below it (the array, the index or start and the chain that makes it) go
            // when nothing else reads them: only numbered, `const` and `undef` ops are offered,
            // so no port or state op is.
            //
            // One set of offered ops serves every splice of the module in the round, so each op
            // is visited at most once and the walks together cost at most the module once, as
            // `kill_unread_among` does. The ids hold until `end_round` reorders the module.
            let offered = self.offered.entry(raw).or_default();
            push_unread_deps(
                &self.ir,
                self.ir.op_args(d.op),
                offered,
                self.walk_cap,
                kill,
            );
            self.out.counts.expanded += 1;
            if d.decoded {
                self.out.counts.decoded += 1;
            }
            if d.tree {
                self.out.counts.trees += 1;
            }
            if d.free_over_budget {
                self.out.counts.free_over_budget += 1;
            }
            for (leaf, value) in &d.records {
                let anchor = d.anchor.with_leaf(*leaf);
                let key = (w.name.clone(), anchor.base, leaf_code(anchor.leaf));
                if let Some(at) = self.keys.get(&key) {
                    if self.out.records[*at].value != *value {
                        return Err(vec![Diagnostic::new(
                            SYN1709,
                            format!(
                                "module {}: the free value {anchor} is refined to {} and to {}",
                                w.name,
                                show(&self.out.records[*at].value),
                                show(value)
                            ),
                        )]);
                    }
                    continue;
                }
                self.keys.insert(key, self.out.records.len());
                self.out.counts.records += 1;
                self.out.records.push(UndefRecord {
                    run: 0,
                    module: w.name.clone(),
                    anchor,
                    value: value.clone(),
                });
            }
            if let Some((mech, out)) = d.check {
                self.out.items.push(CheckItem {
                    module: w.name.clone(),
                    anchor: d.anchor,
                    idx: d.idx.0,
                    iw: d.idx.1,
                    mech,
                    out,
                    records: d.records.clone(),
                    what: d.what,
                    spec: d.spec.clone(),
                });
            }
        }
        Ok(Some(()))
    }

    fn end_round(&mut self) -> Result<(), Fail> {
        let fail = |d: Diagnostic| vec![d];
        let replace = std::mem::take(&mut self.replace);
        let mut kill = std::mem::take(&mut self.kill);
        self.offered.clear();
        let mut grown: BTreeSet<u32> = BTreeSet::new();
        for (raw, (m, map)) in replace {
            self.ir
                .replace_uses_map(&resolve_chains(&map))
                .map_err(fail)?;
            let mut cands = kill.remove(&raw).unwrap_or_default();
            cands.sort_unstable();
            cands.dedup();
            self.ir.kill_unread_among(m, cands).map_err(fail)?;
            grown.insert(raw);
        }
        for (raw, mut cands) in kill {
            let m = WModuleId::new(raw);
            cands.sort_unstable();
            cands.dedup();
            self.ir.kill_unread_among(m, cands).map_err(fail)?;
        }
        let modules: Vec<WModuleId> = grown.iter().map(|r| WModuleId::new(*r)).collect();
        let ir = &self.ir;
        let orders = try_map_costed(
            &modules,
            |m| ir.ops_of(*m).len() as u64,
            |_, m| Ok(ir.topological_order(*m)),
        )
        .map_err(fail)?;
        for (m, order) in modules.iter().zip(&orders) {
            self.ir.reorder_module(*m, order).map_err(fail)?;
        }
        Ok(())
    }
}

/// `map` with every chain followed: a value that is replaced by a value that is itself replaced
/// (the result of a read that is the element of another read) goes to the last one. The map is
/// acyclic, so a chain is at most as long as the map.
#[must_use]
pub fn resolve_chains(map: &BTreeMap<ValueId, ValueId>) -> BTreeMap<ValueId, ValueId> {
    map.keys()
        .map(|k| {
            let mut v = *k;
            for _ in 0..=map.len() {
                match map.get(&v) {
                    Some(n) => v = *n,
                    None => break,
                }
            }
            (*k, v)
        })
        .collect()
}

/// What one expand pass does with an op of its kind: the phase name and the expansion of one op
/// read from the Word IR as it was when the round began.
pub trait ExpandRule: Send + Sync {
    /// The phase of the pass.
    fn phase(&self) -> &'static str;

    /// The terms of one op.
    ///
    /// # Errors
    /// The refusals of the pass (an op without an anchor, a source it cannot read).
    fn expand(&self, ir: &WordIr, module: WModuleId, op: OpId) -> Result<Done, Diagnostic>;
}

/// The generator of the expand passes: it builds the terms of each op of a window by a rule.
#[derive(Debug, Clone, Copy)]
pub struct RuleGen<R> {
    /// What the pass does.
    pub rule: R,
}

/// The rule of `expand_array_get`.
#[derive(Debug, Clone, Copy)]
pub struct ExpandGen {
    /// What the pass does.
    pub cfg: ExpandCfg,
}

impl ExpandRule for ExpandGen {
    fn phase(&self) -> &'static str {
        "expand_array_get"
    }

    fn expand(&self, ir: &WordIr, module: WModuleId, op: OpId) -> Result<Done, Diagnostic> {
        let it = read_item(ir, module, op)?;
        expand_item(&self.cfg, &it)
    }
}

impl<R: ExpandRule> Generator<ExpandTarget> for RuleGen<R> {
    fn layout(&self) -> Layout {
        Layout::Disjoint
    }

    fn seeding(&self) -> Seeding {
        Seeding::WholeEachRound
    }

    fn phases(&self) -> Phases {
        Phases {
            rewrite: self.rule.phase(),
            check: self.rule.phase(),
        }
    }

    fn checks(&self) -> bool {
        false
    }

    fn seeds(
        &self,
        t: &mut ExpandTarget,
        _dirty: Option<&[u32]>,
    ) -> Result<Vec<(u32, Priority)>, Fail> {
        let sites = t.seed().map_err(|d| vec![d])?;
        Ok(sites.into_iter().map(|s| (s, Priority(0))).collect())
    }

    fn rewrite(
        &self,
        _t: &ExpandTarget,
        w: &ExpandWindow,
    ) -> Result<Option<(Vec<Done>, Gain)>, Diagnostic> {
        let mut done = Vec::with_capacity(w.ops.len());
        for op in &w.ops {
            done.push(self.rule.expand(&w.snap, w.module, *op)?);
        }
        Ok(Some((done, Gain(0))))
    }
}
