//! The and-inverter graph and its builder.
//!
//! Literals are `2 * var + negated`; variable 0 is the constant false. Variables are numbered
//! in creation order, whatever their kind: the AIGER writer renumbers them into the
//! inputs, latches, gates order of the format. A gate is a plain gate: the builder does no
//! structural hashing and no folding, so the graph holds exactly the gates that were asked for.
//! The only properties are `bad` and `output` literals; there is no constraint, justice or
//! fairness API.

use std::fmt;
use std::ops::Not;

/// A literal: `2 * var + negated`. Variable 0 is false.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Lit(u32);

impl Lit {
    /// The constant false.
    pub const FALSE: Lit = Lit(0);
    /// The constant true.
    pub const TRUE: Lit = Lit(1);

    /// The literal of a variable with the given polarity.
    #[must_use]
    pub const fn new(var: u32, negated: bool) -> Lit {
        Lit(var << 1 | negated as u32)
    }

    /// The literal with the given raw value `2 * var + negated`.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Lit {
        Lit(raw)
    }

    /// The raw value `2 * var + negated`.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// The variable of the literal.
    #[must_use]
    pub const fn var(self) -> u32 {
        self.0 >> 1
    }

    /// Whether the literal is the negation of its variable.
    #[must_use]
    pub const fn is_negated(self) -> bool {
        self.0 & 1 == 1
    }

    /// The literal of the same variable, not negated.
    #[must_use]
    pub const fn positive(self) -> Lit {
        Lit(self.0 & !1)
    }

    /// Whether the literal is `FALSE` or `TRUE`.
    #[must_use]
    pub const fn is_const(self) -> bool {
        self.0 < 2
    }
}

impl Not for Lit {
    type Output = Lit;

    fn not(self) -> Lit {
        Lit(self.0 ^ 1)
    }
}

/// The initial value of a latch.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Init {
    /// Starts at 0.
    Zero,
    /// Starts at 1.
    One,
    /// Uninitialised (AIGER 1.9): the reset literal of the latch is the latch itself.
    Free,
}

/// A latch, in creation order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct LatchId(u32);

impl LatchId {
    /// The index of the latch in creation order.
    #[must_use]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// What a variable is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Node {
    /// The input with this index in creation order.
    Input(usize),
    /// The latch with this index in creation order.
    Latch(LatchId),
    /// A gate `a & b`.
    And(Lit, Lit),
}

/// A latch of a finished graph.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Latch {
    /// The name given at creation.
    pub name: String,
    /// The initial value.
    pub init: Init,
    /// The variable of the latch.
    pub var: u32,
    /// The next-state literal.
    pub next: Lit,
}

/// An error of [`AigBuilder::finish`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum AigError {
    /// A latch has no next state.
    LatchWithoutNext {
        /// The name of the latch.
        name: String,
    },
    /// A literal names a variable that does not exist.
    LiteralOutOfRange {
        /// Where the literal is used.
        place: String,
        /// The raw literal.
        raw: u32,
    },
    /// A gate reads a variable that was created after it.
    ForwardReference {
        /// The variable of the gate.
        var: u32,
        /// The raw literal it reads.
        raw: u32,
    },
}

impl fmt::Display for AigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AigError::LatchWithoutNext { name } => {
                write!(f, "latch {name} has no next state")
            }
            AigError::LiteralOutOfRange { place, raw } => {
                write!(
                    f,
                    "literal {raw} in {place} names a variable that does not exist"
                )
            }
            AigError::ForwardReference { var, raw } => {
                write!(f, "gate {var} reads literal {raw}, created after it")
            }
        }
    }
}

impl std::error::Error for AigError {}

/// A finished and-inverter graph. Built by [`AigBuilder`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Aig {
    nodes: Vec<Node>,
    input_names: Vec<String>,
    input_vars: Vec<u32>,
    latches: Vec<Latch>,
    bads: Vec<(String, Lit)>,
    outputs: Vec<(String, Lit)>,
}

impl Aig {
    /// A builder for a new graph.
    #[must_use]
    pub fn builder() -> AigBuilder {
        AigBuilder::new()
    }

    /// The number of variables, not counting the constant.
    #[must_use]
    pub fn num_vars(&self) -> u32 {
        // The builder keeps the count below 2^31, so the cast cannot lose bits.
        u32::try_from(self.nodes.len()).unwrap_or(u32::MAX)
    }

    /// What variable `var` is, or `None` for the constant (variable 0) and a variable that does
    /// not exist.
    #[must_use]
    pub fn node(&self, var: u32) -> Option<Node> {
        let i = usize::try_from(var).ok()?.checked_sub(1)?;
        self.nodes.get(i).copied()
    }

    /// The number of inputs.
    #[must_use]
    pub fn num_inputs(&self) -> usize {
        self.input_names.len()
    }

    /// The name of input `index` and its variable, in creation order.
    pub fn inputs(&self) -> impl Iterator<Item = (&str, u32)> {
        self.input_names
            .iter()
            .map(String::as_str)
            .zip(self.input_vars.iter().copied())
    }

    /// The latches, in creation order.
    #[must_use]
    pub fn latches(&self) -> &[Latch] {
        &self.latches
    }

    /// The latch with this id.
    #[must_use]
    pub fn latch(&self, id: LatchId) -> Option<&Latch> {
        self.latches.get(id.index())
    }

    /// The positive literal of a latch.
    #[must_use]
    pub fn latch_lit(&self, id: LatchId) -> Option<Lit> {
        self.latch(id).map(|l| Lit::new(l.var, false))
    }

    /// The reset literal of a latch (AIGER 1.9): `FALSE`, `TRUE`, or the latch itself when it
    /// is uninitialised.
    #[must_use]
    pub fn reset(&self, id: LatchId) -> Option<Lit> {
        let l = self.latch(id)?;
        Some(match l.init {
            Init::Zero => Lit::FALSE,
            Init::One => Lit::TRUE,
            Init::Free => Lit::new(l.var, false),
        })
    }

    /// The gates in creation order, with their variable.
    pub fn ands(&self) -> impl Iterator<Item = (u32, Lit, Lit)> + '_ {
        self.nodes.iter().enumerate().filter_map(|(i, n)| match n {
            Node::And(a, b) => u32::try_from(i + 1).ok().map(|v| (v, *a, *b)),
            _ => None,
        })
    }

    /// The number of gates.
    #[must_use]
    pub fn num_ands(&self) -> usize {
        self.nodes
            .iter()
            .filter(|n| matches!(n, Node::And(..)))
            .count()
    }

    /// The bad-state properties, in creation order.
    #[must_use]
    pub fn bads(&self) -> &[(String, Lit)] {
        &self.bads
    }

    /// The outputs, in creation order.
    #[must_use]
    pub fn outputs(&self) -> &[(String, Lit)] {
        &self.outputs
    }
}

/// The builder of an [`Aig`].
#[derive(Clone, Default, Debug)]
pub struct AigBuilder {
    nodes: Vec<Node>,
    input_names: Vec<String>,
    input_vars: Vec<u32>,
    latches: Vec<(String, Init, u32, Option<Lit>)>,
    bads: Vec<(String, Lit)>,
    outputs: Vec<(String, Lit)>,
}

impl AigBuilder {
    /// An empty graph.
    #[must_use]
    pub fn new() -> AigBuilder {
        AigBuilder::default()
    }

    fn next_var(&self) -> u32 {
        // A graph of 2^31 variables does not fit in memory long before this saturates.
        u32::try_from(self.nodes.len() + 1).unwrap_or(u32::MAX >> 1)
    }

    /// The number of inputs added so far.
    #[must_use]
    pub fn num_inputs(&self) -> usize {
        self.input_names.len()
    }

    /// The number of variables added so far, not counting the constant: the variable of the next
    /// input, latch or gate is one more.
    #[must_use]
    pub fn num_vars(&self) -> u32 {
        self.next_var() - 1
    }

    /// Adds an input.
    pub fn input(&mut self, name: impl Into<String>) -> Lit {
        let var = self.next_var();
        self.nodes.push(Node::Input(self.input_names.len()));
        self.input_names.push(name.into());
        self.input_vars.push(var);
        Lit::new(var, false)
    }

    /// Adds a latch. Its next state must be set with [`AigBuilder::set_next`] before `finish`.
    pub fn latch(&mut self, name: impl Into<String>, init: Init) -> LatchId {
        let var = self.next_var();
        let id = LatchId(u32::try_from(self.latches.len()).unwrap_or(u32::MAX));
        self.nodes.push(Node::Latch(id));
        self.latches.push((name.into(), init, var, None));
        id
    }

    /// The positive literal of a latch.
    ///
    /// # Panics
    ///
    /// Panics if `id` is not a latch of this builder.
    #[must_use]
    pub fn latch_lit(&self, id: LatchId) -> Lit {
        let Some(l) = self.latches.get(id.index()) else {
            panic!("latch {} does not exist", id.index());
        };
        Lit::new(l.2, false)
    }

    /// Sets the next state of a latch. A later call replaces an earlier one.
    ///
    /// # Panics
    ///
    /// Panics if `id` is not a latch of this builder.
    pub fn set_next(&mut self, id: LatchId, next: Lit) {
        let Some(l) = self.latches.get_mut(id.index()) else {
            panic!("latch {} does not exist", id.index());
        };
        l.3 = Some(next);
    }

    /// Adds a gate `a & b`. It is a plain gate: no hashing against earlier gates and no folding
    /// of constants or equal operands.
    pub fn and(&mut self, a: Lit, b: Lit) -> Lit {
        let var = self.next_var();
        self.nodes.push(Node::And(a, b));
        Lit::new(var, false)
    }

    /// Adds a bad-state property: the literal is 1 in a bad state.
    pub fn bad(&mut self, name: impl Into<String>, lit: Lit) {
        self.bads.push((name.into(), lit));
    }

    /// Adds an output.
    pub fn output(&mut self, name: impl Into<String>, lit: Lit) {
        self.outputs.push((name.into(), lit));
    }

    /// Finishes the graph.
    ///
    /// # Errors
    ///
    /// Returns [`AigError::LatchWithoutNext`] for a latch without next state,
    /// [`AigError::LiteralOutOfRange`] for a literal of a variable that does not exist and
    /// [`AigError::ForwardReference`] for a gate that reads a later variable.
    pub fn finish(mut self) -> Result<Aig, AigError> {
        // The nodes grew one by one, up to twice the room that they need.
        self.nodes.shrink_to_fit();
        let max_var = self.next_var() - 1;
        let check = |place: &dyn Fn() -> String, lit: Lit| {
            if lit.var() > max_var {
                Err(AigError::LiteralOutOfRange {
                    place: place(),
                    raw: lit.raw(),
                })
            } else {
                Ok(())
            }
        };
        let mut latches = Vec::with_capacity(self.latches.len());
        for (name, init, var, next) in self.latches {
            let Some(next) = next else {
                return Err(AigError::LatchWithoutNext { name });
            };
            check(&|| format!("the next state of latch {name}"), next)?;
            latches.push(Latch {
                name,
                init,
                var,
                next,
            });
        }
        for (i, n) in self.nodes.iter().enumerate() {
            if let Node::And(a, b) = n {
                let var = u32::try_from(i + 1).unwrap_or(u32::MAX);
                for lit in [*a, *b] {
                    if lit.var() >= var {
                        return Err(if lit.var() > max_var {
                            AigError::LiteralOutOfRange {
                                place: format!("gate {var}"),
                                raw: lit.raw(),
                            }
                        } else {
                            AigError::ForwardReference {
                                var,
                                raw: lit.raw(),
                            }
                        });
                    }
                }
            }
        }
        for (name, lit) in &self.bads {
            check(&|| format!("bad {name}"), *lit)?;
        }
        for (name, lit) in &self.outputs {
            check(&|| format!("output {name}"), *lit)?;
        }
        Ok(Aig {
            nodes: self.nodes,
            input_names: self.input_names,
            input_vars: self.input_vars,
            latches,
            bads: self.bads,
            outputs: self.outputs,
        })
    }
}

#[cfg(test)]
#[allow(clippy::many_single_char_names)]
mod tests {
    use super::*;

    #[test]
    fn literal_encoding() {
        assert_eq!(Lit::FALSE.raw(), 0);
        assert_eq!(Lit::TRUE.raw(), 1);
        assert_eq!(!Lit::FALSE, Lit::TRUE);
        let l = Lit::new(5, false);
        assert_eq!(l.raw(), 10);
        assert_eq!((!l).raw(), 11);
        assert_eq!((!l).var(), 5);
        assert!((!l).is_negated());
        assert_eq!((!l).positive(), l);
        assert_eq!(!!l, l);
    }

    #[test]
    fn latch_without_next_is_refused() {
        let mut b = AigBuilder::new();
        let x = b.input("x");
        let _l = b.latch("q", Init::Zero);
        let l2 = b.latch("r", Init::One);
        b.set_next(l2, x);
        assert_eq!(
            b.finish(),
            Err(AigError::LatchWithoutNext {
                name: "q".to_owned()
            })
        );
    }

    #[test]
    fn latch_with_next_is_accepted() {
        let mut b = AigBuilder::new();
        let x = b.input("x");
        let l = b.latch("q", Init::Zero);
        b.set_next(l, x);
        let q = b.latch_lit(l);
        b.bad("p", q);
        b.output("o", !q);
        let aig = b.finish().map_err(|e| e.to_string());
        let aig = aig.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(aig.latches().len(), 1);
        assert_eq!(aig.latches()[0].next, x);
        assert_eq!(aig.bads().len(), 1);
        assert_eq!(aig.outputs()[0].1, !q);
    }

    #[test]
    fn free_latch_is_self_reset() {
        let mut b = AigBuilder::new();
        let z = b.latch("z", Init::Zero);
        let o = b.latch("o", Init::One);
        let f = b.latch("f", Init::Free);
        for id in [z, o, f] {
            let q = b.latch_lit(id);
            b.set_next(id, q);
        }
        let flit = b.latch_lit(f);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(aig.reset(z), Some(Lit::FALSE));
        assert_eq!(aig.reset(o), Some(Lit::TRUE));
        assert_eq!(aig.reset(f), Some(flit));
        assert_eq!(aig.latch_lit(f), Some(flit));
    }

    #[test]
    fn and_is_not_folded() {
        let mut b = AigBuilder::new();
        let x = b.input("x");
        let a = b.and(x, Lit::FALSE);
        let c = b.and(x, x);
        let d = b.and(x, x);
        let e = b.and(x, !x);
        let t = b.and(Lit::TRUE, x);
        let all = [a, c, d, e, t];
        for (i, l) in all.iter().enumerate() {
            assert!(!l.is_const(), "gate {i} was folded to a constant");
            assert_ne!(*l, x, "gate {i} was folded to its operand");
            assert!(!l.is_negated());
        }
        // Every gate has its own variable, equal gates included.
        let mut vars: Vec<u32> = all.iter().map(|l| l.var()).collect();
        vars.dedup();
        assert_eq!(vars.len(), all.len());
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(aig.num_ands(), 5);
        let gates: Vec<_> = aig.ands().collect();
        assert_eq!(gates[0], (a.var(), x, Lit::FALSE));
        assert_eq!(gates[2], (d.var(), x, x));
    }

    #[test]
    fn variables_are_numbered_in_creation_order() {
        let mut b = AigBuilder::new();
        let x = b.input("x");
        let l = b.latch("q", Init::Zero);
        let g = b.and(x, b.latch_lit(l));
        let y = b.input("y");
        b.set_next(l, g);
        assert_eq!(
            (x.var(), b.latch_lit(l).var(), g.var(), y.var()),
            (1, 2, 3, 4)
        );
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(aig.num_vars(), 4);
        assert_eq!(aig.node(0), None);
        assert_eq!(aig.node(1), Some(Node::Input(0)));
        assert_eq!(aig.node(2), Some(Node::Latch(l)));
        assert_eq!(aig.node(3), Some(Node::And(x, Lit::new(2, false))));
        assert_eq!(aig.node(5), None);
        let ins: Vec<_> = aig.inputs().collect();
        assert_eq!(ins, vec![("x", 1), ("y", 4)]);
    }

    #[test]
    fn foreign_literals_are_refused() {
        let mut b = AigBuilder::new();
        let x = b.input("x");
        b.output("o", Lit::from_raw(40));
        let _ = x;
        assert!(matches!(
            b.finish(),
            Err(AigError::LiteralOutOfRange { raw: 40, .. })
        ));

        let mut b = AigBuilder::new();
        let x = b.input("x");
        let _ = b.and(x, Lit::from_raw(6));
        let _ = b.input("y");
        assert!(matches!(
            b.finish(),
            Err(AigError::ForwardReference { var: 2, raw: 6 })
        ));
    }
}
