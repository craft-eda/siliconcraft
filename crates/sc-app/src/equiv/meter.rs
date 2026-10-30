//! The equivalence `Meter` over a kernel job.

use std::sync::atomic::{AtomicBool, Ordering};

use sc_api::diag::Diagnostic;
use sc_equiv::budget::Meter;
use sc_equiv::codes::EQV0004;
use sc_kernel::Job;

/// The code of a spent kernel work budget.
const KERNEL_BUDGET: &str = "KRN0002";

/// Charges the work units of the equivalence search to a kernel job. The budget counts work,
/// never time, so the point where it is spent does not depend on the machine. Once a charge
/// has gone over the budget, every later call fails with `EQV0004`; a cancellation
/// (`KRN0003`) passes through unchanged.
#[derive(Debug)]
pub struct JobMeter {
    job: Job,
    spent: AtomicBool,
}

impl JobMeter {
    /// A meter that charges `job`.
    #[must_use]
    pub fn new(job: Job) -> Self {
        Self {
            job,
            spent: AtomicBool::new(false),
        }
    }

    fn spent_error() -> Diagnostic {
        Diagnostic::new(EQV0004, "the work budget of the run is spent")
    }
}

impl Meter for JobMeter {
    fn charge(&self, units: u64) -> Result<(), Diagnostic> {
        if self.spent.load(Ordering::Relaxed) {
            return Err(Self::spent_error());
        }
        self.job.charge(units).map_err(|d| {
            if d.code().as_str() == KERNEL_BUDGET {
                self.spent.store(true, Ordering::Relaxed);
                Self::spent_error()
            } else {
                d
            }
        })
    }

    fn check(&self) -> Result<(), Diagnostic> {
        self.job.check()?;
        if self.spent.load(Ordering::Relaxed) {
            return Err(Self::spent_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn meter_charges_the_job() {
        let job = Job::new(Some(10));
        let m = JobMeter::new(job.clone());
        m.charge(4).unwrap();
        m.charge(6).unwrap();
        assert_eq!(job.progress().done, 10);
        let d = m.charge(1).unwrap_err();
        assert_eq!(d.code().as_str(), "EQV0004");
        assert_eq!(d.message, "the work budget of the run is spent");
    }

    #[test]
    fn spent_stays_spent_for_charge_and_check() {
        let m = JobMeter::new(Job::new(Some(5)));
        m.charge(0).unwrap();
        m.check().unwrap();
        m.charge(5).unwrap();
        m.check().unwrap();
        assert_eq!(m.charge(1).unwrap_err().code().as_str(), "EQV0004");
        assert_eq!(m.check().unwrap_err().code().as_str(), "EQV0004");
        assert_eq!(m.charge(0).unwrap_err().code().as_str(), "EQV0004");
    }

    #[test]
    fn cancel_passes_through_as_krn0003() {
        let job = Job::new(Some(5));
        let m = JobMeter::new(job.clone());
        job.cancel();
        assert_eq!(m.charge(1).unwrap_err().code().as_str(), "KRN0003");
        assert_eq!(m.check().unwrap_err().code().as_str(), "KRN0003");
    }

    #[test]
    fn no_budget_never_runs_out() {
        let m = JobMeter::new(Job::default());
        m.charge(u64::MAX).unwrap();
        m.charge(u64::MAX).unwrap();
        m.check().unwrap();
    }
}
