//! The scalar count of the cells for the exact check of the replay.
//!
//! The replay counts, for each instance, the cycles each leakage state held and the units of
//! events each internal power group applied to, with programs on the kernel (`sc_power::counted`,
//! `sc_sim`). The check counts the same from the gate-level trace, where every net is known,
//! with plain code that reads one cycle at a time and shares nothing with them. It reads the
//! Liberty groups of the cell and the rules of the module comment of `sc_power::counted`, and
//! it makes its own list of the parts of a cell and of the counts of each part ([`layout`]) from
//! the Liberty data alone: the check requires the list of the replay to equal it, so a group
//! that the replay leaves out is a failure. It also decides by itself which nets carry a pulse
//! ([`pulses`]), which values a part reads ([`reads`]) and what each part that is not counted
//! is in ([`status`]), so the classes of the replay are compared with a count the check made.
//!
//! The rules the code implements, in short: a leakage state is the first conditional group of its
//! supply pin that holds, and a supply pin with no holding group is uncovered; an output change
//! of a combinational cell is shared equally over the decisive pins (the pins of its function and
//! its related pins that changed and whose change alone changes the output at the new values,
//! else the changed ones), each decisive related pin takes its share of the groups that apply at
//! the new values; a sequential cell's output change is caused by its clock pulse and reads the
//! old values, unless an asynchronous clear or preset holds; an input pin has an edge in the
//! cycle, the clock pin of a sequential cell and the pin of a buffer or inverter on a pulse net
//! one rising and one falling edge in each pulsing cycle; a group without `when` applies when
//! none of its peers holds.

#![allow(
    clippy::many_single_char_names,
    reason = "the rules name the cycle t, the pin p, the group g and the related pin r"
)]

use sc_db::library::{
    FnVar, Function, InternalPowerArc, Master, MasterClass, PinDirection, PinUse,
};
use sc_power::counted::{Item, PartKind, SPLIT};

/// The values of the pins of one instance in every cycle of the window.
pub struct Cell<'a> {
    /// The library cell.
    pub m: &'a Master,
    /// By pin: its value in each cycle, `None` for a pin on no net or one the trace has not.
    pub pins: Vec<Option<Vec<bool>>>,
    /// The state `IQ` in each cycle: of a flop, or of a clock gate (its enable in the cycle).
    pub state: Option<Vec<bool>>,
    /// By pin: whether the net carries a pulse in each cycle, for a pin on a pulse net.
    pub ticks: Vec<Option<Vec<bool>>>,
    /// The cycles.
    pub n: usize,
}

/// One value a part reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Read {
    /// The value of a pin.
    Pin(u16),
    /// The state.
    State,
    /// The pulse of the net of a pin.
    Tick(u16),
}

fn supply(m: &Master, p: usize) -> bool {
    matches!(m.pins[p].use_, PinUse::Power | PinUse::Ground)
}

fn fn_vars(f: &Function) -> &[FnVar] {
    match f {
        Function::TruthTable { vars, .. } => vars,
        Function::Aig(a) => &a.vars,
    }
}

/// The clock pins of a sequential cell, sorted.
fn clock_pins(m: &Master) -> Vec<u16> {
    let Some(s) = m.seq.as_ref() else {
        return Vec::new();
    };
    let mut out: Vec<u16> = s.clock_gate.iter().map(|g| g.clock).collect();
    for f in [&s.clocked_on, &s.clocked_on_also].into_iter().flatten() {
        for v in fn_vars(f) {
            if let FnVar::Pin(p) = v {
                out.push(*p);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// What a function reads, an output pin in it replaced by its function.
fn reads_of(m: &Master, f: &Function, depth: u8, out: &mut Vec<Read>) {
    for &v in fn_vars(f) {
        match v {
            FnVar::State(_) => out.push(Read::State),
            FnVar::Pin(i) => {
                let p = &m.pins[usize::from(i)];
                match (&p.function, p.direction) {
                    (Some(g), PinDirection::Output | PinDirection::Inout) if depth < 2 => {
                        reads_of(m, g, depth + 1, out);
                    }
                    _ => out.push(Read::Pin(i)),
                }
            }
        }
    }
}

/// Whether the cell is a flop: an edge-triggered cell with a next state that is no clock gate.
fn is_flop(m: &Master) -> bool {
    m.seq.as_ref().is_some_and(|s| {
        s.kind != sc_db::library::SeqKind::Latch
            && s.kind != sc_db::library::SeqKind::ClockGate
            && s.clock_gate.is_none()
            && s.next_state.is_some()
    })
}

/// The input pin of a buffer: a combinational cell whose one output is that input.
#[must_use]
pub fn buffer_input(m: &Master) -> Option<u16> {
    if m.seq.is_some() {
        return None;
    }
    let outs: Vec<usize> = (0..m.pins.len())
        .filter(|&i| m.pins[i].direction == PinDirection::Output && !supply(m, i))
        .collect();
    let [o] = outs.as_slice() else { return None };
    match m.pins[*o].function.as_ref()? {
        Function::TruthTable { vars, bits } if bits & 0b11 == 0b10 => match vars.as_slice() {
            [FnVar::Pin(a)] => Some(*a),
            _ => None,
        },
        _ => None,
    }
}

/// The enable of a clock gate for rising-edge registers that the pulses follow, from the
/// Liberty `clock_gating_integrated_cell` pins: the output pin and the enable function over the
/// enable pin and the test pin (the gate passes the clock when either was 1 at the sample before
/// the edge).
#[must_use]
pub fn gate_enable(m: &Master) -> Option<(u16, Function)> {
    let g = m.seq.as_ref()?.clock_gate.as_ref()?;
    if !g.latch_based || g.edge != sc_db::library::GateEdge::Rising {
        return None;
    }
    let en = match g.test_pin {
        None => Function::TruthTable {
            vars: vec![FnVar::Pin(g.enable)],
            bits: 0b10,
        },
        Some(t) => Function::TruthTable {
            vars: vec![FnVar::Pin(g.enable), FnVar::Pin(t)],
            bits: 0b1110,
        },
    };
    Some((g.out, en))
}

/// The input pin of a buffer or an inverter whose internal power groups have no condition: its
/// pulse parts exist.
#[must_use]
pub fn pulse_input(m: &Master) -> Option<u16> {
    if m.seq.is_some() || !m.has_liberty || m.class == MasterClass::Block {
        return None;
    }
    let ins: Vec<usize> = (0..m.pins.len())
        .filter(|&i| m.pins[i].direction == PinDirection::Input && !supply(m, i))
        .collect();
    let [a] = ins.as_slice() else { return None };
    let a = u16::try_from(*a).ok()?;
    let mut outs = 0;
    for i in (0..m.pins.len()).filter(|&i| !supply(m, i)) {
        let p = &m.pins[i];
        if p.internal.iter().any(|g| g.when.is_some()) {
            return None;
        }
        if p.direction == PinDirection::Output {
            match &p.function {
                Some(Function::TruthTable { vars, bits })
                    if vars.as_slice() == [FnVar::Pin(a)] && matches!(bits & 0b11, 0b01 | 0b10) => {
                }
                _ => return None,
            }
            outs += 1;
        }
    }
    (outs > 0).then_some(a)
}

/// Whether a sequential cell has a plain rising clock: a flop clocked on one pin with no second
/// clock, or a clock gate the pulses follow.
fn plain_clock(m: &Master) -> bool {
    let Some(s) = m.seq.as_ref() else {
        return false;
    };
    if s.clock_gate.is_some() {
        return gate_enable(m).is_some();
    }
    s.clocked_on_also.is_none()
        && matches!(&s.clocked_on, Some(Function::TruthTable { vars, bits })
            if matches!(vars.as_slice(), [FnVar::Pin(_)]) && bits & 0b11 == 0b10)
}

/// The parts of a cell as the check lists them from the Liberty data alone: the kind and the
/// counts of each, in order; and the parts that are skipped.
pub struct Layout {
    /// The parts, the leakage part first, then the pins, then the pulse parts.
    pub parts: Vec<(PartKind, Vec<Item>)>,
    /// The parts that are skipped, and why.
    pub skipped: Vec<(PartKind, Why)>,
}

/// Why a part is skipped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// An inout pin.
    Inout,
    /// A pin of a sequential cell with no plain rising clock.
    Clock,
}

/// The related pins of pin `p`, sorted and distinct.
fn related(m: &Master, p: usize) -> Vec<u16> {
    let mut rel: Vec<u16> = m.pins[p]
        .internal
        .iter()
        .flat_map(|a| a.related.iter().copied())
        .collect();
    rel.sort_unstable();
    rel.dedup();
    rel
}

/// The rails of the conditional leakage groups, in order of first appearance.
fn rails(m: &Master) -> Vec<Option<u16>> {
    let mut out: Vec<Option<u16>> = Vec::new();
    for (g, s) in m.leakage_states.iter().enumerate() {
        if conditional(m, g) && !out.contains(&s.pg_pin) {
            out.push(s.pg_pin);
        }
    }
    out
}

/// Whether the leakage group `g` has a condition: its `when` reads a variable.
fn conditional(m: &Master, g: usize) -> bool {
    !fn_vars(&m.leakage_states[g].when).is_empty()
}

/// The list of the parts of `m` and of the counts of each, from the groups of the cell.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "the leakage part, the pin parts and the pulse parts of one cell, in order"
)]
pub fn layout(m: &Master) -> Layout {
    let mut out = Layout {
        parts: Vec::new(),
        skipped: Vec::new(),
    };
    if !m.has_liberty || m.class == MasterClass::Block {
        return out;
    }
    let idx = |i: usize| u16::try_from(i).unwrap_or(u16::MAX);
    let seq = m.seq.is_some();
    let plain = !seq || plain_clock(m);
    let clk = clock_pins(m);
    let gate_out = m
        .seq
        .as_ref()
        .and_then(|s| s.clock_gate.as_ref())
        .map(|g| g.out);
    let mut leak: Vec<Item> = Vec::new();
    for g in 0..m.leakage_states.len() {
        if conditional(m, g) {
            leak.push(Item::Leak(idx(g)));
        }
    }
    if !leak.is_empty() {
        for k in 0..rails(m).len() {
            leak.push(Item::Uncovered(idx(k)));
        }
        out.parts.push((PartKind::Leakage, leak));
    }
    let pulse = pulse_input(m);
    for pass in 0..2 {
        if pass == 1 && pulse.is_none() {
            break;
        }
        for (p, pin) in m.pins.iter().enumerate() {
            if pin.internal.is_empty() || supply(m, p) {
                continue;
            }
            let kind = if pass == 0 {
                PartKind::Pin(idx(p))
            } else {
                PartKind::Pulse(idx(p))
            };
            match pin.direction {
                PinDirection::Inout => {
                    out.skipped.push((kind, Why::Inout));
                    continue;
                }
                PinDirection::Internal => continue,
                _ => {}
            }
            if seq && pass == 0 && !plain {
                out.skipped.push((kind, Why::Clock));
                continue;
            }
            let mut items: Vec<Item> = Vec::new();
            let mut event = |g: usize, r: Option<u16>| {
                for rise in [true, false] {
                    items.push(Item::Event {
                        group: idx(g),
                        related: r,
                        rise,
                    });
                }
            };
            if pin.direction == PinDirection::Input {
                for g in 0..pin.internal.len() {
                    event(g, None);
                }
            } else {
                for (g, a) in pin.internal.iter().enumerate() {
                    if a.related.is_empty() {
                        event(g, None);
                        continue;
                    }
                    let mut seen: Vec<u16> = Vec::new();
                    for &r in &a.related {
                        if seen.contains(&r) {
                            continue;
                        }
                        seen.push(r);
                        // A sequential cell's output is caused by a clock pin only, and a pulse
                        // part by the one input pin.
                        let ok = if pass == 1 {
                            Some(r) == pulse
                        } else if gate_out == Some(idx(p)) {
                            m.seq
                                .as_ref()
                                .and_then(|s| s.clock_gate.as_ref())
                                .is_some_and(|c| c.clock == r)
                        } else if seq {
                            clk.contains(&r)
                        } else {
                            true
                        };
                        if ok {
                            event(g, Some(r));
                        }
                    }
                }
                items.push(Item::Unmatched);
                items.push(Item::Changes);
                if !seq && pass == 0 {
                    items.push(Item::Multi);
                }
                if seq && has_async(m) {
                    items.push(Item::Async);
                }
            }
            out.parts.push((kind, items));
        }
    }
    out
}

/// Whether the sequential cell has an asynchronous clear or preset.
fn has_async(m: &Master) -> bool {
    m.seq
        .as_ref()
        .is_some_and(|s| s.clear.is_some() || s.preset.is_some())
}

/// What the part `kind` of `m` reads, in no particular order.
#[must_use]
pub fn reads(m: &Master, kind: PartKind) -> Vec<Read> {
    let mut out: Vec<Read> = Vec::new();
    let seq = m.seq.is_some();
    let clk = clock_pins(m);
    let conditions = |p: usize, out: &mut Vec<Read>| {
        for a in &m.pins[p].internal {
            if let Some(w) = &a.when {
                reads_of(m, w, 0, out);
            }
        }
    };
    match kind {
        PartKind::Leakage => {
            for s in &m.leakage_states {
                reads_of(m, &s.when, 0, &mut out);
            }
        }
        PartKind::Pulse(p) => {
            if let Some(a) = pulse_input(m) {
                out.push(Read::Tick(a));
            }
            let _ = p;
        }
        PartKind::Pin(p) => {
            let pi = usize::from(p);
            let pin = &m.pins[pi];
            conditions(pi, &mut out);
            if pin.direction == PinDirection::Input {
                out.push(if seq && clk.contains(&p) {
                    Read::Tick(p)
                } else {
                    Read::Pin(p)
                });
            } else {
                let gate_out = m
                    .seq
                    .as_ref()
                    .and_then(|s| s.clock_gate.as_ref())
                    .map(|g| g.out);
                if gate_out == Some(p) {
                    out.push(Read::Tick(p));
                } else if seq {
                    match &pin.function {
                        Some(f) => reads_of(m, f, 0, &mut out),
                        None => out.push(Read::Pin(p)),
                    }
                    for r in related(m, pi).into_iter().filter(|r| clk.contains(r)) {
                        out.push(Read::Tick(r));
                    }
                    if let Some(s) = m.seq.as_ref() {
                        for f in [&s.clear, &s.preset].into_iter().flatten() {
                            reads_of(m, f, 0, &mut out);
                        }
                    }
                } else {
                    match &pin.function {
                        Some(f) => reads_of(m, f, 0, &mut out),
                        None => out.push(Read::Pin(p)),
                    }
                    for r in related(m, pi) {
                        out.push(Read::Pin(r));
                    }
                }
            }
        }
    }
    out.sort_by_key(|r| match r {
        Read::Pin(p) => (0, *p),
        Read::State => (1, 0),
        Read::Tick(p) => (2, *p),
    });
    out.dedup();
    out
}

/// What the check knows of the instance when it decides whether a part is counted.
pub struct Known<'a> {
    /// The net of each pin by pin, `None` for a pin on no net.
    pub net: &'a [Option<u32>],
    /// Whether the replay simulates the net.
    pub simulated: &'a dyn Fn(u32) -> bool,
    /// Whether the net carries a pulse (by the check's own search, [`pulses`]).
    pub pulse: &'a dyn Fn(u32) -> bool,
    /// The instance is a flop whose register the trace holds.
    pub matched_flop: bool,
    /// The instance is a clock gate whose enable the pulses follow.
    pub gate_followed: bool,
}

/// The class of the part `kind` of a cell by the check's own rule: 0 when it is counted, 1 to
/// 5 for the state of a flop, the state of a latch or gate, a pin, a clock pin whose net has
/// no pulse and a clock pin on no net (the lowest of the values the part cannot read), and
/// `u8::MAX` when the part is of the other kind of an instance (a pulse part off a pulse net,
/// the pin part of a buffer on one).
#[must_use]
pub fn status(m: &Master, kind: PartKind, k: &Known<'_>) -> u8 {
    let pulse = pulse_input(m);
    let on_pulse = pulse.is_some_and(|a| k.net[usize::from(a)].is_some_and(|n| (k.pulse)(n)));
    match kind {
        PartKind::Pulse(_) if !on_pulse => return u8::MAX,
        PartKind::Pin(_) if on_pulse => return u8::MAX,
        _ => {}
    }
    let mut worst = 0u8;
    for r in reads(m, kind) {
        let st = match r {
            Read::Pin(p) => match k.net[usize::from(p)] {
                Some(n) if (k.simulated)(n) => 0,
                _ => 3,
            },
            Read::State => {
                let ok = if is_flop(m) {
                    k.matched_flop
                } else {
                    k.gate_followed
                };
                match (ok, is_flop(m)) {
                    (true, _) => 0,
                    (false, true) => 1,
                    (false, false) => 2,
                }
            }
            Read::Tick(p) => match k.net[usize::from(p)] {
                None => 5,
                Some(n) if (k.pulse)(n) => 0,
                Some(_) => 4,
            },
        };
        if st != 0 && (worst == 0 || st < worst) {
            worst = st;
        }
    }
    worst
}

impl Cell<'_> {
    /// The state of a clock gate in each cycle: its enable in the cycle (the latch is open while
    /// the clock is low, so the state before the edge is the enable of the sample).
    #[must_use]
    pub fn gate_state(&self) -> Option<Vec<bool>> {
        let (_, en) = gate_enable(self.m)?;
        let en = &en;
        let ok = fn_vars(en).iter().all(|v| match v {
            FnVar::Pin(p) => self.pins[usize::from(*p)].is_some(),
            FnVar::State(_) => false,
        });
        ok.then(|| (0..self.n).map(|t| self.eval(en, t, None)).collect())
    }

    fn pin(&self, i: u16, t: usize) -> bool {
        self.pins[usize::from(i)].as_ref().is_some_and(|v| v[t])
    }

    fn tick(&self, i: u16, t: usize) -> bool {
        t > 0 && self.ticks[usize::from(i)].as_ref().is_some_and(|v| v[t])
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

    /// Whether group `g` of pin `p` applies in cycle `t`: its own condition, or for a group
    /// without one, that none of its peers holds: a group with a condition of the same supply pin
    /// whose related pins share one with its own (or that has none, as it has none).
    fn applies(&self, p: usize, g: usize, t: usize) -> bool {
        let groups = &self.m.pins[p].internal;
        if let Some(w) = &groups[g].when {
            return self.eval(w, t, None);
        }
        !groups.iter().enumerate().any(|(h, o)| {
            h != g
                && o.pg_pin == groups[g].pg_pin
                && peer_related(&groups[g], o)
                && o.when.as_ref().is_some_and(|w| self.eval(w, t, None))
        })
    }

    /// The value of output pin `p` in cycle `t`.
    fn out(&self, p: usize, t: usize) -> bool {
        match &self.m.pins[p].function {
            Some(f) => self.eval(f, t, None),
            None => self.pin(u16::try_from(p).unwrap_or(0), t),
        }
    }

    /// The pins an output change of `p` is shared over: the pins of its function and its related
    /// pins, sorted.
    fn shared_pins(&self, p: usize) -> Vec<u16> {
        let mut pins: Vec<u16> = Vec::new();
        if let Some(f) = &self.m.pins[p].function {
            let mut r = Vec::new();
            reads_of(self.m, f, 0, &mut r);
            pins.extend(r.into_iter().filter_map(|x| match x {
                Read::Pin(i) => Some(i),
                _ => None,
            }));
        }
        pins.extend(related(self.m, p));
        pins.sort_unstable();
        pins.dedup();
        pins
    }

    /// The decisive pins of the change of output `p` in cycle `t`, for a combinational cell.
    fn decisive(&self, p: usize, t: usize) -> Vec<u16> {
        let pins = self.shared_pins(p);
        let changed: Vec<u16> = pins
            .iter()
            .copied()
            .filter(|&r| self.pin(r, t) != self.pin(r, t - 1))
            .collect();
        let now = self.out(p, t);
        let sensitive: Vec<u16> = changed
            .iter()
            .copied()
            .filter(|&r| {
                self.m.pins[p]
                    .function
                    .as_ref()
                    .is_some_and(|f| self.eval(f, t, Some(r)) != now)
            })
            .collect();
        if sensitive.is_empty() {
            changed
        } else {
            sensitive
        }
    }

    /// Whether an asynchronous clear or preset holds in cycle `t` or in the cycle before.
    fn async_hold(&self, t: usize) -> bool {
        let Some(s) = self.m.seq.as_ref() else {
            return false;
        };
        [&s.clear, &s.preset]
            .into_iter()
            .flatten()
            .any(|f| self.eval(f, t, None) || self.eval(f, t - 1, None))
    }

    /// The units of the event (`group`, `related`, `rise`) of pin `p` in cycle `t` (`t` from 1).
    #[allow(
        clippy::too_many_lines,
        reason = "the input rule, the pulse rule, the sequential rule and the combinational rule"
    )]
    fn event(
        &self,
        p: usize,
        pulse_part: bool,
        (group, related, rise): (usize, Option<u16>, bool),
        t: usize,
    ) -> u64 {
        let seq = self.m.seq.is_some();
        let clk = clock_pins(self.m);
        let idx = u16::try_from(p).unwrap_or(0);
        let pulse_in = pulse_input(self.m);
        if self.m.pins[p].direction == PinDirection::Input {
            if pulse_part || (seq && clk.contains(&idx)) {
                // One rise and one fall in every pulsing cycle; the rise reads the old values.
                let tick = self.tick(idx, t);
                return if tick && self.applies(p, group, if rise { t - 1 } else { t }) {
                    SPLIT
                } else {
                    0
                };
            }
            let (now, before) = (self.pin(idx, t), self.pin(idx, t - 1));
            return if now != before && now == rise && self.applies(p, group, t) {
                SPLIT
            } else {
                0
            };
        }
        let gate_out = self
            .m
            .seq
            .as_ref()
            .and_then(|s| s.clock_gate.as_ref())
            .map(|g| g.out);
        let (now, before, toggled) = if pulse_part {
            let a = pulse_in.unwrap_or(0);
            let tk = self.tick(a, t);
            (rise, !rise, tk)
        } else if gate_out == Some(idx) {
            let tk = self.tick(idx, t);
            (rise, !rise, tk)
        } else {
            let (n, b) = (self.out(p, t), self.out(p, t - 1));
            (n, b, n != b)
        };
        if !toggled || now != rise || (now == before && !pulse_part && gate_out != Some(idx)) {
            return 0;
        }
        let when_at = if seq { t - 1 } else { t };
        let holds = self.applies(p, group, when_at);
        let Some(r) = related else {
            // A group without a related pin takes the whole event.
            return if holds && !(seq && self.async_hold(t) && !pulse_part && gate_out != Some(idx))
            {
                SPLIT
            } else {
                0
            };
        };
        if pulse_part {
            return if Some(r) == pulse_in && holds {
                SPLIT
            } else {
                0
            };
        }
        if gate_out == Some(idx) {
            let clock = self
                .m
                .seq
                .as_ref()
                .and_then(|s| s.clock_gate.as_ref())
                .map(|g| g.clock);
            return if Some(r) == clock && holds { SPLIT } else { 0 };
        }
        if seq {
            let first = related_clock_first(self, p, t);
            return if first == Some(r) && holds && !self.async_hold(t) {
                SPLIT
            } else {
                0
            };
        }
        let d = self.decisive(p, t);
        if d.contains(&r) && holds {
            SPLIT / d.len() as u64
        } else {
            0
        }
    }

    /// Whether some group applies to the change of output `p` in cycle `t`.
    fn covered(&self, p: usize, pulse_part: bool, t: usize) -> bool {
        let rise = if pulse_part { true } else { self.out(p, t) };
        let any = |rise: bool| {
            self.m.pins[p].internal.iter().enumerate().any(|(g, a)| {
                if a.related.is_empty() {
                    return self.event(p, pulse_part, (g, None, rise), t) > 0;
                }
                a.related
                    .iter()
                    .any(|&r| self.event(p, pulse_part, (g, Some(r), rise), t) > 0)
            })
        };
        if pulse_part {
            any(true) || any(false)
        } else {
            any(rise)
        }
    }

    /// Whether the output `p` changes in cycle `t` (`t` from 1), as the part reads it.
    fn toggles(&self, p: usize, pulse_part: bool, t: usize) -> bool {
        let idx = u16::try_from(p).unwrap_or(0);
        let gate_out = self
            .m
            .seq
            .as_ref()
            .and_then(|s| s.clock_gate.as_ref())
            .map(|g| g.out);
        if pulse_part {
            return self.tick(pulse_input(self.m).unwrap_or(0), t);
        }
        if gate_out == Some(idx) {
            return self.tick(idx, t);
        }
        self.out(p, t) != self.out(p, t - 1)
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
        let pulse_part = matches!(kind, PartKind::Pulse(_));
        match (kind, item) {
            (PartKind::Leakage, Item::Leak(g)) => {
                let g = usize::from(g);
                let pg = self.m.leakage_states[g].pg_pin;
                let holds = |h: usize, t: usize| self.eval(&self.m.leakage_states[h].when, t, None);
                c(&|t| {
                    holds(g, t)
                        && !(0..g).any(|h| {
                            conditional(self.m, h)
                                && self.m.leakage_states[h].pg_pin == pg
                                && holds(h, t)
                        })
                })
            }
            (PartKind::Leakage, Item::Uncovered(k)) => {
                let rail = rails(self.m)[usize::from(k)];
                c(&|t| {
                    !(0..self.m.leakage_states.len()).any(|h| {
                        conditional(self.m, h)
                            && self.m.leakage_states[h].pg_pin == rail
                            && self.eval(&self.m.leakage_states[h].when, t, None)
                    })
                })
            }
            (
                PartKind::Pin(p) | PartKind::Pulse(p),
                Item::Event {
                    group,
                    related,
                    rise,
                },
            ) => {
                let (p, group) = (usize::from(p), usize::from(group));
                (1..n)
                    .map(|t| self.event(p, pulse_part, (group, related, rise), t))
                    .sum()
            }
            (PartKind::Pin(p) | PartKind::Pulse(p), Item::Unmatched) => {
                let p = usize::from(p);
                from_1(&|t| {
                    self.toggles(p, pulse_part, t)
                        && !self.covered(p, pulse_part, t)
                        && !(self.m.seq.is_some() && !pulse_part && self.async_hold(t))
                })
            }
            (PartKind::Pin(p) | PartKind::Pulse(p), Item::Changes) => {
                let p = usize::from(p);
                from_1(&|t| self.toggles(p, pulse_part, t))
            }
            (PartKind::Pin(p), Item::Multi) => {
                let p = usize::from(p);
                from_1(&|t| self.toggles(p, false, t) && self.decisive(p, t).len() > 1)
            }
            (PartKind::Pin(p), Item::Async) => {
                let p = usize::from(p);
                from_1(&|t| self.toggles(p, false, t) && self.async_hold(t))
            }
            (k, i) => panic!("the item {i:?} is no item of the part {k:?}"),
        }
    }
}

/// Whether the related pins of two groups share a pin, or both have none.
fn peer_related(a: &InternalPowerArc, o: &InternalPowerArc) -> bool {
    (a.related.is_empty() && o.related.is_empty())
        || a.related.iter().any(|r| o.related.contains(r))
}

/// The first related clock pin of output `p` (in pin order) that pulses in cycle `t`.
fn related_clock_first(c: &Cell<'_>, p: usize, t: usize) -> Option<u16> {
    let clk = clock_pins(c.m);
    related(c.m, p)
        .into_iter()
        .find(|r| clk.contains(r) && c.tick(*r, t))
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

/// The pulses of the nets, found from the clock port through buffers and clock gates by the
/// check's own search: for each net with a pulse, whether it pulses in each cycle (the clock port
/// in every cycle but the first; a buffer its input's; a gate for rising-edge registers its clock
/// and its enable in the cycle before). `values` gives the gate-level samples of a net.
#[must_use]
pub fn pulses(
    insts: &[(&Master, Vec<Option<u32>>)],
    clock_nets: &[u32],
    values: &dyn Fn(u32) -> Option<Vec<bool>>,
    n: usize,
) -> std::collections::HashMap<u32, Vec<bool>> {
    use std::collections::HashMap;
    let mut tick: HashMap<u32, Vec<bool>> = HashMap::new();
    for &c in clock_nets {
        tick.insert(c, (0..n).map(|t| t > 0).collect());
    }
    loop {
        let mut grew = false;
        for (m, pins) in insts {
            let net = |p: u16| pins[usize::from(p)];
            if let Some(a) = buffer_input(m) {
                let Some(t) = net(a).and_then(|x| tick.get(&x)).cloned() else {
                    continue;
                };
                for (i, p) in m.pins.iter().enumerate() {
                    if p.direction == PinDirection::Output
                        && !supply(m, i)
                        && let Some(o) = pins[i]
                        && !tick.contains_key(&o)
                    {
                        tick.insert(o, t.clone());
                        grew = true;
                    }
                }
            } else if let Some((out, en)) = gate_enable(m).as_ref().map(|(o, e)| (*o, e)) {
                let clock = m
                    .seq
                    .as_ref()
                    .and_then(|s| s.clock_gate.as_ref())
                    .map(|g| g.clock);
                let (Some(c), Some(o)) = (clock.and_then(net), pins[usize::from(out)]) else {
                    continue;
                };
                let Some(tc) = tick.get(&c).cloned() else {
                    continue;
                };
                if tick.contains_key(&o) {
                    continue;
                }
                // The enable of every cycle from the gate-level values of its pins.
                let vals: Option<Vec<(u16, Vec<bool>)>> = fn_vars(en)
                    .iter()
                    .map(|v| match v {
                        FnVar::Pin(p) => net(*p).and_then(values).map(|x| (*p, x)),
                        FnVar::State(_) => None,
                    })
                    .collect();
                let Some(vals) = vals else { continue };
                let eval = |t: usize| -> bool {
                    match en {
                        Function::TruthTable { vars, bits } => {
                            let row = vars.iter().enumerate().fold(0usize, |r, (k, v)| {
                                let FnVar::Pin(p) = v else { return r };
                                let x = vals.iter().find(|x| x.0 == *p).is_some_and(|x| x.1[t]);
                                r | usize::from(x) << k
                            });
                            bits >> row & 1 == 1
                        }
                        Function::Aig(_) => false,
                    }
                };
                tick.insert(o, (0..n).map(|t| t > 0 && tc[t] && eval(t - 1)).collect());
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    tick
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::id::LibCellId;
    use sc_power::counted::{Var, cell_parts};

    fn masters() -> Vec<(String, sc_db::library::Master)> {
        let libs = crate::timing::design::sky130().unwrap();
        (0..libs.cell_count())
            .map(|i| {
                let m = libs.master(LibCellId::new(i)).clone();
                (m.name.clone(), m)
            })
            .collect()
    }

    /// The list of parts that the check makes from the Liberty groups equals the replay's for every
    /// cell of the library: the kinds, the counts of each, and the parts that are skipped.
    #[test]
    fn the_check_lists_the_same_parts_as_the_replay_for_every_cell_of_the_library() {
        let mut bad = Vec::new();
        for (name, m) in masters() {
            let mine = layout(&m);
            let theirs = cell_parts(&m);
            let same = mine.parts.len() == theirs.parts.len()
                && mine
                    .parts
                    .iter()
                    .zip(&theirs.parts)
                    .all(|(a, b)| a.0 == b.kind && a.1 == b.items)
                && mine.skipped.len() == theirs.skipped.len()
                && mine
                    .skipped
                    .iter()
                    .zip(&theirs.skipped)
                    .all(|(a, b)| a.0 == b.0);
            if !same {
                bad.push(name);
            }
        }
        assert!(
            bad.is_empty(),
            "{} cells differ: {:?}",
            bad.len(),
            &bad[..bad.len().min(8)]
        );
    }

    /// A deterministic bit for (what, pin, cycle).
    fn bit(seed: u64, what: u64, i: usize, t: usize) -> bool {
        let mut z = seed
            ^ what.wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (i as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93)
            ^ (t as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 30)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (z ^ (z >> 31)) & 8 != 0
    }

    /// The scalar count against the graph count on the same random values, for real cells: the two
    /// implementations of the rules agree on every item of every part.
    #[test]
    fn the_scalar_count_equals_the_graph_count_on_random_values_for_real_cells() {
        let n = 60;
        let mut checked = 0usize;
        for (name, m) in masters() {
            let short = name.trim_start_matches("sky130_fd_sc_hd__");
            if ![
                "nand2_1",
                "nand3_1",
                "a21o_1",
                "a22oi_1",
                "mux2_1",
                "xor2_1",
                "xnor2_1",
                "or4_1",
                "maj3_1",
                "buf_1",
                "clkbuf_4",
                "inv_1",
                "clkinv_2",
                "dfxtp_1",
                "dfrtp_1",
                "dfxbp_1",
                "sdfxtp_1",
                "dfbbp_1",
                "dlclkp_1",
                "sdlclkp_1",
                "ha_1",
                "fa_1",
                "mux4_1",
                "a2111o_1",
            ]
            .contains(&short)
            {
                continue;
            }
            let cp = cell_parts(&m);
            let l = layout(&m);
            for seed in [1_u64, 2, 3] {
                let pins: Vec<Option<Vec<bool>>> = (0..m.pins.len())
                    .map(|i| Some((0..n).map(|t| bit(seed, 1, i, t)).collect()))
                    .collect();
                let ticks: Vec<Option<Vec<bool>>> = (0..m.pins.len())
                    .map(|i| Some((0..n).map(|t| t > 0 && bit(seed, 2, i, t)).collect()))
                    .collect();
                let state: Vec<bool> = (0..n).map(|t| bit(seed, 3, 0, t)).collect();
                let mut c = Cell {
                    m: &m,
                    pins,
                    state: Some(state.clone()),
                    ticks,
                    n,
                };
                if gate_enable(&m).is_some() {
                    c.state = c.gate_state();
                }
                let state = c.state.clone().unwrap();
                for ((kind, items), part) in l.parts.iter().zip(&cp.parts) {
                    let want = part.counts(n, |v, t| match v {
                        Var::Pin(i) => c.pins[usize::from(i)].as_ref().unwrap()[t],
                        Var::State => state[t],
                        Var::Tick(i) => c.ticks[usize::from(i)].as_ref().unwrap()[t],
                    });
                    let got: Vec<u64> = items.iter().map(|&it| c.count(*kind, it)).collect();
                    assert_eq!(got, want, "{name} seed {seed} part {kind:?}");
                    checked += got.len();
                }
            }
        }
        assert!(checked > 1000, "{checked}");
    }
}
