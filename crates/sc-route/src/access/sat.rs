//! Route selection by incremental SAT `[@fastpass24, pp. 1571-1572, Algorithm 3]`.
//!
//! Variables: one per route (here an access point) of a pin. Clauses: at least one route per pin,
//! and for every conflicting pair not both. The problem splits into connected components of the
//! conflict graph. A component whose cheapest routes do not conflict needs no solver. In the
//! others, assumptions disable all but the cheapest route of each pin; on UNSAT every pin named
//! by the core gets its next route, until a model is found or no assumption is left.

use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, Lit, SatResult, SatSolver, Var};

/// A selection problem: per pin its routes, cheapest first, and the conflicting pairs of routes.
/// Route numbers are `0..routes`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Problem {
    /// Per pin (with one extra at the end) the start of its routes in `routes`.
    pub pin_off: Vec<u32>,
    /// The route numbers per pin.
    pub routes: Vec<u32>,
    /// The conflicting pairs of route numbers.
    pub edges: Vec<(u32, u32)>,
}

/// The answer to a selection problem.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selected {
    /// Per pin the position of the chosen route among its routes; 0 for a pin without routes.
    pub choice: Vec<u32>,
    /// The components no conflict-free choice exists for; their pins took the choice of fewest
    /// conflicts (by local search).
    pub unsat_components: u32,
    /// The components a solver ran on.
    pub solved_components: u32,
    /// The solver calls.
    pub calls: u64,
}

fn root(p: &mut [u32], mut i: u32) -> u32 {
    while p[i as usize] != i {
        let g = p[p[i as usize] as usize];
        p[i as usize] = g;
        i = g;
    }
    i
}

/// Solves `s`. The result is the same on every run: the solver is deterministic and components
/// go in the order of their first pin.
///
/// # Errors
/// `KRN0003` when `job` is cancelled, `KRN0002` when its budget is used up.
pub fn select(s: &Problem, job: &Job) -> Result<Selected, Diagnostic> {
    let npins = s.pin_off.len().saturating_sub(1);
    let nroutes = s
        .routes
        .iter()
        .copied()
        .chain(s.edges.iter().flat_map(|e| [e.0, e.1]))
        .max()
        .map_or(0, |m| m as usize + 1);
    let mut out = Selected {
        choice: vec![0; npins],
        ..Selected::default()
    };
    let none = u32::MAX;
    // Pin and position of each route.
    let mut pin_of = vec![none; nroutes];
    let mut pos_of = vec![0u32; nroutes];
    for pin in 0..npins {
        let (a, b) = (s.pin_off[pin] as usize, s.pin_off[pin + 1] as usize);
        for (k, &r) in s.routes[a..b].iter().enumerate() {
            pin_of[r as usize] = u32::try_from(pin).unwrap_or(none);
            pos_of[r as usize] = u32::try_from(k).unwrap_or(none);
        }
    }
    // Components over the pins joined by a conflict; a pin's routes share its component.
    let mut parent: Vec<u32> = (0..u32::try_from(npins).unwrap_or(none)).collect();
    let mut dirty = vec![false; npins];
    for &(a, b) in &s.edges {
        let (pa, pb) = (pin_of[a as usize], pin_of[b as usize]);
        if pa == none || pb == none {
            continue;
        }
        let (x, y) = (root(&mut parent, pa), root(&mut parent, pb));
        if x != y {
            parent[x.max(y) as usize] = x.min(y);
        }
    }
    for &(a, b) in &s.edges {
        if pin_of[a as usize] != none
            && pin_of[b as usize] != none
            && pos_of[a as usize] == 0
            && pos_of[b as usize] == 0
        {
            let r = root(&mut parent, pin_of[a as usize]);
            dirty[r as usize] = true;
        }
    }
    if !dirty.iter().any(|d| *d) {
        return Ok(out);
    }
    let mut comp_pins: Vec<(u32, u32)> = Vec::new();
    for pin in 0..u32::try_from(npins).unwrap_or(none) {
        let r = root(&mut parent, pin);
        if dirty[r as usize] {
            comp_pins.push((r, pin));
        }
    }
    let mut comp_edges: Vec<(u32, u32, u32)> = Vec::new();
    for &(a, b) in &s.edges {
        let (pa, pb) = (pin_of[a as usize], pin_of[b as usize]);
        if pa == none || pb == none {
            continue;
        }
        let r = root(&mut parent, pa);
        if dirty[r as usize] {
            comp_edges.push((r, a, b));
        }
    }
    comp_pins.sort_unstable();
    comp_edges.sort_unstable();
    let mut i = 0;
    let mut e = 0;
    while i < comp_pins.len() {
        let r = comp_pins[i].0;
        let mut j = i;
        while j < comp_pins.len() && comp_pins[j].0 == r {
            j += 1;
        }
        let mut f = e;
        while f < comp_edges.len() && comp_edges[f].0 == r {
            f += 1;
        }
        solve_one(s, &comp_pins[i..j], &comp_edges[e..f], &mut out, job)?;
        i = j;
        e = f;
    }
    Ok(out)
}

fn solve_one(
    s: &Problem,
    pins: &[(u32, u32)],
    edges: &[(u32, u32, u32)],
    out: &mut Selected,
    job: &Job,
) -> Result<(), Diagnostic> {
    out.solved_components += 1;
    let mut solver = BatSolver::new();
    // Variables by (pin, position), in pin order.
    let mut var_of: std::collections::BTreeMap<u32, Var> = std::collections::BTreeMap::new();
    let mut lists: Vec<Vec<Var>> = Vec::with_capacity(pins.len());
    let mut owner: std::collections::BTreeMap<Var, usize> = std::collections::BTreeMap::new();
    for (k, &(_, pin)) in pins.iter().enumerate() {
        let (a, b) = (
            s.pin_off[pin as usize] as usize,
            s.pin_off[pin as usize + 1] as usize,
        );
        let vars: Vec<Var> = s.routes[a..b]
            .iter()
            .map(|&r| {
                let v = solver.new_var();
                var_of.insert(r, v);
                owner.insert(v, k);
                v
            })
            .collect();
        let clause: Vec<Lit> = vars.iter().map(|&v| Lit::pos(v)).collect();
        if !clause.is_empty() {
            solver.add_clause(&clause);
        }
        lists.push(vars);
    }
    for &(_, a, b) in edges {
        if let (Some(&x), Some(&y)) = (var_of.get(&a), var_of.get(&b)) {
            solver.add_clause(&[Lit::neg(x), Lit::neg(y)]);
        }
    }
    let mut enabled = vec![1usize; pins.len()];
    loop {
        let mut assume: Vec<Lit> = Vec::new();
        for (k, vars) in lists.iter().enumerate() {
            for &v in vars.iter().skip(enabled[k]) {
                assume.push(Lit::neg(v));
            }
        }
        out.calls += 1;
        match solver.solve(&assume, Budget::UNLIMITED, job)? {
            SatResult::Sat(model) => {
                let mut pick: Vec<usize> = lists
                    .iter()
                    .map(|vars| vars.iter().position(|&v| model.value(v)).unwrap_or(0))
                    .collect();
                lower(&lists, edges, &var_of, &mut pick);
                for (k, &c) in pick.iter().enumerate() {
                    out.choice[pins[k].1 as usize] = u32::try_from(c).unwrap_or(0);
                }
                return Ok(());
            }
            SatResult::Unsat(core) => {
                if core.is_empty() || assume.is_empty() {
                    out.unsat_components += 1;
                    unsolved(&lists, edges, &var_of, pins, out);
                    return Ok(());
                }
                // Each pin of the core gets one more route, however many of its routes it names.
                let named: std::collections::BTreeSet<usize> = core
                    .iter()
                    .filter_map(|l| owner.get(&l.var()).copied())
                    .collect();
                for k in named {
                    if enabled[k] < lists[k].len() {
                        enabled[k] += 1;
                    }
                }
            }
            SatResult::Exhausted => {
                out.unsat_components += 1;
                unsolved(&lists, edges, &var_of, pins, out);
                return Ok(());
            }
        }
    }
}

/// The answer for a component with no conflict-free choice: [`fewest`] conflicts.
fn unsolved(
    lists: &[Vec<Var>],
    edges: &[(u32, u32, u32)],
    var_of: &std::collections::BTreeMap<u32, Var>,
    pins: &[(u32, u32)],
    out: &mut Selected,
) {
    let mut pick = vec![0usize; lists.len()];
    fewest(lists, edges, var_of, &mut pick);
    for (k, &c) in pick.iter().enumerate() {
        out.choice[pins[k].1 as usize] = u32::try_from(c).unwrap_or(0);
    }
}

/// The choice with the fewest conflicting pairs that a component without a clean choice gets,
/// by local search from the cheapest routes: each pin in turn takes the route with the fewest
/// conflicts with the routes the others hold now, the cheaper route on a tie, until a round
/// changes nothing (at most `ROUNDS`). The answer is a function of the problem alone. Our own
/// step: the published method has none, and a component without a clean choice is an error
/// the caller reports.
fn fewest(
    lists: &[Vec<Var>],
    edges: &[(u32, u32, u32)],
    var_of: &std::collections::BTreeMap<u32, Var>,
    pick: &mut [usize],
) {
    const ROUNDS: usize = 16;
    let mut pairs: Vec<(Var, Var)> = Vec::with_capacity(edges.len() * 2);
    for &(_, a, b) in edges {
        if let (Some(&x), Some(&y)) = (var_of.get(&a), var_of.get(&b)) {
            pairs.push((x, y));
            pairs.push((y, x));
        }
    }
    pairs.sort_unstable();
    let hits = |v: Var, on: &std::collections::BTreeSet<Var>| {
        let from = pairs.partition_point(|p| p.0 < v);
        pairs[from..]
            .iter()
            .take_while(|p| p.0 == v)
            .filter(|p| on.contains(&p.1))
            .count()
    };
    let mut on: std::collections::BTreeSet<Var> = lists
        .iter()
        .zip(pick.iter())
        .filter_map(|(vars, &c)| vars.get(c).copied())
        .collect();
    for _ in 0..ROUNDS {
        let mut moved = false;
        for (k, vars) in lists.iter().enumerate() {
            if vars.is_empty() {
                continue;
            }
            let now = vars[pick[k]];
            on.remove(&now);
            let best = (0..vars.len())
                .min_by_key(|&c| (hits(vars[c], &on), c))
                .unwrap_or(pick[k]);
            if hits(vars[best], &on) < hits(now, &on) {
                pick[k] = best;
                moved = true;
                on.insert(vars[best]);
            } else {
                on.insert(now);
            }
        }
        if !moved {
            break;
        }
    }
}

/// A model picks freely among the routes it may use, so a pin can sit on a later route than it
/// needs. Each pin in turn moves to its cheapest route that conflicts with none of the choices;
/// the choice stays free of conflicts. Our own step, not in the paper.
fn lower(
    lists: &[Vec<Var>],
    edges: &[(u32, u32, u32)],
    var_of: &std::collections::BTreeMap<u32, Var>,
    pick: &mut [usize],
) {
    let mut pairs: Vec<(Var, Var)> = Vec::with_capacity(edges.len() * 2);
    for &(_, a, b) in edges {
        if let (Some(&x), Some(&y)) = (var_of.get(&a), var_of.get(&b)) {
            pairs.push((x, y));
            pairs.push((y, x));
        }
    }
    pairs.sort_unstable();
    let mut on: std::collections::BTreeSet<Var> = lists
        .iter()
        .zip(pick.iter())
        .filter_map(|(vars, &c)| vars.get(c).copied())
        .collect();
    for (k, vars) in lists.iter().enumerate() {
        for c in 0..pick[k] {
            let v = vars[c];
            let from = pairs.partition_point(|p| p.0 < v);
            let free = pairs[from..]
                .iter()
                .take_while(|p| p.0 == v)
                .all(|p| !on.contains(&p.1));
            if free {
                on.remove(&vars[pick[k]]);
                on.insert(v);
                pick[k] = c;
                break;
            }
        }
    }
}
