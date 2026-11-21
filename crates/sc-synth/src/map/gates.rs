//! Clock gates in latch form: a latch whose output gates a clock becomes a clock gate before
//! the sequential mapping, so it maps to a clock-gate cell; the read-back expands a clock gate
//! into that form again for the comparison.
//!
//! The form is `c & latch(!c, d)`: an AND of a literal `c` (the clock) with the output of a
//! latch that is transparent while `c` is 0. That is the semantics of a `clock_gate` with clock
//! `c` and enable `d` (see `seq.rs`), so the AND is replaced by `clock_gate(c, d)`. A latch whose
//! complemented output gates the clock stays: the cell would hold the complement of the latch,
//! and its state would not pair with the latch by name in the comparison. An enable that is
//! an OR `e | t` is split into the enable `e` and the test enable `t`, so a cell with a test pin
//! can take both. The OR form of the other phase, `c | !latch(c, d)`, is the complement of the
//! AND form on the clock `!c`, so it is the same AND in the Bit IR and maps the same way, with
//! the inverters of the clock and of the output placed by the cover.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind, SeqId, SetReset};

use crate::codes::{SYN0419, SYN0420, SYN0421, SYN0422, SYN0423, SYN0432};
use crate::map::seq::gate_shape;
use crate::matchlib::MatchLib;

/// One latch in clock-gate form that became a clock gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TakenGate {
    /// The module.
    pub m: sc_bit::BModuleId,
    /// The latch that was replaced.
    pub latch: NodeId,
    /// The AND that gated the clock, replaced by the gate output.
    pub and: NodeId,
    /// The clock.
    pub clk: Lit,
    /// The gate enable.
    pub en: Lit,
    /// The test enable, `Lit::FALSE` when the latch data was no OR.
    pub te: Lit,
    /// The name of the latch, which the gate takes.
    pub name: String,
}

/// Replaces every latch in clock-gate form whose output only that AND reads by a clock gate of
/// the same name and region, when `lib` has a usable latch-based clock-gate cell for
/// rising-edge registers; the AND and the latch are removed. A latch in that form that stays
/// gets a note: `SYN0421` when the AND reads its complemented output, `SYN0419` when its
/// output is also read elsewhere, `SYN0422` when its data reads the AND, `SYN0420` when there
/// is no such cell. Notes are in module order, then node order.
///
/// Cost: one pass over the live rows of the design for the readers of all latches, one for the
/// replacement and one for the removal, whatever the number of latches.
///
/// # Errors
/// The errors of the Bit IR edits (`BIT0002` when the node budget is reached).
pub fn take_clock_gates(ir: &mut BitIr, lib: &MatchLib) -> Result<Vec<Diagnostic>, Diagnostic> {
    take_clock_gates_with(ir, lib).map(|(notes, _)| notes)
}

/// [`take_clock_gates`] that also returns what it took, in creation order.
///
/// # Errors
/// The errors of the Bit IR edits (`BIT0002` when the node budget is reached).
pub fn take_clock_gates_with(
    ir: &mut BitIr,
    lib: &MatchLib,
) -> Result<(Vec<Diagnostic>, Vec<TakenGate>), Diagnostic> {
    let has_cell = lib.clock_gates().iter().any(|c| gate_shape(c).is_some());
    let mut latches: Vec<(sc_bit::BModuleId, NodeId)> = Vec::new();
    for m in ir.modules() {
        for n in ir.nodes_of(m) {
            if ir.node_kind(n) == NodeKind::Latch {
                latches.push((m, n));
            }
        }
    }
    if latches.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    let nodes: Vec<NodeId> = latches.iter().map(|&(_, n)| n).collect();
    let reads = ir.reads_of(&nodes);
    let mut out = Vec::new();
    let mut takes: Vec<TakenGate> = Vec::new();
    for (&(m, n), (logic, other)) in latches.iter().zip(reads) {
        let Some(seq) = ir.seq_of(n) else { continue };
        let info = ir.seq_info(seq);
        let Some(gate_en) = info.en else { continue };
        // The ANDs that gate the complement of the latch enable with the latch output.
        let mut gating = logic.iter().copied().filter_map(|a| {
            if ir.node_kind(a) != NodeKind::And {
                return None;
            }
            let [first, second] = ir.fanins(a);
            let (q, clk) = if first.node() == n {
                (first, second)
            } else {
                (second, first)
            };
            (q.node() == n && clk.node() != n && clk == gate_en.not()).then_some((a, q, clk))
        });
        let Some((a, q, c)) = gating.next() else {
            continue;
        };
        let name = ir.str(ir.seq_name(seq)).to_owned();
        let module = ir.module_name(m).to_owned();
        let (en, te) = split_or(ir, info.data);
        let extra = logic.len() - 1 + other as usize;
        // Why the latch stays, in this order of the reasons.
        let why = if q.is_compl() {
            // The cell would hold the complement of the latch: the state would not pair with
            // the latch of the Bit IR.
            Some((SYN0421, " with its complemented output".to_owned()))
        } else if extra > 0 {
            Some((
                SYN0419,
                format!(", but its output has {extra} other readers"),
            ))
        } else if !has_cell {
            Some((
                SYN0420,
                ", but the libraries have no usable latch-based clock-gate cell for rising-edge registers"
                    .to_owned(),
            ))
        } else if [en, te].iter().any(|l| l.node() == a) {
            // The clock gate would read its own output.
            Some((SYN0422, ", but its data reads the gated clock".to_owned()))
        } else {
            None
        };
        if let Some((code, why)) = why {
            out.push(
                Diagnostic::new(
                    code,
                    format!(
                        "module {module}: latch {name} gates a clock{why}, so it stays a latch and an AND"
                    ),
                )
                .with_payload(serde_json::json!({"module": module, "latch": name, "reads": extra})),
            );
            continue;
        }
        takes.push(TakenGate {
            m,
            latch: n,
            and: a,
            clk: c,
            en,
            te,
            name,
        });
    }
    apply_takes(ir, &takes)?;
    Ok((out, takes))
}

/// Replays `takes` on `ir` exactly as [`take_clock_gates_with`] made them (same calls, same
/// order, so the same node IDs).
///
/// # Errors
/// The errors of the Bit IR edits.
pub(crate) fn apply_takes(ir: &mut BitIr, takes: &[TakenGate]) -> Result<(), Diagnostic> {
    if takes.is_empty() {
        return Ok(());
    }
    let mut pairs = Vec::with_capacity(takes.len());
    let mut kill = Vec::with_capacity(2 * takes.len());
    for t in takes {
        let region = ir.node_dp_region(t.latch);
        // The latch keeps its name until it is removed below, so the name is briefly twice.
        let (_, gclk) = ir.clock_gate(t.m, t.clk, t.en, t.te, &t.name, region)?;
        // The clock gate is the latch and the AND again: it has the origin of the latch.
        ir.set_node_origin(gclk.node(), ir.node_origin(t.latch))?;
        pairs.push((Lit::new(t.and, false), gclk));
        kill.push(t.and);
        kill.push(t.latch);
    }
    ir.replace_uses_many(&pairs)?;
    ir.kill_nodes(&kill)?;
    Ok(())
}

/// `data` as an enable and a test enable: `(e, t)` when it is the OR `e | t` (the complement of
/// an AND of `!e` and `!t`), else `(x, 0)`.
///
/// The source does not say which operand is the test enable (the AND sorts its fanins by
/// literal, so the order of `en_i | test_en_i` is gone). The test enable is a control signal
/// that comes in from outside, so an operand that is no gate (a port or a state element) is
/// the test enable when the other one is a gate; with two gates or two sources the lower
/// literal is the enable. The enable goes to the `clock_gate_enable_pin` and the test enable
/// to the `clock_gate_test_pin` of the cell, so a case analysis of the test enable does not
/// hold the gate enable constant.
fn split_or(ir: &BitIr, data: Lit) -> (Lit, Lit) {
    if data.is_compl() && ir.node_kind(data.node()) == NodeKind::And {
        let [first, second] = ir.fanins(data.node());
        let (en, te) = (first.not(), second.not());
        let gate = |l: Lit| ir.node_kind(l.node()) == NodeKind::And;
        if !gate(en) && gate(te) {
            (te, en)
        } else {
            (en, te)
        }
    } else {
        (data, Lit::FALSE)
    }
}

/// Expands every clock gate of `ir` into its definition, `clk & latch(!clk, en | te)`: a latch
/// of the same name and region and an AND that takes the place of the clock gate output.
/// Returns the pairs (clock gate output, AND) for the tables that name the old literal.
///
/// Cost: one pass over the live rows of the design for the replacement and one for the
/// removal.
///
/// # Errors
/// The errors of the Bit IR edits.
pub(crate) fn expand_clock_gates(ir: &mut BitIr) -> Result<Vec<(Lit, Lit)>, Diagnostic> {
    let mut gates = Vec::new();
    for m in ir.modules() {
        for n in ir.nodes_of(m) {
            if ir.node_kind(n) == NodeKind::ClockGate {
                gates.push((m, n));
            }
        }
    }
    let mut pairs = Vec::with_capacity(gates.len());
    let mut kill = Vec::with_capacity(gates.len());
    for (m, n) in gates {
        let Some(seq) = ir.seq_of(n) else { continue };
        let info = ir.seq_info(seq);
        let (Some(clk), Some(en)) = (info.clk, info.en) else {
            continue;
        };
        let region = ir.node_dp_region(n);
        // The expansion comes from the scope of the clock gate.
        let origin = ir.node_origin(n);
        let d = if info.data == Lit::FALSE {
            en
        } else {
            let or = ir.and(m, en.not(), info.data.not(), region)?;
            ir.set_node_origin(or.node(), origin)?;
            or.not()
        };
        let name = ir.str(ir.seq_name(seq)).to_owned();
        let (_, q) = ir.latch(m, clk.not(), d, &name, region)?;
        let g = ir.and(m, clk, q, region)?;
        ir.set_node_origin(q.node(), origin)?;
        ir.set_node_origin(g.node(), origin)?;
        pairs.push((Lit::new(n, false), g));
        kill.push(n);
    }
    if pairs.is_empty() {
        return Ok(pairs);
    }
    ir.replace_uses_many(&pairs)?;
    ir.kill_nodes(&kill)?;
    Ok(pairs)
}

/// One gated clock behind a flop: the clock `root` that the chain of gates starts from, the gate
/// ANDs (outermost first) and their enables (the data of each latch, same order).
struct Chain {
    root: Lit,
    ands: Vec<NodeId>,
    enables: Vec<Lit>,
}

/// `a` as a gated clock in latch form: `Some((c, g, latch))` when `a` is the AND of a literal
/// `c` and the positive output of a latch that is transparent while `c` is 0 (its enable is
/// `!c`), with `g` the data of that latch.
fn latch_form(ir: &BitIr, a: NodeId) -> Option<(Lit, Lit, NodeId)> {
    if ir.node_kind(a) != NodeKind::And {
        return None;
    }
    let [first, second] = ir.fanins(a);
    [(first, second), (second, first)]
        .into_iter()
        .find_map(|(q, c)| {
            if q.is_compl() || c.node() == q.node() || ir.node_kind(q.node()) != NodeKind::Latch {
                return None;
            }
            let info = ir.seq_info(ir.seq_of(q.node())?);
            (info.en == Some(c.not())).then_some((c, info.data, q.node()))
        })
}

/// Whether the logic cone of `from` (through `and` and `xor` nodes, up to the state elements,
/// ports and cells) holds one of `nodes`.
fn cone_reads(ir: &BitIr, from: Lit, nodes: &[NodeId]) -> bool {
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![from.node()];
    while let Some(n) = stack.pop() {
        if nodes.contains(&n) {
            return true;
        }
        if !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) || !seen.insert(n.raw()) {
            continue;
        }
        stack.extend(ir.fanins(n).map(Lit::node));
    }
    false
}

/// Why a flop on a gated clock is not read as enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Why {
    /// The flop reads the gated clock complemented.
    Complemented,
    /// A gate enable of the chain reads a gated clock of the chain.
    Reads,
}

/// The flops of one module that stay on their gated clock for one reason.
#[derive(Clone, Debug)]
struct Kept {
    module: String,
    count: u64,
    first: String,
}

/// What [`read_gates_as_enables`] did.
#[derive(Clone, Debug, Default)]
pub(crate) struct GateReading {
    /// The flops that now have the root clock and the enable of their chain.
    pub moved: u64,
    /// The flops that stay on a gated clock, by module (in module order) and reason.
    kept: BTreeMap<(u32, Why), Kept>,
}

impl GateReading {
    /// One note for each module and reason, in module order: the flops that stay on their gated
    /// clock, so the gate is compared as it is. `side` names the circuit that was read.
    pub(crate) fn notes(&self, side: &str) -> Vec<Diagnostic> {
        self.kept
            .iter()
            .map(|(&(_, why), k)| {
                let (code, text) = match why {
                    Why::Complemented => (SYN0423, "run on a gated clock that they read complemented"),
                    Why::Reads => (
                        SYN0432,
                        "run on a gated clock whose gate enable reads a gated clock of its chain",
                    ),
                };
                Diagnostic::new(
                    code,
                    format!(
                        "module {}: {} flops of the {side} {text}, so their gate stays in the comparison and the clock is compared as it is; first {}",
                        k.module, k.count, k.first
                    ),
                )
                .with_payload(serde_json::json!({"module": k.module, "flops": k.count, "first": k.first}))
            })
            .collect()
    }

    fn keep(&mut self, ir: &BitIr, m: BModuleId, why: Why, seq: SeqId) {
        let first = ir.str(ir.seq_name(seq)).to_owned();
        self.kept
            .entry((m.raw(), why))
            .and_modify(|k| k.count += 1)
            .or_insert_with(|| Kept {
                module: ir.module_name(m).to_owned(),
                count: 1,
                first,
            });
    }
}

/// The chain of gated clocks behind the clock `clk` of a flop. `Err(None)` when the clock is no
/// gated clock in latch form; `Err(Some(Why::Reads))` when a gate enable reads a gated clock of
/// the chain (the enable would depend on the clock that it gates).
///
/// The walk stops at a complemented inner clock: the clock of the flop is then that literal, and
/// the flop keeps the edge of the complement.
fn chain_of(ir: &BitIr, clk: Lit) -> Result<Chain, Option<Why>> {
    let mut ands: Vec<NodeId> = Vec::new();
    let mut enables = Vec::new();
    let mut cur = clk;
    while !cur.is_compl() {
        let Some((c, g, _)) = latch_form(ir, cur.node()) else {
            break;
        };
        if ands.contains(&cur.node()) {
            return Err(Some(Why::Reads));
        }
        ands.push(cur.node());
        enables.push(g);
        cur = c;
    }
    if ands.is_empty() {
        return Err(None);
    }
    if enables.iter().any(|&g| cone_reads(ir, g, &ands)) {
        return Err(Some(Why::Reads));
    }
    Ok(Chain {
        root: cur,
        ands,
        enables,
    })
}

/// Reads every gated clock of `ir` as an enable: a flop whose clock is `c & latch(!c, g)` (the
/// latch form of a clock gate, along a chain) gets the clock `c` and the enable `g & en`, the AND
/// of the gate enables along the chain and its own enable (one AND node per chain and enable).
/// A gate AND and its latch that nothing reads after that are removed. Returns the flops moved
/// and the flops that stay on a gated clock, with the reason.
///
/// A flop that reads the gated clock complemented, and a flop whose chain has a gate enable that
/// reads a gated clock of the chain, are not rewritten: their gate stays and the clock is
/// compared as it is (`SYN0423`, `SYN0432`). A gate AND or latch that something else reads (a
/// latch enable, data, a port) stays too, but the flops that read it as their clock are moved
/// all the same. A flop with a synchronous control keeps its place with the own enable folded
/// into its data and the control cleared, because the gate holds the control and an enable would
/// not.
///
/// Run on both sides of a comparison, after `expand_clock_gates`. Cost: one pass over the flops,
/// a walk of the logic cone of each gate enable (once for each chain), and one `reads_of` over
/// the gate ANDs for each level of the longest chain. It is serial: its edits are one AND node
/// for each chain and own enable and one write for each moved flop, small next to the check
/// that follows.
///
/// # Errors
/// The errors of the Bit IR edits (`BIT0002` at the node limit).
pub(crate) fn read_gates_as_enables(ir: &mut BitIr) -> Result<GateReading, Diagnostic> {
    let mut out = GateReading::default();
    // The chain of each gated clock, by its outermost AND; the enable of each chain, and of each
    // chain with an own enable.
    let mut chains: BTreeMap<u32, Result<Chain, Option<Why>>> = BTreeMap::new();
    let mut gate_en: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut own_en: BTreeMap<(u32, u32), Lit> = BTreeMap::new();
    let mut edits = Vec::new();
    let mut data = Vec::new();
    let mut clears = Vec::new();
    for m in ir.modules() {
        for n in ir.nodes_of(m) {
            if ir.node_kind(n) != NodeKind::Dff {
                continue;
            }
            let Some(seq) = ir.seq_of(n) else { continue };
            let info = ir.seq_info(seq);
            let Some(clk) = info.clk else { continue };
            if ir.node_kind(clk.node()) != NodeKind::And {
                continue;
            }
            if clk.is_compl() {
                if latch_form(ir, clk.node()).is_some() {
                    out.keep(ir, m, Why::Complemented, seq);
                }
                continue;
            }
            let key = clk.node().raw();
            let chain = chains.entry(key).or_insert_with(|| chain_of(ir, clk));
            let chain = match chain {
                Ok(c) => c,
                Err(Some(why)) => {
                    let why = *why;
                    out.keep(ir, m, why, seq);
                    continue;
                }
                Err(None) => continue,
            };
            let (root, outer) = (chain.root, chain.ands[0]);
            let all = if let Some(&l) = gate_en.get(&key) {
                l
            } else {
                let l = and_of_enables(ir, m, chain)?;
                gate_en.insert(key, l);
                l
            };
            if info.sync_ctrl.is_some() {
                data.push((seq, fold_sync(ir, m, n, &info)?));
                clears.push((seq, None));
                edits.push((seq, root, Some(all)));
                continue;
            }
            let en = match info.en {
                None => all,
                Some(own) => {
                    if let Some(&l) = own_en.get(&(key, own.raw())) {
                        l
                    } else {
                        let region = ir.node_dp_region(outer);
                        let l = ir.and(m, all, own, region)?;
                        ir.set_node_origin(l.node(), ir.node_origin(outer))?;
                        own_en.insert((key, own.raw()), l);
                        l
                    }
                }
            };
            edits.push((seq, root, Some(en)));
        }
    }
    if edits.is_empty() {
        return Ok(out);
    }
    out.moved = u64::try_from(edits.len()).unwrap_or(u64::MAX);
    ir.set_dff_controls(&edits)?;
    ir.set_dff_sync(&clears)?;
    for (seq, x) in data {
        ir.set_seq_data(seq, x)?;
    }
    let mut ands: Vec<NodeId> = chains
        .values()
        .flatten()
        .flat_map(|c| c.ands.iter().copied())
        .collect();
    ands.sort_unstable_by_key(|n| n.raw());
    ands.dedup();
    drop_unread_gates(ir, ands)?;
    Ok(out)
}

/// The AND of the gate enables of `chain`, the innermost gate first.
fn and_of_enables(ir: &mut BitIr, m: BModuleId, chain: &Chain) -> Result<Lit, Diagnostic> {
    let outer = chain.ands[0];
    let (region, origin) = (ir.node_dp_region(outer), ir.node_origin(outer));
    let mut it = chain.enables.iter().rev().copied();
    let mut acc = it.next().unwrap_or(Lit::TRUE);
    for g in it {
        acc = ir.and(m, acc, g, region)?;
        ir.set_node_origin(acc.node(), origin)?;
    }
    Ok(acc)
}

/// The next-state function of the flop `n` of module `m` before its gate, with the own enable
/// and the synchronous control folded in as the comparison folds them: the control wins over the
/// enable. It is the new data of the flop once the control is cleared and the gate enable is
/// its only enable: the gate holds the control, and an enable would not.
fn fold_sync(
    ir: &mut BitIr,
    m: BModuleId,
    n: NodeId,
    info: &sc_bit::SeqInfo,
) -> Result<Lit, Diagnostic> {
    let region = ir.node_dp_region(n);
    let q = Lit::new(n, false);
    let mut x = info.data;
    if let Some(e) = info.en {
        let taken = ir.and(m, e, x, region)?;
        let kept = ir.and(m, e.not(), q, region)?;
        x = ir.and(m, taken.not(), kept.not(), region)?.not();
    }
    if let Some((c, kind)) = info.sync_ctrl {
        x = match kind {
            SetReset::Reset => ir.and(m, x, c.not(), region)?,
            SetReset::Set => ir.and(m, x.not(), c.not(), region)?.not(),
        };
    }
    Ok(x)
}

/// Kills the gate ANDs of `ands` (sorted by node, no repeats) that nothing reads, and their
/// latches when only those ANDs read them: the outermost first, one level a round (an inner
/// gate AND is read by the latch of the next gate until that latch is gone). A round costs one
/// pass over the design and a binary search for each read.
fn drop_unread_gates(ir: &mut BitIr, mut ands: Vec<NodeId>) -> Result<(), Diagnostic> {
    while !ands.is_empty() {
        let mut latches: Vec<NodeId> = ands
            .iter()
            .filter_map(|&a| latch_form(ir, a).map(|(_, _, l)| l))
            .collect();
        latches.sort_unstable_by_key(|n| n.raw());
        latches.dedup();
        let nodes: Vec<NodeId> = ands.iter().chain(&latches).copied().collect();
        let reads = ir.reads_of(&nodes);
        let (r_and, r_latch) = reads.split_at(ands.len());
        // In the order of `ands`, so sorted by node.
        let dead_and: Vec<NodeId> = ands
            .iter()
            .zip(r_and)
            .filter(|(_, (logic, other))| logic.is_empty() && *other == 0)
            .map(|(&a, _)| a)
            .collect();
        if dead_and.is_empty() {
            break;
        }
        let is_dead = |r: &NodeId| dead_and.binary_search_by_key(&r.raw(), |n| n.raw()).is_ok();
        let dead_latch = latches
            .iter()
            .zip(r_latch)
            .filter(|(_, (logic, other))| *other == 0 && logic.iter().all(is_dead))
            .map(|(&l, _)| l);
        let mut dead = dead_and.clone();
        dead.extend(dead_latch);
        ir.kill_nodes(&dead)?;
        ands.retain(|a| !is_dead(a));
    }
    Ok(())
}

#[cfg(test)]
#[path = "gates_tests.rs"]
mod tests;
