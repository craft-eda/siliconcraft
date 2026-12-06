//! The numbers of `bench buffered-model`: the model's reads against the real trees', binned.
//!
//! Everything here is a function of a [`Measurement`] (the reads of the unbuffered design, of
//! each variant of the model and of the real trees, joined per net and per sink by position:
//! the reference lists the sinks of each original net in one order for all of them), so the
//! tests build a measurement by hand, with a real side that has a known error.

#![allow(
    clippy::many_single_char_names,
    reason = "pairs, ranks and sinks are x, y, a, b, s, n"
)]

use std::collections::BTreeMap;

use sc_cmd_timing::reference::{Measurement, Read};
use serde::Serialize;

use crate::timing::stats::{median, quantile, spearman};

/// The bins by path length in optimal spacings: 0 to 1, 1 to 2, 2 to 4, 4 to 8, above 8.
pub const LENGTH_BINS: [&str; 5] = ["0-1", "1-2", "2-4", "4-8", ">8"];
/// The bins by fanout.
pub const FANOUT_BINS: [&str; 6] = ["1", "2-8", "9-32", "33-128", "129-1000", ">1000"];
/// The bins by driver slew over the steady slew of the best cell.
pub const SLEW_BINS: [&str; 5] = ["<0.5", "0.5-1", "1-2", ">2", "no slew"];
/// The bins by drive of the driving cell: a port or a pin with no load limit, then the quartiles
/// of the largest load the Liberty file allows on the output pin of the drivers read.
pub const DRIVE_BINS: [&str; 5] = ["port", "Q1 weakest", "Q2", "Q3", "Q4 strongest"];
/// The sample below which a bin is reported but not gated.
pub const MIN_COUNT: usize = 30;
/// A real hop below this many ps is taken as this much when an error is made relative.
pub const REL_FLOOR_PS: f64 = 1.0;

/// The bin of a length in spacings.
#[must_use]
pub fn length_bin(sp: f64) -> usize {
    match sp {
        x if x < 1.0 => 0,
        x if x < 2.0 => 1,
        x if x < 4.0 => 2,
        x if x < 8.0 => 3,
        _ => 4,
    }
}

/// The bin of a fanout.
#[must_use]
pub fn fanout_bin(n: usize) -> usize {
    match n {
        0 | 1 => 0,
        2..=8 => 1,
        9..=32 => 2,
        33..=128 => 3,
        129..=1000 => 4,
        _ => 5,
    }
}

/// The bin of a driver slew relative to the steady slew.
#[must_use]
pub fn slew_bin(rel: f64) -> usize {
    match rel {
        x if x.is_nan() => 4,
        x if x < 0.5 => 0,
        x if x < 1.0 => 1,
        x if x < 2.0 => 2,
        _ => 3,
    }
}

/// The quartile edges of the load limits of the drivers read (NaN limits left out), ascending.
#[must_use]
pub fn drive_edges(me: &Measurement) -> [f64; 3] {
    let mut v: Vec<f64> = me
        .nets
        .iter()
        .map(|n| n.drive_cap_ff)
        .filter(|x| x.is_finite())
        .collect();
    v.sort_by(f64::total_cmp);
    let at = |q: f64| quantile(&v, q).unwrap_or(f64::NAN);
    [at(0.25), at(0.5), at(0.75)]
}

/// The bin of a driver by the largest load its output pin may drive: 0 for a port or no limit,
/// then the quartile of `edges` it falls in (a limit equal to an edge goes to the lower bin).
#[must_use]
pub fn drive_bin(cap_ff: f64, edges: [f64; 3]) -> usize {
    if !cap_ff.is_finite() {
        return 0;
    }
    1 + edges.iter().filter(|e| cap_ff > **e).count()
}

/// One sink with its model and real answer.
#[derive(Clone, Copy, Debug)]
pub struct Obs {
    /// The net.
    pub net: usize,
    /// The length from the driver in spacings.
    pub len_sp: f64,
    /// The fanout of the net.
    pub fanout: usize,
    /// The driver slew over the steady slew.
    pub slew_rel: f64,
    /// The bin of the drive strength.
    pub drive: usize,
    /// The model's hop and the real hop on the worse edge of the real hop, in ps.
    pub model: f64,
    /// The real hop.
    pub real: f64,
    /// The model's slew and the real slew at the sink on the same edge.
    pub model_slew: f64,
    /// The real slew.
    pub real_slew: f64,
}

/// One row of a binned table.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct BinRow {
    /// The bin.
    pub bin: String,
    /// Sinks in the bin.
    pub count: usize,
    /// The median of model less real in ps.
    pub median_ps: Option<f64>,
    /// The median of (model less real) over the real value, floored at [`REL_FLOOR_PS`].
    pub median_rel: Option<f64>,
    /// The 90th percentile of the absolute relative error.
    pub p90_abs_rel: Option<f64>,
    /// The largest absolute relative error.
    pub max_abs_rel: Option<f64>,
    /// Spearman's rho of model against real.
    pub rho: Option<f64>,
}

fn rel(model: f64, real: f64) -> f64 {
    (model - real) / real.abs().max(REL_FLOOR_PS)
}

/// A row from pairs `(model, real)`.
#[must_use]
pub fn row(bin: &str, pairs: &[(f64, f64)]) -> BinRow {
    let m: Vec<f64> = pairs.iter().map(|p| p.0).collect();
    let r: Vec<f64> = pairs.iter().map(|p| p.1).collect();
    let d: Vec<f64> = pairs.iter().map(|p| p.0 - p.1).collect();
    let q: Vec<f64> = pairs.iter().map(|p| rel(p.0, p.1)).collect();
    let a: Vec<f64> = q.iter().map(|x| x.abs()).collect();
    BinRow {
        bin: bin.to_owned(),
        count: pairs.len(),
        median_ps: median(&d),
        median_rel: median(&q),
        p90_abs_rel: quantile(&a, 0.9),
        max_abs_rel: quantile(&a, 1.0),
        rho: if pairs.len() >= 3 {
            spearman(&m, &r)
        } else {
            None
        },
    }
}

/// The table of `obs` binned by `bin` into `labels`, on the delay or the slew.
#[must_use]
pub fn table(obs: &[Obs], labels: &[&str], bin: impl Fn(&Obs) -> usize, slew: bool) -> Vec<BinRow> {
    let mut by: Vec<Vec<(f64, f64)>> = vec![Vec::new(); labels.len()];
    for o in obs {
        let p = if slew {
            (o.model_slew, o.real_slew)
        } else {
            (o.model, o.real)
        };
        if p.0.is_finite() && p.1.is_finite() {
            by[bin(o)].push(p);
        }
    }
    labels.iter().zip(&by).map(|(l, p)| row(l, p)).collect()
}

/// The edge on which the real hop is the larger, with NaN last.
fn worse_edge(r: [f64; 2]) -> Option<usize> {
    match (r[0].is_finite(), r[1].is_finite()) {
        (true, true) => Some(usize::from(r[1] > r[0])),
        (true, false) => Some(0),
        (false, true) => Some(1),
        _ => None,
    }
}

/// The sinks of the nets `pick` takes, as observations of the model read `model` against the
/// real read `real`. The driver slew is the one the model hop was computed at (`model`).
#[must_use]
pub fn observations(
    me: &Measurement,
    model: &Read,
    real: &Read,
    pick: impl Fn(usize) -> bool,
) -> Vec<Obs> {
    let edges = drive_edges(me);
    let Some((spacing_um, steady_ps)) = me.spacing else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut s = 0;
    for (i, net) in me.nets.iter().enumerate() {
        let n = net.sinks.len();
        if pick(i) {
            let slew_rel =
                model.nets[i].driver_slew[0].max(model.nets[i].driver_slew[1]) / steady_ps;
            for k in 0..n {
                let (m, r) = (model.sinks[s + k], real.sinks[s + k]);
                let Some(e) = worse_edge(r.delay) else {
                    continue;
                };
                if !m.delay[e].is_finite() {
                    continue;
                }
                #[allow(clippy::cast_precision_loss, reason = "a distance")]
                let len_sp = net.dist_dbu[k] as f64 / me.dbu_per_um / spacing_um;
                out.push(Obs {
                    net: i,
                    len_sp,
                    fanout: n,
                    slew_rel,
                    drive: drive_bin(net.drive_cap_ff, edges),
                    model: m.delay[e],
                    real: r.delay[e],
                    model_slew: m.slew[e],
                    real_slew: r.slew[e],
                });
            }
        }
        s += n;
    }
    out
}

/// Overlap of the `frac` most critical nets (lowest slack) of two reads, `None` for none.
#[must_use]
pub fn top_overlap(a: &[f64], b: &[f64], frac: f64) -> Option<f64> {
    let n = a.len().min(b.len());
    if n == 0 {
        return None;
    }
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a count of nets"
    )]
    let k = ((frac * n as f64).ceil() as usize).clamp(1, n);
    let top = |v: &[f64]| {
        let mut ix: Vec<usize> = (0..n).collect();
        ix.sort_by(|&x, &y| v[x].total_cmp(&v[y]).then(x.cmp(&y)));
        ix.truncate(k);
        ix
    };
    let mut in_b = vec![false; n];
    for i in top(b) {
        in_b[i] = true;
    }
    let hit = top(a).into_iter().filter(|&i| in_b[i]).count();
    #[allow(clippy::cast_precision_loss, reason = "counts")]
    Some(hit as f64 / k as f64)
}

/// The criticality ranking of two reads over the nets both time.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Criticality {
    /// Nets with a finite slack on both sides.
    pub nets: usize,
    /// Spearman's rho of the worst slack per net.
    pub rho: Option<f64>,
    /// The share of the 1 % most critical nets both sides find.
    pub top1: Option<f64>,
    /// The same for 5 %.
    pub top5: Option<f64>,
}

/// The ranking of `a` against `b`.
#[must_use]
pub fn criticality(a: &Read, b: &Read) -> Criticality {
    let (mut x, mut y) = (Vec::new(), Vec::new());
    for (p, q) in a.nets.iter().zip(&b.nets) {
        if p.slack.is_finite() && q.slack.is_finite() {
            x.push(p.slack);
            y.push(q.slack);
        }
    }
    Criticality {
        nets: x.len(),
        rho: if x.len() >= 3 { spearman(&x, &y) } else { None },
        top1: top_overlap(&x, &y, 0.01),
        top5: top_overlap(&x, &y, 0.05),
    }
}

/// WNS, TNS and violating endpoints of a read.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Slacks {
    /// The worst slack.
    pub wns: Option<f64>,
    /// The sum of the negative slacks.
    pub tns: f64,
    /// Endpoints with a negative slack.
    pub violating: usize,
    /// Timed endpoints.
    pub endpoints: usize,
}

/// The summary of the endpoints of a read.
#[must_use]
pub fn slacks(r: &Read) -> Slacks {
    let v: Vec<f64> = r.endpoints.iter().map(|e| e.1).collect();
    Slacks {
        wns: v.iter().copied().min_by(f64::total_cmp),
        tns: v.iter().filter(|x| **x < 0.0).sum(),
        violating: v.iter().filter(|x| **x < 0.0).count(),
        endpoints: v.len(),
    }
}

/// The endpoint slacks of two reads joined by endpoint name: rho and the median absolute error.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EndpointJoin {
    /// Endpoints both time.
    pub joined: usize,
    /// Endpoints only one side times.
    pub unmatched: usize,
    /// Spearman's rho.
    pub rho: Option<f64>,
    /// The median of |a - b| in ps.
    pub median_abs_ps: Option<f64>,
}

/// Joins the endpoints of `a` and `b` by name.
#[must_use]
pub fn join_endpoints(a: &Read, b: &Read) -> EndpointJoin {
    let bm: BTreeMap<&str, f64> = b.endpoints.iter().map(|(n, s)| (n.as_str(), *s)).collect();
    let (mut x, mut y) = (Vec::new(), Vec::new());
    for (n, s) in &a.endpoints {
        if let Some(t) = bm.get(n.as_str()) {
            x.push(*s);
            y.push(*t);
        }
    }
    let d: Vec<f64> = x.iter().zip(&y).map(|(p, q)| (p - q).abs()).collect();
    EndpointJoin {
        joined: x.len(),
        unmatched: a.endpoints.len() + b.endpoints.len() - 2 * x.len(),
        rho: if x.len() >= 3 { spearman(&x, &y) } else { None },
        median_abs_ps: median(&d),
    }
}

/// How well the model's selection matches the nets that got a tree.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Selection {
    /// Nets the model takes.
    pub model: usize,
    /// Nets the stage `buffer` built a tree for.
    pub tree: usize,
    /// Both.
    pub both: usize,
    /// `both / model`.
    pub precision: Option<f64>,
    /// `both / tree`.
    pub recall: Option<f64>,
}

/// The selection table of a model read against a real one.
#[must_use]
pub fn selection(model: &Read, real: &Read) -> Selection {
    let m = model.nets.iter().filter(|n| n.flag).count();
    let t = real.nets.iter().filter(|n| n.flag).count();
    let b = model
        .nets
        .iter()
        .zip(&real.nets)
        .filter(|(p, q)| p.flag && q.flag)
        .count();
    #[allow(clippy::cast_precision_loss, reason = "counts")]
    let ratio = |a: usize, d: usize| (d > 0).then(|| a as f64 / d as f64);
    Selection {
        model: m,
        tree: t,
        both: b,
        precision: ratio(b, m),
        recall: ratio(b, t),
    }
}

/// The jump at the selection switch: for nets the model takes with no buffer (the `k = 0` path,
/// where both sides time the same driver stage), the worst-sink hop with the
/// model against the timer's own unbuffered hop, binned by the net's longest path.
#[must_use]
pub fn jump(me: &Measurement, model: &Read) -> Vec<BinRow> {
    let Some((spacing_um, _)) = me.spacing else {
        return Vec::new();
    };
    let mut by: Vec<Vec<(f64, f64)>> = vec![Vec::new(); LENGTH_BINS.len()];
    let mut s = 0;
    for (i, net) in me.nets.iter().enumerate() {
        let n = net.sinks.len();
        if model.nets[i].flag && model.nets[i].buffers == 0 {
            let worst = |r: &Read| {
                (s..s + n)
                    .flat_map(|k| r.sinks[k].delay)
                    .filter(|x| x.is_finite())
                    .fold(f64::NAN, f64::max)
            };
            let (a, b) = (worst(model), worst(&me.unbuffered));
            let len = net.dist_dbu.iter().copied().max().unwrap_or(0);
            #[allow(clippy::cast_precision_loss, reason = "a distance")]
            let sp = len as f64 / me.dbu_per_um / spacing_um;
            if a.is_finite() && b.is_finite() {
                by[length_bin(sp)].push((a, b));
            }
        }
        s += n;
    }
    LENGTH_BINS
        .iter()
        .zip(&by)
        .map(|(l, p)| row(l, p))
        .collect()
}

/// Buffers and area of the model against the real trees over the nets both take.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Buffers {
    /// Nets in both.
    pub nets: usize,
    /// Buffers of the model.
    pub model: u64,
    /// Buffers of the real trees.
    pub real: u64,
    /// Area of the model in um^2.
    pub model_area_um2: f64,
    /// Area of the real trees.
    pub real_area_um2: f64,
    /// The median over nets of model buffers over real buffers.
    pub median_ratio: Option<f64>,
}

/// The buffer table over the nets `pick` takes.
#[must_use]
pub fn buffers(model: &Read, real: &Read, pick: impl Fn(usize) -> bool) -> Buffers {
    let mut b = Buffers {
        nets: 0,
        model: 0,
        real: 0,
        model_area_um2: 0.0,
        real_area_um2: 0.0,
        median_ratio: None,
    };
    let mut ratios = Vec::new();
    for (i, (m, r)) in model.nets.iter().zip(&real.nets).enumerate() {
        if !pick(i) {
            continue;
        }
        b.nets += 1;
        b.model += u64::from(m.buffers);
        b.real += u64::from(r.buffers);
        b.model_area_um2 += m.area_um2;
        b.real_area_um2 += r.area_um2;
        if r.buffers > 0 {
            ratios.push(f64::from(m.buffers) / f64::from(r.buffers));
        }
    }
    b.median_ratio = median(&ratios);
    b
}

/// The ranks of a net's sinks by real hop, descending: `[worst, second, third]` observations.
#[must_use]
pub fn by_rank(obs: &[Obs]) -> Vec<BinRow> {
    let mut by_net: BTreeMap<usize, Vec<&Obs>> = BTreeMap::new();
    for o in obs {
        by_net.entry(o.net).or_default().push(o);
    }
    let mut ranks: [Vec<(f64, f64)>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for v in by_net.values_mut() {
        v.sort_by(|a, b| b.real.total_cmp(&a.real));
        for (r, o) in v.iter().take(3).enumerate() {
            ranks[r].push((o.model, o.real));
        }
    }
    ["worst", "second", "third"]
        .iter()
        .zip(&ranks)
        .map(|(l, p)| row(l, p))
        .collect()
}

/// The long two-pin nets (fanout 1, above 4 spacings): how often the model overestimates.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct LongTwoPin {
    /// Sinks.
    pub count: usize,
    /// The share with a model hop above the real one.
    pub over_share: Option<f64>,
    /// The error of the hop.
    pub error: BinRow,
}

/// The long two-pin table.
#[must_use]
pub fn long_two_pin(obs: &[Obs]) -> LongTwoPin {
    let p: Vec<(f64, f64)> = obs
        .iter()
        .filter(|o| o.fanout == 1 && o.len_sp > 4.0)
        .map(|o| (o.model, o.real))
        .collect();
    #[allow(clippy::cast_precision_loss, reason = "counts")]
    let over_share =
        (!p.is_empty()).then(|| p.iter().filter(|x| x.0 > x.1).count() as f64 / p.len() as f64);
    LongTwoPin {
        count: p.len(),
        over_share,
        error: row("two-pin >4", &p),
    }
}

/// The report of one variant.
#[derive(Clone, Debug, Serialize)]
pub struct VariantReport {
    /// The name.
    pub name: String,
    /// Sinks of the nets both the model and the stage `buffer` take.
    pub matched_sinks: usize,
    /// Delay error by path length.
    pub delay_by_length: Vec<BinRow>,
    /// Delay error by fanout.
    pub delay_by_fanout: Vec<BinRow>,
    /// Delay error by driver slew over the steady slew.
    pub delay_by_driver_slew: Vec<BinRow>,
    /// Delay error by drive strength.
    pub delay_by_drive: Vec<BinRow>,
    /// Slew error by path length.
    pub slew_by_length: Vec<BinRow>,
    /// Slew error by fanout.
    pub slew_by_fanout: Vec<BinRow>,
    /// Worst, second- and third-worst sink per net.
    pub by_rank: Vec<BinRow>,
    /// The long two-pin nets.
    pub long_two_pin: LongTwoPin,
    /// Buffers and area.
    pub buffers: Buffers,
    /// Selection against the nets with a tree.
    pub selection: Selection,
    /// The jump at the switch.
    pub jump: Vec<BinRow>,
    /// The ranking of the nets by slack, the model on the unbuffered design against the real.
    pub criticality: Criticality,
    /// The ranking of the unbuffered timer without the model against the real (the baseline).
    pub criticality_without_model: Criticality,
    /// The endpoints, model against real.
    pub endpoints: EndpointJoin,
    /// WNS, TNS and violators with the model on the unbuffered design.
    pub model_slacks: Slacks,
    /// The same on the real buffered design.
    pub real_slacks: Slacks,
    /// The same on the unbuffered design without the model.
    pub unbuffered_slacks: Slacks,
    /// The hop error on nets the model takes and the stage `buffer` built no tree for.
    pub selected_without_tree: BinRow,
    /// The hop error of the unselected model on nets that got a tree: what the selection rule
    /// leaves out.
    pub tree_not_selected: BinRow,
    /// The hop error on nets whose driver the repair resized (empty for the trees alone); they
    /// are left out of the tables above.
    pub resized_nets: BinRow,
    /// Seconds of the model timer (build, update, read).
    pub secs: f64,
}

/// The hop pairs `(model, real)` of the sinks of the nets `pick` takes.
fn hop_pairs(
    me: &Measurement,
    model: &Read,
    real: &Read,
    pick: impl Fn(usize) -> bool,
) -> Vec<(f64, f64)> {
    observations(me, model, real, pick)
        .iter()
        .map(|o| (o.model, o.real))
        .collect()
}

/// The report of the variant read `model` against the real `real`.
#[must_use]
pub fn variant_report(me: &Measurement, name: &str, model: &Read, real: &Read) -> VariantReport {
    let matched = |i: usize| model.nets[i].flag && real.nets[i].flag && !real.nets[i].resized;
    let obs = observations(me, model, real, matched);
    VariantReport {
        name: name.to_owned(),
        selected_without_tree: row(
            "selected, no tree",
            &hop_pairs(me, model, real, |i| {
                model.nets[i].flag && !real.nets[i].flag
            }),
        ),
        tree_not_selected: row(
            "tree, not selected",
            &hop_pairs(me, model, real, |i| {
                !model.nets[i].flag && real.nets[i].flag
            }),
        ),
        resized_nets: row(
            "resized driver",
            &hop_pairs(me, model, real, |i| real.nets[i].resized),
        ),
        real_slacks: slacks(real),
        unbuffered_slacks: slacks(&me.unbuffered),
        matched_sinks: obs.len(),
        delay_by_length: table(&obs, &LENGTH_BINS, |o| length_bin(o.len_sp), false),
        delay_by_fanout: table(&obs, &FANOUT_BINS, |o| fanout_bin(o.fanout), false),
        delay_by_driver_slew: table(&obs, &SLEW_BINS, |o| slew_bin(o.slew_rel), false),
        delay_by_drive: table(&obs, &DRIVE_BINS, |o| o.drive, false),
        slew_by_length: table(&obs, &LENGTH_BINS, |o| length_bin(o.len_sp), true),
        slew_by_fanout: table(&obs, &FANOUT_BINS, |o| fanout_bin(o.fanout), true),
        by_rank: by_rank(&obs),
        long_two_pin: long_two_pin(&obs),
        buffers: buffers(model, real, matched),
        selection: selection(model, real),
        jump: jump(me, model),
        criticality: criticality(model, real),
        criticality_without_model: criticality(&me.unbuffered, real),
        endpoints: join_endpoints(model, real),
        model_slacks: slacks(model),
        secs: model.secs,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use sc_cmd_timing::reference::{NetInfo, NetRead, SinkRead};

    use super::*;

    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_wrap,
        reason = "small test counts"
    )]
    fn net(driver: &str, cell: &str, n: usize, step_dbu: i64) -> NetInfo {
        NetInfo {
            driver: driver.to_owned(),
            driver_cell: cell.to_owned(),
            drive_cap_ff: if cell.is_empty() {
                f64::NAN
            } else {
                100.0 * (n as f64)
            },
            sinks: (0..n).map(|k| format!("{driver}.s{k}")).collect(),
            dist_dbu: (0..n).map(|k| step_dbu * (k as i64 + 1)).collect(),
        }
    }

    fn sink(delay: f64, slew: f64) -> SinkRead {
        SinkRead {
            delay: [delay, delay - 1.0],
            slew: [slew, slew],
        }
    }

    fn netread(slack: f64, buffers: u32, flag: bool) -> NetRead {
        NetRead {
            driver_slew: [20.0, 20.0],
            slack,
            buffers,
            area_um2: f64::from(buffers) * 4.0,
            flag,
            resized: false,
        }
    }

    /// Three nets: a 1-sink net at 0.5 spacings, a 2-sink net at 1.5 and 3 spacings, a 1-sink
    /// net at 6 spacings. 1000 dbu per um and a spacing of 100 um.
    pub(crate) fn measurement(real_delta: f64) -> (Measurement, Read, Read) {
        let nets = vec![
            net("a", "x_1", 1, 50_000),
            net("b", "x_2", 2, 150_000),
            net("c", "x_4", 1, 600_000),
        ];
        let model_sinks = vec![
            sink(10.0, 30.0),
            sink(20.0, 40.0),
            sink(30.0, 50.0),
            sink(40.0, 60.0),
        ];
        let real_sinks: Vec<SinkRead> = model_sinks
            .iter()
            .map(|s| SinkRead {
                delay: [s.delay[0] + real_delta, s.delay[1] + real_delta],
                slew: s.slew,
            })
            .collect();
        let model = Read {
            nets: vec![
                netread(5.0, 1, true),
                netread(1.0, 2, true),
                netread(-3.0, 3, true),
            ],
            sinks: model_sinks,
            endpoints: vec![("e1".into(), 1.0), ("e2".into(), -2.0), ("e3".into(), 4.0)],
            secs: 0.0,
        };
        let real = Read {
            nets: vec![
                netread(5.0, 1, true),
                netread(1.0, 4, true),
                netread(-3.0, 3, false),
            ],
            sinks: real_sinks,
            endpoints: vec![("e3".into(), 4.0), ("e1".into(), 1.5), ("e9".into(), 0.0)],
            secs: 0.0,
        };
        let me = Measurement {
            nets,
            spacing: Some((100.0, 20.0)),
            dbu_per_um: 1000.0,
            unbuffered: model.clone(),
            models: Vec::new(),
            trees: real.clone(),
            repaired: None,
            tree_buffers: 0,
            tree_notes: std::collections::BTreeMap::new(),
            repaired_notes: std::collections::BTreeMap::new(),
            place_secs: 0.0,
            tree_secs: 0.0,
        };
        (me, model, real)
    }

    #[test]
    fn the_bins_split_at_their_edges() {
        assert_eq!(
            [0.99, 1.0, 1.99, 2.0, 3.99, 4.0, 7.99, 8.0].map(length_bin),
            [0, 1, 1, 2, 2, 3, 3, 4]
        );
        assert_eq!(
            [1, 2, 8, 9, 32, 33, 128, 129, 1000, 1001].map(fanout_bin),
            [0, 1, 1, 2, 2, 3, 3, 4, 4, 5]
        );
        assert_eq!(
            [0.49, 0.5, 1.0, 1.99, 2.0, f64::NAN].map(slew_bin),
            [0, 1, 2, 2, 3, 4]
        );
        // Quartile edges 10, 20, 30: a limit on an edge goes to the lower bin.
        let e = [10.0, 20.0, 30.0];
        assert_eq!(
            [f64::NAN, 5.0, 10.0, 10.5, 20.5, 31.0].map(|c| drive_bin(c, e)),
            [0, 1, 1, 2, 3, 4]
        );
    }

    #[test]
    fn a_real_side_five_ps_slower_gives_a_median_error_of_minus_five() {
        let (me, model, real) = measurement(5.0);
        let r = variant_report(&me, "t", &model, &real);
        // Nets a and b are in both; c has no real tree.
        assert_eq!(r.matched_sinks, 3);
        let by_len = &r.delay_by_length;
        // a at 0.5 spacings, b at 1.5 and 3.
        assert_eq!(
            by_len.iter().map(|b| b.count).collect::<Vec<_>>(),
            [1, 1, 1, 0, 0]
        );
        for b in by_len.iter().take(3) {
            assert_eq!(b.median_ps, Some(-5.0), "{b:?}");
        }
        // 10 against 15 ps: -5 over 15.
        assert!((by_len[0].median_rel.unwrap() + 5.0 / 15.0).abs() < 1e-12);
        // A constant offset keeps the order: rho 1 over the three sinks.
        assert_eq!(r.delay_by_fanout[0].count, 1);
        assert_eq!(r.delay_by_fanout[1].count, 2);
        assert_eq!(r.slew_by_length[0].median_ps, Some(0.0));
        assert_eq!(r.by_rank[0].count, 2);
        assert_eq!(r.by_rank[1].count, 1);
        assert_eq!(r.by_rank[2].count, 0);
    }

    #[test]
    fn rho_is_one_for_a_constant_offset_and_minus_one_for_a_reversed_order() {
        let up: Vec<(f64, f64)> = (0..10)
            .map(|i| (f64::from(i), f64::from(i) + 5.0))
            .collect();
        assert_eq!(row("b", &up).rho, Some(1.0));
        let down: Vec<(f64, f64)> = (0..10).map(|i| (f64::from(i), -f64::from(i))).collect();
        assert_eq!(row("b", &down).rho, Some(-1.0));
    }

    #[test]
    fn selection_and_buffers_count_by_hand() {
        let (me, model, real) = measurement(0.0);
        let s = selection(&model, &real);
        assert_eq!((s.model, s.tree, s.both), (3, 2, 2));
        assert!((s.precision.unwrap() - 2.0 / 3.0).abs() < 1e-12);
        assert_eq!(s.recall, Some(1.0));
        let b = buffers(&model, &real, |i| model.nets[i].flag && real.nets[i].flag);
        assert_eq!((b.nets, b.model, b.real), (2, 3, 5));
        assert_eq!(b.model_area_um2, 12.0);
        // Ratios 1 and 0.5.
        assert_eq!(b.median_ratio, Some(0.75));
        let _ = me;
    }

    #[test]
    fn the_top_overlap_counts_the_shared_most_critical_nets() {
        let a = [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0];
        let b = [2.0, 1.0, 9.0, 8.0, 7.0, 6.0, 5.0, 4.0, 3.0, 10.0];
        // Top 20 percent: a has nets 0 and 1, b has nets 1 and 0.
        assert_eq!(top_overlap(&a, &b, 0.2), Some(1.0));
        // Top 10 percent: net 0 against net 1.
        assert_eq!(top_overlap(&a, &b, 0.1), Some(0.0));
    }

    #[test]
    fn endpoints_join_by_name_and_count_the_rest() {
        let (_, model, real) = measurement(0.0);
        let j = join_endpoints(&model, &real);
        assert_eq!(j.joined, 2);
        assert_eq!(j.unmatched, 2);
        // e1 differs by 0.5, e3 by 0.
        assert_eq!(j.median_abs_ps, Some(0.25));
        let s = slacks(&model);
        assert_eq!(
            (s.wns, s.tns, s.violating, s.endpoints),
            (Some(-2.0), -2.0, 1, 3)
        );
    }

    #[test]
    fn the_jump_compares_the_model_with_the_unbuffered_hop() {
        let (mut me, mut model, _) = measurement(0.0);
        // The nets with no buffer in the model are the k = 0 path: nets b and c have buffers.
        model.nets[0].buffers = 0;
        model.nets[1].buffers = 0;
        // The unbuffered timer says every hop is 2 ps shorter.
        for s in &mut me.unbuffered.sinks {
            s.delay = [s.delay[0] - 2.0, s.delay[1] - 2.0];
        }
        let j = jump(&me, &model);
        // Net a (0.5 spacings) and net b (3 spacings); net c has 3 buffers and is left out.
        assert_eq!(
            j.iter().map(|b| b.count).collect::<Vec<_>>(),
            [1, 0, 1, 0, 0]
        );
        assert_eq!(j[0].median_ps, Some(2.0));
    }

    #[test]
    fn resized_nets_and_the_nets_the_rule_misses_are_reported_apart() {
        let (me, model, mut real) = measurement(5.0);
        real.nets[0].resized = true;
        let r = variant_report(&me, "t", &model, &real);
        // Net a is left out of the bins and has its own row; net b stays.
        assert_eq!(r.matched_sinks, 2);
        assert_eq!(r.resized_nets.count, 1);
        assert_eq!(r.resized_nets.median_ps, Some(-5.0));
        // Net c: the model takes it, there is no tree.
        assert_eq!(r.selected_without_tree.count, 1);
        assert_eq!(r.tree_not_selected.count, 0);
        // The real side has its own slacks.
        assert_eq!(r.real_slacks.endpoints, 3);
    }

    #[test]
    fn a_nan_slew_is_left_out_of_the_slew_table_and_the_driver_slew_is_the_models() {
        let (mut me, mut model, real) = measurement(0.0);
        model.sinks[0].slew = [f64::NAN; 2];
        // The unbuffered slew is 1000 ps, far above the steady slew; the model's 20 ps is not.
        me.unbuffered.nets[0].driver_slew = [1000.0; 2];
        let obs = observations(&me, &model, &real, |i| i == 0);
        assert_eq!(obs.len(), 1);
        assert!(obs[0].slew_rel < 2.0, "the unbuffered driver slew was used");
        let t = table(&obs, &LENGTH_BINS, |o| length_bin(o.len_sp), true);
        assert_eq!(t.iter().map(|b| b.count).sum::<usize>(), 0);
    }

    #[test]
    fn a_long_two_pin_net_the_model_overestimates_is_counted() {
        let (me, model, mut real) = measurement(-3.0);
        real.nets[2].flag = true;
        let obs = observations(&me, &model, &real, |_| true);
        let l = long_two_pin(&obs);
        // Only net c has one sink and 6 spacings; the model is 3 ps above.
        assert_eq!(l.count, 1);
        assert_eq!(l.over_share, Some(1.0));
    }
}
