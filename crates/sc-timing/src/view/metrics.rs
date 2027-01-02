//! The rows of the work of the timer and of the estimator that a repair command records.

use craft_kernel::Env;

use crate::ParaStats;
use crate::incr::IncrStats;
use crate::incr::why::{FullCause, TopoSite};

/// The work of the timer and of the estimator between two records, as the metrics
/// `prefix.<name>` of `round`: deterministic counts, never time.
///
/// The rows of the counters of the causes (`rebuilds_before_read`, the `resolution_hits`,
/// `hit_*` and `specs_*` rows, the `clock_*` rows of the refresh of the clock times, `full_*`
/// by cause and the topology sites) are recorded only when they counted
/// something since the last record: a zero row is a row that is not there. They number about
/// fifty and a repair records them per wave and per sync, so a row of zeros costs the memory
/// of the step's metrics buffer for nothing.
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
    // The counters of the causes: a row only for a record that counted one.
    let causes = cause_rows(was, is);
    let counted = causes.into_iter().filter(|&(_, old, new)| new > old);
    for (name, old, new) in rows.into_iter().chain(counted) {
        #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
        let v = new.saturating_sub(old) as f64;
        env.events
            .metric(Some(round), &format!("{prefix}.{name}"), v);
    }
}

/// The counters of the causes of two records: name, count before, count after.
fn cause_rows<'a>(was: &IncrStats, is: &IncrStats) -> Vec<(&'a str, u64, u64)> {
    let mut causes: Vec<(&str, u64, u64)> = Vec::with_capacity(48);
    causes.extend([
        (
            "rebuilds_before_read",
            was.rebuilds_before_read,
            is.rebuilds_before_read,
        ),
        ("resolution_hits", was.resolution_hits, is.resolution_hits),
        ("clock_refreshes", was.clock_refreshes, is.clock_refreshes),
        ("clock_marks", was.clock_marks, is.clock_marks),
        ("clock_insertion", was.clock_insertion, is.clock_insertion),
        ("hit_by_names", was.hit_by_names, is.hit_by_names),
        ("hit_by_gone", was.hit_by_gone, is.hit_by_gone),
        (
            "hit_by_net_found",
            was.hit_by_net_found,
            is.hit_by_net_found,
        ),
        ("hit_by_net_read", was.hit_by_net_read, is.hit_by_net_read),
        ("hit_by_anchor", was.hit_by_anchor, is.hit_by_anchor),
        (
            "specs_keyed_evaluated",
            was.specs_keyed_evaluated,
            is.specs_keyed_evaluated,
        ),
        ("specs_replayed", was.specs_replayed, is.specs_replayed),
        ("specs_unkeyed", was.specs_unkeyed, is.specs_unkeyed),
        ("specs_hier", was.specs_hier, is.specs_hier),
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
        causes.push((c.name(), was.full_by_cause[i], is.full_by_cause[i]));
    }
    for site in TopoSite::ALL {
        let i = site as usize;
        causes.push((site.name(), was.topology_sites[i], is.topology_sites[i]));
    }
    causes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows_of(seen: &(IncrStats, ParaStats), now: &(IncrStats, ParaStats)) -> Vec<(String, f64)> {
        let mut env = Env::default();
        record_rows(&mut env, "p", 3, seen, now);
        let (_, metrics) = env.events.take_sorted();
        metrics.into_iter().map(|m| (m.name, m.value)).collect()
    }

    /// The rows of the work are always there; a row of a cause is there only when it counted,
    /// with the count of the record, and a repeat of the same counts records none.
    #[test]
    fn a_cause_row_is_recorded_only_when_it_counted() {
        let (zero, mut now) = (zero_pair(), zero_pair());
        now.0.rebuilds += 2;
        now.0.full_by_cause[FullCause::NetEdit as usize] += 3;
        now.0.topology_sites[TopoSite::TiedFlip as usize] += 1;
        now.0.resolution_hits += 1;
        let rows = rows_of(&zero, &now);
        let get = |n: &str| rows.iter().find(|r| r.0 == format!("p.{n}")).map(|r| r.1);
        assert_eq!(get("rebuilds"), Some(2.0), "{rows:?}");
        assert_eq!(get("syncs_current"), Some(0.0), "{rows:?}");
        assert_eq!(get(FullCause::NetEdit.name()), Some(3.0), "{rows:?}");
        assert_eq!(get(TopoSite::TiedFlip.name()), Some(1.0), "{rows:?}");
        assert_eq!(get("resolution_hits"), Some(1.0), "{rows:?}");
        for (name, _) in &rows {
            assert_ne!(name, &format!("p.{}", FullCause::TagSlot.name()));
            assert_ne!(name, "p.hit_shape_equal");
        }
        let base = rows_of(&zero, &zero);
        assert!(base.len() >= 20, "the rows of the work: {base:?}");
        assert!(base.iter().all(|r| r.1 == 0.0), "{base:?}");
        assert_eq!(rows.len(), base.len() + 3, "{rows:?}");
        let again = rows_of(&now, &now);
        assert_eq!(
            again.len(),
            base.len(),
            "only the rows of the work: {again:?}"
        );
        assert!(again.iter().all(|r| r.1 == 0.0), "{again:?}");
    }

    fn zero_pair() -> (IncrStats, ParaStats) {
        (IncrStats::default(), ParaStats::default())
    }
}
