//! The error of a timing model at the role nets of the arithmetic regions: the numbers behind
//! the knob `datapath.timer_error` (design page `design/frontend-and-synthesis/timer-error`).
//!
//! A role net is an operand net or a result net of a datapath region, read at its driver pin
//! (`sc_cmd_timing::predict::RoleNet`). A sample is a role net whose driver pin the prediction
//! and the reference both have (`Matching`, matched by instance path). Its error is the
//! prediction minus the reference:
//!
//! - the arrival error in ps (the later edge on each side);
//! - the slack error in ps (the worse edge on each side).
//!
//! Two forms of the error are scored. The absolute form is the error in ps. The relative form
//! is the error divided by the arrival the prediction gives at the net, which is what the
//! first timer knows when it judges a region.
//!
//! The tolerance `e` of the first choice is used in one direction: a region whose estimated
//! slack is below `-e` (absolute), or below `-r` times its estimated arrival (relative), is
//! said to be surely failing. That call is wrong when the reference slack is not below zero, so
//! only the pessimism of the prediction (reference slack minus predicted slack, positive when
//! the prediction is too slow) can break it; an optimistic prediction never does. The
//! candidates for `e` are the quantiles of the pessimism, not zero below. The score of a
//! candidate is how many role nets it calls surely failing and how many of those are met in
//! the reference (`wrong`). The two-sided error is reported next to it as the quality of the
//! model.
//!
//! Pure functions of a [`Matching`] and the role list of the prediction; the timers are read
//! in `sc-cmd-timing`.

use std::collections::{BTreeMap, BTreeSet};

use sc_cmd_timing::predict::{Reading, RoleNet, RoleSide};
use serde::{Deserialize, Serialize};

use super::predict_match::Matching;
use super::stats::{median, quantile, spearman};

/// The quantiles that are scored, by name.
pub(crate) const GRID: [(&str, f64); 5] = [
    ("p50", 0.5),
    ("p90", 0.9),
    ("p95", 0.95),
    ("p99", 0.99),
    ("max", 1.0),
];

/// One role net of both sides.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Sample {
    pub side: RoleSide,
    pub pred_arrival: f64,
    pub ref_arrival: f64,
    pub pred_slack: f64,
    pub ref_slack: f64,
}

impl Sample {
    pub(crate) fn arrival_err(&self) -> f64 {
        self.pred_arrival - self.ref_arrival
    }

    pub(crate) fn slack_err(&self) -> f64 {
        self.pred_slack - self.ref_slack
    }

    /// How much too slow the prediction is: reference slack minus predicted slack.
    pub(crate) fn pess(&self) -> f64 {
        -self.slack_err()
    }

    /// The error of the form `rel` per ps of predicted arrival, `None` for a net with no
    /// positive predicted arrival.
    fn per_arrival(&self, ps: f64) -> Option<f64> {
        (self.pred_arrival > 0.0).then(|| ps.abs() / self.pred_arrival)
    }
}

fn later(a: [f64; 2]) -> Option<f64> {
    a.iter()
        .copied()
        .filter(|x| x.is_finite())
        .max_by(f64::total_cmp)
}

/// The samples of the role nets of `roles` among the matched driver pins of `m`, in matching
/// order. A net that is a role of several regions counts once per side. A pin with no finite
/// arrival or slack on either side is left out.
pub(crate) fn samples(m: &Matching, roles: &[RoleNet]) -> Vec<Sample> {
    let by_driver: BTreeSet<(&str, RoleSide)> =
        roles.iter().map(|r| (r.driver.as_str(), r.side)).collect();
    let mut out = Vec::new();
    for p in m.pairs.iter().filter(|p| p.driver) {
        let (Some(pa), Some(ra)) = (later(p.pred.arrival), later(p.refr.arrival)) else {
            continue;
        };
        if !p.pred.slack.is_finite() || !p.refr.slack.is_finite() {
            continue;
        }
        for side in [RoleSide::Operand, RoleSide::Result] {
            if by_driver.contains(&(p.pred.name.as_str(), side)) {
                out.push(Sample {
                    side,
                    pred_arrival: pa,
                    ref_arrival: ra,
                    pred_slack: p.pred.slack,
                    ref_slack: p.refr.slack,
                });
            }
        }
    }
    out
}

/// One row per role net of the prediction, for the root-cause check of the outliers: both sides
/// of the net (names, cells, fanout, arrival, required, slack) and whether the role resolves to
/// the same driver pin in the reference. A role net of the prediction whose driver pin the
/// reference does not have is listed with `matched: false`.
pub(crate) fn diagnose(m: &Matching, prd: &Reading, rfr: &Reading) -> Vec<serde_json::Value> {
    let net_of = |r: &Reading| -> BTreeMap<String, usize> {
        r.nets
            .iter()
            .enumerate()
            .map(|(i, n)| (n.driver.clone(), i))
            .collect()
    };
    let (np, nr) = (net_of(prd), net_of(rfr));
    let ref_role: BTreeMap<(&str, &str), &str> = rfr
        .roles
        .iter()
        .map(|r| ((r.region.as_str(), r.role.as_str()), r.driver.as_str()))
        .collect();
    let pair: BTreeMap<&str, &super::predict_match::Pair> = m
        .pairs
        .iter()
        .filter(|p| p.driver)
        .map(|p| (p.pred.name.as_str(), p))
        .collect();
    let late = |a: [f64; 2]| later(a);
    let mut out = Vec::new();
    for r in &prd.roles {
        let side = match r.side {
            RoleSide::Operand => "operand",
            RoleSide::Result => "result",
        };
        let p = pair.get(r.driver.as_str());
        let info = |rd: &Reading, ix: &BTreeMap<String, usize>, d: &str| {
            ix.get(d).map(|&i| {
                let n = &rd.nets[i];
                serde_json::json!({"cell": n.cell, "fanout": n.sinks.len(), "kind": format!("{:?}", n.kind)})
            })
        };
        let ref_driver = ref_role.get(&(r.region.as_str(), r.role.as_str())).copied();
        out.push(serde_json::json!({
            "driver": r.driver, "side": side, "region": r.region, "role": r.role,
            "matched": p.is_some(),
            "ref_role_driver": ref_driver,
            "same_role_net": ref_driver == Some(r.driver.as_str()),
            "pred": info(prd, &np, &r.driver),
            "ref": info(rfr, &nr, &r.driver),
            "pred_arrival": p.and_then(|p| late(p.pred.arrival)),
            "ref_arrival": p.and_then(|p| late(p.refr.arrival)),
            "pred_required": p.map(|p| p.pred.required),
            "ref_required": p.map(|p| p.refr.required),
            "pred_slack": p.map(|p| p.pred.slack),
            "ref_slack": p.map(|p| p.refr.slack),
        }));
    }
    out
}

/// A count of role nets called surely failing and how many of them are met in the reference.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Called {
    pub surely: u64,
    pub wrong: u64,
}

/// The error of a model at the role nets.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub(crate) struct RoleStat {
    pub n: usize,
    pub n_operand: usize,
    pub n_result: usize,
    /// The least predicted slack over the nets, in ps: how hard the first timer judges the set.
    pub pred_worst_slack_ps: Option<f64>,
    /// Quantiles of the absolute slack error, in ps, by grid name.
    pub slack_abs_ps: BTreeMap<String, f64>,
    /// Quantiles of the slack error per ps of predicted arrival.
    pub slack_rel: BTreeMap<String, f64>,
    /// Quantiles of the pessimism of the prediction (reference slack minus predicted slack), in
    /// ps; the tolerance of a quantile is this value, or 0 when it is negative.
    pub slack_pess_ps: BTreeMap<String, f64>,
    /// The same per ps of predicted arrival.
    pub slack_pess_rel: BTreeMap<String, f64>,
    /// Quantiles of the absolute arrival error, in ps.
    pub arrival_abs_ps: BTreeMap<String, f64>,
    /// Quantiles of the arrival error per ps of predicted arrival.
    pub arrival_rel: BTreeMap<String, f64>,
    /// The median of prediction minus reference, in ps.
    pub slack_bias_ps: Option<f64>,
    pub arrival_bias_ps: Option<f64>,
    /// Rank correlation of the absolute slack error with the reference arrival: positive when
    /// the error grows with the path.
    pub err_vs_arrival_spearman: Option<f64>,
    /// The nets called surely failing at the quantiles of this set, by `<form>.<quantile>`
    /// (form `abs` or `rel`).
    pub called: BTreeMap<String, Called>,
    /// The nets of this set whose pessimism is above the tolerance of the quantile (of this set
    /// or of the one it is scored under), by `<form>.<quantile>`: the nets that a call
    /// "surely failing" at that tolerance could get wrong.
    pub exceptions: BTreeMap<String, u64>,
}

fn grid(v: &[f64]) -> BTreeMap<String, f64> {
    GRID.iter()
        .filter_map(|(k, q)| Some(((*k).to_owned(), quantile(v, *q)?)))
        .collect()
}

/// The nets of `s` called surely failing under the tolerances of `of` (its quantiles), by
/// `<form>.<quantile>`.
pub(crate) fn called(s: &[Sample], of: &RoleStat) -> BTreeMap<String, Called> {
    let mut out = BTreeMap::new();
    for (name, _) in GRID {
        let mut abs = Called::default();
        let mut rel = Called::default();
        for x in s {
            if let Some(&e) = of.slack_pess_ps.get(name)
                && x.pred_slack < -e.max(0.0)
            {
                abs.surely += 1;
                abs.wrong += u64::from(x.ref_slack >= 0.0);
            }
            if let Some(&r) = of.slack_pess_rel.get(name)
                && x.pred_arrival > 0.0
                && x.pred_slack < -r.max(0.0) * x.pred_arrival
            {
                rel.surely += 1;
                rel.wrong += u64::from(x.ref_slack >= 0.0);
            }
        }
        out.insert(format!("abs.{name}"), abs);
        out.insert(format!("rel.{name}"), rel);
    }
    out
}

/// The statistics of a set of samples.
pub(crate) fn role_stat(s: &[Sample]) -> RoleStat {
    let col = |f: &dyn Fn(&Sample) -> Option<f64>| -> Vec<f64> { s.iter().filter_map(f).collect() };
    let slack_abs = col(&|x| Some(x.slack_err().abs()));
    let mut st = RoleStat {
        n: s.len(),
        n_operand: s.iter().filter(|x| x.side == RoleSide::Operand).count(),
        n_result: s.iter().filter(|x| x.side == RoleSide::Result).count(),
        pred_worst_slack_ps: s.iter().map(|x| x.pred_slack).min_by(f64::total_cmp),
        slack_abs_ps: grid(&slack_abs),
        slack_rel: grid(&col(&|x| x.per_arrival(x.slack_err()))),
        slack_pess_ps: grid(&col(&|x| Some(-x.slack_err()))),
        slack_pess_rel: grid(&col(&|x| {
            (x.pred_arrival > 0.0).then(|| -x.slack_err() / x.pred_arrival)
        })),
        arrival_abs_ps: grid(&col(&|x| Some(x.arrival_err().abs()))),
        arrival_rel: grid(&col(&|x| x.per_arrival(x.arrival_err()))),
        slack_bias_ps: median(&col(&|x| Some(x.slack_err()))),
        arrival_bias_ps: median(&col(&|x| Some(x.arrival_err()))),
        err_vs_arrival_spearman: spearman(&slack_abs, &col(&|x| Some(x.ref_arrival))),
        called: BTreeMap::new(),
        exceptions: BTreeMap::new(),
    };
    st.called = called(s, &st);
    st.exceptions = exceptions(s, &st);
    st
}

/// The statistics with the tolerances of `of` (another set of samples, for example all designs
/// together) applied to `s`.
pub(crate) fn role_stat_under(s: &[Sample], of: &RoleStat) -> RoleStat {
    let mut st = role_stat(s);
    st.called = called(s, of);
    st.exceptions = exceptions(s, of);
    st
}

/// The nets of `s` whose pessimism is above the tolerance of each quantile of `of`.
pub(crate) fn exceptions(s: &[Sample], of: &RoleStat) -> BTreeMap<String, u64> {
    let mut out = BTreeMap::new();
    for (name, _) in GRID {
        let abs = of.slack_pess_ps.get(name).map(|e| e.max(0.0));
        let rel = of.slack_pess_rel.get(name).map(|r| r.max(0.0));
        let n_abs = abs.map_or(0, |e| s.iter().filter(|x| x.pess() > e).count());
        let n_rel = rel.map_or(0, |r| {
            s.iter()
                .filter(|x| x.pred_arrival > 0.0 && x.pess() > r * x.pred_arrival)
                .count()
        });
        out.insert(format!("abs.{name}"), n_abs as u64);
        out.insert(format!("rel.{name}"), n_rel as u64);
    }
    out
}

/// Every number of a stat as a metric key suffix and its value, in key order.
pub(crate) fn keys(st: &RoleStat) -> Vec<(String, f64)> {
    let mut out: Vec<(String, f64)> = Vec::new();
    #[allow(clippy::cast_precision_loss, reason = "counts of role nets")]
    let c = |n: usize| n as f64;
    out.push(("n".to_owned(), c(st.n)));
    out.push(("n_operand".to_owned(), c(st.n_operand)));
    out.push(("n_result".to_owned(), c(st.n_result)));
    for (name, m) in [
        ("slack_abs_ps", &st.slack_abs_ps),
        ("slack_rel", &st.slack_rel),
        ("slack_pess_ps", &st.slack_pess_ps),
        ("slack_pess_rel", &st.slack_pess_rel),
        ("arrival_abs_ps", &st.arrival_abs_ps),
        ("arrival_rel", &st.arrival_rel),
    ] {
        for (q, v) in m {
            out.push((format!("{name}.{q}"), *v));
        }
    }
    for (name, v) in [
        ("pred_worst_slack_ps", st.pred_worst_slack_ps),
        ("slack_bias_ps", st.slack_bias_ps),
        ("arrival_bias_ps", st.arrival_bias_ps),
        ("err_vs_arrival_spearman", st.err_vs_arrival_spearman),
    ] {
        if let Some(v) = v.filter(|v| v.is_finite()) {
            out.push((name.to_owned(), v));
        }
    }
    for (k, v) in &st.exceptions {
        #[allow(clippy::cast_precision_loss, reason = "counts of role nets")]
        out.push((format!("exceptions.{k}"), *v as f64));
    }
    for (k, v) in &st.called {
        #[allow(clippy::cast_precision_loss, reason = "counts of role nets")]
        {
            out.push((format!("surely.{k}"), v.surely as f64));
            out.push((format!("wrong.{k}"), v.wrong as f64));
        }
    }
    out
}

/// The form and the quantile the data decide on.
///
/// The tolerance has to bound the pessimism of the first timer, because only a prediction that
/// is too slow can make "surely failing" wrong. The rules, with no threshold:
///
/// - The quantile is the least of the grid at which no net of any design has a pessimism above
///   the tolerance of the pooled set (`exceptions` is 0 in every design): below it a counted
///   share of nets would break the call by construction. For a finite set this is the greatest
///   pessimism seen, and the page says how far the quantiles below it are.
/// - The form is the one that carries over from one design to another: each design is held out
///   in turn, its nets are counted against the tolerance of the other designs together at the
///   chosen quantile, and the form with the fewer exceptions in the held-out designs wins; a tie
///   goes to the absolute form, the unit of the knob.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Decision {
    pub form: &'static str,
    pub quantile: Option<&'static str>,
    /// The exceptions of the held-out designs in total, by form.
    pub held_out_abs: u64,
    pub held_out_rel: u64,
}

/// Decides from the samples of each design and the statistics of the pooled set.
pub(crate) fn decide(per: &[Vec<Sample>], pooled: &RoleStat) -> Decision {
    let quantile_of = |form: &str| {
        GRID.iter().map(|(k, _)| *k).find(|k| {
            per.iter().all(|s| {
                exceptions(s, pooled)
                    .get(&format!("{form}.{k}"))
                    .is_some_and(|n| *n == 0)
            })
        })
    };
    let q = "max";
    let (mut held_out_abs, mut held_out_rel) = (0u64, 0u64);
    if per.len() > 1 {
        for (i, held) in per.iter().enumerate() {
            let rest: Vec<Sample> = per
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .flat_map(|(_, s)| s.iter().cloned())
                .collect();
            let e = exceptions(held, &role_stat(&rest));
            held_out_abs += e[&format!("abs.{q}")];
            held_out_rel += e[&format!("rel.{q}")];
        }
    }
    let form = if held_out_rel < held_out_abs {
        "rel"
    } else {
        "abs"
    };
    Decision {
        form,
        quantile: quantile_of(form),
        held_out_abs,
        held_out_rel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timing::predict_match::match_sides;
    use sc_cmd_timing::predict::{DriverKind, NetStruct, PinTimes, Reading};

    fn net(driver: &str) -> NetStruct {
        NetStruct {
            driver: driver.to_owned(),
            kind: DriverKind::Logic,
            cell: "sky130_fd_sc_hd__nand2_1".to_owned(),
            sinks: Vec::new(),
        }
    }

    fn reading(rows: &[(&str, f64, f64)], roles: &[(&str, RoleSide)]) -> Reading {
        Reading {
            nets: rows.iter().map(|(d, _, _)| net(d)).collect(),
            pins: rows
                .iter()
                .map(|&(_, a, s)| PinTimes {
                    arrival: [a, a - 5.0],
                    slack: s,
                    required: a + s,
                })
                .collect(),
            roles: roles
                .iter()
                .map(|(d, side)| RoleNet {
                    driver: (*d).to_owned(),
                    side: *side,
                    region: "r".to_owned(),
                    role: (*d).to_owned(),
                })
                .collect(),
            ..Reading::default()
        }
    }

    /// A fixture with a known error: three role nets and one net that is no role. The first
    /// timer is 30 ps early on `u1/Y`, 10 ps late on `u2/Y` and exact on `u3/Y`; `u4/Y` is off
    /// by 500 ps and no role, so it must not count.
    fn fixture() -> (Matching, Vec<RoleNet>) {
        let roles = [
            ("u1/Y", RoleSide::Result),
            ("u2/Y", RoleSide::Result),
            ("u3/Y", RoleSide::Operand),
        ];
        let prd = reading(
            &[
                ("u1/Y", 100.0, -40.0),
                ("u2/Y", 200.0, 50.0),
                ("u3/Y", 400.0, 0.0),
                ("u4/Y", 100.0, 0.0),
            ],
            &roles,
        );
        let rfr = reading(
            &[
                ("u1/Y", 130.0, -10.0),
                ("u2/Y", 190.0, 40.0),
                ("u3/Y", 400.0, 0.0),
                ("u4/Y", 600.0, -500.0),
            ],
            &[],
        );
        (match_sides(&prd, &rfr), prd.roles)
    }

    #[test]
    fn the_samples_are_the_role_nets_and_nothing_else() {
        let (m, roles) = fixture();
        let s = samples(&m, &roles);
        assert_eq!(s.len(), 3);
        assert_eq!(s.iter().filter(|x| x.side == RoleSide::Operand).count(), 1);
        let errs: Vec<f64> = s.iter().map(Sample::slack_err).collect();
        assert_eq!(errs, vec![-30.0, 10.0, 0.0]);
        let arr: Vec<f64> = s.iter().map(Sample::arrival_err).collect();
        assert_eq!(arr, vec![-30.0, 10.0, 0.0]);
    }

    #[test]
    fn the_quantiles_of_the_known_error_are_read_off_the_fixture() {
        let (m, roles) = fixture();
        let st = role_stat(&samples(&m, &roles));
        assert_eq!((st.n, st.n_operand, st.n_result), (3, 1, 2));
        assert_eq!(st.slack_abs_ps["max"], 30.0);
        // Pessimism is reference minus prediction: +30, -10, 0.
        assert_eq!(st.slack_pess_ps["max"], 30.0);
        assert_eq!(st.slack_pess_ps["p50"], 0.0);
        assert!((st.slack_pess_rel["max"] - 0.3).abs() < 1e-12);
        assert_eq!(st.slack_abs_ps["p50"], 10.0);
        assert_eq!(st.arrival_abs_ps["max"], 30.0);
        // 30 ps on a predicted arrival of 100 ps.
        assert!((st.slack_rel["max"] - 0.3).abs() < 1e-12);
        assert_eq!(st.slack_bias_ps, Some(0.0));
    }

    #[test]
    fn a_net_is_called_failing_only_beyond_the_tolerance_and_a_wrong_call_is_counted() {
        let (m, roles) = fixture();
        let s = samples(&m, &roles);
        let st = role_stat(&s);
        // Tolerance 30 ps: u1/Y (slack -40) is below -30, and it fails in the reference
        // (-10), so one call and none wrong.
        let c = st.called["abs.max"];
        assert_eq!((c.surely, c.wrong), (1, 0));
        // Tolerance 10 ps: u1/Y again, still right.
        let c = st.called["abs.p50"];
        assert_eq!((c.surely, c.wrong), (1, 0));
        // A tolerance of 5 ps against a reference that is met at the net: a wrong call.
        let tight = RoleStat {
            slack_pess_ps: BTreeMap::from([("p50".to_owned(), 5.0)]),
            ..RoleStat::default()
        };
        let mut s2 = s.clone();
        s2[0].ref_slack = 3.0;
        let c = called(&s2, &tight)["abs.p50"];
        assert_eq!((c.surely, c.wrong), (1, 1));
    }

    fn smp(pred_arrival: f64, pred_slack: f64, ref_slack: f64) -> Sample {
        Sample {
            side: RoleSide::Result,
            pred_arrival,
            ref_arrival: pred_arrival,
            pred_slack,
            ref_slack,
        }
    }

    #[test]
    fn the_exceptions_are_the_nets_more_pessimistic_than_the_tolerance() {
        // Pessimism 30, -10, 0, 10: the tolerance of p50 is 0 (or 5 under a looser set).
        let s = [
            smp(100.0, -40.0, -10.0),
            smp(100.0, 50.0, 40.0),
            smp(100.0, 0.0, 0.0),
            smp(100.0, 0.0, 10.0),
        ];
        let st = role_stat(&s);
        assert_eq!(st.exceptions["abs.max"], 0);
        assert_eq!(st.exceptions["abs.p50"], 2);
        let loose = RoleStat {
            slack_pess_ps: BTreeMap::from([("p50".to_owned(), 15.0)]),
            ..RoleStat::default()
        };
        assert_eq!(exceptions(&s, &loose)["abs.p50"], 1);
    }

    #[test]
    fn the_decision_takes_the_quantile_with_no_exception_and_the_form_that_holds_out() {
        // The error grows with the arrival: 10 ps on 100 ps and on 1000 ps in A; 10 ps on 100 ps
        // and 30 ps on 2000 ps in B. The absolute tolerance of A (10 ps) is broken by B (30 ps);
        // the relative one of A (0.1) is not (B has 0.1 and 0.015), and A is inside that of B.
        let a = vec![smp(100.0, 0.0, 10.0), smp(1000.0, 0.0, 10.0)];
        let b = vec![smp(100.0, 0.0, 10.0), smp(2000.0, 0.0, 30.0)];
        let per = [a.clone(), b.clone()];
        let all: Vec<Sample> = a.iter().chain(&b).cloned().collect();
        let d = decide(&per, &role_stat(&all));
        assert_eq!((d.held_out_abs, d.held_out_rel), (1, 0));
        assert_eq!(d.form, "rel");
        // Pessimism 10, 10, 10, 30: the p90 tolerance is already the greatest.
        assert_eq!(d.quantile, Some("p90"));
        // A tie goes to the absolute form.
        let same = [vec![smp(100.0, 0.0, 5.0)], vec![smp(100.0, 0.0, 5.0)]];
        let all: Vec<Sample> = same.iter().flatten().cloned().collect();
        assert_eq!(decide(&same, &role_stat(&all)).form, "abs");
    }

    #[test]
    fn every_key_of_a_stat_is_a_number_under_a_stable_name() {
        let (m, roles) = fixture();
        let ks = keys(&role_stat(&samples(&m, &roles)));
        let names: Vec<&str> = ks.iter().map(|(k, _)| k.as_str()).collect();
        for want in [
            "n",
            "slack_abs_ps.p95",
            "slack_rel.max",
            "arrival_abs_ps.p50",
            "surely.abs.p95",
            "wrong.rel.max",
        ] {
            assert!(names.contains(&want), "{want} in {names:?}");
        }
    }
}
