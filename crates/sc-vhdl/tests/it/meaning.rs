//! What the operators mean: the Word IR of an expression of two inputs against the values that
//! `downto` computes for the same expression of constants, for every value of the inputs.
//!
//! `downto` runs the bodies of the IEEE packages to compute a constant, so the two sides share
//! no code for the operators.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use sc_frontend::lower::{LowerOptions, lower};
use sc_vhdl::{Source, exchange};
use sc_word::{Bits, OpKind, StrId, ValueId, WordIr, eval_comb};

/// The type of an input, with its width.
#[derive(Clone, Copy, Debug)]
enum In {
    Unsigned(u32),
    Signed(u32),
    Vector(u32),
    BitVector(u32),
    Natural(u32),
    Integer(u32),
    Logic,
    Boolean,
}

use In::{BitVector, Boolean, Integer, Logic, Natural, Signed, Unsigned, Vector};

impl In {
    fn width(self) -> u32 {
        match self {
            Unsigned(n) | Signed(n) | Vector(n) | BitVector(n) | Natural(n) | Integer(n) => n,
            Logic | Boolean => 1,
        }
    }

    fn name(self) -> String {
        match self {
            Unsigned(n) => format!("unsigned({n} - 1 downto 0)"),
            Signed(n) => format!("signed({n} - 1 downto 0)"),
            Vector(n) => format!("std_ulogic_vector({n} - 1 downto 0)"),
            BitVector(n) => format!("bit_vector({n} - 1 downto 0)"),
            Natural(n) => format!("natural range 0 to {}", (1 << n) - 1),
            Integer(n) => format!("integer range -{} to {}", 1 << (n - 1), (1 << (n - 1)) - 1),
            Logic => "std_ulogic".to_owned(),
            Boolean => "boolean".to_owned(),
        }
    }

    /// The value whose bits are the number `i`, as an expression.
    fn of(self, i: &str) -> String {
        let n = self.width();
        let bits = format!("to_unsigned({i}, {n})");
        match self {
            Unsigned(_) => bits,
            Signed(_) => format!("signed({bits})"),
            Vector(_) => format!("std_ulogic_vector({bits})"),
            BitVector(_) => format!("to_bitvector(std_ulogic_vector({bits}))"),
            Natural(_) => i.to_owned(),
            Integer(_) => format!("to_integer(signed({bits}))"),
            Logic => format!("{bits}(0)"),
            Boolean => format!("({i} = 1)"),
        }
    }
}

/// How a result becomes `w` bits of `std_ulogic_vector`.
#[derive(Clone, Copy, Debug)]
enum Out {
    /// `unsigned` or `signed`.
    Number,
    Vector,
    BitVector,
    Condition,
    Logic,
    Integer,
}

impl Out {
    fn assign(self, target: &str, e: &str, width: u32) -> String {
        match self {
            Self::Number => format!("{target} <= std_ulogic_vector({e});"),
            Self::Vector => format!("{target} <= {e};"),
            Self::BitVector => format!("{target} <= to_stdulogicvector({e});"),
            Self::Condition => format!("{target} <= \"1\" when {e} else \"0\";"),
            Self::Logic => format!("{target} <= (0 => {e});"),
            Self::Integer => {
                format!("{target} <= std_ulogic_vector(to_signed({e}, {width}));")
            }
        }
    }
}

const HEAD: &str = "library ieee; use ieee.std_logic_1164.all; use ieee.numeric_std.all;\n";

fn lowered(text: &str) -> WordIr {
    let source = Source {
        library: "work",
        path: "top.vhd",
        text,
    };
    let ex = exchange(&[source], "work", "top").unwrap_or_else(|e| panic!("{text}\n{e:#?}"));
    lower(&ex, &LowerOptions::defaults(), None)
        .unwrap_or_else(|e| panic!("{text}\n{e:#?}"))
        .ir
}

/// The bits of output `y`, bit 0 first, with the inputs at `inputs`; `None` when a bit is not
/// known.
fn output(ir: &WordIr, inputs: [(&str, u64); 2]) -> Option<Vec<bool>> {
    let m = *ir.modules().last().unwrap();
    let name = |op| ir.str(StrId::new(ir.op_attr(op)[0]));
    let mut free = Vec::new();
    for op in ir.ops_of(m) {
        if ir.op_kind(op) == OpKind::Input {
            let v = ValueId::new(ir.op_results(op).start);
            let value = inputs.iter().find(|i| i.0 == name(op)).unwrap().1;
            free.push((v, Bits::from_u64(ir.value_width(v), value).unwrap()));
        }
    }
    let vals = eval_comb(ir, m, &free).unwrap();
    let y = ir
        .ops_of(m)
        .into_iter()
        .find(|&op| ir.op_kind(op) == OpKind::Output)
        .unwrap();
    let v = ir.op_args(y)[0];
    let val = &vals.iter().find(|x| x.0 == v).unwrap().1;
    val.is_known()
        .then(|| (0..val.bits.width()).map(|i| val.bits.bit(i)).collect())
}

/// Checks `e`, an expression of `a` and `b`, for every value of both; `b` is never 0 when
/// `divides` is set.
fn check(e: &str, a: In, b: In, out: Out, width: u32, divides: bool) {
    let (na, nb) = (1_u64 << a.width(), 1_u64 << b.width());
    let top = width - 1;
    let circuit = lowered(&format!(
        "{HEAD}entity top is port (a : in {}; b : in {}; y : out std_ulogic_vector({top} downto 0));
         end; architecture rtl of top is begin {} end;",
        a.name(),
        b.name(),
        out.assign("y", e, width)
    ));
    let divisor = if divides { "maximum(j, 1)" } else { "j" };
    let last = na * nb * u64::from(width) - 1;
    let place = format!("y((i * {nb} + j) * {width} + {top} downto (i * {nb} + j) * {width})");
    let table = lowered(&format!(
        "{HEAD}entity top is port (y : out std_ulogic_vector({last} downto 0)); end;
         architecture rtl of top is begin
         ga : for i in 0 to {} generate gb : for j in 0 to {} generate
           constant a : {} := {}; constant b : {} := {};
         begin {} end generate; end generate; end;",
        na - 1,
        nb - 1,
        a.name(),
        a.of("i"),
        b.name(),
        b.of(divisor),
        out.assign(&place, e, width)
    ));
    let table = output(&table, [("", 0); 2]).unwrap_or_else(|| panic!("{e}: unknown constant"));
    for i in 0..na {
        for j in u64::from(divides)..nb {
            let at = usize::try_from((i * nb + j) * u64::from(width)).unwrap();
            let want = &table[at..at + width as usize];
            let got = output(&circuit, [("a", i), ("b", j)]);
            assert_eq!(
                got.as_deref(),
                Some(want),
                "{e} with a : {a:?} = {i} and b : {b:?} = {j}"
            );
        }
    }
}

#[test]
fn the_sums_and_products_of_numeric_std() {
    for (a, b) in [
        (Unsigned(3), Unsigned(3)),
        (Unsigned(3), Unsigned(2)),
        (Unsigned(2), Natural(2)),
        (Natural(3), Unsigned(3)),
        (Signed(3), Signed(3)),
        (Signed(2), Signed(3)),
        (Signed(3), Integer(3)),
        (Integer(2), Signed(3)),
    ] {
        let length = |x: In, y: In| match x {
            Natural(_) | Integer(_) => y.width(),
            _ => x.width(),
        };
        let (la, lb) = (length(a, b), length(b, a));
        for op in ["+", "-"] {
            check(&format!("a {op} b"), a, b, Out::Number, la.max(lb), false);
        }
        check("a * b", a, b, Out::Number, la + lb, false);
    }
    check("a + b", Unsigned(3), Logic, Out::Number, 3, false);
    check("a - b", Signed(3), Logic, Out::Number, 3, false);
}

#[test]
fn the_quotients_of_numeric_std() {
    for (a, b) in [
        (Unsigned(3), Unsigned(2)),
        (Unsigned(2), Unsigned(3)),
        (Unsigned(3), Natural(2)),
        (Unsigned(3), Natural(3)),
        (Natural(3), Unsigned(3)),
        (Signed(3), Signed(3)),
        (Signed(3), Signed(2)),
        (Signed(2), Signed(3)),
        (Signed(3), Integer(3)),
    ] {
        let vector = |x: In, y: In| match x {
            Natural(_) | Integer(_) => y.width(),
            _ => x.width(),
        };
        check("a / b", a, b, Out::Number, vector(a, b), true);
        check("a rem b", a, b, Out::Number, vector(b, a), true);
        if !matches!(a, Signed(_)) {
            check("a mod b", a, b, Out::Number, vector(b, a), true);
        }
    }
}

#[test]
fn the_relations_compare_numbers_of_any_length() {
    for op in ["=", "/=", "<", "<=", ">", ">="] {
        for (a, b) in [
            (Unsigned(3), Unsigned(2)),
            (Unsigned(2), Natural(3)),
            (Natural(3), Unsigned(2)),
            (Signed(3), Signed(2)),
            (Signed(2), Integer(3)),
            (Integer(3), Integer(2)),
            (Natural(3), Integer(3)),
            (Vector(3), Vector(3)),
            (BitVector(3), BitVector(3)),
            (Boolean, Boolean),
        ] {
            check(&format!("a {op} b"), a, b, Out::Condition, 1, false);
        }
        let matching = format!("a ?{op} b");
        for (a, b) in [
            (Unsigned(3), Unsigned(2)),
            (Signed(2), Integer(3)),
            (Logic, Logic),
        ] {
            check(&matching, a, b, Out::Logic, 1, false);
        }
    }
    check("a = b", Vector(3), Vector(2), Out::Condition, 1, false);
    check("a /= b", Vector(3), Vector(2), Out::Condition, 1, false);
}

#[test]
fn the_logical_operators_of_every_element_type() {
    for op in ["and", "or", "nand", "nor", "xor", "xnor"] {
        let e = format!("a {op} b");
        check(&e, Vector(2), Vector(2), Out::Vector, 2, false);
        check(&e, Vector(2), Logic, Out::Vector, 2, false);
        check(&e, Logic, Vector(2), Out::Vector, 2, false);
        check(&e, Unsigned(2), Unsigned(2), Out::Number, 2, false);
        check(&e, BitVector(2), BitVector(2), Out::BitVector, 2, false);
        check(&e, Logic, Logic, Out::Logic, 1, false);
        check(&e, Boolean, Boolean, Out::Condition, 1, false);
        check(
            &format!("({op} a) xor b"),
            Vector(3),
            Logic,
            Out::Logic,
            1,
            false,
        );
        check(
            &format!("({op} a) xor b"),
            Unsigned(3),
            Logic,
            Out::Logic,
            1,
            false,
        );
    }
    check("not a", Signed(3), Logic, Out::Number, 3, false);
    check("not a and b", Boolean, Boolean, Out::Condition, 1, false);
}

#[test]
fn the_shifts_and_rotations() {
    for f in ["shift_left", "shift_right"] {
        for a in [Unsigned(3), Signed(3)] {
            check(&format!("{f}(a, b)"), a, Natural(3), Out::Number, 3, false);
            check(&format!("{f}(a, 1)"), a, Logic, Out::Number, 3, false);
        }
    }
    for n in [-4, -1, 0, 2, 5] {
        for op in ["sll", "srl", "rol", "ror"] {
            let e = format!("a {op} ({n})");
            check(&e, Unsigned(3), Logic, Out::Number, 3, false);
            check(&e, Signed(3), Logic, Out::Number, 3, false);
            check(&e, Vector(3), Logic, Out::Vector, 3, false);
            check(&e, BitVector(3), Logic, Out::BitVector, 3, false);
        }
    }
    for op in ["sla", "sra"] {
        check(
            &format!("a {op} 2"),
            Unsigned(3),
            Logic,
            Out::Number,
            3,
            false,
        );
        check(
            &format!("a {op} 2"),
            Signed(3),
            Logic,
            Out::Number,
            3,
            false,
        );
    }
    check(
        "rotate_left(a, 2)",
        Unsigned(3),
        Logic,
        Out::Number,
        3,
        false,
    );
    check(
        "rotate_right(a, 2)",
        Signed(3),
        Logic,
        Out::Number,
        3,
        false,
    );
}

#[test]
fn the_sizes_signs_and_conversions() {
    for n in [1, 2, 3, 5] {
        let e = format!("resize(a, {n})");
        check(&e, Unsigned(3), Logic, Out::Number, n, false);
        check(&e, Signed(3), Logic, Out::Number, n, false);
        check(
            &format!("to_unsigned(a, {n})"),
            Natural(3),
            Logic,
            Out::Number,
            n,
            false,
        );
        check(
            &format!("to_signed(a, {n})"),
            Integer(3),
            Logic,
            Out::Number,
            n,
            false,
        );
    }
    check("-a", Signed(3), Logic, Out::Number, 3, false);
    check("abs a", Signed(3), Logic, Out::Number, 3, false);
    check("-a", Integer(3), Logic, Out::Integer, 4, false);
    check("abs a", Integer(3), Logic, Out::Integer, 4, false);
    for f in ["minimum", "maximum"] {
        check(
            &format!("{f}(a, b)"),
            Signed(3),
            Signed(3),
            Out::Number,
            3,
            false,
        );
        check(
            &format!("{f}(a, b)"),
            Integer(3),
            Natural(3),
            Out::Integer,
            4,
            false,
        );
    }
    check(
        "resize(signed(a), 5)",
        Unsigned(3),
        Logic,
        Out::Number,
        5,
        false,
    );
    check(
        "resize(unsigned(a), 5)",
        Signed(3),
        Logic,
        Out::Number,
        5,
        false,
    );
    check(
        "to_integer(a) + to_integer(b)",
        Signed(3),
        Unsigned(3),
        Out::Integer,
        5,
        false,
    );
    check("a & b", Vector(2), Logic, Out::Vector, 3, false);
    check(
        "a & b & \"01\"",
        Unsigned(2),
        Unsigned(1),
        Out::Number,
        5,
        false,
    );
}

#[test]
fn the_arithmetic_of_integers() {
    for op in ["+", "-", "*"] {
        check(
            &format!("a {op} b"),
            Integer(3),
            Natural(3),
            Out::Integer,
            7,
            false,
        );
    }
    for op in ["/", "rem"] {
        check(
            &format!("a {op} b"),
            Integer(3),
            Integer(3),
            Out::Integer,
            5,
            true,
        );
    }
    check("a mod b", Natural(3), Natural(3), Out::Integer, 5, true);
}

#[test]
fn a_dont_care_of_a_constant_matches_every_bit() {
    for e in ["std_match(a, \"1-0\")", "std_match(\"1-0\", a)"] {
        check(e, Vector(3), Logic, Out::Condition, 1, false);
        check(e, Unsigned(3), Logic, Out::Condition, 1, false);
    }
    check("a ?= \"1-0\"", Vector(3), Logic, Out::Logic, 1, false);
    check("a ?/= \"--1\"", Unsigned(3), Logic, Out::Logic, 1, false);
    // An ordinary relation has no wildcard.
    check("a = \"1-0\"", Vector(3), Logic, Out::Condition, 1, false);
    check("a /= \"1-0\"", Unsigned(3), Logic, Out::Condition, 1, false);
    check("a = 'Z'", Logic, Logic, Out::Condition, 1, false);
}
