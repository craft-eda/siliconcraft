//! The counts that the passes of the Word IR report as metrics, for `elaborate` (`elaborate.*`) and
//! the second instances in the stage `lower` (`lower.*`): one place for the names.

use craft_kernel::Env;
use sc_synth::{Canonicalize, Gvn, ResourceShare, WidthReduce};

/// The part of a metric name that tells the occurrence of a repeatable pass: none for the first,
/// `.<k>` for the k-th, as the metrics of `ff_extract` do, so two entries of one pass never
/// record one name.
fn occurrence_suffix(occurrence: u32) -> String {
    if occurrence == 0 {
        String::new()
    } else {
        format!(".{occurrence}")
    }
}

/// The counts of `width_reduce` under `<prefix>.width_reduce[.<k>].`.
pub(crate) fn width_reduce(env: &mut Env, (prefix, occurrence): (&str, u32), narrow: &WidthReduce) {
    let occ = occurrence_suffix(occurrence);
    let c = &narrow.counts;
    for (name, v) in [
        ("divisions", f64::from(c.stats.divisions)),
        (
            "dividend_bits",
            f64::from(u32::try_from(c.stats.dividend_bits).unwrap_or(u32::MAX)),
        ),
        (
            "bits",
            f64::from(u32::try_from(c.stats.bits).unwrap_or(u32::MAX)),
        ),
        ("visited", f64::from(c.visited)),
        ("cyclic", f64::from(c.cyclic)),
        ("added", f64::from(c.added)),
        ("killed", f64::from(c.killed)),
        ("arith_removed", f64::from(c.arith_removed())),
    ] {
        env.events
            .metric(None, &format!("{prefix}.width_reduce{occ}.{name}"), v);
    }
    for rule in craft_word::NarrowRule::ALL {
        env.events.metric(
            None,
            &format!("{prefix}.width_reduce{occ}.rule.{}", rule.name()),
            f64::from(c.stats.count(*rule)),
        );
    }
}

/// The counts of `gvn` under `<prefix>.gvn.`.
pub(crate) fn gvn(env: &mut Env, (prefix, occurrence): (&str, u32), numbering: &Gvn) {
    let occ = occurrence_suffix(occurrence);
    for (name, v) in [
        ("numbered", numbering.counts.numbered),
        ("merged", numbering.counts.merged),
        ("cyclic", numbering.counts.cyclic),
        ("tree_cuts", numbering.counts.tree_cuts),
    ] {
        env.events
            .metric(None, &format!("{prefix}.gvn{occ}.{name}"), f64::from(v));
    }
}

/// The counts of `canonicalize` under `<prefix>.canonicalize.`.
pub(crate) fn canonicalize(env: &mut Env, (prefix, occurrence): (&str, u32), canon: &Canonicalize) {
    let occ = occurrence_suffix(occurrence);
    let c = &canon.counts;
    for (name, v) in [
        ("arm_over_budget", c.stats.arm_over_budget),
        ("visited", c.stats.visited),
        ("cyclic", c.stats.cyclic),
        ("added", c.added),
        ("killed", c.killed),
        ("arith_removed", c.arith_removed()),
        ("over_budget", u32::from(c.stats.over_budget)),
    ] {
        env.events.metric(
            None,
            &format!("{prefix}.canonicalize{occ}.{name}"),
            f64::from(v),
        );
    }
    for rule in craft_word::Rule::ALL {
        env.events.metric(
            None,
            &format!("{prefix}.canonicalize{occ}.rule.{}", rule.name()),
            f64::from(c.stats.count(*rule)),
        );
    }
}

/// The counts of `resource_share` under `<prefix>.resource_share.`.
pub(crate) fn resource_share(
    env: &mut Env,
    (prefix, occurrence): (&str, u32),
    share: &ResourceShare,
) {
    let occ = occurrence_suffix(occurrence);
    let c = &share.counts;
    for (name, v) in [
        ("candidates", c.candidates),
        ("shared", c.shared),
        ("clusters", c.clusters),
        ("muxes", c.muxes),
        ("proofs", c.proofs),
        ("overlapping", c.overlapping),
        ("open", c.open),
        ("loops", c.loops),
        ("no_gain", c.no_gain),
        ("signed", c.signed),
        ("over_budget", c.over_budget),
    ] {
        env.events.metric(
            None,
            &format!("{prefix}.resource_share{occ}.{name}"),
            f64::from(v),
        );
    }
    env.events.metric(
        None,
        &format!("{prefix}.resource_share{occ}.saved"),
        f64::from(u32::try_from(c.saved.max(0)).unwrap_or(u32::MAX)),
    );
}
