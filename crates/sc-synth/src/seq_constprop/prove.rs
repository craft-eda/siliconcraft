//! The shared prover of the hold constants (#305).
//!
//! It takes the claims R (a register that only holds its reset value, with that value) and the
//! port hypotheses H (a port bit that is constant at every instance) of the fixpoint, and
//! proves them with SAT. Nothing it is given is trusted.
//!
//! Base, structural: every claim passes the reset rules, read again from the Bit IR in every
//! instance ([`Facts::compute`]; the same rules as the fixpoint, written again here): an
//! asynchronous control that is a listed reset at its active level, or a synchronous one on the
//! top clock port whose step-0 cone is safe; the reset value is the claimed one. A register
//! without such a reset is never accepted. A hypothesis must sit on a module with an instance
//! that is no top and no keep boundary.
//!
//! Obligations, each one `check_comb` of a small circuit against a constant, one module task
//! each (`craft_kernel::try_map`):
//!
//! - claim `r`: the exact next-state function of `r` (data, enable, synchronous and
//!   asynchronous control as one multiplexer tree) is its reset value, with every claimed
//!   register of the module, every input hypothesis of the module and every output hypothesis
//!   of its callees substituted;
//! - output hypothesis `(m, bit, c)`: in `m`, under the same substitution, the bit is `c`;
//! - input hypothesis `(m, bit, c)`: in every parent of `m`, under the parent's substitution,
//!   the literal that drives the pin is `c`.
//!
//! The circuit of one obligation is the cone of its signal, copied into a scratch Bit IR with
//! the substituted nodes as constants and every other leaf (input, register, cell output,
//! instance output) as a free input. It is compared with a scratch module that drives the
//! constant. Every query has a fresh solver and the budget of the call, so its answer depends
//! on the query alone, not on the other queries or on the threads.
//!
//! Order: the hypotheses are used jointly. The plan builds an order on the instance port bits
//! and drops a hypothesis on a real cycle; this prover takes the order from the verifier
//! instead. The verifier refuses every loop through logic, also through instance ports
//! (`BIT0103`; a test of `tests/it/hold.rs` builds one), so the graph of the instance port bits
//! is acyclic and the joint substitution is sound by induction on the combinational depth: a
//! hypothesis is proved from signals that are upstream of it, so none rests on itself. The
//! precondition is a Bit IR without a loop or a recursion (`BIT0103`, `BIT0111`): the pass and
//! the golden side of `synth.check` run that filter of the verifier before they call the
//! prover, whatever `run.self_check` says, and `Prover::new` asserts it in debug builds.
//! A hypothesis is therefore never dropped as cyclic.
//!
//! Houdini: rounds are Jacobi (each round proves every item under the set of the round
//! before). A refutation is a fault ([`SYN0912`]): the fixpoint is sound
//! and an item that is assumed is only ever substituted, so a refuted item is refuted whatever
//! the rest. An item that the solver does not decide within the budget is dropped; the caller
//! runs the fixpoint again without it (`rerun`), the modules the change reaches are proved again
//! and the others keep their result. The set shrinks every round that drops, so it ends.
//!
//! Parallel work: one task per module; memory is threads times the cone of one query (scratch
//! circuits and a solver) plus the verdicts, one per item. The serial parts are the merge of the
//! verdicts per round and the choice of the modules to prove again, linear in the items. Output
//! is the same at any thread count: verdicts are merged in module order and every query is
//! deterministic.

#![allow(
    clippy::many_single_char_names,
    reason = "a, b, m, n, s, c, f read best as the circuits and signals of the proofs"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_bit::{BInstId, BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind, SetReset};
use craft_kernel::{Job, try_map};
use craft_sat::BatSolver;
use sc_check::{CheckOpts, OutStatus, check_comb, comb_cut, id_key, pair};

use super::cone::{ModIndex, is_listed};
use super::facts::{Facts, HoldInputs};
use crate::codes::{SYN0912, SYN0913};

/// A port hypothesis: bit `index` (in port order) of the inputs, or of the outputs with
/// `output`, of `module` is the constant `value` at every instance.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hyp {
    /// The module.
    pub module: BModuleId,
    /// An output bit; otherwise an input bit.
    pub output: bool,
    /// The position among the ports of that direction, in port order.
    pub index: usize,
    /// The constant.
    pub value: bool,
}

/// The claims and hypotheses under proof.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProofSet {
    /// The claims by module (indexed by the raw module ID), each sorted by node.
    pub claims: Vec<Vec<(NodeId, bool)>>,
    /// The hypotheses, sorted.
    pub hyps: Vec<Hyp>,
}

impl ProofSet {
    /// The set with the claims of `claims` (module, node, value) and the hypotheses `hyps`.
    #[must_use]
    pub fn new(claims: &[(BModuleId, NodeId, bool)], hyps: &[Hyp]) -> ProofSet {
        let mut set = ProofSet::default();
        for &(m, n, v) in claims {
            let i = m.raw() as usize;
            if set.claims.len() <= i {
                set.claims.resize(i + 1, Vec::new());
            }
            set.claims[i].push((n, v));
        }
        for c in &mut set.claims {
            c.sort();
            c.dedup();
        }
        set.hyps = hyps.to_vec();
        set.hyps.sort();
        set.hyps.dedup();
        set
    }

    /// The claims of module `m`.
    #[must_use]
    pub fn claims_of(&self, m: BModuleId) -> &[(NodeId, bool)] {
        self.claims.get(m.raw() as usize).map_or(&[], Vec::as_slice)
    }

    /// Every claim as (module, node, value), in module and node order.
    #[must_use]
    pub fn all_claims(&self) -> Vec<(BModuleId, NodeId, bool)> {
        let mut out = Vec::new();
        for (i, c) in self.claims.iter().enumerate() {
            let m = BModuleId::new(u32::try_from(i).unwrap_or(u32::MAX));
            out.extend(c.iter().map(|&(n, v)| (m, n, v)));
        }
        out
    }

    /// The number of claims and hypotheses.
    #[must_use]
    pub fn len(&self) -> usize {
        self.claims.iter().map(Vec::len).sum::<usize>() + self.hyps.len()
    }

    /// Whether there is nothing to prove.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The callback that runs the fixpoint again with the dropped items unknown.
pub type Rerun<'a> = dyn FnMut(&ProofSet, &[Dropped]) -> Result<ProofSet, Diagnostic> + 'a;

/// An item that was dropped as undecided.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Dropped {
    /// A claim of the module.
    Claim(BModuleId, NodeId),
    /// A hypothesis: module, output, index.
    Hyp(BModuleId, bool, usize),
}

/// What the prover did.
#[derive(Debug, Default)]
pub struct Proof {
    /// The set that is proved.
    pub set: ProofSet,
    /// The rounds run.
    pub rounds: u32,
    /// The queries run over all rounds (an item whose cone did not change keeps its verdict).
    pub queries: u32,
    /// The notes `SYN0913`, in module order.
    pub notes: Vec<Diagnostic>,
}

/// The key of one obligation inside a module.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Claim(NodeId),
    Out(usize),
    In {
        callee: BModuleId,
        index: usize,
        inst: BInstId,
    },
}

/// The verdict on one obligation.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Verdict {
    Equal,
    Undecided,
    Refuted(String),
}

/// The last round, for the items that need no new proof: the set it proved, its verdicts
/// and the nodes each cone read.
struct Reuse<'a> {
    old: &'a ProofSet,
    items: &'a [Vec<(Key, Verdict)>],
    deps: &'a [BTreeMap<Key, Vec<NodeId>>],
}

/// What a query asks.
enum Goal {
    /// The next state of the register is the value.
    Next(NodeId, bool),
    /// The literal is the value.
    Lit(Lit, bool),
}

/// The verdicts of one module.
struct ModuleVerdicts {
    module: BModuleId,
    items: Vec<(Key, Verdict)>,
    /// The substituted nodes that the cone of each item read: the item must be proved again
    /// when one of them is no longer substituted, and only then.
    deps: BTreeMap<Key, Vec<NodeId>>,
    /// The queries that were run (the others kept their verdict).
    queries: u32,
    work: u64,
}

/// The ports of `m` with direction `dir`, in port order: the literal of an input node, the
/// driver of an output.
fn port_lits(ir: &BitIr, m: BModuleId, dir: BitPortDir) -> Vec<Lit> {
    ir.ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .filter(|p| p.dir == dir)
        .map(|p| Lit::from_raw(p.driver))
        .collect()
}

fn reg_name(ir: &BitIr, n: NodeId) -> String {
    ir.seq_of(n)
        .map_or_else(|| n.to_string(), |s| ir.str(ir.seq_name(s)).to_owned())
}

pub(crate) fn konst(v: bool) -> Lit {
    if v { Lit::TRUE } else { Lit::FALSE }
}

/// The view of a set that the module tasks read.
struct View<'a> {
    set: &'a ProofSet,
    /// (module, output, index) to value.
    map: BTreeMap<(BModuleId, bool, usize), bool>,
    /// The hypotheses by module (raw ID).
    by_module: Vec<Vec<Hyp>>,
}

impl<'a> View<'a> {
    fn new(set: &'a ProofSet, slots: usize) -> View<'a> {
        let mut map = BTreeMap::new();
        let mut by_module = vec![Vec::new(); slots];
        for &h in &set.hyps {
            map.insert((h.module, h.output, h.index), h.value);
            by_module[h.module.raw() as usize].push(h);
        }
        View {
            set,
            map,
            by_module,
        }
    }

    fn hyps_of(&self, m: BModuleId) -> &[Hyp] {
        self.by_module
            .get(m.raw() as usize)
            .map_or(&[], Vec::as_slice)
    }
}

/// The context of one proof: the Bit IR, the facts read again from it and the budget.
pub struct Prover<'a> {
    ir: &'a BitIr,
    facts: Facts,
    opts: &'a CheckOpts,
    /// The modules that no hypothesis may sit on: no instance, tops and keep boundaries.
    closed: BTreeSet<BModuleId>,
    /// The parents of each module (raw ID), sorted.
    parents: Vec<Vec<BModuleId>>,
    modules: Vec<BModuleId>,
}

impl<'a> Prover<'a> {
    /// A prover for `ir`. The reset and clock facts are read from `ir` here.
    #[must_use]
    pub fn new(
        ir: &'a BitIr,
        inputs: &HoldInputs,
        (tops, kept): (&[BModuleId], &[BModuleId]),
        opts: &'a CheckOpts,
    ) -> Prover<'a> {
        // The prover relies on the verifier: no loop through logic exists, also not through
        // instance ports (BIT0103), and the hierarchy is no recursion (BIT0111), so the graph of
        // the instance port bits is acyclic and the joint substitution of the hypotheses is
        // sound by depth. Callers run the filter for `BIT0103` and `BIT0111` first.
        debug_assert!(
            craft_bit::verify(ir, &craft_db::DpRegionTable::default())
                .diags
                .iter()
                .all(|d| !matches!(d.code().as_str(), "BIT0103" | "BIT0111")),
            "the prover needs a Bit IR without loops through logic"
        );
        let modules = ir.modules();
        let slots = modules
            .iter()
            .map(|m| m.raw() as usize + 1)
            .max()
            .unwrap_or(0);
        let mut parents: Vec<Vec<BModuleId>> = vec![Vec::new(); slots];
        for &m in &modules {
            for i in ir.insts_of(m) {
                parents[ir.inst_callee(i).raw() as usize].push(m);
            }
        }
        for p in &mut parents {
            p.sort();
            p.dedup();
        }
        let mut closed: BTreeSet<BModuleId> = tops.iter().chain(kept).copied().collect();
        closed.extend(
            modules
                .iter()
                .copied()
                .filter(|m| parents[m.raw() as usize].is_empty()),
        );
        Prover {
            ir,
            facts: Facts::compute(ir, inputs, kept),
            opts,
            closed,
            parents,
            modules,
        }
    }

    /// The facts the prover read.
    #[must_use]
    pub fn facts(&self) -> &Facts {
        &self.facts
    }

    fn slots(&self) -> usize {
        self.parents.len()
    }

    /// The structural rules of the hypotheses. The ports of a module are read once for each
    /// direction, whatever the number of its hypotheses.
    fn base_hyps(&self, set: &ProofSet) -> Result<(), Diagnostic> {
        let live: BTreeSet<BModuleId> = self.modules.iter().copied().collect();
        let mut widths: BTreeMap<(BModuleId, bool), usize> = BTreeMap::new();
        for (i, c) in set.claims.iter().enumerate() {
            let m = BModuleId::new(u32::try_from(i).unwrap_or(u32::MAX));
            if !c.is_empty() && !live.contains(&m) {
                return Err(Diagnostic::new(
                    SYN0912,
                    format!("a claim on {m}, which is not a live module of the Bit IR"),
                ));
            }
        }
        for h in &set.hyps {
            if !live.contains(&h.module) {
                return Err(Diagnostic::new(
                    SYN0912,
                    format!(
                        "a hypothesis on {}, which is not a live module of the Bit IR",
                        h.module
                    ),
                ));
            }
            let name = self.ir.module_name(h.module);
            let dir = if h.output {
                BitPortDir::Out
            } else {
                BitPortDir::In
            };
            let width = *widths
                .entry((h.module, h.output))
                .or_insert_with(|| port_lits(self.ir, h.module, dir).len());
            let what = format!(
                "the {} bit {} of module {name}",
                if h.output { "output" } else { "input" },
                h.index
            );
            let why = if self.closed.contains(&h.module) {
                Some("the module has no instance, is a top or is a keep boundary")
            } else if h.index >= width {
                Some("the module has no such port bit")
            } else {
                None
            };
            if let Some(why) = why {
                return Err(Diagnostic::new(
                    SYN0912,
                    format!("hypothesis that {what} is {}: {why}", u8::from(h.value)),
                )
                .with_payload(serde_json::json!({ "module": name, "index": h.index })));
            }
        }
        Ok(())
    }

    /// The modules that have an obligation under `set`: with a claim, with a hypothesis, or a
    /// parent of a module with one.
    fn touched(&self, set: &ProofSet) -> BTreeSet<BModuleId> {
        let mut out = BTreeSet::new();
        for &m in &self.modules {
            if !set.claims_of(m).is_empty() {
                out.insert(m);
            }
        }
        for h in &set.hyps {
            out.insert(h.module);
            out.extend(self.parents[h.module.raw() as usize].iter().copied());
        }
        out
    }

    /// Proves `set` and drops what the solver does not decide.
    ///
    /// `rerun(set, dropped)` gives the set that the fixpoint finds when the items of `dropped`
    /// are unknown; whatever it adds is ignored, so it can only shrink the set.
    ///
    /// # Errors
    /// `SYN0912` for a refuted item (the first, in module order), `KRN0002` and `KRN0003` from
    /// the job, the diagnostics of the check.
    pub fn prove(
        &self,
        start: ProofSet,
        job: &Job,
        rerun: &mut Rerun<'_>,
    ) -> Result<Proof, Diagnostic> {
        self.base_hyps(&start)?;
        let mut set = start;
        let mut dirty = self.touched(&set);
        let mut results: Vec<Vec<(Key, Verdict)>> = vec![Vec::new(); self.slots()];
        let mut deps: Vec<BTreeMap<Key, Vec<NodeId>>> = vec![BTreeMap::new(); self.slots()];
        // The set of the last round, once there was one: the items whose cones do not read a
        // node that left the substitution keep their verdict (the query is the same).
        let mut last: Option<ProofSet> = None;
        let mut proof = Proof::default();
        let mut notes: BTreeMap<BModuleId, (u32, u32)> = BTreeMap::new();
        loop {
            job.check()?;
            proof.rounds += 1;
            let mods: Vec<BModuleId> = dirty.iter().copied().collect();
            let reuse = last.as_ref().map(|old| Reuse {
                old,
                items: &results,
                deps: &deps,
            });
            for r in self.round(&set, &mods, job, reuse.as_ref())? {
                proof.queries = proof.queries.saturating_add(r.queries);
                results[r.module.raw() as usize] = r.items;
                deps[r.module.raw() as usize] = r.deps;
            }
            // Undecided items are dropped; a refutation was an error above. The caller's `rerun`
            // takes the dependents of the dropped items out of the set, so no refutation can
            // rest on a dropped item.
            let mut undecided: BTreeSet<Dropped> = BTreeSet::new();
            for (i, items) in results.iter().enumerate() {
                let m = BModuleId::new(u32::try_from(i).unwrap_or(u32::MAX));
                for (k, v) in items {
                    let item = match *k {
                        Key::Claim(n) => Dropped::Claim(m, n),
                        Key::Out(x) => Dropped::Hyp(m, true, x),
                        Key::In { callee, index, .. } => Dropped::Hyp(callee, false, index),
                    };
                    match v {
                        Verdict::Undecided => {
                            undecided.insert(item);
                        }
                        Verdict::Refuted(_) | Verdict::Equal => {}
                    }
                }
            }
            if undecided.is_empty() {
                break;
            }
            let dropped: Vec<Dropped> = undecided.iter().copied().collect();
            let proposed = rerun(&set, &dropped)?;
            let next = shrink(&set, &proposed, &dropped);
            for d in &undecided {
                notes.entry(dropped_module(*d)).or_default().0 += 1;
            }
            self.count_dependents(&set, &next, &dropped, &mut notes);
            dirty = self.reached(&set, &next);
            // The verdicts of a module that the change reaches stay until its round gives new
            // ones: an item that did not read a changed node keeps its verdict in it.
            last = Some(set);
            set = next;
        }
        proof.set = set;
        let budget = self
            .opts
            .budget
            .conflicts
            .map_or_else(|| "no".to_owned(), |c| c.to_string());
        for (m, (undecided, dependents)) in notes {
            let name = self.ir.module_name(m);
            proof.notes.push(
                Diagnostic::new(
                    SYN0913,
                    format!(
                        "module {name}: {undecided} claims or hypotheses not decided within {budget} conflicts were dropped, and {dependents} more that rest on them"
                    ),
                )
                .with_payload(serde_json::json!({
                    "module": name,
                    "undecided": undecided,
                    "dependents": dependents,
                })),
            );
        }
        Ok(proof)
    }

    /// Proves `set` once, as it is: every item must be proved, with the same queries as the
    /// last round of [`Prover::prove`] on that set.
    ///
    /// # Errors
    /// The refutation as `SYN0912`; for an item that is not decided, `SYN0913`'s meaning has
    /// no error code of its own here: the message is returned as the error of the caller's
    /// choice in `Err((module, message))`.
    pub fn verify(&self, set: &ProofSet, job: &Job) -> Result<Result<(), String>, Diagnostic> {
        self.base_hyps(set)?;
        let mods: Vec<BModuleId> = self.touched(set).into_iter().collect();
        for r in self.round(set, &mods, job, None)? {
            for (k, v) in r.items {
                match v {
                    Verdict::Equal => {}
                    Verdict::Undecided => {
                        return Ok(Err(format!(
                            "module {}: {} is not decided again within the budget",
                            self.ir.module_name(r.module),
                            self.key_name(r.module, k)
                        )));
                    }
                    Verdict::Refuted(why) => {
                        return Ok(Err(format!(
                            "module {}: {} is refuted: {why}",
                            self.ir.module_name(r.module),
                            self.key_name(r.module, k)
                        )));
                    }
                }
            }
        }
        Ok(Ok(()))
    }

    fn key_name(&self, m: BModuleId, k: Key) -> String {
        match k {
            Key::Claim(n) => format!("the claim on register {}", reg_name(self.ir, n)),
            Key::Out(i) => format!("the hypothesis on output bit {i}"),
            Key::In {
                callee,
                index,
                inst,
            } => format!(
                "the hypothesis on input bit {index} of {} at instance {} of {}",
                self.ir.module_name(callee),
                self.ir.str(self.ir.inst_name(inst)),
                self.ir.module_name(m)
            ),
        }
    }

    /// One round: the modules `mods` in parallel, results in module order; the work of the
    /// queries is charged to `job` in that order afterwards.
    fn round(
        &self,
        set: &ProofSet,
        mods: &[BModuleId],
        job: &Job,
        reuse: Option<&Reuse<'_>>,
    ) -> Result<Vec<ModuleVerdicts>, Diagnostic> {
        let view = View::new(set, self.slots());
        let old_view = reuse.map(|r| View::new(r.old, self.slots()));
        let out = try_map(mods, |_, &m| {
            let child = job.child(None);
            let again = reuse.zip(old_view.as_ref());
            let mut r = self.check_module(&view, m, &child, again)?;
            r.work = child.progress().done;
            Ok(r)
        })?;
        for r in &out {
            job.charge(r.work)?;
        }
        // The first refutation, in module order.
        for r in &out {
            for (k, v) in &r.items {
                if let Verdict::Refuted(why) = v {
                    let name = self.ir.module_name(r.module);
                    return Err(Diagnostic::new(
                        SYN0912,
                        format!(
                            "module {name}: {} is refuted: {why}",
                            self.key_name(r.module, *k)
                        ),
                    )
                    .with_payload(serde_json::json!({ "module": name })));
                }
            }
        }
        Ok(out)
    }

    /// The modules that must be proved again when `old` becomes `new`.
    fn reached(&self, old: &ProofSet, new: &ProofSet) -> BTreeSet<BModuleId> {
        let mut out = BTreeSet::new();
        for &m in &self.modules {
            if old.claims_of(m) != new.claims_of(m) {
                out.insert(m);
            }
        }
        for h in old
            .hyps
            .iter()
            .filter(|h| new.hyps.binary_search(h).is_err())
        {
            out.insert(h.module);
            out.extend(self.parents[h.module.raw() as usize].iter().copied());
        }
        out
    }

    /// The items that went with the dropped ones, per module.
    fn count_dependents(
        &self,
        old: &ProofSet,
        new: &ProofSet,
        dropped: &[Dropped],
        notes: &mut BTreeMap<BModuleId, (u32, u32)>,
    ) {
        for &m in &self.modules {
            let gone = old
                .claims_of(m)
                .iter()
                .filter(|c| new.claims_of(m).binary_search(c).is_err())
                .filter(|c| dropped.binary_search(&Dropped::Claim(m, c.0)).is_err())
                .count();
            if gone > 0 {
                notes.entry(m).or_default().1 += u32::try_from(gone).unwrap_or(u32::MAX);
            }
        }
        for h in old
            .hyps
            .iter()
            .filter(|h| new.hyps.binary_search(h).is_err())
        {
            if dropped
                .binary_search(&Dropped::Hyp(h.module, h.output, h.index))
                .is_err()
            {
                notes.entry(h.module).or_default().1 += 1;
            }
        }
    }

    /// The substitution of module `m`: its claimed registers, its input bits with a
    /// hypothesis and the instance outputs whose callee output has one.
    fn substitution(&self, view: &View<'_>, m: BModuleId) -> BTreeMap<NodeId, bool> {
        let ir = self.ir;
        let mut sub: BTreeMap<NodeId, bool> =
            view.set.claims_of(m).iter().map(|&(n, v)| (n, v)).collect();
        if view.map.is_empty() {
            return sub;
        }
        let ins = view.hyps_of(m).iter().any(|h| !h.output);
        if ins {
            let lits = port_lits(ir, m, BitPortDir::In);
            for h in view.hyps_of(m).iter().filter(|h| !h.output) {
                if let Some(l) = lits.get(h.index) {
                    sub.insert(l.node(), h.value);
                }
            }
        }
        if !ir.insts_of(m).is_empty() {
            for n in ir.nodes_of(m) {
                if ir.node_kind(n) != NodeKind::InstOut {
                    continue;
                }
                let [inst, pin] = ir.fanins(n).map(Lit::raw);
                let callee = ir.inst_callee(BInstId::new(inst));
                if let Some(&v) = view.map.get(&(callee, true, pin as usize)) {
                    sub.insert(n, v);
                }
            }
        }
        sub
    }

    /// Proves every obligation of module `m`.
    fn check_module(
        &self,
        view: &View<'_>,
        m: BModuleId,
        job: &Job,
        again: Option<(&Reuse<'_>, &View<'_>)>,
    ) -> Result<ModuleVerdicts, Diagnostic> {
        let ir = self.ir;
        let sub = self.substitution(view, m);
        // The nodes that were substituted in the last round and are not now: an item whose
        // cone did not read one of them, and that was equal, is equal again (the substitution
        // only shrinks, so a leaf that was free stays free).
        let changed: Option<BTreeSet<NodeId>> = again.map(|(_, old)| {
            self.substitution(old, m)
                .into_iter()
                .filter(|(n, v)| sub.get(n) != Some(v))
                .map(|(n, _)| n)
                .collect()
        });
        let keep = |k: Key| -> Option<Vec<NodeId>> {
            let ((r, _), changed) = again.zip(changed.as_ref())?;
            let at = m.raw() as usize;
            let old = r.items.get(at)?.iter().find(|(x, _)| *x == k)?;
            let d = r.deps.get(at)?.get(&k)?;
            (old.1 == Verdict::Equal && d.iter().all(|n| !changed.contains(n))).then(|| d.clone())
        };
        let mut items: Vec<(Key, Verdict)> = Vec::new();
        let mut asks: Vec<(Key, Goal)> = Vec::new();
        let mut unsafe_nodes: Option<(ModIndex, Vec<bool>)> = None;
        for &(n, v) in view.set.claims_of(m) {
            match self.base(m, n, v, &mut unsafe_nodes) {
                Ok(()) => asks.push((Key::Claim(n), Goal::Next(n, v))),
                Err(why) => items.push((Key::Claim(n), Verdict::Refuted(why))),
            }
        }
        let outs = port_lits(ir, m, BitPortDir::Out);
        for h in view.hyps_of(m).iter().filter(|h| h.output) {
            if let Some(&l) = outs.get(h.index) {
                asks.push((Key::Out(h.index), Goal::Lit(l, h.value)));
            }
        }
        for i in ir.insts_of(m) {
            let callee = ir.inst_callee(i);
            let pins = ir.inst_inputs(i);
            for h in view.hyps_of(callee).iter().filter(|h| !h.output) {
                if let Some(&l) = pins.get(h.index) {
                    asks.push((
                        Key::In {
                            callee,
                            index: h.index,
                            inst: i,
                        },
                        Goal::Lit(l, h.value),
                    ));
                }
            }
        }
        // The queries are independent (a fresh scratch circuit and solver each), so they run in
        // parallel even when the module is the whole flat design; each has a child job and the
        // work is charged to `job` in query order afterwards, so the verdicts and the work do
        // not depend on the thread count. Memory: a query holds one cone and one solver, and a
        // query task never waits, so at most one of each per thread. A module task holds its
        // substitution, its asks and its verdicts with their dependencies, which are sized by
        // the claims of that module; a thread that waits for its queries may take another
        // module task, so the module tasks in flight are not bounded by the thread count: in
        // the worst case every module holds its tables at once, and the sum is bounded by the
        // claims of the design (a node and a few dependency nodes a claim).
        let mut deps: BTreeMap<Key, Vec<NodeId>> = BTreeMap::new();
        let mut todo: Vec<&(Key, Goal)> = Vec::new();
        for a in &asks {
            match keep(a.0) {
                Some(d) => {
                    items.push((a.0, Verdict::Equal));
                    deps.insert(a.0, d);
                }
                None => todo.push(a),
            }
        }
        let done = try_map(&todo, |_, (_, goal)| {
            let child = job.child(None);
            let v = self.decide(m, &sub, goal, &child)?;
            Ok((v, child.progress().done))
        })?;
        for (a, ((v, d), work)) in todo.iter().zip(done) {
            job.charge(work)?;
            items.push((a.0, v));
            deps.insert(a.0, d);
        }
        items.sort_by_key(|x| x.0);
        Ok(ModuleVerdicts {
            module: m,
            items,
            deps,
            queries: u32::try_from(todo.len()).unwrap_or(u32::MAX),
            work: 0,
        })
    }

    /// The value that register `n` of `m` is reset to when it passes the base rules (a listed
    /// reset at its active level, and for a synchronous one the top clock and a step-0 cone
    /// that step 0 overrides), else `None`: the hint of `synth.check` for a register that the
    /// netlist lacks. A register without a reset is never a hint.
    pub(crate) fn base_value(
        &self,
        m: BModuleId,
        n: NodeId,
        bad: &mut Option<(ModIndex, Vec<bool>)>,
    ) -> Option<bool> {
        [false, true]
            .into_iter()
            .find(|&v| self.base(m, n, v, bad).is_ok())
    }

    /// The base rules of claim `n` with value `v`, read from the Bit IR.
    pub(crate) fn base(
        &self,
        m: BModuleId,
        n: NodeId,
        v: bool,
        bad: &mut Option<(ModIndex, Vec<bool>)>,
    ) -> Result<(), String> {
        let (ir, facts) = (self.ir, &self.facts);
        if !ir.is_alive(n) || ir.node_module(n) != Some(m) || ir.node_kind(n) != NodeKind::Dff {
            return Err(format!("{n} is not a live register of the module"));
        }
        let name = reg_name(ir, n);
        let info = ir
            .seq_of(n)
            .map(|s| ir.seq_info(s))
            .ok_or("no register row")?;
        let rv = if let Some((_, sr)) = info.async_ctrl.filter(|&(c, _)| is_listed(ir, facts, m, c))
        {
            sr
        } else {
            let Some((_, sr)) = info.sync_ctrl.filter(|&(c, _)| is_listed(ir, facts, m, c)) else {
                return Err(format!(
                    "register {name} has no reset that is a listed port at its active level"
                ));
            };
            if info
                .clk
                .is_none_or(|c| facts.of_lit(ir, m, c).clock.is_none())
            {
                return Err(format!(
                    "register {name} has a synchronous reset on a clock that is not the top clock port"
                ));
            }
            let (idx, unsafe_) = bad.get_or_insert_with(|| {
                let idx = ModIndex::build(ir, m);
                let u = idx.unsafe_nodes(ir, facts, m);
                (idx, u)
            });
            if idx.local(n).is_none_or(|i| unsafe_[i]) {
                return Err(format!(
                    "register {name} has a synchronous reset whose step-0 cone reaches state that step 0 does not override"
                ));
            }
            sr
        };
        if (rv == SetReset::Set) != v {
            return Err(format!(
                "register {name} resets to {}, not to {}",
                u8::from(rv == SetReset::Set),
                u8::from(v)
            ));
        }
        Ok(())
    }

    /// One query: the goal under the substitution of module `m`.
    fn decide(
        &self,
        m: BModuleId,
        sub: &BTreeMap<NodeId, bool>,
        goal: &Goal,
        job: &Job,
    ) -> Result<(Verdict, Vec<NodeId>), Diagnostic> {
        let mut cone = Cone::new(self.ir, sub);
        let (f, c) = match *goal {
            Goal::Lit(l, c) => (cone.lit(l)?, c),
            Goal::Next(n, c) => (cone.next_state(n)?, c),
        };
        let mut used = std::mem::take(&mut cone.used);
        used.sort_unstable();
        used.dedup();
        let (mut a, ma) = (cone.out, cone.m);
        a.add_output(ma, "o", 0, f)?;
        let mut b = BitIr::new();
        let mb = b.add_module("q");
        for k in 0..cone.leaves {
            b.add_input(mb, "i", k)?;
        }
        b.add_output(mb, "o", 0, konst(c))?;
        let pairs = pair(
            &comb_cut(&a, ma),
            &comb_cut(&b, mb),
            &id_key(&a),
            &id_key(&b),
        )?;
        let rep = check_comb(
            (&a, ma),
            (&b, mb),
            &pairs,
            self.opts,
            &mut BatSolver::new(),
            job,
        )?;
        let verdict = match rep.outputs.first().map(|o| &o.1) {
            Some(OutStatus::Equal) => Verdict::Equal,
            Some(OutStatus::Differs(cex)) => Verdict::Refuted(format!(
                "the next-state function or signal is not {} (a counterexample over {} free signals of module {})",
                u8::from(c),
                cex.len(),
                self.ir.module_name(m)
            )),
            _ => Verdict::Undecided,
        };
        Ok((verdict, used))
    }
}

/// `proposed` limited to what `old` holds and without the dropped items.
fn shrink(old: &ProofSet, proposed: &ProofSet, dropped: &[Dropped]) -> ProofSet {
    let mut out = ProofSet::default();
    for (i, c) in old.claims.iter().enumerate() {
        let m = BModuleId::new(u32::try_from(i).unwrap_or(u32::MAX));
        let keep: Vec<(NodeId, bool)> = c
            .iter()
            .copied()
            .filter(|x| proposed.claims_of(m).binary_search(x).is_ok())
            .filter(|x| dropped.binary_search(&Dropped::Claim(m, x.0)).is_err())
            .collect();
        out.claims.push(keep);
    }
    out.hyps = old
        .hyps
        .iter()
        .copied()
        .filter(|h| proposed.hyps.binary_search(h).is_ok())
        .filter(|h| {
            dropped
                .binary_search(&Dropped::Hyp(h.module, h.output, h.index))
                .is_err()
        })
        .collect();
    out
}

fn dropped_module(d: Dropped) -> BModuleId {
    match d {
        Dropped::Claim(m, _) | Dropped::Hyp(m, _, _) => m,
    }
}

/// The copy of cones of one module into a scratch Bit IR.
pub(crate) struct Cone<'a> {
    src: &'a BitIr,
    sub: &'a BTreeMap<NodeId, bool>,
    pub(crate) out: BitIr,
    pub(crate) m: BModuleId,
    map: BTreeMap<NodeId, Lit>,
    pub(crate) leaves: u32,
    /// The source node of each free input of the copy, by input index.
    pub(crate) leaf_nodes: Vec<NodeId>,
    /// The substituted nodes that the copy read.
    used: Vec<NodeId>,
}

impl<'a> Cone<'a> {
    pub(crate) fn new(src: &'a BitIr, sub: &'a BTreeMap<NodeId, bool>) -> Cone<'a> {
        let mut out = BitIr::new();
        let m = out.add_module("q");
        let mut map = BTreeMap::new();
        map.insert(NodeId::new(0), Lit::FALSE);
        Cone {
            src,
            sub,
            out,
            m,
            map,
            leaves: 0,
            leaf_nodes: Vec::new(),
            used: Vec::new(),
        }
    }

    /// The scratch literal of `l`: the cone of its node is copied first, in post order with an
    /// explicit stack, so a gate is copied after both its fanins whatever their node IDs. A
    /// fanin that is not copied (a loop) is an error, never a constant.
    pub(crate) fn lit(&mut self, l: Lit) -> Result<Lit, Diagnostic> {
        let mut open: BTreeSet<NodeId> = BTreeSet::new();
        let mut stack = vec![(l.node(), false)];
        while let Some((n, done)) = stack.pop() {
            if done {
                open.remove(&n);
                let x = match self.src.node_kind(n) {
                    NodeKind::And | NodeKind::Xor => {
                        let [fa, fb] = self.src.fanins(n);
                        let (a, b) = (self.mapped(fa)?, self.mapped(fb)?);
                        if self.src.node_kind(n) == NodeKind::And {
                            self.out.and(self.m, a, b, None)?
                        } else {
                            self.out.xor(self.m, a, b, None)?
                        }
                    }
                    _ => {
                        if let Some(&v) = self.sub.get(&n) {
                            self.used.push(n);
                            konst(v)
                        } else {
                            let k = self.leaves;
                            self.leaves += 1;
                            self.leaf_nodes.push(n);
                            self.out.add_input(self.m, "i", k)?
                        }
                    }
                };
                self.map.insert(n, x);
                continue;
            }
            if self.map.contains_key(&n) {
                continue;
            }
            if !open.insert(n) {
                return Err(loop_fault(n));
            }
            stack.push((n, true));
            if matches!(self.src.node_kind(n), NodeKind::And | NodeKind::Xor) {
                for f in self.src.fanins(n) {
                    stack.push((f.node(), false));
                }
            }
        }
        self.mapped(l)
    }

    fn mapped(&self, l: Lit) -> Result<Lit, Diagnostic> {
        let x = self
            .map
            .get(&l.node())
            .copied()
            .ok_or_else(|| loop_fault(l.node()))?;
        Ok(if l.is_compl() { x.not() } else { x })
    }

    fn mux(&mut self, s: Lit, a: Lit, b: Lit) -> Result<Lit, Diagnostic> {
        let x = self.out.and(self.m, s, a, None)?;
        let y = self.out.and(self.m, s.not(), b, None)?;
        self.out.xor(self.m, x, y, None)
    }

    /// The next state of register `n` as one multiplexer tree: the asynchronous control over
    /// the synchronous one over the enable over the data.
    fn next_state(&mut self, n: NodeId) -> Result<Lit, Diagnostic> {
        let Some(info) = self.src.seq_of(n).map(|s| self.src.seq_info(s)) else {
            return Ok(Lit::FALSE);
        };
        let q = self.lit(Lit::new(n, false))?;
        let mut nxt = self.lit(info.data)?;
        if let Some(en) = info.en {
            let en = self.lit(en)?;
            nxt = self.mux(en, nxt, q)?;
        }
        for (c, sr) in info.sync_ctrl.into_iter().chain(info.async_ctrl) {
            let c = self.lit(c)?;
            nxt = self.mux(c, konst(sr == SetReset::Set), nxt)?;
        }
        Ok(nxt)
    }
}

pub(crate) fn loop_fault(n: NodeId) -> Diagnostic {
    Diagnostic::new(
        SYN0912,
        format!("{n} is on a loop through logic, so its cone cannot be copied for the proof"),
    )
}
