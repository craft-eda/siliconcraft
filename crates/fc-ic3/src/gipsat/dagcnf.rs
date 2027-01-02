//! The clauses of a circuit in the form of a DAG: the clauses of each variable and the
//! variables that they read.
//!
//! Source: `deps/logicrs/src/dagcnf/mod.rs` (`DagCnf`) of rIC3 (BSD-3-Clause, see
//! `LICENSE-RIC3`). Here the only relation is the AND gate (`out = a & b`: three clauses), and the
//! storage is flat: the literals of all clauses in one array, with the start of each clause and
//! of each variable. `dep(v)` are the variables of the clauses of `v` other than `v`: the
//! operands. A variable with no gate (an input, a register, the constant) has no clause and no
//! dependency. The constant has its unit clause, as in `DagCnf::default`.

use super::lit::{Lit, Var};

#[derive(Clone, Debug, Default)]
pub(crate) struct DagCnf {
    num_var: usize,
    /// For each variable, the index of its first clause in `clause_start`; one more entry.
    rel_start: Vec<u32>,
    /// For each clause, the index of its first literal in `lits`; one more entry.
    clause_start: Vec<u32>,
    lits: Vec<Lit>,
    /// For each variable, the index of its first dependency in `dep`; one more entry.
    dep_start: Vec<u32>,
    dep: Vec<Var>,
}

impl DagCnf {
    /// The clauses of the gates over `num_var` variables (the constant is variable 0).
    /// `gate(v)` is the gate with the output `v`, as `(output, a, b)` of which the output is
    /// the positive literal of `v`.
    pub(crate) fn from_gates(
        num_var: usize,
        gate: impl Fn(Var) -> Option<(Lit, Lit, Lit)>,
    ) -> Self {
        let mut d = Self {
            num_var,
            rel_start: Vec::with_capacity(num_var + 1),
            clause_start: vec![0],
            lits: Vec::new(),
            dep_start: Vec::with_capacity(num_var + 1),
            dep: Vec::new(),
        };
        for v in 0..num_var {
            d.rel_start.push(d.clause_start.len() as u32 - 1);
            d.dep_start.push(d.dep.len() as u32);
            if v == 0 {
                // The constant: its negative literal holds.
                d.lits.push(Lit::TRUE);
                d.clause_start.push(d.lits.len() as u32);
            }
            if let Some((out, a, b)) = gate(Var::new(v)) {
                for clause in [vec![!out, a], vec![!out, b], vec![out, !a, !b]] {
                    d.lits.extend_from_slice(&clause);
                    d.clause_start.push(d.lits.len() as u32);
                }
                d.dep.push(a.var());
                if b.var() != a.var() {
                    d.dep.push(b.var());
                }
            }
        }
        d.rel_start.push(d.clause_start.len() as u32 - 1);
        d.dep_start.push(d.dep.len() as u32);
        d
    }

    #[inline]
    pub(crate) fn num_var(&self) -> usize {
        self.num_var
    }

    #[inline]
    pub(crate) fn dep(&self, v: Var) -> &[Var] {
        let i = v.idx();
        &self.dep[self.dep_start[i] as usize..self.dep_start[i + 1] as usize]
    }

    /// Every clause, by variable.
    pub(crate) fn clause(&self) -> impl Iterator<Item = &[Lit]> + '_ {
        self.clause_start
            .windows(2)
            .map(|w| &self.lits[w[0] as usize..w[1] as usize])
    }

    /// A planted mistake (`tests::Mistake::DomainMissesDep`): a gate lists only its first
    /// operand.
    #[cfg(test)]
    pub(crate) fn drop_second_dependencies(&mut self) {
        let mut dep = Vec::new();
        let mut start = vec![0];
        for v in 0..self.num_var {
            let d = &self.dep[self.dep_start[v] as usize..self.dep_start[v + 1] as usize];
            dep.extend(d.iter().take(1));
            start.push(dep.len() as u32);
        }
        self.dep = dep;
        self.dep_start = start;
    }

    #[cfg(test)]
    pub(crate) fn num_clause(&self) -> usize {
        self.clause_start.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gate_has_three_clauses_and_its_operands_as_dependencies() {
        let d = DagCnf::from_gates(4, |v| {
            (v.0 == 3).then(|| (v.lit(), Var(1).lit(), !Var(2).lit()))
        });
        assert_eq!(d.num_clause(), 4, "the constant and the gate");
        assert_eq!(d.dep(Var(3)), &[Var(1), Var(2)]);
        assert_eq!(d.dep(Var(1)), &[] as &[Var]);
        let cls: Vec<Vec<Lit>> = d.clause().map(<[Lit]>::to_vec).collect();
        assert_eq!(cls[0], vec![Lit::TRUE]);
        assert_eq!(cls[1], vec![!Var(3).lit(), Var(1).lit()]);
        assert_eq!(cls[3], vec![Var(3).lit(), !Var(1).lit(), Var(2).lit()]);
    }

    #[test]
    fn a_gate_over_one_variable_twice_has_one_dependency() {
        let d = DagCnf::from_gates(3, |v| {
            (v.0 == 2).then(|| (v.lit(), Var(1).lit(), !Var(1).lit()))
        });
        assert_eq!(d.dep(Var(2)), &[Var(1)]);
    }
}
