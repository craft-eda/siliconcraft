//! The rows of the work of the timer and of the estimator that a repair command records.

use sc_kernel::Env;

use crate::ParaStats;
use crate::incr::IncrStats;

/// The work of the timer and of the estimator between two records, as the metrics
/// `prefix.<name>` of `round`: deterministic counts, never time.
pub fn record_rows(
    env: &mut Env,
    prefix: &str,
    round: u32,
    seen: &(IncrStats, ParaStats),
    now: &(IncrStats, ParaStats),
) {
    let (was, is) = (&seen.0, &now.0);
    let (para_was, para_is) = (&seen.1, &now.1);
    let rows = [
        ("syncs_current", was.syncs_current, is.syncs_current),
        ("rebuilds", was.rebuilds, is.rebuilds),
        ("rebuilds_no_log", was.rebuilds_no_log, is.rebuilds_no_log),
        (
            "rebuilds_library",
            was.rebuilds_library,
            is.rebuilds_library,
        ),
        (
            "rebuilds_constraints",
            was.rebuilds_constraints,
            is.rebuilds_constraints,
        ),
        (
            "rebuilds_topology",
            was.rebuilds_topology,
            is.rebuilds_topology,
        ),
        (
            "rebuilds_constants",
            was.rebuilds_constants,
            is.rebuilds_constants,
        ),
        (
            "rebuilds_clock_network",
            was.rebuilds_clock_network,
            is.rebuilds_clock_network,
        ),
        (
            "rebuilds_resolution",
            was.rebuilds_resolution,
            is.rebuilds_resolution,
        ),
        ("renumbers", was.renumbers, is.renumbers),
        ("topology_patched", was.topology, is.topology),
        ("ports_patched", was.ports_patched, is.ports_patched),
        ("tag_changes", was.tag_changes, is.tag_changes),
        ("forward", was.forward, is.forward),
        ("arrival_only", was.arrival_only, is.arrival_only),
        ("backward", was.backward, is.backward),
        ("latch_fast", was.latch_fast, is.latch_fast),
        ("latch_fallback", was.latch_fallback, is.latch_fallback),
        ("nets_rebuilt", para_was.nets_rebuilt, para_is.nets_rebuilt),
        ("nets_reused", para_was.nets_reused, para_is.nets_reused),
    ];
    for (name, old, new) in rows {
        #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
        let v = new.saturating_sub(old) as f64;
        env.events
            .metric(Some(round), &format!("{prefix}.{name}"), v);
    }
}
