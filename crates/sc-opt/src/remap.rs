//! The remap of a netlist against the timer: the slack the downsizing moves of a pass have
//! taken ([`SlackBudget`], [`downsize_fits`]) and the gates a `set_dont_touch` mark takes out of
//! a remap ([`exclude_marked`]).

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_core::id::InstId;
use sc_kernel::Job;
use sc_synth::rewrite::EngineState;
use sc_timing::{El, Timing};

/// The cone of a move that [`downsize_fits`] follows, in vertices.
const CONE_LIMIT: u32 = 100_000;

/// The codes of a move that the timer cannot judge: the move is refused, the run goes on.
const UNJUDGEABLE: [&str; 7] = [
    "TIM0604", "TIM0605", "TIM0606", "TIM0607", "TIM0611", "TIM0612", "TIM0806",
];

/// The change of the setup slack that the downsizing moves of a pass have taken so far, by
/// scenario and endpoint vertex and by edge: a move may use what is left of an endpoint's
/// slack after them (their losses are added, which is the bound when the moves share a path).
#[derive(Debug, Default)]
pub struct SlackBudget {
    used: BTreeMap<(u16, u32), [f64; 2]>,
}

/// Judges the downsizing of `inst` to `to` against the slack that is left: the cone of the
/// move ([`sc_timing::Timer::evaluate`], in each scenario) must keep every endpoint it reaches met, or
/// no worse than it is when it is not met, counting the changes of the moves `budget` already holds.
/// A move that passes is added to `budget`; the timer is not changed (nothing is
/// committed). A move the timer cannot judge (another shape, a cone cut at the limit) is
/// refused. Work: the cone of the move, never the design.
///
/// # Errors
/// The errors of the timer other than those that make a move unjudgeable; `KRN0002` and
/// `KRN0003` from the job.
///
/// Serial: `Timer::evaluate` takes `&mut Timer` (it writes the cone into the timer and
/// puts it back), so one timer judges one move at a time, and the budget makes the answer of
/// a move depend on the moves accepted before it.
pub fn downsize_fits(
    timing: &mut Timing,
    place: &dyn sc_db::PlacementView,
    inst: InstId,
    to: sc_core::id::LibCellId,
    budget: &mut SlackBudget,
    job: &Job,
) -> Result<bool, Diagnostic> {
    let mv = sc_timing::Move::Resize { inst, to };
    let mut added: Vec<((u16, u32), [f64; 2])> = Vec::new();
    for sc in timing.scenarios() {
        let delta = match timing.timer_mut().evaluate(
            &mv,
            sc,
            CONE_LIMIT,
            place,
            &mut sc_timing::Estimator::new(),
            job,
        ) {
            Ok(d) => d,
            Err(e) if UNJUDGEABLE.contains(&e.code().as_str()) => return Ok(false),
            Err(e) => return Err(e),
        };
        if delta.truncated {
            return Ok(false);
        }
        for &(v, [dr, df]) in &delta.endpoints {
            let Some(old) = timing.timer_mut().slack(v, sc, El::Late)? else {
                continue;
            };
            let used = budget.used.get(&(sc.0, v.0)).copied().unwrap_or([0.0; 2]);
            let (r, f) = (old[0] + used[0] + dr, old[1] + used[1] + df);
            // An endpoint that is met stays met; one that is not stays as bad as it is,
            // never worse (its worst path is another one). An infinite old slack (no
            // constraint) never refuses a move.
            if r < old[0].min(0.0) || f < old[1].min(0.0) {
                return Ok(false);
            }
            // Only a loss is taken: a gain on one path is no slack for another.
            added.push(((sc.0, v.0), [dr.min(0.0), df.min(0.0)]));
        }
    }
    for (k, [dr, df]) in added {
        let u = budget.used.entry(k).or_insert([0.0; 2]);
        u[0] += dr;
        u[1] += df;
    }
    Ok(true)
}

/// Takes the gates out of `st` that `dont_touch` marks, or that have a pin on a marked net: a
/// region never holds them, so a marked net stays a leaf net and nothing replaces a marked
/// instance. Returns the objects that stopped the remap. One pass over the pins of the
/// design, once per command, and only when a net is marked.
pub fn exclude_marked(
    st: &mut EngineState,
    d: &sc_db::Design,
    dt: &sc_db::dont_touch::DontTouch,
) -> crate::Blocked {
    use crate::{Blocked, Fix, Object};
    let mut blocked = Blocked::default();
    if dt.is_empty() {
        return blocked;
    }
    let mut hit: BTreeSet<InstId> = BTreeSet::new();
    if dt.nets().next().is_some() {
        for p in 0..d.pins.len() {
            if let Some(n) = *d.pins.net.get(p)
                && dt.net(n)
            {
                let inst = *d.pins.inst.get(p);
                if st.is_gate(inst) {
                    hit.insert(inst);
                    blocked.add(Object::Net(n), Fix::Remap);
                }
            }
        }
    }
    for i in dt.insts() {
        if st.is_gate(i) {
            hit.insert(i);
            blocked.add(Object::Inst(i), Fix::Remap);
        }
    }
    let hit: Vec<InstId> = hit.into_iter().collect();
    st.exclude(d, &hit);
    blocked
}
