//! The self-check of the pass `inline`: the hierarchy against the copy, on the cut points.
//!
//! [`InlineRefinement`] lists the cut points of the Bit IR before the copy and of the copy: for
//! each output port of the top, register, latch and clock gate its data, enable, clock and
//! controls, for each fixed cell its input pins and for each instance that stays its input
//! pins, each named by the instance path and its name in its module (the flat name of the copy,
//! `sc_core::hier_name`). It also lists what the copy promises about each element: its kind,
//! polarity of the controls, keep flag, library cell, the origin (the instance path of its
//! occurrence and the module of it) and its region tag (a tag of a copied module is a new tag,
//! one for each occurrence and tag; a tag of a module that stays is the same tag). A boundary
//! buffer of the copy (`BitIr::pin_cell_of`) reads as the wire it is and is no cut point. Every
//! cut point of the hierarchy must be in the copy, and the copy has no other.
//!
//! The values at the cut points are simulated with `sc-sim` on the patterns of
//! `sc_check::patterns::keyed`, 64 to a word, `patterns` of the knob `synth.self_check_patterns`.
//! The sources are free values keyed by name: the inputs of the top, the outputs of registers and
//! of fixed cells. The graph of a cut point is built on demand, one occurrence of a module at a
//! time, from the cut point back to its sources, crossing instance ports by an explicit stack:
//! an instance output reads the driver of the output port of the callee in the occurrence of
//! the instance, an input port of the callee reads the input of the instance in the parent. A
//! loop between sibling instances that is no loop of bits has no cycle in this walk. A loop of
//! bits is a difference of its own.
//!
//! Parallel: the matched cut points are cut into units of `UNIT` cut points by name, each unit builds
//! its own two graphs and compares them, so the answer does not depend on the thread count.
//! Serial: the list of the occurrences and of the cut points (names and literals, no values),
//! which is the size of the flat design. Memory: the cut points and occurrences of both sides,
//! and for each running unit the values of its graphs, `nodes x words x 8` bytes. The check runs
//! only with `run.self_check`.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::{BInstId, BModuleId, BitIr, BitPortDir, CellId, Lit, NodeId, NodeKind, SetReset};
use sc_check::patterns::keyed;
use sc_core::hier_name;
use sc_kernel::Env;
use sc_pass::{Check, Mismatch};
use sc_sim::{Builder, Edge, Id, Values};

use crate::dce::BitSubject;
use crate::inline::single_top;

/// The most words of 64 patterns that the check runs.
const MAX_WORDS: u32 = 64;

/// The most differences that the check lists.
const MAX_LISTED: usize = 8;

/// The matched cut points of one parallel unit.
const UNIT: usize = 256;

/// The scope (a node of the origin tree) that has no parent.
const NO_PARENT: u32 = u32::MAX;

/// An occurrence of a module below the top.
struct Occ {
    module: BModuleId,
    /// The flat instance path, empty for the top.
    path: String,
    /// The occurrence of the parent and the instance in it, `NO_PARENT` for the top.
    parent: u32,
    inst: u32,
    /// The occurrences of the instances of the module, by instance, ascending.
    kids: Vec<(u32, u32)>,
}

/// The ports of a module as the walk reads them.
#[derive(Default)]
struct Ports {
    /// The driver node of each input port bit: its position among the inputs and whether the
    /// driver is complemented.
    ins: BTreeMap<u32, (u32, bool)>,
    /// The driver of each output port bit, in order.
    outs: Vec<Lit>,
}

/// The origin tree of a module as text: the path of each scope and the module it was.
struct Scopes {
    paths: Vec<String>,
    modules: Vec<Option<String>>,
}

/// What a cut point holds.
enum What {
    /// A literal of an occurrence: its value is simulated.
    Val(u32, Lit),
    /// A description that must be the same text.
    Props(String),
    /// The region tag of the element in an occurrence.
    Tag(u32, Option<u32>),
}

struct Item {
    name: String,
    what: What,
    /// The hierarchy may lack it in the copy (an instance that the copy dissolved).
    optional: bool,
}

/// One side of the check: a Bit IR, its occurrences and its cut points.
struct Side<'a> {
    ir: &'a BitIr,
    occs: Vec<Occ>,
    ports: BTreeMap<u32, Ports>,
    items: Vec<Item>,
}

fn flat(scope: &str, local: &str) -> String {
    hier_name::object_parts(scope, local).concat()
}

/// The hash of the name of a source, from its pieces.
fn key_of(pieces: &[&str]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for p in pieces {
        for b in p.bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
    h
}

impl<'a> Side<'a> {
    /// The occurrences below `top`, then the cut points. `Err` names a recursive hierarchy.
    fn new(ir: &'a BitIr, top: BModuleId) -> Result<Side<'a>, String> {
        let limit = ir.modules().len();
        let mut s = Side {
            ir,
            occs: vec![Occ {
                module: top,
                path: String::new(),
                parent: NO_PARENT,
                inst: NO_PARENT,
                kids: Vec::new(),
            }],
            ports: BTreeMap::new(),
            items: Vec::new(),
        };
        let mut depth = vec![0usize];
        let mut scopes: BTreeMap<u32, Scopes> = BTreeMap::new();
        let mut o = 0;
        while o < s.occs.len() {
            let module = s.occs[o].module;
            s.ports
                .entry(module.raw())
                .or_insert_with(|| ports_of(ir, module));
            scopes
                .entry(module.raw())
                .or_insert_with(|| scopes_of(ir, module));
            for i in ir.insts_of(module) {
                if depth[o] >= limit {
                    return Err(format!(
                        "the module {} instantiates itself",
                        ir.module_name(module)
                    ));
                }
                let path = flat(&s.occs[o].path, ir.str(ir.inst_name(i)));
                let k = u32::try_from(s.occs.len()).unwrap_or(u32::MAX);
                s.occs[o].kids.push((i.raw(), k));
                s.occs.push(Occ {
                    module: ir.inst_callee(i),
                    path,
                    parent: u32::try_from(o).unwrap_or(u32::MAX),
                    inst: i.raw(),
                    kids: Vec::new(),
                });
                depth.push(depth[o] + 1);
            }
            o += 1;
        }
        for o in 0..s.occs.len() {
            s.items_of(o, &scopes);
        }
        s.items.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(s)
    }

    fn origin_text(&self, scopes: &BTreeMap<u32, Scopes>, o: usize, origin: u32) -> String {
        let occ = &self.occs[o];
        let sc = &scopes[&occ.module.raw()];
        let path = match sc.paths.get(origin as usize) {
            Some(p) if !p.is_empty() => flat(&occ.path, p),
            Some(_) => occ.path.clone(),
            None if origin == 0 => occ.path.clone(),
            None => flat(&occ.path, &format!("#{origin}")),
        };
        let module = match sc.modules.get(origin as usize) {
            Some(Some(m)) => m.as_str(),
            _ if origin == 0 => self.ir.module_name(occ.module),
            _ => "?",
        };
        format!("{path}:{module}")
    }

    fn items_of(&mut self, o: usize, scopes: &BTreeMap<u32, Scopes>) {
        let ir = self.ir;
        let (module, path) = (self.occs[o].module, self.occs[o].path.clone());
        let occ = u32::try_from(o).unwrap_or(u32::MAX);
        let mut new: Vec<Item> = Vec::new();
        let mut val = |name: String, l: Lit, optional: bool| {
            new.push(Item {
                name,
                what: What::Val(occ, l),
                optional,
            });
        };
        if o == 0 {
            let mut k = 0;
            for p in ir.ports_of(module) {
                let info = ir.port_info(p);
                if info.dir == BitPortDir::Out {
                    val(format!("out{k}"), Lit::from_raw(info.driver), false);
                    k += 1;
                }
            }
        }
        let mut texts: Vec<(String, What)> = Vec::new();
        for n in ir.nodes_of(module) {
            let Some(s) = ir.seq_of(n) else { continue };
            if ir.seq_live(s).is_none() {
                continue;
            }
            let info = ir.seq_info(s);
            let base = flat(&path, ir.str(ir.seq_name(s)));
            let mut pins: Vec<(&str, Lit)> = vec![("d", info.data)];
            let sr = |c: Option<(Lit, SetReset)>| c.map(|(_, k)| k);
            if let Some(l) = info.en {
                pins.push(("en", l));
            }
            if let Some(l) = info.clk {
                pins.push(("clk", l));
            }
            if let Some((l, _)) = info.async_ctrl {
                pins.push(("async", l));
            }
            if let Some((l, _)) = info.sync_ctrl {
                pins.push(("sync", l));
            }
            for (what, l) in pins {
                val(format!("{base}#{what}"), l, false);
            }
            let props = format!(
                "{:?} keep={} async={:?} sync={:?} origin={}",
                info.kind,
                info.keep,
                sr(info.async_ctrl),
                sr(info.sync_ctrl),
                self.origin_text(scopes, o, ir.node_origin(n)),
            );
            texts.push((format!("{base}#props"), What::Props(props)));
            let tag = ir.node_dp_region(n).map(sc_core::id::DpRegionId::raw);
            texts.push((format!("{base}#tag"), What::Tag(occ, tag)));
        }
        for c in ir.cells_of(module) {
            if ir.pin_cell_of(c).is_some() {
                continue;
            }
            let base = flat(&path, ir.str(ir.cell_name(c)));
            for (k, l) in ir.cell_inputs(c).into_iter().enumerate() {
                val(format!("{base}#in{k}"), l, false);
            }
            let props = format!(
                "{:?} cell={} outputs={} pins={:?} origin={}",
                ir.cell_kind(c),
                ir.cell_libcell(c).raw(),
                ir.cell_output_count(c),
                ir.cell_master_pins(c),
                self.origin_text(scopes, o, ir.cell_origin(c)),
            );
            texts.push((format!("{base}#props"), What::Props(props)));
            let tag = ir.cell_dp_region(c).map(sc_core::id::DpRegionId::raw);
            texts.push((format!("{base}#tag"), What::Tag(occ, tag)));
        }
        for i in ir.insts_of(module) {
            let base = flat(&path, ir.str(ir.inst_name(i)));
            for (k, l) in ir.inst_inputs(i).into_iter().enumerate() {
                val(format!("{base}#in{k}"), l, true);
            }
        }
        new.extend(texts.into_iter().map(|(name, what)| Item {
            name,
            what,
            optional: false,
        }));
        self.items.extend(new);
    }
}

fn ports_of(ir: &BitIr, module: BModuleId) -> Ports {
    let mut p = Ports::default();
    let mut next_in = 0u32;
    for port in ir.ports_of(module) {
        let info = ir.port_info(port);
        let driver = Lit::from_raw(info.driver);
        match info.dir {
            BitPortDir::In => {
                p.ins
                    .insert(driver.node().raw(), (next_in, driver.is_compl()));
                next_in += 1;
            }
            BitPortDir::Out => p.outs.push(driver),
            BitPortDir::TriOut | BitPortDir::Inout => {}
        }
    }
    p
}

fn scopes_of(ir: &BitIr, module: BModuleId) -> Scopes {
    let Some((parents, names)) = ir.scope_tree(module) else {
        return Scopes {
            paths: Vec::new(),
            modules: Vec::new(),
        };
    };
    let mut paths: Vec<String> = Vec::with_capacity(parents.len());
    for (s, &parent) in parents.iter().enumerate() {
        let name = ir.str(names[s]);
        let path = match paths.get(parent as usize) {
            _ if s == 0 || parent == NO_PARENT => String::new(),
            Some(p) => flat(p, name),
            None => name.to_owned(),
        };
        paths.push(path);
    }
    let modules = ir
        .scope_modules(module)
        .into_iter()
        .map(|m| m.map(|m| ir.str(m).to_owned()))
        .collect();
    Scopes { paths, modules }
}

/// The graph of the cut points of one unit on one side, built on demand.
struct Cone<'a, 'b> {
    side: &'b Side<'a>,
    b: Builder,
    zero: Option<Id>,
    memo: BTreeMap<(u32, u32), Edge>,
    sources: BTreeMap<u64, Id>,
}

/// A reason that no graph was made.
struct Fail(String);

fn not(e: Edge) -> Edge {
    Edge::new(e.id(), !e.inv())
}

fn flip(e: Edge, c: bool) -> Edge {
    if c { not(e) } else { e }
}

impl<'a, 'b> Cone<'a, 'b> {
    fn new(side: &'b Side<'a>) -> Self {
        Cone {
            side,
            b: Builder::new(),
            zero: None,
            memo: BTreeMap::new(),
            sources: BTreeMap::new(),
        }
    }

    fn source(&mut self, o: u32, n: NodeId) -> Result<Edge, Fail> {
        let ir = self.side.ir;
        let path = &self.side.occs[o as usize].path;
        let local = match ir.leaf_label(n) {
            Some((name, bit)) => format!("{name}#{bit}"),
            None => format!("?{}", n.raw()),
        };
        let parts = hier_name::object_parts(path, &local);
        let key = key_of(&parts);
        if let Some(&id) = self.sources.get(&key) {
            return Ok(Edge::new(id, false));
        }
        let id = self.b.input().map_err(|e| Fail(format!("{e:?}")))?;
        self.sources.insert(key, id);
        Ok(Edge::new(id, false))
    }

    fn kid(&self, o: u32, inst: u32) -> Option<u32> {
        let kids = &self.side.occs[o as usize].kids;
        kids.binary_search_by_key(&inst, |k| k.0)
            .ok()
            .map(|i| kids[i].1)
    }

    fn edge(&mut self, o: u32, l: Lit) -> Result<Edge, Fail> {
        Ok(flip(self.node(o, l.node())?, l.is_compl()))
    }

    /// The value of the node `root` of occurrence `o0`: the stack holds the (occurrence, node)
    /// pairs still to do. A pair that comes back with its dependencies still open is a loop.
    fn node(&mut self, o0: u32, root: NodeId) -> Result<Edge, Fail> {
        let mut stack = vec![(o0, root.raw())];
        let mut expanded: BTreeSet<(u32, u32)> = BTreeSet::new();
        while let Some(&(o, raw)) = stack.last() {
            if self.memo.contains_key(&(o, raw)) {
                stack.pop();
                continue;
            }
            let mut want: Vec<(u32, u32)> = Vec::new();
            if let Some(e) = self.step(o, raw, &mut want)? {
                self.memo.insert((o, raw), e);
                stack.pop();
            } else {
                if !expanded.insert((o, raw)) {
                    return Err(Fail(format!(
                        "a loop of bits through node {raw} of {}",
                        self.side.occs[o as usize].path
                    )));
                }
                stack.extend(want);
            }
        }
        Ok(self.memo[&(o0, root.raw())])
    }

    /// The value of node `raw` of occurrence `o` when every node it reads has one; else `None`
    /// and the missing ones are added to `want`.
    fn step(&mut self, o: u32, raw: u32, want: &mut Vec<(u32, u32)>) -> Result<Option<Edge>, Fail> {
        let ir = self.side.ir;
        let node = NodeId::new(raw);
        // The value of the pair `t` with the complement `c`, or a note that it is wanted.
        let mut alias = |t: (u32, u32), memo: &BTreeMap<(u32, u32), Edge>, c: bool| {
            memo.get(&t).map(|&e| flip(e, c)).or_else(|| {
                want.push(t);
                None
            })
        };
        let kind = ir.node_kind(node);
        if raw == 0 {
            let zero = if let Some(z) = self.zero {
                z
            } else {
                let z = self.b.zero().map_err(|e| Fail(format!("{e:?}")))?;
                self.zero = Some(z);
                z
            };
            return Ok(Some(Edge::new(zero, false)));
        }
        Ok(match kind {
            NodeKind::And | NodeKind::Xor => {
                let [fa, fb] = ir.fanins(node);
                let va = alias((o, fa.node().raw()), &self.memo, fa.is_compl());
                let vb = alias((o, fb.node().raw()), &self.memo, fb.is_compl());
                match (va, vb) {
                    (Some(ea), Some(eb)) => {
                        let id = if kind == NodeKind::And {
                            self.b.and(ea, eb)
                        } else {
                            self.b.xor(ea, eb)
                        };
                        Some(Edge::new(id.map_err(|e| Fail(format!("{e:?}")))?, false))
                    }
                    _ => None,
                }
            }
            NodeKind::InstOut => {
                let [i, k] = ir.fanins(node).map(Lit::raw);
                let child = self.kid(o, i).ok_or_else(|| Fail("no instance".into()))?;
                let callee = self.side.occs[child as usize].module;
                let d = self.side.ports[&callee.raw()]
                    .outs
                    .get(k as usize)
                    .copied()
                    .ok_or_else(|| Fail("no output port".into()))?;
                alias((child, d.node().raw()), &self.memo, d.is_compl())
            }
            NodeKind::CellOut
                if ir
                    .pin_cell_of(CellId::new(ir.fanins(node)[0].raw()))
                    .is_some() =>
            {
                let input = ir.cell_inputs(CellId::new(ir.fanins(node)[0].raw()))[0];
                alias((o, input.node().raw()), &self.memo, input.is_compl())
            }
            _ => {
                let occ = &self.side.occs[o as usize];
                let port = self.side.ports[&occ.module.raw()].ins.get(&raw).copied();
                match (port, occ.parent) {
                    (Some((k, c)), p) if p != NO_PARENT => {
                        let lit = ir.inst_inputs(BInstId::new(occ.inst))[k as usize];
                        alias((p, lit.node().raw()), &self.memo, lit.is_compl() ^ c)
                    }
                    _ => Some(self.source(o, node)?),
                }
            }
        })
    }
}

/// The two graphs of a unit have their values here.
struct Sim {
    graph: sc_sim::Graph,
    values: Values,
}

fn simulate(cone: Cone<'_, '_>, seed: u64, words: u32) -> Result<Sim, Fail> {
    let keys: Vec<u64> = cone.sources.keys().copied().collect();
    let rows: Vec<Id> = cone.sources.values().copied().collect();
    let graph = cone.b.build();
    let mut values =
        Values::new(&graph, words as usize).ok_or_else(|| Fail("the values do not fit".into()))?;
    let pats = keyed(seed, keys, words);
    for (i, id) in rows.iter().enumerate() {
        let slot = graph.slot(*id);
        let row = values.row_mut(slot);
        row.copy_from_slice(pats.row(u32::try_from(i).unwrap_or(u32::MAX)));
        // Lane 0 of word 0 is all zeros and lane 1 all ones.
        row[0] = (row[0] & !3) | 2;
    }
    graph.evaluate(&mut values);
    Ok(Sim { graph, values })
}

impl Sim {
    fn word(&self, e: Edge, w: usize) -> u64 {
        let v = self.values.row(self.graph.slot(e.id()))[w];
        if e.inv() { !v } else { v }
    }
}

/// A region tag seen in a unit: the occurrence path and the tag of the hierarchy, the tag of
/// the copy.
type TagRow = (String, u32, u32);

fn text(w: u64) -> String {
    format!("{w:#018x}")
}

fn mismatch(unit: &str, what: &str, before: String, after: String) -> Mismatch {
    Mismatch {
        unit: unit.to_owned(),
        what: what.to_owned(),
        pattern: 0,
        before,
        after,
    }
}

/// What one unit found.
#[derive(Default)]
struct Found {
    diffs: Vec<Mismatch>,
    tags: Vec<TagRow>,
}

/// One unit: the pairs `(hierarchy item, copy item)` of the same name.
fn unit(
    before: &Side<'_>,
    after: &Side<'_>,
    pairs: &[(usize, usize)],
    name: &str,
    seed: u64,
    words: u32,
    new_from: u32,
) -> Found {
    let mut found = Found::default();
    let (mut cb, mut ca) = (Cone::new(before), Cone::new(after));
    let mut vals: Vec<(&str, Edge, Edge)> = Vec::new();
    for &(b, a) in pairs {
        let (ib, ia) = (&before.items[b], &after.items[a]);
        match (&ib.what, &ia.what) {
            (What::Val(o1, l1), What::Val(o2, l2)) => {
                match (cb.edge(*o1, *l1), ca.edge(*o2, *l2)) {
                    (Ok(x), Ok(y)) => vals.push((&ib.name, x, y)),
                    (Err(Fail(m)), _) => {
                        found.diffs.push(mismatch(name, &ib.name, m, "-".into()));
                    }
                    (_, Err(Fail(m))) => {
                        found.diffs.push(mismatch(name, &ib.name, "-".into(), m));
                    }
                }
            }
            (What::Props(x), What::Props(y)) => {
                if x != y {
                    found
                        .diffs
                        .push(mismatch(name, &ib.name, x.clone(), y.clone()));
                }
            }
            (What::Tag(o, old), What::Tag(_, new)) => match (old, new) {
                (None, None) => {}
                (Some(old), Some(new)) if *new < new_from => {
                    if old != new {
                        found.diffs.push(mismatch(
                            name,
                            &ib.name,
                            old.to_string(),
                            new.to_string(),
                        ));
                    }
                }
                (Some(old), Some(new)) => {
                    found
                        .tags
                        .push((before.occs[*o as usize].path.clone(), *old, *new));
                }
                (old, new) => found.diffs.push(mismatch(
                    name,
                    &ib.name,
                    format!("{old:?}"),
                    format!("{new:?}"),
                )),
            },
            _ => found.diffs.push(mismatch(
                name,
                &ib.name,
                "a different cut point".into(),
                "-".into(),
            )),
        }
    }
    if vals.is_empty() {
        return found;
    }
    let (sb, sa) = match (simulate(cb, seed, words), simulate(ca, seed, words)) {
        (Ok(b), Ok(a)) => (b, a),
        (Err(Fail(m)), _) | (_, Err(Fail(m))) => {
            found
                .diffs
                .push(mismatch(name, "the simulation", m, "-".into()));
            return found;
        }
    };
    for (what, eb, ea) in vals {
        for w in 0..words as usize {
            let (x, y) = (sb.word(eb, w), sa.word(ea, w));
            if x != y {
                let lane = (x ^ y).trailing_zeros();
                found.diffs.push(Mismatch {
                    unit: name.to_owned(),
                    what: what.to_owned(),
                    pattern: u32::try_from(w).unwrap_or(0) * 64 + lane,
                    before: text(x),
                    after: text(y),
                });
                break;
            }
        }
    }
    found
}

/// The check of the pass `inline`: the hierarchy against the copy.
#[derive(Debug, Default, Clone, Copy)]
pub struct InlineRefinement;

impl Check<BitSubject> for InlineRefinement {
    type Evidence = ();

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        (): &(),
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let top_b = single_top(&before.tops)?;
        let name = before.ir.module_name(top_b).to_owned();
        // The top of the copy is the module of the same name: a module that nothing instantiates
        // besides it is no second top of the check.
        let roots = after.ir.roots();
        let top_a = match roots.iter().find(|m| after.ir.module_name(**m) == name) {
            Some(m) => *m,
            None => single_top(&roots)?,
        };
        let side = |ir, top| Side::new(ir, top);
        let (sb, sa) = match (side(&before.ir, top_b), side(&after.ir, top_a)) {
            (Ok(b), Ok(a)) => (b, a),
            (Err(m), _) | (_, Err(m)) => {
                return Ok(vec![mismatch(&name, "hierarchy", m, "-".into())]);
            }
        };
        // The join of the two lists by name.
        let mut out: Vec<Mismatch> = Vec::new();
        let mut pairs: Vec<(usize, usize)> = Vec::new();
        let (mut i, mut j) = (0, 0);
        while i < sb.items.len() || j < sa.items.len() {
            let ord = match (sb.items.get(i), sa.items.get(j)) {
                (Some(b), Some(a)) => b.name.cmp(&a.name),
                (Some(_), None) => std::cmp::Ordering::Less,
                _ => std::cmp::Ordering::Greater,
            };
            match ord {
                std::cmp::Ordering::Equal => {
                    pairs.push((i, j));
                    i += 1;
                    j += 1;
                }
                std::cmp::Ordering::Less => {
                    if !sb.items[i].optional {
                        out.push(mismatch(
                            &name,
                            &sb.items[i].name,
                            "present".into(),
                            "absent".into(),
                        ));
                    }
                    i += 1;
                }
                std::cmp::Ordering::Greater => {
                    out.push(mismatch(
                        &name,
                        &sa.items[j].name,
                        "absent".into(),
                        "present".into(),
                    ));
                    j += 1;
                }
            }
        }
        let words = patterns.div_ceil(64).clamp(1, MAX_WORDS);
        let seed = env.rng(sc_kernel::TaskKey(2)).next_u64();
        let new_from = before.regions.len();
        let units: Vec<&[(usize, usize)]> = pairs.chunks(UNIT).collect();
        let found = sc_kernel::try_map(&units, |_, u| {
            env.job.check()?;
            Ok(unit(&sb, &sa, u, &name, seed, words, new_from))
        })?;
        let mut tags: Vec<TagRow> = Vec::new();
        for f in found {
            out.extend(f.diffs);
            tags.extend(f.tags);
        }
        out.extend(tag_rows(&name, tags));
        out.truncate(MAX_LISTED);
        Ok(out)
    }
}

/// The new tags of the copy: one new tag for each tag of each occurrence, and the other way
/// round.
fn tag_rows(name: &str, mut tags: Vec<TagRow>) -> Vec<Mismatch> {
    let mut out = Vec::new();
    tags.sort();
    tags.dedup();
    for w in tags.windows(2) {
        if (&w[0].0, w[0].1) == (&w[1].0, w[1].1) {
            out.push(mismatch(
                name,
                &format!("tag {} of {}", w[0].1, w[0].0),
                format!("{} and {}", w[0].2, w[1].2),
                "one new tag".into(),
            ));
        }
    }
    tags.sort_by(|a, b| (a.2, &a.0, a.1).cmp(&(b.2, &b.0, b.1)));
    for w in tags.windows(2) {
        // A body that stays shared is copied once for all the occurrences of its boundary, so
        // two paths may have one new tag; one path may not have two old tags on it.
        if w[0].2 == w[1].2 && w[0].0 == w[1].0 {
            out.push(mismatch(
                name,
                &format!("new tag {}", w[0].2),
                format!("{}:{} and {}:{}", w[0].0, w[0].1, w[1].0, w[1].1),
                "one old tag".into(),
            ));
        }
    }
    out
}
