//! Fitted delay model: `d = a + b * h` per timing arc and output edge.
//!
//! The model is the linear form of logical effort, `d = p + g * h` (Sutherland, Sproull and
//! Harris, "Logical Effort: Designing Fast CMOS Circuits", 1999), with the process time
//! constant folded in: `a` (ps) plays the role of `tau * p` and `b` (ps) of `tau * g`.
//! `h = C_load / C_in`, with `C_in` the `cap_ff` of the arc's `from` pin.
//!
//! Outcomes, none of them silent:
//!
//! - Both `cell_rise` and `cell_fall` have exactly one `LoadFf` axis and `C_in > 0`: the arc
//!   gets a fit.
//! - One load point only (`h` takes a single value): the fit is `b = 0`, `a = mean(d)`, and
//!   the arc reports a folded `LB0009` warning.
//! - `C_in <= 0` (zero input capacitance): no fit, folded `LB0010` warning.
//! - A constant table, a table without a `LoadFf` axis, or a missing `cell_rise` or
//!   `cell_fall`: no fit (`fit == None`). The arc has no load dependence to fit, so this is
//!   a documented outcome and not a diagnostic.
//! - Arc kinds other than `Combinational`, `RisingEdge`, `FallingEdge`, `ThreeStateEnable`,
//!   `ThreeStateDisable`, `Clear` and `Preset` (checks, pulse width) are not fitted.
//! - A fit with a non-finite value is `LB0007`.

use sc_db::library::{Arc, ArcKind, Fit, FittedDelay, Master, Table, TableVar};

use crate::codes::{LB0007, LB0009, LB0010};
use crate::ctx::Ctx;

/// The index of the `LoadFf` axis of `t` (1 or 2), if it has exactly one.
fn load_axis(t: &Table) -> Option<u8> {
    match (t.var_1, t.var_2) {
        (Some(TableVar::LoadFf), v2) if v2 != Some(TableVar::LoadFf) => Some(1),
        (v1, Some(TableVar::LoadFf)) if v1.is_some() && v1 != Some(TableVar::LoadFf) => Some(2),
        _ => None,
    }
}

/// The loads of `t` in fF, if it has exactly one `LoadFf` axis.
fn loads(t: &Table) -> Option<&[f64]> {
    match load_axis(t)? {
        1 => Some(&t.index_1),
        _ => Some(&t.index_2),
    }
}

/// Fits `d = a + b * h` to every point of `t`.
///
/// Every table point `(slew_i, load_j, d_ij)` gives one sample `(h_j, d_ij)` with
/// `h_j = load_j / c_in_ff`. The slew axis is not a regressor, so its spread shows up in
/// `rms_ps`. Ordinary least squares over the `n` samples:
///
/// ```text
/// h_mean = sum(h) / n,  d_mean = sum(d) / n
/// b = sum((h - h_mean) * (d - d_mean)) / sum((h - h_mean)^2)
/// a = d_mean - b * h_mean
/// rms = sqrt(sum((d - a - b * h)^2) / n)
/// ```
///
/// When `sum((h - h_mean)^2) == 0` (one load point), `b = 0` and `a = d_mean`. Sums run in
/// table order, so the result is deterministic.
///
/// Returns `None` when `c_in_ff <= 0`, when `t` has no single `LoadFf` axis (including a
/// constant table), when `t` is malformed, or when a result is not finite.
#[must_use]
#[allow(
    clippy::many_single_char_names,
    reason = "a, b, d, h, n, r are the names of the formulas"
)]
pub(crate) fn fit_table(t: &Table, c_in_ff: f64) -> Option<Fit> {
    if c_in_ff.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let axis = load_axis(t)?;
    let n_1 = t.index_1.len();
    let n_2 = t.index_2.len().max(1);
    if t.values.len() != n_1 * n_2 || t.values.is_empty() {
        return None;
    }
    // Sample h of value `k` in row-major order.
    let h_of = |k: usize| {
        let load = if axis == 1 {
            t.index_1[k / n_2]
        } else {
            t.index_2[k % n_2]
        };
        load / c_in_ff
    };
    let n = t.values.len();
    #[allow(clippy::cast_precision_loss, reason = "table sizes are far below 2^52")]
    let nf = n as f64;
    let (mut sh, mut sd) = (0.0, 0.0);
    for (k, d) in t.values.iter().enumerate() {
        sh += h_of(k);
        sd += d;
    }
    let (hm, dm) = (sh / nf, sd / nf);
    let (mut sxx, mut sxy) = (0.0, 0.0);
    for (k, d) in t.values.iter().enumerate() {
        let dh = h_of(k) - hm;
        sxx += dh * dh;
        sxy += dh * (d - dm);
    }
    let b = if sxx == 0.0 { 0.0 } else { sxy / sxx };
    let a = dm - b * hm;
    let mut sr = 0.0;
    for (k, d) in t.values.iter().enumerate() {
        let r = d - a - b * h_of(k);
        sr += r * r;
    }
    let rms = (sr / nf).sqrt();
    if !(a.is_finite() && b.is_finite() && rms.is_finite()) {
        return None;
    }
    // `+ 0.0` turns -0.0 into 0.0.
    Some(Fit {
        a_ps: a + 0.0,
        b_ps: b + 0.0,
        rms_ps: rms + 0.0,
        points: u32::try_from(n).ok()?,
    })
}

fn is_fitted_kind(k: ArcKind) -> bool {
    matches!(
        k,
        ArcKind::Combinational
            | ArcKind::RisingEdge
            | ArcKind::FallingEdge
            | ArcKind::ThreeStateEnable
            | ArcKind::ThreeStateDisable
            | ArcKind::Clear
            | ArcKind::Preset
    )
}

/// Fits one arc. `None` for the documented no-fit outcomes in the module comment.
fn fit_arc(arc: &Arc, c_in_ff: f64, ctx: &mut Ctx) -> Option<FittedDelay> {
    if !is_fitted_kind(arc.kind) {
        return None;
    }
    let rise_t = arc.tables.cell_rise.as_ref()?;
    let fall_t = arc.tables.cell_fall.as_ref()?;
    let (rl, fl) = (loads(rise_t)?, loads(fall_t)?);
    if c_in_ff.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        ctx.fold(
            LB0010,
            "fit input cap",
            "no delay fit: the input pin of the arc has no capacitance or zero capacitance",
            None,
        );
        return None;
    }
    if rl.len() < 2 || fl.len() < 2 {
        ctx.fold(
            LB0009,
            "fit one load point",
            "delay fit is degenerate: a table has one load point, so the slope is 0",
            None,
        );
    }
    let (Some(rise), Some(fall)) = (fit_table(rise_t, c_in_ff), fit_table(fall_t, c_in_ff)) else {
        ctx.fold(
            LB0007,
            "fit not finite",
            "delay fit is not finite or its table is malformed",
            None,
        );
        return None;
    };
    Some(FittedDelay { rise, fall })
}

/// Sets `arc.fit` for every arc of `masters`. See the module comment for the outcomes.
///
/// `C_in` is the `cap_ff` of the arc's `from` pin.
pub(crate) fn apply(masters: &mut [Master], ctx: &mut Ctx) {
    for m in masters {
        let caps: Vec<f64> = m.pins.iter().map(|p| p.cap_ff).collect();
        for arc in &mut m.arcs {
            let c_in = caps.get(usize::from(arc.from)).copied().unwrap_or(0.0);
            arc.fit = fit_arc(arc, c_in, ctx);
        }
    }
}

#[cfg(test)]
mod tests {
    use sc_api::diag::Diagnostic;
    use sc_db::library::{ArcKind, Nldm, Sense};

    use super::*;

    fn table(slews: &[f64], loads: &[f64], f: impl Fn(usize, usize) -> f64) -> Table {
        let mut values = Vec::new();
        for i in 0..slews.len() {
            for j in 0..loads.len() {
                values.push(f(i, j));
            }
        }
        Table {
            var_1: Some(TableVar::InputSlewPs),
            index_1: slews.to_vec(),
            var_2: Some(TableVar::LoadFf),
            index_2: loads.to_vec(),
            values,
        }
    }

    const SLEWS: [f64; 3] = [10.0, 20.0, 40.0];
    const LOADS: [f64; 4] = [1.0, 2.0, 4.0, 8.0];

    fn line(offset: impl Fn(usize) -> f64) -> Table {
        table(&SLEWS, &LOADS, |i, j| {
            12.5 + 3.25 * (LOADS[j] / 2.0) + offset(i)
        })
    }

    fn near(x: f64, y: f64) -> bool {
        (x - y).abs() < 1e-9
    }

    #[test]
    fn recovers_exact_line() {
        let f = fit_table(&line(|_| 0.0), 2.0).unwrap();
        assert!(near(f.a_ps, 12.5), "{f:?}");
        assert!(near(f.b_ps, 3.25), "{f:?}");
        assert!(near(f.rms_ps, 0.0), "{f:?}");
        assert_eq!(f.points, 12);
    }

    #[test]
    fn slew_spread_goes_to_rms() {
        #[allow(clippy::cast_precision_loss, reason = "index 0..3")]
        let f = fit_table(&line(|i| 10.0 * i as f64), 2.0).unwrap();
        assert!(near(f.a_ps, 22.5), "{f:?}");
        assert!(near(f.b_ps, 3.25), "{f:?}");
        assert!(f.rms_ps > 1.0, "{f:?}");
    }

    #[test]
    fn load_axis_first_gives_same_fit() {
        let t = table(&LOADS, &SLEWS, |j, _| 12.5 + 3.25 * (LOADS[j] / 2.0));
        let t = Table {
            var_1: Some(TableVar::LoadFf),
            var_2: Some(TableVar::InputSlewPs),
            ..t
        };
        let f = fit_table(&t, 2.0).unwrap();
        assert!(near(f.a_ps, 12.5) && near(f.b_ps, 3.25) && near(f.rms_ps, 0.0));
        assert_eq!(f.points, 12);
    }

    #[test]
    fn no_fit_without_a_single_load_axis_or_cap() {
        let constant = Table {
            var_1: None,
            index_1: vec![],
            var_2: None,
            index_2: vec![],
            values: vec![5.0],
        };
        assert!(fit_table(&constant, 2.0).is_none());
        let slew_only = Table {
            var_1: Some(TableVar::InputSlewPs),
            index_1: vec![1.0, 2.0],
            var_2: None,
            index_2: vec![],
            values: vec![1.0, 2.0],
        };
        assert!(fit_table(&slew_only, 2.0).is_none());
        assert!(fit_table(&line(|_| 0.0), 0.0).is_none());
        assert!(fit_table(&line(|_| 0.0), -1.0).is_none());
    }

    fn arc_with(rise: Table, fall: Table) -> Arc {
        Arc {
            from: 0,
            to: 1,
            kind: ArcKind::Combinational,
            sense: Sense::Negative,
            when: None,
            tables: Nldm {
                cell_rise: Some(rise),
                cell_fall: Some(fall),
                ..Nldm::default()
            },
            fit: None,
        }
    }

    fn run(arc: &Arc, c_in: f64) -> (Option<FittedDelay>, Vec<Diagnostic>) {
        let mut ctx = Ctx::new();
        let f = fit_arc(arc, c_in, &mut ctx);
        (f, ctx.finish())
    }

    #[test]
    fn single_load_point() {
        let t = table(&SLEWS, &[2.0], |i, _| {
            10.0 + 2.0 * f64::from(u8::try_from(i).unwrap())
        });
        let (f, d) = run(&arc_with(t.clone(), t), 2.0);
        let f = f.unwrap();
        assert!(near(f.rise.b_ps, 0.0));
        assert!(near(f.rise.a_ps, 12.0));
        assert_eq!(f.rise.points, 3);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code.as_str(), "LB0009");
    }

    #[test]
    fn zero_input_cap() {
        let t = line(|_| 0.0);
        let (f, d) = run(&arc_with(t.clone(), t), 0.0);
        assert!(f.is_none());
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].code.as_str(), "LB0010");
    }

    #[test]
    fn constant_tables_give_no_fit_and_no_diagnostic() {
        let c = Table {
            var_1: None,
            index_1: vec![],
            var_2: None,
            index_2: vec![],
            values: vec![5.0],
        };
        let (f, d) = run(&arc_with(c.clone(), c), 2.0);
        assert!(f.is_none());
        assert_eq!(d.len(), 0);
    }

    #[test]
    fn check_arcs_are_not_fitted() {
        let t = line(|_| 0.0);
        let mut a = arc_with(t.clone(), t);
        a.kind = ArcKind::SetupRising;
        let (f, d) = run(&a, 2.0);
        assert!(f.is_none() && d.is_empty());
    }

    #[test]
    fn sky130_fits_are_sane() {
        let (ms, _) = crate::electrical::tests::sky130();
        let mut ms = ms.clone();
        let mut ctx = Ctx::new();
        apply(&mut ms, &mut ctx);
        let (mut n, mut rms) = (0, Vec::new());
        for m in &ms {
            for a in m.arcs.iter().filter(|a| a.kind == ArcKind::Combinational) {
                let f = a
                    .fit
                    .as_ref()
                    .unwrap_or_else(|| panic!("{} has an unfitted arc", m.name));
                for e in [&f.rise, &f.fall] {
                    assert!(e.a_ps.is_finite() && e.b_ps.is_finite(), "{}", m.name);
                    assert!(e.b_ps > 0.0, "{}: {e:?}", m.name);
                    assert_eq!(e.points, 49, "{}", m.name);
                    rms.push(e.rms_ps);
                }
                n += 1;
            }
        }
        rms.sort_by(f64::total_cmp);
        eprintln!(
            "fitted combinational arcs {n}, rms median {} max {}; diagnostics {:?}",
            rms[rms.len() / 2],
            rms[rms.len() - 1],
            ctx.finish()
        );
    }
}
