//! The backward trace of a clock or an asynchronous control to a top input, through buffers,
//! inverters and, for a clock, clock gates and logic that is transparent under the test
//! constants, across module boundaries. It also stops at a given set of root pin crossings
//! ([`Roots`]).
//!
//! One [`Tracer`] belongs to one task (one flop and one mode); it keeps the nets that SAT proved
//! constant (the overlay) and the nets it could not decide.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, NetId, PinId, PortId};
use craft_db::library::{ClockGate, ClockPass, GateTest, Master, MasterClass};

use crate::cone::{Proved, is_comb_driven, prove_const};
use crate::model::{Drv, Model};
use crate::propagate::Values;
use crate::value::{V3, eval};

/// What the trace is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A clock: it follows gates that are open in shift and transparent logic.
    Clock,
    /// A clock in the working design: it follows every clock gate through its clock pin, whatever
    /// its enable, and records the gates on the way in [`Tracer::gates`]. Other logic is followed
    /// as for [`Kind::Clock`].
    ClockThroughGates,
    /// An asynchronous control: it follows repeaters only.
    Control,
}

/// Where a trace ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Traced {
    /// A top input port, with the parity of the inverters on the way.
    Port { port: PortId, inverted: bool },
    /// A root pin crossing (see [`Roots`]), with the parity of the inverters from the start to
    /// it; the gates of [`Tracer::gates`] end there.
    Root { inverted: bool },
    /// Anything else; the text names the driver or the reason.
    Stop(String),
}

/// The pin crossings where a trace stops besides the top input ports.
///
/// A root is one instance pin, never a flat net, so the other pins of the same flat net are no
/// roots. The pin means, by its driver:
/// - a cell output pin: the trace stops at the output of that cell;
/// - an output pin of a module instance (the child side): the trace stops before it enters the
///   module;
/// - an input pin of a module instance (the parent side of a port crossing): the trace stops when
///   it leaves the module through that port.
///
/// A trace that starts inside a module and never crosses the pin does not meet it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Roots {
    pins: BTreeSet<PinId>,
}

impl Roots {
    /// No roots: only the top input ports end a trace.
    #[must_use]
    pub fn none() -> Roots {
        Roots::default()
    }

    /// Adds the instance pin `pin` as a root.
    pub fn insert(&mut self, pin: PinId) {
        self.pins.insert(pin);
    }

    /// Whether `pin` is a root.
    #[must_use]
    pub fn contains(&self, pin: PinId) -> bool {
        self.pins.contains(&pin)
    }

    /// The number of roots.
    #[must_use]
    pub fn len(&self) -> usize {
        self.pins.len()
    }

    /// Whether there is no root.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.pins.is_empty()
    }
}

impl FromIterator<PinId> for Roots {
    fn from_iter<I: IntoIterator<Item = PinId>>(it: I) -> Roots {
        Roots {
            pins: it.into_iter().collect(),
        }
    }
}

/// What a clock gate does in shift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateState {
    /// The enable or the test pin is 1.
    Open,
    /// The test pin is tied to 0: the stage `scan` wires it to the test signal.
    TiedOff,
    /// The test pin is driven by logic that the test constants do not fix.
    Logic,
    /// The cell has no test pin and its enable is not 1.
    NoTestPin,
}

/// The tracer of one task.
pub struct Tracer<'a, 'm> {
    pub m: &'a Model<'m>,
    vals: &'a Values,
    roots: Roots,
    conflicts: u64,
    overlay: Vec<(usize, usize, bool)>,
    tried: Vec<(usize, usize)>,
    /// The nets the solver could not decide, as text.
    pub undecided: Vec<String>,
    /// The clock gates the last [`Kind::ClockThroughGates`] trace passed, from the flop to the
    /// port: the module row and the instance of each.
    pub gates: Vec<(usize, InstId)>,
}

fn is_transparent(s0: V3, s1: V3) -> Option<bool> {
    match (s0, s1) {
        (V3::Zero, V3::One) => Some(false),
        (V3::One, V3::Zero) => Some(true),
        _ => None,
    }
}

impl<'a, 'm> Tracer<'a, 'm> {
    pub fn new(m: &'a Model<'m>, vals: &'a Values, conflicts: u64) -> Tracer<'a, 'm> {
        Tracer {
            m,
            vals,
            roots: Roots::none(),
            conflicts,
            overlay: Vec::new(),
            tried: Vec::new(),
            undecided: Vec::new(),
            gates: Vec::new(),
        }
    }

    /// The tracer that also stops at `roots`; the default is none.
    #[must_use]
    pub fn with_roots(mut self, roots: Roots) -> Tracer<'a, 'm> {
        self.roots = roots;
        self
    }

    /// The value of the net at local index `ix` of module row `mi`, with the nets SAT proved.
    pub fn val(&self, mi: usize, ix: usize) -> V3 {
        if let Some(o) = self.overlay.iter().find(|o| o.0 == mi && o.1 == ix) {
            return V3::from_bool(o.2);
        }
        self.vals.get(mi, ix)
    }

    /// The name of a net, with its module path.
    pub fn net_name(&self, mi: usize, ix: usize) -> String {
        let d = self.m.d;
        let net = self.m.mods[mi].nets[ix];
        let base = d.net_name(net);
        let local = match d.nets.bit_of(net) {
            Some(b) => craft_core::names::bus_bit_name(&base, b),
            None => base.into_owned(),
        };
        let p = &self.m.paths[mi];
        craft_core::hier_name::object(p, &local)
    }

    /// The value of a net that is unknown after the propagation, asked of the solver once.
    ///
    /// # Errors
    /// A solver job error.
    pub fn refine(&mut self, mi: usize, ix: usize) -> Result<V3, Diagnostic> {
        let v = self.val(mi, ix);
        if v != V3::X || self.tried.contains(&(mi, ix)) {
            return Ok(v);
        }
        self.tried.push((mi, ix));
        if !is_comb_driven(self.m, mi, ix) {
            // A port, a sequential output or an instance output is a free value.
            return Ok(V3::X);
        }
        let p = prove_const(self.m, self.vals, mi, ix, self.conflicts)?;
        match p {
            Proved::Const(b) => self.overlay.push((mi, ix, b)),
            Proved::Undecided => {
                let n = self.net_name(mi, ix);
                self.undecided.push(n);
            }
            Proved::Free => {}
        }
        Ok(V3::of_proved(p))
    }

    /// The value of the pin `pix` of `master` on `inst`: its net's value, unknown when the pin
    /// is not connected.
    fn pin_value(&self, mi: usize, nets: &[Option<usize>], pix: u16) -> V3 {
        nets.get(usize::from(pix))
            .copied()
            .flatten()
            .map_or(V3::X, |ix| self.val(mi, ix))
    }

    fn nets_of(&self, mi: usize, inst: InstId, master: &Master) -> Vec<Option<usize>> {
        let md = &self.m.mods[mi];
        self.m
            .pin_map(inst, master)
            .iter()
            .map(|p| p.and_then(|p| self.m.pin_net(p)).and_then(|n| md.net_ix(n)))
            .collect()
    }

    /// The driver of a pin as text: `inst/pin`.
    fn driver_text(&self, mi: usize, inst: InstId, master: &Master, pix: u16) -> String {
        format!(
            "`{}`",
            craft_core::hier_name::object(
                &self.m.full_name(mi, inst),
                &master.pins[usize::from(pix)].name
            )
        )
    }

    /// What the clock gate `inst` does in shift.
    ///
    /// # Errors
    /// A solver job error.
    pub fn gate_state(
        &mut self,
        mi: usize,
        inst: InstId,
        master: &Master,
        g: &ClockGate,
    ) -> Result<GateState, Diagnostic> {
        let nets = self.nets_of(mi, inst, master);
        let en = nets.get(usize::from(g.enable)).copied().flatten();
        let te = g
            .test_pin
            .and_then(|p| nets.get(usize::from(p)).copied().flatten());
        let mut open = false;
        let mut te_v = V3::X;
        if let Some(t) = te {
            te_v = self.val(mi, t);
            if te_v == V3::X {
                te_v = self.refine(mi, t)?;
            }
            open |= te_v == V3::One;
        }
        if !open && let Some(e) = en {
            let mut v = self.val(mi, e);
            if v == V3::X {
                v = self.refine(mi, e)?;
            }
            open |= v == V3::One;
        }
        Ok(if open {
            GateState::Open
        } else if g.test_pin.is_none() || g.test == GateTest::Absent {
            GateState::NoTestPin
        } else if te_v == V3::Zero {
            GateState::TiedOff
        } else {
            GateState::Logic
        })
    }

    /// Follows `net` of module row `mi` back to a top input port.
    ///
    /// # Errors
    /// A solver job error.
    #[allow(clippy::too_many_lines, reason = "one walk over the kinds of driver")]
    pub fn trace(&mut self, kind: Kind, mut mi: usize, net: NetId) -> Result<Traced, Diagnostic> {
        let m = self.m;
        let d = m.d;
        self.gates.clear();
        let Some(mut ix) = m.mods[mi].net_ix(net) else {
            return Ok(Traced::Stop("a net that is not in its module".to_owned()));
        };
        let mut inverted = false;
        let mut visited: Vec<(usize, usize)> = Vec::new();
        loop {
            if visited.contains(&(mi, ix)) {
                return Ok(Traced::Stop(format!(
                    "a loop through net `{}`",
                    self.net_name(mi, ix)
                )));
            }
            visited.push((mi, ix));
            if let Some(b) = self.val(mi, ix).known() {
                return Ok(Traced::Stop(format!(
                    "net `{}`, which is {} under the test constants",
                    self.net_name(mi, ix),
                    u8::from(b)
                )));
            }
            let md = &m.mods[mi];
            match md.driver[ix] {
                Drv::None => {
                    return Ok(Traced::Stop(format!(
                        "net `{}`, which nothing drives",
                        self.net_name(mi, ix)
                    )));
                }
                Drv::Multi => {
                    return Ok(Traced::Stop(format!(
                        "net `{}`, which has several drivers",
                        self.net_name(mi, ix)
                    )));
                }
                Drv::Port(p) => match md.parent {
                    None => return Ok(Traced::Port { port: p, inverted }),
                    Some((pm, inst)) => {
                        let key = (d.ports.name.get(p.raw()).raw(), *d.ports.bit.get(p.raw()));
                        let up_pin = m.pin_by_key(inst, key);
                        if up_pin.is_some_and(|pin| self.roots.contains(pin)) {
                            return Ok(Traced::Root { inverted });
                        }
                        let up = up_pin
                            .and_then(|pin| m.pin_net(pin))
                            .and_then(|n| m.mods[pm].net_ix(n));
                        let Some(up) = up else {
                            return Ok(Traced::Stop(format!(
                                "net `{}`, whose port is not connected above",
                                self.net_name(mi, ix)
                            )));
                        };
                        mi = pm;
                        ix = up;
                    }
                },
                Drv::Child { pin, inst } => {
                    if self.roots.contains(pin) {
                        return Ok(Traced::Root { inverted });
                    }
                    let inner = m.child_of(inst).and_then(|c| {
                        m.mods[c]
                            .port_by_key(m.pin_key(pin))
                            .and_then(|p| d.ports.net_of(p))
                            .and_then(|n| m.mods[c].net_ix(n).map(|i| (c, i)))
                    });
                    let Some((c, i)) = inner else {
                        return Ok(Traced::Stop(format!(
                            "net `{}`, whose module output is not connected inside",
                            self.net_name(mi, ix)
                        )));
                    };
                    mi = c;
                    ix = i;
                }
                Drv::Cell {
                    pin: out_pin,
                    inst,
                    ix: pix,
                } => {
                    if self.roots.contains(out_pin) {
                        return Ok(Traced::Root { inverted });
                    }
                    let Some(master) = m.master(inst) else {
                        return Ok(Traced::Stop(format!("net `{}`", self.net_name(mi, ix))));
                    };
                    let text = self.driver_text(mi, inst, master, pix);
                    let nets = self.nets_of(mi, inst, master);
                    let source = (0..u16::try_from(master.pins.len()).unwrap_or(0))
                        .find_map(|f| master.clock_pass(f, pix).map(|p| (f, p)));
                    if let Some((input, pass @ (ClockPass::Passes | ClockPass::Inverts))) = source {
                        let Some(i) = nets.get(usize::from(input)).copied().flatten() else {
                            return Ok(Traced::Stop(format!("{text}, whose input is open")));
                        };
                        inverted ^= pass == ClockPass::Inverts;
                        ix = i;
                        continue;
                    }
                    if kind == Kind::Control {
                        return Ok(Traced::Stop(text));
                    }
                    let gate = master.seq.as_ref().and_then(|s| s.clock_gate);
                    match (source, gate) {
                        (Some((_, ClockPass::GateInput)), Some(g)) => {
                            if kind == Kind::ClockThroughGates {
                                let Some(i) = nets.get(usize::from(g.clock)).copied().flatten()
                                else {
                                    return Ok(Traced::Stop(format!(
                                        "{text}, whose clock input is open"
                                    )));
                                };
                                self.gates.push((mi, inst));
                                ix = i;
                                continue;
                            }
                            match self.gate_state(mi, inst, master, &g)? {
                                GateState::Open | GateState::TiedOff => {
                                    let Some(i) = nets.get(usize::from(g.clock)).copied().flatten()
                                    else {
                                        return Ok(Traced::Stop(format!(
                                            "{text}, whose clock input is open"
                                        )));
                                    };
                                    ix = i;
                                }
                                GateState::Logic => {
                                    return Ok(Traced::Stop(format!(
                                        "{text}, a clock gate whose test enable is driven by logic that the test constants do not fix"
                                    )));
                                }
                                GateState::NoTestPin => {
                                    return Ok(Traced::Stop(format!(
                                        "{text}, a clock gate with no test enable that is not open in shift"
                                    )));
                                }
                            }
                        }
                        _ if master.seq.is_none() && master.class == MasterClass::Core => {
                            match self.through_logic(mi, inst, master, pix, &nets)? {
                                Ok((i, inv)) => {
                                    inverted ^= inv;
                                    ix = i;
                                }
                                Err(why) => return Ok(Traced::Stop(format!("{text}, {why}"))),
                            }
                        }
                        _ => return Ok(Traced::Stop(text)),
                    }
                }
            }
        }
    }

    /// The input of the combinational cell that a clock passes under the test constants, and
    /// whether it inverts; or why there is none.
    fn through_logic(
        &mut self,
        mi: usize,
        inst: InstId,
        master: &Master,
        pix: u16,
        nets: &[Option<usize>],
    ) -> Result<Result<(usize, bool), String>, Diagnostic> {
        let _ = inst;
        let Some(f) = master.pins[usize::from(pix)].function.as_ref() else {
            return Ok(Err("a cell without a function".to_owned()));
        };
        let inputs: Vec<u16> = master
            .pins
            .iter()
            .enumerate()
            .filter(|(i, p)| {
                p.direction == craft_db::library::PinDirection::Input && nets[*i].is_some()
            })
            .map(|(i, _)| u16::try_from(i).unwrap_or(u16::MAX))
            .collect();
        for round in 0..2 {
            let mut found: Vec<(usize, bool)> = Vec::new();
            for &q in &inputs {
                let Some(qn) = nets[usize::from(q)] else {
                    continue;
                };
                if self.val(mi, qn) != V3::X {
                    continue;
                }
                let at = |v: V3| {
                    eval(f, &|p| {
                        if p == q {
                            v
                        } else {
                            self.pin_value(mi, nets, p)
                        }
                    })
                };
                if let Some(inv) = is_transparent(at(V3::Zero), at(V3::One)) {
                    found.push((qn, inv));
                }
            }
            if found.len() == 1 {
                return Ok(Ok(found[0]));
            }
            if round == 1 || found.len() > 1 {
                return Ok(Err(if found.is_empty() {
                    "which the clock does not pass under the test constants".to_owned()
                } else {
                    "with more than one input that the clock can pass".to_owned()
                }));
            }
            // Nothing is transparent: the unknown inputs may be constants that the
            // propagation missed.
            let unknown: Vec<usize> = inputs
                .iter()
                .filter_map(|&q| nets[usize::from(q)])
                .filter(|&n| self.val(mi, n) == V3::X)
                .collect();
            let mut changed = false;
            for n in unknown {
                changed |= self.refine(mi, n)? != V3::X;
            }
            if !changed {
                return Ok(Err(
                    "which the clock does not pass under the test constants".to_owned(),
                ));
            }
        }
        Ok(Err(
            "which the clock does not pass under the test constants".to_owned(),
        ))
    }
}

/// The pin and the edge of a clock condition: `CLK` is the rising edge of the pin, `!CLK` the
/// falling edge. `None` for any other condition.
pub fn clock_edge(f: &craft_db::library::Function) -> Option<(u16, bool)> {
    use craft_db::library::{FnVar, Function};
    if let Function::TruthTable { vars, bits } = f
        && let [FnVar::Pin(p)] = vars.as_slice()
    {
        return match bits & 0b11 {
            0b10 => Some((*p, true)),
            0b01 => Some((*p, false)),
            _ => None,
        };
    }
    None
}
