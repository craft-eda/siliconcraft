//! The rows of the work of the timer and of the estimator that a repair command records.

use sc_kernel::Env;

use crate::ParaStats;
use crate::incr::IncrStats;
use crate::incr::why::{FullCause, TopoSite};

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
        (
            "resolution_patched",
            was.resolution_patched,
            is.resolution_patched,
        ),
        ("patch_marks", was.patch_marks, is.patch_marks),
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
    let mut rows: Vec<(&str, u64, u64)> = rows.to_vec();
    rows.extend([
        (
            "rebuilds_before_read",
            was.rebuilds_before_read,
            is.rebuilds_before_read,
        ),
        ("resolution_hits", was.resolution_hits, is.resolution_hits),
        ("hit_shape_equal", was.hit_shape_equal, is.hit_shape_equal),
        (
            "hit_clocks_equal",
            was.hit_clocks_equal,
            is.hit_clocks_equal,
        ),
        ("hit_ports_equal", was.hit_ports_equal, is.hit_ports_equal),
        ("hit_case_equal", was.hit_case_equal, is.hit_case_equal),
        ("hit_diff_fresh", was.hit_diff_fresh, is.hit_diff_fresh),
        (
            "hit_diff_existing",
            was.hit_diff_existing,
            is.hit_diff_existing,
        ),
        (
            "hit_existing_slotted",
            was.hit_existing_slotted,
            is.hit_existing_slotted,
        ),
    ]);
    for c in FullCause::ALL {
        let i = c as usize;
        rows.push((c.name(), was.full_by_cause[i], is.full_by_cause[i]));
    }
    for site in TopoSite::ALL {
        let i = site as usize;
        rows.push((site.name(), was.topology_sites[i], is.topology_sites[i]));
    }
    for (name, old, new) in rows {
        #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
        let v = new.saturating_sub(old) as f64;
        env.events
            .metric(Some(round), &format!("{prefix}.{name}"), v);
    }
}
