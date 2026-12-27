//! `cargo xtask wire-rc-fit`: the wire capacitance of signal nets fitted per net to a
//! reference, by least squares on the wire part only, as values of the wire knobs.
//!
//! Each result is a pair of SPEF files of one placed design: our estimate (`io.write_spef` with
//! Steiner wires, a flat capacitance `--steiner-c-ff-per-um`, no kit table and no sink stub), which
//! gives the Steiner length of each net (its wire capacitance over the flat rate) and its sinks,
//! and the reference (an estimate of another tool or an extraction of the routed design), which
//! gives the wire capacitance (every capacitor of the net, to ground and coupling; pin
//! capacitances are not in a SPEF). Nets are matched by name with the escapes removed. Nets with
//! a port, nets named by `--skip` (the clock nets) and nets of zero length or no sink are left
//! out.
//!
//! The model is the one of the timer (`sc_timing::wire`): per net of Steiner length `L` and `n`
//! sinks, `C = c L + c_sink n`. The fit is linear in the rate and the stub term, so least
//! squares gives them directly. It prints R2 and the RMS error per net of the fit and, with the
//! model frozen, of each `--validate` result, and writes the knob values as lines `NAME=VALUE`.
//! The resistance of signal wires is not fitted: the timer computes it per segment from the
//! layers of the library.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;
use sc_spef::{SpefConn, SpefDir, SpefNet};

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
    /// A net to leave out (a clock net); once per net.
    #[arg(long = "skip", value_name = "NET")]
    pub skip: Vec<String>,
    /// The file of the knob values to write.
    #[arg(long)]
    pub out: PathBuf,
}

/// One net of a result: Steiner length in um, sinks and reference wire capacitance in fF.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Net {
    /// Steiner length in um.
    pub len: f64,
    /// Sinks.
    pub sinks: f64,
    /// Reference wire capacitance in fF.
    pub c: f64,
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
}

impl Model {
    /// The wire capacitance of `n`.
    #[must_use]
    pub fn predict(&self, n: &Net) -> f64 {
        self.c * n.len + self.c_sink * n.sinks
    }
}

/// Fits the model on `nets`.
///
/// # Errors
/// A singular system or a negative value (no knob takes one).
pub fn fit(nets: &[Net]) -> Result<Model> {
    let rows: Vec<Vec<f64>> = nets.iter().map(|n| vec![n.len, n.sinks]).collect();
    let y: Vec<f64> = nets.iter().map(|n| n.c).collect();
    let coef = crate::lstsq::lstsq(&rows, &y).context("the capacitance fit is singular")?;
    let m = Model {
        c: coef[0],
        c_sink: coef[1],
    };
    if m.c < 0.0 || m.c_sink < 0.0 {
        bail!("a fitted value is negative, which no knob takes: {m:?}");
    }
    Ok(m)
}

/// The quality of a model on nets: R2 and RMS error per net of the capacitance, and the sum of
/// the model over the sum of the reference.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    /// Nets.
    pub nets: usize,
    /// R2, RMS error in fF and sum ratio of the capacitance.
    pub c: (f64, f64, f64),
}

/// The quality of `m` on `nets`.
#[must_use]
pub fn quality(m: &Model, nets: &[Net]) -> Quality {
    #[allow(clippy::cast_precision_loss, reason = "a count of nets")]
    let count = nets.len().max(1) as f64;
    let mean = nets.iter().map(|n| n.c).sum::<f64>() / count;
    let (mut ss, mut st, mut sp, mut sy) = (0.0, 0.0, 0.0, 0.0);
    for n in nets {
        let (y, p) = (n.c, m.predict(n));
        ss += (y - p) * (y - p);
        st += (y - mean) * (y - mean);
        sp += p;
        sy += y;
    }
    let r2 = if st > 0.0 { 1.0 - ss / st } else { f64::NAN };
    Quality {
        nets: nets.len(),
        c: (r2, (ss / count).sqrt(), sp / sy),
    }
}

/// The knob values of `m` as lines `NAME=VALUE`, the names of the site file of the wire RC.
#[must_use]
pub fn knob_lines(m: &Model) -> String {
    format!(
        "SIGNAL_C_FF_PER_UM={}\nSIGNAL_C_SINK_FF={}\n",
        m.c, m.c_sink
    )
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
        "{what}: {} nets  C R2 {:.4} rms {:.4} fF sum {:.4}",
        q.nets, q.c.0, q.c.1, q.c.2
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
    let m = fit(&nets)?;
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
    use std::fmt::Write as _;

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
    fn exact(c: f64, cs: f64) -> (Vec<SpefNet>, Vec<SpefNet>) {
        let (mut est, mut refr) = (HEAD.to_owned(), HEAD.to_owned());
        for (i, (len, n)) in [(2.0, 1), (5.0, 3), (12.0, 2), (40.0, 9), (7.0, 1)]
            .iter()
            .enumerate()
        {
            #[allow(clippy::cast_precision_loss, reason = "small counts")]
            let nf = *n as f64;
            est.push_str(&net(&format!("n\\[{i}\\]"), *n, 0.2 * len, 1.0));
            refr.push_str(&net(&format!("n[{i}]"), *n, c * len + cs * nf, 1.0));
        }
        (parse(&est), parse(&refr))
    }

    #[test]
    fn an_exact_reference_gives_back_its_terms() {
        let (e, r) = exact(0.17, 0.035);
        let nets = pair(&e, &r, 0.2, &[]).unwrap();
        assert_eq!(nets.len(), 5);
        // The escaped name of the estimate and the bus bit of the reference are one net.
        assert!((nets[1].len - 5.0).abs() < 1e-12 && nets[1].sinks == 3.0);
        let m = fit(&nets).unwrap();
        for (got, want) in [(m.c, 0.17), (m.c_sink, 0.035)] {
            assert!((got - want).abs() < 1e-9, "{got} against {want}");
        }
        let q = quality(&m, &nets);
        assert!(q.c.0 > 0.999_999, "{q:?}");
        assert!((q.c.2 - 1.0).abs() < 1e-9, "{q:?}");
        let text = knob_lines(&m);
        assert!(text.starts_with("SIGNAL_C_FF_PER_UM="), "{text}");
        assert!(text.contains("\nSIGNAL_C_SINK_FF="), "{text}");
        assert_eq!(text.lines().count(), 2, "{text}");
    }

    #[test]
    fn port_nets_skipped_nets_and_unmatched_nets_are_left_out() {
        let (e, r) = exact(0.17, 0.035);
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
        let (e, _) = exact(0.17, 0.035);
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
    fn a_negative_term_is_an_error() {
        // The reference capacitance falls with the sinks: the stub would be negative.
        let (e, r) = exact(0.3, -0.05);
        let nets = pair(&e, &r, 0.2, &[]).unwrap();
        let err = fit(&nets).unwrap_err();
        assert!(err.to_string().contains("negative"), "{err}");
    }
}
