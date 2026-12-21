//! `cargo xtask wire-rc-fit`: the wire estimate of signal nets fitted per net to a reference,
//! by least squares on the wire part only, as values of the wire knobs.
//!
//! Each result is a pair of SPEF files of one placed design: our estimate (`io.write_spef` with
//! Steiner wires, a flat capacitance `--steiner-c-ff-per-um`, no kit table and no sink stub), which
//! gives the Steiner length of each net (its wire capacitance over the flat rate) and its sinks,
//! and the reference (an estimate of another tool or an extraction of the routed design), which
//! gives the wire capacitance (every capacitor of the net, to ground and coupling; pin
//! capacitances are not in a SPEF) and the total resistance (the sum of its resistors). Nets are
//! matched by name with the escapes removed. Nets with a port, nets named by `--skip` (the clock
//! nets) and nets of zero length or no sink are left out.
//!
//! The model is the one of the timer (`sc_timing::wire`): per net of Steiner length `L` and `n`
//! sinks, `C = c L + c_sink n` and `R = r(L) L + r_sink n`, where `r(L)` is one rate or a table of
//! the resistance by length (`wire.signal_r_by_length`) read with the interpolation of the
//! timer (`CTable::interpolation`). The anchors of the table are the length-weighted mean
//! Steiner lengths of the bins of `--r-edges`. The fit is linear in the rates and the stub
//! terms, so least squares gives them directly. It prints R2 and the RMS error per net of the
//! fit and, with the model frozen, of each `--validate` result, and writes the knob values as
//! lines `NAME=VALUE`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;
use sc_spef::{SpefConn, SpefDir, SpefNet};
use sc_timing::wire::c_table::{CTable, Row};

/// The options of the command.
#[derive(Args, Debug)]
pub struct Options {
    /// A result to fit on, `ESTIMATE.spef:REFERENCE.spef`; give it once per result.
    #[arg(long = "fit", required = true, value_name = "ESTIMATE:REFERENCE")]
    pub fit: Vec<String>,
    /// A result not used for the fit, judged with the frozen model; once per result.
    #[arg(long = "validate", value_name = "ESTIMATE:REFERENCE")]
    pub validate: Vec<String>,
    /// The flat capacitance in fF per um of our estimate (its wire capacitance over this rate is
    /// the Steiner length of a net).
    #[arg(long)]
    pub steiner_c_ff_per_um: f64,
    /// The bin edges in um of the table of the resistance by length, comma separated and
    /// increasing; none fits one rate.
    #[arg(long, value_delimiter = ',')]
    pub r_edges: Vec<f64>,
    /// A net to leave out (a clock net); once per net.
    #[arg(long = "skip", value_name = "NET")]
    pub skip: Vec<String>,
    /// The file of the knob values to write.
    #[arg(long)]
    pub out: PathBuf,
}

/// One net of a result: Steiner length in um, sinks, reference wire capacitance in fF and total
/// resistance in kOhm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Net {
    /// Steiner length in um.
    pub len: f64,
    /// Sinks.
    pub sinks: f64,
    /// Reference wire capacitance in fF.
    pub c: f64,
    /// Reference total resistance in kOhm.
    pub r: f64,
}

/// The key of a net: its name with the escapes removed, and the bit of a bus bit.
pub(crate) fn key(n: &SpefNet) -> String {
    let name = n.name.replace('\\', "");
    match n.bit {
        Some(b) => format!("{name}[{b}]"),
        None => name,
    }
}

/// The sinks of a kept net: no port, one driver (the one output pin, or the one bidirectional
/// pin when there is no output pin; the other bidirectional pins are sinks) and at least one
/// sink.
fn sinks(n: &SpefNet) -> Option<usize> {
    let (mut outputs, mut both) = (0, 0);
    for c in &n.conns {
        match c {
            SpefConn::Port { .. } => return None,
            SpefConn::Pin { dir, .. } => match dir {
                SpefDir::Output => outputs += 1,
                SpefDir::Both => both += 1,
                SpefDir::Input => {}
            },
        }
    }
    let one_driver = outputs == 1 || (outputs == 0 && both == 1);
    (one_driver && n.conns.len() > 1).then(|| n.conns.len() - 1)
}

/// The nets of one result from the parsed estimate and reference.
///
/// # Errors
/// A non-positive `steiner_c_ff_per_um`, two reference nets of one name without escapes, or no
/// net in both files.
pub fn pair(
    estimate: &[SpefNet],
    reference: &[SpefNet],
    steiner_c_ff_per_um: f64,
    skip: &[String],
) -> Result<Vec<Net>> {
    if steiner_c_ff_per_um.is_nan() || steiner_c_ff_per_um <= 0.0 {
        bail!("--steiner-c-ff-per-um must be above 0");
    }
    let mut refs: BTreeMap<String, &SpefNet> = BTreeMap::new();
    for n in reference {
        if refs.insert(key(n), n).is_some() {
            bail!(
                "two nets of the reference have the name `{}` once the escapes are removed",
                key(n)
            );
        }
    }
    let mut out = Vec::new();
    for n in estimate {
        let k = key(n);
        if skip.iter().any(|s| s.replace('\\', "") == k) {
            continue;
        }
        let (Some(s), Some(r)) = (sinks(n), refs.get(&k)) else {
            continue;
        };
        let len = n.caps.iter().map(|c| c.ff).sum::<f64>() / steiner_c_ff_per_um;
        if len <= 0.0 {
            continue;
        }
        #[allow(clippy::cast_precision_loss, reason = "a count of sinks")]
        out.push(Net {
            len,
            sinks: s as f64,
            c: r.caps.iter().map(|c| c.ff).sum(),
            r: r.res.iter().map(|x| x.2).sum(),
        });
    }
    if out.is_empty() {
        bail!("no signal net is in both files");
    }
    Ok(out)
}

/// The fitted model.
#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// Capacitance in fF per um.
    pub c: f64,
    /// Capacitance of a sink stub in fF.
    pub c_sink: f64,
    /// The resistance per um by length (one row is one rate).
    pub r: CTable,
    /// Resistance of a sink stub in kOhm.
    pub r_sink: f64,
}

impl Model {
    /// The wire capacitance and the total resistance of `n`.
    #[must_use]
    pub fn predict(&self, n: &Net) -> (f64, f64) {
        (
            self.c * n.len + self.c_sink * n.sinks,
            self.r.rate(n.len) * n.len + self.r_sink * n.sinks,
        )
    }
}

/// The anchors of the resistance table: the length-weighted mean length of the nets of each bin.
fn anchors(nets: &[Net], edges: &[f64]) -> Result<Vec<f64>> {
    if edges.iter().any(|e| e.is_nan() || *e <= 0.0) || edges.windows(2).any(|w| w[0] >= w[1]) {
        bail!("the edges must be positive and increasing");
    }
    let mut acc = vec![(0.0_f64, 0.0_f64); edges.len() + 1];
    for n in nets {
        let b = edges.partition_point(|e| *e <= n.len);
        acc[b].0 += n.len;
        acc[b].1 += n.len * n.len;
    }
    acc.iter()
        .enumerate()
        .map(|(b, (l, l2))| {
            if *l > 0.0 {
                Ok(l2 / l)
            } else {
                bail!("bin {b} of the resistance has no net; widen it or add a result")
            }
        })
        .collect()
}

/// Fits the model on `nets` with the resistance bins `r_edges`.
///
/// # Errors
/// Bad edges, an empty bin, a singular system or a negative value (no knob takes one).
pub fn fit(nets: &[Net], r_edges: &[f64]) -> Result<Model> {
    // The capacitance: rate and stub.
    let rows: Vec<Vec<f64>> = nets.iter().map(|n| vec![n.len, n.sinks]).collect();
    let y: Vec<f64> = nets.iter().map(|n| n.c).collect();
    let c_coef = crate::lstsq::lstsq(&rows, &y).context("the capacitance fit is singular")?;
    // The resistance: one column per anchor, weighted by the interpolation of the timer, and the
    // stub.
    let mut table = CTable {
        library: "wire.signal_r_by_length".to_owned(),
        rows: anchors(nets, r_edges)?
            .into_iter()
            .map(|anchor_um| Row {
                anchor_um,
                rate: 0.0,
            })
            .collect(),
    };
    let k = table.rows.len();
    let rows: Vec<Vec<f64>> = nets
        .iter()
        .map(|n| {
            let mut row = vec![0.0; k + 1];
            let (lo, hi, t) = table.interpolation(n.len);
            row[lo] += (1.0 - t) * n.len;
            row[hi] += t * n.len;
            row[k] = n.sinks;
            row
        })
        .collect();
    let y: Vec<f64> = nets.iter().map(|n| n.r).collect();
    let r_coef = crate::lstsq::lstsq(&rows, &y).context("the resistance fit is singular")?;
    for (row, v) in table.rows.iter_mut().zip(&r_coef) {
        row.rate = *v;
    }
    let m = Model {
        c: c_coef[0],
        c_sink: c_coef[1],
        r: table,
        r_sink: r_coef[k],
    };
    if m.c < 0.0 || m.c_sink < 0.0 || m.r_sink < 0.0 || m.r.rows.iter().any(|r| r.rate < 0.0) {
        bail!("a fitted value is negative, which no knob takes: {m:?}; use fewer bins");
    }
    Ok(m)
}

/// The quality of a model on nets: R2 and RMS error per net of the capacitance and of the
/// resistance, and the sum of the model over the sum of the reference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    /// Nets.
    pub nets: usize,
    /// R2, RMS error in fF and sum ratio of the capacitance.
    pub c: (f64, f64, f64),
    /// R2, RMS error in kOhm and sum ratio of the resistance.
    pub r: (f64, f64, f64),
}

/// The quality of `m` on `nets`.
#[must_use]
pub fn quality(m: &Model, nets: &[Net]) -> Quality {
    #[allow(clippy::cast_precision_loss, reason = "a count of nets")]
    let count = nets.len().max(1) as f64;
    let one = |get: &dyn Fn(&Net) -> f64, pred: &dyn Fn(&Net) -> f64| {
        let mean = nets.iter().map(get).sum::<f64>() / count;
        let (mut ss, mut st, mut sp, mut sy) = (0.0, 0.0, 0.0, 0.0);
        for n in nets {
            let (y, p) = (get(n), pred(n));
            ss += (y - p) * (y - p);
            st += (y - mean) * (y - mean);
            sp += p;
            sy += y;
        }
        let r2 = if st > 0.0 { 1.0 - ss / st } else { f64::NAN };
        (r2, (ss / count).sqrt(), sp / sy)
    };
    Quality {
        nets: nets.len(),
        c: one(&|n| n.c, &|n| m.predict(n).0),
        r: one(&|n| n.r, &|n| m.predict(n).1),
    }
}

/// The knob values of `m` as lines `NAME=VALUE`, the names of the site file of the wire RC.
#[must_use]
pub fn knob_lines(m: &Model) -> String {
    let mut s = format!(
        "SIGNAL_C_FF_PER_UM={}\nSIGNAL_C_SINK_FF={}\nSIGNAL_R_SINK_KOHM={}\n",
        m.c, m.c_sink, m.r_sink
    );
    if let [one] = m.r.rows.as_slice() {
        let _ = writeln!(s, "SIGNAL_R_KOHM_PER_UM={}", one.rate);
    } else {
        let rows: Vec<String> =
            m.r.rows
                .iter()
                .map(|r| format!("{}:{}", r.anchor_um, r.rate))
                .collect();
        let _ = writeln!(s, "SIGNAL_R_BY_LENGTH={}", rows.join(","));
    }
    s
}

/// The nets of the result `spec` (`ESTIMATE:REFERENCE`).
fn read_pair(spec: &str, opt: &Options) -> Result<Vec<Net>> {
    let (est_path, ref_path) = spec
        .split_once(':')
        .with_context(|| format!("`{spec}`: expected ESTIMATE.spef:REFERENCE.spef"))?;
    let read = |p: &str| -> Result<Vec<SpefNet>> {
        let data = std::fs::read(Path::new(p)).with_context(|| format!("read {p}"))?;
        let (parsed, _) = sc_spef::read(&data, p).map_err(|e| {
            anyhow::anyhow!(
                "{p}: {}",
                e.iter()
                    .map(|d| d.message.clone())
                    .collect::<Vec<_>>()
                    .join("; ")
            )
        })?;
        Ok(parsed.nets)
    };
    pair(
        &read(est_path)?,
        &read(ref_path)?,
        opt.steiner_c_ff_per_um,
        &opt.skip,
    )
    .with_context(|| format!("`{spec}`"))
}

/// One line of quality.
fn line(what: &str, q: &Quality) -> String {
    format!(
        "{what}: {} nets  C R2 {:.4} rms {:.4} fF sum {:.4}  R R2 {:.4} rms {:.4} kOhm sum {:.4}",
        q.nets, q.c.0, q.c.1, q.c.2, q.r.0, q.r.1, q.r.2
    )
}

/// Runs the command.
///
/// # Errors
/// An unreadable file, a bad option or a fit that fails.
pub fn run(opt: &Options) -> Result<()> {
    let mut nets = Vec::new();
    for spec in &opt.fit {
        nets.extend(read_pair(spec, opt)?);
    }
    let m = fit(&nets, &opt.r_edges)?;
    println!("{}", line("fit", &quality(&m, &nets)));
    for spec in &opt.validate {
        let v = read_pair(spec, opt)?;
        println!("{}", line(&format!("validate {spec}"), &quality(&m, &v)));
    }
    let mut text = format!(
        "# cargo xtask wire-rc-fit, fitted on: {}\n",
        opt.fit.join(" ")
    );
    text.push_str(&knob_lines(&m));
    print!("{text}");
    std::fs::write(&opt.out, &text).with_context(|| format!("write {}", opt.out.display()))?;
    println!("wrote {}", opt.out.display());
    Ok(())
}

#[cfg(test)]
#[allow(clippy::float_cmp, reason = "hand values in numeric tests")]
mod tests {
    use super::*;

    const HEAD: &str = "*SPEF \"IEEE 1481-1998\"\n*DESIGN \"top\"\n*DATE \"x\"\n*VENDOR \"x\"\n*PROGRAM \"x\"\n*VERSION \"1\"\n*DESIGN_FLOW \"NAME_SCOPE LOCAL\"\n*DIVIDER /\n*DELIMITER :\n*BUS_DELIMITER [ ]\n*T_UNIT 1 NS\n*C_UNIT 1 FF\n*R_UNIT 1 KOHM\n*L_UNIT 1 HENRY\n\n";

    /// A net `name` driven by `u0:X` with `sinks` sinks, one capacitor `c` and one resistor `r`.
    fn net(name: &str, sinks: usize, c: f64, r: f64) -> String {
        let mut s = format!("*D_NET {name} {c}\n*CONN\n*I u0:X O\n");
        for k in 0..sinks {
            let _ = writeln!(s, "*I s{k}:A I");
        }
        let _ = write!(
            s,
            "*CAP\n1 {name}:1 {c}\n*RES\n1 u0:X {name}:1 {r}\n*END\n\n"
        );
        s
    }

    fn parse(text: &str) -> Vec<SpefNet> {
        sc_spef::read(text.as_bytes(), "t.spef").unwrap().0.nets
    }

    /// Nets of lengths and sinks whose reference follows the model exactly.
    fn exact(c: f64, cs: f64, r: f64, rs: f64) -> (Vec<SpefNet>, Vec<SpefNet>) {
        let (mut est, mut refr) = (HEAD.to_owned(), HEAD.to_owned());
        for (i, (len, n)) in [(2.0, 1), (5.0, 3), (12.0, 2), (40.0, 9), (7.0, 1)]
            .iter()
            .enumerate()
        {
            #[allow(clippy::cast_precision_loss, reason = "small counts")]
            let nf = *n as f64;
            est.push_str(&net(&format!("n\\[{i}\\]"), *n, 0.2 * len, 1.0));
            refr.push_str(&net(
                &format!("n[{i}]"),
                *n,
                c * len + cs * nf,
                r * len + rs * nf,
            ));
        }
        (parse(&est), parse(&refr))
    }

    #[test]
    fn an_exact_reference_gives_back_its_terms() {
        let (e, r) = exact(0.17, 0.035, 0.08, 0.04);
        let nets = pair(&e, &r, 0.2, &[]).unwrap();
        assert_eq!(nets.len(), 5);
        // The escaped name of the estimate and the bus bit of the reference are one net.
        assert!((nets[1].len - 5.0).abs() < 1e-12 && nets[1].sinks == 3.0);
        let m = fit(&nets, &[]).unwrap();
        for (got, want) in [
            (m.c, 0.17),
            (m.c_sink, 0.035),
            (m.r.rows[0].rate, 0.08),
            (m.r_sink, 0.04),
        ] {
            assert!((got - want).abs() < 1e-9, "{got} against {want}");
        }
        let q = quality(&m, &nets);
        assert!(q.c.0 > 0.999_999 && q.r.0 > 0.999_999, "{q:?}");
        assert!(knob_lines(&m).contains("SIGNAL_R_KOHM_PER_UM=0.08"));
    }

    #[test]
    fn a_resistance_by_length_is_fitted_through_the_interpolation_of_the_timer() {
        // The reference follows a table: rates 0.2 at the first anchor and 0.1 at the second.
        let (e, _) = exact(0.17, 0.0, 0.1, 0.0);
        let nets0 = pair(&e, &exact(0.17, 0.0, 0.1, 0.0).1, 0.2, &[]).unwrap();
        let a = anchors(&nets0, &[10.0]).unwrap();
        let truth = CTable {
            library: String::new(),
            rows: vec![
                Row {
                    anchor_um: a[0],
                    rate: 0.2,
                },
                Row {
                    anchor_um: a[1],
                    rate: 0.1,
                },
            ],
        };
        let nets: Vec<Net> = nets0
            .iter()
            .map(|n| Net {
                r: truth.rate(n.len) * n.len + 0.03 * n.sinks,
                ..*n
            })
            .collect();
        let m = fit(&nets, &[10.0]).unwrap();
        assert!((m.r.rows[0].rate - 0.2).abs() < 1e-9, "{m:?}");
        assert!((m.r.rows[1].rate - 0.1).abs() < 1e-9, "{m:?}");
        assert!((m.r_sink - 0.03).abs() < 1e-9, "{m:?}");
        let text = knob_lines(&m);
        assert!(text.contains("SIGNAL_R_BY_LENGTH="), "{text}");
        // The rows read back as the knob of the timer.
        let rows: Vec<String> = text
            .lines()
            .find_map(|l| l.strip_prefix("SIGNAL_R_BY_LENGTH="))
            .unwrap()
            .split(',')
            .map(str::to_owned)
            .collect();
        let back = CTable::by_length("k", &rows).unwrap().unwrap();
        assert_eq!(back.rows, m.r.rows);
    }

    #[test]
    fn port_nets_skipped_nets_and_unmatched_nets_are_left_out() {
        let (e, r) = exact(0.17, 0.035, 0.08, 0.04);
        let nets = pair(&e, &r, 0.2, &["n[0]".to_owned()]).unwrap();
        assert_eq!(nets.len(), 4);
        let port = parse(&format!(
            "{HEAD}*D_NET p 1\n*CONN\n*P p I\n*I s:A I\n*CAP\n1 p:1 1\n*END\n\n"
        ));
        let e = pair(&port, &port, 0.2, &[]).unwrap_err();
        assert!(e.to_string().contains("no signal net"), "{e}");
        let e = pair(&port, &port, 0.0, &[]).unwrap_err();
        assert!(e.to_string().contains("above 0"), "{e}");
    }

    #[test]
    fn a_bidirectional_sink_is_a_sink() {
        let both = parse(&format!(
            "{HEAD}{}",
            net("n", 2, 1.0, 1.0).replace("*I s1:A I", "*I s1:A B")
        ));
        let nets = pair(&both, &both, 0.2, &[]).unwrap();
        assert_eq!(nets.len(), 1);
        assert_eq!(nets[0].sinks, 2.0);
    }

    #[test]
    fn two_reference_nets_of_one_name_without_escapes_are_an_error() {
        let (e, _) = exact(0.17, 0.035, 0.08, 0.04);
        // The escaped scalar `n\[0\]` and the bus bit `n[0]` are one name without escapes.
        let twice = parse(&format!(
            "{HEAD}{}{}",
            net("n\\[0\\]", 1, 1.0, 1.0),
            net("n[0]", 1, 1.0, 1.0)
        ));
        let err = pair(&e, &twice, 0.2, &[]).unwrap_err();
        assert!(err.to_string().contains("the name `n[0]`"), "{err}");
    }

    #[test]
    fn a_negative_term_and_an_empty_bin_are_errors() {
        // The reference capacitance falls with the sinks: the stub would be negative.
        let (e, r) = exact(0.3, -0.05, 0.08, 0.04);
        let nets = pair(&e, &r, 0.2, &[]).unwrap();
        let err = fit(&nets, &[]).unwrap_err();
        assert!(err.to_string().contains("negative"), "{err}");
        let (e, r) = exact(0.17, 0.035, 0.08, 0.04);
        let nets = pair(&e, &r, 0.2, &[]).unwrap();
        let err = fit(&nets, &[1000.0]).unwrap_err();
        assert!(err.to_string().contains("bin 1"), "{err}");
    }
}
