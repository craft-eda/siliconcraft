//! The order of the evaluation and the solution of the cyclic parts.
//!
//! The graph of the nets has an arc from every net a net reads to the net. The reads of the
//! same cycle (the inputs of a combinational cell, the clock, enable and test enable of a clock
//! gate, the clock net of a register) are forward arcs; the reads of the data and next-state
//! nets of a register are back arcs. Strongly connected components of the whole graph
//! (`sc_kernel::cyclic_components`) hold the feedback through registers; the condensation is
//! acyclic and its levels give the order of evaluation:
//!
//! - A net on no cycle is evaluated once, after every net it reads.
//! - A component is solved by sweeps over its nets in the order of their forward levels, so a
//!   same-cycle read sees the value of the current sweep (Gauss-Seidel along the forward
//!   arcs), and a back read always sees the value of the previous sweep (Jacobi): never a value
//!   written in the same sweep. A sweep evaluates a net only when an input changed by more
//!   than [`EVENT_TOLERANCE`] since the net was last evaluated (the first sweep evaluates all),
//!   so the work follows the change.
//! - The sweeps stop when no net is left to evaluate, or when the error estimate `change *
//!   r / (1 - r)` is at most [`TOLERANCE`], with `change` the largest change of the sweep and
//!   `r` the ratio of the last two (a geometric tail of ratio `r` adds up to that, Picard
//!   iteration). A component that is not settled after `power.max_passes` sweeps is `PWR0004`
//!   with its size and the estimate.
//!
//! The condensation runs with `sc_kernel::run_waves`: the items of a level are the nets on no
//! cycle and the components, cut by cost into chunks that run in parallel. A component whose
//! cost is at least a chunk runs each sweep itself as waves over its forward levels, in
//! parallel; a smaller one runs its sweeps on the thread of its chunk. The result does not
//! depend on the thread count: each read is of a value fixed before its level, a chunk, a wave
//! or a sweep, and the appends are in order.
//!
//! Serial: the search for the components (`sc_kernel::tarjan` on the trimmed core, inherently
//! ordered), the numbering of the members of the components (the same size), and the append of
//! each chunk (a copy of its values). The sweeps of a small component are serial inside it,
//! bounded by the cost of a chunk, and many of them run side by side.

use sc_kernel::{Job, Levels, WaveStats, Waves, run_waves};

use crate::activity::{Activity, SolveStats, TOLERANCE};
use crate::rules::{Local, Model, NONE, Rd, change};

/// A net whose input changed by less than this is not evaluated again: a sixteenth of the
/// tolerance of the stop test (a data constant: the changes left out of the sweeps stay small
/// against it for a contraction below 0.9).
pub(crate) const EVENT_TOLERANCE: f64 = TOLERANCE / 16.0;

/// The sweeps a component is expected to need, for the cost of its chunk.
pub(crate) const SWEEPS_GUESS: u32 = 4;

/// The components of the whole graph.
pub(crate) struct Comps {
    /// The component of each net, `NONE` for a net on no cycle.
    pub comp: Vec<u32>,
    /// The nets of each component by forward level, then by index.
    pub members: Vec<Vec<u32>>,
    /// The position of a net in its component.
    pub pos: Vec<u32>,
    /// The cost of a component: its nets for the expected sweeps.
    pub cost: Vec<u32>,
    /// The forward level of each net.
    pub fwd: Vec<u32>,
}

pub(crate) struct Params {
    pub max_sweeps: usize,
    pub dscale: f64,
    pub chunk_cost: u64,
}

/// What one component did.
#[derive(Clone, Copy)]
struct CompStat {
    size: u32,
    sweeps: u32,
    evals: u64,
    residual: f64,
    settled: bool,
}

/// The chunk output: the activities of the nets of the chunk in the order of its items (a net
/// on no cycle, or the members of a component), and what the components did.
struct Out {
    acts: Vec<Activity>,
    comps: Vec<CompStat>,
    nets: u64,
}

/// The state of the evaluation.
struct Run {
    acts: Vec<Activity>,
    stats: SolveStats,
    worst: Option<(f64, u32, u32)>,
}

/// The result: the activities, what was done, and the worst unsettled component (its
/// residual, size and sweeps).
pub(crate) struct Solved {
    pub acts: Vec<Activity>,
    pub stats: SolveStats,
    pub worst: Option<(f64, u32, u32)>,
}

struct Cx<'a> {
    model: &'a Model,
    comps: &'a Comps,
    p: &'a Params,
    job: &'a Job,
}

/// The state of the sweeps of one component.
struct CState {
    cur: Vec<Activity>,
    prev: Vec<Activity>,
    /// The last finished sweep in which a net changed by more than [`EVENT_TOLERANCE`], 0 for
    /// never. A register input is tested against it: a sweep never sees the changes of its own
    /// sweep there, whichever chunk made them first.
    chg: Vec<u32>,
    /// The sweep in which a net last changed by more than [`EVENT_TOLERANCE`]; the same-cycle
    /// reads of nets of earlier waves of this sweep are tested against it.
    now: Vec<u32>,
    change: f64,
    signalled: bool,
    touched: Vec<u32>,
    evals: u64,
}

impl CState {
    fn apply(&mut self, i: usize, a: Activity, sweep: u32, dscale: f64) {
        let ch = change(&self.cur[i], &a, dscale);
        self.cur[i] = a;
        if ch > EVENT_TOLERANCE {
            self.now[i] = sweep;
            self.signalled = true;
        }
        if ch > self.change {
            self.change = ch;
        }
        self.touched.push(u32::try_from(i).unwrap_or(NONE));
        self.evals += 1;
    }
}

impl Cx<'_> {
    /// Member `i` of component `c` in sweep `sweep`: its new activity, or `None` when none of
    /// its inputs changed since it was last evaluated.
    fn step(
        &self,
        acts: &[Activity],
        c: usize,
        st: &CState,
        i: usize,
        sweep: u32,
    ) -> Option<Activity> {
        let comps = self.comps;
        let net = comps.members[c][i];
        let cid = u32::try_from(c).unwrap_or(NONE);
        if sweep > 1 {
            let mut hit = false;
            self.model.event_reads(net, |m, back| {
                if comps.comp[m as usize] == cid {
                    let j = comps.pos[m as usize] as usize;
                    // A same-cycle input changed in this sweep, or a register input in the
                    // last one (it was read before the change, or not at all).
                    if (!back && st.now[j] == sweep) || (back && st.chg[j] + 1 == sweep) {
                        hit = true;
                    }
                }
            });
            if !hit {
                return None;
            }
        }
        let rd = Rd {
            acts,
            local: Some(Local {
                comp: cid,
                comp_of: &comps.comp,
                pos: &comps.pos,
                cur: &st.cur,
                prev: &st.prev,
            }),
        };
        Some(self.model.eval(&rd, net))
    }

    fn solve_comp(&self, acts: &[Activity], c: usize) -> (Vec<Activity>, CompStat) {
        let members = &self.comps.members[c];
        let m = members.len();
        let cur: Vec<Activity> = members.iter().map(|&n| acts[n as usize]).collect();
        let mut st = CState {
            prev: cur.clone(),
            cur,
            chg: vec![0; m],
            now: vec![0; m],
            change: 0.0,
            signalled: false,
            touched: Vec::new(),
            evals: 0,
        };
        let big = u64::from(self.comps.cost[c]) >= self.p.chunk_cost;
        let waves = big.then(|| self.local_waves(members));
        let dscale = self.p.dscale;
        let mut stat = CompStat {
            size: u32::try_from(m).unwrap_or(u32::MAX),
            sweeps: 0,
            evals: 0,
            residual: 0.0,
            settled: false,
        };
        let mut last = 0.0_f64;
        for sweep in 1..=u32::try_from(self.p.max_sweeps).unwrap_or(u32::MAX) {
            st.change = 0.0;
            st.signalled = false;
            st.touched.clear();
            let before = st.evals;
            if let Some(w) = &waves {
                run_waves(
                    w,
                    &mut st,
                    self.p.chunk_cost,
                    |_, i| self.model.cost(members[i as usize]),
                    |s, chunk| -> Vec<Option<Activity>> {
                        chunk
                            .iter()
                            .map(|&i| self.step(acts, c, s, i as usize, sweep))
                            .collect()
                    },
                    |s, chunk, out| {
                        for (&i, o) in chunk.iter().zip(out) {
                            if let Some(a) = o {
                                s.apply(i as usize, a, sweep, dscale);
                            }
                        }
                    },
                );
            } else {
                for i in 0..m {
                    if let Some(a) = self.step(acts, c, &st, i, sweep) {
                        st.apply(i, a, sweep, dscale);
                    }
                }
            }
            for k in 0..st.touched.len() {
                let i = st.touched[k] as usize;
                st.prev[i] = st.cur[i];
                if st.now[i] == sweep {
                    st.chg[i] = sweep;
                }
            }
            if st.evals == before {
                stat.settled = true;
                break;
            }
            stat.sweeps = sweep;
            let ch = st.change;
            let ratio = (sweep >= 2 && last > 0.0).then(|| ch / last);
            let contracting = ratio.filter(|&r| r < 1.0);
            let est = contracting.map_or(ch, |r| ch * r / (1.0 - r));
            stat.residual = est;
            last = ch;
            if !st.signalled || (contracting.is_some() && est <= TOLERANCE) {
                stat.settled = true;
                break;
            }
            if self.job.check().is_err() {
                break;
            }
        }
        stat.evals = st.evals;
        (st.cur, stat)
    }

    /// The members of a component in waves of equal forward level (members are in that order).
    fn local_waves(&self, members: &[u32]) -> Waves {
        let mut level = Vec::with_capacity(members.len());
        let mut waves: Vec<u32> = Vec::new();
        let mut last = None;
        for &n in members {
            let l = self.comps.fwd[n as usize];
            if last != Some(l) {
                waves.push(0);
                last = Some(l);
            }
            if let Some(w) = waves.last_mut() {
                *w += 1;
            }
            level.push(u32::try_from(waves.len() - 1).unwrap_or(NONE));
        }
        Waves::new(&Levels { level, waves })
    }
}

/// Evaluates the items of `waves` (the nets on no cycle and the first member of each
/// component) in order, from the activities `acts` of the nets that are fixed.
pub(crate) fn solve(
    model: &Model,
    comps: &Comps,
    waves: &Waves,
    acts: Vec<Activity>,
    p: &Params,
    job: &Job,
) -> Solved {
    let cx = Cx {
        model,
        comps,
        p,
        job,
    };
    let mut run = Run {
        acts,
        stats: SolveStats::default(),
        worst: None,
    };
    let tally: WaveStats = run_waves(
        waves,
        &mut run,
        p.chunk_cost,
        |_, v| {
            let c = comps.comp[v as usize];
            if c == NONE {
                model.cost(v)
            } else {
                comps.cost[c as usize]
            }
        },
        |r, chunk| {
            let mut out = Out {
                acts: Vec::new(),
                comps: Vec::new(),
                nets: 0,
            };
            for &v in chunk {
                let c = comps.comp[v as usize];
                if c == NONE {
                    let rd = Rd {
                        acts: &r.acts,
                        local: None,
                    };
                    out.acts.push(model.eval(&rd, v));
                    out.nets += 1;
                } else {
                    let (a, s) = cx.solve_comp(&r.acts, c as usize);
                    out.acts.extend(a);
                    out.comps.push(s);
                }
            }
            out
        },
        |r, chunk, out| {
            let mut next = out.acts.into_iter();
            for &v in chunk {
                let c = comps.comp[v as usize];
                if c == NONE {
                    if let Some(a) = next.next() {
                        r.acts[v as usize] = a;
                    }
                } else {
                    for &m in &comps.members[c as usize] {
                        if let Some(a) = next.next() {
                            r.acts[m as usize] = a;
                        }
                    }
                }
            }
            r.stats.evaluations += out.nets;
            for s in out.comps {
                let st = &mut r.stats;
                st.components += 1;
                st.largest = st.largest.max(s.size);
                st.sweeps = st.sweeps.max(s.sweeps);
                st.evaluations += s.evals;
                if !s.settled {
                    st.unsettled += 1;
                    if r.worst.is_none_or(|(res, _, _)| s.residual > res) {
                        r.worst = Some((s.residual, s.size, s.sweeps));
                    }
                }
            }
        },
    );
    let mut stats = run.stats;
    stats.waves = tally.waves;
    stats.widest_wave_chunks = tally.widest;
    Solved {
        acts: run.acts,
        stats,
        worst: run.worst,
    }
}
