//! The bridge to AIGER: a parsed model becomes a [`Ts`], a [`Ts`] becomes a model.

use crate::codes::{FCT0002, FCT0003, FCT0004, FCT0006, FCT0007, FCT0008, FCT0009, FCT0012};
use crate::{Init, Lit, NameKind, Names, Ts};
use sc_aiger::{Aig, AigAnd, AigLatch, Reset, SymKind, Symbol};
use sc_api::diag::Diagnostic;
use std::collections::HashMap;

/// The most diagnostics of one conversion.
const MAX_ERRORS: usize = 16;

#[derive(Copy, Clone)]
enum Def {
    Input(u32),
    Latch(u32),
    And(u32),
}

/// The diagnostics of one conversion, capped.
struct Errors(Vec<Diagnostic>);

impl Errors {
    fn push(&mut self, d: Diagnostic) {
        if self.0.len() < MAX_ERRORS {
            self.0.push(d);
        }
    }
}

impl Ts {
    /// Builds the system of a parsed AIGER model.
    ///
    /// Registers, inputs and properties keep the positions of the file: input `i` is
    /// `aig.inputs[i]`, register `r` is `aig.latches[r]`, safety property `k` is `aig.bad[k]`
    /// (or output `k`, see below), justice property `k` is `aig.justice[k]`, assumption `k` is
    /// `aig.constraints[k]`. A latch reset of `Uninit` is `Free`. The ANDs are put in a
    /// topological order and the variables are numbered anew, so the model may use any
    /// numbering (the cost is linear in the file, never in `max_var`).
    ///
    /// When the model has no bad-state and no justice property but has outputs, the outputs
    /// are the bad-state properties: in the old format a bad state was listed as an output
    /// (AIGER 1.9 and Beyond, section 2). The second result then holds a note `FCT0006`. The
    /// report does not say what an output means beside bad-state or justice properties; this
    /// crate drops them, with a note `FCT0012`. Constraints are section 3 of the report,
    /// justice and fairness section 4, the reset of a latch section 1.
    ///
    /// # Errors
    ///
    /// `FCT0002` (a definition that is not valid), `FCT0003` (a literal that nothing defines),
    /// `FCT0004` (a cycle of ANDs), `FCT0007` (too large), `FCT0008` (a symbol that names
    /// nothing): the first 16 of them.
    pub fn from_aig(aig: &Aig) -> Result<(Ts, Vec<Diagnostic>), Vec<Diagnostic>> {
        let mut errs = Errors(Vec::new());
        let total = aig.inputs.len() as u64 + aig.latches.len() as u64 + aig.ands.len() as u64;
        if total >= 1 << 30 {
            return Err(vec![Diagnostic::new(
                FCT0007,
                "too many inputs, latches and gates",
            )]);
        }
        let mut defs: HashMap<u32, Def> = HashMap::with_capacity(total as usize);
        let mut define = |errs: &mut Errors, lit: u32, def: Def, what: &str| {
            if lit < 2 || lit & 1 == 1 || lit >> 1 > aig.max_var {
                errs.push(Diagnostic::new(
                    FCT0002,
                    format!("{what} defined by literal {lit}"),
                ));
            } else if defs.insert(lit >> 1, def).is_some() {
                errs.push(Diagnostic::new(
                    FCT0002,
                    format!("variable {} defined twice", lit >> 1),
                ));
            }
        };
        for (i, &lit) in aig.inputs.iter().enumerate() {
            define(&mut errs, lit, Def::Input(i as u32), "an input");
        }
        for (r, l) in aig.latches.iter().enumerate() {
            define(&mut errs, l.lit, Def::Latch(r as u32), "a latch");
        }
        for (k, g) in aig.ands.iter().enumerate() {
            define(&mut errs, g.lhs, Def::And(k as u32), "an AND");
        }
        if !errs.0.is_empty() {
            return Err(errs.0);
        }
        let order = and_order(aig, &defs, &mut errs);
        if !errs.0.is_empty() {
            return Err(errs.0);
        }
        // Node of each variable: inputs, latches, then ANDs in topological order.
        let (ni, nl) = (aig.inputs.len() as u32, aig.latches.len() as u32);
        let mut and_node = vec![0u32; aig.ands.len()];
        for (p, &k) in order.iter().enumerate() {
            and_node[k as usize] = 1 + ni + nl + p as u32;
        }
        let node_of = |var: u32| match defs.get(&var)? {
            Def::Input(i) => Some(1 + i),
            Def::Latch(r) => Some(1 + ni + r),
            Def::And(k) => Some(and_node[*k as usize]),
        };
        let lit_of = |errs: &mut Errors, lit: u32, what: &str| -> Lit {
            if lit < 2 {
                return if lit == 0 { Lit::FALSE } else { Lit::TRUE };
            }
            if let Some(n) = node_of(lit >> 1) {
                return Lit::new(n, lit & 1 == 1);
            }
            errs.push(Diagnostic::new(
                FCT0003,
                format!("{what}: literal {lit} is not defined"),
            ));
            Lit::FALSE
        };
        let mut ts = Ts {
            num_inputs: ni,
            justice_off: vec![0],
            ..Ts::default()
        };
        for &k in &order {
            let g = aig.ands[k as usize];
            let (a, b) = (
                lit_of(&mut errs, g.rhs0, "an AND"),
                lit_of(&mut errs, g.rhs1, "an AND"),
            );
            ts.ands.push([a.max(b), a.min(b)]);
        }
        for l in &aig.latches {
            ts.reg_next.push(lit_of(&mut errs, l.next, "a next state"));
            ts.reg_init.push(match l.reset {
                Reset::Zero => Init::Zero,
                Reset::One => Init::One,
                Reset::Uninit => Init::Free,
            });
        }
        let mut notes = Vec::new();
        let outputs_are_bad =
            aig.bad.is_empty() && aig.justice.is_empty() && !aig.outputs.is_empty();
        let bad: &[u32] = if outputs_are_bad {
            &aig.outputs
        } else {
            &aig.bad
        };
        if outputs_are_bad {
            notes.push(Diagnostic::new(
                FCT0006,
                format!(
                    "{} outputs are read as bad-state properties",
                    aig.outputs.len()
                ),
            ));
        }
        for &b in bad {
            let l = lit_of(&mut errs, b, "a bad-state property");
            ts.safety.push(l);
        }
        for &c in &aig.constraints {
            let l = lit_of(&mut errs, c, "a constraint");
            ts.assumptions.push(l);
        }
        for j in &aig.justice {
            for &x in j {
                let l = lit_of(&mut errs, x, "a justice property");
                ts.justice_lits.push(l);
            }
            ts.justice_off.push(ts.justice_lits.len() as u32);
        }
        for &f in &aig.fairness {
            let l = lit_of(&mut errs, f, "a fairness constraint");
            ts.fairness.push(l);
        }
        let mut names = Vec::new();
        for s in &aig.symbols {
            let (kind, count) = match s.kind {
                SymKind::Input => (Some(NameKind::Input), aig.inputs.len()),
                SymKind::Latch => (Some(NameKind::Reg), aig.latches.len()),
                SymKind::Output => (
                    outputs_are_bad.then_some(NameKind::Safety),
                    aig.outputs.len(),
                ),
                SymKind::Bad => (Some(NameKind::Safety), aig.bad.len()),
                SymKind::Constraint => (Some(NameKind::Assumption), aig.constraints.len()),
                SymKind::Justice => (Some(NameKind::Justice), aig.justice.len()),
                SymKind::Fairness => (Some(NameKind::Fairness), aig.fairness.len()),
            };
            if s.pos as usize >= count {
                errs.push(Diagnostic::new(
                    FCT0008,
                    format!("symbol {} names item {} of {count}", s.name, s.pos),
                ));
            } else if let Some(kind) = kind {
                names.push((kind, s.pos, s.name.clone()));
            }
        }
        ts.names = Names::from_entries(names);
        if !outputs_are_bad && !aig.outputs.is_empty() {
            notes.push(Diagnostic::new(
                FCT0012,
                format!(
                    "{} outputs are dropped: the model has other properties",
                    aig.outputs.len()
                ),
            ));
        }
        if errs.0.is_empty() {
            Ok((ts, notes))
        } else {
            Err(errs.0)
        }
    }

    /// The AIGER model of the system, in binary order (inputs, registers, ANDs: the node ids),
    /// with the names as symbols. `Free` is an uninitialised latch; the bad literals are `b`
    /// lines and the assumptions `c` lines.
    ///
    /// # Errors
    ///
    /// `FCT0009` when a register has an initial literal.
    pub fn to_aig(&self) -> Result<Aig, Diagnostic> {
        let (ni, nl) = (self.num_inputs, self.num_regs());
        let lit = |l: Lit| l.raw();
        let mut latches = Vec::with_capacity(nl as usize);
        for r in 0..nl {
            let reset = match self.reg_init[r as usize] {
                Init::Zero => Reset::Zero,
                Init::One => Reset::One,
                Init::Free => Reset::Uninit,
                Init::Lit(_) => {
                    return Err(Diagnostic::new(
                        FCT0009,
                        format!("register {r} has an initial literal"),
                    ));
                }
            };
            latches.push(AigLatch {
                lit: 2 * (1 + ni + r),
                next: lit(self.reg_next[r as usize]),
                reset,
            });
        }
        let base = 1 + ni + nl;
        let ands = self
            .ands
            .iter()
            .enumerate()
            .map(|(k, &[a, b])| AigAnd {
                lhs: 2 * (base + k as u32),
                rhs0: lit(a).max(lit(b)),
                rhs1: lit(a).min(lit(b)),
            })
            .collect();
        let mut symbols = Vec::new();
        for (kind, index, name) in self.names.iter() {
            let kind = match kind {
                NameKind::Input => SymKind::Input,
                NameKind::Reg => SymKind::Latch,
                NameKind::Assumption => SymKind::Constraint,
                NameKind::Safety => SymKind::Bad,
                NameKind::Justice => SymKind::Justice,
                NameKind::Fairness => SymKind::Fairness,
            };
            symbols.push(Symbol {
                kind,
                pos: index,
                name: name.to_owned(),
            });
        }
        symbols.sort_by_key(|s| (s.kind, s.pos));
        Ok(Aig {
            max_var: self.num_nodes() - 1,
            inputs: (1..=ni).map(|i| 2 * i).collect(),
            latches,
            outputs: Vec::new(),
            bad: self.safety.iter().map(|&l| lit(l)).collect(),
            constraints: self.assumptions.iter().map(|&l| lit(l)).collect(),
            justice: (0..self.num_justice())
                .map(|k| {
                    self.justice(k)
                        .unwrap_or(&[])
                        .iter()
                        .map(|&l| lit(l))
                        .collect()
                })
                .collect(),
            fairness: self.fairness.iter().map(|&l| lit(l)).collect(),
            ands,
            symbols,
            comment: None,
        })
    }
}

/// The ANDs in a topological order (the order of first completion of an iterative depth-first
/// walk over the operands, starting from the ANDs in file order), or a diagnostic for a cycle.
fn and_order(aig: &Aig, defs: &HashMap<u32, Def>, errs: &mut Errors) -> Vec<u32> {
    let n = aig.ands.len();
    let mut state = vec![0u8; n]; // 0 new, 1 on the path, 2 done
    let mut order = Vec::with_capacity(n);
    let mut stack: Vec<(u32, u8)> = Vec::new();
    for root in 0..n as u32 {
        if state[root as usize] != 0 {
            continue;
        }
        stack.push((root, 0));
        state[root as usize] = 1;
        while let Some(&mut (k, ref mut next_op)) = stack.last_mut() {
            let g = aig.ands[k as usize];
            if *next_op < 2 {
                let rhs = if *next_op == 0 { g.rhs0 } else { g.rhs1 };
                *next_op += 1;
                if let Some(Def::And(d)) = defs.get(&(rhs >> 1)).filter(|_| rhs >= 2) {
                    match state[*d as usize] {
                        0 => {
                            state[*d as usize] = 1;
                            stack.push((*d, 0));
                        }
                        1 => {
                            errs.push(Diagnostic::new(
                                FCT0004,
                                format!("the AND of variable {} is on a cycle", g.lhs >> 1),
                            ));
                            return order;
                        }
                        _ => {}
                    }
                }
            } else {
                state[k as usize] = 2;
                order.push(k);
                stack.pop();
            }
        }
    }
    order
}
