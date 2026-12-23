//! The second look at the set of points: is there a claim for everything the verdict speaks about?
//!
//! The verdict rests on a list that nobody proves: a missing point is a bit that was not
//! checked. This module goes over the finished list with a walk of its own and shares with the
//! code that made it only the graph, the map and the reads of an undefined bit. It asks:
//!
//! 1. Every output bit of gold, every input bit of a library cell and every register bit, as the
//!    models count them, is in the step.
//! 2. Every compared bit has a point with its own literals.
//! 3. Every gold register bit that a point reads has a point with its own next value and the next
//!    value of what the map puts there; without an entry it is in the list of the free bits.
//! 4. An entry is a constant or a register bit of the netlist, and the netlist side of a point
//!    reads nothing of gold.

use std::collections::BTreeMap;

use sc_equiv_aig::Lit;
use sc_equiv_aig::aig::Node;
use sc_equiv_model::miter::BadKind;
use sc_equiv_model::step::Step;

use super::fill::Forms;
use super::map::RegisterMap;
use super::points::{Points, What};

/// The most faults that are listed.
const MAX: usize = 16;

/// What is missing or wrong in the points; empty when they are complete.
pub(super) fn faults(
    step: &Step,
    map: &RegisterMap,
    forms: &Forms,
    points: &Points,
) -> Vec<String> {
    let mut out = Vec::new();
    counted(step, &mut out);

    let mut compared = vec![0u32; step.compares.len()];
    let mut of_register: BTreeMap<usize, [Lit; 3]> = BTreeMap::new();
    for p in &points.list {
        match p.what {
            What::Compare(k) => match step.compares.get(k) {
                Some(c) if p.lits() == [c.gold, c.undefined, c.imp] => compared[k] += 1,
                _ => out.push(format!("the point of compared bit {k} has other literals")),
            },
            What::Register(k) => {
                if of_register.insert(k, p.lits()).is_some() {
                    out.push(format!("register bit {k} has two points"));
                }
            }
        }
    }
    for (c, n) in step.compares.iter().zip(&compared) {
        if *n != 1 {
            out.push(format!("`{}` has {n} points", c.bit));
        }
    }

    // Everything the points read, with the gold register bits as the ends.
    let mut bit_of: BTreeMap<u32, usize> = BTreeMap::new();
    for (k, g) in step.gold.iter().enumerate() {
        bit_of.insert(g.latch.var(), k);
    }
    let walk = |roots: &mut dyn Iterator<Item = Lit>, seen: &mut Vec<bool>| {
        let mut found = Vec::new();
        let mut stack: Vec<u32> = roots.map(Lit::var).collect();
        while let Some(v) = stack.pop() {
            let Some(s) = seen.get_mut(v as usize) else {
                continue;
            };
            if std::mem::replace(s, true) {
                continue;
            }
            match step.aig.node(v) {
                Some(Node::And(a, b)) => stack.extend([a.var(), b.var()]),
                Some(Node::Latch(_)) => found.push(v),
                Some(Node::Input(_)) => forms.reads(step, v, &mut |l| stack.push(l.var())),
                None => {}
            }
        }
        found
    };
    let mut seen = vec![false; step.aig.num_vars() as usize + 1];
    let mut all = points.list.iter().flat_map(super::points::Point::lits);
    for v in walk(&mut all, &mut seen) {
        // A latch that is no gold register bit is one of the netlist.
        let Some(&k) = bit_of.get(&v) else { continue };
        let Some(e) = map.entry(k) else {
            if points.free.binary_search(&k).is_err() {
                out.push(format!(
                    "register bit {k} is read, has no entry and is not listed"
                ));
            }
            continue;
        };
        let g = &step.gold[k];
        let next = match step.aig.node(e.to.var()) {
            None if e.to.is_const() => Some(e.to),
            Some(Node::Latch(id)) if !bit_of.contains_key(&e.to.var()) => step
                .aig
                .latch(id)
                .map(|l| if e.to.is_negated() { !l.next } else { l.next }),
            _ => None,
        };
        let Some(next) = next else {
            out.push(format!(
                "the entry of register bit {k} is no constant and no register bit of the netlist"
            ));
            continue;
        };
        if of_register.get(&k) != Some(&[g.next, g.undefined, next]) {
            out.push(format!(
                "register bit {k} is read and has no point of its own"
            ));
        }
    }
    let mut seen = vec![false; step.aig.num_vars() as usize + 1];
    let mut netlist = points.list.iter().map(|p| p.imp);
    if walk(&mut netlist, &mut seen)
        .iter()
        .any(|v| bit_of.contains_key(v))
        || step.fills.bits.iter().any(|b| seen[b.var.var() as usize])
    {
        out.push("the netlist side of a point reads gold".to_owned());
    }

    if out.len() > MAX {
        let more = out.len() - MAX;
        out.truncate(MAX);
        out.push(format!("and {more} more"));
    }
    out
}

/// The counts of the step against those of the models.
fn counted(step: &Step, out: &mut Vec<String>) {
    let mut bits: BTreeMap<&str, u64> = BTreeMap::new();
    let mut pins = 0u64;
    for c in &step.compares {
        match c.kind {
            BadKind::Output => *bits.entry(c.port.as_str()).or_default() += 1,
            BadKind::CellInput => pins += 1,
            BadKind::TristateEnable | BadKind::SideCondition => {}
        }
    }
    for (port, width) in &step.expected.outputs {
        let n = bits.remove(port.as_str()).unwrap_or(0);
        if n != u64::from(*width) {
            out.push(format!(
                "the output `{port}` has {width} bits, {n} are compared"
            ));
        }
    }
    if !bits.is_empty() {
        out.push(format!("{} compared ports are no output", bits.len()));
    }
    for (what, n, want) in [
        ("cell input bits", pins, step.expected.cell_input_bits),
        (
            "register bits",
            step.gold.len() as u64,
            step.expected.register_bits,
        ),
    ] {
        if n != want {
            out.push(format!("gold has {want} {what}, the step has {n}"));
        }
    }
}
