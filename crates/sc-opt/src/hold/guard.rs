//! The guard of the hold repair: the endpoints a round must not harm, the timer reads that
//! judge a round, and the check of the ripple knob.

use craft_api::diag::Diagnostic;
use sc_timing::TimingReady;
use sc_timing::types::El;

use super::report::Fp;

/// The endpoints below zero with their slack, by a key of the pin or port that survives a
/// renumbering of the timer's endpoints (the guards compare lists of different moments, and
/// buffers change the order of the endpoints).
#[must_use]
pub fn violators(tr: TimingReady<'_>, el: El) -> Vec<(usize, f64)> {
    let t = tr.timer();
    tr.violating_endpoints(el)
        .into_iter()
        .map(|(ei, s)| {
            let key = t
                .vertex_key(t.endpoints()[ei].vertex)
                .map_or(usize::MAX - ei, |k| k as usize);
            (key, s)
        })
        .collect()
}

/// The endpoints with a hold violation at the start of the command, by the key of
/// [`violators`], with their slack. An endpoint that is not here had a slack of zero or more (or none): its floor is
/// zero, so only the violators are read, which costs their number.
#[must_use]
pub fn hold_base(violating: &[(usize, f64)]) -> Vec<(usize, f64)> {
    let mut base = violating.to_vec();
    base.sort_by_key(|&(i, _)| i);
    base
}

/// The endpoints that hold judges: those whose hold slack is below zero and below their slack at
/// the start of the command (a new violation, or a worse one). A violation that is not worse
/// than at the start, and a positive slack that stays positive, never count.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HoldHarm {
    /// The endpoints that got worse.
    pub endpoints: u64,
    /// The lowest hold slack among them in ps.
    pub worst_ps: Option<f64>,
}

/// The endpoints of `now` (index, slack) that are harmed against `base`: below their floor by
/// more than `ripple` ps (`opt.repair_timing.ripple_ps`, 0 is strict).
#[must_use]
pub fn hold_harm(base: &[(usize, f64)], now: &[(usize, f64)], ripple: f64) -> HoldHarm {
    let mut h = HoldHarm::default();
    for &(i, s) in now {
        let floor = base
            .binary_search_by_key(&i, |&(j, _)| j)
            .map_or(0.0, |k| base[k].1.min(0.0));
        if s + ripple < floor {
            h.endpoints += 1;
            h.worst_ps = Some(h.worst_ps.map_or(s, |w| w.min(s)));
        }
    }
    h
}

/// The figures of the timer and the endpoints below the margin, worst first.
pub fn read_figures(
    tr: TimingReady<'_>,
    margin: f64,
) -> Result<(Fp, Vec<(usize, f64)>), Diagnostic> {
    let (f, below) = tr.slack_figures(margin)?;
    Ok((
        Fp {
            wns: f.wns,
            tns: f.tns,
            violating: f.violating,
            hold_wns: f.hold_wns,
            hold_tns: f.hold_tns,
        },
        below,
    ))
}

/// `opt.repair_timing.ripple_ps`, refused when negative.
pub fn check_ripple(v: f64) -> Result<f64, Diagnostic> {
    if (v < 0.0 && !crate::hooks::armed(crate::hooks::HoldFault::NegativeRippleOk)) || v.is_nan() {
        return Err(Diagnostic::new(
            crate::codes::NEGATIVE_RIPPLE,
            format!("`opt.repair_timing.ripple_ps` is {v}: give 0 or more"),
        ));
    }
    Ok(v)
}

/// The bins of the slack of the committed design for the check `el`, without a sweep of the
/// endpoints.
#[must_use]
pub fn bins_of(tr: TimingReady<'_>, el: El) -> [f64; 5] {
    tr.slack_bins(el)
}

/// A counter of round `round` of the command as the metric `opt.repair_timing.<name>`.
pub fn count(cx: &mut craft_kernel::Cx<'_>, round: u32, name: &str, v: u64) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    cx.env
        .events
        .metric(Some(round), &format!("opt.repair_timing.{name}"), v as f64);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hold_judges_endpoints_that_got_worse_below_zero() {
        // Endpoint 0 violates at the start; 1 had slack, 2 was not timed (neither is listed).
        let base = hold_base(&[(3, -1.0), (0, -5.0)]);
        assert_eq!(base, vec![(0, -5.0), (3, -1.0)]);
        // Nothing changed, or better: no harm, whatever the violation at the start.
        assert_eq!(
            hold_harm(&base, &[(0, -5.0), (3, -1.0)], 0.0),
            HoldHarm::default()
        );
        assert_eq!(hold_harm(&base, &[(0, -2.0)], 0.0), HoldHarm::default());
        assert_eq!(hold_harm(&base, &[], 0.0), HoldHarm::default());
        // A new violation (1, 2, 4), a worse violation (0): harm, worst first.
        let h = hold_harm(&base, &[(0, -5.5), (1, -0.5), (2, -1.0), (4, -0.2)], 0.0);
        assert_eq!(h.endpoints, 4);
        assert_eq!(h.worst_ps, Some(-5.5));
        // The smallest step is harm: no tolerance.
        let step = -5.0 - f64::EPSILON * 8.0;
        assert_eq!(hold_harm(&base, &[(0, step)], 0.0).endpoints, 1);
        // A violation that is not worse than at the start is no harm, in any order of the list.
        assert_eq!(
            hold_harm(&base, &[(3, -1.0), (0, -5.0)], 0.0),
            HoldHarm::default()
        );
    }
}
