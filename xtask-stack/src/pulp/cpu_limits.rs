//! The vetted CPU time limits of the synthesis sweep.
//!
//! A row is the measured CPU time of a stated run times a margin, with its source. The rows are
//! the `[[cpu_limit]]` of `bench/corpus/rtl-bench-overlay.toml`, checked with [`check_rows`]; the
//! largest limit of the selected variants for the kit of the run is the limit of the run
//! (`synth::resolve_cpu_limit`).

use std::collections::BTreeSet;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

/// The kits a CPU limit row can be for.
pub(super) const KITS: [&str; 2] = ["sky130", "asap7"];

/// The CPU time limit of a variant of the synthesis sweep for one kit: the measured CPU time of
/// a stated run times a margin, with the source of the measurement.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct OverlayCpuLimit {
    pub variant: String,
    /// The kit (`sky130` or `asap7`) the measurement is for.
    pub kit: String,
    /// The CPU time of the whole flow in that run, in whole seconds, rounded up.
    pub measured_cpu_s: u64,
    /// The margin on the measured time, in percent; at least 100.
    pub margin_percent: u64,
    /// The commit the measurement ran on.
    pub commit: String,
    /// The day of the measurement, `YYYY-MM-DD`.
    pub date: String,
    /// The 1-minute load average at the start and end of the run, `start/end`.
    pub loadavg: String,
    /// Why the default limit does not do.
    pub reason: String,
}

/// A CPU time limit of a variant for one kit, as the manifest keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CpuLimit {
    pub kit: String,
    pub measured_cpu_s: u64,
    pub margin_percent: u64,
    pub commit: String,
    pub date: String,
    pub loadavg: String,
    pub reason: String,
}

impl CpuLimit {
    /// The limit: the measured CPU time times the margin, rounded up to a whole second.
    pub(crate) fn cpu_s(&self) -> u64 {
        (self.measured_cpu_s * self.margin_percent).div_ceil(100)
    }
}

impl From<&OverlayCpuLimit> for CpuLimit {
    fn from(c: &OverlayCpuLimit) -> Self {
        Self {
            kit: c.kit.clone(),
            measured_cpu_s: c.measured_cpu_s,
            margin_percent: c.margin_percent,
            commit: c.commit.clone(),
            date: c.date.clone(),
            loadavg: c.loadavg.clone(),
            reason: c.reason.clone(),
        }
    }
}

/// The limit of `kit` among `limits`, when there is a row for it.
pub(crate) fn limit_for(limits: &[CpuLimit], kit: &str) -> Option<u64> {
    limits.iter().find(|c| c.kit == kit).map(CpuLimit::cpu_s)
}

/// Checks the rows of `file`: a known kit, a source, a positive time, a margin of at least 100
/// percent, and one row per variant and kit.
///
/// # Errors
/// A row breaks one of these.
pub(crate) fn check_rows(file: &str, rows: &[OverlayCpuLimit]) -> Result<()> {
    let mut seen = BTreeSet::new();
    for c in rows {
        let what = format!("CPU limit of {} for {}", c.variant, c.kit);
        if !KITS.contains(&c.kit.as_str()) {
            bail!("{file}: {what}: the kit is not sky130 or asap7");
        }
        if c.reason.trim().is_empty() || c.commit.trim().is_empty() || c.date.trim().is_empty() {
            bail!("{file}: {what} has no reason, commit or date");
        }
        if c.measured_cpu_s == 0 {
            bail!("{file}: {what}: the measured CPU time is not positive");
        }
        if c.margin_percent < 100 {
            bail!("{file}: {what}: the margin is below 100 percent");
        }
        if !seen.insert((c.variant.as_str(), c.kit.as_str())) {
            bail!("{file}: {what} is listed twice");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: &str = "[[cpu_limit]]\nvariant = \"a.v\"\nkit = \"sky130\"\nmeasured_cpu_s = 1000\n\
                       margin_percent = 125\ncommit = \"abc\"\ndate = \"2026-12-17\"\n\
                       loadavg = \"2/4\"\nreason = \"slow\"\n";

    #[derive(Deserialize)]
    struct File {
        cpu_limit: Vec<OverlayCpuLimit>,
    }

    fn rows(text: &str) -> Vec<OverlayCpuLimit> {
        toml::from_str::<File>(text).unwrap().cpu_limit
    }

    #[test]
    fn a_row_gives_the_limit_of_its_variant_and_kit() {
        let limits: Vec<CpuLimit> = rows(ROW).iter().map(Into::into).collect();
        assert_eq!(limit_for(&limits, "sky130"), Some(1250));
        assert_eq!(limit_for(&limits, "asap7"), None);
    }

    #[test]
    fn a_row_is_checked() {
        let e = |t: &str| check_rows("f.toml", &rows(t)).unwrap_err().to_string();
        assert_eq!(
            e(&ROW.replace("125", "99")),
            "f.toml: CPU limit of a.v for sky130: the margin is below 100 percent"
        );
        assert_eq!(
            e(&format!("{ROW}\n{ROW}")),
            "f.toml: CPU limit of a.v for sky130 is listed twice"
        );
    }
}
