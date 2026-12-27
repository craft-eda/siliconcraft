//! The holds in the data of a flop whose enable a clock gate carries: the rule `holds` of
//! `legalize_dff`.
//!
//! `ff_extract` takes the holds of a register of the Word IR as its enable when the whole
//! register holds. A register whose slices hold under different conditions (a wide counter
//! written by halves, a register written by byte or by field) keeps the hold of each slice in
//! its data, because the enable of a Word IR register is one bit for all its bits. In the Bit IR
//! every flop has its own controls, so the rule takes those holds here, bit by bit.
//!
//! The data `d` of a flop with output `q` is read as a tree of 2:1 multiplexers from its root:
//! a literal `!(!(s & t) & !(!s & f))`, the form the lowering gives `s ? t : f`, is the
//! multiplexer `(s, t, f)`. The walk goes down at most `MAX_DEPTH` levels and over at most
//! `MAX_MUXES` multiplexers; every other literal is a leaf. A leaf that is `q` is a hold. With
//! `h` the condition that the tree chooses a hold (the same tree with `1` for each hold and `0`
//! for each other leaf, built with constants folded, so `s ? 1 : 0` is `s`), the flop becomes
//!
//! - enable `en & !h`, and
//! - data: the tree with each multiplexer that has a hold arm replaced by its other arm (a
//!   multiplexer with two hold arms is a hold).
//!
//! This is exact: where `h` is 1 the flop held before and is not enabled after; elsewhere the
//! tree chooses the same leaf on both sides. The check of the pass compares the next state of
//! every flop (`next = en ? d : q`), and `synth.check` the whole design.
//!
//! Which flops. The rule runs only with a clock gate as a carrier of the enable (the clock
//! gating is on), on flops with a clock, an enable and no synchronous control, and only for a
//! group of at least `min_width` flops that get the same new enable: the same module, clock, old
//! enable and the same tree shape over the same selects, with each subtree that has no hold read
//! as one leaf (so the same `h`, built once). The new enable of a group is one literal, so the
//! stage `clock_gating` sees the group as one group of that enable and gives it a gate when it
//! has `synth.clock_gating.min_width` bits; a smaller group may get no gate, and where no usable
//! flop carries the enable it would be built as logic in front of the data pin (`SYN0130`),
//! which is no gain, so it keeps its hold in the data. A flop with no enable keeps its holds in
//! the data too: the rule splits a group that has an enable by the enable of its bits and makes
//! no group where the register had no enable (measured, design page "Bit lowering": on the open
//! corpus the holds of flops without an enable gain no area).
//!
//! Depth. `h` is a tree over the selects of the multiplexers it leaves, of at most the depth of
//! that tree, so the new enable is no deeper than the select part of the data cone it leaves,
//! plus the one AND with the old enable. The enable is timed at the clock gate (its setup is
//! at the gate, not at the flop); the rule does not weigh that against the data path it
//! shortens.
//!
//! Cost and parallel work. A first scan reads the flops in chunks of `CHUNK` element rows in
//! parallel and returns one key for each flop that has a hold (its group: module, clock,
//! enable, and the shape of its tree, at most `MAX_MUXES` selects); the keys are sorted with
//! the kernel's parallel sort and the groups counted in one pass over them. The edits are
//! serial, in element order (the Bit IR is one arena whose node IDs follow creation order), one
//! tree of at most `MAX_MUXES` multiplexers for each flop that changes. Memory: one key for each
//! flop with a hold, at most `2 * MAX_MUXES + 4` words each. The gates the rule makes (`h`, the
//! new enable and the new data trees) carry no datapath region.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::hash::HashTable;
use sc_bit::{BModuleId, BitIr, Lit, NodeKind, SeqId};
use sc_kernel::{sort_by, try_map};

use super::{CHUNK, DffFault, enable_stays};
use crate::adders::BitSink;
use crate::ff_extract::Carriers;
use crate::prefix::GateSink;

/// The deepest multiplexer of the tree that the walk reads.
const MAX_DEPTH: u32 = 8;
/// The most multiplexers of one tree.
const MAX_MUXES: usize = 32;

/// One node of the tree of the data of a flop.
enum Tree {
    /// The flop output: a hold.
    Hold,
    /// Any other literal.
    Leaf(Lit),
    /// `s ? t : f`, and the literal it is.
    Mux(Lit, Box<Tree>, Box<Tree>, Lit),
}

/// The multiplexer `(s, t, f)` that `l` is in the form of the lowering, if it is one.
#[allow(
    clippy::many_single_char_names,
    reason = "the select and the arms of a multiplexer and the fanins read best as single letters"
)]
fn as_mux(ir: &BitIr, l: Lit) -> Option<(Lit, Lit, Lit)> {
    if !l.is_compl() || ir.node_kind(l.node()) != NodeKind::And {
        return None;
    }
    let [x, y] = ir.fanins(l.node());
    let both = |a: Lit| a.is_compl() && ir.node_kind(a.node()) == NodeKind::And;
    if !both(x) || !both(y) {
        return None;
    }
    let [a, b] = ir.fanins(x.node());
    let [c, e] = ir.fanins(y.node());
    for (s, t) in [(a, b), (b, a)] {
        for (ns, f) in [(c, e), (e, c)] {
            if ns == s.not() {
                return Some((s, t, f));
            }
        }
    }
    None
}

/// Whether the data `d` of a flop with output `q` is a multiplexer at its root with `q` as one
/// arm: the hold that the rule `holds` and the controls of `ff_extract` own.
pub(crate) fn root_hold(ir: &BitIr, d: Lit, q: Lit) -> bool {
    as_mux(ir, d).is_some_and(|(_, t, f)| t == q || f == q)
}

/// The tree of `d` for the flop output `q`, with the multiplexers counted in `muxes`.
fn tree(ir: &BitIr, d: Lit, q: Lit, depth: u32, muxes: &mut usize) -> Tree {
    if d == q {
        return Tree::Hold;
    }
    if depth < MAX_DEPTH
        && *muxes < MAX_MUXES
        && let Some((s, t, f)) = as_mux(ir, d)
    {
        *muxes += 1;
        let t = tree(ir, t, q, depth + 1, muxes);
        let f = tree(ir, f, q, depth + 1, muxes);
        return Tree::Mux(s, Box::new(t), Box::new(f), d);
    }
    Tree::Leaf(d)
}

/// Whether the tree has a hold, and whether every leaf is one.
fn holds(t: &Tree) -> (bool, bool) {
    match t {
        Tree::Hold => (true, true),
        Tree::Leaf(_) => (false, false),
        Tree::Mux(_, a, b, _) => {
            let (ha, aa) = holds(a);
            let (hb, ab) = holds(b);
            (ha || hb, aa && ab)
        }
    }
}

/// The shape of the tree over its selects, preorder: a multiplexer is its select (`2 + raw`),
/// a hold `0`, any other leaf and any subtree without a hold `1`. Two trees with one shape have
/// one hold condition.
fn shape(t: &Tree, out: &mut Vec<u32>) {
    match t {
        Tree::Hold => out.push(0),
        Tree::Leaf(_) => out.push(1),
        Tree::Mux(..) if !holds(t).0 => out.push(1),
        Tree::Mux(s, a, b, _) => {
            out.push(s.raw().saturating_add(2));
            shape(a, out);
            shape(b, out);
        }
    }
}

/// The tree of the data of the flop `seq`, when the rule may take its holds.
fn candidate(
    ir: &BitIr,
    carriers: &Carriers,
    seq: SeqId,
    fault: Option<DffFault>,
) -> Option<(BModuleId, Tree)> {
    let (module, node) = ir.seq_live(seq)?;
    if ir.node_kind(node) != NodeKind::Dff {
        return None;
    }
    let info = ir.seq_info(seq);
    let sync_ok = info.sync_ctrl.is_none() || fault == Some(DffFault::HoldSyncTaken);
    let en_ok = info.en.is_some() || fault == Some(DffFault::HoldWithoutEnable);
    if info.clk.is_none() || !sync_ok || !en_ok || !enable_stays(carriers, &info) {
        return None;
    }
    let mut muxes = 0;
    let t = tree(ir, info.data, Lit::new(node, false), 0, &mut muxes);
    let (any, all) = holds(&t);
    (any && !all).then_some((module, t))
}

/// The key of the group of a flop: module, clock, enable (`u32::MAX` for none, which only the
/// fault `HoldWithoutEnable` lets in), then the shape.
fn key(ir: &BitIr, seq: SeqId, module: BModuleId, t: &Tree) -> Vec<u32> {
    let info = ir.seq_info(seq);
    let mut k = vec![
        module.raw(),
        info.clk.map_or(u32::MAX, Lit::raw),
        info.en.map_or(u32::MAX, Lit::raw),
    ];
    shape(t, &mut k);
    k
}

/// The flops whose holds the rule takes, in element order: the flops of the groups of at least
/// `min_width` flops (any group with the fault `HoldBelowMinWidth`).
pub(super) fn select(
    ir: &BitIr,
    carriers: &Carriers,
    min_width: u32,
    fault: Option<DffFault>,
) -> Result<Vec<SeqId>, Diagnostic> {
    let total = ir.seq_count();
    let starts: Vec<u32> = (0..total).step_by(CHUNK).collect();
    let found = try_map(&starts, |_, &lo| {
        let hi = lo
            .saturating_add(u32::try_from(CHUNK).unwrap_or(u32::MAX))
            .min(total);
        let mut out = Vec::new();
        for row in lo..hi {
            let seq = SeqId::new(row);
            if let Some((m, t)) = candidate(ir, carriers, seq, fault) {
                out.push((key(ir, seq, m, &t), seq));
            }
        }
        Ok(out)
    })?;
    let mut keyed: Vec<(Vec<u32>, SeqId)> = found.into_iter().flatten().collect();
    sort_by(&mut keyed, Ord::cmp);
    let min = usize::try_from(min_width).unwrap_or(usize::MAX);
    let mut out = Vec::new();
    for group in keyed.chunk_by(|a, b| a.0 == b.0) {
        if group.len() >= min || fault == Some(DffFault::HoldBelowMinWidth) {
            out.extend(group.iter().map(|(_, s)| *s));
        }
    }
    out.sort_unstable();
    Ok(out)
}

/// The condition that the tree chooses a hold.
#[allow(
    clippy::many_single_char_names,
    reason = "the select, the subtrees and their literals read best as single letters"
)]
fn condition(sink: &mut BitSink<'_>, t: &Tree) -> Result<Lit, Diagnostic> {
    match t {
        Tree::Hold => Ok(Lit::TRUE),
        Tree::Leaf(_) => Ok(Lit::FALSE),
        Tree::Mux(s, a, b, _) => {
            let a = condition(sink, a)?;
            let b = condition(sink, b)?;
            sink.mux(*s, a, b)
        }
    }
}

/// The data of the tree with the holds taken out: `None` where every leaf is a hold, the
/// literal of a subtree that has no hold as it is.
#[allow(
    clippy::many_single_char_names,
    reason = "the select, the subtrees and their literals read best as single letters"
)]
fn data(sink: &mut BitSink<'_>, t: &Tree) -> Result<Option<Lit>, Diagnostic> {
    match t {
        Tree::Hold => Ok(None),
        Tree::Leaf(l) => Ok(Some(*l)),
        Tree::Mux(s, a, b, l) => {
            if !holds(t).0 {
                return Ok(Some(*l));
            }
            Ok(match (data(sink, a)?, data(sink, b)?) {
                (None, None) => None,
                (Some(x), None) | (None, Some(x)) => Some(x),
                (Some(x), Some(y)) => Some(sink.mux(*s, x, y)?),
            })
        }
    }
}

/// Takes the holds of the flops `seqs` into their enables. Returns the flops changed.
#[allow(
    clippy::many_single_char_names,
    reason = "the module, tree, hold condition, data and enable read best as single letters"
)]
pub(super) fn apply(
    ir: &mut BitIr,
    carriers: &Carriers,
    seqs: &[SeqId],
    fault: Option<DffFault>,
) -> Result<u64, Diagnostic> {
    let mut tables: BTreeMap<u32, HashTable> = BTreeMap::new();
    let mut controls = Vec::new();
    let mut changed = 0u64;
    for seq in seqs {
        let Some((m, t)) = candidate(ir, carriers, *seq, fault) else {
            continue;
        };
        let info = ir.seq_info(*seq);
        let Some(clk) = info.clk else {
            continue;
        };
        let table = tables.remove(&m.raw()).unwrap_or_default();
        let mut sink = BitSink::with_table(ir, m, None, table);
        let made = (|| -> Result<Option<(Lit, Lit)>, Diagnostic> {
            let h = condition(&mut sink, &t)?;
            let Some(d) = data(&mut sink, &t)? else {
                return Ok(None);
            };
            let off = if fault == Some(DffFault::HoldConditionFlipped) {
                h
            } else {
                h.not()
            };
            let en = match info.en {
                Some(e) if fault != Some(DffFault::HoldEnableDropped) => sink.and(e, off)?,
                _ => off,
            };
            Ok(Some((d, en)))
        })();
        tables.insert(m.raw(), sink.into_table());
        let Some((d, en)) = made? else {
            continue;
        };
        ir.set_seq_data(*seq, d)?;
        controls.push((*seq, clk, Some(en)));
        changed += 1;
    }
    ir.set_dff_controls(&controls)?;
    Ok(changed)
}
