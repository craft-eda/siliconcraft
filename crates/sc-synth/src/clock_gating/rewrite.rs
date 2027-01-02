//! The data rewrite of the hold search (`Cgt_ManDeriveGatedAig` of ABC `cgt`, area mode, in
//! its least form). A flop that has no enable and got the gate of a found enable `g` loads only
//! when `g` holds, and then its hold condition `c = !g` has one value. So in the data cones of
//! the bits that get the gate, the node of `c` is replaced by that constant, and the gates that
//! read it are hashed again (`BitSink`: constants fold, equal gates are made once).
//!
//! The substitution is made for a gate only when every reader of the node of `c` is a gate of
//! those data cones and no flop, port or instance pin outside reads it (cgt's "complete" gate).
//! A node that fails the test stays and is counted (`SYN1221`).
//!
//! The data of a bit is rebuilt, not edited in place: a gate of the cone that other logic reads
//! would change for that logic too. The rebuilt cone is new nodes, and `BitIr::set_seq_data`
//! gives the flop the new data. The old nodes stay for `dce`. Only a gate that reads the
//! condition, directly or not, is made again; a node with a region tag is a leaf here (a
//! region keeps its mark), so a reader with a tag makes the test fail.
//!
//! The obligation of each bit is the relation [`RelKind::Rewrite`], `(g & !r) -> d2 == d`. It is
//! proved by SAT on the Bit IR with the new nodes in it; a rewrite that is not proved is not
//! applied (the data stays) and is counted (`SYN1225`). The nodes it made stay too, and the
//! record keeps the bit with no relation, so the replay of the refinement makes the same nodes.
//!
//! Parallel work: the cones, the reader test of each gate and the proofs run in parallel (by
//! gate, by relation, dearest first); the reader test is one `BitIr::reads_of` over the design
//! for all conditions, as the latch take does. The creation of nodes is serial (a cone that
//! reads the condition, one sink for each module and found enable, edit-sized: it grows with the data cones of
//! the gated bits that read their condition, not with the design). The output is the same at
//! any thread count: groups are in order of (module, enable), bits in element order, and the
//! walk of a cone has one fixed order. Only the gates that read the condition are walked by the
//! serial part (`dep`, found in the parallel part), the rest of a cone is a leaf there. Memory:
//! for each gate in flight, the sets of the cone of its bits (an entry of a tree set for each
//! node) and one memo of its rebuilt nodes.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, SeqId};
use craft_kernel::{Job, try_map, try_map_costed};
use sc_check::CheckOpts;

use super::ClockGateFault;
use super::prove::{Verdict, cone_cost, prove};
use super::record::{DataBit, GateOp, RelKind, Relation};
use crate::adders::BitSink;
use crate::codes::SYN1216;
use crate::prefix::GateSink;

/// A bit that got the gate of its found enable.
#[derive(Copy, Clone, Debug)]
pub(super) struct Gated {
    /// The module.
    pub m: BModuleId,
    /// The flop.
    pub seq: SeqId,
    /// The found enable.
    pub g: Lit,
    /// The synchronous control that wins over the enable (`Lit::FALSE` for none).
    pub r: Lit,
}

/// The settings of the rewrite.
pub(super) struct RewriteOpts {
    /// The budget of the proofs.
    pub prove: CheckOpts,
    /// A test-only fault.
    pub fault: Option<ClockGateFault>,
}

/// What one module got.
#[derive(Clone, Debug, Default)]
pub(super) struct ModuleCount {
    /// The bits whose data was rewritten.
    pub rewritten: u64,
    /// The condition nodes that stay: a reader is outside the gated bits.
    pub kept: u64,
    /// The bits whose rewrite was not proved.
    pub unproved: u64,
    /// The first of them, in order of (enable, element).
    pub first: Vec<SeqId>,
}

/// What the rewrite did.
#[derive(Debug, Default)]
pub(super) struct RewriteOut {
    /// The `Data` ops, in order of (module, enable).
    pub ops: Vec<GateOp>,
    /// The relations the ops name, from the index `rel_base` given to [`rewrite`].
    pub relations: Vec<Relation>,
    /// The counts by module.
    pub modules: BTreeMap<u32, ModuleCount>,
}

/// The value of the node of `c` when the literal `c` is 0.
fn value_of(c: Lit) -> Lit {
    if c.is_compl() { Lit::TRUE } else { Lit::FALSE }
}

/// Whether the walks go through `n`: a gate with no region tag.
fn descends(ir: &BitIr, n: NodeId) -> bool {
    matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) && ir.node_dp_region(n).is_none()
}

/// The cone of some data literals as the rewrite sees it.
struct ConeSets {
    /// The gates it walks (it stops at `c`, a leaf and a node with a region tag).
    gates: BTreeSet<u32>,
    /// The gates that read `c`, directly or through other gates of the cone: the only ones the
    /// rebuild makes again.
    dep: BTreeSet<u32>,
}

/// The walk of the cones of `roots` for the condition node `c`: one post-order pass.
fn cone_of(ir: &BitIr, roots: &[Lit], c: NodeId) -> ConeSets {
    let mut out = ConeSets {
        gates: BTreeSet::new(),
        dep: BTreeSet::new(),
    };
    let mut stack: Vec<(NodeId, bool)> = roots.iter().rev().map(|l| (l.node(), false)).collect();
    while let Some((n, done)) = stack.pop() {
        if done {
            if ir
                .fanins(n)
                .iter()
                .any(|f| f.node() == c || out.dep.contains(&f.node().raw()))
            {
                out.dep.insert(n.raw());
            }
            continue;
        }
        if n == c || !descends(ir, n) || !out.gates.insert(n.raw()) {
            continue;
        }
        stack.push((n, true));
        stack.extend(ir.fanins(n).iter().map(|f| (f.node(), false)));
    }
    out
}

/// The literal of `root` with the node `c` at `value`, the gates that read it made again on
/// `sink`. Only the gates of `dep` are made again, every other node is a leaf. `memo` maps a node to its new positive literal and is shared by the bits of one gate.
/// The walk takes the first operand last off a stack, which is one fixed order.
fn rebuild(
    sink: &mut BitSink<'_>,
    root: Lit,
    (c, value): (NodeId, Lit),
    dep: &BTreeSet<u32>,
    memo: &mut BTreeMap<u32, Lit>,
) -> Result<Lit, Diagnostic> {
    let mut stack = vec![root.node()];
    while let Some(&n) = stack.last() {
        if memo.contains_key(&n.raw()) {
            stack.pop();
            continue;
        }
        if n == c {
            memo.insert(n.raw(), value);
            stack.pop();
            continue;
        }
        if !dep.contains(&n.raw()) {
            memo.insert(n.raw(), Lit::new(n, false));
            stack.pop();
            continue;
        }
        let kind = sink.ir().node_kind(n);
        let [a, b] = sink.ir().fanins(n);
        match (memo.get(&a.node().raw()), memo.get(&b.node().raw())) {
            (Some(&ma), Some(&mb)) => {
                let na = if a.is_compl() { ma.not() } else { ma };
                let nb = if b.is_compl() { mb.not() } else { mb };
                let new = if (na, nb) == (a, b) {
                    Lit::new(n, false)
                } else if kind == NodeKind::And {
                    sink.and(na, nb)?
                } else {
                    sink.xor(na, nb)?
                };
                memo.insert(n.raw(), new);
                stack.pop();
            }
            (ma, mb) => {
                if mb.is_none() {
                    stack.push(b.node());
                }
                if ma.is_none() {
                    stack.push(a.node());
                }
            }
        }
    }
    let new = memo.get(&root.node().raw()).copied().unwrap_or(root);
    Ok(if root.is_compl() { new.not() } else { new })
}

/// Applies a recorded `Data` op to `ir`: the same rebuild as the run, then the data of the bits
/// whose rewrite was proved. A new literal that is not the recorded one is `SYN1216`.
///
/// # Errors
/// The errors of the Bit IR edits and `SYN1216`.
pub(super) fn replay(
    ir: &mut BitIr,
    m: BModuleId,
    c: Lit,
    bits: &[DataBit],
) -> Result<(), Diagnostic> {
    let mut sets: Vec<(SeqId, Lit)> = Vec::new();
    let roots: Vec<Lit> = bits.iter().map(|b| ir.seq_info(b.seq).data).collect();
    let dep = cone_of(ir, &roots, c.node()).dep;
    {
        let mut sink = BitSink::new(ir, m, None);
        let mut memo = BTreeMap::new();
        for b in bits {
            let d = sink.ir().seq_info(b.seq).data;
            let d2 = rebuild(&mut sink, d, (c.node(), value_of(c)), &dep, &mut memo)?;
            if d2 != b.d2 {
                return Err(Diagnostic::new(
                    SYN1216,
                    format!("the data of {} is not rebuilt as the record says", b.seq),
                ));
            }
            if b.rel.is_some() {
                sets.push((b.seq, d2));
            }
        }
    }
    for (seq, d2) in sets {
        ir.set_seq_data(seq, d2)?;
    }
    Ok(())
}

/// A bit with its old data and its new data.
type Row = (Gated, Lit, Lit);

/// One gate: the condition and its bits.
struct Group {
    m: BModuleId,
    c: Lit,
    bits: Vec<Gated>,
}

/// What the test of one gate gives: whether it is complete, and the gates to make again.
struct Cone {
    dep: BTreeSet<u32>,
    complete: bool,
}

/// Rewrites the data of `bits` (the bits that got a gate by a found enable, in any order) and
/// proves each rewrite. `rel_base` is the index in the record of the first relation returned.
///
/// # Errors
/// The errors of the Bit IR edits and of the proofs.
pub(super) fn rewrite(
    ir: &mut BitIr,
    bits: &[Gated],
    rel_base: u32,
    opts: &RewriteOpts,
    job: &Job,
) -> Result<RewriteOut, Diagnostic> {
    let mut out = RewriteOut::default();
    if bits.is_empty() || opts.fault == Some(ClockGateFault::KeepData) {
        return Ok(out);
    }
    let mut sorted = bits.to_vec();
    sorted.sort_by_key(|b| (b.m, b.g.raw(), b.seq));
    let mut groups: Vec<Group> = Vec::new();
    for b in sorted {
        match groups.last_mut() {
            Some(g) if g.m == b.m && g.c == b.g.not() => g.bits.push(b),
            _ => groups.push(Group {
                m: b.m,
                c: b.g.not(),
                bits: vec![b],
            }),
        }
    }
    let cones = complete_groups(ir, &groups, opts)?;
    // The nodes: one sink and one memo for each gate, in order.
    let mut made: Vec<(usize, Vec<Row>)> = Vec::new();
    for (gi, grp) in groups.iter().enumerate() {
        if !cones[gi].complete {
            out.modules.entry(grp.m.raw()).or_default().kept += 1;
            continue;
        }
        let mut sink = BitSink::new(ir, grp.m, None);
        let mut memo = BTreeMap::new();
        let mut rows = Vec::with_capacity(grp.bits.len());
        for &b in &grp.bits {
            let d = sink.ir().seq_info(b.seq).data;
            let d2 = rebuild(
                &mut sink,
                d,
                (grp.c.node(), value_of(grp.c)),
                &cones[gi].dep,
                &mut memo,
            )?;
            rows.push((b, d, d2));
        }
        made.push((gi, rows));
    }
    // The proofs of the rewrites that changed a cone, dearest first.
    let mut rels: Vec<Relation> = Vec::new();
    let mut at: Vec<(usize, usize)> = Vec::new();
    for (k, (_, rows)) in made.iter().enumerate() {
        for (i, &(b, d, d2)) in rows.iter().enumerate() {
            if d2 != d {
                at.push((k, i));
                rels.push(Relation {
                    m: b.m,
                    kind: RelKind::Rewrite { r: b.r, d2 },
                    a: b.g,
                    b: d,
                });
            }
        }
    }
    let verdicts = prove_all(ir, &rels, opts, job)?;
    let mut proved: BTreeMap<(usize, usize), u32> = BTreeMap::new();
    for ((&pos, rel), ok) in at.iter().zip(&rels).zip(verdicts) {
        let count = out.modules.entry(rel.m.raw()).or_default();
        if ok {
            count.rewritten += 1;
            proved.insert(
                pos,
                rel_base + u32::try_from(out.relations.len()).unwrap_or(u32::MAX),
            );
            out.relations.push(*rel);
        } else {
            count.unproved += 1;
            if count.first.len() < super::FIRST {
                count.first.push(made[pos.0].1[pos.1].0.seq);
            }
        }
    }
    for (k, (gi, rows)) in made.iter().enumerate() {
        let grp = &groups[*gi];
        let mut bits = Vec::with_capacity(rows.len());
        for (i, &(b, d, d2)) in rows.iter().enumerate() {
            let rel = proved.get(&(k, i)).copied();
            if rel.is_some() && d2 != d {
                ir.set_seq_data(b.seq, d2)?;
            }
            bits.push(DataBit {
                seq: b.seq,
                d2,
                rel,
            });
        }
        out.ops.push(GateOp::Data {
            m: grp.m,
            c: grp.c,
            bits,
        });
    }
    Ok(out)
}

/// For each gate, its cone sets and whether every reader of the node of its condition is in the
/// data cones of its bits (`skip_complete_check` says yes for all). The groups are cut by the
/// bits they hold, dearest first.
fn complete_groups(
    ir: &BitIr,
    groups: &[Group],
    opts: &RewriteOpts,
) -> Result<Vec<Cone>, Diagnostic> {
    let mut nodes: Vec<NodeId> = groups.iter().map(|g| g.c.node()).collect();
    nodes.sort_unstable();
    nodes.dedup();
    let reads = ir.reads_of(&nodes);
    let order: Vec<usize> = (0..groups.len()).collect();
    try_map_costed(
        &order,
        |&i| groups[i].bits.len() as u64,
        |_, &i| {
            let g = &groups[i];
            let roots: Vec<Lit> = g.bits.iter().map(|b| ir.seq_info(b.seq).data).collect();
            let direct = roots.iter().filter(|d| d.node() == g.c.node()).count();
            let sets = cone_of(ir, &roots, g.c.node());
            let complete = opts.fault == Some(ClockGateFault::SkipCompleteCheck)
                || nodes.binary_search(&g.c.node()).is_ok_and(|k| {
                    let (readers, other) = &reads[k];
                    // The flops that read the node as their data are the only other readers.
                    *other as usize == direct
                        && readers.iter().all(|n| sets.gates.contains(&n.raw()))
                });
            Ok(Cone {
                dep: sets.dep,
                complete,
            })
        },
    )
}

/// Whether each relation is proved (or taken, with `take_unproved_rewrite`), dearest first.
fn prove_all(
    ir: &BitIr,
    rels: &[Relation],
    opts: &RewriteOpts,
    job: &Job,
) -> Result<Vec<bool>, Diagnostic> {
    let costs = try_map(rels, |_, r| Ok(cone_cost(ir, r)))?;
    let order: Vec<usize> = (0..rels.len()).collect();
    try_map_costed(
        &order,
        |&i| costs[i],
        |_, &i| {
            let (v, _) = prove(ir, &rels[i], &opts.prove, &job.child(None))?;
            Ok(matches!(v, Verdict::Holds)
                || opts.fault == Some(ClockGateFault::TakeUnprovedRewrite))
        },
    )
}
