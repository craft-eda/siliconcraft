//! The delay estimate of the mapper: a few numbers per library, no timing graph.
//!
//! The register mapping compares builds of one register by the delay of its data path, so it
//! needs the delay of one level of logic, of a 2:1 multiplexer and the setup time of each
//! input pin of a flop. They come from the Liberty data of the cells as the library build keeps
//! it, at one operating point: the reference slew of the library and a gain of 4 (a load of four
//! times the input capacitance, the fanout-of-4 point of logical effort; Sutherland, Sproull and
//! Harris, *Logical Effort*, 1999). A delay is the largest of the rising and falling output of
//! every arc of the cell (the fitted line when the arc has one, else the table at that load);
//! a setup time is the largest rise or fall constraint of the setup arcs of the pin, read from
//! the table at the reference slew on both axes. Between the points of a table the value is
//! interpolated, outside them it is the value at the edge. A library with one delay for every
//! arc (`DelayKind::Unit`) gives that delay and no setup time.

use sc_db::library::{
    ArcKind, DelayKind, Library, Master, PinDirection, PinUse, Table, TableVar, TimingArc,
};

/// The gain of the operating point.
pub const GAIN: f64 = 4.0;

/// The delays the register mapping prices a build by, in ps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DelayEstimate {
    /// One level of logic: the smallest usable cell of the 2-input AND class.
    pub level_ps: f64,
    /// A 2:1 multiplexer: the cheapest usable cell of its class, else two levels.
    pub mux_ps: f64,
}

/// The value of `t` at the point that `value` gives for each axis, interpolated inside the
/// axes and held at the edge outside them.
fn table_at(t: &Table, value: impl Fn(TableVar) -> f64) -> f64 {
    let Some(v1) = t.var_1 else {
        return t.values.first().copied().unwrap_or(0.0);
    };
    let seg = |axis: &[f64], x: f64| -> (usize, usize, f64) {
        if axis.len() < 2 {
            return (0, 0, 0.0);
        }
        let x = x.max(axis[0]).min(axis[axis.len() - 1]);
        let i = axis
            .windows(2)
            .position(|w| x <= w[1])
            .unwrap_or(axis.len() - 2);
        let span = axis[i + 1] - axis[i];
        let w = if span > 0.0 {
            (x - axis[i]) / span
        } else {
            0.0
        };
        (i, i + 1, w)
    };
    let (r0, r1, w1) = seg(&t.index_1, value(v1));
    let n2 = t.index_2.len().max(1);
    let (c0, c1, w2) = match t.var_2 {
        Some(v2) => seg(&t.index_2, value(v2)),
        None => (0, 0, 0.0),
    };
    let at = |r: usize, c: usize| t.values.get(r * n2 + c).copied().unwrap_or(0.0);
    let lerp = |a: f64, b: f64, w: f64| a + (b - a) * w;
    let lo = lerp(at(r0, c0), at(r0, c1), w2);
    let hi = lerp(at(r1, c0), at(r1, c1), w2);
    lerp(lo, hi, w1)
}

fn ref_slew(lib: &Library) -> f64 {
    lib.ref_slew.as_ref().map_or(0.0, |r| r.ps)
}

/// The delay of one arc at the reference slew and gain `gain`.
fn arc_delay(lib: &Library, m: &Master, arc: &TimingArc, gain: f64) -> f64 {
    let slew = ref_slew(lib);
    if let Some(fit) = &arc.fit {
        return [&fit.rise, &fit.fall]
            .into_iter()
            .flatten()
            .map(|f| f.delay_ps(gain, slew))
            .fold(0.0, f64::max);
    }
    let cap = m.gain_cap_ff(arc.from);
    let value = |v: TableVar| match v {
        TableVar::LoadFf => gain * cap,
        _ => slew,
    };
    [&arc.tables.cell_rise, &arc.tables.cell_fall]
        .into_iter()
        .flatten()
        .map(|t| table_at(t, value))
        .fold(0.0, f64::max)
}

/// The delay of a combinational cell: its slowest arc at the operating point.
#[must_use]
pub fn cell_delay_ps(lib: &Library, m: &Master) -> f64 {
    if let DelayKind::Unit { delay_ps } = lib.delay {
        return delay_ps;
    }
    m.arcs
        .iter()
        .filter(|a| a.kind == ArcKind::Combinational)
        .map(|a| arc_delay(lib, m, a, GAIN))
        .fold(0.0, f64::max)
}

/// The delay of each input pin of a combinational cell to its output at the reference slew
/// and stage gain `gain`, by index in `Master::pins`: the largest rise or fall delay over the
/// combinational arcs from the pin (the fitted line `p + g*gain` when the arc has one, else
/// the table at the load `gain` times the pin capacitance), `None` for a pin without such an
/// arc or with a delay that is not a number. A fixed-delay library gives its delay for every
/// pin.
#[must_use]
pub fn pin_delays_ps(lib: &Library, m: &Master, gain: f64) -> Vec<Option<f64>> {
    let mut out = vec![None; m.pins.len()];
    for a in m.arcs.iter().filter(|a| a.kind == ArcKind::Combinational) {
        let d = match lib.delay {
            DelayKind::Unit { delay_ps } => delay_ps,
            DelayKind::Liberty => arc_delay(lib, m, a, gain),
        };
        if let Some(slot) = out.get_mut(usize::from(a.from)) {
            *slot = Some(slot.map_or(d, |x: f64| x.max(d)));
        }
    }
    if let DelayKind::Unit { delay_ps } = lib.delay {
        for (slot, p) in out.iter_mut().zip(&m.pins) {
            if p.direction == PinDirection::Input && p.use_ == PinUse::Signal {
                *slot = Some(delay_ps);
            }
        }
    }
    out.into_iter()
        .map(|d| d.filter(|x| x.is_finite()))
        .collect()
}

/// The delay of one (input pin, output pin) arc of a combinational cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcDelay {
    /// The input pin, an index in `Master::pins`.
    pub from: u16,
    /// The output pin, an index in `Master::pins`.
    pub to: u16,
    /// The largest rise or fall delay over the combinational arcs between the two, in ps.
    pub ps: f64,
}

/// The delay of each (input pin, output pin) pair of a combinational cell that has an arc, at
/// the reference slew and stage gain `gain`, ascending by (input, output): the value
/// [`pin_delays_ps`] takes per input pin, kept per output pin. A pair without a combinational
/// arc is absent, and so is one with no delay data or a delay that is not a number. A
/// fixed-delay library gives its delay for every (signal input, output) pair.
#[must_use]
pub fn arc_delays_ps(lib: &Library, m: &Master, gain: f64) -> Vec<ArcDelay> {
    let mut out: std::collections::BTreeMap<(u16, u16), f64> = std::collections::BTreeMap::new();
    if let DelayKind::Unit { delay_ps } = lib.delay {
        for (i, a) in (0u16..).zip(&m.pins) {
            if a.direction != PinDirection::Input || a.use_ != PinUse::Signal {
                continue;
            }
            for (j, b) in (0u16..).zip(&m.pins) {
                if b.direction == PinDirection::Output && b.use_ == PinUse::Signal {
                    out.insert((i, j), delay_ps);
                }
            }
        }
    } else {
        // An arc with neither a fit nor a delay table has no delay: it is absent, not 0 ps.
        let has_data = |a: &TimingArc| {
            a.fit.is_some() || a.tables.cell_rise.is_some() || a.tables.cell_fall.is_some()
        };
        for a in m
            .arcs
            .iter()
            .filter(|a| a.kind == ArcKind::Combinational && has_data(a))
        {
            let d = arc_delay(lib, m, a, gain);
            let slot = out.entry((a.from, a.to)).or_insert(d);
            *slot = slot.max(d);
        }
    }
    out.into_iter()
        .filter(|(_, ps)| ps.is_finite())
        .map(|((from, to), ps)| ArcDelay { from, to, ps })
        .collect()
}

/// The delay of one combinational arc at the load `load_ff` and the reference slew of the
/// library, in ps: the larger of the rising and falling Liberty table (NLDM), read at that
/// load; an arc with no table takes its fitted line at the gain `load_ff` over `gain_cap_ff`
/// (the input capacitance of the arc, [`Master::gain_cap_ff`]). `None` for an arc with neither.
#[must_use]
pub fn arc_delay_at_load_ps(
    lib: &Library,
    arc: &TimingArc,
    gain_cap_ff: f64,
    load_ff: f64,
) -> Option<f64> {
    if let DelayKind::Unit { delay_ps } = lib.delay {
        return Some(delay_ps);
    }
    let slew = ref_slew(lib);
    let tables = [&arc.tables.cell_rise, &arc.tables.cell_fall];
    if tables.iter().any(|t| t.is_some()) {
        let d = tables
            .into_iter()
            .flatten()
            .map(|t| {
                table_at(t, |v| match v {
                    TableVar::LoadFf => load_ff,
                    _ => slew,
                })
            })
            .fold(0.0, f64::max);
        return d.is_finite().then_some(d);
    }
    let fit = arc.fit.as_ref()?;
    let gain = if gain_cap_ff > 0.0 {
        load_ff / gain_cap_ff
    } else {
        0.0
    };
    let d = [&fit.rise, &fit.fall]
        .into_iter()
        .flatten()
        .map(|f| f.delay_ps(gain, slew))
        .fold(0.0, f64::max);
    d.is_finite().then_some(d)
}

/// The setup time of input pin `pin` of a flop: its largest setup constraint at the reference
/// slew, 0 when it has none.
#[must_use]
pub fn setup_ps(lib: &Library, m: &Master, pin: u16) -> f64 {
    if matches!(lib.delay, DelayKind::Unit { .. }) {
        return 0.0;
    }
    let slew = ref_slew(lib);
    m.arcs
        .iter()
        .filter(|a| a.to == pin && matches!(a.kind, ArcKind::SetupRising | ArcKind::SetupFalling))
        .flat_map(|a| [&a.tables.rise_constraint, &a.tables.fall_constraint])
        .flatten()
        .map(|t| table_at(t, |_| slew))
        .fold(0.0, f64::max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_is_interpolated_inside_and_held_outside() {
        let t = Table {
            var_1: Some(TableVar::InputSlewPs),
            index_1: vec![10.0, 20.0],
            var_2: Some(TableVar::LoadFf),
            index_2: vec![1.0, 3.0],
            values: vec![100.0, 200.0, 300.0, 400.0],
        };
        let at = |s: f64, l: f64| {
            table_at(&t, |v| match v {
                TableVar::LoadFf => l,
                _ => s,
            })
        };
        assert!((at(10.0, 1.0) - 100.0).abs() < 1e-9);
        assert!((at(20.0, 3.0) - 400.0).abs() < 1e-9);
        assert!((at(15.0, 2.0) - 250.0).abs() < 1e-9);
        assert!((at(5.0, 0.0) - 100.0).abs() < 1e-9);
        assert!((at(99.0, 9.0) - 400.0).abs() < 1e-9);
        let c = Table {
            var_1: None,
            index_1: vec![],
            var_2: None,
            index_2: vec![],
            values: vec![7.0],
        };
        assert!((table_at(&c, |_| 1.0) - 7.0).abs() < 1e-9);
    }
}
