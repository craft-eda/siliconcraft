//! The scalar count of the cells for the exact check of the replay.
//!
//! The replay counts, for each instance, the cycles each leakage state held and the edges each
//! internal power group applied to, with graphs of the kernel (`sc_power::counted`, `sc_sim`).
//! The check counts the same from the gate-level trace, where every net is known, with plain
//! code that reads one cycle at a time and shares nothing with the graphs: it reads the Liberty
//! groups of the cell and the rules of `sc_power::counted` (module comment) and evaluates them
//! on the values of the pins in cycle `t` and `t - 1`. The layout of the counts (which counts a
//! part has, in which order) is the one of `sc_power::counted`; the values are not.
//!
//! The rules the code implements, in short: a leakage state is the first conditional group of its
//! supply pin that holds; an output change is caused by the first related pin that changed and
//! whose change alone changes the output at the new values (else the first that changed), by the
//! clock pin for a sequential cell, and takes the groups of that pin whose `when` holds at the new
//! values (the old ones for a sequential cell), a group without `when` when no conditional group
//! of its pin, supply pin and related pin holds; an input pin has an edge in the cycle, the clock
//! pin of a sequential cell one rising and one falling edge in every cycle.

#![allow(
    clippy::many_single_char_names,
    reason = "the rules name the cycle t, the pin p, the group g and the related pin r"
)]

use sc_db::library::{FnVar, Function, Master, PinDirection};
use sc_power::counted::{Item, PartKind};

/// The values of the pins of one instance in every cycle of the window.
pub struct Cell<'a> {
    /// The library cell.
    pub m: &'a Master,
    /// By pin: its value in each cycle, `None` for a pin on no net or one the trace has not.
    pub pins: Vec<Option<Vec<bool>>>,
    /// The state `IQ` in each cycle, for a flop.
    pub state: Option<Vec<bool>>,
    /// The cycles.
    pub n: usize,
}

/// The clock pins of a sequential cell, sorted.
fn clock_pins(m: &Master) -> Vec<u16> {
    let Some(s) = m.seq.as_ref() else {
        return Vec::new();
    };
    let mut out: Vec<u16> = s.clock_gate.iter().map(|g| g.clock).collect();
    for f in [&s.clocked_on, &s.clocked_on_also].into_iter().flatten() {
        let vars: &[FnVar] = match f {
            Function::TruthTable { vars, .. } => vars,
            Function::Aig(a) => &a.vars,
        };
        for v in vars {
            if let FnVar::Pin(p) = v {
                out.push(*p);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

impl Cell<'_> {
    fn pin(&self, i: u16, t: usize) -> bool {
        self.pins[usize::from(i)].as_ref().is_some_and(|v| v[t])
    }

    /// The value of the variable `v` in cycle `t`, with the pin `flip` complemented.
    fn var(&self, v: FnVar, t: usize, flip: Option<u16>) -> bool {
        match v {
            FnVar::State(0) => self.state.as_ref().is_some_and(|s| s[t]),
            FnVar::State(1) => !self.state.as_ref().is_some_and(|s| s[t]),
            FnVar::State(_) => false,
            FnVar::Pin(i) => {
                let p = &self.m.pins[usize::from(i)];
                let x = match (&p.function, p.direction) {
                    (Some(f), PinDirection::Output | PinDirection::Inout) => self.eval(f, t, flip),
                    _ => self.pin(i, t),
                };
                x ^ (flip == Some(i))
            }
        }
    }

    /// The value of the function `f` in cycle `t`, with the pin `flip` complemented. An output
    /// pin in `f` is replaced by its function.
    fn eval(&self, f: &Function, t: usize, flip: Option<u16>) -> bool {
        match f {
            Function::TruthTable { vars, bits } => {
                let row = vars.iter().enumerate().fold(0usize, |r, (k, &v)| {
                    r | usize::from(self.var(v, t, flip)) << k
                });
                bits >> row & 1 == 1
            }
            Function::Aig(a) => {
                let mut v: Vec<bool> = vec![false];
                for &x in &a.vars {
                    v.push(self.var(x, t, flip));
                }
                let lit = |v: &[bool], l: u32| v[(l >> 1) as usize] ^ (l & 1 == 1);
                for &[x, y] in &a.ands {
                    let r = lit(&v, x) & lit(&v, y);
                    v.push(r);
                }
                lit(&v, a.output)
            }
        }
    }

    /// Whether the condition of leakage group `g` holds in cycle `t`.
    fn leak_holds(&self, g: usize, t: usize) -> bool {
        self.eval(&self.m.leakage_states[g].when, t, None)
    }

    /// The leakage groups with a condition: those whose `when` reads a variable.
    fn conditional(&self) -> Vec<usize> {
        self.m
            .leakage_states
            .iter()
            .enumerate()
            .filter(|(_, s)| match &s.when {
                Function::TruthTable { vars, .. } => !vars.is_empty(),
                Function::Aig(a) => !a.vars.is_empty(),
            })
            .map(|(g, _)| g)
            .collect()
    }

    /// Whether group `g` of pin `p` applies, for the related pin `r`, with the values of cycle
    /// `t`: its own condition, or for a group without one, no conditional group of the same
    /// supply pin that names `r` (or none, for `r` of `None`) holds.
    fn applies(&self, p: usize, g: usize, r: Option<u16>, t: usize) -> bool {
        let groups = &self.m.pins[p].internal;
        if let Some(w) = &groups[g].when {
            return self.eval(w, t, None);
        }
        !groups.iter().any(|o| {
            o.when.as_ref().is_some_and(|w| {
                o.pg_pin == groups[g].pg_pin
                    && match r {
                        Some(r) => o.related.contains(&r),
                        None => o.related.is_empty(),
                    }
                    && self.eval(w, t, None)
            })
        })
    }

    /// The related pins of pin `p`, sorted and distinct.
    fn related(&self, p: usize) -> Vec<u16> {
        let mut rel: Vec<u16> = self.m.pins[p]
            .internal
            .iter()
            .flat_map(|a| a.related.iter().copied())
            .collect();
        rel.sort_unstable();
        rel.dedup();
        rel
    }

    /// The value of output pin `p` in cycle `t`.
    fn out(&self, p: usize, t: usize) -> bool {
        match &self.m.pins[p].function {
            Some(f) => self.eval(f, t, None),
            None => self.pin(u16::try_from(p).unwrap_or(0), t),
        }
    }

    /// The related pin that causes the change of output `p` in cycle `t`, for a combinational
    /// cell: the first related pin that changed and whose change alone changes the output at the
    /// new values, else the first that changed.
    fn cause(&self, p: usize, t: usize) -> Option<u16> {
        let rel = self.related(p);
        let changed: Vec<u16> = rel
            .iter()
            .copied()
            .filter(|&r| self.pin(r, t) != self.pin(r, t - 1))
            .collect();
        let now = self.out(p, t);
        let alone = changed.iter().copied().find(|&r| {
            self.m.pins[p]
                .function
                .as_ref()
                .is_some_and(|f| self.eval(f, t, Some(r)) != now)
        });
        alone.or_else(|| changed.first().copied())
    }

    /// Whether the event of `item` of pin `p` holds in cycle `t` (`t` from 1).
    fn event(&self, p: usize, group: usize, related: Option<u16>, rise: bool, t: usize) -> bool {
        let seq = self.m.seq.is_some();
        let clk = clock_pins(self.m);
        let idx = u16::try_from(p).unwrap_or(0);
        if self.m.pins[p].direction == PinDirection::Input {
            if seq && clk.contains(&idx) {
                // One rise and one fall in every cycle; the rise reads the old values.
                return self.applies(p, group, None, if rise { t - 1 } else { t });
            }
            let (now, before) = (self.pin(idx, t), self.pin(idx, t - 1));
            return now != before && now == rise && self.applies(p, group, None, t);
        }
        let (now, before) = (self.out(p, t), self.out(p, t - 1));
        if now == before || now != rise {
            return false;
        }
        let caused = match related {
            None => true,
            Some(r) => {
                if seq {
                    let first = self.related(p).into_iter().find(|c| clk.contains(c));
                    clk.contains(&r) && first == Some(r)
                } else {
                    self.cause(p, t) == Some(r)
                }
            }
        };
        caused && self.applies(p, group, related, if seq { t - 1 } else { t })
    }

    /// Whether some group applies to the change of output `p` in cycle `t`.
    fn covered(&self, p: usize, t: usize) -> bool {
        let rise = self.out(p, t);
        self.m.pins[p].internal.iter().enumerate().any(|(g, a)| {
            if a.related.is_empty() {
                return self.event(p, g, None, rise, t);
            }
            a.related
                .iter()
                .any(|&r| self.event(p, g, Some(r), rise, t))
        })
    }

    /// The count of `item` of the part `kind`.
    ///
    /// # Panics
    /// When the item does not belong to the part.
    #[must_use]
    pub fn count(&self, kind: PartKind, item: Item) -> u64 {
        let n = self.n;
        let c = |f: &dyn Fn(usize) -> bool| (0..n).filter(|&t| f(t)).count() as u64;
        let from_1 = |f: &dyn Fn(usize) -> bool| (1..n).filter(|&t| f(t)).count() as u64;
        match (kind, item) {
            (PartKind::Leakage, Item::Leak(g)) => {
                let g = usize::from(g);
                let conds = self.conditional();
                let pg = self.m.leakage_states[g].pg_pin;
                c(&|t| {
                    self.leak_holds(g, t)
                        && !conds.iter().any(|&h| {
                            h < g && self.m.leakage_states[h].pg_pin == pg && self.leak_holds(h, t)
                        })
                })
            }
            (PartKind::Leakage, Item::Uncovered) => {
                let conds = self.conditional();
                c(&|t| !conds.iter().any(|&h| self.leak_holds(h, t)))
            }
            (
                PartKind::Pin(p),
                Item::Event {
                    group,
                    related,
                    rise,
                },
            ) => {
                let (p, group) = (usize::from(p), usize::from(group));
                from_1(&|t| self.event(p, group, related, rise, t))
            }
            (PartKind::Pin(p), Item::Unmatched) => {
                let p = usize::from(p);
                from_1(&|t| self.out(p, t) != self.out(p, t - 1) && !self.covered(p, t))
            }
            (PartKind::Pin(p), Item::Multi) => {
                let p = usize::from(p);
                let rel = self.related(p);
                from_1(&|t| {
                    self.out(p, t) != self.out(p, t - 1)
                        && rel
                            .iter()
                            .filter(|&&r| self.pin(r, t) != self.pin(r, t - 1))
                            .count()
                            > 1
                })
            }
            (k, i) => panic!("the item {i:?} is no item of the part {k:?}"),
        }
    }
}

/// The pin carrying the state of a flop: its output pin whose function is `IQ` (the state) or
/// `IQN` (its complement), and whether it is the complement.
#[must_use]
pub fn state_pin(m: &Master) -> Option<(usize, bool)> {
    m.pins.iter().enumerate().find_map(|(i, p)| {
        if p.direction != PinDirection::Output {
            return None;
        }
        let Some(Function::TruthTable { vars, bits }) = &p.function else {
            return None;
        };
        match (vars.as_slice(), bits & 3) {
            ([FnVar::State(0)], 0b10) | ([FnVar::State(1)], 0b01) => Some((i, false)),
            ([FnVar::State(0)], 0b01) | ([FnVar::State(1)], 0b10) => Some((i, true)),
            _ => None,
        }
    })
}
