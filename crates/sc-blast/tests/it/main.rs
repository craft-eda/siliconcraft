//! Tests of the bit-blaster: all operand values at small widths, by the clauses and by a solver.

#![allow(clippy::unwrap_used, reason = "test code")]

mod solver;

use sc_blast::proved::{BlastError, FALSE, Gates, Sink, TRUE};
use solver::solve;

/// The clauses that `write` gives, and how many it takes before it refuses one.
struct Clauses {
    list: Vec<Vec<i32>>,
    room: usize,
}

impl Sink for Clauses {
    fn clause(&mut self, clause: &[i32]) -> bool {
        let fits = self.list.len() < self.room;
        if fits {
            self.list.push(clause.to_vec());
        }
        fits
    }
}

fn written(gates: &Gates, vars: &[u32]) -> Vec<Vec<i32>> {
    let mut clauses = Clauses {
        list: Vec::new(),
        room: usize::MAX,
    };
    gates.write(vars, &mut clauses).unwrap();
    clauses.list
}

fn all(gates: &Gates) -> Vec<Vec<i32>> {
    let vars: Vec<u32> = (1..=gates.vars()).collect();
    written(gates, &vars)
}

/// The literal when the bit is 1, else its negation.
fn fixed(lit: i32, bit: bool) -> Vec<i32> {
    vec![if bit { lit } else { -lit }]
}

fn bit(value: u32, i: usize) -> bool {
    value >> i & 1 == 1
}

fn inputs(gates: &mut Gates, width: usize) -> Vec<i32> {
    (0..width).map(|_| gates.input().unwrap()).collect()
}

fn constant(value: u32, width: usize) -> Vec<i32> {
    (0..width)
        .map(|i| if bit(value, i) { TRUE } else { FALSE })
        .collect()
}

/// Under these unit clauses, the clauses give `word` the value `want` and no other one.
fn has_value(clauses: &[Vec<i32>], units: &[Vec<i32>], word: &[i32], want: u32, what: &str) {
    let base: Vec<Vec<i32>> = clauses.iter().chain(units).cloned().collect();
    let mut with = base.clone();
    with.extend(
        word.iter()
            .enumerate()
            .map(|(i, &l)| fixed(l, bit(want, i))),
    );
    assert!(solve(&with), "{what}: {want} is refuted");
    let mut without = base;
    without.push(
        word.iter()
            .enumerate()
            .map(|(i, &l)| if bit(want, i) { -l } else { l })
            .collect(),
    );
    assert!(!solve(&without), "{what}: not only {want}");
}

/// Each gate function for all operands out of the constants and three variables with both signs, so
/// that each rule for a constant, an equal and an opposite operand is used.
#[test]
fn gates_have_their_truth_tables() {
    type Call = fn(&mut Gates, [i32; 3]) -> Result<i32, BlastError>;
    type Value = fn([bool; 3]) -> bool;
    let calls: [(&str, usize, Call, Value); 5] = [
        ("and", 2, |g, [a, b, _]| g.and(a, b), |[a, b, _]| a && b),
        ("or", 2, |g, [a, b, _]| g.or(a, b), |[a, b, _]| a || b),
        ("xor", 2, |g, [a, b, _]| g.xor(a, b), |[a, b, _]| a != b),
        (
            "ite",
            3,
            |g, [c, t, e]| g.ite(c, t, e),
            |[c, t, e]| if c { t } else { e },
        ),
        (
            "maj",
            3,
            |g, [a, b, c]| g.maj(a, b, c),
            |[a, b, c]| u8::from(a) + u8::from(b) + u8::from(c) >= 2,
        ),
    ];
    for (name, arity, call, value) in calls {
        for n in 0..8_usize.pow(u32::try_from(arity).unwrap()) {
            let mut gates = Gates::new();
            let x = inputs(&mut gates, 3);
            let pick = [TRUE, FALSE, x[0], -x[0], x[1], -x[1], x[2], -x[2]];
            let args = [pick[n % 8], pick[n / 8 % 8], pick[n / 64]];
            let out = call(&mut gates, args).unwrap();
            let clauses = all(&gates);
            for v in 0..8 {
                let units: Vec<_> = (0..3).map(|i| fixed(x[i], bit(v, i))).collect();
                let of = |l: i32| match x.iter().position(|&y| y == l.abs()) {
                    Some(i) => bit(v, i) == (l > 0),
                    None => l == TRUE,
                };
                let want = value(args.map(of));
                let what = format!("{name} {args:?} {v:03b}");
                has_value(&clauses, &units, &[out], u32::from(want), &what);
            }
        }
    }
}

type Word = fn(&mut Gates, &[i32], &[i32], i32) -> Result<Vec<i32>, BlastError>;
type Number = fn(u32, u32, bool) -> u32;

const WORDS: [(&str, usize, Word, Number); 4] = [
    (
        "ite",
        3,
        |g, x, y, c| g.ite_word(c, x, y),
        |x, y, c| if c { x } else { y },
    ),
    ("add", 4, |g, x, y, _| g.add(x, y), |x, y, _| x + y),
    (
        "add_carry",
        3,
        |g, x, y, c| g.add_carry(x, y, c),
        |x, y, c| x + y + u32::from(c),
    ),
    ("mul", 4, |g, x, y, _| g.mul(x, y), |x, y, _| x * y),
];

/// Each operator for all values of its operands, as inputs with unit clauses, as constants, and with
/// the first as an input and the second as a constant.
#[test]
fn words_have_the_value_of_the_operator() {
    for (name, most, call, number) in WORDS {
        for width in 0..=most {
            let mask = (1 << width) - 1;
            let mut gates = Gates::new();
            let (x, y) = (inputs(&mut gates, width), inputs(&mut gates, width));
            let c = gates.input().unwrap();
            let word = call(&mut gates, &x, &y, c).unwrap();
            assert_eq!(word.len(), width);
            let clauses = all(&gates);
            for n in 0..1_u32 << (2 * width + 1) {
                let (vx, vy, vc) = (n & mask, n >> width & mask, bit(n, 2 * width));
                let want = number(vx, vy, vc) & mask;
                let what = format!("{name} width {width}: {vx} {vy} {vc}");
                let mut units: Vec<_> = (0..width).map(|i| fixed(x[i], bit(vx, i))).collect();
                units.push(fixed(c, vc));
                let both: Vec<_> = (0..width)
                    .map(|i| fixed(y[i], bit(vy, i)))
                    .chain(units.iter().cloned())
                    .collect();
                has_value(&clauses, &both, &word, want, &what);

                let (kx, ky) = (constant(vx, width), constant(vy, width));
                let kc = constant(u32::from(vc), 1)[0];
                let vars = gates.vars();
                let result = call(&mut gates, &kx, &ky, kc).unwrap();
                assert_eq!(result, constant(want, width), "{what}");
                assert_eq!(gates.vars(), vars, "{what}: constants need no gate");

                let mut half = Gates::new();
                let x = inputs(&mut half, width);
                let _y = inputs(&mut half, width);
                half.input().unwrap();
                let word = call(&mut half, &x, &ky, kc).unwrap();
                has_value(&all(&half), &units, &word, want, &what);
            }
        }
    }
}

/// A question to the solver without a value of the operands: the order of the operands does not
/// matter, and for `x + x` it does not matter that both are the same word.
#[test]
fn laws_hold_for_the_solver() {
    for (name, most, call, _) in &WORDS[1..] {
        let width = (*most).min(3);
        let mut gates = Gates::new();
        let (x, y) = (inputs(&mut gates, width), inputs(&mut gates, width));
        let one = call(&mut gates, &x, &y, FALSE).unwrap();
        let two = call(&mut gates, &y, &x, FALSE).unwrap();
        let mut differs = FALSE;
        for (&a, &b) in one.iter().zip(&two) {
            let d = gates.xor(a, b).unwrap();
            differs = gates.or(differs, d).unwrap();
        }
        let mut clauses = all(&gates);
        assert!(solve(&clauses), "{name}");
        clauses.push(vec![differs]);
        assert!(!solve(&clauses), "{name}");
    }
    let mut gates = Gates::new();
    let x = inputs(&mut gates, 3);
    let twice = gates.add(&x, &x).unwrap();
    assert_eq!(twice, [FALSE, x[0], x[1]]);
}

#[test]
fn wrong_operands_are_refused() {
    let mut gates = Gates::new();
    let x = gates.input().unwrap();
    for bad in [0, x + 1, -x - 1, i32::MAX, i32::MIN] {
        let e = Err(BlastError::Literal);
        for (a, b) in [(x, bad), (bad, x), (FALSE, bad), (bad, FALSE)] {
            assert_eq!(gates.and(a, b), e);
            assert_eq!(gates.or(a, b), e);
            assert_eq!(gates.xor(a, b), e);
            for c in [x, TRUE, FALSE] {
                assert_eq!(gates.ite(c, a, b), e);
                assert_eq!(gates.ite(a, c, b), e);
                assert_eq!(gates.ite(a, b, c), e);
                assert_eq!(gates.maj(c, a, b), e);
                assert_eq!(gates.maj(a, c, b), e);
                assert_eq!(gates.maj(a, b, c), e);
            }
        }
        for (_, _, call, _) in WORDS {
            let e = Err(BlastError::Literal);
            assert_eq!(call(&mut gates, &[x, bad], &[x, x], x), e);
            assert_eq!(call(&mut gates, &[x, x], &[x, bad], x), e);
        }
    }
    for (_, _, call, _) in WORDS {
        let e = Err(BlastError::Width);
        assert_eq!(call(&mut gates, &[x], &[x, x], x), e);
        assert_eq!(call(&mut gates, &[x], &[], x), e);
    }
    assert_eq!(gates.vars(), 2, "a refused gate is not made");
}

/// Gates and clauses in turns, a chosen set of gates, and a variable of the caller between them.
#[test]
fn clauses_of_chosen_gates() {
    let mut gates = Gates::new();
    let (a, b) = (gates.input().unwrap(), gates.input().unwrap());
    let and = gates.and(a, b).unwrap();
    assert_eq!((a, b, and), (2, 3, 4));
    let first = written(&gates, &[4]);
    assert_eq!(first, [vec![-4, 2], vec![-4, 3], vec![4, -2, -3]]);
    let selector = gates.input().unwrap();
    let xor = gates.xor(and, -selector).unwrap();
    assert_eq!((selector, xor), (5, 6));
    let xor = [
        vec![-6, 4, -5],
        vec![-6, -4, 5],
        vec![6, -4, -5],
        vec![6, 4, 5],
    ];
    // A variable of the caller and an unknown one have no clause.
    assert_eq!(written(&gates, &[6, 0, 2, 5, 7, u32::MAX]), xor);
    assert_eq!(written(&gates, &[4]), first);
    assert_eq!(written(&gates, &[6, 1, 6]).len(), 9);

    let mut full = Clauses {
        list: Vec::new(),
        room: 2,
    };
    assert_eq!(gates.write(&[4, 6], &mut full), Err(BlastError::Refused));
    assert_eq!(full.list, first[..2]);
}
