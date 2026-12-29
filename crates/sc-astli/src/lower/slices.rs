//! Which bits of each value the logic needs, and as which words.
//!
//! `astli` drives a whole variable with one word, also where its bits depend on each other:
//! `always_comb begin a[0] = x; a[1] = a[0]; end` drives `a` with a word that reads `a[0]`. As one
//! op this is a cycle that the design does not have. So a driver is cut where the reads of its
//! signal begin and end, and each cut goes down through the ops that keep the bits apart (a
//! bitwise op, a select, a concatenation, a part), up to the first op that does not.
//! A value that is read as a whole is made as a whole.

use std::collections::BTreeSet;

use astli_ir::{Binary, Module, Op, ValueId};

/// A run of bits of a value: the lowest bit and the width.
pub(super) type Run = (u64, u64);

/// The runs of each value that something needs, by the place of the value.
pub(super) struct Needed(Vec<BTreeSet<Run>>);

/// What the run `(low, width)` of a value is made of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Form {
    /// The same op on the same run of its operands, or on the run that it moves there.
    Apart,
    /// A part of the whole value.
    Part,
}

/// How an op gives a run of its bits.
pub(super) fn form(op: &Op) -> Form {
    match op {
        Op::Constant(_)
        | Op::Undef
        | Op::Read { .. }
        | Op::Not(_)
        | Op::Mux { .. }
        | Op::Extract { .. }
        | Op::Concat(_)
        | Op::Binary {
            op: Binary::And | Binary::Or | Binary::Xor,
            ..
        } => Form::Apart,
        Op::Binary { .. } | Op::Parity(_) | Op::Pick { .. } | Op::Put { .. } => Form::Part,
    }
}

/// Gives `f` each value that an op is made of.
pub(super) fn operands(op: &Op, mut f: impl FnMut(ValueId)) {
    match op {
        Op::Constant(_) | Op::Undef | Op::Read { .. } => {}
        Op::Not(of) | Op::Parity(of) | Op::Extract { of, .. } => f(*of),
        Op::Binary { lhs: a, rhs: b, .. } | Op::Pick { of: a, at: b, .. } => {
            [*a, *b].into_iter().for_each(f);
        }
        Op::Mux { arms, other, .. } => {
            for arm in arms {
                f(arm.select);
                f(arm.then);
            }
            f(*other);
        }
        Op::Put {
            of: a,
            at: b,
            with: c,
            ..
        } => [*a, *b, *c].into_iter().for_each(f),
        Op::Concat(parts) => parts.iter().copied().for_each(f),
    }
}

/// The parts of a concatenation under the run `(low, width)`, the lowest first, each with the
/// run of the part.
pub(super) fn under(md: &Module, parts: &[ValueId], (low, width): Run) -> Vec<(ValueId, Run)> {
    let mut out = Vec::new();
    let mut at = 0;
    for part in parts.iter().rev() {
        let end = at + md[*part].width;
        let (from, to) = (low.max(at), (low + width).min(end));
        if from < to {
            out.push((*part, (from - at, to - from)));
        }
        at = end;
    }
    out
}

impl Needed {
    /// Starts with the runs `roots` and goes down to the operands. A value comes after those it
    /// is made of, so one pass from the last to the first sees every need of a value before its
    /// operands.
    pub(super) fn new(md: &Module, roots: impl IntoIterator<Item = (ValueId, Run)>) -> Needed {
        let mut runs = vec![BTreeSet::new(); md.values.len()];
        for (value, run) in roots {
            runs[value.index()].insert(run);
        }
        for at in (0..md.values.len()).rev() {
            let value = &md.values[at];
            let whole = (0, value.width);
            if form(&value.op) == Form::Part && !runs[at].is_empty() {
                runs[at].insert(whole);
            }
            for run in runs[at].clone() {
                let mut need = |of: ValueId, run: Run| {
                    runs[of.index()].insert(run);
                };
                let all = |of: ValueId| (0, md[of].width);
                match &value.op {
                    Op::Constant(_) | Op::Undef | Op::Read { .. } => {}
                    Op::Not(of) => need(*of, run),
                    Op::Binary { lhs, rhs, .. } => {
                        // The whole of an op that does not keep the bits apart reads all of both.
                        let run = match form(&value.op) {
                            Form::Apart => run,
                            Form::Part => all(*lhs),
                        };
                        need(*lhs, run);
                        need(*rhs, run);
                    }
                    Op::Mux { arms, other, .. } => {
                        for arm in arms {
                            need(arm.select, all(arm.select));
                            need(arm.then, run);
                        }
                        need(*other, run);
                    }
                    // A part as a whole is a part of the whole: its value is made once.
                    Op::Extract { of, .. } if run == whole => need(*of, all(*of)),
                    Op::Extract { of, low } => need(*of, (low + run.0, run.1)),
                    Op::Concat(parts) => {
                        for (part, run) in under(md, parts, run) {
                            need(part, run);
                        }
                    }
                    Op::Parity(of) => need(*of, all(*of)),
                    Op::Pick { of, at, .. } => {
                        need(*of, all(*of));
                        need(*at, all(*at));
                    }
                    Op::Put { of, at, with, .. } => {
                        for v in [of, at, with] {
                            need(*v, all(*v));
                        }
                    }
                }
            }
        }
        Needed(runs)
    }

    /// The runs of the value at a place, the whole value first where it is one of them.
    pub(super) fn of(&self, value: usize) -> impl Iterator<Item = Run> {
        let runs = self.0.get(value).into_iter().flatten().copied();
        let mut runs: Vec<Run> = runs.collect();
        // The whole value is the run from bit 0 with the greatest width.
        runs.sort_by_key(|(low, width)| (*low, std::cmp::Reverse(*width)));
        runs.into_iter()
    }
}
