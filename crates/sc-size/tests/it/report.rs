//! The error of both models against the tables over the whole sky130 library, printed. Ignored:
//! run with `--run-ignored only --no-capture` to see the table the design page quotes.
#![allow(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "test code"
)]

use sc_size::{Group, Model, TableErrors};

use crate::common::{groups, masters, members};
use crate::envelope::default_max;

fn stats(v: &mut [f64]) -> String {
    v.sort_by(f64::total_cmp);
    let q = |p: f64| v[((p * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1];
    format!(
        "n {:>7} min {:>9.3} p5 {:>8.3} median {:>8.3} p95 {:>8.3} max {:>9.3}",
        v.len(),
        v[0],
        q(0.05),
        q(0.5),
        q(0.95),
        v[v.len() - 1]
    )
}

#[test]
#[ignore = "a report"]
fn library_fit_report() {
    let all = groups();
    let built: Vec<Option<Group>> = all
        .iter()
        .map(|ids| Group::build(&members(&masters(ids)), default_max()).ok())
        .collect();
    eprintln!(
        "built {} of {} groups",
        built.iter().flatten().count(),
        all.len()
    );
    for m in Model::ALL {
        let mut e = TableErrors::default();
        for g in built.iter().flatten() {
            let t = &g.table_err[m.idx()];
            e.delay_ps.extend_from_slice(&t.delay_ps);
            e.delay_rel.extend_from_slice(&t.delay_rel);
            e.slew_ps.extend_from_slice(&t.slew_ps);
            e.slew_rel.extend_from_slice(&t.slew_rel);
        }
        eprintln!(
            "REPORT {} delay ps       {}",
            m.name(),
            stats(&mut e.delay_ps)
        );
        eprintln!(
            "REPORT {} delay relative {}",
            m.name(),
            stats(&mut e.delay_rel)
        );
        eprintln!(
            "REPORT {} slew ps        {}",
            m.name(),
            stats(&mut e.slew_ps)
        );
        eprintln!(
            "REPORT {} slew relative  {}",
            m.name(),
            stats(&mut e.slew_rel)
        );
    }
    let pieces: usize = built
        .iter()
        .flatten()
        .flat_map(|g| &g.arcs)
        .flat_map(|a| a.edge.iter().flatten())
        .map(|e| e.delay[0].w.len() + e.slew[0].w.len())
        .sum();
    let edges: usize = built
        .iter()
        .flatten()
        .flat_map(|g| &g.arcs)
        .map(|a| a.edge.iter().flatten().count())
        .sum();
    eprintln!(
        "REPORT env pieces per edge (delay + slew) {:.1}",
        pieces as f64 / edges as f64
    );
}
