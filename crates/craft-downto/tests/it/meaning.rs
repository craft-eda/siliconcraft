//! What the operators mean: the Word IR of an expression of two inputs against the values that
//! `downto` computes for the same expression of constants, for every value of the inputs.
//!
//! `downto` runs the bodies of the IEEE packages to compute a constant. The value is read from its
//! design and is not lowered, so the two sides share no code for the operators.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test code")]

use craft_downto::{Options, Source, word};
use craft_word::{Bits, OpKind, StrId, ValueId, WordIr, eval_comb};
use downto::api::{Diagnostic, ElabRequest, Session, Severity};
use downto::design::{Elements, Init, Known, Value};
use std::fmt::Write as _;

/// The type of an input, with its width.
#[derive(Clone, Copy, Debug)]
pub(crate) enum In {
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

/// The package that gives `unsigned` and `signed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Package {
    Std,
    Bit,
}

impl Package {
    fn head(self) -> String {
        let name = if self == Self::Std { "std" } else { "bit" };
        format!("library ieee; use ieee.std_logic_1164.all; use ieee.numeric_{name}.all;\n")
    }

    /// The number `e` as `std_ulogic_vector`.
    fn vector(self, e: &str) -> String {
        match self {
            Self::Std => format!("std_ulogic_vector({e})"),
            Self::Bit => format!("to_stdulogicvector(bit_vector({e}))"),
        }
    }
}

impl In {
    fn width(self) -> u32 {
        match self {
            Unsigned(n) | Signed(n) | Vector(n) | BitVector(n) | Natural(n) | Integer(n) => n,
            Logic | Boolean => 1,
        }
    }

    fn name(self, range: Option<&str>) -> String {
        let n = i64::from(self.width());
        let down = format!("{} downto 0", n - 1);
        let range = range.unwrap_or(&down);
        match self {
            Unsigned(_) => format!("unsigned({range})"),
            Signed(_) => format!("signed({range})"),
            Vector(_) => format!("std_ulogic_vector({range})"),
            BitVector(_) => format!("bit_vector({range})"),
            Natural(_) => format!("natural range 0 to {}", (1_i64 << n) - 1),
            Integer(32) => "integer".to_owned(),
            Integer(_) => {
                let half = 1_i64 << (n - 1);
                format!("integer range -{half} to {}", half - 1)
            }
            Logic => "std_ulogic".to_owned(),
            Boolean => "boolean".to_owned(),
        }
    }

    /// The value whose bits are `bits`.
    fn of(self, package: Package, bits: u64) -> String {
        let n = self.width();
        let number = format!("to_unsigned({bits}, {n})");
        match self {
            Unsigned(_) => number,
            Signed(_) => format!("signed({number})"),
            Vector(_) => package.vector(&number),
            BitVector(_) => format!("to_bitvector({})", package.vector(&number)),
            Natural(_) => bits.to_string(),
            Integer(_) => {
                let value = i64::try_from(bits).unwrap();
                let value = if value >> (n - 1) == 1 {
                    value - (1 << n)
                } else {
                    value
                };
                if value == i64::from(i32::MIN) {
                    // Its literal without the sign is above the greatest integer.
                    "integer'low".to_owned()
                } else {
                    format!("({value})")
                }
            }
            Logic => format!("'{bits}'"),
            Boolean => format!("({bits} = 1)"),
        }
    }

    fn all(self) -> Vec<u64> {
        (0..1 << self.width()).collect()
    }

    /// The least and the greatest numbers with and without a sign, those next to them, and one
    /// between.
    fn edges(self) -> Vec<u64> {
        let end = 1_u64 << self.width();
        let half = end / 2;
        let mut values = vec![0, 1, half - 1, half, (half + 1) % end, end - 1, end / 3];
        values.sort_unstable();
        values.dedup();
        values
    }
}

/// How a result becomes `w` bits of `std_ulogic_vector`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Out {
    /// `unsigned` or `signed`.
    Number,
    Vector,
    BitVector,
    Condition,
    Logic,
    Bit,
    Integer,
}

impl Out {
    /// `e` as `width` bits, where `one` is the function of [`ONE`].
    fn bits(self, package: Package, e: &str, width: u32) -> String {
        match self {
            Self::Number => package.vector(e),
            Self::Vector => format!("std_ulogic_vector({e})"),
            Self::BitVector => format!("to_stdulogicvector({e})"),
            Self::Condition => format!("one({e})"),
            Self::Logic => format!("std_ulogic_vector'(0 => {e})"),
            Self::Bit => format!("std_ulogic_vector'(0 => to_stdulogic({e}))"),
            Self::Integer => package.vector(&format!("to_signed({e}, {width})")),
        }
    }

    fn assign(self, package: Package, target: &str, e: &str, width: u32) -> String {
        match self {
            Self::Condition => format!("{target} <= \"1\" when {e} else \"0\";"),
            _ => format!("{target} <= {};", self.bits(package, e, width)),
        }
    }
}

/// A condition as a bit, for the initial value of a constant.
const ONE: &str = "function one(c : boolean) return std_ulogic_vector is
    begin if c then return \"1\"; else return \"0\"; end if; end;";

/// The bits of each constant `y` of the architecture `text`, bit 0 first, as `downto` evaluates it.
fn constants(text: &str) -> Vec<Vec<bool>> {
    let mut session = Session::default();
    session.set_file(downto::SourceId(0), "top.vhd", "work", text);
    let report = session.design(&ElabRequest::new("work", "top")).unwrap();
    // The packages warn of a number that they cut.
    let is_error = |d: &Diagnostic| d.severity == Severity::Error;
    assert!(
        !report.diagnostics.iter().any(|(_, d)| is_error(d)),
        "{text}\n{:#?}",
        report.diagnostics
    );
    let of = |init: &Option<Init>| {
        let Some(Init::Value(Known::Known(Value::Array(array)))) = init else {
            panic!("a constant is not known: {init:?}\n{text}");
        };
        let Elements::Positions(elements) = &array.elements else {
            panic!("no vector: {array:?}");
        };
        // The position numbers of '0' and '1' in `std_ulogic`; a weak value has no place here.
        let bit = |p: &u8| match p {
            2 => false,
            3 => true,
            _ => panic!("a constant with the element {p}\n{text}"),
        };
        elements.iter().rev().map(bit).collect()
    };
    let objects = report.design.units[0].unit.objects.iter();
    let constants = objects.filter(|o| o.name.as_str() == "y");
    constants.map(|o| of(&o.init)).collect()
}

pub(crate) fn direct(text: &str) -> WordIr {
    let source = Source {
        library: "work",
        path: "top.vhd",
        text,
    };
    word(&[source], "work", "top", Options::default())
        .unwrap_or_else(|e| panic!("{text}\n{e:#?}"))
        .ir
}

/// The bits of output `y`, bit 0 first, with the inputs at `inputs`; `None` for a bit that is
/// not known.
pub(crate) fn bits(ir: &WordIr, inputs: [(&str, u64); 2]) -> Vec<Option<bool>> {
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
    (0..val.bits.width())
        .map(|i| val.care.bit(i).then(|| val.bits.bit(i)))
        .collect()
}

/// Expressions of `a` and `b` and the values that they are checked for.
pub(crate) struct Case {
    pub(crate) package: Package,
    /// What the architecture declares.
    pub(crate) declarations: String,
    /// Each expression with the width of its result.
    pub(crate) results: Vec<(String, Out, u32)>,
    pub(crate) a: In,
    pub(crate) b: In,
    /// The index range of `a`, where it is not `n - 1 downto 0`.
    pub(crate) range: Option<&'static str>,
    pub(crate) values: [Vec<u64>; 2],
}

impl Case {
    /// The assignments of the results to `y`, from bit `low` up.
    fn assignments(&self, mut low: u32) -> String {
        let mut text = String::new();
        for (e, out, width) in &self.results {
            let place = format!("y({} downto {low})", low + width - 1);
            text += &out.assign(self.package, &place, e, *width);
            low += width;
        }
        text
    }

    /// Compares the circuit with the constants for all pairs of values.
    pub(crate) fn run(&self) {
        let (package, a, b) = (self.package, self.a, self.b);
        let declarations = &self.declarations;
        let head = package.head();
        let (ta, tb) = (a.name(self.range), b.name(None));
        let width: u32 = self.results.iter().map(|r| r.2).sum();
        let circuit = format!(
            "{head}entity top is port (a : in {ta}; b : in {tb};
             y : out std_ulogic_vector({} downto 0)); end;
             architecture rtl of top is {declarations} begin {} end;",
            width - 1,
            self.assignments(0)
        );
        let circuit = direct(&circuit);
        let mut pairs = Vec::new();
        let mut blocks = String::new();
        // The results from the last one, which has the highest bits.
        let of = |(e, out, width): &(String, Out, u32)| out.bits(package, e, *width);
        let all: Vec<String> = self.results.iter().rev().map(of).collect();
        let all = all.join(" & ");
        for &i in &self.values[0] {
            for &j in &self.values[1] {
                let _ = writeln!(
                    blocks,
                    "p{} : block constant a : {ta} := {}; constant b : {tb} := {};
                       constant y : std_ulogic_vector({} downto 0) := {all}; begin end block;",
                    pairs.len(),
                    a.of(package, i),
                    b.of(package, j),
                    width - 1
                );
                pairs.push((i, j));
            }
        }
        let table = constants(&format!(
            "{head}entity top is end;
             architecture rtl of top is {declarations} {ONE} begin {blocks} end;"
        ));
        assert_eq!(table.len(), pairs.len());
        for ((i, j), want) in pairs.into_iter().zip(table) {
            let got = bits(&circuit, [("a", i), ("b", j)]);
            let want: Vec<_> = want.into_iter().map(Some).collect();
            let mut low = 0;
            for (e, _, width) in &self.results {
                let part = low..low + *width as usize;
                low = part.end;
                assert_eq!(
                    got[part.clone()],
                    want[part],
                    "{package:?}: {e} with a : {ta} = {i} and b : {tb} = {j}"
                );
            }
        }
    }
}

/// Checks `e`, an expression of `a` and `b`, for every value of both; `b` is never 0 when
/// `divides` is set.
fn check(e: &str, a: In, b: In, out: Out, width: u32, divides: bool) {
    let mut values = [a.all(), b.all()];
    if divides {
        values[1].remove(0);
    }
    Case {
        package: Package::Std,
        declarations: String::new(),
        results: vec![(e.to_owned(), out, width)],
        a,
        b,
        range: None,
        values,
    }
    .run();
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
            // The result has the range of `a` or that of the body, and both are `2 downto 0`.
            check(
                &format!("{f}(a, b)(1)"),
                a,
                Natural(2),
                Out::Logic,
                1,
                false,
            );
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
    // A weak value matches the strong one (IEEE 1076-2008 16.8.3).
    for e in ["std_match(a, \"H-L\")", "std_match(\"1-L\", a)"] {
        check(e, Vector(3), Logic, Out::Condition, 1, false);
    }
    check("a ?= \"1-0\"", Vector(3), Logic, Out::Logic, 1, false);
    check("a ?/= \"--1\"", Unsigned(3), Logic, Out::Logic, 1, false);
    // An ordinary relation has no wildcard.
    check("a = \"1-0\"", Vector(3), Logic, Out::Condition, 1, false);
    check("a /= \"1-0\"", Unsigned(3), Logic, Out::Condition, 1, false);
    check("a = 'Z'", Logic, Logic, Out::Condition, 1, false);
}

/// Checks the expressions in both packages of numbers, for the edges of the values. A divisor
/// is never 0. In `numeric_std` the `rem` of a natural number that needs more bits than the vector
/// has is an error: the body of that function (A.30) assigns a result of the length of the vector
/// to a longer variable (IEEE 1076-2008 10.6.2.2). The bodies of `mod` and of `numeric_bit` resize
/// it.
fn check_numbers(results: &[(String, Out, u32)], a: In, b: In) {
    let group = |ops: &[&str]| -> Vec<(String, Out, u32)> {
        let all = results.iter();
        let of = all.filter(|r| ops.iter().any(|op| r.0.contains(op)));
        of.cloned().collect()
    };
    let (divisions, remainders) = (group(&["/ b", "mod b"]), group(&["rem b"]));
    let mut others = results.to_vec();
    others.retain(|r| !divisions.contains(r) && !remainders.contains(r));
    for package in [Package::Std, Package::Bit] {
        let end = match (package, a, b) {
            (Package::Std, Natural(_), Unsigned(n)) => 1 << n,
            _ => u64::MAX,
        };
        for (results, from, end) in [
            (&divisions, 1, u64::MAX),
            (&remainders, 1, end),
            (&others, 0, u64::MAX),
        ] {
            let mut results = results.clone();
            if results.is_empty() {
                continue;
            }
            for (_, out, _) in &mut results {
                if matches!(out, Out::Logic) && package == Package::Bit {
                    *out = Out::Bit;
                }
            }
            let mut values = [a.edges(), b.edges()];
            values[0].retain(|&i| i < end);
            values[1].retain(|&j| j >= from);
            Case {
                package,
                declarations: String::new(),
                results,
                a,
                b,
                range: None,
                values,
            }
            .run();
        }
    }
}

/// The operators with the operands `l` and `r`, at least one of them a vector, where the
/// result of arithmetic has `n` bits.
fn operators(l: &str, r: &str, n: u32) -> Vec<(String, Out, u32)> {
    let mut all = Vec::new();
    for op in ["+", "-"] {
        all.push((format!("{l} {op} {r}"), Out::Number, n));
    }
    all.push((format!("{l} * {r}"), Out::Number, 2 * n));
    for f in ["minimum", "maximum"] {
        all.push((format!("{f}({l}, {r})"), Out::Number, n));
    }
    for op in ["=", "/=", "<", "<=", ">", ">="] {
        all.push((format!("{l} {op} {r}"), Out::Condition, 1));
        all.push((format!("{l} ?{op} {r}"), Out::Logic, 1));
    }
    all
}

fn quotients(l: &str, r: &str, n: u32) -> Vec<(String, Out, u32)> {
    ["/", "rem"]
        .iter()
        .map(|op| (format!("{l} {op} {r}"), Out::Number, n))
        .collect()
}

/// An integer operand is taken at the length of the vector by some operators and exactly by
/// others, and one that has as many bits as the vector has no room for a sign.
#[test]
fn every_operator_of_an_unsigned_number_and_an_integer_at_the_edges() {
    for (n, integer) in [
        (4, Natural(4)),
        (4, Natural(6)),
        (3, Natural(31)),
        (1, Natural(2)),
        (8, Natural(8)),
    ] {
        for (a, b) in [(Unsigned(n), integer), (integer, Unsigned(n))] {
            let mut all = operators("a", "b", n);
            all.extend(quotients("a", "b", n));
            all.push(("a mod b".to_owned(), Out::Number, n));
            check_numbers(&all, a, b);
        }
    }
}

#[test]
fn every_operator_of_a_signed_number_and_an_integer_at_the_edges() {
    for (n, integer) in [
        (4, Integer(4)),
        (4, Integer(5)),
        (4, Integer(7)),
        (3, Integer(32)),
        (4, Natural(3)),
        (4, Natural(4)),
        (8, Natural(8)),
        (4, Natural(31)),
        (1, Integer(2)),
        (1, Natural(1)),
    ] {
        let mut all = operators("a", "b", n);
        check_numbers(&all, integer, Signed(n));
        all.extend(quotients("a", "b", n));
        check_numbers(&all, Signed(n), integer);
    }
    check_numbers(&quotients("a", "b", 4), Signed(4), Signed(4));
    check_numbers(&quotients("a", "b", 4)[..1], Signed(4), Signed(3));
    check_numbers(&quotients("a", "b", 3)[1..], Signed(5), Signed(3));
}

#[test]
fn a_signed_number_and_a_constant_that_needs_the_whole_width() {
    for (n, constants) in [
        (
            8,
            &[0, 1, 127, 128, 129, 200, 255, 256, -1, -127, -128, -129][..],
        ),
        (4, &[7, 8, 9, 15, 16, -7, -8, -9]),
        (1, &[1, -1, 2]),
    ] {
        for &c in constants {
            let c_text = format!("({c})");
            let mut all = operators("a", &c_text, n);
            if c != 0 {
                all.extend(quotients("a", &c_text, n));
            }
            all.extend(operators(&c_text, "a", n));
            check_numbers(&all, Signed(n), Logic);
        }
    }
}

#[test]
fn every_shift_by_any_number_of_places() {
    let counts = [-9, -4, -3, -1, 0, 1, 3, 4, 9];
    for n in [1, 4] {
        let shifts = |ops: &[&str], out: Out| -> Vec<(String, Out, u32)> {
            let pairs = ops.iter().flat_map(|op| counts.map(|c| (*op, c)));
            pairs
                .map(|(op, c)| (format!("a {op} ({c})"), out, n))
                .collect()
        };
        let mut all = shifts(&["sll", "srl", "sla", "sra", "rol", "ror"], Out::Number);
        for f in ["shift_left", "shift_right", "rotate_left", "rotate_right"] {
            for c in counts.iter().filter(|c| **c >= 0) {
                all.push((format!("{f}(a, {c})"), Out::Number, n));
            }
        }
        check_numbers(&all, Unsigned(n), Logic);
        check_numbers(&all, Signed(n), Logic);
        for (a, out) in [(Vector(n), Out::Vector), (BitVector(n), Out::BitVector)] {
            Case {
                package: Package::Std,
                declarations: String::new(),
                results: shifts(&["sll", "srl", "rol", "ror"], out),
                a,
                b: Logic,
                range: None,
                values: [a.all(), vec![0]],
            }
            .run();
        }
    }
    let by_input: Vec<_> = ["sll", "srl", "sla", "sra"]
        .iter()
        .map(|op| (format!("a {op} b"), Out::Number, 4))
        .collect();
    check_numbers(&by_input, Unsigned(4), Natural(4));
    check_numbers(&by_input, Signed(4), Natural(4));
}

/// The index range of a result of a function.
#[derive(Clone, Copy, Debug)]
enum Indexes {
    /// `1 to n`
    Up,
    /// `n - 1 downto 0`
    Down,
    /// `0 to n - 1`
    Zero,
    /// That of the operand `a`.
    Own,
}

/// Checks each element and the first two elements of the function calls `calls`, of `a` with 3
/// elements, for some index ranges of `a`.
fn check_parts(package: Package, calls: &[(&str, Indexes)], a: In, b: In) {
    let bits = matches!(a, BitVector(_)) || package == Package::Bit;
    for (range, own, own_down) in [
        ("0 to 2", [0, 1, 2], false),
        ("2 downto 0", [2, 1, 0], true),
        ("1 to 3", [1, 2, 3], false),
        ("7 downto 5", [7, 6, 5], true),
        ("5 to 7", [5, 6, 7], false),
    ] {
        let mut results = Vec::new();
        for (call, indexes) in calls {
            let (places, down) = match indexes {
                Indexes::Up => ([1, 2, 3], false),
                Indexes::Down => ([2, 1, 0], true),
                Indexes::Zero => ([0, 1, 2], false),
                Indexes::Own => (own, own_down),
            };
            let of_bit = bits && !call.starts_with("to_");
            let (element, two) = match a {
                Unsigned(_) | Signed(_) if of_bit => (Out::Bit, Out::Number),
                Unsigned(_) | Signed(_) => (Out::Logic, Out::Number),
                _ if of_bit => (Out::Bit, Out::BitVector),
                _ => (Out::Logic, Out::Vector),
            };
            results.extend(places.map(|i| (format!("{call}({i})"), element, 1)));
            let to = if down { "downto" } else { "to" };
            results.push((format!("{call}({} {to} {})", places[0], places[1]), two, 2));
        }
        Case {
            package,
            declarations: String::new(),
            results,
            a,
            b,
            range: Some(range),
            values: [vec![1, 3, 4, 6], vec![0, b.all().pop().unwrap()]],
        }
        .run();
    }
}

const LOGICAL: [&str; 6] = [
    "\"and\"(a, b)",
    "\"or\"(a, b)",
    "\"nand\"(a, b)",
    "\"nor\"(b, a)",
    "\"xor\"(b, a)",
    "\"xnor\"(a, b)",
];

fn all_of(calls: &[&'static str], indexes: Indexes) -> Vec<(&'static str, Indexes)> {
    calls.iter().map(|c| (*c, indexes)).collect()
}

#[test]
fn a_part_of_a_result_of_std_logic_1164_counts_from_the_range_of_its_body() {
    use Indexes::{Down, Own, Up, Zero};
    let strength = ["to_x01(a)", "to_x01z(a)", "to_ux01(a)"];
    let mut calls = all_of(&LOGICAL, Up);
    calls.extend(all_of(&strength, Up));
    calls.extend(all_of(
        &[
            "\"not\"(a)",
            "\"sll\"(a, 0)",
            "\"srl\"(a, 1)",
            "\"rol\"(a, 0)",
            "\"ror\"(a, 1)",
        ],
        Up,
    ));
    calls.push(("to_01(a)", Down));
    calls.push(("to_stdulogicvector(to_bitvector(a))", Down));
    calls.push(("to_stdlogicvector(a)", Down));
    check_parts(Package::Std, &calls, Vector(3), Vector(3));
    check_parts(Package::Std, &all_of(&LOGICAL, Up), Vector(3), Logic);
    check_parts(Package::Std, &[("\"&\"(a, b)", Zero)], Vector(3), Logic);

    let mut calls = all_of(&strength, Up);
    calls.push(("to_01(a)", Down));
    calls.push(("to_stdulogicvector(a)", Down));
    // The predefined operators give the index range of the left operand (IEEE 1076-2008 9.2.2,
    // 9.2.4).
    calls.extend(all_of(
        &[
            "\"not\"(a)",
            "\"sll\"(a, 1)",
            "\"srl\"(a, 0)",
            "\"rol\"(a, 1)",
            "\"ror\"(a, 0)",
        ],
        Own,
    ));
    calls.extend(all_of(&["\"and\"(a, b)", "\"xnor\"(a, b)"], Own));
    check_parts(Package::Std, &calls, BitVector(3), BitVector(3));
}

#[test]
fn a_part_of_a_result_of_a_package_of_numbers_counts_from_the_range_of_its_body() {
    use Indexes::{Down, Own};
    let down = [
        "\"not\"(a)",
        "\"+\"(a, b)",
        "\"-\"(a, 1)",
        "\"/\"(a, 1)",
        "\"rem\"(a, 3)",
        "resize(a, 3)",
        "minimum(a, b)",
        "maximum(a, 2)",
        "shift_left(a, 0)",
        "shift_left(a, 1)",
        "rotate_left(a, 0)",
        "rotate_right(a, 1)",
        "\"sll\"(a, 0)",
        "\"srl\"(a, 0)",
        "\"rol\"(a, 0)",
        "\"ror\"(a, 1)",
        "\"sla\"(a, 0)",
        "\"sla\"(a, -1)",
        "\"sra\"(a, 1)",
        "\"sra\"(a, -1)",
        "shift_right(a, 1)",
    ];
    for package in [Package::Std, Package::Bit] {
        let mut calls = all_of(&down, Down);
        calls.extend(all_of(&LOGICAL, Down));
        for (a, itself) in [(Unsigned(3), Down), (Signed(3), Own)] {
            let mut calls = calls.clone();
            // A shift by nothing gives the operand itself where the sign is copied.
            calls.extend(all_of(&["shift_right(a, 0)", "\"sra\"(a, 0)"], itself));
            if matches!(a, Signed(_)) {
                calls.extend(all_of(&["\"-\"(a)", "\"abs\"(a)"], Down));
            }
            if package == Package::Std {
                calls.push(("to_01(a)", Down));
                calls.extend(all_of(
                    &["to_x01(a)", "to_x01z(a)", "to_ux01(a)"],
                    Indexes::Up,
                ));
            }
            check_parts(package, &calls, a, a);
        }
    }
    check_parts(
        Package::Std,
        &all_of(&LOGICAL, Indexes::Up),
        Unsigned(3),
        Logic,
    );
    check_parts(
        Package::Std,
        &all_of(&LOGICAL, Indexes::Up),
        Signed(3),
        Logic,
    );
}

/// Every element of a constant keeps its value in a concatenation, an aggregate, a slice and a
/// conversion.
#[test]
fn a_metavalue_beside_a_driven_bit_is_compared_as_the_value_it_is() {
    let e = |e: &str, a: In, out: Out| check(e, a, Logic, out, 1, false);
    for a in [Vector(3), Unsigned(3), Signed(3)] {
        for value in [
            "b & \"--\"",
            "\"-\" & b & '1'",
            "(b, '-', '-')",
            "('-', '0', b)",
        ] {
            e(&format!("std_match(a, {value})"), a, Out::Condition);
            e(&format!("std_match({value}, a)"), a, Out::Condition);
            e(&format!("a ?= ({value})"), a, Out::Logic);
            e(&format!("a ?/= ({value})"), a, Out::Logic);
            e(&format!("a = ({value})"), a, Out::Condition);
            e(&format!("a /= ({value})"), a, Out::Condition);
        }
        e("std_match(a, \"---\")", a, Out::Condition);
        e("std_match(a, \"1-0\")", a, Out::Condition);
        e("a ?= \"1-0\"", a, Out::Logic);
    }
    let a = Vector(3);
    e("(a & '-') = (a & 'Z')", a, Out::Condition);
    e("std_match(a & '-', \"1-01\")", a, Out::Condition);
    e("std_match(a & b, \"-1-0\")", a, Out::Condition);
    e("(a & 'X') /= (b & \"000\")", a, Out::Condition);
    e("to_integer(unsigned(a & '-')) = 0", a, Out::Condition);
    e("(a ?= \"1--\") = b", a, Out::Condition);
    e("(a & 'L') = (b & \"00H\")", a, Out::Condition);
    e("unsigned(a & '-') = 3", a, Out::Condition);
    e("unsigned(a & '-') /= 3", a, Out::Condition);
}

/// The conditions that `call` of `value`, which has the bit `b` in it, equals its result for
/// `b = '1'`, and that it equals that result with `'0'` and `'1'` for the weak values.
fn compared(ty: &str, value: &str, call: &dyn Fn(&str) -> String) -> [(String, Out, u32); 2] {
    let of = |value: &str| {
        let e = format!("({})", call(&format!("{ty}'({value})")));
        if ty == "std_ulogic_vector" {
            e
        } else {
            format!("std_ulogic_vector{e}")
        }
    };
    let (e, one) = (of(value), of(&value.replace('b', "'1'")));
    [one.clone(), format!("to_x01({one})")].map(|c| (format!("{e} = {c}"), Out::Condition, 1))
}

fn check_compared(results: Vec<(String, Out, u32)>) {
    Case {
        package: Package::Std,
        declarations: String::new(),
        results,
        a: Logic,
        b: Logic,
        range: None,
        values: [vec![0], Logic.all()],
    }
    .run();
}

/// The shifts, the rotations and `resize` copy the elements, so an `'H'` stays an `'H'` and does
/// not equal `'1'`.
#[test]
fn a_moved_weak_value_or_metavalue_is_compared_as_the_value_it_is() {
    let operators = ["sll", "srl", "rol", "ror"];
    let mut calls: Vec<(&str, String)> = Vec::new();
    for n in [-4, -2, -1, 0, 1, 2, 3, 5] {
        for name in operators {
            calls.push(("std_ulogic_vector", format!("\"{name}\"(@, {n})")));
        }
        for ty in ["unsigned", "signed"] {
            for name in operators.into_iter().chain(["sla", "sra"]) {
                calls.push((ty, format!("\"{name}\"(@, {n})")));
            }
            if n >= 0 {
                for name in ["shift_left", "shift_right", "rotate_left", "rotate_right"] {
                    calls.push((ty, format!("{name}(@, {n})")));
                }
                calls.push((ty, format!("resize(@, {})", n + 1)));
                calls.push((ty, format!("resize(shift_left(@, 1), {})", n + 1)));
            }
        }
    }
    for value in ["b & \"HH\"", "'L' & b & 'H'", "\"HL\" & b"] {
        let results = calls
            .iter()
            .flat_map(|(ty, call)| compared(ty, value, &|a| call.replace('@', a)));
        check_compared(results.collect());
    }
    // A `'-'` matches any value, so the match says where the driven bit is.
    for value in ["'-' & b & '-'", "\"--\" & b"] {
        let results = calls.iter().flat_map(|(ty, call)| {
            ['0', '1'].map(|bit| {
                let of = |value: &str| call.replace('@', &format!("{ty}'({value})"));
                let other = value.replace('b', "'1'").replace('-', &bit.to_string());
                let e = format!("std_match({}, {})", of(value), of(&other));
                (e, Out::Condition, 1)
            })
        });
        check_compared(results.collect());
    }
    // A metavalue is only equal to itself, and not to a driven bit, so the relations say where it
    // and the driven bit are.
    for value in ["\"-X\" & b", "'X' & b & 'W'", "b & \"U-\""] {
        let results = calls.iter().flat_map(|(ty, call)| {
            let e = call.replace('@', &format!("{ty}'({value})"));
            // `resize` is the one that gives another length.
            let length = call
                .rsplit_once(", ")
                .filter(|_| call.starts_with("resize"));
            let length = length.map_or(3, |(_, n)| n.trim_end_matches(')').parse().unwrap());
            (0..length).flat_map(move |i| {
                let at = format!("at(std_ulogic_vector({e}), {length}, {i})");
                ["'X'", "'-'", "'W'", "'U'", "'1'"]
                    .map(|other| (format!("{at} = {other}"), Out::Condition, 1))
            })
        });
        Case {
            package: Package::Std,
            declarations: "function at(x : std_ulogic_vector; n, i : natural) return std_ulogic is
                  variable y : std_ulogic_vector(n - 1 downto 0) := x;
                begin return y(i); end;"
                .to_owned(),
            results: results.collect(),
            a: Logic,
            b: Logic,
            range: None,
            values: [vec![0], Logic.all()],
        }
        .run();
    }
}

/// Every other operation reads a weak value as `'0'` or `'1'` and gives no weak value.
#[test]
fn the_result_for_a_weak_value_has_no_weak_value() {
    let logical = [
        "not @",
        "@ and \"110\"",
        "@ or \"010\"",
        "@ xor \"011\"",
        "@ nand \"110\"",
        "@ nor \"010\"",
        "@ xnor \"011\"",
        "@ and '1'",
        "'0' or @",
    ];
    let unsigned = [
        "@ + 1",
        "@ - \"001\"",
        "@ * \"11\"",
        "@ / 2",
        "7 / (@ or \"001\")",
        "@ rem 3",
        "@ mod 3",
    ];
    let signed = [
        "@ + 1",
        "@ - \"001\"",
        "@ * \"11\"",
        "@ / 2",
        "@ rem 3",
        "-@",
        "abs @",
    ];
    for value in ["b & \"HH\"", "'L' & b & 'H'", "\"HL\" & b"] {
        let mut results = Vec::new();
        for (ty, own) in [
            ("std_ulogic_vector", &[][..]),
            ("unsigned", &unsigned[..]),
            ("signed", &signed[..]),
        ] {
            for call in logical.iter().chain(own) {
                results.extend(compared(ty, value, &|a| call.replace('@', a)));
            }
            for op in ["and", "or", "xor", "nand", "nor", "xnor"] {
                let e = format!("({op} {ty}'({value})) = '1'");
                results.push((e, Out::Condition, 1));
            }
        }
        results.push((
            format!("to_integer(unsigned'({value})) = 7"),
            Out::Condition,
            1,
        ));
        results.push((
            format!("to_integer(signed'({value})) = -1"),
            Out::Condition,
            1,
        ));
        check_compared(results);
    }
}

/// Checks expressions of two values together, for every value of both.
fn check_direct(results: &[(&str, Out, u32)], a: In, b: In) {
    let divides = results
        .iter()
        .any(|r| r.0.contains("mod") || r.0.contains("rem"));
    let mut values = [a.all(), b.all()];
    if divides {
        values[1].retain(|&j| j != 0);
    }
    Case {
        package: Package::Std,
        declarations: String::new(),
        results: results
            .iter()
            .map(|(e, out, width)| ((*e).to_owned(), *out, *width))
            .collect(),
        a,
        b,
        range: None,
        values,
    }
    .run();
}

/// A negative count shifts the other way, whatever its size is.
#[test]
fn a_shift_by_a_number_of_either_sign() {
    for (a, out) in [
        (Unsigned(4), Out::Number),
        (Signed(4), Out::Number),
        (Vector(4), Out::Vector),
        (BitVector(4), Out::BitVector),
    ] {
        let numeric = matches!(out, Out::Number);
        let mut results = vec![("a sll b", out, 4), ("a srl b", out, 4)];
        if numeric {
            results.extend([("a sla b", out, 4), ("a sra b", out, 4)]);
        }
        check_direct(&results, a, Integer(5));
    }
}

#[test]
fn a_rotation_by_a_number_that_is_not_static() {
    for n in [3, 4] {
        for (a, out) in [(Unsigned(n), Out::Number), (Signed(n), Out::Number)] {
            let results = [
                ("rotate_left(a, b)", out, n),
                ("rotate_right(a, b)", out, n),
                ("a rol b", out, n),
                ("a ror b", out, n),
            ];
            check_direct(&results, a, Natural(4));
        }
        for (a, out) in [(Vector(n), Out::Vector), (BitVector(n), Out::BitVector)] {
            check_direct(&[("a rol b", out, n), ("a ror b", out, n)], a, Integer(4));
        }
    }
}

/// `mod` has the sign of the right operand and `rem` that of the left (IEEE 1076-2008, 9.2.7).
#[test]
fn the_modulus_has_the_sign_of_the_divisor() {
    let integer = [("a mod b", Out::Integer, 6), ("a rem b", Out::Integer, 6)];
    check_direct(&integer, Integer(4), Integer(4));
    check_direct(&integer, Integer(4), Natural(3));
    check_direct(&integer, Natural(3), Integer(4));
    for (n, m) in [(4, 4), (3, 4), (4, 3)] {
        check_direct(&[("a mod b", Out::Number, m)], Signed(n), Signed(m));
    }
}

#[test]
fn a_power_of_two_and_a_test_for_a_metavalue() {
    check_direct(&[("2 ** b", Out::Integer, 17)], Logic, Natural(4));
    for a in [Vector(3), Unsigned(3), Signed(3), Logic] {
        check_direct(&[("is_x(a)", Out::Condition, 1)], a, Logic);
    }
}

/// A strength conversion gives `'X'` for a metavalue, but `to_x01z` keeps a `'Z'` and `to_ux01`
/// a `'U'`, and a weak value beside one is a strong one.
#[test]
fn a_strength_conversion_maps_each_element() {
    let vector = |e: &str| format!("std_ulogic_vector'({e})");
    let mut results = Vec::new();
    for f in ["to_x01", "to_x01z", "to_ux01"] {
        let of = |e: &str| format!("{f}({})", vector(e));
        for (i, one) in [(1, "'1'"), (1, "'0'"), (2, "'1'"), (3, "'0'")] {
            for rest in ["\"H-\"", "\"LZ\"", "\"1U\"", "\"HW\""] {
                let e = format!("{}({i}) = {one}", of(&format!("b & {rest}")));
                results.push((e, Out::Condition, 1));
            }
        }
        // Another metavalue than the operand has.
        for (from, to) in [('-', '-'), ('W', 'W'), ('Z', 'Z'), ('U', 'U'), ('-', 'Z')] {
            let changes = !(f == "to_x01z" && from == 'Z' || f == "to_ux01" && from == 'U');
            if changes || from != to {
                let other = vector(&format!("b & '{to}'"));
                let e = format!("{} = {other}", of(&format!("b & '{from}'")));
                results.push((e, Out::Condition, 1));
            }
        }
    }
    check_compared(results);
}
