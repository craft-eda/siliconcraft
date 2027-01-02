//! A library cell function as clauses of a [`Circuit`], for the cone proof and the shift proof.
//!
//! [`reads`] says which variables of a function a caller must give a literal for (the others
//! are fixed or not read), [`function`] builds the output over those literals. A function that
//! cannot be read is a [`FnCut`]: the caller cuts its encoding and the answer is undecided.

use craft_db::library::{FnVar, Function};
use craft_sat::{BadNode, Circuit, Lit, SatSolver, Wide};

/// Why a function is not encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FnCut {
    /// A table over more than 6 variables.
    Wide(Wide),
    /// A graph literal that names a node the graph does not have.
    BadNode(BadNode),
}

/// What an input of a function is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read<'f> {
    /// A fixed value, or a variable the output does not read under the fixed ones.
    Const(bool),
    /// A variable the caller gives a literal for.
    Var(&'f FnVar),
}

/// The inputs of `f`, in the order of its variables. A table is cut down by `known` (the value
/// of a variable that the caller fixes): a variable with a value is `Const`, and so is one the
/// table does not read under those values, so its cone is never encoded. A graph reads all.
///
/// # Errors
///
/// [`FnCut::Wide`] for a table over more than 6 variables.
pub fn reads<'f>(
    f: &'f Function,
    known: &dyn Fn(&FnVar) -> Option<bool>,
) -> Result<Vec<Read<'f>>, FnCut> {
    match f {
        Function::TruthTable { vars, .. } if vars.len() > 6 => {
            Err(FnCut::Wide(Wide { inputs: vars.len() }))
        }
        Function::TruthTable { vars, bits } => {
            let kn: Vec<Option<bool>> = vars.iter().map(known).collect();
            let fits = |row: usize| {
                kn.iter()
                    .enumerate()
                    .all(|(j, k)| k.is_none_or(|b| (row >> j & 1 == 1) == b))
            };
            Ok(vars
                .iter()
                .enumerate()
                .map(|(j, v)| match kn[j] {
                    Some(b) => Read::Const(b),
                    None if (0..1usize << kn.len())
                        .filter(|&r| fits(r))
                        .any(|r| (bits >> r & 1) != (bits >> (r ^ (1 << j)) & 1)) =>
                    {
                        Read::Var(v)
                    }
                    None => Read::Const(true),
                })
                .collect())
        }
        Function::Aig(a) => Ok(a.vars.iter().map(Read::Var).collect()),
    }
}

/// The output of `f` over `ins`, the literal of each variable in order.
///
/// # Errors
///
/// [`FnCut`] for a function that cannot be read.
pub fn function<S: SatSolver>(c: &mut Circuit<S>, f: &Function, ins: &[Lit]) -> Result<Lit, FnCut> {
    match f {
        Function::TruthTable { bits, .. } => c.table(ins, *bits).map_err(FnCut::Wide),
        Function::Aig(a) => c.aig(ins, &a.ands, a.output).map_err(FnCut::BadNode),
    }
}
