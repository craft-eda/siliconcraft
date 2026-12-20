//! The arrival-driven decomposition of a region before its cover.
//!
//! A cover is structural: it chooses cells for the AND and XOR form a region has and never
//! orders the inputs of a chain. This step gives the region a second form of the same function
//! in which a late leaf is near the output: the AND supergates of the region are rebuilt, the
//! two earliest leaves paired first, by the balancing of `sc_logic::balance` (the port of
//! `Abc_NtkBalance`, ABC `src/base/abci/abcBalance.c`; its module names the sources). The
//! arrival of a leaf is its level: its arrival past the earliest leaf of the region in units of
//! one gate delay ([`Decompose::unit`]). An XOR row is copied over the images of its operands
//! and a supergate does not cross an arithmetic region, as the balancing has it.
//!
//! The step is a choice between two forms of one function, so it is no part of the import or
//! the cover: [`decompose`] makes the second form as a region of its own ([`Decomposed`]: the
//! Bit IR of the region with the new nodes above the old ones, and the literal table, the
//! gates, the outputs and the times with the new roots), which `cover_region` and `splice` take
//! as they take the region. The caller covers both forms and keeps the better one
//! ([`worst_slack`]).
//!
//! Work and memory: two copies of the scratch Bit IR of the region and one balancing session on
//! it, so everything is sized by the region. Serial inside the task of its region.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::flat::Serial;
use sc_bit::{BitIr, BitPortDir, Lit, NodeId, NodeKind};
use sc_db::LibSet;
use sc_db::library::{PinDirection, PinUse};
use sc_logic::{AigOps, BalanceParams, BitNet, Network, Storage, balance_in};

use super::delay::{FS_INF, Fs, MatchDelay, ModuleTimes};
use super::net_region::NetRegion;
use super::scope::{Region, RegionCover};
use crate::codes::SYN0436;
use crate::matchlib::MatchLib;
use crate::timing::ModuleNets;

/// The most levels an arrival is turned into: a leaf later than this many gate delays past the
/// earliest leaf is as late as that. It bounds the levels well below the range of `u32`.
const MAX_LEVELS: Fs = 1 << 20;

/// The arrival-driven decomposition as an option of a region generator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decompose {
    /// One gate delay in fs, above zero: the arrival of a leaf is its level in this unit.
    pub unit: Fs,
}

impl Decompose {
    /// The decomposition with the gate delay of `model`: the slowest input of the cell that
    /// gives the model its reference load (the smallest usable 2-input AND cell of any phase,
    /// else the inverter, as `C_ref` of `CellLine::new`), driving that load. `None` when the
    /// model has no delay for that cell.
    #[must_use]
    pub fn of(model: &dyn MatchDelay, libs: &LibSet, lib: &MatchLib) -> Option<Decompose> {
        let cell = lib
            .smallest(0b1000, 2)
            .map_or_else(|| lib.inverter().0, |(c, _)| c);
        let unit = libs
            .master(cell)
            .pins
            .iter()
            .enumerate()
            .filter(|(_, p)| p.direction == PinDirection::Input && p.use_ == PinUse::Signal)
            .filter_map(|(i, _)| model.pin_delay(cell, u16::try_from(i).ok()?, model.c_ref_ff()))
            .max()?;
        (unit > 0).then_some(Decompose { unit })
    }
}

/// The second form of a region: what `cover_region` and `splice` read of a region, with the
/// roots of the decomposed logic.
#[derive(Debug)]
pub struct Decomposed {
    /// The Bit IR of the region with the nodes of the second form above the nodes it had.
    pub ir: BitIr,
    /// The literal table: the leaves and the inner roots as the region has them, each output
    /// net on its new root.
    pub nets: ModuleNets,
    /// The gates of the region (an output gate under its new root), the nodes of the second
    /// form and the leaves.
    pub region: Region,
    /// The new root of each output, ascending.
    pub outputs: Vec<Lit>,
    /// The times of the region with the required time and the load of each output on its new
    /// root.
    pub times: ModuleTimes,
}

fn fail(what: &str, d: &Diagnostic) -> Diagnostic {
    Diagnostic::new(
        SYN0436,
        format!("the region cannot be decomposed: {what}: {}", d.message),
    )
}

/// The level of each leaf of `r`: its arrival past the earliest leaf in units of `unit`, to
/// the nearest unit. A leaf without an arrival is at time 0, as the cover takes it.
fn leaf_levels(r: &NetRegion, times: &ModuleTimes, unit: Fs) -> BTreeMap<u32, u32> {
    let at = |l: Lit| times.arrival(l).unwrap_or(0);
    let first = r.region.leaves.iter().map(|&l| at(l)).min().unwrap_or(0);
    r.region
        .leaves
        .iter()
        .map(|&l| {
            let past = at(l).saturating_sub(first);
            let level = (past.saturating_add(unit / 2) / unit).clamp(0, MAX_LEVELS);
            (l.node().raw(), u32::try_from(level).unwrap_or(0))
        })
        .collect()
}

/// The image of scratch literal `x` under the node map `map` (scratch node to literal).
fn image(map: &BTreeMap<u32, Lit>, x: Lit) -> Option<Lit> {
    if x.node().raw() == 0 {
        return Some(x);
    }
    let y = *map.get(&x.node().raw())?;
    Some(if x.is_compl() { y.not() } else { y })
}

/// The diagnostic of a region that cannot be decomposed because of `what`.
fn bad(what: &str) -> Diagnostic {
    Diagnostic::new(SYN0436, format!("the region cannot be decomposed: {what}"))
}

/// The scratch Bit IR of `r` balanced on a copy: the level of each input is its arrival in
/// `times`, in units of `how`. Its ports are the rows of the ports of the region.
fn balanced(r: &NetRegion, times: &ModuleTimes, how: Decompose) -> Result<BitIr, Diagnostic> {
    let mut scratch = r.ir.clone();
    let levels = leaf_levels(r, times, how.unit.max(1));
    let (mut net, _) =
        BitNet::open(&mut scratch, r.module, &Serial).map_err(|d| fail("the session", &d))?;
    for i in 0..net.num_inputs() {
        let local = net.input_node(i);
        let level = net
            .body()
            .row_of(local)
            .and_then(|row| levels.get(&row))
            .copied()
            .unwrap_or(0);
        net.set_level(local, level);
    }
    balance_in(&mut net, BalanceParams::default());
    net.commit().map_err(|d| fail("the commit", &d))?;
    if r.ir.ports_of(r.module) != scratch.ports_of(r.module) {
        return Err(bad(
            "the ports of the balanced copy are not those of the region",
        ));
    }
    Ok(scratch)
}

/// Makes the gates of the balanced copy `scratch` again in `ir`, above the nodes of the
/// region: fanins first, from the outputs `outs` (old and new driver), on a stack of the size
/// of the copy. `map` takes a scratch node to its literal in `ir`; it holds the leaves and
/// gets the gates.
#[allow(
    clippy::many_single_char_names,
    reason = "literals named as in the cover"
)]
fn remake(
    scratch: &BitIr,
    ir: &mut BitIr,
    m: sc_bit::BModuleId,
    map: &mut BTreeMap<u32, Lit>,
    outs: &[(Lit, Lit)],
) -> Result<(), Diagnostic> {
    let mut stack: Vec<NodeId> = outs.iter().rev().map(|o| o.1.node()).collect();
    while let Some(&n) = stack.last() {
        if n.raw() == 0 || map.contains_key(&n.raw()) {
            stack.pop();
            continue;
        }
        let kind = scratch.node_kind(n);
        if !matches!(kind, NodeKind::And | NodeKind::Xor) {
            return Err(bad(
                "the balanced copy reads a node that is no gate and no leaf",
            ));
        }
        let [a, b] = scratch.fanins(n);
        match (image(map, a), image(map, b)) {
            (Some(x), Some(y)) => {
                let region = scratch.node_dp_region(n);
                let made = match kind {
                    NodeKind::Xor => ir.xor(m, x, y, region),
                    _ => ir.and(m, x, y, region),
                }
                .map_err(|d| fail("a gate", &d))?;
                ir.set_node_origin(made.node(), scratch.node_origin(n))
                    .map_err(|d| fail("an origin", &d))?;
                map.insert(n.raw(), made);
                stack.pop();
            }
            (x, y) => {
                if y.is_none() {
                    stack.push(b.node());
                }
                if x.is_none() {
                    stack.push(a.node());
                }
            }
        }
    }
    Ok(())
}

/// The region `r` in its arrival-driven form for the leaf arrivals of `times`; `None` when the
/// form has a constant output (the region is then left to its own form).
///
/// # Errors
/// `SYN0436` when the balancing session cannot be opened or written, or its result cannot be
/// read: a fault of the step, never a property of the region.
#[allow(
    clippy::many_single_char_names,
    reason = "literals named as in the cover"
)]
pub fn decompose(
    r: &NetRegion,
    times: &ModuleTimes,
    how: Decompose,
) -> Result<Option<Decomposed>, Diagnostic> {
    let m = r.module;
    let scratch = balanced(r, times, how)?;
    // The ports are the same rows in both (`balanced`): an input is the leaf it was, an output
    // has its new driver.
    let old_ports = r.ir.ports_of(m);
    let mut ir = r.ir.clone();
    let mut map: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut leaf_nodes: BTreeSet<u32> = BTreeSet::new();
    let mut outs: Vec<(Lit, Lit)> = Vec::with_capacity(r.outputs.len());
    for &p in &old_ports {
        let (old, new) = (r.ir.port_info(p), scratch.port_info(p));
        let (o, n) = (Lit::from_raw(old.driver), Lit::from_raw(new.driver));
        if old.dir == BitPortDir::In {
            map.insert(n.node().raw(), if n.is_compl() { o.not() } else { o });
            leaf_nodes.insert(o.node().raw());
        } else {
            outs.push((o, n));
        }
    }
    if outs.len() != r.outputs.len() || outs.iter().zip(&r.outputs).any(|(a, b)| a.0 != *b) {
        return Err(bad(
            "the outputs of the balanced copy are not those of the region",
        ));
    }
    let first_new = ir.node_count();
    remake(&scratch, &mut ir, m, &mut map, &outs)?;
    // The root of each output. Two nets stay apart as the netlist has them: an output that is a
    // leaf, or the root of an output before it, gets a node of its own (as the import does).
    let mut new_root: BTreeMap<u32, Lit> = BTreeMap::new();
    let mut taken: BTreeSet<u32> = BTreeSet::new();
    for &(o, n) in &outs {
        let Some(mut x) = image(&map, n) else {
            return Err(bad("an output of the balanced copy has no image"));
        };
        if x.node().raw() == 0 {
            return Ok(None);
        }
        if leaf_nodes.contains(&x.node().raw()) || !taken.insert(x.node().raw()) {
            let origin = r.ir.node_origin(o.node());
            x = ir
                .and(m, x, x, r.ir.node_dp_region(o.node()))
                .map_err(|d| fail("a gate", &d))?;
            ir.set_node_origin(x.node(), origin)
                .map_err(|d| fail("an origin", &d))?;
            taken.insert(x.node().raw());
        }
        new_root.insert(o.raw(), x);
    }
    let moved = |l: Lit| new_root.get(&l.raw()).copied().unwrap_or(l);
    let mut gates: Vec<(Lit, sc_core::id::InstId)> =
        r.region.gates.iter().map(|g| (moved(g.0), g.1)).collect();
    gates.sort_by_key(|g| g.0.raw());
    let mut nets: Vec<(Lit, sc_core::id::NetId)> =
        r.nets.nets.iter().map(|e| (moved(e.0), e.1)).collect();
    nets.sort_by_key(|e| e.0.raw());
    let mut outputs: Vec<Lit> = r.outputs.iter().map(|&o| moved(o)).collect();
    outputs.sort_by_key(|l| l.raw());
    let rekey = |rows: &[(Lit, Fs)]| {
        let mut v: Vec<(Lit, Fs)> = rows.iter().map(|e| (moved(e.0), e.1)).collect();
        v.sort_by_key(|e| e.0.raw());
        v
    };
    let mut loads: Vec<(Lit, f64)> = times.loads.iter().map(|e| (moved(e.0), e.1)).collect();
    loads.sort_by_key(|e| e.0.raw());
    let nodes: Vec<NodeId> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|n| n.raw() >= first_new)
        .collect();
    Ok(Some(Decomposed {
        nets: ModuleNets {
            bit: r.nets.bit,
            module: r.nets.module,
            nets,
            gates: gates.clone(),
        },
        region: Region {
            gates,
            nodes,
            leaves: r.region.leaves.clone(),
        },
        outputs,
        times: ModuleTimes {
            inputs: times.inputs.clone(),
            outputs: rekey(&times.outputs),
            missing: times.missing,
            loads,
        },
        ir,
    }))
}

/// The worst slack of the outputs `outputs` of a cover in fs by the cover's own times: the
/// least required time less arrival over the outputs with a required time, or the latest
/// arrival negated when no output has one. `None` for a cover without times.
#[must_use]
pub fn worst_slack(cover: &RegionCover, times: &ModuleTimes, outputs: &[Lit]) -> Option<Fs> {
    let t = cover.timing.as_ref()?;
    if t.arrival.len() != outputs.len() {
        return None;
    }
    let slack = outputs
        .iter()
        .zip(&t.arrival)
        .filter_map(|(&o, a)| {
            let need = times.required(o);
            (need != FS_INF).then(|| need.saturating_sub(a.1))
        })
        .min();
    slack.or_else(|| t.arrival.iter().map(|a| a.1.saturating_neg()).min())
}
