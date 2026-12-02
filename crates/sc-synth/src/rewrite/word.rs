//! The Word IR as a target of the generic rewrite driver (`sc_pass::rewrite`), for the expand
//! passes.
//!
//! [`ExpandTarget`] expands the ops of one kind (`array_get`) into terms over the values they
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

use sc_api::diag::Diagnostic;
use sc_kernel::try_map_costed;
use sc_pass::rewrite::{Fail, Gain, Generator, Layout, Phases, Priority, Seeding, Target};
use sc_word::{
    Leaf, ModuleTable, OpId, OpKind, Ty, UndefRecord, UndefValue, ValueId, WModuleId, WordIr,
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
    chunk: u64,
    chunks: Vec<Chunk>,
    snap: Arc<WordIr>,
    keys: BTreeMap<(String, u32, u64), usize>,
    tables: BTreeMap<u32, ModuleTable>,
    replace: BTreeMap<u32, (WModuleId, BTreeMap<ValueId, ValueId>)>,
    kill: BTreeMap<u32, Vec<OpId>>,
    out: ExpandOut,
}

impl ExpandTarget {
    /// A target over `ir`, with chunks of `chunk` entry bits.
    #[must_use]
    pub fn new(ir: WordIr, chunk: u64) -> ExpandTarget {
        ExpandTarget {
            chunk,
            ir,
            chunks: Vec::new(),
            snap: Arc::new(WordIr::new()),
            keys: BTreeMap::new(),
            tables: BTreeMap::new(),
            replace: BTreeMap::new(),
            kill: BTreeMap::new(),
            out: ExpandOut::default(),
        }
    }

    /// The ops to expand, cut into chunks by cost. One scan of each module, in parallel across
    /// the modules; the chunks are in module and op order.
    ///
    /// # Errors
    /// A cancelled job.
    fn seed(&mut self) -> Result<Vec<u32>, Diagnostic> {
        let ir = &self.ir;
        let modules: Vec<WModuleId> = ir
            .modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .collect();
        let found = try_map_costed(
            &modules,
            |m| ir.ops_of(*m).len() as u64,
            |_, m| {
                let mut gets: Vec<(OpId, u64)> = Vec::new();
                for op in ir.ops_of(*m) {
                    if ir.op_kind(op) == OpKind::ArrayGet {
                        // The bits of the array: entries times width.
                        let cost = u64::from(ir.value_width(ir.op_args(op)[0]));
                        gets.push((op, cost.max(1)));
                    }
                }
                Ok(gets)
            },
        )?;
        self.chunks.clear();
        self.snap = Arc::new(self.ir.clone());
        for (m, gets) in modules.iter().zip(found) {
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
            let source = self.ir.value_op(self.ir.op_args(d.op)[0]);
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
            kill.push(source);
            // A constant index that nothing else reads goes too (a port never does).
            let index = self.ir.value_op(d.idx.0);
            if self.ir.op_kind(index) == OpKind::Const {
                kill.push(index);
            }
            self.out.counts.expanded += 1;
            if d.decoded {
                self.out.counts.decoded += 1;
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
                });
            }
        }
        Ok(Some(()))
    }

    fn end_round(&mut self) -> Result<(), Fail> {
        let fail = |d: Diagnostic| vec![d];
        let replace = std::mem::take(&mut self.replace);
        let mut kill = std::mem::take(&mut self.kill);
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

/// The generator of the expand passes: it builds the terms of each op of a window.
#[derive(Debug, Clone, Copy)]
pub struct ExpandGen {
    /// What the pass does.
    pub cfg: ExpandCfg,
}

impl Generator<ExpandTarget> for ExpandGen {
    fn layout(&self) -> Layout {
        Layout::Disjoint
    }

    fn seeding(&self) -> Seeding {
        Seeding::WholeEachRound
    }

    fn phases(&self) -> Phases {
        Phases {
            rewrite: "expand_array_get",
            check: "expand_array_get",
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

    fn rewrite(&self, w: &ExpandWindow) -> Result<Option<(Vec<Done>, Gain)>, Diagnostic> {
        let mut done = Vec::with_capacity(w.ops.len());
        for op in &w.ops {
            let it = read_item(&w.snap, w.module, *op)?;
            done.push(expand_item(&self.cfg, &it)?);
        }
        Ok(Some((done, Gain(0))))
    }
}
