//! What is lost with a point that is not proved: one walk over the graph of the step.
//!
//! A point holds for a step only while the map holds for the register bits that its cone reads.
//! So a register bit whose point is open takes with it every point that reads it, and theirs in
//! turn, until nothing changes. A flop of the netlist with an entry of the map is the same, and so are
//! the flops of a fact, for each point that reads one. A library cell that is not modelled is the same: its outputs are
//! shared only while its inputs agree, so an open input bit takes the points that read an output.
//! What is left rests on nothing that is open.
//!
//! Cost: one visit of each variable and one of each edge. No solver.

use std::collections::BTreeSet;

use sc_equiv_aig::Lit;
use sc_equiv_model::step::Step;

use super::graph::{Readers, gate_reads};
use super::map::RegisterMap;
use super::points::{Point, What};

/// The points as readers of the variables of the step.
pub(super) struct Walk<'a> {
    step: &'a Step,
    points: &'a [Point],
    /// The gates that read each variable.
    gates: Readers,
    /// The points that each variable is a root of.
    roots: Readers,
    /// The variables that a point reads each fact of the map with.
    of_fact: Vec<Vec<u32>>,
    /// The black box behind each compared bit of an input pin, plus one.
    box_of: Vec<u32>,
}

impl<'a> Walk<'a> {
    pub(super) fn new(step: &'a Step, map: &RegisterMap, points: &'a [Point]) -> Walk<'a> {
        let n = step.aig.num_vars() as usize + 1;
        let gates = Readers::new(n, |f| gate_reads(&step.aig, f));
        let roots = Readers::new(n, |f| {
            for (p, k) in points.iter().zip(0..) {
                for l in p.roots(map) {
                    f(l.var(), k);
                }
            }
        });
        let mut box_of = vec![0; step.compares.len()];
        for (b, k) in step.boxes.iter().zip(1..) {
            for i in &b.inputs {
                box_of[*i] = k;
            }
        }
        let mut of_fact = vec![Vec::new(); map.facts().len()];
        if !of_fact.is_empty() {
            let bits = step.gold.iter().map(|g| &g.latch).chain(&step.imp);
            for v in bits.map(|l| l.var()) {
                if let Some(k) = map.fact_of(v) {
                    of_fact[k].push(v);
                }
            }
        }
        Walk {
            step,
            points,
            gates,
            roots,
            of_fact,
            box_of,
        }
    }

    /// The points that read one of `vars`, directly.
    pub(super) fn reading(&self, vars: impl Iterator<Item = Lit>) -> Vec<bool> {
        self.spread(vars.map(Lit::var).collect(), &[], false)
    }

    /// The points that read one of the facts `which`, directly.
    pub(super) fn reading_facts(&self, which: &BTreeSet<usize>) -> Vec<bool> {
        let vars = which.iter().flat_map(|k| &self.of_fact[*k]);
        self.spread(vars.copied().collect(), &[], false)
    }

    /// The points that are lost when those in `open` are not proved.
    pub(super) fn lost(&self, open: &[usize]) -> Vec<bool> {
        self.spread(Vec::new(), open, true)
    }

    fn spread(&self, mut stack: Vec<u32>, open: &[usize], through: bool) -> Vec<bool> {
        let mut gone = vec![false; self.points.len()];
        let mut seen = vec![false; self.step.aig.num_vars() as usize + 1];
        let mut points: Vec<usize> = open.to_vec();
        loop {
            while let Some(p) = points.pop() {
                if std::mem::replace(&mut gone[p], true) || !through {
                    continue;
                }
                match self.points[p].what {
                    What::Register(k) => stack.push(self.step.gold[k].latch.var()),
                    What::Flop(v) => stack.push(v),
                    What::Fact(k) => stack.extend(&self.of_fact[k]),
                    What::Compare(k) => {
                        if let Some(b) = (self.box_of[k] as usize).checked_sub(1) {
                            stack.extend(self.step.boxes[b].outputs.iter().map(|l| l.var()));
                        }
                    }
                }
            }
            let Some(v) = stack.pop() else {
                return gone;
            };
            // The constant is a variable that everything may read.
            if v == 0 || std::mem::replace(&mut seen[v as usize], true) {
                continue;
            }
            stack.extend_from_slice(self.gates.of(v));
            points.extend(self.roots.of(v).iter().map(|p| *p as usize));
        }
    }
}
