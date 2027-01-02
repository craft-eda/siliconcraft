//! The values that a certificate chooses for undefined bits of gold.
//!
//! Where gold is undefined the netlist may take any value, so gold may take one too. A claim that is
//! left open for free values is made again with these in it. That is right only for an input that
//! stands for an undefined bit: a value for any other input makes the claim one about less than all
//! inputs. So [`Chosen::new`] refuses
//!
//! - a value for an input that the design does not list as an undefined bit,
//! - a value for a bit that the netlist reads,
//! - two values for one bit: gold has one run, so one value at each point of it,
//! - a value that reads anything but register bits of the netlist and inputs of the design of the
//!   same step: no undefined bit, no output of a cell, no register bit of gold, no edge of a clock,
//! - a value that reads a flop with an entry. The claims about one step read the entry in its place,
//!   and the reset phase the flop itself. The two differ while nothing says that the entry holds: in
//!   the phase before it does, and always when no claim reads the flop. Then the bit has two values.
//!
//! A value may read a flop that a fact is about. It is a function of the flop itself in both, never of
//! the legal values that a claim about one step reads in its place, so the bit has one value.

use super::design::{Design, Map, NONE};
use super::file::{Choices, FileError};
use super::logic::{FALSE, Graph, Lit, Name, node};
use crate::aiger::Node;

/// The choices of a certificate after their check.
pub(super) struct Chosen<'a> {
    choices: &'a Choices,
    /// For each input its position in the list of bits, or [`NONE`].
    at: Vec<u32>,
}

impl<'a> Chosen<'a> {
    /// Checks the choices.
    ///
    /// # Errors
    /// The first fault.
    pub(super) fn new(
        design: &Design,
        map: &Map<'_>,
        choices: &'a Choices,
    ) -> Result<Chosen<'a>, FileError> {
        let bad = |what: String| Err(FileError::Certificate(what));
        for (n, k) in choices.leaves.iter().zip(0usize..) {
            let known = match *n {
                Name::State(j) => design.is_netlist(j),
                Name::Input(i, 0) => design.is_design_input(i),
                Name::Input(..) | Name::Start(_) | Name::Free(..) => false,
            };
            if !known {
                return bad(format!(
                    "leaf {k} of the choices is no register bit of the netlist and no input of the \
                     design"
                ));
            }
            if matches!(*n, Name::State(j) if map.has_entry(j)) {
                return bad(format!("leaf {k} of the choices is a flop with an entry"));
            }
        }
        let mut end = 1 + choices.leaves.len();
        for (_, of) in &choices.gates {
            if of.iter().any(|l| node(*l) as usize >= end) {
                return bad("a gate of the choices reads a later node".to_owned());
            }
            end += 1;
        }
        let read = design.netlist_reads(!choices.bits.is_empty());
        let mut at = vec![NONE; design.inputs()];
        for ((i, l), k) in choices.bits.iter().zip(0..) {
            if !design.is_undefined(*i) {
                return bad(format!("a value for input {i}, which is no undefined bit"));
            }
            if read[*i as usize] {
                return bad(format!("a value for input {i}, which the netlist reads"));
            }
            if std::mem::replace(&mut at[*i as usize], k) != NONE {
                return bad(format!("two values for the undefined bit {i}"));
            }
            if node(*l) as usize >= end {
                return bad(format!("the value of the undefined bit {i} is no node"));
            }
        }
        Ok(Chosen { choices, at })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.choices.bits.is_empty()
    }

    /// Whether input `k` has a value.
    pub(super) fn has(&self, k: u32) -> bool {
        self.at[k as usize] != NONE
    }

    /// The values of the bits in `graph`, by position in the list; `leaf` gives a latch or an input.
    pub(super) fn values(
        &self,
        graph: &mut Graph,
        leaf: &mut dyn FnMut(&mut Graph, Node) -> Lit,
    ) -> Values<'_> {
        let c = self.choices;
        let mut v = Vec::with_capacity(1 + c.leaves.len() + c.gates.len());
        v.push(FALSE);
        for n in &c.leaves {
            v.push(match *n {
                Name::State(j) => leaf(graph, Node::Latch(j)),
                Name::Input(i, _) => leaf(graph, Node::Input(i)),
                Name::Start(_) | Name::Free(..) => FALSE,
            });
        }
        let of = |v: &[Lit], l: Lit| v[node(l) as usize] ^ (l & 1);
        for (xor, [a, b]) in &c.gates {
            let (a, b) = (of(&v, *a), of(&v, *b));
            v.push(if *xor {
                graph.mux(a, b ^ 1, b)
            } else {
                graph.and(a, b)
            });
        }
        Values {
            at: &self.at,
            bits: c.bits.iter().map(|(_, l)| of(&v, *l)).collect(),
        }
    }
}

/// The values of the bits for one state and the inputs of one step.
pub(super) struct Values<'a> {
    at: &'a [u32],
    bits: Vec<Lit>,
}

impl Values<'_> {
    /// The value of input `k` when it has one.
    pub(super) fn get(&self, k: u32) -> Option<Lit> {
        self.bits.get(self.at[k as usize] as usize).copied()
    }
}
