//! The files that the checker reads (`sc_equiv_cert::cones`).
//!
//! Two of them are the design: the graph of the step and what its literals are ([`claims`]). They
//! come from the step alone, and they are trusted like the step. The third is the certificate: the
//! register map and the proofs ([`section`], [`map`]). Nothing in it is trusted.

use std::collections::BTreeMap;

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Lit, file_vars};
use sc_equiv_cert::cones::file as cert;
use sc_equiv_cert::cones::logic::Name;
use sc_equiv_model::miter::BadKind;
use sc_equiv_model::step::Step;
use sc_prove::{Cone, ConeError, Linear, Output, Proof, Rule};

use super::map::{Entry, Held, RegisterMap};

/// What the literals of `step.aig` are.
///
/// # Errors
/// What of the step has no place in the file: a compared bit that is no output, enable or cell
/// input, or a port that gold does not have.
pub(crate) fn claims(step: &Step, reset_steps: u32) -> Result<cert::Claims, String> {
    let vars = file_vars(&step.aig);
    let lit = |l: Lit| -> Result<u32, String> {
        let v = u32::try_from(vars[l.var() as usize]).ok();
        let v = v.filter(|v| *v <= u32::MAX >> 1);
        let v = v.ok_or("the step has too many variables")?;
        Ok(v << 1 | u32::from(l.is_negated()))
    };
    let number = |k: usize| u32::try_from(k).map_err(|_| "too many bits".to_owned());
    let mut port_of = BTreeMap::new();
    let mut ports = Vec::new();
    for ((name, width), k) in step.expected.outputs.iter().zip(0..) {
        port_of.insert(name.as_str(), k);
        ports.push(*width);
    }
    let mut out = cert::Claims {
        reset_steps,
        ports,
        pin_bits: step.expected.cell_input_bits,
        register_bits: step.expected.register_bits,
        ..cert::Claims::default()
    };
    for (_, high, input) in &step.resets {
        out.resets.push((lit(*input)?, *high));
    }
    for c in &step.compares {
        let kind = match c.kind {
            BadKind::Output => {
                let port = port_of.get(c.port.as_str());
                cert::Compared::Output(*port.ok_or_else(|| format!("gold has no `{}`", c.port))?)
            }
            BadKind::TristateEnable => cert::Compared::Enable,
            BadKind::CellInput | BadKind::MadeClock => cert::Compared::Pin,
        };
        out.compares.push(cert::Compare {
            kind,
            gold: lit(c.gold)?,
            undefined: lit(c.undefined)?,
            netlist: lit(c.imp)?,
        });
    }
    for g in &step.gold {
        out.registers.push(cert::Register {
            latch: latch_of(step, g.latch).ok_or("a register bit has no latch")?,
            undefined: lit(g.any_undefined)?,
            has_init: g.has_init,
        });
    }
    for b in &step.boxes {
        let inputs = b.inputs.iter().map(|k| number(*k));
        out.cells.push(cert::Cell {
            inputs: inputs.collect::<Result<_, _>>()?,
            outputs: b
                .outputs
                .iter()
                .map(|l| lit(*l))
                .collect::<Result<_, _>>()?,
        });
    }
    for l in &step.undefined {
        out.undefined.push(lit(*l)?);
    }
    for t in &step.ticks {
        out.clocks.push(lit(t.input)?);
    }
    let gold = step.gold.iter().map(|g| g.latch).zip(&step.gold_ticks);
    let imp = step.imp.iter().copied().zip(&step.imp_ticks);
    for (l, clock) in gold.chain(imp) {
        let latch = latch_of(step, l).ok_or("a register bit has no latch")?;
        out.clocked.push((latch, *clock));
    }
    Ok(out)
}

/// The position of the latch of a literal.
fn latch_of(step: &Step, l: Lit) -> Option<u32> {
    match step.aig.node(l.var()) {
        Some(Node::Latch(id)) => u32::try_from(id.index()).ok(),
        _ => None,
    }
}

/// The positions of the latches of some variables.
#[cfg(any(test, feature = "testing"))]
pub(super) fn latches(step: &Step, vars: &[u32]) -> Vec<u32> {
    let of = |v: &u32| latch_of(step, Lit::new(*v, false));
    vars.iter().filter_map(of).collect()
}

/// The name of variable `v` in a question about step `t` of the reset phase, or about one step from
/// any state with `t` 0. A gold register bit is the bit without an entry.
pub(super) fn name(step: &Step, v: u32, t: u32) -> Name {
    match step.aig.node(v) {
        Some(Node::Input(k)) => Name::Input(u32::try_from(k).unwrap_or(u32::MAX), t),
        Some(Node::Latch(id)) => {
            let k = u32::try_from(id.index()).unwrap_or(u32::MAX);
            if v <= step.gold_end {
                Name::Free(k, t)
            } else {
                Name::State(k)
            }
        }
        // No gate is a leaf. The checker refuses the name if one is.
        Some(Node::And(..)) | None => Name::State(u32::MAX),
    }
}

fn entry(step: &Step, to: Lit) -> Option<cert::Entry> {
    Some(if to.is_const() {
        cert::Entry::Constant(to == Lit::TRUE)
    } else {
        cert::Entry::Latch(latch_of(step, to)?, to.is_negated())
    })
}

/// The register map.
pub(super) fn map(step: &Step, map: &RegisterMap) -> Vec<Option<cert::Entry>> {
    (0..step.gold.len())
        .map(|k| entry(step, map.entry(k)?.to))
        .collect()
}

/// The entries of the flops of the netlist, by latch.
pub(super) fn flops(step: &Step, map: &RegisterMap) -> Vec<(u32, cert::Entry)> {
    let of = |(v, e): (u32, Entry)| Some((latch_of(step, Lit::new(v, false))?, entry(step, e.to)?));
    let mut out: Vec<_> = map.flops().filter_map(of).collect();
    out.sort_unstable_by_key(|f| f.0);
    out
}

/// The facts about flops of the netlist.
pub(super) fn facts(step: &Step, map: &RegisterMap) -> Vec<cert::Fact> {
    let latch = |v: &u32| latch_of(step, Lit::new(*v, false)).unwrap_or(u32::MAX);
    let of = |h: &Held| cert::Fact {
        flops: h.fact.flops.iter().map(latch).collect(),
        values: h.fact.values.clone(),
    };
    map.facts().iter().map(of).collect()
}

/// A proof with its graph. `names` gives the name of each leaf of the cone.
///
/// # Errors
/// [`ConeError::TooLarge`] when the gates that the proof adds do not fit.
pub(super) fn section(
    cone: &Cone,
    proof: Proof,
    names: impl Fn(u32) -> Name,
    (reset_step, chosen, facts): (Option<u32>, bool, bool),
) -> Result<cert::Section, ConeError> {
    // The section has a graph of its own, so the gates that the proof adds are gates of it.
    let with = (!proof.gates.is_empty()).then(|| cone.with_gates(&proof.gates));
    let with = with.transpose()?;
    let cone = with.as_ref().unwrap_or(cone);
    let end = u32::try_from(cone.len()).unwrap_or(u32::MAX);
    // The nodes of a section are the constant, the leaves and then the gates.
    let mut to = vec![0u32; cone.len()];
    let mut leaves = Vec::new();
    for n in 1..end {
        if let Some(i) = cone.leaf_of(n) {
            leaves.push(names(i));
            to[n as usize] = u32::try_from(leaves.len()).unwrap_or(u32::MAX);
        }
    }
    let lit = |to: &[u32], l: sc_prove::Lit| to[l.node() as usize] << 1 | u32::from(l.is_compl());
    let mut gates = Vec::with_capacity(cone.len() - leaves.len());
    for n in (1..end).filter(|n| cone.is_gate(*n)) {
        gates.push((cone.is_xor(n), cone.fanins(n).map(|f| lit(&to, f))));
        to[n as usize] = u32::try_from(leaves.len() + gates.len()).unwrap_or(u32::MAX);
    }
    let node = |n: u32| to[n as usize];
    let lit = |l| lit(&to, l);
    let steps = proof.steps.into_iter().map(|s| cert::Step {
        a: lit(s.a),
        b: lit(s.b),
        by: match s.by {
            Rule::Hash(g) => cert::Rule::Hash(node(g)),
            Rule::Table(k) => cert::Rule::Table(k),
            Rule::Sat => cert::Rule::Sat,
            Rule::Parity(k) => cert::Rule::Parity(k),
            Rule::Word(k) => cert::Rule::Word(k),
        },
    });
    let equation = |e: &Linear| match *e {
        Linear::Xor(g) => cert::Linear::Xor(node(g)),
        Linear::And(g) => cert::Linear::And(node(g)),
        Linear::XorOfAnds { g, on, off } => cert::Linear::XorOfAnds {
            g: node(g),
            on: node(on),
            off: node(off),
        },
        Linear::Mux { g, on, off, data } => cert::Linear::Mux {
            g: node(g),
            on: node(on),
            off: node(off),
            data: node(data),
        },
    };
    let adder = |a: &sc_prove::Adder| cert::Adder {
        carry: a.output == Output::Carry,
        out: lit(a.out),
        of: a.of.map(lit),
        gate: node(a.gate),
        times: a.times.words(),
    };
    Ok(cert::Section {
        reset_step,
        chosen,
        facts,
        leaves,
        gates,
        steps: steps.collect(),
        cuts: { proof.cuts.iter() }
            .map(|c| {
                let nodes = |v: &Vec<u32>| v.iter().map(|n| node(*n)).collect();
                cert::Cut {
                    points: nodes(&c.points),
                    gates: [nodes(&c.gates[0]), nodes(&c.gates[1])],
                }
            })
            .collect(),
        parities: { proof.parities.iter() }
            .map(|p| cert::Parity {
                gates: p.gates.iter().map(equation).collect(),
                rest: p.rest.iter().map(|t| t.map(lit)).collect(),
            })
            .collect(),
        words: { proof.words.iter() }
            .map(|w| cert::Word {
                after: w.after,
                bits: w.bits.iter().map(|b| b.map(lit)).collect(),
                adders: w.adders.iter().map(adder).collect(),
            })
            .collect(),
    })
}
