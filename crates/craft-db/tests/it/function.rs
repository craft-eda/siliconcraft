//! The evaluation of library functions and the output that shows the state.

use craft_db::library::{Aig, FnVar, Function};

fn table(vars: &[FnVar], bits: u64) -> Function {
    Function::TruthTable {
        vars: vars.to_vec(),
        bits,
    }
}

#[test]
fn a_table_and_a_graph_evaluate_by_their_variables() {
    // !D over the pin 3.
    let not_d = table(&[FnVar::Pin(3)], 0b01);
    assert!(not_d.eval(&|_| false));
    assert!(!not_d.eval(&|_| true));
    // A & !B as a graph: node 1 is A, node 2 is B, node 3 their and.
    let g = Function::Aig(Aig {
        vars: vec![FnVar::Pin(0), FnVar::Pin(1)],
        ands: vec![[2, 5]],
        output: 6,
    });
    let at = |a: bool, b: bool| g.eval(&|v| if v == FnVar::Pin(0) { a } else { b });
    assert_eq!(
        [
            at(false, false),
            at(false, true),
            at(true, false),
            at(true, true)
        ],
        [false, false, true, false]
    );
    assert_eq!(g.vars(), [FnVar::Pin(0), FnVar::Pin(1)]);
    // A literal past the nodes reads 0; so does a row past the 64 bits of a table.
    let bad = Function::Aig(Aig {
        vars: vec![FnVar::Pin(0)],
        ands: Vec::new(),
        output: 9,
    });
    assert!(!bad.eval(&|_| true));
    let wide = table(&[FnVar::Pin(0); 7], u64::MAX);
    assert!(!wide.eval(&|_| true));
}

#[test]
fn the_state_its_complement_and_other_functions() {
    let s0 = FnVar::State(0);
    let s1 = FnVar::State(1);
    assert_eq!(table(&[s0], 0b10).state_inversion(), Some(false));
    assert_eq!(table(&[s0], 0b01).state_inversion(), Some(true));
    // The second state variable is the complement of the first.
    assert_eq!(table(&[s1], 0b10).state_inversion(), Some(true));
    assert_eq!(table(&[s1], 0b01).state_inversion(), Some(false));
    // A constant, a function of a pin and a third state variable show no state.
    assert_eq!(table(&[s0], 0b11).state_inversion(), None);
    assert_eq!(table(&[s0, FnVar::Pin(0)], 0b1010).state_inversion(), None);
    assert_eq!(table(&[FnVar::State(2)], 0b10).state_inversion(), None);
}
