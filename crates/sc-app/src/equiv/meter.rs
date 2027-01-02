//! The equivalence `Meter` over a kernel job.

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use fc_equiv::budget::Meter;

/// Stops a run when a kernel job is cancelled (`KRN0003`).
#[derive(Debug)]
pub struct JobMeter {
    job: Job,
}

impl JobMeter {
    /// A meter over `job`.
    #[must_use]
    pub fn new(job: Job) -> Self {
        Self { job }
    }
}

impl Meter for JobMeter {
    fn check(&self) -> Result<(), Diagnostic> {
        self.job.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancelled_job_stops_the_run_with_krn0003() {
        let job = Job::new(None);
        let m = JobMeter::new(job.clone());
        m.check().unwrap();
        job.cancel();
        assert_eq!(m.check().unwrap_err().code().as_str(), "KRN0003");
    }
}
