//! The order and the admission of the designs of a sweep (`--jobs`).
//!
//! A design that runs placement or later (and a design with no stage, which runs the whole flow)
//! runs alone: nothing else is running while it does, so its wall and CPU times are those of a
//! lone run and stay comparable between sweeps. These come first, in the order of the plan. The
//! designs that stop before placement (`elaborate`, `synth`) follow, the longest first (by the
//! wall time of the newest recorded result, so the tail of the sweep is short), up to `--jobs` at
//! a time.
//!
//! A design is admitted when the memory it is expected to need fits beside the designs that run:
//! the sum of the reservations is at most the total (`--mem-cap`). The reservation is the peak
//! of the newest recorded result of the design at the same stage, times [`MARGIN_PERCENT`]; a
//! design with no usable record (not in the result, or not `ok` there) reserves the whole total,
//! so it runs alone. The designs start in the order of the list: a design that does not fit
//! waits and none behind it starts first, so the order of the starts does not depend on timing.
//! The per-step cap of a design is the total less the reservations of the designs that run when
//! it starts (never below its own reservation); with one job it is the total.
//!
//! The rows of the result file are in the order of the plan, whatever the order of the ends; each
//! row says how many designs ran beside it (`beside`).

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Condvar, Mutex};

use anyhow::{Context, Result};

use super::{Status, Sweep};
use crate::result_store::Loader;

/// The share of the recorded peak that a design reserves, in percent: the peak moves from run to
/// run (allocator, thread timing) by a few percent and a design grows with the code.
pub(crate) const MARGIN_PERCENT: u64 = 125;

/// The smallest reservation in MiB: the harness and the shell of a step.
pub(crate) const MIN_RESERVE_MIB: u64 = 1024;

/// What the newest recorded result says of a design at the stage asked.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Expect {
    /// The largest resident set of any step in MiB (the largest process, or the sum of the tree
    /// in one sample, whichever is greater).
    pub peak_mib: u64,
    /// The wall time of the kept run in seconds.
    pub wall_s: f64,
}

/// The expectations of the rows of `sweep` that ended `ok`, by design and stage asked.
pub(crate) fn expectations(sweep: &Sweep) -> BTreeMap<(String, Option<String>), Expect> {
    let mut out = BTreeMap::new();
    for r in &sweep.rows {
        if r.status != Status::Ok {
            continue;
        }
        let Some(run) = r.runs.last() else {
            continue;
        };
        let peak = r
            .runs
            .iter()
            .flat_map(|t| t.steps.iter())
            .map(|s| s.max_rss_mib.max(s.sampled_peak_mib))
            .max()
            .unwrap_or(0)
            .max(run.max_rss_mib);
        if peak == 0 {
            continue;
        }
        out.insert(
            (r.design_id.clone(), r.until.clone()),
            Expect {
                peak_mib: peak,
                wall_s: run.wall_s,
            },
        );
    }
    out
}

/// The expectations of the newest recorded result of `target`; empty when there is none or it
/// cannot be read (a note says why: the sweep then runs every design alone).
pub(crate) fn newest_expectations(
    root: &Path,
    target: &str,
) -> BTreeMap<(String, Option<String>), Expect> {
    let read = || -> Result<Option<Sweep>> {
        let Some(run) = crate::pulp::stale::newest_run(root, target, None)? else {
            return Ok(None);
        };
        let text = Loader::new(root).text(&run)?;
        Sweep::parse(&text)
            .with_context(|| format!("cannot parse {}", run.path.display()))
            .map(Some)
    };
    match read() {
        Ok(Some(s)) => expectations(&s),
        Ok(None) => BTreeMap::new(),
        Err(e) => {
            println!("note: no expected memory and time for the schedule: {e:#}");
            BTreeMap::new()
        }
    }
}

/// One design to schedule.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Job {
    /// Runs with nothing else running.
    pub alone: bool,
    /// The record of the design, when it has a usable one.
    pub expect: Option<Expect>,
}

impl Job {
    /// The memory this job holds back in MiB out of `total_mib`.
    pub(crate) fn reserve_mib(&self, total_mib: u64) -> u64 {
        match self.expect {
            Some(e) => (e.peak_mib.saturating_mul(MARGIN_PERCENT).div_ceil(100))
                .clamp(MIN_RESERVE_MIB, total_mib),
            None => total_mib,
        }
    }
}

/// Whether the job runs on a machine it shares: more than one job in the sweep and a job that is
/// not alone. Decided by the class of the job and `--jobs`, never by what happens to run beside
/// it, so the budgets of the job (`budget::shared`) do not depend on timing.
pub(crate) fn shares(max_jobs: usize, job: &Job) -> bool {
    max_jobs > 1 && !job.alone
}

/// The order the jobs start in: the lone ones in plan order, then the others by the recorded
/// wall time, longest first; a design with no record counts as the longest, and equal times keep
/// the order of the plan.
pub(crate) fn order(jobs: &[Job]) -> Vec<usize> {
    let mut alone: Vec<usize> = (0..jobs.len()).filter(|&i| jobs[i].alone).collect();
    let mut rest: Vec<usize> = (0..jobs.len()).filter(|&i| !jobs[i].alone).collect();
    let key = |i: usize| jobs[i].expect.map_or(f64::INFINITY, |e| e.wall_s);
    rest.sort_by(|&a, &b| key(b).total_cmp(&key(a)).then(a.cmp(&b)));
    alone.extend(rest);
    alone
}

/// A job that runs.
struct Running {
    job: usize,
    reserve: u64,
    alone: bool,
    beside: u32,
}

struct State {
    /// The position in the order of the next job to start.
    next: usize,
    running: Vec<Running>,
}

/// The facts of one start that the job's body needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Grant {
    /// The memory cap of each step of the job in MiB.
    pub cap_mib: u64,
}

/// Whether `job` may start beside `running`.
fn admits(running: &[Running], job: &Job, reserve: u64, total_mib: u64, max_jobs: usize) -> bool {
    if running.is_empty() {
        return true;
    }
    if job.alone || running.iter().any(|r| r.alone) || running.len() >= max_jobs {
        return false;
    }
    running.iter().map(|r| r.reserve).sum::<u64>() + reserve <= total_mib
}

/// Holds the slot of a job; the slot is released when this is dropped, also by a panic.
struct Slot<'a> {
    state: &'a Mutex<State>,
    cv: &'a Condvar,
    job: usize,
}

impl Slot<'_> {
    /// The most designs that ran beside the job, and the release of its slot.
    fn end(self) -> u32 {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .running
            .iter()
            .find(|r| r.job == self.job)
            .map_or(0, |r| r.beside)
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut g = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        g.running.retain(|r| r.job != self.job);
        self.cv.notify_all();
    }
}

/// Runs the jobs `max_jobs` at a time in `order`, each when it is admitted, and returns the
/// results in job order. `body` runs a job with its [`Grant`]; `finish` sets what ran beside it
/// on the result and `done` sees each result when it ends (in the order of the ends).
#[allow(
    clippy::disallowed_methods,
    reason = "the threads only wait for independent processes; the results are put back in job order"
)]
pub(crate) fn run<T: Send>(
    jobs: &[Job],
    order: &[usize],
    total_mib: u64,
    max_jobs: usize,
    body: impl Fn(usize, Grant) -> T + Sync,
    finish: impl Fn(&mut T, u32) + Sync,
    done: impl Fn(&T) + Sync,
) -> Vec<T> {
    let state = Mutex::new(State {
        next: 0,
        running: Vec::new(),
    });
    let cv = Condvar::new();
    let slots: Mutex<Vec<Option<T>>> = Mutex::new((0..jobs.len()).map(|_| None).collect());
    let workers = max_jobs.clamp(1, order.len().max(1));
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                loop {
                    let (job, grant) = {
                        let mut g = state
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        loop {
                            let Some(&job) = order.get(g.next) else {
                                return;
                            };
                            let reserve = jobs[job].reserve_mib(total_mib);
                            if admits(&g.running, &jobs[job], reserve, total_mib, max_jobs) {
                                g.next += 1;
                                let others: u64 = g.running.iter().map(|r| r.reserve).sum();
                                let beside = u32::try_from(g.running.len()).unwrap_or(u32::MAX);
                                for r in &mut g.running {
                                    r.beside = r.beside.max(beside);
                                }
                                g.running.push(Running {
                                    job,
                                    reserve,
                                    alone: jobs[job].alone,
                                    beside,
                                });
                                let cap_mib = total_mib.saturating_sub(others).max(reserve);
                                break (job, Grant { cap_mib });
                            }
                            g = cv
                                .wait(g)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                    };
                    let slot = Slot {
                        state: &state,
                        cv: &cv,
                        job,
                    };
                    let mut r = body(job, grant);
                    finish(&mut r, slot.end());
                    done(&r);
                    if let Ok(mut g) = slots.lock() {
                        g[job] = Some(r);
                    }
                }
            });
        }
    });
    slots
        .into_inner()
        .map(|v| v.into_iter().flatten().collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    fn job(alone: bool, peak: Option<u64>, wall: f64) -> Job {
        Job {
            alone,
            expect: peak.map(|p| Expect {
                peak_mib: p,
                wall_s: wall,
            }),
        }
    }

    #[test]
    fn the_class_and_the_job_count_decide_whether_a_design_shares_the_machine() {
        let alone = job(true, Some(1000), 1.0);
        let other = job(false, Some(1000), 1.0);
        assert!(!shares(3, &alone));
        assert!(shares(3, &other));
        // One job: nothing runs beside it, whatever its class.
        assert!(!shares(1, &other));
    }

    #[test]
    fn the_lone_designs_come_first_then_the_longest() {
        let jobs = vec![
            job(false, Some(1000), 10.0),
            job(true, Some(1000), 1.0),
            job(false, Some(1000), 90.0),
            job(true, Some(1000), 500.0),
            job(false, None, 0.0),
            job(false, Some(1000), 10.0),
        ];
        // The lone ones in plan order; no record counts as longest; equal times keep plan order.
        assert_eq!(order(&jobs), vec![1, 3, 4, 2, 0, 5]);
        assert_eq!(order(&jobs), order(&jobs));
    }

    #[test]
    fn a_design_reserves_its_peak_with_the_margin_and_one_without_a_record_the_total() {
        let t = 56 * 1024;
        assert_eq!(job(false, Some(22_900), 1.0).reserve_mib(t), 28_625);
        assert_eq!(job(false, Some(100), 1.0).reserve_mib(t), MIN_RESERVE_MIB);
        assert_eq!(job(false, None, 0.0).reserve_mib(t), t);
        // Never more than the total.
        assert_eq!(job(false, Some(t), 1.0).reserve_mib(t), t);
    }

    /// Runs `jobs` with bodies that sleep and count what runs at once and the memory reserved. The
    /// jobs below `meet` wait for each other before they sleep, so they run at once on a busy host
    /// too; the schedule must start them together.
    fn trace(
        jobs: &[Job],
        total: u64,
        max_jobs: usize,
        meet: usize,
    ) -> (Vec<usize>, usize, u64, Vec<u32>) {
        let gate = std::sync::Barrier::new(meet);
        let now = AtomicUsize::new(0);
        let most = AtomicUsize::new(0);
        let mem = AtomicU64::new(0);
        let most_mem = AtomicU64::new(0);
        let starts = Mutex::new(Vec::new());
        let ord = order(jobs);
        let out = run(
            jobs,
            &ord,
            total,
            max_jobs,
            |i, _| {
                starts.lock().unwrap().push(i);
                let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(n, Ordering::SeqCst);
                let m = mem.fetch_add(jobs[i].reserve_mib(total), Ordering::SeqCst)
                    + jobs[i].reserve_mib(total);
                most_mem.fetch_max(m, Ordering::SeqCst);
                if i < meet {
                    gate.wait();
                }
                std::thread::sleep(Duration::from_millis(20 + 5 * i as u64));
                now.fetch_sub(1, Ordering::SeqCst);
                mem.fetch_sub(jobs[i].reserve_mib(total), Ordering::SeqCst);
                (i, 0u32)
            },
            |r: &mut (usize, u32), b| r.1 = b,
            |_| {},
        );
        // Results come back in job order, whatever the order of the ends.
        assert_eq!(
            out.iter().map(|r| r.0).collect::<Vec<_>>(),
            (0..jobs.len()).collect::<Vec<_>>()
        );
        let st = starts.into_inner().unwrap();
        (
            st,
            most.load(Ordering::SeqCst),
            most_mem.load(Ordering::SeqCst),
            out.iter().map(|r| r.1).collect(),
        )
    }

    #[test]
    fn the_memory_bound_and_the_job_bound_hold() {
        // Three of 20 GiB do not fit in 56 GiB with the margin: at most two at once.
        let big = job(false, Some(20_000), 1.0);
        let jobs = vec![big.clone(), big.clone(), big.clone(), big];
        let total = 56 * 1024;
        let (_, most, mem, _) = trace(&jobs, total, 3, 0);
        assert!(most <= 2, "{most} ran at once");
        assert!(mem <= total, "{mem} MiB reserved");
        // Small ones: the job bound.
        let small: Vec<Job> = (0..8).map(|_| job(false, Some(2000), 1.0)).collect();
        let (_, most, _, _) = trace(&small, total, 3, 3);
        assert_eq!(most, 3);
    }

    #[test]
    fn a_lone_design_runs_with_nothing_beside_it_and_a_design_without_a_record_too() {
        let jobs = vec![
            job(true, Some(1000), 1.0),
            job(false, Some(1000), 5.0),
            job(false, None, 0.0),
            job(false, Some(1000), 4.0),
            job(true, Some(1000), 1.0),
        ];
        let (starts, _, _, beside) = trace(&jobs, 56 * 1024, 3, 0);
        // Order: lone 0 and 4, then the record-less one, then the long one.
        assert_eq!(starts[..2], [0, 4]);
        assert_eq!(beside[0], 0);
        assert_eq!(beside[4], 0);
        assert_eq!(beside[2], 0, "no record: it runs alone");
        assert!(starts.iter().position(|&i| i == 2) < starts.iter().position(|&i| i == 1));
    }

    #[test]
    fn the_starts_follow_the_order_and_the_beside_count_is_recorded() {
        let jobs: Vec<Job> = (0..6)
            .map(|i| job(false, Some(1000), 100.0 - f64::from(i)))
            .collect();
        let (starts, most, _, beside) = trace(&jobs, 56 * 1024, 3, 3);
        let mut first = starts[..3].to_vec();
        first.sort_unstable();
        assert_eq!(first, [0, 1, 2]);
        assert_eq!(most, 3);
        assert!(beside.contains(&2));
        assert!(beside.iter().all(|&b| b <= 2));
    }

    #[test]
    fn the_cap_of_a_design_is_the_total_less_what_runs_beside_it() {
        let jobs = vec![job(false, Some(8000), 9.0), job(false, Some(8000), 8.0)];
        let ord = order(&jobs);
        let caps = Mutex::new(Vec::new());
        let gate = std::sync::Barrier::new(2);
        run(
            &jobs,
            &ord,
            40_000,
            2,
            |i, g| {
                caps.lock().unwrap().push((i, g.cap_mib));
                gate.wait();
            },
            |(), _| {},
            |()| {},
        );
        let mut c = caps.into_inner().unwrap();
        c.sort_unstable();
        // The first sees the whole total, the second the total less the first's 10000.
        assert_eq!(c, vec![(0, 40_000), (1, 30_000)]);
    }

    #[test]
    fn a_panic_in_a_job_frees_its_slot() {
        let jobs = vec![job(true, Some(1000), 1.0), job(true, Some(1000), 1.0)];
        let ord = order(&jobs);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(
                &jobs,
                &ord,
                56 * 1024,
                2,
                |i, _| {
                    assert!(i != 0, "boom");
                },
                |(), _| {},
                |()| {},
            )
        }));
        assert!(r.is_err());
    }
}
