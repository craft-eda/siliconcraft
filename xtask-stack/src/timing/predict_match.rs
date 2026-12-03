//! `bench timing-correlate --predict`: matching the pins of the synthesis netlist (the
//! prediction) with those of the final netlist (the reference) and the measures that score a
//! prediction. Pure functions of two [`Reading`]s; the timers are read in `sc-cmd-timing`
//! (`sc_cmd_timing::predict`) and the orchestration is in `predict.rs`.
//!
//! Matching (plan `synth-wire-timing`, 1.2):
//!
//! - A driver pin is matched by its flat name: sizing keeps the instance.
//! - A sink is keyed by (sink instance, logic driver, occurrence), not by pin name. The logic
//!   driver of a net is found through the buffers, and the pairs of inverters, that the net's
//!   driver chain holds, on both sides, so a sink behind a buffer that one flow inserted or
//!   deleted still meets its logic driver. The occurrence numbers the pins of one instance that
//!   read one logic driver, in pin-name order. A matched pair whose pin names differ is a swapped
//!   pin (`opt.repair_timing.swap_pins`), counted as a class.
//! - What either side has alone is counted with its first names, never dropped silently.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use sc_cmd_timing::predict::{DriverKind, Reading};

use super::stats::{median, quantile, spearman};

/// The instance of a flat pin name; a port is its own instance.
fn instance(pin: &str) -> &str {
    pin.rsplit_once('/').map_or(pin, |(i, _)| i)
}

/// The structure of one side.
struct Graph<'a> {
    r: &'a Reading,
    /// Sink pin name to the index of the net that reaches it.
    net_of_sink: HashMap<&'a str, usize>,
    /// Instance to the sink pins of that instance, in net order.
    inputs: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Graph<'a> {
    fn new(r: &'a Reading) -> Self {
        let mut net_of_sink = HashMap::new();
        let mut inputs: HashMap<&str, Vec<&str>> = HashMap::new();
        for (i, n) in r.nets.iter().enumerate() {
            for s in &n.sinks {
                net_of_sink.insert(s.as_str(), i);
                inputs.entry(instance(s)).or_default().push(s.as_str());
            }
        }
        Graph {
            r,
            net_of_sink,
            inputs,
        }
    }

    /// The net that feeds the one input of a repeater driving net `n`, if it has exactly one.
    fn feed(&self, n: usize) -> Option<usize> {
        let ins = self.inputs.get(instance(&self.r.nets[n].driver))?;
        match ins.as_slice() {
            [one] => self.net_of_sink.get(one).copied(),
            _ => None,
        }
    }

    /// The net of the logic driver of net `n`: the chain of buffers and pairs of inverters
    /// is walked up to the first net that has none.
    fn logic_net(&self, mut n: usize) -> usize {
        for _ in 0..self.r.nets.len() {
            let Some(up) = (match self.r.nets[n].kind {
                DriverKind::Buffer => self.feed(n),
                DriverKind::Inverter => self
                    .feed(n)
                    .filter(|&m| self.r.nets[m].kind == DriverKind::Inverter)
                    .and_then(|m| self.feed(m)),
                _ => None,
            }) else {
                return n;
            };
            n = up;
        }
        n
    }

    /// The logic depth of the driver of each net: 0 for a flop or a port, else one more than the
    /// deepest driver among the inputs of its instance.
    fn depths(&self) -> Vec<u32> {
        let mut d: Vec<Option<u32>> = vec![None; self.r.nets.len()];
        for n in 0..self.r.nets.len() {
            self.depth(n, &mut d, 0);
        }
        d.into_iter().map(|x| x.unwrap_or(0)).collect()
    }

    fn depth(&self, n: usize, d: &mut Vec<Option<u32>>, guard: usize) -> u32 {
        if let Some(x) = d[n] {
            return x;
        }
        if guard > self.r.nets.len() {
            return 0;
        }
        let net = &self.r.nets[n];
        // A loop reads 0 at its second visit.
        d[n] = Some(0);
        let x = if matches!(net.kind, DriverKind::Sequential | DriverKind::Other) {
            0
        } else {
            let ins = self
                .inputs
                .get(instance(&net.driver))
                .cloned()
                .unwrap_or_default();
            1 + ins
                .iter()
                .filter_map(|p| self.net_of_sink.get(p).copied())
                .filter(|&m| m != n)
                .map(|m| self.depth(m, d, guard + 1))
                .max()
                .unwrap_or(0)
        };
        d[n] = Some(x);
        x
    }
}

/// A pin of one side with its times.
#[derive(Clone, Debug)]
pub struct Pin {
    /// The flat name.
    pub name: String,
    /// The late arrival per edge.
    pub arrival: [f64; 2],
    /// The late slack.
    pub slack: f64,
    /// The earliest late required time, infinity when unconstrained.
    pub required: f64,
}

/// A matched pin: the prediction and the reference side by side, and the classes.
#[derive(Clone, Debug)]
pub struct Pair {
    /// The prediction's pin.
    pub pred: Pin,
    /// The reference's pin (another name when the pin was swapped).
    pub refr: Pin,
    /// A driver output pin, else a sink.
    pub driver: bool,
    /// The logic depth of the net in the prediction netlist.
    pub depth: u32,
    /// The sinks of the net in the prediction netlist.
    pub fanout: usize,
    /// The library cell of the driver in the prediction netlist, empty for a port.
    pub cell: String,
    /// The two names differ.
    pub swapped: bool,
}

/// A list of names with its count: the first names are kept.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Class {
    /// How many.
    pub count: usize,
    /// The first names, in name order.
    pub first: Vec<String>,
}

impl Class {
    fn of(mut names: Vec<String>) -> Class {
        names.sort();
        Class {
            count: names.len(),
            first: names.into_iter().take(5).collect(),
        }
    }
}

/// The result of matching two sides.
#[derive(Clone, Debug, Default)]
pub struct Matching {
    /// The matched pins: drivers by name, then sinks by key, in name order.
    pub pairs: Vec<Pair>,
    /// The endpoints of both sides by name: (name, prediction slack, reference slack).
    pub endpoints: Vec<(String, f64, f64)>,
    /// Sinks only the prediction has.
    pub only_pred_sinks: Class,
    /// Sinks only the reference has.
    pub only_ref_sinks: Class,
    /// Driver pins only the prediction has.
    pub only_pred_drivers: Class,
    /// Driver pins only the reference has.
    pub only_ref_drivers: Class,
    /// Endpoints only one side has.
    pub only_endpoints: Class,
    /// Matched sinks whose pin names differ.
    pub swapped: Class,
}

/// A sink pin name with the index of its net and its place in the net.
type SinkRef<'a> = (&'a str, usize, usize);

/// The sinks of a side by key (sink instance, the net of the logic driver, occurrence), with
/// the pin and its net. The logic driver is named by its pin so the two sides compare.
fn sink_keys(g: &Graph<'_>) -> BTreeMap<(String, String, usize), (usize, usize)> {
    let mut out = BTreeMap::new();
    let mut group: BTreeMap<(String, usize), Vec<SinkRef<'_>>> = BTreeMap::new();
    for (i, n) in g.r.nets.iter().enumerate() {
        let logic = g.logic_net(i);
        for (j, s) in n.sinks.iter().enumerate() {
            group
                .entry((instance(s).to_owned(), logic))
                .or_default()
                .push((s.as_str(), i, j));
        }
    }
    for ((inst, logic), mut v) in group {
        v.sort_by(|a, b| a.0.cmp(b.0));
        let driver = g.r.nets[logic].driver.clone();
        for (occ, (_, i, j)) in v.into_iter().enumerate() {
            out.insert((inst.clone(), driver.clone(), occ), (i, j));
        }
    }
    out
}

/// Matches the pins of the prediction `p` with those of the reference `r`.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "drivers, sinks and endpoints matched in one pass over each side"
)]
pub fn match_sides(prd: &Reading, rfr: &Reading) -> Matching {
    let (gp, gr) = (Graph::new(prd), Graph::new(rfr));
    let depth = gp.depths();
    let mut out = Matching::default();
    // Offsets of each net's pins, once.
    let off = |x: &Reading| -> Vec<usize> {
        let mut o = Vec::with_capacity(x.nets.len());
        let mut ra = 0;
        for n in &x.nets {
            o.push(ra);
            ra += n.sinks.len() + 1;
        }
        o
    };
    let (op, or) = (off(prd), off(rfr));
    let pin = |x: &Reading, o: &[usize], net: usize, kk: usize| -> Pin {
        let t = x.pins[o[net] + kk];
        Pin {
            name: if kk == 0 {
                x.nets[net].driver.clone()
            } else {
                x.nets[net].sinks[kk - 1].clone()
            },
            arrival: t.arrival,
            slack: t.slack,
            required: t.required,
        }
    };
    // Drivers by name.
    let rd: HashMap<&str, usize> = rfr
        .nets
        .iter()
        .enumerate()
        .map(|(ni, n)| (n.driver.as_str(), ni))
        .collect();
    let pd: BTreeSet<&str> = prd.nets.iter().map(|n| n.driver.as_str()).collect();
    let mut only_pd = Vec::new();
    for (ni, n) in prd.nets.iter().enumerate() {
        match rd.get(n.driver.as_str()) {
            Some(&nj) => out.pairs.push(Pair {
                pred: pin(prd, &op, ni, 0),
                refr: pin(rfr, &or, nj, 0),
                driver: true,
                depth: depth[ni],
                fanout: n.sinks.len(),
                cell: n.cell.clone(),
                swapped: false,
            }),
            None => only_pd.push(n.driver.clone()),
        }
    }
    out.only_pred_drivers = Class::of(only_pd);
    out.only_ref_drivers = Class::of(
        rfr.nets
            .iter()
            .filter(|n| !pd.contains(n.driver.as_str()))
            .map(|n| n.driver.clone())
            .collect(),
    );
    // Sinks by key.
    let (kp, kr) = (sink_keys(&gp), sink_keys(&gr));
    let (mut only_p, mut swapped) = (Vec::new(), Vec::new());
    for (key, &(ni, nj)) in &kp {
        match kr.get(key) {
            Some(&(ra, rb)) => {
                let (pp, rp) = (pin(prd, &op, ni, nj + 1), pin(rfr, &or, ra, rb + 1));
                let sw = pp.name != rp.name;
                if sw {
                    swapped.push(pp.name.clone());
                }
                out.pairs.push(Pair {
                    pred: pp,
                    refr: rp,
                    driver: false,
                    depth: depth[ni],
                    fanout: prd.nets[ni].sinks.len(),
                    cell: prd.nets[ni].cell.clone(),
                    swapped: sw,
                });
            }
            None => only_p.push(pin(prd, &op, ni, nj + 1).name),
        }
    }
    out.only_pred_sinks = Class::of(only_p);
    out.only_ref_sinks = Class::of(
        kr.iter()
            .filter(|(kk, _)| !kp.contains_key(*kk))
            .map(|(_, &(ra, rb))| pin(rfr, &or, ra, rb + 1).name)
            .collect(),
    );
    out.swapped = Class::of(swapped);
    // Endpoints by name.
    // An endpoint listed twice keeps its worst slack.
    let worst = |x: &Reading| -> BTreeMap<String, f64> {
        let mut m: BTreeMap<String, f64> = BTreeMap::new();
        for (n, s) in &x.endpoints {
            let e = m.entry(n.clone()).or_insert(*s);
            if *s < *e {
                *e = *s;
            }
        }
        m
    };
    let (re, pe) = (worst(rfr), worst(prd));
    let mut only = Vec::new();
    for (n, s) in &pe {
        match re.get(n) {
            Some(rs) => out.endpoints.push((n.clone(), *s, *rs)),
            None => only.push(n.clone()),
        }
    }
    only.extend(re.keys().filter(|n| !pe.contains_key(*n)).cloned());
    out.only_endpoints = Class::of(only);
    out
}

/// The registered share of the worst slack that `map.critical = wns_range` takes
/// (`CRITICAL_RANGE_DEFAULT`).
pub const CRITICAL_RANGE: f64 = sc_synth::knobs::CRITICAL_RANGE_DEFAULT;

/// The selector of the critical set: the slacks within `range` times the magnitude of the worst
/// slack above it (`Critical::WnsRange` with the epsilon `range * |wns|`), with a worst slack
/// that is met counted too, so a met design still has a set to compare. Non-finite slacks are
/// never picked.
#[must_use]
pub fn critical_set(slack: &[f64], range: f64) -> Vec<bool> {
    let wns = slack
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .min_by(f64::total_cmp);
    let Some(wns) = wns else {
        return vec![false; slack.len()];
    };
    let bound = wns + range * wns.abs();
    slack.iter().map(|&s| s.is_finite() && s <= bound).collect()
}

/// A share, `None` for an empty denominator.
fn share(num: usize, den: usize) -> Option<f64> {
    #[allow(clippy::cast_precision_loss, reason = "counts")]
    (den > 0).then(|| num as f64 / den as f64)
}

/// The primary measures of one candidate on one design.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measures {
    /// Matched endpoints.
    pub endpoints: usize,
    /// Spearman's rho of the slack at the endpoints.
    pub rho_endpoints: Option<f64>,
    /// Matched pins that are near critical in the reference.
    pub near_pins: usize,
    /// Spearman's rho of the slack at the near-critical pins.
    pub rho_near: Option<f64>,
    /// Spearman's rho of the slack at all matched sink pins.
    pub rho_pins: Option<f64>,
    /// Jaccard overlap of the critical endpoint sets (`critical_set` on each side's slacks).
    pub critical_overlap: Option<f64>,
    /// Endpoints with a reference slack below 0.
    pub violators_ref: usize,
    /// Of the endpoints predicted below 0, the share that the reference has below 0.
    pub violator_precision: Option<f64>,
    /// Of the endpoints the reference has below 0, the share predicted below 0.
    pub violator_recall: Option<f64>,
    /// The median of predicted over reference arrival at matched sinks, edges pooled.
    pub ratio_median: Option<f64>,
    /// The 95th percentile of `|ratio - 1|` (raw error).
    pub raw_error_p95: Option<f64>,
    /// The largest `|ratio - 1|`.
    pub raw_error_worst: Option<f64>,
    /// The 95th percentile of `|ratio / median - 1|` (error after dividing out the median).
    pub norm_error_p95: Option<f64>,
    /// Samples of the ratio.
    pub samples: usize,
}

/// The ratios of predicted to reference arrival of a selection of pairs, per edge, where both
/// are finite and the reference is positive.
fn ratios<'a>(pairs: impl Iterator<Item = &'a Pair>) -> Vec<f64> {
    let mut v = Vec::new();
    for p in pairs {
        for e in 0..2 {
            let (a, b) = (p.pred.arrival[e], p.refr.arrival[e]);
            if a.is_finite() && b.is_finite() && b > 0.0 {
                v.push(a / b);
            }
        }
    }
    v
}

/// The error measures of a set of ratios.
fn error_measures(v: &[f64], m: &mut Measures) {
    m.samples = v.len();
    let med = median(v);
    m.ratio_median = med;
    let raw: Vec<f64> = v.iter().map(|r| (r - 1.0).abs()).collect();
    m.raw_error_p95 = quantile(&raw, 0.95);
    m.raw_error_worst = quantile(&raw, 1.0);
    if let Some(med) = med.filter(|m| *m > 0.0) {
        let n: Vec<f64> = v.iter().map(|r| (r / med - 1.0).abs()).collect();
        m.norm_error_p95 = quantile(&n, 0.95);
    }
}

/// The primary measures of a matching. The pin measures leave the driver pins out: a sink is
/// what a decision reads.
#[must_use]
pub fn measures(m: &Matching) -> Measures {
    let mut out = Measures::default();
    // Endpoints.
    let ep: Vec<&(String, f64, f64)> = m
        .endpoints
        .iter()
        .filter(|(_, a, b)| a.is_finite() && b.is_finite())
        .collect();
    out.endpoints = ep.len();
    let (ps, rs): (Vec<f64>, Vec<f64>) = ep.iter().map(|(_, a, b)| (*a, *b)).unzip();
    out.rho_endpoints = spearman(&ps, &rs);
    let (cp, cr) = (
        critical_set(&ps, CRITICAL_RANGE),
        critical_set(&rs, CRITICAL_RANGE),
    );
    let both = cp.iter().zip(&cr).filter(|(a, b)| **a && **b).count();
    let either = cp.iter().zip(&cr).filter(|(a, b)| **a || **b).count();
    out.critical_overlap = share(both, either);
    let pred_viol = ps.iter().filter(|s| **s < 0.0).count();
    let ref_viol = rs.iter().filter(|s| **s < 0.0).count();
    let both_viol = ps
        .iter()
        .zip(&rs)
        .filter(|(a, b)| **a < 0.0 && **b < 0.0)
        .count();
    out.violators_ref = ref_viol;
    out.violator_precision = share(both_viol, pred_viol);
    out.violator_recall = share(both_viol, ref_viol);
    // Pins.
    let sinks: Vec<&Pair> = m
        .pairs
        .iter()
        .filter(|p| !p.driver && p.pred.slack.is_finite() && p.refr.slack.is_finite())
        .collect();
    let (a, b): (Vec<f64>, Vec<f64>) = sinks.iter().map(|p| (p.pred.slack, p.refr.slack)).unzip();
    out.rho_pins = spearman(&a, &b);
    let near = near_critical(&sinks.iter().map(|p| p.refr.slack).collect::<Vec<_>>());
    let (na, nb): (Vec<f64>, Vec<f64>) = sinks
        .iter()
        .zip(&near)
        .filter(|(_, n)| **n)
        .map(|(p, _)| (p.pred.slack, p.refr.slack))
        .unzip();
    out.near_pins = na.len();
    out.rho_near = spearman(&na, &nb);
    error_measures(&ratios(m.pairs.iter().filter(|p| !p.driver)), &mut out);
    out
}

/// The pins whose reference slack is near the worst one (`critical_set` at `CRITICAL_RANGE`).
#[must_use]
pub fn near_critical(ref_slack: &[f64]) -> Vec<bool> {
    critical_set(ref_slack, CRITICAL_RANGE)
}

/// The class of a pair along one axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Axis {
    /// Logic depth from the launch point.
    Depth,
    /// Fanout of the driver.
    Fanout,
}

/// The label of the bin of `v` on `axis`.
#[must_use]
pub fn bin(axis: Axis, v: usize) -> &'static str {
    match axis {
        Axis::Depth => match v {
            0..=5 => "0-5",
            6..=10 => "6-10",
            11..=20 => "11-20",
            21..=40 => "21-40",
            _ => "41+",
        },
        Axis::Fanout => match v {
            0..=1 => "1",
            2..=3 => "2-3",
            4..=7 => "4-7",
            8..=15 => "8-15",
            16..=63 => "16-63",
            _ => "64+",
        },
    }
}

/// The driver cell family: the cell name without its drive suffix `_<n>`.
#[must_use]
pub fn family(cell: &str) -> &str {
    match cell.rsplit_once('_') {
        Some((f, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => f,
        _ => cell,
    }
}

/// The error measures per class of `axis` (the bins in label order), on the sink pairs, with
/// the median taken over the whole design so a class shows its own deviation from it.
#[must_use]
pub fn by_class(m: &Matching, axis: Axis) -> Vec<(&'static str, Measures)> {
    let all = ratios(m.pairs.iter().filter(|p| !p.driver));
    let med = median(&all);
    let mut groups: BTreeMap<&'static str, Vec<&Pair>> = BTreeMap::new();
    for p in m.pairs.iter().filter(|p| !p.driver) {
        let v = match axis {
            Axis::Depth => p.depth as usize,
            Axis::Fanout => p.fanout,
        };
        groups.entry(bin(axis, v)).or_default().push(p);
    }
    groups
        .into_iter()
        .map(|(k, ps)| {
            let v = ratios(ps.iter().copied());
            let mut ms = Measures::default();
            error_measures(&v, &mut ms);
            // The deviation from the design median, not from the class's own.
            if let Some(med) = med.filter(|m| *m > 0.0) {
                let n: Vec<f64> = v.iter().map(|r| (r / med - 1.0).abs()).collect();
                ms.norm_error_p95 = quantile(&n, 0.95);
            }
            (k, ms)
        })
        .collect()
}

/// The change of the required time of the sink pins that two readings of one netlist share (the
/// same pin name), by what changed around the pin.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drift {
    /// Shifts (after minus before, ps) of every shared sink pin with a finite required time.
    pub all: Vec<f64>,
    /// The pins whose instance and everything downstream of it is unchanged: the same driver
    /// cell and the same sinks on every net of the cone. Their required time can move only
    /// through the slew and load that reach them from upstream.
    pub downstream_unchanged: Vec<f64>,
    /// Of those, the pins whose own net is unchanged and whose arrival did not move: nothing
    /// that the pin reads changed, so a shift here is a fault of the measurement.
    pub nothing_changed: Vec<f64>,
}

/// Whether net `n` of `after` and everything downstream of it is as it was.
fn cone_ok(
    n: usize,
    g: &Graph<'_>,
    same: &[bool],
    outs: &HashMap<&str, Vec<usize>>,
    cone: &mut Vec<Option<bool>>,
    guard: usize,
) -> bool {
    if let Some(x) = cone[n] {
        return x;
    }
    if guard > same.len() {
        return false;
    }
    // A loop counts as changed: the net is in progress.
    cone[n] = Some(false);
    let ok = same[n]
        && g.r.nets[n].sinks.iter().all(|s| {
            outs.get(instance(s)).is_none_or(|o| {
                o.iter()
                    .all(|&m| m == n || cone_ok(m, g, same, outs, cone, guard + 1))
            })
        });
    cone[n] = Some(ok);
    ok
}

/// The index of each sink pin in `Reading::pins`.
fn sink_index(r: &Reading) -> HashMap<&str, usize> {
    let mut m = HashMap::new();
    let mut at = 0;
    for n in &r.nets {
        for (k, s) in n.sinks.iter().enumerate() {
            m.insert(s.as_str(), at + 1 + k);
        }
        at += n.sinks.len() + 1;
    }
    m
}

/// Compares the required times of the readings `before` and `after`.
#[must_use]
pub fn drift(before: &Reading, after: &Reading) -> Drift {
    let ga = Graph::new(after);
    let nb: HashMap<&str, usize> = before
        .nets
        .iter()
        .enumerate()
        .map(|(i, n)| (n.driver.as_str(), i))
        .collect();
    // A net of `after` is unchanged when `before` has the same driver cell and sink list.
    let same: Vec<bool> = after
        .nets
        .iter()
        .map(|n| {
            nb.get(n.driver.as_str()).is_some_and(|&i| {
                let b = &before.nets[i];
                b.cell == n.cell && b.sinks == n.sinks
            })
        })
        .collect();
    let mut outs: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, n) in after.nets.iter().enumerate() {
        // The cone ends at a register: its output belongs to the next stage.
        if n.kind != DriverKind::Sequential {
            outs.entry(instance(&n.driver)).or_default().push(i);
        }
    }
    let mut cone: Vec<Option<bool>> = vec![None; after.nets.len()];
    let (pb, pa) = (sink_index(before), sink_index(after));
    let moved = |x: &[f64; 2], y: &[f64; 2]| {
        x.iter()
            .zip(y)
            .any(|(a, b)| (a - b).abs() >= 1e-6 && !(a.is_nan() && b.is_nan()))
    };
    let mut out = Drift::default();
    for (ni, n) in after.nets.iter().enumerate() {
        for s in &n.sinks {
            let (Some(&ib), Some(&ia)) = (pb.get(s.as_str()), pa.get(s.as_str())) else {
                continue;
            };
            let (rb, ra) = (before.pins[ib].required, after.pins[ia].required);
            if !(rb.is_finite() && ra.is_finite()) {
                continue;
            }
            let d = ra - rb;
            out.all.push(d);
            let down = outs.get(instance(s)).is_none_or(|o| {
                o.iter()
                    .all(|&m| cone_ok(m, &ga, &same, &outs, &mut cone, 0))
            });
            if down {
                out.downstream_unchanged.push(d);
                if same[ni] && !moved(&before.pins[ib].arrival, &after.pins[ia].arrival) {
                    out.nothing_changed.push(d);
                }
            }
        }
    }
    out
}

/// The length, the median, the 95th percentile of the absolute value and the largest absolute
/// value of a list of shifts.
#[must_use]
pub fn shift_summary(v: &[f64]) -> (usize, Option<f64>, Option<f64>, Option<f64>) {
    let abs: Vec<f64> = v.iter().map(|x| x.abs()).collect();
    (
        v.len(),
        median(v),
        quantile(&abs, 0.95),
        quantile(&abs, 1.0),
    )
}

/// The error measures per driver cell family (`family`), the families with the most samples
/// first (ties by name), at most `limit`; the median is the design's, as in [`by_class`].
#[must_use]
pub fn by_family(m: &Matching, limit: usize) -> Vec<(String, Measures)> {
    let all = ratios(m.pairs.iter().filter(|p| !p.driver));
    let med = median(&all);
    let mut groups: BTreeMap<String, Vec<&Pair>> = BTreeMap::new();
    for p in m.pairs.iter().filter(|p| !p.driver && !p.cell.is_empty()) {
        groups
            .entry(family(&p.cell).to_owned())
            .or_default()
            .push(p);
    }
    let mut rows: Vec<(String, Vec<f64>)> = groups
        .into_iter()
        .map(|(k, ps)| (k, ratios(ps.iter().copied())))
        .collect();
    rows.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    rows.truncate(limit);
    rows.into_iter()
        .map(|(k, v)| {
            let mut ms = Measures::default();
            error_measures(&v, &mut ms);
            if let Some(med) = med.filter(|m| *m > 0.0) {
                let n: Vec<f64> = v.iter().map(|r| (r / med - 1.0).abs()).collect();
                ms.norm_error_p95 = quantile(&n, 0.95);
            }
            (k, ms)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use sc_cmd_timing::predict::{NetStruct, PinTimes};

    use super::*;

    fn net(driver: &str, kind: DriverKind, sinks: &[&str]) -> NetStruct {
        NetStruct {
            driver: driver.to_owned(),
            kind,
            cell: if driver.contains('/') {
                "sky130_fd_sc_hd__nand2_1".to_owned()
            } else {
                String::new()
            },
            sinks: sinks.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    /// A reading from nets and one time per pin (driver then sinks): arrival of both edges and
    /// the slack equal to `-arrival`, so a later arrival is a worse slack.
    fn reading(nets: Vec<NetStruct>, at: &[f64], eps: &[(&str, f64)]) -> Reading {
        let pins = at
            .iter()
            .map(|&a| PinTimes {
                arrival: [a, a],
                slack: -a,
                required: 0.0,
            })
            .collect();
        Reading {
            name: "t".into(),
            nets,
            pins,
            endpoints: eps.iter().map(|(n, s)| ((*n).to_owned(), *s)).collect(),
            roles: Vec::new(),
            secs: 0.0,
        }
    }

    /// The prediction: flop f -> buffer b -> gate g (pin A) and g (pin B), the gate drives flop q.
    fn prediction() -> Reading {
        reading(
            vec![
                net("f/Q", DriverKind::Sequential, &["b/A"]),
                net("b/X", DriverKind::Buffer, &["g/A", "g/B"]),
                net("g/Y", DriverKind::Logic, &["q/D"]),
            ],
            &[0.0, 10.0, 20.0, 20.0, 30.0, 40.0, 50.0],
            &[("q/D", -50.0)],
        )
    }

    #[test]
    fn a_buffer_the_flow_deleted_leaves_the_sinks_matched() {
        // The reference has no buffer: f drives the gate directly.
        let r = reading(
            vec![
                net("f/Q", DriverKind::Sequential, &["g/A", "g/B"]),
                net("g/Y", DriverKind::Logic, &["q/D"]),
            ],
            &[0.0, 20.0, 20.0, 30.0, 60.0],
            &[("q/D", -60.0)],
        );
        let m = match_sides(&prediction(), &r);
        let sinks: Vec<(&str, &str)> = m
            .pairs
            .iter()
            .filter(|p| !p.driver)
            .map(|p| (p.pred.name.as_str(), p.refr.name.as_str()))
            .collect();
        assert_eq!(
            sinks,
            vec![("g/A", "g/A"), ("g/B", "g/B"), ("q/D", "q/D")],
            "{m:?}"
        );
        // The buffer's own input pin and driver have no partner, and are named.
        assert_eq!(m.only_pred_sinks.first, vec!["b/A".to_owned()]);
        assert_eq!(m.only_pred_drivers.first, vec!["b/X".to_owned()]);
        assert_eq!(m.only_ref_sinks.count, 0);
        // The matched sink carries the reference's own time: 20 against 20, 30 against 30.
        let ga = m.pairs.iter().find(|p| p.pred.name == "g/A").unwrap();
        assert_eq!((ga.pred.arrival[0], ga.refr.arrival[0]), (20.0, 20.0));
    }

    #[test]
    fn swapped_pins_match_through_the_occurrence_and_are_counted() {
        // The reference reads the same two signals on A and B the other way round: the sink
        // key has the occurrence in pin order, so both pins pair up, and a pin with a time
        // that differs shows the names differ only when the pin sets differ.
        let mut r = prediction();
        r.nets[1].sinks = vec!["g/A".into(), "g/C".into()];
        let m = match_sides(&prediction(), &r);
        assert_eq!(m.swapped.first, vec!["g/B".to_owned()], "{m:?}");
        assert_eq!(m.swapped.count, 1);
    }

    #[test]
    fn two_pins_of_one_instance_on_one_driver_do_not_collapse() {
        let m = match_sides(&prediction(), &prediction());
        let g: Vec<&str> = m
            .pairs
            .iter()
            .filter(|p| !p.driver && p.pred.name.starts_with("g/"))
            .map(|p| p.pred.name.as_str())
            .collect();
        assert_eq!(g, vec!["g/A", "g/B"]);
        assert_eq!(m.swapped.count, 0);
        assert!(m.only_pred_sinks.count == 0 && m.only_ref_sinks.count == 0);
    }

    #[test]
    fn a_pair_of_inverters_is_skipped_and_a_single_inverter_is_logic() {
        let pair = reading(
            vec![
                net("f/Q", DriverKind::Sequential, &["i1/A"]),
                net("i1/Y", DriverKind::Inverter, &["i2/A"]),
                net("i2/Y", DriverKind::Inverter, &["g/A"]),
            ],
            &[0.0, 5.0, 5.0, 10.0, 10.0, 15.0],
            &[],
        );
        let direct = reading(
            vec![net("f/Q", DriverKind::Sequential, &["g/A"])],
            &[0.0, 12.0],
            &[],
        );
        let m = match_sides(&pair, &direct);
        assert_eq!(m.pairs.iter().filter(|p| !p.driver).count(), 1, "{m:?}");
        // One inverter alone is a logic cell: the sink behind it is keyed to the inverter.
        let single = reading(
            vec![
                net("f/Q", DriverKind::Sequential, &["i1/A"]),
                net("i1/Y", DriverKind::Inverter, &["g/A"]),
            ],
            &[0.0, 5.0, 5.0, 10.0],
            &[],
        );
        let m = match_sides(&single, &direct);
        assert_eq!(m.pairs.iter().filter(|p| !p.driver).count(), 0, "{m:?}");
        assert_eq!(m.only_pred_sinks.count, 2);
        assert_eq!(m.only_ref_sinks.first, vec!["g/A".to_owned()]);
    }

    #[test]
    fn depth_counts_logic_cells_from_the_launch() {
        let m = match_sides(&prediction(), &prediction());
        let depth = |n: &str| m.pairs.iter().find(|p| p.pred.name == n).unwrap().depth;
        assert_eq!(depth("f/Q"), 0);
        assert_eq!(depth("b/X"), 1);
        assert_eq!(depth("g/Y"), 2);
        let q = m.pairs.iter().find(|p| p.pred.name == "g/A").unwrap();
        assert_eq!((q.depth, q.fanout), (1, 2));
    }

    #[test]
    fn an_endpoint_only_one_side_has_is_named() {
        let mut r = prediction();
        r.endpoints = vec![("z/D".into(), 1.0)];
        let m = match_sides(&prediction(), &r);
        assert_eq!(m.endpoints, vec![]);
        assert_eq!(
            m.only_endpoints.first,
            vec!["q/D".to_owned(), "z/D".to_owned()]
        );
    }

    #[test]
    fn critical_set_is_the_wns_range() {
        // WNS -100, range 0.1: up to -90.
        let c = critical_set(&[-100.0, -95.0, -90.0, -89.0, f64::INFINITY, f64::NAN], 0.1);
        assert_eq!(c, vec![true, true, true, false, false, false]);
        // A met design still has a set: wns 10, bound 11.
        assert_eq!(
            critical_set(&[10.0, 11.0, 12.0], 0.1),
            vec![true, true, false]
        );
    }

    fn matching(pairs: &[(f64, f64)], eps: &[(f64, f64)]) -> Matching {
        let pin = |a: f64| Pin {
            name: "x".into(),
            arrival: [a, a],
            slack: -a,
            required: 0.0,
        };
        Matching {
            pairs: pairs
                .iter()
                .map(|&(p, r)| Pair {
                    pred: pin(p),
                    refr: pin(r),
                    driver: false,
                    depth: 1,
                    fanout: 1,
                    cell: String::new(),
                    swapped: false,
                })
                .collect(),
            endpoints: eps
                .iter()
                .enumerate()
                .map(|(i, &(p, r))| (format!("e{i}"), p, r))
                .collect(),
            ..Matching::default()
        }
    }

    #[test]
    fn a_constant_scale_error_is_divided_out() {
        // Predicted is 1.5 times the reference on every pin: raw error 0.5, none after the median.
        let m = measures(&matching(
            &[(15.0, 10.0), (30.0, 20.0), (45.0, 30.0), (60.0, 40.0)],
            &[],
        ));
        assert_eq!(m.ratio_median, Some(1.5));
        assert_eq!(m.raw_error_p95, Some(0.5));
        assert_eq!(m.norm_error_p95, Some(0.0));
        assert!((m.rho_pins.unwrap() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_depth_dependent_error_is_not_divided_out() {
        let m = measures(&matching(&[(10.0, 10.0), (20.0, 10.0), (40.0, 10.0)], &[]));
        assert_eq!(m.ratio_median, Some(2.0));
        assert_eq!(m.norm_error_p95, Some(1.0));
    }

    #[test]
    fn violators_precision_and_recall() {
        // (predicted, reference) endpoint slacks: two found, one false alarm, one missed.
        let m = measures(&matching(
            &[],
            &[
                (-1.0, -1.0),
                (-2.0, -3.0),
                (-4.0, 5.0),
                (6.0, -7.0),
                (8.0, 9.0),
            ],
        ));
        assert_eq!(m.violators_ref, 3);
        assert_eq!(m.violator_precision, Some(2.0 / 3.0));
        assert_eq!(m.violator_recall, Some(2.0 / 3.0));
        // A prediction that is rank-reversed has a negative rho.
        let r = measures(&matching(&[], &[(1.0, 3.0), (2.0, 2.0), (3.0, 1.0)]));
        assert!((r.rho_endpoints.unwrap() + 1.0).abs() < 1e-12);
    }

    #[test]
    fn critical_overlap_is_a_jaccard_of_the_two_selections() {
        // Prediction picks endpoints 0, 1; the reference picks 1, 2.
        let m = measures(&matching(
            &[],
            &[(-10.0, 0.0), (-10.0, -10.0), (0.0, -10.0), (50.0, 50.0)],
        ));
        assert_eq!(m.critical_overlap, Some(1.0 / 3.0));
    }

    #[test]
    fn bins_and_families() {
        assert_eq!(bin(Axis::Depth, 5), "0-5");
        assert_eq!(bin(Axis::Depth, 6), "6-10");
        assert_eq!(bin(Axis::Depth, 41), "41+");
        assert_eq!(bin(Axis::Fanout, 1), "1");
        assert_eq!(bin(Axis::Fanout, 63), "16-63");
        assert_eq!(bin(Axis::Fanout, 64), "64+");
        assert_eq!(family("sky130_fd_sc_hd__nand2_4"), "sky130_fd_sc_hd__nand2");
        assert_eq!(
            family("sky130_fd_sc_hd__tapvpwrvgnd"),
            "sky130_fd_sc_hd__tapvpwrvgnd"
        );
    }

    #[test]
    fn required_time_drift_is_split_by_what_changed_downstream() {
        // Two branches from one flop: f -> g -> h -> q, and f -> k -> r. After the edit h is
        // another cell; k and r are as before.
        let mk = |h_cell: &str| {
            let mut nets = vec![
                net("f/Q", DriverKind::Sequential, &["g/A", "k/A"]),
                net("g/Y", DriverKind::Logic, &["h/A"]),
                net("h/Y", DriverKind::Logic, &["q/D"]),
                net("k/Y", DriverKind::Logic, &["r/D"]),
            ];
            nets[2].cell = h_cell.to_owned();
            nets
        };
        let pins = |req: [f64; 9]| -> Vec<PinTimes> {
            req.iter()
                .map(|&r| PinTimes {
                    arrival: [1.0, 1.0],
                    slack: 0.0,
                    required: r,
                })
                .collect()
        };
        // Pin order: f/Q g/A k/A | g/Y h/A | h/Y q/D | k/Y r/D.
        let before = Reading {
            nets: mk("sky130_fd_sc_hd__nand2_1"),
            pins: pins([0.0, 100.0, 50.0, 0.0, 90.0, 0.0, 80.0, 0.0, 40.0]),
            ..Reading::default()
        };
        let after = Reading {
            nets: mk("sky130_fd_sc_hd__nand2_2"),
            pins: pins([0.0, 110.0, 50.5, 0.0, 99.0, 0.0, 80.0, 0.0, 40.5]),
            ..Reading::default()
        };
        let d = drift(&before, &after);
        let sorted = |v: &[f64]| {
            let mut v = v.to_vec();
            v.sort_by(f64::total_cmp);
            v
        };
        // Shared sinks: g/A +10, k/A +0.5, h/A +9, q/D 0, r/D +0.5.
        assert_eq!(sorted(&d.all), vec![0.0, 0.5, 0.5, 9.0, 10.0]);
        // g/A and h/A are above the edit of h; k/A, q/D and r/D have an unchanged cone.
        assert_eq!(sorted(&d.downstream_unchanged), vec![0.0, 0.5, 0.5]);
        // q/D sits on the net the edit changed; k/A and r/D read nothing that changed.
        assert_eq!(sorted(&d.nothing_changed), vec![0.5, 0.5]);
        let (n, med, p95, worst) = shift_summary(&d.all);
        assert_eq!((n, med, p95, worst), (5, Some(0.5), Some(10.0), Some(10.0)));
    }

    #[test]
    fn loops_end_the_cone_and_the_depth_walk() {
        let pin = |r: f64| PinTimes {
            arrival: [1.0, 1.0],
            slack: 0.0,
            required: r,
        };
        // A register feeding a gate that feeds the register back, and a ring of two gates.
        let nets = || {
            vec![
                net("f/Q", DriverKind::Sequential, &["g/A"]),
                net("g/Y", DriverKind::Logic, &["f/D"]),
                net("a/Y", DriverKind::Logic, &["b/A"]),
                net("b/Y", DriverKind::Logic, &["a/A"]),
            ]
        };
        let rd = Reading {
            nets: nets(),
            pins: vec![pin(1.0); 8],
            ..Reading::default()
        };
        let d = drift(&rd, &rd);
        // The cone stops at the register, so g/A and f/D are unchanged downstream; the ring
        // is a loop and counts as changed.
        assert_eq!(d.downstream_unchanged.len(), 2, "{d:?}");
        let m = match_sides(&rd, &rd);
        assert_eq!(m.pairs.iter().filter(|p| p.driver).count(), 4);
    }

    #[test]
    fn families_are_ranked_by_their_samples() {
        let mut m = matching(&[(2.0, 1.0), (2.0, 1.0), (3.0, 1.0)], &[]);
        m.pairs[0].cell = "sky130_fd_sc_hd__nand2_1".into();
        m.pairs[1].cell = "sky130_fd_sc_hd__nand2_4".into();
        m.pairs[2].cell = "sky130_fd_sc_hd__inv_2".into();
        let f = by_family(&m, 1);
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].0, "sky130_fd_sc_hd__nand2");
        assert_eq!(f[0].1.samples, 4);
        // The family's ratios are 2 and the design median is 2: no error after it.
        assert_eq!(f[0].1.norm_error_p95, Some(0.0));
    }
}
