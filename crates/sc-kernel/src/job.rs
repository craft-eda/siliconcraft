//! Jobs: work-unit budgets, cancellation and progress.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sc_api::diag::Diagnostic;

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
    /// Total requested backing retained by one root Job: its Inner Arc and the
    /// cancellation Arc. Cloning adds no allocation. Children share cancellation.
    /// This is a source-pinned layout bound, not allocator overhead or process RSS.
    #[must_use]
    pub fn retained_bytes() -> Option<usize> {
        fn arc<T>() -> Option<usize> {
            std::alloc::Layout::new::<[usize; 2]>()
                .extend(std::alloc::Layout::new::<T>())
                .ok()
                .map(|(layout, _)| layout.pad_to_align().size())
        }
        if !sc_db::accounting::supported_layout() {
            return None;
        }
        arc::<Inner>()?.checked_add(arc::<AtomicBool>()?)
    }
    /// A new job with an optional budget in work units.
    #[must_use]
    pub fn new(budget: Option<u64>) -> Self {
        Self(Arc::new(Inner {
            cancelled: Arc::new(AtomicBool::new(false)),
            budget,
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
        }))
    }

    /// A job for one task: it has its own budget and counters but shares this job's
    /// cancellation, so cancelling the parent (or any child) stops every child.
    ///
    /// Give each parallel task its own child. The work a task is charged then depends only
    /// on that task, so it is the same at any thread count. The caller sums the children's
    /// [`Job::progress`] at a serial point if it needs a total.
    #[must_use]
    pub fn child(&self, budget: Option<u64>) -> Self {
        Self(Arc::new(Inner {
            cancelled: Arc::clone(&self.0.cancelled),
            budget,
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
        }))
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
            JobChargeError::Budget => Diagnostic::new(codes::BUDGET, "work budget exhausted"),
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
        let text = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "non-string panic payload".to_owned());
        Err(Diagnostic::new(
            codes::PANICKED,
            format!("command panicked: {text}"),
        ))
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use sc_api::diag::Diagnostic;

    #[test]
    fn observation_job_retained_layout_covers_both_arc_allocations() {
        let arc_inner = std::alloc::Layout::new::<[usize; 2]>()
            .extend(std::alloc::Layout::new::<Inner>())
            .unwrap()
            .0
            .pad_to_align()
            .size();
        let arc_cancel = std::alloc::Layout::new::<[usize; 2]>()
            .extend(std::alloc::Layout::new::<AtomicBool>())
            .unwrap()
            .0
            .pad_to_align()
            .size();
        assert_eq!(Job::retained_bytes(), Some(arc_inner + arc_cancel));
        let job = Job::default();
        let child = job.child(None);
        assert!(Arc::ptr_eq(&job.0.cancelled, &child.0.cancelled));
        assert_eq!(std::mem::size_of_val(&*job.0), std::mem::size_of::<Inner>());
        assert_eq!(
            std::mem::size_of_val(&*job.0.cancelled),
            std::mem::size_of::<AtomicBool>()
        );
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
}
