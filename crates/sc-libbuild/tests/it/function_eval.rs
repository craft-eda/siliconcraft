//! Every function of every cell of the sky130 and ASAP7 libraries (needs `SC_SKY130_HD` and
//! `SC_ASAP7`): the shared readers of `craft_db::library::Function` agree with `Function::eval` on
//! every input assignment. Each table is also read as an and-inverter graph of its minterms.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_db::library::{Aig, FnVar, Function, Library};

/// Every function of the library: pin functions, three-state conditions and the conditions of
/// the sequential group.
fn functions(lib: &Library) -> Vec<&Function> {
    let mut out = Vec::new();
    for m in &lib.masters {
        for p in &m.pins {
            out.extend(p.function.iter().chain(&p.three_state));
        }
        if let Some(s) = &m.seq {
            out.extend(
                [
                    &s.clocked_on,
                    &s.next_state,
                    &s.clear,
                    &s.preset,
                    &s.clocked_on_also,
                ]
                .into_iter()
                .flatten(),
            );
        }
    }
    out
}

/// The table as a graph: the or of the and of the literals of each row with a 1.
fn minterms(vars: &[FnVar], bits: u64) -> Function {
    let n = u32::try_from(vars.len()).unwrap();
    let mut ands: Vec<[u32; 2]> = Vec::new();
    let mut node = |x: u32, y: u32| {
        ands.push([x, y]);
        2 * (n + u32::try_from(ands.len()).unwrap())
    };
    let mut out = 0u32; // false
    for row in 0..(1u32 << n) {
        if (bits >> row) & 1 == 0 {
            continue;
        }
        let mut term = 1u32; // true
        for k in 0..n {
            let lit = 2 * (k + 1) + u32::from((row >> k) & 1 == 0);
            term = node(term, lit);
        }
        // out | term = !(!out & !term)
        out = node(out ^ 1, term ^ 1) ^ 1;
    }
    Function::Aig(Aig {
        vars: vars.to_vec(),
        ands,
        output: out,
    })
}

/// The assignment of row `row` over the variable order `order`.
fn at(row: usize, order: &[FnVar]) -> impl Fn(FnVar) -> bool + '_ {
    move |v| {
        order
            .iter()
            .position(|x| *x == v)
            .is_some_and(|k| (row >> k) & 1 == 1)
    }
}

fn check(f: &Function) {
    let vars = f.vars().to_vec();
    let n = vars.len();
    let rev: Vec<FnVar> = vars.iter().rev().copied().collect();
    let words = f.table_words(&vars).unwrap();
    let words_rev = f.table_words(&rev).unwrap();
    for row in 0..(1usize << n) {
        let want = f.eval(&at(row, &vars));
        assert_eq!(
            (words[row / 64] >> (row % 64)) & 1 == 1,
            want,
            "{f:?} row {row}"
        );
        let want_rev = f.eval(&at(row, &rev));
        assert_eq!(
            (words_rev[row / 64] >> (row % 64)) & 1 == 1,
            want_rev,
            "{f:?} reversed"
        );
        assert_eq!(f.eval_partial(&|v| Some(at(row, &vars)(v))), Some(want));
        if n > 0 {
            assert_eq!(
                f.eval_partial(&|v| (v != vars[0]).then(|| at(row, &vars)(v))),
                None
            );
        }
    }
    if n <= 6 {
        let t = f.truth_table().unwrap();
        for row in 0..(1usize << n) {
            assert_eq!((t >> row) & 1 == 1, f.eval(&at(row, &vars)), "{f:?}");
        }
        if n < 6 {
            assert_eq!(t >> (1u32 << n), 0, "bits beyond the rows");
        }
    } else {
        assert_eq!(f.truth_table(), None);
    }
}

/// The graph reads like the table it was built from. The two paths share no code (the table
/// shifts its bits, the graph folds its nodes), so a fault in the graph fold shows here.
fn same_function(table: &Function, graph: &Function) {
    let vars = table.vars().to_vec();
    assert_eq!(
        graph.table_words(&vars),
        table.table_words(&vars),
        "{table:?}"
    );
    assert_eq!(graph.truth_table(), table.truth_table(), "{table:?}");
    for row in 0..(1usize << vars.len()) {
        assert_eq!(
            graph.eval(&at(row, &vars)),
            table.eval(&at(row, &vars)),
            "{table:?} row {row}"
        );
    }
}

fn run(lib: &Library) -> usize {
    let fs = functions(lib);
    for f in &fs {
        if f.vars().len() > 12 {
            continue;
        }
        check(f);
        if let Function::TruthTable { vars, bits } = f {
            let graph = minterms(vars, *bits);
            check(&graph);
            same_function(f, &graph);
        }
    }
    fs.len()
}

#[test]
fn every_function_of_sky130_agrees_with_eval() {
    assert!(run(&crate::sky130::built().library) > 400);
}

#[test]
fn every_function_of_asap7_agrees_with_eval() {
    assert!(run(&crate::asap7::seq().library) > 200);
}

#[test]
fn a_bad_literal_is_none_in_every_reader() {
    let bad = Function::Aig(Aig {
        vars: vec![FnVar::Pin(0)],
        ands: vec![[2, 9]],
        output: 4,
    });
    assert_eq!(bad.eval_partial(&|_| Some(true)), None);
    assert_eq!(bad.truth_table(), None);
    assert_eq!(bad.table_words(&[FnVar::Pin(0)]), None);
    assert!(!bad.eval(&|_| true));
}
