//! Statistics of the ISPD 2005 benchmarks for the Bookshelf masters and the synthetic scale.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::{Context, Result};
use sc_io::bookshelf::{Bookshelf, masters};

use crate::oracle::read_ours;

/// The ISPD 2005 benchmarks.
const BENCHMARKS: [&str; 8] = [
    "adaptec1", "adaptec2", "adaptec3", "adaptec4", "bigblue1", "bigblue2", "bigblue3", "bigblue4",
];

/// The largest denominator searched.
const MAX_DEN: u64 = 1024;
/// A value is a multiple of 1/d when it is this close to one.
const TOL: f64 = 1e-6;
/// How many distinct fractional parts are printed.
const SHOWN: usize = 8;

/// The smallest `d` up to [`MAX_DEN`] with `v * d` a whole number, or `None`.
fn denominator(v: f64) -> Option<u64> {
    (1..=MAX_DEN).find(|&d| {
        #[allow(clippy::cast_precision_loss, reason = "d is at most 1024")]
        let x = v * d as f64;
        (x - x.round()).abs() < TOL
    })
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// What one benchmark gives.
struct Stats {
    nodes: usize,
    masters: usize,
    /// Nodes with a width or height that is not an even whole number.
    odd: usize,
    fractions: BTreeSet<u64>,
    /// The least common multiple of the denominators, or `None` when a value has none.
    lcm: Option<u64>,
}

/// The fractional part of `v` in millionths.
fn frac_micro(v: f64) -> u64 {
    let f = v.abs().fract();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "0 to 1e6"
    )]
    let m = (f * 1e6).round() as u64;
    m
}

fn stats(b: &Bookshelf) -> Result<Stats> {
    let m = masters(b).map_err(|d| anyhow::anyhow!("masters: {}", d[0].message))?;
    let mut fractions = BTreeSet::new();
    let mut lcm = Some(1u64);
    let mut take = |v: f64| {
        fractions.insert(frac_micro(v));
        lcm = match (lcm, denominator(v)) {
            (Some(l), Some(d)) => Some(l / gcd(l, d) * d),
            _ => None,
        };
    };
    for nm in &m.masters {
        take(nm.size.0);
        take(nm.size.1);
        for (_, off) in &nm.pins {
            take(nm.size.0 / 2.0 + off.0);
            take(nm.size.1 / 2.0 + off.1);
        }
    }
    for r in &b.rows {
        take(r.site_width);
        take(r.height);
    }
    Ok(Stats {
        nodes: b.nodes.len(),
        masters: m.masters.len(),
        odd: b
            .nodes
            .iter()
            .filter(|n| {
                [n.size.0, n.size.1]
                    .iter()
                    .any(|v| (v / 2.0).fract() != 0.0)
            })
            .count(),
        fractions,
        lcm,
    })
}

pub fn run() -> Result<()> {
    let data = std::env::var_os("SC_ISPD2005")
        .context("SC_ISPD2005 is not set (run inside `nix develop .#bench`)")?;
    let mut scale = 1u64;
    let mut exact = true;
    for name in BENCHMARKS {
        let b = read_ours(&Path::new(&data).join(name), name)?;
        let s = stats(&b)?;
        #[allow(clippy::cast_precision_loss, reason = "counts below 2^52")]
        let ratio = s.nodes as f64 / s.masters.max(1) as f64;
        let fr: Vec<String> = s
            .fractions
            .iter()
            .take(SHOWN)
            .map(|f| format!("{f}e-6"))
            .collect();
        let more = s.fractions.len().saturating_sub(SHOWN);
        let need = s
            .lcm
            .map_or("none up to 1024".to_owned(), |l| l.to_string());
        println!(
            "{name}: nodes {} masters {} nodes/master {ratio:.2} odd-size nodes {} fractions {{{}}}{} minimal exact scale {need}",
            s.nodes,
            s.masters,
            s.odd,
            fr.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            },
        );
        match s.lcm {
            Some(l) => scale = scale / gcd(scale, l) * l,
            None => exact = false,
        }
    }
    if exact {
        println!("minimal exact scale over all benchmarks: {scale}");
    } else {
        println!("no exact scale up to denominator {MAX_DEN} for some benchmark");
    }
    Ok(())
}
