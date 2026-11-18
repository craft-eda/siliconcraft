//! Lowers Liberty function expressions to truth tables and and-inverter graphs.
//!
//! Every expression is built into an and-inverter graph with structural hashing, using an
//! explicit stack (no recursion on the expression depth). Up to [`TT_MAX_VARS`] variables the
//! graph is simulated into a truth table; above that the graph is kept.

use std::collections::HashMap;

use sc_db::library::{Aig, FnVar, Function};
use sc_io::liberty::expr::Expr;

/// The most variables a truth table holds.
pub(crate) const TT_MAX_VARS: usize = 6;

/// The most variables [`simulate`] accepts.
pub(crate) const SIM_MAX_VARS: usize = 16;

/// Truth table words of the first six variables: bit `i` of `MASKS[k]` is bit `k` of `i`.
const MASKS: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

fn var_key(v: FnVar) -> (u8, u16) {
    match v {
        FnVar::Pin(p) => (0, p),
        FnVar::State(s) => (1, u16::from(s)),
    }
}

/// The variables of `expr`, sorted and without duplicates.
fn collect_vars(expr: &Expr, vars: &dyn Fn(&str) -> Option<FnVar>) -> Result<Vec<FnVar>, String> {
    let mut found: Vec<FnVar> = Vec::new();
    let mut stack = vec![expr];
    while let Some(e) = stack.pop() {
        match e {
            Expr::Const(_) => {}
            Expr::Var(name) => {
                let v = vars(name).ok_or_else(|| format!("unknown variable `{name}`"))?;
                found.push(v);
            }
            Expr::Not(a) => stack.push(a),
            Expr::And(a, b) | Expr::Or(a, b) | Expr::Xor(a, b) => {
                stack.push(a);
                stack.push(b);
            }
        }
    }
    found.sort_by_key(|v| var_key(*v));
    found.dedup();
    Ok(found)
}

/// An and-inverter graph under construction. Literal `2 * node + negated`; node 0 is false.
struct Builder {
    nvars: usize,
    ands: Vec<[u32; 2]>,
    hash: HashMap<[u32; 2], u32>,
}

impl Builder {
    fn and(&mut self, a: u32, b: u32) -> Result<u32, String> {
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        if a == 0 {
            return Ok(0);
        }
        if a == 1 {
            return Ok(b);
        }
        if a == b {
            return Ok(a);
        }
        if a ^ 1 == b {
            return Ok(0);
        }
        if let Some(&lit) = self.hash.get(&[a, b]) {
            return Ok(lit);
        }
        let node = self.nvars + 1 + self.ands.len();
        let lit = u32::try_from(node)
            .ok()
            .and_then(|n| n.checked_mul(2))
            .ok_or("function is too large")?;
        self.ands.push([a, b]);
        self.hash.insert([a, b], lit);
        Ok(lit)
    }

    fn or(&mut self, a: u32, b: u32) -> Result<u32, String> {
        Ok(self.and(a ^ 1, b ^ 1)? ^ 1)
    }
}

enum Step<'a> {
    Enter(&'a Expr),
    Exit(&'a Expr),
}

/// Lowers a function expression.
///
/// The variables used are collected, sorted by [`FnVar`] and numbered by that order: variable
/// `k` is bit `k` of the row index of a truth table. Up to [`TT_MAX_VARS`] variables give a
/// [`Function::TruthTable`]; more give a [`Function::Aig`] with structural hashing (each
/// `(min, max)` literal pair appears once, constant and trivial ANDs folded) in post-order.
///
/// # Errors
///
/// A message when `vars` does not know a variable name, or the graph is too large.
pub(crate) fn lower(expr: &Expr, vars: &dyn Fn(&str) -> Option<FnVar>) -> Result<Function, String> {
    let used = collect_vars(expr, vars)?;
    let mut graph = Builder {
        nvars: used.len(),
        ands: Vec::new(),
        hash: HashMap::new(),
    };
    let output = build(expr, vars, &used, &mut graph)?;
    let broken = || "internal error: operand stack".to_owned();
    if used.len() > TT_MAX_VARS {
        return Ok(Function::Aig(Aig {
            vars: used,
            ands: graph.ands,
            output,
        }));
    }
    let pos: Vec<usize> = (0..used.len()).collect();
    let words = sim_aig(used.len(), &graph.ands, output, &pos, used.len()).ok_or_else(broken)?;
    Ok(Function::TruthTable {
        vars: used,
        bits: words.first().copied().ok_or_else(broken)?,
    })
}

/// Builds the graph of `expr` in post-order with an explicit stack; returns the output literal.
fn build(
    expr: &Expr,
    vars: &dyn Fn(&str) -> Option<FnVar>,
    used: &[FnVar],
    graph: &mut Builder,
) -> Result<u32, String> {
    let mut stack = vec![Step::Enter(expr)];
    let mut out: Vec<u32> = Vec::new();
    let broken = || "internal error: operand stack".to_owned();
    while let Some(step) = stack.pop() {
        match step {
            Step::Enter(node) => match node {
                Expr::Const(value) => out.push(u32::from(*value)),
                Expr::Var(name) => {
                    let var = vars(name).ok_or_else(|| format!("unknown variable `{name}`"))?;
                    let pos = used
                        .binary_search_by_key(&var_key(var), |v| var_key(*v))
                        .map_err(|_| broken())?;
                    let id = u32::try_from(pos + 1).map_err(|_| "function is too large")?;
                    out.push(id * 2);
                }
                Expr::Not(inner) => {
                    stack.push(Step::Exit(node));
                    stack.push(Step::Enter(inner));
                }
                Expr::And(lhs, rhs) | Expr::Or(lhs, rhs) | Expr::Xor(lhs, rhs) => {
                    stack.push(Step::Exit(node));
                    stack.push(Step::Enter(rhs));
                    stack.push(Step::Enter(lhs));
                }
            },
            Step::Exit(node) => {
                if let Expr::Not(_) = node {
                    let inner = out.pop().ok_or_else(broken)?;
                    out.push(inner ^ 1);
                    continue;
                }
                let rhs = out.pop().ok_or_else(broken)?;
                let lhs = out.pop().ok_or_else(broken)?;
                let result = match node {
                    Expr::And(..) => graph.and(lhs, rhs)?,
                    Expr::Or(..) => graph.or(lhs, rhs)?,
                    // lhs ^ rhs = (lhs & !rhs) | (!lhs & rhs)
                    _ => {
                        let left = graph.and(lhs, rhs ^ 1)?;
                        let right = graph.and(lhs ^ 1, rhs)?;
                        graph.or(left, right)?
                    }
                };
                out.push(result);
            }
        }
    }
    out.pop().ok_or_else(broken)
}

/// The value of variable position `pos` in word `w` of a truth table.
fn pattern(pos: usize, w: usize) -> u64 {
    if let Some(m) = MASKS.get(pos) {
        *m
    } else if (w >> (pos - 6)) & 1 == 1 {
        u64::MAX
    } else {
        0
    }
}

/// Simulates a graph over `n_total` variables. Variable `k` of the graph is position
/// `var_pos[k]` of the caller's order. Rows beyond `2^n_total` are zero.
fn sim_aig(
    nvars: usize,
    ands: &[[u32; 2]],
    output: u32,
    var_pos: &[usize],
    n_total: usize,
) -> Option<Vec<u64>> {
    let words = if n_total > 6 {
        1usize << (n_total - 6)
    } else {
        1
    };
    let nodes = 1 + nvars + ands.len();
    let mut val = vec![0u64; nodes.checked_mul(words)?];
    for (k, &pos) in var_pos.iter().take(nvars).enumerate() {
        for w in 0..words {
            *val.get_mut((k + 1) * words + w)? = pattern(pos, w);
        }
    }
    let lit = |val: &[u64], l: u32, w: usize| -> Option<u64> {
        let v = *val.get((l >> 1) as usize * words + w)?;
        Some(if l & 1 == 1 { !v } else { v })
    };
    for (i, [a, b]) in ands.iter().enumerate() {
        let node = 1 + nvars + i;
        for w in 0..words {
            let x = lit(&val, *a, w)? & lit(&val, *b, w)?;
            *val.get_mut(node * words + w)? = x;
        }
    }
    let mut res = (0..words)
        .map(|w| lit(&val, output, w))
        .collect::<Option<Vec<u64>>>()?;
    if n_total < 6 {
        let mask = (1u64 << (1u32 << n_total)) - 1;
        for w in &mut res {
            *w &= mask;
        }
    }
    Some(res)
}

/// How a function moves when one of its variables rises.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unate {
    /// The output never falls when the variable rises.
    Positive,
    /// The output never rises when the variable rises.
    Negative,
    /// The output rises for some assignments and falls for others.
    Non,
}

/// The unateness of `f` in `var`, from its truth table over its own variables. `None` when `f`
/// does not depend on `var`, or has more than 16 variables.
pub(crate) fn unateness(f: &Function, var: FnVar) -> Option<Unate> {
    let vars = match f {
        Function::TruthTable { vars, .. } => vars.clone(),
        Function::Aig(a) => a.vars.clone(),
    };
    let k = vars.iter().position(|v| *v == var)?;
    let words = simulate(f, &vars)?;
    let bit = |row: usize| -> Option<bool> { Some((words.get(row / 64)? >> (row % 64)) & 1 == 1) };
    let (mut rises, mut falls) = (false, false);
    for row in 0..(1usize << vars.len()) {
        if (row >> k) & 1 == 0 {
            let (low, high) = (bit(row)?, bit(row | (1 << k))?);
            rises |= !low && high;
            falls |= low && !high;
        }
    }
    match (rises, falls) {
        (true, false) => Some(Unate::Positive),
        (false, true) => Some(Unate::Negative),
        (true, true) => Some(Unate::Non),
        (false, false) => None,
    }
}

/// The truth table of `f` over the variable order `vars`: row `i` has variable `k` equal to
/// bit `k` of `i`, and bit `i % 64` of word `i / 64` is the output. `None` for more than 16
/// variables, or when `f` uses a variable that is not in `vars`.
pub(crate) fn simulate(f: &Function, vars: &[FnVar]) -> Option<Vec<u64>> {
    if vars.len() > SIM_MAX_VARS {
        return None;
    }
    let position = |v: &FnVar| vars.iter().position(|x| x == v);
    match f {
        Function::TruthTable { vars: fv, bits } => {
            let pos: Vec<usize> = fv.iter().map(position).collect::<Option<_>>()?;
            let rows = 1usize << vars.len();
            let mut res = vec![0u64; rows.div_ceil(64)];
            for r in 0..rows {
                let idx = pos
                    .iter()
                    .enumerate()
                    .fold(0usize, |acc, (j, &p)| acc | (((r >> p) & 1) << j));
                if idx < 64 && (bits >> idx) & 1 == 1 {
                    *res.get_mut(r / 64)? |= 1u64 << (r % 64);
                }
            }
            Some(res)
        }
        Function::Aig(a) => {
            let pos: Vec<usize> = a.vars.iter().map(position).collect::<Option<_>>()?;
            sim_aig(a.vars.len(), &a.ands, a.output, &pos, vars.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use sc_format::Span;
    use sc_io::liberty::expr::parse;

    use super::*;

    fn expr(s: &str) -> Expr {
        parse(s, Span { start: 0, end: 0 }, "t").unwrap()
    }

    /// Variables named `A`, `B`, ... `A1`, `B1` map to pins by position in `names`.
    fn resolver(names: &[&'static str]) -> impl Fn(&str) -> Option<FnVar> {
        let names = names.to_vec();
        move |n: &str| {
            names
                .iter()
                .position(|x| *x == n)
                .map(|i| FnVar::Pin(u16::try_from(i).unwrap()))
        }
    }

    fn eval(e: &Expr, env: &dyn Fn(&str) -> bool) -> bool {
        match e {
            Expr::Const(c) => *c,
            Expr::Var(n) => env(n),
            Expr::Not(a) => !eval(a, env),
            Expr::And(a, b) => eval(a, env) && eval(b, env),
            Expr::Or(a, b) => eval(a, env) || eval(b, env),
            Expr::Xor(a, b) => eval(a, env) ^ eval(b, env),
        }
    }

    #[test]
    fn truth_table_nand2() {
        let f = lower(&expr("!(A & B)"), &resolver(&["A", "B"])).unwrap();
        assert_eq!(
            f,
            Function::TruthTable {
                vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
                bits: 0b0111,
            }
        );
    }

    #[test]
    fn truth_table_inverter_and_constants() {
        let f = lower(&expr("!A"), &resolver(&["A"])).unwrap();
        assert_eq!(
            f,
            Function::TruthTable {
                vars: vec![FnVar::Pin(0)],
                bits: 0b01,
            }
        );
        let f = lower(&expr("1"), &resolver(&[])).unwrap();
        assert_eq!(
            f,
            Function::TruthTable {
                vars: vec![],
                bits: 1,
            }
        );
        let f = lower(&expr("A ^ B"), &resolver(&["A", "B"])).unwrap();
        assert_eq!(
            f,
            Function::TruthTable {
                vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
                bits: 0b0110,
            }
        );
    }

    #[test]
    fn variables_are_sorted_by_fnvar() {
        let r = |n: &str| match n {
            "Q" => Some(FnVar::State(0)),
            "B" => Some(FnVar::Pin(7)),
            "A" => Some(FnVar::Pin(2)),
            _ => None,
        };
        let f = lower(&expr("Q | A & !B"), &r).unwrap();
        let Function::TruthTable { vars, .. } = f else {
            panic!("not a table");
        };
        assert_eq!(vars, [FnVar::Pin(2), FnVar::Pin(7), FnVar::State(0)]);
    }

    #[test]
    fn unknown_variable_is_error() {
        let e = lower(&expr("A & Z"), &resolver(&["A"])).unwrap_err();
        assert!(e.contains('Z'), "{e}");
    }

    const WIDE: &str = "A1&A2&A3&A4 | B1&B2&B3&B4";
    const WIDE_VARS: [&str; 8] = ["A1", "A2", "A3", "A4", "B1", "B2", "B3", "B4"];

    #[test]
    fn aig_for_wide_function() {
        let ex = expr(WIDE);
        let names = resolver(&WIDE_VARS);
        let f = lower(&ex, &names).unwrap();
        let Function::Aig(aig) = &f else {
            panic!("not an aig");
        };
        assert_eq!(aig.vars.len(), 8);
        // Each and-node is unique and refers only to earlier nodes.
        let mut seen = std::collections::HashSet::new();
        for (i, pair) in aig.ands.iter().enumerate() {
            assert!(pair[0] <= pair[1]);
            assert!(seen.insert(*pair));
            let node = 9 + i;
            assert!(pair.iter().all(|lit| ((*lit >> 1) as usize) < node));
        }
        let order: Vec<FnVar> = (0..8).map(FnVar::Pin).collect();
        let words = simulate(&f, &order).unwrap();
        assert_eq!(words.len(), 4);
        for row in 0..256usize {
            let env = |name: &str| {
                let k = WIDE_VARS.iter().position(|v| *v == name).unwrap();
                (row >> k) & 1 == 1
            };
            let want = eval(&ex, &env);
            let got = (words[row / 64] >> (row % 64)) & 1 == 1;
            assert_eq!(got, want, "row {row}");
        }
        assert_eq!(lower(&ex, &names).unwrap(), f);
    }

    #[test]
    fn unateness_of_gates() {
        let f = |text: &str| lower(&expr(text), &resolver(&["A", "B"])).unwrap();
        let a = FnVar::Pin(0);
        assert_eq!(unateness(&f("A & B"), a), Some(Unate::Positive));
        assert_eq!(unateness(&f("!(A & B)"), a), Some(Unate::Negative));
        assert_eq!(unateness(&f("A ^ B"), a), Some(Unate::Non));
        assert_eq!(unateness(&f("B"), a), None);
        assert_eq!(unateness(&f("A | !A"), a), None);
        let wide = lower(&expr(WIDE), &resolver(&WIDE_VARS)).unwrap();
        assert_eq!(unateness(&wide, FnVar::Pin(0)), Some(Unate::Positive));
    }

    #[test]
    fn simulate_reorders_and_rejects() {
        let f = lower(&expr("A & !B"), &resolver(&["A", "B"])).unwrap();
        // Swapped order: variable 0 is B, variable 1 is A. Output is 1 for A=1, B=0: row 0b10.
        let w = simulate(&f, &[FnVar::Pin(1), FnVar::Pin(0)]).unwrap();
        assert_eq!(w, [0b0100]);
        // A variable that is missing from the order.
        assert_eq!(simulate(&f, &[FnVar::Pin(0)]), None);
        let many: Vec<FnVar> = (0..17).map(FnVar::Pin).collect();
        assert_eq!(simulate(&f, &many), None);
    }

    #[test]
    fn deep_expression_does_not_recurse() {
        // A chain of 400 nested NANDs lowers without a deep call stack.
        let mut text = String::from("A");
        for _ in 0..400 {
            text = format!("!({text} & B)");
        }
        let f = lower(&expr(&text), &resolver(&["A", "B"])).unwrap();
        assert!(matches!(f, Function::TruthTable { .. }));
    }
}
