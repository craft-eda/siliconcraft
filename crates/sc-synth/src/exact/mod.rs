//! Exact synthesis of small functions over the XAG basis of the Bit IR: the least number of
//! two-input AND and XOR gates, every fanin and the output free to complement, that computes a
//! truth table of at most six inputs.
//!
//! The question "is there a circuit of `r` gates" is one SAT problem on `sc-sat` (`BatSolver`,
//! in process, conflict budgets). The encoding is the single-selection-variable one of
//! Kojevnikov, Kulikov and Yaroslavtsev (SAT 2009, `kojevnikov09`) with the symmetry breaks of
//! Haaswijk, Soeken, Mishchenko and De Micheli (IEEE TCAD 2020, `haaswijk20`): see [`encode`].
//! The least size is found by asking `r = k - 1, k, ...` in order, with `k` the number of inputs
//! the function depends on (a circuit that reads `k` inputs has at least `k - 1` two-input
//! gates). Every `r` below the answer is refuted, so a result is an optimum only when each
//! smaller size was proved unsatisfiable. A call that stops at its conflict budget is not an
//! answer: it gives [`Optimum::Open`] with the least size not yet refuted, and never a count
//! that is called the optimum.
//!
//! Every circuit the solver returns is simulated against the table before it is handed on.
//!
//! Serial and parallel: one solver is one task and is single-threaded; callers run one task per
//! function (or per NPN class, see [`class_of`]) with a [`Job::child`] each, so the result of a
//! task does not depend on the thread count. Memory of one task is the clause set: about
//! `gates^2 * 2^inputs * 4` clauses at the sizes this module is meant for.
//!
//! Limits: the table is a `u64`, so six inputs at most. Seven and eight inputs need a 256-bit
//! table and are not covered.

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "a table has at most six inputs and a circuit at most a few dozen steps, so signals fit u8; n, r, k, j, t, a, b are inputs, steps, rows and fanins"
)]

use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Budget, SatResult, SatSolver};

use crate::matchlib::npn;

pub mod encode;
pub mod windows;

pub use encode::Breaks;

/// The most inputs of a function this module takes.
pub const MAX_INPUTS: u8 = 6;

/// A signal read with a complement flag: the input or gate `sig` (inputs first), complemented
/// when `compl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct XLit {
    /// The signal: `0..n` the inputs, `n + i` the gate `i`.
    pub sig: u8,
    /// Whether the edge complements the signal.
    pub compl: bool,
}

/// The kind of a gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateKind {
    /// The AND of the two edges.
    And,
    /// The XOR of the two edges.
    Xor,
}

/// One gate: a kind and two fanin edges to earlier signals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gate {
    /// The kind.
    pub kind: GateKind,
    /// The first fanin.
    pub a: XLit,
    /// The second fanin.
    pub b: XLit,
}

/// What a circuit outputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XOut {
    /// A constant.
    Const(bool),
    /// A signal, possibly complemented.
    Lit(XLit),
}

/// A circuit over `n` inputs: the gates in dependency order and the output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Xag {
    /// The number of inputs.
    pub n: u8,
    /// The gates, each reading inputs or earlier gates.
    pub gates: Vec<Gate>,
    /// The output.
    pub out: XOut,
}

/// The mask of the `2^n` rows of a table of `n` inputs.
#[must_use]
pub fn row_mask(n: u8) -> u64 {
    npn::mask(n)
}

/// The table of input `i` over `n` inputs.
#[must_use]
pub fn input_table(i: u8, n: u8) -> u64 {
    let mut t = 0u64;
    for r in 0..(1u32 << n) {
        if (r >> i) & 1 == 1 {
            t |= 1 << r;
        }
    }
    t
}

impl Xag {
    /// The table the circuit computes, by simulation of every row.
    #[must_use]
    pub fn eval(&self) -> u64 {
        let m = row_mask(self.n);
        let mut v: Vec<u64> = (0..self.n).map(|i| input_table(i, self.n)).collect();
        let at = |v: &[u64], l: XLit| v[usize::from(l.sig)] ^ if l.compl { m } else { 0 };
        for g in &self.gates {
            let (a, b) = (at(&v, g.a), at(&v, g.b));
            v.push(match g.kind {
                GateKind::And => a & b,
                GateKind::Xor => a ^ b,
            });
        }
        match self.out {
            XOut::Const(c) => {
                if c {
                    m
                } else {
                    0
                }
            }
            XOut::Lit(l) => at(&v, l) & m,
        }
    }
}

/// The inputs a table depends on, as a bit set (bit `i` for input `i`).
#[must_use]
pub fn support(tt: u64, n: u8) -> u8 {
    let m = row_mask(n);
    let tt = tt & m;
    let mut s = 0u8;
    for i in 0..n {
        let x = input_table(i, n);
        // The two cofactors differ when `tt` changes by flipping input `i`.
        let hi = tt & x;
        let lo = tt & !x & m;
        if (hi >> (1u32 << i)) != lo {
            s |= 1 << i;
        }
    }
    s
}

/// The table over its support only: the inputs it depends on, in order, become inputs `0..k`.
/// Returns the table and `k`.
#[must_use]
pub fn reduce(tt: u64, n: u8) -> (u64, u8) {
    let s = support(tt, n);
    let vars: Vec<u8> = (0..n).filter(|i| (s >> i) & 1 == 1).collect();
    let k = vars.len() as u8;
    let mut out = 0u64;
    for r in 0..(1u32 << k) {
        let mut row = 0u32;
        for (j, &v) in vars.iter().enumerate() {
            row |= ((r >> j) & 1) << v;
        }
        out |= ((tt >> row) & 1) << r;
    }
    (out, k)
}

/// The NPN class of a function for the XAG size: the table over its support in the canonical
/// form of [`npn::canonical`]. The XAG size is the same for every member of the class (the
/// complement of an input or of the output is free, and so is the order of the inputs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Class {
    /// The number of inputs the function depends on.
    pub k: u8,
    /// The canonical table over them.
    pub tt: u64,
}

/// The class of the function `tt` of `n` inputs.
#[must_use]
pub fn class_of(tt: u64, n: u8) -> Class {
    let (r, k) = reduce(tt, n);
    let (c, _) = npn::canonical(r, k);
    Class { k, tt: c }
}

/// The settings of a search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExactOpts {
    /// The symmetry breaks in force.
    pub breaks: Breaks,
    /// The conflict budget of one SAT call (one size `r`).
    pub conflicts: u64,
    /// The most gates asked for; a function with no circuit up to it is [`Optimum::Open`].
    pub max_gates: u32,
}

impl Default for ExactOpts {
    fn default() -> Self {
        ExactOpts {
            breaks: Breaks::all(),
            conflicts: 100_000,
            max_gates: 12,
        }
    }
}

/// The answer to "is there a circuit of exactly `r` gates".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// There is one, and this is a circuit that was simulated against the table.
    Sat(Xag),
    /// There is none with the symmetry breaks in force (proved).
    Unsat,
    /// The budget was used.
    Unknown,
}

/// The answer to "the least size".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Optimum {
    /// The least number of gates, with a circuit of that size; every smaller size was proved
    /// to have none.
    Exact {
        /// The least number of gates.
        gates: u32,
        /// A circuit of that size over the inputs the function depends on, in order.
        xag: Xag,
    },
    /// No answer within the budget. Every size below `lower` was proved to have no circuit;
    /// the size `lower` itself was not decided (budget) or was beyond `max_gates`.
    Open {
        /// The least size not refuted.
        lower: u32,
    },
}

impl Optimum {
    /// The proved least number of gates, `None` for an open result.
    #[must_use]
    pub fn gates(&self) -> Option<u32> {
        match self {
            Optimum::Exact { gates, .. } => Some(*gates),
            Optimum::Open { .. } => None,
        }
    }

    /// A lower bound that holds in both cases.
    #[must_use]
    pub fn lower(&self) -> u32 {
        match self {
            Optimum::Exact { gates, .. } => *gates,
            Optimum::Open { lower } => *lower,
        }
    }
}

/// Is there a circuit of exactly `gates` gates for `tt` (a table of `n` inputs, `n <= 6`,
/// that depends on all of them, with the symmetry breaks of `opts` in force)?
///
/// # Errors
/// The errors of the job (`KRN0002`, `KRN0003`); a budget stop is [`Verdict::Unknown`].
///
/// # Panics
/// When `n` is more than [`MAX_INPUTS`], or when a circuit the solver returns does not compute
/// the table (a bug of the encoding, never an answer).
pub fn has_circuit(
    tt: u64,
    n: u8,
    gates: u32,
    opts: &ExactOpts,
    job: &Job,
) -> Result<Verdict, Diagnostic> {
    assert!(n <= MAX_INPUTS, "at most six inputs");
    let tt = tt & row_mask(n);
    // The solver works on the normal table (row 0 is 0); a table with row 0 set is computed
    // as its complement and the output edge is complemented.
    let flip = tt & 1 == 1;
    let norm = if flip { !tt & row_mask(n) } else { tt };
    let mut enc = encode::Encoding::new(n, gates, norm, opts.breaks);
    match enc
        .solver
        .solve(&[], Budget::conflicts(opts.conflicts), job)?
    {
        SatResult::Sat(model) => {
            let xag = enc.decode(&model, flip);
            assert_eq!(
                xag.eval(),
                tt,
                "the circuit of the model computes the table"
            );
            assert_eq!(
                xag.gates.len(),
                gates as usize,
                "the circuit has `gates` gates"
            );
            Ok(Verdict::Sat(xag))
        }
        SatResult::Unsat(_) => Ok(Verdict::Unsat),
        SatResult::Exhausted => Ok(Verdict::Unknown),
    }
}

/// The least number of gates of `tt` (a table of `n <= 6` inputs): see the module documentation.
///
/// The table is first cut down to the inputs it depends on; the circuit of an exact answer is
/// over those inputs. With a symmetry break that is unsound the answer can be too large; the
/// tests keep that from happening for [`Breaks::all`].
///
/// # Errors
/// The errors of the job (`KRN0002`, `KRN0003`).
///
/// # Panics
/// As [`has_circuit`].
pub fn optimum(tt: u64, n: u8, opts: &ExactOpts, job: &Job) -> Result<Optimum, Diagnostic> {
    let (r, k) = reduce(tt, n);
    // A constant or a projection or its complement: no gate.
    if k == 0 {
        return Ok(Optimum::Exact {
            gates: 0,
            xag: Xag {
                n: 0,
                gates: Vec::new(),
                out: XOut::Const(r & 1 == 1),
            },
        });
    }
    if k == 1 {
        return Ok(Optimum::Exact {
            gates: 0,
            xag: Xag {
                n: 1,
                gates: Vec::new(),
                out: XOut::Lit(XLit {
                    sig: 0,
                    compl: r & 1 == 1,
                }),
            },
        });
    }
    let mut size = u32::from(k) - 1;
    while size <= opts.max_gates {
        match has_circuit(r, k, size, opts, job)? {
            Verdict::Sat(xag) => {
                return Ok(Optimum::Exact { gates: size, xag });
            }
            Verdict::Unsat => size += 1,
            Verdict::Unknown => return Ok(Optimum::Open { lower: size }),
        }
    }
    Ok(Optimum::Open { lower: size })
}
