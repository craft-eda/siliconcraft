//! The tests of `src/proved.rs`. They name the crate as `crate::proved`, so that `mutants.rs` can
//! build them around a changed copy of it too.

use crate::proved::{
    BlastError, FALSE, Gates, Sink, TRUE, concat, extract, sign_extend, zero_extend,
};
use crate::solver::solve;

pub(crate) type Test = fn() -> Result<(), String>;

/// A test fails with a panic. The result is what the harness of the mutants asks for.
pub(crate) const ALL: &[(&str, Test)] = &[
    ("gate_functions", gate_functions),
    ("small_widths", small_widths),
    ("large_widths", large_widths),
    ("shift_widths", shift_widths),
    ("laws", laws),
    ("wires", wires),
    ("wrong_operands", wrong_operands),
    ("chosen_gates", chosen_gates),
];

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

fn constant(value: u128, width: usize) -> Vec<i32> {
    (0..width)
        .map(|i| if value >> i & 1 == 1 { TRUE } else { FALSE })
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
fn gate_functions() -> Result<(), String> {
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
    Ok(())
}
/// The values of all variables, gate by gate, from the values of the variables of the caller. The
/// clauses of each gate have to leave one value for its output.
fn evaluate(gates: &Gates, inputs: &[(i32, bool)]) -> Vec<bool> {
    let mut values = vec![false; gates.vars() as usize + 1];
    for &(lit, value) in inputs {
        values[lit as usize] = value;
    }
    for var in 1..=gates.vars() {
        let clauses: Vec<_> = (0..).map_while(|k| gates.clause(var, k)).collect();
        if clauses.is_empty() {
            continue;
        }
        let mut fits = [false, true].into_iter().filter(|&value| {
            values[var as usize] = value;
            let holds = |l: &i32| values[l.unsigned_abs() as usize] == (*l > 0);
            clauses.iter().all(|c| c.literals().iter().any(holds))
        });
        let value = fits.next().expect("one value satisfies the clauses");
        assert_eq!(
            fits.next(),
            None,
            "the clauses leave the variable {var} open"
        );
        values[var as usize] = value;
    }
    values
}

/// A word of up to 128 bits as a number.
fn read(values: &[bool], word: &[i32]) -> u128 {
    word.iter().rev().fold(0, |n, &l| {
        n << 1 | u128::from(values[l.unsigned_abs() as usize] == (l > 0))
    })
}

fn low_bits(width: usize) -> u128 {
    if width == 128 {
        u128::MAX
    } else {
        (1 << width) - 1
    }
}

type Call = fn(&mut Gates, &[i32], &[i32], i32) -> Result<Vec<i32>, BlastError>;

/// An operator on two words of one width and a bit, and its value.
struct Operator {
    name: &'static str,
    /// The words and the bits that it reads, of `x`, `y` and the bit, in this order.
    operands: usize,
    call: Call,
    /// The value from `x`, `y`, the bit and the width; the bits above the result do not count.
    number: fn(u128, u128, bool, usize) -> u128,
}

/// The number with the sign of the word as its sign.
fn signed(x: u128, width: usize) -> i128 {
    if width == 0 {
        0
    } else {
        (x << (128 - width)).cast_signed() >> (128 - width)
    }
}

type Test2 = fn(&mut Gates, &[i32], &[i32]) -> Result<i32, BlastError>;

/// A comparison as a word with one bit.
fn one(g: &mut Gates, f: Test2, x: &[i32], y: &[i32]) -> Result<Vec<i32>, BlastError> {
    Ok(vec![f(g, x, y)?])
}

const OPERATORS: &[Operator] = &[
    Operator {
        name: "ite",
        operands: 3,
        call: |g, x, y, c| g.ite_word(c, x, y),
        number: |x, y, c, _| if c { x } else { y },
    },
    Operator {
        name: "add_carry",
        operands: 3,
        call: |g, x, y, c| g.add_carry(x, y, c),
        number: |x, y, c, _| x.wrapping_add(y).wrapping_add(u128::from(c)),
    },
    Operator {
        name: "add",
        operands: 2,
        call: |g, x, y, _| g.add(x, y),
        number: |x, y, _, _| x.wrapping_add(y),
    },
    Operator {
        name: "sub",
        operands: 2,
        call: |g, x, y, _| g.sub(x, y),
        number: |x, y, _, _| x.wrapping_sub(y),
    },
    Operator {
        name: "neg",
        operands: 1,
        call: |g, x, _, _| g.neg(x),
        number: |x, _, _, _| x.wrapping_neg(),
    },
    Operator {
        name: "mul",
        operands: 2,
        call: |g, x, y, _| g.mul(x, y),
        number: |x, y, _, _| x.wrapping_mul(y),
    },
    Operator {
        name: "and",
        operands: 2,
        call: |g, x, y, _| g.and_word(x, y),
        number: |x, y, _, _| x & y,
    },
    Operator {
        name: "or",
        operands: 2,
        call: |g, x, y, _| g.or_word(x, y),
        number: |x, y, _, _| x | y,
    },
    Operator {
        name: "xor",
        operands: 2,
        call: |g, x, y, _| g.xor_word(x, y),
        number: |x, y, _, _| x ^ y,
    },
    Operator {
        name: "not",
        operands: 1,
        call: |g, x, _, _| g.not_word(x),
        number: |x, _, _, _| !x,
    },
    Operator {
        name: "eq",
        operands: 2,
        call: |g, x, y, _| one(g, Gates::eq, x, y),
        number: |x, y, _, _| u128::from(x == y),
    },
    Operator {
        name: "ult",
        operands: 2,
        call: |g, x, y, _| one(g, Gates::ult, x, y),
        number: |x, y, _, _| u128::from(x < y),
    },
    Operator {
        name: "ule",
        operands: 2,
        call: |g, x, y, _| one(g, Gates::ule, x, y),
        number: |x, y, _, _| u128::from(x <= y),
    },
    Operator {
        name: "slt",
        operands: 2,
        call: |g, x, y, _| one(g, Gates::slt, x, y),
        number: |x, y, _, w| u128::from(signed(x, w) < signed(y, w)),
    },
    Operator {
        name: "sle",
        operands: 2,
        call: |g, x, y, _| one(g, Gates::sle, x, y),
        number: |x, y, _, w| u128::from(signed(x, w) <= signed(y, w)),
    },
    Operator {
        name: "shl",
        operands: 2,
        call: |g, x, y, _| g.shl(x, y),
        number: |x, y, _, w| if y < w as u128 { x << y } else { 0 },
    },
    Operator {
        name: "lshr",
        operands: 2,
        call: |g, x, y, _| g.lshr(x, y),
        number: |x, y, _, w| if y < w as u128 { x >> y } else { 0 },
    },
    Operator {
        name: "ashr",
        operands: 2,
        call: |g, x, y, _| g.ashr(x, y),
        number: |x, y, _, w| (signed(x, w) >> y.min(127)).cast_unsigned(),
    },
    Operator {
        name: "udiv",
        operands: 3,
        call: |g, x, y, c| Ok(g.udivrem(x, y, &vec![c; x.len()], x)?.0),
        number: |x, y, c, _| x.checked_div(y).unwrap_or(if c { u128::MAX } else { 0 }),
    },
    Operator {
        name: "urem",
        operands: 2,
        call: |g, x, y, _| Ok(g.udivrem(x, y, y, x)?.1),
        number: |x, y, _, _| x.checked_rem(y).unwrap_or(x),
    },
];

/// The operator with both words as inputs, and the operands to compare it at.
fn compare(o: &Operator, width: usize, operands: impl Iterator<Item = (u128, u128, bool)>) {
    let mut gates = Gates::new();
    let (x, y) = (inputs(&mut gates, width), inputs(&mut gates, width));
    let c = gates.input().unwrap();
    let word = (o.call)(&mut gates, &x, &y, c).unwrap();
    for (vx, vy, vc) in operands {
        let want = (o.number)(vx, vy, vc, width) & low_bits(word.len());
        let what = format!("{} width {width}: {vx} {vy} {vc}", o.name);
        let of = |w: &[i32], v: u128| -> Vec<_> {
            w.iter()
                .enumerate()
                .map(|(i, &l)| (l, v >> i & 1 == 1))
                .collect()
        };
        let mut values = of(&x, vx);
        values.extend(of(&y, vy));
        values.push((c, vc));
        assert_eq!(read(&evaluate(&gates, &values), &word), want, "{what}");

        // Constants make constants, and one constant word gives the same value.
        let (kx, ky) = (constant(vx, width), constant(vy, width));
        let kc = constant(u128::from(vc), 1)[0];
        let mut none = Gates::new();
        let result = (o.call)(&mut none, &kx, &ky, kc).unwrap();
        assert_eq!(result, constant(want, word.len()), "{what}");
        assert_eq!(none.vars(), 1, "{what}: constants need no gate");
        if width <= 4 {
            for (left, right) in [(&x, &ky), (&kx, &y)] {
                let mut half = Gates::new();
                let _ = (inputs(&mut half, 2 * width), half.input());
                let word = (o.call)(&mut half, left, right, kc).unwrap();
                assert_eq!(read(&evaluate(&half, &values), &word), want, "{what}");
            }
        }
    }
}

/// Each operator for all values of its operands at small widths.
fn small_widths() -> Result<(), String> {
    for o in OPERATORS {
        for width in 0..=4 {
            let all = (0..1_u128 << (2 * width + 1)).map(|n| {
                let mask = low_bits(width);
                (n & mask, n >> width & mask, n >> (2 * width) & 1 == 1)
            });
            compare(o, width, all);
        }
    }
    Ok(())
}

/// Each operator at the widths around one and two machine words, with random values and with those
/// at the ends of the range. Half of the second operands are near the width, for shifts.
fn large_widths() -> Result<(), String> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut random = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        u128::from(state)
    };
    for o in OPERATORS {
        for width in [63, 64, 65, 128] {
            let mask = low_bits(width);
            let top = 1 << (width - 1);
            let ends = [0, 1, mask, top, top - 1, mask - 1];
            let mut operands = Vec::new();
            for (i, x) in ends.into_iter().enumerate() {
                operands.push((x, ends[(i + 3) % 6], i % 2 == 0));
                operands.push((x, x, i % 2 == 1));
            }
            for i in 0..12 {
                let x = (random() << 64 | random()) & mask;
                let y = match i % 4 {
                    0 | 1 => (random() << 64 | random()) & mask,
                    2 => random() % (2 * width as u128),
                    _ => (random() << 64 | random()) & mask & mask >> (random() % width as u128),
                };
                operands.push((x, y, random() & 1 == 1));
            }
            compare(o, width, operands.into_iter());
        }
    }
    Ok(())
}

/// The shifts by a word that is wider or narrower than the shifted one.
fn shift_widths() -> Result<(), String> {
    type Shift = fn(&mut Gates, &[i32], &[i32]) -> Result<Vec<i32>, BlastError>;
    type Number = fn(u128, u128, usize) -> u128;
    let shifts: [(Shift, Number); 3] = [
        (Gates::shl, |x, n, _| x << n),
        (Gates::lshr, |x, n, _| x >> n),
        (Gates::ashr, |x, n, w| (signed(x, w) >> n).cast_unsigned()),
    ];
    for (shift, number) in shifts {
        for (width, other) in (0..=5).flat_map(|w| (0..=5).map(move |n| (w, n))) {
            let mut gates = Gates::new();
            let (x, y) = (inputs(&mut gates, width), inputs(&mut gates, other));
            let word = shift(&mut gates, &x, &y).unwrap();
            for (vx, n) in (0..1 << width).flat_map(|x| (0..1 << other).map(move |n| (x, n))) {
                let bits = |w: &[i32], v: u128| -> Vec<_> {
                    w.iter()
                        .enumerate()
                        .map(|(i, &l)| (l, v >> i & 1 == 1))
                        .collect()
                };
                let values = evaluate(&gates, &[bits(&x, vx), bits(&y, n)].concat());
                let want = number(vx, n, width) & low_bits(width);
                assert_eq!(read(&values, &word), want, "width {width}, {vx} by {n}");
            }
        }
    }
    Ok(())
}

/// Questions to the solver without a value of the operands.
fn laws() -> Result<(), String> {
    type Side = fn(&mut Gates, &[i32], &[i32]) -> Vec<i32>;
    let laws: &[(&str, Side, Side)] = &[
        (
            "x + y = y + x",
            |g, x, y| g.add(x, y).unwrap(),
            |g, x, y| g.add(y, x).unwrap(),
        ),
        (
            "x * y = y * x",
            |g, x, y| g.mul(x, y).unwrap(),
            |g, x, y| g.mul(y, x).unwrap(),
        ),
        (
            "x - y = x + -y",
            |g, x, y| g.sub(x, y).unwrap(),
            |g, x, y| {
                let n = g.neg(y).unwrap();
                g.add(x, &n).unwrap()
            },
        ),
        (
            "x / y * y + x % y = x",
            |g, x, y| {
                let (q, r) = g.udivrem(x, y, x, x).unwrap();
                let p = g.mul(&q, y).unwrap();
                g.add(&p, &r).unwrap()
            },
            |_, x, _| x.to_vec(),
        ),
        (
            "x < y or y <= x",
            |g, x, y| {
                let (a, b) = (g.ult(x, y).unwrap(), g.ule(y, x).unwrap());
                vec![g.or(a, b).unwrap()]
            },
            |_, _, _| vec![TRUE],
        ),
    ];
    for (name, left, right) in laws {
        let mut gates = Gates::new();
        let (x, y) = (inputs(&mut gates, 3), inputs(&mut gates, 3));
        let (a, b) = (left(&mut gates, &x, &y), right(&mut gates, &x, &y));
        let equal = gates.eq(&a, &b).unwrap();
        let mut clauses = all(&gates);
        assert!(solve(&clauses), "{name}");
        clauses.push(vec![-equal]);
        assert!(!solve(&clauses), "{name}");
    }
    Ok(())
}

/// The functions that only put words together.
fn wires() -> Result<(), String> {
    let x = [2, -3, 4];
    assert_eq!(concat(&x, &[5, 6]), Ok(vec![5, 6, 2, -3, 4]));
    assert_eq!(concat(&x, &[]), Ok(x.to_vec()));
    assert_eq!(extract(&x, 1, 2), Ok(vec![-3, 4]));
    assert_eq!(extract(&x, 0, 3), Ok(x.to_vec()));
    assert_eq!(extract(&x, 3, 0), Ok(vec![]));
    for (low, width) in [(0, 4), (1, 3), (4, 0), (usize::MAX, 1), (1, usize::MAX)] {
        assert_eq!(extract(&x, low, width), Err(BlastError::Width));
    }
    assert_eq!(zero_extend(&x, 5), Ok(vec![2, -3, 4, FALSE, FALSE]));
    assert_eq!(sign_extend(&x, 5), Ok(vec![2, -3, 4, 4, 4]));
    assert_eq!(sign_extend(&[], 2), Ok(vec![FALSE, FALSE]));
    for extend in [zero_extend, sign_extend] {
        assert_eq!(extend(&x, 3), Ok(x.to_vec()));
        assert_eq!(extend(&x, 2), Err(BlastError::Width));
        assert_eq!(extend(&x, usize::MAX), Err(BlastError::Limit));
    }
    Ok(())
}

fn wrong_operands() -> Result<(), String> {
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
        for o in OPERATORS {
            let e = Err(BlastError::Literal);
            assert_eq!((o.call)(&mut gates, &[x, bad], &[x, x], x), e, "{}", o.name);
            if o.operands > 1 {
                assert_eq!((o.call)(&mut gates, &[x, x], &[x, bad], x), e, "{}", o.name);
            }
        }
    }
    let shifts = ["shl", "lshr", "ashr"];
    let one_width = |o: &&Operator| o.operands > 1 && !shifts.contains(&o.name);
    for o in OPERATORS.iter().filter(one_width) {
        let e = Err(BlastError::Width);
        assert_eq!((o.call)(&mut gates, &[x], &[x, x], x), e, "{}", o.name);
        assert_eq!((o.call)(&mut gates, &[x], &[], x), e, "{}", o.name);
    }
    Ok(())
}

/// Gates and clauses in turns, a chosen set of gates, and a variable of the caller between them.
fn chosen_gates() -> Result<(), String> {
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
    Ok(())
}
