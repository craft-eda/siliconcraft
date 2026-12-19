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
//! With monitors (`crate::monitor`) the state is the product `St` of the state `d` of the design
//! and the state `m` of the composition of the monitors (their registers), and the text defines
//!
//! - `mon_in`: the inputs of the composition, read from the inputs, the state and the outputs
//!   of the design (the pre-state of the step);
//! - `step i s f g : St`: `d := Top.next i s.d f` and `m := Comp.next (mon_in i s.d f) s.m g`,
//!   with `g` the free values of the monitors;
//! - `asm i s f g : Bool`: every `assume_*` output of the composition is all ones, and
//!   `prp i s f g : Bool`: every other output is all ones.
//!
//! The theorems then read (`inv : St -> Bool`):
//!
//! - `inv_base i s f g (hr : reset active) : inv (step i s f g) = true` (no assumption on the
//!   first step);
//! - `inv_ind i s f g (ha : asm i s f g = true) (h : inv s = true) : inv (step i s f g) = true`;
//! - `inv_safe i s f g (ha) (h) : prp i s f g = true`;
//! - `Reach.init i s f g (hr) : Reach (step i s f g)`, `Reach.step i s f g (ha) : Reach s ->
//!   Reach (step i s f g)`; `reach_safe (h : Reach s) i f g (ha) : prp i s f g = true`.
//!
//! The assumptions read the pre-state of the step (the design, the monitors) and its inputs;
//! nothing constrains the next state.
//!
//! Each is closed by `simp only` on the definitions of the export and `bv_decide`. The check of
//! these theorems by Lean is the only thing that makes the invariant a proof.

use std::fmt::Write as _;

use crate::invariant::{Invariant, Node};
use crate::model::{InvModel, Property};
use crate::monitor::{MonitorInfo, OutPort, Source};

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
    let mon = m.monitor.as_ref();
    let mut unfold: Vec<String> = vec!["sc_ops".to_owned()];
    for n in &m.layout.namespaces {
        unfold.push(format!("{n}.next"));
        unfold.push(format!("{n}.outputs"));
    }
    if let Some(i) = mon {
        for n in &i.layout.namespaces {
            unfold.push(format!("{n}.next"));
            unfold.push(format!("{n}.outputs"));
        }
        unfold.extend(["asm", "prp", "mon_out", "mon_in", "step"].map(str::to_owned));
    }
    let unfold = unfold.join(", ");
    let (sty, gparam, hyp_asm, gargs, haarg, at_h) = match mon {
        Some(i) => (
            "St".to_owned(),
            format!(" (g : {}.Free)", i.layout.namespace),
            " (ha : asm i s f g = true)",
            " g",
            " ha",
            "h ha",
        ),
        None => (format!("{top}.State"), String::new(), "", "", "", "h"),
    };
    let nxt = if mon.is_some() {
        "step i s f g".to_owned()
    } else {
        format!("{top}.next i s f")
    };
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
    let _ = writeln!(t, "noncomputable def inv (s : {sty}) : Bool :=");
    for (k, n) in inv.nodes.iter().enumerate() {
        match n {
            Node::False | Node::Input(_) => {}
            Node::Bit(b) => {
                let leaf = m.leaf(b.reg);
                let _ = writeln!(
                    t,
                    "  let n{k} : Bool := {}.getLsbD {}",
                    m.lean_path(b.reg),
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
        "set_option maxRecDepth {depth} in\ntheorem inv_base (i : {top}.Inputs) (s : {sty}) \
         (f : {top}.Free){gparam}{hyp} :\n    inv ({nxt}) = true := by\n  \
         simp only [inv, {unfold}]\n  bv_decide\n"
    );
    let _ = writeln!(
        t,
        "set_option maxRecDepth {depth} in\ntheorem inv_ind (i : {top}.Inputs) (s : {sty}) \
         (f : {top}.Free){gparam}{hyp_asm} (h : inv s = true) :\n    inv ({nxt}) = true := by\n  \
         simp only [inv, {unfold}] at {at_h} ⊢\n  bv_decide\n"
    );
    let goal = match &m.spec.property {
        Property::Port(name) => {
            let prop = m.layout.outputs.iter().find(|p| &p.port == name);
            let (pfield, pw) = prop.map_or((name.clone(), 1), |p| (p.field.clone(), p.width));
            format!("({top}.outputs i s f).{pfield} = (-1 : BitVec {pw})")
        }
        Property::Monitors(_) => "prp i s f g = true".to_owned(),
    };
    let _ = writeln!(
        t,
        "set_option maxRecDepth {depth} in\ntheorem inv_safe (i : {top}.Inputs) (s : {sty}) \
         (f : {top}.Free){gparam}{hyp_asm} (h : inv s = true) :\n    {goal} := by\n  \
         simp only [inv, {unfold}] at {at_h} ⊢\n  bv_decide\n"
    );
    let _ = writeln!(
        t,
        "/-- The states after one or more steps; the first step has the reset held. -/\n\
         inductive Reach : {sty} → Prop\n  \
         | init (i : {top}.Inputs) (s : {sty}) (f : {top}.Free){gparam}{hyp} : Reach ({nxt})\n  \
         | step (i : {top}.Inputs) (s : {sty}) (f : {top}.Free){gparam}{hyp_asm} : Reach s → Reach ({nxt})\n"
    );
    let step_pat = if mon.is_some() {
        "i s f g ha _ ih"
    } else {
        "i s f _ ih"
    };
    let _ = writeln!(
        t,
        "theorem reach_inv {{s : {sty}}} (h : Reach s) : inv s = true := by\n  \
         induction h with\n  | init i s f{gargs}{init_pat} => exact inv_base i s f{gargs}{hyp_arg}\n  \
         | step {step_pat} => exact inv_ind i s f{gargs}{haarg} ih\n"
    );
    let _ = writeln!(
        t,
        "theorem reach_safe {{s : {sty}}} (h : Reach s) (i : {top}.Inputs) (f : {top}.Free){gparam}{hyp_asm} :\n    \
         {goal} :=\n  inv_safe i s f{gargs}{haarg} (reach_inv h)\n\n\
         end ScInv\n\n#print axioms ScInv.reach_safe"
    );
    t
}

/// The definitions that state the monitors over the Lean state of the design.
fn monitor_defs(m: &InvModel, info: &MonitorInfo) -> String {
    let top = &m.layout.namespace;
    let mon = &info.layout.namespace;
    let mut t = String::new();
    let _ = writeln!(
        t,
        "/-- The state of the design and of the monitors. -/\nstructure St where\n  d : {top}.State\n  m : {mon}.State\n"
    );
    let _ = writeln!(
        t,
        "/-- The inputs of the composition of the monitors: the bits of the pre-state, the inputs\n    \
         and the outputs of the design that the names of the monitor ports select. -/"
    );
    let _ = writeln!(
        t,
        "def mon_in (i : {top}.Inputs) (d : {top}.State) (f : {top}.Free) : {mon}.Inputs := {{"
    );
    // The clock has a field, which nothing reads.
    let _ = writeln!(t, "  {} := 0#1 -- the clock", info.layout.inputs[0].field);
    for b in &info.binds {
        let (src, lo) = match &b.source {
            Source::Reg(r) => {
                let leaf = &m.layout.regs[*r];
                (format!("d.{}", leaf.path), leaf.offset + b.lo)
            }
            Source::Input(n) => (format!("i.{}", m.layout.inputs[*n].field), b.lo),
            Source::Output(n) => (
                format!("({top}.outputs i d f).{}", m.layout.outputs[*n].field),
                b.lo,
            ),
        };
        let _ = writeln!(
            t,
            "  {} := BitVec.extractLsb' {lo} {} ({src}) -- {}",
            b.field,
            b.width,
            b.text.replace('\\', "")
        );
    }
    let _ = writeln!(t, "}}\n");
    let _ = writeln!(
        t,
        "/-- One clock period of the design and the monitors. -/\ndef step (i : {top}.Inputs) (s : St) \
         (f : {top}.Free) (g : {mon}.Free) : St :=\n  {{ d := {top}.next i s.d f,\n    \
         m := {mon}.next (mon_in i s.d f) s.m g }}\n"
    );
    let _ = writeln!(
        t,
        "def mon_out (i : {top}.Inputs) (s : St) (f : {top}.Free) (g : {mon}.Free) :\n    \
         {mon}.Outputs :=\n  {mon}.outputs (mon_in i s.d f) s.m g\n"
    );
    let conj = |fields: &[OutPort]| {
        if fields.is_empty() {
            "true".to_owned()
        } else {
            fields
                .iter()
                .map(|p| {
                    format!(
                        "(mon_out i s f g).{} == (-1 : BitVec {}) -- {}",
                        p.field, p.width, p.label
                    )
                })
                .collect::<Vec<_>>()
                .join("\n  && ")
        }
    };
    let _ = writeln!(
        t,
        "/-- Every `assume_*` output is all ones. -/\ndef asm (i : {top}.Inputs) (s : St) \
         (f : {top}.Free) (g : {mon}.Free) : Bool :=\n  {}\n",
        conj(&info.assumes)
    );
    let _ = writeln!(
        t,
        "/-- Every other output is all ones. -/\ndef prp (i : {top}.Inputs) (s : St) \
         (f : {top}.Free) (g : {mon}.Free) : Bool :=\n  {}\n",
        conj(&info.props)
    );
    t
}
