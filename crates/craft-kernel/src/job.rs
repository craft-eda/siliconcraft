//! Jobs: work-unit budgets, cancellation and progress.

use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use craft_api::diag::Diagnostic;
use craft_api::live::{Live, LiveWeak};

use crate::codes;

/// Work done so far and the expected total, in work units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Work units charged so far.
    pub done: u64,
    /// The expected total, or 0 when unknown.
    pub total: u64,
}

#[derive(Debug)]
struct Inner {
    cancelled: Arc<AtomicBool>,
    budget: Option<u64>,
    done: AtomicU64,
    total: AtomicU64,
    /// The work of the analyses, by name: it counts toward no budget.
    meter: Mutex<BTreeMap<&'static str, u64>>,
    /// Set on a meter view: where its charges go.
    sink: Option<Sink>,
    /// The live handle of the step the job belongs to, for the phases of the engines that only
    /// hold the job (the timer). Set once by the session; a child or a meter view takes the
    /// handle its parent has when it is made. Weak: a clone of the job that outlives its step
    /// must not hold the `step` span open.
    live: OnceLock<LiveWeak>,
    /// The wire table source of the step: one value that the timer builders read (`Job::source`).
    /// Set by the session before a command runs; a child or a meter view takes the value its
    /// parent has when it is made.
    source: Mutex<Option<Arc<dyn std::any::Any + Send + Sync>>>,
}

/// The job and the analysis a meter view charges.
#[derive(Debug)]
struct Sink {
    root: Arc<Inner>,
    name: &'static str,
}

impl Inner {
    fn new(cancelled: Arc<AtomicBool>, budget: Option<u64>, sink: Option<Sink>) -> Arc<Inner> {
        Arc::new(Inner {
            cancelled,
            budget,
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
            meter: Mutex::new(BTreeMap::new()),
            sink,
            live: OnceLock::new(),
            source: Mutex::new(None),
        })
    }

    fn add_meter(&self, name: &'static str, units: u64) {
        let mut m = self
            .meter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let c = m.entry(name).or_insert(0);
        *c = c.saturating_add(units);
    }
}

/// A long-running command with a work budget, cancellation and progress.
///
/// Every clone refers to the same job, so a clone works as a cancellation token.
/// Budgets count work units, never time. Call [`Job::charge`] at serial points so
/// the failing point does not depend on the thread count.
#[derive(Clone, Debug)]
pub struct Job(Arc<Inner>);

/// An allocation-free work-charge failure. Rendering diagnostic text is separate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobChargeError {
    /// Cancellation observed before changing the work counter.
    Cancelled,
    /// The charged counter exceeds the work budget.
    Budget,
}

impl Default for Job {
    /// A job without a budget.
    fn default() -> Self {
        Self::new(None)
    }
}

impl Job {
    /// A new job with an optional budget in work units.
    #[must_use]
    pub fn new(budget: Option<u64>) -> Self {
        Self(Inner::new(Arc::new(AtomicBool::new(false)), budget, None))
    }

    /// A job for one task: it has its own budget and counters but shares this job's
    /// cancellation, so cancelling the parent (or any child) stops every child.
    ///
    /// Give each parallel task its own child. The work a task is charged then depends only
    /// on that task, so it is the same at any thread count. The caller sums the children's
    /// [`Job::progress`] at a serial point if it needs a total.
    #[must_use]
    pub fn child(&self, budget: Option<u64>) -> Self {
        // A child of a meter view charges the same analysis of the same job, with the budget it
        // is given, which a view has none of: the work stays on the meter.
        let sink = self.0.sink.as_ref().map(|k| Sink {
            root: Arc::clone(&k.root),
            name: k.name,
        });
        let child = Self(Inner::new(Arc::clone(&self.0.cancelled), budget, sink));
        child.inherit_live(self);
        child.inherit_source(self);
        child
    }

    /// Gives the job the live handle of its step (once; a second call keeps the first). The
    /// session calls it when it makes the job of a step.
    pub fn set_live(&self, live: &Live) {
        let _ = self.0.live.set(live.downgrade());
    }

    /// The live handle of the step of this job while the step is open, else [`Live::none`]: a
    /// handle that opens no phase. Engines that hold the job open their phases on it (`Live::phase`).
    #[must_use]
    pub fn live(&self) -> Live {
        self.0.live.get().map(LiveWeak::upgrade).unwrap_or_default()
    }

    /// Sets the source of the wire table of the command (`None` takes it away). The value is
    /// one type that the engine that reads it knows (`sc_timing::TableSource`): the job only
    /// carries it, so the timer builders of a command get it without a new argument.
    pub fn set_source(&self, source: Option<Arc<dyn std::any::Any + Send + Sync>>) {
        *self
            .0
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = source;
    }

    /// The value set by [`Job::set_source`] when it is a `T`.
    #[must_use]
    pub fn source<T: std::any::Any + Send + Sync>(&self) -> Option<Arc<T>> {
        let v = self
            .0
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        v.downcast::<T>().ok()
    }

    fn inherit_source(&self, parent: &Job) {
        let v = parent
            .0
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        *self
            .0
            .source
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = v;
    }

    fn inherit_live(&self, parent: &Job) {
        if let Some(l) = parent.0.live.get() {
            let _ = self.0.live.set(l.clone());
        }
    }

    /// A view of this job for the analysis `name`: it shares the cancellation, has no budget,
    /// and every charge goes to the meter of this job under `name` ([`Job::charge_analysis`]),
    /// never to the work the budget counts. A timer or an estimator that takes a `&Job` and is
    /// given the view cannot charge the step by mistake. A view of a view charges the same job.
    #[must_use]
    pub fn meter(&self, name: &'static str) -> Self {
        let root = match &self.0.sink {
            Some(s) => Arc::clone(&s.root),
            None => Arc::clone(&self.0),
        };
        let view = Self(Inner::new(
            Arc::clone(&self.0.cancelled),
            None,
            Some(Sink { root, name }),
        ));
        view.inherit_live(self);
        view.inherit_source(self);
        view
    }

    /// Adds work units of the analysis `name` to the meter. The meter has no budget and no
    /// limit; the cancel check is that of [`Job::charge`].
    ///
    /// # Errors
    /// `KRN0003` when the job is cancelled.
    pub fn charge_analysis(&self, name: &'static str, units: u64) -> Result<(), Diagnostic> {
        self.check()?;
        let root = match &self.0.sink {
            Some(s) => &s.root,
            None => &self.0,
        };
        root.add_meter(name, units);
        Ok(())
    }

    /// The work charged to the meter of this job, by analysis name in name order.
    #[must_use]
    pub fn analysis_work(&self) -> Vec<(&'static str, u64)> {
        let root = match &self.0.sink {
            Some(s) => &s.root,
            None => &self.0,
        };
        root.meter
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .map(|(k, v)| (*k, *v))
            .collect()
    }

    /// Cancels the job, every clone of it, its parent and its other children.
    pub fn cancel(&self) {
        self.0.cancelled.store(true, Ordering::Relaxed);
    }

    /// True after any clone called [`Job::cancel`].
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Relaxed)
    }

    /// Sets the expected total work, for progress reports.
    pub fn set_total(&self, units: u64) {
        self.0.total.store(units, Ordering::Relaxed);
    }

    /// Adds work units.
    ///
    /// # Errors
    ///
    /// `KRN0003` when the job is cancelled, `KRN0002` when the total exceeds the
    /// budget. The messages carry no counts.
    pub fn charge(&self, units: u64) -> Result<(), Diagnostic> {
        self.charge_checked(units).map_err(|e| match e {
            JobChargeError::Cancelled => Diagnostic::new(codes::CANCELLED, "job cancelled"),
            JobChargeError::Budget => {
                let d = Diagnostic::new(codes::BUDGET, "work budget exhausted");
                let work = self.analysis_work();
                if work.is_empty() {
                    d
                } else {
                    // What the analyses of the step charged to the meter, so a stop is read with
                    // both numbers. A step that does not stop raises nothing.
                    let total: u64 = work.iter().map(|(_, u)| *u).sum();
                    let by: serde_json::Map<String, serde_json::Value> = work
                        .into_iter()
                        .map(|(n, u)| (n.to_owned(), u.into()))
                        .collect();
                    d.with_payload(serde_json::json!({
                        "meter": { "units": total, "analyses": by }
                    }))
                }
            }
        })
    }

    /// Adds work units without allocating diagnostic text.
    ///
    /// A failed budget charge still increments the shared counter, saturating at
    /// `u64::MAX`. Cancellation observed at entry leaves that counter unchanged.
    ///
    /// # Errors
    /// Fixed cancellation or budget failure, with the same semantics as [`Self::charge`].
    pub fn charge_checked(&self, units: u64) -> Result<(), JobChargeError> {
        if self.is_cancelled() {
            return Err(JobChargeError::Cancelled);
        }
        if let Some(s) = &self.0.sink {
            s.root.add_meter(s.name, units);
            return Ok(());
        }
        let before = self
            .0
            .done
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |d| {
                Some(d.saturating_add(units))
            })
            .unwrap_or_else(|d| d);
        match self.0.budget {
            Some(budget) if before.saturating_add(units) > budget => Err(JobChargeError::Budget),
            _ => Ok(()),
        }
    }

    /// Checks for cancellation only.
    ///
    /// # Errors
    ///
    /// `KRN0003` when the job is cancelled.
    pub fn check(&self) -> Result<(), Diagnostic> {
        if self.is_cancelled() {
            Err(Diagnostic::new(codes::CANCELLED, "job cancelled"))
        } else {
            Ok(())
        }
    }

    /// The work units left before the budget is exceeded, or `None` without a budget.
    ///
    /// A charge of at most this many units succeeds. Engines use it to stop a search the
    /// moment its work would exceed the budget, instead of checking after the fact.
    #[must_use]
    pub fn remaining(&self) -> Option<u64> {
        self.0
            .budget
            .map(|b| b.saturating_sub(self.0.done.load(Ordering::Relaxed)))
    }

    /// The work charged so far and the expected total.
    #[must_use]
    pub fn progress(&self) -> Progress {
        Progress {
            done: self.0.done.load(Ordering::Relaxed),
            total: self.0.total.load(Ordering::Relaxed),
        }
    }
}

/// Runs `f` and turns a panic into a `KRN0004` diagnostic carrying the panic text.
///
/// # Errors
///
/// The error of `f`, or `KRN0004` when `f` panics.
pub fn guard<T>(f: impl FnOnce() -> Result<T, Diagnostic>) -> Result<T, Diagnostic> {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|payload| {
        let text = craft_core::panic::text(&*payload).unwrap_or("non-string panic payload");
        Err(Diagnostic::new(
            codes::PANICKED,
            format!("command panicked: {text}"),
        ))
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use craft_api::diag::Diagnostic;

    #[test]
    fn a_child_and_a_meter_view_take_the_live_handle_of_the_job() {
        let job = Job::default();
        let child = job.child(None);
        assert!(!job.live().is_active());
        let live = Live::for_step(1, "s".into(), "c", &["p"], &[], &[]);
        job.set_live(&live);
        assert!(job.live().is_active());
        assert!(!child.live().is_active(), "made before the handle was set");
        assert!(job.child(None).live().is_active());
        assert!(job.meter("a").live().is_active());
    }

    #[test]
    fn a_job_does_not_keep_its_step_open() {
        let job = Job::default();
        let live = Live::for_step(1, "s".into(), "c", &["p"], &[], &[]);
        job.set_live(&live);
        let clone = job.child(None);
        drop(live);
        assert!(!job.live().is_active(), "the step ended");
        assert!(!clone.live().is_active());
        assert!(!job.meter("a").live().is_active());
    }

    #[test]
    fn a_child_shares_the_cancellation_of_its_parent() {
        let job = Job::default();
        let child = job.child(None);
        assert!(Arc::ptr_eq(&job.0.cancelled, &child.0.cancelled));
    }

    #[test]
    fn mixed_charge_apis_share_one_atomic_counter_under_contention() {
        use rayon::prelude::*;
        use std::sync::atomic::AtomicUsize;
        let job = Job::new(Some(128));
        job.set_total(999);
        let successes = AtomicUsize::new(0);
        crate::run_at(8, || {
            (0..1024).into_par_iter().for_each(|i| {
                let succeeded = if i % 2 == 0 {
                    job.charge_checked(1).is_ok()
                } else {
                    job.charge(1).is_ok()
                };
                if succeeded {
                    successes.fetch_add(1, Ordering::Relaxed);
                }
            });
        })
        .unwrap();
        assert_eq!(successes.load(Ordering::Relaxed), 128);
        assert_eq!(
            job.progress(),
            Progress {
                done: 1024,
                total: 999
            }
        );
    }

    #[test]
    fn checked_charge_preserves_atomic_budget_and_cancellation_semantics() {
        let job = Job::new(Some(10));
        job.set_total(99);
        assert_eq!(job.charge_checked(0), Ok(()));
        assert_eq!(job.charge_checked(6), Ok(()));
        assert_eq!(job.clone().charge_checked(4), Ok(()));
        assert_eq!(job.charge_checked(1), Err(JobChargeError::Budget));
        assert_eq!(job.charge_checked(2), Err(JobChargeError::Budget));
        assert_eq!(
            job.progress(),
            Progress {
                done: 13,
                total: 99
            }
        );
        assert_eq!(job.remaining(), Some(0));
        let child = job.child(Some(2));
        assert_eq!(child.charge_checked(2), Ok(()));
        assert_eq!(child.progress(), Progress { done: 2, total: 0 });
        assert_eq!(job.progress().done, 13);
        child.cancel();
        assert_eq!(job.charge_checked(9), Err(JobChargeError::Cancelled));
        assert_eq!(
            job.progress(),
            Progress {
                done: 13,
                total: 99
            }
        );
        assert_eq!(child.charge_checked(1), Err(JobChargeError::Cancelled));
        assert_eq!(child.progress().done, 2);
        let unlimited = Job::default();
        assert_eq!(unlimited.charge_checked(u64::MAX), Ok(()));
        assert_eq!(unlimited.charge_checked(1), Ok(()));
        assert_eq!(unlimited.progress().done, u64::MAX);
    }

    #[test]
    fn checked_charge_matches_legacy_failures_and_counters() {
        for cancelled in [false, true] {
            let fixed = Job::new(Some(0));
            let legacy = Job::new(Some(0));
            if cancelled {
                fixed.cancel();
                legacy.cancel();
            }
            assert_eq!(
                fixed.charge_checked(1),
                Err(if cancelled {
                    JobChargeError::Cancelled
                } else {
                    JobChargeError::Budget
                })
            );
            let error = legacy.charge(1).unwrap_err();
            assert_eq!(
                error.code().as_str(),
                if cancelled { "KRN0003" } else { "KRN0002" }
            );
            assert_eq!(
                error.message,
                if cancelled {
                    "job cancelled"
                } else {
                    "work budget exhausted"
                }
            );
            assert_eq!(legacy.progress(), fixed.progress());
        }
    }

    #[test]
    fn budget_exhausts() {
        let job = Job::new(Some(10));
        job.charge(6).unwrap();
        assert_eq!(job.charge(5).unwrap_err().code().as_str(), "KRN0002");
    }

    #[test]
    fn cancel_from_clone() {
        let job = Job::default();
        job.clone().cancel();
        assert!(job.is_cancelled());
        assert_eq!(job.charge(1).unwrap_err().code().as_str(), "KRN0003");
        assert_eq!(job.check().unwrap_err().code().as_str(), "KRN0003");
    }

    #[test]
    fn child_has_its_own_budget_and_shares_cancellation() {
        let parent = Job::new(Some(10));
        let a = parent.child(Some(3));
        let b = parent.child(None);
        a.charge(3).unwrap();
        assert_eq!(a.charge(1).unwrap_err().code().as_str(), "KRN0002");
        b.charge(1_000).unwrap();
        assert_eq!(parent.progress().done, 0);
        assert_eq!(parent.remaining(), Some(10));
        parent.cancel();
        assert!(a.is_cancelled() && b.is_cancelled());
        assert_eq!(b.charge(1).unwrap_err().code().as_str(), "KRN0003");
    }

    #[test]
    fn cancelling_a_child_cancels_the_parent() {
        let parent = Job::default();
        parent.child(None).cancel();
        assert!(parent.is_cancelled());
    }

    #[test]
    fn remaining_counts_down_to_zero() {
        assert_eq!(Job::default().remaining(), None);
        let job = Job::new(Some(10));
        assert_eq!(job.remaining(), Some(10));
        job.charge(4).unwrap();
        assert_eq!(job.remaining(), Some(6));
        job.charge(6).unwrap();
        assert_eq!(job.remaining(), Some(0));
        job.charge(1).unwrap_err();
        assert_eq!(job.remaining(), Some(0));
    }

    #[test]
    fn progress_counts() {
        let job = Job::new(None);
        job.set_total(100);
        job.charge(25).unwrap();
        assert_eq!(
            job.progress(),
            Progress {
                done: 25,
                total: 100
            }
        );
    }

    #[test]
    fn guard_catches_panic() {
        let err = guard(|| -> Result<(), Diagnostic> { panic!("boom") }).unwrap_err();
        assert_eq!(err.code().as_str(), "KRN0004");
        assert!(err.message.contains("boom"));
    }

    #[test]
    fn guard_passes_result() {
        assert_eq!(guard(|| Ok(7)).unwrap(), 7);
    }

    #[test]
    fn job_default_has_no_budget() {
        let job = Job::default();
        job.charge(u64::MAX).unwrap();
        job.charge(u64::MAX).unwrap();
        assert!(job.check().is_ok());
    }

    #[test]
    fn a_meter_view_charges_the_meter_and_never_the_budget() {
        let job = Job::new(Some(5));
        let view = job.meter("timer");
        // Far above the budget of the step: the view has none.
        view.charge(1_000).unwrap();
        view.meter("other").charge_checked(3).unwrap();
        job.charge_analysis("timer", 1).unwrap();
        assert_eq!(job.progress().done, 0);
        assert_eq!(job.remaining(), Some(5));
        // Name order, one entry per analysis; a view of a view charges the same job.
        assert_eq!(job.analysis_work(), vec![("other", 3), ("timer", 1_001)]);
        assert_eq!(view.analysis_work(), job.analysis_work());
    }

    #[test]
    fn a_meter_charge_sees_the_cancellation_of_the_job() {
        let job = Job::default();
        let view = job.meter("timer");
        job.cancel();
        assert_eq!(view.charge(1).unwrap_err().code().as_str(), "KRN0003");
        assert_eq!(
            job.charge_analysis("timer", 1).unwrap_err().code().as_str(),
            "KRN0003"
        );
        assert_eq!(job.analysis_work(), vec![]);
    }

    #[test]
    fn a_budget_stop_carries_the_meter_and_a_plain_stop_nothing() {
        let job = Job::new(Some(10));
        let e = job.charge(11).unwrap_err();
        assert_eq!(e.code().as_str(), "KRN0002");
        assert!(e.payload.is_null(), "{:?}", e.payload);
        job.meter("timer").charge(7).unwrap();
        job.charge_analysis("hier", 2).unwrap();
        let e = job.charge(1).unwrap_err();
        assert_eq!(e.message, "work budget exhausted");
        assert_eq!(
            e.payload,
            serde_json::json!({"meter": {"units": 9, "analyses": {"hier": 2, "timer": 7}}})
        );
    }

    #[test]
    fn the_meter_counts_charges_made_on_pool_threads() {
        use rayon::prelude::*;
        let job = Job::new(Some(1));
        crate::run_at(8, || {
            (0..64).into_par_iter().for_each(|_| {
                job.meter("timer").charge(3).unwrap();
            });
        })
        .unwrap();
        assert_eq!(job.analysis_work(), vec![("timer", 192)]);
        assert_eq!(job.progress().done, 0);
    }

    #[test]
    fn a_child_of_a_meter_view_charges_the_meter_and_not_a_budget() {
        let job = Job::new(Some(5));
        let child = job.meter("timer").child(Some(1));
        child.charge(100).unwrap();
        assert_eq!(job.analysis_work(), vec![("timer", 100)]);
        assert_eq!(job.progress().done, 0);
        child.cancel();
        assert_eq!(child.charge(1).unwrap_err().code().as_str(), "KRN0003");
    }
}
