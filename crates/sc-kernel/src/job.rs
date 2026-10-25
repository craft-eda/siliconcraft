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
    cancelled: AtomicBool,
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
        Self(Arc::new(Inner {
            cancelled: AtomicBool::new(false),
            budget,
            done: AtomicU64::new(0),
            total: AtomicU64::new(0),
        }))
    }

    /// Cancels the job and every clone of it.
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
        self.check()?;
        let before = self
            .0
            .done
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |d| {
                Some(d.saturating_add(units))
            })
            .unwrap_or_else(|d| d);
        match self.0.budget {
            Some(budget) if before.saturating_add(units) > budget => {
                Err(Diagnostic::error(codes::BUDGET, "work budget exhausted"))
            }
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
            Err(Diagnostic::error(codes::CANCELLED, "job cancelled"))
        } else {
            Ok(())
        }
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
        Err(Diagnostic::error(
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
    fn budget_exhausts() {
        let job = Job::new(Some(10));
        job.charge(6).unwrap();
        assert_eq!(job.charge(5).unwrap_err().code.as_str(), "KRN0002");
    }

    #[test]
    fn cancel_from_clone() {
        let job = Job::default();
        job.clone().cancel();
        assert!(job.is_cancelled());
        assert_eq!(job.charge(1).unwrap_err().code.as_str(), "KRN0003");
        assert_eq!(job.check().unwrap_err().code.as_str(), "KRN0003");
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
        assert_eq!(err.code.as_str(), "KRN0004");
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
