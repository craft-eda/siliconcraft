//! The invariant of a certificate as a predicate on the registers of the design.
//!
//! rIC3 writes a certificate in the form of certifaiger: a circuit (the witness) whose latches
//! are mapped to latches of the model (a `MAPPING` comment, else `=<n>` in the symbol names, else
//! by position) and whose properties are the lemmas, each a bad literal that must be 0. The
//! invariant is the conjunction of the negated lemmas. Here it is read as a function of the
//! mapped latches only. A lemma that reads a latch that is not a state bit of the design is
//! refused (`WIV0004`): it would not be a predicate on the Lean state. The latch `first` is read
//! as 0: the Lean side speaks about the states after the first step. The latch `ok` (the
//! assumptions held in every step so far) is read as 1: `Reach` only holds such states.
//!
//! A lemma may read an input of the step (an asynchronous reset shows in the property of the same
//! step). The certificate then holds `inv(s, i)` for the inputs `i` of the step. The state
//! invariant is `inv'(s) = for all i, inv(s, i)`: it holds in every reachable state because every
//! input value occurs, it is inductive because the inductive check of the certificate assumes
//! `inv(s, i)` for the input of the step and proves `inv(s', i')` for every next input, and it
//! implies the property for the same reason. It is built by cofactoring the circuit on the
//! inputs that the lemmas read (at most [`MAX_INPUTS`]).
//!
//! The certificate is untrusted. Nothing here decides anything; the Lean check does.

use std::collections::BTreeMap;
use std::io::BufRead;

use sc_api::diag::Diagnostic;
use sc_equiv_cert::aiger::{self, Aig, Node as WNode};

use crate::codes::WIV0004;
use crate::model::{InvModel, StateBit};

/// The most inputs that the lemmas of a certificate may read: the circuit is copied for each
/// assignment of them.
pub const MAX_INPUTS: usize = 8;

/// A node of the invariant circuit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    /// The constant false (node 0).
    False,
    /// An input of the step (only while the certificate is read; the result has none).
    Input(u32),
    /// A bit of the state.
    Bit(StateBit),
    /// The conjunction of two literals.
    And(u32, u32),
}

/// The invariant: a circuit over the bits of the state and the conjunction of `roots`.
///
/// A literal is `2 * node + negated`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invariant {
    /// The nodes; node 0 is the constant false. Operands come before their gate.
    pub nodes: Vec<Node>,
    /// The literals that hold in every reachable state: the negated lemmas.
    pub roots: Vec<u32>,
}

impl Invariant {
    /// The number of gates.
    #[must_use]
    pub fn gates(&self) -> usize {
        self.nodes
            .iter()
            .filter(|n| matches!(n, Node::And(..)))
            .count()
    }

    /// The number of distinct state bits that it reads.
    #[must_use]
    pub fn bits(&self) -> usize {
        self.nodes
            .iter()
            .filter(|n| matches!(n, Node::Bit(_)))
            .count()
    }
}

fn refuse(why: String) -> Vec<Diagnostic> {
    vec![Diagnostic::new(WIV0004, why)]
}

/// Reads the certificate `cert` of the model `m` and builds its invariant.
///
/// Cost: one pass over the witness and one over the cone of its lemmas.
///
/// # Errors
///
/// `WIV0004` for a file that is not read, a mapping that does not read, a lemma that reads an
/// input or a latch that is not a state bit of the design.
pub fn from_certificate(m: &InvModel, cert: impl BufRead) -> Result<Invariant, Vec<Diagnostic>> {
    let w = aiger::read(cert).map_err(|e| refuse(format!("the certificate is not read: {e}")))?;
    // Witness variable to the variable of the model graph, for the shared latches.
    let model_of_file = m.graph_vars();
    let pairs = mapping(&w, 1 + u32::try_from(m.aig.num_inputs()).unwrap_or(0))?;
    let mut shared: BTreeMap<u32, u32> = BTreeMap::new();
    for (wl, ml) in pairs {
        let (wv, mv) = (wl >> 1, ml >> 1);
        if wl & 1 != 0 || ml & 1 != 0 {
            return Err(refuse("the mapping names a negated literal".to_owned()));
        }
        let Some(&g) = model_of_file.get(&u64::from(mv)) else {
            return Err(refuse(format!(
                "the mapping names the model variable {mv}, which is none"
            )));
        };
        shared.insert(wv, g);
    }
    let mut out = Invariant {
        nodes: vec![Node::False],
        roots: Vec::new(),
    };
    let mut done: BTreeMap<u32, u32> = BTreeMap::new();
    done.insert(0, 0);
    for &p in &w.props {
        let lit = visit(m, &w, &shared, p, &mut out, &mut done)?;
        out.roots.push(lit ^ 1);
    }
    close_inputs(out)
}

/// The invariant for all values of the inputs that it reads: one copy of the circuit for each
/// assignment, the roots of all copies together. Without inputs, `inv` itself.
fn close_inputs(inv: Invariant) -> Result<Invariant, Vec<Diagnostic>> {
    let ins: Vec<usize> = inv
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| matches!(n, Node::Input(_)))
        .map(|(k, _)| k)
        .collect();
    if ins.is_empty() {
        return Ok(inv);
    }
    if ins.len() > MAX_INPUTS {
        return Err(refuse(format!(
            "the lemmas read {} inputs; at most {MAX_INPUTS} are closed over",
            ins.len()
        )));
    }
    let mut out = Invariant {
        nodes: vec![Node::False],
        roots: Vec::new(),
    };
    // The state bits are shared by the copies.
    let mut bit_of: BTreeMap<usize, u32> = BTreeMap::new();
    for (k, n) in inv.nodes.iter().enumerate() {
        if let Node::Bit(_) = n {
            let id = u32::try_from(out.nodes.len()).unwrap_or(u32::MAX);
            out.nodes.push(*n);
            bit_of.insert(k, 2 * id);
        }
    }
    for assign in 0u32..(1 << ins.len()) {
        let mut lit_of: Vec<u32> = vec![0; inv.nodes.len()];
        for (k, n) in inv.nodes.iter().enumerate() {
            lit_of[k] = match n {
                Node::False => 0,
                Node::Input(_) => {
                    let j = ins.iter().position(|x| *x == k).unwrap_or(0);
                    u32::from(assign >> j & 1 == 1)
                }
                Node::Bit(_) => bit_of[&k],
                Node::And(a, b) => {
                    let f = |l: u32| lit_of[(l >> 1) as usize] ^ (l & 1);
                    let id = u32::try_from(out.nodes.len()).unwrap_or(u32::MAX);
                    out.nodes.push(Node::And(f(*a), f(*b)));
                    2 * id
                }
            };
        }
        out.roots.extend(
            inv.roots
                .iter()
                .map(|r| lit_of[(r >> 1) as usize] ^ (r & 1)),
        );
    }
    Ok(out)
}

/// The pairs (witness literal, model literal) by the rules of the reference checker.
fn mapping(w: &Aig, first_model_latch: u32) -> Result<Vec<(u32, u32)>, Vec<Diagnostic>> {
    if w.intervention {
        return Err(refuse(
            "the certificate names an intervention mapping".to_owned(),
        ));
    }
    Ok(match &w.comment_map {
        Some(Some(v)) => v.clone(),
        Some(None) => return Err(refuse("the MAPPING comment does not read".to_owned())),
        None if !w.symbol_map.is_empty() => w.symbol_map.clone(),
        None => (0..w.latch_count())
            .map(|j| (2 * (w.first_latch() + j), 2 * (first_model_latch + j)))
            .collect(),
    })
}

#[allow(
    clippy::many_single_char_names,
    reason = "m the model, w the witness, l a literal, v a variable, as in the checker"
)]
/// The literal of the invariant circuit for the witness literal `l`, building its cone. The
/// walk keeps its own stack: the cone of a lemma can be deep.
fn visit(
    m: &InvModel,
    w: &Aig,
    shared: &BTreeMap<u32, u32>,
    l: u32,
    out: &mut Invariant,
    done: &mut BTreeMap<u32, u32>,
) -> Result<u32, Vec<Diagnostic>> {
    let mut stack = vec![l >> 1];
    while let Some(&v) = stack.last() {
        if done.contains_key(&v) {
            stack.pop();
            continue;
        }
        match w.kind(v) {
            WNode::Const => {
                done.insert(v, 0);
                stack.pop();
            }
            WNode::Input(i) => {
                stack.pop();
                let id = u32::try_from(out.nodes.len()).unwrap_or(u32::MAX);
                out.nodes.push(Node::Input(i));
                done.insert(v, 2 * id);
            }
            WNode::Latch(j) => {
                let Some(&g) = shared.get(&v) else {
                    return Err(refuse(format!(
                        "a lemma reads the witness latch {j}, which is no latch of the model (an \
                         auxiliary latch)"
                    )));
                };
                stack.pop();
                if g == m.first {
                    done.insert(v, 0);
                } else if Some(g) == m.ok {
                    // Every state the Lean side speaks about has met the assumptions.
                    done.insert(v, 1);
                } else if let Some(&bit) = m.latches.get(&g) {
                    let id = u32::try_from(out.nodes.len()).unwrap_or(u32::MAX);
                    out.nodes.push(Node::Bit(bit));
                    done.insert(v, 2 * id);
                } else {
                    return Err(refuse(format!(
                        "a lemma reads the model latch {g}, which is no bit of the state"
                    )));
                }
            }
            WNode::And(k) => {
                let [a, b] = w.ands[k as usize];
                let (ra, rb) = (done.get(&(a >> 1)).copied(), done.get(&(b >> 1)).copied());
                if let (Some(ra), Some(rb)) = (ra, rb) {
                    stack.pop();
                    let id = u32::try_from(out.nodes.len()).unwrap_or(u32::MAX);
                    out.nodes.push(Node::And(ra ^ (a & 1), rb ^ (b & 1)));
                    done.insert(v, 2 * id);
                } else {
                    if ra.is_none() {
                        stack.push(a >> 1);
                    }
                    if rb.is_none() {
                        stack.push(b >> 1);
                    }
                }
            }
        }
    }
    Ok(done[&(l >> 1)] ^ (l & 1))
}
