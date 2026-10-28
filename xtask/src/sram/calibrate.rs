//! `sram fit`: fits the model to the efabless macros (and extra points) and writes the profile.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Result, bail};

use super::data::{self, MACROS, Macro, Point, SOURCE};
use super::fit::{self, Fitted, Quantity, Term};
use super::profile::{
    Area, DataRow, Envelope, FitError, Leakage, Meta, Profile, Tables, Tech, Timing,
};

/// The factor by which the envelope of the generator is wider than the data, each way.
const ENVELOPE_FACTOR: u32 = 4;

/// The error bound of each class of quantity, in percent (set by the project, proposed: no source gives them).
pub const BOUND_TIMING: f64 = 10.0;
/// See [`BOUND_TIMING`].
pub const BOUND_AREA: f64 = 25.0;
/// See [`BOUND_TIMING`].
pub const BOUND_LEAKAGE: f64 = 20.0;

/// The profile and the text report of a fit.
pub struct Fit {
    /// The fitted profile.
    pub profile: Profile,
    /// The report: candidate forms and per-point errors.
    pub report: String,
}

#[allow(
    clippy::cast_precision_loss,
    reason = "a count of at most a few points"
)]
fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

/// Relative in-sample and leave-one-out errors of a constant fitted as the mean of `v`.
fn constant_errors(v: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let m = mean(v);
    let rel = |p: f64, a: f64| if a == 0.0 { 0.0 } else { 100.0 * (p - a) / a };
    let ins = v.iter().map(|&a| rel(m, a)).collect();
    let loo = (0..v.len())
        .map(|i| {
            let rest: Vec<f64> = v
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, &x)| x)
                .collect();
            rel(mean(&rest), v[i])
        })
        .collect();
    (ins, loo)
}

fn max_abs(v: &[f64]) -> f64 {
    v.iter().fold(0.0, |m, e| m.max(e.abs()))
}

fn error_row(
    quantity: &str,
    model: &str,
    points: usize,
    ins: &[f64],
    loo: &[f64],
    bound: f64,
    note: &str,
) -> FitError {
    let loo_max = max_abs(loo);
    FitError {
        quantity: quantity.to_owned(),
        model: model.to_owned(),
        points: u32::try_from(points).unwrap_or(u32::MAX),
        in_sample_max_pct: round1(max_abs(ins)),
        loo_max_pct: round1(loo_max),
        bound_pct: bound,
        met: round1(loo_max) <= bound,
        note: note.to_owned(),
    }
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn chosen(points: &[Point], q: Quantity, want: &[Term]) -> Result<Fitted> {
    let Some(f) = fit::choose(points, q) else {
        bail!("no {} form could be fitted", q.name());
    };
    if f.terms != want {
        bail!(
            "the best {} form is {:?}, the profile holds {:?}; extend the profile first",
            q.name(),
            f.terms,
            want
        );
    }
    Ok(f)
}

/// The coefficients and fit errors of the modelled quantities (area, height, clock to q,
/// leakage). They depend on the points that are not redistributed, so they are fitted by
/// [`run`] and only copied by [`reproduce`].
struct Model {
    area: [f64; 2],
    height: [f64; 2],
    tcq: [f64; 3],
    leak: f64,
    rows: Vec<FitError>,
    provenance: String,
}

/// Fits the profile.
///
/// # Errors
/// A data file is missing or odd, or the best form of a quantity is not the one the profile
/// has fields for.
pub fn run(dir: &Path, extra: &[Point]) -> Result<Fit> {
    build(dir, extra, None)
}

/// The profile that the repository alone can reproduce: everything derived from the three
/// efabless macros (rows, constants, tables, envelope and the errors of the constants) is
/// computed again, and the coefficients and errors of the four modelled quantities, which were
/// fitted with points that are not redistributed, are copied from `stored`.
///
/// # Errors
/// A data file is missing or odd.
pub fn reproduce(dir: &Path, stored: &Profile) -> Result<Fit> {
    let model = Model {
        area: [stored.area.bit_um2, stored.area.bit_column_um2],
        height: [stored.area.row_um, stored.area.base_um],
        tcq: [
            stored.timing.tcq_per_log2_words_ns,
            stored.timing.tcq_per_log2_bits_ns,
            stored.timing.tcq_offset_ns,
        ],
        leak: stored.leakage.per_bit_mw,
        provenance: stored.profile.provenance.clone(),
        rows: ["area", "height", "clock_to_q", "leakage"]
            .iter()
            .filter_map(|q| stored.error(q).cloned())
            .collect(),
    };
    build(dir, &[], Some(model))
}

#[allow(clippy::too_many_lines, reason = "one block per quantity")]
fn build(dir: &Path, extra: &[Point], given: Option<Model>) -> Result<Fit> {
    let macros: Vec<Macro> = MACROS
        .iter()
        .map(|m| data::read_macro(dir, m))
        .collect::<Result<_>>()?;
    let mut points: Vec<Point> = macros.iter().map(|m| m.point.clone()).collect();
    points.extend(extra.iter().cloned());
    let n = points.len();
    let mut report = String::new();
    let model = match given {
        Some(m) => m,
        None => fit_model(&points, n, extra.len(), &mut report)?,
    };

    // The constants, from the three efabless macros of one OpenRAM release.
    let col = |f: &dyn Fn(&Macro) -> f64| -> Vec<f64> { macros.iter().map(f).collect() };
    let setup = col(&|m| m.setup_ns);
    let hold = col(&|m| m.hold_ns);
    let cap = col(&|m| m.input_cap_pf);
    let slope = col(&|m| (m.delay_ns[2] - m.delay_ns[0]) / (m.load_pf[2] - m.load_pf[0]));
    let mid = col(&|m| {
        let predicted = m.delay_ns[0]
            + (m.delay_ns[2] - m.delay_ns[0]) / (m.load_pf[2] - m.load_pf[0])
                * (m.load_pf[1] - m.load_pf[0]);
        100.0 * (predicted - m.delay_ns[1]) / m.delay_ns[1]
    });
    let period = col(&|m| m.min_period_ns / m.point.tcq_ns);
    let pulse = col(&|m| m.min_pulse_ns / m.min_period_ns);
    let transition: Vec<f64> = (0..3)
        .map(|k| mean(&col(&|m| m.transition_ns[k])))
        .collect();
    for m in &macros {
        let bits = |m: &Macro| -> Vec<u64> {
            m.thresholds_pct
                .iter()
                .chain(&m.load_pf)
                .map(|v| v.to_bits())
                .collect()
        };
        if bits(m) != bits(&macros[0]) || m.supply_v.to_bits() != macros[0].supply_v.to_bits() {
            bail!(
                "{}: load axis or thresholds differ from the first macro",
                m.point.name
            );
        }
    }
    let _ = writeln!(report, "constants over {} efabless macros", macros.len());
    for (name, v) in [
        ("setup_ns", &setup),
        ("hold_ns", &hold),
        ("input_cap_pf", &cap),
        ("load_slope_ns_per_pf", &slope),
        ("period_per_tcq", &period),
        ("pulse_per_period", &pulse),
    ] {
        let _ = writeln!(report, "  {name:24} values {v:?} mean {}", mean(v));
    }
    let _ = writeln!(
        report,
        "  mid-load point predicted by the linear slope, error % {mid:?}"
    );

    let timing_bound = BOUND_TIMING;
    let constant = |name: &str, v: &[f64], what: &str, bound: f64, note: &str| {
        let (i, l) = constant_errors(v);
        error_row(name, what, v.len(), &i, &l, bound, note)
    };
    let mut rows = model.rows.clone();
    rows.push(constant(
        "setup",
        &setup,
        "constant",
        timing_bound,
        "identical in the three macros, which are one OpenRAM release; no other release is \
         known to give the same value",
    ));
    rows.push(constant(
        "hold",
        &hold,
        "constant",
        timing_bound,
        "identical in the three macros of one OpenRAM release",
    ));
    rows.push(constant(
        "input_cap",
        &cap,
        "constant",
        timing_bound,
        "identical in the three macros",
    ));
    rows.push(constant(
        "load_slope",
        &slope,
        "mean slope between the smallest and the largest load",
        timing_bound,
        "the middle load point is 0.05 percent off the straight line at most",
    ));
    rows.push(constant(
        "min_period",
        &period,
        "ratio to the clock-to-output time",
        timing_bound,
        "three macros of one OpenRAM release",
    ));

    let m0 = &macros[0];
    // The envelope is the range of the efabless rows widened by a factor of four each way. The
    // factor is proposed, not measured: the fit error is known only inside the range of the data.
    let widen = |(lo, hi): (u32, u32)| (lo.div_ceil(ENVELOPE_FACTOR).max(1), hi * ENVELOPE_FACTOR);
    let col_u32 = |f: &dyn Fn(&Point) -> u32| -> (u32, u32) {
        let v: Vec<u32> = macros.iter().map(|m| f(&m.point)).collect();
        (
            v.iter().copied().min().unwrap_or(0),
            v.iter().copied().max().unwrap_or(0),
        )
    };
    let (words_min, words_max) = widen(col_u32(&|p| p.words));
    let (bits_min, bits_max) = widen(col_u32(&|p| p.bits));
    let (total_bits_min, total_bits_max) = widen(col_u32(&|p| p.words * p.bits));
    let envelope = Envelope {
        rule: format!(
            "the range of the efabless rows widened by a factor of {ENVELOPE_FACTOR} each way (proposed)"
        ),
        words_min,
        words_max,
        bits_min,
        bits_max,
        total_bits_min,
        total_bits_max,
    };
    let data_rows = macros
        .iter()
        .map(|m| DataRow {
            name: m.point.name.clone(),
            source: format!(
                "{SOURCE}/{0}/{0}.lef, {0}_TT_1p8V_25C.lib, {0}.log",
                m.point.name
            ),
            licence: "Apache-2.0".to_owned(),
            words: m.point.words,
            bits: m.point.bits,
            mux: m.point.mux,
            rows: m.rows,
            cols: m.cols,
            width_um: m.point.width_um,
            height_um: m.point.height_um,
            area_um2: m.point.area_um2,
            tcq_ns: m.point.tcq_ns,
            leakage_mw: m.point.leakage_mw,
            min_period_ns: m.min_period_ns,
        })
        .collect();
    let profile = Profile {
        profile: Meta {
            name: "sky130-openram-v1".to_owned(),
            corner: "tt_1p8v_25c".to_owned(),
            data_licence: "Apache-2.0".to_owned(),
            data_source: SOURCE.to_owned(),
            provenance: model.provenance.clone(),
        },
        envelope,
        tech: Tech {
            site: "unithd".to_owned(),
            vertical_pin_layer: "met4".to_owned(),
            horizontal_pin_layer: "met3".to_owned(),
            pin_pitch_tracks: 2,
            pin_margin_um: 12.0,
        },
        area: Area {
            bit_um2: model.area[0],
            bit_column_um2: model.area[1],
            row_um: model.height[0],
            base_um: model.height[1],
            mux_max_aspect: 2.0,
        },
        timing: Timing {
            tcq_offset_ns: model.tcq[2],
            tcq_per_log2_words_ns: model.tcq[0],
            tcq_per_log2_bits_ns: model.tcq[1],
            load_slope_ns_per_pf: mean(&slope),
            transition_ns: [transition[0], transition[1], transition[2]],
            setup_ns: mean(&setup),
            hold_ns: mean(&hold),
            input_cap_pf: mean(&cap),
            period_per_tcq: mean(&period),
            pulse_per_period: mean(&pulse),
        },
        leakage: Leakage {
            per_bit_mw: model.leak,
        },
        tables: Tables {
            input_threshold_pct: m0.thresholds_pct[0],
            output_threshold_pct: m0.thresholds_pct[1],
            slew_lower_pct: m0.thresholds_pct[2],
            slew_upper_pct: m0.thresholds_pct[3],
            supply_v: m0.supply_v,
            load_pf: m0.load_pf,
        },
        fit: rows,
        efabless: data_rows,
    };
    Ok(Fit { profile, report })
}

/// Fits the four modelled quantities and writes the comparison of the candidates to `report`.
fn fit_model(points: &[Point], n: usize, extra: usize, report: &mut String) -> Result<Model> {
    for q in [
        Quantity::Area,
        Quantity::Height,
        Quantity::Tcq,
        Quantity::Leakage,
    ] {
        let _ = writeln!(report, "candidates for {} ({} points)", q.name(), n);
        let (max_terms, cands) = q.candidates();
        for (c, f) in cands.iter().zip(fit::all(points, q)) {
            let names: Vec<&str> = c.iter().map(|t| t.name()).collect();
            match f {
                Some(f) => {
                    let _ = writeln!(
                        report,
                        "  {:34} terms {} in-sample {:6.1} loo {:6.1}{}",
                        names.join(" + "),
                        c.len(),
                        f.in_sample_max(),
                        f.loo_max(),
                        if c.len() > max_terms {
                            "  (too many terms)"
                        } else {
                            ""
                        }
                    );
                }
                None => {
                    let _ = writeln!(report, "  {:34} singular", names.join(" + "));
                }
            }
        }
    }

    let area = chosen(points, Quantity::Area, &[Term::Bits, Term::Width])?;
    let height = chosen(points, Quantity::Height, &[Term::Rows, Term::One])?;
    let tcq = chosen(
        points,
        Quantity::Tcq,
        &[Term::Log2Words, Term::Log2Width, Term::One],
    )?;
    let leak = chosen(points, Quantity::Leakage, &[Term::Bits])?;
    for (q, f) in [
        (Quantity::Area, &area),
        (Quantity::Height, &height),
        (Quantity::Tcq, &tcq),
        (Quantity::Leakage, &leak),
    ] {
        let _ = writeln!(report, "chosen {}: {}", q.name(), f.describe());
        for (p, (a, b)) in points.iter().zip(f.in_sample.iter().zip(&f.loo)) {
            let _ = writeln!(report, "  {:42} in-sample {a:7.1}  loo {b:7.1}", p.name);
        }
    }

    let fe = |name: &str, f: &Fitted, bound: f64, note: &str| {
        error_row(name, &f.describe(), n, &f.in_sample, &f.loo, bound, note)
    };
    let rows = vec![
        fe(
            "area",
            &area,
            BOUND_AREA,
            "bit cells and per-output-bit periphery; the array organisation (rows, columns) \
             does not reduce the leave-one-out error further with seven points",
        ),
        fe(
            "height",
            &height,
            BOUND_AREA,
            "linear in array rows; the width follows from area over height",
        ),
        fe(
            "clock_to_q",
            &tcq,
            BOUND_TIMING,
            "at the smallest load; the load slope is separate",
        ),
        fe(
            "leakage",
            &leak,
            BOUND_LEAKAGE,
            "proportional to stored bits",
        ),
    ];
    Ok(Model {
        area: [area.coef[0], area.coef[1]],
        height: [height.coef[0], height.coef[1]],
        tcq: [tcq.coef[0], tcq.coef[1], tcq.coef[2]],
        leak: leak.coef[0],
        rows,
        provenance: format!(
            "the coefficients and errors of area, height, clock_to_q and leakage were fitted on the \
             {} efabless rows and {extra} further points that are not redistributed; every other \
             value comes from the efabless rows",
            MACROS.len()
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_have_zero_error_when_equal() {
        let (i, l) = constant_errors(&[2.0, 2.0, 2.0]);
        assert_eq!(max_abs(&i), 0.0);
        assert_eq!(max_abs(&l), 0.0);
    }

    #[test]
    fn leave_one_out_of_a_constant_uses_the_others() {
        let (i, l) = constant_errors(&[1.0, 2.0, 3.0]);
        // Mean 2: errors 100, 0, -33.33; without the first the mean is 2.5 (+150 percent).
        assert!((i[0] - 100.0).abs() < 1e-9);
        assert!((l[0] - 150.0).abs() < 1e-9);
    }
}
