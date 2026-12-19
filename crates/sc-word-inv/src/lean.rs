//! The Lean text that checks an invariant.
//!
//! The text goes after the export of the design (`sc-word-lean`), in one namespace `ScInv`:
//!
//! - `inv : State -> Bool`, the invariant as a circuit of `let`s over the bits of the state;
//! - `inv_base`: after a step with the reset held, `inv` holds, whatever the state before;
//! - `inv_ind`: `inv s` implies `inv (next i s f)` for all inputs and free values;
//! - `inv_safe`: `inv s` implies that the property output is all ones, for all inputs and free
//!   values;
//! - `Reach`: the states after one or more steps, the first one with the reset held, and
//!   `reach_safe`, the property for every reachable state.
//!
//! Each is closed by `simp only` on the definitions of the export and `bv_decide`. The check of
//! these theorems by Lean is the only thing that makes the invariant a proof.

use std::fmt::Write as _;

use crate::invariant::{Invariant, Node};
use crate::model::InvModel;

fn lit(l: u32) -> String {
    match (l >> 1, l & 1) {
        (0, 0) => "false".to_owned(),
        (0, _) => "true".to_owned(),
        (n, 0) => format!("n{n}"),
        (n, _) => format!("(!n{n})"),
    }
}

/// The text of the theorems for `inv` of model `m`.
///
/// Cost: linear in the nodes of the invariant.
#[must_use]
pub fn theorems(m: &InvModel, inv: &Invariant) -> String {
    let top = &m.layout.namespace;
    let unfold: Vec<String> = m
        .layout
        .namespaces
        .iter()
        .flat_map(|n| [format!("{n}.next"), format!("{n}.outputs")])
        .collect();
    let unfold = format!("sc_ops, {}", unfold.join(", "));
    let depth = 1000 + 8 * inv.nodes.len();
    let mut t = String::new();
    let _ = writeln!(
        t,
        "\nset_option linter.unusedSimpArgs false\nset_option linter.unusedVariables false\n\nnamespace ScInv\n"
    );
    let _ = writeln!(t, "set_option maxRecDepth {depth} in");
    let _ = writeln!(t, "def inv (s : {top}.State) : Bool :=");
    for (k, n) in inv.nodes.iter().enumerate() {
        match n {
            Node::False | Node::Input(_) => {}
            Node::Bit(b) => {
                let leaf = &m.layout.regs[b.reg];
                let _ = writeln!(
                    t,
                    "  let n{k} : Bool := s.{}.getLsbD {}",
                    leaf.path,
                    leaf.offset + b.bit
                );
            }
            Node::And(a, b) => {
                let _ = writeln!(t, "  let n{k} : Bool := {} && {}", lit(*a), lit(*b));
            }
        }
    }
    let conj: Vec<String> = inv.roots.iter().map(|r| lit(*r)).collect();
    let _ = writeln!(
        t,
        "  {}\n",
        if conj.is_empty() {
            "true".to_owned()
        } else {
            conj.join(" && ")
        }
    );
    let (hyp, hyp_arg, init_pat) = match &m.spec.reset {
        Some(r) => {
            let field = m
                .layout
                .inputs
                .iter()
                .find(|p| p.port == r.port)
                .map_or_else(|| r.port.clone(), |p| p.field.clone());
            let level = if r.active_low { "0#1" } else { "1#1" };
            (format!(" (hr : i.{field} = {level})"), " hr", " hr")
        }
        None => (String::new(), "", ""),
    };
    let _ = writeln!(
        t,
        "set_option maxRecDepth {depth} in\ntheorem inv_base (i : {top}.Inputs) (s : {top}.State) \
         (f : {top}.Free){hyp} :\n    inv ({top}.next i s f) = true := by\n  \
         simp only [inv, {unfold}]\n  bv_decide\n"
    );
    let _ = writeln!(
        t,
        "set_option maxRecDepth {depth} in\ntheorem inv_ind (i : {top}.Inputs) (s : {top}.State) \
         (f : {top}.Free) (h : inv s = true) :\n    inv ({top}.next i s f) = true := by\n  \
         simp only [inv, {unfold}] at h ⊢\n  bv_decide\n"
    );
    let prop = m.layout.outputs.iter().find(|p| p.port == m.spec.property);
    let (pfield, pw) = prop.map_or((m.spec.property.clone(), 1), |p| (p.field.clone(), p.width));
    let _ = writeln!(
        t,
        "set_option maxRecDepth {depth} in\ntheorem inv_safe (i : {top}.Inputs) (s : {top}.State) \
         (f : {top}.Free) (h : inv s = true) :\n    ({top}.outputs i s f).{pfield} = (-1 : BitVec {pw}) := by\n  \
         simp only [inv, {unfold}] at h ⊢\n  bv_decide\n"
    );
    let _ = writeln!(
        t,
        "/-- The states after one or more steps; the first step has the reset held. -/\n\
         inductive Reach : {top}.State → Prop\n  \
         | init (i : {top}.Inputs) (s : {top}.State) (f : {top}.Free){hyp} : Reach ({top}.next i s f)\n  \
         | step (i : {top}.Inputs) (s : {top}.State) (f : {top}.Free) : Reach s → Reach ({top}.next i s f)\n"
    );
    let _ = writeln!(
        t,
        "theorem reach_inv {{s : {top}.State}} (h : Reach s) : inv s = true := by\n  \
         induction h with\n  | init i s f{init_pat} => exact inv_base i s f{hyp_arg}\n  \
         | step i s f _ ih => exact inv_ind i s f ih\n"
    );
    let _ = writeln!(
        t,
        "theorem reach_safe {{s : {top}.State}} (h : Reach s) (i : {top}.Inputs) (f : {top}.Free) :\n    \
         ({top}.outputs i s f).{pfield} = (-1 : BitVec {pw}) :=\n  inv_safe i s f (reach_inv h)\n\n\
         end ScInv\n\n#print axioms ScInv.reach_safe"
    );
    t
}
