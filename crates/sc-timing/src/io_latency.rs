//! The latency of the clocks at the ports of the design after clock tree synthesis
//! (`timing.set_io_latency`).
//!
//! A clock that is propagated has the latency of its tree at its register pins, and none at the
//! ports: an I/O delay counts from the clock edge plus the source latency. [`plan`] gives each
//! real clock the median of the latency of its register pins as the latency of its I/O paths:
//! the clock pins of a clock tree spread around the middle of the tree, so the median is where
//! an I/O constraint written against an ideal clock with latency would sit. The median is our
//! rule (owner decision, 2026-11-10); it is not a published default.
//!
//! The median of `n` sorted values is the one at index `(n - 1) / 2`: an even count takes the
//! lower middle. The latency of a pin is its late network latency at the rising edge (the source
//! latency is added at the ports as for any clock). It is found by selection, so the cost is linear in the number of pins, and the value
//! does not depend on the order of the pins or on the number of threads.
//!
//! A virtual clock (no source objects) that an I/O delay refers to is the clock the constraints
//! use for the ports of the design. It takes the median of the real clock with the same
//! period that has the most register pins (the lowest clock number on a tie), or, with no such
//! clock, of the real clock with the most register pins. Its network latency is overwritten
//! (`TIM0722`). A real clock gets the latency through [`Cmd::SetIoLatency`], which replaces the
//! network latency the constraints give it at ports (`TIM0723` when there was one).

use craft_api::diag::Diagnostic;
use craft_db::constraints::{Cmd, EarlyLate, MinMax, ObjSpec, RiseFall, SrcSpan, Unit};

use crate::codes::{IO_LATENCY_NONE, IO_LATENCY_REAL, IO_LATENCY_VIRTUAL};
use crate::cons::{Resolved, Target};
use crate::skew::{SinkKind, SinkLatency};
use crate::types::{ClockId, El, Rf};

/// One clock whose latency at ports is set.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// The clock whose latency is set.
    pub clock: ClockId,
    /// The clock is virtual (no source objects).
    pub is_virtual: bool,
    /// The real clock whose register pins give the median.
    pub from: ClockId,
    /// The number of register pins of `from` where it is propagated.
    pub sinks: u32,
    /// The median latency in ps.
    pub median: f64,
    /// The latency at ports the constraints gave `clock` before, in ps; `None` for none.
    pub old: Option<f64>,
}

/// What [`plan`] decides.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    /// The clocks that get a latency, in clock order: the real clocks first, then the virtual
    /// ones.
    pub rows: Vec<Row>,
    /// The notes, in row order.
    pub notes: Vec<Diagnostic>,
}

/// The median of the values, by the rule above; `None` for no value.
#[must_use]
pub fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let i = (values.len() - 1) / 2;
    let (_, m, _) = values.select_nth_unstable_by(i, f64::total_cmp);
    Some(*m + 0.0)
}

/// The latency at ports that the constraints give `clock`: the latency of an earlier
/// `Cmd::SetIoLatency`, else the network latency of the last `set_clock_latency` on the clock
/// itself (late, for the rising edge).
#[must_use]
pub fn explicit(res: &Resolved, clock: ClockId) -> Option<f64> {
    if let Some(&(_, v)) = res.io_latency.iter().find(|&&(c, _)| c == clock) {
        return Some(v);
    }
    res.latency
        .iter()
        .rev()
        .find(|l| {
            !l.source
                && l.target == Target::Clock(clock)
                && l.clock.is_none_or(|k| k == clock)
                && matches!(l.el, El::Late)
                && l.rf == Rf::Rise
        })
        .map(|l| l.value)
}

fn is_virtual(res: &Resolved, c: ClockId) -> bool {
    let c = &res.clocks[c.0 as usize];
    c.sources.is_empty() && c.generated.is_none()
}

/// The clocks and their latencies at ports from the latency of the register pins in `sinks`.
#[must_use]
pub fn plan(res: &Resolved, sinks: &[SinkLatency]) -> Plan {
    let n = res.clocks.len();
    let mut values: Vec<Vec<f64>> = vec![Vec::new(); n];
    for s in sinks {
        if s.kind != SinkKind::Register || !s.propagated || is_virtual(res, s.clock) {
            continue;
        }
        // The network latency only: the source latency is added again at the ports.
        let v = s.network[El::Late.idx()][Rf::Rise.idx()];
        if v.is_finite() {
            values[s.clock.0 as usize].push(v);
        }
    }
    let counts: Vec<u32> = values
        .iter()
        .map(|v| u32::try_from(v.len()).unwrap_or(u32::MAX))
        .collect();
    let medians: Vec<Option<f64>> = values.iter_mut().map(|v| median(v)).collect();
    let mut out = Plan::default();
    let id = |i: usize| ClockId(u32::try_from(i).unwrap_or(u32::MAX));
    for i in 0..n {
        let Some(m) = medians[i] else { continue };
        let c = id(i);
        let old = explicit(res, c);
        out.rows.push(Row {
            clock: c,
            is_virtual: false,
            from: c,
            sinks: counts[i],
            median: m,
            old,
        });
        if let Some(o) = old {
            out.notes.push(Diagnostic::new(
                IO_LATENCY_REAL,
                format!(
                    "the latency of clock `{}` at ports was {o} ps and is now {m} ps, the \
                     median of its {} register pins",
                    res.clocks[i].name, counts[i]
                ),
            ));
        }
    }
    if out.rows.is_empty() {
        out.notes.push(Diagnostic::new(
            IO_LATENCY_NONE,
            "no clock is propagated at a register pin, so no latency at ports is set (run it \
             after clock tree synthesis, with the clocks propagated)",
        ));
        return out;
    }
    // The virtual clocks that I/O delays refer to, in clock order.
    let mut virtuals: Vec<ClockId> = res
        .io_delays
        .iter()
        .map(|d| d.clock)
        .filter(|&c| is_virtual(res, c))
        .collect();
    virtuals.sort_unstable();
    virtuals.dedup();
    for v in virtuals {
        let period = res.clocks[v.0 as usize].period;
        let best = |same: bool| {
            (0..n)
                .filter(|&i| medians[i].is_some())
                .filter(|&i| !same || (res.clocks[i].period - period).abs() <= 1e-6)
                .max_by(|&a, &b| counts[a].cmp(&counts[b]).then(b.cmp(&a)))
        };
        let Some(i) = best(true).or_else(|| best(false)) else {
            continue;
        };
        let m = medians[i].unwrap_or(0.0);
        let old = explicit(res, v);
        out.rows.push(Row {
            clock: v,
            is_virtual: true,
            from: id(i),
            sinks: counts[i],
            median: m,
            old,
        });
        let was = old.map_or_else(|| "none".to_owned(), |o| format!("{o} ps"));
        out.notes.push(Diagnostic::new(
            IO_LATENCY_VIRTUAL,
            format!(
                "the latency of virtual clock `{}` was {was} and is now {m} ps, the median of \
                 the {} register pins of clock `{}`",
                res.clocks[v.0 as usize].name, counts[i], res.clocks[i].name
            ),
        ));
    }
    out
}

fn name_of(res: &Resolved, c: ClockId) -> ObjSpec {
    ObjSpec::Name {
        text: res.clocks[c.0 as usize].name.clone(),
        at: SrcSpan { start: 0, end: 0 },
    }
}

impl Plan {
    /// The constraint commands that set the latencies, in ps (the first command says so). Empty
    /// for a plan with no row.
    #[must_use]
    pub fn commands(&self, res: &Resolved) -> Vec<Cmd> {
        if self.rows.is_empty() {
            return Vec::new();
        }
        let mut out = vec![Cmd::SetUnits {
            time: Some(Unit {
                multiplier: 1.0,
                unit: "ps".to_owned(),
            }),
            capacitance: None,
            resistance: None,
            voltage: None,
            current: None,
            power: None,
        }];
        for r in &self.rows {
            if r.is_virtual {
                out.push(Cmd::SetClockLatency {
                    value: r.median,
                    source: false,
                    rf: RiseFall::Both,
                    mm: MinMax::Both,
                    el: EarlyLate::Both,
                    clocks: Vec::new(),
                    objects: vec![name_of(res, r.clock)],
                });
            } else {
                out.push(Cmd::SetIoLatency {
                    value: r.median,
                    clock: name_of(res, r.clock),
                });
            }
        }
        out
    }
}
