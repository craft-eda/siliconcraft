//! The reset and clock facts of the input bits of every module.
//!
//! One pass over the instance tree, callers before callees, in time linear in the instance pins.
//! A fact says that an input bit of a module is, through instance pins and complements only (no
//! logic), a port bit of an uninstantiated top that the run lists: a reset port at its active
//! level (`equiv.resets`) or the clock port (`equiv.clock`). The fact of a callee input is the
//! meet over all its instances: it holds only when every instance gives the same fact, so a
//! module that one instance drives with a reset and another with a signal has none.
//!
//! The trace ends at the ports of the uninstantiated modules (the run's tops). A module that
//! something instantiates is never a root, also when it is one of the elaboration's tops. A kept
//! module (`kept`) gets no fact on its inputs, whatever drives them: no reset fact crosses its
//! ports. A kept module that nothing instantiates is a top and is seeded like any other.
//!
//! The pass is serial: the order is inherently top-down (a callee waits for its callers) and
//! the work is one visit per instance pin.

use sc_bit::{BInstId, BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind};

/// The reset ports of the run and the clock port.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch for each reading of the step, set by the knobs or by the check"
)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HoldInputs {
    /// The listed reset ports with their active level (`true` is high), sorted by name.
    pub resets: Vec<(String, bool)>,
    /// The clock port, if the run names one.
    pub clock: Option<String>,
    /// The port bits of the netlist side that a constraint names (`tops::pins_in`): the
    /// constants that the hold step replaces registers by never fold into them.
    pub pins: crate::specialise::PinKeep,
    /// The facts that the stage `lower` recorded for the survivors of merged groups: the hold
    /// step gives those modules these facts and no new ones, as the golden side does.
    pub selected: crate::specialise::Selected,
    /// Whether `synth.scorr` is on: `synth.check` then also proves the registers that the
    /// register correspondence removed.
    pub scorr: bool,
    /// The steps of the reset phase (`equiv.reset_steps`): the relations of the register
    /// correspondence hold from step `reset_steps` on, the resets active in those steps.
    pub reset_steps: u32,
    /// Set when `synth.seq_constprop` is off in the step that reads the knobs: the pass then
    /// did not run the hold step, and `synth.check` leaves it out too.
    pub skip_hold: bool,
    /// Test hook: `synth.check` takes the hold step as not complete, so a failing recorded
    /// relation is a dependent and not the hard error.
    #[doc(hidden)]
    pub incomplete_hold: bool,
    /// The rounds also read the next state of a flop with an enable as the hashed gates of the
    /// function (see `fixpoint::enable_next`). The golden side of `synth.check` sets it, as the
    /// netlist side may have folded the enable into the data; the stage `dce` leaves it off.
    pub correlate_enables: bool,
}

/// A reset fact: the node is 1 exactly when the port bit `reset` of the list is at its active
/// level, or exactly when it is not, with `inverted`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ResetFact {
    /// The index of the port in `HoldInputs::resets`.
    pub reset: u32,
    /// The bit of that port.
    pub bit: u32,
    /// The node is 1 when the port is NOT at its active level.
    pub inverted: bool,
}

/// A clock fact: the node is the clock port bit, or its complement with `inverted`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ClockFact {
    /// The bit of the clock port.
    pub bit: u32,
    /// The node is the complement of the port.
    pub inverted: bool,
}

/// What is known about one signal.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Fact {
    /// The reset port it follows.
    pub reset: Option<ResetFact>,
    /// The clock port it follows.
    pub clock: Option<ClockFact>,
    /// The signal enters through the inputs of a kept module, in some instance.
    pub via_kept: bool,
}

impl Fact {
    /// Whether the fact says nothing.
    #[must_use]
    pub fn is_none(&self) -> bool {
        self.reset.is_none() && self.clock.is_none() && !self.via_kept
    }

    /// The fact of the complement.
    #[must_use]
    fn flipped(self, compl: bool) -> Fact {
        if !compl {
            return self;
        }
        Fact {
            reset: self.reset.map(|r| ResetFact {
                inverted: !r.inverted,
                ..r
            }),
            clock: self.clock.map(|c| ClockFact {
                inverted: !c.inverted,
                ..c
            }),
            via_kept: self.via_kept,
        }
    }

    /// The meet: what both facts say.
    #[must_use]
    fn meet(self, other: Fact) -> Fact {
        Fact {
            reset: self.reset.filter(|r| other.reset == Some(*r)),
            clock: self.clock.filter(|c| other.clock == Some(*c)),
            via_kept: self.via_kept || other.via_kept,
        }
    }
}

/// The facts of the input bits of every module.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// Per module (by ID): the input nodes with a fact, sorted by node. A node without a fact
    /// is not listed.
    by_module: Vec<Vec<(NodeId, Fact)>>,
    /// Per module: whether it is kept.
    kept: Vec<bool>,
    /// `HoldInputs::correlate_enables`.
    correlate: bool,
}

impl Facts {
    /// Whether the rounds read the enable of a flop as gates too.
    #[must_use]
    pub fn correlate_enables(&self) -> bool {
        self.correlate
    }

    /// The facts of the input bits of every module of `ir`, for the listed ports `inputs`;
    /// `kept` are the keep boundaries.
    #[must_use]
    pub fn compute(ir: &BitIr, inputs: &HoldInputs, kept: &[BModuleId]) -> Facts {
        let n_mod = ir.modules().last().map_or(0, |m| m.index() + 1);
        let mut is_kept = vec![false; n_mod];
        for m in kept {
            if let Some(k) = is_kept.get_mut(m.index()) {
                *k = true;
            }
        }
        // Instances of each module and the number of instances of each callee.
        let mut insts: Vec<Vec<BInstId>> = vec![Vec::new(); n_mod];
        let mut waiting = vec![0u32; n_mod];
        for m in ir.modules() {
            let list = ir.insts_of(m);
            for &i in &list {
                waiting[ir.inst_callee(i).index()] += 1;
            }
            insts[m.index()] = list;
        }
        // The inputs of each module in port order, as (node, bit, name).
        let mut acc: Vec<Option<Vec<Fact>>> = vec![None; n_mod];
        let mut by_module: Vec<Vec<(NodeId, Fact)>> = vec![Vec::new(); n_mod];
        let mut ready: Vec<BModuleId> = Vec::new();
        let mut root = vec![false; n_mod];
        for m in ir.modules() {
            if waiting[m.index()] == 0 {
                root[m.index()] = true;
                ready.push(m);
            }
        }
        while let Some(m) = ready.pop() {
            let ins = input_ports(ir, m);
            let facts: Vec<Fact> = if root[m.index()] {
                // A root: seeded by the listed ports.
                ins.iter()
                    .map(|&(_, bit, port)| seed(ir, inputs, port, bit))
                    .collect()
            } else if is_kept[m.index()] {
                vec![
                    Fact {
                        via_kept: true,
                        ..Fact::default()
                    };
                    ins.len()
                ]
            } else {
                acc[m.index()].take().unwrap_or_default()
            };
            let mut list: Vec<(NodeId, Fact)> = ins
                .iter()
                .zip(&facts)
                .filter(|(_, f)| !f.is_none())
                .map(|(&(node, _, _), &f)| (node, f))
                .collect();
            list.sort_by_key(|&(n, _)| n.raw());
            by_module[m.index()] = list;
            for &i in &insts[m.index()] {
                let callee = ir.inst_callee(i);
                let pins: Vec<Fact> = ir
                    .inst_inputs(i)
                    .into_iter()
                    .map(|l| lit_fact(&by_module[m.index()], ir, l))
                    .collect();
                let slot = &mut acc[callee.index()];
                match slot {
                    None => *slot = Some(pins),
                    Some(have) => {
                        for (h, p) in have.iter_mut().zip(pins) {
                            *h = h.meet(p);
                        }
                    }
                }
                let w = &mut waiting[callee.index()];
                *w -= 1;
                if *w == 0 {
                    ready.push(callee);
                }
            }
        }
        Facts {
            by_module,
            kept: is_kept,
            correlate: inputs.correlate_enables,
        }
    }

    /// The fact of the literal `l` read in module `m`: the fact of its input node, flipped by
    /// the complement. A literal of any other node has none.
    #[must_use]
    pub fn of_lit(&self, ir: &BitIr, m: BModuleId, l: Lit) -> Fact {
        self.by_module
            .get(m.index())
            .map_or_else(Fact::default, |v| lit_fact(v, ir, l))
    }

    /// Whether `m` is a keep boundary.
    #[must_use]
    pub fn is_kept(&self, m: BModuleId) -> bool {
        self.kept.get(m.index()).copied().unwrap_or(false)
    }
}

/// The input bits of `m` in port order: the node, the bit and the port name.
fn input_ports(ir: &BitIr, m: BModuleId) -> Vec<(NodeId, u32, sc_bit::BStrId)> {
    ir.ports_of(m)
        .into_iter()
        .filter_map(|p| {
            let info = ir.port_info(p);
            (info.dir == BitPortDir::In)
                .then(|| (Lit::from_raw(info.driver).node(), info.bit, info.name))
        })
        .collect()
}

fn lit_fact(list: &[(NodeId, Fact)], ir: &BitIr, l: Lit) -> Fact {
    let n = l.node();
    if n.raw() == 0 || ir.node_kind(n) != NodeKind::Input {
        return Fact::default();
    }
    list.binary_search_by_key(&n.raw(), |&(k, _)| k.raw())
        .map_or_else(|_| Fact::default(), |i| list[i].1.flipped(l.is_compl()))
}

fn seed(ir: &BitIr, inputs: &HoldInputs, port: sc_bit::BStrId, bit: u32) -> Fact {
    let name = ir.str(port);
    let reset = inputs
        .resets
        .binary_search_by(|(n, _)| n.as_str().cmp(name))
        .ok()
        .map(|i| ResetFact {
            reset: u32::try_from(i).unwrap_or(u32::MAX),
            bit,
            // The port node is 1 when the port is high: active only for an active-high reset.
            inverted: !inputs.resets[i].1,
        });
    let clock = (inputs.clock.as_deref() == Some(name)).then_some(ClockFact {
        bit,
        inverted: false,
    });
    Fact {
        reset,
        clock,
        via_kept: false,
    }
}
