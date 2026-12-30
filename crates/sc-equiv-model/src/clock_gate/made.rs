//! Clocks that logic, a register or a cell makes: dividers, choices between clocks, unusual gates.
//!
//! A clock input that no clock of the run reaches through wiring, inverters and gates is on a *made clock*. Its
//! root is the bit behind the wiring and the inverters: the output of a register, of logic or of a cell.
//! The root gets a one-bit signal of its own, so it can stand for a clock like the port of one. From there on the trace
//! is that of any clock, with gates, phases and the registers `H` of [`super::levels`]. The value of the
//! root is its logic. What reads it as data reads this value, so a made clock has no level beside it.
//!
//! `crate::miter` pairs the made clocks of the two designs and compares their values.
//!
//! Cost: one trace for each level of made clocks that feed the gates of others, and for each made clock its logic back
//! to registers and inputs.

use std::collections::BTreeSet;

use super::{At, Root, Tracer, follow};
use crate::ir::{Op, SigId};
use crate::rules::Rules;
use crate::seq::{Flat, NodeKind, wire_source};

/// What drives a bit, one step back.
enum Back {
    /// Wiring, an inverter, or a choice whose selector is known: one bit.
    One(At),
    /// Logic: every bit that it reads.
    Many(Vec<At>),
    /// Nothing in this step: an input, a register or a cell.
    End,
}

impl Tracer<'_> {
    /// What the bit `at` reads. The output of a register with an asynchronous reset is its merge node.
    fn back(&mut self, at: At) -> Back {
        let flat = self.flat;
        let fm = &flat.module;
        let Some(i) = self.known.driver_of(at.0) else {
            // The latch of a gate follows its enable, and it is open while its clock is low.
            return match self.latch_of_q.get(&at.0) {
                Some(l) => {
                    let l = &fm.latches[*l];
                    Back::Many(vec![(l.d, at.1), (l.en, 0)])
                }
                None => match self.gate_of_gclk.get(&at.0) {
                    Some(g) => {
                        let g = &fm.clock_gates[*g];
                        Back::Many(vec![(g.clk, 0), (g.en, 0), (g.te, 0)])
                    }
                    None => Back::End,
                },
            };
        };
        if flat.node_kind[i] == NodeKind::Plain {
            if let Some(from) = wire_source(fm, i, at.1) {
                return Back::One(from);
            }
            for a in &fm.nodes[i].args {
                if flat.width(*a) > at.1
                    && let Some(super::Left::Copy(_)) = self.known.left(i, (*a, at.1))
                {
                    return Back::One((*a, at.1));
                }
            }
        }
        let n = &fm.nodes[i];
        let mut args = n.args.clone();
        if let Op::Tristate { en, d } = n.op {
            args.extend([en, d]);
        }
        let bits = args
            .iter()
            .flat_map(|a| (0..flat.width(*a)).map(|b| (*a, b)));
        let bits: Vec<At> = bits.collect();
        Back::Many(
            bits.into_iter()
                .filter(|at| self.known.value(*at).is_none())
                .collect(),
        )
    }

    /// The bit behind the wiring and the inverters before `at`.
    fn source(&mut self, mut at: At) -> At {
        // A chain is no longer than the design, and a cycle ends here too.
        for _ in 0..=self.flat.module.nodes.len() {
            match self.back(at) {
                Back::One(from) => at = from,
                Back::Many(_) | Back::End => break,
            }
        }
        at
    }

    /// The bits that the logic of `at` reads, `at` among them, back to registers, inputs and cells.
    fn cone(&mut self, at: At) -> BTreeSet<At> {
        let mut seen = BTreeSet::new();
        let mut work = vec![at];
        while let Some(at) = work.pop() {
            if !seen.insert(at) {
                continue;
            }
            match self.back(at) {
                Back::One(from) => work.push(from),
                Back::Many(of) => work.extend(of),
                Back::End => {}
            }
        }
        seen
    }

    /// The clocks of the run, by position, whose level the logic of `at` reads.
    pub(super) fn ports_of(&mut self, at: At) -> BTreeSet<usize> {
        let cone = self.cone(at);
        let ports = self.roots.iter().enumerate().filter(|r| !r.1.is_made());
        ports
            .filter(|(_, r)| cone.contains(&r.at))
            .map(|(k, _)| k)
            .collect()
    }

    /// The bits of the clock inputs that no clock reaches: of the registers, the gates, the pins of cells, and
    /// the latches that are no gate of a clock.
    fn missing(&self, recognised: &BTreeSet<usize>) -> BTreeSet<SigId> {
        let fm = &self.flat.module;
        let latches = fm.latches.iter().enumerate();
        let latches = latches.filter(|(l, _)| !recognised.contains(l));
        let inputs = { fm.regs.iter().map(|r| r.clk) }
            .chain(fm.clock_gates.iter().map(|g| g.clk))
            .chain(self.flat.cell_clock.iter().map(|c| c.3))
            .chain(latches.map(|(_, l)| l.en));
        inputs
            .filter(|s| self.flat.width(*s) == 1 && self.gates.net(*s).is_none())
            .collect()
    }
}

/// Finds the made clocks of a design whose clocks of the run are `ports`: the bit that each comes from. An
/// input port that clocks something and that the run neither names nor holds is none.
pub(super) fn find(flat: &Flat, ports: &[Root], held: &[(String, bool)], rules: &Rules) -> Vec<At> {
    let mut made: Vec<At> = Vec::new();
    let is_held = |s: SigId| {
        let name = flat.inputs.iter().find(|i| i.1 == s).map(|i| &i.0);
        name.is_none_or(|n| held.iter().any(|h| h.0 == *n))
    };
    loop {
        let mut roots = ports.to_vec();
        // The signals that `made_roots` gives them.
        let own = (super::u(flat.module.sigs.len())..).map(SigId);
        roots.extend(made.iter().zip(own).map(|(at, sig)| Root::made(*at, sig)));
        let (mut t, recognised) = follow(flat, &roots, held, rules);
        let missing = t.missing(&recognised);
        let mut wants: BTreeSet<At> = missing.into_iter().map(|s| t.source((s, 0))).collect();
        wants.retain(|at| is_held(at.0) && !made.contains(at));
        if wants.is_empty() {
            return made;
        }
        // The clock of a gate comes before what is gated: with it the gate is none of the made clocks.
        let mut first = Vec::new();
        for at in &wants {
            let cone = t.cone(*at);
            if !wants.iter().any(|w| w != at && cone.contains(w)) {
                first.push(*at);
            }
        }
        if first.is_empty() {
            first.extend(wants);
        }
        made.extend(first);
    }
}
