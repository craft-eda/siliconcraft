//! The saved waveforms of a stage of `bench timing-spice --save-waves`, put through the sink rule
//! of the timer.
//!
//! The question: is the wire delay and sink slew error of a net the driver waveform (the real one
//! has a longer tail than the ramp of the driver model) or the sink rule? The driver-pin waveform
//! of SPICE (node 0) goes through the same one pole `sink_ceff` uses (the Elmore delay of the
//! sink as its time constant, [`pole`]), and the result is compared at each sink with the
//! waveform of SPICE there. Two other rules are computed on the same waveform and tree: the
//! delay `ln 2 m1^2 / sqrt(m2)` of the first two moments (Alpert, Devgan, Kashyap 2000, D2M; a
//! step metric), and the two poles that match `m1` and `m2` (the transfer
//! `1 / (1 + m1 s + (m1^2 - m2) s^2)`), which is the S2M family on the real waveform.
//!
//! Nothing here changes the timer: the arithmetic of `sink_ceff` (a pole at the Elmore delay on a
//! driving-point waveform, the delay between the output threshold of the driver pin at the driving
//! point and the input threshold of the sink pin at the sink, the slew between the slew thresholds
//! over the derate) is applied to a measured waveform instead of the model's.

#![allow(
    clippy::many_single_char_names,
    reason = "t, u, y, p, v, h, k, e, a, b are the time, the waveforms and the poles of the maths"
)]

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The thresholds of a pin as fractions of the supply (the percentages of the library over 100,
/// as ngspice measures them: a falling edge crosses the same voltage fractions).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thr {
    /// The input threshold.
    pub input: f64,
    /// The output threshold.
    pub output: f64,
    /// The lower slew threshold.
    pub lo: f64,
    /// The upper slew threshold.
    pub hi: f64,
    /// The slew derate of the library.
    pub derate: f64,
}

/// One sink of a saved stage.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SinkMeta {
    /// The pin.
    pub name: String,
    /// The node of the network (the column `v(n<node>)` of the waveforms).
    pub node: usize,
    /// The node of the tree below.
    pub tree_node: usize,
    /// The thresholds of the pin.
    pub thr: Thr,
    /// The Elmore delay of the sink in ps (the timer's).
    pub elmore: f64,
    /// Ours as the timer gives it: wire delay and sink slew.
    pub ours: [f64; 2],
    /// SPICE as the run measured it: wire delay and sink slew.
    pub spice: [f64; 2],
}

/// The tree of the net in parent order (a parent has a smaller index than its children).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TreeMeta {
    /// The parent of each node.
    pub parent: Vec<u32>,
    /// The resistance in kOhm of the edge from the parent.
    pub r: Vec<f64>,
    /// The lumped capacitance in fF at the node, pin capacitance included.
    pub c: Vec<f64>,
}

/// What a saved stage holds besides the waveforms (`stage.json`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Meta {
    /// The name of the stage.
    pub name: String,
    /// The edge at the driver output.
    pub out_rise: bool,
    /// The supply in V.
    pub vdd: f64,
    /// The thresholds of the driver pin.
    pub driver: Thr,
    /// The driver slew and delay of ours and of SPICE: ours delay, ours slew, SPICE delay, SPICE
    /// slew, all in ps.
    pub driver_ours_spice: [f64; 4],
    /// The effective capacitance in fF and the driver resistance in kOhm of the timer.
    pub c_eff: f64,
    /// `Rd` in kOhm.
    pub rd: f64,
    /// The class of the stage.
    pub class: String,
    /// The tree.
    pub tree: TreeMeta,
    /// The sinks.
    pub sinks: Vec<SinkMeta>,
}

/// The waveforms of a run: the time in ps and the voltage of each probed node.
#[derive(Clone, Debug, Default)]
pub struct Waves {
    /// The time in ps.
    pub t: Vec<f64>,
    /// The nodes of the columns.
    pub nodes: Vec<usize>,
    /// The voltage in V of each column.
    pub v: Vec<Vec<f64>>,
}

impl Waves {
    /// The column of `node`.
    fn of(&self, node: usize) -> Result<&[f64]> {
        let i = self
            .nodes
            .iter()
            .position(|&n| n == node)
            .with_context(|| format!("no waveform of node n{node}"))?;
        Ok(&self.v[i])
    }
}

/// Reads the text of `wrdata` with one time column and a header line (`time v(n0) v(n5) ...`),
/// time in s.
///
/// # Errors
/// A header that is not of that form, a row of another width or a value that is not a number.
pub fn parse_waves(text: &str) -> Result<Waves> {
    let mut lines = text.lines().filter(|l| !l.trim().is_empty());
    let head = lines.next().context("an empty waveform file")?;
    let mut names = head.split_whitespace();
    if names.next() != Some("time") {
        bail!("the header of the waveform file does not start with `time`");
    }
    let nodes: Vec<usize> = names
        .map(|n| {
            n.strip_prefix("v(n")
                .and_then(|r| r.strip_suffix(')'))
                .and_then(|r| r.parse().ok())
                .with_context(|| format!("column `{n}` is not v(n<node>)"))
        })
        .collect::<Result<_>>()?;
    let mut w = Waves {
        t: Vec::new(),
        v: vec![Vec::new(); nodes.len()],
        nodes,
    };
    for (k, line) in lines.enumerate() {
        let vals: Vec<f64> = line
            .split_whitespace()
            .map(|x| x.parse::<f64>().with_context(|| format!("row {k}: `{x}`")))
            .collect::<Result<_>>()?;
        if vals.len() != w.v.len() + 1 {
            bail!(
                "row {k} has {} values, the header {}",
                vals.len(),
                w.v.len() + 1
            );
        }
        w.t.push(vals[0] * 1e12);
        for (col, x) in w.v.iter_mut().zip(&vals[1..]) {
            col.push(*x);
        }
    }
    if w.t.len() < 2 {
        bail!("the waveform file has {} rows", w.t.len());
    }
    Ok(w)
}

/// The progress of the edge, 0 to 1, of a voltage waveform.
fn progress(v: &[f64], vdd: f64, rise: bool) -> Vec<f64> {
    v.iter()
        .map(|x| if rise { x / vdd } else { 1.0 - x / vdd })
        .collect()
}

/// The first time a progress waveform reaches `level` (linear between the samples).
#[must_use]
pub fn crossing(t: &[f64], p: &[f64], level: f64) -> Option<f64> {
    for i in 1..p.len() {
        if p[i - 1] < level && p[i] >= level {
            let f = (level - p[i - 1]) / (p[i] - p[i - 1]);
            return Some(t[i - 1] + f * (t[i] - t[i - 1]));
        }
    }
    None
}

/// `u` through one pole of time constant `tau` (same unit as `t`), exact for an input that is
/// linear between the samples: `y' = (u - y) / tau`, `y(t0) = u(t0)`.
#[must_use]
pub fn pole(t: &[f64], u: &[f64], tau: f64) -> Vec<f64> {
    if tau <= 0.0 {
        return u.to_vec();
    }
    let mut y = Vec::with_capacity(u.len());
    y.push(u[0]);
    for i in 1..u.len() {
        let h = t[i] - t[i - 1];
        let k = (u[i] - u[i - 1]) / h;
        let e = (-h / tau).exp();
        let prev = y[i - 1];
        y.push(u[i] - k * tau + (prev - u[i - 1] + k * tau) * e);
    }
    y
}

/// The first two moments of the transfer to every node of a tree, `m1` the Elmore delay and
/// `m2 = sum_k R_ki C_k m1_k` (so that `H(s) = 1 - m1 s + m2 s^2 - ...`), in ps and ps^2.
#[must_use]
pub fn moments(tree: &TreeMeta) -> (Vec<f64>, Vec<f64>) {
    let n = tree.parent.len();
    let down = |w: &[f64]| {
        let mut s = w.to_vec();
        for i in (1..n).rev() {
            let p = tree.parent[i] as usize;
            s[p] += s[i];
        }
        s
    };
    let cs = down(&tree.c);
    let mut m1 = vec![0.0; n];
    for i in 1..n {
        m1[i] = m1[tree.parent[i] as usize] + tree.r[i] * cs[i];
    }
    let g: Vec<f64> = tree.c.iter().zip(&m1).map(|(c, m)| c * m).collect();
    let gs = down(&g);
    let mut m2 = vec![0.0; n];
    for i in 1..n {
        m2[i] = m2[tree.parent[i] as usize] + tree.r[i] * gs[i];
    }
    (m1, m2)
}

/// What a rule gives at one sink: wire delay and sink slew in ps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pair {
    /// The wire delay.
    pub delay: f64,
    /// The slew.
    pub slew: f64,
}

/// One sink: SPICE, the timer's, and the three rules on the SPICE driver waveform.
#[derive(Clone, Debug)]
pub struct SinkCmp {
    /// The pin.
    pub name: String,
    /// The Elmore delay, `m1` and `m2`.
    pub moments: [f64; 2],
    /// SPICE, read from the waveform of the sink.
    pub spice: Pair,
    /// The timer's model, as the run saved it.
    pub ours: Pair,
    /// The driver waveform of SPICE through one pole at the Elmore delay.
    pub one_pole: Pair,
    /// The driver waveform of SPICE through the two poles of `m1` and `m2`; the delay and slew
    /// are the pole's when the moments do not give two real poles.
    pub two_pole: Pair,
    /// The step delay `ln 2 m1^2 / sqrt(m2)` and the slew of the step response of the two poles.
    pub d2m: Pair,
}

/// The two time constants of the poles matching `m1` and `m2`, or `None` when they are not two
/// real poles (`m2 >= m1^2` or a negative discriminant).
fn two_poles(m1: f64, m2: f64) -> Option<(f64, f64)> {
    let b2 = m1 * m1 - m2;
    let disc = m1 * m1 - 4.0 * b2;
    if b2 <= 0.0 || disc < 0.0 {
        return None;
    }
    let s = disc.sqrt();
    Some((f64::midpoint(m1, s), f64::midpoint(m1, -s)))
}

/// A step input on the grid `t`.
fn step(t: &[f64]) -> Vec<f64> {
    let mut u = vec![1.0; t.len()];
    u[0] = 0.0;
    u
}

/// The delay and slew at a sink from the progress `p` of its waveform, relative to `t0`.
fn read(t: &[f64], p: &[f64], thr: &Thr, rise: bool, t0: f64) -> Option<Pair> {
    let lv = |x: f64| if rise { x } else { 1.0 - x };
    let at = crossing(t, p, lv(thr.input))?;
    let lo = crossing(t, p, lv(thr.lo))?;
    let hi = crossing(t, p, lv(thr.hi))?;
    Some(Pair {
        delay: at - t0,
        slew: (hi - lo).abs() / thr.derate,
    })
}

/// Compares every sink of a stage.
///
/// # Errors
/// A waveform that is missing or never crosses a threshold.
pub fn compare(meta: &Meta, w: &Waves) -> Result<Vec<SinkCmp>> {
    let rise = meta.out_rise;
    let lv = |x: f64| if rise { x } else { 1.0 - x };
    let p0 = progress(w.of(0)?, meta.vdd, rise);
    let t0 = crossing(&w.t, &p0, lv(meta.driver.output))
        .context("the driver waveform never crosses its output threshold")?;
    let (m1, m2) = moments(&meta.tree);
    let mut out = Vec::new();
    for s in &meta.sinks {
        let ps = progress(w.of(s.node)?, meta.vdd, rise);
        // SPICE measured the sink at the output threshold of its pin; the timer uses the input
        // threshold. A library whose two differ compares the timer's convention with SPICE's.
        let spice_thr = Thr {
            input: s.thr.output,
            ..s.thr
        };
        let spice = read(&w.t, &ps, &spice_thr, rise, t0)
            .with_context(|| format!("{}: SPICE waveform of {}", meta.name, s.name))?;
        let pole1 = pole(&w.t, &p0, s.elmore);
        let one_pole = read(&w.t, &pole1, &s.thr, rise, t0)
            .with_context(|| format!("{}: one pole at {}", meta.name, s.name))?;
        let (a, b) = (m1[s.tree_node], m2[s.tree_node]);
        let (two_pole, d2m) = match two_poles(a, b) {
            Some((t1, t2)) => {
                let y = pole(&w.t, &pole(&w.t, &p0, t1), t2);
                let st = pole(&w.t, &pole(&w.t, &step(&w.t), t1), t2);
                let two = read(&w.t, &y, &s.thr, rise, t0)
                    .with_context(|| format!("{}: two poles at {}", meta.name, s.name))?;
                let sp = read(&w.t, &st, &s.thr, rise, 0.0)
                    .with_context(|| format!("{}: step at {}", meta.name, s.name))?;
                (
                    two,
                    Pair {
                        delay: std::f64::consts::LN_2 * a * a / b.sqrt(),
                        slew: sp.slew,
                    },
                )
            }
            None => (
                one_pole,
                Pair {
                    delay: a * std::f64::consts::LN_2,
                    slew: f64::NAN,
                },
            ),
        };
        out.push(SinkCmp {
            name: s.name.clone(),
            moments: [a, b],
            spice,
            ours: Pair {
                delay: s.ours[0],
                slew: s.ours[1],
            },
            one_pole,
            two_pole,
            d2m,
        });
    }
    Ok(out)
}

/// The median of `x`, NaN for none.
fn median(mut x: Vec<f64>) -> f64 {
    x.retain(|v| v.is_finite());
    if x.is_empty() {
        return f64::NAN;
    }
    x.sort_by(f64::total_cmp);
    x[x.len() / 2]
}

/// Sinks with a SPICE wire delay under this are left out of the ratios, in ps.
pub const FLOOR_PS: f64 = 0.3;

/// The ratio to SPICE of a rule: median, smallest, largest over the sinks with a wire delay of
/// SPICE above [`FLOOR_PS`].
#[derive(Clone, Copy, Debug)]
pub struct Ratio {
    /// The median.
    pub median: f64,
    /// The smallest.
    pub min: f64,
    /// The largest.
    pub max: f64,
}

fn ratio(sinks: &[SinkCmp], f: impl Fn(&SinkCmp) -> (f64, f64)) -> Ratio {
    let r: Vec<f64> = sinks
        .iter()
        .filter(|s| s.spice.delay > FLOOR_PS)
        .map(|s| {
            let (a, b) = f(s);
            a / b
        })
        .filter(|x| x.is_finite())
        .collect();
    Ratio {
        median: median(r.clone()),
        min: r.iter().copied().fold(f64::INFINITY, f64::min),
        max: r.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    }
}

/// The rules of [`SinkCmp`] by name, with the delay ratio and the slew ratio to SPICE.
#[must_use]
pub fn ratios(sinks: &[SinkCmp]) -> Vec<(&'static str, Ratio, Ratio)> {
    type Pick = fn(&SinkCmp) -> Pair;
    let rules: [(&str, Pick); 4] = [
        ("timer (model driver)", |s| s.ours),
        ("one pole, SPICE driver", |s| s.one_pole),
        ("two poles m1 m2, SPICE driver", |s| s.two_pole),
        ("D2M step", |s| s.d2m),
    ];
    rules
        .iter()
        .map(|&(n, f)| {
            (
                n,
                ratio(sinks, |s| (f(s).delay, s.spice.delay)),
                ratio(sinks, |s| (f(s).slew, s.spice.slew)),
            )
        })
        .collect()
}

/// The text for one stage.
///
/// # Errors
/// See [`compare`].
pub fn stage_text(meta: &Meta, w: &Waves) -> Result<String> {
    let sinks = compare(meta, w)?;
    let rise = meta.out_rise;
    let p0 = progress(w.of(0)?, meta.vdd, rise);
    let lv = |x: f64| if rise { x } else { 1.0 - x };
    let at = |x: f64| crossing(&w.t, &p0, lv(x));
    let tail = match (at(0.2), at(0.5), at(0.8), at(0.9)) {
        (Some(a), Some(b), Some(c), Some(d)) => (d - b) / (c - a),
        _ => f64::NAN,
    };
    let mut s = String::new();
    let [od, os, sd, ss] = meta.driver_ours_spice;
    let n = sinks.iter().filter(|s| s.spice.delay > FLOOR_PS).count();
    let _ = writeln!(
        s,
        "{} [{}] {} sinks ({n} above {FLOOR_PS} ps)\n  driver pin: delay ours {od:.2} SPICE {sd:.2} ps, slew ours {os:.2} SPICE {ss:.2} ps \
         (ours/SPICE {:.3} and {:.3}); Ceff {:.2} fF, Rd {:.3} kOhm; SPICE tail (t90-t50)/(t80-t20) {tail:.3}",
        meta.name,
        meta.class,
        sinks.len(),
        od / sd,
        os / ss,
        meta.c_eff,
        meta.rd
    );
    let _ = writeln!(
        s,
        "  {:<30} {:>34} {:>34}",
        "rule over SPICE (median [min, max])", "wire delay", "sink slew"
    );
    let fmt = |r: Ratio| format!("{:.3} [{:.3}, {:.3}]", r.median, r.min, r.max);
    for (name, d, sl) in ratios(&sinks) {
        let _ = writeln!(s, "  {name:<30} {:>34} {:>34}", fmt(d), fmt(sl));
    }
    Ok(s)
}

/// One line per sink: the moments and, per rule, the delay and slew in ps.
#[must_use]
pub fn sinks_tsv(sinks: &[SinkCmp]) -> String {
    let mut s = String::from(
        "sink\tm1\tm2\tspice_d\tspice_s\tours_d\tours_s\tone_d\tone_s\ttwo_d\ttwo_s\td2m_d\td2m_s\n",
    );
    for k in sinks {
        let _ = write!(s, "{}\t{}\t{}", k.name, k.moments[0], k.moments[1]);
        for p in [k.spice, k.ours, k.one_pole, k.two_pole, k.d2m] {
            let _ = write!(s, "\t{}\t{}", p.delay, p.slew);
        }
        s.push('\n');
    }
    s
}

/// Reads a saved stage: `stage.json` and `waves.txt` in `dir`.
///
/// # Errors
/// A file that is missing or does not parse.
pub fn load(dir: &Path) -> Result<(Meta, Waves)> {
    let m = dir.join("stage.json");
    let meta: Meta = serde_json::from_str(
        &std::fs::read_to_string(&m).with_context(|| m.display().to_string())?,
    )
    .with_context(|| m.display().to_string())?;
    let p = dir.join("waves.txt");
    let w = parse_waves(&std::fs::read_to_string(&p).with_context(|| p.display().to_string())?)
        .with_context(|| p.display().to_string())?;
    Ok((meta, w))
}

/// The command `--replay`: every saved stage under `dir/waves/`, the text printed and written to
/// `dir/replay.txt`.
///
/// # Errors
/// No saved stage or one that does not read.
pub fn run(dir: &Path) -> Result<()> {
    let root = dir.join("waves");
    let mut stages: Vec<_> = std::fs::read_dir(&root)
        .with_context(|| root.display().to_string())?
        .filter_map(std::result::Result::ok)
        .map(|e| e.path())
        .filter(|p| p.join("stage.json").is_file())
        .collect();
    stages.sort();
    if stages.is_empty() {
        bail!("no saved stage in {}", root.display());
    }
    let mut text = String::new();
    for p in stages {
        let (meta, w) = load(&p)?;
        text.push_str(&stage_text(&meta, &w)?);
        std::fs::write(p.join("sinks.tsv"), sinks_tsv(&compare(&meta, &w)?))?;
    }
    std::fs::write(dir.join("replay.txt"), &text)?;
    print!("{text}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thr() -> Thr {
        Thr {
            input: 0.5,
            output: 0.5,
            lo: 0.2,
            hi: 0.8,
            derate: 0.6,
        }
    }

    /// A tree of one edge of `r` kOhm into `c` fF: one pole of `r c` ps.
    fn single(r: f64, c: f64) -> TreeMeta {
        TreeMeta {
            parent: vec![0, 0],
            r: vec![0.0, r],
            c: vec![0.0, c],
        }
    }

    fn grid(end: f64, dt: f64) -> Vec<f64> {
        (0..=((end / dt).round() as u32))
            .map(|i| f64::from(i) * dt)
            .collect()
    }

    #[test]
    fn a_pole_gives_the_exact_step_response_on_a_coarse_grid() {
        // Exact between the samples: a grid of 0.5 ps for a pole of 10 ps crosses 0.5 at
        // tau ln 2 up to the interpolation between two samples.
        let t = grid(200.0, 0.5);
        let y = pole(&t, &step(&t), 10.0);
        let c = crossing(&t, &y, 0.5).unwrap();
        // The step is a ramp of one sample (0.5 ps), which adds half of it.
        assert!(
            (c - 10.0 * std::f64::consts::LN_2 - 0.25).abs() < 0.01,
            "{c}"
        );
        // A ramp of slope k through a pole lags by tau once settled.
        let u: Vec<f64> = t.iter().map(|x| x * 0.01).collect();
        let y = pole(&t, &u, 10.0);
        let last = t.len() - 1;
        assert!((u[last] - y[last] - 0.1).abs() < 1e-9);
    }

    #[test]
    fn the_moments_of_a_chain_are_the_elmore_and_the_second_sum() {
        // Root, then two edges of 1 kOhm with 2 fF at each node: m1 = (2+2)*1 and 2*... by hand.
        let t = TreeMeta {
            parent: vec![0, 0, 1],
            r: vec![0.0, 1.0, 1.0],
            c: vec![0.0, 2.0, 2.0],
        };
        let (m1, m2) = moments(&t);
        assert!((m1[1] - 4.0).abs() < 1e-12 && (m1[2] - 6.0).abs() < 1e-12);
        // m2 = sum_k R_ki C_k m1_k: node 1: 1*2*4 + 1*2*6 = 20; node 2: 20 + 1*2*6 = 32.
        assert!((m2[1] - 20.0).abs() < 1e-12 && (m2[2] - 32.0).abs() < 1e-12);
        let (m1, m2) = moments(&single(2.0, 3.0));
        assert!((m1[1] - 6.0).abs() < 1e-12 && (m2[1] - 36.0).abs() < 1e-12);
    }

    #[test]
    fn two_poles_exist_for_a_line_and_not_for_one_pole() {
        assert!(two_poles(6.0, 36.0).is_none());
        let (a, b) = two_poles(6.0, 30.0).unwrap();
        assert!((a + b - 6.0).abs() < 1e-12 && (a * b - 6.0).abs() < 1e-12);
    }

    /// A stage whose driver waveform is a pole and whose sink waveform is `tau_true` behind it.
    fn synth(tau_model: f64, tau_true: f64) -> (Meta, Waves) {
        let t = grid(600.0, 0.5);
        let drv = pole(&t, &step(&t), 20.0);
        let sink = pole(&t, &drv, tau_true);
        let vdd = 0.7;
        let scale = |p: &[f64]| p.iter().map(|x| x * vdd).collect::<Vec<f64>>();
        let meta = Meta {
            name: "synthetic".to_owned(),
            out_rise: true,
            vdd,
            driver: thr(),
            driver_ours_spice: [1.0; 4],
            c_eff: 1.0,
            rd: 1.0,
            class: "Shield1".to_owned(),
            tree: single(1.0, tau_model),
            sinks: vec![SinkMeta {
                name: "u/A".to_owned(),
                node: 1,
                tree_node: 1,
                thr: thr(),
                elmore: tau_model,
                ours: [1.0, 1.0],
                spice: [1.0, 1.0],
            }],
        };
        let w = Waves {
            t,
            nodes: vec![0, 1],
            v: vec![scale(&drv), scale(&sink)],
        };
        (meta, w)
    }

    #[test]
    fn the_one_pole_rule_on_the_true_waveform_is_exact_when_the_pole_is_right() {
        let (meta, w) = synth(15.0, 15.0);
        let c = compare(&meta, &w).unwrap();
        assert!((c[0].one_pole.delay / c[0].spice.delay - 1.0).abs() < 1e-6);
        assert!((c[0].one_pole.slew / c[0].spice.slew - 1.0).abs() < 1e-6);
    }

    #[test]
    fn a_pole_that_is_too_fast_shows_as_a_ratio_below_one() {
        // The same waveform with a pole 10 percent too short: the rule must see it.
        let (meta, w) = synth(13.5, 15.0);
        let c = compare(&meta, &w).unwrap();
        let d = c[0].one_pole.delay / c[0].spice.delay;
        assert!(d < 0.95 && d > 0.7, "{d}");
        let r = ratios(&c);
        assert_eq!(r[1].0, "one pole, SPICE driver");
        assert!((r[1].1.median - d).abs() < 1e-12);
    }

    #[test]
    fn the_waveform_file_has_a_header_and_one_time_column() {
        let w = parse_waves(
            " time  v(n0)  v(n5) \n 0.0e+00 0.0 0.1\n 1.0e-12 0.2 0.3\n 2.0e-12 0.4 0.5\n",
        )
        .unwrap();
        assert_eq!(w.nodes, vec![0, 5]);
        assert!((w.t[2] - 2.0).abs() < 1e-12 && (w.v[1][1] - 0.3).abs() < 1e-12);
        assert!(parse_waves("time v(n0)\n0 1 2\n1 2 3\n").is_err());
        assert!(parse_waves("x v(n0)\n0 1\n1 2\n").is_err());
        assert!(parse_waves("time v(n0)\n0 1\n").is_err());
    }
}
