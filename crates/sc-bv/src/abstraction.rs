//! Abstraction and refinement of multiplication, division and remainder.
//!
//! A wide `Mul`, `Udiv` or `Urem` is not bit-blasted at first: its result gets fresh bits. The
//! solver runs, the operands and the result are read from the model, and when the result is not
//! the value of the operator, a lemma that the model violates is added: first the general lemmas
//! about the operator (signs, powers of 2, zero, one, parity, bounds), then an instance for the
//! values of the operands, and when the instances are used up the operator itself. An answer of
//! unsatisfiable under the abstraction is unsatisfiable; a model in which every abstracted
//! operator has its value is a model.
//!
//! This is a port of `src/solver/abstract/abstraction_lemmas.cpp` and `abstraction_module.cpp` of
//! Bitwuzla 0.9.1 (MIT, see `LICENSE-BITWUZLA`), after Niemetz, Preiner and Zohar, "Scalable
//! Bit-Blasting with Abstractions", CAV 2024.
//!
//! A lemma is written once, as text in the syntax of SMT-LIB over the names `x`, `s` and `t` (the
//! operands and the result), and is run on values to see whether a model violates it, and on
//! terms to add it. The lemmas are not proved by the solver: a wrong lemma would make a wrong
//! answer of unsatisfiable. Each is checked for all operands of the widths 1 to 6 by the tests
//! and for structured operands of wide widths.

use std::sync::LazyLock;

use crate::aig::{Aig, Edge, TRUE};
use crate::blast::Blaster;
use crate::eval::apply;
use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// One step of the text of a lemma, with operands as positions of earlier steps.
#[derive(Clone, Copy, Debug)]
enum Step {
    X,
    S,
    T,
    /// The constant of the instance: a power of 2, or the negation of one.
    C,
    /// The exponent of the constant, as a value of the width of the operands.
    K,
    /// 0, 1 or all ones (-1).
    Lit(i8),
    Un(Op, usize),
    Bin(Op, usize, usize),
}

/// The operations that a lemma needs, on values or on terms.
trait Alg {
    type V: Clone;
    fn lit(&mut self, width: u32, v: i8) -> Self::V;
    fn un(&mut self, op: Op, a: &Self::V) -> Self::V;
    fn bin(&mut self, op: Op, a: &Self::V, b: &Self::V) -> Self::V;
}

struct Values;

impl Alg for Values {
    type V = Bv;

    fn lit(&mut self, width: u32, v: i8) -> Bv {
        match v {
            -1 => Bv::ones(width),
            v => Bv::from_u64(width, u64::from(v.unsigned_abs())),
        }
    }

    fn un(&mut self, op: Op, a: &Bv) -> Bv {
        apply(op, a.width(), 0, &[a])
    }

    fn bin(&mut self, op: Op, a: &Bv, b: &Bv) -> Bv {
        apply(op, a.width(), 0, &[a, b])
    }
}

/// Terms without rewriting, in the operators that the circuits know: the rewriter could make a
/// new product of a part of an operand, which would be abstracted in turn and be wrong at the
/// value that the lemma is checked for.
struct Terms<'a>(&'a mut Arena);

impl Terms<'_> {
    fn node(&mut self, op: Op, a: TermId, b: TermId) -> TermId {
        let w = match op {
            Op::Eq | Op::Ult => 1,
            _ => self.0.width(a),
        };
        self.0.intern(op, w, [a.0, b.0, 0])
    }

    fn not(&mut self, a: TermId) -> TermId {
        let w = self.0.width(a);
        self.0.intern(Op::Not, w, [a.0, 0, 0])
    }

    fn neg(&mut self, a: TermId) -> TermId {
        let (n, one) = (self.not(a), self.lit(self.0.width(a), 1));
        self.node(Op::Add, n, one)
    }
}

impl Alg for Terms<'_> {
    type V = TermId;

    fn lit(&mut self, width: u32, v: i8) -> TermId {
        self.0.constant(&Values.lit(width, v))
    }

    fn un(&mut self, op: Op, a: &TermId) -> TermId {
        match op {
            Op::Not => self.not(*a),
            Op::Neg => self.neg(*a),
            op => unreachable!("{op:?} is not a lemma operator"),
        }
    }

    fn bin(&mut self, op: Op, a: &TermId, b: &TermId) -> TermId {
        match op {
            Op::Or => {
                let (p, q) = (self.not(*a), self.not(*b));
                let n = self.node(Op::And, p, q);
                self.not(n)
            }
            Op::Sub => {
                let n = self.neg(*b);
                self.node(Op::Add, *a, n)
            }
            Op::And | Op::Xor | Op::Add | Op::Shl | Op::Lshr | Op::Eq | Op::Ult => {
                self.node(op, *a, *b)
            }
            op => unreachable!("{op:?} is not a lemma operator"),
        }
    }
}

/// The text of a lemma as steps; the last step is the lemma.
struct Prog(Vec<Step>);

impl Prog {
    fn parse(src: &str) -> Self {
        let spaced = src.replace('(', " ( ").replace(')', " ) ");
        let tokens: Vec<&str> = spaced.split_whitespace().collect();
        let mut p = Self(Vec::new());
        let mut at = 0;
        p.expr(&tokens, &mut at);
        assert_eq!(at, tokens.len(), "lemma `{src}`: text after the lemma");
        p
    }

    fn push(&mut self, s: Step) -> usize {
        self.0.push(s);
        self.0.len() - 1
    }

    fn expr(&mut self, tokens: &[&str], at: &mut usize) -> usize {
        let tok = tokens[*at];
        *at += 1;
        if tok != "(" {
            return self.push(match tok {
                "x" => Step::X,
                "s" => Step::S,
                "t" => Step::T,
                "c" => Step::C,
                "k" => Step::K,
                "0" => Step::Lit(0),
                "1" => Step::Lit(1),
                "-1" => Step::Lit(-1),
                _ => panic!("lemma: unknown name {tok}"),
            });
        }
        let name = tokens[*at];
        *at += 1;
        let mut args = Vec::new();
        while tokens[*at] != ")" {
            args.push(self.expr(tokens, at));
        }
        *at += 1;
        let (a, b) = (args[0], args.get(1).copied().unwrap_or(0));
        match name {
            "bvnot" | "not" => self.push(Step::Un(Op::Not, a)),
            "bvneg" => self.push(Step::Un(Op::Neg, a)),
            "bvand" | "and" => self.push(Step::Bin(Op::And, a, b)),
            "bvor" | "or" => self.push(Step::Bin(Op::Or, a, b)),
            "bvxor" => self.push(Step::Bin(Op::Xor, a, b)),
            "bvadd" => self.push(Step::Bin(Op::Add, a, b)),
            "bvsub" => self.push(Step::Bin(Op::Sub, a, b)),
            "bvshl" => self.push(Step::Bin(Op::Shl, a, b)),
            "bvlshr" => self.push(Step::Bin(Op::Lshr, a, b)),
            "bvult" => self.push(Step::Bin(Op::Ult, a, b)),
            "=" => self.push(Step::Bin(Op::Eq, a, b)),
            "distinct" => {
                let e = self.push(Step::Bin(Op::Eq, a, b));
                self.push(Step::Un(Op::Not, e))
            }
            "bvule" => {
                let l = self.push(Step::Bin(Op::Ult, b, a));
                self.push(Step::Un(Op::Not, l))
            }
            "bvuge" => {
                let l = self.push(Step::Bin(Op::Ult, a, b));
                self.push(Step::Un(Op::Not, l))
            }
            "=>" => {
                let n = self.push(Step::Un(Op::Not, a));
                self.push(Step::Bin(Op::Or, n, b))
            }
            _ => panic!("lemma: unknown operator {name}"),
        }
    }

    fn run<A: Alg>(
        &self,
        alg: &mut A,
        width: u32,
        xst: [&A::V; 3],
        ck: Option<(&A::V, &A::V)>,
    ) -> A::V {
        let mut v: Vec<A::V> = Vec::with_capacity(self.0.len());
        for &st in &self.0 {
            let r = match st {
                Step::X => xst[0].clone(),
                Step::S => xst[1].clone(),
                Step::T => xst[2].clone(),
                Step::C => ck.map_or_else(
                    || unreachable!("an instance with a constant"),
                    |c| c.0.clone(),
                ),
                Step::K => ck.map_or_else(
                    || unreachable!("an instance with a constant"),
                    |c| c.1.clone(),
                ),
                Step::Lit(l) => alg.lit(width, l),
                Step::Un(op, a) => alg.un(op, &v[a]),
                Step::Bin(op, a, b) => alg.bin(op, &v[a], &v[b]),
            };
            v.push(r);
        }
        v.pop()
            .unwrap_or_else(|| unreachable!("a lemma has a step"))
    }
}

/// Where the constant of an instance comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// Holds for all values of the operands.
    General,
    /// For a value of operand `x` (`first`) or `s` that is a power of 2: the instance is about
    /// that value.
    PowerOf2 { first: bool },
    /// The same for the negation of a power of 2.
    NegPowerOf2,
}

/// A lemma of one operator.
pub struct Lemma {
    /// The name of the lemma in Bitwuzla.
    pub name: &'static str,
    /// The smallest width for which the lemma holds for all values.
    pub min_width: u32,
    kind: Kind,
    prog: Prog,
}

/// The constants of the instance of a lemma for the values of the operands.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Instance(Option<(Bv, Bv)>);

impl Lemma {
    /// The instance of the lemma for the values of the operands, or `None` when the lemma says
    /// nothing about them.
    #[must_use]
    pub fn instance(&self, vx: &Bv, vs: &Bv) -> Option<Instance> {
        let constant = |v: &Bv, neg: bool| {
            let m = if neg { v.neg() } else { v.clone() };
            let min = Bv::one_hot(v.width(), v.width() - 1);
            let k = m.log2().filter(|_| !(neg && *v == min))?;
            Some(Instance(Some((
                v.clone(),
                Bv::from_u64(v.width(), u64::from(k)),
            ))))
        };
        match self.kind {
            Kind::General => Some(Instance(None)),
            Kind::PowerOf2 { first } => constant(if first { vx } else { vs }, false),
            Kind::NegPowerOf2 => constant(vx, true),
        }
    }

    /// True when the lemma holds for these values; true also when it says nothing about them.
    #[must_use]
    pub fn holds(&self, vx: &Bv, vs: &Bv, vt: &Bv) -> bool {
        self.instance(vx, vs)
            .is_none_or(|i| self.holds_in(&i, vx, vs, vt))
    }

    /// True when the instance holds for these values.
    #[must_use]
    pub fn holds_in(&self, i: &Instance, vx: &Bv, vs: &Bv, vt: &Bv) -> bool {
        let ck = i.0.as_ref().map(|(c, k)| (c, k));
        self.prog
            .run(&mut Values, vx.width(), [vx, vs, vt], ck)
            .is_one()
    }

    /// The lemma on terms.
    pub fn term(&self, i: &Instance, a: &mut Arena, x: TermId, s: TermId, t: TermId) -> TermId {
        let w = a.width(x);
        let ck = i.0.as_ref().map(|(c, k)| (a.constant(c), a.constant(k)));
        let ck = ck.as_ref().map(|(c, k)| (c, k));
        self.prog.run(&mut Terms(a), w, [&x, &s, &t], ck)
    }
}

fn table(src: &[(&'static str, u32, Kind, &'static str)]) -> Vec<Lemma> {
    src.iter()
        .map(|&(name, min_width, kind, text)| Lemma {
            name,
            min_width,
            kind,
            prog: Prog::parse(text),
        })
        .collect()
}

use Kind::{General as G, NegPowerOf2 as NP, PowerOf2 as P};

/// The lemmas of `Mul`, in the order in which they are tried. The operator is commutative: each
/// lemma is tried for both orders of the operands.
static MUL: LazyLock<Vec<Lemma>> = LazyLock::new(|| {
    table(&[
        (
            "MUL_POW2",
            1,
            P { first: true },
            "(=> (= x c) (= t (bvshl s k)))",
        ),
        (
            "MUL_NEG_POW2",
            1,
            NP,
            "(=> (= x c) (= t (bvshl (bvneg s) k)))",
        ),
        ("MUL_IC", 1, G, "(= (bvand (bvor (bvneg s) s) t) t)"),
        ("MUL_ODD", 1, G, "(= (bvand t 1) (bvand (bvand x s) 1))"),
        (
            "MUL_REF1",
            2,
            G,
            "(distinct s (bvnot (bvor t (bvand 1 (bvor x s)))))",
        ),
        (
            "MUL_REF3",
            2,
            G,
            "(distinct (bvand x t) (bvor s (bvnot t)))",
        ),
        (
            "MUL_REFN3",
            2,
            G,
            "(distinct t (bvshl (bvor s 1) (bvshl t x)))",
        ),
        ("MUL_REFN4", 1, G, "(= s (bvshl s (bvand x (bvlshr 1 t))))"),
        (
            "MUL_REFN5",
            3,
            G,
            "(bvuge t (bvand 1 (bvlshr (bvand x s) 1)))",
        ),
        (
            "MUL_REFN6",
            1,
            G,
            "(distinct x (bvxor 1 (bvshl x (bvxor s t))))",
        ),
        (
            "MUL_REF14",
            2,
            G,
            "(distinct t (bvor 1 (bvnot (bvxor x s))))",
        ),
        (
            "MUL_REF15",
            2,
            G,
            "(distinct t (bvor (bvnot 1) (bvxor x s)))",
        ),
        (
            "MUL_REFN9",
            1,
            G,
            "(distinct x (bvsub (bvshl x (bvadd s t)) 1))",
        ),
        (
            "MUL_REF18",
            1,
            G,
            "(distinct x (bvsub 1 (bvshl x (bvsub s t))))",
        ),
        (
            "MUL_REFN11",
            1,
            G,
            "(distinct s (bvadd 1 (bvshl s (bvsub t x))))",
        ),
        (
            "MUL_REFN12",
            1,
            G,
            "(distinct s (bvsub 1 (bvshl s (bvsub t x))))",
        ),
        (
            "MUL_REFN13",
            1,
            G,
            "(distinct s (bvadd 1 (bvshl s (bvsub x t))))",
        ),
        ("MUL_REF13", 2, G, "(distinct t (bvor 1 (bvadd x s)))"),
        (
            "MUL_REF12",
            1,
            G,
            "(distinct x (bvnot (bvshl x (bvadd s t))))",
        ),
    ])
});

/// The lemmas of `Udiv`: `x` is the dividend, `s` the divisor and `t` the quotient.
static UDIV: LazyLock<Vec<Lemma>> = LazyLock::new(|| {
    table(&[
        (
            "UDIV_POW2",
            1,
            P { first: false },
            "(=> (= s c) (= t (bvlshr x k)))",
        ),
        ("UDIV_REF1", 1, G, "(=> (= s 1) (= t x))"),
        (
            "UDIV_REF2",
            1,
            G,
            "(=> (and (= s x) (distinct s 0)) (= t 1))",
        ),
        ("UDIV_REF3", 1, G, "(=> (= s 0) (= t -1))"),
        (
            "UDIV_REF4",
            1,
            G,
            "(=> (and (= x 0) (distinct s 0)) (= t 0))",
        ),
        ("UDIV_REF5", 1, G, "(=> (distinct s 0) (bvule t x))"),
        (
            "UDIV_REF6",
            1,
            G,
            "(=> (and (= s -1) (distinct x -1)) (= t 0))",
        ),
        (
            "UDIV_REF7",
            1,
            G,
            "(bvuge x (bvneg (bvand (bvneg s) (bvneg t))))",
        ),
        ("UDIV_REF8", 1, G, "(bvuge (bvneg (bvor s 1)) t)"),
        (
            "UDIV_REF9",
            1,
            G,
            "(distinct t (bvneg (bvand s (bvnot x))))",
        ),
        (
            "UDIV_REF10",
            1,
            G,
            "(distinct (bvor s t) (bvand x (bvnot 1)))",
        ),
        (
            "UDIV_REF11",
            1,
            G,
            "(distinct (bvor s 1) (bvand x (bvnot t)))",
        ),
        (
            "UDIV_REF12",
            1,
            G,
            "(bvuge (bvand x (bvneg t)) (bvand s t))",
        ),
        ("UDIV_REF13", 1, G, "(bvuge s (bvlshr x t))"),
        (
            "UDIV_REF14",
            1,
            G,
            "(bvuge x (bvshl (bvlshr s (bvshl s t)) 1))",
        ),
        (
            "UDIV_REF15",
            1,
            G,
            "(bvuge x (bvlshr (bvshl t 1) (bvshl t s)))",
        ),
        ("UDIV_REF16", 1, G, "(bvuge t (bvshl (bvlshr x s) 1))"),
        (
            "UDIV_REF17",
            1,
            G,
            "(bvuge x (bvand (bvor x t) (bvshl s 1)))",
        ),
        (
            "UDIV_REF18",
            1,
            G,
            "(bvuge x (bvand (bvor x s) (bvshl t 1)))",
        ),
        ("UDIV_REF19", 1, G, "(distinct (bvlshr x t) (bvor s t))"),
        (
            "UDIV_REF20",
            1,
            G,
            "(distinct s (bvnot (bvlshr s (bvlshr t 1))))",
        ),
        (
            "UDIV_REF21",
            2,
            G,
            "(distinct x (bvnot (bvand x (bvshl t 1))))",
        ),
        ("UDIV_REF23", 1, G, "(bvuge t (bvlshr (bvshl x 1) s))"),
        ("UDIV_REF24", 1, G, "(bvuge x (bvshl s (bvnot (bvor x t))))"),
        ("UDIV_REF25", 1, G, "(bvuge x (bvshl t (bvnot (bvor x s))))"),
        (
            "UDIV_REF26",
            1,
            G,
            "(bvuge x (bvxor t (bvlshr t (bvlshr s 1))))",
        ),
        (
            "UDIV_REF27",
            1,
            G,
            "(bvuge x (bvxor s (bvlshr s (bvlshr t 1))))",
        ),
        (
            "UDIV_REF28",
            1,
            G,
            "(bvuge x (bvshl s (bvnot (bvxor x t))))",
        ),
        (
            "UDIV_REF29",
            1,
            G,
            "(bvuge x (bvshl t (bvnot (bvxor x s))))",
        ),
        (
            "UDIV_REF30",
            1,
            G,
            "(distinct x (bvadd t (bvor s (bvadd x s))))",
        ),
        (
            "UDIV_REF31",
            3,
            G,
            "(distinct x (bvadd t (bvadd 1 (bvshl 1 x))))",
        ),
        ("UDIV_REF32", 1, G, "(bvuge s (bvlshr (bvadd x t) t))"),
        (
            "UDIV_REF33",
            2,
            G,
            "(distinct x (bvadd t (bvadd t (bvor x s))))",
        ),
        (
            "UDIV_REF34",
            1,
            G,
            "(bvuge (bvxor s (bvor x t)) (bvxor t 1))",
        ),
        ("UDIV_REF36", 1, G, "(bvuge t (bvlshr x (bvsub s 1)))"),
        ("UDIV_REF37", 1, G, "(bvuge (bvsub s 1) (bvlshr x t))"),
        (
            "UDIV_REF38",
            3,
            G,
            "(distinct x (bvsub 1 (bvshl x (bvsub x t))))",
        ),
    ])
});

/// The lemmas of `Urem`: `x` is the dividend, `s` the divisor and `t` the remainder.
static UREM: LazyLock<Vec<Lemma>> = LazyLock::new(|| {
    table(&[
        (
            "UREM_POW2",
            1,
            P { first: false },
            "(=> (= s c) (= t (bvand x (bvsub c 1))))",
        ),
        ("UREM_REF1", 1, G, "(=> (distinct s 0) (bvult t s))"),
        ("UREM_REF2", 1, G, "(=> (= x 0) (= t 0))"),
        ("UREM_REF3", 1, G, "(=> (= s 0) (= t x))"),
        ("UREM_REF4", 1, G, "(=> (= s x) (= t 0))"),
        ("UREM_REF5", 1, G, "(=> (bvult x s) (= t x))"),
        (
            "UREM_REF7",
            1,
            G,
            "(= x (bvand x (bvor s (bvor t (bvneg s)))))",
        ),
        ("UREM_REF8", 1, G, "(bvuge x (bvor t (bvand x s)))"),
        (
            "UREM_REF9",
            1,
            G,
            "(distinct 1 (bvand t (bvnot (bvor x s))))",
        ),
        (
            "UREM_REF10",
            1,
            G,
            "(distinct t (bvor (bvnot x) (bvneg s)))",
        ),
        (
            "UREM_REF11",
            1,
            G,
            "(bvuge (bvand t (bvor x s)) (bvand t 1))",
        ),
        (
            "UREM_REF12",
            3,
            G,
            "(distinct x (bvor (bvneg x) (bvneg (bvnot t))))",
        ),
        ("UREM_REF13", 1, G, "(bvuge (bvadd x (bvneg s)) t)"),
        ("UREM_REF14", 1, G, "(bvuge (bvxor (bvneg s) (bvor x s)) t)"),
    ])
});

/// The lemmas of an operator, in the order in which they are tried; none for an operator that
/// is not abstracted.
#[must_use]
pub fn lemmas(op: Op) -> &'static [Lemma] {
    match op {
        Op::Mul => &MUL,
        Op::Udiv => &UDIV,
        Op::Urem => &UREM,
        _ => &[],
    }
}

/// The settings of the refinement. The default is that of Bitwuzla 0.9.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// The smallest width of an operator that is abstracted; widths below 3 are raised to 3,
    /// because some lemmas do not hold below.
    pub min_width: u32,
    /// An operator gets `width / value_divisor` instances for the values of its operands before
    /// it is bit-blasted; 0 for none.
    pub value_divisor: u32,
    /// All lemmas that the model violates are added, not only the first one of each operator.
    pub eager: bool,
    /// The instances and the bit-blasting of operators that no lemma refutes are added in the
    /// round of the lemmas, and not only when a round finds no lemma.
    pub together: bool,
    /// The number of rounds after which every operator is bit-blasted.
    pub max_rounds: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_width: 33,
            value_divisor: 8,
            eager: false,
            together: false,
            max_rounds: u32::MAX,
        }
    }
}

/// What the refinement did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RefineStats {
    /// Operators that got fresh bits.
    pub abstracted: u64,
    /// The rounds that found a wrong operator.
    pub rounds: u64,
    /// Lemmas that were added.
    pub lemmas: u64,
    /// Instances for the values of the operands.
    pub value_insts: u64,
    /// Operators that were bit-blasted after all.
    pub expanded: u64,
    /// Lemmas that a model violated although they were added: none unless there is an error.
    pub repeated: u64,
}

#[derive(Clone, Copy, Default)]
struct Operator {
    value_insts: u32,
    expanded: bool,
}

/// The state of the refinement of the operators of one [`crate::blast::Blaster`].
pub struct Refiner {
    cfg: Config,
    ops: Vec<Operator>,
    /// The lemmas that were added: operator, lemma, order of the operands and instance.
    added: rustc_hash::FxHashSet<(TermId, usize, bool, Instance)>,
    /// The counts.
    pub stats: RefineStats,
}

/// The value of a term from the values of the nodes of the graph.
fn value(a: &Arena, b: &Blaster, nodes: &[bool], t: TermId) -> Bv {
    let bits = b
        .bits(a, t)
        .unwrap_or_else(|| unreachable!("the operands of an abstracted operator are in a cone"));
    let mut v = Bv::zero(a.width(t));
    for (i, &e) in bits.iter().enumerate() {
        if Aig::edge_value(nodes, e) {
            v.set(i as u32);
        }
    }
    v
}

impl Refiner {
    /// A refinement with these settings.
    #[must_use]
    pub fn new(cfg: Config) -> Self {
        Self {
            cfg,
            ops: Vec::new(),
            added: rustc_hash::FxHashSet::default(),
            stats: RefineStats::default(),
        }
    }

    /// Looks at the value of every abstracted operator in a model and returns the roots that
    /// refine the ones that are wrong. `nodes` is the value of each node of the graph. No roots
    /// mean that every operator has its value, so the model is one.
    pub fn refine(&mut self, a: &mut Arena, b: &mut Blaster, nodes: &[bool]) -> Vec<Edge> {
        let count = b.abstracted.len();
        self.ops.resize(count, Operator::default());
        self.stats.abstracted = count as u64;
        let all = self.stats.rounds >= u64::from(self.cfg.max_rounds);
        let mut round = Round::default();
        for i in 0..count {
            if self.ops[i].expanded {
                continue;
            }
            if all {
                round.expand.push(i);
                continue;
            }
            let t = b.abstracted[i];
            let n = a.node(t);
            let (x, s) = (TermId(n.args[0]), TermId(n.args[1]));
            let vals = Values3 {
                x: value(a, b, nodes, x),
                s: value(a, b, nodes, s),
                t: value(a, b, nodes, t),
            };
            let want = apply(n.op, n.width, 0, &[&vals.x, &vals.s]);
            if vals.t == want {
                continue;
            }
            round.wrong = true;
            match self.lemmas_of(a, t, &vals, &mut round.terms) {
                Found::Repeated => round.expand.push(i),
                Found::Some => round.lemma_added = true,
                Found::None => round.pending.push((i, vals, want)),
            }
        }
        if !all && round.wrong {
            self.stats.rounds += 1;
        }
        if !round.lemma_added || self.cfg.together {
            for (i, vals, want) in std::mem::take(&mut round.pending) {
                if let Some(term) = self.value_instance(a, b.abstracted[i], i, &vals, &want) {
                    round.terms.push(term);
                } else {
                    round.expand.push(i);
                }
            }
        }
        b.blast(a, &round.terms);
        let mut roots: Vec<Edge> = round
            .terms
            .iter()
            .map(|&t| b.bits(a, t).map_or(TRUE, |e| e[0]))
            .collect();
        for i in round.expand {
            self.ops[i].expanded = true;
            self.stats.expanded += 1;
            roots.extend(expansion(a, b, b.abstracted[i]));
        }
        roots
    }

    /// Adds the lemmas of an operator that the values violate: the first one, or all when the
    /// settings say so.
    fn lemmas_of(
        &mut self,
        a: &mut Arena,
        t: TermId,
        v: &Values3,
        terms: &mut Vec<TermId>,
    ) -> Found {
        let n = a.node(t);
        let (x, s) = (TermId(n.args[0]), TermId(n.args[1]));
        let mut found = Found::None;
        for (li, l) in lemmas(n.op).iter().enumerate() {
            for &swap in orders(n.op) {
                let ((px, ps), (qx, qs)) = if swap {
                    ((s, x), (&v.s, &v.x))
                } else {
                    ((x, s), (&v.x, &v.s))
                };
                let Some(inst) = l.instance(qx, qs) else {
                    continue;
                };
                if l.holds_in(&inst, qx, qs, &v.t) {
                    continue;
                }
                if !self.added.insert((t, li, swap, inst.clone())) {
                    // A lemma that is in the clauses cannot be violated: stop refining this
                    // operator and bit-blast it.
                    self.stats.repeated += 1;
                    return Found::Repeated;
                }
                terms.push(l.term(&inst, a, px, ps, t));
                self.stats.lemmas += 1;
                found = Found::Some;
                if !self.cfg.eager {
                    return found;
                }
            }
        }
        found
    }

    /// The instance for the values of the operands, while the operator has instances left.
    fn value_instance(
        &mut self,
        a: &mut Arena,
        t: TermId,
        i: usize,
        v: &Values3,
        want: &Bv,
    ) -> Option<TermId> {
        let limit = a.width(t).checked_div(self.cfg.value_divisor).unwrap_or(0);
        if self.ops[i].value_insts >= limit {
            return None;
        }
        self.ops[i].value_insts += 1;
        self.stats.value_insts += 1;
        let n = a.node(t);
        let (x, s) = (TermId(n.args[0]), TermId(n.args[1]));
        let mut alg = Terms(a);
        let (cx, cs, cw) = (
            alg.0.constant(&v.x),
            alg.0.constant(&v.s),
            alg.0.constant(want),
        );
        let (ex, es) = (alg.bin(Op::Eq, &x, &cx), alg.bin(Op::Eq, &s, &cs));
        let both = alg.bin(Op::And, &ex, &es);
        let (not, et) = (alg.un(Op::Not, &both), alg.bin(Op::Eq, &t, &cw));
        Some(alg.bin(Op::Or, &not, &et))
    }
}

/// What one round adds.
#[derive(Default)]
struct Round {
    /// Terms that become roots.
    terms: Vec<TermId>,
    /// Operators that are bit-blasted.
    expand: Vec<usize>,
    /// Wrong operators that no lemma refutes: the instance and the bit-blasting wait for a round
    /// without a lemma.
    pending: Vec<(usize, Values3, Bv)>,
    wrong: bool,
    lemma_added: bool,
}

/// The values of the operands and of the result of an operator.
struct Values3 {
    x: Bv,
    s: Bv,
    t: Bv,
}

enum Found {
    None,
    Some,
    Repeated,
}

/// The roots that tie the bits of an operator to the circuit of the operator.
fn expansion(a: &Arena, b: &mut Blaster, t: TermId) -> Vec<Edge> {
    let n = a.node(t);
    let bits = |b: &Blaster, u: u32| b.bits(a, TermId(u)).map(<[Edge]>::to_vec);
    let (Some(xb), Some(sb), Some(tb)) = (bits(b, n.args[0]), bits(b, n.args[1]), bits(b, t.0))
    else {
        unreachable!("the operands of an abstracted operator are in a cone")
    };
    let real = b.circuit(n.op, &xb, &sb);
    real.into_iter()
        .zip(tb)
        .map(|(p, q)| !b.aig.xor(p, q))
        .collect()
}

/// The orders of the operands in which the lemmas of an operator are tried.
fn orders(op: Op) -> &'static [bool] {
    if op == Op::Mul {
        &[false, true]
    } else {
        &[false]
    }
}
