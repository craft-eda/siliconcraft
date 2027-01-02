//! The gate kinds, the error of a network that cannot be read, and the functions over the traits
//! of [`crate::network`]: the isomorphism check and the simulation of a network.
//!
//! The one network of the product is the stored Bit IR ([`crate::BitNet`]); the algorithms read and
//! edit it through the traits. `from_aig` (feature `testing`) makes the network of the tests,
//! an `IncAig` in the node order of ABC after `read_aiger; strash`.

use std::collections::BTreeMap;
use std::fmt;

use crate::network::{LocalLit, Network};
use crate::storage::Storage;

/// The kind of a gate.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum Kind {
    /// `a & b`.
    And,
    /// `a ^ b`, stored with uncomplemented operands.
    Xor,
}

/// A gate: its kind, its operands in literal order and its tag.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Gate {
    /// The kind.
    pub kind: Kind,
    /// The operands, `fanins[0] <= fanins[1]`.
    pub fanins: [LocalLit; 2],
    /// The tag it hashes in (0 for none).
    pub tag: u32,
}

/// Why a file is not a combinational network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetError(pub String);

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NetError {}

/// The price of a 2-input AND and of a 2-input XOR, in any unit.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Prices {
    /// An AND.
    pub and2: f64,
    /// An XOR.
    pub xor2: f64,
}

impl Prices {
    /// One for each: a gate count.
    #[must_use]
    pub const fn unit() -> Prices {
        Prices {
            and2: 1.0,
            xor2: 1.0,
        }
    }
}

/// The number of gates that the outputs of `n` read (the gates that a rebuild from the outputs
/// would make).
#[must_use]
pub fn reachable_gates<N: Network>(n: &N) -> u32 {
    let mut seen = vec![false; n.num_ids() as usize];
    let mut count = 0u32;
    let mut stack: Vec<u32> = (0..n.num_outputs()).map(|k| n.output(k).node()).collect();
    while let Some(v) = stack.pop() {
        if std::mem::replace(&mut seen[v as usize], true) {
            continue;
        }
        if let Some(g) = n.gate_of(v) {
            count += 1;
            stack.extend(g.fanins.iter().map(|l| l.node()));
        }
    }
    count
}

/// The values of every output of `s` over the rows of the input words: `inputs[i]` is the words
/// of input `i` (the node [`Storage::input_node`]), all of one length; the result has one row of
/// words for each output. The evaluation is `craft-sim` (`sweep::Sim`, the graph the
/// sweepers use).
///
/// # Panics
/// When the input rows are not one per input or differ in length, or when the network is too
/// large for an `craft-sim` graph (more than `u32::MAX` nodes).
#[must_use]
pub fn simulate<S: Storage + Sync>(s: &S, inputs: &[Vec<u64>]) -> Vec<Vec<u64>> {
    assert_eq!(inputs.len(), s.num_inputs() as usize, "one row per input");
    let words = inputs.first().map_or(1, Vec::len);
    assert!(inputs.iter().all(|r| r.len() == words), "equal rows");
    let nodes: Vec<u32> = (0..s.num_inputs()).map(|i| s.input_node(i)).collect();
    let mut sim = match crate::sweep::Sim::with_inputs(s, words, &nodes) {
        Ok(sim) => sim,
        Err(e) => panic!("a network that sc-sim holds: {e}"),
    };
    for (&node, row) in nodes.iter().zip(inputs) {
        sim.row_mut(node).copy_from_slice(row);
    }
    sim.eval();
    (0..s.num_outputs())
        .map(|k| {
            let o = s.output(k);
            let flip = if o.is_compl() { u64::MAX } else { 0 };
            sim.row(o.node()).iter().map(|&w| w ^ flip).collect()
        })
        .collect()
}

/// Whether `a` and `b` are the same network from the outputs: same inputs and outputs, and the
/// gates match one for one, kind by kind, with the operands in either order. Node numbers of
/// gates and gates no output reads do not count; an input is the same input when it has the same
/// place among the inputs ([`Storage::input_node`]), wherever each storage keeps it.
#[must_use]
pub fn isomorphic<A: Storage, B: Storage>(a: &A, b: &B) -> bool {
    if a.num_inputs() != b.num_inputs() || a.num_outputs() != b.num_outputs() {
        return false;
    }
    let slots = |s: &dyn Fn(u32) -> u32, n: u32| -> BTreeMap<u32, u32> {
        (0..n).map(|i| (s(i), i)).collect()
    };
    let (ia, ib) = (
        slots(&|i| a.input_node(i), a.num_inputs()),
        slots(&|i| b.input_node(i), b.num_inputs()),
    );
    let mut done: BTreeMap<u32, u32> = BTreeMap::new();
    (0..a.num_outputs()).all(|k| {
        let (x, y) = (a.output(k), b.output(k));
        x.is_compl() == y.is_compl() && same_node(a, b, (&ia, &ib), x.node(), y.node(), &mut done)
    })
}

fn same_node<A: Storage, B: Storage>(
    a: &A,
    b: &B,
    inputs: (&BTreeMap<u32, u32>, &BTreeMap<u32, u32>),
    x: u32,
    y: u32,
    done: &mut BTreeMap<u32, u32>,
) -> bool {
    match (a.gate_of(x), b.gate_of(y)) {
        (None, None) => match (x, y) {
            (0, 0) => true,
            (0, _) | (_, 0) => false,
            _ => matches!((inputs.0.get(&x), inputs.1.get(&y)), (Some(p), Some(q)) if p == q),
        },
        (Some(gx), Some(gy)) => {
            if let Some(&m) = done.get(&x) {
                return m == y;
            }
            if gx.kind != gy.kind || gx.tag != gy.tag {
                return false;
            }
            let pair = |p: [LocalLit; 2], q: [LocalLit; 2], done: &mut BTreeMap<u32, u32>| {
                p[0].is_compl() == q[0].is_compl()
                    && p[1].is_compl() == q[1].is_compl()
                    && same_node(a, b, inputs, p[0].node(), q[0].node(), done)
                    && same_node(a, b, inputs, p[1].node(), q[1].node(), done)
            };
            let [f0, f1] = gx.fanins;
            let ok = pair(gx.fanins, gy.fanins, done)
                || pair([f0, f1], [gy.fanins[1], gy.fanins[0]], done);
            if ok {
                done.insert(x, y);
            }
            ok
        }
        _ => false,
    }
}

/// Reads an AIGER model as the network of the tests: an `IncAig` with the ids of
/// ABC after `read_aiger; strash` (the outputs first, as `Abc_NtkStrash` makes them, then the
/// gates in the order of a walk from the outputs that takes the fanin with the lower id first),
/// so the network holds only what an output reads and equal gates merge.
///
/// # Errors
/// A latch, bad state, constraint, justice or fairness property, a gate that reads an undefined
/// variable or a loop: the network is combinational.
#[cfg(any(test, feature = "testing"))]
pub fn from_aig(aig: &craft_aiger::Aig) -> Result<crate::inc::IncAig, NetError> {
    use crate::inc::IncAig;
    use crate::prelude::*;
    use craft_aiger::AigAnd;

    if !aig.latches.is_empty()
        || !aig.bad.is_empty()
        || !aig.constraints.is_empty()
        || !aig.justice.is_empty()
        || !aig.fairness.is_empty()
    {
        return Err(NetError(
            "the file has latches or properties; the network is combinational".to_owned(),
        ));
    }
    let n = u32::try_from(aig.inputs.len()).map_err(|_| NetError("too many inputs".to_owned()))?;
    let lit = |var: &BTreeMap<u32, LocalLit>, l: u32| -> Option<LocalLit> {
        if l >> 1 == 0 {
            return Some(LocalLit::from_raw(l));
        }
        var.get(&(l >> 1)).map(|b| b.not_if(l & 1 == 1))
    };
    // The gates in the order of the file, hashed (a copy takes the id of the first), when every
    // gate reads variables defined before it.
    let in_order = {
        let mut x0 = IncAig::new(n);
        let mut var: BTreeMap<u32, LocalLit> = BTreeMap::new();
        for (i, &l) in (0..n).zip(&aig.inputs) {
            var.insert(l >> 1, x0.input(i));
        }
        let mut ands: Vec<&AigAnd> = aig.ands.iter().collect();
        ands.sort_by_key(|g| g.lhs);
        let mut ok = true;
        for g in ands {
            let (Some(a), Some(b)) = (lit(&var, g.rhs0), lit(&var, g.rhs1)) else {
                ok = false;
                break;
            };
            let r = x0.and(a, b);
            var.insert(g.lhs >> 1, r);
        }
        // an output that reads a variable nothing defines: the second reader says which
        ok.then_some((x0, var))
            .filter(|(_, var)| aig.outputs.iter().all(|&o| lit(var, o).is_some()))
    };
    if let Some((x0, var)) = in_order {
        let mut x = IncAig::new(n);
        let slots: Vec<_> = aig
            .outputs
            .iter()
            .map(|_| <IncAig as AigOps>::add_output(&mut x))
            .collect();
        let mut drivers: Vec<LocalLit> = Vec::new();
        let mut done: Vec<Option<LocalLit>> = vec![None; x0.num_ids() as usize];
        done[0] = Some(LocalLit::FALSE);
        for i in 0..n {
            done[(1 + i) as usize] = Some(x.input(i));
        }
        for &o in &aig.outputs {
            let root = lit(&var, o).ok_or_else(|| NetError("undefined output".to_owned()))?;
            let mut stack = vec![(root.node(), false)];
            while let Some((v, expanded)) = stack.pop() {
                if done[v as usize].is_some() {
                    continue;
                }
                let g = x0
                    .gate_of(v)
                    .ok_or_else(|| NetError("a node without a gate".to_owned()))?;
                if expanded {
                    let f = |l: LocalLit| done[l.node() as usize].map(|d| d.not_if(l.is_compl()));
                    let (Some(a), Some(b)) = (f(g.fanins[0]), f(g.fanins[1])) else {
                        return Err(NetError("a gate reads a node that is not made".to_owned()));
                    };
                    let r = x.and(a, b);
                    done[v as usize] = Some(r);
                } else {
                    stack.push((v, true));
                    stack.push((g.fanins[1].node(), false));
                    stack.push((g.fanins[0].node(), false));
                }
            }
            let d = done[root.node() as usize].ok_or_else(|| NetError("no image".to_owned()))?;
            drivers.push(d.not_if(root.is_compl()));
        }
        // the outputs read their drivers after every gate is made, as `Abc_NtkStrash` hands them on
        for (&slot, d) in slots.iter().zip(drivers) {
            x.set_output(slot, d);
        }
        return Ok(x);
    }
    from_aig_unordered(aig, n)
}

/// The literal of a model literal over the variables made so far.
#[cfg(any(test, feature = "testing"))]
fn lit_of(var: &BTreeMap<u32, LocalLit>, l: u32) -> Option<LocalLit> {
    if l >> 1 == 0 {
        return Some(LocalLit::from_raw(l));
    }
    var.get(&(l >> 1)).map(|b| b.not_if(l & 1 == 1))
}

/// A model out of order: the definitions are read from the outputs, operands in order.
#[cfg(any(test, feature = "testing"))]
fn from_aig_unordered(aig: &craft_aiger::Aig, n: u32) -> Result<crate::inc::IncAig, NetError> {
    use crate::inc::IncAig;
    use crate::prelude::*;
    use craft_aiger::AigAnd;
    use std::collections::BTreeSet;
    let lit = lit_of;
    let mut x = IncAig::new(n);
    let slots: Vec<_> = aig
        .outputs
        .iter()
        .map(|_| <IncAig as AigOps>::add_output(&mut x))
        .collect();
    let mut var: BTreeMap<u32, LocalLit> = BTreeMap::new();
    for (i, &l) in (0..n).zip(&aig.inputs) {
        var.insert(l >> 1, x.input(i));
    }
    let defs: BTreeMap<u32, &AigAnd> = aig.ands.iter().map(|g| (g.lhs >> 1, g)).collect();
    let mut open: BTreeSet<u32> = BTreeSet::new();
    let mut drivers: Vec<LocalLit> = Vec::new();
    for &o in &aig.outputs {
        // Iterative post-order over the definitions, operands in order.
        let mut stack = vec![o >> 1];
        while let Some(&v) = stack.last() {
            if v == 0 || var.contains_key(&v) {
                stack.pop();
                continue;
            }
            let g = defs
                .get(&v)
                .ok_or_else(|| NetError(format!("variable {v} is not defined")))?;
            let missing: Vec<u32> = [g.rhs0, g.rhs1]
                .iter()
                .map(|l| l >> 1)
                .filter(|c| *c != 0 && !var.contains_key(c))
                .collect();
            if missing.is_empty() {
                let (Some(a), Some(b)) = (lit(&var, g.rhs0), lit(&var, g.rhs1)) else {
                    return Err(NetError(format!(
                        "variable {v} reads an undefined variable"
                    )));
                };
                let r = x.and(a, b);
                var.insert(v, r);
                stack.pop();
            } else {
                // A variable that is on top again with an operand still missing is on a loop.
                if !open.insert(v) {
                    return Err(NetError("the gates make a loop".to_owned()));
                }
                for c in missing.into_iter().rev() {
                    stack.push(c);
                }
            }
        }
        let l = lit(&var, o).ok_or_else(|| NetError("undefined output".to_owned()))?;
        drivers.push(l);
    }
    for (&slot, d) in slots.iter().zip(drivers) {
        x.set_output(slot, d);
    }
    Ok(x)
}
