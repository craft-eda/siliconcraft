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
//! With a monitor (`crate::monitor`) the text also defines `mon_in` (the inputs of the monitor
//! read from the inputs, the state and the outputs of the design), `mon_out`, `asm` (every
//! `assume_*` output is all ones) and `prp` (every other output is all ones); the monitor has its
//! own free values `g`. The theorems then read:
//!
//! - `inv_base`: unchanged (the first step has no assumption);
//! - `inv_ind`: `asm i s f g = true` and `inv s = true` imply `inv (next i s f) = true`;
//! - `inv_safe`: the same hypotheses imply `prp i s f g = true`;
//! - `Reach.init` is unchanged, `Reach.step` takes `asm i s f g = true` for the step it makes;
//!   `reach_safe`: `Reach s` and `asm i s f g = true` imply `prp i s f g = true`.
//!
//! Each is closed by `simp only` on the definitions of the export and `bv_decide`. The check of
//! these theorems by Lean is the only thing that makes the invariant a proof.

use std::fmt::Write as _;

use crate::invariant::{Invariant, Node};
use sc_word_lean::PortField;

use crate::model::{InvModel, Property};
use crate::monitor::{MonitorInfo, Source};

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
#[allow(
    clippy::too_many_lines,
    reason = "one text: the definitions and the theorems in order"
)]
pub fn theorems(m: &InvModel, inv: &Invariant) -> String {
    let top = &m.layout.namespace;
    let unfold: Vec<String> = m
        .layout
        .namespaces
        .iter()
        .flat_map(|n| [format!("{n}.next"), format!("{n}.outputs")])
        .collect();
    let mut unfold = format!("sc_ops, {}", unfold.join(", "));
    let mon = m.monitor.as_ref();
    let mon_ns = mon.map(|i| i.layout.namespace.clone());
    if let Some(i) = mon {
        for n in &i.layout.namespaces {
            let _ = write!(unfold, ", {n}.outputs");
        }
        unfold.push_str(", asm, prp, mon_out, mon_in");
    }
    let gparam = mon_ns
        .as_ref()
        .map_or(String::new(), |n| format!(" (g : {n}.Free)"));
    let hyp_asm = if mon.is_some() {
        " (ha : asm i s f g = true)"
    } else {
        ""
    };
    let (gargs, haarg) = if mon.is_some() {
        (" g", " ha")
    } else {
        ("", "")
    };
    let at_h = if mon.is_some() { "h ha" } else { "h" };
    let depth = 1000 + 8 * inv.nodes.len();
    let mut t = String::new();
    let _ = writeln!(
        t,
        "\nset_option linter.unusedSimpArgs false\nset_option linter.unusedVariables false\n\nnamespace ScInv\n"
    );
    if let Some(info) = mon {
        t.push_str(&monitor_defs(m, info));
    }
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
         (f : {top}.Free){gparam}{hyp_asm} (h : inv s = true) :\n    inv ({top}.next i s f) = true := by\n  \
         simp only [inv, {unfold}] at {at_h} ⊢\n  bv_decide\n"
    );
    let goal = match &m.spec.property {
        Property::Port(name) => {
            let prop = m.layout.outputs.iter().find(|p| &p.port == name);
            let (pfield, pw) = prop.map_or((name.clone(), 1), |p| (p.field.clone(), p.width));
            format!("({top}.outputs i s f).{pfield} = (-1 : BitVec {pw})")
        }
        Property::Module(_) => "prp i s f g = true".to_owned(),
    };
    let _ = writeln!(
        t,
        "set_option maxRecDepth {depth} in\ntheorem inv_safe (i : {top}.Inputs) (s : {top}.State) \
         (f : {top}.Free){gparam}{hyp_asm} (h : inv s = true) :\n    {goal} := by\n  \
         simp only [inv, {unfold}] at {at_h} ⊢\n  bv_decide\n"
    );
    let _ = writeln!(
        t,
        "/-- The states after one or more steps; the first step has the reset held. -/\n\
         inductive Reach : {top}.State → Prop\n  \
         | init (i : {top}.Inputs) (s : {top}.State) (f : {top}.Free){hyp} : Reach ({top}.next i s f)\n  \
         | step (i : {top}.Inputs) (s : {top}.State) (f : {top}.Free){gparam}{hyp_asm} : Reach s → Reach ({top}.next i s f)\n"
    );
    let step_pat = if mon.is_some() {
        "i s f g ha _ ih"
    } else {
        "i s f _ ih"
    };
    let _ = writeln!(
        t,
        "theorem reach_inv {{s : {top}.State}} (h : Reach s) : inv s = true := by\n  \
         induction h with\n  | init i s f{init_pat} => exact inv_base i s f{hyp_arg}\n  \
         | step {step_pat} => exact inv_ind i s f{gargs}{haarg} ih\n"
    );
    let _ = writeln!(
        t,
        "theorem reach_safe {{s : {top}.State}} (h : Reach s) (i : {top}.Inputs) (f : {top}.Free){gparam}{hyp_asm} :\n    \
         {goal} :=\n  inv_safe i s f{gargs}{haarg} (reach_inv h)\n\n\
         end ScInv\n\n#print axioms ScInv.reach_safe"
    );
    t
}

/// The definitions that state the monitor over the Lean state of the design.
fn monitor_defs(m: &InvModel, info: &MonitorInfo) -> String {
    let top = &m.layout.namespace;
    let mon = &info.layout.namespace;
    let mut t = String::new();
    let _ = writeln!(
        t,
        "/-- The inputs of the monitor: the bits of the state, the inputs and the outputs of the\n    \
         design that the names of its ports select. -/"
    );
    let _ = writeln!(
        t,
        "def mon_in (i : {top}.Inputs) (s : {top}.State) (f : {top}.Free) : {mon}.Inputs := {{"
    );
    for b in &info.binds {
        let (src, lo) = match &b.source {
            Source::Reg(r) => {
                let leaf = &m.layout.regs[*r];
                (format!("s.{}", leaf.path), leaf.offset + b.lo)
            }
            Source::Input(n) => (format!("i.{}", m.layout.inputs[*n].field), b.lo),
            Source::Output(n) => (
                format!("({top}.outputs i s f).{}", m.layout.outputs[*n].field),
                b.lo,
            ),
        };
        let _ = writeln!(
            t,
            "  {} := BitVec.extractLsb' {lo} {} ({src})",
            b.field, b.width
        );
    }
    let _ = writeln!(t, "}}\n");
    let _ = writeln!(
        t,
        "def mon_out (i : {top}.Inputs) (s : {top}.State) (f : {top}.Free) (g : {mon}.Free) :\n    \
         {mon}.Outputs :=\n  {mon}.outputs (mon_in i s f) {{}} g\n"
    );
    let conj = |fields: &[PortField]| {
        if fields.is_empty() {
            "true".to_owned()
        } else {
            fields
                .iter()
                .map(|p| format!("(mon_out i s f g).{} == (-1 : BitVec {})", p.field, p.width))
                .collect::<Vec<_>>()
                .join(" && ")
        }
    };
    let _ = writeln!(
        t,
        "/-- Every `assume_*` output is all ones. -/\ndef asm (i : {top}.Inputs) (s : {top}.State) \
         (f : {top}.Free) (g : {mon}.Free) : Bool :=\n  {}\n",
        conj(&info.assumes)
    );
    let _ = writeln!(
        t,
        "/-- Every other output is all ones. -/\ndef prp (i : {top}.Inputs) (s : {top}.State) \
         (f : {top}.Free) (g : {mon}.Free) : Bool :=\n  {}\n",
        conj(&info.props)
    );
    t
}
