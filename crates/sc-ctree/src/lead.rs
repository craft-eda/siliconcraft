//! Which nets lead to a clock pin, and with that which plain gates a clock passes.
//!
//! A clock passes a plain gate (a cell that is no repeater and no clock gate) only where the
//! output of the gate leads to a clock pin; else the clock is data from the input of the gate on
//! (decision D15 of the design page `design/cts/timer-requirements`). The way goes as the timer
//! follows a clock: through nets and the combinational arcs of the cells
//! (`Master::clock_goes_to`), to a pin that a clock-to-output arc or a check leaves
//! (`Master::is_clock_pin`), and it stops at the source of another clock.
//!
//! Work and memory: the nets behind the plain gates asked for, each looked at once for all
//! questions to one [`Leads`]. The nets of one distance from the gates are read in parallel;
//! serial is the merge of what they found, a few words per net and step.

use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use craft_api::diag::Diagnostic;
use craft_core::id::{NetId, PinId};
use craft_db::library::PinDirection;

use crate::netlist::{View, pin_net};
use crate::record::Obj;
use crate::trace::{GateEnd, Loads, Traced};

/// What is known of the nets asked for and the nets behind them.
pub(crate) struct Leads {
    /// Per net seen: whether it leads to a clock pin.
    nets: BTreeMap<u32, bool>,
    /// The keys of the sources of the clocks, sorted: the way of a clock ends there.
    sources: Vec<u64>,
}

/// What is on one net.
struct Found {
    clock_pin: bool,
    /// The nets behind the cells on it.
    next: Vec<u32>,
}

fn look(v: &View<'_>, loads: &dyn Loads, sources: &[u64], net: u32) -> Found {
    let mut pins = Vec::new();
    loads.pins(NetId::new(net), &mut pins);
    let mut ahead = Vec::new();
    for p in pins {
        if pin_net(v.d, p) != Some(NetId::new(net)) {
            continue;
        }
        let Some((m, ix, inst)) = v.master_pin(p) else {
            continue;
        };
        let Ok(from) = u16::try_from(ix) else {
            continue;
        };
        if m.pins[ix].direction == PinDirection::Output {
            continue;
        }
        if m.is_clock_pin(from) {
            // What is behind the other loads no longer matters for this net.
            return Found {
                clock_pin: true,
                next: Vec::new(),
            };
        }
        for to in m.clock_goes_to(from) {
            if let Some(out) = v.pin_of(inst, m, usize::from(to))
                && !is_source(sources, out)
                && let Some(n) = pin_net(v.d, out)
            {
                ahead.push(n.raw());
            }
        }
    }
    ahead.sort_unstable();
    ahead.dedup();
    Found {
        clock_pin: false,
        next: ahead,
    }
}

fn is_source(sources: &[u64], pin: PinId) -> bool {
    Obj::Pin(pin)
        .key()
        .is_some_and(|k| sources.binary_search(&k).is_ok())
}

impl Leads {
    /// Nothing known yet; `sources` are the keys of the sources of the clocks, any order.
    pub fn new(mut sources: Vec<u64>) -> Leads {
        sources.sort_unstable();
        Leads {
            nets: BTreeMap::new(),
            sources,
        }
    }

    /// Whether the output `out` of a gate is the source of a clock.
    pub fn at_source(&self, out: Option<PinId>) -> bool {
        out.is_some_and(|p| is_source(&self.sources, p))
    }

    /// Finds the answer for `nets` and for every net behind them.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn find(
        &mut self,
        v: &View<'_>,
        loads: &dyn Loads,
        nets: Vec<NetId>,
    ) -> Result<(), Diagnostic> {
        let mut front: Vec<u32> = Vec::new();
        for n in nets {
            if let Entry::Vacant(e) = self.nets.entry(n.raw()) {
                e.insert(false);
                front.push(n.raw());
            }
        }
        // The nets that lead to a clock pin by what is on them, and the steps (to, from).
        let mut todo: Vec<u32> = Vec::new();
        let mut steps: Vec<(u32, u32)> = Vec::new();
        while !front.is_empty() {
            let found =
                craft_kernel::try_map(&front, |_, &n| Ok(look(v, loads, &self.sources, n)))?;
            let mut ahead = Vec::new();
            for (&n, f) in front.iter().zip(found) {
                if f.clock_pin {
                    todo.push(n);
                }
                for m in f.next {
                    match self.nets.get(&m) {
                        // Found by an earlier question.
                        Some(true) => todo.push(n),
                        Some(false) => steps.push((m, n)),
                        None => {
                            self.nets.insert(m, false);
                            ahead.push(m);
                            steps.push((m, n));
                        }
                    }
                }
            }
            front = ahead;
        }
        steps.sort_unstable();
        while let Some(n) = todo.pop() {
            if self.nets.insert(n, true) == Some(true) {
                continue;
            }
            let lo = steps.partition_point(|s| s.0 < n);
            todo.extend(steps[lo..].iter().take_while(|s| s.0 == n).map(|s| s.1));
        }
        Ok(())
    }

    /// Whether `net` leads to a clock pin, for a net [`Leads::find`] was asked for; no net leads
    /// to none.
    pub fn leads(&self, net: Option<NetId>) -> bool {
        net.is_some_and(|n| self.nets.get(&n.raw()) == Some(&true))
    }
}

/// The net that the output of `g` drives.
pub(crate) fn out_net(v: &View<'_>, g: &GateEnd) -> Option<NetId> {
    g.out.and_then(|o| pin_net(v.d, o))
}

/// Makes sinks of the plain gates in `traced` that lead to no clock pin. A gate whose output is
/// the source of a clock stays a gate: that source roots a tree.
///
/// # Errors
/// As [`Leads::find`].
pub(crate) fn end_at_data(
    v: &View<'_>,
    loads: &dyn Loads,
    behind: &mut Leads,
    traced: &mut [Traced],
) -> Result<(), Diagnostic> {
    let asked = traced
        .iter()
        .flat_map(|t| &t.gates)
        .filter(|g| g.plain && !behind.at_source(g.out))
        .filter_map(|g| out_net(v, g))
        .collect();
    behind.find(v, loads, asked)?;
    for t in traced {
        t.end_where(|g| g.plain && !behind.at_source(g.out) && !behind.leads(out_net(v, g)));
    }
    Ok(())
}
