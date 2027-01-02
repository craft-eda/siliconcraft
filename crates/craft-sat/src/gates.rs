//! The clauses of a two-input gate (Tseitin, 1968): the one place that says how an AND and an
//! XOR become clauses, for any circuit type. A caller keeps its own map from nodes to variables
//! and makes the cone it needs; these functions only add the clauses of one gate.
//!
//! Sources: ABC `src/sat/bsat/satSolver.c` (`sat_solver_add_and`, `sat_solver_add_xor`) and
//! mockturtle `algorithms/circuit_validator.hpp` (`add_clauses_for_2input_gate`): `o = a & b` is
//! 3 clauses and `o = a ^ b` is 4.

use crate::solver::SatSolver;
use crate::types::Lit;

/// Adds the 3 clauses of `out = a & b`.
pub fn add_and<S: SatSolver + ?Sized>(solver: &mut S, out: Lit, a: Lit, b: Lit) {
    solver.add_clause(&[!out, a]);
    solver.add_clause(&[!out, b]);
    solver.add_clause(&[out, !a, !b]);
}

/// Adds the 4 clauses of `out = a ^ b`.
pub fn add_xor<S: SatSolver + ?Sized>(solver: &mut S, out: Lit, a: Lit, b: Lit) {
    solver.add_clause(&[!out, a, b]);
    solver.add_clause(&[!out, !a, !b]);
    solver.add_clause(&[out, !a, b]);
    solver.add_clause(&[out, a, !b]);
}

/// Adds the clause of `cube -> out`: when every literal of `cube` holds, so does `out`. The
/// cubes of a cover of a function and of a cover of its complement, the second with the
/// complemented output, are the clauses of a gate that has this function.
pub fn add_implicant<S: SatSolver + ?Sized>(solver: &mut S, out: Lit, cube: &[Lit]) {
    let mut clause: Vec<Lit> = cube.iter().map(|&l| !l).collect();
    clause.push(out);
    solver.add_clause(&clause);
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "gate inputs and outputs read best as a, b, o, x, y"
)]
mod tests {
    use super::*;
    use crate::BatSolver;
    use crate::solver::{Budget, SatResult};
    use craft_kernel::Job;

    /// For every value of the inputs, the output is forced to the value of the gate: the other
    /// value is unsatisfiable and the right one is satisfiable.
    fn check(add: fn(&mut BatSolver, Lit, Lit, Lit), f: fn(bool, bool) -> bool) {
        let mut s = BatSolver::new();
        let (a, b, o) = (
            Lit::pos(s.new_var()),
            Lit::pos(s.new_var()),
            Lit::pos(s.new_var()),
        );
        add(&mut s, o, a, b);
        let job = Job::default();
        for (x, y) in [(false, false), (false, true), (true, false), (true, true)] {
            let want = f(x, y);
            let la = if x { a } else { !a };
            let lb = if y { b } else { !b };
            let right = if want { o } else { !o };
            let wrong = !right;
            let r = s.solve(&[la, lb, wrong], Budget::UNLIMITED, &job).unwrap();
            assert!(matches!(r, SatResult::Unsat(_)), "{x} {y}: {r:?}");
            let r = s.solve(&[la, lb, right], Budget::UNLIMITED, &job).unwrap();
            assert!(matches!(r, SatResult::Sat(_)), "{x} {y}: {r:?}");
        }
    }

    #[test]
    fn and_is_the_and_of_its_inputs() {
        check(add_and::<BatSolver>, |x, y| x & y);
    }

    #[test]
    fn xor_is_the_xor_of_its_inputs() {
        check(add_xor::<BatSolver>, |x, y| x ^ y);
    }

    #[test]
    fn a_complemented_input_is_the_complement() {
        let mut s = BatSolver::new();
        let (a, b, o) = (
            Lit::pos(s.new_var()),
            Lit::pos(s.new_var()),
            Lit::pos(s.new_var()),
        );
        add_and(&mut s, o, !a, b);
        let job = Job::default();
        // a = 0, b = 1 gives 1.
        let r = s.solve(&[!a, b, !o], Budget::UNLIMITED, &job).unwrap();
        assert!(matches!(r, SatResult::Unsat(_)));
        let r = s.solve(&[a, b, o], Budget::UNLIMITED, &job).unwrap();
        assert!(matches!(r, SatResult::Unsat(_)));
    }

    /// A multiplexer by the cubes of its cover and of the cover of its complement: the output is
    /// forced on every row. Without the cubes of the complement the rows at 0 are free.
    #[test]
    fn the_cubes_of_both_covers_force_the_output() {
        let job = Job::default();
        for both in [true, false] {
            let mut s = BatSolver::new();
            let (c, a, b, o) = (
                Lit::pos(s.new_var()),
                Lit::pos(s.new_var()),
                Lit::pos(s.new_var()),
                Lit::pos(s.new_var()),
            );
            add_implicant(&mut s, o, &[c, a]);
            add_implicant(&mut s, o, &[!c, b]);
            if both {
                add_implicant(&mut s, !o, &[c, !a]);
                add_implicant(&mut s, !o, &[!c, !b]);
            }
            for row in 0..8_u32 {
                let (x, y, z) = (row & 1 == 1, row & 2 == 2, row & 4 == 4);
                let want = if x { y } else { z };
                let at = [
                    Lit::new(c.var(), x),
                    Lit::new(a.var(), y),
                    Lit::new(b.var(), z),
                ];
                let wrong = if want { !o } else { o };
                let r = s
                    .solve(&[at[0], at[1], at[2], wrong], Budget::UNLIMITED, &job)
                    .unwrap();
                let forced = matches!(r, SatResult::Unsat(_));
                assert_eq!(forced, both || want, "row {row} both {both}: {r:?}");
            }
        }
    }
}
