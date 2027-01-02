//! The fixpoint across modules: Jacobi rounds over the instance tree (#305, J3).
//!
//! Module input bits and instance output bits start `Unset`; tops and kept modules show `X` at
//! their ports in both directions. A module input bit is the meet over all instances of what the
//! parents drive; an instance output is the callee's output bit. Every round, each dirty module
//! (in parallel, `craft_kernel::try_map`) takes its port events into its kept [`ModState`] and runs
//! only what they reach; the events of the next round are made after the round, from the states
//! at its end, in module order (Jacobi: a round sees only the round before). A module is never
//! run again from scratch. When nothing changes, every port that is still `Unset` becomes `X`
//! (once: no port is `Unset` after that) and the rounds run again.
//!
//! Bound: a delivered port variable (an input bit of a module that has callers and is not kept,
//! an instance output of a callee that is not kept) goes down at most twice (`Unset`, constant,
//! `X`), and every round after the first needs one such step, so `2 * P + 1` rounds are enough
//! (`P` the count of those variables). Reaching it with work left is `SYN0915`.
//!
//! The step-0 cone of a sync-reset register goes through the boundaries (`cone.rs`): its value is
//! unsafe if it reaches an unsafe sink in a parent (through an instance output) or in a child (an
//! input bit that is unsafe in the child; every input pin of a kept module is). That is a least
//! fixpoint over the port bits (`bad_in` and `bad_out`) by Jacobi rounds over the modules whose
//! port flags changed; a flag goes up once, so it is linear in the port bits times the module
//! sweeps of the modules that it dirties. It runs only when a sync-reset candidate exists.
//!
//! Output: the claims `R` per module (sorted by node) and the port hypotheses `H` (port bits that
//! ended at 0 or 1, sorted by module, direction, pin), for the prover of J4. No rewrite here.
//! `SYN0902` counts, per shared module, the registers that hold in some instance and not in the
//! meet: one more run of the module per instance, from the final values of that instance's pins
//! (the instance outputs of the module's own instances stay as the meet left them).
//!
//! Parallel work and memory: per-module work is parallel and merged in module order; the result
//! does not depend on the thread count. A module keeps its index (4 bytes per node and read) and
//! one byte per node for the whole run (a thread holds only the module it runs, the rest is the
//! kept state of all modules), plus the pins and port lists (`Topo`, linear in the instance pins).
//! The serial parts are the event merge of a round, sized by the instances of the modules that
//! changed and the ports they touch, the cone flags merge (one pass over the changed flags), the
//! single scan that turns `Unset` ports into `X`, and the hypotheses (linear in the ports).

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use craft_api::diag::Diagnostic;
use craft_bit::{BInstId, BitIr, BitPortDir, Lit, NodeId, NodeKind};

use super::cone::{ModIndex, is_listed};
use super::facts::Facts;
use super::fixpoint::{ModState, ModuleHold, Val};
use crate::codes::SYN0915;

/// How to run the rounds.
#[derive(Copy, Clone, Debug, Default)]
pub struct Options<'a> {
    /// A bound on the rounds in place of the derived one; a test hook.
    pub limit: Option<u64>,
    /// Count the changes of every node (a byte per node).
    pub measure: bool,
    /// Registers held at `X` (module, node), sorted: no candidates, so no claim rests on them.
    /// The prover runs the rounds again with the registers it dropped.
    pub forced_regs: &'a [(craft_bit::BModuleId, NodeId)],
    /// Port bits delivered as `X` (module, output, position), sorted: no hypothesis rests on
    /// them. The prover runs the rounds again with the hypotheses it dropped.
    pub forced_ports: &'a [(craft_bit::BModuleId, bool, u32)],
}

/// A port bit that ended at a constant.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PortHyp {
    /// The module.
    pub module: craft_bit::BModuleId,
    /// An output bit (else an input bit).
    pub output: bool,
    /// The position among the input (or output) bits of the module, in port order.
    pub pin: u32,
    /// The value.
    pub value: bool,
}

/// What the rounds did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RoundStats {
    /// The rounds run.
    pub rounds: u32,
    /// The modules run in each round.
    pub dirty: Vec<u32>,
    /// The delivered port variables (`P` of the bound).
    pub port_bits: u64,
    /// The bound on the rounds.
    pub bound: u64,
    /// The most changes of one node (only with `measure`).
    pub max_changes: u8,
}

/// The result of the rounds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Rounds {
    /// The claims per module, in module order.
    pub claims: Vec<ModuleHold>,
    /// The port hypotheses, sorted.
    pub hyps: Vec<PortHyp>,
    /// Per module: the register bits that hold in some instances and not in the meet.
    pub partial: Vec<u32>,
    /// The counts.
    pub stats: RoundStats,
}

struct Inst {
    callee: usize,
    pins: Vec<Lit>,
    outs: Vec<Option<NodeId>>,
}

struct ModTopo {
    ins: Vec<NodeId>,
    in_sorted: Vec<(u32, u32)>,
    outs: Vec<Lit>,
    insts: Vec<Inst>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn build_topo(ir: &BitIr, pos: &[usize], m: craft_bit::BModuleId) -> ModTopo {
    let mut ins = Vec::new();
    let mut outs = Vec::new();
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        match info.dir {
            BitPortDir::In => ins.push(Lit::from_raw(info.driver).node()),
            BitPortDir::Out => outs.push(Lit::from_raw(info.driver)),
            BitPortDir::TriOut | BitPortDir::Inout => {}
        }
    }
    let mut in_sorted: Vec<(u32, u32)> = ins
        .iter()
        .enumerate()
        .map(|(k, n)| (n.raw(), u32::try_from(k).unwrap_or(u32::MAX)))
        .collect();
    in_sorted.sort_unstable();
    let list = ir.insts_of(m);
    let mut insts: Vec<Inst> = list
        .iter()
        .map(|&i| {
            let callee = ir.inst_callee(i);
            let n_out = ir
                .ports_of(callee)
                .into_iter()
                .filter(|&p| ir.port_info(p).dir == BitPortDir::Out)
                .count();
            Inst {
                callee: pos[callee.index()],
                pins: ir.inst_inputs(i),
                outs: vec![None; n_out],
            }
        })
        .collect();
    let mut by_raw: Vec<(u32, usize)> =
        list.iter().enumerate().map(|(k, i)| (i.raw(), k)).collect();
    by_raw.sort_unstable();
    for n in ir.nodes_of(m) {
        if ir.node_kind(n) != NodeKind::InstOut {
            continue;
        }
        let [inst, pin] = ir.fanins(n).map(Lit::raw);
        if let Ok(at) = by_raw.binary_search_by_key(&inst, |&(r, _)| r)
            && let Some(slot) = insts[by_raw[at].1].outs.get_mut(pin as usize)
        {
            *slot = Some(n);
        }
    }
    ModTopo {
        ins,
        in_sorted,
        outs,
        insts,
    }
}

/// Whether a sync-reset register may need the step-0 cone in `m`.
fn needs_cone(ir: &BitIr, facts: &Facts, m: craft_bit::BModuleId, idx: &ModIndex) -> bool {
    idx.nodes().iter().any(|&n| {
        if ir.node_kind(n) != NodeKind::Dff {
            return false;
        }
        let Some(seq) = ir.seq_of(n) else {
            return false;
        };
        let info = ir.seq_info(seq);
        info.sync_ctrl
            .is_some_and(|(c, _)| is_listed(ir, facts, m, c))
            && !info
                .async_ctrl
                .is_some_and(|(c, _)| is_listed(ir, facts, m, c))
    })
}

/// The flags of the step-0 cone at the ports: input bit `k` of module `p` reaches an unsafe sink;
/// output bit `k` of `p` is read by an unsafe sink in some parent.
struct Cone {
    bad_in: Vec<Vec<bool>>,
    bad_out: Vec<Vec<bool>>,
}

/// Runs the fixpoint across modules on `ir`. `facts` are its reset and clock facts.
///
/// # Errors
/// `SYN0915` when the round bound is reached with work left.
#[allow(clippy::too_many_lines, reason = "one pass in phases, each commented")]
pub fn rounds(ir: &BitIr, facts: &Facts, opts: Options<'_>) -> Result<Rounds, Diagnostic> {
    let mods = ir.modules();
    let n = mods.len();
    let mut pos = vec![usize::MAX; mods.last().map_or(0, |m| m.index() + 1)];
    for (p, m) in mods.iter().enumerate() {
        pos[m.index()] = p;
    }
    let topo = craft_kernel::try_map(&mods, |_, &m| Ok(build_topo(ir, &pos, m)))?;
    let mut callers: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    for (p, t) in topo.iter().enumerate() {
        for (ii, i) in t.insts.iter().enumerate() {
            callers[i.callee].push((p, ii));
        }
    }
    let kept: Vec<bool> = mods.iter().map(|&m| facts.is_kept(m)).collect();
    let fports = ForcedPorts::new(&mods, &topo, opts.forced_ports);
    // Phase 1: the indices, kept for the whole run.
    let idxs: Vec<Mutex<Option<ModIndex>>> =
        craft_kernel::try_map(&mods, |_, &m| Ok(Mutex::new(Some(ModIndex::build(ir, m)))))?;
    // Phase 2: the step-0 cone at the ports.
    let needs = craft_kernel::try_map(&mods, |p, &m| {
        Ok(lock(&idxs[p])
            .as_ref()
            .is_some_and(|idx| needs_cone(ir, facts, m, idx)))
    })?
    .into_iter()
    .any(|b| b);
    let mut cone = Cone {
        bad_in: topo.iter().map(|t| vec![false; t.ins.len()]).collect(),
        bad_out: topo.iter().map(|t| vec![false; t.outs.len()]).collect(),
    };
    if needs {
        cone_ports(
            ir, facts, &mods, &topo, &callers, &kept, &idxs, &pos, &mut cone,
        )?;
    }
    let module_bad = |p: usize, idx: &ModIndex| -> Vec<bool> {
        idx.unsafe_nodes_with(
            ir,
            facts,
            mods[p],
            &|callee, k| {
                kept[pos[callee.index()]]
                    || cone.bad_in[pos[callee.index()]]
                        .get(k)
                        .copied()
                        .unwrap_or(true)
            },
            &|k| cone.bad_out[p].get(k).copied().unwrap_or(false),
        )
    };
    // Phase 3: the states.
    let port_start = |root_or_kept: bool, n: NodeId| match ir.node_kind(n) {
        NodeKind::Input if !root_or_kept => Val::Unset,
        NodeKind::InstOut => {
            let [inst, _] = ir.fanins(n).map(Lit::raw);
            if facts.is_kept(ir.inst_callee(BInstId::new(inst))) {
                Val::X
            } else {
                Val::Unset
            }
        }
        _ => Val::X,
    };
    let forced_of = |m: craft_bit::BModuleId| -> Vec<NodeId> {
        opts.forced_regs
            .iter()
            .filter(|f| f.0 == m)
            .map(|f| f.1)
            .collect()
    };
    let states: Vec<Mutex<ModState>> = craft_kernel::try_map(&mods, |p, &m| {
        let idx = lock(&idxs[p])
            .take()
            .ok_or_else(|| Diagnostic::new(SYN0915, "the index of a module was taken twice"))?;
        let rk = callers[p].is_empty() || kept[p];
        Ok(Mutex::new(ModState::new(
            ir,
            facts,
            m,
            idx,
            &forced_of(m),
            &|idx| module_bad(p, idx),
            &|node| port_start(rk, node),
            opts.measure,
        )))
    })?;
    let mut port_bits = 0u64;
    for (p, t) in topo.iter().enumerate() {
        if !callers[p].is_empty() && !kept[p] {
            port_bits += t.ins.len() as u64;
        }
        for i in &t.insts {
            if !kept[i.callee] {
                port_bits += i.outs.iter().flatten().count() as u64;
            }
        }
    }
    let bound = opts.limit.unwrap_or(2 * port_bits + 1);
    let mut tally = RoundStats {
        port_bits,
        bound,
        ..RoundStats::default()
    };
    // Phase 4: the rounds.
    let all: Vec<usize> = (0..n).collect();
    let mut dirty = all;
    let mut first = true;
    loop {
        tally.rounds += 1;
        tally
            .dirty
            .push(u32::try_from(dirty.len()).unwrap_or(u32::MAX));
        let ran = craft_kernel::try_map(&dirty, |_, &p| Ok(lock(&states[p]).run(ir)))?;
        // The first round delivers every module's outputs, also when nothing changed in it (a
        // constant output).
        let changed: Vec<usize> = dirty
            .iter()
            .zip(&ran)
            .filter(|&(_, &c)| first || c)
            .map(|(&p, _)| p)
            .collect();
        first = false;
        let mut events = port_events(&topo, &callers, &kept, &states, &changed, &fports);
        if events.is_empty() {
            events = unset_to_x(&topo, &callers, &kept, &states);
        }
        if events.is_empty() {
            break;
        }
        if u64::from(tally.rounds) >= bound {
            return Err(Diagnostic::new(
                SYN0915,
                format!(
                    "the fixpoint across modules reached its bound of {bound} rounds with port values still changing ({port_bits} delivered port bits)"
                ),
            )
            .with_payload(serde_json::json!({ "bound": bound, "port_bits": port_bits })));
        }
        dirty = events.keys().copied().collect();
        for (p, ev) in events {
            lock(&states[p]).inbox.extend(ev);
        }
    }
    let states: Vec<ModState> = states
        .into_iter()
        .map(|m| m.into_inner().unwrap_or_else(PoisonError::into_inner))
        .collect();
    let claims = craft_kernel::try_map(&states, |_, st| Ok(st.summary(ir)))?;
    tally.max_changes = states
        .iter()
        .map(|s| s.stats().max_changes)
        .max()
        .unwrap_or(0);
    // The hypotheses: the port bits that ended at a constant.
    let konst = |v: Val| match v {
        Val::Zero => Some(false),
        Val::One => Some(true),
        Val::X | Val::Unset => None,
    };
    let mut hyps = Vec::new();
    for (p, t) in topo.iter().enumerate() {
        if callers[p].is_empty() || kept[p] {
            continue;
        }
        let st = &states[p];
        for (k, &node) in t.ins.iter().enumerate() {
            let v = st.index().local(node).map(|i| st.val(i));
            if let Some(value) = v.and_then(konst).filter(|_| !fports.is_in(p, k)) {
                hyps.push(PortHyp {
                    module: mods[p],
                    output: false,
                    pin: u32::try_from(k).unwrap_or(u32::MAX),
                    value,
                });
            }
        }
        for (k, &l) in t.outs.iter().enumerate() {
            if let Some(value) = konst(st.lit(l)).filter(|_| !fports.is_out(p, k)) {
                hyps.push(PortHyp {
                    module: mods[p],
                    output: true,
                    pin: u32::try_from(k).unwrap_or(u32::MAX),
                    value,
                });
            }
        }
    }
    // SYN0902: per shared module, one more run per instance.
    let shared: Vec<usize> = (0..n)
        .filter(|&c| callers[c].len() >= 2 && !kept[c])
        .collect();
    let counts = craft_kernel::try_map(&shared, |_, &c| {
        let st = &states[c];
        let have: BTreeSet<NodeId> = claims[c].claims.iter().map(|x| x.0).collect();
        let bad: OnceCell<Vec<bool>> = OnceCell::new();
        let mut union: BTreeSet<NodeId> = BTreeSet::new();
        for &(p, ii) in &callers[c] {
            let inst = &topo[p].insts[ii];
            let port = |node: NodeId| match ir.node_kind(node) {
                NodeKind::Input => topo[c]
                    .in_sorted
                    .binary_search_by_key(&node.raw(), |&(r, _)| r)
                    .ok()
                    .and_then(|at| inst.pins.get(topo[c].in_sorted[at].1 as usize))
                    .map_or(Val::X, |&l| states[p].lit(l)),
                NodeKind::InstOut => st.index().local(node).map_or(Val::X, |i| st.val(i)),
                _ => Val::X,
            };
            let mut one = ModState::new(
                ir,
                facts,
                mods[c],
                st.index().clone(),
                &forced_of(mods[c]),
                &|idx| bad.get_or_init(|| module_bad(c, idx)).clone(),
                &port,
                false,
            );
            one.run(ir);
            union.extend(one.summary(ir).claims.into_iter().map(|x| x.0));
        }
        Ok(u32::try_from(union.difference(&have).count()).unwrap_or(u32::MAX))
    })?;
    let mut partial = vec![0u32; n];
    for (&c, k) in shared.iter().zip(counts) {
        partial[c] = k;
    }
    Ok(Rounds {
        claims,
        hyps,
        partial,
        stats: tally,
    })
}

/// The cone flags at the ports as a least fixpoint, by Jacobi rounds over the modules whose
/// flags changed.
#[allow(clippy::too_many_arguments, reason = "the tables of one run")]
fn cone_ports(
    ir: &BitIr,
    facts: &Facts,
    mods: &[craft_bit::BModuleId],
    topo: &[ModTopo],
    callers: &[Vec<(usize, usize)>],
    kept: &[bool],
    idxs: &[Mutex<Option<ModIndex>>],
    pos: &[usize],
    cone: &mut Cone,
) -> Result<(), Diagnostic> {
    let mut dirty: Vec<usize> = (0..mods.len()).collect();
    while !dirty.is_empty() {
        let res = {
            let cone: &Cone = cone;
            craft_kernel::try_map(&dirty, |_, &p| {
                let g = lock(&idxs[p]);
                let Some(idx) = g.as_ref() else {
                    return Ok((Vec::new(), Vec::new()));
                };
                let bad = idx.unsafe_nodes_with(
                    ir,
                    facts,
                    mods[p],
                    &|callee, k| {
                        let c = pos[callee.index()];
                        kept[c] || cone.bad_in[c].get(k).copied().unwrap_or(true)
                    },
                    &|k| cone.bad_out[p].get(k).copied().unwrap_or(false),
                );
                let at = |n: NodeId| idx.local(n).is_some_and(|j| bad[j]);
                let in_bad: Vec<bool> = topo[p].ins.iter().map(|&n| at(n)).collect();
                let mut marks = Vec::new();
                for i in &topo[p].insts {
                    for (k, o) in i.outs.iter().enumerate() {
                        if o.is_some_and(at) {
                            marks.push((i.callee, k));
                        }
                    }
                }
                Ok((in_bad, marks))
            })?
        };
        let mut next: BTreeSet<usize> = BTreeSet::new();
        for (&p, (in_bad, marks)) in dirty.iter().zip(res) {
            let mut up = false;
            for (k, b) in in_bad.into_iter().enumerate() {
                if b && !cone.bad_in[p][k] {
                    cone.bad_in[p][k] = true;
                    up = true;
                }
            }
            if up {
                next.extend(callers[p].iter().map(|&(q, _)| q));
            }
            for (c, k) in marks {
                if let Some(slot) = cone.bad_out[c].get_mut(k)
                    && !*slot
                {
                    *slot = true;
                    next.insert(c);
                }
            }
        }
        dirty = next.into_iter().collect();
    }
    Ok(())
}

/// The forced port bits by module position: (input, output) positions, sorted.
struct ForcedPorts(Vec<(Vec<u32>, Vec<u32>)>);

impl ForcedPorts {
    fn new(
        mods: &[craft_bit::BModuleId],
        _topo: &[ModTopo],
        list: &[(craft_bit::BModuleId, bool, u32)],
    ) -> Self {
        let mut v = vec![(Vec::new(), Vec::new()); mods.len()];
        for &(m, output, k) in list {
            if let Ok(p) = mods.binary_search(&m) {
                if output {
                    v[p].1.push(k);
                } else {
                    v[p].0.push(k);
                }
            }
        }
        for e in &mut v {
            e.0.sort_unstable();
            e.1.sort_unstable();
        }
        ForcedPorts(v)
    }

    fn is_in(&self, p: usize, k: usize) -> bool {
        u32::try_from(k).is_ok_and(|k| self.0[p].0.binary_search(&k).is_ok())
    }

    fn is_out(&self, p: usize, k: usize) -> bool {
        u32::try_from(k).is_ok_and(|k| self.0[p].1.binary_search(&k).is_ok())
    }
}

type Events = BTreeMap<usize, Vec<(u32, Val)>>;

/// The port events after a round, from the states at its end: for every callee of an instance of
/// a changed module the meet over all its instances of what they drive into each input bit; for
/// every changed module that has callers its output bits into the instance outputs.
fn port_events(
    topo: &[ModTopo],
    callers: &[Vec<(usize, usize)>],
    kept: &[bool],
    states: &[Mutex<ModState>],
    changed: &[usize],
    fports: &ForcedPorts,
) -> Events {
    let mut ev: Events = BTreeMap::new();
    let mut below: BTreeSet<usize> = BTreeSet::new();
    for &p in changed {
        for i in &topo[p].insts {
            if !kept[i.callee] {
                below.insert(i.callee);
            }
        }
    }
    for &c in &below {
        for (k, &node) in topo[c].ins.iter().enumerate() {
            let mut v = Val::Unset;
            for &(p, ii) in &callers[c] {
                if let Some(&l) = topo[p].insts[ii].pins.get(k) {
                    v = v.meet(lock(&states[p]).lit(l));
                }
            }
            if fports.is_in(c, k) {
                v = Val::X;
            }
            let st = lock(&states[c]);
            if let Some(i) = st.index().local(node) {
                let old = st.val(i);
                if old.meet(v) != old {
                    ev.entry(c)
                        .or_default()
                        .push((u32::try_from(i).unwrap_or(u32::MAX), v));
                }
            }
        }
    }
    for &c in changed {
        if callers[c].is_empty() || kept[c] {
            continue;
        }
        for (k, &l) in topo[c].outs.iter().enumerate() {
            let v = if fports.is_out(c, k) {
                Val::X
            } else {
                lock(&states[c]).lit(l)
            };
            for &(p, ii) in &callers[c] {
                let Some(Some(node)) = topo[p].insts[ii].outs.get(k) else {
                    continue;
                };
                let st = lock(&states[p]);
                if let Some(i) = st.index().local(*node) {
                    let old = st.val(i);
                    if old.meet(v) != old {
                        ev.entry(p)
                            .or_default()
                            .push((u32::try_from(i).unwrap_or(u32::MAX), v));
                    }
                }
            }
        }
    }
    ev
}

/// Every delivered port that is still `Unset` becomes `X`.
fn unset_to_x(
    topo: &[ModTopo],
    callers: &[Vec<(usize, usize)>],
    kept: &[bool],
    states: &[Mutex<ModState>],
) -> Events {
    let mut ev: Events = BTreeMap::new();
    for (p, t) in topo.iter().enumerate() {
        let st = lock(&states[p]);
        let mut push = |node: NodeId| {
            if let Some(i) = st.index().local(node)
                && st.val(i) == Val::Unset
            {
                ev.entry(p)
                    .or_default()
                    .push((u32::try_from(i).unwrap_or(u32::MAX), Val::X));
            }
        };
        if !callers[p].is_empty() && !kept[p] {
            t.ins.iter().for_each(|&n| push(n));
        }
        for i in &t.insts {
            if !kept[i.callee] {
                i.outs.iter().flatten().for_each(|&n| push(n));
            }
        }
    }
    ev
}
