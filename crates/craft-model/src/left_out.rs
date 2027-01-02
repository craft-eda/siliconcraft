//! The library cells that the check leaves out.
//!
//! A cell that cannot change a logic value has nothing to compare, and the back end adds such
//! cells: taps, fillers, decaps and antenna diodes. The rule ([`LeftOut::of`]):
//!
//! - A cell without a signal pin ([`Inert::Supply`]) is left out of both sides: the logic sees
//!   nothing of it.
//! - A cell with inputs only and no state ([`Inert::Inputs`]) is left out when it is an instance
//!   of the implementation that gold does not have. What drives the inputs of one that gold has
//!   is a result of the design, so the miter pairs it and compares its inputs.
//! - Every other instance stays.
//!
//! The kind is a fact of the library cell ([`crate::ir::CellTarget::inert`]), so a pin that an
//! instance leaves open does not change it. An instance that does not fit its kind (a connection
//! on a cell without signal pins, an output on a cell with inputs only) stays.
//!
//! This is trusted code: an instance that is left out by mistake is one that nobody checks. What
//! is left out is counted ([`LeftOut::cells`]). The nets of such an instance stay in the model:
//! two drivers on a net and an `assign` that joins two nets are found as without the instance.
//!
//! Cost: linear in the instances of the modules that hold a library cell or lead to one, for
//! each occurrence. The instances of gold are walked only when the implementation has a cell
//! with inputs only.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_core::hier_name::HierPath;
use craft_model_aig::Side;

use crate::ir::{CellTarget, Dir, Inert, Inst, InstTarget, Model};

/// The instances of one library cell that one side has and the check leaves out.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct LeftOutCells {
    /// The side of the instances.
    pub side: Side,
    /// Why they cannot change a logic value.
    pub kind: Inert,
    /// The library cell.
    pub cell: Arc<str>,
    /// The number of instances in the flat design.
    pub count: u64,
}

/// What the check of a pair of designs leaves out.
#[derive(Clone, Default, Debug)]
pub struct LeftOut {
    /// The instances without a signal pin, counted.
    supply: BTreeMap<(Side, Arc<str>), u64>,
    /// The instances of the implementation with inputs only that gold does not have.
    inputs: BTreeMap<HierPath, Arc<str>>,
}

impl LeftOut {
    /// What the check of `gold` and `imp` leaves out. A model that the verifier refuses gives
    /// nothing.
    #[must_use]
    pub fn of(gold: &Model, imp: &Model) -> LeftOut {
        let mut out = LeftOut::default();
        let mut twice = BTreeSet::new();
        for (side, m) in [(Side::Gold, gold), (Side::Impl, imp)] {
            let Some(live) = reaching(m, |i| m.modules[i].insts.iter().any(|x| kind(x).is_some()))
            else {
                return LeftOut::default();
            };
            walk(m, &live, |path, inst| match kind(inst) {
                Some((Inert::Supply, cell)) => {
                    *out.supply.entry((side, cell.name.clone())).or_default() += 1;
                }
                Some((Inert::Inputs, cell)) if side == Side::Impl => {
                    let key = path.concat(&inst.name);
                    if out.inputs.insert(key.clone(), cell.name.clone()).is_some() {
                        twice.insert(key);
                    }
                }
                _ => {}
            });
        }
        // Two instances under one path stay, for the pairing to refuse.
        out.inputs.retain(|key, _| !twice.contains(key));
        if !out.inputs.is_empty() {
            // Any instance of gold counts, also one of a module.
            walk(gold, &vec![true; gold.modules.len()], |path, inst| {
                out.inputs.remove(&path.concat(&inst.name));
            });
        }
        out
    }

    /// Whether the instance `inst` below `path` of `side` is left out.
    pub(crate) fn has(&self, side: Side, path: &HierPath, inst: &Inst) -> bool {
        match kind(inst) {
            Some((Inert::Supply, _)) => true,
            Some((Inert::Inputs, _)) => {
                side == Side::Impl
                    && !self.inputs.is_empty()
                    && self.inputs.contains_key(&path.concat(&inst.name))
            }
            None => false,
        }
    }

    /// Whether the instance `path` of the implementation is a cell with inputs only that is
    /// left out.
    pub(crate) fn has_input_cell(&self, path: &HierPath) -> bool {
        self.inputs.contains_key(path)
    }

    /// The counts: gold first, then by kind, then by the name of the cell.
    #[must_use]
    pub fn cells(&self) -> Vec<LeftOutCells> {
        let mut n: BTreeMap<(Side, Inert, &Arc<str>), u64> = BTreeMap::new();
        for ((side, cell), count) in &self.supply {
            n.insert((*side, Inert::Supply, cell), *count);
        }
        for cell in self.inputs.values() {
            *n.entry((Side::Impl, Inert::Inputs, cell)).or_default() += 1;
        }
        n.into_iter()
            .map(|((side, kind, cell), count)| LeftOutCells {
                side,
                kind,
                cell: cell.clone(),
                count,
            })
            .collect()
    }
}

/// The library cell of `inst` and why it cannot change a logic value, when the instance fits.
fn kind(inst: &Inst) -> Option<(Inert, &CellTarget)> {
    let InstTarget::Cell(cell) = &inst.target else {
        return None;
    };
    let fits = match cell.inert? {
        Inert::Supply => inst.conns.is_empty(),
        Inert::Inputs => inst.conns.iter().all(|c| c.dir == Dir::In),
    };
    fits.then_some((cell.inert?, cell))
}

/// Calls `f` with each instance of the flat design and the path of the module that holds it.
/// Only the modules in `live` are entered.
fn walk(m: &Model, live: &[bool], mut f: impl FnMut(&HierPath, &Inst)) {
    let mut stack = vec![(HierPath::root(), m.top.index())];
    while let Some((path, mi)) = stack.pop() {
        for inst in &m.modules[mi].insts {
            f(&path, inst);
            if let InstTarget::Module(c) = &inst.target
                && live[c.index()]
            {
                stack.push((path.concat(&inst.name), c.index()));
            }
        }
    }
}

/// Whether each module that the top reaches is one with `has` or reaches one: one walk of the
/// module graph, callees first. `None` for an instance of a module that is not there and for a
/// module that instantiates itself.
pub(crate) fn reaching(m: &Model, has: impl Fn(usize) -> bool) -> Option<Vec<bool>> {
    let n = m.modules.len();
    let mut live = vec![false; n];
    // 0: not met, 1: on the stack, 2: done.
    let mut state = vec![0u8; n];
    let top = m.top.index();
    if top >= n {
        return None;
    }
    state[top] = 1;
    live[top] = has(top);
    // (module, next instance)
    let mut stack: Vec<(usize, usize)> = vec![(top, 0)];
    while let Some(&(mi, k)) = stack.last() {
        let Some(inst) = m.modules[mi].insts.get(k) else {
            state[mi] = 2;
            stack.pop();
            if let Some(&(parent, _)) = stack.last() {
                live[parent] |= live[mi];
            }
            continue;
        };
        if let Some(top_of_stack) = stack.last_mut() {
            top_of_stack.1 += 1;
        }
        let InstTarget::Module(c) = &inst.target else {
            continue;
        };
        let c = c.index();
        match state.get(c)? {
            0 => {
                state[c] = 1;
                live[c] = has(c);
                stack.push((c, 0));
            }
            2 => live[mi] |= live[c],
            _ => return None,
        }
    }
    Some(live)
}
